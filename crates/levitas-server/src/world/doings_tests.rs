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

pub(super) fn state(name: &str) -> u16 {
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
    let (mut w, id, mut frames) = world_with_player();
    hold(&mut w, id, stack("minecraft:mace"));
    let mut golem = Mob::new(MobKind::IronGolem, [4.5, -60.0, 6.0], &mut w.rng);
    golem.on_ground = true;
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
    let dust = 2013i32.to_be_bytes();
    let told = std::iter::from_fn(|| frames.try_recv().ok())
        .any(|frame| frame.windows(4).any(|part| part == dust));
    assert!(told, "dust is raised");
}

#[test]
fn a_vault_opens_once_for_each_player_and_gives_its_loot() {
    let (mut w, id, _frames) = world_with_player();
    let pos = BlockPos::new(4, -60, 6);
    w.tick += 1_000_000;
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
    // As if its chunk were now in a world whose clock is far behind.
    w.tick -= 900_000;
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
        item.vel = [0.0; 3];
    }
    let inside = |w: &World| super::sulfur_cubes::swallowed(&w.mobs[&target]);
    // It hops about as it likes before it goes for it.
    for _ in 0..600 {
        w.tick += 1;
        w.tick_items();
        w.tick_mobs();
        if !inside(&w).is_empty() {
            break;
        }
    }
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

fn custom(w: &World, id: i32, stat: i32) -> i32 {
    let kind = levitas_registry::stat_type::CUSTOM;
    w.players[&id].stats.get(kind, stat)
}

#[test]
fn jumps_are_not_flights_but_falls_count_once_landed() {
    use levitas_registry::custom_stat::{FALL_ONE_CM, FLY_ONE_CM, JUMP};
    let (mut w, id, _frames) = world_with_player();
    w.players.get_mut(&id).unwrap().on_ground = true;
    let go = |w: &mut World, x: f64, y: f64, ground: bool| {
        w.move_player(id, Some([4.5 + x, -60.0 + y, 4.5]), None, ground);
    };
    for (x, y) in [(0.2, 0.42), (0.4, 1.0), (0.6, 1.0), (0.8, 0.5)] {
        go(&mut w, x, y, false);
    }
    go(&mut w, 1.0, 0.0, true);
    assert_eq!(custom(&w, id, JUMP), 1);
    assert_eq!(custom(&w, id, FALL_ONE_CM), 0);
    assert!(custom(&w, id, FLY_ONE_CM) <= 40);
    let before = custom(&w, id, FLY_ONE_CM);
    // Off a tower of five blocks.
    w.players.get_mut(&id).unwrap().pos = [4.5, -55.0, 4.5];
    w.players.get_mut(&id).unwrap().fall_distance = 0.0;
    for step in 1..5 {
        go(&mut w, f64::from(step) * 0.3, 5.0 - f64::from(step), false);
    }
    go(&mut w, 1.5, 0.0, true);
    assert_eq!(custom(&w, id, FALL_ONE_CM), 400);
    assert!(custom(&w, id, FLY_ONE_CM) >= before + 90);
}

#[test]
fn rides_count_for_what_is_ridden() {
    use levitas_registry::custom_stat::{HORSE_ONE_CM, PIG_ONE_CM};
    let (mut w, id, _frames) = world_with_player();
    let pig = next_entity_id();
    let mob = Mob::new(MobKind::Pig, [4.5, -60.0, 4.5], &mut w.rng);
    w.mobs.insert(pig, mob);
    w.players.get_mut(&id).unwrap().riding = Some(pig);
    w.tick_stats();
    for _ in 0..10 {
        w.mobs.get_mut(&pig).unwrap().pos[0] += 0.25;
        w.tick_stats();
    }
    assert_eq!(custom(&w, id, PIG_ONE_CM), 250);
    assert_eq!(custom(&w, id, HORSE_ONE_CM), 0);
}

#[test]
fn a_cake_is_eaten_slice_by_slice_and_notes_and_talks_count() {
    use levitas_registry::custom_stat as stat;
    let (mut w, id, _frames) = world_with_player();
    let pos = BlockPos::new(4, -60, 6);
    w.set_block(pos, state("minecraft:cake"));
    w.players.get_mut(&id).unwrap().food = 4;
    for n in 0..7 {
        assert!(w.block(pos) != block::AIR, "{n}");
        w.use_item_on(id, 0, pos, 1, [0.5; 3], n);
    }
    assert_eq!(w.block(pos), block::AIR);
    assert_eq!(w.players[&id].food, 18);
    assert_eq!(custom(&w, id, stat::EAT_CAKE_SLICE), 7);
    w.set_block(pos, state("minecraft:note_block"));
    w.use_item_on(id, 0, pos, 1, [0.5; 3], 9);
    assert_eq!(custom(&w, id, stat::TUNE_NOTEBLOCK), 1);
    w.set_block(pos, state("minecraft:campfire"));
    w.block_entities.insert(
        pos,
        BlockEntity::for_block(state("minecraft:campfire")).unwrap(),
    );
    hold(&mut w, id, stack("minecraft:beef"));
    w.use_item_on(id, 0, pos, 1, [0.5; 3], 10);
    assert_eq!(custom(&w, id, stat::INTERACT_WITH_CAMPFIRE), 1);
}

#[test]
fn a_candle_goes_on_a_cake_is_lit_and_falls_off() {
    let (mut w, id, _frames) = world_with_player();
    let pos = BlockPos::new(4, -60, 6);
    w.set_block(pos, state("minecraft:cake"));
    w.players.get_mut(&id).unwrap().food = 4;
    hold(&mut w, id, stack("minecraft:red_candle").with_count(2));
    w.use_item_on(id, 0, pos, 1, [0.5; 3], 1);
    assert_eq!(
        crate::blocks::name(w.block(pos)),
        "minecraft:red_candle_cake"
    );
    let p = &w.players[&id];
    assert_eq!((p.inventory.held(p.held).count, p.food), (1, 4));
    // Hungry or not, a flint and steel lights it.
    hold(&mut w, id, stack("minecraft:flint_and_steel"));
    w.use_item_on(id, 0, pos, 1, [0.5; 3], 2);
    assert_eq!(crate::blocks::prop(w.block(pos), "lit"), Some("true"));
    assert_eq!(w.players[&id].food, 4);
    // Any other hand eats, and the candle falls off.
    hold(&mut w, id, Stack::EMPTY);
    let before = w.items.len();
    w.use_item_on(id, 0, pos, 1, [0.5; 3], 3);
    assert_eq!(crate::blocks::prop(w.block(pos), "bites"), Some("1"));
    assert_eq!((w.items.len(), w.players[&id].food), (before + 1, 6));
}

#[test]
fn a_bundle_used_throws_out_what_went_in_last() {
    let (mut w, id, _frames) = world_with_player();
    let mut bundle = stack("minecraft:bundle");
    crate::bundles::insert(&mut bundle, &stack("minecraft:dirt").with_count(9));
    crate::bundles::insert(&mut bundle, &stack("minecraft:stone").with_count(3));
    hold(&mut w, id, bundle);
    let lying = |w: &World| -> Vec<Stack> { w.items.values().map(|i| i.stack()).collect() };
    w.use_item(id, 0, 1);
    assert_eq!(lying(&w), [stack("minecraft:stone").with_count(3)]);
    let held = w.players[&id].inventory.held(w.players[&id].held);
    assert_eq!(crate::bundles::contents(&held).len(), 1);
    w.items.clear();
    // Burnt, it leaves what is still in it.
    w.spill_box(&held, [4.5, -59.0, 4.5]);
    assert_eq!(lying(&w), [stack("minecraft:dirt").with_count(9)]);
}
