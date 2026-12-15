//! The acceptance test: the GUI's live run and the headless fast run reach
//! the same outcome and census for the same starting cells (spec §10).

use std::time::Instant;

use life_core::catalogue::Catalogue;
use life_core::fast::run_fast;
use life_core::index::PatternIndex;
use life_core::pattern::{Category, PatternKey};
use life_core::sim::{Outcome, run_live};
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
            let at = format!(
                "{spec:?}: live at {}, fast at {}",
                live.generation, fast.generation
            );
            assert_eq!(live.outcome, fast.outcome, "{at}");
            // What was last recognised in a soup that never settles may depend
            // on the index; such a soup is in no statistics.
            if live.outcome == Outcome::Settled {
                assert_eq!(live.census, fast.census, "{at}");
            }
            assert_eq!(live.initial_population, fast.initial_population);
        }
    }
    println!("compared in {:?}", start.elapsed());
}

/// The keys of the ships in the builtin catalogue.
fn ship_keys() -> Vec<PatternKey> {
    let catalogue = Catalogue::builtin();
    let ships = catalogue.entries().iter();
    ships
        .filter(|e| e.category == Category::Ship)
        .map(|e| PatternKey::from_rle(&e.rle).expect("periodic"))
        .collect()
}

/// The index decides only how soon a pattern is recognised.
#[test]
fn census_does_not_depend_on_the_index() {
    let full = PatternIndex::new(&Catalogue::builtin());
    // Unknown ships are never found, so the ships have to be known.
    let ships = ship_keys();
    // With few patterns known, parts of unknown ones often look like known ones.
    let common = ["2o$2o!", "3o!"].map(|body| PatternKey::from_rle(body).expect("periodic"));
    let few = PatternIndex::from_keys(ships.iter().chain(&common));
    let ships = PatternIndex::from_keys(&ships);
    let mut warm = full.clone();
    for seed in 0..40 {
        let (kind, _) = kinds().swap_remove(0);
        let cells = generate(&SoupSpec { kind, seed });
        let expected = run_fast(&cells, full.clone()).0;
        let (warmed, back) = run_fast(&cells, warm);
        warm = back;
        let runs = [
            ("warm", warmed),
            (
                "none kept",
                run_fast(&cells, full.clone().with_found_limit(0)).0,
            ),
            ("only ships", run_fast(&cells, ships.clone()).0),
            ("few", run_fast(&cells, few.clone()).0),
        ];
        for (name, r) in runs {
            assert_eq!(
                (r.outcome, &r.census),
                (expected.outcome, &expected.census),
                "seed {seed}, index: {name}"
            );
        }
    }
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
