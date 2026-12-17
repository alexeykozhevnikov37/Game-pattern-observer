//! Live classification (spec §6 and the mask index design of 2026-12-16).
//!
//! Live cells are either owned by a *tracked object* or *loose*. A tracked
//! object is a pattern whose future is known, so every tick it is only checked
//! with the [`crate::index::Mask`] of its next phase: its cells alive, the empty
//! cells next to it dead and not influenced enough by anything else. When that
//! fails the object is destroyed and its cells are loose.
//!
//! Loose cells are the "other" cells. They become objects in two ways:
//!
//! - A known pattern is matched by its mask ([`PatternIndex`]). Its colour
//!   comes once it has held for one full period.
//! - An unknown one is found when the plane itself repeats ([`Observer`]). It
//!   has then lived for a full period, so it is confirmed at once, and it joins
//!   the index.
//!
//! An object tracked for [`PERIOD_LIMIT`] ticks is left out of what the
//! observer sees. Leaving it out earlier could hide an unknown oscillator that
//! looks like known patterns in some of its phases.
//!
//! A confirmed ship that stays safe ([`crate::safety`]) for the eviction delay
//! is removed from the universe and only counted from then on.
//!
//! Work per tick: objects that are not still lifes are checked every tick;
//! still lifes only when a cell within two cells of them changed, or, until
//! they have stood once, when a tile around them changed. Which cells changed is
//! looked up only for an awake one. Neither is checked while
//! it *sleeps* (sleeping patterns design of 2026-12-16): every tile within two
//! cells of it has a recording ([`crate::sleep`]) of one full cycle, taken
//! while the object was awake, and still follows it. A sleeping oscillator's
//! cells are in none of the cell tables; the recordings say who owns them. Every cell the observer sees
//! lies in a *dirty* tile. Masks are tried only in and next to tiles that changed. Every
//! container that is iterated is ordered, so the result does not depend on hash
//! order.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::index::{Known, PatternIndex, WALK_CELLS};
use crate::observe::{AreaBits, AreaCoord, Observer, area_of, lcm};
use crate::pattern::{Category, PatternKey, Periodic};
use crate::safety::{DIRECTIONS, Extents, is_safe_extents, project};
use crate::shape::{bbox, translate};
use crate::sleep::{Owners, Recorded, Recordings};
use crate::{Cell, PERIOD_LIMIT, Rect, TileCoord, Universe};

/// The rows of a tile, as in [`Universe::tile`].
type Rows = [u64; 64];

const EMPTY: Rows = [0; 64];

/// Ticks an object is tracked before the observer no longer sees it.
const SETTLED_AFTER: u64 = PERIOD_LIMIT as u64;

/// Live cells by category.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Counts {
    pub still: u64,
    pub oscillator: u64,
    pub ship: u64,
    pub other: u64,
}

impl Counts {
    pub fn total(&self) -> u64 {
        self.still + self.oscillator + self.ship + self.other
    }

    fn add(&mut self, category: Category, n: u64) {
        match category {
            Category::Still => self.still += n,
            Category::Oscillator => self.oscillator += n,
            Category::Ship => self.ship += n,
            Category::Other => self.other += n,
        }
    }
}

/// Number of patterns of each kind.
pub type Census = BTreeMap<PatternKey, u64>;

/// A tracked object: a pattern that has gone through its phases since it was
/// matched or found.
#[derive(Clone)]
pub struct Object {
    pub id: u64,
    pub pattern: Arc<Periodic>,
    /// Where the pattern's own coordinates (`phases[0]`) sit on the plane.
    pub anchor: Cell,
    /// Ticks the pattern is known to have lived: since it was matched, or, if
    /// it was found by observation, since the observed period began.
    pub age: u64,
    known: Arc<Known>,
    /// The phase it was in at age 0.
    phase: u32,
    /// Ticks since the object was made.
    tracked: u64,
    /// Whether it is in `Classifier::detected` yet.
    counted: bool,
    /// For a safe ship, the `observe` calls since it was first found safe.
    safe_for: Option<u32>,
    /// Not verified while the tiles around it repeat their recordings. A
    /// sleeping oscillator is not in the classifier's cell tables either.
    asleep: bool,
    /// `stands` has been true for it at least once: its mask was tried and
    /// fitted. Until then a still life is checked whenever a tile around it
    /// changed.
    stood: bool,
    /// `want_zone` has been called for it: from then on every tile of its
    /// zone is recorded or wanted.
    zone_asked: bool,
}

impl Object {
    /// True once the prediction has held for one full period.
    pub fn confirmed(&self) -> bool {
        self.age >= u64::from(self.pattern.period)
    }

    /// The pattern's category once confirmed, `Other` before.
    pub fn category(&self) -> Category {
        if self.confirmed() {
            self.pattern.category()
        } else {
            Category::Other
        }
    }

    /// Ticks since the pattern was in `phases[0]`, at `anchor`.
    fn time(&self) -> u64 {
        u64::from(self.phase) + self.age
    }

    /// The object's cells now, sorted.
    pub fn cells(&self) -> Vec<Cell> {
        translate(&self.pattern.cells_at(self.time()), self.anchor)
    }

    /// How far the object's cells reach along each of [`DIRECTIONS`], `ahead`
    /// ticks from now.
    fn extents(&self, ahead: u64) -> Extents {
        let mut extents = self.pattern.extents_at(self.time() + ahead);
        for ((min, max), u) in extents.iter_mut().zip(DIRECTIONS) {
            let by = project(self.anchor, u);
            *min += by;
            *max += by;
        }
        extents
    }

    /// True if the pattern stands on the plane as predicted for now.
    fn stands(&self, u: &Universe, alive: &dyn Fn(Cell) -> bool) -> bool {
        let period = u64::from(self.pattern.period);
        let laps = (self.time() / period) as i32;
        let at = (
            self.anchor.0 + laps * self.pattern.dx,
            self.anchor.1 + laps * self.pattern.dy,
        );
        self.known.masks[(self.time() % period) as usize].fits_in(at, u, alive)
    }

    /// The object's boundary now (decision 7).
    pub fn boundary(&self) -> Rect {
        let b = self.pattern.boundary_at(self.time());
        let (x, y) = self.anchor;
        Rect {
            x0: b.x0 + x,
            y0: b.y0 + y,
            x1: b.x1 + x,
            y1: b.y1 + y,
        }
    }

    fn population(&self) -> u64 {
        let phase = self.time() % u64::from(self.pattern.period);
        self.pattern.phases[phase as usize].len() as u64
    }

    fn is_confirmed_ship(&self) -> bool {
        self.category() == Category::Ship
    }

    /// True once the observer no longer sees the object.
    fn is_settled(&self) -> bool {
        self.tracked >= SETTLED_AFTER
    }

    /// Every area the boundary overlaps.
    fn areas(&self) -> Vec<AreaCoord> {
        let b = self.boundary();
        let (a0, a1) = (area_of((b.x0, b.y0)), area_of((b.x1, b.y1)));
        (a0.1..=a1.1)
            .flat_map(|y| (a0.0..=a1.0).map(move |x| (x, y)))
            .collect()
    }

    fn is_still(&self) -> bool {
        self.pattern.period == 1
    }

    /// Every tile that holds a cell within two cells of the object: as far as
    /// its mask reaches, because a live cell two away can join it.
    fn halo_tiles(&self) -> Vec<TileCoord> {
        let b = self.boundary().expand(2);
        let (t0, t1) = (tile_of((b.x0, b.y0)), tile_of((b.x1, b.y1)));
        (t0.1..=t1.1)
            .flat_map(|ty| (t0.0..=t1.0).map(move |tx| (tx, ty)))
            .collect()
    }
}

/// A set of cells, as rows of bits by tile. Only looked up, never iterated.
#[derive(Clone, Default)]
struct CellSet(FxHashMap<TileCoord, Rows>);

impl CellSet {
    fn insert(&mut self, c: Cell) {
        self.0.entry(tile_of(c)).or_insert(EMPTY)[(c.1 & 63) as usize] |= 1 << (c.0 & 63);
    }

    fn remove(&mut self, c: Cell) {
        if let Some(rows) = self.0.get_mut(&tile_of(c)) {
            rows[(c.1 & 63) as usize] &= !(1 << (c.0 & 63));
        }
    }

    /// The rows of `t` in `u` without the cells of this set.
    fn left_in(&self, u: &Universe, t: TileCoord) -> Rows {
        let mut rows = u.tile(t).copied().unwrap_or(EMPTY);
        if let Some(mine) = self.0.get(&t) {
            for (row, mine) in rows.iter_mut().zip(mine) {
                *row &= !mine;
            }
        }
        rows
    }
}

/// Classifies the live cells of one run, tick by tick.
#[derive(Clone)]
pub struct Classifier {
    /// Tracked objects by id; ids grow in creation order.
    objects: BTreeMap<u64, Object>,
    /// The objects shaped like ships, confirmed or not, so that judging them
    /// does not mean going through everything else.
    ships: BTreeSet<u64>,
    /// Cell → id of the object owning it. Only looked up, never iterated.
    owner: FxHashMap<Cell, u64>,
    /// The cells in `owner`.
    owned: CellSet,
    /// The cells of the objects the observer no longer sees.
    settled_cells: CellSet,
    /// Tile → still lifes with a cell within two cells of it. Only looked up.
    still_near: FxHashMap<TileCoord, Vec<u64>>,
    /// The same for oscillators, in any of their phases.
    osc_near: FxHashMap<TileCoord, Vec<u64>>,
    /// What the quiet tiles do, so that objects among them can sleep.
    records: Recordings,
    /// Tiles without a recording that an awake settled object would need.
    wanted: BTreeSet<TileCoord>,
    /// Objects that may fall asleep at the end of this `observe`.
    drowsy: BTreeSet<u64>,
    /// False only in tests, to compare with a run where nothing sleeps.
    sleeping: bool,
    /// The generation of the last `observe`.
    generation: u64,
    /// Tiles that may hold cells the observer sees, the loose ones among them.
    dirty: BTreeSet<TileCoord>,
    /// Tiles where an object was destroyed since masks were last tried.
    broken: BTreeSet<TileCoord>,
    /// Masks are tried everywhere next time.
    try_all: bool,
    index: PatternIndex,
    observer: Observer,
    /// Every pattern tracked in this run. Only looked up.
    patterns: FxHashMap<PatternKey, Arc<Periodic>>,
    counts: Counts,
    loose: u64,
    next_id: u64,
    /// False until the first `observe`.
    started: bool,
    evicted: BTreeMap<PatternKey, u64>,
    /// Objects confirmed so far, whatever became of them.
    detected: Census,
    /// Cells the evicted ships had when they were removed.
    evicted_cells: u64,
    evict_delay: u32,
    /// Every object shaped like a ship is confirmed and safe, as of the last
    /// `observe` and on the plane it left.
    ships_safe: bool,
}

impl Classifier {
    /// `evict_delay` is the wait before a safe ship is evicted; `u32::MAX`
    /// disables eviction.
    pub fn new(index: PatternIndex, evict_delay: u32) -> Self {
        Self::with_evicted(index, evict_delay, BTreeMap::new(), 0)
    }

    /// Like [`Classifier::new`], for a run whose earlier classifiers already
    /// evicted ships: `evicted` and `evicted_cells` (their frozen cell count)
    /// count from the start, as [`Classifier::into_parts`] returned them.
    pub fn with_evicted(
        index: PatternIndex,
        evict_delay: u32,
        evicted: BTreeMap<PatternKey, u64>,
        evicted_cells: u64,
    ) -> Self {
        Classifier {
            objects: BTreeMap::new(),
            ships: BTreeSet::new(),
            owner: FxHashMap::default(),
            owned: CellSet::default(),
            settled_cells: CellSet::default(),
            still_near: FxHashMap::default(),
            osc_near: FxHashMap::default(),
            records: Recordings::default(),
            wanted: BTreeSet::new(),
            drowsy: BTreeSet::new(),
            sleeping: true,
            generation: 0,
            dirty: BTreeSet::new(),
            broken: BTreeSet::new(),
            try_all: true,
            index,
            observer: Observer::default(),
            patterns: FxHashMap::default(),
            counts: Counts::default(),
            loose: 0,
            next_id: 0,
            started: false,
            detected: evicted.clone(),
            evicted,
            evicted_cells,
            evict_delay,
            ships_safe: true,
        }
    }

    /// The index, with the patterns found in this run.
    pub fn into_index(self) -> PatternIndex {
        self.index
    }

    /// The index, the evicted ships by pattern and their frozen cell count.
    pub fn into_parts(self) -> (PatternIndex, BTreeMap<PatternKey, u64>, u64) {
        (self.index, self.evicted, self.evicted_cells)
    }

    /// Call once for the current generation, then after every
    /// [`Universe::step`]. May remove evicted ships from `u` (Task 7).
    pub fn observe(&mut self, u: &mut Universe) {
        self.generation = u.generation();
        if self.started {
            self.check_records(u);
            // A tile that still follows its recording has nothing to look at.
            let records = &self.records;
            let changed = u.changed_tiles().iter().copied();
            self.dirty
                .extend(changed.filter(|&t| !records.is_recorded(t)));
            self.verify(u);
        } else {
            // `changed_tiles` says nothing about cells set before the first
            // step, so everything alive starts loose.
            self.started = true;
            if let Some(all) = u.bounds() {
                self.dirty.extend(u.tiles_in(all));
            }
        }
        self.match_known(u);
        self.find_unknown(u);
        self.record_detected();
        self.evict(u);
        if self.sleeping {
            self.record_tiles(u);
            self.fall_asleep();
        }
        self.update_counts(u);
    }

    /// True if every area with loose cells repeats, as of the last `observe`:
    /// what is loose may soon be found to be a pattern.
    pub fn loose_repeats(&self) -> bool {
        self.observer.all_repeat()
    }

    /// The category a live cell is drawn in.
    pub fn category_at(&self, c: Cell) -> Category {
        self.owner_of(c)
            .map_or(Category::Other, |id| self.objects[&id].category())
    }

    /// The object owning live cell `c`, as of the last `observe`. In a
    /// recorded tile the recording knows, sleeping owners included.
    fn owner_of(&self, c: Cell) -> Option<u64> {
        match self.records.get(tile_of(c)) {
            Some(recorded) => recorded.owner(self.generation, c),
            None => self.owner.get(&c).copied(),
        }
    }

    /// The live cells of tile `t` that no object owns, as of the last
    /// `observe`. A recorded tile has none.
    pub fn loose_rows(&self, u: &Universe, t: TileCoord) -> [u64; 64] {
        if self.records.is_recorded(t) {
            EMPTY
        } else {
            self.owned.left_in(u, t)
        }
    }

    /// Cells by category, as of the last `observe`. Evicted ships still count,
    /// as ship cells, so the total is the population plus their cells.
    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// Live cells owned by no object, as of the last `observe`.
    pub fn loose_count(&self) -> u64 {
        self.loose
    }

    /// The number of sleeping objects, as of the last `observe`.
    pub fn asleep_count(&self) -> usize {
        self.objects.values().filter(|o| o.asleep).count()
    }

    /// Tracked objects in creation order.
    pub fn objects(&self) -> impl Iterator<Item = &Object> {
        self.objects.values()
    }

    /// Objects whose boundary contains `c`.
    pub fn objects_at(&self, c: Cell) -> Vec<&Object> {
        self.objects
            .values()
            .filter(|o| o.boundary().contains(c))
            .collect()
    }

    /// Confirmed objects and evicted ships, by pattern.
    pub fn census(&self) -> Census {
        let mut census = self.evicted.clone();
        for o in self.objects.values().filter(|o| o.confirmed()) {
            *census.entry(o.pattern.key.clone()).or_default() += 1;
        }
        census
    }

    /// Every pattern confirmed so far, by kind, destroyed ones and evicted
    /// ships included. One that formed again after it was destroyed counts
    /// again.
    pub fn detected(&self) -> &Census {
        &self.detected
    }

    pub fn evicted(&self) -> &BTreeMap<PatternKey, u64> {
        &self.evicted
    }

    /// True if `id` is a ship that nothing on the plane can reach.
    pub fn ship_is_safe(&self, id: u64, u: &Universe) -> bool {
        let ship = self.objects.get(&id).filter(|o| o.is_confirmed_ship());
        ship.is_some_and(|o| Frontier::new(self, u).is_safe(o))
    }

    /// True if every object shaped like a ship is safe; one not yet confirmed
    /// does not count as safe.
    pub fn all_ships_safe(&self, u: &Universe) -> bool {
        let frontier = Frontier::new(self, u);
        self.ship_objects()
            .all(|o| o.confirmed() && frontier.is_safe(o))
    }

    /// The stop rule (spec §8), as of the last `observe`: true if nothing is
    /// alive, or if there are no loose cells, every object is confirmed,
    /// every ship is safe, and every two neighbouring non-ships of different
    /// periods have been seen together through all their phase combinations.
    pub fn settled(&self) -> bool {
        if self.loose > 0 {
            return false;
        }
        self.objects.is_empty()
            || (self.ships_safe
                && self.objects.values().all(Object::confirmed)
                && self.phases_seen())
    }

    /// No two non-ships of different periods whose boundaries, each grown by
    /// one cell, meet are younger than the lcm of their periods. A pair can
    /// only fail while one of them is younger than its period times
    /// [`PERIOD_LIMIT`], so only those objects are scanned against the rest.
    fn phases_seen(&self) -> bool {
        let fixed: Vec<(&Object, Rect)> = self
            .objects
            .values()
            .filter(|o| o.pattern.category() != Category::Ship)
            .map(|o| (o, o.boundary().expand(1)))
            .collect();
        let young = fixed
            .iter()
            .filter(|(o, _)| o.age < u64::from(o.pattern.period * PERIOD_LIMIT));
        for (a, box_a) in young {
            for (b, box_b) in &fixed {
                let (pa, pb) = (a.pattern.period, b.pattern.period);
                if pa != pb && a.age.min(b.age) < lcm(pa, pb) && box_a.intersects(box_b) {
                    return false;
                }
            }
        }
        true
    }

    /// Any pattern tracked in this run.
    pub fn pattern(&self, key: &PatternKey) -> Option<Arc<Periodic>> {
        self.patterns.get(key).cloned()
    }

    /// Drops the recordings their tiles no longer follow, which wakes the
    /// objects around them in time to be verified.
    fn check_records(&mut self, u: &Universe) {
        let at = self.generation;
        let records = &self.records;
        let differs = |t: &TileCoord| records.get(*t).is_some_and(|r| !r.matches(at, u.tile(*t)));
        // A recording of a single step can only stop fitting a changed tile.
        let mut dropped: Vec<TileCoord> = records.cycling().filter(differs).collect();
        dropped.extend(u.changed_tiles().iter().copied().filter(differs));
        dropped.sort_unstable();
        dropped.dedup();
        for t in dropped {
            self.drop_record(t);
        }
    }

    /// Drops the recording of `t`, if it has one, and wakes every object
    /// with `t` in its zone: nothing proves any more that they stand.
    fn drop_record(&mut self, t: TileCoord) {
        if !self.records.drop(t) {
            return;
        }
        let near = |ids: &FxHashMap<TileCoord, Vec<u64>>| ids.get(&t).cloned().unwrap_or_default();
        let mut ids = near(&self.still_near);
        ids.extend(near(&self.osc_near));
        ids.sort_unstable();
        if !ids.is_empty() {
            self.wanted.insert(t);
        }
        for id in ids {
            let Some(o) = self.objects.get_mut(&id) else {
                continue;
            };
            if !std::mem::take(&mut o.asleep) || o.is_still() {
                continue;
            }
            for c in o.cells() {
                self.owner.insert(c, id);
                self.owned.insert(c);
                self.settled_cells.insert(c);
            }
        }
    }

    /// Asks for recordings of the tiles of object `id`'s zone that have none.
    /// Once is enough for as long as it lives: a tile stops being wanted only
    /// when it is recorded, and a recording dropped near it is wanted again.
    fn want_zone(&mut self, id: u64) {
        let o = self
            .objects
            .get_mut(&id)
            .expect("an object that wants its zone");
        o.zone_asked = true;
        for t in o.halo_tiles() {
            if !self.records.is_recorded(t) {
                self.wanted.insert(t);
            }
        }
    }

    /// The owner of every live cell of tile `t`, or `None` if the tile is
    /// not quiet: a cell is loose or belongs to a ship.
    fn owners_in(&self, u: &Universe, t: TileCoord) -> Option<Owners> {
        let mut owners = Owners::new();
        let mut last = None;
        for (y, &row) in u.tile(t).into_iter().flatten().enumerate() {
            let mut bits = row;
            while bits != 0 {
                let x = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let cell = ((t.0 << 6) + x as i32, (t.1 << 6) + y as i32);
                let id = *self.owner.get(&cell)?;
                if last != Some(id) {
                    last = Some(id);
                    if self.objects[&id].pattern.category() == Category::Ship {
                        return None;
                    }
                }
                owners.push(((y * 64 + x) as u16, id));
            }
        }
        Some(owners)
    }

    /// Adds this step to the recording of every wanted tile that is quiet:
    /// all its live cells belong to settled objects that are not ships.
    fn record_tiles(&mut self, u: &Universe) {
        let tiles: Vec<TileCoord> = self.wanted.iter().copied().collect();
        for t in tiles {
            // A dirty tile holds cells the observer still sees.
            let quiet = !self.dirty.contains(&t) && self.settled_cells.left_in(u, t) == EMPTY;
            let Some(owners) = quiet.then(|| self.owners_in(u, t)).flatten() else {
                self.records.restart(t);
                continue;
            };
            let objects = &self.objects;
            let period_of = |id: u64| objects[&id].pattern.period;
            if !self
                .records
                .record(t, self.generation, u.tile(t), owners, &period_of)
            {
                continue;
            }
            self.wanted.remove(&t);
            self.dirty.remove(&t);
            for near in [&self.still_near, &self.osc_near] {
                self.drowsy.extend(near.get(&t).into_iter().flatten());
            }
        }
    }

    /// Puts to sleep the drowsy objects whose zones are recorded and have
    /// been seen, with the object awake, through every combination of the
    /// tiles' phases and every change from one to the next.
    fn fall_asleep(&mut self) {
        let ids: Vec<u64> = self.drowsy.iter().copied().collect();
        for id in ids {
            let Some(ready) = self.ready_to_sleep(id) else {
                // It cannot sleep as things are; a new recording asks again.
                self.drowsy.remove(&id);
                continue;
            };
            if !ready {
                continue;
            }
            self.drowsy.remove(&id);
            let o = self.objects.get_mut(&id).expect("a drowsy object");
            o.asleep = true;
            if !o.is_still() {
                for c in o.cells() {
                    self.owner.remove(&c);
                    self.owned.remove(c);
                    self.settled_cells.remove(c);
                }
            }
        }
    }

    /// Whether object `id` may fall asleep now; `None` if it cannot until
    /// something else changes.
    fn ready_to_sleep(&self, id: u64) -> Option<bool> {
        let o = self.objects.get(&id)?;
        if o.asleep || !o.is_settled() || o.pattern.category() == Category::Ship {
            return None;
        }
        let (mut joint, mut newest) = (1, 0);
        for t in o.halo_tiles() {
            let recorded = self.records.get(t)?;
            joint = lcm(joint as u32, recorded.period());
            if joint > u64::from(PERIOD_LIMIT) {
                return None;
            }
            newest = newest.max(recorded.t0());
        }
        Some(self.generation - newest >= joint)
    }

    /// Ages every object and destroys the ones that no longer stand as their
    /// pattern predicts. All are judged on the same plane, whatever becomes of
    /// the others. Sleeping objects are only aged: they stand.
    fn verify(&mut self, u: &Universe) {
        let get = u.getter();
        let near = |t| self.still_near.get(t).into_iter().flatten().copied();
        let mut woken: Vec<u64> = u.changed_tiles().iter().flat_map(near).collect();
        woken.sort_unstable();
        woken.dedup();
        // Goes through the objects in the order of their ids.
        let mut woken = woken.into_iter().peekable();

        let mut moved: Vec<u64> = Vec::new();
        let mut failed: Vec<u64> = Vec::new();
        let mut settled: Vec<u64> = Vec::new();
        let mut zone_stills: Vec<u64> = Vec::new();
        for o in self.objects.values_mut() {
            let wakes = woken.next_if_eq(&o.id).is_some();
            if o.asleep {
                o.age += 1;
                o.tracked += 1;
                continue;
            }
            let still = o.is_still();
            if !still {
                for c in o.cells() {
                    self.owner.remove(&c);
                    self.owned.remove(c);
                    if o.is_settled() {
                        self.settled_cells.remove(c);
                    }
                }
            }
            o.age += 1;
            o.tracked += 1;
            // A still life that has stood and has no changed cell in its
            // reach stands as it did: its mask reads nothing outside it. A
            // changed cell in its reach lies in one of its halo tiles, so only
            // a tile-woken one, awake, is looked at cell by cell.
            if !still || (wakes && (!o.stood || changed_in_reach(o, u))) {
                if !o.stands(u, &get) {
                    failed.push(o.id);
                    continue;
                }
                o.stood = true;
            }
            if !still {
                moved.push(o.id);
            }
            if o.tracked == SETTLED_AFTER {
                settled.push(o.id);
            } else if still && wakes && o.is_settled() && !o.zone_asked {
                // Checked or not, it asks for its zone.
                zone_stills.push(o.id);
            }
        }
        // The old cells of all moving objects are out before the new ones of
        // any come in.
        for id in moved {
            let o = &self.objects[&id];
            for c in o.cells() {
                self.owner.insert(c, id);
                self.owned.insert(c);
                if o.is_settled() {
                    self.settled_cells.insert(c);
                }
            }
        }
        for id in settled {
            let o = &self.objects[&id];
            for c in o.cells() {
                self.settled_cells.insert(c);
            }
            for a in o.areas() {
                self.observer.forget(a);
            }
            if !self.sleeping || o.pattern.category() == Category::Ship {
                continue;
            }
            // From now on it could sleep. An oscillator costs a check on
            // every step, so its zone is worth recording; a still life only
            // where something keeps changing next to it (below).
            self.drowsy.insert(id);
            if !o.is_still() {
                self.want_zone(id);
            }
        }
        if self.sleeping {
            for id in zone_stills {
                self.want_zone(id);
            }
        }
        for id in failed {
            self.destroy(id);
        }
    }

    /// The ids, sorted and without repeats, of the still lifes with a cell
    /// changed by the last step inside `boundary().expand(2)`, as far as
    /// their masks reach. Only for tests: it puts [`changed_in_reach`], which
    /// `verify` asks of single awake still lifes, to every one near a change.
    #[cfg(test)]
    fn woken_stills(&self, u: &Universe) -> Vec<u64> {
        let near = |t| self.still_near.get(t).into_iter().flatten().copied();
        let mut woken: Vec<u64> = u
            .changed_tiles()
            .iter()
            .flat_map(near)
            .filter(|id| changed_in_reach(&self.objects[id], u))
            .collect();
        woken.sort_unstable();
        woken.dedup();
        woken
    }

    /// Tracks the known patterns among the loose cells. Where several fit, the
    /// one with more cells wins, then the first by its cells, so that nothing
    /// depends on how the index came about.
    fn match_known(&mut self, u: &Universe) {
        let everywhere = std::mem::take(&mut self.try_all);
        let broken = std::mem::take(&mut self.broken);
        let hot: FxHashSet<TileCoord> = u.changed_tiles().iter().chain(&broken).copied().collect();
        let get = u.getter();
        let mut matches = Vec::new();
        for &t in &self.dirty {
            let near = || (-1..=1).any(|dy| (-1..=1).any(|dx| hot.contains(&(t.0 + dx, t.1 + dy))));
            if !everywhere && !near() {
                continue;
            }
            let loose = self.loose_rows(u, t);
            if loose == EMPTY {
                continue;
            }
            let near = Surroundings::new(u, t);
            for c in cells_of(t, &near.first_cells(&loose)) {
                for m in self.index.matches_in(c, |c| near.around(c), &get) {
                    matches.push((m.cells(), m));
                }
            }
        }
        matches.sort_by(|(a, _), (b, _)| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        for (cells, m) in matches {
            if cells.iter().all(|&c| self.owner_of(c).is_none()) {
                // A mask that fits also stands.
                self.track(m.known, m.phase, m.anchor, 0, true);
            }
        }
    }

    /// Shows the observer the loose cells and tracks the patterns it finds.
    fn find_unknown(&mut self, u: &Universe) {
        let mut areas: BTreeMap<AreaCoord, AreaBits> = BTreeMap::new();
        let (owned, settled, records) = (&self.owned, &self.settled_cells, &self.records);
        self.dirty.retain(|&t| {
            // A recorded tile can get here when an object destroyed on this
            // step was due to enter it. Nothing in it is to be seen, and the
            // tables do not hold its sleeping oscillators.
            if records.is_recorded(t) {
                return false;
            }
            let seen = settled.left_in(u, t);
            if seen == EMPTY {
                return false;
            }
            let loose = owned.left_in(u, t);
            for i in 0..16 {
                let a = ((t.0 << 2) + (i & 3), (t.1 << 2) + (i >> 2));
                if area_bits(&seen, a) != [0; 16] {
                    areas.insert(a, area_bits(&loose, a));
                }
            }
            true
        });
        let found = self.observer.observe(&areas, &|a| {
            let t = (a.0 >> 2, a.1 >> 2);
            if records.is_recorded(t) {
                // All its cells belong to objects the observer no longer sees.
                return [0; 16];
            }
            let mut bits = u.tile(t).map_or([0; 16], |rows| area_bits(rows, a));
            if let Some(rows) = settled.0.get(&t) {
                let hidden = area_bits(rows, a);
                for (row, hidden) in bits.iter_mut().zip(hidden) {
                    *row &= !hidden;
                }
            }
            bits
        });
        let known_before = self.index.len();
        for phases in found {
            for c in &phases[0] {
                if let Some(id) = self.owner_of(*c) {
                    self.destroy(id);
                }
            }
            let b = bbox(&phases[0]).expect("a pattern has live cells");
            let age = phases.len() as u64;
            let phases = phases
                .iter()
                .map(|cells| translate(cells, (-b.x0, -b.y0)))
                .collect();
            let known = self.index.add_found(Periodic::from_phases(phases, 0, 0));
            // The observer found it; no mask was tried.
            self.track(known, 0, (b.x0, b.y0), age, false);
        }
        // Copies that have not changed lately are matched next time.
        self.try_all = self.index.len() > known_before;
    }

    /// Starts tracking a pattern whose `phases[phase]`, moved by `anchor`, is on
    /// the plane now and which has lived for `age` ticks: 0, or for a pattern
    /// that stays in place whole periods. Its cells must be loose. `stood`:
    /// its mask is known to fit now.
    fn track(&mut self, known: Arc<Known>, phase: u32, anchor: Cell, age: u64, stood: bool) {
        let id = self.next_id;
        self.next_id += 1;
        let pattern = Arc::clone(&known.pattern);
        if !self.patterns.contains_key(&pattern.key) {
            self.patterns
                .insert(pattern.key.clone(), Arc::clone(&pattern));
        }
        let o = Object {
            id,
            pattern,
            anchor,
            age,
            known,
            phase,
            tracked: 0,
            counted: false,
            safe_for: None,
            asleep: false,
            stood,
            zone_asked: false,
        };
        for c in o.cells() {
            self.owner.insert(c, id);
            self.owned.insert(c);
            // Its cells were loose, so no recording holds them; one in
            // progress would go on without their new owner.
            self.drop_record(tile_of(c));
            self.records.restart(tile_of(c));
        }
        let near = match o.pattern.category() {
            Category::Still => Some(&mut self.still_near),
            Category::Oscillator => Some(&mut self.osc_near),
            _ => {
                self.ships.insert(id);
                None
            }
        };
        if let Some(near) = near {
            for t in o.halo_tiles() {
                near.entry(t).or_default().push(id);
            }
        }
        self.objects.insert(id, o);
    }

    /// Stops tracking an object; those of its cells that are alive are loose.
    fn destroy(&mut self, id: u64) {
        let Some(o) = self.objects.remove(&id) else {
            return;
        };
        self.drowsy.remove(&id);
        self.ships.remove(&id);
        for t in o.halo_tiles() {
            // A recording that names it as an owner is over, which wakes its
            // neighbours; they stood on this step, so they need no check.
            let owns = |r: &Recorded| r.ids().binary_search(&id).is_ok();
            if self.records.get(t).is_some_and(owns) {
                self.drop_record(t);
            } else if !self.records.is_recorded(t) {
                self.records.restart(t);
            }
        }
        self.forget_near(&o);
        if o.is_settled() {
            for a in o.areas() {
                self.observer.forget(a);
            }
        }
        for c in o.cells() {
            // A moving object that failed is already out of `owner`, and where
            // it should be now there may be another one.
            if self.owner.get(&c) == Some(&id) {
                self.owner.remove(&c);
                self.owned.remove(c);
                self.settled_cells.remove(c);
            }
            self.dirty.insert(tile_of(c));
            self.broken.insert(tile_of(c));
        }
    }

    /// Takes a destroyed still life or oscillator out of the lists of the
    /// objects near each tile.
    fn forget_near(&mut self, o: &Object) {
        let near = match o.pattern.category() {
            Category::Still => &mut self.still_near,
            Category::Oscillator => &mut self.osc_near,
            _ => return,
        };
        for t in o.halo_tiles() {
            if let Some(ids) = near.get_mut(&t) {
                ids.retain(|&i| i != o.id);
                if ids.is_empty() {
                    near.remove(&t);
                }
            }
        }
    }

    /// Counts the objects confirmed since the last `observe`.
    fn record_detected(&mut self) {
        for o in self.objects.values_mut() {
            if !o.counted && o.confirmed() {
                o.counted = true;
                *self.detected.entry(o.pattern.key.clone()).or_default() += 1;
            }
        }
    }

    /// Marks the safe ships, removes the ones that have been safe for
    /// `evict_delay` `observe` calls after the one that found them safe
    /// (none if eviction is disabled), and records whether every ship left
    /// is safe.
    fn evict(&mut self, u: &mut Universe) {
        let safe = self.safe_ships(u, |_| true);
        for id in &self.ships {
            let o = self.objects.get_mut(id).expect("a ship");
            o.safe_for = safe
                .contains(id)
                .then(|| o.safe_for.map_or(0, |n| n.saturating_add(1)));
        }
        // An eviction can only free other ships, so just the ones not yet
        // safe are tested again.
        while self.evict_delay != u32::MAX && self.remove_waited(u) {
            for id in self.safe_ships(u, |o| o.safe_for.is_none()) {
                let o = self.objects.get_mut(&id).expect("a tested ship");
                o.safe_for = Some(0);
            }
        }
        // Only confirmed ships are ever marked safe.
        let all_safe = self.ship_objects().all(|o| o.safe_for.is_some());
        self.ships_safe = all_safe;
    }

    /// The objects shaped like ships, in the order of their ids.
    fn ship_objects(&self) -> impl Iterator<Item = &Object> {
        self.ships.iter().map(|id| &self.objects[id])
    }

    /// The safe ships among those `test` picks, all judged on the same plane.
    fn safe_ships(&self, u: &Universe, test: impl Fn(&Object) -> bool) -> BTreeSet<u64> {
        let frontier = Frontier::new(self, u);
        self.ship_objects()
            .filter(|o| o.is_confirmed_ship() && test(o) && frontier.is_safe(o))
            .map(|o| o.id)
            .collect()
    }

    /// Evicts every ship whose wait is over; true if there was one.
    fn remove_waited(&mut self, u: &mut Universe) -> bool {
        let delay = self.evict_delay;
        let waited: Vec<u64> = self
            .ship_objects()
            .filter(|o| o.safe_for.is_some_and(|n| n >= delay))
            .map(|o| o.id)
            .collect();
        for &id in &waited {
            self.ships.remove(&id);
            let o = self.objects.remove(&id).expect("a waiting ship");
            let cells = o.cells();
            for &c in &cells {
                self.owner.remove(&c);
                self.owned.remove(c);
                self.settled_cells.remove(c);
            }
            u.remove(&cells);
            // It has not died, so what it came from has not come to an end.
            for a in o.areas() {
                self.observer.forget(a);
            }
            self.evicted_cells += cells.len() as u64;
            *self.evicted.entry(o.pattern.key.clone()).or_default() += 1;
        }
        !waited.is_empty()
    }

    /// Counts the cells of every category.
    fn update_counts(&mut self, u: &Universe) {
        let mut counts = Counts::default();
        // Sleeping oscillators own their cells without being in `owner`.
        let mut asleep = 0;
        for o in self.objects.values() {
            counts.add(o.category(), o.population());
            if o.asleep && !o.is_still() {
                asleep += o.population();
            }
        }
        self.loose = u.population() - self.owner.len() as u64 - asleep;
        counts.other += self.loose;
        counts.ship += self.evicted_cells;
        self.counts = counts;
    }
}

/// The velocity of a ship: its displacement over one period.
#[derive(Clone, Copy)]
struct Velocity {
    dx: i32,
    dy: i32,
    period: i32,
}

impl Velocity {
    fn of(p: &Periodic) -> Self {
        Velocity {
            dx: p.dx,
            dy: p.dy,
            period: p.period as i32,
        }
    }

    fn same(self, o: Velocity) -> bool {
        self.dx * o.period == o.dx * self.period && self.dy * o.period == o.dy * self.period
    }
}

/// The confirmed ships sharing a velocity, as far as they reach in each of
/// [`DIRECTIONS`].
struct Fleet {
    velocity: Velocity,
    max: [i32; 8],
}

/// How far the live cells reach, for testing ships against one state of the
/// plane. Cells of no confirmed ship are scanned at most once per direction.
struct Frontier<'a> {
    classifier: &'a Classifier,
    u: &'a Universe,
    /// Over the live cells belonging to no confirmed ship.
    rest: [OnceCell<Option<i32>>; 8],
    fleets: Vec<Fleet>,
}

impl<'a> Frontier<'a> {
    fn new(classifier: &'a Classifier, u: &'a Universe) -> Self {
        let mut fleets: Vec<Fleet> = Vec::new();
        for o in classifier.ship_objects() {
            if !o.is_confirmed_ship() {
                continue;
            }
            let velocity = Velocity::of(&o.pattern);
            let i = fleets
                .iter()
                .position(|f| f.velocity.same(velocity))
                .unwrap_or_else(|| {
                    fleets.push(Fleet {
                        velocity,
                        max: [i32::MIN; 8],
                    });
                    fleets.len() - 1
                });
            for (max, (_, reach)) in fleets[i].max.iter_mut().zip(o.extents(0)) {
                *max = (*max).max(reach);
            }
        }
        Frontier {
            classifier,
            u,
            rest: Default::default(),
            fleets,
        }
    }

    /// The safety test for a confirmed ship. Ships of its own velocity, itself
    /// among them, do not count against it.
    fn is_safe(&self, ship: &Object) -> bool {
        let velocity = Velocity::of(&ship.pattern);
        let upcoming: Vec<Extents> = (0..u64::from(ship.pattern.period))
            .map(|k| ship.extents(k))
            .collect();
        is_safe_extents(&upcoming, (velocity.dx, velocity.dy), &|dir| {
            let i = DIRECTIONS
                .iter()
                .position(|&d| d == dir)
                .expect("one of the eight directions");
            let rest = *self.rest[i].get_or_init(|| self.rest_border(i));
            self.fleets
                .iter()
                .filter(|f| !f.velocity.same(velocity))
                .map(|f| f.max[i])
                .chain(rest)
                .max()
        })
    }

    /// How far the live cells belonging to no confirmed ship reach along
    /// `DIRECTIONS[i]`. Tiles are tried farthest first, as far as one could
    /// still hold the farthest cell; a recorded tile, which holds no ship,
    /// knows its own reach.
    fn rest_border(&self, i: usize) -> Option<i32> {
        let (c, dir) = (self.classifier, DIRECTIONS[i]);
        // The best any cell of a tile could reach: its most favourable corner.
        let reach = |d: i32| if d > 0 { d * 63 } else { 0 };
        let mut order: Vec<(i32, TileCoord)> = self
            .u
            .tile_coords()
            .map(|t| {
                let bound = project((t.0 << 6, t.1 << 6), dir) + reach(dir.0) + reach(dir.1);
                (bound, t)
            })
            .collect();
        order.sort_unstable_by(|a, b| b.cmp(a));

        let mut best = None;
        for (bound, t) in order {
            if best.is_some_and(|b| bound <= b) {
                break;
            }
            let here = match c.records.get(t) {
                Some(recorded) => recorded.border(c.generation, t)[i],
                None => {
                    let rows = self.u.tile(t).expect("a tile with live cells");
                    let ship = |cell: &Cell| {
                        let owner = c.owner.get(cell);
                        owner.is_some_and(|id| c.objects[id].is_confirmed_ship())
                    };
                    let rest = cells_of(t, rows).into_iter().filter(|cell| !ship(cell));
                    rest.map(|cell| project(cell, dir)).max()
                }
            };
            best = best.max(here);
        }
        best
    }
}

/// The tile holding a cell (see [`TileCoord`]).
fn tile_of((x, y): Cell) -> TileCoord {
    (x >> 6, y >> 6)
}

/// Whether the last step of `u` flipped a cell inside
/// `o.boundary().expand(2)`, as far as its mask reaches.
fn changed_in_reach(o: &Object, u: &Universe) -> bool {
    let b = o.boundary().expand(2);
    let (changed, rows) = (u.changed_tiles(), u.changed_rows());
    let (t0, t1) = (tile_of((b.x0, b.y0)), tile_of((b.x1, b.y1)));
    (t0.1..=t1.1).any(|ty| {
        (t0.0..=t1.0).any(|tx| {
            let Ok(i) = changed.binary_search(&(tx, ty)) else {
                return false;
            };
            // The reach, clipped to the tile, in its own coordinates.
            let (left, top) = (tx * 64, ty * 64);
            let (x0, x1) = ((b.x0 - left).max(0), (b.x1 - left).min(63));
            let (y0, y1) = ((b.y0 - top).max(0), (b.y1 - top).min(63));
            let columns = (u64::MAX >> (63 - (x1 - x0))) << x0;
            rows[i][y0 as usize..=y1 as usize]
                .iter()
                .any(|r| r & columns != 0)
        })
    })
}

/// The cells set in the rows of tile `t`.
fn cells_of(t: TileCoord, rows: &Rows) -> Vec<Cell> {
    let mut cells = Vec::new();
    for (y, &row) in (t.1 << 6..).zip(rows) {
        let mut bits = row;
        while bits != 0 {
            cells.push(((t.0 << 6) + bits.trailing_zeros() as i32, y));
            bits &= bits - 1;
        }
    }
    cells
}

/// The part of the rows of its tile that area `a` covers.
fn area_bits(rows: &Rows, a: AreaCoord) -> AreaBits {
    let (column, row) = ((a.0 & 3) * 16, (a.1 & 3) as usize * 16);
    std::array::from_fn(|y| (rows[row + y] >> column) as u16)
}

/// The live cells of a tile with those around it: rows -8 to 71 of the tile,
/// each from column -32 (bit 0) to 95.
struct Surroundings {
    tile: TileCoord,
    rows: [u128; 64 + 2 * Surroundings::ROWS],
}

impl Surroundings {
    /// Rows kept above and below the tile.
    const ROWS: usize = 8;
    /// Columns kept on either side.
    const COLUMNS: i32 = 32;

    fn new(u: &Universe, t: TileCoord) -> Self {
        let mut rows = [0; 64 + 2 * Self::ROWS];
        let parts = [
            (-1, 64 - Self::ROWS..64, 0),
            (0, 0..64, Self::ROWS),
            (1, 0..Self::ROWS, 64 + Self::ROWS),
        ];
        for (dy, from, to) in parts {
            let [west, here, east] =
                [-1, 0, 1].map(|dx| u.tile((t.0 + dx, t.1 + dy)).unwrap_or(&EMPTY));
            for (y, row) in from.zip(&mut rows[to..]) {
                *row = u128::from(west[y] >> 32)
                    | u128::from(here[y]) << 32
                    | u128::from(east[y]) << 96;
            }
        }
        Surroundings { tile: t, rows }
    }

    /// The live neighbours of a cell near the tile, row by row from the
    /// north-west, as [`PatternIndex::matches_in`] wants them.
    fn around(&self, (x, y): Cell) -> u8 {
        let column = x - (self.tile.0 << 6) + Self::COLUMNS - 1;
        let row = (y - (self.tile.1 << 6)) as isize + Self::ROWS as isize;
        let three = |row: isize| (self.rows[row as usize] >> column) as u8 & 7;
        let beside = three(row);
        three(row - 1) | (beside & 1) << 3 | (beside >> 2) << 4 | three(row + 1) << 5
    }

    /// Those of the given cells of the tile that can be the first cell of a
    /// pattern: nothing is alive to the west, north-west, south-west or north.
    fn first_cells(&self, cells: &Rows) -> Rows {
        std::array::from_fn(|y| {
            let [above, here, below] = [0, 1, 2].map(|i| self.rows[y + Self::ROWS - 1 + i]);
            let before = (above | here | below) << 1 | above;
            cells[y] & !((before >> Self::COLUMNS) as u64)
        })
    }
}

// A walk goes less than that far from its first cell, and reads one further.
const _: () = assert!(WALK_CELLS <= Surroundings::ROWS);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::builtin;
    use crate::pattern::from_key;
    use crate::rle;
    use crate::soup::{SoupKind, SoupSpec, Symmetry, Template, generate};

    const BLOCK: &str = "2o$2o!";
    const LWSS: &str = "bo2bo$o4b$o3bo$4o!";
    /// A glider heading up and to the left.
    const GLIDER_NW: &str = "3o$o$bo!";
    const BLINKER: &str = "3o!";
    const GLIDER: &str = "bo$2bo$3o!";
    const R_PENTOMINO: &str = "b2o$2o$bo!";
    const BI_BLOCK: &str = "2ob2o$2ob2o!";
    const PENTADECATHLON: &str = "2bo4bo2b$2ob4ob2o$2bo4bo!";
    const FIGURE_EIGHT: &str = "3o$3o$3o$3b3o$3b3o$3b3o!";
    const TRAFFIC_LIGHT: &str = "2b3o2b2$o5bo$o5bo$o5bo2$2b3o!";
    const PULSAR: &str = "2b3o3b3o2b2$o4bobo4bo$o4bobo4bo$o4bobo4bo$2b3o3b3o2b2$2b3o3b3o2b$o4bobo4bo$o4bobo4bo$o4bobo4bo2$2b3o3b3o!";

    /// The cells of an RLE pattern with its top-left corner moved to `(x, y)`.
    fn at(text: &str, x: i32, y: i32) -> Vec<Cell> {
        translate(&rle::parse(text).unwrap().cells, (x, y))
    }

    fn key(text: &str) -> PatternKey {
        PatternKey::from_rle(text).unwrap()
    }

    fn soup(m: u32, p: f64, seed: u64) -> Vec<Cell> {
        generate(&SoupSpec {
            kind: SoupKind {
                template: Template::Rect { m, n: m, p },
                symmetry: Symmetry::None,
            },
            seed,
        })
    }

    fn tick(u: &mut Universe, c: &mut Classifier) {
        u.step();
        c.observe(u);
    }

    /// Observes generation 0, then steps and observes `ticks` times.
    fn run(cells: Vec<Cell>, ticks: u32) -> (Universe, Classifier) {
        run_with(builtin(), cells, ticks)
    }

    fn run_with(index: PatternIndex, cells: Vec<Cell>, ticks: u32) -> (Universe, Classifier) {
        let mut u = Universe::from_cells(cells);
        let mut c = Classifier::new(index, u32::MAX);
        c.observe(&mut u);
        for _ in 0..ticks {
            tick(&mut u, &mut c);
        }
        (u, c)
    }

    fn all_are(u: &Universe, c: &Classifier, category: Category) -> bool {
        u.cells().into_iter().all(|x| c.category_at(x) == category)
    }

    #[test]
    fn block_grey_after_one_tick() {
        let (mut u, mut c) = run(at(BLOCK, 0, 0), 0);
        assert!(all_are(&u, &c, Category::Other));
        tick(&mut u, &mut c);
        assert!(all_are(&u, &c, Category::Still));
        assert_eq!(c.counts().still, 4);
    }

    #[test]
    fn blinker_green_after_two_ticks() {
        let (mut u, mut c) = run(at(BLINKER, 0, 0), 1);
        assert!(all_are(&u, &c, Category::Other));
        tick(&mut u, &mut c);
        assert!(all_are(&u, &c, Category::Oscillator));
    }

    #[test]
    fn glider_blue_after_four_ticks() {
        let (mut u, mut c) = run(at(GLIDER, 0, 0), 3);
        assert!(all_are(&u, &c, Category::Other));
        tick(&mut u, &mut c);
        assert!(all_are(&u, &c, Category::Ship));
        assert_eq!(c.counts().ship, 5);
    }

    #[test]
    fn early_block_grey_while_rest_red() {
        let mut cells = at(BLOCK, 40, 40);
        cells.extend(at(R_PENTOMINO, 0, 0));
        let (_, c) = run(cells, 1);
        for x in at(BLOCK, 40, 40) {
            assert_eq!(c.category_at(x), Category::Still);
        }
        assert!(c.counts().other > 0);
    }

    #[test]
    fn pulsar_is_one_object_in_every_phase() {
        let (mut u, mut c) = run(at(PULSAR, 0, 0), 3);
        for _ in 0..3 {
            assert_eq!(c.objects().count(), 1);
            assert!(c.objects().all(|o| o.pattern.period == 3));
            assert!(all_are(&u, &c, Category::Oscillator));
            tick(&mut u, &mut c);
        }
    }

    #[test]
    fn traffic_light_is_four_objects() {
        let (u, c) = run(at(TRAFFIC_LIGHT, 0, 0), 2);
        assert_eq!(c.objects().count(), 4);
        assert!(c.objects().all(|o| o.pattern.key == key(BLINKER)));
        assert!(all_are(&u, &c, Category::Oscillator));
    }

    #[test]
    fn bi_block_is_one_object() {
        let (_, c) = run(at(BI_BLOCK, 0, 0), 1);
        let keys: Vec<usize> = c.objects().map(|o| o.pattern.key.cells().len()).collect();
        assert_eq!(keys, [8]);
    }

    #[test]
    fn disturbed_block_turns_red() {
        let block = at(BLOCK, 0, 0);
        let mut cells = block.clone();
        cells.extend(at(GLIDER, -30, -30));
        let (mut u, mut c) = run(cells, 0);
        let halo = Rect {
            x0: -1,
            y0: -1,
            x1: 2,
            y1: 2,
        };
        loop {
            tick(&mut u, &mut c);
            let generation = u.generation();
            assert!(generation < 300, "the glider never reached the block");
            if generation == 50 {
                for &x in &block {
                    assert_eq!(c.category_at(x), Category::Still);
                }
            }
            let touching = u
                .cells()
                .into_iter()
                .any(|x| halo.contains(x) && !block.contains(&x));
            if touching {
                assert!(generation > 50);
                assert!(all_are(&u, &c, Category::Other), "at {generation}");
                break;
            }
        }
    }

    #[test]
    fn loose_rows_are_the_cells_without_an_owner() {
        let mut cells = at(BLOCK, 0, 0);
        cells.push((10, 7));
        let (u, c) = run(cells, 0);
        let mut lone = EMPTY;
        lone[7] = 1 << 10;
        assert_eq!(c.loose_rows(&u, (0, 0)), lone);
    }

    #[test]
    fn counts_total_equals_population() {
        let (mut u, mut c) = run(soup(32, 0.5, 7), 0);
        for _ in 0..300 {
            assert_eq!(c.counts().total(), u.population(), "at {}", u.generation());
            assert_eq!(c.counts().other, c.loose_count() + unconfirmed(&c));
            tick(&mut u, &mut c);
        }
    }

    fn unconfirmed(c: &Classifier) -> u64 {
        c.objects()
            .filter(|o| !o.confirmed())
            .map(|o| o.cells().len() as u64)
            .sum()
    }

    #[test]
    fn census_counts_confirmed_only() {
        let mut cells = at(BLOCK, 0, 0);
        cells.extend(at(BLOCK, 20, 0));
        cells.extend(at(BLINKER, 0, 20));
        let (mut u, mut c) = run(cells, 1);
        // The blinker is not confirmed yet.
        assert_eq!(c.census(), Census::from([(key(BLOCK), 2)]));
        tick(&mut u, &mut c);
        tick(&mut u, &mut c);
        let expected = Census::from([(key(BLOCK), 2), (key(BLINKER), 1)]);
        assert_eq!(c.census(), expected);
        assert!(c.pattern(&key(BLINKER)).is_some());
        assert!(c.pattern(&key(GLIDER)).is_none());
    }

    #[test]
    fn attach_mid_run() {
        let mut u = Universe::from_cells(soup(32, 0.5, 7));
        for _ in 0..500 {
            u.step();
        }
        let mut c = Classifier::new(builtin(), u32::MAX);
        c.observe(&mut u);
        for _ in 0..10 {
            assert_eq!(c.counts().total(), u.population());
            tick(&mut u, &mut c);
        }
        assert_eq!(c.counts().total(), u.population());
        assert!(c.objects().count() > 0);
    }

    /// An `m`×`n` soup at density 0.5.
    fn strip(m: u32, n: u32, seed: u64) -> Vec<Cell> {
        generate(&SoupSpec {
            kind: SoupKind {
                template: Template::Rect { m, n, p: 0.5 },
                symmetry: Symmetry::None,
            },
            seed,
        })
    }

    /// The same run twice: with sleeping and, as the reference, without.
    struct Twin {
        on: (Universe, Classifier),
        off: (Universe, Classifier),
    }

    impl Twin {
        /// Both observe generation 0 of `cells`; eviction after `delay`.
        fn new(cells: Vec<Cell>, delay: u32) -> Self {
            Self::attach(Universe::from_cells(cells), delay)
        }

        /// Both start watching `u` as it is.
        fn attach(u: Universe, delay: u32) -> Self {
            let mut twin = Twin {
                on: (u.clone(), Classifier::new(builtin(), delay)),
                off: (u, Classifier::new(builtin(), delay)),
            };
            twin.off.1.sleeping = false;
            twin.on.1.observe(&mut twin.on.0);
            twin.off.1.observe(&mut twin.off.0);
            twin.assert_same();
            twin
        }

        /// One step of both, which must then agree on everything.
        fn tick(&mut self) {
            tick(&mut self.on.0, &mut self.on.1);
            tick(&mut self.off.0, &mut self.off.1);
            self.assert_same();
        }

        fn assert_same(&self) {
            let ((u, on), (reference, off)) = (&self.on, &self.off);
            let at = u.generation();
            let cells = u.cells();
            assert_eq!(cells, reference.cells(), "cells at {at}");
            assert_eq!(on.counts(), off.counts(), "counts at {at}");
            assert_eq!(on.loose_count(), off.loose_count(), "loose at {at}");
            assert_eq!(on.loose_repeats(), off.loose_repeats(), "repeats at {at}");
            assert_eq!(on.settled(), off.settled(), "settled at {at}");
            assert_eq!(on.census(), off.census(), "census at {at}");
            assert_eq!(on.detected(), off.detected(), "detected at {at}");
            assert_eq!(on.evicted(), off.evicted(), "evicted at {at}");
            let objects = |c: &Classifier| -> Vec<(u64, Cell, u64, PatternKey)> {
                c.objects()
                    .map(|o| (o.id, o.anchor, o.age, o.pattern.key.clone()))
                    .collect()
            };
            assert_eq!(objects(on), objects(off), "objects at {at}");
            for cell in cells {
                assert_eq!(
                    on.category_at(cell),
                    off.category_at(cell),
                    "{cell:?} at {at}"
                );
            }
            assert_eq!(asleep(off), 0, "the reference sleeps at {at}");
        }

        /// Steps until both are settled, at most `limit` times.
        fn run(&mut self, limit: u64) {
            for _ in 0..limit {
                if self.on.1.settled() {
                    break;
                }
                self.tick();
            }
        }
    }

    /// The number of sleeping objects.
    fn asleep(c: &Classifier) -> usize {
        c.objects().filter(|o| o.asleep).count()
    }

    /// The soups the sleeping and still-life tests run.
    fn soups() -> Vec<Vec<Cell>> {
        let symmetric = generate(&SoupSpec {
            kind: SoupKind {
                template: Template::Rect {
                    m: 48,
                    n: 48,
                    p: 0.5,
                },
                symmetry: Symmetry::Centre,
            },
            seed: 4,
        });
        vec![
            strip(600, 5, 1),
            strip(600, 5, 2),
            strip(600, 5, 3),
            soup(60, 0.5, 1),
            soup(60, 0.5, 2),
            symmetric,
            translate(&strip(600, 5, 1), (-5000, -5000)),
        ]
    }

    #[test]
    fn sleeping_changes_nothing_in_soups() {
        let mut soups = soups();
        for (i, cells) in soups.drain(..).enumerate() {
            let mut twin = Twin::new(cells, 10);
            let mut most = 0;
            for _ in 0..8_000 {
                if twin.on.1.settled() {
                    break;
                }
                twin.tick();
                most = most.max(asleep(&twin.on.1));
            }
            assert!(most > 0, "nothing ever slept in soup {i}");
        }
    }

    /// A census as `fingerprint count` pairs, in key order.
    fn summary(census: &Census) -> String {
        census
            .iter()
            .map(|(k, n)| format!("{} {n}", from_key(k).fingerprint()))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Pins each of `soups()` to what the code did before still lifes were
    /// checked only when a cell in their reach changed: the final
    /// generation, the census and `detected()`.
    #[test]
    fn still_life_checks_change_nothing_in_soups() {
        let expected: [(u64, &str, &str); 7] = [
            (
                2454,
                "cc8414 77, 1f7cec 19, 60e6fb 1, 9184c3 2, fa534f 84, 0e4b52 19, 41cfc8 9, 393980 12, b5ac1e 1, 9e14dc 48, d9f6c4 1",
                "cc8414 516, 1f7cec 68, 60e6fb 8, 9184c3 3, fa534f 539, 0e4b52 94, 41cfc8 18, e98b5c 2, 393980 84, b5ac1e 20, 9e14dc 228, 6383e6 1, d9f6c4 40",
            ),
            (
                4490,
                "cc8414 113, 1f7cec 28, 60e6fb 1, fa534f 113, 0e4b52 18, 41cfc8 14, 491fa8 4, e98b5c 3, 393980 10, b5ac1e 4, 9e14dc 71, d9f6c4 4",
                "cc8414 772, 1f7cec 105, 60e6fb 5, 9184c3 2, fa534f 826, 0e4b52 107, 41cfc8 32, 491fa8 7, e98b5c 12, 65a2d5 1, 7712e0 2, 393980 136, b5ac1e 23, 9e14dc 329, 6383e6 1, 9cc55f 1, d9f6c4 57, ff67cd 2",
            ),
            (
                2240,
                "cc8414 77, 1f7cec 13, 60e6fb 2, c12c54 1, fa534f 87, 0e4b52 15, 41cfc8 6, e98b5c 1, 393980 12, b5ac1e 3, 9e14dc 36, d9f6c4 3",
                "cc8414 484, 1f7cec 69, 60e6fb 5, 9184c3 6, c12c54 1, 4c8569 1, fa534f 571, 0e4b52 97, 41cfc8 15, e98b5c 7, 7712e0 1, 393980 85, b5ac1e 23, 9e14dc 259, 9cc55f 1, d9f6c4 33, ff67cd 1",
            ),
            (
                1924,
                "cc8414 45, 1f7cec 6, 60e6fb 1, fa534f 42, 0e4b52 8, 41cfc8 2, 7712e0 1, 393980 6, b5ac1e 1, 9e14dc 18, d9f6c4 1",
                "cc8414 276, 1f7cec 25, 60e6fb 3, 9184c3 3, fa534f 317, 0e4b52 66, 41cfc8 5, e98b5c 3, 7712e0 2, 393980 47, b5ac1e 11, 9e14dc 156, 99f0bb 1, 6383e6 1, d9f6c4 26, 4fa18e 1",
            ),
            (
                689,
                "cc8414 17, 1f7cec 3, fa534f 16, 0e4b52 3, 41cfc8 2, 393980 3, b5ac1e 1, 9e14dc 8",
                "cc8414 71, 1f7cec 9, fa534f 96, 0e4b52 11, 41cfc8 2, 393980 11, b5ac1e 2, 9e14dc 35, d9f6c4 9",
            ),
            (
                738,
                "cc8414 32, fa534f 18, 0e4b52 4, 41cfc8 2, 393980 10, b5ac1e 2, 9e14dc 4, d9f6c4 2",
                "cc8414 140, 1f7cec 8, 60e6fb 2, fa534f 104, 0e4b52 10, 41cfc8 4, 491fa8 2, 393980 16, b5ac1e 2, 9e14dc 28, d9f6c4 6",
            ),
            (
                2454,
                "cc8414 77, 1f7cec 19, 60e6fb 1, 9184c3 2, fa534f 84, 0e4b52 19, 41cfc8 9, 393980 12, b5ac1e 1, 9e14dc 48, d9f6c4 1",
                "cc8414 516, 1f7cec 68, 60e6fb 8, 9184c3 3, fa534f 539, 0e4b52 94, 41cfc8 18, e98b5c 2, 393980 84, b5ac1e 20, 9e14dc 228, 6383e6 1, d9f6c4 40",
            ),
        ];
        let mut actual = Vec::new();
        for cells in soups() {
            let mut u = Universe::from_cells(cells);
            let mut c = Classifier::new(builtin(), 10);
            c.observe(&mut u);
            for _ in 0..8_000 {
                if c.settled() {
                    break;
                }
                tick(&mut u, &mut c);
            }
            actual.push((u.generation(), summary(&c.census()), summary(c.detected())));
        }
        let actual: Vec<(u64, &str, &str)> = actual
            .iter()
            .map(|(g, census, detected)| (*g, census.as_str(), detected.as_str()))
            .collect();
        assert_eq!(actual, expected);
    }

    /// After each of 10 ticks of `cells`, `woken_stills` is exactly the one
    /// block, which is still tracked at the end.
    fn wakes_the_block_every_tick(cells: Vec<Cell>) {
        let (mut u, mut c) = run(cells, 0);
        let mut block = None;
        for _ in 0..10 {
            tick(&mut u, &mut c);
            let at = u.generation();
            let stills: Vec<u64> = c.objects().filter(|o| o.is_still()).map(|o| o.id).collect();
            assert_eq!(stills.len(), 1, "still lifes at {at}");
            block.get_or_insert(stills[0]);
            assert_eq!(c.woken_stills(&u), [stills[0]], "at {at}");
        }
        let block = c.objects().find(|o| Some(o.id) == block);
        assert!(block.is_some_and(|o| o.pattern.key == key(BLOCK)));
    }

    #[test]
    fn a_blinker_in_the_same_tile_does_not_wake_a_block() {
        let mut cells = at(BLOCK, 0, 0);
        cells.extend(at(BLINKER, 30, 30));
        let (mut u, mut c) = run(cells, 0);
        for _ in 0..10 {
            tick(&mut u, &mut c);
            assert!(c.woken_stills(&u).is_empty(), "at {}", u.generation());
        }
        assert!(c.objects().any(|o| o.pattern.key == key(BLOCK)));
    }

    #[test]
    fn a_change_two_cells_away_wakes_a_block() {
        let mut cells = at(BLOCK, 10, 10);
        cells.extend(at(BLINKER, 13, 13));
        wakes_the_block_every_tick(cells);
    }

    #[test]
    fn a_change_across_a_tile_edge_wakes_the_still_life() {
        let mut cells = at(BLOCK, 62, 10);
        cells.extend(at(BLINKER, 65, 13));
        wakes_the_block_every_tick(cells);
    }

    #[test]
    fn a_change_across_a_tile_corner_wakes_the_still_life() {
        let mut cells = at(BLOCK, 62, 62);
        cells.extend(at(BLINKER, 65, 65));
        wakes_the_block_every_tick(cells);
    }

    #[test]
    fn a_change_wakes_a_still_life_at_negative_coordinates() {
        let mut cells = at(BLOCK, -2, -2);
        cells.extend(at(BLINKER, 1, 1));
        wakes_the_block_every_tick(cells);
    }

    #[test]
    fn a_change_at_the_low_corner_wakes_a_block() {
        // The blinker's cell (8, 8) toggles.
        let mut cells = at(BLOCK, 10, 10);
        cells.extend(at(BLINKER, 6, 8));
        wakes_the_block_every_tick(cells);
    }

    #[test]
    fn a_change_in_a_negative_tile_wakes_a_block() {
        // The blinker's cell (-12, -12) toggles, in tile (-1, -1).
        let mut cells = at(BLOCK, -10, -10);
        cells.extend(at(BLINKER, -14, -12));
        wakes_the_block_every_tick(cells);
    }

    #[test]
    fn checked_or_not_still_lifes_stand_in_soups() {
        let mut never_stood = 0;
        for (i, cells) in soups().into_iter().enumerate() {
            let mut u = Universe::from_cells(cells);
            let mut c = Classifier::new(builtin(), 10);
            c.observe(&mut u);
            for _ in 0..8_000 {
                if c.settled() {
                    break;
                }
                tick(&mut u, &mut c);
                let at = u.generation();
                let get = u.getter();
                let changed: BTreeSet<TileCoord> = u.changed_tiles().iter().copied().collect();
                for o in c.objects().filter(|o| o.is_still() && !o.asleep) {
                    if o.stood {
                        assert!(o.stands(&u, &get), "{} in soup {i} at {at}", o.id);
                    } else {
                        never_stood += 1;
                    }
                    let tile_woken = o.halo_tiles().iter().any(|t| changed.contains(t));
                    if o.tracked > 0 && tile_woken {
                        assert!(
                            o.stands(&u, &get),
                            "tile-woken {} in soup {i} at {at}",
                            o.id
                        );
                    }
                }
            }
        }
        assert!(
            never_stood > 0,
            "no still life was tracked without having stood"
        );
    }

    #[test]
    fn an_asked_zone_stays_recorded_or_wanted_in_soups() {
        let mut asked = 0;
        for (i, cells) in soups().into_iter().enumerate() {
            let mut u = Universe::from_cells(cells);
            let mut c = Classifier::new(builtin(), 10);
            c.observe(&mut u);
            for _ in 0..8_000 {
                if c.settled() {
                    break;
                }
                tick(&mut u, &mut c);
                let at = u.generation();
                let stills = c.objects().filter(|o| o.is_still() && !o.asleep);
                for o in stills.filter(|o| o.zone_asked) {
                    asked += 1;
                    for t in o.halo_tiles() {
                        assert!(
                            c.wanted.contains(&t) || c.records.is_recorded(t),
                            "tile {t:?} of {} in soup {i} at {at}",
                            o.id
                        );
                    }
                }
            }
        }
        assert!(asked > 0, "no still life asked for its zone");
    }

    /// A block whose object is moved one cell right of its cells, so that its
    /// mask does not fit, with a blinker in the same tile but out of its
    /// reach. Returns whether the object is still tracked one tick later. Only
    /// the object moves: the cells stay owned by it as before, so the observer
    /// sees nothing new and no other step destroys it.
    fn a_fake_block_survives_a_tick(stood: bool) -> bool {
        let mut cells = at(BLOCK, 10, 10);
        cells.extend(at(BLINKER, 30, 30));
        let (mut u, mut c) = run(cells, 1);
        let id = c
            .objects()
            .find(|o| o.is_still())
            .expect("the block is tracked")
            .id;
        let o = c.objects.get_mut(&id).unwrap();
        o.anchor = (11, 10);
        o.stood = stood;
        tick(&mut u, &mut c);
        assert!(!c.woken_stills(&u).contains(&id));
        c.objects().any(|o| o.id == id)
    }

    #[test]
    fn a_still_life_that_never_stood_is_checked_when_its_tile_changes() {
        assert!(!a_fake_block_survives_a_tick(false));
    }

    #[test]
    fn a_still_life_that_stood_is_not_checked_when_only_its_tile_changes() {
        assert!(a_fake_block_survives_a_tick(true));
    }

    #[test]
    fn a_blinker_falls_asleep_and_leaves_the_tables() {
        for (name, x) in [("inside a tile", 10), ("on a tile edge", 62)] {
            // On the edge its cells are at x = 62, 63 and 64 every other step.
            let (u, c) = run(at(BLINKER, x, 10), SETTLED_AFTER as u32 + 5);
            assert_eq!(asleep(&c), 1, "{name}");
            assert!(c.owner.is_empty(), "{name}");
            assert_eq!(c.loose_count(), 0, "{name}");
            assert_eq!(c.counts().oscillator, 3, "{name}");
            for cell in u.cells() {
                assert_eq!(c.category_at(cell), Category::Oscillator, "{name}");
            }
        }
    }

    #[test]
    fn a_pulsar_across_four_tiles_sleeps_and_wakes_as_one() {
        let mut cells = at(PULSAR, 58, 58);
        cells.extend(at(GLIDER, -100, -100));
        let mut twin = Twin::new(cells, u32::MAX);
        let mut slept = false;
        for _ in 0..900 {
            twin.tick();
            let c = &twin.on.1;
            match ids(c, PULSAR).first() {
                Some(id) => slept |= c.objects[id].asleep,
                None => break,
            }
        }
        assert!(slept, "the pulsar never slept");
        assert!(ids(&twin.on.1, PULSAR).is_empty(), "the glider missed");
    }

    #[test]
    fn a_glider_wakes_a_sleeping_blinker() {
        let mut cells = at(BLINKER, 10, 10);
        cells.extend(at(GLIDER, -190, -190));
        let mut twin = Twin::new(cells, u32::MAX);
        let mut slept = false;
        for _ in 0..1_200 {
            twin.tick();
            let c = &twin.on.1;
            match ids(c, BLINKER).first() {
                Some(id) => slept |= c.objects[id].asleep,
                None => break,
            }
        }
        assert!(slept, "the blinker never slept");
        assert!(ids(&twin.on.1, BLINKER).is_empty(), "the glider missed");
    }

    #[test]
    fn a_glider_evicted_beside_a_blinker_leaves_nothing_seen() {
        // The glider is ahead of the blinker and leaves, evicted while still
        // in the blinker's tile.
        let mut cells = at(BLINKER, 10, 10);
        cells.extend(at(GLIDER, 30, 30));
        let mut twin = Twin::new(cells, 10);
        for _ in 0..SETTLED_AFTER + 10 {
            twin.tick();
        }
        let c = &twin.on.1;
        assert_eq!(c.evicted().values().sum::<u64>(), 1);
        assert_eq!(asleep(c), 1);
        assert!(c.dirty.is_empty(), "{:?}", c.dirty);
    }

    #[test]
    fn neighbours_of_periods_2_and_3_wait_for_six_joint_steps() {
        // The blinker is in tile (0, 0) and reaches into (1, 0); the pulsar
        // is in (1, 0), from column 65, and reaches into (0, 0).
        let mut cells = at(BLINKER, 60, 26);
        cells.extend(at(PULSAR, 66, 20));
        let (mut u, mut c) = run(cells, 0);
        let mut slept_at = None;
        for _ in 0..SETTLED_AFTER + 30 {
            tick(&mut u, &mut c);
            let t0 = |t| c.records.get(t).map(Recorded::t0);
            let (Some(a), Some(b)) = (t0((0, 0)), t0((1, 0))) else {
                assert_eq!(asleep(&c), 0, "at {}", u.generation());
                continue;
            };
            assert_eq!(c.records.get((0, 0)).unwrap().period(), 2);
            assert_eq!(c.records.get((1, 0)).unwrap().period(), 3);
            let ready = a.max(b) + 6;
            if u.generation() < ready {
                assert_eq!(asleep(&c), 0, "at {}", u.generation());
            } else {
                assert_eq!(asleep(&c), 2, "at {}", u.generation());
                slept_at.get_or_insert(u.generation());
            }
        }
        assert!(slept_at.is_some());
    }

    #[test]
    fn a_still_life_beside_a_blinker_sleeps_too() {
        // The block's zone reaches tile (1, 0), which no oscillator's does.
        let mut cells = at(BLOCK, 61, 20);
        cells.extend(at(BLINKER, 40, 20));
        let (_, c) = run(cells, SETTLED_AFTER as u32 + 10);
        assert_eq!(asleep(&c), 2);
        assert!(c.records.is_recorded((1, 0)));
    }

    #[test]
    fn a_recorded_tile_made_dirty_is_not_shown_to_the_observer() {
        // A neighbour destroyed on the step it would have entered a recorded
        // tile leaves that tile dirty, with nothing in it changed.
        let (mut u, mut c) = run(at(BLINKER, 10, 10), SETTLED_AFTER as u32 + 5);
        assert_eq!(asleep(&c), 1);
        let blinker = ids(&c, BLINKER);
        c.dirty.insert((0, 0));
        for _ in 0..2 * PERIOD_LIMIT {
            tick(&mut u, &mut c);
            assert!(!c.dirty.contains(&(0, 0)), "at {}", u.generation());
            assert!(c.loose_repeats(), "at {}", u.generation());
        }
        assert_eq!(ids(&c, BLINKER), blinker, "found again");
        assert_eq!(asleep(&c), 1);
        assert_eq!(c.detected().values().sum::<u64>(), 1);
    }

    #[test]
    fn too_long_a_joint_cycle_never_sleeps() {
        // Periods 8 and 15 in one tile: 120 steps, over the limit.
        let mut cells = at(FIGURE_EIGHT, 10, 10);
        cells.extend(at(PENTADECATHLON, 30, 10));
        let mut twin = Twin::new(cells, u32::MAX);
        for _ in 0..SETTLED_AFTER + 200 {
            twin.tick();
            assert_eq!(asleep(&twin.on.1), 0);
        }
        assert_eq!(twin.on.1.objects().count(), 2);
    }

    #[test]
    fn the_zone_of_a_block_includes_its_far_corner_tile() {
        // Of all cells within 2 of the block, only (64, 64) is in tile (1, 1).
        let (_, c) = run(at(BLOCK, 61, 61), 1);
        let block = c.objects().next().expect("the block");
        assert!(block.halo_tiles().contains(&(1, 1)));
    }

    #[test]
    fn attached_mid_run_sleeping_changes_nothing() {
        let mut u = Universe::from_cells(strip(600, 5, 1));
        for _ in 0..300 {
            u.step();
        }
        let mut twin = Twin::attach(u, 10);
        twin.run(3_000);
        assert!(asleep(&twin.on.1) > 0);
    }

    #[test]
    fn objects_at_uses_boundary() {
        let (mut u, mut c) = run(at(BLINKER, 0, 0), 0);
        for _ in 0..5 {
            assert_eq!(c.objects_at((1, -1)).len(), 1);
            assert!(c.objects_at((3, 3)).is_empty());
            tick(&mut u, &mut c);
        }
    }

    #[test]
    fn a_block_formed_in_a_crowded_soup_is_still_at_once() {
        // Three cells of a block, which the first step completes, far from a
        // soup as crowded as a large one.
        let pre_block = [(1000, 0), (1001, 0), (1000, 1)];
        let mut cells = soup(300, 0.5, 7);
        cells.extend(pre_block);
        let (u, c) = run(cells, 2);
        assert!(c.loose_count() > 20_000, "loose: {}", c.loose_count());
        assert!(u.generation() % 64 != 0);
        for x in at(BLOCK, 1000, 0) {
            assert_eq!(c.category_at(x), Category::Still);
        }
    }

    /// Like [`run`] with no ticks, but with eviction after `delay`.
    fn start(cells: Vec<Cell>, delay: u32) -> (Universe, Classifier) {
        let mut u = Universe::from_cells(cells);
        let mut c = Classifier::new(builtin(), delay);
        c.observe(&mut u);
        (u, c)
    }

    fn block_and_leaving_glider(delay: u32) -> (Universe, Classifier) {
        let mut cells = at(BLOCK, 0, 0);
        cells.extend(at(GLIDER, 10, 10));
        start(cells, delay)
    }

    /// The ids of the objects shaped like `text`.
    fn ids(c: &Classifier, text: &str) -> Vec<u64> {
        let key = key(text);
        c.objects()
            .filter(|o| o.pattern.key == key)
            .map(|o| o.id)
            .collect()
    }

    fn evicted_count(c: &Classifier, text: &str) -> u64 {
        c.evicted().get(&key(text)).copied().unwrap_or(0)
    }

    #[test]
    fn glider_leaving_block_is_evicted() {
        let (mut u, mut c) = block_and_leaving_glider(10);
        // Found safe when confirmed, at generation 4, so evicted at 14.
        for _ in 0..13 {
            tick(&mut u, &mut c);
        }
        assert_eq!(u.population(), 9);
        assert_eq!(evicted_count(&c, GLIDER), 0);
        for _ in 13..40 {
            tick(&mut u, &mut c);
            assert_eq!(u.population(), 4, "at {}", u.generation());
            assert_eq!(c.counts().ship, 5);
            assert_eq!(evicted_count(&c, GLIDER), 1);
        }
        assert!(ids(&c, GLIDER).is_empty());
        let expected = Census::from([(key(BLOCK), 1), (key(GLIDER), 1)]);
        assert_eq!(c.census(), expected);
    }

    #[test]
    fn glider_towards_block_never_safe() {
        let mut cells = at(BLOCK, 0, 0);
        cells.extend(at(GLIDER, -30, -30));
        let (mut u, mut c) = start(cells, 10);
        let has_ship = |c: &Classifier| c.objects().any(|o| o.pattern.category() == Category::Ship);
        while has_ship(&c) {
            assert!(!c.all_ships_safe(&u), "at {}", u.generation());
            assert!(u.generation() < 300, "the glider never reached the block");
            tick(&mut u, &mut c);
        }
        assert!(u.generation() > 50, "lost at {}", u.generation());
        assert!(c.evicted().is_empty());
    }

    /// The §7 verdict for object `id`, from cells alone: every live cell that
    /// belongs to no confirmed ship of the same velocity counts against it.
    fn safe_by_cells(c: &Classifier, u: &Universe, id: u64) -> bool {
        let ship = &c.objects[&id];
        let velocity = Velocity::of(&ship.pattern);
        let upcoming: Vec<Vec<Cell>> = (0..u64::from(ship.pattern.period))
            .map(|k| translate(&ship.pattern.cells_at(ship.time() + k), ship.anchor))
            .collect();
        let others: Vec<Cell> = u
            .cells()
            .into_iter()
            .filter(|cell| {
                !c.owner.get(cell).is_some_and(|other| {
                    let other = &c.objects[other];
                    other.is_confirmed_ship() && Velocity::of(&other.pattern).same(velocity)
                })
            })
            .collect();
        crate::safety::is_safe(&upcoming, (velocity.dx, velocity.dy), &|dir| {
            others.iter().map(|&cell| project(cell, dir)).max()
        })
    }

    /// The glider heading `course` per period, `phase` ticks on, with the
    /// top-left corner of its box at `(x, y)`.
    fn glider_heading(course: (i32, i32), phase: u64, x: i32, y: i32) -> Vec<Cell> {
        use crate::pattern::{Verdict, solo};
        use crate::shape::{normalize, orientations};

        let glider = rle::parse(GLIDER).unwrap().cells;
        let pattern = orientations(&glider)
            .iter()
            .find_map(|cells| match solo(&normalize(cells).0) {
                Verdict::Periodic(p) if (p.dx, p.dy) == course => Some(p),
                _ => None,
            })
            .expect("a glider on every diagonal course");
        translate(&normalize(&pattern.cells_at(phase)).0, (x, y))
    }

    /// Two gliders. A heads (1, 1) from the origin in phase `pa`. B heads
    /// `course` in phase `pb` from where, at lane 0, both reach (24, 24)
    /// together; `lane` moves it sideways.
    fn glider_pair(course: (i32, i32), pa: u64, pb: u64, lane: i32) -> Vec<Cell> {
        let (x, y) = match course {
            (-1, -1) => (48 + lane, 48),
            (-1, 1) => (48 + lane, 0),
            (1, -1) => (lane, 48),
            _ => panic!("no start for course {course:?}"),
        };
        let mut cells = glider_heading((1, 1), pa, 0, 0);
        cells.extend(glider_heading(course, pb, x, y));
        cells
    }

    #[test]
    fn two_gliders_extents_agree_with_cells_and_safe_means_safe() {
        // Head-on, and both courses at 90°.
        for course in [(-1, -1), (-1, 1), (1, -1)] {
            let (mut clashes, mut misses, mut safe_verdicts) = (0, 0, 0);
            for (pa, pb) in (0..4).flat_map(|a| (0..4).map(move |b| (a, b))) {
                for lane in -8..=8 {
                    let case = format!("course {course:?}, phases {pa} {pb}, lane {lane}");
                    let (mut u, mut c) = start(glider_pair(course, pa, pb, lane), u32::MAX);
                    let mut judged_safe: BTreeSet<u64> = BTreeSet::new();
                    for _ in 0..200 {
                        tick(&mut u, &mut c);
                        let ships: Vec<u64> = c
                            .objects()
                            .filter(|o| o.is_confirmed_ship())
                            .map(|o| o.id)
                            .collect();
                        for &id in &ships {
                            let safe = c.ship_is_safe(id, &u);
                            assert_eq!(
                                safe,
                                safe_by_cells(&c, &u, id),
                                "{case} at {}",
                                u.generation()
                            );
                            if safe {
                                judged_safe.insert(id);
                                safe_verdicts += 1;
                            }
                        }
                        // A glider once judged safe is still tracked.
                        assert!(
                            judged_safe.iter().all(|id| ships.contains(id)),
                            "{case} at {}",
                            u.generation()
                        );
                    }
                    if c.census().get(&key(GLIDER)).copied().unwrap_or(0) == 2 {
                        misses += 1;
                    } else {
                        clashes += 1;
                    }
                }
            }
            assert!(
                clashes > 0 && misses > 0 && safe_verdicts > 0,
                "{course:?}: {clashes} clashes, {misses} misses, {safe_verdicts} safe verdicts"
            );
        }
    }

    #[test]
    fn rest_border_equals_a_full_scan() {
        // Eviction is off, so the ships stay on the plane.
        for seed in 1..=3 {
            let (mut u, mut c) = start(strip(600, 5, seed), u32::MAX);
            for _ in 0..1500 {
                tick(&mut u, &mut c);
                if u.generation() % 50 != 0 {
                    continue;
                }
                let frontier = Frontier::new(&c, &u);
                for (i, &dir) in DIRECTIONS.iter().enumerate() {
                    let skip = |cell| {
                        c.owner_of(cell)
                            .is_some_and(|id| c.objects[&id].is_confirmed_ship())
                    };
                    assert_eq!(
                        frontier.rest_border(i),
                        u.max_projection(dir, &skip),
                        "seed {seed}, {dir:?} at {}",
                        u.generation()
                    );
                }
            }
            assert!(asleep(&c) > 0, "seed {seed}");
        }
    }

    #[test]
    fn trailing_glider_freed_by_eviction() {
        let mut cells = at(LWSS, 0, 0);
        cells.extend(at(GLIDER_NW, 20, 0));
        let (mut u, mut c) = start(cells, 10);
        let (mut lwss_gone, mut glider_gone) = (None, None);
        for _ in 0..60 {
            tick(&mut u, &mut c);
            if evicted_count(&c, LWSS) == 0 {
                for id in ids(&c, GLIDER_NW) {
                    assert!(!c.ship_is_safe(id, &u), "at {}", u.generation());
                }
            }
            if evicted_count(&c, LWSS) == 1 {
                lwss_gone.get_or_insert(u.generation());
            }
            if evicted_count(&c, GLIDER_NW) == 1 {
                glider_gone.get_or_insert(u.generation());
            }
        }
        let (lwss_gone, glider_gone) = (lwss_gone.unwrap(), glider_gone.unwrap());
        assert!(glider_gone >= lwss_gone + 10, "{lwss_gone} {glider_gone}");
        assert_eq!(u.population(), 0);
        // The LWSS is known from generation 0, so it left at 14, with 9 cells;
        // the glider has 5.
        assert_eq!(c.counts().ship, 14);
    }

    #[test]
    fn same_velocity_ships_ignore_each_other() {
        // Level with each other across their course: neither is behind.
        let mut cells = at(GLIDER, 0, 0);
        cells.extend(at(GLIDER, 10, -10));
        let (mut u, mut c) = start(cells, u32::MAX);
        for _ in 0..4 {
            tick(&mut u, &mut c);
        }
        let gliders = ids(&c, GLIDER);
        assert_eq!(gliders.len(), 2);
        for id in gliders {
            assert!(c.ship_is_safe(id, &u));
        }
        assert!(c.all_ships_safe(&u));
    }

    #[test]
    fn eviction_disabled_keeps_ship() {
        let (mut u, mut c) = block_and_leaving_glider(u32::MAX);
        for _ in 0..100 {
            tick(&mut u, &mut c);
        }
        assert_eq!(u.population(), 9);
        assert!(c.evicted().is_empty());
        let gliders = ids(&c, GLIDER);
        assert_eq!(gliders.len(), 1);
        assert!(c.ship_is_safe(gliders[0], &u));
        assert!(!c.ship_is_safe(ids(&c, BLOCK)[0], &u), "not a ship");
    }

    #[test]
    fn graph_has_no_drop_on_eviction() {
        let (mut u, mut c) = block_and_leaving_glider(10);
        for _ in 0..=60 {
            assert_eq!(c.counts().total(), 9, "at {}", u.generation());
            tick(&mut u, &mut c);
        }
        assert_eq!(evicted_count(&c, GLIDER), 1);
    }

    #[test]
    fn evicted_tallies_carry_over() {
        let carried = BTreeMap::from([(key(GLIDER), 2)]);
        let mut u = Universe::from_cells(at(BLOCK, 0, 0));
        let mut c = Classifier::with_evicted(builtin(), 10, carried.clone(), 10);
        c.observe(&mut u);
        tick(&mut u, &mut c);
        assert_eq!(c.counts().ship, 10);
        assert_eq!(c.counts().total(), u.population() + 10);
        let expected = Census::from([(key(BLOCK), 1), (key(GLIDER), 2)]);
        assert_eq!(c.census(), expected);
        assert_eq!(c.detected(), &expected);
        let (_, evicted, cells) = c.into_parts();
        assert_eq!(evicted, carried);
        assert_eq!(cells, 10);
    }

    #[test]
    fn unknown_patterns_are_found_and_then_matched() {
        for (body, period) in [(BLOCK, 1), (BLINKER, 2), (PULSAR, 3)] {
            let category = from_key(&key(body)).category();
            let (u, c) = run_with(PatternIndex::default(), at(body, -5, -5), 12);
            assert!(all_are(&u, &c, category), "{body}");
            let once = Census::from([(key(body), 1)]);
            assert_eq!(c.census(), once);
            assert_eq!(c.detected(), &once);
            // A second copy is matched by mask, so coloured after one period.
            let (u, c) = run_with(c.into_index(), at(body, 40, 9), period);
            assert!(all_are(&u, &c, category), "{body} again");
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
    fn a_gun_is_never_a_pattern() {
        // It repeats in its own areas, and where its gliders are evicted the
        // plane repeats too, but what it sends out never comes back.
        let gun = "24bo$22bobo$12b2o6b2o12b2o$11bo3bo4b2o12b2o$2o8bo5bo3b2o$2o8bo3bob2o4bobo$10bo5bo7bo$11bo3bo$12b2o!";
        for delay in [10, u32::MAX] {
            let (mut u, mut c) = start(at(gun, 0, 0), delay);
            for _ in 0..600 {
                tick(&mut u, &mut c);
                assert!(!c.settled(), "at {}", u.generation());
            }
            let largest = c.detected().keys().map(|k| k.cells().len()).max();
            assert!(largest < Some(10), "{largest:?}");
        }
    }

    #[test]
    fn a_tub_pair_is_two_patterns() {
        let (_, c) = run(at("bo3bo$obobobo$bo3bo!", 0, 0), 1);
        assert_eq!(c.census(), Census::from([(key("bo$obo$bo!"), 2)]));
    }

    #[test]
    fn a_long_lived_neighbour_does_not_hide_an_unknown() {
        // Periods 15 and 8 in one area repeat together only after 120 ticks, so
        // the pentadecathlon is found once the figure eight leaves the
        // fingerprints at 60.
        let mut cells = at(PENTADECATHLON, 2, 2);
        cells.extend(at(FIGURE_EIGHT, 5, 12));
        let index = PatternIndex::from_keys([&key(FIGURE_EIGHT)]);
        let (_, c) = run_with(index, cells, 130);
        let expected = Census::from([(key(PENTADECATHLON), 1), (key(FIGURE_EIGHT), 1)]);
        assert_eq!(c.census(), expected);
    }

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
        let mut left = u.cells();
        left.sort_unstable();
        assert_eq!(left, at(BLOCK, 0, 0));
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

    /// The gap is on the first block's side of a tile border, and nothing
    /// changes on that side when the second block forms.
    #[test]
    fn a_late_second_block_across_a_tile_border_joins_the_first() {
        // Becomes a block at (64, 10) after one tick.
        let late = [(65, 9), (65, 10), (65, 11), (65, 12), (67, 9), (67, 10)];
        let turned = |cells: Vec<Cell>| cells.into_iter().map(|(x, y)| (y, x)).collect();
        for delay in [5, 70] {
            for flip in [false, true] {
                let (mut first, mut second) = (at(BLOCK, 61, 10), late.to_vec());
                if flip {
                    (first, second) = (turned(first), turned(second));
                }
                let (mut u, mut c) = run(first, delay);
                for cell in second {
                    u.set(cell, true);
                }
                for _ in 0..70 {
                    tick(&mut u, &mut c);
                }
                assert_eq!(u.population(), 8);
                let expected = Census::from([(key(BI_BLOCK), 1)]);
                assert_eq!(c.census(), expected, "delay {delay}, flip {flip}");
            }
        }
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
}
