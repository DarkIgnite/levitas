//! What horses carry: horse armour, the chests of donkeys, mules and llamas, and the
//! horse inventory screen that holds it all with the saddle.
//!
//! Behaviour follows the Minecraft Wiki (Horse, Donkey, Llama, Zombie Horse and Horse
//! Armor pages, and the protocol's Open Horse Screen and Player Command packets):
//! - A tamed adult horse or zombie horse wears horse armour (leather, copper, iron,
//!   golden, diamond or netherite) in its body slot, put on by using it on the horse or
//!   through its inventory. The armour softens hits as player armour does, by its armour
//!   points and toughness (damage that bypasses armour, such as falls, is not softened),
//!   and keeps a zombie horse from burning in sunlight. Shears take it off (not while
//!   ridden); with a saddle on as well, the armour comes off first.
//! - A tamed adult donkey, mule or llama takes a chest by using one on it. The chest
//!   gives 15 slots, or a llama 3 per point of strength. It never comes off again:
//!   killing the animal drops the chest with everything in it, along with its saddle,
//!   armour or carpet.
//! - The inventory opens for a rider pressing the inventory key on a tamed horse (the
//!   "open vehicle inventory" player command; on a chest boat it opens the boat's chest),
//!   or for a sneaking player using a tamed adult that nobody rides. Its window has the
//!   saddle slot, the body slot (horse armour, or a llama's carpet), then the chest's
//!   slots, then the player's inventory; what changes in it is put on (or taken off) the
//!   animal and shown to everyone who sees it. The window closes when the animal dies or
//!   the player gets more than 8 blocks away.
//! - Saved as vanilla: the armour in `equipment.body`, `ChestedHorse` for the kinds that
//!   take a chest, and the chest's contents in `Items`, numbered from slot 2.

use levitas_nbt::{Compound, Tag};
use levitas_registry::menu;

use super::containers::View;
use super::horses::{self, Horse};
use super::mobs::{Mob, MobKind};
use super::*;
use crate::click::{HorseBody, HorseSlots};

/// Entity data of a donkey, mule or llama: whether it carries a chest.
const DATA_HAS_CHEST: u8 = 19;
const SERIALIZER_BOOLEAN: i32 = 8;
/// Equipment slot of body armour.
const SLOT_BODY: u8 = 6;
/// Chest slots of a donkey or a mule, and of a llama per point of strength.
const DONKEY_CHEST: usize = 15;
const LLAMA_CHEST_PER_STRENGTH: usize = 3;
/// Inventory columns of a donkey's or mule's chest (3 slots each).
const DONKEY_COLUMNS: i32 = 5;
/// How far a player may be from the animal and keep its inventory open.
const REACH: f64 = 8.0;
const CHEST_SLOTS_OF_BOAT: usize = 27;

/// Whether `kind` wears horse armour.
pub fn wears_armor(kind: MobKind) -> bool {
    matches!(kind, MobKind::Horse | MobKind::ZombieHorse)
}

/// Whether `kind` takes a chest.
pub fn takes_chest(kind: MobKind) -> bool {
    matches!(kind, MobKind::Donkey | MobKind::Mule | MobKind::Llama)
}

fn is_horse_armor(name: &str) -> bool {
    name.starts_with("minecraft:") && name.ends_with("_horse_armor")
}

/// The slots of the chest a horse of `kind` would carry.
fn chest_size(kind: MobKind, horse: &Horse) -> usize {
    if kind == MobKind::Llama {
        LLAMA_CHEST_PER_STRENGTH * usize::from(horse.markings.clamp(1, 5))
    } else {
        DONKEY_CHEST
    }
}

/// Whether it is tamed (or needs no taming, as skeleton horses and camels).
fn is_tame(mob: &Mob) -> bool {
    mob.owner.is_some() || !horses::needs_taming(mob.kind)
}

/// What its inventory window holds.
pub fn slots_of(mob: &Mob) -> HorseSlots {
    let body = if wears_armor(mob.kind) {
        HorseBody::Armor
    } else if mob.kind == MobKind::Llama {
        HorseBody::Carpet
    } else {
        HorseBody::None
    };
    HorseSlots {
        saddle: horses::takes_saddle(mob.kind),
        body,
        chest: mob
            .horse
            .as_ref()
            .and_then(|h| h.chest.as_ref())
            .map_or(0, Vec::len),
    }
}

/// Whether it wears horse armour (which keeps a zombie horse from burning).
pub fn armored(mob: &Mob) -> bool {
    mob.horse.as_ref().is_some_and(|h| !h.armor.is_empty())
}

fn has_chest_data(id: i32, has: bool) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_HAS_CHEST)
        .varint(SERIALIZER_BOOLEAN)
        .bool(has)
        .u8(0xFF)
}

fn body_packet(id: i32, stack: Stack) -> Writer {
    let packet = Writer::packet(clientbound::SET_EQUIPMENT)
        .varint(id)
        .u8(SLOT_BODY);
    crate::inventory::write_stack(packet, stack)
}

/// The packets showing its armour and chest to a new viewer.
pub fn spawn_extras(id: i32, mob: &Mob) -> Vec<Writer> {
    let Some(horse) = &mob.horse else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if takes_chest(mob.kind) && horse.chest.is_some() {
        out.push(has_chest_data(id, true));
    }
    if !horse.armor.is_empty() {
        out.push(body_packet(id, horse.armor));
    }
    out
}

/// Writes its armour into its saved `equipment`.
pub fn write_equipment(mob: &Mob, equipment: &mut Compound) {
    let Some(horse) = &mob.horse else {
        return;
    };
    if !wears_armor(mob.kind) {
        return;
    }
    equipment.remove("body");
    if !horse.armor.is_empty() {
        equipment.insert("body", horse.armor.to_nbt());
    }
}

/// Saves whether it carries a chest, and what is in it.
pub fn write_nbt(mob: &Mob, nbt: &mut Compound) {
    let Some(horse) = &mob.horse else {
        return;
    };
    if !takes_chest(mob.kind) {
        return;
    }
    nbt.insert("ChestedHorse", i8::from(horse.chest.is_some()));
    if let Some(chest) = &horse.chest {
        let items = crate::inventory::items_to_nbt(
            chest.iter().enumerate().map(|(i, &stack)| (i + 2, stack)),
        );
        nbt.insert("Items", items);
    }
}

/// Reads its armour and chest back (after its strength).
pub fn read_nbt(kind: MobKind, horse: &mut Horse, nbt: &Compound) {
    if wears_armor(kind) {
        let body = match nbt.get("equipment").and_then(Tag::as_compound) {
            Some(equipment) => equipment.get("body"),
            // Before 1.21.5 the armour had a tag of its own (`ArmorItem` before 1.20.5).
            None => nbt.get("body_armor_item").or_else(|| nbt.get("ArmorItem")),
        }
        .and_then(Tag::as_compound)
        .map(Stack::from_nbt)
        .filter(|s| ItemInfo::get(s.item).is_some_and(|i| is_horse_armor(i.name)));
        if let Some(stack) = body {
            horse.armor = stack.with_count(1);
        }
    }
    if takes_chest(kind) && nbt.int("ChestedHorse").unwrap_or(0) != 0 {
        let size = chest_size(kind, horse);
        let mut chest = vec![Stack::EMPTY; size];
        if let Some(list) = nbt.list("Items") {
            for (slot, stack) in crate::inventory::items_from_nbt(list) {
                if let Some(s) = slot.checked_sub(2).filter(|&s| s < size) {
                    chest[s] = stack;
                }
            }
        }
        horse.chest = Some(chest);
    }
}

/// What is left of a hit on it after its horse armour.
pub(super) fn damage_taken(
    _w: &mut World,
    _id: i32,
    mob: &mut Mob,
    damage: f32,
    damage_type: &str,
    _attacker: Option<i32>,
) -> f32 {
    let Some(info) = mob
        .horse
        .as_ref()
        .and_then(|h| ItemInfo::get(h.armor.item).filter(|_| !h.armor.is_empty()))
    else {
        return damage;
    };
    if bypasses_armor(damage_type) {
        return damage;
    }
    super::survival::after_armor(damage, info.armor, info.toughness)
}

/// Whether a damage type is in the `minecraft:bypasses_armor` tag.
fn bypasses_armor(damage_type: &str) -> bool {
    let Some(id) = SyncedRegistry::get("minecraft:damage_type").and_then(|r| r.id_of(damage_type))
    else {
        return false;
    };
    levitas_registry::TagRegistry::get("minecraft:damage_type").is_some_and(|t| {
        t.members("minecraft:bypasses_armor")
            .contains(&i64::from(id))
    })
}

/// A player uses something on a horse: sneaking opens its inventory; a chest or horse
/// armour goes on; shears take the armour off. Returns whether this was it.
pub(super) fn use_on(w: &mut World, player: i32, target: i32, slot: usize, held: &str) -> bool {
    let Some(mob) = w.mobs.get(&target) else {
        return false;
    };
    let Some(horse) = mob.horse.as_ref() else {
        return false;
    };
    let Some(p) = w.players.get(&player) else {
        return false;
    };
    let kind = mob.kind;
    let ridden = horse.rider.is_some() || super::jockeys::has_riders(mob);
    let (sneaking, survival) = (p.sneaking, p.survival());
    if mob.age < 0 || !is_tame(mob) {
        return false;
    }
    if sneaking && !ridden {
        w.open_horse_inventory(player, target);
        return true;
    }
    let pos = mob.pos;
    if held == "minecraft:chest" && takes_chest(kind) && horse.chest.is_none() {
        let size = chest_size(kind, horse);
        let mob = w.mobs.get_mut(&target).expect("checked");
        mob.horse.as_mut().expect("checked").chest = Some(vec![Stack::EMPTY; size]);
        w.show_gear(target, has_chest_data(target, true));
        let sound = format!("minecraft:entity.{}.chest", kind.sound());
        let pitch = (w.rng.f64() - w.rng.f64()) as f32 * 0.2 + 1.0;
        w.play_sound_at(&sound, pos, 1.0, pitch, None);
        if survival {
            w.gear_used_up(player, slot);
        }
        return true;
    }
    if is_horse_armor(held) && wears_armor(kind) && horse.armor.is_empty() {
        let p = w.players.get_mut(&player).expect("checked");
        let stack = if survival {
            let taken = p.inventory.take(slot, 1);
            let update = p.inventory.set_slot_packet(slot);
            w.send(player, update);
            taken
        } else {
            p.inventory.slots[slot].with_count(1)
        };
        let mob = w.mobs.get_mut(&target).expect("checked");
        mob.horse.as_mut().expect("checked").armor = stack;
        w.show_gear(target, body_packet(target, stack));
        w.play_sound_at("minecraft:entity.horse.armor", pos, 1.0, 1.0, None);
        return true;
    }
    if held == "minecraft:shears" && !horse.armor.is_empty() && !ridden {
        let mob = w.mobs.get_mut(&target).expect("checked");
        let armor = std::mem::take(&mut mob.horse.as_mut().expect("checked").armor);
        w.show_gear(target, body_packet(target, Stack::EMPTY));
        w.play_sound_at("minecraft:item.horse_armor.unequip", pos, 1.0, 1.0, None);
        w.scatter_item([pos[0], pos[1] + 1.0, pos[2]], armor);
        if survival {
            w.damage_item(player, slot, 1, ENTITY_EVENT_MAINHAND_BREAK);
        }
        return true;
    }
    false
}

/// The rider pressed the inventory key: their tamed horse's inventory opens, or a chest
/// boat's chest.
pub(super) fn open_vehicle_inventory(w: &mut World, id: i32) {
    let Some(vehicle) = w
        .players
        .get(&id)
        .filter(|p| p.alive)
        .and_then(|p| p.riding)
    else {
        return;
    };
    if w.boats.get(&vehicle).is_some_and(|b| b.chest.is_some()) {
        w.open_view(
            id,
            View::CartChest(vehicle, CHEST_SLOTS_OF_BOAT),
            menu::GENERIC_9X3,
            "Boat with Chest",
        );
        return;
    }
    let ok = w
        .mobs
        .get(&vehicle)
        .is_some_and(|m| m.horse.as_ref().is_some_and(|h| h.rider == Some(id)) && is_tame(m));
    if ok {
        w.open_horse_inventory(id, vehicle);
    }
}

/// The slots of a horse's window before the player's part.
pub(super) fn window_slots(w: &World, target: i32, view: View) -> Vec<Stack> {
    let View::Horse(_, layout) = view else {
        return Vec::new();
    };
    let mut slots = vec![Stack::EMPTY; 2 + layout.chest];
    let Some(mob) = w.mobs.get(&target) else {
        return slots;
    };
    let Some(horse) = &mob.horse else {
        return slots;
    };
    if horse.saddled {
        slots[0] = ItemInfo::id_of("minecraft:saddle").map_or(Stack::EMPTY, |s| Stack::new(s, 1));
    }
    slots[1] = match layout.body {
        HorseBody::Armor => horse.armor,
        HorseBody::Carpet => super::llamas::carpet(mob)
            .and_then(ItemInfo::id_of)
            .map_or(Stack::EMPTY, |c| Stack::new(c, 1)),
        HorseBody::None => Stack::EMPTY,
    };
    if let Some(chest) = &horse.chest {
        let n = chest.len().min(layout.chest);
        slots[2..2 + n].copy_from_slice(&chest[..n]);
    }
    slots
}

/// Stores a horse's window slots back on it: gear put on or taken off shows on the
/// animal, and others looking into the same inventory see the change.
pub(super) fn store_window(w: &mut World, player: i32, target: i32, slots: &[Stack]) {
    let Some(mut mob) = w.mobs.remove(&target) else {
        // Gone: what was put in falls back out.
        for &stack in slots.iter().filter(|s| !s.is_empty()) {
            w.throw_from_player(player, stack);
        }
        return;
    };
    let layout = slots_of(&mob);
    let mut packets = Vec::new();
    let mut sounds = Vec::new();
    let carpet = super::llamas::carpet(&mob).map(str::to_owned);
    if let Some(horse) = mob.horse.as_mut() {
        let saddled = !slots[0].is_empty();
        if layout.saddle && horse.saddled != saddled {
            horse.saddled = saddled;
            packets.push(horses::saddle_packet(target, saddled));
            if saddled {
                sounds.push("minecraft:entity.horse.saddle");
            }
        }
        match layout.body {
            HorseBody::Armor if horse.armor != slots[1] => {
                horse.armor = slots[1];
                packets.push(body_packet(target, slots[1]));
                if !slots[1].is_empty() {
                    sounds.push("minecraft:entity.horse.armor");
                }
            }
            HorseBody::Carpet => {
                let new = ItemInfo::get(slots[1].item)
                    .filter(|_| !slots[1].is_empty())
                    .map(|i| i.name);
                if new != carpet.as_deref() {
                    packets.push(super::llamas::set_carpet(target, &mut mob, new));
                    if new.is_some() {
                        sounds.push("minecraft:entity.llama.swag");
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(chest) = mob.horse.as_mut().and_then(|h| h.chest.as_mut()) {
        let n = chest.len().min(slots.len().saturating_sub(2));
        chest[..n].copy_from_slice(&slots[2..2 + n]);
    }
    for packet in packets {
        w.send_to_viewers(&mob, packet);
    }
    let pos = mob.pos;
    w.mobs.insert(target, mob);
    for sound in sounds {
        w.play_sound_at(sound, pos, 1.0, 1.0, None);
    }
    // Everyone else with this inventory open sees what changed.
    let others: Vec<(i32, i32, View)> = w
        .players
        .iter()
        .filter(|&(&pid, _)| pid != player)
        .filter_map(|(&pid, p)| {
            let open = p.open.as_ref()?;
            matches!(open.view, View::Horse(t, _) if t == target).then_some((
                pid,
                open.window,
                open.view,
            ))
        })
        .collect();
    for (pid, window, view) in others {
        w.resync_window(pid, window, view);
    }
}

/// The animal died: its saddle, armour, carpet and chest drop, with what was in the
/// chest.
pub(super) fn killed(w: &mut World, mob: &mut Mob) {
    let carpet = super::llamas::carpet(mob).map(str::to_owned);
    let Some(horse) = mob.horse.as_mut() else {
        return;
    };
    let mut drops = Vec::new();
    if std::mem::take(&mut horse.saddled) {
        drops.extend(ItemInfo::id_of("minecraft:saddle").map(|s| Stack::new(s, 1)));
    }
    drops.push(std::mem::take(&mut horse.armor));
    if let Some(chest) = horse.chest.take() {
        drops.extend(ItemInfo::id_of("minecraft:chest").map(|c| Stack::new(c, 1)));
        drops.extend(chest);
    }
    if let Some(c) = carpet.as_deref().and_then(ItemInfo::id_of) {
        drops.push(Stack::new(c, 1));
    }
    if !crate::rules::bool("mob_drops") {
        return;
    }
    for stack in drops.into_iter().filter(|s| !s.is_empty()) {
        w.scatter_item(mob.pos, stack);
    }
}

/// Once a tick: inventories of animals that died or were left behind close.
pub(super) fn tick_world(w: &mut World) {
    let gone: Vec<(i32, i32)> = w
        .players
        .iter()
        .filter_map(|(&pid, p)| {
            let open = p.open.as_ref()?;
            let View::Horse(target, layout) = open.view else {
                return None;
            };
            let stays = w.mobs.get(&target).is_some_and(|m| {
                let d: f64 = (0..3).map(|i| (m.pos[i] - p.pos[i]).powi(2)).sum();
                m.alive() && p.alive && d <= REACH * REACH && slots_of(m) == layout
            });
            (!stays).then_some((pid, open.window))
        })
        .collect();
    for (pid, window) in gone {
        w.close_container(pid);
        w.send(
            pid,
            Writer::packet(clientbound::CONTAINER_CLOSE).varint(window),
        );
    }
}

impl World {
    /// Sends a packet about the gear of mob `target` to those who see it.
    fn show_gear(&mut self, target: i32, packet: Writer) {
        if let Some(m) = self.mobs.remove(&target) {
            self.send_to_viewers(&m, packet);
            self.mobs.insert(target, m);
        }
    }

    /// Takes one of the item in `slot` from a survival player's hand.
    fn gear_used_up(&mut self, player: i32, slot: usize) {
        if let Some(p) = self.players.get_mut(&player) {
            p.inventory.take(slot, 1);
            let update = p.inventory.set_slot_packet(slot);
            self.send(player, update);
        }
    }

    /// Opens the inventory of horse `target` for the player.
    pub(super) fn open_horse_inventory(&mut self, id: i32, target: i32) {
        let Some(mob) = self.mobs.get(&target) else {
            return;
        };
        let Some(horse) = &mob.horse else {
            return;
        };
        let layout = slots_of(mob);
        let columns = match (&horse.chest, mob.kind) {
            (None, _) => 0,
            (Some(_), MobKind::Llama) => i32::from(horse.markings.clamp(1, 5)),
            (Some(_), _) => DONKEY_COLUMNS,
        };
        self.close_container(id);
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        p.next_window = p.next_window % super::containers::MAX_WINDOW_ID + 1;
        let window = p.next_window;
        let view = View::Horse(target, layout);
        p.open = Some(super::containers::Open {
            window,
            view,
            grid: [Stack::EMPTY; 9],
            result: Stack::EMPTY,
            offers: Default::default(),
            choice: None,
            rename: None,
        });
        self.send(
            id,
            Writer::packet(clientbound::MOUNT_SCREEN_OPEN)
                .varint(window)
                .varint(columns)
                .i32(target),
        );
        self.resync_window(id, window, view);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    fn world_with_player() -> (World, i32) {
        let dir = std::env::temp_dir().join(format!(
            "levitas-horse-gear-{}-{}",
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
            uuid: 7,
            properties: Vec::new(),
        };
        w.players
            .insert(alice, Player::new(profile, out, [2.5, -60.0, 2.5]));
        (w, alice)
    }

    /// A tamed adult of `kind` next to the player.
    fn tame(w: &mut World, kind: MobKind) -> i32 {
        let id = next_entity_id();
        let mut mob = Mob::new(kind, [3.5, -60.0, 2.5], &mut w.rng);
        mob.age = 0;
        mob.owner = Some(7);
        w.mobs.insert(id, mob);
        id
    }

    fn hold(w: &mut World, player: i32, name: &str, count: i32) {
        let item = ItemInfo::id_of(name).unwrap();
        w.players.get_mut(&player).unwrap().inventory.slots[36] = Stack::new(item, count);
    }

    fn horse(w: &World, id: i32) -> &Horse {
        w.mobs[&id].horse.as_ref().unwrap()
    }

    fn item(name: &str) -> i32 {
        ItemInfo::id_of(name).unwrap()
    }

    #[test]
    fn horse_armour_goes_on_softens_hits_and_comes_off_first() {
        let (mut w, alice) = world_with_player();
        let id = tame(&mut w, MobKind::Horse);
        hold(&mut w, alice, "minecraft:diamond_horse_armor", 1);
        assert!(w.use_on_horse(alice, id, 36, "minecraft:diamond_horse_armor"));
        assert_eq!(
            horse(&w, id).armor.item,
            item("minecraft:diamond_horse_armor")
        );
        assert!(w.players[&alice].inventory.slots[36].is_empty(), "used up");
        assert!(armored(&w.mobs[&id]));
        // Zombie horses burn in daylight unless armoured (checked in `monsters.rs`).
        assert!(MobKind::ZombieHorse.burns_in_daylight());
        assert!(!MobKind::Horse.burns_in_daylight());

        // Diamond horse armour: 11 points, 2 toughness.
        let mut mob = w.mobs.remove(&id).unwrap();
        let hit =
            super::super::kin::damage_taken(&mut w, id, &mut mob, 10.0, "minecraft:player", None);
        assert!((hit - super::super::survival::after_armor(10.0, 11.0, 2.0)).abs() < 1e-4);
        assert!(hit < 7.5, "{hit}");
        let fall =
            super::super::kin::damage_taken(&mut w, id, &mut mob, 10.0, "minecraft:fall", None);
        assert_eq!(fall, 10.0, "falls go through armour");
        w.mobs.insert(id, mob);

        // Saved in the body slot, and read back.
        let nbt = w.mobs[&id].to_nbt();
        let body = nbt
            .get("equipment")
            .and_then(Tag::as_compound)
            .and_then(|e| e.get("body"))
            .and_then(Tag::as_compound)
            .and_then(|b| b.str("id"))
            .map(str::to_owned);
        assert_eq!(body.as_deref(), Some("minecraft:diamond_horse_armor"));
        let back = Mob::read(&nbt, &mut w.rng).unwrap();
        assert_eq!(
            back.horse.as_ref().unwrap().armor.item,
            item("minecraft:diamond_horse_armor")
        );

        // Shears take the armour off before the saddle.
        w.mobs.get_mut(&id).unwrap().horse.as_mut().unwrap().saddled = true;
        assert!(w.use_on_horse(alice, id, 36, "minecraft:shears"));
        assert!(horse(&w, id).armor.is_empty() && horse(&w, id).saddled);
        assert!(w
            .items
            .values()
            .any(|i| i.stack().item == item("minecraft:diamond_horse_armor")));
        assert!(w.use_on_horse(alice, id, 36, "minecraft:shears"));
        assert!(!horse(&w, id).saddled);
        // Taken off, it is not brought back from the copy kept of what was loaded.
        let mut loaded = back;
        loaded.horse.as_mut().unwrap().armor = Stack::EMPTY;
        let again = Mob::read(&loaded.to_nbt(), &mut w.rng).unwrap();
        assert!(again.horse.as_ref().unwrap().armor.is_empty());
    }

    #[test]
    fn donkeys_carry_a_chest_that_drops_with_its_contents() {
        let (mut w, alice) = world_with_player();
        let id = tame(&mut w, MobKind::Donkey);
        // Horse armour does not fit a donkey.
        hold(&mut w, alice, "minecraft:iron_horse_armor", 1);
        w.players.get_mut(&alice).unwrap().sneaking = false;
        super::use_on(&mut w, alice, id, 36, "minecraft:iron_horse_armor");
        assert!(horse(&w, id).armor.is_empty());

        hold(&mut w, alice, "minecraft:chest", 2);
        assert!(w.use_on_horse(alice, id, 36, "minecraft:chest"));
        assert_eq!(horse(&w, id).chest.as_ref().map(Vec::len), Some(15));
        assert_eq!(w.players[&alice].inventory.slots[36].count, 1);
        // A second chest is not taken (the click mounts it instead).
        assert!(!super::use_on(&mut w, alice, id, 36, "minecraft:chest"));

        // Sneaking opens its inventory; a shift-click moves dirt into the chest.
        w.players.get_mut(&alice).unwrap().sneaking = true;
        hold(&mut w, alice, "minecraft:dirt", 10);
        assert!(w.use_on_horse(alice, id, 36, "minecraft:dirt"));
        let open = w.players[&alice].open.as_ref().unwrap();
        let (window, view) = (open.window, open.view);
        let View::Horse(t, layout) = view else {
            panic!("{view:?}");
        };
        assert_eq!((t, layout.chest, layout.body), (id, 15, HorseBody::None));
        let hotbar = (2 + 15 + 27) as i16;
        w.container_click(alice, window, hotbar, 0, 1, Vec::new(), Stack::EMPTY);
        let chest = horse(&w, id).chest.clone().unwrap();
        assert_eq!(
            (chest[0].item, chest[0].count),
            (item("minecraft:dirt"), 10)
        );

        // Saved as vanilla: ChestedHorse and Items from slot 2.
        let nbt = w.mobs[&id].to_nbt();
        assert_eq!(nbt.int("ChestedHorse"), Some(1));
        let items = crate::inventory::items_from_nbt(nbt.list("Items").unwrap());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].0, 2);
        let back = Mob::read(&nbt, &mut w.rng).unwrap();
        assert_eq!(
            back.horse.as_ref().unwrap().chest.as_ref().unwrap()[0].count,
            10
        );

        // Killed: the window closes, and the chest drops with what was in it.
        let mut mob = w.mobs.remove(&id).unwrap();
        let before = w.items.len();
        w.kill_mob(id, &mut mob);
        let dropped: Vec<i32> = w.items.values().map(|i| i.stack().item).collect();
        assert!(w.items.len() >= before + 2);
        assert!(dropped.contains(&item("minecraft:chest")));
        assert!(dropped.contains(&item("minecraft:dirt")));
        w.mobs.insert(id, mob);
        tick_world(&mut w);
        assert!(w.players[&alice].open.is_none());
    }

    #[test]
    fn a_rider_opens_the_window_and_saddles_or_carpets_through_it() {
        let (mut w, alice) = world_with_player();
        let id = tame(&mut w, MobKind::Llama);
        w.mobs
            .get_mut(&id)
            .unwrap()
            .horse
            .as_mut()
            .unwrap()
            .markings = 3;
        hold(&mut w, alice, "minecraft:chest", 1);
        assert!(super::use_on(&mut w, alice, id, 36, "minecraft:chest"));
        assert_eq!(
            horse(&w, id).chest.as_ref().map(Vec::len),
            Some(9),
            "3 x strength"
        );

        w.use_on_horse(alice, id, 36, "minecraft:air");
        assert_eq!(w.players[&alice].riding, Some(id));
        open_vehicle_inventory(&mut w, alice);
        let open = w.players[&alice].open.as_ref().unwrap();
        let (window, view) = (open.window, open.view);
        let View::Horse(_, layout) = view else {
            panic!("{view:?}");
        };
        assert_eq!(
            (layout.saddle, layout.body, layout.chest),
            (false, HorseBody::Carpet, 9)
        );

        // A carpet shift-clicked from the hotbar goes on its back.
        hold(&mut w, alice, "minecraft:red_carpet", 1);
        let hotbar = (2 + 9 + 27) as i16;
        w.container_click(alice, window, hotbar, 0, 1, Vec::new(), Stack::EMPTY);
        assert_eq!(
            super::super::llamas::carpet(&w.mobs[&id]),
            Some("minecraft:red_carpet")
        );
        // Taken back out with a click.
        w.container_click(alice, window, 1, 0, 0, Vec::new(), Stack::EMPTY);
        assert!(super::super::llamas::carpet(&w.mobs[&id]).is_none());
        assert_eq!(
            w.players[&alice].inventory.carried.item,
            item("minecraft:red_carpet")
        );
        w.close_container(alice);

        // A horse: the saddle placed in its window saddles it.
        let h = tame(&mut w, MobKind::Horse);
        w.players.get_mut(&alice).unwrap().riding = None;
        w.players.get_mut(&alice).unwrap().sneaking = true;
        assert!(w.use_on_horse(alice, h, 36, "minecraft:air"));
        let window = w.players[&alice].open.as_ref().unwrap().window;
        w.players.get_mut(&alice).unwrap().inventory.carried =
            Stack::new(item("minecraft:saddle"), 1);
        // Dirt does not go in the saddle slot.
        hold(&mut w, alice, "minecraft:dirt", 1);
        w.container_click(alice, window, 1, 0, 0, Vec::new(), Stack::EMPTY);
        assert!(horse(&w, h).armor.is_empty(), "a saddle is no armour");
        w.container_click(alice, window, 0, 0, 0, Vec::new(), Stack::EMPTY);
        assert!(horse(&w, h).saddled);
        assert!(w.players[&alice].inventory.carried.is_empty());
        // Walking away closes it.
        w.players.get_mut(&alice).unwrap().pos = [40.5, -60.0, 2.5];
        tick_world(&mut w);
        assert!(w.players[&alice].open.is_none());
    }

    #[test]
    fn untamed_horses_keep_their_inventory_shut() {
        let (mut w, alice) = world_with_player();
        let id = next_entity_id();
        let mut mob = Mob::new(MobKind::Donkey, [3.5, -60.0, 2.5], &mut w.rng);
        mob.age = 0;
        w.mobs.insert(id, mob);
        w.players.get_mut(&alice).unwrap().sneaking = true;
        assert!(!super::use_on(&mut w, alice, id, 36, "minecraft:chest"));
        assert!(w.players[&alice].open.is_none());
        assert!(horse(&w, id).chest.is_none());
    }

    #[test]
    fn horse_window_shift_clicks_put_gear_on_first() {
        use crate::click::{click, Click, Drag, Layout, Window};
        let layout = Layout::Horse(HorseSlots {
            saddle: true,
            body: HorseBody::Armor,
            chest: 0,
        });
        let mut slots = vec![Stack::EMPTY; 2 + 36];
        slots[2] = Stack::new(item("minecraft:saddle"), 1);
        slots[3] = Stack::new(item("minecraft:golden_horse_armor"), 1);
        slots[4] = Stack::new(item("minecraft:dirt"), 5);
        let recipes = crate::recipes::Recipes::load();
        let (mut carried, mut offhand, mut drag) = (Stack::EMPTY, Stack::EMPTY, Drag::default());
        let mut w = Window {
            layout,
            slots: &mut slots,
            carried: &mut carried,
            offhand: &mut offhand,
            drag: &mut drag,
            creative: false,
            recipes: &recipes,
            xp_level: 0,
            used: None,
            choice: None,
            trades: Vec::new(),
            maps: Default::default(),
            rename: None,
            crafted: Vec::new(),
        };
        for s in [2, 3, 4] {
            click(
                &mut w,
                Click {
                    slot: s,
                    button: 0,
                    mode: 1,
                },
            );
        }
        assert_eq!(w.slots[0].item, item("minecraft:saddle"));
        assert_eq!(w.slots[1].item, item("minecraft:golden_horse_armor"));
        // Dirt has no chest to go to: it moves to the hotbar.
        assert_eq!(w.slots[2 + 27].item, item("minecraft:dirt"));
    }
}
