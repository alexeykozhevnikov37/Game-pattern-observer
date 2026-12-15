//! The §6 independence rule, applied to a single generation.

use std::collections::HashMap;

use rustc_hash::FxHashSet;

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

/// Why [`cycle_component`] found no pattern.
#[derive(Debug)]
pub struct Unfinished {
    /// The first cell needed that is not known.
    pub unknown: Cell,
    /// Cells of the pattern in phase 0, as far as the search got.
    pub first_phase: Vec<Cell>,
}

/// The pattern holding the live cell `start.1` in phase `start.0`, as its sorted cells in each of
/// the `len` phases. `alive(k, c)` is the plane in phase `k`, `None` where it is not known; the
/// search ends at the first such cell. Phase 0 moved by `shift` follows phase `len - 1`.
///
/// Cells belong together if [`links`] joins them in some phase, or if one lives on in, or gives
/// birth to, the other. The pattern so found touches nothing else in any phase.
pub fn cycle_component(
    start: (usize, Cell),
    len: usize,
    shift: Cell,
    alive: &dyn Fn(usize, Cell) -> Option<bool>,
) -> Result<Vec<Vec<Cell>>, Unfinished> {
    let unknown = std::cell::Cell::new(None);
    let known = |k: usize, c: Cell| {
        alive(k, c).unwrap_or_else(|| {
            unknown.set(unknown.get().or(Some(c)));
            false
        })
    };
    let mut seen: FxHashSet<(usize, Cell)> = FxHashSet::from_iter([start]);
    let mut phases = vec![Vec::new(); len];
    let mut open = vec![start];
    while let Some((k, c)) = open.pop() {
        phases[k].push(c);
        let mut reach = |k: usize, c: Cell| {
            if seen.insert((k, c)) {
                open.push((k, c));
            }
        };
        links(&[c], &|n| known(k, n), &mut |a, b| {
            reach(k, a);
            reach(k, b);
        });
        // The cells next to `c` a tick later are its children, a tick earlier its parents.
        let (x, y) = c;
        let (next, at_next) = if k + 1 < len {
            (k + 1, c)
        } else {
            (0, (x - shift.0, y - shift.1))
        };
        let (last, at_last) = if k > 0 {
            (k - 1, c)
        } else {
            (len - 1, (x + shift.0, y + shift.1))
        };
        for (k, at) in [(next, at_next), (last, at_last)] {
            for n in neighbours(at).into_iter().chain([at]) {
                if known(k, n) {
                    reach(k, n);
                }
            }
        }
        if let Some(unknown) = unknown.get() {
            return Err(Unfinished {
                unknown,
                first_phase: std::mem::take(&mut phases[0]),
            });
        }
    }
    for phase in &mut phases {
        phase.sort_unstable();
    }
    Ok(phases)
}

/// All patterns of a complete cycle, each as its sorted cells in every phase, ordered by their
/// first cell in phase 0. Phase 0 moved by `shift` follows the last phase.
pub fn split_cycle(phases: &[Vec<Cell>], shift: Cell) -> Vec<Vec<Vec<Cell>>> {
    let sets: Vec<FxHashSet<Cell>> = phases.iter().map(|p| p.iter().copied().collect()).collect();
    let mut first = phases.first().cloned().unwrap_or_default();
    first.sort_unstable();
    let mut covered: FxHashSet<Cell> = FxHashSet::default();
    let mut patterns = Vec::new();
    for c in first {
        if covered.contains(&c) {
            continue;
        }
        let alive = |k: usize, c: Cell| Some(sets[k].contains(&c));
        let pattern =
            cycle_component((0, c), phases.len(), shift, &alive).expect("every cell is known");
        covered.extend(&pattern[0]);
        patterns.push(pattern);
    }
    patterns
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
    const TRAFFIC_LIGHT: &str = "2b3o2b2$o5bo$o5bo$o5bo2$2b3o!";
    const PULSAR: &str = "2b3o3b3o2b2$o4bobo4bo$o4bobo4bo$o4bobo4bo$2b3o3b3o2b2$2b3o3b3o2b$o4bobo4bo$o4bobo4bo$o4bobo4bo2$2b3o3b3o!";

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
        let phase = cells(TRAFFIC_LIGHT);
        assert_eq!(sizes(&phase), [3, 3, 3, 3]);
        let mut universe = Universe::from_cells(phase.iter().copied());
        universe.step();
        assert_eq!(sizes(&universe.cells()), [3, 3, 3, 3]);
    }

    #[test]
    fn pulsar_phase_is_one() {
        let pulsar = cells(PULSAR);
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

    /// The pattern and the generations after it, `n` in all.
    fn cycle(text: &str, n: usize) -> Vec<Vec<Cell>> {
        let mut universe = Universe::from_cells(cells(text));
        (0..n)
            .map(|_| {
                let now = universe.cells();
                universe.step();
                now
            })
            .collect()
    }

    #[test]
    fn cycles_split_by_the_rule() {
        let counts = |text, n| split_cycle(&cycle(text, n), (0, 0)).len();
        assert_eq!(counts(BI_BLOCK, 1), 1);
        assert_eq!(counts("2o2b2o$2o2b2o!", 1), 2);
        // Two tubs tip to tip: 2 live neighbours between them.
        assert_eq!(counts("bo3bo$obobobo$bo3bo!", 1), 2);
        assert_eq!(counts(TRAFFIC_LIGHT, 2), 4);
        assert_eq!(counts(PULSAR, 3), 1);
    }

    #[test]
    fn a_ship_is_one_pattern_over_its_cycle() {
        let phases = cycle("bo$2bo$3o!", 4);
        assert_eq!(split_cycle(&phases, (1, 1)), [phases]);
    }

    #[test]
    fn an_unknown_cell_stops_the_search() {
        let block = cells("2o$2o!");
        let alive = |_, c: Cell| (c.0 < 2).then(|| block.contains(&c));
        let unknown = cycle_component((0, (0, 0)), 1, (0, 0), &alive).unwrap_err();
        assert_eq!(unknown.unknown.0, 2);
        assert!(unknown.first_phase.contains(&(0, 0)));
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
