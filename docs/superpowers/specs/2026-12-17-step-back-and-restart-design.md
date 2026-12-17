# Step back and Restart (GUI)

## Intent

Let the user look again at what just happened in a run, and rerun a soup
without rebuilding it.

- **Step back**: go back one generation per click, up to 10.
- **Restart**: return to the starting cells at step 0, editable.

## Goals

- Neither feature causes a measurable slowdown of a running simulation.
- A run that was stepped back and resumed reaches the same final census as
  one that never was, and as headless.
- The UI thread never blocks on a step back.

## Non-goals

- Step back after a run has finished.
- Going back more than 10 generations, or a redo stack (Step is the redo).
- Any change to headless.

## Anti-goals

- A per-generation copy of the simulation.
- A step back that rebuilds state approximately (from cells alone): the
  classifier's memory must be restored exactly.

## Approaches

1. **Copy the simulation every step, keep 10.** Instant step back, but a full
   copy per generation; worst at Instant speed. Rejected: measurable slowdown.
2. **Replay from step 0.** No cost while running, but a step back late in a
   big soup replays the whole run. Rejected: too slow to use.
3. **Checkpoints on a time budget, then a short replay.** Chosen. The cost
   while running is capped by construction, and a step back costs a bounded
   replay.

## Design

### Core (`life-core`)

- `Simulation` becomes `Clone`, which means deriving `Clone` on `Classifier`
  and everything it holds (`Observer`, `Recordings`, objects, ...). No
  behaviour change. Shared, immutable parts (`Arc`) stay shared.

### Checkpoints (simulation thread, `life-gui` worker)

- The runner keeps at most two checkpoints, each a clone of the simulation,
  plus `high`, the furthest generation reached in this run.
- The first checkpoint is the simulation at generation 0, taken at spawn.
- After a step, a new checkpoint is taken when both hold:
  - the newest checkpoint is at least 10 generations behind the current one;
  - the time spent stepping since the newest checkpoint is at least 100 times
    the measured cost of the last clone (the first clone's cost is measured
    at spawn).
  The older of the two existing checkpoints is then dropped. This keeps a
  checkpoint at or before `current - 10` at all times (or generation 0), and
  caps the overhead near 1%.
- The cost of a checkpoint is measured as the clone plus the drop of the one
  it replaces; dropping these map-heavy structures costs about as much as
  cloning them. The rule adjusts itself to whatever the clone costs,
  including the pattern index, which is copied with it.
- Memory: up to three copies of the simulation at rest (live and two
  checkpoints) and a fourth during a step back. Accepted.
- The first step back after a long stretch replays up to the work between
  two checkpoints (about 100 checkpoint costs, twice that at worst). There
  is no fixed ceiling in seconds; it runs off the UI thread.
- Time is work time (time inside steps), not wall time, so slow paced speeds
  and manual stepping do not pile up checkpoints or starve them.

### Step back

- New worker command `Cmd::StepBack`. It pauses. It does nothing more if the
  simulation has an outcome (the click can arrive after the outcome and
  before the app has seen it), or if the current generation is not above
  `floor = high.saturating_sub(10)`. Otherwise:
  - target = current - 1, where current is the worker's generation when it
    handles the command, not the generation last drawn. At high speeds the
    two differ; the user sees where it landed in the next frame.
  - Clone the newest checkpoint at or before the target. If it is below the
    floor, step the clone to the floor and keep a copy of it there as a
    checkpoint, so that the first step back pays the long replay once and
    every later one replays at most 10 steps. Then step to the target; the
    result replaces the live simulation.
  - Checkpoints after the target are dropped.
  - History: pending rows after the target are dropped, and `history_from`
    is pulled back to target + 1 if it was beyond it (the rows may already
    have been sent), so the next frame's rows start right after the target.
  - The cached lists are discarded.
- Replay time does not count towards the checkpoint budget.
- Stepping forward past `high` raises `high`. Stepping forward below it does
  not, so the floor stays where it was: 10 below the furthest point reached.
- `Frame` gains `can_step_back: bool` (current > floor and no outcome).
- Several queued `StepBack` commands in one turn of the loop are added up and
  done as one restore and one replay.
- A simulation that reaches an outcome ends the run as today; no step back
  from Finished.

### Step back in the app

- `Action::StepBack`, allowed in Running and Paused; the button is also
  disabled when the last frame says `can_step_back` is false.
- Toolbar button "Step back" beside "Step". Clicking sends the command, sets
  the state to Paused and asks for a fresh frame, as Step does.
- History rows are aligned by `history_from`, never assumed contiguous:
  - `Worker::latest_frame`, when merging queued frames, cuts the older rows
    to the newer frame's `history_from` before appending (a frame from
    before a step back may still be queued when one from after it arrives);
  - `App::take_frame` cuts the app's `History` to the frame's `history_from`
    before extending, and to the frame's generation after. Cutting `History`
    recomputes its `y_max`.
- Ending a worker whose simulation is not wanted (Restart, New simulation,
  Load) sends `Stop` and does not join the thread, so a replay in progress
  cannot freeze the UI; the thread ends by itself. Only the end of a run,
  which needs the simulation back, joins.
- An open pattern window or chooser closes on a step back (its pattern may
  not exist yet at the earlier generation).

### Restart

- `Action::Restart`, allowed in Running, Paused and Finished. Toolbar button
  "Restart".
- It ends the worker if there is one, and puts the starting cells
  (`start_cells`, already kept at launch) back into Editing at step 0.
- The view and the speed are kept: unlike a new simulation, the view is not
  refitted.
- Start or Step then runs them as for any edited soup.

## Tests

- Core: a cloned simulation, stepped on, matches the original stepped on
  (census, generation, outcome).
- Worker: step back gives the frame of the earlier generation, equal to that
  of a fresh run stepped there; it stops at the floor; `can_step_back`
  follows; a run stepped back and resumed ends with the same census and
  outcome as an untouched one; history stays gapless and without repeats, also when a frame
  from before the step back is merged with one from after it; a step back
  after the outcome changes nothing; a second step back replays from the
  floor checkpoint.
- App: the buttons' enabled states per state; the graph is cut; Restart from
  each state gives the starting cells in Editing with the view unchanged.
- Perf: generations per second on a soup-heavy run with and without
  checkpointing stay within noise of each other.

## Left to the builder

- Names and placement of the checkpoint type and its fields.
- How work time is measured (per step or per slice), provided the 1% cap
  holds.
- The exact tolerance and soup of the perf test.
