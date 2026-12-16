//! Ship safety test (spec §7, plan decision 8).
//!
//! A ship is safe when some line, orthogonal or diagonal, has it ahead,
//! everything else behind, and the ship moving away from it at the limit speed
//! of that direction. A direction is a unit vector `u` and positions along it
//! are projections `x*u.0 + y*u.1`, so a diagonal projection counts twice per
//! cell of diagonal travel.
//!
//! The margin: by §7 the frontier of everything behind the line advances at
//! most ⌈k/2⌉ in projection after `k` ticks. Two cells can share a neighbour
//! only at Chebyshev distance ≤ 2, which is a projection difference of at most
//! 2 orthogonally and 4 diagonally; the gap must exceed that, so it is 3 or 5.
//! The ship and the frontier both advance `period / 2` per period, so checking
//! one period covers all time.
//!
//! The §7 premise is a speed limit of spaceships, not a bound on arbitrary
//! debris: a straight run of 2k+1 live cells on the frontier advances one cell
//! per tick for k ticks. The test is therefore a very strong heuristic, not a
//! proof (plan, "Spec issue to resolve with the owner"; the owner keeps §7 as
//! written, with no extra margin).

use crate::Cell;

/// The directions a line can face: the four axes and the four diagonals.
pub const DIRECTIONS: [(i32, i32); 8] = [
    (1, 0),
    (-1, 0),
    (0, 1),
    (0, -1),
    (1, 1),
    (1, -1),
    (-1, 1),
    (-1, -1),
];

/// How far ahead of everything else, in projection onto `u`, a ship must be.
pub fn required_gap(u: (i32, i32)) -> i32 {
    if u.0 != 0 && u.1 != 0 { 5 } else { 3 }
}

/// The position of a cell (or of a displacement) along `u`.
pub(crate) fn project((x, y): Cell, u: (i32, i32)) -> i32 {
    x * u.0 + y * u.1
}

/// The smallest and largest position of a set of cells along each of
/// [`DIRECTIONS`], in that order.
pub type Extents = [(i32, i32); 8];

/// The extents of `cells`, of which there must be at least one.
pub fn extents_of(cells: &[Cell]) -> Extents {
    DIRECTIONS.map(|u| {
        let along = || cells.iter().map(|&c| project(c, u));
        let min = along().min().expect("extents of no cells");
        (min, along().max().expect("extents of no cells"))
    })
}

/// [`is_safe`] for a ship given by the extents of its phases: `upcoming[k]`
/// are those of its cells after `k` ticks, one entry per phase.
pub fn is_safe_extents(
    upcoming: &[Extents],
    d: (i32, i32),
    others_max: &dyn Fn((i32, i32)) -> Option<i32>,
) -> bool {
    let period = upcoming.len() as i32;
    if period == 0 || period % 2 != 0 {
        return false;
    }
    // As in `is_safe`: only the cell of each phase nearest the line matters.
    let holds = |i: usize, u: (i32, i32), max: i32| {
        upcoming
            .iter()
            .zip(0..)
            .all(|(extents, k)| extents[i].0 - (max + (k + 1) / 2) >= required_gap(u))
    };
    DIRECTIONS
        .into_iter()
        .enumerate()
        .filter(|&(_, u)| project(d, u) == period / 2)
        .any(|(i, u)| others_max(u).is_none_or(|max| holds(i, u, max)))
}

pub fn is_safe(
    upcoming: &[Vec<Cell>],
    d: (i32, i32),
    others_max: &dyn Fn((i32, i32)) -> Option<i32>,
) -> bool {
    let period = upcoming.len() as i32;
    if period == 0 || period % 2 != 0 {
        return false;
    }
    // A line holds if every phase of the ship stays the gap ahead of the
    // frontier, which is up to `(k + 1) / 2` further on after `k` ticks.
    let holds = |u: (i32, i32), max: i32| {
        upcoming.iter().zip(0..).all(|(cells, k)| {
            cells
                .iter()
                .all(|&c| project(c, u) - (max + (k + 1) / 2) >= required_gap(u))
        })
    };
    DIRECTIONS
        .into_iter()
        .filter(|&u| project(d, u) == period / 2)
        .any(|u| others_max(u).is_none_or(|max| holds(u, max)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pattern::{Periodic, Verdict, solo};
    use crate::rle;
    use crate::shape::normalize;
    use std::sync::Arc;

    const GLIDER: &str = "bo$2bo$3o!";
    const LWSS: &str = "bo2bo$o4b$o3bo$4o!";
    /// A projection no ship in these tests gets ahead of.
    const BLOCKED: Option<i32> = Some(1_000);

    fn ship(body: &str) -> Arc<Periodic> {
        match solo(&normalize(&rle::parse(body).expect("should parse").cells).0) {
            Verdict::Periodic(p) => p,
            Verdict::Other => panic!("{body} is not periodic"),
        }
    }

    /// The verdict by cells, after checking that the verdict by extents agrees.
    fn safe(body: &str, others_max: &dyn Fn((i32, i32)) -> Option<i32>) -> bool {
        let p = ship(body);
        let upcoming: Vec<Vec<Cell>> = (0..u64::from(p.period)).map(|k| p.cells_at(k)).collect();
        let extents: Vec<Extents> = (0..u64::from(p.period)).map(|k| p.extents_at(k)).collect();
        let by_cells = is_safe(&upcoming, (p.dx, p.dy), others_max);
        assert_eq!(
            is_safe_extents(&extents, (p.dx, p.dy), others_max),
            by_cells,
            "{body}"
        );
        by_cells
    }

    #[test]
    fn gap_is_larger_on_diagonals() {
        for u in DIRECTIONS {
            let diagonal = u.0 != 0 && u.1 != 0;
            assert_eq!(required_gap(u), if diagonal { 5 } else { 3 }, "{u:?}");
        }
    }

    // Over its four phases the least of `min(x + y) - ceil(k / 2)` is 0 for
    // this glider, so others at -5 leave a gap of exactly 5.
    #[test]
    fn glider_exact_margin() {
        let at = |max| move |u| if u == (1, 1) { Some(max) } else { BLOCKED };
        assert!(safe(GLIDER, &at(-5)));
        assert!(!safe(GLIDER, &at(-4)));
    }

    // `-max x - ceil(k / 2)` is -4 in every phase of this LWSS.
    #[test]
    fn lwss_exact_margin() {
        let at = |max| move |u| if u == (-1, 0) { Some(max) } else { BLOCKED };
        assert!(safe(LWSS, &at(-7)));
        assert!(!safe(LWSS, &at(-6)));
    }

    #[test]
    fn lwss_safe_by_diagonal_line() {
        let others = |u| if u == (-1, -1) { None } else { BLOCKED };
        assert!(safe(LWSS, &others));
    }

    #[test]
    fn glider_not_safe_by_orthogonal_line() {
        let others = |u| {
            if u == (1, 0) || u == (0, 1) {
                None
            } else {
                BLOCKED
            }
        };
        assert!(!safe(GLIDER, &others));
    }

    #[test]
    fn alone_is_safe() {
        assert!(safe(GLIDER, &|_| None));
        assert!(safe(LWSS, &|_| None));
    }

    #[test]
    fn slow_ship_never_safe() {
        let upcoming = vec![vec![(0, 0)]; 4];
        assert!(!is_safe(&upcoming, (1, 0), &|_| None));
    }
}
