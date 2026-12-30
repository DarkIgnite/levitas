//! End gateways, following the Minecraft Wiki ("End Gateway", "End gateway (block)").
//!
//! Each death of the dragon opens one of twenty around the island (`end_fight.rs`). Who
//! or what enters one comes out on the outer islands: the first time, the gateway looks
//! for the edge of the outer islands that way (or makes a small island in the void) and
//! a second gateway opens there, linked back. Those that come with the terrain lead to
//! the platform where players first arrive. After sending someone off, a gateway glows
//! for two seconds and takes nobody else, as it does every two minutes by itself.
//!
//! Looking for a way out needs chunks that may not exist yet. Nothing waits for them:
//! a [`Trip`] goes on a step whenever the chunks it asked for are there, and its
//! travellers leave when it is done.
//!
//! The shape of a gateway and of the island made in the void are those of Pumpkin's
//! world generation (`pumpkin-world`, `end_gateway.rs` and `end_island.rs`), Copyright
//! the Pumpkin contributors, GPL-3.0.

use levitas_nbt::{Compound, Tag};

use super::block_index::{cell_of, centre, Watch};
use super::dimension::Dimension;
use super::*;

/// How long the beam of a new gateway shows, how long that of a teleport does (nobody
/// else goes through meanwhile), and how often it comes by itself.
const SPAWN_BEAM: i64 = 200;
const TELEPORT_BEAM: u32 = 40;
const BEAM_EVERY: i64 = 2400;
/// Where gateways of the terrain lead: the arrival platform.
const PLATFORM_EXIT: BlockPos = BlockPos {
    x: 100,
    y: 50,
    z: 0,
};
/// Gateways without data nearer than this to the middle are those of the dragon.
const INNER: i32 = 200;

/// The search for the outer islands, along the line from the middle through the gateway.
const SEARCH_FROM: i32 = 1024;
const SEARCH_LEAST: i32 = 768;
const SEARCH_MOST: i32 = 1280;
const SEARCH_STEP: i32 = 16;
/// Blocks at or below this do not make a chunk an island's.
const VOID_BELOW: i32 = 15;
const ISLAND_FLOOR: i32 = 30;
const VOID_ISLAND_Y: i32 = 75;
/// How far around the place found the second gateway may stand, and how high above it.
const SETTLE: i32 = 16;
const ABOVE_GROUND: i32 = 10;
/// How far from its exit someone comes out.
const LANDING: i32 = 5;

const LEVEL_EVENT_GATEWAY: i32 = 3000;
const BLOCK_EVENT_BEAM: u8 = 1;

/// A gateway in a loaded chunk.
#[derive(Debug, Clone, Default)]
pub(super) struct Gateway {
    age: i64,
    /// Ticks until it takes anyone again.
    cooldown: u32,
    /// Whether `exit` is meant to the block.
    exact: bool,
    exit: Option<BlockPos>,
}

/// Who or what is on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Traveller {
    Player(i32),
    Mob(i32),
    Item(i32),
    Boat(i32),
    Cart(i32),
    /// The player who threw a pearl into it.
    Thrower(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Coming in from afar while there is ground, so far out.
    Inwards(i32),
    /// Going out again while there is none.
    Outwards(i32),
    /// Choosing a place for the second gateway around this one.
    Settle(BlockPos),
    /// Coming out near this gateway.
    Land(BlockPos),
}

/// Travellers waiting for the chunks they go to.
#[derive(Debug)]
pub(super) struct Trip {
    from: BlockPos,
    step: Step,
    who: Vec<Traveller>,
}

/// What the module keeps in `World`.
#[derive(Default)]
pub(super) struct Gateways {
    known: HashMap<BlockPos, Gateway>,
    trips: Vec<Trip>,
    /// Gateways to open as soon as their chunk is there, with where they lead.
    due: Vec<(BlockPos, Option<BlockPos>)>,
}

impl Gateway {
    fn natural() -> Gateway {
        Gateway {
            age: SPAWN_BEAM + 1,
            cooldown: 0,
            exact: true,
            exit: Some(PLATFORM_EXIT),
        }
    }
}

fn gateway_state() -> u16 {
    BlockInfo::by_name("minecraft:end_gateway")
        .expect("End gateways exist")
        .default_state
}

/// A block one can stand on: a full one.
fn is_full(state: u16) -> bool {
    levitas_registry::collision_boxes(state).contains(&[0.0, 0.0, 0.0, 1.0, 1.0, 1.0])
}

fn data(pos: BlockPos, g: &Gateway) -> Compound {
    let mut nbt = Compound::new()
        .with("id", "minecraft:end_gateway")
        .with("x", pos.x)
        .with("y", pos.y)
        .with("z", pos.z)
        .with("Age", g.age);
    if g.exact {
        nbt.insert("ExactTeleport", true);
    }
    if let Some(e) = g.exit {
        nbt.insert("exit_portal", vec![e.x, e.y, e.z]);
    }
    nbt
}

impl World {
    /// Reads a gateway's block entity.
    pub(super) fn load_gateway(&mut self, pos: BlockPos, nbt: &Compound) {
        let exit = match nbt.int_array("exit_portal") {
            Some(&[x, y, z]) => Some(BlockPos::new(x, y, z)),
            // As before 1.20.5, and as world generation gives it.
            _ => nbt.compound("ExitPortal").and_then(|c| {
                Some(BlockPos::new(
                    c.int("X")? as i32,
                    c.int("Y")? as i32,
                    c.int("Z")? as i32,
                ))
            }),
        };
        let gateway = Gateway {
            age: nbt.get("Age").and_then(Tag::as_i64).unwrap_or(0),
            cooldown: 0,
            exact: nbt.int("ExactTeleport").unwrap_or(0) != 0,
            exit,
        };
        self.gateways.known.insert(pos, gateway);
    }

    /// The gateways of a chunk as they are saved.
    pub(super) fn gateways_nbt(&self, chunk: (i32, i32)) -> Vec<Compound> {
        let Some(here) = self.block_index.in_chunk(Watch::Gateway, chunk) else {
            return Vec::new();
        };
        here.iter()
            .filter_map(|&pos| Some(data(pos, self.gateways.known.get(&pos)?)))
            .collect()
    }

    pub(super) fn unload_gateways(&mut self, chunk: (i32, i32)) {
        self.gateways.known.retain(|p, _| p.chunk() != chunk);
    }

    /// The gateways, End portals and heads of a chunk, for its packet: clients draw none
    /// of them without a block entity.
    pub(super) fn portals_shown(
        &self,
        chunk: (i32, i32),
    ) -> Vec<(BlockPos, i32, Option<Compound>)> {
        use levitas_registry::block_entity_type::{END_GATEWAY, END_PORTAL, SKULL};
        let mut shown = Vec::new();
        if let Some(here) = self.block_index.in_chunk(Watch::Gateway, chunk) {
            shown.extend(here.iter().map(|&pos| {
                let g = self.gateways.known.get(&pos).cloned().unwrap_or_default();
                let nbt = Compound::new().with("Age", g.age);
                (pos, END_GATEWAY, Some(nbt))
            }));
        }
        if let Some(here) = self.block_index.in_chunk(Watch::Drawn, chunk) {
            let portal = BlockInfo::by_name("minecraft:end_portal").map(|b| b.default_state);
            shown.extend(here.iter().map(|&pos| {
                let is_portal = self.loaded_block(pos) == portal;
                (pos, if is_portal { END_PORTAL } else { SKULL }, None)
            }));
        }
        shown
    }

    /// Opens a gateway of the dragon at `pos`, at once or when its chunk is there.
    pub(super) fn open_gateway(&mut self, pos: BlockPos) {
        self.gateways.due.push((pos, None));
        self.open_due_gateways();
    }

    fn open_due_gateways(&mut self) {
        if self.gateways.due.is_empty() {
            return;
        }
        for (pos, exit) in std::mem::take(&mut self.gateways.due) {
            // Its frame reaches a block into the chunks beside it.
            if !self.chunks_around(pos, 1) {
                self.gateways.due.push((pos, exit));
                continue;
            }
            self.build_gateway(pos, exit);
        }
    }

    /// Whether the chunks within `reach` blocks of `pos` are in memory; asks for them.
    fn chunks_around(&mut self, pos: BlockPos, reach: i32) -> bool {
        let mut all = true;
        for x in (pos.x - reach) >> 4..=(pos.x + reach) >> 4 {
            for z in (pos.z - reach) >> 4..=(pos.z + reach) >> 4 {
                all &= self.ensure_chunk(x, z);
            }
        }
        all
    }

    /// The bedrock frame with the gateway in its middle.
    fn build_gateway(&mut self, pos: BlockPos, exit: Option<BlockPos>) {
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                for dy in -2i32..=2 {
                    let at = BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz);
                    let column = dx == 0 && dz == 0;
                    let state = if column && dy == 0 {
                        gateway_state()
                    } else if dy != 0
                        && if dy.abs() == 2 {
                            column
                        } else {
                            dx == 0 || dz == 0
                        }
                    {
                        block::BEDROCK
                    } else {
                        block::AIR
                    };
                    self.remove_block_entity(at);
                    self.set_block(at, state);
                }
            }
        }
        let gateway = Gateway {
            exit,
            ..Gateway::default()
        };
        self.gateways.known.insert(pos, gateway);
        self.level_event(LEVEL_EVENT_GATEWAY, pos, 0);
    }

    pub(super) fn tick_gateways(&mut self) {
        self.open_due_gateways();
        self.tick_trips();
        if self.block_index.is_empty(Watch::Gateway) {
            return;
        }
        let here = self.block_index.all(Watch::Gateway);
        if self.gateways.known.len() > here.len() {
            // Some were broken: one put there later starts anew.
            self.gateways.known.retain(|p, _| here.contains(p));
        }
        for pos in here {
            let end = self.dimension == Dimension::End;
            let g = self.gateways.known.entry(pos).or_insert_with(|| {
                // Without data: from the terrain, before Levitas knew them, or a
                // command's.
                if end && pos.x.abs().max(pos.z.abs()) > INNER {
                    Gateway::natural()
                } else {
                    Gateway::default()
                }
            });
            g.age += 1;
            if g.cooldown > 0 {
                g.cooldown -= 1;
                continue;
            }
            if g.age % BEAM_EVERY == 0 {
                self.gateway_glows(pos);
                continue;
            }
            if let Some(who) = self.first_in_gateway(pos) {
                self.enter_gateway(pos, who);
            }
        }
    }

    /// The purple beam of a teleport, during which nobody else gets through.
    fn gateway_glows(&mut self, pos: BlockPos) {
        if let Some(g) = self.gateways.known.get_mut(&pos) {
            g.cooldown = TELEPORT_BEAM;
        }
        self.dirty.insert(pos.chunk());
        self.broadcast(
            Writer::packet(clientbound::BLOCK_EVENT)
                .position(pos)
                .u8(BLOCK_EVENT_BEAM)
                .u8(0)
                .varint(i32::from(
                    levitas_registry::STATE_BLOCK[usize::from(gateway_state())],
                )),
            None,
        );
    }

    /// Someone or something touching the gateway at `pos`.
    fn first_in_gateway(&self, pos: BlockPos) -> Option<Traveller> {
        let min = [pos.x, pos.y, pos.z].map(f64::from);
        let inside = |at: [f64; 3], width: f64, height: f64| {
            let half = width / 2.0;
            at[0] + half > min[0]
                && at[0] - half < min[0] + 1.0
                && at[2] + half > min[2]
                && at[2] - half < min[2] + 1.0
                && at[1] + height > min[1]
                && at[1] < min[1] + 1.0
        };
        let waiting = |who: Traveller| self.gateways.trips.iter().any(|t| t.who.contains(&who));
        let player = self
            .players
            .iter()
            .filter(|(_, p)| {
                p.alive && p.mode != SPECTATOR && p.portal_cooldown == 0 && inside(p.pos, 0.6, 1.8)
            })
            // In a boat or cart they go with it.
            .map(|(&id, p)| match p.riding {
                Some(v) if self.boats.contains_key(&v) => Traveller::Boat(v),
                Some(v) if self.carts.contains_key(&v) => Traveller::Cart(v),
                _ => Traveller::Player(id),
            })
            .find(|&who| !waiting(who));
        if player.is_some() {
            return player;
        }
        // Riders come along with what they ride; bosses take no portals.
        let mob = self.mobs.iter().find(|(&id, m)| {
            let (w, h) = m.size();
            m.alive()
                && m.vehicle.is_none()
                && m.kind != super::mobs::MobKind::Wither
                && inside(m.pos, w, h)
                && !waiting(Traveller::Mob(id))
        });
        if let Some((&id, _)) = mob {
            return Some(Traveller::Mob(id));
        }
        let item = self
            .items
            .iter()
            .find(|(&id, i)| inside(i.pos(), 0.25, 0.25) && !waiting(Traveller::Item(id)));
        if let Some((&id, _)) = item {
            return Some(Traveller::Item(id));
        }
        let boat = self
            .boats
            .iter()
            .find(|(&id, b)| inside(b.pos, 1.375, 0.5625) && !waiting(Traveller::Boat(id)));
        if let Some((&id, _)) = boat {
            return Some(Traveller::Boat(id));
        }
        self.carts
            .iter()
            .find(|(&id, c)| inside(c.pos, 0.98, 0.7) && !waiting(Traveller::Cart(id)))
            .map(|(&id, _)| Traveller::Cart(id))
    }

    /// A pearl of player `thrower` flies through `at`. Returns whether a gateway there
    /// took it: the thrower goes through instead.
    pub(super) fn pearl_in_gateway(&mut self, at: [f64; 3], thrower: i32) -> bool {
        if self.block_index.is_empty(Watch::Gateway) {
            return false;
        }
        let pos = cell_of(at);
        let takes = self.loaded_block(pos) == Some(gateway_state())
            && self
                .gateways
                .known
                .get(&pos)
                .is_some_and(|g| g.cooldown == 0)
            && self.players.get(&thrower).is_some_and(|p| p.alive);
        if takes {
            self.enter_gateway(pos, Traveller::Thrower(thrower));
        }
        takes
    }

    fn enter_gateway(&mut self, pos: BlockPos, who: Traveller) {
        let Some(g) = self.gateways.known.get(&pos).cloned() else {
            return;
        };
        self.gateway_glows(pos);
        if let Some(trip) = self.gateways.trips.iter_mut().find(|t| t.from == pos) {
            trip.who.push(who);
            return;
        }
        let step = match g.exit {
            Some(exit) => Step::Land(exit),
            None if self.dimension == Dimension::End => Step::Inwards(SEARCH_FROM),
            // Elsewhere a gateway without an exit leads nowhere.
            None => return,
        };
        self.gateways.trips.push(Trip {
            from: pos,
            step,
            who: vec![who],
        });
        self.tick_trips();
    }

    fn tick_trips(&mut self) {
        if self.gateways.trips.is_empty() {
            return;
        }
        for mut trip in std::mem::take(&mut self.gateways.trips) {
            if !self.go_on(&mut trip) {
                self.gateways.trips.push(trip);
            }
        }
    }

    /// Takes a trip as far as the chunks in memory allow. Returns whether it is over.
    fn go_on(&mut self, trip: &mut Trip) -> bool {
        // Where the line through the gateway is `out` blocks from the middle.
        let far = f64::from(trip.from.x)
            .hypot(f64::from(trip.from.z))
            .max(1.0);
        let along = |out: i32| {
            BlockPos::new(
                (f64::from(trip.from.x) / far * f64::from(out)).floor() as i32,
                VOID_ISLAND_Y,
                (f64::from(trip.from.z) / far * f64::from(out)).floor() as i32,
            )
        };
        loop {
            match trip.step {
                Step::Inwards(out) => {
                    let (x, z) = along(out).chunk();
                    if !self.ensure_chunk(x, z) {
                        return false;
                    }
                    trip.step = if self.has_ground((x, z)) && out > SEARCH_LEAST {
                        Step::Inwards(out - SEARCH_STEP)
                    } else {
                        Step::Outwards(out)
                    };
                }
                Step::Outwards(out) => {
                    let place = along(out);
                    let (x, z) = place.chunk();
                    if !self.ensure_chunk(x, z) {
                        return false;
                    }
                    trip.step = if !self.has_ground((x, z)) && out < SEARCH_MOST {
                        Step::Outwards(out + SEARCH_STEP)
                    } else {
                        Step::Settle(self.ground_in((x, z)).unwrap_or(place))
                    };
                }
                Step::Settle(place) => {
                    if !self.chunks_around(place, SETTLE) || !self.ensure_origin(trip.from) {
                        return false;
                    }
                    if self.ground_in(place.chunk()).is_none() {
                        self.make_island(place);
                    }
                    let top = self.highest_around(place, SETTLE);
                    let exit = BlockPos::new(top.x, top.y + ABOVE_GROUND, top.z);
                    self.build_gateway(exit, Some(trip.from));
                    if let Some(g) = self.gateways.known.get_mut(&trip.from) {
                        g.exit = Some(exit);
                        self.dirty.insert(trip.from.chunk());
                    }
                    trip.step = Step::Land(exit);
                }
                Step::Land(exit) => {
                    if !self.chunks_around(exit, LANDING + 1) {
                        return false;
                    }
                    let exact = self.gateways.known.get(&trip.from).is_some_and(|g| g.exact);
                    let at = if exact {
                        let c = centre(exit);
                        [c[0], f64::from(exit.y), c[2]]
                    } else {
                        self.landing_near(exit)
                    };
                    for &who in &trip.who {
                        self.come_out(who, at);
                    }
                    return true;
                }
            }
        }
    }

    fn ensure_origin(&mut self, from: BlockPos) -> bool {
        let (x, z) = from.chunk();
        self.ensure_chunk(x, z)
    }

    /// Whether a loaded chunk has any block above the void.
    fn has_ground(&self, chunk: (i32, i32)) -> bool {
        let Some(c) = self.chunks.get(&chunk) else {
            return false;
        };
        c.sections().iter().enumerate().any(|(i, s)| {
            let bottom = MIN_Y + i as i32 * 16;
            bottom + 15 > VOID_BELOW && !s.is_empty()
        })
    }

    /// The south-east corner of a loaded chunk, if it has end stone with room above it
    /// anywhere (which vanilla then forgets to use, MC-173351).
    fn ground_in(&self, chunk: (i32, i32)) -> Option<BlockPos> {
        let c = self.chunks.get(&chunk)?;
        let end_stone = BlockInfo::by_name("minecraft:end_stone")?.default_state;
        for z in (0..16usize).rev() {
            for x in (0..16usize).rev() {
                for y in (ISLAND_FLOOR..=MAX_Y - 2).rev() {
                    if c.get(x, y, z) == end_stone
                        && !is_full(c.get(x, y + 1, z))
                        && !is_full(c.get(x, y + 2, z))
                    {
                        return Some(BlockPos::new(chunk.0 * 16 + 15, y, chunk.1 * 16 + 15));
                    }
                }
            }
        }
        None
    }

    /// A small island of end stone in the void, its top at `at`.
    fn make_island(&mut self, at: BlockPos) {
        let end_stone = BlockInfo::by_name("minecraft:end_stone")
            .expect("end stone exists")
            .default_state;
        let mut size = 4.0 + f64::from(self.rng.below(3));
        let mut y = at.y;
        while size > 0.5 {
            let r = size.ceil() as i32;
            for dx in -r..=r {
                for dz in -r..=r {
                    if f64::from(dx * dx + dz * dz) <= (size + 1.0) * (size + 1.0) {
                        self.set_block(BlockPos::new(at.x + dx, y, at.z + dz), end_stone);
                    }
                }
            }
            size -= f64::from(self.rng.below(2)) + 0.5;
            y -= 1;
        }
    }

    /// The highest full block within `reach` blocks sideways, the most north-western of
    /// equals; `at` itself with nothing there.
    fn highest_around(&self, at: BlockPos, reach: i32) -> BlockPos {
        let mut best: Option<BlockPos> = None;
        for x in at.x - reach..=at.x + reach {
            for z in at.z - reach..=at.z + reach {
                let above = best.map_or(MIN_Y, |b| b.y + 1);
                if let Some(y) = self.full_block_in(x, z, above) {
                    best = Some(BlockPos::new(x, y, z));
                }
            }
        }
        best.unwrap_or(at)
    }

    /// The highest full block of a column that is not bedrock, no lower than `least`.
    fn full_block_in(&self, x: i32, z: i32, least: i32) -> Option<i32> {
        let chunk = self.chunks.get(&BlockPos::new(x, 0, z).chunk())?;
        (least..=MAX_Y).rev().find(|&y| {
            let s = chunk.get((x & 15) as usize, y, (z & 15) as usize);
            !is_air(s) && s != block::BEDROCK && is_full(s)
        })
    }

    /// Where someone comes out near a gateway: on the highest full block around, but not
    /// right at it, else on top of it.
    fn landing_near(&self, gateway: BlockPos) -> [f64; 3] {
        let mut best: Option<BlockPos> = None;
        for x in gateway.x - LANDING..=gateway.x + LANDING {
            for z in gateway.z - LANDING..=gateway.z + LANDING {
                if (x - gateway.x).abs() <= 1 && (z - gateway.z).abs() <= 1 {
                    continue;
                }
                let above = best.map_or(MIN_Y, |b| b.y + 1);
                if let Some(y) = self.full_block_in(x, z, above) {
                    best = Some(BlockPos::new(x, y, z));
                }
            }
        }
        let on = best.unwrap_or(BlockPos::new(gateway.x, gateway.y + 1, gateway.z));
        let c = centre(on);
        [c[0], f64::from(on.y + 1), c[2]]
    }

    /// Puts a traveller down at the other end, if it is still there.
    fn come_out(&mut self, who: Traveller, at: [f64; 3]) {
        let sound = "minecraft:entity.player.teleport";
        match who {
            Traveller::Player(id) | Traveller::Thrower(id) => {
                if self.players.get(&id).is_none_or(|p| !p.alive) {
                    return;
                }
                self.get_off(id);
                let from = self.players[&id].pos;
                self.play_sound_at(sound, from, 1.0, 1.0, None);
                self.teleport(id, at);
                if let Some(p) = self.players.get_mut(&id) {
                    p.portal_cooldown = TELEPORT_BEAM;
                }
                self.play_sound_at(sound, at, 1.0, 1.0, None);
                let state = gateway_state();
                self.advance(id, super::advancements::Trigger::EnteredBlock(state));
            }
            Traveller::Mob(id) => {
                let Some(m) = self.mobs.get_mut(&id) else {
                    return;
                };
                m.pos = at;
                m.fall_distance = 0.0;
                m.path.clear();
                self.show_shoved(id, at, [0.0; 3]);
            }
            Traveller::Item(id) => {
                let Some(i) = self.items.get_mut(&id) else {
                    return;
                };
                i.shove(at, [0.0; 3]);
                self.show_shoved(id, at, [0.0; 3]);
            }
            Traveller::Boat(id) => {
                let Some(riders) = self.boats.get(&id).map(|b| [b.rider, b.second]) else {
                    return;
                };
                for rider in riders.into_iter().flatten() {
                    self.come_out(Traveller::Player(rider), at);
                }
                if let Some(b) = self.boats.get_mut(&id) {
                    b.pos = at;
                    b.vel = [0.0; 3];
                }
                self.show_shoved(id, at, [0.0; 3]);
                // Their clients know where the boat is now: back in, in the same order.
                for rider in riders.into_iter().flatten() {
                    self.board_boat(rider, id);
                }
            }
            Traveller::Cart(id) => {
                let Some(rider) = self.carts.get(&id).map(|c| c.rider) else {
                    return;
                };
                if let Some(rider) = rider {
                    self.come_out(Traveller::Player(rider), at);
                }
                if let Some(c) = self.carts.get_mut(&id) {
                    c.pos = at;
                    c.vel = [0.0; 3];
                }
                self.show_shoved(id, at, [0.0; 3]);
                if let Some(rider) = rider {
                    self.board_cart(rider, id);
                }
            }
        }
    }
}
