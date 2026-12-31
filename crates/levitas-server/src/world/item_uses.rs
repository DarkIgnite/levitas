//! What some components of an item do when it is used, worn, hit with or destroyed,
//! after the Minecraft Wiki's "Data component format" page: `equippable` (put on by
//! using it), `use_remainder`, `weapon`, `damage_resistant`, and `lock`,
//! `container_loot` and `container` on containers placed from an item.

use levitas_nbt::{Compound, Tag};
use levitas_registry::stat_type;

use super::containers::{BlockEntity, Chest};
use super::*;
use crate::components::{full_id, set_contains};

const REMAINDER: &str = "minecraft:use_remainder";
const RESISTANT: &str = "minecraft:damage_resistant";
const EQUIPPABLE: &str = "minecraft:equippable";
const GAME_MODE_SPECTATOR: u8 = 3;
const LOCK: &str = "minecraft:lock";

fn compound(stack: &Stack, name: &str) -> Option<Compound> {
    match stack.component(name)? {
        Tag::Compound(c) => Some(c),
        _ => None,
    }
}

/// What is left of one item of a stack that was used up.
pub(super) fn remainder(stack: &Stack) -> Option<Stack> {
    let left = Stack::from_nbt(&compound(stack, REMAINDER)?);
    (!left.is_empty()).then_some(left)
}

/// How much a blow with a stack wears it, and for how many seconds it keeps a shield
/// down. `None` for what is no weapon.
pub(super) fn weapon(stack: &Stack) -> Option<(i32, f32)> {
    let c = compound(stack, "minecraft:weapon")?;
    let wear = c.int("item_damage_per_attack").unwrap_or(1);
    let shield = c.float("disable_blocking_for_seconds").unwrap_or(0.0);
    Some((wear.clamp(0, 1 << 20) as i32, shield.clamp(0.0, 1e6) as f32))
}

/// Whether damage of this type does nothing to an item, lying there or worn.
pub(super) fn resists(stack: &Stack, damage_type: &str) -> bool {
    compound(stack, RESISTANT)
        .and_then(|c| {
            Some(set_contains(
                "minecraft:damage_type",
                c.get("types")?,
                damage_type,
            ))
        })
        .unwrap_or(false)
}

/// Whether a worn stack wears out when who wears it is hurt.
pub(super) fn worn_down(stack: &Stack, damage_type: &str) -> bool {
    let Some(info) = stack.info().filter(|i| i.max_damage > 0) else {
        return false;
    };
    let hurts = match stack.extra {
        None => info.armor > 0.0,
        Some(_) => compound(stack, EQUIPPABLE).is_some_and(|e| e.int("damage_on_hurt") != Some(0)),
    };
    hurts && !resists(stack, damage_type)
}

/// Whether a stack opens a container with this lock.
pub(super) fn unlocks(lock: &Compound, key: &Stack) -> bool {
    lock.is_empty() || crate::predicates::item(&Tag::Compound(lock.clone()), key)
}

/// What a container placed from an item with components of its own starts with: its
/// lock, its contents and its loot table, which is rolled at once.
pub(super) fn fill_placed(w: &World, chest: &mut Chest, stack: &Stack) {
    if stack.extra.is_none() {
        return;
    }
    chest.lock = compound(stack, LOCK).map(Box::new);
    for (slot, s) in super::shulker_boxes::contents(stack) {
        if let Some(there) = chest.items.get_mut(slot) {
            *there = s;
        }
    }
    let Some(loot) = compound(stack, "minecraft:container_loot") else {
        return;
    };
    let Some(table) = loot.str("loot_table").map(full_id) else {
        return;
    };
    let seed = loot.int("seed").unwrap_or(0);
    if w.loot.fill(&table, seed, &mut chest.items) {
        chest.unopened = Some(table.into_boxed_str());
    }
}

impl World {
    /// Whether the container at `pos` stays shut to player `id`, who is then told so.
    pub(super) fn locked_to(&mut self, id: i32, pos: BlockPos, name: &str) -> bool {
        let Some(BlockEntity::Chest(c)) = self.block_entities.get(&pos) else {
            return false;
        };
        let (Some(lock), Some(p)) = (&c.lock, self.players.get(&id)) else {
            return false;
        };
        let key = p.inventory.slots[p.hand_slot(0)];
        if p.mode == GAME_MODE_SPECTATOR || unlocks(lock, &key) {
            return false;
        }
        let told = Writer::packet(clientbound::SYSTEM_CHAT)
            .text(&format!("{name} is locked!"))
            .bool(true); // above the hotbar
        self.send(id, told);
        let at = [pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5);
        self.play_sound_at("minecraft:block.chest.locked", at, 1.0, 1.0, None);
        true
    }

    /// Puts on what a player uses, if it is worn and may be put on that way, in exchange
    /// for what they have on. Returns whether it did.
    pub(super) fn wear_held(&mut self, id: i32, hand: i32) -> bool {
        let Some(p) = self.players.get(&id) else {
            return false;
        };
        let from = p.hand_slot(hand);
        let held = p.inventory.slots[from];
        let slot = match held.info().and_then(|i| i.equip_slot) {
            Some("head") => 5,
            Some("chest") => 6,
            Some("legs") => 7,
            Some("feet") => 8,
            _ => return false,
        };
        let Some(e) = compound(&held, EQUIPPABLE) else {
            return false;
        };
        let allowed = e
            .get("allowed_entities")
            .is_none_or(|all| set_contains("minecraft:entity_type", all, "minecraft:player"));
        let old = p.inventory.slots[slot];
        let bound = p.survival() && old.enchants.level_of("minecraft:binding_curse") > 0;
        if !p.alive || held.is_empty() || e.int("swappable") == Some(0) || !allowed {
            return false;
        }
        if bound || old.same_kind(&held) {
            return true;
        }
        let survival = p.survival();
        let at = p.pos;
        let p = self.players.get_mut(&id).expect("player exists");
        p.inventory.slots[slot] = held.with_count(1);
        let left = if survival { held.count - 1 } else { held.count };
        let mut over = Stack::EMPTY;
        if left > 0 && (survival || !old.is_empty()) {
            p.inventory.slots[from] = held.with_count(left);
            over = old;
        } else {
            p.inventory.slots[from] = old;
        }
        let updates = [slot, from].map(|s| p.inventory.set_slot_packet(s));
        for update in updates {
            self.send(id, update);
        }
        if !over.is_empty() {
            self.give_stack(id, over);
        }
        let sound = match e.get("equip_sound") {
            Some(Tag::String(s)) => full_id(s),
            _ => "minecraft:item.armor.equip_generic".to_owned(),
        };
        self.play_sound_at(&sound, at, 1.0, 1.0, None);
        self.game_event(
            super::vibrations::Event::Equip,
            at,
            super::vibrations::Cause::player(id),
        );
        self.stat(id, stat_type::USED, held.item, 1);
        true
    }

    /// A player used `before`: if one of it is gone, what it leaves behind is theirs.
    /// (Ordinary items that leave something are eaten or drunk, see `survival.rs`.)
    pub(super) fn leave_remainder(&mut self, id: i32, hand: i32, before: Stack) {
        if before.extra.is_none() || before.info().is_none_or(|i| i.consumable.is_some()) {
            return;
        }
        let Some(p) = self.players.get(&id).filter(|p| p.survival()) else {
            return;
        };
        let now = p.inventory.slots[p.hand_slot(hand)];
        let used = now.is_empty() || (now.same_kind(&before) && now.count < before.count);
        if let Some(left) = remainder(&before).filter(|_| used) {
            self.hand_back(id, hand, left);
        }
    }

    /// Puts what a used item left into the hand if it is empty, or anywhere else.
    pub(super) fn hand_back(&mut self, id: i32, hand: i32, left: Stack) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        let slot = p.hand_slot(hand);
        if p.inventory.slots[slot].is_empty() {
            p.inventory.slots[slot] = left;
            let update = p.inventory.set_slot_packet(slot);
            self.send(id, update);
        } else {
            self.give_stack(id, left);
        }
    }

    /// Counts a blow with a weapon and wears it.
    pub(super) fn weapon_used(&mut self, id: i32, slot: usize) {
        let Some(p) = self.players.get(&id) else {
            return;
        };
        let held = p.inventory.slots[slot];
        let Some((wear, _)) = weapon(&held) else {
            return;
        };
        self.stat(id, stat_type::USED, held.item, 1);
        self.damage_item(id, slot, wear, ENTITY_EVENT_MAINHAND_BREAK);
    }

    /// Eating from a stack is over: what it leaves is handed over.
    pub(super) fn eaten_up(&mut self, id: i32, hand: i32, stack: &Stack) {
        if let Some(left) = remainder(stack) {
            self.hand_back(id, hand, left);
        }
    }
}
