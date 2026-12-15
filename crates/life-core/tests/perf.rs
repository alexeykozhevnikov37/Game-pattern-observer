//! Performance checks for both soup scales (plan Task 12). Run with
//! `cargo test -p life-core --release --test perf -- --ignored --nocapture`,
//! one at a time and with nothing else heavy running.
//!
//! Measured 2026-12-15 (release, one thread, Windows 10 desktop that other
//! programs kept about half busy, so timings vary by up to 2x):
//!
//! | check                    | budget       | before Task 12   | after          |
//! |--------------------------|--------------|------------------|----------------|
//! | tiny_soups_throughput    | >= 2,000/s   | 20/s (4.58M shapes cached) | 18/s (40,746 cached) |
//! | huge_soup_fast           | <= 60 s      | 26.7 s           | 16.3 s         |
//! | huge_soup_live_overhead  | <= 5x bare   | 59.6x (94.4 s / 1.58 s) | 20.6x (33.4 s / 1.62 s) |
//!
//! Two budgets are missed. Over 300 tiny 16x16 soups `run_fast` takes about
//! 67 ms per soup, stopping at generation 684 on average; about 37 ms of that
//! is the classifier (regroup: `links` and union-find about a third, solo
//! tests of new shapes about a third) and the rest is stepping. Most of the
//! stepping cost of a lone small pattern is `Universe::step` running the full
//! tile kernel on empty neighbour tiles, which is a cost of the current
//! kernel rather than of 64x64 tiles as such. In the huge soup
//! the per-tick verification of tracked objects and the slow regroups of over
//! a million loose cells are what remain.

use std::time::{Duration, Instant};

use life_core::catalogue::Catalogue;
use life_core::fast::{run_fast, run_fast_checks_only};
use life_core::index::PatternIndex;
use life_core::sim::{EVICT_DELAY, Simulation};
use life_core::soup::{SoupKind, SoupSpec, Symmetry, Template, generate};
use life_core::{Cell, Universe};

fn soup(m: u32, n: u32, seed: u64) -> Vec<Cell> {
    generate(&SoupSpec {
        kind: SoupKind {
            template: Template::Rect { m, n, p: 0.5 },
            symmetry: Symmetry::None,
        },
        seed,
    })
}

#[test]
#[ignore = "timing: run in release with --ignored --nocapture"]
fn tiny_soups_throughput() {
    const SOUPS: u64 = 20_000;
    let soups: Vec<Vec<Cell>> = (0..SOUPS).map(|seed| soup(16, 16, seed)).collect();
    let mut index = PatternIndex::new(&Catalogue::builtin());
    let start = Instant::now();
    for cells in &soups {
        index = run_fast(cells, index).1;
    }
    let elapsed = start.elapsed();
    let rate = SOUPS as f64 / elapsed.as_secs_f64();
    println!(
        "{SOUPS} soups 16x16 in {elapsed:?}: {rate:.0} soups/s, {} patterns found",
        index.found_count()
    );
    assert!(rate >= 2_000.0, "{rate:.0} soups/s, budget 2,000");
}

#[test]
#[ignore = "timing: run in release with --ignored --nocapture"]
fn huge_soup_fast() {
    const GENERATIONS: u64 = 2_000;
    let cells = soup(2000, 2000, 1);
    let start = Instant::now();
    let (r, _) = run_fast_checks_only(
        &cells,
        PatternIndex::new(&Catalogue::builtin()),
        GENERATIONS,
    );
    let elapsed = start.elapsed();
    println!(
        "2000x2000 soup, run_fast to generation {}: {elapsed:?}",
        r.generation
    );
    assert_eq!(r.generation, GENERATIONS);
    assert!(elapsed <= Duration::from_secs(60), "budget 60 s");
}

#[test]
#[ignore = "timing: run in release with --ignored --nocapture"]
fn huge_soup_live_overhead() {
    const GENERATIONS: u64 = 500;
    let cells = soup(2000, 2000, 1);

    let start = Instant::now();
    let mut u = Universe::from_cells(cells.iter().copied());
    while u.generation() < GENERATIONS {
        u.step();
    }
    let bare = start.elapsed();

    let start = Instant::now();
    let mut sim = Simulation::new(
        &cells,
        PatternIndex::new(&Catalogue::builtin()),
        EVICT_DELAY,
    );
    while sim.universe.generation() < GENERATIONS {
        assert!(sim.step().is_none(), "the huge soup settled early");
    }
    let live = start.elapsed();

    let ratio = live.as_secs_f64() / bare.as_secs_f64();
    println!(
        "2000x2000 soup, {GENERATIONS} generations: bare {bare:?}, live {live:?}, {ratio:.2}x"
    );
    assert_eq!(sim.classifier.counts().total(), u.population());
    assert!(ratio <= 5.0, "{ratio:.2}x, budget 5x");
}
