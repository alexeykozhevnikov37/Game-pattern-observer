//! Empirical guard for the §7 heuristic: evicting ships must never change
//! how a soup ends.

use std::ops::Range;

use life_core::Universe;
use life_core::catalogue::Catalogue;
use life_core::classifier::Classifier;
use life_core::index::PatternIndex;
use life_core::sim::{Outcome, run_live};
use life_core::soup::{SoupKind, SoupSpec, Symmetry, Template, generate};

/// For each seed of a 20×20 soup at density 0.5: the census of a live run
/// (with eviction) equals the census of the same soup run long past that
/// generation with nothing removed. Seeds that hit the step limit are skipped.
fn compare(seeds: Range<u64>) {
    let start = std::time::Instant::now();
    let kind = SoupKind {
        template: Template::Rect {
            m: 20,
            n: 20,
            p: 0.5,
        },
        symmetry: Symmetry::None,
    };
    let mut index = PatternIndex::new(&Catalogue::builtin());
    let mut compared = 0;
    for seed in seeds {
        let cells = generate(&SoupSpec {
            kind: kind.clone(),
            seed,
        });
        let (a, back) = run_live(&cells, index);
        index = back;
        if a.outcome == Outcome::StepLimit {
            continue;
        }
        let mut u = Universe::from_cells(cells);
        while u.generation() < a.generation + 2000 {
            u.step();
        }
        let mut c = Classifier::new(index, u32::MAX);
        c.observe(&mut u);
        for _ in 0..130 {
            u.step();
            c.observe(&mut u);
        }
        assert!(c.settled(), "seed {seed}");
        assert_eq!(a.census, c.census(), "seed {seed}");
        index = c.into_index();
        compared += 1;
    }
    println!("{compared} soups compared in {:?}", start.elapsed());
}

#[test]
fn eviction_never_changes_census_quick() {
    compare(0..10);
}

#[test]
#[ignore = "about 25 s with --release: run with --ignored"]
fn eviction_never_changes_census() {
    compare(0..200);
}
