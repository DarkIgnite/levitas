//! Parts of a world that have nothing to do with each other tick side by side.
//!
//! What lies far enough apart cannot tell whether it has its turn one after the other or
//! at the same time. So before the phases of a tick that cost the most, the loaded world is
//! looked at in tiles of 8x8 chunks: tiles with fewer than two empty ones between them
//! belong to one region, and so do any two whose inhabitants know of each other (a mob and
//! whom it hunts, a pet and its owner, a player and all they see). The heaviest region
//! stays in the world itself; each of the others moves into a [`World`] of its own, which
//! runs the very same phases on another thread and is taken in again afterwards.
//!
//! Nothing of a region reaches another meanwhile:
//! - Regions are at least 256 blocks apart, further than anything looks, and a chunk that
//!   is loaded on the spot next to a region is next to no other.
//! - What is for everybody (packets to all players, messages, the scoreboard) is noted
//!   down and done once all are back, region by region.
//! - Each has random numbers and entity IDs of its own, given out before they start.
//!
//! The outcome therefore depends on the world alone, not on threads or on how many there
//! are. Phases that look at the whole dimension (spawning, sleeping, portals, ...) run in
//! between, when the world is in one piece. Limits on the work of a tick, which only
//! runaway machines meet, hold for each region.

use std::cell::Cell;
use std::sync::OnceLock;

use levitas_world::chunks::tile_of;
use rayon::prelude::*;

use super::block_index::Watch;
use super::containers::View;
use super::mobs::Mob;
use super::*;

/// Regions this many tiles apart or less are one.
const TOGETHER: i32 = 2;
/// A region with less to do than this stays with the heaviest: moving it would cost more
/// than it gains. In microseconds or so, as [`Work`] guesses them.
const WORTH_MOVING: usize = 100;
/// The world stays in one piece unless so much of the work is done by others.
const WORTH_IT: usize = 1500;
/// Entity IDs set aside for a region, when those left over from before run low.
const IDS: i32 = 64;
const FEW_IDS: i32 = 32;
/// Left over IDs are let go once this many newer ones were given out, as entities take
/// their turns in the order of their IDs.
const OLD_IDS: i32 = 4096;
/// The ticking threads' stacks, as large as those of the main ones.
const STACK: usize = 8 << 20;
/// So many tiles are worth waking other threads for.
const ENOUGH: usize = 12;

/// What some phases have to do, to guess how long they take.
#[derive(Clone, Copy)]
pub(super) enum Work {
    /// Random ticks, and the scheduled ones.
    Blocks,
    Mobs,
    /// Items, machines and containers.
    Things,
}

/// What a world keeps in mind while it is only a part of one.
#[derive(Default)]
pub(super) struct Part {
    /// The players in other parts: where they are, and whether they take part in the game.
    elsewhere: Vec<([f64; 3], bool)>,
    /// What concerns others as well, for when all parts are back together.
    later: Vec<Later>,
    /// The entity IDs set aside for it that are left.
    ids: (i32, i32),
}

enum Later {
    /// A packet for the players of the other parts, but one of them.
    Broadcast(Frame, Option<i32>),
    /// A packet for a player who is not in this part.
    Send(i32, Frame),
    /// A message for the whole server.
    Announce(Writer),
    /// A message for a player who may be in another dimension.
    SendAnywhere(String, Writer),
    Post(Dimension, Event),
    Count(String, String, i32),
    OffTheBoard(u128),
    PearlsGone(u128),
    View(i32),
    Reward(i32, &'static super::advancements::Advancement),
}

thread_local! {
    /// The entity IDs this thread gives out, if it ticks a part of a world.
    static SET_ASIDE: Cell<Option<(i32, i32)>> = const { Cell::new(None) };
}

/// `n` IDs in a row from those set aside for this thread, if there are so many.
pub(super) fn ids_set_aside(n: i32) -> Option<i32> {
    let (next, end) = SET_ASIDE.get()?;
    (n <= end - next).then(|| {
        SET_ASIDE.set(Some((next + n, end)));
        next
    })
}

/// Which part everything goes to: 0 stays.
#[derive(Default)]
pub(super) struct Route {
    tiles: HashMap<(i32, i32), usize>,
    ids: HashMap<i32, usize>,
    /// The tile asked for last: what is next to each other is often asked for in a row.
    last: Cell<Option<((i32, i32), usize)>>,
    /// How many parts leave.
    pub(super) parts: usize,
}

impl Route {
    pub(super) fn chunk(&self, chunk: (i32, i32)) -> usize {
        let tile = tile_of(chunk);
        if let Some((_, part)) = self.last.get().filter(|l| l.0 == tile) {
            return part;
        }
        let part = self.tiles.get(&tile).copied().unwrap_or(0);
        self.last.set(Some((tile, part)));
        part
    }

    pub(super) fn block(&self, pos: BlockPos) -> usize {
        self.chunk(pos.chunk())
    }

    pub(super) fn point(&self, at: [f64; 3]) -> usize {
        self.chunk(chunk_of(at))
    }

    /// Where the entity of this ID goes.
    pub(super) fn entity(&self, id: i32) -> usize {
        self.ids.get(&id).copied().unwrap_or(0)
    }
}

/// Something of a world that parts of the world take their share of.
pub(super) trait Shares: Default {
    /// Takes out what goes, for each part in order.
    fn share(&mut self, route: &Route) -> Vec<Self>;

    /// Takes in what comes back.
    fn rejoin(&mut self, part: Self);
}

fn none<T: Default>(route: &Route) -> Vec<T> {
    (0..route.parts).map(|_| T::default()).collect()
}

/// [`Shares::share`] for a map, given where each entry goes.
pub(super) fn share_map<K, V>(
    all: &mut HashMap<K, V>,
    route: &Route,
    to: impl Fn(&K, &V) -> usize,
) -> Vec<HashMap<K, V>>
where
    K: Eq + std::hash::Hash,
{
    let mut parts: Vec<HashMap<K, V>> = none(route);
    for (k, v) in all.extract_if(|k, v| to(k, v) != 0) {
        parts[to(&k, &v) - 1].insert(k, v);
    }
    parts
}

pub(super) fn share_set<K>(
    all: &mut HashSet<K>,
    route: &Route,
    to: impl Fn(&K) -> usize,
) -> Vec<HashSet<K>>
where
    K: Eq + std::hash::Hash,
{
    let mut parts: Vec<HashSet<K>> = none(route);
    for k in all.extract_if(|k| to(k) != 0) {
        parts[to(&k) - 1].insert(k);
    }
    parts
}

/// The same for a list, which stays in order.
pub(super) fn share_list<T>(
    all: &mut Vec<T>,
    route: &Route,
    to: impl Fn(&T) -> usize,
) -> Vec<Vec<T>> {
    let mut parts: Vec<Vec<T>> = none(route);
    for t in all.extract_if(.., |t| to(t) != 0) {
        parts[to(&t) - 1].push(t);
    }
    parts
}

impl<T> Shares for Tiles<T> {
    fn share(&mut self, route: &Route) -> Vec<Self> {
        let mut parts: Vec<Self> = none(route);
        for (&tile, &part) in &route.tiles {
            if part > 0 {
                self.hand_over(tile, &mut parts[part - 1]);
            }
        }
        parts
    }

    fn rejoin(&mut self, part: Self) {
        self.take_in(part);
    }
}

/// An entity, or something else with an ID, that is somewhere.
pub(super) trait Placed {
    fn place(&self) -> [f64; 3];
}

macro_rules! placed {
    ($($kind:ty),* $(,)?) => {
        $(impl Placed for $kind {
            fn place(&self) -> [f64; 3] {
                self.pos
            }
        })*
    };
}

placed!(
    Mob,
    Player,
    ItemEntity,
    armor_stands::ArmorStand,
    arrows::Arrow,
    boats::Boat,
    clouds::AreaEffectCloud,
    crystals::Crystal,
    end_portal::EyeOfEnder,
    entity_data::Still,
    experience::XpOrb,
    falling::FallingBlock,
    fireballs::Fireball,
    fishing::Bobber,
    minecarts::Cart,
    raids::EvokerFang,
    rockets::Rocket,
    shulkers::Bullet,
    thrown::Thrown,
    tnt::PrimedTnt,
);

impl Placed for hanging::Hanging {
    fn place(&self) -> [f64; 3] {
        let b = self.block;
        [f64::from(b.x), f64::from(b.y), f64::from(b.z)]
    }
}

/// Regions of tiles: each tile knows another of its region, or that it speaks for it.
#[derive(Default)]
struct Regions {
    of: HashMap<(i32, i32), usize>,
    tiles: Vec<(i32, i32)>,
    next: Vec<usize>,
}

impl Regions {
    fn tile(&mut self, tile: (i32, i32)) -> usize {
        *self.of.entry(tile).or_insert_with(|| {
            self.tiles.push(tile);
            self.next.push(self.next.len());
            self.next.len() - 1
        })
    }

    fn at(&mut self, pos: [f64; 3]) -> usize {
        self.tile(tile_of(chunk_of(pos)))
    }

    fn speaker(&mut self, mut i: usize) -> usize {
        while self.next[i] != i {
            self.next[i] = self.next[self.next[i]];
            i = self.next[i];
        }
        i
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.speaker(a), self.speaker(b));
        // The first one speaks, so that who does depends on nothing else.
        self.next[a.max(b)] = a.min(b);
    }

    /// Joins all that lie close together.
    fn settle(&mut self) {
        for i in 0..self.tiles.len() {
            let (x, z) = self.tiles[i];
            // The other half of the neighbours looks here.
            for dx in 0..=TOGETHER {
                for dz in -TOGETHER..=TOGETHER {
                    if dx == 0 && dz <= 0 {
                        continue;
                    }
                    if let Some(&j) = self.of.get(&(x + dx, z + dz)) {
                        self.join(i, j);
                    }
                }
            }
        }
    }
}

/// The tiles a player may have chunks of, from corner to corner.
fn view_of(p: &Player) -> [(i32, i32); 2] {
    let (x, z) = p.center;
    let reach = view_distance();
    [
        tile_of((x - reach, z - reach)),
        tile_of((x + reach, z + reach)),
    ]
}

/// Whether players are so far from each other that the world may fall into parts at all.
fn spread_out(players: &entities::Entities<Player>) -> bool {
    let views: Vec<_> = players.values().map(view_of).collect();
    let Some((&first, mut rest)) = views.split_first().map(|(f, r)| (f, r.to_vec())) else {
        return false;
    };
    let close = |a: [(i32, i32); 2], b: [(i32, i32); 2]| {
        a[0].0 - b[1].0 <= TOGETHER
            && b[0].0 - a[1].0 <= TOGETHER
            && a[0].1 - b[1].1 <= TOGETHER
            && b[0].1 - a[1].1 <= TOGETHER
    };
    let mut known = vec![first];
    while let Some(one) = known.pop() {
        rest.retain(|&other| {
            let near = close(one, other);
            if near {
                known.push(other);
            }
            !near
        });
    }
    !rest.is_empty()
}

/// The threads that tick the parts, besides the world's own.
fn threads() -> &'static rayon::ThreadPool {
    static THREADS: OnceLock<rayon::ThreadPool> = OnceLock::new();
    THREADS.get_or_init(|| {
        // Some cores are for the other dimensions, for terrain and for the players.
        let cores = std::thread::available_parallelism().map_or(2, usize::from);
        rayon::ThreadPoolBuilder::new()
            .num_threads((cores / 2).clamp(1, 16))
            .thread_name(|i| format!("levitas-tick-{i}"))
            .stack_size(STACK)
            .build()
            .expect("threads start")
    })
}

/// Works each of many out, on several threads if there are enough of them. What comes of
/// them is in order.
pub(super) fn side_by_side<T, R>(all: Vec<T>, each: impl Fn(T) -> R + Sync + Send) -> Vec<R>
where
    T: Send,
    R: Send,
{
    if all.len() < ENOUGH {
        return all.into_iter().map(each).collect();
    }
    threads().install(|| all.into_par_iter().map(each).collect())
}

/// Calls a macro with the fields that hold entities.
macro_rules! entity_fields {
    ($call:ident) => {
        $call!(
            mobs,
            players,
            items,
            stills,
            arrows,
            orbs,
            falling_blocks,
            tnt,
            fireballs,
            thrown,
            bullets,
            bobbers,
            area_effect_clouds,
            evoker_fangs,
            boats,
            carts,
            rockets,
            hanging,
            armor_stands,
            crystals,
            eyes,
        )
    };
}

/// Calls a macro with the other fields that are in one place or another.
macro_rules! local_fields {
    ($call:ident) => {
        $call!(
            chunks,
            kept,
            kin_state,
            block_index,
            vibrations,
            circuits,
            pistons,
            block_entities,
            scheduled,
            fluid_ticks,
        )
    };
}

impl World {
    /// Runs phases of a tick, in several parts at once if the world falls into some.
    pub(super) fn in_regions(&mut self, work: Work, phases: fn(&mut World)) {
        let Some(mut route) = self.regions(work) else {
            return phases(self);
        };
        let mut parts = self.fall_apart(&mut route);
        let run = |part: &mut World| {
            let ids = part.part.as_ref().map(|p| p.ids);
            let before = SET_ASIDE.replace(ids);
            part.mobs.settle();
            phases(part);
            let left = SET_ASIDE.replace(before);
            if let (Some(p), Some(left)) = (&mut part.part, left) {
                p.ids = left;
            }
        };
        if self.one_by_one {
            parts.iter_mut().rev().for_each(run);
            phases(self);
        } else {
            #[cfg(test)]
            let rules = (crate::rules::here(), gamemodes::default_here());
            threads().in_place_scope(|scope| {
                for part in &mut parts {
                    let run = &run;
                    #[cfg(test)]
                    let rules = rules.clone();
                    scope.spawn(move |_| {
                        #[cfg(test)]
                        {
                            crate::rules::go_by(rules.0);
                            gamemodes::go_by(rules.1);
                        }
                        run(part);
                    });
                }
                phases(self);
            });
        }
        self.come_together(parts);
    }

    /// How many parts of the world mobs are ticked in, side by side.
    pub(super) fn region_count(&mut self) -> usize {
        self.regions(Work::Mobs).map_or(1, |r| r.parts)
    }

    /// Works out the regions: `None` if it is all one, or not worth the trouble.
    fn regions(&mut self, kind: Work) -> Option<Route> {
        if !spread_out(&self.players) {
            return None;
        }
        let mut r = Regions::default();
        for (tile, _) in self.chunks.tiles() {
            r.tile(tile);
        }
        // Whose order must not matter; the tiles came out of a hash map.
        r.tiles.sort_unstable();
        for (i, &tile) in r.tiles.iter().enumerate() {
            r.of.insert(tile, i);
        }
        for p in self.players.values() {
            let here = r.at(p.pos);
            let [(x0, z0), (x1, z1)] = view_of(p);
            for x in x0..=x1 {
                for z in z0..=z1 {
                    let seen = r.tile((x, z));
                    r.join(here, seen);
                }
            }
        }
        macro_rules! claim {
            ($($field:ident),* $(,)?) => {
                $(for (_, e) in self.$field.iter() {
                    r.at(e.place());
                })*
            };
        }
        entity_fields!(claim);
        // Raiders look for their raid wherever they are.
        for raid in self.raids.values() {
            r.at(raid.center);
        }
        let arena = self.fight.is_some().then(|| {
            // The dragon and its fight stay where the world is.
            let middle = r.tile((0, 0));
            for x in -TOGETHER..TOGETHER {
                for z in -TOGETHER..TOGETHER {
                    let near = r.tile((x, z));
                    r.join(middle, near);
                }
            }
            middle
        });
        r.settle();
        self.join_acquainted(&mut r);

        // What each has to do.
        let mut work = vec![0; r.tiles.len()];
        let mut add = |tile: (i32, i32), n: usize| {
            if let Some(&i) = r.of.get(&tile) {
                work[r.speaker(i)] += n;
            }
        };
        match kind {
            Work::Blocks => {
                for (tile, chunks) in self.chunks.tiles() {
                    add(tile, chunks);
                }
            }
            Work::Mobs => {
                for m in self.mobs.values() {
                    add(tile_of(m.chunk()), 8);
                }
            }
            Work::Things => {
                for item in self.items.values() {
                    add(tile_of(chunk_of(item.pos)), 1);
                }
                for chunk in self.block_index.chunks_with(Watch::Hopper) {
                    add(tile_of(chunk), 2);
                }
                for pos in self.pistons.places() {
                    add(tile_of(pos.chunk()), 4);
                }
            }
        }
        let stays = match arena {
            Some(middle) => r.speaker(middle),
            None => (0..work.len()).max_by_key(|&i| (work[i], std::cmp::Reverse(i)))?,
        };
        let mut route = Route::default();
        let mut moved = 0;
        let mut part_of = vec![0; work.len()];
        for (i, &w) in work.iter().enumerate() {
            if i != stays && w >= WORTH_MOVING {
                route.parts += 1;
                part_of[i] = route.parts;
                moved += w;
            }
        }
        if moved < WORTH_IT {
            return None;
        }
        for i in 0..r.tiles.len() {
            let part = part_of[r.speaker(i)];
            route.tiles.insert(r.tiles[i], part);
        }
        Some(route)
    }

    /// Joins the regions of entities that have to do with each other however far apart
    /// they are.
    fn join_acquainted(&self, r: &mut Regions) {
        let mut pairs: Vec<([f64; 3], [f64; 3])> = Vec::new();
        let place = |id: i32| {
            let player = self.players.get(&id).map(|p| p.pos);
            player
                .or_else(|| self.mobs.get(&id).map(|m| m.pos))
                .or_else(|| self.boats.get(&id).map(|b| b.pos))
                .or_else(|| self.carts.get(&id).map(|c| c.pos))
        };
        let anyone = |uuid: u128| {
            let player = self.players.values().find(|p| p.profile.uuid == uuid);
            let mob = || self.mobs.values().find(|m| m.uuid == uuid);
            player.map(|p| p.pos).or_else(|| mob().map(|m| m.pos))
        };
        for m in self.mobs.values() {
            if let Some(raid) = m.raid_id.and_then(|id| self.raids.get(&id)) {
                pairs.push((m.pos, raid.center));
            }
            kin::acquaintances(m, &mut |known| {
                let at = match known {
                    kin::Known::Id(id) => place(id),
                    kin::Known::Uuid(uuid) => anyone(uuid),
                    kin::Known::Place(pos) => Some(block_index::centre(pos)),
                };
                pairs.extend(at.map(|at| (m.pos, at)));
            });
        }
        for p in self.players.values() {
            // Whatever they look into knows that they do.
            if let Some(open) = &p.open {
                let blocks = open.view.parts().into_iter().map(|(pos, _)| pos);
                let lectern = match open.view {
                    View::Lectern(pos) => Some(pos),
                    _ => None,
                };
                for pos in blocks.chain(lectern) {
                    pairs.push((p.pos, block_index::centre(pos)));
                }
                if let View::Merchant(id) | View::CartChest(id, _) | View::Horse(id, _) = open.view
                {
                    pairs.extend(place(id).map(|at| (p.pos, at)));
                }
            }
            for id in p.riding.into_iter().chain(p.hurt_by.map(|(id, _)| id)) {
                pairs.extend(place(id).map(|at| (p.pos, at)));
            }
        }
        for item in self.items.values() {
            for id in item.thrower.into_iter().chain(item.brought_by) {
                pairs.extend(place(id).map(|at| (item.pos, at)));
            }
        }
        for (a, b) in pairs {
            // Mostly they are close to each other, and in one region anyway.
            if tile_of(chunk_of(a)) != tile_of(chunk_of(b)) {
                let known = |at| r.of.get(&tile_of(chunk_of(at))).copied();
                if let (Some(a), Some(b)) = (known(a), known(b)) {
                    r.join(a, b);
                }
            }
        }
    }

    /// Takes the parts out of the world that `route` tells.
    fn fall_apart(&mut self, route: &mut Route) -> Vec<World> {
        let mut parts: Vec<World> = (0..route.parts).map(|_| self.part()).collect();
        macro_rules! share_entities {
            ($($field:ident),* $(,)?) => {
                $(for (i, (part, share)) in
                    parts.iter_mut().zip(self.$field.share(route)).enumerate()
                {
                    for &id in share.keys() {
                        route.ids.insert(id, i + 1);
                    }
                    part.$field = share;
                })*
            };
        }
        entity_fields!(share_entities);
        macro_rules! share {
            ($($field:ident),* $(,)?) => {
                $(for (part, share) in parts.iter_mut().zip(self.$field.share(route)) {
                    part.$field = share;
                })*
            };
        }
        local_fields!(share);
        macro_rules! put {
            ($field:expr, $share:expr) => {
                for (part, share) in parts.iter_mut().zip($share) {
                    $field(part, share);
                }
            };
        }
        let r = &*route;
        put!(
            |w: &mut World, s| w.raids = s,
            share_map(&mut self.raids, r, |_, raid| r.point(raid.center))
        );
        put!(
            |w: &mut World, s| w.kept_entities = s,
            share_map(&mut self.kept_entities, r, |&chunk, _| r.chunk(chunk))
        );
        put!(
            |w: &mut World, s| w.fox_defences = s,
            share_list(&mut self.fox_defences, r, |&(victim, _)| r.entity(victim))
        );
        put!(
            |w: &mut World, s| w.open_crafters = s,
            share_list(&mut self.open_crafters, r, |&pos| r.block(pos))
        );
        put!(
            |w: &mut World, s| w.bell_alarms = s,
            share_list(&mut self.bell_alarms, r, |&(pos, _)| r.block(pos))
        );
        put!(
            |w: &mut World, s| w.redstone_dirty = s,
            share_list(&mut self.redstone_dirty, r, |&pos| r.block(pos))
        );
        put!(
            |w: &mut World, s| w.detectors = s,
            share_set(&mut self.detectors, r, |&pos| r.block(pos))
        );
        put!(|w: &mut World, s| w.crossing = s, self.crossing.share(r));

        // Everyone knows where the players of the others are.
        let places = |w: &World| -> Vec<([f64; 3], bool)> {
            let players = w.players.values();
            players.map(|p| (p.pos, p.takes_part())).collect()
        };
        let all: Vec<_> = std::iter::once(&*self).chain(&parts).map(places).collect();
        let elsewhere = |i: usize| {
            let others = all.iter().enumerate().filter(|&(j, _)| j != i);
            others.flat_map(|(_, p)| p).copied().collect()
        };
        for (i, part) in parts.iter_mut().enumerate() {
            part.part = Some(Part {
                elsewhere: elsewhere(i + 1),
                later: Vec::new(),
                ids: self.set_ids_aside(),
            });
        }
        self.part = Some(Part {
            elsewhere: elsewhere(0),
            ..Part::default()
        });
        parts
    }

    /// Entity IDs for a part.
    fn set_ids_aside(&mut self) -> (i32, i32) {
        let now = match SET_ASIDE.get() {
            Some((next, _)) => next,
            None => NEXT_ENTITY_ID.load(Ordering::Relaxed),
        };
        while let Some((next, end)) = self.spare_ids.pop_front() {
            if end - next >= FEW_IDS && now - end < OLD_IDS {
                return (next, end);
            }
        }
        let first = next_entity_ids(IDS);
        (first, first + IDS)
    }

    /// Takes the parts in again, and does what had to wait for that.
    fn come_together(&mut self, parts: Vec<World>) {
        let mine = self.part.take().unwrap_or_default();
        // Who already has what a part told everybody.
        let mut told: Vec<HashSet<i32>> = vec![self.players.keys().copied().collect()];
        let mut later = vec![mine.later];
        for mut part in parts {
            told.push(part.players.keys().copied().collect());
            let own = part.part.take().unwrap_or_default();
            later.push(own.later);
            self.spare_ids.push_back(own.ids);
            self.rejoin_part(part);
        }
        for (told, later) in told.into_iter().zip(later) {
            for what in later {
                self.do_later(what, &told);
            }
        }
    }

    fn rejoin_part(&mut self, mut part: World) {
        debug_assert!(part.acting.is_none() && part.retaliations.is_empty());
        // Chunks that came on the spot need not be read any more.
        macro_rules! rejoin {
            ($($field:ident),* $(,)?) => {
                $(self.$field.rejoin(std::mem::take(&mut part.$field));)*
            };
        }
        entity_fields!(rejoin);
        local_fields!(rejoin);
        self.crossing.rejoin(part.crossing);
        self.light.take_in(part.light);
        self.raids.extend(part.raids);
        self.next_raid_id = self.next_raid_id.max(part.next_raid_id);
        self.kept_entities.extend(part.kept_entities);
        self.dirty.extend(part.dirty);
        self.mob_chunks.extend(part.mob_chunks);
        self.unreadable.extend(part.unreadable);
        self.unreadable_entities.extend(part.unreadable_entities);
        self.fox_defences.extend(part.fox_defences);
        self.open_crafters.extend(part.open_crafters);
        self.bell_alarms.extend(part.bell_alarms);
        self.redstone_dirty.extend(part.redstone_dirty);
        self.detectors.extend(part.detectors);
        self.structure_cache.extend(part.structure_cache);
        self.maps.extend(part.maps);
        self.bolts.extend(part.bolts);
        self.orders.take_in(part.orders);
        self.structure_spots
            .get_mut()
            .rejoin(part.structure_spots.into_inner());
    }

    fn do_later(&mut self, what: Later, told: &HashSet<i32>) {
        match what {
            Later::Broadcast(f, except) => {
                for (&id, p) in self.players.iter_mut() {
                    if Some(id) != except && !told.contains(&id) {
                        p.deliver(&f);
                    }
                }
            }
            Later::Send(id, f) => {
                if let Some(p) = self.players.get_mut(&id) {
                    p.deliver(&f);
                }
            }
            Later::Announce(packet) => self.announce(packet),
            Later::SendAnywhere(name, packet) => self.send_anywhere(&name, packet),
            Later::Post(to, event) => self.post(to, event),
            Later::Count(holder, criterion, n) => self.count_for(&holder, &criterion, n),
            Later::OffTheBoard(uuid) => self.off_the_board(uuid),
            Later::PearlsGone(owner) => self.pearls_vanish(owner),
            Later::View(id) => self.update_view(id),
            Later::Reward(id, advancement) => self.reward(id, advancement),
        }
    }

    /// Notes something for when the world is in one piece again. `false` if it is.
    fn note(&mut self, what: impl FnOnce() -> Later) -> bool {
        let Some(part) = &mut self.part else {
            return false;
        };
        part.later.push(what());
        true
    }

    /// The players of the other parts get this as well.
    pub(super) fn tell_others(&mut self, f: &Frame, except: Option<i32>) {
        self.note(|| Later::Broadcast(f.clone(), except));
    }

    /// A player who is not here gets this, if they are in another part.
    pub(super) fn send_later(&mut self, id: i32, f: &Frame) {
        self.note(|| Later::Send(id, f.clone()));
    }

    // Each of these tells whether it has to wait.

    pub(super) fn announced_later(&mut self, packet: &Writer) -> bool {
        self.note(|| Later::Announce(packet.clone()))
    }

    pub(super) fn sent_anywhere_later(&mut self, name: &str, packet: &Writer) -> bool {
        self.note(|| Later::SendAnywhere(name.to_owned(), packet.clone()))
    }

    pub(super) fn counted_later(&mut self, holder: &str, criterion: &str, n: i32) -> bool {
        self.note(|| Later::Count(holder.to_owned(), criterion.to_owned(), n))
    }

    pub(super) fn off_the_board_later(&mut self, uuid: u128) -> bool {
        self.note(|| Later::OffTheBoard(uuid))
    }

    pub(super) fn pearls_gone_later(&mut self, owner: u128) -> bool {
        self.note(|| Later::PearlsGone(owner))
    }

    pub(super) fn viewed_later(&mut self, id: i32) -> bool {
        self.note(|| Later::View(id))
    }

    pub(super) fn rewarded_later(
        &mut self,
        id: i32,
        advancement: &'static super::advancements::Advancement,
    ) -> bool {
        self.note(|| Later::Reward(id, advancement))
    }

    /// Posts to another dimension later; gives the event back if that is now.
    pub(super) fn posted_later(&mut self, to: Dimension, event: Event) -> Option<Event> {
        let Some(part) = &mut self.part else {
            return Some(event);
        };
        part.later.push(Later::Post(to, event));
        None
    }

    /// Where the players are who are in other parts of the world right now, and whether
    /// they take part in the game.
    pub(super) fn players_elsewhere(&self) -> &[([f64; 3], bool)] {
        self.part.as_ref().map_or(&[], |p| &p.elsewhere)
    }

    /// Whether the world is not in one piece right now.
    pub(super) fn in_parts(&self) -> bool {
        self.part.is_some()
    }

    /// An empty part of this world.
    fn part(&mut self) -> World {
        World {
            dimension: self.dimension,
            links: self.links.clone(),
            tab: self.tab.clone(),
            board: self.board.clone(),
            glance: self.glance.clone(),
            functions: self.functions.clone(),
            sequences: self.sequences.clone(),
            pace: self.pace.clone(),
            searching: self.searching.clone(),
            border: self.border.clone(),
            dir: self.dir.clone(),
            storage: self.storage.clone(),
            entity_storage: self.entity_storage.clone(),
            biome_spawns: self.biome_spawns.clone(),
            structure_spawns: self.structure_spawns.clone(),
            darkened: self.darkened.clone(),
            spawn: self.spawn,
            next_raid_id: self.next_raid_id,
            phantom_timer: self.phantom_timer,
            terrain: self.terrain.clone(),
            generation: self.generation.clone(),
            day_time: self.day_time,
            clocks: self.clocks,
            spawn_look: self.spawn_look,
            weather: self.weather.clone(),
            seed: self.seed,
            kind: self.kind,
            loot: self.loot.clone(),
            recipes: self.recipes.clone(),
            rng: Rng::new(self.rng.next_u64()),
            tick: self.tick,
            still: self.still,
            part: None,
            spare_ids: Default::default(),
            one_by_one: self.one_by_one,
            forwarders: Default::default(),
            runner: Default::default(),
            forced: Default::default(),
            stills: Default::default(),
            portals: Default::default(),
            crossing: Default::default(),
            orders: Default::default(),
            mobs: Default::default(),
            acting: None,
            missile: None,
            blow: None,
            head_due: false,
            smashing: false,
            retaliations: Vec::new(),
            scarers: Vec::new(),
            fox_defences: Vec::new(),
            arrows: Default::default(),
            orbs: Default::default(),
            mob_chunks: Default::default(),
            kept_entities: Default::default(),
            unreadable_entities: Default::default(),
            structure_cache: Default::default(),
            chunks: Default::default(),
            dirty: Default::default(),
            kept: Default::default(),
            unreadable: Default::default(),
            players: Default::default(),
            items: Default::default(),
            falling_blocks: Default::default(),
            tnt: Default::default(),
            fireballs: Default::default(),
            thrown: Default::default(),
            bullets: Default::default(),
            open_crafters: Vec::new(),
            broken: None,
            kin_state: Default::default(),
            block_index: Default::default(),
            vibrations: Default::default(),
            bobbers: Default::default(),
            bolts: Vec::new(),
            structure_spots: Default::default(),
            area_effect_clouds: Default::default(),
            raids: Default::default(),
            evoker_fangs: Default::default(),
            boats: Default::default(),
            carts: Default::default(),
            rockets: Default::default(),
            bell_alarms: Vec::new(),
            hanging: Default::default(),
            armor_stands: Default::default(),
            crystals: Default::default(),
            gateways: Default::default(),
            detectors: Default::default(),
            eyes: Default::default(),
            fight: None,
            redstone_dirty: Vec::new(),
            circuits: Default::default(),
            pistons: Default::default(),
            block_entities: Default::default(),
            scheduled: Default::default(),
            generating: Default::default(),
            readers: None,
            reading: Default::default(),
            requests: 0,
            saving: Vec::new(),
            saving_at_once: 0,
            leaving: Vec::new(),
            leaving_at_once: 0,
            light: LightEngine::new(),
            fluid_ticks: Default::default(),
            maps: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::command_tests::{run, world};
    use super::super::mobs::MobKind;
    use super::*;
    use std::hash::{Hash, Hasher};

    const COMPANY: [&str; 12] = [
        "zombie",
        "skeleton",
        "creeper",
        "villager",
        "iron_golem",
        "wolf",
        "cow",
        "chicken",
        "bee",
        "enderman",
        "warden",
        "slime",
    ];

    /// Four players far from each other on a flat world, each with mobs and machines.
    fn spread() -> (World, Vec<mpsc::Receiver<Frame>>) {
        let mut w = world();
        // IDs of its own, as other tests take some meanwhile.
        SET_ASIDE.set(Some((5_000_000, 6_000_000)));
        w.rng = Rng::new(3);
        w.day_time = 18_000;
        let mut frames = Vec::new();
        for i in 0..4 {
            let (out, got) = mpsc::channel(1_000_000);
            let profile = crate::connection::Profile {
                name: format!("Bot{i}"),
                uuid: 100 + i as u128,
                properties: Vec::new(),
            };
            let x = f64::from(i) * 1_500.0 + 0.5;
            let mut p = Player::new(profile, out, [x, -60.0, 0.5]);
            p.level = 4;
            p.center = (x as i32 >> 4, 0);
            let id = 1_000_000 + i;
            w.players.insert(id, p);
            w.update_view(id);
            for n in 0..108 {
                let (dx, dz) = (n % 12 * 3 - 16, n / 12 * 3 - 12);
                let kind = COMPANY[n as usize % COMPANY.len()];
                run(&mut w, id, &format!("summon {kind} ~{dx} ~ ~{dz}"));
            }
            for line in [
                "setblock ~20 ~3 ~ water",
                "setblock ~24 ~ ~ redstone_block",
                "setblock ~25 ~ ~ piston[facing=up]",
                "setblock ~26 ~1 ~ sand",
                "setblock ~28 ~ ~ hopper{Items:[{Slot:0b,id:\"minecraft:beef\",count:9}]}",
                "summon tnt ~15 ~ ~15",
                "summon item ~3 ~ ~3 {Item:{id:\"minecraft:diamond\",count:3}}",
            ] {
                run(&mut w, id, line);
            }
            frames.push(got);
        }
        (w, frames)
    }

    fn after(ticks: u64, one_by_one: bool) -> (u64, Vec<u64>) {
        let (mut w, mut frames) = spread();
        w.one_by_one = one_by_one;
        let parts = w.regions(Work::Mobs).map(|r| r.parts);
        assert_eq!(parts, Some(3), "one region for each player");
        let mut all = levitas_world::hash::Quick::default();
        for _ in 0..ticks {
            w.tick();
            format!("{:?}", w.rng).hash(&mut all);
        }
        for m in w.mobs.values() {
            format!("{:?} {:?} {}", m.kind, m.pos, m.health).hash(&mut all);
        }
        for item in w.items.values() {
            format!("{:?}", item.pos).hash(&mut all);
        }
        for (_, chunk) in w
            .chunks
            .iter()
            .collect::<std::collections::BTreeMap<_, _>>()
        {
            for s in chunk.sections() {
                (0..4096).for_each(|i| s.get(i & 15, i >> 8, (i >> 4) & 15).hash(&mut all));
            }
        }
        let sent = frames.iter_mut().map(|got| {
            let mut n = 0;
            while let Ok(f) = got.try_recv() {
                f.hash(&mut all);
                n += 1;
            }
            n
        });
        let sent = sent.collect();
        (all.finish(), sent)
    }

    #[test]
    fn regions_side_by_side_do_what_they_do_one_by_one() {
        let side_by_side = after(80, false);
        assert!(side_by_side.1.iter().all(|&n| n > 500));
        assert_eq!(side_by_side, after(80, true));
    }

    #[test]
    fn who_knows_of_someone_far_away_is_of_their_region() {
        let (mut w, _frames) = spread();
        let wolf = w.mobs.ids_of([MobKind::Wolf])[0];
        let pet = w.mobs.get_mut(&wolf).unwrap();
        (pet.owner, pet.sitting) = (Some(103), false);
        let parts = w.regions(Work::Mobs).map(|r| r.parts);
        assert_eq!(
            parts,
            Some(2),
            "the wolf's region and that of its owner are one"
        );
        w.mobs.get_mut(&wolf).unwrap().sitting = true;
        assert_eq!(w.regions(Work::Mobs).map(|r| r.parts), Some(3));
    }

    #[test]
    fn everybody_hears_what_is_for_all() {
        let (mut w, mut frames) = spread();
        while frames.iter_mut().any(|got| got.try_recv().is_ok()) {}
        w.in_regions(Work::Mobs, |w| {
            // Once by each part: 4 packets for everybody, and one for somebody else.
            w.broadcast(Writer::packet(1), None);
            w.send(1_000_003, Writer::packet(2));
        });
        let counts = frames.iter_mut().map(|got| {
            let mut n = 0;
            while got.try_recv().is_ok() {
                n += 1;
            }
            n
        });
        assert_eq!(counts.collect::<Vec<_>>(), [4, 4, 4, 8]);
        assert!(w.part.is_none() && w.players.len() == 4);
    }

    #[test]
    fn what_a_player_left_behind_still_reaches_them() {
        let (mut w, mut frames) = spread();
        // The last one came from where the first one is a moment ago.
        let left = w.mobs.ids_near([0.5, -60.0, 0.5], 40.0);
        for id in &left {
            w.mobs.get_mut(id).unwrap().viewers.insert(1_000_003);
        }
        run(&mut w, 1_000_000, "summon ender_pearl ~ ~20 ~");
        w.thrown
            .values_mut()
            .for_each(|t| t.thrown_by(1_000_003, 103));
        assert_eq!(w.thrown.len(), 1);
        while frames[3].try_recv().is_ok() {}
        w.in_regions(Work::Mobs, |w| {
            for m in w.mobs.ids_near([0.5, -60.0, 0.5], 40.0) {
                let mob = w.mobs.remove(&m).unwrap();
                w.send_to_viewers(&mob, items::remove_entity(m));
            }
            if w.players.contains_key(&1_000_003) {
                w.pearls_vanish(103);
            }
        });
        assert!(w.thrown.is_empty());
        let mut got = 0;
        while frames[3].try_recv().is_ok() {
            got += 1;
        }
        assert_eq!(got, left.len() + 1);
    }

    #[test]
    fn ids_of_a_region_are_its_own() {
        let (mut w, _frames) = spread();
        static GIVEN: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());
        for _ in 0..3 {
            w.in_regions(Work::Mobs, |_| {
                let ids: Vec<i32> = (0..40).map(|_| next_entity_id()).collect();
                GIVEN.lock().unwrap().extend(ids);
            });
        }
        let given = GIVEN.lock().unwrap();
        let all: HashSet<i32> = given.iter().copied().collect();
        assert_eq!((given.len(), all.len()), (480, 480), "no two alike");
    }
}
