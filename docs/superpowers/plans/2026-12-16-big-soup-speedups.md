# Big Soup Speed-ups Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make 500x500 soups faster in headless mode and in the GUI without changing any census.

**Architecture:** Headless stops attaching the classifier on a schedule; it watches only the population, diagnoses a period, watches the same stretch again, and only then runs one check. In the live path the engine reports which cells changed in a step, so the classifier re-verifies a still life only when a changed cell is inside its reach. The GUI paints objects by category instead of looking every cell up.

**Tech Stack:** Rust workspace (`life-core`, `life-headless`, `life-gui`), no new dependencies.

**Spec:** `docs/superpowers/specs/2026-12-14-game-of-life-observer-design.md` (section 10 is edited by Task 1).

## Global Constraints

- Rule B3/S23 only, unbounded plane. `Cell = (i32, i32)` is `(x, y)`; y grows downward.
- `STEP_LIMIT` = 50,000 and `PERIOD_LIMIT` = 60, the same in GUI and headless.
- GUI and headless must reach the same final census for the same starting cells.
- Nothing Windows-specific. No new dependencies.
- Existing public signatures stay as they are; this plan only adds to them.
- TDD: write the test, see it fail, implement, see it pass. Test output stays free of warnings.
- Read, search and edit code only with Serena tools. Markdown is read with Read and edited with Edit.
- While working on a task, run only its focused tests. `cargo test --workspace` runs in Task 6.
- Dev and test builds keep `opt-level = 2`.

## Measurements this plan rests on

One 500x500 soup, p = 0.5, release, one thread. Taken with a throwaway harness on an instrumented copy of `life-core`; nothing of it is in the repo.

| What | Measured |
|---|---|
| Headless now | about 1.9 s a soup; 65% of it in checks that are abandoned |
| Headless with the Task 1 trigger (prototype, 12 soups) | about 0.85 s a soup; one check per soup, each one the final one |
| Agreement of live, old headless and prototype | same outcome and object count on 3,000 soups of 16x16 and 200 of 100x100 |
| Live path now | 8.2 s, of which `verify` 45%, `match_known` 22%, `find_unknown` 13% |
| Still lifes verified per tick, now | 820 to 1,020 (every awake one) |
| Still lifes with a changed cell inside their reach | 56 to 79 per tick (exact cells); 380 to 450 with 8x8 blocks |
| `verify` time per 500 ticks, early | 432 ms: still checks 104, oscillator checks 67, oscillator table updates 85, zone requests about 60 to 120 |
| `render` per frame at 1100x800 | 1.8 to 2.5 ms, half of it the per-cell category lookup |

Expected result: headless a little over twice as fast on big soups, except the rare settled soup with a population period above 840, which becomes much slower (Task 1). The live path about 15 to 20% faster (Tasks 3 and 4 remove the still-life checks and the zone requests, not the oscillator half of `verify`). GUI frames about 1 ms cheaper each.

## Not in this plan

- **Idea 4 (do not retry failed match attempts).** Measured: of 1,200 to 3,000 seed cells tried per tick, none had an unchanged neighbourhood, so nothing would be skipped. Loose cells are chaos and change every tick. It is dropped.
- **Oscillators in `verify`.** About half of `verify` is oscillators taking their cells out of the tables and putting them back every tick. That needs its own design.
- **Engine kernel.** Not chosen.

## Review Focus

- A settled soup whose population period is above 840, or a soup that never settles: the run reaches the step limit and is run again live, so the result is still the live one. Test in Task 1 (`gun_is_step_limit`, kept).
- A soup that dies out: it ends at once, not 120 ticks later. Test in Task 1.
- A population that tallies while the soup is not settled (a glider on its way to a block): the check must not end the run, and the census must be the live one. Test in Task 1.
- A still life with a changing cell two cells away in the neighbouring tile, across an edge or a corner, also at negative coordinates: it must be checked on that tick. Tests in Task 3.
- A still life the observer found, which no mask has yet been tried on: it is checked exactly when it is today. Rule and soup test in Task 3.
- A picture where several cells share a pixel (`px_per_cell` below 1), and one with sleeping oscillators: colours must be exactly those of the current `render`. Test in Task 5.

---

### Task 1: Headless checks start only when the population tallies

**Files:**
- Modify: `crates/life-core/src/fast.rs`
- Modify: `docs/superpowers/specs/2026-12-14-game-of-life-observer-design.md` (section 10, "Running")
- Test: `crates/life-core/src/fast.rs` (its `tests` module)

**Interfaces:**
- Consumes: `check(u: &mut Universe, carry: &mut Carry, limit: u64) -> Option<(Outcome, Census)>`, unchanged.
- Produces: `run_fast`, `run_fast_with_limit`, `run_fast_checks_only` keep their signatures.

**The rule.** No check at generation 0 and no fallback check. While the bare universe is stepped, the population (plus `carry.evicted_cells`) of every generation is kept. For a period `p`, let `window(p) = p * ceil(60 / p)`: whole periods covering at least 60 ticks. The population *tallies* at `p` when each of the last `2 * window(p)` populations equals the one `p` ticks before it. The first window is the diagnosis, the second is the watch. A check starts when:

- the population is 0, on any generation; or
- on a generation that is a multiple of 16, the population tallies at some `p` in `1..=840`.

Details:

- "The population is 0" means `u.population() == 0`, not the history value with the evicted cells added.
- Both tests run on the current generation before the next step, so they see generation 0: an empty soup is checked, and settles, at generation 0.
- After a check that does not end the run, the history is emptied and then starts with the generation the check ended on, so a new diagnosis starts from nothing.

**Cost to know about.** A settled soup whose population period is above 840 used to be caught by the fallback about 2,300 ticks in. Now it runs 50,000 bare steps and then a live rerun. The result is the same; only that soup is slow.

The abandon rules inside `check` (`CHECK_TICKS`, `CHECK_LIMIT`) and the live rerun (`LIMIT_MARGIN`) stay.

Constants: `MAX_PERIOD: usize = 840` (a multiple of every period up to 8 and of 14, 15, 30 and 60), `SPAN: usize = 60`, `TEST_EVERY: u64 = 16`, history capacity `3 * MAX_PERIOD`. Remove `LAG`, `REPEAT_SPAN`, `HISTORY`, `SIGNAL_EVERY`, `FAILED_BLOCK`, `FALLBACK` and `repeats`.

- [ ] **Step 1: Write the failing tests**

Unit tests of the signal, with `history` oldest first:

```rust
#[test]
fn window_is_whole_periods_of_at_least_sixty_ticks() {
    assert_eq!([window(1), window(7), window(14), window(60), window(61), window(840)],
               [60, 63, 70, 60, 61, 840]);
}

#[test]
fn a_constant_population_tallies_after_two_windows() {
    let mut h: VecDeque<u64> = std::iter::repeat_n(5, 120).collect();
    assert_eq!(tallies(&h), None);          // 119 comparisons
    h.push_back(5);
    assert_eq!(tallies(&h), Some(1));
}

#[test]
fn a_period_of_fourteen_is_diagnosed() {
    let pop = |t: u64| 20 + (t % 14) * (t % 14);
    let h: VecDeque<u64> = (0..14 + 140).map(pop).collect();
    assert_eq!(tallies(&h), Some(14));
    let short: VecDeque<u64> = (0..14 + 139).map(pop).collect();
    assert_eq!(tallies(&short), None);
}

#[test]
fn one_odd_value_in_the_watch_voids_the_diagnosis() {
    let mut h: VecDeque<u64> = std::iter::repeat_n(5, 121).collect();
    h[100] = 6;
    assert_eq!(tallies(&h), None);
}
```

Behaviour tests, using the module's helpers `at`, `live`, `fast`, `tumbler`:

```rust
#[test]
fn a_soup_that_dies_ends_at_once() {
    let cells = [(0, 0), (1, 0)];
    assert_same(&fast(&cells), &live(&cells));   // both settle at generation 1
}

#[test]
fn a_glider_on_its_way_does_not_end_the_run() {
    // The population is constant for 1,600 ticks before the glider hits.
    let d = 400;
    let mut cells = at(GLIDER, 0, 0);
    cells.extend(at(BLOCK, 2 + d + 3, 2 + d));
    let (a, b) = (live(&cells), fast(&cells));
    assert_eq!((b.outcome, &b.census), (a.outcome, &a.census));
    assert!(b.generation >= a.generation);
}
```

Change the existing tests:

- `empty_and_block`: keep `assert_same` for the empty soup. For the block assert the same outcome, census and initial population, and `fast.generation == 129` (121 populations are there at generation 120, the next multiple of 16 is 128, and the block is confirmed one tick into the check).
- `fallback_catches_odd_period`: rename to `a_period_of_fourteen_needs_no_fallback`. Keep the tumbler beside the R-pentomino; assert the census equals the live one and `b.generation <= a.generation + 400`. Drop the first half (the tumbler alone at generation 0).
- `a_check_finds_a_slow_unknown`: the bound becomes `r.generation <= 600`.

Two more tests, for the details listed above:

```rust
#[test]
fn a_check_is_due_on_an_empty_plane_or_a_tally_on_a_multiple_of_sixteen() {
    let steady: VecDeque<u64> = std::iter::repeat_n(15, 121).collect();   // 5 live + 10 evicted
    let young: VecDeque<u64> = std::iter::repeat_n(15, 50).collect();
    assert!(due(0, 7, &young));        // nothing alive, whatever the history says
    assert!(!due(5, 16, &young));
    assert!(due(5, 128, &steady));
    assert!(!due(5, 129, &steady));
}
```

`an_abandoned_check_empties_the_history`: for the glider-and-block soup above, take the checks as `(start, end)` generations from `run_recording_checks`. There are at least two, and each starts at least 120 generations after the one before it ended. If the collision happens to leave nothing alive, move the block one cell along x so that debris remains; the test needs a second check that a tally started.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p life-core --lib fast::`
Expected: does not compile (`window`, `tallies` missing).

- [ ] **Step 3: Implement**

In `fast.rs`:

- `fn window(p: usize) -> usize`
- `fn tallies(history: &VecDeque<u64>) -> Option<usize>`: the smallest `p` in `1..=MAX_PERIOD` at which the population tallies; compare from the newest entry backwards so a mismatch ends the period early.
- `fn due(population: u64, generation: u64, history: &VecDeque<u64>) -> bool`: whether a check starts now. `population` is `u.population()`, without the evicted cells; `history` has them added.
- `fn run_recording_checks(cells: &[Cell], index: PatternIndex, limit: u64) -> (RunResult, PatternIndex, Vec<(u64, u64)>)`, private: the loop, returning also the generation each check started and ended on. `run_fast_checks_only` calls it and drops the list.
- Rewrite the loop to the rule above. The step-limit test comes before the population tests, as now.
- Rewrite the module comment to describe the rule. Its first line cites "plan decision 9", which describes the old trigger: cite this plan's Task 1 instead.

- [ ] **Step 4: Run the tests**

Run: `cargo test -p life-core --lib fast::`, `cargo test -p life-core --test census_equality`, `cargo test -p life-headless`
Expected: PASS.

- [ ] **Step 5: Update the spec**

In section 10, "Running", replace the second bullet with:

> Live classification is off. The engine watches only the total cell count. When the count repeats with some period of at most 840 ticks, it is watched for as long again; if it still repeats, the full classifier runs once. If the stop rule (section 8) holds, the soup is finished and counted; otherwise the count is watched afresh. A check lasts long enough to observe and record an unknown pattern of period 60. A soup with no live cells is checked at once. A settled soup whose count never repeats within 840 ticks reaches the step limit and is then run live, so its result is still the GUI's **(call)**.

In section 11, change "The cheap "settled" signal in headless and the fallback interval." to "The cheap "settled" signal in headless."

- [ ] **Step 6: Commit**

```bash
git add crates/life-core/src/fast.rs docs/superpowers/specs/2026-12-14-game-of-life-observer-design.md
git commit -m "fast: start a check only when the population has tallied twice"
```

---

### Task 2: The engine reports the cells a step changed

**Files:**
- Modify: `crates/life-core/src/engine.rs`
- Test: `crates/life-core/src/engine.rs` (its `tests` module)

**Interfaces:**
- Produces: `pub fn changed_rows(&self) -> &[[u64; 64]]` on `Universe`. Entry `i` belongs to `changed_tiles()[i]`; bit `x` of row `y` is set when that cell differs from before the last `step()`. Like `changed_tiles`, it says nothing about `set`, `remove` or `from_cells`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn changed_rows_mark_exactly_the_cells_that_flipped() {
    let mut u = Universe::from_cells([(1, 0), (1, 1), (1, 2)]);   // blinker
    u.step();
    assert_eq!(u.changed_tiles(), [(0, 0)]);
    let rows = &u.changed_rows()[0];
    assert_eq!(rows[0], 0b010);
    assert_eq!(rows[1], 0b101);
    assert_eq!(rows[2], 0b010);
    assert!(rows[3..].iter().all(|&r| r == 0));
}

#[test]
fn changed_rows_are_empty_for_a_block_and_parallel_to_changed_tiles() {
    let mut u = Universe::from_cells(block(0, 0));
    u.step();
    assert!(u.changed_rows().is_empty());
    let mut g = Universe::from_cells(glider(0, 0));
    for _ in 0..300 {
        g.step();
        assert_eq!(g.changed_rows().len(), g.changed_tiles().len());
    }
}
```

```rust
#[test]
fn changed_rows_are_the_difference_of_each_changed_tile() {
    // An R-pentomino on a tile corner, so several tiles change and some empty.
    let mut u = Universe::from_cells([(64, 63), (65, 63), (63, 64), (64, 64), (64, 65)]);
    for _ in 0..200 {
        let before = u.clone();
        u.step();
        for (t, rows) in u.changed_tiles().iter().zip(u.changed_rows()) {
            let (old, new) = (before.tile(*t).copied().unwrap_or(EMPTY), u.tile(*t).copied().unwrap_or(EMPTY));
            assert!((0..64).all(|y| rows[y] == old[y] ^ new[y]), "tile {t:?}");
        }
    }
}
```

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p life-core --lib engine::tests::changed_rows`
Expected: does not compile.

- [ ] **Step 3: Implement**

A field `diffs: Vec<Tile>` beside `changed`, cleared and filled in `step()` with `old ^ next` per row, in the same order as `changed`.

- [ ] **Step 4: Run the tests**

Run: `cargo test -p life-core --lib engine::`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/life-core/src/engine.rs
git commit -m "engine: report the cells the last step changed"
```

---

### Task 3: A still life is verified only when a changed cell is in its reach

**Files:**
- Modify: `crates/life-core/src/classifier.rs` (`Object`, `track` and its two callers, `verify`, one new helper, the module comment)
- Modify: `docs/superpowers/specs/2026-12-16-sleeping-patterns-design.md` (two sentences)
- Test: `crates/life-core/src/classifier.rs` (its `tests` module)

**Interfaces:**
- Consumes: `Universe::changed_rows()` from Task 2; `Object::boundary()`; `still_near`.
- Produces: `fn woken_stills(&self, u: &Universe) -> Vec<u64>` on `Classifier`, private: the ids, sorted and without repeats, of the still lifes with a cell changed by the last step inside `boundary().expand(2)`.
- Produces: a private field `stood: bool` on `Object`: `stands` has been true for it at least once. `track` takes it as a new last parameter: `true` from `match_known` (a mask that fits also stands), `false` from `find_unknown` (the observer found it; no mask was tried).

**The rule.** Today a still life is checked with `stands` whenever a tile in its zone changed (*tile-woken*). After this task it is checked when:

- a cell inside `boundary().expand(2)` changed in the last step (*cell-woken*), or
- it is tile-woken and `stood` is still false.

A check that passes sets `stood`. Everything else that tile-waking drives today stays tile-driven: a settled, tile-woken still life still goes into `checked_stills` and asks for its zone, checked or not. So which objects sleep, and when, does not change.

**Why the result is the same as today.** For a still life, `boundary()` is the box of its cells and its mask's `reach` is that box grown by 2; `stands` reads `ones`, `halo`, `rim`, the neighbours of halo cells and `count_in(reach)`, all inside it. So a still life that has stood once and has no changed cell in the box stands now: the check that today's rule would make would pass. One that has never stood is checked exactly when today's rule checks it. Cells taken away by eviction are not in `changed_rows`, as they are not in `changed_tiles` today; taking cells away cannot make a mask stop fitting.

A sleeping still life is covered too. `check_records` drops a recording in the first `observe` in which its tile differs from it, before `verify` runs. Until that step the box equals a state recorded while the object was awake and standing, so a change that breaks it is among that step's `changed_rows`.

- [ ] **Step 1: Write the failing tests**

Use the module's helpers (`at`, `tick`, `run`) and its `BLOCK` and `BLINKER` constants. In each case the blinker cell named is the far diagonal corner of the block's box, the one position two cells away that does not destroy the block.

| Test | Block at | Blinker at | Assert after each of 10 ticks |
|---|---|---|---|
| `a_blinker_in_the_same_tile_does_not_wake_a_block` | (0, 0) | (30, 30) | `woken_stills` is empty |
| `a_change_two_cells_away_wakes_a_block` | (10, 10) | (13, 13) | `woken_stills` is the block's id |
| `a_change_across_a_tile_edge_wakes_the_still_life` | (62, 10) | (65, 13) | the same |
| `a_change_across_a_tile_corner_wakes_the_still_life` | (62, 62) | (65, 65) | the same |
| `a_change_wakes_a_still_life_at_negative_coordinates` | (-2, -2) | (1, 1) | the same |
| `a_change_at_the_low_corner_wakes_a_block` | (10, 10) | (6, 8) | the same; cell (8, 8) toggles |
| `a_change_in_a_negative_tile_wakes_a_block` | (-10, -10) | (-14, -12) | the same; cell (-12, -12) toggles in tile (-1, -1) |

In each waking test also assert the block is still tracked after the 10 ticks.

`checked_or_not_still_lifes_stand_in_soups`: move the soup list of `sleeping_changes_nothing_in_soups` into a helper both tests use (the only change to that test). After every tick assert, for every awake still life:

- if it has `stood`, it satisfies `stands`, woken or not;
- if `tracked > 0` and a tile of its `halo_tiles()` is in `changed_tiles()`, it satisfies `stands`. This is what today's rule guarantees, and it is what catches a missing "never stood" clause.

Also assert that over the run at least one still life was tracked with `stood` false, so the second clause is exercised.

These soup tests compare the new code with itself or with a property; they do not pin today's behaviour. `golden_strip` does, on three strips. So before Step 3, record today's behaviour: add `still_life_checks_change_nothing_in_soups`, which runs the same soups and asserts, per soup, the final generation, the census and `detected()` against values written into the test from a run on the code as it is now.

Keep, with their assertions unchanged: `disturbed_block_turns_red`, `sleeping_changes_nothing_in_soups`, `a_glider_wakes_a_sleeping_blinker`, `a_still_life_beside_a_blinker_sleeps_too`. The last one has a block with no blinker cell in its box; it passes only if zone requests stay tile-driven.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p life-core --lib classifier::tests::a_blinker_in_the_same_tile`
Expected: does not compile.

- [ ] **Step 3: Implement**

`woken_stills`: for each changed tile and its changed rows, for each id in `still_near` of that tile, clip `boundary().expand(2)` to the tile and test the changed rows against its column mask. In `verify`, keep the tile-level list and apply the rule above. In the module comment, replace "still lifes only when a tile around them changed" with "still lifes only when a cell within two cells of them changed, or, until they have stood once, when a tile around them changed". Rename `checked_stills` to `zone_stills`: after this task it holds still lifes that ask for their zone, checked or not.

- [ ] **Step 4: Run the tests**

Run: `cargo test -p life-core --lib classifier::` then `cargo test -p life-core --test census_equality --test golden_strip --test eviction_guard`
Expected: PASS.

- [ ] **Step 5: Update the sleeping-patterns design**

In `docs/superpowers/specs/2026-12-16-sleeping-patterns-design.md`, the sentence near line 132 and the one at line 147 say an awake still life is verified on steps where a tile near it changed. Change both to: verified on steps where a cell within two cells of it changed; a tile near it changing still makes it ask for its zone.

- [ ] **Step 6: Commit**

```bash
git add crates/life-core/src/classifier.rs docs/superpowers/specs/2026-12-16-sleeping-patterns-design.md
git commit -m "classifier: verify a still life only when a cell in its reach changed"
```

---

### Task 4: A still life asks for its zone once

**Files:**
- Modify: `crates/life-core/src/classifier.rs` (`Object`, `track`, `verify`, `want_zone`)
- Test: `crates/life-core/src/classifier.rs` (its `tests` module)

**Interfaces:**
- Produces: a private field `zone_asked: bool` on `Object`, false in `track`, set by `want_zone`.

**Why once is enough.** `want_zone` puts every unrecorded tile of the zone into `wanted`. A tile leaves `wanted` only when its recording completes in `record_tiles`. A recording is dropped only by `drop_record`, which puts the tile back into `wanted` because the object stays in `still_near` until it is destroyed. So after one call every tile of the zone is recorded or wanted for as long as the object lives.

- [ ] **Step 1: Write the failing test**

`an_asked_zone_stays_recorded_or_wanted_in_soups`: in the soups of Task 3's helper, after every tick, for every awake still life with `zone_asked`, each tile of `halo_tiles()` is in `wanted` or `records.is_recorded` holds for it. Also assert that at least one still life had `zone_asked` over the run, so the test cannot pass empty.

Keep `a_still_life_beside_a_blinker_sleeps_too` and `sleeping_changes_nothing_in_soups` unchanged.

- [ ] **Step 2: Run it and see it fail**

Run: `cargo test -p life-core --lib classifier::tests::an_asked_zone`
Expected: does not compile.

- [ ] **Step 3: Implement**

In `verify`, a settled tile-woken still life goes into `zone_stills` (Task 3's name) only while `zone_asked` is false.

- [ ] **Step 4: Run the tests**

Run: `cargo test -p life-core --lib classifier::`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/life-core/src/classifier.rs
git commit -m "classifier: a still life asks for its zone once"
```

---

### Task 5: The GUI paints objects by category

**Files:**
- Modify: `crates/life-core/src/classifier.rs` (one public method)
- Modify: `crates/life-gui/src/render.rs`
- Modify: `crates/life-gui/src/worker.rs` (`Runner::frame`)
- Modify: `crates/life-gui/src/app.rs` (the `Sim::Finished` picture)
- Test: `crates/life-gui/src/render.rs`, `crates/life-core/src/classifier.rs`

**Interfaces:**
- Produces in `life-core`: `pub fn loose_rows(&self, u: &Universe, t: TileCoord) -> [u64; 64]` on `Classifier`: the live cells of tile `t` that no object owns, as of the last `observe` (the existing private `loose_in`, made public under this name).
- Produces in `life-core`: `pub fn asleep_count(&self) -> usize` on `Classifier`: the number of sleeping objects, so a test outside the crate can tell that something sleeps.
- Produces in `life-gui`: `pub fn render_classified(u: &Universe, classifier: &Classifier, view: &View, w: usize, h: usize, rgba: &mut [u8])`. The picture is byte for byte the one `render` gives with `|c| Some(classifier.category_at(c))`.
- `render` stays for the pictures without a classifier (the editor in `app.rs`). The `Sim::Finished` branch of `app.rs`, which passes `category_at` to `render` today, calls `render_classified` instead.
- Valid right after an `observe`, which is when both callers draw.

**Approach.** Colours are painted in ascending priority, so no pixel is ever compared: all still-life cells, then oscillator cells, then ship cells, then the cells of unconfirmed objects and the loose cells of every visible tile, both in the colour of `Category::Other`. Object cells come from `classifier.objects()`, skipping objects whose `boundary()` does not meet the visible rectangle, and use each object's `category()`. As in `render`, a cell outside the visible rectangle is not painted, whatever its object.

- [ ] **Step 1: Write the failing tests**

In `classifier.rs`: `loose_rows_are_the_cells_without_an_owner`: block plus a lone cell in one tile after the first `observe`; `loose_rows` has only the lone cell's bit.

In `render.rs`, with the index made as `worker.rs` makes it, `PatternIndex::new(&Catalogue::etalon())` (`builtin()` is private to `life-core`):

`classified_picture_equals_the_looked_up_one`: for seeds 0..5, a 64x64 soup with p = 0.5 in a `Simulation` with `EVICT_DELAY`; at generations 0, 1, 30 and 300 (stop earlier if it settles), and for `px_per_cell` 0.4, 1.0 and 3.0 with the view centred on the origin and a 200x160 picture, both pictures are equal. Buffers start filled with 7, as in the existing `picture` helper.

`sleeping_objects_are_painted_like_the_others`: a block at (61, 20) and a blinker at (40, 20), stepped 80 times without the stop rule (step `universe` and `classifier.observe` directly). Assert `asleep_count() == 2`. With the view centred on (50.0, 20.0), so that both are in a 200x160 picture at every zoom, the two pictures are equal for the same three zooms and each has both a yellow and a green pixel.

`a_partly_visible_object_is_painted_where_it_shows`: the same two objects with `View { centre: (162.0, 20.0), px_per_cell: 1.0 }` and a 200x160 picture, which shows x >= 62: one column of the block. Both pictures are equal and have exactly two yellow pixels.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p life-gui render::` and `cargo test -p life-core --lib classifier::tests::loose_rows`
Expected: do not compile.

- [ ] **Step 3: Implement**

`loose_rows` in the classifier, `render_classified` in `render.rs` sharing `pixels` with `render`, and `Runner::frame` and the `Sim::Finished` branch of `app.rs` calling `render_classified`. In `app.rs` the helper that draws takes a category closure today; give it a sibling that takes the classifier. Drop the import of `render` from `worker.rs` once nothing there uses it.

- [ ] **Step 4: Run the tests**

Run: `cargo test -p life-gui`, `cargo test -p life-core --lib classifier::tests::loose_rows`, `cargo clippy -p life-gui --all-targets -- -D warnings`
Expected: PASS, no warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/life-core/src/classifier.rs crates/life-gui/src/render.rs crates/life-gui/src/worker.rs crates/life-gui/src/app.rs
git commit -m "gui: paint objects by category instead of looking up every cell"
```

---

### Task 6: Measure and run everything

**Files:**
- Modify: `crates/life-core/tests/perf.rs` (the table in its head comment)

- [ ] **Step 1: Run the whole suite**

Run: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`
Expected: no warnings, all tests pass.

- [ ] **Step 2: Measure**

Run each of these three times, one at a time, on the commit before Task 1 and on the last commit, in turn:

`cargo test -p life-core --release --test perf -- --ignored --nocapture <name>` for `tiny_soups_throughput`, `huge_soup_fast`, `huge_soup_live_overhead`, `settled_strip_step_time`.

`huge_soup_fast` runs a 2000x2000 soup to a limit of 2,000 steps with `run_fast_checks_only`. After Task 1 no check starts in that time, so it times bare stepping only: record its number, but say so in the table and do not read it as a speed-up of checks. The headless gain is measured in Step 3.

Expected: `huge_soup_live_overhead` is faster than before; `tiny_soups_throughput` and `settled_strip_step_time` are not slower beyond the run-to-run spread. If `tiny_soups_throughput` is slower, stop and report: the period scan every 16 ticks is the suspect.

- [ ] **Step 3: Compare headless results**

Run `life-headless --template rect --m 500 --n 500 --p 0.5 --soups 8 --threads 1 --seed 1 --out <a temporary directory>` with the binary built before Task 1 and with the new one, each into its own new, empty directory (the second table printed is the total of every run in that directory). The two summary tables must be identical. Note the wall time of both runs (`Measure-Command` or `time`); the new one should take about half as long.

- [ ] **Step 4: Record and commit**

Add a dated table with the medians to the head comment of `perf.rs`, in the style of the ones there.

```bash
git add crates/life-core/tests/perf.rs
git commit -m "perf: record the timings after the big soup speed-ups"
```
