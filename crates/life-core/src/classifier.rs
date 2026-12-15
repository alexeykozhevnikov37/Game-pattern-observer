//! Live classification (spec §6, plan decisions 4 and 5).
//!
//! Live cells are either owned by a *tracked object* or *loose*. A tracked
//! object is a group whose shape passed the solo test: its future is known, so
//! every tick it is only checked against the prediction (its cells alive, the
//! ring of cells around them dead) and against the independence rule (no dead
//! cell next to it with 3+ live neighbours reaches anything else). While that
//! holds its cells are never regrouped, which keeps a pulsar one pattern in
//! every phase. When it fails the object dissolves into loose cells.
//!
//! Loose cells are the "other" cells. They live in *dirty* tiles: every live
//! cell is owned or lies in a dirty tile. Regrouping unions the loose cells
//! with [`links`]; a link that reaches an object's cell dissolves that object
//! into the group. Each group's shape is looked up in the [`ShapeCache`]; a
//! periodic one becomes a new object, anything else stays loose.
//!
//! A confirmed ship that stays safe ([`crate::safety`]) for the eviction delay
//! is removed from the universe and only counted from then on. It owned all of
//! the cells removed, so the rule above still holds.
//!
//! Work per tick: objects that are not still lifes are checked every tick;
//! still lifes only when a tile around them changed; loose cells are regrouped
//! on the cadence of decision 5. Every container that is iterated is ordered,
//! so the result does not depend on hash order.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rustc_hash::FxHashMap;

use crate::grouping::links;
use crate::pattern::{Category, PatternKey, Periodic, ShapeCache, Verdict};
use crate::safety::{DIRECTIONS, is_safe, project};
use crate::shape::{bbox, normalize, translate};
use crate::{Cell, PERIOD_LIMIT, Rect, TileCoord, Universe};

/// Loose cells are regrouped every tick while there are at most this many. It
/// is high enough for a gradient soup of radius 500 from its first ticks: on
/// the slower cadence still lifes are shown as loose for up to
/// [`SLOW_REGROUP_EVERY`] ticks, and the history graph saws.
const EVERY_TICK_LOOSE_LIMIT: u64 = 150_000;
/// Otherwise they are regrouped on generations that are a multiple of this
/// (16 in the plan; 64 keeps a huge soup's live overhead down, and equals
/// [`LARGE_GROUP_EVERY`], so every slow regroup also tests the large groups).
const SLOW_REGROUP_EVERY: u64 = 64;
/// Groups with more cells than this are solo-tested only on generations that
/// are a multiple of [`LARGE_GROUP_EVERY`].
const LARGE_GROUP: usize = 256;
const LARGE_GROUP_EVERY: u64 = 64;

const NEIGHBOURS: [Cell; 8] = [
    (-1, -1),
    (0, -1),
    (1, -1),
    (-1, 0),
    (1, 0),
    (-1, 1),
    (0, 1),
    (1, 1),
];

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

/// A tracked object: a group whose solo prediction has held since it was found.
pub struct Object {
    pub id: u64,
    pub pattern: Arc<Periodic>,
    /// Where the pattern's own coordinates (`phases[0]`) sit on the plane.
    pub anchor: Cell,
    /// Ticks since the object was found.
    pub age: u64,
    /// For a safe ship, the `observe` calls since it was first found safe.
    safe_for: Option<u32>,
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

    /// The object's cells now, sorted.
    pub fn cells(&self) -> Vec<Cell> {
        translate(&self.pattern.cells_at(self.age), self.anchor)
    }

    /// The object's boundary now (decision 7).
    pub fn boundary(&self) -> Rect {
        let b = self.pattern.boundary_at(self.age);
        let (x, y) = self.anchor;
        Rect {
            x0: b.x0 + x,
            y0: b.y0 + y,
            x1: b.x1 + x,
            y1: b.y1 + y,
        }
    }

    fn population(&self) -> u64 {
        let phase = self.age % u64::from(self.pattern.period);
        self.pattern.phases[phase as usize].len() as u64
    }

    fn is_confirmed_ship(&self) -> bool {
        self.category() == Category::Ship
    }

    fn is_still(&self) -> bool {
        self.pattern.period == 1
    }

    /// Every tile that holds a cell within one cell of the object.
    fn halo_tiles(&self) -> Vec<TileCoord> {
        let b = self.boundary().expand(1);
        let (t0, t1) = (tile_of((b.x0, b.y0)), tile_of((b.x1, b.y1)));
        (t0.1..=t1.1)
            .flat_map(|ty| (t0.0..=t1.0).map(move |tx| (tx, ty)))
            .collect()
    }
}

/// Classifies the live cells of one run, tick by tick.
pub struct Classifier {
    /// Tracked objects by id; ids grow in creation order.
    objects: BTreeMap<u64, Object>,
    /// Cell → id of the object owning it. Only looked up, never iterated.
    owner: FxHashMap<Cell, u64>,
    /// Tile → still lifes with a cell within one cell of it. Only looked up.
    still_near: FxHashMap<TileCoord, Vec<u64>>,
    /// Tiles that may hold loose cells.
    dirty: BTreeSet<TileCoord>,
    cache: ShapeCache,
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
    pub fn new(cache: ShapeCache, evict_delay: u32) -> Self {
        Self::with_evicted(cache, evict_delay, BTreeMap::new(), 0)
    }

    /// Like [`Classifier::new`], for a run whose earlier classifiers already
    /// evicted ships: `evicted` and `evicted_cells` (their frozen cell count)
    /// count from the start, as [`Classifier::into_parts`] returned them.
    pub fn with_evicted(
        cache: ShapeCache,
        evict_delay: u32,
        evicted: BTreeMap<PatternKey, u64>,
        evicted_cells: u64,
    ) -> Self {
        Classifier {
            objects: BTreeMap::new(),
            owner: FxHashMap::default(),
            still_near: FxHashMap::default(),
            dirty: BTreeSet::new(),
            cache,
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

    pub fn into_cache(self) -> ShapeCache {
        self.cache
    }

    /// The cache, the evicted ships by pattern and their frozen cell count.
    pub fn into_parts(self) -> (ShapeCache, BTreeMap<PatternKey, u64>, u64) {
        (self.cache, self.evicted, self.evicted_cells)
    }

    /// Call once for the current generation, then after every
    /// [`Universe::step`]. May remove evicted ships from `u` (Task 7).
    pub fn observe(&mut self, u: &mut Universe) {
        if self.started {
            self.dirty.extend(u.changed_tiles().iter().copied());
            self.verify(u);
        } else {
            // `changed_tiles` says nothing about cells set before the first
            // step, so everything alive starts loose.
            self.started = true;
            self.dirty.extend(u.cells().into_iter().map(tile_of));
        }
        let generation = u.generation();
        let loose = u.population() - self.owner.len() as u64;
        if loose <= EVERY_TICK_LOOSE_LIMIT || generation.is_multiple_of(SLOW_REGROUP_EVERY) {
            self.regroup(u);
        }
        self.record_detected();
        self.evict(u);
        self.update_counts(u);
    }

    /// The category a live cell is drawn in.
    pub fn category_at(&self, c: Cell) -> Category {
        self.owner
            .get(&c)
            .map_or(Category::Other, |id| self.objects[id].category())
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
        self.objects
            .values()
            .filter(|o| o.pattern.category() == Category::Ship)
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

    /// Steps 1 and 2: ages every object, checks it against its prediction and
    /// the independence rule, and dissolves the ones that fail.
    fn verify(&mut self, u: &Universe) {
        let get = u.getter();
        let mut woken = BTreeSet::new();
        for t in u.changed_tiles() {
            if let Some(ids) = self.still_near.get(t) {
                woken.extend(ids.iter().copied());
            }
        }

        // Objects checked this tick with their predicted cells.
        let mut held: Vec<(u64, Vec<Cell>)> = Vec::new();
        let mut failed: Vec<(u64, Vec<Cell>)> = Vec::new();
        for o in self.objects.values_mut() {
            let still = o.is_still();
            if !still {
                for c in o.cells() {
                    self.owner.remove(&c);
                }
            }
            o.age += 1;
            if still && !woken.contains(&o.id) {
                continue;
            }
            let predicted = o.cells();
            if holds(&get, &predicted) {
                held.push((o.id, predicted));
            } else {
                failed.push((o.id, predicted));
            }
        }

        // Moving cells of failed objects are already out of `owner`, and
        // must go before the new cells of the others come in.
        for (id, cells) in failed {
            let o = self.objects.remove(&id).expect("object being verified");
            if o.is_still() {
                self.forget_still(&o);
                for c in &cells {
                    self.owner.remove(c);
                }
            }
            self.dirty.extend(cells.into_iter().map(tile_of));
        }
        for (id, cells) in &held {
            for &c in cells {
                self.owner.insert(c, *id);
            }
        }

        // A link between cells of different owners (or none) means the
        // object is not independent of what it touches.
        let mut merged = BTreeSet::new();
        for (_, cells) in &held {
            // Every cell next to the object is dead (it held), so only a live
            // cell two cells away can be linked to it; none in its box grown
            // by two means none at all.
            let near = bbox(cells).expect("an object has cells").expand(2);
            if u.count_in(near) == cells.len() as u64 {
                continue;
            }
            links(cells, &get, &mut |a, b| {
                let (oa, ob) = (self.owner.get(&a), self.owner.get(&b));
                if oa != ob {
                    merged.extend(oa.copied());
                    merged.extend(ob.copied());
                }
            });
        }
        for id in merged {
            self.dissolve(id);
        }
    }

    /// Step 3: groups the loose cells and tracks the periodic groups.
    fn regroup(&mut self, u: &Universe) {
        let generation = u.generation();
        let mut seeds = Vec::new();
        let mut tile = Vec::new();
        for &t in &self.dirty {
            tile.clear();
            u.tile_cells(t, &mut tile);
            seeds.extend(tile.iter().filter(|c| !self.owner.contains_key(c)));
        }

        let mut sets = UnionFind::default();
        while !seeds.is_empty() {
            for &c in &seeds {
                sets.add(c);
            }
            let mut reached = BTreeSet::new();
            links(&seeds, &u.getter(), &mut |a, b| {
                // A cell already in `sets` was looked up when it came in.
                let [a, b] = [a, b].map(|c| {
                    let (i, new) = sets.add(c);
                    if new {
                        reached.extend(self.owner.get(&c).copied());
                    }
                    i
                });
                sets.union(a, b);
            });
            seeds = reached
                .into_iter()
                .flat_map(|id| self.dissolve(id))
                .collect();
        }

        self.dirty.clear();
        for group in sets.groups() {
            let deferred =
                group.len() > LARGE_GROUP && !generation.is_multiple_of(LARGE_GROUP_EVERY);
            if !deferred {
                let (shape, anchor) = normalize(&group);
                if let Verdict::Periodic(pattern) = self.cache.verdict(&shape) {
                    self.track(pattern, anchor);
                    continue;
                }
            }
            self.dirty.extend(group.into_iter().map(tile_of));
        }
    }

    /// Starts tracking a group found periodic. Its links all stay inside the
    /// group (a group is closed under `links`), so it passes the merge check.
    fn track(&mut self, pattern: Arc<Periodic>, anchor: Cell) {
        let id = self.next_id;
        self.next_id += 1;
        if !self.patterns.contains_key(&pattern.key) {
            self.patterns
                .insert(pattern.key.clone(), Arc::clone(&pattern));
        }
        let o = Object {
            id,
            pattern,
            anchor,
            age: 0,
            safe_for: None,
        };
        for c in o.cells() {
            self.owner.insert(c, id);
        }
        if o.is_still() {
            for t in o.halo_tiles() {
                self.still_near.entry(t).or_default().push(id);
            }
        }
        self.objects.insert(id, o);
    }

    /// Stops tracking an object; its cells become loose. Returns them.
    fn dissolve(&mut self, id: u64) -> Vec<Cell> {
        let Some(o) = self.objects.remove(&id) else {
            return Vec::new();
        };
        if o.is_still() {
            self.forget_still(&o);
        }
        let cells = o.cells();
        for &c in &cells {
            self.owner.remove(&c);
            self.dirty.insert(tile_of(c));
        }
        cells
    }

    fn forget_still(&mut self, o: &Object) {
        for t in o.halo_tiles() {
            if let Some(ids) = self.still_near.get_mut(&t) {
                ids.retain(|&i| i != o.id);
                if ids.is_empty() {
                    self.still_near.remove(&t);
                }
            }
        }
    }

    /// Counts the objects confirmed by this `observe`: an object's age equals
    /// its period in exactly one.
    fn record_detected(&mut self) {
        for o in self.objects.values() {
            if o.age == u64::from(o.pattern.period) {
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
        for o in self.objects.values_mut() {
            o.safe_for = safe
                .contains(&o.id)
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
        self.ships_safe = self
            .objects
            .values()
            .filter(|o| o.pattern.category() == Category::Ship)
            .all(|o| o.safe_for.is_some());
    }

    /// The safe ships among those `test` picks, all judged on the same plane.
    fn safe_ships(&self, u: &Universe, test: impl Fn(&Object) -> bool) -> BTreeSet<u64> {
        let frontier = Frontier::new(self, u);
        self.objects
            .values()
            .filter(|o| o.is_confirmed_ship() && test(o) && frontier.is_safe(o))
            .map(|o| o.id)
            .collect()
    }

    /// Evicts every ship whose wait is over; true if there was one.
    fn remove_waited(&mut self, u: &mut Universe) -> bool {
        let delay = self.evict_delay;
        let waited: Vec<u64> = self
            .objects
            .values()
            .filter(|o| o.safe_for.is_some_and(|n| n >= delay))
            .map(|o| o.id)
            .collect();
        for &id in &waited {
            let o = self.objects.remove(&id).expect("a waiting ship");
            let cells = o.cells();
            for c in &cells {
                self.owner.remove(c);
            }
            u.remove(&cells);
            self.evicted_cells += cells.len() as u64;
            *self.evicted.entry(o.pattern.key.clone()).or_default() += 1;
        }
        !waited.is_empty()
    }

    /// Step 4.
    fn update_counts(&mut self, u: &Universe) {
        let mut counts = Counts::default();
        for o in self.objects.values() {
            counts.add(o.category(), o.population());
        }
        self.loose = u.population() - self.owner.len() as u64;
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
        for o in classifier.objects.values() {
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
            for c in o.cells() {
                for (max, dir) in fleets[i].max.iter_mut().zip(DIRECTIONS) {
                    *max = (*max).max(project(c, dir));
                }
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
        let upcoming: Vec<Vec<Cell>> = (0..u64::from(ship.pattern.period))
            .map(|k| translate(&ship.pattern.cells_at(ship.age + k), ship.anchor))
            .collect();
        is_safe(&upcoming, (velocity.dx, velocity.dy), &|dir| {
            let i = DIRECTIONS
                .iter()
                .position(|&d| d == dir)
                .expect("one of the eight directions");
            let rest = *self.rest[i].get_or_init(|| {
                self.u.max_projection(dir, &|c| {
                    let owner = self.classifier.owner.get(&c);
                    owner.is_some_and(|id| self.classifier.objects[id].is_confirmed_ship())
                })
            });
            self.fleets
                .iter()
                .filter(|f| !f.velocity.same(velocity))
                .map(|f| f.max[i])
                .chain(rest)
                .max()
        })
    }
}

/// True if `cells` (sorted) are all alive and every other cell next to them
/// is dead.
fn holds(get: &dyn Fn(Cell) -> bool, cells: &[Cell]) -> bool {
    cells.iter().all(|&c| get(c))
        && cells.iter().all(|&(x, y)| {
            NEIGHBOURS.iter().all(|&(dx, dy)| {
                let n = (x + dx, y + dy);
                cells.binary_search(&n).is_ok() || !get(n)
            })
        })
}

fn lcm(a: u32, b: u32) -> u64 {
    let (mut x, mut y) = (a, b);
    while y != 0 {
        (x, y) = (y, x % y);
    }
    u64::from(a / x) * u64::from(b)
}

/// The tile holding a cell (see [`TileCoord`]).
fn tile_of((x, y): Cell) -> TileCoord {
    (x >> 6, y >> 6)
}

/// Disjoint sets of cells, added as they are met.
#[derive(Default)]
struct UnionFind {
    /// Only looked up, never iterated.
    index: FxHashMap<Cell, usize>,
    cells: Vec<Cell>,
    parent: Vec<usize>,
}

impl UnionFind {
    /// The index of `c`, and whether it was added just now.
    fn add(&mut self, c: Cell) -> (usize, bool) {
        let next = self.cells.len();
        let i = *self.index.entry(c).or_insert(next);
        if i == next {
            self.cells.push(c);
            self.parent.push(i);
        }
        (i, i == next)
    }

    fn root(&mut self, mut i: usize) -> usize {
        while self.parent[i] != i {
            self.parent[i] = self.parent[self.parent[i]];
            i = self.parent[i];
        }
        i
    }

    /// Joins the sets of the cells with indices `a` and `b`.
    fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        self.parent[a] = b;
    }

    /// The sets, each sorted, ordered by their first cell.
    fn groups(mut self) -> Vec<Vec<Cell>> {
        let mut order: Vec<usize> = (0..self.cells.len()).collect();
        order.sort_unstable_by_key(|&i| self.cells[i]);
        let mut slot = vec![usize::MAX; self.cells.len()];
        let mut groups: Vec<Vec<Cell>> = Vec::new();
        for i in order {
            let r = self.root(i);
            if slot[r] == usize::MAX {
                slot[r] = groups.len();
                groups.push(Vec::new());
            }
            groups[slot[r]].push(self.cells[i]);
        }
        groups
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grouping::groups;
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
        let mut u = Universe::from_cells(cells);
        let mut c = Classifier::new(ShapeCache::default(), u32::MAX);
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
        let mut c = Classifier::new(ShapeCache::default(), u32::MAX);
        c.observe(&mut u);
        for _ in 0..10 {
            assert_eq!(c.counts().total(), u.population());
            tick(&mut u, &mut c);
        }
        assert_eq!(c.counts().total(), u.population());
        assert!(c.objects().count() > 0);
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
    fn large_group_deferred() {
        // A random blob throws off small groups from the first tick, and those
        // are solo-tested on every tick (decision 5), so only shapes of more
        // than 256 cells are watched.
        let blob: Vec<Cell> = soup(40, 0.4, 7).into_iter().take(600).collect();
        assert_eq!(blob.len(), 600);
        let (mut u, mut c) = run(blob, 0);
        let large = |c: &Classifier| c.cache.count_larger_than(LARGE_GROUP);
        // Generation 0 is a multiple of 64, so the blob was tested.
        let tested = large(&c);
        assert!(tested >= 1);
        let mut large_group_seen = false;
        for _ in 1..64 {
            tick(&mut u, &mut c);
            assert_ne!(u.generation() % 64, 0);
            large_group_seen |= groups(&u.cells()).iter().any(|g| g.len() > LARGE_GROUP);
            assert_eq!(large(&c), tested, "at {}", u.generation());
        }
        assert!(large_group_seen, "the test needs a large group to defer");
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
        let mut c = Classifier::new(ShapeCache::default(), delay);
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
        // The LWSS left on an odd generation, with 12 cells, the glider with 5.
        assert_eq!(c.counts().ship, 17);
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
        let mut c = Classifier::with_evicted(ShapeCache::default(), 10, carried.clone(), 10);
        c.observe(&mut u);
        tick(&mut u, &mut c);
        assert_eq!(c.counts().ship, 10);
        assert_eq!(c.counts().total(), u.population() + 10);
        let expected = Census::from([(key(BLOCK), 1), (key(GLIDER), 2)]);
        assert_eq!(c.census(), expected);
        assert_eq!(c.detected(), &expected);
        let (cache, evicted, cells) = c.into_parts();
        assert!(!cache.is_empty());
        assert_eq!(evicted, carried);
        assert_eq!(cells, 10);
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
