//! Containers: the player inventory with its 2x2 crafting grid, crafting tables, chests,
//! barrels and furnaces.
//!
//! Clicks are not simulated on the server yet. The client reports the slots a click
//! changed; the server applies them only if no items appeared out of nowhere. The one
//! exception is taking a crafting result, which must also use up the ingredients.

use levitas_nbt::Compound;
use levitas_registry::{block_entity_type, menu, BlockInfo, STATE_BLOCK};

use super::*;
use crate::blocks;
use crate::click;
use crate::inventory::{items_from_nbt, items_to_nbt};
use crate::recipes::{fuel_remainder, fuel_ticks, Cooker};

const CHEST_SLOTS: usize = 27;
const FURNACE_INPUT: usize = 0;
const FURNACE_FUEL: usize = 1;
const FURNACE_OUTPUT: usize = 2;
/// Window IDs cycle through 1..=100 like vanilla's.
pub(super) const MAX_WINDOW_ID: i32 = 100;
/// Block event that sets how many players have a chest open (it animates the lid).
const BLOCK_EVENT_CHEST_VIEWERS: u8 = 1;
/// The player inventory part of a container window: main inventory then hotbar.
const PLAYER_PART: std::ops::Range<usize> = 9..45;

pub enum BlockEntity {
    Chest(Chest),
    Furnace(Box<Furnace>),
    Campfire(Box<super::campfire::Campfire>),
    /// A block entity holding nothing Levitas tracks (daylight detectors, bells).
    Plain(Plain),
    Spawner(super::spawners::Spawner),
    Vault(Box<super::vaults::Vault>),
    Sign(Box<super::signs::Sign>),
    Brewing(Box<super::brewing::Brewer>),
    Beacon(Box<super::beacon::Beacon>),
    Conduit(Box<super::conduit::Conduit>),
    Brushable(Box<super::archaeology::Brushable>),
    Pot(Box<super::archaeology::Pot>),
    Jukebox(Box<super::jukebox::Jukebox>),
    Crafter(Box<super::crafter::Crafter>),
    Lectern(Box<super::lectern::Lectern>),
    Shelf(Box<super::shelves::Shelf>),
    Banner(Box<Banner>),
    Beehive(Box<super::bees::Beehive>),
    /// A sculk sensor or shrieker.
    Listener(Box<super::vibrations::Listener>),
}

/// A banner's block entity: its layers.
#[derive(Default)]
pub struct Banner {
    pub patterns: Option<u32>,
    viewers: HashSet<i32>,
}

pub struct Plain {
    kind: i32,
    viewers: HashSet<i32>,
}

/// Plain storage: chests, barrels, hoppers, droppers and dispensers.
pub struct Chest {
    /// Block entity type: these blocks share this storage.
    pub kind: i32,
    pub items: Box<[Stack]>,
    viewers: HashSet<i32>,
    /// Ticks until a hopper moves its next item.
    pub cooldown: u32,
    /// The name its item had, shown as the title.
    pub name: Option<&'static str>,
    /// The loot table it was filled from, until a player opens it.
    pub unopened: Option<Box<str>>,
    /// The item predicate of what opens it, if it is locked.
    pub lock: Option<Box<Compound>>,
}

/// Where a container no player opened yet keeps the loot table it was filled from.
const UNOPENED: &str = "levitas:unopened_loot";

/// Slots of a hopper, and of a dropper or dispenser.
pub const HOPPER_SLOTS: usize = 5;
pub const DISPENSER_SLOTS: usize = 9;

#[derive(Default)]
pub struct Furnace {
    kind: Cooker,
    items: [Stack; 3],
    /// Ticks left on the current fuel, and the fuel's full burn time.
    burn_left: i32,
    burn_total: i32,
    cook: i32,
    cook_total: i32,
    viewers: HashSet<i32>,
    /// What was cooked, by recipe and how often, since a player took the result: that is
    /// when they learn the recipes and get the experience.
    pub used: Vec<(u16, i32)>,
    /// Recipes used that there are none of any more, kept as saved.
    used_unknown: Vec<(String, i32)>,
    /// Experience saved by Levitas before it kept the recipes.
    pub experience: f32,
}

impl BlockEntity {
    /// The vanilla saved form, as stored in a chunk's `block_entities` list.
    pub fn to_nbt(&self, pos: BlockPos) -> Compound {
        let (id, items) = match self {
            BlockEntity::Chest(c) if c.kind == block_entity_type::BARREL => {
                ("minecraft:barrel", &c.items[..])
            }
            BlockEntity::Chest(c) if c.kind == block_entity_type::TRAPPED_CHEST => {
                ("minecraft:trapped_chest", &c.items[..])
            }
            BlockEntity::Chest(c) if c.kind == block_entity_type::HOPPER => {
                ("minecraft:hopper", &c.items[..])
            }
            BlockEntity::Chest(c) if c.kind == block_entity_type::DROPPER => {
                ("minecraft:dropper", &c.items[..])
            }
            BlockEntity::Chest(c) if c.kind == block_entity_type::DISPENSER => {
                ("minecraft:dispenser", &c.items[..])
            }
            BlockEntity::Chest(c) if c.kind == block_entity_type::SHULKER_BOX => {
                ("minecraft:shulker_box", &c.items[..])
            }
            BlockEntity::Chest(c) => ("minecraft:chest", &c.items[..]),
            BlockEntity::Shelf(s) => (s.id(), &s.items[..]),
            BlockEntity::Furnace(f) => (cooker_id(f.kind), &f.items[..]),
            BlockEntity::Campfire(c) if c.soul => ("minecraft:soul_campfire", &c.items[..]),
            BlockEntity::Campfire(c) => ("minecraft:campfire", &c.items[..]),
            BlockEntity::Plain(p) if p.kind == block_entity_type::BELL => {
                ("minecraft:bell", &[][..])
            }
            BlockEntity::Plain(_) => ("minecraft:daylight_detector", &[][..]),
            BlockEntity::Spawner(_) => ("minecraft:mob_spawner", &[][..]),
            BlockEntity::Vault(_) => ("minecraft:vault", &[][..]),
            BlockEntity::Sign(s) => (s.id(), &[][..]),
            BlockEntity::Brewing(b) => ("minecraft:brewing_stand", &b.items[..]),
            BlockEntity::Beacon(_) => ("minecraft:beacon", &[][..]),
            BlockEntity::Conduit(_) => ("minecraft:conduit", &[][..]),
            BlockEntity::Brushable(_) => ("minecraft:brushable_block", &[][..]),
            BlockEntity::Pot(_) => ("minecraft:decorated_pot", &[][..]),
            BlockEntity::Jukebox(_) => ("minecraft:jukebox", &[][..]),
            BlockEntity::Crafter(c) => ("minecraft:crafter", &c.items[..]),
            BlockEntity::Lectern(_) => ("minecraft:lectern", &[][..]),
            BlockEntity::Banner(_) => ("minecraft:banner", &[][..]),
            BlockEntity::Beehive(_) => ("minecraft:beehive", &[][..]),
            BlockEntity::Listener(l) => (l.id(), &[][..]),
        };
        let mut nbt = Compound::new()
            .with("id", id)
            .with("x", pos.x)
            .with("y", pos.y)
            .with("z", pos.z)
            .with("keepPacked", false);
        if !matches!(
            self,
            BlockEntity::Sign(_)
                | BlockEntity::Beacon(_)
                | BlockEntity::Conduit(_)
                | BlockEntity::Brushable(_)
                | BlockEntity::Pot(_)
                | BlockEntity::Jukebox(_)
                | BlockEntity::Lectern(_)
                | BlockEntity::Banner(_)
                | BlockEntity::Beehive(_)
                | BlockEntity::Listener(_)
                | BlockEntity::Vault(_)
        ) {
            nbt.insert("Items", items_to_nbt(items.iter().copied().enumerate()));
        }
        if let BlockEntity::Chest(c) = self {
            if let Some(name) = c.name {
                nbt.insert("CustomName", crate::names::saved(name));
            }
            if let Some(lock) = &c.lock {
                nbt.insert("lock", (**lock).clone());
            }
            if let Some(table) = &c.unopened {
                nbt.insert(UNOPENED, &**table);
            }
        }
        if let BlockEntity::Shelf(s) = self {
            s.write_nbt(&mut nbt);
        }
        if let BlockEntity::Furnace(f) = self {
            let short = |v: i32| v.clamp(0, i32::from(i16::MAX)) as i16;
            nbt.insert("lit_time_remaining", short(f.burn_left));
            nbt.insert("lit_total_time", short(f.burn_total));
            nbt.insert("cooking_time_spent", short(f.cook));
            if f.experience > 0.0 {
                nbt.insert("levitas:experience", f.experience);
            }
            let mut used = Compound::new();
            for (recipe, times) in &f.used {
                if let Some(name) = super::recipe_book::name_of(*recipe) {
                    used.insert(name, *times);
                }
            }
            for (name, times) in &f.used_unknown {
                used.insert(name.clone(), *times);
            }
            nbt.insert("RecipesUsed", used);
            nbt.insert("cooking_total_time", short(f.cook_total));
        }
        if let BlockEntity::Campfire(c) = self {
            c.to_nbt(&mut nbt);
        }
        if let BlockEntity::Spawner(s) = self {
            s.to_nbt(&mut nbt);
        }
        if let BlockEntity::Sign(s) = self {
            s.write_nbt(&mut nbt);
        }
        if let BlockEntity::Brewing(b) = self {
            b.write_nbt(&mut nbt);
        }
        if let BlockEntity::Beacon(b) = self {
            b.write_nbt(&mut nbt);
        }
        if let BlockEntity::Vault(v) = self {
            v.write_nbt(&mut nbt);
        }
        if let BlockEntity::Listener(l) = self {
            l.write_nbt(&mut nbt);
        }
        if let BlockEntity::Conduit(c) = self {
            c.write_nbt(&mut nbt);
        }
        if let BlockEntity::Brushable(b) = self {
            b.write_nbt(&mut nbt);
        }
        if let BlockEntity::Pot(p) = self {
            p.write_nbt(&mut nbt);
        }
        if let BlockEntity::Jukebox(j) = self {
            j.write_nbt(&mut nbt);
        }
        if let BlockEntity::Crafter(c) = self {
            c.write_nbt(&mut nbt);
        }
        if let BlockEntity::Lectern(l) = self {
            l.write_nbt(&mut nbt);
        }
        if let BlockEntity::Beehive(h) = self {
            h.write_nbt(&mut nbt);
        }
        if let BlockEntity::Banner(b) = self {
            if b.patterns.is_some() {
                nbt.insert("patterns", crate::banners::to_nbt(b.patterns));
            }
        }
        nbt
    }

    /// What clients need to draw the block entity, for chunk and update packets.
    pub fn network_data(&self) -> Option<Compound> {
        match self {
            BlockEntity::Campfire(c) => Some(c.network_data()),
            BlockEntity::Spawner(s) => Some(s.network_data()),
            BlockEntity::Vault(v) => Some(v.network_data()),
            BlockEntity::Sign(s) => Some(s.network_data()),
            BlockEntity::Beacon(b) => Some(b.network_data()),
            BlockEntity::Conduit(c) => Some(c.network_data()),
            BlockEntity::Brushable(b) => Some(b.network_data()),
            BlockEntity::Pot(p) => Some(p.network_data()),
            BlockEntity::Shelf(s) => s.network_data(),
            BlockEntity::Banner(b) => {
                Some(Compound::new().with("patterns", crate::banners::to_nbt(b.patterns)))
            }
            _ => None,
        }
    }

    /// Reads a saved block entity Levitas understands, with its position.
    pub fn from_nbt(nbt: &Compound) -> Option<(BlockPos, BlockEntity)> {
        let pos = BlockPos::new(
            nbt.int("x")? as i32,
            nbt.int("y")? as i32,
            nbt.int("z")? as i32,
        );
        let mut entity = match nbt.str("id")? {
            "minecraft:chest" => Self::for_block(block::CHEST)?,
            "minecraft:trapped_chest" => Self::for_block(block::TRAPPED_CHEST)?,
            "minecraft:barrel" => Self::for_block(block::BARREL)?,
            "minecraft:hopper" => Self::for_block(block::HOPPER)?,
            "minecraft:dropper" => Self::for_block(block::DROPPER)?,
            "minecraft:dispenser" => Self::for_block(block::DISPENSER)?,
            "minecraft:shulker_box" => Self::for_block(block::SHULKER_BOX)?,
            "minecraft:chiseled_bookshelf" => Self::for_block(block::CHISELED_BOOKSHELF)?,
            "minecraft:shelf" => Self::for_block(block::OAK_SHELF)?,
            "minecraft:furnace" => Self::for_block(block::FURNACE)?,
            "minecraft:smoker" => Self::for_block(block::SMOKER)?,
            "minecraft:blast_furnace" => Self::for_block(block::BLAST_FURNACE)?,
            "minecraft:campfire" => Self::for_block(block::CAMPFIRE)?,
            "minecraft:soul_campfire" => Self::for_block(block::SOUL_CAMPFIRE)?,
            "minecraft:bell" => Self::for_block(block::BELL)?,
            "minecraft:mob_spawner" => {
                BlockEntity::Spawner(super::spawners::Spawner::read_nbt(nbt)?)
            }
            "minecraft:daylight_detector" => Self::for_block(block::DAYLIGHT_DETECTOR)?,
            "minecraft:brewing_stand" => BlockEntity::Brewing(Box::default()),
            "minecraft:beacon" => BlockEntity::Beacon(Box::default()),
            "minecraft:vault" => BlockEntity::Vault(Box::new(super::vaults::Vault::read_nbt(nbt))),
            "minecraft:sculk_sensor"
            | "minecraft:calibrated_sculk_sensor"
            | "minecraft:sculk_shrieker" => BlockEntity::Listener(Box::new(
                super::vibrations::Listener::read_nbt(nbt.str("id")?, nbt)?,
            )),
            "minecraft:conduit" => BlockEntity::Conduit(Box::default()),
            "minecraft:brushable_block" => {
                BlockEntity::Brushable(Box::new(super::archaeology::Brushable::read_nbt(nbt)))
            }
            "minecraft:decorated_pot" => {
                BlockEntity::Pot(Box::new(super::archaeology::Pot::read_nbt(nbt)))
            }
            "minecraft:jukebox" => {
                BlockEntity::Jukebox(Box::new(super::jukebox::Jukebox::read_nbt(nbt)))
            }
            "minecraft:crafter" => {
                BlockEntity::Crafter(Box::new(super::crafter::Crafter::read_nbt(nbt)))
            }
            "minecraft:lectern" => {
                BlockEntity::Lectern(Box::new(super::lectern::Lectern::read_nbt(nbt)))
            }
            "minecraft:beehive" => {
                BlockEntity::Beehive(Box::new(super::bees::Beehive::read_nbt(nbt)))
            }
            "minecraft:banner" => BlockEntity::Banner(Box::new(Banner {
                patterns: nbt.list("patterns").and_then(crate::banners::from_nbt),
                viewers: HashSet::new(),
            })),
            id @ ("minecraft:sign" | "minecraft:hanging_sign") => BlockEntity::Sign(Box::new(
                super::signs::Sign::read_nbt(id == "minecraft:hanging_sign", nbt),
            )),
            _ => return None,
        };
        let items = entity.items_mut();
        for (slot, stack) in items_from_nbt(nbt.list("Items").unwrap_or_default()) {
            if let Some(s) = items.get_mut(slot) {
                *s = stack;
            }
        }
        if let BlockEntity::Chest(c) = &mut entity {
            c.unopened = nbt.str(UNOPENED).map(Box::from);
            c.lock = nbt.compound("lock").cloned().map(Box::new);
            c.name = nbt.get("CustomName").and_then(crate::names::read);
        }
        if let BlockEntity::Shelf(s) = &mut entity {
            s.read_nbt(nbt);
        }
        if let BlockEntity::Furnace(f) = &mut entity {
            // Names before 1.21.4 are read too, for older worlds.
            let int =
                |new: &str, old: &str| nbt.int(new).or_else(|| nbt.int(old)).unwrap_or(0) as i32;
            f.burn_left = int("lit_time_remaining", "BurnTime");
            f.burn_total = int("lit_total_time", "BurnTime");
            f.cook = int("cooking_time_spent", "CookTime");
            f.experience = nbt.float("levitas:experience").unwrap_or(0.0).max(0.0) as f32;
            f.cook_total = int("cooking_total_time", "CookTimeTotal");
            for (name, times) in nbt
                .compound("RecipesUsed")
                .into_iter()
                .flat_map(|c| c.iter())
            {
                let times = times.as_f64().unwrap_or(0.0) as i32;
                match super::recipe_book::id_of(name) {
                    Some(recipe) => f.used.push((recipe, times)),
                    None => f.used_unknown.push((name.to_owned(), times)),
                }
            }
        }
        if let BlockEntity::Campfire(c) = &mut entity {
            c.read_nbt(nbt);
        }
        if let BlockEntity::Brewing(b) = &mut entity {
            b.read_nbt(nbt);
        }
        if let BlockEntity::Beacon(b) = &mut entity {
            b.read_nbt(nbt);
        }
        if let BlockEntity::Conduit(c) = &mut entity {
            c.read_nbt(nbt);
        }
        Some((pos, entity))
    }

    /// The block entity a newly placed block needs, if any.
    pub fn for_block(state: u16) -> Option<Self> {
        let store = |kind, slots| {
            Some(BlockEntity::Chest(Chest {
                kind,
                items: vec![Stack::EMPTY; slots].into_boxed_slice(),
                viewers: HashSet::new(),
                cooldown: 0,
                name: None,
                unopened: None,
                lock: None,
            }))
        };
        let chest = |kind| store(kind, CHEST_SLOTS);
        match BlockInfo::of(state).name {
            "minecraft:chest" => chest(block_entity_type::CHEST),
            "minecraft:trapped_chest" => chest(block_entity_type::TRAPPED_CHEST),
            "minecraft:barrel" => chest(block_entity_type::BARREL),
            "minecraft:hopper" => store(block_entity_type::HOPPER, HOPPER_SLOTS),
            "minecraft:dropper" => store(block_entity_type::DROPPER, DISPENSER_SLOTS),
            "minecraft:dispenser" => store(block_entity_type::DISPENSER, DISPENSER_SLOTS),
            "minecraft:furnace" => Some(BlockEntity::Furnace(Box::default())),
            "minecraft:smoker" => Some(BlockEntity::Furnace(Box::new(Furnace {
                kind: Cooker::Smoker,
                ..Furnace::default()
            }))),
            "minecraft:blast_furnace" => Some(BlockEntity::Furnace(Box::new(Furnace {
                kind: Cooker::BlastFurnace,
                ..Furnace::default()
            }))),
            "minecraft:bell" => Some(BlockEntity::Plain(Plain {
                kind: block_entity_type::BELL,
                viewers: HashSet::new(),
            })),
            "minecraft:daylight_detector" => Some(BlockEntity::Plain(Plain {
                kind: block_entity_type::DAYLIGHT_DETECTOR,
                viewers: HashSet::new(),
            })),
            name @ ("minecraft:campfire" | "minecraft:soul_campfire") => {
                Some(BlockEntity::Campfire(Box::new(super::campfire::Campfire {
                    soul: name == "minecraft:soul_campfire",
                    ..Default::default()
                })))
            }
            "minecraft:brewing_stand" => Some(BlockEntity::Brewing(Box::default())),
            "minecraft:beacon" => Some(BlockEntity::Beacon(Box::default())),
            "minecraft:vault" => Some(BlockEntity::Vault(Box::default())),
            "minecraft:sculk_sensor"
            | "minecraft:calibrated_sculk_sensor"
            | "minecraft:sculk_shrieker" => {
                super::vibrations::Listener::for_block(BlockInfo::of(state).name)
                    .map(|l| BlockEntity::Listener(Box::new(l)))
            }
            "minecraft:conduit" => Some(BlockEntity::Conduit(Box::default())),
            "minecraft:suspicious_sand" | "minecraft:suspicious_gravel" => {
                Some(BlockEntity::Brushable(Box::default()))
            }
            "minecraft:decorated_pot" => Some(BlockEntity::Pot(Box::default())),
            "minecraft:jukebox" => Some(BlockEntity::Jukebox(Box::default())),
            "minecraft:crafter" => Some(BlockEntity::Crafter(Box::default())),
            "minecraft:lectern" => Some(BlockEntity::Lectern(Box::default())),
            "minecraft:bee_nest" | "minecraft:beehive" => {
                Some(BlockEntity::Beehive(Box::default()))
            }
            n if crate::banners::banner_color(n).is_some() => {
                Some(BlockEntity::Banner(Box::default()))
            }
            n if n.ends_with("shulker_box") => chest(block_entity_type::SHULKER_BOX),
            n if n.ends_with("shelf") => super::shelves::Shelf::for_block(n)
                .filter(|s| s.holds_books() || super::shelves::is_shelf(state))
                .map(|s| BlockEntity::Shelf(Box::new(s))),
            _ => super::signs::sign_kind(state)
                .map(|hanging| BlockEntity::Sign(Box::new(super::signs::Sign::new(hanging)))),
        }
    }

    pub fn type_id(&self) -> i32 {
        match self {
            BlockEntity::Chest(c) => c.kind,
            BlockEntity::Furnace(f) => match f.kind {
                Cooker::Furnace => block_entity_type::FURNACE,
                Cooker::Smoker => block_entity_type::SMOKER,
                Cooker::BlastFurnace => block_entity_type::BLAST_FURNACE,
                Cooker::Campfire => block_entity_type::CAMPFIRE,
            },
            BlockEntity::Campfire(_) => block_entity_type::CAMPFIRE,
            BlockEntity::Plain(p) => p.kind,
            BlockEntity::Spawner(_) => block_entity_type::MOB_SPAWNER,
            BlockEntity::Vault(_) => block_entity_type::VAULT,
            BlockEntity::Sign(s) => s.type_id(),
            BlockEntity::Brewing(b) => b.type_id(),
            BlockEntity::Beacon(b) => b.type_id(),
            BlockEntity::Conduit(c) => c.type_id(),
            BlockEntity::Listener(l) => l.type_id(),
            BlockEntity::Brushable(_) => block_entity_type::BRUSHABLE_BLOCK,
            BlockEntity::Pot(_) => block_entity_type::DECORATED_POT,
            BlockEntity::Jukebox(_) => block_entity_type::JUKEBOX,
            BlockEntity::Crafter(_) => block_entity_type::CRAFTER,
            BlockEntity::Lectern(_) => block_entity_type::LECTERN,
            BlockEntity::Shelf(s) => s.type_id(),
            BlockEntity::Banner(_) => block_entity_type::BANNER,
            BlockEntity::Beehive(_) => block_entity_type::BEEHIVE,
        }
    }

    /// The stacks inside, for comparators.
    pub fn stacks(&self) -> &[Stack] {
        self.items()
    }

    pub fn stacks_mut(&mut self) -> &mut [Stack] {
        self.items_mut()
    }

    fn items(&self) -> &[Stack] {
        match self {
            BlockEntity::Chest(c) => &c.items[..],
            BlockEntity::Furnace(f) => &f.items,
            BlockEntity::Campfire(c) => &c.items,
            BlockEntity::Brewing(b) => &b.items,
            BlockEntity::Pot(p) => &p.items,
            BlockEntity::Jukebox(j) => &j.items,
            BlockEntity::Crafter(c) => &c.items,
            BlockEntity::Lectern(l) => &l.items,
            BlockEntity::Shelf(s) => &s.items,
            BlockEntity::Plain(_)
            | BlockEntity::Spawner(_)
            | BlockEntity::Vault(_)
            | BlockEntity::Sign(_)
            | BlockEntity::Beacon(_)
            | BlockEntity::Conduit(_)
            | BlockEntity::Listener(_)
            | BlockEntity::Brushable(_)
            | BlockEntity::Banner(_)
            | BlockEntity::Beehive(_) => &[],
        }
    }

    pub fn items_mut(&mut self) -> &mut [Stack] {
        match self {
            BlockEntity::Chest(c) => &mut c.items[..],
            BlockEntity::Furnace(f) => &mut f.items,
            BlockEntity::Campfire(c) => &mut c.items,
            BlockEntity::Brewing(b) => &mut b.items,
            BlockEntity::Pot(p) => &mut p.items,
            BlockEntity::Jukebox(j) => &mut j.items,
            BlockEntity::Crafter(c) => &mut c.items,
            BlockEntity::Lectern(l) => &mut l.items,
            BlockEntity::Shelf(s) => &mut s.items,
            BlockEntity::Plain(_)
            | BlockEntity::Spawner(_)
            | BlockEntity::Vault(_)
            | BlockEntity::Sign(_)
            | BlockEntity::Beacon(_)
            | BlockEntity::Conduit(_)
            | BlockEntity::Listener(_)
            | BlockEntity::Brushable(_)
            | BlockEntity::Banner(_)
            | BlockEntity::Beehive(_) => &mut [],
        }
    }

    pub(super) fn viewers_mut(&mut self) -> &mut HashSet<i32> {
        match self {
            BlockEntity::Chest(c) => &mut c.viewers,
            BlockEntity::Furnace(f) => &mut f.viewers,
            BlockEntity::Campfire(c) => &mut c.viewers,
            BlockEntity::Plain(p) => &mut p.viewers,
            BlockEntity::Spawner(s) => &mut s.viewers,
            BlockEntity::Vault(v) => &mut v.viewers,
            BlockEntity::Sign(s) => &mut s.viewers,
            BlockEntity::Brewing(b) => &mut b.viewers,
            BlockEntity::Beacon(b) => &mut b.viewers,
            BlockEntity::Conduit(c) => &mut c.viewers,
            BlockEntity::Listener(l) => &mut l.viewers,
            BlockEntity::Brushable(b) => &mut b.viewers,
            BlockEntity::Pot(p) => &mut p.viewers,
            BlockEntity::Jukebox(j) => &mut j.viewers,
            BlockEntity::Crafter(c) => &mut c.viewers,
            BlockEntity::Lectern(l) => &mut l.viewers,
            BlockEntity::Shelf(s) => &mut s.viewers,
            BlockEntity::Banner(b) => &mut b.viewers,
            BlockEntity::Beehive(h) => &mut h.viewers,
        }
    }
}

/// What an open window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// The player's own inventory (window 0) with the 2x2 crafting grid.
    Inventory,
    Crafting,
    Furnace(BlockPos, Cooker),
    /// Plain storage with this many slots.
    Chest(BlockPos, usize),
    /// A shulker box: storage that takes no other box.
    ShulkerBox(BlockPos),
    /// A crafter, with a bit for each slot that is off.
    Crafter(BlockPos, u16),
    /// Both halves of a double chest: the right half's 27 slots, then the left half's.
    DoubleChest(BlockPos, BlockPos),
    /// An enchanting table; its two slots live in the window, like a crafting grid.
    Enchanting(BlockPos),
    /// An anvil or a grindstone: two inputs and a result, living in the window.
    Anvil(BlockPos),
    Grindstone(BlockPos),
    Stonecutter(BlockPos),
    Smithing(BlockPos),
    Brewing(BlockPos),
    /// Trading with the villager of this entity ID.
    Merchant(i32),
    /// A cartography table: map and material input, result output.
    Cartography(BlockPos),
    /// A beacon: one payment slot.
    Beacon(BlockPos),
    /// The chest of the minecart with this entity ID.
    CartChest(i32, usize),
    /// A lectern's reading screen: the book's one slot, nothing of the player's.
    Lectern(BlockPos),
    /// A loom: banner, dye and pattern item live in the window, with the result.
    Loom(BlockPos),
    /// The inventory of the horse (donkey, llama, ...) with this entity ID.
    Horse(i32, click::HorseSlots),
}

impl View {
    /// Slots before the player inventory part of the window.
    pub(super) fn container_len(self) -> usize {
        match self {
            View::Inventory => 0,
            View::Crafting => 10,
            View::Furnace(..) => 3,
            View::Chest(_, slots) => slots,
            View::ShulkerBox(_) => CHEST_SLOTS,
            View::Crafter(..) => super::crafter::GRID,
            View::DoubleChest(..) => 2 * CHEST_SLOTS,
            View::Enchanting(_) => 2,
            View::Anvil(_) | View::Grindstone(_) | View::Cartography(_) => 3,
            View::Stonecutter(_) => 2,
            View::Smithing(_) => 4,
            View::Brewing(_) => super::brewing::SLOTS,
            View::Merchant(_) => 3,
            View::Beacon(_) => 1,
            View::CartChest(_, slots) => slots,
            View::Lectern(_) => 1,
            View::Loom(_) => 4,
            View::Horse(_, h) => 2 + h.chest,
        }
    }

    /// The block entities shown in the window, each with its first window slot.
    pub(super) fn parts(self) -> Vec<(BlockPos, usize)> {
        match self {
            View::Chest(pos, _)
            | View::ShulkerBox(pos)
            | View::Crafter(pos, _)
            | View::Furnace(pos, _)
            | View::Brewing(pos)
            | View::Beacon(pos) => vec![(pos, 0)],
            View::DoubleChest(first, second) => vec![(first, 0), (second, CHEST_SLOTS)],
            View::Inventory
            | View::Crafting
            | View::Enchanting(_)
            | View::Anvil(_)
            | View::Grindstone(_)
            | View::Stonecutter(_)
            | View::Smithing(_)
            | View::Cartography(_)
            | View::Merchant(_)
            | View::CartChest(..)
            | View::Lectern(_)
            | View::Loom(_)
            | View::Horse(..) => Vec::new(),
        }
    }

    /// The slot arrangement of the window.
    pub(super) fn layout(self) -> click::Layout {
        match self {
            View::Inventory => click::Layout::Inventory,
            View::Crafting => click::Layout::Crafting,
            View::Furnace(_, kind) => click::Layout::Furnace(kind),
            View::Chest(..) | View::DoubleChest(..) | View::CartChest(..) | View::Lectern(_) => {
                click::Layout::Chest(self.container_len())
            }
            View::ShulkerBox(_) => click::Layout::ShulkerBox,
            View::Crafter(_, off) => click::Layout::Crafter(off),
            View::Enchanting(_) => click::Layout::Enchanting,
            View::Anvil(_) => click::Layout::Anvil,
            View::Grindstone(_) => click::Layout::Grindstone,
            View::Stonecutter(_) => click::Layout::Stonecutter,
            View::Smithing(_) => click::Layout::Smithing,
            View::Brewing(_) => click::Layout::Brewing,
            View::Merchant(_) => click::Layout::Merchant,
            View::Cartography(_) => click::Layout::Cartography,
            View::Beacon(_) => click::Layout::Beacon,
            View::Loom(_) => click::Layout::Loom,
            View::Horse(_, h) => click::Layout::Horse(h),
        }
    }
}

/// A container window the player has open besides their inventory.
pub struct Open {
    pub window: i32,
    pub view: View,
    /// The crafting table grid, or the enchanting table's item and lapis; they live in
    /// the window, not in the world.
    pub grid: [Stack; 9],
    pub result: Stack,
    /// What the enchanting table offers in its three slots.
    pub offers: [super::enchanting_table::Offer; 3],
    /// The stonecutter recipe picked.
    pub choice: Option<usize>,
    /// The name typed into an anvil's box.
    pub rename: Option<String>,
}

impl World {
    /// Opens the container at `pos` if `state` is one. Returns whether it was.
    pub(super) fn open_container(&mut self, id: i32, pos: BlockPos, state: u16) -> bool {
        let (view, menu, title) = match BlockInfo::of(state).name {
            "minecraft:crafting_table" => (View::Crafting, menu::CRAFTING, "Crafting"),
            "minecraft:crafter" => (
                View::Crafter(pos, self.slots_off(pos)),
                menu::CRAFTER_3X3,
                "Crafter",
            ),
            "minecraft:enchanting_table" => (View::Enchanting(pos), menu::ENCHANTMENT, "Enchant"),
            "minecraft:anvil" | "minecraft:chipped_anvil" | "minecraft:damaged_anvil" => {
                (View::Anvil(pos), menu::ANVIL, "Repair & Name")
            }
            "minecraft:grindstone" => (
                View::Grindstone(pos),
                menu::GRINDSTONE,
                "Repair & Disenchant",
            ),
            "minecraft:stonecutter" => (View::Stonecutter(pos), menu::STONECUTTER, "Stonecutter"),
            "minecraft:smithing_table" => (View::Smithing(pos), menu::SMITHING, "Upgrade Gear"),
            "minecraft:cartography_table" => (
                View::Cartography(pos),
                menu::CARTOGRAPHY_TABLE,
                "Cartography Table",
            ),
            "minecraft:beacon" => (View::Beacon(pos), menu::BEACON, "Beacon"),
            "minecraft:loom" => (View::Loom(pos), menu::LOOM, "Loom"),
            "minecraft:brewing_stand" => (View::Brewing(pos), menu::BREWING_STAND, "Brewing Stand"),
            "minecraft:chest" | "minecraft:trapped_chest" => {
                if self.cat_keeps_shut(pos, state) {
                    return true; // a cat sits on it (`cats.rs`)
                }
                let partner = blocks::chest_partner(state, pos)
                    .filter(|&q| blocks::same_block(self.block(q), state));
                match partner {
                    // The right half comes first in a double chest's window.
                    Some(q) if blocks::prop(state, "type") == Some("right") => {
                        (View::DoubleChest(pos, q), menu::GENERIC_9X6, "Large Chest")
                    }
                    Some(q) => (View::DoubleChest(q, pos), menu::GENERIC_9X6, "Large Chest"),
                    None => (View::Chest(pos, CHEST_SLOTS), menu::GENERIC_9X3, "Chest"),
                }
            }
            n if n.ends_with("shulker_box") => {
                if !self.box_can_open(pos, state) {
                    return true;
                }
                (View::ShulkerBox(pos), menu::SHULKER_BOX, "Shulker Box")
            }
            "minecraft:barrel" => (View::Chest(pos, CHEST_SLOTS), menu::GENERIC_9X3, "Barrel"),
            "minecraft:hopper" => (View::Chest(pos, HOPPER_SLOTS), menu::HOPPER, "Item Hopper"),
            "minecraft:dropper" => (
                View::Chest(pos, DISPENSER_SLOTS),
                menu::GENERIC_3X3,
                "Dropper",
            ),
            "minecraft:dispenser" => (
                View::Chest(pos, DISPENSER_SLOTS),
                menu::GENERIC_3X3,
                "Dispenser",
            ),
            "minecraft:furnace" => (
                View::Furnace(pos, Cooker::Furnace),
                menu::FURNACE,
                "Furnace",
            ),
            "minecraft:smoker" => (View::Furnace(pos, Cooker::Smoker), menu::SMOKER, "Smoker"),
            "minecraft:blast_furnace" => (
                View::Furnace(pos, Cooker::BlastFurnace),
                menu::BLAST_FURNACE,
                "Blast Furnace",
            ),
            _ => return false,
        };
        if view
            .parts()
            .into_iter()
            .any(|(part, _)| self.locked_to(id, part, title))
        {
            return true;
        }
        // Looking in as a spectator is not opening it.
        let unseen = self.players.get(&id).is_some_and(Player::is_spectator);
        for (part, _) in view.parts().into_iter().filter(|_| !unseen) {
            self.container_first_opened(id, part);
        }
        if let Some(stat) = super::stats::opened(BlockInfo::of(state).name).filter(|_| !unseen) {
            self.stat(id, levitas_registry::stat_type::CUSTOM, stat, 1);
        }
        // A container named at an anvil shows its name.
        let title = match self.block_entities.get(&pos) {
            Some(BlockEntity::Chest(c)) => c.name.unwrap_or(title),
            _ => title,
        };
        self.open_view(id, view, menu, title);
        if BlockInfo::of(state).name == "minecraft:crafter" {
            self.send_crafter_state(id, pos);
        }
        true
    }

    /// Opens a container window on `view` for the player.
    pub(super) fn open_view(&mut self, id: i32, view: View, menu: i32, title: &str) {
        self.close_container(id);
        // Nothing in the world takes notice of a spectator looking.
        let unseen = self.players.get(&id).is_some_and(Player::is_spectator);
        if let Some(&(part, _)) = view.parts().first().filter(|_| !unseen) {
            let state = self.block(part);
            self.piglins_guard(id, part, state);
        }
        let mut first_viewer = false;
        for (part, _) in view.parts() {
            let part_state = self.block(part);
            if let Some(entity) = BlockEntity::for_block(part_state) {
                self.block_entities.entry(part).or_insert(entity);
            }
            if let Some(entity) = self.block_entities.get_mut(&part).filter(|_| !unseen) {
                let viewers = entity.viewers_mut();
                viewers.insert(id);
                first_viewer |= viewers.len() == 1;
            }
        }

        let p = self.players.get_mut(&id).expect("player exists");
        p.next_window = p.next_window % MAX_WINDOW_ID + 1;
        let window = p.next_window;
        p.open = Some(Open {
            window,
            view,
            grid: [Stack::EMPTY; 9],
            result: Stack::EMPTY,
            offers: Default::default(),
            choice: None,
            rename: None,
        });
        self.send(
            id,
            Writer::packet(clientbound::OPEN_SCREEN)
                .varint(window)
                .varint(menu)
                .component(&crate::names::title(title)),
        );
        self.resync_window(id, window, view);
        match view {
            View::Chest(pos, _) | View::ShulkerBox(pos) => self.chest_viewers_changed(pos),
            View::DoubleChest(first, second) => {
                self.chest_viewers_changed(first);
                self.chest_viewers_changed(second);
            }
            View::Enchanting(_) => self.refresh_offers(id),
            View::Anvil(_) => self.send_anvil_cost(id),
            View::Furnace(pos, _) => {
                if let Some(BlockEntity::Furnace(f)) = self.block_entities.get(&pos) {
                    let data = furnace_data(window, f);
                    for packet in data {
                        self.send(id, packet);
                    }
                }
            }
            View::Brewing(pos) => {
                if let Some(BlockEntity::Brewing(b)) = self.block_entities.get(&pos) {
                    let data = super::brewing::brewing_data(window, b);
                    for packet in data {
                        self.send(id, packet);
                    }
                }
            }
            View::Beacon(pos) => {
                if let Some(BlockEntity::Beacon(b)) = self.block_entities.get(&pos) {
                    let data = super::beacon::beacon_data(window, b);
                    for packet in data {
                        self.send(id, packet);
                    }
                }
            }
            _ => {}
        }
        // The screen first, then the sound, as vanilla orders them.
        if first_viewer {
            self.container_opened(view, true);
            super::vibrations::container_used(self, id, view.parts().first().map(|p| p.0), true);
        }
    }

    /// The server's view of every slot in a window.
    pub(super) fn window_slots(&self, id: i32, view: View) -> Vec<Stack> {
        let p = &self.players[&id];
        if let View::Lectern(pos) = view {
            // The lectern's screen holds the book alone.
            let book = match self.block_entities.get(&pos) {
                Some(BlockEntity::Lectern(l)) => l.items[0],
                _ => Stack::EMPTY,
            };
            return vec![book];
        }
        let mut slots = match view {
            View::Inventory => return p.inventory.slots.to_vec(),
            View::Crafting => {
                let open = p.open.as_ref().expect("crafting window is open");
                let mut slots = vec![open.result];
                slots.extend_from_slice(&open.grid);
                slots
            }
            View::Enchanting(_) => {
                let open = p.open.as_ref().expect("enchanting window is open");
                open.grid[..2].to_vec()
            }
            View::Anvil(_) | View::Grindstone(_) | View::Cartography(_) => {
                let open = p.open.as_ref().expect("window is open");
                open.grid[..3].to_vec()
            }
            View::Stonecutter(_) => {
                let open = p.open.as_ref().expect("window is open");
                open.grid[..2].to_vec()
            }
            View::Smithing(_) => {
                let open = p.open.as_ref().expect("window is open");
                open.grid[..4].to_vec()
            }
            View::Merchant(_) => {
                let open = p.open.as_ref().expect("window is open");
                open.grid[..3].to_vec()
            }
            View::Beacon(_) => {
                let open = p.open.as_ref().expect("window is open");
                open.grid[..1].to_vec()
            }
            View::Loom(_) => {
                let open = p.open.as_ref().expect("window is open");
                open.grid[..4].to_vec()
            }
            View::Lectern(_) => Vec::new(),
            View::Horse(target, _) => super::horse_gear::window_slots(self, target, view),
            View::CartChest(cart, _) => self
                .carts
                .get(&cart)
                .and_then(|c| c.chest.as_ref())
                .or_else(|| self.boats.get(&cart).and_then(|b| b.chest.as_ref()))
                .map_or_else(|| vec![Stack::EMPTY; view.container_len()], |c| c.to_vec()),
            View::Chest(..)
            | View::ShulkerBox(_)
            | View::Crafter(..)
            | View::Furnace(..)
            | View::DoubleChest(..)
            | View::Brewing(..) => {
                let mut slots = vec![Stack::EMPTY; view.container_len()];
                for (part, first) in view.parts() {
                    if let Some(entity) = self.block_entities.get(&part) {
                        let items = entity.items();
                        slots[first..first + items.len()].copy_from_slice(items);
                    }
                }
                slots
            }
        };
        slots.extend_from_slice(&p.inventory.slots[PLAYER_PART]);
        slots
    }

    /// Stores window slots back where they live. Crafting results are never stored: they
    /// are recomputed from the grid.
    pub(super) fn store_window(&mut self, id: i32, view: View, slots: &[Stack]) {
        if let View::Lectern(_) = view {
            return;
        }
        let n = view.container_len();
        if view != View::Inventory {
            let p = self.players.get_mut(&id).expect("player exists");
            p.inventory.slots[PLAYER_PART].copy_from_slice(&slots[n..n + PLAYER_PART.len()]);
        }
        match view {
            View::Inventory => {
                let p = self.players.get_mut(&id).expect("player exists");
                p.inventory.slots.copy_from_slice(slots);
            }
            View::Crafting => {
                let p = self.players.get_mut(&id).expect("player exists");
                let open = p.open.as_mut().expect("crafting window is open");
                open.result = slots[0];
                open.grid.copy_from_slice(&slots[1..10]);
            }
            View::Enchanting(_) => {
                let p = self.players.get_mut(&id).expect("player exists");
                let open = p.open.as_mut().expect("enchanting window is open");
                open.grid[..2].copy_from_slice(&slots[..2]);
            }
            View::Anvil(_) | View::Grindstone(_) | View::Cartography(_) => {
                let p = self.players.get_mut(&id).expect("player exists");
                let open = p.open.as_mut().expect("window is open");
                open.grid[..3].copy_from_slice(&slots[..3]);
            }
            View::Stonecutter(_) => {
                let p = self.players.get_mut(&id).expect("player exists");
                let open = p.open.as_mut().expect("window is open");
                open.grid[..2].copy_from_slice(&slots[..2]);
            }
            View::Smithing(_) => {
                let p = self.players.get_mut(&id).expect("player exists");
                let open = p.open.as_mut().expect("window is open");
                open.grid[..4].copy_from_slice(&slots[..4]);
            }
            View::Merchant(_) => {
                let p = self.players.get_mut(&id).expect("player exists");
                let open = p.open.as_mut().expect("window is open");
                open.grid[..3].copy_from_slice(&slots[..3]);
            }
            View::Beacon(_) => {
                let p = self.players.get_mut(&id).expect("player exists");
                let open = p.open.as_mut().expect("window is open");
                open.grid[..1].copy_from_slice(&slots[..1]);
            }
            View::Loom(_) => {
                let p = self.players.get_mut(&id).expect("player exists");
                let open = p.open.as_mut().expect("window is open");
                open.grid[..4].copy_from_slice(&slots[..4]);
            }
            View::Lectern(_) => {}
            View::Horse(target, _) => {
                super::horse_gear::store_window(self, id, target, &slots[..n])
            }
            View::CartChest(cart, _) => {
                if let Some(chest) = self.carts.get_mut(&cart).and_then(|c| c.chest.as_mut()) {
                    chest.copy_from_slice(&slots[..n]);
                } else if let Some(chest) = self.boats.get_mut(&cart).and_then(|b| b.chest.as_mut())
                {
                    chest.copy_from_slice(&slots[..n]);
                }
            }
            View::Chest(..)
            | View::ShulkerBox(_)
            | View::Crafter(..)
            | View::Furnace(..)
            | View::DoubleChest(..)
            | View::Brewing(..) => {
                // Taking a furnace's result pays out the experience its cooking earned.
                let mut earned = 0.0;
                let mut used = Vec::new();
                if let View::Furnace(pos, _) = view {
                    if let Some(BlockEntity::Furnace(f)) = self.block_entities.get_mut(&pos) {
                        let taken = f.items[FURNACE_OUTPUT].count > slots[FURNACE_OUTPUT].count
                            || (!f.items[FURNACE_OUTPUT].is_empty()
                                && slots[FURNACE_OUTPUT].is_empty());
                        if taken {
                            earned = std::mem::take(&mut f.experience);
                            used = std::mem::take(&mut f.used);
                            f.used_unknown.clear();
                        }
                    }
                }
                let xp = self.cooking_xp(earned, &used);
                if let Some(at) = self.players.get(&id).map(|p| p.pos).filter(|_| xp > 0) {
                    self.spawn_xp(at, xp);
                }
                let used: Vec<u16> = used.iter().map(|&(recipe, _)| recipe).collect();
                self.learn(id, &used);
                for (part, first) in view.parts() {
                    if let Some(entity) = self.block_entities.get_mut(&part) {
                        let items = entity.items_mut();
                        let len = items.len();
                        items.copy_from_slice(&slots[first..first + len]);
                        self.dirty.insert(part.chunk());
                        self.redstone_dirty.push(part);
                    }
                }
            }
        }
    }

    pub(super) fn resync_window(&mut self, id: i32, window: i32, view: View) {
        let slots = self.window_slots(id, view);
        let p = self.players.get_mut(&id).expect("player exists");
        let content = p.inventory.window_content_packet(window, &slots);
        self.send(id, content);
    }

    /// Runs a click on the server and checks the client predicted the same; if not, the
    /// client gets the real window contents.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn container_click(
        &mut self,
        id: i32,
        window: i32,
        slot: i16,
        button: u8,
        mode: i32,
        changed: Vec<(i16, Claim)>,
        carried: impl Into<Claim>,
    ) {
        let Some(p) = self.players.get(&id) else {
            return;
        };
        let view = match &p.open {
            _ if window == 0 => View::Inventory,
            Some(open) if open.window == window => open.view,
            _ => return,
        };
        // Nothing is clicked about in a lectern's screen: its buttons turn the pages.
        if let View::Lectern(_) = view {
            self.resync_window(id, window, view);
            return;
        }
        // Curse of binding keeps worn armour on (creative players may take it off).
        let bound = view == View::Inventory
            && p.survival()
            && (5..=8).contains(&slot)
            && p.inventory.slots[slot as usize]
                .enchants
                .level_of("minecraft:binding_curse")
                > 0;
        if bound {
            // The window contents carry the cursor too.
            self.resync_window(id, window, view);
            return;
        }
        let layout = view.layout();
        let trades = match view {
            View::Merchant(target) => {
                let hero_amp = self
                    .players
                    .get(&id)
                    .and_then(|p| p.effect(levitas_registry::mob_effect::HERO_OF_THE_VILLAGE))
                    .map(|e| e.amplifier);
                let uuid = self.players.get(&id).map_or(0, |p| p.profile.uuid);
                self.mobs
                    .get(&target)
                    .and_then(|m| m.villager.as_ref())
                    .map(|v| v.trades_for_player(hero_amp, uuid))
                    .unwrap_or_default()
            }
            _ => Vec::new(),
        };
        let before = self.window_slots(id, view);
        let mut slots = before.clone();
        let rename = self
            .players
            .get(&id)
            .and_then(|p| p.open.as_ref())
            .and_then(|o| o.rename.clone());
        // The cartography table needs to know the scale and lock of the maps in play.
        let mut maps = std::collections::HashMap::new();
        if layout == click::Layout::Cartography {
            let carried = self.players.get(&id).map(|p| p.inventory.carried);
            let ids: Vec<i32> = slots
                .iter()
                .chain(carried.iter())
                .filter_map(|s| s.map_id)
                .collect();
            for map_id in ids {
                if let Some(m) = self.map_data(map_id) {
                    maps.insert(map_id, (m.scale, m.locked));
                }
            }
        }
        let limited = self.crafts_limited();
        let p = self.players.get_mut(&id).expect("player exists");
        let mut cursor = p.inventory.carried;
        let mut offhand = p.inventory.slots[OFFHAND];
        let mut drag = std::mem::take(&mut p.drag);
        let mut w = click::Window {
            layout,
            slots: &mut slots,
            carried: &mut cursor,
            offhand: &mut offhand,
            drag: &mut drag,
            creative: p.mode == GAME_MODE_CREATIVE,
            recipes: &self.recipes,
            xp_level: p.xp_level,
            used: None,
            choice: p.open.as_ref().and_then(|o| o.choice),
            trades,
            maps,
            rename: rename.as_deref(),
            crafted: Vec::new(),
            known: limited.then_some(&p.recipe_book),
            picked: p.bundle_pick.take(),
        };
        let thrown = click::click(&mut w, click::Click { slot, button, mode });
        let used = w.used;
        let crafted = std::mem::take(&mut w.crafted);
        let choice = w.choice;
        if let Some(open) = p.open.as_mut() {
            let input_changed = before.first() != slots.first();
            // A different item in the stonecutter forgets the picked recipe.
            open.choice = if matches!(view, View::Stonecutter(_))
                && input_changed
                && slots.first().is_none_or(|s| !before[0].same_kind(s))
            {
                None
            } else {
                choice
            };
        }
        p.drag = drag;
        p.inventory.carried = cursor;
        if view != View::Inventory {
            p.inventory.slots[OFFHAND] = offhand;
        }
        self.store_window(id, view, &slots);
        self.has_crafted(id, crafted);
        if let View::Brewing(_) = view {
            for (old, new) in before.iter().zip(&slots).take(3) {
                if old.potion.is_some() && !old.same_kind(new) {
                    self.potion_taken(id, *old);
                }
            }
        }
        for stack in thrown {
            self.throw_from_player(id, stack);
        }

        // Compare with what the client says happened. Only the server computes crafting
        // results, so those are sent rather than counted as a disagreement.
        let mut client: Vec<Claim> = before.iter().map(|&s| s.into()).collect();
        for (s, stack) in changed {
            if let Some(s) = usize::try_from(s).ok().filter(|&s| s < client.len()) {
                client[s] = stack;
            }
        }
        let same = |a: &Claim, b: &Stack| *a == Claim::from(*b);
        let result = layout.result_slot();
        let agrees = same(&carried.into(), &cursor)
            && (0..slots.len()).all(|i| Some(i) == result || same(&client[i], &slots[i]));
        if !agrees {
            self.resync_window(id, window, view);
        } else if let Some(r) = result.filter(|&r| !same(&client[r], &slots[r])) {
            let p = self.players.get_mut(&id).expect("player exists");
            let update = p.inventory.window_slot_packet(window, r, slots[r]);
            self.send(id, update);
        }
        if matches!(view, View::Enchanting(_)) {
            self.refresh_offers(id);
        }
        match (view, used) {
            (View::Anvil(pos), Some(click::Used::Levels(cost))) => self.anvil_used(id, pos, cost),
            (View::Merchant(target), Some(click::Used::Trade { index, times })) => {
                self.traded(id, target, index, times)
            }
            (View::Grindstone(pos), Some(click::Used::Experience(xp))) => {
                self.grindstone_used(pos, xp)
            }
            (View::Crafting | View::Inventory, _) if self.has_map_posts(id) => {
                self.finish_map_posts(id);
                self.resync_window(id, window, view);
            }
            (View::Cartography(pos), Some(click::Used::Cartography)) => {
                // The new map IDs reach the client with the whole window.
                self.finish_map_posts(id);
                self.resync_window(id, window, view);
                self.play_sound("minecraft:ui.cartography_table.take_result", pos, None);
            }
            _ => {}
        }
        if let View::Anvil(_) = view {
            self.send_anvil_cost(id);
        }
        let parts = view.parts();
        for (i, &(part, first)) in parts.iter().enumerate() {
            let end = parts
                .get(i + 1)
                .map_or(view.container_len(), |&(_, next)| next);
            let changed: Vec<usize> = (first..end)
                .filter(|&s| before[s] != slots[s])
                .map(|s| s - first)
                .collect();
            self.notify_viewers(part, &changed, Some(id));
        }
    }

    /// Sends changed container slots to everyone (but `except`) viewing the container.
    pub(super) fn notify_viewers(&mut self, pos: BlockPos, slots: &[usize], except: Option<i32>) {
        let Some(entity) = self.block_entities.get_mut(&pos) else {
            return;
        };
        let items = entity.items().to_vec();
        let viewers: Vec<i32> = entity.viewers_mut().iter().copied().collect();
        for viewer in viewers.into_iter().filter(|&v| Some(v) != except) {
            let Some(p) = self.players.get_mut(&viewer) else {
                continue;
            };
            let Some((window, first)) = p.open.as_ref().and_then(|o| {
                let first = o.view.parts().into_iter().find(|&(q, _)| q == pos)?.1;
                Some((o.window, first))
            }) else {
                continue;
            };
            let updates: Vec<Writer> = slots
                .iter()
                .map(|&s| p.inventory.window_slot_packet(window, first + s, items[s]))
                .collect();
            for update in updates {
                self.send(viewer, update);
            }
        }
    }

    /// The first player opening a container, or the last one closing it: chests and
    /// barrels make a sound, and barrels show their open state.
    fn container_opened(&mut self, view: View, open: bool) {
        let parts = view.parts();
        let Some(&(first, _)) = parts.first() else {
            return;
        };
        let state = self.block(first);
        let action = if open { "open" } else { "close" };
        // Double chests sound once, from between their halves.
        let n = parts.len() as f64;
        let centre = [0, 1, 2].map(|axis| {
            parts
                .iter()
                .map(|(p, _)| f64::from([p.x, p.y, p.z][axis]) + 0.5)
                .sum::<f64>()
                / n
        });
        let pitch = self.rng.f64() as f32 * 0.1 + 0.9;
        match blocks::name(state) {
            "minecraft:chest" | "minecraft:trapped_chest" => {
                let sound = format!("minecraft:block.chest.{action}");
                self.play_sound_at(&sound, centre, 0.5, pitch, None);
            }
            n if n.ends_with("shulker_box") => {
                let sound = format!("minecraft:block.shulker_box.{action}");
                self.play_sound_at(&sound, centre, 0.5, pitch, None);
            }
            "minecraft:barrel" => {
                self.set_block(first, blocks::with_bool(state, "open", open));
                // The sound comes from the barrel's lid side.
                let step = blocks::prop(state, "facing")
                    .and_then(blocks::Dir::from_name)
                    .map_or([0; 3], blocks::Dir::step);
                let at = [0, 1, 2].map(|i| centre[i] + f64::from(step[i]) * 0.5);
                let sound = format!("minecraft:block.barrel.{action}");
                self.play_sound_at(&sound, at, 0.5, pitch, None);
            }
            _ => {}
        }
    }

    /// How many players and copper golems have the chest at `pos` open, up to 15: the
    /// power of a trapped chest.
    pub(super) fn chest_openers(&self, pos: BlockPos) -> u8 {
        let players = match self.block_entities.get(&pos) {
            Some(BlockEntity::Chest(c)) => c.viewers.len(),
            _ => 0,
        };
        (players + usize::from(self.golem_at_chest(pos))).min(15) as u8
    }

    fn chest_viewers_changed(&mut self, pos: BlockPos) {
        let Some(BlockEntity::Chest(chest)) = self.block_entities.get(&pos) else {
            return;
        };
        let viewers = chest.viewers.len().min(255) as u8;
        let state = self.block(pos);
        if blocks::name(state) == "minecraft:trapped_chest" {
            self.redstone_dirty.push(pos);
        }
        if !blocks::is_chest(state) && !blocks::name(state).ends_with("shulker_box") {
            return; // only chests and shulker boxes have a lid to animate
        }
        self.broadcast(
            Writer::packet(clientbound::BLOCK_EVENT)
                .position(pos)
                .u8(BLOCK_EVENT_CHEST_VIEWERS)
                .u8(viewers)
                .varint(i32::from(STATE_BLOCK[usize::from(state)])),
            None,
        );
    }

    /// A button in a window: an enchanting table's slots, or a stonecutter's recipes.
    pub(super) fn window_button(&mut self, id: i32, window: i32, button: i32) {
        let view = self
            .players
            .get(&id)
            .and_then(|p| p.open.as_ref())
            .filter(|o| o.window == window)
            .map(|o| o.view);
        match view {
            Some(View::Enchanting(_)) => self.enchant_button(id, window, button),
            Some(View::Lectern(pos)) => self.lectern_button(id, pos, button),
            Some(View::Loom(_)) => {
                let p = self.players.get_mut(&id).expect("player exists");
                let open = p.open.as_mut().expect("window is open");
                let Ok(choice) = usize::try_from(button) else {
                    return;
                };
                open.choice = Some(choice);
                let g = open.grid;
                open.grid[3] = crate::banners::loom_result(g[0], g[1], g[2], Some(choice));
                let update = p.inventory.window_slot_packet(window, 3, open.grid[3]);
                self.send(id, update);
            }
            Some(View::Stonecutter(_)) => {
                let p = self.players.get_mut(&id).expect("player exists");
                let open = p.open.as_mut().expect("window is open");
                let options = self.recipes.stonecutting(open.grid[0].item);
                let Some(&result) = usize::try_from(button).ok().and_then(|b| options.get(b))
                else {
                    return;
                };
                open.choice = Some(button as usize);
                open.grid[1] = result;
                let update = p.inventory.window_slot_packet(window, 1, result);
                self.send(id, update);
            }
            _ => {}
        }
    }

    /// Tells the player what the anvil's result costs.
    /// The player typed a name into an anvil's box: the result and its cost follow.
    pub(super) fn rename_item(&mut self, id: i32, name: &str) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        let (creative, level) = (p.mode == GAME_MODE_CREATIVE, p.xp_level);
        let Some(open) = p.open.as_mut().filter(|o| matches!(o.view, View::Anvil(_))) else {
            return;
        };
        open.rename = Some(crate::names::clean(name));
        let result = crate::repair::anvil_named(open.grid[0], open.grid[1], open.rename.as_deref())
            .filter(|r| creative || (r.cost < crate::repair::TOO_EXPENSIVE && r.cost <= level))
            .map_or(Stack::EMPTY, |r| r.result);
        open.grid[2] = result;
        let window = open.window;
        let update = p.inventory.window_slot_packet(window, 2, result);
        self.send(id, update);
        self.send_anvil_cost(id);
    }

    fn send_anvil_cost(&mut self, id: i32) {
        let Some(open) = self.players.get(&id).and_then(|p| p.open.as_ref()) else {
            return;
        };
        let cost = click::anvil_cost(&open.grid[..3], open.rename.as_deref());
        let packet = Writer::packet(clientbound::CONTAINER_SET_DATA)
            .varint(open.window)
            .i16(0)
            .i16(cost.min(i32::from(i16::MAX)) as i16);
        self.send(id, packet);
    }

    /// The player paid for an anvil's work. The anvil wears: 12% of uses chip it a
    /// stage, and a damaged anvil breaks.
    fn anvil_used(&mut self, id: i32, pos: BlockPos, cost: i32) {
        if self.players.get(&id).is_some_and(|p| p.survival()) {
            self.give_levels(id, -cost);
            if self.rng.f64() < 0.12 {
                let state = self.block(pos);
                let next = match blocks::name(state) {
                    "minecraft:anvil" => Some("minecraft:chipped_anvil"),
                    "minecraft:chipped_anvil" => Some("minecraft:damaged_anvil"),
                    _ => None,
                };
                match next.and_then(BlockInfo::by_name) {
                    Some(info) => {
                        let facing = blocks::prop(state, "facing").unwrap_or("north");
                        let worn = blocks::with(info.default_state, "facing", facing);
                        self.set_block(pos, worn);
                    }
                    None => {
                        self.set_block_updating(pos, block::AIR);
                        self.close_container(id);
                        self.play_sound("minecraft:block.anvil.destroy", pos, None);
                        return;
                    }
                }
            }
        }
        self.play_sound("minecraft:block.anvil.use", pos, None);
    }

    /// A grindstone gave its result: some experience comes back, at the grindstone.
    fn grindstone_used(&mut self, pos: BlockPos, base: i32) {
        let half = (base + 1) / 2;
        let xp = half + self.rng.below(half.max(0) as u32 + 1) as i32;
        if xp > 0 {
            let centre = [pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5);
            self.spawn_xp(centre, xp);
        }
        self.play_sound("minecraft:block.grindstone.use", pos, None);
    }

    /// Handles the client closing a window.
    pub(super) fn container_closed(&mut self, id: i32, window: i32) {
        if window == 0 {
            // The 2x2 grid and cursor go back into the inventory, as in vanilla.
            let Some(p) = self.players.get_mut(&id) else {
                return;
            };
            let returned: Vec<Stack> = CRAFTING_GRID
                .map(|s| std::mem::take(&mut p.inventory.slots[s]))
                .collect();
            p.inventory.slots[0] = Stack::EMPTY; // the result of the now empty grid
            self.return_to_inventory(id, returned);
        } else if self
            .players
            .get(&id)
            .and_then(|p| p.open.as_ref())
            .is_some_and(|o| o.window == window)
        {
            self.close_container(id);
        }
    }

    /// Closes the player's open container, if any, putting crafting grid and cursor items
    /// back into their inventory.
    pub(super) fn close_container(&mut self, id: i32) {
        let Some(open) = self.players.get_mut(&id).and_then(|p| p.open.take()) else {
            return;
        };
        let mut returned = Vec::new();
        match open.view {
            View::Crafting => returned.extend(open.grid),
            View::Enchanting(_) => returned.extend(&open.grid[..2]),
            View::Anvil(_) | View::Grindstone(_) | View::Cartography(_) => {
                returned.extend(&open.grid[..2])
            }
            View::Stonecutter(_) => returned.push(open.grid[0]),
            View::Loom(_) => returned.extend(&open.grid[..3]),
            View::Smithing(_) => returned.extend(&open.grid[..3]),
            View::Merchant(target) => {
                returned.extend(&open.grid[..2]);
                self.stop_trading(id, target);
            }
            View::Beacon(_) => {
                returned.push(open.grid[0]);
                for (part, _) in open.view.parts() {
                    if let Some(entity) = self.block_entities.get_mut(&part) {
                        entity.viewers_mut().remove(&id);
                    }
                }
            }
            View::Chest(..)
            | View::ShulkerBox(_)
            | View::Crafter(..)
            | View::Furnace(..)
            | View::DoubleChest(..)
            | View::Brewing(..) => {
                let mut last_viewer = false;
                for (part, _) in open.view.parts() {
                    if let Some(entity) = self.block_entities.get_mut(&part) {
                        let viewers = entity.viewers_mut();
                        last_viewer |= viewers.remove(&id) && viewers.is_empty();
                    }
                    self.chest_viewers_changed(part);
                }
                if last_viewer {
                    self.container_opened(open.view, false);
                    let first = open.view.parts().first().map(|p| p.0);
                    super::vibrations::container_used(self, id, first, false);
                }
            }
            View::Inventory | View::CartChest(..) | View::Lectern(_) | View::Horse(..) => {}
        }
        self.return_to_inventory(id, returned);
    }

    /// Puts stacks and the cursor stack into the inventory, throwing what does not fit,
    /// then resends the inventory.
    fn return_to_inventory(&mut self, id: i32, mut stacks: Vec<Stack>) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        stacks.push(std::mem::take(&mut p.inventory.carried));
        let mut overflow = Vec::new();
        for stack in stacks.into_iter().filter(|s| !s.is_empty()) {
            let (_, left) = p.inventory.add(stack);
            if left > 0 {
                overflow.push(stack.with_count(left));
            }
        }
        let content = p.inventory.content_packet();
        self.send(id, content);
        for stack in overflow {
            self.throw_from_player(id, stack);
        }
    }

    /// Removes the block entity at `pos` (its block was broken): its items drop and
    /// anyone viewing it has the window closed.
    pub(super) fn remove_block_entity(&mut self, pos: BlockPos) {
        let viewers: Vec<i32> = match self.block_entities.get_mut(&pos) {
            Some(entity) => entity.viewers_mut().iter().copied().collect(),
            None => return,
        };
        for viewer in viewers {
            let window = self
                .players
                .get(&viewer)
                .and_then(|p| p.open.as_ref())
                .map(|o| o.window);
            if let Some(window) = window {
                self.close_container(viewer);
                self.send(
                    viewer,
                    Writer::packet(clientbound::CONTAINER_CLOSE).varint(window),
                );
            }
        }
        let mut entity = self.block_entities.remove(&pos).expect("checked above");
        // A shulker box keeps its items in the item it drops.
        self.broken = None;
        let kept = match &mut entity {
            BlockEntity::Chest(c) => super::shulker_boxes::broken(pos, c),
            _ => None,
        };
        if let BlockEntity::Beacon(b) = &entity {
            if b.levels > 0 {
                self.play_sound("minecraft:block.beacon.deactivate", pos, None);
            }
        }
        if let BlockEntity::Conduit(c) = &entity {
            if c.active {
                self.play_sound("minecraft:block.conduit.deactivate", pos, None);
            }
        }
        for &stack in entity.items() {
            self.drop_at_block(pos, stack);
        }
        if let BlockEntity::Furnace(f) = &entity {
            let xp = self.cooking_xp(f.experience, &f.used);
            if xp > 0 {
                self.spawn_xp([pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5), xp);
            }
        }
        // Only now: a chest among the contents must not take this one's name.
        self.broken = kept;
    }

    /// Block entities in a chunk, as `(position, type, network data)`, for the chunk
    /// packet.
    pub(super) fn block_entities_in(
        &self,
        cx: i32,
        cz: i32,
    ) -> Vec<(BlockPos, i32, Option<Compound>)> {
        self.block_entities
            .iter()
            .filter(|(pos, _)| pos.chunk() == (cx, cz))
            .map(|(&pos, e)| (pos, e.type_id(), e.network_data()))
            .chain(self.movers_shown((cx, cz)))
            .chain(self.portals_shown((cx, cz)))
            .collect()
    }

    /// The experience for cooking: `earned` and that of the recipes used, each with its
    /// last part of a point as a chance.
    pub(super) fn cooking_xp(&mut self, earned: f32, used: &[(u16, i32)]) -> i32 {
        let of = |&(recipe, times): &(u16, i32)| {
            super::recipe_book::experience(recipe) * times.max(0) as f32
        };
        let mut xp = 0;
        for points in used.iter().map(of).chain([earned]) {
            let whole = points.floor();
            xp = i32::saturating_add(xp, whole as i32);
            if points > whole && self.rng.f64() < f64::from(points - whole) {
                xp = xp.saturating_add(1);
            }
        }
        xp
    }

    pub(super) fn tick_furnaces(&mut self) {
        let mut lit_changes = Vec::new();
        let mut updates = Vec::new();
        for (&pos, entity) in self.block_entities.iter_mut() {
            let BlockEntity::Furnace(f) = entity else {
                continue;
            };
            let was_lit = f.burn_left > 0;
            let mut changed = Vec::new();
            let input = f.items[FURNACE_INPUT];
            let recipe = (!input.is_empty())
                .then(|| self.recipes.cooking(f.kind, input.item))
                .flatten();
            let output = f.items[FURNACE_OUTPUT];
            let can_smelt = recipe.is_some_and(|r| {
                output.is_empty()
                    || (output.item == r.result.item
                        && output.count + r.result.count <= output.max_stack())
            });

            if f.burn_left > 0 {
                f.burn_left -= 1;
            }
            let fuel = f.items[FURNACE_FUEL];
            if f.burn_left == 0 && can_smelt && !fuel.is_empty() && fuel_ticks(fuel.item) > 0 {
                // Smokers and blast furnaces burn through fuel twice as fast.
                f.burn_left = match f.kind {
                    Cooker::Furnace => fuel_ticks(fuel.item),
                    _ => fuel_ticks(fuel.item) / 2,
                };
                f.burn_total = f.burn_left;
                f.items[FURNACE_FUEL] = match fuel_remainder(fuel.item) {
                    Some(remainder) => Stack::new(remainder, 1),
                    None if fuel.count > 1 => Stack::new(fuel.item, fuel.count - 1),
                    None => Stack::EMPTY,
                };
                changed.push(FURNACE_FUEL);
            }
            if let Some(r) = recipe {
                f.cook_total = r.cook_time;
            }
            match recipe {
                Some(r) if f.burn_left > 0 && can_smelt => {
                    f.cook += 1;
                    if f.cook >= f.cook_total {
                        f.cook = 0;
                        f.items[FURNACE_INPUT].count -= 1;
                        // A wet sponge fills a bucket waiting where the fuel goes.
                        if input.is_named("minecraft:wet_sponge")
                            && f.items[FURNACE_FUEL].is_named("minecraft:bucket")
                        {
                            if let Some(full) = ItemInfo::id_of("minecraft:water_bucket") {
                                f.items[FURNACE_FUEL] = Stack::new(full, 1);
                                changed.push(FURNACE_FUEL);
                            }
                        }
                        if f.items[FURNACE_INPUT].count <= 0 {
                            f.items[FURNACE_INPUT] = Stack::EMPTY;
                        }
                        let out = &mut f.items[FURNACE_OUTPUT];
                        if out.is_empty() {
                            *out = r.result;
                        } else {
                            out.count += r.result.count;
                        }
                        match f.used.iter_mut().find(|(id, _)| *id == r.id) {
                            Some((_, times)) => *times = times.saturating_add(1),
                            None => f.used.push((r.id, 1)),
                        }
                        changed.extend([FURNACE_INPUT, FURNACE_OUTPUT]);
                    }
                }
                _ => f.cook = (f.cook - 2).max(0),
            }

            if was_lit != (f.burn_left > 0) {
                lit_changes.push((pos, f.burn_left > 0));
            }
            if f.burn_left > 0 || f.cook > 0 || !changed.is_empty() {
                self.dirty.insert(pos.chunk());
            }
            if !f.viewers.is_empty() {
                updates.push((pos, changed));
            }
        }

        for (pos, changed) in updates {
            self.redstone_dirty.push(pos);
            self.notify_viewers(pos, &changed, None);
            let Some(BlockEntity::Furnace(f)) = self.block_entities.get(&pos) else {
                continue;
            };
            let viewers: Vec<i32> = f.viewers.iter().copied().collect();
            for viewer in viewers {
                let Some(window) = self
                    .players
                    .get(&viewer)
                    .and_then(|p| p.open.as_ref())
                    .map(|o| o.window)
                else {
                    continue;
                };
                let Some(BlockEntity::Furnace(f)) = self.block_entities.get(&pos) else {
                    break;
                };
                for packet in furnace_data(window, f) {
                    self.send(viewer, packet);
                }
            }
        }
        for (pos, lit) in lit_changes {
            let state = self.block(pos);
            let info = BlockInfo::of(state);
            if let Some(new) = info.with(state, "lit", if lit { "true" } else { "false" }) {
                self.set_block(pos, new);
            }
        }
    }
}

/// The saved id of a cooker's block entity.
fn cooker_id(kind: Cooker) -> &'static str {
    match kind {
        Cooker::Furnace => "minecraft:furnace",
        Cooker::Smoker => "minecraft:smoker",
        Cooker::BlastFurnace => "minecraft:blast_furnace",
        Cooker::Campfire => "minecraft:campfire",
    }
}

/// The furnace's progress bars: fuel left, fuel total, cook progress, cook total.
fn furnace_data(window: i32, f: &Furnace) -> Vec<Writer> {
    [f.burn_left, f.burn_total, f.cook, f.cook_total]
        .into_iter()
        .enumerate()
        .map(|(property, value)| {
            Writer::packet(clientbound::CONTAINER_SET_DATA)
                .varint(window)
                .i16(property as i16)
                .i16(value.clamp(0, i32::from(i16::MAX)) as i16)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    #[test]
    fn taking_a_furnace_result_pays_out_its_experience() {
        let dir = std::env::temp_dir().join(format!(
            "levitas-furnace-{}-{}",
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
        w.chunk(0, 0);
        let (tx, _rx) = tokio::sync::mpsc::channel(64);
        let profile = Profile {
            uuid: 4,
            name: "Smelter".to_owned(),
            properties: Vec::new(),
        };
        w.players
            .insert(1, Player::new(profile, tx, [0.5, -60.0, 0.5]));
        let pos = BlockPos::new(2, -60, 2);
        let ingot = ItemInfo::id_of("minecraft:iron_ingot").unwrap();
        let mut furnace = Furnace::default();
        furnace.items[FURNACE_OUTPUT] = Stack::new(ingot, 3);
        furnace.experience = 2.1;
        let recipe = "minecraft:iron_ingot_from_smelting_raw_iron";
        furnace.used = vec![(super::super::recipe_book::id_of(recipe).unwrap(), 3)];
        w.block_entities
            .insert(pos, BlockEntity::Furnace(Box::new(furnace)));
        let view = View::Furnace(pos, Cooker::Furnace);
        let mut slots = w.window_slots(1, view);
        slots[FURNACE_OUTPUT] = Stack::EMPTY;
        w.store_window(1, view, &slots);
        assert!(!w.orbs.is_empty(), "the smelter gets experience");
        let Some(BlockEntity::Furnace(f)) = w.block_entities.get(&pos) else {
            panic!("no furnace");
        };
        assert_eq!(f.experience, 0.0);
        assert!(f.used.is_empty());
        assert!(w.players[&1].recipe_book.knows(recipe), "cooked, so known");
    }
}
