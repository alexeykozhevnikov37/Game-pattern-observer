//! The live simulation with its checkpoints, for Step back.

use std::time::{Duration, Instant};

use life_core::sim::{Outcome, Simulation};

/// How many generations Step back can go below the furthest one reached.
pub const REWIND_DEPTH: u64 = 10;
/// A checkpoint is taken once stepping has cost this many times the last one.
const BUDGET: u32 = 100;

/// The live simulation with at most two checkpoints, so that it can go back
/// up to [`REWIND_DEPTH`] generations below the furthest one reached by
/// restoring a checkpoint and replaying forward.
pub struct Rewind {
    sim: Simulation,
    /// Clones of the simulation, oldest first, never empty, at most two.
    checkpoints: Vec<Simulation>,
    /// The furthest generation reached.
    high: u64,
    /// Time spent stepping since the newest checkpoint.
    work: Duration,
    /// Time the newest checkpoint took.
    cost: Duration,
    budget: u32,
}

impl Rewind {
    /// Takes the first checkpoint, at the simulation's generation, and measures its cost.
    pub fn new(sim: Simulation) -> Rewind {
        Rewind::with_budget(sim, BUDGET)
    }

    fn with_budget(sim: Simulation, budget: u32) -> Rewind {
        let start = Instant::now();
        let checkpoints = vec![sim.clone()];
        let cost = start.elapsed();
        Rewind {
            high: sim.universe.generation(),
            sim,
            checkpoints,
            work: Duration::ZERO,
            cost,
            budget,
        }
    }

    pub fn sim(&self) -> &Simulation {
        &self.sim
    }

    pub fn into_sim(self) -> Simulation {
        self.sim
    }

    /// `Simulation::step`, timed, followed by a checkpoint when one is due.
    pub fn step(&mut self) -> Option<Outcome> {
        let start = Instant::now();
        let outcome = self.sim.step();
        self.work += start.elapsed();
        let generation = self.sim.universe.generation();
        self.high = self.high.max(generation);
        // At least 1 ns, so that a budget of u32::MAX never comes due even on
        // a clock too coarse to time a clone.
        let due = self
            .cost
            .max(Duration::from_nanos(1))
            .saturating_mul(self.budget);
        if outcome.is_none()
            && self.newest_checkpoint() + REWIND_DEPTH <= generation
            && self.work >= due
        {
            let start = Instant::now();
            self.push_checkpoint(self.sim.clone());
            self.cost = start.elapsed();
            self.work = Duration::ZERO;
        }
        outcome
    }

    /// Whether `step_back(1)` would go back.
    pub fn can_step_back(&self) -> bool {
        self.sim.outcome().is_none() && self.sim.universe.generation() > self.floor()
    }

    /// Goes back up to `n` generations; returns how many it went back.
    pub fn step_back(&mut self, n: u64) -> u64 {
        if n == 0 || !self.can_step_back() {
            return 0;
        }
        let generation = self.sim.universe.generation();
        let floor = self.floor();
        let target = generation.saturating_sub(n).max(floor);
        let base = self
            .checkpoints
            .iter()
            .rposition(|c| c.universe.generation() <= target)
            .expect("a checkpoint at or before the floor");
        self.checkpoints.truncate(base + 1);
        let below_floor = self.checkpoints[base].universe.generation() < floor;
        if below_floor && self.checkpoints.len() == 2 {
            // The checkpoint at the floor would push it out anyway; dropping
            // it first keeps at most four copies of the simulation alive.
            self.checkpoints.remove(0);
        }
        let mut sim = self
            .checkpoints
            .last()
            .expect("never without a checkpoint")
            .clone();
        if below_floor {
            replay(&mut sim, floor);
            self.push_checkpoint(sim.clone());
        }
        replay(&mut sim, target);
        self.sim = sim;
        generation - target
    }

    #[cfg(test)]
    fn checkpoint_generations(&self) -> Vec<u64> {
        self.checkpoints
            .iter()
            .map(|c| c.universe.generation())
            .collect()
    }

    fn floor(&self) -> u64 {
        self.high.saturating_sub(REWIND_DEPTH)
    }

    fn newest_checkpoint(&self) -> u64 {
        self.checkpoints
            .last()
            .expect("never without a checkpoint")
            .universe
            .generation()
    }

    /// Adds `sim` as the newest checkpoint and drops the oldest if there are
    /// now three.
    fn push_checkpoint(&mut self, sim: Simulation) {
        self.checkpoints.push(sim);
        if self.checkpoints.len() > 2 {
            self.checkpoints.remove(0);
        }
    }
}

/// Steps `sim` to generation `to`, which it reached before without an outcome.
fn replay(sim: &mut Simulation, to: u64) {
    while sim.universe.generation() < to {
        assert!(
            sim.step().is_none(),
            "a replay stopped before a generation it had reached"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use life_core::Cell;
    use life_core::catalogue::Catalogue;
    use life_core::index::PatternIndex;
    use life_core::rle;
    use life_core::shape::translate;
    use life_core::sim::EVICT_DELAY;
    use life_core::soup::{SoupKind, SoupSpec, Symmetry, Template, generate};

    const BLOCK: &str = "2o$2o!";
    const R_PENTOMINO: &str = "b2o$2o$bo!";
    const BUDGETS: [u32; 2] = [0, u32::MAX];

    fn at(text: &str, x: i32, y: i32) -> Vec<Cell> {
        translate(&rle::parse(text).unwrap().cells, (x, y))
    }

    fn r_pentomino() -> Vec<Cell> {
        at(R_PENTOMINO, 0, 0)
    }

    fn sim(cells: &[Cell]) -> Simulation {
        Simulation::new(cells, PatternIndex::new(&Catalogue::etalon()), EVICT_DELAY)
    }

    /// A simulation of `cells` stepped `n` times.
    fn fresh(cells: &[Cell], n: u64) -> Simulation {
        let mut s = sim(cells);
        for _ in 0..n {
            s.step();
        }
        s
    }

    fn same(a: &Simulation, b: &Simulation) {
        assert_eq!(a.universe.generation(), b.universe.generation());
        assert_eq!(a.classifier.counts(), b.classifier.counts());
        assert_eq!(a.outcome(), b.outcome());
        assert_eq!(a.universe.cells(), b.universe.cells());
        assert_eq!(a.classifier.census(), b.classifier.census());
        assert_eq!(a.classifier.detected(), b.classifier.detected());
        assert_eq!(a.classifier.evicted(), b.classifier.evicted());
    }

    fn generation(r: &Rewind) -> u64 {
        r.sim().universe.generation()
    }

    fn steps(r: &mut Rewind, n: u64) {
        for _ in 0..n {
            r.step();
        }
    }

    #[test]
    fn step_back_lands_on_the_earlier_generation() {
        for budget in BUDGETS {
            let mut r = Rewind::with_budget(sim(&r_pentomino()), budget);
            steps(&mut r, 40);
            assert_eq!(r.step_back(3), 3);
            same(r.sim(), &fresh(&r_pentomino(), 37));
        }
    }

    #[test]
    fn step_back_stops_ten_below_the_furthest_generation() {
        for budget in BUDGETS {
            let mut r = Rewind::with_budget(sim(&r_pentomino()), budget);
            steps(&mut r, 25);
            assert_eq!(r.step_back(15), 10);
            assert_eq!(generation(&r), 15);
            assert!(!r.can_step_back());
            assert_eq!(r.step_back(1), 0);
            steps(&mut r, 3);
            assert_eq!(r.step_back(10), 3);
            assert_eq!(generation(&r), 15);
            steps(&mut r, 15);
            assert_eq!(generation(&r), 30);
            assert_eq!(r.step_back(10), 10);
            assert_eq!(generation(&r), 20);
            same(r.sim(), &fresh(&r_pentomino(), 20));
        }
    }

    #[test]
    fn a_short_run_goes_back_to_zero() {
        for budget in BUDGETS {
            let mut r = Rewind::with_budget(sim(&r_pentomino()), budget);
            steps(&mut r, 4);
            assert_eq!(r.step_back(10), 4);
            same(r.sim(), &fresh(&r_pentomino(), 0));
            assert!(!r.can_step_back());
        }
    }

    #[test]
    fn a_run_with_step_backs_ends_like_an_untouched_one() {
        // A seeded soup meets patterns the catalogue lacks, so the pattern
        // index grows during the run.
        let soup = generate(&SoupSpec {
            kind: SoupKind {
                template: Template::Rect {
                    m: 64,
                    n: 64,
                    p: 0.5,
                },
                symmetry: Symmetry::None,
            },
            seed: 11,
        });
        for (cells, meets_unknown) in [(r_pentomino(), false), (soup, true)] {
            let mut untouched = sim(&cells);
            while untouched.step().is_none() {}
            if meets_unknown {
                let index = untouched.clone().classifier.into_index();
                assert!(index.found_count() > 0, "the soup met no unknown pattern");
            }
            for budget in BUDGETS {
                let mut r = Rewind::with_budget(sim(&cells), budget);
                let mut high = 0;
                let mut backs = 0;
                while r.step().is_none() {
                    let g = generation(&r);
                    if g > high {
                        high = g;
                        if g.is_multiple_of(50) {
                            assert_eq!(r.step_back(5), 5);
                            backs += 1;
                        }
                    }
                }
                assert!(backs > 10, "only {backs} step backs");
                same(r.sim(), &untouched);
            }
        }
    }

    #[test]
    fn no_step_back_after_the_outcome() {
        for budget in BUDGETS {
            let mut r = Rewind::with_budget(sim(&at(BLOCK, 0, 0)), budget);
            while r.step().is_none() {}
            assert!(!r.can_step_back());
            assert_eq!(r.step_back(1), 0);
            assert!(r.sim().outcome().is_some());
        }
    }

    #[test]
    fn an_empty_soup_has_nothing_to_go_back_to() {
        let mut r = Rewind::new(sim(&[]));
        assert!(!r.can_step_back());
        assert_eq!(r.step_back(1), 0);
        assert!(r.step().is_some());
    }

    #[test]
    fn step_back_zero_goes_nowhere() {
        // Without a checkpoint near the floor, a step back would take one.
        let mut r = Rewind::with_budget(sim(&r_pentomino()), u32::MAX);
        steps(&mut r, 500);
        assert_eq!(r.step_back(0), 0);
        assert_eq!(generation(&r), 500);
        assert_eq!(r.checkpoint_generations(), [0]);
    }

    #[test]
    fn checkpoints_keep_ten_generations_in_reach() {
        let mut r = Rewind::with_budget(sim(&r_pentomino()), 0);
        steps(&mut r, 35);
        assert_eq!(r.checkpoint_generations(), [20, 30]);
    }

    #[test]
    fn the_first_step_back_leaves_a_checkpoint_at_the_floor() {
        let mut r = Rewind::with_budget(sim(&r_pentomino()), u32::MAX);
        steps(&mut r, 500);
        assert_eq!(r.checkpoint_generations(), [0]);
        assert_eq!(r.step_back(1), 1);
        assert_eq!(r.checkpoint_generations(), [0, 490]);
        assert_eq!(generation(&r), 499);
        assert_eq!(r.step_back(9), 9);
        assert_eq!(r.checkpoint_generations(), [0, 490]);
        same(r.sim(), &fresh(&r_pentomino(), 490));
    }

    #[test]
    fn a_step_back_from_two_checkpoints_below_the_floor_keeps_the_newer() {
        // With budget 0 the newest checkpoint never falls below the floor, so
        // only checkpoints left by step backs can: 490 here, once the furthest
        // generation has moved 10 or more past where it was.
        let mut r = Rewind::with_budget(sim(&r_pentomino()), u32::MAX);
        steps(&mut r, 500);
        assert_eq!(r.step_back(1), 1);
        assert_eq!(r.checkpoint_generations(), [0, 490]);
        steps(&mut r, 21);
        assert_eq!(generation(&r), 520);
        assert_eq!(r.step_back(1), 1);
        assert_eq!(r.checkpoint_generations(), [490, 510]);
        assert_eq!(generation(&r), 519);
        same(r.sim(), &fresh(&r_pentomino(), 519));
        assert_eq!(r.step_back(9), 9);
        assert_eq!(r.checkpoint_generations(), [490, 510]);
        same(r.sim(), &fresh(&r_pentomino(), 510));
    }

    #[test]
    #[ignore = "timing: run in release with --ignored --nocapture"]
    fn checkpoints_cost_nothing_measurable() {
        const GENERATIONS: u64 = 300;
        let cells = generate(&SoupSpec {
            kind: SoupKind {
                template: Template::Rect {
                    m: 1000,
                    n: 1000,
                    p: 0.5,
                },
                symmetry: Symmetry::None,
            },
            seed: 1,
        });
        let (mut bare, mut rewind, mut taken) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..3 {
            let mut s = sim(&cells);
            let start = Instant::now();
            while s.universe.generation() < GENERATIONS {
                assert!(s.step().is_none(), "the soup settled early");
            }
            bare.push(start.elapsed());

            let s = sim(&cells);
            let start = Instant::now();
            let mut r = Rewind::new(s);
            while generation(&r) < GENERATIONS {
                assert!(r.step().is_none(), "the soup settled early");
            }
            rewind.push(start.elapsed());
            let checkpoints = r.checkpoint_generations();
            assert_ne!(
                checkpoints,
                [0],
                "no checkpoint taken in {GENERATIONS} generations"
            );
            taken.push(checkpoints);
        }
        let best = |times: &[Duration]| *times.iter().min().expect("three rounds");
        let ratio = best(&rewind).as_secs_f64() / best(&bare).as_secs_f64();
        println!(
            "1000x1000 soup, {GENERATIONS} generations: bare {bare:?}, rewind {rewind:?}, ratio {ratio:.3}, checkpoints {taken:?}"
        );
        assert!(ratio <= 1.03, "ratio {ratio:.3}, bound 1.03");
    }
}
