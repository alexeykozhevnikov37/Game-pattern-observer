# Mask index and observe-only detection: short design

Date: 2026-12-16. Status: approved and implemented.

Items marked **(call)** were decided by the designer, not the owner.

## Intent

Speed up pattern detection. Known patterns are recognised by matching masks.
Unknown patterns are found by watching the real simulation repeat. Nothing is
simulated on the side, and chaotic regions are never grouped.

## Goals and non-goals

- Faster headless runs and smoother large soups in the GUI.
- Unknown still lifes and oscillators are still found, shown and nameable.
- GUI and headless still reach the same final census.
- Non-goal (owner): detecting unknown ships. Their cells stay red, so a soup
  that keeps one runs to the step limit and counts as unsettled.

## Independence rule (owner; replaces the main spec's wording)

A pattern stands as long as nothing outside it influences the empty cells next
to it enough. It is destroyed the moment an empty cell next to it is touched by
an outside live cell and has more than 2 live neighbours in total.

- Two blocks one file apart: 4 live neighbours between them, so one pattern
  (bi-block). If the second block appears later, the first is destroyed then.
- Two tubs tip to tip, one empty cell apart: 2 live neighbours, so two patterns.
- The rule holds in every phase of an oscillator or ship.

## The index

- Holds every phase of every known pattern in all 8 orientations, without
  duplicates. It starts from the catalogue, including patterns the user named.
- **Mask.** `1`: the pattern's live cells. `0`: every other cell within 2 of a
  live cell, except the far diagonal corners. `-`: anything.
- Each empty cell touching the pattern also stores its **own count**: the live
  neighbours the pattern itself gives it.

**Matching**

1. Every `1` must be alive and every empty cell touching the pattern dead.
   Otherwise there is no match.
2. If all other `0` cells are dead, it matches.
3. If not, count the real live neighbours of each empty cell touching the
   pattern. It matches unless a count differs from the own count and is more
   than 2.

Matching is tried only where something changed and cells are not yet
recognised **(call)**. If two entries match the same cells, the larger wins
**(call)**.

After a match the pattern is tracked: each tick its predicted next phase is
checked the same way, and a failure destroys it. A still life is rechecked only
when something near it changes. Neither is rechecked while its surroundings are
proven to repeat (see the
[sleeping patterns design](2026-12-16-sleeping-patterns-design.md)). As today, a match gets its colour after holding
for one full period, so chance matches in chaos do not flash **(call)**.

## Finding unknown patterns by observing

1. The plane is divided into areas of 16×16 cells **(call)**. Each tick, every
   area with unrecognised cells stores a fingerprint of its live cells. History
   covers a little over 60 ticks, the period limit.
2. When an area's fingerprints keep matching those from *p* ticks earlier, with
   *p* at most 60, its actual cells are recorded for one full period. Comparing
   cells, not fingerprints, confirms the repeat.
3. The recorded cells are split into patterns by the independence rule, applied
   over all recorded phases. Each pattern gets its own smallest period. A
   pattern reaching into an area that does not repeat has to wait. An attempt
   that has to wait is not retried every tick, only after more ticks have been
   recorded **(call)**.
4. Each pattern is coloured at once, having already lived a full period. All
   its forms join the index, so later copies are matched by mask.

A pattern that has been tracked for 60 ticks is left out of the fingerprints
**(call)**. Leaving it out earlier could hide an unknown oscillator that looks
like known patterns in some of its phases. When a ship is removed from the
simulation, the history of the areas it was in starts again **(call)**: cells
that vanish must not look like a repeat. Without both, a glider gun passes for
an oscillator. If observation finds a pattern that
contains tracked ones, it replaces them.

**Known limits**

- Chaos in the same area delays detection until the area calms down.
- Unknown oscillators sharing an area are missed if their combined period is
  over 60.

## Lifetime of unknown patterns

- **GUI:** an unknown pattern appears in the left panel as today
  ("unknown still-p1-..."). Saving it under a name adds it to the catalogue.
  Otherwise it is dropped when the simulation is closed or replaced.
- **Headless:** each worker keeps its temporary index until the run ends
  **(call)**. Unknown patterns are recorded in the statistics by shape, as
  today.
- An index keeps at most 10,000 found patterns, to bound memory **(call)**.
  Later ones are still found, tracked and counted, but each copy has to be
  found by observation again.

## Unchanged

Pattern identity and labels, the catalogue and statistics formats, ship safety
and eviction, the stop rule, the step and period limits. Headless still starts
detection only when the cell count looks settled, but each check must last long
enough to observe and record a pattern of period 60.

## Approaches considered

| Approach | Trade-off |
|---|---|
| Index, plus simulating leftover groups every tick | No added delay, but most of the slow work stays. |
| Index, plus simulating leftover groups every 64 ticks | Less work, but new patterns are noticed late. Rejected by the owner. |
| **Index, plus observing (chosen by the owner)** | No side simulation or grouping of chaos. More new code, and unknown ships are never found. |

## Tests

- The generated glider and pond masks equal the owner's two examples.
- Every catalogue entry is matched in every orientation and phase.
- Bi-block, late second block, tub pair, traffic light and pulsar follow the
  rule.
- With an empty index, a still life, an oscillator and a pulsar are found by
  observation. A second copy is then matched by mask.
- An unknown ship stays red.
- GUI and headless reach the same census, and a soup's census does not depend
  on what the temporary index already holds.
- The three existing performance checks are run before and after. The change is
  kept only if tiny-soup throughput and large-soup live overhead both improve
  clearly **(call)**.

## Changes made to the main spec

Classifier approach (section 4), independence rule and classifier steps
(section 6), and the non-goals (section 2: unknown ships).
