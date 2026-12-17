//! The statistics panel: generation, history graph, counts and pattern list.

use eframe::egui;
use life_core::classifier::Counts;
use life_core::pattern::PatternKey;
use life_core::sim::Outcome;

use crate::graph::{self, GraphLayout, History};
use crate::render::{self, colour};
use crate::worker::{Frame, RankRow};

/// Height of the history graph.
pub const GRAPH_HEIGHT: f32 = 160.0;

/// What the panel was asked for.
#[derive(Clone, PartialEq, Debug)]
pub enum PanelEvent {
    None,
    /// A row of the pattern list was clicked.
    PickPattern(PatternKey),
}

/// The colours of the five numbers of a history row, total first.
const LINES: [[u8; 4]; 5] = [
    render::WHITE,
    render::YELLOW,
    render::GREEN,
    render::BLUE,
    render::RED,
];

pub fn show(
    ui: &mut egui::Ui,
    frame: Option<&Frame>,
    history: &History,
    finished: Option<Outcome>,
) -> PanelEvent {
    let generation = frame.map_or(0, |f| f.generation);
    ui.label(format!("Generation {generation}"));
    history_graph(ui, history);
    counts(ui, frame.map(|f| f.counts).unwrap_or_default());
    ui.separator();
    evicted_ships(ui, frame.map_or(&[], |f| &f.evicted));
    if finished == Some(Outcome::StepLimit) {
        ui.label("Ended on the step limit");
    }
    ui.separator();
    pattern_list(ui, frame.map_or(&[], |f| &f.ranked))
}

fn history_graph(ui: &mut egui::Ui, history: &History) {
    let l = graph::layout(history.rows.len(), ui.available_width());
    ui.scope(|ui| {
        // A scroll bar that takes its own room, so that it is seen.
        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        let output = egui::ScrollArea::horizontal()
            .id_salt("history graph")
            .stick_to_right(true)
            .content_margin(egui::Margin::ZERO)
            .show_viewport(ui, |ui, viewport| {
                let size = egui::vec2(l.content_width, GRAPH_HEIGHT);
                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                plot(ui.painter(), rect, history, &l, viewport);
                viewport.min.x
            });
        // The area moves to the newest tick only after drawing: without one
        // more frame the last ticks of a run that stops would stay unseen.
        if (output.state.unclamped_offset().x - output.inner).abs() > 0.5 {
            ui.ctx().request_repaint();
        }
    });
}

/// Draws the graph into `rect`, the whole content, of which `viewport` (from
/// the content's top left) shows.
fn plot(
    painter: &egui::Painter,
    rect: egui::Rect,
    history: &History,
    l: &GraphLayout,
    viewport: egui::Rect,
) {
    painter.rect_filled(rect, 0.0, color32(render::BLACK));
    let Some(newest) = history.rows.len().checked_sub(1) else {
        return;
    };
    let (first, last) = if l.scrollable {
        let first = (viewport.min.x / l.px_per_tick).floor().max(0.0) as usize;
        let last = (viewport.max.x / l.px_per_tick).ceil().max(0.0) as usize;
        (first.min(newest), last.min(newest))
    } else {
        (0, newest)
    };
    let visible = &history.rows[first..=last];
    let left = rect.left() + first as f32 * l.px_per_tick;
    // Room for the lines at zero and at the maximum.
    let area = rect.shrink2(egui::vec2(0.0, 1.0));
    let mut series = Vec::with_capacity(visible.len());
    for (column, line) in LINES.into_iter().enumerate() {
        series.clear();
        series.extend(visible.iter().map(|row| row[column]));
        let end = series.len() - 1;
        let points = graph::polyline(&series, history.y_max(), l, area.height(), 0, end)
            .into_iter()
            .map(|(x, y)| egui::pos2(left + x, area.top() + y))
            .collect();
        let stroke = egui::Stroke::new(1.0, color32(line));
        painter.add(egui::Shape::line(points, stroke));
    }
}

fn counts(ui: &mut egui::Ui, counts: Counts) {
    let lines = [
        ("Still life", counts.still),
        ("Oscillator", counts.oscillator),
        ("Ship", counts.ship),
        ("Other", counts.other),
        ("Total", counts.total()),
    ];
    // The swatches are those of the graph, where the total is the white line.
    let swatches = LINES.into_iter().cycle().skip(1);
    egui::Grid::new("counts").show(ui, |ui| {
        for ((name, count), colour) in lines.into_iter().zip(swatches) {
            let (rect, _) = ui.allocate_exact_size(SWATCH, egui::Sense::hover());
            ui.painter().rect_filled(rect, 0.0, color32(colour));
            ui.label(name);
            ui.label(count.to_string());
            ui.end_row();
        }
    });
}

fn evicted_ships(ui: &mut egui::Ui, evicted: &[(String, u64)]) {
    let total: u64 = evicted.iter().map(|(_, n)| n).sum();
    ui.label(format!("Evicted ships: {total}"));
    let mut by_name: Vec<_> = evicted.iter().collect();
    by_name.sort();
    for (name, count) in by_name {
        ui.label(format!("{count} \u{d7} {name}"));
    }
}

/// The columns of the pattern list, from the left of a row: where the two
/// counts end and the name starts.
const CURRENT_END: f32 = 52.0;
const TOTAL_END: f32 = 104.0;
const NAME_START: f32 = 126.0;

/// The ranked patterns under their headings. Only the rows in sight are laid
/// out.
fn pattern_list(ui: &mut egui::Ui, rows: &[RankRow]) -> PanelEvent {
    let mut event = PanelEvent::None;
    let height = ui.spacing().interact_size.y;
    let size = egui::vec2(ui.available_width(), height);
    let (headings, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    text_ending_at(ui, headings, CURRENT_END, "Current".to_owned());
    text_ending_at(ui, headings, TOTAL_END, "Total".to_owned());
    egui::ScrollArea::vertical()
        .id_salt("pattern list")
        .auto_shrink(false)
        .show_rows(ui, height, rows.len(), |ui, visible| {
            for row in &rows[visible] {
                if pattern_row(ui, row, height).clicked() {
                    event = PanelEvent::PickPattern(row.key.clone());
                }
            }
        });
    event
}

/// Paints `text` in a row of the pattern list, ending at `end` from its left.
fn text_ending_at(ui: &egui::Ui, row: egui::Rect, end: f32, text: String) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let ink = ui.visuals().text_color();
    let galley = ui.painter().layout_no_wrap(text, font, ink);
    let size = galley.size();
    let at = egui::pos2(row.left() + end - size.x, row.center().y - size.y / 2.0);
    ui.painter().galley(at, galley, ink);
}

/// Both counts, colour swatch and name, clickable as one; unknown names are
/// italic.
fn pattern_row(ui: &mut egui::Ui, row: &RankRow, height: f32) -> egui::Response {
    let size = egui::vec2(ui.available_width(), height);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &row.name));
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(rect, 2.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    text_ending_at(ui, rect, CURRENT_END, row.current.to_string());
    text_ending_at(ui, rect, TOTAL_END, row.total.to_string());
    let centre = egui::pos2(rect.left() + TOTAL_END + 11.0, rect.center().y);
    let swatch = egui::Rect::from_center_size(centre, SWATCH);
    painter.rect_filled(swatch, 0.0, color32(colour(Some(row.category))));
    let ink = ui.visuals().text_color();
    let format = egui::TextFormat {
        font_id: egui::TextStyle::Body.resolve(ui.style()),
        color: ink,
        italics: !row.known,
        ..Default::default()
    };
    let name = egui::text::LayoutJob::single_section(row.name.clone(), format);
    let name = painter.layout_job(name);
    let top = rect.center().y - name.size().y / 2.0;
    painter.galley(egui::pos2(rect.left() + NAME_START, top), name, ink);
    response
}

/// Size of a category's colour swatch.
const SWATCH: egui::Vec2 = egui::Vec2::splat(10.0);

fn color32([r, g, b, a]: [u8; 4]) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(r, g, b, a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Pos2, RawInput, Shape, Vec2};
    use life_core::pattern::Category;

    const WIDTH: f32 = 300.0;
    const HEIGHT: f32 = 700.0;

    fn row(
        rle: &str,
        name: &str,
        known: bool,
        category: Category,
        current: u64,
        total: u64,
    ) -> RankRow {
        RankRow {
            key: PatternKey::from_rle(rle).unwrap(),
            name: name.into(),
            known,
            category,
            current,
            total,
        }
    }

    fn frame() -> Frame {
        Frame {
            rgba: Vec::new(),
            size: (0, 0),
            generation: 1234,
            counts: Counts {
                still: 40,
                oscillator: 30,
                ship: 5,
                other: 2,
            },
            bounds: None,
            // In the order of the pattern keys, not of the names.
            evicted: vec![("lwss".into(), 2), ("glider".into(), 3)],
            ranked: vec![
                row("2o$2o!", "block", true, Category::Still, 17, 23),
                row("3o!", "unknown osc-p2-3", false, Category::Oscillator, 4, 9),
            ],
            hover: Vec::new(),
            history_from: 0,
            history: Vec::new(),
            outcome: None,
            can_step_back: false,
        }
    }

    fn history(ticks: u64) -> History {
        let rows: Vec<[u64; 5]> = (0..ticks).map(|_| [100, 40, 30, 20, 10]).collect();
        let mut h = History::default();
        h.extend(0, &rows);
        h
    }

    /// What one UI frame of the panel painted and answered.
    struct Painted {
        shapes: Vec<egui::epaint::ClippedShape>,
        event: PanelEvent,
        repaint: bool,
    }

    impl Painted {
        /// The painted texts, top to bottom, with where they are.
        fn texts(&self) -> Vec<(String, Pos2, bool)> {
            let mut texts: Vec<_> = self
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Text(t) => Some((
                        t.galley.text().to_string(),
                        t.pos,
                        t.galley.job.sections.iter().any(|s| s.format.italics),
                    )),
                    _ => None,
                })
                .collect();
            texts.sort_by(|a, b| a.1.y.total_cmp(&b.1.y).then(a.1.x.total_cmp(&b.1.x)));
            texts
        }

        fn find(&self, text: &str) -> Option<(Pos2, bool)> {
            self.texts()
                .into_iter()
                .find(|t| t.0 == text)
                .map(|t| (t.1, t.2))
        }

        fn at(&self, text: &str) -> Pos2 {
            self.find(text)
                .unwrap_or_else(|| panic!("no {text:?} in {:?}", self.texts()))
                .0
        }

        /// The visible part of the graph line of `colour`, if painted.
        fn line(&self, colour: [u8; 4]) -> Option<(Vec<Pos2>, egui::Rect)> {
            let wanted = egui::epaint::ColorMode::Solid(color32(colour));
            self.shapes.iter().find_map(|s| match &s.shape {
                Shape::Path(p) if p.stroke.color == wanted => Some((p.points.clone(), s.clip_rect)),
                _ => None,
            })
        }
    }

    struct Panel {
        ctx: egui::Context,
    }

    impl Panel {
        fn new() -> Panel {
            Panel {
                ctx: egui::Context::default(),
            }
        }

        fn run(
            &self,
            frame: Option<&Frame>,
            history: &History,
            finished: Option<Outcome>,
            events: Vec<egui::Event>,
        ) -> Painted {
            let input = RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(WIDTH, HEIGHT),
                )),
                events,
                ..Default::default()
            };
            let mut event = PanelEvent::None;
            let output = self.ctx.run_ui(input, |ui| {
                event = show(ui, frame, history, finished);
            });
            let repaint = output
                .viewport_output
                .values()
                .any(|v| v.repaint_delay.is_zero());
            let shapes = output.shapes.clone();
            output.drop_without_applying_deltas();
            Painted {
                shapes,
                event,
                repaint,
            }
        }

        /// Frames until the panel asks for no more.
        fn settle(&self, frame: Option<&Frame>, history: &History) -> Painted {
            for _ in 0..20 {
                let painted = self.run(frame, history, None, Vec::new());
                if !painted.repaint {
                    return painted;
                }
            }
            panic!("the panel repaints for ever");
        }
    }

    #[test]
    fn contents_top_to_bottom() {
        let f = frame();
        let painted = Panel::new().settle(Some(&f), &history(10));
        let order = [
            "Generation 1234",
            "Still life",
            "Oscillator",
            "Ship",
            "Other",
            "Total",
            "Evicted ships: 5",
            "3 \u{d7} glider",
            "2 \u{d7} lwss",
            "Current",
            "block",
            "unknown osc-p2-3",
        ];
        let heights: Vec<f32> = order.iter().map(|t| painted.at(t).y).collect();
        assert!(heights.is_sorted(), "{:?}", painted.texts());
        for number in ["40", "30", "5", "2", "77", "17", "4", "23", "9"] {
            assert!(painted.find(number).is_some(), "{number}");
        }
        assert_eq!(painted.find("Ended on the step limit"), None);
    }

    #[test]
    fn unknown_rows_are_italic() {
        let f = frame();
        let painted = Panel::new().settle(Some(&f), &history(10));
        assert!(!painted.find("block").unwrap().1);
        assert!(painted.find("unknown osc-p2-3").unwrap().1);
    }

    #[test]
    fn both_counts_stand_under_their_headings() {
        let f = frame();
        let painted = Panel::new().settle(Some(&f), &history(10));
        let headings = painted.at("Current").y;
        // "Total" is also a line of the cell counts, further up.
        let total = painted
            .texts()
            .into_iter()
            .find(|t| t.0 == "Total" && (t.1.y - headings).abs() < 1.0)
            .expect("a Total heading");
        assert!(painted.at("Current").x < total.1.x);
        for (current, all, name) in [("17", "23", "block"), ("4", "9", "unknown osc-p2-3")] {
            let (current, all, name) = (painted.at(current), painted.at(all), painted.at(name));
            assert!(headings < current.y);
            assert_eq!(current.y, all.y);
            assert!(current.x < total.1.x && total.1.x < all.x && all.x < name.x);
        }
    }

    #[test]
    fn large_counts_do_not_overlap() {
        let mut f = frame();
        f.ranked = vec![row(
            "2o$2o!",
            "block",
            true,
            Category::Still,
            123_456,
            654_321,
        )];
        let painted = Panel::new().settle(Some(&f), &history(10));
        let rect = |text: &str| {
            painted
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
                    _ => None,
                })
                .expect("painted")
        };
        assert!(rect("123456").left() >= 0.0);
        assert!(rect("123456").right() < rect("654321").left());
        assert!(rect("654321").right() < rect("block").left());
    }

    #[test]
    fn the_step_limit_is_said() {
        let f = frame();
        let panel = Panel::new();
        let h = history(10);
        panel.settle(Some(&f), &h);
        let limit = panel.run(Some(&f), &h, Some(Outcome::StepLimit), Vec::new());
        assert!(limit.find("Ended on the step limit").is_some());
        let settled = panel.run(Some(&f), &h, Some(Outcome::Settled), Vec::new());
        assert_eq!(settled.find("Ended on the step limit"), None);
    }

    #[test]
    fn empty_without_a_frame() {
        let painted = Panel::new().settle(None, &History::default());
        assert!(painted.find("Generation 0").is_some());
        assert!(painted.find("Evicted ships: 0").is_some());
        assert_eq!(painted.line(render::WHITE), None);
    }

    #[test]
    fn clicking_a_row_picks_its_pattern() {
        let f = frame();
        let panel = Panel::new();
        let h = history(10);
        let name = panel.settle(Some(&f), &h).at("unknown osc-p2-3");
        let pos = name + Vec2::new(5.0, 5.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let moved = vec![egui::Event::PointerMoved(pos)];
        assert_eq!(panel.run(Some(&f), &h, None, moved).event, PanelEvent::None);
        let down = panel.run(Some(&f), &h, None, vec![button(true)]);
        assert_eq!(down.event, PanelEvent::None);
        let up = panel.run(Some(&f), &h, None, vec![button(false)]);
        assert_eq!(up.event, PanelEvent::PickPattern(f.ranked[1].key.clone()));
    }

    #[test]
    fn a_long_list_lays_out_only_what_shows() {
        let mut f = frame();
        f.ranked = (0..5000)
            .map(|i| {
                row(
                    "2o$2o!",
                    &format!("pattern {i}"),
                    true,
                    Category::Still,
                    1,
                    1,
                )
            })
            .collect();
        let painted = Panel::new().settle(Some(&f), &history(10));
        let rows = painted
            .texts()
            .iter()
            .filter(|t| t.0.starts_with("pattern "))
            .count();
        assert!((1..40).contains(&rows), "{rows} rows");
        assert!(painted.find("pattern 0").is_some());
    }

    #[test]
    fn the_graph_has_a_line_per_category() {
        let painted = Panel::new().settle(None, &history(100));
        let height = |c| {
            let (points, _) = painted.line(c).expect("a line");
            assert_eq!(points.len(), 100);
            points[0].y
        };
        // Total on top, then still, oscillator, ship and other.
        let heights: Vec<f32> = LINES.into_iter().map(height).collect();
        assert!(heights.windows(2).all(|w| w[0] < w[1]), "{heights:?}");
        assert!(heights[4] - heights[0] < GRAPH_HEIGHT);
    }

    /// A history in which only the newest tick stands out.
    fn spiked(ticks: u64) -> History {
        let rows: Vec<[u64; 5]> = (0..ticks)
            .map(|t| [if t + 1 == ticks { 100 } else { 10 }, 0, 0, 0, 0])
            .collect();
        let mut h = History::default();
        h.extend(0, &rows);
        h
    }

    /// The newest tick is drawn, at the right edge of what shows.
    fn assert_follows(painted: &Painted) {
        let (points, clip) = painted.line(render::WHITE).expect("a line");
        let (first, last) = (points[0], points[points.len() - 1]);
        assert!(last.y < first.y - 50.0, "the newest tick is not drawn");
        assert!(
            (clip.max.x - last.x).abs() < 2.0,
            "{last:?} against {clip:?}"
        );
        // Only the visible ticks are drawn.
        assert!(points.len() <= graph::FIT_TICKS + 3, "{}", points.len());
        assert!(first.x >= clip.min.x - 2.0, "{first:?}");
    }

    #[test]
    fn a_long_history_is_followed_and_only_what_shows_is_drawn() {
        let panel = Panel::new();
        assert_follows(&panel.settle(None, &spiked(700)));
        // Far more at once, as at Instant, and then nothing more, as at the
        // end of a run: it still ends at the newest tick.
        assert_follows(&panel.settle(None, &spiked(50_000)));
    }

    #[test]
    fn the_graph_stays_where_the_user_scrolled() {
        // Heights that differ from tick to tick, so that a scroll shows.
        let uneven = |ticks: u64| {
            let rows: Vec<[u64; 5]> = (0..ticks).map(|t| [t % 97, 0, 0, 0, 0]).collect();
            let mut h = History::default();
            h.extend(0, &rows);
            h
        };
        let line = |p: &Painted| p.line(render::WHITE).expect("a line");
        let panel = Panel::new();
        let h = uneven(3000);
        let (followed, clip) = line(&panel.settle(None, &h));
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(400.0, 0.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        };
        // Over the graph, whose top is near the top of the panel.
        let over = egui::Event::PointerMoved(Pos2::new(clip.center().x, 90.0));
        panel.run(None, &h, None, vec![over, wheel]);
        for _ in 0..60 {
            panel.run(None, &h, None, Vec::new());
        }
        let (back, _) = line(&panel.settle(None, &h));
        assert!(back != followed, "not scrolled");
        let (grown, _) = line(&panel.settle(None, &uneven(3200)));
        assert!(grown == back, "moved: {:?} {:?}", grown[0], back[0]);
    }
}
