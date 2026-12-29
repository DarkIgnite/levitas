//! Ocelots, following the Minecraft Wiki (Ocelot): they live in jungles, hunt chickens
//! and baby turtles, and cannot be tamed. Untrusting ones sprint away from players in
//! survival who come close, but come to one holding raw cod or salmon, and bolt if that
//! player moves or turns quickly, or stops holding the fish, within 6 blocks (the same
//! wariness as stray cats, `cats.rs`). Each fish fed has a one in three chance of
//! winning its trust (hearts; smoke otherwise): a trusting ocelot no longer flees, and
//! fish puts it in love mode. Creepers keep 6 blocks away from them.
//!
//! The trust is sent to clients (entity data index 18) and saved as `Trusting`.

use levitas_nbt::Compound;

use super::mobs::{Mob, MobKind};
use super::wolves::{bool_data, pet, pet_mut};
use super::*;

const DATA_TRUSTING: u8 = 18;
/// Entity events: the hearts of trust won, and the smoke of a try that failed.
const EVENT_TRUSTED: i8 = 41;
const EVENT_NOT_TRUSTED: i8 = 40;
/// How close a player may come before an untrusting ocelot runs, and how long it runs.
const SHY_RANGE: f64 = 7.0;
const SHY_TICKS: u32 = 40;

pub(super) fn trusting(mob: &Mob) -> bool {
    pet(mob).is_some_and(|p| p.trusting)
}

pub(super) fn spawn_extras(id: i32, mob: &Mob) -> Vec<Writer> {
    if trusting(mob) {
        vec![bool_data(id, DATA_TRUSTING, true)]
    } else {
        Vec::new()
    }
}

pub(super) fn write_nbt(mob: &Mob, nbt: &mut Compound) {
    nbt.insert("Trusting", trusting(mob));
}

pub(super) fn read_nbt(mob: &mut Mob, nbt: &Compound) {
    if nbt.int("Trusting").unwrap_or(0) != 0 {
        pet_mut(mob).trusting = true;
    }
}

fn is_fish(item: &str) -> bool {
    matches!(item, "minecraft:cod" | "minecraft:salmon")
}

/// A player uses `held` on an ocelot: fish wins its trust now and then, and once it
/// trusts, puts it in love (or grows a kitten up).
pub(super) fn use_on(w: &mut World, player: i32, target: i32, slot: usize, held: &str) {
    if !is_fish(held) {
        return;
    }
    let Some(mob) = w.mobs.get(&target) else {
        return;
    };
    if trusting(mob) || mob.age < 0 {
        w.feed_animal(player, target, slot);
        return;
    }
    let trusted = w.rng.below(3) == 0;
    let mut mob = w.mobs.remove(&target).expect("looked up");
    if trusted {
        pet_mut(&mut mob).trusting = true;
        mob.persistent = true;
        mob.panic = 0;
        w.send_to_viewers(&mob, bool_data(target, DATA_TRUSTING, true));
        w.send_to_viewers(&mob, entity_event(target, EVENT_TRUSTED));
    } else {
        w.send_to_viewers(&mob, entity_event(target, EVENT_NOT_TRUSTED));
    }
    w.play_sound_at("minecraft:entity.ocelot.ambient", mob.pos, 1.0, 1.0, None);
    w.mobs.insert(target, mob);
    let p = w.players.get_mut(&player).expect("player exists");
    if p.survival() {
        p.inventory.take(slot, 1);
        let update = p.inventory.set_slot_packet(slot);
        w.send(player, update);
    }
}

/// Ocelots appear on grass in jungles at any light, two tries in three, away from
/// players; one in twenty is a kitten.
pub(super) fn spawn_group(w: &mut World, at: BlockPos, size: u32) {
    let (mut x, mut z) = (at.x, at.z);
    for _ in 0..size {
        x += w.rng.below(11) as i32 - 5;
        z += w.rng.below(11) as i32 - 5;
        let pos = [f64::from(x) + 0.5, f64::from(at.y), f64::from(z) + 0.5];
        let grass = w
            .loaded_state(BlockPos::new(x, at.y - 1, z))
            .is_some_and(|s| crate::blocks::name(s) == "minecraft:grass_block");
        let near_player = w.players.values().any(|p| {
            let d: f64 = (0..3).map(|i| (p.pos[i] - pos[i]).powi(2)).sum();
            d.sqrt() < super::monsters::SPAWN_DISTANCE
        });
        if !grass || near_player || w.rng.below(3) == 0 || !w.mob_fits(MobKind::Ocelot, pos) {
            continue;
        }
        let mut mob = Mob::new(MobKind::Ocelot, pos, &mut w.rng);
        if w.rng.below(20) == 0 {
            mob.age = super::breeding::BABY_AGE;
        }
        w.mobs.insert(next_entity_id(), mob);
    }
}

/// An ocelot's turn: wary of players unless it trusts them, and hunting.
pub(super) fn tick(w: &mut World, id: i32, mob: &mut Mob) {
    mob.attack_cooldown = mob.attack_cooldown.saturating_sub(1);
    super::wolves::lived_on(mob);
    let tempted = w.tempting_player(mob).is_some();
    if !trusting(mob) {
        super::cats::wary(w, mob);
        // Running from players who come close, unless they hold fish.
        let near = w
            .players
            .values()
            .filter(|p| p.alive && p.survival())
            .map(|p| p.pos)
            .find(|p| (p[0] - mob.pos[0]).hypot(p[2] - mob.pos[2]) < SHY_RANGE);
        if let Some(p) = near.filter(|_| !tempted && mob.panic == 0) {
            mob.panic = SHY_TICKS;
            mob.target = None;
            mob.ai.scared([mob.pos[0] - p[0], mob.pos[2] - p[2]], true);
        }
    }
    // Fleeing, and fish in a player's hand, come before hunting.
    if mob.panic > 0 || tempted {
        mob.prey = None;
        return;
    }
    w.hunt_prey(id, mob);
    if let Some(prey) = mob.prey {
        let target = w.mobs[&prey].pos;
        w.chase(id, mob, target, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;
    use tokio::sync::mpsc;

    const PLAYER: i32 = 7;
    const SLOT: usize = 36;

    fn world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-ocelots-{}-{}",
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
        for cx in 0..2 {
            w.chunk(cx, 0);
        }
        let (tx, _rx): (mpsc::Sender<Frame>, _) = mpsc::channel(16);
        let profile = Profile {
            uuid: 0x0CE,
            name: "Jungle".to_owned(),
            properties: Vec::new(),
        };
        w.players
            .insert(PLAYER, Player::new(profile, tx, [8.5, -60.0, 8.5]));
        w
    }

    #[test]
    fn fish_wins_an_ocelots_trust_which_is_saved() {
        let mut w = world();
        let id = next_entity_id();
        let mob = Mob::new(MobKind::Ocelot, [9.5, -60.0, 8.5], &mut w.rng);
        w.mobs.insert(id, mob);
        let cod = ItemInfo::id_of("minecraft:cod").unwrap();
        w.players.get_mut(&PLAYER).unwrap().inventory.slots[SLOT] = Stack::new(cod, 64);
        // A bone does nothing.
        w.use_on_wolf(PLAYER, id, SLOT, "minecraft:bone");
        assert!(!trusting(&w.mobs[&id]));
        for _ in 0..200 {
            w.use_on_wolf(PLAYER, id, SLOT, "minecraft:cod");
            if trusting(&w.mobs[&id]) {
                break;
            }
        }
        assert!(trusting(&w.mobs[&id]));
        assert!(w.players[&PLAYER].inventory.slots[SLOT].count < 64);
        let back = Mob::read(&w.mobs[&id].to_nbt(), &mut w.rng).unwrap();
        assert!(trusting(&back));
        // Trusting, it falls in love with more fish.
        w.use_on_wolf(PLAYER, id, SLOT, "minecraft:cod");
        assert!(w.mobs[&id].love > 0);
    }

    #[test]
    fn ocelots_spawn_on_grass_and_wary_ones_leave_when_far() {
        let mut w = world();
        w.players.get_mut(&PLAYER).unwrap().pos = [300.5, -60.0, 8.5];
        for _ in 0..40 {
            spawn_group(&mut w, BlockPos::new(8, -60, 8), 3);
        }
        assert!(!w.mobs.is_empty());
        assert!(w.mobs.values().all(|m| m.kind == MobKind::Ocelot));
        // Not on air.
        w.mobs.clear();
        spawn_group(&mut w, BlockPos::new(8, -50, 8), 30);
        assert!(w.mobs.is_empty());
        let mut mob = Mob::new(MobKind::Ocelot, [8.5, -60.0, 8.5], &mut w.rng);
        assert!(!w.despawns(&mob), "too new to leave");
        for _ in 0..2400 {
            super::super::wolves::lived_on(&mut mob);
        }
        assert!(w.despawns(&mob));
        pet_mut(&mut mob).trusting = true;
        assert!(!w.despawns(&mob), "a trusting one stays");
    }

    #[test]
    fn an_untrusting_ocelot_runs_from_players_and_hunts_chickens() {
        let mut w = world();
        let id = next_entity_id();
        let mut mob = Mob::new(MobKind::Ocelot, [10.5, -60.0, 8.5], &mut w.rng);
        w.tick_wolf(id, &mut mob);
        assert!(mob.panic > 0, "runs from the player close by");
        // Far from players, it hunts.
        w.players.get_mut(&PLAYER).unwrap().pos = [8.5, -60.0, 30.5];
        mob.panic = 0;
        let chicken = next_entity_id();
        let c = Mob::new(MobKind::Chicken, [13.5, -60.0, 8.5], &mut w.rng);
        w.mobs.insert(chicken, c);
        for _ in 0..200 {
            w.tick_wolf(id, &mut mob);
            if mob.prey.is_some() {
                break;
            }
        }
        assert_eq!(mob.prey, Some(chicken));
        // Fish held close by beats the chicken.
        let cod = ItemInfo::id_of("minecraft:cod").unwrap();
        let p = w.players.get_mut(&PLAYER).unwrap();
        p.pos = [10.5, -60.0, 16.5];
        p.inventory.slots[SLOT] = Stack::new(cod, 1);
        w.tick_wolf(id, &mut mob);
        assert_eq!(mob.prey, None);
        w.players.get_mut(&PLAYER).unwrap().inventory.slots[SLOT] = Stack::EMPTY;
        // A trusting one does not run.
        pet_mut(&mut mob).trusting = true;
        mob.prey = None;
        w.players.get_mut(&PLAYER).unwrap().pos = [9.5, -60.0, 8.5];
        w.tick_wolf(id, &mut mob);
        assert_eq!(mob.panic, 0);
    }
}
