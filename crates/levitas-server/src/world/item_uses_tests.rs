//! Components of items doing what they say, through the calls packets make.

use super::doings_tests::{hold, stack, state, world_with_player};
use super::mobs::{Mob, MobKind};
use super::survival::Damage;
use super::*;
use crate::item_syntax::item_stack;

/// A stack as `/give` makes it.
fn item(text: &str) -> Stack {
    item_stack(text).unwrap().0.stack(1)
}

fn slot(w: &World, id: i32, slot: usize) -> Stack {
    w.players[&id].inventory.slots[slot]
}

fn held(w: &World, id: i32) -> Stack {
    let p = &w.players[&id];
    p.inventory.held(p.held)
}

#[test]
fn armour_is_put_on_by_using_it_and_swapped() {
    let (mut w, id, _frames) = world_with_player();
    hold(&mut w, id, stack("minecraft:iron_helmet"));
    w.use_item(id, 0, 1);
    assert_eq!(slot(&w, id, 5), stack("minecraft:iron_helmet"));
    assert!(held(&w, id).is_empty());
    hold(&mut w, id, stack("minecraft:diamond_helmet"));
    w.use_item(id, 0, 2);
    assert_eq!(slot(&w, id, 5), stack("minecraft:diamond_helmet"));
    assert_eq!(held(&w, id), stack("minecraft:iron_helmet"));
    // A pumpkin is worn, but not by using it; any item can be made to be.
    hold(&mut w, id, stack("minecraft:carved_pumpkin"));
    w.use_item(id, 0, 3);
    assert_eq!(slot(&w, id, 5), stack("minecraft:diamond_helmet"));
    let hat = item("stick[equippable={slot:'legs'}]");
    hold(&mut w, id, hat.with_count(5));
    w.use_item(id, 0, 4);
    assert_eq!((slot(&w, id, 7).count, held(&w, id).count), (1, 4));
    // A curse holds on to it.
    let bound = item("iron_helmet[enchantments={binding_curse:1}]");
    w.players.get_mut(&id).unwrap().inventory.slots[5] = bound;
    hold(&mut w, id, stack("minecraft:diamond_helmet"));
    w.use_item(id, 0, 5);
    assert_eq!(slot(&w, id, 5), bound);
}

#[test]
fn weapons_wear_and_hold_shields_down_as_they_say() {
    use super::item_uses::weapon;
    assert_eq!(weapon(&stack("minecraft:iron_sword")), Some((1, 0.0)));
    assert_eq!(weapon(&stack("minecraft:iron_axe")), Some((2, 5.0)));
    assert_eq!(weapon(&stack("minecraft:stick")), None);
    let (mut w, id, _frames) = world_with_player();
    let other = next_entity_id();
    let mob = Mob::new(MobKind::Zombie, [4.5, -60.0, 6.0], &mut w.rng);
    w.mobs.insert(other, mob);
    let shield = item("stick[blocks_attacks={damage_reductions:[{base:1,factor:0.5}]}]");
    w.players.get_mut(&id).unwrap().inventory.slots[OFFHAND] = shield;
    w.players.get_mut(&id).unwrap().yaw = 0.0;
    w.use_item(id, 1, 1);
    assert!(w.players[&id].blocking.is_some());
    let health = w.players[&id].health;
    crate::rules::difficulty();
    let hurt = |w: &mut World| w.shield_blocks(id, 6.0, [4.5, -60.0, 6.0], 0.0, "minecraft:arrow");
    assert_eq!(hurt(&mut w), Some(2.0), "one and half of the rest");
    assert_eq!(health, w.players[&id].health);
    let behind = w.shield_blocks(id, 6.0, [4.5, -60.0, 2.0], 0.0, "minecraft:arrow");
    assert_eq!(behind, None);
    w.shield_blocks(id, 6.0, [4.5, -60.0, 6.0], 1.5, "minecraft:player_attack");
    assert!(w.players[&id].blocking.is_none());
    assert_eq!(w.players[&id].shield_ready, w.tick + 30);
}

#[test]
fn what_resists_fire_neither_burns_nor_wears_by_it() {
    let (mut w, id, _frames) = world_with_player();
    let lava = BlockPos::new(8, -60, 8);
    w.set_block(lava, state("minecraft:lava"));
    let at = [8.5, -59.8, 8.5];
    w.spawn_dropped(stack("minecraft:netherite_ingot"), at, [0.0; 3]);
    w.spawn_dropped(
        item("dirt[damage_resistant={types:'#is_fire'}]"),
        at,
        [0.0; 3],
    );
    w.spawn_dropped(stack("minecraft:iron_ingot"), at, [0.0; 3]);
    for _ in 0..5 {
        w.tick_items();
    }
    assert_eq!(w.items.len(), 2);
    let p = w.players.get_mut(&id).unwrap();
    p.inventory.slots[5] = stack("minecraft:netherite_helmet");
    p.inventory.slots[6] = stack("minecraft:iron_chestplate");
    w.damage(id, 4.0, Damage::Lava);
    assert_eq!(slot(&w, id, 5).damage, 0);
    assert_eq!(slot(&w, id, 6).damage, 1);
}

#[test]
fn a_remainder_is_left_by_what_is_used_up() {
    let (mut w, id, _frames) = world_with_player();
    hold(
        &mut w,
        id,
        item("snowball[use_remainder={id:'stick',count:2}]"),
    );
    w.use_item(id, 0, 1);
    assert_eq!(held(&w, id), stack("minecraft:stick").with_count(2));
    let stew = item("apple[use_remainder={id:'bowl',components:{custom_name:'Mine'}}]");
    hold(&mut w, id, stew);
    w.players.get_mut(&id).unwrap().food = 3;
    w.use_item(id, 0, 2);
    for _ in 0..40 {
        w.tick += 1;
        w.tick_survival();
    }
    assert!(held(&w, id).is_named("minecraft:bowl"));
    assert_eq!(held(&w, id).name, Some("Mine"));
}

#[test]
fn placed_containers_keep_locks_contents_and_roll_their_loot() {
    let (mut w, id, _frames) = world_with_player();
    let ground = BlockPos::new(4, -61, 7);
    let pos = BlockPos::new(4, -60, 7);
    let chest = item(
        "chest[container_loot={loot_table:'chests/simple_dungeon',seed:5L},\
         lock={items:'stick'}]",
    );
    hold(&mut w, id, chest);
    w.use_item_on(id, 0, ground, 1, [0.5, 1.0, 0.5], 1);
    let Some(BlockEntity::Chest(c)) = w.block_entities.get(&pos) else {
        panic!("a chest");
    };
    assert!(c.items.iter().any(|s| !s.is_empty()));
    assert!(c.unopened.is_some());
    // Saved and read again, it is still locked.
    let nbt = w.block_entities[&pos].to_nbt(pos);
    let (_, read) = BlockEntity::from_nbt(&nbt).unwrap();
    w.block_entities.insert(pos, read);
    let open = |w: &mut World, key: &str, n: i32| {
        hold(w, id, item(key));
        w.players.get_mut(&id).unwrap().open = None;
        w.use_item_on(id, 0, pos, 1, [0.5; 3], n);
        w.players[&id].open.is_some()
    };
    assert!(!open(&mut w, "bone", 2));
    assert!(open(&mut w, "stick", 3));
    // What is in the item is in the block.
    let barrel = item("barrel[container=[{slot:3,item:{id:'dirt',count:9}}]]");
    hold(&mut w, id, barrel);
    let ground = BlockPos::new(3, -61, 7);
    w.use_item_on(id, 0, ground, 1, [0.5, 1.0, 0.5], 4);
    let Some(BlockEntity::Chest(c)) = w.block_entities.get(&BlockPos::new(3, -60, 7)) else {
        panic!("a barrel");
    };
    assert_eq!(c.items[3], stack("minecraft:dirt").with_count(9));
}

#[test]
fn anything_with_the_glider_component_glides() {
    let (mut w, id, _frames) = world_with_player();
    let cape = item("red_wool[glider={},equippable={slot:'chest'}]");
    w.players.get_mut(&id).unwrap().inventory.slots[6] = cape;
    assert!(w.wears_elytra(id));
    w.start_gliding(id);
    assert!(w.players[&id].gliding);
    let bare = item("elytra[!glider]");
    w.players.get_mut(&id).unwrap().inventory.slots[6] = bare;
    assert!(!w.wears_elytra(id));
}

#[test]
fn creative_players_cannot_flood_the_world_with_items() {
    let (mut w, id, _frames) = world_with_player();
    let dirt = levitas_nbt::Compound::new()
        .with("id", "minecraft:dirt")
        .with("count", 64);
    w.creative_item(id, CREATIVE_DROP_SLOT, Some(&dirt));
    assert!(w.items.is_empty(), "not in survival");
    w.players.get_mut(&id).unwrap().mode = GAME_MODE_CREATIVE;
    for _ in 0..1000 {
        w.creative_item(id, CREATIVE_DROP_SLOT, Some(&dirt));
    }
    assert_eq!(w.items.len(), CREATIVE_DROPS as usize);
    w.tick += CREATIVE_DROPS_TICKS;
    w.creative_item(id, CREATIVE_DROP_SLOT, Some(&dirt));
    assert_eq!(w.items.len(), CREATIVE_DROPS as usize + 1);
}

/// Stacks are copied all the time.
#[test]
fn weapons_may_need_charging_and_deal_damage_of_their_own() {
    let (mut w, id, _frames) = world_with_player();
    let mut hit = |weapon: &str, ready: bool| {
        hold(&mut w, id, item(weapon));
        w.tick += 100;
        let tick = w.tick;
        let p = w.players.get_mut(&id).unwrap();
        p.attack_reset = if ready { 0 } else { tick };
        let target = next_entity_id();
        let mob = Mob::new(MobKind::Enderman, [4.5, -60.0, 6.0], &mut w.rng);
        let full = mob.health;
        w.mobs.insert(target, mob);
        w.attack(id, target);
        w.mobs.remove(&target).unwrap().health < full
    };
    let slow = "iron_sword[minimum_attack_charge=0.5]";
    assert!(hit("iron_sword", false));
    assert!(!hit(slow, false));
    assert!(hit(slow, true));
    // Endermen dodge whatever does the damage of arrows.
    assert!(!hit("iron_sword[damage_type='arrow']", true));
}

#[test]
fn a_stack_stays_small() {
    let size = std::mem::size_of::<Stack>();
    assert!(size <= 208, "{size}");
}

#[test]
fn components_with_absurd_numbers_do_no_harm() {
    let (mut w, id, _frames) = world_with_player();
    w.tick += 1000;
    // Wear by the billion on a shield with Unbreaking, which stays down as long.
    let shield = item(
        "stick[max_damage=2147483647,damage=5,enchantments={unbreaking:3},blocks_attacks={\
         disable_cooldown_scale:1e30f,item_damage:{threshold:0,base:1e30f,factor:1e30f}}]",
    );
    w.players.get_mut(&id).unwrap().inventory.slots[OFFHAND] = shield;
    w.players.get_mut(&id).unwrap().yaw = 0.0;
    let start = std::time::Instant::now();
    for n in 0..3 {
        w.players.get_mut(&id).unwrap().shield_ready = 0;
        w.use_item(id, 1, n);
        w.shield_blocks(id, 6.0, [4.5, -60.0, 6.0], 1e6, "minecraft:mob_attack");
    }
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    // A cooldown without end.
    let slow = item("stick[use_cooldown={seconds:3e38f}]");
    w.start_cooldown(id, &slow);
    assert!(w.on_cooldown(id, &slow));
}

#[test]
fn attributes_of_items_stay_within_their_bounds() {
    let (mut w, id, _frames) = world_with_player();
    use levitas_registry::attribute as a;
    let with = |w: &mut World, kind: &str, amount: &str, operation: &str| {
        hold(
            w,
            id,
            item(&format!(
                "stick[attribute_modifiers=[{{type:'{kind}',id:'a:b',amount:{amount},\
                 operation:{operation},slot:any}}]]"
            )),
        );
        w.refresh_item_modifiers(id);
    };
    with(&mut w, "max_health", "1e308", "add_multiplied_total");
    assert_eq!(w.players[&id].max_health(), 1024.0);
    with(&mut w, "max_health", "-1e308", "add_value");
    assert_eq!(w.players[&id].max_health(), 1.0);
    with(&mut w, "fall_damage_multiplier", "-5.0", "add_value");
    let share = w.players[&id].with_items(a::FALL_DAMAGE_MULTIPLIER, 1.0);
    assert_eq!(share, 0.0, "falls do not heal");
    // Armour counts from the hand too.
    let hurt = |w: &mut World| {
        let p = w.players.get_mut(&id).unwrap();
        (p.health, p.hurt_ticks, p.food) = (20.0, 0, 10);
        w.damage(id, 4.0, Damage::Mob("minecraft:mob_attack"));
        20.0 - w.players[&id].health
    };
    w.players.get_mut(&id).unwrap().item_modifiers.clear();
    let bare = hurt(&mut w);
    with(&mut w, "armor", "20.0", "add_value");
    let armoured = hurt(&mut w);
    assert!(armoured < bare * 0.5, "{armoured} of {bare}");
    let info = item(
        "iron_sword[attribute_modifiers=[{type:attack_damage,id:'a:b',amount:1e300,\
                     operation:add_value,slot:mainhand}]]",
    );
    assert_eq!(info.info().unwrap().attack_damage, 2048.0);
}

#[test]
fn breach_gets_past_armour() {
    let (mut w, id, _frames) = world_with_player();
    let mut hit = |mace: &str| {
        let target = next_entity_id();
        let mut mob = Mob::new(MobKind::Zombie, [4.5, -60.0, 6.0], &mut w.rng);
        super::equipment::set(
            &mut mob,
            super::equipment::CHEST,
            stack("minecraft:diamond_chestplate"),
        );
        let full = mob.health;
        w.mobs.insert(target, mob);
        hold(&mut w, id, item(mace));
        w.hit_mob(
            target,
            10.0,
            Some(id),
            [0.0, 0.0],
            "minecraft:player_attack",
        );
        full - w.mobs.remove(&target).unwrap().health
    };
    let plain = hit("mace");
    let breached = hit("mace[enchantments={breach:1}]");
    assert!(plain < 10.0);
    assert!(
        (breached - (plain + 1.5)).abs() < 1e-3,
        "{breached} {plain}"
    );
    assert_eq!(hit("mace[enchantments={breach:4}]"), 10.0, "never more");
}

#[test]
fn a_burnt_pile_of_bundles_leaves_what_each_held() {
    let (mut w, _, _frames) = world_with_player();
    let full = item("bundle[bundle_contents=[{id:diamond,count:3}]]");
    w.spill_box(&full.with_count(2), [4.5, -60.0, 4.5]);
    let left: i32 = w.items.values().map(|i| i.stack().count).sum();
    assert_eq!(left, 6);
}
