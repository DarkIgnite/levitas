//! What players do with the things advancements and components are about, through the
//! functions packets and ticks call.

use levitas_nbt::Compound;

use super::advancements::done;
use super::mobs::{Mob, MobKind};
use super::survival::Damage;
use super::*;
use crate::connection::Profile;

pub(super) fn world_with_player() -> (World, i32, mpsc::Receiver<Frame>) {
    let dir = std::env::temp_dir().join(format!(
        "levitas-doings-{}-{}",
        std::process::id(),
        next_entity_id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let new = NewWorld {
        kind: WorldKind::Flat,
        seed: Some(0),
    };
    let (mut w, _) = World::new(dir, new);
    for x in -1..=1 {
        for z in -1..=1 {
            w.chunk(x, z);
        }
    }
    let (out, frames) = mpsc::channel(100_000);
    let id = next_entity_id();
    let profile = Profile {
        name: "Alice".to_owned(),
        uuid: 1,
        properties: Vec::new(),
    };
    w.players
        .insert(id, Player::new(profile, out, [4.5, -60.0, 4.5]));
    (w, id, frames)
}

pub(super) fn stack(name: &str) -> Stack {
    Stack::new(ItemInfo::id_of(name).expect(name), 1)
}

pub(super) fn hold(w: &mut World, id: i32, stack: Stack) -> usize {
    let p = w.players.get_mut(&id).unwrap();
    let slot = p.hand_slot(0);
    p.inventory.slots[slot] = stack;
    slot
}

fn state(name: &str) -> u16 {
    BlockInfo::by_name(name).unwrap().default_state
}

fn dropped(w: &World, name: &str) -> bool {
    let item = ItemInfo::id_of(name).unwrap();
    w.items.values().any(|i| i.stack_ref().item == item)
}

#[test]
fn a_totem_saves_from_death_but_not_from_the_void() {
    let (mut w, id, _frames) = world_with_player();
    w.players.get_mut(&id).unwrap().inventory.slots[OFFHAND] = stack("minecraft:totem_of_undying");
    w.damage(id, 100.0, Damage::Fall);
    let p = &w.players[&id];
    assert!(p.alive && p.health == 1.0);
    assert!(p.inventory.slots[OFFHAND].is_empty());
    assert!(p
        .effect(levitas_registry::mob_effect::REGENERATION)
        .is_some());
    assert!(p
        .effect(levitas_registry::mob_effect::FIRE_RESISTANCE)
        .is_some());
    assert!(done(&w, id, "minecraft:adventure/totem_of_undying"));
    w.players.get_mut(&id).unwrap().inventory.slots[OFFHAND] = stack("minecraft:totem_of_undying");
    w.players.get_mut(&id).unwrap().hurt_ticks = 0;
    w.damage(id, 100.0, Damage::Void);
    assert!(!w.players[&id].alive);
}

#[test]
fn a_mace_smashes_after_a_fall_and_forgives_it() {
    let (mut w, id, _frames) = world_with_player();
    hold(&mut w, id, stack("minecraft:mace"));
    let golem = Mob::new(MobKind::IronGolem, [4.5, -60.0, 6.0], &mut w.rng);
    let health = golem.health;
    let target = next_entity_id();
    w.mobs.insert(target, golem);
    let pig = next_entity_id();
    let near = Mob::new(MobKind::Pig, [5.5, -60.0, 6.0], &mut w.rng);
    w.mobs.insert(pig, near);
    let p = w.players.get_mut(&id).unwrap();
    p.pos = [4.5, -59.0, 4.5];
    p.on_ground = false;
    p.fall_distance = 5.0;
    w.tick += 200;
    w.attack(id, target);
    let lost = health - w.mobs[&target].health;
    // 6 for the mace, 12 and 4 for the fall, and half as much again for a critical hit
    // of the mace's own damage.
    assert!(lost >= 22.0, "{lost}");
    assert_eq!(w.players[&id].fall_distance, 0.0);
    assert!(w.mobs[&pig].vel[1] > 0.0, "thrown back");
    assert_eq!(w.players[&id].inventory.held(0).damage, 1);
}

#[test]
fn a_vault_opens_once_for_each_player_and_gives_its_loot() {
    let (mut w, id, _frames) = world_with_player();
    let pos = BlockPos::new(4, -60, 6);
    w.set_block(pos, state("minecraft:vault"));
    let shown = |w: &mut World| {
        crate::blocks::prop(w.block(pos), "vault_state")
            .unwrap()
            .to_owned()
    };
    for _ in 0..10 {
        w.tick += 1;
        w.tick_vaults();
    }
    assert_eq!(shown(&mut w), "active");
    // The wrong key does nothing.
    let slot = hold(&mut w, id, stack("minecraft:ominous_trial_key"));
    w.use_item_on(id, 0, pos, 1, [0.5; 3], 1);
    assert_eq!(w.players[&id].inventory.slots[slot].count, 1);
    hold(&mut w, id, stack("minecraft:trial_key"));
    w.use_item_on(id, 0, pos, 1, [0.5; 3], 2);
    assert!(w.players[&id].inventory.slots[slot].is_empty());
    assert_eq!(shown(&mut w), "unlocking");
    assert!(done(&w, id, "minecraft:adventure/under_lock_and_key"));
    for _ in 0..600 {
        w.tick += 1;
        w.tick_vaults();
    }
    assert!(!w.items.is_empty(), "it gave something");
    assert_eq!(shown(&mut w), "inactive", "they had theirs");
    // What it knows survives a save.
    let saved = w.block_entities[&pos].to_nbt(pos);
    let players = saved.compound("server_data").unwrap();
    assert_eq!(players.list("rewarded_players").unwrap().len(), 1);
    let again = BlockEntity::from_nbt(&saved).map(|(_, e)| e.to_nbt(pos));
    assert_eq!(again, Some(saved));
}

#[test]
fn sulfur_cubes_swallow_blocks_and_give_them_back() {
    let (mut w, id, _frames) = world_with_player();
    let cube = Mob::new(MobKind::SulfurCube, [6.5, -60.0, 6.5], &mut w.rng);
    let target = next_entity_id();
    w.mobs.insert(target, cube);
    // One thrown to it.
    w.throw_from_player(id, stack("minecraft:tnt"));
    for item in w.items.values_mut() {
        item.pos = [6.5, -60.0, 6.5];
    }
    for _ in 0..80 {
        w.tick += 1;
        w.tick_items();
        w.tick_mobs();
    }
    let inside = |w: &World| super::sulfur_cubes::swallowed(&w.mobs[&target]);
    assert!(inside(&w).is_named("minecraft:tnt"));
    assert!(done(&w, id, "minecraft:husbandry/uh_oh"));
    // It is saved, and shears take it out.
    let saved: Compound = w.mobs[&target].to_nbt();
    let mob = Mob::from_nbt(&saved, &mut w.rng).unwrap();
    assert!(super::sulfur_cubes::swallowed(&mob).is_named("minecraft:tnt"));
    w.items.clear();
    let slot = hold(&mut w, id, stack("minecraft:shears"));
    w.players.get_mut(&id).unwrap().pos = w.mobs[&target].pos;
    w.use_on_mob(id, target, 0);
    assert!(inside(&w).is_empty());
    assert!(dropped(&w, "minecraft:tnt"));
    assert_eq!(w.players[&id].inventory.slots[slot].damage, 1);
}
