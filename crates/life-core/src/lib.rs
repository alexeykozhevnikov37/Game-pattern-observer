//! Shared core of the Game of Life observer (rule B3/S23, unbounded plane).

pub mod catalogue;
pub mod classifier;
pub mod engine;
pub mod fast;
pub mod grouping;
pub mod index;
pub mod observe;
pub mod pattern;
pub mod rle;
pub mod rng;
pub mod safety;
pub mod shape;
pub mod sim;
mod sleep;
pub mod soup;
pub mod stats;

pub use engine::{TileCoord, Universe};

/// A cell position `(x, y)`; y grows downward (RLE and screen convention).
pub type Cell = (i32, i32);

/// A rectangle of cells with inclusive corners.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Rect {
    pub fn width(&self) -> i32 {
        self.x1 - self.x0 + 1
    }

    pub fn height(&self) -> i32 {
        self.y1 - self.y0 + 1
    }

    pub fn contains(&self, c: Cell) -> bool {
        (self.x0..=self.x1).contains(&c.0) && (self.y0..=self.y1).contains(&c.1)
    }

    /// The rectangle grown by `by` cells on every side.
    pub fn expand(&self, by: i32) -> Rect {
        Rect {
            x0: self.x0 - by,
            y0: self.y0 - by,
            x1: self.x1 + by,
            y1: self.y1 + by,
        }
    }

    /// True if the two rectangles share at least one cell.
    pub fn intersects(&self, o: &Rect) -> bool {
        self.x0 <= o.x1 && o.x0 <= self.x1 && self.y0 <= o.y1 && o.y0 <= self.y1
    }
}

/// A soup that has not settled after this many steps is stopped.
pub const STEP_LIMIT: u64 = 50_000;

/// Longest oscillator or ship period that is recognised.
pub const PERIOD_LIMIT: u32 = 60;

#[cfg(test)]
mod tests {
    use super::*;

    const R: Rect = Rect {
        x0: -2,
        y0: 3,
        x1: 4,
        y1: 5,
    };

    #[test]
    fn rect_size_counts_both_edges() {
        assert_eq!((R.width(), R.height()), (7, 3));
    }

    #[test]
    fn rect_contains_is_inclusive() {
        assert!(R.contains((-2, 3)));
        assert!(R.contains((4, 5)));
        assert!(!R.contains((5, 5)));
        assert!(!R.contains((-2, 2)));
    }

    #[test]
    fn rect_expand_grows_every_side() {
        let e = Rect {
            x0: -4,
            y0: 1,
            x1: 6,
            y1: 7,
        };
        assert_eq!(R.expand(2), e);
    }

    #[test]
    fn rect_intersects_on_a_shared_cell_only() {
        let corner = Rect {
            x0: 4,
            y0: 5,
            x1: 9,
            y1: 9,
        };
        let beside = Rect {
            x0: 5,
            y0: 3,
            x1: 9,
            y1: 5,
        };
        let below = Rect {
            x0: -2,
            y0: 6,
            x1: 4,
            y1: 9,
        };
        assert!(R.intersects(&corner) && corner.intersects(&R));
        assert!(!R.intersects(&beside) && !beside.intersects(&R));
        assert!(!R.intersects(&below) && !below.intersects(&R));
    }
}
