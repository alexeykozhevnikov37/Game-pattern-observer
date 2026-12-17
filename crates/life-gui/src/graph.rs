//! The geometry and the data of the history graph.

/// Up to this many ticks the whole run fits the panel width.
pub const FIT_TICKS: usize = 600;

/// How the ticks are spread horizontally.
pub struct GraphLayout {
    pub content_width: f32,
    pub px_per_tick: f32,
    pub scrollable: bool,
}

pub fn layout(ticks: usize, panel_width: f32) -> GraphLayout {
    if ticks <= FIT_TICKS {
        let steps = ticks.saturating_sub(1).max(1);
        GraphLayout {
            content_width: panel_width,
            px_per_tick: panel_width / steps as f32,
            scrollable: false,
        }
    } else {
        let px_per_tick = panel_width / FIT_TICKS as f32;
        GraphLayout {
            content_width: ticks as f32 * px_per_tick,
            px_per_tick,
            scrollable: true,
        }
    }
}

/// The points of ticks `first..=last` of `series`, `y` growing downward from
/// `y_max` at 0 to zero at `height`.
pub fn polyline(
    series: &[u64],
    y_max: u64,
    l: &GraphLayout,
    height: f32,
    first: usize,
    last: usize,
) -> Vec<(f32, f32)> {
    let end = series.len().min(last.saturating_add(1));
    let top = y_max.max(1) as f32;
    (first..end)
        .map(|tick| {
            let x = tick as f32 * l.px_per_tick;
            (x, height - series[tick] as f32 / top * height)
        })
        .collect()
}

/// `[total, still, oscillator, ship, other]` for every tick from generation 0.
#[derive(Default)]
pub struct History {
    pub rows: Vec<[u64; 5]>,
    /// The largest number in `rows`, kept up to date by [`History::extend`].
    y_max: u64,
}

impl History {
    /// Adds the rows of the ticks from `from` on, ignoring those already
    /// present. Ticks skipped before `from` repeat the last row known, so that
    /// a row's index stays its generation.
    pub fn extend(&mut self, from: u64, rows: &[[u64; 5]]) {
        let Some(&first) = rows.first() else {
            return;
        };
        let have = self.rows.len() as u64;
        if from > have {
            let filler = self.rows.last().copied().unwrap_or(first);
            self.rows.resize(from as usize, filler);
        }
        let present = have.saturating_sub(from).min(rows.len() as u64) as usize;
        let new = &rows[present..];
        self.rows.extend_from_slice(new);
        let largest = new.iter().flatten().copied().max().unwrap_or(0);
        self.y_max = self.y_max.max(largest);
    }

    /// Drops the rows from `len` on.
    pub fn truncate(&mut self, len: usize) {
        if len < self.rows.len() {
            self.rows.truncate(len);
            self.y_max = self.rows.iter().flatten().copied().max().unwrap_or(0);
        }
    }

    pub fn y_max(&self) -> u64 {
        self.y_max
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn fits_up_to_600() {
        let l = layout(FIT_TICKS, 300.0);
        assert!(!l.scrollable);
        assert_eq!(l.content_width, 300.0);
        assert!(close(599.0 * l.px_per_tick, 300.0));
    }

    #[test]
    fn fits_when_short() {
        let l = layout(10, 300.0);
        assert!(!l.scrollable);
        assert_eq!(l.px_per_tick, 300.0 / 9.0);
    }

    #[test]
    fn scrolls_beyond_600() {
        let l = layout(1200, 300.0);
        assert_eq!(l.px_per_tick, 0.5);
        assert_eq!(l.content_width, 600.0);
        assert!(l.scrollable);
    }

    #[test]
    fn density_constant_beyond_600() {
        let (near, far) = (layout(601, 300.0), layout(50_000, 300.0));
        assert!(near.scrollable && far.scrollable);
        assert_eq!(near.px_per_tick, far.px_per_tick);
    }

    #[test]
    fn single_tick_no_division_by_zero() {
        for ticks in [0, 1] {
            let l = layout(ticks, 300.0);
            assert!(l.px_per_tick.is_finite() && l.content_width.is_finite());
            assert!(!l.scrollable);
        }
    }

    #[test]
    fn polyline_scales_y() {
        let l = layout(3, 300.0);
        let points = polyline(&[0, 40, 10], 40, &l, 160.0, 0, 2);
        assert_eq!(points, [(0.0, 160.0), (150.0, 0.0), (300.0, 120.0)]);
    }

    #[test]
    fn polyline_only_visible() {
        let series = vec![1; 1000];
        let l = layout(series.len(), 300.0);
        let points = polyline(&series, 1, &l, 160.0, 100, 199);
        assert_eq!(points.len(), 100);
        assert_eq!(points[0].0, 50.0);
    }

    #[test]
    fn polyline_stays_within_the_series() {
        let l = layout(2, 300.0);
        assert_eq!(polyline(&[1, 1], 1, &l, 160.0, 0, 9).len(), 2);
        assert!(polyline(&[1, 1], 1, &l, 160.0, 5, 9).is_empty());
        assert!(polyline(&[], 1, &l, 160.0, 0, 9).is_empty());
        // Nothing alive yet: a flat line along the bottom.
        assert_eq!(polyline(&[0], 0, &l, 160.0, 0, 0), [(0.0, 160.0)]);
    }

    const A: [u64; 5] = [5, 1, 1, 1, 2];
    const B: [u64; 5] = [9, 4, 3, 2, 0];
    const C: [u64; 5] = [3, 3, 0, 0, 0];

    #[test]
    fn history_extend_is_idempotent() {
        let mut h = History::default();
        h.extend(0, &[A, B]);
        h.extend(0, &[A, B]);
        assert_eq!(h.rows, [A, B]);
    }

    #[test]
    fn history_extend_skips_the_overlap() {
        let mut h = History::default();
        h.extend(0, &[A, B]);
        // The row of tick 1 is kept as it was.
        h.extend(1, &[C, C]);
        assert_eq!(h.rows, [A, B, C]);
    }

    #[test]
    fn history_extend_fills_a_gap() {
        let mut h = History::default();
        h.extend(0, &[A]);
        h.extend(3, &[B]);
        assert_eq!(h.rows, [A, A, A, B]);
        let mut late = History::default();
        late.extend(2, &[B]);
        assert_eq!(late.rows, [B, B, B]);
        // Nothing to add, nothing filled.
        late.extend(10, &[]);
        assert_eq!(late.rows.len(), 3);
    }

    #[test]
    fn history_y_max_follows_the_rows() {
        let mut h = History::default();
        assert_eq!(h.y_max(), 0);
        h.extend(0, &[A]);
        assert_eq!(h.y_max(), 5);
        h.extend(1, &[B, C]);
        assert_eq!(h.y_max(), 9);
    }

    #[test]
    fn truncate_drops_rows_and_recomputes_the_maximum() {
        let mut h = History::default();
        h.extend(0, &[[1; 5], [9; 5], [3; 5]]);
        assert_eq!(h.y_max(), 9);
        h.truncate(1);
        assert_eq!(h.rows, [[1; 5]]);
        assert_eq!(h.y_max(), 1);
        h.truncate(5);
        assert_eq!(h.rows, [[1; 5]]);
        assert_eq!(h.y_max(), 1);
    }
}
