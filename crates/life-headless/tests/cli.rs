//! Runs the built binary in a temporary directory.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use life_core::rng::derive_seed;
use life_core::soup::{SoupKind, SoupSpec, Symmetry, Template, generate};
use life_core::stats::{StatsFile, read_soup};
use tempfile::TempDir;

const RECT: &str = "--template rect --m 16 --n 16 --p 0.5";
const RECT_STATS: &str = "stats/rect-16x16-p0.5-none.json";

fn rect_kind(m: u32, n: u32, p: f64) -> SoupKind {
    SoupKind {
        template: Template::Rect { m, n, p },
        symmetry: Symmetry::None,
    }
}

/// Runs the binary with the space-separated `args`, writing into `dir`.
fn run(dir: &Path, args: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_life-headless"))
        .args(args.split_whitespace())
        .arg("--out")
        .arg(dir)
        .output()
        .expect("the binary runs")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("UTF-8")
}

/// The stdout of a run that must succeed.
fn succeed(dir: &Path, args: &str) -> String {
    let output = run(dir, args);
    let stderr = text(&output.stderr);
    assert!(output.status.success(), "{args}: {stderr}");
    assert_eq!(stderr, "", "{args}");
    text(&output.stdout)
}

/// The stderr of a run that must fail with exit code 2 and no summary.
fn fail(dir: &Path, args: &str) -> String {
    let output = run(dir, args);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{args}: {stderr}");
    assert_eq!(text(&output.stdout), "", "{args}");
    stderr
}

fn scratch() -> TempDir {
    tempfile::tempdir().expect("a temporary directory")
}

fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("listed")
        .map(|e| {
            e.expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

fn stats(dir: &Path, kind: &SoupKind) -> StatsFile {
    assert!(StatsFile::path(dir, kind).exists());
    StatsFile::load_or_new(dir, kind).expect("a readable file")
}

#[test]
fn runs_and_writes_stats() {
    let dir = scratch();
    let stdout = succeed(dir.path(), &format!("{RECT} --soups 200 --seed 1"));
    assert!(dir.path().join(RECT_STATS).exists());
    let s = stats(dir.path(), &rect_kind(16, 16, 0.5));
    assert_eq!(s.soups_run, 200);
    assert_eq!(s.soups_settled + s.soups_unsettled, 200);
    assert!(stdout.contains("block"), "{stdout}");
    assert!(stdout.contains("base seed: 1\n"), "{stdout}");
    let counts = format!(
        "soups run: 200, settled: {}, unsettled: {}\n",
        s.soups_settled, s.soups_unsettled
    );
    assert!(stdout.contains(&counts), "{stdout}");

    // The rate is per cell of the soup's area, dead cells included.
    let blocks = &s.patterns["2o$2o!"];
    let rate = blocks.occurrences as f64 / (s.soups_settled * 16 * 16) as f64;
    let row = stdout
        .lines()
        .find(|l| l.starts_with("block "))
        .expect("a row for the block");
    assert!(row.ends_with(&format!(" {rate:.3e}")), "{row}: {rate:.3e}");

    // Most frequent first.
    let occurrences: Vec<u64> = stdout
        .lines()
        .skip_while(|l| !l.starts_with("name"))
        .skip(1)
        .take_while(|l| !l.is_empty())
        .map(|l| {
            let mut fields = l.split_whitespace().rev().skip(1);
            fields.next().and_then(|n| n.parse().ok()).expect("a count")
        })
        .collect();
    assert_eq!(occurrences.len(), s.patterns.len(), "{stdout}");
    assert!(occurrences.is_sorted_by(|a, b| a >= b), "{stdout}");
}

#[test]
fn thread_count_does_not_change_totals() {
    let (one, four) = (scratch(), scratch());
    for (dir, threads) in [(&one, 1), (&four, 4)] {
        let args = format!("{RECT} --soups 200 --seed 5 --threads {threads}");
        succeed(dir.path(), &args);
    }
    let read = |dir: &TempDir| fs::read_to_string(dir.path().join(RECT_STATS)).expect("read");
    assert_eq!(read(&one), read(&four));
}

#[test]
fn second_run_accumulates() {
    let dir = scratch();
    succeed(dir.path(), &format!("{RECT} --soups 200 --seed 1"));
    let stdout = succeed(dir.path(), &format!("{RECT} --soups 200 --seed 1"));
    // This run first, then the total of every run with these parameters.
    let this_run = stdout.find("soups run: 200,").expect("this run");
    let total = stdout.find("\ntotal").expect("a total section");
    let all = stdout.rfind("soups run: 400,").expect("the total");
    assert!(this_run < total && total < all, "{stdout}");
    assert_eq!(stats(dir.path(), &rect_kind(16, 16, 0.5)).soups_run, 400);
}

#[test]
fn empty_soups_print_zero() {
    let dir = scratch();
    let stdout = succeed(dir.path(), "--template rect --m 16 --n 16 --p 0 --soups 10");
    assert!(
        stdout.contains("soups run: 10, settled: 10, unsettled: 0\n"),
        "{stdout}"
    );
    assert!(
        !stdout.contains("NaN") && !stdout.contains("inf"),
        "{stdout}"
    );
    let s = stats(dir.path(), &rect_kind(16, 16, 0.0));
    assert_eq!((s.soups_settled, s.starting_cells_settled), (10, 0));
}

#[test]
fn rejects_bad_arguments() {
    let dir = scratch();
    let cases = [
        ("--template rect --m 16 --n 16 --p 1.5", "p must be"),
        ("--template rect --m 0 --n 16 --p 0.5", "m must be"),
        (
            "--template rect --m 10 --n 12 --p 0.5 --symmetry diagonal",
            "m and n must be equal",
        ),
        ("--template circle --m 5", "--m is not used"),
        (
            "--template rect --m 16 --n 16 --p 0.5 --catalogue x.json",
            "--catalogue",
        ),
        ("--template circle --r 5", "missing --p"),
        ("--template rect --m 16 --n 16", "missing --p"),
        ("--template lines --m 16 --n 16", "missing --count"),
        (
            "--template rect --m 16 --n 16 --p 0.5 --r 3",
            "--r is not used",
        ),
        (
            "--template rect --m 16 --n 16 --p 0.5 --threads 0",
            "--threads",
        ),
        ("--template hexagon", "--template"),
        (
            "--template rect --m 16 --n 16 --p 0.5 --threads 1000000",
            "--threads must be at most 1024",
        ),
    ];
    for (args, message) in cases {
        let stderr = fail(dir.path(), &format!("{args} --soups 5"));
        assert!(stderr.contains(message), "{args}: {stderr}");
        assert!(files(dir.path()).is_empty(), "{args}");
    }
    let stderr = fail(dir.path(), RECT);
    assert!(stderr.contains("--soups"), "{stderr}");
    assert!(files(dir.path()).is_empty());
}

#[test]
fn bad_files_are_refused_and_nothing_is_written() {
    let bad = RECT_STATS;
    let dir = scratch();
    fs::create_dir_all(dir.path().join("stats")).expect("made");
    fs::write(dir.path().join(bad), "{").expect("written");
    let stderr = fail(dir.path(), &format!("{RECT} --soups 5"));
    assert!(stderr.contains("rect-16x16-p0.5-none.json"), "{stderr}");
    assert_eq!(files(dir.path()), ["stats"]);
    assert_eq!(fs::read_to_string(dir.path().join(bad)).expect("read"), "{");
    // An output directory that is a file.
    let dir = scratch();
    let out = dir.path().join("taken");
    fs::write(&out, "x").expect("written");
    let output = Command::new(env!("CARGO_BIN_EXE_life-headless"))
        .args(RECT.split_whitespace())
        .args(["--soups", "5", "--out"])
        .arg(&out)
        .output()
        .expect("the binary runs");
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("taken"));
    assert_eq!(files(dir.path()), ["taken"]);
}

#[test]
fn read_only_stats_file_is_refused_before_the_run() {
    let dir = scratch();
    succeed(dir.path(), &format!("{RECT} --soups 5 --seed 1"));
    let path = dir.path().join(RECT_STATS);
    let before = fs::read_to_string(&path).expect("read");
    let names = files(dir.path());
    let writable = fs::metadata(&path).expect("metadata").permissions();
    let mut read_only = writable.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&path, read_only).expect("made read-only");

    let stderr = fail(dir.path(), &format!("{RECT} --soups 5 --seed 2"));

    fs::set_permissions(&path, writable).expect("made writable");
    assert!(
        stderr.contains("rect-16x16-p0.5-none.json") && stderr.contains("read-only"),
        "{stderr}"
    );
    assert_eq!(fs::read_to_string(&path).expect("read"), before);
    assert_eq!(files(dir.path()), names);
}

#[test]
fn unsettled_soup_is_saved() {
    let dir = scratch();
    let args = "--template rect --m 32 --n 32 --p 0.5 --soups 3 --seed 7 --step-limit-for-test 10";
    let stdout = succeed(dir.path(), args);
    assert!(
        stdout.contains("soups run: 3, settled: 0, unsettled: 3\n"),
        "{stdout}"
    );
    // No statistics under a limit that is not the real one.
    assert!(!stdout.contains("total"), "{stdout}");
    assert_eq!(files(dir.path()), ["unsettled"]);
    let mut expected = Vec::new();
    for index in 0..3 {
        let spec = SoupSpec {
            kind: rect_kind(32, 32, 0.5),
            seed: derive_seed(7, index),
        };
        let name = format!("rect-32x32-p0.5-none-seed{:016x}.rle", spec.seed);
        let saved = fs::read_to_string(dir.path().join("unsettled").join(&name)).expect("saved");
        let loaded = read_soup(&saved).expect("loads");
        assert_eq!(loaded.cells, generate(&spec));
        assert_eq!(loaded.spec, Some(spec));
        expected.push(name);
    }
    expected.sort();
    assert_eq!(files(&dir.path().join("unsettled")), expected);
}
