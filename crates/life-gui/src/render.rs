//! Draws the live cells of a universe into an RGBA picture.

use std::ops::Range;

use life_core::classifier::{Classifier, Object};
use life_core::pattern::Category;
use life_core::{Cell, Rect, Universe};

use crate::view::View;

pub const BLACK: [u8; 4] = [0, 0, 0, 255];
pub const YELLOW: [u8; 4] = [220, 200, 0, 255];
pub const GREEN: [u8; 4] = [0, 200, 0, 255];
pub const BLUE: [u8; 4] = [32, 100, 200, 255];
pub const RED: [u8; 4] = [220, 0, 0, 255];
pub const WHITE: [u8; 4] = [255, 255, 255, 255];

pub fn colour(cat: Option<Category>) -> [u8; 4] {
    match cat {
        None => WHITE,
        Some(Category::Still) => YELLOW,
        Some(Category::Oscillator) => GREEN,
        Some(Category::Ship) => BLUE,
        Some(Category::Other) => RED,
    }
}

pub fn render(
    u: &Universe,
    category: &dyn Fn(Cell) -> Option<Category>,
    view: &View,
    w: usize,
    h: usize,
    rgba: &mut [u8],
) {
    let visible = clear(view, w, h, rgba);

    let mut cells = Vec::new();
    for tile in u.tiles_in(visible) {
        cells.clear();
        u.tile_cells(tile, &mut cells);
        for &c in cells.iter().filter(|&&c| visible.contains(c)) {
            let columns = pixels(c.0, view.centre.0, view.px_per_cell, w);
            let rows = pixels(c.1, view.centre.1, view.px_per_cell, h);
            if columns.is_empty() || rows.is_empty() {
                continue;
            }
            let paint = colour(category(c));
            for y in rows {
                for x in columns.clone() {
                    let pixel = &mut rgba[(y * w + x) * 4..][..4];
                    if priority(&paint) > priority(pixel) {
                        pixel.copy_from_slice(&paint);
                    }
                }
            }
        }
    }
}

/// The picture [`render`] gives with every cell looked up in `classifier`,
/// painted object by object instead. Valid right after an `observe`.
pub fn render_classified(
    u: &Universe,
    classifier: &Classifier,
    view: &View,
    w: usize,
    h: usize,
    rgba: &mut [u8],
) {
    let visible = clear(view, w, h, rgba);
    let mut paint = |c: Cell, colour: [u8; 4]| {
        if !visible.contains(c) {
            return;
        }
        let columns = pixels(c.0, view.centre.0, view.px_per_cell, w);
        for y in pixels(c.1, view.centre.1, view.px_per_cell, h) {
            for x in columns.clone() {
                rgba[(y * w + x) * 4..][..4].copy_from_slice(&colour);
            }
        }
    };

    let shown: Vec<&Object> = classifier
        .objects()
        .filter(|o| o.boundary().intersects(&visible))
        .collect();
    // In ascending priority, so that a later colour may simply overwrite.
    for category in [
        Category::Still,
        Category::Oscillator,
        Category::Ship,
        Category::Other,
    ] {
        for o in shown.iter().filter(|o| o.category() == category) {
            for c in o.cells() {
                paint(c, colour(Some(category)));
            }
        }
    }
    let other = colour(Some(Category::Other));
    for tile in u.tiles_in(visible) {
        for (y, mut row) in (tile.1 * 64..).zip(classifier.loose_rows(u, tile)) {
            while row != 0 {
                let x = tile.0 * 64 + row.trailing_zeros() as i32;
                row &= row - 1;
                paint((x, y), other);
            }
        }
    }
}

/// Clears the picture and returns the cells that show in it.
fn clear(view: &View, w: usize, h: usize, rgba: &mut [u8]) -> Rect {
    assert_eq!(rgba.len(), w * h * 4, "picture buffer of the wrong size");
    let (all, _) = rgba.as_chunks_mut::<4>();
    all.fill(BLACK);
    let size = (w as f32, h as f32);
    let (x0, y0) = view.cell_at(size, (0.0, 0.0));
    let (x1, y1) = view.cell_at(size, size);
    Rect { x0, y0, x1, y1 }
}

/// The pixels, out of `len` along one axis, that the cell at `c` paints: those
/// whose centre it covers, or, for a cell smaller than a pixel, the one its own
/// centre falls in.
fn pixels(c: i32, centre: f64, px_per_cell: f64, len: usize) -> Range<usize> {
    let start = len as f64 / 2.0 + (f64::from(c) - centre) * px_per_cell;
    let (lo, hi) = if px_per_cell < 1.0 {
        let at = (start + px_per_cell / 2.0).floor();
        (at, at + 1.0)
    } else {
        ((start - 0.5).ceil(), (start + px_per_cell - 0.5).ceil())
    };
    // Casting saturates, so anything left of or above the picture becomes 0.
    (lo as usize).min(len)..(hi as usize).min(len)
}

/// Which of two colours wins a pixel: Other > Ship > Oscillator > Still, any of
/// them over the background.
fn priority(colour: &[u8]) -> u8 {
    [BLACK, WHITE, YELLOW, GREEN, BLUE, RED]
        .iter()
        .position(|c| c == colour)
        .map_or(0, |i| i as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use life_core::catalogue::Catalogue;
    use life_core::index::PatternIndex;
    use life_core::sim::{EVICT_DELAY, Simulation};
    use life_core::soup::{SoupKind, SoupSpec, Symmetry, Template, generate};

    fn view(px_per_cell: f64) -> View {
        View {
            centre: (0.0, 0.0),
            px_per_cell,
        }
    }

    /// Renders `cells` into a w×h picture, the category of a cell being looked
    /// up in the same list.
    fn picture(cells: &[(Cell, Option<Category>)], view: View, w: usize, h: usize) -> Vec<[u8; 4]> {
        let u = Universe::from_cells(cells.iter().map(|&(c, _)| c));
        let category = |c: Cell| cells.iter().find(|&&(d, _)| d == c).and_then(|&(_, k)| k);
        // Filled with rubbish, so that unpainted pixels are noticed.
        let mut rgba = vec![7; w * h * 4];
        render(&u, &category, &view, w, h, &mut rgba);
        rgba.as_chunks::<4>().0.to_vec()
    }

    #[test]
    fn colours_of_categories() {
        assert_eq!(BLACK, [0, 0, 0, 255]);
        assert_eq!(colour(Some(Category::Still)), [220, 200, 0, 255]);
        assert_eq!(colour(Some(Category::Oscillator)), [0, 200, 0, 255]);
        assert_eq!(colour(Some(Category::Ship)), [32, 100, 200, 255]);
        assert_eq!(colour(Some(Category::Other)), [220, 0, 0, 255]);
        assert_eq!(colour(None), [255, 255, 255, 255]);
    }

    #[test]
    fn one_cell_one_block_of_pixels() {
        let p = picture(&[((0, 0), Some(Category::Still))], view(4.0), 16, 12);
        for (i, &pixel) in p.iter().enumerate() {
            let (x, y) = (i % 16, i / 16);
            let inside = (8..12).contains(&x) && (6..10).contains(&y);
            assert_eq!(pixel, if inside { YELLOW } else { BLACK }, "{x} {y}");
        }
    }

    #[test]
    fn zoomed_out_priority() {
        use Category::{Oscillator, Other, Ship, Still};
        // Both cells fall in pixel (4, 4); either may be visited first.
        for (low, high) in [
            (Still, Oscillator),
            (Oscillator, Ship),
            (Ship, Other),
            (Still, Other),
        ] {
            for (first, second) in [(low, high), (high, low)] {
                let cells = [((0, 0), Some(first)), ((1, 0), Some(second))];
                let p = picture(&cells, view(0.25), 8, 8);
                assert_eq!(p[4 * 8 + 4], colour(Some(high)), "{first:?} {second:?}");
                assert_eq!(p.iter().filter(|&&q| q != BLACK).count(), 1);
            }
        }
    }

    #[test]
    fn cells_outside_view_ignored() {
        let cells = [(100, 0), (0, -100), (-3, 0), (0, 2), (1_000_000, 1_000_000)]
            .map(|c| (c, Some(Category::Still)));
        let p = picture(&cells, view(4.0), 16, 12);
        assert!(p.iter().all(|&q| q == BLACK));
    }

    #[test]
    fn cell_cut_by_the_edge_is_clipped() {
        // Cell (-2, -2) reaches 2 px past the top and left of the picture.
        let p = picture(&[((-2, -2), None)], view(4.0), 12, 12);
        let painted: Vec<usize> = (0..p.len()).filter(|&i| p[i] != BLACK).collect();
        assert_eq!(painted, [0, 1, 12, 13]);
    }

    #[test]
    fn unclassified_is_white() {
        let p = picture(&[((0, 0), None)], view(4.0), 16, 12);
        assert_eq!(p.iter().filter(|&&q| q == WHITE).count(), 16);
        assert_eq!(p.iter().filter(|&&q| q == BLACK).count(), 16 * 12 - 16);
    }

    const W: usize = 200;
    const H: usize = 160;

    /// The picture by looking every cell up, checked to equal the one painted
    /// object by object.
    fn same_pictures(u: &Universe, c: &Classifier, view: View) -> Vec<[u8; 4]> {
        // Filled with rubbish, so that unpainted pixels are noticed.
        let mut looked_up = vec![7; W * H * 4];
        render(
            u,
            &|cell| Some(c.category_at(cell)),
            &view,
            W,
            H,
            &mut looked_up,
        );
        let mut classified = vec![7; W * H * 4];
        render_classified(u, c, &view, W, H, &mut classified);
        let looked_up = looked_up.as_chunks::<4>().0;
        let classified = classified.as_chunks::<4>().0;
        let differs = looked_up.iter().zip(classified).position(|(a, b)| a != b);
        assert_eq!(
            differs,
            None,
            "first differing pixel, at generation {} and {} px per cell",
            u.generation(),
            view.px_per_cell
        );
        classified.to_vec()
    }

    #[test]
    fn classified_picture_equals_the_looked_up_one() {
        for seed in 0..5 {
            let cells = generate(&SoupSpec {
                kind: SoupKind {
                    template: Template::Rect {
                        m: 64,
                        n: 64,
                        p: 0.5,
                    },
                    symmetry: Symmetry::None,
                },
                seed,
            });
            let index = PatternIndex::new(&Catalogue::etalon());
            let mut sim = Simulation::new(&cells, index, EVICT_DELAY);
            for generation in [0, 1, 30, 300] {
                while sim.universe.generation() < generation && sim.outcome().is_none() {
                    sim.step();
                }
                for px_per_cell in [0.4, 1.0, 3.0] {
                    same_pictures(&sim.universe, &sim.classifier, view(px_per_cell));
                }
            }
        }
    }

    /// A block at (61, 20) and a blinker at (40, 20), run until both sleep.
    fn sleepers() -> (Universe, Classifier) {
        let block = [(61, 20), (62, 20), (61, 21), (62, 21)];
        let blinker = [(40, 20), (41, 20), (42, 20)];
        let mut u = Universe::from_cells(block.into_iter().chain(blinker));
        let index = PatternIndex::new(&Catalogue::etalon());
        let mut c = Classifier::new(index, EVICT_DELAY);
        c.observe(&mut u);
        for _ in 0..80 {
            u.step();
            c.observe(&mut u);
        }
        assert_eq!(c.asleep_count(), 2);
        (u, c)
    }

    #[test]
    fn sleeping_objects_are_painted_like_the_others() {
        let (u, c) = sleepers();
        for px_per_cell in [0.4, 1.0, 3.0] {
            let view = View {
                centre: (50.0, 20.0),
                px_per_cell,
            };
            let p = same_pictures(&u, &c, view);
            assert!(p.contains(&YELLOW), "{px_per_cell}");
            assert!(p.contains(&GREEN), "{px_per_cell}");
        }
    }

    #[test]
    fn a_partly_visible_object_is_painted_where_it_shows() {
        let (u, c) = sleepers();
        // Shows x >= 62: one column of the block.
        let view = View {
            centre: (162.0, 20.0),
            px_per_cell: 1.0,
        };
        let p = same_pictures(&u, &c, view);
        assert_eq!(p.iter().filter(|&&q| q == YELLOW).count(), 2);
    }
}
