# Game of Life Observer

A soup observatory for Conway's Game of Life (B3/S23, unbounded plane), written in Rust. It runs random starting patterns ("soups") until they settle, and classifies what is left as still lifes, oscillators, ships or other.

- **GUI:** generate, draw or load a soup, watch it burn down with cells coloured by category, and name newly found patterns.
- **Headless:** run many soups of one kind in parallel and collect pattern statistics.

Both use the same engine, classifier and pattern catalogue, so they reach the same final census.

## Run

Needs a recent stable [Rust toolchain](https://rustup.rs).

```sh
cargo run --release -p life-gui
cargo run --release -p life-headless -- --template rect --m 16 --n 16 --p 0.5 --soups 1000
```

## GUI

- Left drag draws, right drag erases (before Start).
- Mouse wheel zooms, middle drag pans, F11 toggles full screen.
- The Select tool works with Ctrl+C and Ctrl+V.
- Once a run finishes, pick an unknown pattern to name it and add it to the catalogue.

## Headless options

| Template | Parameters |
|---|---|
| `rect` | `--m`, `--n`, `--p` |
| `circle`, `gradient` | `--r`, `--p` |
| `lines` | `--m`, `--n`, `--count` |

| Option | Meaning |
|---|---|
| `--soups` | Number of soups to run (required) |
| `--symmetry` | `none` (default), `horizontal`, `diagonal`, `centre`, `two-axes` |
| `--seed` | Base seed, for reproducible runs (default: random) |
| `--threads` | Worker threads (default: one per processor) |
| `--out` | Output directory (default: current) |

Statistics accumulate across runs in `<out>/stats/`. The "per cell" column is occurrences per cell of soup area, dead cells included: a 100x50 soup counts as 5000 cells. Soups still unsettled after 50,000 steps are saved to `<out>/unsettled/` as RLE files, which the GUI's **Load** button opens.

## Catalogue

Known patterns are kept in [`assets/catalogue.json`](assets/catalogue.json). Its path is fixed at build time, so run the programs from the machine and checkout that built them.

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

Layout: `crates/life-core` (library), `crates/life-gui`, `crates/life-headless`. The [design spec](docs/superpowers/specs/2026-12-14-game-of-life-observer-design.md) is the authority on behaviour.
