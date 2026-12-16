# Game of Life Observer Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Rust soup observatory for Conway's Life: a GUI that burns a random soup down to classified ash and grows a pattern catalogue, and a headless runner that collects pattern statistics over many soups.

**Architecture:** A Cargo workspace with one library (`life-core`: engine, soup generator, classifier, ship safety, stop rule, catalogue, headless runner) and two thin binaries (`life-headless`, `life-gui`). The classifier keeps a set of *tracked objects* whose future is predicted by a cached solo simulation; everything not tracked is "other". The GUI runs the simulation on a worker thread and exchanges view requests and rendered frames with the egui thread.

**Tech Stack:** Rust 1.100 (edition 2024), `serde` + `serde_json`, `clap` (derive), `eframe`/`egui`, `rfd` (file dialog), `proptest` and `tempfile` (dev). Add every dependency with `cargo add` so the current release is used; do not pin versions from memory.

**Spec:** `docs/superpowers/specs/2026-12-14-game-of-life-observer-design.md` — read it first. Section numbers below (§) refer to it.

## Global Constraints

- Rule B3/S23 only, unbounded plane.
- Step limit: 50,000 steps, in both modes (`STEP_LIMIT`).
- Period limit: 60 (`PERIOD_LIMIT`). Anything slower is "other".
- Eviction delay: 10 ticks after a ship is first recognised and safe (`EVICT_DELAY`), identical in the GUI and in headless.
- Nothing Windows-specific. One codebase; both front ends call the same `life-core` code for engine, classifier, safety, stop rule and catalogue.
- The same soup definition (template, parameters, symmetry, seed) always yields the same cells, on every machine and in every future build. The RNG is therefore implemented in the crate, not taken from a dependency.
- GUI and headless must reach the same final census for the same starting cells.
- Coordinates: `Cell = (i32, i32)` is `(x, y)`; y grows downward (RLE and screen convention).
- Colours: background black; still life grey `(128,128,128)`; oscillator green `(0,200,0)`; ship blue `(64,160,255)`; other red `(220,0,0)`; grid `(40,40,40)`.

## Decisions made in this plan (spec §11 and gaps)

Each is the builder's call and may be changed on review.

1. **Crates:** `crates/life-core`, `crates/life-headless`, `crates/life-gui`.
2. **Template axes:** in "m×n", m is the width (x) and n the height (y).
3. **Maximum template sizes:** m, n ≤ 4000; r ≤ 2000; line count ≤ 10,000; p in [0, 1]; m, n, r ≥ 1.
4. **Classifier model:** tracked objects + loose cells (Task 6). Cells of a tracked object are never regrouped while its prediction holds, which is what makes a pulsar one pattern in every phase.
5. **Grouping cadence (the §3 large-soup deferral):** tracked objects are verified every tick. Loose cells are regrouped every tick while there are at most 150,000 of them (raised from 20,000, which left still lifes red for up to 64 ticks and made the history graph saw), otherwise on generations that are a multiple of 64. Groups larger than 256 cells are solo-tested only on ticks where `generation % 64 == 0`.
6. **Shape cache:** keyed by the translation-normalised cell list; lives for a whole headless worker thread, not one soup, because a verdict depends only on the shape.
7. **Ship boundary:** for a ship, the bounding box of its current phase (gives the spec's glider 3×3 and LWSS 5×4); for everything else the bounding box of the union of phases.
8. **Safety margin (§7):** see Task 7. The gap is exactly the derived minimum: 3 along an orthogonal direction, 5 along a diagonal one, checked at every phase. No extra slack (owner's decision).
9. **Headless cheap signal:** population has repeated with lag 60 for 60 ticks, tested every 16 ticks; a failed check blocks signal-triggered checks for 256 ticks; fallback check every 2,048 ticks; each check watches at most 128 ticks.
10. **Evicted ship cell counts** are frozen at the population the ship had when evicted.
11. **Editing-state cells** are drawn white (nothing is classified before Start).
12. **Full screen** means borderless fullscreen; F11 toggles it.
13. **Speeds:** 1, 2, 5, 10, 30, 60, 120, 500 steps/s, Instant. **Zoom:** ×1.25 per wheel notch. **Grid** drawn only when a cell is at least 6 px.
14. **Catalogue file:** the one `assets/catalogue.json` (`Catalogue::default_path()`, resolved from `CARGO_MANIFEST_DIR` at compile time), shared by the GUI and headless for every build profile. Nothing is created: a missing file is an error. There is no option to point elsewhere. The reference catalogue `assets/catalogue_etalon.json` is embedded in `life-core` for tests only (`Catalogue::etalon()`); no program reads it.
15. **Scope:** the spec covers three subsystems. They share one library and one acceptance test (GUI/headless census equality), so this is one plan in three milestones; each milestone ends with working, tested software.

## Spec issue to resolve with the owner

§7 calls the half-plane rule a proof, citing a limit of 1 cell per 2 ticks orthogonally and 1 per 4 diagonally on how fast change spreads into empty space. That limit holds for spaceships, not for arbitrary debris: a straight run of 2k+1 live cells on the frontier advances at 1 cell per tick for k ticks. The rule is therefore a very strong heuristic, not a proof. With the derived margin, a run of 5 collinear frontier cells right behind a ship, at the minimum gap, could reach its neighbourhood. The owner has decided to keep §7 exactly as written, with no extra margin. This plan implements it that way and adds an empirical guard (Task 8, `eviction_never_changes_census`). If the owner wants the anti-goal "removing a ship that could still be hit" to hold with certainty, eviction must wait until everything behind the ship has settled; that is a spec change, not made here.

## Review Focus

1. **Empty soup** (p = 0, count = 0, or everything erased before Start): stops at generation 0 as settled; headless prints 0 for per-cell figures instead of dividing by zero. → Tasks 8, 11.
2. **Missing, corrupt or hand-edited `catalogue.json`:** missing and corrupt are both reported as errors; nothing is created or overwritten, so the user's names are not lost. → Task 9.
3. **Load of an RLE that headless did not write** (no metadata, another rule, garbage): plain B3/S23 RLE opens as cells; anything else shows an error and leaves the current simulation untouched. → Tasks 2, 15.
4. **Statistics file interrupted or damaged:** written to a temp file and renamed, so a killed run cannot destroy accumulated totals; a corrupt or limit-mismatched file is refused with a clear message and left as it is. → Task 11.
5. **Out-of-range soup parameters** (p = 1.5, m = 0, diagonal symmetry with m ≠ n, m = 10⁹): rejected with a message by one shared validator, in the CLI and in the dialog. → Tasks 3, 11, 15.

## Conventions for every task

- TDD: write the listed tests first, run them and see them fail, implement, see them pass.
- Test command: `cargo test -p <crate> <test_name>`; before committing, `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` must be clean.
- Commit at the end of each task with the message given.
- Signatures in **Interfaces** are binding; private helpers are the implementer's choice.

## File structure

```
Cargo.toml                         workspace
assets/catalogue.json              the one working catalogue (read and written by the programs)
assets/catalogue_etalon.json       reference catalogue, embedded by life-core for tests only
crates/life-core/src/
  lib.rs        Cell, Rect, constants, re-exports
  engine.rs     Universe: sparse 64×64 bit tiles
  rle.rs        RLE parse/write with comment lines
  shape.rs      normalise, 8 orientations, bounding box
  rng.rs        SplitMix64, derive_seed
  soup.rs       Template, Symmetry, SoupSpec, validate, generate
  pattern.rs    Category, PatternKey, Periodic, Verdict, solo, ShapeCache
  grouping.rs   independence rule on one generation
  classifier.rs tracked objects, loose cells, counts, census
  safety.rs     ship safety test
  sim.rs        Simulation, Outcome, run_live (stop rule, step limit)
  fast.rs       run_fast (headless strategy)
  catalogue.rs  Catalogue, auto_label
  stats.rs      StatsFile, soup-kind slug, unsettled soup files
crates/life-core/tests/            integration tests (census equality, eviction guard, perf)
crates/life-headless/src/main.rs   CLI, worker threads, summary table
crates/life-gui/src/
  main.rs       eframe launch
  view.rs       View transform, zoom limits
  render.rs     cells → RGBA
  worker.rs     simulation thread, Cmd/Frame protocol
  app.rs        state machine, toolbar, layout
  canvas.rs     canvas widget: texture, pan/zoom, hover, grid
  edit.rs       draw/select tools, clipboard
  graph.rs      history graph geometry
  stats_panel.rs left panel
  dialogs.rs    new simulation, name pattern, cycle animation, errors
```

---

# Milestone 1 — core library

### Task 1: Workspace and engine

**Files:** Create `Cargo.toml`, `crates/life-core/Cargo.toml`, `crates/life-core/src/{lib.rs,engine.rs}`. Modify `.gitignore` (add `target/`).

**Interfaces — Produces:**

```rust
// lib.rs
pub type Cell = (i32, i32);
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect { pub x0: i32, pub y0: i32, pub x1: i32, pub y1: i32 } // inclusive
impl Rect { pub fn width(&self) -> i32; pub fn height(&self) -> i32;
            pub fn contains(&self, c: Cell) -> bool; pub fn expand(&self, by: i32) -> Rect;
            pub fn intersects(&self, o: &Rect) -> bool; }
pub const STEP_LIMIT: u64 = 50_000;
pub const PERIOD_LIMIT: u32 = 60;

// engine.rs
pub type TileCoord = (i32, i32);           // (x >> 6, y >> 6)
#[derive(Clone, Default)] pub struct Universe { /* HashMap<TileCoord, [u64; 64]> */ }
impl Universe {
    pub fn new() -> Self;
    pub fn from_cells(cells: impl IntoIterator<Item = Cell>) -> Self;
    pub fn get(&self, c: Cell) -> bool;
    pub fn set(&mut self, c: Cell, alive: bool);
    pub fn remove(&mut self, cells: &[Cell]);
    pub fn step(&mut self);
    pub fn generation(&self) -> u64;
    pub fn population(&self) -> u64;                 // O(1), maintained incrementally
    pub fn cells(&self) -> Vec<Cell>;                // sorted ascending as tuples
    pub fn bounds(&self) -> Option<Rect>;
    pub fn changed_tiles(&self) -> &[TileCoord];     // tiles whose content differs from before the last step()
    pub fn tile_cells(&self, t: TileCoord, out: &mut Vec<Cell>);
    /// Max of x*u.0 + y*u.1 over live cells for which skip(cell) is false.
    pub fn max_projection(&self, u: (i32, i32), skip: &dyn Fn(Cell) -> bool) -> Option<i32>;
}
```

Engine notes: one `u64` per row, bit i = column i. Neighbour counts by bitwise half/full adders over the three rows and their left/right shifts, taking edge bits from the eight neighbouring tiles. A tile is recomputed only if it or a neighbour changed in the previous step; empty tiles are dropped. `max_projection` visits tiles in descending order of their best possible projection and stops when that bound is below the best found.

- [ ] **Step 1:** Scaffold the workspace (`cargo new --lib crates/life-core`, workspace `Cargo.toml` with `resolver = "3"`), `cargo add --dev proptest -p life-core`.
- [ ] **Step 2:** Write tests in `engine.rs`. A private test helper `naive_step(&BTreeSet<Cell>) -> BTreeSet<Cell>` is the reference.

```rust
#[test] fn blinker_oscillates()        // from_cells([(0,0),(1,0),(2,0)]) → step → cells()==[(1,-1),(1,0),(1,1)]; population()==3; generation()==1
#[test] fn glider_crosses_tile_edges() // glider at (60,60): after 40 steps cells == start shifted by (10,10)
#[test] fn negative_coordinates()      // glider at (-70,-70): 40 steps, matches naive
#[test] fn changed_tiles_empty_for_block() // block: after step, changed_tiles().is_empty()
#[test] fn changed_tiles_lists_blinker_tile()
#[test] fn remove_and_population()     // remove(&[..]) lowers population(); get() false
#[test] fn max_projection_skips()      // cells (0,0),(10,0): u=(1,0) → Some(10); skipping (10,0) → Some(0); empty → None
proptest! { fn matches_naive(cells in vec((-80i32..80, -80i32..80), 0..400), steps in 1usize..40) {
    // Universe and naive agree on cells() and population() after every step
} }
```

- [ ] **Step 3:** Run, see failures; implement `lib.rs` and `engine.rs`; run until green.
- [ ] **Step 4:** Commit `add workspace and sparse tile engine`.

### Task 2: RLE and shape utilities

**Files:** Create `crates/life-core/src/{rle.rs,shape.rs}`; modify `lib.rs`.

**Interfaces — Produces:**

```rust
// rle.rs
pub struct Rle { pub cells: Vec<Cell>, pub comments: Vec<String> } // cells relative to top-left (0,0); comments without the "#C " prefix
#[derive(Debug)] pub enum RleError { Syntax(String), UnsupportedRule(String) }
pub fn parse(text: &str) -> Result<Rle, RleError>;   // header optional; a rule other than B3/S23 (any case, also "Life") → UnsupportedRule
pub fn write(cells: &[Cell], comments: &[String]) -> String; // "#C ..." lines, "x = W, y = H, rule = B3/S23", body ≤ 70 chars per line
pub fn body(cells: &[Cell]) -> String;               // one-line body only, e.g. "bo$2bo$3o!"; cells normalised first

// shape.rs
pub fn bbox(cells: &[Cell]) -> Option<Rect>;
pub fn normalize(cells: &[Cell]) -> (Vec<Cell>, Cell); // sorted, min x = min y = 0; second value = the offset removed
pub fn orientations(cells: &[Cell]) -> [Vec<Cell>; 8]; // 4 rotations × mirror, each normalised
pub fn translate(cells: &[Cell], by: Cell) -> Vec<Cell>;
```

- [ ] **Step 1:** Tests.

```rust
// rle.rs
#[test] fn parse_glider()        // "x = 3, y = 3, rule = B3/S23\nbo$2bo$3o!" → [(0,2),(1,0),(1,2),(2,1),(2,2)] sorted
#[test] fn parse_without_header()// "3o!" → 3 cells
#[test] fn parse_keeps_comments()// "#C seed=0x2a\n#N ignored\nx = 1, y = 1\no!" → comments == ["seed=0x2a"]
#[test] fn parse_multiline_and_run_counts() // "2b3o2$o!" spans a blank row
#[test] fn rejects_other_rule()  // "x = 1, y = 1, rule = B36/S23\no!" → Err(UnsupportedRule)
#[test] fn rejects_garbage()     // "hello world" → Err(Syntax); "" → Err(Syntax)
#[test] fn accepts_empty_pattern() // "x = 0, y = 0, rule = B3/S23\n!" → Ok with no cells
proptest! { fn roundtrip(cells in set((0i32..90, 0i32..90), 1..300)) { parse(&write(&c, &[])).cells == normalize(&c).0 } }
// shape.rs
#[test] fn normalize_moves_to_origin() // [(5,7),(6,7)] → ([(0,0),(1,0)], (5,7))
#[test] fn eight_orientations_of_glider_are_distinct()
#[test] fn block_orientations_all_equal()
```

- [ ] **Step 2:** Run, fail, implement, pass.
- [ ] **Step 3:** Commit `add RLE and shape utilities`.

### Task 3: Soup generation

**Files:** Create `crates/life-core/src/{rng.rs,soup.rs}`; `cargo add serde -F derive -p life-core`.

**Interfaces — Produces:**

```rust
// rng.rs
pub struct SplitMix64(u64);
impl SplitMix64 { pub fn new(seed: u64) -> Self; pub fn next_u64(&mut self) -> u64;
                  pub fn next_f64(&mut self) -> f64;            // (next_u64() >> 11) as f64 / 2^53
                  pub fn below(&mut self, n: u32) -> u32; }     // ((next_u64() >> 32) * n as u64 >> 32) as u32
pub fn derive_seed(base: u64, index: u64) -> u64; // SplitMix64::new(base.wrapping_add(index.wrapping_mul(0x9E3779B97F4A7C15))).next_u64()

// soup.rs  (all types: Clone, PartialEq, Debug, Serialize, Deserialize)
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Template { Rect { m: u32, n: u32, p: f64 }, Circle { r: u32, p: f64 },
                    Gradient { r: u32, p: f64 }, Lines { m: u32, n: u32, count: u32 } }
#[serde(rename_all = "snake_case")]
pub enum Symmetry { None, Horizontal, Diagonal, Centre, TwoAxes }
pub struct SoupKind { pub template: Template, pub symmetry: Symmetry }
pub struct SoupSpec { pub kind: SoupKind, pub seed: u64 }
pub const MAX_SIDE: u32 = 4000; pub const MAX_RADIUS: u32 = 2000; pub const MAX_LINES: u32 = 10_000;
pub fn validate(kind: &SoupKind) -> Result<(), String>;  // message names the offending parameter
pub fn generate(spec: &SoupSpec) -> Vec<Cell>;           // sorted; panics only if validate() would fail
impl SoupKind { pub fn slug(&self) -> String; }          // "rect-16x16-p0.5-none", "circle-r20-p0.3-centre", "gradient-r20-p0.9-two_axes", "lines-64x64-c12-diagonal"
```

SplitMix64 is the standard algorithm (state += 0x9E3779B97F4A7C15; z = state; z = (z ^ z>>30) × 0xBF58476D1CE4E5B9; z = (z ^ z>>27) × 0x94D049BB133111EB; z ^ z>>31).

Generation rules, all in a box with top-left `(x0, y0)` and size `w × h`:
- Rect: `w=m, h=n, x0=-(m/2), y0=-(n/2)`; cells visited row by row, alive if `next_f64() < p`.
- Circle / Gradient: box `x0=y0=-r, w=h=2r+1`; visit row by row; outside `x²+y² ≤ r²` draw nothing and consume no random number; Circle alive if `next_f64() < p`; Gradient alive if `next_f64() < p·(1 − √(x²+y²)/r)`.
- Lines: box as Rect; for each line draw four `below()` values (x1 in w, y1 in h, x2 in w, y2 in h) and rasterise with Bresenham.
- Symmetry is applied after generation, with box coordinates `i = x−x0`, `j = y−y0`: Horizontal keeps `j < ⌈h/2⌉` and copies to `(i, h−1−j)`; TwoAxes keeps `i < ⌈w/2⌉ ∧ j < ⌈h/2⌉` and copies to the three mirror images; Centre keeps `j < h/2`, plus `i < ⌈w/2⌉` on the middle row when h is odd, and copies to `(w−1−i, h−1−j)`; Diagonal keeps `i ≥ j` and copies to `(j, i)`. Cells outside the kept part are discarded first.
- `validate`: bounds from decision 3; p finite and in [0,1]; Diagonal on Rect or Lines requires m == n.

- [ ] **Step 1:** Tests.

```rust
#[test] fn splitmix_reference_values() // SplitMix64::new(0): first three outputs 0xE220A8397B1DCDAF, 0x6E789E6AA1B965F4, 0x06C45D188009454F
#[test] fn same_spec_same_cells()      // generate twice → equal; seed+1 → different
#[test] fn golden_rect_soup()          // Rect{8,8,0.5}, None, seed 1 → compare with a literal the implementer records once, then never changes
#[test] fn rect_centred_and_bounded()  // Rect{16,10,1.0}: 160 cells, bbox == Rect{-8,-5,7,4}
#[test] fn density_close_to_p()        // Rect{200,200,0.3}: population within 0.3·40000 ± 600
#[test] fn circle_within_radius()      // Circle{20,1.0}: every cell x²+y² ≤ 400, count == number of lattice points in the disc
#[test] fn gradient_denser_at_centre() // Gradient{40,0.9}: density inside radius 10 > density in ring 30..40; nothing beyond 40
#[test] fn lines_one_line_is_connected() // Lines{50,50,1}: cells form one 8-connected set inside the box
#[test] fn lines_zero_count_is_empty()
#[test] fn symmetries_hold()           // for each symmetry on Rect{17,17,0.5} and Rect{16,16,0.5}: the set equals its own mirror image
#[test] fn symmetry_keeps_density_of_generated_part() // Horizontal on Rect{100,100,0.4}: top half population within 2000 ± 150
#[test] fn validate_rejects()          // p=1.5; p=NaN; m=0; m=4001; r=2001; count=10_001; Diagonal with Rect{10,12,..} — each Err, message contains the parameter name
#[test] fn slug_examples()             // the four strings above
#[test] fn derive_seed_differs_by_index()
```

- [ ] **Step 2:** Run, fail, implement, pass. Commit `add deterministic soup generator`.

### Task 4: Solo test, pattern identity, shape cache

**Files:** Create `crates/life-core/src/pattern.rs`.

**Interfaces — Consumes:** `Universe`, `shape::*`. **Produces:**

```rust
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)] #[serde(rename_all = "snake_case")]
pub enum Category { Still, Oscillator, Ship, Other }
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct PatternKey(Vec<Cell>);
impl PatternKey { pub fn cells(&self) -> &[Cell]; pub fn to_rle(&self) -> String; // rle::body
                  pub fn from_rle(body: &str) -> Result<PatternKey, RleError>; }  // re-canonicalises by running solo
pub struct Periodic {
    pub period: u32, pub dx: i32, pub dy: i32,
    pub phases: Vec<Vec<Cell>>, // phases[k] = cells k ticks after the tested shape, in that shape's coordinates (true positions, not re-normalised)
    pub key: PatternKey,
}
impl Periodic {
    pub fn category(&self) -> Category;          // period 1 → Still; dx==dy==0 → Oscillator; else Ship
    pub fn cells_at(&self, age: u64) -> Vec<Cell>; // phases[age % period] shifted by (age / period)·(dx,dy)
    pub fn boundary_at(&self, age: u64) -> Rect; // decision 7
    pub fn fingerprint(&self) -> String;         // first 6 hex digits of 64-bit FNV-1a over key cells as little-endian i32 pairs
}
#[derive(Clone)] pub enum Verdict { Other, Periodic(Arc<Periodic>) }
pub fn solo(normalized: &[Cell]) -> Verdict;
pub fn from_key(key: &PatternKey) -> Arc<Periodic>;   // solo of the key's cells; a key is always periodic
#[derive(Default)] pub struct ShapeCache { /* HashMap<Vec<Cell>, Verdict> */ }
impl ShapeCache { pub fn verdict(&mut self, normalized: &[Cell]) -> Verdict; pub fn len(&self) -> usize; }
```

`solo`: run the shape alone in a scratch `Universe` for up to `PERIOD_LIMIT` ticks; the first tick t at which the cells equal the start translated by some `(dx, dy)` gives the period. An empty universe or no return within 60 ticks is `Other`. `key`: over every phase and each of its 8 orientations (normalised), the least under the order "fewer cells first, then lexicographic cell list". The key is therefore the same whichever phase or orientation was tested.

- [ ] **Step 1:** Tests.

```rust
#[test] fn block_is_still()          // period 1, Still
#[test] fn blinker_is_p2_oscillator()
#[test] fn glider_is_ship()          // "bo$2bo$3o!": period 4, (dx,dy)==(1,1), Ship
#[test] fn lwss_is_ship()            // "bo2bo$o4b$o3bo$4o!": period 4, (dx,dy)==(-2,0)
#[test] fn pentadecathlon_p15()      // "2bo4bo2b$2ob4ob2o$2bo4bo!"
#[test] fn r_pentomino_is_other()    // "b2o$2o$bo!"
#[test] fn dying_shape_is_other()    // single cell
#[test] fn key_same_for_all_phases_and_orientations() // every phase × orientation of glider and of beacon "2o2b$o3b$3bo$2b2o!" → one key
#[test] fn key_prefers_smallest_phase() // beacon key has 6 cells
#[test] fn boundaries_match_spec()   // block 2×2, pond "b2o$o2bo$o2bo$b2o!" 4×4, blinker 3×3 at every age, glider 3×3 at ages 0..8, LWSS 5×4 at ages 0..8
#[test] fn glider_boundary_moves()   // boundary_at(4) == boundary_at(0) shifted by (1,1)
#[test] fn cells_at_matches_engine() // glider: cells_at(a) == engine cells after a steps, a in 0..12
#[test] fn cache_returns_same_arc()  // two verdict() calls → Arc::ptr_eq; len()==1
#[test] fn key_rle_roundtrip()       // PatternKey::from_rle(&k.to_rle()) == k; from_key(&k).key == k
```

- [ ] **Step 2:** Run, fail, implement, pass. Commit `add solo test and pattern identity`.

### Task 5: Independence rule on one generation

**Files:** Create `crates/life-core/src/grouping.rs`.

**Interfaces — Produces:**

```rust
/// Partition `cells` (one generation, complete) into patterns by the §6 rule.
/// Each group sorted; groups ordered by their first cell.
pub fn groups(cells: &[Cell]) -> Vec<Vec<Cell>>;
/// Union-find building block reused by the classifier: calls `link(a, b)` for every pair that must be
/// in one pattern, looking only at `seeds` and the cells around them. `alive` answers for any cell.
pub fn links(seeds: &[Cell], alive: &dyn Fn(Cell) -> bool, link: &mut dyn FnMut(Cell, Cell));
```

Rule as code: (a) two live cells that are 8-neighbours are linked; (b) for every dead cell with 3 or more live neighbours, all of its live neighbours are linked to each other. `links` examines every seed and every dead cell adjacent to a seed.

- [ ] **Step 1:** Tests.

```rust
#[test] fn bi_block_is_one()        // "2ob2o$2ob2o!" → 1 group of 8
#[test] fn blocks_two_apart_are_two() // "2o2b2o$2o2b2o!" → 2 groups
#[test] fn traffic_light_is_four_blinkers() // "2b3o2b2$o5bo$o5bo$o5bo2$2b3o!" → 4 groups of 3; same after one engine step
#[test] fn pulsar_phase_is_one()    // "2b3o3b3o2b2$o4bobo4bo$o4bobo4bo$o4bobo4bo$2b3o3b3o2b2$2b3o3b3o2b$o4bobo4bo$o4bobo4bo$o4bobo4bo2$2b3o3b3o!" → 1 group of 48
#[test] fn diagonal_touch_is_one()  // [(0,0),(1,1)] → 1 group
#[test] fn empty_input()            // → no groups
#[test] fn links_sees_cells_outside_seeds() // seeds = left block of the bi-block only, alive = whole bi-block → a link joins a left cell to a right cell
```

- [ ] **Step 2:** Run, fail, implement, pass. Commit `add independence-rule grouping`.

### Task 6: Classifier

**Files:** Create `crates/life-core/src/classifier.rs`.

**Interfaces — Consumes:** `Universe`, `ShapeCache`, `Verdict`, `Periodic`, `grouping::links`. **Produces:**

```rust
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Counts { pub still: u64, pub oscillator: u64, pub ship: u64, pub other: u64 }
impl Counts { pub fn total(&self) -> u64; }
pub type Census = BTreeMap<PatternKey, u64>;
pub struct Object { pub id: u64, pub pattern: Arc<Periodic>, pub anchor: Cell, pub age: u64 }
impl Object { pub fn confirmed(&self) -> bool;   // age >= period
              pub fn category(&self) -> Category; // Other until confirmed
              pub fn cells(&self) -> Vec<Cell>;   // absolute, current tick
              pub fn boundary(&self) -> Rect; }   // absolute, current tick
pub struct Classifier { /* objects, cell→object map, loose cells, dirty tiles, cache, evicted, evict_delay */ }
impl Classifier {
    pub fn new(cache: ShapeCache, evict_delay: u32) -> Self;   // u32::MAX disables eviction
    pub fn into_cache(self) -> ShapeCache;
    /// Call once for the current generation, then after every Universe::step(). May remove evicted ships from `u` (Task 7).
    pub fn observe(&mut self, u: &mut Universe);
    pub fn category_at(&self, c: Cell) -> Category;            // for a live cell
    pub fn counts(&self) -> Counts;                             // live cells by category, plus frozen cells of evicted ships under `ship`
    pub fn loose_count(&self) -> u64;
    pub fn objects(&self) -> impl Iterator<Item = &Object>;
    pub fn objects_at(&self, c: Cell) -> Vec<&Object>;          // objects whose boundary contains c
    pub fn census(&self) -> Census;                             // confirmed objects + evicted ships
    pub fn evicted(&self) -> &BTreeMap<PatternKey, u64>;
    pub fn pattern(&self, key: &PatternKey) -> Option<Arc<Periodic>>; // any pattern seen in this run
    pub fn settled(&self) -> bool;                              // Task 8
}
```

Behaviour of `observe`, in this order:

1. **Verify tracked objects.** Each object's age advances by 1 (not on the first call). Let P = its predicted cells now and H = P dilated by one cell. The object survives iff every cell of P is alive and no other cell of H is alive. A still life is verified only when a tile touching its H is in `changed_tiles()`; all others every tick. A failed object is dissolved: its surviving cells become loose and its tiles dirty.
2. **Merge check.** While verifying an object (and once when it is created), run `links` over its cells: if a dead cell with 3+ live neighbours touches this object and any other object or loose cell, every object involved is dissolved into loose cells.
3. **Regroup loose cells** on the cadence of decision 5: collect live cells in dirty tiles that no object owns, union them with `links` (a link reaching a tracked object's cell dissolves that object into the group), and for each resulting group look up `ShapeCache::verdict` of its normalised shape (subject to the 256-cell / 64-tick deferral). `Periodic` → new object with age 0, anchored at the group's position; `Other` → cells stay loose. A tile stays dirty while it holds loose cells or changed in the last step.
4. Update `counts`.

A cell is coloured by its object's `category()`; loose cells and unconfirmed objects are `Other`.

- [ ] **Step 1:** Tests (helper `run(rle_or_cells, ticks) -> (Universe, Classifier)` observes at generation 0 and after each step, eviction disabled).

```rust
#[test] fn block_grey_after_one_tick()    // gen 0: Other; gen 1: Still; counts().still == 4
#[test] fn blinker_green_after_two_ticks()// gen 1: Other; gen 2: Oscillator
#[test] fn glider_blue_after_four_ticks() // gen 3: Other; gen 4: Ship
#[test] fn early_block_grey_while_rest_red() // block at (40,40) + R-pentomino at (0,0): at gen 1 block cells Still, counts().other > 0
#[test] fn pulsar_is_one_object_in_every_phase() // after 3, 4, 5 ticks: objects().count()==1, period 3, all cells Oscillator
#[test] fn traffic_light_is_four_objects()       // 4 objects, all with the blinker key
#[test] fn bi_block_is_one_object()              // key has 8 cells
#[test] fn disturbed_block_turns_red()    // block at (0,0), glider at (-30,-30): at gen 50 block is Still; at the first tick the glider's cells touch the block's halo both are Other
#[test] fn counts_total_equals_population() // 32×32 p=0.5 soup, seed 7, every tick for 300 ticks: counts().total() == population()
#[test] fn census_counts_confirmed_only() // two blocks + one blinker far apart, 3 ticks: {block: 2, blinker: 1}
#[test] fn attach_mid_run()               // step 500 ticks without a classifier, then new + observe for 10 ticks: no panic, counts total == population
#[test] fn objects_at_uses_boundary()     // blinker "3o!" at (0,0): objects_at((1,-1)).len()==1 at every tick; objects_at((3,3)) empty
#[test] fn large_group_deferred()         // 600-cell random blob: ShapeCache::len() does not grow on ticks where generation % 64 != 0
```

`objects_at` returns every object whose boundary contains the cell (§9 hover lists all names); independent patterns with overlapping boundaries are too rare to construct by hand, so only the single-object case is tested.

- [ ] **Step 2:** Run, fail, implement, pass. Commit `add live classifier with tracked objects`.

### Task 7: Ship safety and eviction

**Files:** Create `crates/life-core/src/safety.rs`; modify `classifier.rs`.

**Interfaces — Produces:**

```rust
// safety.rs
pub const DIRECTIONS: [(i32, i32); 8] = [(1,0),(-1,0),(0,1),(0,-1),(1,1),(1,-1),(-1,1),(-1,-1)];
pub fn required_gap(u: (i32, i32)) -> i32;   // 3 if orthogonal, 5 if diagonal
/// `upcoming[k]` = the ship's absolute cells k ticks from now, k in 0..period.
/// `others_max(u)` = max projection onto u of every live cell that counts against this ship, or None if there is none.
pub fn is_safe(upcoming: &[Vec<Cell>], d: (i32, i32), others_max: &dyn Fn((i32, i32)) -> Option<i32>) -> bool;

// classifier.rs additions
impl Classifier { pub fn ship_is_safe(&self, id: u64, u: &Universe) -> bool;
                  pub fn all_ships_safe(&self, u: &Universe) -> bool; }
```

`is_safe` is true iff some `u` in `DIRECTIONS` satisfies both:
- limit speed: `d.0*u.0 + d.1*u.1 == period / 2` with `period` even (a glider qualifies only on its own diagonal; an orthogonal c/2 ship qualifies on its axis and on the two diagonals leaning its way);
- margin: `others_max(u)` is `None`, or for every k in `0..period`: `min over upcoming[k] of proj_u − (others_max(u) + (k+1)/2) ≥ required_gap(u)` (integer division; the `(k+1)/2` term is the one-cell advance on odd ticks).

Derivation to put in the module doc comment: by §7 the frontier of everything behind the line advances at most ⌈k/2⌉ in projection after k ticks; two cells can share a neighbour only at Chebyshev distance ≤ 2, which is a projection difference of at most 2 orthogonally and 4 diagonally; the gap must exceed that. Ship and frontier both advance `period/2` per period, so checking one period covers all time. Also record there that the §7 premise is a spaceship speed limit, not a bound on arbitrary debris (see "Spec issue" above).

Cells that count against a ship: every live cell except its own and except the cells of *confirmed* ships with the same velocity (`d1·P2 == d2·P1` component-wise).

Eviction inside `observe` (after step 3): a confirmed ship that is safe for `evict_delay` consecutive `observe` calls after the one in which it was first found safe is removed from the universe with `Universe::remove`; its key is counted in `evicted` and its current population is added permanently to `counts().ship`. If a ship stops being safe its wait restarts. After any eviction in a call, re-test the remaining ships in the same call (the ships behind may now be safe).

- [ ] **Step 1:** Tests.

```rust
// safety.rs
#[test] fn glider_exact_margin()    // glider moving (1,1); others_max((1,1)) chosen so the minimum over phases of the gap is exactly 5 → true; others one cell closer → false
#[test] fn lwss_exact_margin()      // same for the west-moving LWSS with u=(-1,0) and gap 3
#[test] fn lwss_safe_by_diagonal_line() // others_max returns a blocking value for (-1,0) and None for (-1,-1) → true
#[test] fn glider_not_safe_by_orthogonal_line() // others_max is None only for (1,0) and (0,1), blocking elsewhere → false
#[test] fn alone_is_safe()          // others_max always None → true
#[test] fn slow_ship_never_safe()   // period 4, d=(1,0) (hypothetical) with others_max None everywhere → false
// classifier.rs
#[test] fn glider_leaving_block_is_evicted() // block at (0,0), glider at (10,10) moving away, evict_delay 10: glider gone from the universe by generation 17; evicted()[glider]==1; counts().ship==5 from then on; population()==4
#[test] fn glider_towards_block_never_safe() // block at (0,0), glider at (-30,-30): all_ships_safe false at every tick while a ship object exists
#[test] fn trailing_glider_freed_by_eviction() // LWSS moving west with a glider behind it on a diverging course, delay 10: both end in evicted(), the glider at least 10 ticks after the LWSS
#[test] fn same_velocity_ships_ignore_each_other() // two gliders side by side, same direction, nothing else: both safe once confirmed
#[test] fn eviction_disabled_keeps_ship() // evict_delay u32::MAX: glider still in the universe at gen 100, ship_is_safe true
#[test] fn graph_has_no_drop_on_eviction() // glider + block, delay 10: counts().total() is 9 on every tick from 0 to 60
```

- [ ] **Step 2:** Run, fail, implement, pass. Commit `add ship safety test and eviction`.

### Task 8: Stop rule and simulation driver

**Files:** Create `crates/life-core/src/sim.rs`, `crates/life-core/tests/eviction_guard.rs`; modify `classifier.rs` (`settled`).

**Interfaces — Produces:**

```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Outcome { Settled, StepLimit }
pub struct Simulation { pub universe: Universe, pub classifier: Classifier, /* outcome */ }
impl Simulation {
    pub fn new(cells: &[Cell], cache: ShapeCache, evict_delay: u32) -> Self; // observes generation 0
    pub fn outcome(&self) -> Option<Outcome>;
    pub fn step(&mut self) -> Option<Outcome>;  // no-op returning the outcome once finished
    pub fn initial_population(&self) -> u64;
}
pub const EVICT_DELAY: u32 = 10;   // used by run_live, run_fast and the GUI alike
pub struct RunResult { pub outcome: Outcome, pub generation: u64, pub census: Census, pub initial_population: u64 }
pub fn run_live(cells: &[Cell], cache: ShapeCache) -> (RunResult, ShapeCache); // evict_delay = EVICT_DELAY
```

`Classifier::settled()` is true iff the universe is empty, or all of:
- no loose cells and every object is confirmed;
- every pair of non-ship objects with different periods whose boundaries, each expanded by one cell, intersect has `min(age_a, age_b) ≥ lcm(period_a, period_b)`;
- `all_ships_safe`.

`Simulation::step`: if finished, return the outcome; `universe.step()`; `classifier.observe()`; `Settled` if `settled()`, else `StepLimit` if `generation() == STEP_LIMIT`. `new` also checks `settled()` so an empty universe is `Settled` at generation 0.

- [ ] **Step 1:** Tests.

```rust
// sim.rs
#[test] fn empty_soup_settles_at_zero()   // new(&[]).outcome()==Some(Settled); run_live(&[]) → generation 0, empty census
#[test] fn block_settles_at_one()         // generation 1, census {block:1}
#[test] fn glider_alone_settles()         // Settled; census {glider:1}
#[test] fn no_stop_before_collision()     // block at (0,0) + glider at (-30,-30): outcome() is None at every tick before 100
#[test] fn r_pentomino_census()           // run_live: Settled at a generation ≥ 1103; glider count 6; Σ count × key cell count == 116. Print the census: the standard ash is block 8, beehive 4, blinker 4, boat 1, loaf 1, ship 1 — assert that too unless the independence rule merges some of them, in which case assert what the rule gives and say why in a comment
#[test] fn step_limit_reached()           // Gosper gun RLE: outcome StepLimit, generation 50_000  (#[ignore] if slower than 20 s; run it once and record the time)
#[test] fn mixed_periods_wait_for_lcm()   // a p2 and a p3 oscillator placed so their expanded boundaries intersect and they stay 2 objects (assert that first): settled() false while min age < 6, true after
#[test] fn stopped_simulation_does_not_advance() // step() after Settled leaves generation() unchanged
// tests/eviction_guard.rs
#[test] fn eviction_never_changes_census() // for seed in 0..2000, Rect{20,20,0.5}: A = run_live. B = plain Universe stepped to A.generation + 2000, then Classifier::new(_, u32::MAX) observed for 130 ticks → census. Assert A.census == B.census. Skip seeds where A is StepLimit.
```

- [ ] **Step 2:** Run, fail, implement, pass. If `eviction_never_changes_census` fails, stop and report the seed to the owner — it is evidence for the spec issue above, not something to patch around.
- [ ] **Step 3:** Commit `add stop rule and simulation driver`.

### Task 9: Catalogue

**Files:** Create `crates/life-core/src/catalogue.rs`, `assets/catalogue.json`, `crates/life-core/tests/catalogue_entries.rs`; `cargo add serde_json -p life-core`, `cargo add --dev tempfile -p life-core`.

**Interfaces — Produces:**

```rust
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Entry { pub name: String, pub rle: String, pub category: Category, pub period: u32, pub dx: i32, pub dy: i32 }
#[derive(Debug)] pub enum CatalogueError { Io(std::io::Error), Corrupt(String), EmptyName, DuplicateName(String), AlreadyNamed(String), NotPeriodic }
pub struct Catalogue { /* entries, key → index, path */ }
impl Catalogue {
    pub fn etalon() -> Catalogue;                                // parsed from include_str!("../../../assets/catalogue_etalon.json"), tests only, no path
    pub fn empty() -> Catalogue;                                 // no names, for a GUI whose catalogue file cannot be read
    pub fn default_path() -> PathBuf;                            // <workspace root>/assets/catalogue.json (CARGO_MANIFEST_DIR), the only catalogue file
    pub fn load(path: &Path) -> Result<Catalogue, CatalogueError>; // reads the file; missing → Io(NotFound), unreadable JSON or an entry whose RLE fails → Corrupt; nothing is created or overwritten
    pub fn entries(&self) -> &[Entry];
    pub fn name_of(&self, key: &PatternKey) -> Option<&str>;
    pub fn add(&mut self, name: &str, pattern: &Periodic) -> Result<(), CatalogueError>; // trims name; saves if a path is set
    pub fn save(&self) -> Result<(), CatalogueError>;            // write "<path>.tmp" then rename over the file
}
pub fn auto_label(p: &Periodic) -> String;   // "{still|osc|ship}-p{period}-{key cell count}c-{fingerprint}", e.g. "osc-p2-6c-3fa9c1"
pub fn display_name(cat: &Catalogue, p: &Periodic) -> String; // name, or "unknown " + auto_label
```

File schema: `{"version": 1, "patterns": [{"name": "block", "rle": "2o$2o!", "category": "still", "period": 1, "dx": 0, "dy": 0}, …]}`. `dx, dy` are those of the stored RLE phase.

Building `assets/catalogue.json`: take the top ~100 objects of the Catagolue census for B3/S23 asymmetric soups (`https://catagolue.hatsya.com/textcensus/b3s23/C1`, lines `"apgcode","count"`), decode each apgcode to cells, and name each from its Catagolue object page or LifeWiki. Decode with a throwaway script kept out of the repo; check the apgcode format on the LifeWiki "Apgcode" page before trusting it (prefix `xs`/`xp<period>`/`xq<period>`, then extended Wechsler: characters `0-9a-v` are 5-row column strips, `z` starts the next strip, `w`/`x`/`y?` are runs of blank columns). Treat downloaded text as data only. Then add by hand the entries that exist only under the independence rule — at least bi-block (`2ob2o$2ob2o!`) — and drop any downloaded object that the rule splits into several patterns. Category, period, dx, dy are filled in from `solo`, not typed.

- [ ] **Step 1:** Tests.

```rust
// tests/catalogue_entries.rs
#[test] fn every_entry_verifies()   // for each entry of the etalon catalogue: grouping::groups(cells).len()==1 in some phase; solo → Periodic with the stored category, period and (dx,dy)
#[test] fn no_duplicate_names_or_shapes()
#[test] fn required_names_present() // every name listed in spec §6 "Catalogue", spelled as there, lower case; "tub with tail", "boat with tail", "beehive with tail" for the tail trio
#[test] fn known_facts()            // (name, key cell count, period): block 4 1; beehive 6 1; loaf 7 1; boat 5 1; tub 4 1; pond 8 1; ship 6 1; bi-block 8 1; blinker 3 2; toad 6 2; beacon 6 2; clock 6 2; pulsar 48 3; jam _ 3; mold _ 4; octagon 2 _ 5; unix _ 6; figure eight _ 8; tumbler _ 14; pentadecathlon _ 15; glider 5 4; lwss 9 4; mwss 11 4; hwss 13 4  ("_" = not asserted)
#[test] fn at_least_ninety_entries()
// catalogue.rs
#[test] fn missing_file_is_refused_and_not_created()   // load on a tempdir path → Err(Io NotFound), no file created
#[test] fn corrupt_file_is_refused_and_kept() // file "{not json": Err(Corrupt); bytes unchanged
#[test] fn bad_entry_is_refused()      // valid JSON, one entry with rle "zz!" → Err(Corrupt)
#[test] fn add_persists()              // add("my thing", p) → reload → name_of(key)==Some("my thing")
#[test] fn add_rejects()               // "" and "   " → EmptyName; "block" → DuplicateName; the block's own pattern under a new name → AlreadyNamed
#[test] fn name_found_from_any_phase() // key from solo of the beacon's other phase, rotated → "beacon"
#[test] fn auto_label_format()         // unknown p2 with a 6-cell key → matches ^osc-p2-6c-[0-9a-f]{6}$
```

- [ ] **Step 2:** Run, fail; implement `catalogue.rs`; build the JSON; pass.
- [ ] **Step 3:** Commit `add pattern catalogue and starting data`.

---

# Milestone 2 — headless

### Task 10: Fast runner

**Files:** Create `crates/life-core/src/fast.rs`, `crates/life-core/tests/census_equality.rs`.

**Interfaces — Consumes:** `Universe`, `Classifier`, `RunResult`. **Produces:**

```rust
pub fn run_fast(cells: &[Cell], cache: ShapeCache) -> (RunResult, ShapeCache);
```

Algorithm:
- Step the bare `Universe`, recording `population() + evicted_cells` each tick (`evicted_cells` = frozen populations of ships evicted so far in this soup).
- **Trigger** a check when either (a) `generation % 16 == 0`, at least 120 ticks are recorded since the last check ended, at least 256 ticks have passed since a failed check, and `pop[t−i] == pop[t−i−60]` for all i in 0..60; or (b) 2,048 ticks have passed since the last check ended. Also check at generation 0 (empty or already-settled input).
- **Check:** create `Classifier::new(cache, EVICT_DELAY)` carrying the `evicted` tallies forward, `observe` each tick. Finish as `Settled` as soon as `settled()`. Eviction follows exactly the GUI's rule, including the 10-tick wait; a ship's wait restarts if the check is abandoned. Abandon the check (keep the cache and the evicted tallies, drop the rest) when 128 ticks have passed and `loose_count() > 0`; while `loose_count() == 0` keep watching past 128 ticks.
- `generation == STEP_LIMIT` → `StepLimit`.

Carrying evicted tallies across checks needs `Classifier::with_evicted(cache, evict_delay, evicted: BTreeMap<PatternKey, u64>, evicted_cells: u64)` and `into_parts(self) -> (ShapeCache, BTreeMap<PatternKey, u64>, u64)`; add them to `classifier.rs`.

- [ ] **Step 1:** Tests.

```rust
// fast.rs
#[test] fn empty_and_block()         // same results as run_live
#[test] fn r_pentomino_same_census_as_live()
#[test] fn stops_no_earlier_than_live() // 50 seeds of Rect{24,24,0.5}: fast.generation >= live.generation
#[test] fn fallback_catches_odd_period() // tumbler (p14, from the builtin catalogue) alone: Settled before generation 2,300
#[test] fn gun_is_step_limit()       // #[ignore] if slow, as in Task 8
// tests/census_equality.rs
#[test] fn matches_between_live_and_fast() // seeds 0..3000 of Rect{16,16,0.5}; 0..300 of Rect{48,48,0.37}; 0..100 each of Circle{20,0.5}+Centre, Gradient{30,0.9}+TwoAxes, Lines{40,40,12}+Diagonal: outcome and census equal
```

- [ ] **Step 2:** Run, fail, implement, pass. A mismatch names its soup spec in the assertion message.
- [ ] **Step 3:** Commit `add fast headless runner`.

### Task 11: Statistics, unsettled soups, CLI

**Files:** Create `crates/life-core/src/stats.rs`, `crates/life-headless/{Cargo.toml,src/main.rs}`, `crates/life-headless/tests/cli.rs`; `cargo add clap -F derive -p life-headless`, dev `tempfile`.

**Interfaces — Produces:**

```rust
// stats.rs
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct PatternStat { pub name: String, pub occurrences: u64, pub category: Category, pub period: u32 } // name: catalogue name or `unknown <label>`, set from the catalogue before each save
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct StatsFile { pub version: u32, pub soup: SoupKind, pub step_limit: u64, pub period_limit: u32,
                       pub soups_run: u64, pub soups_settled: u64, pub soups_unsettled: u64,
                       pub starting_cells_settled: u64, pub patterns: BTreeMap<String, PatternStat> } // key = PatternKey::to_rle()
#[derive(Debug)] pub enum StatsError { Io(std::io::Error), Corrupt(String), KindMismatch, LimitMismatch { file_step: u64, file_period: u32 } }
impl StatsFile {
    pub fn new(kind: &SoupKind) -> Self;                       // current STEP_LIMIT / PERIOD_LIMIT
    pub fn path(dir: &Path, kind: &SoupKind) -> PathBuf;       // dir/"stats"/"<slug>.json"; save creates the stats folder
    pub fn name_patterns(&mut self, catalogue: &Catalogue);    // sets each PatternStat.name from the catalogue
    pub fn load_or_new(dir: &Path, kind: &SoupKind) -> Result<Self, StatsError>;
    pub fn add(&mut self, r: &RunResult);                      // unsettled: only soups_run and soups_unsettled change; category and period of a new key come from pattern::from_key
    pub fn merge(&mut self, other: &StatsFile);
    pub fn save(&self, dir: &Path) -> Result<(), StatsError>;  // temp file + rename
    pub fn per_cell(&self, occurrences: u64) -> f64;           // occurrences / starting_cells_settled; 0.0 when the denominator is 0
}
pub fn write_unsettled(dir: &Path, spec: &SoupSpec, cells: &[Cell]) -> std::io::Result<PathBuf>; // dir/"unsettled"/"<slug>-seed<16 hex digits>.rle"
pub struct LoadedSoup { pub cells: Vec<Cell>, pub spec: Option<SoupSpec> }
pub fn read_soup(text: &str) -> Result<LoadedSoup, RleError>;  // spec is None for RLE without the metadata; cells placed at the saved origin, else centred on (0,0)
```

Unsettled file comment lines, in this order: `life-observer soup`, `kind=<SoupKind as compact JSON>`, `seed=0x<16 hex>`, `origin=<x>,<y>` (top-left of the cells' bounding box).

CLI (`life-headless`):

```
--template <rect|circle|gradient|lines>  --m <u32> --n <u32> --r <u32> --p <f64> --count <u32>
--symmetry <none|horizontal|diagonal|centre|two-axes>   (default none)
--soups <u64>   --threads <usize> (default: available_parallelism)   --seed <u64> (default: random, printed)
--out <dir> (default ".")   (no catalogue option: names always come from Catalogue::default_path())
```

Parameters a template does not use are rejected; missing ones are reported by name; `soup::validate` runs before anything else. Exit code 2 on any argument, catalogue or stats-file error, with the message on stderr and nothing written.

Running: `std::thread::scope` with `--threads` workers pulling soup indices from an `AtomicU64`; soup i uses `derive_seed(base, i)`; each worker owns one `ShapeCache` and one `StatsFile::new`, whose counts it hands over about once a minute and at the end; the main thread merges them into `load_or_new` and saves about once a minute (checkpoints) and at the end, so a stopped run loses only its last soups. A checkpoint that cannot be saved is kept for the next; what is still unsaved at the end goes to the side file. A soup that panics is reported and not counted. Unsettled soups are written as they occur. The totals do not depend on the thread count.

Summary printed to stdout: base seed, then this run's soups run / settled / unsettled and its table sorted by occurrences descending: name (catalogue name or `unknown <label>`), category, period, occurrences, per-cell figure (`{:.3e}`). Then, if statistics are kept, a blank line, `total of all runs with these parameters:` and the same counts and table for the stats file after this run's save (the totals of every run with the same soup kind).

- [ ] **Step 1:** Tests.

```rust
// stats.rs
#[test] fn add_settled_and_unsettled()   // one settled result with 100 starting cells and {block:2}, one StepLimit result: run 2, settled 1, unsettled 1, starting 100, block occurrences 2
#[test] fn per_cell_zero_denominator()   // new file: per_cell(5) == 0.0
#[test] fn save_load_roundtrip()
#[test] fn accumulates_across_runs()     // save, load_or_new, add again, save → counts summed
#[test] fn refuses_other_limits()        // file with step_limit 40000 → Err(LimitMismatch), file bytes unchanged
#[test] fn refuses_corrupt_file()        // "{" → Err(Corrupt), bytes unchanged
#[test] fn no_tmp_file_left_after_save()
#[test] fn unsettled_roundtrip()         // write_unsettled then read_soup: same cells at the same positions, same SoupSpec
#[test] fn read_plain_rle()              // glider RLE without metadata → spec None, 5 cells, bbox centred on the origin
// tests/cli.rs  (run the built binary via env!("CARGO_BIN_EXE_life-headless") in a tempdir)
#[test] fn runs_and_writes_stats()       // --template rect --m 16 --n 16 --p 0.5 --soups 200 --seed 1: exit 0; stats/rect-16x16-p0.5-none.json has soups_run 200 and each pattern block has a name; stdout contains "block"
#[test] fn thread_count_does_not_change_totals() // --threads 1 vs --threads 4, same seed, separate dirs → identical JSON
#[test] fn second_run_accumulates()      // run twice in one dir → soups_run 400
#[test] fn empty_soups_print_zero()      // --p 0 --soups 10: exit 0, settled 10, no "NaN" or "inf" in stdout
#[test] fn rejects_bad_arguments()       // --p 1.5; --m 0; --symmetry diagonal with --m 10 --n 12; --template circle --m 5; missing --p: exit 2, stderr names the parameter, no file created
#[test] fn unsettled_soup_is_saved()     // a soup kind and seed found once by search that hits the step limit; if none is found within 20,000 soups of Rect{32,32,0.5}, test write_unsettled through a `--step-limit-for-test` hidden flag instead — do not weaken STEP_LIMIT
```

For the last test: add the hidden flag `--step-limit-for-test <u64>` (clap `hide = true`), passed down as a parameter of `run_fast_with_limit(cells, cache, limit)`; `run_fast` calls it with `STEP_LIMIT`. A run with this flag writes soup files but skips the statistics file.

- [ ] **Step 2:** Run, fail, implement, pass. Commit `add headless CLI, statistics and unsettled soup files`.

### Task 12: Performance checks

**Files:** Create `crates/life-core/tests/perf.rs` (all `#[ignore]`, run with `cargo test -p life-core --release --test perf -- --ignored --nocapture`).

- [ ] **Step 1:** Write three timed checks that print their timings and assert the budgets:

```rust
#[test] #[ignore] fn tiny_soups_throughput()  // 20,000 soups Rect{16,16,0.5} through run_fast with one shared ShapeCache on one thread: ≥ 2,000 soups/s
#[test] #[ignore] fn huge_soup_fast()         // Rect{2000,2000,0.5} seed 1 through run_fast: first 2,000 generations in ≤ 60 s
#[test] #[ignore] fn huge_soup_live_overhead()// same soup, Simulation with live classifier, first 500 generations: ≤ 5× the bare Universe time for those generations
```

- [ ] **Step 2:** Run in release. If a budget is missed, profile and fix the hot spot (per-soup allocation, cache hashing, grouping cadence constants of decision 5, tile recomputation) — the budgets are the acceptance bar, the constants are free to tune. Re-run `census_equality` after any tuning.
- [ ] **Step 3:** Record the measured numbers in a comment at the top of `perf.rs`. Commit `add performance checks for both soup scales`.

---

# Milestone 3 — GUI

GUI logic is split so that everything except egui layout is unit-tested; each task ends with a short manual check in the running app (`cargo run -p life-gui --release`).

### Task 13: View transform and rendering

**Files:** Create `crates/life-gui/{Cargo.toml,src/main.rs,src/view.rs,src/render.rs}`; `cargo add eframe rfd -p life-gui`; depend on `life-core`.

**Interfaces — Produces:**

```rust
// view.rs
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View { pub centre: (f64, f64), pub px_per_cell: f64 }   // centre in cell coordinates
impl View {
    pub fn fit(bounds: Option<Rect>, size_px: (f32, f32)) -> View; // whole pattern with a 10 % margin; 20 px/cell at (0,0) when empty
    pub fn cell_at(&self, size_px: (f32, f32), pos_px: (f32, f32)) -> Cell;
    pub fn cell_origin_px(&self, size_px: (f32, f32), c: Cell) -> (f32, f32);
    pub fn pan_px(&mut self, delta_px: (f32, f32));
    pub fn zoom_at(&mut self, notches: f32, anchor_px: (f32, f32), size_px: (f32, f32), bounds: Option<Rect>); // ×1.25 per notch, the cell under the anchor stays put
    pub fn limits(size_px: (f32, f32), bounds: Option<Rect>) -> (f64, f64); // (min, max) px_per_cell: max = min(w,h)/10; min = 1/max(bounds width, height, 1)
    pub fn grid_visible(&self) -> bool;                             // px_per_cell >= 6
}
// render.rs
pub const BLACK: [u8; 4]; pub const GREY: [u8; 4]; pub const GREEN: [u8; 4]; pub const BLUE: [u8; 4]; pub const RED: [u8; 4]; pub const WHITE: [u8; 4];
pub fn colour(cat: Option<Category>) -> [u8; 4];                    // None = unclassified (Editing) → WHITE
/// Fill `rgba` (w·h·4 bytes). A pixel covering several cells takes the colour of the highest-priority
/// live cell in it: Other > Ship > Oscillator > Still.
pub fn render(u: &Universe, category: &dyn Fn(Cell) -> Option<Category>, view: &View, w: usize, h: usize, rgba: &mut [u8]);
```

`render` iterates live cells of the tiles intersecting the view, not pixels.

- [ ] **Step 1:** Tests.

```rust
// view.rs
#[test] fn cell_at_centre()             // centre (0.5,0.5), 10 px/cell, 100×100 canvas, pos (50,50) → (0,0)
#[test] fn cell_at_negative_side()      // pos (44,50) → (-1,0)
#[test] fn zoom_keeps_anchor_cell()     // cell_at(anchor) equal before and after zoom_at(±3, anchor)
#[test] fn zoom_in_limit_ten_cells()    // 800×600 canvas: after 100 notches in, px_per_cell == 60
#[test] fn zoom_out_limit_whole_sim_one_pixel() // bounds 2000×1000: after 100 notches out, px_per_cell == 1/2000
#[test] fn pan_moves_by_cells()         // pan_px((20,0)) at 10 px/cell → centre.0 decreases by 2
#[test] fn fit_contains_bounds()
#[test] fn grid_threshold()             // 5.9 → false; 6.0 → true
// render.rs
#[test] fn one_cell_one_block_of_pixels()  // cell (0,0) Still, 4 px/cell: exactly 16 GREY pixels, rest BLACK
#[test] fn zoomed_out_priority()           // Still and Other cells inside one pixel → RED
#[test] fn cells_outside_view_ignored()    // no panic, all BLACK
#[test] fn unclassified_is_white()
```

- [ ] **Step 2:** Run, fail, implement, pass (`main.rs` is a stub that opens an empty eframe window). Commit `add GUI crate with view transform and renderer`.

### Task 14: Simulation worker

**Files:** Create `crates/life-gui/src/worker.rs`.

**Interfaces — Consumes:** `Simulation`, `Catalogue`, `View`, `render`. **Produces:**

```rust
#[derive(Clone, Copy, PartialEq, Debug)] pub enum Speed { PerSecond(u32), Instant }
pub const SPEEDS: [Speed; 9]; // 1, 2, 5, 10, 30, 60, 120, 500 per second, Instant
pub struct ViewRequest { pub view: View, pub size: (usize, usize), pub cursor: Option<Cell> }
pub enum Cmd { Run, Pause, SetSpeed(Speed), Request(ViewRequest), Stop }
#[derive(Clone, PartialEq, Debug)]
pub struct RankRow { pub key: PatternKey, pub name: String, pub known: bool, pub category: Category, pub count: u64 }
pub struct Frame {
    pub rgba: Vec<u8>, pub size: (usize, usize),
    pub generation: u64, pub counts: Counts, pub bounds: Option<Rect>,
    pub evicted: Vec<(String, u64)>,          // per ship type, display name
    pub ranked: Vec<RankRow>,                 // census incl. evicted, count descending then name
    pub hover: Vec<String>,                   // display names of objects whose boundary contains the cursor cell
    pub history_from: u64, pub history: Vec<[u64; 5]>, // rows [total, still, osc, ship, other] for generations not yet sent
    pub outcome: Option<Outcome>,
}
pub struct Worker { /* JoinHandle, Sender<Cmd>, Receiver<Frame> */ }
impl Worker {
    pub fn spawn(sim: Simulation, catalogue: Arc<RwLock<Catalogue>>, repaint: Box<dyn Fn() + Send>) -> Worker; // starts paused
    pub fn send(&self, cmd: Cmd);
    pub fn latest_frame(&self) -> Option<Frame>;   // newest queued frame; history rows of skipped frames are concatenated, never lost
    pub fn stop(self) -> Simulation;               // sends Stop, joins, returns the simulation
}
pub fn rank(census: &Census, classifier: &Classifier, cat: &Catalogue) -> Vec<RankRow>;
```

Loop: drain commands; while running, step according to speed (`PerSecond(n)`: steps owed by elapsed wall time, at most 50 ms of stepping per loop turn; `Instant`: step for up to 15 ms per turn); answer only the most recent `Request` with one `Frame` and call `repaint`. On an outcome the worker pauses itself, keeps answering requests, and ignores `Run`. One history row is recorded per generation, including generation 0.

- [ ] **Step 1:** Tests (no egui; `repaint` is a no-op closure; helper `frame(&worker)` sends a `Request` and waits up to 5 s).

```rust
#[test] fn starts_paused()                 // frame.generation == 0 after 100 ms
#[test] fn run_then_pause_stops_generation()// Run, wait, Pause, two frames 100 ms apart have equal generation > 0
#[test] fn instant_reaches_outcome()       // R-pentomino, Instant, Run: within 10 s a frame has outcome Some(Settled)
#[test] fn run_ignored_after_finish()      // after the outcome, Run → generation unchanged
#[test] fn history_is_gapless()            // concatenating history from all frames gives rows 0..=final generation exactly once; each row[0] == sum of row[1..5]
#[test] fn hover_names_block()             // block at (0,0), cursor Some((0,0)) → hover == ["block"]; cursor (50,50) → empty
#[test] fn ranked_orders_by_count()        // 3 blocks + 1 blinker settled → ranked[0].name=="block", count 3
#[test] fn unknown_row_uses_label()        // an oscillator absent from the catalogue → known false, name starts with "unknown osc-"
#[test] fn evicted_listed_per_type()       // glider + block after settling → evicted == [("glider", 1)]
#[test] fn stop_returns_simulation()       // stop().universe.generation() == last frame's generation
#[test] fn speed_one_per_second()          // PerSecond(1), Run, after 2.5 s generation is 2 or 3
```

- [ ] **Step 2:** Run, fail, implement, pass. Commit `add simulation worker thread`.

### Task 15: App shell — states, toolbar, canvas, dialogs for New and Load

**Files:** Create `crates/life-gui/src/{app.rs,canvas.rs,dialogs.rs}`; modify `main.rs`.

**Interfaces — Produces:**

```rust
// app.rs
#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum State { Editing, Running, Paused, Finished }
#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Action { NewSimulation, Load, Start, Pause, Resume, Draw, Select, EditCells, PanRightDrag, NamePattern, Animate }
pub fn allowed(state: State, action: Action) -> bool;
pub struct App { /* state, universe (Editing) or Worker, catalogue, view, last Frame, tool, speed, grid flag, dialogs */ }
impl App { pub fn new(cc: &eframe::CreationContext, catalogue: Result<Catalogue, CatalogueError>) -> App; }
impl eframe::App for App { /* top panel toolbar, left panel (Task 17), central canvas */ }
// dialogs.rs
pub struct NewSimForm { pub template_kind: usize, pub m: String, pub n: String, pub r: String, pub p: String, pub count: String, pub symmetry: Symmetry, pub seed: String }
impl NewSimForm { pub fn with_random_seed() -> Self;              // seed shown as decimal u64
                  pub fn parse(&self) -> Result<SoupSpec, String>; } // field parse errors and soup::validate messages
// canvas.rs
pub struct CanvasOutput { pub cursor_cell: Option<Cell>, pub size: (usize, usize) }
pub fn show(ui: &mut egui::Ui, view: &mut View, texture: &mut Option<egui::TextureHandle>, frame_rgba: Option<(&[u8], (usize, usize))>,
            bounds: Option<Rect>, grid: bool, pan_with_right: bool, hover: &[String]) -> (egui::Response, CanvasOutput);
```

`allowed`: `NewSimulation`, `Load` in every state; `Start`, `Draw`, `Select`, `EditCells` only in Editing; `Pause` only in Running; `Resume` only in Paused; `PanRightDrag` in Running, Paused, Finished; `NamePattern`, `Animate` only in Finished.

Behaviour:
- Launch: `ViewportBuilder::default().with_fullscreen(true)`; F11 toggles. State Editing with an empty universe and the New simulation dialog open. A catalogue load error is shown in a modal with the file path; the app then runs with `Catalogue::empty()` (no names) and naming disabled, and never writes the file.
- **New simulation** → dialog (`NewSimForm`); OK generates the soup into a fresh Editing universe and fits the view; an invalid form shows the message in the dialog and keeps it open. Any running worker is stopped and dropped first.
- **Load** → `rfd::FileDialog` filtered to `*.rle`; `stats::read_soup`; success → Editing with those cells; failure → error modal, current simulation untouched.
- **Start** → `Simulation::new(cells, ShapeCache::default(), EVICT_DELAY)` moved into `Worker::spawn`, `Cmd::Run`, state Running. **Pause / Resume** toggle. When a frame carries an outcome → `worker.stop()`, keep the returned `Simulation`, state Finished; the toolbar shows "Finished" or "Finished — step limit reached".
- **Speed** selector over `SPEEDS` (default 30/s); **Grid** checkbox.
- Canvas: in Editing, render the universe on the UI thread with `colour(None)`; otherwise send one `ViewRequest` per UI frame and draw the latest `Frame` texture (nearest filtering). Wheel zooms at the cursor with `View::zoom_at`. Middle-drag pans always; right-drag pans when `allowed(state, PanRightDrag)`. Grid lines when enabled and `grid_visible()`. Hover names in a tooltip at the cursor; in Finished state the names come from the kept `Simulation` (`objects_at`).

- [ ] **Step 1:** Tests.

```rust
// app.rs
#[test] fn allowed_table()        // assert the full State × Action table above, 44 cases
// dialogs.rs
#[test] fn form_parses_rect()     // m "16", n "16", p "0.5", none, seed "42" → the expected SoupSpec
#[test] fn form_rejects()         // p "abc"; p "1.5"; m "0"; m "1000000000"; diagonal with m 10, n 12; seed "-1" → Err naming the field
#[test] fn random_seed_differs()  // two with_random_seed() forms differ
```

- [ ] **Step 2:** Run, fail, implement, pass.
- [ ] **Step 3:** Manual check: app opens fullscreen with the dialog; a 100×100 p=0.5 soup appears white; Start colours it and it runs to Finished; Pause/Resume work; wheel zoom reaches both limits; middle-drag and (after Start) right-drag pan; hovering a block while running shows "block"; Load of a file from Task 11's `unsettled/` opens it, Load of a text file shows an error and changes nothing; an invalid dialog value shows its message.
- [ ] **Step 4:** Commit `add GUI shell with states, toolbar and canvas`.

### Task 16: Editing tools

**Files:** Create `crates/life-gui/src/edit.rs`; modify `app.rs`, `canvas.rs`.

**Interfaces — Produces:**

```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Tool { Draw, Select }
#[derive(Default)] pub struct Editor { pub tool_selection: Option<Rect>, /* drag state, clipboard cells */ }
impl Editor {
    pub fn drag_draw(&mut self, u: &mut Universe, from: Cell, to: Cell, alive: bool); // every cell on the Bresenham line from→to
    pub fn begin_select(&mut self, at: Cell); pub fn drag_select(&mut self, to: Cell); // inclusive rectangle, any drag direction
    pub fn copy(&mut self, u: &Universe) -> Option<String>;   // selection cells → RLE text (also kept internally); None without a selection
    pub fn paste(&mut self, u: &mut Universe, text: &str, at: Cell) -> Result<usize, RleError>; // top-left of the pasted pattern at `at`; returns cells set; existing cells are kept (OR)
}
pub const EDIT_LIMIT: i32 = 1_000_000;  // cells outside ±EDIT_LIMIT are ignored by drag_draw and paste
```

Wiring: Draw tool — left-drag `drag_draw(.., true)`, right-drag `drag_draw(.., false)`. Select tool — left- or right-drag selects; the rectangle is outlined. Ctrl+C puts `copy()` text on the system clipboard (`ctx.copy_text`); Ctrl+V takes clipboard text (egui `Event::Paste`) and pastes at the cursor cell. Tool switch is enabled only when `allowed(state, Draw)`; none of this runs outside Editing. Edits are never mirrored by the symmetry setting.

- [ ] **Step 1:** Tests.

```rust
#[test] fn fast_drag_leaves_no_gaps()    // drag_draw (0,0)→(10,3): 11 cells, 8-connected
#[test] fn erase_removes_only_dragged()
#[test] fn select_any_direction()        // begin (5,5), drag to (2,1) → Rect{2,1,5,5}
#[test] fn copy_paste_roundtrip()        // glider at (3,3) selected, copy, paste at (20,20) → glider cells at (20,20)+offsets, original kept
#[test] fn copy_without_selection_is_none()
#[test] fn paste_foreign_rle()           // "bo$2bo$3o!" from another tool → 5 cells
#[test] fn paste_garbage_is_error_and_changes_nothing()
#[test] fn edits_clamped()               // drag_draw to (2_000_000, 0) sets nothing beyond EDIT_LIMIT, no panic
```

- [ ] **Step 2:** Run, fail, implement, pass.
- [ ] **Step 3:** Manual check: draw and erase by dragging; select, Ctrl+C, Ctrl+V at another place; paste a glider copied from LifeWiki; after Start, dragging no longer edits and right-drag pans.
- [ ] **Step 4:** Commit `add draw and select tools`.

### Task 17: Statistics panel

**Files:** Create `crates/life-gui/src/{graph.rs,stats_panel.rs}`; modify `app.rs`.

**Interfaces — Consumes:** `Frame`, `RankRow`. **Produces:**

```rust
// graph.rs
pub const FIT_TICKS: usize = 600;
pub struct GraphLayout { pub content_width: f32, pub px_per_tick: f32, pub scrollable: bool }
pub fn layout(ticks: usize, panel_width: f32) -> GraphLayout;
// ticks ≤ 600: content_width = panel_width, px_per_tick = panel_width / max(ticks − 1, 1), not scrollable
// ticks > 600: px_per_tick = panel_width / 600, content_width = ticks as f32 · px_per_tick, scrollable
pub fn polyline(series: &[u64], y_max: u64, l: &GraphLayout, height: f32, first: usize, last: usize) -> Vec<(f32, f32)>; // only ticks first..=last (the visible range)
#[derive(Default)] pub struct History { pub rows: Vec<[u64; 5]> }
impl History { pub fn extend(&mut self, from: u64, rows: &[[u64; 5]]); // ignores rows already present
               pub fn y_max(&self) -> u64; }
// stats_panel.rs
pub enum PanelEvent { None, PickPattern(PatternKey) }
pub fn show(ui: &mut egui::Ui, frame: Option<&Frame>, history: &History, finished: Option<Outcome>) -> PanelEvent;
```

Panel contents, top to bottom: "Generation N"; the graph (black background, 160 px high, lines total white, still grey, oscillator green, ship blue, other red) inside a horizontal `ScrollArea` with `stick_to_right(true)` when scrollable, drawing only the visible tick range; a table of current cell counts per category and total; "Evicted ships: N" followed by one line per type; "Ended on the step limit" when that is the outcome; a scrolling ranked list, one row per pattern: count, colour swatch, name — unknown rows are italic and read `unknown <label>`. Clicking a row returns `PickPattern`.

- [ ] **Step 1:** Tests.

```rust
#[test] fn fits_up_to_600()        // layout(600, 300.0): not scrollable, last tick at x == 300
#[test] fn fits_when_short()       // layout(10, 300.0): px_per_tick == 300/9
#[test] fn scrolls_beyond_600()    // layout(1200, 300.0): px_per_tick == 0.5, content_width == 600, scrollable
#[test] fn density_constant_beyond_600() // layout(601,·).px_per_tick == layout(50_000,·).px_per_tick
#[test] fn single_tick_no_division_by_zero() // layout(1, 300.0) and layout(0, 300.0) finite
#[test] fn polyline_scales_y()     // value == y_max → y == 0; value 0 → y == height
#[test] fn polyline_only_visible() // first 100, last 199 → 100 points
#[test] fn history_extend_is_idempotent() // extending twice with the same (from, rows) leaves len unchanged
```

- [ ] **Step 2:** Run, fail, implement, pass.
- [ ] **Step 3:** Manual check on a 200×200 soup: lines appear in the right colours; past 600 ticks a scrollbar appears and follows the newest tick until dragged back; when a glider is evicted the ship line does not drop and the evicted list shows it; counts add up to the total; list is ranked.
- [ ] **Step 4:** Commit `add statistics panel and history graph`.

### Task 18: After finish — naming and cycle animation

**Files:** Modify `crates/life-gui/src/{dialogs.rs,app.rs,canvas.rs}`.

**Interfaces — Consumes:** `Catalogue::add`, `Classifier::{objects_at, pattern}`, `Periodic`. **Produces:**

```rust
// dialogs.rs
pub struct PatternDialog { pub pattern: Arc<Periodic>, pub name_input: String, pub error: Option<String>, pub started: std::time::Instant }
impl PatternDialog {
    pub fn can_name(&self, cat: &Catalogue) -> bool;             // pattern not in the catalogue
    pub fn can_animate(&self) -> bool;                           // category is Oscillator or Ship
    pub fn frame_index(&self, now: std::time::Instant) -> usize; // 8 phases per second, modulo period
    pub fn submit(&mut self, cat: &mut Catalogue) -> bool;       // true on success; on error sets `error` to a sentence and returns false
}
```

Behaviour, only when `allowed(state, NamePattern)`:
- A click on a canvas cell inside exactly one object's boundary, or on a ranked-list row, opens the pattern window for that pattern; a click inside several boundaries opens a small chooser listing their names first.
- The window shows the display name, category, period, displacement, and a preview. For oscillators and ships the preview loops through `phases` at 8 phases per second, drawn in a fixed frame (the union bounding box of all phases, so a ship visibly walks and then jumps back). Still lifes show one static frame.
- For unknown patterns the window has a name field and a Save button; Save calls `submit`; on success the ranked list, hover names and window title show the new name at once (the catalogue is shared through `Arc<RwLock<_>>`). Messages: empty name → "Enter a name."; duplicate → "'<name>' is already used by another pattern."; write failure → the I/O error text.
- Naming is disabled, with a tooltip saying why, when the app is running without the catalogue after a load error.

- [ ] **Step 1:** Tests.

```rust
#[test] fn can_name_only_unknown()      // block → false; an oscillator absent from the builtin catalogue → true
#[test] fn can_animate_by_category()    // block false; blinker true; glider true
#[test] fn frame_index_loops()          // blinker: t=0 → 0, t=125 ms → 1, t=250 ms → 0
#[test] fn submit_names_pattern()       // tempdir catalogue: submit "my osc" → true; reloaded catalogue resolves the key to "my osc"
#[test] fn submit_rejects_empty_and_duplicate() // "" → false, error "Enter a name."; "block" → false, error mentions 'block'; file unchanged in both cases
#[test] fn name_reaches_statistics()    // after submit, a StatsFile holding that key prints the new name through display_name
```

- [ ] **Step 2:** Run, fail, implement, pass.
- [ ] **Step 3:** Manual check: finish a soup; click a blinker → looping animation; click a glider → walking animation; find or draw an unknown (for example a p2 not in the catalogue), name it, see the list update; restart the app and confirm the name persists; confirm none of this is reachable while paused.
- [ ] **Step 4:** Final gate: `cargo test --workspace`, `cargo test -p life-core --release -- --ignored`, clippy clean. Commit `add pattern naming and cycle animation`.

---

## Spec coverage

| Spec | Task |
|---|---|
| §4 engine A | 1 |
| §5 soups, symmetry, seed | 3 |
| §6 categories, period limit | 4 |
| §6 independence rule, every-phase rule | 5, 6 |
| §6 classifier steps 1–4, live colouring | 6 |
| §6 identity, boundaries | 4 |
| §6 catalogue, unknown labels | 9 |
| §7 safety, same-velocity ships, eviction | 7 |
| §8 stop rule, lcm rule, empty, step limit, no re-run | 8 |
| §9 states, toolbar, canvas, pan, zoom, hover, grid | 13, 15 |
| §9 editing tools | 16 |
| §9 statistics panel | 14, 17 |
| §9 after finish | 18 |
| §10 running, eviction in headless, unsettled | 10 |
| §10 statistics file, soup files, CLI | 11 |
| §3 scale, both extremes | 12 |
| §11 minimum tests | 1, 3, 9, 5, 8, 7, 10 |
| §2 non-goal "no headless statistics in GUI" | nothing built |
