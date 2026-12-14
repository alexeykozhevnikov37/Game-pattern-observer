//! Solo test of a shape and the identity of the pattern it turns out to be.

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::rle::{self, RleError};
use crate::shape::{bbox, normalize, orientations, translate};
use crate::{Cell, PERIOD_LIMIT, Rect, Universe};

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
    let mut universe = Universe::from_cells(normalized.iter().copied());
    let start = universe.cells();
    let Some(&first) = start.first() else {
        return Verdict::Other;
    };
    let mut phases = vec![start.clone()];
    for period in 1..=PERIOD_LIMIT {
        universe.step();
        let cells = universe.cells();
        let Some(&(x, y)) = cells.first() else {
            break;
        };
        // Moving every cell alike keeps their order, so the first cells give
        // the only possible displacement.
        let (dx, dy) = (x - first.0, y - first.1);
        let returned = cells.len() == start.len()
            && start
                .iter()
                .zip(&cells)
                .all(|(&(sx, sy), &c)| (sx + dx, sy + dy) == c);
        if returned {
            let key = PatternKey::of_phases(&phases);
            let union_box = bbox(&phases.concat()).expect("a periodic pattern has live cells");
            return Verdict::Periodic(Arc::new(Periodic {
                period,
                dx,
                dy,
                phases,
                key,
                union_box,
            }));
        }
        phases.push(cells);
    }
    Verdict::Other
}

/// The pattern of a key, tested in the key's own coordinates.
pub fn from_key(key: &PatternKey) -> Arc<Periodic> {
    match solo(key.cells()) {
        Verdict::Periodic(p) => p,
        Verdict::Other => unreachable!("a key is a phase of a periodic pattern"),
    }
}

/// Remembers the verdict of every normalised shape tested.
#[derive(Default)]
pub struct ShapeCache {
    verdicts: HashMap<Vec<Cell>, Verdict>,
}

impl ShapeCache {
    /// [`solo`] of the shape, run only the first time the shape is seen.
    pub fn verdict(&mut self, normalized: &[Cell]) -> Verdict {
        if let Some(verdict) = self.verdicts.get(normalized) {
            return verdict.clone();
        }
        let verdict = solo(normalized);
        self.verdicts.insert(normalized.to_vec(), verdict.clone());
        verdict
    }

    /// Number of shapes remembered.
    pub fn len(&self) -> usize {
        self.verdicts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.verdicts.is_empty()
    }

    /// Number of remembered shapes with more than `n` cells.
    #[cfg(test)]
    pub(crate) fn count_larger_than(&self, n: usize) -> usize {
        self.verdicts.keys().filter(|shape| shape.len() > n).count()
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
            let mut u = Universe::from_cells(shape(body));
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
    fn fingerprint_is_start_of_fnv1a() {
        // Reference values computed outside this crate.
        assert_eq!(periodic(BLOCK).fingerprint(), "fa534f");
        assert_eq!(periodic(BLINKER).fingerprint(), "cc8414");
    }
}
