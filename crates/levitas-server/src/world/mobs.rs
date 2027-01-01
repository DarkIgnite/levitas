//! Mobs: the farm animals (cows, pigs, sheep, chickens) and the first monsters
//! (zombies, spiders, creepers; their hunting lives in [`super::monsters`]).
//!
//! Behaviour follows the Minecraft Wiki: animals wander about, panic and run for a few
//! seconds when hurt, chickens flutter down slowly and lay eggs, sheep can be sheared and
//! regrow their wool by eating grass, cows can be milked. Animals appear when a chunk is
//! first generated, in groups chosen from the biome's spawn list, and are saved in the
//! vanilla `entities/` region files.

use levitas_world::hash::{HashMap, HashSet};
use std::sync::OnceLock;

use levitas_nbt::{Compound, Tag};
use levitas_registry::{collision_boxes, entity_type, SyncedRegistry, BIOMES_JSON, DATA_VERSION};
use serde_json::Value;
use tracing::error;

use super::conditions::Subject;
use super::natural_spawning::Category;
use super::*;
use crate::blocks::fluid::{fluid_at, Fluid};
use crate::enchanting::Enchantments;
use crate::loot::EntityProps;

const GRAVITY: f64 = 0.08;
const AIR_DRAG: f64 = 0.98;
const JUMP: f64 = 0.42;
/// Ticks a mob cannot be hurt again (unless by a stronger hit) after being hurt.
const HURT_TICKS: u32 = 10;
/// Ticks a dead mob lies on its side before it disappears.
const DEATH_TICKS: u32 = 20;
/// Ticks an animal runs about after being hurt.
const PANIC_TICKS: u32 = 100;
const KNOCKBACK: f64 = 0.4;
/// How far players can hit or use a mob from (eyes to the mob's centre).
const REACH: f64 = 6.0;
/// Chance per chunk generation attempt of an animal group, unless the biome says.
const DEFAULT_CREATURE_PROBABILITY: f64 = 0.1;

const DATA_SHEEP_WOOL: u8 = 18;
const DATA_SLIME_SIZE: u8 = 18;
/// A mooshroom's colour: 0 red, 1 brown.
const DATA_MOOSHROOM_VARIANT: u8 = 18;
const SERIALIZER_INT: i32 = 1;
/// How long an enderman stays angry after being looked at or hit.
pub const ENDERMAN_ANGER: u32 = 600;
/// How far a hit zombified piglin's anger spreads to others.
const PIGLIN_ALERT_RANGE: f64 = 20.0;
const SERIALIZER_BYTE: i32 = 0;
const SHEARED: u8 = 0x10;
const ENTITY_EVENT_MOB_DEATH: i8 = 3;
const ENTITY_EVENT_EAT_GRASS: i8 = 10;
/// How close a player gets before a rabbit runs, and a wild cat or fox.
const RABBIT_SHY: f64 = 10.0;
const SHY: f64 = 5.0;
/// How long a trader llama stays without its trader, in ticks.
pub(super) const TRADER_LLAMA_STAYS: u32 = 47_999;
/// How often a mob's position and viewers are sent, in ticks.
const MOB_UPDATE_TICKS: u64 = 3;

/// Wool colours by their dye number, as sheep store them.
pub(super) const COLORS: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MobKind {
    Cow,
    Pig,
    Sheep,
    Chicken,
    Zombie,
    Spider,
    Creeper,
    Skeleton,
    ZombifiedPiglin,
    MagmaCube,
    Ghast,
    Blaze,
    Enderman,
    Villager,
    IronGolem,
    Pillager,
    Vindicator,
    Ravager,
    Witch,
    Evoker,
    WanderingTrader,
    TraderLlama,
    ZombieVillager,
    Husk,
    Stray,
    CaveSpider,
    Slime,
    Wolf,
    Rabbit,
    Squid,
    Cod,
    Salmon,
    Cat,
    Allay,
    Armadillo,
    Axolotl,
    Bat,
    Bee,
    Bogged,
    Breeze,
    Camel,
    CamelHusk,
    CopperGolem,
    Creaking,
    Dolphin,
    Donkey,
    Drowned,
    ElderGuardian,
    Endermite,
    Fox,
    Frog,
    Giant,
    GlowSquid,
    Goat,
    Guardian,
    HappyGhast,
    Hoglin,
    Horse,
    Illusioner,
    Llama,
    Mooshroom,
    Mule,
    Nautilus,
    Ocelot,
    Panda,
    Parched,
    Parrot,
    Phantom,
    Piglin,
    PiglinBrute,
    PolarBear,
    Pufferfish,
    Shulker,
    Silverfish,
    SkeletonHorse,
    Sniffer,
    SnowGolem,
    Strider,
    SulfurCube,
    Tadpole,
    TropicalFish,
    Turtle,
    Vex,
    Warden,
    Wither,
    WitherSkeleton,
    Zoglin,
    ZombieHorse,
    ZombieNautilus,
}

const MONSTER: u8 = 1;
const UNDEAD: u8 = 2;
const SWIMS: u8 = 4;
const FLIES: u8 = 8;
const BURNS: u8 = 16;
const RAIDER: u8 = 32;

/// One row of [`KINDS`]: kind, entity name, display name, sound family, flags, type ID.
type KindRow = (MobKind, &'static str, &'static str, &'static str, u8, i32);

/// Every mob: kind, entity name, display name, sound family (as in
/// `minecraft:entity.<family>.hurt`), behaviour flags and entity type ID, in the order
/// of [`MobKind`].
const KINDS: &[KindRow] = &[
    (
        MobKind::Cow,
        "minecraft:cow",
        "Cow",
        "cow",
        0,
        entity_type::COW,
    ),
    (
        MobKind::Pig,
        "minecraft:pig",
        "Pig",
        "pig",
        0,
        entity_type::PIG,
    ),
    (
        MobKind::Sheep,
        "minecraft:sheep",
        "Sheep",
        "sheep",
        0,
        entity_type::SHEEP,
    ),
    (
        MobKind::Chicken,
        "minecraft:chicken",
        "Chicken",
        "chicken",
        0,
        entity_type::CHICKEN,
    ),
    (
        MobKind::Zombie,
        "minecraft:zombie",
        "Zombie",
        "zombie",
        MONSTER | UNDEAD | BURNS,
        entity_type::ZOMBIE,
    ),
    (
        MobKind::Spider,
        "minecraft:spider",
        "Spider",
        "spider",
        MONSTER,
        entity_type::SPIDER,
    ),
    (
        MobKind::Creeper,
        "minecraft:creeper",
        "Creeper",
        "creeper",
        MONSTER,
        entity_type::CREEPER,
    ),
    (
        MobKind::Skeleton,
        "minecraft:skeleton",
        "Skeleton",
        "skeleton",
        MONSTER | UNDEAD | BURNS,
        entity_type::SKELETON,
    ),
    (
        MobKind::ZombifiedPiglin,
        "minecraft:zombified_piglin",
        "Zombified Piglin",
        "zombified_piglin",
        MONSTER | UNDEAD,
        entity_type::ZOMBIFIED_PIGLIN,
    ),
    (
        MobKind::MagmaCube,
        "minecraft:magma_cube",
        "Magma Cube",
        "magma_cube",
        MONSTER,
        entity_type::MAGMA_CUBE,
    ),
    (
        MobKind::Ghast,
        "minecraft:ghast",
        "Ghast",
        "ghast",
        MONSTER | FLIES,
        entity_type::GHAST,
    ),
    (
        MobKind::Blaze,
        "minecraft:blaze",
        "Blaze",
        "blaze",
        MONSTER | FLIES,
        entity_type::BLAZE,
    ),
    (
        MobKind::Enderman,
        "minecraft:enderman",
        "Enderman",
        "enderman",
        MONSTER,
        entity_type::ENDERMAN,
    ),
    (
        MobKind::Villager,
        "minecraft:villager",
        "Villager",
        "villager",
        0,
        entity_type::VILLAGER,
    ),
    (
        MobKind::IronGolem,
        "minecraft:iron_golem",
        "Iron Golem",
        "iron_golem",
        0,
        entity_type::IRON_GOLEM,
    ),
    (
        MobKind::Pillager,
        "minecraft:pillager",
        "Pillager",
        "pillager",
        MONSTER | RAIDER,
        entity_type::PILLAGER,
    ),
    (
        MobKind::Vindicator,
        "minecraft:vindicator",
        "Vindicator",
        "vindicator",
        MONSTER | RAIDER,
        entity_type::VINDICATOR,
    ),
    (
        MobKind::Ravager,
        "minecraft:ravager",
        "Ravager",
        "ravager",
        MONSTER | RAIDER,
        entity_type::RAVAGER,
    ),
    (
        MobKind::Witch,
        "minecraft:witch",
        "Witch",
        "witch",
        MONSTER | RAIDER,
        entity_type::WITCH,
    ),
    (
        MobKind::Evoker,
        "minecraft:evoker",
        "Evoker",
        "evoker",
        MONSTER | RAIDER,
        entity_type::EVOKER,
    ),
    (
        MobKind::WanderingTrader,
        "minecraft:wandering_trader",
        "Wandering Trader",
        "wandering_trader",
        0,
        entity_type::WANDERING_TRADER,
    ),
    (
        MobKind::TraderLlama,
        "minecraft:trader_llama",
        "Trader Llama",
        "llama",
        0,
        entity_type::TRADER_LLAMA,
    ),
    (
        MobKind::ZombieVillager,
        "minecraft:zombie_villager",
        "Zombie Villager",
        "zombie_villager",
        MONSTER | UNDEAD | BURNS,
        entity_type::ZOMBIE_VILLAGER,
    ),
    (
        MobKind::Husk,
        "minecraft:husk",
        "Husk",
        "husk",
        MONSTER | UNDEAD,
        entity_type::HUSK,
    ),
    (
        MobKind::Stray,
        "minecraft:stray",
        "Stray",
        "stray",
        MONSTER | UNDEAD | BURNS,
        entity_type::STRAY,
    ),
    (
        MobKind::CaveSpider,
        "minecraft:cave_spider",
        "Cave Spider",
        "spider",
        MONSTER,
        entity_type::CAVE_SPIDER,
    ),
    (
        MobKind::Slime,
        "minecraft:slime",
        "Slime",
        "slime",
        MONSTER,
        entity_type::SLIME,
    ),
    (
        MobKind::Wolf,
        "minecraft:wolf",
        "Wolf",
        "wolf",
        0,
        entity_type::WOLF,
    ),
    (
        MobKind::Rabbit,
        "minecraft:rabbit",
        "Rabbit",
        "rabbit",
        0,
        entity_type::RABBIT,
    ),
    (
        MobKind::Squid,
        "minecraft:squid",
        "Squid",
        "squid",
        SWIMS,
        entity_type::SQUID,
    ),
    (
        MobKind::Cod,
        "minecraft:cod",
        "Cod",
        "cod",
        SWIMS,
        entity_type::COD,
    ),
    (
        MobKind::Salmon,
        "minecraft:salmon",
        "Salmon",
        "salmon",
        SWIMS,
        entity_type::SALMON,
    ),
    (
        MobKind::Cat,
        "minecraft:cat",
        "Cat",
        "cat",
        0,
        entity_type::CAT,
    ),
    (
        MobKind::Allay,
        "minecraft:allay",
        "Allay",
        "allay",
        FLIES,
        entity_type::ALLAY,
    ),
    (
        MobKind::Armadillo,
        "minecraft:armadillo",
        "Armadillo",
        "armadillo",
        0,
        entity_type::ARMADILLO,
    ),
    (
        MobKind::Axolotl,
        "minecraft:axolotl",
        "Axolotl",
        "axolotl",
        0,
        entity_type::AXOLOTL,
    ),
    (
        MobKind::Bat,
        "minecraft:bat",
        "Bat",
        "bat",
        FLIES,
        entity_type::BAT,
    ),
    (
        MobKind::Bee,
        "minecraft:bee",
        "Bee",
        "bee",
        FLIES,
        entity_type::BEE,
    ),
    (
        MobKind::Bogged,
        "minecraft:bogged",
        "Bogged",
        "bogged",
        MONSTER | UNDEAD | BURNS,
        entity_type::BOGGED,
    ),
    (
        MobKind::Breeze,
        "minecraft:breeze",
        "Breeze",
        "breeze",
        MONSTER,
        entity_type::BREEZE,
    ),
    (
        MobKind::Camel,
        "minecraft:camel",
        "Camel",
        "camel",
        0,
        entity_type::CAMEL,
    ),
    (
        MobKind::CamelHusk,
        "minecraft:camel_husk",
        "Camel Husk",
        "camel_husk",
        UNDEAD,
        entity_type::CAMEL_HUSK,
    ),
    (
        MobKind::CopperGolem,
        "minecraft:copper_golem",
        "Copper Golem",
        "copper_golem",
        0,
        entity_type::COPPER_GOLEM,
    ),
    (
        MobKind::Creaking,
        "minecraft:creaking",
        "Creaking",
        "creaking",
        MONSTER,
        entity_type::CREAKING,
    ),
    (
        MobKind::Dolphin,
        "minecraft:dolphin",
        "Dolphin",
        "dolphin",
        SWIMS,
        entity_type::DOLPHIN,
    ),
    (
        MobKind::Donkey,
        "minecraft:donkey",
        "Donkey",
        "donkey",
        0,
        entity_type::DONKEY,
    ),
    (
        MobKind::Drowned,
        "minecraft:drowned",
        "Drowned",
        "drowned",
        MONSTER | UNDEAD | BURNS,
        entity_type::DROWNED,
    ),
    (
        MobKind::ElderGuardian,
        "minecraft:elder_guardian",
        "Elder Guardian",
        "elder_guardian",
        MONSTER | SWIMS,
        entity_type::ELDER_GUARDIAN,
    ),
    (
        MobKind::Endermite,
        "minecraft:endermite",
        "Endermite",
        "endermite",
        MONSTER,
        entity_type::ENDERMITE,
    ),
    (
        MobKind::Fox,
        "minecraft:fox",
        "Fox",
        "fox",
        0,
        entity_type::FOX,
    ),
    (
        MobKind::Frog,
        "minecraft:frog",
        "Frog",
        "frog",
        0,
        entity_type::FROG,
    ),
    (
        MobKind::Giant,
        "minecraft:giant",
        "Giant",
        "zombie",
        UNDEAD,
        entity_type::GIANT,
    ),
    (
        MobKind::GlowSquid,
        "minecraft:glow_squid",
        "Glow Squid",
        "glow_squid",
        SWIMS,
        entity_type::GLOW_SQUID,
    ),
    (
        MobKind::Goat,
        "minecraft:goat",
        "Goat",
        "goat",
        0,
        entity_type::GOAT,
    ),
    (
        MobKind::Guardian,
        "minecraft:guardian",
        "Guardian",
        "guardian",
        MONSTER | SWIMS,
        entity_type::GUARDIAN,
    ),
    (
        MobKind::HappyGhast,
        "minecraft:happy_ghast",
        "Happy Ghast",
        "happy_ghast",
        FLIES,
        entity_type::HAPPY_GHAST,
    ),
    (
        MobKind::Hoglin,
        "minecraft:hoglin",
        "Hoglin",
        "hoglin",
        MONSTER,
        entity_type::HOGLIN,
    ),
    (
        MobKind::Horse,
        "minecraft:horse",
        "Horse",
        "horse",
        0,
        entity_type::HORSE,
    ),
    (
        MobKind::Illusioner,
        "minecraft:illusioner",
        "Illusioner",
        "illusioner",
        MONSTER | RAIDER,
        entity_type::ILLUSIONER,
    ),
    (
        MobKind::Llama,
        "minecraft:llama",
        "Llama",
        "llama",
        0,
        entity_type::LLAMA,
    ),
    (
        MobKind::Mooshroom,
        "minecraft:mooshroom",
        "Mooshroom",
        "cow",
        0,
        entity_type::MOOSHROOM,
    ),
    (
        MobKind::Mule,
        "minecraft:mule",
        "Mule",
        "mule",
        0,
        entity_type::MULE,
    ),
    (
        MobKind::Nautilus,
        "minecraft:nautilus",
        "Nautilus",
        "nautilus",
        SWIMS,
        entity_type::NAUTILUS,
    ),
    (
        MobKind::Ocelot,
        "minecraft:ocelot",
        "Ocelot",
        "ocelot",
        0,
        entity_type::OCELOT,
    ),
    (
        MobKind::Panda,
        "minecraft:panda",
        "Panda",
        "panda",
        0,
        entity_type::PANDA,
    ),
    (
        MobKind::Parched,
        "minecraft:parched",
        "Parched",
        "parched",
        MONSTER | UNDEAD,
        entity_type::PARCHED,
    ),
    (
        MobKind::Parrot,
        "minecraft:parrot",
        "Parrot",
        "parrot",
        FLIES,
        entity_type::PARROT,
    ),
    (
        MobKind::Phantom,
        "minecraft:phantom",
        "Phantom",
        "phantom",
        MONSTER | UNDEAD | FLIES | BURNS,
        entity_type::PHANTOM,
    ),
    (
        MobKind::Piglin,
        "minecraft:piglin",
        "Piglin",
        "piglin",
        MONSTER,
        entity_type::PIGLIN,
    ),
    (
        MobKind::PiglinBrute,
        "minecraft:piglin_brute",
        "Piglin Brute",
        "piglin_brute",
        MONSTER,
        entity_type::PIGLIN_BRUTE,
    ),
    (
        MobKind::PolarBear,
        "minecraft:polar_bear",
        "Polar Bear",
        "polar_bear",
        0,
        entity_type::POLAR_BEAR,
    ),
    (
        MobKind::Pufferfish,
        "minecraft:pufferfish",
        "Pufferfish",
        "puffer_fish",
        SWIMS,
        entity_type::PUFFERFISH,
    ),
    (
        MobKind::Shulker,
        "minecraft:shulker",
        "Shulker",
        "shulker",
        MONSTER,
        entity_type::SHULKER,
    ),
    (
        MobKind::Silverfish,
        "minecraft:silverfish",
        "Silverfish",
        "silverfish",
        MONSTER,
        entity_type::SILVERFISH,
    ),
    (
        MobKind::SkeletonHorse,
        "minecraft:skeleton_horse",
        "Skeleton Horse",
        "skeleton_horse",
        UNDEAD,
        entity_type::SKELETON_HORSE,
    ),
    (
        MobKind::Sniffer,
        "minecraft:sniffer",
        "Sniffer",
        "sniffer",
        0,
        entity_type::SNIFFER,
    ),
    (
        MobKind::SnowGolem,
        "minecraft:snow_golem",
        "Snow Golem",
        "snow_golem",
        0,
        entity_type::SNOW_GOLEM,
    ),
    (
        MobKind::Strider,
        "minecraft:strider",
        "Strider",
        "strider",
        0,
        entity_type::STRIDER,
    ),
    (
        MobKind::SulfurCube,
        "minecraft:sulfur_cube",
        "Sulfur Cube",
        "small_sulfur_cube",
        0,
        entity_type::SULFUR_CUBE,
    ),
    (
        MobKind::Tadpole,
        "minecraft:tadpole",
        "Tadpole",
        "tadpole",
        SWIMS,
        entity_type::TADPOLE,
    ),
    (
        MobKind::TropicalFish,
        "minecraft:tropical_fish",
        "Tropical Fish",
        "tropical_fish",
        SWIMS,
        entity_type::TROPICAL_FISH,
    ),
    (
        MobKind::Turtle,
        "minecraft:turtle",
        "Turtle",
        "turtle",
        0,
        entity_type::TURTLE,
    ),
    (
        MobKind::Vex,
        "minecraft:vex",
        "Vex",
        "vex",
        MONSTER | FLIES,
        entity_type::VEX,
    ),
    (
        MobKind::Warden,
        "minecraft:warden",
        "Warden",
        "warden",
        MONSTER,
        entity_type::WARDEN,
    ),
    (
        MobKind::Wither,
        "minecraft:wither",
        "Wither",
        "wither",
        MONSTER | UNDEAD | FLIES,
        entity_type::WITHER,
    ),
    (
        MobKind::WitherSkeleton,
        "minecraft:wither_skeleton",
        "Wither Skeleton",
        "wither_skeleton",
        MONSTER | UNDEAD,
        entity_type::WITHER_SKELETON,
    ),
    (
        MobKind::Zoglin,
        "minecraft:zoglin",
        "Zoglin",
        "zoglin",
        MONSTER | UNDEAD,
        entity_type::ZOGLIN,
    ),
    (
        MobKind::ZombieHorse,
        "minecraft:zombie_horse",
        "Zombie Horse",
        "zombie_horse",
        UNDEAD | BURNS,
        entity_type::ZOMBIE_HORSE,
    ),
    (
        MobKind::ZombieNautilus,
        "minecraft:zombie_nautilus",
        "Zombie Nautilus",
        "zombie_nautilus",
        UNDEAD | SWIMS,
        entity_type::ZOMBIE_NAUTILUS,
    ),
];

impl MobKind {
    fn row(self) -> &'static KindRow {
        &KINDS[self as usize]
    }

    fn flag(self, flag: u8) -> bool {
        self.row().4 & flag != 0
    }

    /// Base stats from the data generator.
    pub fn stats(self) -> Option<&'static levitas_registry::MobStats> {
        static STATS: OnceLock<Vec<Option<&'static levitas_registry::MobStats>>> = OnceLock::new();
        let of = |row: &KindRow| levitas_registry::MobStats::of(row.1);
        STATS.get_or_init(|| KINDS.iter().map(of).collect())[self as usize]
    }

    /// The mob whose behaviour it shares: husks act as zombies, strays as skeletons, cave
    /// spiders as spiders and slimes as magma cubes (with their own differences).
    pub fn family(self) -> MobKind {
        match self {
            MobKind::Husk => MobKind::Zombie,
            MobKind::Stray => MobKind::Skeleton,
            MobKind::CaveSpider => MobKind::Spider,
            MobKind::Slime => MobKind::MagmaCube,
            MobKind::Drowned => MobKind::Zombie,
            MobKind::Bogged | MobKind::Parched => MobKind::Skeleton,
            other => other,
        }
    }

    pub fn from_name(name: &str) -> Option<MobKind> {
        KINDS.iter().find(|r| r.1 == name).map(|r| r.0)
    }

    pub fn name(self) -> &'static str {
        self.row().1
    }

    /// The name in death messages.
    pub fn display(self) -> &'static str {
        self.row().2
    }

    pub fn is_monster(self) -> bool {
        self.flag(MONSTER)
    }

    /// Whether it takes part in raids against villages.
    pub fn is_raider(self) -> bool {
        self.flag(RAIDER) && self != MobKind::Illusioner
    }

    /// Whether it belongs to the undead (hurt by healing, healed by harming, immune to
    /// poison and regeneration).
    pub fn is_undead(self) -> bool {
        self.flag(UNDEAD)
    }

    /// Whether fire and lava leave it unhurt.
    pub fn fire_immune(self) -> bool {
        matches!(
            self,
            MobKind::ZombifiedPiglin | MobKind::MagmaCube | MobKind::Ghast | MobKind::Blaze
        ) || self.stats().is_some_and(|s| s.fire_immune)
    }

    /// Whether it lives in water: it swims about in it and suffocates out of it.
    pub fn swims(self) -> bool {
        self.flag(SWIMS)
    }

    /// Whether it flies instead of walking.
    pub fn flies(self) -> bool {
        self.flag(FLIES)
    }

    /// Melee damage on Normal difficulty.
    pub fn attack_damage(self) -> f32 {
        match self {
            MobKind::Zombie | MobKind::ZombieVillager | MobKind::Husk => 3.0,
            MobKind::Spider | MobKind::CaveSpider => 2.0,
            // With its golden sword.
            MobKind::ZombifiedPiglin => 8.0,
            MobKind::Blaze => 6.0,
            MobKind::Enderman => 7.0,
            MobKind::Vindicator => 9.0,
            MobKind::Ravager => 12.0,
            MobKind::Evoker => 6.0,
            MobKind::Wolf => 4.0,
            MobKind::Fox | MobKind::Axolotl => 2.0,
            MobKind::WitherSkeleton => 8.0,
            MobKind::Phantom => 6.0,
            other if other.is_monster() => other.stats().map_or(0.0, |s| s.attack),
            _ => 0.0,
        }
    }

    /// How far away a monster notices players.
    pub fn follow_range(self) -> f64 {
        match self {
            MobKind::Zombie
            | MobKind::ZombifiedPiglin
            | MobKind::ZombieVillager
            | MobKind::Husk => 35.0,
            MobKind::Ghast | MobKind::Enderman => 64.0,
            MobKind::Blaze => 48.0,
            MobKind::Pillager
            | MobKind::Vindicator
            | MobKind::Ravager
            | MobKind::Witch
            | MobKind::Evoker => 32.0,
            MobKind::Spider
            | MobKind::CaveSpider
            | MobKind::Creeper
            | MobKind::Skeleton
            | MobKind::Stray
            | MobKind::MagmaCube
            | MobKind::Slime
            | MobKind::Wolf
            | MobKind::Cat => 16.0,
            other => other.stats().map_or(16.0, |s| s.follow),
        }
    }

    /// Whether the sun sets it alight (husks are the zombies it leaves alone).
    pub fn burns_in_daylight(self) -> bool {
        self.flag(BURNS)
    }

    pub(super) fn entity_type(self) -> i32 {
        self.row().5
    }

    pub fn max_health(self) -> f32 {
        match self {
            MobKind::Cow | MobKind::Pig => 10.0,
            MobKind::Sheep => 8.0,
            MobKind::Chicken => 4.0,
            MobKind::Wolf => 8.0,
            MobKind::Rabbit => 3.0,
            MobKind::Squid => 10.0,
            MobKind::Cod | MobKind::Salmon => 3.0,
            MobKind::Cat => 10.0,
            MobKind::Zombie | MobKind::Creeper | MobKind::Skeleton => 20.0,
            MobKind::Husk | MobKind::Stray => 20.0,
            MobKind::ZombifiedPiglin => 20.0,
            MobKind::Spider => 16.0,
            MobKind::CaveSpider => 12.0,
            // A slime's health is its size squared; this is the smallest's.
            MobKind::MagmaCube | MobKind::Slime => 1.0,
            MobKind::Ghast => 10.0,
            MobKind::Blaze => 20.0,
            MobKind::Enderman => 40.0,
            MobKind::Villager
            | MobKind::WanderingTrader
            | MobKind::TraderLlama
            | MobKind::ZombieVillager => 20.0,
            MobKind::IronGolem => 100.0,
            MobKind::Pillager | MobKind::Vindicator | MobKind::Evoker => 24.0,
            MobKind::Witch => 26.0,
            MobKind::Ravager => 100.0,
            // Horses and their kin roll their health between 15 and 30.
            MobKind::Horse | MobKind::Donkey | MobKind::Mule | MobKind::Llama => 22.0,
            other => other.stats().map_or(20.0, |s| s.health),
        }
    }

    /// Width and height of the hitbox.
    pub fn size(self) -> (f64, f64) {
        match self {
            MobKind::Cow => (0.9, 1.4),
            MobKind::Pig => (0.9, 0.9),
            MobKind::Sheep => (0.9, 1.3),
            MobKind::Chicken => (0.4, 0.7),
            MobKind::Wolf => (0.6, 0.85),
            MobKind::Rabbit => (0.4, 0.5),
            MobKind::Squid => (0.8, 0.8),
            MobKind::Cod => (0.5, 0.3),
            MobKind::Salmon => (0.7, 0.4),
            MobKind::Cat => (0.6, 0.7),
            MobKind::Zombie | MobKind::Husk => (0.6, 1.95),
            MobKind::Spider => (1.4, 0.9),
            MobKind::CaveSpider => (0.7, 0.5),
            MobKind::Stray => (0.6, 1.99),
            MobKind::Creeper => (0.6, 1.7),
            MobKind::Skeleton => (0.6, 1.99),
            MobKind::ZombifiedPiglin => (0.6, 1.95),
            MobKind::MagmaCube | MobKind::Slime => (0.52, 0.52),
            MobKind::Ghast => (4.0, 4.0),
            MobKind::Blaze => (0.6, 1.8),
            MobKind::Enderman => (0.6, 2.9),
            MobKind::Villager => (0.6, 1.95),
            MobKind::IronGolem => (1.4, 2.7),
            MobKind::Pillager | MobKind::Vindicator | MobKind::Witch | MobKind::Evoker => {
                (0.6, 1.95)
            }
            MobKind::Ravager => (1.95, 2.2),
            MobKind::WanderingTrader | MobKind::ZombieVillager => (0.6, 1.95),
            MobKind::TraderLlama => (0.9, 1.87),
            other => other.stats().map_or((0.6, 1.8), |s| (s.width, s.height)),
        }
    }

    /// Walking speed in blocks per tick.
    fn speed(self) -> f64 {
        match self {
            MobKind::Chicken => 0.08,
            MobKind::Wolf => 0.15,
            MobKind::Rabbit => 0.14,
            MobKind::Squid => 0.04,
            MobKind::Cod | MobKind::Salmon => 0.08,
            MobKind::Cat => 0.15,
            MobKind::Zombie | MobKind::Husk => 0.12,
            MobKind::Spider | MobKind::CaveSpider => 0.15,
            MobKind::Creeper => 0.11,
            MobKind::Skeleton
            | MobKind::Stray
            | MobKind::ZombifiedPiglin
            | MobKind::ZombieVillager => 0.12,
            // Slimes only move by hopping.
            MobKind::MagmaCube | MobKind::Slime => 0.0,
            MobKind::Ghast => 0.08,
            MobKind::Blaze => 0.06,
            MobKind::Enderman => 0.15,
            MobKind::Pillager => 0.14,
            MobKind::Vindicator => 0.17,
            MobKind::Ravager => 0.12,
            MobKind::Witch => 0.11,
            MobKind::Evoker => 0.13,
            MobKind::Cow
            | MobKind::Pig
            | MobKind::Sheep
            | MobKind::Villager
            | MobKind::IronGolem
            | MobKind::WanderingTrader
            | MobKind::TraderLlama => 0.1,
            MobKind::Dolphin => 0.15,
            other if other.swims() => 0.08,
            MobKind::Shulker | MobKind::Giant => 0.0,
            // Walking at about half the speed attribute, as the mobs above do.
            other if !other.flies() && other.stats().is_some_and(|s| s.speed < 0.6) => {
                other.stats().map_or(0.1, |s| s.speed * 0.5)
            }
            _ => 0.1,
        }
    }

    /// The sound family, as in `minecraft:entity.<family>.hurt`.
    pub fn sound(self) -> &'static str {
        self.row().3
    }
}

pub struct Mob {
    pub kind: MobKind,
    /// What `/attribute` changed (`command_attributes.rs`).
    pub(super) attributes: super::command_attributes::Tuned,
    pub(super) uuid: u128,
    pub pos: [f64; 3],
    pub(super) vel: [f64; 3],
    /// Sideways speed from knockback and explosions, fading with friction.
    pub(super) knockback: [f64; 2],
    pub yaw: f32,
    pub head_yaw: f32,
    pub(super) on_ground: bool,
    pub health: f32,
    pub(super) fall_distance: f64,
    pub(super) hurt_ticks: u32,
    pub(super) last_damage: f32,
    pub(super) dying: Option<u32>,
    pub(super) panic: u32,
    /// Where the mob is walking to, and for how many more ticks it tries.
    pub target: Option<([f64; 2], u32)>,
    /// Monsters: the player being hunted, ticks until the next attack, ticks left on
    /// fire, and how long a creeper has been hissing.
    pub hunting: Option<i32>,
    pub attack_cooldown: u32,
    pub fire_ticks: u32,
    pub fuse: Option<u32>,
    /// Whether a player dealt the last hit (some loot needs it).
    pub(super) killed_by_player: bool,
    /// The player who hit it last, and when: deaths soon after are their doing.
    pub(super) hit_by: Option<(i32, u64)>,
    /// The weapon enchantments of the player who last hit it, for looting.
    pub(super) looting: Enchantments,
    /// Negative while a baby (it grows up at 0), positive while resting after breeding.
    pub age: i32,
    /// Ticks of love mode left.
    pub love: u32,
    /// Ticks since a player was within 32 blocks (or it was hurt).
    pub unseen: u32,
    /// Steps sideways or back this tick, facing its prey.
    pub strafing: bool,
    /// The spots still to walk through towards a goal, and ticks until the path is
    /// worked out again.
    pub path: Vec<BlockPos>,
    pub path_ticks: u32,
    pub(super) blocked: bool,
    ambient: i32,
    /// Sheep: wool colour (0-15) and whether sheared.
    pub color: u8,
    pub sheared: bool,
    /// Chicken: ticks until the next egg.
    egg_ticks: u32,
    /// Zombified piglins: ticks left of anger.
    pub anger: u32,
    /// Magma cubes: size (1, 2 or 4) and ticks until the next hop.
    pub slime_size: u8,
    jump_cooldown: u32,
    /// Ghasts and blazes: where they are flying to, how their attack is coming on, and
    /// how many fireballs of a blaze's volley are still to come.
    pub fly_goal: Option<[f64; 3]>,
    pub charge: i32,
    pub volley: u8,
    /// A creeper charged by lightning: its blast is twice as strong.
    pub powered: bool,
    /// What players were last told.
    sent_pos: [f64; 3],
    sent_angles: (u8, u8),
    /// Players who can see this mob.
    pub viewers: HashSet<i32>,
    /// A villager's profession, trades and workstation.
    pub villager: Option<Box<super::villagers::Villager>>,
    /// The boat or minecart it sits in.
    pub vehicle: Option<i32>,
    /// Iron golems: the monster being fought, and whether a player built it.
    pub prey: Option<i32>,
    pub player_created: bool,
    /// A name given by a name tag.
    pub name: Option<&'static str>,
    /// Status effects on the mob.
    pub effects: Vec<super::effects::ActiveEffect>,
    /// Raid this mob belongs to, if any.
    pub raid_id: Option<u32>,
    /// Whether this raider is the raid or patrol leader (wears ominous banner, drops ominous bottle).
    pub is_patrol_leader: bool,
    /// Whether this raider is celebrating a raid victory.
    pub celebrating: bool,
    /// Zombie villager curing countdown timer in ticks.
    pub converting: Option<u32>,
    /// The player who fed this animal into love, or started curing this zombie villager:
    /// they get the advancement when it pays off. Not saved.
    pub helped_by: Option<i32>,
    /// Wolves: the owner's UUID once tamed, whether it sits, its collar colour (dye
    /// index, red by default).
    pub owner: Option<u128>,
    /// Cats: their coat, an ID in the `cat_variant` registry.
    pub variant: u8,
    /// Cows, pigs, chickens and wolves: the sounds they make, an ID in their
    /// `*_sound_variant` registry (`farm_animals.rs`).
    pub sound_variant: u8,
    pub sitting: bool,
    pub collar: u8,
    /// Wandering trader despawn countdown in ticks.
    pub despawn_timer: Option<u32>,
    /// Entity ID of the leader mob (e.g. wandering trader for trader llamas).
    pub leader: Option<i32>,
    /// Ticks remaining of panic state (e.g. villagers fleeing monsters).
    pub panic_ticks: u32,
    /// What it was loaded from, so that tags Levitas does not handle (a horse's saddle,
    /// a fox's trusted players) are saved back.
    pub(super) kept: Option<Box<Compound>>,
    /// Horses and their kin: saddle, temper, rider and the stats they were born with.
    pub horse: Option<Box<super::horses::Horse>>,
    /// Piglins: the gold they admire, and for how many more ticks.
    pub admiring: Option<(u32, i32)>,
    /// Never despawns (placed by a structure, or a player made it stay).
    pub persistent: bool,
    /// Bees: hive, flower, nectar, sting.
    pub bee: Option<Box<super::bees::Bee>>,
    /// Turtles: carrying an egg home, and the beach that is home.
    pub egg: bool,
    pub home: Option<BlockPos>,
    /// State of a mob whose module keeps its own (see `kin.rs`), downcast there.
    #[allow(dead_code)]
    pub kin: Option<Box<dyn std::any::Any + Send>>,
    /// What holds it on a lead (`leads.rs`).
    pub leash: Option<super::leads::Leash>,
    /// Set while its lead is stretched: the lead steers it, and its own pathing waits.
    pub leash_pull: bool,
    /// Whether it holds the leads of other mobs, as its viewers were told (`leads.rs`).
    pub leash_holder: bool,
    /// Its own walking goals: wandering, fleeing, doors (`ai.rs`).
    pub(super) ai: super::ai::Ai,
    /// Riders, mounts and traps (see `jockeys.rs`).
    pub jockey: Option<Box<super::jockeys::Jockey>>,
    /// What it holds and wears, and whether it picks up loot (`equipment.rs`).
    pub gear: Option<Box<super::equipment::Equipment>>,
    /// The spear charge it is making (`spears.rs`).
    pub(super) spear: Option<Box<super::spears::Charge>>,
    /// The mob that hurt it last and that it has turned on (`grudges.rs`).
    pub(super) grudge: Option<i32>,
    /// A zombie drowning or a skeleton freezing into another kind (`conversions.rs`).
    pub(super) conversion: super::conversions::Conversion,
}

/// What others need to know of a mob during its own turn.
#[derive(Clone, Copy)]
pub struct Acting {
    pub id: i32,
    pub kind: MobKind,
    pub pos: [f64; 3],
    pub alive: bool,
    pub owner: Option<u128>,
    /// The item in its hand and that item's own components: its weapon.
    pub weapon: (i32, Option<crate::item_extras::Extra>),
}

impl Acting {
    pub fn new(id: i32, mob: &Mob) -> Self {
        Self {
            weapon: super::equipment::weapon(mob),
            id,
            kind: mob.kind,
            pos: mob.pos,
            alive: mob.alive(),
            owner: mob.owner,
        }
    }
}

/// What a mob gets back for hitting a player: a shield's push, or thorns (their damage
/// and the player).
pub enum Retaliation {
    Push(i32, [f64; 3]),
    Thorns(i32, f32, i32),
}

impl Mob {
    pub fn new(kind: MobKind, pos: [f64; 3], rng: &mut Rng) -> Mob {
        let slime_size: u8 = if kind.family() == MobKind::MagmaCube {
            1 << rng.below(3)
        } else {
            1
        };
        let health = if kind.family() == MobKind::MagmaCube {
            f32::from(slime_size * slime_size)
        } else {
            kind.max_health()
        };
        let horse = super::horses::is_horse(kind).then(|| Box::new(super::horses::roll(kind, rng)));
        let health = horse.as_ref().map_or(health, |h| h.max_health);
        let mut mob = Mob {
            kind,
            uuid: (u128::from(rng.next_u64()) << 64) | u128::from(rng.next_u64()),
            pos,
            vel: [0.0; 3],
            knockback: [0.0; 2],
            yaw: rng.f64() as f32 * 360.0,
            head_yaw: 0.0,
            on_ground: false,
            health,
            fall_distance: 0.0,
            hurt_ticks: 0,
            last_damage: 0.0,
            dying: None,
            panic: 0,
            target: None,
            hunting: None,
            attack_cooldown: 0,
            fire_ticks: 0,
            fuse: None,
            killed_by_player: false,
            hit_by: None,
            looting: Enchantments::NONE,
            age: 0,
            love: 0,
            path: Vec::new(),
            path_ticks: 0,
            blocked: false,
            ambient: 0,
            color: if kind == MobKind::Sheep {
                random_wool(rng)
            } else {
                0
            },
            sheared: false,
            powered: false,
            egg_ticks: 6000 + rng.below(6000),
            anger: 0,
            slime_size,
            jump_cooldown: 0,
            fly_goal: None,
            charge: 0,
            volley: 0,
            sent_pos: pos,
            sent_angles: (0, 0),
            viewers: HashSet::default(),
            vehicle: None,
            villager: match kind {
                MobKind::Villager | MobKind::ZombieVillager => Some(Box::new(
                    super::villagers::Villager::new("minecraft:plains"),
                )),
                MobKind::WanderingTrader => Some(Box::new(
                    super::villagers::Villager::new_wandering_trader(rng),
                )),
                _ => None,
            },
            prey: None,
            player_created: false,
            name: None,
            effects: Vec::new(),
            raid_id: None,
            is_patrol_leader: false,
            celebrating: false,
            converting: None,
            helped_by: None,
            despawn_timer: None,
            unseen: 0,
            strafing: false,
            leader: None,
            panic_ticks: 0,
            kept: None,
            horse,
            admiring: None,
            persistent: false,
            bee: (kind == MobKind::Bee).then(Box::default),
            egg: false,
            home: None,
            kin: None,
            leash: None,
            leash_pull: false,
            leash_holder: false,
            ai: Default::default(),
            jockey: None,
            owner: None,
            variant: match kind {
                MobKind::Cat => rng.below(cat_variants().max(1)) as u8,
                MobKind::Wolf => wolf_variant_id("minecraft:pale").unwrap_or(0),
                MobKind::Piglin => rng.below(2) as u8,
                // These take their biome's on their first turn.
                MobKind::Rabbit => super::farm_animals::UNSETTLED,
                other if super::farm_animals::new_variant(other).is_some() => {
                    super::farm_animals::UNSETTLED
                }
                other => super::critters::roll_variant(other, rng)
                    .unwrap_or_else(|| super::horses::roll_variant(other, rng)),
            },
            sound_variant: super::farm_animals::roll_sound(kind, rng),
            sitting: false,
            collar: super::wolves::DEFAULT_COLLAR,
            gear: None,
            spear: None,
            grudge: None,
            conversion: Default::default(),
            attributes: Default::default(),
        };
        super::equipment::give_defaults(&mut mob);
        mob
    }

    /// Full health.
    pub fn max_health(&self) -> f32 {
        let own = self.natural_health();
        let base = f64::from(own);
        let id = levitas_registry::attribute::MAX_HEALTH;
        self.attributes.apply(id, base, base) as f32
    }

    /// Walking speed in blocks per tick.
    pub(super) fn speed(&self) -> f64 {
        let own = self.kind.stats().map_or(0.0, |s| s.speed);
        let id = levitas_registry::attribute::MOVEMENT_SPEED;
        self.kind.speed() * self.attributes.factor(id, own)
    }

    /// How far away it notices whom it hunts.
    pub(super) fn follow_range(&self) -> f64 {
        let own = self.kind.follow_range();
        let id = levitas_registry::attribute::FOLLOW_RANGE;
        self.attributes.apply(id, own, own)
    }

    /// Full health but for what `/attribute` changed: tamed wolves have far more than wild
    /// ones.
    pub(super) fn natural_health(&self) -> f32 {
        if let Some(h) = &self.horse {
            h.max_health
        } else if let Some(max) = super::kin::max_health(self) {
            max
        } else if self.kind == MobKind::Wolf && self.owner.is_some() {
            super::wolves::TAMED_HEALTH
        } else {
            self.kind.max_health()
        }
    }

    pub fn effect(&self, id: i32) -> Option<&super::effects::ActiveEffect> {
        self.effects.iter().find(|e| e.id == id)
    }

    /// The level of an effect, counting from 1, or 0 when the mob does not have it.
    pub fn effect_level(&self, id: i32) -> u32 {
        self.effect(id).map_or(0, |e| u32::from(e.amplifier) + 1)
    }

    /// Hitbox width and height: babies are half size, magma cubes grow with theirs.
    pub fn size(&self) -> (f64, f64) {
        let (width, height) = super::fish::size(self).unwrap_or_else(|| self.kind.size());
        let scale = levitas_registry::attribute::SCALE;
        let scale = self.attributes.apply(scale, 1.0, 1.0);
        let (width, height) = (width * scale, height * scale);
        if self.kind.family() == MobKind::MagmaCube {
            let s = f64::from(self.slime_size);
            return (width * s, height * s);
        }
        if self.age < 0 {
            (width / 2.0, height / 2.0)
        } else {
            (width, height)
        }
    }

    /// Melee damage: a magma cube's grows with its size, modified by strength and weakness.
    pub fn attack_damage(&self) -> f32 {
        let base = match (self.kind, self.slime_size) {
            // A slime's blow is its size, and the smallest does none.
            (MobKind::Slime, 2) => 2.0,
            (MobKind::Slime, 4) => 4.0,
            (MobKind::Slime, _) => 0.0,
            (MobKind::MagmaCube, 1) => 3.0,
            (MobKind::MagmaCube, 2) => 4.0,
            (MobKind::MagmaCube, _) => 6.0,
            (kind, _) => kind.attack_damage() + super::equipment::attack_bonus(self),
        };
        let own = f64::from(self.kind.attack_damage());
        let id = levitas_registry::attribute::ATTACK_DAMAGE;
        let base = self.attributes.apply(id, own, f64::from(base)) as f32;
        let strength = self.effect_level(levitas_registry::mob_effect::STRENGTH) as f32;
        let weakness = self.effect_level(levitas_registry::mob_effect::WEAKNESS) as f32;
        (base + 3.0 * strength - 4.0 * weakness).max(0.0)
    }

    pub fn alive(&self) -> bool {
        self.dying.is_none()
    }

    /// Adds to the mob's velocity (knockback).
    /// Pushes the mob (knockback, explosions): sideways on top of its walking, which
    /// does not cancel it, and up through its own velocity.
    pub fn push(&mut self, by: [f64; 3]) {
        self.knockback[0] += by[0];
        self.knockback[1] += by[2];
        self.vel[1] += by[1];
    }

    pub fn chunk(&self) -> (i32, i32) {
        (
            (self.pos[0] / 16.0).floor() as i32,
            (self.pos[2] / 16.0).floor() as i32,
        )
    }

    /// Whether it stands on the ground.
    pub(super) fn on_ground_now(&self) -> bool {
        self.on_ground
    }

    /// For mobs whose module moves them itself (breezes).
    pub(super) fn set_on_ground(&mut self, on_ground: bool) {
        self.on_ground = on_ground;
    }

    /// Entity data with a mooshroom's colour.
    pub(super) fn mooshroom_data(&self, id: i32) -> Writer {
        Writer::packet(clientbound::SET_ENTITY_DATA)
            .varint(id)
            .u8(DATA_MOOSHROOM_VARIANT)
            .varint(SERIALIZER_INT)
            .varint(i32::from(self.variant))
            .u8(0xFF)
    }

    pub(super) fn spawn_packets(&self, id: i32) -> Vec<Writer> {
        let mut packets = vec![Writer::packet(clientbound::ADD_ENTITY)
            .varint(id)
            .uuid(self.uuid)
            .varint(self.kind.entity_type())
            .f64(self.pos[0])
            .f64(self.pos[1])
            .f64(self.pos[2])
            .lp_vec3([0.0, 0.0, 0.0])
            .u8(0)
            .u8(angle(self.yaw))
            .u8(angle(self.head_yaw))
            .varint(0)];
        if self.kind == MobKind::Sheep {
            packets.push(self.wool_data(id));
        }
        if let Some(v) = &self.villager {
            if self.kind == MobKind::ZombieVillager {
                packets.push(super::villagers::zombie_villager_data(
                    id,
                    self.converting.is_some(),
                    v,
                ));
            } else if self.kind == MobKind::Villager {
                packets.push(v.data_packet(id));
                if let Some(bed) = v.sleeping {
                    packets.push(super::time::sleep_data(id, Some(bed)));
                }
            }
        }
        if self.kind == MobKind::IronGolem {
            packets.push(super::golems::golem_data(id, self.player_created));
        }
        if self.powered {
            packets.push(super::monsters::creeper_powered(id, true));
        }
        if matches!(self.kind, MobKind::Wolf | MobKind::Cat) {
            packets.push(super::wolves::wolf_data(self, id));
        }
        packets.extend(super::horses::spawn_extras(id, self));
        packets.extend(super::shulkers::spawn_extras(id, self));
        packets.extend(super::piglins::spawn_extras(id, self));
        packets.extend(super::critters::spawn_extras(id, self));
        packets.extend(super::kin::spawn_extras(id, self));
        packets.extend(super::leads::spawn_extras(id, self));
        if self.kind == MobKind::Parrot && self.owner.is_some() {
            packets.push(super::wolves::wolf_data(self, id));
        }
        if self.bee.as_ref().is_some_and(|b| b.nectar || b.stung)
            || (self.bee.is_some() && self.anger > 0)
        {
            packets.push(super::bees::bee_data(id, self));
        }
        if self.kind == MobKind::SnowGolem && self.sheared {
            packets.push(super::golems::snow_golem_data(id, false));
        }
        if self.kind == MobKind::Bogged && self.sheared {
            packets.push(bogged_data(id));
        }
        if self.kind == MobKind::Mooshroom && self.variant != 0 {
            packets.push(self.mooshroom_data(id));
        }
        packets.extend(super::equipment::spawn_extras(id, self));
        packets.extend(super::spears::spawn_extras(id, self));
        packets.extend(super::conversions::spawn_extras(id, self));
        if let Some(name) = self.name {
            packets.push(name_data(id, name));
        }
        if self.effect_level(levitas_registry::mob_effect::INVISIBILITY) > 0 {
            packets.push(invisible_data(id, true));
        }
        // A piglin's baby flag sits elsewhere (`piglins::spawn_extras`).
        if self.age < 0 && self.kind != MobKind::Piglin {
            packets.push(super::breeding::baby_data(id, true));
        }
        if self.kind.family() == MobKind::MagmaCube {
            packets.push(
                Writer::packet(clientbound::SET_ENTITY_DATA)
                    .varint(id)
                    .u8(DATA_SLIME_SIZE)
                    .varint(SERIALIZER_INT)
                    .varint(i32::from(self.slime_size))
                    .u8(0xFF),
            );
        }
        packets.extend(super::jockeys::spawn_extras(id, self));
        for effect in &self.effects {
            packets.push(super::effects::update_packet(id, effect));
        }
        packets.extend(self.attributes_packet(id));
        packets
    }

    fn wool_data(&self, id: i32) -> Writer {
        let wool = self.color | if self.sheared { SHEARED } else { 0 };
        Writer::packet(clientbound::SET_ENTITY_DATA)
            .varint(id)
            .u8(DATA_SHEEP_WOOL)
            .varint(SERIALIZER_BYTE)
            .u8(wool)
            .u8(0xFF)
    }

    pub(super) fn loot_props(&self) -> EntityProps<'static> {
        EntityProps {
            on_fire: self.fire_ticks > 0,
            sheep_color: (self.kind == MobKind::Sheep).then(|| COLORS[usize::from(self.color)]),
            sheared: self.sheared,
            cube_size: (self.kind.family() == MobKind::MagmaCube)
                .then_some(i32::from(self.slime_size)),
            killed_by_player: self.killed_by_player,
            ..EntityProps::default()
        }
    }

    /// The mob as vanilla saves it in `entities/` region files.
    pub(super) fn to_nbt(&self) -> Compound {
        let uuid = [
            (self.uuid >> 96) as i32,
            (self.uuid >> 64) as i32,
            (self.uuid >> 32) as i32,
            self.uuid as i32,
        ];
        let mut nbt = Compound::new()
            .with("id", self.kind.name())
            .with("UUID", uuid.to_vec())
            .with(
                "Pos",
                self.pos.iter().map(|&v| Tag::Double(v)).collect::<Vec<_>>(),
            )
            .with(
                "Motion",
                self.vel.iter().map(|&v| Tag::Double(v)).collect::<Vec<_>>(),
            )
            .with("Rotation", vec![Tag::Float(self.yaw), Tag::Float(0.0)])
            .with("Health", self.health)
            .with("OnGround", self.on_ground)
            .with("fall_distance", self.fall_distance)
            .with("Age", self.age)
            .with("InLove", self.love as i32);
        match self.kind {
            MobKind::Sheep => {
                nbt.insert("Color", self.color as i8);
                nbt.insert("Sheared", self.sheared);
            }
            MobKind::Chicken => nbt.insert("EggLayTime", self.egg_ticks as i32),
            MobKind::Creeper if self.powered => nbt.insert("powered", true),
            MobKind::MagmaCube | MobKind::Slime => {
                nbt.insert("Size", i32::from(self.slime_size) - 1);
            }
            MobKind::Mooshroom => {
                nbt.insert("Type", if self.variant == 1 { "brown" } else { "red" });
            }
            MobKind::SnowGolem => nbt.insert("Pumpkin", !self.sheared),
            MobKind::Bogged => nbt.insert("sheared", self.sheared),
            MobKind::Shulker => {
                nbt.insert("AttachFace", self.variant as i8);
                nbt.insert("Peek", self.charge as i8);
                nbt.insert("Color", super::shulkers::color(self) as i8);
            }
            MobKind::Wolf | MobKind::Cat => {
                let name = if self.kind == MobKind::Cat {
                    cat_variant_name(self.variant)
                } else {
                    wolf_variant_name(self.variant)
                };
                if let Some(name) = name {
                    nbt.insert("variant", name);
                }
                nbt.insert("Sitting", self.sitting);
                nbt.insert("CollarColor", self.collar as i8);
                if let Some(owner) = self.owner {
                    let owner = [
                        (owner >> 96) as i32,
                        (owner >> 64) as i32,
                        (owner >> 32) as i32,
                        owner as i32,
                    ];
                    nbt.insert("Owner", owner.to_vec());
                }
            }
            _ => {}
        }
        if let Some(v) = &self.villager {
            v.write_nbt(&mut nbt);
        }
        if self.kind == MobKind::IronGolem {
            nbt.insert("PlayerCreated", self.player_created);
        }
        if let Some(name) = self.name {
            nbt.insert("CustomName", crate::names::saved(name));
        }
        if self.is_patrol_leader {
            nbt.insert("PatrolLeader", true);
        }
        if self.persistent {
            nbt.insert("PersistenceRequired", true);
        }
        if let Some(raid_id) = self.raid_id {
            nbt.insert("RaidId", raid_id as i32);
        }
        if let Some(converting) = self.converting {
            nbt.insert("ConversionTime", converting as i32);
        }
        if let Some(timer) = self.despawn_timer {
            nbt.insert("DespawnDelay", timer as i32);
        }
        if !self.effects.is_empty() {
            nbt.insert(
                "active_effects",
                super::effects::effects_to_nbt(&self.effects),
            );
        }
        super::horses::write_nbt(self, self.kept.as_deref(), &mut nbt);
        self.write_attributes(&mut nbt);
        super::bees::write_nbt(self, &mut nbt);
        super::critters::write_nbt(self, &mut nbt);
        super::kin::write_nbt(self, &mut nbt);
        super::leads::write_nbt(self, &mut nbt);
        super::ai::write_nbt(self, &mut nbt);
        super::jockeys::write_nbt(self, &mut nbt);
        super::equipment::write_nbt(self, &mut nbt);
        super::conversions::write_nbt(self, &mut nbt);
        super::piglins::write_nbt(self, &mut nbt);
        if let (MobKind::Parrot, Some(owner)) = (self.kind, self.owner) {
            let owner = [
                (owner >> 96) as i32,
                (owner >> 64) as i32,
                (owner >> 32) as i32,
                owner as i32,
            ];
            nbt.insert("Owner", owner.to_vec());
        }
        if let Some(kept) = &self.kept {
            for (key, tag) in kept.iter() {
                if nbt.get(key).is_none() && !MANAGED_TAGS.contains(&key) {
                    nbt.insert(key, tag.clone());
                }
            }
        }
        nbt
    }

    /// A mob from its saved form, or a structure's.
    pub(super) fn read(nbt: &Compound, rng: &mut Rng) -> Option<Mob> {
        Mob::from_nbt(nbt, rng)
    }

    pub(super) fn from_nbt(nbt: &Compound, rng: &mut Rng) -> Option<Mob> {
        let kind = MobKind::from_name(nbt.str("id")?)?;
        let pos: Vec<f64> = nbt.list("Pos")?.iter().filter_map(Tag::as_f64).collect();
        let &[x, y, z] = &pos[..] else {
            return None;
        };
        let mut mob = Mob::new(kind, [x, y, z], rng);
        mob.read_attributes(nbt);
        if let Some(&[a, b, c, d]) = nbt.int_array("UUID") {
            mob.uuid = (u128::from(a as u32) << 96)
                | (u128::from(b as u32) << 64)
                | (u128::from(c as u32) << 32)
                | u128::from(d as u32);
        }
        if let Some(Tag::Float(yaw)) = nbt.list("Rotation").and_then(|r| r.first()) {
            mob.yaw = *yaw;
        }
        if let Some(size) = nbt
            .int("Size")
            .filter(|_| kind.family() == MobKind::MagmaCube)
        {
            mob.slime_size = (size.clamp(0, 3) as u8 + 1).next_power_of_two().min(4);
        }
        // Kept so by Levitas before; `anger.rs` reads what 26.3 saves.
        mob.anger = nbt.int("AngerTime").unwrap_or(0).max(0) as u32;
        let variant = match kind {
            MobKind::Cat => nbt.str("variant").and_then(cat_variant_id),
            MobKind::Wolf => nbt.str("variant").and_then(wolf_variant_id),
            MobKind::Mooshroom => Some(u8::from(nbt.str("Type") == Some("brown"))),
            MobKind::Shulker => {
                mob.charge = nbt.int("Peek").unwrap_or(0).clamp(0, 100) as i32;
                let color = nbt.int("Color").unwrap_or(16).clamp(0, 16);
                super::shulkers::set_color(&mut mob, color as u8);
                nbt.int("AttachFace").map(|f| f.clamp(0, 5) as u8)
            }
            _ => None,
        };
        if let Some(v) = variant {
            mob.variant = v;
        }
        if matches!(kind, MobKind::Wolf | MobKind::Cat) {
            mob.sitting = nbt.int("Sitting").unwrap_or(0) != 0;
            mob.collar = nbt
                .int("CollarColor")
                .map_or(super::wolves::DEFAULT_COLLAR, |c| c.clamp(0, 15) as u8);
            if let Some(&[a, b, c, d]) = nbt.int_array("Owner") {
                mob.owner = Some(
                    (u128::from(a as u32) << 96)
                        | (u128::from(b as u32) << 64)
                        | (u128::from(c as u32) << 32)
                        | u128::from(d as u32),
                );
            }
        }
        mob.health = nbt.float("Health").map_or(mob.max_health(), |h| h as f32);
        if mob.health <= 0.0 {
            return None;
        }
        mob.on_ground = nbt.int("OnGround").unwrap_or(1) != 0;
        mob.powered = kind == MobKind::Creeper && nbt.int("powered").unwrap_or(0) != 0;
        if kind == MobKind::Sheep {
            mob.color = nbt.int("Color").unwrap_or(0).clamp(0, 15) as u8;
            mob.sheared = nbt.int("Sheared").unwrap_or(0) != 0;
        }
        if kind == MobKind::Bogged {
            mob.sheared = nbt.int("sheared").unwrap_or(0) != 0;
        }
        mob.age = nbt.int("Age").unwrap_or(0) as i32;
        mob.love = nbt.int("InLove").unwrap_or(0).max(0) as u32;
        if let Some(t) = nbt.int("EggLayTime") {
            mob.egg_ticks = t.max(0) as u32;
        }
        // Vanilla saves -1 for a zombie villager no one is curing.
        mob.converting = nbt
            .int("ConversionTime")
            .filter(|&t| t > 0 && kind == MobKind::ZombieVillager)
            .map(|t| t as u32);
        // A wandering trader with no countdown (0) stays.
        mob.despawn_timer = nbt.int("DespawnDelay").filter(|&d| d > 0).map(|d| d as u32);
        if kind == MobKind::Villager
            || kind == MobKind::ZombieVillager
            || kind == MobKind::WanderingTrader
        {
            let mut v = super::villagers::Villager::read_nbt(nbt);
            v.wandering = kind == MobKind::WanderingTrader;
            mob.villager = Some(Box::new(v));
        }
        mob.player_created = nbt.int("PlayerCreated").unwrap_or(0) != 0;
        mob.is_patrol_leader = nbt.int("PatrolLeader").unwrap_or(0) != 0;
        // Joins its raid again when loaded, if that raid still exists (`rejoin_raid`).
        mob.raid_id = nbt.int("RaidId").map(|r| r as u32);
        mob.name = nbt
            .get("CustomName")
            .and_then(crate::names::read)
            .filter(|n| !n.is_empty());
        mob.effects = super::effects::effects_from_nbt(
            nbt.get("active_effects")
                .or_else(|| nbt.get("ActiveEffects")),
        );
        mob.sent_pos = mob.pos;
        super::horses::read_nbt(&mut mob, nbt);
        super::bees::read_nbt(&mut mob, nbt);
        super::critters::read_nbt(&mut mob, nbt);
        super::kin::read_nbt(&mut mob, nbt);
        super::leads::read_nbt(&mut mob, nbt);
        super::ai::read_nbt(&mut mob, nbt);
        super::jockeys::read_nbt(&mut mob, nbt);
        super::equipment::read_nbt(&mut mob, nbt);
        super::conversions::read_nbt(&mut mob, nbt);
        super::piglins::read_nbt(&mut mob, nbt);
        if mob.horse.is_some() {
            mob.health = nbt
                .get("Health")
                .and_then(Tag::as_f64)
                .map_or(mob.max_health(), |h| h as f32);
        }
        // Besides what a module read (`FromBucket`).
        mob.persistent |= nbt.int("PersistenceRequired").unwrap_or(0) != 0;
        mob.kept = Some(Box::new(nbt.clone()));
        Some(mob)
    }
}

/// Saved mob tags Levitas writes only while they apply: a kept copy must not bring them
/// back once they are gone.
const MANAGED_TAGS: &[&str] = &[
    "active_effects",
    "ActiveEffects",
    "ConversionTime",
    "DespawnDelay",
    "RaidId",
    "PatrolLeader",
    "CustomName",
    "Owner",
    "powered",
    "AngerTime",
    "anger_end_time",
    "angry_at",
    "leash",
    // Riders are their own mobs, saved back by `jockeys::to_nbt`.
    "Passengers",
    // Conversions under way (`conversions.rs`).
    "InWaterTime",
    "DrownedConversionTime",
    "StrayConversionTime",
];

/// A natural wool colour, with vanilla's odds: mostly white, sometimes grey, black or
/// brown, and rarely pink.
fn random_wool(rng: &mut Rng) -> u8 {
    let roll = rng.below(100_000);
    match roll {
        0..=4_999 => 15,       // black 5%
        5_000..=9_999 => 7,    // gray 5%
        10_000..=14_999 => 8,  // light gray 5%
        15_000..=17_999 => 12, // brown 3%
        18_000..=18_163 => 6,  // pink 0.164%
        _ => 0,                // white
    }
}

/// One animal spawner from a biome's spawn list.
pub struct Spawner {
    kind: MobKind,
    weight: u32,
    min: u32,
    max: u32,
}

/// What each biome spawns: animals once when its chunks are generated, monsters in
/// the dark.
pub struct BiomeSpawns {
    by_biome: HashMap<String, SpawnList>,
}

struct SpawnList {
    creature_probability: f64,
    creatures: Vec<Spawner>,
    monsters: Vec<Spawner>,
    /// Bats, axolotls, squid and fish, in the order of `natural_spawning::Category::ALL`
    /// after the land animals.
    others: Vec<Vec<Spawner>>,
}

fn spawners(list: &Value) -> Vec<Spawner> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            // A group size is a number or a uniform range.
            let count = &s["count"];
            let (min, max) = match count.as_u64() {
                Some(n) => (n, n),
                None => (
                    count["min_inclusive"].as_u64()?,
                    count["max_inclusive"].as_u64()?,
                ),
            };
            Some(Spawner {
                kind: MobKind::from_name(s["type"].as_str()?)?,
                weight: s["weight"].as_u64()? as u32,
                min: min as u32,
                max: max as u32,
            })
        })
        .collect()
}

/// What spawns inside structures instead of the biome's mobs (`spawn_overrides`):
/// fortresses, monuments, pillager outposts and swamp huts.
pub struct StructureSpawns {
    monsters: HashMap<String, Vec<Spawner>>,
}

impl StructureSpawns {
    /// One for all dimensions, as it never changes.
    pub fn shared() -> std::sync::Arc<Self> {
        static ALL: std::sync::OnceLock<std::sync::Arc<StructureSpawns>> =
            std::sync::OnceLock::new();
        std::sync::Arc::clone(ALL.get_or_init(|| std::sync::Arc::new(Self::load())))
    }

    pub fn load() -> Self {
        let all: serde_json::Map<String, Value> =
            serde_json::from_str(levitas_registry::STRUCTURES_JSON)
                .expect("structures are valid JSON");
        let monsters = all
            .into_iter()
            .filter_map(|(name, s)| {
                let list = spawners(&s["spawn_overrides"]["monster"]["spawns"]);
                (!list.is_empty()).then_some((name, list))
            })
            .collect();
        StructureSpawns { monsters }
    }

    /// A monster group for the inside of `structure`.
    pub fn pick_monster(&self, structure: &str, rng: &mut Rng) -> Option<(MobKind, u32)> {
        pick(self.monsters.get(structure)?, rng)
    }
}

/// A weighted pick from a spawn list, with a group size.
fn pick(list: &[Spawner], rng: &mut Rng) -> Option<(MobKind, u32)> {
    let total: u32 = list.iter().map(|s| s.weight).sum();
    if total == 0 {
        return None;
    }
    let mut roll = rng.below(total);
    let spawner = list.iter().find(|s| {
        if roll < s.weight {
            true
        } else {
            roll -= s.weight;
            false
        }
    })?;
    let size = spawner.min + rng.below(spawner.max.saturating_sub(spawner.min) + 1);
    Some((
        spawner.kind,
        size.min(super::natural_spawning::max_pack(spawner.kind)),
    ))
}

impl BiomeSpawns {
    /// One for all dimensions, as it never changes.
    pub fn shared() -> std::sync::Arc<Self> {
        static ALL: std::sync::OnceLock<std::sync::Arc<BiomeSpawns>> = std::sync::OnceLock::new();
        std::sync::Arc::clone(ALL.get_or_init(|| std::sync::Arc::new(Self::load())))
    }

    pub fn load() -> Self {
        let biomes: serde_json::Map<String, Value> =
            serde_json::from_str(BIOMES_JSON).expect("biomes are valid JSON");
        let by_biome = biomes
            .into_iter()
            .map(|(name, biome)| {
                let attributes = &biome["attributes"];
                let spawns = &attributes["minecraft:gameplay/natural_mob_spawns"]["argument"]
                    ["spawns_by_category"];
                let list = SpawnList {
                    creature_probability: attributes
                        ["minecraft:gameplay/creature_world_gen_spawn_probability"]
                        .as_f64()
                        .unwrap_or(DEFAULT_CREATURE_PROBABILITY),
                    creatures: spawners(&spawns["creature"]),
                    monsters: spawners(&spawns["monster"]),
                    others: Category::ALL[1..]
                        .iter()
                        .map(|c| spawners(&spawns[c.key()]))
                        .collect(),
                };
                (name, list)
            })
            .collect();
        BiomeSpawns { by_biome }
    }

    /// A monster group for a biome, among the monsters Levitas has.
    pub fn pick_monster(&self, biome: &str, rng: &mut Rng) -> Option<(MobKind, u32)> {
        pick(&self.by_biome.get(biome)?.monsters, rng)
    }

    /// A group of land animals, bats or water mobs for a biome.
    pub(super) fn pick_category(
        &self,
        biome: &str,
        category: Category,
        rng: &mut Rng,
    ) -> Option<(MobKind, u32)> {
        let list = self.by_biome.get(biome)?;
        match category {
            Category::Creature => pick(&list.creatures, rng),
            other => pick(&list.others[other as usize - 1], rng),
        }
    }
}

impl World {
    /// Puts groups of animals into a freshly generated chunk, as vanilla does once per
    /// chunk: while a roll stays under the biome's creature probability, a group of one
    /// kind from the biome's list spawns around a random spot.
    pub(super) fn spawn_animals_in_chunk(&mut self, cx: i32, cz: i32) {
        if !crate::rules::bool("spawn_mobs") {
            return;
        }
        // The biome where animals would stand, not the caves below it.
        let (x, z) = (cx * 16 + 8, cz * 16 + 8);
        let surface = self.surface_y(x, z).unwrap_or(64);
        let Some(biome) = self.biome_at(x, surface, z) else {
            return;
        };
        let Some(list) = self.biome_spawns.by_biome.get(biome) else {
            return;
        };
        let probability = list.creature_probability;
        let mut groups = Vec::new();
        while self.rng.f64() < probability && groups.len() < 4 {
            let list = &self.biome_spawns.by_biome[biome];
            match pick(&list.creatures, &mut self.rng) {
                Some(group) => groups.push(group),
                None => break,
            }
        }
        for (kind, size) in groups {
            let mut x = cx * 16 + self.rng.below(16) as i32;
            let mut z = cz * 16 + self.rng.below(16) as i32;
            for _ in 0..size {
                // Each animal of the group a few blocks from the last one, inside the chunk.
                x = (x + self.rng.below(11) as i32 - 5).clamp(cx * 16, cx * 16 + 15);
                z = (z + self.rng.below(11) as i32 - 5).clamp(cz * 16, cz * 16 + 15);
                if let Some(y) = self.animal_spawn_height(x, z) {
                    let at = BlockPos::new(x, y, z);
                    if !super::natural_spawning::may_spawn(self, kind, at, biome) {
                        continue;
                    }
                    let pos = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
                    let mob = super::natural_spawning::new_animal(self, kind, pos, biome);
                    self.mobs.insert(next_entity_id(), mob);
                }
            }
        }
    }

    /// Whether the block at `pos` is water.
    pub(super) fn in_water(&self, pos: [f64; 3]) -> bool {
        self.loaded_state(feet(pos))
            .and_then(fluid_at)
            .is_some_and(|f| f.fluid == Fluid::Water)
    }

    /// A squid's or fish's turn in water: drifts to goals inside the water.
    fn swim_mob(&mut self, mob: &mut Mob) {
        mob.target = None;
        mob.panic = mob.panic.saturating_sub(1);
        let reached = mob
            .fly_goal
            .is_none_or(|g| (0..3).map(|i| (g[i] - mob.pos[i]).powi(2)).sum::<f64>() < 1.0);
        if reached || self.rng.below(150) == 0 {
            let r = |rng: &mut Rng, reach: f64| (rng.f64() * 2.0 - 1.0) * reach;
            let goal = [
                mob.pos[0] + r(&mut self.rng, 8.0),
                mob.pos[1] + r(&mut self.rng, 2.0),
                mob.pos[2] + r(&mut self.rng, 8.0),
            ];
            mob.fly_goal = self.in_water(goal).then_some(goal);
        }
        let speed = mob.speed() * if mob.panic > 0 { 2.5 } else { 1.0 };
        let goal = mob.fly_goal.unwrap_or(mob.pos);
        let d = [0, 1, 2].map(|i| goal[i] - mob.pos[i]);
        let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let step = if length < 0.3 {
            [0.0; 3]
        } else {
            d.map(|v| v / length * speed)
        };
        if length >= 0.3 {
            mob.yaw = yaw_towards(mob.pos, goal);
        }
        let (width, height) = mob.size();
        let half = width / 2.0;
        let mut pos = mob.pos;
        for axis in 0..3 {
            let push = match axis {
                0 => mob.knockback[0],
                2 => mob.knockback[1],
                _ => 0.0,
            };
            let want = step[axis] + push;
            let mut next = pos;
            next[axis] += want;
            // Stay in the water, and out of walls.
            let delta = if self.in_water(next) {
                self.clip_move(pos, half, height, axis, want)
            } else {
                0.0
            };
            if (delta - want).abs() > 1e-9 {
                mob.fly_goal = None;
            }
            pos[axis] += delta;
        }
        for k in &mut mob.knockback {
            *k *= 0.91;
        }
        mob.pos = pos;
        mob.on_ground = false;
        mob.fall_distance = 0.0;
    }

    /// The y of the highest block in a column that is not air or leaves.
    pub(super) fn surface_y(&self, x: i32, z: i32) -> Option<i32> {
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        let (lx, lz) = ((x & 15) as usize, (z & 15) as usize);
        let leaves = |state| block_has_tag(state, "minecraft:leaves");
        chunk.highest(lx, lz, MAX_Y - 1, |state| !leaves(state))
    }

    /// The y an animal can stand at in column (`x`, `z`): on top of the highest block that
    /// has a body, leaves aside.
    fn animal_spawn_height(&self, x: i32, z: i32) -> Option<i32> {
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        let (lx, lz) = ((x & 15) as usize, (z & 15) as usize);
        let top = self.surface_y(x, z)?;
        chunk
            .highest(lx, lz, top, |state| !collision_boxes(state).is_empty())
            .map(|ground| ground + 1)
    }

    /// The biome at a block, like `minecraft:plains`.
    pub(super) fn biome_at(&self, x: i32, y: i32, z: i32) -> Option<&'static str> {
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        let section = chunk.sections().get(((y - MIN_Y) / 16) as usize)?;
        let index =
            ((((y - MIN_Y) & 15) >> 2) * 16 + ((z & 15) >> 2) * 4 + ((x & 15) >> 2)) as usize;
        let biome = section.biomes().get(index);
        static BIOMES: OnceLock<Option<&'static SyncedRegistry>> = OnceLock::new();
        let registry = (*BIOMES.get_or_init(|| SyncedRegistry::get("minecraft:worldgen/biome")))?;
        registry.entries.get(usize::from(biome)).copied()
    }

    pub(super) fn tick_mobs(&mut self) {
        super::cats::list_scarers(self);
        let ids: Vec<i32> = self.mobs.keys().copied().collect();
        for id in ids {
            self.end_turn();
            let Some(mut mob) = self.mobs.take(id) else {
                continue;
            };
            // Mobs in chunks that are not loaded stand still.
            if !self.chunks.contains_key(&mob.chunk()) {
                self.mobs.put(id, mob);
                continue;
            }
            if mob.dying.is_some() && mob.villager.as_ref().is_some_and(|v| v.sleeping.is_some()) {
                self.wake_villager(id, &mut mob);
            }
            if mob.dying.is_some() || !mob.alive() {
                self.stop_breaking(id, &mut mob);
            }
            if let Some(ticks) = mob.dying.as_mut() {
                *ticks += 1;
                if *ticks >= DEATH_TICKS {
                    self.off_the_board(mob.uuid);
                    self.send_to_viewers(&mob, items::remove_entity(id));
                    continue;
                }
                self.mobs.put(id, mob);
                continue;
            }
            // Peaceful leaves no monsters about.
            let peaceful = crate::rules::difficulty() == crate::rules::Difficulty::Peaceful;
            let seen = self
                .players
                .values()
                .any(|p| (0..3).map(|i| (p.pos[i] - mob.pos[i]).powi(2)).sum::<f64>() < 1024.0);
            mob.unseen = if seen || mob.hurt_ticks > 0 {
                0
            } else {
                mob.unseen.saturating_add(1)
            };
            if self.despawns(&mob)
                || (peaceful
                    && (mob.kind.is_monster()
                        // Zombie horses do without a rider in peace.
                        || (mob.kind != MobKind::ZombieHorse && super::camels::wild_husk(&mob))))
            {
                self.stop_breaking(id, &mut mob);
                self.send_to_viewers(&mob, items::remove_entity(id));
                super::kin::removed(self, &mut mob);
                self.off_the_board(mob.uuid);
                continue;
            }
            self.tick_mob_effects(id, &mut mob);
            if !mob.alive() {
                self.mobs.put(id, mob);
                continue;
            }
            let from = mob.pos;
            self.acting = Some(Acting::new(id, &mob));
            self.spare_allies(&mut mob);
            self.think(&mut mob);
            if mob.kind == MobKind::Villager {
                self.tick_villager(id, &mut mob);
                if mob.villager.as_ref().is_some_and(|v| v.customer.is_some()) {
                    mob.target = None;
                    mob.path.clear();
                } else {
                    self.villager_life(id, &mut mob);
                }
            }
            if mob.kind == MobKind::ZombieVillager {
                if let Some(ref mut timer) = mob.converting {
                    if *timer > 0 {
                        *timer -= 1;
                    }
                    if *timer == 0 {
                        // A cured baby is a newborn villager.
                        if mob.age < 0 {
                            mob.age = -24000;
                        }
                        super::equipment::cured(self, &mut mob);
                        mob.kind = MobKind::Villager;
                        mob.converting = None;
                        mob.health = MobKind::Villager.max_health();
                        mob.effects.retain(|e| {
                            e.id != levitas_registry::mob_effect::WEAKNESS
                                && e.id != levitas_registry::mob_effect::STRENGTH
                        });
                        let curer = mob
                            .helped_by
                            .and_then(|c| self.players.get(&c))
                            .map(|p| p.profile.uuid);
                        if let (Some(v), Some(curer)) = (mob.villager.as_mut(), curer) {
                            v.cured_by(curer);
                        }
                        if let Some(curer) = mob.helped_by.take() {
                            self.advance(curer, super::advancements::Trigger::CuredZombieVillager);
                        }
                        self.send_to_viewers(&mob, items::remove_entity(id));
                        for p in mob.spawn_packets(id) {
                            self.send_to_viewers(&mob, p);
                        }
                        if let Some(p) = super::jockeys::seated_packet(self, &mob) {
                            self.send_to_viewers(&mob, p);
                        }
                        self.play_sound_at(
                            "minecraft:entity.zombie_villager.converted",
                            mob.pos,
                            1.0,
                            1.0,
                            None,
                        );
                    }
                }
            }
            if mob.kind == MobKind::WanderingTrader {
                self.tick_wandering_trader(id, &mut mob);
                if mob.villager.as_ref().is_some_and(|v| v.customer.is_some()) {
                    mob.target = None;
                    mob.path.clear();
                }
                if mob.despawn_timer.is_some_and(|t| t == 0) {
                    self.send_to_viewers(&mob, items::remove_entity(id));
                    continue;
                }
            }
            if mob.kind == MobKind::TraderLlama {
                self.tick_trader_llama(id, &mut mob);
                if mob.despawn_timer == Some(0) && mob.name.is_none() {
                    self.forget_lead(id); // it leaves with its lead
                    self.send_to_viewers(&mob, items::remove_entity(id));
                    super::kin::removed(self, &mut mob);
                    continue;
                }
            }
            if mob.kind == MobKind::SnowGolem {
                self.tick_snow_golem(id, &mut mob);
            }
            if mob.horse.is_some() {
                self.tick_horse(id, &mut mob);
            }
            self.elder_guardian_curse(&mob);
            if mob.kind == MobKind::IronGolem {
                self.tick_golem(id, &mut mob);
            } else if !mob.kind.is_monster() || mob.kind == MobKind::Hoglin {
                self.tick_breeding(id, &mut mob);
            }
            if matches!(mob.kind, MobKind::Wolf | MobKind::Cat | MobKind::Ocelot) {
                self.tick_wolf(id, &mut mob);
            }
            let admiring = super::piglins::nether_kin(mob.kind) && self.tick_piglin(id, &mut mob);
            if matches!(
                mob.kind,
                MobKind::Piglin | MobKind::PiglinBrute | MobKind::Hoglin
            ) {
                self.zombify(id, &mut mob);
            }
            if mob.kind == MobKind::Shulker {
                self.tick_shulker(id, &mut mob);
            }
            if mob.bee.is_some() && self.tick_bee(id, &mut mob) {
                continue; // gone into its hive
            }
            let resting = (self.tick_critter(id, &mut mob) && super::critters::still(&mob))
                | super::kin::tick(self, id, &mut mob);
            if mob.kind.is_monster()
                && !admiring
                && mob.kind != MobKind::Shulker
                && !super::kin::own_ai(mob.kind)
                && self.hunt(id, &mut mob)
            {
                continue; // exploded
            }
            if mob.kind.family() == MobKind::MagmaCube {
                self.hop(&mut mob);
            }
            // Dolphins keep their own moisture (`dolphins.rs`).
            if mob.kind.swims()
                && mob.kind != MobKind::Dolphin
                && !self.in_water(mob.pos)
                && self.tick.is_multiple_of(20)
            {
                self.hurt_mob(id, &mut mob, 1.0, "minecraft:dry_out");
            }
            self.mob_doors(id, &mut mob);
            if super::jockeys::tick(self, id, &mut mob) {
                continue; // a skeleton trap that ran out
            }
            super::equipment::tick(self, id, &mut mob);
            super::spears::tick(self, id, &mut mob);
            super::conversions::tick(self, id, &mut mob);
            if self.ride_along(id, &mut mob) {
                // Sitting in a boat or minecart: carried, not walking.
            } else if Self::horse_steered(&mob) {
                // Its rider's client moves it.
            } else if mob.kind == MobKind::Shulker || resting {
                // Fixed to its block, a fox asleep, an axolotl playing dead, or a parrot
                // sitting or dancing.
            } else if (mob.kind.swims() || super::critters::amphibious(mob.kind))
                && self.in_water(mob.pos)
            {
                self.swim_mob(&mut mob);
            } else if mob.kind.flies() {
                self.fly_mob(&mut mob);
            } else {
                self.step(&mut mob);
                super::spiders::after_step(self, id, &mut mob);
            }
            if !matches!(mob.kind, MobKind::Enderman | MobKind::Pillager) {
                self.border.keep_in(from, &mut mob.pos);
            }
            self.burn_in_daylight(id, &mut mob);
            self.animal_chores(id, &mut mob);
            self.mobs.put(id, mob);
        }
        self.end_turn();
        super::foxes::defend_all(self);
        self.track_mobs();
    }

    /// The acting mob is back in `mobs` (if it still exists): it gets what its blows
    /// earned it.
    pub(super) fn end_turn(&mut self) {
        self.acting = None;
        for r in std::mem::take(&mut self.retaliations) {
            match r {
                Retaliation::Push(id, push) => {
                    if let Some(m) = self.mobs.get_mut(&id) {
                        m.push(push);
                    }
                }
                Retaliation::Thorns(id, damage, by) => {
                    if self.mobs.contains_key(&id) {
                        self.hit_mob(id, damage, Some(by), [0.0, 0.0], "minecraft:thorns");
                    }
                }
            }
        }
    }

    /// Who mob `id` is, even while it has its turn.
    pub(super) fn known_mob(&self, id: i32) -> Option<Acting> {
        self.mobs
            .get(&id)
            .map(|m| Acting::new(id, m))
            .or(self.acting.filter(|a| a.id == id))
    }

    /// A mob in a vehicle goes where it goes. Returns whether it is riding.
    fn ride_along(&self, id: i32, mob: &mut Mob) -> bool {
        let Some(v) = mob.vehicle else {
            return false;
        };
        let at = self
            .boats
            .get(&v)
            .map(|b| b.pos)
            .or_else(|| self.carts.get(&v).map(|c| c.pos))
            .or_else(|| super::jockeys::seat(self, v, id));
        match at {
            Some(pos) => {
                mob.pos = pos;
                mob.vel = [0.0; 3];
                // A mob's rider keeps its aim: its mount walks there.
                if !self.mobs.contains_key(&v) {
                    mob.target = None;
                    mob.path.clear();
                }
                mob.on_ground = true;
                mob.fall_distance = 0.0;
                true
            }
            None => {
                mob.vehicle = None;
                false
            }
        }
    }

    fn tick_mob_effects(&mut self, id: i32, mob: &mut Mob) {
        if mob.effects.is_empty() {
            return;
        }
        let is_undead = mob.kind.is_undead();
        let mut expired = Vec::new();
        let mut heal = 0.0f32;
        let mut poison_damage = 0.0f32;
        let mut wither_damage = 0.0f32;

        for effect in &mut mob.effects {
            if effect.duration != super::effects::INFINITE {
                effect.duration -= 1;
                if effect.duration <= 0 {
                    expired.push(effect.id);
                    continue;
                }
            }
            match effect.id {
                levitas_registry::mob_effect::REGENERATION if !is_undead => {
                    if super::effects::pulses(effect.duration, 50, effect.amplifier) {
                        heal += 1.0;
                    }
                }
                levitas_registry::mob_effect::POISON
                    if !is_undead
                        && mob.kind.family() != MobKind::Spider
                        && super::effects::pulses(effect.duration, 25, effect.amplifier) =>
                {
                    poison_damage += 1.0;
                }
                levitas_registry::mob_effect::WITHER
                    if super::effects::pulses(effect.duration, 40, effect.amplifier) =>
                {
                    wither_damage += 1.0;
                }
                _ => {}
            }
        }

        for exp in expired {
            mob.effects.retain(|e| e.id != exp);
            self.send_to_viewers(mob, super::effects::remove_packet(id, exp));
        }

        if heal > 0.0 {
            mob.health = (mob.health + heal).min(mob.max_health());
        }

        if poison_damage > 0.0 && mob.health > 1.0 {
            let actual = poison_damage.min(mob.health - 1.0);
            self.hurt_mob(id, mob, actual, "minecraft:magic");
        }

        if wither_damage > 0.0 {
            self.hurt_mob(id, mob, wither_damage, "minecraft:wither");
        }
    }

    /// Picks where to walk and how to face.
    pub(super) fn think(&mut self, mob: &mut Mob) {
        mob.hurt_ticks = mob.hurt_ticks.saturating_sub(1);
        let panicking = mob.panic > 0;
        mob.panic = mob.panic.saturating_sub(1);
        if let Some((_, ticks)) = mob.target.as_mut() {
            *ticks = ticks.saturating_sub(1);
        }
        let arrived = mob.target.is_some_and(|(t, ticks)| {
            ticks == 0 || (t[0] - mob.pos[0]).hypot(t[1] - mob.pos[2]) < 1.0
        });
        if arrived {
            mob.target = None;
        }
        // Food in a player's hand beats wandering; love sends them to their partner.
        if !panicking && !mob.kind.is_monster() && mob.love == 0 && self.follow_temptation(mob) {
            return;
        }
        // Rabbits and wild cats bolt from players who come close.
        let shy = (mob.kind == MobKind::Rabbit && !super::rabbits::is_killer(mob))
            || (matches!(mob.kind, MobKind::Cat | MobKind::Fox) && mob.owner.is_none());
        let near = if mob.kind == MobKind::Rabbit {
            RABBIT_SHY
        } else {
            SHY
        };
        let scared_of = (shy && !panicking)
            .then(|| {
                self.players.values().find(|p| {
                    p.takes_part()
                        && (p.pos[0] - mob.pos[0]).hypot(p.pos[2] - mob.pos[2]) < near
                        // Foxes do not flee from players they trust, or who sneak up.
                        && !(mob.kind == MobKind::Fox
                            && (p.sneaking
                                || super::foxes::defending(mob)
                                || super::foxes::trusts(mob, p.profile.uuid)))
                })
            })
            .flatten()
            .map(|p| p.pos);
        if let Some(p) = scared_of {
            mob.panic = 40;
            mob.target = None;
            mob.ai.scared([mob.pos[0] - p[0], mob.pos[2] - p[2]], true);
        }
        // Wandering starts now and then; panic keeps picking new spots nearby.
        self.wander(mob, panicking || mob.panic > 0);

        // Look at a nearby player now and then.
        let eyes = [mob.pos[0], mob.pos[1] + mob.size().1 * 0.85, mob.pos[2]];
        let watched = self
            .players
            .values()
            .filter(|p| p.takes_part())
            .map(|p| p.pos)
            .find(|p| (p[0] - eyes[0]).hypot(p[2] - eyes[2]) < 6.0);
        mob.head_yaw = match watched {
            Some(p) if !panicking => yaw_towards(eyes, p),
            _ => mob.yaw,
        };
    }

    /// An enderman vanishes and turns up somewhere within `range` of `around`: on solid
    /// ground with room for it and out of water. Returns whether it found a spot.
    pub(super) fn teleport_enderman(
        &mut self,
        mob: &mut Mob,
        around: [f64; 3],
        range: f64,
    ) -> bool {
        for _ in 0..16 {
            let r = |rng: &mut Rng| (rng.f64() - 0.5) * 2.0 * range;
            let x = (around[0] + r(&mut self.rng)).floor() as i32;
            let z = (around[2] + r(&mut self.rng)).floor() as i32;
            let mut y = (around[1] + r(&mut self.rng) / 2.0).floor() as i32;
            // Down to the ground.
            while y > MIN_Y
                && self
                    .loaded_state(BlockPos::new(x, y - 1, z))
                    .is_some_and(is_air)
            {
                y -= 1;
            }
            let ground = self.loaded_state(BlockPos::new(x, y - 1, z));
            let feet = self.loaded_state(BlockPos::new(x, y, z));
            let solid = ground.is_some_and(|g| crate::blocks::sturdy(g, crate::blocks::Dir::Up));
            let wet = feet.and_then(fluid_at).is_some();
            let at = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
            if solid && !wet && self.mob_fits(MobKind::Enderman, at) {
                let from = mob.pos;
                mob.pos = at;
                mob.path.clear();
                mob.target = None;
                self.play_sound_at("minecraft:entity.enderman.teleport", from, 1.0, 1.0, None);
                self.play_sound_at("minecraft:entity.enderman.teleport", at, 1.0, 1.0, None);
                self.game_event(
                    super::vibrations::Event::Teleport,
                    from,
                    super::vibrations::Cause::NONE,
                );
                return true;
            }
        }
        false
    }

    /// Magma cubes move only by hopping: towards their prey, or anywhere, now and then.
    fn hop(&mut self, mob: &mut Mob) {
        mob.target = None;
        mob.jump_cooldown = mob.jump_cooldown.saturating_sub(1);
        if !mob.on_ground || mob.jump_cooldown > 0 {
            return;
        }
        let prey = mob
            .hunting
            .and_then(|pid| self.players.get(&pid))
            .map(|p| p.pos);
        let yaw = match prey {
            Some(p) => f64::from(yaw_towards(mob.pos, p)),
            None => self.rng.f64() * 360.0,
        }
        .to_radians();
        let s = f64::from(mob.slime_size);
        mob.yaw = yaw.to_degrees() as f32;
        mob.vel[1] = 0.42 + 0.1 * s;
        let push = 0.1 + 0.05 * s;
        mob.knockback = [-yaw.sin() * push, yaw.cos() * push];
        // Angry cubes hop three times as often.
        let wait = 10 + self.rng.below(20);
        mob.jump_cooldown = if prey.is_some() { wait / 3 } else { wait };
        self.mob_sound(mob, "minecraft:entity.magma_cube.jump");
    }

    /// Flying mobs drift towards their goal, picking a new one now and then; with prey
    /// they keep near it (a blaze a little above, a ghast at a distance).
    fn fly_mob(&mut self, mob: &mut Mob) {
        mob.target = None;
        let (wander, mut speed) = match mob.kind {
            MobKind::Ghast => (16.0, mob.speed()),
            _ => (6.0, mob.speed()),
        };
        let speed_boost = mob.effect_level(levitas_registry::mob_effect::SPEED);
        let slowness = mob.effect_level(levitas_registry::mob_effect::SLOWNESS);
        if speed_boost > 0 || slowness > 0 {
            speed *= (1.0 + 0.2 * speed_boost as f64) * (1.0 - 0.15 * slowness as f64).max(0.0);
        }
        let prey = mob
            .hunting
            .and_then(|pid| self.players.get(&pid))
            .map(|p| p.pos);
        let reached = mob
            .fly_goal
            .is_none_or(|g| (0..3).map(|i| (g[i] - mob.pos[i]).powi(2)).sum::<f64>() < 1.0);
        if let (MobKind::Blaze, Some(p)) = (mob.kind, prey) {
            mob.fly_goal = Some([p[0], p[1] + 1.0 + self.rng.f64() * 2.0, p[2]]);
        } else if let (MobKind::Wither, Some(p)) = (mob.kind, prey) {
            // The wither hovers above its prey.
            mob.fly_goal = Some([p[0], p[1] + 4.0, p[2]]);
        } else if let Some(p) = prey.filter(|_| mob.kind != MobKind::Ghast) {
            // Vexes and phantoms swoop at their prey.
            mob.fly_goal = Some([p[0], p[1] + 0.5, p[2]]);
        } else if mob.bee.as_ref().is_some_and(|b| b.heading) {
            // A bee on its way to a flower or home keeps its course.
        } else if reached || self.rng.below(100) == 0 {
            let r = |rng: &mut Rng| (rng.f64() * 2.0 - 1.0) * wander;
            mob.fly_goal = Some([
                mob.pos[0] + r(&mut self.rng),
                mob.pos[1] + r(&mut self.rng) / 2.0,
                mob.pos[2] + r(&mut self.rng),
            ]);
        }
        let goal = mob.fly_goal.unwrap_or(mob.pos);
        let d = [0, 1, 2].map(|i| goal[i] - mob.pos[i]);
        let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let move_by = if length < 0.5 {
            [0.0; 3]
        } else {
            d.map(|v| v / length * speed)
        };
        if prey.is_none() && length >= 0.5 {
            mob.yaw = yaw_towards(mob.pos, goal);
        }
        let (width, height) = mob.size();
        let half = width / 2.0;
        let mut pos = mob.pos;
        for axis in 0..3 {
            let push = match axis {
                0 => mob.knockback[0],
                2 => mob.knockback[1],
                _ => 0.0,
            };
            let delta = self.clip_move(pos, half, height, axis, move_by[axis] + push);
            if (delta - (move_by[axis] + push)).abs() > 1e-9 {
                mob.fly_goal = None; // something in the way: pick another goal
            }
            pos[axis] += delta;
        }
        for k in &mut mob.knockback {
            *k *= 0.91;
        }
        mob.pos = pos;
        mob.on_ground = false;
        mob.fall_distance = 0.0;
    }

    /// Moves the mob one tick: walking, jumping, swimming, gravity and collisions.
    pub(super) fn step(&mut self, mob: &mut Mob) {
        let in_water = self
            .loaded_state(feet(mob.pos))
            .and_then(fluid_at)
            .is_some_and(|f| f.fluid == Fluid::Water);
        if let Some((target, _)) = mob.target {
            let (dx, dz) = (target[0] - mob.pos[0], target[1] - mob.pos[2]);
            let distance = dx.hypot(dz).max(1e-6);
            let mut speed = mob.speed() * if mob.panic > 0 { 2.0 } else { 1.0 };
            speed *= super::jockeys::speed_factor(mob)
                * super::caravans::speed_factor(mob)
                * super::rabbits::speed_factor(mob);
            let speed_boost = mob.effect_level(levitas_registry::mob_effect::SPEED);
            let slowness = mob.effect_level(levitas_registry::mob_effect::SLOWNESS);
            if speed_boost > 0 || slowness > 0 {
                speed *= (1.0 + 0.2 * speed_boost as f64) * (1.0 - 0.15 * slowness as f64).max(0.0);
            }
            // A mob knocked into the air has little say in where it goes.
            if !mob.on_ground && mob.knockback.iter().any(|k| k.abs() > 0.05) {
                speed *= 0.2;
            }
            // Mobs keep heading for their target in the air too (over a step they
            // jumped, or up a wall a spider climbs).
            mob.vel[0] = dx / distance * speed;
            mob.vel[2] = dz / distance * speed;
            mob.yaw = if std::mem::take(&mut mob.strafing) {
                mob.head_yaw
            } else {
                yaw_towards(mob.pos, [target[0], mob.pos[1], target[1]])
            };
            if mob.blocked && mob.kind.family() == MobKind::Spider {
                mob.vel[1] = 0.2; // climbing
            } else if mob.blocked && (mob.on_ground || in_water) {
                mob.vel[1] = JUMP;
            }
        } else if mob.on_ground {
            mob.vel[0] *= 0.5;
            mob.vel[2] *= 0.5;
        }

        let (width, height) = mob.size();
        let half = width / 2.0;
        let mut pos = mob.pos;
        // Vertical first, then each horizontal axis, each as far as blocks allow.
        let dy = self.clip_move(pos, half, height, 1, mob.vel[1]);
        pos[1] += dy;
        let stopped = (dy - mob.vel[1]).abs() > 1e-9;
        mob.on_ground = stopped && mob.vel[1] < 0.0;
        if stopped {
            mob.vel[1] = self.bounce(mob.kind, pos, mob.vel[1]);
        }
        mob.blocked = false;
        for (axis, push) in [(0, 0), (2, 1)] {
            let wanted = mob.vel[axis] + mob.knockback[push];
            let d = self.clip_move(pos, half, height, axis, wanted);
            pos[axis] += d;
            if (d - wanted).abs() > 1e-9 {
                mob.blocked = true;
                mob.vel[axis] = 0.0;
                mob.knockback[push] = 0.0;
            }
        }
        // Knockback fades like a slide: quickly on the ground, slowly in the air.
        let friction = if mob.on_ground { 0.546 } else { 0.91 };
        for k in &mut mob.knockback {
            *k *= friction;
            if k.abs() < 0.003 {
                *k = 0.0;
            }
        }
        // Like vanilla, the mob moves first and gravity then slows the next move, so a
        // jump's full 0.42 counts and lifts it over a block.
        if in_water && super::conversions::sinks(mob.kind) {
            mob.vel[1] = mob.vel[1] * 0.8 - 0.005;
        } else if in_water {
            // Swimming up to float at the surface.
            mob.vel[1] = (mob.vel[1] * 0.8 + 0.04).min(0.1);
        } else {
            mob.vel[1] = (mob.vel[1] - GRAVITY) * AIR_DRAG;
            if mob.kind == MobKind::Chicken && mob.vel[1] < 0.0 {
                mob.vel[1] *= 0.6; // flapping
            }
        }

        if mob.on_ground || in_water {
            let mut fallen = std::mem::take(&mut mob.fall_distance);
            if fallen > 0.5 {
                let ground = self.loaded_state(feet([pos[0], pos[1] - 0.1, pos[2]]));
                fallen *= super::piston_push::fall_felt(ground.unwrap_or(block::AIR), false);
            }
            // Foxes fall further unharmed than most.
            let safe = if mob.kind == MobKind::Fox { 5.0 } else { 3.0 };
            if !in_water
                && fallen > safe
                && !matches!(
                    mob.kind,
                    MobKind::Chicken
                        | MobKind::MagmaCube
                        | MobKind::Slime
                        | MobKind::IronGolem
                        | MobKind::Cat
                        | MobKind::Ocelot
                )
            {
                let hurt = (fallen - safe).ceil() as f32;
                mob.health -= self.wolf_armor_absorbs(mob, hurt, "minecraft:fall");
            }
            // Mobs big enough (width x width x height over 0.512) trample farmland, if
            // mob griefing allows.
            if !in_water
                && fallen > 0.5
                && width * width * height > 0.512
                && crate::rules::bool("mob_griefing")
            {
                let feet = BlockPos::new(
                    pos[0].floor() as i32,
                    pos[1].floor() as i32,
                    pos[2].floor() as i32,
                );
                let soil = if crate::blocks::name(self.block(feet)) == "minecraft:farmland" {
                    feet
                } else {
                    crate::blocks::offset(feet, crate::blocks::Dir::Down)
                };
                self.trample(soil, fallen);
            }
        } else if pos[1] < mob.pos[1] {
            mob.fall_distance += mob.pos[1] - pos[1];
        }
        mob.pos = pos;
        if pos[1] < f64::from(MIN_Y - 64) {
            mob.health = 0.0;
        }
    }

    /// How far a mob of half-width `half` and `height` standing at `pos` can move by
    /// `delta` along `axis` before a block stops it. Only blocks ahead count: blocks the
    /// mob already overlaps (a spider in a gap narrower than itself) never push it.
    /// Blocks in chunks that are not loaded count as solid.
    pub(super) fn clip_move(
        &self,
        pos: [f64; 3],
        half: f64,
        height: f64,
        axis: usize,
        delta: f64,
    ) -> f64 {
        self.clip(pos, half, height, axis, delta, true)
    }

    /// Like [`World::clip_move`], but blocks that pistons are moving do not count.
    pub(super) fn clip_move_still(
        &self,
        pos: [f64; 3],
        half: f64,
        height: f64,
        axis: usize,
        delta: f64,
    ) -> f64 {
        self.clip(pos, half, height, axis, delta, false)
    }

    fn clip(
        &self,
        pos: [f64; 3],
        half: f64,
        height: f64,
        axis: usize,
        delta: f64,
        with_moving: bool,
    ) -> f64 {
        if delta == 0.0 {
            return 0.0;
        }
        let eps = 1e-7;
        let min = [pos[0] - half, pos[1], pos[2] - half];
        let max = [pos[0] + half, pos[1] + height, pos[2] + half];
        // The region swept by the move.
        let mut lo_region = min;
        let mut hi_region = max;
        if delta > 0.0 {
            hi_region[axis] += delta;
        } else {
            lo_region[axis] += delta;
        }
        let mut allowed = delta;
        let range = |i: usize, below: i32| {
            (lo_region[i] + eps).floor() as i32 - below..=(hi_region[i] - eps).floor() as i32
        };
        for bx in range(0, 0) {
            // One block lower too: fences and walls stick up above their block.
            for by in range(1, 1) {
                for bz in range(2, 0) {
                    let block = BlockPos::new(bx, by, bz);
                    let boxes: &[[f32; 6]] = match self.loaded_state(block) {
                        Some(state) => collision_boxes(state),
                        None if (MIN_Y..=MAX_Y).contains(&by) => &[[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]],
                        None => &[],
                    };
                    let origin = [f64::from(bx), f64::from(by), f64::from(bz)];
                    let moving = if with_moving {
                        self.moving_shapes(block)
                    } else {
                        [None, None]
                    };
                    let shapes =
                        std::iter::once((boxes, origin)).chain(moving.into_iter().flatten());
                    for (b, origin) in shapes.flat_map(|(s, at)| s.iter().map(move |b| (b, at))) {
                        let lo = [0, 1, 2].map(|i| origin[i] + f64::from(b[i]));
                        let hi = [0, 1, 2].map(|i| origin[i] + f64::from(b[i + 3]));
                        // It must be beside the mob on the other two axes...
                        let beside = (0..3)
                            .filter(|&i| i != axis)
                            .all(|i| min[i] < hi[i] - eps && max[i] > lo[i] + eps);
                        if !beside {
                            continue;
                        }
                        // ...and ahead of it on this one.
                        if delta > 0.0 && lo[axis] >= max[axis] - eps {
                            allowed = allowed.min(lo[axis] - max[axis]);
                        } else if delta < 0.0 && hi[axis] <= min[axis] + eps {
                            allowed = allowed.max(hi[axis] - min[axis]);
                        }
                    }
                }
            }
        }
        if delta > 0.0 {
            allowed.max(0.0)
        } else {
            allowed.min(0.0)
        }
    }

    /// Whether a mob of `kind` at `pos` would be inside a block.
    pub(super) fn mob_fits(&self, kind: MobKind, pos: [f64; 3]) -> bool {
        let (width, height) = kind.size();
        self.box_fits(width, height, pos)
    }

    /// Whether a body of that size standing at `pos` touches no block.
    pub(super) fn box_fits(&self, width: f64, height: f64, pos: [f64; 3]) -> bool {
        let half = width / 2.0;
        let eps = 1e-7;
        let min = [pos[0] - half, pos[1], pos[2] - half];
        let max = [pos[0] + half, pos[1] + height, pos[2] + half];
        for bx in (min[0] + eps).floor() as i32..=(max[0] - eps).floor() as i32 {
            for by in (min[1] + eps).floor() as i32 - 1..=(max[1] - eps).floor() as i32 {
                for bz in (min[2] + eps).floor() as i32..=(max[2] - eps).floor() as i32 {
                    let Some(state) = self.loaded_state(BlockPos::new(bx, by, bz)) else {
                        return false;
                    };
                    let origin = [f64::from(bx), f64::from(by), f64::from(bz)];
                    let inside = collision_boxes(state).iter().any(|b| {
                        (0..3).all(|i| {
                            min[i] < origin[i] + f64::from(b[i + 3]) - eps
                                && max[i] > origin[i] + f64::from(b[i]) + eps
                        })
                    });
                    if inside {
                        return false;
                    }
                }
            }
        }
        true
    }

    pub(super) fn loaded_state(&self, pos: BlockPos) -> Option<u16> {
        if !(MIN_Y..=MAX_Y).contains(&pos.y) {
            return Some(block::AIR);
        }
        let chunk = self.chunks.get(&pos.chunk())?;
        Some(chunk.get((pos.x & 15) as usize, pos.y, (pos.z & 15) as usize))
    }

    /// Sounds, eggs and grass eating; and dying from a fall.
    fn animal_chores(&mut self, id: i32, mob: &mut Mob) {
        if mob.health <= 0.0 {
            self.kill_mob(id, mob);
            return;
        }
        mob.ambient += 1;
        if self.rng.below(1000) < mob.ambient.max(0) as u32 {
            mob.ambient = -80;
            if !super::parrots::imitate(self, mob) && !super::foxes::ambient(self, mob) {
                let sound = format!("minecraft:entity.{}.ambient", super::kin::sound_name(mob));
                self.mob_sound(mob, &sound);
            }
        }
        match mob.kind {
            MobKind::Chicken if !super::jockeys::chicken_jockey(mob) => {
                mob.egg_ticks = mob.egg_ticks.saturating_sub(1);
                if mob.egg_ticks == 0 {
                    mob.egg_ticks = 6000 + self.rng.below(6000);
                    if let Some(egg) = ItemInfo::id_of(super::farm_animals::egg_of(mob)) {
                        self.scatter_item(mob.pos, Stack::new(egg, 1));
                    }
                    self.mob_sound(mob, "minecraft:entity.chicken.egg");
                }
            }
            MobKind::Sheep if mob.sheared && mob.on_ground && self.rng.below(1000) == 0 => {
                let ground = BlockPos::new(
                    mob.pos[0].floor() as i32,
                    mob.pos[1].floor() as i32 - 1,
                    mob.pos[2].floor() as i32,
                );
                if self.loaded_state(ground) == Some(block::GRASS_BLOCK) {
                    self.set_block_updating(ground, block::DIRT);
                    mob.sheared = false;
                    self.send_to_viewers(mob, entity_event(id, ENTITY_EVENT_EAT_GRASS));
                    self.send_to_viewers(mob, mob.wool_data(id));
                    self.game_event(
                        super::vibrations::Event::Eat,
                        mob.pos,
                        super::vibrations::Cause::mob(id),
                    );
                }
            }
            _ => {}
        }
    }

    fn mob_sound(&mut self, mob: &Mob, name: &str) {
        let pitch = 0.8 + self.rng.f64() as f32 * 0.4;
        self.play_sound_at(name, mob.pos, 1.0, pitch, None);
    }

    pub(super) fn send_to_viewers(&mut self, mob: &Mob, packet: Writer) {
        let frame = frame(packet);
        for id in &mob.viewers {
            self.deliver_to(*id, &frame);
        }
    }

    /// Shows mobs to players who have their chunk loaded, hides them from players who
    /// do not, and sends everyone watching the moves of the last tick.
    fn track_mobs(&mut self) {
        // Like vanilla, each mob is brought up to date every third tick (spread over the
        // ticks by entity ID): a third of the traffic, and of this work.
        let ids: Vec<i32> = self
            .mobs
            .keys()
            .copied()
            .filter(|&id| {
                (self.tick + u64::from(id.unsigned_abs())).is_multiple_of(MOB_UPDATE_TICKS)
            })
            .collect();
        for id in ids {
            let mut mob = self.mobs.take(id).expect("listed");
            let chunk = mob.chunk();
            let sees = |(_, p): &(&i32, &Player)| p.loaded.contains(&chunk);
            let seen = self.players.iter().filter(sees);
            let same = seen.clone().count() == mob.viewers.len()
                && seen.clone().all(|(pid, _)| mob.viewers.contains(pid));
            if !same {
                let watching = seen.map(|(&pid, _)| pid).collect();
                self.seen_by(id, &mut mob, watching);
            }

            let delta = [0, 1, 2].map(|i| ((mob.pos[i] - mob.sent_pos[i]) * 4096.0).round());
            let angles = (angle(mob.yaw), angle(mob.head_yaw));
            let moved = delta.iter().any(|&d| d != 0.0);
            if mob.viewers.is_empty() {
                // Nobody is told, but what they would know by now counts later.
                if delta.iter().any(|d| d.abs() > f64::from(i16::MAX)) {
                    mob.sent_pos = mob.pos;
                } else {
                    for (sent, d) in mob.sent_pos.iter_mut().zip(delta) {
                        *sent += d / 4096.0;
                    }
                }
                mob.sent_angles = angles;
                self.mobs.put(id, mob);
                continue;
            }
            if moved {
                let packet = if delta.iter().all(|d| d.abs() <= f64::from(i16::MAX)) {
                    for (sent, d) in mob.sent_pos.iter_mut().zip(delta) {
                        *sent += d / 4096.0;
                    }
                    Writer::packet(clientbound::MOVE_ENTITY_POS_ROT)
                        .varint(id)
                        .varint(i32::from(mob.on_ground)) // on the ground; no steps
                        .i16(delta[0] as i16)
                        .i16(delta[1] as i16)
                        .i16(delta[2] as i16)
                        .u8(angles.0)
                        .u8(0)
                } else {
                    mob.sent_pos = mob.pos;
                    Writer::packet(clientbound::ENTITY_POSITION_SYNC)
                        .varint(id)
                        .varint(0) // a linear path
                        .f64(mob.pos[0])
                        .f64(mob.pos[1])
                        .f64(mob.pos[2])
                        .f32(mob.yaw)
                        .f32(0.0)
                        .bool(mob.on_ground)
                };
                self.send_to_viewers(&mob, packet);
            } else if angles.0 != mob.sent_angles.0 {
                self.send_to_viewers(
                    &mob,
                    Writer::packet(clientbound::MOVE_ENTITY_ROT)
                        .varint(id)
                        .bool(mob.on_ground)
                        .u8(angles.0)
                        .u8(0),
                );
            }
            if angles.1 != mob.sent_angles.1 {
                self.send_to_viewers(
                    &mob,
                    Writer::packet(clientbound::ROTATE_HEAD)
                        .varint(id)
                        .u8(angles.1),
                );
            }
            mob.sent_angles = angles;
            self.mobs.put(id, mob);
        }
    }

    /// Shows a mob to the players who see it now and did not, and takes it away from those
    /// who did and do not any more.
    fn seen_by(&mut self, id: i32, mob: &mut Mob, watching: HashSet<i32>) {
        for &pid in watching.difference(&mob.viewers) {
            for packet in mob.spawn_packets(id) {
                self.send(pid, packet);
            }
            if let Some(packet) = super::jockeys::seated_packet(self, mob) {
                self.send(pid, packet);
            }
            for packet in self.held_links(id) {
                self.send(pid, packet);
            }
        }
        for &pid in mob.viewers.difference(&watching) {
            self.send(pid, items::remove_entity(id));
        }
        mob.viewers = watching;
    }

    /// Whether a mob belongs to an entity type tag (`minecraft:undead`, ...).
    pub(super) fn mob_tagged(&self, id: i32, tag: &str) -> bool {
        let Some(mob) = self.mobs.get(&id) else {
            return false;
        };
        let name = mob.kind.name();
        let Some(kind) = entity_type::NAMES.iter().position(|n| *n == name) else {
            return false;
        };
        levitas_registry::TagRegistry::get("minecraft:entity_type")
            .is_some_and(|t| t.members(tag).contains(&(kind as i64)))
    }

    /// Hurts a mob: it flinches, is knocked back along `away` (a horizontal unit
    /// vector), and panics or, for a monster hit by a player, hunts them. A mob still
    /// recovering from a hit only takes what a harder hit adds. Returns whether the hit
    /// did anything.
    pub(super) fn hit_mob(
        &mut self,
        target: i32,
        damage: f32,
        by_player: Option<i32>,
        away: [f64; 2],
        damage_type: &str,
    ) -> bool {
        let Some(mut mob) = self.mobs.remove(&target) else {
            return false;
        };
        // Endermen dodge what is thrown or shot at them.
        if mob.kind == MobKind::Enderman
            && matches!(
                damage_type,
                "minecraft:arrow" | "minecraft:thrown" | "minecraft:fireball"
            )
        {
            let at = mob.pos;
            self.teleport_enderman(&mut mob, at, 32.0);
            self.mobs.insert(target, mob);
            return false;
        }
        let struck_for = damage;
        let damage =
            super::kin::damage_taken(self, target, &mut mob, damage, damage_type, by_player);
        if damage <= 0.0 {
            self.mobs.insert(target, mob);
            return false;
        }
        let mut damage = super::shulkers::through_shell(&mob, damage);
        let past = super::equipment::after_armor(&mob, damage, damage_type);
        damage = match by_player {
            Some(by)
                if matches!(
                    damage_type,
                    "minecraft:mace_smash" | "minecraft:player_attack"
                ) =>
            {
                self.breached(by, damage, past)
            }
            _ => past,
        };
        let resistance = mob.effect_level(levitas_registry::mob_effect::RESISTANCE);
        if resistance > 0 {
            damage *= (1.0 - 0.2 * resistance as f32).max(0.0);
        }
        if mob.effect_level(levitas_registry::mob_effect::FIRE_RESISTANCE) > 0
            && matches!(
                damage_type,
                "minecraft:in_fire" | "minecraft:on_fire" | "minecraft:lava"
            )
        {
            damage = 0.0;
        }
        let dealt = if damage_type == "minecraft:magic" {
            damage
        } else if mob.hurt_ticks > 0 {
            damage - mob.last_damage
        } else {
            damage
        };
        if dealt <= 0.0 || mob.dying.is_some() {
            self.mobs.insert(target, mob);
            return false;
        }
        if mob.hurt_ticks == 0 {
            mob.last_damage = damage;
        }
        mob.hurt_ticks = HURT_TICKS;
        // Wolf armour takes the hit for its wearer (`wolf_armor.rs`).
        let past = self.wolf_armor_absorbs(&mut mob, dealt, damage_type);
        let absorbed = past < dealt;
        mob.health -= past;
        if mob.health > 0.0 {
            self.shulker_hurt(target, &mut mob, damage_type);
            self.piglin_hurt(target, &mut mob, by_player.is_some());
        }
        super::kin::hurt(self, target, &mut mob, by_player);
        let anger_piglins = by_player.filter(|_| mob.kind == MobKind::ZombifiedPiglin);
        let kind_of_hit = mob.kind;
        if let (Some(attacker), MobKind::Enderman) = (by_player, mob.kind) {
            mob.anger = mob.anger.max(ENDERMAN_ANGER);
            mob.hunting = Some(attacker);
        }
        if let Some(attacker) = by_player {
            mob.killed_by_player = true;
            mob.hit_by = Some((attacker, self.tick));
            mob.looting = self
                .players
                .get(&attacker)
                .map_or(Enchantments::NONE, |p| p.inventory.held(p.held).enchants);
            if mob.kind.is_monster() {
                mob.hunting = Some(attacker);
                mob.grudge = None;
            }
        }
        if mob.kind == MobKind::IronGolem {
            // Golems fight back instead of fleeing, and do not get knocked back.
            if let Some(attacker) = by_player {
                World::golem_hit_by(&mut mob, attacker);
            }
        } else {
            if !mob.kind.is_monster() && mob.kind != MobKind::Wolf {
                mob.panic = PANIC_TICKS;
                mob.target = None;
                mob.ai.scared(away, true);
            }
            // Wardens are not knocked back at all.
            if mob.kind != MobKind::Warden {
                mob.knockback[0] = mob.knockback[0] / 2.0 + away[0] * KNOCKBACK;
                mob.knockback[1] = mob.knockback[1] / 2.0 + away[1] * KNOCKBACK;
                if mob.on_ground {
                    mob.vel[1] = (mob.vel[1] / 2.0 + KNOCKBACK).min(KNOCKBACK);
                }
            }
        }
        let kind = SyncedRegistry::get("minecraft:damage_type")
            .and_then(|r| r.id_of(damage_type))
            .unwrap_or(0);
        let cause = by_player.map_or(0, |p| p + 1);
        self.send_to_viewers(
            &mob,
            Writer::packet(clientbound::DAMAGE_EVENT)
                .varint(target)
                .varint(kind)
                .varint(cause)
                .varint(cause)
                .bool(false),
        );
        if mob.kind != MobKind::Warden {
            self.game_event(
                super::vibrations::Event::EntityDamage,
                mob.pos,
                super::vibrations::Cause::mob(target),
            );
        }
        if mob.health <= 0.0 {
            super::foxes::totem(self, target, &mut mob, damage_type);
        }
        let killed = mob.health <= 0.0 && mob.dying.is_none();
        // What advancements may ask, before death takes its gear and effects.
        let told = by_player.and_then(|attacker| {
            let awaited = killed || self.awaits(attacker, "minecraft:player_hurt_entity");
            awaited.then(|| {
                (
                    Subject::mob(target, &mob),
                    self.harm(damage_type, Some(attacker), struck_for, dealt),
                )
            })
        });
        if mob.health <= 0.0 {
            // A mob that strikes does so in its own turn.
            let acting = self.acting.filter(|_| damage_type.contains("mob_attack"));
            let source = by_player.or(acting.map(|a| a.id));
            self.blow = Some((damage_type.to_owned(), source));
            self.kill_mob(target, &mut mob);
        } else if !absorbed {
            let sound = format!("minecraft:entity.{}.hurt", super::kin::sound_name(&mob));
            self.mob_sound(&mob, &sound);
        }
        let at = mob.pos;
        let kind = mob.kind.entity_type();
        let raid_of_killed = mob.raid_id;
        self.mobs.insert(target, mob);
        if let (Some(attacker), Some(raid)) = (by_player.filter(|_| killed), raid_of_killed) {
            if let Some(r) = self.raids.get_mut(&raid) {
                r.raider_killers.insert(attacker);
            }
        }
        if let (Some(attacker), Some((victim, harm))) = (by_player, told) {
            self.hurt_entity(attacker, &victim, &harm);
            if killed {
                self.killed_mob(attacker, victim, harm);
                super::axolotls::helped(self, attacker, target);
            }
        }
        if let Some(attacker) = anger_piglins {
            self.anger_piglins(at, attacker);
        }
        if let Some(attacker) = by_player.filter(|_| super::piglins::is_piglin(kind_of_hit)) {
            self.piglins_angered_at(at, attacker);
        }
        if let Some(attacker) = by_player.filter(|_| kind_of_hit == MobKind::Bee) {
            self.anger_bees(at, attacker);
        }
        if let Some(attacker) = by_player.filter(|_| !killed) {
            self.rally_wolves(attacker, target);
            if kind == entity_type::WOLF {
                self.wolf_hurt_by(target, attacker);
            }
        }
        true
    }

    /// Hitting a zombified piglin angers every one around it at the attacker, for 20
    /// to 39 seconds.
    fn anger_piglins(&mut self, at: [f64; 3], attacker: i32) {
        let ids: Vec<i32> = self
            .mobs
            .of([MobKind::ZombifiedPiglin])
            .filter(|(_, m)| {
                m.kind == MobKind::ZombifiedPiglin
                    && m.alive()
                    && (m.pos[0] - at[0]).hypot(m.pos[2] - at[2]) <= PIGLIN_ALERT_RANGE
            })
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            let anger = 400 + self.rng.below(380);
            if let Some(m) = self.mobs.get_mut(&id) {
                m.anger = anger;
                m.hunting = Some(attacker);
            }
        }
    }

    pub(super) fn kill_mob(&mut self, id: i32, mob: &mut Mob) {
        let blow = self.blow.take();
        if mob.dying.is_some() {
            return;
        }
        // What its loot table may ask, before death takes its gear and what it rides.
        let mut asked = None;
        if crate::rules::bool("mob_drops") {
            let mut victim = Subject::mob(id, mob);
            victim.vehicle = mob
                .vehicle
                .and_then(|v| Some(Box::new(Subject::mob(v, self.mobs.get(&v)?))));
            let harm = blow.map(|(kind, source)| self.harm(&kind, source, 0.0, 0.0));
            asked = Some((victim, harm));
        }
        // Its riders fall off (a horse, a camel, a happy ghast).
        for p in self.players.values_mut() {
            if p.riding == Some(id) {
                p.riding = None;
            }
        }
        mob.dying = Some(0);
        mob.health = 0.0;
        if mob.kind != MobKind::Warden {
            self.game_event(
                super::vibrations::Event::EntityDie,
                mob.pos,
                super::vibrations::Cause::mob(id),
            );
        }
        mob.effects.clear();
        self.send_to_viewers(mob, entity_event(id, ENTITY_EVENT_MOB_DEATH));
        // A big magma cube breaks into two to four smaller ones.
        if mob.kind.family() == MobKind::MagmaCube && mob.slime_size > 1 {
            let size = mob.slime_size / 2;
            for _ in 0..2 + self.rng.below(3) {
                let offset = |rng: &mut Rng| (rng.f64() - 0.5) * f64::from(size) * 0.5;
                let at = [
                    mob.pos[0] + offset(&mut self.rng),
                    mob.pos[1] + 0.5,
                    mob.pos[2] + offset(&mut self.rng),
                ];
                let mut small = Mob::new(mob.kind, at, &mut self.rng);
                small.slime_size = size;
                small.health = f32::from(size * size);
                self.mobs.insert(next_entity_id(), small);
            }
        }
        let sound = format!("minecraft:entity.{}.death", super::kin::sound_name(mob));
        self.mob_sound(mob, &sound);
        let (by_player, looting) = (
            mob.killed_by_player,
            mob.looting.level_of("minecraft:looting"),
        );
        super::jockeys::killed(self, id, mob, by_player);
        super::equipment::killed(self, mob, by_player, looting);
        // A horse's saddle, armour and chest (with what is in it), a llama's carpet.
        super::horse_gear::killed(self, mob);
        self.wolf_armor_dropped(mob);
        if mob.kind == MobKind::Fox {
            super::foxes::killed(self, mob);
        }
        if mob.kind == MobKind::SulfurCube {
            super::sulfur_cubes::killed(self, mob);
        }
        super::piglins::killed(self, id, mob, by_player);
        // Baby animals drop nothing; baby zombies and zoglins do, baby hoglins give
        // only experience.
        if mob.age < 0 && !(super::jockeys::zombie_kin(mob.kind) || mob.kind == MobKind::Zoglin) {
            if mob.kind == MobKind::Hoglin
                && mob.killed_by_player
                && crate::rules::bool("mob_drops")
            {
                self.mob_xp(mob.pos, mob.kind);
            }
            return;
        }
        let drops_loot = crate::rules::bool("mob_drops");
        if mob.is_patrol_leader && drops_loot {
            // Pillagers have theirs in their loot table.
            let bottle = ItemInfo::id_of("minecraft:ominous_bottle");
            if let Some(bottle) = bottle.filter(|_| mob.kind != MobKind::Pillager) {
                self.scatter_item(mob.pos, Stack::new(bottle, 1));
            }
            if super::equipment::wears_banner(mob) {
                self.scatter_item(mob.pos, super::equipment::ominous_banner());
            }
        }
        if let Some((victim, harm)) = &asked {
            let harm = harm.as_ref();
            let asked = super::conditions::Asked {
                this: Some(victim),
                attacker: harm.and_then(|h| h.source.as_ref()),
                direct_attacker: harm.and_then(|h| h.direct.as_ref()),
                origin: Some(mob.pos),
                harm,
                dice: std::cell::Cell::new(self.rng.next_u64()),
                ..Default::default()
            };
            let mut rng = Rng::new(self.rng.next_u64());
            let mut ctx = LootContext {
                state: block::AIR,
                tool: 0,
                rng: &mut rng,
                enchants: mob.looting,
                entity: EntityProps {
                    judge: Some(&|c| self.passes(c, &asked)),
                    ..mob.loot_props()
                },
            };
            let mut drops = self.loot.entity_drops(mob.kind.name(), &mut ctx);
            if self.head_due {
                let heads = self.loot.give("minecraft:charged_creeper/root", &mut ctx);
                self.head_due = heads.is_empty();
                drops.extend(heads);
            }
            for stack in drops {
                self.scatter_item(mob.pos, stack);
            }
        }
        if mob.killed_by_player && drops_loot {
            self.mob_xp(mob.pos, mob.kind);
        }
        if let Some(raid_id) = mob.raid_id {
            self.raider_killed(raid_id, id);
        }
    }

    /// A player uses an item on a mob: shears on a sheep, a bucket on a cow.
    pub(super) fn use_on_mob(&mut self, id: i32, target: i32, hand: i32) {
        const TRIGGER: &str = "minecraft:player_interacted_with_entity";
        if !self.awaits(id, TRIGGER) {
            return self.use_held_on_mob(id, target, hand);
        }
        let held = |w: &World| {
            let p = w.players.get(&id)?;
            Some(p.inventory.slots[p.hand_slot(hand)])
        };
        let before = (held(self), self.subject(target));
        self.use_held_on_mob(id, target, hand);
        let after = (held(self), self.subject(target));
        let (Some(item), Some(mob)) = &before else {
            return;
        };
        // It did something if the item was used up or the mob is not what it was.
        let changed = before.0 != after.0 || after.1.as_ref().is_none_or(|m| m.nbt != mob.nbt);
        if changed {
            let mob = after.1.unwrap_or_else(|| mob.clone());
            self.interacted_with(id, mob, *item);
        }
    }

    fn use_held_on_mob(&mut self, id: i32, target: i32, hand: i32) {
        let Some(p) = self.players.get(&id) else {
            return;
        };
        let Some(mob) = self.mobs.get(&target) else {
            return;
        };
        if !p.alive || mob.dying.is_some() || !within_reach(p, mob) {
            return;
        }
        let slot = p.hand_slot(hand);
        let held = p.inventory.slots[slot].info().map_or("", |i| i.name);
        super::natural_spawning::player_used(self, target);
        super::camels::touched(self, target);
        if self.use_lead_on_mob(id, target, slot) {
            return;
        }
        let Some(mob) = self.mobs.get(&target) else {
            return;
        };
        if held == "minecraft:name_tag" {
            self.name_mob(id, target, slot);
            return;
        }
        if held.ends_with("_spawn_egg") {
            self.egg_on_mob(id, target, slot);
            return;
        }
        if matches!(mob.kind, MobKind::Wolf | MobKind::Cat | MobKind::Ocelot) {
            self.use_on_wolf(id, target, slot, held);
            return;
        }
        if mob.kind == MobKind::Villager || mob.kind == MobKind::WanderingTrader {
            self.open_trading(id, target);
            return;
        }
        if mob.kind == MobKind::ZombieVillager {
            if held == "minecraft:golden_apple" {
                self.cure_zombie_villager(id, target, slot);
            }
            return;
        }
        if mob.kind == MobKind::IronGolem {
            if held == "minecraft:iron_ingot" {
                self.repair_golem(id, target, slot);
            }
            return;
        }
        let kind = mob.kind;
        if held == "minecraft:water_bucket" && self.scoop_mob(id, target, slot) {
            return;
        }
        if kind == MobKind::Parrot {
            self.use_on_parrot(id, target, slot, held);
            return;
        }
        if super::kin::use_on(self, id, target, slot, held) {
            return;
        }
        let Some(mob) = self.mobs.get(&target) else {
            return;
        };
        if super::horses::is_horse(mob.kind) {
            self.use_on_horse(id, target, slot, held);
            return;
        }
        if mob.kind == MobKind::Piglin && held == "minecraft:gold_ingot" {
            self.give_piglin_gold(id, target, slot);
            return;
        }
        if super::breeding::is_food(mob.kind, held) {
            self.feed_animal(id, target, slot);
            return;
        }
        match (mob.kind, held) {
            (MobKind::Sheep, "minecraft:shears") if !mob.sheared => {
                self.shear_sheep(id, target, slot);
            }
            (MobKind::Bogged, "minecraft:shears") if !mob.sheared => {
                self.shear_bogged(id, target, slot);
            }
            (MobKind::SnowGolem, "minecraft:shears") => {
                self.shear_snow_golem(id, target, slot);
            }
            (MobKind::Mooshroom, "minecraft:shears") if mob.age >= 0 => {
                self.shear_mooshroom(id, target, slot);
            }
            (MobKind::Mooshroom, "minecraft:bowl") if mob.age >= 0 => {
                let pos = mob.pos;
                self.play_sound_at("minecraft:entity.mooshroom.milk", pos, 1.0, 1.0, None);
                self.exchange_held(id, slot, "minecraft:mushroom_stew");
            }
            (MobKind::Cow | MobKind::Mooshroom, "minecraft:bucket") if mob.age >= 0 => {
                let pos = mob.pos;
                self.play_sound_at("minecraft:entity.cow.milk", pos, 1.0, 1.0, None);
                self.exchange_held(id, slot, "minecraft:milk_bucket");
                super::vibrations::milked(self, id, pos);
            }
            _ => {}
        }
    }

    /// Shears a sheep (`id` 0: a dispenser does): one to three of its wool drop.
    pub(super) fn shear_sheep(&mut self, id: i32, target: i32, slot: usize) {
        let Some(mut mob) = self.mobs.remove(&target) else {
            return;
        };
        mob.sheared = true;
        let wool = format!("minecraft:{}_wool", COLORS[usize::from(mob.color)]);
        let count = 1 + self.rng.below(3) as i32;
        if let Some(item) = ItemInfo::id_of(&wool) {
            self.scatter_item(mob.pos, Stack::new(item, count));
        }
        self.mob_sound(&mob, "minecraft:entity.sheep.shear");
        super::vibrations::sheared(self, id, mob.pos);
        self.send_to_viewers(&mob, mob.wool_data(target));
        self.mobs.insert(target, mob);
        if self.players.get(&id).is_some_and(|p| p.survival()) {
            self.damage_item(id, slot, 1, ENTITY_EVENT_MAINHAND_BREAK);
        }
    }

    /// Shears a bogged: its two mushrooms, each red or brown, drop, and do not grow back.
    pub(super) fn shear_bogged(&mut self, id: i32, target: i32, slot: usize) {
        let Some(mut mob) = self.mobs.remove(&target) else {
            return;
        };
        mob.sheared = true;
        for _ in 0..2 {
            let mushroom =
                ["minecraft:brown_mushroom", "minecraft:red_mushroom"][self.rng.below(2) as usize];
            if let Some(item) = ItemInfo::id_of(mushroom) {
                let at = [mob.pos[0], mob.pos[1] + 1.0, mob.pos[2]];
                self.scatter_item(at, Stack::new(item, 1));
            }
        }
        self.mob_sound(&mob, "minecraft:entity.bogged.shear");
        super::vibrations::sheared(self, id, mob.pos);
        self.send_to_viewers(&mob, bogged_data(target));
        self.mobs.insert(target, mob);
        if self.players.get(&id).is_some_and(|p| p.survival()) {
            self.damage_item(id, slot, 1, ENTITY_EVENT_MAINHAND_BREAK);
        }
    }

    /// Shears a mooshroom: it turns into a cow and drops five mushrooms of its colour.
    pub(super) fn shear_mooshroom(&mut self, id: i32, target: i32, slot: usize) {
        let Some(old) = self.mobs.remove(&target) else {
            return;
        };
        let mushroom = if old.variant == 1 {
            "minecraft:brown_mushroom"
        } else {
            "minecraft:red_mushroom"
        };
        let mut cow = Mob::new(MobKind::Cow, old.pos, &mut self.rng);
        cow.uuid = old.uuid;
        cow.name = old.name;
        cow.yaw = old.yaw;
        cow.head_yaw = old.head_yaw;
        cow.health = old.health.min(cow.health);
        cow.viewers = old.viewers;
        self.send_to_viewers(&cow, items::remove_entity(target));
        for p in cow.spawn_packets(target) {
            self.send_to_viewers(&cow, p);
        }
        self.play_sound_at("minecraft:entity.mooshroom.shear", cow.pos, 1.0, 1.0, None);
        super::vibrations::sheared(self, id, cow.pos);
        if let Some(item) = ItemInfo::id_of(mushroom) {
            self.scatter_item(
                [cow.pos[0], cow.pos[1] + 1.0, cow.pos[2]],
                Stack::new(item, 5),
            );
        }
        self.mobs.insert(target, cow);
        if self.players.get(&id).is_some_and(|p| p.survival()) {
            self.damage_item(id, slot, 1, ENTITY_EVENT_MAINHAND_BREAK);
        }
    }

    /// Feeds a golden apple to a weakened zombie villager to begin curing it back to a villager.
    pub(super) fn cure_zombie_villager(&mut self, id: i32, target: i32, slot: usize) -> bool {
        let (pos, viewers) = {
            let Some(mob) = self.mobs.get_mut(&target) else {
                return false;
            };
            if mob.kind != MobKind::ZombieVillager
                || mob.converting.is_some()
                || mob.effect_level(levitas_registry::mob_effect::WEAKNESS) == 0
            {
                return false;
            }
            mob.converting = Some(3600);
            mob.helped_by = Some(id);
            (mob.pos, mob.viewers.clone())
        };
        let p = self.players.get_mut(&id).expect("checked");
        if p.survival() {
            p.inventory.take(slot, 1);
            let update = p.inventory.set_slot_packet(slot);
            self.send(id, update);
        }
        let frame = frame(super::villagers::zombie_villager_converting_packet(
            target, true,
        ));
        for vid in viewers {
            self.deliver_to(vid, &frame);
        }
        self.play_sound_at("minecraft:entity.zombie_villager.cure", pos, 1.0, 1.0, None);
        self.add_mob_effect(
            target,
            levitas_registry::Effect {
                id: levitas_registry::mob_effect::STRENGTH,
                amplifier: 0,
                duration: 3600,
            },
        );
        true
    }

    /// Handles wandering trader day/night potion drinking and despawn timers.
    pub(super) fn tick_wandering_trader(&mut self, id: i32, mob: &mut Mob) {
        if let Some(ref mut timer) = mob.despawn_timer {
            *timer = timer.saturating_sub(1);
        }
        let time = self.day_time.rem_euclid(24_000);
        let night = (12000..24000).contains(&time);
        let is_invis = mob.effect_level(levitas_registry::mob_effect::INVISIBILITY) > 0;
        if night && !is_invis {
            self.play_sound_at(
                "minecraft:entity.wandering_trader.drink_potion",
                mob.pos,
                1.0,
                1.0,
                None,
            );
            let effect = super::effects::ActiveEffect {
                id: levitas_registry::mob_effect::INVISIBILITY,
                amplifier: 0,
                duration: 12000,
            };
            mob.effects.push(effect);
            self.send_to_viewers(mob, super::effects::update_packet(id, &effect));
            // Clients hide an entity by its invisible flag, not the effect.
            self.send_to_viewers(mob, invisible_data(id, true));
            self.play_sound_at(
                "minecraft:entity.wandering_trader.disappeared",
                mob.pos,
                1.0,
                1.0,
                None,
            );
        } else if !night && is_invis {
            self.play_sound_at(
                "minecraft:entity.wandering_trader.drink_milk",
                mob.pos,
                1.0,
                1.0,
                None,
            );
            mob.effects
                .retain(|e| e.id != levitas_registry::mob_effect::INVISIBILITY);
            self.send_to_viewers(
                mob,
                super::effects::remove_packet(id, levitas_registry::mob_effect::INVISIBILITY),
            );
            self.send_to_viewers(mob, invisible_data(id, false));
            self.play_sound_at(
                "minecraft:entity.wandering_trader.reappeared",
                mob.pos,
                1.0,
                1.0,
                None,
            );
        }
    }

    /// Handles trader llama behavior: follows wandering trader and defends from hostiles.
    pub(super) fn tick_trader_llama(&mut self, _id: i32, mob: &mut Mob) {
        mob.attack_cooldown = mob.attack_cooldown.saturating_sub(1);
        // It goes just before its trader does, or some time after losing it, unless
        // someone tamed it, took it on a lead (`leads.rs`) or rides it.
        let trader = mob.leader.and_then(|l| self.mobs.get(&l));
        if trader.is_none() {
            mob.leader = None;
        }
        let kept = mob.owner.is_some()
            || mob.persistent
            || self.llama_led_away(mob)
            || mob.horse.as_ref().is_some_and(|h| h.rider.is_some());
        mob.despawn_timer = match trader.and_then(|t| t.despawn_timer) {
            Some(left) => Some(left.saturating_sub(1)),
            None if kept => mob.despawn_timer,
            None => Some(
                mob.despawn_timer
                    .unwrap_or(TRADER_LLAMA_STAYS)
                    .saturating_sub(1),
            ),
        };
        if let Some(leader_id) = mob.leader {
            if let Some(leader_pos) = self.mobs.get(&leader_id).map(|m| m.pos) {
                let d = (leader_pos[0] - mob.pos[0]).hypot(leader_pos[2] - mob.pos[2]);
                if (4.0..32.0).contains(&d) {
                    let goal = BlockPos::new(
                        leader_pos[0].floor() as i32,
                        leader_pos[1].floor() as i32,
                        leader_pos[2].floor() as i32,
                    );
                    self.follow_path(mob, goal);
                }
            }
        }
        // Spitting at threats is in llamas.rs.
    }

    /// Mobs and dropped items in a chunk being saved or unloaded, in the vanilla entity
    /// chunk form.
    pub(super) fn mob_chunk_nbt(&self, cx: i32, cz: i32) -> Compound {
        let mut entities: Vec<Tag> = self
            .mobs
            .in_chunk((cx, cz))
            .filter(|(_, m)| {
                m.dying.is_none() && m.chunk() == (cx, cz) && !super::jockeys::carried(self, m)
            })
            .map(|(&id, m)| self.crossing.saved(id, super::jockeys::to_nbt(self, m)))
            .collect();
        entities.extend(
            self.items
                .iter()
                .filter(|(_, i)| i.chunk() == (cx, cz))
                .map(|(&id, i)| self.crossing.saved(id, i.to_nbt())),
        );
        entities.extend(
            self.boats
                .iter()
                .filter(|(_, b)| b.chunk() == (cx, cz))
                .map(|(&id, b)| self.crossing.saved(id, super::vehicles::boat_nbt(self, b))),
        );
        entities.extend(
            self.carts
                .iter()
                .filter(|(_, c)| c.chunk() == (cx, cz))
                .map(|(&id, c)| self.crossing.saved(id, super::vehicles::cart_nbt(self, c))),
        );
        entities.extend(
            self.hanging
                .values()
                .filter(|h| h.chunk() == (cx, cz))
                .map(|h| Tag::Compound(h.to_nbt())),
        );
        entities.extend(
            self.armor_stands
                .iter()
                .filter(|(_, s)| s.chunk() == (cx, cz))
                .map(|(&id, s)| self.crossing.saved(id, s.to_nbt())),
        );
        entities.extend(self.saved_extras(cx, cz).into_iter().map(Tag::Compound));
        if let Some(kept) = self.kept_entities.get(&(cx, cz)) {
            entities.extend(kept.iter().cloned().map(Tag::Compound));
        }
        Compound::new()
            .with("DataVersion", DATA_VERSION)
            .with("Position", vec![cx, cz])
            .with("Entities", entities)
    }

    /// Saves the mobs and items of every loaded chunk that has (or had) any.
    pub(super) fn save_mobs(&mut self) {
        let chunks = self.list_mob_chunks();
        for &(x, z) in &chunks {
            self.save_mob_chunk(x, z);
        }
        self.mob_chunks = chunks.into_iter().collect();
        // Tests open the world again right away.
        #[cfg(test)]
        self.entity_storage.flush();
    }

    /// The loaded chunks that have mobs or items, or had some when they were last saved.
    pub(super) fn list_mob_chunks(&self) -> Vec<(i32, i32)> {
        let now: HashSet<(i32, i32)> = self
            .mobs
            .values()
            .map(Mob::chunk)
            .chain(self.items.values().map(items::ItemEntity::chunk))
            .chain(self.boats.values().map(super::boats::Boat::chunk))
            .chain(self.carts.values().map(super::minecarts::Cart::chunk))
            .chain(self.hanging.values().map(super::hanging::Hanging::chunk))
            .chain(
                self.armor_stands
                    .values()
                    .map(super::armor_stands::ArmorStand::chunk),
            )
            .chain(self.extra_chunks())
            .collect();
        now.union(&self.mob_chunks)
            .copied()
            .filter(|c| self.chunks.contains_key(c))
            .collect()
    }

    pub(super) fn save_mob_chunk(&mut self, x: i32, z: i32) {
        if self.unreadable_entities.contains(&(x, z)) {
            return; // the original on disk stays as it was
        }
        let nbt = self.mob_chunk_nbt(x, z);
        self.entity_storage.write_later(x, z, nbt);
        self.read_again((x, z));
    }

    /// The mobs that ride something, which go along with it.
    pub(super) fn riding_mobs(&self) -> Vec<i32> {
        let riding = |m: &Mob| m.vehicle.is_some() || super::jockeys::mount_of(m).is_some();
        let all = self.mobs.iter().filter(|(_, m)| riding(m));
        all.map(|(&id, _)| id).collect()
    }

    #[cfg(test)]
    pub(super) fn unload_mobs(&mut self, x: i32, z: i32) {
        self.unload_entities((x, z), &self.riding_mobs());
    }

    /// Saves and removes the mobs and other entities of a chunk that is being unloaded,
    /// with the IDs of those [`World::riding_mobs`].
    pub(super) fn unload_entities(&mut self, (x, z): (i32, i32), riding: &[i32]) {
        let had_mobs = self.mob_chunks.remove(&(x, z));
        let here = self.mobs.in_chunk((x, z)).map(|(&id, _)| id);
        let mut ids: Vec<i32> = here.chain(riding.iter().copied()).collect();
        ids.sort_unstable();
        ids.dedup();
        ids.retain(|id| {
            let mob = self.mobs.get(id);
            mob.is_some_and(|m| super::jockeys::save_chunk(self, m) == (x, z))
        });
        let item_ids: Vec<i32> = self
            .items
            .iter()
            .filter(|(_, i)| i.chunk() == (x, z))
            .map(|(&id, _)| id)
            .collect();
        // Boats with a rider go along with them.
        let boat_ids: Vec<i32> = self
            .boats
            .iter()
            .filter(|(_, b)| b.chunk() == (x, z) && b.rider.is_none())
            .map(|(&id, _)| id)
            .collect();
        let cart_ids: Vec<i32> = self
            .carts
            .iter()
            .filter(|(_, c)| c.chunk() == (x, z) && c.rider.is_none())
            .map(|(&id, _)| id)
            .collect();
        let hanging_ids: Vec<i32> = self
            .hanging
            .iter()
            .filter(|(_, h)| h.chunk() == (x, z))
            .map(|(&id, _)| id)
            .collect();
        let stand_ids: Vec<i32> = self
            .armor_stands
            .iter()
            .filter(|(_, s)| s.chunk() == (x, z))
            .map(|(&id, _)| id)
            .collect();
        let has_extras = !self.saved_extras(x, z).is_empty();
        if ids.is_empty()
            && !has_extras
            && item_ids.is_empty()
            && boat_ids.is_empty()
            && cart_ids.is_empty()
            && hanging_ids.is_empty()
            && stand_ids.is_empty()
            && !had_mobs
        {
            self.kept_entities.remove(&(x, z));
            self.unreadable_entities.remove(&(x, z));
            return;
        }
        self.save_mob_chunk(x, z);
        self.kept_entities.remove(&(x, z));
        self.unreadable_entities.remove(&(x, z));
        self.unload_extras(x, z);
        for id in ids {
            self.raider_unloaded(id);
            let mut mob = self.mobs.remove(&id).expect("listed");
            self.send_to_viewers(&mob, items::remove_entity(id));
            super::kin::removed(self, &mut mob);
        }
        for id in item_ids {
            self.items.remove(&id);
            self.broadcast(items::remove_entity(id), None);
        }
        for id in boat_ids {
            self.boats.remove(&id);
            self.broadcast(items::remove_entity(id), None);
        }
        for id in cart_ids {
            self.carts.remove(&id);
            self.broadcast(items::remove_entity(id), None);
        }
        for id in hanging_ids {
            self.hanging.remove(&id);
            self.broadcast(items::remove_entity(id), None);
        }
        for id in stand_ids {
            self.armor_stands.remove(&id);
            self.broadcast(items::remove_entity(id), None);
        }
    }

    /// Brings back the mobs saved with a chunk that was just loaded.
    pub(super) fn load_mobs(&mut self, x: i32, z: i32) {
        let read = self.entity_storage.read(x, z);
        self.keep_mobs((x, z), read);
    }

    /// The same from what was read already.
    pub(super) fn keep_mobs(
        &mut self,
        (x, z): (i32, i32),
        read: std::io::Result<Option<Compound>>,
    ) {
        let nbt = match read {
            Ok(Some(nbt)) => nbt,
            Ok(None) => return,
            Err(e) => {
                error!("the mobs of chunk {x},{z} are unreadable and will not be saved over: {e}");
                self.unreadable_entities.insert((x, z));
                return;
            }
        };
        for entity in nbt.list("Entities").unwrap_or_default() {
            let Some(entity) = entity.as_compound() else {
                continue;
            };
            self.load_entity(entity, (x, z));
        }
    }
}

fn feet(pos: [f64; 3]) -> BlockPos {
    BlockPos::new(
        pos[0].floor() as i32,
        pos[1].floor() as i32,
        pos[2].floor() as i32,
    )
}

/// The yaw (degrees, Minecraft's convention) that faces from `from` towards `to`.
/// Entity data showing a mob's custom name: index 2, an optional text component.
/// The entity flags with only `invisible` (0x20) set or clear.
fn invisible_data(id: i32, invisible: bool) -> Writer {
    const DATA_FLAGS: u8 = 0;
    const INVISIBLE: u8 = 0x20;
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_FLAGS)
        .varint(SERIALIZER_BYTE)
        .u8(if invisible { INVISIBLE } else { 0 })
        .u8(0xFF)
}

/// Entity data of a bogged whose mushrooms were shorn off.
fn bogged_data(id: i32) -> Writer {
    const DATA_SHEARED: u8 = 16;
    const SERIALIZER_BOOLEAN: i32 = 8;
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_SHEARED)
        .varint(SERIALIZER_BOOLEAN)
        .bool(true)
        .u8(0xFF)
}

fn name_data(id: i32, name: &str) -> Writer {
    const DATA_CUSTOM_NAME: u8 = 2;
    const SERIALIZER_OPTIONAL_COMPONENT: i32 = 6;
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_CUSTOM_NAME)
        .varint(SERIALIZER_OPTIONAL_COMPONENT)
        .bool(true)
        .component(&crate::names::shown(name))
        .u8(0xFF)
}

impl World {
    /// A named name tag used on a mob gives it the name, and is used up.
    fn name_mob(&mut self, id: i32, target: i32, slot: usize) {
        let Some(p) = self.players.get(&id) else {
            return;
        };
        let tag = p.inventory.slots[slot];
        let survival = p.survival();
        let Some(name) = tag.name else {
            return; // an unnamed tag does nothing
        };
        let Some(mob) = self.mobs.get_mut(&target) else {
            return;
        };
        mob.name = Some(name);
        let mob = self.mobs.remove(&target).expect("checked above");
        self.send_to_viewers(&mob, name_data(target, name));
        self.mobs.insert(target, mob);
        if survival {
            let p = self.players.get_mut(&id).expect("checked above");
            p.inventory.take(slot, 1);
            let update = p.inventory.set_slot_packet(slot);
            self.send(id, update);
        }
    }
}

fn cat_variant_registry() -> Option<&'static SyncedRegistry> {
    SyncedRegistry::get("minecraft:cat_variant")
}

fn cat_variants() -> u32 {
    cat_variant_registry().map_or(0, |r| r.entries.len() as u32)
}

fn cat_variant_name(id: u8) -> Option<&'static str> {
    cat_variant_registry()?
        .entries
        .get(usize::from(id))
        .copied()
}

fn cat_variant_id(name: &str) -> Option<u8> {
    cat_variant_registry()?.id_of(name).map(|i| i as u8)
}

fn wolf_variant_registry() -> Option<&'static SyncedRegistry> {
    SyncedRegistry::get("minecraft:wolf_variant")
}

fn wolf_variant_name(id: u8) -> Option<&'static str> {
    wolf_variant_registry()?
        .entries
        .get(usize::from(id))
        .copied()
}

fn wolf_variant_id(name: &str) -> Option<u8> {
    wolf_variant_registry()?.id_of(name).map(|i| i as u8)
}

/// The wolf a biome grows, as 26.3's wolf variants' spawn conditions say: woods in
/// forests, ashen in snowy taigas, rusty in jungles, and so on; pale anywhere else.
pub(super) fn wolf_variant_for(biome: &str) -> u8 {
    let in_tag = |tag: &str| {
        let Some(id) = SyncedRegistry::get("minecraft:worldgen/biome").and_then(|r| r.id_of(biome))
        else {
            return false;
        };
        levitas_registry::TagRegistry::get("minecraft:worldgen/biome")
            .is_some_and(|t| t.members(tag).contains(&(id as i64)))
    };
    let name = match biome {
        "minecraft:snowy_taiga" => "minecraft:ashen",
        "minecraft:old_growth_pine_taiga" => "minecraft:black",
        "minecraft:old_growth_spruce_taiga" => "minecraft:chestnut",
        "minecraft:grove" => "minecraft:snowy",
        "minecraft:forest" => "minecraft:woods",
        _ if in_tag("minecraft:is_jungle") => "minecraft:rusty",
        _ if in_tag("minecraft:is_savanna") => "minecraft:spotted",
        _ if in_tag("minecraft:is_badlands") => "minecraft:striped",
        _ => "minecraft:pale",
    };
    wolf_variant_id(name).unwrap_or(0)
}

pub(super) fn yaw_towards(from: [f64; 3], to: [f64; 3]) -> f32 {
    let (dx, dz) = (to[0] - from[0], to[2] - from[2]);
    (-dx.atan2(dz)).to_degrees() as f32
}

fn within_reach(p: &Player, mob: &Mob) -> bool {
    let (eye, _, _) = p.eye_ray();
    let height = mob.size().1;
    let centre = [mob.pos[0], mob.pos[1] + height / 2.0, mob.pos[2]];
    let d: f64 = (0..3).map(|i| (eye[i] - centre[i]).powi(2)).sum();
    let id = levitas_registry::attribute::ENTITY_INTERACTION_RANGE;
    d.sqrt() <= p.attribute(id, REACH)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flat world (grass on top at y = -61, standing height -60) with the chunks
    /// around the origin loaded.
    fn flat_world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-mobs-{}-{}",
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
        for cx in -1..=1 {
            for cz in -1..=1 {
                world.chunk(cx, cz);
            }
        }
        world
    }

    fn wall(world: &mut World, x: i32, heights: std::ops::Range<i32>) {
        for z in -3..=3 {
            for y in heights.clone() {
                world.set_block(BlockPos::new(x, y, z), block::STONE);
            }
        }
    }

    #[test]
    fn wide_mobs_stay_on_the_floor_of_a_narrow_gap() {
        let mut world = flat_world();
        // A 1-wide gap between two 2-high walls; a spider is 1.4 wide.
        wall(&mut world, 0, -60..-58);
        wall(&mut world, 2, -60..-58);
        let mut spider = Mob::new(MobKind::Spider, [1.5, -60.0, 0.5], &mut world.rng);
        for _ in 0..40 {
            world.step(&mut spider);
            assert!(spider.pos[1] < -59.9, "lifted to y {}", spider.pos[1]);
        }
    }

    #[test]
    fn spiders_climb_walls() {
        let mut world = flat_world();
        // A wall 4 blocks high between the spider and where it wants to go.
        wall(&mut world, 3, -60..-56);
        let mut spider = Mob::new(MobKind::Spider, [1.5, -60.0, 0.5], &mut world.rng);
        let mut highest = spider.pos[1];
        for _ in 0..200 {
            spider.target = Some(([8.5, 0.5], 20));
            world.step(&mut spider);
            highest = highest.max(spider.pos[1]);
        }
        assert!(highest >= -56.0, "climbed only to y {highest}");
        assert!(spider.pos[0] > 4.0, "still at x {}", spider.pos[0]);
    }

    #[test]
    fn walkers_hop_up_one_block_steps() {
        let mut world = flat_world();
        wall(&mut world, 3, -60..-59);
        let mut cow = Mob::new(MobKind::Cow, [1.5, -60.0, 0.5], &mut world.rng);
        for _ in 0..100 {
            cow.target = Some(([8.5, 0.5], 20));
            world.step(&mut cow);
        }
        assert!(
            cow.pos[0] > 4.0,
            "a cow should hop a 1-block step, at x {}",
            cow.pos[0]
        );
    }
}

#[cfg(test)]
mod path_tests {
    use super::*;

    fn flat_world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-path-{}-{}",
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
        for cx in -2..=2 {
            for cz in -2..=2 {
                world.chunk(cx, cz);
            }
        }
        world
    }

    #[test]
    fn zombies_walk_around_walls_too_high_to_jump() {
        let mut world = flat_world();
        // A wall three blocks high and seven wide between the zombie and its goal.
        for z in -3..=3 {
            for y in -60..-57 {
                world.set_block(BlockPos::new(3, y, z), block::STONE);
            }
        }
        let goal = BlockPos::new(6, -60, 0);
        let path = world
            .find_path(BlockPos::new(1, -60, 0), goal, 2)
            .expect("a way around");
        assert_eq!(path.last(), Some(&goal));
        assert!(path.iter().all(|p| p.x != 3 || p.z.abs() > 3), "{path:?}");

        let mut zombie = Mob::new(MobKind::Zombie, [1.5, -60.0, 0.5], &mut world.rng);
        for _ in 0..400 {
            world.follow_path(&mut zombie, goal);
            world.step(&mut zombie);
        }
        assert!(zombie.pos[0] > 5.0, "stuck at {:?}", zombie.pos);
    }

    #[test]
    fn knockback_carries_a_walking_mob_back() {
        let mut world = flat_world();
        // A zombie walking towards +x is hit back towards -x, once softly and once with
        // knockback II.
        let distance = |strength: f64, world: &mut World| {
            let mut zombie = Mob::new(MobKind::Zombie, [0.5, -60.0, 0.5], &mut world.rng);
            zombie.on_ground = true;
            zombie.target = Some(([20.0, 0.5], 200));
            zombie.knockback = [-strength, 0.0];
            zombie.vel[1] = KNOCKBACK;
            let lowest = (0..20)
                .map(|_| {
                    world.step(&mut zombie);
                    zombie.pos[0]
                })
                .fold(f64::MAX, f64::min);
            0.5 - lowest
        };
        let plain = distance(0.4, &mut world);
        let strong = distance(1.4, &mut world);
        assert!(plain > 0.5, "a plain hit still pushes: {plain}");
        assert!(
            strong > plain * 2.0,
            "knockback II pushes further: {strong} vs {plain}"
        );
    }

    #[test]
    fn paths_climb_steps_and_drop_down() {
        let mut world = flat_world();
        // A one-block step up, then a two-block drop into a pit.
        for z in -3..=3 {
            world.set_block(BlockPos::new(3, -60, z), block::STONE);
            world.set_block(BlockPos::new(4, -61, z), block::AIR);
            world.set_block(BlockPos::new(4, -62, z), block::AIR);
        }
        let goal = BlockPos::new(4, -62, 0);
        let path = world
            .find_path(BlockPos::new(1, -60, 0), goal, 2)
            .expect("a way");
        assert!(path.contains(&BlockPos::new(3, -59, 0)), "{path:?}");
        assert_eq!(path.last(), Some(&goal));
    }

    #[test]
    fn hitting_a_zombified_piglin_angers_its_group() {
        let mut world = flat_world();
        let player = next_entity_id();
        let profile = crate::connection::Profile {
            name: "Alice".to_owned(),
            uuid: 1,
            properties: Vec::new(),
        };
        let (out, _frames) = mpsc::channel(1000);
        world
            .players
            .insert(player, Player::new(profile, out, [0.5, -60.0, 0.5]));
        let near = next_entity_id();
        let far = next_entity_id();
        let hit = next_entity_id();
        for (id, x) in [(hit, 3.0), (near, 8.0), (far, 60.0)] {
            let m = Mob::new(MobKind::ZombifiedPiglin, [x, -60.0, 0.5], &mut world.rng);
            world.mobs.insert(id, m);
        }
        // Left alone, they leave the player alone.
        let mut m = world.mobs.remove(&hit).unwrap();
        world.hunt(hit, &mut m);
        assert_eq!(m.hunting, None);
        world.mobs.insert(hit, m);

        world.hit_mob(
            hit,
            1.0,
            Some(player),
            [1.0, 0.0],
            "minecraft:player_attack",
        );
        assert_eq!(world.mobs[&hit].hunting, Some(player));
        assert_eq!(world.mobs[&near].hunting, Some(player));
        assert_eq!(world.mobs[&far].hunting, None);
    }

    #[test]
    fn squid_and_fish_swim_inside_the_water_and_dry_out_on_land() {
        let mut world = flat_world();
        // A pool of water, 10 x 6 x 10, walled by stone, above the flat ground.
        for x in 0..10 {
            for y in -58..-52 {
                for z in 0..10 {
                    let wall = x == 0 || x == 9 || z == 0 || z == 9;
                    world.set_block(
                        BlockPos::new(x, y, z),
                        if wall { block::STONE } else { block::WATER },
                    );
                }
            }
        }
        for kind in [MobKind::Squid, MobKind::Cod, MobKind::Salmon] {
            assert!(kind.swims());
            let mut mob = Mob::new(kind, [4.5, -56.0, 4.5], &mut world.rng);
            for _ in 0..600 {
                world.swim_mob(&mut mob);
                assert!(
                    world.in_water(mob.pos),
                    "{kind:?} left the water at {:?}",
                    mob.pos
                );
            }
        }
        let mut fish = Mob::new(MobKind::Cod, [4.5, -40.0, 4.5], &mut world.rng);
        assert!(!world.in_water(fish.pos));
        let id = next_entity_id();
        world.tick = 20;
        world.hurt_mob(id, &mut fish, 1.0, "minecraft:dry_out");
        assert_eq!(fish.health, 2.0);
    }

    #[test]
    fn vanilla_zombie_villagers_and_traders_load_as_saved() {
        let mut world = flat_world();
        let base = |id: &str| {
            Compound::new().with("id", id).with(
                "Pos",
                vec![Tag::Double(0.5), Tag::Double(-60.0), Tag::Double(0.5)],
            )
        };
        // Vanilla writes -1 for a zombie villager no one is curing.
        let zv = Mob::read(
            &base("minecraft:zombie_villager").with("ConversionTime", -1i32),
            &mut world.rng,
        )
        .unwrap();
        assert!(zv.converting.is_none());
        let curing = Mob::read(
            &base("minecraft:zombie_villager").with("ConversionTime", 300i32),
            &mut world.rng,
        )
        .unwrap();
        assert_eq!(curing.converting, Some(300));
        // A summoned wandering trader (0) never despawns.
        let trader = Mob::read(
            &base("minecraft:wandering_trader").with("DespawnDelay", 0i32),
            &mut world.rng,
        )
        .unwrap();
        assert!(trader.despawn_timer.is_none());
    }

    #[test]
    fn entities_levitas_does_not_know_are_saved_back() {
        let mut world = flat_world();
        let horse = Compound::new()
            .with("id", "minecraft:mannequin")
            .with(
                "Pos",
                vec![Tag::Double(2.5), Tag::Double(-60.0), Tag::Double(2.5)],
            )
            .with("Tame", 1i8);
        let cow = Compound::new()
            .with("id", "minecraft:cow")
            .with(
                "Pos",
                vec![Tag::Double(3.5), Tag::Double(-60.0), Tag::Double(3.5)],
            )
            .with("Health", 10.0f32);
        let nbt = Compound::new()
            .with("DataVersion", DATA_VERSION)
            .with("Position", vec![0, 0])
            .with("Entities", vec![Tag::Compound(horse), Tag::Compound(cow)]);
        world.entity_storage.write(0, 0, &nbt).unwrap();
        world.load_mobs(0, 0);
        assert_eq!(world.mobs.len(), 1, "the cow is loaded");
        world.save_mob_chunk(0, 0);
        let saved = world.entity_storage.read(0, 0).unwrap().unwrap();
        let ids: Vec<&str> = saved
            .list("Entities")
            .unwrap()
            .iter()
            .filter_map(Tag::as_compound)
            .filter_map(|e| e.str("id"))
            .collect();
        assert!(ids.contains(&"minecraft:mannequin"), "{ids:?}");
        assert!(ids.contains(&"minecraft:cow"), "{ids:?}");
        // A known mob keeps the tags Levitas does not handle.
        let mut tame_horse = Compound::new()
            .with("id", "minecraft:horse")
            .with(
                "Pos",
                vec![Tag::Double(2.5), Tag::Double(-60.0), Tag::Double(2.5)],
            )
            .with("Tame", 1i8);
        tame_horse.insert("ActiveEffects", Tag::List(Vec::new()));
        let horse = Mob::from_nbt(&tame_horse, &mut world.rng).unwrap();
        let saved = horse.to_nbt();
        assert_eq!(saved.int("Tame"), Some(1));
        assert!(saved.get("ActiveEffects").is_none());
    }

    #[test]
    fn rabbits_are_small_eat_carrots_and_bolt_from_players() {
        assert_eq!(
            MobKind::from_name("minecraft:rabbit"),
            Some(MobKind::Rabbit)
        );
        assert_eq!(MobKind::Rabbit.max_health(), 3.0);
        assert!(super::super::breeding::is_food(
            MobKind::Rabbit,
            "minecraft:carrot"
        ));
        assert!(!super::super::breeding::is_food(
            MobKind::Rabbit,
            "minecraft:wheat"
        ));
        let mut world = flat_world();
        let mut rabbit = Mob::new(MobKind::Rabbit, [2.5, -60.0, 2.5], &mut world.rng);
        // Nobody about: it is not scared.
        world.think(&mut rabbit);
        assert_eq!(rabbit.panic, 0);
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let profile = crate::connection::Profile {
            uuid: 1,
            name: "Scary".to_owned(),
            properties: Vec::new(),
        };
        world
            .players
            .insert(1, Player::new(profile, tx, [4.5, -60.0, 2.5]));
        world.think(&mut rabbit);
        assert!(rabbit.panic > 0);
    }

    #[test]
    fn animals_eat_the_food_of_their_tags() {
        use super::super::breeding::is_food;
        assert!(is_food(MobKind::Mooshroom, "minecraft:wheat"));
        assert!(is_food(MobKind::Goat, "minecraft:wheat"));
        assert!(is_food(MobKind::Fox, "minecraft:sweet_berries"));
        assert!(is_food(MobKind::Panda, "minecraft:bamboo"));
        assert!(is_food(MobKind::Turtle, "minecraft:seagrass"));
        assert!(is_food(MobKind::Strider, "minecraft:warped_fungus"));
        assert!(is_food(MobKind::Hoglin, "minecraft:crimson_fungus"));
        assert!(!is_food(MobKind::Goat, "minecraft:carrot"));
        // Horses breed only once tamed.
        assert!(!is_food(MobKind::Horse, "minecraft:golden_apple"));
    }

    #[test]
    fn mooshrooms_give_stew_and_turn_into_cows_when_sheared() {
        let mut w = flat_world();
        let id = next_entity_id();
        w.mobs.insert(
            id,
            Mob::new(MobKind::Mooshroom, [2.5, -60.0, 2.5], &mut w.rng),
        );
        w.shear_mooshroom(0, id, 0);
        assert_eq!(w.mobs[&id].kind, MobKind::Cow);
        let red = ItemInfo::id_of("minecraft:red_mushroom").unwrap();
        let dropped: i32 = w
            .items
            .values()
            .filter(|i| i.stack().item == red)
            .map(|i| i.stack().count)
            .sum();
        assert_eq!(dropped, 5);
        // The brown kind is saved and loaded back.
        let mut brown = Mob::new(MobKind::Mooshroom, [2.5, -60.0, 2.5], &mut w.rng);
        brown.variant = 1;
        let back = Mob::from_nbt(&brown.to_nbt(), &mut w.rng).unwrap();
        assert_eq!(back.variant, 1);
    }

    #[test]
    fn skeleton_kin_tip_their_arrows_and_wither_skeletons_wither() {
        use levitas_registry::mob_effect;
        let effect = super::super::arrows::skeleton_arrow_effect;
        assert_eq!(effect(MobKind::Bogged).unwrap().id, mob_effect::POISON);
        assert_eq!(effect(MobKind::Parched).unwrap().id, mob_effect::WEAKNESS);
        assert_eq!(effect(MobKind::Stray).unwrap().duration, 600);
        assert!(effect(MobKind::Skeleton).is_none());
        let hit = super::super::monsters::melee_effect(
            MobKind::WitherSkeleton,
            crate::rules::Difficulty::Easy,
        );
        assert_eq!(hit.unwrap().id, mob_effect::WITHER);
        assert_eq!(MobKind::Bogged.family(), MobKind::Skeleton);
        assert!(!MobKind::Parched.burns_in_daylight() && MobKind::Bogged.burns_in_daylight());
        assert!(MobKind::WitherSkeleton.fire_immune());
        assert_eq!(MobKind::Warden.max_health(), 500.0);
        assert_eq!(MobKind::Phantom.attack_damage(), 6.0);
    }

    #[test]
    fn drowned_spawn_in_water() {
        assert_eq!(
            MobKind::Drowned.stats().unwrap().spawns_in,
            levitas_registry::SpawnPlace::InWater
        );
        assert_eq!(MobKind::Drowned.family(), MobKind::Zombie);
    }

    #[test]
    fn structures_bring_their_own_monsters() {
        let spawns = StructureSpawns::load();
        let mut rng = Rng::new(3);
        let fortress: Vec<MobKind> = (0..200)
            .filter_map(|_| spawns.pick_monster("minecraft:fortress", &mut rng))
            .map(|(k, _)| k)
            .collect();
        assert!(fortress.contains(&MobKind::WitherSkeleton));
        assert!(fortress.contains(&MobKind::Blaze));
        assert_eq!(
            spawns
                .pick_monster("minecraft:monument", &mut rng)
                .map(|p| p.0),
            Some(MobKind::Guardian)
        );
        assert_eq!(
            spawns
                .pick_monster("minecraft:swamp_hut", &mut rng)
                .map(|p| p.0),
            Some(MobKind::Witch)
        );
        assert!(spawns
            .pick_monster("minecraft:village_plains", &mut rng)
            .is_none());
    }

    #[test]
    fn structure_mobs_stay_when_no_one_is_near() {
        let mut world = flat_world();
        let mut nbt = Mob::new(MobKind::ElderGuardian, [2.5, -60.0, 2.5], &mut world.rng).to_nbt();
        nbt.insert("PersistenceRequired", true);
        let elder = Mob::from_nbt(&nbt, &mut world.rng).unwrap();
        assert!(elder.persistent);
        assert!(!world.despawns(&elder), "kept although no one is near");
        assert!(elder.to_nbt().int("PersistenceRequired") == Some(1));
    }

    #[test]
    fn the_kind_table_is_in_order_and_complete() {
        let sounds = |name: &str| levitas_registry::sound_id(name).is_some();
        for (i, row) in KINDS.iter().enumerate() {
            assert_eq!(row.0 as usize, i, "{} out of order", row.1);
            assert_eq!(MobKind::from_name(row.1), Some(row.0));
            assert!(row.0.stats().is_some(), "no stats for {}", row.1);
            let hurt = format!("minecraft:entity.{}.hurt", row.3);
            let land = format!("minecraft:entity.{}.hurt_land", row.3);
            // The creaking's hurt sound is the generic hostile one.
            let land = if row.3 == "creaking" {
                format!("minecraft:entity.{}.ambient", row.3)
            } else {
                land
            };
            assert!(sounds(&hurt) || sounds(&land), "no sound {hurt}");
        }
    }

    #[test]
    fn husks_strays_cave_spiders_and_slimes_are_their_own_mobs() {
        use crate::rules::Difficulty;
        for (name, kind) in [
            ("minecraft:husk", MobKind::Husk),
            ("minecraft:stray", MobKind::Stray),
            ("minecraft:cave_spider", MobKind::CaveSpider),
            ("minecraft:slime", MobKind::Slime),
        ] {
            assert_eq!(MobKind::from_name(name), Some(kind));
            assert_eq!(kind.name(), name);
            assert!(kind.is_monster());
            assert_eq!(
                entity_type::NAMES[kind.entity_type() as usize],
                name,
                "{name}"
            );
        }
        // Husks are zombies the sun leaves alone; strays burn like skeletons.
        assert!(MobKind::Zombie.burns_in_daylight() && !MobKind::Husk.burns_in_daylight());
        assert!(MobKind::Stray.burns_in_daylight());
        assert!(MobKind::Husk.is_undead() && MobKind::Stray.is_undead());
        assert!(!MobKind::CaveSpider.is_undead());
        assert_eq!(MobKind::CaveSpider.max_health(), 12.0);
        assert_eq!(MobKind::CaveSpider.size(), (0.7, 0.5));
        assert_eq!(MobKind::Husk.attack_damage(), 3.0);
        // The hit that comes with the damage.
        let effect = |k, d| super::super::monsters::melee_effect(k, d).map(|e| (e.id, e.duration));
        use levitas_registry::mob_effect::{HUNGER, POISON};
        assert_eq!(
            effect(MobKind::Husk, Difficulty::Normal),
            Some((HUNGER, 280))
        );
        assert_eq!(effect(MobKind::Husk, Difficulty::Hard), Some((HUNGER, 420)));
        assert_eq!(effect(MobKind::CaveSpider, Difficulty::Easy), None);
        assert_eq!(
            effect(MobKind::CaveSpider, Difficulty::Normal),
            Some((POISON, 140))
        );
        assert_eq!(
            effect(MobKind::CaveSpider, Difficulty::Hard),
            Some((POISON, 300))
        );
        assert_eq!(effect(MobKind::Zombie, Difficulty::Hard), None);
    }

    #[test]
    fn slimes_grow_hit_and_split_by_size() {
        let mut world = flat_world();
        let mut slime = Mob::new(MobKind::Slime, [0.5, -60.0, 0.5], &mut world.rng);
        // Sizes are 1, 2 and 4; a slime's health is its size squared, its blow its size,
        // and the smallest does none.
        for (size, health, damage) in [(1, 1.0, 0.0), (2, 4.0, 2.0), (4, 16.0, 4.0)] {
            slime.slime_size = size;
            slime.health = health;
            assert_eq!(slime.attack_damage(), damage, "size {size}");
            let side = 0.52 * f64::from(size);
            assert_eq!(slime.size(), (side, side));
        }
        // Saved with the size as vanilla counts it (0, 1 or 3), and read back.
        slime.slime_size = 4;
        let nbt = slime.to_nbt();
        assert_eq!(nbt.int("Size"), Some(3));
        let loaded = Mob::from_nbt(&nbt, &mut world.rng).unwrap();
        assert_eq!((loaded.kind, loaded.slime_size), (MobKind::Slime, 4));
        // A big one splits into smaller slimes, not magma cubes.
        slime.health = 16.0;
        world.kill_mob(next_entity_id(), &mut slime);
        let small: Vec<&Mob> = world.mobs.values().collect();
        assert!((2..=4).contains(&small.len()), "{}", small.len());
        assert!(small
            .iter()
            .all(|m| m.kind == MobKind::Slime && m.slime_size == 2 && m.health == 4.0));
    }

    #[test]
    fn deserts_and_snowy_lands_hold_husks_and_strays() {
        let spawns = BiomeSpawns::load();
        let mut rng = Rng::from_time();
        let mut seen = |biome: &str| {
            let mut kinds = levitas_world::hash::HashSet::default();
            for _ in 0..2000 {
                if let Some((kind, _)) = spawns.pick_monster(biome, &mut rng) {
                    kinds.insert(kind);
                }
            }
            kinds
        };
        let desert = seen("minecraft:desert");
        assert!(desert.contains(&MobKind::Husk), "{desert:?}");
        let snowy = seen("minecraft:snowy_plains");
        assert!(snowy.contains(&MobKind::Stray), "{snowy:?}");
        let swamp = seen("minecraft:swamp");
        assert!(swamp.contains(&MobKind::Slime), "{swamp:?}");
        // Husks and strays only where the sky is open.
        let world = flat_world();
        let at = BlockPos::new(0, -60, 0);
        assert!(world.sky_allows(MobKind::Husk, at));
        assert!(world.sky_allows(MobKind::Zombie, at));
    }

    #[test]
    fn big_magma_cubes_split_into_smaller_ones() {
        let mut world = flat_world();
        let mut cube = Mob::new(MobKind::MagmaCube, [0.5, -60.0, 0.5], &mut world.rng);
        cube.slime_size = 4;
        cube.health = 16.0;
        assert_eq!(cube.size(), (2.08, 2.08));
        assert_eq!(cube.attack_damage(), 6.0);
        let id = next_entity_id();
        world.kill_mob(id, &mut cube);
        let small: Vec<&Mob> = world
            .mobs
            .values()
            .filter(|m| m.kind == MobKind::MagmaCube)
            .collect();
        assert!((2..=4).contains(&small.len()), "{}", small.len());
        assert!(small.iter().all(|m| m.slime_size == 2 && m.health == 4.0));
    }

    #[test]
    fn endermen_turn_on_players_who_stare_and_dodge_arrows() {
        let mut world = flat_world();
        let player = next_entity_id();
        let profile = crate::connection::Profile {
            name: "Alice".to_owned(),
            uuid: 1,
            properties: Vec::new(),
        };
        let (out, _frames) = mpsc::channel(1000);
        let mut alice = Player::new(profile, out, [0.5, -60.0, 0.5]);
        alice.yaw = 0.0; // facing south, towards +z
        alice.pitch = -6.0;
        world.players.insert(player, alice);
        let id = next_entity_id();
        let mut enderman = Mob::new(MobKind::Enderman, [0.5, -60.0, 10.5], &mut world.rng);
        world.hunt(id, &mut enderman);
        assert_eq!(enderman.hunting, Some(player), "stared at");

        let before = enderman.pos;
        world.mobs.insert(id, enderman);
        assert!(!world.hit_mob(id, 5.0, Some(player), [0.0, 1.0], "minecraft:arrow"));
        let after = &world.mobs[&id];
        assert_eq!(after.health, 40.0, "unhurt");
        assert_ne!(after.pos, before, "gone elsewhere");
    }

    #[test]
    fn mob_effects_tick_pulse_and_expire() {
        use levitas_registry::mob_effect;
        let mut world = flat_world();
        let cow = next_entity_id();
        let mut cow_mob = Mob::new(MobKind::Cow, [0.5, -60.0, 0.5], &mut world.rng);
        cow_mob.health = 5.0;
        cow_mob.effects.push(super::super::effects::ActiveEffect {
            id: mob_effect::REGENERATION,
            amplifier: 0,
            duration: 50,
        });
        cow_mob.effects.push(super::super::effects::ActiveEffect {
            id: mob_effect::POISON,
            amplifier: 0,
            duration: 25,
        });
        world.mobs.insert(cow, cow_mob);

        let spider = next_entity_id();
        let spider_mob = Mob::new(MobKind::Spider, [2.5, -60.0, 0.5], &mut world.rng);
        world.mobs.insert(spider, spider_mob);
        world.add_mob_effect(
            spider,
            levitas_registry::Effect {
                id: mob_effect::POISON,
                duration: 100,
                amplifier: 0,
            },
        );
        // Spiders are immune to poison.
        assert!(world.mobs[&spider].effects.is_empty());

        let zombie = next_entity_id();
        let zombie_mob = Mob::new(MobKind::Zombie, [4.5, -60.0, 0.5], &mut world.rng);
        world.mobs.insert(zombie, zombie_mob);
        world.add_mob_effect(
            zombie,
            levitas_registry::Effect {
                id: mob_effect::REGENERATION,
                duration: 100,
                amplifier: 0,
            },
        );
        // Undead are immune to regeneration.
        assert!(world.mobs[&zombie].effects.is_empty());

        // Tick cow: duration 50 regeneration pulses, duration 25 poison pulses.
        let mut cow_mob = world.mobs.remove(&cow).unwrap();
        world.tick_mob_effects(cow, &mut cow_mob);
        // 5.0 + 1.0 (regen) - 1.0 (poison) = 5.0
        assert_eq!(cow_mob.health, 5.0);
        assert_eq!(cow_mob.effects[0].duration, 49);
        assert_eq!(cow_mob.effects[1].duration, 24);
        world.mobs.insert(cow, cow_mob);
    }

    #[test]
    fn mob_effects_modify_speed_damage_and_defense() {
        use levitas_registry::mob_effect;
        let mut world = flat_world();
        let mut zombie = Mob::new(MobKind::Zombie, [0.5, -60.0, 0.5], &mut world.rng);
        let base_dmg = zombie.attack_damage();
        assert_eq!(base_dmg, 3.0);

        zombie.effects.push(super::super::effects::ActiveEffect {
            id: mob_effect::STRENGTH,
            amplifier: 0,
            duration: 100,
        });
        assert_eq!(zombie.attack_damage(), 6.0); // +3

        zombie.effects.push(super::super::effects::ActiveEffect {
            id: mob_effect::WEAKNESS,
            amplifier: 0,
            duration: 100,
        });
        assert_eq!(zombie.attack_damage(), 2.0); // 6 - 4 = 2

        // Resistance: 1 level reduces damage by 20%.
        let id = next_entity_id();
        zombie.effects.push(super::super::effects::ActiveEffect {
            id: mob_effect::RESISTANCE,
            amplifier: 0,
            duration: 100,
        });
        world.mobs.insert(id, zombie);
        world.hit_mob(id, 10.0, None, [0.0, 0.0], "minecraft:generic");
        // 20.0 - (10.0 * 0.8) = 12.0
        assert_eq!(world.mobs[&id].health, 12.0);
    }

    #[test]
    fn mob_effects_survive_saving_and_loading() {
        use levitas_registry::mob_effect;
        let mut rng = Rng::new(99);
        let mut mob = Mob::new(MobKind::Creeper, [10.0, 64.0, -5.0], &mut rng);
        mob.effects.push(super::super::effects::ActiveEffect {
            id: mob_effect::SPEED,
            amplifier: 1,
            duration: 600,
        });
        let nbt = mob.to_nbt();
        let loaded = Mob::read(&nbt, &mut rng).expect("loads");
        assert_eq!(loaded.effects.len(), 1);
        assert_eq!(loaded.effects[0].id, mob_effect::SPEED);
        assert_eq!(loaded.effects[0].amplifier, 1);
        assert_eq!(loaded.effects[0].duration, 600);
    }

    #[test]
    fn zombie_villager_curing_flow() {
        use levitas_registry::mob_effect;
        let mut world = flat_world();
        let pid = next_entity_id();
        let profile = crate::connection::Profile {
            name: "Steve".to_owned(),
            uuid: 42,
            properties: Vec::new(),
        };
        let (out, _frames) = mpsc::channel(1000);
        let mut player = Player::new(profile, out, [0.0, -60.0, 0.0]);
        let gapple = ItemInfo::id_of("minecraft:golden_apple").unwrap();
        player.inventory.slots[36] = Stack::new(gapple, 1);
        world.players.insert(pid, player);

        let zid = next_entity_id();
        let zv = Mob::new(MobKind::ZombieVillager, [1.0, -60.0, 0.0], &mut world.rng);
        world.mobs.insert(zid, zv);

        // Without weakness, curing fails
        assert!(!world.cure_zombie_villager(pid, zid, 36));

        // Add weakness effect
        world
            .mobs
            .get_mut(&zid)
            .unwrap()
            .effects
            .push(super::super::effects::ActiveEffect {
                id: mob_effect::WEAKNESS,
                amplifier: 0,
                duration: 1000,
            });

        // Now curing succeeds
        assert!(world.cure_zombie_villager(pid, zid, 36));
        let zv_mob = world.mobs.get(&zid).unwrap();
        assert_eq!(zv_mob.converting, Some(3600));
        assert!(zv_mob.effects.iter().any(|e| e.id == mob_effect::STRENGTH));

        // Accelerate conversion: set timer to 1 and tick_mobs
        world.mobs.get_mut(&zid).unwrap().converting = Some(1);
        world.tick_mobs();

        // Check converted mob
        let cured = world.mobs.get(&zid).unwrap();
        assert_eq!(cured.kind, MobKind::Villager);
        assert_eq!(cured.converting, None);
        assert!(!cured.villager.as_ref().unwrap().gossips.is_empty());
    }

    #[test]
    fn zombie_converts_villager_on_kill() {
        let mut world = flat_world();
        let zid = next_entity_id();
        let mut zombie = Mob::new(MobKind::Zombie, [0.0, -60.0, 0.0], &mut world.rng);
        zombie.health = 20.0;
        zombie.attack_cooldown = 0;

        // On Normal half the villagers zombies kill turn: try until one does.
        for _ in 0..64 {
            let vid = next_entity_id();
            let mut villager = Mob::new(MobKind::Villager, [1.0, -60.0, 0.0], &mut world.rng);
            villager.health = 1.0; // One hit will kill it
            let uuid = villager.uuid;
            world.mobs.insert(vid, villager);
            zombie.attack_cooldown = 0;
            zombie.prey = None;
            world.hunt(zid, &mut zombie);
            let victim = world.mobs.remove(&vid).unwrap();
            if victim.kind == MobKind::ZombieVillager {
                // The same creature, with its trades.
                assert_eq!(victim.uuid, uuid);
                assert!(victim.villager.is_some());
                return;
            }
            assert!(!victim.alive(), "a villager that does not turn dies");
        }
        panic!("no villager ever turned");
    }

    #[test]
    fn wandering_trader_and_llama_mechanics() {
        let mut world = flat_world();
        let (tid, llamas) = world.spawn_wandering_trader([10.0, -60.0, 10.0]);
        assert_eq!(world.mobs[&tid].kind, MobKind::WanderingTrader);
        assert!(!llamas.is_empty());
        for &lid in &llamas {
            assert_eq!(world.mobs[&lid].kind, MobKind::TraderLlama);
            assert_eq!(world.mobs[&lid].leader, Some(tid));
        }

        // Night time: trader drinks invisibility potion
        world.day_time = 13000;
        let mut trader = world.mobs.remove(&tid).unwrap();
        world.tick_wandering_trader(tid, &mut trader);
        assert!(trader
            .effects
            .iter()
            .any(|e| e.id == levitas_registry::mob_effect::INVISIBILITY));

        // Day time: trader drinks milk
        world.day_time = 1000;
        world.tick_wandering_trader(tid, &mut trader);
        assert!(!trader
            .effects
            .iter()
            .any(|e| e.id == levitas_registry::mob_effect::INVISIBILITY));
        world.mobs.insert(tid, trader);
    }

    fn flat_world_with(at: [f64; 3]) -> (World, i32) {
        let mut world = flat_world();
        for cx in -2..=2 {
            for cz in -2..=2 {
                world.chunk(cx, cz);
            }
        }
        let (tx, rx) = tokio::sync::mpsc::channel(100_000);
        std::mem::forget(rx);
        let profile = crate::connection::Profile {
            uuid: 1,
            name: "Alice".to_owned(),
            properties: Vec::new(),
        };
        let id = next_entity_id();
        world.players.insert(id, Player::new(profile, tx, at));
        (world, id)
    }

    #[test]
    fn trader_llamas_are_tamed_only_without_their_trader_and_then_stay() {
        let (mut world, alice) = flat_world_with([0.5, -60.0, 0.5]);
        let (tid, llamas) = world.spawn_wandering_trader([4.5, -60.0, 4.5]);
        let lid = llamas[0];
        assert!(world.mobs[&lid].horse.is_some());
        assert!(!world.use_on_horse(alice, lid, 0, ""), "the trader has it");
        assert_eq!(world.players[&alice].riding, None);

        // It outlives a trader who is killed, for a while; then a player may ride it.
        world.mobs.remove(&tid);
        world.tick += 1;
        world.tick_mobs();
        assert!(world.mobs.contains_key(&lid));
        let left = world.mobs[&lid].despawn_timer.unwrap();
        assert!(left > 40_000, "{left}");
        assert!(world.use_on_horse(alice, lid, 0, ""));
        assert_eq!(world.players[&alice].riding, Some(lid));
        world.players.get_mut(&alice).unwrap().riding = None;

        // Untamed it leaves in the end; a tame one never does.
        for (owner, stays) in [(Some(1), true), (None, false)] {
            let m = world.mobs.get_mut(&lid).unwrap();
            m.horse.as_mut().unwrap().rider = None;
            m.owner = owner;
            m.despawn_timer = Some(3);
            for _ in 0..5 {
                world.tick += 1;
                world.tick_mobs();
            }
            assert_eq!(world.mobs.contains_key(&lid), stays);
        }
    }

    #[test]
    fn skeletons_circle_their_prey_and_back_off_from_it() {
        let (mut world, _) = flat_world_with([0.5, -60.0, 0.5]);
        world.day_time = 18_000;
        let run = |world: &mut World, z: f64| {
            let id = next_entity_id();
            let mut m = Mob::new(MobKind::Skeleton, [0.5, -60.0, z], &mut world.rng);
            m.age = 0;
            world.mobs.insert(id, m);
            // It may turn round halfway, so the farthest it got sideways counts.
            let mut aside = 0.0_f64;
            for _ in 0..30 {
                world.tick += 1;
                world.tick_mobs();
                aside = aside.max((world.mobs[&id].pos[0] - 0.5).abs());
            }
            (world.mobs.remove(&id).unwrap(), aside)
        };
        let (near, _) = run(&mut world, 3.0);
        let from = (near.pos[0] - 0.5).hypot(near.pos[2] - 0.5);
        assert!(from > 3.5, "backs off: {from}");
        let (far, aside) = run(&mut world, 8.5);
        assert!(aside > 0.8, "circles: {aside}");
        // Facing the player all the while, not where it walks.
        let facing = yaw_towards(far.pos, [0.5, -60.0, 0.5]);
        let off = (far.yaw - facing).rem_euclid(360.0);
        assert!(off < 15.0 || off > 345.0, "{off}");
    }

    #[test]
    fn monsters_wait_half_a_minute_unseen_before_leaving() {
        let (mut world, _) = flat_world_with([0.5, -60.0, 0.5]);
        let mut m = Mob::new(MobKind::Zombie, [60.5, -60.0, 0.5], &mut world.rng);
        assert!((0..8000).all(|_| !world.despawns(&m)), "just lost sight of");
        m.unseen = 601;
        assert!((0..8000).any(|_| world.despawns(&m)));
    }
}
