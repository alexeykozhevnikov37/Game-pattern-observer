//! The canvas: the picture of the plane, pan, zoom, grid and hover names.
//!
//! The view works in physical pixels, so that one pixel of the picture is one
//! pixel of the screen whatever the scale factor.

use eframe::egui::{
    self, Color32, ColorImage, Event, MouseWheelUnit, PointerButton, Pos2, Sense, Stroke,
    StrokeKind, TextureOptions, Vec2,
};
use life_core::{Cell, Rect};

use crate::edit::Press;
use crate::view::View;

/// The grid colour, `(40, 40, 40)`.
const GRID: Color32 = Color32::from_rgb(40, 40, 40);

/// The outline of the selection.
pub const SELECTION: Color32 = Color32::YELLOW;

/// Points of scrolling that count as one wheel notch (egui's line height for
/// a scroll by lines).
const POINTS_PER_NOTCH: f32 = 50.0;

pub struct CanvasOutput {
    /// The cell under the pointer, if the pointer is over the canvas.
    pub cursor_cell: Option<Cell>,
    /// The canvas size in physical pixels.
    pub size: (usize, usize),
    /// The left or right button, if it is down on the canvas or has just
    /// been let go.
    pub press: Option<Press>,
    /// The cell the left button was clicked on: pressed and let go without
    /// being dragged.
    pub click: Option<Cell>,
}

/// Shows the canvas over the rest of `ui`. `frame_rgba` is a new picture to
/// show, `None` to keep the last one; `bounds` are the live cells' bounds, for
/// the zoom limits; `selection` is outlined; `hover` the names to show at the
/// pointer.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    view: &mut View,
    texture: &mut Option<egui::TextureHandle>,
    frame_rgba: Option<(&[u8], (usize, usize))>,
    bounds: Option<Rect>,
    grid: bool,
    pan_with_right: bool,
    selection: Option<Rect>,
    hover: &[String],
) -> (egui::Response, CanvasOutput) {
    let ppp = ui.ctx().pixels_per_point();
    let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    let size = physical_size(rect.size(), ppp);
    let size_px = (size.0 as f32, size.1 as f32);

    if let Some((rgba, (w, h))) = frame_rgba
        && w > 0
        && h > 0
    {
        let image = ColorImage::from_rgba_unmultiplied([w, h], rgba);
        match texture {
            Some(t) => t.set(image, TextureOptions::NEAREST),
            None => {
                *texture = Some(
                    ui.ctx()
                        .load_texture("canvas", image, TextureOptions::NEAREST),
                );
            }
        }
    }

    // Pan and zoom before the picture is placed, so the cursor cell is that
    // of the view the next picture will be made for.
    let to_px = |p: Pos2| ((p.x - rect.min.x) * ppp, (p.y - rect.min.y) * ppp);
    let panning = response.dragged_by(PointerButton::Middle)
        || (pan_with_right && response.dragged_by(PointerButton::Secondary));
    if panning {
        let d = response.drag_delta() * ppp;
        view.pan_px((d.x, d.y));
    }
    if let Some(pointer) = response.hover_pos() {
        let notches = ui.input(|i| wheel_notches(&i.events));
        if notches != 0.0 {
            view.zoom_at(notches, to_px(pointer), size_px, bounds);
        }
    }

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, Color32::BLACK);
    if let Some(t) = texture {
        let [w, h] = t.resolution();
        let shown = egui::Rect::from_min_size(rect.min, Vec2::new(w as f32, h as f32) / ppp);
        let uv = egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        painter.image(t.id(), shown, uv, Color32::WHITE);
    }
    if grid && view.grid_visible() && size.0 > 0 && size.1 > 0 {
        let stroke = Stroke::new(1.0 / ppp, GRID);
        let (x0, y0) = view.cell_at(size_px, (0.0, 0.0));
        let (x1, y1) = view.cell_at(size_px, size_px);
        for x in x0..=x1.saturating_add(1) {
            let px = view.cell_origin_px(size_px, (x, y0)).0.round() + 0.5;
            let at = rect.min.x + px / ppp;
            painter.vline(at, rect.y_range(), stroke);
        }
        for y in y0..=y1.saturating_add(1) {
            let px = view.cell_origin_px(size_px, (x0, y)).1.round() + 0.5;
            let at = rect.min.y + px / ppp;
            painter.hline(rect.x_range(), at, stroke);
        }
    }

    if let Some(s) = selection {
        let corner = |c| {
            let (x, y) = view.cell_origin_px(size_px, c);
            rect.min + Vec2::new(x, y) / ppp
        };
        let end = (s.x1.saturating_add(1), s.y1.saturating_add(1));
        let outline = egui::Rect::from_min_max(corner((s.x0, s.y0)), corner(end));
        let stroke = Stroke::new(1.0, SELECTION);
        painter.rect_stroke(outline, 0.0, stroke, StrokeKind::Outside);
    }

    // A drag that leaves the canvas stops at its edge.
    let inside = |p: Pos2| p.max(rect.min).min(rect.max - Vec2::splat(0.5 / ppp));
    let cell = |p: Pos2| view.cell_at(size_px, to_px(inside(p)));
    let held = response.is_pointer_button_down_on();
    let press = [PointerButton::Primary, PointerButton::Secondary]
        .into_iter()
        .find(|&b| {
            (held && ui.input(|i| i.pointer.button_down(b)))
                || response.clicked_by(b)
                || response.drag_stopped_by(b)
        })
        .and_then(|b| {
            let at = cell(response.interact_pointer_pos()?);
            Some(Press {
                secondary: b == PointerButton::Secondary,
                origin: ui.input(|i| i.pointer.press_origin()).map_or(at, cell),
                at,
                released: !held,
            })
        });

    let click = response
        .clicked_by(PointerButton::Primary)
        .then(|| response.interact_pointer_pos())
        .flatten()
        .map(cell);
    let cursor_cell = response
        .hover_pos()
        .map(|p| view.cell_at(size_px, to_px(p)));
    let response = if hover.is_empty() || cursor_cell.is_none() {
        response
    } else {
        response.on_hover_text_at_pointer(hover.join("\n"))
    };
    let out = CanvasOutput {
        cursor_cell,
        size,
        press,
        click,
    };
    (response, out)
}

/// The canvas size in whole physical pixels.
fn physical_size(points: Vec2, pixels_per_point: f32) -> (usize, usize) {
    let px = |v: f32| (v * pixels_per_point).round().max(0.0) as usize;
    (px(points.x), px(points.y))
}

/// Wheel notches in `events`, positive away from the user (zoom in).
fn wheel_notches(events: &[Event]) -> f32 {
    events
        .iter()
        .map(|e| match e {
            Event::MouseWheel { unit, delta, .. } => match unit {
                MouseWheelUnit::Line => delta.y,
                MouseWheelUnit::Point => delta.y / POINTS_PER_NOTCH,
                MouseWheelUnit::Page => delta.y * 3.0,
            },
            _ => 0.0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_size_rounds_scaled_points() {
        assert_eq!(physical_size(Vec2::new(100.0, 50.5), 1.5), (150, 76));
        assert_eq!(physical_size(Vec2::new(-1.0, 0.0), 2.0), (0, 0));
    }

    #[test]
    fn notches_by_unit() {
        let wheel = |unit, y| Event::MouseWheel {
            unit,
            delta: Vec2::new(0.0, y),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        };
        let events = [
            wheel(MouseWheelUnit::Line, 1.0),
            wheel(MouseWheelUnit::Point, -25.0),
            Event::PointerGone,
        ];
        assert_eq!(wheel_notches(&events), 0.5);
    }
}
