//! Shelves and chiseled bookshelves, following the Minecraft Wiki.
//!
//! A chiseled bookshelf holds one book in each of its six slots: using a book on an empty
//! slot of its front puts it in, using a full slot takes the book out. A comparator reads
//! the slot (1 to 6) that was last touched, by a player or a hopper.
//!
//! A shelf shows three stacks. Using a slot swaps it with the main hand. While powered it
//! joins up to two powered shelves beside it that face the same way (those on the left
//! first), and using any of them swaps all their slots with the right end of the hotbar.
//! A comparator reads the filled slots as 1, 2 and 4 added up.

use levitas_world::hash::HashSet;

use levitas_nbt::Compound;
use levitas_registry::{block_entity_type, item_has_tag};

use super::containers::BlockEntity;
use super::*;
use crate::blocks::{self, prop, with, with_bool, Dir};

pub(super) const BOOKS: usize = 6;
const SHELF_SLOTS: usize = 3;
/// How many shelves join at most.
const CHAIN: usize = 3;
/// How far a row of powered shelves is followed.
const LONGEST_ROW: i32 = 64;

/// The block entity of a shelf (three slots) or a chiseled bookshelf (six).
pub struct Shelf {
    pub items: Box<[Stack]>,
    /// The bookshelf slot last touched.
    last: Option<usize>,
    /// Shelves: whether items sit low in it. Only commands set this.
    low: bool,
    pub(super) viewers: HashSet<i32>,
}

impl Shelf {
    pub fn for_block(name: &str) -> Option<Shelf> {
        let slots = match name {
            "minecraft:chiseled_bookshelf" => BOOKS,
            _ if name.ends_with("_shelf") => SHELF_SLOTS,
            _ => return None,
        };
        Some(Shelf {
            items: vec![Stack::EMPTY; slots].into_boxed_slice(),
            last: None,
            low: false,
            viewers: HashSet::default(),
        })
    }

    pub fn holds_books(&self) -> bool {
        self.items.len() == BOOKS
    }

    pub fn id(&self) -> &'static str {
        if self.holds_books() {
            "minecraft:chiseled_bookshelf"
        } else {
            "minecraft:shelf"
        }
    }

    pub fn type_id(&self) -> i32 {
        if self.holds_books() {
            block_entity_type::CHISELED_BOOKSHELF
        } else {
            block_entity_type::SHELF
        }
    }

    pub fn write_nbt(&self, nbt: &mut Compound) {
        if self.holds_books() {
            let last = self.last.map_or(-1, |s| s as i32);
            nbt.insert("last_interacted_slot", last);
        } else {
            nbt.insert("align_items_to_bottom", self.low);
        }
    }

    pub fn read_nbt(&mut self, nbt: &Compound) {
        self.last = nbt
            .int("last_interacted_slot")
            .and_then(|s| usize::try_from(s).ok())
            .filter(|&s| s < BOOKS);
        self.low = nbt.int("align_items_to_bottom").unwrap_or(0) != 0;
    }

    /// What clients draw on a shelf (a bookshelf's books are in its block state).
    pub fn network_data(&self) -> Option<Compound> {
        (!self.holds_books()).then(|| {
            Compound::new()
                .with(
                    "Items",
                    crate::inventory::items_to_nbt(self.items.iter().copied().enumerate()),
                )
                .with("align_items_to_bottom", self.low)
        })
    }

    /// What a comparator reads.
    pub fn signal(&self) -> u8 {
        if self.holds_books() {
            return self.last.map_or(0, |s| s as u8 + 1);
        }
        (0..SHELF_SLOTS)
            .filter(|&i| !self.items[i].is_empty())
            .map(|i| 1 << i)
            .sum()
    }
}

/// Whether a chiseled bookshelf holds the item.
pub(super) fn is_book(stack: &Stack) -> bool {
    stack
        .info()
        .is_some_and(|i| item_has_tag(i.name, "minecraft:bookshelf_books"))
}

pub(super) fn is_shelf(state: u16) -> bool {
    block_has_tag(state, "minecraft:wooden_shelves")
}

/// How far right (0 to 1) of the front of a block facing `front` a click fell.
fn across(front: Dir, cursor: [f32; 3]) -> f32 {
    match front {
        Dir::North => 1.0 - cursor[0],
        Dir::South => cursor[0],
        Dir::West => cursor[2],
        _ => 1.0 - cursor[2],
    }
}

/// The direction to the left of someone looking at the front of a block facing `front`.
fn left_of(front: Dir) -> Dir {
    match front {
        Dir::North => Dir::East,
        Dir::East => Dir::South,
        Dir::South => Dir::West,
        _ => Dir::North,
    }
}

impl World {
    /// A player uses a shelf or chiseled bookshelf. Returns whether that did something.
    pub(super) fn use_shelf(
        &mut self,
        id: i32,
        slot: usize,
        pos: BlockPos,
        state: u16,
        face: Dir,
        cursor: [f32; 3],
    ) -> bool {
        let books = blocks::name(state) == "minecraft:chiseled_bookshelf";
        if !(books || is_shelf(state)) || blocks::facing(state) != Some(face) {
            return false;
        }
        if let Some(entity) = BlockEntity::for_block(state) {
            self.block_entities.or_insert_with(pos, || entity);
        }
        let column = ((across(face, cursor) * 3.0) as usize).min(2);
        if !books {
            if prop(state, "powered") == Some("true") {
                self.swap_hotbar(id, pos, state);
                return true;
            }
            return self.swap_with_shelf(id, slot, pos, column);
        }
        let at = column + if cursor[1] < 0.5 { 3 } else { 0 };
        let Some(BlockEntity::Shelf(shelf)) = self.block_entities.get_mut(&pos) else {
            return false;
        };
        let Some(p) = self.players.get_mut(&id) else {
            return false;
        };
        let there = shelf.items[at];
        let held = p.inventory.slots[slot];
        let (book, sound) = if there.is_empty() {
            if held.is_empty() || !is_book(&held) {
                return false;
            }
            shelf.items[at] = held.with_count(1);
            if p.survival() {
                p.inventory.take(slot, 1);
            }
            (held, "insert")
        } else {
            shelf.items[at] = Stack::EMPTY;
            (there, "pickup")
        };
        let mut left = 0;
        let mut updates = Vec::new();
        if sound == "pickup" {
            // Into the hand if that is free, or wherever there is room.
            if held.is_empty() {
                p.inventory.slots[slot] = there;
            } else {
                let (changed, over) = p.inventory.add(there);
                left = over;
                updates.extend(changed.into_iter().map(|s| p.inventory.set_slot_packet(s)));
            }
        }
        updates.push(p.inventory.set_slot_packet(slot));
        for update in updates {
            self.send(id, update);
        }
        if left > 0 {
            self.throw_from_player(id, there.with_count(left));
        }
        let kind = if book.is_named("minecraft:enchanted_book") {
            ".enchanted"
        } else {
            ""
        };
        let sound = format!("minecraft:block.chiseled_bookshelf.{sound}{kind}");
        self.play_sound(&sound, pos, None);
        self.container_changed(pos, &[at]);
        true
    }

    fn swap_with_shelf(&mut self, id: i32, slot: usize, pos: BlockPos, at: usize) -> bool {
        let Some(BlockEntity::Shelf(shelf)) = self.block_entities.get_mut(&pos) else {
            return false;
        };
        let Some(p) = self.players.get_mut(&id) else {
            return false;
        };
        let (held, there) = (p.inventory.slots[slot], shelf.items[at]);
        if held.is_empty() && there.is_empty() {
            return false;
        }
        shelf.items[at] = held;
        // A creative player puts up copies.
        if p.survival() || !there.is_empty() {
            p.inventory.slots[slot] = there;
        }
        let update = p.inventory.set_slot_packet(slot);
        self.send(id, update);
        let sound = match (held.is_empty(), there.is_empty()) {
            (false, true) => "minecraft:block.shelf.place_item",
            (true, _) => "minecraft:block.shelf.take_item",
            _ => "minecraft:block.shelf.single_swap",
        };
        self.play_sound(sound, pos, None);
        self.container_changed(pos, &[at]);
        true
    }

    /// Swaps all that joined powered shelves hold with the right end of the hotbar.
    fn swap_hotbar(&mut self, id: i32, pos: BlockPos, state: u16) {
        let shelves = self.chain_of(pos, state);
        let mut hotbar = HOTBAR + 9 - SHELF_SLOTS * shelves.len();
        for &q in &shelves {
            if let Some(entity) = BlockEntity::for_block(self.block(q)) {
                self.block_entities.or_insert_with(q, || entity);
            }
            if let (Some(BlockEntity::Shelf(shelf)), Some(p)) =
                (self.block_entities.get_mut(&q), self.players.get_mut(&id))
            {
                for s in shelf.items.iter_mut() {
                    std::mem::swap(s, &mut p.inventory.slots[hotbar]);
                    hotbar += 1;
                }
            }
            self.container_changed(q, &[]);
        }
        if let Some(p) = self.players.get_mut(&id) {
            let content = p.inventory.content_packet();
            self.send(id, content);
        }
        self.play_sound("minecraft:block.shelf.multi_swap", pos, None);
    }

    /// The joined shelves `pos` is one of, from left to right.
    fn chain_of(&self, pos: BlockPos, state: u16) -> Vec<BlockPos> {
        let left = left_of(blocks::facing(state).unwrap_or(Dir::North));
        // Only shelves that really belong to the row: commands can put down any state.
        let part = |q: BlockPos| {
            self.loaded_block(q).filter(|&s| {
                is_shelf(s)
                    && prop(s, "powered") == Some("true")
                    && blocks::facing(s) == blocks::facing(state)
            })
        };
        let chain = |q: BlockPos| part(q).and_then(|s| prop(s, "side_chain"));
        let back = match chain(pos) {
            Some("left") => 0,
            Some("center") => 1,
            Some("right") if chain(block_index::step_by(pos, left, 1)) == Some("center") => 2,
            Some("right") => 1,
            _ => return vec![pos],
        };
        let first = block_index::step_by(pos, left, back);
        let mut all = vec![first];
        while all.len() < CHAIN && chain(all[all.len() - 1]) != Some("right") {
            all.push(block_index::step_by(
                first,
                left.opposite(),
                all.len() as i32,
            ));
        }
        all.retain(|&q| part(q).is_some());
        all
    }

    /// A shelf's power or a neighbour of it changed.
    pub(super) fn react_shelf(&mut self, pos: BlockPos, state: u16) {
        let powered = self.power_at(pos) > 0;
        if (prop(state, "powered") == Some("true")) != powered {
            let new = with(
                with_bool(state, "powered", powered),
                "side_chain",
                "unconnected",
            );
            self.set_block(pos, new);
            let sound = if powered { "activate" } else { "deactivate" };
            self.play_sound(&format!("minecraft:block.shelf.{sound}"), pos, None);
        }
        let Some(front) = blocks::facing(state) else {
            return;
        };
        for step in [0, 1, -1] {
            self.join_row(block_index::step_by(pos, left_of(front), step), front);
        }
    }

    /// Joins the row of powered shelves through `pos` by threes, from the left.
    fn join_row(&mut self, pos: BlockPos, front: Dir) {
        let left = left_of(front);
        let powered = |w: &World, q: BlockPos| {
            w.loaded_block(q).filter(|&s| {
                is_shelf(s)
                    && prop(s, "powered") == Some("true")
                    && blocks::facing(s) == Some(front)
            })
        };
        if powered(self, pos).is_none() {
            return;
        }
        let mut first = pos;
        for _ in 0..LONGEST_ROW {
            let next = block_index::step_by(first, left, 1);
            if powered(self, next).is_none() {
                break;
            }
            first = next;
        }
        let row: Vec<(BlockPos, u16)> = (0..2 * LONGEST_ROW)
            .map(|i| block_index::step_by(first, left.opposite(), i))
            .map_while(|q| powered(self, q).map(|s| (q, s)))
            .collect();
        for group in row.chunks(CHAIN) {
            for (i, &(q, state)) in group.iter().enumerate() {
                let part = match i {
                    _ if group.len() == 1 => "unconnected",
                    0 => "left",
                    _ if i + 1 == group.len() => "right",
                    _ => "center",
                };
                if prop(state, "side_chain") != Some(part) {
                    self.set_block(q, with(state, "side_chain", part));
                }
            }
        }
    }

    /// Slots of a shelf changed: its block or what clients draw follows.
    pub(super) fn shelf_changed(&mut self, pos: BlockPos, slots: &[usize]) {
        let Some(BlockEntity::Shelf(shelf)) = self.block_entities.get_mut(&pos) else {
            return;
        };
        if let Some(data) = shelf.network_data() {
            let packet = Writer::packet(clientbound::BLOCK_ENTITY_DATA)
                .position(pos)
                .varint(block_entity_type::SHELF)
                .bytes(&levitas_nbt::to_network(&levitas_nbt::Tag::Compound(data)));
            self.broadcast(packet, None);
            return;
        }
        shelf.last = slots.last().copied().or(shelf.last);
        let full: Vec<bool> = shelf.items.iter().map(|s| !s.is_empty()).collect();
        let Some(state) = self.loaded_block(pos) else {
            return;
        };
        let new = full.iter().enumerate().fold(state, |s, (i, &full)| {
            with_bool(s, &format!("slot_{i}_occupied"), full)
        });
        if new != state {
            self.set_block_updating(pos, new);
        }
    }
}
