//! What mobs hold and wear: their spawned weapons and armour, picking up loot, and what
//! of it drops when they die.
//!
//! Behaviour follows the Minecraft Wiki (Geared mobs, Zombie, Skeleton, Drops, Piglin):
//! - Skeletons, strays, bogged and parched always hold a bow; wither skeletons a stone
//!   sword, vexes an iron sword, vindicators an iron axe, pillagers a crossbow,
//!   illusioners a bow, piglin brutes a golden axe. Piglins hold a crossbow (half of
//!   them), a golden sword (9 in 20) or a golden spear (1 in 20); zombified piglins a
//!   golden sword (19 in 20) or a golden spear.
//! - Spawned by the world, adult zombies, husks and zombie villagers, and the skeletons
//!   above, wear armour with a chance of 15% of the clamped regional difficulty: always
//!   a helmet, then each further piece (chestplate, leggings, boots) unless a 25% roll
//!   (10% on Hard) stops it. All pieces share one material: leather, copper or gold,
//!   raised a tier by each of three 10.87% rolls (to chainmail, iron, diamond). Each
//!   piece is enchanted (as at an enchanting table at level 5 to 22, growing with the
//!   clamped regional difficulty) with a chance of 50% of the clamped regional
//!   difficulty, and a held weapon with 25% of it (wither skeletons' swords never).
//!   Zombies, husks and zombie villagers hold an iron shovel (2 in 3), sword or spear
//!   in 1% of spawns (5% on Hard). Adult piglins wear each golden armour piece with a
//!   chance of 10%.
//! - Zombies, husks, drowned, zombie villagers, zombified piglins, skeletons, strays,
//!   bogged, parched and wither skeletons may pick up loot, with a chance of 55% of the
//!   clamped regional difficulty (so never on Easy). While `mob_griefing` is on, such a
//!   mob takes items it walks over (within a block of its body): armour, pumpkins,
//!   heads and elytra are worn, shields go to the off hand, anything else to the main
//!   hand (the skeletons and wither skeletons take only armour and weapons; zombies all
//!   but glow ink sacs). It swaps what it has for something better: for armour, more
//!   armour points, then toughness, then more enchantments, then less damage; for
//!   weapons, its preferred kind first (drowned tridents, skeletons bows), then more
//!   damage, more enchantments, less damage. Nothing replaces an item cursed with
//!   binding. The old item drops (spawned ones only now and then, as on death) and
//!   cannot be picked up for half a second. A mob that picked something up never
//!   despawns. Skeletons and drowned leave spears, wither skeletons bows, riders of
//!   chickens eggs. Grown piglins always take armour (gold before better armour) and
//!   golden weapons, those with crossbows only crossbows.
//! - A skeleton without a bow fights hand to hand. A cured zombie villager drops what it
//!   had picked up.
//! - A held weapon adds its damage (and Sharpness) to a zombie's blow; worn armour
//!   softens hits like a player's, on top of the mob's natural armour (2 points for
//!   zombies), except damage that bypasses armour.
//! - A helmet keeps a zombie or skeleton out of the sun's fire: instead it loses a
//!   point of durability half the times the sun would light the mob, until it breaks.
//! - On death, spawned equipment drops with a chance of 8.5% (1% more a level of
//!   Looting) when a player killed it, badly damaged; picked-up equipment always drops
//!   as it is. Items cursed with vanishing never drop. Each spawned piece is worth 1 to 3
//!   more experience. An item whose own chance is 0 (a vex's sword) never drops, not even
//!   with Looting, and nothing drops without the `mob_drops` game rule.
//! - Saved as vanilla: `equipment` (by slot name), `drop_chances` (the ones that are not
//!   the default 8.5%) and `CanPickUpLoot`.
//!
//! The state lives in `Mob::gear`, made only for the mobs that have any.

use levitas_nbt::{Compound, Tag};

use super::mobs::{Mob, MobKind};
use super::*;
use crate::rules::Difficulty;

/// Equipment slots, as the equipment packet numbers them and `equipment` names them.
pub const MAIN_HAND: usize = 0;
pub const OFF_HAND: usize = 1;
pub const FEET: usize = 2;
pub const LEGS: usize = 3;
pub const CHEST: usize = 4;
pub const HEAD: usize = 5;
pub const SLOT_NAMES: [&str; 6] = ["mainhand", "offhand", "feet", "legs", "chest", "head"];

/// The chance a spawned item drops on death; picked-up items always drop.
pub const SPAWNED_DROP: f32 = 0.085;
pub const ALWAYS_DROPS: f32 = 2.0;

/// Chances (of the clamped regional difficulty) of armour, of enchanted armour and
/// weapons, and of picking up loot.
const ARMOR_CHANCE: f64 = 0.15;
const ARMOR_ENCHANT_CHANCE: f64 = 0.5;
const WEAPON_ENCHANT_CHANCE: f64 = 0.25;
const PICK_UP_CHANCE: f64 = 0.55;
/// The chance that each further armour piece is left off, on Hard and otherwise.
const STOP_HARD: f64 = 0.1;
const STOP: f64 = 0.25;
/// Armour materials from worst to best, and the chance of each step up.
const TIERS: [&str; 6] = [
    "leather",
    "copper",
    "golden",
    "chainmail",
    "iron",
    "diamond",
];
const TIER_UP: f64 = 0.1087;
/// Zombies: chance of a weapon, on Hard and otherwise.
const ZOMBIE_WEAPON_HARD: f64 = 0.05;
const ZOMBIE_WEAPON: f64 = 0.01;
/// Piglins: each golden armour piece.
const PIGLIN_ARMOR: f64 = 0.1;
/// The least experience a spawned piece gives (up to two more).
const GEAR_XP_MIN: i32 = 1;

/// The armour slots, head first, as pieces are put on.
const ARMOR_SLOTS: [usize; 4] = [HEAD, CHEST, LEGS, FEET];

/// The damage types armour does nothing against (the `minecraft:bypasses_armor` damage
/// type tag).
const BYPASSES_ARMOR: &[&str] = &[
    "minecraft:on_fire",
    "minecraft:in_wall",
    "minecraft:cramming",
    "minecraft:drown",
    "minecraft:fly_into_wall",
    "minecraft:generic",
    "minecraft:wither",
    "minecraft:dragon_breath",
    "minecraft:starve",
    "minecraft:fall",
    "minecraft:ender_pearl",
    "minecraft:freeze",
    "minecraft:stalagmite",
    "minecraft:magic",
    "minecraft:indirect_magic",
    "minecraft:out_of_world",
    "minecraft:generic_kill",
    "minecraft:sonic_boom",
    "minecraft:outside_border",
];

/// What a mob holds and wears.
#[derive(Clone, Debug)]
pub struct Equipment {
    pub slots: [Stack; 6],
    /// The chance each slot's item drops on death (above 1 it always does, as it is).
    pub drop_chances: [f32; 6],
    /// Takes items it walks over (`CanPickUpLoot`).
    pub can_pick_up_loot: bool,
}

impl Default for Equipment {
    fn default() -> Self {
        Equipment {
            slots: [Stack::EMPTY; 6],
            drop_chances: [SPAWNED_DROP; 6],
            can_pick_up_loot: false,
        }
    }
}

fn gear(mob: &mut Mob) -> &mut Equipment {
    mob.gear.get_or_insert_with(Box::default)
}

fn item(name: &str) -> Option<Stack> {
    ItemInfo::id_of(name).map(|i| Stack::new(i, 1))
}

/// The mobs whose held and worn items this module shows and saves (other modules keep
/// the items of the mobs that use theirs: allays, foxes, horses, ...).
pub(super) fn geared(kind: MobKind) -> bool {
    super::jockeys::zombie_kin(kind)
        || kind.family() == MobKind::Skeleton
        || matches!(
            kind,
            MobKind::WitherSkeleton
                | MobKind::Piglin
                | MobKind::PiglinBrute
                | MobKind::Vindicator
                | MobKind::Pillager
                | MobKind::Vex
                | MobKind::Illusioner
        )
}

/// The mobs that may spawn able to pick up loot.
fn may_pick_up(kind: MobKind) -> bool {
    super::jockeys::zombie_kin(kind)
        || kind.family() == MobKind::Skeleton
        || kind == MobKind::WitherSkeleton
}

/// The mobs that may spawn wearing armour of any tier.
fn wears_spawn_armor(kind: MobKind) -> bool {
    matches!(
        kind,
        MobKind::Zombie | MobKind::Husk | MobKind::ZombieVillager
    ) || kind.family() == MobKind::Skeleton
}

/// What a mob holds in its main hand from the start.
fn default_weapon(mob: &Mob) -> Option<&'static str> {
    match mob.kind {
        MobKind::WitherSkeleton => Some("minecraft:stone_sword"),
        MobKind::Vex => Some("minecraft:iron_sword"),
        MobKind::Illusioner => Some("minecraft:bow"),
        MobKind::ZombifiedPiglin => Some("minecraft:golden_sword"),
        MobKind::Pillager => Some("minecraft:crossbow"),
        MobKind::Vindicator => Some("minecraft:iron_axe"),
        k if k.family() == MobKind::Skeleton => Some("minecraft:bow"),
        _ => super::piglins::default_weapon(mob),
    }
}

/// A new mob's own weapon, in its main hand (a vex's sword never drops).
pub(super) fn give_defaults(mob: &mut Mob) {
    let Some(weapon) = default_weapon(mob).and_then(item) else {
        return;
    };
    let vex = mob.kind == MobKind::Vex;
    let g = gear(mob);
    g.slots[MAIN_HAND] = weapon;
    if vex {
        g.drop_chances[MAIN_HAND] = 0.0;
    }
}

/// What the mob has in `slot`.
pub(super) fn get(mob: &Mob, slot: usize) -> Stack {
    mob.gear.as_ref().map_or(Stack::EMPTY, |g| g.slots[slot])
}

/// The item in a mob's main hand and its own components.
pub(super) fn weapon(mob: &Mob) -> (i32, Option<crate::item_extras::Extra>) {
    mob.gear.as_ref().map_or((0, None), |g| {
        let held = &g.slots[MAIN_HAND];
        (held.item, held.extra)
    })
}

/// Puts `stack` in `slot`, as spawned equipment.
pub(super) fn set(mob: &mut Mob, slot: usize, stack: Stack) {
    gear(mob).slots[slot] = stack;
}

/// Puts `stack` in `slot`, to drop whenever the mob dies (a drowned's nautilus shell).
pub(super) fn set_always_dropping(mob: &mut Mob, slot: usize, stack: Stack) {
    let g = gear(mob);
    g.slots[slot] = stack;
    g.drop_chances[slot] = ALWAYS_DROPS;
}

/// Whether the mob holds the item called `name` in `slot`.
pub(super) fn holds(mob: &Mob, slot: usize, name: &str) -> bool {
    let stack = get(mob, slot);
    !stack.is_empty() && stack.info().is_some_and(|i| i.name == name)
}

/// Whether something sits on its head.
#[cfg(test)]
pub(super) fn wears_helmet(mob: &Mob) -> bool {
    !get(mob, HEAD).is_empty()
}

/// Whether the mob takes items it walks over.
pub(super) fn picks_up_loot(mob: &Mob) -> bool {
    mob.gear.as_ref().is_some_and(|g| g.can_pick_up_loot)
}

/// The clamped regional difficulty (0 to 1) of a chunk, now.
pub(super) fn clamped_regional(w: &World, chunk: (i32, i32)) -> f64 {
    let inhabited = w.kept.get(&chunk).map_or(0, |k| k.inhabited_time());
    super::ai::clamped(super::ai::regional_difficulty(
        crate::rules::difficulty(),
        w.day_time,
        inhabited,
        w.day_time.div_euclid(24_000),
    ))
}

/// An enchanting level for spawned equipment: 5 to 22, growing with the clamped
/// regional difficulty.
fn enchant_level(w: &mut World, clamped: f64) -> u32 {
    5 + (clamped * f64::from(w.rng.below(18))).floor() as u32
}

fn enchant(w: &mut World, stack: &mut Stack, clamped: f64) {
    let level = enchant_level(w, clamped);
    for (e, l) in crate::enchanting::select(&mut w.rng, stack.item, level) {
        stack.enchants.set(e, l);
    }
}

/// The armour piece of material `tier` for `slot`.
fn armor_piece(tier: usize, slot: usize) -> Option<Stack> {
    let piece = match slot {
        HEAD => "helmet",
        CHEST => "chestplate",
        LEGS => "leggings",
        _ => "boots",
    };
    item(&format!("minecraft:{}_{piece}", TIERS[tier]))
}

/// A mob the world spawned (natural spawning, spawners, reinforcements, `/summon`):
/// its armour, weapons and whether it picks up loot are rolled.
pub(super) fn finalize_spawn(w: &mut World, mob: &mut Mob) {
    let difficulty = crate::rules::difficulty();
    let clamped = clamped_regional(w, mob.chunk());
    let kind = mob.kind;
    let adult = mob.age >= 0;
    let hard = difficulty == Difficulty::Hard;
    if may_pick_up(kind) && w.rng.f64() < PICK_UP_CHANCE * clamped {
        gear(mob).can_pick_up_loot = true;
    }
    if adult && wears_spawn_armor(kind) && w.rng.f64() < ARMOR_CHANCE * clamped {
        let mut tier = w.rng.below(3) as usize;
        for _ in 0..3 {
            if w.rng.f64() < TIER_UP {
                tier += 1;
            }
        }
        let stop = if hard { STOP_HARD } else { STOP };
        for (n, slot) in ARMOR_SLOTS.into_iter().enumerate() {
            if n > 0 && w.rng.f64() < stop {
                break;
            }
            if get(mob, slot).is_empty() {
                if let Some(piece) = armor_piece(tier, slot) {
                    set(mob, slot, piece);
                }
            }
        }
    }
    if adult
        && matches!(
            kind,
            MobKind::Zombie | MobKind::Husk | MobKind::ZombieVillager
        )
    {
        let chance = if hard {
            ZOMBIE_WEAPON_HARD
        } else {
            ZOMBIE_WEAPON
        };
        if w.rng.f64() < chance {
            let name = match w.rng.below(6) {
                0 => "minecraft:iron_sword",
                1 => "minecraft:iron_spear",
                _ => "minecraft:iron_shovel",
            };
            if let Some(weapon) = item(name) {
                set(mob, MAIN_HAND, weapon);
            }
        }
    }
    if kind == MobKind::Piglin && adult {
        // Half of them carry crossbows; one in ten of the others a spear.
        if mob.variant != super::piglins::CROSSBOW && w.rng.below(10) == 0 {
            if let Some(spear) = item("minecraft:golden_spear") {
                set(mob, MAIN_HAND, spear);
            }
        }
        for slot in ARMOR_SLOTS {
            if w.rng.f64() < PIGLIN_ARMOR {
                if let Some(piece) = armor_piece(2, slot) {
                    set(mob, slot, piece);
                }
            }
        }
    }
    if kind == MobKind::ZombifiedPiglin && w.rng.below(20) == 0 {
        if let Some(spear) = item("minecraft:golden_spear") {
            set(mob, MAIN_HAND, spear);
        }
    }
    let Some(g) = mob.gear.as_mut() else {
        return;
    };
    let mut slots = g.slots;
    if kind != MobKind::WitherSkeleton
        && !slots[MAIN_HAND].is_empty()
        && slots[MAIN_HAND].enchants.is_empty()
        && w.rng.f64() < WEAPON_ENCHANT_CHANCE * clamped
    {
        enchant(w, &mut slots[MAIN_HAND], clamped);
    }
    for slot in ARMOR_SLOTS {
        if !slots[slot].is_empty()
            && slots[slot].enchants.is_empty()
            && w.rng.f64() < ARMOR_ENCHANT_CHANCE * clamped
        {
            enchant(w, &mut slots[slot], clamped);
        }
    }
    if let Some(g) = mob.gear.as_mut() {
        g.slots = slots;
    }
}

/// Extra blow damage from the weapon a zombie (or a skeleton without its bow) holds: the
/// weapon's own damage, and Sharpness. Other mobs' damage already counts their weapons.
pub(super) fn attack_bonus(mob: &Mob) -> f32 {
    if !matches!(
        mob.kind,
        MobKind::Zombie | MobKind::Husk | MobKind::ZombieVillager | MobKind::Drowned
    ) && mob.kind.family() != MobKind::Skeleton
    {
        return 0.0;
    }
    let held = get(mob, MAIN_HAND);
    if held.is_empty() {
        return 0.0;
    }
    let weapon = held
        .info()
        .map_or(0.0, |i| (i.attack_damage - 1.0).max(0.0));
    let sharpness = held.enchants.level_of("minecraft:sharpness");
    let sharp = if sharpness > 0 {
        0.5 * sharpness as f32 + 0.5
    } else {
        0.0
    };
    weapon + sharp
}

/// The mob's armour points and toughness: its natural armour and what it wears.
pub(super) fn armor(mob: &Mob) -> (f32, f32) {
    use levitas_registry::attribute::{ARMOR, ARMOR_TOUGHNESS};
    let (armor, toughness) = natural_armor(mob);
    let own = mob.kind.stats().map_or(0.0, |s| f64::from(s.armor));
    (
        mob.attributes.apply(ARMOR, own, armor.into()) as f32,
        mob.attributes.apply(ARMOR_TOUGHNESS, 0.0, toughness.into()) as f32,
    )
}

fn natural_armor(mob: &Mob) -> (f32, f32) {
    let natural = if mob.kind == MobKind::MagmaCube {
        // Three points a size, as its page has it: 3, 6 and 12 (slimes have none).
        3.0 * f32::from(mob.slime_size)
    } else {
        mob.kind.stats().map_or(0.0, |s| s.armor)
    };
    let Some(g) = &mob.gear else {
        return (natural, 0.0);
    };
    ARMOR_SLOTS
        .iter()
        .filter_map(|&s| g.slots[s].info().filter(|_| !g.slots[s].is_empty()))
        .fold((natural, 0.0), |(a, t), i| (a + i.armor, t + i.toughness))
}

/// What is left of `damage` of `damage_type` after the mob's armour.
pub(super) fn after_armor(mob: &Mob, damage: f32, damage_type: &str) -> f32 {
    if BYPASSES_ARMOR.contains(&damage_type) {
        return damage;
    }
    let (points, toughness) = armor(mob);
    if points <= 0.0 {
        return damage;
    }
    super::survival::after_armor(damage, points, toughness)
}

/// The sun would set the mob alight: a helmet takes it instead, now and then losing a
/// point of durability until it breaks. Returns whether a helmet shielded it.
pub(super) fn helmet_shields(w: &mut World, id: i32, mob: &mut Mob) -> bool {
    let mut helmet = get(mob, HEAD);
    if helmet.is_empty() {
        return false;
    }
    let max = helmet.info().map_or(0, |i| i.max_damage);
    if max > 0 && w.rng.below(2) == 0 {
        helmet.damage += 1;
        if helmet.damage >= max {
            helmet = Stack::EMPTY;
            w.play_sound_at("minecraft:entity.item.break", mob.pos, 0.8, 1.0, None);
        }
        set(mob, HEAD, helmet);
        w.send_to_viewers(mob, slot_packet(id, HEAD, helmet));
    }
    true
}

/// The packet showing one slot.
fn slot_packet(id: i32, slot: usize, stack: Stack) -> Writer {
    let packet = Writer::packet(clientbound::SET_EQUIPMENT)
        .varint(id)
        .u8(slot as u8);
    crate::inventory::write_stack(packet, stack)
}

/// The packet showing a new viewer what the mob holds and wears (a raid captain's
/// banner on its head included).
pub(super) fn spawn_extras(id: i32, mob: &Mob) -> Vec<Writer> {
    let mut shown: Vec<(usize, Stack)> = mob.gear.as_ref().map_or_else(Vec::new, |g| {
        g.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.is_empty())
            .map(|(slot, &s)| (slot, s))
            .collect()
    });
    if wears_banner(mob) {
        shown.push((HEAD, ominous_banner()));
    }
    if shown.is_empty() {
        return Vec::new();
    }
    let mut packet = Writer::packet(clientbound::SET_EQUIPMENT).varint(id);
    let last = shown.len() - 1;
    for (n, (slot, stack)) in shown.into_iter().enumerate() {
        let more = if n < last { 0x80 } else { 0 };
        packet = crate::inventory::write_stack(packet.u8(slot as u8 | more), stack);
    }
    vec![packet]
}

/// The banner captains of patrols and raids wear.
pub(super) fn ominous_banner() -> Stack {
    static BANNER: std::sync::OnceLock<Stack> = std::sync::OnceLock::new();
    *BANNER.get_or_init(|| {
        let patterns: Vec<Tag> = [
            ("rhombus", "cyan"),
            ("stripe_bottom", "light_gray"),
            ("stripe_center", "gray"),
            ("border", "light_gray"),
            ("stripe_middle", "black"),
            ("half_horizontal", "light_gray"),
            ("circle", "light_gray"),
            ("border", "black"),
        ]
        .iter()
        .map(|(pattern, color)| {
            Tag::Compound(
                Compound::new()
                    .with("pattern", format!("minecraft:{pattern}"))
                    .with("color", *color),
            )
        })
        .collect();
        let hidden = vec![Tag::String("minecraft:banner_patterns".to_owned())];
        let components = Compound::new()
            .with("minecraft:banner_patterns", patterns)
            .with(
                "minecraft:item_name",
                Compound::new().with("translate", "block.minecraft.ominous_banner"),
            )
            .with("minecraft:rarity", "uncommon")
            .with(
                "minecraft:tooltip_display",
                Compound::new().with("hidden_components", hidden),
            );
        Stack::from_nbt(
            &Compound::new()
                .with("id", "minecraft:white_banner")
                .with("count", 1)
                .with("components", components),
        )
    })
}

/// Whether the mob is a captain that wears the banner without it being in its gear.
pub(super) fn wears_banner(mob: &Mob) -> bool {
    mob.is_patrol_leader && get(mob, HEAD).is_empty()
}

/// Saved tags: `equipment`, `drop_chances` and `CanPickUpLoot`.
pub(super) fn write_nbt(mob: &Mob, nbt: &mut Compound) {
    if !geared(mob.kind) {
        return;
    }
    let g = mob.gear.as_deref().cloned().unwrap_or_default();
    let mut equipment = Compound::new();
    let mut chances = Compound::new();
    for (slot, stack) in g.slots.iter().enumerate() {
        if stack.is_empty() {
            continue;
        }
        equipment.insert(SLOT_NAMES[slot], stack.to_nbt());
        if (g.drop_chances[slot] - SPAWNED_DROP).abs() > f32::EPSILON {
            chances.insert(SLOT_NAMES[slot], g.drop_chances[slot]);
        }
    }
    // Always written, so that a kept copy of the loaded mob does not bring back what
    // it no longer has.
    nbt.insert("equipment", equipment);
    nbt.insert("drop_chances", chances);
    nbt.insert("CanPickUpLoot", g.can_pick_up_loot);
}

pub(super) fn read_nbt(mob: &mut Mob, nbt: &Compound) {
    if !geared(mob.kind) {
        return;
    }
    let mut g = mob.gear.as_deref().cloned().unwrap_or_default();
    if let Some(e) = nbt.compound("equipment") {
        for (slot, name) in SLOT_NAMES.iter().enumerate() {
            g.slots[slot] = e.compound(name).map_or(Stack::EMPTY, Stack::from_nbt);
        }
    }
    if let Some(c) = nbt.compound("drop_chances") {
        for (slot, name) in SLOT_NAMES.iter().enumerate() {
            if let Some(chance) = c.get(name).and_then(Tag::as_f64) {
                g.drop_chances[slot] = chance as f32;
            }
        }
    }
    g.can_pick_up_loot = nbt.int("CanPickUpLoot").unwrap_or(0) != 0;
    // A piglin's weapon says how it fights.
    if mob.kind == MobKind::Piglin {
        let crossbow = g.slots[MAIN_HAND]
            .info()
            .is_some_and(|i| i.name == "minecraft:crossbow" && !g.slots[MAIN_HAND].is_empty());
        mob.variant = if crossbow {
            super::piglins::CROSSBOW
        } else {
            0
        };
    }
    let empty = g.slots.iter().all(Stack::is_empty) && !g.can_pick_up_loot;
    mob.gear = (!empty).then(|| Box::new(g));
}

/// Damage for an item a mob dropped from its spawned equipment, as the wiki gives it:
/// `max - randomInt(1 + randomInt(max(max - 3, 1)))`, kept short of breaking.
fn worn_damage(rng: &mut Rng, max: i32) -> i32 {
    let inner = rng.below((max - 3).max(1) as u32);
    let taken = max - rng.below(1 + inner) as i32;
    taken.clamp(0, max - 1)
}

/// The mob died: what it held and wore may drop, and spawned pieces give experience.
pub(super) fn killed(w: &mut World, mob: &mut Mob, by_player: bool, looting: u32) {
    let Some(g) = mob.gear.take() else {
        return;
    };
    if !crate::rules::bool("mob_drops") {
        return;
    }
    let bonus = 0.01 * looting as f32;
    let mut xp = 0;
    for (slot, mut stack) in g.slots.into_iter().enumerate() {
        if stack.is_empty() {
            continue;
        }
        let chance = g.drop_chances[slot];
        if chance <= 1.0 {
            xp += GEAR_XP_MIN + w.rng.below(3) as i32;
        }
        // Looting does nothing for what never drops.
        if chance <= 0.0 || stack.enchants.level_of("minecraft:vanishing_curse") > 0 {
            continue;
        }
        let drops = if chance > 1.0 {
            true
        } else {
            by_player && (w.rng.f64() as f32) < chance + bonus
        };
        if !drops {
            continue;
        }
        if chance <= 1.0 {
            let max = stack.info().map_or(0, |i| i.max_damage);
            if max > 0 {
                stack.damage = worn_damage(&mut w.rng, max);
            }
        }
        w.scatter_item(mob.pos, stack);
    }
    if by_player && xp > 0 {
        w.spawn_xp(mob.pos, xp);
    }
}

/// A zombie villager was cured: what it picked up falls off, the rest is gone.
pub(super) fn cured(w: &mut World, mob: &mut Mob) {
    let Some(g) = mob.gear.take() else {
        return;
    };
    for (slot, stack) in g.slots.into_iter().enumerate() {
        if !stack.is_empty() && g.drop_chances[slot] > 1.0 {
            w.scatter_item(mob.pos, stack);
        }
    }
}

/// Puts what a dispenser dispenses on a mob that takes up items, if the slot is free.
/// It keeps it for good, and drops it when it dies.
pub(super) fn dress(w: &mut World, id: i32, mob: &mut Mob, slot: usize, stack: Stack) -> bool {
    // These pick things up without the flag that others roll when they spawn.
    let always = matches!(
        mob.kind,
        MobKind::Villager | MobKind::Piglin | MobKind::Pillager
    );
    if !(always || picks_up_loot(mob)) || !get(mob, slot).is_empty() {
        return false;
    }
    set_always_dropping(mob, slot, stack);
    mob.persistent = true;
    w.send_to_viewers(mob, slot_packet(id, slot, stack));
    true
}

/// The slot a picked-up item goes to.
fn slot_for(stack: Stack) -> usize {
    let Some(info) = stack.info() else {
        return MAIN_HAND;
    };
    if info.name == "minecraft:shield" {
        return OFF_HAND;
    }
    match info.equip_slot {
        Some("head") => HEAD,
        Some("chest") => CHEST,
        Some("legs") => LEGS,
        Some("feet") => FEET,
        Some("offhand") => OFF_HAND,
        _ => MAIN_HAND,
    }
}

/// Whether the item is a weapon or armour (what the skeletons care for).
fn is_gear(stack: Stack) -> bool {
    stack.info().is_some_and(|i| {
        i.armor > 0.0
            || i.attack_damage > 1.0
            || levitas_registry::item_has_tag(i.name, "minecraft:spears")
            || matches!(
                i.name,
                "minecraft:bow" | "minecraft:crossbow" | "minecraft:trident" | "minecraft:shield"
            )
            || i.equip_slot
                .is_some_and(|s| matches!(s, "head" | "chest" | "legs" | "feet"))
    })
}

/// The weapon a mob would rather hold (the `*_preferred_weapons` item tags).
fn preferred(kind: MobKind, stack: Stack) -> bool {
    let tag = match kind {
        MobKind::Drowned => "minecraft:drowned_preferred_weapons",
        MobKind::Pillager => "minecraft:pillager_preferred_weapons",
        MobKind::Piglin => "minecraft:piglin_preferred_weapons",
        k if k.family() == MobKind::Skeleton => "minecraft:skeleton_preferred_weapons",
        _ => return false,
    };
    stack
        .info()
        .is_some_and(|i| levitas_registry::item_has_tag(i.name, tag))
}

/// Whether `new` is better than `old` in `slot`, by the wiki's order.
fn better(kind: MobKind, slot: usize, new: Stack, old: Stack) -> bool {
    if old.is_empty() {
        return true;
    }
    if old.enchants.level_of("minecraft:binding_curse") > 0 {
        return false;
    }
    let (Some(n), Some(o)) = (new.info(), old.info()) else {
        return false;
    };
    let enchants = |s: Stack| s.enchants.iter().count();
    let tie_break = || {
        enchants(new)
            .cmp(&enchants(old))
            .then(old.damage.cmp(&new.damage))
            .then(new.name.is_some().cmp(&old.name.is_some()))
            .is_gt()
    };
    if slot == MAIN_HAND || slot == OFF_HAND {
        let (pn, po) = (preferred(kind, new), preferred(kind, old));
        if pn != po {
            return pn;
        }
        return match n.attack_damage.total_cmp(&o.attack_damage) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Less => false,
            std::cmp::Ordering::Equal => tie_break(),
        };
    }
    if n.armor > 0.0 && o.armor <= 0.0 {
        return true;
    }
    match n
        .armor
        .total_cmp(&o.armor)
        .then(n.toughness.total_cmp(&o.toughness))
    {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => tie_break(),
    }
}

fn golden(stack: Stack) -> bool {
    stack
        .info()
        .is_some_and(|i| !stack.is_empty() && i.name.starts_with("minecraft:golden_"))
}

/// What a piglin puts on at once: better armour, but none over gold, and a better
/// crossbow for its crossbow. Gold it inspects first (`piglin_puts_on`).
fn piglin_wants(mob: &Mob, stack: Stack, name: &str) -> Option<usize> {
    if levitas_registry::item_has_tag(name, "minecraft:piglin_loved") {
        return None;
    }
    let slot = slot_for(stack);
    let old = get(mob, slot);
    let fits = if slot == MAIN_HAND {
        name == "minecraft:crossbow" && mob.variant == super::piglins::CROSSBOW
    } else {
        slot != OFF_HAND && is_gear(stack) && !golden(old)
    };
    (fits && better(mob.kind, slot, stack, old)).then_some(slot)
}

/// Where a piglin puts the gold it has just inspected: armour over anything not gold or
/// worse, a sword or spear in place of a crossbow or a weapon that is not gold.
pub(super) fn piglin_puts_on(mob: &Mob, stack: Stack) -> Option<usize> {
    let name = stack.info()?.name;
    let slot = slot_for(stack);
    let old = get(mob, slot);
    if !golden(stack) || old.enchants.level_of("minecraft:binding_curse") > 0 {
        return None;
    }
    let fits = match slot {
        MAIN_HAND => matches!(name, "minecraft:golden_sword" | "minecraft:golden_spear"),
        OFF_HAND => false,
        _ => is_gear(stack),
    };
    (fits && (!golden(old) || (slot != MAIN_HAND && better(mob.kind, slot, stack, old))))
        .then_some(slot)
}

/// Where the dropped `stack` would go on the mob, if it wants it.
fn wants(mob: &Mob, stack: Stack) -> Option<usize> {
    let name = stack.info()?.name;
    if name == "minecraft:glow_ink_sac" {
        return None;
    }
    let tagged = |tag: &str| levitas_registry::item_has_tag(name, tag);
    // Riders of chickens leave eggs alone; skeletons and drowned never take spears.
    if mob.jockey.as_ref().is_some_and(|j| j.mount.is_some()) && tagged("minecraft:eggs") {
        return None;
    }
    if (mob.kind.family() == MobKind::Skeleton || mob.kind == MobKind::Drowned)
        && tagged("minecraft:spears")
    {
        return None;
    }
    if mob.kind == MobKind::WitherSkeleton && name == "minecraft:bow" {
        return None;
    }
    if mob.kind == MobKind::Piglin {
        return piglin_wants(mob, stack, name);
    }
    let zombie = super::jockeys::zombie_kin(mob.kind);
    if !zombie && !is_gear(stack) {
        return None;
    }
    let slot = slot_for(stack);
    // A skeleton keeps a bow for shooting; only another bow takes its place.
    better(mob.kind, slot, stack, get(mob, slot)).then_some(slot)
}

/// Once a tick: a mob that picks up loot takes a wanted item lying within a block of
/// its body.
pub(super) fn tick(w: &mut World, id: i32, mob: &mut Mob) {
    // Every grown piglin takes what it likes, unless it is busy with gold or angry.
    let piglin = mob.kind == MobKind::Piglin
        && mob.age >= 0
        && mob.admiring.is_none()
        && mob.hunting.is_none();
    if w.items.is_empty()
        || !(picks_up_loot(mob) || piglin)
        || (mob.kind == MobKind::Piglin && !piglin)
        || !mob.alive()
        || !crate::rules::bool("mob_griefing")
    {
        return;
    }
    let (width, height) = mob.size();
    let reach = width / 2.0 + 1.0;
    let found = w.items.iter().find_map(|(&iid, item)| {
        let at = item.pos();
        let near = (at[0] - mob.pos[0]).abs() <= reach
            && (at[2] - mob.pos[2]).abs() <= reach
            && (mob.pos[1] - 0.25..=mob.pos[1] + height).contains(&at[1]);
        if !near || !item.can_be_picked_up() {
            return None;
        }
        let stack = item.stack_ref();
        wants(mob, stack).map(|slot| (iid, stack, slot))
    });
    let Some((iid, stack, slot)) = found else {
        return;
    };
    let old = get(mob, slot);
    let chance = mob
        .gear
        .as_ref()
        .map_or(SPAWNED_DROP, |g| g.drop_chances[slot]);
    if !old.is_empty() && ((w.rng.f64() - 0.1).max(0.0) as f32) < chance {
        let at = [mob.pos[0], mob.pos[1] + 0.5, mob.pos[2]];
        w.spawn_dropped(old, at, [0.0, 0.1, 0.0]);
    }
    let g = gear(mob);
    g.slots[slot] = stack;
    g.drop_chances[slot] = ALWAYS_DROPS;
    mob.persistent = true;
    w.broadcast(
        Writer::packet(clientbound::TAKE_ITEM_ENTITY)
            .varint(iid)
            .varint(id)
            .varint(stack.count),
        None,
    );
    w.items.remove(&iid);
    w.broadcast(super::items::remove_entity(iid), None);
    w.send_to_viewers(mob, slot_packet(id, slot, stack));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    fn flat_world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-equipment-{}-{}",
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
        for cx in -2..=2 {
            for cz in -2..=2 {
                w.chunk(cx, cz);
            }
        }
        w
    }

    fn add_player(w: &mut World, at: [f64; 3]) -> i32 {
        let (out, frames) = tokio::sync::mpsc::channel(100_000);
        std::mem::forget(frames);
        let id = next_entity_id();
        let profile = Profile {
            name: "Alice".to_owned(),
            uuid: 11,
            properties: Vec::new(),
        };
        w.players.insert(id, Player::new(profile, out, at));
        id
    }

    fn name(stack: Stack) -> &'static str {
        ItemInfo::get(stack.item).map_or("", |i| i.name)
    }

    /// Late in a long world on Hard, where the clamped regional difficulty is 0.875
    /// in a chunk nobody lived in.
    fn hardest(w: &mut World) {
        crate::rules::set_difficulty(Difficulty::Hard);
        w.day_time = 64 * 24_000;
    }

    #[test]
    fn mobs_hold_their_own_weapons_from_the_start() {
        let mut w = flat_world();
        for (kind, weapon) in [
            (MobKind::Skeleton, "minecraft:bow"),
            (MobKind::Stray, "minecraft:bow"),
            (MobKind::Bogged, "minecraft:bow"),
            (MobKind::WitherSkeleton, "minecraft:stone_sword"),
            (MobKind::Vindicator, "minecraft:iron_axe"),
            (MobKind::Pillager, "minecraft:crossbow"),
            (MobKind::ZombifiedPiglin, "minecraft:golden_sword"),
            (MobKind::PiglinBrute, "minecraft:golden_axe"),
            (MobKind::Vex, "minecraft:iron_sword"),
        ] {
            let mob = Mob::new(kind, [0.5, -60.0, 0.5], &mut w.rng);
            assert_eq!(name(get(&mob, MAIN_HAND)), weapon, "{kind:?}");
        }
        let zombie = Mob::new(MobKind::Zombie, [0.5, -60.0, 0.5], &mut w.rng);
        assert!(zombie.gear.is_none(), "a zombie starts empty-handed");
        // The vex's sword never drops.
        let vex = Mob::new(MobKind::Vex, [0.5, -60.0, 0.5], &mut w.rng);
        assert_eq!(vex.gear.as_ref().unwrap().drop_chances[MAIN_HAND], 0.0);
    }

    #[test]
    fn armour_and_loot_follow_the_wiki_chances() {
        let mut w = flat_world();
        crate::rules::set_difficulty(Difficulty::Easy);
        w.day_time = 64 * 24_000;
        for _ in 0..2_000 {
            let mut z = Mob::new(MobKind::Zombie, [0.5, -60.0, 0.5], &mut w.rng);
            finalize_spawn(&mut w, &mut z);
            assert!(!wears_helmet(&z) && !picks_up_loot(&z), "nothing on Easy");
        }
        hardest(&mut w);
        let tries = 40_000;
        let (mut armoured, mut full, mut looters, mut weapons, mut leather, mut diamond) =
            (0, 0, 0, 0, 0, 0);
        for _ in 0..tries {
            let mut z = Mob::new(MobKind::Zombie, [0.5, -60.0, 0.5], &mut w.rng);
            finalize_spawn(&mut w, &mut z);
            if wears_helmet(&z) {
                armoured += 1;
                let helmet = name(get(&z, HEAD));
                leather += i32::from(helmet.starts_with("minecraft:leather"));
                diamond += i32::from(helmet.starts_with("minecraft:diamond"));
                full += i32::from(ARMOR_SLOTS.iter().all(|&s| !get(&z, s).is_empty()));
                // All pieces of one material.
                let material = helmet.trim_end_matches("_helmet");
                for s in ARMOR_SLOTS {
                    let piece = get(&z, s);
                    assert!(piece.is_empty() || name(piece).starts_with(material));
                }
            }
            looters += i32::from(picks_up_loot(&z));
            weapons += i32::from(!get(&z, MAIN_HAND).is_empty());
        }
        let share = |n: i32, of: i32| f64::from(n) / f64::from(of);
        assert!(
            (0.115..0.148).contains(&share(armoured, tries)),
            "armour {armoured}"
        );
        assert!(
            (0.66..0.79).contains(&share(full, armoured)),
            "full sets {full}"
        );
        assert!(
            (0.455..0.507).contains(&share(looters, tries)),
            "loot {looters}"
        );
        assert!(
            (0.04..0.06).contains(&share(weapons, tries)),
            "weapons {weapons}"
        );
        assert!(
            (0.19..0.28).contains(&share(leather, armoured)),
            "leather {leather}"
        );
        assert!(diamond < armoured / 100, "diamond is rare: {diamond}");
        crate::rules::set_difficulty(Difficulty::Normal);
    }

    #[test]
    fn equipment_is_saved_as_vanilla() {
        let mut w = flat_world();
        let mut z = Mob::new(MobKind::Zombie, [0.5, -60.0, 0.5], &mut w.rng);
        set(&mut z, HEAD, item("minecraft:iron_helmet").unwrap());
        set_always_dropping(&mut z, MAIN_HAND, item("minecraft:diamond").unwrap());
        gear(&mut z).can_pick_up_loot = true;
        let nbt = z.to_nbt();
        let e = nbt.compound("equipment").unwrap();
        assert_eq!(
            e.compound("head").and_then(|h| h.str("id")),
            Some("minecraft:iron_helmet")
        );
        let chances = nbt.compound("drop_chances").unwrap();
        assert_eq!(chances.get("mainhand").and_then(Tag::as_f64), Some(2.0));
        assert!(chances.get("head").is_none(), "the default is left out");
        assert_eq!(nbt.int("CanPickUpLoot"), Some(1));
        let back = Mob::read(&nbt, &mut w.rng).unwrap();
        assert_eq!(name(get(&back, HEAD)), "minecraft:iron_helmet");
        assert_eq!(
            back.gear.as_ref().unwrap().drop_chances[MAIN_HAND],
            ALWAYS_DROPS
        );
        assert!(picks_up_loot(&back));
        // A skeleton that lost its bow comes back without it; one saved before Levitas
        // saved equipment still has it.
        let mut s = Mob::new(MobKind::Skeleton, [0.5, -60.0, 0.5], &mut w.rng);
        set(&mut s, MAIN_HAND, Stack::EMPTY);
        let mut nbt = s.to_nbt();
        assert!(get(&Mob::read(&nbt, &mut w.rng).unwrap(), MAIN_HAND).is_empty());
        nbt.remove("equipment");
        let back = Mob::read(&nbt, &mut w.rng).unwrap();
        assert_eq!(name(get(&back, MAIN_HAND)), "minecraft:bow");
    }

    #[test]
    fn mobs_pick_up_better_gear_and_drop_it_all() {
        let mut w = flat_world();
        add_player(&mut w, [30.5, -60.0, 30.5]);
        let mut z = Mob::new(MobKind::Zombie, [0.5, -60.0, 0.5], &mut w.rng);
        gear(&mut z).can_pick_up_loot = true;
        let id = next_entity_id();
        w.spawn_item_moving(
            item("minecraft:golden_helmet").unwrap(),
            [1.0, -60.0, 0.5],
            [0.0; 3],
        );
        tick(&mut w, id, &mut z);
        assert_eq!(name(get(&z, HEAD)), "minecraft:golden_helmet");
        assert!(z.persistent, "keeps what it took");
        assert!(w.items.is_empty());
        // A worse helmet is left; a better one taken, and the gold thrown out.
        w.spawn_item_moving(
            item("minecraft:leather_helmet").unwrap(),
            [1.0, -60.0, 0.5],
            [0.0; 3],
        );
        tick(&mut w, id, &mut z);
        assert_eq!(name(get(&z, HEAD)), "minecraft:golden_helmet");
        let leather = *w.items.keys().next().unwrap();
        w.items.remove(&leather);
        w.spawn_item_moving(
            item("minecraft:diamond_helmet").unwrap(),
            [1.0, -60.0, 0.5],
            [0.0; 3],
        );
        tick(&mut w, id, &mut z);
        assert_eq!(name(get(&z, HEAD)), "minecraft:diamond_helmet");
        assert!(
            w.items
                .values()
                .any(|i| name(i.stack()) == "minecraft:golden_helmet"),
            "the old helmet dropped"
        );
        w.items.clear();
        // A sword beats a shovel; anything goes into an empty hand.
        w.spawn_item_moving(item("minecraft:dirt").unwrap(), [1.0, -60.0, 0.5], [0.0; 3]);
        tick(&mut w, id, &mut z);
        assert_eq!(name(get(&z, MAIN_HAND)), "minecraft:dirt");
        w.spawn_item_moving(
            item("minecraft:iron_sword").unwrap(),
            [1.0, -60.0, 0.5],
            [0.0; 3],
        );
        tick(&mut w, id, &mut z);
        assert_eq!(name(get(&z, MAIN_HAND)), "minecraft:iron_sword");
        assert!(z.attack_damage() > 3.0, "the sword adds to its blow");
        w.items.clear();
        // Picked-up things always drop, undamaged, whoever killed it.
        killed(&mut w, &mut z, false, 0);
        let dropped: Vec<&str> = w.items.values().map(|i| name(i.stack())).collect();
        assert!(dropped.contains(&"minecraft:iron_sword"), "{dropped:?}");
        assert!(dropped.contains(&"minecraft:diamond_helmet"), "{dropped:?}");
        assert!(w.items.values().all(|i| i.stack().damage == 0));
    }

    #[test]
    fn skeletons_keep_their_bows_and_take_only_gear() {
        let mut w = flat_world();
        let mut s = Mob::new(MobKind::Skeleton, [0.5, -60.0, 0.5], &mut w.rng);
        gear(&mut s).can_pick_up_loot = true;
        let id = next_entity_id();
        for thing in ["minecraft:diamond_sword", "minecraft:dirt"] {
            w.spawn_item_moving(item(thing).unwrap(), [1.0, -60.0, 0.5], [0.0; 3]);
        }
        tick(&mut w, id, &mut s);
        tick(&mut w, id, &mut s);
        assert_eq!(name(get(&s, MAIN_HAND)), "minecraft:bow");
        assert_eq!(w.items.len(), 2, "left lying");
        // Not without mob griefing.
        let mut z = Mob::new(MobKind::Zombie, [0.5, -60.0, 0.5], &mut w.rng);
        gear(&mut z).can_pick_up_loot = true;
        crate::rules::set("mob_griefing", "false").unwrap();
        tick(&mut w, id, &mut z);
        crate::rules::set("mob_griefing", "true").unwrap();
        assert!(get(&z, MAIN_HAND).is_empty());
    }

    #[test]
    fn piglins_take_gold_and_cured_villagers_drop_their_loot() {
        let mut w = flat_world();
        let mut p = Mob::new(MobKind::Piglin, [0.5, -60.0, 0.5], &mut w.rng);
        p.variant = 0;
        p.gear = None;
        set(&mut p, MAIN_HAND, item("minecraft:golden_sword").unwrap());
        let id = next_entity_id();
        let take = |w: &mut World, p: &mut Mob, thing: &str| {
            w.items.clear();
            w.spawn_item_moving(item(thing).unwrap(), [1.0, -60.0, 0.5], [0.0; 3]);
            tick(w, id, p);
        };
        take(&mut w, &mut p, "minecraft:iron_helmet");
        assert_eq!(name(get(&p, HEAD)), "minecraft:iron_helmet", "at once");
        // Gold is inspected first (`piglins.rs`), then goes over anything else.
        let gold = item("minecraft:golden_helmet").unwrap();
        take(&mut w, &mut p, "minecraft:golden_helmet");
        assert_eq!(name(get(&p, HEAD)), "minecraft:iron_helmet");
        assert_eq!(piglin_puts_on(&p, gold), Some(HEAD));
        set(&mut p, HEAD, gold);
        assert_eq!(piglin_puts_on(&p, gold), None, "no better than its own");
        take(&mut w, &mut p, "minecraft:diamond_helmet");
        assert_eq!(name(get(&p, HEAD)), "minecraft:golden_helmet", "gold first");
        take(&mut w, &mut p, "minecraft:diamond_sword");
        take(&mut w, &mut p, "minecraft:crossbow");
        assert_eq!(name(get(&p, MAIN_HAND)), "minecraft:golden_sword");
        w.items.clear();
        let mut zv = Mob::new(MobKind::ZombieVillager, [0.5, -60.0, 0.5], &mut w.rng);
        set(&mut zv, HEAD, item("minecraft:iron_helmet").unwrap());
        set_always_dropping(&mut zv, MAIN_HAND, item("minecraft:diamond").unwrap());
        cured(&mut w, &mut zv);
        assert!(zv.gear.is_none());
        let left: Vec<&str> = w.items.values().map(|i| name(i.stack())).collect();
        assert_eq!(left, ["minecraft:diamond"]);
        // A golden sword takes the place of a crossbow, not of another golden weapon.
        let sword = item("minecraft:golden_sword").unwrap();
        assert_eq!(piglin_puts_on(&p, sword), None);
        set(&mut p, MAIN_HAND, item("minecraft:crossbow").unwrap());
        assert_eq!(piglin_puts_on(&p, sword), Some(MAIN_HAND));
        w.items.clear();
        // A skeleton with a sword hits harder than with bare hands.
        let mut s = Mob::new(MobKind::Skeleton, [0.5, -60.0, 0.5], &mut w.rng);
        let bare = s.attack_damage();
        set(&mut s, MAIN_HAND, item("minecraft:iron_sword").unwrap());
        assert!(bare > 0.0 && s.attack_damage() > bare);
    }

    #[test]
    fn skeletons_without_a_bow_strike_instead_of_shooting() {
        let mut w = flat_world();
        let alice = add_player(&mut w, [1.5, -60.0, 0.5]);
        for weapon in [Some("minecraft:iron_sword"), None, Some("minecraft:bow")] {
            let full = w.players[&alice].health;
            let mut s = Mob::new(MobKind::Skeleton, [0.5, -60.0, 0.5], &mut w.rng);
            set(
                &mut s,
                MAIN_HAND,
                weapon.map_or(Stack::EMPTY, |n| item(n).unwrap()),
            );
            assert!(!w.hunt(next_entity_id(), &mut s));
            let (shot, hurt) = (!w.arrows.is_empty(), w.players[&alice].health < full);
            let archer = weapon == Some("minecraft:bow");
            assert_eq!((shot, hurt), (archer, !archer), "{weapon:?}");
            let p = w.players.get_mut(&alice).unwrap();
            p.health = full;
            p.hurt_ticks = 0;
        }
    }

    #[test]
    fn spawned_gear_drops_rarely_and_worn() {
        let mut w = flat_world();
        let (mut dropped, tries) = (0, 4_000);
        for _ in 0..tries {
            let mut s = Mob::new(MobKind::Skeleton, [0.5, -60.0, 0.5], &mut w.rng);
            w.items.clear();
            killed(&mut w, &mut s, true, 3);
            if let Some(bow) = w.items.values().next() {
                dropped += 1;
                let max = ItemInfo::get(bow.stack().item).unwrap().max_damage;
                assert!((4..max).contains(&bow.stack().damage), "worn");
            }
        }
        // 8.5% and 3% for Looting III.
        let share = f64::from(dropped) / f64::from(tries);
        assert!((0.095..0.135).contains(&share), "{share}");
        // A vex's sword never does, Looting or not.
        w.items.clear();
        for _ in 0..1_000 {
            let mut vex = Mob::new(MobKind::Vex, [0.5, -60.0, 0.5], &mut w.rng);
            killed(&mut w, &mut vex, true, 3);
        }
        assert!(w.items.is_empty(), "no iron swords");
        // Nothing at all without mob drops, picked up or not.
        crate::rules::set("mob_drops", "false").unwrap();
        for _ in 0..200 {
            let mut s = Mob::new(MobKind::Skeleton, [0.5, -60.0, 0.5], &mut w.rng);
            set_always_dropping(&mut s, HEAD, item("minecraft:iron_helmet").unwrap());
            killed(&mut w, &mut s, true, 3);
            // Nor its loot table.
            let mut z = Mob::new(MobKind::Zombie, [0.5, -60.0, 0.5], &mut w.rng);
            w.kill_mob(next_entity_id(), &mut z);
        }
        crate::rules::set("mob_drops", "true").unwrap();
        assert!(w.items.is_empty());
        // Not without a player.
        for _ in 0..200 {
            let mut s = Mob::new(MobKind::Skeleton, [0.5, -60.0, 0.5], &mut w.rng);
            killed(&mut w, &mut s, false, 0);
        }
        assert!(w.items.is_empty());
    }

    #[test]
    fn armour_softens_hits_and_helmets_wear_in_the_sun() {
        let mut w = flat_world();
        let mut z = Mob::new(MobKind::Zombie, [0.5, -60.0, 0.5], &mut w.rng);
        // Its own 2 points take a little off; 15 more in full iron.
        assert_eq!(armor(&z), (2.0, 0.0));
        let bare = after_armor(&z, 6.0, "minecraft:player_attack");
        assert!((5.0..6.0).contains(&bare), "{bare}");
        for slot in ARMOR_SLOTS {
            set(&mut z, slot, armor_piece(4, slot).unwrap());
        }
        assert_eq!(armor(&z), (17.0, 0.0));
        z.gear = None;
        let cow = Mob::new(MobKind::Cow, [0.5, -60.0, 0.5], &mut w.rng);
        assert_eq!(after_armor(&cow, 6.0, "minecraft:player_attack"), 6.0);
        for (slot, piece) in [
            (HEAD, "minecraft:diamond_helmet"),
            (CHEST, "minecraft:diamond_chestplate"),
        ] {
            set(&mut z, slot, item(piece).unwrap());
        }
        assert!(after_armor(&z, 6.0, "minecraft:player_attack") < bare);
        assert_eq!(after_armor(&z, 6.0, "minecraft:magic"), 6.0);
        let id = next_entity_id();
        let mut leather = item("minecraft:leather_helmet").unwrap();
        let max = ItemInfo::get(leather.item).unwrap().max_damage;
        leather.damage = max - 1;
        set(&mut z, HEAD, leather);
        let mut shielded = 0;
        for _ in 0..200 {
            shielded += i32::from(helmet_shields(&mut w, id, &mut z));
        }
        assert!(!wears_helmet(&z), "it broke");
        assert!(shielded > 0);
        assert!(!helmet_shields(&mut w, id, &mut z));
    }

    #[test]
    fn magma_cubes_have_three_points_of_armor_a_size_and_slimes_none() {
        let mut w = flat_world();
        for (size, points) in [(1, 3.0), (2, 6.0), (4, 12.0)] {
            for (kind, points) in [(MobKind::MagmaCube, points), (MobKind::Slime, 0.0)] {
                let mut m = Mob::new(kind, [0.5, -60.0, 0.5], &mut w.rng);
                m.slime_size = size;
                assert_eq!(armor(&m), (points, 0.0), "{kind:?} {size}");
                let left = after_armor(&m, 4.0, "minecraft:player_attack");
                assert_eq!(left < 4.0, points > 0.0, "{kind:?} {size}: {left}");
            }
        }
    }
}
