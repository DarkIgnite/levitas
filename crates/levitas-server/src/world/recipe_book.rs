//! The recipe book, after the Minecraft Wiki's "Recipe book", "Recipe" and protocol
//! pages (the recipe displays also after Pumpkin's `recipe_book_add.rs`, Copyright the
//! Pumpkin contributors, GPL-3.0): which recipes a player knows, their settings of the
//! book, and laying a recipe out in a crafting grid or furnace.
//!
//! A recipe's ID with clients is its place in the game data. What clients are sent about
//! each recipe never changes, so it is written once for all players; a player only has a
//! bit for each recipe known and each not looked at yet.

use levitas_world::hash::HashMap;
use std::sync::OnceLock;

use levitas_nbt::Tag;
use levitas_registry::{slot_display, RECIPES_JSON};
use serde_json::Value;

use super::containers::View;
use super::*;
use crate::click::{self, Layout};
use crate::components::full_id;
use crate::recipes::{ingredient, result, shape, Cooker, Ingredient};

/// The recipe displays in protocol order.
const DISPLAY_SHAPELESS: i32 = 0;
const DISPLAY_SHAPED: i32 = 1;
const DISPLAY_FURNACE: i32 = 2;
const DISPLAY_STONECUTTER: i32 = 3;
const DISPLAY_SMITHING: i32 = 4;
/// Flags of a recipe being added.
const NOTIFY: u8 = 0x01;
const HIGHLIGHT: u8 = 0x02;
/// The books in the order of their settings, with their keys in player data.
const SETTINGS: [(&str, &str); 4] = [
    ("isGuiOpen", "isFilteringCraftable"),
    ("isFurnaceGuiOpen", "isFurnaceFilteringCraftable"),
    (
        "isBlastingFurnaceGuiOpen",
        "isBlastingFurnaceFilteringCraftable",
    ),
    ("isSmokerGuiOpen", "isSmokerFilteringCraftable"),
];

/// Where a recipe can be laid out by the book.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Station {
    Crafting,
    Cooker(Cooker),
    /// Stonecutters, smithing tables and campfires have no book.
    None,
}

/// What the book holds of a recipe.
struct Entry {
    station: Station,
    /// Its display, as sent.
    display: Vec<u8>,
    /// Its group, category and what it needs, as sent after the display.
    rest: Vec<u8>,
    /// Whether learning it shows a toast.
    notify: bool,
    /// What cooking by it earns.
    experience: f32,
    /// How it is laid out: whether in a shape of this width, and what goes in each cell.
    shaped: bool,
    width: usize,
    cells: Vec<Option<Ingredient>>,
}

struct Book {
    names: Vec<String>,
    by_name: HashMap<String, u16>,
    /// `None` for the special recipes, which the book does not know.
    entries: Vec<Option<Entry>>,
}

fn book() -> &'static Book {
    static BOOK: OnceLock<Book> = OnceLock::new();
    BOOK.get_or_init(|| {
        let all: serde_json::Map<String, Value> =
            serde_json::from_str(RECIPES_JSON).expect("recipes are valid JSON");
        let mut groups: Vec<String> = Vec::new();
        let entries = all
            .values()
            .map(|r| {
                let group = r["group"].as_str().filter(|g| !g.is_empty()).map(|g| {
                    groups.iter().position(|have| have == g).unwrap_or_else(|| {
                        groups.push(g.to_owned());
                        groups.len() - 1
                    })
                });
                entry(r, group)
            })
            .collect();
        let names: Vec<String> = all.keys().cloned().collect();
        Book {
            by_name: names
                .iter()
                .enumerate()
                .map(|(i, n)| (n.clone(), i as u16))
                .collect(),
            names,
            entries,
        }
    })
}

/// The ID of a recipe by its name.
pub fn id_of(name: &str) -> Option<u16> {
    let full = full_id(name);
    book().by_name.get(&full).copied()
}

/// The name of a recipe by its ID.
pub fn name_of(id: u16) -> Option<&'static str> {
    book().names.get(usize::from(id)).map(String::as_str)
}

/// The experience cooking by a recipe earns each time.
pub fn experience(id: u16) -> f32 {
    let entry = book().entries.get(usize::from(id)).and_then(Option::as_ref);
    entry.map_or(0.0, |e| e.experience)
}

/// Every recipe name the book can hold.
pub fn names() -> impl Iterator<Item = &'static str> {
    let b = book();
    b.names
        .iter()
        .zip(&b.entries)
        .filter(|(_, e)| e.is_some())
        .map(|(n, _)| n.as_str())
}

/// The slot display of an ingredient. 26.3 writes all of them as a set of items, which is
/// either a tag or a list.
fn ingredient_display(w: Writer, spec: &Value) -> Option<Writer> {
    requirement(w.varint(slot_display::TAG), spec)
}

/// An ingredient as an ID set, for the client to tell what can be made.
fn requirement(w: Writer, spec: &Value) -> Option<Writer> {
    if let Some(tag) = spec.as_str().and_then(|s| s.strip_prefix('#')) {
        return Some(w.varint(0).string(&full_id(tag)));
    }
    let items = ingredient(spec)?;
    Some(
        items
            .iter()
            .fold(w.varint(items.len() as i32 + 1), |w, &item| w.varint(item)),
    )
}

fn stack_display(w: Writer, stack: Stack) -> Writer {
    crate::inventory::write_template(w.varint(slot_display::ITEM_STACK), stack)
}

fn station_display(w: Writer, block: &str) -> Writer {
    let item = ItemInfo::id_of(block).unwrap_or(0);
    w.varint(slot_display::ITEM).varint(item)
}

/// A recipe's result with the components it is given (`{id, count, components}`).
fn full_result(value: &Value) -> Option<Stack> {
    let plain = result(value)?;
    let full = Stack::from_nbt(crate::item_text::from_json(value).as_compound()?);
    Some(if full.is_empty() { plain } else { full })
}

fn entry(r: &Value, group: Option<usize>) -> Option<Entry> {
    const TABLE: &str = "minecraft:crafting_table";
    let kind = r["type"].as_str()?.strip_prefix("minecraft:")?;
    let mut display = Writer::raw();
    let mut station = Station::Crafting;
    let mut width = 0;
    let mut cells: Vec<Option<&Value>> = Vec::new();
    let own_result = |w: Writer| Some(stack_display(w, full_result(&r["result"])?));
    match kind {
        "crafting_shaped" => {
            let rows = shape(&r["pattern"])?;
            width = rows.first()?.len();
            for c in rows.iter().flatten() {
                cells.push((*c != ' ').then(|| &r["key"][c.to_string()]));
            }
            display = display
                .varint(DISPLAY_SHAPED)
                .varint(width as i32)
                .varint(rows.len() as i32);
        }
        "crafting_imbue" => {
            width = 3;
            cells = vec![Some(&r["material"]); 9];
            cells[4] = Some(&r["source"]);
            display = display.varint(DISPLAY_SHAPED).varint(3).varint(3);
        }
        "crafting_shapeless" => {
            cells = r["ingredients"].as_array()?.iter().map(Some).collect();
            display = display.varint(DISPLAY_SHAPELESS);
        }
        "crafting_transmute" => {
            cells = vec![Some(&r["input"]), Some(&r["material"])];
            display = display.varint(DISPLAY_SHAPELESS);
        }
        "crafting_dye" => {
            cells = vec![Some(&r["target"]), Some(&r["dye"])];
            display = display.varint(DISPLAY_SHAPELESS);
        }
        "smelting" | "smoking" | "blasting" | "campfire_cooking" => {
            cells = vec![Some(&r["ingredient"])];
            let (cooker, block) = match kind {
                "smoking" => (Station::Cooker(Cooker::Smoker), "minecraft:smoker"),
                "blasting" => (
                    Station::Cooker(Cooker::BlastFurnace),
                    "minecraft:blast_furnace",
                ),
                "campfire_cooking" => (Station::None, "minecraft:campfire"),
                _ => (Station::Cooker(Cooker::Furnace), "minecraft:furnace"),
            };
            station = cooker;
            let time = r["cookingtime"]
                .as_i64()
                .unwrap_or(if kind == "campfire_cooking" { 600 } else { 200 });
            display = ingredient_display(display.varint(DISPLAY_FURNACE), &r["ingredient"])?;
            display = own_result(display.varint(slot_display::ANY_FUEL))?;
            display = station_display(display, block)
                .varint(time as i32)
                .f32(r["experience"].as_f64().unwrap_or(0.0) as f32);
        }
        "stonecutting" => {
            station = Station::None;
            cells = vec![Some(&r["ingredient"])];
            display = ingredient_display(display.varint(DISPLAY_STONECUTTER), &r["ingredient"])?;
            display = station_display(own_result(display)?, "minecraft:stonecutter");
        }
        "smithing_transform" | "smithing_trim" => {
            station = Station::None;
            cells = vec![Some(&r["template"]), Some(&r["base"]), Some(&r["addition"])];
            display = display.varint(DISPLAY_SMITHING);
            for part in cells.iter().flatten() {
                display = ingredient_display(display, part)?;
            }
            display = match kind {
                "smithing_transform" => own_result(display)?,
                _ => {
                    // The armor, the material, then the pattern.
                    let patterns = SyncedRegistry::get("minecraft:trim_pattern")?;
                    let pattern = patterns.id_of(&full_id(r["pattern"].as_str()?))?;
                    let w = display.varint(slot_display::SMITHING_TRIM);
                    let w = ingredient_display(w, &r["base"])?;
                    ingredient_display(w, &r["addition"])?.varint(pattern + 1)
                }
            };
            display = station_display(display, "minecraft:smithing_table");
        }
        _ => return None,
    }
    if station == Station::Crafting {
        display = display.varint(cells.len() as i32);
        for cell in &cells {
            display = match cell {
                Some(spec) => ingredient_display(display, spec)?,
                None => display.varint(slot_display::EMPTY),
            };
        }
        display = match kind {
            "crafting_dye" => {
                // Any of the dyes on the armor.
                let w = display.varint(slot_display::DYED);
                ingredient_display(ingredient_display(w, &r["dye"])?, &r["target"])?
            }
            _ if r["result"]["id"].is_null() => ingredient_display(display, &r["input"])?,
            _ => own_result(display)?,
        };
        display = station_display(display, TABLE);
    }

    let category = match (kind, r["category"].as_str()) {
        ("smelting", Some("food")) => 4,
        ("smelting", Some("blocks")) => 5,
        ("smelting", _) => 6,
        ("blasting", Some("blocks")) => 7,
        ("blasting", _) => 8,
        ("smoking", _) => 9,
        ("stonecutting", _) => 10,
        ("smithing_transform" | "smithing_trim", _) => 11,
        ("campfire_cooking", _) => 12,
        (_, Some("building")) => 0,
        (_, Some("redstone")) => 1,
        (_, Some("equipment")) => 2,
        _ => 3,
    };
    let needed: Vec<&Value> = cells.iter().flatten().copied().collect();
    let mut rest = Writer::raw()
        .varint(group.map_or(0, |g| g as i32 + 1))
        .varint(category)
        .bool(true)
        .varint(needed.len() as i32);
    for spec in needed {
        rest = requirement(rest, spec)?;
    }
    Some(Entry {
        station,
        display: display.into_bytes(),
        rest: rest.into_bytes(),
        notify: r["show_notification"].as_bool().unwrap_or(true),
        experience: r["experience"].as_f64().unwrap_or(0.0) as f32,
        shaped: width > 0,
        width: width.max(1),
        cells: cells
            .into_iter()
            .map(|c| c.map_or(Some(None), |spec| ingredient(spec).map(Some)))
            .collect::<Option<_>>()?,
    })
}

/// A set of recipes, a bit for each.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Set(Vec<u64>);

impl Set {
    fn has(&self, id: u16) -> bool {
        let id = usize::from(id);
        self.0.get(id / 64).is_some_and(|w| w >> (id % 64) & 1 != 0)
    }

    /// Returns whether it was not in yet.
    fn insert(&mut self, id: u16) -> bool {
        let new = !self.has(id);
        let id = usize::from(id);
        if self.0.len() <= id / 64 {
            self.0.resize(id / 64 + 1, 0);
        }
        self.0[id / 64] |= 1 << (id % 64);
        new
    }

    /// Returns whether it was in.
    fn remove(&mut self, id: u16) -> bool {
        let had = self.has(id);
        if had {
            let id = usize::from(id);
            self.0[id / 64] &= !(1 << (id % 64));
        }
        had
    }

    fn iter(&self) -> impl Iterator<Item = u16> + '_ {
        (0..self.0.len() as u16 * 64).filter(|&id| self.has(id))
    }
}

/// A player's recipe book.
#[derive(Debug, Default, Clone)]
pub struct RecipeBook {
    known: Set,
    /// Those not looked at in the book yet.
    fresh: Set,
    /// For each of the four books, whether it is open and shows only what can be made.
    settings: [(bool, bool); 4],
    /// Saved recipes there are none of (from data packs): written back unchanged.
    kept: Vec<Tag>,
    kept_fresh: Vec<Tag>,
}

impl RecipeBook {
    pub fn knows(&self, name: &str) -> bool {
        id_of(name).is_some_and(|id| self.known.has(id))
    }

    /// Whether the recipe can be crafted with `limited_crafting` on: known, or one the
    /// book does not know of.
    pub fn allows(&self, id: u16) -> bool {
        self.known.has(id)
            || book()
                .entries
                .get(usize::from(id))
                .is_none_or(Option::is_none)
    }

    /// The `recipeBook` of player data.
    pub fn to_nbt(&self) -> levitas_nbt::Compound {
        let names = |set: &Set, kept: &[Tag]| -> Vec<Tag> {
            set.iter()
                .map(|id| Tag::String(book().names[usize::from(id)].clone()))
                .chain(kept.iter().cloned())
                .collect()
        };
        let mut nbt = levitas_nbt::Compound::new()
            .with("recipes", names(&self.known, &self.kept))
            .with("toBeDisplayed", names(&self.fresh, &self.kept_fresh));
        for ((open, filter), keys) in self.settings.iter().zip(SETTINGS) {
            nbt.insert(keys.0, *open);
            nbt.insert(keys.1, *filter);
        }
        nbt
    }

    pub fn from_nbt(nbt: &levitas_nbt::Compound) -> RecipeBook {
        let mut book = RecipeBook::default();
        let read = |key: &str, set: &mut Set, kept: &mut Vec<Tag>| {
            for tag in nbt.list(key).unwrap_or_default() {
                match tag.as_str().and_then(id_of) {
                    Some(id) => {
                        set.insert(id);
                    }
                    None => kept.push(tag.clone()),
                }
            }
        };
        read("recipes", &mut book.known, &mut book.kept);
        read("toBeDisplayed", &mut book.fresh, &mut book.kept_fresh);
        for (settings, keys) in book.settings.iter_mut().zip(SETTINGS) {
            let on = |key: &str| nbt.int(key).unwrap_or(0) != 0;
            *settings = (on(keys.0), on(keys.1));
        }
        book
    }

    fn settings_packet(&self) -> Writer {
        self.settings.iter().fold(
            Writer::packet(clientbound::RECIPE_BOOK_SETTINGS),
            |w, &(open, filter)| w.bool(open).bool(filter),
        )
    }
}

/// Tells a client of recipes: all it knows with `replace`.
fn add_packet(recipes: &[(u16, u8)], replace: bool) -> Writer {
    let all = &book().entries;
    let mut packet = Writer::packet(clientbound::RECIPE_BOOK_ADD).varint(recipes.len() as i32);
    for &(id, flags) in recipes {
        let e = all[usize::from(id)].as_ref().expect("only known recipes");
        packet = packet
            .varint(i32::from(id))
            .bytes(&e.display)
            .bytes(&e.rest)
            .u8(flags);
    }
    packet.bool(replace)
}

/// Whether a stack is one the book may use up: not worn, enchanted or named.
fn plain(stack: &Stack) -> bool {
    !stack.is_empty() && stack.damage == 0 && stack.enchants.is_empty() && stack.name.is_none()
}

/// For each cell, which kind of item fills it when every one takes `n`, if there is
/// enough of everything.
fn share_out(cells: &[&Ingredient], kinds: &[(Stack, i32)], n: i32) -> Option<Vec<usize>> {
    let room: Vec<i32> = kinds
        .iter()
        .map(|(s, count)| if s.max_stack() >= n { count / n } else { 0 })
        .collect();
    let mut filled: Vec<Vec<usize>> = vec![Vec::new(); kinds.len()];
    // One cell after the other finds an item, others moving over for it.
    fn seat(
        cell: usize,
        cells: &[&Ingredient],
        kinds: &[(Stack, i32)],
        room: &[i32],
        filled: &mut [Vec<usize>],
        tried: &mut [bool],
    ) -> bool {
        for k in 0..kinds.len() {
            if tried[k] || room[k] <= 0 || cells[cell].binary_search(&kinds[k].0.item).is_err() {
                continue;
            }
            tried[k] = true;
            if (filled[k].len() as i32) < room[k] {
                filled[k].push(cell);
                return true;
            }
            for i in 0..filled[k].len() {
                let other = filled[k][i];
                if seat(other, cells, kinds, room, filled, tried) {
                    // `other` sits elsewhere now, at the end of another list.
                    let at = filled[k].iter().position(|&c| c == other);
                    if let Some(at) = at {
                        filled[k][at] = cell;
                    }
                    return true;
                }
            }
        }
        false
    }
    for cell in 0..cells.len() {
        let mut tried = vec![false; kinds.len()];
        if !seat(cell, cells, kinds, &room, &mut filled, &mut tried) {
            return None;
        }
    }
    let mut out = vec![0; cells.len()];
    for (k, seated) in filled.iter().enumerate() {
        for &cell in seated {
            out[cell] = k;
        }
    }
    Some(out)
}

/// Puts a stack among the player's slots, onto the same first. Returns what is left.
fn stow(slots: &mut [Stack], mut stack: Stack) -> Stack {
    for s in slots.iter_mut() {
        if !s.is_empty() && s.same_kind(&stack) {
            let moved = (s.max_stack() - s.count).clamp(0, stack.count);
            *s = s.with_count(s.count + moved);
            stack = stack.with_count(stack.count - moved);
        }
        if stack.is_empty() {
            return Stack::EMPTY;
        }
    }
    match slots.iter_mut().find(|s| s.is_empty()) {
        Some(free) => {
            *free = stack;
            Stack::EMPTY
        }
        None => stack,
    }
}

impl World {
    /// Sends a player their recipe book, on joining.
    pub(super) fn send_recipe_book(&mut self, id: i32) {
        let Some(p) = self.players.get(&id) else {
            return;
        };
        let b = &p.recipe_book;
        let all: Vec<(u16, u8)> = b
            .known
            .iter()
            .map(|r| (r, if b.fresh.has(r) { HIGHLIGHT } else { 0 }))
            .collect();
        let (settings, add) = (b.settings_packet(), add_packet(&all, true));
        self.send(id, settings);
        self.send(id, add);
    }

    /// Teaches a player recipes (names not in the data are passed over), with toasts for
    /// those that have one. Returns how many were new.
    pub(super) fn unlock_recipes<'a>(
        &mut self,
        id: i32,
        names: impl Iterator<Item = &'a str>,
    ) -> usize {
        let ids: Vec<u16> = names.filter_map(id_of).collect();
        self.learn(id, &ids)
    }

    pub(super) fn learn(&mut self, id: i32, recipes: &[u16]) -> usize {
        let b = book();
        let Some(p) = self.players.get_mut(&id) else {
            return 0;
        };
        let new: Vec<(u16, u8)> = recipes
            .iter()
            .filter_map(|&r| {
                let e = b.entries.get(usize::from(r))?.as_ref()?;
                if !p.recipe_book.known.insert(r) {
                    return None;
                }
                p.recipe_book.fresh.insert(r);
                Some((r, HIGHLIGHT | if e.notify { NOTIFY } else { 0 }))
            })
            .collect();
        if new.is_empty() {
            return 0;
        }
        self.send(id, add_packet(&new, false));
        for (r, _) in &new {
            self.recipe_learnt(id, &b.names[usize::from(*r)]);
        }
        new.len()
    }

    /// Takes recipes back. Returns how many the player knew.
    pub(super) fn forget_recipes<'a>(
        &mut self,
        id: i32,
        names: impl Iterator<Item = &'a str>,
    ) -> usize {
        let Some(p) = self.players.get_mut(&id) else {
            return 0;
        };
        let gone: Vec<u16> = names
            .filter_map(id_of)
            .filter(|&r| {
                p.recipe_book.fresh.remove(r);
                p.recipe_book.known.remove(r)
            })
            .collect();
        if !gone.is_empty() {
            let packet = gone.iter().fold(
                Writer::packet(clientbound::RECIPE_BOOK_REMOVE).varint(gone.len() as i32),
                |w, &r| w.varint(i32::from(r)),
            );
            self.send(id, packet);
        }
        gone.len()
    }

    /// The client opened or closed a book, or switched its filter.
    pub(super) fn recipe_book_settings(&mut self, id: i32, which: i32, open: bool, filter: bool) {
        let settings = self
            .players
            .get_mut(&id)
            .and_then(|p| p.recipe_book.settings.get_mut(usize::try_from(which).ok()?));
        if let Some(settings) = settings {
            *settings = (open, filter);
        }
    }

    /// The player looked at a recipe that was new to them.
    pub(super) fn recipe_seen(&mut self, id: i32, recipe: i32) {
        if let (Some(p), Ok(r)) = (self.players.get_mut(&id), u16::try_from(recipe)) {
            p.recipe_book.fresh.remove(r);
        }
    }

    /// Whether the player may craft only what they know.
    pub(super) fn crafts_limited(&self) -> bool {
        crate::rules::bool("limited_crafting")
    }

    /// The player picked a recipe in the book: its ingredients go from their inventory
    /// into the grid (or furnace), one more of each every time, or as many as there are
    /// with `all`. When something is missing the client shows what goes where instead.
    pub(super) fn place_recipe(&mut self, id: i32, window: i32, recipe: i32, all: bool) {
        let Some(p) = self.players.get(&id) else {
            return;
        };
        let view = match &p.open {
            _ if window == 0 => View::Inventory,
            Some(open) if open.window == window => open.view,
            _ => return,
        };
        let Some(r) = u16::try_from(recipe)
            .ok()
            .filter(|&r| p.recipe_book.known.has(r) && p.alive && p.mode != SPECTATOR)
        else {
            return;
        };
        let Some(entry) = book().entries.get(usize::from(r)).and_then(Option::as_ref) else {
            return;
        };
        // The grid's slots and width, and the slots of the player's own inventory.
        let layout = view.layout();
        let (first, side, own) = match (layout, entry.station) {
            (Layout::Inventory, Station::Crafting) => (1, 2, 9..45),
            (Layout::Crafting, Station::Crafting) => (1, 3, 10..46),
            (Layout::Furnace(kind), Station::Cooker(cooker)) if kind == cooker => (0, 1, 3..39),
            _ => return,
        };
        // Shapes start in the first corner; ingredients in any order go row by row.
        let size = side * side;
        let fits = match entry.shaped {
            true => entry.width <= side && entry.cells.len() / entry.width <= side,
            false => entry.cells.len() <= size,
        };
        if !fits {
            return;
        }
        let across = if entry.shaped { entry.width } else { side };
        let cells: Vec<(usize, &Ingredient)> = entry
            .cells
            .iter()
            .enumerate()
            .filter_map(|(i, c)| Some((first + i / across * side + i % across, c.as_ref()?)))
            .collect();

        let mut slots = self.window_slots(id, view);
        let before = slots.clone();
        // One more than is laid out already, if it is this recipe that is.
        let laid = cells.iter().all(|&(slot, c)| {
            !slots[slot].is_empty() && c.binary_search(&slots[slot].item).is_ok()
        }) && (first..first + size)
            .all(|s| slots[s].is_empty() || cells.iter().any(|&(slot, _)| slot == s));
        let least = cells
            .iter()
            .map(|&(s, _)| slots[s].count)
            .min()
            .unwrap_or(0);
        let wanted = match (all, laid) {
            (true, _) => 99,
            (false, true) => least + 1,
            (false, false) => 1,
        };
        // What is in the grid goes back first; without room for it nothing happens.
        for s in first..first + size {
            let stack = std::mem::take(&mut slots[s]);
            if !stack.is_empty() && !stow(&mut slots[own.clone()], stack).is_empty() {
                return;
            }
        }
        let mut kinds: Vec<(Stack, i32)> = Vec::new();
        for s in slots[own.clone()].iter().filter(|s| plain(s)) {
            match kinds.iter_mut().find(|(k, _)| k.same_kind(s)) {
                Some((_, count)) => *count += s.count,
                None => kinds.push((*s, s.count)),
            }
        }
        let needs: Vec<&Ingredient> = cells.iter().map(|&(_, c)| c).collect();
        // The most that can be laid out, up to what is wanted.
        let (mut low, mut high) = (0, wanted);
        let mut found = None;
        while low < high {
            let n = (low + high + 1) / 2;
            match share_out(&needs, &kinds, n) {
                Some(shares) => {
                    found = Some(shares);
                    low = n;
                }
                None => high = n - 1,
            }
        }
        match found {
            Some(shares) => {
                for (&(slot, _), k) in cells.iter().zip(shares) {
                    let kind = kinds[k].0;
                    let mut left = low;
                    for s in slots[own.clone()].iter_mut() {
                        if left > 0 && !s.is_empty() && s.same_kind(&kind) {
                            let taken = left.min(s.count);
                            *s = s.with_count(s.count - taken);
                            left -= taken;
                        }
                    }
                    slots[slot] = kind.with_count(low);
                }
            }
            None => {
                self.send(
                    id,
                    Writer::packet(clientbound::PLACE_GHOST_RECIPE)
                        .varint(window)
                        .bytes(&entry.display),
                );
            }
        }
        if entry.station == Station::Crafting {
            let known = self
                .crafts_limited()
                .then(|| &self.players[&id].recipe_book);
            slots[0] = click::crafted(&self.recipes, &slots[first..first + size], side, known);
        }
        if slots != before {
            self.store_window(id, view, &slots);
            let changed: Vec<usize> = (0..view.container_len())
                .filter(|&s| slots[s] != before[s])
                .collect();
            for (part, _) in view.parts() {
                self.notify_viewers(part, &changed, Some(id));
            }
        }
        self.resync_window(id, window, view);
    }

    /// A used knowledge book teaches its recipes. Returns whether one is held.
    pub(super) fn use_knowledge_book(&mut self, id: i32, hand: i32) -> bool {
        let Some(p) = self.players.get(&id) else {
            return false;
        };
        let slot = p.hand_slot(hand);
        let stack = p.inventory.slots[slot];
        if !stack.is_named("minecraft:knowledge_book") {
            return false;
        }
        let names: Vec<String> = match stack.component("minecraft:recipes") {
            Some(Tag::List(l)) => l.iter().filter_map(|t| t.as_str().map(full_id)).collect(),
            _ => Vec::new(),
        };
        if names.is_empty() {
            return true;
        }
        if p.survival() {
            let p = self.players.get_mut(&id).expect("player exists");
            p.inventory.take(slot, 1);
            let update = p.inventory.set_slot_packet(slot);
            self.send(id, update);
        }
        self.unlock_recipes(id, names.iter().map(String::as_str));
        self.stat(id, levitas_registry::stat_type::USED, stack.item, 1);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::doings_tests::{hold, stack, world_with_player};
    use super::*;
    use levitas_protocol::Reader;

    const PICKAXE: &str = "minecraft:wooden_pickaxe";
    const CHEST: &str = "minecraft:chest";

    /// The packets of this ID sent since the last call.
    fn sent(frames: &mut mpsc::Receiver<Frame>, packet: i32) -> Vec<Vec<u8>> {
        let mut found = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            let body: &[u8] = &frame;
            let mut r = Reader::new(body);
            r.varint().unwrap();
            if r.varint().unwrap() == packet {
                let mut rest = Vec::new();
                while let Ok(b) = r.u8() {
                    rest.push(b);
                }
                found.push(rest);
            }
        }
        found
    }

    fn put(w: &mut World, id: i32, slot: usize, name: &str, count: i32) {
        let p = w.players.get_mut(&id).unwrap();
        p.inventory.slots[slot] = stack(name).with_count(count);
    }

    fn slots(w: &World, id: i32) -> &[Stack] {
        &w.players[&id].inventory.slots
    }

    #[test]
    fn finding_an_ingredient_unlocks_recipes_with_a_toast() {
        let (mut w, id, mut frames) = world_with_player();
        w.advance(id, crate::world::advancements::Trigger::InventoryChanged);
        sent(&mut frames, 0);
        put(&mut w, id, 9, "minecraft:oak_planks", 1);
        w.advance(id, crate::world::advancements::Trigger::InventoryChanged);
        assert!(w.players[&id].recipe_book.knows("minecraft:oak_slab"));
        assert!(!w.players[&id].recipe_book.knows("minecraft:furnace"));
        let added = sent(&mut frames, clientbound::RECIPE_BOOK_ADD);
        assert!(!added.is_empty());
        assert_eq!(added[0].last(), Some(&0), "added to those known");
        // Known once is known: not sent again.
        put(&mut w, id, 10, "minecraft:oak_planks", 1);
        w.advance(id, crate::world::advancements::Trigger::InventoryChanged);
        assert!(sent(&mut frames, clientbound::RECIPE_BOOK_ADD).is_empty());
    }

    #[test]
    fn every_recipe_the_book_holds_is_written_whole() {
        // Read back field by field as the protocol page lays them out.
        fn display(r: &mut Reader<'_>) {
            let kind = r.varint().unwrap();
            match kind {
                k if k == slot_display::EMPTY || k == slot_display::ANY_FUEL => {}
                k if k == slot_display::ITEM => {
                    r.varint().unwrap();
                }
                k if k == slot_display::TAG => match r.varint().unwrap() {
                    0 => {
                        r.string(256).unwrap();
                    }
                    n => (1..n).for_each(|_| {
                        r.varint().unwrap();
                    }),
                },
                k if k == slot_display::SMITHING_TRIM => {
                    display(r);
                    display(r);
                    assert!(r.varint().unwrap() > 0, "a pattern of the registry");
                }
                k if k == slot_display::WITH_REMAINDER || k == slot_display::DYED => {
                    display(r);
                    display(r);
                }
                k if k == slot_display::COMPOSITE => {
                    for _ in 0..r.varint().unwrap() {
                        display(r);
                    }
                }
                k if k == slot_display::ITEM_STACK => {
                    r.varint().unwrap();
                    r.varint().unwrap();
                    let (added, removed) = (r.varint().unwrap(), r.varint().unwrap());
                    if added > 0 {
                        // Components have layouts of their own: the rest is not read.
                        panic!("components");
                    }
                    for _ in 0..removed {
                        r.varint().unwrap();
                    }
                }
                other => panic!("slot display {other}"),
            }
        }
        let mut read = 0;
        for (name, e) in book().names.iter().zip(&book().entries) {
            let Some(e) = e else { continue };
            let whole = std::panic::catch_unwind(|| {
                let mut r = Reader::new(&e.display);
                match r.varint().unwrap() {
                    DISPLAY_SHAPELESS => {
                        for _ in 0..r.varint().unwrap() {
                            display(&mut r);
                        }
                        display(&mut r);
                        display(&mut r);
                    }
                    DISPLAY_SHAPED => {
                        let (across, down) = (r.varint().unwrap(), r.varint().unwrap());
                        let n = r.varint().unwrap();
                        assert_eq!(n, across * down);
                        for _ in 0..n + 2 {
                            display(&mut r);
                        }
                    }
                    DISPLAY_FURNACE => {
                        for _ in 0..4 {
                            display(&mut r);
                        }
                        assert!(r.varint().unwrap() > 0);
                        r.f32().unwrap();
                    }
                    DISPLAY_STONECUTTER => (0..3).for_each(|_| display(&mut r)),
                    DISPLAY_SMITHING => (0..5).for_each(|_| display(&mut r)),
                    other => panic!("display {other}"),
                }
                assert!(r.u8().is_err(), "nothing left over");
            });
            match whole {
                Ok(()) => read += 1,
                // Only results with components of their own cannot be read here.
                Err(e) => {
                    let why = e.downcast_ref::<&str>().copied();
                    assert_eq!(why, Some("components"), "{name}");
                }
            }
        }
        assert!(read > 1300, "{read}");
    }

    /// As recorded from a vanilla 26.3 server: an ingredient is always shown by the set of
    /// items it may be, never as a lone item or a bare tag name.
    #[test]
    fn displays_are_laid_out_as_a_vanilla_server_writes_them() {
        let shown = |name: &str| {
            let e = book().entries[usize::from(id_of(name).unwrap())].as_ref();
            e.unwrap().display.clone()
        };
        let item = |name: &str| {
            let w = Writer::raw().varint(slot_display::TAG).varint(2);
            w.varint(ItemInfo::id_of(name).unwrap()).into_bytes()
        };
        // One wide, for all the blanks its pattern has on both sides.
        let mace = shown("minecraft:mace");
        let mut start = vec![DISPLAY_SHAPED as u8, 1, 2, 2];
        start.extend(item("minecraft:heavy_core"));
        start.extend(item("minecraft:breeze_rod"));
        assert_eq!(mace[..start.len()], start);
        let chest = shown("minecraft:chest");
        let mut start = vec![
            DISPLAY_SHAPED as u8,
            3,
            3,
            9,
            slot_display::TAG as u8,
            0,
            16,
        ];
        start.extend(b"minecraft:planks");
        assert_eq!(chest[..start.len()], start);
        let trim = shown("minecraft:coast_armor_trim_smithing_template_smithing_trim");
        assert!(trim.contains(&(slot_display::SMITHING_TRIM as u8)));
    }

    #[test]
    fn a_recipe_is_laid_out_once_and_as_often_as_there_is() {
        let (mut w, id, mut frames) = world_with_player();
        put(&mut w, id, 9, "minecraft:oak_planks", 20);
        put(&mut w, id, 10, "minecraft:birch_planks", 13);
        let chest = i32::from(id_of(CHEST).unwrap());
        // Not known: nothing moves.
        w.place_recipe(id, 0, chest, false);
        assert_eq!(slots(&w, id)[9].count, 20);
        w.unlock_recipes(id, [CHEST, "minecraft:crafting_table"].into_iter());
        // A chest does not fit the inventory's grid, a table does.
        w.place_recipe(id, 0, chest, false);
        assert_eq!(slots(&w, id)[9].count, 20);
        let table = i32::from(id_of("minecraft:crafting_table").unwrap());
        w.place_recipe(id, 0, table, false);
        assert!(slots(&w, id)[0].is_named("minecraft:crafting_table"));
        assert!((1..5).all(|s| slots(&w, id)[s].count == 1));
        w.place_recipe(id, 0, table, false);
        assert!((1..5).all(|s| slots(&w, id)[s].count == 2), "one more");
        w.place_recipe(id, 0, table, true);
        let total: i32 = slots(&w, id)[1..46].iter().map(|s| s.count).sum();
        assert_eq!(total, 33, "none lost or made");
        assert!(slots(&w, id)[1].count >= 6);
        // Without planks the client shows a ghost instead.
        for s in 1..46 {
            w.players.get_mut(&id).unwrap().inventory.slots[s] = Stack::EMPTY;
        }
        sent(&mut frames, 0);
        w.place_recipe(id, 0, table, false);
        let ghosts = sent(&mut frames, clientbound::PLACE_GHOST_RECIPE);
        assert_eq!(ghosts.len(), 1);
        assert_eq!(ghosts[0][0], 0, "the window");
        assert_eq!(ghosts[0][1], DISPLAY_SHAPED as u8);
    }

    #[test]
    fn only_known_recipes_are_crafted_when_crafting_is_limited() {
        let (mut w, id, _frames) = world_with_player();
        let recipe = w.recipes.find(&[stack("minecraft:oak_log")], 1).unwrap().1;
        assert!(!w.players[&id].recipe_book.allows(recipe));
        w.learn(id, &[recipe]);
        assert!(w.players[&id].recipe_book.allows(recipe));
        let grid = [stack("minecraft:birch_log")];
        let book = &w.players[&id].recipe_book;
        assert!(click::crafted(&w.recipes, &grid, 1, Some(book)).is_empty());
        assert!(!click::crafted(&w.recipes, &grid, 1, None).is_empty());
    }

    #[test]
    fn the_book_is_saved_as_vanilla_saves_it() {
        let (mut w, id, _frames) = world_with_player();
        w.unlock_recipes(id, [PICKAXE, CHEST].into_iter());
        w.recipe_seen(id, i32::from(id_of(CHEST).unwrap()));
        w.recipe_book_settings(id, 2, true, true);
        w.recipe_book_settings(id, 9, true, true); // there is no such book
        let p = w.players.get_mut(&id).unwrap();
        p.recipe_book.kept.push(Tag::String("pack:odd".to_owned()));
        let nbt = p.recipe_book.to_nbt();
        let fresh = nbt.list("toBeDisplayed").unwrap();
        assert_eq!(fresh, [Tag::String(PICKAXE.to_owned())]);
        assert_eq!(nbt.int("isBlastingFurnaceGuiOpen"), Some(1));
        assert_eq!(nbt.int("isGuiOpen"), Some(0));
        assert_eq!(nbt.list("recipes").unwrap().len(), 3);
        assert_eq!(RecipeBook::from_nbt(&nbt).to_nbt(), nbt);
    }

    #[test]
    fn a_knowledge_book_teaches_and_is_used_up() {
        let (mut w, id, mut frames) = world_with_player();
        let recipes = vec![Tag::String(PICKAXE.to_owned())];
        let book = stack("minecraft:knowledge_book")
            .with_component("minecraft:recipes", Some(Tag::List(recipes)));
        let slot = hold(&mut w, id, book);
        w.use_item(id, 0, 1);
        assert!(w.players[&id].recipe_book.knows(PICKAXE));
        assert!(slots(&w, id)[slot].is_empty());
        sent(&mut frames, 0);
        assert_eq!(w.forget_recipes(id, [PICKAXE].into_iter()), 1);
        let gone = sent(&mut frames, clientbound::RECIPE_BOOK_REMOVE);
        assert_eq!(gone.len(), 1);
        assert_eq!(gone[0][0], 1, "one of them");
        assert!(!w.players[&id].recipe_book.knows(PICKAXE));
    }
}
