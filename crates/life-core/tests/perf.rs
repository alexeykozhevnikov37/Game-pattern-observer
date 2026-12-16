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
//! Measured 2026-12-16, after patterns sleep while their tiles repeat a recorded
//! cycle (sleeping patterns design). The machine was not quiet that day: the
//! same run varied up to threefold, so old and new were run in turn.
//!
//! | check                    | budget       | before               | now                  |
//! |--------------------------|--------------|----------------------|----------------------|
//! | settled_strip_step_time  | <= 1.0 ms    | 1.5 ms a step        | 0.7 ms a step        |
//! | huge_soup_live_overhead  | <= 5x bare   | 32.6 s, 94.8 s, 90.4 s | 29.1 s, 40.9 s, 66.3 s |
//!
//! In the calm part of the strip the engine's own step was then about 0.43 ms
//! of the 0.7 ms, and the classifier about 0.28 ms: going through all objects
//! to age them, comparing recorded tiles, and judging the ships.
//!
//! Measured 2026-12-16, after a changed tile wakes a neighbour only when the
//! edge or corner they share changed. Old and new were run in turn; medians of
//! the three rounds of four in which the machine was quiet.
//!
//! | check                    | budget       | before               | now                  |
//! |--------------------------|--------------|----------------------|----------------------|
//! | settled_strip_step_time  | <= 1.0 ms    | 0.58 ms a step       | 0.38 ms a step       |
//! | huge_soup_fast           | <= 60 s      | 11.1 s               | 10.3 s               |
//! | huge_soup_live_overhead  | <= 5x bare   | 26.4 s / 1.20 s bare | 27.2 s / 1.05 s bare |
//!
//! Two budgets are still missed. In the huge live soup the engine's own step
//! is about a twentieth of the time. The rest is split roughly evenly between
//! checking tracked objects against their next phase, matching masks around
//! loose cells, and fingerprinting areas to find repeats.
//!
//! Measured 2026-12-17, after the big soup speed-ups. Old and new release
//! builds were run in turn. Another process was compiling and testing for much
//! of the time, so the strip and the huge soups are medians of three runs each
//! with no build tool seen running, and the tiny soups are medians of all runs
//! (eight old, seven new, 99 s to 332 s for the same work).
//!
//! | check                    | budget       | before                 | now                    |
//! |--------------------------|--------------|------------------------|------------------------|
//! | tiny_soups_throughput    | >= 2,000/s   | 123/s (162 s)          | 159/s (126 s)          |
//! | huge_soup_fast           | <= 60 s      | 9.9 s                  | 3.3 s                  |
//! | huge_soup_live_overhead  | <= 5x bare   | 22.8 s / 0.96 s bare   | 22.4 s / 1.11 s bare   |
//! | settled_strip_step_time  | <= 1.0 ms    | 0.38 ms a step         | 0.55 ms a step         |
//!
//! `huge_soup_fast` is no longer comparable: no check starts in its 2,000
//! steps now, so it times bare stepping only. It says nothing about the speed
//! of checks. The calm step of the strip got slower, and so did bare stepping
//! of the huge soup.
//!
//! Both were fixed the same day: only awake still lifes are looked at cell by
//! cell, and a step reuses the buffers of the last one. Medians of three runs
//! of the fixed build alone, with nothing else building; the old and before-fix
//! figures of the strip are those above.
//!
//! | check                    | budget       | now                     |
//! |--------------------------|--------------|-------------------------|
//! | settled_strip_step_time  | <= 1.0 ms    | 0.37 ms a step          |
//! | huge_soup_live_overhead  | <= 5x bare   | 21.5 s / 0.62 s bare    |
//!
//! The ratio of the huge soup is higher than before (about 35x) because bare
//! stepping got faster.

use std::time::{Duration, Instant};

use life_core::catalogue::Catalogue;
use life_core::fast::{run_fast, run_fast_checks_only};
use life_core::index::PatternIndex;
use life_core::sim::{EVICT_DELAY, Outcome, Simulation};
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
    let mut index = PatternIndex::new(&Catalogue::etalon());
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
    let (r, _) = run_fast_checks_only(&cells, PatternIndex::new(&Catalogue::etalon()), GENERATIONS);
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
    let mut sim = Simulation::new(&cells, PatternIndex::new(&Catalogue::etalon()), EVICT_DELAY);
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

/// The long strip the owner watches in the GUI. From about generation 4,500
/// on it is ash that mostly sleeps, with gliders flying away; now and then
/// one of them hits something and a few cells are red for a while.
#[test]
#[ignore = "timing: run in release with --ignored --nocapture"]
fn settled_strip_step_time() {
    let cells = generate(&SoupSpec {
        kind: SoupKind {
            template: Template::Rect {
                m: 4000,
                n: 5,
                p: 0.5,
            },
            symmetry: Symmetry::None,
        },
        seed: 1,
    });
    // The best of three runs: anything else busy on the machine only adds.
    const CALM_FROM: u64 = 4_500;
    let mut best: Option<(Duration, Duration)> = None;
    for _ in 0..3 {
        let mut sim = Simulation::new(&cells, PatternIndex::new(&Catalogue::etalon()), EVICT_DELAY);
        let (mut chaotic, mut calm) = (Duration::ZERO, Duration::ZERO);
        let outcome = loop {
            let start = Instant::now();
            let outcome = sim.step();
            if sim.universe.generation() <= CALM_FROM {
                chaotic += start.elapsed();
            } else {
                calm += start.elapsed();
            }
            if let Some(outcome) = outcome {
                break outcome;
            }
        };
        assert_eq!(
            (outcome, sim.universe.generation()),
            (Outcome::Settled, 9_771)
        );
        if best.is_none_or(|(_, c)| calm < c) {
            best = Some((chaotic, calm));
        }
    }
    let (chaotic, calm) = best.expect("three runs");
    let mean = calm.as_secs_f64() * 1e3 / (9_771 - CALM_FROM) as f64;
    println!(
        "4000x5 soup: {chaotic:?} to generation {CALM_FROM}, then {calm:?}, {mean:.2} ms a step"
    );
    assert!(mean <= 1.0, "{mean:.2} ms a calm step, budget 1.0 ms");
}
