# Game of Life Observer

Rust soup observatory for Conway's Life: a shared library with a GUI and a headless runner.

## Documents

- Spec (the authority): `docs/superpowers/specs/2026-12-14-game-of-life-observer-design.md`
- Plan: `docs/superpowers/plans/2026-12-14-game-of-life-observer.md`. It is large: search for your `### Task N` and read that section plus "Global Constraints" and "Decisions made in this plan".

## Layout

- `crates/life-core`: engine, soups, classifier, catalogue, headless runner logic
- `crates/life-headless`: CLI (thin binary)
- `crates/life-gui`: eframe/egui app (thin binary)

Crates and modules appear as their plan tasks are done; check what exists before assuming.

## Commands

```
cargo test -p <crate> <test_name>
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

While working on a task, run only the focused tests for what you changed. Run `cargo test --workspace` once all tasks are done, or when asked.

## Invariants

- Rule B3/S23 only, unbounded plane. `Cell = (i32, i32)` is `(x, y)`; y grows downward.
- `STEP_LIMIT` = 50,000 and `PERIOD_LIMIT` = 60, the same in GUI and headless.
- GUI and headless must reach the same final census for the same starting cells. Both use the `life-core` engine, pattern index, observer, classifier, safety, stop rule and catalogue.
- A soup definition must give the same cells on every machine and future build, so the RNG lives in the crate.
- Nothing Windows-specific.
- "Interfaces" signatures in the plan are binding.

## Gotchas

- `Universe::changed_tiles()` covers only the last `step()`, not `set`, `remove` or `from_cells`. Seed from `cells()` when you need all live cells.
- Dev and test builds use `opt-level = 2` on purpose (soup-heavy tests); don't remove it.

## Working rules

- TDD: write the test, see it fail, implement, see it pass. Test output stays free of warnings.
- Add dependencies with `cargo add`; don't type version numbers from memory.
- Commit `Cargo.lock`. Never commit `.serena/` or `.superpowers/`.
- Read, search and edit code only with Serena tools. Never use Read, Grep or Edit on code files. Markdown (spec, prompts, plans) is read with Read and edited with Edit. If Serena tools are unavailable to you, escalate immediately.
- Serena takes the folder the session was started in as its project and cannot change it later. So at the start of every session that touches code, check that Serena's active project is the folder you will work in.
