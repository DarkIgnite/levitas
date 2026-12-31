//! Wolf armour, following the Minecraft Wiki (Wolf Armor, Wolf): only an adult tamed
//! wolf wears it, put on by its owner using the armour on it. It sits in the body slot
//! (saved as `equipment.body`, as vanilla does) and absorbs all damage the wolf takes,
//! one point of durability per point of damage, except damage of the kinds in the
//! `minecraft:bypasses_wolf_armor` damage type tag (drowning, freezing, suffocating,
//! magic, thorns, wither, the void, the world border, cramming, `/kill`, starving and
//! drying out). A hit bigger than what is left is still absorbed whole, and breaks the
//! armour. The wolf makes no hurt sound then, but still flashes red. Falling below 60,
//! 44 and 20 durability points left, it cracks.
//!
//! An armadillo scute used on the armour mends 8 points. The owner's shears take it off
//! and drop it. A wolf that dies drops its armour.

use levitas_nbt::{Compound, Tag};

use super::mobs::{Mob, MobKind};
use super::wolves::{pet, pet_mut};
use super::*;

const ARMOR: &str = "minecraft:wolf_armor";
/// The equipment slot the armour is in, as the equipment packet numbers it.
const SLOT_BODY: u8 = 6;
/// Durability points one scute mends.
const SCUTE_REPAIR: i32 = 8;
/// Durability left at which the armour cracks.
const CRACKS: [i32; 3] = [60, 44, 20];

/// Damage types wolf armour lets through: the `minecraft:bypasses_wolf_armor` tag.
fn bypasses(damage_type: &str) -> bool {
    matches!(
        damage_type,
        "minecraft:out_of_world"
            | "minecraft:generic_kill"
            | "minecraft:cramming"
            | "minecraft:drown"
            | "minecraft:dry_out"
            | "minecraft:freeze"
            | "minecraft:in_wall"
            | "minecraft:indirect_magic"
            | "minecraft:magic"
            | "minecraft:outside_border"
            | "minecraft:starve"
            | "minecraft:thorns"
            | "minecraft:wither"
    )
}

/// The armour a wolf wears (an empty stack when none).
pub(super) fn worn(mob: &Mob) -> Stack {
    pet(mob).map_or(Stack::EMPTY, |p| p.armor)
}

fn max_durability(stack: Stack) -> i32 {
    stack.info().map_or(64, |i| i.max_damage.max(1))
}

/// The packet showing what a wolf wears on its body.
pub(super) fn armor_packet(id: i32, armor: Stack) -> Writer {
    let packet = Writer::packet(clientbound::SET_EQUIPMENT)
        .varint(id)
        .u8(SLOT_BODY);
    crate::inventory::write_stack(packet, armor)
}

pub(super) fn spawn_extras(id: i32, mob: &Mob) -> Option<Writer> {
    let armor = worn(mob);
    (!armor.is_empty()).then(|| armor_packet(id, armor))
}

pub(super) fn write_nbt(mob: &Mob, nbt: &mut Compound) {
    // Written even when bare: the tag the wolf was loaded with must not come back once
    // its armour is off (see `Mob::to_nbt`).
    let armor = worn(mob);
    let mut equipment = nbt.compound("equipment").cloned().unwrap_or_default();
    equipment.remove("body");
    if !armor.is_empty() {
        equipment.insert("body", armor.to_nbt());
    }
    nbt.insert("equipment", equipment);
}

pub(super) fn read_nbt(mob: &mut Mob, nbt: &Compound) {
    let armor = nbt
        .compound("equipment")
        .and_then(|e| e.get("body"))
        .and_then(Tag::as_compound)
        .map(Stack::from_nbt)
        .filter(|s| s.info().is_some_and(|i| i.name == ARMOR));
    if let Some(armor) = armor {
        pet_mut(mob).armor = armor.with_count(1);
    }
}

/// A dispenser's armour on the tamed, grown wolf in front, if it wears none. Returns
/// whether it took it.
pub(super) fn dispensed(w: &mut World, id: i32, name: &str, stack: Stack) -> bool {
    let Some(mut mob) = w.mobs.remove(&id) else {
        return false;
    };
    let takes = name == ARMOR
        && mob.kind == MobKind::Wolf
        && mob.owner.is_some()
        && mob.age >= 0
        && worn(&mob).is_empty();
    if takes {
        pet_mut(&mut mob).armor = stack;
        w.send_to_viewers(&mob, armor_packet(id, stack));
        w.play_sound_at("minecraft:item.armor.equip_wolf", mob.pos, 1.0, 1.0, None);
    }
    w.mobs.insert(id, mob);
    takes
}

impl World {
    /// The owner uses `held` on their wolf: armour goes on, a scute mends it, shears
    /// take it off. Returns whether it was one of those.
    pub(super) fn use_wolf_armor(
        &mut self,
        player: i32,
        id: i32,
        mob: &mut Mob,
        slot: usize,
        held: &str,
    ) -> bool {
        if mob.kind != MobKind::Wolf || mob.owner.is_none() {
            return false;
        }
        let survival = self.players[&player].survival();
        let armor = worn(mob);
        match held {
            ARMOR if armor.is_empty() && mob.age >= 0 => {
                let stack = self.players[&player].inventory.slots[slot].with_count(1);
                pet_mut(mob).armor = stack;
                self.send_to_viewers(mob, armor_packet(id, stack));
                self.play_sound_at("minecraft:item.armor.equip_wolf", mob.pos, 1.0, 1.0, None);
                if survival {
                    self.take_held(player, slot);
                }
                true
            }
            "minecraft:armadillo_scute" if !armor.is_empty() && armor.damage > 0 => {
                let mut mended = armor;
                mended.damage = (mended.damage - SCUTE_REPAIR).max(0);
                pet_mut(mob).armor = mended;
                self.send_to_viewers(mob, armor_packet(id, mended));
                self.play_sound_at("minecraft:item.wolf_armor.repair", mob.pos, 1.0, 1.0, None);
                if survival {
                    self.take_held(player, slot);
                }
                true
            }
            // Curse of Binding holds it on, but not against creative mode.
            "minecraft:shears"
                if !armor.is_empty()
                    && (!survival || armor.enchants.level_of("minecraft:binding_curse") == 0) =>
            {
                pet_mut(mob).armor = Stack::EMPTY;
                self.send_to_viewers(mob, armor_packet(id, Stack::EMPTY));
                self.play_sound_at("minecraft:item.armor.unequip_wolf", mob.pos, 1.0, 1.0, None);
                self.scatter_item(mob.pos, armor);
                self.sheared_off(player, super::conditions::Subject::mob(id, mob), armor);
                if survival {
                    self.damage_item(player, slot, 1, ENTITY_EVENT_MAINHAND_BREAK);
                }
                true
            }
            _ => false,
        }
    }

    fn take_held(&mut self, player: i32, slot: usize) {
        let p = self.players.get_mut(&player).expect("player exists");
        p.inventory.take(slot, 1);
        let update = p.inventory.set_slot_packet(slot);
        self.send(player, update);
    }

    /// What of `damage` gets past a wolf's armour: none of it, unless the armour is
    /// not worn or the damage type goes through it. Viewers see the wear on the wolf's
    /// next turn (`wolves.rs`).
    pub(super) fn wolf_armor_absorbs(
        &mut self,
        mob: &mut Mob,
        damage: f32,
        damage_type: &str,
    ) -> f32 {
        if mob.kind != MobKind::Wolf {
            return damage;
        }
        let armor = worn(mob);
        if armor.is_empty() || bypasses(damage_type) || damage <= 0.0 {
            return damage;
        }
        let max = max_durability(armor);
        let before = max - armor.damage;
        // Unbreaking spares wear as it does on tools.
        let unbreaking = armor.enchants.level_of("minecraft:unbreaking");
        let points = (damage.ceil() as i32).min(max * 8);
        let wear = (0..points)
            .filter(|_| unbreaking == 0 || self.rng.below(unbreaking + 1) == 0)
            .count() as i32;
        let after = before - wear;
        let st = pet_mut(mob);
        if after <= 0 {
            st.armor = Stack::EMPTY;
            self.play_sound_at("minecraft:item.wolf_armor.break", mob.pos, 1.0, 1.0, None);
        } else {
            st.armor.damage = max - after;
            let cracked = CRACKS.iter().any(|&c| before > c && after <= c);
            let sound = if cracked {
                "minecraft:item.wolf_armor.crack"
            } else {
                "minecraft:item.wolf_armor.damage"
            };
            self.play_sound_at(sound, mob.pos, 1.0, 1.0, None);
        }
        0.0
    }

    /// A wolf died: its armour drops.
    pub(super) fn wolf_armor_dropped(&mut self, mob: &mut Mob) {
        if mob.kind != MobKind::Wolf {
            return;
        }
        let armor = worn(mob);
        if !armor.is_empty() {
            pet_mut(mob).armor = Stack::EMPTY;
            self.scatter_item(mob.pos, armor);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;
    use tokio::sync::mpsc;

    const OWNER: i32 = 7;
    const SLOT: usize = 36;

    fn world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-wolf-armor-{}-{}",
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
        for cx in 0..2 {
            w.chunk(cx, 0);
        }
        let (tx, _rx): (mpsc::Sender<Frame>, _) = mpsc::channel(16);
        let profile = Profile {
            uuid: 0xB0B,
            name: "Wolfy".to_owned(),
            properties: Vec::new(),
        };
        w.players
            .insert(OWNER, Player::new(profile, tx, [8.5, -60.0, 8.5]));
        w
    }

    fn give(w: &mut World, item: &str, count: i32) {
        let item = ItemInfo::id_of(item).expect("item");
        w.players.get_mut(&OWNER).unwrap().inventory.slots[SLOT] = Stack::new(item, count);
    }

    fn tamed_wolf(w: &mut World) -> i32 {
        let id = next_entity_id();
        let mut mob = Mob::new(MobKind::Wolf, [9.5, -60.0, 8.5], &mut w.rng);
        mob.owner = Some(0xB0B);
        mob.health = mob.max_health();
        w.mobs.insert(id, mob);
        id
    }

    #[test]
    fn armour_goes_on_absorbs_cracks_is_mended_and_comes_off() {
        let mut w = world();
        let id = tamed_wolf(&mut w);
        // A wild wolf cannot wear it.
        let wild = next_entity_id();
        let m = Mob::new(MobKind::Wolf, [10.5, -60.0, 8.5], &mut w.rng);
        w.mobs.insert(wild, m);
        give(&mut w, ARMOR, 1);
        w.use_on_wolf(OWNER, wild, SLOT, ARMOR);
        assert!(worn(&w.mobs[&wild]).is_empty());
        // Its owner puts it on.
        w.use_on_wolf(OWNER, id, SLOT, ARMOR);
        assert!(!worn(&w.mobs[&id]).is_empty());
        assert!(w.players[&OWNER].inventory.slots[SLOT].is_empty());
        // A hit is taken by the armour, not the wolf.
        w.hit_mob(id, 6.0, None, [0.0, 0.0], "minecraft:mob_attack");
        assert_eq!(w.mobs[&id].health, 40.0);
        assert_eq!(worn(&w.mobs[&id]).damage, 6);
        // Fire is taken too, and a second blow right after the first does nothing.
        w.hit_mob(id, 6.0, None, [0.0, 0.0], "minecraft:mob_attack");
        assert_eq!(worn(&w.mobs[&id]).damage, 6);
        let mut mob = w.mobs.remove(&id).unwrap();
        w.hurt_mob(id, &mut mob, 1.0, "minecraft:on_fire");
        assert_eq!((mob.health, worn(&mob).damage), (40.0, 7));
        w.mobs.insert(id, mob);
        // Magic goes through.
        w.hit_mob(id, 2.0, None, [0.0, 0.0], "minecraft:magic");
        assert_eq!(w.mobs[&id].health, 38.0);
        assert_eq!(worn(&w.mobs[&id]).damage, 7);
        // A scute mends 8 points.
        give(&mut w, "minecraft:armadillo_scute", 2);
        w.use_on_wolf(OWNER, id, SLOT, "minecraft:armadillo_scute");
        assert_eq!(worn(&w.mobs[&id]).damage, 0);
        assert_eq!(w.players[&OWNER].inventory.slots[SLOT].count, 1);
        // Saved in the body slot.
        let nbt = w.mobs[&id].to_nbt();
        let body = nbt.compound("equipment").and_then(|e| e.compound("body"));
        assert!(body.is_some());
        let back = Mob::read(&nbt, &mut w.rng).unwrap();
        assert!(!worn(&back).is_empty());
        // Shears take it off and drop it.
        give(&mut w, "minecraft:shears", 1);
        let items = w.items.len();
        w.use_on_wolf(OWNER, id, SLOT, "minecraft:shears");
        assert!(worn(&w.mobs[&id]).is_empty());
        assert_eq!(w.items.len(), items + 1);
    }

    #[test]
    fn armour_taken_off_a_loaded_wolf_does_not_come_back() {
        let mut w = world();
        let id = tamed_wolf(&mut w);
        give(&mut w, ARMOR, 1);
        w.use_on_wolf(OWNER, id, SLOT, ARMOR);
        let loaded = Mob::read(&w.mobs[&id].to_nbt(), &mut w.rng).unwrap();
        assert!(!worn(&loaded).is_empty());
        w.mobs.insert(id, loaded);
        give(&mut w, "minecraft:shears", 1);
        w.use_on_wolf(OWNER, id, SLOT, "minecraft:shears");
        assert!(worn(&w.mobs[&id]).is_empty());
        let back = Mob::read(&w.mobs[&id].to_nbt(), &mut w.rng).unwrap();
        assert!(worn(&back).is_empty());
    }

    #[test]
    fn a_big_hit_breaks_the_armour_whole() {
        let mut w = world();
        let id = tamed_wolf(&mut w);
        give(&mut w, ARMOR, 1);
        w.use_on_wolf(OWNER, id, SLOT, ARMOR);
        pet_mut(w.mobs.get_mut(&id).unwrap()).armor.damage = 50;
        w.hit_mob(id, 30.0, None, [0.0, 0.0], "minecraft:mob_attack");
        assert_eq!(w.mobs[&id].health, 40.0, "the whole hit was absorbed");
        assert!(worn(&w.mobs[&id]).is_empty(), "and the armour broke");
    }
}
