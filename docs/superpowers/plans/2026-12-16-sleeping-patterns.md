# Sleeping Patterns and Stored Ship Extents Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make a step in the settled stretch of a run about 3–4 times cheaper without changing any result on any step.

**Architecture:** A new module records what a quiet 64×64 tile really did for one cycle; while a tile matches its recording, the objects around it sleep (no mask check, oscillators out of the owner tables). Ship safety uses extents stored once per pattern phase, and recordings also store their tile's border per phase.

**Tech Stack:** Rust, `life-core` only. No new dependencies.

**Spec:** `docs/superpowers/specs/2026-12-16-sleeping-patterns-design.md` (read it first; its section "Why this gives the same results" is the argument every task must keep true). Project rules: `CLAUDE.md`.

## Global Constraints

- No change in results: counts, red-cell count, census, detected, evicted, `settled()`, the category of every live cell and the stop generation are the same on every step as with sleeping off.
- `PERIOD_LIMIT` (60) caps a recording's `L` and the lcm over an object's zone.
- The zone of an object is every tile overlapping its boundary grown by 2, far diagonal corners included. For a non-ship this is what `Object::halo_tiles` already returns.
- Existing public signatures stay (`safety::is_safe`, `Classifier::ship_is_safe`, `all_ships_safe`, `category_at`, `objects_at`).
- Every container that is iterated is ordered (`BTreeMap`, sorted `Vec`); hash maps are only looked up.
- Code is read and edited with Serena tools only (`CLAUDE.md`). TDD. Test output free of warnings. Run only the focused tests per task; `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all` before each commit.
- Nothing Windows-specific.

## Review Focus

Each line is pinned by a test in the task named.

1. An oscillator whose zone spans four tiles (a pulsar across a tile corner) sleeps and wakes as one object. Task 4.
2. A blinker centred on a tile's edge column, with cells in the next tile every other phase, still falls asleep. Task 4.
3. Neighbours whose joint cycle exceeds 60 (periods 8 and 15) never sleep and still give the same results. Task 4.
4. A classifier attached at a generation above 0 (as `fast.rs` does) uses the universe's generation for recording phases. Task 4.
5. Everything at negative coordinates, where tile and bit arithmetic differ. Tasks 3 and 4.

## File Structure

- `crates/life-core/src/pattern.rs`: `Periodic` gains per-phase extents.
- `crates/life-core/src/safety.rs`: extent-based twin of `is_safe`.
- `crates/life-core/src/sleep.rs` (new): tile recordings. Knows tiles, rows and object ids; knows nothing about patterns or the classifier.
- `crates/life-core/src/classifier.rs`: sleeping, owner lookup, recordings driven from `observe`; frontier from extents and recorded borders.
- `crates/life-core/src/engine.rs`: one accessor for tile positions.
- `crates/life-core/tests/perf.rs`: timing test for the settled stretch.

---

### Task 1: Extents per phase and the extent-based safety test

**Files:**
- Modify: `crates/life-core/src/pattern.rs`, `crates/life-core/src/safety.rs`

**Interfaces:**
- Produces:
  - `pub type Extents = [(i32, i32); 8];` in `safety.rs`: `(min, max)` projection along each of `DIRECTIONS`, same order.
  - `pub fn extents_of(cells: &[Cell]) -> Extents` in `safety.rs` (panics on no cells).
  - `impl Periodic { pub fn extents_at(&self, age: u64) -> Extents }`: the extents of `cells_at(age)`, from values stored in `from_phases`, no allocation.
  - `pub fn is_safe_extents(upcoming: &[Extents], d: (i32, i32), others_max: &dyn Fn((i32, i32)) -> Option<i32>) -> bool`: `upcoming[k]` is the ship's extents after `k` ticks, one per phase. Same verdict as `is_safe` on the same ship. `is_safe` keeps its signature **and its own body**: it is the cell-based reference the tests compare against, so it must not call the extent version.

- [ ] **Step 1: Write the failing tests**

In `pattern.rs` tests:

```rust
#[test]
fn extents_match_the_cells() {
    // Every catalogue pattern in all 8 orientations.
    let mut patterns: Vec<Arc<Periodic>> = Vec::new();
    for k in Catalogue::builtin().keys() {
        for cells in orientations(&from_key(k).phases[0]) {
            patterns.push(periodic_of(&normalize(&cells).0)); // via `solo`
        }
    }
    for p in patterns {
        for age in 0..3 * u64::from(p.period) {
            assert_eq!(p.extents_at(age), extents_of(&p.cells_at(age)), "age {age}");
        }
    }
}
```

`periodic_of` is a test helper: `solo`, panicking on `Verdict::Other`. Adapt the first line to what `Catalogue::keys` returns.

In `safety.rs` tests: change the helper `safe` so it asserts `is_safe_extents` on `p.extents_at(k)` gives the same verdict as `is_safe` before returning it. Every existing safety test then covers both.

- [ ] **Step 2: Run them, expect compile failure** — `cargo test -p life-core --lib extents_match_the_cells` and `cargo test -p life-core --lib safety`
- [ ] **Step 3: Implement** the four items above. `holds` in the extent version needs only each phase's `min` along `u`.
- [ ] **Step 4: Run the same commands, expect PASS**
- [ ] **Step 5: Commit** — `core: store each pattern phase's extents in the 8 directions`

---

### Task 2: The classifier judges ships from extents

**Files:**
- Modify: `crates/life-core/src/classifier.rs` (`Frontier::new`, `Frontier::is_safe`)

**Interfaces:**
- Consumes: `Periodic::extents_at`, `is_safe_extents`, `Extents` (Task 1).
- Produces: no new API. `Frontier` builds fleets and tests ships without cell lists. Add `Object::extents(&self) -> Extents` (extents now, on the plane) for it.

- [ ] **Step 1: Write the failing tests** (classifier tests module)

Helper, independent of the classifier's own safety code:

```rust
/// The §7 verdict for object `id`, from cells alone: every live cell that
/// belongs to no confirmed ship of the same velocity counts against it.
fn safe_by_cells(c: &Classifier, u: &Universe, id: u64) -> bool
```

It builds `upcoming` with `cells_at` + `translate`, takes `others_max` by brute force over `u.cells()`, and calls `safety::is_safe`.

```rust
/// Two gliders. A is `GLIDER` advanced `pa` ticks, top-left of its box at
/// (0, 0), heading (1, 1). B is the first of `shape::orientations(GLIDER)`
/// whose `solo` displacement is `course`, advanced `pb` ticks, top-left of
/// its box at: (48 + lane, 48) for course (-1, -1); (48 + lane, 0) for
/// (-1, 1); (lane, 48) for (1, -1). At lane 0 both reach (24, 24) together.
fn glider_pair(course: (i32, i32), pa: u64, pb: u64, lane: i32) -> Vec<Cell>

#[test]
fn two_gliders_extents_agree_with_cells_and_safe_means_safe() {
    for course in [(-1, -1), (-1, 1), (1, -1)] {      // head-on, and both 90° courses
        let (mut clashes, mut misses) = (0, 0);
        for (pa, pb) in (0..4).flat_map(|a| (0..4).map(move |b| (a, b))) {
            for lane in -8..=8 {
                let (mut u, mut c) = start(glider_pair(course, pa, pb, lane), u32::MAX);
                let mut judged_safe: BTreeSet<u64> = BTreeSet::new();
                for _ in 0..200 {
                    tick(&mut u, &mut c);
                    let ships: Vec<u64> = c.objects().filter(|o| o.is_confirmed_ship()).map(|o| o.id).collect();
                    for &id in &ships {
                        let safe = c.ship_is_safe(id, &u);
                        assert_eq!(safe, safe_by_cells(&c, &u, id), "{course:?} {pa} {pb} {lane} at {}", u.generation());
                        if safe { judged_safe.insert(id); }
                    }
                    // A glider once judged safe is still tracked.
                    assert!(judged_safe.iter().all(|id| ships.contains(id)), "{course:?} {pa} {pb} {lane}");
                }
                let gliders = c.census().get(&key(GLIDER)).copied().unwrap_or(0);
                if gliders == 2 { misses += 1 } else { clashes += 1 }
            }
        }
        assert!(clashes > 0 && misses > 0, "{course:?}: {clashes} clashes, {misses} misses");
    }
}
```

`safe_by_cells` calls the untouched cell-based `safety::is_safe`, so after Step 3 the equality compares two different computations.

- [ ] **Step 2: Run** `cargo test -p life-core --lib two_gliders` — it must PASS against the current code (this pins today's verdicts before the refactor).
  - If the verdict equality fails, the helper is wrong; fix the helper, not the classifier.
  - If a course has no clash or no miss, widen its lane range; do not weaken the assertion.
  - If "judged safe is still tracked" fails, that is a real miss of the §7 rule (see the caveat in `safety.rs`'s module doc), most likely for a glider thrown from clash debris. Stop and report the case to the owner; do not adjust the test.
- [ ] **Step 3: Rewrite `Frontier::new` and `Frontier::is_safe`** on `Object::extents` / `extents_at` and `is_safe_extents`. No `Vec<Cell>` is built for a ship.
- [ ] **Step 4: Run** `cargo test -p life-core --lib two_gliders` and `cargo test -p life-core --lib classifier` — PASS.
- [ ] **Step 5: Commit** — `core: judge ship safety from stored extents`

---

### Task 3: Tile recordings (`sleep.rs`)

**Files:**
- Create: `crates/life-core/src/sleep.rs`
- Modify: `crates/life-core/src/lib.rs` (`mod sleep;`, crate-private)

**Interfaces:**
- Consumes: `TileCoord`, `Cell`, `PERIOD_LIMIT`, `observe::lcm`, `safety::DIRECTIONS`.
- Produces (all `pub(crate)`):

```rust
pub(crate) type Rows = [u64; 64];

/// The owner of each live cell of one tile on one step: `(row * 64 + column, id)`, sorted.
pub(crate) type Owners = Vec<(u16, u64)>;

/// A tile whose content repeats: `rows[k]` at every generation `t0 + k (mod rows.len())`.
pub(crate) struct Recorded { /* t0, rows, owners per phase, ids, borders */ }

impl Recorded {
    pub(crate) fn t0(&self) -> u64;
    pub(crate) fn period(&self) -> u32;                       // L
    pub(crate) fn ids(&self) -> &[u64];                       // every owner, sorted, no repeats
    pub(crate) fn matches(&self, generation: u64, rows: Option<&Rows>) -> bool; // None = empty tile
    pub(crate) fn owner(&self, generation: u64, c: Cell) -> Option<u64>;
    /// The largest projection of the tile's cells along each direction at
    /// `generation`; `None` if the tile is empty then. Computed on first use per phase.
    pub(crate) fn border(&self, generation: u64, t: TileCoord) -> [Option<i32>; 8];
}

#[derive(Default)]
pub(crate) struct Recordings { /* done: FxHashMap<TileCoord, Recorded>, running: FxHashMap<..> */ }

impl Recordings {
    /// Adds this step of a quiet tile. `period_of` gives an owner's period.
    /// Steps must be consecutive: a call for another generation than the last
    /// one plus 1 starts the recording again from this step. Returns true if
    /// the tile has just become recorded. A tile whose L exceeds PERIOD_LIMIT
    /// never does.
    pub(crate) fn record(&mut self, t: TileCoord, generation: u64, rows: Option<&Rows>,
                         owners: Owners, period_of: &dyn Fn(u64) -> u32) -> bool;
    /// Forgets a recording in progress (the tile was not quiet).
    pub(crate) fn restart(&mut self, t: TileCoord);
    pub(crate) fn get(&self, t: TileCoord) -> Option<&Recorded>;
    /// Drops a finished or running recording; true if a finished one was dropped.
    pub(crate) fn drop(&mut self, t: TileCoord) -> bool;
    /// True if `t` has a finished recording.
    pub(crate) fn is_recorded(&self, t: TileCoord) -> bool;
    /// Every recorded tile with L > 1, in order: the ones compared on every
    /// step. Kept as an ordered set, not rebuilt per call.
    pub(crate) fn cycling(&self) -> impl Iterator<Item = TileCoord> + '_;
}
```

Until Task 4 uses the module, put `#![allow(dead_code)]` at the top of `sleep.rs` so clippy passes; Task 5 removes it.

`L` is the lcm of the periods of all owners seen so far in the running recording and may grow; the recording is finished when it holds `L` consecutive steps. `t0` is the generation of its first step.

- [ ] **Step 1: Write the failing tests** (in `sleep.rs`), one per rule:
  - `an_empty_tile_is_recorded_in_one_step`: `record(t, 7, None, vec![], ..)` returns true; `period() == 1`; `matches(100, None)`; `!matches(100, Some(&rows_with_one_cell))`.
  - `a_blinker_tile_needs_two_steps`: owners of period 2; first `record` false, second true; `t0() == g`; `matches(g + 2, phase0)`, `matches(g + 3, phase1)`, `!matches(g + 3, phase0)`.
  - `owners_seen_in_any_step_count`: step 1 has owner 5 (period 2), step 2 has no cells; recorded after 2 steps; `ids() == [5]`; `owner(g, cell) == Some(5)`, `owner(g + 1, cell) == None`.
  - `a_later_owner_lengthens_the_cycle`: step 1 owner period 2, step 2 adds an owner of period 3; recorded only after 6 steps.
  - `a_gap_starts_again`: `record` at `g`, then at `g + 2`, with period 2: still not recorded; recorded at `g + 3`, `t0() == g + 2`.
  - `restart_forgets_progress`, `drop_reports_a_finished_recording`.
  - `too_long_a_cycle_is_never_recorded`: owners of periods 8 and 15; 200 consecutive `record` calls all return false.
  - `border_is_per_phase_and_right_at_negative_tiles`: tile `(-2, -1)`, two phases with different cells; `border(g, t)` and `border(g + 1, t)` equal the brute-force projections of the cells' plane coordinates.
- [ ] **Step 2: Run** `cargo test -p life-core --lib sleep` — compile failure.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test -p life-core --lib sleep` — PASS.
- [ ] **Step 5: Commit** — `core: record what a quiet tile does for one cycle`

---

### Task 4: Sleeping in the classifier

**Files:**
- Modify: `crates/life-core/src/classifier.rs` (module doc, `Object`, `Classifier` fields, `observe`, `verify`, `match_known`, `find_unknown`, `track`, `destroy`, `remove_waited`, `update_counts`, `category_at`, `Frontier`)

**Interfaces:**
- Consumes: everything from Task 3.
- Produces (private to the classifier unless noted):
  - `Object.asleep: bool`.
  - `Classifier.records: Recordings`, `Classifier.sleeping: bool` (true by default; tests set it false to get today's behaviour), `Classifier.osc_near: FxHashMap<TileCoord, Vec<u64>>` (tile → oscillators whose zone holds it, the twin of `still_near`, kept up in `track` and `destroy` the same way), `Classifier.generation: u64` (the universe's generation at the last `observe`; `category_at` has no universe to ask), `Classifier.wanted: BTreeSet<TileCoord>` (unrecorded tiles to try recording, below).
  - `fn owner_of(&self, c: Cell) -> Option<u64>`: the recording's owner at `self.generation` if `c`'s tile is recorded, else `owner`. Every former `self.owner.get` / `contains_key` on a live cell goes through it (`category_at`, `match_known`, `find_unknown`, `Frontier`).
  - `fn loose_in(&self, u, t) -> Rows` and `fn seen_in(&self, u, t) -> Rows`: `EMPTY` for a recorded tile, otherwise `owned.left_in` / `settled_cells.left_in`. `match_known` and `find_unknown` use only these.
  - `fn drop_record(&mut self, t: TileCoord)`: drops the recording and wakes every sleeper in `still_near[t]` and `osc_near[t]`; a waking oscillator's current cells go back into `owner`, `owned`, `settled_cells`.

**Order inside `observe`** (the design fixes it):

1. Start of `verify`: for each tile in `records.cycling()`, and each recorded tile in `u.changed_tiles()`, drop the recording if `!matches(u.generation(), u.tile(t))`. Sleepers woken here are handled in this step's loop like awake objects.
2. `dirty.extend`: only changed tiles that are not recorded after step 1.
3. `verify` loop: a sleeping object gets `age += 1; tracked += 1` and nothing else. `woken` (still lifes to check) skips sleeping ones.
4. `destroy`: first `drop_record` for every recorded tile that lists the object among `ids()`, then as today. `remove_waited` and `track`: `drop_record` for each tile holding one of the object's cells.
5. `find_unknown`: the observer's callback returns `[0; 16]` for an area in a recorded tile.
6. End of `observe`, after `evict`, before `update_counts`: recording, then falling asleep (below).
7. `update_counts`: `loose = population − owner.len() − (live cells of sleeping oscillators)`.

**Wanted tiles.** `wanted` holds the unrecorded zone tiles of every awake settled non-ship that `verify` checked with `stands` on this step: oscillators always, still lifes only when a tile near them changed. It is kept up where that changes (in the `verify` loop, when a recording finishes or is dropped, when an object is destroyed), not rebuilt by scanning all objects. A tile leaves it when recorded or when no such object is near it any more.

**Recording step.** For every tile in `wanted`, in order: a tile in `dirty` is not quiet (it still holds cells the observer sees); otherwise it is quiet if `seen_in(u, t) == EMPTY` and no owner of its cells is a ship. If quiet, `records.record(t, u.generation(), u.tile(t), owners, ..)` with owners read from `owner`; otherwise `records.restart(t)`. When `record` returns true, remove the tile from `dirty` and `wanted`.

**Falling asleep.** When `record` returns true for a tile, and on every later step while some awake settled non-ship has that tile in its zone and all its zone recorded but the lcm wait not yet over: an object falls asleep when it is settled, not a ship, every zone tile is recorded, `lcm(L) <= PERIOD_LIMIT`, and `generation − max(t0) >= lcm(L)`. A sleeping oscillator's cells leave `owner`, `owned`, `settled_cells`. How the waiting objects are remembered is the builder's choice; it must not scan all objects on every step once everything sleeps.

- [ ] **Step 1: Write the failing tests** (classifier tests module)

```rust
/// Runs `cells` twice, sleeping on and off, with eviction after `delay`, and
/// asserts on every step that both agree on counts, loose_count, census,
/// detected, evicted, settled and the category of every live cell. Stops when
/// both are settled or after `limit` steps. Returns the run with sleeping on.
fn assert_same_as_awake(cells: Vec<Cell>, delay: u32, limit: u64) -> (Universe, Classifier)

fn asleep(c: &Classifier) -> usize   // objects with `asleep`

fn strip(m: u32, n: u32, seed: u64) -> Vec<Cell>   // like `soup`, m×n at p 0.5
```

  - `sleeping_changes_nothing_in_soups`: `assert_same_as_awake` with delay 10, limit 8,000 on: strips 600×5 (seeds 1, 2, 3), squares 60×60 at p 0.5 (seeds 1, 2), one 48×48 soup with `Symmetry` other than `None`, and strip seed 1 translated by `(-5000, -5000)`. For the first strip also assert `asleep(&c) > 0` at the end.
  - `a_blinker_falls_asleep_and_leaves_the_tables`: blinker at `(10, 10)`; run `SETTLED_AFTER + 5` ticks; `asleep == 1`; `c.owner.is_empty()`; `category_at` of each live cell is `Oscillator`; `loose_count() == 0`; `counts().oscillator == 3`.
  - `a_blinker_on_a_tile_edge_falls_asleep`: horizontal blinker with its centre at column 63 (cells at x = 62, 63, 64 every other phase); same assertions.
  - `a_pulsar_across_four_tiles_sleeps_and_wakes_as_one`: pulsar at `(58, 58)`; asleep after `SETTLED_AFTER + 10`; then `assert_same_as_awake` on the pulsar plus a glider aimed at it: same destruction step both ways.
  - `a_glider_wakes_a_sleeping_blinker`: blinker plus a glider starting 200 cells away on a collision course; `assert_same_as_awake`, and assert the blinker was asleep at some step before the hit.
  - `a_ship_evicted_from_a_tile_being_recorded_leaves_nothing_seen`: a blinker and a glider that passes through the blinker's tile without touching it and is evicted (delay 10) while still in that tile; `assert_same_as_awake`, and at the end the blinker is asleep, its tile is not in `dirty`, and `loose_repeats()` agrees with the awake run on every step.
  - `neighbours_of_periods_2_and_3_wait_for_six_joint_steps`: a horizontal blinker `at(BLINKER, 60, 26)` (cells to column 62, tile `(0, 0)`) and a pulsar `at(PULSAR, 66, 20)` (period 3; its phases reach column 65, so its zone includes tile `(0, 0)` and the blinker's zone includes tile `(1, 0)`); record the generation at which each tile became recorded (`records.get(t).map(Recorded::t0)`); neither object is asleep before `max(t0) + 6`, both are at `max(t0) + 6`.
  - `a_still_life_beside_a_blinker_sleeps_too`: a block at `(61, 20)` (zone in tiles `(0, 0)` and `(1, 0)`) and a blinker `at(BLINKER, 40, 20)`; after `SETTLED_AFTER + 10` ticks both are asleep, although no oscillator's zone reaches tile `(1, 0)`.
  - `too_long_a_joint_cycle_never_sleeps`: figure eight (p8) and pentadecathlon (p15) in one tile with 6 empty columns between their boundaries; after `SETTLED_AFTER + 200` ticks `asleep == 0`; `assert_same_as_awake` holds.
  - `the_zone_of_a_block_includes_its_far_corner_tile`: block at `(61, 61)` (cells 61..=62). Of all cells within 2 of it, only the far diagonal corner `(64, 64)` lies in tile `(1, 1)`. Assert the tracked block's `halo_tiles()` contain `(1, 1)`. (This passes today; it pins the zone so nobody trims the corners later.)
  - `attached_mid_run_sleeping_changes_nothing`: step a 600×5 strip 300 times with no classifier, then attach two classifiers (sleeping on, off) and compare every step as above.

- [ ] **Step 2: Run** `cargo test -p life-core --lib sleeping_changes_nothing` (and the others by name) — compile failure on `sleeping` / `asleep`.
- [ ] **Step 3: Implement** in the order of the list above. Update the module doc's "Work per tick" paragraph.
- [ ] **Step 4: Run** `cargo test -p life-core --lib classifier`, `cargo test -p life-core --lib sim`, `cargo test -p life-core --lib fast`, `cargo test -p life-core --test census_equality`, `cargo test -p life-core --test eviction_guard` — PASS.
- [ ] **Step 5: Commit** — `core: patterns sleep while their tiles repeat a recorded cycle`

---

### Task 5: The border of everything else from recordings

**Files:**
- Modify: `crates/life-core/src/engine.rs`, `crates/life-core/src/classifier.rs` (`Frontier`)

**Interfaces:**
- Consumes: `Recorded::border` (Task 3), `Classifier.records` (Task 4).
- Produces: `impl Universe { pub fn tile_coords(&self) -> impl Iterator<Item = TileCoord> + '_ }` (tiles holding live cells, no particular order). `Frontier`'s `rest` for a direction is computed by `fn rest_border(&self, dir_index: usize) -> Option<i32>` on `Frontier`: tiles sorted by their best possible reach, farthest first, stopping early as `Universe::max_projection` does; a recorded tile contributes `border(generation, t)[dir_index]` (it holds no ship cells), any other tile is scanned cell by cell, skipping cells owned by confirmed ships.

- [ ] **Step 1: Write the failing test** (classifier tests)

```rust
#[test]
fn rest_border_equals_a_full_scan() {
    // Strip soups run with eviction disabled, so ships stay on the plane.
    for seed in 1..=3 {
        let (mut u, mut c) = start(strip(600, 5, seed), u32::MAX);
        for _ in 0..1500 {
            tick(&mut u, &mut c);
            if u.generation() % 50 == 0 {
                let frontier = Frontier::new(&c, &u);
                for (i, &dir) in DIRECTIONS.iter().enumerate() {
                    let skip = |cell| c.owner_of(cell).is_some_and(|id| c.objects[&id].is_confirmed_ship());
                    assert_eq!(frontier.rest_border(i), u.max_projection(dir, &skip), "seed {seed} dir {dir:?}");
                }
            }
        }
        assert!(asleep(&c) > 0);
    }
}
```

- [ ] **Step 2: Run** `cargo test -p life-core --lib rest_border` — compile failure.
- [ ] **Step 3: Implement** `tile_coords` (with a one-line engine test) and `rest_border`; `Frontier::is_safe` uses it. Remove the `#![allow(dead_code)]` from `sleep.rs`. Keep `Universe::max_projection`: the test above is its remaining caller and its own tests stay.
- [ ] **Step 4: Run** `cargo test -p life-core --lib rest_border`, `cargo test -p life-core --lib two_gliders`, `cargo test -p life-core --lib sleeping_changes_nothing`, `cargo test -p life-core --lib engine` — PASS.
- [ ] **Step 5: Commit** — `core: take the frontier of sleeping tiles from their recordings`

---

### Task 6: Timing test, documents, clean-up

**Files:**
- Modify: `crates/life-core/tests/perf.rs`, `docs/superpowers/specs/2026-12-14-game-of-life-observer-design.md` (§6, classifier item 3), `docs/superpowers/specs/2026-12-16-mask-index-detection-design.md` ("After a match the pattern is tracked"), `docs/superpowers/specs/2026-12-16-sleeping-patterns-design.md` (status line)
- Delete: `crates/life-core/tests/scratch_profile.rs`

- [ ] **Step 1: Add the ignored timing test** `settled_strip_step_time` to `perf.rs`: the 4000×5 soup, seed 1, `Simulation::new(.., EVICT_DELAY)`, stepped to its outcome. It times the steps before and after the first step with `loose_count() == 0` that is not followed by a red cell (in practice: generation 4,500 as the split), prints both totals and the mean step time of the second part, and asserts the outcome is `Settled` at generation 9,771 and the mean settled step is at most 0.6 ms (the design's goal is about 0.4 ms; the assertion leaves room for a slower machine). Baseline before this plan: about 1.5 ms.
- [ ] **Step 2: Run** `cargo test -p life-core --release --test perf settled_strip_step_time -- --ignored --nocapture` — PASS. Also run `huge_soup_live_overhead` and `huge_soup_fast` the same way, three times each, and compare the median printed times with the header table: neither may be more than 5% slower. (`huge_soup_live_overhead` already fails its own 5x budget, as the header says; only its printed time matters here.) If the chaotic phase is slower, stop and report before going on.
- [ ] **Step 3: Record** the three numbers in the header table of `perf.rs` with the date.
- [ ] **Step 4: Update the documents**: main spec §6 item 3 gains "A tracked pattern whose surroundings are proven to repeat is not re-checked until they change (see the sleeping patterns design)"; the mask index design gets the same pointer; the sleeping design's status becomes "approved and implemented".
- [ ] **Step 5: Delete** `scratch_profile.rs`.
- [ ] **Step 6: Run everything** — `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` — all PASS, no warnings.
- [ ] **Step 7: Commit** — `core: time the settled stretch; docs: sleeping patterns`
