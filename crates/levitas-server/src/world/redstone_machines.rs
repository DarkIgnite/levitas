//! Whole redstone machines run through the real [`World::tick`], with the timings the
//! Minecraft Wiki gives for them (Redstone circuits, Quasi-connectivity, Zero-ticking,
//! Flying machines, Block update detector).

use levitas_nbt::Compound;

use super::*;
use crate::blocks::redstone::wire_power;
use crate::blocks::{self, name, offset, prop, with, with_bool, Dir};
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
    let dir = std::env::temp_dir().join(format!(
        "levitas-machines-{}-{}",
        std::process::id(),
        next_entity_id()
    ));
    // An earlier run with the same process ID may have left a world there.
    let _ = std::fs::remove_dir_all(&dir);
    dir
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
    // In the air: grass dying under the piston would update it too.
    let piston = at(0, 5, 0);
    w.set_block(piston, facing("piston", Dir::East));
    run(&mut w, 2);
    // Next to the space above the piston, which it does not see change.
    w.set_block(at(0, 6, 1), state("redstone_block"));
    run(&mut w, 20);
    assert_eq!(prop(w.block(piston), "extended"), Some("false"));
    // Anything changing beside it wakes it: a block update detector.
    w.set_block(at(-1, 5, 0), block::STONE);
    run(&mut w, 3);
    assert_eq!(prop(w.block(piston), "extended"), Some("true"));
    // And it stays out until updated again.
    w.set_block(at(0, 6, 1), block::AIR);
    run(&mut w, 20);
    assert_eq!(prop(w.block(piston), "extended"), Some("true"));
    w.set_block(at(-1, 5, 0), block::AIR);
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

/// Powers the piston at `pos` with a block of redstone beneath it, or takes it away.
fn power(w: &mut World, pos: BlockPos, on: bool) {
    let block = if on {
        state("redstone_block")
    } else {
        block::AIR
    };
    w.set_block(offset(pos, Dir::Down), block);
}

/// Builds cells given from a corner in the air, away from the ground slime would stick
/// to.
fn build(w: &mut World, cells: &[(i32, i32, i32, u16)]) {
    for &(x, y, z, s) in cells {
        w.set_block(at(x, y, z), s);
    }
}

#[test]
fn slime_and_honey_drag_what_they_touch_but_not_each_other() {
    let mut w = world();
    let (slime, honey) = (state("slime_block"), state("honey_block"));
    let glazed = state("red_glazed_terracotta");
    build(
        &mut w,
        &[
            (0, 5, 0, facing("sticky_piston", Dir::East)),
            (1, 5, 0, slime),
            (1, 6, 0, gold()),  // dragged on top
            (1, 7, 0, gold()),  // rests on gold, which holds nothing
            (1, 5, 1, honey),   // slime and honey let go of each other
            (1, 5, -1, glazed), // slides past
            (1, 4, 0, slime),   // a branch
            (1, 3, 0, state("obsidian")),
            (1, 4, 1, gold()),
        ],
    );
    // In the way of a dragged block.
    w.set_block(at(2, 3, 1), block::STONE);
    w.set_block(at(2, 4, 1), state("torch"));
    run(&mut w, 3);
    // From behind, where no slime reaches it.
    w.set_block(at(-1, 5, 0), state("redstone_block"));
    run(&mut w, 5);
    for (x, y, z, s) in [
        (2, 5, 0, slime),
        (2, 6, 0, gold()),
        (1, 7, 0, gold()),
        (1, 5, 1, honey),
        (1, 5, -1, glazed),
        (2, 4, 0, slime),
        (1, 3, 0, state("obsidian")),
        (2, 4, 1, gold()),
    ] {
        assert_eq!(w.block(at(x, y, z)), s, "{x} {y} {z}");
    }
    assert_eq!(w.items.len(), 1, "the torch dropped");
    // And it all comes back.
    w.set_block(at(-1, 5, 0), block::AIR);
    run(&mut w, 5);
    for (x, y, z, s) in [
        (1, 5, 0, slime),
        (1, 6, 0, gold()),
        (1, 4, 0, slime),
        (1, 4, 1, gold()),
        (2, 4, 1, block::AIR),
        (2, 5, 0, block::AIR),
    ] {
        assert_eq!(w.block(at(x, y, z)), s, "{x} {y} {z}");
    }
}

#[test]
fn twelve_blocks_is_the_most_a_structure_can_have() {
    for extra in [false, true] {
        let mut w = world();
        let piston = at(0, 5, 0);
        w.set_block(piston, facing("piston", Dir::East));
        // Six slime blocks with one gold block on each.
        for x in 1..=6 {
            w.set_block(at(x, 5, 0), state("slime_block"));
            w.set_block(at(x, 6, 0), gold());
        }
        if extra {
            w.set_block(at(6, 5, 1), gold());
        }
        run(&mut w, 3);
        power(&mut w, piston, true);
        run(&mut w, 5);
        let went = if extra { "false" } else { "true" };
        assert_eq!(prop(w.block(piston), "extended"), Some(went));
        assert_eq!(
            count(&mut w, "gold_block", at(0, 5, 0), at(9, 7, 1)),
            6 + usize::from(extra)
        );
        assert_eq!(count(&mut w, "slime_block", at(0, 5, 0), at(9, 7, 1)), 6);
    }
}

#[test]
fn a_retracting_piston_leaves_what_it_cannot_pull() {
    let mut w = world();
    // Slime held by obsidian in the way back stays out; so does glazed terracotta.
    for (z, block) in [(0, "slime_block"), (4, "red_glazed_terracotta")] {
        w.set_block(at(0, 5, z), facing("sticky_piston", Dir::East));
        power(&mut w, at(0, 5, z), true);
        run(&mut w, 5);
        w.set_block(at(2, 5, z), state(block));
        if block == "slime_block" {
            w.set_block(at(2, 6, z), gold());
            w.set_block(at(1, 6, z), state("obsidian"));
        }
        power(&mut w, at(0, 5, z), false);
        run(&mut w, 5);
        assert_eq!(w.block(at(2, 5, z)), state(block));
        assert!(is_air(w.block(at(1, 5, z))));
        assert_eq!(prop(w.block(at(0, 5, z)), "extended"), Some("false"));
    }
}

#[test]
fn breaking_a_moving_piston_loses_and_doubles_nothing() {
    for hit in 0..3 {
        let mut w = world();
        let piston = at(0, 5, 0);
        w.set_block(piston, facing("sticky_piston", Dir::East));
        w.set_block(at(1, 5, 0), gold());
        run(&mut w, 3);
        power(&mut w, piston, true);
        run(&mut w, 1);
        // The piston, its head on the way, or the block on the way.
        w.set_block(at(hit, 5, 0), block::AIR);
        run(&mut w, 6);
        let left = count(&mut w, "moving_piston", at(-2, 4, -2), at(5, 8, 2));
        assert_eq!(left, 0, "{hit}");
        let heads = count(&mut w, "piston_head", at(-2, 4, -2), at(5, 8, 2));
        let bases = count(&mut w, "sticky_piston", at(-2, 4, -2), at(5, 8, 2));
        assert_eq!(heads, bases, "{hit}");
        let gold = count(&mut w, "gold_block", at(-2, 4, -2), at(5, 8, 2));
        assert_eq!(gold, usize::from(hit != 2));
        // The head took its base along, which drops.
        assert_eq!(w.items.len(), usize::from(hit == 1), "{hit}");
    }
}

/// A mob that stays where it is: a wolf told to sit.
fn wolf(w: &mut World, pos: [f64; 3]) -> i32 {
    let mut rng = Rng::new(7);
    let id = next_entity_id();
    let mut mob = mobs::Mob::new(mobs::MobKind::Wolf, pos, &mut rng);
    mob.owner = Some(1);
    mob.sitting = true;
    w.mobs.insert(id, mob);
    id
}

#[test]
fn pistons_push_every_kind_of_entity_a_block_far() {
    let mut w = world();
    let y = f64::from(Y);
    // A wide wall moved by one slime structure would be over the limit: a piston each.
    for z in 0..6 {
        w.set_block(at(0, 0, z), facing("piston", Dir::East));
        w.set_block(at(1, 0, z), gold());
    }
    run(&mut w, 3);
    let wolf = wolf(&mut w, [2.5, y, 0.5]);
    w.spawn_item_moving(stack("stick", 1), [2.2, y, 1.5], [0.0; 3]);
    let (boat, cart) = (next_entity_id(), next_entity_id());
    let new = boats::Boat::new("minecraft:oak_boat", [2.75, y, 2.5], 0.0, &mut w.rng);
    w.boats.insert(boat, new);
    let new = minecarts::Cart::new([2.5, y, 4.5], &mut w.rng);
    w.carts.insert(cart, new);
    w.prime_tnt(at(2, 0, 5), 60);
    for z in 0..6 {
        w.set_block(at(-1, 0, z), state("redstone_block"));
    }
    run(&mut w, 8);
    let item = *w.items.keys().next().unwrap();
    let tnt = *w.tnt.keys().next().unwrap();
    // Everything is now in front of where the blocks stopped, and no further than pushed.
    for (what, x, half) in [
        ("wolf", w.mobs[&wolf].pos[0], 0.3),
        ("item", w.items[&item].pos()[0], 0.125),
        ("boat", w.boats[&boat].pos[0], 0.6875),
        ("cart", w.carts[&cart].pos[0], 0.49),
        ("tnt", w.tnt[&tnt].pos()[0], 0.49),
    ] {
        assert!(x - half >= 3.0, "{what} at {x}");
        assert!(x - half <= 3.3, "{what} at {x}");
    }
}

#[test]
fn pushed_mobs_stop_at_walls() {
    let mut w = world();
    w.set_block(at(0, 0, 0), facing("piston", Dir::East));
    w.set_block(at(1, 0, 0), gold());
    w.set_block(at(3, 0, 0), block::STONE);
    let wolf = wolf(&mut w, [2.5, f64::from(Y), 0.5]);
    run(&mut w, 3);
    w.set_block(at(-1, 0, 0), state("redstone_block"));
    run(&mut w, 5);
    assert_eq!(w.block(at(2, 0, 0)), gold());
    assert!(w.mobs[&wolf].pos[0] + 0.3 <= 3.001);
}

#[test]
fn slime_flings_and_honey_carries() {
    let mut w = world();
    let y = f64::from(Y);
    // Up on a slime block: far higher than the block goes.
    w.set_block(at(0, 0, 0), facing("piston", Dir::Up));
    w.set_block(at(0, 1, 0), state("slime_block"));
    let high = wolf(&mut w, [0.5, y + 2.0, 0.5]);
    // Along on a honey block, there and back again.
    w.set_block(at(5, 0, 5), facing("sticky_piston", Dir::East));
    w.set_block(at(6, 0, 5), state("honey_block"));
    // Nothing for the honey to stick to.
    w.set_block(at(7, -1, 5), state("obsidian"));
    w.set_block(at(6, -1, 5), state("obsidian"));
    let along = wolf(&mut w, [6.5, y + 0.9375, 5.5]);
    run(&mut w, 5);
    let start = w.mobs[&along].pos[0];
    w.set_block(at(-1, 0, 0), state("redstone_block"));
    w.set_block(at(4, 0, 5), state("redstone_block"));
    let mut top = 0.0_f64;
    for _ in 0..30 {
        w.tick();
        top = top.max(w.mobs[&high].pos[1] - y);
    }
    assert!((5.0..12.0).contains(&top), "flung to {top}");
    let carried = w.mobs[&along].pos[0] - start;
    assert!((carried - 1.0).abs() < 0.05, "carried {carried}");
    w.set_block(at(4, 0, 5), block::AIR);
    run(&mut w, 5);
    let back = w.mobs[&along].pos[0] - start;
    assert!(back.abs() < 0.1, "back to {back}");
}

#[test]
fn comparators_read_what_the_wiki_lists() {
    let mut w = world();
    let read = |w: &mut World, state: u16| {
        w.set_block(at(0, 0, 0), state);
        run(w, 4);
        wire_power(w.block(at(2, 0, 0)))
    };
    w.set_block(at(1, 0, 0), towards("comparator", Dir::East));
    w.set_block(at(2, 0, 0), state("redstone_wire"));
    for (s, power) in [
        (state("cake"), 14),
        (with(state("cake"), "bites", "6"), 2),
        (with(state("bee_nest"), "honey_level", "5"), 5),
        (with(state("respawn_anchor"), "charges", "1"), 3),
        (with(state("respawn_anchor"), "charges", "4"), 15),
        (with_bool(state("end_portal_frame"), "eye", true), 15),
        (state("end_portal_frame"), 0),
        (with(state("composter"), "level", "8"), 8),
        (with(state("water_cauldron"), "level", "2"), 2),
        (state("lava_cauldron"), 3),
        (with_bool(state("copper_bulb"), "lit", true), 15),
        (
            with(state("copper_golem_statue"), "copper_golem_pose", "star"),
            4,
        ),
        (gold(), 0),
    ] {
        assert_eq!(read(&mut w, s), power, "{}", name(s));
    }
}

#[test]
fn a_sculk_sensor_hears_a_piston_and_a_comparator_tells_how() {
    let mut w = world();
    // Read through a solid block.
    let sensor = at(-1, 0, 0);
    w.set_block(sensor, state("sculk_sensor"));
    w.block_entities.insert(
        sensor,
        BlockEntity::for_block(state("sculk_sensor")).unwrap(),
    );
    w.set_block(at(0, 0, 0), gold());
    w.set_block(at(1, 0, 0), towards("comparator", Dir::East));
    w.set_block(at(2, 0, 0), state("redstone_wire"));
    let (piston, power) = (at(-1, 0, 5), at(-2, 0, 5));
    w.set_block(piston, facing("piston", Dir::East));
    run(&mut w, 5);
    let heard = |w: &mut World| {
        (0..30)
            .map(|_| {
                w.tick();
                wire_power(w.block(at(2, 0, 0)))
            })
            .max()
    };
    w.set_block(power, state("redstone_block"));
    assert_eq!(heard(&mut w), Some(10), "going out");
    run(&mut w, 60);
    w.set_block(power, block::AIR);
    assert_eq!(heard(&mut w), Some(9), "coming back");
}

#[test]
fn a_shulker_box_a_piston_breaks_keeps_its_contents() {
    let mut w = world();
    let boxed = at(1, 0, 0);
    w.set_block(at(0, 0, 0), facing("piston", Dir::East));
    w.set_block(boxed, state("shulker_box"));
    let mut entity = BlockEntity::for_block(state("shulker_box")).unwrap();
    let BlockEntity::Chest(c) = &mut entity else {
        panic!("a box holds items");
    };
    c.items[4] = stack("gold_ingot", 5);
    w.block_entities.insert(boxed, entity);
    w.set_block(at(0, 1, 0), state("redstone_block"));
    run(&mut w, 2);
    let dropped: Vec<Stack> = w.items.values().map(|i| i.stack()).collect();
    assert_eq!(dropped.len(), 1, "only the box");
    assert!(dropped[0].extra.is_some(), "with what was in it");
}

#[test]
fn comparators_read_both_halves_of_a_large_chest() {
    let mut w = world();
    // Two chests side by side, one full.
    let half = |kind| with(facing("chest", Dir::North), "type", kind);
    container(&mut w, at(0, 0, 0), half("right"));
    container(&mut w, at(-1, 0, 0), half("left"));
    let partner = blocks::chest_partner(half("right"), at(0, 0, 0)).unwrap();
    assert!(
        partner == at(-1, 0, 0) || partner == at(1, 0, 0),
        "beside it"
    );
    let far = at(-1, 0, 0);
    if partner != far {
        container(&mut w, at(0, 0, 0), half("left"));
        container(&mut w, far, half("right"));
    }
    for slot in w.block_entities.get_mut(&far).unwrap().stacks_mut() {
        *slot = stack("dirt", 64);
    }
    // Half full: 1 + 7.
    assert_eq!(w.container_signal(at(0, 0, 0)), Some(8));
    assert_eq!(w.container_signal(far), Some(8));
    // A block on either lid shuts it.
    w.set_block(at(-1, 1, 0), block::STONE);
    assert_eq!(w.container_signal(at(0, 0, 0)), Some(0));
}

#[test]
fn a_flood_of_updates_is_spread_over_ticks() {
    let mut w = world();
    // Far more dust than one tick may work through, all of it in the end right.
    for x in -60..60 {
        for z in -60..60 {
            w.set_block_unseen(at(x, 0, z), state("redstone_wire"));
        }
    }
    for x in (-60..60).step_by(8) {
        for z in (-60..60).step_by(8) {
            w.set_block(at(x, 0, z), state("redstone_block"));
        }
    }
    run(&mut w, 1);
    assert!(w.redstone_waits(), "too much for one tick");
    run(&mut w, 40);
    assert!(!w.redstone_waits());
    assert_eq!(wire_power(w.block(at(1, 0, 0))), 9);
    assert_eq!(wire_power(w.block(at(20, 0, 24))), 12);
}

#[test]
fn a_creative_player_breaking_a_head_gets_no_piston() {
    for (mode, drops) in [(0, 1), (1, 0)] {
        let mut w = world();
        let id = *w.players.keys().next().unwrap();
        w.players.get_mut(&id).unwrap().mode = mode;
        let piston = at(0, 5, 0);
        w.set_block(piston, facing("piston", Dir::East));
        power(&mut w, piston, true);
        run(&mut w, 5);
        let head = at(1, 5, 0);
        assert_eq!(name(w.block(head)), "minecraft:piston_head");
        let old = w.block(head);
        w.break_block(id, head, old);
        run(&mut w, 1);
        assert!(is_air(w.block(piston)));
        assert_eq!(w.items.len(), drops, "mode {mode}");
    }
}

#[test]
fn comparators_read_frames_carts_and_shelves() {
    let mut w = world();
    w.set_block(at(1, 0, 0), towards("comparator", Dir::East));
    w.set_block(at(2, 0, 0), state("redstone_wire"));
    let power = |w: &mut World| {
        w.redstone_dirty.push(at(0, 0, 0));
        w.redstone_dirty.push(at(-1, 0, 0));
        run(w, 5);
        wire_power(w.block(at(2, 0, 0)))
    };
    // An item frame on the far side of the block behind the comparator.
    w.set_block(at(0, 0, 0), gold());
    let frame = Compound::new()
        .with("id", "minecraft:item_frame")
        .with(
            "Pos",
            vec![-0.03125, f64::from(Y) + 0.5, 0.5]
                .into_iter()
                .map(levitas_nbt::Tag::Double)
                .collect::<Vec<_>>(),
        )
        .with("block_pos", vec![-1, Y, 0])
        .with("Facing", Dir::West.face() as i8)
        .with(
            "Item",
            Compound::new()
                .with("id", "minecraft:clock")
                .with("count", 1),
        )
        .with("ItemRotation", 4_i8);
    let mut rng = Rng::new(1);
    let frame = hanging::Hanging::from_nbt(&frame, &mut rng).expect("a frame");
    let id = next_entity_id();
    w.hanging.insert(id, frame);
    assert_eq!(power(&mut w), 5, "rotated four times");
    w.hanging.remove(&id);
    assert_eq!(power(&mut w), 0);

    // A chest minecart, half full, on a detector rail.
    w.set_block(at(0, 0, 0), state("detector_rail"));
    let mut cart = minecarts::Cart::new([0.5, f64::from(Y) + 0.0625, 0.5], &mut w.rng);
    let mut slots = vec![Stack::EMPTY; 27].into_boxed_slice();
    for s in &mut slots[..14] {
        *s = stack("dirt", 64);
    }
    cart.chest = Some(slots);
    let id = next_entity_id();
    w.carts.insert(id, cart);
    run(&mut w, 30);
    assert_eq!(prop(w.block(at(0, 0, 0)), "powered"), Some("true"));
    assert_eq!(wire_power(w.block(at(2, 0, 0))), 8);
    w.carts.remove(&id);
    run(&mut w, 40);
    assert_eq!(wire_power(w.block(at(2, 0, 0))), 0);
}

#[test]
fn a_repeater_locks_another_from_its_side() {
    let mut w = world();
    w.set_block(at(0, 0, 0), towards("repeater", Dir::East));
    w.set_block(at(0, 0, 1), towards("repeater", Dir::North));
    w.set_block(at(0, 0, 2), state("redstone_block"));
    run(&mut w, 10);
    assert_eq!(prop(w.block(at(0, 0, 0)), "locked"), Some("true"));
    // Locked, it does not see its input.
    w.set_block(at(-1, 0, 0), state("redstone_block"));
    run(&mut w, 10);
    assert_eq!(prop(w.block(at(0, 0, 0)), "powered"), Some("false"));
    w.set_block(at(0, 0, 2), block::AIR);
    run(&mut w, 10);
    assert_eq!(prop(w.block(at(0, 0, 0)), "locked"), Some("false"));
    assert_eq!(prop(w.block(at(0, 0, 0)), "powered"), Some("true"));
}

#[test]
fn dust_in_a_line_feeds_no_sides_and_lies_on_hoppers() {
    let mut w = world();
    let dust = at(1, 0, 0);
    w.set_block(at(0, 0, 0), lever(true));
    w.set_block(at(1, 0, 1), state("redstone_lamp"));
    w.set_block(dust, state("redstone_wire"));
    run(&mut w, 2);
    // It lies in a line from the lever, which leaves the lamp dark.
    assert!(!is_on(&mut w, at(1, 0, 1)));
    let hopper = at(4, 0, 0);
    container(&mut w, hopper, facing("hopper", Dir::Down));
    w.set_block(at(4, 1, 0), state("redstone_wire"));
    run(&mut w, 2);
    assert_eq!(name(w.block(at(4, 1, 0))), "minecraft:redstone_wire");
}

#[test]
fn a_repeater_updated_just_before_it_turns_off_stays_off() {
    let mut w = world();
    // The first repeater leads into another, so it switches ahead of the one beside that
    // and updates it, in the very tick both turn off. That must not leave the one beside
    // with a second tick, in which it would come on again.
    let sources = [at(-1, 0, 0), at(0, 0, 1)];
    for source in sources {
        w.set_block(source, state("redstone_block"));
    }
    w.set_block(at(0, 0, 0), towards("repeater", Dir::East));
    w.set_block(at(1, 0, 0), towards("repeater", Dir::East));
    let beside = at(1, 0, 1);
    w.set_block(beside, towards("repeater", Dir::East));
    run(&mut w, 10);
    assert!(is_on(&mut w, beside));
    for source in sources {
        w.set_block(source, block::AIR);
    }
    assert_eq!(switches(&mut w, beside, 20).len(), 1);
}

#[test]
fn water_does_not_wash_away_moving_blocks() {
    let mut w = world();
    let piston = at(0, 5, 0);
    w.set_block(piston, facing("sticky_piston", Dir::East));
    w.set_block(at(1, 5, 0), gold());
    run(&mut w, 3);
    // Water spreading all around while the block goes back and forth.
    for (x, z) in [(1, -1), (2, 1), (3, 0)] {
        w.set_block(at(x, 4, z), block::STONE);
        w.set_block(at(x, 5, z), block::WATER);
        w.set_block(at(x, 6, z), block::WATER);
    }
    for i in 0..60 {
        power(&mut w, piston, i % 2 == 0);
        run(&mut w, 3 + i % 4);
    }
    power(&mut w, piston, false);
    run(&mut w, 10);
    assert_eq!(count(&mut w, "gold_block", at(0, 4, -2), at(5, 8, 2)), 1);
    assert_eq!(prop(w.block(piston), "extended"), Some("false"));
}

#[test]
fn a_dropped_block_keeps_its_water_and_a_pushed_one_loses_it() {
    for (ticks, wet) in [(2, "true"), (5, "false")] {
        let mut w = world();
        let piston = at(0, 5, 0);
        w.set_block(piston, facing("sticky_piston", Dir::East));
        let wall = with_bool(state("oak_fence"), "waterlogged", true);
        w.set_block(at(1, 5, 0), wall);
        power(&mut w, piston, true);
        run(&mut w, ticks);
        power(&mut w, piston, false);
        run(&mut w, 1);
        let at = if wet == "true" {
            at(2, 5, 0)
        } else {
            at(1, 5, 0)
        };
        run(&mut w, 3);
        assert_eq!(name(w.block(at)), "minecraft:oak_fence");
        assert_eq!(prop(w.block(at), "waterlogged"), Some(wet));
    }
}

/// Every block of `kind` between the corners, standing or on its way.
fn all_of(w: &mut World, kind: &str, from: BlockPos, to: BlockPos) -> usize {
    let moving = w
        .pistons
        .movers
        .values()
        .filter(|m| !m.source && name(m.state).ends_with(kind))
        .count();
    moving + count(w, kind, from, to)
}

#[test]
fn random_machines_lose_and_double_nothing() {
    let kinds = [
        "gold_block",
        "slime_block",
        "honey_block",
        "red_glazed_terracotta",
        "redstone_block",
        "observer",
    ];
    for seed in 0..4 {
        let mut rng = Rng::new(seed);
        let folder = dir();
        let mut w = open(folder.clone());
        // A box full of things, open air all around, over a chunk border.
        let (from, to) = (at(2, 10, -10), at(30, 34, 15));
        let mut placed = [0; 6];
        let mut pistons = Vec::new();
        for x in 12..20 {
            for y in 20..25 {
                for z in 0..6 {
                    let pick = rng.below(16) as usize;
                    let way = Dir::ALL[rng.below(6) as usize].name();
                    let s = match pick {
                        0..6 => state(kinds[pick]),
                        6..9 => state("sticky_piston"),
                        9 => state("piston"),
                        _ => continue,
                    };
                    if pick < 6 {
                        placed[pick] += 1;
                    } else {
                        pistons.push(at(x, y, z));
                    }
                    w.set_block_unseen(at(x, y, z), with(s, "facing", way));
                }
            }
        }
        let mut moves = 0;
        for i in 0..150 {
            // Power wanders: a lever-like block set where there is room.
            let p = pistons[rng.below(pistons.len() as u32) as usize];
            let next = offset(p, Dir::ALL[rng.below(6) as usize]);
            if is_air(w.block(next)) {
                w.set_block(next, with_bool(state("oak_button"), "powered", true));
                w.set_block(next, block::AIR);
            }
            let q = pistons[rng.below(pistons.len() as u32) as usize];
            w.redstone_changed(q);
            w.tick();
            if i % 50 == 25 {
                w.save_all();
                w = open(folder.clone());
            }
            for m in w.pistons.movers.values() {
                let there = w.loaded_block(m.pos).unwrap();
                assert_eq!(name(there), "minecraft:moving_piston", "seed {seed}");
            }
            moves += w.pistons.movers.len();
            if i % 50 == 25 {
                // Right after loading, each stand-in still has its block.
                let parts = count(&mut w, "moving_piston", from, to);
                assert_eq!(parts, w.pistons.movers.len(), "seed {seed}, tick {i}");
            }
        }
        assert!(moves > 50, "seed {seed}: only {moves} moves");
        for (kind, n) in kinds.iter().zip(placed) {
            assert_eq!(all_of(&mut w, kind, from, to), n, "seed {seed}: {kind}");
        }
        let resting = count(&mut w, "sticky_piston", from, to) + count(&mut w, "piston", from, to);
        let on_the_way = w
            .pistons
            .movers
            .values()
            .filter(|m| blocks::piston::is_piston(m.state))
            .count();
        assert_eq!(resting + on_the_way, pistons.len(), "seed {seed}");
        assert!(w.items.is_empty(), "seed {seed}");
    }
}

#[test]
fn mobs_bounce_on_slime() {
    let mut w = world();
    let y = f64::from(Y);
    w.set_block(at(0, 0, 0), state("slime_block"));
    w.set_block(at(4, 0, 0), state("honey_block"));
    let (up, stuck) = (
        wolf(&mut w, [0.5, y + 13.0, 0.5]),
        wolf(&mut w, [4.5, y + 12.0, 0.5]),
    );
    let health = w.mobs[&up].health;
    let mut landed = false;
    let mut top = 0.0_f64;
    for _ in 0..80 {
        w.tick();
        let mob = &w.mobs[&up];
        landed |= mob.pos[1] < y + 1.1;
        if landed {
            top = top.max(mob.pos[1] - y - 1.0);
        }
    }
    assert!((4.0..12.0).contains(&top), "bounced {top} high");
    assert_eq!(w.mobs[&up].health, health);
    // A fifth of eleven blocks is too little to hurt.
    assert_eq!(w.mobs[&stuck].health, health);
    run(&mut w, 600);
    assert!((w.mobs[&up].pos[1] - y - 1.0).abs() < 0.01, "at rest");
}

#[test]
fn pistons_push_the_smaller_entities_too() {
    let mut w = world();
    let y = f64::from(Y);
    // Upwards, where nothing falls out of the way.
    for x in 0..2 {
        w.set_block(at(x * 2, 0, 0), facing("piston", Dir::Up));
        w.set_block(at(x * 2, 1, 0), gold());
    }
    run(&mut w, 3);
    let middle = |x: f64| [x + 0.5, y + 2.0, 0.5];
    w.spawn_xp(middle(0.0), 1);
    let stand = next_entity_id();
    let new = armor_stands::ArmorStand::new(middle(2.0), 0.0, &mut w.rng);
    w.armor_stands.insert(stand, new);
    for x in 0..2 {
        w.set_block(at(x * 2 - 1, 0, 0), state("redstone_block"));
    }
    run(&mut w, 6);
    let orb = w.orbs.values().next().expect("nobody near takes it");
    assert!(orb.pos()[1] >= y + 2.99, "{:?}", orb.pos());
    let stand = w.armor_stands[&stand].pos[1];
    assert!(stand >= y + 2.99, "{stand}");
}

#[test]
fn an_observer_pulses_once_when_a_piston_moves_it() {
    let mut w = world();
    let piston = at(0, 5, 0);
    w.set_block(piston, facing("piston", Dir::East));
    // It looks up at nothing and gives its pulse down.
    w.set_block(at(1, 5, 0), facing("observer", Dir::Up));
    w.set_block(at(2, 4, 0), state("redstone_lamp"));
    run(&mut w, 6);
    power(&mut w, piston, true);
    let times = switches(&mut w, at(2, 4, 0), 30);
    // Arrived in the third tick, two later on; the lamp goes out four after the pulse.
    assert_eq!(times, [4, 10], "{times:?}");
}

#[test]
fn comparators_read_shelves_and_command_blocks() {
    let mut w = world();
    let pos = at(0, 0, 0);
    w.set_block(at(1, 0, 0), towards("comparator", Dir::East));
    w.set_block(at(2, 0, 0), state("redstone_wire"));
    let item = |slot: i8| {
        Compound::new()
            .with("Slot", slot)
            .with("id", "minecraft:stick")
    };
    for (block, nbt, power) in [
        (
            "chiseled_bookshelf",
            Compound::new().with("last_interacted_slot", 3),
            4,
        ),
        ("chiseled_bookshelf", Compound::new(), 0),
        (
            "oak_shelf",
            Compound::new().with(
                "Items",
                vec![
                    levitas_nbt::Tag::Compound(item(0)),
                    levitas_nbt::Tag::Compound(item(2)),
                ],
            ),
            5,
        ),
        ("command_block", Compound::new().with("SuccessCount", 7), 7),
    ] {
        w.set_block(pos, state(block));
        w.block_entities.remove(&pos);
        // As a loaded chunk has it.
        let id = match block {
            "oak_shelf" => "minecraft:shelf".to_owned(),
            other => format!("minecraft:{other}"),
        };
        let saved = nbt
            .clone()
            .with("id", id)
            .with("x", pos.x)
            .with("y", pos.y)
            .with("z", pos.z);
        if let Some((_, entity)) = BlockEntity::from_nbt(&saved) {
            w.block_entities.insert(pos, entity);
        } else {
            let mut kept = storage::KeptChunkData::default();
            kept.block_entities = vec![(pos, BlockInfo::of(state(block)).name, nbt)];
            w.kept.insert(pos.chunk(), kept);
        }
        w.redstone_changed(pos);
        run(&mut w, 4);
        assert_eq!(wire_power(w.block(at(2, 0, 0))), power, "{block}");
    }
}

#[test]
fn a_pushed_pot_keeps_its_sherds_and_what_is_in_it() {
    let mut w = world();
    let (piston, pot) = (at(0, 0, 0), at(1, 0, 0));
    w.set_block(piston, facing("piston", Dir::East));
    w.set_block(pot, state("decorated_pot"));
    let sherd = stack("angler_pottery_sherd", 1).item;
    let filled = crate::world::archaeology::Pot {
        sherds: [sherd; 4],
        items: [stack("gold_ingot", 5)],
        ..Default::default()
    };
    w.block_entities
        .insert(pot, BlockEntity::Pot(Box::new(filled)));
    w.set_block(at(0, 1, 0), state("redstone_block"));
    run(&mut w, 2);
    let dropped: Vec<Stack> = w.items.values().map(|i| i.stack()).collect();
    assert_eq!(dropped.len(), 2);
    assert!(dropped.iter().any(|s| s.sherds == Some([sherd as u16; 4])));
    assert!(dropped.iter().any(|s| s.count == 5));
}
