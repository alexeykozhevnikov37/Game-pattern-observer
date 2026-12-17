//! The dialogs: new simulation, the pattern window with its chooser, and error
//! messages.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui;
use life_core::Cell;
use life_core::catalogue::{Catalogue, CatalogueError};
use life_core::pattern::{Category, Periodic};
use life_core::shape::bbox;
use life_core::soup::{SoupKind, SoupSpec, Symmetry, Template, generate, validate};

use crate::render::colour;

/// The templates in the order of `NewSimForm::template_kind`.
pub const TEMPLATES: [&str; 5] = ["Empty", "Rectangle", "Circle", "Gradient", "Lines"];

/// The template with no cells, for drawing on: it uses none of the fields.
pub const EMPTY_TEMPLATE: usize = 0;

/// The fields of the new simulation dialog, as typed.
#[derive(Clone, PartialEq, Debug)]
pub struct NewSimForm {
    pub template_kind: usize,
    pub m: String,
    pub n: String,
    pub r: String,
    pub p: String,
    pub count: String,
    pub symmetry: Symmetry,
    pub seed: String,
}

impl NewSimForm {
    /// An empty board; the other templates start from the fields here and a
    /// fresh random seed.
    pub fn with_random_seed() -> Self {
        NewSimForm {
            template_kind: EMPTY_TEMPLATE,
            m: "100".into(),
            n: "100".into(),
            r: "50".into(),
            p: "0.5".into(),
            count: "100".into(),
            symmetry: Symmetry::None,
            seed: random_seed().to_string(),
        }
    }

    /// Replaces the seed with a fresh random one.
    pub fn reseed(&mut self) {
        self.seed = random_seed().to_string();
    }

    /// The starting cells of the form, or the message of [`NewSimForm::parse`].
    pub fn cells(&self) -> Result<Vec<Cell>, String> {
        if self.template_kind == EMPTY_TEMPLATE {
            return Ok(Vec::new());
        }
        Ok(generate(&self.parse()?))
    }

    /// The soup of the form, or a message that starts with the offending field.
    pub fn parse(&self) -> Result<SoupSpec, String> {
        let template = match self.template_kind {
            1 => Template::Rect {
                m: whole("m", &self.m)?,
                n: whole("n", &self.n)?,
                p: probability(&self.p)?,
            },
            2 => Template::Circle {
                r: whole("r", &self.r)?,
                p: probability(&self.p)?,
            },
            3 => Template::Gradient {
                r: whole("r", &self.r)?,
                p: probability(&self.p)?,
            },
            _ => Template::Lines {
                m: whole("m", &self.m)?,
                n: whole("n", &self.n)?,
                count: whole("count", &self.count)?,
            },
        };
        let kind = SoupKind {
            template,
            symmetry: self.symmetry,
        };
        validate(&kind)?;
        let seed = self.seed.trim().parse().map_err(|_| {
            format!(
                "seed must be a whole number from 0 to {} (got \"{}\")",
                u64::MAX,
                self.seed
            )
        })?;
        Ok(SoupSpec { kind, seed })
    }
}

/// A field that holds a whole number; its range is checked by `validate`.
fn whole(name: &str, text: &str) -> Result<u32, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("{name} must be a whole number (got \"{text}\")"))
}

fn probability(text: &str) -> Result<f64, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("p must be a number (got \"{text}\")"))
}

/// A seed that differs from call to call; it need not be reproducible, since
/// the dialog shows it.
fn random_seed() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    // Every `RandomState` has its own keys, so two calls in the same
    // nanosecond still differ.
    RandomState::new().hash_one(nanos)
}

/// The symmetries offered, with their names.
const SYMMETRIES: [(Symmetry, &str); 5] = [
    (Symmetry::None, "None"),
    (Symmetry::Horizontal, "Horizontal"),
    (Symmetry::Diagonal, "Diagonal"),
    (Symmetry::Centre, "Centre (half turn)"),
    (Symmetry::TwoAxes, "Two axes"),
];

/// How a dialog was closed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Choice {
    Ok,
    Cancel,
}

/// Shows the new simulation dialog, with `error` under the fields; returns
/// the choice once the user makes one.
pub fn new_sim(ctx: &egui::Context, form: &mut NewSimForm, error: Option<&str>) -> Option<Choice> {
    let mut choice = None;
    let modal = egui::Modal::new(egui::Id::unique("new simulation")).show(ctx, |ui| {
        ui.heading("New simulation");
        egui::Grid::new("new simulation fields")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Template");
                let kind = form.template_kind.min(TEMPLATES.len() - 1);
                egui::ComboBox::from_id_salt("template")
                    .selected_text(TEMPLATES[kind])
                    .show_ui(ui, |ui| {
                        for (i, name) in TEMPLATES.iter().enumerate() {
                            ui.selectable_value(&mut form.template_kind, i, *name);
                        }
                    });
                ui.end_row();
                let fields: &mut [(&str, &mut String)] = match form.template_kind {
                    1 => &mut [
                        ("Width m", &mut form.m),
                        ("Height n", &mut form.n),
                        ("Density p", &mut form.p),
                    ],
                    2 | 3 => &mut [("Radius r", &mut form.r), ("Density p", &mut form.p)],
                    EMPTY_TEMPLATE => &mut [],
                    _ => &mut [
                        ("Width m", &mut form.m),
                        ("Height n", &mut form.n),
                        ("Lines", &mut form.count),
                    ],
                };
                for (label, value) in fields.iter_mut() {
                    ui.label(*label);
                    ui.text_edit_singleline(*value);
                    ui.end_row();
                }
                if form.template_kind != EMPTY_TEMPLATE {
                    seeded_rows(ui, form);
                }
            });
        if let Some(message) = error {
            ui.colored_label(ui.visuals().error_fg_color, message);
        }
        ui.horizontal(|ui| {
            if ui.button("OK").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                choice = Some(Choice::Ok);
            }
            if ui.button("Cancel").clicked() {
                choice = Some(Choice::Cancel);
            }
        });
    });
    if choice.is_none() && modal.should_close() {
        choice = Some(Choice::Cancel);
    }
    choice
}

/// The rows of the new simulation dialog that only a generated soup has.
fn seeded_rows(ui: &mut egui::Ui, form: &mut NewSimForm) {
    ui.label("Symmetry");
    let name = SYMMETRIES
        .iter()
        .find(|(s, _)| *s == form.symmetry)
        .map_or("", |(_, n)| n);
    egui::ComboBox::from_id_salt("symmetry")
        .selected_text(name)
        .show_ui(ui, |ui| {
            for (symmetry, name) in SYMMETRIES {
                ui.selectable_value(&mut form.symmetry, symmetry, name);
            }
        });
    ui.end_row();
    ui.label("Seed");
    ui.horizontal(|ui| {
        ui.text_edit_singleline(&mut form.seed);
        if ui.button("Random").clicked() {
            form.seed = random_seed().to_string();
        }
    });
    ui.end_row();
}

/// How long the preview shows each phase: 8 phases a second.
const PHASE_TIME: Duration = Duration::from_millis(125);

/// The side of the square the preview is drawn in.
const PREVIEW: f32 = 240.0;

/// The largest a cell of the preview is drawn.
const PREVIEW_CELL: f32 = 24.0;

/// Width of the name field: the pattern window is `PREVIEW + 80` wide and
/// also holds the "Name" label and the Save button on that row.
const NAME_FIELD: f32 = PREVIEW - 60.0;

/// Why the pattern window offers no naming.
pub const NAMING_DISABLED: &str = "Names cannot be saved: the catalogue file could not be read, \
                                   so no names are loaded. Repair the file and \
                                   restart.";

/// The window on one pattern of a run.
pub struct PatternDialog {
    pub pattern: Arc<Periodic>,
    pub name_input: String,
    pub error: Option<String>,
    /// When the window opened: the start of the animation.
    pub started: Instant,
}

impl PatternDialog {
    pub fn new(pattern: Arc<Periodic>) -> Self {
        PatternDialog {
            pattern,
            name_input: String::new(),
            error: None,
            started: Instant::now(),
        }
    }

    /// Only a pattern the catalogue lacks can be given a name.
    pub fn can_name(&self, cat: &Catalogue) -> bool {
        cat.name_of(&self.pattern.key).is_none()
    }

    pub fn can_animate(&self) -> bool {
        matches!(
            self.pattern.category(),
            Category::Oscillator | Category::Ship
        )
    }

    /// The phase to show at `now`.
    pub fn frame_index(&self, now: Instant) -> usize {
        let elapsed = now.saturating_duration_since(self.started);
        let ticks = elapsed.as_nanos() / PHASE_TIME.as_nanos();
        (ticks % u128::from(self.pattern.period)) as usize
    }

    /// How long the phase shown at `now` still lasts.
    fn until_next_frame(&self, now: Instant) -> Duration {
        let elapsed = now.saturating_duration_since(self.started);
        let into = elapsed.as_nanos() % PHASE_TIME.as_nanos();
        PHASE_TIME - Duration::from_nanos(into as u64)
    }

    /// Adds the pattern to the catalogue under the typed name.
    pub fn submit(&mut self, cat: &mut Catalogue) -> bool {
        self.error = match cat.add(&self.name_input, &self.pattern) {
            Ok(()) => None,
            Err(CatalogueError::EmptyName) => Some("Enter a name.".to_string()),
            Err(CatalogueError::DuplicateName(name)) => {
                Some(format!("'{name}' is already used by another pattern."))
            }
            Err(CatalogueError::AlreadyNamed(name)) => {
                Some(format!("This pattern is already named '{name}'."))
            }
            Err(CatalogueError::Io(e)) => Some(e.to_string()),
            Err(CatalogueError::Corrupt(why)) => Some(why),
            Err(CatalogueError::NotPeriodic) => Some("The pattern is not periodic.".to_string()),
        };
        self.error.is_none()
    }
}

/// What the pattern window was asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PatternChoice {
    Save,
    Close,
}

/// Shows the pattern window under the heading `title`. A name is asked for if
/// `unnamed`, and can be given only if `naming_enabled`. The preview moves if
/// `animate` and the pattern can.
pub fn pattern(
    ctx: &egui::Context,
    dialog: &mut PatternDialog,
    title: &str,
    unnamed: bool,
    naming_enabled: bool,
    animate: bool,
) -> Option<PatternChoice> {
    let mut choice = None;
    let modal = egui::Modal::new(egui::Id::unique("pattern")).show(ctx, |ui| {
        ui.set_width(PREVIEW + 80.0);
        ui.heading(title);
        let p = &dialog.pattern;
        egui::Grid::new("pattern facts")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Category");
                ui.label(category_name(p.category()));
                ui.end_row();
                ui.label("Period");
                ui.label(p.period.to_string());
                ui.end_row();
                ui.label("Displacement");
                ui.label(format!("({}, {})", p.dx, p.dy));
                ui.end_row();
            });
        let now = Instant::now();
        let animated = animate && dialog.can_animate();
        let phase = if animated { dialog.frame_index(now) } else { 0 };
        preview(ui, &dialog.pattern, phase);
        if animated {
            ui.ctx().request_repaint_after(dialog.until_next_frame(now));
        }
        if unnamed {
            ui.horizontal(|ui| {
                ui.label("Name");
                let entered = ui
                    .add_enabled_ui(naming_enabled, |ui| {
                        let field = ui.add(
                            egui::TextEdit::singleline(&mut dialog.name_input)
                                .desired_width(NAME_FIELD),
                        );
                        field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    })
                    .inner;
                let save = ui
                    .add_enabled(naming_enabled, egui::Button::new("Save"))
                    .on_disabled_hover_text(NAMING_DISABLED);
                if naming_enabled && (entered || save.clicked()) {
                    choice = Some(PatternChoice::Save);
                }
            });
        }
        if let Some(message) = &dialog.error {
            ui.colored_label(ui.visuals().error_fg_color, message);
        }
        if ui.button("Close").clicked() {
            choice = Some(PatternChoice::Close);
        }
    });
    if choice.is_none() && modal.should_close() {
        choice = Some(PatternChoice::Close);
    }
    choice
}

fn category_name(category: Category) -> &'static str {
    match category {
        Category::Still => "Still life",
        Category::Oscillator => "Oscillator",
        Category::Ship => "Ship",
        Category::Other => "Other",
    }
}

/// One phase of the pattern, in the frame that holds them all, so that a ship
/// is seen to move across it.
fn preview(ui: &mut egui::Ui, pattern: &Periodic, phase: usize) {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(PREVIEW), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, egui::Color32::BLACK);
    let Some(frame) = bbox(&pattern.phases.concat()) else {
        return;
    };
    let (w, h) = (frame.width() as f32, frame.height() as f32);
    let cell = (PREVIEW / w.max(h)).min(PREVIEW_CELL);
    let corner = rect.center() - egui::vec2(w, h) * cell / 2.0;
    // A gap between cells, unless they are too small to have one.
    let side = if cell >= 4.0 {
        cell - 1.0
    } else {
        cell.max(1.0)
    };
    let [r, g, b, a] = colour(Some(pattern.category()));
    let fill = egui::Color32::from_rgba_unmultiplied(r, g, b, a);
    for &(x, y) in &pattern.phases[phase] {
        let at = egui::vec2((x - frame.x0) as f32, (y - frame.y0) as f32);
        let square = egui::Rect::from_min_size(corner + at * cell, egui::Vec2::splat(side));
        painter.rect_filled(square, 0.0, fill);
    }
}

/// Asks which of the patterns under a click is meant: `Some(Some(i))` for the
/// `i`th name, `Some(None)` to give up.
pub fn chooser(ctx: &egui::Context, names: &[String]) -> Option<Option<usize>> {
    let mut choice = None;
    let modal = egui::Modal::new(egui::Id::unique("chooser")).show(ctx, |ui| {
        ui.heading("Which pattern?");
        for (i, name) in names.iter().enumerate() {
            if ui.button(name).clicked() {
                choice = Some(Some(i));
            }
        }
        ui.separator();
        if ui.button("Cancel").clicked() {
            choice = Some(None);
        }
    });
    if choice.is_none() && modal.should_close() {
        choice = Some(None);
    }
    choice
}

/// Shows `message` in a modal; true once the user has dismissed it.
pub fn error(ctx: &egui::Context, message: &str) -> bool {
    let mut dismissed = false;
    let modal = egui::Modal::new(egui::Id::unique("error")).show(ctx, |ui| {
        ui.set_max_width(480.0);
        ui.heading("Error");
        ui.label(message);
        if ui.button("OK").clicked() {
            dismissed = true;
        }
    });
    dismissed || modal.should_close()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> NewSimForm {
        NewSimForm {
            template_kind: 1,
            m: "16".into(),
            n: "16".into(),
            r: "8".into(),
            p: "0.5".into(),
            count: "10".into(),
            symmetry: Symmetry::None,
            seed: "42".into(),
        }
    }

    #[test]
    fn form_parses_rect() {
        let expected = SoupSpec {
            kind: SoupKind {
                template: Template::Rect {
                    m: 16,
                    n: 16,
                    p: 0.5,
                },
                symmetry: Symmetry::None,
            },
            seed: 42,
        };
        assert_eq!(form().parse(), Ok(expected));
    }

    #[test]
    fn form_parses_other_templates() {
        let template = |kind| {
            let f = NewSimForm {
                template_kind: kind,
                ..form()
            };
            f.parse().map(|spec| spec.kind.template)
        };
        assert_eq!(template(2), Ok(Template::Circle { r: 8, p: 0.5 }));
        assert_eq!(template(3), Ok(Template::Gradient { r: 8, p: 0.5 }));
        let lines = Template::Lines {
            m: 16,
            n: 16,
            count: 10,
        };
        assert_eq!(template(4), Ok(lines));
    }

    #[test]
    fn form_ignores_fields_the_template_does_not_use() {
        let f = NewSimForm {
            r: "junk".into(),
            count: "junk".into(),
            ..form()
        };
        assert!(f.parse().is_ok());
    }

    #[test]
    fn form_rejects() {
        let cases = [
            (
                NewSimForm {
                    p: "abc".into(),
                    ..form()
                },
                "p",
            ),
            (
                NewSimForm {
                    p: "1.5".into(),
                    ..form()
                },
                "p",
            ),
            (
                NewSimForm {
                    m: "0".into(),
                    ..form()
                },
                "m",
            ),
            (
                NewSimForm {
                    m: "1000000000".into(),
                    ..form()
                },
                "m",
            ),
            (
                NewSimForm {
                    m: "99999999999".into(),
                    ..form()
                },
                "m",
            ),
            (
                NewSimForm {
                    m: "10".into(),
                    n: "12".into(),
                    symmetry: Symmetry::Diagonal,
                    ..form()
                },
                "m",
            ),
            (
                NewSimForm {
                    seed: "-1".into(),
                    ..form()
                },
                "seed",
            ),
            (
                NewSimForm {
                    template_kind: 4,
                    count: "x".into(),
                    ..form()
                },
                "count",
            ),
            (
                NewSimForm {
                    template_kind: 2,
                    r: "".into(),
                    ..form()
                },
                "r",
            ),
        ];
        for (f, field) in cases {
            let message = f.parse().expect_err(&format!("{f:?}"));
            assert!(
                message.starts_with(&format!("{field} ")),
                "{f:?}: {message}"
            );
        }
    }

    #[test]
    fn form_accepts_surrounding_spaces() {
        let f = NewSimForm {
            seed: " 42 ".into(),
            p: " 0.5".into(),
            ..form()
        };
        assert_eq!(f.parse(), form().parse());
    }

    use life_core::catalogue::{Catalogue, display_name};
    use life_core::pattern::{PatternKey, Periodic, from_key};
    use life_core::sim::{Outcome, RunResult};
    use life_core::stats::StatsFile;
    use std::collections::BTreeMap;
    use std::fs;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const BLOCK: &str = "2o$2o!";
    const BLINKER: &str = "3o!";
    const GLIDER: &str = "bo$2bo$3o!";
    /// Kok's galaxy, period 8, not in the builtin catalogue.
    const GALAXY: &str = "6ob2o$6ob2o$7b2o$2o5b2o$2o5b2o$2o5b2o$2o$2ob6o$2ob6o!";

    fn pattern(rle: &str) -> Arc<Periodic> {
        from_key(&PatternKey::from_rle(rle).expect("periodic"))
    }

    fn dialog(rle: &str) -> PatternDialog {
        PatternDialog::new(pattern(rle))
    }

    /// A copy of the reference catalogue in a temporary directory.
    fn saved_catalogue() -> (tempfile::TempDir, std::path::PathBuf, Catalogue) {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("catalogue.json");
        let seed = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/catalogue_etalon.json"
        );
        fs::copy(seed, &path).expect("seeded");
        let cat = Catalogue::load(&path).expect("readable");
        (dir, path, cat)
    }

    #[test]
    fn can_name_only_unknown() {
        let cat = Catalogue::etalon();
        assert!(!dialog(BLOCK).can_name(&cat));
        assert!(dialog(GALAXY).can_name(&cat));
    }

    #[test]
    fn can_animate_by_category() {
        assert!(!dialog(BLOCK).can_animate());
        assert!(dialog(BLINKER).can_animate());
        assert!(dialog(GLIDER).can_animate());
    }

    #[test]
    fn frame_index_loops() {
        let d = dialog(BLINKER);
        let at = |ms| d.frame_index(d.started + Duration::from_millis(ms));
        assert_eq!([at(0), at(125), at(250)], [0, 1, 0]);
        assert_eq!(at(124), 0);
        // A time before the window opened is its first frame.
        let earlier = Instant::now() - Duration::from_secs(1);
        assert_eq!(d.frame_index(earlier), 0);
    }

    #[test]
    fn submit_names_pattern() {
        let (_dir, path, mut cat) = saved_catalogue();
        let mut d = dialog(GALAXY);
        d.name_input = "  my osc ".into();
        assert!(d.submit(&mut cat));
        assert_eq!(d.error, None);
        assert!(!d.can_name(&cat));
        let reloaded = Catalogue::load(&path).expect("readable");
        assert_eq!(reloaded.name_of(&d.pattern.key), Some("my osc"));
    }

    #[test]
    fn submit_rejects_empty_and_duplicate() {
        let (_dir, path, mut cat) = saved_catalogue();
        let before = fs::read(&path).unwrap();
        let mut d = dialog(GALAXY);
        for empty in ["", "   "] {
            d.name_input = empty.into();
            assert!(!d.submit(&mut cat));
            assert_eq!(d.error.as_deref(), Some("Enter a name."));
        }
        d.name_input = "block".into();
        assert!(!d.submit(&mut cat));
        assert_eq!(
            d.error.as_deref(),
            Some("'block' is already used by another pattern.")
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(d.can_name(&cat));
    }

    #[test]
    fn submit_reports_a_failed_write() {
        let (dir, _path, mut cat) = saved_catalogue();
        // With its directory gone, the file cannot be written.
        drop(dir);
        let entries = cat.entries().len();
        let mut d = dialog(GALAXY);
        d.name_input = "my osc".into();
        assert!(!d.submit(&mut cat));
        assert!(d.error.as_deref().is_some_and(|e| !e.is_empty()));
        assert_eq!(cat.entries().len(), entries);
        assert!(d.can_name(&cat));
    }

    #[test]
    fn name_reaches_statistics() {
        let (_dir, _path, mut cat) = saved_catalogue();
        let mut d = dialog(GALAXY);
        let spec = form().parse().unwrap();
        let mut stats = StatsFile::new(&spec.kind);
        stats.add(&RunResult {
            outcome: Outcome::Settled,
            generation: 10,
            census: BTreeMap::from([(d.pattern.key.clone(), 1)]),
            initial_population: 100,
        });
        d.name_input = "my osc".into();
        assert!(d.submit(&mut cat));
        let rle = stats.patterns.keys().next().expect("counted");
        let key = PatternKey::from_rle(rle).unwrap();
        assert_eq!(display_name(&cat, &from_key(&key)), "my osc");
    }

    #[test]
    fn random_seed_differs() {
        let (a, b) = (
            NewSimForm::with_random_seed(),
            NewSimForm::with_random_seed(),
        );
        assert_ne!(a.seed, b.seed);
        assert!(a.seed.parse::<u64>().is_ok(), "{}", a.seed);
        assert!(a.parse().is_ok());
    }
}
