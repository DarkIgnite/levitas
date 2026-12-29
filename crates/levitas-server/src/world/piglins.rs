//! Piglins, piglin brutes and hoglins.
//!
//! Behaviour follows the Minecraft Wiki: piglins attack players who wear no gold armour
//! and leave the others be, unless angered by a hit, by a player opening or breaking
//! something they guard (`minecraft:guarded_by_piglins`) within 16 blocks, or by a
//! neighbour being hit. Given a gold ingot (by hand, or picked up from the ground), an
//! adult piglin admires it for six seconds and then throws out a barter from
//! `gameplay/piglin_bartering`. Half of them carry crossbows. Outside the Nether
//! piglins and brutes turn into zombified piglins, and hoglins into zoglins, after 15
//! seconds.
//!
//! Piglin (wiki): one in five spawns a baby, which never grows up, carries no weapon
//! or armour and never attacks; babies admire gold ingots too but keep them instead of
//! bartering. Adults spawn with each piece of golden armour one time in ten. Piglins
//! walk over to items in the `minecraft:piglin_loved` tag, pick them up and admire them;
//! golden armour is then worn (gold is preferred to any other armour), a golden sword
//! held when the piglin had a crossbow or nothing, and the rest kept in an inventory of
//! eight stacks (a full inventory stops all but gold ingots being picked up). Gold
//! nuggets are pocketed without admiring. On death everything picked up drops except
//! gold ingots and porkchops; what it spawned with drops 8.5% of the time (1% more a
//! level of Looting) when a player killed it. Porkchops within a block are picked up
//! once in ten seconds, and babies pick up anything but leather. A piglin that picked
//! something up never despawns. With `mob_griefing` off nothing is picked up. A hurt
//! piglin stops admiring (a gold ingot is lost), and one hit by a player cannot be
//! distracted with gold until its anger is over; its angry neighbours can.
//!
//! Each adult piglin that sees an adult hoglin within 16 blocks has a 10% chance (rolled
//! once a second) of starting a hunt, unless it hunted lately or cannot hunt
//! (`CannotHunt`). The piglins around join in, and the hoglins around fight back. When
//! the hoglin dies its hunters celebrate, and one in ten dances. Whichever side is
//! outnumbered runs. Hoglins with `CannotBeHunted` are left alone. Adult piglins also
//! attack wither skeletons and withers.
//!
//! Idle piglins run from soul fire, soul torches, soul lanterns and lit soul campfires
//! (`minecraft:piglin_repellents`), and always from adult zombified piglins and from
//! zoglins; babies also from wither skeletons and withers. Hoglins keep away from
//! warped fungi, nether portals and respawn anchors (`minecraft:hoglin_repellents`)
//! within 7 blocks unless already attacking, and baby hoglins run when hurt.

use super::mobs::{Mob, MobKind};
use super::monsters::{horizontal_distance, yaw_towards};
use super::*;
use levitas_nbt::{Compound, Tag};

/// How long a piglin admires gold before it barters.
const ADMIRE_TICKS: u32 = 120;
/// How long a piglin, brute or hoglin lasts outside the Nether.
const ZOMBIFY_TICKS: u32 = 300;
/// How far piglins notice a player meddling with what they guard.
const GUARD_RANGE: f64 = 16.0;
/// How long a piglin stays angry.
const ANGER_MIN: u32 = 400;
const ANGER_SPREAD: u32 = 380;
/// Variant of a piglin that carries a crossbow (others carry a golden sword).
pub const CROSSBOW: u8 = 1;
/// Chance a piglin spawns a baby, and an adult each piece of golden armour.
const BABY_CHANCE: f64 = 0.2;
const ARMOR_CHANCE: f64 = 0.1;
/// Babies walk this much faster (0.42 against 0.35).
pub(super) const BABY_SPEED: f64 = 1.2;
/// Stacks a piglin can keep.
const INVENTORY_SIZE: usize = 8;
/// How far a piglin goes for loved items, and how close it must be to take one.
const SEEK_RANGE: f64 = 8.0;
const PICK_RANGE: f64 = 1.5;
/// A piglin looks around for items and mobs to run from this often, and up to twice as
/// long apart (at random, so a pack does not look all at once).
const SCAN_TICKS: u32 = 10;
/// How long a piglin tries to get to loved items before it gives up, and how long it
/// then ignores those out of its reach.
const SEEK_TICKS: u32 = 200;
const SEEK_REST: u32 = 200;
/// Hunting hoglins: how far piglins see them and join in, the chance a piglin seeing one
/// starts a hunt (rolled once a second), and how long before it may start another.
const HUNT_RANGE: f64 = 16.0;
const HUNT_CHANCE: f64 = 0.1;
const HUNT_COOLDOWN_MIN: u32 = 600;
const HUNT_COOLDOWN_SPREAD: u32 = 1800;
/// Spawned equipment drops with this chance, and this much more a level of Looting.
const EQUIPMENT_DROP: f64 = 0.085;
const LOOTING_DROP: f64 = 0.01;
/// The drop chance saved for equipment that was picked up: it always drops.
pub(super) const DROPS_ALWAYS: f32 = 2.0;
/// Ticks between picking up porkchops.
const PORK_TICKS: u32 = 200;
/// Ticks a baby hoglin takes to grow up.
const HOGLIN_GROWTH: i32 = 24_000;
/// Ticks between melee blows and crossbow shots.
const ATTACK_TICKS: u32 = 20;
const SHOT_TICKS: u32 = 40;
/// Celebrating a hunt: how long, and the chance of dancing.
const CELEBRATE_TICKS: u32 = 300;
const DANCE_CHANCE: f64 = 0.1;
/// Repellent blocks: how far piglins and hoglins notice them (vertically half that).
const PIGLIN_REPELLENT_RANGE: i32 = 8;
const HOGLIN_REPELLENT_RANGE: i32 = 7;
/// How close a zombified piglin or zoglin makes a piglin run.
const AVOID_RANGE: f64 = 6.0;
/// How far a fleeing piglin or hoglin runs, and for how long it keeps running.
const FLEE_DISTANCE: f64 = 8.0;
const FLEE_TICKS: u32 = 60;
/// Entity data: a piglin's baby and dancing flags.
const DATA_BABY: u8 = 17;
const DATA_DANCING: u8 = 19;
const SERIALIZER_BOOLEAN: i32 = 8;
/// Equipment slots, as the equipment packet numbers them and `equipment` names them.
const MAIN_HAND: usize = 0;
const OFF_HAND: usize = 1;
const SLOT_NAMES: [&str; 6] = ["mainhand", "offhand", "feet", "legs", "chest", "head"];
/// Golden armour by equipment slot (feet to head).
const GOLDEN_ARMOR: [&str; 4] = [
    "minecraft:golden_boots",
    "minecraft:golden_leggings",
    "minecraft:golden_chestplate",
    "minecraft:golden_helmet",
];

/// What a piglin or hoglin keeps of its own (`Mob::kin`).
#[derive(Default)]
struct Nether {
    /// Items picked up and kept (up to eight stacks).
    inventory: Vec<Stack>,
    /// Armour worn, feet to head.
    armor: [Stack; 4],
    /// Which of the armour it picked up (and so always drops).
    armor_picked: [bool; 4],
    /// A weapon picked up, in place of the one it spawned with.
    weapon: Stack,
    /// The item it is admiring.
    admired: Stack,
    /// Never hunts hoglins.
    cannot_hunt: bool,
    /// A hoglin piglins never hunt.
    cannot_be_hunted: bool,
    /// Never turns into its zombified kin.
    immune: bool,
    /// Hit by a player: gold does not distract it while it is angry.
    provoked: bool,
    /// Ticks before it picks up porkchops again.
    pork_cooldown: u32,
    /// Ticks before it may start another hunt.
    hunt_cooldown: u32,
    /// Ticks left celebrating a hunt, and whether it dances.
    celebrating: u32,
    dancing: bool,
    /// What it is running from.
    flee: Option<Flee>,
    /// Ticks before it looks around again, and what it found last: the mob it runs from
    /// and the loved item it goes for.
    scan_in: u32,
    feared: Option<i32>,
    seek: Option<i32>,
    /// Ticks spent trying to get to loved items, and left ignoring those out of reach.
    seek_ticks: u32,
    seek_rest: u32,
}

/// A piglin or hoglin running away.
struct Flee {
    from: [f64; 3],
    /// Ticks it keeps running.
    ticks: u32,
    /// Where it runs to, once chosen.
    goal: Option<BlockPos>,
}

fn get(mob: &Mob) -> Option<&Nether> {
    mob.kin.as_ref().and_then(|k| k.downcast_ref::<Nether>())
}

fn state(mob: &mut Mob) -> &mut Nether {
    if get(mob).is_none() {
        mob.kin = Some(Box::new(Nether::default()));
    }
    mob.kin
        .as_mut()
        .and_then(|k| k.downcast_mut::<Nether>())
        .expect("made above")
}

/// A mob starts running from `from`, or keeps running (on its way there already).
fn run_from(mob: &mut Mob, from: [f64; 3]) {
    let s = state(mob);
    let goal = s.flee.as_ref().and_then(|f| f.goal);
    s.flee = Some(Flee {
        from,
        ticks: FLEE_TICKS,
        goal,
    });
}

/// Whether saved equipment in `slot` was picked up, and so always drops.
pub(super) fn saved_as_picked(nbt: &Compound, slot: usize) -> bool {
    nbt.compound("drop_chances")
        .and_then(|c| c.get(SLOT_NAMES[slot]))
        .and_then(Tag::as_f64)
        .is_some_and(|c| c >= 1.0)
}

/// Whether it is one of the piglins.
pub fn is_piglin(kind: MobKind) -> bool {
    matches!(kind, MobKind::Piglin | MobKind::PiglinBrute)
}

/// Whether it is a piglin, brute or hoglin: the mobs this module runs.
pub fn nether_kin(kind: MobKind) -> bool {
    is_piglin(kind) || kind == MobKind::Hoglin
}

fn item(name: &str) -> Stack {
    ItemInfo::id_of(name).map_or(Stack::EMPTY, |i| Stack::new(i, 1))
}

fn name_of(stack: Stack) -> &'static str {
    ItemInfo::get(stack.item).map_or("", |i| i.name)
}

/// What a piglin holds: a crossbow or a golden sword, or what it picked up (babies
/// hold nothing else); a brute's golden axe.
pub fn weapon(mob: &Mob) -> Option<&'static str> {
    let picked = get(mob).map(|s| s.weapon).filter(|s| !s.is_empty());
    match mob.kind {
        MobKind::Piglin if picked.is_some() => picked.map(name_of),
        MobKind::Piglin if mob.age < 0 => None,
        MobKind::Piglin if mob.variant == CROSSBOW => Some("minecraft:crossbow"),
        MobKind::Piglin => Some("minecraft:golden_sword"),
        MobKind::PiglinBrute => Some("minecraft:golden_axe"),
        _ => None,
    }
}

/// Whether a player wears at least one piece of gold armour.
pub fn wears_gold(p: &Player) -> bool {
    (5..=8).any(|slot| {
        ItemInfo::get(p.inventory.slots[slot].item).is_some_and(|i| {
            levitas_registry::item_has_tag(i.name, "minecraft:piglin_safe_armor")
                || i.name.starts_with("minecraft:golden_")
        })
    })
}

/// The item shown in a piglin's off hand while it admires gold.
fn offhand_packet(id: i32, item: Option<i32>) -> Writer {
    equipment_packet(
        id,
        OFF_HAND,
        item.map_or(Stack::EMPTY, |i| Stack::new(i, 1)),
    )
}

fn equipment_packet(id: i32, slot: usize, stack: Stack) -> Writer {
    let packet = Writer::packet(clientbound::SET_EQUIPMENT)
        .varint(id)
        .u8(slot as u8);
    crate::inventory::write_stack(packet, stack)
}

fn flag_data(id: i32, index: u8, on: bool) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(index)
        .varint(SERIALIZER_BOOLEAN)
        .bool(on)
        .u8(0xFF)
}

/// The packets showing a piglin as it is, after it spawned for someone: baby, dancing,
/// armour.
pub(super) fn spawn_extras(id: i32, mob: &Mob) -> Vec<Writer> {
    let mut out = Vec::new();
    if mob.kind == MobKind::Piglin && mob.age < 0 {
        out.push(flag_data(id, DATA_BABY, true));
    }
    if let Some((_, item)) = mob.admiring {
        out.push(offhand_packet(id, Some(item)));
    }
    let Some(s) = get(mob) else {
        return out;
    };
    if mob.kind == MobKind::Piglin && s.dancing && s.celebrating > 0 {
        out.push(flag_data(id, DATA_DANCING, true));
    }
    for (i, &stack) in s.armor.iter().enumerate() {
        if !stack.is_empty() {
            out.push(equipment_packet(id, i + 2, stack));
        }
    }
    out
}

/// A piglin or hoglin spawned by the world: one in five is a baby; adult piglins may
/// wear golden armour.
pub(super) fn spawned(w: &mut World, mob: &mut Mob) {
    if mob.kind == MobKind::Hoglin && w.rng.f64() < BABY_CHANCE {
        mob.age = -HOGLIN_GROWTH;
        return;
    }
    if mob.kind != MobKind::Piglin {
        return;
    }
    if w.rng.f64() < BABY_CHANCE {
        mob.age = -1;
        return;
    }
    for (slot, name) in GOLDEN_ARMOR.iter().enumerate() {
        if w.rng.f64() < ARMOR_CHANCE {
            state(mob).armor[slot] = item(name);
        }
    }
}

/// Saved tags: a piglin's `IsBaby`, `CannotHunt`, `Inventory`, and its weapon and
/// armour in `equipment` (with `drop_chances` for what it picked up).
pub(super) fn write_nbt(mob: &Mob, nbt: &mut Compound) {
    if mob.kind != MobKind::Piglin {
        return;
    }
    nbt.insert("IsBaby", mob.age < 0);
    let s = get(mob);
    nbt.insert("CannotHunt", s.is_some_and(|s| s.cannot_hunt));
    let inventory: Vec<Tag> = s
        .map_or(&[][..], |s| &s.inventory[..])
        .iter()
        .map(|stack| Tag::Compound(stack.to_nbt()))
        .collect();
    nbt.insert("Inventory", inventory);
    let mut equipment = nbt.compound("equipment").cloned().unwrap_or_default();
    let mut chances = Compound::new();
    if let Some(held) = weapon(mob).map(item).filter(|s| !s.is_empty()) {
        let held = s
            .map(|s| s.weapon)
            .filter(|w| !w.is_empty())
            .unwrap_or(held);
        equipment.insert(SLOT_NAMES[MAIN_HAND], held.to_nbt());
        if s.is_some_and(|s| !s.weapon.is_empty()) {
            chances.insert(SLOT_NAMES[MAIN_HAND], DROPS_ALWAYS);
        }
    }
    if let Some(s) = s.filter(|s| !s.admired.is_empty()) {
        equipment.insert(SLOT_NAMES[OFF_HAND], s.admired.to_nbt());
    }
    for (i, stack) in s.map_or([Stack::EMPTY; 4], |s| s.armor).iter().enumerate() {
        if !stack.is_empty() {
            equipment.insert(SLOT_NAMES[i + 2], stack.to_nbt());
            if s.is_some_and(|s| s.armor_picked[i]) {
                chances.insert(SLOT_NAMES[i + 2], DROPS_ALWAYS);
            }
        }
    }
    // Even when empty, or the copy it was loaded from (`Mob::kept`) would bring back
    // what it no longer holds.
    nbt.insert("equipment", equipment);
    nbt.insert("drop_chances", chances);
}

pub(super) fn read_nbt(mob: &mut Mob, nbt: &Compound) {
    if !nether_kin(mob.kind) {
        return;
    }
    let flag = |name: &str| nbt.int(name).unwrap_or(0) != 0;
    // Both go back into the save as they came (`Mob::kept`).
    if flag("IsImmuneToZombification") {
        state(mob).immune = true;
    }
    if mob.kind == MobKind::Hoglin && flag("CannotBeHunted") {
        state(mob).cannot_be_hunted = true;
    }
    if mob.kind != MobKind::Piglin {
        return;
    }
    if let Some(baby) = nbt.int("IsBaby") {
        mob.age = if baby != 0 { -1 } else { 0 };
    }
    if flag("CannotHunt") {
        state(mob).cannot_hunt = true;
    }
    let inventory: Vec<Stack> = nbt
        .list("Inventory")
        .unwrap_or_default()
        .iter()
        .filter_map(|t| t.as_compound())
        .map(Stack::from_nbt)
        .filter(|s| !s.is_empty())
        .take(INVENTORY_SIZE)
        .collect();
    if !inventory.is_empty() {
        state(mob).inventory = inventory;
    }
    let Some(e) = nbt.compound("equipment") else {
        return;
    };
    let picked = |slot: usize| saved_as_picked(nbt, slot);
    for i in 0..4 {
        if let Some(c) = e.compound(SLOT_NAMES[i + 2]) {
            let stack = Stack::from_nbt(c);
            if !stack.is_empty() {
                state(mob).armor[i] = stack;
                state(mob).armor_picked[i] = picked(i + 2);
            }
        }
    }
    // It starts over admiring what it held.
    let admired = e
        .compound(SLOT_NAMES[OFF_HAND])
        .map_or(Stack::EMPTY, Stack::from_nbt);
    if !admired.is_empty() {
        mob.admiring = Some((ADMIRE_TICKS, admired.item));
        state(mob).admired = admired;
    }
    let held = e
        .compound(SLOT_NAMES[MAIN_HAND])
        .map_or(Stack::EMPTY, Stack::from_nbt);
    match name_of(held) {
        "" => {}
        "minecraft:crossbow" if mob.age >= 0 => mob.variant = CROSSBOW,
        "minecraft:golden_sword" if mob.age >= 0 && !picked(MAIN_HAND) => mob.variant = 0,
        _ => {
            mob.variant = 0;
            state(mob).weapon = held;
        }
    }
}

/// A mob died: a piglin drops what it picked up (but gold ingots and porkchops) and the
/// item it was admiring, and maybe what it spawned with; a baby
/// piglin killed by a player gives experience, and the hunters of a hoglin celebrate.
pub(super) fn killed(w: &mut World, id: i32, mob: &mut Mob, by_player: bool, looting: u32) {
    if mob.kind == MobKind::Hoglin {
        celebrate(w, id);
        return;
    }
    if mob.kind != MobKind::Piglin {
        return;
    }
    if mob.age < 0 && by_player && crate::rules::bool("mob_drops") {
        w.mob_xp(mob.pos, mob.kind);
    }
    let natural = weapon(mob).filter(|_| get(mob).is_none_or(|s| s.weapon.is_empty()));
    let chance = EQUIPMENT_DROP + LOOTING_DROP * f64::from(looting);
    let lucky = |w: &mut World| by_player && w.rng.f64() < chance;
    let mut drops = Vec::new();
    if let Some(stack) = natural.map(item).filter(|s| !s.is_empty()) {
        if lucky(w) {
            drops.push(worn_down(w, stack));
        }
    }
    if let Some(s) = mob.kin.as_mut().and_then(|k| k.downcast_mut::<Nether>()) {
        drops.extend(std::mem::take(&mut s.inventory).into_iter().filter(|&s| {
            !matches!(
                name_of(s),
                "minecraft:gold_ingot" | "minecraft:porkchop" | "minecraft:cooked_porkchop"
            )
        }));
        for (i, stack) in s.armor.iter_mut().map(std::mem::take).enumerate() {
            if s.armor_picked[i] {
                drops.push(stack);
            } else if !stack.is_empty() && lucky(w) {
                drops.push(worn_down(w, stack));
            }
        }
        drops.push(std::mem::take(&mut s.weapon));
        drops.push(std::mem::take(&mut s.admired));
    }
    if !crate::rules::bool("mob_drops") {
        return;
    }
    for stack in drops {
        if !stack.is_empty() {
            w.scatter_item(mob.pos, stack);
        }
    }
}

/// Spawned equipment as it drops: with a random durability.
fn worn_down(w: &mut World, mut stack: Stack) -> Stack {
    let max = ItemInfo::get(stack.item).map_or(0, |i| i.max_damage as u32);
    if max > 1 {
        stack.damage = w.rng.below(max) as i32;
    }
    stack
}

/// The piglins that hunted hoglin `id` celebrate its death (the one having its turn,
/// out of `World::mobs`, does so in `charge`).
fn celebrate(w: &mut World, id: i32) {
    let hunters: Vec<i32> = w
        .mobs
        .iter()
        .filter(|(_, m)| m.kind == MobKind::Piglin && m.prey == Some(id))
        .map(|(&pid, _)| pid)
        .collect();
    for pid in hunters {
        let Some(mut m) = w.mobs.remove(&pid) else {
            continue;
        };
        start_celebrating(w, pid, &mut m);
        w.mobs.insert(pid, m);
    }
}

/// A piglin whose hunt ended with a dead hoglin celebrates; one in ten dances.
fn start_celebrating(w: &mut World, id: i32, mob: &mut Mob) {
    mob.prey = None;
    mob.target = None;
    mob.path.clear();
    let dance = w.rng.f64() < DANCE_CHANCE;
    let s = state(mob);
    s.celebrating = CELEBRATE_TICKS;
    s.dancing = dance;
    if dance {
        w.send_to_viewers(mob, flag_data(id, DATA_DANCING, true));
    }
    w.play_sound_at("minecraft:entity.piglin.celebrate", mob.pos, 1.0, 1.0, None);
}

/// Whether a player hit it and it is still angry: gold does not distract it.
fn provoked(mob: &Mob) -> bool {
    mob.anger > 0 && get(mob).is_some_and(|s| s.provoked)
}

/// A piglin hurt or done for while admiring: it lets go of the item. A gold ingot is
/// gone, anything else goes into its pockets.
fn stop_admiring(w: &mut World, id: i32, mob: &mut Mob) {
    if mob.admiring.take().is_none() {
        return;
    }
    w.send_to_viewers(mob, offhand_packet(id, None));
    let admired = std::mem::take(&mut state(mob).admired);
    if admired.is_empty() || name_of(admired) == "minecraft:gold_ingot" {
        return;
    }
    if let Some(back) = keep(mob, admired) {
        w.scatter_item(mob.pos, back);
    }
}

fn is_loved(name: &str) -> bool {
    levitas_registry::item_has_tag(name, "minecraft:piglin_loved")
}

/// The armour slot (0 for feet to 3 for head) of a golden armour piece.
fn golden_armor_slot(name: &str) -> Option<usize> {
    GOLDEN_ARMOR.iter().position(|&n| n == name)
}

/// Whether a piglin wants an item lying around: gold ingots always, other loved items
/// and gold nuggets while it has room for them.
fn wants(mob: &Mob, name: &str) -> bool {
    if name == "minecraft:gold_ingot" {
        return true;
    }
    let full = get(mob).is_some_and(|s| s.inventory.len() >= INVENTORY_SIZE);
    !full && (is_loved(name) || name == "minecraft:gold_nugget")
}

/// Puts a stack into a piglin's inventory, on a stack of the same item if it fits.
/// Returns what did not fit.
fn keep(mob: &mut Mob, stack: Stack) -> Option<Stack> {
    let max = ItemInfo::get(stack.item).map_or(64, |i| i32::from(i.max_stack));
    let s = state(mob);
    let same = |a: &Stack| Stack { count: 1, ..*a } == Stack { count: 1, ..stack };
    if let Some(slot) = s
        .inventory
        .iter_mut()
        .find(|slot| same(slot) && slot.count + stack.count <= max)
    {
        slot.count += stack.count;
        return None;
    }
    if s.inventory.len() < INVENTORY_SIZE {
        s.inventory.push(stack);
        return None;
    }
    Some(stack)
}

/// A unit vector, flat, from `from` to `to` (zero when they are on top of each other).
fn flat_dir(from: [f64; 3], to: [f64; 3]) -> [f64; 2] {
    let (dx, dz) = (to[0] - from[0], to[2] - from[2]);
    let len = dx.hypot(dz);
    if len < 1e-6 {
        [0.0, 0.0]
    } else {
        [dx / len, dz / len]
    }
}

fn block_at(pos: [f64; 3]) -> BlockPos {
    BlockPos::new(
        pos[0].floor() as i32,
        pos[1].floor() as i32,
        pos[2].floor() as i32,
    )
}

impl World {
    /// Whether a piglin leaves player `pid` alone: one wearing gold, unless it is angry.
    pub(super) fn piglin_spares(&self, mob: &Mob, pid: i32) -> bool {
        mob.kind == MobKind::Piglin
            && mob.anger == 0
            && self.players.get(&pid).is_some_and(wears_gold)
    }

    /// A player hands a piglin a gold ingot. Returns whether it took it.
    pub(super) fn give_piglin_gold(&mut self, id: i32, target: i32, slot: usize) -> bool {
        let Some(mob) = self.mobs.get(&target) else {
            return false;
        };
        if mob.kind != MobKind::Piglin || mob.admiring.is_some() || provoked(mob) {
            return false;
        }
        let gold = item("minecraft:gold_ingot");
        if gold.is_empty() {
            return false;
        }
        if self.players.get(&id).is_some_and(|p| p.survival()) {
            let p = self.players.get_mut(&id).expect("checked");
            p.inventory.take(slot, 1);
            let update = p.inventory.set_slot_packet(slot);
            self.send(id, update);
        }
        let Some(mut mob) = self.mobs.remove(&target) else {
            return false;
        };
        self.start_admiring(target, &mut mob, gold);
        self.mobs.insert(target, mob);
        true
    }

    fn start_admiring(&mut self, id: i32, mob: &mut Mob, stack: Stack) {
        mob.admiring = Some((ADMIRE_TICKS, stack.item));
        let s = state(mob);
        s.admired = stack;
        s.seek = None;
        s.seek_ticks = 0;
        mob.hunting = None;
        mob.target = None;
        mob.path.clear();
        self.send_to_viewers(mob, offhand_packet(id, Some(stack.item)));
        self.play_sound_at(
            "minecraft:entity.piglin.admiring_item",
            mob.pos,
            1.0,
            1.0,
            None,
        );
    }

    /// A piglin's or hoglin's own turn, before it hunts: admiring and bartering,
    /// picking up gold, running from what it fears, hunting hoglins (or piglins),
    /// celebrating. Returns whether it is busy (and so does not hunt players).
    pub(super) fn tick_piglin(&mut self, id: i32, mob: &mut Mob) -> bool {
        if let Some(s) = mob.kin.as_mut().and_then(|k| k.downcast_mut::<Nether>()) {
            s.hunt_cooldown = s.hunt_cooldown.saturating_sub(1);
            s.pork_cooldown = s.pork_cooldown.saturating_sub(1);
            s.seek_rest = s.seek_rest.saturating_sub(1);
            s.provoked &= mob.anger > 0;
            if let Some(flee) = s.flee.as_mut() {
                flee.ticks = flee.ticks.saturating_sub(1);
                if flee.ticks == 0 {
                    s.flee = None;
                }
            }
        }
        match mob.kind {
            MobKind::Hoglin => return self.tick_hoglin(id, mob),
            MobKind::Piglin => {}
            _ => return false,
        }
        if mob.admiring.is_some() {
            return self.admire(id, mob) || mob.age < 0;
        }
        let s = state(mob);
        s.scan_in = s.scan_in.saturating_sub(1);
        let scan = s.scan_in == 0;
        if scan {
            s.scan_in = SCAN_TICKS + self.rng.below(SCAN_TICKS);
        }
        if self.piglin_flees(id, mob, scan) {
            state(mob).seek = None;
            return true;
        }
        if self.piglin_celebrates(id, mob) {
            return true;
        }
        if scan {
            self.pick_up_around(id, mob);
        }
        if !provoked(mob) && self.pick_up_loved(id, mob, scan) {
            return true;
        }
        let baby = mob.age < 0;
        if !baby && mob.hunting.is_none() && self.hunt_hoglins(id, mob) {
            return true;
        }
        // Babies never attack.
        baby
    }

    /// A piglin admiring an item; when done it barters a gold ingot (a baby keeps it),
    /// puts on golden armour, takes up a golden sword or keeps the item.
    fn admire(&mut self, id: i32, mob: &mut Mob) -> bool {
        let Some((ticks, item_id)) = mob.admiring.as_mut() else {
            return false;
        };
        *ticks = ticks.saturating_sub(1);
        mob.target = None;
        if *ticks > 0 {
            return true;
        }
        let item_id = *item_id;
        mob.admiring = None;
        self.send_to_viewers(mob, offhand_packet(id, None));
        let mut stack = std::mem::take(&mut state(mob).admired);
        if stack.is_empty() {
            stack = Stack::new(item_id, 1);
        }
        let name = name_of(stack);
        if name == "minecraft:gold_ingot" && mob.age >= 0 {
            self.barter(mob);
            return false;
        }
        let leftover = if let Some(slot) = golden_armor_slot(name) {
            let s = state(mob);
            let old = std::mem::replace(&mut s.armor[slot], stack);
            s.armor_picked[slot] = true;
            self.send_to_viewers(mob, equipment_packet(id, slot + 2, stack));
            // What it wore before is kept if it was gold, dropped otherwise.
            (!old.is_empty())
                .then(|| {
                    if name_of(old).starts_with("minecraft:golden_") {
                        keep(mob, old)
                    } else {
                        Some(old)
                    }
                })
                .flatten()
        } else if name == "minecraft:golden_sword"
            && matches!(weapon(mob), None | Some("minecraft:crossbow"))
        {
            let had_crossbow = weapon(mob) == Some("minecraft:crossbow");
            state(mob).weapon = stack;
            mob.variant = 0;
            self.send_to_viewers(mob, equipment_packet(id, MAIN_HAND, stack));
            had_crossbow.then(|| item("minecraft:crossbow"))
        } else {
            keep(mob, stack)
        };
        if let Some(drop) = leftover.filter(|s| !s.is_empty()) {
            self.scatter_item(mob.pos, drop);
        }
        false
    }

    /// The barter: items from the bartering table, thrown towards the nearest player.
    fn barter(&mut self, mob: &Mob) {
        let mut ctx = crate::loot::LootContext {
            state: 0,
            tool: 0,
            rng: &mut self.rng,
            enchants: crate::enchanting::Enchantments::NONE,
            entity: Default::default(),
        };
        let items = self.loot.gameplay("minecraft:piglin_bartering", &mut ctx);
        let toward = self
            .players
            .values()
            .filter(|p| p.alive)
            .map(|p| p.pos)
            .min_by(|a, b| {
                let d = |q: &[f64; 3]| (q[0] - mob.pos[0]).hypot(q[2] - mob.pos[2]);
                d(a).total_cmp(&d(b))
            });
        let from = [mob.pos[0], mob.pos[1] + 1.0, mob.pos[2]];
        for stack in items {
            let vel = match toward {
                Some(t) => {
                    let (dx, dz) = (t[0] - from[0], t[2] - from[2]);
                    let len = dx.hypot(dz).max(1e-6);
                    [dx / len * 0.3, 0.2, dz / len * 0.3]
                }
                None => [0.0, 0.2, 0.0],
            };
            self.spawn_item_moving(stack, from, vel);
        }
    }

    /// A piglin picks up porkchops right next to it (once in ten seconds), and a baby
    /// anything it does not love but leather.
    fn pick_up_around(&mut self, id: i32, mob: &mut Mob) {
        let baby = mob.age < 0;
        let (full, pork_ready) = get(mob).map_or((false, true), |s| {
            (s.inventory.len() >= INVENTORY_SIZE, s.pork_cooldown == 0)
        });
        if full || !(baby || pork_ready) || !crate::rules::bool("mob_griefing") {
            return;
        }
        let found = self.items.iter().find_map(|(&iid, item)| {
            let close = (0..3).all(|i| (item.pos()[i] - mob.pos[i]).abs() <= PICK_RANGE);
            if !close || !item.can_be_picked_up() {
                return None;
            }
            let name = name_of(item.stack_ref());
            let pork = matches!(name, "minecraft:porkchop" | "minecraft:cooked_porkchop");
            let takes = if pork {
                pork_ready
            } else {
                baby && name != "minecraft:leather" && !wants(mob, name)
            };
            takes.then(|| (iid, item.stack_ref(), pork))
        });
        let Some((iid, mut stack, pork)) = found else {
            return;
        };
        self.take_one_item(iid, id);
        stack.count = 1;
        mob.persistent = true;
        let s = state(mob);
        s.seek = None; // it may be full now
        if pork {
            s.pork_cooldown = PORK_TICKS;
        }
        if let Some(back) = keep(mob, stack) {
            self.scatter_item(mob.pos, back);
        }
    }

    /// A piglin goes for loved items lying near it and picks one up when close: gold
    /// nuggets go into its pockets, the rest is admired. It chooses the item when it looks
    /// around (`scan`), and gives up for a while when it cannot get to one. Returns
    /// whether it is busy.
    fn pick_up_loved(&mut self, id: i32, mob: &mut Mob, scan: bool) -> bool {
        if !crate::rules::bool("mob_griefing") {
            return false;
        }
        let near = |at: [f64; 3]| (0..3).all(|i| (at[i] - mob.pos[i]).abs() <= PICK_RANGE);
        let far = |at: [f64; 3]| (0..3).map(|i| (at[i] - mob.pos[i]).powi(2)).sum::<f64>();
        let was = get(mob).and_then(|s| s.seek);
        let mut seek = was;
        if scan {
            let resting = get(mob).is_some_and(|s| s.seek_rest > 0);
            seek = self
                .items
                .iter()
                .map(|(&iid, item)| (iid, item, far(item.pos())))
                .filter(|&(_, item, d)| {
                    d <= SEEK_RANGE * SEEK_RANGE
                        && (!resting || (near(item.pos()) && item.can_be_picked_up()))
                        && wants(mob, name_of(item.stack_ref()))
                })
                .min_by(|a, b| a.2.total_cmp(&b.2))
                .map(|(iid, ..)| iid);
        }
        let found = seek
            .and_then(|iid| self.items.get(&iid).map(|item| (iid, item)))
            .map(|(iid, item)| (iid, item.pos(), item.stack_ref(), item.can_be_picked_up()))
            .filter(|&(_, at, ..)| far(at) <= SEEK_RANGE * SEEK_RANGE);
        let Some((iid, at, mut stack, ready)) = found else {
            let s = state(mob);
            s.seek = None;
            if scan {
                s.seek_ticks = 0;
            }
            return false;
        };
        let close = near(at);
        let s = state(mob);
        s.seek = seek;
        s.seek_ticks += 1;
        if s.seek_ticks > SEEK_TICKS {
            s.seek = None;
            s.seek_ticks = 0;
            s.seek_rest = SEEK_REST;
            mob.target = None;
            mob.path.clear();
            return false;
        }
        if !close {
            mob.head_yaw = yaw_towards(mob.pos, at);
            let goal = block_at([at[0], at[1] + 0.01, at[2]]);
            self.piglin_walks(mob, goal, seek != was);
            return true;
        }
        if !ready {
            mob.target = None; // waits for it to settle
            return true;
        }
        let s = state(mob);
        s.seek = None;
        s.seek_ticks = 0;
        self.take_one_item(iid, id);
        stack.count = 1;
        mob.persistent = true;
        if name_of(stack) == "minecraft:gold_nugget" {
            if let Some(back) = keep(mob, stack) {
                self.scatter_item(mob.pos, back);
            }
            return false;
        }
        self.start_admiring(id, mob, stack);
        true
    }

    /// Walks a mob to `goal` without searching for a path more than once a second, however
    /// hard the goal is to reach: `fresh` when the goal is new. At the end of a path that
    /// only came close it waits for the next search.
    fn piglin_walks(&mut self, mob: &mut Mob, goal: BlockPos, fresh: bool) {
        if mob.leash_pull {
            return; // its stretched lead steers it (`leads.rs`)
        }
        let searches = fresh || mob.path_ticks <= 1;
        self.steer_along(mob, goal, fresh);
        if !searches && mob.path.is_empty() {
            mob.target = None;
        }
    }

    /// A piglin runs from zombified piglins and zoglins (babies also from wither
    /// skeletons and withers), and while idle from repellent blocks. Returns whether it
    /// is running.
    fn piglin_flees(&mut self, id: i32, mob: &mut Mob, scan: bool) -> bool {
        let baby = mob.age < 0;
        let near = |p: [f64; 3]| (0..3).all(|i| (p[i] - mob.pos[i]).abs() <= AVOID_RANGE);
        let mut feared = get(mob).and_then(|s| s.feared);
        if scan {
            feared = self
                .mobs
                .iter()
                .filter(|(_, m)| {
                    m.alive()
                        && near(m.pos)
                        && match m.kind {
                            MobKind::ZombifiedPiglin => m.age >= 0,
                            MobKind::Zoglin => true,
                            MobKind::WitherSkeleton | MobKind::Wither => baby,
                            _ => false,
                        }
                })
                .min_by(|(_, a), (_, b)| {
                    horizontal_distance(a.pos, mob.pos)
                        .total_cmp(&horizontal_distance(b.pos, mob.pos))
                })
                .map(|(&fid, _)| fid);
        }
        // What it saw last scares it for as long as it is near.
        let threat = feared
            .and_then(|f| self.mobs.get(&f))
            .filter(|m| m.alive() && near(m.pos))
            .map(|m| m.pos);
        state(mob).feared = feared.filter(|_| threat.is_some());
        let idle = mob.hunting.is_none() && mob.prey.is_none();
        let looks = (self.tick + id as u64).is_multiple_of(20);
        let threat = threat.or_else(|| {
            (idle && looks)
                .then(|| {
                    self.repellent_near(
                        mob.pos,
                        "minecraft:piglin_repellents",
                        PIGLIN_REPELLENT_RANGE,
                    )
                })
                .flatten()
        });
        self.flee_from(mob, threat)
    }

    /// The nearest block of `tag` around `pos` (soul campfires only when lit).
    fn repellent_near(&self, pos: [f64; 3], tag: &str, range: i32) -> Option<[f64; 3]> {
        let at = block_at(pos);
        let mut best: Option<(i32, BlockPos)> = None;
        for dy in -range / 2..=range / 2 {
            for dx in -range..=range {
                for dz in -range..=range {
                    let p = BlockPos::new(at.x + dx, at.y + dy, at.z + dz);
                    let Some(s) = self.loaded_block(p) else {
                        continue;
                    };
                    if is_air(s) || !levitas_registry::block_has_tag(s, tag) {
                        continue;
                    }
                    if crate::blocks::prop(s, "lit") == Some("false") {
                        continue;
                    }
                    let d = dx * dx + dy * dy + dz * dz;
                    if best.is_none_or(|(b, _)| d < b) {
                        best = Some((d, p));
                    }
                }
            }
        }
        best.map(|(_, p)| [f64::from(p.x) + 0.5, f64::from(p.y), f64::from(p.z) + 0.5])
    }

    /// A mob starts running from `threat`, or keeps running from what it ran from.
    /// Returns whether it is running.
    fn flee_from(&mut self, mob: &mut Mob, threat: Option<[f64; 3]>) -> bool {
        if let Some(t) = threat {
            run_from(mob, t);
        }
        let Some((from, chosen)) = get(mob)
            .and_then(|s| s.flee.as_ref())
            .map(|f| (f.from, f.goal))
        else {
            return false;
        };
        // It chooses where to only as often as it looks for a path there.
        let goal = match chosen.filter(|_| mob.path_ticks > 1) {
            Some(goal) => goal,
            None => {
                let mut away = flat_dir(from, mob.pos);
                if away == [0.0, 0.0] {
                    away = [1.0, 0.0];
                }
                block_at([
                    mob.pos[0] + away[0] * FLEE_DISTANCE,
                    mob.pos[1],
                    mob.pos[2] + away[1] * FLEE_DISTANCE,
                ])
            }
        };
        if let Some(flee) = state(mob).flee.as_mut() {
            flee.goal = Some(goal);
        }
        mob.hunting = None;
        let look = [f64::from(goal.x) + 0.5, mob.pos[1], f64::from(goal.z) + 0.5];
        mob.head_yaw = yaw_towards(mob.pos, look);
        self.piglin_walks(mob, goal, chosen != Some(goal));
        true
    }

    /// A piglin celebrating a hunt stands where it is (dancing, one in ten).
    fn piglin_celebrates(&mut self, id: i32, mob: &mut Mob) -> bool {
        let Some(s) = mob.kin.as_mut().and_then(|k| k.downcast_mut::<Nether>()) else {
            return false;
        };
        if s.celebrating == 0 {
            return false;
        }
        s.celebrating -= 1;
        if s.celebrating == 0 && std::mem::take(&mut s.dancing) {
            self.send_to_viewers(mob, flag_data(id, DATA_DANCING, false));
        }
        mob.target = None;
        true
    }

    /// Whether a hunting piglin or a hunted hoglin has more of the other side's adults
    /// than its own around it.
    fn outnumbered(&self, mob: &Mob) -> bool {
        let (mut own, mut others) = (1, 0);
        for m in self.mobs.values().filter(|m| m.alive() && m.age >= 0) {
            if horizontal_distance(m.pos, mob.pos) > HUNT_RANGE {
                continue;
            }
            if m.kind == mob.kind {
                own += 1;
            } else if matches!(m.kind, MobKind::Piglin | MobKind::Hoglin) {
                others += 1;
            }
        }
        others > own
    }

    /// The nearest mob in sight of a piglin that `wanted` accepts.
    fn piglin_sees(&self, mob: &Mob, wanted: impl Fn(&Mob) -> bool) -> Option<(i32, [f64; 3])> {
        let eye = [mob.pos[0], mob.pos[1] + 1.7, mob.pos[2]];
        self.mobs
            .iter()
            .filter(|(_, m)| m.alive() && wanted(m))
            .map(|(&mid, m)| (mid, m.pos, horizontal_distance(m.pos, mob.pos)))
            .filter(|&(_, p, d)| {
                d <= HUNT_RANGE && self.line_of_sight(eye, [p[0], p[1] + 0.7, p[2]])
            })
            .min_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(mid, p, _)| (mid, p))
    }

    /// An adult piglin hunts its hoglin, or may start a hunt on one it sees. Returns
    /// whether it is hunting.
    fn hunt_hoglins(&mut self, id: i32, mob: &mut Mob) -> bool {
        if mob.prey.is_some() {
            return self.charge(id, mob);
        }
        if !(self.tick + id as u64).is_multiple_of(20) {
            return false;
        }
        let foe = self.piglin_sees(mob, |m| {
            matches!(m.kind, MobKind::WitherSkeleton | MobKind::Wither)
        });
        if let Some((foe, _)) = foe {
            mob.prey = Some(foe);
            return self.charge(id, mob);
        }
        if get(mob).is_some_and(|s| s.cannot_hunt || s.hunt_cooldown > 0) {
            return false;
        }
        let seen = self.piglin_sees(mob, |m| {
            m.kind == MobKind::Hoglin && m.age >= 0 && get(m).is_none_or(|s| !s.cannot_be_hunted)
        });
        let Some((hoglin, at)) = seen else {
            return false;
        };
        if self.rng.f64() >= HUNT_CHANCE {
            return false;
        }
        self.start_hunt(id, mob, hoglin, at);
        self.charge(id, mob)
    }

    /// Piglin `id` starts a hunt on `hoglin`: the adult piglins around join in, and the
    /// hoglins around turn on it.
    fn start_hunt(&mut self, id: i32, mob: &mut Mob, hoglin: i32, at: [f64; 3]) {
        mob.prey = Some(hoglin);
        let cooldown = HUNT_COOLDOWN_MIN + self.rng.below(HUNT_COOLDOWN_SPREAD);
        state(mob).hunt_cooldown = cooldown;
        let pos = mob.pos;
        for (&mid, m) in self.mobs.iter_mut() {
            if !m.alive() || m.age < 0 || m.prey.is_some() {
                continue;
            }
            let joins = m.kind == MobKind::Piglin
                && get(m).is_none_or(|s| !s.cannot_hunt)
                && m.hunting.is_none()
                && m.admiring.is_none()
                && horizontal_distance(m.pos, pos) <= HUNT_RANGE;
            let fights = m.kind == MobKind::Hoglin && horizontal_distance(m.pos, at) <= HUNT_RANGE;
            if joins && mid != hoglin {
                m.prey = Some(hoglin);
            } else if fights {
                m.prey = Some(id);
            }
        }
    }

    /// A piglin or hoglin goes for its prey (a mob) and attacks it: a blow when close,
    /// or a crossbow shot. Returns false once the prey is gone or out of reach.
    fn charge(&mut self, id: i32, mob: &mut Mob) -> bool {
        mob.attack_cooldown = mob.attack_cooldown.saturating_sub(1);
        let prey = mob.prey.and_then(|p| {
            self.mobs
                .get(&p)
                .filter(|m| m.alive())
                .map(|m| (p, m.pos, m.size().0))
        });
        let Some((pid, target, width)) =
            prey.filter(|&(_, at, _)| horizontal_distance(at, mob.pos) <= HUNT_RANGE * 1.5)
        else {
            mob.prey = None;
            return false;
        };
        let hunt = mob.kind == MobKind::Hoglin
            || self
                .mobs
                .get(&pid)
                .is_some_and(|m| m.kind == MobKind::Hoglin);
        if hunt && (self.tick + id as u64).is_multiple_of(20) && self.outnumbered(mob) {
            mob.prey = None;
            run_from(mob, target);
            let sound = format!("minecraft:entity.{}.retreat", mob.kind.sound());
            self.play_sound_at(&sound, mob.pos, 1.0, 1.0, None);
            return false;
        }
        let distance = horizontal_distance(target, mob.pos);
        let dy = target[1] - mob.pos[1];
        mob.head_yaw = yaw_towards(mob.pos, target);
        if mob.kind == MobKind::Piglin && weapon(mob) == Some("minecraft:crossbow") {
            if distance > 8.0 {
                self.follow_path(mob, block_at([target[0], target[1] + 0.01, target[2]]));
            } else {
                mob.target = None;
            }
            if mob.attack_cooldown == 0 && distance <= 16.0 {
                self.shoot_at(id, mob, target, distance);
                self.play_sound_at("minecraft:item.crossbow.shoot", mob.pos, 1.0, 1.0, None);
                mob.attack_cooldown = SHOT_TICKS;
            }
            return true;
        }
        self.follow_path(mob, block_at([target[0], target[1] + 0.01, target[2]]));
        let (own, _) = mob.size();
        let reach = ((own * 2.0).powi(2) + 0.6).sqrt() + width / 2.0;
        if distance <= reach && dy.abs() < 1.5 && mob.attack_cooldown == 0 {
            mob.attack_cooldown = ATTACK_TICKS;
            self.send_to_viewers(mob, super::swing(id, 0));
            let away = flat_dir(mob.pos, target);
            let damage = mob.attack_damage();
            self.hit_mob(pid, damage, None, away, "minecraft:mob_attack");
            if mob.kind == MobKind::Piglin && hunt && self.mobs.get(&pid).is_none_or(|m| !m.alive())
            {
                start_celebrating(self, id, mob);
                return true;
            }
            // The hit one's kin turn on the attacker.
            if let Some(m) = self.mobs.get_mut(&pid) {
                if m.kind == MobKind::Hoglin && m.age >= 0 && m.prey.is_none() {
                    m.prey = Some(id);
                }
            }
        }
        true
    }

    /// A hoglin's own turn: running from repellent blocks (unless attacking) or, as a
    /// baby, after being hurt; fighting the piglins that hunt it. Returns whether it is
    /// busy.
    fn tick_hoglin(&mut self, id: i32, mob: &mut Mob) -> bool {
        if mob.love > 0 {
            mob.persistent = true; // fed hoglins never despawn
        }
        let attacking = mob.hunting.is_some() || mob.prey.is_some();
        let scan = (self.tick + id as u64).is_multiple_of(20);
        let threat = (!attacking && scan)
            .then(|| {
                self.repellent_near(
                    mob.pos,
                    "minecraft:hoglin_repellents",
                    HOGLIN_REPELLENT_RANGE,
                )
            })
            .flatten();
        if self.flee_from(mob, threat) {
            return true;
        }
        if mob.prey.is_some() && mob.hunting.is_none() {
            if mob.age < 0 {
                mob.prey = None;
                return false;
            }
            return self.charge(id, mob);
        }
        false
    }

    /// A piglin or hoglin took damage and lived: a piglin stops admiring, and a baby
    /// hoglin or baby piglin runs from where the hit came from.
    pub(super) fn piglin_hurt(&mut self, id: i32, mob: &mut Mob, by_player: bool) {
        if mob.kind == MobKind::Piglin {
            stop_admiring(self, id, mob);
            if by_player && mob.age >= 0 {
                state(mob).provoked = true;
            }
        }
        if !matches!(mob.kind, MobKind::Hoglin | MobKind::Piglin) || mob.age >= 0 {
            return;
        }
        let from = self
            .players
            .values()
            .filter(|p| p.alive)
            .map(|p| p.pos)
            .min_by(|a, b| {
                horizontal_distance(*a, mob.pos).total_cmp(&horizontal_distance(*b, mob.pos))
            })
            .unwrap_or([mob.pos[0] + 1.0, mob.pos[1], mob.pos[2]]);
        run_from(mob, from);
        mob.hunting = None;
    }

    /// A player hit a piglin: every piglin and brute within 16 blocks turns on them.
    pub(super) fn piglins_angered_at(&mut self, at: [f64; 3], attacker: i32) {
        let ids: Vec<i32> = self
            .mobs
            .iter()
            .filter(|(_, m)| {
                is_piglin(m.kind)
                    && m.alive()
                    && m.age >= 0
                    && (m.pos[0] - at[0]).hypot(m.pos[2] - at[2]) <= GUARD_RANGE
            })
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            let anger = ANGER_MIN + self.rng.below(ANGER_SPREAD);
            if let Some(mut m) = self.mobs.remove(&id) {
                m.anger = anger;
                m.hunting = Some(attacker);
                self.mobs.insert(id, m);
            }
        }
    }

    /// A player opened or broke a block piglins guard (chests, gold blocks, gold ore):
    /// piglins around turn on them.
    pub(super) fn piglins_guard(&mut self, id: i32, pos: BlockPos, state: u16) {
        if !block_has_tag(state, "minecraft:guarded_by_piglins") {
            return;
        }
        let at = [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y),
            f64::from(pos.z) + 0.5,
        ];
        let near = self.mobs.values().any(|m| {
            m.kind == MobKind::Piglin
                && m.alive()
                && (0..3)
                    .map(|i| (m.pos[i] - at[i]).powi(2))
                    .sum::<f64>()
                    .sqrt()
                    <= GUARD_RANGE
        });
        if near && self.players.get(&id).is_some_and(|p| p.survival()) {
            self.piglins_angered_at(at, id);
        }
    }

    /// Outside the Nether, piglins, brutes and hoglins shake for 15 seconds and turn
    /// into their zombified kin. Returns the new mob once it turned.
    pub(super) fn zombify(&mut self, id: i32, mob: &mut Mob) {
        let turns_into = match mob.kind {
            MobKind::Piglin | MobKind::PiglinBrute => MobKind::ZombifiedPiglin,
            MobKind::Hoglin => MobKind::Zoglin,
            _ => return,
        };
        if self.dimension == super::dimension::Dimension::Nether
            || get(mob).is_some_and(|s| s.immune)
        {
            mob.converting = None;
            return;
        }
        let left = mob.converting.get_or_insert(ZOMBIFY_TICKS);
        *left = left.saturating_sub(1);
        if *left > 0 {
            return;
        }
        let mut new = Mob::new(turns_into, mob.pos, &mut self.rng);
        new.uuid = mob.uuid;
        new.name = mob.name;
        new.yaw = mob.yaw;
        new.head_yaw = mob.head_yaw;
        new.age = mob.age.min(0);
        new.persistent = mob.persistent;
        if mob.kind == MobKind::Piglin {
            // It keeps its weapon and armour, and lets go of the rest.
            let held = get(mob).map(|s| s.weapon).filter(|s| !s.is_empty());
            let picked = held.is_some();
            let held = held.or_else(|| weapon(mob).map(item));
            let s = std::mem::take(state(mob));
            let jockey = new.jockey.get_or_insert_with(Box::default);
            jockey.equipment[MAIN_HAND] = held.unwrap_or(Stack::EMPTY);
            jockey.equipment[2..].copy_from_slice(&s.armor);
            // What it had picked up still always drops.
            jockey.always_drops[MAIN_HAND] = picked;
            jockey.always_drops[2..].copy_from_slice(&s.armor_picked);
            for stack in s.inventory.into_iter().chain([s.admired]) {
                if !stack.is_empty() {
                    self.scatter_item(mob.pos, stack);
                }
            }
        }
        new.viewers = std::mem::take(&mut mob.viewers);
        self.send_to_viewers(&new, super::items::remove_entity(id));
        for p in new.spawn_packets(id) {
            self.send_to_viewers(&new, p);
        }
        let sound = format!(
            "minecraft:entity.{}.converted_to_zombified",
            mob.kind.sound()
        );
        self.play_sound_at(&sound, mob.pos, 1.0, 1.0, None);
        *mob = new;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    fn world_with_player() -> (World, i32) {
        let dir = std::env::temp_dir().join(format!(
            "levitas-piglin-{}-{}",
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
            uuid: 9,
            properties: Vec::new(),
        };
        let mut p = Player::new(profile, out, [2.5, -60.0, 2.5]);
        p.inventory.slots[36] = Stack::new(ItemInfo::id_of("minecraft:gold_ingot").unwrap(), 4);
        w.players.insert(alice, p);
        (w, alice)
    }

    #[test]
    fn piglins_spare_gold_wearers_unless_angered() {
        let (mut w, alice) = world_with_player();
        let piglin = Mob::new(MobKind::Piglin, [4.5, -60.0, 2.5], &mut w.rng);
        assert!(!w.piglin_spares(&piglin, alice), "no gold, no mercy");
        let helmet = ItemInfo::id_of("minecraft:golden_helmet").unwrap();
        w.players.get_mut(&alice).unwrap().inventory.slots[5] = Stack::new(helmet, 1);
        assert!(w.piglin_spares(&piglin, alice));
        let id = next_entity_id();
        w.mobs.insert(id, piglin);
        w.piglins_angered_at([4.5, -60.0, 2.5], alice);
        assert!(!w.piglin_spares(&w.mobs[&id], alice), "angry now");
        assert_eq!(w.mobs[&id].hunting, Some(alice));
        // A brute never spares anyone.
        let brute = Mob::new(MobKind::PiglinBrute, [4.5, -60.0, 2.5], &mut w.rng);
        assert!(!w.piglin_spares(&brute, alice));
    }

    #[test]
    fn piglins_barter_gold_after_admiring_it() {
        let (mut w, alice) = world_with_player();
        let id = next_entity_id();
        let mut piglin = Mob::new(MobKind::Piglin, [4.5, -60.0, 2.5], &mut w.rng);
        piglin.age = 0;
        w.mobs.insert(id, piglin);
        assert!(w.give_piglin_gold(alice, id, 36));
        assert_eq!(w.players[&alice].inventory.slots[36].count, 3);
        assert!(w.mobs[&id].admiring.is_some());
        let before = w.items.len();
        for _ in 0..ADMIRE_TICKS {
            let mut m = w.mobs.remove(&id).unwrap();
            w.tick_piglin(id, &mut m);
            w.mobs.insert(id, m);
        }
        assert!(w.mobs[&id].admiring.is_none());
        assert!(w.items.len() > before, "a barter was thrown out");
    }

    fn put(w: &mut World, kind: MobKind, x: f64, z: f64) -> i32 {
        let mut mob = Mob::new(kind, [x, -60.0, z], &mut w.rng);
        mob.age = 0;
        mob.variant = 0;
        let id = next_entity_id();
        w.mobs.insert(id, mob);
        id
    }

    /// Runs a mob's own turn once.
    fn turn(w: &mut World, id: i32) -> bool {
        let mut m = w.mobs.remove(&id).unwrap();
        let busy = w.tick_piglin(id, &mut m);
        w.mobs.insert(id, m);
        busy
    }

    fn drop_item(w: &mut World, name: &str, x: f64) {
        w.spawn_item_moving(item(name), [x, -60.0, 2.5], [0.0; 3]);
        let iid = *w.items.keys().max().unwrap();
        let mut nbt = w.items[&iid].to_nbt();
        nbt.insert("PickupDelay", 0i16);
        let ready = super::items::ItemEntity::from_nbt(&nbt).unwrap();
        w.items.insert(iid, ready);
    }

    fn lying(w: &World, name: &str) -> usize {
        let id = ItemInfo::id_of(name).unwrap();
        w.items.values().filter(|i| i.stack().item == id).count()
    }

    #[test]
    fn one_piglin_in_five_is_a_baby_without_weapon_or_armour() {
        let (mut w, _) = world_with_player();
        let (mut babies, mut pieces) = (0, 0);
        for _ in 0..2000 {
            let mut m = Mob::new(MobKind::Piglin, [4.5, -60.0, 2.5], &mut w.rng);
            m.age = 0;
            spawned(&mut w, &mut m);
            let armor = get(&m).map_or(0, |s| s.armor.iter().filter(|a| !a.is_empty()).count());
            if m.age < 0 {
                babies += 1;
                assert_eq!(weapon(&m), None);
                assert_eq!(armor, 0);
            } else {
                assert!(weapon(&m).is_some());
                pieces += armor;
            }
        }
        assert!((280..520).contains(&babies), "{babies} babies");
        assert!((450..840).contains(&pieces), "{pieces} pieces of armour");
    }

    #[test]
    fn baby_piglins_keep_gold_without_bartering_and_never_attack() {
        let (mut w, alice) = world_with_player();
        let id = put(&mut w, MobKind::Piglin, 4.5, 2.5);
        w.mobs.get_mut(&id).unwrap().age = -1;
        assert!(w.give_piglin_gold(alice, id, 36));
        for _ in 0..ADMIRE_TICKS + 5 {
            assert!(turn(&mut w, id), "a baby never goes on to hunt players");
        }
        assert!(w.mobs[&id].admiring.is_none());
        assert!(w.items.is_empty(), "no barter");
        let kept = &get(&w.mobs[&id]).unwrap().inventory;
        assert_eq!(kept.len(), 1);
        assert_eq!(name_of(kept[0]), "minecraft:gold_ingot");
    }

    #[test]
    fn piglins_wear_golden_armour_and_take_golden_swords() {
        let (mut w, _) = world_with_player();
        let id = put(&mut w, MobKind::Piglin, 4.5, 2.5);
        w.mobs.get_mut(&id).unwrap().variant = CROSSBOW;
        for name in [
            "minecraft:golden_helmet",
            "minecraft:golden_sword",
            "minecraft:clock",
            "minecraft:stick",
        ] {
            drop_item(&mut w, name, 4.5);
            for _ in 0..ADMIRE_TICKS + 2 * SCAN_TICKS + 2 {
                turn(&mut w, id);
            }
        }
        let m = &w.mobs[&id];
        let s = get(m).unwrap();
        assert_eq!(name_of(s.armor[3]), "minecraft:golden_helmet");
        assert_eq!(weapon(m), Some("minecraft:golden_sword"));
        assert_eq!(s.inventory.len(), 1, "the clock is kept");
        assert!(m.persistent);
        assert_eq!(lying(&w, "minecraft:stick"), 1, "sticks are left alone");
        assert_eq!(lying(&w, "minecraft:crossbow"), 1, "its old weapon");

        // It all survives a save.
        let nbt = m.to_nbt();
        let mut back = Mob::from_nbt(&nbt, &mut w.rng).unwrap();
        let s = get(&back).unwrap();
        assert_eq!(name_of(s.armor[3]), "minecraft:golden_helmet");
        assert!(s.armor_picked[3]);
        assert_eq!(name_of(s.weapon), "minecraft:golden_sword");
        assert_eq!(s.inventory.len(), 1);

        // What it picked up always drops, whatever killed it.
        w.items.clear();
        killed(&mut w, id, &mut back, false, 0);
        for name in [
            "minecraft:golden_helmet",
            "minecraft:golden_sword",
            "minecraft:clock",
        ] {
            assert_eq!(lying(&w, name), 1, "{name}");
        }
    }

    #[test]
    fn a_full_piglin_takes_only_ingots() {
        let (mut w, _) = world_with_player();
        let id = put(&mut w, MobKind::Piglin, 4.5, 2.5);
        let m = w.mobs.get_mut(&id).unwrap();
        state(m).inventory = vec![item("minecraft:bell"); INVENTORY_SIZE];
        assert!(!wants(m, "minecraft:clock"));
        assert!(!wants(m, "minecraft:gold_nugget"));
        assert!(wants(m, "minecraft:gold_ingot"));
    }

    #[test]
    fn babies_take_anything_but_leather_and_adults_only_porkchops() {
        let (mut w, _) = world_with_player();
        let adult = put(&mut w, MobKind::Piglin, 4.5, 2.5);
        let names = ["minecraft:leather", "minecraft:stick", "minecraft:porkchop"];
        for name in names {
            drop_item(&mut w, name, 4.5);
        }
        for _ in 0..SCAN_TICKS * 4 {
            turn(&mut w, adult);
        }
        assert_eq!(names.map(|n| lying(&w, n)), [1, 1, 0]);
        w.mobs.get_mut(&adult).unwrap().age = -1;
        for _ in 0..SCAN_TICKS * 4 {
            turn(&mut w, adult);
        }
        assert_eq!(names.map(|n| lying(&w, n)), [1, 0, 0]);
    }

    #[test]
    fn a_hit_piglin_loses_its_ingot_and_cannot_be_distracted() {
        let (mut w, alice) = world_with_player();
        let hit = put(&mut w, MobKind::Piglin, 4.5, 2.5);
        let other = put(&mut w, MobKind::Piglin, 6.5, 2.5);
        assert!(w.give_piglin_gold(alice, hit, 36));
        w.hit_mob(hit, 1.0, Some(alice), [1.0, 0.0], "minecraft:player_attack");
        assert!(w.mobs[&hit].admiring.is_none());
        assert_eq!(lying(&w, "minecraft:gold_ingot"), 0, "the ingot is gone");
        assert!(w.mobs[&hit].anger > 0 && w.mobs[&other].anger > 0);
        assert!(!w.give_piglin_gold(alice, hit, 36), "too angry for gold");
        assert!(w.give_piglin_gold(alice, other, 36), "gold calms the other");
    }

    #[test]
    fn piglins_hunt_hoglins_and_celebrate() {
        let (mut w, _) = world_with_player();
        let a = put(&mut w, MobKind::Piglin, 4.5, 2.5);
        let b = put(&mut w, MobKind::Piglin, 4.5, 5.5);
        let hoglin = put(&mut w, MobKind::Hoglin, 7.5, 2.5);
        // One roll in ten a second: sure to come up in 200 seconds.
        for _ in 0..4000 {
            w.tick += 1;
            turn(&mut w, a);
            if w.mobs[&a].prey.is_some() {
                break;
            }
        }
        assert_eq!(w.mobs[&a].prey, Some(hoglin));
        assert_eq!(w.mobs[&b].prey, Some(hoglin), "its friend joins in");
        assert_eq!(w.mobs[&hoglin].prey, Some(a), "the hoglin fights back");
        let mut m = w.mobs.remove(&hoglin).unwrap();
        w.kill_mob(hoglin, &mut m);
        for id in [a, b] {
            assert!(get(&w.mobs[&id]).unwrap().celebrating > 0);
            assert_eq!(w.mobs[&id].prey, None);
            assert!(turn(&mut w, id), "too happy for anything else");
        }
    }

    #[test]
    fn a_hunt_ends_with_a_dead_hoglin() {
        let (mut w, _) = world_with_player();
        w.players.clear();
        w.dimension = super::super::dimension::Dimension::Nether;
        let piglins = [2.5, 4.5, 6.5].map(|z| put(&mut w, MobKind::Piglin, 4.5, z));
        let hoglin = put(&mut w, MobKind::Hoglin, 9.5, 4.5);
        for id in piglins {
            let m = w.mobs.get_mut(&id).unwrap();
            m.prey = Some(hoglin);
            m.persistent = true;
        }
        w.mobs.get_mut(&hoglin).unwrap().persistent = true;
        for _ in 0..2000 {
            w.tick += 1;
            w.tick_mobs();
            if !w.mobs.get(&hoglin).is_some_and(|m| m.alive()) {
                break;
            }
        }
        assert!(!w.mobs.get(&hoglin).is_some_and(|m| m.alive()));
        let happy = piglins
            .iter()
            .filter_map(|id| w.mobs.get(id).and_then(get))
            .any(|s| s.celebrating > 0);
        assert!(happy, "they celebrate");
    }

    #[test]
    fn a_lone_hunter_celebrates_its_own_kill() {
        let (mut w, _) = world_with_player();
        let piglin = put(&mut w, MobKind::Piglin, 4.5, 2.5);
        let hoglin = put(&mut w, MobKind::Hoglin, 5.5, 2.5);
        w.mobs.get_mut(&piglin).unwrap().prey = Some(hoglin);
        w.mobs.get_mut(&hoglin).unwrap().health = 0.5;
        assert!(turn(&mut w, piglin));
        assert!(!w.mobs.get(&hoglin).is_some_and(|m| m.alive()));
        assert_eq!(w.mobs[&piglin].prey, None);
        assert_eq!(get(&w.mobs[&piglin]).unwrap().celebrating, CELEBRATE_TICKS);
    }

    #[test]
    fn bastion_piglins_do_not_join_a_hunt() {
        let (mut w, _) = world_with_player();
        let hunter = put(&mut w, MobKind::Piglin, 4.5, 2.5);
        let friend = put(&mut w, MobKind::Piglin, 4.5, 4.5);
        let bastion = put(&mut w, MobKind::Piglin, 4.5, 5.5);
        let hoglin = put(&mut w, MobKind::Hoglin, 7.5, 2.5);
        state(w.mobs.get_mut(&bastion).unwrap()).cannot_hunt = true;
        let mut m = w.mobs.remove(&hunter).unwrap();
        w.start_hunt(hunter, &mut m, hoglin, [7.5, -60.0, 2.5]);
        assert_eq!(m.prey, Some(hoglin));
        assert_eq!(w.mobs[&friend].prey, Some(hoglin));
        assert_eq!(w.mobs[&bastion].prey, None);
    }

    #[test]
    fn saving_while_admiring_does_not_copy_the_item() {
        let (mut w, _) = world_with_player();
        let id = put(&mut w, MobKind::Piglin, 4.5, 2.5);
        w.mobs.get_mut(&id).unwrap().age = -1;
        drop_item(&mut w, "minecraft:clock", 4.5);
        turn(&mut w, id);
        assert!(w.mobs[&id].admiring.is_some());
        for _ in 0..3 {
            let nbt = w.mobs[&id].to_nbt();
            let back = Mob::from_nbt(&nbt, &mut w.rng).unwrap();
            w.mobs.insert(id, back);
            for _ in 0..ADMIRE_TICKS + 1 {
                turn(&mut w, id);
            }
            let m = &w.mobs[&id];
            assert!(m.admiring.is_none());
            assert_eq!(get(m).unwrap().inventory.len(), 1);
            assert_eq!(get(m).unwrap().inventory[0].count, 1);
            let equipment = m.to_nbt().compound("equipment").cloned().unwrap();
            assert!(equipment.is_empty(), "nothing in its hands");
        }
    }

    /// Runs a mob's turn `turns` times where it stands, and counts its path searches.
    fn searches(w: &mut World, id: i32, turns: u32) -> u32 {
        let mut count = 0;
        for _ in 0..turns {
            w.tick += 1;
            let before = w.mobs[&id].path_ticks;
            let walks = turn(w, id);
            count += u32::from(walks && w.mobs[&id].path_ticks > before.saturating_sub(1));
        }
        count
    }

    #[test]
    fn a_boxed_in_piglin_does_not_search_for_a_way_out_every_tick() {
        let (mut w, _) = world_with_player();
        let id = put(&mut w, MobKind::Piglin, 4.5, 2.5);
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for y in -60..-57 {
                let at = BlockPos::new(4 + dx, y, 2 + dz);
                w.set_block(at, block_state("minecraft:stone"));
            }
        }
        let foe = put(&mut w, MobKind::Zoglin, 7.5, 2.5);
        let n = searches(&mut w, id, 100);
        assert!((1..=6).contains(&n), "{n} searches while fleeing");
        w.mobs.remove(&foe);
        for _ in 0..FLEE_TICKS + 1 {
            turn(&mut w, id);
        }

        // Gold it cannot get to: it tries, gives up, and leaves it alone for a while.
        drop_item(&mut w, "minecraft:gold_ingot", 8.5);
        let n = searches(&mut w, id, 100);
        assert!((1..=6).contains(&n), "{n} searches for the gold");
        let mut busy = 0;
        for _ in 0..SEEK_TICKS + SCAN_TICKS * 2 {
            busy = if turn(&mut w, id) { busy + 1 } else { 0 };
        }
        assert_eq!(busy, 0, "it gave up");
        assert!(get(&w.mobs[&id]).unwrap().seek_rest > 0);
    }

    #[test]
    fn some_piglins_and_hoglins_take_no_part_in_hunts() {
        let (mut w, _) = world_with_player();
        let piglin = put(&mut w, MobKind::Piglin, 4.5, 2.5);
        let hoglin = put(&mut w, MobKind::Hoglin, 7.5, 2.5);
        let mut nbt = w.mobs[&hoglin].to_nbt();
        nbt.insert("CannotBeHunted", true);
        let m = Mob::from_nbt(&nbt, &mut w.rng).unwrap();
        assert_eq!(m.to_nbt().int("CannotBeHunted"), Some(1), "saved back");
        w.mobs.insert(hoglin, m);
        for _ in 0..4000 {
            w.tick += 1;
            turn(&mut w, piglin);
        }
        assert_eq!(w.mobs[&piglin].prey, None);
    }

    #[test]
    fn the_outnumbered_side_of_a_hunt_runs() {
        let (mut w, _) = world_with_player();
        let piglin = put(&mut w, MobKind::Piglin, 4.5, 2.5);
        let hoglin = put(&mut w, MobKind::Hoglin, 8.5, 2.5);
        put(&mut w, MobKind::Hoglin, 9.5, 2.5);
        w.mobs.get_mut(&piglin).unwrap().prey = Some(hoglin);
        for _ in 0..21 {
            w.tick += 1;
            turn(&mut w, piglin);
        }
        let m = &w.mobs[&piglin];
        assert_eq!(m.prey, None);
        assert!(m.target.unwrap().0[0] < m.pos[0], "away from the hoglins");
    }

    #[test]
    fn hoglins_and_piglins_run_from_their_repellents() {
        let (mut w, _) = world_with_player();
        for (kind, name, far) in [
            (MobKind::Hoglin, "minecraft:warped_fungus", 7),
            (MobKind::Hoglin, "minecraft:nether_portal", 7),
            (MobKind::Hoglin, "minecraft:respawn_anchor", 7),
            (MobKind::Piglin, "minecraft:soul_fire", 8),
            (MobKind::Piglin, "minecraft:soul_campfire", 8),
            (MobKind::Piglin, "minecraft:soul_torch", 8),
        ] {
            let at = BlockPos::new(6, -60, 2);
            w.set_block(at, block_state(name));
            let id = put(&mut w, kind, 2.5, 2.5);
            for _ in 0..21 {
                w.tick += 1;
                turn(&mut w, id);
            }
            let m = w.mobs.remove(&id).unwrap();
            let target = m
                .target
                .unwrap_or_else(|| panic!("{kind:?} ignores {name}"));
            assert!(target.0[0] < m.pos[0], "{kind:?} runs from {name}");
            assert!(w
                .repellent_near(
                    [6.5 - f64::from(far) - 1.0, -60.0, 2.5],
                    repellents(kind),
                    far
                )
                .is_none());
            w.set_block(at, block::AIR);
        }
        // An unlit soul campfire scares no one.
        let lit = block_state("minecraft:soul_campfire");
        let out = crate::blocks::with(lit, "lit", "false");
        w.set_block(BlockPos::new(6, -60, 2), out);
        assert!(w
            .repellent_near([4.5, -60.0, 2.5], repellents(MobKind::Piglin), 8)
            .is_none());
    }

    fn block_state(name: &str) -> u16 {
        levitas_registry::BlockInfo::by_name(name)
            .unwrap()
            .default_state
    }

    fn repellents(kind: MobKind) -> &'static str {
        if kind == MobKind::Hoglin {
            "minecraft:hoglin_repellents"
        } else {
            "minecraft:piglin_repellents"
        }
    }

    #[test]
    fn piglins_run_from_zombified_piglins_and_zoglins() {
        for (kind, age, runs) in [
            (MobKind::ZombifiedPiglin, 0, true),
            (MobKind::ZombifiedPiglin, -1, false),
            (MobKind::Zoglin, 0, true),
        ] {
            let (mut w, _) = world_with_player();
            let id = put(&mut w, MobKind::Piglin, 4.5, 2.5);
            let foe = put(&mut w, kind, 7.5, 2.5);
            w.mobs.get_mut(&foe).unwrap().age = age;
            turn(&mut w, id);
            let m = &w.mobs[&id];
            let away = m.target.is_some_and(|t| t.0[0] < m.pos[0]);
            assert_eq!(away, runs, "{kind:?} aged {age}");
        }
    }

    #[test]
    fn zombified_piglins_keep_their_armour_and_weapon() {
        let (mut w, _) = world_with_player();
        let mut m = Mob::new(MobKind::Piglin, [4.5, -60.0, 2.5], &mut w.rng);
        m.age = 0;
        m.variant = CROSSBOW;
        state(&mut m).armor[0] = item("minecraft:golden_boots");
        state(&mut m).inventory.push(item("minecraft:clock"));
        for _ in 0..ZOMBIFY_TICKS {
            w.zombify(1, &mut m);
        }
        assert_eq!(m.kind, MobKind::ZombifiedPiglin);
        let worn = &m.jockey.as_ref().unwrap().equipment;
        assert_eq!(name_of(worn[MAIN_HAND]), "minecraft:crossbow");
        assert_eq!(name_of(worn[2]), "minecraft:golden_boots");
        assert_eq!(lying(&w, "minecraft:clock"), 1);

        // Only what it had picked up drops for sure, also after a save.
        let mut m = Mob::new(MobKind::Piglin, [4.5, -60.0, 2.5], &mut w.rng);
        m.age = 0;
        state(&mut m).weapon = item("minecraft:golden_sword");
        state(&mut m).armor[0] = item("minecraft:golden_boots");
        state(&mut m).armor[3] = item("minecraft:golden_helmet");
        state(&mut m).armor_picked[3] = true;
        for _ in 0..ZOMBIFY_TICKS {
            w.zombify(1, &mut m);
        }
        let mut back = Mob::from_nbt(&m.to_nbt(), &mut w.rng).unwrap();
        // Twice through a save: the copy it was loaded from counts for nothing.
        back = Mob::from_nbt(&back.to_nbt(), &mut w.rng).unwrap();
        super::super::jockeys::killed(&mut w, 1, &mut back, false, 0);
        assert_eq!(lying(&w, "minecraft:golden_helmet"), 1);
        assert_eq!(lying(&w, "minecraft:golden_sword"), 1);
        assert_eq!(lying(&w, "minecraft:golden_boots"), 0);

        let mut immune = Mob::new(MobKind::Piglin, [4.5, -60.0, 2.5], &mut w.rng);
        state(&mut immune).immune = true;
        for _ in 0..ZOMBIFY_TICKS * 2 {
            w.zombify(1, &mut immune);
        }
        assert_eq!(immune.kind, MobKind::Piglin);
    }

    #[test]
    fn piglins_and_hoglins_zombify_outside_the_nether() {
        let (mut w, _) = world_with_player();
        for (kind, into) in [
            (MobKind::Piglin, MobKind::ZombifiedPiglin),
            (MobKind::PiglinBrute, MobKind::ZombifiedPiglin),
            (MobKind::Hoglin, MobKind::Zoglin),
        ] {
            let mut mob = Mob::new(kind, [4.5, -60.0, 2.5], &mut w.rng);
            let uuid = mob.uuid;
            for _ in 0..ZOMBIFY_TICKS - 1 {
                w.zombify(1, &mut mob);
            }
            assert_eq!(mob.kind, kind, "still shaking");
            w.zombify(1, &mut mob);
            assert_eq!(mob.kind, into);
            assert_eq!(mob.uuid, uuid);
        }
    }
}
