//! The headless runner: many soups on many threads, pattern statistics
//! accumulated per kind of soup, and the unsettled soups saved (spec §10).

use std::hash::{BuildHasher, RandomState};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::SystemTime;

use clap::{Parser, ValueEnum};
use life_core::STEP_LIMIT;
use life_core::catalogue::{Catalogue, CatalogueError, display_name};
use life_core::fast::run_fast_with_limit;
use life_core::pattern::{Category, PatternKey, ShapeCache, from_key};
use life_core::rng::derive_seed;
use life_core::sim::Outcome;
use life_core::soup::{SoupKind, SoupSpec, Symmetry, Template, generate, validate};
use life_core::stats::{StatsFile, write_unsettled};

/// Exit code for an argument, catalogue or statistics file error.
const BAD_INPUT: u8 = 2;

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
    /// Worker threads [default: one per processor].
    #[arg(long)]
    threads: Option<NonZeroUsize>,
    /// Base seed of the run [default: random].
    #[arg(long)]
    seed: Option<u64>,
    /// Directory for the statistics and the unsettled soups.
    #[arg(long, default_value = ".")]
    out: PathBuf,
    /// Pattern names [default: catalogue.json beside the program].
    #[arg(long)]
    catalogue: Option<PathBuf>,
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
    /// The index of the next soup to run.
    next: AtomicU64,
    /// Set if an unsettled soup could not be saved.
    save_failed: AtomicBool,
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
    let out = args.out.as_path();
    if out.exists() && !out.is_dir() {
        return Err(format!("{} is not a directory", out.display()));
    }
    // A limit set for a test would not belong in the statistics.
    let keep_stats = args.step_limit_for_test.is_none();
    if keep_stats {
        // Only to refuse a bad file now rather than after the run.
        load_stats(out, &kind)?;
    }
    let catalogue_path = args
        .catalogue
        .clone()
        .unwrap_or_else(Catalogue::default_path);
    let catalogue = Catalogue::load_or_init(&catalogue_path).map_err(|e| {
        let why = match e {
            CatalogueError::Io(e) => e.to_string(),
            CatalogueError::Corrupt(why) => format!("the file is corrupt: {why}"),
            other => format!("{other:?}"),
        };
        format!("catalogue {}: {why}", catalogue_path.display())
    })?;
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;

    let job = Job {
        kind,
        base_seed: args.seed.unwrap_or_else(random_seed),
        soups: args.soups,
        step_limit: args.step_limit_for_test.unwrap_or(STEP_LIMIT),
        out,
        next: AtomicU64::new(0),
        save_failed: AtomicBool::new(false),
    };
    let threads = args
        .threads
        .or_else(|| thread::available_parallelism().ok())
        .map_or(1, NonZeroUsize::get);
    let totals = run_soups(&job, threads);

    // Saved before printing, and read again in case another run has saved.
    let saved = if keep_stats {
        load_stats(out, &job.kind).and_then(|mut file| {
            file.merge(&totals);
            file.save(out).map_err(|e| stats_error(out, &job.kind, e))
        })
    } else {
        Ok(())
    };
    print_summary(job.base_seed, &totals, &catalogue);
    saved?;
    Ok(if job.save_failed.into_inner() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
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

/// A base seed that differs from run to run.
fn random_seed() -> u64 {
    // `RandomState` is keyed from the operating system's random numbers.
    RandomState::new().hash_one(SystemTime::now())
}

/// Runs every soup of the job and returns the sum over the workers.
fn run_soups(job: &Job, threads: usize) -> StatsFile {
    // No more threads than soups.
    let threads = threads.min(usize::try_from(job.soups).unwrap_or(usize::MAX));
    thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(|| work(job))).collect();
        let mut totals = StatsFile::new(&job.kind);
        for worker in workers {
            totals.merge(&worker.join().expect("a worker thread panicked"));
        }
        totals
    })
}

/// One worker thread: runs soups until none are left.
fn work(job: &Job) -> StatsFile {
    let mut stats = StatsFile::new(&job.kind);
    // Verdicts depend only on the shape, so the cache serves every soup.
    let mut cache = ShapeCache::default();
    loop {
        let index = job.next.fetch_add(1, Ordering::Relaxed);
        if index >= job.soups {
            return stats;
        }
        let spec = SoupSpec {
            kind: job.kind.clone(),
            seed: derive_seed(job.base_seed, index),
        };
        let cells = generate(&spec);
        let (result, back) = run_fast_with_limit(&cells, cache, job.step_limit);
        cache = back;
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
    }
}

/// Prints the counts of this run and its patterns, most frequent first.
fn print_summary(base_seed: u64, totals: &StatsFile, catalogue: &Catalogue) {
    println!("base seed: {base_seed}");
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
