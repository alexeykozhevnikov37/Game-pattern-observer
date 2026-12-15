//! Performance checks for both soup scales (plan Task 12). Run with
//! `cargo test -p life-core --release --test perf -- --ignored --nocapture`,
//! one at a time and with nothing else heavy running.
//!
//! Measured 2026-12-16 (release, one thread, Windows 10 desktop, nothing else
//! heavy running): medians of three runs each, alternating between the old
//! classifier (grouping, solo tests and a shape cache) and the current one
//! (mask index and observation).
//!
//! | check                    | budget       | old classifier       | now                  |
//! |--------------------------|--------------|----------------------|----------------------|
//! | tiny_soups_throughput    | >= 2,000/s   | 19/s (1,060 s)       | 42/s (471 s)         |
//! | huge_soup_fast           | <= 60 s      | 11.8 s               | 11.4 s               |
//! | huge_soup_live_overhead  | <= 5x bare   | 41.3x (45.9 s / 1.10 s) | 21.3x (23.3 s / 1.10 s) |
//!
//! Two budgets are still missed. In the huge live soup the engine's own step
//! is about a twentieth of the time. The rest is split roughly evenly between
//! checking tracked objects against their next phase, matching masks around
//! loose cells, and fingerprinting areas to find repeats.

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
