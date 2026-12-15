//! The acceptance test: the GUI's live run and the headless fast run reach
//! the same outcome and census for the same starting cells (spec §10).

use std::time::Instant;

use life_core::catalogue::Catalogue;
use life_core::fast::run_fast;
use life_core::index::PatternIndex;
use life_core::sim::run_live;
use life_core::soup::{SoupKind, SoupSpec, Symmetry, Template, generate};

/// The soup kinds of the plan with their full seed counts.
fn kinds() -> Vec<(SoupKind, u64)> {
    let kind = |template, symmetry| SoupKind { template, symmetry };
    vec![
        (
            kind(
                Template::Rect {
                    m: 16,
                    n: 16,
                    p: 0.5,
                },
                Symmetry::None,
            ),
            3000,
        ),
        (
            kind(
                Template::Rect {
                    m: 48,
                    n: 48,
                    p: 0.37,
                },
                Symmetry::None,
            ),
            300,
        ),
        (
            kind(Template::Circle { r: 20, p: 0.5 }, Symmetry::Centre),
            100,
        ),
        (
            kind(Template::Gradient { r: 30, p: 0.9 }, Symmetry::TwoAxes),
            100,
        ),
        (
            kind(
                Template::Lines {
                    m: 40,
                    n: 40,
                    count: 12,
                },
                Symmetry::Diagonal,
            ),
            100,
        ),
    ]
}

/// Runs seeds `0..count / divisor` of every kind both ways and compares.
fn compare(divisor: u64) {
    let start = Instant::now();
    let (mut live_index, mut fast_index) = (
        PatternIndex::new(&Catalogue::builtin()),
        PatternIndex::new(&Catalogue::builtin()),
    );
    for (kind, count) in kinds() {
        for seed in 0..count / divisor {
            let spec = SoupSpec {
                kind: kind.clone(),
                seed,
            };
            let cells = generate(&spec);
            let (live, back) = run_live(&cells, live_index);
            live_index = back;
            let (fast, back) = run_fast(&cells, fast_index);
            fast_index = back;
            assert_eq!(
                (live.outcome, &live.census),
                (fast.outcome, &fast.census),
                "{spec:?}: live at {}, fast at {}",
                live.generation,
                fast.generation
            );
            assert_eq!(live.initial_population, fast.initial_population);
        }
    }
    println!("compared in {:?}", start.elapsed());
}

/// A thirtieth of the seeds of every kind, through the same code.
#[test]
fn matches_between_live_and_fast_quick() {
    compare(30);
}

#[test]
#[ignore = "about 25 min: run with --ignored, preferably with --release"]
fn matches_between_live_and_fast() {
    compare(1);
}
