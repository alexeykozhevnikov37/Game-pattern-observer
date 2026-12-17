//! The application: its states, toolbar and canvas.

use std::fs;
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};
use std::time::Duration;

use eframe::egui;
use life_core::catalogue::{Catalogue, CatalogueError, display_name};
use life_core::classifier::Classifier;
use life_core::index::PatternIndex;
use life_core::pattern::{Category, PatternKey, Periodic, from_key};
use life_core::rle::RleError;
use life_core::sim::{EVICT_DELAY, Outcome, Simulation};
use life_core::stats::read_soup;
use life_core::{Cell, Universe};

use crate::canvas;
use crate::dialogs::{self, Choice, NewSimForm, PatternChoice, PatternDialog};
use crate::edit::{Editor, Press, Tool};
use crate::graph::History;
use crate::render::{render, render_classified};
use crate::stats_panel::{self, PanelEvent};
use crate::view::View;
use crate::worker::{
    Cmd, Frame, SPEEDS, Speed, ViewRequest, Worker, confirmed_at, evicted_names, pattern_of, rank,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Editing,
    Running,
    Paused,
    Finished,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    NewSimulation,
    Load,
    Start,
    Pause,
    Resume,
    Step,
    Draw,
    Select,
    EditCells,
    PanRightDrag,
    NamePattern,
    Animate,
    StepBack,
    Restart,
}

/// Whether `action` can be taken in `state`.
pub fn allowed(state: State, action: Action) -> bool {
    use Action::*;
    match action {
        NewSimulation | Load => true,
        Start | Draw | Select | EditCells => state == State::Editing,
        Pause => state == State::Running,
        Resume => state == State::Paused,
        Step => state != State::Finished,
        PanRightDrag | Animate => state != State::Editing,
        NamePattern => state == State::Finished,
        StepBack => matches!(state, State::Running | State::Paused),
        Restart => state != State::Editing,
    }
}

/// Width of the statistics panel.
const PANEL_WIDTH: f32 = 356.0;

/// How often an unanswered worker is checked for having died.
const DEATH_CHECK: Duration = Duration::from_millis(200);

/// What the toolbar asked for this frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Command {
    New,
    Load,
    Start,
    Pause,
    Resume,
    Step,
    StepBack,
    Restart,
}

/// The simulation in each state.
enum Sim {
    /// Editing: cells only, nothing classified.
    Editing(Universe),
    /// Running or paused, on the worker thread.
    Live(Worker),
    /// Finished: the worker is gone and the UI thread owns the simulation.
    Finished(Box<Simulation>),
}

pub struct App {
    state: State,
    sim: Sim,
    /// The cells at Start, given back for editing if the worker dies.
    start_cells: Vec<Cell>,
    catalogue: Arc<RwLock<Catalogue>>,
    /// False when the catalogue file could not be read: the builtin one, which
    /// has no file, is used, and names would silently be lost.
    naming_enabled: bool,
    view: View,
    /// The view is to be fitted to the cells once the canvas size is known.
    fit_pending: bool,
    /// The canvas size in physical pixels, as of the last frame.
    size: (usize, usize),
    cursor: Option<Cell>,
    texture: Option<egui::TextureHandle>,
    /// The picture made on the UI thread (Editing, Finished) ...
    rgba: Vec<u8>,
    /// ... and the view and size it was made for; `None` once it is stale.
    rendered: Option<(View, (usize, usize))>,
    /// The last request sent to the worker.
    requested: Option<ViewRequest>,
    /// A request has been sent and not answered yet.
    awaiting_frame: bool,
    /// The newest frame from the worker, kept after it is gone.
    frame: Option<Frame>,
    /// The frame has not been drawn yet.
    frame_is_new: bool,
    /// History rows of every frame of this run, from generation 0.
    history: History,
    /// Hover names in Finished, and the cell they are for.
    hover: Vec<String>,
    hover_at: Option<Cell>,
    tool: Tool,
    editor: Editor,
    speed: Speed,
    grid: bool,
    form: NewSimForm,
    form_open: bool,
    form_error: Option<String>,
    error: Option<String>,
    /// The window on a pattern of the run ...
    pattern_dialog: Option<PatternDialog>,
    /// ... or the patterns under a click, one of which is to be chosen.
    chooser: Option<Vec<Arc<Periodic>>>,
    /// The press now held began while a popup (the Speed list) was open: it
    /// only closes the popup, and neither draws nor picks.
    press_ignored: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext, catalogue: Result<Catalogue, CatalogueError>) -> App {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        App::with_catalogue(catalogue)
    }

    fn with_catalogue(catalogue: Result<Catalogue, CatalogueError>) -> App {
        let (catalogue, error) = match catalogue {
            Ok(c) => (c, None),
            Err(e) => {
                let message = format!(
                    "The pattern catalogue {} could not be read: {}\n\n\
                     No names are loaded. The file is left as it is, \
                     and new names cannot be saved until it is repaired.",
                    Catalogue::default_path().display(),
                    describe_catalogue_error(&e)
                );
                log::error!("{message}");
                (Catalogue::empty(), Some(message))
            }
        };
        App {
            state: State::Editing,
            sim: Sim::Editing(Universe::new()),
            start_cells: Vec::new(),
            catalogue: Arc::new(RwLock::new(catalogue)),
            naming_enabled: error.is_none(),
            view: View::fit(None, (1.0, 1.0)),
            fit_pending: false,
            size: (0, 0),
            cursor: None,
            texture: None,
            rgba: Vec::new(),
            rendered: None,
            requested: None,
            awaiting_frame: false,
            frame: None,
            frame_is_new: false,
            history: History::default(),
            hover: Vec::new(),
            hover_at: None,
            tool: Tool::Draw,
            editor: Editor::default(),
            speed: SPEEDS[0],
            grid: false,
            form: NewSimForm::with_random_seed(),
            form_open: true,
            form_error: None,
            error,
            pattern_dialog: None,
            chooser: None,
            press_ignored: false,
        }
    }

    /// One frame of the whole window.
    fn show(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.key_pressed(egui::Key::F11)) {
            let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
        }
        self.poll_worker();
        // Looked at before the toolbar, which closes the popup on this press.
        if ctx.input(|i| i.pointer.any_pressed()) && egui::Popup::is_any_open(&ctx) {
            self.press_ignored = true;
        }
        let command = egui::Panel::top("toolbar")
            .show(ui, |ui| self.toolbar(ui))
            .inner;
        let picked = egui::Panel::left("statistics")
            .exact_size(PANEL_WIDTH)
            .show(ui, |ui| self.statistics(ui))
            .inner;
        if let PanelEvent::PickPattern(key) = picked {
            self.open_pattern(key);
        }
        egui::CentralPanel::no_frame().show(ui, |ui| self.canvas(ui));
        self.dialogs(&ctx);
        match command {
            Some(Command::New) => self.open_form(),
            Some(Command::Load) => self.load(),
            Some(Command::Start) => self.start(&ctx),
            Some(Command::Pause) => self.pause(true),
            Some(Command::Resume) => self.pause(false),
            Some(Command::Step) => self.step(&ctx),
            Some(Command::StepBack) => self.step_back(&ctx),
            Some(Command::Restart) => self.restart(),
            None => {}
        }
        if !ctx.input(|i| i.pointer.any_down()) {
            self.press_ignored = false;
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let mut command = None;
        let state = self.state;
        // Only a frame that has generations to go back to enables Step back.
        let can_step_back = self.frame.as_ref().is_some_and(|f| f.can_step_back);
        let mut button = |ui: &mut egui::Ui, action, text, cmd| {
            let enabled = allowed(state, action) && (action != Action::StepBack || can_step_back);
            if ui.add_enabled(enabled, egui::Button::new(text)).clicked() {
                command = Some(cmd);
            }
        };
        ui.horizontal(|ui| {
            button(ui, Action::NewSimulation, "New simulation", Command::New);
            button(ui, Action::Load, "Load", Command::Load);
            ui.separator();
            ui.add_enabled_ui(allowed(state, Action::Draw), |ui| {
                ui.selectable_value(&mut self.tool, Tool::Draw, "Draw");
                ui.selectable_value(&mut self.tool, Tool::Select, "Select");
            });
            ui.separator();
            button(ui, Action::Start, "Start", Command::Start);
            if state == State::Paused {
                button(ui, Action::Resume, "Resume", Command::Resume);
            } else {
                button(ui, Action::Pause, "Pause", Command::Pause);
            }
            button(ui, Action::Step, "Step", Command::Step);
            button(ui, Action::StepBack, "Step back", Command::StepBack);
            button(ui, Action::Restart, "Restart", Command::Restart);
            ui.separator();
            ui.label("Speed");
            let before = self.speed;
            egui::ComboBox::from_id_salt("speed")
                .selected_text(speed_label(self.speed))
                .show_ui(ui, |ui| {
                    for speed in SPEEDS {
                        ui.selectable_value(&mut self.speed, speed, speed_label(speed));
                    }
                });
            if self.speed != before
                && let Sim::Live(worker) = &self.sim
            {
                worker.send(Cmd::SetSpeed(self.speed));
            }
            ui.checkbox(&mut self.grid, "Grid");
            ui.separator();
            let outcome = self.frame.as_ref().and_then(|f| f.outcome);
            ui.label(status(state, outcome));
            if let Some(f) = &self.frame {
                ui.label(format!("Generation {}", f.generation));
            }
            // The window is fullscreen, so it has no title bar to close it by.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Exit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        });
        command
    }

    fn statistics(&self, ui: &mut egui::Ui) -> PanelEvent {
        let frame = self.frame.as_ref();
        let finished = frame
            .and_then(|f| f.outcome)
            .filter(|_| self.state == State::Finished);
        stats_panel::show(ui, frame, &self.history, finished)
    }

    fn canvas(&mut self, ui: &mut egui::Ui) {
        let (bounds, live_hover) = match &self.sim {
            Sim::Editing(u) => (u.bounds(), None),
            Sim::Finished(sim) => (sim.universe.bounds(), None),
            Sim::Live(_) => (
                self.frame.as_ref().and_then(|f| f.bounds),
                self.frame.as_ref().map(|f| f.hover.as_slice()),
            ),
        };
        let key = (self.view, self.size);
        let picture = match &self.sim {
            Sim::Editing(u) if self.rendered != Some(key) => {
                self.rendered = Some(key);
                Some(draw(&mut self.rgba, u, &|_| None, &self.view, self.size))
            }
            Sim::Finished(sim) if self.rendered != Some(key) => {
                self.rendered = Some(key);
                Some(draw_classified(
                    &mut self.rgba,
                    &sim.universe,
                    &sim.classifier,
                    &self.view,
                    self.size,
                ))
            }
            Sim::Live(_) if self.frame_is_new => {
                self.frame_is_new = false;
                self.frame.as_ref().map(|f| (f.rgba.as_slice(), f.size))
            }
            _ => None,
        };
        let hover = live_hover.unwrap_or(self.hover.as_slice());
        let (_, out) = canvas::show(
            ui,
            &mut self.view,
            &mut self.texture,
            picture,
            bounds,
            self.grid,
            allowed(self.state, Action::PanRightDrag),
            self.editor.tool_selection,
            hover,
        );

        self.size = out.size;
        self.cursor = out.cursor_cell;
        let (press, click) = if self.press_ignored {
            (None, None)
        } else {
            (out.press, out.click)
        };
        self.edit(ui.ctx(), press);
        if let Some(cell) = click {
            self.pick_at(cell);
        }
        let size_px = (out.size.0 as f32, out.size.1 as f32);
        if self.fit_pending && out.size.0 > 0 && out.size.1 > 0 {
            self.view = View::fit(bounds, size_px);
            self.fit_pending = false;
        }
        match &self.sim {
            Sim::Editing(_) | Sim::Finished(_) => {
                if self.rendered != Some((self.view, self.size)) {
                    ui.ctx().request_repaint();
                }
            }
            Sim::Live(worker) => {
                let request = ViewRequest {
                    view: self.view,
                    size: self.size,
                    cursor: self.cursor,
                };
                let changed = self.requested.is_none_or(|r| {
                    (r.view, r.size, r.cursor) != (request.view, request.size, request.cursor)
                });
                if self.state == State::Running || changed {
                    worker.send(Cmd::Request(request));
                    self.requested = Some(request);
                    self.awaiting_frame = true;
                }
                if self.awaiting_frame {
                    // The worker asks for a repaint with each frame, unless it
                    // has died: look again now and then to notice that.
                    ui.ctx().request_repaint_after(DEATH_CHECK);
                }
            }
        }
        if self.update_hover() {
            ui.ctx().request_repaint();
        }
    }

    /// The names under the cursor of a finished run, if the cursor has moved;
    /// true if they were looked up again.
    fn update_hover(&mut self) -> bool {
        let Sim::Finished(sim) = &self.sim else {
            return false;
        };
        if self.hover_at == self.cursor {
            return false;
        }
        let catalogue = read(&self.catalogue);
        self.hover = self.cursor.map_or_else(Vec::new, |c| {
            confirmed_at(&sim.classifier, c)
                .map(|o| display_name(&catalogue, &o.pattern))
                .collect()
        });
        self.hover_at = self.cursor;
        true
    }

    /// Draw, select, copy and paste, on the cells being edited.
    fn edit(&mut self, ctx: &egui::Context, press: Option<Press>) {
        let Sim::Editing(universe) = &mut self.sim else {
            return;
        };
        let selected = self.editor.tool_selection;
        // Only the select tool shows a selection, so only it has one.
        if self.tool == Tool::Draw {
            self.editor.tool_selection = None;
        }
        let action = match self.tool {
            Tool::Draw => Action::Draw,
            Tool::Select => Action::Select,
        };
        let press = press.filter(|_| allowed(self.state, action));
        if self.editor.press(universe, self.tool, press) {
            self.rendered = None;
        }
        // The shortcuts are not for the canvas while a dialog or a text field
        // has the keyboard.
        let keyboard_taken =
            ctx.memory(|m| m.top_modal_layer()).is_some() || ctx.text_edit_focused();
        if allowed(self.state, Action::EditCells) && !keyboard_taken {
            for event in ctx.input(|i| i.events.clone()) {
                match event {
                    egui::Event::Copy => {
                        if let Some(text) = self.editor.copy(universe) {
                            ctx.copy_text(text);
                        }
                    }
                    egui::Event::Paste(text) => {
                        let Some(at) = self.cursor else {
                            continue;
                        };
                        match self.editor.paste(universe, &text, at) {
                            Ok(_) => self.rendered = None,
                            Err(e) => {
                                let reason = describe_rle_error(e);
                                let message = format!("Could not paste: {reason}");
                                log::error!("{message}");
                                self.error = Some(message);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if self.editor.tool_selection != selected {
            ctx.request_repaint();
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if self.form_open {
            match dialogs::new_sim(ctx, &mut self.form, self.form_error.as_deref()) {
                Some(Choice::Ok) => self.accept_form(),
                Some(Choice::Cancel) => {
                    self.form_open = false;
                    self.form_error = None;
                }
                None => {}
            }
        }
        self.pattern_window(ctx);
        self.pattern_chooser(ctx);
        if let Some(message) = &self.error
            && dialogs::error(ctx, message)
        {
            self.error = None;
        }
    }

    /// Opens the window on a pattern of the ranked list. Before the end of
    /// the run it only shows the pattern: see [`App::pattern_window`].
    fn open_pattern(&mut self, key: PatternKey) {
        let pattern = match &self.sim {
            Sim::Editing(_) => return,
            // The worker has the classifier; the key is enough to show it.
            Sim::Live(_) => from_key(&key),
            // The pattern may have been evicted from the plane.
            Sim::Finished(sim) => pattern_of(&sim.classifier, &key),
        };
        self.pick(pattern);
    }

    /// Opens the window on the pattern at `cell`, asking which one if the
    /// cell is inside several boundaries.
    fn pick_at(&mut self, cell: Cell) {
        let Sim::Finished(sim) = &self.sim else {
            return;
        };
        if !allowed(self.state, Action::NamePattern) {
            return;
        }
        let mut patterns: Vec<_> = confirmed_at(&sim.classifier, cell)
            .map(|o| Arc::clone(&o.pattern))
            .collect();
        match patterns.len() {
            0 => {}
            1 => {
                let pattern = patterns.remove(0);
                self.pick(pattern);
            }
            _ => self.chooser = Some(patterns),
        }
    }

    fn pick(&mut self, pattern: Arc<Periodic>) {
        self.chooser = None;
        self.pattern_dialog = Some(PatternDialog::new(pattern));
    }

    fn pattern_window(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.pattern_dialog else {
            return;
        };
        let catalogue = read(&self.catalogue);
        let title = display_name(&catalogue, &dialog.pattern);
        // A name is asked for only once the run has finished.
        let unnamed = allowed(self.state, Action::NamePattern) && dialog.can_name(&catalogue);
        drop(catalogue);
        let animate = allowed(self.state, Action::Animate);
        let naming = self.naming_enabled;
        match dialogs::pattern(ctx, dialog, &title, unnamed, naming, animate) {
            Some(PatternChoice::Save) => {
                let mut catalogue = self
                    .catalogue
                    .write()
                    .unwrap_or_else(PoisonError::into_inner);
                let saved = dialog.submit(&mut catalogue);
                drop(catalogue);
                if saved {
                    self.refresh_names();
                }
                // Show the new name, or what was wrong with it.
                ctx.request_repaint();
            }
            Some(PatternChoice::Close) => self.pattern_dialog = None,
            None => {}
        }
    }

    fn pattern_chooser(&mut self, ctx: &egui::Context) {
        let Some(patterns) = &self.chooser else {
            return;
        };
        let catalogue = read(&self.catalogue);
        let names: Vec<String> = patterns
            .iter()
            .map(|p| display_name(&catalogue, p))
            .collect();
        drop(catalogue);
        match dialogs::chooser(ctx, &names) {
            Some(Some(i)) => {
                let pattern = Arc::clone(&patterns[i]);
                self.pick(pattern);
                // Its window is shown by the next frame.
                ctx.request_repaint();
            }
            Some(None) => self.chooser = None,
            None => {}
        }
    }

    /// Brings the names of a finished run up to date with the catalogue: the
    /// worker that made the lists is gone.
    fn refresh_names(&mut self) {
        let (Sim::Finished(sim), Some(frame)) = (&self.sim, &mut self.frame) else {
            return;
        };
        let catalogue = read(&self.catalogue);
        frame.ranked = rank(&sim.classifier, &catalogue);
        frame.evicted = evicted_names(&sim.classifier, &catalogue);
        self.hover.clear();
        self.hover_at = None;
    }

    /// New: the dialog as last filled in, with a fresh seed unless it is
    /// already open.
    fn open_form(&mut self) {
        if !self.form_open {
            self.form.reseed();
            self.form_open = true;
        }
    }

    /// OK in the new simulation dialog.
    fn accept_form(&mut self) {
        match self.form.cells() {
            Ok(cells) => {
                self.form_open = false;
                self.form_error = None;
                self.set_editing(&cells);
            }
            Err(message) => self.form_error = Some(message),
        }
    }

    fn load(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Life pattern (RLE)", &["rle"])
            .pick_file()
        else {
            return;
        };
        let text = fs::read_to_string(&path).map_err(|e| e.to_string());
        self.loaded(&path.display().to_string(), text);
    }

    /// Shows `message` and writes it to the log.
    fn report(&mut self, message: String) {
        log::error!("{message}");
        self.error = Some(message);
    }

    /// Opens the text of a soup file, or reports why it cannot be opened and
    /// leaves the current simulation as it is.
    fn loaded(&mut self, name: &str, text: Result<String, String>) {
        let soup = text.and_then(|t| read_soup(&t).map_err(describe_rle_error));
        match soup {
            Ok(soup) => self.set_editing(&soup.cells),
            Err(reason) => self.report(format!("Could not open {name}: {reason}")),
        }
    }

    /// A fresh, unstarted simulation of `cells`, the view fitted to them.
    fn set_editing(&mut self, cells: &[Cell]) {
        if let Sim::Live(worker) = std::mem::replace(&mut self.sim, Sim::Editing(Universe::new())) {
            // Not joined: it may be in the middle of a long replay.
            worker.abandon();
        }
        self.sim = Sim::Editing(Universe::from_cells(cells.iter().copied()));
        self.state = State::Editing;
        self.fit_pending = true;
        self.reset_run();
    }

    /// Forgets everything of the last run.
    fn reset_run(&mut self) {
        self.rendered = None;
        self.requested = None;
        self.awaiting_frame = false;
        self.frame = None;
        self.frame_is_new = false;
        self.history = History::default();
        self.editor.clear();
        self.hover.clear();
        self.hover_at = None;
        self.pattern_dialog = None;
        self.chooser = None;
    }

    fn start(&mut self, ctx: &egui::Context) {
        self.launch(ctx, Cmd::Run, State::Running);
    }

    /// Takes one step and pauses, starting the run if it is being edited.
    fn step(&mut self, ctx: &egui::Context) {
        match &self.sim {
            Sim::Editing(_) => self.launch(ctx, Cmd::Step, State::Paused),
            Sim::Live(worker) => {
                worker.send(Cmd::Step);
                self.state = State::Paused;
                // A paused run is only asked for a frame when the view
                // changes, so ask for the new generation here.
                self.requested = None;
                ctx.request_repaint();
            }
            Sim::Finished(_) => {}
        }
    }

    /// Goes back one generation and pauses.
    fn step_back(&mut self, ctx: &egui::Context) {
        let Sim::Live(worker) = &self.sim else {
            return;
        };
        worker.send(Cmd::StepBack);
        self.state = State::Paused;
        self.requested = None;
        self.pattern_dialog = None;
        self.chooser = None;
        ctx.request_repaint();
    }

    /// Gives the starting cells back for editing, keeping the view.
    fn restart(&mut self) {
        let cells = std::mem::take(&mut self.start_cells);
        self.set_editing(&cells);
        self.start_cells = cells;
        self.fit_pending = false;
    }

    /// Hands the edited cells to a new worker, whose first command is `first`.
    fn launch(&mut self, ctx: &egui::Context, first: Cmd, state: State) {
        let Sim::Editing(universe) = &self.sim else {
            return;
        };
        let cells = universe.cells();
        let index = PatternIndex::new(&read(&self.catalogue));
        let sim = Simulation::new(&cells, index, EVICT_DELAY);
        self.start_cells = cells;
        let repaint_ctx = ctx.clone();
        let worker = Worker::spawn(
            sim,
            Arc::clone(&self.catalogue),
            Box::new(move || repaint_ctx.request_repaint()),
        );
        worker.send(Cmd::SetSpeed(self.speed));
        worker.send(first);
        self.sim = Sim::Live(worker);
        self.state = state;
        self.reset_run();
    }

    fn pause(&mut self, pause: bool) {
        if let Sim::Live(worker) = &self.sim {
            worker.send(if pause { Cmd::Pause } else { Cmd::Run });
            self.state = if pause { State::Paused } else { State::Running };
        }
    }

    /// Takes the newest frame; ends the run on an outcome or a dead worker.
    fn poll_worker(&mut self) {
        let Sim::Live(worker) = &self.sim else {
            return;
        };
        let (frame, dead) = (worker.latest_frame(), worker.is_dead());
        if let Some(frame) = frame {
            self.take_frame(frame);
        }
        let finished = self.frame.as_ref().is_some_and(|f| f.outcome.is_some());
        if !finished && !dead {
            return;
        }
        let Sim::Live(worker) = std::mem::replace(&mut self.sim, Sim::Editing(Universe::new()))
        else {
            unreachable!("checked above");
        };
        // Frames answered since: no history row may be lost.
        if let Some(frame) = worker.latest_frame() {
            self.take_frame(frame);
        }
        match worker.finish() {
            Ok(sim) if finished => {
                self.sim = Sim::Finished(Box::new(sim));
                self.state = State::Finished;
                self.rendered = None;
                self.hover_at = None;
            }
            result => {
                let reason = result
                    .err()
                    .unwrap_or_else(|| "it stopped early".to_string());
                let cells = std::mem::take(&mut self.start_cells);
                self.set_editing(&cells);
                self.start_cells = cells;
                self.report(format!(
                    "The simulation failed: {reason}\n\nThe starting cells are back for editing."
                ));
            }
        }
    }

    fn take_frame(&mut self, mut frame: Frame) {
        let rows = std::mem::take(&mut frame.history);
        self.history.truncate(frame.history_from as usize);
        self.history.extend(frame.history_from, &rows);
        self.history.truncate(frame.generation as usize + 1);
        self.frame = Some(frame);
        self.frame_is_new = true;
        self.awaiting_frame = false;
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

/// The catalogue, for reading. A panic elsewhere leaves it usable: a failed
/// change is rolled back before anything can panic.
fn read(catalogue: &RwLock<Catalogue>) -> RwLockReadGuard<'_, Catalogue> {
    catalogue.read().unwrap_or_else(PoisonError::into_inner)
}

/// Renders `u` into `rgba`, resized to `size`, and returns the picture.
fn draw<'a>(
    rgba: &'a mut Vec<u8>,
    u: &Universe,
    category: &dyn Fn(Cell) -> Option<Category>,
    view: &View,
    size: (usize, usize),
) -> (&'a [u8], (usize, usize)) {
    rgba.resize(size.0 * size.1 * 4, 0);
    render(u, category, view, size.0, size.1, rgba);
    (rgba.as_slice(), size)
}

/// [`draw`] for a universe whose cells `classifier` knows.
fn draw_classified<'a>(
    rgba: &'a mut Vec<u8>,
    u: &Universe,
    classifier: &Classifier,
    view: &View,
    size: (usize, usize),
) -> (&'a [u8], (usize, usize)) {
    rgba.resize(size.0 * size.1 * 4, 0);
    render_classified(u, classifier, view, size.0, size.1, rgba);
    (rgba.as_slice(), size)
}

/// The state as the toolbar shows it.
fn status(state: State, outcome: Option<Outcome>) -> &'static str {
    match (state, outcome) {
        (State::Editing, _) => "Editing",
        (State::Running, _) => "Running",
        (State::Paused, _) => "Paused",
        (State::Finished, Some(Outcome::StepLimit)) => "Finished — step limit reached",
        (State::Finished, _) => "Finished",
    }
}

fn speed_label(speed: Speed) -> String {
    match speed {
        Speed::PerSecond(n) => format!("{n}/s"),
        Speed::Instant => "Instant".to_string(),
    }
}

fn describe_rle_error(e: RleError) -> String {
    match e {
        RleError::Syntax(message) => format!("it is not a readable RLE pattern ({message})"),
        RleError::UnsupportedRule(rule) => {
            format!("its rule is {rule}; only B3/S23 patterns can be opened")
        }
    }
}

fn describe_catalogue_error(e: &CatalogueError) -> String {
    match e {
        CatalogueError::Io(e) => e.to_string(),
        CatalogueError::Corrupt(message) => message.clone(),
        other => format!("{other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowed_table() {
        use Action::*;
        use State::*;
        // Columns: Editing, Running, Paused, Finished.
        let table = [
            (NewSimulation, [true, true, true, true]),
            (Load, [true, true, true, true]),
            (Start, [true, false, false, false]),
            (Pause, [false, true, false, false]),
            (Resume, [false, false, true, false]),
            (Step, [true, true, true, false]),
            (Draw, [true, false, false, false]),
            (Select, [true, false, false, false]),
            (EditCells, [true, false, false, false]),
            (PanRightDrag, [false, true, true, true]),
            (NamePattern, [false, false, false, true]),
            (Animate, [false, true, true, true]),
            (StepBack, [false, true, true, false]),
            (Restart, [false, true, true, true]),
        ];
        let mut cases = 0;
        for (action, row) in table {
            for (state, expected) in [Editing, Running, Paused, Finished].into_iter().zip(row) {
                assert_eq!(allowed(state, action), expected, "{state:?} {action:?}");
                cases += 1;
            }
        }
        assert_eq!(cases, 56);
    }

    use std::time::Instant;

    use crate::dialogs::NAMING_DISABLED;
    use eframe::egui::{Pos2, RawInput, Vec2};
    use life_core::Rect;
    use life_core::shape::translate;
    use life_core::soup::{Symmetry, generate};

    const BLOCK: [Cell; 4] = [(0, 0), (1, 0), (0, 1), (1, 1)];

    fn app() -> App {
        App::with_catalogue(Ok(Catalogue::etalon()))
    }

    /// A window with an 800×600 canvas area beside the statistics panel.
    fn screen() -> egui::Rect {
        egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(PANEL_WIDTH + 800.0, 600.0))
    }

    /// The point `(x, y)` of the area beside the panel.
    const fn beside_panel(x: f32, y: f32) -> Pos2 {
        Pos2::new(PANEL_WIDTH + x, y)
    }

    /// One UI frame of the window.
    fn run_frame(ctx: &egui::Context, app: &mut App) {
        run_frame_with(ctx, app, Vec::new());
    }

    /// Returns what the frame asked of the platform.
    fn run_frame_with(
        ctx: &egui::Context,
        app: &mut App,
        events: Vec<egui::Event>,
    ) -> Vec<egui::OutputCommand> {
        let input = RawInput {
            screen_rect: Some(screen()),
            events,
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| app.show(ui));
        let commands = output.platform_output.commands.clone();
        output.drop_without_applying_deltas();
        commands
    }

    /// Runs frames until `done` holds.
    fn run_until(ctx: &egui::Context, app: &mut App, done: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(app) {
            assert!(Instant::now() < deadline, "stuck in {:?}", app.state);
            run_frame(ctx, app);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn population(app: &App) -> u64 {
        match &app.sim {
            Sim::Editing(u) => u.population(),
            Sim::Finished(sim) => sim.universe.population(),
            Sim::Live(_) => panic!("live"),
        }
    }

    fn rect_form(m: &str, p: &str) -> NewSimForm {
        NewSimForm {
            template_kind: 1,
            m: m.into(),
            n: "100".into(),
            r: "1".into(),
            p: p.into(),
            count: "1".into(),
            symmetry: Symmetry::None,
            seed: "7".into(),
        }
    }

    #[test]
    fn opens_editing_with_the_new_dialog() {
        let (ctx, mut app) = (egui::Context::default(), app());
        run_frame(&ctx, &mut app);
        assert_eq!(app.state, State::Editing);
        assert!(app.form_open);
        assert_eq!(app.form.template_kind, dialogs::EMPTY_TEMPLATE);
        assert_eq!(dialogs::TEMPLATES[0], "Empty");
        assert_eq!(population(&app), 0);
        assert!(app.error.is_none());
        assert!(app.naming_enabled);
    }

    #[test]
    fn form_ok_makes_an_editing_soup_and_fits_the_view() {
        let (ctx, mut app) = (egui::Context::default(), app());
        run_frame(&ctx, &mut app);
        app.form = rect_form("100", "0.5");
        app.accept_form();
        let expected = generate(&app.form.parse().unwrap());
        assert!(!app.form_open);
        assert_eq!(app.state, State::Editing);
        assert_eq!(population(&app), expected.len() as u64);
        run_frame(&ctx, &mut app);
        run_frame(&ctx, &mut app);
        assert!(app.size.0 > 0 && app.size.1 > 0, "{:?}", app.size);
        let Sim::Editing(u) = &app.sim else { panic!() };
        let size_px = (app.size.0 as f32, app.size.1 as f32);
        assert_eq!(app.view, View::fit(u.bounds(), size_px));
        // The picture is white on black: nothing is classified before Start.
        assert_eq!(app.rendered, Some((app.view, app.size)));
        assert!(app.rgba.chunks(4).any(|p| p == crate::render::WHITE));
        assert!(
            app.rgba
                .chunks(4)
                .all(|p| p == crate::render::WHITE || p == crate::render::BLACK)
        );
    }

    #[test]
    fn new_dialog_draws_a_fresh_seed_and_keeps_the_rest() {
        let (ctx, mut app) = (egui::Context::default(), app());
        run_frame(&ctx, &mut app);
        app.form = rect_form("20", "0.4");
        app.accept_form();
        let first = app.form.clone();
        app.open_form();
        assert!(app.form_open);
        assert_ne!(app.form.seed, first.seed);
        let kept = NewSimForm {
            seed: first.seed.clone(),
            ..app.form.clone()
        };
        assert_eq!(kept, first);
        // Opening it again while it is open leaves what is typed.
        app.form.seed = "42".into();
        app.open_form();
        assert_eq!(app.form.seed, "42");
        app.accept_form();
        let typed = generate(&app.form.parse().unwrap());
        assert_eq!(app.form.parse().unwrap().seed, 42);
        assert_eq!(population(&app), typed.len() as u64);
        assert!(!app.form_open);
    }

    #[test]
    fn invalid_form_keeps_the_dialog_open() {
        let (ctx, mut app) = (egui::Context::default(), app());
        run_frame(&ctx, &mut app);
        app.form = rect_form("0", "0.5");
        app.accept_form();
        assert!(app.form_open);
        let message = app.form_error.clone().expect("a message");
        assert!(message.starts_with("m "), "{message}");
        run_frame(&ctx, &mut app);
        assert!(app.form_open);
    }

    #[test]
    fn block_runs_to_finished() {
        let (ctx, mut app) = (egui::Context::default(), app());
        app.form_open = false;
        app.set_editing(&BLOCK);
        run_frame(&ctx, &mut app);
        app.start(&ctx);
        assert_eq!(app.state, State::Running);
        run_until(&ctx, &mut app, |a| a.state == State::Finished);
        let frame = app.frame.as_ref().expect("a frame");
        assert_eq!(frame.outcome, Some(Outcome::Settled));
        assert_eq!(status(app.state, frame.outcome), "Finished");
        assert_eq!(app.history.rows.len() as u64, frame.generation + 1);
        assert_eq!(app.history.y_max(), 4);
        assert_eq!(population(&app), 4);
        // Rendered on the UI thread now, in the still life yellow.
        run_frame(&ctx, &mut app);
        assert!(app.rgba.chunks(4).any(|p| p == crate::render::YELLOW));
    }

    #[test]
    fn hover_names_a_block_when_finished() {
        let (ctx, mut app) = (egui::Context::default(), app());
        app.form_open = false;
        app.set_editing(&BLOCK);
        run_frame(&ctx, &mut app);
        app.start(&ctx);
        run_until(&ctx, &mut app, |a| a.state == State::Finished);
        assert!(app.hover.is_empty());
        // The fitted block fills the middle of the canvas, below the toolbar.
        let middle = egui::Event::PointerMoved(beside_panel(400.0, 320.0));
        run_frame_with(&ctx, &mut app, vec![middle]);
        assert!(
            app.cursor.is_some_and(|c| BLOCK.contains(&c)),
            "{:?}",
            app.cursor
        );
        assert_eq!(app.hover, ["block"]);
        let corner = egui::Event::PointerMoved(beside_panel(5.0, 590.0));
        run_frame_with(&ctx, &mut app, vec![corner]);
        assert!(app.hover.is_empty());
    }

    #[test]
    fn hover_names_a_block_while_paused() {
        let mut cells = BLOCK.to_vec();
        // Keeps the run going while the block is confirmed.
        cells.extend(at("b2o$2o$bo!", 40, 0));
        let (ctx, mut app) = editing(&cells);
        app.start(&ctx);
        run_until(&ctx, &mut app, |a| {
            a.frame.as_ref().is_some_and(|f| f.generation >= 2)
        });
        app.pause(true);
        assert_eq!(app.state, State::Paused);
        let on_block = egui::Event::PointerMoved(pos_of(&app, (0, 0)));
        run_frame_with(&ctx, &mut app, vec![on_block]);
        run_until(&ctx, &mut app, |a| {
            a.frame.as_ref().is_some_and(|f| !f.hover.is_empty())
        });
        assert_eq!(app.frame.as_ref().unwrap().hover, ["block"]);
    }

    #[test]
    fn wheel_zooms_at_the_pointer() {
        let (ctx, mut app) = (egui::Context::default(), app());
        app.form = rect_form("100", "0.5");
        app.accept_form();
        run_frame(&ctx, &mut app);
        let before = app.view.px_per_cell;
        let wheel = |y| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: Vec2::new(0.0, y),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        };
        let pointer = egui::Event::PointerMoved(beside_panel(400.0, 320.0));
        run_frame_with(&ctx, &mut app, vec![pointer, wheel(1.0)]);
        assert!((app.view.px_per_cell / before - 1.25).abs() < 1e-9);
        // Out to the limit: the whole soup in one pixel.
        for _ in 0..60 {
            run_frame_with(&ctx, &mut app, vec![wheel(-1.0)]);
        }
        let Sim::Editing(u) = &app.sim else { panic!() };
        let size_px = (app.size.0 as f32, app.size.1 as f32);
        assert_eq!(app.view.px_per_cell, View::limits(size_px, u.bounds()).0);
    }

    #[test]
    fn empty_soup_finishes() {
        let (ctx, mut app) = (egui::Context::default(), app());
        app.form = rect_form("10", "0");
        app.accept_form();
        assert_eq!(population(&app), 0);
        run_frame(&ctx, &mut app);
        app.start(&ctx);
        run_until(&ctx, &mut app, |a| a.state == State::Finished);
        assert_eq!(app.frame.as_ref().map(|f| f.generation), Some(0));
    }

    #[test]
    fn empty_template_gives_a_blank_board_to_draw_on() {
        let (ctx, mut app) = editing(&BLOCK);
        app.open_form();
        app.form = NewSimForm {
            template_kind: dialogs::EMPTY_TEMPLATE,
            // None of the fields is used.
            m: "junk".into(),
            seed: "junk".into(),
            ..rect_form("10", "0.5")
        };
        run_frame(&ctx, &mut app);
        run_frame(&ctx, &mut app);
        assert!(shown(&ctx, &mut app, "Empty"));
        assert!(!shown(&ctx, &mut app, "Seed"));
        assert!(!shown(&ctx, &mut app, "Symmetry"));
        click_text(&ctx, &mut app, "OK");
        assert!(!app.form_open);
        assert_eq!(app.state, State::Editing);
        assert_eq!(population(&app), 0);
    }

    #[test]
    fn pause_and_resume() {
        let (ctx, mut app) = (egui::Context::default(), app());
        app.form = rect_form("100", "0.5");
        app.accept_form();
        run_frame(&ctx, &mut app);
        app.start(&ctx);
        run_until(&ctx, &mut app, |a| {
            a.frame.as_ref().is_some_and(|f| f.generation > 0)
        });
        app.pause(true);
        assert_eq!(app.state, State::Paused);
        assert!(allowed(app.state, Action::Resume));
        // The answer to the last request may still be on its way.
        std::thread::sleep(Duration::from_millis(100));
        run_frame(&ctx, &mut app);
        let paused_at = app.frame.as_ref().unwrap().generation;
        std::thread::sleep(Duration::from_millis(200));
        app.view.pan_px((1.0, 0.0));
        run_until(&ctx, &mut app, |a| !a.awaiting_frame);
        assert_eq!(app.frame.as_ref().unwrap().generation, paused_at);
        app.pause(false);
        assert_eq!(app.state, State::Running);
        run_until(&ctx, &mut app, |a| {
            a.frame.as_ref().unwrap().generation > paused_at
        });
    }

    #[test]
    fn step_button_takes_one_tick_at_a_time() {
        let mut cells = BLOCK.to_vec();
        cells.extend(at("b2o$2o$bo!", 40, 0));
        let (ctx, mut app) = editing(&cells);
        let at_generation = |n| move |a: &App| a.frame.as_ref().is_some_and(|f| f.generation == n);
        for generation in 1..=3 {
            click_text(&ctx, &mut app, "Step");
            assert_eq!(app.state, State::Paused);
            run_until(&ctx, &mut app, at_generation(generation));
        }
        std::thread::sleep(Duration::from_millis(100));
        run_frame(&ctx, &mut app);
        assert_eq!(app.frame.as_ref().unwrap().generation, 3);
        assert_eq!(app.history.rows.len(), 4);
    }

    #[test]
    fn step_button_pauses_a_running_simulation() {
        let (ctx, mut app) = editing(&at("b2o$2o$bo!", 0, 0));
        app.start(&ctx);
        click_text(&ctx, &mut app, "Step");
        assert_eq!(app.state, State::Paused);
    }

    const R_PENTOMINO: &str = "b2o$2o$bo!";

    fn at_generation(n: u64) -> impl Fn(&App) -> bool {
        move |a: &App| a.frame.as_ref().is_some_and(|f| f.generation == n)
    }

    fn generation(app: &App) -> u64 {
        app.frame.as_ref().expect("a frame").generation
    }

    /// The cells being edited, sorted.
    fn edited_cells(app: &App) -> Vec<Cell> {
        let Sim::Editing(universe) = &app.sim else {
            panic!("not editing");
        };
        let mut cells = universe.cells();
        cells.sort();
        cells
    }

    #[test]
    fn step_back_button_goes_back_one_tick() {
        let mut cells = BLOCK.to_vec();
        cells.extend(at(R_PENTOMINO, 40, 0));
        let (ctx, mut app) = editing(&cells);
        for n in 1..=3 {
            click_text(&ctx, &mut app, "Step");
            run_until(&ctx, &mut app, at_generation(n));
        }
        click_text(&ctx, &mut app, "Step back");
        run_until(&ctx, &mut app, at_generation(2));
        assert_eq!(app.state, State::Paused);
        assert_eq!(app.history.rows.len(), 3);
        click_text(&ctx, &mut app, "Step");
        run_until(&ctx, &mut app, at_generation(3));
        assert_eq!(app.history.rows.len(), 4);
    }

    #[test]
    fn step_back_does_nothing_at_generation_zero() {
        let (ctx, mut app) = editing(&at(R_PENTOMINO, 0, 0));
        click_text(&ctx, &mut app, "Step");
        run_until(&ctx, &mut app, at_generation(1));
        click_text(&ctx, &mut app, "Step back");
        run_until(&ctx, &mut app, at_generation(0));
        click_text(&ctx, &mut app, "Step back");
        std::thread::sleep(Duration::from_millis(100));
        run_frame(&ctx, &mut app);
        assert_eq!(generation(&app), 0);
        assert_eq!(app.history.rows.len(), 1);
    }

    #[test]
    fn step_back_button_pauses_a_running_simulation() {
        let (ctx, mut app) = editing(&at(R_PENTOMINO, 0, 0));
        app.speed = Speed::PerSecond(500);
        click_text(&ctx, &mut app, "Start");
        run_until(&ctx, &mut app, |a| {
            a.frame.as_ref().is_some_and(|f| f.generation > 20)
        });
        click_text(&ctx, &mut app, "Step back");
        assert_eq!(app.state, State::Paused);
        // A fresh frame, asked for once the step back has been taken.
        let fresh = |ctx: &egui::Context, app: &mut App| {
            std::thread::sleep(Duration::from_millis(100));
            app.requested = None;
            run_frame(ctx, app);
            run_until(ctx, app, |a| !a.awaiting_frame);
            generation(app)
        };
        let paused_at = fresh(&ctx, &mut app);
        // At 500 a second, a run that went on would be 50 generations further.
        assert_eq!(fresh(&ctx, &mut app), paused_at);
        assert_eq!(app.state, State::Paused);
    }

    #[test]
    fn a_step_back_closes_the_pattern_window() {
        let (ctx, mut app) = paused_on_galaxy();
        let before = generation(&app);
        click_text(&ctx, &mut app, "Step");
        run_until(&ctx, &mut app, |a| generation(a) > before);
        let label = app.frame.as_ref().unwrap().ranked[0].name.clone();
        click_text(&ctx, &mut app, &label);
        assert_eq!(picked(&app), Some(&key(GALAXY)));
        // The window is modal: a click on the toolbar would only close it, so
        // the step back is taken directly.
        app.step_back(&ctx);
        assert!(app.pattern_dialog.is_none());
        assert_eq!(app.state, State::Paused);
    }

    #[test]
    fn restart_gives_the_starting_cells_back_for_editing() {
        let cells = at(R_PENTOMINO, 0, 0);
        let mut cases = Vec::new();
        // Finished.
        let (ctx, app) = finish(app(), &BLOCK);
        assert_eq!(app.state, State::Finished);
        cases.push((ctx, app, BLOCK.to_vec()));
        // Paused.
        let (ctx, mut app) = editing(&cells);
        click_text(&ctx, &mut app, "Step");
        run_until(&ctx, &mut app, at_generation(1));
        assert_eq!(app.state, State::Paused);
        cases.push((ctx, app, cells.clone()));
        // Running.
        let (ctx, mut app) = editing(&cells);
        app.speed = Speed::PerSecond(500);
        click_text(&ctx, &mut app, "Start");
        run_until(&ctx, &mut app, |a| a.frame.is_some());
        assert_eq!(app.state, State::Running);
        cases.push((ctx, app, cells.clone()));
        for (ctx, mut app, mut expected) in cases {
            // Moved away from the fitted view, which a refit would bring back.
            let view = View {
                centre: (app.view.centre.0 + 37.0, app.view.centre.1 - 23.0),
                px_per_cell: app.view.px_per_cell * 3.0,
            };
            app.view = view;
            let speed = app.speed;
            click_text(&ctx, &mut app, "Restart");
            run_frame(&ctx, &mut app);
            assert_eq!(app.state, State::Editing);
            expected.sort();
            assert_eq!(edited_cells(&app), expected);
            assert_eq!(app.view, view);
            assert!(app.frame.is_none());
            assert!(app.history.rows.is_empty());
            assert_eq!(app.speed, speed);
        }
    }

    #[test]
    fn a_restarted_soup_runs_again() {
        let (ctx, mut app) = finish(app(), &BLOCK);
        click_text(&ctx, &mut app, "Restart");
        assert_eq!(app.state, State::Editing);
        click_text(&ctx, &mut app, "Start");
        run_until(&ctx, &mut app, |a| a.state == State::Finished);
        assert_eq!(population(&app), 4);
    }

    #[test]
    fn restart_right_after_a_step_back() {
        let cells = at(R_PENTOMINO, 0, 0);
        let (ctx, mut app) = editing(&cells);
        for n in 1..=12 {
            click_text(&ctx, &mut app, "Step");
            run_until(&ctx, &mut app, at_generation(n));
        }
        click_text(&ctx, &mut app, "Step back");
        click_text(&ctx, &mut app, "Restart");
        assert_eq!(app.state, State::Editing);
        let mut sorted = cells;
        sorted.sort();
        assert_eq!(edited_cells(&app), sorted);
    }

    #[test]
    fn paused_and_unchanged_sends_no_request() {
        let (ctx, mut app) = (egui::Context::default(), app());
        app.set_editing(&BLOCK);
        app.form_open = false;
        run_frame(&ctx, &mut app);
        app.start(&ctx);
        app.pause(true);
        run_until(&ctx, &mut app, |a| a.frame.is_some() && !a.awaiting_frame);
        let requested = app.requested;
        run_frame(&ctx, &mut app);
        run_frame(&ctx, &mut app);
        assert!(!app.awaiting_frame);
        assert_eq!(app.requested.map(|r| r.view), requested.map(|r| r.view));
    }

    #[test]
    fn load_reads_rle_into_editing() {
        let (ctx, mut app) = (egui::Context::default(), app());
        run_frame(&ctx, &mut app);
        app.loaded(
            "block.rle",
            Ok("x = 2, y = 2, rule = B3/S23\n2o$2o!\n".into()),
        );
        assert!(app.error.is_none());
        assert_eq!(app.state, State::Editing);
        assert_eq!(population(&app), 4);
        app.loaded("empty.rle", Ok("x = 0, y = 0, rule = B3/S23\n!\n".into()));
        assert!(app.error.is_none());
        assert_eq!(population(&app), 0);
    }

    #[test]
    fn failed_load_leaves_a_running_simulation_alone() {
        let (ctx, mut app) = (egui::Context::default(), app());
        app.form = rect_form("100", "0.5");
        app.accept_form();
        run_frame(&ctx, &mut app);
        app.start(&ctx);
        run_until(&ctx, &mut app, |a| a.frame.is_some());
        for (name, text) in [
            ("notes.txt", Ok("just some text".to_string())),
            (
                "other.rle",
                Ok("x = 1, y = 1, rule = B36/S23\no!".to_string()),
            ),
            ("gone.rle", Err("file not found".to_string())),
        ] {
            app.error = None;
            app.loaded(name, text);
            let message = app.error.clone().expect("an error");
            assert!(
                message.starts_with(&format!("Could not open {name}: ")),
                "{message}"
            );
            assert_eq!(app.state, State::Running);
            assert!(matches!(app.sim, Sim::Live(_)));
        }
        let before = app.frame.as_ref().unwrap().generation;
        run_until(&ctx, &mut app, |a| {
            a.frame.as_ref().unwrap().generation > before
        });
    }

    #[test]
    fn new_simulation_replaces_a_running_one() {
        let (ctx, mut app) = (egui::Context::default(), app());
        app.set_editing(&BLOCK);
        run_frame(&ctx, &mut app);
        app.start(&ctx);
        app.form = rect_form("10", "0.5");
        app.accept_form();
        assert_eq!(app.state, State::Editing);
        assert!(matches!(app.sim, Sim::Editing(_)));
        assert!(app.frame.is_none() && app.history.rows.is_empty());
    }

    #[test]
    fn corrupt_catalogue_is_reported_and_naming_disabled() {
        let ctx = egui::Context::default();
        let mut app = App::with_catalogue(Err(CatalogueError::Corrupt(
            "expected value at line 1".into(),
        )));
        run_frame(&ctx, &mut app);
        let message = app.error.clone().expect("an error");
        let path = Catalogue::default_path().display().to_string();
        assert!(message.contains(&path), "{message}");
        assert!(message.contains("expected value at line 1"), "{message}");
        assert!(!app.naming_enabled);
        // No names at all, rather than a stand-in for the user's catalogue.
        assert!(app.catalogue.read().unwrap().entries().is_empty());
    }

    #[test]
    fn dead_worker_gives_the_cells_back() {
        let (ctx, mut app) = (egui::Context::default(), app());
        app.form_open = false;
        app.set_editing(&BLOCK);
        run_frame(&ctx, &mut app);
        let sim = Simulation::new(&BLOCK, PatternIndex::new(&Catalogue::etalon()), EVICT_DELAY);
        let worker = Worker::spawn(sim, Arc::clone(&app.catalogue), Box::new(|| panic!("boom")));
        app.start_cells = BLOCK.to_vec();
        app.sim = Sim::Live(worker);
        app.state = State::Paused;
        app.view.pan_px((1.0, 0.0));
        run_until(&ctx, &mut app, |a| a.state == State::Editing);
        let message = app.error.clone().expect("an error");
        assert!(message.contains("boom"), "{message}");
        assert_eq!(population(&app), 4);
    }

    /// The texts one more UI frame paints inside the statistics panel.
    fn panel_texts(ctx: &egui::Context, app: &mut App) -> Vec<String> {
        let input = RawInput {
            screen_rect: Some(screen()),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| app.show(ui));
        let texts = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.pos.x < PANEL_WIDTH => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        output.drop_without_applying_deltas();
        texts
    }

    #[test]
    fn the_statistics_panel_follows_the_run() {
        let (ctx, mut app) = editing(&BLOCK);
        // The canvas has what the panel leaves.
        assert!((790..=800).contains(&app.size.0), "{:?}", app.size);
        let has = |texts: &[String], wanted: &str| texts.iter().any(|t| t == wanted);
        let before = panel_texts(&ctx, &mut app);
        assert!(has(&before, "Generation 0"), "{before:?}");
        assert!(!has(&before, "block"), "{before:?}");
        app.start(&ctx);
        run_until(&ctx, &mut app, |a| a.state == State::Finished);
        run_frame(&ctx, &mut app);
        let generation = app.frame.as_ref().unwrap().generation;
        let after = panel_texts(&ctx, &mut app);
        assert!(
            has(&after, &format!("Generation {generation}")),
            "{after:?}"
        );
        assert!(has(&after, "block"), "{after:?}");
        assert!(!has(&after, "Ended on the step limit"), "{after:?}");
        // A new simulation forgets the run.
        app.set_editing(&BLOCK);
        assert!(app.history.rows.is_empty());
        assert_eq!(app.history.y_max(), 0);
        let again = panel_texts(&ctx, &mut app);
        assert!(!has(&again, "block"), "{again:?}");
    }

    #[test]
    fn a_finished_run_asks_for_no_more_frames() {
        let (ctx, mut app) = editing(&BLOCK);
        app.start(&ctx);
        run_until(&ctx, &mut app, |a| a.state == State::Finished);
        let quiet = (0..20).any(|_| {
            let input = RawInput {
                screen_rect: Some(screen()),
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| app.show(ui));
            let idle = output
                .viewport_output
                .values()
                .all(|v| !v.repaint_delay.is_zero());
            output.drop_without_applying_deltas();
            idle
        });
        assert!(quiet, "repaints for ever");
    }

    #[test]
    fn status_names_the_step_limit() {
        assert_eq!(
            status(State::Finished, Some(Outcome::StepLimit)),
            "Finished — step limit reached"
        );
        assert_eq!(status(State::Paused, None), "Paused");
    }

    #[test]
    fn speed_labels() {
        let labels: Vec<String> = SPEEDS.iter().map(|&s| speed_label(s)).collect();
        assert_eq!(labels[0], "1/s");
        assert_eq!(labels[8], "Instant");
        assert_eq!(app().speed, Speed::PerSecond(1));
    }

    /// Two points of the canvas, far enough apart to be a drag.
    const FROM: Pos2 = beside_panel(200.0, 250.0);
    const TO: Pos2 = beside_panel(600.0, 350.0);
    const GLIDER_RLE: &str = "bo$2bo$3o!";

    /// An app editing `cells`, with no dialog, laid out.
    fn editing(cells: &[Cell]) -> (egui::Context, App) {
        let (ctx, mut app) = (egui::Context::default(), app());
        app.form_open = false;
        app.set_editing(cells);
        for _ in 0..3 {
            run_frame(&ctx, &mut app);
        }
        (ctx, app)
    }

    /// Moves the pointer to `pos`; the cell there.
    fn point(ctx: &egui::Context, app: &mut App, pos: Pos2) -> Cell {
        run_frame_with(ctx, app, vec![egui::Event::PointerMoved(pos)]);
        app.cursor.expect("over the canvas")
    }

    fn button(pos: Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// Presses at `from`, moves to `to` and releases, a frame for each.
    fn drag(ctx: &egui::Context, app: &mut App, by: egui::PointerButton, from: Pos2, to: Pos2) {
        point(ctx, app, from);
        run_frame_with(ctx, app, vec![button(from, by, true)]);
        run_frame_with(ctx, app, vec![egui::Event::PointerMoved(to)]);
        run_frame_with(ctx, app, vec![button(to, by, false)]);
        run_frame(ctx, app);
    }

    fn universe(app: &App) -> &Universe {
        let Sim::Editing(u) = &app.sim else {
            panic!("not editing")
        };
        u
    }

    fn line(from: Cell, to: Cell) -> Vec<Cell> {
        let mut u = Universe::new();
        Editor::default().drag_draw(&mut u, from, to, true);
        u.cells()
    }

    fn drawn_white(app: &App) -> bool {
        app.rgba.chunks(4).any(|p| p == crate::render::WHITE)
    }

    use egui::PointerButton::{Middle, Primary, Secondary};

    #[test]
    fn left_drag_draws_and_right_drag_erases() {
        let (ctx, mut app) = editing(&[]);
        let (a, b) = (point(&ctx, &mut app, FROM), point(&ctx, &mut app, TO));
        let view = app.view;
        drag(&ctx, &mut app, Primary, FROM, TO);
        assert_eq!(universe(&app).cells(), line(a, b));
        assert_eq!(app.view, view);
        assert!(drawn_white(&app), "not redrawn");
        drag(&ctx, &mut app, Secondary, FROM, TO);
        assert_eq!(population(&app), 0);
        assert_eq!(app.view, view, "right drag must not pan while editing");
        assert!(!drawn_white(&app), "not redrawn");
    }

    #[test]
    fn a_click_draws_one_cell() {
        let (ctx, mut app) = editing(&[]);
        let a = point(&ctx, &mut app, FROM);
        let click = vec![button(FROM, Primary, true), button(FROM, Primary, false)];
        run_frame_with(&ctx, &mut app, click);
        assert_eq!(universe(&app).cells(), [a]);
        run_frame(&ctx, &mut app);
        let b = point(&ctx, &mut app, TO);
        run_frame_with(&ctx, &mut app, vec![button(TO, Primary, true)]);
        run_frame_with(&ctx, &mut app, vec![button(TO, Primary, false)]);
        // Two strokes, not one line between them.
        assert_eq!(population(&app), 2);
        assert!(universe(&app).get(b));
    }

    #[test]
    fn a_drag_stops_at_the_edge_of_the_canvas() {
        let (ctx, mut app) = editing(&[]);
        // The toolbar is above the canvas.
        let top = app
            .view
            .cell_at((app.size.0 as f32, app.size.1 as f32), (0.0, 0.0));
        drag(&ctx, &mut app, Primary, FROM, beside_panel(200.0, 1.0));
        let bounds = universe(&app).bounds().expect("drawn");
        assert_eq!(bounds.y0, top.1);
    }

    #[test]
    fn a_click_that_closes_the_speed_list_draws_nothing() {
        let (ctx, mut app) = editing(&[]);
        click_text(&ctx, &mut app, "1/s");
        assert!(egui::Popup::is_any_open(&ctx), "the list did not open");
        click(&ctx, &mut app, FROM);
        assert!(!egui::Popup::is_any_open(&ctx), "the list did not close");
        assert_eq!(population(&app), 0);
        click(&ctx, &mut app, FROM);
        assert_eq!(population(&app), 1);
    }

    #[test]
    fn middle_drag_pans_and_draws_nothing() {
        let (ctx, mut app) = editing(&[]);
        let view = app.view;
        drag(&ctx, &mut app, Middle, FROM, TO);
        assert_ne!(app.view, view);
        assert_eq!(population(&app), 0);
    }

    #[test]
    fn select_tool_drag_selects_and_edits_nothing() {
        let (ctx, mut app) = editing(&[]);
        app.tool = Tool::Select;
        let (a, b) = (point(&ctx, &mut app, FROM), point(&ctx, &mut app, TO));
        let expected = Some(Rect {
            x0: a.0,
            y0: a.1,
            x1: b.0,
            y1: b.1,
        });
        for (by, from, to) in [(Primary, FROM, TO), (Secondary, TO, FROM)] {
            app.editor.clear();
            drag(&ctx, &mut app, by, from, to);
            assert_eq!(app.editor.tool_selection, expected, "{by:?}");
            assert_eq!(population(&app), 0);
        }
    }

    #[test]
    fn the_selection_is_outlined() {
        let (ctx, mut app) = editing(&BLOCK);
        let outlined = |app: &mut App| {
            let input = RawInput {
                screen_rect: Some(screen()),
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| app.show(ui));
            let found = output.shapes.iter().any(
                |s| matches!(&s.shape, egui::Shape::Rect(r) if r.stroke.color == canvas::SELECTION),
            );
            output.drop_without_applying_deltas();
            found
        };
        assert!(!outlined(&mut app));
        app.tool = Tool::Select;
        app.editor.begin_select((0, 0));
        assert!(outlined(&mut app));
    }

    #[test]
    fn copy_puts_the_selection_on_the_clipboard() {
        let (ctx, mut app) = editing(&BLOCK);
        let copied = |commands: Vec<egui::OutputCommand>| {
            commands.into_iter().find_map(|c| match c {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            })
        };
        let none = run_frame_with(&ctx, &mut app, vec![egui::Event::Copy]);
        assert_eq!(copied(none), None);
        app.tool = Tool::Select;
        app.editor.begin_select((-5, -5));
        app.editor.drag_select((5, 5));
        let commands = run_frame_with(&ctx, &mut app, vec![egui::Event::Copy]);
        let text = copied(commands).expect("copied");
        assert_eq!(life_core::rle::parse(&text).unwrap().cells.len(), 4);
    }

    #[test]
    fn paste_lands_at_the_cursor_redraws_and_starts() {
        let (ctx, mut app) = editing(&[]);
        let a = point(&ctx, &mut app, FROM);
        let paste = egui::Event::Paste(GLIDER_RLE.into());
        run_frame_with(&ctx, &mut app, vec![paste]);
        assert!(app.error.is_none());
        assert_eq!(population(&app), 5);
        let bounds = universe(&app).bounds().unwrap();
        assert_eq!((bounds.x0, bounds.y0), a);
        run_frame(&ctx, &mut app);
        assert!(drawn_white(&app), "not redrawn");
        let cells = universe(&app).cells();
        app.start(&ctx);
        assert_eq!(app.start_cells, cells);
    }

    #[test]
    fn paste_off_the_canvas_does_nothing() {
        let (ctx, mut app) = editing(&[]);
        run_frame_with(&ctx, &mut app, vec![egui::Event::Paste(GLIDER_RLE.into())]);
        assert_eq!(population(&app), 0);
    }

    #[test]
    fn paste_of_garbage_is_reported() {
        let (ctx, mut app) = editing(&BLOCK);
        point(&ctx, &mut app, FROM);
        run_frame_with(&ctx, &mut app, vec![egui::Event::Paste("hello".into())]);
        let message = app.error.clone().expect("an error");
        assert!(message.starts_with("Could not paste: "), "{message}");
        assert_eq!(population(&app), 4);
    }

    #[test]
    fn a_dialog_takes_the_shortcuts_and_the_mouse() {
        let (ctx, mut app) = editing(&[]);
        point(&ctx, &mut app, FROM);
        app.error = Some("something".into());
        for _ in 0..2 {
            run_frame(&ctx, &mut app);
        }
        let paste = egui::Event::Paste(GLIDER_RLE.into());
        run_frame_with(&ctx, &mut app, vec![paste.clone()]);
        assert_eq!(population(&app), 0);
        app.error = None;
        app.form_open = true;
        for _ in 0..2 {
            run_frame(&ctx, &mut app);
        }
        // Beside the dialog, on the dimmed canvas.
        let beside = beside_panel(20.0, 550.0);
        run_frame_with(&ctx, &mut app, vec![egui::Event::PointerMoved(beside)]);
        run_frame_with(&ctx, &mut app, vec![paste]);
        run_frame_with(&ctx, &mut app, vec![button(beside, Primary, true)]);
        run_frame_with(&ctx, &mut app, vec![button(beside, Primary, false)]);
        assert_eq!(population(&app), 0);
    }

    #[test]
    fn no_editing_after_start() {
        let (ctx, mut app) = editing(&BLOCK);
        app.tool = Tool::Select;
        app.editor.begin_select((0, 0));
        app.start(&ctx);
        app.pause(true);
        run_frame(&ctx, &mut app);
        assert_eq!(app.editor.tool_selection, None);
        let view = app.view;
        drag(&ctx, &mut app, Primary, FROM, TO);
        assert_eq!(app.editor.tool_selection, None);
        assert_eq!(app.view, view);
        drag(&ctx, &mut app, Secondary, FROM, TO);
        assert_ne!(app.view, view, "right drag pans once started");
        app.tool = Tool::Draw;
        point(&ctx, &mut app, FROM);
        run_frame_with(&ctx, &mut app, vec![egui::Event::Paste(GLIDER_RLE.into())]);
        app.pause(false);
        run_until(&ctx, &mut app, |a| a.state == State::Finished);
        drag(&ctx, &mut app, Primary, FROM, TO);
        run_frame_with(&ctx, &mut app, vec![egui::Event::Paste(GLIDER_RLE.into())]);
        assert_eq!(population(&app), 4);
    }

    /// Kok's galaxy, period 8, not in the builtin catalogue.
    const GALAXY: &str = "6ob2o$6ob2o$7b2o$2o5b2o$2o5b2o$2o5b2o$2o$2ob6o$2ob6o!";
    const BLOCK_RLE: &str = "2o$2o!";
    const PENTADECATHLON: &str = "bo$bo$obo$bo$bo$bo$bo$obo$bo$bo!";
    /// A very long barge: a still life whose box has empty corners.
    const BARGE: &str = "bo4b$obo3b$bobo2b$2bobob$3bobo$4bob!";

    fn at(rle: &str, x: i32, y: i32) -> Vec<Cell> {
        translate(&life_core::rle::parse(rle).unwrap().cells, (x, y))
    }

    /// `app` run to the end on `cells`, and laid out.
    fn finish(mut app: App, cells: &[Cell]) -> (egui::Context, App) {
        let ctx = egui::Context::default();
        app.form_open = false;
        app.set_editing(cells);
        for _ in 0..3 {
            run_frame(&ctx, &mut app);
        }
        app.start(&ctx);
        app.speed = Speed::Instant;
        let Sim::Live(worker) = &app.sim else {
            panic!()
        };
        worker.send(Cmd::SetSpeed(Speed::Instant));
        run_until(&ctx, &mut app, |a| a.state == State::Finished);
        for _ in 0..3 {
            run_frame(&ctx, &mut app);
        }
        (ctx, app)
    }

    /// Where the middle of `cell` shows.
    fn pos_of(app: &App, cell: Cell) -> Pos2 {
        let size = (app.size.0 as f32, app.size.1 as f32);
        let (x, y) = app.view.cell_origin_px(size, cell);
        let half = app.view.px_per_cell as f32 / 2.0;
        // The canvas is the bottom right of the window.
        let s = screen().max;
        Pos2::new(s.x - size.0 + x + half, s.y - size.1 + y + half)
    }

    fn click(ctx: &egui::Context, app: &mut App, pos: Pos2) {
        run_frame_with(ctx, app, vec![egui::Event::PointerMoved(pos)]);
        run_frame_with(ctx, app, vec![button(pos, Primary, true)]);
        run_frame_with(ctx, app, vec![button(pos, Primary, false)]);
        // Let a dialog that has just opened or closed be laid out.
        for _ in 0..2 {
            run_frame(ctx, app);
        }
    }

    /// Every text one more frame paints, with where it is.
    fn all_texts(ctx: &egui::Context, app: &mut App) -> Vec<(String, Pos2)> {
        let input = RawInput {
            screen_rect: Some(screen()),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| app.show(ui));
        let texts = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos)),
                _ => None,
            })
            .collect();
        output.drop_without_applying_deltas();
        texts
    }

    fn shown(ctx: &egui::Context, app: &mut App, text: &str) -> bool {
        all_texts(ctx, app).iter().any(|t| t.0 == text)
    }

    /// Clicks the text `wanted`: the last painted, so that of the top layer.
    fn click_text(ctx: &egui::Context, app: &mut App, wanted: &str) {
        let texts = all_texts(ctx, app);
        let (_, pos) = texts
            .iter()
            .rev()
            .find(|t| t.0 == wanted)
            .unwrap_or_else(|| panic!("no {wanted:?} in {texts:?}"));
        click(ctx, app, *pos + Vec2::new(3.0, 3.0));
    }

    fn picked(app: &App) -> Option<&PatternKey> {
        app.pattern_dialog.as_ref().map(|d| &d.pattern.key)
    }

    fn key(rle: &str) -> PatternKey {
        PatternKey::from_rle(rle).unwrap()
    }

    #[test]
    fn a_destroyed_pattern_can_be_picked() {
        // The block becomes half of a bi-block.
        let mut cells = at("2o$2o!", 0, 0);
        cells.extend([(5, -1), (6, -2), (6, 0), (7, 0), (8, -1), (8, 0)]);
        let (ctx, mut app) = finish(app(), &cells);
        click_text(&ctx, &mut app, "block");
        assert_eq!(picked(&app), Some(&key("2o$2o!")));
    }

    /// A copy of the reference catalogue in a temporary directory, and an app using it.
    fn saved_app() -> (tempfile::TempDir, std::path::PathBuf, App) {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("catalogue.json");
        let seed = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/catalogue_etalon.json"
        );
        std::fs::copy(seed, &path).expect("seeded");
        let app = App::with_catalogue(Catalogue::load(&path));
        (dir, path, app)
    }

    #[test]
    fn a_click_on_a_finished_pattern_opens_its_window() {
        let (ctx, mut app) = finish(app(), &BLOCK);
        let beside = pos_of(&app, (0, 0)) + Vec2::new(350.0, 0.0);
        click(&ctx, &mut app, beside);
        assert!(picked(&app).is_none() && app.chooser.is_none());
        let at = pos_of(&app, (0, 0));
        click(&ctx, &mut app, at);
        assert_eq!(picked(&app), Some(&key("2o$2o!")));
        for text in ["block", "Still life", "Close"] {
            assert!(shown(&ctx, &mut app, text), "{text}");
        }
        assert!(!shown(&ctx, &mut app, "Save"), "block has a name");
        click_text(&ctx, &mut app, "Close");
        assert!(picked(&app).is_none());
    }

    #[test]
    fn the_exit_button_closes_the_window() {
        let (ctx, mut app) = editing(&[]);
        let texts = all_texts(&ctx, &mut app);
        let (_, pos) = texts
            .iter()
            .find(|t| t.0 == "Exit")
            .expect("no Exit button");
        let pos = *pos + Vec2::new(3.0, 3.0);
        run_frame_with(&ctx, &mut app, vec![egui::Event::PointerMoved(pos)]);
        run_frame_with(&ctx, &mut app, vec![button(pos, Primary, true)]);
        let input = RawInput {
            screen_rect: Some(screen()),
            events: vec![button(pos, Primary, false)],
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| app.show(ui));
        let commands = output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .clone();
        output.drop_without_applying_deltas();
        assert!(
            commands.contains(&egui::ViewportCommand::Close),
            "{commands:?}"
        );
    }

    #[test]
    fn a_drag_on_a_finished_pattern_opens_nothing() {
        let (ctx, mut app) = finish(app(), &BLOCK);
        let away = Vec2::new(60.0, 40.0);
        // Pan buttons, clicked or dragged; a pan ends over the pattern too.
        for by in [Middle, Secondary] {
            for by_how_far in [Vec2::ZERO, away] {
                let from = pos_of(&app, (0, 0));
                drag(&ctx, &mut app, by, from, from + by_how_far);
                assert!(picked(&app).is_none(), "{by:?} {by_how_far:?}");
            }
        }
        // A left drag, ending on the pattern, is no click either.
        let on = pos_of(&app, (0, 0));
        drag(&ctx, &mut app, Primary, on + away, on);
        assert!(picked(&app).is_none());
        click(&ctx, &mut app, on);
        assert!(picked(&app).is_some());
    }

    #[test]
    fn several_boundaries_give_a_chooser() {
        let mut cells = at(BARGE, 0, 0);
        cells.extend(at(BARGE, 4, -4));
        let (ctx, mut app) = finish(app(), &cells);
        let shared = pos_of(&app, (4, 0));
        click(&ctx, &mut app, shared);
        assert!(picked(&app).is_none());
        assert_eq!(app.chooser.as_ref().map(Vec::len), Some(2));
        let name = app.frame.as_ref().unwrap().ranked[0].name.clone();
        assert!(shown(&ctx, &mut app, "Which pattern?"));
        click_text(&ctx, &mut app, &name);
        assert!(app.chooser.is_none());
        assert_eq!(picked(&app), Some(&key(BARGE)));
    }

    #[test]
    fn the_name_field_leaves_room_for_save() {
        let (ctx, mut app) = finish(app(), &at(GALAXY, 0, 0));
        let label = app.frame.as_ref().unwrap().ranked[0].name.clone();
        click_text(&ctx, &mut app, &label);
        let texts = all_texts(&ctx, &mut app);
        let pos = |wanted: &str| {
            texts
                .iter()
                .find(|t| t.0 == wanted)
                .unwrap_or_else(|| panic!("no {wanted:?} in {texts:?}"))
                .1
        };
        // The window's content is 320 points wide from the "Name" label; the
        // word "Save" is under 30 points wide.
        let (name, save) = (pos("Name"), pos("Save"));
        assert!(save.x + 30.0 <= name.x + 320.0, "{name:?} {save:?}");
    }

    #[test]
    fn naming_a_listed_pattern_updates_the_window_the_list_and_the_hover() {
        let (_dir, path, app) = saved_app();
        let (ctx, mut app) = finish(app, &at(GALAXY, 0, 0));
        let label = app.frame.as_ref().unwrap().ranked[0].name.clone();
        assert!(label.starts_with("unknown osc-"), "{label}");
        click_text(&ctx, &mut app, &label);
        assert_eq!(picked(&app), Some(&key(GALAXY)));
        assert!(shown(&ctx, &mut app, "Oscillator"));
        click_text(&ctx, &mut app, "Save");
        let error = app.pattern_dialog.as_ref().unwrap().error.clone();
        assert_eq!(error.as_deref(), Some("Enter a name."));
        assert!(shown(&ctx, &mut app, "Enter a name."));
        app.pattern_dialog.as_mut().unwrap().name_input = "galaxy".into();
        click_text(&ctx, &mut app, "Save");
        let texts = all_texts(&ctx, &mut app);
        let count = |wanted: &str| texts.iter().filter(|t| t.0 == wanted).count();
        // The list row and the window's heading.
        assert_eq!(count("galaxy"), 2, "{texts:?}");
        assert_eq!(count(&label), 0, "{texts:?}");
        assert_eq!(count("Save"), 0, "{texts:?}");
        click_text(&ctx, &mut app, "Close");
        let middle = beside_panel(400.0, 320.0);
        run_frame_with(&ctx, &mut app, vec![egui::Event::PointerMoved(middle)]);
        assert_eq!(app.hover, ["galaxy"]);
        let reloaded = Catalogue::load(&path).unwrap();
        assert_eq!(reloaded.name_of(&key(GALAXY)), Some("galaxy"));
    }

    #[test]
    fn a_name_reaches_the_evicted_ships() {
        let (_dir, _path, app) = saved_app();
        let mut cells = at(GLIDER_RLE, 30, 30);
        cells.extend(at(BLOCK_RLE, 0, 0));
        cells.extend(at(PENTADECATHLON, -30, 0));
        let (ctx, mut app) = finish(app, &cells);
        assert_eq!(app.frame.as_ref().unwrap().evicted, [("glider".into(), 1)]);
        // A row of a pattern no longer on the plane opens it all the same.
        click_text(&ctx, &mut app, "glider");
        assert_eq!(picked(&app), Some(&key(GLIDER_RLE)));
        assert!(shown(&ctx, &mut app, "Ship"));
    }

    #[test]
    fn a_typed_name_is_saved_on_enter() {
        let (_dir, path, app) = saved_app();
        let (ctx, mut app) = finish(app, &at(GALAXY, 0, 0));
        app.open_pattern(key(GALAXY));
        run_frame(&ctx, &mut app);
        run_frame(&ctx, &mut app);
        let (_, label) = all_texts(&ctx, &mut app)
            .into_iter()
            .find(|t| t.0 == "Name")
            .expect("a name field");
        click(&ctx, &mut app, label + Vec2::new(90.0, 5.0));
        let enter = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        run_frame_with(&ctx, &mut app, vec![egui::Event::Text("spiral".into())]);
        run_frame_with(&ctx, &mut app, vec![enter]);
        let reloaded = Catalogue::load(&path).unwrap();
        assert_eq!(reloaded.name_of(&key(GALAXY)), Some("spiral"));
    }

    #[test]
    fn no_naming_on_the_builtin_catalogue_after_a_load_error() {
        let app = App::with_catalogue(Err(CatalogueError::Corrupt("bad".into())));
        let (ctx, mut app) = finish(app, &at(GALAXY, 0, 0));
        app.error = None;
        run_frame(&ctx, &mut app);
        let label = app.frame.as_ref().unwrap().ranked[0].name.clone();
        click_text(&ctx, &mut app, &label);
        assert!(picked(&app).is_some());
        app.pattern_dialog.as_mut().unwrap().name_input = "galaxy".into();
        click_text(&ctx, &mut app, "Save");
        let catalogue = app.catalogue.read().unwrap();
        assert_eq!(catalogue.name_of(&key(GALAXY)), None);
        drop(catalogue);
        let save = all_texts(&ctx, &mut app)
            .into_iter()
            .find(|t| t.0 == "Save")
            .expect("still offered");
        run_frame_with(&ctx, &mut app, vec![egui::Event::PointerMoved(save.1)]);
        let tooltip = |t: &(String, Pos2)| t.0 == NAMING_DISABLED;
        let found = (0..60).any(|_| all_texts(&ctx, &mut app).iter().any(tooltip));
        assert!(found, "no tooltip");
    }

    #[test]
    fn objects_not_yet_confirmed_are_not_named_or_picked() {
        // A run stopped while the blinker is still a candidate, shown as "other".
        let mut app = app();
        app.form_open = false;
        let sim = Simulation::new(
            &at("3o!", 0, 0),
            PatternIndex::new(&Catalogue::etalon()),
            EVICT_DELAY,
        );
        app.sim = Sim::Finished(Box::new(sim));
        app.state = State::Finished;
        let ctx = egui::Context::default();
        run_frame(&ctx, &mut app);
        app.cursor = Some((1, 0));
        app.hover_at = None;
        assert!(app.update_hover());
        assert!(app.hover.is_empty(), "{:?}", app.hover);
        app.pick_at((1, 0));
        assert!(picked(&app).is_none() && app.chooser.is_none());
    }

    /// A run paused once its galaxy has been recognised and listed, long
    /// before its end.
    fn paused_on_galaxy() -> (egui::Context, App) {
        let mut cells = at(GALAXY, 0, 0);
        // Keeps the run going long after the galaxy is recognised.
        cells.extend(at("b2o$2o$bo!", 60, 0));
        let (ctx, mut app) = editing(&cells);
        // It is found after two periods, which takes a while at one per second.
        app.speed = Speed::PerSecond(60);
        app.start(&ctx);
        run_until(&ctx, &mut app, |a| {
            a.frame.as_ref().is_some_and(|f| !f.ranked.is_empty())
        });
        app.pause(true);
        assert_eq!(app.state, State::Paused, "it ran on to the end");
        run_until(&ctx, &mut app, |a| !a.awaiting_frame);
        run_frame(&ctx, &mut app);
        (ctx, app)
    }

    #[test]
    fn patterns_cannot_be_picked_on_the_canvas_before_the_end() {
        let (ctx, mut app) = paused_on_galaxy();
        let on_galaxy = pos_of(&app, (0, 0));
        click(&ctx, &mut app, on_galaxy);
        assert_eq!(app.cursor, Some((0, 0)));
        assert!(picked(&app).is_none() && app.chooser.is_none());
        // Nor by the call behind that click.
        app.pick_at((0, 0));
        assert!(picked(&app).is_none() && app.chooser.is_none());
    }

    #[test]
    fn a_listed_pattern_opens_its_window_without_naming_before_the_end() {
        let (ctx, mut app) = paused_on_galaxy();
        let label = app.frame.as_ref().unwrap().ranked[0].name.clone();
        click_text(&ctx, &mut app, &label);
        assert_eq!(picked(&app), Some(&key(GALAXY)));
        assert!(shown(&ctx, &mut app, "Close"));
        // The galaxy has no name, and none is asked for yet.
        assert!(!shown(&ctx, &mut app, "Name"));
        assert!(!shown(&ctx, &mut app, "Save"));
        // Nor while it runs on.
        app.pattern_dialog = None;
        app.pause(false);
        assert_eq!(app.state, State::Running);
        app.open_pattern(key(GALAXY));
        assert_eq!(picked(&app), Some(&key(GALAXY)));
        assert!(!shown(&ctx, &mut app, "Name"));
    }

    #[test]
    fn the_window_asks_for_a_name_once_the_run_ends() {
        let (ctx, mut app) = paused_on_galaxy();
        app.open_pattern(key(GALAXY));
        app.speed = Speed::Instant;
        let Sim::Live(worker) = &app.sim else {
            panic!()
        };
        worker.send(Cmd::SetSpeed(Speed::Instant));
        app.pause(false);
        run_until(&ctx, &mut app, |a| a.state == State::Finished);
        assert_eq!(picked(&app), Some(&key(GALAXY)));
        run_frame(&ctx, &mut app);
        assert!(shown(&ctx, &mut app, "Name"));
    }

    #[test]
    fn a_new_simulation_closes_the_window() {
        let (_ctx, mut app) = finish(app(), &BLOCK);
        app.open_pattern(key("2o$2o!"));
        assert!(picked(&app).is_some());
        app.set_editing(&BLOCK);
        assert!(picked(&app).is_none() && app.chooser.is_none());
    }

    /// The delay the next frame asks for, once any fading in is over.
    fn repaint_delay(ctx: &egui::Context, app: &mut App) -> Duration {
        let mut delay = Duration::ZERO;
        for _ in 0..30 {
            let input = RawInput {
                screen_rect: Some(screen()),
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| app.show(ui));
            delay = output
                .viewport_output
                .values()
                .map(|v| v.repaint_delay)
                .min()
                .expect("a viewport");
            output.drop_without_applying_deltas();
            if !delay.is_zero() {
                break;
            }
        }
        delay
    }

    #[test]
    fn only_an_animation_asks_for_repaints() {
        let mut cells = at(BLOCK_RLE, 0, 0);
        cells.extend(at(GALAXY, 20, 0));
        let (ctx, mut app) = finish(app(), &cells);
        app.open_pattern(key(BLOCK_RLE));
        assert_eq!(repaint_delay(&ctx, &mut app), Duration::MAX);
        app.open_pattern(key(GALAXY));
        let delay = repaint_delay(&ctx, &mut app);
        assert!(delay <= Duration::from_millis(125), "{delay:?}");
        app.pattern_dialog = None;
        assert_eq!(repaint_delay(&ctx, &mut app), Duration::MAX);
    }

    #[test]
    fn the_preview_animates() {
        let (ctx, mut app) = finish(app(), &at("3o!", 0, 0));
        app.open_pattern(key("3o!"));
        // The cells of the preview, at the start and one phase later.
        let mut preview = |age: u64| {
            let dialog = app.pattern_dialog.as_mut().expect("open");
            dialog.started = Instant::now() - Duration::from_millis(age);
            let input = RawInput {
                screen_rect: Some(screen()),
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| app.show(ui));
            let green = egui::Color32::from_rgb(0, 200, 0);
            let cells: Vec<egui::Rect> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Rect(r) if r.fill == green && r.rect.width() > 15.0 => {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect();
            output.drop_without_applying_deltas();
            cells
        };
        // Until the window has faded in.
        for _ in 0..30 {
            preview(0);
        }
        let (first, second) = (preview(0), preview(125));
        assert_eq!((first.len(), second.len()), (3, 3));
        assert!(first != second, "{first:?}");
    }

    #[test]
    fn the_selection_goes_with_the_draw_tool_and_a_new_simulation() {
        let (ctx, mut app) = editing(&BLOCK);
        app.tool = Tool::Select;
        app.editor.begin_select((0, 0));
        app.set_editing(&BLOCK);
        assert_eq!(app.editor.tool_selection, None);
        app.editor.begin_select((0, 0));
        app.tool = Tool::Draw;
        run_frame(&ctx, &mut app);
        assert_eq!(app.editor.tool_selection, None);
    }
}
