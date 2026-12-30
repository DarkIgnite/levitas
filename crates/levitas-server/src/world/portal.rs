//! Nether portals in the world: lighting them, travelling through them, and finding or
//! building the portal on the other side, following the Minecraft Wiki (Nether portal,
//! "Portal search" and "Portal creation"; Nether Portal (block)).
//!
//! A player standing in a portal for 80 ticks (1 in creative; both are game rules) goes
//! to the other dimension, at coordinates divided by 8 going into the Nether and
//! multiplied by 8 coming back. There the nearest portal block counts, height included,
//! within a square reaching 16 blocks (Nether) or 128 blocks (elsewhere) each way, or
//! else a new portal is built close by. What goes through keeps its place in the
//! opening, scaled to the size of the other one. Portal blocks set down in the End lead
//! to the Nether too, though none can be lit there.
//!
//! Everything but players travels in `crossing.rs`; `portal_index.rs` knows where the
//! portals are.

use super::dimension::Dimension;
use super::portal_index::Search;
use super::*;
use crate::blocks::portal::{find_opening, Opening, MAX_SIZE};
use crate::blocks::{self, offset, prop, Dir};

/// Ticks away from any portal before one can take a player again.
pub(super) const PLAYER_COOLDOWN: u32 = 10;
const LEVEL_EVENT_TRAVEL: i32 = 1032;
/// A player's size, for their place in the opening.
pub(super) const PLAYER_SIZE: (f64, f64) = (0.6, 1.8);
/// How far a new portal may be from where the traveller should come out.
const BUILD_RADIUS: i32 = 16;
/// The world border as it is without `/worldborder`: travellers stay inside it.
const BORDER: (f64, f64) = (-29_999_984.0, 29_999_983.0);
/// A forced portal stands no lower than this, and this far below the top.
const FORCED_LOWEST: i32 = 70;
const FORCED_BELOW_TOP: i32 = 10;
/// Half the thickness of the portal's film, which is what has to be touched. The wiki
/// gives no figure; this is how thick it looks (4 of 16 pixels).
const HALF_FILM: f64 = 0.125;
/// One in this many random ticks of a portal block, for each step of difficulty above
/// Peaceful, brings a zombified piglin.
const PIGLIN_CHANCE: u32 = 2000;

/// A lit portal: the lowest corner of its opening (towards negative x or z), which way
/// it runs, and its size in blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Gate {
    pub corner: BlockPos,
    pub along_x: bool,
    pub width: i32,
    pub height: i32,
}

/// Where in a portal something went in: its place in the opening from 0 to 1, sideways
/// and up, and how far it was in front of or behind the film.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Entry {
    pub along_x: bool,
    side: f64,
    up: f64,
    across: f64,
}

impl Entry {
    /// The middle of the bottom of a portal along x.
    pub(super) const MIDDLE: Entry = Entry {
        along_x: true,
        side: 0.5,
        up: 0.0,
        across: 0.0,
    };

    /// The same place right in the film.
    pub(super) fn centred(self) -> Entry {
        Entry {
            across: 0.0,
            ..self
        }
    }
}

impl Gate {
    /// Where in this portal something of this size at `pos` is.
    pub(super) fn entry(self, pos: [f64; 3], (width, height): (f64, f64)) -> Entry {
        let (at, from, across) = if self.along_x {
            (
                pos[0],
                self.corner.x,
                pos[2] - f64::from(self.corner.z) - 0.5,
            )
        } else {
            (
                pos[2],
                self.corner.z,
                pos[0] - f64::from(self.corner.x) - 0.5,
            )
        };
        // The room left once its own size is taken off; none, and it is in the middle.
        let room = f64::from(self.width) - width;
        let side = if room > 0.0 {
            ((at - f64::from(from) - width / 2.0) / room).clamp(0.0, 1.0)
        } else {
            0.5
        };
        let room = f64::from(self.height) - height;
        let up = if room > 0.0 {
            ((pos[1] - f64::from(self.corner.y)) / room).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Entry {
            along_x: self.along_x,
            side,
            up,
            across: across.clamp(-0.5, 0.5),
        }
    }

    /// Where something of this size that went in at `entry` comes out of this one.
    pub(super) fn exit(self, entry: Entry, (width, height): (f64, f64)) -> [f64; 3] {
        let room = f64::from(self.width) - width;
        let side = if room > 0.0 {
            width / 2.0 + entry.side * room
        } else {
            f64::from(self.width) / 2.0
        };
        let up = entry.up * (f64::from(self.height) - height).max(0.0);
        let c = [self.corner.x, self.corner.y, self.corner.z].map(f64::from);
        if self.along_x {
            [c[0] + side, c[1] + up, c[2] + 0.5 + entry.across]
        } else {
            [c[0] + 0.5 + entry.across, c[1] + up, c[2] + side]
        }
    }
}

/// Whether going in at `entry` and out of `gate` turns the traveller a quarter.
pub(super) fn turns(entry: Entry, gate: Gate) -> bool {
    entry.along_x != gate.along_x
}

/// A velocity turned 90 degrees clockwise, as its owner's yaw is.
pub(super) fn turned(vel: [f64; 3]) -> [f64; 3] {
    [-vel[2], vel[1], vel[0]]
}

/// The box of something this big standing at `pos`.
pub(super) fn box_at(pos: [f64; 3], (width, height): (f64, f64)) -> ([f64; 3], [f64; 3]) {
    let half = width / 2.0;
    (
        [pos[0] - half, pos[1], pos[2] - half],
        [pos[0] + half, pos[1] + height, pos[2] + half],
    )
}

fn is_portal(state: u16) -> bool {
    blocks::name(state) == "minecraft:nether_portal"
}

fn obsidian() -> u16 {
    BlockInfo::by_name("minecraft:obsidian")
        .expect("obsidian exists")
        .default_state
}

fn along_x(state: u16) -> bool {
    prop(state, "axis") != Some("z")
}

impl World {
    /// Fire in a frame opening becomes a portal, anywhere but in the End. Returns
    /// whether it did.
    pub(super) fn try_light_portal(&mut self, pos: BlockPos) -> bool {
        if self.dimension == Dimension::End {
            return false;
        }
        let Some(opening) = find_opening(pos, &mut |q| self.block(q)) else {
            return false;
        };
        self.fill_portal(&opening);
        true
    }

    fn fill_portal(&mut self, opening: &Opening) {
        let portal = opening.portal_state();
        let blocks: Vec<BlockPos> = opening.blocks().collect();
        for &p in &blocks {
            self.set_block(p, portal);
        }
    }

    /// The whole portal the block at `pos` belongs to, if it is a portal block.
    pub(super) fn gate_at(&mut self, pos: BlockPos) -> Option<Gate> {
        let state = self.block(pos);
        if !is_portal(state) {
            return None;
        }
        let along = along_x(state);
        let side = if along { Dir::East } else { Dir::South };
        let mut run = |from: BlockPos, dir: Dir| {
            let mut at = from;
            let mut steps = 0;
            while steps < MAX_SIZE {
                let next = offset(at, dir);
                let state = self.block(next);
                if !is_portal(state) || along_x(state) != along {
                    break;
                }
                at = next;
                steps += 1;
            }
            (at, steps)
        };
        let (bottom, _) = run(pos, Dir::Down);
        let (corner, _) = run(bottom, side.opposite());
        let (_, wide) = run(corner, side);
        let (_, tall) = run(corner, Dir::Up);
        Some(Gate {
            corner,
            along_x: along,
            width: wide + 1,
            height: tall + 1,
        })
    }

    /// The Nether portal block a box touches, if any. Costs a look-up where no portal
    /// is near.
    pub(super) fn portal_touched(&self, min: [f64; 3], max: [f64; 3]) -> Option<BlockPos> {
        self.watched_in(block_index::Watch::NetherPortal, min, max, |pos, state| {
            let mut film = [
                [0.0, 0.0, 0.0],
                [1.0, 1.0, 1.0], // where the film starts and ends in the block
            ];
            let thin = if along_x(state) { 2 } else { 0 };
            film[0][thin] = 0.5 - HALF_FILM;
            film[1][thin] = 0.5 + HALF_FILM;
            let at = [pos.x, pos.y, pos.z].map(f64::from);
            (0..3).all(|i| min[i] < at[i] + film[1][i] && max[i] > at[i] + film[0][i])
        })
    }

    /// Players standing in portals count up, and go through when it is time. Those
    /// riding something go with it (`crossing.rs`).
    pub(super) fn tick_portals(&mut self) {
        let any = !self.block_index.is_empty(block_index::Watch::NetherPortal);
        let mut leaving = Vec::new();
        let ids: Vec<i32> = self
            .players
            .iter()
            .filter(|(_, p)| any || p.portal_cooldown > 0 || p.portal_ticks > 0)
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            let p = &self.players[&id];
            if !p.alive {
                continue;
            }
            let (min, max) = box_at(p.pos, PLAYER_SIZE);
            let inside = self.portal_touched(min, max);
            let p = self.players.get_mut(&id).expect("listed");
            let Some(block) = inside.filter(|_| p.riding.is_none()) else {
                p.portal_ticks = 0;
                p.portal_cooldown = p.portal_cooldown.saturating_sub(1);
                continue;
            };
            if p.portal_cooldown > 0 {
                // Only time spent out of portals counts.
                p.portal_cooldown = PLAYER_COOLDOWN;
                continue;
            }
            p.portal_ticks += 1;
            let delay = crate::rules::int(if p.mode == GAME_MODE_CREATIVE {
                "players_nether_portal_creative_delay"
            } else {
                "players_nether_portal_default_delay"
            });
            if i64::from(p.portal_ticks) >= i64::from(delay).max(1) {
                p.portal_ticks = 0;
                leaving.push((id, block));
            }
        }
        for (id, block) in leaving {
            self.go_through_portal(id, block);
        }
    }

    /// Where a Nether portal leads from `pos`: which dimension, and near where in it.
    /// Nowhere, if the game rules keep the Nether shut.
    pub(super) fn portal_leads(&self, pos: [f64; 3]) -> Option<(Dimension, [f64; 3])> {
        let (to, x, z) = if self.dimension == Dimension::Nether {
            (Dimension::Overworld, pos[0] * 8.0, pos[2] * 8.0)
        } else {
            if !crate::rules::bool("allow_entering_nether_using_portals") {
                return None;
            }
            (
                Dimension::Nether,
                (pos[0] / 8.0).floor(),
                (pos[2] / 8.0).floor(),
            )
        };
        Some((
            to,
            [
                x.clamp(BORDER.0, BORDER.1),
                pos[1],
                z.clamp(BORDER.0, BORDER.1),
            ],
        ))
    }

    fn go_through_portal(&mut self, id: i32, block: BlockPos) {
        let pos = self.players[&id].pos;
        let Some((to, target)) = self.portal_leads(pos) else {
            return;
        };
        let entry = self
            .gate_at(block)
            .map_or(Entry::MIDDLE, |g| g.entry(pos, PLAYER_SIZE));
        self.hand_over_through_portal(id, to, target, entry);
    }

    /// The portal a traveller that should come out near `near` comes out of: the
    /// closest one, or a new one running the way the one it went in does.
    pub(super) fn portal_exit(&mut self, near: [f64; 3], along_x: bool) -> Gate {
        let target = block_index::cell_of(self.border.within(near));
        match self.find_portal(target, true) {
            Search::Found(gate) => gate,
            _ => self.build_portal(target, along_x),
        }
    }

    /// Whether what it takes to come out near `near` is in memory, asking for what is
    /// not: the chunk of the portal there, or all those a new one could be built in.
    pub(super) fn portal_exit_ready(&mut self, near: [f64; 3]) -> bool {
        let target = block_index::cell_of(self.border.within(near));
        match self.find_portal(target, false) {
            Search::Found(_) => true,
            Search::Wait => false,
            Search::Nothing => {
                let chunk = |v: i32| v >> 4;
                let reach = BUILD_RADIUS + 3;
                let mut ready = true;
                for cx in chunk(target.x - reach)..=chunk(target.x + reach) {
                    for cz in chunk(target.z - reach)..=chunk(target.z + reach) {
                        self.crossing.hold((cx, cz), self.tick);
                        ready &= self.ensure_chunk(cx, cz);
                    }
                }
                ready
            }
        }
    }

    /// Builds a portal as close to `target` as there is a place for it: four blocks of
    /// floor in a row and three deep with four of air above, or else a row of four, or
    /// else at the target itself, on a ledge of obsidian in the air made for it.
    fn build_portal(&mut self, target: BlockPos, along_x: bool) -> Gate {
        let (lowest, height) = match self.dimension {
            Dimension::Overworld => (MIN_Y, MAX_Y + 1),
            Dimension::Nether => (0, 128),
            Dimension::End => (0, 256),
        };
        let along = if along_x { Dir::East } else { Dir::South };
        let step = |pos: BlockPos, long: i32, wide: i32, up: i32| {
            let (dx, dz) = if along_x { (long, wide) } else { (wide, long) };
            BlockPos::new(pos.x + dx, pos.y + up, pos.z + dz)
        };
        let corner = self
            .portal_spot(target, along_x, (lowest, height - 1))
            .unwrap_or_else(|| {
                let top = height - FORCED_BELOW_TOP;
                let corner = BlockPos::new(target.x, target.y.clamp(FORCED_LOWEST, top), target.z);
                for long in 0..2 {
                    for wide in -1..=1 {
                        self.set_block(step(corner, long, wide, -1), obsidian());
                        for up in 0..3 {
                            self.set_block(step(corner, long, wide, up), block::AIR);
                        }
                    }
                }
                corner
            });
        let gate = Gate {
            corner,
            along_x,
            width: 2,
            height: 3,
        };
        for long in -1..=2 {
            for up in -1..=3 {
                if !(0..2).contains(&long) || !(0..3).contains(&up) {
                    self.set_block(step(corner, long, 0, up), obsidian());
                }
            }
        }
        let opening = Opening {
            corner,
            along,
            width: gate.width,
            height: gate.height,
        };
        self.fill_portal(&opening);
        for long in -1..=2 {
            for up in -1..=3 {
                self.update_neighbors(step(corner, long, 0, up));
            }
        }
        gate
    }

    /// The closest place for a new portal to `target`: the lowest corner its opening
    /// would have.
    fn portal_spot(
        &mut self,
        target: BlockPos,
        along_x: bool,
        (lowest, highest): (i32, i32),
    ) -> Option<BlockPos> {
        // Where in each column four blocks of air stand on something to build on, for
        // the square with a margin for the frames that reach out of it.
        const MARGIN: i32 = 2;
        const SIDE: usize = (2 * (BUILD_RADIUS + MARGIN) + 1) as usize;
        let from = (
            target.x - BUILD_RADIUS - MARGIN,
            target.z - BUILD_RADIUS - MARGIN,
        );
        let mut columns: Vec<Vec<i32>> = Vec::with_capacity(SIDE * SIDE);
        for i in 0..SIDE as i32 {
            for j in 0..SIDE as i32 {
                let (x, z) = (from.0 + i, from.1 + j);
                let chunk = self.chunk(x >> 4, z >> 4);
                let mut floors = Vec::new();
                let mut air = 0;
                for y in (lowest..=highest).rev() {
                    let state = chunk.get((x & 15) as usize, y, (z & 15) as usize);
                    if airy(state) {
                        air += 1;
                        continue;
                    }
                    if air >= 4 && buildable(state) {
                        floors.push(y + 1);
                    }
                    air = 0;
                }
                columns.push(floors);
            }
        }
        let floor_at = |x: i32, z: i32, y: i32| {
            let (i, j) = ((x - from.0) as usize, (z - from.1) as usize);
            columns[i * SIDE + j].contains(&y)
        };
        let mut best: [Option<(i64, BlockPos)>; 2] = [None, None];
        for dx in -BUILD_RADIUS..=BUILD_RADIUS {
            for dz in -BUILD_RADIUS..=BUILD_RADIUS {
                let (x, z) = (target.x + dx, target.z + dz);
                if !self.border.contains(x, z) {
                    continue;
                }
                let i = ((x - from.0) as usize) * SIDE + (z - from.1) as usize;
                for &y in &columns[i] {
                    let away = |a: i32, b: i32| (i64::from(a) - i64::from(b)).pow(2);
                    let distance = away(x, target.x) + away(y, target.y) + away(z, target.z);
                    let closer = |found: Option<(i64, BlockPos)>| {
                        found.is_none_or(|(d, p)| (distance, y) < (d, p.y))
                    };
                    if !closer(best[0]) && !closer(best[1]) {
                        continue;
                    }
                    let row = |wide: i32| {
                        (-1..=2).all(|long| {
                            let (a, b) = if along_x { (long, wide) } else { (wide, long) };
                            floor_at(x + a, z + b, y)
                        })
                    };
                    if !row(0) {
                        continue;
                    }
                    let spot = Some((distance, BlockPos::new(x, y, z)));
                    if closer(best[0]) && row(-1) && row(1) {
                        best[0] = spot;
                    }
                    if closer(best[1]) {
                        best[1] = spot;
                    }
                }
            }
        }
        best[0].or(best[1]).map(|(_, pos)| pos)
    }

    pub(super) fn after_portal_arrival(&mut self, id: i32) {
        if let Some(p) = self.players.get_mut(&id) {
            p.portal_cooldown = PLAYER_COOLDOWN;
            p.portal_ticks = 0;
        }
        self.send(
            id,
            Writer::packet(clientbound::LEVEL_EVENT)
                .i32(LEVEL_EVENT_TRAVEL)
                .position(BlockPos::new(0, 0, 0))
                .i32(0)
                .bool(false),
        );
    }

    /// A random tick of a portal block: in the overworld a zombified piglin may step out
    /// of it, onto the portal's bottom. It cannot go back in for 15 seconds away from it.
    pub(super) fn portal_random_tick(&mut self, pos: BlockPos) {
        use crate::rules::Difficulty;
        let chance = match crate::rules::difficulty() {
            Difficulty::Peaceful => return,
            Difficulty::Easy => 1,
            Difficulty::Normal => 2,
            Difficulty::Hard => 3,
        };
        if self.dimension != Dimension::Overworld
            || !crate::rules::bool("spawn_mobs")
            || !crate::rules::bool("spawn_monsters")
            || self.rng.below(PIGLIN_CHANCE) >= chance
        {
            return;
        }
        let mut bottom = pos;
        while is_portal(self.block(offset(bottom, Dir::Down))) {
            bottom = offset(bottom, Dir::Down);
        }
        if !buildable(self.block(offset(bottom, Dir::Down))) {
            return;
        }
        let at = [
            f64::from(bottom.x) + 0.5,
            f64::from(bottom.y),
            f64::from(bottom.z) + 0.5,
        ];
        let mut mob = mobs::Mob::new(mobs::MobKind::ZombifiedPiglin, at, &mut self.rng);
        equipment::finalize_spawn(self, &mut mob);
        let id = next_entity_id();
        self.mobs.insert(id, mob);
        self.crossing.rest(id, crossing::ENTITY_COOLDOWN);
    }
}

/// Air, or something as good as air to put a portal in.
fn airy(state: u16) -> bool {
    is_air(state)
        || (block_has_tag(state, "minecraft:replaceable")
            && blocks::fluid::fluid_at(state).is_none())
}

/// Something a portal can stand on. The wiki leaves open what counts; this is whole
/// blocks that stay where they are.
fn buildable(state: u16) -> bool {
    blocks::sturdy(state, Dir::Up) && blocks::fluid::fluid_at(state).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    fn temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "levitas-portal-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        // A run long ago may have had the same process ID.
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn flat() -> NewWorld {
        NewWorld {
            kind: WorldKind::Flat,
            seed: Some(0),
        }
    }

    /// An obsidian frame around an opening of `width` by `height`, its bottom corner at
    /// (x, y, z).
    fn frame_of(w: &mut World, at: [i32; 3], along_x: bool, width: i32, height: i32) {
        for i in 0..width + 2 {
            for j in 0..height + 2 {
                if i == 0 || i == width + 1 || j == 0 || j == height + 1 {
                    let (dx, dz) = if along_x { (i, 0) } else { (0, i) };
                    let pos = BlockPos::new(at[0] + dx, at[1] + j, at[2] + dz);
                    w.set_block(pos, obsidian());
                }
            }
        }
    }

    fn build_frame(w: &mut World, x: i32, y: i32, z: i32) {
        frame_of(w, [x, y, z], true, 2, 3);
    }

    fn player(w: &mut World, at: [f64; 3]) -> i32 {
        let (out, frames) = mpsc::channel(100_000);
        std::mem::forget(frames);
        let id = next_entity_id();
        let profile = Profile {
            name: "Alice".to_owned(),
            uuid: 1,
            properties: Vec::new(),
        };
        w.players.insert(id, Player::new(profile, out, at));
        id
    }

    #[test]
    fn fire_in_a_frame_lights_it_and_breaking_the_frame_puts_it_out() {
        let (mut w, _) = World::new(temp_dir(), flat());
        w.chunk(0, 0);
        build_frame(&mut w, 2, -60, 2);
        let inside = BlockPos::new(3, -59, 2);
        let fire = crate::blocks::fire::fire_for(inside, &mut |q| w.block(q)).unwrap();
        w.light_fire(inside, fire);
        assert_eq!(blocks::name(w.block(inside)), "minecraft:nether_portal");
        assert!(matches!(w.find_portal(inside, true), Search::Found(_)));

        w.set_block(BlockPos::new(2, -58, 2), block::AIR);
        w.update_neighbors(BlockPos::new(2, -58, 2));
        assert!(is_air(w.block(inside)), "the portal went out");
        assert!(matches!(w.find_portal(inside, true), Search::Nothing));
    }

    #[test]
    fn portals_cannot_be_lit_in_the_end() {
        let (mut w, _) = World::new_in(temp_dir(), flat(), Dimension::End);
        w.chunk(0, 0);
        build_frame(&mut w, 2, 200, 2);
        assert!(!w.try_light_portal(BlockPos::new(3, 201, 2)));
    }

    #[tokio::test]
    async fn standing_in_a_portal_takes_players_to_a_portal_in_the_nether() {
        let dir = temp_dir();
        let (mut overworld, _) = World::new(dir.clone(), flat());
        let (mut nether, _) = World::new_in(dir, flat(), Dimension::Nether);
        let (tx, mut rx) = mpsc::channel(16);
        overworld.links.insert(Dimension::Nether, tx);
        overworld.chunk(0, 0);
        build_frame(&mut overworld, 2, -60, 2);
        overworld.try_light_portal(BlockPos::new(3, -59, 2));

        let id = player(&mut overworld, [4.0, -59.0, 2.5]);
        for _ in 0..80 {
            assert!(overworld.players.contains_key(&id), "not yet");
            overworld.tick_portals();
        }
        assert!(!overworld.players.contains_key(&id), "gone through");
        let Some(Event::Arrive(arrival)) = rx.recv().await else {
            panic!("no arrival");
        };
        nether.arrive(*arrival);
        let pos = nether.players[&id].pos;
        // From (4, 2.5) the Nether side is near (0, 0).
        assert!(pos[0].abs() < 20.0 && pos[2].abs() < 20.0, "{pos:?}");
        let feet = block_index::cell_of(pos);
        assert_eq!(blocks::name(nether.block(feet)), "minecraft:nether_portal");

        // Coming through again finds the same portal rather than building another.
        let gate = nether.gate_at(feet).unwrap();
        assert_eq!(nether.portal_exit([1.0, 70.0, 1.0], true), gate);
        // They stay until they have been out of the portal for a while.
        for _ in 0..200 {
            nether.tick_portals();
        }
        assert!(nether.players.contains_key(&id));
        assert_eq!(nether.players[&id].portal_cooldown, PLAYER_COOLDOWN);
    }

    #[test]
    fn the_game_rules_set_how_long_players_stand_and_can_shut_the_nether() {
        let (mut w, _) = World::new(temp_dir(), flat());
        w.chunk(0, 0);
        build_frame(&mut w, 2, -60, 2);
        w.try_light_portal(BlockPos::new(3, -59, 2));
        let id = player(&mut w, [4.0, -59.0, 2.5]);
        crate::rules::set("players_nether_portal_default_delay", "5").unwrap();
        for _ in 0..4 {
            w.tick_portals();
        }
        assert_eq!(w.players[&id].portal_ticks, 4);
        w.tick_portals();
        assert_eq!(w.players[&id].portal_ticks, 0, "time to go");
        assert!(w.portal_leads([80.0, 64.0, -9.0]).is_some());
        crate::rules::set("allow_entering_nether_using_portals", "false").unwrap();
        assert!(w.portal_leads([80.0, 64.0, -9.0]).is_none());
        crate::rules::set("allow_entering_nether_using_portals", "true").unwrap();
        crate::rules::set("players_nether_portal_default_delay", "80").unwrap();
    }

    #[test]
    fn coordinates_are_one_to_eight_and_stay_inside_the_border() {
        let (overworld, _) = World::new(temp_dir(), flat());
        let (nether, _) = World::new_in(temp_dir(), flat(), Dimension::Nether);
        let (end, _) = World::new_in(temp_dir(), flat(), Dimension::End);
        let (to, at) = overworld.portal_leads([80.5, 64.0, -9.0]).unwrap();
        assert_eq!((to, at), (Dimension::Nether, [10.0, 64.0, -2.0]));
        assert_eq!(end.portal_leads([80.5, 64.0, -9.0]).unwrap(), (to, at));
        let (to, at) = nether
            .portal_leads([4_000_000.0, 40.0, -4_000_000.0])
            .unwrap();
        assert_eq!(to, Dimension::Overworld);
        assert_eq!(at, [29_999_983.0, 40.0, -29_999_984.0]);
    }

    #[test]
    fn places_in_the_opening_are_kept_and_scaled() {
        let small = Gate {
            corner: BlockPos::new(10, 64, -3),
            along_x: true,
            width: 2,
            height: 3,
        };
        let big = Gate {
            corner: BlockPos::new(100, 30, 50),
            along_x: false,
            width: 6,
            height: 5,
        };
        let size = (1.0, 1.0);
        // Half a block off the middle of a two wide opening: at its very side.
        let entry = small.entry([11.5, 65.0, -2.4], size);
        assert!((entry.side - 1.0).abs() < 1e-9 && (entry.up - 0.5).abs() < 1e-9);
        assert_eq!(small.exit(entry, size), [11.5, 65.0, -2.4]);
        let out = big.exit(entry, size);
        assert!((out[0] - 100.6).abs() < 1e-9, "{out:?}");
        assert_eq!([out[1], out[2]], [32.0, 55.5]);
        assert!(turns(entry, big));
        // Too wide for one of them: into the middle, on the bottom.
        let out = small.exit(small.entry([10.2, 65.0, -2.5], (4.0, 4.0)), (4.0, 4.0));
        assert_eq!(out, [11.0, 64.0, -2.5]);
        // South turned clockwise is west.
        assert_eq!(turned([0.0, 0.1, 1.0]), [-1.0, 0.1, 0.0]);
    }

    #[test]
    fn the_closest_portal_counts_with_its_height() {
        let (mut w, _) = World::new(temp_dir(), flat());
        w.chunk(0, 0);
        // One straight below, far down, and one further off at the same height.
        build_frame(&mut w, 2, -60, 2);
        assert!(w.try_light_portal(BlockPos::new(3, -59, 2)));
        build_frame(&mut w, 60, 98, 2);
        assert!(w.try_light_portal(BlockPos::new(61, 99, 2)));
        let gate = w.portal_exit([3.0, 100.0, 2.0], true);
        assert_eq!(gate.corner, BlockPos::new(61, 99, 2));
        let gate = w.portal_exit([3.0, -40.0, 2.0], true);
        assert_eq!(gate.corner, BlockPos::new(3, -59, 2));
        // Out of reach, a new one is built instead.
        let gate = w.portal_exit([3.0 - 130.0, -40.0, 2.0], true);
        assert_eq!(gate.corner, BlockPos::new(-127, -60, 2));
    }

    #[test]
    fn new_portals_stand_in_the_ground_and_run_as_the_old_one() {
        let (mut w, _) = World::new(temp_dir(), flat());
        let gate = w.portal_exit([100.0, 70.0, 100.0], false);
        // The flat world's grass is at -61: the frame's bottom takes its place.
        assert_eq!(gate.corner, BlockPos::new(100, -60, 100));
        assert!(!gate.along_x);
        for (at, name) in [
            ([100, -61, 99], "minecraft:obsidian"),
            ([100, -57, 102], "minecraft:obsidian"),
            ([100, -58, 101], "minecraft:nether_portal"),
            ([100, -60, 98], "minecraft:air"),
        ] {
            assert_eq!(
                blocks::name(w.block(BlockPos::new(at[0], at[1], at[2]))),
                name
            );
        }
        assert_eq!(w.gate_at(BlockPos::new(100, -58, 101)), Some(gate));
    }

    #[test]
    fn without_any_floor_a_portal_is_forced_on_a_ledge() {
        let (mut w, _) = World::new_in(temp_dir(), flat(), Dimension::End);
        // Out in the void between the islands.
        let gate = w.portal_exit([500.0, 20.0, 0.0], true);
        assert_eq!(gate.corner, BlockPos::new(500, 70, 0));
        for (dx, dz) in [(0, -1), (1, -1), (0, 1), (1, 1)] {
            let at = BlockPos::new(500 + dx, 69, dz);
            assert_eq!(w.block(at), obsidian());
        }
    }

    #[test]
    fn portals_saved_with_their_chunks_are_known_again() {
        let dir = temp_dir();
        let (mut w, _) = World::new(dir.clone(), flat());
        w.chunk(0, 0);
        build_frame(&mut w, 2, -60, 2);
        assert!(w.try_light_portal(BlockPos::new(3, -59, 2)));
        // Unloaded with nobody near, saved, and loaded by another run.
        w.unload_unseen_chunks();
        assert!(w.chunks.is_empty());
        assert!(matches!(
            w.find_portal(BlockPos::new(20, -59, 20), true),
            Search::Found(g) if g.corner == BlockPos::new(3, -59, 2)
        ));
        w.unload_unseen_chunks();
        w.save_all();
        let (mut w, _) = World::new(dir.clone(), flat());
        let gate = w.portal_exit([20.0, -59.0, 20.0], true);
        assert_eq!(gate.corner, BlockPos::new(3, -59, 2));

        // A chunk with a portal nobody told us of is noticed as it loads.
        w.unload_unseen_chunks();
        let folder = Dimension::Overworld.folder(&dir);
        std::fs::remove_file(folder.join("levitas_portals.dat")).unwrap();
        let (mut w, _) = World::new(dir, flat());
        w.chunk(0, 0);
        let gate = w.portal_exit([20.0, -59.0, 20.0], true);
        assert_eq!(gate.corner, BlockPos::new(3, -59, 2));
    }

    #[test]
    fn portals_of_a_vanilla_world_are_found_in_its_poi_files() {
        use levitas_nbt::{Compound, Tag};
        let dir = temp_dir();
        let (mut w, _) = World::new(dir.clone(), flat());
        w.chunk(6, 0);
        build_frame(&mut w, 100, -60, 2);
        assert!(w.try_light_portal(BlockPos::new(101, -59, 2)));
        w.unload_unseen_chunks();
        let folder = Dimension::Overworld.folder(&dir);
        std::fs::remove_file(folder.join("levitas_portals.dat")).ok();
        let record = Compound::new()
            .with("type", "minecraft:nether_portal")
            .with("pos", vec![101, -59, 2])
            .with("free_tickets", 0);
        let section = Compound::new()
            .with("Valid", true)
            .with("Records", vec![Tag::Compound(record)]);
        let poi = Compound::new()
            .with("DataVersion", 1)
            .with("Sections", Compound::new().with("-4", section));
        RegionStorage::new(folder.join("poi"))
            .write(6, 0, &poi)
            .unwrap();
        let (mut w, _) = World::new(dir, flat());
        let gate = w.portal_exit([3.0, -59.0, 2.0], true);
        assert_eq!(gate.corner, BlockPos::new(101, -59, 2));
        assert_eq!((gate.width, gate.height), (2, 3));
    }

    #[test]
    fn zombified_piglins_step_out_of_overworld_portals() {
        use crate::rules::{set_difficulty, Difficulty};
        let (mut w, _) = World::new(temp_dir(), flat());
        w.chunk(0, 0);
        build_frame(&mut w, 2, -60, 2);
        let top = BlockPos::new(3, -57, 2);
        assert!(w.try_light_portal(top));
        let before = crate::rules::difficulty();
        set_difficulty(Difficulty::Hard);
        for _ in 0..20_000 {
            w.portal_random_tick(top);
        }
        set_difficulty(before);
        let come = w.mobs.len();
        // Thirty on average.
        assert!((8..70).contains(&come), "{come}");
        for (id, m) in &w.mobs {
            assert_eq!(m.pos, [3.5, -59.0, 2.5]);
            assert!(w.crossing.resting(*id), "they stay a while");
        }
    }

    #[test]
    fn blasts_and_water_put_portals_out() {
        let (mut w, _) = World::new(temp_dir(), flat());
        w.chunk(0, 0);
        build_frame(&mut w, 2, -60, 2);
        let inside = BlockPos::new(3, -59, 2);
        assert!(w.try_light_portal(inside));
        w.explode([3.5, -58.0, 5.5], 3.0, "Creeper");
        assert!(is_air(w.block(inside)), "a blast breaks it, not the frame");
        assert_eq!(w.block(BlockPos::new(3, -60, 2)), obsidian());
        assert!(w.try_light_portal(inside));
        w.set_block_updating(BlockPos::new(4, -57, 2), block::WATER);
        assert!(!is_portal(w.block(inside)));
    }
}
