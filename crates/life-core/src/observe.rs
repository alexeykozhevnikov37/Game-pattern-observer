//! Finding unknown patterns by watching the plane repeat.
//!
//! The plane is divided into areas of 16×16 cells. Every tick each area with
//! unrecognised cells stores a fingerprint of its live cells, and counts for
//! every *lag* up to [`PERIOD_LIMIT`] for how many ticks in a row its
//! fingerprint has equalled the one that many ticks before. While some lag
//! holds, the area *repeats* and its actual cells are recorded too.
//!
//! Once a whole period is recorded, the pattern around an unrecognised cell is
//! cut out by the independence rule applied over all recorded phases
//! ([`cycle_component`]). The areas it reaches into have to repeat as well, and
//! its period is then a multiple of all their lags. Such a pattern touches
//! nothing else in any phase and returns to itself, so it is periodic for
//! certain, whatever made the areas look repeating. Nothing is simulated.

use std::collections::{BTreeMap, VecDeque};

use rustc_hash::{FxHashMap, FxHashSet};

use crate::grouping::cycle_component;
use crate::{Cell, PERIOD_LIMIT};

/// Position of an area: `(x >> 4, y >> 4)`.
pub type AreaCoord = (i32, i32);

/// The live cells of an area: a row per entry, bit `i` being column `i`.
pub type AreaBits = [u16; 16];

const LIMIT: usize = PERIOD_LIMIT as usize;

/// What is remembered of one area.
struct Area {
    /// The fingerprints of the last `LIMIT` ticks, by tick modulo `LIMIT`.
    history: [u64; LIMIT],
    /// Number of fingerprints in `history`.
    known: usize,
    /// `streaks[p - 1]`: for how many ticks in a row lag `p` has held.
    streaks: [u16; LIMIT],
    /// The smallest lag with the longest streak; 0 if none holds.
    lag: usize,
    /// The cells of the last ticks, the newest last, while the area repeats.
    records: VecDeque<AreaBits>,
    /// The last tick with unrecognised cells.
    last_loose: u64,
    /// The last tick at which a pattern was looked for in full.
    last_try: Option<u64>,
}

impl Area {
    fn new() -> Self {
        Area {
            history: [0; LIMIT],
            known: 0,
            streaks: [0; LIMIT],
            lag: 0,
            records: VecDeque::new(),
            last_loose: 0,
            last_try: None,
        }
    }

    /// Starts the history again.
    fn reset(&mut self) {
        self.known = 0;
        self.streaks = [0; LIMIT];
        self.lag = 0;
        self.records.clear();
        self.last_try = None;
    }

    /// Takes in the cells of tick `now`.
    fn push(&mut self, now: u64, bits: &AreaBits) {
        let print = fingerprint(bits);
        let slot = (now % LIMIT as u64) as usize;
        let mut lag = 0;
        let mut longest = 0;
        for p in 1..=self.known {
            let then = if p <= slot {
                slot - p
            } else {
                slot + LIMIT - p
            };
            let streak = &mut self.streaks[p - 1];
            *streak = if self.history[then] == print {
                streak.saturating_add(1)
            } else {
                0
            };
            if *streak > longest {
                (lag, longest) = (p, *streak);
            }
        }
        self.lag = lag;
        self.history[slot] = print;
        self.known = (self.known + 1).min(LIMIT);
        if lag == 0 {
            self.records.clear();
            return;
        }
        if self.records.len() > LIMIT {
            self.records.pop_front();
        }
        self.records.push_back(*bits);
    }

    /// The cells `ago` ticks ago, if recorded.
    fn record(&self, ago: usize) -> Option<&AreaBits> {
        let newest = self.records.len().checked_sub(1)?;
        self.records.get(newest.checked_sub(ago)?)
    }

    /// True if a whole period of `p` ticks is recorded and came back to where
    /// it began.
    fn came_back(&self, p: usize) -> bool {
        self.record(p)
            .is_some_and(|then| Some(then) == self.record(0))
    }
}

/// Why no pattern was cut out around a cell.
enum Wait {
    /// Too little is recorded yet.
    Records,
    /// It reaches into an area that does not repeat, or takes too long.
    Neighbour,
}

/// Watches the areas with unrecognised cells, tick by tick.
#[derive(Default)]
pub struct Observer {
    areas: FxHashMap<AreaCoord, Area>,
    now: u64,
    all_repeat: bool,
}

impl Observer {
    /// Call once per tick. `loose` has every area with unrecognised cells now,
    /// with those cells, and, possibly without any, every area where a pattern
    /// was destroyed this tick. `cells` gives all live cells of an area except
    /// those of patterns tracked for [`PERIOD_LIMIT`] ticks. Returns the
    /// patterns found, each as its sorted cells on the plane now and in every
    /// tick to come until it is back.
    pub fn observe(
        &mut self,
        loose: &BTreeMap<AreaCoord, AreaBits>,
        cells: &dyn Fn(AreaCoord) -> AreaBits,
    ) -> Vec<Vec<Vec<Cell>>> {
        self.now += 1;
        let now = self.now;
        for &a in loose.keys() {
            self.areas.entry(a).or_insert_with(Area::new).last_loose = now;
        }
        self.areas
            .retain(|_, area| now - area.last_loose < LIMIT as u64);
        // Each area is updated by itself, so the order does not matter.
        for (&a, area) in &mut self.areas {
            area.push(now, &cells(a));
        }

        self.all_repeat = true;
        let mut found = Vec::new();
        let mut taken: FxHashSet<Cell> = FxHashSet::default();
        for (&a, bits) in loose {
            if *bits == [0; 16] {
                continue;
            }
            let area = &self.areas[&a];
            if area.lag == 0 {
                self.all_repeat = false;
                continue;
            }
            let recent = |t| now - t < area.lag as u64;
            if !area.came_back(area.lag) || area.last_try.is_some_and(recent) {
                continue;
            }
            let mut tried = true;
            for c in cells_of(a, bits) {
                if taken.contains(&c) {
                    continue;
                }
                match self.cut_out(c) {
                    Ok(phases) => {
                        taken.extend(&phases[0]);
                        found.push(phases);
                    }
                    Err(Wait::Records) => tried = false,
                    Err(Wait::Neighbour) => {}
                }
            }
            if tried {
                self.areas.get_mut(&a).expect("being watched").last_try = Some(now);
            }
        }
        found
    }

    /// Starts the history of an area again: patterns have left or joined the
    /// cells that `observe` is given for it.
    pub fn forget(&mut self, area: AreaCoord) {
        if let Some(area) = self.areas.get_mut(&area) {
            area.reset();
        }
    }

    /// True if every area with unrecognised cells, as of the last `observe`,
    /// repeats.
    pub fn all_repeat(&self) -> bool {
        self.all_repeat
    }

    /// The pattern around the live cell `c`, whose area repeats.
    fn cut_out(&self, c: Cell) -> Result<Vec<Vec<Cell>>, Wait> {
        let start = area_of(c);
        let mut region: Vec<(AreaCoord, &Area)> = vec![(start, &self.areas[&start])];
        let mut period = region[0].1.lag;
        loop {
            if !region.iter().all(|(_, area)| area.came_back(period)) {
                return Err(Wait::Records);
            }
            let alive = |phase: usize, c: Cell| {
                let a = area_of(c);
                if let Some((_, area)) = region.iter().find(|r| r.0 == a) {
                    let ago = if phase == 0 { 0 } else { period - phase };
                    return area.record(ago).map(|bits| bit(bits, c));
                }
                // What lives in an area that is not watched belongs to
                // patterns that have long stood by themselves.
                (!self.areas.contains_key(&a)).then_some(false)
            };
            let reached = match cycle_component((0, c), period, (0, 0), &alive) {
                Ok(phases) => return Ok(phases),
                Err(unknown) => area_of(unknown),
            };
            let area = &self.areas[&reached];
            if area.lag == 0 {
                return Err(Wait::Neighbour);
            }
            period = lcm(period as u32, area.lag as u32) as usize;
            if period > LIMIT {
                return Err(Wait::Neighbour);
            }
            region.push((reached, area));
        }
    }
}

/// The area holding a cell.
pub fn area_of((x, y): Cell) -> AreaCoord {
    (x >> 4, y >> 4)
}

/// Whether `c`, a cell of the area, is set.
fn bit(bits: &AreaBits, (x, y): Cell) -> bool {
    bits[(y & 15) as usize] >> (x & 15) & 1 != 0
}

/// The cells set in area `a`, row by row.
fn cells_of(a: AreaCoord, bits: &AreaBits) -> impl Iterator<Item = Cell> + '_ {
    let (x0, y0) = (a.0 << 4, a.1 << 4);
    (y0..).zip(bits).flat_map(move |(y, &row)| {
        (0..16)
            .filter(move |i| row >> i & 1 != 0)
            .map(move |i| (x0 + i, y))
    })
}

fn fingerprint(bits: &AreaBits) -> u64 {
    bits.as_chunks::<4>().0.iter().fold(0, |hash, rows| {
        let word = rows.iter().fold(0, |w, &row| w << 16 | u64::from(row));
        let mixed = (hash ^ word).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        mixed ^ mixed >> 32
    })
}

pub(crate) fn lcm(a: u32, b: u32) -> u64 {
    let (mut x, mut y) = (a, b);
    while y != 0 {
        (x, y) = (y, x % y);
    }
    u64::from(a / x) * u64::from(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogue::Catalogue;
    use crate::pattern::{PatternKey, Periodic};
    use crate::shape::translate;
    use crate::{Universe, rle};

    const BLOCK: &str = "2o$2o!";
    const BLINKER: &str = "3o!";
    const GLIDER: &str = "bo$2bo$3o!";
    const PENTADECATHLON: &str = "2bo4bo2b$2ob4ob2o$2bo4bo!";
    const R_PENTOMINO: &str = "b2o$2o$bo!";
    const PULSAR: &str = "2b3o3b3o2b2$o4bobo4bo$o4bobo4bo$o4bobo4bo$2b3o3b3o2b2$2b3o3b3o2b$o4bobo4bo$o4bobo4bo$o4bobo4bo2$2b3o3b3o!";

    fn at(text: &str, x: i32, y: i32) -> Vec<Cell> {
        translate(&rle::parse(text).unwrap().cells, (x, y))
    }

    fn key(text: &str) -> PatternKey {
        PatternKey::from_rle(text).unwrap()
    }

    /// A plane watched from generation 0, where everything not yet found is
    /// unrecognised and what is found is left out at once.
    struct Watch {
        u: Universe,
        observer: Observer,
        /// Each find with its generation.
        found: Vec<(u64, Vec<Vec<Cell>>)>,
    }

    impl Watch {
        fn new(cells: Vec<Cell>) -> Self {
            let mut watch = Watch {
                u: Universe::from_cells(cells),
                observer: Observer::default(),
                found: Vec::new(),
            };
            watch.look();
            watch
        }

        fn look(&mut self) {
            let now = self.u.generation();
            let mut left = self.u.clone();
            for (since, phases) in &self.found {
                left.remove(&phases[(now - since) as usize % phases.len()]);
            }
            let mut areas: BTreeMap<AreaCoord, AreaBits> = BTreeMap::new();
            for c in left.cells() {
                areas.entry(area_of(c)).or_default()[(c.1 & 15) as usize] |= 1 << (c.0 & 15);
            }
            let cells = |a: AreaCoord| areas.get(&a).copied().unwrap_or_default();
            let found = self.observer.observe(&areas, &cells);
            self.found.extend(found.into_iter().map(|f| (now, f)));
        }

        fn run(mut self, ticks: u64) -> Self {
            for _ in 0..ticks {
                self.u.step();
                self.look();
            }
            self
        }

        /// The generation and key of each find.
        fn finds(&self) -> Vec<(u64, PatternKey)> {
            let key = |phases: &Vec<Vec<Cell>>| Periodic::from_phases(phases.clone(), 0, 0).key;
            self.found.iter().map(|(t, p)| (*t, key(p))).collect()
        }
    }

    #[test]
    fn a_still_life_is_found_in_two_ticks() {
        let watch = Watch::new(at(BLOCK, 3, 3)).run(10);
        assert_eq!(watch.finds(), [(2, key(BLOCK))]);
    }

    #[test]
    fn an_oscillator_is_found_after_two_periods() {
        let watch = Watch::new(at(BLINKER, 5, 5)).run(10);
        assert_eq!(watch.finds(), [(4, key(BLINKER))]);
        // It enters some of its areas only after a few ticks.
        let finds = Watch::new(at(PENTADECATHLON, 2, 2)).run(60).finds();
        assert_eq!(finds.len(), 1);
        assert!((30..=45).contains(&finds[0].0), "at {}", finds[0].0);
        assert_eq!(finds[0].1, key(PENTADECATHLON));
    }

    #[test]
    fn a_find_lists_the_coming_phases() {
        let watch = Watch::new(at(BLINKER, 5, 5)).run(4);
        let upright = vec![(6, 4), (6, 5), (6, 6)];
        assert_eq!(watch.found[0].1, [at(BLINKER, 5, 5), upright]);
    }

    #[test]
    fn a_pulsar_across_four_areas_is_one() {
        let finds = Watch::new(at(PULSAR, -7, -7)).run(30).finds();
        assert_eq!(finds.len(), 1);
        assert_eq!(finds[0].1, key(PULSAR));
    }

    #[test]
    fn independent_patterns_in_one_area_are_split() {
        let cells = [at(BLOCK, 1, 1), at(BLOCK, 8, 8), at(BLINKER, 3, 12)].concat();
        let mut keys: Vec<PatternKey> = Watch::new(cells)
            .run(20)
            .finds()
            .into_iter()
            .map(|f| f.1)
            .collect();
        keys.sort();
        let mut expected = [key(BLOCK), key(BLOCK), key(BLINKER)];
        expected.sort();
        assert_eq!(keys, expected);
    }

    #[test]
    fn neighbouring_areas_keep_their_own_periods() {
        let catalogue = Catalogue::builtin();
        let tumbler = catalogue.entries().iter().find(|e| e.name == "tumbler");
        let tumbler = tumbler.expect("in the catalogue").rle.as_str();
        // Periods 15 and 14: together they repeat only after 210 ticks.
        let cells = [at(PENTADECATHLON, 2, 2), at(tumbler, 20, 1)].concat();
        let mut keys: Vec<PatternKey> = Watch::new(cells)
            .run(120)
            .finds()
            .into_iter()
            .map(|f| f.1)
            .collect();
        keys.sort();
        let mut expected = [key(PENTADECATHLON), key(tumbler)];
        expected.sort();
        assert_eq!(keys, expected);
    }

    #[test]
    fn chaos_and_ships_are_never_found() {
        assert!(Watch::new(at(GLIDER, 0, 0)).run(300).found.is_empty());
        let watch = Watch::new(at(R_PENTOMINO, 0, 0)).run(300);
        assert!(!watch.found.is_empty(), "the test needs some finds");
        for (_, phases) in &watch.found {
            let mut alone = Universe::from_cells(phases[0].iter().copied());
            for phase in phases {
                assert_eq!(&alone.cells(), phase);
                alone.step();
            }
            assert_eq!(alone.cells(), phases[0]);
        }
    }

    #[test]
    fn a_pattern_beside_chaos_waits() {
        let cells = [at(BLOCK, 0, 0), at(R_PENTOMINO, 11, 11)].concat();
        let watch = Watch::new(cells).run(8);
        assert!(watch.found.is_empty());
    }

    #[test]
    fn forget_restarts_the_history() {
        let mut watch = Watch::new(at(BLOCK, 3, 3)).run(1);
        watch.observer.forget((0, 0));
        let finds = watch.run(10).finds();
        assert_eq!(finds.len(), 1);
        assert!(finds[0].0 > 2, "at {}", finds[0].0);
    }

    #[test]
    fn all_repeat_tells_chaos_from_order() {
        let repeats = |text, ticks| Watch::new(at(text, 5, 5)).run(ticks).observer.all_repeat();
        assert!(!repeats(R_PENTOMINO, 50));
        assert!(!repeats(BLINKER, 1));
        assert!(repeats(BLINKER, 3));
    }
}
