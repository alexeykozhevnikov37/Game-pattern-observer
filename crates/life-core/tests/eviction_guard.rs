//! Empirical guard for the §7 heuristic: evicting ships must never change
//! how a soup ends.

use life_core::Universe;
use life_core::classifier::Classifier;
use life_core::pattern::ShapeCache;
use life_core::sim::{Outcome, run_live};
use life_core::soup::{SoupKind, SoupSpec, Symmetry, Template, generate};

#[test]
fn eviction_never_changes_census() {
    let start = std::time::Instant::now();
    let kind = SoupKind {
        template: Template::Rect {
            m: 20,
            n: 20,
            p: 0.5,
        },
        symmetry: Symmetry::None,
    };
    let mut cache = ShapeCache::default();
    let mut compared = 0;
    for seed in 0..2000 {
        let cells = generate(&SoupSpec {
            kind: kind.clone(),
            seed,
        });
        let (a, back) = run_live(&cells, cache);
        cache = back;
        if a.outcome == Outcome::StepLimit {
            continue;
        }
        // The same soup with nothing removed, long after it settled.
        let mut u = Universe::from_cells(cells);
        while u.generation() < a.generation + 2000 {
            u.step();
        }
        let mut c = Classifier::new(cache, u32::MAX);
        c.observe(&mut u);
        for _ in 0..130 {
            u.step();
            c.observe(&mut u);
        }
        assert_eq!(a.census, c.census(), "seed {seed}");
        cache = c.into_cache();
        compared += 1;
    }
    println!("{compared} soups compared in {:?}", start.elapsed());
}
