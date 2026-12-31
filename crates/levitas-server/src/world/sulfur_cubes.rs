//! Sulfur cubes that swallow blocks, after the Minecraft Wiki's "Sulfur Cube" page: a
//! large one takes a block it is given, or finds dropped near it, and stands still with
//! it inside. Another block given to it takes the place of the first; shears take it
//! out, and death drops it. A large one falls apart into two small ones, which grow up.
//!
//! What the swallowed block does to how it bounces and slides, and lighting swallowed
//! TNT, are not done.

use levitas_nbt::{Compound, Tag};
use levitas_registry::item_has_tag;

use super::conditions::Subject;
use super::mobs::{Mob, MobKind};
use super::*;

/// What clients call the slot its block is in: the body.
const SLOT_BODY: u8 = 6;
const SWALLOWABLE: &str = "minecraft:sulfur_cube_swallowable";
/// Ticks after shearing in which it picks nothing up.
const SHEARED_REST: i32 = 100;
/// How far away it goes for a dropped block, and how near it swallows it. The wiki gives
/// no numbers.
const SEEK_RANGE: f64 = 8.0;
const SWALLOW_RANGE: f64 = 1.5;
/// How often it looks for one.
const LOOK_EVERY: u64 = 10;
/// How long small ones stay small.
const SMALL_AGE: i32 = -24_000;

#[derive(Default)]
struct Cube {
    block: Stack,
    rest: i32,
}

fn cube(mob: &mut Mob) -> &mut Cube {
    if !mob.kin.as_ref().is_some_and(|k| k.is::<Cube>()) {
        mob.kin = Some(Box::new(Cube::default()));
    }
    mob.kin
        .as_mut()
        .and_then(|k| k.downcast_mut())
        .expect("just made sure")
}

/// The block inside, or nothing.
pub(super) fn swallowed(mob: &Mob) -> Stack {
    mob.kin
        .as_ref()
        .and_then(|k| k.downcast_ref::<Cube>())
        .map_or(Stack::EMPTY, |c| c.block)
}

fn swallows(mob: &Mob, stack: &Stack) -> bool {
    mob.age >= 0
        && stack
            .info()
            .is_some_and(|i| item_has_tag(i.name, SWALLOWABLE))
}

fn block_packet(id: i32, block: Stack) -> Writer {
    let packet = Writer::packet(clientbound::SET_EQUIPMENT)
        .varint(id)
        .u8(SLOT_BODY);
    crate::inventory::write_stack(packet, block)
}

/// Puts `stack` into it; what was inside comes out.
fn swallow(w: &mut World, id: i32, mob: &mut Mob, stack: Stack) {
    let before = std::mem::replace(&mut cube(mob).block, stack.with_count(1));
    mob.persistent = true;
    mob.target = None;
    mob.path.clear();
    w.send_to_viewers(mob, block_packet(id, stack.with_count(1)));
    w.play_sound_at(
        "minecraft:entity.sulfur_cube.absorb",
        mob.pos,
        1.0,
        1.0,
        None,
    );
    if !before.is_empty() {
        w.scatter_item(mob.pos, before);
    }
}

pub(super) fn tick(w: &mut World, id: i32, mob: &mut Mob) -> bool {
    if mob.age < 0 {
        return false;
    }
    let c = cube(mob);
    c.rest = (c.rest - 1).max(0);
    let (full, rests) = (!c.block.is_empty(), c.rest > 0);
    if full {
        mob.target = None;
        mob.path.clear();
    }
    let looks = (w.tick + id as u64).is_multiple_of(LOOK_EVERY);
    if rests || full || !looks || w.items.is_empty() || !crate::rules::bool("mob_griefing") {
        return full;
    }
    let far = |at: [f64; 3]| {
        (0..3)
            .map(|i| (at[i] - mob.pos[i]).powi(2))
            .sum::<f64>()
            .sqrt()
    };
    let found = w
        .items
        .iter()
        .filter(|(_, i)| i.can_be_picked_up() && swallows(mob, &i.stack_ref()))
        .map(|(&iid, i)| (iid, i.pos(), i.stack_ref(), far(i.pos())))
        .filter(|f| f.3 <= SEEK_RANGE)
        .min_by(|a, b| a.3.total_cmp(&b.3));
    let Some((iid, at, stack, away)) = found else {
        return false;
    };
    if away > SWALLOW_RANGE {
        mob.target = Some(([at[0], at[2]], LOOK_EVERY as u32 * 2));
        return false;
    }
    w.mob_takes(iid, || Subject::mob(id, mob));
    w.take_one_item(iid, id);
    swallow(w, id, mob, stack);
    true
}

/// A player gives it a block, or shears one out of it.
pub(super) fn use_on(w: &mut World, player: i32, target: i32, slot: usize, held: &str) -> bool {
    let Some(p) = w.players.get(&player) else {
        return false;
    };
    let (stack, survival) = (p.inventory.slots[slot], p.survival());
    if held == "minecraft:shears" {
        let sheared = shear(w, target);
        if sheared && survival {
            w.damage_item(player, slot, 1, ENTITY_EVENT_MAINHAND_BREAK);
        }
        return sheared;
    }
    let Some(mut mob) = w.mobs.remove(&target) else {
        return false;
    };
    let takes = swallows(&mob, &stack) && !swallowed(&mob).same_kind(&stack);
    if takes {
        swallow(w, target, &mut mob, stack);
    }
    w.mobs.insert(target, mob);
    if takes && survival {
        if let Some(p) = w.players.get_mut(&player) {
            p.inventory.take(slot, 1);
            let update = p.inventory.set_slot_packet(slot);
            w.send(player, update);
        }
    }
    takes
}

/// Takes the block out of it. Returns whether there was one.
pub(super) fn shear(w: &mut World, target: i32) -> bool {
    let Some(mut mob) = w.mobs.remove(&target) else {
        return false;
    };
    let block = swallowed(&mob);
    if !block.is_empty() {
        let c = cube(&mut mob);
        c.block = Stack::EMPTY;
        c.rest = SHEARED_REST;
        w.send_to_viewers(&mob, block_packet(target, Stack::EMPTY));
        w.play_sound_at(
            "minecraft:entity.sulfur_cube.eject",
            mob.pos,
            1.0,
            1.0,
            None,
        );
        w.scatter_item(mob.pos, block);
    }
    w.mobs.insert(target, mob);
    !block.is_empty()
}

/// It died: its block drops, and a large one leaves two small ones.
pub(super) fn killed(w: &mut World, mob: &Mob) {
    if mob.age < 0 {
        return;
    }
    let block = swallowed(mob);
    if !block.is_empty() {
        w.scatter_item(mob.pos, block);
    }
    for side in [-0.25, 0.25] {
        let at = [mob.pos[0] + side, mob.pos[1] + 0.1, mob.pos[2] + side];
        let mut small = Mob::new(MobKind::SulfurCube, at, &mut w.rng);
        small.age = SMALL_AGE;
        small.name = mob.name;
        small.persistent = mob.persistent;
        w.mobs.insert(next_entity_id(), small);
    }
}

pub(super) fn spawn_extras(id: i32, mob: &Mob) -> Vec<Writer> {
    let block = swallowed(mob);
    if block.is_empty() {
        Vec::new()
    } else {
        vec![block_packet(id, block)]
    }
}

pub(super) fn write_nbt(mob: &Mob, nbt: &mut Compound) {
    let block = swallowed(mob);
    let mut equipment = nbt.compound("equipment").cloned().unwrap_or_default();
    equipment.remove("body");
    if !block.is_empty() {
        equipment.insert("body", block.to_nbt());
    }
    nbt.insert("equipment", equipment);
    let rest = mob
        .kin
        .as_ref()
        .and_then(|k| k.downcast_ref::<Cube>())
        .map_or(0, |c| c.rest);
    nbt.insert("pickup_timer", rest);
}

pub(super) fn read_nbt(mob: &mut Mob, nbt: &Compound) {
    let block = nbt
        .compound("equipment")
        .and_then(|e| e.get("body"))
        .and_then(Tag::as_compound)
        .map(Stack::from_nbt)
        .unwrap_or(Stack::EMPTY);
    let rest = nbt.int("pickup_timer").unwrap_or(0) as i32;
    let c = cube(mob);
    c.block = block;
    c.rest = rest;
}

/// Puts back what a bucket kept inside the cube.
pub(super) fn poured(mob: &mut Mob, content: Stack) {
    if !content.is_empty() {
        cube(mob).block = content.with_count(1);
    }
}
