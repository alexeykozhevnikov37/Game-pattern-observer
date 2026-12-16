//! The headless strategy (spec §10, big soup speed-ups plan, Task 1).
//!
//! The bare universe is stepped while only its population is watched, with the
//! cells of the ships evicted by earlier checks added. For a period `p`, a
//! *window* is the whole periods that cover at least 60 ticks. The population
//! *tallies* at `p` when each of the last two windows of populations equals the
//! one `p` ticks before it: the first window diagnoses the period, the second
//! watches it. A *check* attaches a fresh classifier, carrying forward the
//! evicted ships, and watches until the stop rule holds or the check is
//! abandoned. A check starts when nothing is alive, or when the population
//! tallies at some period up to 840 (tested every 16 ticks). A check is
//! abandoned if loose cells remain once it has watched 128 ticks, or 256 if
//! every area holding them repeats, so that a pattern of period 60 can still be
//! found; while there are none it keeps watching, since only ages
//! (confirmation, phase combinations, ship safety) are then missing. After an
//! abandoned check the populations are collected afresh.
//!
//! A settled plane whose population does not repeat within 840 ticks gets no
//! check: it reaches the step limit and is run again live.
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

/// The longest population period looked for: a multiple of every period up to
/// 8 and of 14, 15, 30 and 60.
const MAX_PERIOD: usize = 840;
/// The fewest ticks a window of the population covers.
const SPAN: usize = 60;
/// The tally is tested on generations that are a multiple of this.
const TEST_EVERY: u64 = 16;
/// Populations kept: two windows of the longest period, and the period before.
const HISTORY: usize = 3 * MAX_PERIOD;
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
    let (result, index, _) = run_recording_checks(cells, index, limit);
    (result, index)
}

/// [`run_fast_checks_only`], also returning the generations each check started
/// and ended on.
fn run_recording_checks(
    cells: &[Cell],
    index: PatternIndex,
    limit: u64,
) -> (RunResult, PatternIndex, Vec<(u64, u64)>) {
    let mut u = Universe::from_cells(cells.iter().copied());
    let initial_population = u.population();
    let mut carry = Carry {
        index,
        evicted: BTreeMap::new(),
        evicted_cells: 0,
    };
    let mut checks = Vec::new();
    let mut history: VecDeque<u64> = VecDeque::with_capacity(HISTORY);
    history.push_back(initial_population);
    let (outcome, census) = loop {
        if u.generation() >= limit {
            break (Outcome::StepLimit, Census::new());
        }
        if due(u.population(), u.generation(), &history) {
            let start = u.generation();
            let end = check(&mut u, &mut carry, limit);
            checks.push((start, u.generation()));
            if let Some(end) = end {
                break end;
            }
            history.clear();
            history.push_back(u.population() + carry.evicted_cells);
            continue;
        }
        u.step();
        if history.len() == HISTORY {
            history.pop_front();
        }
        history.push_back(u.population() + carry.evicted_cells);
    };
    let result = RunResult {
        outcome,
        generation: u.generation(),
        census,
        initial_population,
    };
    (result, carry.index, checks)
}

/// The whole periods of `p` ticks that cover at least [`SPAN`] ticks.
fn window(p: usize) -> usize {
    p * SPAN.div_ceil(p)
}

/// The smallest period up to [`MAX_PERIOD`] at which each of the last two
/// windows of populations equals the one a period before it. `history` has the
/// oldest first.
fn tallies(history: &VecDeque<u64>) -> Option<usize> {
    let len = history.len();
    (1..=MAX_PERIOD).find(|&p| {
        let compared = 2 * window(p);
        // Newest first, so a mismatch ends the period early.
        compared + p <= len
            && (len - compared..len)
                .rev()
                .all(|i| history[i] == history[i - p])
    })
}

/// Whether a check starts now. `population` counts the cells alive on the
/// plane; `history` has the evicted cells added.
fn due(population: u64, generation: u64, history: &VecDeque<u64>) -> bool {
    population == 0 || (generation.is_multiple_of(TEST_EVERY) && tallies(history).is_some())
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
        let catalogue = Catalogue::etalon();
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
        let (a, b) = (live(&block), fast(&block));
        assert_eq!((b.outcome, &b.census), (a.outcome, &a.census));
        assert_eq!(b.initial_population, a.initial_population);
        // The population tallies from generation 120; the next test of it is
        // at 128, and the check confirms the block one tick in.
        assert_eq!(b.generation, 129);
    }

    #[test]
    fn window_is_whole_periods_of_at_least_sixty_ticks() {
        assert_eq!(
            [
                window(1),
                window(7),
                window(14),
                window(60),
                window(61),
                window(840)
            ],
            [60, 63, 70, 60, 61, 840]
        );
    }

    #[test]
    fn a_constant_population_tallies_after_two_windows() {
        let mut h: VecDeque<u64> = std::iter::repeat_n(5, 120).collect();
        assert_eq!(tallies(&h), None); // 119 comparisons
        h.push_back(5);
        assert_eq!(tallies(&h), Some(1));
    }

    #[test]
    fn a_period_of_fourteen_is_diagnosed() {
        let pop = |t: u64| 20 + (t % 14) * (t % 14);
        let h: VecDeque<u64> = (0..14 + 140).map(pop).collect();
        assert_eq!(tallies(&h), Some(14));
        let short: VecDeque<u64> = (0..14 + 139).map(pop).collect();
        assert_eq!(tallies(&short), None);
    }

    #[test]
    fn one_odd_value_in_the_watch_voids_the_diagnosis() {
        let mut h: VecDeque<u64> = std::iter::repeat_n(5, 121).collect();
        h[100] = 6;
        assert_eq!(tallies(&h), None);
    }

    #[test]
    fn a_check_is_due_on_an_empty_plane_or_a_tally_on_a_multiple_of_sixteen() {
        let steady: VecDeque<u64> = std::iter::repeat_n(15, 121).collect(); // 5 live + 10 evicted
        let young: VecDeque<u64> = std::iter::repeat_n(15, 50).collect();
        assert!(due(0, 7, &young)); // nothing alive, whatever the history says
        assert!(!due(5, 16, &young));
        assert!(due(5, 128, &steady));
        assert!(!due(5, 129, &steady));
    }

    #[test]
    fn a_soup_that_dies_ends_at_once() {
        let cells = [(0, 0), (1, 0)];
        assert_same(&fast(&cells), &live(&cells)); // both settle at generation 1
    }

    #[test]
    fn a_glider_on_its_way_does_not_end_the_run() {
        // The population is constant for 1,600 ticks before the glider hits.
        let d = 400;
        let mut cells = at(GLIDER, 0, 0);
        cells.extend(at(BLOCK, 2 + d + 3, 2 + d));
        let (a, b) = (live(&cells), fast(&cells));
        assert_eq!((b.outcome, &b.census), (a.outcome, &a.census));
        assert!(b.generation >= a.generation);
    }

    #[test]
    fn an_abandoned_check_empties_the_history() {
        let d = 400;
        let mut cells = at(GLIDER, 0, 0);
        cells.extend(at(BLOCK, 2 + d + 3, 2 + d));
        let (_, _, checks) = run_recording_checks(&cells, builtin(), STEP_LIMIT);
        assert!(checks.len() >= 2, "checks {checks:?}");
        for pair in checks.windows(2) {
            assert!(pair[1].0 >= pair[0].1 + 120, "checks {checks:?}");
        }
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
    fn a_period_of_fourteen_needs_no_fallback() {
        // Beside debris, the population has period 14, which the diagnosis
        // finds itself.
        let mut cells = translate(&tumbler(), (-300, 0));
        cells.extend(at(R_PENTOMINO, 0, 0));
        let (a, b) = (live(&cells), fast(&cells));
        println!("live {} fast {}", a.generation, b.generation);
        assert_eq!(b.outcome, Outcome::Settled);
        assert!(
            b.generation <= a.generation + 400,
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
        let catalogue = Catalogue::etalon();
        let body = |name: &str| {
            let entry = catalogue.entries().iter().find(|e| e.name == name);
            entry.expect("in the catalogue").rle.clone()
        };
        let (slow, mold) = (body("pentadecathlon"), body("mold"));
        let mut cells = at("2bo4bo2b$2ob4ob2o$2bo4bo!", 2, 2);
        cells.extend(at(&mold, 5, 11));
        let (r, _) = run_fast(&cells, PatternIndex::default());
        assert_eq!(r.outcome, Outcome::Settled);
        assert!(r.generation <= 600, "settled at {}", r.generation);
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
