//! What hoppers, droppers, dispensers and crafters can put items into and take them
//! from, following the Minecraft Wiki (Hopper, "Container interactions"; Dropper;
//! Composter; Brewing Stand; Furnace; Crafter): block containers with their rules about
//! sides and slots, both halves of a double chest as one, composters, and the chests of
//! minecarts and boats in the block looked at. A block container goes before a vehicle.

use std::ops::Range;

use levitas_registry::block_entity_type;

use super::boats::{BOAT_HEIGHT, BOAT_WIDTH};
use super::containers::BlockEntity;
use super::farming::COMPOSTER_READY;
use super::*;
use crate::blocks::{self, prop, with, Dir};
use crate::recipes::fuel_ticks;

/// Half the width of a minecart, and its height.
const CART_HALF: f64 = 0.49;
const CART_HEIGHT: f64 = 0.7;

/// Somewhere items go in and out of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Store {
    Block(BlockPos),
    /// Both halves of a chest, the one with the first 27 slots first.
    Double(BlockPos, BlockPos),
    Composter(BlockPos),
    /// The chest of a minecart or boat.
    Cart(i32),
    Boat(i32),
}

/// Whether hoppers have anything to do with a block entity.
fn holds_items(entity: &BlockEntity) -> bool {
    matches!(
        entity,
        BlockEntity::Chest(_)
            | BlockEntity::Furnace(_)
            | BlockEntity::Brewing(_)
            | BlockEntity::Pot(_)
            | BlockEntity::Crafter(_)
            | BlockEntity::Jukebox(_)
            | BlockEntity::Shelf(_)
    )
}

/// The slots of a block container that may take `stack` from the side `from`
/// (pointing from the container to where the item comes from).
fn in_slots(entity: &BlockEntity, from: Dir, stack: &Stack) -> Range<usize> {
    const NONE: Range<usize> = 0..0;
    let name = ItemInfo::get(stack.item).map_or("", |i| i.name);
    match entity {
        // Furnaces take what to cook from above and fuel from the sides and below.
        BlockEntity::Furnace(_) => match from {
            Dir::Up => 0..1,
            _ if fuel_ticks(stack.item) > 0 => 1..2,
            _ => NONE,
        },
        BlockEntity::Chest(c) => {
            if c.kind == block_entity_type::SHULKER_BOX && name.ends_with("shulker_box") {
                return NONE;
            }
            0..c.items.len()
        }
        // Brewing stands take ingredients from above, and fuel and bottles from the
        // sides and below.
        BlockEntity::Brewing(_) => match from {
            Dir::Up if crate::potions::is_ingredient(*stack) => {
                brewing::INGREDIENT..brewing::INGREDIENT + 1
            }
            Dir::Up => NONE,
            _ if name == "minecraft:blaze_powder" => brewing::FUEL..brewing::FUEL + 1,
            _ if crate::potions::is_potion(*stack) || name == "minecraft:glass_bottle" => {
                brewing::BOTTLES
            }
            _ => NONE,
        },
        // A decorated pot is one slot that hoppers fill and empty.
        BlockEntity::Pot(_) => 0..1,
        BlockEntity::Crafter(c) => c.insert_slot(stack).map_or(NONE, |s| s..s + 1),
        // An empty jukebox takes a disc.
        BlockEntity::Jukebox(_) if name.starts_with("minecraft:music_disc_") => 0..1,
        BlockEntity::Shelf(s) if !s.holds_books() || super::shelves::is_book(stack) => {
            0..s.items.len()
        }
        _ => NONE,
    }
}

/// How many of `stack` a slot holds at most.
fn room(entity: &BlockEntity, slot: usize, stack: &Stack) -> i32 {
    match entity {
        BlockEntity::Brewing(_) if brewing::BOTTLES.contains(&slot) => 1,
        BlockEntity::Jukebox(_) => 1,
        BlockEntity::Shelf(s) if s.holds_books() => 1,
        _ => stack.max_stack(),
    }
}

/// Whether a stack may leave this slot of a block container towards `to`.
fn may_leave(entity: &BlockEntity, slot: usize, stack: &Stack, to: Dir) -> bool {
    match entity {
        // Below a furnace: what it made, and the bucket its lava left.
        BlockEntity::Furnace(_) => {
            to == Dir::Down
                && (slot == 2
                    || (slot == 1
                        && ItemInfo::get(stack.item).is_some_and(|i| {
                            matches!(i.name, "minecraft:bucket" | "minecraft:water_bucket")
                        })))
        }
        // The bottles, finished or not.
        BlockEntity::Brewing(_) => brewing::BOTTLES.contains(&slot),
        // A disc comes out once its song is over.
        BlockEntity::Jukebox(j) => j.done(),
        _ => true,
    }
}

/// Puts what fits of `stack` into a run of slots, the leftmost that takes it first.
/// Returns what is left; `changed` gets the slots that took some.
fn fill(
    items: &mut [Stack],
    slots: Range<usize>,
    room: i32,
    mut stack: Stack,
    changed: &mut Vec<usize>,
) -> Stack {
    for i in slots {
        if stack.is_empty() {
            break;
        }
        let there = items[i];
        let have = if there.is_empty() {
            0
        } else if there.same_kind(&stack) {
            there.count
        } else {
            continue;
        };
        let moved = (room - have).min(stack.count);
        if moved > 0 {
            items[i] = stack.with_count(have + moved);
            stack = stack.with_count(stack.count - moved);
            changed.push(i);
        }
    }
    stack
}

impl World {
    /// What takes or gives items at `pos`, if anything.
    pub(super) fn store_at(&self, pos: BlockPos) -> Option<Store> {
        if let Some(entity) = self.block_entities.get(&pos) {
            if holds_items(entity) {
                if !matches!(entity, BlockEntity::Chest(_)) {
                    return Some(Store::Block(pos));
                }
                let state = self.loaded_block(pos)?;
                let other = blocks::chest_partner(state, pos).filter(|q| {
                    matches!(self.block_entities.get(q), Some(BlockEntity::Chest(_)))
                        && self
                            .loaded_block(*q)
                            .is_some_and(|s| blocks::chest_partner(s, *q) == Some(pos))
                });
                return Some(match other {
                    Some(q) if prop(state, "type") == Some("right") => Store::Double(pos, q),
                    Some(q) => Store::Double(q, pos),
                    None => Store::Block(pos),
                });
            }
        }
        if self
            .loaded_block(pos)
            .is_some_and(|s| blocks::name(s) == "minecraft:composter")
        {
            return Some(Store::Composter(pos));
        }
        self.vehicle_store(pos)
    }

    /// The minecart or boat with a chest that reaches into the block at `pos`.
    fn vehicle_store(&self, pos: BlockPos) -> Option<Store> {
        let meets = |at: [f64; 3], half: f64, height: f64| {
            let low = [pos.x, pos.y, pos.z].map(f64::from);
            at[0] + half > low[0]
                && at[0] - half < low[0] + 1.0
                && at[1] + height > low[1]
                && at[1] < low[1] + 1.0
                && at[2] + half > low[2]
                && at[2] - half < low[2] + 1.0
        };
        let cart = self
            .carts
            .iter()
            .filter(|(_, c)| c.chest.is_some() && meets(c.pos, CART_HALF, CART_HEIGHT))
            .map(|(&id, _)| id)
            .min();
        if let Some(id) = cart {
            return Some(Store::Cart(id));
        }
        self.boats
            .iter()
            .filter(|(_, b)| b.chest.is_some() && meets(b.pos, BOAT_WIDTH / 2.0, BOAT_HEIGHT))
            .map(|(&id, _)| id)
            .min()
            .map(Store::Boat)
    }

    /// Puts as much of `stack` as fits into the container at `pos`, entering from the
    /// side `from`. Returns what is left.
    pub(super) fn insert_stack(&mut self, pos: BlockPos, from: Dir, stack: Stack) -> Stack {
        match self.store_at(pos) {
            Some(store) => self.put(store, from, stack),
            None => stack,
        }
    }

    /// Puts as much of `stack` as fits into `store`. Returns what is left.
    pub(super) fn put(&mut self, store: Store, from: Dir, stack: Stack) -> Stack {
        match store {
            Store::Block(pos) => self.put_in_block(pos, from, stack),
            Store::Double(first, second) => {
                let rest = self.put_in_block(first, from, stack);
                if rest.is_empty() {
                    return rest;
                }
                self.put_in_block(second, from, rest)
            }
            Store::Composter(pos) => {
                let mut rest = stack;
                while from == Dir::Up && !rest.is_empty() && self.feed_composter(pos, rest.item) {
                    rest = rest.with_count(rest.count - 1);
                }
                rest
            }
            Store::Cart(id) | Store::Boat(id) => {
                let mut changed = Vec::new();
                let Some(items) = self.vehicle_chest(id) else {
                    return stack;
                };
                let all = 0..items.len();
                let rest = fill(items, all, stack.max_stack(), stack, &mut changed);
                self.vehicle_chest_changed(id, &changed);
                rest
            }
        }
    }

    fn put_in_block(&mut self, pos: BlockPos, from: Dir, stack: Stack) -> Stack {
        let Some(entity) = self.block_entities.get_mut(&pos) else {
            return stack;
        };
        let mut changed = Vec::new();
        let mut rest = stack;
        // A crafter spreads what it gets, so each item looks for its own slot.
        let one_by_one = matches!(entity, BlockEntity::Crafter(_));
        // An item put into an empty hopper stays for seven ticks.
        let settles = matches!(entity, BlockEntity::Chest(c)
            if c.kind == block_entity_type::HOPPER && c.items.iter().all(|s| s.is_empty()));
        while !rest.is_empty() {
            let slots = in_slots(entity, from, &rest);
            let most = if slots.is_empty() {
                break;
            } else {
                room(entity, slots.start, &rest)
            };
            let part = if one_by_one { rest.with_count(1) } else { rest };
            // Shelves add to a matching stack before they use a free slot.
            let mut part_left = part;
            if matches!(entity, BlockEntity::Shelf(_)) {
                for i in slots.clone() {
                    if !entity.stacks()[i].is_empty() {
                        let items = entity.stacks_mut();
                        part_left = fill(items, i..i + 1, most, part_left, &mut changed);
                    }
                }
            }
            let left = fill(entity.stacks_mut(), slots, most, part_left, &mut changed);
            rest = rest.with_count(rest.count - (part.count - left.count.max(0)));
            if !one_by_one || !left.is_empty() {
                break;
            }
        }
        if changed.is_empty() {
            return stack;
        }
        if let (true, BlockEntity::Chest(c)) = (settles, &mut *entity) {
            c.cooldown = super::hoppers::SETTLE_TICKS;
        }
        if let BlockEntity::Jukebox(_) = entity {
            self.disc_put_in(pos, stack.with_count(1));
        }
        changed.sort_unstable();
        changed.dedup();
        self.container_changed(pos, &changed);
        rest
    }

    /// Takes one item towards `to`: the first in `store` that `wanted` will have.
    pub(super) fn take_first(
        &mut self,
        store: Store,
        to: Dir,
        wanted: impl Fn(&Stack) -> bool,
    ) -> Option<Stack> {
        match store {
            Store::Block(pos) => self.take_from_block(pos, to, &wanted),
            Store::Double(first, second) => self
                .take_from_block(first, to, &wanted)
                .or_else(|| self.take_from_block(second, to, &wanted)),
            Store::Composter(pos) => {
                let state = self.loaded_block(pos)?;
                let ready = COMPOSTER_READY.to_string();
                let bone_meal = Stack::new(ItemInfo::id_of("minecraft:bone_meal")?, 1);
                if to != Dir::Down
                    || prop(state, "level") != Some(ready.as_str())
                    || !wanted(&bone_meal)
                {
                    return None;
                }
                self.set_block_updating(pos, with(state, "level", "0"));
                self.play_sound("minecraft:block.composter.empty", pos, None);
                Some(bone_meal)
            }
            Store::Cart(id) | Store::Boat(id) => {
                let items = self.vehicle_chest(id)?;
                let slot = items.iter().position(|s| !s.is_empty() && wanted(s))?;
                let s = items[slot];
                items[slot] = s.with_count(s.count - 1);
                self.vehicle_chest_changed(id, &[slot]);
                Some(s.with_count(1))
            }
        }
    }

    fn take_from_block(
        &mut self,
        pos: BlockPos,
        to: Dir,
        wanted: &impl Fn(&Stack) -> bool,
    ) -> Option<Stack> {
        let entity = self.block_entities.get(&pos)?;
        let slot = entity
            .stacks()
            .iter()
            .enumerate()
            .position(|(i, s)| !s.is_empty() && may_leave(entity, i, s, to) && wanted(s))?;
        Some(self.take_one(pos, slot))
    }

    /// Takes one item out of a slot of the block container at `pos`.
    pub(super) fn take_one(&mut self, pos: BlockPos, slot: usize) -> Stack {
        let Some(entity) = self.block_entities.get_mut(&pos) else {
            return Stack::EMPTY;
        };
        let s = entity.stacks()[slot];
        if s.is_empty() {
            return Stack::EMPTY;
        }
        entity.stacks_mut()[slot] = s.with_count(s.count - 1);
        if let BlockEntity::Jukebox(_) = entity {
            self.disc_taken_out(pos);
        }
        self.container_changed(pos, &[slot]);
        s.with_count(1)
    }

    /// Saves, shows and tells comparators about changed container slots.
    pub(super) fn container_changed(&mut self, pos: BlockPos, slots: &[usize]) {
        self.dirty.insert(pos.chunk());
        self.redstone_dirty.push(pos);
        self.notify_viewers(pos, slots, None);
        self.shelf_changed(pos, slots);
    }

    fn vehicle_chest(&mut self, id: i32) -> Option<&mut [Stack]> {
        let chest = match self.carts.get_mut(&id) {
            Some(c) => c.chest.as_deref_mut(),
            None => self.boats.get_mut(&id)?.chest.as_deref_mut(),
        };
        chest
    }

    /// Shows players looking into a minecart or boat that slots changed.
    pub(super) fn vehicle_chest_changed(&mut self, id: i32, slots: &[usize]) {
        let looking: Vec<(i32, i32)> = self
            .players
            .iter()
            .filter_map(|(&p, player)| {
                let open = player.open.as_ref()?;
                matches!(open.view, super::containers::View::CartChest(c, _) if c == id)
                    .then_some((p, open.window))
            })
            .collect();
        if looking.is_empty() {
            return;
        }
        let Some(items) = self.vehicle_chest(id).map(|c| c.to_vec()) else {
            return;
        };
        for (player, window) in looking {
            let Some(p) = self.players.get_mut(&player) else {
                continue;
            };
            let updates: Vec<Writer> = slots
                .iter()
                .map(|&s| p.inventory.window_slot_packet(window, s, items[s]))
                .collect();
            for update in updates {
                self.send(player, update);
            }
        }
    }
}
