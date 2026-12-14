//! The dialogs: new simulation and error messages.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui;
use life_core::soup::{SoupKind, SoupSpec, Symmetry, Template, validate};

/// The templates in the order of `NewSimForm::template_kind`.
pub const TEMPLATES: [&str; 4] = ["Rectangle", "Circle", "Gradient", "Lines"];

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
    /// The default soup with a fresh random seed.
    pub fn with_random_seed() -> Self {
        NewSimForm {
            template_kind: 0,
            m: "100".into(),
            n: "100".into(),
            r: "50".into(),
            p: "0.5".into(),
            count: "100".into(),
            symmetry: Symmetry::None,
            seed: random_seed().to_string(),
        }
    }

    /// The soup of the form, or a message that starts with the offending field.
    pub fn parse(&self) -> Result<SoupSpec, String> {
        let template = match self.template_kind {
            0 => Template::Rect {
                m: whole("m", &self.m)?,
                n: whole("n", &self.n)?,
                p: probability(&self.p)?,
            },
            1 => Template::Circle {
                r: whole("r", &self.r)?,
                p: probability(&self.p)?,
            },
            2 => Template::Gradient {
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
                    0 => &mut [
                        ("Width m", &mut form.m),
                        ("Height n", &mut form.n),
                        ("Density p", &mut form.p),
                    ],
                    1 | 2 => &mut [("Radius r", &mut form.r), ("Density p", &mut form.p)],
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
            template_kind: 0,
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
        assert_eq!(template(1), Ok(Template::Circle { r: 8, p: 0.5 }));
        assert_eq!(template(2), Ok(Template::Gradient { r: 8, p: 0.5 }));
        let lines = Template::Lines {
            m: 16,
            n: 16,
            count: 10,
        };
        assert_eq!(template(3), Ok(lines));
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
                    template_kind: 3,
                    count: "x".into(),
                    ..form()
                },
                "count",
            ),
            (
                NewSimForm {
                    template_kind: 1,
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
