//! The editing tools: draw, select, copy and paste.

use life_core::rle::{self, RleError};
use life_core::{Cell, Rect, Universe};

/// What a drag on the canvas does while editing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Draw,
    Select,
}

/// Cells outside ±`EDIT_LIMIT` are ignored by `drag_draw` and `paste`.
pub const EDIT_LIMIT: i32 = 1_000_000;

/// A button held down on the canvas, as it was in one frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Press {
    /// The right button rather than the left one.
    pub secondary: bool,
    /// The cell the button went down on.
    pub origin: Cell,
    /// The cell under the pointer now.
    pub at: Cell,
    /// The button has just been let go: the drag ends here.
    pub released: bool,
}

#[derive(Default)]
pub struct Editor {
    pub tool_selection: Option<Rect>,
    /// The corner of the selection that was put down first.
    anchor: Cell,
    /// The button and cell of the drag under way.
    drag: Option<(bool, Cell)>,
    /// The cells last copied. Pasting reads the system clipboard instead,
    /// which holds the same cells as text.
    #[allow(dead_code)] // Only the tests read it.
    clipboard: Vec<Cell>,
}

impl Editor {
    /// Applies what the canvas button is doing with `tool`: `None` once it is
    /// up. Returns whether cells may have changed.
    pub fn press(&mut self, u: &mut Universe, tool: Tool, press: Option<Press>) -> bool {
        let Some(press) = press else {
            self.drag = None;
            return false;
        };
        let last = self
            .drag
            .filter(|&(secondary, _)| secondary == press.secondary)
            .map(|(_, cell)| cell);
        self.drag = (!press.released).then_some((press.secondary, press.at));
        match tool {
            Tool::Draw => {
                if last == Some(press.at) {
                    return false;
                }
                let from = last.unwrap_or(press.origin);
                self.drag_draw(u, from, press.at, !press.secondary);
                true
            }
            Tool::Select => {
                if last.is_none() {
                    self.begin_select(press.origin);
                }
                self.drag_select(press.at);
                false
            }
        }
    }

    /// Forgets the selection and any drag, keeping what was copied.
    pub fn clear(&mut self) {
        self.tool_selection = None;
        self.drag = None;
    }

    /// Sets every cell on the line from `from` to `to`, both included.
    pub fn drag_draw(&mut self, u: &mut Universe, from: Cell, to: Cell, alive: bool) {
        // Wide enough for any two cells: the pointer can be billions of cells
        // away when zoomed far out.
        let (x0, y0) = (i128::from(from.0), i128::from(from.1));
        let (dx, dy) = (i128::from(to.0) - x0, i128::from(to.1) - y0);
        // Bresenham: one cell for each step `i` along the longer axis, the
        // other coordinate rounded to the nearest cell.
        let steps = dx.abs().max(dy.abs());
        let (start, sign) = if dx.abs() >= dy.abs() {
            (x0, dx.signum())
        } else {
            (y0, dy.signum())
        };
        // Only the steps within the limit on the longer axis are walked.
        let limit = i128::from(EDIT_LIMIT);
        let (first, last) = if sign < 0 {
            (start - limit, start + limit)
        } else {
            (-limit - start, limit - start)
        };
        let along = |d: i128, i: i128| match steps {
            0 => 0,
            _ => (2 * d * i + steps).div_euclid(2 * steps),
        };
        for i in first.max(0)..=last.min(steps) {
            let (x, y) = (x0 + along(dx, i), y0 + along(dy, i));
            if x.abs() <= limit && y.abs() <= limit {
                u.set((x as i32, y as i32), alive);
            }
        }
    }

    /// Starts a selection of the one cell `at`.
    pub fn begin_select(&mut self, at: Cell) {
        self.anchor = at;
        self.drag_select(at);
    }

    /// Stretches the selection to `to`.
    pub fn drag_select(&mut self, to: Cell) {
        let from = self.anchor;
        self.tool_selection = Some(Rect {
            x0: from.0.min(to.0),
            y0: from.1.min(to.1),
            x1: from.0.max(to.0),
            y1: from.1.max(to.1),
        });
    }

    /// The selected cells as RLE text; `None` without a selection.
    pub fn copy(&mut self, u: &Universe) -> Option<String> {
        let selection = self.tool_selection?;
        // By the live cells: the selection may span far more than they do.
        self.clipboard = u.cells();
        self.clipboard.retain(|&c| selection.contains(c));
        Some(rle::write(&self.clipboard, &[]))
    }

    /// Adds the pattern of `text` with its top-left corner at `at`; returns
    /// how many of its cells were within the limit and are now set.
    pub fn paste(&mut self, u: &mut Universe, text: &str, at: Cell) -> Result<usize, RleError> {
        let pattern = rle::parse(text)?;
        let inside = |v: i32| (-EDIT_LIMIT..=EDIT_LIMIT).contains(&v);
        let mut set = 0;
        for (x, y) in pattern.cells {
            let c = (at.0.saturating_add(x), at.1.saturating_add(y));
            if inside(c.0) && inside(c.1) {
                u.set(c, true);
                set += 1;
            }
        }
        Ok(set)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GLIDER: [Cell; 5] = [(1, 0), (2, 1), (0, 2), (1, 2), (2, 2)];

    fn at(cells: &[Cell], dx: i32, dy: i32) -> Vec<Cell> {
        cells.iter().map(|&(x, y)| (x + dx, y + dy)).collect()
    }

    fn sorted(mut cells: Vec<Cell>) -> Vec<Cell> {
        cells.sort_unstable();
        cells
    }

    fn selected(from: Cell, to: Cell) -> Editor {
        let mut editor = Editor::default();
        editor.begin_select(from);
        editor.drag_select(to);
        editor
    }

    #[test]
    fn fast_drag_leaves_no_gaps() {
        for (to, len) in [((10, 3), 11), ((-3, -10), 11), ((-7, 7), 8), ((0, 0), 1)] {
            let (mut editor, mut u) = (Editor::default(), Universe::new());
            editor.drag_draw(&mut u, (0, 0), to, true);
            assert_eq!(u.population(), len, "{to:?}");
            assert!(u.get((0, 0)) && u.get(to), "{to:?}");
            // 8-connected: every cell is reached from the start.
            let mut reached = vec![(0, 0)];
            let mut next = 0;
            while next < reached.len() {
                let (x, y) = reached[next];
                next += 1;
                for c in u.cells() {
                    if (c.0 - x).abs() <= 1 && (c.1 - y).abs() <= 1 && !reached.contains(&c) {
                        reached.push(c);
                    }
                }
            }
            assert_eq!(reached.len() as u64, len, "{to:?}");
        }
    }

    #[test]
    fn erase_removes_only_dragged() {
        let mut editor = Editor::default();
        let mut u = Universe::from_cells((0..5).flat_map(|x| [(x, 0), (x, 1)]));
        editor.drag_draw(&mut u, (1, 0), (3, 0), false);
        assert_eq!(
            u.cells(),
            sorted(vec![(0, 0), (4, 0), (0, 1), (1, 1), (2, 1), (3, 1), (4, 1)])
        );
    }

    #[test]
    fn select_any_direction() {
        let expected = Some(Rect {
            x0: 2,
            y0: 1,
            x1: 5,
            y1: 5,
        });
        for (from, to) in [
            ((5, 5), (2, 1)),
            ((2, 1), (5, 5)),
            ((2, 5), (5, 1)),
            ((5, 1), (2, 5)),
        ] {
            assert_eq!(
                selected(from, to).tool_selection,
                expected,
                "{from:?} {to:?}"
            );
        }
    }

    #[test]
    fn copy_paste_roundtrip() {
        let glider = at(&GLIDER, 3, 3);
        let mut u = Universe::from_cells(glider.iter().copied().chain([(9, 9)]));
        let mut editor = selected((3, 3), (5, 5));
        let text = editor.copy(&u).expect("a selection");
        assert_eq!(editor.clipboard, sorted(glider.clone()));
        assert_eq!(editor.paste(&mut u, &text, (20, 20)).unwrap(), 5);
        let expected = [glider, at(&GLIDER, 20, 20), vec![(9, 9)]].concat();
        assert_eq!(u.cells(), sorted(expected));
    }

    #[test]
    fn paste_keeps_existing_cells() {
        let (mut editor, mut u) = (Editor::default(), Universe::from_cells([(0, 0), (1, 0)]));
        editor.paste(&mut u, "obo!", (0, 0)).unwrap();
        assert_eq!(u.cells(), [(0, 0), (1, 0), (2, 0)]);
    }

    #[test]
    fn copy_of_an_empty_selection_pastes_nothing() {
        let mut u = Universe::new();
        let mut editor = selected((0, 0), (3, 3));
        let text = editor.copy(&u).expect("a selection");
        assert_eq!(editor.paste(&mut u, &text, (0, 0)).unwrap(), 0);
    }

    #[test]
    fn copy_without_selection_is_none() {
        let u = Universe::from_cells([(0, 0)]);
        assert_eq!(Editor::default().copy(&u), None);
    }

    #[test]
    fn paste_foreign_rle() {
        let (mut editor, mut u) = (Editor::default(), Universe::new());
        assert_eq!(editor.paste(&mut u, "bo$2bo$3o!", (-1, -1)).unwrap(), 5);
        assert_eq!(u.cells(), sorted(at(&GLIDER, -1, -1)));
        let wiki = "#N Glider\n#O Richard K. Guy\nx = 3, y = 3, rule = B3/S23\nbob$2bo$3o!\n";
        assert_eq!(editor.paste(&mut u, wiki, (10, 10)).unwrap(), 5);
        assert_eq!(u.population(), 10);
    }

    #[test]
    fn paste_garbage_is_error_and_changes_nothing() {
        let (mut editor, mut u) = (Editor::default(), Universe::from_cells([(0, 0)]));
        for text in ["", "hello world", "3o", "x = 1, y = 1, rule = B36/S23\no!"] {
            assert!(editor.paste(&mut u, text, (5, 5)).is_err(), "{text:?}");
        }
        assert_eq!(u.cells(), [(0, 0)]);
    }

    #[test]
    fn edits_clamped() {
        let (mut editor, mut u) = (Editor::default(), Universe::new());
        editor.drag_draw(&mut u, (0, 0), (2_000_000, 0), true);
        assert_eq!(u.population(), EDIT_LIMIT as u64 + 1);
        assert!(u.get((EDIT_LIMIT, 0)) && !u.get((EDIT_LIMIT + 1, 0)));

        // The ends may be anywhere at all: no overflow, and no walk over the
        // billions of cells outside the limit.
        let mut u = Universe::new();
        editor.drag_draw(&mut u, (i32::MIN, i32::MIN), (i32::MAX, i32::MAX), true);
        assert_eq!(u.population(), 2 * EDIT_LIMIT as u64 + 1);
        let mut u = Universe::new();
        editor.drag_draw(&mut u, (i32::MAX, 0), (i32::MAX, i32::MAX), true);
        assert_eq!(u.population(), 0);

        for at in [
            (i32::MAX, i32::MAX),
            (i32::MIN, i32::MIN),
            (EDIT_LIMIT + 1, 0),
        ] {
            assert_eq!(editor.paste(&mut u, "3o!", at).unwrap(), 0, "{at:?}");
        }
        assert_eq!(u.population(), 0);
        assert_eq!(editor.paste(&mut u, "3o!", (EDIT_LIMIT - 1, 0)).unwrap(), 2);
        assert_eq!(
            editor.paste(&mut u, "3o!", (-EDIT_LIMIT - 2, 0)).unwrap(),
            1
        );
        assert_eq!(u.population(), 3);
    }
}
