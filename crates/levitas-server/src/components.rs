//! Item data components between their saved form (NBT, as in player data and commands)
//! and their network form.
//!
//! Names, fields and defaults follow the Minecraft Wiki's Data component format and its
//! subpages; the wire layouts its Java Edition protocol/Slot data page. That page trails
//! 26.3 in places: the layouts of the components it does not list yet (attack and
//! interact animations, block transformers, villager food, mob visibility, sign texts,
//! cushion colours, stacks as templates in containers, bundles, crossbows and use
//! remainders) are ported from Pumpkin's
//! `crates/pumpkin-protocol/src/codec/data_component.rs`
//! (Copyright the Pumpkin contributors, GPL-3.0).
//!
//! Each component is described by a [`Shape`] and read and written by it, both ways and
//! strictly: a value a client could not read, which would disconnect it, encodes to
//! nothing and is left out of packets (it stays on disk). So are the few components
//! whose 26.3 layout no source gives: see [`UNSENT`].

use std::cell::Cell;

use levitas_nbt::{Compound, Tag};
use levitas_protocol::{BlockPos, Reader};
use levitas_registry::{component, BlockInfo, ItemInfo, SyncedRegistry, TagRegistry};

use crate::banners::COLORS;
use crate::inventory::Stack;

/// Components whose 26.3 wire layout neither the wiki nor Pumpkin settles. Clients are
/// not told of them: they show the item's own default.
pub const UNSENT: &[&str] = &[
    // A map of sides to stacks since 26.3; both sources still show a list of items.
    "minecraft:pot_decorations",
    // References to number providers, which are not synchronized registries.
    "minecraft:compostable",
    "minecraft:cooking_fuel",
    "minecraft:brewing_fuel",
    "minecraft:provides_pottery_pattern",
    // NBT on the wiki's page, no bytes at all in Pumpkin.
    "minecraft:intangible_projectile",
    // Nothing a client shows, and values it would have to parse as a data pack does.
    "minecraft:lock",
    "minecraft:container_loot",
    "minecraft:debug_stick_state",
    "minecraft:recipes",
];

/// The most bytes one component may take on the wire. A client refuses NBT over 2 MiB,
/// and a frame has to carry a whole window.
const MAX_WIRE: usize = 128 * 1024;
/// How deep stacks may lie within stacks (bundles in shulker boxes in ...) to be sent.
const MAX_NESTING: u32 = 12;

/// How a value is saved and sent.
pub enum Shape {
    /// `{}`, and no bytes.
    Unit,
    Bool,
    /// A `VarInt` within these bounds.
    Int(i32, i32),
    /// A plain 32-bit integer: packed colours, which may be saved as three floats.
    Color,
    Float(f32, f32),
    Text,
    Str(usize),
    /// A namespaced ID, of anything.
    Id,
    Nbt,
    /// One of these names, sent as its index.
    Enum(&'static [&'static str]),
    /// An entry of a registry, sent as its ID.
    Entry(&'static str),
    /// An entry of a registry that could also be given in place: its ID plus one.
    Holder(&'static str),
    /// A sound event, by ID or name (with an optional range).
    Sound,
    /// Entries of a registry: a `#tag`, one name or a list of names.
    Set(&'static str),
    /// Values one after another behind their number, at most this many.
    List(&'static Shape, usize),
    Fields(&'static [Field]),
    /// An item stack, sent as a template (item first).
    Stack,
    Custom(Encode, Decode),
}

type Encode = fn(&Tag, &mut Vec<u8>) -> Option<()>;
type Decode = fn(&mut Reader<'_>) -> Option<Tag>;

/// One field of a compound, in wire order.
pub struct Field {
    key: &'static str,
    shape: Shape,
    absent: Absent,
}

/// What a field that is not there stands for.
enum Absent {
    /// The value makes no sense without it.
    Invalid,
    /// Sent as an optional: whether it is there comes first.
    Optional,
    Int(i32),
    Float(f32),
    Bool(bool),
    Name(&'static str),
    Empty,
    /// A compound of defaults.
    Defaults,
}

const fn f(key: &'static str, shape: Shape, absent: Absent) -> Field {
    Field { key, shape, absent }
}

const MAX_INT: i32 = i32::MAX;
const ANY_FLOAT: Shape = Shape::Float(f32::MIN, f32::MAX);
const POSITIVE: Shape = Shape::Float(0.0, f32::MAX);
const TICKS: Shape = Shape::Int(0, MAX_INT);

const RARITIES: &[&str] = &["common", "uncommon", "rare", "epic"];
const ANIMATIONS: &[&str] = &[
    "none",
    "eat",
    "drink",
    "block",
    "bow",
    "spear",
    "crossbow",
    "spyglass",
    "toot_horn",
    "brush",
    "bundle",
    "trident",
];
const SWINGS: &[&str] = &["none", "whack", "stab"];
/// Equipment slots as `equippable` numbers them.
const EQUIPMENT: &[&str] = &[
    "mainhand", "feet", "legs", "chest", "head", "offhand", "body", "saddle",
];
/// Slot groups, as attribute modifiers number them.
const SLOT_GROUPS: &[&str] = &[
    "any", "mainhand", "offhand", "hand", "feet", "legs", "chest", "head", "armor", "body",
    "saddle",
];
const OPERATIONS: &[&str] = &["add_value", "add_multiplied_base", "add_multiplied_total"];
const EXPLOSIONS: &[&str] = &["small_ball", "large_ball", "star", "creeper", "burst"];
const POST: &[&str] = &["lock", "scale"];

const FOOD: Shape = Shape::Fields(&[
    f("nutrition", TICKS, Absent::Invalid),
    f("saturation", ANY_FLOAT, Absent::Invalid),
    f("can_always_eat", Shape::Bool, Absent::Bool(false)),
]);
const CONSUME_EFFECTS: Shape =
    Shape::List(&Shape::Custom(put_consume_effect, take_consume_effect), 256);
const CONSUMABLE: Shape = Shape::Fields(&[
    f("consume_seconds", POSITIVE, Absent::Float(1.6)),
    f("animation", Shape::Enum(ANIMATIONS), Absent::Name("eat")),
    f(
        "sound",
        Shape::Sound,
        Absent::Name("minecraft:entity.generic.eat"),
    ),
    f("has_consume_particles", Shape::Bool, Absent::Bool(true)),
    f("on_consume_effects", CONSUME_EFFECTS, Absent::Empty),
]);
const TOOL_RULE: Shape = Shape::Fields(&[
    f("blocks", Shape::Set("minecraft:block"), Absent::Invalid),
    f("speed", POSITIVE, Absent::Optional),
    f("correct_for_drops", Shape::Bool, Absent::Optional),
]);
const TOOL: Shape = Shape::Fields(&[
    f("rules", Shape::List(&TOOL_RULE, 1024), Absent::Empty),
    f("default_mining_speed", ANY_FLOAT, Absent::Float(1.0)),
    f("damage_per_block", TICKS, Absent::Int(1)),
    f(
        "can_destroy_blocks_in_creative",
        Shape::Bool,
        Absent::Bool(true),
    ),
]);
const WEAPON: Shape = Shape::Fields(&[
    f("item_damage_per_attack", TICKS, Absent::Int(1)),
    f("disable_blocking_for_seconds", POSITIVE, Absent::Float(0.0)),
]);
const EQUIPPABLE: Shape = Shape::Fields(&[
    f("slot", Shape::Enum(EQUIPMENT), Absent::Invalid),
    f(
        "equip_sound",
        Shape::Sound,
        Absent::Name("minecraft:item.armor.equip_generic"),
    ),
    f("asset_id", Shape::Id, Absent::Optional),
    f("camera_overlay", Shape::Id, Absent::Optional),
    f(
        "allowed_entities",
        Shape::Set("minecraft:entity_type"),
        Absent::Optional,
    ),
    f("dispensable", Shape::Bool, Absent::Bool(true)),
    f("swappable", Shape::Bool, Absent::Bool(true)),
    f("damage_on_hurt", Shape::Bool, Absent::Bool(true)),
    f("equip_on_interact", Shape::Bool, Absent::Bool(false)),
    f("can_be_sheared", Shape::Bool, Absent::Bool(false)),
    f(
        "shearing_sound",
        Shape::Sound,
        Absent::Name("minecraft:item.shears.snip"),
    ),
]);
const DAMAGE_REDUCTION: Shape = Shape::Fields(&[
    f("horizontal_blocking_angle", POSITIVE, Absent::Float(90.0)),
    f(
        "type",
        Shape::Set("minecraft:damage_type"),
        Absent::Optional,
    ),
    f("base", ANY_FLOAT, Absent::Invalid),
    f("factor", ANY_FLOAT, Absent::Invalid),
]);
const ITEM_DAMAGE: Shape = Shape::Fields(&[
    f("threshold", POSITIVE, Absent::Float(0.0)),
    f("base", ANY_FLOAT, Absent::Float(0.0)),
    f("factor", ANY_FLOAT, Absent::Float(1.5)),
]);
const KINETIC_CONDITION: Shape = Shape::Fields(&[
    f("max_duration_ticks", TICKS, Absent::Invalid),
    f("min_speed", ANY_FLOAT, Absent::Float(0.0)),
    f("min_relative_speed", ANY_FLOAT, Absent::Float(0.0)),
]);
const SWING: Shape = Shape::Fields(&[
    f("type", Shape::Enum(SWINGS), Absent::Name("whack")),
    f("duration", TICKS, Absent::Int(6)),
]);
const EXPLOSION: Shape = Shape::Fields(&[
    f("shape", Shape::Enum(EXPLOSIONS), Absent::Invalid),
    f("colors", Shape::List(&Shape::Color, 4096), Absent::Empty),
    f(
        "fade_colors",
        Shape::List(&Shape::Color, 4096),
        Absent::Empty,
    ),
    f("has_trail", Shape::Bool, Absent::Bool(false)),
    f("has_twinkle", Shape::Bool, Absent::Bool(false)),
]);
const SIGN_TEXT: Shape = Shape::Custom(put_sign, take_sign);
const PATTERN_LAYER: Shape = Shape::Fields(&[
    f(
        "pattern",
        Shape::Holder("minecraft:banner_pattern"),
        Absent::Invalid,
    ),
    f("color", Shape::Enum(&COLORS), Absent::Invalid),
]);
const BEE: Shape = Shape::Fields(&[
    f("entity_data", ENTITY_DATA, Absent::Invalid),
    f("ticks_in_hive", TICKS, Absent::Int(0)),
    f("min_ticks_in_hive", TICKS, Absent::Int(0)),
]);
const ENTITY_DATA: Shape = Shape::Custom(put_entity_data, take_entity_data);
const STEW_EFFECT: Shape = Shape::Fields(&[
    f("id", Shape::Entry("minecraft:mob_effect"), Absent::Invalid),
    f("duration", Shape::Int(i32::MIN, MAX_INT), Absent::Int(160)),
]);
const PREDICATES: Shape = Shape::Custom(put_block_predicates, take_block_predicates);
const DYE: Shape = Shape::Enum(&COLORS);

/// A compound's shape, from its fields.
macro_rules! fields {
    ([$($field:expr),* $(,)?]) => {
        Shape::Fields(const { &[$($field),*] })
    };
}

/// The shape of a component, by name (`None` for an unknown one, or one not sent).
pub fn shape(name: &str) -> Option<Shape> {
    if UNSENT.contains(&name) {
        return None;
    }
    Some(match name.strip_prefix("minecraft:")? {
        "custom_data" | "bucket_entity_data" => Shape::Nbt,
        "map_decorations" => Shape::Custom(put_decorations, take_decorations),
        "max_stack_size" => Shape::Int(1, 99),
        "max_damage" => Shape::Int(1, MAX_INT),
        "damage" | "repair_cost" | "map_id" | "additional_trade_cost" => TICKS,
        "unbreakable" | "creative_slot_lock" | "glider" | "waxed" => Shape::Unit,
        "use_effects" => fields!([
            f("can_sprint", Shape::Bool, Absent::Bool(false)),
            f("interact_vibrations", Shape::Bool, Absent::Bool(true)),
            f(
                "speed_multiplier",
                Shape::Float(0.0, 1.0),
                Absent::Float(0.2)
            ),
        ]),
        "custom_name" | "item_name" => Shape::Text,
        "minimum_attack_charge" => Shape::Float(0.0, 1.0),
        "damage_type" => Shape::Entry("minecraft:damage_type"),
        "item_model" | "tooltip_style" | "note_block_sound" => Shape::Id,
        "lore" => Shape::List(&Shape::Text, 256),
        "rarity" => Shape::Enum(RARITIES),
        "enchantments" | "stored_enchantments" => {
            Shape::Custom(put_enchantments, take_enchantments)
        }
        "can_place_on" | "can_break" => PREDICATES,
        "attribute_modifiers" => Shape::List(&Shape::Custom(put_modifier, take_modifier), 1024),
        "custom_model_data" => fields!([
            f("floats", Shape::List(&ANY_FLOAT, 4096), Absent::Empty),
            f("flags", Shape::List(&Shape::Bool, 4096), Absent::Empty),
            f(
                "strings",
                Shape::List(&Shape::Str(32767), 4096),
                Absent::Empty
            ),
            f("colors", Shape::List(&Shape::Color, 4096), Absent::Empty),
        ]),
        "tooltip_display" => fields!([
            f("hide_tooltip", Shape::Bool, Absent::Bool(false)),
            f(
                "hidden_components",
                Shape::List(&Shape::Entry("minecraft:data_component_type"), 256),
                Absent::Empty,
            ),
        ]),
        "enchantment_glint_override" => Shape::Bool,
        "food" => FOOD,
        "consumable" => CONSUMABLE,
        "use_remainder" | "sulfur_cube_content" => Shape::Stack,
        "use_cooldown" => fields!([
            f(
                "seconds",
                Shape::Float(f32::MIN_POSITIVE, f32::MAX),
                Absent::Invalid
            ),
            f("cooldown_group", Shape::Id, Absent::Optional),
        ]),
        "damage_resistant" => fields!([f(
            "types",
            Shape::Set("minecraft:damage_type"),
            Absent::Invalid,
        )]),
        "tool" => TOOL,
        "weapon" => WEAPON,
        "attack_range" => fields!([
            f("min_reach", Shape::Float(0.0, 64.0), Absent::Float(0.0)),
            f("max_reach", Shape::Float(0.0, 64.0), Absent::Float(3.0)),
            f(
                "min_creative_reach",
                Shape::Float(0.0, 64.0),
                Absent::Float(0.0)
            ),
            f(
                "max_creative_reach",
                Shape::Float(0.0, 64.0),
                Absent::Float(5.0)
            ),
            f("hitbox_margin", Shape::Float(0.0, 1.0), Absent::Float(0.3)),
            f("mob_factor", Shape::Float(0.0, 2.0), Absent::Float(1.0)),
        ]),
        "enchantable" => fields!([f("value", Shape::Int(1, MAX_INT), Absent::Invalid)]),
        "equippable" => EQUIPPABLE,
        "repairable" => {
            fields!([f("items", Shape::Set("minecraft:item"), Absent::Invalid)])
        }
        "death_protection" => {
            fields!([f("death_effects", CONSUME_EFFECTS, Absent::Empty)])
        }
        "blocks_attacks" => fields!([
            f("block_delay_seconds", POSITIVE, Absent::Float(0.0)),
            f("disable_cooldown_scale", POSITIVE, Absent::Float(1.0)),
            f(
                "damage_reductions",
                Shape::Custom(put_reductions, take_reductions),
                Absent::Empty,
            ),
            f("item_damage", ITEM_DAMAGE, Absent::Defaults),
            f(
                "bypassed_by",
                Shape::Set("minecraft:damage_type"),
                Absent::Optional
            ),
            f("block_sound", Shape::Sound, Absent::Optional),
            f("disabled_sound", Shape::Sound, Absent::Optional),
        ]),
        "piercing_weapon" => fields!([
            f("deals_knockback", Shape::Bool, Absent::Bool(true)),
            f("dismounts", Shape::Bool, Absent::Bool(false)),
            f("sound", Shape::Sound, Absent::Optional),
            f("hit_sound", Shape::Sound, Absent::Optional),
        ]),
        "kinetic_weapon" => fields!([
            f("contact_cooldown_ticks", TICKS, Absent::Int(10)),
            f("delay_ticks", TICKS, Absent::Int(0)),
            f("dismount_conditions", KINETIC_CONDITION, Absent::Optional),
            f("knockback_conditions", KINETIC_CONDITION, Absent::Optional),
            f("damage_conditions", KINETIC_CONDITION, Absent::Optional),
            f("forward_movement", ANY_FLOAT, Absent::Float(0.0)),
            f("damage_multiplier", ANY_FLOAT, Absent::Float(1.0)),
            f("sound", Shape::Sound, Absent::Optional),
            f("hit_sound", Shape::Sound, Absent::Optional),
        ]),
        "attack_animation" | "interact_animation" => SWING,
        "block_transformer" => Shape::Entry("minecraft:block_transformer"),
        "villager_food" => {
            fields!([f("nutrition", Shape::Int(1, MAX_INT), Absent::Invalid)])
        }
        "dye"
        | "base_color"
        | "wolf/collar"
        | "tropical_fish/base_color"
        | "tropical_fish/pattern_color"
        | "cat/collar"
        | "sheep/color"
        | "shulker/color"
        | "cushion/color" => DYE,
        "dyed_color" => Shape::Color,
        "map_post_processing" => Shape::Custom(put_post, take_post),
        "charged_projectiles" => Shape::List(&Shape::Stack, 1024),
        "bundle_contents" => Shape::List(&Shape::Stack, 1024),
        "potion_contents" => Shape::Custom(put_potion, take_potion),
        "potion_duration_scale" => POSITIVE,
        "suspicious_stew_effects" => Shape::List(&STEW_EFFECT, 1024),
        "writable_book_content" => fields!([f(
            "pages",
            Shape::List(&Shape::Custom(put_page, take_page), 100),
            Absent::Empty,
        )]),
        "written_book_content" => Shape::Custom(put_written, take_written),
        "trim" => fields!([
            f(
                "material",
                Shape::Holder("minecraft:trim_material"),
                Absent::Invalid
            ),
            f(
                "pattern",
                Shape::Holder("minecraft:trim_pattern"),
                Absent::Invalid
            ),
        ]),
        "entity_data" => ENTITY_DATA,
        "block_entity_data" => Shape::Custom(put_block_entity_data, take_block_entity_data),
        "instrument" => Shape::Holder("minecraft:instrument"),
        "provides_trim_material" => Shape::Holder("minecraft:trim_material"),
        "ominous_bottle_amplifier" => Shape::Int(0, 4),
        "jukebox_playable" => Shape::Holder("minecraft:jukebox_song"),
        "provides_banner_patterns" => Shape::Set("minecraft:banner_pattern"),
        "lodestone_tracker" => Shape::Custom(put_lodestone, take_lodestone),
        "firework_explosion" => EXPLOSION,
        "fireworks" => fields!([
            f("flight_duration", Shape::Int(-128, 127), Absent::Int(1)),
            f("explosions", Shape::List(&EXPLOSION, 256), Absent::Empty),
        ]),
        "profile" => Shape::Custom(put_profile, take_profile),
        "banner_patterns" => Shape::List(&PATTERN_LAYER, 1024),
        "container" => Shape::Custom(put_container, take_container),
        "block_state" => Shape::Custom(put_block_state, take_block_state),
        "bees" => Shape::List(&BEE, 1024),
        "break_sound" => Shape::Sound,
        "mob_visibility" => fields!([
            f(
                "targeting_entity_types",
                Shape::Set("minecraft:entity_type"),
                Absent::Invalid
            ),
            f("visibility", Shape::Float(0.0, 10.0), Absent::Invalid),
        ]),
        "sign_text_front" | "sign_text_back" => SIGN_TEXT,
        "villager/variant" => Shape::Entry("minecraft:villager_type"),
        "wolf/variant" => Shape::Entry("minecraft:wolf_variant"),
        "wolf/sound_variant" => Shape::Entry("minecraft:wolf_sound_variant"),
        "pig/variant" => Shape::Entry("minecraft:pig_variant"),
        "pig/sound_variant" => Shape::Entry("minecraft:pig_sound_variant"),
        "cow/variant" => Shape::Entry("minecraft:cow_variant"),
        "cow/sound_variant" => Shape::Entry("minecraft:cow_sound_variant"),
        "chicken/variant" => Shape::Entry("minecraft:chicken_variant"),
        "chicken/sound_variant" => Shape::Entry("minecraft:chicken_sound_variant"),
        "zombie_nautilus/variant" => Shape::Entry("minecraft:zombie_nautilus_variant"),
        "frog/variant" => Shape::Entry("minecraft:frog_variant"),
        "cat/variant" => Shape::Entry("minecraft:cat_variant"),
        "cat/sound_variant" => Shape::Entry("minecraft:cat_sound_variant"),
        "painting/variant" => Shape::Holder("minecraft:painting_variant"),
        "fox/variant" => Shape::Enum(&["red", "snow"]),
        "salmon/size" => Shape::Enum(&crate::buckets::SALMON_SIZES),
        "parrot/variant" => Shape::Enum(&["red_blue", "blue", "green", "yellow_blue", "gray"]),
        "tropical_fish/pattern" => Shape::Enum(&crate::buckets::TROPICAL_PATTERNS),
        "mooshroom/variant" => Shape::Enum(&["red", "brown"]),
        "rabbit/variant" => Shape::Enum(&[
            "brown",
            "white",
            "black",
            "white_splotched",
            "gold",
            "salt",
            "evil",
        ]),
        "horse/variant" => Shape::Enum(&[
            "white",
            "creamy",
            "chestnut",
            "brown",
            "black",
            "gray",
            "dark_brown",
        ]),
        "llama/variant" => Shape::Enum(&["creamy", "white", "brown", "gray"]),
        "axolotl/variant" => Shape::Enum(&crate::buckets::AXOLOTL_VARIANTS),
        _ => return None,
    })
}

/// The ID of a component type, by name.
pub fn id_of(name: &str) -> Option<i32> {
    index(component::NAMES, name)
}

/// The name of a component type.
pub fn name_of(id: i32) -> Option<&'static str> {
    component::NAMES.get(usize::try_from(id).ok()?).copied()
}

/// The network form of a component's value (without its type), or `None` if clients
/// could not read it.
pub fn encode(name: &str, value: &Tag) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    put(&shape(name)?, value, &mut out)?;
    (out.len() <= MAX_WIRE).then_some(out)
}

/// The saved form of a component's value a client sent, or `None` if it makes no sense.
pub fn decode(name: &str, value: &[u8]) -> Option<Tag> {
    let mut r = Reader::new(value);
    let tag = take(&shape(name)?, &mut r)?;
    (r.remaining() == 0).then_some(tag)
}

/// Whether a value is one the component can have, as far as Levitas can tell.
pub fn valid(name: &str, value: &Tag) -> bool {
    match shape(name) {
        Some(shape) => put(&shape, value, &mut Vec::new()).is_some(),
        None => id_of(name).is_some(),
    }
}

/// Namespaces an ID (`stone` is `minecraft:stone`).
pub fn full_id(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

/// Whether an ID is well formed: clients refuse others.
pub fn is_id(id: &str) -> bool {
    let (space, path) = id.split_once(':').unwrap_or(("minecraft", id));
    let ok = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-.".contains(c);
    id.len() <= 32767 && space.chars().all(ok) && path.chars().all(|c| ok(c) || c == '/')
}

fn index(names: &[&str], name: &str) -> Option<i32> {
    names.iter().position(|&n| n == name).map(|i| i as i32)
}

/// The network ID of an entry of a registry, whether built in or synchronized.
pub fn entry_id(registry: &str, name: &str) -> Option<i32> {
    let full;
    let name = if name.contains(':') {
        name
    } else {
        full = full_id(name);
        &full
    };
    match registry {
        "minecraft:item" => ItemInfo::id_of_saved(name),
        "minecraft:block" => {
            let block = BlockInfo::by_saved_name(name)?;
            Some(i32::from(
                levitas_registry::STATE_BLOCK[usize::from(block.first_state)],
            ))
        }
        "minecraft:entity_type" => index(levitas_registry::entity_type::NAMES, name),
        "minecraft:mob_effect" => index(levitas_registry::mob_effect::NAMES, name),
        "minecraft:villager_type" => index(levitas_registry::villager_type::NAMES, name),
        "minecraft:attribute" => index(levitas_registry::attribute::NAMES, name),
        "minecraft:data_component_type" => id_of(name),
        "minecraft:block_entity_type" => index(levitas_registry::block_entity_type::NAMES, name),
        "minecraft:potion" => index(levitas_registry::potion::NAMES, name),
        _ => SyncedRegistry::get(registry)?.id_of(name),
    }
}

/// The name of an entry of a registry, by network ID.
pub fn entry_name(registry: &str, id: i32) -> Option<&'static str> {
    let i = usize::try_from(id).ok()?;
    match registry {
        "minecraft:item" => ItemInfo::get(id).map(|i| i.name),
        "minecraft:block" => levitas_registry::BLOCKS.get(i).map(|b| b.name),
        "minecraft:entity_type" => levitas_registry::entity_type::NAMES.get(i).copied(),
        "minecraft:mob_effect" => levitas_registry::mob_effect::NAMES.get(i).copied(),
        "minecraft:villager_type" => levitas_registry::villager_type::NAMES.get(i).copied(),
        "minecraft:attribute" => levitas_registry::attribute::NAMES.get(i).copied(),
        "minecraft:data_component_type" => name_of(id),
        "minecraft:block_entity_type" => levitas_registry::block_entity_type::NAMES.get(i).copied(),
        "minecraft:potion" => levitas_registry::potion::NAMES.get(i).copied(),
        _ => SyncedRegistry::get(registry)?.entries.get(i).copied(),
    }
}

/// Whether the registry has this tag (a client told of another would be disconnected).
fn has_tag(registry: &str, tag: &str) -> bool {
    TagRegistry::get(registry).is_some_and(|r| r.tags.iter().any(|(name, _)| *name == tag))
}

/// Whether the entry called `name` is in a set as components save them: a `#tag`, one
/// name, or a list of names.
pub fn set_contains(registry: &str, set: &Tag, name: &str) -> bool {
    match set {
        Tag::String(s) => match s.strip_prefix('#') {
            Some(tag) => entry_id(registry, name).is_some_and(|id| {
                TagRegistry::get(registry).is_some_and(|r| {
                    r.members(&full_id(tag))
                        .binary_search(&i64::from(id))
                        .is_ok()
                })
            }),
            None => full_id(s) == name,
        },
        Tag::List(l) => l.iter().any(|t| set_contains(registry, t, name)),
        _ => false,
    }
}

/// The IDs of all entries of a set, in the forms [`set_contains`] reads.
pub fn members(registry: &str, set: &Tag) -> Vec<i32> {
    match set {
        Tag::String(s) => match s.strip_prefix('#') {
            Some(tag) => TagRegistry::get(registry)
                .map(|r| r.members(&full_id(tag)).iter().map(|&i| i as i32).collect())
                .unwrap_or_default(),
            None => entry_id(registry, s).into_iter().collect(),
        },
        Tag::List(l) => l.iter().flat_map(|t| members(registry, t)).collect(),
        _ => Vec::new(),
    }
}

fn varint(out: &mut Vec<u8>, mut value: i32) {
    loop {
        let byte = (value & 0x7F) as u8;
        value = ((value as u32) >> 7) as i32;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn string(out: &mut Vec<u8>, s: &str) {
    varint(out, s.len() as i32);
    out.extend_from_slice(s.as_bytes());
}

fn put_f32(out: &mut Vec<u8>, v: f32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn flag(out: &mut Vec<u8>, v: bool) {
    out.push(u8::from(v));
}

/// A string as the protocol bounds them: by UTF-16 length.
fn put_str(out: &mut Vec<u8>, s: &str, max: usize) -> Option<()> {
    (s.encode_utf16().count() <= max).then(|| string(out, s))
}

fn as_bool(tag: &Tag) -> Option<bool> {
    match tag {
        Tag::Byte(v) => Some(*v != 0),
        _ => tag.as_i64().map(|v| v != 0),
    }
}

/// The elements of a list, or of an array saved in its place.
fn elements(tag: &Tag) -> Option<Vec<Tag>> {
    Some(match tag {
        // Lists of mixed types are saved with each odd element in a `{"": ...}`.
        Tag::List(l) => l
            .iter()
            .map(|t| match t.as_compound() {
                Some(c) if c.len() == 1 => c.get("").unwrap_or(t).clone(),
                _ => t.clone(),
            })
            .collect(),
        Tag::ByteArray(a) => a.iter().map(|&v| Tag::Byte(v)).collect(),
        Tag::IntArray(a) => a.iter().map(|&v| Tag::Int(v)).collect(),
        Tag::LongArray(a) => a.iter().map(|&v| Tag::Long(v)).collect(),
        _ => return None,
    })
}

/// A colour: packed, or as red, green and blue from 0 to 1.
pub fn color(tag: &Tag) -> Option<i32> {
    if let Some(l) = tag.as_list() {
        let [r, g, b] = l else { return None };
        let channel = |t: &Tag| Some((t.as_f64()? * 255.0).floor() as i64 as i32 & 0xFF);
        return Some(-0x100_0000 | channel(r)? << 16 | channel(g)? << 8 | channel(b)?);
    }
    Some(tag.as_i64()? as i32)
}

fn put(shape: &Shape, tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    match shape {
        Shape::Unit => {
            tag.as_compound()?;
        }
        Shape::Bool => flag(out, as_bool(tag)?),
        Shape::Int(min, max) => {
            let v = i32::try_from(tag.as_i64()?).ok()?;
            (*min..=*max).contains(&v).then(|| varint(out, v))?;
        }
        Shape::Color => out.extend_from_slice(&color(tag)?.to_be_bytes()),
        Shape::Float(min, max) => {
            let v = tag.as_f64()? as f32;
            (*min..=*max).contains(&v).then(|| put_f32(out, v))?;
        }
        Shape::Text => out.extend(levitas_nbt::to_network(&crate::item_text::checked(tag)?)),
        Shape::Str(max) => put_str(out, tag.as_str()?, *max)?,
        Shape::Id => {
            let id = tag.as_str()?;
            is_id(id).then(|| string(out, id))?;
        }
        Shape::Nbt => {
            tag.as_compound()?;
            out.extend(levitas_nbt::to_network(tag));
        }
        Shape::Enum(names) => varint(out, index(names, tag.as_str()?)?),
        Shape::Entry(registry) => varint(out, entry_id(registry, tag.as_str()?)?),
        Shape::Holder(registry) => varint(out, entry_id(registry, tag.as_str()?)? + 1),
        Shape::Sound => put_sound(tag, out)?,
        Shape::Set(registry) => put_set(registry, tag, out)?,
        Shape::List(of, max) => {
            let list = elements(tag)?;
            if list.len() > *max {
                return None;
            }
            varint(out, list.len() as i32);
            for t in &list {
                put(of, t, out)?;
            }
        }
        Shape::Fields(fields) => {
            let c = tag.as_compound()?;
            for field in *fields {
                put_field(field, c.get(field.key), out)?;
            }
        }
        Shape::Stack => put_template(tag, out)?,
        Shape::Custom(encode, _) => encode(tag, out)?,
    }
    Some(())
}

fn put_field(field: &Field, value: Option<&Tag>, out: &mut Vec<u8>) -> Option<()> {
    if matches!(field.absent, Absent::Optional) {
        flag(out, value.is_some());
    }
    if let Some(value) = value {
        return put(&field.shape, value, out);
    }
    match field.absent {
        Absent::Invalid => return None,
        Absent::Optional => {}
        Absent::Int(v) => varint(out, v),
        Absent::Float(v) => put_f32(out, v),
        Absent::Bool(v) => flag(out, v),
        Absent::Name(name) => put(&field.shape, &Tag::String(name.to_owned()), out)?,
        Absent::Empty => put(&field.shape, &Tag::List(Vec::new()), out)?,
        Absent::Defaults => put(&field.shape, &Tag::Compound(Compound::new()), out)?,
    }
    Some(())
}

fn take(shape: &Shape, r: &mut Reader<'_>) -> Option<Tag> {
    Some(match shape {
        Shape::Unit => Tag::Compound(Compound::new()),
        Shape::Bool => Tag::from(r.bool().ok()?),
        Shape::Int(min, max) => {
            let v = r.varint().ok()?;
            Tag::Int((*min..=*max).contains(&v).then_some(v)?)
        }
        Shape::Color => Tag::Int(r.i32().ok()?),
        Shape::Float(min, max) => {
            let v = r.f32().ok()?;
            Tag::Float((*min..=*max).contains(&v).then_some(v)?)
        }
        Shape::Text => crate::item_text::checked(&take_nbt(r)?)?,
        Shape::Str(max) => Tag::from(r.string(*max).ok()?),
        Shape::Id => {
            let id = r.string(32767).ok()?;
            Tag::from(is_id(id).then_some(id)?)
        }
        Shape::Nbt => Tag::Compound(take_compound(r)?),
        Shape::Enum(names) => Tag::from(*names.get(usize::try_from(r.varint().ok()?).ok()?)?),
        Shape::Entry(registry) => Tag::from(entry_name(registry, r.varint().ok()?)?),
        Shape::Holder(registry) => {
            Tag::from(entry_name(registry, r.varint().ok()?.checked_sub(1)?)?)
        }
        Shape::Sound => take_sound(r)?,
        Shape::Set(registry) => take_set(registry, r)?,
        Shape::List(of, max) => {
            let n = take_len(r, *max)?;
            let mut list = Vec::with_capacity(n.min(64));
            for _ in 0..n {
                list.push(take(of, r)?);
            }
            match of {
                // Plain and styled lines side by side.
                Shape::Text => crate::item_text::list(list),
                _ => Tag::List(list),
            }
        }
        Shape::Fields(fields) => {
            let mut c = Compound::new();
            for field in *fields {
                if matches!(field.absent, Absent::Optional) && !r.bool().ok()? {
                    continue;
                }
                let value = take(&field.shape, r)?;
                if !is_default(&field.absent, &value) {
                    c.insert(field.key, value);
                }
            }
            Tag::Compound(c)
        }
        Shape::Stack => take_template(r)?,
        Shape::Custom(_, decode) => decode(r)?,
    })
}

/// Whether a field may be left out when saved, as the game leaves out its defaults.
fn is_default(absent: &Absent, value: &Tag) -> bool {
    match (absent, value) {
        (Absent::Int(d), Tag::Int(v)) => d == v,
        (Absent::Float(d), Tag::Float(v)) => d == v,
        (Absent::Bool(d), Tag::Byte(v)) => *d == (*v != 0),
        (Absent::Name(d), Tag::String(v)) => d == v,
        (Absent::Empty, Tag::List(l)) => l.is_empty(),
        (Absent::Defaults, Tag::Compound(c)) => c.is_empty(),
        _ => false,
    }
}

fn take_len(r: &mut Reader<'_>, max: usize) -> Option<usize> {
    usize::try_from(r.varint().ok()?).ok().filter(|&n| n <= max)
}

/// Reads one unnamed NBT value out of the middle of a packet.
fn take_nbt(r: &mut Reader<'_>) -> Option<Tag> {
    let left = r.remaining();
    let mut ahead = Reader::new(r.bytes(left).ok()?);
    let all = ahead.bytes(left).ok()?;
    let (tag, used) = levitas_nbt::from_network_prefix(all).ok()?;
    *r = Reader::new(&all[used..]);
    Some(tag)
}

fn take_compound(r: &mut Reader<'_>) -> Option<Compound> {
    match take_nbt(r)? {
        Tag::Compound(c) => Some(c),
        _ => None,
    }
}

fn put_sound(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let (name, range) = match tag {
        Tag::String(s) => (s.as_str(), None),
        Tag::Compound(c) => (c.str("sound_id")?, c.float("range")),
        _ => return None,
    };
    match levitas_registry::sound_id(&full_id(name)).filter(|_| range.is_none()) {
        Some(id) => varint(out, id + 1),
        None => {
            is_id(name).then(|| varint(out, 0))?;
            string(out, name);
            flag(out, range.is_some());
            if let Some(range) = range {
                put_f32(out, range as f32);
            }
        }
    }
    Some(())
}

fn take_sound(r: &mut Reader<'_>) -> Option<Tag> {
    let id = r.varint().ok()?;
    if id > 0 {
        let name = levitas_registry::SOUND_EVENTS
            .iter()
            .find(|(_, i)| *i == id - 1)?
            .0;
        return Some(Tag::from(name));
    }
    let name = r.string(32767).ok()?;
    let mut c = Compound::new().with("sound_id", is_id(name).then_some(name)?);
    if r.bool().ok()? {
        c.insert("range", r.f32().ok()?);
    }
    Some(Tag::Compound(c))
}

fn put_set(registry: &str, tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    if let Some(name) = tag.as_str().and_then(|s| s.strip_prefix('#')) {
        let name = full_id(name);
        has_tag(registry, &name).then(|| varint(out, 0))?;
        string(out, &name);
        return Some(());
    }
    let one;
    let list = match tag {
        Tag::String(_) => {
            one = [tag.clone()];
            &one[..]
        }
        _ => tag.as_list()?,
    };
    varint(out, list.len() as i32 + 1);
    for t in list {
        varint(out, entry_id(registry, t.as_str()?)?);
    }
    Some(())
}

fn take_set(registry: &str, r: &mut Reader<'_>) -> Option<Tag> {
    let n = r.varint().ok()?;
    if n == 0 {
        let name = r.string(32767).ok()?;
        return has_tag(registry, name).then(|| Tag::String(format!("#{name}")));
    }
    let n = usize::try_from(n - 1).ok().filter(|&n| n <= 65536)?;
    let mut names = Vec::new();
    for _ in 0..n {
        names.push(Tag::from(entry_name(registry, r.varint().ok()?)?));
    }
    // One entry is saved as its name alone.
    Some(if names.len() == 1 {
        names.remove(0)
    } else {
        Tag::List(names)
    })
}

thread_local! {
    /// How many stacks the one being written lies in.
    static NESTING: Cell<u32> = const { Cell::new(0) };
}

/// Runs `work` one level deeper, or not at all when that is too deep.
fn nested<T>(work: impl FnOnce() -> Option<T>) -> Option<T> {
    let depth = NESTING.get();
    if depth >= MAX_NESTING {
        return None;
    }
    NESTING.set(depth + 1);
    let result = work();
    NESTING.set(depth);
    result
}

fn put_template(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    nested(|| {
        let stack = Stack::from_nbt(tag.as_compound()?);
        if stack.is_empty() || !(1..=99).contains(&stack.count) {
            return None;
        }
        varint(out, stack.item);
        varint(out, stack.count);
        crate::inventory::put_components(&stack, out);
        Some(())
    })
}

fn take_template(r: &mut Reader<'_>) -> Option<Tag> {
    nested(|| {
        let item = r.varint().ok()?;
        let count = r.varint().ok()?;
        let components = take_patch(r)?;
        saved_stack(item, count, components).map(Tag::Compound)
    })
}

/// A stack's saved form from its parts as a client gave them.
pub fn saved_stack(item: i32, count: i32, components: Compound) -> Option<Compound> {
    let info = ItemInfo::get(item).filter(|_| item != 0 && (1..=99).contains(&count))?;
    let mut c = Compound::new().with("id", info.name).with("count", count);
    if !components.is_empty() {
        c.insert("components", components);
    }
    Some(c)
}

/// Reads the components of a stack that is not length-prefixed: how many are added and
/// removed, then those. Unlike a creative slot's they cannot be skipped, so anything
/// unknown spoils the whole stack.
fn take_patch(r: &mut Reader<'_>) -> Option<Compound> {
    let added = take_len(r, component::NAMES.len())?;
    let removed = take_len(r, component::NAMES.len())?;
    let mut components = Compound::new();
    for _ in 0..added {
        let name = name_of(r.varint().ok()?)?;
        components.insert(name, take(&shape(name)?, r)?);
    }
    for _ in 0..removed {
        let name = name_of(r.varint().ok()?)?;
        components.insert(format!("!{name}"), Compound::new());
    }
    Some(components)
}

/// Reads a stack as creative clients send it, each component behind its length, into
/// its saved form: `Ok(None)` for an empty slot. Components that make no sense are left
/// out, so nothing gets in that would disconnect another client.
pub fn read_untrusted(r: &mut Reader<'_>) -> std::io::Result<Option<Compound>> {
    let count = r.varint()?;
    if count <= 0 {
        return Ok(None);
    }
    let item = r.varint()?;
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "bad item components");
    let most = component::NAMES.len();
    let added = take_len(r, most).ok_or_else(bad)?;
    let removed = take_len(r, most).ok_or_else(bad)?;
    let mut components = Compound::new();
    for _ in 0..added {
        let kind = r.varint()?;
        let length = usize::try_from(r.varint()?).map_err(|_| bad())?;
        let data = r.bytes(length)?;
        let Some(name) = name_of(kind).filter(|_| length <= MAX_WIRE) else {
            continue;
        };
        if let Some(value) = decode(name, data) {
            components.insert(name, value);
        }
    }
    for _ in 0..removed {
        if let Some(name) = name_of(r.varint()?) {
            components.insert(format!("!{name}"), Compound::new());
        }
    }
    Ok(saved_stack(item, count.clamp(1, 99), components))
}

fn put_consume_effect(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let c = tag.as_compound()?;
    match full_id(c.str("type")?).as_str() {
        "minecraft:apply_effects" => {
            varint(out, 0);
            put_effects(c.get("effects")?, out)?;
            put_f32(out, c.float("probability").unwrap_or(1.0) as f32);
        }
        "minecraft:remove_effects" => {
            varint(out, 1);
            put_set("minecraft:mob_effect", c.get("effects")?, out)?;
        }
        "minecraft:clear_all_effects" => varint(out, 2),
        // 26.3 gave this one a field for its particles; nothing says how it is sent.
        "minecraft:teleport_randomly" => return None,
        "minecraft:play_sound" => {
            varint(out, 4);
            put_sound(c.get("sound")?, out)?;
        }
        _ => return None,
    }
    Some(())
}

fn take_consume_effect(r: &mut Reader<'_>) -> Option<Tag> {
    let c = Compound::new();
    Some(Tag::Compound(match r.varint().ok()? {
        0 => {
            let c = c
                .with("type", "minecraft:apply_effects")
                .with("effects", take_effects(r)?);
            let probability = r.f32().ok()?;
            if probability == 1.0 {
                c
            } else {
                c.with("probability", probability)
            }
        }
        1 => c
            .with("type", "minecraft:remove_effects")
            .with("effects", take_set("minecraft:mob_effect", r)?),
        2 => c.with("type", "minecraft:clear_all_effects"),
        4 => c
            .with("type", "minecraft:play_sound")
            .with("sound", take_sound(r)?),
        _ => return None,
    }))
}

fn put_effects(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let list = tag.as_list()?;
    varint(out, list.len() as i32);
    for t in list {
        let c = t.as_compound()?;
        varint(out, entry_id("minecraft:mob_effect", c.str("id")?)?);
        varint(out, (c.int("amplifier").unwrap_or(0) & 0xFF) as i32);
        varint(out, c.int("duration").unwrap_or(1).max(-1) as i32);
        let particles = c.get("show_particles").and_then(as_bool).unwrap_or(true);
        flag(out, c.get("ambient").and_then(as_bool).unwrap_or(false));
        flag(out, particles);
        flag(
            out,
            c.get("show_icon").and_then(as_bool).unwrap_or(particles),
        );
        // The effect hidden under this one, which only matters on a living mob.
        flag(out, false);
    }
    Some(())
}

fn take_effects(r: &mut Reader<'_>) -> Option<Tag> {
    /// The amplifier, duration and flags of an effect, and of any hidden under it.
    fn details(r: &mut Reader<'_>, mut c: Compound, depth: u32) -> Option<Compound> {
        let amplifier = r.varint().ok()?;
        if amplifier != 0 {
            c.insert("amplifier", amplifier as u8 as i8);
        }
        c.insert("duration", r.varint().ok()?);
        if r.bool().ok()? {
            c.insert("ambient", true);
        }
        let particles = r.bool().ok()?;
        if !particles {
            c.insert("show_particles", false);
        }
        c.insert("show_icon", r.bool().ok()?);
        if r.bool().ok()? {
            if depth > 16 {
                return None;
            }
            details(r, Compound::new(), depth + 1)?;
        }
        Some(c)
    }
    let mut list = Vec::new();
    for _ in 0..take_len(r, 1024)? {
        let id = entry_name("minecraft:mob_effect", r.varint().ok()?)?;
        list.push(Tag::Compound(details(
            r,
            Compound::new().with("id", id),
            0,
        )?));
    }
    Some(Tag::List(list))
}

fn put_potion(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let short;
    let c = match tag {
        Tag::String(s) => {
            short = Compound::new().with("potion", s.as_str());
            &short
        }
        _ => tag.as_compound()?,
    };
    match c.get("potion") {
        Some(p) => {
            flag(out, true);
            varint(out, entry_id("minecraft:potion", p.as_str()?)?);
        }
        None => flag(out, false),
    }
    match c.get("custom_color") {
        Some(t) => {
            flag(out, true);
            out.extend_from_slice(&color(t)?.to_be_bytes());
        }
        None => flag(out, false),
    }
    match c.get("custom_effects") {
        Some(t) => put_effects(t, out)?,
        None => varint(out, 0),
    }
    match c.str("custom_name") {
        Some(name) => {
            flag(out, true);
            put_str(out, name, 32767)?;
        }
        None => flag(out, false),
    }
    Some(())
}

fn take_potion(r: &mut Reader<'_>) -> Option<Tag> {
    let mut c = Compound::new();
    if r.bool().ok()? {
        c.insert("potion", entry_name("minecraft:potion", r.varint().ok()?)?);
    }
    if r.bool().ok()? {
        c.insert("custom_color", r.i32().ok()?);
    }
    let effects = take_effects(r)?;
    if effects.as_list().is_some_and(|l| !l.is_empty()) {
        c.insert("custom_effects", effects);
    }
    if r.bool().ok()? {
        c.insert("custom_name", r.string(32767).ok()?);
    }
    Some(Tag::Compound(c))
}

fn put_enchantments(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let c = tag.as_compound()?;
    let c = c.compound("levels").unwrap_or(c);
    varint(out, c.len() as i32);
    for (name, level) in c.iter() {
        varint(out, entry_id("minecraft:enchantment", name)?);
        let level = level.as_i64().filter(|l| (0..=255).contains(l))?;
        varint(out, level as i32);
    }
    Some(())
}

fn take_enchantments(r: &mut Reader<'_>) -> Option<Tag> {
    let mut c = Compound::new();
    for _ in 0..take_len(r, 256)? {
        let name = entry_name("minecraft:enchantment", r.varint().ok()?);
        let level = r.varint().ok()?.clamp(0, 255);
        if let Some(name) = name.filter(|_| level > 0) {
            c.insert(name, level);
        }
    }
    Some(Tag::Compound(c))
}

fn put_modifier(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let c = tag.as_compound()?;
    varint(out, entry_id("minecraft:attribute", c.str("type")?)?);
    let id = c.str("id").filter(|id| is_id(id))?;
    string(out, id);
    out.extend_from_slice(&c.float("amount")?.to_be_bytes());
    varint(out, index(OPERATIONS, c.str("operation")?)?);
    varint(out, index(SLOT_GROUPS, c.str("slot").unwrap_or("any"))?);
    let display = c.compound("display");
    match display.map_or("default", |d| d.str("type").unwrap_or("default")) {
        "default" => varint(out, 0),
        "hidden" => varint(out, 1),
        "override" => {
            varint(out, 2);
            put(&Shape::Text, display?.get("value")?, out)?;
        }
        _ => return None,
    }
    Some(())
}

fn take_modifier(r: &mut Reader<'_>) -> Option<Tag> {
    let mut c = Compound::new().with("type", entry_name("minecraft:attribute", r.varint().ok()?)?);
    let id = r.string(32767).ok()?;
    c.insert("id", is_id(id).then_some(id)?);
    c.insert("amount", r.f64().ok().filter(|v| v.is_finite())?);
    c.insert("operation", take(&Shape::Enum(OPERATIONS), r)?);
    let slot = take(&Shape::Enum(SLOT_GROUPS), r)?;
    if slot.as_str() != Some("any") {
        c.insert("slot", slot);
    }
    match r.varint().ok()? {
        0 => {}
        1 => c.insert("display", Compound::new().with("type", "hidden")),
        2 => c.insert(
            "display",
            Compound::new()
                .with("type", "override")
                .with("value", take(&Shape::Text, r)?),
        ),
        _ => return None,
    }
    Some(Tag::Compound(c))
}

fn put_reductions(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let list = tag.as_list()?;
    if list.is_empty() {
        // By default everything from the front is blocked.
        let all = Compound::new().with("base", 0.0f32).with("factor", 1.0f32);
        return put(
            &Shape::List(&DAMAGE_REDUCTION, 1024),
            &Tag::List(vec![Tag::Compound(all)]),
            out,
        );
    }
    put(&Shape::List(&DAMAGE_REDUCTION, 1024), tag, out)
}

fn take_reductions(r: &mut Reader<'_>) -> Option<Tag> {
    take(&Shape::List(&DAMAGE_REDUCTION, 1024), r)
}

/// `map_post_processing` is saved as its number.
fn put_post(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let v = match tag.as_str() {
        Some(name) => index(POST, name)?,
        None => i32::try_from(tag.as_i64()?).ok()?,
    };
    (0..=1).contains(&v).then(|| varint(out, v))
}

fn take_post(r: &mut Reader<'_>) -> Option<Tag> {
    take(&Shape::Int(0, 1), r)
}

/// Map markers go out as NBT, but the client checks every one of them.
fn put_decorations(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    for (_, marker) in tag.as_compound()?.iter() {
        let m = marker.as_compound()?;
        index(
            levitas_registry::map_decoration::NAMES,
            &full_id(m.str("type")?),
        )?;
        (m.float("x").is_some() && m.float("z").is_some() && m.float("rotation").is_some())
            .then_some(())?;
    }
    out.extend(levitas_nbt::to_network(tag));
    Some(())
}

fn take_decorations(r: &mut Reader<'_>) -> Option<Tag> {
    let tag = take_nbt(r)?;
    put_decorations(&tag, &mut Vec::new())?;
    Some(tag)
}

fn put_page(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let (raw, filtered) = match tag {
        Tag::Compound(c) => (c.str("raw")?, c.str("filtered")),
        _ => (tag.as_str()?, None),
    };
    put_str(out, raw, 1024)?;
    flag(out, filtered.is_some());
    filtered.map_or(Some(()), |s| put_str(out, s, 1024))
}

fn take_page(r: &mut Reader<'_>) -> Option<Tag> {
    let mut c = Compound::new().with("raw", r.string(1024).ok()?);
    if r.bool().ok()? {
        c.insert("filtered", r.string(1024).ok()?);
    }
    Some(Tag::Compound(c))
}

fn put_written(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let c = tag.as_compound()?;
    let title = c.get("title")?;
    let (raw, filtered) = match title {
        Tag::Compound(t) => (t.str("raw")?, t.str("filtered")),
        _ => (title.as_str()?, None),
    };
    put_str(out, raw, 32)?;
    flag(out, filtered.is_some());
    if let Some(s) = filtered {
        put_str(out, s, 32)?;
    }
    put_str(out, c.str("author")?, 32767)?;
    let generation = c.int("generation").unwrap_or(0);
    varint(
        out,
        i32::try_from(generation)
            .ok()
            .filter(|g| (0..=3).contains(g))?,
    );
    let pages = c.list("pages").unwrap_or_default();
    varint(out, pages.len() as i32);
    for page in pages {
        // A page is a text, or that and its filtered form.
        let (raw, filtered) = match page {
            Tag::Compound(p) if p.get("raw").is_some() => (p.get("raw")?, p.get("filtered")),
            _ => (page, None),
        };
        put(&Shape::Text, raw, out)?;
        flag(out, filtered.is_some());
        if let Some(t) = filtered {
            put(&Shape::Text, t, out)?;
        }
    }
    flag(out, c.get("resolved").and_then(as_bool).unwrap_or(false));
    Some(())
}

fn take_written(r: &mut Reader<'_>) -> Option<Tag> {
    let mut title = Compound::new().with("raw", r.string(32).ok()?);
    if r.bool().ok()? {
        title.insert("filtered", r.string(32).ok()?);
    }
    let mut c = Compound::new()
        .with("title", title)
        .with("author", r.string(32767).ok()?)
        .with("generation", take(&Shape::Int(0, 3), r)?);
    let mut pages = Vec::new();
    for _ in 0..take_len(r, 1024)? {
        let mut page = Compound::new().with("raw", take(&Shape::Text, r)?);
        if r.bool().ok()? {
            page.insert("filtered", take(&Shape::Text, r)?);
        }
        pages.push(Tag::Compound(page));
    }
    c.insert("pages", pages);
    c.insert("resolved", r.bool().ok()?);
    Some(Tag::Compound(c))
}

/// Typed entity or block entity data: the type's ID, then the rest as NBT.
fn put_typed(registry: &str, tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let mut c = tag.as_compound()?.clone();
    let id = c.remove("id")?;
    varint(out, entry_id(registry, id.as_str()?)?);
    out.extend(levitas_nbt::to_network(&Tag::Compound(c)));
    Some(())
}

fn take_typed(registry: &str, r: &mut Reader<'_>) -> Option<Tag> {
    let mut c = Compound::new().with("id", entry_name(registry, r.varint().ok()?)?);
    for (key, value) in take_compound(r)?.iter() {
        if key != "id" {
            c.insert(key, value.clone());
        }
    }
    Some(Tag::Compound(c))
}

fn put_entity_data(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    put_typed("minecraft:entity_type", tag, out)
}

fn take_entity_data(r: &mut Reader<'_>) -> Option<Tag> {
    take_typed("minecraft:entity_type", r)
}

fn put_block_entity_data(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    put_typed("minecraft:block_entity_type", tag, out)
}

fn take_block_entity_data(r: &mut Reader<'_>) -> Option<Tag> {
    take_typed("minecraft:block_entity_type", r)
}

fn put_lodestone(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let c = tag.as_compound()?;
    let target = c.compound("target");
    flag(out, target.is_some());
    if let Some(t) = target {
        let dimension = t.str("dimension").filter(|d| is_id(d))?;
        string(out, dimension);
        let &[x, y, z] = t.int_array("pos")? else {
            return None;
        };
        out.extend_from_slice(&BlockPos::new(x, y, z).packed().to_be_bytes());
    }
    flag(out, c.get("tracked").and_then(as_bool).unwrap_or(true));
    Some(())
}

fn take_lodestone(r: &mut Reader<'_>) -> Option<Tag> {
    let mut c = Compound::new();
    if r.bool().ok()? {
        let dimension = r.string(32767).ok().filter(|d| is_id(d))?.to_owned();
        let pos = r.position().ok()?;
        c.insert(
            "target",
            Compound::new()
                .with("dimension", dimension)
                .with("pos", vec![pos.x, pos.y, pos.z]),
        );
    }
    c.insert("tracked", r.bool().ok()?);
    Some(Tag::Compound(c))
}

fn put_block_state(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let c = tag.as_compound()?;
    varint(out, c.len() as i32);
    for (key, value) in c.iter() {
        put_str(out, key, 32767)?;
        match value {
            Tag::String(s) => put_str(out, s, 32767)?,
            _ => string(out, &value.as_i64()?.to_string()),
        }
    }
    Some(())
}

fn take_block_state(r: &mut Reader<'_>) -> Option<Tag> {
    let mut c = Compound::new();
    for _ in 0..take_len(r, 256)? {
        let key = r.string(32767).ok()?.to_owned();
        c.insert(key, r.string(32767).ok()?);
    }
    Some(Tag::Compound(c))
}

/// The most slots a `container` component has.
const CONTAINER_SLOTS: usize = 256;

/// The slots from the first to the last filled one, each an optional stack.
fn put_container(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let mut slots: Vec<Option<&Tag>> = Vec::new();
    for entry in tag.as_list()? {
        let c = entry.as_compound()?;
        let slot = usize::try_from(c.int("slot")?).ok()?;
        if slot >= CONTAINER_SLOTS {
            return None;
        }
        if slots.len() <= slot {
            slots.resize(slot + 1, None);
        }
        slots[slot] = Some(c.get("item")?);
    }
    varint(out, slots.len() as i32);
    for item in slots {
        flag(out, item.is_some());
        if let Some(item) = item {
            put_template(item, out)?;
        }
    }
    Some(())
}

fn take_container(r: &mut Reader<'_>) -> Option<Tag> {
    let mut list = Vec::new();
    for slot in 0..take_len(r, CONTAINER_SLOTS)? {
        if r.bool().ok()? {
            let item = take_template(r)?;
            list.push(Tag::Compound(
                Compound::new().with("slot", slot as i32).with("item", item),
            ));
        }
    }
    Some(Tag::List(list))
}

fn put_sign(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let c = tag.as_compound()?;
    let lines = |key: &str, out: &mut Vec<u8>| -> Option<()> {
        let list = c.list(key)?;
        for i in 0..4 {
            match list.get(i) {
                Some(line) => put(&Shape::Text, line, out)?,
                None => put(&Shape::Text, &Tag::from(""), out)?,
            }
        }
        Some(())
    };
    lines("messages", out)?;
    let filtered = c.get("filtered_messages").is_some();
    flag(out, filtered);
    if filtered {
        lines("filtered_messages", out)?;
    }
    varint(out, index(&COLORS, c.str("color").unwrap_or("black"))?);
    flag(
        out,
        c.get("has_glowing_text").and_then(as_bool).unwrap_or(false),
    );
    Some(())
}

fn take_sign(r: &mut Reader<'_>) -> Option<Tag> {
    fn lines(r: &mut Reader<'_>) -> Option<Tag> {
        let mut list = Vec::new();
        for _ in 0..4 {
            list.push(take(&Shape::Text, r)?);
        }
        Some(crate::item_text::list(list))
    }
    let mut c = Compound::new().with("messages", lines(r)?);
    if r.bool().ok()? {
        c.insert("filtered_messages", lines(r)?);
    }
    c.insert("color", take(&DYE, r)?);
    c.insert("has_glowing_text", r.bool().ok()?);
    Some(Tag::Compound(c))
}

fn put_uuid(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let Tag::IntArray(parts) = tag else {
        return None;
    };
    let parts: &[i32; 4] = parts.as_slice().try_into().ok()?;
    for part in parts {
        out.extend_from_slice(&part.to_be_bytes());
    }
    Some(())
}

fn put_profile(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let short;
    let c = match tag {
        Tag::String(name) => {
            short = Compound::new().with("name", name.as_str());
            &short
        }
        _ => tag.as_compound()?,
    };
    let (name, id) = (c.str("name"), c.get("id"));
    match (name, id) {
        // A complete profile: nothing is left for the client to look up.
        (Some(name), Some(id)) if c.get("properties").is_some() => {
            varint(out, 1);
            put_uuid(id, out)?;
            put_str(out, name, 16)?;
        }
        _ => {
            varint(out, 0);
            flag(out, name.is_some());
            if let Some(name) = name {
                put_str(out, name, 16)?;
            }
            flag(out, id.is_some());
            if let Some(id) = id {
                put_uuid(id, out)?;
            }
        }
    }
    let properties = c.list("properties").unwrap_or_default();
    if properties.len() > 16 {
        return None;
    }
    varint(out, properties.len() as i32);
    for p in properties {
        let p = p.as_compound()?;
        put_str(out, p.str("name")?, 64)?;
        put_str(out, p.str("value")?, 32767)?;
        flag(out, p.str("signature").is_some());
        if let Some(s) = p.str("signature") {
            put_str(out, s, 1024)?;
        }
    }
    for key in ["texture", "cape", "elytra"] {
        flag(out, c.get(key).is_some());
        if let Some(t) = c.get(key) {
            put(&Shape::Id, t, out)?;
        }
    }
    flag(out, c.get("model").is_some());
    if let Some(model) = c.get("model") {
        put(&Shape::Enum(&["wide", "slim"]), model, out)?;
    }
    Some(())
}

fn take_profile(r: &mut Reader<'_>) -> Option<Tag> {
    fn uuid(r: &mut Reader<'_>) -> Option<Tag> {
        let v = r.uuid().ok()?;
        Some(Tag::IntArray(
            [96, 64, 32, 0].map(|s| (v >> s) as u32 as i32).to_vec(),
        ))
    }
    let mut c = Compound::new();
    match r.varint().ok()? {
        0 => {
            if r.bool().ok()? {
                c.insert("name", r.string(16).ok()?);
            }
            if r.bool().ok()? {
                c.insert("id", uuid(r)?);
            }
        }
        1 => {
            c.insert("id", uuid(r)?);
            c.insert("name", r.string(16).ok()?);
        }
        _ => return None,
    }
    let mut properties = Vec::new();
    for _ in 0..take_len(r, 16)? {
        let mut p = Compound::new()
            .with("name", r.string(64).ok()?)
            .with("value", r.string(32767).ok()?);
        if r.bool().ok()? {
            p.insert("signature", r.string(1024).ok()?);
        }
        properties.push(Tag::Compound(p));
    }
    if !properties.is_empty() {
        c.insert("properties", properties);
    }
    for key in ["texture", "cape", "elytra"] {
        if r.bool().ok()? {
            c.insert(key, take(&Shape::Id, r)?);
        }
    }
    if r.bool().ok()? {
        c.insert("model", take(&Shape::Enum(&["wide", "slim"]), r)?);
    }
    Some(Tag::Compound(c))
}

/// The block predicates of `can_break` and `can_place_on`: one, or a list of them.
fn put_block_predicates(tag: &Tag, out: &mut Vec<u8>) -> Option<()> {
    let one;
    let list = match tag {
        Tag::Compound(_) => {
            one = [tag.clone()];
            &one[..]
        }
        _ => tag.as_list()?,
    };
    varint(out, list.len() as i32);
    for predicate in list {
        let c = predicate.as_compound()?;
        put_field(
            &f("", Shape::Set("minecraft:block"), Absent::Optional),
            c.get("blocks"),
            out,
        )?;
        let state = c.compound("state");
        flag(out, state.is_some());
        if let Some(state) = state {
            varint(out, state.len() as i32);
            for (name, value) in state.iter() {
                put_str(out, name, 32767)?;
                match value {
                    Tag::Compound(range) => {
                        flag(out, false);
                        for key in ["min", "max"] {
                            let bound = range.get(key).map(|t| Shape::Str(32767).text_of(t));
                            flag(out, bound.is_some());
                            if let Some(bound) = bound {
                                string(out, &bound?);
                            }
                        }
                    }
                    _ => {
                        flag(out, true);
                        string(out, &Shape::Str(32767).text_of(value)?);
                    }
                }
            }
        }
        let nbt = match c.get("nbt") {
            Some(Tag::String(s)) => Some(crate::item_syntax::parse_snbt(s).ok()?),
            other => other.cloned(),
        };
        flag(out, nbt.is_some());
        if let Some(nbt) = nbt {
            nbt.as_compound()?;
            out.extend(levitas_nbt::to_network(&nbt));
        }
        let exact = c.compound("components");
        varint(out, exact.map_or(0, |e| e.len() as i32));
        for (name, value) in exact.into_iter().flat_map(Compound::iter) {
            let name = full_id(name);
            varint(out, id_of(&name)?);
            put(&shape(&name)?, value, out)?;
        }
        // Partial matchers have a layout of their own for each kind.
        if c.compound("predicates").is_some_and(|p| !p.is_empty()) {
            return None;
        }
        varint(out, 0);
    }
    Some(())
}

impl Shape {
    /// A block state value, which may be saved as a number or a boolean.
    fn text_of(&self, tag: &Tag) -> Option<String> {
        match tag {
            Tag::String(s) => Some(s.clone()),
            _ => Some(tag.as_i64()?.to_string()),
        }
    }
}

fn take_block_predicates(r: &mut Reader<'_>) -> Option<Tag> {
    let mut list = Vec::new();
    for _ in 0..take_len(r, 1024)? {
        let mut c = Compound::new();
        if r.bool().ok()? {
            c.insert("blocks", take_set("minecraft:block", r)?);
        }
        if r.bool().ok()? {
            let mut state = Compound::new();
            for _ in 0..take_len(r, 256)? {
                let name = r.string(32767).ok()?.to_owned();
                if r.bool().ok()? {
                    state.insert(name, r.string(32767).ok()?);
                    continue;
                }
                let mut range = Compound::new();
                for key in ["min", "max"] {
                    if r.bool().ok()? {
                        range.insert(key, r.string(32767).ok()?);
                    }
                }
                state.insert(name, range);
            }
            c.insert("state", state);
        }
        if r.bool().ok()? {
            c.insert("nbt", take_compound(r)?);
        }
        let mut exact = Compound::new();
        for _ in 0..take_len(r, component::NAMES.len())? {
            let name = name_of(r.varint().ok()?)?;
            exact.insert(name, take(&shape(name)?, r)?);
        }
        if !exact.is_empty() {
            c.insert("components", exact);
        }
        if r.varint().ok()? != 0 {
            return None;
        }
        list.push(Tag::Compound(c));
    }
    Some(Tag::List(list))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item_syntax::parse_snbt;
    use crate::predicates::same;

    #[test]
    fn every_component_has_a_layout_or_is_known_not_to() {
        for name in component::NAMES {
            assert!(
                shape(name).is_some() != UNSENT.contains(name),
                "{name} is neither sent nor listed as unsent"
            );
        }
    }

    #[test]
    fn the_components_of_every_item_go_over_the_wire_and_back() {
        let mut seen = std::collections::BTreeSet::new();
        for (id, item) in levitas_registry::ITEMS.iter().enumerate() {
            for (name, value) in crate::item_extras::defaults(id as i32).iter() {
                assert!(id_of(name).is_some(), "{name} is a component type");
                if UNSENT.contains(&name) {
                    continue;
                }
                let Some(bytes) = encode(name, value) else {
                    // Only the particles of a chorus fruit are not known.
                    assert_eq!(item.name, "minecraft:chorus_fruit", "{name}: {value:?}");
                    continue;
                };
                let back = decode(name, &bytes)
                    .unwrap_or_else(|| panic!("{} {name}: {value:?}", item.name));
                assert_eq!(encode(name, &back), Some(bytes), "{} {name}", item.name);
                seen.insert(name.to_owned());
            }
        }
        assert!(seen.len() > 25, "{seen:?}");
    }

    #[test]
    fn components_commands_give_go_over_the_wire_and_back() {
        for (name, snbt) in [
            ("custom_data", "{a:1,b:[1,2]}"),
            ("max_stack_size", "16"),
            ("unbreakable", "{}"),
            ("custom_name", "{text:hi,color:red,bold:true}"),
            ("item_name", "'plain'"),
            ("lore", "['one',{text:two}]"),
            ("rarity", "epic"),
            ("enchantments", "{'minecraft:sharpness':5}"),
            ("can_break", "{blocks:'minecraft:stone'}"),
            ("can_place_on", "{blocks:'#minecraft:logs'}"),
            ("enchantment_glint_override", "true"),
            ("food", "{nutrition:4,saturation:2.5,can_always_eat:true}"),
            (
                "consumable",
                "{consume_seconds:0.5,animation:drink,on_consume_effects:[{type:clear_all_effects}]}",
            ),
            ("use_remainder", "{id:'minecraft:bowl',count:1}"),
            ("use_cooldown", "{seconds:2.5,cooldown_group:'a:b'}"),
            ("damage_resistant", "{types:'#minecraft:is_fire'}"),
            ("tool", "{rules:[{blocks:'#minecraft:logs',speed:4,correct_for_drops:true}]}"),
            ("weapon", "{item_damage_per_attack:2,disable_blocking_for_seconds:1}"),
            ("enchantable", "{value:10}"),
            ("equippable", "{slot:head}"),
            ("repairable", "{items:'#minecraft:planks'}"),
            ("glider", "{}"),
            ("tooltip_style", "'a:b'"),
            ("death_protection", "{}"),
            ("dyed_color", "255"),
            ("bundle_contents", "[{id:'minecraft:stone',count:3}]"),
            ("container", "[{slot:2,item:{id:'minecraft:dirt',count:9}}]"),
            ("profile", "{name:Notch}"),
            ("firework_explosion", "{shape:star,colors:[I;1,2],has_trail:true}"),
            ("attribute_modifiers", "[{type:armor,id:'a:b',amount:2,operation:add_value,slot:head}]"),
            ("suspicious_stew_effects", "[{id:'minecraft:speed',duration:40}]"),
            ("wolf/variant", "'minecraft:ashen'"),
            ("note_block_sound", "'minecraft:entity.pig.ambient'"),
        ] {
            let name = format!("minecraft:{name}");
            let value = parse_snbt(snbt).unwrap();
            let bytes = encode(&name, &value).unwrap_or_else(|| panic!("{name} is sent"));
            let back = decode(&name, &bytes).unwrap_or_else(|| panic!("{name} is read"));
            assert_eq!(encode(&name, &back), Some(bytes), "{name}: {back:?}");
        }
        assert!(same(
            &decode("minecraft:max_stack_size", &[16]).unwrap(),
            &Tag::Int(16)
        ));
    }

    #[test]
    fn nonsense_is_neither_read_nor_sent() {
        assert!(encode("minecraft:max_stack_size", &Tag::Int(1000)).is_none());
        assert!(encode("minecraft:rarity", &Tag::String("shiny".into())).is_none());
        for name in component::NAMES {
            for bytes in [&[][..], &[0xFF; 40][..], &[0x7F; 9][..], &[1; 64][..]] {
                if let Some(value) = decode(name, bytes) {
                    assert!(encode(name, &value).is_some(), "{name}: {value:?}");
                }
            }
        }
    }

    #[test]
    fn plain_and_styled_lines_survive_together() {
        let lore = parse_snbt("['one',{text:two,color:red}]").unwrap();
        let bytes = encode("minecraft:lore", &lore).unwrap();
        let back = decode("minecraft:lore", &bytes).unwrap();
        let c = Compound::new().with("lore", back);
        let saved = levitas_nbt::from_bytes(&levitas_nbt::to_bytes("", &c)).unwrap();
        let lines = saved.1.list("lore").unwrap();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(crate::names::plain_text(&lines[0]), "one");
    }

    #[test]
    fn crossbows_loaded_with_crossbows_are_read_in_no_time() {
        let mut item = Compound::new().with("id", "minecraft:arrow");
        for _ in 0..60 {
            let loaded =
                Compound::new().with("minecraft:charged_projectiles", vec![Tag::Compound(item)]);
            item = Compound::new()
                .with("id", "minecraft:crossbow")
                .with("count", 1)
                .with("components", loaded);
        }
        let start = std::time::Instant::now();
        let stack = Stack::from_nbt(&item);
        assert!(stack.charged.is_some());
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }
}
