//! Hoppers and droppers, following the Minecraft Wiki, and what droppers and dispensers
//! have in common (`dispensing.rs` has what dispensers do with their items).
//!
//! A hopper that is not locked by power or cooling down moves one item every 8 ticks:
//! first out into the container it points at, then in from the container above it or,
//! with none there, from the items lying in it and in the block above. What may go where
//! is up to `stores.rs`. Droppers and dispensers fire one item from a random slot 4 ticks
//! after they get power: a dropper into the container in front or onto the ground.
//!
//! Hoppers are found through `block_index.rs`; one with nothing to do looks at two
//! blocks a tick.

use levitas_registry::{block_entity_type, is_full_cube};

use super::containers::BlockEntity;
use super::stores::Store;
use super::*;
use crate::blocks::{self, offset, prop, with_bool, Dir};

/// Ticks between two moves of a hopper, and the ticks an empty one waits after
/// something is put into it.
const HOPPER_COOLDOWN: u32 = 8;
pub(super) const SETTLE_TICKS: u32 = 7;
const DISPENSE_DELAY: u64 = 4;
pub(super) const LEVEL_EVENT_DISPENSE: i32 = 1000;
pub(super) const LEVEL_EVENT_DISPENSE_FAIL: i32 = 1001;
pub(super) const LEVEL_EVENT_SHOOT: i32 = 1002;
pub(super) const LEVEL_EVENT_SMOKE: i32 = 2000;
/// The bottom of a hopper's bowl.
const BOWL: f64 = 11.0 / 16.0;

/// The items lying about, by each block they reach into.
type ItemsByBlock = HashMap<BlockPos, Vec<i32>>;

/// Whether `slots` have room for one of `stack`.
fn fits(slots: &[Stack], stack: &Stack) -> bool {
    slots
        .iter()
        .any(|s| s.is_empty() || (s.same_kind(stack) && s.count < s.max_stack()))
}

impl World {
    pub(super) fn tick_hoppers(&mut self) {
        let hoppers = self.block_index.take_hoppers();
        if hoppers.is_empty() {
            return;
        }
        for pos in &hoppers {
            if let Some(BlockEntity::Chest(c)) = self.block_entities.get_mut(pos) {
                c.cooldown = c.cooldown.saturating_sub(1);
            }
        }
        let mut items = None;
        for &pos in &hoppers {
            self.tick_hopper(pos, &mut items);
        }
        self.block_index.give_back_hoppers(hoppers);
    }

    fn tick_hopper(&mut self, pos: BlockPos, items: &mut Option<ItemsByBlock>) {
        let Some(BlockEntity::Chest(c)) = self.block_entities.get(&pos) else {
            return;
        };
        if c.cooldown > 0 || !self.border.contains(pos.x, pos.z) {
            return;
        }
        let (Ok(slots), Some(state)) = (
            <[Stack; super::containers::HOPPER_SLOTS]>::try_from(&c.items[..]),
            self.loaded_block(pos),
        ) else {
            return;
        };
        if prop(state, "enabled") == Some("false") {
            return;
        }
        let mut moved = false;
        if slots.iter().any(|s| !s.is_empty()) {
            let facing = blocks::facing(state).unwrap_or(Dir::Down);
            if let Some(to) = self.store_at(offset(pos, facing)) {
                moved = self.push_one(pos, &slots, to, facing);
            }
        }
        let above = offset(pos, Dir::Up);
        moved |= match self.store_at(above) {
            Some(from) => self.pull_one(from, pos),
            None => self.hopper_collects(pos, above, items),
        };
        if moved {
            if let Some(BlockEntity::Chest(c)) = self.block_entities.get_mut(&pos) {
                c.cooldown = HOPPER_COOLDOWN;
            }
        }
    }

    /// Pushes one item, of the leftmost stack that `to` takes. Returns whether it did.
    fn push_one(&mut self, pos: BlockPos, slots: &[Stack], to: Store, facing: Dir) -> bool {
        for (slot, stack) in slots.iter().enumerate().filter(|(_, s)| !s.is_empty()) {
            if self
                .put(to, facing.opposite(), stack.with_count(1))
                .is_empty()
            {
                self.take_one(pos, slot);
                return true;
            }
        }
        false
    }

    /// Pulls one item out of the container above the hopper at `pos`.
    fn pull_one(&mut self, from: Store, pos: BlockPos) -> bool {
        let Some(BlockEntity::Chest(c)) = self.block_entities.get(&pos) else {
            return false;
        };
        let Ok(slots) = <[Stack; super::containers::HOPPER_SLOTS]>::try_from(&c.items[..]) else {
            return false;
        };
        match self.take_first(from, Dir::Down, |s| fits(&slots, s)) {
            Some(stack) => {
                self.put(Store::Block(pos), Dir::Up, stack);
                true
            }
            None => false,
        }
    }

    /// Collects the first item entity that lies in the hopper or in the block above,
    /// unless a full block there keeps out all but what lies in the bowl.
    fn hopper_collects(
        &mut self,
        pos: BlockPos,
        above: BlockPos,
        items: &mut Option<ItemsByBlock>,
    ) -> bool {
        if self.items.is_empty() {
            return false;
        }
        let map = items.get_or_insert_with(|| self.items_by_block());
        if map.is_empty() {
            return false;
        }
        let closed = self.loaded_block(above).is_some_and(|s| {
            is_full_cube(s) && !block_has_tag(s, "minecraft:does_not_block_hoppers")
        });
        let mut near: Vec<i32> = map.get(&pos).into_iter().flatten().copied().collect();
        near.retain(|id| {
            self.items
                .get(id)
                .is_some_and(|i| i.pos()[1] + items::SIZE > f64::from(pos.y) + BOWL)
        });
        if !closed {
            near.extend(map.get(&above).into_iter().flatten());
        }
        near.sort_unstable();
        near.dedup();
        for id in near {
            let Some(stack) = self.items.get(&id).map(|i| i.stack_ref()) else {
                continue;
            };
            let rest = self.put(Store::Block(pos), Dir::Up, stack);
            if rest.count == stack.count {
                continue;
            }
            if rest.is_empty() {
                self.items.remove(&id);
                self.broadcast(items::remove_entity(id), None);
            } else {
                self.set_item_stack(id, rest);
            }
            return true;
        }
        false
    }

    /// The items that are in hoppers' reach at all, by the blocks they touch.
    fn items_by_block(&self) -> ItemsByBlock {
        let mut map = ItemsByBlock::default();
        for (&id, item) in &self.items {
            let p = item.pos();
            let span = |v: f64, below: f64, above: f64| {
                (v - below).floor() as i32..=(v + above).floor() as i32
            };
            for x in span(p[0], items::HALF, items::HALF) {
                for z in span(p[2], items::HALF, items::HALF) {
                    for y in span(p[1], 0.0, items::SIZE) {
                        map.entry(BlockPos::new(x, y, z)).or_default().push(id);
                    }
                }
            }
        }
        map
    }

    /// Power locks a hopper; it opens again when the power goes.
    pub(super) fn react_hopper(&mut self, pos: BlockPos, state: u16) {
        let enabled = self.power_at(pos) == 0;
        if (prop(state, "enabled") == Some("true")) != enabled {
            self.set_block(pos, with_bool(state, "enabled", enabled));
        }
    }

    /// A dropper or dispenser fires when power arrives (at it or at the block above).
    pub(super) fn react_dispenser(&mut self, pos: BlockPos, state: u16) {
        let powered = self.power_at(pos) > 0 || self.power_at(offset(pos, Dir::Up)) > 0;
        let triggered = prop(state, "triggered") == Some("true");
        if powered && !triggered {
            let on = with_bool(state, "triggered", true);
            self.set_block(pos, on);
            // What comes while it is about to fire is ignored.
            if !self.is_scheduled(pos, on) {
                self.schedule(pos, on, DISPENSE_DELAY);
            }
        } else if !powered && triggered {
            self.set_block(pos, with_bool(state, "triggered", false));
        }
    }

    /// Fires one item from a dropper or dispenser.
    pub(super) fn dispense(&mut self, pos: BlockPos, state: u16) {
        let Some(BlockEntity::Chest(c)) = self.block_entities.get(&pos) else {
            return;
        };
        let full: Vec<usize> = (0..c.items.len())
            .filter(|&i| !c.items[i].is_empty())
            .collect();
        let dropper = c.kind == block_entity_type::DROPPER;
        let facing = blocks::facing(state).unwrap_or(Dir::North);
        if full.is_empty() {
            self.level_event(LEVEL_EVENT_DISPENSE_FAIL, pos, 0);
            return;
        }
        let slot = full[self.rng.below(full.len() as u32) as usize];
        let stack = c.items[slot];
        if !dropper {
            super::dispensing::dispense(self, pos, facing, slot, stack);
            return;
        }
        // Into a container without a sound; if that will not have it, nothing happens.
        if let Some(to) = self.store_at(offset(pos, facing)) {
            if self
                .put(to, facing.opposite(), stack.with_count(1))
                .is_empty()
            {
                self.take_one(pos, slot);
            }
            return;
        }
        self.shoot_out(pos, facing, slot, stack);
    }

    /// Drops one item out of the front of a dropper or dispenser.
    pub(super) fn shoot_out(&mut self, pos: BlockPos, facing: Dir, slot: usize, stack: Stack) {
        self.take_one(pos, slot);
        self.eject_item(pos, facing, stack.with_count(1));
        self.level_event(LEVEL_EVENT_DISPENSE, pos, 0);
        self.level_event(LEVEL_EVENT_SMOKE, pos, facing.face() as i32);
    }

    /// Throws a stack out of the front of the block at `pos`.
    pub(super) fn eject_item(&mut self, pos: BlockPos, facing: Dir, stack: Stack) {
        let step = facing.step().map(f64::from);
        let mut at = [0, 1, 2].map(|i| f64::from([pos.x, pos.y, pos.z][i]) + 0.5 + 0.7 * step[i]);
        // Its middle leaves the middle of the side.
        at[1] -= items::SIZE / 2.0;
        let speed = self.rng.f64() * 0.1 + 0.2;
        let mut vel = step.map(|v| v * speed);
        vel[1] += 0.2;
        for v in &mut vel {
            *v += (self.rng.f64() - 0.5) * 0.0172 * 6.0;
        }
        self.spawn_dropped(stack, at, vel);
    }

    pub(super) fn level_event(&mut self, event: i32, pos: BlockPos, data: i32) {
        self.broadcast(
            Writer::packet(clientbound::LEVEL_EVENT)
                .i32(event)
                .position(pos)
                .i32(data)
                .bool(false),
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-hoppers-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        let (mut world, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        world.chunk(0, 0);
        world
    }

    fn place(w: &mut World, pos: BlockPos, state: u16) {
        w.set_block(pos, state);
        if let Some(e) = BlockEntity::for_block(state) {
            w.block_entities.insert(pos, e);
        }
    }

    fn state(name: &str) -> u16 {
        BlockInfo::by_name(name).unwrap().default_state
    }

    fn count(w: &mut World, pos: BlockPos) -> i32 {
        w.block_entities
            .get_mut(&pos)
            .unwrap()
            .stacks_mut()
            .iter()
            .map(|s| s.count.max(0))
            .sum()
    }

    fn settle(w: &mut World, ticks: u64) {
        for _ in 0..ticks {
            w.tick += 1;
            w.tick_scheduled();
            w.tick_hoppers();
            w.tick_redstone();
        }
    }

    #[test]
    fn hoppers_move_items_from_chest_to_chest_and_pick_up_drops() {
        let mut w = world();
        let y = -60;
        let top = BlockPos::new(1, y + 1, 1);
        let hopper = BlockPos::new(1, y, 1);
        let bottom = BlockPos::new(2, y, 1);
        place(&mut w, top, state("minecraft:chest"));
        place(
            &mut w,
            hopper,
            crate::blocks::with(state("minecraft:hopper"), "facing", "east"),
        );
        place(&mut w, bottom, state("minecraft:chest"));
        let dirt = ItemInfo::id_of("minecraft:dirt").unwrap();
        w.block_entities.get_mut(&top).unwrap().stacks_mut()[0] = Stack::new(dirt, 3);
        settle(&mut w, 40);
        assert_eq!(count(&mut w, top), 0);
        assert_eq!(count(&mut w, bottom), 3);

        // With nothing above but an item on top, the hopper sucks it in.
        w.set_block(top, block::AIR);
        w.block_entities.remove(&top);
        w.spawn_dropped(
            Stack::new(dirt, 2),
            [1.5, f64::from(y) + 1.0, 1.5],
            [0.0; 3],
        );
        settle(&mut w, 40);
        assert!(w.items.is_empty());
        assert_eq!(count(&mut w, bottom), 5);

        // Power locks it.
        w.set_block(BlockPos::new(1, y, 0), state("minecraft:redstone_block"));
        settle(&mut w, 2);
        assert_eq!(prop(w.block(hopper), "enabled"), Some("false"));
    }

    #[test]
    fn hoppers_fill_composters_and_take_their_bone_meal() {
        let mut w = world();
        let y = -58;
        let feeder = BlockPos::new(1, y + 1, 1);
        let composter = BlockPos::new(1, y, 1);
        let catcher = BlockPos::new(1, y - 1, 1);
        place(&mut w, feeder, state("minecraft:hopper"));
        w.set_block(composter, state("minecraft:composter"));
        place(&mut w, catcher, state("minecraft:hopper"));
        let seeds = ItemInfo::id_of("minecraft:wheat_seeds").unwrap();
        w.block_entities.get_mut(&feeder).unwrap().stacks_mut()[0] = Stack::new(seeds, 64);
        settle(&mut w, 8 * 64 + 40);
        // Seeds went in until the composter filled, then the bone meal came out below.
        let bone_meal = ItemInfo::id_of("minecraft:bone_meal").unwrap();
        let caught = w.block_entities[&catcher]
            .stacks()
            .iter()
            .filter(|s| s.item == bone_meal)
            .map(|s| s.count)
            .sum::<i32>();
        assert!(caught >= 1, "no bone meal");
        assert!(count(&mut w, feeder) < 64);
        // A comparator reads the composter's level.
        let level: u8 = prop(w.block(composter), "level").unwrap().parse().unwrap();
        assert_eq!(w.container_signal(composter), Some(level));
    }

    #[test]
    fn droppers_fill_chests_and_dispensers_pour_water() {
        let mut w = world();
        let y = -60;
        let dropper = BlockPos::new(1, y, 1);
        place(
            &mut w,
            dropper,
            crate::blocks::with(state("minecraft:dropper"), "facing", "east"),
        );
        let chest = BlockPos::new(2, y, 1);
        place(&mut w, chest, state("minecraft:chest"));
        let dirt = ItemInfo::id_of("minecraft:dirt").unwrap();
        w.block_entities.get_mut(&dropper).unwrap().stacks_mut()[4] = Stack::new(dirt, 2);
        let button = BlockPos::new(0, y, 1);
        let lever = crate::blocks::with(
            crate::blocks::with(state("minecraft:lever"), "face", "wall"),
            "facing",
            "west",
        );
        w.set_block(button, with_bool(lever, "powered", true));
        settle(&mut w, 6);
        assert_eq!(count(&mut w, chest), 1);
        assert_eq!(count(&mut w, dropper), 1);

        let dispenser = BlockPos::new(1, y, 5);
        place(
            &mut w,
            dispenser,
            crate::blocks::with(state("minecraft:dispenser"), "facing", "east"),
        );
        let bucket = ItemInfo::id_of("minecraft:water_bucket").unwrap();
        w.block_entities.get_mut(&dispenser).unwrap().stacks_mut()[0] = Stack::new(bucket, 1);
        w.set_block(BlockPos::new(0, y, 5), with_bool(lever, "powered", true));
        settle(&mut w, 6);
        assert_eq!(
            crate::blocks::name(w.block(BlockPos::new(2, y, 5))),
            "minecraft:water"
        );
        let left = w.block_entities.get_mut(&dispenser).unwrap().stacks_mut()[0];
        assert_eq!(ItemInfo::get(left.item).unwrap().name, "minecraft:bucket");

        // A bucket of cod lets its cod out with the water.
        w.set_block(BlockPos::new(2, y, 5), block::AIR);
        let bucket = ItemInfo::id_of("minecraft:cod_bucket").unwrap();
        w.block_entities.get_mut(&dispenser).unwrap().stacks_mut()[0] = Stack::new(bucket, 1);
        let facing = w.block(dispenser);
        w.dispense(dispenser, facing);
        assert_eq!(
            crate::blocks::name(w.block(BlockPos::new(2, y, 5))),
            "minecraft:water"
        );
        assert!(w.mobs.values().any(|m| m.kind == super::mobs::MobKind::Cod));
    }
}
