# Sleeping patterns and stored ship extents: short design

Date: 2026-12-16. Status: approved and implemented.

Outcome: results are identical on every step. A step in the settled stretch
went from about 1.5 ms to about 0.7 ms, short of the 0.4 ms goal below: the
engine's own step turned out to be about 0.43 ms there, not the 0.3 ms assumed,
and it is outside this change.

Items marked **(call)** were decided by the designer, not the owner.

## Intent

Make the settled part of a run cheap. Today a step costs about the same
whether the plane is chaos or finished ash with a few gliders still flying
away, because every oscillator and ship is re-checked and re-registered cell
by cell on every step. The owner expects that stretch to be much faster.

Measured on a 4000×5 soup (seed 1, release build), which has no red cells from
about generation 4,500 and settles at 9,771. One step there takes about 1.5 ms:

| Part of a step | Share |
|---|---|
| Re-checking tracked objects (`Classifier::verify`) | about 60% |
| Engine step | about 22% |
| Ship safety and eviction (`Classifier::evict`) | about 10% |
| Everything else | about 8% |

About 610 objects are not still lifes (some 575 blinkers, 86 gliders). For each
the classifier removes its old cells from the owner tables, checks its mask,
and adds its new cells. Still lifes near a changing tile are re-checked too.

## Goals, non-goals, anti-goals

- Goal: a step in the settled stretch of that soup takes about 0.4 ms.
- Goal: the chaotic part of a run is not slower than today by more than a few
  percent.
- Anti-goal: any change in results. Counts, colours, census, detected and
  evicted tallies, and the stop generation must be the same on every step as
  without this change. GUI and headless keep agreeing because both use the
  same classifier.
- Non-goal: making the engine skip sleeping tiles. The recordings below would
  allow it later; it is not part of this change.
- Non-goal: changing how awake still lifes are woken (`still_near`).

## Approaches

**Sleeping.**

1. *Sleep when nothing else is near.* Rejected: ash is dense, objects sit
   about 3 cells apart, so almost nothing would qualify.
2. *Predict each tile's future from the patterns in it and compare.* Rejected:
   the predicted content must itself be checked against every mask in every
   phase combination, which is simulating on the side.
3. *Record what a tile really did for one cycle while everything in it was
   still being checked, then compare the tile with the recording.* Chosen
   (owner picked sleeping; the mechanism is a **(call)**). It is exact by
   construction and the per-step work is one 64-word compare per tile.

**Ship safety.**

1. *Largest border over all phases of each oscillator.* Simpler, but ships
   near a pulsating oscillator would become safe a few steps later than today.
2. *Border per phase.* Chosen by the owner: identical verdicts to today.

## Sleeping

Terms. A **tile** is the engine's 64×64 tile. The **zone** of an object is
every tile holding a cell within 2 of any of its live cells in any phase,
far diagonal corners included (see the note below).

### Recording a tile

A tile is **quiet** on a step when it has no red cells and every live cell in
it belongs to a settled object (`is_settled`) that is not a ship. An empty or
absent tile is quiet.

A quiet tile wanted by some object (below) is recorded: its 64 rows, and which
object owns each live cell, once per step, at the end of `observe` (after
eviction, so on the plane `observe` leaves). The **owners** of a recording are
all objects that owned a cell in any of its steps; an oscillator on a tile edge
may have cells in the tile in some phases only. `L` is the least common
multiple of the owners' periods (1 for an empty tile) and may grow while the
recording runs. The recording starts again from the current step whenever the
tile is not quiet. Once it holds `L` consecutive steps the tile is
**recorded**, valid since the step `t0` of its first row set. A tile whose `L`
exceeds `PERIOD_LIMIT` is not recorded.

A recording is started only for tiles in the zone of an awake settled object
that is being checked on that step: an oscillator, or a still life next to a
tile that changed **(call)**. Regions of still lifes alone, which already cost
nothing, are left alone, while a still life beside an oscillator can sleep
even if part of its zone lies in a tile no oscillator reaches. Once recorded, a tile stays recorded until its
recording is dropped, whether or not anything awake still wants it.

### Checking a recording

On every step, before objects are verified, each recorded tile is compared
with its row set for phase `(generation − t0) mod L`. If it differs, the
recording is dropped. A recorded tile whose `L` is 1 and which the engine did
not report as changed needs no compare.

A recording is also dropped, at once, when one of its owners is destroyed or
evicted, or when a newly tracked object has a cell in the tile. A tile dropped
at the compare joins `dirty` in that step if the engine reported it changed,
as it would have without a recording.

During a run nothing edits the universe outside `step` except eviction, which
removes only ship cells, and those never lie in a recorded tile. The GUI editor
works on a universe with no classifier attached.

### Falling asleep and waking

An object that is not a ship falls asleep at the end of a step when

- it is settled,
- every tile of its zone is recorded, and
- `generation − max(t0) ≥ lcm(L)` over those tiles, with that lcm at most
  `PERIOD_LIMIT`. This means the tiles have been seen together, with the
  object awake, through every combination of their phases and every change
  from one combination to the next.

A sleeping object is aged like any other but is not verified. A sleeping
oscillator is also taken out of `owner`, `owned` and `settled_cells`; a
sleeping still life stays in them, since its cells never move.

An object wakes when the recording of any tile of its zone is dropped. A
waking oscillator is put back into the tables (`settled_cells` included) with
the cells it has at that moment. If the drop came from the compare at the start
of the step, the object is handled in that step, in the usual order of ids,
exactly as an awake one: an oscillator is verified, a still life is verified if
a cell within two cells of it changed; a tile near it changing still makes it
ask for its zone. If it
came from a destroyed, evicted or tracked object, no check is needed in that
step: the tiles of its zone matched their recordings when the step was
verified.

### Why this gives the same results

Whether an object stands depends only on the cells its mask reads, all of
which lie in its zone. While a tile matches its recording, its content at any
step equals its content `L` steps earlier. So when every tile of the zone
matches, the whole zone looks exactly as it did `lcm(L)` steps earlier, and the
object stood then: either it was awake and verified, or the same argument
applies to that earlier step. The third condition for falling asleep makes
sure the chain starts at steps where it was awake.

An awake still life is verified only on steps where a cell within two cells of
it changed; a tile near it changing still makes it ask for its zone.
For a still life those tiles are exactly its zone. Asleep, it skips a check
only on a step whose change, from the step before to this one, already
happened `lcm(L)` steps earlier while it was awake, when it was checked and
stood. On steps where nothing in the zone changes it is not checked today
either.

Note on the far diagonal corners. The owner asked to leave them out of the
zone. They cannot be left out: when a rim cell is alive, `Mask::fits` counts
the neighbours of each empty cell touching the pattern, and for the empty cell
diagonal to a corner of the pattern those neighbours include the far diagonal
corner. That cell can therefore decide between 2 and 3 and destroy the
pattern. Including it costs at most one more tile to record for an object
sitting at a tile corner.

### What reads the owner tables

- A cell in a recorded tile has the owner the recording gives for the current
  phase. Everything that asks who owns a cell (`category_at`, the matcher,
  the observer's results, the ship frontier) goes through one
  lookup that tries the recording first, then `owner`.
- A recorded tile has no red cells and nothing the observer should see. So it
  leaves `dirty` when it becomes recorded, is not added again when the engine
  reports it changed, and both the matcher and the observer treat it as empty.
  Without this, a tile left in `dirty` by an evicted ship would show a sleeping
  oscillator's cells as red once they leave the owner tables.
- The red-cell count is the population minus `owner.len()` minus the live
  cells of the sleeping oscillators, summed where counts are updated.

## Ship safety

Nothing about the rule changes (spec §7, `safety.rs`). Two things are stored
instead of rebuilt on every step.

- **Extents per phase.** Each pattern stores, for each phase and each of the 8
  directions, the smallest and largest projection of its cells, in its own
  coordinates. The safety test and the fleets' reach are computed from these
  and the object's position, with no cell lists. `safety::is_safe` keeps its
  signature; an extent-based twin gives the same verdict.
- **Border of everything else.** A recording stores, for each phase, how far
  its tile's cells reach in each of the 8 directions, filled in on first use.
  The scan for the farthest cell that belongs to no confirmed ship uses that
  value for a recorded tile and scans the cells of any other tile as today,
  farthest tiles first, stopping early **(call: only recorded tiles are
  cached)**.

## Tests

- **Same results.** A test-only switch turns sleeping off. Several soups (a
  long strip, a square, a symmetric one, different seeds) run both ways, step
  by step. On every step: counts, red-cell count, census, detected, evicted,
  `settled()` and the category of every live cell are equal. Both stop on the
  same generation.
- **Sleeping, small cases.** A blinker falls asleep after its tile is recorded.
  A glider flying into a sleeping blinker destroys it on the same step as with
  sleeping off. A pulsar placed across four tiles sleeps and wakes as one. Two
  oscillators of periods 2 and 3 in neighbouring tiles, close to the shared
  edge, do not sleep before 6 steps of joint recording. A blinker centred on
  a tile's edge column, with cells in the next tile every other phase, falls
  asleep. The zone of a block at a tile corner includes the tile that holds
  only its far diagonal corner cell.
- **Extents.** For every ship in the catalogue, every phase and orientation,
  the stored extents equal those computed from the cells.
- **Two gliders (owner).** Pairs on opposite diagonal courses and on courses
  at 90° to each other, in all 16 phase combinations, over lane offsets from a
  head-on clash to a clean miss. On every step the extent-based verdict equals
  the cell-based one, and a glider judged safe is never disturbed afterwards.
- **Speed.** An ignored timing test in `tests/perf.rs` for the 4000×5 soup,
  reporting the time before and after the last red cell.

## Documents to update

- Main spec §6, classifier item 3: tracked patterns whose surroundings are
  proven to repeat are not re-checked until the surroundings change.
- Mask index design, "After a match the pattern is tracked": the same pointer.

## Left to the builder

- Data layout of recordings, and how wanted tiles and zones are indexed.
- How the universe exposes its tile positions for the border scan.
- `ship_is_safe` and `all_ships_safe` take a universe; recorded borders are
  valid for the plane the last `observe` left, which is how they are called.
- Whether the temporary profiling test `tests/scratch_profile.rs` is folded
  into `tests/perf.rs` or deleted.
