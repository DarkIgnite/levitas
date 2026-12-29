//! Rabbit coats, the killer bunny, and rabbits raiding carrot crops.
//!
//! Behaviour follows the Minecraft Wiki (Rabbit):
//! - A rabbit's coat comes from the biome it spawns in: gold in
//!   `#minecraft:spawns_gold_rabbits` (deserts), white (80%) or white splotched (20%)
//!   in `#minecraft:spawns_white_rabbits` (snowy biomes), and brown (50%), salt (40%)
//!   or black (10%) anywhere else. One from a spawn egg or command takes its biome's on
//!   its first turn. A baby has one parent's coat (47.5% each) or, one time in twenty,
//!   the coat of the biome it is born in. Saved as vanilla's `RabbitType` (0 brown,
//!   1 white, 2 black, 3 white splotched, 4 gold, 5 salt) and sent in entity data.
//! - `RabbitType` 99 is the killer bunny: it is named "The Killer Bunny", has 8 armor,
//!   hunts survival players within 16 blocks (wolves when there is no player, and on
//!   Peaceful only wolves), and bites for 8 on Normal (5 on Easy, 12 on Hard). It does
//!   not flee players as other rabbits do, and is faster; hit, it runs off for a moment
//!   and then comes back.
//! - A rabbit named Toast looks like Toast: the client draws that from its name alone.
//! - With `mob_griefing` on and `MoreCarrotTicks` at 0, a rabbit seeks out a fully grown
//!   carrot crop within 16 blocks and eats from it: the crop loses a growth stage, and goes when
//!   none is left. `MoreCarrotTicks` is then 40, and falls by 0 to 2 a tick. Fleeing,
//!   love, a held carrot and a stretched lead come first; a crop it cannot walk to, or
//!   does not reach in time, is given up, and it looks again only after a while.

use levitas_nbt::Compound;

use super::farm_animals::UNSETTLED;
use super::mobs::{Mob, MobKind};
use super::pathfinding::{mob_feet, PathRules};
use super::survival::Damage;
use super::*;
use crate::blocks::{prop, with};
use crate::rules::Difficulty;

const DATA_RABBIT_TYPE: u8 = 18;
const SERIALIZER_VARINT: i32 = 1;

pub const BROWN: u8 = 0;
pub const WHITE: u8 = 1;
pub const BLACK: u8 = 2;
pub const WHITE_SPLOTCHED: u8 = 3;
pub const GOLD: u8 = 4;
pub const SALT: u8 = 5;
pub const KILLER: u8 = 99;

const KILLER_NAME: &str = "The Killer Bunny";
const KILLER_ARMOR: f32 = 8.0;
/// How far the killer bunny sees a player (or a wolf) to hunt.
const HUNT_RANGE: f64 = 16.0;
const BITE_REACH: f64 = 1.5;
const BITE_COOLDOWN: u32 = 20;

/// Ticks a rabbit waits after eating a carrot before it wants another.
const MORE_CARROT_TICKS: i32 = 40;
/// How far a rabbit looks for a ripe carrot.
const CARROT_SEARCH: i32 = 16;
/// Ticks between two looks: this many, and up to as many again.
const CARROT_SEARCH_EVERY: u32 = 200;
/// Ticks a rabbit tries to get to a carrot before it gives up.
const CARROT_TRY: u32 = 400;
/// How close it must get to eat.
const EAT_REACH: f64 = 1.0;
const CARROT_RIPE: u8 = 7;

/// A rabbit's own state, kept in `Mob::kin`.
#[derive(Clone, Copy, Default)]
struct RabbitState {
    more_carrot_ticks: i32,
    /// The ripe carrot it is going to eat, and the ticks left to get there.
    carrot: Option<BlockPos>,
    tries: u32,
    /// Ticks until it looks for a carrot again (`None` before its first turn).
    search_wait: Option<u32>,
}

fn state(mob: &mut Mob) -> &mut RabbitState {
    if !mob.kin.as_ref().is_some_and(|k| k.is::<RabbitState>()) {
        mob.kin = Some(Box::new(RabbitState::default()));
    }
    mob.kin
        .as_mut()
        .and_then(|k| k.downcast_mut::<RabbitState>())
        .expect("just set")
}

fn read_state(mob: &Mob) -> RabbitState {
    mob.kin
        .as_ref()
        .and_then(|k| k.downcast_ref::<RabbitState>())
        .copied()
        .unwrap_or_default()
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

fn feet(pos: [f64; 3]) -> BlockPos {
    BlockPos::new(
        pos[0].floor() as i32,
        pos[1].floor() as i32,
        pos[2].floor() as i32,
    )
}

/// Whether this rabbit is the killer bunny.
pub fn is_killer(mob: &Mob) -> bool {
    mob.kind == MobKind::Rabbit && mob.variant == KILLER
}

/// How much faster than other rabbits this one is: the killer bunny on the hunt is.
pub fn speed_factor(mob: &Mob) -> f64 {
    if is_killer(mob) && mob.panic == 0 {
        1.4
    } else {
        1.0
    }
}

fn in_biome_tag(biome: &str, tag: &str) -> bool {
    let Some(id) = SyncedRegistry::get("minecraft:worldgen/biome").and_then(|r| r.id_of(biome))
    else {
        return false;
    };
    levitas_registry::TagRegistry::get("minecraft:worldgen/biome")
        .is_some_and(|t| t.members(tag).contains(&i64::from(id)))
}

/// A coat for a rabbit spawning in `biome`.
pub fn coat_for(biome: &str, rng: &mut Rng) -> u8 {
    if in_biome_tag(biome, "minecraft:spawns_gold_rabbits") {
        GOLD
    } else if in_biome_tag(biome, "minecraft:spawns_white_rabbits") {
        if rng.below(5) == 0 {
            WHITE_SPLOTCHED
        } else {
            WHITE
        }
    } else {
        match rng.below(10) {
            0..=4 => BROWN,
            5..=8 => SALT,
            _ => BLACK,
        }
    }
}

fn type_data(id: i32, mob: &Mob) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_RABBIT_TYPE)
        .varint(SERIALIZER_VARINT)
        .varint(i32::from(mob.variant))
        .u8(0xFF)
}

/// Turns a rabbit into the killer bunny, named as in vanilla unless it has a name.
fn make_killer(mob: &mut Mob) {
    mob.variant = KILLER;
    if mob.name.is_none() {
        mob.name = crate::names::intern(KILLER_NAME);
    }
}

pub(super) fn spawned(w: &mut World, mob: &mut Mob, biome: &str) {
    mob.variant = coat_for(biome, &mut w.rng);
}

pub(super) fn tick(w: &mut World, id: i32, mob: &mut Mob) -> bool {
    if mob.variant == UNSETTLED {
        let at = feet(mob.pos);
        let biome = w.biome_at(at.x, at.y, at.z).unwrap_or_default();
        mob.variant = coat_for(&biome, &mut w.rng);
        w.send_to_viewers(mob, type_data(id, mob));
    }
    let s = state(mob);
    if s.more_carrot_ticks > 0 {
        s.more_carrot_ticks -= w.rng.below(3) as i32;
        s.more_carrot_ticks = s.more_carrot_ticks.max(0);
    }
    if is_killer(mob) && mob.panic == 0 && hunt(w, id, mob) {
        return false;
    }
    raid_carrots(w, mob);
    false
}

/// The killer bunny goes for a player close by, or a wolf. Returns whether it has prey.
fn hunt(w: &mut World, id: i32, mob: &mut Mob) -> bool {
    mob.attack_cooldown = mob.attack_cooldown.saturating_sub(1);
    let difficulty = crate::rules::difficulty();
    let player = (difficulty != Difficulty::Peaceful)
        .then(|| {
            w.players
                .iter()
                .filter(|(_, p)| p.alive && p.survival() && distance(p.pos, mob.pos) <= HUNT_RANGE)
                .min_by(|a, b| distance(a.1.pos, mob.pos).total_cmp(&distance(b.1.pos, mob.pos)))
                .map(|(&pid, p)| (pid, p.pos))
        })
        .flatten();
    let wolf = || {
        w.mobs
            .iter()
            .filter(|(_, m)| {
                m.alive() && m.kind == MobKind::Wolf && distance(m.pos, mob.pos) <= HUNT_RANGE
            })
            .min_by(|a, b| distance(a.1.pos, mob.pos).total_cmp(&distance(b.1.pos, mob.pos)))
            .map(|(&mid, m)| (mid, m.pos))
    };
    let (prey, at, is_player) = match player {
        Some((pid, at)) => (pid, at, true),
        None => match wolf() {
            Some((mid, at)) => (mid, at, false),
            None => return false,
        },
    };
    mob.target = Some(([at[0], at[2]], 20));
    mob.yaw = super::mobs::yaw_towards(mob.pos, at);
    if distance(at, mob.pos) <= BITE_REACH && mob.attack_cooldown == 0 {
        mob.attack_cooldown = BITE_COOLDOWN;
        w.play_sound_at("minecraft:entity.rabbit.attack", mob.pos, 1.0, 1.0, None);
        if is_player {
            // The bunny is out of `World::mobs` on its turn, so the difficulty is
            // applied here.
            let damage = match difficulty {
                Difficulty::Easy => 5.0,
                Difficulty::Hard => 12.0,
                _ => 8.0,
            };
            w.damage_from(prey, damage, Damage::Mob("Rabbit"), Some(id));
        } else {
            w.hit_mob(prey, 8.0, None, [0.0, 0.0], "minecraft:mob_attack");
        }
    }
    true
}

/// Whether `state` is a fully grown carrot crop.
fn ripe_carrot(state: u16) -> bool {
    crate::blocks::name(state) == "minecraft:carrots"
        && prop(state, "age").and_then(|a| a.parse::<u8>().ok()) == Some(CARROT_RIPE)
}

fn find_carrot(w: &World, at: [f64; 3]) -> Option<BlockPos> {
    let here = feet(at);
    let mut best: Option<(i32, BlockPos)> = None;
    for dy in -1..=1 {
        for dx in -CARROT_SEARCH..=CARROT_SEARCH {
            for dz in -CARROT_SEARCH..=CARROT_SEARCH {
                let d = dx * dx + dy * dy + dz * dz;
                if best.is_some_and(|(b, _)| b <= d) {
                    continue;
                }
                let pos = BlockPos::new(here.x + dx, here.y + dy, here.z + dz);
                if w.loaded_block(pos).is_some_and(ripe_carrot) {
                    best = Some((d, pos));
                }
            }
        }
    }
    best.map(|(_, pos)| pos)
}

/// Whether a rabbit at `pos` is close enough to eat from the crop.
fn in_reach(pos: [f64; 3], crop: BlockPos) -> bool {
    (f64::from(crop.x) + 0.5 - pos[0]).hypot(f64::from(crop.z) + 0.5 - pos[2]) <= EAT_REACH
        && (f64::from(crop.y) - pos[1]).abs() <= 1.1
}

/// Whether the rabbit can walk to the crop.
fn can_reach(w: &World, mob: &Mob, crop: BlockPos) -> bool {
    let height = mob.size().1.ceil() as i32;
    in_reach(mob.pos, crop)
        || w.find_path_for(mob_feet(mob), crop, height, PathRules::of(mob))
            .is_some_and(|path| path.last() == Some(&crop))
}

/// Forgets the carrot, and waits a while before looking for another.
fn give_up(w: &mut World, mob: &mut Mob) {
    let wait = CARROT_SEARCH_EVERY + w.rng.below(CARROT_SEARCH_EVERY);
    let s = state(mob);
    if s.carrot.take().is_some() {
        mob.path.clear();
    }
    state(mob).search_wait = Some(wait);
}

/// Goes after a ripe carrot crop and eats from it, unless something matters more.
fn raid_carrots(w: &mut World, mob: &mut Mob) {
    let s = *state(mob);
    // Rabbits loaded together do not all look on the same tick.
    let wait = match s.search_wait {
        Some(wait) => wait.saturating_sub(1),
        None => w.rng.below(CARROT_SEARCH_EVERY),
    };
    state(mob).search_wait = Some(wait);
    if s.carrot.is_none() && wait > 0 {
        return;
    }
    if s.more_carrot_ticks > 0
        || mob.panic > 0
        || mob.love > 0
        || mob.leash_pull
        || !crate::rules::bool("mob_griefing")
        || w.tempting_player(mob).is_some()
    {
        if state(mob).carrot.take().is_some() {
            mob.path.clear();
        }
        return;
    }
    let carrot = match s.carrot {
        Some(pos) if s.tries > 0 && w.loaded_block(pos).is_some_and(ripe_carrot) => {
            state(mob).tries -= 1;
            pos
        }
        Some(_) => return give_up(w, mob),
        None => match find_carrot(w, mob.pos).filter(|&pos| can_reach(w, mob, pos)) {
            Some(pos) => {
                let s = state(mob);
                s.carrot = Some(pos);
                s.tries = CARROT_TRY;
                mob.path.clear();
                pos
            }
            None => return give_up(w, mob),
        },
    };
    if !in_reach(mob.pos, carrot) {
        w.follow_path(mob, carrot);
        return;
    }
    // One growth stage eaten; the crop is gone when none is left.
    let Some(crop) = w.loaded_block(carrot) else {
        return;
    };
    let age: u8 = prop(crop, "age").and_then(|a| a.parse().ok()).unwrap_or(0);
    let next = if age == 0 {
        block::AIR
    } else {
        with(crop, "age", &(age - 1).to_string())
    };
    w.set_block_updating(carrot, next);
    w.level_event(
        super::falling::LEVEL_EVENT_BLOCK_BREAK,
        carrot,
        i32::from(crop),
    );
    state(mob).more_carrot_ticks = MORE_CARROT_TICKS;
    give_up(w, mob);
    mob.target = None;
}

/// The killer bunny's armor takes its share of a hit, as armor does for players.
pub(super) fn damage_taken(
    _w: &mut World,
    _id: i32,
    mob: &mut Mob,
    damage: f32,
    damage_type: &str,
    _attacker: Option<i32>,
) -> f32 {
    let bypasses = matches!(
        damage_type,
        "minecraft:magic"
            | "minecraft:starve"
            | "minecraft:fall"
            | "minecraft:drown"
            | "minecraft:out_of_world"
            | "minecraft:generic_kill"
            | "minecraft:wither"
            | "minecraft:on_fire"
            | "minecraft:in_wall"
    );
    if !is_killer(mob) || bypasses {
        return damage;
    }
    let reduction = (KILLER_ARMOR / 5.0)
        .max(KILLER_ARMOR - damage / 2.0)
        .min(20.0);
    damage * (1.0 - reduction / 25.0)
}

/// A baby has the coat of one parent, or one time in twenty its biome's.
pub(super) fn baby_made(rng: &mut Rng, a: &Mob, b: &Mob, baby: &mut Mob) {
    baby.variant = match rng.below(40) {
        0..=18 => a.variant,
        19..=37 => b.variant,
        _ => UNSETTLED,
    };
    if baby.variant == KILLER {
        make_killer(baby);
    }
}

pub(super) fn spawn_extras(id: i32, mob: &Mob) -> Vec<Writer> {
    if mob.variant == UNSETTLED {
        return Vec::new();
    }
    vec![type_data(id, mob)]
}

pub(super) fn write_nbt(mob: &Mob, nbt: &mut Compound) {
    let coat = if mob.variant == UNSETTLED {
        BROWN
    } else {
        mob.variant
    };
    nbt.insert("RabbitType", i32::from(coat));
    nbt.insert("MoreCarrotTicks", read_state(mob).more_carrot_ticks);
}

pub(super) fn read_nbt(mob: &mut Mob, nbt: &Compound) {
    // Types above 5 look brown, all but the killer's 99.
    mob.variant = match nbt.int("RabbitType").unwrap_or(0) {
        t @ 0..=5 => t as u8,
        99 => KILLER,
        _ => BROWN,
    };
    if mob.variant == KILLER {
        make_killer(mob);
    }
    state(mob).more_carrot_ticks = nbt.int("MoreCarrotTicks").unwrap_or(0).max(0) as i32;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    fn world_with_player() -> (World, i32) {
        let dir = std::env::temp_dir().join(format!(
            "levitas-rabbits-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        let (mut w, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        for cx in -1..=1 {
            for cz in -1..=1 {
                w.chunk(cx, cz);
            }
        }
        let (out, frames) = tokio::sync::mpsc::channel(100_000);
        std::mem::forget(frames);
        let alice = next_entity_id();
        let profile = Profile {
            name: "Alice".to_owned(),
            uuid: 11,
            properties: Vec::new(),
        };
        w.players
            .insert(alice, Player::new(profile, out, [40.5, -60.0, 40.5]));
        (w, alice)
    }

    #[test]
    fn coats_follow_the_biome() {
        let mut rng = Rng::new(7);
        for _ in 0..50 {
            assert_eq!(coat_for("minecraft:desert", &mut rng), GOLD);
            assert!(matches!(
                coat_for("minecraft:snowy_plains", &mut rng),
                WHITE | WHITE_SPLOTCHED
            ));
            assert!(matches!(
                coat_for("minecraft:flower_forest", &mut rng),
                BROWN | SALT | BLACK
            ));
        }
    }

    #[test]
    fn a_new_rabbit_settles_and_is_saved_as_rabbit_type() {
        let (mut w, _) = world_with_player();
        let mut rabbit = Mob::new(MobKind::Rabbit, [3.5, -60.0, 3.5], &mut w.rng);
        assert_eq!(rabbit.variant, UNSETTLED);
        tick(&mut w, 1, &mut rabbit);
        assert!(matches!(rabbit.variant, BROWN | SALT | BLACK), "plains");
        let mut nbt = Compound::new();
        write_nbt(&rabbit, &mut nbt);
        assert_eq!(nbt.int("RabbitType"), Some(i64::from(rabbit.variant)));
        let killer = Compound::new().with("RabbitType", 99);
        let mut back = Mob::new(MobKind::Rabbit, [3.5, -60.0, 3.5], &mut w.rng);
        read_nbt(&mut back, &killer);
        assert!(is_killer(&back));
        assert_eq!(back.name, Some(KILLER_NAME));
    }

    #[test]
    fn the_killer_bunny_bites_players_and_wears_armor() {
        let (mut w, alice) = world_with_player();
        let mut bunny = Mob::new(MobKind::Rabbit, [40.5, -60.0, 41.5], &mut w.rng);
        make_killer(&mut bunny);
        let before = w.players[&alice].health;
        tick(&mut w, 1, &mut bunny);
        assert!(bunny.target.is_some(), "hunting");
        assert!(w.players[&alice].health < before, "bitten");
        assert!(speed_factor(&bunny) > 1.0);
        let bitten = w.players[&alice].health;
        bunny.panic = 10;
        bunny.attack_cooldown = 0;
        tick(&mut w, 1, &mut bunny);
        assert_eq!(w.players[&alice].health, bitten, "runs off when hit");
        let hit = damage_taken(&mut w, 1, &mut bunny, 10.0, "minecraft:player_attack", None);
        assert!(hit < 10.0 && hit > 0.0);
        let mut plain = Mob::new(MobKind::Rabbit, [3.5, -60.0, 3.5], &mut w.rng);
        plain.variant = BROWN;
        assert_eq!(
            damage_taken(&mut w, 2, &mut plain, 10.0, "minecraft:player_attack", None),
            10.0
        );
    }

    #[test]
    fn rabbits_eat_ripe_carrots() {
        let (mut w, _) = world_with_player();
        let carrots = BlockInfo::by_name("minecraft:carrots")
            .unwrap()
            .default_state;
        let ripe = with(carrots, "age", "7");
        let pos = BlockPos::new(3, -60, 3);
        w.set_block(
            BlockPos::new(3, -61, 3),
            BlockInfo::by_name("minecraft:farmland")
                .unwrap()
                .default_state,
        );
        w.set_block(pos, ripe);
        let mut rabbit = Mob::new(MobKind::Rabbit, [3.5, -60.0, 3.5], &mut w.rng);
        rabbit.variant = BROWN;
        state(&mut rabbit).search_wait = Some(1);
        tick(&mut w, 1, &mut rabbit);
        assert_eq!(prop(w.block(pos), "age"), Some("6"));
        assert!(read_state(&rabbit).more_carrot_ticks > 0);
        // Not again until the ticks run out, and never an unripe crop.
        state(&mut rabbit).search_wait = Some(1);
        tick(&mut w, 1, &mut rabbit);
        assert_eq!(prop(w.block(pos), "age"), Some("6"));
        state(&mut rabbit).more_carrot_ticks = 0;
        state(&mut rabbit).search_wait = Some(1);
        tick(&mut w, 1, &mut rabbit);
        assert_eq!(prop(w.block(pos), "age"), Some("6"), "unripe");
    }

    /// Plants a ripe carrot crop at `pos`.
    fn plant(w: &mut World, pos: BlockPos) {
        let state = |name| BlockInfo::by_name(name).unwrap().default_state;
        let soil = BlockPos::new(pos.x, pos.y - 1, pos.z);
        w.set_block(soil, state("minecraft:farmland"));
        w.set_block(pos, with(state("minecraft:carrots"), "age", "7"));
    }

    /// One tick of a rabbit's own turn: its choices, then the walk.
    fn turn(w: &mut World, rabbit: &mut Mob) {
        w.think(rabbit);
        tick(w, 1, rabbit);
        w.step(rabbit);
    }

    #[test]
    fn rabbits_walk_to_a_carrot_and_eat() {
        let (mut w, _) = world_with_player();
        let pos = BlockPos::new(10, -60, 3);
        plant(&mut w, pos);
        let mut rabbit = Mob::new(MobKind::Rabbit, [3.5, -60.0, 3.5], &mut w.rng);
        rabbit.variant = BROWN;
        state(&mut rabbit).search_wait = Some(1);
        for _ in 0..CARROT_TRY {
            turn(&mut w, &mut rabbit);
            if prop(w.block(pos), "age") == Some("6") {
                return;
            }
        }
        panic!("never got there: {:?}", rabbit.pos);
    }

    #[test]
    fn a_scared_rabbit_leaves_the_carrot() {
        let (mut w, alice) = world_with_player();
        let pos = BlockPos::new(7, -60, 8);
        plant(&mut w, pos);
        // The carrot lies towards the player.
        w.players.get_mut(&alice).unwrap().pos = [6.5, -60.0, 8.5];
        let mut rabbit = Mob::new(MobKind::Rabbit, [9.5, -60.0, 8.5], &mut w.rng);
        rabbit.variant = BROWN;
        state(&mut rabbit).carrot = Some(pos);
        state(&mut rabbit).tries = CARROT_TRY;
        for _ in 0..40 {
            turn(&mut w, &mut rabbit);
        }
        assert!(read_state(&rabbit).carrot.is_none());
        assert!(rabbit.pos[0] > 10.0, "ran away: {:?}", rabbit.pos);
        assert_eq!(prop(w.block(pos), "age"), Some("7"), "uneaten");
    }

    #[test]
    fn love_and_a_held_carrot_come_before_the_field() {
        let (mut w, alice) = world_with_player();
        let pos = BlockPos::new(7, -60, 8);
        plant(&mut w, pos);
        let mut rabbit = Mob::new(MobKind::Rabbit, [3.5, -60.0, 8.5], &mut w.rng);
        rabbit.variant = BROWN;
        rabbit.love = 600;
        state(&mut rabbit).carrot = Some(pos);
        state(&mut rabbit).tries = CARROT_TRY;
        tick(&mut w, 1, &mut rabbit);
        assert!(rabbit.target.is_none() && read_state(&rabbit).carrot.is_none());
        rabbit.love = 0;
        let p = w.players.get_mut(&alice).unwrap();
        p.pos = [1.5, -60.0, 8.5];
        let hand = p.hand_slot(0);
        p.inventory.slots[hand] = Stack::new(ItemInfo::id_of("minecraft:carrot").unwrap(), 1);
        state(&mut rabbit).search_wait = Some(1);
        tick(&mut w, 1, &mut rabbit);
        assert!(rabbit.target.is_none() && read_state(&rabbit).carrot.is_none());
    }

    #[test]
    fn a_fenced_carrot_is_given_up() {
        let (mut w, _) = world_with_player();
        let pos = BlockPos::new(8, -60, 8);
        plant(&mut w, pos);
        let fence = BlockInfo::by_name("minecraft:oak_fence")
            .unwrap()
            .default_state;
        for d in -2..=2 {
            for at in [(d, -2), (d, 2), (-2, d), (2, d)] {
                w.set_block(BlockPos::new(8 + at.0, -60, 8 + at.1), fence);
            }
        }
        let mut rabbit = Mob::new(MobKind::Rabbit, [3.5, -60.0, 8.5], &mut w.rng);
        rabbit.variant = BROWN;
        state(&mut rabbit).search_wait = Some(1);
        tick(&mut w, 1, &mut rabbit);
        let s = read_state(&rabbit);
        assert!(s.carrot.is_none() && rabbit.target.is_none());
        assert!(s.search_wait.unwrap() >= CARROT_SEARCH_EVERY);
        // One it was already after is given up once its time is out.
        state(&mut rabbit).carrot = Some(pos);
        state(&mut rabbit).tries = 5;
        for _ in 0..6 {
            tick(&mut w, 1, &mut rabbit);
        }
        assert!(read_state(&rabbit).carrot.is_none());
    }

    #[test]
    fn babies_mostly_take_a_parents_coat() {
        let mut rng = Rng::new(3);
        let mut a = Mob::new(MobKind::Rabbit, [0.0; 3], &mut rng);
        let mut b = Mob::new(MobKind::Rabbit, [0.0; 3], &mut rng);
        a.variant = GOLD;
        b.variant = BLACK;
        let mut counts = [0u32; 3];
        for _ in 0..2000 {
            let mut baby = Mob::new(MobKind::Rabbit, [0.0; 3], &mut rng);
            baby_made(&mut rng, &a, &b, &mut baby);
            match baby.variant {
                GOLD => counts[0] += 1,
                BLACK => counts[1] += 1,
                _ => counts[2] += 1,
            }
        }
        assert!(counts[0] > 800 && counts[1] > 800, "{counts:?}");
        assert!(counts[2] > 30 && counts[2] < 200, "{counts:?}");
    }
}
