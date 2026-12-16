//! The headless runner: many soups on many threads, pattern statistics
//! accumulated per kind of soup, and the unsettled soups saved (spec §10).

use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::mem;
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use clap::{Parser, ValueEnum};
use life_core::catalogue::{Catalogue, CatalogueError, display_name};
use life_core::fast::run_fast_with_limit;
use life_core::index::PatternIndex;
use life_core::pattern::{Category, PatternKey, from_key};
use life_core::rng::derive_seed;
use life_core::sim::{Outcome, RunResult};
use life_core::soup::{SoupKind, SoupSpec, Symmetry, Template, generate, validate};
use life_core::stats::{StatsFile, write_unsettled};
use life_core::{Cell, STEP_LIMIT};

/// Exit code for an argument, catalogue or statistics file error.
const BAD_INPUT: u8 = 2;

/// Most worker threads: many more would fail to start in the middle of a run.
const MAX_THREADS: usize = 1024;

/// How often the totals so far are merged into the statistics file, so that a
/// run that is stopped loses only its last soups.
const CHECKPOINT_EVERY: Duration = Duration::from_secs(60);

/// Runs one soup: [`run_fast_with_limit`], or a stand-in in tests.
type RunSoup = fn(&[Cell], PatternIndex, u64) -> (RunResult, PatternIndex);

/// Run many soups and collect statistics of the patterns they leave.
#[derive(Parser)]
struct Args {
    /// Shape of the soup.
    #[arg(long)]
    template: TemplateArg,
    /// Width (rect, lines).
    #[arg(long)]
    m: Option<u32>,
    /// Height (rect, lines).
    #[arg(long)]
    n: Option<u32>,
    /// Radius (circle, gradient).
    #[arg(long)]
    r: Option<u32>,
    /// Probability that a cell is alive (rect, circle, gradient).
    #[arg(long)]
    p: Option<f64>,
    /// Number of line segments (lines).
    #[arg(long)]
    count: Option<u32>,
    /// Symmetry imposed on each soup.
    #[arg(long, default_value = "none")]
    symmetry: SymmetryArg,
    /// Number of soups to run.
    #[arg(long)]
    soups: u64,
    /// Worker threads, at most 1024 [default: one per processor].
    #[arg(long)]
    threads: Option<NonZeroUsize>,
    /// Base seed of the run [default: random].
    #[arg(long)]
    seed: Option<u64>,
    /// Directory for the statistics and the unsettled soups.
    #[arg(long, default_value = ".")]
    out: PathBuf,
    /// Makes soups count as unsettled early; no statistics are kept then.
    #[arg(long, hide = true)]
    step_limit_for_test: Option<u64>,
}

#[derive(Clone, Copy, ValueEnum)]
enum TemplateArg {
    Rect,
    Circle,
    Gradient,
    Lines,
}

#[derive(Clone, Copy, ValueEnum)]
enum SymmetryArg {
    None,
    Horizontal,
    Diagonal,
    Centre,
    TwoAxes,
}

/// What the worker threads share.
struct Job<'a> {
    kind: SoupKind,
    base_seed: u64,
    soups: u64,
    step_limit: u64,
    out: &'a Path,
    /// Least time between two hand-overs of a worker's counts, and between
    /// two saves of the statistics file.
    checkpoint_every: Duration,
    run: RunSoup,
    /// The patterns of the catalogue, which every worker starts from.
    index: PatternIndex,
    /// The index of the next soup to run.
    next: AtomicU64,
    /// Set if an unsettled soup could not be saved.
    save_failed: AtomicBool,
    /// Set if a soup panicked; it is not counted.
    soup_failed: AtomicBool,
}

/// The counts of this run that are not in the statistics file yet.
struct Unsaved<'a> {
    /// `None` if no statistics are kept.
    out: Option<&'a Path>,
    /// Names the patterns in the statistics file.
    catalogue: &'a Catalogue,
    totals: StatsFile,
}

impl<'a> Unsaved<'a> {
    fn new(out: Option<&'a Path>, kind: &SoupKind, catalogue: &'a Catalogue) -> Self {
        Unsaved {
            out,
            catalogue,
            totals: StatsFile::new(kind),
        }
    }

    fn add(&mut self, counts: &StatsFile) {
        self.totals.merge(counts);
    }

    /// Merges the unsaved counts into the statistics file. If that fails they
    /// are kept for the next checkpoint or the end of the run.
    fn checkpoint(&mut self) {
        let Some(out) = self.out else { return };
        if self.totals == StatsFile::new(&self.totals.soup) {
            return;
        }
        match merge_into_file(out, &self.totals, self.catalogue) {
            Ok(()) => self.totals = StatsFile::new(&self.totals.soup),
            Err(why) => eprintln!("warning: {why}\nthe counts are kept for the next attempt"),
        }
    }

    /// Saves what is left, as [`save_totals`] does.
    fn finish(self) -> Result<(), String> {
        match self.out {
            Some(out) => save_totals(out, &self.totals, self.catalogue),
            None => Ok(()),
        }
    }
}

fn main() -> ExitCode {
    // A command line that cannot be parsed makes clap exit with code 2.
    run(&Args::parse()).unwrap_or_else(|message| {
        eprintln!("error: {message}");
        ExitCode::from(BAD_INPUT)
    })
}

/// Checks everything before the first write, runs the soups, saves the
/// statistics and prints the summary of this run.
fn run(args: &Args) -> Result<ExitCode, String> {
    let kind = soup_kind(args)?;
    validate(&kind)?;
    if let Some(threads) = args.threads.filter(|t| t.get() > MAX_THREADS) {
        return Err(format!(
            "--threads must be at most {MAX_THREADS} (got {threads})"
        ));
    }
    let out = args.out.as_path();
    if out.exists() && !out.is_dir() {
        return Err(format!("{} is not a directory", out.display()));
    }
    // A limit set for a test would not belong in the statistics.
    let keep_stats = args.step_limit_for_test.is_none();
    let stats_path = keep_stats.then(|| StatsFile::path(out, &kind));
    let stats_out = keep_stats.then_some(out);
    if keep_stats {
        // Only to refuse a bad file now rather than after the run.
        load_stats(out, &kind)?;
    }
    // Before the catalogue may be written. A directory that does not exist
    // yet is checked once it has been made.
    let existed = out.is_dir();
    if existed {
        check_writable(out, stats_path.as_deref())?;
    }
    let catalogue_path = Catalogue::default_path();
    let catalogue = Catalogue::load(&catalogue_path).map_err(|e| {
        let why = match e {
            CatalogueError::Io(e) => e.to_string(),
            CatalogueError::Corrupt(why) => format!("the file is corrupt: {why}"),
            other => format!("{other:?}"),
        };
        format!("catalogue {}: {why}", catalogue_path.display())
    })?;
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    if !existed {
        check_writable(out, stats_path.as_deref())?;
    }

    let job = Job {
        kind,
        base_seed: args.seed.unwrap_or_else(random_seed),
        soups: args.soups,
        step_limit: args.step_limit_for_test.unwrap_or(STEP_LIMIT),
        out,
        checkpoint_every: CHECKPOINT_EVERY,
        run: run_fast_with_limit,
        index: PatternIndex::new(&catalogue),
        next: AtomicU64::new(0),
        save_failed: AtomicBool::new(false),
        soup_failed: AtomicBool::new(false),
    };
    let threads = args
        .threads
        .or_else(|| thread::available_parallelism().ok())
        .map_or(1, NonZeroUsize::get);
    let mut unsaved = Unsaved::new(stats_out, &job.kind, &catalogue);
    let totals = run_soups(&job, threads, &mut unsaved);

    let saved = unsaved.finish();
    println!("base seed: {}", job.base_seed);
    print_summary(&totals, &catalogue);
    // Then the total of every run with these parameters, if it was saved.
    if keep_stats && saved.is_ok() {
        let all = load_stats(out, &job.kind)?;
        println!("\ntotal of all runs with these parameters:");
        print_summary(&all, &catalogue);
    }
    saved?;
    Ok(
        if job.save_failed.into_inner() || job.soup_failed.into_inner() {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        },
    )
}

/// The kind of soup asked for: exactly the parameters its template uses.
fn soup_kind(args: &Args) -> Result<SoupKind, String> {
    let (template_name, used): (_, &[&str]) = match args.template {
        TemplateArg::Rect => ("rect", &["m", "n", "p"]),
        TemplateArg::Circle => ("circle", &["r", "p"]),
        TemplateArg::Gradient => ("gradient", &["r", "p"]),
        TemplateArg::Lines => ("lines", &["m", "n", "count"]),
    };
    let given = [
        ("m", args.m.is_some()),
        ("n", args.n.is_some()),
        ("r", args.r.is_some()),
        ("p", args.p.is_some()),
        ("count", args.count.is_some()),
    ];
    if let Some((name, _)) = given
        .iter()
        .find(|(name, given)| *given && !used.contains(name))
    {
        return Err(format!(
            "--{name} is not used by the {template_name} template"
        ));
    }
    let missing = |name| format!("missing --{name} (required by the {template_name} template)");
    let m = || args.m.ok_or_else(|| missing("m"));
    let n = || args.n.ok_or_else(|| missing("n"));
    let r = || args.r.ok_or_else(|| missing("r"));
    let p = || args.p.ok_or_else(|| missing("p"));
    let count = || args.count.ok_or_else(|| missing("count"));
    let template = match args.template {
        TemplateArg::Rect => Template::Rect {
            m: m()?,
            n: n()?,
            p: p()?,
        },
        TemplateArg::Circle => Template::Circle { r: r()?, p: p()? },
        TemplateArg::Gradient => Template::Gradient { r: r()?, p: p()? },
        TemplateArg::Lines => Template::Lines {
            m: m()?,
            n: n()?,
            count: count()?,
        },
    };
    let symmetry = match args.symmetry {
        SymmetryArg::None => Symmetry::None,
        SymmetryArg::Horizontal => Symmetry::Horizontal,
        SymmetryArg::Diagonal => Symmetry::Diagonal,
        SymmetryArg::Centre => Symmetry::Centre,
        SymmetryArg::TwoAxes => Symmetry::TwoAxes,
    };
    Ok(SoupKind { template, symmetry })
}

fn load_stats(out: &Path, kind: &SoupKind) -> Result<StatsFile, String> {
    StatsFile::load_or_new(out, kind).map_err(|e| stats_error(out, kind, e))
}

fn stats_error(out: &Path, kind: &SoupKind, e: impl std::fmt::Display) -> String {
    let path = StatsFile::path(out, kind);
    format!("statistics file {}: {e}", path.display())
}

/// Checks that `out` takes a new file, leaving nothing behind, and that the
/// statistics file, if one is kept, is not read-only.
fn check_writable(out: &Path, stats: Option<&Path>) -> Result<(), String> {
    if let Some(path) = stats
        && fs::metadata(path).is_ok_and(|m| m.permissions().readonly())
    {
        return Err(format!("statistics file {} is read-only", path.display()));
    }
    let probe = out.join(format!(".life-observer-probe-{}", std::process::id()));
    fs::File::create_new(&probe)
        .and_then(|_| fs::remove_file(&probe))
        .map_err(|e| format!("cannot write in {}: {e}", out.display()))
}

/// Adds the totals of this run to the statistics file, which is read again in
/// case another run has saved since the start. If that fails, the totals go to
/// a file of their own, named in the error.
fn save_totals(out: &Path, totals: &StatsFile, catalogue: &Catalogue) -> Result<(), String> {
    merge_into_file(out, totals, catalogue).map_err(|why| match totals.save_unsaved(out) {
        Ok(path) => format!(
            "{why}\nthe totals of this run not saved there are in {}",
            path.display()
        ),
        Err(e) => format!("{why}\nthe totals of this run could not be written either: {e}"),
    })
}

/// Adds `totals` to the statistics file as it is now; a file that cannot be
/// merged into is left as it is.
fn merge_into_file(out: &Path, totals: &StatsFile, catalogue: &Catalogue) -> Result<(), String> {
    let kind = &totals.soup;
    load_stats(out, kind).and_then(|mut file| {
        file.merge(totals);
        file.name_patterns(catalogue);
        file.save(out).map_err(|e| stats_error(out, kind, e))
    })
}

/// A base seed that differs from run to run.
fn random_seed() -> u64 {
    // `RandomState` is keyed from the operating system's random numbers.
    RandomState::new().hash_one(SystemTime::now())
}

/// Runs every soup of the job and returns the sum over the workers. The
/// workers hand over their counts now and then; they go to `unsaved`, which is
/// saved at most once per `checkpoint_every`.
fn run_soups(job: &Job, threads: usize, unsaved: &mut Unsaved) -> StatsFile {
    // No more threads than soups.
    let threads = threads.min(usize::try_from(job.soups).unwrap_or(usize::MAX));
    thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        for _ in 0..threads {
            let sender = sender.clone();
            scope.spawn(move || work(job, &sender));
        }
        drop(sender);
        let mut totals = StatsFile::new(&job.kind);
        let mut saved_at = Instant::now();
        // Ends when every worker has finished.
        for counts in receiver {
            totals.merge(&counts);
            unsaved.add(&counts);
            if saved_at.elapsed() >= job.checkpoint_every {
                unsaved.checkpoint();
                saved_at = Instant::now();
            }
        }
        totals
    })
}

/// One worker thread: runs soups until none are left, handing over its counts
/// at most once per `checkpoint_every` and at the end.
fn work(job: &Job, hand_over: &Sender<StatsFile>) {
    let mut stats = StatsFile::new(&job.kind);
    // Patterns found in one soup are recognised sooner in the next; no census
    // depends on them.
    let mut known = job.index.clone();
    let mut handed_at = Instant::now();
    loop {
        let index = job.next.fetch_add(1, Ordering::Relaxed);
        if index >= job.soups {
            break;
        }
        let spec = SoupSpec {
            kind: job.kind.clone(),
            seed: derive_seed(job.base_seed, index),
        };
        let taken = mem::take(&mut known);
        let ran = catch_unwind(AssertUnwindSafe(|| {
            let cells = generate(&spec);
            let (result, back) = (job.run)(&cells, taken, job.step_limit);
            (cells, result, back)
        }));
        let Ok((cells, result, back)) = ran else {
            // The index went with the panic.
            known = job.index.clone();
            eprintln!(
                "error: soup with seed {:#018x} failed and is not counted",
                spec.seed
            );
            job.soup_failed.store(true, Ordering::Relaxed);
            continue;
        };
        known = back;
        stats.add(&result);
        if result.outcome == Outcome::StepLimit
            && let Err(e) = write_unsettled(job.out, &spec, &cells)
        {
            eprintln!(
                "error: unsettled soup with seed {:#018x} was not saved: {e}",
                spec.seed
            );
            job.save_failed.store(true, Ordering::Relaxed);
        }
        if handed_at.elapsed() >= job.checkpoint_every {
            let counts = mem::replace(&mut stats, StatsFile::new(&job.kind));
            // The receiver lives until every worker has finished.
            let _ = hand_over.send(counts);
            handed_at = Instant::now();
        }
    }
    let _ = hand_over.send(stats);
}

/// Prints the counts of `totals` and its patterns, most frequent first.
fn print_summary(totals: &StatsFile, catalogue: &Catalogue) {
    println!(
        "soups run: {}, settled: {}, unsettled: {}",
        totals.soups_run, totals.soups_settled, totals.soups_unsettled
    );
    let mut patterns: Vec<_> = totals.patterns.iter().collect();
    // Stable, so equal counts keep the order of the shapes.
    patterns.sort_by_key(|(_, stat)| std::cmp::Reverse(stat.occurrences));
    let rows: Vec<_> = patterns
        .into_iter()
        .map(|(rle, stat)| {
            let key = PatternKey::from_rle(rle).expect("counted patterns are periodic");
            (display_name(catalogue, &from_key(&key)), stat)
        })
        .collect();
    let width = rows.iter().map(|(name, _)| name.len()).max().unwrap_or(0);
    let width = width.max("name".len());
    println!(
        "{:width$}  {:10}  {:>6}  {:>11}  {:>9}",
        "name", "category", "period", "occurrences", "per cell"
    );
    for (name, stat) in rows {
        let category = match stat.category {
            Category::Still => "still",
            Category::Oscillator => "oscillator",
            Category::Ship => "ship",
            Category::Other => "other",
        };
        println!(
            "{name:width$}  {category:10}  {:>6}  {:>11}  {:>9.3e}",
            stat.period,
            stat.occurrences,
            totals.per_cell(stat.occurrences)
        );
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn kind() -> SoupKind {
        SoupKind {
            template: Template::Rect { m: 8, n: 8, p: 0.5 },
            symmetry: Symmetry::None,
        }
    }

    /// The reference catalogue, for the tests that name patterns.
    fn etalon() -> &'static Catalogue {
        static CATALOGUE: std::sync::LazyLock<Catalogue> =
            std::sync::LazyLock::new(Catalogue::etalon);
        &CATALOGUE
    }

    fn stats_of(soups: u64) -> StatsFile {
        let mut stats = StatsFile::new(&kind());
        stats.soups_run = soups;
        stats.soups_unsettled = soups;
        stats
    }

    /// The error names a side file that holds `stats_of(7)`.
    fn assert_kept(out: &Path, error: &str) {
        let name = format!(
            "stats-{}.unsaved-{}.json",
            kind().slug(),
            std::process::id()
        );
        assert!(error.contains(&name), "{error}");
        let copy = tempfile::tempdir().expect("a temporary directory");
        let path = StatsFile::path(copy.path(), &kind());
        fs::copy(out.join(&name), &path).expect("the side file exists");
        assert_eq!(load_stats(copy.path(), &kind()), Ok(stats_of(7)));
    }

    #[test]
    fn totals_are_kept_when_the_file_cannot_be_read() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = StatsFile::path(dir.path(), &kind());
        fs::write(&path, "{").expect("written");
        let error = save_totals(dir.path(), &stats_of(7), etalon()).expect_err("refused");
        assert_eq!(fs::read_to_string(&path).expect("read"), "{");
        assert_kept(dir.path(), &error);
    }

    #[test]
    fn totals_are_kept_when_the_file_cannot_be_saved() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        save_totals(dir.path(), &stats_of(2), etalon()).expect("saved");
        // A directory where `StatsFile::save` puts its temporary file.
        let path = StatsFile::path(dir.path(), &kind());
        let mut temporary = path.clone().into_os_string();
        temporary.push(format!(".{}.tmp", std::process::id()));
        fs::create_dir(temporary).expect("created");
        let error = save_totals(dir.path(), &stats_of(7), etalon()).expect_err("not saved");
        assert_eq!(load_stats(dir.path(), &kind()), Ok(stats_of(2)));
        assert_kept(dir.path(), &error);
    }

    fn job(out: &Path, soups: u64, run: RunSoup) -> Job<'_> {
        Job {
            kind: kind(),
            base_seed: 7,
            soups,
            step_limit: STEP_LIMIT,
            out,
            checkpoint_every: Duration::ZERO,
            run,
            index: PatternIndex::new(&Catalogue::etalon()),
            next: AtomicU64::new(0),
            save_failed: AtomicBool::new(false),
            soup_failed: AtomicBool::new(false),
        }
    }

    /// Runs `job` on `threads` workers and saves what is left at the end.
    fn run_and_finish(job: &Job, threads: usize) -> StatsFile {
        let mut unsaved = Unsaved::new(Some(job.out), &job.kind, etalon());
        let totals = run_soups(job, threads, &mut unsaved);
        unsaved.finish().expect("saved");
        totals
    }

    #[test]
    fn checkpoints_save_while_the_run_goes_on() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let job = job(dir.path(), 30, run_fast_with_limit);
        let mut unsaved = Unsaved::new(Some(dir.path()), &kind(), etalon());
        let totals = run_soups(&job, 3, &mut unsaved);
        assert_eq!(totals.soups_run, 30);
        // With no time between checkpoints, every hand-over is already saved.
        assert_eq!(load_stats(dir.path(), &kind()), Ok(totals.clone()));
        unsaved.finish().expect("saved");
        assert_eq!(load_stats(dir.path(), &kind()), Ok(totals));
    }

    #[test]
    fn totals_do_not_depend_on_threads_or_checkpoints() {
        let once = tempfile::tempdir().expect("a temporary directory");
        let often = tempfile::tempdir().expect("a temporary directory");
        let mut saved_once = job(once.path(), 40, run_fast_with_limit);
        saved_once.checkpoint_every = Duration::MAX;
        let one_thread = run_and_finish(&saved_once, 1);
        let four_threads = run_and_finish(&job(often.path(), 40, run_fast_with_limit), 4);
        assert_eq!(one_thread, four_threads);
        assert_eq!(load_stats(once.path(), &kind()), Ok(one_thread));
        assert_eq!(load_stats(often.path(), &kind()), Ok(four_threads));
    }

    #[test]
    fn a_panicking_soup_loses_only_itself() {
        fn panics_on_third_call(
            cells: &[Cell],
            index: PatternIndex,
            limit: u64,
        ) -> (RunResult, PatternIndex) {
            static CALLS: AtomicU64 = AtomicU64::new(0);
            if CALLS.fetch_add(1, Ordering::Relaxed) == 2 {
                panic!("a soup that fails on purpose");
            }
            run_fast_with_limit(cells, index, limit)
        }
        let dir = tempfile::tempdir().expect("a temporary directory");
        let job = job(dir.path(), 10, panics_on_third_call);
        let totals = run_and_finish(&job, 2);
        assert_eq!(totals.soups_run, 9);
        assert!(job.soup_failed.load(Ordering::Relaxed));
        assert_eq!(load_stats(dir.path(), &kind()), Ok(totals));
    }

    #[test]
    fn refused_checkpoint_is_kept_for_the_next_one() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = StatsFile::path(dir.path(), &kind());
        fs::write(&path, "{").expect("written");
        let mut unsaved = Unsaved::new(Some(dir.path()), &kind(), etalon());
        unsaved.add(&stats_of(3));
        unsaved.checkpoint();
        assert_eq!(fs::read_to_string(&path).expect("read"), "{");
        unsaved.add(&stats_of(4));
        stats_of(2).save(dir.path()).expect("repaired");
        unsaved.checkpoint();
        assert_eq!(load_stats(dir.path(), &kind()), Ok(stats_of(9)));
        unsaved.finish().expect("saved");
        assert_eq!(load_stats(dir.path(), &kind()), Ok(stats_of(9)));
    }

    #[test]
    fn side_file_holds_only_what_no_checkpoint_saved() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let mut unsaved = Unsaved::new(Some(dir.path()), &kind(), etalon());
        unsaved.add(&stats_of(2));
        unsaved.checkpoint();
        let path = StatsFile::path(dir.path(), &kind());
        fs::write(&path, "{").expect("written");
        unsaved.add(&stats_of(7));
        unsaved.checkpoint();
        let error = unsaved.finish().expect_err("refused");
        assert_eq!(fs::read_to_string(&path).expect("read"), "{");
        assert_kept(dir.path(), &error);
    }

    #[test]
    fn writable_check_leaves_nothing() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let stats = StatsFile::path(dir.path(), &kind());
        assert_eq!(check_writable(dir.path(), Some(&stats)), Ok(()));
        assert_eq!(fs::read_dir(dir.path()).expect("listed").count(), 0);
    }

    #[test]
    fn directory_that_takes_no_new_file_is_refused() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let missing = dir.path().join("missing");
        let error = check_writable(&missing, None).expect_err("refused");
        assert!(error.contains("missing"), "{error}");
    }
}
