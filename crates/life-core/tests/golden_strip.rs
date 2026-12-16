//! A run pinned to what the classifier gave before patterns could sleep
//! (master at f7697d4): any change in what is counted on any step shows here.

use life_core::catalogue::Catalogue;
use life_core::index::PatternIndex;
use life_core::sim::{EVICT_DELAY, Outcome, Simulation};
use life_core::soup::{SoupKind, SoupSpec, Symmetry, Template, generate};

/// The outcome, its generation, a signature of the counts of every step, and
/// the census, detected and evicted totals of a 600×5 soup.
fn run(seed: u64) -> (Outcome, u64, u64, u64, u64, u64) {
    let cells = generate(&SoupSpec {
        kind: SoupKind {
            template: Template::Rect {
                m: 600,
                n: 5,
                p: 0.5,
            },
            symmetry: Symmetry::None,
        },
        seed,
    });
    let mut sim = Simulation::new(
        &cells,
        PatternIndex::new(&Catalogue::builtin()),
        EVICT_DELAY,
    );
    let mut signature = 0u64;
    loop {
        let outcome = sim.step();
        let c = sim.classifier.counts();
        signature = signature.wrapping_mul(1_000_003).wrapping_add(
            c.still * 7
                + c.oscillator * 13
                + c.ship * 31
                + c.other * 101
                + sim.classifier.loose_count(),
        );
        if let Some(outcome) = outcome {
            return (
                outcome,
                sim.universe.generation(),
                signature,
                sim.classifier.census().values().sum(),
                sim.classifier.detected().values().sum(),
                sim.classifier.evicted().values().sum(),
            );
        }
    }
}

#[test]
fn strips_count_the_same_on_every_step_as_before_sleeping() {
    let golden = [
        (Outcome::Settled, 2_454, 8327780058525422944, 273, 1_621, 18),
        (Outcome::Settled, 4_490, 1182910958792187726, 383, 2_420, 27),
        (
            Outcome::Settled,
            2_240,
            10058178515025760869,
            256,
            1_659,
            13,
        ),
    ];
    for (seed, expected) in (1..).zip(golden) {
        assert_eq!(run(seed), expected, "seed {seed}");
    }
}
