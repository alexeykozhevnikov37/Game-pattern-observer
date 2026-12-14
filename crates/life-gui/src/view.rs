//! Which part of the plane the canvas shows.

use life_core::{Cell, Rect};

/// A window on the plane: the cell coordinates at the canvas centre and the zoom.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    /// In cell coordinates.
    pub centre: (f64, f64),
    pub px_per_cell: f64,
}

impl View {
    /// The whole of `bounds` with a 10 % margin, as far as the zoom limits allow.
    pub fn fit(bounds: Option<Rect>, size_px: (f32, f32)) -> View {
        let Some(r) = bounds else {
            return View {
                centre: (0.0, 0.0),
                px_per_cell: 20.0,
            };
        };
        let (width, height) = (extent(r.x0, r.x1), extent(r.y0, r.y1));
        let px_per_cell = (f64::from(size_px.0) / width).min(f64::from(size_px.1) / height) / 1.1;
        let (min, max) = View::limits(size_px, bounds);
        View {
            centre: (
                f64::from(r.x0) + width / 2.0,
                f64::from(r.y0) + height / 2.0,
            ),
            px_per_cell: px_per_cell.clamp(min, max),
        }
    }

    /// The cell under the canvas position `pos_px`.
    pub fn cell_at(&self, size_px: (f32, f32), pos_px: (f32, f32)) -> Cell {
        let (x, y) = self.plane_at(size_px, pos_px);
        (x.floor() as i32, y.floor() as i32)
    }

    /// The canvas position of the top-left corner of cell `c`.
    pub fn cell_origin_px(&self, size_px: (f32, f32), c: Cell) -> (f32, f32) {
        let axis = |size: f32, centre: f64, c: i32| {
            (f64::from(size) / 2.0 + (f64::from(c) - centre) * self.px_per_cell) as f32
        };
        (
            axis(size_px.0, self.centre.0, c.0),
            axis(size_px.1, self.centre.1, c.1),
        )
    }

    /// Drags the picture by `delta_px`.
    pub fn pan_px(&mut self, delta_px: (f32, f32)) {
        self.centre.0 -= f64::from(delta_px.0) / self.px_per_cell;
        self.centre.1 -= f64::from(delta_px.1) / self.px_per_cell;
    }

    /// Zooms by ×1.25 per notch (positive is in), keeping the point under
    /// `anchor_px` where it is.
    pub fn zoom_at(
        &mut self,
        notches: f32,
        anchor_px: (f32, f32),
        size_px: (f32, f32),
        bounds: Option<Rect>,
    ) {
        let anchor = self.plane_at(size_px, anchor_px);
        let (min, max) = View::limits(size_px, bounds);
        // The limits move with the pattern and the canvas; a view they have
        // left behind must not jump back against the wheel.
        let (min, max) = (min.min(self.px_per_cell), max.max(self.px_per_cell));
        self.px_per_cell = (self.px_per_cell * 1.25f64.powf(f64::from(notches))).clamp(min, max);
        let moved = self.plane_at(size_px, anchor_px);
        self.centre.0 += anchor.0 - moved.0;
        self.centre.1 += anchor.1 - moved.1;
    }

    /// `(min, max)` pixels per cell: at most ten cells across the canvas's
    /// shorter side, at least the whole pattern on one pixel.
    pub fn limits(size_px: (f32, f32), bounds: Option<Rect>) -> (f64, f64) {
        let longest = bounds.map_or(1.0, |r| extent(r.x0, r.x1).max(extent(r.y0, r.y1)).max(1.0));
        let min = 1.0 / longest;
        let max = f64::from(size_px.0.min(size_px.1)) / 10.0;
        (min, max.max(min))
    }

    pub fn grid_visible(&self) -> bool {
        self.px_per_cell >= 6.0
    }

    /// The point of the plane, in cell coordinates, at `pos_px`.
    fn plane_at(&self, size_px: (f32, f32), pos_px: (f32, f32)) -> (f64, f64) {
        let axis = |size: f32, centre: f64, pos: f32| {
            centre + (f64::from(pos) - f64::from(size) / 2.0) / self.px_per_cell
        };
        (
            axis(size_px.0, self.centre.0, pos_px.0),
            axis(size_px.1, self.centre.1, pos_px.1),
        )
    }
}

/// Number of cells from `lo` to `hi`, both included.
fn extent(lo: i32, hi: i32) -> f64 {
    f64::from(hi) - f64::from(lo) + 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANVAS: (f32, f32) = (800.0, 600.0);
    const SMALL: (f32, f32) = (100.0, 100.0);

    fn view() -> View {
        View {
            centre: (0.5, 0.5),
            px_per_cell: 10.0,
        }
    }

    #[test]
    fn cell_at_centre() {
        assert_eq!(view().cell_at(SMALL, (50.0, 50.0)), (0, 0));
    }

    #[test]
    fn cell_at_negative_side() {
        assert_eq!(view().cell_at(SMALL, (44.0, 50.0)), (-1, 0));
    }

    #[test]
    fn cell_origin_is_inverse_of_cell_at() {
        assert_eq!(view().cell_origin_px(SMALL, (0, 0)), (45.0, 45.0));
        assert_eq!(view().cell_origin_px(SMALL, (-1, 2)), (35.0, 65.0));
    }

    #[test]
    fn zoom_keeps_anchor_cell() {
        let anchor = (613.0, 127.0);
        for notches in [3.0, -3.0] {
            let mut v = view();
            let before = v.cell_at(CANVAS, anchor);
            v.zoom_at(notches, anchor, CANVAS, None);
            assert_eq!(v.cell_at(CANVAS, anchor), before, "{notches}");
        }
    }

    #[test]
    fn zoom_is_one_quarter_per_notch() {
        let mut v = view();
        v.zoom_at(2.0, (50.0, 50.0), CANVAS, None);
        assert!((v.px_per_cell - 15.625).abs() < 1e-9);
    }

    #[test]
    fn zoom_in_limit_ten_cells() {
        let mut v = view();
        for _ in 0..100 {
            v.zoom_at(1.0, (400.0, 300.0), CANVAS, None);
        }
        assert_eq!(v.px_per_cell, 60.0);
    }

    #[test]
    fn zoom_out_limit_whole_sim_one_pixel() {
        let bounds = Some(Rect {
            x0: -1000,
            y0: -500,
            x1: 999,
            y1: 499,
        });
        let mut v = view();
        for _ in 0..100 {
            v.zoom_at(-1.0, (400.0, 300.0), CANVAS, bounds);
        }
        assert_eq!(v.px_per_cell, 1.0 / 2000.0);
    }

    #[test]
    fn zoom_never_jumps_against_the_wheel() {
        // The pattern shrank after the view was zoomed far out.
        let mut v = View {
            centre: (0.0, 0.0),
            px_per_cell: 0.01,
        };
        v.zoom_at(-1.0, (400.0, 300.0), CANVAS, None);
        assert_eq!(v.px_per_cell, 0.01);
        v.zoom_at(1.0, (400.0, 300.0), CANVAS, None);
        assert_eq!(v.px_per_cell, 0.0125);
    }

    #[test]
    fn limits_of_a_tiny_canvas_are_ordered() {
        let (min, max) = View::limits((0.0, 0.0), None);
        assert!(min <= max);
    }

    #[test]
    fn pan_moves_by_cells() {
        let mut v = view();
        v.pan_px((20.0, 0.0));
        assert_eq!(v.centre, (-1.5, 0.5));
    }

    #[test]
    fn fit_contains_bounds() {
        let bounds = Rect {
            x0: -30,
            y0: 10,
            x1: 169,
            y1: 59,
        };
        let v = View::fit(Some(bounds), CANVAS);
        let (left, top) = v.cell_origin_px(CANVAS, (bounds.x0, bounds.y0));
        let (right, bottom) = v.cell_origin_px(CANVAS, (bounds.x1 + 1, bounds.y1 + 1));
        assert!(left >= 0.0 && top >= 0.0, "{left} {top}");
        assert!(right <= 800.0 && bottom <= 600.0, "{right} {bottom}");
        // The wider side fills the canvas but for the margin, and is centred.
        assert!((right - left - 800.0 / 1.1).abs() < 0.01);
        assert!((left - (800.0 - right)).abs() < 0.01);
        assert!((top - (600.0 - bottom)).abs() < 0.01);
    }

    #[test]
    fn fit_small_pattern_stops_at_zoom_in_limit() {
        let block = Rect {
            x0: 0,
            y0: 0,
            x1: 1,
            y1: 1,
        };
        assert_eq!(View::fit(Some(block), CANVAS).px_per_cell, 60.0);
    }

    #[test]
    fn fit_empty() {
        let v = View::fit(None, CANVAS);
        assert_eq!((v.centre, v.px_per_cell), ((0.0, 0.0), 20.0));
    }

    #[test]
    fn grid_threshold() {
        let mut v = view();
        v.px_per_cell = 5.9;
        assert!(!v.grid_visible());
        v.px_per_cell = 6.0;
        assert!(v.grid_visible());
    }
}
