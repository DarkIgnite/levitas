//! What the `minecraft:attribute_modifiers` of an item do beyond the usual ones, after
//! the Minecraft Wiki's "Attribute" and "Data component format" pages. Blows, armour and
//! armour toughness of ordinary items are properties of the item (`ItemInfo`); here are
//! the modifiers of everything else a data pack or command put on an item, which count
//! while it is held or worn. Only stacks with components of their own have any, so
//! players with ordinary gear cost nothing. The knockback resistance of netherite armour
//! is the one exception.

use levitas_nbt::Tag;
use levitas_registry::attribute;

use super::attributes::Modifier;
use super::*;
use crate::components::full_id;
use crate::item_extras::slot_applies;

const MODIFIERS: &str = "minecraft:attribute_modifiers";

/// The value an attribute has with no modifiers, for a player.
pub(super) fn base_value(id: i32) -> f64 {
    match id {
        attribute::AIR_DRAG_MODIFIER
        | attribute::ATTACK_DAMAGE
        | attribute::BLOCK_BREAK_SPEED
        | attribute::BURNING_TIME
        | attribute::FALL_DAMAGE_MULTIPLIER
        | attribute::FRICTION_MODIFIER
        | attribute::SCALE => 1.0,
        attribute::ATTACK_SPEED | attribute::CAMERA_DISTANCE => 4.0,
        attribute::BELOW_NAME_DISTANCE => 10.0,
        attribute::BLOCK_INTERACTION_RANGE => 4.5,
        attribute::ENTITY_INTERACTION_RANGE | attribute::SAFE_FALL_DISTANCE => 3.0,
        attribute::GRAVITY => 0.08,
        attribute::JUMP_STRENGTH => 0.42,
        attribute::MAX_HEALTH => 20.0,
        attribute::MOVEMENT_SPEED => 0.1,
        attribute::NAME_TAG_DISTANCE => 64.0,
        attribute::SNEAKING_SPEED => 0.3,
        attribute::STEP_HEIGHT => 0.6,
        attribute::SUBMERGED_MINING_SPEED => 0.2,
        attribute::WAYPOINT_RECEIVE_RANGE | attribute::WAYPOINT_TRANSMIT_RANGE => 6e7,
        _ => 0.0,
    }
}

/// The least and most an attribute can come to, of those the server goes by.
fn limits(id: i32) -> (f64, f64) {
    match id {
        attribute::MAX_HEALTH => (1.0, 1024.0),
        attribute::ARMOR => (0.0, 30.0),
        attribute::ARMOR_TOUGHNESS => (0.0, 20.0),
        attribute::ATTACK_DAMAGE => (0.0, 2048.0),
        attribute::ATTACK_SPEED | attribute::MOVEMENT_SPEED => (0.0, 1024.0),
        attribute::ENTITY_INTERACTION_RANGE | attribute::BLOCK_INTERACTION_RANGE => (0.0, 64.0),
        attribute::FALL_DAMAGE_MULTIPLIER => (0.0, 100.0),
        attribute::KNOCKBACK_RESISTANCE => (-2.0, 1.0),
        attribute::SAFE_FALL_DISTANCE => (-1024.0, 1024.0),
        _ => (f64::MIN, f64::MAX),
    }
}

/// Whether players have an attribute: a client does not know those of mobs on them.
fn of_players(id: i32) -> bool {
    !matches!(
        id,
        attribute::FLYING_SPEED
            | attribute::FOLLOW_RANGE
            | attribute::SPAWN_REINFORCEMENTS
            | attribute::TEMPT_RANGE
    )
}

/// Whether `ItemInfo` already counts a modifier of an item in the slot `slot`.
fn counted(id: i32, slot: &str, operation: u8) -> bool {
    operation == 0
        && match id {
            attribute::ATTACK_DAMAGE | attribute::ATTACK_SPEED => slot == "mainhand",
            attribute::ARMOR | attribute::ARMOR_TOUGHNESS => {
                matches!(slot, "head" | "chest" | "legs" | "feet")
            }
            _ => false,
        }
}

/// The modifiers of what a player holds and wears that nothing else counts.
pub(super) fn of_equipment(p: &Player) -> Vec<(i32, Modifier)> {
    let equipment = [
        ("mainhand", p.inventory.held(p.held)),
        ("offhand", p.inventory.slots[OFFHAND]),
        ("head", p.inventory.slots[5]),
        ("chest", p.inventory.slots[6]),
        ("legs", p.inventory.slots[7]),
        ("feet", p.inventory.slots[8]),
    ];
    let mut out = Vec::new();
    for (slot, stack) in equipment {
        if stack.is_empty() {
            continue;
        }
        if stack.extra.is_none() {
            let netherite = |i: &ItemInfo| i.name.starts_with("minecraft:netherite_");
            if !matches!(slot, "mainhand" | "offhand") && stack.info().is_some_and(netherite) {
                let name = format!("minecraft:armor.{slot}");
                out.push((attribute::KNOCKBACK_RESISTANCE, (name, 0.1, 0)));
            }
            continue;
        }
        let Some(Tag::List(all)) = stack.component(MODIFIERS) else {
            continue;
        };
        for m in all.iter().filter_map(Tag::as_compound) {
            let kind = m.str("type").map(full_id).unwrap_or_default();
            let Some(id) = attribute::NAMES.iter().position(|&n| n == kind) else {
                continue;
            };
            let id = id as i32;
            let operation = match m.str("operation") {
                Some("add_multiplied_base") => 1,
                Some("add_multiplied_total") => 2,
                _ => 0,
            };
            if !of_players(id)
                || !slot_applies(m.str("slot").unwrap_or("any"), slot)
                || counted(id, slot, operation)
            {
                continue;
            }
            let name = m.str("id").map(full_id).unwrap_or_default();
            let amount = m.float("amount").unwrap_or(0.0);
            if !amount.is_finite() {
                continue;
            }
            // One modifier of a name counts for an attribute: the later one.
            out.retain(|(a, (n, ..))| *a != id || *n != name);
            out.push((id, (name, amount, operation)));
        }
    }
    out
}

impl Player {
    /// `value`, with the modifiers of what the player has on for the attribute `id`: the
    /// sums added first, then the shares of the base, then each share of the total, within
    /// what the attribute allows.
    pub(super) fn with_items(&self, id: i32, value: f64) -> f64 {
        if self.item_modifiers.is_empty() {
            return value;
        }
        let of = |operation: u8| {
            let all = self.item_modifiers.iter();
            all.filter(move |(a, m)| *a == id && m.2 == operation)
                .map(|(_, m)| m.1)
        };
        let base = value + of(0).sum::<f64>();
        let share = base * (1.0 + of(1).sum::<f64>());
        let total = of(2).fold(share, |total, m| total * (1.0 + m));
        // Amounts too large to add up cancel out into nothing sensible.
        if total.is_nan() {
            return value;
        }
        let (least, most) = limits(id);
        total.clamp(least, most)
    }
}

impl World {
    /// Looks again at what a player's items do to them.
    pub(super) fn refresh_item_modifiers(&mut self, id: i32) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        let now = of_equipment(p);
        if now == p.item_modifiers {
            return;
        }
        p.item_modifiers = now;
        let max = p.max_health();
        if p.health > max {
            p.health = max;
        }
        p.health_dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::super::doings_tests::{stack, world_with_player};
    use super::*;
    use levitas_nbt::Compound;

    fn modifier(kind: &str, amount: f64, operation: &str, slot: &str) -> Tag {
        Tag::Compound(
            Compound::new()
                .with("type", kind)
                .with("id", format!("test:{slot}"))
                .with("amount", amount)
                .with("operation", operation)
                .with("slot", slot),
        )
    }

    #[test]
    fn what_an_item_changes_counts_while_it_is_worn() {
        let (mut w, id, mut frames) = world_with_player();
        let hat = stack("minecraft:stone").with_component(
            MODIFIERS,
            Some(Tag::List(vec![
                modifier("max_health", 10.0, "add_value", "head"),
                modifier("max_health", 0.5, "add_multiplied_total", "armor"),
                modifier("movement_speed", 0.5, "add_multiplied_base", "any"),
                modifier("safe_fall_distance", 20.0, "add_value", "feet"),
                modifier("follow_range", 20.0, "add_value", "any"),
            ])),
        );
        while frames.try_recv().is_ok() {}
        w.players.get_mut(&id).unwrap().inventory.slots[5] = hat;
        w.sync_attributes(id);
        assert!(frames.try_recv().is_ok(), "the client is told");
        let p = &w.players[&id];
        assert_eq!(p.max_health(), 45.0);
        assert_eq!(p.with_items(attribute::MOVEMENT_SPEED, 0.1), 0.1 * 1.5);
        assert_eq!(p.with_items(attribute::SAFE_FALL_DISTANCE, 3.0), 3.0);
        w.players.get_mut(&id).unwrap().health = 45.0;
        w.players.get_mut(&id).unwrap().inventory.slots[5] = Stack::EMPTY;
        w.sync_attributes(id);
        assert_eq!(w.players[&id].health, 20.0);
        // Netherite holds its ground.
        w.players.get_mut(&id).unwrap().inventory.slots[6] = stack("minecraft:netherite_boots");
        w.sync_attributes(id);
        let resisted = w.players[&id].with_items(attribute::KNOCKBACK_RESISTANCE, 0.0);
        assert_eq!(resisted, 0.1);
    }
}
