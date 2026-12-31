//! Slots as commands name them, one or many at once, following the Minecraft Wiki (Slot):
//! `container.0`, `hotbar.*`, `weapon.mainhand`, `armor.head` and so on, and what is in
//! them, of players, mobs, vehicles and blocks alike.

use std::sync::LazyLock;

use levitas_nbt::Tag;

use super::*;
use crate::snbt::{Cursor, Fail, Parsed};

/// Rows of slots and how many each has.
const ROWS: [(&str, usize); 7] = [
    ("container", 54),
    ("hotbar", 9),
    ("inventory", 27),
    ("enderchest", 27),
    ("villager", 8),
    ("horse", 15),
    ("player.crafting", 4),
];
const SINGLE: [&str; 11] = [
    "weapon",
    "weapon.mainhand",
    "weapon.offhand",
    "armor.head",
    "armor.chest",
    "armor.legs",
    "armor.feet",
    "armor.body",
    "saddle",
    "horse.chest",
    "player.cursor",
];

static ALL: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut all: Vec<String> = SINGLE.iter().map(|&s| s.to_owned()).collect();
    for (row, n) in ROWS {
        all.extend((0..n).map(|i| format!("{row}.{i}")));
        all.push(format!("{row}.*"));
    }
    all.extend(["weapon.*".to_owned(), "armor.*".to_owned()]);
    // One item of the wiki's list has no row: an item frame's or a dropped item's.
    all.push("contents".to_owned());
    all.sort();
    all
});

/// Every name a slot or range of slots has.
pub(super) fn names() -> Vec<String> {
    ALL.clone()
}

/// Reads the name of a slot, or of several where `many` will do.
pub(super) fn read(c: &mut Cursor, many: bool) -> Parsed<()> {
    let start = c.at;
    let word = c.until_space();
    if ALL.binary_search_by(|n| n.as_str().cmp(word)).is_err() {
        return Err(Fail::new("slot.unknown", "Unknown slot '%s'", vec![word.into()]).at(start));
    }
    if word.ends_with('*') && !many {
        return Err(Fail::new(
            "slot.only_single_allowed",
            "Only single slots allowed, got '%s'",
            vec![word.into()],
        )
        .at(start));
    }
    Ok(())
}

/// The single slots a name stands for.
pub(super) fn single(name: &str) -> Vec<String> {
    match name.strip_suffix(".*") {
        None => vec![name.to_owned()],
        Some("weapon") => vec!["weapon.mainhand".to_owned(), "weapon.offhand".to_owned()],
        Some("armor") => ["feet", "legs", "chest", "head", "body"]
            .map(|s| format!("armor.{s}"))
            .to_vec(),
        Some(row) => {
            let n = ROWS.iter().find(|r| r.0 == row).map_or(0, |r| r.1);
            (0..n).map(|i| format!("{row}.{i}")).collect()
        }
    }
}

/// The row of a slot and its place in it: `hotbar.3` is (`hotbar`, 3).
pub(super) fn parts(slot: &str) -> (&str, usize) {
    match slot.rsplit_once('.') {
        Some((row, n)) => match n.parse() {
            Ok(n) => (row, n),
            Err(_) => (slot, 0),
        },
        None => (slot, 0),
    }
}

/// Where in a player's inventory a slot is.
fn player_slot(p: &Player, slot: &str) -> Option<usize> {
    Some(match parts(slot) {
        ("container", n @ 0..=8) | ("hotbar", n) => HOTBAR + n,
        ("container", n @ 9..=35) => n,
        ("inventory", n) => 9 + n,
        ("weapon" | "weapon.mainhand", _) => p.hand_slot(0),
        ("weapon.offhand", _) => p.hand_slot(1),
        ("armor.head", _) => 5,
        ("armor.chest", _) => 6,
        ("armor.legs", _) => 7,
        ("armor.feet", _) => 8,
        ("player.crafting", n) => 1 + n,
        _ => return None,
    })
}

fn gear_slot(slot: &str) -> Option<usize> {
    use super::equipment::{CHEST, FEET, HEAD, LEGS, MAIN_HAND, OFF_HAND};
    Some(match slot {
        "weapon" | "weapon.mainhand" => MAIN_HAND,
        "weapon.offhand" => OFF_HAND,
        "armor.head" => HEAD,
        "armor.chest" => CHEST,
        "armor.legs" => LEGS,
        "armor.feet" => FEET,
        _ => return None,
    })
}

impl World {
    /// What an entity has in one slot; `None` if it has no such slot.
    fn stack_of_entity(&self, id: i32, slot: &str) -> Option<Stack> {
        let (row, n) = parts(slot);
        if let Some(p) = self.players.get(&id) {
            if row == "enderchest" {
                let items = p.saved_extra.list("EnderItems").unwrap_or_default();
                let found = crate::inventory::items_from_nbt(items);
                let there = found.into_iter().find(|(i, _)| *i == n);
                return Some(there.map_or(Stack::EMPTY, |s| s.1));
            }
            if slot == "player.cursor" {
                return Some(p.inventory.carried);
            }
            return player_slot(p, slot).map(|i| p.inventory.slots[i]);
        }
        if let Some(m) = self.mobs.get(&id) {
            if let Some(h) = &m.horse {
                match (row, n) {
                    ("saddle", _) => return Some(h.saddle_item()),
                    ("armor.body", _) => return Some(h.armor),
                    ("horse", n) => return h.chest.as_ref()?.get(n).copied(),
                    _ => {}
                }
            }
            if let ("villager", Some(v)) = (row, &m.villager) {
                return Some(v.inventory.get(n).copied().unwrap_or(Stack::EMPTY));
            }
            return gear_slot(slot).map(|i| super::equipment::get(m, i));
        }
        if let Some(s) = self.armor_stands.get(&id) {
            return gear_slot(slot).map(|i| s.equipment[i]);
        }
        let first = matches!(slot, "contents" | "container.0");
        if let Some(i) = self.items.get(&id) {
            return first.then_some(i.stack);
        }
        let chest = match (self.carts.get(&id), self.boats.get(&id)) {
            (Some(c), _) => c.chest.as_ref(),
            (_, Some(b)) => b.chest.as_ref(),
            _ => return None,
        };
        (row == "container")
            .then(|| chest?.get(n).copied())
            .flatten()
    }

    /// What an entity has in these slots.
    pub(super) fn stacks_of_entity(&self, id: i32, slots: &str) -> Vec<(String, Stack)> {
        single(slots)
            .into_iter()
            .filter_map(|s| {
                let stack = self.stack_of_entity(id, &s)?;
                Some((s, stack))
            })
            .collect()
    }

    /// Puts a stack into a slot of an entity. `false` if it does not go there.
    pub(super) fn put_into_entity(&mut self, id: i32, slot: &str, stack: Stack) -> bool {
        if self.stack_of_entity(id, slot).is_none() {
            return false;
        }
        let (row, n) = parts(slot);
        if let Some(p) = self.players.get_mut(&id) {
            if row == "enderchest" {
                let items = p.saved_extra.list("EnderItems").unwrap_or_default();
                let mut all = crate::inventory::items_from_nbt(items);
                all.retain(|(i, _)| *i != n);
                if !stack.is_empty() {
                    all.push((n, stack));
                }
                let all: Vec<Tag> = crate::inventory::items_to_nbt(all);
                p.saved_extra.insert("EnderItems", all);
                return true;
            }
            if slot == "player.cursor" {
                p.inventory.carried = stack;
            } else if let Some(i) = player_slot(p, slot) {
                p.inventory.slots[i] = stack;
                if (1..=4).contains(&i) {
                    let known = crate::rules::bool("limited_crafting").then_some(&p.recipe_book);
                    let grid = &p.inventory.slots[1..5];
                    let made = crate::click::crafted(&self.recipes, grid, 2, known);
                    p.inventory.slots[0] = made;
                }
            }
            let content = p.inventory.content_packet();
            self.send(id, content);
            return true;
        }
        if let Some(mut m) = self.mobs.remove(&id) {
            let fits = self.put_into_mob(id, &mut m, slot, stack);
            self.mobs.insert(id, m);
            return fits;
        }
        let shown = if let Some(s) = self.armor_stands.get_mut(&id) {
            let i = gear_slot(slot).expect("checked");
            s.equipment[i] = stack;
            armor_stands::spawn_packets(id, s)
        } else if let Some(i) = self.items.get_mut(&id) {
            if stack.is_empty() {
                self.items.remove(&id);
                self.broadcast(items::remove_entity(id), None);
            } else {
                i.stack = stack;
                // Whoever sees it is shown it anew.
                i.viewers.clear();
            }
            return true;
        } else {
            let chest = match self.carts.get_mut(&id) {
                Some(c) => c.chest.as_mut(),
                None => self.boats.get_mut(&id).and_then(|b| b.chest.as_mut()),
            };
            if let Some(s) = chest.and_then(|c| c.get_mut(n)) {
                *s = stack;
            }
            self.close_cart_viewers(id);
            return true;
        };
        self.broadcast(items::remove_entity(id), None);
        for p in shown {
            self.broadcast(p, None);
        }
        true
    }

    fn put_into_mob(&mut self, id: i32, m: &mut mobs::Mob, slot: &str, stack: Stack) -> bool {
        let (row, n) = parts(slot);
        if let Some(h) = &mut m.horse {
            let known = match (row, n) {
                ("saddle", _) => {
                    h.put_saddle(stack);
                    h.saddled = !stack.is_empty();
                    true
                }
                ("armor.body", _) => {
                    h.armor = stack;
                    true
                }
                ("horse", n) => {
                    if let Some(s) = h.chest.as_mut().and_then(|c| c.get_mut(n)) {
                        *s = stack;
                    }
                    true
                }
                _ => false,
            };
            if known {
                for p in horses::spawn_extras(id, m)
                    .into_iter()
                    .chain(horse_gear::spawn_extras(id, m))
                {
                    self.send_to_viewers(m, p);
                }
                return true;
            }
        }
        if let ("villager", Some(v)) = (row, &mut m.villager) {
            if v.inventory.len() <= n {
                v.inventory.resize(n + 1, Stack::EMPTY);
            }
            v.inventory[n] = stack;
            return true;
        }
        let Some(i) = gear_slot(slot) else {
            return false;
        };
        super::equipment::set(m, i, stack);
        for p in super::equipment::spawn_extras(id, m) {
            self.send_to_viewers(m, p);
        }
        true
    }

    /// What a block holds in these slots. `None` if it holds nothing at all.
    pub(super) fn stacks_of_block(
        &self,
        pos: BlockPos,
        slots: &str,
    ) -> Option<Vec<(String, Stack)>> {
        // One that nobody has opened yet is not there, but would be empty.
        let unopened;
        let entity = match self.block_entities.get(&pos) {
            Some(e) => e,
            None => {
                unopened = BlockEntity::for_block(self.loaded_block(pos)?)?;
                &unopened
            }
        };
        let there = entity.stacks();
        if there.is_empty() {
            return None;
        }
        Some(
            single(slots)
                .into_iter()
                .filter_map(|s| {
                    let (row, n) = parts(&s);
                    let stack = *there.get(n).filter(|_| row == "container")?;
                    Some((s, stack))
                })
                .collect(),
        )
    }

    pub(super) fn put_into_block(&mut self, pos: BlockPos, slot: &str, stack: Stack) -> bool {
        let (row, n) = parts(slot);
        if !self.block_entities.contains_key(&pos) {
            let state = self.loaded_block(pos);
            let new = state.and_then(BlockEntity::for_block);
            if let Some(new) = new.filter(|e| !e.stacks().is_empty()) {
                self.block_entities.insert(pos, new);
            }
        }
        let entity = self.block_entities.get_mut(&pos);
        let Some(s) = entity
            .and_then(|e| e.stacks_mut().get_mut(n))
            .filter(|_| row == "container")
        else {
            return false;
        };
        *s = stack;
        self.show_block_entity(pos);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_names_are_vanillas() {
        for (name, many, fine) in [
            ("container.53", false, true),
            ("container.54", false, false),
            ("hotbar.*", true, true),
            ("hotbar.*", false, false),
            ("weapon", false, true),
            ("armor.head", false, true),
            ("armor", false, false),
            ("player.crafting.3", false, true),
        ] {
            assert_eq!(read(&mut Cursor::new(name), many).is_ok(), fine, "{name}");
        }
        assert_eq!(single("hotbar.*").len(), 9);
        assert_eq!(single("weapon.*"), ["weapon.mainhand", "weapon.offhand"]);
        assert_eq!(parts("player.crafting.2"), ("player.crafting", 2));
    }
}
