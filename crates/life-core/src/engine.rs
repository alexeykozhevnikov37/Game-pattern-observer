//! Unbounded B3/S23 universe stored as sparse 64×64 bit tiles.
//!
//! A tile holds one `u64` per row, bit `i` being column `i`. Only tiles with
//! live cells are kept, and a step recomputes only the tiles that changed, the
//! neighbours whose shared edge or corner changed with them, and the edited
//! tiles with all eight neighbours.

use rustc_hash::{FxHashMap, FxHashSet};

use crate::{Cell, Rect};

/// Position of a tile: `(x >> 6, y >> 6)`.
pub type TileCoord = (i32, i32);

const SIZE: usize = 64;

type Tile = [u64; SIZE];

const EMPTY: Tile = [0; SIZE];

/// The set of live cells and the number of steps taken.
#[derive(Clone, Default)]
pub struct Universe {
    /// Never holds an empty tile.
    tiles: FxHashMap<TileCoord, Tile>,
    /// Tiles whose content the last step changed, sorted.
    changed: Vec<TileCoord>,
    /// For each tile in `changed`, the cells the last step flipped.
    diffs: Vec<Tile>,
    /// Tiles with a cell that changed in the last step or touches one that
    /// did. Unsorted, with repeats.
    woken: Vec<TileCoord>,
    /// Tiles edited since the last step.
    edited: FxHashSet<TileCoord>,
    generation: u64,
    population: u64,
}

impl Universe {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_cells(cells: impl IntoIterator<Item = Cell>) -> Self {
        let mut universe = Self::new();
        for c in cells {
            universe.set(c, true);
        }
        universe
    }

    pub fn get(&self, c: Cell) -> bool {
        let (t, row, bit) = locate(c);
        self.tiles.get(&t).is_some_and(|tile| tile[row] & bit != 0)
    }

    /// The same as [`get`](Self::get), but remembers the last tile looked up,
    /// which makes runs of lookups close together cheaper.
    pub fn getter(&self) -> impl Fn(Cell) -> bool + '_ {
        let last: std::cell::Cell<Option<(TileCoord, Option<&Tile>)>> = std::cell::Cell::new(None);
        move |c| {
            let (t, row, bit) = locate(c);
            let tile = match last.get() {
                Some((lt, tile)) if lt == t => tile,
                _ => {
                    let tile = self.tiles.get(&t);
                    last.set(Some((t, tile)));
                    tile
                }
            };
            tile.is_some_and(|tile| tile[row] & bit != 0)
        }
    }

    /// Number of live cells in `r`.
    pub fn count_in(&self, r: Rect) -> u64 {
        let mut n = 0;
        for ty in (r.y0 >> 6)..=(r.y1 >> 6) {
            for tx in (r.x0 >> 6)..=(r.x1 >> 6) {
                let Some(tile) = self.tiles.get(&(tx, ty)) else {
                    continue;
                };
                let (ox, oy) = origin((tx, ty));
                let (xa, xb) = (r.x0.max(ox) - ox, r.x1.min(ox + 63) - ox);
                let mask = (u64::MAX >> (63 - xb)) & (u64::MAX << xa);
                let (ya, yb) = (
                    (r.y0.max(oy) - oy) as usize,
                    (r.y1.min(oy + 63) - oy) as usize,
                );
                n += tile[ya..=yb]
                    .iter()
                    .map(|row| u64::from((row & mask).count_ones()))
                    .sum::<u64>();
            }
        }
        n
    }

    pub fn set(&mut self, c: Cell, alive: bool) {
        if self.get(c) == alive {
            return;
        }
        let (t, row, bit) = locate(c);
        let tile = self.tiles.entry(t).or_insert(EMPTY);
        tile[row] ^= bit;
        if alive {
            self.population += 1;
        } else {
            self.population -= 1;
            if *tile == EMPTY {
                self.tiles.remove(&t);
            }
        }
        self.edited.insert(t);
    }

    pub fn remove(&mut self, cells: &[Cell]) {
        for &c in cells {
            self.set(c, false);
        }
    }

    /// Advances the universe by one generation.
    pub fn step(&mut self) {
        // Both buffers of the last step are used again. The next content of each
        // changed tile is put in `diffs` and turned into the difference there.
        let (mut changed, mut diffs) = (
            std::mem::take(&mut self.changed),
            std::mem::take(&mut self.diffs),
        );
        changed.clear();
        diffs.clear();
        for t in self.active_tiles() {
            if let Some(next) = self.next_tile(t) {
                changed.push(t);
                diffs.push(next);
            }
        }

        self.woken.clear();
        self.edited.clear();
        for (&t, rows) in changed.iter().zip(&mut diffs) {
            let next = *rows;
            let old = if next == EMPTY {
                self.tiles.remove(&t)
            } else {
                self.tiles.insert(t, next)
            };
            self.population += count(&next);
            let old = old.unwrap_or(EMPTY);
            self.population -= count(&old);
            for (d, o) in rows.iter_mut().zip(&old) {
                *d ^= o;
            }
            wake(t, &old, &next, &mut self.woken);
        }
        (self.changed, self.diffs) = (changed, diffs);
        self.generation += 1;
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Number of live cells.
    pub fn population(&self) -> u64 {
        self.population
    }

    /// All live cells, sorted ascending as `(x, y)` tuples.
    pub fn cells(&self) -> Vec<Cell> {
        let mut out = Vec::with_capacity(self.population as usize);
        for (&t, tile) in &self.tiles {
            push_cells(t, tile, &mut out);
        }
        out.sort_unstable();
        out
    }

    /// The smallest rectangle holding every live cell.
    pub fn bounds(&self) -> Option<Rect> {
        self.tiles
            .iter()
            .map(|(&t, tile)| tile_bounds(t, tile))
            .reduce(|a, b| Rect {
                x0: a.x0.min(b.x0),
                y0: a.y0.min(b.y0),
                x1: a.x1.max(b.x1),
                y1: a.y1.max(b.y1),
            })
    }

    /// Tiles whose content differs from before the last [`step`](Self::step),
    /// including tiles that became empty. Sorted ascending.
    pub fn changed_tiles(&self) -> &[TileCoord] {
        &self.changed
    }

    /// Which cells the last [`step`](Self::step) flipped: entry `i` belongs to
    /// `changed_tiles()[i]`, and bit `x` of row `y` is set when that cell
    /// differs from before the step. Edits by [`set`](Self::set) or
    /// [`remove`](Self::remove) do not show here.
    pub fn changed_rows(&self) -> &[[u64; SIZE]] {
        &self.diffs
    }

    /// The rows of tile `t`, bit `i` being column `i`; `None` if it has no live
    /// cells.
    pub fn tile(&self, t: TileCoord) -> Option<&[u64; SIZE]> {
        self.tiles.get(&t)
    }

    /// Appends the live cells of tile `t` to `out`, row by row.
    pub fn tile_cells(&self, t: TileCoord, out: &mut Vec<Cell>) {
        if let Some(tile) = self.tiles.get(&t) {
            push_cells(t, tile, out);
        }
    }

    /// Tiles holding live cells that overlap `r`, in no particular order.
    pub fn tiles_in(&self, r: Rect) -> impl Iterator<Item = TileCoord> + '_ {
        let columns = (r.x0 >> 6)..=(r.x1 >> 6);
        let rows = (r.y0 >> 6)..=(r.y1 >> 6);
        // Goes through the live tiles rather than the rectangle, which can be
        // far bigger than the pattern when zoomed out.
        self.tiles
            .keys()
            .copied()
            .filter(move |(x, y)| columns.contains(x) && rows.contains(y))
    }

    /// Every tile holding live cells, in no particular order.
    pub fn tile_coords(&self) -> impl Iterator<Item = TileCoord> + '_ {
        self.tiles.keys().copied()
    }

    /// Max of x*u.0 + y*u.1 over live cells for which skip(cell) is false.
    pub fn max_projection(&self, u: (i32, i32), skip: &dyn Fn(Cell) -> bool) -> Option<i32> {
        // The best any cell of a tile could reach: its most favourable corner.
        let reach = |u: i32| if u > 0 { u * (SIZE as i32 - 1) } else { 0 };
        let mut order: Vec<(i32, TileCoord)> = self
            .tiles
            .keys()
            .map(|&t| {
                let (x, y) = origin(t);
                let bound = x * u.0 + y * u.1 + reach(u.0) + reach(u.1);
                (bound, t)
            })
            .collect();
        order.sort_unstable_by(|a, b| b.cmp(a));

        let mut best = None;
        let mut cells = Vec::new();
        for (bound, t) in order {
            if best.is_some_and(|b| bound <= b) {
                break;
            }
            cells.clear();
            self.tile_cells(t, &mut cells);
            for &(x, y) in &cells {
                let p = x * u.0 + y * u.1;
                if best.is_none_or(|b| p > b) && !skip((x, y)) {
                    best = Some(p);
                }
            }
        }
        best
    }

    /// The tiles the next step recomputes, sorted. Every other tile stays as
    /// it is.
    fn active_tiles(&self) -> Vec<TileCoord> {
        // A tile's next content depends on its own cells and the ring of cells
        // around it. If none of those changed in the last step or has been
        // edited since, the tile stays as it is. Edits are few, so they wake
        // all neighbours without a look at where in the tile they are.
        let edited = self.edited.iter().flat_map(|&t| neighbourhood(t));
        let mut active: Vec<TileCoord> = self.woken.iter().copied().chain(edited).collect();
        active.sort_unstable();
        active.dedup();
        active
    }

    /// The next content of tile `t`, or `None` if it stays as it is.
    fn next_tile(&self, t: TileCoord) -> Option<Tile> {
        let around = neighbourhood(t).map(|n| self.tiles.get(&n));
        let current = around[4].unwrap_or(&EMPTY);
        if around.iter().all(Option::is_none) {
            return None;
        }
        let [nw, n, ne, w, c, e, sw, s, se] = around.map(|tile| tile.unwrap_or(&EMPTY));

        // Rows -1..=64 of this tile, each with the same row of the tiles to
        // the west and east.
        let mut rows = [(0u64, 0u64, 0u64); SIZE + 2];
        rows[0] = (nw[SIZE - 1], n[SIZE - 1], ne[SIZE - 1]);
        for y in 0..SIZE {
            rows[y + 1] = (w[y], c[y], e[y]);
        }
        rows[SIZE + 1] = (sw[0], s[0], se[0]);

        let mut next = EMPTY;
        for (y, out) in next.iter_mut().enumerate() {
            *out = next_row(rows[y], rows[y + 1], rows[y + 2]);
        }
        (next != *current).then_some(next)
    }
}

/// Applies B3/S23 to the 64 cells of the middle row at once. Each argument is a
/// row as its (west, centre, east) words.
pub(crate) fn next_row(
    above: (u64, u64, u64),
    mid: (u64, u64, u64),
    below: (u64, u64, u64),
) -> u64 {
    // Bit i of `west` is the cell left of column i, of `east` the one right.
    let west = |(w, c, _): (u64, u64, u64)| (c << 1) | (w >> 63);
    let east = |(_, c, e): (u64, u64, u64)| (c >> 1) | (e << 63);
    // Adders: (sum, carry) of the neighbours in each row.
    let full = |a: u64, b: u64, c: u64| (a ^ b ^ c, (a & b) | (c & (a ^ b)));

    let (s_above, k_above) = full(west(above), above.1, east(above));
    let (s_below, k_below) = full(west(below), below.1, east(below));
    let (l, r) = (west(mid), east(mid));
    let (s_mid, k_mid) = (l ^ r, l & r);
    let (ones, k_ones) = full(s_above, s_below, s_mid);

    // The neighbour count is 2 or 3 exactly when one of the four carries of
    // weight two is set.
    let odd = (k_above ^ k_below) ^ (k_mid ^ k_ones);
    let pair = (k_above & k_below) | (k_mid & k_ones);
    let two_or_three = odd & !pair;

    two_or_three & (ones | mid.1)
}

/// Appends to `out` the tile `t`, which went from `old` to `next`, and those
/// of its neighbours that touch a cell that changed.
fn wake(t: TileCoord, old: &Tile, next: &Tile, out: &mut Vec<TileCoord>) {
    const WEST: u64 = 1;
    const EAST: u64 = 1 << 63;
    let diff = |y: usize| old[y] ^ next[y];
    let (top, bottom) = (diff(0), diff(SIZE - 1));
    let sides = (0..SIZE).fold(0, |all, y| all | diff(y));
    // In the order of `neighbourhood`.
    let touched = [
        top & WEST != 0,
        top != 0,
        top & EAST != 0,
        sides & WEST != 0,
        true,
        sides & EAST != 0,
        bottom & WEST != 0,
        bottom != 0,
        bottom & EAST != 0,
    ];
    let near = neighbourhood(t).into_iter().zip(touched);
    out.extend(near.filter_map(|(n, touched)| touched.then_some(n)));
}

/// The 3×3 block of tiles around `t`, row by row, `t` itself in the middle.
fn neighbourhood((x, y): TileCoord) -> [TileCoord; 9] {
    std::array::from_fn(|i| (x + i as i32 % 3 - 1, y + i as i32 / 3 - 1))
}

/// The tile, row and column bit of a cell.
fn locate((x, y): Cell) -> (TileCoord, usize, u64) {
    ((x >> 6, y >> 6), (y & 63) as usize, 1 << (x & 63))
}

/// The cell in the top-left corner of a tile.
fn origin((x, y): TileCoord) -> Cell {
    (x << 6, y << 6)
}

fn count(tile: &Tile) -> u64 {
    tile.iter().map(|row| u64::from(row.count_ones())).sum()
}

fn push_cells(t: TileCoord, tile: &Tile, out: &mut Vec<Cell>) {
    let (x0, y0) = origin(t);
    for (y, &row) in (y0..).zip(tile) {
        let mut bits = row;
        while bits != 0 {
            out.push((x0 + bits.trailing_zeros() as i32, y));
            bits &= bits - 1;
        }
    }
}

/// Bounding box of a non-empty tile.
fn tile_bounds(t: TileCoord, tile: &Tile) -> Rect {
    let (x0, y0) = origin(t);
    let columns = tile.iter().fold(0, |all, row| all | row);
    let first = tile.iter().position(|&row| row != 0).unwrap_or(0);
    let last = tile.iter().rposition(|&row| row != 0).unwrap_or(0);
    Rect {
        x0: x0 + columns.trailing_zeros() as i32,
        y0: y0 + first as i32,
        x1: x0 + 63 - columns.leading_zeros() as i32,
        y1: y0 + last as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::collection::vec;
    use proptest::prelude::*;
    use std::collections::{BTreeMap, BTreeSet};

    /// Reference implementation: count neighbours one by one.
    fn naive_step(live: &BTreeSet<Cell>) -> BTreeSet<Cell> {
        let mut counts: BTreeMap<Cell, u8> = BTreeMap::new();
        for &(x, y) in live {
            for dx in -1..=1 {
                for dy in -1..=1 {
                    if (dx, dy) != (0, 0) {
                        *counts.entry((x + dx, y + dy)).or_default() += 1;
                    }
                }
            }
        }
        counts
            .into_iter()
            .filter(|&(c, n)| n == 3 || (n == 2 && live.contains(&c)))
            .map(|(c, _)| c)
            .collect()
    }

    /// Steps both implementations side by side and compares after every step.
    fn assert_matches_naive(u: &mut Universe, steps: usize) {
        let mut reference: BTreeSet<Cell> = u.cells().into_iter().collect();
        for step in 1..=steps {
            u.step();
            reference = naive_step(&reference);
            let expected: Vec<Cell> = reference.iter().copied().collect();
            assert_eq!(u.cells(), expected, "cells differ after step {step}");
            assert_eq!(u.population(), expected.len() as u64);
        }
    }

    fn glider(x: i32, y: i32) -> Vec<Cell> {
        [(1, 0), (2, 1), (0, 2), (1, 2), (2, 2)]
            .map(|(dx, dy)| (x + dx, y + dy))
            .to_vec()
    }

    fn block(x: i32, y: i32) -> [Cell; 4] {
        [(x, y), (x + 1, y), (x, y + 1), (x + 1, y + 1)]
    }

    fn sorted(mut cells: Vec<Cell>) -> Vec<Cell> {
        cells.sort_unstable();
        cells
    }

    #[test]
    fn tile_gives_the_rows() {
        let u = Universe::from_cells([(-1, -1), (64, 2)]);
        let mut rows = [0u64; 64];
        rows[63] = 1 << 63;
        assert_eq!(u.tile((-1, -1)), Some(&rows));
        let mut rows = [0u64; 64];
        rows[2] = 1;
        assert_eq!(u.tile((1, 0)), Some(&rows));
        assert_eq!(u.tile((5, 5)), None);
    }

    #[test]
    fn blinker_oscillates() {
        let mut u = Universe::from_cells([(0, 0), (1, 0), (2, 0)]);
        u.step();
        assert_eq!(u.cells(), vec![(1, -1), (1, 0), (1, 1)]);
        assert_eq!(u.population(), 3);
        assert_eq!(u.generation(), 1);
    }

    #[test]
    fn glider_crosses_tile_edges() {
        let mut u = Universe::from_cells(glider(60, 60));
        for _ in 0..40 {
            u.step();
        }
        assert_eq!(u.cells(), sorted(glider(70, 70)));
    }

    #[test]
    fn negative_coordinates() {
        let mut u = Universe::from_cells(glider(-70, -70));
        assert_matches_naive(&mut u, 40);
        assert_eq!(u.cells(), sorted(glider(-60, -60)));
    }

    #[test]
    fn changed_tiles_empty_for_block() {
        let mut u = Universe::from_cells(block(0, 0));
        u.step();
        assert!(u.changed_tiles().is_empty());
    }

    #[test]
    fn changed_tiles_lists_blinker_tile() {
        let mut u = Universe::from_cells([(10, 10), (11, 10), (12, 10)]);
        u.step();
        assert_eq!(u.changed_tiles(), [(0, 0)]);
        u.step();
        assert_eq!(u.changed_tiles(), [(0, 0)]);
    }

    #[test]
    fn changed_rows_mark_exactly_the_cells_that_flipped() {
        let mut u = Universe::from_cells([(1, 0), (1, 1), (1, 2)]); // blinker
        u.step();
        assert_eq!(u.changed_tiles(), [(0, 0)]);
        let rows = &u.changed_rows()[0];
        assert_eq!(rows[0], 0b010);
        assert_eq!(rows[1], 0b101);
        assert_eq!(rows[2], 0b010);
        assert!(rows[3..].iter().all(|&r| r == 0));
    }

    #[test]
    fn changed_rows_are_empty_for_a_block_and_parallel_to_changed_tiles() {
        let mut u = Universe::from_cells(block(0, 0));
        u.step();
        assert!(u.changed_rows().is_empty());
        let mut g = Universe::from_cells(glider(0, 0));
        for _ in 0..300 {
            g.step();
            assert_eq!(g.changed_rows().len(), g.changed_tiles().len());
        }
    }

    #[test]
    fn changed_rows_are_the_difference_of_each_changed_tile() {
        // An R-pentomino on a tile corner, so several tiles change and some empty.
        let mut u = Universe::from_cells([(64, 63), (65, 63), (63, 64), (64, 64), (64, 65)]);
        for _ in 0..200 {
            let before = u.clone();
            u.step();
            for (t, rows) in u.changed_tiles().iter().zip(u.changed_rows()) {
                let (old, new) = (
                    before.tile(*t).copied().unwrap_or(EMPTY),
                    u.tile(*t).copied().unwrap_or(EMPTY),
                );
                assert!((0..64).all(|y| rows[y] == old[y] ^ new[y]), "tile {t:?}");
            }
        }
    }

    #[test]
    fn a_step_without_changes_leaves_nothing_of_the_step_before() {
        let mut u = Universe::from_cells([(0, 0), (1, 0)]);
        u.step();
        assert_eq!(u.changed_tiles(), [(0, 0)]);
        u.step();
        assert!(u.changed_tiles().is_empty());
        assert!(u.changed_rows().is_empty());
    }

    #[test]
    fn remove_and_population() {
        let mut u = Universe::from_cells(block(0, 0));
        u.remove(&[(0, 0), (1, 1), (9, 9)]);
        assert_eq!(u.population(), 2);
        assert!(!u.get((0, 0)));
        assert!(!u.get((1, 1)));
        assert!(u.get((1, 0)));
    }

    #[test]
    fn set_counts_each_cell_once() {
        let mut u = Universe::new();
        u.set((-1, -1), true);
        u.set((-1, -1), true);
        assert_eq!(u.population(), 1);
        u.set((-1, -1), false);
        u.set((-1, -1), false);
        assert_eq!(u.population(), 0);
    }

    #[test]
    fn edits_wake_settled_tiles() {
        // Blocks straddling a tile corner, left long enough to be skipped.
        let mut u = Universe::from_cells(block(63, 63));
        u.step();
        u.step();
        u.set((65, 63), true);
        assert_matches_naive(&mut u, 10);

        let mut u = Universe::from_cells(block(63, 63));
        u.step();
        u.step();
        u.remove(&[(63, 63)]);
        assert_matches_naive(&mut u, 10);
    }

    #[test]
    fn tile_cells_appends_one_tile() {
        let u = Universe::from_cells([(-1, 0), (0, 0), (63, 1), (64, 0)]);
        let mut out = vec![(100, 100)];
        u.tile_cells((0, 0), &mut out);
        assert_eq!(out, vec![(100, 100), (0, 0), (63, 1)]);
        u.tile_cells((5, 5), &mut out);
        assert_eq!(out.len(), 3);
    }

    #[test]
    fn tiles_in_lists_overlapping_tiles() {
        let u = Universe::from_cells([(-1, 0), (0, 0), (64, 0), (0, 64), (640, 640)]);
        let tiles = |x0, y0, x1, y1| {
            let mut t: Vec<TileCoord> = u.tiles_in(Rect { x0, y0, x1, y1 }).collect();
            t.sort_unstable();
            t
        };
        assert_eq!(tiles(-1, 0, 0, 0), [(-1, 0), (0, 0)]);
        assert_eq!(tiles(63, 63, 64, 64), [(0, 0), (0, 1), (1, 0)]);
        assert_eq!(tiles(200, 200, 300, 300), []);
        assert_eq!(tiles(i32::MIN, i32::MIN, i32::MAX, i32::MAX).len(), 5);
    }

    #[test]
    fn tile_coords_lists_the_tiles_with_live_cells() {
        let u = Universe::from_cells([(0, 0), (1, 1), (-1, 70), (200, 3)]);
        assert_eq!(sorted(u.tile_coords().collect()), [(-1, 1), (0, 0), (3, 0)]);
        assert_eq!(Universe::new().tile_coords().count(), 0);
    }

    #[test]
    fn bounds_covers_all_tiles() {
        assert_eq!(Universe::new().bounds(), None);
        let u = Universe::from_cells([(-65, 3), (130, -7), (0, 200)]);
        let expected = Rect {
            x0: -65,
            y0: -7,
            x1: 130,
            y1: 200,
        };
        assert_eq!(u.bounds(), Some(expected));
    }

    #[test]
    fn emptied_tiles_are_dropped() {
        // A glider leaves tile after tile behind; only the ones it is on stay.
        let mut u = Universe::from_cells(glider(0, 0));
        for _ in 0..1000 {
            u.step();
        }
        assert_eq!(u.cells(), sorted(glider(250, 250)));
        assert!(u.tiles.len() <= 4);
        u.remove(&u.cells());
        assert!(u.tiles.is_empty());
        assert_eq!(u.bounds(), None);
    }

    #[test]
    fn max_projection_skips() {
        let u = Universe::from_cells([(0, 0), (10, 0)]);
        assert_eq!(u.max_projection((1, 0), &|_| false), Some(10));
        assert_eq!(u.max_projection((1, 0), &|c| c == (10, 0)), Some(0));
        assert_eq!(Universe::new().max_projection((1, 0), &|_| false), None);
        assert_eq!(u.max_projection((1, 0), &|_| true), None);
    }

    #[test]
    fn count_in_matches_naive_count() {
        let cells: Vec<Cell> = (0..400)
            .map(|i: i32| ((i * 37) % 150 - 75, (i * 91) % 140 - 70))
            .collect();
        let u = Universe::from_cells(cells.iter().copied());
        let live = u.cells();
        for r in [
            Rect {
                x0: -75,
                y0: -70,
                x1: 75,
                y1: 70,
            },
            Rect {
                x0: -1,
                y0: -1,
                x1: 0,
                y1: 0,
            },
            Rect {
                x0: -65,
                y0: 3,
                x1: 64,
                y1: 63,
            },
            Rect {
                x0: 63,
                y0: -64,
                x1: 64,
                y1: 127,
            },
            Rect {
                x0: 10,
                y0: 10,
                x1: 10,
                y1: 10,
            },
        ] {
            let naive = live.iter().filter(|&&c| r.contains(c)).count() as u64;
            assert_eq!(u.count_in(r), naive, "{r:?}");
        }
    }

    #[test]
    fn getter_matches_get() {
        let u = Universe::from_cells(glider(62, -2).into_iter().chain(block(-1, 63)));
        let get = u.getter();
        for x in -5..70 {
            for y in -5..70 {
                assert_eq!(get((x, y)), u.get((x, y)), "{x} {y}");
            }
        }
    }

    /// A vertical blinker centred on `c` after one step: it has become
    /// horizontal, so the two cells above and below `c` died and the two
    /// beside it were born.
    fn turned_blinker((x, y): Cell) -> Universe {
        let mut u = Universe::from_cells([(x, y - 1), (x, y), (x, y + 1)]);
        u.step();
        u
    }

    #[test]
    fn a_change_inside_a_tile_wakes_only_that_tile() {
        assert_eq!(turned_blinker((30, 30)).active_tiles(), [(0, 0)]);
        // One cell short of every edge.
        assert_eq!(turned_blinker((2, 2)).active_tiles(), [(0, 0)]);
        assert_eq!(turned_blinker((61, 61)).active_tiles(), [(0, 0)]);
    }

    #[test]
    fn a_change_on_an_edge_wakes_the_tile_it_faces() {
        assert_eq!(turned_blinker((1, 30)).active_tiles(), [(-1, 0), (0, 0)]);
        assert_eq!(turned_blinker((62, 30)).active_tiles(), [(0, 0), (1, 0)]);
        assert_eq!(turned_blinker((30, 1)).active_tiles(), [(0, -1), (0, 0)]);
        assert_eq!(turned_blinker((30, 62)).active_tiles(), [(0, 0), (0, 1)]);
    }

    #[test]
    fn a_change_in_a_corner_wakes_the_three_tiles_it_faces() {
        // Three corners of a square: the fourth is born, in a tile's corner.
        for (corner, (dx, dy)) in [
            ((0, 0), (1, 1)),
            ((63, 0), (-1, 1)),
            ((0, 63), (1, -1)),
            ((63, 63), (-1, -1)),
        ] {
            let (x, y) = corner;
            let mut u = Universe::from_cells([(x + dx, y), (x, y + dy), (x + dx, y + dy)]);
            u.step();
            assert!(u.get(corner));
            let mut expected = vec![(0, 0), (-dx, 0), (0, -dy), (-dx, -dy)];
            expected.sort_unstable();
            assert_eq!(u.active_tiles(), expected, "corner {corner:?}");
        }
    }

    /// Gliders on all four courses, started at every offset that puts them
    /// on another side of a tile corner, cross it as in the reference.
    #[test]
    fn gliders_cross_tile_corners_on_every_course() {
        for (sx, sy) in [(1, 1), (-1, 1), (1, -1), (-1, -1)] {
            for lane in -4..=4 {
                let cells = glider(-8 + lane, -8).into_iter();
                let mut u = Universe::from_cells(cells.map(|(x, y)| (x * sx, y * sy)));
                assert_matches_naive(&mut u, 64);
            }
        }
    }

    proptest! {
        #[test]
        fn matches_naive_with_edits_between_steps(
            cells in vec((-70i32..70, -70i32..70), 0..300),
            edits in vec(((-3i32..=3, -3i32..=3), any::<bool>(), 0usize..6), 1..20),
        ) {
            // Edits sit around the corner four tiles share.
            let mut u = Universe::from_cells(cells);
            for (c, alive, steps) in edits {
                u.set(c, alive);
                assert_matches_naive(&mut u, steps);
            }
        }

        #[test]
        fn matches_naive(
            cells in vec((-80i32..80, -80i32..80), 0..400),
            steps in 1usize..40,
        ) {
            assert_matches_naive(&mut Universe::from_cells(cells), steps);
        }

        #[test]
        fn max_projection_matches_naive(
            cells in vec((-200i32..200, -200i32..200), 0..60),
            u in (-1i32..=1, -1i32..=1),
            cut in -200i32..200,
        ) {
            let skip = |c: Cell| c.0 > cut;
            let expected = cells
                .iter()
                .filter(|&&c| !skip(c))
                .map(|&(x, y)| x * u.0 + y * u.1)
                .max();
            let universe = Universe::from_cells(cells.iter().copied());
            prop_assert_eq!(universe.max_projection(u, &skip), expected);
        }
    }
}
