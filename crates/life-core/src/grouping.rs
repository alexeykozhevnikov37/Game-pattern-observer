//! The §6 independence rule, applied to a single generation.

use std::collections::HashMap;

use crate::Cell;

/// Partition `cells` (one generation, complete) into patterns by the §6 rule.
/// Each group sorted; groups ordered by their first cell.
pub fn groups(cells: &[Cell]) -> Vec<Vec<Cell>> {
    let mut sorted = cells.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    // Only ever looked up, never iterated, so hash order cannot reach the result.
    let index: HashMap<Cell, usize> = sorted.iter().copied().zip(0..).collect();

    let mut parent: Vec<usize> = (0..sorted.len()).collect();
    links(&sorted, &|c| index.contains_key(&c), &mut |a, b| {
        let (a, b) = (root(&mut parent, index[&a]), root(&mut parent, index[&b]));
        parent[a] = b;
    });

    let mut groups: Vec<Vec<Cell>> = Vec::new();
    let mut group_of_root = vec![usize::MAX; sorted.len()];
    for (i, &cell) in sorted.iter().enumerate() {
        let r = root(&mut parent, i);
        if group_of_root[r] == usize::MAX {
            group_of_root[r] = groups.len();
            groups.push(Vec::new());
        }
        groups[group_of_root[r]].push(cell);
    }
    groups
}

/// The representative of `i`'s set, halving the path on the way.
fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// Union-find building block reused by the classifier: calls `link(a, b)` for every pair that must be
/// in one pattern, looking only at `seeds` and the cells around them. `alive` answers for any cell.
///
/// The pairs reported connect such cells transitively; not every one of them is listed. Around a
/// dead cell, each live neighbour is linked to one of them that is a seed. A pair may be reported
/// more than once. The order of the calls depends only on the arguments.
pub fn links(seeds: &[Cell], alive: &dyn Fn(Cell) -> bool, link: &mut dyn FnMut(Cell, Cell)) {
    // (dead cell, seed next to it)
    let mut dead: Vec<(Cell, Cell)> = Vec::new();
    for &seed in seeds {
        let seed_alive = alive(seed);
        if !seed_alive {
            dead.push((seed, seed));
        }
        for n in neighbours(seed) {
            if !alive(n) {
                dead.push((n, seed));
            } else if seed_alive {
                link(seed, n);
            }
        }
    }

    // Examine each dead cell once.
    dead.sort_unstable();
    dead.dedup_by_key(|&mut (cell, _)| cell);
    for (cell, seed) in dead {
        let mut live = [(0, 0); 8];
        let mut count = 0;
        for n in neighbours(cell) {
            if alive(n) {
                live[count] = n;
                count += 1;
            }
        }
        let live = &live[..count];
        if count >= 3 {
            let hub = if live.contains(&seed) { seed } else { live[0] };
            for &n in live.iter().filter(|&&n| n != hub) {
                link(hub, n);
            }
        }
    }
}

fn neighbours((x, y): Cell) -> [Cell; 8] {
    [
        (x - 1, y - 1),
        (x, y - 1),
        (x + 1, y - 1),
        (x - 1, y),
        (x + 1, y),
        (x - 1, y + 1),
        (x, y + 1),
        (x + 1, y + 1),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Universe, rle};

    const BI_BLOCK: &str = "2ob2o$2ob2o!";

    fn cells(text: &str) -> Vec<Cell> {
        rle::parse(text).unwrap().cells
    }

    fn sizes(cells: &[Cell]) -> Vec<usize> {
        groups(cells).iter().map(Vec::len).collect()
    }

    #[test]
    fn bi_block_is_one() {
        assert_eq!(sizes(&cells(BI_BLOCK)), [8]);
    }

    #[test]
    fn blocks_two_apart_are_two() {
        let mut input = cells("2o2b2o$2o2b2o!");
        input.reverse();
        assert_eq!(
            groups(&input),
            [
                [(0, 0), (0, 1), (1, 0), (1, 1)],
                [(4, 0), (4, 1), (5, 0), (5, 1)],
            ]
        );
    }

    #[test]
    fn traffic_light_is_four_blinkers() {
        let phase = cells("2b3o2b2$o5bo$o5bo$o5bo2$2b3o!");
        assert_eq!(sizes(&phase), [3, 3, 3, 3]);
        let mut universe = Universe::from_cells(phase.iter().copied());
        universe.step();
        assert_eq!(sizes(&universe.cells()), [3, 3, 3, 3]);
    }

    #[test]
    fn pulsar_phase_is_one() {
        let pulsar = cells(
            "2b3o3b3o2b2$o4bobo4bo$o4bobo4bo$o4bobo4bo$2b3o3b3o2b2$2b3o3b3o2b$o4bobo4bo$o4bobo4bo$o4bobo4bo2$2b3o3b3o!",
        );
        assert_eq!(sizes(&pulsar), [48]);
    }

    #[test]
    fn diagonal_touch_is_one() {
        assert_eq!(groups(&[(0, 0), (1, 1)]), [[(0, 0), (1, 1)]]);
    }

    #[test]
    fn empty_input() {
        assert!(groups(&[]).is_empty());
    }

    #[test]
    fn links_sees_cells_outside_seeds() {
        let bi_block = cells(BI_BLOCK);
        let left: Vec<Cell> = bi_block.iter().copied().filter(|c| c.0 < 2).collect();
        let mut joins_right = false;
        links(&left, &|c| bi_block.contains(&c), &mut |a, b| {
            joins_right |= (a.0 < 2) != (b.0 < 2);
        });
        assert!(joins_right);
    }
}
