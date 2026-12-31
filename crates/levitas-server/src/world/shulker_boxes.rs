//! Shulker boxes, following the Minecraft Wiki: 27 slots that stay in the box when it is
//! broken (by whatever breaks it) and come back when it is placed again. The contents are
//! the item's `minecraft:container` component, kept among the components Levitas does not
//! read itself (`item_extras.rs`). A box takes no other box, and does not open against a
//! block its lid would hit.

use levitas_nbt::{Compound, Tag};
use levitas_registry::block_entity_type;

use super::containers::{BlockEntity, Chest};
use super::*;
use crate::blocks::{self, offset, with, Dir};

const CONTAINER: &str = "minecraft:container";

/// What a box (or another named container) that was just broken leaves for the item its
/// loot table drops: its contents and name.
pub struct Broken {
    pos: BlockPos,
    kind: i32,
    name: Option<&'static str>,
    contents: Option<crate::item_extras::Extra>,
}

/// The stacks in a shulker box item, with their slots.
pub(super) fn contents(stack: &Stack) -> Vec<(usize, Stack)> {
    let Some(extra) = stack.extra.map(crate::item_extras::Extra::saved) else {
        return Vec::new();
    };
    extra
        .list(CONTAINER)
        .into_iter()
        .flatten()
        .filter_map(Tag::as_compound)
        .filter_map(|c| {
            let slot = usize::try_from(c.int("slot")?).ok()?;
            Some((slot, Stack::from_nbt(c.compound("item")?)))
        })
        .collect()
}

/// The component handle that holds `items`, or `None` when they are all empty.
fn pack(items: &[Stack]) -> Option<crate::item_extras::Extra> {
    let list: Vec<Tag> = items
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.is_empty())
        .map(|(slot, s)| {
            Tag::Compound(
                Compound::new()
                    .with("slot", slot as i32)
                    .with("item", s.to_nbt()),
            )
        })
        .collect();
    if list.is_empty() {
        return None;
    }
    crate::item_extras::unknown_of(&Compound::new().with(CONTAINER, list))
}

/// Puts what a placed item held, and its name, into the new block entity.
pub(super) fn fill_from_item(entity: &mut BlockEntity, stack: &Stack) {
    let BlockEntity::Chest(c) = entity else {
        return;
    };
    c.name = stack.name;
    if c.kind == block_entity_type::SHULKER_BOX {
        for (slot, s) in contents(stack) {
            if let Some(there) = c.items.get_mut(slot) {
                *there = s;
            }
        }
    }
}

/// A container at `pos` is gone: takes what stays with its item out of it.
pub(super) fn broken(pos: BlockPos, chest: &mut Chest) -> Option<Broken> {
    let boxed = chest.kind == block_entity_type::SHULKER_BOX;
    let contents = if boxed { pack(&chest.items) } else { None };
    // (Should the store of components be full, the items fall out instead.)
    if contents.is_some() {
        chest.items.fill(Stack::EMPTY);
    }
    (chest.name.is_some() || contents.is_some()).then_some(Broken {
        pos,
        kind: chest.kind,
        name: chest.name,
        contents,
    })
}

impl World {
    /// Gives the item that drops for a container just broken its contents and name.
    pub(super) fn keep_contents(&mut self, pos: BlockPos, stack: &mut Stack) {
        let fits = self.broken.as_ref().is_some_and(|b| {
            b.pos == pos
                && stack
                    .info()
                    .and_then(|i| BlockEntity::for_block(i.block))
                    .is_some_and(|e| e.type_id() == b.kind)
        });
        if fits {
            if let Some(b) = self.broken.take() {
                stack.name = b.name;
                stack.extra = b.contents;
            }
        }
    }

    /// A box in item form was destroyed at `at`: what was in it falls out, for each of a
    /// pile.
    pub(super) fn spill_box(&mut self, stack: &Stack, at: [f64; 3]) {
        for _ in 0..stack.count.clamp(0, 99) {
            self.spill_one(stack, at);
        }
    }

    fn spill_one(&mut self, stack: &Stack, at: [f64; 3]) {
        if crate::bundles::is_bundle(stack) {
            for s in crate::bundles::contents(stack) {
                self.scatter_item(at, s);
            }
            return;
        }
        if stack
            .info()
            .is_none_or(|i| !levitas_registry::item_has_tag(i.name, "minecraft:shulker_boxes"))
        {
            return;
        }
        for (_, s) in contents(stack) {
            self.scatter_item(at, s);
        }
    }

    /// Using a bundle throws out what was put in last. Returns whether one is held.
    pub(super) fn empty_bundle(&mut self, id: i32, hand: i32) -> bool {
        let Some(p) = self.players.get_mut(&id) else {
            return false;
        };
        let slot = p.hand_slot(hand);
        if !p.alive || !crate::bundles::is_bundle(&p.inventory.slots[slot]) {
            return false;
        }
        let Some(out) = crate::bundles::take(&mut p.inventory.slots[slot], None) else {
            return true;
        };
        let (bundle, at) = (p.inventory.slots[slot], p.pos);
        let update = p.inventory.set_slot_packet(slot);
        self.send(id, update);
        self.throw_from_player(id, out);
        let sound = "minecraft:item.bundle.drop_contents";
        self.play_sound_at(sound, at, 0.8, 0.8, Some(id));
        self.stat(id, levitas_registry::stat_type::USED, bundle.item, 1);
        true
    }

    /// In creative mode nothing drops, except a box with something in it.
    pub(super) fn drop_full_box(&mut self, pos: BlockPos, state: u16) {
        let full = self
            .broken
            .as_ref()
            .is_some_and(|b| b.pos == pos && b.contents.is_some());
        if let Some(item) = ItemInfo::id_of(blocks::name(state)).filter(|_| full) {
            self.drop_at_block(pos, Stack::new(item, 1));
        }
    }

    /// Whether the lid of the box at `pos` has the half block it needs to open.
    pub(super) fn box_can_open(&self, pos: BlockPos, state: u16) -> bool {
        let up = blocks::facing(state).unwrap_or(Dir::Up);
        let Some(over) = self.loaded_block(offset(pos, up)) else {
            return false;
        };
        let step = up.step();
        !levitas_registry::collision_boxes(over).iter().any(|b| {
            (0..3).any(|i| match step[i] {
                1 => b[i] < 0.5,
                -1 => b[i + 3] > 0.5,
                _ => false,
            })
        })
    }

    /// A dispenser places a box in the block at `pos`, opening towards `up`.
    pub(super) fn place_shulker_box(&mut self, pos: BlockPos, up: Dir, stack: Stack) -> bool {
        let Some(info) = stack.info().filter(|i| i.block != block::AIR) else {
            return false;
        };
        let state = with(info.block, "facing", up.name());
        let Some(mut entity) = BlockEntity::for_block(state) else {
            return false;
        };
        fill_from_item(&mut entity, &stack);
        self.set_block_updating(pos, state);
        self.block_entities.insert(pos, entity);
        self.dirty.insert(pos.chunk());
        self.redstone_dirty.push(pos);
        super::vibrations::block_placed(self, 0, pos, state);
        true
    }
}
