//! Villagers and trading, following the Minecraft Wiki.
//!
//! An unemployed villager takes the profession of an unclaimed workstation near it and
//! offers that profession's novice trades. Trading earns it experience; at 10, 70, 150
//! and 250 it climbs to apprentice, journeyman, expert and master, each level adding
//! two trades picked from that level's list. Trades sell out after their uses and are
//! restocked twice a day while the villager has its workstation. A villager that never
//! traded loses its profession with its workstation. Trades are part of the game code,
//! not of the generated data, so their table is written out here from the wiki.

use levitas_nbt::{Compound, Tag};
use levitas_registry::{map_decoration, menu, villager_profession, villager_type, TagRegistry};
use serde_json::Value;

use super::containers::{View, MAX_WINDOW_ID};
use super::mobs::{Mob, MobKind};
use super::*;
use crate::click::Trade;
use crate::enchanting;

/// Entity data: the villager's type, profession and level. In 26.3 ageable mobs have an
/// age lock at 17, so this sits at 19; the serializers run ... 15 optional block state,
/// 16 particle, 17 particles, 18 villager data.
const DATA_VILLAGER: u8 = 19;
const SERIALIZER_VILLAGER_DATA: i32 = 18;
/// Experience a villager needs for each level above novice.
const LEVEL_XP: [i32; 5] = [0, 10, 70, 150, 250];
/// How far an unemployed villager looks for a workstation, sideways and up or down.
const SITE_REACH: i32 = 16;
const SITE_REACH_UP: i32 = 4;
/// Ticks between a villager's looks around for a workstation.
const SITE_CHECK_TICKS: u64 = 100;
/// Times of day villagers restock at their workstations: morning and afternoon.
const RESTOCK_TIMES: [i64; 2] = [2000, 9000];

/// What a villager does for a living.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profession {
    None,
    Nitwit,
    Armorer,
    Butcher,
    Cartographer,
    Cleric,
    Farmer,
    Fisherman,
    Fletcher,
    Leatherworker,
    Librarian,
    Mason,
    Shepherd,
    Toolsmith,
    Weaponsmith,
}

impl Profession {
    const WORKERS: [Profession; 13] = [
        Profession::Armorer,
        Profession::Butcher,
        Profession::Cartographer,
        Profession::Cleric,
        Profession::Farmer,
        Profession::Fisherman,
        Profession::Fletcher,
        Profession::Leatherworker,
        Profession::Librarian,
        Profession::Mason,
        Profession::Shepherd,
        Profession::Toolsmith,
        Profession::Weaponsmith,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Profession::None => "minecraft:none",
            Profession::Nitwit => "minecraft:nitwit",
            Profession::Armorer => "minecraft:armorer",
            Profession::Butcher => "minecraft:butcher",
            Profession::Cartographer => "minecraft:cartographer",
            Profession::Cleric => "minecraft:cleric",
            Profession::Farmer => "minecraft:farmer",
            Profession::Fisherman => "minecraft:fisherman",
            Profession::Fletcher => "minecraft:fletcher",
            Profession::Leatherworker => "minecraft:leatherworker",
            Profession::Librarian => "minecraft:librarian",
            Profession::Mason => "minecraft:mason",
            Profession::Shepherd => "minecraft:shepherd",
            Profession::Toolsmith => "minecraft:toolsmith",
            Profession::Weaponsmith => "minecraft:weaponsmith",
        }
    }

    pub fn from_name(name: &str) -> Profession {
        [Profession::None, Profession::Nitwit]
            .into_iter()
            .chain(Profession::WORKERS)
            .find(|p| p.name() == name)
            .unwrap_or(Profession::None)
    }

    /// The block a villager of this profession works at.
    fn workstation(self) -> &'static str {
        match self {
            Profession::Armorer => "minecraft:blast_furnace",
            Profession::Butcher => "minecraft:smoker",
            Profession::Cartographer => "minecraft:cartography_table",
            Profession::Cleric => "minecraft:brewing_stand",
            Profession::Farmer => "minecraft:composter",
            Profession::Fisherman => "minecraft:barrel",
            Profession::Fletcher => "minecraft:fletching_table",
            Profession::Leatherworker => "minecraft:cauldron",
            Profession::Librarian => "minecraft:lectern",
            Profession::Mason => "minecraft:stonecutter",
            Profession::Shepherd => "minecraft:loom",
            Profession::Toolsmith => "minecraft:smithing_table",
            Profession::Weaponsmith => "minecraft:grindstone",
            Profession::None | Profession::Nitwit => "",
        }
    }

    /// The profession a workstation block gives.
    fn of_workstation(block: &str) -> Option<Profession> {
        // Any filled cauldron counts too.
        let block = if block.ends_with("_cauldron") {
            "minecraft:cauldron"
        } else {
            block
        };
        Profession::WORKERS
            .into_iter()
            .find(|p| p.workstation() == block)
    }

    fn trades(self) -> bool {
        !matches!(self, Profession::None | Profession::Nitwit)
    }

    fn title(self) -> &'static str {
        match self {
            Profession::Armorer => "Armorer",
            Profession::Butcher => "Butcher",
            Profession::Cartographer => "Cartographer",
            Profession::Cleric => "Cleric",
            Profession::Farmer => "Farmer",
            Profession::Fisherman => "Fisherman",
            Profession::Fletcher => "Fletcher",
            Profession::Leatherworker => "Leatherworker",
            Profession::Librarian => "Librarian",
            Profession::Mason => "Mason",
            Profession::Shepherd => "Shepherd",
            Profession::Toolsmith => "Toolsmith",
            Profession::Weaponsmith => "Weaponsmith",
            Profession::None | Profession::Nitwit => "Villager",
        }
    }
}

/// One trade on offer.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub buy: Stack,
    pub buy_b: Stack,
    pub sell: Stack,
    pub uses: i32,
    pub max_uses: i32,
    /// Experience the villager earns per trade.
    pub xp: i32,
    pub price_multiplier: f32,
    /// How much it has been wanted: it rises when the trade sells out between
    /// restocks and falls when it does not, and raises the price while positive.
    pub demand: i32,
}

impl Offer {
    /// What demand adds to the first cost: the base price times demand times the
    /// price multiplier, rounded down, never below 0.
    pub fn demand_bonus(&self) -> i32 {
        ((self.buy.count as f32 * self.demand as f32 * self.price_multiplier).floor() as i32).max(0)
    }

    /// At a restock: demand goes up by the uses and down by the uses left.
    fn update_demand(&mut self) {
        self.demand = self.demand + self.uses - (self.max_uses - self.uses);
    }

    fn to_nbt(&self) -> Compound {
        let mut nbt = Compound::new()
            .with("buy", self.buy.to_nbt())
            .with("sell", self.sell.to_nbt())
            .with("uses", self.uses)
            .with("maxUses", self.max_uses)
            .with("xp", self.xp)
            .with("rewardExp", true)
            .with("priceMultiplier", self.price_multiplier)
            .with("specialPrice", 0)
            .with("demand", self.demand);
        if !self.buy_b.is_empty() {
            nbt.insert("buyB", self.buy_b.to_nbt());
        }
        nbt
    }

    fn from_nbt(nbt: &Compound) -> Option<Offer> {
        let stack = |key: &str| nbt.compound(key).map_or(Stack::EMPTY, Stack::from_nbt);
        let offer = Offer {
            buy: stack("buy"),
            buy_b: stack("buyB"),
            sell: stack("sell"),
            uses: nbt.int("uses").unwrap_or(0) as i32,
            max_uses: nbt.int("maxUses").unwrap_or(12) as i32,
            xp: nbt.int("xp").unwrap_or(1) as i32,
            price_multiplier: nbt.float("priceMultiplier").unwrap_or(0.05) as f32,
            demand: nbt.int("demand").unwrap_or(0) as i32,
        };
        (!offer.buy.is_empty() && !offer.sell.is_empty()).then_some(offer)
    }

    pub fn sold_out(&self) -> bool {
        self.uses >= self.max_uses
    }
}

pub struct Villager {
    /// The biome kind it comes from (`minecraft:plains`, ...), which sets its clothes.
    pub kind: &'static str,
    pub profession: Profession,
    pub level: i32,
    pub xp: i32,
    pub offers: Vec<Offer>,
    /// The workstation it claimed.
    pub job_site: Option<BlockPos>,
    /// The player trading with it, who alone may.
    pub customer: Option<i32>,
    next_site_check: u64,
    /// What players did to it: curing it is the lasting good word that lowers their
    /// prices.
    pub gossips: Vec<Gossip>,
    /// A wandering trader: Hero of the Village does not lower its prices.
    pub wandering: bool,
    /// Its bed (the head), the bell it meets at, and the bed it lies in now.
    pub home: Option<BlockPos>,
    pub meeting: Option<BlockPos>,
    pub sleeping: Option<BlockPos>,
    /// Food and crops it carries (8 slots).
    pub inventory: Vec<Stack>,
}

/// What players did to a villager, as vanilla keeps it (`Gossips`): a kind, a strength
/// and the player it is about.
#[derive(Debug, Clone)]
pub struct Gossip {
    pub kind: String,
    pub value: i32,
    pub target: u128,
}

/// How much a kind of gossip counts towards a player's reputation.
fn gossip_weight(kind: &str) -> i32 {
    match kind {
        "minecraft:major_positive" | "major_positive" => 5,
        "minecraft:minor_positive" | "minor_positive" | "minecraft:trading" | "trading" => 1,
        "minecraft:minor_negative" | "minor_negative" => -1,
        "minecraft:major_negative" | "major_negative" => -5,
        _ => 0,
    }
}

/// How many items come off a trade's first cost, as the wiki gives vanilla's price: the
/// Hero of the Village effect takes off 30% plus 6.25% a level beyond the first (at
/// least one item, and not at wandering traders), and good reputation takes off the
/// price multiplier times the reputation. At least one item is always paid.
pub fn discount(offer: &Offer, hero_amp: Option<u8>, reputation: i32, wandering: bool) -> i32 {
    let price = offer.buy.count;
    let hero = match hero_amp {
        Some(amp) if !wandering => {
            ((price as f32 * (0.3 + 0.0625 * f32::from(amp))).floor() as i32).max(1)
        }
        _ => 0,
    };
    let good_name = (offer.price_multiplier * reputation.max(0) as f32).floor() as i32;
    (hero + good_name).clamp(0, (price - 1).max(0))
}

impl Villager {
    pub fn new(kind: &'static str) -> Self {
        Villager {
            kind,
            profession: Profession::None,
            level: 1,
            xp: 0,
            offers: Vec::new(),
            job_site: None,
            customer: None,
            next_site_check: 0,
            gossips: Vec::new(),
            wandering: false,
            home: None,
            meeting: None,
            sleeping: None,
            inventory: Vec::new(),
        }
    }

    /// A wandering trader offering 5 regular trades and 1 special trade for emeralds.
    pub fn new_wandering_trader(rng: &mut Rng) -> Self {
        let mut v = Villager::new("minecraft:plains");
        v.wandering = true;
        let emerald = ItemInfo::id_of("minecraft:emerald").unwrap_or(0);
        let regular_trades: &[(i32, &str, i32, i32)] = &[
            (1, "minecraft:fern", 1, 12),
            (1, "minecraft:dandelion", 1, 12),
            (1, "minecraft:poppy", 1, 12),
            (1, "minecraft:blue_orchid", 1, 12),
            (1, "minecraft:allium", 1, 12),
            (1, "minecraft:azure_bluet", 1, 12),
            (1, "minecraft:red_tulip", 1, 12),
            (1, "minecraft:orange_tulip", 1, 12),
            (1, "minecraft:white_tulip", 1, 12),
            (1, "minecraft:pink_tulip", 1, 12),
            (1, "minecraft:oxeye_daisy", 1, 12),
            (1, "minecraft:cornflower", 1, 12),
            (1, "minecraft:lily_of_the_valley", 1, 12),
            (1, "minecraft:wheat_seeds", 1, 12),
            (1, "minecraft:pumpkin_seeds", 1, 12),
            (1, "minecraft:melon_seeds", 1, 12),
            (1, "minecraft:beetroot_seeds", 1, 12),
            (1, "minecraft:moss_block", 2, 12),
            (1, "minecraft:pointed_dripstone", 2, 8),
            (1, "minecraft:lily_pad", 2, 12),
            (1, "minecraft:glowstone", 1, 8),
            (1, "minecraft:sea_pickle", 1, 12),
            (1, "minecraft:kelp", 3, 12),
            (1, "minecraft:cactus", 1, 12),
            (1, "minecraft:sugar_cane", 1, 12),
            (4, "minecraft:slime_ball", 1, 5),
            (1, "minecraft:vine", 3, 12),
            (1, "minecraft:sand", 4, 12),
            (1, "minecraft:red_sand", 4, 12),
            (1, "minecraft:brown_mushroom", 1, 12),
            (1, "minecraft:red_mushroom", 1, 12),
            (1, "minecraft:gunpowder", 1, 8),
        ];
        let special_trades: &[(i32, &str, i32, i32)] = &[
            (5, "minecraft:nautilus_shell", 1, 5),
            (6, "minecraft:blue_ice", 1, 6),
            (3, "minecraft:packed_ice", 1, 6),
            (3, "minecraft:podzol", 3, 8),
            (5, "minecraft:oak_sapling", 1, 8),
            (5, "minecraft:spruce_sapling", 1, 8),
            (5, "minecraft:birch_sapling", 1, 8),
            (5, "minecraft:jungle_sapling", 1, 8),
            (5, "minecraft:acacia_sapling", 1, 8),
            (5, "minecraft:dark_oak_sapling", 1, 8),
            (5, "minecraft:cherry_sapling", 1, 8),
            (5, "minecraft:pale_oak_sapling", 1, 8),
        ];
        let mut pool: Vec<&(i32, &str, i32, i32)> = regular_trades.iter().collect();
        for _ in 0..5 {
            if pool.is_empty() {
                break;
            }
            let idx = rng.below(pool.len() as u32) as usize;
            let &(cost, item_name, count, max_uses) = pool.swap_remove(idx);
            if let Some(item_id) = ItemInfo::id_of(item_name) {
                v.offers.push(Offer {
                    buy: Stack::new(emerald, cost),
                    buy_b: Stack::EMPTY,
                    sell: Stack::new(item_id, count),
                    uses: 0,
                    max_uses,
                    xp: 0,
                    price_multiplier: 0.05,
                    demand: 0,
                });
            }
        }
        let special_idx = rng.below(special_trades.len() as u32) as usize;
        let &(cost, item_name, count, max_uses) = &special_trades[special_idx];
        if let Some(item_id) = ItemInfo::id_of(item_name) {
            v.offers.push(Offer {
                buy: Stack::new(emerald, cost),
                buy_b: Stack::EMPTY,
                sell: Stack::new(item_id, count),
                uses: 0,
                max_uses,
                xp: 0,
                price_multiplier: 0.05,
                demand: 0,
            });
        }
        v
    }

    pub fn write_nbt(&self, nbt: &mut Compound) {
        nbt.insert(
            "VillagerData",
            Compound::new()
                .with("type", self.kind)
                .with("profession", self.profession.name())
                .with("level", self.level),
        );
        nbt.insert("Xp", self.xp);
        nbt.insert(
            "Offers",
            Compound::new().with(
                "Recipes",
                self.offers
                    .iter()
                    .map(|o| Tag::Compound(o.to_nbt()))
                    .collect::<Vec<_>>(),
            ),
        );
        if !self.gossips.is_empty() {
            let gossips: Vec<Tag> = self
                .gossips
                .iter()
                .map(|g| {
                    let t = g.target;
                    let target = vec![
                        (t >> 96) as i32,
                        (t >> 64) as i32,
                        (t >> 32) as i32,
                        t as i32,
                    ];
                    Tag::Compound(
                        Compound::new()
                            .with("Type", g.kind.as_str())
                            .with("Value", g.value)
                            .with("Target", target),
                    )
                })
                .collect();
            nbt.insert("Gossips", gossips);
        }
        let mut memories = Compound::new();
        for (key, place) in [
            ("minecraft:job_site", self.job_site),
            ("minecraft:home", self.home),
            ("minecraft:meeting_point", self.meeting),
        ] {
            if let Some(p) = place {
                memories.insert(
                    key,
                    Compound::new().with(
                        "value",
                        Compound::new()
                            .with("pos", vec![p.x, p.y, p.z])
                            .with("dimension", "minecraft:overworld"),
                    ),
                );
            }
        }
        if !memories.is_empty() {
            nbt.insert("Brain", Compound::new().with("memories", memories));
        }
        if !self.inventory.is_empty() {
            let items: Vec<Tag> = self
                .inventory
                .iter()
                .map(|s| Tag::Compound(s.to_nbt()))
                .collect();
            nbt.insert("Inventory", items);
        }
    }

    pub fn read_nbt(nbt: &Compound) -> Self {
        let data = nbt.compound("VillagerData");
        let kind = data
            .and_then(|d| d.str("type"))
            .and_then(|t| villager_type::NAMES.iter().find(|&&n| n == t))
            .copied()
            .unwrap_or("minecraft:plains");
        let mut v = Villager::new(kind);
        let profession = data.and_then(|d| d.str("profession")).unwrap_or("");
        v.profession = Profession::from_name(&super::selectors::full_name(profession));
        v.level = data.and_then(|d| d.int("level")).unwrap_or(1).clamp(1, 5) as i32;
        v.xp = nbt.int("Xp").unwrap_or(0) as i32;
        v.gossips = nbt
            .list("Gossips")
            .unwrap_or_default()
            .iter()
            .filter_map(Tag::as_compound)
            .filter_map(|g| {
                let &[a, b, c, d] = g.int_array("Target")? else {
                    return None;
                };
                Some(Gossip {
                    kind: g.str("Type")?.to_owned(),
                    value: g.int("Value")? as i32,
                    target: (u128::from(a as u32) << 96)
                        | (u128::from(b as u32) << 64)
                        | (u128::from(c as u32) << 32)
                        | u128::from(d as u32),
                })
            })
            .collect();
        v.offers = nbt
            .compound("Offers")
            .and_then(|o| o.list("Recipes"))
            .unwrap_or_default()
            .iter()
            .filter_map(Tag::as_compound)
            .filter_map(Offer::from_nbt)
            .collect();
        let memory = |key: &str| {
            nbt.compound("Brain")
                .and_then(|b| b.compound("memories"))
                .and_then(|m| m.compound(key))
                .and_then(|j| j.compound("value"))
                .and_then(|v| v.int_array("pos"))
                .and_then(|p| match p {
                    &[x, y, z] => Some(BlockPos::new(x, y, z)),
                    _ => None,
                })
        };
        v.job_site = memory("minecraft:job_site");
        v.home = memory("minecraft:home");
        v.meeting = memory("minecraft:meeting_point");
        v.inventory = nbt
            .list("Inventory")
            .unwrap_or_default()
            .iter()
            .filter_map(Tag::as_compound)
            .map(Stack::from_nbt)
            .filter(|s| !s.is_empty())
            .take(super::village_life::VILLAGER_SLOTS)
            .collect();
        v
    }

    /// The entity data that dresses the villager for its kind, profession and level.
    pub fn data_packet(&self, id: i32) -> Writer {
        let index =
            |names: &[&str], name: &str| names.iter().position(|&n| n == name).unwrap_or(0) as i32;
        Writer::packet(clientbound::SET_ENTITY_DATA)
            .varint(id)
            .u8(DATA_VILLAGER)
            .varint(SERIALIZER_VILLAGER_DATA)
            .varint(index(villager_type::NAMES, self.kind))
            .varint(index(villager_profession::NAMES, self.profession.name()))
            .varint(self.level)
            .u8(0xFF)
    }

    /// A player's standing with it: the gossip about them, weighed.
    pub fn reputation(&self, player: u128) -> i32 {
        self.gossips
            .iter()
            .filter(|g| g.target == player)
            .map(|g| g.value * gossip_weight(&g.kind))
            .sum()
    }

    /// `player` cured it: as in vanilla since 1.20.2, only the first cure by a player
    /// counts (major positive 20, minor positive 25).
    pub fn cured_by(&mut self, player: u128) {
        let major = "minecraft:major_positive";
        if self
            .gossips
            .iter()
            .any(|g| g.target == player && g.kind == major)
        {
            return;
        }
        self.gossips.push(Gossip {
            kind: major.to_owned(),
            value: 20,
            target: player,
        });
        self.gossips.push(Gossip {
            kind: "minecraft:minor_positive".to_owned(),
            value: 25,
            target: player,
        });
    }

    /// The trades as `player` sees them in the trading screen, with Hero of the Village
    /// and their reputation taken off.
    pub fn trades_for_player(&self, hero_amp: Option<u8>, player: u128) -> Vec<Trade> {
        let reputation = self.reputation(player);
        self.offers
            .iter()
            .map(|o| {
                let off = discount(o, hero_amp, reputation, self.wandering);
                let cost = (o.buy.count + o.demand_bonus() - off).clamp(1, o.buy.max_stack());
                let buy = o.buy.with_count(cost);
                Trade {
                    buy,
                    buy_b: o.buy_b,
                    sell: o.sell,
                    left: o.max_uses - o.uses,
                }
            })
            .collect()
    }

    /// Adds two trades of the villager's current level.
    fn add_trades(&mut self, rng: &mut Rng) {
        let mut pool: Vec<&Spec> = table(self.profession)
            .iter()
            .filter(|s| s.level == self.level && s.offered_by(self.kind))
            .collect();
        for _ in 0..2 {
            if pool.is_empty() {
                break;
            }
            let spec = pool.swap_remove(rng.below(pool.len() as u32) as usize);
            if let Some(offer) = spec.offer(rng) {
                self.offers.push(offer);
            }
        }
    }

    fn restock(&mut self) {
        for offer in &mut self.offers {
            offer.update_demand();
            offer.uses = 0;
        }
    }

    /// The trades as the trading screen's click handling sees them.
    #[allow(dead_code)]
    pub fn trades(&self) -> Vec<Trade> {
        self.trades_for_player(None, 0)
    }
}

const DATA_ZOMBIE_VILLAGER_CONVERTING: u8 = 19;
const DATA_ZOMBIE_VILLAGER_DATA: u8 = 20;
const SERIALIZER_BOOLEAN: i32 = 8;

pub fn zombie_villager_data(id: i32, converting: bool, v: &Villager) -> Writer {
    let index =
        |names: &[&str], name: &str| names.iter().position(|&n| n == name).unwrap_or(0) as i32;
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_ZOMBIE_VILLAGER_CONVERTING)
        .varint(SERIALIZER_BOOLEAN)
        .bool(converting)
        .u8(DATA_ZOMBIE_VILLAGER_DATA)
        .varint(SERIALIZER_VILLAGER_DATA)
        .varint(index(villager_type::NAMES, v.kind))
        .varint(index(villager_profession::NAMES, v.profession.name()))
        .varint(v.level)
        .u8(0xFF)
}

pub fn zombie_villager_converting_packet(id: i32, converting: bool) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_ZOMBIE_VILLAGER_CONVERTING)
        .varint(SERIALIZER_BOOLEAN)
        .bool(converting)
        .u8(0xFF)
}

/// Fixed prices and amounts, or an enchanted item or book priced by its enchantments.
#[derive(Clone, Copy)]
enum Kind {
    Plain,
    /// An enchanted copy of `sell`, costing this many emeralds plus the enchanting level.
    Enchanted(i32),
    /// An enchanted book for emeralds and a book.
    Book,
    /// An explorer map, offered only by villagers of these kinds (all when empty). The
    /// map is drawn when the trade is made (see `World::draw_explorer_maps`).
    Explorer(&'static [&'static str]),
}

/// A line of the trade table.
struct Spec {
    level: i32,
    buy: (&'static str, i32),
    buy_b: (&'static str, i32),
    sell: (&'static str, i32),
    max_uses: i32,
    xp: i32,
    kind: Kind,
}

const fn t(
    level: i32,
    buy: (&'static str, i32),
    sell: (&'static str, i32),
    max_uses: i32,
    xp: i32,
) -> Spec {
    Spec {
        level,
        buy,
        buy_b: ("", 0),
        sell,
        max_uses,
        xp,
        kind: Kind::Plain,
    }
}

/// A trade taking a second item along with the emeralds.
const fn t2(
    level: i32,
    buy: (&'static str, i32),
    buy_b: (&'static str, i32),
    sell: (&'static str, i32),
    max_uses: i32,
    xp: i32,
) -> Spec {
    Spec {
        level,
        buy,
        buy_b,
        sell,
        max_uses,
        xp,
        kind: Kind::Plain,
    }
}

/// An enchanted item for `base` emeralds plus its enchanting level.
const fn ench(level: i32, base: i32, sell: &'static str, xp: i32) -> Spec {
    Spec {
        level,
        buy: ("emerald", base),
        buy_b: ("", 0),
        sell: (sell, 1),
        max_uses: 3,
        xp,
        kind: Kind::Enchanted(base),
    }
}

const fn book(level: i32, xp: i32) -> Spec {
    Spec {
        level,
        buy: ("emerald", 1),
        buy_b: ("book", 1),
        sell: ("enchanted_book", 1),
        max_uses: 12,
        xp,
        kind: Kind::Book,
    }
}

const E: &str = "emerald";

/// An explorer map for emeralds and a compass.
const fn explorer(
    level: i32,
    emeralds: i32,
    sell: &'static str,
    xp: i32,
    kinds: &'static [&'static str],
) -> Spec {
    Spec {
        level,
        buy: (E, emeralds),
        buy_b: ("compass", 1),
        sell: (sell, 1),
        max_uses: 12,
        xp,
        kind: Kind::Explorer(kinds),
    }
}

/// The structure each explorer map leads to (a `#minecraft:on_*_maps` tag's member) and
/// the marker it shows there.
const EXPLORER_MAPS: &[(&str, &str, i32)] = &[
    (
        "jungle_pyramid_map",
        "jungle_pyramid",
        map_decoration::JUNGLE_TEMPLE,
    ),
    ("swamp_hut_map", "swamp_hut", map_decoration::SWAMP_HUT),
    (
        "desert_village_map",
        "village_desert",
        map_decoration::VILLAGE_DESERT,
    ),
    (
        "plains_village_map",
        "village_plains",
        map_decoration::VILLAGE_PLAINS,
    ),
    (
        "savanna_village_map",
        "village_savanna",
        map_decoration::VILLAGE_SAVANNA,
    ),
    (
        "snowy_village_map",
        "village_snowy",
        map_decoration::VILLAGE_SNOWY,
    ),
    (
        "taiga_village_map",
        "village_taiga",
        map_decoration::VILLAGE_TAIGA,
    ),
    (
        "buried_trial_chambers_map",
        "trial_chambers",
        map_decoration::TRIAL_CHAMBERS,
    ),
    ("ocean_monument_map", "monument", map_decoration::MONUMENT),
    ("woodland_mansion_map", "mansion", map_decoration::MANSION),
];

/// The structure and marker of an explorer map item.
fn explorer_target(item: i32) -> Option<(&'static str, i32)> {
    let name = ItemInfo::get(item)?.name.strip_prefix("minecraft:")?;
    EXPLORER_MAPS
        .iter()
        .chain(LOOT_MAPS)
        .find(|(n, _, _)| *n == name)
        .map(|&(_, structure, decoration)| (structure, decoration))
}

/// Maps found in structure chests, with what they lead to. Treasure maps are drawn
/// closer in (scale 1). Abandoned camp maps have no structure Levitas generates, so
/// they come out of no chest, as vanilla drops a map it cannot draw.
const LOOT_MAPS: &[(&str, &str, i32)] = &[
    (
        "buried_treasure_map",
        "buried_treasure",
        map_decoration::RED_X,
    ),
    (
        "buried_ancient_city_map",
        "ancient_city",
        map_decoration::ANCIENT_CITY,
    ),
    (
        "buried_mineshaft_map",
        "mineshaft",
        map_decoration::MINESHAFT,
    ),
    (
        "desert_pyramid_map",
        "desert_pyramid",
        map_decoration::DESERT_PYRAMID,
    ),
    (
        "warm_ocean_ruins_map",
        "ocean_ruin_warm",
        map_decoration::OCEAN_RUIN_WARM,
    ),
];

/// Whether an item is one of 26.3's explorer or treasure map items.
pub fn is_explorer_map(item: i32) -> bool {
    ItemInfo::get(item).is_some_and(|i| i.name != "minecraft:filled_map")
        && TagRegistry::get("minecraft:item").is_some_and(|t| {
            t.members("minecraft:clonable_maps")
                .contains(&i64::from(item))
        })
}

/// How far explorer maps look for their structure, in chunks.
const EXPLORER_SEARCH: i32 = 100;

const FARMER: &[Spec] = &[
    t(1, ("wheat", 20), (E, 1), 16, 2),
    t(1, ("potato", 26), (E, 1), 16, 2),
    t(1, ("carrot", 22), (E, 1), 16, 2),
    t(1, ("beetroot", 15), (E, 1), 16, 2),
    t(1, (E, 1), ("bread", 6), 16, 1),
    t(2, ("pumpkin", 6), (E, 1), 12, 10),
    t(2, (E, 1), ("pumpkin_pie", 4), 12, 5),
    t(2, (E, 1), ("apple", 4), 16, 5),
    t(3, (E, 3), ("cookie", 18), 12, 10),
    t(3, ("melon", 4), (E, 1), 12, 20),
    t(4, (E, 1), ("cake", 1), 12, 15),
    t(4, (E, 1), ("suspicious_stew", 1), 12, 15),
    t(5, (E, 3), ("golden_carrot", 3), 12, 30),
    t(5, (E, 4), ("glistering_melon_slice", 3), 12, 30),
];

const FISHERMAN: &[Spec] = &[
    t(1, ("string", 20), (E, 1), 16, 2),
    t(1, ("coal", 10), (E, 1), 16, 2),
    t2(1, (E, 1), ("cod", 6), ("cooked_cod", 6), 16, 1),
    t(1, (E, 3), ("cod_bucket", 1), 16, 1),
    t(2, ("cod", 15), (E, 1), 16, 10),
    t2(2, (E, 1), ("salmon", 6), ("cooked_salmon", 6), 16, 5),
    t(2, (E, 2), ("campfire", 1), 12, 5),
    t(3, ("salmon", 13), (E, 1), 16, 20),
    ench(3, 3, "fishing_rod", 10),
    t(4, ("tropical_fish", 6), (E, 1), 12, 30),
    t(5, ("pufferfish", 4), (E, 1), 12, 30),
    t(5, ("oak_boat", 1), (E, 1), 12, 30),
];

const SHEPHERD: &[Spec] = &[
    t(1, ("white_wool", 18), (E, 1), 16, 2),
    t(1, ("brown_wool", 18), (E, 1), 16, 2),
    t(1, ("black_wool", 18), (E, 1), 16, 2),
    t(1, ("gray_wool", 18), (E, 1), 16, 2),
    t(1, (E, 2), ("shears", 1), 12, 1),
    t(2, ("white_dye", 12), (E, 1), 16, 10),
    t(2, ("gray_dye", 12), (E, 1), 16, 10),
    t(2, ("black_dye", 12), (E, 1), 16, 10),
    t(2, ("light_blue_dye", 12), (E, 1), 16, 10),
    t(2, ("lime_dye", 12), (E, 1), 16, 10),
    t(2, (E, 1), ("white_wool", 1), 16, 5),
    t(2, (E, 1), ("white_carpet", 4), 16, 5),
    t(3, ("light_gray_dye", 12), (E, 1), 16, 20),
    t(3, ("orange_dye", 12), (E, 1), 16, 20),
    t(3, ("red_dye", 12), (E, 1), 16, 20),
    t(3, ("pink_dye", 12), (E, 1), 16, 20),
    t(3, (E, 3), ("white_bed", 1), 12, 10),
    t(4, ("brown_dye", 12), (E, 1), 16, 30),
    t(4, ("purple_dye", 12), (E, 1), 16, 30),
    t(4, ("blue_dye", 12), (E, 1), 16, 30),
    t(4, ("green_dye", 12), (E, 1), 16, 30),
    t(4, ("magenta_dye", 12), (E, 1), 16, 30),
    t(4, ("cyan_dye", 12), (E, 1), 16, 30),
    t(4, (E, 3), ("white_banner", 1), 12, 15),
    t(5, (E, 2), ("painting", 3), 12, 30),
];

const FLETCHER: &[Spec] = &[
    t(1, ("stick", 32), (E, 1), 16, 2),
    t(1, (E, 1), ("arrow", 16), 12, 1),
    t2(1, (E, 1), ("gravel", 10), ("flint", 10), 12, 1),
    t(2, ("flint", 26), (E, 1), 12, 10),
    t(2, (E, 2), ("bow", 1), 12, 5),
    t(3, ("string", 14), (E, 1), 16, 20),
    t(3, (E, 3), ("crossbow", 1), 12, 10),
    t(4, ("feather", 24), (E, 1), 16, 30),
    ench(4, 2, "bow", 15),
    t(5, ("tripwire_hook", 8), (E, 1), 12, 30),
    ench(5, 3, "crossbow", 15),
];

const LIBRARIAN: &[Spec] = &[
    t(1, ("paper", 24), (E, 1), 16, 2),
    book(1, 1),
    t(1, (E, 9), ("bookshelf", 1), 12, 1),
    t(2, ("book", 4), (E, 1), 12, 10),
    book(2, 5),
    t(2, (E, 1), ("lantern", 1), 12, 5),
    t(3, ("ink_sac", 5), (E, 1), 12, 20),
    book(3, 10),
    t(3, (E, 1), ("glass", 4), 12, 10),
    t(4, ("writable_book", 2), (E, 1), 12, 30),
    book(4, 15),
    t(4, (E, 5), ("clock", 1), 12, 15),
    t(4, (E, 4), ("compass", 1), 12, 15),
    t(5, (E, 20), ("name_tag", 1), 12, 30),
];

const CARTOGRAPHER: &[Spec] = &[
    t(1, ("paper", 24), (E, 1), 16, 2),
    t(1, (E, 7), ("map", 1), 12, 1),
    t(2, ("glass_pane", 11), (E, 1), 16, 10),
    explorer(
        2,
        8,
        "jungle_pyramid_map",
        5,
        &["swamp", "savanna", "desert"],
    ),
    explorer(2, 8, "swamp_hut_map", 5, &["taiga", "snow", "jungle"]),
    explorer(2, 8, "desert_village_map", 5, &["savanna", "jungle"]),
    explorer(
        2,
        8,
        "plains_village_map",
        5,
        &["taiga", "snow", "savanna", "desert"],
    ),
    explorer(
        2,
        8,
        "savanna_village_map",
        5,
        &["plains", "jungle", "desert"],
    ),
    explorer(2, 8, "snowy_village_map", 5, &["taiga", "swamp"]),
    explorer(2, 8, "taiga_village_map", 5, &["swamp", "snow", "plains"]),
    t(3, ("compass", 1), (E, 1), 12, 20),
    explorer(3, 12, "buried_trial_chambers_map", 10, &[]),
    explorer(3, 13, "ocean_monument_map", 10, &[]),
    t(4, (E, 7), ("item_frame", 1), 12, 15),
    t(4, (E, 3), ("white_banner", 1), 12, 15),
    t(5, (E, 8), ("globe_banner_pattern", 1), 12, 30),
    explorer(5, 14, "woodland_mansion_map", 30, &[]),
];

const CLERIC: &[Spec] = &[
    t(1, ("rotten_flesh", 32), (E, 1), 16, 2),
    t(1, (E, 1), ("redstone", 2), 12, 1),
    t(2, ("gold_ingot", 3), (E, 1), 12, 10),
    t(2, (E, 1), ("lapis_lazuli", 1), 12, 5),
    t(3, ("rabbit_foot", 2), (E, 1), 12, 20),
    t(3, (E, 4), ("glowstone", 1), 12, 10),
    t(4, ("turtle_scute", 4), (E, 1), 12, 30),
    t(4, ("glass_bottle", 9), (E, 1), 12, 30),
    t(4, (E, 5), ("ender_pearl", 1), 12, 15),
    t(5, ("nether_wart", 22), (E, 1), 12, 30),
    t(5, (E, 3), ("experience_bottle", 1), 12, 30),
];

const ARMORER: &[Spec] = &[
    t(1, ("coal", 15), (E, 1), 16, 2),
    t(1, (E, 7), ("iron_leggings", 1), 12, 1),
    t(1, (E, 4), ("iron_boots", 1), 12, 1),
    t(1, (E, 5), ("iron_helmet", 1), 12, 1),
    t(1, (E, 9), ("iron_chestplate", 1), 12, 1),
    t(2, ("iron_ingot", 4), (E, 1), 12, 10),
    t(2, (E, 36), ("bell", 1), 12, 5),
    t(2, (E, 1), ("chainmail_boots", 1), 12, 5),
    t(2, (E, 3), ("chainmail_leggings", 1), 12, 5),
    t(3, ("lava_bucket", 1), (E, 1), 12, 20),
    t(3, ("diamond", 1), (E, 1), 12, 20),
    t(3, (E, 1), ("chainmail_helmet", 1), 12, 10),
    t(3, (E, 4), ("chainmail_chestplate", 1), 12, 10),
    t(3, (E, 5), ("shield", 1), 12, 10),
    ench(4, 14, "diamond_leggings", 15),
    ench(4, 8, "diamond_boots", 15),
    ench(5, 8, "diamond_helmet", 30),
    ench(5, 16, "diamond_chestplate", 30),
];

const WEAPONSMITH: &[Spec] = &[
    t(1, ("coal", 15), (E, 1), 16, 2),
    t(1, (E, 3), ("iron_axe", 1), 12, 1),
    ench(1, 2, "iron_sword", 1),
    t(2, ("iron_ingot", 4), (E, 1), 12, 10),
    t(2, (E, 36), ("bell", 1), 12, 5),
    t(3, ("flint", 24), (E, 1), 12, 20),
    t(4, ("diamond", 1), (E, 1), 12, 30),
    ench(4, 12, "diamond_axe", 15),
    ench(5, 8, "diamond_sword", 30),
];

const TOOLSMITH: &[Spec] = &[
    t(1, ("coal", 15), (E, 1), 16, 2),
    t(1, (E, 1), ("stone_axe", 1), 12, 1),
    t(1, (E, 1), ("stone_shovel", 1), 12, 1),
    t(1, (E, 1), ("stone_pickaxe", 1), 12, 1),
    t(1, (E, 1), ("stone_hoe", 1), 12, 1),
    t(2, ("iron_ingot", 4), (E, 1), 12, 10),
    t(2, (E, 36), ("bell", 1), 12, 5),
    t(3, ("flint", 30), (E, 1), 12, 20),
    ench(3, 1, "iron_axe", 10),
    ench(3, 2, "iron_shovel", 10),
    ench(3, 3, "iron_pickaxe", 10),
    t(3, (E, 4), ("diamond_hoe", 1), 3, 10),
    t(4, ("diamond", 1), (E, 1), 12, 30),
    ench(4, 12, "diamond_axe", 15),
    ench(4, 5, "diamond_shovel", 15),
    ench(5, 13, "diamond_pickaxe", 30),
];

const BUTCHER: &[Spec] = &[
    t(1, ("chicken", 14), (E, 1), 16, 2),
    t(1, ("porkchop", 7), (E, 1), 16, 2),
    t(1, ("rabbit", 4), (E, 1), 16, 2),
    t(1, (E, 1), ("rabbit_stew", 1), 12, 1),
    t(2, ("coal", 15), (E, 1), 16, 2),
    t(2, (E, 1), ("cooked_porkchop", 5), 16, 5),
    t(2, (E, 1), ("cooked_chicken", 8), 16, 5),
    t(3, ("mutton", 7), (E, 1), 16, 20),
    t(3, ("beef", 10), (E, 1), 16, 20),
    t(4, ("dried_kelp_block", 10), (E, 1), 12, 30),
    t(5, ("sweet_berries", 10), (E, 1), 12, 30),
];

const LEATHERWORKER: &[Spec] = &[
    t(1, ("leather", 6), (E, 1), 16, 2),
    t(1, (E, 3), ("leather_leggings", 1), 12, 1),
    t(1, (E, 7), ("leather_chestplate", 1), 12, 1),
    t(2, ("flint", 26), (E, 1), 12, 10),
    t(2, (E, 5), ("leather_helmet", 1), 12, 5),
    t(2, (E, 4), ("leather_boots", 1), 12, 5),
    t(3, ("rabbit_hide", 9), (E, 1), 12, 20),
    t(3, (E, 7), ("leather_chestplate", 1), 12, 10),
    t(4, ("turtle_scute", 4), (E, 1), 12, 30),
    t(4, (E, 6), ("leather_horse_armor", 1), 12, 15),
    t(5, (E, 6), ("saddle", 1), 12, 30),
    t(5, (E, 5), ("leather_helmet", 1), 12, 30),
];

const MASON: &[Spec] = &[
    t(1, ("clay_ball", 10), (E, 1), 16, 2),
    t(1, (E, 1), ("brick", 10), 16, 1),
    t(2, ("stone", 20), (E, 1), 16, 10),
    t(2, (E, 1), ("chiseled_stone_bricks", 4), 16, 5),
    t(3, ("granite", 16), (E, 1), 16, 20),
    t(3, ("andesite", 16), (E, 1), 16, 20),
    t(3, ("diorite", 16), (E, 1), 16, 20),
    t(3, (E, 1), ("polished_andesite", 4), 16, 10),
    t(3, (E, 1), ("polished_diorite", 4), 16, 10),
    t(3, (E, 1), ("polished_granite", 4), 16, 10),
    t(4, ("quartz", 12), (E, 1), 12, 30),
    t(4, (E, 1), ("white_terracotta", 1), 12, 15),
    t(4, (E, 1), ("white_glazed_terracotta", 1), 12, 15),
    t(5, (E, 1), ("quartz_pillar", 1), 12, 30),
    t(5, (E, 1), ("quartz_block", 1), 12, 30),
];

fn table(profession: Profession) -> &'static [Spec] {
    match profession {
        Profession::Farmer => FARMER,
        Profession::Fisherman => FISHERMAN,
        Profession::Shepherd => SHEPHERD,
        Profession::Fletcher => FLETCHER,
        Profession::Librarian => LIBRARIAN,
        Profession::Cartographer => CARTOGRAPHER,
        Profession::Cleric => CLERIC,
        Profession::Armorer => ARMORER,
        Profession::Weaponsmith => WEAPONSMITH,
        Profession::Toolsmith => TOOLSMITH,
        Profession::Butcher => BUTCHER,
        Profession::Leatherworker => LEATHERWORKER,
        Profession::Mason => MASON,
        Profession::None | Profession::Nitwit => &[],
    }
}

fn item(name: &str, count: i32) -> Option<Stack> {
    if name.is_empty() {
        return Some(Stack::EMPTY);
    }
    let id = ItemInfo::id_of(&format!("minecraft:{name}"))?;
    Some(Stack::new(id, count))
}

impl Spec {
    /// Whether a villager of `kind` (`minecraft:plains`, ...) offers this trade.
    fn offered_by(&self, kind: &str) -> bool {
        match self.kind {
            Kind::Explorer(kinds) => {
                kinds.is_empty() || kinds.contains(&kind.trim_start_matches("minecraft:"))
            }
            _ => true,
        }
    }

    fn offer(&self, rng: &mut Rng) -> Option<Offer> {
        let mut buy = item(self.buy.0, self.buy.1)?;
        let mut buy_b = item(self.buy_b.0, self.buy_b.1)?;
        let mut sell = item(self.sell.0, self.sell.1)?;
        let mut multiplier = 0.05;
        match self.kind {
            Kind::Plain => {}
            Kind::Explorer(_) => multiplier = 0.2,
            Kind::Enchanted(base) => {
                let level = 5 + rng.below(15);
                for (id, l) in enchanting::select(rng, sell.item, level) {
                    sell.enchants.set(id, l);
                }
                buy.count = (base + level as i32).min(64);
                multiplier = 0.2;
            }
            Kind::Book => {
                let options = Value::String("#minecraft:tradeable".to_owned());
                let (id, level) = enchanting::random_for_loot(rng, buy_b.item, &options)?;
                sell.enchants.set(id, level);
                let level = level as i32;
                let mut cost = 2 + rng.below((5 + level * 10) as u32) as i32 + 3 * level;
                let treasure = TagRegistry::get("minecraft:enchantment")
                    .is_some_and(|t| t.members("minecraft:treasure").contains(&i64::from(id)));
                if treasure {
                    cost *= 2;
                }
                buy.count = cost.min(64);
                multiplier = 0.2;
                buy_b = buy_b.with_count(1);
            }
        }
        Some(Offer {
            buy,
            buy_b,
            sell,
            uses: 0,
            max_uses: self.max_uses,
            xp: self.xp,
            price_multiplier: multiplier,
            demand: 0,
        })
    }
}

/// The villager kind of a biome: its climate decides how villagers there dress.
pub fn kind_for_biome(biome: &str) -> &'static str {
    let b = biome.trim_start_matches("minecraft:");
    if b.contains("desert") || b.contains("badlands") {
        "minecraft:desert"
    } else if b.contains("jungle") {
        "minecraft:jungle"
    } else if b.contains("savanna") {
        "minecraft:savanna"
    } else if b.contains("snowy") || b.contains("frozen") || b.contains("ice") {
        "minecraft:snow"
    } else if b.contains("swamp") {
        "minecraft:swamp"
    } else if b.contains("taiga") || b.contains("grove") {
        "minecraft:taiga"
    } else {
        "minecraft:plains"
    }
}

impl World {
    /// Draws the maps of a villager's new explorer map trades: each finds the nearest
    /// of its structure within 100 chunks, and a map (scale 2) is started there, marked
    /// with the structure. A trade whose structure is nowhere near is dropped, as vanilla
    /// does; so are they all outside the Overworld.
    pub(super) fn draw_explorer_maps(&mut self, v: &mut Villager, at: [f64; 3]) {
        let mut i = 0;
        while i < v.offers.len() {
            let sell = v.offers[i].sell;
            if explorer_target(sell.item).is_none() || sell.map_id.is_some() {
                i += 1;
                continue;
            }
            let mut stack = sell;
            if self.draw_explorer_map(&mut stack, at, 2) {
                v.offers[i].sell = stack;
                i += 1;
            } else {
                v.offers.remove(i);
            }
        }
    }

    /// Draws an explorer or treasure map: finds the nearest of its structure within 100
    /// chunks (in the Overworld), starts a map of `scale` there and marks it. Returns
    /// false when there is no such structure about.
    pub(super) fn draw_explorer_map(&mut self, stack: &mut Stack, at: [f64; 3], scale: u8) -> bool {
        let Some((structure, decoration)) = explorer_target(stack.item) else {
            return false;
        };
        if self.dimension != Dimension::Overworld {
            return false;
        }
        let found = self.terrain.structure_near(
            structure,
            at[0].floor() as i32,
            at[2].floor() as i32,
            EXPLORER_SEARCH,
        );
        let Some([x, _, z]) = found else {
            return false;
        };
        stack.map_id = Some(self.create_map(x, z, scale));
        stack.map_target = Some(crate::inventory::MapTarget {
            decoration: decoration as u8,
            x,
            z,
        });
        true
    }

    /// The maps a freshly filled container got from its loot table are drawn now;
    /// those that cannot be are taken out again.
    pub(super) fn draw_loot_maps(&mut self, pos: BlockPos) {
        let Some(entity) = self.block_entities.get(&pos) else {
            return;
        };
        let pending: Vec<(usize, Stack)> = entity
            .stacks()
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.is_empty() && s.map_id.is_none() && is_explorer_map(s.item))
            .map(|(i, s)| (i, *s))
            .collect();
        let at = [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)];
        for (slot, mut stack) in pending {
            let treasure = stack
                .info()
                .is_some_and(|i| i.name == "minecraft:buried_treasure_map");
            let drawn = self.draw_explorer_map(&mut stack, at, if treasure { 1 } else { 2 });
            if let Some(entity) = self.block_entities.get_mut(&pos) {
                entity.stacks_mut()[slot] = if drawn { stack } else { Stack::EMPTY };
            }
        }
    }

    /// Villagers' daily life: finding work, losing it, and restocking.
    pub(super) fn tick_villager(&mut self, id: i32, mob: &mut Mob) {
        let tick = self.tick;
        let time = self.day_time.rem_euclid(24_000);
        let pos = mob.pos;
        let adult = mob.age >= 0;
        let Some(v) = mob.villager.as_mut() else {
            return;
        };
        // Looking for monsters takes a pass over every mob, so each villager does it
        // every tenth tick (spread by ID); its panic lasts far longer than that.
        let looks = (tick + u64::from(id.unsigned_abs())).is_multiple_of(10);
        let monster_near = looks
            .then(|| {
                let distance = |m: &Mob| (m.pos[0] - pos[0]).hypot(m.pos[2] - pos[2]);
                self.mobs
                    .near(pos, 16.0)
                    .map(|(_, m)| m)
                    .filter(|m| m.alive() && m.kind.is_monster() && distance(m) <= 16.0)
                    .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            })
            .flatten()
            .map(|m| m.pos);
        if let Some(monster) = monster_near {
            // It runs away from it (`ai.rs`), dropping its way when the panic starts.
            let fresh = mob.panic_ticks == 0;
            mob.panic_ticks = 100;
            mob.ai
                .scared([pos[0] - monster[0], pos[2] - monster[2]], fresh);
        } else {
            mob.panic_ticks = mob.panic_ticks.saturating_sub(1);
        }
        if RESTOCK_TIMES.contains(&time) && v.job_site.is_some() {
            v.restock();
        }
        if tick < v.next_site_check {
            return;
        }
        v.next_site_check = tick + SITE_CHECK_TICKS;
        // A workstation that is gone takes the job of a villager that never traded.
        if let Some(site) = v.job_site {
            let name = BlockInfo::of(self.block(site)).name;
            if Profession::of_workstation(name) != Some(v.profession) {
                v.job_site = None;
                if v.xp == 0 && v.level == 1 {
                    v.profession = Profession::None;
                    v.offers.clear();
                }
            }
        }
        if !adult || v.job_site.is_some() || v.profession == Profession::Nitwit {
            return;
        }
        let wanted = v.profession;
        let claimed: HashSet<BlockPos> = self
            .mobs
            .of([
                MobKind::Villager,
                MobKind::ZombieVillager,
                MobKind::WanderingTrader,
            ])
            .map(|(_, m)| m)
            .filter_map(|m| m.villager.as_ref()?.job_site)
            .collect();
        let feet = BlockPos::new(
            pos[0].floor() as i32,
            pos[1].floor() as i32,
            pos[2].floor() as i32,
        );
        let mut best: Option<(i32, BlockPos, Profession)> = None;
        for dy in -SITE_REACH_UP..=SITE_REACH_UP {
            for dx in -SITE_REACH..=SITE_REACH {
                for dz in -SITE_REACH..=SITE_REACH {
                    let q = BlockPos::new(feet.x + dx, feet.y + dy, feet.z + dz);
                    let Some(state) = self.loaded_state(q) else {
                        continue;
                    };
                    let Some(job) = Profession::of_workstation(BlockInfo::of(state).name) else {
                        continue;
                    };
                    // One already working sticks to its trade.
                    if (wanted != Profession::None && job != wanted) || claimed.contains(&q) {
                        continue;
                    }
                    let d = dx * dx + dy * dy + dz * dz;
                    if best.is_none_or(|(b, _, _)| d < b) {
                        best = Some((d, q, job));
                    }
                }
            }
        }
        let Some((_, site, job)) = best else {
            return;
        };
        let v = mob.villager.as_mut().expect("checked above");
        v.job_site = Some(site);
        if v.profession == Profession::None {
            v.profession = job;
            v.add_trades(&mut self.rng);
            self.draw_explorer_maps(v, pos);
            let sound = format!(
                "minecraft:entity.villager.work_{}",
                job.name().trim_start_matches("minecraft:")
            );
            self.play_sound_at(&sound, pos, 1.0, 1.0, None);
        }
        if let Some(v) = mob.villager.as_ref() {
            let packet = v.data_packet(id);
            self.send_to_viewers(mob, packet);
        }
    }

    /// A player right-clicks a villager or wandering trader: the trading screen opens if it has trades.
    pub(super) fn open_trading(&mut self, id: i32, target: i32) -> bool {
        let Some(mob) = self.mobs.get_mut(&target) else {
            return false;
        };
        let is_trader = mob.kind == MobKind::WanderingTrader;
        let (adult, pos) = (mob.age >= 0, mob.pos);
        let Some(v) = mob.villager.as_mut() else {
            return false;
        };
        let busy = v.customer.is_some_and(|c| c != id);
        let can_trade = if is_trader {
            !v.offers.is_empty()
        } else {
            v.profession.trades() && !v.offers.is_empty()
        };
        if !adult || !can_trade || busy {
            let sound = if is_trader {
                "minecraft:entity.wandering_trader.no"
            } else {
                "minecraft:entity.villager.no"
            };
            self.play_sound_at(sound, pos, 1.0, 1.0, None);
            return true;
        }
        v.customer = Some(id);
        let title = if is_trader {
            "Wandering Trader"
        } else {
            v.profession.title()
        };
        self.close_container(id);
        let p = self.players.get_mut(&id).expect("player exists");
        p.stats
            .custom(levitas_registry::custom_stat::TALKED_TO_VILLAGER, 1);
        p.next_window = p.next_window % MAX_WINDOW_ID + 1;
        let window = p.next_window;
        p.open = Some(Open {
            window,
            view: View::Merchant(target),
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
                .varint(menu::MERCHANT)
                .component(&crate::text::phrase(title)),
        );
        self.send_offers(id, target);
        self.resync_window(id, window, View::Merchant(target));
        true
    }

    /// The villager's trades, its level and experience, for the trading screen.
    pub(super) fn send_offers(&mut self, id: i32, target: i32) {
        let Some(window) = self
            .players
            .get(&id)
            .and_then(|p| p.open.as_ref())
            .map(|o| o.window)
        else {
            return;
        };
        let Some(mob) = self.mobs.get(&target) else {
            return;
        };
        let Some(v) = mob.villager.as_ref() else {
            return;
        };
        let is_regular = mob.kind != MobKind::WanderingTrader;
        let cost = |packet: Writer, s: Stack| {
            // An item cost: the item, how many, and no required components.
            packet.varint(s.item).varint(s.count).varint(0)
        };
        let hero_amp = self
            .players
            .get(&id)
            .and_then(|p| p.effect(levitas_registry::mob_effect::HERO_OF_THE_VILLAGE))
            .map(|e| e.amplifier);
        let reputation = self
            .players
            .get(&id)
            .map_or(0, |p| v.reputation(p.profile.uuid));
        let mut packet = Writer::packet(clientbound::MERCHANT_OFFERS)
            .varint(window)
            .varint(v.offers.len() as i32);
        for o in &v.offers {
            let special_price = -discount(o, hero_amp, reputation, !is_regular);
            packet = cost(packet, o.buy);
            packet = crate::inventory::write_stack(packet, o.sell);
            packet = if o.buy_b.is_empty() {
                packet.bool(false)
            } else {
                cost(packet.bool(true), o.buy_b)
            };
            packet = packet
                .bool(o.sold_out())
                .i32(o.uses)
                .i32(o.max_uses)
                .i32(o.xp)
                .i32(special_price)
                .f32(o.price_multiplier)
                .i32(o.demand);
        }
        packet = packet
            .varint(if is_regular { v.level } else { 1 })
            .varint(if is_regular { v.xp } else { 0 })
            .bool(is_regular) // a regular villager, with levels
            .bool(is_regular); // which restocks
        self.send(id, packet);
    }

    /// The player picked a trade: what they paid in before goes back, and the payment
    /// for the new one comes out of their inventory.
    pub(super) fn select_trade(&mut self, id: i32, index: i32) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        let Some(open) = p.open.as_mut() else {
            return;
        };
        let View::Merchant(target) = open.view else {
            return;
        };
        let window = open.window;
        let Some(offer) = self
            .mobs
            .get(&target)
            .and_then(|m| m.villager.as_ref())
            .and_then(|v| v.offers.get(usize::try_from(index).ok()?))
            .cloned()
        else {
            return;
        };
        open.choice = usize::try_from(index).ok();
        let returned = [open.grid[0], open.grid[1]];
        open.grid[0] = Stack::EMPTY;
        open.grid[1] = Stack::EMPTY;
        for stack in returned.into_iter().filter(|s| !s.is_empty()) {
            let (_, over) = p.inventory.add(stack);
            if over > 0 {
                let open = p.open.as_mut().expect("checked above");
                open.grid[0] = stack.with_count(over);
            }
        }
        let (reputation, wandering) = self
            .mobs
            .get(&target)
            .and_then(|m| m.villager.as_ref())
            .map_or((0, false), |v| (v.reputation(p.profile.uuid), v.wandering));
        let hero_amp = p
            .effect(levitas_registry::mob_effect::HERO_OF_THE_VILLAGE)
            .map(|e| e.amplifier);
        let off = discount(&offer, hero_amp, reputation, wandering);
        let effective_buy = offer.buy.with_count((offer.buy.count - off).max(1));
        // Pull the payment out of the inventory, up to a full stack of each.
        for (slot, cost) in [(0, effective_buy), (1, offer.buy_b)] {
            if cost.is_empty() {
                continue;
            }
            let open = p.open.as_ref().expect("checked above");
            let mut have = open.grid[slot];
            if !have.is_empty() && !have.same_kind(&cost.with_count(have.count)) {
                continue;
            }
            for held in p.inventory.slots.iter_mut().take(45).skip(9) {
                let stack = *held;
                if stack.item != cost.item || stack.potion != cost.potion {
                    continue;
                }
                let room = stack.max_stack() - have.count;
                let take = room.min(stack.count);
                if take <= 0 {
                    break;
                }
                have = stack.with_count(have.count + take);
                *held = stack.with_count(stack.count - take);
            }
            p.open.as_mut().expect("checked above").grid[slot] = have;
        }
        // The result shows as soon as the payment covers it.
        let open = p.open.as_mut().expect("checked above");
        let trade = Trade {
            buy: effective_buy,
            buy_b: offer.buy_b,
            sell: offer.sell,
            left: offer.max_uses - offer.uses,
        };
        open.grid[2] = if trade.paid_by(open.grid[0], open.grid[1]) {
            offer.sell
        } else {
            Stack::EMPTY
        };
        self.resync_window(id, window, View::Merchant(target));
        let p = self.players.get_mut(&id).expect("player exists");
        let content = p.inventory.content_packet();
        self.send(id, content);
    }

    /// Trades went through: the villager counts the uses and its experience, the player
    /// gets a little experience, and the villager may climb a level.
    pub(super) fn traded(&mut self, id: i32, target: i32, index: usize, times: i32) {
        self.villager_traded(id, target, index);
        self.stat(
            id,
            levitas_registry::stat_type::CUSTOM,
            levitas_registry::custom_stat::TRADED_WITH_VILLAGER,
            times,
        );
        let mut player_xp = 0;
        let mut levelled = false;
        let is_trader = self
            .mobs
            .get(&target)
            .is_some_and(|m| m.kind == MobKind::WanderingTrader);
        let pos = {
            let Some(mob) = self.mobs.get_mut(&target) else {
                return;
            };
            let Some(v) = mob.villager.as_mut() else {
                return;
            };
            let Some(offer) = v.offers.get_mut(index) else {
                return;
            };
            offer.uses += times;
            v.xp += offer.xp * times;
            for _ in 0..times {
                player_xp += 3 + self.rng.below(4) as i32;
            }
            if !is_trader {
                while v.level < 5 && v.xp >= LEVEL_XP[v.level as usize] {
                    v.level += 1;
                    v.add_trades(&mut self.rng);
                    player_xp += 5;
                    levelled = true;
                }
            }
            mob.pos
        };
        if levelled {
            let v = self.mobs.get_mut(&target).and_then(|m| m.villager.take());
            if let Some(mut v) = v {
                self.draw_explorer_maps(&mut v, pos);
                if let Some(m) = self.mobs.get_mut(&target) {
                    m.villager = Some(v);
                }
            }
        }
        let sound = if is_trader {
            "minecraft:entity.wandering_trader.yes"
        } else {
            "minecraft:entity.villager.yes"
        };
        self.play_sound_at(sound, pos, 1.0, 1.0, None);
        if levelled {
            if let Some(mob) = self.mobs.remove(&target) {
                if let Some(v) = mob.villager.as_ref() {
                    let packet = v.data_packet(target);
                    self.send_to_viewers(&mob, packet);
                }
                self.mobs.insert(target, mob);
            }
            self.play_sound_at("minecraft:entity.villager.celebrate", pos, 1.0, 1.0, None);
        }
        let at = self.players.get(&id).map(|p| p.pos);
        if let Some(at) = at {
            self.spawn_xp(at, player_xp);
        }
        self.send_offers(id, target);
    }

    /// The player closed the trading screen.
    pub(super) fn stop_trading(&mut self, id: i32, target: i32) {
        if let Some(v) = self.mobs.get_mut(&target).and_then(|m| m.villager.as_mut()) {
            if v.customer == Some(id) {
                v.customer = None;
            }
        }
    }

    /// Spawns the villagers, and any other mobs Levitas knows, a structure placed.
    pub(super) fn spawn_structure_mobs(&mut self, entities: &[Compound]) {
        for nbt in entities {
            // Mineshafts' chest minecarts, with their loot table still to roll.
            if let Some(cart) = super::minecarts::Cart::from_nbt(nbt, &mut self.rng) {
                self.mob_chunks.insert(cart.chunk());
                let id = next_entity_id();
                for packet in super::minecarts::spawn_packets(id, &cart) {
                    self.broadcast(packet, None);
                }
                self.carts.insert(id, cart);
                continue;
            }
            // The elytra of End ships.
            if let Some(hung) = super::hanging::Hanging::from_nbt(nbt, &mut self.rng) {
                self.mob_chunks.insert(hung.block.chunk());
                let id = next_entity_id();
                for packet in super::hanging::spawn_packets(id, &hung) {
                    self.broadcast(packet, None);
                }
                self.hanging.insert(id, hung);
                continue;
            }
            if let Some(mob) = Mob::read(nbt, &mut self.rng) {
                self.mobs.insert(next_entity_id(), mob);
            }
        }
    }

    /// Periodic spawn check for wandering traders in the overworld.
    pub(super) fn tick_wandering_trader_spawning(&mut self) {
        if !self.tick.is_multiple_of(24000) || !self.dimension.has_sky() {
            return;
        }
        let exists = self
            .mobs
            .of([MobKind::WanderingTrader])
            .map(|(_, m)| m)
            .any(|m| m.alive() && m.kind == MobKind::WanderingTrader);
        if exists {
            return;
        }
        let Some(player_pos) = self
            .players
            .values()
            .find(|p| p.alive && p.survival())
            .map(|p| p.pos)
        else {
            return;
        };
        let angle = self.rng.f64() * std::f64::consts::TAU;
        let dist = 24.0 + self.rng.f64() * 24.0;
        let x = (player_pos[0] + angle.cos() * dist).floor() as i32;
        let z = (player_pos[2] + angle.sin() * dist).floor() as i32;
        let Some(top_y) = self.top_block(x, z) else {
            return;
        };
        let spawn_pos = [f64::from(x) + 0.5, f64::from(top_y + 1), f64::from(z) + 0.5];
        self.spawn_wandering_trader(spawn_pos);
    }

    /// Spawns a wandering trader and 1-2 trader llamas at the given position.
    pub(super) fn spawn_wandering_trader(&mut self, pos: [f64; 3]) -> (i32, Vec<i32>) {
        let tid = next_entity_id();
        let mut trader = Mob::new(MobKind::WanderingTrader, pos, &mut self.rng);
        trader.despawn_timer = Some(48000);
        trader.villager = Some(Box::new(Villager::new_wandering_trader(&mut self.rng)));
        self.mobs.insert(tid, trader);
        let mut llamas = Vec::new();
        let llama_count = 1 + self.rng.below(2);
        for i in 0..llama_count {
            let lid = next_entity_id();
            let lx = pos[0] + (i as f64 + 1.0) * 1.5;
            let lz = pos[2] + (i as f64 + 1.0) * 1.5;
            let mut llama = Mob::new(MobKind::TraderLlama, [lx, pos[1], lz], &mut self.rng);
            llama.leader = Some(tid);
            llama.despawn_timer = Some(super::mobs::TRADER_LLAMA_STAYS);
            self.mobs.insert(lid, llama);
            self.leash_to_trader(lid, tid);
            llamas.push(lid);
        }
        self.play_sound_at(
            "minecraft:entity.wandering_trader.reappeared",
            pos,
            1.0,
            1.0,
            None,
        );
        (tid, llamas)
    }
}

/// A new villager for `/summon` and spawn eggs: a novice of no profession, dressed for
/// `biome`.
pub fn summoned(pos: [f64; 3], biome: &str, rng: &mut Rng) -> Mob {
    let mut mob = Mob::new(MobKind::Villager, pos, rng);
    if let Some(v) = mob.villager.as_mut() {
        v.kind = kind_for_biome(biome);
    }
    mob
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    fn stack(name: &str, count: i32) -> Stack {
        item(name, count).unwrap()
    }

    #[test]
    fn a_villager_takes_a_job_and_trades() {
        let dir = std::env::temp_dir().join(format!("levitas-villager-{}", std::process::id()));
        let (mut w, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        w.chunk(0, 0);
        let lectern = BlockPos::new(4, -60, 4);
        w.set_block(
            lectern,
            BlockInfo::by_name("minecraft:lectern")
                .unwrap()
                .default_state,
        );
        let vid = next_entity_id();
        let villager = Mob::new(MobKind::Villager, [1.5, -60.0, 1.5], &mut w.rng);
        w.mobs.insert(vid, villager);
        let mut m = w.mobs.remove(&vid).unwrap();
        w.tick_villager(vid, &mut m);
        w.mobs.insert(vid, m);
        let v = w.mobs[&vid].villager.as_ref().unwrap();
        assert_eq!(v.profession, Profession::Librarian);
        assert_eq!(v.job_site, Some(lectern));
        assert_eq!(v.offers.len(), 2);

        // A plain trade to pay for: 24 paper for an emerald.
        let paper_trade = Offer {
            buy: stack("paper", 24),
            buy_b: Stack::EMPTY,
            sell: stack("emerald", 1),
            uses: 0,
            max_uses: 16,
            xp: 2,
            price_multiplier: 0.05,
            demand: 0,
        };
        w.mobs
            .get_mut(&vid)
            .unwrap()
            .villager
            .as_mut()
            .unwrap()
            .offers = vec![paper_trade];

        let (out, frames) = mpsc::channel(100_000);
        std::mem::forget(frames);
        let alice = next_entity_id();
        let profile = Profile {
            name: "Alice".to_owned(),
            uuid: 1,
            properties: Vec::new(),
        };
        w.players
            .insert(alice, Player::new(profile, out, [2.5, -60.0, 1.5]));
        w.players.get_mut(&alice).unwrap().inventory.slots[9] = stack("paper", 30);

        assert!(w.open_trading(alice, vid));
        w.select_trade(alice, 0);
        let open = w.players[&alice].open.as_ref().unwrap();
        assert_eq!(open.grid[0], stack("paper", 30), "payment pulled in");
        let window = open.window;
        w.container_click(alice, window, 2, 0, 0, Vec::new(), Stack::EMPTY);
        assert_eq!(w.players[&alice].inventory.carried, stack("emerald", 1));
        assert_eq!(
            w.players[&alice].open.as_ref().unwrap().grid[0],
            stack("paper", 6)
        );
        let v = w.mobs[&vid].villager.as_ref().unwrap();
        assert_eq!((v.offers[0].uses, v.xp), (1, 2));
        assert_eq!(v.customer, Some(alice));
        w.close_container(alice);
        assert_eq!(w.mobs[&vid].villager.as_ref().unwrap().customer, None);

        // Its lectern gone, a villager that traded keeps its profession.
        w.set_block(lectern, levitas_registry::block::AIR);
        let mut m = w.mobs.remove(&vid).unwrap();
        m.villager.as_mut().unwrap().next_site_check = 0;
        w.tick_villager(vid, &mut m);
        let v = m.villager.as_ref().unwrap();
        assert_eq!((v.profession, v.job_site), (Profession::Librarian, None));
    }

    #[test]
    fn every_trade_names_real_items() {
        let mut rng = Rng::new(3);
        for p in Profession::WORKERS {
            assert!(!table(p).is_empty(), "{p:?}");
            for level in 1..=5 {
                assert!(
                    table(p).iter().any(|s| s.level == level),
                    "{p:?} has no level {level} trades"
                );
            }
            for spec in table(p) {
                assert!(spec.offer(&mut rng).is_some(), "{p:?}: {:?}", spec.sell);
            }
            assert!(Profession::of_workstation(p.workstation()) == Some(p));
        }
        assert_eq!(
            Profession::of_workstation("minecraft:water_cauldron"),
            Some(Profession::Leatherworker)
        );
    }

    /// The entity data entry: index 19, serializer 18, then type, profession and level
    /// as registry IDs (a taiga librarian of level 3 here).
    #[test]
    fn villager_data_is_written_as_26_3_reads_it() {
        let mut v = Villager::new("minecraft:taiga");
        v.profession = Profession::Librarian;
        v.level = 3;
        let frame = v.data_packet(5).into_frame();
        let taiga = villager_type::NAMES
            .iter()
            .position(|&n| n == "minecraft:taiga");
        let librarian = villager_profession::NAMES
            .iter()
            .position(|&n| n == "minecraft:librarian");
        let tail = [
            19,
            18,
            taiga.unwrap() as u8,
            librarian.unwrap() as u8,
            3,
            0xFF,
        ];
        assert!(frame.ends_with(&tail), "{frame:?}");
    }

    #[test]
    fn villagers_keep_their_trades_through_saving() {
        let mut rng = Rng::new(9);
        let mut v = Villager::new("minecraft:taiga");
        v.profession = Profession::Librarian;
        v.add_trades(&mut rng);
        v.offers[0].uses = 3;
        v.job_site = Some(BlockPos::new(1, 64, -2));
        v.xp = 12;
        let mut nbt = Compound::new();
        v.write_nbt(&mut nbt);
        let back = Villager::read_nbt(&nbt);
        assert_eq!(back.kind, "minecraft:taiga");
        assert_eq!(back.profession, Profession::Librarian);
        assert_eq!(back.offers, v.offers);
        assert_eq!(back.job_site, v.job_site);
        assert_eq!(back.xp, 12);
    }

    #[test]
    fn hero_of_the_village_discounts_trades() {
        let mut v = Villager::new("minecraft:plains");
        let paper = ItemInfo::id_of("minecraft:paper").unwrap();
        let emerald = ItemInfo::id_of("minecraft:emerald").unwrap();
        v.offers = vec![Offer {
            buy: Stack::new(paper, 24),
            buy_b: Stack::EMPTY,
            sell: Stack::new(emerald, 1),
            uses: 0,
            max_uses: 16,
            xp: 2,
            price_multiplier: 0.05,
            demand: 0,
        }];

        let base_trades = v.trades();
        assert_eq!(base_trades[0].buy.count, 24);

        let discounted_trades = v.trades_for_player(Some(0), 0);
        assert!(discounted_trades[0].buy.count < 24);
    }

    #[test]
    fn cured_villager_has_discounted_trades() {
        let mut v = Villager::new("minecraft:plains");
        let emerald = ItemInfo::id_of("minecraft:emerald").unwrap();
        let diamond = ItemInfo::id_of("minecraft:diamond").unwrap();
        v.offers = vec![Offer {
            buy: Stack::new(emerald, 24),
            buy_b: Stack::EMPTY,
            sell: Stack::new(diamond, 1),
            uses: 0,
            max_uses: 16,
            xp: 2,
            price_multiplier: 0.05,
            demand: 0,
        }];
        v.cured_by(7);
        v.cured_by(7); // a second cure by the same player adds nothing
                       // Reputation 20 * 5 + 25 = 125, times the 0.05 multiplier: 6 off, for the curer only.
        assert_eq!(v.trades_for_player(None, 7)[0].buy.count, 18);
        assert_eq!(v.trades_for_player(None, 8)[0].buy.count, 24);
        // Hero of the Village I takes off 30% (7 of 24), but not at wandering traders.
        assert_eq!(v.trades_for_player(Some(0), 8)[0].buy.count, 17);
        v.wandering = true;
        assert_eq!(v.trades_for_player(Some(0), 8)[0].buy.count, 24);
    }

    #[test]
    fn wandering_trader_trades_and_offers() {
        let mut rng = Rng::new(12345);
        let wt = Villager::new_wandering_trader(&mut rng);
        assert_eq!(wt.offers.len(), 6);
        for offer in &wt.offers {
            assert!(offer.buy.item != 0);
            assert!(offer.sell.item != 0);
            assert!(offer.max_uses > 0);
        }
    }

    #[test]
    fn explorer_maps_go_by_villager_kind_and_need_their_structure() {
        let plains_map = ItemInfo::id_of("minecraft:plains_village_map").unwrap();
        let level2: Vec<&Spec> = CARTOGRAPHER.iter().filter(|s| s.level == 2).collect();
        let offered = |kind: &str| {
            level2
                .iter()
                .filter(|s| s.offered_by(kind))
                .filter_map(|s| item(s.sell.0, 1))
                .any(|i| i.item == plains_map)
        };
        // A plains cartographer never sells a map to a plains village.
        assert!(!offered("minecraft:plains"));
        assert!(offered("minecraft:taiga"));
        assert_eq!(
            explorer_target(ItemInfo::id_of("minecraft:woodland_mansion_map").unwrap()),
            Some(("mansion", map_decoration::MANSION))
        );

        // A flat world has no structures: the trade is dropped.
        let dir = std::env::temp_dir().join(format!("levitas-explorer-{}", std::process::id()));
        let (mut w, _) = World::new(
            dir.clone(),
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        let mut rng = Rng::new(1);
        let mut v = Villager::new("minecraft:plains");
        v.profession = Profession::Cartographer;
        v.offers.push(CARTOGRAPHER[1].offer(&mut rng).unwrap());
        let monument = CARTOGRAPHER
            .iter()
            .find(|s| s.sell.0 == "ocean_monument_map")
            .unwrap();
        v.offers.push(monument.offer(&mut rng).unwrap());
        w.draw_explorer_maps(&mut v, [0.0, 0.0, 0.0]);
        assert_eq!(v.offers.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn demand_raises_prices_after_selling_out_and_eases_after() {
        let mut v = Villager::new("minecraft:plains");
        v.profession = Profession::Farmer;
        let mut rng = Rng::new(3);
        v.offers.push(FARMER[0].offer(&mut rng).unwrap());
        let base = v.offers[0].buy.count;
        v.offers[0].uses = v.offers[0].max_uses;
        v.restock();
        // Sold out: demand rises by max uses, and so does the price.
        assert_eq!(v.offers[0].demand, v.offers[0].max_uses);
        assert!(v.trades()[0].buy.count > base);
        // Untouched for a few restocks, it comes back down to the base price.
        for _ in 0..3 {
            v.restock();
        }
        assert!(v.offers[0].demand <= 0);
        assert_eq!(v.trades()[0].buy.count, base);
        let saved = v.offers[0].to_nbt();
        assert_eq!(Offer::from_nbt(&saved).unwrap().demand, v.offers[0].demand);
    }

    #[test]
    fn treasure_maps_in_chests_need_their_structure() {
        let dir = std::env::temp_dir().join(format!("levitas-treasure-{}", std::process::id()));
        let (mut w, _) = World::new(
            dir.clone(),
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        w.chunk(0, 0);
        let pos = BlockPos::new(2, -60, 2);
        let nbt = Compound::new()
            .with("id", "minecraft:chest")
            .with("x", 2)
            .with("y", -60)
            .with("z", 2)
            .with("LootTable", "minecraft:chests/shipwreck_map")
            .with("LootTableSeed", 5i64);
        assert!(w.add_block_entity(&nbt, 0, 0));
        // A flat world has no buried treasure: the map is not left in the chest.
        let maps = w.block_entities[&pos]
            .stacks()
            .iter()
            .filter(|s| is_explorer_map(s.item))
            .count();
        assert_eq!(maps, 0);
        assert!(is_explorer_map(
            ItemInfo::id_of("minecraft:buried_treasure_map").unwrap()
        ));
        assert!(!is_explorer_map(
            ItemInfo::id_of("minecraft:filled_map").unwrap()
        ));
        let _ = std::fs::remove_dir_all(dir);
    }
}
