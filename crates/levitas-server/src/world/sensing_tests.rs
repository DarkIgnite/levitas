//! Tests of the blocks that sense what goes on around them, run through the parts of
//! the world's tick they live in: pressure plates, tripwire, targets, buttons, sculk
//! sensors. Also the helpers the tests of dispensers and hoppers share.

use super::arrows::Shot;
use super::block_index::centre;
use super::vibrations::{Cause, Event, Who};
use super::*;
use crate::blocks::{self, prop};
use crate::connection::Profile;

pub(super) fn flat_world() -> World {
    let dir = std::env::temp_dir().join(format!(
        "levitas-sensing-{}-{}",
        std::process::id(),
        next_entity_id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let (mut w, _) = World::new(
        dir,
        NewWorld {
            kind: WorldKind::Flat,
            seed: Some(0),
        },
    );
    for x in -1..=3 {
        for z in -1..=1 {
            w.chunk(x, z);
        }
    }
    w
}

/// A block state written as in commands: `oak_button[powered=true]`.
pub(super) fn state(text: &str) -> u16 {
    let (name, rest) = text.split_once('[').unwrap_or((text, ""));
    let mut s = BlockInfo::by_name(&format!("minecraft:{name}"))
        .unwrap_or_else(|| panic!("no block {name}"))
        .default_state;
    for pair in rest
        .trim_end_matches(']')
        .split(',')
        .filter(|p| !p.is_empty())
    {
        let (key, value) = pair.split_once('=').expect("key=value");
        s = blocks::with(s, key, value);
        assert_eq!(prop(s, key), Some(value), "{text}");
    }
    s
}

pub(super) fn at(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y - 60, z)
}

/// Puts a block with its block entity, as placing it does.
pub(super) fn put(w: &mut World, pos: BlockPos, text: &str) {
    let s = state(text);
    w.set_block_updating(pos, s);
    if let Some(entity) = BlockEntity::for_block(s) {
        w.block_entities.insert(pos, entity);
    }
}

pub(super) fn has(w: &World, pos: BlockPos, key: &str) -> String {
    prop(w.loaded_block(pos).unwrap(), key)
        .unwrap_or("none")
        .to_string()
}

pub(super) fn item(name: &str, count: i32) -> Stack {
    let id =
        ItemInfo::id_of(&format!("minecraft:{name}")).unwrap_or_else(|| panic!("no item {name}"));
    Stack::new(id, count)
}

pub(super) fn join(w: &mut World, pos: [f64; 3]) -> i32 {
    let (out, inbox) = tokio::sync::mpsc::channel(100_000);
    std::mem::forget(inbox);
    let id = next_entity_id();
    let profile = Profile {
        name: format!("Player{id}"),
        uuid: id as u128,
        properties: Vec::new(),
    };
    w.players.insert(id, Player::new(profile, out, pos));
    id
}

/// Runs the parts of the tick these blocks need, without what happens at random.
pub(super) fn run(w: &mut World, ticks: u32) {
    for _ in 0..ticks {
        w.tick += 1;
        w.tick_scheduled();
        w.tick_touched_blocks();
        w.tick_redstone();
        w.tick_arrows();
        w.tick_fireballs();
        w.tick_thrown();
        kin::tick_world(w);
        w.tick_boats();
        w.tick_minecarts();
        w.tick_items();
        w.tick_furnaces();
        w.tick_hoppers();
        w.tick_crafters();
    }
}

/// Saves the world and reads it again, without its players.
pub(super) fn reload(w: World) -> World {
    let mut w = w;
    w.players.clear();
    w.save_all();
    let dir = w.dir.clone();
    let tick = w.tick;
    drop(w);
    let (mut w, _) = World::new(
        dir,
        NewWorld {
            kind: WorldKind::Flat,
            seed: Some(0),
        },
    );
    w.tick = tick;
    for x in -1..=3 {
        for z in -1..=1 {
            w.chunk(x, z);
        }
    }
    w
}

fn drop_item(w: &mut World, pos: BlockPos, stack: Stack) -> i32 {
    let before: Vec<i32> = w.items.keys().copied().collect();
    let mut p = centre(pos);
    p[1] -= 0.45;
    w.spawn_dropped(stack, p, [0.0; 3]);
    *w.items.keys().find(|id| !before.contains(id)).unwrap()
}

fn shoot(w: &mut World, from: [f64; 3], dir: [f64; 3]) {
    w.shoot_arrow(
        0,
        false,
        Shot {
            from,
            dir,
            speed: 2.0,
            inaccuracy: 0.0,
            ..Shot::default()
        },
    );
}

#[test]
fn plates_answer_to_what_their_material_feels() {
    let mut w = flat_world();
    let (wood, stone) = (at(2, 0, 2), at(6, 0, 2));
    put(&mut w, wood, "oak_pressure_plate");
    put(&mut w, stone, "stone_pressure_plate");
    drop_item(&mut w, wood, item("dirt", 5));
    let on_stone = drop_item(&mut w, stone, item("dirt", 5));
    run(&mut w, 3);
    assert_eq!(has(&w, wood, "powered"), "true", "items press wood");
    assert_eq!(has(&w, stone, "powered"), "false", "but not stone");
    assert!(
        w.items[&on_stone].position()[1] < -59.9,
        "it lies in the plate"
    );
    // A mob standing on the edge, its box over the plate, presses stone.
    let mob = mobs::Mob::new(mobs::MobKind::Cow, [7.3, -60.0, 2.5], &mut w.rng);
    let cow = next_entity_id();
    w.mobs.insert(cow, mob);
    run(&mut w, 1);
    assert_eq!(has(&w, stone, "powered"), "true");
    assert!(w.power_at(at(6, 0, 3)) > 0, "power beside it");
    // It comes up at its first look after everyone left.
    w.mobs.remove(&cow);
    run(&mut w, 18);
    assert_eq!(has(&w, stone, "powered"), "true");
    run(&mut w, 2);
    assert_eq!(has(&w, stone, "powered"), "false");
    assert_eq!(has(&w, wood, "powered"), "true", "the item is still there");
}

#[test]
fn weighted_plates_count_entities() {
    let mut w = flat_world();
    let (light, heavy) = (at(2, 0, 2), at(6, 0, 2));
    put(&mut w, light, "light_weighted_pressure_plate");
    put(&mut w, heavy, "heavy_weighted_pressure_plate");
    for _ in 0..3 {
        drop_item(&mut w, light, item("dirt", 64));
        drop_item(&mut w, heavy, item("dirt", 64));
    }
    run(&mut w, 1);
    assert_eq!(has(&w, light, "power"), "3");
    assert_eq!(has(&w, heavy, "power"), "1");
    for _ in 0..9 {
        drop_item(&mut w, heavy, item("dirt", 1));
    }
    run(&mut w, 11);
    assert_eq!(has(&w, heavy, "power"), "2", "twelve make two");
    w.items.clear();
    run(&mut w, 11);
    assert_eq!(has(&w, light, "power"), "0");
    assert_eq!(has(&w, heavy, "power"), "0");
}

/// Two hooks on posts, `n` wires between them along x at z = 2.
fn trap(w: &mut World, n: i32) {
    put(w, at(0, 1, 2), "stone");
    put(w, at(n + 3, 1, 2), "stone");
    put(w, at(1, 1, 2), "tripwire_hook[facing=east]");
    put(w, at(n + 2, 1, 2), "tripwire_hook[facing=west]");
    for x in 2..n + 2 {
        put(w, at(x, 1, 2), "tripwire");
    }
    run(w, 1);
}

#[test]
fn tripwire_links_hooks_and_feels_who_crosses() {
    let mut w = flat_world();
    trap(&mut w, 5);
    let (a, b) = (at(1, 1, 2), at(7, 1, 2));
    for hook in [a, b] {
        assert_eq!(has(&w, hook, "attached"), "true");
        assert_eq!(has(&w, hook, "powered"), "false");
    }
    assert_eq!(has(&w, at(4, 1, 2), "attached"), "true");
    assert_eq!(has(&w, at(4, 1, 2), "east"), "true");
    assert_eq!(has(&w, at(4, 1, 2), "north"), "false");
    let player = join(&mut w, [4.5, -59.0, 2.5]);
    run(&mut w, 1);
    assert_eq!(has(&w, at(4, 1, 2), "powered"), "true");
    for hook in [a, b] {
        assert_eq!(has(&w, hook, "powered"), "true");
    }
    // The block the hook hangs on is powered through.
    assert_eq!(w.power_from(at(0, 1, 2), blocks::Dir::Up, true), 15);
    // Jumping over a wire strung up leaves it alone.
    w.players.get_mut(&player).unwrap().pos[1] = -58.8;
    run(&mut w, 11);
    assert_eq!(has(&w, a, "powered"), "false");
    assert_eq!(has(&w, b, "powered"), "false");
    assert_eq!(has(&w, a, "attached"), "true");
}

#[test]
fn a_destroyed_wire_pulses_and_a_cut_one_does_not() {
    let mut w = flat_world();
    trap(&mut w, 40);
    let (a, b) = (at(1, 1, 2), at(42, 1, 2));
    assert_eq!(has(&w, b, "attached"), "true", "forty wires reach");
    w.set_block_updating(at(20, 1, 2), block::AIR);
    run(&mut w, 1);
    assert_eq!(has(&w, a, "powered"), "true");
    assert_eq!(has(&w, b, "powered"), "true");
    run(&mut w, 10);
    for hook in [a, b] {
        assert_eq!(has(&w, hook, "powered"), "false");
        assert_eq!(has(&w, hook, "attached"), "false");
    }
    assert_eq!(has(&w, at(10, 1, 2), "attached"), "false");
    // Mended, then cut with shears by a player.
    put(&mut w, at(20, 1, 2), "tripwire");
    run(&mut w, 1);
    assert_eq!(has(&w, a, "attached"), "true");
    let player = join(&mut w, [20.5, -60.0, 8.5]);
    let hand = w.players[&player].hand_slot(0);
    w.players.get_mut(&player).unwrap().inventory.slots[hand] = item("shears", 1);
    let wire = w.block(at(20, 1, 2));
    w.break_block(player, at(20, 1, 2), wire);
    run(&mut w, 1);
    for hook in [a, b] {
        assert_eq!(has(&w, hook, "powered"), "false");
        assert_eq!(has(&w, hook, "attached"), "false");
    }
    // Forty-one are too many.
    let mut w = flat_world();
    trap(&mut w, 41);
    assert_eq!(has(&w, at(1, 1, 2), "attached"), "false");
}

#[test]
fn breaking_a_hook_gives_no_pulse_and_a_trap_survives_a_save() {
    let mut w = flat_world();
    trap(&mut w, 5);
    let player = join(&mut w, [4.5, -59.0, 2.5]);
    run(&mut w, 1);
    assert_eq!(has(&w, at(1, 1, 2), "powered"), "true");
    w.players.remove(&player);
    let mut w = reload(w);
    assert_eq!(has(&w, at(1, 1, 2), "powered"), "true");
    run(&mut w, 11);
    assert_eq!(has(&w, at(1, 1, 2), "powered"), "false", "it lets go");
    w.set_block_updating(at(1, 1, 2), block::AIR);
    run(&mut w, 1);
    assert_eq!(has(&w, at(7, 1, 2), "powered"), "false");
    assert_eq!(has(&w, at(7, 1, 2), "attached"), "false");
    assert_eq!(has(&w, at(4, 1, 2), "attached"), "false");
}

#[test]
fn string_is_strung_and_dust_runs_into_a_target() {
    let string = ItemInfo::get(ItemInfo::id_of("minecraft:string").unwrap()).unwrap();
    assert!(
        tripwire::is_wire(string.block),
        "string is placed as tripwire"
    );
    let mut w = flat_world();
    put(&mut w, at(2, 0, 2), "target");
    put(&mut w, at(3, 0, 2), "redstone_wire");
    put(&mut w, at(3, 0, 3), "redstone_wire");
    run(&mut w, 1);
    assert_eq!(has(&w, at(3, 0, 2), "west"), "side");
}

#[test]
fn a_target_gives_more_power_the_nearer_the_middle_it_is_hit() {
    let mut w = flat_world();
    let target = at(8, 1, 2);
    put(&mut w, target, "target");
    put(&mut w, at(9, 1, 2), "redstone_lamp");
    shoot(&mut w, [5.5, -58.5, 2.5], [1.0, 0.02, 0.0]);
    run(&mut w, 4);
    let power: u8 = has(&w, target, "power").parse().unwrap();
    assert!(power >= 12, "{power}");
    assert_eq!(has(&w, at(9, 1, 2), "lit"), "true");
    run(&mut w, 15);
    assert_ne!(has(&w, target, "power"), "0", "an arrow lasts 20 ticks");
    run(&mut w, 8);
    assert_eq!(has(&w, target, "power"), "0");
    // Near the edge, with a snowball: weak, and gone after 8 ticks.
    w.throw_snowball(0, [6.5, -58.5, 2.93], [1.0, 0.05, 0.0]);
    let mut most = 0;
    let mut lasted = 0;
    for _ in 0..20 {
        run(&mut w, 1);
        let power: u8 = has(&w, target, "power").parse().unwrap();
        most = most.max(power);
        lasted += u32::from(power > 0);
    }
    assert!((1..=4).contains(&most), "{most}");
    assert_eq!(lasted, 8);
}

#[test]
fn an_arrow_in_a_wooden_button_holds_it_down() {
    let mut w = flat_world();
    put(&mut w, at(8, 1, 2), "stone");
    put(&mut w, at(8, 1, 4), "stone");
    let (wood, stone) = (at(7, 1, 2), at(7, 1, 4));
    put(&mut w, wood, "oak_button[face=wall,facing=west]");
    put(&mut w, stone, "stone_button[face=wall,facing=west]");
    shoot(&mut w, [5.5, -58.5, 2.5], [1.0, 0.02, 0.0]);
    shoot(&mut w, [5.5, -58.5, 4.5], [1.0, 0.02, 0.0]);
    run(&mut w, 5);
    assert_eq!(has(&w, wood, "powered"), "true");
    assert_eq!(has(&w, stone, "powered"), "false");
    run(&mut w, 100);
    assert_eq!(has(&w, wood, "powered"), "true", "held");
    w.arrows.clear();
    run(&mut w, 31);
    assert_eq!(has(&w, wood, "powered"), "false");
}

/// Ticks until the sensor at `pos` has the phase, at most `most`.
#[track_caller]
fn until_phase(w: &mut World, pos: BlockPos, phase: &str, most: u32) -> u32 {
    for i in 0..most {
        if has(w, pos, "sculk_sensor_phase") == phase {
            return i;
        }
        run(w, 1);
    }
    panic!("never {phase}");
}

#[test]
fn a_sensor_hears_travels_powers_and_rests() {
    let mut w = flat_world();
    let sensor = at(8, 0, 2);
    put(&mut w, sensor, "sculk_sensor");
    let from = centre(at(4, 0, 2));
    w.game_event(Event::BlockPlace, from, Cause::NONE);
    // A better one of the same tick: nearer.
    w.game_event(Event::Eat, centre(at(5, 0, 2)), Cause::NONE);
    w.game_event(Event::Explode, centre(at(17, 0, 2)), Cause::NONE);
    let took = until_phase(&mut w, sensor, "active", 10);
    assert_eq!(took, 4, "chosen after a tick, then a block a tick");
    // 15 - floor(15 / 8 * 3)
    assert_eq!(has(&w, sensor, "power"), "10");
    assert_eq!(w.container_signal(sensor), Some(8), "eating");
    assert_eq!(w.power_from(sensor, blocks::Dir::Up, true), 10);
    assert_eq!(until_phase(&mut w, sensor, "cooldown", 40), 30);
    assert_eq!(has(&w, sensor, "power"), "0");
    w.game_event(Event::Eat, from, Cause::NONE);
    assert_eq!(until_phase(&mut w, sensor, "inactive", 20), 10);
    run(&mut w, 10);
    assert_eq!(has(&w, sensor, "sculk_sensor_phase"), "inactive");
}

#[test]
fn wool_and_sneaking_keep_things_quiet() {
    let mut w = flat_world();
    let sensor = at(8, 0, 2);
    put(&mut w, sensor, "sculk_sensor");
    let player = join(&mut w, [4.5, -60.0, 2.5]);
    let quiet = |w: &mut World| {
        run(w, 12);
        has(w, sensor, "sculk_sensor_phase") == "inactive"
    };
    let from = centre(at(4, 0, 2));
    w.game_event(
        Event::BlockPlace,
        from,
        Cause::NONE.with_block(state("red_wool")),
    );
    assert!(quiet(&mut w), "wool being placed");
    w.players.get_mut(&player).unwrap().sneaking = true;
    w.game_event(Event::Step, from, Cause::player(player));
    assert!(quiet(&mut w), "sneaking");
    put(&mut w, at(6, 0, 2), "red_wool");
    w.game_event(Event::BlockPlace, from, Cause::NONE);
    assert!(quiet(&mut w), "wool in between");
    // Past the wool, over its top corner, it is heard.
    w.game_event(Event::BlockPlace, centre(at(4, 3, 2)), Cause::NONE);
    assert!(!quiet(&mut w));
}

#[test]
fn a_calibrated_sensor_hears_its_frequency_and_amethyst_echoes() {
    let mut w = flat_world();
    let sensor = at(8, 0, 2);
    // Its amethyst side is west.
    put(&mut w, sensor, "calibrated_sculk_sensor[facing=east]");
    put(
        &mut w,
        at(7, 0, 2),
        "redstone_wire[power=8,east=side,west=side]",
    );
    let from = centre(at(8, 0, 12));
    w.game_event(Event::BlockPlace, from, Cause::NONE);
    run_quiet(&mut w, 13);
    assert_eq!(has(&w, sensor, "sculk_sensor_phase"), "inactive");
    put(&mut w, at(9, 0, 2), "amethyst_block");
    put(&mut w, at(10, 0, 2), "sculk_sensor");
    w.game_event(Event::Eat, from, Cause::NONE);
    run_quiet(&mut w, 11);
    assert_eq!(has(&w, sensor, "sculk_sensor_phase"), "active");
    assert_eq!(w.power_from(sensor, blocks::Dir::West, true), 0);
    assert!(w.power_from(sensor, blocks::Dir::East, true) > 0);
    run_quiet(&mut w, 4);
    assert_eq!(w.container_signal(at(10, 0, 2)), Some(8), "the echo");
}

/// Like `run`, but leaves the dust as the test set it.
fn run_quiet(w: &mut World, ticks: u32) {
    for _ in 0..ticks {
        w.tick += 1;
        w.redstone_dirty.clear();
        w.tick_scheduled();
        kin::tick_world(w);
    }
}

#[test]
fn a_signal_on_its_way_survives_a_save() {
    let mut w = flat_world();
    let sensor = at(8, 0, 2);
    put(&mut w, sensor, "sculk_sensor");
    w.game_event(Event::Eat, centre(at(1, 0, 2)), Cause::NONE);
    run(&mut w, 3);
    let BlockEntity::Listener(l) = &w.block_entities[&sensor] else {
        panic!("no listener");
    };
    let mut nbt = levitas_nbt::Compound::new();
    l.write_nbt(&mut nbt);
    let listener = nbt.compound("listener").unwrap();
    let event = listener.compound("event").unwrap();
    assert_eq!(event.str("game_event"), Some("minecraft:eat"));
    assert!(listener.int("event_delay").unwrap() > 0);
    let mut w = reload(w);
    run(&mut w, 10);
    assert_eq!(has(&w, sensor, "sculk_sensor_phase"), "active");
    assert_eq!(w.container_signal(sensor), Some(8));
    // Reloaded while active, it still comes to rest.
    let mut w = reload(w);
    run(&mut w, 45);
    assert_eq!(has(&w, sensor, "sculk_sensor_phase"), "inactive");
}

#[test]
fn walking_mobs_and_falling_items_are_heard() {
    let mut w = flat_world();
    let sensor = at(8, 0, 2);
    put(&mut w, sensor, "sculk_sensor");
    let mob = mobs::Mob::new(mobs::MobKind::Cow, [4.5, -60.0, 2.5], &mut w.rng);
    let cow = next_entity_id();
    w.mobs.insert(cow, mob);
    run(&mut w, 2);
    for _ in 0..30 {
        let m = w.mobs.get_mut(&cow).unwrap();
        m.pos[0] += 0.1;
        m.set_on_ground(true);
        run(&mut w, 1);
    }
    assert_eq!(has(&w, sensor, "sculk_sensor_phase"), "active");
    assert_eq!(w.container_signal(sensor), Some(1));
    w.mobs.clear();
    run(&mut w, 60);
    let up = centre(at(6, 2, 2));
    w.spawn_dropped(item("dirt", 1), up, [0.0; 3]);
    run(&mut w, 25);
    assert_eq!(w.container_signal(sensor), Some(2));
    run(&mut w, 60);
    w.items.clear();
    w.spawn_dropped(item("red_wool", 1), up, [0.0; 3]);
    run(&mut w, 25);
    assert_eq!(has(&w, sensor, "sculk_sensor_phase"), "inactive");
    assert!(Who::of(&w, cow).is_none());
}

/// A player's click with the main hand on the top of a block.
pub(super) fn click(w: &mut World, id: i32, pos: BlockPos) {
    w.handle(crate::world::Event::UseItemOn {
        id,
        hand: 0,
        pos,
        face: 1,
        cursor: [0.5, 1.0, 0.5],
        sequence: 0,
    });
}

#[test]
fn what_players_do_with_blocks_is_heard() {
    let mut w = flat_world();
    let sensor = at(8, 0, 2);
    put(&mut w, sensor, "sculk_sensor");
    let player = join(&mut w, [5.5, -60.0, 2.5]);
    run(&mut w, 2);
    let hears = |w: &mut World, text: &str, held: Option<Stack>, expect: u8| {
        let pos = at(5, 0, 4);
        put(w, pos, text);
        w.players.get_mut(&player).unwrap().inventory.slots[36] = held.unwrap_or(Stack::EMPTY);
        click(w, player, pos);
        run(w, 10);
        assert_eq!(has(w, sensor, "sculk_sensor_phase"), "active", "{text}");
        assert_eq!(w.container_signal(sensor), Some(expect), "{text}");
        if w.players[&player].open.is_some() {
            until_phase(w, sensor, "inactive", 60);
            w.close_container(player);
            until_phase(w, sensor, "active", 10);
            assert_eq!(w.container_signal(sensor), Some(9), "shut");
        }
        w.set_block(pos, block::AIR);
        w.block_entities.remove(&pos);
        until_phase(w, sensor, "inactive", 60);
        run(w, 3);
    };
    hears(&mut w, "oak_trapdoor", None, 10);
    hears(&mut w, "oak_trapdoor[open=true]", None, 9);
    hears(&mut w, "lever[face=floor]", None, 10);
    hears(&mut w, "lever[face=floor,powered=true]", None, 9);
    hears(&mut w, "stone_button[face=floor]", None, 10);
    hears(&mut w, "chest", None, 10);
    hears(&mut w, "composter", Some(item("pumpkin_pie", 1)), 11);
    hears(&mut w, "note_block", None, 10);
}

#[test]
fn hurting_dying_and_blasts_are_heard() {
    let mut w = flat_world();
    let sensor = at(8, 0, 2);
    put(&mut w, sensor, "sculk_sensor");
    let pig = next_entity_id();
    let mob = mobs::Mob::new(mobs::MobKind::Pig, [5.5, -60.0, 2.5], &mut w.rng);
    w.mobs.insert(pig, mob);
    w.hit_mob(pig, 1.0, None, [0.0, 0.0], "minecraft:generic");
    until_phase(&mut w, sensor, "active", 10);
    assert_eq!(w.container_signal(sensor), Some(7), "hurt");
    until_phase(&mut w, sensor, "inactive", 60);
    let mut mob = w.mobs.remove(&pig).unwrap();
    w.kill_mob(pig, &mut mob);
    until_phase(&mut w, sensor, "active", 10);
    assert_eq!(w.container_signal(sensor), Some(15), "died");
    until_phase(&mut w, sensor, "inactive", 60);
    w.strike_lightning([14.5, -60.0, 2.5]);
    until_phase(&mut w, sensor, "active", 10);
    assert_eq!(w.container_signal(sensor), Some(14), "lightning");
}

#[test]
fn copper_bulbs_toggle_on_a_pulse_and_comparators_read_them() {
    let mut w = flat_world();
    let bulb = at(4, 0, 4);
    put(&mut w, bulb, "waxed_exposed_copper_bulb");
    run(&mut w, 1);
    for expect in ["true", "false", "true"] {
        put(&mut w, at(5, 0, 4), "redstone_block");
        run(&mut w, 1);
        assert_eq!(has(&w, bulb, "lit"), expect);
        assert_eq!(has(&w, bulb, "powered"), "true");
        w.set_block_updating(at(5, 0, 4), block::AIR);
        run(&mut w, 1);
        assert_eq!(has(&w, bulb, "lit"), expect);
        assert_eq!(has(&w, bulb, "powered"), "false");
    }
    let mut w = reload(w);
    assert_eq!(has(&w, bulb, "lit"), "true");
    put(&mut w, at(3, 0, 4), "comparator[facing=east]");
    put(&mut w, at(2, 0, 4), "redstone_wire");
    run(&mut w, 5);
    assert_eq!(has(&w, at(2, 0, 4), "power"), "15");
}

#[test]
fn trapped_chests_give_as_much_power_as_they_have_visitors() {
    let mut w = flat_world();
    let chest = at(4, 1, 4);
    put(&mut w, at(4, 0, 4), "stone");
    put(&mut w, chest, "trapped_chest");
    put(&mut w, at(5, 0, 4), "redstone_wire");
    let players = [0, 1].map(|i| join(&mut w, [3.5 + f64::from(i), -60.0, 6.5]));
    for (n, &p) in players.iter().enumerate() {
        click(&mut w, p, chest);
        run(&mut w, 2);
        // Strong power goes through the stone under it.
        assert_eq!(has(&w, at(5, 0, 4), "power"), (n + 1).to_string());
    }
    for p in players {
        w.close_container(p);
    }
    run(&mut w, 2);
    assert_eq!(has(&w, at(5, 0, 4), "power"), "0");
    // An ordinary chest gives none.
    put(&mut w, chest, "chest");
    click(&mut w, players[0], chest);
    run(&mut w, 2);
    assert_eq!(has(&w, at(5, 0, 4), "power"), "0");
}

#[test]
fn daylight_detectors_follow_the_sun() {
    let mut w = flat_world();
    let (day, night) = (at(4, 0, 4), at(6, 0, 4));
    put(&mut w, day, "daylight_detector");
    put(&mut w, night, "daylight_detector[inverted=true]");
    let read = |w: &mut World, time: i64| {
        w.day_time = time;
        for _ in 0..20 {
            w.tick += 1;
            w.tick_daylight_detectors();
        }
        (has(w, day, "power"), has(w, night, "power"))
    };
    let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
    // The wiki's table, clear weather.
    assert_eq!(read(&mut w, 6_000), pair("15", "0"));
    assert_eq!(read(&mut w, 3_000).0, "13");
    assert_eq!(read(&mut w, 11_200).0, "9");
    assert_eq!(read(&mut w, 13_300).0, "1");
    assert_eq!(read(&mut w, 18_000), pair("0", "11"));
    w.dimension = Dimension::Nether;
    assert_eq!(read(&mut w, 6_000), pair("0", "15"));
    w.dimension = Dimension::End;
    assert_eq!(read(&mut w, 18_000), pair("0", "0"));
}

#[test]
fn a_trap_reaching_into_an_unloaded_chunk_stays_strung() {
    let mut w = flat_world();
    trap(&mut w, 20);
    let near = at(1, 1, 2);
    assert_eq!(has(&w, near, "attached"), "true");
    let gone = w.chunks.remove(&(1, 0)).unwrap();
    // Something next to the hook changes while the far end is away.
    w.set_block_updating(at(1, 2, 2), block::STONE);
    w.set_block_updating(at(3, 2, 2), block::STONE);
    let s = w.block(near);
    w.set_block_updating(near, s);
    let player = join(&mut w, [4.5, -59.0, 2.5]);
    run(&mut w, 3);
    w.players.remove(&player);
    run(&mut w, 15);
    assert_eq!(has(&w, near, "attached"), "true");
    assert_eq!(has(&w, at(4, 1, 2), "attached"), "true");
    w.chunks.insert((1, 0), gone);
    let player = join(&mut w, [4.5, -59.0, 2.5]);
    run(&mut w, 1);
    assert_eq!(has(&w, near, "powered"), "true");
    assert_eq!(has(&w, at(22, 1, 2), "powered"), "true");
    w.players.remove(&player);
}

#[test]
fn washed_away_blocks_go_unheard_and_broken_things_are_heard() {
    let sensor = at(8, 0, 2);
    let spot = at(5, 0, 2);
    let torch = state("torch");
    let mut w = flat_world();
    put(&mut w, sensor, "sculk_sensor");
    w.set_block(spot, torch);
    w.set_block_updating(at(4, 0, 2), block::WATER);
    for _ in 0..12 {
        run_quiet(&mut w, 1);
        w.tick_fluids();
        assert_eq!(has(&w, sensor, "sculk_sensor_phase"), "inactive");
    }
    assert_ne!(w.block(spot), torch, "the water took it");
    assert_eq!(w.items.len(), 1, "it still drops");
    let mut w = flat_world();
    put(&mut w, sensor, "sculk_sensor");
    w.set_block(spot, torch);
    w.pop_block(spot, torch);
    w.items.clear();
    assert_eq!(heard_next(&mut w, sensor), Some(12));
    // A boat that breaks "dies", as mobs do.
    assert!(w.launch_boat("minecraft:oak_boat", [5.5, -60.0, 2.5], 0.0));
    assert_eq!(heard_next(&mut w, sensor), Some(14));
    let boat = *w.boats.keys().next().unwrap();
    let player = join(&mut w, [5.5, -60.0, 3.5]);
    w.players.get_mut(&player).unwrap().mode = GAME_MODE_CREATIVE;
    assert!(w.hit_boat(player, boat));
    assert!(w.boats.is_empty());
    assert_eq!(heard_next(&mut w, sensor), Some(15));
}

/// What the sensor hears of what just happened; it is at rest again after.
fn heard_next(w: &mut World, sensor: BlockPos) -> Option<u8> {
    for _ in 0..12 {
        run_quiet(w, 1);
        if has(w, sensor, "sculk_sensor_phase") == "active" {
            let signal = w.container_signal(sensor);
            until_phase(w, sensor, "inactive", 60);
            return signal;
        }
    }
    None
}
