# Game of Life Observer — design

Date: 2026-12-14

Items marked **(call)** were decided by the designer, not the owner. They are
reasonable defaults and may be changed on review.

## 1. Intent

A soup observatory for Conway's Game of Life (rule B3/S23, unbounded plane).

- **GUI app:** generate a random soup from a template, watch it burn down to
  ash with every cell coloured by what it has become, and add newly found
  patterns to a growing catalogue.
- **Headless mode:** run many soups of one kind in parallel as fast as the CPU
  allows, and accumulate statistics on which patterns that kind of soup
  produces and how often.

Both modes are built from one Rust codebase and share the engine, the soup
generator, the classifier and the pattern catalogue.

## 2. Goals, non-goals, anti-goals

**Goals**

- Correct, fast simulation on an unbounded plane.
- Every live cell is classified as still life, oscillator, ship or other.
- The simulation stops by itself exactly when the outcome is final.
- Unknown patterns are recognised as such and can be named and stored.
- Headless results are reproducible from a seed.

**Non-goals**

- Detecting infinite growth (guns, puffers). Such soups run until the step
  limit in both modes.
- Detecting unknown ships. Their cells stay red and the soup runs to the step
  limit.
- Naming constellations (traffic light, honey farm). Only individual patterns.
- Rules other than B3/S23.
- Hashlife, GPU computation.
- Showing headless statistics inside the GUI.

**Anti-goals** (failure even if it runs)

- Stopping while something can still change (for example a glider on course
  for a block).
- Removing a ship that could still be hit by something.
- The GUI and headless mode reaching different final results for the same
  starting cells.
- Miscounting: one pattern counted as two, or two as one, against the
  independence rule in section 6.

## 3. Constraints

- Rust (installed on the development machine, Windows 10). Nothing in the
  design is Windows-specific.
- One codebase; GUI and headless are two front ends over a shared library.
- Step limit: a soup stops after 50,000 steps, in headless mode and in the
  GUI **(call: the GUI uses the same 50,000 figure)**.
- Scale: both extremes matter — millions of tiny soups (around 16×16) in
  headless, and single huge soups (around 2000×2000) in either mode. Per-soup
  setup cost must be small for the first; the per-tick cost of large chaotic
  regions must stay affordable for the second. Each needs its own performance
  check.

## 4. Approaches considered

### Simulation engine

| | Approach | Trade-off |
|---|---|---|
| **A — chosen** | Sparse bit-packed tiles: 64×64 tiles in a hash map, one 64-bit word per row, bitwise neighbour counting, unchanged tiles skipped | Unbounded for free, fast on chaotic soups, settled ash costs almost nothing. Slightly slower than a dense array while the soup is compact. |
| B | One dense growing array | Fastest per cell while compact, but one escaping glider stretches the array to thousands of cells per side. |
| dropped | Hashlife | Poor on random soups; awkward for tick-by-tick display and classification. |

The owner chose **A**.

### Pattern classifier

| | Approach | Trade-off |
|---|---|---|
| A — replaced on 2026-12-16 | Solo test plus confirmation: group cells by the independence rule, simulate each new group shape alone to find its period and displacement, cache the verdict by shape, colour it once the real simulation has matched the prediction for one full period | Cheap thanks to the cache; works for unknown patterns; needs a scratch simulator. |
| B — replaced on 2026-12-16 | Pure observation: keep a history of every region and wait to see it repeat | No side simulation, but heavy bookkeeping for moving and merging regions and nothing is cacheable. |
| **C — chosen** | Mask index plus observation: known patterns are matched by masks of all their phases and orientations; unknown still lifes and oscillators are found when a fixed area of the real simulation repeats, and then join the index | No side simulation and no grouping of chaos; fixed areas avoid the bookkeeping of B. Unknown ships are never found. |

The owner first chose **A** and replaced it with **C** on 2026-12-16: see the
[mask index design](2026-12-16-mask-index-detection-design.md).

### Window toolkit

egui (eframe) **(call)**: toolbar, side panel, dialogs and plots are built in;
the cell canvas is drawn as a texture so extreme zoom-out stays fast.

## 5. Soup generation

A soup is defined by template, parameters, symmetry and a seed. The same
definition always produces the same cells.

**Templates**

| Template | Parameters | Meaning |
|---|---|---|
| Rectangle fill | m, n, p | Each cell of an m×n rectangle is alive with probability p |
| Circle fill | r, p | Each cell within radius r is alive with probability p |
| Gradient circle | r, p | Probability is p at the centre and falls linearly with distance to 0 at radius r |
| Random lines | m, n, count | `count` straight lines, one cell thick, each horizontal or vertical (never diagonal or oblique), between random points of an m×n rectangle **(call: count parameter, 1-cell thickness, no probability)** |
| Empty (GUI only) | none | No cells: a blank board to draw on. Listed first in the dialog, and the default. It opens at 50 pixels per cell |

**Limits:** m and n up to 8,000, r up to 4,000, count up to 20,000.

**Symmetry**: none (default); one axis, horizontal; one axis, diagonal;
centre (180° rotation); two axes (vertical and horizontal).

- Symmetry is applied by generating the soup, then mirroring one part onto the
  rest, so the density inside the generated part is unchanged **(call)**.
- "One axis, horizontal" means the mirror line is horizontal (top mirrors
  bottom) **(call)**.
- Diagonal symmetry on a rectangle template forces m = n **(call)**.

**Seed**: a 64-bit number. The GUI fills in a random one by default, shows it,
and lets the user type one. Headless takes a base seed; soup *i* uses a seed
derived from base seed and *i*.

The soup is centred on the origin **(call)**.

## 6. Patterns and classification

### Categories

| Category | Definition | Colour |
|---|---|---|
| Still life | Returns to itself after 1 tick | grey |
| Oscillator | Returns to itself in place after 2–60 ticks | green |
| Ship | Returns to itself, shifted, after at most 60 ticks | one fixed shade between light blue and blue **(call)** |
| Other | Everything else | red |

Period limit of 60 **(call)**. Anything slower stays "other".

### Independence rule (owner's definition)

A pattern stands as long as nothing outside it influences the empty cells next
to it enough. It is destroyed the moment an empty cell next to it is touched by
an outside live cell and has more than 2 live neighbours in total. Pieces that
would destroy each other this way are **one pattern**; otherwise they are
**independent patterns**.

- Two blocks one cell apart: the empty cells between them have 4 live
  neighbours → one pattern, the bi-block. If the second block appears later,
  the first is destroyed then.
- Two tubs tip to tip, one empty cell apart: 2 live neighbours → two patterns.
- Traffic light: no shared empty cell reaches 3 → four separate blinkers.
- The rule holds in **every phase** of an oscillator or ship, so a pulsar
  (disconnected parts that give birth between them) is one pattern **(call)**.

### Classifier (mask index and observation)

Summary; the details are in the
[mask index design](2026-12-16-mask-index-detection-design.md).

1. An index holds every phase of every known pattern in all 8 orientations as
   a mask: the cells that must be alive, and the cells around them that must be
   dead or may be alive only as far as the independence rule allows. It starts
   from the catalogue.
2. Each tick, masks are matched around cells that are not yet recognised and
   where something changed. If two patterns match, the larger wins.
3. A match is tracked: each tick it must show its predicted next phase and
   still satisfy the independence rule, otherwise it is destroyed and its cells
   become "other". It receives its category after holding for one full period.
   A tracked pattern whose surroundings are proven to repeat is not re-checked
   until they change (see the
   [sleeping patterns design](2026-12-16-sleeping-patterns-design.md)).
4. Unknown still lifes and oscillators are found by watching the real
   simulation: when an area of 16×16 cells keeps repeating with a period of at
   most 60, its cells are recorded for one full period and split into patterns
   by the independence rule. Each is coloured at once and joins the index, so
   later copies are matched by mask.

Nothing is simulated on the side, and chaotic regions are never grouped.
Classification is live from the first tick in the GUI: a block that forms
early turns grey while the rest is still red.

### Identity and boundaries

- A pattern's identity is its shape, independent of position, rotation,
  reflection and phase (a canonical form is chosen among all of these).
- A pattern's **boundary** is the bounding box of the union of all its phases;
  for a ship the box moves with it. Examples: block 2×2, pond 4×4, blinker
  3×3, glider moving 3×3, LWSS moving 5×4.
- An individual pattern lasts from its recognition until it is destroyed: the
  moment its own cells stop following its cycle, or an empty cell next to it
  has 3 or more live neighbours, any of them belonging to something else. A
  moving ship and an oscillator in place are each one pattern. A pattern that
  appears again at the same place is a different one, even if its cells never
  changed.

### Catalogue

- One JSON file next to the application, shared by GUI and headless **(call)**.
  Each entry: name, cells of one phase (RLE), category, period, displacement.
- The starting catalogue holds the common objects that emerge from random
  soups — at least: block, beehive, loaf, boat, tub, pond, ship, long boat,
  barge, mango, eater 1, aircraft carrier, snake, long barge, long ship,
  integral sign, shillelagh, hat, paperclip, bi-block, boat-tie, bi-loaf,
  block on table, tub/boat/beehive with tail, dead spark coil, moose antlers;
  blinker, toad, beacon, pulsar, pentadecathlon, clock, bipole, quadpole,
  great on-off, figure eight, tumbler, unix, mold, jam, octagon 2; glider,
  LWSS, MWSS, HWSS.
- The builder should take shapes from a published census of common objects
  (Catagolue, B3/S23 asymmetric soups, roughly the top 100) rather than from
  memory, and a test must simulate every entry and confirm its stored
  category, period and displacement. Published censuses split objects
  differently from the independence rule above (the bi-block, for example),
  so entries that exist only under this rule are added by hand.
- A pattern not in the catalogue is **unknown** and carries an automatic
  label built from its category, period, cell count and a short fingerprint
  of its canonical shape.

## 7. Ships leaving the simulation

**Provably safe.** Outside the active region, change spreads at most 1 cell
per 2 ticks orthogonally and 1 cell per 4 ticks diagonally — exactly the
speeds of the LWSS/MWSS/HWSS and the glider. So a ship is provably safe when
there is a straight line, orthogonal or diagonal, such that:

- every other cell is behind the line,
- the ship is ahead of it by a margin large enough that nothing behind the
  line can ever share a neighbourhood with it (the builder derives the exact
  margin, allowing for the one-cell advance on odd ticks, and tests it), and
- the ship moves away from the line at the limit speed for that direction.

Other ships with the same velocity that have coexisted with it as separate
patterns for a full period are ignored in this test: they can never meet
**(call)**.

A ship slower than the limit speed can never be proved safe by this rule.
Such ships do not arise from soups in practice; if one does, that soup runs
to the step limit.

**Eviction (GUI and headless, same rule).** A ship is removed from the simulation 10 ticks after it is
first recognised as a ship and provably safe. Evicted ships disappear from the
canvas but keep counting in every left-panel statistic (cell counts, graph,
pattern list), so there is no sudden drop. The left panel also shows the
number of evicted ships, per type **(call: per type)**.

## 8. Stop rule

The simulation stops when:

- no "other" cells remain, **and**
- every ship still present is provably safe.

Neighbouring oscillators with different periods must have been seen as
independent across all their phase combinations (the least common multiple
of their periods) before they count as settled **(call)**.

A simulation with no live cells also stops. Ships that are safe but have not
yet waited out their 10 ticks remain on the final canvas.

A simulation that reaches the step limit also stops. In the GUI it enters the
Finished state like any other, with whatever is still red left red, and the
panel says it ended on the step limit.

Once stopped, a simulation cannot be run again.

## 9. GUI

Full screen by default.

**States:** Editing → Running ⇄ Paused → Finished. "New simulation" and
"Load" are available in every state.

### Toolbar (top)

- **New simulation** — dialog with template, parameters, symmetry, seed.
- **Load** — open a soup file written by headless mode (section 10) as a
  not-yet-started simulation.
- **Draw / Select** tool switch (Editing only; Draw is the default).
- **Start**, then **Pause / Resume**.
- **Step** — one tick, then paused. From Editing it starts the run; while
  running it pauses after the tick.
- **Speed** — from 1 step per second to instant. Instant runs the engine flat
  out and redraws once per frame **(call)**.
- **Grid** toggle — a square dark-grey grid.

### Canvas (main area)

- Black background; cells coloured by category (section 6).
- **Hover:** when the cursor is inside a pattern's boundary, its name is shown
  (or "unknown" with its label). Overlapping boundaries list all names
  **(call)**. Works while running too.
- **Mouse wheel:** zoom, from 10 cells across the smaller canvas dimension to
  the entire simulation in one pixel.
- **Editing state only:**
  - Draw tool: left-button drag draws cells, right-button drag removes cells.
  - Select tool: left- or right-button drag selects a rectangle. Ctrl+C
    copies the selection; Ctrl+V pastes at the cursor **(call: shortcuts and
    paste position)**.
  - Edits are not mirrored by the symmetry setting **(call)**.
- **Panning (call, not yet confirmed by the owner):** middle-button drag pans
  in every state; right-button drag also pans once the simulation has started.
  This resolves the clash between "right drag moves the camera" and the
  later tool definitions.
- Cells cannot be edited after Start, including while paused.

### Statistics panel (left)

- "Generation N".
- A graph on black background of cell count over time: total (white), still
  life (grey), oscillator (green), ship (blue), other (red). Up to 600 ticks
  the whole run fits the panel width. Beyond 600 ticks the scale stays at
  that density and a horizontal scrollbar appears, following the newest tick
  unless the user scrolls back **(call: this reading of the two statements)**.
- Current cell counts for each category and the total.
- Number of evicted ships.
- All patterns detected in the run, each with two counts: **Current**, how many
  exist now, evicted ships included; and **Total**, how many were ever
  detected, destroyed ones included. A pattern counts in Total once it has
  received its category. Ordered by Current, then Total, then name. Each has
  its name or, if unknown, is marked as unknown with its label. Destroyed
  patterns stay in the list with Current 0.

### After the simulation finishes

This applies however it finished, including on the step limit. It does not
apply while paused.

- The user can pick any unknown pattern (from the list or the canvas), give it
  a name, and store it in the catalogue.
- For any oscillator or ship, known or not, the user can watch a looping
  animation of its cycle.

While the simulation is running or paused, a click on a pattern in the list
opens the same window, with the animation but without the name field and Save.
Patterns cannot be picked on the canvas until the simulation finishes.

## 10. Headless mode

**Command line (call on exact flags):** template and its parameters, symmetry,
number of soups, thread count, base seed, output directory. Names come from the
one catalogue file, `assets/catalogue.json`, shared with the GUI; a missing
file is an error and nothing is created. There is no option to choose another. At the end it prints this run's summary
table, then the total table of every run with the same parameters.

**Running**

- Soups run in parallel, one soup per worker at a time.
- Live classification is off. The engine watches only the total cell count.
  When the count repeats with some period of at most 840 ticks, it is watched
  for as long again; if it still repeats, the full classifier runs once. If the
  stop rule (section 8) holds, the soup is finished and counted; otherwise the
  count is watched afresh. A check lasts long enough to observe and record an
  unknown pattern of period 60. A soup with no live cells is checked at once. A
  settled soup whose count never repeats within 840 ticks reaches the step
  limit and is then run live, so its result is still the GUI's **(call)**.
- The stop tick may be somewhat later than in the GUI; the final census must
  be the same.
- Headless applies exactly the same eviction rule as the GUI, including the
  10-tick wait, whenever the classifier runs: a ship proved safe is set aside
  and counted, and no longer blocks the
  safety proof of the ships behind it. Without this a glider trailing an LWSS
  could never be proved safe and the result would differ from the GUI
  **(call)**.
- A soup that reaches 50,000 steps is **unsettled**.

**Statistics file**

- One JSON file per kind of soup (template + parameters + symmetry), kept in
  the `stats` folder of the output directory, accumulating across runs. Each
  run's own counts are printed separately from that file's total.
- Contains: soups run, soups settled, soups unsettled, total starting live
  cells of the settled soups, and per pattern the total number of
  occurrences. Patterns are stored by canonical shape, without
  a name: the printed tables take names from the catalogue, so naming an
  unknown later in the GUI gives it that name there too.
- The reported figure per pattern is **occurrences per cell of soup area**:
  occurrences divided by (settled soups x area of one soup). The area counts
  every cell the soup is drawn in, alive or not: `m` x `n` for rect and lines
  (5000 for 100x50), the cells of the disc for circle and gradient.
- Unsettled soups are excluded from these figures.
- The file records the step limit and period limit it was built with; a run
  with different limits refuses to merge into it. The base seed is random
  unless given, and repeated seeds are not tracked: running the same base
  seed twice double-counts, which is the user's responsibility **(call)**.

**Unsettled soup files**

- Each unsettled soup is saved for later examination: its starting cells plus
  template, parameters, symmetry and seed. Format: RLE with the metadata in
  comment lines, so other Life tools can open it too **(call)**.
- Settled soups write no soup file.
- The GUI's Load opens these files.

## 11. Left to the builder

- Crate layout (suggested: a core library plus `gui` and `headless`
  binaries), threading between simulation and UI, tile size tuning, hashing.
- Exact safety margin for section 7 and its proof by test.
- The cheap "settled" signal in headless.
- Speed-slider steps, zoom steps, grid visibility threshold when cells are
  very small, maximum template sizes.
- Exact JSON schemas for catalogue and statistics.
- Tests, at minimum: engine against a naive reference implementation; soup
  determinism by seed; every catalogue entry; independence rule (bi-block,
  traffic light, pulsar); the stop rule does not fire with a glider on a
  collision course; ship safety and eviction; GUI and headless reach the same
  census for the same soup.
