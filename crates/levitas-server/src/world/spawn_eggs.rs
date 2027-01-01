//! Spawn eggs, after the Minecraft Wiki's "Spawn Egg" page: on a block the mob comes out
//! beside it, on water in it, on a spawner it becomes what that spawns, and on a mob of
//! its own kind it makes a baby. An egg with the `entity_data` component makes that mob,
//! with that data.

use levitas_nbt::{Compound, Tag};
use levitas_registry::collision_boxes;

use super::breeding::BABY_AGE;
use super::mobs::{Mob, MobKind};
use super::spawners::Spawner;
use super::*;
use crate::blocks::fluid::fluid_at;
use crate::blocks::{offset, Dir};
use crate::components::full_id;

/// The mob an egg makes, and the data it brings for it. `None` if it is no egg.
fn inside(stack: &Stack) -> Option<(String, Compound)> {
    if stack.is_empty() {
        return None;
    }
    let own = stack.info()?.name.strip_suffix("_spawn_egg")?;
    let mut data = match stack.component("minecraft:entity_data") {
        Some(Tag::Compound(data)) => data,
        _ => Compound::new(),
    };
    let named = data.remove("id");
    let name = named.as_ref().and_then(Tag::as_str).map(full_id);
    Some((name.unwrap_or_else(|| own.to_owned()), data))
}

/// Whether mobs of this kind are ever babies.
fn has_babies(kind: MobKind) -> bool {
    use MobKind::*;
    super::jockeys::zombie_kin(kind)
        || super::horses::is_horse(kind)
        || matches!(
            kind,
            Cow | Pig
                | Sheep
                | Chicken
                | Mooshroom
                | Rabbit
                | Turtle
                | Ocelot
                | Strider
                | Squid
                | GlowSquid
                | Dolphin
                | Wolf
                | Cat
                | Fox
                | Camel
                | Goat
                | Panda
                | PolarBear
                | Bee
                | Hoglin
                | Axolotl
                | Armadillo
                | Sniffer
                | Villager
                | Piglin
                | Zoglin
                | HappyGhast
                | Nautilus
        )
}

impl World {
    /// Lets the mob of an egg out at `at`. Returns whether one came.
    pub(super) fn hatch_egg(&mut self, stack: &Stack, at: [f64; 3], by: Option<i32>) -> bool {
        let Some((name, data)) = inside(stack) else {
            return false;
        };
        if let (Some(kind), true) = (MobKind::from_name(&name), data.is_empty()) {
            let peaceful = crate::rules::difficulty() == crate::rules::Difficulty::Peaceful;
            if kind.is_monster() && peaceful {
                return false;
            }
            let cell = super::block_index::cell_of(at);
            let biome = self.biome_at(cell.x, cell.y, cell.z).unwrap_or_default();
            let mut mob = if kind == MobKind::Villager {
                super::villagers::summoned(at, biome, &mut self.rng)
            } else {
                super::natural_spawning::new_animal(self, kind, at, biome)
            };
            super::equipment::finalize_spawn(self, &mut mob);
            self.name_from_egg(&mut mob, stack);
            self.mobs.insert(next_entity_id(), mob);
        } else {
            let mut data = data;
            if let Some(name) = stack.component("minecraft:custom_name") {
                data.insert("CustomName", name);
            }
            if self.summon_entity(&name, at, Some(data)).is_err() {
                return false;
            }
        }
        super::vibrations::entity_placed(self, by, at);
        true
    }

    /// A named egg names its mob, which then stays.
    fn name_from_egg(&mut self, mob: &mut Mob, stack: &Stack) {
        if stack.name.is_some() {
            mob.name = stack.name;
            mob.persistent = true;
        }
    }

    /// One egg of a player's is used up.
    fn egg_used(&mut self, id: i32, slot: usize) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        let item = p.inventory.slots[slot].item;
        if p.survival() {
            p.inventory.take(slot, 1);
            let update = p.inventory.set_slot_packet(slot);
            self.send(id, update);
        }
        self.stat(id, levitas_registry::stat_type::USED, item, 1);
    }

    /// A player uses an egg on a block. Returns whether it was an egg.
    pub(super) fn egg_on_block(&mut self, id: i32, slot: usize, pos: BlockPos, face: Dir) -> bool {
        let Some(stack) = self.players.get(&id).map(|p| p.inventory.slots[slot]) else {
            return false;
        };
        let Some((name, _)) = inside(&stack) else {
            return false;
        };
        let clicked = self.block(pos);
        if clicked == block::SPAWNER {
            let Some(kind) = MobKind::from_name(&name) else {
                return false;
            };
            match self.block_entities.get_mut(&pos) {
                Some(BlockEntity::Spawner(s)) => s.mob = kind,
                _ => {
                    let spawner = BlockEntity::Spawner(Spawner::new(kind));
                    self.block_entities.insert(pos, spawner);
                }
            }
            self.show_block_entity(pos);
            super::vibrations::changed(self, Some(id), pos);
            self.egg_used(id, slot);
            return true;
        }
        // In a block without a body (grass, snow, water), else beside it.
        let cell = if collision_boxes(clicked).is_empty() {
            pos
        } else {
            offset(pos, face)
        };
        // On what is there to stand on: a slab is lower than a whole block.
        let top = |state: u16| {
            let tops = collision_boxes(state).iter().map(|b| f64::from(b[4]));
            tops.reduce(f64::max)
        };
        let here = top(self.block(cell));
        let under = (cell != pos && face == Dir::Up)
            .then(|| top(clicked))
            .flatten();
        let lift = here.or(under.map(|t| t - 1.0)).unwrap_or(0.0);
        let at = [
            f64::from(cell.x) + 0.5,
            f64::from(cell.y) + lift,
            f64::from(cell.z) + 0.5,
        ];
        if self.hatch_egg(&stack, at, Some(id)) {
            self.egg_used(id, slot);
        }
        true
    }

    /// A player uses an egg while looking at water or lava. Returns whether it was an egg.
    pub(super) fn egg_on_liquid(&mut self, id: i32, hand: i32) -> bool {
        let Some(p) = self.players.get(&id) else {
            return false;
        };
        let slot = p.hand_slot(hand);
        let stack = p.inventory.slots[slot];
        if inside(&stack).is_none() {
            return false;
        }
        let (eye, look, reach) = p.eye_ray();
        let Some((pos, _)) = self.ray_cast(eye, look, reach, true) else {
            return true;
        };
        // A block was clicked already (`egg_on_block`).
        if fluid_at(self.block(pos)).is_none_or(|f| !f.source) {
            return true;
        }
        let at = [pos.x, pos.y, pos.z].map(f64::from);
        if !self.is_off_limits(id, pos)
            && self.hatch_egg(&stack, [at[0] + 0.5, at[1], at[2] + 0.5], Some(id))
        {
            self.egg_used(id, slot);
        }
        true
    }

    /// A player uses an egg on a mob: a baby of it if that is the egg's kind. Returns
    /// whether it was an egg.
    pub(super) fn egg_on_mob(&mut self, id: i32, target: i32, slot: usize) -> bool {
        let Some(stack) = self.players.get(&id).map(|p| p.inventory.slots[slot]) else {
            return false;
        };
        let Some((name, _)) = inside(&stack) else {
            return false;
        };
        let wanted = MobKind::from_name(&name);
        let fits = |m: &Mob| Some(m.kind) == wanted && has_babies(m.kind);
        if !self.mobs.get(&target).is_some_and(fits) {
            return true;
        }
        let Some(mob) = self.mobs.take(target) else {
            return true;
        };
        let mut baby = self.offspring(mob.kind, mob.pos, &mob, &mob);
        self.mobs.put(target, mob);
        baby.age = BABY_AGE;
        self.name_from_egg(&mut baby, &stack);
        self.mobs.insert(next_entity_id(), baby);
        self.egg_used(id, slot);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::doings_tests::{hold, stack, state, world_with_player};
    use super::*;

    const UP: i32 = 1;

    fn kinds(w: &World) -> Vec<MobKind> {
        w.mobs.values().map(|m| m.kind).collect()
    }

    #[test]
    fn an_egg_lets_its_mob_out_on_top_of_the_block_clicked() {
        let (mut w, id, _frames) = world_with_player();
        w.players.get_mut(&id).unwrap().mode = 0;
        let egg = stack("minecraft:sheep_spawn_egg").with_count(2);
        let slot = hold(&mut w, id, egg);
        let ground = BlockPos::new(2, -61, 2);
        w.use_item_on(id, 0, ground, UP, [0.5, 1.0, 0.5], 1);
        assert_eq!(kinds(&w), [MobKind::Sheep]);
        let pos = w.mobs.values().next().unwrap().pos;
        assert_eq!(pos, [2.5, -60.0, 2.5]);
        assert_eq!(w.players[&id].inventory.slots[slot].count, 1, "one used up");
        // A slab is half as high.
        w.set_block(BlockPos::new(3, -60, 3), state("minecraft:stone_slab"));
        let slab = BlockPos::new(3, -60, 3);
        w.use_item_on(id, 0, slab, UP, [0.5, 0.5, 0.5], 2);
        assert!(w.mobs.values().any(|m| m.pos == [3.5, -59.5, 3.5]));
        assert!(w.players[&id].inventory.slots[slot].is_empty());
    }

    #[test]
    fn an_egg_on_its_own_kind_makes_a_baby() {
        let (mut w, id, _frames) = world_with_player();
        let mut cow = Mob::new(MobKind::Cow, [1.5, -60.0, 1.5], &mut w.rng);
        cow.variant = 2;
        let target = next_entity_id();
        w.mobs.insert(target, cow);
        hold(&mut w, id, stack("minecraft:cow_spawn_egg"));
        w.use_on_mob(id, target, 0);
        let baby = w.mobs.values().find(|m| m.age < 0).expect("a calf");
        assert_eq!((baby.kind, baby.variant), (MobKind::Cow, 2));
        // Another kind's does nothing, and creepers have no babies.
        hold(&mut w, id, stack("minecraft:pig_spawn_egg"));
        w.use_on_mob(id, target, 0);
        assert_eq!(w.mobs.len(), 2);
    }

    #[test]
    fn an_egg_changes_what_a_spawner_spawns() {
        let (mut w, id, _frames) = world_with_player();
        let pos = BlockPos::new(2, -60, 2);
        w.set_block(pos, block::SPAWNER);
        hold(&mut w, id, stack("minecraft:creeper_spawn_egg"));
        w.use_item_on(id, 0, pos, UP, [0.5; 3], 1);
        assert!(w.mobs.is_empty());
        let Some(BlockEntity::Spawner(s)) = w.block_entities.get(&pos) else {
            panic!("no spawner");
        };
        assert_eq!(s.mob, MobKind::Creeper);
    }

    #[test]
    fn an_egg_with_data_makes_what_it_says() {
        let (mut w, id, _frames) = world_with_player();
        let data = Compound::new()
            .with("id", "minecraft:sheep")
            .with("Color", 3i8)
            .with("Sheared", 1i8);
        let egg = stack("minecraft:cow_spawn_egg")
            .with_component("minecraft:entity_data", Some(Tag::Compound(data)));
        hold(&mut w, id, egg);
        w.use_item_on(id, 0, BlockPos::new(2, -61, 2), UP, [0.5, 1.0, 0.5], 1);
        let sheep = w.mobs.values().next().expect("a sheep");
        assert_eq!((sheep.kind, sheep.color), (MobKind::Sheep, 3));
        assert!(sheep.sheared);
    }

    #[test]
    fn every_egg_lets_out_something() {
        let (mut w, id, _frames) = world_with_player();
        let eggs: Vec<&str> = (0..)
            .map_while(ItemInfo::get)
            .map(|i| i.name)
            .filter(|n| n.ends_with("_spawn_egg"))
            .collect();
        assert!(eggs.len() > 80, "{}", eggs.len());
        for name in eggs.into_iter().filter(|n| !n.contains("ender_dragon")) {
            hold(&mut w, id, stack(name));
            let before = w.mobs.len();
            w.use_item_on(id, 0, BlockPos::new(2, -61, 2), UP, [0.5, 1.0, 0.5], 1);
            assert!(w.mobs.len() > before, "{name}");
        }
    }
}
