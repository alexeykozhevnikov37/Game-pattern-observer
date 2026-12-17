//! The stop rule (spec §8) and the simulation driver shared by the GUI and
//! headless runs.

use crate::classifier::{Census, Classifier};
use crate::index::PatternIndex;
use crate::{Cell, STEP_LIMIT, Universe};

/// Ticks a ship waits, once recognised and safe, before it is evicted (§7).
/// Used by `run_live`, `run_fast` and the GUI alike.
pub const EVICT_DELAY: u32 = 10;

/// Why a simulation stopped.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    Settled,
    StepLimit,
}

/// A universe with its classifier, stepped until the stop rule says so.
#[derive(Clone)]
pub struct Simulation {
    pub universe: Universe,
    pub classifier: Classifier,
    outcome: Option<Outcome>,
    initial_population: u64,
    /// [`STEP_LIMIT`], except in tests of the limit.
    step_limit: u64,
}

impl Simulation {
    /// Starts from `cells` at generation 0 and observes that generation.
    pub fn new(cells: &[Cell], index: PatternIndex, evict_delay: u32) -> Self {
        Self::with_limit(cells, index, evict_delay, STEP_LIMIT)
    }

    fn with_limit(cells: &[Cell], index: PatternIndex, evict_delay: u32, step_limit: u64) -> Self {
        let mut universe = Universe::from_cells(cells.iter().copied());
        let mut classifier = Classifier::new(index, evict_delay);
        let initial_population = universe.population();
        classifier.observe(&mut universe);
        let mut sim = Simulation {
            universe,
            classifier,
            outcome: None,
            initial_population,
            step_limit,
        };
        sim.outcome = sim.judge();
        sim
    }

    /// `None` while the simulation runs.
    pub fn outcome(&self) -> Option<Outcome> {
        self.outcome
    }

    /// Advances one generation unless finished. Returns the outcome once the
    /// simulation has stopped; after that it never advances again.
    pub fn step(&mut self) -> Option<Outcome> {
        if self.outcome.is_some() {
            return self.outcome;
        }
        self.universe.step();
        self.classifier.observe(&mut self.universe);
        self.outcome = self.judge();
        self.outcome
    }

    /// Live cells at generation 0.
    pub fn initial_population(&self) -> u64 {
        self.initial_population
    }

    fn judge(&self) -> Option<Outcome> {
        if self.classifier.settled() {
            Some(Outcome::Settled)
        } else if self.universe.generation() >= self.step_limit {
            Some(Outcome::StepLimit)
        } else {
            None
        }
    }
}

/// How a run ended.
pub struct RunResult {
    pub outcome: Outcome,
    pub generation: u64,
    pub census: Census,
    pub initial_population: u64,
}

/// Runs `cells` to the stop rule, generation by generation, with eviction
/// after [`EVICT_DELAY`]. Returns the index, with
/// the patterns found, for the next run.
pub fn run_live(cells: &[Cell], index: PatternIndex) -> (RunResult, PatternIndex) {
    run_live_with_limit(cells, index, STEP_LIMIT)
}

/// [`run_live`] with another step limit.
pub(crate) fn run_live_with_limit(
    cells: &[Cell],
    index: PatternIndex,
    limit: u64,
) -> (RunResult, PatternIndex) {
    let mut sim = Simulation::with_limit(cells, index, EVICT_DELAY, limit);
    let outcome = loop {
        if let Some(outcome) = sim.step() {
            break outcome;
        }
    };
    let result = RunResult {
        outcome,
        generation: sim.universe.generation(),
        census: sim.classifier.census(),
        initial_population: sim.initial_population,
    };
    (result, sim.classifier.into_index())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::builtin;
    use crate::pattern::PatternKey;
    use crate::rle;
    use crate::shape::translate;

    const BLOCK: &str = "2o$2o!";
    const BLINKER: &str = "3o!";
    const GLIDER: &str = "bo$2bo$3o!";
    const R_PENTOMINO: &str = "b2o$2o$bo!";
    const BEEHIVE: &str = "b2o$o2bo$b2o!";
    const BOAT: &str = "2o$obo$bo!";
    const LOAF: &str = "b2o$o2bo$bobo$2bo!";
    const SHIP: &str = "2o$obo$b2o!";
    const PULSAR: &str = "2b3o3b3o2b2$o4bobo4bo$o4bobo4bo$o4bobo4bo$2b3o3b3o2b2$2b3o3b3o2b$o4bobo4bo$o4bobo4bo$o4bobo4bo2$2b3o3b3o!";
    const GOSPER_GUN: &str = "24bo$22bobo$12b2o6b2o12b2o$11bo3bo4b2o12b2o$2o8bo5bo3b2o$2o8bo3bob2o4bobo$10bo5bo7bo$11bo3bo$12b2o!";

    fn at(text: &str, x: i32, y: i32) -> Vec<Cell> {
        translate(&rle::parse(text).unwrap().cells, (x, y))
    }

    fn key(text: &str) -> PatternKey {
        PatternKey::from_rle(text).unwrap()
    }

    fn live(cells: &[Cell]) -> RunResult {
        run_live(cells, builtin()).0
    }

    #[test]
    fn a_clone_runs_the_same() {
        let mut a = Simulation::new(&at(R_PENTOMINO, 0, 0), builtin(), EVICT_DELAY);
        for _ in 0..200 {
            a.step();
        }
        let mut b = a.clone();
        loop {
            let (x, y) = (a.step(), b.step());
            assert_eq!(x, y);
            assert_eq!(a.universe.generation(), b.universe.generation());
            assert_eq!(a.classifier.counts(), b.classifier.counts());
            if x.is_some() {
                break;
            }
        }
        assert_eq!(a.universe.cells(), b.universe.cells());
        assert_eq!(a.classifier.census(), b.classifier.census());
        assert_eq!(a.classifier.detected(), b.classifier.detected());
        assert_eq!(a.classifier.evicted(), b.classifier.evicted());
    }

    #[test]
    fn empty_soup_settles_at_zero() {
        let sim = Simulation::new(&[], builtin(), EVICT_DELAY);
        assert_eq!(sim.outcome(), Some(Outcome::Settled));
        let r = live(&[]);
        assert_eq!(r.outcome, Outcome::Settled);
        assert_eq!(r.generation, 0);
        assert!(r.census.is_empty());
        assert_eq!(r.initial_population, 0);
    }

    #[test]
    fn block_settles_at_one() {
        let r = live(&at(BLOCK, 0, 0));
        assert_eq!(r.outcome, Outcome::Settled);
        assert_eq!(r.generation, 1);
        assert_eq!(r.census, Census::from([(key(BLOCK), 1)]));
        assert_eq!(r.initial_population, 4);
    }

    #[test]
    fn glider_alone_settles() {
        let r = live(&at(GLIDER, 0, 0));
        assert_eq!(r.outcome, Outcome::Settled);
        assert_eq!(r.census, Census::from([(key(GLIDER), 1)]));
    }

    #[test]
    fn glider_settles_without_eviction() {
        let mut sim = Simulation::new(&at(GLIDER, 0, 0), builtin(), u32::MAX);
        let outcome = loop {
            if let Some(o) = sim.step() {
                break o;
            }
        };
        assert_eq!(outcome, Outcome::Settled);
        // Confirmed after one period, and safe alone.
        assert_eq!(sim.universe.generation(), 4);
        assert!(sim.classifier.evicted().is_empty());
    }

    #[test]
    fn no_stop_before_collision() {
        let mut cells = at(BLOCK, 0, 0);
        cells.extend(at(GLIDER, -30, -30));
        let mut sim = Simulation::new(&cells, builtin(), EVICT_DELAY);
        while sim.universe.generation() < 100 {
            assert_eq!(sim.outcome(), None, "at {}", sim.universe.generation());
            sim.step();
        }
    }

    #[test]
    fn r_pentomino_census() {
        let r = live(&at(R_PENTOMINO, 0, 0));
        println!("generation {}: {:?}", r.generation, r.census);
        assert_eq!(r.outcome, Outcome::Settled);
        assert!(r.generation >= 1103, "settled at {}", r.generation);
        assert_eq!(r.census.get(&key(GLIDER)), Some(&6));
        let cells: u64 = r
            .census
            .iter()
            .map(|(k, n)| n * k.cells().len() as u64)
            .sum();
        assert_eq!(cells, 116);
        let expected = Census::from([
            (key(BLOCK), 8),
            (key(BEEHIVE), 4),
            (key(BLINKER), 4),
            (key(BOAT), 1),
            (key(LOAF), 1),
            (key(SHIP), 1),
            (key(GLIDER), 6),
        ]);
        assert_eq!(r.census, expected);
    }

    #[test]
    fn step_limit_reached() {
        let start = std::time::Instant::now();
        let r = live(&at(GOSPER_GUN, 0, 0));
        println!("gosper gun: {:?}", start.elapsed());
        assert_eq!(r.outcome, Outcome::StepLimit);
        assert_eq!(r.generation, STEP_LIMIT);
    }

    #[test]
    fn mixed_periods_wait_for_lcm() {
        // A pulsar (p3) and a blinker (p2) off its corner: their boundaries,
        // each grown by one cell, overlap, but no cell is near both.
        let mut cells = at(PULSAR, 0, 0);
        cells.extend(at(BLINKER, -4, -3));
        let mut sim = Simulation::new(&cells, builtin(), u32::MAX);
        let mut checked = 0;
        while sim.universe.generation() < 20 {
            let c = &sim.classifier;
            let objects: Vec<_> = c.objects().collect();
            if c.loose_count() == 0 {
                assert_eq!(objects.len(), 2, "at {}", sim.universe.generation());
                let (a, b) = (objects[0], objects[1]);
                let periods = [a.pattern.period, b.pattern.period];
                assert!(periods == [2, 3] || periods == [3, 2]);
                assert!(a.boundary().expand(1).intersects(&b.boundary().expand(1)));
                let min_age = a.age.min(b.age);
                assert_eq!(
                    c.settled(),
                    min_age >= 6,
                    "at {}",
                    sim.universe.generation()
                );
                checked += 1;
            } else {
                assert!(!c.settled());
            }
            // Step the parts directly: the driver would stop once settled.
            sim.universe.step();
            sim.classifier.observe(&mut sim.universe);
        }
        assert!(checked >= 10);
    }

    #[test]
    fn stopped_simulation_does_not_advance() {
        let mut sim = Simulation::new(&at(BLOCK, 0, 0), builtin(), EVICT_DELAY);
        let outcome = loop {
            if let Some(o) = sim.step() {
                break o;
            }
        };
        assert_eq!(outcome, Outcome::Settled);
        let generation = sim.universe.generation();
        assert_eq!(sim.step(), Some(Outcome::Settled));
        assert_eq!(sim.universe.generation(), generation);
    }
}
