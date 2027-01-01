//! Game registries (packets, blocks, data-driven registries, tags) generated at build time
//! from the official data generator's output. See `tools/datagen.py`.

pub mod hash;

use std::sync::OnceLock;

use hash::HashMap;

/// A set of small numbers, such as the IDs of the blocks in a tag.
struct Bits(Box<[u64]>);

impl Bits {
    fn of(members: &[i64]) -> Self {
        let size = members.iter().max().map_or(0, |&m| m as usize / 64 + 1);
        let mut bits = vec![0; size];
        for &m in members {
            bits[m as usize / 64] |= 1 << (m % 64);
        }
        Self(bits.into())
    }

    fn has(&self, n: usize) -> bool {
        self.0.get(n / 64).is_some_and(|b| b >> (n % 64) & 1 != 0)
    }
}

/// The tags of a registry by name, for the questions asked many times a tick.
type Tags = HashMap<&'static str, Bits>;

fn tags_of(registry: &str) -> Tags {
    let tags = TagRegistry::get(registry).map_or(&[][..], |r| r.tags);
    tags.iter().map(|(n, ids)| (*n, Bits::of(ids))).collect()
}

pub struct SyncedRegistry {
    pub name: &'static str,
    pub entries: &'static [&'static str],
}

impl SyncedRegistry {
    pub fn get(name: &str) -> Option<&'static SyncedRegistry> {
        SYNCED_REGISTRIES.iter().find(|r| r.name == name)
    }

    /// Network ID of `entry`, which is its position in the list sent to the client.
    pub fn id_of(&self, entry: &str) -> Option<i32> {
        self.entries
            .iter()
            .position(|e| *e == entry)
            .map(|i| i as i32)
    }
}

pub struct TagRegistry {
    pub registry: &'static str,
    /// Tag names with their member IDs, sorted ascending.
    pub tags: &'static [(&'static str, &'static [i64])],
}

impl TagRegistry {
    pub fn get(registry: &str) -> Option<&'static TagRegistry> {
        TAGS.iter().find(|t| t.registry == registry)
    }

    /// Members of `tag`, or an empty slice if there is no such tag.
    pub fn members(&self, tag: &str) -> &'static [i64] {
        self.tags
            .iter()
            .find(|(name, _)| *name == tag)
            .map_or(&[], |(_, ids)| ids)
    }
}

/// Blocks and items renamed since the versions whose worlds Levitas opens, old name
/// first: found by comparing the 1.21.8 and 26.3 data generator reports
/// (`chain`), and in the Minecraft Wiki's history (`grass`, renamed in 1.20.3).
const RENAMED: &[(&str, &str)] = &[
    ("minecraft:chain", "minecraft:iron_chain"),
    ("minecraft:grass", "minecraft:short_grass"),
];

/// The name a block or item has now, given the name an older world saved it under.
pub fn current_name(name: &str) -> &str {
    RENAMED
        .iter()
        .find(|&&(old, _)| old == name)
        .map_or(name, |&(_, new)| new)
}

/// Face numbering used by the protocol and by [`SHAPE_STURDY`]: down, up, north, south,
/// west, east.
pub const FACE_DOWN: usize = 0;
pub const FACE_UP: usize = 1;

/// Collision boxes of a block state, as `[min_x, min_y, min_z, max_x, max_y, max_z]` in
/// block units.
pub fn collision_boxes(state: u16) -> &'static [[f32; 6]] {
    SHAPES[usize::from(STATE_SHAPE[usize::from(state)])]
}

/// Whether a block state's face (protocol numbering) is fully solid, so blocks such as
/// torches, ladders and buttons can be attached to it.
pub fn face_sturdy(state: u16, face: usize) -> bool {
    SHAPE_STURDY[usize::from(STATE_SHAPE[usize::from(state)])] & (1 << face) != 0
}

/// Whether a block state is a full, solid cube.
pub fn is_full_cube(state: u16) -> bool {
    SHAPE_STURDY[usize::from(STATE_SHAPE[usize::from(state)])] == 0b11_1111
}

/// The ID of a sound event such as `minecraft:block.wooden_door.open`.
pub fn sound_id(name: &str) -> Option<i32> {
    let i = SOUND_EVENTS.binary_search_by_key(&name, |(n, _)| n).ok()?;
    Some(SOUND_EVENTS[i].1)
}

/// Whether the block of `state` is in the block tag `tag`.
pub fn block_has_tag(state: u16, tag: &str) -> bool {
    let Some(&block) = STATE_BLOCK.get(usize::from(state)) else {
        return false;
    };
    static BLOCK_TAGS: OnceLock<Tags> = OnceLock::new();
    BLOCK_TAGS
        .get_or_init(|| tags_of("minecraft:block"))
        .get(tag)
        .is_some_and(|blocks| blocks.has(usize::from(block)))
}

/// Whether the item called `name` is in the item tag `tag`.
pub fn item_has_tag(name: &str, tag: &str) -> bool {
    let Some(item) = ItemInfo::id_of(name) else {
        return false;
    };
    static ITEM_TAGS: OnceLock<Tags> = OnceLock::new();
    ITEM_TAGS
        .get_or_init(|| tags_of("minecraft:item"))
        .get(tag)
        .is_some_and(|items| items.has(item as usize))
}

pub struct BlockInfo {
    pub name: &'static str,
    pub first_state: u16,
    pub default_state: u16,
    /// Property names with their possible values, in state ID order.
    pub properties: &'static [(&'static str, &'static [&'static str])],
    /// Mining hardness; -1 for unbreakable blocks such as bedrock.
    pub hardness: f32,
    /// Explosion resistance.
    pub resistance: f32,
    /// Light level the block gives off (0-15).
    pub light_emission: u8,
    /// How much light the block absorbs (0-15).
    pub light_filter: u8,
    /// Whether the block drops nothing unless mined with a correct tool (stone without a
    /// pickaxe, for example).
    pub requires_tool: bool,
    /// The block's base colour on maps (0 for blocks maps see through), from Pumpkin's
    /// 26.x block data; a map pixel is this times four plus a shade.
    pub map_color: u8,
}

impl BlockInfo {
    /// The block a state belongs to.
    pub fn of(state: u16) -> &'static BlockInfo {
        &BLOCKS[usize::from(STATE_BLOCK[usize::from(state)])]
    }

    /// Value of property `name` in `state`, which must be a state of this block.
    pub fn property(&self, state: u16, name: &str) -> Option<&'static str> {
        // State IDs count through property values with the last property fastest.
        let mut index = usize::from(state - self.first_state);
        for (prop, values) in self.properties.iter().rev() {
            let value = values[index % values.len()];
            if *prop == name {
                return Some(value);
            }
            index /= values.len();
        }
        None
    }

    /// The block a world saved by an older version calls `name`: by its current name if
    /// it was renamed since (see [`current_name`]).
    pub fn by_saved_name(name: &str) -> Option<&'static BlockInfo> {
        BlockInfo::by_name(current_name(name))
    }

    /// The block called `name` (e.g. `minecraft:oak_stairs`).
    pub fn by_name(name: &str) -> Option<&'static BlockInfo> {
        static STATES: OnceLock<HashMap<&'static str, u16>> = OnceLock::new();
        let states = STATES.get_or_init(|| BLOCKS_BY_NAME.iter().copied().collect());
        states.get(name).map(|&state| BlockInfo::of(state))
    }

    /// The state of this block with the given property values. Properties not listed
    /// keep their default value; unknown properties or values are ignored.
    pub fn state_with<'a>(&self, properties: impl IntoIterator<Item = (&'a str, &'a str)>) -> u16 {
        let mut state = self.default_state;
        for (name, value) in properties {
            state = self.with(state, name, value).unwrap_or(state);
        }
        state
    }

    /// Property names and values of `state`, in property order.
    pub fn properties_of(&self, state: u16) -> Vec<(&'static str, &'static str)> {
        self.properties
            .iter()
            .filter_map(|(name, _)| Some((*name, self.property(state, name)?)))
            .collect()
    }

    /// `state` with property `name` set to `value`, or `None` if the block has no such
    /// property or value.
    pub fn with(&self, state: u16, name: &str, value: &str) -> Option<u16> {
        let mut index = usize::from(state - self.first_state);
        let mut stride = 1;
        for (prop, values) in self.properties.iter().rev() {
            let current = index / stride % values.len();
            if *prop == name {
                let new = values.iter().position(|v| *v == value)?;
                index = index + new * stride - current * stride;
                return Some(self.first_state + index as u16);
            }
            stride *= values.len();
        }
        None
    }
}

#[derive(Clone)]
pub struct ItemInfo {
    pub name: &'static str,
    pub max_stack: u8,
    /// Default state of the block this item places, or air (0).
    pub block: u16,
    pub food: Option<Food>,
    /// How the item is eaten or drunk, for items that can be.
    pub consumable: Option<Consumable>,
    /// How well the item takes enchantments at an enchanting table; 0 if it cannot.
    pub enchantability: u8,
    /// What repairs the item in an anvil: an item name, or `#tag` of items.
    pub repair_with: Option<&'static str>,
    pub tool: Option<Tool>,
    /// Durability; 0 for items that do not wear out.
    pub max_damage: i32,
    /// The equipment slot the item is worn in (`head`, `chest`, `legs`, `feet`, ...).
    pub equip_slot: Option<&'static str>,
    /// Attack damage of a player holding this item (1 for a fist).
    pub attack_damage: f32,
    /// Attacks per second at full strength when holding this item (4 for a fist).
    pub attack_speed: f32,
    /// Armor points and armor toughness given while worn.
    pub armor: f32,
    pub toughness: f32,
    /// The armor trim material this item gives at a smithing table.
    pub trim_material: Option<&'static str>,
    /// The chance in percent that the item raises a composter's level (the first layer
    /// always takes); 0 for items that cannot be composted.
    pub compost: u8,
    /// How it strikes in a charge, for spears.
    pub kinetic: Option<Kinetic>,
}

/// The `minecraft:kinetic_weapon` component of a spear: its charge attack, which hurts
/// by the speed of the two meeting each other.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Kinetic {
    /// Ticks from lowering it until it strikes.
    pub delay: u32,
    /// Damage for each block a second of the relative speed (rounded down).
    pub damage_multiplier: f32,
    /// When it hurts (by the relative speed), pushes back and throws off mounts (by the
    /// attacker's own speed).
    pub damage: KineticLimit,
    pub knockback: KineticLimit,
    pub dismount: KineticLimit,
    pub sound: &'static str,
    pub hit_sound: &'static str,
    /// The sound of a jab, from `minecraft:piercing_weapon`.
    pub jab_sound: &'static str,
}

/// For how many ticks past the delay one effect of a charge lasts, and the speed in
/// blocks a second it takes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KineticLimit {
    pub ticks: u32,
    pub speed: f64,
}

impl ItemInfo {
    pub fn get(id: i32) -> Option<&'static ItemInfo> {
        usize::try_from(id).ok().and_then(|i| ITEMS.get(i))
    }

    pub fn id_of(name: &str) -> Option<i32> {
        static IDS: OnceLock<HashMap<&'static str, i32>> = OnceLock::new();
        let ids = || ITEMS.iter().zip(0..).map(|(i, id)| (i.name, id));
        IDS.get_or_init(|| ids().collect()).get(name).copied()
    }

    /// The item a world saved by an older version calls `name` (see [`current_name`]).
    pub fn id_of_saved(name: &str) -> Option<i32> {
        ItemInfo::id_of(current_name(name))
    }

    /// Whether this item, used as a tool, makes `state` drop its loot. `None` if no rule
    /// of the tool decides it.
    pub fn correct_for_drops(&self, state: u16) -> Option<bool> {
        let block = i64::from(STATE_BLOCK[usize::from(state)]);
        self.tool?
            .rules
            .iter()
            .filter(|r| r.correct_for_drops.is_some())
            .find(|r| r.blocks.binary_search(&block).is_ok())
            .and_then(|r| r.correct_for_drops)
    }

    /// How fast this item mines `state` (1 for a bare hand or a non-tool).
    pub fn mining_speed(&self, state: u16) -> f32 {
        let Some(tool) = self.tool else {
            return 1.0;
        };
        let block = i64::from(STATE_BLOCK[usize::from(state)]);
        tool.rules
            .iter()
            .filter_map(|r| Some((r, r.speed?)))
            .find(|(r, _)| r.blocks.binary_search(&block).is_ok())
            .map_or(tool.default_speed, |(_, speed)| speed)
    }
}

/// Eating or drinking an item: how long it takes, what it does, and what is left.
#[derive(Clone)]
pub struct Consumable {
    pub ticks: u32,
    pub effects: &'static [OnConsume],
    /// The item left in hand afterwards (a bowl, a bucket, a bottle).
    pub remainder: Option<&'static str>,
}

/// Something that happens on eating or drinking.
#[derive(Clone)]
pub enum OnConsume {
    /// Gives status effects, all at once with this probability.
    Apply {
        probability: f32,
        effects: &'static [Effect],
    },
    ClearAll,
    /// Removes these status effects.
    Remove(&'static [i32]),
    TeleportRandomly,
}

/// A status effect to give: its ID, ticks, and level less one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Effect {
    pub id: i32,
    pub duration: i32,
    pub amplifier: u8,
}

#[derive(Clone)]
pub struct Food {
    pub nutrition: i32,
    pub saturation: f32,
    pub can_always_eat: bool,
}

#[derive(Clone, Copy)]
pub struct Tool {
    pub rules: &'static [ToolRule],
    /// Speed on blocks no rule mentions.
    pub default_speed: f32,
    /// Durability used up per block mined.
    pub damage_per_block: i32,
}

#[derive(Clone)]
pub struct ToolRule {
    /// Block registry IDs, sorted.
    pub blocks: &'static [i64],
    pub correct_for_drops: Option<bool>,
    pub speed: Option<f32>,
}

/// A mob's base stats, from the data generator's attribute defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MobStats {
    pub health: f32,
    pub width: f64,
    pub height: f64,
    /// The `movement_speed` attribute.
    pub speed: f64,
    pub flying_speed: f64,
    pub attack: f32,
    pub follow: f64,
    pub armor: f32,
    pub knockback_resistance: f64,
    pub fire_immune: bool,
    /// Counted as an enemy (the `is_enemy` flag: monsters players hunt).
    pub enemy: bool,
    pub xp: u32,
    /// Its spawn category is a friendly one (animals, water creatures).
    pub friendly: bool,
    /// Where it spawns naturally.
    pub spawns_in: SpawnPlace,
}

/// Where a mob may spawn naturally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnPlace {
    OnGround,
    InWater,
    InLava,
    Unrestricted,
}

impl MobStats {
    /// The stats of the mob called `name` (`minecraft:zombie`).
    pub fn of(name: &str) -> Option<&'static MobStats> {
        MOB_STATS
            .binary_search_by(|(n, _)| (*n).cmp(name))
            .ok()
            .map(|i| &MOB_STATS[i].1)
    }
}

include!(concat!(env!("OUT_DIR"), "/generated.rs"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_have_their_members() {
        for (kind, has) in [
            (
                "minecraft:block",
                (|id, tag| {
                    let state = STATE_BLOCK
                        .iter()
                        .position(|&b| i64::from(b) == id)
                        .unwrap();
                    block_has_tag(state as u16, tag)
                }) as fn(i64, &str) -> bool,
            ),
            ("minecraft:item", |id, tag| {
                item_has_tag(ITEMS[id as usize].name, tag)
            }),
        ] {
            let registry = TagRegistry::get(kind).unwrap();
            let count = if kind == "minecraft:item" {
                ITEMS.len()
            } else {
                BLOCKS.len()
            };
            for tag in [
                "minecraft:leaves",
                "minecraft:logs",
                "minecraft:no_such_tag",
            ] {
                let members = registry.members(tag);
                for id in 0..count as i64 {
                    assert_eq!(has(id, tag), members.contains(&id), "{id} in {tag}");
                }
            }
        }
    }

    #[test]
    fn known_ids() {
        assert_eq!(block::AIR, 0);
        assert_eq!(packet::status::clientbound::STATUS_RESPONSE, 0);
        let biomes = SyncedRegistry::get("minecraft:worldgen/biome").unwrap();
        assert!(biomes.id_of("minecraft:plains").is_some());
        let dims = SyncedRegistry::get("minecraft:dimension_type").unwrap();
        assert!(dims.id_of("minecraft:overworld").is_some());
    }

    #[test]
    fn registries_26_3_clients_need() {
        // A vanilla 26.3 server sends these too; without them the client cannot build
        // item components (shovels reference minecraft:block_transformer/shovel).
        let transformers = SyncedRegistry::get("minecraft:block_transformer").unwrap();
        assert!(transformers.id_of("minecraft:shovel").is_some());
        assert_eq!(
            SyncedRegistry::get("minecraft:decorated_pot_pattern")
                .unwrap()
                .entries
                .len(),
            23
        );
        assert_eq!(
            SyncedRegistry::get("minecraft:worldgen/block_state_provider")
                .unwrap()
                .entries
                .len(),
            8
        );
    }

    #[test]
    fn block_properties() {
        let info = BlockInfo::of(block::GRASS_BLOCK);
        assert_eq!(info.name, "minecraft:grass_block");
        assert_eq!(info.property(block::GRASS_BLOCK, "snowy"), Some("false"));
        let wheat = BlockInfo::of(block::WHEAT);
        assert_eq!(wheat.property(wheat.first_state + 7, "age"), Some("7"));

        let furnace = BlockInfo::of(block::FURNACE);
        let lit = furnace.with(block::FURNACE, "lit", "true").unwrap();
        assert_eq!(furnace.property(lit, "lit"), Some("true"));
        assert_eq!(
            furnace.property(lit, "facing"),
            furnace.property(block::FURNACE, "facing")
        );
        assert_eq!(furnace.with(lit, "lit", "false"), Some(block::FURNACE));
        assert_eq!(furnace.with(lit, "lit", "maybe"), None);
        assert!(RECIPES_JSON.contains("minecraft:crafting_table"));

        let stairs = BlockInfo::by_name("minecraft:oak_stairs").unwrap();
        let east = stairs.state_with([("facing", "east"), ("half", "top")]);
        assert_eq!(stairs.property(east, "facing"), Some("east"));
        assert_eq!(stairs.property(east, "half"), Some("top"));
        assert_eq!(stairs.properties_of(east).len(), stairs.properties.len());
        assert!(BlockInfo::by_name("minecraft:not_a_block").is_none());
        assert_eq!(DATA_VERSION, 5023, "26.3");
        // Blocks newer than minecraft-data's tables take hardness, light and shapes from
        // Pumpkin's 26.x data, and tool needs from a related block.
        let new = |n: &str| BlockInfo::by_name(&format!("minecraft:{n}")).unwrap();
        assert_eq!(new("poplar_planks").hardness, 2.0);
        assert_eq!(new("white_wool_stairs").hardness, 0.8);
        assert_eq!(
            collision_boxes(new("white_wool_stairs").default_state),
            collision_boxes(block::OAK_STAIRS)
        );
        let concrete_slab = new("white_concrete_slab");
        assert_eq!(concrete_slab.hardness, 1.8);
        assert!(concrete_slab.requires_tool);
        assert!(!new("white_wool_slab").requires_tool);
        assert!(new("sulfur").requires_tool);
        // A straw bed is low; a shrub is not in the way; a spike is thin.
        assert_eq!(
            collision_boxes(new("straw_bed").default_state),
            &[[0.0, 0.0, 0.0, 1.0, 0.25, 1.0]]
        );
        assert!(collision_boxes(new("red_shrub").default_state).is_empty());
        assert_eq!(new("shelf_mushroom").hardness, 0.0);

        assert_eq!(BlockInfo::of(block::STONE).hardness, 1.5);
        assert_eq!(BlockInfo::of(block::BEDROCK).hardness, -1.0);
        assert_eq!(BlockInfo::of(block::GLOWSTONE).light_emission, 15);
        assert!(is_full_cube(block::STONE));
        assert!(collision_boxes(block::AIR).is_empty());
        // A bottom slab is solid underneath only; stairs facing north have a solid back.
        let slab = block::OAK_SLAB;
        assert!(face_sturdy(slab, FACE_DOWN) && !face_sturdy(slab, FACE_UP));
        let stairs = BlockInfo::by_name("minecraft:oak_stairs").unwrap();
        let north = stairs.state_with([
            ("facing", "north"),
            ("half", "bottom"),
            ("shape", "straight"),
        ]);
        assert!(
            face_sturdy(north, 2) && !face_sturdy(north, 3),
            "north face solid, south not"
        );
        assert!(sound_id("minecraft:block.wooden_door.open").is_some());
        assert_ne!(menu::GENERIC_9X3, menu::CRAFTING);
    }

    #[test]
    fn items() {
        let pickaxe = ItemInfo::get(ItemInfo::id_of("minecraft:wooden_pickaxe").unwrap()).unwrap();
        assert_eq!(pickaxe.max_stack, 1);
        assert_eq!(pickaxe.correct_for_drops(block::STONE), Some(true));
        assert_eq!(pickaxe.correct_for_drops(block::IRON_ORE), Some(false));
        assert_eq!(pickaxe.mining_speed(block::STONE), 2.0);
        assert_eq!(pickaxe.mining_speed(block::DIRT), 1.0);
        assert_eq!(pickaxe.max_damage, 59);
        let sword = ItemInfo::get(ItemInfo::id_of("minecraft:diamond_sword").unwrap()).unwrap();
        assert_eq!(sword.tool.unwrap().damage_per_block, 2);
        assert_eq!(sword.correct_for_drops(block::COBWEB), Some(true));
        let helmet = ItemInfo::get(ItemInfo::id_of("minecraft:iron_helmet").unwrap()).unwrap();
        assert_eq!(helmet.equip_slot, Some("head"));
        assert!(BlockInfo::of(block::STONE).requires_tool);
        assert!(!BlockInfo::of(block::DIRT).requires_tool);
        assert_eq!(component::DAMAGE, 3);
        let bread = ItemInfo::get(ItemInfo::id_of("minecraft:bread").unwrap()).unwrap();
        assert_eq!(bread.food.as_ref().unwrap().nutrition, 5);
        assert!(BLOCK_LOOT_JSON.contains("minecraft:cobblestone"));
    }

    #[test]
    fn replaceable_tag() {
        assert!(block_has_tag(block::AIR, "minecraft:replaceable"));
        assert!(block_has_tag(block::SHORT_GRASS, "minecraft:replaceable"));
        assert!(!block_has_tag(block::STONE, "minecraft:replaceable"));
    }

    #[test]
    fn tags_are_resolved() {
        let blocks = TAGS
            .iter()
            .find(|t| t.registry == "minecraft:block")
            .unwrap();
        let (_, logs) = blocks
            .tags
            .iter()
            .find(|(n, _)| *n == "minecraft:logs")
            .unwrap();
        assert!(!logs.is_empty());
    }
}
