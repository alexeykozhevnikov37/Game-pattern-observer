//! The index of known patterns: a mask for every phase and orientation.
//!
//! A pattern stands as long as nothing outside it influences the empty cells
//! next to it enough: it is destroyed once such a cell is touched by an outside
//! live cell and has more than 2 live neighbours in total. A [`Mask`] checks
//! that for one phase, on the real plane, without simulating anything.
//!
//! Masks are looked up by a *walk* from the pattern's first cell: the 8
//! neighbours of at most [`WALK_CELLS`] of its cells are read, reached from one
//! another. All the cells read are the pattern's own or empty cells next to it,
//! which must be dead, so a pattern gives the same key alone and on the plane.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use crate::catalogue::Catalogue;
use crate::grouping::split_cycle;
use crate::pattern::{PatternKey, Periodic, from_key};
use crate::shape::{MAPS, bbox, normalize, translate};
use crate::{Cell, Rect, Universe};

/// Patterns found by observation that an index keeps. Those found later are
/// tracked all the same, but not recognised by mask; this bounds the memory of
/// a worker that runs millions of soups.
pub const FOUND_LIMIT: usize = 10_000;

/// Live cells whose neighbours a walk reads.
pub(crate) const WALK_CELLS: usize = 6;

const NEIGHBOURS: [Cell; 8] = [
    (-1, -1),
    (0, -1),
    (1, -1),
    (-1, 0),
    (1, 0),
    (-1, 1),
    (0, 1),
    (1, 1),
];

/// One phase of a pattern, in the pattern's own coordinates.
pub struct Mask {
    /// `1`: the live cells, sorted.
    pub ones: Vec<Cell>,
    /// The empty cells touching the pattern, each with its own count: the live
    /// neighbours the pattern itself gives it.
    pub halo: Vec<(Cell, u8)>,
    /// The other `0` cells: within 2 of a live cell, except its far diagonal
    /// corners. One of those can only bring a count from 1 to 2.
    pub rim: Vec<Cell>,
    /// The box holding all of these.
    reach: Rect,
}

impl Mask {
    pub fn new(ones: &[Cell]) -> Mask {
        let mut ones = ones.to_vec();
        ones.sort_unstable();
        let mut halo: Vec<Cell> = Vec::new();
        let mut rim: Vec<Cell> = Vec::new();
        for &(x, y) in &ones {
            for (dx, dy) in (-2i32..=2).flat_map(|dx| (-2i32..=2).map(move |dy| (dx, dy))) {
                let c = (x + dx, y + dy);
                if ones.binary_search(&c).is_ok() {
                    continue;
                }
                match (dx.abs(), dy.abs()) {
                    (2, 2) => {}
                    (2, _) | (_, 2) => rim.push(c),
                    _ => halo.push(c),
                }
            }
        }
        // A halo cell is listed once per live cell it touches.
        halo.sort_unstable();
        let halo: Vec<(Cell, u8)> = halo
            .chunk_by(|a, b| a == b)
            .map(|same| (same[0], same.len() as u8))
            .collect();
        rim.sort_unstable();
        rim.dedup();
        rim.retain(|c| halo.binary_search_by_key(c, |h| h.0).is_err());
        let reach = bbox(&ones).expect("a pattern has live cells").expand(2);
        Mask {
            ones,
            halo,
            rim,
            reach,
        }
    }

    /// True if the pattern stands here, independent of everything else, with
    /// its coordinates moved by `at`.
    pub fn fits(&self, at: Cell, alive: &dyn Fn(Cell) -> bool) -> bool {
        let live = |&(x, y): &Cell| alive((x + at.0, y + at.1));
        if !self.ones.iter().all(live) || self.halo.iter().any(|(c, _)| live(c)) {
            return false;
        }
        !self.rim.iter().any(live)
            || self.halo.iter().all(|&((x, y), own)| {
                let count = NEIGHBOURS
                    .iter()
                    .filter(|(dx, dy)| live(&(x + dx, y + dy)))
                    .count();
                count <= 2 || count == usize::from(own)
            })
    }
}

impl Mask {
    /// [`Self::fits`] on a whole plane, where `alive` answers for `u`. Quick if
    /// nothing else is near.
    pub fn fits_in(&self, at: Cell, u: &Universe, alive: &dyn Fn(Cell) -> bool) -> bool {
        let reach = Rect {
            x0: self.reach.x0 + at.0,
            y0: self.reach.y0 + at.1,
            x1: self.reach.x1 + at.0,
            y1: self.reach.y1 + at.1,
        };
        let alone = u.count_in(reach) == self.ones.len() as u64;
        if alone {
            self.ones.iter().all(|&(x, y)| alive((x + at.0, y + at.1)))
        } else {
            self.fits(at, alive)
        }
    }
}

/// A pattern in one orientation; `masks[k]` belongs to `pattern.phases[k]`.
pub struct Known {
    pub pattern: Arc<Periodic>,
    pub masks: Vec<Mask>,
}

impl Known {
    fn new(pattern: Periodic) -> Known {
        Known {
            masks: pattern.phases.iter().map(|p| Mask::new(p)).collect(),
            pattern: Arc::new(pattern),
        }
    }
}

/// `known` in phase `phase`, its own coordinates moved by `anchor`.
pub struct Match {
    pub known: Arc<Known>,
    pub phase: u32,
    pub anchor: Cell,
}

#[derive(Clone)]
struct Form {
    known: Arc<Known>,
    phase: u32,
    /// Whether it was found by observation, not given by the catalogue.
    found: bool,
}

/// Every phase and orientation of the known patterns. The default index is
/// empty.
#[derive(Clone)]
pub struct PatternIndex {
    /// By walk key. Only looked up, never iterated for a result.
    forms: FxHashMap<u64, Vec<Form>>,
    /// Number of different forms.
    len: usize,
    found: usize,
    found_limit: usize,
}

impl Default for PatternIndex {
    fn default() -> Self {
        PatternIndex {
            forms: FxHashMap::default(),
            len: 0,
            found: 0,
            found_limit: FOUND_LIMIT,
        }
    }
}

impl PatternIndex {
    /// The patterns of the catalogue, those named by the user included.
    pub fn new(catalogue: &Catalogue) -> Self {
        let keys: Vec<PatternKey> = catalogue.keys().cloned().collect();
        Self::from_keys(&keys)
    }

    /// The patterns with these keys. One that is several patterns under the
    /// independence rule is left out, or they would be counted as one.
    pub fn from_keys<'a>(keys: impl IntoIterator<Item = &'a PatternKey>) -> Self {
        let mut index = Self::default();
        for key in keys {
            let p = from_key(key);
            if split_cycle(&p.phases, (p.dx, p.dy)).len() == 1 {
                index.add_forms(&p, false);
            }
        }
        index
    }

    /// The same index keeping at most `limit` found patterns.
    pub fn with_found_limit(mut self, limit: usize) -> Self {
        self.found_limit = limit;
        self
    }

    /// This index without the patterns added by [`Self::add_found`].
    pub fn catalogue_only(&self) -> Self {
        let mut forms = self.forms.clone();
        forms.retain(|_, list| {
            list.retain(|f| !f.found);
            !list.is_empty()
        });
        PatternIndex {
            len: forms.values().map(Vec::len).sum(),
            forms,
            found: 0,
            found_limit: self.found_limit,
        }
    }

    /// Adds all forms of a pattern found by observation, unless it is known or
    /// there are already as many as the index keeps. Returns the pattern as
    /// given, with its masks, whether it was added or not.
    pub fn add_found(&mut self, pattern: Periodic) -> Arc<Known> {
        if self.found < self.found_limit && self.add_forms(&pattern, true) {
            self.found += 1;
        }
        Arc::new(Known::new(pattern))
    }

    /// Every known pattern that fits with its first cell (the smallest) at
    /// `first`, larger ones first.
    pub fn matches_at(&self, first: Cell, alive: &dyn Fn(Cell) -> bool) -> Vec<Match> {
        self.matches_in(first, |c| neighbourhood(c, alive), alive)
    }

    /// [`Self::matches_at`] where `around` gives the live neighbours of a cell
    /// at once, as [`neighbourhood`] does. It is asked for cells less than
    /// [`WALK_CELLS`] away from `first`.
    pub(crate) fn matches_in(
        &self,
        first: Cell,
        around: impl Fn(Cell) -> u8,
        alive: &dyn Fn(Cell) -> bool,
    ) -> Vec<Match> {
        let Some(forms) = self.forms.get(&walk(first, around)) else {
            return Vec::new();
        };
        let mut matches: Vec<Match> = forms
            .iter()
            .filter_map(|f| {
                let mask = &f.known.masks[f.phase as usize];
                let (x, y) = mask.ones[0];
                let anchor = (first.0 - x, first.1 - y);
                mask.fits(anchor, alive).then(|| Match {
                    known: Arc::clone(&f.known),
                    phase: f.phase,
                    anchor,
                })
            })
            .collect();
        matches.sort_by(|a, b| {
            (b.ones().len().cmp(&a.ones().len())).then_with(|| a.cells().cmp(&b.cells()))
        });
        matches
    }

    /// Number of different forms: phases and orientations of all patterns.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Number of patterns added by [`Self::add_found`].
    pub fn found_count(&self) -> usize {
        self.found
    }

    /// Adds the forms not there yet; false if there were none.
    fn add_forms(&mut self, pattern: &Periodic, found: bool) -> bool {
        let before = self.len;
        for map in MAPS {
            let phases: Vec<Vec<Cell>> = pattern
                .phases
                .iter()
                .map(|phase| {
                    let mut cells: Vec<Cell> = phase.iter().map(|&c| map(c)).collect();
                    cells.sort_unstable();
                    cells
                })
                .collect();
            // Orientations that share one phase share them all.
            if self.has(&phases[0]) {
                continue;
            }
            let (dx, dy) = map((pattern.dx, pattern.dy));
            let known = Arc::new(Known::new(Periodic::from_phases(phases, dx, dy)));
            for (phase, mask) in known.masks.iter().enumerate() {
                self.forms
                    .entry(key_of(&mask.ones))
                    .or_default()
                    .push(Form {
                        known: Arc::clone(&known),
                        phase: phase as u32,
                        found,
                    });
                self.len += 1;
            }
        }
        self.len > before
    }

    /// True if there is a form with these cells (sorted), wherever they are.
    fn has(&self, cells: &[Cell]) -> bool {
        let shape = normalize(cells).0;
        self.forms.get(&key_of(cells)).is_some_and(|forms| {
            forms
                .iter()
                .any(|f| normalize(&f.known.masks[f.phase as usize].ones).0 == shape)
        })
    }
}

impl Match {
    fn ones(&self) -> &[Cell] {
        &self.known.masks[self.phase as usize].ones
    }

    /// The live cells on the plane, sorted.
    pub fn cells(&self) -> Vec<Cell> {
        translate(self.ones(), self.anchor)
    }
}

/// The walk key of the pattern consisting of `cells` (sorted).
fn key_of(cells: &[Cell]) -> u64 {
    let alive = |c: Cell| cells.binary_search(&c).is_ok();
    walk(cells[0], |c| neighbourhood(c, &alive))
}

/// Reads the neighbours of `first` and of the first live cells met from there,
/// [`WALK_CELLS`] in all, and returns the bits read after a leading 1.
fn walk(first: Cell, around: impl Fn(Cell) -> u8) -> u64 {
    let mut met = [first; WALK_CELLS];
    let mut count = 1;
    let mut next = 0;
    let mut key = 1;
    while next < count {
        let (x, y) = met[next];
        next += 1;
        let live = around((x, y));
        key = key << 8 | u64::from(live);
        let mut left = live;
        while left != 0 && count < WALK_CELLS {
            let (dx, dy) = NEIGHBOURS[left.trailing_zeros() as usize];
            left &= left - 1;
            let n = (x + dx, y + dy);
            if !met[..count].contains(&n) {
                met[count] = n;
                count += 1;
            }
        }
    }
    key
}

/// The live neighbours of a cell: bit `i` is the one at `NEIGHBOURS[i]`, row by
/// row from the north-west.
fn neighbourhood((x, y): Cell, alive: &dyn Fn(Cell) -> bool) -> u8 {
    NEIGHBOURS
        .iter()
        .enumerate()
        .fold(0, |bits, (i, (dx, dy))| {
            bits | u8::from(alive((x + dx, y + dy))) << i
        })
}

/// The index of the builtin catalogue, made once.
#[cfg(test)]
pub(crate) fn builtin() -> PatternIndex {
    static INDEX: std::sync::LazyLock<PatternIndex> =
        std::sync::LazyLock::new(|| PatternIndex::new(&Catalogue::builtin()));
    INDEX.clone()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::shape::orientations;
    use crate::{rle, shape};

    const BLOCK: &str = "2o$2o!";
    const BEEHIVE: &str = "b2o$o2bo$b2o!";
    const LOAF: &str = "b2o$o2bo$bobo$2bo!";
    const BLINKER: &str = "3o!";
    const GLIDER: &str = "bo$2bo$3o!";
    const LWSS: &str = "bo2bo$o4b$o3bo$4o!";

    fn cells(text: &str) -> Vec<Cell> {
        rle::parse(text).unwrap().cells
    }

    fn key(text: &str) -> PatternKey {
        PatternKey::from_rle(text).unwrap()
    }

    /// A character per cell of the mask's box: `1`, `0`, or `-` for anything.
    fn draw(mask: &Mask) -> String {
        let halo: Vec<Cell> = mask.halo.iter().map(|&(c, _)| c).collect();
        let zeros = [halo, mask.rim.clone()].concat();
        let b = bbox(&zeros).unwrap();
        let row = |y| {
            (b.x0..=b.x1)
                .map(|x| match (x, y) {
                    c if mask.ones.contains(&c) => '1',
                    c if zeros.contains(&c) => '0',
                    _ => '-',
                })
                .collect::<String>()
        };
        (b.y0..=b.y1).map(row).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn masks_equal_the_owners_examples() {
        let glider = "-00000-\n0000000\n0011100\n0000100\n-001000\n-00000-\n--000--";
        let pond = "--0000--\n-000000-\n00011000\n00100100\n00100100\n00011000\n-000000-\n--0000--";
        assert_eq!(draw(&Mask::new(&cells("3o$2bo$bo!"))), glider);
        assert_eq!(draw(&Mask::new(&cells("b2o$o2bo$o2bo$b2o!"))), pond);
    }

    #[test]
    fn own_counts_are_the_patterns_neighbours() {
        let mask = Mask::new(&cells(BLOCK));
        let count = |c| mask.halo.iter().find(|h| h.0 == c).map(|h| h.1);
        assert_eq!(count((-1, -1)), Some(1));
        assert_eq!(count((2, 0)), Some(2));
        assert_eq!(count((3, 0)), None);
        assert_eq!(mask.halo.len(), 12);
    }

    #[test]
    fn forms_are_not_repeated() {
        for (body, forms) in [
            (BLOCK, 1),
            (BEEHIVE, 2),
            (LOAF, 4),
            (BLINKER, 2),
            (GLIDER, 16),
            (LWSS, 16),
        ] {
            let index = PatternIndex::from_keys([&key(body)]);
            assert_eq!(index.len(), forms, "{body}");
        }
    }

    #[test]
    fn fits_follows_the_independence_rule() {
        let fits = |body: &str, extra: &[Cell]| {
            let ones = cells(body);
            let alive = |c: Cell| ones.contains(&c) || extra.contains(&c);
            Mask::new(&ones).fits((0, 0), &alive)
        };
        assert!(fits(BLOCK, &[]));
        assert!(!fits(BLOCK, &[(2, 0)]), "touching");
        let bi_block = [(3, 0), (3, 1), (4, 0), (4, 1)];
        assert!(!fits(BLOCK, &bi_block), "bi-block");
        assert!(fits(BLOCK, &[(4, 0), (4, 1), (5, 0), (5, 1)]), "two apart");
        // A far diagonal corner adds one neighbour to a cell that has one.
        assert!(fits(BLOCK, &[(3, 3)]));
        // One more neighbour for a cell that has two: a count of 3 that differs.
        assert!(!fits(BLOCK, &[(3, 0)]));
        assert!(fits("bo$obo$bo!", &cells("5bo$4bobo$5bo!")), "tub pair");
        // Every live cell is needed.
        let three = [(0, 0), (1, 0), (0, 1)];
        assert!(!Mask::new(&cells(BLOCK)).fits((0, 0), &|c| three.contains(&c)));
    }

    /// Calls `check(name, key, placed cells, matches at their first cell)` for
    /// every phase and orientation of every builtin entry.
    fn for_every_form(check: impl Fn(&str, &PatternKey, &[Cell], &[Match])) {
        let catalogue = Catalogue::builtin();
        let index = PatternIndex::new(&catalogue);
        for entry in catalogue.entries() {
            let key = key(&entry.rle);
            for phase in &from_key(&key).phases {
                for form in orientations(phase) {
                    let placed = shape::translate(&form, (-37, 90));
                    let set: BTreeSet<Cell> = placed.iter().copied().collect();
                    let matches = index.matches_at(placed[0], &|c| set.contains(&c));
                    check(&entry.name, &key, &placed, &matches);
                }
            }
        }
    }

    #[test]
    fn every_entry_is_matched_in_every_form() {
        for_every_form(|name, key, placed, matches| {
            let m = matches
                .iter()
                .find(|m| m.known.pattern.key == *key)
                .unwrap_or_else(|| panic!("{name} is not matched"));
            let phase = &m.known.pattern.phases[m.phase as usize];
            assert_eq!(shape::translate(phase, m.anchor), placed, "{name}");
        });
    }

    #[test]
    fn larger_matches_come_first() {
        for_every_form(|name, _, _, matches| {
            let sizes = matches
                .iter()
                .map(|m| m.known.pattern.phases[m.phase as usize].len());
            assert!(sizes.rev().is_sorted(), "{name}");
        });
    }

    #[test]
    fn an_entry_of_two_patterns_is_left_out() {
        assert!(PatternIndex::from_keys([&key("2o5b2o$2o5b2o!")]).is_empty());
    }

    fn found(text: &str) -> Periodic {
        let p = from_key(&key(text));
        Periodic::from_phases(p.phases.clone(), p.dx, p.dy)
    }

    #[test]
    fn found_patterns_respect_the_limit() {
        let mut index = PatternIndex::default().with_found_limit(1);
        index.add_found(found(BLOCK));
        let blinker = index.add_found(found(BLINKER));
        assert_eq!(index.found_count(), 1);
        assert_eq!(blinker.masks.len(), 2);
        assert_eq!(index.len(), 1);
        assert!(index.catalogue_only().is_empty());
        // By default there is room for both.
        let mut index = PatternIndex::from_keys([&key(BLOCK)]);
        index.add_found(found(BLINKER));
        assert_eq!(index.len(), 3);
        assert_eq!(index.catalogue_only().len(), 1);
    }

    #[test]
    fn adding_a_known_pattern_changes_nothing() {
        let mut index = PatternIndex::from_keys([&key(GLIDER)]);
        index.add_found(found(GLIDER));
        assert_eq!((index.len(), index.found_count()), (16, 0));
    }
}
