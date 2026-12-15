//! Translation-independent views of a set of cells.

use crate::{Cell, Rect};

/// The smallest rectangle holding all cells; `None` if there are none.
pub fn bbox(cells: &[Cell]) -> Option<Rect> {
    let &(x, y) = cells.first()?;
    let start = Rect {
        x0: x,
        y0: y,
        x1: x,
        y1: y,
    };
    Some(cells.iter().fold(start, |r, &(x, y)| Rect {
        x0: r.x0.min(x),
        y0: r.y0.min(y),
        x1: r.x1.max(x),
        y1: r.y1.max(y),
    }))
}

/// The cells moved so that min x = min y = 0, sorted and without repeats,
/// together with the offset that was removed.
pub fn normalize(cells: &[Cell]) -> (Vec<Cell>, Cell) {
    let Some(b) = bbox(cells) else {
        return (Vec::new(), (0, 0));
    };
    let offset = (b.x0, b.y0);
    let mut moved = translate(cells, (-offset.0, -offset.1));
    moved.sort_unstable();
    moved.dedup();
    (moved, offset)
}

/// The eight rotations and reflections of the plane, the identity first.
pub(crate) const MAPS: [fn(Cell) -> Cell; 8] = [
    |(x, y)| (x, y),
    |(x, y)| (-y, x),
    |(x, y)| (-x, -y),
    |(x, y)| (y, -x),
    |(x, y)| (-x, y),
    |(x, y)| (-y, -x),
    |(x, y)| (x, -y),
    |(x, y)| (y, x),
];

/// The four rotations of the shape and of its mirror image, each normalised.
/// The first entry is the shape as given.
pub fn orientations(cells: &[Cell]) -> [Vec<Cell>; 8] {
    MAPS.map(|map| normalize(&cells.iter().map(|&c| map(c)).collect::<Vec<_>>()).0)
}

/// Every cell moved by `by`, in the same order.
pub fn translate(cells: &[Cell], by: Cell) -> Vec<Cell> {
    cells.iter().map(|&(x, y)| (x + by.0, y + by.1)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const GLIDER: [Cell; 5] = [(1, 0), (2, 1), (0, 2), (1, 2), (2, 2)];

    #[test]
    fn bbox_spans_all_cells() {
        let b = Rect {
            x0: -3,
            y0: -1,
            x1: 4,
            y1: 7,
        };
        assert_eq!(bbox(&[(4, -1), (-3, 2), (0, 7)]), Some(b));
        assert_eq!(bbox(&[]), None);
    }

    #[test]
    fn normalize_moves_to_origin() {
        assert_eq!(normalize(&[(5, 7), (6, 7)]), (vec![(0, 0), (1, 0)], (5, 7)));
    }

    #[test]
    fn normalize_sorts_and_drops_repeats() {
        assert_eq!(
            normalize(&[(-1, -2), (-2, -2), (-1, -2)]),
            (vec![(0, 0), (1, 0)], (-2, -2))
        );
        assert_eq!(normalize(&[]), (vec![], (0, 0)));
    }

    #[test]
    fn translate_moves_every_cell() {
        assert_eq!(translate(&[(0, 0), (1, 2)], (3, -4)), [(3, -4), (4, -2)]);
    }

    #[test]
    fn eight_orientations_of_glider_are_distinct() {
        let all = orientations(&GLIDER);
        assert_eq!(all[0], normalize(&GLIDER).0);
        assert!(all.iter().all(|o| *o == normalize(o).0));
        let distinct: HashSet<_> = all.into_iter().collect();
        assert_eq!(distinct.len(), 8);
    }

    #[test]
    fn block_orientations_all_equal() {
        let block = [(3, 3), (4, 3), (3, 4), (4, 4)];
        let expected = normalize(&block).0;
        assert!(orientations(&block).iter().all(|o| *o == expected));
    }
}
