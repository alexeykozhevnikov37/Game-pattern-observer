//! The simulation thread and the commands and frames it exchanges with the UI.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, PoisonError, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use life_core::catalogue::{Catalogue, display_name};
use life_core::classifier::{Classifier, Counts, Object};
use life_core::pattern::{Category, PatternKey, Periodic, from_key};
use life_core::sim::{Outcome, Simulation};
use life_core::{Cell, Rect};

use crate::render::render_classified;
use crate::rewind::Rewind;
use crate::view::View;

/// How fast a running simulation goes.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Speed {
    PerSecond(u32),
    /// As fast as the engine can.
    Instant,
}

pub const SPEEDS: [Speed; 9] = [
    Speed::PerSecond(1),
    Speed::PerSecond(2),
    Speed::PerSecond(5),
    Speed::PerSecond(10),
    Speed::PerSecond(30),
    Speed::PerSecond(60),
    Speed::PerSecond(120),
    Speed::PerSecond(500),
    Speed::Instant,
];

/// The speed of a new worker.
const DEFAULT_SPEED: Speed = Speed::PerSecond(1);

/// Longest stretch of stepping between two looks at the commands, at a chosen
/// speed and at `Instant`.
const PACED_SLICE: Duration = Duration::from_millis(50);
const INSTANT_SLICE: Duration = Duration::from_millis(15);

/// What the UI wants to see.
#[derive(Clone, Copy)]
pub struct ViewRequest {
    pub view: View,
    pub size: (usize, usize),
    pub cursor: Option<Cell>,
}

pub enum Cmd {
    Run,
    Pause,
    /// Takes one step and stays paused.
    Step,
    /// Goes back one generation and pauses.
    StepBack,
    SetSpeed(Speed),
    Request(ViewRequest),
    Stop,
}

/// One line of the pattern list.
#[derive(Clone, PartialEq, Debug)]
pub struct RankRow {
    pub key: PatternKey,
    pub name: String,
    /// Whether the catalogue has the pattern.
    pub known: bool,
    pub category: Category,
    /// How many exist now, evicted ships included.
    pub current: u64,
    /// How many were ever detected in the run, destroyed ones included.
    pub total: u64,
}

/// The simulation as the answer to one [`ViewRequest`].
pub struct Frame {
    pub rgba: Vec<u8>,
    pub size: (usize, usize),
    pub generation: u64,
    pub counts: Counts,
    pub bounds: Option<Rect>,
    /// Evicted ships per type, by display name.
    pub evicted: Vec<(String, u64)>,
    /// Every pattern detected in the run, in the order of [`rank`].
    pub ranked: Vec<RankRow>,
    /// Display names of the objects whose boundary contains the cursor cell.
    pub hover: Vec<String>,
    /// The generation of the first row of `history`.
    pub history_from: u64,
    /// `[total, still, oscillator, ship, other]` for each generation not sent
    /// in an earlier frame.
    pub history: Vec<[u64; 5]>,
    pub outcome: Option<Outcome>,
    /// Whether a step back would go back.
    pub can_step_back: bool,
}

/// A simulation running on its own thread.
pub struct Worker {
    thread: JoinHandle<Simulation>,
    commands: Sender<Cmd>,
    frames: Receiver<Frame>,
}

impl Worker {
    /// Starts paused. `repaint` is called once for every frame sent.
    pub fn spawn(
        sim: Simulation,
        catalogue: Arc<RwLock<Catalogue>>,
        repaint: Box<dyn Fn() + Send>,
    ) -> Worker {
        let (commands, inbox) = mpsc::channel();
        let (outbox, frames) = mpsc::channel();
        let thread = thread::spawn(move || {
            let mut runner = Runner::new(sim);
            runner.serve(&inbox, &outbox, &catalogue, repaint.as_ref());
            runner.rewind.into_sim()
        });
        Worker {
            thread,
            commands,
            frames,
        }
    }

    pub fn send(&self, cmd: Cmd) {
        // Fails only if the thread has died, which `stop` reports.
        let _ = self.commands.send(cmd);
    }

    /// The newest queued frame, with the history rows of the frames it
    /// supersedes put before its own.
    pub fn latest_frame(&self) -> Option<Frame> {
        self.frames.try_iter().reduce(|older, mut newer| {
            let (from, history) = merge_history(
                older.history_from,
                older.history,
                newer.history_from,
                newer.history,
            );
            newer.history_from = from;
            newer.history = history;
            newer
        })
    }

    /// Ends the thread and gives the simulation back.
    ///
    /// # Panics
    ///
    /// Panics if the thread panicked; the app uses [`Worker::finish`].
    #[allow(dead_code)] // Only the tests stop a worker that cannot have died.
    pub fn stop(self) -> Simulation {
        self.finish()
            .unwrap_or_else(|message| panic!("the simulation thread panicked: {message}"))
    }

    /// Tells the thread to end without waiting for it, for a UI that does not
    /// want the simulation back.
    pub fn abandon(self) {
        self.send(Cmd::Stop);
    }

    /// Whether the thread has ended without being told to, which means it
    /// panicked: it then answers nothing any more.
    pub fn is_dead(&self) -> bool {
        self.thread.is_finished()
    }

    /// Ends the thread and gives the simulation back, or the panic message
    /// of a thread that died.
    pub fn finish(self) -> Result<Simulation, String> {
        self.send(Cmd::Stop);
        self.thread.join().map_err(|payload| {
            payload
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown error".to_string())
        })
    }
}

/// The history rows of two frames as one, `older` sent before `newer`. A
/// newer frame starting at or before the older one's rows replaces those of
/// its generations and after, which a step back undid.
fn merge_history(
    older_from: u64,
    mut older: Vec<[u64; 5]>,
    newer_from: u64,
    mut newer: Vec<[u64; 5]>,
) -> (u64, Vec<[u64; 5]>) {
    if newer_from < older_from {
        return (newer_from, newer);
    }
    older.truncate((newer_from - older_from) as usize);
    older.append(&mut newer);
    (older_from, older)
}

/// The pattern list: every pattern detected in the run, the ones most frequent
/// now first, then the ones most frequent over the run, then by name.
pub fn rank(classifier: &Classifier, cat: &Catalogue) -> Vec<RankRow> {
    let census = classifier.census();
    let mut rows: Vec<RankRow> = classifier
        .detected()
        .iter()
        .map(|(key, &total)| {
            let pattern = pattern_of(classifier, key);
            RankRow {
                key: key.clone(),
                name: display_name(cat, &pattern),
                known: cat.name_of(key).is_some(),
                category: pattern.category(),
                current: census.get(key).copied().unwrap_or(0),
                total,
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        (b.current, b.total)
            .cmp(&(a.current, a.total))
            .then_with(|| a.name.cmp(&b.name))
    });
    rows
}

/// The ships evicted from the plane per type, by display name.
pub fn evicted_names(classifier: &Classifier, cat: &Catalogue) -> Vec<(String, u64)> {
    classifier
        .evicted()
        .iter()
        .map(|(key, &n)| (display_name(cat, &pattern_of(classifier, key)), n))
        .collect()
}

/// The objects whose boundary contains `c` that are confirmed: a candidate
/// is still "other", so it has no name to show or to give.
pub fn confirmed_at(classifier: &Classifier, c: Cell) -> impl Iterator<Item = &Object> {
    classifier
        .objects_at(c)
        .into_iter()
        .filter(|o| o.confirmed())
}

/// The pattern of a key in the census. Ships evicted before this classifier
/// was made were never tracked by it.
pub fn pattern_of(classifier: &Classifier, key: &PatternKey) -> Arc<Periodic> {
    classifier.pattern(key).unwrap_or_else(|| from_key(key))
}

/// The parts of a frame that go through the whole census. They change only
/// with the generation and with the catalogue, which only ever grows.
struct Lists {
    generation: u64,
    catalogue_len: usize,
    ranked: Vec<RankRow>,
    evicted: Vec<(String, u64)>,
}

/// The state of the simulation thread.
struct Runner {
    rewind: Rewind,
    running: bool,
    speed: Speed,
    /// When `owed` was last brought up to date.
    clock: Instant,
    /// Steps due at the chosen speed and not yet taken.
    owed: f64,
    /// History rows not yet sent, the first being that of `history_from`.
    history: Vec<[u64; 5]>,
    history_from: u64,
    lists: Option<Lists>,
}

impl Runner {
    fn new(sim: Simulation) -> Runner {
        let history_from = sim.universe.generation();
        let history = vec![history_row(&sim)];
        Runner {
            rewind: Rewind::new(sim),
            running: false,
            speed: DEFAULT_SPEED,
            clock: Instant::now(),
            owed: 0.0,
            history,
            history_from,
            lists: None,
        }
    }

    /// Obeys commands and steps until told to stop or abandoned by the UI.
    fn serve(
        &mut self,
        inbox: &Receiver<Cmd>,
        outbox: &Sender<Frame>,
        catalogue: &RwLock<Catalogue>,
        repaint: &dyn Fn(),
    ) {
        loop {
            let first = match self.idle_time() {
                None => match inbox.recv() {
                    Ok(cmd) => Some(cmd),
                    Err(_) => return,
                },
                Some(wait) => match inbox.recv_timeout(wait) {
                    Ok(cmd) => Some(cmd),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
            };
            // Only the most recent request is answered.
            let mut request = None;
            let mut back = 0;
            for cmd in first.into_iter().chain(inbox.try_iter()) {
                match cmd {
                    Cmd::Run => self.run(),
                    Cmd::Pause => self.running = false,
                    Cmd::Step => self.single_step(),
                    Cmd::StepBack => {
                        self.running = false;
                        back += 1;
                    }
                    Cmd::SetSpeed(speed) => self.set_speed(speed),
                    Cmd::Request(r) => request = Some(r),
                    Cmd::Stop => return,
                }
            }
            if back > 0 {
                // The replay reads no command, `Stop` included, so a thread
                // the UI abandoned finishes it before it exits. The replay is
                // bounded (it starts from a checkpoint) and off the UI thread.
                self.step_back(back);
            }
            if self.running {
                self.advance();
            }
            if let Some(request) = request {
                let catalogue = catalogue.read().unwrap_or_else(PoisonError::into_inner);
                let frame = self.frame(&request, &catalogue);
                drop(catalogue);
                if outbox.send(frame).is_err() {
                    return;
                }
                repaint();
            }
        }
    }

    /// How long to wait for a command before stepping again; `None` while
    /// there is nothing to step.
    fn idle_time(&self) -> Option<Duration> {
        if !self.running {
            return None;
        }
        Some(match self.speed {
            Speed::Instant => Duration::ZERO,
            Speed::PerSecond(n) => {
                let due = Duration::from_secs_f64((1.0 - self.owed).max(0.0) / f64::from(n.max(1)));
                due.saturating_sub(self.clock.elapsed())
            }
        })
    }

    fn run(&mut self) {
        if !self.running && self.rewind.sim().outcome().is_none() {
            self.running = true;
            self.restart_clock();
        }
    }

    fn single_step(&mut self) {
        if self.rewind.sim().outcome().is_none() {
            self.step();
        }
        self.running = false;
    }

    fn set_speed(&mut self, speed: Speed) {
        if speed != self.speed {
            self.speed = speed;
            self.restart_clock();
        }
    }

    fn restart_clock(&mut self) {
        self.clock = Instant::now();
        self.owed = 0.0;
    }

    /// Takes the steps of one turn of the loop.
    fn advance(&mut self) {
        let start = Instant::now();
        match self.speed {
            Speed::Instant => {
                while self.running && start.elapsed() < INSTANT_SLICE {
                    self.step();
                }
            }
            Speed::PerSecond(n) => {
                self.owed += (start - self.clock).as_secs_f64() * f64::from(n);
                self.clock = start;
                while self.running && self.owed >= 1.0 {
                    self.step();
                    self.owed -= 1.0;
                    if start.elapsed() >= PACED_SLICE {
                        // The engine cannot keep up: forget the backlog.
                        self.owed = self.owed.fract();
                        break;
                    }
                }
            }
        }
    }

    /// Advances an unfinished simulation by one generation.
    fn step(&mut self) {
        // The worker pauses itself on an outcome.
        self.running = self.rewind.step().is_none();
        self.history.push(history_row(self.rewind.sim()));
    }

    /// Goes back up to `n` generations and drops the history rows of the
    /// generations undone.
    fn step_back(&mut self, n: u64) {
        if self.rewind.step_back(n) == 0 {
            return;
        }
        let t = self.rewind.sim().universe.generation();
        let keep = (t + 1).saturating_sub(self.history_from);
        self.history.truncate(keep as usize);
        self.history_from = self.history_from.min(t + 1);
        self.lists = None;
    }

    fn frame(&mut self, request: &ViewRequest, catalogue: &Catalogue) -> Frame {
        let sim = self.rewind.sim();
        let generation = sim.universe.generation();
        let classifier = &sim.classifier;

        let (w, h) = request.size;
        let mut rgba = vec![0; w * h * 4];
        render_classified(&sim.universe, classifier, &request.view, w, h, &mut rgba);

        let catalogue_len = catalogue.entries().len();
        let lists = match self.lists.take() {
            Some(l) if l.generation == generation && l.catalogue_len == catalogue_len => l,
            _ => Lists {
                generation,
                catalogue_len,
                ranked: rank(classifier, catalogue),
                evicted: evicted_names(classifier, catalogue),
            },
        };
        let (ranked, evicted) = (lists.ranked.clone(), lists.evicted.clone());
        self.lists = Some(lists);

        let hover = request.cursor.map_or_else(Vec::new, |c| {
            confirmed_at(classifier, c)
                .map(|o| display_name(catalogue, &o.pattern))
                .collect()
        });

        let history_from = self.history_from;
        let history = std::mem::take(&mut self.history);
        self.history_from += history.len() as u64;

        Frame {
            rgba,
            size: request.size,
            generation,
            counts: classifier.counts(),
            bounds: sim.universe.bounds(),
            evicted,
            ranked,
            hover,
            history_from,
            history,
            outcome: sim.outcome(),
            can_step_back: self.rewind.can_step_back(),
        }
    }
}

fn history_row(sim: &Simulation) -> [u64; 5] {
    let c = sim.classifier.counts();
    [c.total(), c.still, c.oscillator, c.ship, c.other]
}

#[cfg(test)]
mod tests {
    use super::*;
    use life_core::index::PatternIndex;
    use life_core::rle;
    use life_core::shape::translate;
    use life_core::sim::EVICT_DELAY;
    use std::collections::BTreeMap;

    const BLOCK: &str = "2o$2o!";
    const BLINKER: &str = "3o!";
    const GLIDER: &str = "bo$2bo$3o!";
    const R_PENTOMINO: &str = "b2o$2o$bo!";
    const PENTADECATHLON: &str = "bo$bo$obo$bo$bo$bo$bo$obo$bo$bo!";
    /// Kok's galaxy, period 8, not in the builtin catalogue.
    const GALAXY: &str = "6ob2o$6ob2o$7b2o$2o5b2o$2o5b2o$2o5b2o$2o$2ob6o$2ob6o!";

    fn at(text: &str, x: i32, y: i32) -> Vec<Cell> {
        translate(&rle::parse(text).unwrap().cells, (x, y))
    }

    fn spawn(cells: &[Cell]) -> Worker {
        Worker::spawn(
            Simulation::new(cells, PatternIndex::new(&Catalogue::etalon()), EVICT_DELAY),
            Arc::new(RwLock::new(Catalogue::etalon())),
            Box::new(|| {}),
        )
    }

    /// A 16×16 picture of the cells around the origin, one pixel each.
    fn request(cursor: Option<Cell>) -> Cmd {
        Cmd::Request(ViewRequest {
            view: View {
                centre: (0.0, 0.0),
                px_per_cell: 1.0,
            },
            size: (16, 16),
            cursor,
        })
    }

    fn frame_at(worker: &Worker, cursor: Option<Cell>) -> Frame {
        worker.send(request(cursor));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(frame) = worker.latest_frame() {
                return frame;
            }
            assert!(Instant::now() < deadline, "no frame");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn frame(worker: &Worker) -> Frame {
        frame_at(worker, None)
    }

    /// The first frame for which `done` holds, asking again until then.
    fn frame_when(worker: &Worker, done: impl Fn(&Frame) -> bool) -> Frame {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let f = frame(worker);
            if done(&f) {
                return f;
            }
            assert!(Instant::now() < deadline, "stuck at {}", f.generation);
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Runs to the end and returns the frame that says so.
    fn finish(worker: &Worker) -> Frame {
        worker.send(Cmd::SetSpeed(Speed::Instant));
        worker.send(Cmd::Run);
        frame_when(worker, |f| f.outcome.is_some())
    }

    #[test]
    fn starts_paused() {
        let worker = spawn(&at(R_PENTOMINO, 0, 0));
        thread::sleep(Duration::from_millis(100));
        let f = frame(&worker);
        assert_eq!(f.generation, 0);
        assert_eq!(f.outcome, None);
        assert_eq!(f.size, (16, 16));
        assert_eq!(f.rgba.len(), 16 * 16 * 4);
        // The R-pentomino's cell (1, 0), part of no pattern: other.
        assert_eq!(f.rgba[(8 * 16 + 9) * 4..][..4], crate::render::RED);
    }

    #[test]
    fn run_then_pause_stops_generation() {
        let worker = spawn(&at(R_PENTOMINO, 0, 0));
        worker.send(Cmd::Run);
        frame_when(&worker, |f| f.generation > 0);
        worker.send(Cmd::Pause);
        let first = frame(&worker);
        thread::sleep(Duration::from_millis(100));
        let second = frame(&worker);
        assert!(first.generation > 0);
        assert_eq!(first.generation, second.generation);
    }

    #[test]
    fn step_takes_one_generation_and_pauses() {
        let worker = spawn(&at(R_PENTOMINO, 0, 0));
        worker.send(Cmd::Step);
        assert_eq!(frame(&worker).generation, 1);
        worker.send(Cmd::Run);
        frame_when(&worker, |f| f.generation > 1);
        worker.send(Cmd::Step);
        let stepped = frame(&worker).generation;
        thread::sleep(Duration::from_millis(100));
        assert_eq!(frame(&worker).generation, stepped);
    }

    #[test]
    fn step_ignored_after_finish() {
        let worker = spawn(&at(BLOCK, 0, 0));
        let end = finish(&worker);
        worker.send(Cmd::Step);
        assert_eq!(frame(&worker).generation, end.generation);
    }

    #[test]
    fn instant_reaches_outcome() {
        let worker = spawn(&at(R_PENTOMINO, 0, 0));
        let f = finish(&worker);
        assert_eq!(f.outcome, Some(Outcome::Settled));
    }

    #[test]
    fn run_ignored_after_finish() {
        let worker = spawn(&at(BLOCK, 0, 0));
        let end = finish(&worker);
        worker.send(Cmd::Run);
        thread::sleep(Duration::from_millis(100));
        let f = frame(&worker);
        assert_eq!(f.generation, end.generation);
        assert_eq!(f.outcome, Some(Outcome::Settled));
    }

    #[test]
    fn history_is_gapless() {
        let worker = spawn(&at(R_PENTOMINO, 0, 0));
        worker.send(Cmd::SetSpeed(Speed::Instant));
        worker.send(Cmd::Run);
        let mut rows = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        let last = loop {
            // Several requests per read, so that frames pile up.
            for _ in 0..3 {
                worker.send(request(None));
                thread::sleep(Duration::from_millis(20));
            }
            if let Some(f) = worker.latest_frame() {
                assert_eq!(f.history_from, rows.len() as u64);
                rows.extend_from_slice(&f.history);
                if f.outcome.is_some() {
                    break f;
                }
            }
            assert!(Instant::now() < deadline, "no outcome");
        };
        assert_eq!(rows.len() as u64, last.generation + 1);
        for (generation, row) in rows.iter().enumerate() {
            assert_eq!(row[0], row[1..].iter().sum::<u64>(), "at {generation}");
        }
        assert_eq!(rows[0][0], 5);
        let c = last.counts;
        assert_eq!(
            rows[rows.len() - 1],
            [c.total(), c.still, c.oscillator, c.ship, c.other]
        );
    }

    #[test]
    fn hover_skips_objects_not_yet_confirmed() {
        // At generation 0 the blinker is a candidate only, shown as "other".
        let worker = spawn(&at(BLINKER, 0, 0));
        let f = frame_at(&worker, Some((1, 0)));
        assert_eq!(f.generation, 0);
        assert!(f.hover.is_empty(), "{:?}", f.hover);
    }

    #[test]
    fn hover_names_block() {
        // One step confirms the block.
        let mut sim = Simulation::new(
            &at(BLOCK, 0, 0),
            PatternIndex::new(&Catalogue::etalon()),
            EVICT_DELAY,
        );
        sim.step();
        let worker = Worker::spawn(
            sim,
            Arc::new(RwLock::new(Catalogue::etalon())),
            Box::new(|| {}),
        );
        assert_eq!(frame_at(&worker, Some((0, 0))).hover, ["block"]);
        assert!(frame_at(&worker, Some((50, 50))).hover.is_empty());
    }

    #[test]
    fn ranked_orders_by_count() {
        let mut cells = at(BLINKER, 0, 10);
        for x in [0, 10, 20] {
            cells.extend(at(BLOCK, x, 0));
        }
        let f = finish(&spawn(&cells));
        let rows: Vec<_> = f
            .ranked
            .iter()
            .map(|r| (r.name.as_str(), r.current, r.known, r.category))
            .collect();
        assert_eq!(
            rows,
            [
                ("block", 3, true, Category::Still),
                ("blinker", 1, true, Category::Oscillator),
            ]
        );
    }

    #[test]
    fn a_destroyed_pattern_stays_in_the_list() {
        // The block becomes half of a bi-block.
        let mut cells = at(BLOCK, 0, 0);
        cells.extend([(5, -1), (6, -2), (6, 0), (7, 0), (8, -1), (8, 0)]);
        let f = finish(&spawn(&cells));
        let rows: Vec<_> = f
            .ranked
            .iter()
            .map(|r| (r.name.as_str(), r.current, r.total))
            .collect();
        assert_eq!(rows, [("bi-block", 1, 1), ("block", 0, 1)]);
    }

    #[test]
    fn ranked_orders_by_current_then_total_then_name() {
        let f = finish(&spawn(&at(R_PENTOMINO, 0, 0)));
        let rows: Vec<_> = f
            .ranked
            .iter()
            .map(|r| (r.name.as_str(), r.current, r.total))
            .collect();
        assert_eq!(
            rows,
            [
                ("block", 8, 51),
                ("glider", 6, 10),
                ("blinker", 4, 75),
                ("beehive", 4, 19),
                ("boat", 1, 18),
                ("loaf", 1, 12),
                ("ship", 1, 1),
                ("tub", 0, 2),
                ("beacon", 0, 1),
                ("pond", 0, 1),
                ("toad", 0, 1),
            ]
        );
    }

    #[test]
    fn unknown_row_uses_label() {
        let f = finish(&spawn(&at(GALAXY, 0, 0)));
        assert_eq!(f.ranked.len(), 1);
        let row = &f.ranked[0];
        assert!(!row.known);
        assert!(row.name.starts_with("unknown osc-"), "{}", row.name);
    }

    #[test]
    fn evicted_listed_per_type() {
        // Block and glider alone settle before the glider's wait is over; the
        // period 15 oscillator keeps the run going until it has been evicted.
        let mut cells = at(BLOCK, 0, 0);
        cells.extend(at(PENTADECATHLON, -30, 0));
        cells.extend(at(GLIDER, 30, 30));
        let f = finish(&spawn(&cells));
        assert_eq!(f.evicted, [("glider".to_string(), 1)]);
        let glider = f.ranked.iter().find(|r| r.name == "glider");
        assert_eq!(glider.map(|r| r.current), Some(1));
    }

    #[test]
    fn rank_names_ships_evicted_before_this_classifier() {
        let key = PatternKey::from_rle(GLIDER).unwrap();
        let evicted = BTreeMap::from([(key.clone(), 2)]);
        let classifier = Classifier::with_evicted(
            PatternIndex::new(&Catalogue::etalon()),
            EVICT_DELAY,
            evicted,
            10,
        );
        let rows = rank(&classifier, &Catalogue::etalon());
        let expected = RankRow {
            key,
            name: "glider".to_string(),
            known: true,
            category: Category::Ship,
            current: 2,
            total: 2,
        };
        assert_eq!(rows, [expected]);
    }

    #[test]
    fn stop_returns_simulation() {
        let worker = spawn(&at(R_PENTOMINO, 0, 0));
        worker.send(Cmd::Run);
        frame_when(&worker, |f| f.generation > 0);
        worker.send(Cmd::Pause);
        let generation = frame(&worker).generation;
        assert_eq!(worker.stop().universe.generation(), generation);
    }

    #[test]
    fn speed_one_per_second() {
        let worker = spawn(&at(R_PENTOMINO, 0, 0));
        worker.send(Cmd::SetSpeed(Speed::PerSecond(1)));
        let start = Instant::now();
        worker.send(Cmd::Run);
        thread::sleep(Duration::from_millis(2500));
        let generation = frame(&worker).generation;
        // Never more than one per elapsed second, however late this thread is.
        let most = start.elapsed().as_secs();
        assert!((2..=most).contains(&generation), "{generation} of {most}");
    }

    #[test]
    fn dead_worker_is_noticed() {
        let worker = Worker::spawn(
            Simulation::new(
                &at(BLOCK, 0, 0),
                PatternIndex::new(&Catalogue::etalon()),
                EVICT_DELAY,
            ),
            Arc::new(RwLock::new(Catalogue::etalon())),
            Box::new(|| panic!("boom")),
        );
        assert!(!worker.is_dead());
        worker.send(request(None));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !worker.is_dead() {
            assert!(Instant::now() < deadline, "still alive");
            thread::sleep(Duration::from_millis(2));
        }
        let message = worker.finish().err().expect("the thread panicked");
        assert!(message.contains("boom"), "{message}");
    }

    #[test]
    fn finish_returns_simulation() {
        let worker = spawn(&at(BLOCK, 0, 0));
        let f = finish(&worker);
        let sim = worker.finish().expect("alive");
        assert_eq!(sim.universe.generation(), f.generation);
    }

    #[test]
    fn step_back_shows_the_earlier_generation() {
        let worker = spawn(&at(R_PENTOMINO, 0, 0));
        for _ in 0..5 {
            worker.send(Cmd::Step);
        }
        worker.send(Cmd::StepBack);
        let f = frame(&worker);
        assert_eq!(f.generation, 4);
        assert!(f.can_step_back);

        let fresh = spawn(&at(R_PENTOMINO, 0, 0));
        for _ in 0..4 {
            fresh.send(Cmd::Step);
        }
        let g = frame(&fresh);
        assert_eq!(g.generation, 4);
        assert_eq!(f.counts, g.counts);
        assert_eq!(f.rgba, g.rgba);
        assert_eq!(f.ranked, g.ranked);
    }

    #[test]
    fn queued_step_backs_add_up() {
        let worker = spawn(&at(R_PENTOMINO, 0, 0));
        for _ in 0..5 {
            worker.send(Cmd::Step);
        }
        frame(&worker);
        for _ in 0..3 {
            worker.send(Cmd::StepBack);
        }
        assert_eq!(frame(&worker).generation, 2);
    }

    #[test]
    fn step_back_pauses_a_running_simulation() {
        let worker = spawn(&at(R_PENTOMINO, 0, 0));
        worker.send(Cmd::SetSpeed(Speed::PerSecond(500)));
        worker.send(Cmd::Run);
        frame_when(&worker, |f| f.generation > 20);
        worker.send(Cmd::StepBack);
        let g = frame(&worker).generation;
        thread::sleep(Duration::from_millis(100));
        assert_eq!(frame(&worker).generation, g);
    }

    #[test]
    fn nothing_to_step_back_to_at_the_start() {
        let worker = spawn(&at(R_PENTOMINO, 0, 0));
        assert!(!frame(&worker).can_step_back);
        worker.send(Cmd::StepBack);
        assert_eq!(frame(&worker).generation, 0);
    }

    #[test]
    fn step_back_ignored_after_finish() {
        let worker = spawn(&at(BLOCK, 0, 0));
        let f = finish(&worker);
        worker.send(Cmd::StepBack);
        let g = frame(&worker);
        assert!(g.outcome.is_some());
        assert_eq!(g.generation, f.generation);
        assert!(!g.can_step_back);
        assert!(worker.stop().outcome().is_some());
    }

    #[test]
    fn history_follows_a_step_back() {
        let worker = spawn(&at(R_PENTOMINO, 0, 0));
        for _ in 0..5 {
            worker.send(Cmd::Step);
        }
        let first = frame(&worker);
        assert_eq!(first.history_from, 0);
        assert_eq!(first.history.len(), 6);

        worker.send(Cmd::StepBack);
        worker.send(Cmd::StepBack);
        let f = frame(&worker);
        assert_eq!(f.generation, 3);
        assert_eq!(f.history_from, 4);
        assert!(f.history.is_empty());

        worker.send(Cmd::Step);
        let f = frame(&worker);
        assert_eq!(f.history_from, 4);
        assert_eq!(f.history, [first.history[4]]);
    }

    /// Rows `[generation, tag, 0, 0, 0]` for the generations `from..=to`.
    fn rows(from: u64, to: u64, tag: u64) -> Vec<[u64; 5]> {
        (from..=to).map(|g| [g, tag, 0, 0, 0]).collect()
    }

    #[test]
    fn merge_history_joins_contiguous_frames() {
        let (from, merged) = merge_history(90, rows(90, 100, 0), 101, rows(101, 105, 1));
        assert_eq!(from, 90);
        assert_eq!(merged.len(), 16);
        assert_eq!(merged, [rows(90, 100, 0), rows(101, 105, 1)].concat());
    }

    #[test]
    fn merge_history_cuts_rows_a_step_back_undid() {
        let (from, merged) = merge_history(90, rows(90, 100, 0), 98, rows(98, 105, 1));
        assert_eq!(from, 90);
        assert_eq!(merged, [rows(90, 97, 0), rows(98, 105, 1)].concat());
    }

    #[test]
    fn merge_history_takes_a_newer_frame_that_starts_earlier() {
        let (from, merged) = merge_history(90, rows(90, 100, 0), 80, rows(80, 85, 1));
        assert_eq!(from, 80);
        assert_eq!(merged, rows(80, 85, 1));
    }
}
