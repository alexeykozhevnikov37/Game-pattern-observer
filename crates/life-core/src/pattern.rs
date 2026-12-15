//! Solo test of a shape and the identity of the pattern it turns out to be.

use std::sync::Arc;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::engine::next_row;
use crate::rle::{self, RleError};
use crate::shape::{bbox, normalize, orientations, translate};
use crate::{Cell, PERIOD_LIMIT, Rect};

/// What kind of object a set of cells is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Still,
    Oscillator,
    Ship,
    Other,
}

/// The identity of a periodic pattern: the same whichever of its phases and
/// orientations was looked at. It is the phase and orientation with the fewest
/// cells, the lexicographically least among those, normalised.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct PatternKey(Vec<Cell>);

impl PatternKey {
    pub fn cells(&self) -> &[Cell] {
        &self.0
    }

    /// The key as a one-line RLE body.
    pub fn to_rle(&self) -> String {
        rle::body(&self.0)
    }

    /// The key of the pattern given as RLE, in any phase and orientation. A
    /// pattern that is not periodic has no key and is an `RleError::Syntax`.
    pub fn from_rle(body: &str) -> Result<PatternKey, RleError> {
        match solo(&normalize(&rle::parse(body)?.cells).0) {
            Verdict::Periodic(p) => Ok(p.key.clone()),
            Verdict::Other => Err(RleError::Syntax("the pattern is not periodic".into())),
        }
    }

    /// The key of the pattern that goes through `phases`.
    fn of_phases(phases: &[Vec<Cell>]) -> PatternKey {
        let fewest = phases.iter().map(Vec::len).min().unwrap_or(0);
        let least = phases
            .iter()
            .filter(|phase| phase.len() == fewest)
            .flat_map(|phase| orientations(phase))
            .min();
        PatternKey(least.unwrap_or_default())
    }
}

/// A pattern that returns to its starting shape, possibly somewhere else.
pub struct Periodic {
    /// Ticks until the shape returns.
    pub period: u32,
    /// Displacement over one period.
    pub dx: i32,
    pub dy: i32,
    /// `phases[k]` holds the cells `k` ticks after the tested shape, in that
    /// shape's coordinates (true positions, not re-normalised), sorted.
    pub phases: Vec<Vec<Cell>>,
    pub key: PatternKey,
    /// The box holding every phase, so it is not rebuilt per call.
    union_box: Rect,
}

impl Periodic {
    /// The pattern that goes through `phases`, one or more whole cycles with
    /// every phase sorted, and is then moved by `(dx, dy)`. Its period is the
    /// smallest one that fits.
    pub fn from_phases(mut phases: Vec<Vec<Cell>>, dx: i32, dy: i32) -> Periodic {
        if let Some(period) = (1..phases.len()).find(|&k| phases[k] == phases[0]) {
            phases.truncate(period);
        }
        Periodic {
            period: phases.len() as u32,
            dx,
            dy,
            key: PatternKey::of_phases(&phases),
            union_box: bbox(&phases.concat()).expect("a periodic pattern has live cells"),
            phases,
        }
    }

    pub fn category(&self) -> Category {
        if self.period == 1 {
            Category::Still
        } else if (self.dx, self.dy) == (0, 0) {
            Category::Oscillator
        } else {
            Category::Ship
        }
    }

    /// The cells `age` ticks after the tested shape.
    pub fn cells_at(&self, age: u64) -> Vec<Cell> {
        let period = u64::from(self.period);
        let laps = (age / period) as i32;
        translate(
            &self.phases[(age % period) as usize],
            (laps * self.dx, laps * self.dy),
        )
    }

    /// For a ship, the bounding box of its cells at `age`; for anything else,
    /// the box holding every phase.
    pub fn boundary_at(&self, age: u64) -> Rect {
        if self.category() == Category::Ship {
            bbox(&self.cells_at(age)).expect("a periodic pattern has live cells")
        } else {
            self.union_box
        }
    }

    /// A short name for the pattern: the first 6 hex digits of the 64-bit
    /// FNV-1a hash of the key cells as little-endian `i32` pairs.
    pub fn fingerprint(&self) -> String {
        let hash = self
            .key
            .cells()
            .iter()
            .flat_map(|&(x, y)| [x.to_le_bytes(), y.to_le_bytes()])
            .flatten()
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
            });
        format!("{:06x}", hash >> 40)
    }
}

/// The outcome of the solo test.
#[derive(Clone)]
pub enum Verdict {
    Other,
    Periodic(Arc<Periodic>),
}

/// Runs the shape alone for up to `PERIOD_LIMIT` ticks. It is periodic if in
/// that time it returns to its starting shape, moved or not.
pub fn solo(normalized: &[Cell]) -> Verdict {
    let mut start = normalized.to_vec();
    start.sort_unstable();
    start.dedup();
    let Some(&first) = start.first() else {
        return Verdict::Other;
    };
    let mut grid = SoloGrid::new(&start);
    for period in 1..=PERIOD_LIMIT {
        if !grid.step() {
            break;
        }
        // Only a phase with the starting population can be the start again.
        if grid.population() != start.len() {
            continue;
        }
        let cells = grid.cells();
        // Moving every cell alike keeps their order, so the first cells give
        // the only possible displacement.
        let (x, y) = cells[0];
        let (dx, dy) = (x - first.0, y - first.1);
        let returned = start
            .iter()
            .zip(&cells)
            .all(|(&(sx, sy), &c)| (sx + dx, sy + dy) == c);
        if returned {
            // Run it again, keeping the phases this time.
            let mut replay = SoloGrid::new(&start);
            let mut phases = vec![start.clone()];
            for _ in 1..period {
                replay.step();
                phases.push(replay.cells());
            }
            return Verdict::Periodic(Arc::new(Periodic::from_phases(phases, dx, dy)));
        }
    }
    Verdict::Other
}

/// A shape on a fixed grid of bit rows wide enough for every step of a solo
/// run: a pattern grows by at most one cell per tick on each side. Bit `i` of
/// word `k` of a row is column `64k + i`, as in the engine's tiles.
struct SoloGrid {
    /// The plane position of column 0, row 0.
    origin: Cell,
    words: usize,
    height: usize,
    rows: Vec<u64>,
    /// The rows of `rows` that may hold live cells, inclusive.
    live: (usize, usize),
    /// The buffer for the next generation, and its rows that may be set.
    spare: Vec<u64>,
    spare_live: Option<(usize, usize)>,
}

impl SoloGrid {
    fn new(cells: &[Cell]) -> Self {
        let b = bbox(cells).expect("a non-empty shape");
        let margin = PERIOD_LIMIT as i32 + 1;
        let origin = (b.x0 - margin, b.y0 - margin);
        let words = ((b.width() + 2 * margin) as usize).div_ceil(64);
        let height = (b.height() + 2 * margin) as usize;
        let mut rows = vec![0u64; words * height];
        for &(x, y) in cells {
            let (cx, cy) = ((x - origin.0) as usize, (y - origin.1) as usize);
            rows[cy * words + cx / 64] |= 1 << (cx % 64);
        }
        let live = ((b.y0 - origin.1) as usize, (b.y1 - origin.1) as usize);
        SoloGrid {
            origin,
            words,
            height,
            spare: vec![0u64; rows.len()],
            rows,
            live,
            spare_live: None,
        }
    }

    /// One B3/S23 step. False if nothing is left alive.
    fn step(&mut self) -> bool {
        if let Some((a, b)) = self.spare_live.take() {
            self.spare[a * self.words..(b + 1) * self.words].fill(0);
        }
        let (lo, hi) = (
            self.live.0.saturating_sub(1),
            (self.live.1 + 1).min(self.height - 1),
        );
        let words = self.words;
        let empty = vec![0u64; words];
        let (rows, spare) = (&self.rows, &mut self.spare);
        let row = |r: usize| &rows[r * words..][..words];
        let mut live: Option<(usize, usize)> = None;
        for r in lo..=hi {
            let above = if r > 0 { row(r - 1) } else { &empty };
            let mid = row(r);
            let below = if r + 1 < self.height {
                row(r + 1)
            } else {
                &empty
            };
            let triple = |row: &[u64], k: usize| {
                let west = if k > 0 { row[k - 1] } else { 0 };
                (west, row[k], row.get(k + 1).copied().unwrap_or(0))
            };
            let mut any = 0;
            for k in 0..words {
                let word = next_row(triple(above, k), triple(mid, k), triple(below, k));
                spare[r * words + k] = word;
                any |= word;
            }
            if any != 0 {
                live = Some(live.map_or((r, r), |(a, _)| (a, r)));
            }
        }
        std::mem::swap(&mut self.rows, &mut self.spare);
        // The old generation is now the spare; it may be set in its live rows.
        self.spare_live = Some(self.live);
        match live {
            Some(l) => {
                self.live = l;
                true
            }
            None => {
                self.live = (lo, hi);
                false
            }
        }
    }

    fn live_words(&self) -> &[u64] {
        &self.rows[self.live.0 * self.words..(self.live.1 + 1) * self.words]
    }

    fn population(&self) -> usize {
        self.live_words()
            .iter()
            .map(|w| w.count_ones() as usize)
            .sum()
    }

    /// The live cells, sorted.
    fn cells(&self) -> Vec<Cell> {
        let mut out = Vec::new();
        for (i, &word) in self.live_words().iter().enumerate() {
            let (r, k) = (self.live.0 + i / self.words, i % self.words);
            let mut bits = word;
            while bits != 0 {
                let x = (k * 64) as i32 + bits.trailing_zeros() as i32;
                out.push((self.origin.0 + x, self.origin.1 + r as i32));
                bits &= bits - 1;
            }
        }
        out.sort_unstable();
        out
    }
}

/// The pattern of a key, tested in the key's own coordinates.
pub fn from_key(key: &PatternKey) -> Arc<Periodic> {
    match solo(key.cells()) {
        Verdict::Periodic(p) => p,
        Verdict::Other => unreachable!("a key is a phase of a periodic pattern"),
    }
}

/// Shapes a [`ShapeCache`] keeps by default: enough for every shape that
/// recurs across soups, while a worker thread's memory stays bounded.
pub const SHAPE_CACHE_LIMIT: usize = 1 << 16;

/// Remembers the verdicts of recently seen normalised shapes, at most
/// [`SHAPE_CACHE_LIMIT`] (or the limit given) at a time. A verdict depends only
/// on the shape, so forgetting one changes nothing but the time to get it.
///
/// Shapes are kept in two generations: a new or reused shape goes into the
/// recent one, and once that is full the older one is dropped and the recent
/// one takes its place. Shapes that keep recurring therefore stay.
pub struct ShapeCache {
    recent: FxHashMap<Vec<Cell>, Verdict>,
    older: FxHashMap<Vec<Cell>, Verdict>,
    /// Shapes a generation holds before it becomes the older one.
    generation_limit: usize,
}

impl Default for ShapeCache {
    fn default() -> Self {
        Self::with_limit(SHAPE_CACHE_LIMIT)
    }
}

impl ShapeCache {
    /// A cache holding at most `limit` shapes (at least 2).
    pub fn with_limit(limit: usize) -> Self {
        let limit = limit.max(2);
        ShapeCache {
            recent: FxHashMap::default(),
            older: FxHashMap::default(),
            generation_limit: limit / 2,
        }
    }

    /// [`solo`] of the shape, run only if the shape is not remembered.
    pub fn verdict(&mut self, normalized: &[Cell]) -> Verdict {
        if let Some(verdict) = self.recent.get(normalized) {
            return verdict.clone();
        }
        let (shape, verdict) = match self.older.remove_entry(normalized) {
            Some(found) => found,
            None => (normalized.to_vec(), solo(normalized)),
        };
        if self.recent.len() >= self.generation_limit {
            self.older = std::mem::take(&mut self.recent);
        }
        self.recent.insert(shape, verdict.clone());
        verdict
    }

    /// Number of shapes remembered.
    pub fn len(&self) -> usize {
        self.recent.len() + self.older.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of remembered shapes with more than `n` cells.
    #[cfg(test)]
    pub(crate) fn count_larger_than(&self, n: usize) -> usize {
        self.recent
            .keys()
            .chain(self.older.keys())
            .filter(|shape| shape.len() > n)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: &str = "2o$2o!";
    const BLINKER: &str = "3o!";
    const GLIDER: &str = "bo$2bo$3o!";
    const LWSS: &str = "bo2bo$o4b$o3bo$4o!";
    const BEACON: &str = "2o2b$o3b$3bo$2b2o!";
    const POND: &str = "b2o$o2bo$o2bo$b2o!";
    const PENTADECATHLON: &str = "2bo4bo2b$2ob4ob2o$2bo4bo!";
    const R_PENTOMINO: &str = "b2o$2o$bo!";

    fn shape(body: &str) -> Vec<Cell> {
        normalize(&rle::parse(body).expect("should parse").cells).0
    }

    fn periodic(body: &str) -> Arc<Periodic> {
        match solo(&shape(body)) {
            Verdict::Periodic(p) => p,
            Verdict::Other => panic!("{body} is not periodic"),
        }
    }

    /// Period, displacement and category.
    fn motion(body: &str) -> (u32, i32, i32, Category) {
        let p = periodic(body);
        (p.period, p.dx, p.dy, p.category())
    }

    fn size_at(p: &Periodic, age: u64) -> (i32, i32) {
        let b = p.boundary_at(age);
        (b.width(), b.height())
    }

    #[test]
    fn block_is_still() {
        assert_eq!(motion(BLOCK), (1, 0, 0, Category::Still));
    }

    #[test]
    fn blinker_is_p2_oscillator() {
        assert_eq!(motion(BLINKER), (2, 0, 0, Category::Oscillator));
    }

    #[test]
    fn glider_is_ship() {
        assert_eq!(motion(GLIDER), (4, 1, 1, Category::Ship));
    }

    #[test]
    fn lwss_is_ship() {
        assert_eq!(motion(LWSS), (4, -2, 0, Category::Ship));
    }

    #[test]
    fn pentadecathlon_p15() {
        assert_eq!(motion(PENTADECATHLON), (15, 0, 0, Category::Oscillator));
    }

    #[test]
    fn r_pentomino_is_other() {
        assert!(matches!(solo(&shape(R_PENTOMINO)), Verdict::Other));
    }

    #[test]
    fn dying_shape_is_other() {
        assert!(matches!(solo(&[(0, 0)]), Verdict::Other));
        assert!(matches!(solo(&[]), Verdict::Other));
    }

    #[test]
    fn key_same_for_all_phases_and_orientations() {
        for body in [GLIDER, BEACON] {
            let p = periodic(body);
            for phase in &p.phases {
                for turned in orientations(phase) {
                    match solo(&turned) {
                        Verdict::Periodic(q) => assert_eq!(q.key, p.key),
                        Verdict::Other => panic!("a phase of {body} is not periodic"),
                    }
                }
            }
        }
    }

    #[test]
    fn key_prefers_smallest_phase() {
        assert_eq!(periodic(BEACON).key.cells().len(), 6);
    }

    #[test]
    fn boundaries_match_spec() {
        assert_eq!(size_at(&periodic(BLOCK), 0), (2, 2));
        assert_eq!(size_at(&periodic(POND), 0), (4, 4));
        let (blinker, glider, lwss) = (periodic(BLINKER), periodic(GLIDER), periodic(LWSS));
        for age in 0..8 {
            assert_eq!(size_at(&blinker, age), (3, 3), "blinker at {age}");
            assert_eq!(size_at(&glider, age), (3, 3), "glider at {age}");
            assert_eq!(size_at(&lwss, age), (5, 4), "LWSS at {age}");
        }
    }

    #[test]
    fn glider_boundary_moves() {
        let p = periodic(GLIDER);
        let b = p.boundary_at(0);
        let moved = Rect {
            x0: b.x0 + 1,
            y0: b.y0 + 1,
            x1: b.x1 + 1,
            y1: b.y1 + 1,
        };
        assert_eq!(p.boundary_at(4), moved);
    }

    #[test]
    fn cells_at_matches_engine() {
        for body in [GLIDER, LWSS] {
            let p = periodic(body);
            let mut u = crate::Universe::from_cells(shape(body));
            for age in 0..12 {
                assert_eq!(p.cells_at(age), u.cells(), "{body} at {age}");
                u.step();
            }
        }
    }

    #[test]
    fn cache_returns_same_arc() {
        let mut cache = ShapeCache::default();
        assert!(cache.is_empty());
        let glider = shape(GLIDER);
        let (first, second) = (cache.verdict(&glider), cache.verdict(&glider));
        match (first, second) {
            (Verdict::Periodic(a), Verdict::Periodic(b)) => assert!(Arc::ptr_eq(&a, &b)),
            _ => panic!("the glider is periodic"),
        }
        assert_eq!(cache.len(), 1);
    }

    fn same_verdict(a: &Verdict, b: &Verdict) -> bool {
        match (a, b) {
            (Verdict::Other, Verdict::Other) => true,
            (Verdict::Periodic(a), Verdict::Periodic(b)) => {
                (a.key == b.key)
                    && (a.period, a.dx, a.dy) == (b.period, b.dx, b.dy)
                    && a.phases == b.phases
            }
            _ => false,
        }
    }

    #[test]
    fn cache_stays_within_its_limit() {
        let mut cache = ShapeCache::with_limit(8);
        // Rows of 1 to 40 cells: dying, a blinker, and others.
        let rows: Vec<Vec<Cell>> = (1..=40).map(|n| (0..n).map(|x| (x, 0)).collect()).collect();
        for _ in 0..3 {
            for row in &rows {
                assert!(
                    same_verdict(&cache.verdict(row), &solo(row)),
                    "{} cells",
                    row.len()
                );
                assert!(cache.len() <= 8, "{} shapes", cache.len());
            }
        }
        assert!(matches!(cache.verdict(&rows[2]), Verdict::Periodic(_)));
    }

    #[test]
    fn cache_keeps_a_recurring_shape() {
        let mut cache = ShapeCache::with_limit(4);
        let glider = shape(GLIDER);
        let Verdict::Periodic(first) = cache.verdict(&glider) else {
            panic!("the glider is periodic");
        };
        for n in 4..100 {
            let row: Vec<Cell> = (0..n).map(|x| (x, 0)).collect();
            cache.verdict(&row);
            let Verdict::Periodic(again) = cache.verdict(&glider) else {
                panic!("the glider is periodic");
            };
            assert!(
                Arc::ptr_eq(&first, &again),
                "tested again after a {n}-cell row"
            );
        }
    }

    #[test]
    fn key_rle_roundtrip() {
        for body in [GLIDER, BEACON, LWSS, PENTADECATHLON] {
            let k = periodic(body).key.clone();
            assert_eq!(PatternKey::from_rle(&k.to_rle()).expect("periodic"), k);
            assert_eq!(from_key(&k).key, k);
        }
    }

    #[test]
    fn from_rle_canonicalises_any_phase() {
        let key = PatternKey::from_rle(GLIDER).expect("periodic");
        assert_eq!(key, periodic(GLIDER).key);
        let other_way_up = PatternKey::from_rle("3o$2bo$bo!").expect("periodic");
        assert_eq!(other_way_up, key);
    }

    #[test]
    fn from_rle_rejects_shapes_that_are_not_periodic() {
        for body in ["o!", R_PENTOMINO, "x = 0, y = 0\n!", "not a pattern"] {
            assert!(
                matches!(PatternKey::from_rle(body), Err(RleError::Syntax(_))),
                "{body:?} was accepted"
            );
        }
    }

    #[test]
    fn from_phases_equals_solo_and_reduces() {
        for body in [BLOCK, BLINKER, PENTADECATHLON, GLIDER] {
            let p = periodic(body);
            let q = Periodic::from_phases(p.phases.clone(), p.dx, p.dy);
            assert_eq!(
                (q.period, q.dx, q.dy, &q.key),
                (p.period, p.dx, p.dy, &p.key)
            );
            assert_eq!(q.boundary_at(5), p.boundary_at(5));
        }
        let blinker = periodic(BLINKER);
        let thrice = Periodic::from_phases([&blinker.phases[..]; 3].concat(), 0, 0);
        assert_eq!((thrice.period, &thrice.key), (2, &blinker.key));
    }

    #[test]
    fn fingerprint_is_start_of_fnv1a() {
        // Reference values computed outside this crate.
        assert_eq!(periodic(BLOCK).fingerprint(), "fa534f");
        assert_eq!(periodic(BLINKER).fingerprint(), "cc8414");
    }

    proptest::proptest! {
        #[test]
        fn solo_grid_steps_like_the_engine(
            cells in proptest::collection::vec((-70i32..70, -70i32..70), 1..60)
        ) {
            let mut start = cells.clone();
            start.sort_unstable();
            start.dedup();
            let mut grid = SoloGrid::new(&start);
            let mut u = crate::Universe::from_cells(start.iter().copied());
            for _ in 0..PERIOD_LIMIT {
                let alive = grid.step();
                u.step();
                proptest::prop_assert_eq!(alive, u.population() > 0);
                if !alive {
                    break;
                }
                proptest::prop_assert_eq!(grid.cells(), u.cells());
            }
        }
    }
}
