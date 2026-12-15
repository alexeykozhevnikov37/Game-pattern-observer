# Mask Index and Observe-Only Detection Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Speed up detection by recognising known patterns with masks and finding unknown ones by watching the real simulation repeat.

**Architecture:** A `PatternIndex` holds a mask for every phase and orientation of every known pattern, and replaces `ShapeCache`. An `Observer` keeps fingerprints of 16×16 areas that hold unrecognised cells, and cuts repeating patterns out of recorded cells. `Classifier` keeps its public behaviour but uses these two instead of grouping and solo tests.

**Tech Stack:** Rust (edition 2024), `rustc-hash`. No new dependencies.

**Spec:** `docs/superpowers/specs/2026-12-16-mask-index-detection-design.md`. It amends `docs/superpowers/specs/2026-12-14-game-of-life-observer-design.md` ("main spec").

## Global Constraints

- Rule B3/S23, unbounded plane. `STEP_LIMIT` = 50,000, `PERIOD_LIMIT` = 60, `EVICT_DELAY` = 10: unchanged.
- GUI and headless reach the same final census for the same starting cells. A soup's census does not depend on what the index has already found.
- Nothing is simulated on the side during a run. `solo` stays only for building the index from the catalogue, for `PatternKey::from_rle` and for `from_key`.
- Chaotic regions are never grouped.
- Unknown ships are not detected: their cells stay red and the soup runs to the step limit.
- Unchanged: pattern identity and labels, catalogue and statistics formats, ship safety and eviction, the stop rule.
- No result may depend on hash order: sort before iterating.
- Read, search and edit code only with Serena. First check that its active project is the folder you work in.
- TDD. Run only the focused tests; `cargo test --workspace` once, in Task 6. Test output stays free of warnings.

## Decisions made in this plan

Each is the planner's call and may be changed on review.

1. **Finding mask candidates.** A pattern phase is looked up from its *first* cell (smallest `(x, y)`). From there at most `WALK_CELLS` = 6 live cells are visited breadth-first through the 8 neighbours, reading all 8 neighbours of each. Every cell read is a `1` or an empty cell touching the pattern, so the pattern alone and the pattern on the plane give the same key. The walk is bounded, so chaos is not grouped.
2. **Conflicts.** All matches of a tick are sorted by: more cells first, then first cell, then cell list. They are accepted in that order if all their cells are still unrecognised. The order never uses insertion order or ids.
3. **Choosing p.** Each area counts, for every lag 1–60, for how many ticks in a row its fingerprint has equalled the one that many ticks earlier. Its lag is the one with the longest streak, the smallest on a tie. An area *repeats* while its longest streak is at least 1.
4. **Recording.** A repeating area records its actual cells every tick, keeping the last 61 ticks. Recording stops and is cleared when the area no longer repeats. One pattern over several areas uses the lcm of their lags, at most 60.
5. **History reset.** When a pattern reaches 60 tracked ticks and leaves the fingerprints, or such a pattern is destroyed, the areas its boundary overlaps start their history again. A period-60 unknown is then found at most about 60 + 2 × 60 ticks after it starts.
6. **Length of a headless check.** It is abandoned at 128 ticks if loose cells remain and some area holding them does not repeat, and at 256 ticks if any loose cells remain. Chaos costs no more than today.
7. **Memory bound.** The index keeps at most `FOUND_LIMIT` = 10,000 found patterns, then stops adding. Later unknowns are still tracked and counted, only not matched by mask. The spec says each worker keeps everything; this only prevents unbounded growth over millions of soups.
8. **Near the step limit.** A headless run that ends within 512 ticks of the limit is run again live with a catalogue-only index, as runs that reach it already are. Otherwise an earlier find could decide whether a soup settles in time.
9. **Catalogue entries that are several patterns** under the independence rule (possible by hand edit) do not enter the index. They would count two patterns as one.

## Review Focus

- A pattern across area and tile borders, at negative coordinates: found as one pattern (Task 3, `a_pulsar_across_four_areas_is_one`).
- A hand-edited catalogue entry that is really two patterns: two blocks still count as two (Task 2, `an_entry_of_two_patterns_is_left_out`).
- Two unknown oscillators close together with a combined period over 60, in different areas: both found (Task 3, `neighbouring_areas_keep_their_own_periods`).
- A small or missing catalogue: the census is the same, only later (Task 5, `census_does_not_depend_on_the_index`).
- A soup that settles just before the step limit: GUI and headless agree (Task 5, `settling_just_before_the_limit_matches_live`).

## Before Task 1

The working tree has the owner's uncommitted documents: the 2026-12-14 plan, the new spec and this plan. The owner commits them or says that they may be committed. Then create the branch `mask-index-detection` and note its base commit; Task 6 measures against it.

## File structure

| File in `crates/life-core/src` | Change |
|---|---|
| `grouping.rs` | adds patterns cut out of a whole cycle; `links` and `groups` stay |
| `pattern.rs` | adds `Periodic::from_phases`; loses `ShapeCache` in Task 4 |
| `index.rs` (new) | `Mask`, `Known`, `PatternIndex` |
| `observe.rs` (new) | `Observer`: fingerprints, recording, cutting out patterns |
| `engine.rs` | adds read access to a tile |
| `classifier.rs` | tracking, using the two new modules |
| `sim.rs`, `fast.rs` | `PatternIndex` in place of `ShapeCache`; check length |

Callers: `life-headless/src/main.rs`, `life-gui/src/app.rs`, tests in `life-gui/src/worker.rs` and `life-core/tests`.

---

### Task 1: Patterns over a whole cycle

**Files:**
- Modify: `crates/life-core/src/grouping.rs`, `crates/life-core/src/pattern.rs` (tests in their `tests` modules)

**Interfaces:**
- Consumes: `links(seeds, alive, link)`.
- Produces:

```rust
// grouping.rs
/// The pattern holding the live cell `start.1` in phase `start.0`, as its sorted cells in each
/// of the `len` phases. `alive(k, c)` is the plane in phase `k`, `None` where it is not known;
/// the first such cell the search needs is returned as the error.
/// Phase 0 moved by `shift` follows phase `len - 1`.
pub fn cycle_component(
    start: (usize, Cell), len: usize, shift: Cell,
    alive: &dyn Fn(usize, Cell) -> Option<bool>,
) -> Result<Vec<Vec<Cell>>, Cell>;
/// All patterns of a complete cycle, ordered by their first cell in phase 0.
pub fn split_cycle(phases: &[Vec<Cell>], shift: Cell) -> Vec<Vec<Vec<Cell>>>;

// pattern.rs
impl Periodic {
    /// `phases` is one or more whole cycles, each phase sorted. Reduced to the smallest period.
    pub fn from_phases(phases: Vec<Vec<Cell>>, dx: i32, dy: i32) -> Periodic;
}
```

- [ ] **Step 1: Write the failing tests**

In `grouping.rs`, with a helper `cycle(text, n) -> Vec<Vec<Cell>>` that steps a `Universe` and returns `n` sorted generations:

```rust
#[test]
fn cycles_split_by_the_rule() {
    let counts = |text, n| split_cycle(&cycle(text, n), (0, 0)).len();
    assert_eq!(counts(BI_BLOCK, 1), 1);
    assert_eq!(counts("2o2b2o$2o2b2o!", 1), 2);
    // Two tubs tip to tip: 2 live neighbours between them.
    assert_eq!(counts("bo3bo$obobobo$bo3bo!", 1), 2);
    assert_eq!(counts(TRAFFIC_LIGHT, 2), 4);
    assert_eq!(counts(PULSAR, 3), 1);
}

#[test]
fn a_ship_is_one_pattern_over_its_cycle() {
    assert_eq!(split_cycle(&cycle("bo$2bo$3o!", 4), (1, 1)).len(), 1);
}

#[test]
fn an_unknown_cell_stops_the_search() {
    let block = cells("2o$2o!");
    let alive = |_, c: Cell| (c.0 < 2).then(|| block.contains(&c));
    let unknown = cycle_component((0, (0, 0)), 1, (0, 0), &alive).unwrap_err();
    assert_eq!(unknown.0, 2);
}
```

Move the existing traffic light and pulsar texts of this module to constants. In `pattern.rs`:

```rust
#[test]
fn from_phases_equals_solo_and_reduces() {
    for body in [BLOCK, BLINKER, PENTADECATHLON, GLIDER] {
        let p = periodic(body);
        let q = Periodic::from_phases(p.phases.clone(), p.dx, p.dy);
        assert_eq!((q.period, q.dx, q.dy, &q.key), (p.period, p.dx, p.dy, &p.key));
        assert_eq!(q.boundary_at(5), p.boundary_at(5));
    }
    let blinker = periodic(BLINKER);
    let thrice = Periodic::from_phases(blinker.phases.repeat(3), 0, 0);
    assert_eq!((thrice.period, &thrice.key), (2, &blinker.key));
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p life-core --lib cycle` and `cargo test -p life-core --lib from_phases`
Expected: compile errors, the functions do not exist.

- [ ] **Step 3: Implement**

`cycle_component` is a flood fill over (phase, cell). A live cell `c` in phase `k` leads to:

- every live cell that `links` joins to it in phase `k`;
- every live cell in the 3×3 block around `c` in phases `k + 1` and `k - 1`. Those are exactly its children and parents.

Wrapping from the last phase to phase 0 subtracts `shift`, and the other way adds it. `split_cycle` calls it for each cell of phase 0 not yet covered. `solo` builds its result with `from_phases`.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test -p life-core --lib grouping` and `cargo test -p life-core --lib pattern`
Expected: PASS, no warnings.

- [ ] **Step 5: Commit**

```powershell
cargo fmt --all
cargo clippy -p life-core --all-targets -- -D warnings
git add crates/life-core/src/grouping.rs crates/life-core/src/pattern.rs
git commit -m "core: split a whole cycle into independent patterns"
```

---

### Task 2: Masks and the index

**Files:**
- Create: `crates/life-core/src/index.rs` (with a `tests` module)
- Modify: `crates/life-core/src/lib.rs` (`pub mod index;`), `crates/life-core/src/shape.rs`

**Interfaces:**
- Consumes: `split_cycle`, `Periodic::from_phases` (Task 1); `orientations`, `from_key`, `Catalogue::entries`.
- Produces:

```rust
pub const FOUND_LIMIT: usize = 10_000;

/// One phase in the pattern's own coordinates.
pub struct Mask {
    /// `1`: live cells, sorted.
    pub ones: Vec<Cell>,
    /// Empty cells touching the pattern, each with its own count.
    pub halo: Vec<(Cell, u8)>,
    /// The other `0` cells.
    pub rim: Vec<Cell>,
}
impl Mask {
    pub fn new(ones: &[Cell]) -> Mask;
    /// The spec's matching steps 1 to 3, with the mask moved by `at`.
    pub fn fits(&self, at: Cell, alive: &dyn Fn(Cell) -> bool) -> bool;
}

/// A known pattern in one orientation; `masks[k]` belongs to `pattern.phases[k]`.
pub struct Known { pub pattern: Arc<Periodic>, pub masks: Vec<Mask> }

/// `known` in phase `phase`, with its own coordinates moved by `anchor`.
pub struct Match { pub known: Arc<Known>, pub phase: u32, pub anchor: Cell }

#[derive(Clone, Default)]               // the default index is empty
pub struct PatternIndex { /* private */ }
impl PatternIndex {
    pub fn new(catalogue: &Catalogue) -> Self;
    pub fn from_keys<'a>(keys: impl IntoIterator<Item = &'a PatternKey>) -> Self;
    pub fn with_found_limit(self, limit: usize) -> Self;
    /// This index without the patterns added by `add_found`.
    pub fn catalogue_only(&self) -> Self;
    /// Adds all forms of a pattern found by observation, unless it is known or the limit is
    /// reached. Returns it in the orientation given, whether added or not.
    pub fn add_found(&mut self, pattern: Periodic) -> Arc<Known>;
    /// Every entry that fits with its first cell at `first`, in the order of decision 2.
    pub fn matches_at(&self, first: Cell, alive: &dyn Fn(Cell) -> bool) -> Vec<Match>;
    /// Number of different forms (phase and orientation).
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
    pub fn found_count(&self) -> usize;
}
```

- [ ] **Step 1: Write the failing tests**

The two masks are the owner's examples, verbatim. `draw(&Mask) -> String` is a test helper: one character per cell of the mask's bounding box, rows joined by `\n`, `-` for cells in no list.

```rust
#[test]
fn masks_equal_the_owners_examples() {
    let glider = "-00000-\n0000000\n0011100\n0000100\n-001000\n-00000-\n--000--";
    let pond = "--0000--\n-000000-\n00011000\n00100100\n00100100\n00011000\n-000000-\n--0000--";
    assert_eq!(draw(&Mask::new(&cells("3o$2bo$bo!"))), glider);
    assert_eq!(draw(&Mask::new(&cells("b2o$o2bo$o2bo$b2o!"))), pond);
}

#[test]
fn forms_are_not_repeated() {
    for (body, forms) in [(BLOCK, 1), (BEEHIVE, 2), (LOAF, 4), (BLINKER, 2), (GLIDER, 16), (LWSS, 16)] {
        assert_eq!(PatternIndex::from_keys([&key(body)]).len(), forms, "{body}");
    }
}

#[test]
fn fits_follows_the_independence_rule() {
    let fits = |body: &str, extra: &[Cell]| {
        let ones = cells(body);
        let alive = |c: Cell| ones.contains(&c) || extra.contains(&c);
        Mask::new(&ones).fits((0, 0), &alive)
    };
    assert!(fits(BLOCK, &[]));
    assert!(!fits(BLOCK, &[(2, 0)]), "touching");
    assert!(!fits(BLOCK, &[(3, 0), (3, 1), (4, 0), (4, 1)]), "bi-block");
    assert!(fits(BLOCK, &[(4, 0), (4, 1), (5, 0), (5, 1)]), "two apart");
    // A far diagonal corner adds one neighbour to a cell that has one.
    assert!(fits(BLOCK, &[(3, 3)]));
    // One more neighbour for a cell that has two: a count of 3 that differs.
    assert!(!fits(BLOCK, &[(3, 0)]));
    assert!(fits("bo$obo$bo!", &cells("5bo$4bobo$5bo!")), "tub pair");
}
```

Also write, with the assertions given:

- `every_entry_is_matched_in_every_form`: for every builtin entry, phase and orientation, placed at `(-37, 90)`, `matches_at` on its first cell returns a match with the entry's key, and that match's `pattern.phases[phase]` moved by `anchor` equals the cells placed.
- `larger_matches_come_first`: for every builtin form placed alone, the cell counts of the matches returned by `matches_at` never increase.
- `an_entry_of_two_patterns_is_left_out`: `from_keys` of the key of `"2o5b2o$2o5b2o!"` is empty.
- `found_patterns_respect_the_limit`: with limit 1, adding the block and then the blinker gives `found_count() == 1`; the returned `Known` of the blinker has 2 masks; `catalogue_only()` of it is empty.
- `adding_a_known_pattern_changes_nothing`: `len()` and `found_count()` stay the same.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p life-core --lib index`
Expected: compile errors.

- [ ] **Step 3: Implement**

- Mask cells: every cell with `|dx| <= 2 && |dy| <= 2` of a live cell, except `|dx| == 2 && |dy| == 2`. A cell excluded for one live cell may be included for another.
- `fits` checks `ones`, then that `halo` is dead, then `rim`. Only if a `rim` cell is alive does it count neighbours: it fails if a count differs from the own count and is more than 2.
- Orientations map all phases and `(dx, dy)` with the same transformation. Expose the eight maps of `shape::orientations` as a `pub(crate)` constant rather than copying them. An orientation whose phase 0 is already a known form is skipped.
- Candidates are in an `FxHashMap` from the walk key of decision 1. Fix the neighbour order, so that the key depends only on the cells read.
- `from_keys` and `add_found` skip a pattern for which `split_cycle` gives more than one part.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test -p life-core --lib index`
Expected: PASS, no warnings.

- [ ] **Step 5: Commit**

```powershell
cargo fmt --all
cargo clippy -p life-core --all-targets -- -D warnings
git add crates/life-core/src/index.rs crates/life-core/src/lib.rs crates/life-core/src/shape.rs
git commit -m "core: mask index of known patterns"
```

---

### Task 3: Finding patterns by observing

**Files:**
- Create: `crates/life-core/src/observe.rs` (with a `tests` module)
- Modify: `crates/life-core/src/lib.rs` (`pub mod observe;`), `crates/life-core/src/engine.rs`

**Interfaces:**
- Consumes: `cycle_component` (Task 1).
- Produces:

```rust
// engine.rs
/// The rows of tile `t`, bit `i` being column `i`; `None` if it has no live cells.
pub fn tile(&self, t: TileCoord) -> Option<&[u64; 64]>;

// observe.rs
/// `(x >> 4, y >> 4)`.
pub type AreaCoord = (i32, i32);
/// One row per entry, bit `i` being column `i`.
pub type AreaBits = [u16; 16];

#[derive(Default)]
pub struct Observer { /* private */ }
impl Observer {
    /// Call once per tick. `loose` has every area with unrecognised cells now, with those cells,
    /// and, possibly without any, every area where a pattern was destroyed this tick.
    /// `cells(a)` gives all live cells of area `a` except those of patterns tracked for 60 ticks.
    /// Returns the patterns found, each as its cells in every phase on the plane, now first.
    pub fn observe(
        &mut self,
        loose: &BTreeMap<AreaCoord, AreaBits>,
        cells: &dyn Fn(AreaCoord) -> AreaBits,
    ) -> Vec<Vec<Vec<Cell>>>;
    /// Starts the history of an area again (decision 5).
    pub fn forget(&mut self, area: AreaCoord);
    /// True if every area with unrecognised cells, as of the last `observe`, repeats.
    pub fn all_repeat(&self) -> bool;
}
```

- [ ] **Step 1: Write the failing tests**

Helper `watch(cells, ticks) -> Vec<(u64, PatternKey)>`: steps a `Universe`, passes all live cells as loose each tick until found, then leaves found patterns out of both arguments, and returns the tick and key of each find.

| Test | Setup | Assertion |
|---|---|---|
| `a_still_life_is_found_in_two_ticks` | block at `(3, 3)` | one find, key of the block, at tick 2 |
| `an_oscillator_is_found_after_two_periods` | blinker at `(5, 5)`; pentadecathlon at `(2, 2)` | one find each: the blinker at tick 4, the pentadecathlon at tick 30 to 45 (it enters some areas late) |
| `a_pulsar_across_four_areas_is_one` | pulsar at `(-7, -7)` | exactly one find, the pulsar |
| `independent_patterns_in_one_area_are_split` | blocks at `(1, 1)` and `(8, 8)`, blinker at `(3, 12)` | three finds: two blocks, one blinker with period 2 |
| `neighbouring_areas_keep_their_own_periods` | pentadecathlon (p15) and tumbler (p14) in adjacent areas, at least 3 cells apart in every phase | both found within 120 ticks |
| `chaos_and_ships_are_never_found` | R-pentomino for 100 ticks; a glider for 300 | no find whose cells are not periodic on the plane; none for the glider |
| `a_pattern_beside_chaos_waits` | a block whose area also holds an R-pentomino | no find while the area changes |
| `forget_restarts_the_history` | block, `forget` after tick 1 | found at tick 3 or later, not at 2 |
| `all_repeat_tells_chaos_from_order` | R-pentomino at tick 50; blinker at tick 3, before it is found | false; true |

Check each find in `chaos_and_ships_are_never_found` by stepping a `Universe` holding only the found cells for its period.

In `engine.rs`, `tile_gives_the_rows`: cells `(-1, -1)` and `(64, 2)` are bit 63 of row 63 in tile `(-1, -1)` and bit 0 of row 2 in tile `(1, 0)`; tile `(5, 5)` is `None`.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p life-core --lib observe`
Expected: compile errors.

- [ ] **Step 3: Implement the area state**

Per area: a ring of the last 60 fingerprints (`u64` hash of the bits), a streak counter per lag (decision 3), the recorded cells (decision 4) and the tick of the last attempt. An area is created when it first appears in `loose`, and dropped after 60 ticks in a row without unrecognised cells. A lag counts only once the history reaches back that far.

- [ ] **Step 4: Implement cutting out patterns**

Go through the repeating areas with loose cells in sorted order. Skip an area tried less than its lag ago; a try that ended at 2 for lack of records does not count. For each of its loose cells not yet in a pattern found this tick:

1. Start with the region `{this area}` and `P` = its lag.
2. Every area of the region must have at least `P + 1` recorded ticks, and its cells now must equal those `P` ticks ago. Otherwise the cell waits.
3. Call `cycle_component` with `P` phases, starting now; phase `k` is `P - k` ticks ago, and phase 0 is now. The region's areas answer from their records. An area with no state answers "dead": whatever lives there is independent of everything. Any other area answers "not known".
4. If a cell was not known: if its area repeats, add the area, set `P` to the lcm of the lags and go back to 2. If it does not repeat, or `P` exceeds `PERIOD_LIMIT`, the cell waits.
5. Otherwise the component is a pattern.

This is exact, not a guess: the component touches nothing else in any phase and returns to itself.

- [ ] **Step 5: Run the tests to see them pass**

Run: `cargo test -p life-core --lib observe` and `cargo test -p life-core --lib engine`
Expected: PASS, no warnings.

- [ ] **Step 6: Commit**

```powershell
cargo fmt --all
cargo clippy -p life-core --all-targets -- -D warnings
git add crates/life-core/src/observe.rs crates/life-core/src/engine.rs crates/life-core/src/lib.rs
git commit -m "core: find repeating patterns by observing areas"
```

---

### Task 4: Switch the classifier over

**Files:**
- Modify: `crates/life-core/src/classifier.rs`, `sim.rs`, `fast.rs`, `pattern.rs`
- Modify: `crates/life-headless/src/main.rs`, `crates/life-gui/src/app.rs`, `crates/life-gui/src/worker.rs` (tests)
- Modify: `crates/life-core/tests/census_equality.rs`, `eviction_guard.rs`, `perf.rs`

**Interfaces:**
- Consumes: everything produced by Tasks 2 and 3.
- Produces: `ShapeCache` is removed and `PatternIndex` takes its place in every signature:

```rust
// classifier.rs: all other public methods keep their signatures
pub fn new(index: PatternIndex, evict_delay: u32) -> Classifier;
pub fn with_evicted(index: PatternIndex, evict_delay: u32,
    evicted: BTreeMap<PatternKey, u64>, evicted_cells: u64) -> Classifier;
pub fn into_index(self) -> PatternIndex;                       // was into_cache
pub fn into_parts(self) -> (PatternIndex, BTreeMap<PatternKey, u64>, u64);
/// True if every area with loose cells repeats (`Observer::all_repeat`).
pub fn loose_repeats(&self) -> bool;
// sim.rs
pub fn Simulation::new(cells: &[Cell], index: PatternIndex, evict_delay: u32) -> Simulation;
pub fn run_live(cells: &[Cell], index: PatternIndex) -> (RunResult, PatternIndex);
// fast.rs: the same replacement in run_fast, run_fast_with_limit, run_fast_checks_only
```

- [ ] **Step 1: Write the failing classifier tests**

Add a test helper `builtin() -> PatternIndex` that clones a `LazyLock` of `PatternIndex::new(&Catalogue::builtin())`, and use it where the tests now pass `ShapeCache::default()`. Add `run_with(index, cells, ticks)`; `run` calls it with `builtin()`. Then add:

```rust
#[test]
fn unknown_patterns_are_found_and_then_matched() {
    for (body, period) in [(BLOCK, 1), (BLINKER, 2), (PULSAR, 3)] {
        let (u, c) = run_with(PatternIndex::default(), at(body, -5, -5), 12);
        assert!(all_are(&u, &c, key_category(body)), "{body}");
        assert_eq!(c.census(), Census::from([(key(body), 1)]));
        assert_eq!(c.detected(), &Census::from([(key(body), 1)]));
        // A second copy is matched by mask, so coloured after one period.
        let (u, c) = run_with(c.into_index(), at(body, 40, 9), period);
        assert!(all_are(&u, &c, key_category(body)), "{body} again");
    }
}

#[test]
fn an_unknown_ship_stays_red() {
    let (u, c) = run_with(PatternIndex::default(), at(GLIDER, 0, 0), 300);
    assert!(all_are(&u, &c, Category::Other));
    assert!(!c.settled());
}

#[test]
fn a_known_part_does_not_hide_an_unknown_pattern() {
    // Only the block is known, so the bi-block has to be found.
    let index = PatternIndex::from_keys([&key(BLOCK)]);
    let (_, c) = run_with(index, at(BI_BLOCK, 0, 0), 5);
    assert_eq!(c.census(), Census::from([(key(BI_BLOCK), 1)]));
}

#[test]
fn a_tub_pair_is_two_patterns() {
    let (_, c) = run(at("bo3bo$obobobo$bo3bo!", 0, 0), 1);
    assert_eq!(c.census(), Census::from([(key("bo$obo$bo!"), 2)]));
}

#[test]
fn a_long_lived_neighbour_does_not_hide_an_unknown() {
    // Periods 15 and 8 in one area repeat together only after 120 ticks, so the
    // pentadecathlon is found once the figure eight leaves the fingerprints at 60.
    let mut cells = at(PENTADECATHLON, 2, 2);
    cells.extend(at(FIGURE_EIGHT, 5, 12));
    let index = PatternIndex::from_keys([&key(FIGURE_EIGHT)]);
    let (_, c) = run_with(index, cells, 130);
    let expected = Census::from([(key(PENTADECATHLON), 1), (key(FIGURE_EIGHT), 1)]);
    assert_eq!(c.census(), expected);
}
```

`key_category(body)` is the category of `from_key(&key(body))`. `PENTADECATHLON` is `2bo4bo2b$2ob4ob2o$2bo4bo!` and `FIGURE_EIGHT` is `3o$3o$3o$3b3o$3b3o$3b3o!`. Check that the last test's two patterns stay at least 3 cells apart in every phase, and move the figure eight if not, keeping some of its cells in area `(0, 0)`.

Delete `large_group_deferred`. In `evicted_tallies_carry_over`, drop the assertion on the cache. All other classifier tests stay as they are: they pin what must not change, including bi-block, late second block, traffic light and pulsar.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p life-core --lib classifier`
Expected: compile errors.

- [ ] **Step 3: Implement the new `observe`**

`Object` gets the private fields `known: Arc<Known>`, `phase: u32` (at age 0), `tracked: u64` (ticks since found) and `counted: bool`. Its cells, boundary and population, and the upcoming phases in `Frontier::is_safe`, use `phase + age` where they use `age` now. `anchor` still places `phases[0]`. One tick is:

1. **Verify.** As now, including waking still lifes by changed tiles and the quick exit when the box grown by 2 holds nothing else. `Mask::fits` on the predicted phase replaces `holds` and `links`. All objects are judged on the same plane before any is dissolved.
2. **Match.** Loose cells are `live & !owned`, kept as bit tiles next to `owner`. A loose cell whose W, NW, SW and N neighbours are dead is a candidate first cell; find these with bit operations on rows. Try only tiles where that tile or one of its 8 neighbours changed or had an object dissolved, and all loose tiles on the first `observe` and on the one after the index grew. Accept by decision 2. A new object starts at age 0.
3. **Exclude.** An object with `tracked` = 60 leaves the cells given to the observer. Apply decision 5.
4. **Observe.** Each pattern found becomes `Periodic::from_phases`, normalised by its first phase, and goes through `add_found`. Dissolve every object owning one of its cells, then track it with `age` = the number of recorded phases and `tracked` = 0, so it is confirmed at once.
5. **Detected, evict, counts.** As now, except that an object is added to `detected` on the first tick it is confirmed, using `counted`: a found object never passes through `age == period`.

Remove `regroup`, `UnionFind`, `holds`, the four cadence constants and `ShapeCache` with its tests. Rewrite the module comment to describe this.

- [ ] **Step 4: Switch the callers**

- `life-gui/src/app.rs`: the simulation start uses `PatternIndex::new(&read(&self.catalogue))`, so named patterns are known in the next run.
- `life-headless/src/main.rs`: `RunSoup` takes and returns `PatternIndex`. `Job` gets `index: PatternIndex`, built once from the loaded catalogue. Each worker starts from a clone, and takes a fresh clone after a panicking soup instead of an empty one.
- Tests: the builtin index in place of `ShapeCache::default()`. `fast.rs::small_cache_changes_nothing` becomes `found_limit_changes_nothing`, comparing `with_found_limit(0)` with the default limit and dropping its `len()` assertions.

- [ ] **Step 5: Run the tests to see them pass**

Run: `cargo test -p life-core --lib` then `cargo test -p life-gui` and `cargo test -p life-headless`
Expected: PASS, no warnings.

The measured numbers in `worker.rs::ranked_orders_by_current_then_total_then_name` should not change, because the rule is the same. If they do, find out why before changing them. Tests on the unknown galaxy may need more ticks: it is now found after about two periods, not one.

- [ ] **Step 6: Commit**

```powershell
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
git add crates
git commit -m "core: detect patterns by mask and observation"
```

---

### Task 5: Headless checks and census equality

**Files:**
- Modify: `crates/life-core/src/fast.rs`, `crates/life-core/tests/census_equality.rs`

**Interfaces:**
- Consumes: `Classifier::loose_repeats`, `PatternIndex::{catalogue_only, from_keys, with_found_limit}`.
- Produces: no new public names.

- [ ] **Step 1: Write the failing tests**

In `fast.rs`:

- `a_check_finds_a_slow_unknown`: with an empty index, the pentadecathlon (p15) and the mold (p4) sharing an area, at least 3 cells apart in every phase, repeat together every 60 ticks. The check that starts at generation 0 settles them, so the run ends by generation 256 with both in the census.
- `a_run_near_the_limit_is_run_live`: R-pentomino with `limit` = its fast generation + 100 gives exactly `run_live`'s generation.
- `stops_no_earlier_than_live`: use a fresh builtin index for every run, so that neither side knows more than the other.

In `census_equality.rs`:

```rust
/// The index decides only how soon a pattern is recognised.
#[test]
fn census_does_not_depend_on_the_index() {
    let full = PatternIndex::new(&Catalogue::builtin());
    // Unknown ships are never found, so the ships have to be known.
    let ships = PatternIndex::from_keys(&ship_keys());
    // With few patterns known, parts of unknown ones often look like known ones.
    let few = PatternIndex::from_keys(ship_keys().iter().chain(&[key("2o$2o!"), key("3o!")]));
    let mut warm = full.clone();
    for seed in 0..40 {
        let cells = soup_16x16(seed);
        let expected = run_fast(&cells, full.clone()).0;
        let (warmed, back) = run_fast(&cells, warm);
        warm = back;
        let none_kept = run_fast(&cells, full.clone().with_found_limit(0)).0;
        let only_ships = run_fast(&cells, ships.clone()).0;
        let with_few = run_fast(&cells, few.clone()).0;
        for r in [&warmed, &none_kept, &only_ships, &with_few] {
            assert_eq!((r.outcome, &r.census), (expected.outcome, &expected.census), "seed {seed}");
        }
    }
}
```

`ship_keys()` returns the keys of the builtin entries with `Category::Ship`. If `only_ships` or `with_few` differs for a seed, check first whether it is the spec's known limit (unknown oscillators sharing an area with a combined period over 60). Only then replace that seed, and say so in a comment.

In `compare`, compare the census only if the outcome is `Settled`. Unsettled soups are excluded from the statistics, and what is recognised in their last ticks may depend on the index.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p life-core --lib fast`
Expected: `a_run_near_the_limit_is_run_live` fails on its generation. `a_check_finds_a_slow_unknown` may already pass if the find falls just inside 128 ticks.

- [ ] **Step 3: Implement**

- Replace `CHECK_TICKS` by `CHECK_TICKS: u64 = 128` and `CHECK_LIMIT: u64 = 256` with decision 6.
- `const LIMIT_MARGIN: u64 = 512`: `run_fast_with_limit` runs again with `run_live_with_limit` and `index.catalogue_only()` if the outcome is `StepLimit` or the generation is above `limit.saturating_sub(LIMIT_MARGIN)`. It returns the index of the first run, so nothing found is lost.
- Update the module comment.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test -p life-core --lib fast`, then `cargo test -p life-core --test census_equality` and `cargo test -p life-core --test eviction_guard`
Expected: PASS; the full comparisons are ignored.

- [ ] **Step 5: Run the full comparisons**

Run in the background: `cargo test -p life-core --release --test census_equality --test eviction_guard -- --ignored --nocapture`
Expected: PASS. They took about 25 minutes and 95 seconds before this change.

- [ ] **Step 6: Commit**

```powershell
cargo fmt --all
cargo clippy -p life-core --all-targets -- -D warnings
git add crates/life-core
git commit -m "core: headless checks long enough to observe period 60"
```

---

### Task 6: Measure, decide, update the documents

**Files:**
- Modify: `crates/life-core/tests/perf.rs` (header comment), `CLAUDE.md`
- Modify: `docs/superpowers/specs/2026-12-14-game-of-life-observer-design.md`, `docs/superpowers/specs/2026-12-16-mask-index-detection-design.md`

- [ ] **Step 1: Measure before and after on the same machine**

Make a git worktree of the base commit outside the repository. Build both in release. Then run each check alone, alternating old and new, three times each, with nothing else heavy running:

`cargo test -p life-core --release --test perf -- --ignored --nocapture --exact <check>`

The checks are `tiny_soups_throughput`, `huge_soup_fast` and `huge_soup_live_overhead`. They print their figure before asserting the budget, so a missed budget still gives a number. The old tiny-soup check takes about 18 minutes per run.

- [ ] **Step 2: Decide**

"Improves clearly" means: the worst new run beats the best old run, and the median is at least 1.5 times better. It must hold for both soups/s in `tiny_soups_throughput` and the ratio in `huge_soup_live_overhead`. `huge_soup_fast` must not get worse.

If it fails, profile and fix the largest cost, then measure again. If it still fails, stop: report the numbers to the owner and leave the branch unmerged. Do not do the steps below.

- [ ] **Step 3: Record and document**

- `perf.rs`: replace the header's table and explanation with the new medians, the date and what dominates now.
- Main spec, section 2: add the non-goal "Detecting unknown ships. Their cells stay red and the soup runs to the step limit."
- Main spec, section 4, "Pattern classifier": the chosen approach is now the mask index plus observation. Keep the two old rows, marked as replaced on 2026-12-16, and link the design.
- Main spec, section 6: replace "Independence rule" with the owner's wording from the design, and "Classifier (approach A)" with a summary of "The index" and "Finding unknown patterns by observing". Keep the note that a pulsar is one pattern.
- Design: status becomes "approved and implemented". Add decision 7 (memory bound) to "Lifetime of unknown patterns".
- `CLAUDE.md`, Invariants: "Both use the `life-core` engine, pattern index, observer, classifier, safety, stop rule and catalogue."

- [ ] **Step 4: Run all checks**

```powershell
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Expected: no warnings, all tests pass.

- [ ] **Step 5: Look at it in the app**

Run `cargo run --release -p life-gui`. Start a 300×300 soup: still lifes turn grey early, chaos stays red, nothing flickers. Draw Kok's galaxy (`6ob2o$6ob2o$7b2o$2o5b2o$2o5b2o$2o5b2o$2o$2ob6o$2ob6o!`): it turns green within about 20 ticks and is listed as "unknown osc-p8-…". Name it and start it again: it turns green after 8 ticks.

- [ ] **Step 6: Commit**

```powershell
git add crates/life-core/tests/perf.rs CLAUDE.md docs
git commit -m "docs: mask index detection in the spec, with measurements"
```
