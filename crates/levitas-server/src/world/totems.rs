//! Items that save a player from death (`minecraft:death_protection`), after the
//! Minecraft Wiki's "Totem of Undying" and "Data component format" pages: held in either
//! hand it is used up, leaves half a heart and gives its effects. It does not help
//! against `/kill` and the void.

use levitas_nbt::{Compound, Tag};
use levitas_registry::mob_effect;

use super::*;
use crate::components::{full_id, set_contains};
use crate::item_extras::status_effect;

const PROTECTS: &str = "minecraft:death_protection";
const ENTITY_EVENT_TOTEM: i8 = 35;

impl World {
    /// Player `id` has just lost their last health: whether something in their hands
    /// saves them.
    pub(super) fn saved_by_totem(&mut self, id: i32) -> bool {
        let Some(p) = self.players.get_mut(&id) else {
            return false;
        };
        let Some(slot) = [p.hand_slot(0), OFFHAND]
            .into_iter()
            .find(|&s| p.inventory.slots[s].has_component(PROTECTS))
        else {
            return false;
        };
        let totem = p.inventory.slots[slot];
        p.inventory.take(slot, 1);
        p.health = 1.0;
        p.health_dirty = true;
        let update = p.inventory.set_slot_packet(slot);
        self.send(id, update);
        self.stat(id, levitas_registry::stat_type::USED, totem.item, 1);
        self.totem_used(id, totem);
        if let Some(Tag::Compound(c)) = totem.component(PROTECTS) {
            for effect in c.list("death_effects").unwrap_or_default() {
                if let Some(effect) = effect.as_compound() {
                    self.consume_effect(id, effect);
                }
            }
        }
        self.broadcast(entity_event(id, ENTITY_EVENT_TOTEM), None);
        true
    }

    /// One of the `on_consume_effects` or `death_effects` of an item happens to a player.
    fn consume_effect(&mut self, id: i32, effect: &Compound) {
        let Some(kind) = effect.str("type").map(full_id) else {
            return;
        };
        match kind.as_str() {
            "minecraft:apply_effects" => {
                let chance = effect.float("probability").unwrap_or(1.0);
                if self.rng.f64() >= chance {
                    return;
                }
                for one in effect.list("effects").unwrap_or_default() {
                    if let Some(one) = one.as_compound().and_then(status_effect) {
                        self.add_effect(id, one);
                    }
                }
            }
            "minecraft:remove_effects" => {
                let Some(set) = effect.get("effects") else {
                    return;
                };
                for (i, name) in mob_effect::NAMES.iter().enumerate() {
                    if set_contains("minecraft:mob_effect", set, name) {
                        self.remove_effect(id, i as i32);
                    }
                }
            }
            "minecraft:clear_all_effects" => {
                self.clear_effects(id);
            }
            "minecraft:teleport_randomly" => {
                self.teleport_randomly(id, effect.float("diameter").unwrap_or(16.0));
            }
            "minecraft:play_sound" => {
                let sound = match effect.get("sound") {
                    Some(Tag::String(s)) => full_id(s),
                    _ => return,
                };
                if let Some(at) = self.players.get(&id).map(|p| p.pos) {
                    self.play_sound_at(&sound, at, 1.0, 1.0, None);
                }
            }
            _ => {}
        }
    }
}
