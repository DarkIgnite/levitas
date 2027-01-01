//! Container clicks, simulated on the server the way vanilla menus handle them: picking
//! up and placing, shift-clicking, number-key swaps, throwing, dragging, double-click
//! collecting and creative cloning, including taking crafting results.
//!
//! The client predicts the same thing and reports the slots it changed; the caller
//! compares that report with the result here and resends the window if they differ.

use std::ops::Range;

use levitas_registry::ItemInfo;

use crate::inventory::Stack;
use crate::potions;
use crate::recipes::{fuel_ticks, Cooker, Recipes};
use crate::repair;
use crate::world::recipe_book::RecipeBook;

/// Click modes as numbered by the protocol.
const PICKUP: i32 = 0;
const QUICK_MOVE: i32 = 1;
const SWAP: i32 = 2;
const CLONE: i32 = 3;
const THROW: i32 = 4;
const QUICK_CRAFT: i32 = 5;
const PICKUP_ALL: i32 = 6;
/// The slot number for clicks outside the window.
const OUTSIDE: i16 = -999;
/// The swap button for the offhand (the F key).
const OFFHAND_BUTTON: u8 = 40;
/// A guard for the crafting loops of shift- and ctrl-Q clicks.
const MAX_CRAFTS: usize = 64;

/// The shape of a window: which slots hold what.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// The player inventory: result, 2x2 grid, armor, main, hotbar, offhand.
    Inventory,
    /// A crafting table: result, 3x3 grid, then the player's main inventory and hotbar.
    Crafting,
    /// A furnace: input, fuel, output, then main inventory and hotbar.
    Furnace(Cooker),
    /// A chest-like container with this many slots, then main inventory and hotbar.
    Chest(usize),
    /// A shulker box: 27 slots that take no shulker box.
    ShulkerBox,
    /// A crafter, with a bit for each slot that is off and takes nothing.
    Crafter(u16),
    /// An enchanting table: the item, the lapis, then main inventory and hotbar.
    Enchanting,
    /// An anvil: left and right inputs, the result, then main inventory and hotbar.
    Anvil,
    /// A grindstone: two inputs, the result, then main inventory and hotbar.
    Grindstone,
    /// A stonecutter: the input, the result, then main inventory and hotbar.
    Stonecutter,
    /// A smithing table: template, base, addition, result, then main inventory and
    /// hotbar.
    Smithing,
    /// A brewing stand: three bottles, the ingredient, the fuel, then main inventory
    /// and hotbar.
    Brewing,
    /// A villager's trading screen: two payment slots, the result, then main inventory
    /// and hotbar.
    Merchant,
    /// A cartography table: map slot, material slot, result slot, then main inventory
    /// and hotbar.
    Cartography,
    /// A beacon: one payment slot, then main inventory and hotbar.
    Beacon,
    /// A loom: banner, dye, pattern item, result, then main inventory and hotbar.
    Loom,
    /// A horse's inventory: saddle, body (horse armour or a llama's carpet), then the
    /// slots of its chest, then main inventory and hotbar.
    Horse(HorseSlots),
}

/// What a horse's inventory window takes: whether its saddle slot is in use, what its
/// body slot takes, and how many chest slots follow them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HorseSlots {
    pub saddle: bool,
    pub body: HorseBody,
    pub chest: usize,
}

/// What a horse wears in its body slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HorseBody {
    /// Nothing (donkeys, mules, camels, skeleton horses).
    None,
    /// Horse armour (horses and zombie horses).
    Armor,
    /// A wool carpet (llamas).
    Carpet,
}

impl HorseBody {
    /// Whether `stack` may go in a body slot of this kind.
    pub fn takes(self, stack: &Stack) -> bool {
        let Some(info) = stack.info() else {
            return false;
        };
        match self {
            HorseBody::None => false,
            HorseBody::Armor => info.name.ends_with("_horse_armor"),
            HorseBody::Carpet => {
                levitas_registry::item_has_tag(info.name, "minecraft:wool_carpets")
            }
        }
    }
}

/// A trade as the trading screen offers it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trade {
    pub buy: Stack,
    pub buy_b: Stack,
    pub sell: Stack,
    /// Trades left before it sells out.
    pub left: i32,
}

impl Trade {
    /// Whether `a` and `b` pay for it.
    pub fn paid_by(&self, a: Stack, b: Stack) -> bool {
        let covers = |have: Stack, cost: Stack| {
            if cost.is_empty() {
                have.is_empty()
            } else {
                have.item == cost.item && have.potion == cost.potion && have.count >= cost.count
            }
        };
        self.left > 0 && covers(a, self.buy) && covers(b, self.buy_b)
    }
}

/// What taking a result costs or gives, settled by the world after the click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Used {
    /// Levels paid at an anvil.
    Levels(i32),
    /// Experience a grindstone gives back, before its random part.
    Experience(i32),
    /// Times a villager's trade (by index) was made.
    Trade { index: usize, times: i32 },
    /// Cartography table craft performed.
    Cartography,
}

impl Layout {
    fn container_len(self) -> usize {
        match self {
            Layout::Inventory => 9,
            Layout::Crafting => 10,
            Layout::Furnace(_) => 3,
            Layout::Chest(n) => n,
            Layout::ShulkerBox => 27,
            Layout::Crafter(_) => 9,
            Layout::Enchanting => 2,
            Layout::Anvil | Layout::Grindstone => 3,
            Layout::Stonecutter => 2,
            Layout::Smithing => 4,
            Layout::Brewing => 5,
            Layout::Merchant | Layout::Cartography => 3,
            Layout::Beacon => 1,
            Layout::Loom => 4,
            Layout::Horse(h) => 2 + h.chest,
        }
    }

    #[cfg(test)]
    pub fn len(self) -> usize {
        match self {
            Layout::Inventory => 46,
            _ => self.container_len() + 36,
        }
    }

    fn main(self) -> Range<usize> {
        let start = self.container_len();
        start..start + 27
    }

    fn hotbar(self) -> Range<usize> {
        let start = self.container_len() + 27;
        start..start + 9
    }

    pub fn result_slot(self) -> Option<usize> {
        match self {
            Layout::Inventory | Layout::Crafting => Some(0),
            Layout::Anvil | Layout::Grindstone | Layout::Cartography => Some(2),
            Layout::Stonecutter => Some(1),
            Layout::Smithing => Some(3),
            Layout::Merchant => Some(2),
            Layout::Loom => Some(3),
            _ => None,
        }
    }

    /// The crafting grid's slots and side length.
    fn grid(self) -> Option<(Range<usize>, usize)> {
        match self {
            Layout::Inventory => Some((1..5, 2)),
            Layout::Crafting => Some((1..10, 3)),
            _ => None,
        }
    }

    /// The armor slot an item is worn in, for the player inventory.
    fn armor_slot(self, stack: &Stack) -> Option<usize> {
        if self != Layout::Inventory {
            return None;
        }
        match stack.info()?.equip_slot? {
            "head" => Some(5),
            "chest" => Some(6),
            "legs" => Some(7),
            "feet" => Some(8),
            _ => None,
        }
    }

    fn may_place(self, slot: usize, stack: &Stack) -> bool {
        if Some(slot) == self.result_slot() {
            return false;
        }
        match self {
            Layout::ShulkerBox if slot < 27 => stack
                .info()
                .is_none_or(|i| !i.name.ends_with("shulker_box")),
            Layout::Crafter(off) if slot < 9 => off & (1 << slot) == 0,
            Layout::Inventory if (5..9).contains(&slot) => self.armor_slot(stack) == Some(slot),
            Layout::Furnace(_) if slot == 2 => false,
            Layout::Furnace(_) if slot == 1 => fuel_ticks(stack.item) > 0 || is_bucket(stack),
            Layout::Enchanting if slot == 1 => is_lapis(stack),
            Layout::Beacon if slot == 0 => is_beacon_payment(stack),
            Layout::Loom => match slot {
                0 => is_banner(stack),
                1 => crate::banners::dye_color(stack.item).is_some(),
                2 => is_pattern_item(stack),
                _ => true,
            },
            Layout::Brewing => match slot {
                0..=2 => potions::is_potion(*stack) || is_glass_bottle(stack),
                3 => potions::is_ingredient(*stack),
                4 => is_blaze_powder(stack),
                _ => true,
            },
            Layout::Horse(h) => match slot {
                0 => h.saddle && stack.info().is_some_and(|i| i.name == "minecraft:saddle"),
                1 => h.body.takes(stack),
                _ => true,
            },
            _ => true,
        }
    }

    /// How many of `stack` fit in `slot`.
    fn limit(self, slot: usize, stack: &Stack) -> i32 {
        let armor = self == Layout::Inventory && (5..9).contains(&slot);
        let bucket_fuel = matches!(self, Layout::Furnace(_)) && slot == 1 && is_bucket(stack);
        let enchanted = self == Layout::Enchanting && slot == 0;
        let bottle = self == Layout::Brewing && slot < 3;
        let beacon = self == Layout::Beacon && slot == 0;
        let gear = matches!(self, Layout::Horse(_)) && slot < 2;
        if armor || bucket_fuel || enchanted || bottle || beacon || gear {
            1
        } else {
            stack.max_stack()
        }
    }
}

pub fn is_beacon_payment(stack: &Stack) -> bool {
    stack.info().is_some_and(|i| {
        matches!(
            i.name,
            "minecraft:netherite_ingot"
                | "minecraft:emerald"
                | "minecraft:diamond"
                | "minecraft:gold_ingot"
                | "minecraft:iron_ingot"
        )
    })
}

fn is_lapis(stack: &Stack) -> bool {
    stack
        .info()
        .is_some_and(|i| i.name == "minecraft:lapis_lazuli")
}

fn is_bucket(stack: &Stack) -> bool {
    stack.info().is_some_and(|i| i.name == "minecraft:bucket")
}

/// The trade the payment slots pay for, and whether they hold its items the other way
/// round: the one picked if paid, else the first that is.
fn merchant_trade(w: &Window) -> Option<(usize, bool)> {
    let (a, b) = (w.slots[0], w.slots[1]);
    let pays = |i: usize| {
        let t = w.trades.get(i)?;
        if t.paid_by(a, b) {
            Some((i, false))
        } else if t.paid_by(b, a) {
            Some((i, true))
        } else {
            None
        }
    };
    w.choice
        .and_then(pays)
        .or_else(|| (0..w.trades.len()).find_map(pays))
}

fn is_glass_bottle(stack: &Stack) -> bool {
    stack
        .info()
        .is_some_and(|i| i.name == "minecraft:glass_bottle")
}

fn is_blaze_powder(stack: &Stack) -> bool {
    stack
        .info()
        .is_some_and(|i| i.name == "minecraft:blaze_powder")
}

/// What a crafting ingredient leaves behind in the grid (a bucket from milk, ...).
fn is_banner(stack: &Stack) -> bool {
    stack
        .info()
        .is_some_and(|i| crate::banners::banner_color(i.name).is_some())
}

fn is_pattern_item(stack: &Stack) -> bool {
    stack
        .info()
        .is_some_and(|i| i.name.ends_with("_banner_pattern"))
}

pub(crate) fn crafting_remainder(item: i32) -> Option<i32> {
    let remainder = match ItemInfo::get(item)?.name {
        "minecraft:milk_bucket"
        | "minecraft:water_bucket"
        | "minecraft:lava_bucket"
        | "minecraft:powder_snow_bucket" => "minecraft:bucket",
        "minecraft:honey_bottle" | "minecraft:dragon_breath" => "minecraft:glass_bottle",
        _ => return None,
    };
    ItemInfo::id_of(remainder)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Click {
    pub slot: i16,
    pub button: u8,
    pub mode: i32,
}

/// A drag (quick craft) in progress: its kind (0 left, 1 right, 2 middle) and the slots
/// it has passed over.
#[derive(Debug, Default)]
pub struct Drag {
    kind: Option<u8>,
    slots: Vec<usize>,
}

/// The window being clicked in.
pub struct Window<'a> {
    pub layout: Layout,
    pub slots: &'a mut [Stack],
    pub carried: &'a mut Stack,
    /// The player's offhand, for windows that do not show it (number-key swaps with F).
    pub offhand: &'a mut Stack,
    pub drag: &'a mut Drag,
    pub creative: bool,
    pub recipes: &'a Recipes,
    /// The player's experience level, for paying at an anvil.
    pub xp_level: i32,
    /// Set when taking a result cost levels or gave experience.
    pub used: Option<Used>,
    /// The stonecutter recipe picked, as an index into the options for its input.
    pub choice: Option<usize>,
    /// A villager's trades, for its trading screen.
    pub trades: Vec<Trade>,
    /// The scale and locked state of the maps in the window, by map ID, for the
    /// cartography table.
    pub maps: levitas_world::hash::HashMap<i32, (u8, bool)>,
    /// The name typed into an anvil's box.
    pub rename: Option<&'a str>,
    /// Results taken from a crafting grid, stonecutter or smithing table, for the
    /// crafted statistics.
    pub crafted: Vec<Crafted>,
    /// What the player knows, when only that can be crafted (`limited_crafting`).
    pub known: Option<&'a RecipeBook>,
    /// The item picked in a bundle by scrolling: the bundle's slot and the item's place.
    pub picked: Option<(usize, usize)>,
}

/// One craft of a crafting grid, stonecutter or smithing table.
pub struct Crafted {
    pub result: Stack,
    pub recipe: Option<u16>,
    /// What went into it, one of each.
    pub ingredients: Vec<Stack>,
}

/// What a crafting grid makes for someone who may craft all, or just what is `known`.
pub fn crafted(
    recipes: &Recipes,
    grid: &[Stack],
    size: usize,
    known: Option<&RecipeBook>,
) -> Stack {
    recipes
        .find(grid, size)
        .filter(|&(_, id)| known.is_none_or(|book| book.allows(id)))
        .map_or(Stack::EMPTY, |(made, _)| made)
}

/// Applies one click. Returns the stacks the player threw out.
pub fn click(w: &mut Window, c: Click) -> Vec<Stack> {
    let mut thrown = Vec::new();
    let slot = usize::try_from(c.slot).ok().filter(|&s| s < w.slots.len());
    if c.mode != QUICK_CRAFT && w.drag.kind.is_some() {
        *w.drag = Drag::default();
    }
    match (c.mode, slot) {
        (PICKUP, None) if c.slot == OUTSIDE => {
            if !w.carried.is_empty() {
                let amount = if c.button == 0 { w.carried.count } else { 1 };
                thrown.push(w.carried.with_count(amount));
                *w.carried = w.carried.with_count(w.carried.count - amount);
            }
        }
        (PICKUP, Some(s)) => pickup(w, s, c.button == 0),
        (QUICK_MOVE, Some(s)) => quick_move(w, s),
        (SWAP, Some(s)) => swap(w, s, c.button),
        (CLONE, Some(s)) => {
            let stack = w.slots[s];
            if w.creative && w.carried.is_empty() && !stack.is_empty() {
                *w.carried = stack.with_count(stack.max_stack());
            }
        }
        (THROW, Some(s)) if w.carried.is_empty() => {
            if Some(s) == w.layout.result_slot() {
                let times = if c.button == 1 { MAX_CRAFTS } else { 1 };
                for _ in 0..times {
                    let taken = take_result(w);
                    if taken.is_empty() {
                        break;
                    }
                    thrown.push(taken);
                }
            } else {
                let stack = w.slots[s];
                let amount = if c.button == 0 { 1 } else { stack.count };
                if !stack.is_empty() {
                    thrown.push(stack.with_count(amount));
                    w.slots[s] = stack.with_count(stack.count - amount);
                }
            }
        }
        (QUICK_CRAFT, _) => drag(w, slot, c.button),
        (PICKUP_ALL, Some(s)) if c.button == 0 => collect(w, s),
        _ => {}
    }
    refresh_result(w);
    thrown
}

/// Recomputes the result from the inputs: a crafting grid's, or an anvil's or
/// grindstone's. An anvil shows nothing the player cannot pay for.
fn refresh_result(w: &mut Window) {
    match w.layout {
        Layout::Anvil => {
            let affordable = |r: &repair::AnvilResult| {
                w.creative || (r.cost < repair::TOO_EXPENSIVE && r.cost <= w.xp_level)
            };
            w.slots[2] = repair::anvil_named(w.slots[0], w.slots[1], w.rename)
                .filter(affordable)
                .map_or(Stack::EMPTY, |r| r.result);
        }
        Layout::Grindstone => {
            w.slots[2] = repair::grindstone(w.slots[0], w.slots[1]).map_or(Stack::EMPTY, |r| r.0);
        }
        Layout::Smithing => {
            w.slots[3] = w.recipes.smithing(w.slots[0], w.slots[1], w.slots[2]);
        }
        Layout::Merchant => {
            w.slots[2] = match merchant_trade(w) {
                Some((index, _)) => w.trades[index].sell,
                None => Stack::EMPTY,
            };
        }
        Layout::Stonecutter => {
            let options = w.recipes.stonecutting(w.slots[0].item);
            w.slots[1] = match w.choice {
                Some(i) if !w.slots[0].is_empty() => options.get(i).copied().unwrap_or_default(),
                _ => Stack::EMPTY,
            };
        }
        Layout::Loom => {
            w.slots[3] = crate::banners::loom_result(w.slots[0], w.slots[1], w.slots[2], w.choice);
        }
        Layout::Cartography => {
            let state = w.slots[0].map_id.and_then(|id| w.maps.get(&id).copied());
            w.slots[2] = cartography_recipe(w.slots[0], w.slots[1], state);
        }
        _ => {
            if let Some((grid, size)) = w.layout.grid() {
                w.slots[0] = crafted(w.recipes, &w.slots[grid], size, w.known);
            }
        }
    }
}

/// The level cost of the anvil's current result, for showing on the screen.
pub fn anvil_cost(slots: &[Stack], rename: Option<&str>) -> i32 {
    repair::anvil_named(slots[0], slots[1], rename).map_or(0, |r| r.cost)
}

/// The result of a cartography table from its map and modifier, as in Java Edition: a
/// filled map cloned with an empty map, zoomed out with paper (up to the largest scale,
/// and not once locked) or locked with a plain glass pane (once). `state` is the map's
/// scale and whether it is locked, when known.
pub fn cartography_recipe(map: Stack, material: Stack, state: Option<(u8, bool)>) -> Stack {
    if map.is_empty() {
        return Stack::EMPTY;
    }
    let map_name = map.info().map_or("", |i| i.name);
    let mat_name = material.info().map_or("", |i| i.name);
    let is_glass_pane = mat_name == "minecraft:glass_pane";
    let (scale, locked) = state.unwrap_or((0, false));

    // Cloning: any map in #clonable_maps (explorer maps too) and an empty map make two.
    let clonable = levitas_registry::TagRegistry::get("minecraft:item").is_some_and(|t| {
        t.members("minecraft:clonable_maps")
            .contains(&i64::from(map.item))
    });
    if clonable && map.map_id.is_some() && mat_name == "minecraft:map" {
        return map.with_count(2);
    }
    if map_name == "minecraft:filled_map" {
        // Locking and zooming out: the result shows what will happen; taking it makes
        // the new map (see `World::finish_map_posts`).
        if is_glass_pane && !locked {
            let mut locked = map.with_count(1);
            locked.map_post = Some(crate::inventory::MAP_LOCK);
            return locked;
        }
        if mat_name == "minecraft:paper" && !locked && scale < crate::world::MAX_MAP_SCALE {
            let mut zoomed = map.with_count(1);
            zoomed.map_post = Some(crate::inventory::MAP_SCALE);
            return zoomed;
        }
    }
    // A single paper making an empty map, and an empty map with a compass, are
    // Bedrock Edition only.
    Stack::EMPTY
}

/// Takes the result: one craft, using up one of each ingredient, or an anvil's or
/// grindstone's work, using up their inputs.
fn take_result(w: &mut Window) -> Stack {
    match w.layout {
        Layout::Anvil => {
            let Some(r) = repair::anvil_named(w.slots[0], w.slots[1], w.rename) else {
                return Stack::EMPTY;
            };
            if w.slots[2].is_empty() {
                return Stack::EMPTY;
            }
            w.slots[0] = w.slots[0].with_count(w.slots[0].count - r.result.count);
            w.slots[1] = w.slots[1].with_count(w.slots[1].count - r.uses);
            w.used = Some(Used::Levels(r.cost));
            refresh_result(w);
            return r.result;
        }
        Layout::Merchant => {
            let Some((index, swapped)) = merchant_trade(w) else {
                return Stack::EMPTY;
            };
            let trade = w.trades[index];
            let (a, b) = if swapped { (1, 0) } else { (0, 1) };
            w.slots[a] = w.slots[a].with_count(w.slots[a].count - trade.buy.count);
            w.slots[b] = w.slots[b].with_count(w.slots[b].count - trade.buy_b.count);
            w.trades[index].left -= 1;
            w.used = match w.used {
                Some(Used::Trade { index: i, times }) if i == index => Some(Used::Trade {
                    index,
                    times: times + 1,
                }),
                _ => Some(Used::Trade { index, times: 1 }),
            };
            refresh_result(w);
            return trade.sell;
        }
        Layout::Smithing => {
            let result = w.slots[3];
            if result.is_empty() {
                return Stack::EMPTY;
            }
            w.crafted.push(Crafted {
                result,
                recipe: w.recipes.smithing_id(w.slots[0], w.slots[1], w.slots[2]),
                ingredients: w.slots[..3].iter().map(|s| s.with_count(1)).collect(),
            });
            for slot in w.slots.iter_mut().take(3) {
                *slot = slot.with_count(slot.count - 1);
            }
            refresh_result(w);
            return result;
        }
        Layout::Loom => {
            let result = w.slots[3];
            if result.is_empty() {
                return Stack::EMPTY;
            }
            // The banner and the dye are used; the pattern item stays.
            for slot in w.slots.iter_mut().take(2) {
                *slot = slot.with_count(slot.count - 1);
            }
            refresh_result(w);
            return result;
        }
        Layout::Stonecutter => {
            let result = w.slots[1];
            if result.is_empty() {
                return Stack::EMPTY;
            }
            w.crafted.push(Crafted {
                result,
                recipe: w
                    .choice
                    .and_then(|c| w.recipes.stonecutting_id(w.slots[0].item, c)),
                ingredients: vec![w.slots[0].with_count(1)],
            });
            w.slots[0] = w.slots[0].with_count(w.slots[0].count - 1);
            if w.slots[0].is_empty() {
                w.choice = None;
            }
            refresh_result(w);
            return result;
        }
        Layout::Grindstone => {
            let Some((result, xp)) = repair::grindstone(w.slots[0], w.slots[1]) else {
                return Stack::EMPTY;
            };
            for slot in w.slots.iter_mut().take(2) {
                *slot = slot.with_count(slot.count - 1);
            }
            w.used = Some(Used::Experience(xp));
            refresh_result(w);
            return result;
        }
        Layout::Cartography => {
            let result = w.slots[2];
            if result.is_empty() {
                return Stack::EMPTY;
            }
            for slot in w.slots.iter_mut().take(2) {
                if !slot.is_empty() {
                    *slot = slot.with_count(slot.count - 1);
                }
            }
            w.used = Some(Used::Cartography);
            refresh_result(w);
            return result;
        }
        _ => {}
    }
    let Some((grid, size)) = w.layout.grid() else {
        return Stack::EMPTY;
    };
    let result = w.slots[0];
    if result.is_empty() {
        return Stack::EMPTY;
    }
    w.crafted.push(Crafted {
        result,
        recipe: w.recipes.find(&w.slots[grid.clone()], size).map(|r| r.1),
        ingredients: w.slots[grid.clone()]
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| s.with_count(1))
            .collect(),
    });
    for i in grid {
        let s = w.slots[i];
        if s.is_empty() {
            continue;
        }
        // Book cloning leaves the original book in the grid.
        if s.is_written_book() && result.is_written_book() {
            continue;
        }
        if s.patterns.is_some() && s.patterns == result.patterns && s.item == result.item {
            continue;
        }
        w.slots[i] = match crafting_remainder(s.item) {
            Some(remainder) if s.count == 1 => Stack::new(remainder, 1),
            _ => s.with_count(s.count - 1),
        };
    }
    refresh_result(w);
    result
}

/// Clicks with or on a bundle: a left click puts items in, a right click takes one out.
/// Returns whether the click did either.
fn use_bundle(w: &mut Window, s: usize, left: bool) -> bool {
    let (slot, carried) = (w.slots[s], *w.carried);
    if crate::bundles::is_bundle(&carried) {
        if left && !slot.is_empty() {
            let moved = crate::bundles::insert(w.carried, &slot);
            w.slots[s] = slot.with_count(slot.count - moved);
            return true;
        }
        if !left && slot.is_empty() {
            let mut bundle = carried;
            let Some(out) = crate::bundles::take(&mut bundle, None) else {
                return false;
            };
            if w.layout.may_place(s, &out) {
                let put = out.count.min(w.layout.limit(s, &out));
                w.slots[s] = out.with_count(put);
                // What does not go there goes back in, first again.
                crate::bundles::put_back(&mut bundle, out.with_count(out.count - put));
                *w.carried = bundle;
            }
            return true;
        }
    }
    if crate::bundles::is_bundle(&slot) {
        if left && !carried.is_empty() && w.layout.may_place(s, &slot) {
            let moved = crate::bundles::insert(&mut w.slots[s], &carried);
            *w.carried = carried.with_count(carried.count - moved);
            return true;
        }
        if !left && carried.is_empty() {
            let picked = w.picked.filter(|p| p.0 == s).map(|p| p.1);
            if let Some(out) = crate::bundles::take(&mut w.slots[s], picked) {
                *w.carried = out;
                return true;
            }
        }
    }
    false
}

fn pickup(w: &mut Window, s: usize, left: bool) {
    let layout = w.layout;
    if Some(s) == layout.result_slot() {
        let result = w.slots[s];
        let fits = w.carried.is_empty()
            || (w.carried.same_kind(&result)
                && w.carried.count + result.count <= w.carried.max_stack());
        if !result.is_empty() && fits {
            let taken = take_result(w);
            let count = if w.carried.is_empty() {
                0
            } else {
                w.carried.count
            };
            *w.carried = taken.with_count(count + taken.count);
        }
        return;
    }
    if use_bundle(w, s, left) {
        return;
    }
    let slot = w.slots[s];
    let carried = *w.carried;
    if carried.is_empty() {
        if !slot.is_empty() {
            let take = if left {
                slot.count
            } else {
                (slot.count + 1) / 2
            };
            *w.carried = slot.with_count(take);
            w.slots[s] = slot.with_count(slot.count - take);
        }
    } else if layout.may_place(s, &carried) {
        let limit = layout.limit(s, &carried);
        let wanted = if left { carried.count } else { 1 };
        if slot.is_empty() {
            let put = wanted.min(limit);
            w.slots[s] = carried.with_count(put);
            *w.carried = carried.with_count(carried.count - put);
        } else if slot.same_kind(&carried) {
            let put = wanted.min(limit - slot.count).max(0);
            w.slots[s] = slot.with_count(slot.count + put);
            *w.carried = carried.with_count(carried.count - put);
        } else if carried.count <= limit {
            w.slots[s] = carried;
            *w.carried = slot;
        }
    } else if slot.same_kind(&carried) {
        // A slot that takes nothing (furnace output): its items join the cursor.
        let take = slot.count.min(carried.max_stack() - carried.count).max(0);
        *w.carried = carried.with_count(carried.count + take);
        w.slots[s] = slot.with_count(slot.count - take);
    }
}

/// Moves `stack` into `range` (backwards if `reverse`): onto matching stacks first, then
/// into the first empty slot that takes it. Returns what is left.
fn move_into(w: &mut Window, mut stack: Stack, range: Range<usize>, reverse: bool) -> Stack {
    let order: Vec<usize> = if reverse {
        range.rev().collect()
    } else {
        range.collect()
    };
    if stack.max_stack() > 1 {
        for &i in &order {
            let s = w.slots[i];
            if stack.is_empty() {
                break;
            }
            if !s.is_empty() && s.same_kind(&stack) && w.layout.may_place(i, &stack) {
                let room = (w.layout.limit(i, &stack) - s.count).max(0);
                let moved = room.min(stack.count);
                w.slots[i] = s.with_count(s.count + moved);
                stack = stack.with_count(stack.count - moved);
            }
        }
    }
    if !stack.is_empty() {
        let empty = order
            .into_iter()
            .find(|&i| w.slots[i].is_empty() && w.layout.may_place(i, &stack));
        if let Some(i) = empty {
            let put = stack.count.min(w.layout.limit(i, &stack));
            w.slots[i] = stack.with_count(put);
            stack = stack.with_count(stack.count - put);
        }
    }
    stack
}

/// Shift-click: where a stack goes depends on the window and where it came from.
fn quick_move(w: &mut Window, s: usize) {
    let layout = w.layout;
    let player = layout.main().start..layout.hotbar().end;
    if Some(s) == layout.result_slot() {
        // Craft again and again while the whole result fits in the inventory.
        for _ in 0..MAX_CRAFTS {
            let result = w.slots[s];
            if result.is_empty() {
                break;
            }
            let saved: Vec<Stack> = w.slots[player.clone()].to_vec();
            if !move_into(w, result, player.clone(), true).is_empty() {
                w.slots[player.clone()].copy_from_slice(&saved);
                break;
            }
            take_result(w);
            if !w.slots[s].same_kind(&result) {
                break;
            }
        }
        return;
    }
    let stack = w.slots[s];
    if stack.is_empty() {
        return;
    }
    let (main, hotbar) = (layout.main(), layout.hotbar());
    let in_player = player.contains(&s);
    let rest = match layout {
        Layout::Inventory => {
            if in_player {
                match layout.armor_slot(&stack) {
                    Some(armor) if w.slots[armor].is_empty() => {
                        move_into(w, stack, armor..armor + 1, false)
                    }
                    _ if main.contains(&s) => move_into(w, stack, hotbar, false),
                    _ => move_into(w, stack, main, false),
                }
            } else {
                // Grid, armor and offhand go to the inventory.
                move_into(w, stack, 9..45, false)
            }
        }
        Layout::Crafting => {
            if in_player {
                let rest = move_into(w, stack, 1..10, false);
                if rest != stack {
                    rest
                } else if main.contains(&s) {
                    move_into(w, stack, hotbar, false)
                } else {
                    move_into(w, stack, main, false)
                }
            } else {
                move_into(w, stack, player, false)
            }
        }
        Layout::Furnace(kind) => {
            if s == 2 {
                move_into(w, stack, player, true)
            } else if !in_player {
                move_into(w, stack, player, false)
            } else if w.recipes.cooking(kind, stack.item).is_some() {
                move_into(w, stack, 0..1, false)
            } else if fuel_ticks(stack.item) > 0 {
                move_into(w, stack, 1..2, false)
            } else if main.contains(&s) {
                move_into(w, stack, hotbar, false)
            } else {
                move_into(w, stack, main, false)
            }
        }
        Layout::Chest(_) | Layout::ShulkerBox | Layout::Crafter(_) => {
            let n = layout.container_len();
            if in_player {
                move_into(w, stack, 0..n, false)
            } else {
                move_into(w, stack, player, true)
            }
        }
        Layout::Merchant => {
            if !in_player {
                move_into(w, stack, player, true)
            } else {
                let rest = move_into(w, stack, 0..2, false);
                if rest != stack {
                    rest
                } else if main.contains(&s) {
                    move_into(w, stack, hotbar, false)
                } else {
                    move_into(w, stack, main, false)
                }
            }
        }
        Layout::Brewing => {
            if !in_player {
                move_into(w, stack, player, true)
            } else if is_blaze_powder(&stack) {
                // Blaze powder fuels first, then brews.
                let rest = move_into(w, stack, 4..5, false);
                if rest.is_empty() {
                    rest
                } else {
                    move_into(w, rest, 3..4, false)
                }
            } else if potions::is_ingredient(stack) {
                move_into(w, stack, 3..4, false)
            } else if potions::is_potion(stack) {
                move_into(w, stack, 0..3, false)
            } else if main.contains(&s) {
                move_into(w, stack, hotbar, false)
            } else {
                move_into(w, stack, main, false)
            }
        }
        Layout::Smithing => {
            if !in_player {
                move_into(w, stack, player, true)
            } else if let Some(slot) = w.recipes.smithing_slot(stack.item) {
                move_into(w, stack, slot..slot + 1, false)
            } else if main.contains(&s) {
                move_into(w, stack, hotbar, false)
            } else {
                move_into(w, stack, main, false)
            }
        }
        Layout::Stonecutter => {
            if !in_player {
                move_into(w, stack, player, true)
            } else if !w.recipes.stonecutting(stack.item).is_empty() {
                move_into(w, stack, 0..1, false)
            } else if main.contains(&s) {
                move_into(w, stack, hotbar, false)
            } else {
                move_into(w, stack, main, false)
            }
        }
        Layout::Anvil | Layout::Grindstone | Layout::Cartography => {
            if !in_player {
                move_into(w, stack, player, true)
            } else {
                let rest = move_into(w, stack, 0..2, false);
                if rest != stack {
                    rest
                } else if main.contains(&s) {
                    move_into(w, stack, hotbar, false)
                } else {
                    move_into(w, stack, main, false)
                }
            }
        }
        Layout::Enchanting => {
            if !in_player {
                move_into(w, stack, player, true)
            } else if is_lapis(&stack) {
                move_into(w, stack, 1..2, false)
            } else if w.slots[0].is_empty() {
                move_into(w, stack, 0..1, false)
            } else if main.contains(&s) {
                move_into(w, stack, hotbar, false)
            } else {
                move_into(w, stack, main, false)
            }
        }
        Layout::Loom => {
            let target = if is_banner(&stack) {
                Some(0)
            } else if crate::banners::dye_color(stack.item).is_some() {
                Some(1)
            } else if is_pattern_item(&stack) {
                Some(2)
            } else {
                None
            };
            if !in_player {
                move_into(w, stack, player, true)
            } else if let Some(t) = target {
                move_into(w, stack, t..t + 1, false)
            } else if main.contains(&s) {
                move_into(w, stack, hotbar, false)
            } else {
                move_into(w, stack, main, false)
            }
        }
        Layout::Horse(h) => {
            if !in_player {
                move_into(w, stack, player, true)
            } else {
                // Gear goes on first (body, then saddle), then into the chest.
                let mut rest = stack;
                for gear in [1, 0] {
                    if rest == stack && w.slots[gear].is_empty() {
                        rest = move_into(w, rest, gear..gear + 1, false);
                    }
                }
                if rest == stack && h.chest > 0 {
                    rest = move_into(w, stack, 2..2 + h.chest, false);
                }
                // A full chest (or none) leaves it to go between main and hotbar.
                if rest != stack {
                    rest
                } else if main.contains(&s) {
                    move_into(w, stack, hotbar, false)
                } else {
                    move_into(w, stack, main, false)
                }
            }
        }
        Layout::Beacon => {
            if !in_player {
                move_into(w, stack, player, true)
            } else if is_beacon_payment(&stack) && w.slots[0].is_empty() {
                move_into(w, stack, 0..1, false)
            } else if main.contains(&s) {
                move_into(w, stack, hotbar, false)
            } else {
                move_into(w, stack, main, false)
            }
        }
    };
    w.slots[s] = rest;
}

/// Number keys swap a slot with a hotbar slot; F swaps it with the offhand.
fn swap(w: &mut Window, s: usize, button: u8) {
    let layout = w.layout;
    let hotbar_slot = match button {
        b @ 0..=8 => Some(layout.hotbar().start + usize::from(b)),
        OFFHAND_BUTTON if layout == Layout::Inventory => Some(45),
        OFFHAND_BUTTON => None, // the offhand is outside this window
        _ => return,
    };
    if hotbar_slot == Some(s) {
        return;
    }
    let held = hotbar_slot.map_or(*w.offhand, |h| w.slots[h]);
    let set_held = |w: &mut Window, stack: Stack| match hotbar_slot {
        Some(h) => w.slots[h] = stack,
        None => *w.offhand = stack,
    };
    if Some(s) == layout.result_slot() {
        if held.is_empty() {
            let taken = take_result(w);
            set_held(w, taken);
        }
        return;
    }
    let slot = w.slots[s];
    if held.is_empty() {
        set_held(w, slot);
        w.slots[s] = Stack::EMPTY;
    } else if layout.may_place(s, &held) {
        let limit = layout.limit(s, &held);
        if slot.is_empty() {
            let put = held.count.min(limit);
            w.slots[s] = held.with_count(put);
            set_held(w, held.with_count(held.count - put));
        } else if held.count <= limit {
            w.slots[s] = held;
            set_held(w, slot);
        }
    }
}

/// Dragging the cursor stack over slots spreads it: evenly (left), one each (right) or
/// a full stack each (middle, creative).
fn drag(w: &mut Window, slot: Option<usize>, button: u8) {
    let (stage, kind) = (button & 3, (button >> 2) & 3);
    match stage {
        0 => {
            *w.drag = Drag::default();
            if !w.carried.is_empty() && (kind < 2 || (kind == 2 && w.creative)) {
                w.drag.kind = Some(kind);
            }
        }
        1 => {
            let (Some(k), Some(s)) = (w.drag.kind, slot) else {
                *w.drag = Drag::default();
                return;
            };
            let target = w.slots[s];
            let fits = (target.is_empty() || target.same_kind(w.carried))
                && w.layout.may_place(s, w.carried)
                && (k == 2 || w.carried.count as usize > w.drag.slots.len());
            if fits && !w.drag.slots.contains(&s) {
                w.drag.slots.push(s);
            }
        }
        2 => {
            let done = std::mem::take(w.drag);
            let Some(k) = done.kind else {
                return;
            };
            if done.slots.len() == 1 && k < 2 {
                pickup(w, done.slots[0], k == 0);
                return;
            }
            let source = *w.carried;
            let mut left = source.count;
            let per = match k {
                0 => source.count / done.slots.len().max(1) as i32,
                1 => 1,
                _ => source.max_stack(),
            };
            for &s in &done.slots {
                let target = w.slots[s];
                if !(target.is_empty() || target.same_kind(&source)) {
                    continue;
                }
                let existing = if target.is_empty() { 0 } else { target.count };
                let mut add = (existing + per).min(w.layout.limit(s, &source)) - existing;
                if k < 2 {
                    add = add.min(left);
                    left -= add;
                }
                w.slots[s] = source.with_count(existing + add);
            }
            if k < 2 {
                *w.carried = source.with_count(left);
            }
        }
        _ => *w.drag = Drag::default(),
    }
}

/// Double-click: gathers stacks matching the cursor, partial stacks first.
fn collect(w: &mut Window, s: usize) {
    let carried = *w.carried;
    if carried.is_empty() || !w.slots[s].is_empty() {
        return;
    }
    let max = carried.max_stack();
    let mut count = carried.count;
    for full_stacks_too in [false, true] {
        for i in 0..w.slots.len() {
            if count >= max {
                break;
            }
            let stack = w.slots[i];
            let partial = stack.count < stack.max_stack();
            if Some(i) == w.layout.result_slot()
                || stack.is_empty()
                || !stack.same_kind(&carried)
                || !(partial || full_stacks_too)
            {
                continue;
            }
            let take = stack.count.min(max - count);
            count += take;
            w.slots[i] = stack.with_count(stack.count - take);
        }
    }
    *w.carried = carried.with_count(count);
}

#[cfg(test)]
mod tests;
