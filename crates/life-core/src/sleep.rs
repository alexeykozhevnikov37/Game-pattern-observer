//! Recordings of quiet tiles (sleeping patterns design of 2026-12-16).
//!
//! A tile whose live cells all belong to settled objects is recorded for one
//! full cycle of those objects while every one of them is still being checked.
//! From then on, a tile that equals its recording for the current step holds
//! exactly what it held one cycle earlier, so nothing in it needs looking at.
//!
//! This module knows tiles, rows and object ids. What makes a tile quiet, and
//! what follows from a recording being kept or dropped, is the classifier's
//! business.

use std::cell::OnceCell;
use std::collections::BTreeSet;

use rustc_hash::FxHashMap;

use crate::observe::lcm;
use crate::safety::{DIRECTIONS, project};
use crate::{Cell, PERIOD_LIMIT, TileCoord};

/// The rows of a tile, as in [`crate::Universe::tile`].
pub(crate) type Rows = [u64; 64];

pub(crate) const EMPTY: Rows = [0; 64];

/// The owner of each live cell of one tile on one step, as
/// `(row * 64 + column, id)`, sorted.
pub(crate) type Owners = Vec<(u16, u64)>;

/// A tile whose content repeats: it holds `rows[k]` at every generation
/// `t0 + k` plus a multiple of the period.
#[derive(Clone)]
pub(crate) struct Recorded {
    t0: u64,
    rows: Vec<Rows>,
    /// `owners[k]` belongs to `rows[k]`.
    owners: Vec<Owners>,
    /// Every object in `owners`, sorted and without repeats.
    ids: Vec<u64>,
    /// How far `rows[k]` reach, once asked for.
    borders: Vec<OnceCell<[Option<i32>; 8]>>,
}

impl Recorded {
    /// The first generation of the recording.
    pub(crate) fn t0(&self) -> u64 {
        self.t0
    }

    /// The number of steps after which the tile repeats.
    pub(crate) fn period(&self) -> u32 {
        self.rows.len() as u32
    }

    /// Every object that owned a cell of the tile in some step, sorted.
    pub(crate) fn ids(&self) -> &[u64] {
        &self.ids
    }

    fn phase(&self, generation: u64) -> usize {
        ((generation - self.t0) % self.rows.len() as u64) as usize
    }

    /// True if `rows`, the tile at `generation` (`None` if it has no live
    /// cells), is what the recording holds for that step.
    pub(crate) fn matches(&self, generation: u64, rows: Option<&Rows>) -> bool {
        rows.unwrap_or(&EMPTY) == &self.rows[self.phase(generation)]
    }

    /// The owner of cell `c` of this tile at `generation`, if it is alive then.
    pub(crate) fn owner(&self, generation: u64, c: Cell) -> Option<u64> {
        let place = ((c.1 & 63) * 64 + (c.0 & 63)) as u16;
        let owners = &self.owners[self.phase(generation)];
        let i = owners.binary_search_by_key(&place, |&(p, _)| p).ok()?;
        Some(owners[i].1)
    }

    /// The largest position of the tile's cells at `generation` along each of
    /// [`DIRECTIONS`], `t` being where the tile is; `None` if it is empty then.
    pub(crate) fn border(&self, generation: u64, t: TileCoord) -> [Option<i32>; 8] {
        let phase = self.phase(generation);
        *self.borders[phase].get_or_init(|| {
            let mut border = [None; 8];
            for (y, row) in (t.1 * 64..).zip(&self.rows[phase]) {
                let mut bits = *row;
                while bits != 0 {
                    let x = t.0 * 64 + bits.trailing_zeros() as i32;
                    bits &= bits - 1;
                    for (best, u) in border.iter_mut().zip(DIRECTIONS) {
                        let p = project((x, y), u);
                        if best.is_none_or(|b| p > b) {
                            *best = Some(p);
                        }
                    }
                }
            }
            border
        })
    }
}

/// A recording in progress: consecutive steps from `t0`.
#[derive(Clone)]
struct Running {
    t0: u64,
    /// The lcm of the periods of the owners seen so far.
    period: u64,
    rows: Vec<Rows>,
    owners: Vec<Owners>,
}

/// The recordings of all tiles, finished and in progress.
#[derive(Default, Clone)]
pub(crate) struct Recordings {
    done: FxHashMap<TileCoord, Recorded>,
    running: FxHashMap<TileCoord, Running>,
    /// The tiles in `done` with a period above 1.
    cycling: BTreeSet<TileCoord>,
}

impl Recordings {
    /// Adds this step of a quiet tile that has no finished recording: its
    /// `rows` (`None` if it has no live cells) and their `owners`, whose
    /// periods `period_of` gives. Steps must be consecutive: after a gap the
    /// recording starts again from this step. Returns true if the tile has
    /// just become recorded, which takes as many steps as the lcm of the
    /// periods of all owners seen. A tile where that exceeds [`PERIOD_LIMIT`]
    /// is never recorded.
    pub(crate) fn record(
        &mut self,
        t: TileCoord,
        generation: u64,
        rows: Option<&Rows>,
        owners: Owners,
        period_of: &dyn Fn(u64) -> u32,
    ) -> bool {
        debug_assert!(!self.done.contains_key(&t), "{t:?} is already recorded");
        let mut running = match self.running.remove(&t) {
            Some(r) if r.t0 + r.rows.len() as u64 == generation => r,
            _ => Running {
                t0: generation,
                period: 1,
                rows: Vec::new(),
                owners: Vec::new(),
            },
        };
        let mut last = None;
        for &(_, id) in &owners {
            // Cells of one object mostly come in runs.
            if last != Some(id) {
                last = Some(id);
                running.period = lcm(running.period as u32, period_of(id));
                if running.period > u64::from(PERIOD_LIMIT) {
                    return false;
                }
            }
        }
        running.rows.push(rows.copied().unwrap_or(EMPTY));
        running.owners.push(owners);
        if (running.rows.len() as u64) < running.period {
            self.running.insert(t, running);
            return false;
        }
        let mut ids: Vec<u64> = running.owners.iter().flatten().map(|&(_, id)| id).collect();
        ids.sort_unstable();
        ids.dedup();
        if running.period > 1 {
            self.cycling.insert(t);
        }
        self.done.insert(
            t,
            Recorded {
                t0: running.t0,
                borders: running.rows.iter().map(|_| OnceCell::new()).collect(),
                rows: running.rows,
                owners: running.owners,
                ids,
            },
        );
        true
    }

    /// Forgets a recording in progress: the tile was not quiet.
    pub(crate) fn restart(&mut self, t: TileCoord) {
        self.running.remove(&t);
    }

    pub(crate) fn get(&self, t: TileCoord) -> Option<&Recorded> {
        self.done.get(&t)
    }

    /// True if `t` has a finished recording.
    pub(crate) fn is_recorded(&self, t: TileCoord) -> bool {
        self.done.contains_key(&t)
    }

    /// Drops the recording of `t`, finished or in progress; true if it was
    /// finished.
    pub(crate) fn drop(&mut self, t: TileCoord) -> bool {
        self.running.remove(&t);
        self.cycling.remove(&t);
        self.done.remove(&t).is_some()
    }

    /// The recorded tiles that change from step to step, in order: the ones
    /// to compare on every step.
    pub(crate) fn cycling(&self) -> impl Iterator<Item = TileCoord> + '_ {
        self.cycling.iter().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: TileCoord = (3, 4);

    /// The rows of a tile with the cells at these (column, row) places.
    fn rows(cells: &[(u16, u16)]) -> Rows {
        let mut rows = EMPTY;
        for &(x, y) in cells {
            rows[usize::from(y)] |= 1 << x;
        }
        rows
    }

    /// All of `cells` owned by `id`.
    fn owned_by(id: u64, cells: &[(u16, u16)]) -> Owners {
        let mut owners: Owners = cells.iter().map(|&(x, y)| (y * 64 + x, id)).collect();
        owners.sort_unstable();
        owners
    }

    /// Records `steps` steps from generation `from`, the tile alternating
    /// between the given contents, all owned by object 5 of `period`.
    /// Returns the result of each step.
    fn record(
        r: &mut Recordings,
        from: u64,
        steps: u64,
        contents: &[&[(u16, u16)]],
        period: u32,
    ) -> Vec<bool> {
        (0..steps)
            .map(|k| {
                let cells = contents[k as usize % contents.len()];
                r.record(T, from + k, Some(&rows(cells)), owned_by(5, cells), &|_| {
                    period
                })
            })
            .collect()
    }

    const FLAT: &[(u16, u16)] = &[(1, 2), (2, 2), (3, 2)];
    const UPRIGHT: &[(u16, u16)] = &[(2, 1), (2, 2), (2, 3)];

    #[test]
    fn an_empty_tile_is_recorded_in_one_step() {
        let mut r = Recordings::default();
        assert!(r.record(T, 7, None, Vec::new(), &|_| 1));
        let done = r.get(T).expect("recorded");
        assert_eq!((done.t0(), done.period()), (7, 1));
        assert!(done.ids().is_empty());
        assert!(done.matches(100, None));
        assert!(done.matches(100, Some(&EMPTY)));
        assert!(!done.matches(100, Some(&rows(&[(0, 0)]))));
        assert!(r.is_recorded(T));
        assert_eq!(
            r.cycling().count(),
            0,
            "a tile that never changes is not compared"
        );
    }

    #[test]
    fn a_blinker_tile_needs_two_steps() {
        let mut r = Recordings::default();
        assert_eq!(record(&mut r, 10, 2, &[FLAT, UPRIGHT], 2), [false, true]);
        let done = r.get(T).expect("recorded");
        assert_eq!((done.t0(), done.period()), (10, 2));
        assert!(done.matches(12, Some(&rows(FLAT))));
        assert!(done.matches(13, Some(&rows(UPRIGHT))));
        assert!(!done.matches(13, Some(&rows(FLAT))));
        assert!(!done.matches(12, None));
        assert_eq!(r.cycling().collect::<Vec<_>>(), [T]);
    }

    #[test]
    fn owners_seen_in_any_step_count() {
        let mut r = Recordings::default();
        // A blinker on the tile's edge: one cell here every other step.
        assert_eq!(record(&mut r, 10, 2, &[&[(0, 2)], &[]], 2), [false, true]);
        let done = r.get(T).expect("recorded");
        assert_eq!(done.ids(), [5]);
        let cell = (3 * 64, 4 * 64 + 2);
        assert_eq!(done.owner(10, cell), Some(5));
        assert_eq!(done.owner(11, cell), None);
        assert_eq!(done.owner(12, cell), Some(5));
        assert_eq!(done.owner(12, (3 * 64 + 1, 4 * 64 + 2)), None);
    }

    #[test]
    fn a_later_owner_lengthens_the_cycle() {
        let mut r = Recordings::default();
        let period_of = |id: u64| if id == 5 { 2 } else { 3 };
        let mut results = Vec::new();
        for k in 0..6u64 {
            let mut owners = owned_by(5, FLAT);
            if k >= 1 {
                owners.extend(owned_by(6, &[(9, 9)]));
                owners.sort_unstable();
            }
            let mut cells = FLAT.to_vec();
            cells.push((9, 9));
            results.push(r.record(T, 20 + k, Some(&rows(&cells)), owners, &period_of));
        }
        assert_eq!(results, [false, false, false, false, false, true]);
        assert_eq!(r.get(T).expect("recorded").ids(), [5, 6]);
        assert_eq!(r.get(T).expect("recorded").period(), 6);
    }

    #[test]
    fn a_gap_starts_again() {
        let mut r = Recordings::default();
        assert_eq!(record(&mut r, 10, 1, &[FLAT], 2), [false]);
        assert_eq!(record(&mut r, 12, 2, &[FLAT, UPRIGHT], 2), [false, true]);
        assert_eq!(r.get(T).expect("recorded").t0(), 12);
    }

    #[test]
    fn restart_forgets_progress() {
        let mut r = Recordings::default();
        assert_eq!(record(&mut r, 10, 1, &[FLAT], 2), [false]);
        r.restart(T);
        assert_eq!(record(&mut r, 11, 2, &[UPRIGHT, FLAT], 2), [false, true]);
        assert_eq!(r.get(T).expect("recorded").t0(), 11);
    }

    #[test]
    fn drop_reports_a_finished_recording() {
        let mut r = Recordings::default();
        assert!(!r.drop(T), "nothing there");
        record(&mut r, 10, 1, &[FLAT], 2);
        assert!(!r.drop(T), "only in progress");
        assert_eq!(record(&mut r, 11, 2, &[UPRIGHT, FLAT], 2), [false, true]);
        assert!(r.drop(T));
        assert!(!r.is_recorded(T) && r.get(T).is_none());
        assert_eq!(r.cycling().count(), 0);
    }

    #[test]
    fn too_long_a_cycle_is_never_recorded() {
        let mut r = Recordings::default();
        let period_of = |id: u64| if id == 5 { 8 } else { 15 };
        for k in 0..200 {
            let mut owners = owned_by(5, FLAT);
            owners.extend(owned_by(6, &[(9, 9)]));
            owners.sort_unstable();
            let mut cells = FLAT.to_vec();
            cells.push((9, 9));
            assert!(
                !r.record(T, k, Some(&rows(&cells)), owners, &period_of),
                "step {k}"
            );
        }
        assert!(!r.is_recorded(T));
    }

    #[test]
    fn border_is_per_phase_and_right_at_negative_tiles() {
        let t: TileCoord = (-2, -1);
        let mut r = Recordings::default();
        for (k, cells) in [FLAT, UPRIGHT].into_iter().enumerate() {
            r.record(
                t,
                30 + k as u64,
                Some(&rows(cells)),
                owned_by(5, cells),
                &|_| 2,
            );
        }
        let done = r.get(t).expect("recorded");
        for (k, cells) in [FLAT, UPRIGHT, FLAT].into_iter().enumerate() {
            let on_plane: Vec<Cell> = cells
                .iter()
                .map(|&(x, y)| (-128 + i32::from(x), -64 + i32::from(y)))
                .collect();
            let expected = DIRECTIONS.map(|u| on_plane.iter().map(|&c| project(c, u)).max());
            assert_eq!(done.border(30 + k as u64, t), expected, "step {k}");
        }
        r.record(T, 5, None, Vec::new(), &|_| 1);
        assert_eq!(r.get(T).expect("recorded").border(9, T), [None; 8]);
    }
}
