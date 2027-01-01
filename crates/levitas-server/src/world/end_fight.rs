//! The fight for the End, following the Minecraft Wiki ("Ender Dragon", "Exit portal",
//! "End spike", "ender_dragon_fight.dat").
//!
//! A second after someone first arrives, crystals stand on the ten pillars, the exit
//! portal's bedrock basin is built at the island's middle, and the dragon (`dragon.rs`)
//! takes off. Its boss bar, the fog and the music are for players within 192 blocks of
//! (0, 128, 0); while there are any, the chunks around the portal stay loaded and the
//! fight goes on, and without any it stands still and costs nothing. Its death opens the
//! portal, leaves an egg on it the first time, and opens one of twenty gateways
//! (`gateways.rs`).
//!
//! Four crystals around the open portal bring the dragon back: their beams go from pillar
//! to pillar, rebuilding each, and meet where the dragon appears. Breaking one of the
//! four in time calls it off.
//!
//! The state is saved as vanilla does, in `ender_dragon_fight.dat`; what older worlds
//! have (`DragonFight` in level.dat, Levitas' own `levitas_dragon.dat`) is taken over.
//! The wiki only says that the order in which gateways open depends on the world's seed;
//! Levitas shuffles by it. The roars of the summoning are the wiki's, but for the last
//! ones: it has them go on for two seconds, Pumpkin for one.
//!
//! The lengths of the stages (40 ticks a pillar) and the power of the blasts on the
//! pillars are Pumpkin's (`crates/pumpkin-core/src/world/dragon_fight.rs`), as is the
//! shape of a pillar's cage (`pumpkin-world`, `end_spike.rs`), Copyright the Pumpkin
//! contributors, GPL-3.0.

use std::fs;

use levitas_nbt::{Compound, Tag};
use levitas_registry::entity_type;

use super::crystals::Crystal;
use super::dimension::Dimension;
use super::dragon::{Dragon, Phase, MAX_HEALTH};
use super::saved_entities::{uuid_ints, uuid_of};
use super::*;
use crate::blocks::{offset, with, with_bool, Dir};

/// Players this near (0, 128, 0) are in the fight.
const FIGHT_RANGE: f64 = 192.0;
const FIGHT_CENTRE: [f64; 3] = [0.0, 128.0, 0.0];
/// Where a summoned dragon appears, and what the beams meet at.
const SUMMONED_AT: BlockPos = BlockPos { x: 0, y: 128, z: 0 };
/// The chunks around the middle kept loaded, and how many of them may be brought into
/// memory in a tick.
const ARENA: std::ops::Range<i32> = -8..8;
const LOADED_A_TICK: usize = 12;
/// Ticks between the first arrival and the dragon.
const FIRST_SPAWN_DELAY: u32 = 20;
const CRYSTAL_HEAL_RANGE: f64 = 32.0;
const HEAL_EVERY: u64 = 10;
const CRYSTAL_LOSS: f32 = 10.0;

const BOSS_ADD: i32 = 0;
const BOSS_REMOVE: i32 = 1;
const BOSS_HEALTH: i32 = 2;
const BOSS_PINK: i32 = 0;
/// A dark sky, boss music, and the End's fog.
const BOSS_FLAGS: u8 = 0x01 | 0x02 | 0x04;

const LEVEL_EVENT_ROARS: i32 = 3001;
/// The stages of a summoning, by name as saved, with their ticks.
const STAGES: [(&str, u32); 4] = [
    ("start", 1),
    ("preparing_to_summon_pillars", 101),
    ("summoning_pillars", 401),
    ("summoning_dragon", 101),
];
const SPIKE_TICKS: u32 = 40;
const SPIKE_BLAST: f32 = 5.0;
/// How far around the bedrock of a pillar's top things are cleared away.
const SPIKE_CLEARED: i32 = 10;

const FIGHT_FILE: &str = "ender_dragon_fight";
/// Where Levitas kept the fight before it wrote vanilla's file.
const OLD_FIGHT_FILE: &str = "levitas_dragon.dat";
/// The dragon as it is, in the fight's file; vanilla only looks for it in its chunk.
const KEPT_DRAGON: &str = "levitas:dragon";
/// How many gateways there are.
const GATEWAYS: i32 = 20;

/// The middles of the pillars, clockwise.
const SPIKE_CENTRES: [(i32, i32); 10] = [
    (42, 0),
    (33, 24),
    (12, 39),
    (-13, 39),
    (-34, 24),
    (-42, -1),
    (-34, -25),
    (-13, -40),
    (12, -40),
    (33, -25),
];

/// A pillar: where, how high its bedrock is, and what follows from that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Spike {
    x: i32,
    z: i32,
    height: i32,
}

impl Spike {
    /// The heights of the ten, from the smallest pillar to the largest.
    const HEIGHTS: [i32; 10] = [76, 79, 82, 85, 88, 91, 94, 97, 100, 103];

    fn size(self) -> i32 {
        ((self.height - 76) / 3).clamp(0, 9)
    }

    /// Blocks from its middle to its edge.
    fn radius(self) -> i32 {
        2 + self.size() / 3
    }

    fn caged(self) -> bool {
        matches!(self.size(), 1 | 2)
    }

    /// Where its crystal stands.
    fn crystal(self) -> [f64; 3] {
        [
            f64::from(self.x) + 0.5,
            f64::from(self.height + 1),
            f64::from(self.z) + 0.5,
        ]
    }
}

/// Bringing the dragon back.
#[derive(Debug, Clone, PartialEq)]
struct Summoning {
    /// Index in `STAGES`, and ticks since that stage began.
    stage: usize,
    time: u32,
    crystals: Vec<u128>,
}

/// The state of the End's dragon fight.
pub struct Fight {
    pub(super) dragon: Option<Dragon>,
    /// The exit portal's centre, at the level of its portal blocks.
    pub(super) podium: Option<BlockPos>,
    pub(super) killed: bool,
    /// Whether a dragon was ever killed here: the egg and most of the experience are for
    /// the first time.
    previously_killed: bool,
    /// Gateways still to open, by their number around the circle, the next one last.
    gateways: Vec<i32>,
    summoning: Option<Summoning>,
    /// The dragon's, also while it is not in memory.
    dragon_uuid: Option<u128>,
    /// A dragon the fight's file kept.
    kept: Option<Compound>,
    boss_bar: u128,
    /// Who has the boss bar and the dragon shown.
    viewers: HashSet<i32>,
    /// Whether the fight goes on and its chunks have to stay.
    held: bool,
    /// Ticks since the arena was ready without a dragon.
    waited: u32,
    /// Found out with the arena loaded: the pillars as they stand.
    spikes: Option<[Spike; 10]>,
    /// The crystal healing the dragon.
    healer: Option<i32>,
    /// What a world without a fight's file still needs: crystals on the pillars, at
    /// these places if it says so.
    crystals_due: Option<Option<Vec<[f64; 3]>>>,
    /// Whether to look around for signs of an earlier fight.
    scan: bool,
    /// Gateways owed to a world where the dragon died before Levitas had them.
    gateways_owed: u32,
}

impl Fight {
    pub(super) fn new(boss_bar: u128, gateways: Vec<i32>) -> Fight {
        Fight {
            dragon: None,
            podium: None,
            killed: false,
            previously_killed: false,
            gateways,
            summoning: None,
            dragon_uuid: None,
            kept: None,
            boss_bar,
            viewers: HashSet::default(),
            held: false,
            waited: 0,
            spikes: None,
            healer: None,
            crystals_due: None,
            scan: false,
            gateways_owed: 0,
        }
    }

    /// The client of `id` lost all it had shown: the dragon is sent again.
    pub(super) fn viewers_forget(&mut self, id: i32) {
        self.viewers.remove(&id);
    }

    /// Whether there is anything to do: a dragon alive or on its way.
    fn is_on(&self) -> bool {
        !self.killed
            || self.summoning.is_some()
            || self.unsettled()
            // Killed by a server that did not say where: crystals need to know.
            || self.podium.is_none()
    }

    /// Whether something is still to be made up for with the arena in memory, which its
    /// file could not tell after a restart.
    fn unsettled(&self) -> bool {
        self.scan || self.crystals_due.is_some() || self.gateways_owed > 0
    }
}

/// The twenty gateways in the order this world opens them, the first one last.
fn gateway_order(seed: i64) -> Vec<i32> {
    let mut rng = Rng::new(seed as u64 ^ 0x0E4D_6A7E);
    let mut order: Vec<i32> = (0..GATEWAYS).collect();
    for i in (1..order.len()).rev() {
        order.swap(i, rng.below(i as u32 + 1) as usize);
    }
    order
}

/// Where gateway `n` of the twenty is.
pub(super) fn gateway_spot(n: i32) -> BlockPos {
    let angle = std::f64::consts::TAU * f64::from(n) / f64::from(GATEWAYS);
    BlockPos::new(
        (96.0 * angle.cos()).floor() as i32,
        75,
        (96.0 * angle.sin()).floor() as i32,
    )
}

fn xyz(pos: BlockPos) -> Compound {
    Compound::new()
        .with("X", pos.x)
        .with("Y", pos.y)
        .with("Z", pos.z)
}

fn state_named(name: &str) -> u16 {
    BlockInfo::by_name(name)
        .expect("a known block")
        .default_state
}

impl World {
    /// Runs the fight while anyone is near enough.
    pub(super) fn tick_dragon_fight(&mut self) {
        if self.dimension != Dimension::End {
            return;
        }
        if self.fight.is_none() {
            if self.players.is_empty() {
                return;
            }
            self.fight = Some(self.load_fight());
        }
        let near: HashSet<i32> = self
            .players
            .iter()
            .filter(|(_, p)| {
                let d: f64 = (0..3).map(|i| (p.pos[i] - FIGHT_CENTRE[i]).powi(2)).sum();
                d <= FIGHT_RANGE * FIGHT_RANGE
            })
            .map(|(&id, _)| id)
            .collect();
        let on = !near.is_empty() && self.fight.as_ref().is_some_and(Fight::is_on);
        if let Some(f) = self.fight.as_mut() {
            f.held = on;
        }
        self.show_fight(&near);
        if !on || !self.arena_loaded() {
            return;
        }
        self.settle_fight();
        if self.fight.as_ref().is_some_and(|f| f.summoning.is_some()) {
            self.tick_summoning();
        } else {
            self.tick_fight();
        }
    }

    /// The chunks the fight keeps in memory, none while it stands still.
    pub(super) fn fight_chunks(&self) -> impl Iterator<Item = (i32, i32)> {
        let held = self.fight.as_ref().is_some_and(|f| f.held);
        ARENA
            .flat_map(|x| ARENA.map(move |z| (x, z)))
            .filter(move |_| held)
    }

    /// Whether the chunks of the fight are in memory; brings some of them in if not.
    fn arena_loaded(&mut self) -> bool {
        let missing: Vec<(i32, i32)> = ARENA
            .flat_map(|x| ARENA.map(move |z| (x, z)))
            .filter(|c| !self.chunks.contains_key(c))
            .collect();
        if missing.is_empty() {
            return true;
        }
        let mut brought = 0;
        for (x, z) in missing {
            // Those still to be generated are only asked for.
            if self.ensure_chunk(x, z) {
                brought += 1;
                if brought == LOADED_A_TICK {
                    break;
                }
            }
        }
        false
    }

    /// With the arena in memory for the first time: finds the portal and the pillars,
    /// and brings what an older world is missing.
    fn settle_fight(&mut self) {
        let Some(mut f) = self.fight.take() else {
            return;
        };
        if f.podium.is_none() {
            f.podium = Some(self.find_podium(&mut f));
        }
        if f.spikes.is_none() {
            f.spikes = Some(self.find_spikes());
        }
        if f.scan {
            f.scan = false;
            let gone: Vec<i32> = f.gateways.clone();
            f.gateways = gone
                .into_iter()
                .filter(|&n| {
                    self.loaded_block(gateway_spot(n))
                        .is_none_or(|s| crate::blocks::name(s) != "minecraft:end_gateway")
                })
                .collect();
        }
        let mut changed = false;
        if let Some(places) = f.crystals_due.take().filter(|_| !f.killed) {
            let places = places.unwrap_or_else(|| {
                let spikes = f.spikes.iter().flatten();
                spikes.map(|s| s.crystal()).collect()
            });
            for at in places {
                let taken = self.crystals.values().any(|c| {
                    let d: f64 = (0..3).map(|i| (c.pos[i] - at[i]).powi(2)).sum();
                    d < 2.0
                });
                if !taken {
                    self.spawn_crystal(at, true);
                }
            }
            changed = true;
        }
        while f.gateways_owed > 0 {
            f.gateways_owed -= 1;
            if let Some(n) = f.gateways.pop() {
                self.open_gateway(gateway_spot(n));
            }
            changed = true;
        }
        self.fight = Some(f);
        if changed {
            // All of it: the fight's file says that the crystals and gateways are there.
            self.save_all();
        }
    }

    /// Where the exit portal is: a standing one, or on the highest block of the middle.
    fn find_podium(&mut self, f: &mut Fight) -> BlockPos {
        let portal = |w: &World, y: i32| {
            [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().all(|&(x, z)| {
                w.loaded_block(BlockPos::new(x, y, z))
                    .is_some_and(|s| crate::blocks::name(s) == "minecraft:end_portal")
            })
        };
        if let Some(y) = (MIN_Y..=MAX_Y).rev().find(|&y| portal(self, y)) {
            if f.scan {
                f.killed = true;
                f.previously_killed = true;
            }
            return BlockPos::new(0, y, 0);
        }
        // An unopened one: its pillar is four high.
        let bedrock =
            |w: &World, y: i32| w.loaded_block(BlockPos::new(0, y, 0)) == Some(block::BEDROCK);
        if let Some(top) = (MIN_Y..=MAX_Y).rev().find(|&y| bedrock(self, y)) {
            if (1..4).all(|i| bedrock(self, top - i)) {
                return BlockPos::new(0, top - 3, 0);
            }
        }
        // With nothing there its base is at the bottom, at 0.
        BlockPos::new(0, self.highest_loaded(0, 0).unwrap_or(1), 0)
    }

    /// The pillars as the terrain has them, told by their bedrock; any that are gone get
    /// the heights left over.
    fn find_spikes(&self) -> [Spike; 10] {
        let seen = SPIKE_CENTRES.map(|(x, z)| {
            Spike::HEIGHTS
                .into_iter()
                .rev()
                .find(|&y| self.loaded_block(BlockPos::new(x, y, z)) == Some(block::BEDROCK))
        });
        let mut left: Vec<i32> = Spike::HEIGHTS
            .into_iter()
            .filter(|h| !seen.contains(&Some(*h)))
            .collect();
        let mut i = 0;
        SPIKE_CENTRES.map(|(x, z)| {
            let height = seen[i].or_else(|| left.pop()).unwrap_or(76);
            i += 1;
            Spike { x, z, height }
        })
    }

    /// The exit portal: a basin of bedrock on end stone with a pillar in the middle and
    /// a torch on each of its sides, filled once the dragon is dead.
    /// What was built in its way breaks and drops.
    fn build_podium(&mut self, centre: BlockPos, open: bool) {
        let portal = state_named("minecraft:end_portal");
        let end_stone = state_named("minecraft:end_stone");
        for x in -3i32..=3 {
            for z in -3i32..=3 {
                let far = x * x + z * z;
                if far > 12 {
                    continue;
                }
                let at = |dy: i32| BlockPos::new(centre.x + x, centre.y + dy, centre.z + z);
                let rim = far > 6;
                let middle = far == 0;
                self.set_part(at(-1), if rim { end_stone } else { block::BEDROCK });
                let level = if middle || rim {
                    block::BEDROCK
                } else if open {
                    portal
                } else {
                    block::AIR
                };
                self.set_part(at(0), level);
                for dy in 1..=3 {
                    if middle {
                        self.set_part(at(dy), block::BEDROCK);
                    } else if far != 1 || dy != 2 {
                        if let Some(s) = self.loaded_block(at(dy)).filter(|&s| !is_air(s)) {
                            self.pop_block(at(dy), s);
                        }
                        self.set_part(at(dy), block::AIR);
                    }
                }
            }
        }
        let torch = state_named("minecraft:wall_torch");
        for dir in Dir::HORIZONTAL {
            let at = offset(BlockPos::new(centre.x, centre.y + 2, centre.z), dir);
            self.set_part(at, with(torch, "facing", dir.name()));
        }
    }

    /// Sets a block of a structure, without a word when it is there already.
    fn set_part(&mut self, pos: BlockPos, state: u16) {
        if self.loaded_block(pos) == Some(state) {
            return;
        }
        self.remove_block_entity(pos);
        self.set_block_updating(pos, state);
    }

    /// Who comes into range gets the dragon and its boss bar, who leaves loses them.
    fn show_fight(&mut self, near: &HashSet<i32>) {
        let Some(f) = self.fight.as_mut() else {
            return;
        };
        let shown = f.dragon.is_some();
        let bar = f.boss_bar;
        let leaving: Vec<i32> = f
            .viewers
            .iter()
            .copied()
            .filter(|id| !shown || !near.contains(id))
            .collect();
        let coming: Vec<i32> = near
            .iter()
            .copied()
            .filter(|id| shown && !f.viewers.contains(id))
            .collect();
        if leaving.is_empty() && coming.is_empty() {
            return;
        }
        for id in &leaving {
            f.viewers.remove(id);
        }
        f.viewers.extend(&coming);
        let dragon = f.dragon.as_ref().map(|d| {
            let packets: Vec<Frame> = d.spawn_packets().into_iter().map(frame).collect();
            (d.id, packets, d.health)
        });
        for id in leaving {
            self.send(id, boss_remove(bar));
            if let Some((dragon, _, _)) = &dragon {
                self.send(id, items::remove_entity(*dragon));
            }
        }
        let Some((_, packets, health)) = dragon else {
            return;
        };
        for id in coming {
            self.send(
                id,
                Writer::packet(clientbound::BOSS_EVENT)
                    .uuid(bar)
                    .varint(BOSS_ADD)
                    .component(&crate::text::phrase("Ender Dragon"))
                    .f32(health / MAX_HEALTH)
                    .varint(BOSS_PINK)
                    .varint(0) // one bar
                    .u8(BOSS_FLAGS),
            );
            if let Some(p) = self.players.get_mut(&id) {
                for packet in &packets {
                    p.deliver(packet);
                }
            }
        }
    }

    /// Something about the dragon, for those who see it.
    pub(super) fn tell_fight_viewers(&mut self, packet: Writer) {
        let Some(f) = self.fight.as_ref() else {
            return;
        };
        let packet = frame(packet);
        for id in &f.viewers {
            if let Some(p) = self.players.get_mut(id) {
                p.deliver(&packet);
            }
        }
    }

    /// Takes the boss bar off a player leaving the End.
    pub(super) fn leave_fight(&mut self, id: i32) {
        let Some(f) = self.fight.as_mut() else {
            return;
        };
        if f.viewers.remove(&id) {
            let bar = f.boss_bar;
            self.send(id, boss_remove(bar));
        }
    }

    pub(super) fn dragon_health_changed(&mut self, dragon: &Dragon) {
        let Some(bar) = self.fight.as_ref().map(|f| f.boss_bar) else {
            return;
        };
        self.tell_fight_viewers(dragon.data_packet());
        self.tell_fight_viewers(
            Writer::packet(clientbound::BOSS_EVENT)
                .uuid(bar)
                .varint(BOSS_HEALTH)
                .f32(dragon.health.max(0.0) / MAX_HEALTH),
        );
    }

    /// Crystals standing on the pillars.
    fn crystals_on_pillars(&self) -> usize {
        let Some(spikes) = self.fight.as_ref().and_then(|f| f.spikes) else {
            return 0;
        };
        spikes
            .iter()
            .filter(|s| {
                let at = s.crystal();
                self.crystals.values().any(|c| {
                    (c.pos[0] - at[0]).abs() <= f64::from(s.radius())
                        && (c.pos[2] - at[2]).abs() <= f64::from(s.radius())
                        && (c.pos[1] - at[1]).abs() <= 3.0
                })
            })
            .count()
    }

    /// The dragon is alive, or has yet to appear for the first time.
    fn tick_fight(&mut self) {
        let Some(f) = self.fight.as_mut() else {
            return;
        };
        if f.killed {
            return;
        }
        let Some(podium) = f.podium else {
            return;
        };
        if f.dragon.is_none() {
            f.waited += 1;
            if f.waited >= FIRST_SPAWN_DELAY || f.kept.is_some() || f.dragon_uuid.is_some() {
                self.build_podium(podium, false);
                self.bring_dragon();
            }
            return;
        }
        let first = !f.previously_killed;
        self.heal_from_crystals();
        let crystals = self.crystals_on_pillars();
        let Some(dragon) = self.fight.as_mut().and_then(|f| f.dragon.take()) else {
            return;
        };
        let id = dragon.id;
        let dragon = self.tick_dragon(dragon, podium, crystals, first);
        match dragon {
            Some(d) => {
                if let Some(f) = self.fight.as_mut() {
                    f.dragon = Some(d);
                }
            }
            None => self.dragon_died(id, podium, first),
        }
    }

    /// Puts the dragon into the world: the one that was there, or a new one.
    fn bring_dragon(&mut self) {
        let (kept, uuid) = match self.fight.as_mut() {
            Some(f) => (f.kept.take(), f.dragon_uuid),
            None => return,
        };
        // Vanilla keeps it with the entities of the chunk it is in.
        let mut in_chunk = None;
        for (&chunk, entities) in &mut self.kept_entities {
            let before = entities.len();
            entities.retain(|e| {
                let it = e.str("id") == Some("minecraft:ender_dragon")
                    && (uuid.is_none() || e.int_array("UUID").and_then(uuid_of) == uuid);
                if it {
                    in_chunk = Some(e.clone());
                }
                !it
            });
            if entities.len() < before {
                // Saved again without it, or it would be back after its death.
                self.mob_chunks.insert(chunk);
            }
        }
        let dragon = kept
            .or(in_chunk)
            .and_then(|nbt| Dragon::from_nbt(&nbt, &mut self.rng))
            .unwrap_or_else(|| {
                let at = [0.5, f64::from(SUMMONED_AT.y), 0.5];
                Dragon::new(at, &mut self.rng)
            });
        if let Some(f) = self.fight.as_mut() {
            f.waited = 0;
            f.dragon_uuid = Some(dragon.uuid);
            f.dragon = Some(dragon);
            f.killed = false;
        }
    }

    /// The nearest crystal in range gives it a point of health every half second. The
    /// beam between them is drawn by clients themselves.
    fn heal_from_crystals(&mut self) {
        let every = self.tick.is_multiple_of(HEAL_EVERY);
        let Some(f) = self.fight.as_mut() else {
            return;
        };
        let healer_gone = f.healer.is_some_and(|c| !self.crystals.contains_key(&c));
        if !every && !healer_gone {
            return;
        }
        let Some(d) = f.dragon.as_mut().filter(|d| d.phase != Phase::Dying) else {
            f.healer = None;
            return;
        };
        let away = |c: &Crystal| [0, 1, 2].map(|i| (c.pos[i] - d.pos[i]).abs());
        f.healer = self
            .crystals
            .iter()
            .filter(|(_, c)| away(c).iter().all(|&v| v <= CRYSTAL_HEAL_RANGE))
            .min_by(|a, b| {
                let far = |c: &Crystal| away(c).iter().map(|v| v * v).sum::<f64>();
                far(a.1).total_cmp(&far(b.1))
            })
            .map(|(&id, _)| id);
        if !every || f.healer.is_none() || d.health >= MAX_HEALTH {
            return;
        }
        d.health = (d.health + 1.0).min(MAX_HEALTH);
        if let Some(d) = self.fight.as_mut().and_then(|f| f.dragon.take()) {
            self.dragon_health_changed(&d);
            if let Some(f) = self.fight.as_mut() {
                f.dragon = Some(d);
            }
        }
    }

    /// A crystal was destroyed: one that was healing the dragon hurts it, and the dragon
    /// goes for whoever did it.
    pub(super) fn crystal_destroyed(&mut self, id: i32, crystal: &Crystal, by: Option<i32>) {
        let Some(f) = self.fight.as_mut() else {
            return;
        };
        if f.healer == Some(id) {
            f.healer = None;
            self.hurt_dragon(CRYSTAL_LOSS, true, by);
        }
        let on_pillar = self.fight.as_ref().and_then(|f| f.spikes).is_some_and(|s| {
            s.iter().any(|s| {
                let at = s.crystal();
                (crystal.pos[0] - at[0]).hypot(crystal.pos[2] - at[2]) <= 8.0
                    && (crystal.pos[1] - at[1]).abs() <= 4.0
            })
        });
        if on_pillar {
            if let Some(d) = self.fight.as_mut().and_then(|f| f.dragon.as_mut()) {
                d.avenge(by);
            }
        }
    }

    fn dragon_died(&mut self, id: i32, podium: BlockPos, first: bool) {
        self.tell_fight_viewers(items::remove_entity(id));
        let next = match self.fight.as_mut() {
            Some(f) => {
                f.killed = true;
                f.previously_killed = true;
                f.dragon_uuid = None;
                f.healer = None;
                f.gateways.pop()
            }
            None => return,
        };
        self.build_podium(podium, true);
        if let Some(n) = next {
            self.open_gateway(gateway_spot(n));
        }
        if first {
            // On the highest block of the middle, if there is room above it.
            let top = self.highest_loaded(podium.x, podium.z).unwrap_or(podium.y);
            if top < MAX_Y {
                let at = BlockPos::new(podium.x, top + 1, podium.z);
                self.set_block_updating(at, block::DRAGON_EGG);
            }
        }
        // The portal, the egg and the gateway with it: were the fight saved alone, a crash
        // would leave a dead dragon and no way out.
        self.save_all();
    }

    /// Someone put a crystal down: with one on every side of the open portal, the dragon
    /// comes back.
    pub(super) fn crystal_placed(&mut self, _at: [f64; 3]) {
        if self.dimension != Dimension::End {
            return;
        }
        let Some(f) = self.fight.as_ref() else {
            return;
        };
        let Some(podium) = f
            .podium
            .filter(|_| f.killed && f.summoning.is_none() && f.dragon.is_none())
        else {
            return;
        };
        let mut four = Vec::new();
        for dir in Dir::HORIZONTAL {
            let [dx, _, dz] = dir.step().map(f64::from);
            // Anywhere on that side, not only in line with the pillar.
            let on_side = self.crystals.values().find(|c| {
                let to = [
                    c.pos[0] - f64::from(podium.x) - 0.5,
                    c.pos[1] - f64::from(podium.y),
                    c.pos[2] - f64::from(podium.z) - 0.5,
                ];
                let out = to[0] * dx + to[2] * dz;
                let along = (to[0] * dz).abs() + (to[2] * dx).abs();
                (out - 3.0).abs() < 0.6 && along < 1.6 && (to[1] - 1.0).abs() < 0.6
            });
            match on_side {
                Some(c) => four.push(c.uuid),
                None => return,
            }
        }
        // The portal closes and the egg is lost, if it is still there.
        self.build_podium(podium, false);
        let egg = BlockPos::new(podium.x, podium.y + 4, podium.z);
        if self.loaded_block(egg) == Some(block::DRAGON_EGG) {
            self.set_block_updating(egg, block::AIR);
        }
        if let Some(f) = self.fight.as_mut() {
            f.summoning = Some(Summoning {
                stage: 0,
                time: 0,
                crystals: four,
            });
        }
        self.save_fight();
    }

    /// One tick of summoning the dragon.
    fn tick_summoning(&mut self) {
        let Some(f) = self.fight.as_mut() else {
            return;
        };
        let (Some(podium), Some(spikes), Some(mut s)) = (f.podium, f.spikes, f.summoning.take())
        else {
            return;
        };
        let four: Vec<i32> = self
            .crystals
            .iter()
            .filter(|(_, c)| s.crystals.contains(&c.uuid))
            .map(|(&id, _)| id)
            .collect();
        if four.len() < s.crystals.len() || four.is_empty() {
            self.call_off(podium, &four);
            return;
        }
        let time = s.time;
        match s.stage {
            0 => {
                for &id in &four {
                    self.aim_crystal(id, Some(SUMMONED_AT));
                }
            }
            1 if matches!(time, 0 | 50 | 51 | 52) || time >= 95 => self.roar(),
            2 => {
                if let Some(&spike) = spikes.get((time / SPIKE_TICKS) as usize) {
                    if time.is_multiple_of(SPIKE_TICKS) {
                        let top = BlockPos::new(spike.x, spike.height + 1, spike.z);
                        for &id in &four {
                            self.aim_crystal(id, Some(top));
                        }
                    } else if time % SPIKE_TICKS == SPIKE_TICKS - 1 {
                        self.rebuild_spike(spike);
                    }
                }
            }
            3 => {
                if time == 0 {
                    for id in self.summoning_crystals(&spikes, &four) {
                        self.aim_crystal(id, Some(SUMMONED_AT));
                    }
                }
                if !(5..80).contains(&time) {
                    self.roar();
                }
            }
            _ => {}
        }
        s.time += 1;
        if s.time >= STAGES[s.stage].1 {
            s.stage += 1;
            s.time = 0;
        }
        if s.stage < STAGES.len() {
            if let Some(f) = self.fight.as_mut() {
                f.summoning = Some(s);
            }
            return;
        }
        // The four are used up, those on the pillars wake, and the dragon is there.
        for id in self.summoning_crystals(&spikes, &[]) {
            self.aim_crystal(id, None);
            if let Some(c) = self.crystals.get_mut(&id) {
                c.invulnerable = false;
            }
        }
        // All taken first, as a blast makes other crystals vanish. These spare the ground.
        let spent: Vec<Crystal> = four
            .into_iter()
            .filter_map(|id| self.take_crystal(id))
            .collect();
        for c in spent {
            self.blast(c.pos, 6.0, "End Crystal", false);
        }
        self.bring_dragon();
        let summoned = super::advancements::Trigger::SummonedEntity(entity_type::ENDER_DRAGON);
        let near: Vec<i32> = self
            .players
            .iter()
            .filter(|(_, p)| {
                let d: f64 = (0..3).map(|i| (p.pos[i] - FIGHT_CENTRE[i]).powi(2)).sum();
                d <= FIGHT_RANGE * FIGHT_RANGE
            })
            .map(|(&id, _)| id)
            .collect();
        for id in near {
            self.advance(id, summoned);
        }
        self.save_all();
    }

    /// The crystals on the pillars, and `four`.
    fn summoning_crystals(&self, spikes: &[Spike; 10], four: &[i32]) -> Vec<i32> {
        self.crystals
            .iter()
            .filter(|(id, c)| {
                four.contains(id)
                    || spikes.iter().any(|s| {
                        let at = s.crystal();
                        (0..3).all(|i| (c.pos[i] - at[i]).abs() < 2.0)
                    })
            })
            .map(|(&id, _)| id)
            .collect()
    }

    /// One of the four crystals is gone: nothing comes of it, and the portal opens again.
    fn call_off(&mut self, podium: BlockPos, left: &[i32]) {
        let spikes = self.fight.as_ref().and_then(|f| f.spikes);
        let mut all = left.to_vec();
        if let Some(spikes) = spikes {
            all = self.summoning_crystals(&spikes, left);
        }
        for id in all {
            self.aim_crystal(id, None);
            if let Some(c) = self.crystals.get_mut(&id) {
                c.invulnerable = false;
            }
        }
        self.build_podium(podium, true);
        self.save_all();
    }

    fn roar(&mut self) {
        self.level_event(LEVEL_EVENT_ROARS, SUMMONED_AT, 0);
    }

    /// Builds a pillar anew, with what was built around it gone, and its crystal on top.
    fn rebuild_spike(&mut self, spike: Spike) {
        let (x, z, top) = (spike.x, spike.z, spike.height);
        let old: Vec<i32> = self
            .crystals
            .iter()
            .filter(|(_, c)| {
                let at = spike.crystal();
                (0..3).all(|i| (c.pos[i] - at[i]).abs() < 2.0)
            })
            .map(|(&id, _)| id)
            .collect();
        for id in old {
            self.take_crystal(id);
        }
        let r = SPIKE_CLEARED;
        for dx in -r..=r {
            for dz in -r..=r {
                for y in top - r..=top + r {
                    self.set_part(BlockPos::new(x + dx, y, z + dz), block::AIR);
                }
            }
        }
        self.explode(
            [f64::from(x) + 0.5, f64::from(top), f64::from(z) + 0.5],
            SPIKE_BLAST,
            "End Crystal",
        );
        let r = spike.radius();
        for dx in -r..=r {
            for dz in -r..=r {
                let inside = dx * dx + dz * dz <= r * r + 1;
                for y in 0..=top + SPIKE_CLEARED {
                    let pos = BlockPos::new(x + dx, y, z + dz);
                    if inside && y < top {
                        self.set_part(pos, block::OBSIDIAN);
                    } else if y > 65 {
                        self.set_part(pos, block::AIR);
                    }
                }
            }
        }
        if spike.caged() {
            let bars = state_named("minecraft:iron_bars");
            for dx in -2i32..=2 {
                for dz in -2i32..=2 {
                    for dy in 0..=3 {
                        let (edge_x, edge_z) = (dx.abs() == 2, dz.abs() == 2);
                        let roof = dy == 3;
                        if !edge_x && !edge_z && !roof {
                            continue;
                        }
                        let (ns, ew) = (edge_x || roof, edge_z || roof);
                        let mut s = bars;
                        s = with_bool(s, "north", ns && dz != -2);
                        s = with_bool(s, "south", ns && dz != 2);
                        s = with_bool(s, "west", ew && dx != -2);
                        s = with_bool(s, "east", ew && dx != 2);
                        self.set_part(BlockPos::new(x + dx, top + dy, z + dz), s);
                    }
                }
            }
        }
        self.set_part(BlockPos::new(x, top, z), block::BEDROCK);
        let id = self.spawn_crystal(spike.crystal(), true);
        if let Some(c) = self.crystals.get_mut(&id) {
            c.invulnerable = true;
        }
        self.tick_crystals();
    }

    /// The dragon, saved with the chunk it is in.
    pub(super) fn saved_dragon(&self, chunk: (i32, i32)) -> Option<Compound> {
        let d = self.fight.as_ref()?.dragon.as_ref()?;
        (super::block_index::cell_of(d.pos).chunk() == chunk).then(|| d.to_nbt())
    }

    pub(super) fn dragon_chunk(&self) -> Option<(i32, i32)> {
        let d = self.fight.as_ref()?.dragon.as_ref()?;
        Some(super::block_index::cell_of(d.pos).chunk())
    }

    /// Whether a loaded entity is the dragon this world has in memory already.
    pub(super) fn dragon_loaded(&mut self, nbt: &Compound) -> bool {
        let ours = nbt.str("id") == Some("minecraft:ender_dragon")
            && self
                .fight
                .as_ref()
                .and_then(|f| f.dragon.as_ref())
                .is_some_and(|d| nbt.int_array("UUID").and_then(uuid_of) == Some(d.uuid));
        // It is not where that chunk says any more: the chunk is saved again without it.
        if let Some(at) = super::saved_entities::triple_of(nbt, "Pos").filter(|_| ours) {
            self.mob_chunks
                .insert(super::block_index::cell_of(at).chunk());
        }
        ours
    }

    /// The state of the fight as the world has it saved, in whatever form.
    fn load_fight(&mut self) -> Fight {
        let bar = super::crystals::random_uuid(&mut self.rng);
        let mut fight = Fight::new(bar, gateway_order(self.seed));
        let folder = self.dimension.folder(&self.dir);
        let data = super::storage::saved_data(&folder, FIGHT_FILE);
        if let Some(d) = data {
            read_fight(&mut fight, &d, false);
            return fight;
        }
        if let Some(old) = fs::read(folder.join(OLD_FIGHT_FILE))
            .ok()
            .and_then(|b| levitas_nbt::from_gzip(&b).ok())
        {
            read_levitas_fight(&mut fight, &old.1);
            return fight;
        }
        // Paper and Leaf give the End a level.dat of its own, beside the world.
        let mut levels = vec![self.dir.join("level.dat")];
        if let (Some(parent), Some(name)) = (self.dir.parent(), self.dir.file_name()) {
            let end = format!("{}_the_end", name.to_string_lossy());
            levels.insert(0, parent.join(end).join("level.dat"));
        }
        for path in levels {
            let level = fs::read(path)
                .ok()
                .and_then(|b| levitas_nbt::from_gzip(&b).ok());
            if let Some(d) = level
                .as_ref()
                .and_then(|(_, root)| root.compound("Data")?.compound("DragonFight"))
            {
                read_fight(&mut fight, d, true);
                return fight;
            }
        }
        fight.scan = true;
        fight.crystals_due = Some(None);
        fight
    }

    /// Saves the fight as 26.3 does.
    pub(super) fn save_fight(&self) {
        let Some(f) = &self.fight else {
            return;
        };
        if f.unsettled() {
            return; // what the world has now still says more than this could
        }
        let mut data = Compound::new()
            .with("dragon_killed", f.killed)
            .with("previously_killed", f.previously_killed)
            .with("needs_state_scanning", false)
            .with(
                "gateways",
                f.gateways.iter().map(|&n| Tag::Int(n)).collect::<Vec<_>>(),
            );
        if let Some(uuid) = f.dragon_uuid {
            data.insert("dragon_uuid", uuid_ints(uuid));
        }
        if let Some(p) = f.podium {
            data.insert("exit_portal_location", xyz(p));
        }
        if let Some(s) = &f.summoning {
            data.insert("respawn_stage", STAGES[s.stage.min(3)].0);
            data.insert("respawn_time", s.time as i32);
            data.insert(
                "respawn_crystals",
                s.crystals
                    .iter()
                    .map(|&u| Tag::IntArray(uuid_ints(u)))
                    .collect::<Vec<_>>(),
            );
        }
        if let Some(d) = f.dragon.as_ref().map(Dragon::to_nbt).or(f.kept.clone()) {
            data.insert(KEPT_DRAGON, d);
        }
        let folder = self.dimension.folder(&self.dir);
        if let Err(e) = super::storage::save_data(&folder, FIGHT_FILE, data) {
            tracing::error!("could not save the dragon fight: {e}");
        }
    }
}

fn boss_remove(bar: u128) -> Writer {
    Writer::packet(clientbound::BOSS_EVENT)
        .uuid(bar)
        .varint(BOSS_REMOVE)
}

/// Reads vanilla's fight: 26.3's file, or `old`, `DragonFight` in level.dat.
fn read_fight(f: &mut Fight, d: &Compound, old: bool) {
    let key = |new: &'static str, was: &'static str| if old { was } else { new };
    let flag = |k: &str| d.int(k).unwrap_or(0) != 0;
    f.killed = flag(key("dragon_killed", "DragonKilled"));
    f.previously_killed = f.killed || flag(key("previously_killed", "PreviouslyKilled"));
    f.dragon_uuid = d
        .int_array(key("dragon_uuid", "Dragon"))
        .and_then(uuid_of)
        .filter(|_| !f.killed);
    f.podium = d
        .compound(key("exit_portal_location", "ExitPortalLocation"))
        .and_then(|p| {
            Some(BlockPos::new(
                p.int("X")? as i32,
                p.int("Y")? as i32,
                p.int("Z")? as i32,
            ))
        })
        .or_else(|| {
            // As 1.20.2 and later wrote it.
            match d.int_array(key("exit_portal_location", "ExitPortalLocation"))? {
                &[x, y, z] => Some(BlockPos::new(x, y, z)),
                _ => None,
            }
        });
    let numbers = |k: &str| -> Option<Vec<i32>> {
        if let Some(a) = d.int_array(k) {
            return Some(a.to_vec());
        }
        let list = d.list(k)?;
        Some(
            list.iter()
                .filter_map(|t| Some(t.as_i64()? as i32))
                .collect(),
        )
    };
    match numbers(key("gateways", "Gateways")) {
        Some(left) => {
            f.gateways = left
                .into_iter()
                .filter(|n| (0..GATEWAYS).contains(n))
                .collect();
        }
        None => f.scan = true,
    }
    if flag(key("needs_state_scanning", "NeedsStateScanning")) {
        f.scan = true;
        f.crystals_due = Some(None);
    }
    f.kept = d.compound(KEPT_DRAGON).cloned().filter(|_| !f.killed);
    if let Some(crystals) = d.list("respawn_crystals").filter(|c| !c.is_empty()) {
        let crystals: Vec<u128> = crystals
            .iter()
            .filter_map(|t| match t {
                Tag::IntArray(v) => uuid_of(v),
                _ => None,
            })
            .collect();
        let mut time = d.int("respawn_time").unwrap_or(0).clamp(0, 10_000) as u32;
        let stage = d.str("respawn_stage").and_then(|s| {
            if s == "end" {
                // The dragon is due: the last tick of the last stage brings it.
                time = u32::MAX;
                return Some(STAGES.len() - 1);
            }
            STAGES.iter().position(|(n, _)| *n == s)
        });
        if let (Some(stage), true) = (stage, f.killed) {
            f.summoning = Some(Summoning {
                stage,
                time: time.min(STAGES[stage].1 - 1),
                crystals,
            });
        }
    }
}

/// Reads what Levitas wrote before: the crystals left, the dragon's health, the portal.
fn read_levitas_fight(f: &mut Fight, d: &Compound) {
    f.killed = d.int("DragonKilled").unwrap_or(0) != 0;
    f.previously_killed = f.killed;
    f.podium = d.int_array("Podium").and_then(|p| match p {
        &[x, y, z] => Some(BlockPos::new(x, y, z)),
        _ => None,
    });
    if f.killed {
        // There were no gateways then; the one its death earned opens now.
        f.gateways_owed = 1;
        return;
    }
    let at = |t: &Tag| -> Option<[f64; 3]> {
        let c = t.as_compound()?;
        Some([c.float("x")?, c.float("y")?, c.float("z")?])
    };
    let crystals = d.list("Crystals").unwrap_or_default();
    f.crystals_due = Some(Some(crystals.iter().filter_map(at).collect()));
    if let Some(health) = d.float("Health") {
        f.kept = Some(
            Compound::new()
                .with("id", "minecraft:ender_dragon")
                .with(
                    "Pos",
                    super::saved_entities::doubles([0.5, f64::from(SUMMONED_AT.y), 0.5]),
                )
                .with("Health", health as f32),
        );
    }
}
