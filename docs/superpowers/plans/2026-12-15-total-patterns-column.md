# Total Patterns Column Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The pattern list in the left panel shows two counts per pattern: how many exist now (Current) and how many were ever detected in the run (Total).

**Architecture:** The classifier already gives every tracked object its own identity, so it only needs a tally that grows by one when an object is confirmed. The GUI builds its rows from that tally, takes the current counts from the existing census, and draws both in one list.

**Tech Stack:** Rust (edition 2024), `eframe`/`egui`. No new dependencies.

**Spec:** `docs/superpowers/specs/2026-12-14-game-of-life-observer-design.md` (§6, §7, §9), amended by the design below, which the owner agreed on 2026-12-15. Task 2 writes the amendment into the spec.

## Design

- **Total** counts still lifes, oscillators and ships, by pattern, over the whole run, including those destroyed later.
- A pattern is counted once, when it gets its colour: after its first full period.
- A moving ship is one pattern. An oscillator staying in place is one pattern.
- A pattern is destroyed the moment an empty cell next to it has 3 or more live neighbours and any of them belong to something else. This is the existing independence rule; **tracking does not change**.
- A pattern that is destroyed and later appears again, even at the same place, is a new pattern and is counted again. This holds even if its own cells never changed (owner's decision).
- A block that becomes half of a bi-block is destroyed: Total keeps the block and adds the bi-block; Current has only the bi-block.
- **Current** is the list's existing count: confirmed patterns on the plane plus evicted ships.
- One list, both counts on each row, ordered by Current descending, then Total descending, then name. Destroyed patterns stay in the list with Current 0 and can be clicked after the run like any other.

Approaches considered: keeping a pattern's identity while its own cells are unchanged, with a handover to combined patterns (rejected by the owner: the independence rule alone decides); two separate lists (rejected: the same names twice in a narrow panel).

## Global Constraints

- The stop rule, eviction, census, history graph, cell counts, headless output and statistics files do not change.
- GUI and headless must reach the same final census for the same starting cells.
- Read, search and edit code only with Serena tools. First check that Serena's active project is the folder you work in.
- TDD: write the test, see it fail, implement, see it pass. Test output stays free of warnings.
- Run only the focused tests for what you changed; `cargo test --workspace` once at the end.
- `rank` changes signature here. This replaces its signature in the 2026-12-14 plan.

## Review Focus

- A destroyed pattern is clicked after the run: its window opens as for any other (Task 2, `a_destroyed_pattern_can_be_picked`).
- A ship is evicted: it counts once in Total, not again on removal (Task 1, `an_evicted_ship_is_detected_once`).
- A chaotic run: Total is never below Current for any pattern (Task 1, `detected_is_never_below_the_census`).
- Ships carried over from an earlier classifier: they are in Total too (Task 1, `evicted_tallies_carry_over`).
- Six-digit counts in a huge soup: the two columns do not run into each other or the name (Task 2, `large_counts_do_not_overlap`).

## Before Task 1

The working tree has the owner's uncommitted changes, including in `classifier.rs` and `app.rs`, which this plan also edits. The owner must commit them first, or say that they may be committed. Then work on a new branch, `total-patterns-column`. Do not stash, discard or fold them into this plan's commits.

---

### Task 1: Tally of detected patterns

**Files:**
- Modify: `crates/life-core/src/classifier.rs` (tests in its `tests` module)

**Interfaces:**
- Consumes: `Object { age, pattern, .. }`, `Classifier::observe`, `Classifier::with_evicted`, `Census = BTreeMap<PatternKey, u64>`.
- Produces: `pub fn Classifier::detected(&self) -> &Census`. Every key of `census()` is in it, with at least the same count.

- [ ] **Step 1: Write the failing tests**

Next to the existing tests, using their helpers `at`, `key`, `soup`, `run`, `start`, `tick` and `block_and_leaving_glider`:

```rust
#[test]
fn a_pattern_is_detected_once_when_confirmed() {
    let mut cells = at(BLOCK, 0, 0);
    cells.extend(at(BLINKER, 0, 20));
    cells.extend(at(GLIDER, 30, 30));
    let (mut u, mut c) = run(cells, 0);
    assert!(c.detected().is_empty());
    tick(&mut u, &mut c);
    assert_eq!(c.detected(), &Census::from([(key(BLOCK), 1)]));
    for _ in 1..100 {
        tick(&mut u, &mut c);
    }
    let once = Census::from([(key(BLOCK), 1), (key(BLINKER), 1), (key(GLIDER), 1)]);
    assert_eq!(c.detected(), &once);
}

#[test]
fn a_block_formed_again_at_the_same_place_is_detected_again() {
    // The debris destroys the block, which is back at generation 8.
    let mut cells = at(BLOCK, 0, 0);
    cells.extend([(4, 1), (5, 0), (5, 1), (5, 3)]);
    let (u, c) = run(cells, 40);
    assert_eq!(u.cells(), at(BLOCK, 0, 0));
    assert_eq!(c.census(), Census::from([(key(BLOCK), 1)]));
    assert_eq!(c.detected(), &Census::from([(key(BLOCK), 2)]));
}

#[test]
fn a_block_that_becomes_a_bi_block_stays_detected() {
    let mut cells = at(BLOCK, 0, 0);
    cells.extend([(5, -1), (6, -2), (6, 0), (7, 0), (8, -1), (8, 0)]);
    let (_, c) = run(cells, 40);
    assert_eq!(c.census(), Census::from([(key(BI_BLOCK), 1)]));
    let expected = Census::from([(key(BLOCK), 1), (key(BI_BLOCK), 1)]);
    assert_eq!(c.detected(), &expected);
}

#[test]
fn an_evicted_ship_is_detected_once() {
    let (mut u, mut c) = block_and_leaving_glider(10);
    for _ in 0..40 {
        tick(&mut u, &mut c);
    }
    assert_eq!(evicted_count(&c, GLIDER), 1);
    let expected = Census::from([(key(BLOCK), 1), (key(GLIDER), 1)]);
    assert_eq!(c.detected(), &expected);
}

#[test]
fn detected_is_never_below_the_census() {
    let (mut u, mut c) = start(soup(32, 0.5, 7), 10);
    for _ in 0..1000 {
        tick(&mut u, &mut c);
        for (key, n) in c.census() {
            let detected = c.detected().get(&key).copied().unwrap_or(0);
            assert!(detected >= n, "{detected} < {n} at {}", u.generation());
        }
    }
}
```

In the existing `evicted_tallies_carry_over`, after `assert_eq!(c.census(), expected);`, add:

```rust
assert_eq!(c.detected(), &expected);
```

`u.cells()` and `at` may order cells differently; if so, sort both sides.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p life-core detected`
Expected: compile error, no method `detected` on `Classifier`.

- [ ] **Step 3: Implement `pub fn detected(&self) -> &Census`**

- Add the field `detected: Census` to `Classifier`. `with_evicted` starts it as a clone of `evicted`.
- Add a private method that adds one per pattern for every object in `self.objects` with `age == u64::from(pattern.period)`. An object has that age in exactly one `observe`, so no flag is needed.
- Call it in `observe` after the regroup and before `self.evict(u)`. An object dissolved in the same tick is then not counted, and one evicted in the same tick is.
- Document `detected` as: every pattern confirmed so far, by kind, destroyed ones and evicted ships included.

- [ ] **Step 4: Run the tests to see them pass**

Run: `cargo test -p life-core classifier`
Expected: all pass, no warnings.

Run: `cargo test -p life-core --test census_equality`
Expected: `matches_between_live_and_fast_quick` passes, the full one is ignored.

- [ ] **Step 5: Commit**

```powershell
cargo fmt --all
cargo clippy -p life-core --all-targets -- -D warnings
git add crates/life-core/src/classifier.rs
git commit -m "core: count every pattern ever detected in a run"
```

---

### Task 2: Current and Total in the panel

**Files:**
- Modify: `crates/life-gui/src/worker.rs` (`RankRow`, `Frame` docs, `rank`, `Runner::frame`, tests)
- Modify: `crates/life-gui/src/stats_panel.rs` (`pattern_list`, `pattern_row`, tests)
- Modify: `crates/life-gui/src/app.rs` (`PANEL_WIDTH`, `refresh_names`, one test)
- Modify: `docs/superpowers/specs/2026-12-14-game-of-life-observer-design.md`

**Interfaces:**
- Consumes: `Classifier::detected(&self) -> &Census` from Task 1; `Classifier::census(&self) -> Census`.
- Produces:
  - `RankRow { key, name, known, category, current: u64, total: u64 }` (`count` is renamed to `current`)
  - `pub fn rank(classifier: &Classifier, cat: &Catalogue) -> Vec<RankRow>`

- [ ] **Step 1: Write the failing worker tests**

In `worker.rs`:

```rust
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
```

These numbers were measured with the current classifier. If they differ, find out why before changing them.

Update the existing tests: in `ranked_orders_by_count` and `evicted_listed_per_type`, `count` becomes `current`. In `rank_names_ships_evicted_before_this_classifier`, call `rank(&classifier, &Catalogue::builtin())` and expect `current: 2, total: 2`.

- [ ] **Step 2: Write the failing panel and app tests**

In `stats_panel.rs`, the helper `row` takes `current: u64, total: u64` in place of `count`. In `frame()`, block has 17 and 23, and the unknown oscillator 4 and 9. In `a_long_list_lays_out_only_what_shows`, both counts are 1. In `contents_top_to_bottom`, add `"Current"` to `order` between `"2 \u{d7} lwss"` and `"block"`, and `"23"` and `"9"` to the numbers. Then add:

```rust
#[test]
fn both_counts_stand_under_their_headings() {
    let f = frame();
    let painted = Panel::new().settle(Some(&f), &history(10));
    let headings = painted.at("Current").y;
    // "Total" is also a line of the cell counts, further up.
    let total = painted
        .texts()
        .into_iter()
        .find(|t| t.0 == "Total" && (t.1.y - headings).abs() < 1.0)
        .expect("a Total heading");
    assert!(painted.at("Current").x < total.1.x);
    for (current, all, name) in [("17", "23", "block"), ("4", "9", "unknown osc-p2-3")] {
        let (current, all, name) = (painted.at(current), painted.at(all), painted.at(name));
        assert!(headings < current.y);
        assert_eq!(current.y, all.y);
        assert!(current.x < total.1.x && total.1.x < all.x && all.x < name.x);
    }
}

#[test]
fn large_counts_do_not_overlap() {
    let mut f = frame();
    f.ranked = vec![row("2o$2o!", "block", true, Category::Still, 123_456, 654_321)];
    let painted = Panel::new().settle(Some(&f), &history(10));
    let rect = |text: &str| {
        painted
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
                _ => None,
            })
            .expect("painted")
    };
    assert!(rect("123456").left() >= 0.0);
    assert!(rect("123456").right() < rect("654321").left());
    assert!(rect("654321").right() < rect("block").left());
}
```

In `app.rs`, next to the other picking tests:

```rust
#[test]
fn a_destroyed_pattern_can_be_picked() {
    // The block becomes half of a bi-block.
    let mut cells = at("2o$2o!", 0, 0);
    cells.extend([(5, -1), (6, -2), (6, 0), (7, 0), (8, -1), (8, 0)]);
    let (ctx, mut app) = finish(app(), &cells);
    click_text(&ctx, &mut app, "block");
    assert_eq!(picked(&app), Some(&key("2o$2o!")));
}
```

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test -p life-gui`
Expected: compile errors, `RankRow` has no field `current` or `total`.

- [ ] **Step 4: Implement `rank` and its callers**

- `rank` makes one row per entry of `classifier.detected()`; `current` is the entry in `classifier.census()`, or 0. Take the census once, outside the loop.
- Sort by `current` descending, `total` descending, then `name` ascending.
- Update both callers, `Runner::frame` and `App::refresh_names`, and the doc comments of `rank` and `Frame::ranked`.

- [ ] **Step 5: Draw the two columns**

In `stats_panel.rs`:

- Move the column positions out of `pattern_row` to module constants shared with the headings: `CURRENT_END: f32 = 52.0`, `TOTAL_END: f32 = 104.0`, `NAME_START: f32 = 126.0`. The swatch centre is at `TOTAL_END + 11.0`.
- Both counts are right-aligned to their column's end, in the same font and colour as now.
- `pattern_list` first paints a headings row, `Current` and `Total`, right-aligned to the same ends. It is above the `ScrollArea`, so it stays visible while the list scrolls. It is shown even when the list is empty, and it is not clickable.

In `app.rs`, set `PANEL_WIDTH` to `356.0`, which leaves names the same width as before.

- [ ] **Step 6: Run the tests to see them pass**

Run: `cargo test -p life-gui`
Expected: all pass, no warnings.

- [ ] **Step 7: Update the spec**

In §6, at the end of "Identity and boundaries", add:

```markdown
- An individual pattern lasts from its recognition until it is destroyed: the
  moment its own cells stop following its cycle, or an empty cell next to it
  has 3 or more live neighbours, any of them belonging to something else. A
  moving ship and an oscillator in place are each one pattern. A pattern that
  appears again at the same place is a different one, even if its cells never
  changed.
```

In §9 "Statistics panel (left)", replace the last bullet ("All current patterns ranked by count…") with:

```markdown
- All patterns detected in the run, each with two counts: **Current**, how many
  exist now, evicted ships included; and **Total**, how many were ever
  detected, destroyed ones included. A pattern counts in Total once it has
  received its category. Ordered by Current, then Total, then name. Each has
  its name or, if unknown, is marked as unknown with its label. Destroyed
  patterns stay in the list with Current 0.
```

In §7 "Eviction", the words "keep counting in every left-panel statistic" stay true; leave them.

- [ ] **Step 8: Run all checks**

```powershell
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Expected: no warnings, all tests pass.

- [ ] **Step 9: Look at it in the app**

Run `cargo run -p life-gui`, start a soup and check: the headings line up with the numbers, Total only ever grows, and after the run a row with Current 0 opens its window when clicked.

- [ ] **Step 10: Commit**

```powershell
git add crates/life-gui/src/worker.rs crates/life-gui/src/stats_panel.rs crates/life-gui/src/app.rs docs/superpowers/specs/2026-12-14-game-of-life-observer-design.md
git commit -m "gui: show current and total counts in the pattern list"
```
