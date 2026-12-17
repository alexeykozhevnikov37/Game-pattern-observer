# Step back and Restart Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a "Step back" button (up to 10 generations) and a "Restart" button (starting cells back for editing at step 0) to the GUI, with no measurable slowdown of a running simulation.

**Architecture:** `Simulation` becomes `Clone`. A new `Rewind` type in `life-gui` owns the live simulation plus at most two checkpoints (clones) taken on a work-time budget; a step back restores a checkpoint and replays forward. The worker's `Runner` steps through `Rewind`; the app gets two buttons and aligns its history graph by `history_from`.

**Tech Stack:** Rust, `life-core`, eframe/egui, `std::sync::mpsc`, `std::time::Instant`. No new dependencies.

**Spec:** `docs/superpowers/specs/2026-12-17-step-back-and-restart-design.md`

## Global Constraints

- Read `CLAUDE.md` first. Code is read, searched and edited only with Serena tools; Markdown with Read/Edit.
- TDD for every task: test, see it fail, implement, see it pass. Test output free of warnings.
- Run only the focused tests of the task. `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all` before each commit.
- A run that was stepped back and resumed reaches the same final census, generation and outcome as an untouched run.
- No per-generation copy of the simulation. No approximate restore.
- Headless is not changed. Nothing Windows-specific.
- Rewind depth is 10 generations: `REWIND_DEPTH = 10`. Checkpoint budget factor is 100: `BUDGET = 100`.
- Button texts are exactly `Step back` and `Restart`.
- Commit `Cargo.lock` if it changes. Never commit `.serena/` or `.superpowers/`.

## Review Focus

1. **Restart, New simulation or Load right after Step back** while a long replay runs: the UI must not wait for it. Pinned in Task 4 (`restart_right_after_a_step_back`), by `Worker::abandon` in Task 3.
2. **A frame from before a step back still queued** when a later one arrives: the graph must hold the right row at every index. Pinned in Task 3 (`merge_history_*`) and Task 4 (`take_frame` cut).
3. **Step back arriving after the outcome**, before the app has seen it: the simulation handed back must still be finished. Pinned in Task 3 (`step_back_ignored_after_finish`).
4. **Step back across an eviction** (a ship removed from the plane): the cells and counts of the evicted ship must come back. Pinned in Task 2 (`a_run_with_step_backs_ends_like_an_untouched_one`, on the R-pentomino, whose gliders are evicted).
5. **An empty soup or a run of fewer than 10 generations**: Step back stops at generation 0 and never underflows. Pinned in Task 2 (`a_short_run_goes_back_to_zero`, `an_empty_soup_has_nothing_to_go_back_to`).

## File Structure

- `crates/life-core/src/*.rs`: `#[derive(Clone)]` only.
- `crates/life-gui/src/rewind.rs` (new): `Rewind`, the live simulation with its checkpoints. No threads, no egui.
- `crates/life-gui/src/worker.rs`: `Runner` steps through `Rewind`; `Cmd::StepBack`; `Frame::can_step_back`; history alignment; `Worker::abandon`.
- `crates/life-gui/src/graph.rs`: `History::truncate`.
- `crates/life-gui/src/app.rs`: actions, buttons, `step_back`, `restart`, `take_frame` cut.
- `crates/life-gui/src/main.rs`: `mod rewind;`.

---

### Task 1: `Simulation` is `Clone`

**Files:**
- Modify: `crates/life-core/src/sim.rs`, `classifier.rs`, `observe.rs`, `sleep.rs`, and any other `life-core` file holding a type reachable from `Classifier` that is not yet `Clone`.

**Interfaces:**
- Produces: `impl Clone for Simulation` (derived).

- [ ] **Step 1: Write the failing test** in `sim.rs` `mod tests`:

```rust
#[test]
fn a_clone_runs_the_same() {
    let mut a = Simulation::new(&at(R_PENTOMINO, 0, 0), PatternIndex::new(&Catalogue::etalon()), EVICT_DELAY);
    for _ in 0..200 {
        a.step();
    }
    let mut b = a.clone();
    loop {
        let (x, y) = (a.step(), b.step());
        assert_eq!(x, y);
        assert_eq!(a.universe.generation(), b.universe.generation());
        assert_eq!(a.classifier.counts(), b.classifier.counts());
        if x.is_some() {
            break;
        }
    }
    assert_eq!(a.universe.cells(), b.universe.cells());
}
```

Use the helpers and pattern constants `mod tests` already has (see `r_pentomino_census`). If `Counts` lacks `PartialEq`/`Debug`, compare its fields.

- [ ] **Step 2:** Run `cargo test -p life-core a_clone_runs_the_same`. Expected: does not compile, `Simulation` has no `clone`.
- [ ] **Step 3:** Add `#[derive(Clone)]` to `Simulation`, `Classifier` and every type the compiler then names. Derives only: no hand-written `Clone`, no field changes, `Arc` fields stay `Arc`.
- [ ] **Step 4:** Run the test. Expected: PASS.
- [ ] **Step 5:** Commit: `feat: make Simulation cloneable`.

---

### Task 2: `Rewind`

**Files:**
- Create: `crates/life-gui/src/rewind.rs`
- Modify: `crates/life-gui/src/main.rs` (`mod rewind;`)

**Interfaces:**
- Consumes: `Simulation: Clone`, `Simulation::step(&mut self) -> Option<Outcome>`, `Simulation::outcome(&self) -> Option<Outcome>`, `sim.universe.generation() -> u64`.
- Produces:

```rust
pub const REWIND_DEPTH: u64 = 10;
const BUDGET: u32 = 100;

pub struct Rewind { /* sim, checkpoints (oldest first, at most 2), high, work, cost, budget */ }

impl Rewind {
    /// Takes the first checkpoint, at the simulation's generation, and measures its cost.
    pub fn new(sim: Simulation) -> Rewind;              // with_budget(sim, BUDGET)
    fn with_budget(sim: Simulation, budget: u32) -> Rewind;
    pub fn sim(&self) -> &Simulation;
    pub fn into_sim(self) -> Simulation;
    /// `Simulation::step`, timed, followed by a checkpoint when one is due.
    pub fn step(&mut self) -> Option<Outcome>;
    /// Whether `step_back(1)` would go back.
    pub fn can_step_back(&self) -> bool;
    /// Goes back up to `n` generations; returns how many it went back.
    pub fn step_back(&mut self, n: u64) -> u64;
    #[cfg(test)]
    fn checkpoint_generations(&self) -> Vec<u64>;
}
```

Rules, all from the spec:

- `high` = furthest generation reached; `floor = high.saturating_sub(REWIND_DEPTH)`.
- `step`: add the step's duration to `work`. If the simulation has no outcome, the newest checkpoint is at least `REWIND_DEPTH` generations behind, and `work >= cost * budget`: clone the simulation as the newest checkpoint, drop the oldest if there are now three, set `cost` to the time of that clone plus that drop, and zero `work`.
- `step_back(n)`: returns 0 if the simulation has an outcome or `generation <= floor`. Otherwise `target = max(generation - n, floor)`. Take the newest checkpoint at or before `target` as the base; drop the checkpoints after `target`. Clone the base; if the base is below `floor`, step the clone to `floor` and push a clone of it as a checkpoint. Step to `target`. It replaces the live simulation. Replay time is not added to `work`; `high` is unchanged.
- `can_step_back`: no outcome and `generation > floor`.

- [ ] **Step 1: Write the failing tests** in `rewind.rs`. Helpers: `sim(cells) -> Simulation` (as `worker.rs` tests' `spawn` builds it), `fresh(cells, n) -> Simulation` stepped `n` times, `same(a: &Simulation, b: &Simulation)` asserting equal generation, `counts()`, `outcome()` and `cells()`. Run each of the first five for `budget` 0 and `u32::MAX`.

```rust
// R = at(R_PENTOMINO, 0, 0)
fn step_back_lands_on_the_earlier_generation(budget) {
    let mut r = Rewind::with_budget(sim(&R), budget);
    for _ in 0..40 { r.step(); }
    assert_eq!(r.step_back(3), 3);
    same(r.sim(), &fresh(&R, 37));
}
fn step_back_stops_ten_below_the_furthest_generation(budget) {
    // 25 steps; step_back(15) == 10; generation 15; !can_step_back(); step_back(1) == 0
    // 3 steps (18): step_back(10) == 3, generation 15 (the floor did not move)
    // 15 steps (30): step_back(10) == 10, generation 20
}
fn a_short_run_goes_back_to_zero(budget) {
    // 4 steps; step_back(10) == 4; same(r.sim(), &fresh(&R, 0)); !can_step_back()
}
fn a_run_with_step_backs_ends_like_an_untouched_one(budget) {
    // step until an outcome; every 50th generation first reached: step_back(5), then go on.
    // same(r.sim(), &untouched run to its outcome)
}
fn no_step_back_after_the_outcome(budget) {
    // BLOCK plus a blinker-free pattern that settles: run to outcome;
    // !can_step_back(); step_back(1) == 0; outcome still Some
}
fn an_empty_soup_has_nothing_to_go_back_to() {
    // Rewind::new(sim(&[])): !can_step_back(); step_back(1) == 0; step() is Some
}
fn checkpoints_keep_ten_generations_in_reach() {
    // budget 0, 35 steps: checkpoint_generations() == [20, 30]
}
fn the_first_step_back_leaves_a_checkpoint_at_the_floor() {
    // budget u32::MAX, 500 steps: checkpoint_generations() == [0]
    // step_back(1): checkpoint_generations() == [0, 490]; generation 499
    // step_back(9): still [0, 490]; same(r.sim(), &fresh(&R, 490))
}
```

- [ ] **Step 2:** Run `cargo test -p life-gui rewind::`. Expected: does not compile.
- [ ] **Step 3:** Implement `Rewind` per the Interfaces block.
- [ ] **Step 4:** Run `cargo test -p life-gui rewind::`. Expected: PASS.
- [ ] **Step 5: Add the timing test**, ignored like those in `crates/life-core/tests/perf.rs`:

```rust
#[test]
#[ignore = "timing: run in release with --ignored --nocapture"]
fn checkpoints_cost_nothing_measurable() {
    // 1000x1000 Rect soup, p 0.5, seed 1, 300 generations.
    // Three rounds, alternating: bare Simulation::step loop, Rewind::new(..).step loop.
    // ratio = min(rewind times) / min(bare times); print it.
    // assert!(ratio <= 1.03)
}
```

Run: `cargo test -p life-gui --release checkpoints_cost_nothing_measurable -- --ignored --nocapture`. Expected: PASS, ratio printed. If it fails, stop and report the ratio; do not raise the bound.

- [ ] **Step 6:** Commit: `feat: add Rewind, checkpoints on a work-time budget`.

---

### Task 3: Step back in the worker

**Files:**
- Modify: `crates/life-gui/src/worker.rs`

**Interfaces:**
- Consumes: `Rewind` (Task 2).
- Produces:
  - `Cmd::StepBack` (new variant).
  - `Frame::can_step_back: bool`.
  - `Worker::abandon(self)`: sends `Cmd::Stop` and drops the handle without joining.
  - `fn merge_history(older_from: u64, older: Vec<[u64; 5]>, newer_from: u64, newer: Vec<[u64; 5]>) -> (u64, Vec<[u64; 5]>)`, used by `Worker::latest_frame`.

Changes:

- `Runner.sim: Simulation` becomes `Runner.rewind: Rewind`. Every read goes through `rewind.sim()`, `Runner::step` through `rewind.step()`, the thread returns `runner.rewind.into_sim()`.
- `Runner::serve` counts the `Cmd::StepBack` of one turn and calls `Runner::step_back(n)` once, after the command loop and before `advance`. `Cmd::StepBack` sets `running = false` when it is read.
- `Runner::step_back(n)`: `rewind.step_back(n)`; if it went back, with `t` the new generation: truncate `history` to the rows at or before `t`, set `history_from = min(history_from, t + 1)`, and set `lists = None`.
- `Runner::frame` fills `can_step_back` from `rewind.can_step_back()`.
- `merge_history`: if `newer_from < older_from`, return `(newer_from, newer)`. Otherwise truncate `older` to `newer_from - older_from` rows, append `newer`, return `(older_from, older)`.

- [ ] **Step 1: Write the failing tests** in `worker.rs` `mod tests`, using its `spawn`, `frame`, `frame_when`, `finish`:

```rust
fn step_back_shows_the_earlier_generation() {
    // 5 × Cmd::Step; Cmd::StepBack; f = frame(): generation 4, can_step_back
    // f.counts == the counts of a fresh worker after 4 × Cmd::Step
}
fn queued_step_backs_add_up() {
    // 5 × Step; frame(); 3 × StepBack; frame().generation == 2
}
fn step_back_pauses_a_running_simulation() {
    // Run; frame_when(generation > 20); StepBack; g = frame().generation;
    // sleep 100 ms; frame().generation == g
}
fn nothing_to_step_back_to_at_the_start() {
    // !frame().can_step_back; StepBack; frame().generation == 0
}
fn step_back_ignored_after_finish() {
    // BLOCK: f = finish(); StepBack; g = frame(): outcome Some, generation == f.generation,
    // !can_step_back; worker.stop().outcome().is_some()
}
fn history_follows_a_step_back() {
    // 5 × Step; f = frame(): history_from 0, 6 rows
    // 2 × StepBack; f = frame(): generation 3, history_from 4, history empty
    // Step; f = frame(): history_from 4, 1 row, equal to row 4 of the first frame
}
fn merge_history_joins_contiguous_frames()   // (90, rows 90..=100) + (101, 101..=105) -> (90, 16 rows)
fn merge_history_cuts_rows_a_step_back_undid() // (90, old 90..=100) + (98, new 98..=105) -> (90, old 90..=97 then new)
fn merge_history_takes_a_newer_frame_that_starts_earlier() // (90, ..) + (80, 80..=85) -> (80, newer)
```

For `merge_history_*`, make rows distinguishable: `[generation, tag, 0, 0, 0]` with `tag` 0 for old and 1 for new.

- [ ] **Step 2:** Run `cargo test -p life-gui worker::`. Expected: does not compile (`Cmd::StepBack`, `can_step_back`, `merge_history`).
- [ ] **Step 3:** Implement the changes above and `Worker::abandon`.
- [ ] **Step 4:** Run `cargo test -p life-gui worker::`. Expected: PASS, the existing tests included (`history_is_gapless` above all).
- [ ] **Step 5:** Commit: `feat: step back in the simulation thread`.

---

### Task 4: Buttons in the app

**Files:**
- Modify: `crates/life-gui/src/graph.rs`, `crates/life-gui/src/app.rs`

**Interfaces:**
- Consumes: `Cmd::StepBack`, `Frame::can_step_back`, `Worker::abandon` (Task 3).
- Produces:
  - `History::truncate(&mut self, len: usize)`: drops the rows from `len` on and recomputes `y_max` when rows were dropped.
  - `Action::StepBack`, `Action::Restart`; `Command::StepBack`, `Command::Restart`.
  - `App::step_back(&mut self, ctx: &egui::Context)`, `App::restart(&mut self)`.

Changes:

- `allowed`: `StepBack` in Running and Paused; `Restart` in every state but Editing.
- `toolbar`: `Step back` right after `Step`, enabled when `allowed(state, Action::StepBack)` and the last frame has `can_step_back`; then `Restart`.
- `App::step_back`: only for `Sim::Live`. Sends `Cmd::StepBack`, state Paused, `requested = None`, `pattern_dialog = None`, `chooser = None`, `ctx.request_repaint()`.
- `App::restart`: takes `start_cells`, calls `set_editing(&cells)`, puts `start_cells` back, then sets `fit_pending = false` so the view is kept. `speed` is untouched.
- `App::set_editing` ends a live worker with `abandon()` instead of `finish()`. `poll_worker` keeps `finish()`.
- `App::take_frame`: `self.history.truncate(frame.history_from as usize)` before `extend`, and `self.history.truncate(frame.generation as usize + 1)` after.
- Wire the two `Command`s where the others are handled.

- [ ] **Step 1: Write the failing tests.** In `graph.rs`:

```rust
fn truncate_drops_rows_and_recomputes_the_maximum() {
    // extend(0, [[1;5],[9;5],[3;5]]); truncate(1): rows.len() == 1, y_max() == 1
    // truncate(5): unchanged
}
```

In `app.rs` `mod tests`, with its `editing`, `click_text`, `run_until`, `run_frame`:

```rust
// allowed_table: add (StepBack, [false, true, true, false]), (Restart, [false, true, true, true]); cases == 56

fn step_back_button_goes_back_one_tick() {
    // cells as in step_button_takes_one_tick_at_a_time; 3 × "Step" to generation 3
    // click "Step back"; run_until generation 2; state Paused; history.rows.len() == 3
    // click "Step"; run_until generation 3; history.rows.len() == 4
}
fn step_back_does_nothing_at_generation_zero() {
    // "Step", "Step back" to generation 0; click at the "Step back" text again;
    // sleep 100 ms; run_frame; generation 0; history.rows.len() == 1
}
fn step_back_button_pauses_a_running_simulation() {
    // "Start"; run_until generation > 20 on a pattern that does not settle soon;
    // click "Step back"; state Paused; generation stops changing
}
fn a_step_back_closes_the_pattern_window() {
    // set up as a_listed_pattern_opens_its_window_without_naming_before_the_end;
    // "Step" once more; click "Step back"; app.pattern_dialog.is_none()
}
fn restart_gives_the_starting_cells_back_for_editing() {
    // for each of Paused (after "Step"), Running (after "Start"), Finished (block run to the end):
    // view = app.view; click "Restart"
    // state Editing; Sim::Editing cells sorted == starting cells sorted;
    // app.view == view; app.frame.is_none(); app.history.rows.is_empty(); speed unchanged
}
fn a_restarted_soup_runs_again() {
    // BLOCK: run to Finished; "Restart"; "Start"; run_until Finished; population 4
}
fn restart_right_after_a_step_back() {
    // 12 × "Step"; click "Step back"; click "Restart" in the next frame, without waiting
    // for a frame from the worker; state Editing with the starting cells
}
```

- [ ] **Step 2:** Run `cargo test -p life-gui graph::` and `cargo test -p life-gui app::`. Expected: do not compile.
- [ ] **Step 3:** Implement the changes above.
- [ ] **Step 4:** Run the same two commands. Expected: PASS, the existing tests included.
- [ ] **Step 5:** Commit: `feat: add Step back and Restart buttons`.

---

### Task 5: Whole-workspace check

- [ ] **Step 1:** `cargo fmt --all` and `cargo clippy --workspace --all-targets -- -D warnings`. Expected: clean.
- [ ] **Step 2:** `cargo test --workspace`. Expected: PASS, no warnings.
- [ ] **Step 3:** `cargo test -p life-gui --release checkpoints_cost_nothing_measurable -- --ignored --nocapture` and the ignored tests of `crates/life-core/tests/perf.rs` in release. Expected: PASS; report the printed ratios.
- [ ] **Step 4:** Start the GUI (`cargo run -p life-gui --release`), run a soup at Instant, and check by hand: Step back ten times then greyed out, the graph following, Restart from running, paused and finished with the view kept.
- [ ] **Step 5:** Commit anything the checks changed.
