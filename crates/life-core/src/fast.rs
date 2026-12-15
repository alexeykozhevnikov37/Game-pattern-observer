//! The headless strategy (spec §10, plan decision 9).
//!
//! The bare universe is stepped while only its population is watched. A
//! *check* attaches a fresh classifier, carrying forward the ships evicted by
//! earlier checks, and watches until the stop rule holds or the check is
//! abandoned. A check starts at generation 0, when the population has
//! repeated with lag 60 for 60 ticks (tested every 16 ticks, and not within
//! 256 ticks of a failed check), and in any case 2,048 ticks after the last
//! check ended. A check is abandoned if loose cells remain once it has
//! watched 128 ticks, or 256 if every area holding them repeats, so that a
//! pattern of period 60 can still be found; while there are none it keeps watching, since only ages
//! (confirmation, phase combinations, ship safety) are then missing.
//!
//! A check starts with no history, so it can only settle later than a live
//! run would: every object starts unconfirmed and every pair of neighbouring
//! periods unseen. Ships evicted by the live run but not yet here stay on the
//! plane until a check finds them safe and evicts them with the same rule.

use std::collections::{BTreeMap, VecDeque};

use crate::classifier::{Census, Classifier};
use crate::index::PatternIndex;
use crate::pattern::PatternKey;
use crate::sim::{EVICT_DELAY, Outcome, RunResult, run_live_with_limit};
use crate::{Cell, STEP_LIMIT, Universe};

/// The lag at which the population must repeat.
const LAG: usize = 60;
/// For how many consecutive ticks it must repeat at that lag.
const REPEAT_SPAN: usize = 60;
/// Populations kept: enough to compare the last span with the one before.
const HISTORY: usize = LAG + REPEAT_SPAN;
/// The signal is tested on generations that are a multiple of this.
const SIGNAL_EVERY: u64 = 16;
/// Ticks after a failed check during which the signal starts no check.
const FAILED_BLOCK: u64 = 256;
/// Ticks after the last check after which one starts anyway.
const FALLBACK: u64 = 2_048;
/// Ticks a check watches before it gives up on loose cells, if they do not seem
/// to be turning into patterns. By then a settled plane repeats everywhere.
const CHECK_TICKS: u64 = 128;
/// Ticks a check watches before it gives up on any loose cells. An unknown
/// pattern is found after two periods, at most 120 ticks, which may begin only
/// when its neighbours have been tracked for 60.
const CHECK_LIMIT: u64 = 256;
/// A run that ends this close to the step limit is run again live.
const LIMIT_MARGIN: u64 = 512;

/// What survives from one check to the next.
struct Carry {
    index: PatternIndex,
    evicted: BTreeMap<PatternKey, u64>,
    /// Cells the evicted ships had when they were removed.
    evicted_cells: u64,
}

/// Runs `cells` to the stop rule like [`crate::sim::run_live`], but with the
/// classifier attached only for checks. The outcome and census are the live
/// run's; the generation may be later. A check notices settling later than a
/// live run would, so a soup that settles shortly before [`STEP_LIMIT`] could
/// look unsettled. A pattern already found in an earlier soup, on the other
/// hand, is recognised sooner than in a live run. Every run that reaches the
/// limit or ends shortly before it is therefore run again with `run_live` and
/// the patterns of the catalogue only, and that result is returned. Returns the index, with
/// the patterns found, for the next run.
pub fn run_fast(cells: &[Cell], index: PatternIndex) -> (RunResult, PatternIndex) {
    run_fast_with_limit(cells, index, STEP_LIMIT)
}

/// [`run_fast`] with another step limit, so that tests can make a soup count
/// as unsettled.
pub fn run_fast_with_limit(
    cells: &[Cell],
    index: PatternIndex,
    limit: u64,
) -> (RunResult, PatternIndex) {
    let (result, index) = run_fast_checks_only(cells, index, limit);
    let late = result.generation > limit.saturating_sub(LIMIT_MARGIN);
    if late || result.outcome == Outcome::StepLimit {
        let live = run_live_with_limit(cells, index.catalogue_only(), limit).0;
        return (live, index);
    }
    (result, index)
}

/// The headless strategy alone: like [`run_fast_with_limit`], but a run that
/// reaches `limit` is not run again live, so its census is empty. Only for
/// timing the strategy (the performance checks); use [`run_fast`] for results.
#[doc(hidden)]
pub fn run_fast_checks_only(
    cells: &[Cell],
    index: PatternIndex,
    limit: u64,
) -> (RunResult, PatternIndex) {
    let mut u = Universe::from_cells(cells.iter().copied());
    let initial_population = u.population();
    let mut carry = Carry {
        index,
        evicted: BTreeMap::new(),
        evicted_cells: 0,
    };
    let mut history: VecDeque<u64> = VecDeque::with_capacity(HISTORY + 1);
    let (outcome, census) = 'run: loop {
        if let Some(end) = check(&mut u, &mut carry, limit) {
            break end;
        }
        // Every check that does not end the run has failed.
        let ended = u.generation();
        history.clear();
        history.push_back(u.population() + carry.evicted_cells);
        loop {
            if u.generation() >= limit {
                break 'run (Outcome::StepLimit, Census::new());
            }
            u.step();
            if history.len() == HISTORY {
                history.pop_front();
            }
            history.push_back(u.population() + carry.evicted_cells);
            let since = u.generation() - ended;
            let signal = u.generation().is_multiple_of(SIGNAL_EVERY)
                && since >= FAILED_BLOCK
                && repeats(&history);
            if signal || since >= FALLBACK {
                break;
            }
        }
    };
    let result = RunResult {
        outcome,
        generation: u.generation(),
        census,
        initial_population,
    };
    (result, carry.index)
}

/// True if the last [`REPEAT_SPAN`] populations equal those [`LAG`] ticks
/// before them.
fn repeats(history: &VecDeque<u64>) -> bool {
    history.len() == HISTORY && (0..REPEAT_SPAN).all(|i| history[i] == history[i + LAG])
}

/// Watches `u` from its current generation with a fresh classifier. Returns
/// how the run ended, or `None` if the check was abandoned; the index and the
/// evicted ships go back into `carry` either way.
fn check(u: &mut Universe, carry: &mut Carry, limit: u64) -> Option<(Outcome, Census)> {
    let mut c = Classifier::with_evicted(
        std::mem::take(&mut carry.index),
        EVICT_DELAY,
        std::mem::take(&mut carry.evicted),
        carry.evicted_cells,
    );
    let start = u.generation();
    c.observe(u);
    // The same order as the live stop rule: settled before the step limit.
    let end = loop {
        if c.settled() {
            break Some(Outcome::Settled);
        } else if u.generation() >= limit {
            break Some(Outcome::StepLimit);
        }
        let watched = u.generation() - start;
        let hopeless = watched >= CHECK_TICKS && !c.loose_repeats();
        if c.loose_count() > 0 && (hopeless || watched >= CHECK_LIMIT) {
            break None;
        }
        u.step();
        c.observe(u);
    };
    let end = end.map(|outcome| (outcome, c.census()));
    (carry.index, carry.evicted, carry.evicted_cells) = c.into_parts();
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogue::Catalogue;
    use crate::index::builtin;
    use crate::rle;
    use crate::shape::translate;
    use crate::sim::run_live;
    use crate::soup::{SoupKind, SoupSpec, Symmetry, Template, generate};

    const BLOCK: &str = "2o$2o!";
    const R_PENTOMINO: &str = "b2o$2o$bo!";
    const GLIDER: &str = "bo$2bo$3o!";
    const GOSPER_GUN: &str = "24bo$22bobo$12b2o6b2o12b2o$11bo3bo4b2o12b2o$2o8bo5bo3b2o$2o8bo3bob2o4bobo$10bo5bo7bo$11bo3bo$12b2o!";

    fn at(text: &str, x: i32, y: i32) -> Vec<Cell> {
        translate(&rle::parse(text).unwrap().cells, (x, y))
    }

    fn tumbler() -> Vec<Cell> {
        let catalogue = Catalogue::builtin();
        let entry = catalogue
            .entries()
            .iter()
            .find(|e| e.name == "tumbler")
            .expect("the builtin catalogue has the tumbler");
        assert_eq!(entry.period, 14);
        rle::parse(&entry.rle).unwrap().cells
    }

    fn live(cells: &[Cell]) -> RunResult {
        run_live(cells, builtin()).0
    }

    fn fast(cells: &[Cell]) -> RunResult {
        run_fast(cells, builtin()).0
    }

    fn assert_same(a: &RunResult, b: &RunResult) {
        assert_eq!(a.outcome, b.outcome);
        assert_eq!(a.generation, b.generation);
        assert_eq!(a.census, b.census);
        assert_eq!(a.initial_population, b.initial_population);
    }

    #[test]
    fn empty_and_block() {
        assert_same(&fast(&[]), &live(&[]));
        let block = at(BLOCK, 3, -7);
        assert_same(&fast(&block), &live(&block));
    }

    #[test]
    fn r_pentomino_same_census_as_live() {
        let cells = at(R_PENTOMINO, 0, 0);
        let (a, b) = (live(&cells), fast(&cells));
        println!("live {} fast {}", a.generation, b.generation);
        assert_eq!(b.outcome, Outcome::Settled);
        assert!(b.generation >= a.generation);
        assert_eq!(b.census, a.census);
        assert_eq!(b.initial_population, 5);
    }

    #[test]
    fn stops_no_earlier_than_live() {
        for seed in 0..50 {
            let spec = SoupSpec {
                kind: SoupKind {
                    template: Template::Rect {
                        m: 24,
                        n: 24,
                        p: 0.5,
                    },
                    symmetry: Symmetry::None,
                },
                seed,
            };
            let cells = generate(&spec);
            // Neither side knows more than the other.
            let (a, b) = (live(&cells), fast(&cells));
            assert!(
                b.generation >= a.generation,
                "{spec:?}: live {} fast {}",
                a.generation,
                b.generation
            );
        }
    }

    #[test]
    fn found_limit_changes_nothing() {
        let (mut none, mut all) = (builtin().with_found_limit(0), builtin());
        let (mut none_live, mut all_live) = (builtin().with_found_limit(0), builtin());
        for seed in 0..30 {
            let cells = generate(&SoupSpec {
                kind: SoupKind {
                    template: Template::Rect {
                        m: 16,
                        n: 16,
                        p: 0.5,
                    },
                    symmetry: Symmetry::None,
                },
                seed,
            });
            let (a, back) = run_fast(&cells, none);
            none = back;
            let (b, back) = run_fast(&cells, all);
            all = back;
            assert_eq!((a.outcome, a.census), (b.outcome, b.census), "seed {seed}");
            let (a, back) = run_live(&cells, none_live);
            none_live = back;
            let (b, back) = run_live(&cells, all_live);
            all_live = back;
            assert_eq!((a.outcome, a.census), (b.outcome, b.census), "seed {seed}");
        }
        assert_eq!((none.found_count(), none_live.found_count()), (0, 0));
    }

    #[test]
    fn fallback_catches_odd_period() {
        // Alone, the check at generation 0 finds it.
        let r = fast(&tumbler());
        assert_eq!(r.outcome, Outcome::Settled);
        assert!(r.generation < 2_300, "settled at {}", r.generation);

        // Beside debris that outlasts the first check, a p14 population never
        // repeats with lag 60, so only the fallback check can find it.
        let mut cells = translate(&tumbler(), (-300, 0));
        cells.extend(at(R_PENTOMINO, 0, 0));
        let (a, b) = (live(&cells), fast(&cells));
        println!("live {} fast {}", a.generation, b.generation);
        assert_eq!(b.outcome, Outcome::Settled);
        assert!(
            (2_048..2_300).contains(&b.generation),
            "settled at {}",
            b.generation
        );
        assert_eq!(b.census, a.census);
    }

    #[test]
    fn gun_is_step_limit() {
        let start = std::time::Instant::now();
        let r = fast(&at(GOSPER_GUN, 0, 0));
        println!("gosper gun: {:?}", start.elapsed());
        assert_eq!(r.outcome, Outcome::StepLimit);
        assert_eq!(r.generation, STEP_LIMIT);
    }

    #[test]
    fn settling_just_before_the_limit_matches_live() {
        // The glider reaches the block late enough that the live run settles
        // shortly before the step limit, too close for a check to notice.
        let d = 12_442;
        let mut cells = at(GLIDER, 0, 0);
        cells.extend(at(BLOCK, 2 + d + 3, 2 + d));
        let (a, b) = (live(&cells), fast(&cells));
        assert_eq!(a.outcome, Outcome::Settled, "live at {}", a.generation);
        assert_eq!(
            (b.outcome, &b.census),
            (a.outcome, &a.census),
            "live at {}, fast at {}",
            a.generation,
            b.generation
        );
    }

    #[test]
    fn a_check_finds_a_slow_unknown() {
        // Periods 15 and 4 in one area repeat together every 60 ticks.
        let catalogue = Catalogue::builtin();
        let body = |name: &str| {
            let entry = catalogue.entries().iter().find(|e| e.name == name);
            entry.expect("in the catalogue").rle.clone()
        };
        let (slow, mold) = (body("pentadecathlon"), body("mold"));
        let mut cells = at("2bo4bo2b$2ob4ob2o$2bo4bo!", 2, 2);
        cells.extend(at(&mold, 5, 11));
        let (r, _) = run_fast(&cells, PatternIndex::default());
        assert_eq!(r.outcome, Outcome::Settled);
        assert!(r.generation <= 256, "settled at {}", r.generation);
        let key = |body: &str| PatternKey::from_rle(body).unwrap();
        assert_eq!(r.census, Census::from([(key(&slow), 1), (key(&mold), 1)]));
    }

    #[test]
    fn a_run_near_the_limit_is_run_live() {
        // Otherwise what the index has found could decide whether a soup
        // settles in time.
        let cells = at(R_PENTOMINO, 0, 0);
        let (a, b) = (live(&cells), fast(&cells));
        assert!(b.generation > a.generation, "the test needs a late check");
        let (r, _) = run_fast_with_limit(&cells, builtin(), b.generation + 100);
        assert_same(&r, &a);
    }

    #[test]
    fn lower_limit_applies_to_checks_and_live_rerun() {
        let cells = at(R_PENTOMINO, 0, 0);
        let settles = live(&cells).generation;
        assert!(
            fast(&cells).generation > settles,
            "the rerun is not reached"
        );
        let limited = |limit| run_fast_with_limit(&cells, builtin(), limit).0;
        // Only the live rerun can settle within the limit.
        let r = limited(settles);
        assert_eq!((r.outcome, r.generation), (Outcome::Settled, settles));
        // And it must stop at the limit too.
        for limit in [settles - 1, 10, 0] {
            let r = limited(limit);
            assert_eq!((r.outcome, r.generation), (Outcome::StepLimit, limit));
        }
    }
}
