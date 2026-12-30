//! Whole redstone machines run through the real [`World::tick`], with the timings the
//! Minecraft Wiki gives for them (Redstone circuits, Quasi-connectivity, Zero-ticking,
//! Flying machines, Block update detector).

use super::*;
use crate::blocks::redstone::wire_power;
use crate::blocks::{name, offset, prop, with, with_bool, Dir};
use crate::connection::Profile;

/// The first layer over the ground of the flat world.
const Y: i32 = -60;

fn at(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, Y + y, z)
}

fn state(name: &str) -> u16 {
    BlockInfo::by_name(&format!("minecraft:{name}"))
        .unwrap_or_else(|| panic!("no block {name}"))
        .default_state
}

/// A block nothing happens to.
fn gold() -> u16 {
    state("gold_block")
}

fn facing(name: &str, dir: Dir) -> u16 {
    with(state(name), "facing", dir.name())
}

/// A repeater or comparator giving its power `out`.
fn towards(name: &str, out: Dir) -> u16 {
    facing(name, out.opposite())
}

fn dir() -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "levitas-machines-{}-{}",
        std::process::id(),
        next_entity_id()
    ))
}

fn open(dir: std::path::PathBuf) -> World {
    let (mut w, _) = World::new(
        dir,
        NewWorld {
            kind: WorldKind::Flat,
            seed: Some(0),
        },
    );
    watch(&mut w, 4);
    w
}

fn world() -> World {
    open(dir())
}

/// Keeps chunks loaded, with a dead player who draws no monsters.
fn watch(w: &mut World, radius: i32) {
    let (out, frames) = mpsc::channel(1_000_000);
    std::mem::forget(frames); // keep the channel open
    let profile = Profile {
        name: "Alice".to_owned(),
        uuid: 1,
        properties: Vec::new(),
    };
    let mut p = Player::new(profile, out, [0.5, 200.0, 0.5]);
    p.alive = false;
    for cx in -radius..=radius {
        for cz in -radius..=radius {
            w.chunk(cx, cz);
            p.loaded.insert((cx, cz));
        }
    }
    w.players.insert(next_entity_id(), p);
}

fn run(w: &mut World, ticks: u64) {
    for _ in 0..ticks {
        w.tick();
    }
}

fn is_on(w: &mut World, pos: BlockPos) -> bool {
    let s = w.block(pos);
    prop(s, "powered") == Some("true") || prop(s, "lit") == Some("true") || wire_power(s) > 0
}

/// A lever standing on the ground at `pos`, or on the wall behind it.
fn lever(on: bool) -> u16 {
    with_bool(with(state("lever"), "face", "floor"), "powered", on)
}

fn wires(w: &mut World, cells: &[(i32, i32, i32)]) {
    for &(x, y, z) in cells {
        w.set_block(at(x, y, z), state("redstone_wire"));
    }
}

/// The ticks at which `pos` turned on or off while `ticks` pass.
fn switches(w: &mut World, pos: BlockPos, ticks: u64) -> Vec<u64> {
    let mut was = is_on(w, pos);
    let mut found = Vec::new();
    for t in 0..ticks {
        w.tick();
        let now = is_on(w, pos);
        if now != was {
            found.push(t);
        }
        was = now;
    }
    found
}

/// The spaces between the numbers of a list.
fn gaps(times: &[u64]) -> Vec<u64> {
    times.windows(2).map(|t| t[1] - t[0]).collect()
}

fn count(w: &mut World, block: &str, from: BlockPos, to: BlockPos) -> usize {
    let block = format!("minecraft:{block}");
    let mut found = 0;
    for x in from.x..=to.x {
        for y in from.y..=to.y {
            for z in from.z..=to.z {
                found += usize::from(name(w.block(BlockPos::new(x, y, z))) == block);
            }
        }
    }
    found
}

#[test]
fn a_repeater_clock_keeps_its_period() {
    let mut w = world();
    // A ring of two repeaters of four redstone ticks each: a round takes 16 game ticks.
    let slow = |out| with(towards("repeater", out), "delay", "4");
    w.set_block(at(1, 0, 0), slow(Dir::East));
    w.set_block(at(1, 0, 1), slow(Dir::West));
    wires(&mut w, &[(0, 0, 0), (2, 0, 0), (2, 0, 1), (0, 0, 1)]);
    run(&mut w, 10);
    w.set_block(at(-1, 0, 0), state("redstone_block"));
    run(&mut w, 6);
    w.set_block(at(-1, 0, 0), block::AIR);
    run(&mut w, 32);
    let times = switches(&mut w, at(1, 0, 0), 320);
    assert_eq!(times.len(), 40);
    let gaps = gaps(&times);
    assert!(gaps.windows(2).all(|g| g[0] + g[1] == 16), "{gaps:?}");
}

#[test]
fn a_comparator_clock_blinks_every_two_ticks() {
    let mut w = world();
    w.set_block(
        at(1, 0, 0),
        with(towards("comparator", Dir::East), "mode", "subtract"),
    );
    wires(&mut w, &[(2, 0, 0), (2, 0, 1), (1, 0, 1)]);
    w.set_block(at(0, 0, 0), state("redstone_block"));
    run(&mut w, 10);
    let mut seen = Vec::new();
    for _ in 0..40 {
        w.tick();
        seen.push(wire_power(w.block(at(2, 0, 0))));
    }
    // Full power comes back as a side input of 13, which leaves 2, which leaves 15.
    for four in seen.chunks(4).skip(1) {
        assert_eq!(four.iter().filter(|&&p| p == 15).count(), 2, "{seen:?}");
        assert_eq!(four.iter().filter(|&&p| p == 2).count(), 2, "{seen:?}");
    }
}

#[test]
fn two_observers_watching_each_other_are_a_clock() {
    let mut w = world();
    w.set_block(at(0, 0, 0), facing("observer", Dir::East));
    w.set_block(at(1, 0, 0), facing("observer", Dir::West));
    run(&mut w, 10);
    let times = switches(&mut w, at(0, 0, 0), 100);
    assert!(gaps(&times).iter().all(|&g| g == 2), "{times:?}");
    assert!(times.len() >= 49);
}

/// A torch on a block, its dust running down and round into the block's side.
fn torch_loop(w: &mut World) -> BlockPos {
    w.set_block(at(0, 0, 0), block::STONE);
    w.set_block(at(1, 0, 0), block::STONE);
    wires(
        w,
        &[
            (1, 1, 0),
            (2, 0, 0),
            (2, 0, 1),
            (2, 0, 2),
            (1, 0, 2),
            (0, 0, 2),
            (0, 0, 1),
        ],
    );
    let torch = at(0, 1, 0);
    w.set_block(torch, state("redstone_torch"));
    torch
}

#[test]
fn a_fast_torch_clock_burns_out_and_tries_again_later() {
    let mut w = world();
    let torch = torch_loop(&mut w);
    let times = switches(&mut w, torch, 150);
    // On and off every two ticks, until it was turned off for the eighth time.
    assert_eq!(times.len(), 15, "{times:?}");
    assert!(gaps(&times).iter().all(|&g| g == 2), "{times:?}");
    assert!(!is_on(&mut w, torch));
    // After 160 ticks it lights again (and soon burns out again).
    let again = switches(&mut w, torch, 100);
    assert_eq!(again[0] + 150 - times[14], 160);
    assert_eq!(again.len(), 16, "{again:?}");
}

#[test]
fn a_slow_torch_clock_runs_for_ever() {
    let mut w = world();
    let torch = torch_loop(&mut w);
    w.set_block(
        at(1, 0, 2),
        with(towards("repeater", Dir::West), "delay", "4"),
    );
    run(&mut w, 100);
    // Two ticks of torch and eight of repeater for each half.
    let times = switches(&mut w, torch, 400);
    assert_eq!(times.len(), 40);
    assert!(gaps(&times).iter().all(|&g| g == 10), "{times:?}");
}

#[test]
fn a_sticky_piston_drops_its_block_on_a_short_pulse() {
    let mut w = world();
    // An observer's pulse of two ticks moves the block out, the next one takes it back.
    w.set_block(at(0, 0, 0), facing("observer", Dir::West));
    w.set_block(at(1, 0, 0), facing("sticky_piston", Dir::East));
    w.set_block(at(2, 0, 0), gold());
    run(&mut w, 10);
    for round in 0..10 {
        let trigger = if round % 2 == 0 {
            block::STONE
        } else {
            block::AIR
        };
        w.set_block(at(-1, 0, 0), trigger);
        run(&mut w, 12);
        let (near, far) = (w.block(at(2, 0, 0)), w.block(at(3, 0, 0)));
        if round % 2 == 0 {
            assert_eq!((near, far), (block::AIR, gold()), "{round}");
        } else {
            assert_eq!((near, far), (gold(), block::AIR), "{round}");
        }
        assert_eq!(prop(w.block(at(1, 0, 0)), "extended"), Some("false"));
    }
    // A longer pulse takes the block out and back.
    w.set_block(at(1, 1, 0), state("redstone_block"));
    run(&mut w, 5);
    assert_eq!(w.block(at(3, 0, 0)), gold());
    w.set_block(at(1, 1, 0), block::AIR);
    run(&mut w, 5);
    assert_eq!(w.block(at(2, 0, 0)), gold());
}

#[test]
fn piston_moves_take_two_ticks() {
    let mut w = world();
    let piston = at(0, 0, 0);
    w.set_block(piston, facing("sticky_piston", Dir::East));
    w.set_block(at(1, 0, 0), block::STONE);
    run(&mut w, 3);
    w.set_block(at(0, 1, 0), state("redstone_block"));
    // It sets off in the tick it is powered, moves for that one and the next, and has
    // arrived after the third.
    for _ in 0..2 {
        w.tick();
        assert_eq!(name(w.block(at(2, 0, 0))), "minecraft:moving_piston");
        assert_eq!(name(w.block(at(1, 0, 0))), "minecraft:moving_piston");
        assert_eq!(prop(w.block(piston), "extended"), Some("true"));
    }
    w.tick();
    assert_eq!(w.block(at(2, 0, 0)), block::STONE);
    assert_eq!(name(w.block(at(1, 0, 0))), "minecraft:piston_head");
    w.set_block(at(0, 1, 0), block::AIR);
    w.tick();
    // Powered again on its way back, it goes out once it is back.
    assert_eq!(name(w.block(piston)), "minecraft:moving_piston");
    w.set_block(at(0, 1, 0), state("redstone_block"));
    run(&mut w, 2);
    assert_eq!(prop(w.block(piston), "extended"), Some("false"));
    assert_eq!(w.block(at(1, 0, 0)), block::STONE);
    run(&mut w, 3);
    assert_eq!(prop(w.block(piston), "extended"), Some("true"));
    assert_eq!(w.block(at(2, 0, 0)), block::STONE);
}

#[test]
fn a_zero_tick_pulse_puts_the_block_in_place_at_once() {
    let mut w = world();
    w.set_block(at(0, 0, 0), facing("sticky_piston", Dir::East));
    w.set_block(at(1, 0, 0), block::STONE);
    run(&mut w, 3);
    // On and off again within the block events of one tick.
    w.set_block(at(0, 1, 0), state("redstone_block"));
    w.tick_redstone();
    w.tick_block_events();
    w.set_block(at(0, 1, 0), block::AIR);
    w.tick_redstone();
    w.tick_block_events();
    assert_eq!(w.block(at(2, 0, 0)), block::STONE, "there within the tick");
    run(&mut w, 4);
    assert_eq!(w.block(at(2, 0, 0)), block::STONE, "and left there");
    assert_eq!(w.block(at(1, 0, 0)), block::AIR);
    assert_eq!(prop(w.block(at(0, 0, 0)), "extended"), Some("false"));
}

#[test]
fn a_comparator_makes_a_pulse_of_a_steady_signal() {
    let mut w = world();
    // The lever feeds a subtracting comparator, and through a repeater its side.
    w.set_block(at(0, 0, 0), lever(false));
    w.set_block(at(1, 0, 0), state("redstone_wire"));
    w.set_block(
        at(2, 0, 0),
        with(towards("comparator", Dir::East), "mode", "subtract"),
    );
    w.set_block(at(1, 0, 1), state("redstone_wire"));
    w.set_block(
        at(1, 0, 2),
        with(towards("repeater", Dir::South), "delay", "4"),
    );
    wires(&mut w, &[(1, 0, 3), (2, 0, 3), (3, 0, 3), (3, 0, 2)]);
    // Back up to the side of the comparator through a second repeater.
    w.set_block(at(2, 0, 1), towards("repeater", Dir::North));
    w.set_block(at(2, 0, 2), state("redstone_wire"));
    w.set_block(at(3, 0, 0), state("redstone_wire"));
    run(&mut w, 20);
    w.set_block(at(0, 0, 0), lever(true));
    // On after the comparator's two ticks; the repeaters' ten and its own two later off.
    let times = switches(&mut w, at(3, 0, 0), 60);
    assert_eq!(gaps(&times), [10], "{times:?}");
}

#[test]
fn a_quasi_powered_piston_waits_for_an_update() {
    let mut w = world();
    let piston = at(0, 0, 0);
    w.set_block(piston, facing("piston", Dir::East));
    run(&mut w, 2);
    // Next to the space above the piston, which it does not see change.
    w.set_block(at(0, 1, 1), state("redstone_block"));
    run(&mut w, 20);
    assert_eq!(prop(w.block(piston), "extended"), Some("false"));
    // Anything changing beside it wakes it: a block update detector.
    w.set_block(at(-1, 0, 0), block::STONE);
    run(&mut w, 3);
    assert_eq!(prop(w.block(piston), "extended"), Some("true"));
    // And it stays out until updated again.
    w.set_block(at(0, 1, 1), block::AIR);
    run(&mut w, 20);
    assert_eq!(prop(w.block(piston), "extended"), Some("true"));
    w.set_block(at(-1, 0, 0), block::AIR);
    run(&mut w, 3);
    assert_eq!(prop(w.block(piston), "extended"), Some("false"));
}

#[test]
fn a_two_by_two_piston_door_keeps_its_blocks() {
    let mut w = world();
    for y in 0..2 {
        w.set_block(at(0, y, 0), facing("sticky_piston", Dir::East));
        w.set_block(at(1, y, 0), gold());
        w.set_block(at(4, y, 0), gold());
        w.set_block(at(5, y, 0), facing("sticky_piston", Dir::West));
        w.set_block(at(-1, y, 0), block::STONE);
        w.set_block(at(6, y, 0), block::STONE);
    }
    // One line of dust behind each side: it powers the lower block, and the torch
    // tower's opposite is simply a lever on each upper block.
    let flip = |w: &mut World, on: bool| {
        for (x, out) in [(-1, Dir::West), (6, Dir::East)] {
            for y in 0..2 {
                let l = with(with(state("lever"), "face", "wall"), "facing", out.name());
                w.set_block(offset(at(x, y, 0), out), with_bool(l, "powered", on));
            }
        }
    };
    flip(&mut w, false);
    run(&mut w, 5);
    let blocks = |w: &mut World| count(w, "gold_block", at(1, 0, 0), at(4, 1, 0));
    for round in 0..50 {
        flip(&mut w, true);
        run(&mut w, 5);
        for y in 0..2 {
            assert_eq!(w.block(at(2, y, 0)), gold(), "{round}");
            assert_eq!(w.block(at(3, y, 0)), gold(), "{round}");
        }
        flip(&mut w, false);
        run(&mut w, 5);
        for y in 0..2 {
            assert_eq!(w.block(at(1, y, 0)), gold(), "{round}");
            assert_eq!(w.block(at(4, y, 0)), gold(), "{round}");
            assert!(is_air(w.block(at(2, y, 0))), "{round}");
        }
    }
    // Hammering the levers may leave blocks behind, but never loses or doubles one.
    for i in 0..200 {
        flip(&mut w, i % 2 == 0);
        run(&mut w, 1 + i * 7 % 5);
    }
    flip(&mut w, false);
    run(&mut w, 10);
    assert_eq!(blocks(&mut w), 4);
    assert!(w.items.is_empty());
}

/// The wiki's two-way engine A, flying east once the upper observer to the west sees
/// something.
fn flying_machine(w: &mut World, y: i32) {
    w.set_block(at(0, y, 0), state("slime_block"));
    w.set_block(at(1, y, 0), facing("sticky_piston", Dir::West));
    w.set_block(at(0, y, 1), facing("sticky_piston", Dir::East));
    w.set_block(at(1, y, 1), state("slime_block"));
    w.set_block(at(0, y + 1, 0), facing("observer", Dir::Up));
    w.set_block(at(1, y + 1, 1), facing("observer", Dir::Up));
}

#[test]
fn a_flying_machine_flies() {
    let mut w = world();
    flying_machine(&mut w, 5);
    run(&mut w, 20);
    assert_eq!(count(&mut w, "slime_block", at(-3, 5, -1), at(4, 5, 2)), 2);
    w.set_block(at(0, 7, 0), block::STONE);
    run(&mut w, 2);
    w.set_block(at(0, 7, 0), block::AIR);
    run(&mut w, 300);
    let (from, to) = (at(-40, 0, -3), at(60, 12, 4));
    let mut front = -100;
    for x in -40..=60 {
        for z in 0..2 {
            if w.block(at(x, 5, z)) == state("slime_block") {
                front = front.max(x);
            }
        }
    }
    assert!(front >= 21, "it got to {front}");
    // Stop it with obsidian, let it come to rest, and look whether it is whole.
    for z in 0..2 {
        for y in 5..7 {
            w.set_block(at(front + 6, y, z), state("obsidian"));
        }
    }
    run(&mut w, 100);
    for (block, n) in [("slime_block", 2), ("sticky_piston", 2), ("observer", 2)] {
        assert_eq!(count(&mut w, block, from, to), n, "{block}");
    }
    assert!(w.items.is_empty(), "nothing broke off");
}

#[test]
fn a_sugar_cane_farm_harvests_itself() {
    let mut w = world();
    // An observer over the piston sees the third cane grow and fires the piston under
    // it, which breaks the second one.
    w.set_block(at(0, -1, 0), block::DIRT);
    w.set_block(at(0, -1, 1), block::WATER);
    w.set_block(at(0, 0, 0), state("sugar_cane"));
    w.set_block(at(0, 1, 0), state("sugar_cane"));
    w.set_block(at(-1, 0, 0), block::STONE);
    w.set_block(at(-1, 1, 0), facing("piston", Dir::East));
    w.set_block(at(-1, 2, 0), facing("observer", Dir::East));
    w.set_block(at(-2, 2, 0), state("redstone_wire"));
    w.set_block(at(-2, 1, 0), block::STONE);
    run(&mut w, 10);
    for round in 1..=3 {
        w.items.clear();
        w.set_block(at(0, 1, 0), state("sugar_cane"));
        run(&mut w, 10);
        w.set_block(at(0, 2, 0), state("sugar_cane"));
        run(&mut w, 20);
        assert_eq!(name(w.block(at(0, 0, 0))), "minecraft:sugar_cane");
        assert!(is_air(w.block(at(0, 1, 0))), "round {round}");
        assert!(is_air(w.block(at(0, 2, 0))), "round {round}");
        assert_eq!(w.items.len(), 2, "both pieces dropped");
        assert_eq!(prop(w.block(at(-1, 1, 0)), "extended"), Some("false"));
    }
}

fn container(w: &mut World, pos: BlockPos, block: u16) {
    w.set_block(pos, block);
    w.block_entities
        .insert(pos, BlockEntity::for_block(block).expect("a container"));
}

fn stack(item: &str, count: i32) -> Stack {
    Stack::new(
        ItemInfo::id_of(&format!("minecraft:{item}")).unwrap(),
        count,
    )
}

fn items_in(w: &World, pos: BlockPos, item: &str) -> i32 {
    let id = ItemInfo::id_of(&format!("minecraft:{item}")).unwrap();
    w.block_entities[&pos]
        .stacks()
        .iter()
        .filter(|s| !s.is_empty() && s.item == id)
        .map(|s| s.count)
        .sum()
}

#[test]
fn an_item_sorter_takes_only_its_item() {
    let mut w = world();
    // The usual sorter: a filter hopper holding the item and four odd ones, read by a
    // comparator. One item too many gives two power, enough to turn off the torch that
    // locks the hopper below, which then takes the item away into a chest.
    let (top, filter, lower, chest) = (at(0, 3, 0), at(0, 2, 0), at(0, 1, 0), at(0, 1, -1));
    container(&mut w, chest, state("chest"));
    container(&mut w, lower, facing("hopper", Dir::North));
    container(&mut w, filter, facing("hopper", Dir::North));
    let slots = w.block_entities.get_mut(&filter).unwrap().stacks_mut();
    slots[0] = stack("iron_ingot", 18);
    for slot in &mut slots[1..5] {
        *slot = stack("stick", 1);
    }
    for (x, y) in [(1, 1), (2, 1), (3, 0), (1, 0)] {
        w.set_block(at(x, y, 0), block::STONE);
    }
    w.set_block(at(1, 2, 0), towards("comparator", Dir::East));
    wires(&mut w, &[(2, 2, 0), (3, 1, 0)]);
    w.set_block(at(2, 0, 0), towards("repeater", Dir::West));
    w.set_block(at(0, 0, 0), facing("redstone_wall_torch", Dir::West));
    run(&mut w, 20);
    assert_eq!(w.container_signal(filter), Some(1));
    assert_eq!(prop(w.block(lower), "enabled"), Some("false"));
    // Pour a mix through a hopper over it.
    container(&mut w, top, facing("hopper", Dir::Down));
    let slots = w.block_entities.get_mut(&top).unwrap().stacks_mut();
    slots[0] = stack("dirt", 10);
    slots[1] = stack("iron_ingot", 10);
    run(&mut w, 400);
    assert_eq!(items_in(&w, top, "dirt"), 10, "dirt does not get in");
    assert_eq!(items_in(&w, top, "iron_ingot"), 0);
    assert_eq!(items_in(&w, filter, "stick"), 4);
    let (kept, sorted) = (
        items_in(&w, filter, "iron_ingot"),
        items_in(&w, chest, "iron_ingot"),
    );
    // The last one may be locked in the lower hopper until the next comes.
    let passing = items_in(&w, lower, "iron_ingot");
    assert_eq!(kept + passing + sorted, 28);
    assert!(passing <= 1 && (9..=11).contains(&(passing + sorted)));
    assert_eq!(items_in(&w, chest, "stick"), 0);
}

#[test]
fn a_hopper_clock_swings_back_and_forth() {
    let mut w = world();
    // Two hoppers pass items to each other. Two sticky pistons slide a block of redstone
    // in front of the one that is filling, which locks it until the other one is empty.
    container(&mut w, at(0, 0, 0), facing("hopper", Dir::East));
    container(&mut w, at(1, 0, 0), facing("hopper", Dir::West));
    w.block_entities.get_mut(&at(0, 0, 0)).unwrap().stacks_mut()[0] = stack("stick", 5);
    w.set_block(at(-1, 0, 0), towards("comparator", Dir::West));
    w.set_block(at(-2, 0, 0), towards("repeater", Dir::West));
    wires(&mut w, &[(-3, 0, 0), (-3, 0, 1)]);
    w.set_block(at(-2, 0, 1), towards("repeater", Dir::East));
    w.set_block(at(-1, 0, 1), facing("sticky_piston", Dir::East));
    w.set_block(at(2, 0, 0), towards("comparator", Dir::East));
    w.set_block(at(3, 0, 0), towards("repeater", Dir::East));
    wires(&mut w, &[(4, 0, 0), (4, 0, 1)]);
    w.set_block(at(3, 0, 1), towards("repeater", Dir::West));
    w.set_block(at(2, 0, 1), facing("sticky_piston", Dir::West));
    w.set_block(at(1, 0, 1), state("redstone_block"));
    run(&mut w, 200);
    let mut left = false;
    let mut swings = Vec::new();
    for t in 0..1000 {
        w.tick();
        let now = w.block(at(0, 0, 1)) == state("redstone_block");
        if now != left {
            swings.push(t);
        }
        left = now;
    }
    let held = items_in(&w, at(0, 0, 0), "stick") + items_in(&w, at(1, 0, 0), "stick");
    assert_eq!(held, 5, "no item is lost or doubled");
    // Five items eight ticks apart, and the time the redstone takes.
    assert!(swings.len() >= 16, "{swings:?}");
    let gaps = gaps(&swings[1..]);
    assert!(gaps.windows(3).all(|g| g[0] == g[2]), "{gaps:?}");
    assert!(gaps.iter().all(|g| (33..=60).contains(g)), "{gaps:?}");
}

#[test]
fn a_move_goes_on_after_a_restart() {
    for wait in 0..=3 {
        let dir = dir();
        let mut w = open(dir.clone());
        // Across a chunk border, with a slime block taking two others along.
        w.set_block(at(14, 3, 0), facing("sticky_piston", Dir::East));
        w.set_block(at(15, 3, 0), state("slime_block"));
        w.set_block(at(15, 4, 0), block::STONE);
        w.set_block(at(16, 3, 0), gold());
        run(&mut w, 3);
        w.set_block(at(14, 4, 0), state("redstone_block"));
        run(&mut w, wait);
        w.save_all();
        drop(w);
        let mut w = open(dir);
        assert!(w.pistons.movers.len() == if wait == 1 || wait == 2 { 4 } else { 0 });
        run(&mut w, 5);
        if wait == 0 {
            // Saved before the piston heard of its power, it needs an update.
            w.redstone_changed(at(14, 3, 0));
            run(&mut w, 5);
        }
        assert_eq!(prop(w.block(at(14, 3, 0)), "extended"), Some("true"));
        assert_eq!(name(w.block(at(15, 3, 0))), "minecraft:piston_head");
        assert_eq!(w.block(at(16, 3, 0)), state("slime_block"));
        assert_eq!(w.block(at(16, 4, 0)), block::STONE);
        assert_eq!(w.block(at(17, 3, 0)), gold());
        assert!(is_air(w.block(at(15, 4, 0))));
        assert!(w.items.is_empty());
    }
}

#[test]
fn chunks_unloaded_in_the_middle_of_a_move_lose_nothing() {
    let mut w = world();
    w.set_block(at(14, 0, 0), facing("piston", Dir::East));
    w.set_block(at(15, 0, 0), block::STONE);
    run(&mut w, 3);
    w.set_block(at(14, 1, 0), state("redstone_block"));
    run(&mut w, 1);
    let players = std::mem::take(&mut w.players);
    w.unload_unseen_chunks();
    assert!(w.chunks.is_empty() && w.pistons.movers.is_empty());
    w.players = players;
    w.chunk(0, 0);
    w.chunk(1, 0);
    run(&mut w, 5);
    assert_eq!(w.block(at(16, 0, 0)), block::STONE);
    assert_eq!(name(w.block(at(15, 0, 0))), "minecraft:piston_head");
}

#[test]
fn comparators_remember_their_level() {
    let dir = dir();
    let mut w = open(dir.clone());
    container(&mut w, at(0, 0, 0), state("barrel"));
    for slot in &mut w.block_entities.get_mut(&at(0, 0, 0)).unwrap().stacks_mut()[..14] {
        *slot = stack("dirt", 64);
    }
    w.set_block(at(1, 0, 0), towards("comparator", Dir::East));
    w.set_block(at(2, 0, 0), state("redstone_wire"));
    run(&mut w, 5);
    assert_eq!(wire_power(w.block(at(2, 0, 0))), 8);
    w.save_all();
    let mut w = open(dir);
    // An update of the dust must not find a comparator giving full power.
    w.set_block(at(3, 0, 0), state("redstone_wire"));
    run(&mut w, 1);
    assert_eq!(wire_power(w.block(at(3, 0, 0))), 7);
}

#[test]
fn the_same_machine_always_runs_the_same() {
    let trace = || {
        let mut w = world();
        // High up, where slime has no ground to stick to.
        for x in -4..=4 {
            w.set_block(at(x, 4, 0), block::STONE);
        }
        w.set_block(at(0, 4, -1), block::STONE);
        // Dust feeding eight pistons at once, whose blocks run into each other.
        for i in -4..=4 {
            wires(&mut w, &[(i, 5, 0)]);
            if i != 0 {
                w.set_block(at(i, 4, 1), facing("sticky_piston", Dir::South));
                w.set_block(at(i, 4, 2), state("slime_block"));
            }
        }
        w.set_block(at(0, 5, -1), lever(false));
        let mut seen = Vec::new();
        for t in 0..60 {
            w.set_block(at(0, 5, -1), lever(t / 7 % 2 == 0));
            w.tick();
            for x in -5..=5 {
                for z in 0..5 {
                    seen.push(w.block(at(x, 4, z)));
                }
            }
        }
        seen
    };
    let first = trace();
    assert!(first.iter().any(|&s| name(s) == "minecraft:piston_head"));
    for _ in 0..3 {
        assert!(first == trace());
    }
}

/// How long redstone takes: a 15x15 field of dust blinking, and nothing at all.
#[test]
fn a_blinking_field_of_dust_is_cheap() {
    let mut w = world();
    for x in 0..15 {
        for z in 0..15 {
            wires(&mut w, &[(x, 0, z)]);
        }
    }
    run(&mut w, 5);
    let mut work = std::time::Duration::ZERO;
    let mut settle = std::time::Duration::ZERO;
    for i in 0..100 {
        w.set_block(
            at(-1, 0, 0),
            if i % 2 == 0 {
                state("redstone_block")
            } else {
                0
            },
        );
        let start = std::time::Instant::now();
        w.tick_redstone();
        settle += start.elapsed();
        let start = std::time::Instant::now();
        w.tick();
        work += start.elapsed();
        assert_eq!(
            wire_power(w.block(at(0, 0, 0))),
            if i % 2 == 0 { 15 } else { 0 }
        );
        assert_eq!(wire_power(w.block(at(7, 0, 7))), u8::from(i % 2 == 0));
        assert_eq!(wire_power(w.block(at(8, 0, 7))), 0);
    }
    let start = std::time::Instant::now();
    for _ in 0..100_000 {
        w.tick_redstone();
        w.tick_block_events();
        w.tick_moving_blocks();
        w.tick_scheduled();
    }
    println!(
        "a blink: {:?}; the tick after it: {:?}; idle: {:?}",
        settle / 100,
        work / 100,
        start.elapsed() / 100_000
    );
}
