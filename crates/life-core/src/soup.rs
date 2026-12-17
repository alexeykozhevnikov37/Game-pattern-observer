//! Soup definitions and their deterministic generation.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::Cell;
use crate::rng::SplitMix64;

/// The shape of a soup and how it is filled. Every box is centred on the origin.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Template {
    /// An `m` wide, `n` high rectangle, each cell alive with probability `p`.
    Rect { m: u32, n: u32, p: f64 },
    /// A disc of radius `r`, each cell alive with probability `p`.
    Circle { r: u32, p: f64 },
    /// A disc whose probability falls linearly from `p` at the centre to 0 at the rim.
    Gradient { r: u32, p: f64 },
    /// `count` random horizontal or vertical segments in an `m` by `n` rectangle.
    Lines { m: u32, n: u32, count: u32 },
}

/// The symmetry imposed on a soup after generation.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Symmetry {
    None,
    /// Mirrored across the horizontal midline.
    Horizontal,
    /// Mirrored across the main diagonal.
    Diagonal,
    /// Rotated by a half turn about the centre.
    Centre,
    /// Mirrored across both midlines.
    TwoAxes,
}

/// A family of soups: everything but the seed.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SoupKind {
    pub template: Template,
    pub symmetry: Symmetry,
}

/// One particular soup.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SoupSpec {
    pub kind: SoupKind,
    pub seed: u64,
}

/// Largest rectangle side.
pub const MAX_SIDE: u32 = 8000;
/// Largest disc radius.
pub const MAX_RADIUS: u32 = 4000;
/// Largest number of lines.
pub const MAX_LINES: u32 = 20_000;

/// Checks the parameters of `kind`; the message starts with the offending one.
pub fn validate(kind: &SoupKind) -> Result<(), String> {
    let size = |name: &str, value: u32, max: u32| {
        if (1..=max).contains(&value) {
            Ok(())
        } else {
            Err(format!("{name} must be between 1 and {max} (got {value})"))
        }
    };
    let probability = |p: f64| {
        // NaN is in no range, so it is rejected here too.
        if (0.0..=1.0).contains(&p) {
            Ok(())
        } else {
            Err(format!("p must be between 0 and 1 (got {p})"))
        }
    };
    let diagonal_needs_square = |m: u32, n: u32| {
        if kind.symmetry == Symmetry::Diagonal && m != n {
            Err(format!(
                "m and n must be equal for diagonal symmetry (got {m} and {n})"
            ))
        } else {
            Ok(())
        }
    };
    match kind.template {
        Template::Rect { m, n, p } => {
            size("m", m, MAX_SIDE)?;
            size("n", n, MAX_SIDE)?;
            probability(p)?;
            diagonal_needs_square(m, n)
        }
        Template::Circle { r, p } | Template::Gradient { r, p } => {
            size("r", r, MAX_RADIUS)?;
            probability(p)
        }
        Template::Lines { m, n, count } => {
            size("m", m, MAX_SIDE)?;
            size("n", n, MAX_SIDE)?;
            if count > MAX_LINES {
                return Err(format!("count must be at most {MAX_LINES} (got {count})"));
            }
            diagonal_needs_square(m, n)
        }
    }
}

/// The rectangle a template is generated in: top-left corner and size.
#[derive(Clone, Copy)]
struct Frame {
    x0: i32,
    y0: i32,
    w: i32,
    h: i32,
}

impl Frame {
    fn centred(m: u32, n: u32) -> Frame {
        let (w, h) = (m as i32, n as i32);
        Frame {
            x0: -(w / 2),
            y0: -(h / 2),
            w,
            h,
        }
    }

    /// The box around a disc of radius `r`.
    fn around_disc(r: u32) -> Frame {
        let r = r as i32;
        Frame {
            x0: -r,
            y0: -r,
            w: 2 * r + 1,
            h: 2 * r + 1,
        }
    }

    /// All cells of the box, row by row.
    fn cells(self) -> impl Iterator<Item = Cell> {
        (self.y0..self.y0 + self.h)
            .flat_map(move |y| (self.x0..self.x0 + self.w).map(move |x| (x, y)))
    }
}

/// The live cells of a soup, sorted.
///
/// # Panics
///
/// Panics if [`validate`] rejects `spec.kind`.
pub fn generate(spec: &SoupSpec) -> Vec<Cell> {
    if let Err(message) = validate(&spec.kind) {
        panic!("invalid soup: {message}");
    }
    let mut rng = SplitMix64::new(spec.seed);
    let (frame, mut cells) = match spec.kind.template {
        Template::Rect { m, n, p } => {
            let frame = Frame::centred(m, n);
            let cells = frame.cells().filter(|_| rng.next_f64() < p).collect();
            (frame, cells)
        }
        Template::Circle { r, p } => disc(r, &mut rng, |_| p),
        Template::Gradient { r, p } => {
            disc(r, &mut rng, |distance| p * (1.0 - distance / f64::from(r)))
        }
        Template::Lines { m, n, count } => {
            let frame = Frame::centred(m, n);
            (frame, lines(frame, count, &mut rng))
        }
    };
    symmetrise(&mut cells, frame, spec.kind.symmetry);
    cells.sort_unstable();
    cells.dedup();
    cells
}

/// Fills a disc; `chance` maps a cell's distance from the centre to its probability.
/// Cells outside the disc consume no random number.
fn disc(r: u32, rng: &mut SplitMix64, chance: impl Fn(f64) -> f64) -> (Frame, Vec<Cell>) {
    let frame = Frame::around_disc(r);
    let r2 = (r as i32).pow(2);
    let cells = frame
        .cells()
        .filter(|&(x, y)| {
            let d2 = x * x + y * y;
            d2 <= r2 && rng.next_f64() < chance(f64::from(d2).sqrt())
        })
        .collect();
    (frame, cells)
}

/// Draws `count` horizontal or vertical segments inside `frame`.
fn lines(frame: Frame, count: u32, rng: &mut SplitMix64) -> Vec<Cell> {
    let mut cells = BTreeSet::new();
    let (w, h) = (frame.w as u32, frame.h as u32);
    for _ in 0..count {
        let horizontal = rng.below(2) == 0;
        // The side the segment runs along, then the one it lies across.
        let (along, across) = if horizontal { (w, h) } else { (h, w) };
        let fixed = rng.below(across) as i32;
        let (a, b) = (rng.below(along) as i32, rng.below(along) as i32);
        cells.extend((a.min(b)..=a.max(b)).map(|i| {
            let (x, y) = if horizontal { (i, fixed) } else { (fixed, i) };
            (frame.x0 + x, frame.y0 + y)
        }));
    }
    cells.into_iter().collect()
}

/// Keeps the generating part of the box and adds its mirror images.
/// The result may repeat cells that lie on an axis.
fn symmetrise(cells: &mut Vec<Cell>, frame: Frame, symmetry: Symmetry) {
    if symmetry == Symmetry::None {
        return;
    }
    let Frame { x0, y0, w, h } = frame;
    // Half sides, rounded up so that the middle column or row is included.
    let (half_w, half_h) = ((w + 1) / 2, (h + 1) / 2);
    let mut out = Vec::new();
    for &(x, y) in cells.iter() {
        let (i, j) = (x - x0, y - y0);
        let kept = match symmetry {
            Symmetry::None => true,
            Symmetry::Horizontal => j < half_h,
            Symmetry::Diagonal => i >= j,
            // With h odd, only the first half of the middle row is kept.
            Symmetry::Centre => j < h / 2 || (j < half_h && i < half_w),
            Symmetry::TwoAxes => i < half_w && j < half_h,
        };
        if !kept {
            continue;
        }
        let mut put = |i: i32, j: i32| out.push((x0 + i, y0 + j));
        put(i, j);
        match symmetry {
            Symmetry::None => {}
            Symmetry::Horizontal => put(i, h - 1 - j),
            Symmetry::Diagonal => put(j, i),
            Symmetry::Centre => put(w - 1 - i, h - 1 - j),
            Symmetry::TwoAxes => {
                put(w - 1 - i, j);
                put(i, h - 1 - j);
                put(w - 1 - i, h - 1 - j);
            }
        }
    }
    *cells = out;
}

impl SoupKind {
    /// The number of cells a soup of this kind is drawn in, alive or not: the
    /// rectangle, or the cells of the disc.
    pub fn area(&self) -> u64 {
        match self.template {
            Template::Rect { m, n, .. } | Template::Lines { m, n, .. } => {
                u64::from(m) * u64::from(n)
            }
            Template::Circle { r, .. } | Template::Gradient { r, .. } => {
                let r = u64::from(r);
                // The middle row, then the rows above and below it.
                let row = |y: u64| 2 * (r * r - y * y).isqrt() + 1;
                row(0) + 2 * (1..=r).map(row).sum::<u64>()
            }
        }
    }

    /// A short name for the kind, usable in file names.
    pub fn slug(&self) -> String {
        let template = match self.template {
            Template::Rect { m, n, p } => format!("rect-{m}x{n}-p{p}"),
            Template::Circle { r, p } => format!("circle-r{r}-p{p}"),
            Template::Gradient { r, p } => format!("gradient-r{r}-p{p}"),
            Template::Lines { m, n, count } => format!("straight-lines-{m}x{n}-c{count}"),
        };
        let symmetry = match self.symmetry {
            Symmetry::None => "none",
            Symmetry::Horizontal => "horizontal",
            Symmetry::Diagonal => "diagonal",
            Symmetry::Centre => "centre",
            Symmetry::TwoAxes => "two_axes",
        };
        format!("{template}-{symmetry}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rect;
    use crate::shape::bbox;
    use std::collections::HashSet;

    fn soup(template: Template, symmetry: Symmetry, seed: u64) -> Vec<Cell> {
        generate(&SoupSpec {
            kind: SoupKind { template, symmetry },
            seed,
        })
    }

    fn rect(m: u32, n: u32, p: f64) -> Template {
        Template::Rect { m, n, p }
    }

    fn dist2((x, y): Cell) -> i32 {
        x * x + y * y
    }

    #[test]
    fn same_spec_same_cells() {
        let a = soup(rect(16, 16, 0.5), Symmetry::None, 42);
        assert_eq!(a, soup(rect(16, 16, 0.5), Symmetry::None, 42));
        assert_ne!(a, soup(rect(16, 16, 0.5), Symmetry::None, 43));
        assert!(a.is_sorted());
    }

    #[test]
    fn golden_rect_soup() {
        // Recorded once. A change here breaks every saved soup definition.
        let golden: Vec<Cell> = vec![
            (-4, -3),
            (-4, -1),
            (-4, 0),
            (-3, -1),
            (-3, 0),
            (-3, 3),
            (-2, -3),
            (-2, 0),
            (-2, 1),
            (-2, 2),
            (-1, -4),
            (-1, 2),
            (0, -4),
            (0, -3),
            (0, -2),
            (0, -1),
            (0, 2),
            (1, -2),
            (1, 3),
            (2, -3),
            (2, -2),
            (2, 1),
            (2, 2),
            (3, -3),
            (3, -2),
            (3, 1),
            (3, 2),
        ];
        assert_eq!(soup(rect(8, 8, 0.5), Symmetry::None, 1), golden);
    }

    // Recorded once, like `golden_rect_soup`.
    #[test]
    fn golden_circle_soup() {
        let golden: Vec<Cell> = vec![
            (-2, 0),
            (-2, 2),
            (-1, 2),
            (0, -2),
            (0, -1),
            (0, 0),
            (0, 1),
            (0, 2),
            (0, 3),
            (1, -2),
            (1, 0),
            (1, 1),
            (2, -1),
            (2, 1),
        ];
        assert_eq!(
            soup(Template::Circle { r: 3, p: 0.5 }, Symmetry::None, 1),
            golden
        );
    }

    #[test]
    fn golden_gradient_soup() {
        let golden: Vec<Cell> = vec![
            (-3, 0),
            (-1, -2),
            (-1, -1),
            (-1, 0),
            (0, 0),
            (0, 1),
            (1, 0),
            (1, 1),
            (2, 1),
        ];
        assert_eq!(
            soup(Template::Gradient { r: 4, p: 0.8 }, Symmetry::None, 1),
            golden
        );
    }

    #[test]
    fn golden_lines_soup() {
        let lines = Template::Lines {
            m: 8,
            n: 6,
            count: 2,
        };
        let golden: Vec<Cell> = vec![(0, 1), (1, -1), (1, 0), (1, 1), (1, 2), (2, 1), (3, 1)];
        assert_eq!(soup(lines, Symmetry::None, 1), golden);
    }

    #[test]
    fn golden_centre_symmetric_soup() {
        // Even width and odd height: the middle row maps onto itself.
        let golden: Vec<Cell> = vec![
            (-3, 0),
            (-2, 1),
            (-2, 2),
            (-1, -1),
            (-1, 0),
            (-1, 2),
            (0, -2),
            (0, 0),
            (0, 1),
            (1, -2),
            (1, -1),
            (2, 0),
        ];
        assert_eq!(soup(rect(6, 5, 0.5), Symmetry::Centre, 1), golden);
    }

    #[test]
    fn rect_centred_and_bounded() {
        let cells = soup(rect(16, 10, 1.0), Symmetry::None, 1);
        assert_eq!(cells.len(), 160);
        let expected = Rect {
            x0: -8,
            y0: -5,
            x1: 7,
            y1: 4,
        };
        assert_eq!(bbox(&cells), Some(expected));
    }

    #[test]
    fn density_close_to_p() {
        let population = soup(rect(200, 200, 0.3), Symmetry::None, 1).len();
        assert!(population.abs_diff(12_000) <= 600, "{population}");
    }

    #[test]
    fn circle_within_radius() {
        let cells = soup(Template::Circle { r: 20, p: 1.0 }, Symmetry::None, 1);
        assert!(cells.iter().all(|&c| dist2(c) <= 400));
        // Number of lattice points in the disc of radius 20.
        assert_eq!(cells.len(), 1257);
    }

    #[test]
    fn gradient_denser_at_centre() {
        let cells = soup(Template::Gradient { r: 40, p: 0.9 }, Symmetry::None, 1);
        assert!(cells.iter().all(|&c| dist2(c) <= 1600));
        let density = |inside: &dyn Fn(i32) -> bool| {
            let area = (-40..=40)
                .flat_map(|y| (-40..=40).map(move |x| (x, y)))
                .filter(|&c| inside(dist2(c)))
                .count();
            let live = cells.iter().filter(|&&c| inside(dist2(c))).count();
            live as f64 / area as f64
        };
        let centre = density(&|d| d <= 100);
        let rim = density(&|d| d > 900 && d <= 1600);
        assert!(centre > rim, "centre {centre}, rim {rim}");
    }

    #[test]
    fn lines_one_line_is_connected() {
        let template = Template::Lines {
            m: 50,
            n: 50,
            count: 1,
        };
        let area = Rect {
            x0: -25,
            y0: -25,
            x1: 24,
            y1: 24,
        };
        for seed in 0..20 {
            let cells = soup(template.clone(), Symmetry::None, seed);
            assert!(!cells.is_empty());
            assert!(cells.iter().all(|&c| area.contains(c)));
            let mut left: HashSet<Cell> = cells.iter().copied().collect();
            left.remove(&cells[0]);
            let mut todo = vec![cells[0]];
            while let Some((x, y)) = todo.pop() {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        if left.remove(&(x + dx, y + dy)) {
                            todo.push((x + dx, y + dy));
                        }
                    }
                }
            }
            assert!(left.is_empty(), "seed {seed}: {cells:?}");
        }
    }

    #[test]
    fn lines_zero_count_is_empty() {
        let template = Template::Lines {
            m: 50,
            n: 50,
            count: 0,
        };
        assert!(soup(template, Symmetry::None, 1).is_empty());
    }

    #[test]
    fn lines_are_horizontal_or_vertical() {
        let template = Template::Lines {
            m: 50,
            n: 40,
            count: 1,
        };
        let (mut across, mut down) = (false, false);
        for seed in 0..40 {
            let b = bbox(&soup(template.clone(), Symmetry::None, seed)).unwrap();
            assert!(b.x0 == b.x1 || b.y0 == b.y1, "seed {seed}: {b:?}");
            across |= b.width() > 1;
            down |= b.height() > 1;
        }
        assert!(across && down, "across {across}, down {down}");
    }

    #[test]
    fn symmetries_hold() {
        for side in [17u32, 16] {
            // The box is x0..=x0 + side - 1 on both axes.
            let x0 = -((side / 2) as i32);
            let far = 2 * x0 + side as i32 - 1;
            for symmetry in [
                Symmetry::Horizontal,
                Symmetry::Diagonal,
                Symmetry::Centre,
                Symmetry::TwoAxes,
            ] {
                let cells = soup(rect(side, side, 0.5), symmetry, 3);
                assert!(!cells.is_empty());
                let set: HashSet<Cell> = cells.iter().copied().collect();
                assert_eq!(set.len(), cells.len(), "{symmetry:?} {side}: repeats");
                let images: &[fn(Cell, i32) -> Cell] = match symmetry {
                    Symmetry::None => &[],
                    Symmetry::Horizontal => &[|(x, y), far| (x, far - y)],
                    Symmetry::Diagonal => &[|(x, y), _| (y, x)],
                    Symmetry::Centre => &[|(x, y), far| (far - x, far - y)],
                    Symmetry::TwoAxes => &[|(x, y), far| (x, far - y), |(x, y), far| (far - x, y)],
                };
                for image in images {
                    let mirrored: HashSet<Cell> = set.iter().map(|&c| image(c, far)).collect();
                    assert_eq!(mirrored, set, "{symmetry:?} {side}");
                }
            }
        }
    }

    #[test]
    fn symmetry_keeps_density_of_generated_part() {
        let cells = soup(rect(100, 100, 0.4), Symmetry::Horizontal, 1);
        let top = cells.iter().filter(|c| c.1 < 0).count();
        assert!(top.abs_diff(2000) <= 150, "{top}");
    }

    #[test]
    fn validate_rejects() {
        let lines = |m, n, count| Template::Lines { m, n, count };
        let circle = |r, p| Template::Circle { r, p };
        let gradient = |r, p| Template::Gradient { r, p };
        let none = Symmetry::None;
        let bad = [
            (rect(10, 10, 1.5), none, "p"),
            (rect(10, 10, -0.1), none, "p"),
            (rect(10, 10, f64::NAN), none, "p"),
            (circle(10, f64::INFINITY), none, "p"),
            (gradient(10, 1.5), none, "p"),
            (rect(0, 10, 0.5), none, "m"),
            (rect(8001, 10, 0.5), none, "m"),
            (rect(10, 0, 0.5), none, "n"),
            (lines(10, 8001, 1), none, "n"),
            (circle(0, 0.5), none, "r"),
            (circle(4001, 0.5), none, "r"),
            (gradient(4001, 0.5), none, "r"),
            (lines(10, 10, 20_001), none, "count"),
            (rect(10, 12, 0.5), Symmetry::Diagonal, "m"),
            (lines(10, 12, 1), Symmetry::Diagonal, "m"),
        ];
        for (template, symmetry, name) in bad {
            let kind = SoupKind { template, symmetry };
            let message = validate(&kind).expect_err(&format!("{kind:?}"));
            assert!(
                message.starts_with(&format!("{name} ")),
                "{kind:?}: {message}"
            );
        }
        for template in [
            rect(1, 8000, 0.0),
            circle(4000, 1.0),
            lines(8000, 8000, 20_000),
        ] {
            let kind = SoupKind {
                template,
                symmetry: none,
            };
            assert_eq!(validate(&kind), Ok(()));
        }
    }

    #[test]
    fn area_is_every_cell_that_could_be_alive() {
        let area = |template, symmetry| SoupKind { template, symmetry }.area();
        assert_eq!(area(rect(100, 50, 0.5), Symmetry::None), 5000);
        assert_eq!(area(rect(100, 50, 0.0), Symmetry::TwoAxes), 5000);
        let lines = Template::Lines {
            m: 64,
            n: 32,
            count: 1,
        };
        assert_eq!(area(lines, Symmetry::None), 2048);
        // A disc is its own cells, not the box around it.
        for r in [1, 2, 3, 20, 57] {
            let full = soup(Template::Circle { r, p: 1.0 }, Symmetry::None, 1).len() as u64;
            assert_eq!(area(Template::Circle { r, p: 0.3 }, Symmetry::None), full);
            assert_eq!(area(Template::Gradient { r, p: 0.3 }, Symmetry::None), full);
        }
    }

    #[test]
    fn slug_examples() {
        let slug = |template, symmetry| SoupKind { template, symmetry }.slug();
        assert_eq!(
            slug(rect(16, 16, 0.5), Symmetry::None),
            "rect-16x16-p0.5-none"
        );
        assert_eq!(
            slug(Template::Circle { r: 20, p: 0.3 }, Symmetry::Centre),
            "circle-r20-p0.3-centre"
        );
        assert_eq!(
            slug(Template::Gradient { r: 20, p: 0.9 }, Symmetry::TwoAxes),
            "gradient-r20-p0.9-two_axes"
        );
        let lines = Template::Lines {
            m: 64,
            n: 64,
            count: 12,
        };
        assert_eq!(
            slug(lines, Symmetry::Diagonal),
            "straight-lines-64x64-c12-diagonal"
        );
    }
}
