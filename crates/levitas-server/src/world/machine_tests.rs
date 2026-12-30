//! Tests of dispensers, droppers, hoppers, crafters, shelves and shulker boxes, each
//! worked by redstone through the parts of the world's tick they live in.

use super::mobs::{Mob, MobKind};
use super::sensing_tests::{at, click, flat_world, has, item, join, put, reload, run, state};
use super::*;
use crate::blocks;

/// The dispenser of these tests looks east; what it works on is in `FRONT`.
const DISPENSER: BlockPos = BlockPos { x: 4, y: -60, z: 4 };
const FRONT: BlockPos = BlockPos { x: 5, y: -60, z: 4 };

fn slots(w: &World, pos: BlockPos) -> Vec<Stack> {
    w.block_entities[&pos].stacks().to_vec()
}

fn set_slot(w: &mut World, pos: BlockPos, slot: usize, stack: Stack) {
    w.block_entities.get_mut(&pos).unwrap().stacks_mut()[slot] = stack;
}

fn total(w: &World, pos: BlockPos, name: &str) -> i32 {
    let id = item(name, 1).item;
    slots(w, pos)
        .iter()
        .filter(|s| s.item == id)
        .map(|s| s.count)
        .sum()
}

/// How many of an item lie on the ground.
fn dropped(w: &World, name: &str) -> i32 {
    let id = item(name, 1).item;
    w.items
        .values()
        .map(|i| i.stack_ref())
        .filter(|s| s.item == id)
        .map(|s| s.count)
        .sum()
}

fn pulse(w: &mut World, beside: BlockPos) {
    w.set_block_updating(beside, state("redstone_block"));
    run(w, 6);
    w.set_block_updating(beside, block::AIR);
    run(w, 2);
}

/// Fires a dispenser that holds only `stack`; returns what its first slot has after.
fn fire(w: &mut World, stack: Stack) -> Stack {
    w.items.clear();
    if w.loaded_block(DISPENSER) != Some(state("dispenser[facing=east]")) {
        put(w, DISPENSER, "dispenser[facing=east]");
    }
    let slots = w.block_entities.get_mut(&DISPENSER).unwrap().stacks_mut();
    slots.fill(Stack::EMPTY);
    slots[0] = stack;
    pulse(w, at(4, 0, 3));
    w.block_entities[&DISPENSER].stacks()[0]
}

fn named(stack: Stack) -> &'static str {
    ItemInfo::get(stack.item)
        .filter(|_| !stack.is_empty())
        .map_or("", |i| i.name.trim_start_matches("minecraft:"))
}

fn mob(w: &mut World, kind: MobKind) -> i32 {
    let mut m = Mob::new(kind, [5.5, -60.0, 4.5], &mut w.rng);
    m.age = 0;
    let id = next_entity_id();
    w.mobs.insert(id, m);
    id
}

fn front_name(w: &World) -> &'static str {
    blocks::name(w.loaded_block(FRONT).unwrap()).trim_start_matches("minecraft:")
}

#[test]
fn buckets_empty_and_fill_both_ways() {
    let mut w = flat_world();
    for (full, placed) in [
        ("water_bucket", "water"),
        ("lava_bucket", "lava"),
        ("powder_snow_bucket", "powder_snow"),
    ] {
        w.set_block(FRONT, block::AIR);
        assert_eq!(named(fire(&mut w, item(full, 1))), "bucket", "{full}");
        assert_eq!(front_name(&w), placed);
        assert_eq!(named(fire(&mut w, item("bucket", 1))), full);
        assert_eq!(front_name(&w), "air");
    }
    // Of a stack of buckets one fills and goes into a free slot.
    w.set_block(FRONT, block::WATER);
    let left = fire(&mut w, item("bucket", 3));
    assert_eq!((named(left), left.count), ("bucket", 2));
    assert_eq!(total(&w, DISPENSER, "water_bucket"), 1);
    // With no free slot it falls out.
    w.set_block(FRONT, block::WATER);
    w.items.clear();
    let slots = w.block_entities.get_mut(&DISPENSER).unwrap().stacks_mut();
    slots.fill(item("bucket", 16));
    pulse(&mut w, at(4, 0, 3));
    assert_eq!(total(&w, DISPENSER, "bucket"), 16 * 9 - 1);
    assert_eq!(dropped(&w, "water_bucket"), 1);
    // With nothing to fill it, or nowhere to pour, the bucket itself is dropped.
    w.set_block(FRONT, block::AIR);
    assert!(fire(&mut w, item("bucket", 1)).is_empty());
    assert_eq!(dropped(&w, "bucket"), 1);
    w.set_block(FRONT, block::STONE);
    assert!(fire(&mut w, item("water_bucket", 1)).is_empty());
    assert_eq!(dropped(&w, "water_bucket"), 1);
    // A slab takes the water in.
    w.set_block(FRONT, state("oak_slab"));
    assert_eq!(named(fire(&mut w, item("water_bucket", 1))), "bucket");
    assert_eq!(has(&w, FRONT, "waterlogged"), "true");
}

#[test]
fn bottles_fill_and_water_makes_mud() {
    let mut w = flat_world();
    w.set_block(FRONT, block::WATER);
    let water = crate::potions::stack("minecraft:potion", "water");
    let filled = fire(&mut w, item("glass_bottle", 1));
    assert!(filled.same_kind(&water));
    for earth in ["dirt", "coarse_dirt", "rooted_dirt"] {
        w.set_block(FRONT, state(earth));
        assert_eq!(named(fire(&mut w, water)), "glass_bottle");
        assert_eq!(front_name(&w), "mud");
    }
    w.set_block(FRONT, block::AIR);
    assert!(fire(&mut w, water).is_empty());
    assert_eq!(dropped(&w, "potion"), 1);
}

#[test]
fn projectiles_fly_and_arrows_can_be_picked_up() {
    let mut w = flat_world();
    for name in ["arrow", "spectral_arrow", "tipped_arrow"] {
        w.arrows.clear();
        let mut two = item(name, 2);
        if name == "tipped_arrow" {
            two.potion = crate::potions::id("poison");
        }
        assert_eq!(fire(&mut w, two).count, 1);
        assert_eq!(w.arrows.len(), 1, "{name}");
        assert!(w.items.is_empty());
        // It lands, and comes along with a player who walks by, as what it was.
        run(&mut w, 60);
        let (&id, arrow) = w.arrows.iter().next().expect("still there");
        let pos = arrow.pos();
        let saved = arrow.to_nbt(None);
        assert_eq!(
            saved.compound("item").unwrap().str("id"),
            Some(&*format!("minecraft:{name}"))
        );
        let player = join(&mut w, [pos[0], pos[1] - 0.4, pos[2]]);
        run(&mut w, 2);
        assert!(!w.arrows.contains_key(&id), "{name} picked up");
        assert!(w.players[&player]
            .inventory
            .slots
            .iter()
            .any(|s| named(*s) == name));
        w.players.remove(&player);
    }
    for name in [
        "snowball",
        "egg",
        "splash_potion",
        "lingering_potion",
        "experience_bottle",
    ] {
        assert!(fire(&mut w, item(name, 1)).is_empty());
        assert!(w.items.is_empty(), "{name} is thrown, not dropped");
    }
    run(&mut w, 100);
    assert!(!w.orbs.is_empty(), "the bottle left experience");
    // Tridents and ender pearls just drop.
    for name in ["trident", "ender_pearl"] {
        assert!(fire(&mut w, item(name, 1)).is_empty());
        assert_eq!(dropped(&w, name), 1);
    }
}

#[test]
fn spectral_arrows_make_their_target_glow() {
    let mut w = flat_world();
    let cow = mob(&mut w, MobKind::Cow);
    fire(&mut w, item("spectral_arrow", 1));
    run(&mut w, 5);
    let glowing = levitas_registry::mob_effect::GLOWING;
    assert!(w.mobs[&cow].effect_level(glowing) > 0);
}

#[test]
fn fire_charges_and_wind_charges_do_their_thing() {
    let mut w = flat_world();
    w.set_block(at(8, 0, 4), state("oak_planks"));
    w.set_block(at(8, 1, 4), state("oak_planks"));
    assert!(fire(&mut w, item("fire_charge", 1)).is_empty());
    assert!(w.items.is_empty());
    run(&mut w, 60);
    let burning = (6..10).any(|x| {
        (0..3).any(|y| (2..7).any(|z| blocks::name(w.block(at(x, y, z))) == "minecraft:fire"))
    });
    assert!(burning, "the fireball lit something");
    // A small wind charge throws what is within 2.4 blocks of its burst.
    let mut w = flat_world();
    w.set_block(at(8, 0, 4), block::STONE);
    let mut near = Mob::new(MobKind::Cow, [7.0, -60.0, 5.8], &mut w.rng);
    near.age = 0;
    w.mobs.insert(1_000_001, near);
    let mut far = Mob::new(MobKind::Cow, [8.0, -60.0, 9.0], &mut w.rng);
    far.age = 0;
    w.mobs.insert(1_000_002, far);
    assert!(fire(&mut w, item("wind_charge", 1)).is_empty());
    run(&mut w, 10);
    let moved = |id: i32| w.mobs[&id].vel[1] != 0.0 || w.mobs[&id].knockback != [0.0; 2];
    assert!(moved(1_000_001));
    assert!(!moved(1_000_002));
}

#[test]
fn flint_and_steel_lights_what_burns_and_wears() {
    let mut w = flat_world();
    for (target, key) in [("campfire[lit=false]", "lit"), ("candle[lit=false]", "lit")] {
        w.set_block(FRONT, state(target));
        assert_eq!(fire(&mut w, item("flint_and_steel", 1)).damage, 1);
        assert_eq!(has(&w, FRONT, key), "true", "{target}");
        // Already lit: nothing, and no wear.
        assert_eq!(fire(&mut w, item("flint_and_steel", 1)).damage, 0);
    }
    w.set_block(FRONT, block::AIR);
    assert_eq!(fire(&mut w, item("flint_and_steel", 1)).damage, 1);
    assert_eq!(front_name(&w), "fire");
    w.set_block(FRONT, state("tnt"));
    fire(&mut w, item("flint_and_steel", 1));
    assert_eq!((front_name(&w), w.tnt.len()), ("air", 1));
    // The last use breaks it.
    w.tnt.clear();
    let mut worn = item("flint_and_steel", 1);
    worn.damage = 63;
    assert!(fire(&mut w, worn).is_empty());
}

#[test]
fn vehicles_go_on_water_and_rails() {
    let mut w = flat_world();
    // On dry land both just drop.
    for name in ["oak_boat", "chest_minecart"] {
        assert!(fire(&mut w, item(name, 1)).is_empty());
        assert_eq!(dropped(&w, name), 1);
    }
    w.set_block(FRONT, state("rail[shape=east_west]"));
    for name in [
        "minecart",
        "chest_minecart",
        "furnace_minecart",
        "hopper_minecart",
        "tnt_minecart",
    ] {
        w.carts.clear();
        assert!(fire(&mut w, item(name, 1)).is_empty());
        assert_eq!(w.carts.len(), 1, "{name}");
    }
    w.carts.clear();
    for (name, chest) in [("oak_boat", false), ("bamboo_chest_raft", true)] {
        w.set_block(FRONT, block::WATER);
        w.boats.clear();
        assert!(fire(&mut w, item(name, 1)).is_empty());
        let boat = w.boats.values().next().expect("a boat");
        assert_eq!(boat.chest.is_some(), chest);
        assert!(boat.pos[1] > -59.3 && boat.pos[0] > 5.3);
    }
    // Over water too: from one block up.
    let mut w = flat_world();
    w.set_block(at(5, -1, 4), block::WATER);
    assert!(fire(&mut w, item("birch_boat", 1)).is_empty());
    assert_eq!(w.boats.len(), 1);
}

#[test]
fn armour_goes_on_players_stands_and_mobs() {
    let mut w = flat_world();
    let player = join(&mut w, [5.5, -60.0, 4.5]);
    for (name, slot) in [
        ("iron_helmet", 5),
        ("elytra", 6),
        ("leather_leggings", 7),
        ("golden_boots", 8),
        ("shield", OFFHAND),
    ] {
        assert!(fire(&mut w, item(name, 1)).is_empty());
        assert_eq!(named(w.players[&player].inventory.slots[slot]), name);
    }
    // All worn already: the next falls out, but a head stays in.
    assert!(fire(&mut w, item("iron_chestplate", 1)).is_empty());
    assert_eq!(dropped(&w, "iron_chestplate"), 1);
    assert_eq!(fire(&mut w, item("zombie_head", 1)).count, 1);
    assert_eq!(fire(&mut w, item("carved_pumpkin", 1)).count, 1);
    w.players.remove(&player);

    assert!(fire(&mut w, item("armor_stand", 1)).is_empty());
    assert_eq!(w.armor_stands.len(), 1);
    assert!(fire(&mut w, item("carved_pumpkin", 1)).is_empty());
    assert!(fire(&mut w, item("diamond_boots", 1)).is_empty());
    let stand = w.armor_stands.values().next().unwrap();
    let worn: Vec<&str> = stand.equipment.iter().map(|&s| named(s)).collect();
    assert!(worn.contains(&"carved_pumpkin") && worn.contains(&"diamond_boots"));
    w.armor_stands.clear();

    // A mob that takes up items wears it, and never despawns; a cow does not.
    let cow = mob(&mut w, MobKind::Cow);
    fire(&mut w, item("iron_helmet", 1));
    assert_eq!(dropped(&w, "iron_helmet"), 1);
    w.mobs.remove(&cow);
    let villager = mob(&mut w, MobKind::Villager);
    assert!(fire(&mut w, item("iron_helmet", 1)).is_empty());
    assert_eq!(dropped(&w, "iron_helmet"), 0);
    let m = &w.mobs[&villager];
    assert_eq!(named(equipment::get(m, equipment::HEAD)), "iron_helmet");
    assert!(m.persistent);
}

#[test]
fn animals_get_their_gear() {
    let mut w = flat_world();
    // Not on a horse nobody tamed.
    let horse = mob(&mut w, MobKind::Horse);
    w.mobs.get_mut(&horse).unwrap().horse =
        Some(Box::new(horses::roll(MobKind::Horse, &mut Rng::new(1))));
    fire(&mut w, item("saddle", 1));
    assert_eq!(dropped(&w, "saddle"), 1);
    w.mobs.get_mut(&horse).unwrap().owner = Some(1);
    assert!(fire(&mut w, item("saddle", 1)).is_empty());
    assert!(fire(&mut w, item("iron_horse_armor", 1)).is_empty());
    assert!(w.items.is_empty());
    let h = w.mobs[&horse].horse.as_ref().unwrap();
    assert!(h.saddled);
    assert_eq!(named(h.armor), "iron_horse_armor");
    // One saddle is enough.
    fire(&mut w, item("saddle", 1));
    assert_eq!(dropped(&w, "saddle"), 1);
    w.mobs.remove(&horse);

    let llama = mob(&mut w, MobKind::Llama);
    let m = w.mobs.get_mut(&llama).unwrap();
    m.horse = Some(Box::new(horses::roll(MobKind::Llama, &mut Rng::new(1))));
    m.owner = Some(1);
    assert!(fire(&mut w, item("red_carpet", 1)).is_empty());
    assert!(fire(&mut w, item("chest", 1)).is_empty());
    assert!(w.items.is_empty());
    let m = &w.mobs[&llama];
    assert_eq!(named(llamas::carpet_item(m)), "red_carpet");
    assert!(m.horse.as_ref().unwrap().chest.is_some());
    w.mobs.remove(&llama);

    let ghast = mob(&mut w, MobKind::HappyGhast);
    assert!(fire(&mut w, item("blue_harness", 1)).is_empty());
    assert!(w.items.is_empty());
    w.mobs.remove(&ghast);

    let wolf = mob(&mut w, MobKind::Wolf);
    w.mobs.get_mut(&wolf).unwrap().owner = Some(1);
    assert!(fire(&mut w, item("wolf_armor", 1)).is_empty());
    assert_eq!(named(wolf_armor::worn(&w.mobs[&wolf])), "wolf_armor");
    w.mobs.remove(&wolf);

    mob(&mut w, MobKind::Armadillo);
    assert_eq!(fire(&mut w, item("brush", 1)).damage, 16);
    assert_eq!(dropped(&w, "armadillo_scute"), 1);
}

#[test]
fn shears_shear_and_cut_leads() {
    let mut w = flat_world();
    for (kind, drops) in [
        (MobKind::Sheep, &["white_wool"][..]),
        (MobKind::SnowGolem, &["carved_pumpkin"]),
        (MobKind::Mooshroom, &["red_mushroom"]),
        (MobKind::Bogged, &["red_mushroom", "brown_mushroom"]),
    ] {
        w.mobs.clear();
        let id = mob(&mut w, kind);
        let m = w.mobs.get_mut(&id).unwrap();
        m.color = 0;
        m.variant = 0;
        assert_eq!(fire(&mut w, item("shears", 1)).damage, 1, "{kind:?}");
        assert!(
            drops.iter().map(|d| dropped(&w, d)).sum::<i32>() > 0,
            "{kind:?}"
        );
        // Nothing more to shear.
        assert_eq!(fire(&mut w, item("shears", 1)).damage, 0, "{kind:?}");
    }
    // A shorn bogged stays shorn when saved.
    w.mobs.clear();
    let id = mob(&mut w, MobKind::Bogged);
    fire(&mut w, item("shears", 1));
    let saved = w.mobs[&id].to_nbt();
    assert!(Mob::from_nbt(&saved, &mut w.rng).unwrap().sheared);
}

#[test]
fn spawn_eggs_boxes_anchors_and_wax() {
    let mut w = flat_world();
    assert!(fire(&mut w, item("cow_spawn_egg", 1)).is_empty());
    assert!(w.mobs.values().any(|m| m.kind == MobKind::Cow));
    assert!(w.items.is_empty());
    w.mobs.clear();
    // Four charges fit, and the fifth stays in.
    w.set_block(FRONT, state("respawn_anchor"));
    assert!(fire(&mut w, item("glowstone", 1)).is_empty());
    assert_eq!(has(&w, FRONT, "charges"), "1");
    w.set_block(FRONT, state("respawn_anchor[charges=4]"));
    assert_eq!(fire(&mut w, item("glowstone", 1)).count, 1);
    w.set_block(FRONT, block::AIR);
    fire(&mut w, item("glowstone", 1));
    assert_eq!(dropped(&w, "glowstone"), 1);
    w.set_block(FRONT, state("copper_block"));
    assert!(fire(&mut w, item("honeycomb", 1)).is_empty());
    assert_eq!(front_name(&w), "waxed_copper_block");
    w.set_block(FRONT, block::AIR);
    assert!(fire(&mut w, item("tnt", 1)).is_empty());
    assert_eq!(w.tnt.len(), 1);
}

#[test]
fn heads_build_golems_and_withers() {
    let mut w = flat_world();
    // One block up, so that bodies fit under the front.
    let up = at(4, 2, 4);
    let front = at(5, 2, 4);
    put(&mut w, up, "dispenser[facing=east]");
    let shoot = |w: &mut World, name: &str| {
        let slots = w.block_entities.get_mut(&up).unwrap().stacks_mut();
        slots.fill(Stack::EMPTY);
        slots[0] = item(name, 1);
        pulse(w, at(4, 2, 3));
        w.block_entities[&up].stacks()[0].count
    };
    assert_eq!(shoot(&mut w, "carved_pumpkin"), 1, "no body, no golem");
    for y in 0..2 {
        w.set_block(at(5, y, 4), block::SNOW_BLOCK);
    }
    assert_eq!(shoot(&mut w, "carved_pumpkin"), 0);
    assert!(w.mobs.values().any(|m| m.kind == MobKind::SnowGolem));
    assert!(is_air(w.block(front)) && is_air(w.block(at(5, 0, 4))));
    // Half a wither, and the skull does not go down.
    w.mobs.clear();
    for q in [at(5, 0, 4), at(5, 1, 4), at(5, 1, 3), at(5, 1, 5)] {
        w.set_block(q, state("soul_sand"));
    }
    assert_eq!(shoot(&mut w, "wither_skeleton_skull"), 1);
    assert!(is_air(w.block(front)));
    for q in [at(5, 2, 3), at(5, 2, 5)] {
        w.set_block(q, state("wither_skeleton_skull"));
    }
    assert_eq!(shoot(&mut w, "wither_skeleton_skull"), 0);
    assert!(w.mobs.values().any(|m| m.kind == MobKind::Wither));
}

#[test]
fn shulker_boxes_keep_their_things() {
    let mut w = flat_world();
    let mut tool = item("diamond_pickaxe", 1);
    tool.damage = 7;
    let boxed = at(8, 0, 8);
    put(&mut w, boxed, "red_shulker_box");
    set_slot(&mut w, boxed, 5, tool);
    // Hoppers and droppers put no box into a box, but anything else.
    let hopper = at(8, 1, 8);
    put(&mut w, hopper, "hopper");
    set_slot(&mut w, hopper, 0, item("shulker_box", 1));
    set_slot(&mut w, hopper, 1, item("dirt", 2));
    run(&mut w, 30);
    assert_eq!(total(&w, boxed, "dirt"), 2);
    assert_eq!(total(&w, hopper, "shulker_box"), 1);
    assert!(w.container_signal(boxed).unwrap() > 0);
    // Broken, by whatever does it, it drops with all that.
    let s = w.block(boxed);
    w.pop_block(boxed, s);
    let stacks: Vec<Stack> = w.items.values().map(|i| i.stack_ref()).collect();
    assert_eq!(stacks.len(), 1, "only the box");
    assert_eq!(named(stacks[0]), "red_shulker_box");
    let stack = Stack::from_nbt(&stacks[0].to_nbt());
    // A dispenser places it, upright over the ground; the world keeps it.
    assert!(fire(&mut w, stack).is_empty());
    assert_eq!(front_name(&w), "red_shulker_box");
    assert_eq!(has(&w, FRONT, "facing"), "up");
    let w = reload(w);
    assert_eq!(slots(&w, FRONT)[5], tool);
    assert_eq!(total(&w, FRONT, "dirt"), 2);
}

#[test]
fn shulker_boxes_open_and_take_no_box() {
    let mut w = flat_world();
    let id = join(&mut w, [5.5, -60.0, 6.5]);
    put(&mut w, FRONT, "shulker_box[facing=up]");
    w.set_block(at(5, 1, 4), block::STONE);
    click(&mut w, id, FRONT);
    assert!(w.players[&id].open.is_none(), "no room for the lid");
    w.set_block(at(5, 1, 4), block::AIR);
    click(&mut w, id, FRONT);
    let window = w.players[&id].open.as_ref().expect("open").window;
    w.players.get_mut(&id).unwrap().inventory.slots[36] = item("shulker_box", 1);
    w.players.get_mut(&id).unwrap().inventory.slots[37] = item("dirt", 5);
    // Shift-clicks: the hotbar comes after 27 slots of the box and 27 of the player.
    for slot in [54, 55] {
        w.container_click(id, window, slot, 0, 1, Vec::new(), Stack::EMPTY);
    }
    assert_eq!(total(&w, FRONT, "shulker_box"), 0);
    assert_eq!(total(&w, FRONT, "dirt"), 5);
}

#[test]
fn hoppers_keep_their_order_and_pace() {
    let mut w = flat_world();
    let (top, hopper, below) = (at(8, 2, 8), at(8, 1, 8), at(8, 0, 8));
    put(&mut w, hopper, "hopper");
    // An empty hopper that gets something waits seven ticks before it hands it on.
    put(&mut w, below, "chest");
    put(&mut w, top, "chest");
    let mut sword = item("iron_sword", 1);
    sword.damage = 9;
    sword.name = crate::names::intern("Old");
    set_slot(&mut w, top, 0, sword);
    set_slot(&mut w, top, 1, item("dirt", 3));
    let mut times = Vec::new();
    for tick in 0..60 {
        let before: i32 = slots(&w, below).iter().map(|s| s.count).sum();
        run(&mut w, 1);
        let after: i32 = slots(&w, below).iter().map(|s| s.count).sum();
        if after > before {
            times.push(tick);
        }
    }
    assert_eq!(times.len(), 4);
    assert!(times.windows(2).all(|t| t[1] - t[0] == 8), "{times:?}");
    assert_eq!(slots(&w, below)[0], sword, "with its name and wear");
    // Locked, it neither takes nor gives, but is filled from outside.
    set_slot(&mut w, top, 0, item("dirt", 5));
    w.set_block_updating(at(7, 1, 8), state("redstone_block"));
    run(&mut w, 30);
    assert_eq!(total(&w, top, "dirt"), 5);
    let rest = w.insert_stack(hopper, blocks::Dir::Up, item("stone", 1));
    assert!(rest.is_empty());
    run(&mut w, 30);
    assert_eq!(total(&w, below, "stone"), 0);
    w.set_block_updating(at(7, 1, 8), block::AIR);
    run(&mut w, 60);
    assert_eq!(total(&w, below, "stone"), 1);
    assert_eq!(total(&w, below, "dirt"), 8);
}

#[test]
fn hoppers_work_both_halves_of_a_double_chest() {
    let mut w = flat_world();
    let (right, left) = (at(8, 1, 8), at(9, 1, 8));
    put(&mut w, right, "chest[facing=south,type=right]");
    put(&mut w, left, "chest[facing=south,type=left]");
    let partner = blocks::chest_partner(w.block(right), right);
    assert_eq!(partner, Some(left), "the two are one chest");
    // What lies in the far half comes out under the near one.
    set_slot(&mut w, left, 20, item("dirt", 1));
    put(&mut w, at(8, 0, 8), "hopper[facing=down]");
    run(&mut w, 12);
    assert_eq!(total(&w, at(8, 0, 8), "dirt"), 1);
    // And a full half runs over into the other.
    w.set_block_updating(at(8, 0, 8), block::AIR);
    for half in [right, left] {
        for i in 0..27 {
            set_slot(&mut w, half, i, item("stone", 64));
        }
    }
    set_slot(&mut w, right, 26, Stack::EMPTY);
    put(&mut w, at(9, 2, 8), "hopper[facing=down]");
    set_slot(&mut w, at(9, 2, 8), 0, item("dirt", 1));
    run(&mut w, 12);
    assert_eq!(total(&w, right, "dirt"), 1);
}

#[test]
fn hoppers_know_the_sides_of_machines() {
    let mut w = flat_world();
    // A furnace: ore from above, fuel from the side, iron and empty buckets below.
    let furnace = at(8, 1, 8);
    put(&mut w, furnace, "furnace");
    for (pos, text, thing) in [
        (at(8, 2, 8), "hopper[facing=down]", item("raw_iron", 1)),
        (at(7, 1, 8), "hopper[facing=east]", item("lava_bucket", 1)),
        (at(8, 0, 8), "hopper[facing=west]", Stack::EMPTY),
    ] {
        put(&mut w, pos, text);
        set_slot(&mut w, pos, 0, thing);
    }
    run(&mut w, 260);
    assert_eq!(total(&w, at(8, 0, 8), "iron_ingot"), 1);
    assert_eq!(total(&w, at(8, 0, 8), "bucket"), 1);
    // A brewing stand: wart from above; bottles, also empty ones, and fuel from a side.
    let stand = at(12, 1, 8);
    put(&mut w, stand, "brewing_stand");
    put(&mut w, at(12, 2, 8), "hopper[facing=down]");
    set_slot(&mut w, at(12, 2, 8), 0, item("nether_wart", 2));
    put(&mut w, at(11, 1, 8), "hopper[facing=east]");
    set_slot(&mut w, at(11, 1, 8), 0, item("glass_bottle", 5));
    set_slot(&mut w, at(11, 1, 8), 1, item("blaze_powder", 1));
    set_slot(&mut w, at(11, 1, 8), 2, item("dirt", 1));
    run(&mut w, 60);
    let s = slots(&w, stand);
    assert_eq!(named(s[brewing::INGREDIENT]), "nether_wart");
    assert!({ brewing::BOTTLES }.all(|i| named(s[i]) == "glass_bottle" && s[i].count == 1));
    assert_eq!(total(&w, at(11, 1, 8), "glass_bottle"), 2);
    assert_eq!(total(&w, at(11, 1, 8), "dirt"), 1);
    w.set_block_updating(at(11, 1, 8), block::AIR);
    put(&mut w, at(12, 0, 8), "hopper[facing=west]");
    run(&mut w, 30);
    assert_eq!(total(&w, at(12, 0, 8), "glass_bottle"), 3);
    assert_eq!(total(&w, at(12, 0, 8), "nether_wart"), 0);
}

#[test]
fn hoppers_and_droppers_use_jukeboxes_pots_shelves_and_bookshelves() {
    let mut w = flat_world();
    let machine = at(8, 1, 8);
    let (above, below) = (at(8, 2, 8), at(8, 0, 8));
    put(&mut w, above, "hopper[facing=down]");
    // A pot takes one kind of item.
    put(&mut w, machine, "decorated_pot");
    set_slot(&mut w, above, 0, item("dirt", 1));
    set_slot(&mut w, above, 1, item("stone", 1));
    run(&mut w, 30);
    assert_eq!(total(&w, machine, "dirt"), 1);
    assert_eq!(total(&w, above, "stone"), 1);
    // A shelf fills from the left, and a comparator sees which slots are full.
    set_slot(&mut w, above, 0, item("dirt", 2));
    put(&mut w, machine, "oak_shelf[facing=south]");
    run(&mut w, 40);
    assert_eq!(slots(&w, machine)[0].count, 2);
    assert_eq!(named(slots(&w, machine)[1]), "stone");
    assert_eq!(w.container_signal(machine), Some(3));
    // Books go into a bookshelf one to a slot; nothing else does.
    put(&mut w, machine, "chiseled_bookshelf[facing=south]");
    set_slot(&mut w, above, 0, item("dirt", 1));
    set_slot(&mut w, above, 1, item("book", 2));
    run(&mut w, 40);
    assert_eq!(total(&w, machine, "book"), 2);
    assert_eq!(total(&w, above, "dirt"), 1);
    assert_eq!(has(&w, machine, "slot_1_occupied"), "true");
    assert_eq!(has(&w, machine, "slot_2_occupied"), "false");
    assert_eq!(w.container_signal(machine), Some(2));
    // Saved and read, and drained from below.
    let mut w = reload(w);
    assert_eq!(w.container_signal(machine), Some(2));
    put(&mut w, below, "hopper[facing=west]");
    run(&mut w, 30);
    assert_eq!(total(&w, below, "book"), 2);
    assert_eq!(has(&w, machine, "slot_0_occupied"), "false");
    // A jukebox gives its disc back only after the song.
    put(&mut w, above, "hopper[facing=down]");
    put(&mut w, machine, "jukebox");
    put(&mut w, below, "hopper[facing=west]");
    set_slot(&mut w, above, 0, item("music_disc_11", 1));
    run(&mut w, 40);
    assert_eq!(total(&w, machine, "music_disc_11"), 1);
    assert_eq!(total(&w, below, "music_disc_11"), 0);
}

#[test]
fn hoppers_collect_through_carpets_but_not_full_blocks() {
    let mut w = flat_world();
    let hopper = at(8, 0, 8);
    put(&mut w, hopper, "hopper[facing=west]");
    let drop = |w: &mut World, y: f64| {
        w.items.clear();
        w.spawn_dropped(item("dirt", 7), [8.5, y, 8.5], [0.0; 3]);
        run(w, 20);
    };
    // The whole stack at once, into one slot.
    drop(&mut w, -58.9);
    assert_eq!(slots(&w, hopper)[0].count, 7);
    w.set_block(at(8, 1, 8), state("white_carpet"));
    drop(&mut w, -58.8);
    assert_eq!(slots(&w, hopper)[0].count, 14);
    w.set_block(at(8, 1, 8), block::STONE);
    drop(&mut w, -57.9);
    assert_eq!(slots(&w, hopper)[0].count, 14);
    // A chest above goes before the items; its own contents come instead.
    put(&mut w, at(8, 1, 8), "composter[level=8]");
    run(&mut w, 10);
    assert_eq!(total(&w, hopper, "bone_meal"), 1);
    assert_eq!(has(&w, at(8, 1, 8), "level"), "0");
}

#[test]
fn droppers_fill_what_they_face_or_do_nothing() {
    let mut w = flat_world();
    let dropper = at(8, 0, 8);
    let front = at(9, 0, 8);
    put(&mut w, dropper, "dropper[facing=east]");
    let go = |w: &mut World, stack: Stack| {
        w.items.clear();
        let slots = w.block_entities.get_mut(&dropper).unwrap().stacks_mut();
        slots.fill(Stack::EMPTY);
        slots[0] = stack;
        pulse(w, at(8, 0, 7));
        w.block_entities[&dropper].stacks()[0].count
    };
    // Thrown, not used: a water bucket stays one.
    assert_eq!(go(&mut w, item("water_bucket", 1)), 0);
    assert_eq!(dropped(&w, "water_bucket"), 1);
    // Fuel from the side; other things stay in the dropper.
    put(&mut w, front, "furnace");
    assert_eq!(go(&mut w, item("coal", 2)), 1);
    assert_eq!(total(&w, front, "coal"), 1);
    assert_eq!(go(&mut w, item("dirt", 2)), 2);
    assert!(w.items.is_empty());
    // A composter only from above.
    put(&mut w, front, "composter");
    assert_eq!(go(&mut w, item("pumpkin_pie", 1)), 1);
    // A locked hopper takes it all the same.
    put(&mut w, front, "hopper[facing=down]");
    w.set_block_updating(at(9, 0, 9), state("redstone_block"));
    run(&mut w, 2);
    assert_eq!(has(&w, front, "enabled"), "false");
    assert_eq!(go(&mut w, item("dirt", 1)), 0);
    assert_eq!(total(&w, front, "dirt"), 1);
}

#[test]
fn chest_boats_and_hopper_carts_trade_with_hoppers() {
    let mut w = flat_world();
    let hopper = at(8, 0, 8);
    put(&mut w, hopper, "hopper[facing=west]");
    assert!(w.launch_boat("minecraft:oak_chest_boat", [8.5, -59.0, 8.5], 0.0));
    let boat = *w.boats.keys().next().unwrap();
    w.boats.get_mut(&boat).unwrap().chest.as_mut().unwrap()[3] = item("dirt", 1);
    for _ in 0..12 {
        w.tick_hoppers();
    }
    assert_eq!(total(&w, hopper, "dirt"), 1);
}

#[test]
fn crafters_open_their_mouths_and_throw_leftovers() {
    let mut w = flat_world();
    let crafter = at(8, 0, 8);
    put(&mut w, crafter, "crafter[orientation=east_up]");
    // A honey block of four bottles: the glass comes out, not back.
    for slot in [0, 1, 3, 4] {
        set_slot(&mut w, crafter, slot, item("honey_bottle", 1));
    }
    let lever = at(8, 0, 7);
    w.set_block_updating(lever, state("redstone_block"));
    run(&mut w, 3);
    assert_eq!(has(&w, crafter, "triggered"), "true");
    assert_eq!(has(&w, crafter, "crafting"), "false");
    run(&mut w, 3);
    assert_eq!(has(&w, crafter, "crafting"), "true");
    // The world is saved with its mouth open, and it closes after all.
    let mut w = reload(w);
    assert_eq!(has(&w, crafter, "crafting"), "true");
    w.tick_crafters();
    for _ in 0..6 {
        w.tick_crafters();
    }
    assert_eq!(has(&w, crafter, "crafting"), "false");
    assert_eq!(has(&w, crafter, "triggered"), "true", "still powered");
    assert_eq!(dropped(&w, "honey_block"), 1);
    assert_eq!(dropped(&w, "glass_bottle"), 4);
    assert!(slots(&w, crafter).iter().all(|s| s.is_empty()));
    // Only a new pulse crafts again, now into a chest.
    let chest = at(9, 0, 8);
    put(&mut w, chest, "chest");
    set_slot(&mut w, crafter, 0, item("oak_log", 2));
    run(&mut w, 10);
    assert_eq!(total(&w, chest, "oak_planks"), 0);
    w.set_block_updating(lever, block::AIR);
    run(&mut w, 2);
    pulse(&mut w, lever);
    assert_eq!(total(&w, chest, "oak_planks"), 4);
}

#[test]
fn shelves_swap_with_the_hand_and_join_under_power() {
    let mut w = flat_world();
    let id = join(&mut w, [5.5, -60.0, 6.5]);
    let shelf = |x: i32| at(4 + x, 0, 4);
    for x in 0..4 {
        put(&mut w, shelf(x), "oak_shelf[facing=south]");
    }
    // Looking at its front from the south, the left is west.
    let use_at = |w: &mut World, pos: BlockPos, x: f32| {
        let s = w.block(pos);
        w.use_shelf(id, HOTBAR, pos, s, blocks::Dir::South, [x, 0.5, 1.0])
    };
    w.players.get_mut(&id).unwrap().inventory.slots[HOTBAR] = item("dirt", 30);
    assert!(use_at(&mut w, shelf(0), 0.1));
    assert_eq!(slots(&w, shelf(0))[0].count, 30);
    assert!(w.players[&id].inventory.slots[HOTBAR].is_empty());
    assert!(use_at(&mut w, shelf(0), 0.1));
    assert_eq!(w.players[&id].inventory.slots[HOTBAR].count, 30);
    // Power joins the first three.
    for x in 0..4 {
        w.set_block_updating(at(4 + x, 0, 3), state("redstone_block"));
    }
    run(&mut w, 3);
    let chain: Vec<String> = (0..4).map(|x| has(&w, shelf(x), "side_chain")).collect();
    assert_eq!(chain, ["left", "center", "right", "unconnected"]);
    set_slot(&mut w, shelf(2), 2, item("stone", 1));
    assert!(use_at(&mut w, shelf(1), 0.5));
    let p = &w.players[&id].inventory.slots;
    assert_eq!(named(p[HOTBAR + 8]), "stone");
    assert_eq!(slots(&w, shelf(0))[0].count, 30);
    // The last one alone swaps the right three.
    assert!(use_at(&mut w, shelf(3), 0.5));
    assert_eq!(named(slots(&w, shelf(3))[2]), "stone");
    // One less in the row, and they join anew.
    w.set_block_updating(shelf(0), block::AIR);
    run(&mut w, 3);
    let chain: Vec<String> = (1..4).map(|x| has(&w, shelf(x), "side_chain")).collect();
    assert_eq!(chain, ["left", "center", "right"]);
}

#[test]
fn bookshelves_take_and_give_books() {
    let mut w = flat_world();
    let id = join(&mut w, [5.5, -60.0, 6.5]);
    put(&mut w, FRONT, "chiseled_bookshelf[facing=south]");
    let use_at = |w: &mut World, x: f32, y: f32| {
        let s = w.block(FRONT);
        w.use_shelf(id, HOTBAR, FRONT, s, blocks::Dir::South, [x, y, 1.0])
    };
    w.players.get_mut(&id).unwrap().inventory.slots[HOTBAR] = item("book", 2);
    assert!(use_at(&mut w, 0.9, 0.2));
    assert_eq!(has(&w, FRONT, "slot_5_occupied"), "true");
    assert_eq!(w.container_signal(FRONT), Some(6));
    assert_eq!(w.players[&id].inventory.slots[HOTBAR].count, 1);
    assert!(use_at(&mut w, 0.9, 0.2));
    assert_eq!(has(&w, FRONT, "slot_5_occupied"), "false");
    assert_eq!(w.players[&id].inventory.slots[HOTBAR].count, 2);
    // Dirt does not go in.
    w.players.get_mut(&id).unwrap().inventory.slots[HOTBAR] = item("dirt", 1);
    assert!(!use_at(&mut w, 0.1, 0.9));
}

#[test]
fn a_named_chest_gives_its_name_to_itself_alone() {
    let mut w = flat_world();
    let mut inner = item("chest", 1);
    inner.name = crate::names::intern("inner");
    let mut outer = item("chest", 1);
    outer.name = crate::names::intern("outer");
    put(&mut w, FRONT, "chest");
    let entity = w.block_entities.get_mut(&FRONT).unwrap();
    super::shulker_boxes::fill_from_item(entity, &outer);
    set_slot(&mut w, FRONT, 0, inner);
    set_slot(&mut w, FRONT, 1, item("chest", 3));
    let s = w.block(FRONT);
    w.pop_block(FRONT, s);
    let mut names: Vec<(i32, Option<&str>)> = w
        .items
        .values()
        .map(|i| (i.stack_ref().count, i.stack_ref().name))
        .collect();
    names.sort();
    assert_eq!(
        names,
        [(1, Some("inner")), (1, Some("outer")), (3, None)],
        "each keeps its own"
    );
}

/// Puts a shulker box with nine diamonds in `FRONT`.
fn box_of_diamonds(w: &mut World) {
    w.items.clear();
    put(w, FRONT, "shulker_box");
    set_slot(w, FRONT, 4, item("diamond", 9));
}

/// What the one box on the ground holds, once placed again.
fn diamonds_in_dropped_box(w: &mut World) -> i32 {
    let boxes: Vec<Stack> = w
        .items
        .values()
        .map(|i| i.stack_ref())
        .filter(|s| named(*s) == "shulker_box")
        .collect();
    assert_eq!(boxes.len(), 1, "one box");
    assert_eq!(dropped(w, "diamond"), 0);
    let mut entity = BlockEntity::for_block(state("shulker_box")).unwrap();
    super::shulker_boxes::fill_from_item(&mut entity, &boxes[0]);
    entity.stacks()[4].count
}

#[test]
fn blasts_and_withers_leave_shulker_boxes_whole() {
    let mut w = flat_world();
    // A blast drops one block in four or so, but every box.
    for _ in 0..10 {
        box_of_diamonds(&mut w);
        w.explode([6.5, -59.5, 4.5], 4.0, "TNT");
        assert_eq!(front_name(&w), "air");
        assert_eq!(diamonds_in_dropped_box(&mut w), 9);
    }
    box_of_diamonds(&mut w);
    assert!(super::withers::wither_breaks(&mut w, FRONT, false));
    assert_eq!(diamonds_in_dropped_box(&mut w), 9);
}

#[test]
fn a_box_burnt_as_an_item_spills_its_contents() {
    let mut w = flat_world();
    box_of_diamonds(&mut w);
    let s = w.block(FRONT);
    w.pop_block(FRONT, s);
    let full = w.items.values().next().unwrap().stack_ref();
    w.items.clear();
    w.set_block(at(5, 0, 4), block::LAVA);
    w.spawn_dropped(full, [5.5, -59.7, 4.5], [0.0; 3]);
    w.tick_items();
    assert_eq!(dropped(&w, "shulker_box"), 0);
    assert_eq!(dropped(&w, "diamond"), 9);
}

#[test]
fn odd_neighbours_do_not_join_a_powered_shelf() {
    let mut w = flat_world();
    let id = join(&mut w, [5.5, -60.0, 6.5]);
    // As commands may put it: a middle shelf between bookshelves.
    for x in [4, 6] {
        put(&mut w, at(x, 0, 4), "chiseled_bookshelf[facing=south]");
    }
    let middle = "oak_shelf[facing=south,powered=true,side_chain=center]";
    put(&mut w, FRONT, middle);
    w.set_block(FRONT, state(middle));
    set_slot(&mut w, FRONT, 0, item("stone", 1));
    set_slot(&mut w, at(4, 0, 4), 0, item("book", 1));
    let s = w.block(FRONT);
    assert!(w.use_shelf(id, HOTBAR, FRONT, s, blocks::Dir::South, [0.5, 0.5, 1.0]));
    let p = &w.players[&id].inventory.slots;
    assert_eq!(named(p[HOTBAR + 6]), "stone");
    assert_eq!(total(&w, at(4, 0, 4), "book"), 1);
}

#[test]
fn a_disc_that_ended_stays_silent_after_a_save_and_a_hopper_takes_it() {
    let mut w = flat_world();
    let machine = at(8, 1, 8);
    put(&mut w, machine, "jukebox");
    set_slot(&mut w, machine, 0, item("music_disc_11", 1));
    let play = |w: &mut World, ticks: u32| {
        for _ in 0..ticks {
            w.tick += 1;
            w.tick_jukeboxes();
        }
    };
    play(&mut w, 100);
    assert_eq!(w.container_signal(machine), Some(11));
    put(&mut w, at(8, 0, 8), "hopper");
    run(&mut w, 20);
    assert_eq!(total(&w, at(8, 0, 8), "music_disc_11"), 0, "still playing");
    w.set_block_updating(at(8, 0, 8), block::AIR);
    w.block_entities.remove(&at(8, 0, 8));
    play(&mut w, 71 * 20 + 20);
    assert_eq!(w.container_signal(machine), Some(0));
    let mut w = reload(w);
    for _ in 0..30 {
        play(&mut w, 1);
        let signal = w.container_signal(machine);
        assert_eq!(signal, Some(0), "it does not start over");
    }
    put(&mut w, at(8, 0, 8), "hopper");
    run(&mut w, 20);
    assert_eq!(total(&w, at(8, 0, 8), "music_disc_11"), 1);
    assert_eq!(has(&w, machine, "has_record"), "false");
}

#[test]
fn hopper_carts_collect_items_and_empty_chests_quickly() {
    let mut w = flat_world();
    let rail = at(8, 0, 8);
    put(&mut w, rail, "rail");
    let s = w.block(rail);
    assert!(w.put_cart_on("minecraft:hopper_minecart", rail, s));
    let cart = *w.carts.keys().next().unwrap();
    let held = |w: &World, name: &str| -> i32 {
        w.carts[&cart]
            .chest
            .iter()
            .flat_map(|c| c.iter())
            .filter(|s| named(**s) == name)
            .map(|s| s.count)
            .sum()
    };
    w.spawn_dropped(item("dirt", 5), [8.5, -59.8, 8.5], [0.0; 3]);
    run(&mut w, 3);
    assert_eq!(held(&w, "dirt"), 5);
    assert_eq!(dropped(&w, "dirt"), 0);
    // One item a tick out of a chest above, five in all and none twice.
    let chest = at(8, 1, 8);
    put(&mut w, chest, "chest");
    set_slot(&mut w, chest, 0, item("stone", 20));
    run(&mut w, 10);
    assert_eq!(held(&w, "stone") + total(&w, chest, "stone"), 20);
    assert!(
        (9..=11).contains(&held(&w, "stone")),
        "{}",
        held(&w, "stone")
    );
}

#[test]
fn droppers_and_crafters_feed_a_cart_on_a_rail() {
    let mut w = flat_world();
    put(&mut w, FRONT, "rail");
    let s = w.block(FRONT);
    assert!(w.put_cart_on("minecraft:chest_minecart", FRONT, s));
    let cart = *w.carts.keys().next().unwrap();
    put(&mut w, DISPENSER, "dropper[facing=east]");
    set_slot(&mut w, DISPENSER, 0, item("dirt", 2));
    pulse(&mut w, at(4, 0, 3));
    assert_eq!(total(&w, DISPENSER, "dirt"), 1);
    assert_eq!(dropped(&w, "dirt"), 0);
    put(&mut w, DISPENSER, "crafter[orientation=east_up]");
    set_slot(&mut w, DISPENSER, 0, item("oak_log", 1));
    pulse(&mut w, at(4, 0, 3));
    let chest = w.carts[&cart].chest.as_ref().unwrap();
    let count = |name: &str| -> i32 {
        chest
            .iter()
            .filter(|s| named(**s) == name)
            .map(|s| s.count)
            .sum()
    };
    assert_eq!((count("dirt"), count("oak_planks")), (1, 4));
}

#[test]
fn bone_meal_and_mob_buckets_work_from_a_dispenser() {
    let mut w = flat_world();
    w.set_block(at(5, -1, 4), state("farmland"));
    w.set_block(FRONT, state("wheat[age=0]"));
    assert_eq!(fire(&mut w, item("bone_meal", 2)).count, 1);
    assert_ne!(has(&w, FRONT, "age"), "0");
    // On nothing that grows it stays.
    w.set_block(FRONT, block::STONE);
    assert_eq!(fire(&mut w, item("bone_meal", 2)).count, 2);
    w.set_block(FRONT, block::AIR);
    assert_eq!(named(fire(&mut w, item("cod_bucket", 1))), "bucket");
    assert_eq!(front_name(&w), "water");
    assert!(w.mobs.values().any(|m| m.kind == MobKind::Cod));
}
