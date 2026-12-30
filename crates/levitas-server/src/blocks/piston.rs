//! What pistons do to the blocks in their way, following the table on the Minecraft Wiki
//! (Piston, "Java Edition"): most blocks are pushed; plants, redstone parts and other
//! small things break, and so do doors, beds, pumpkins and melons; and some never move:
//! obsidian, portals, extended pistons and nearly everything with a block entity.
//!
//! Slime and honey blocks take along what touches them, but not each other, and glazed
//! terracotta sticks to neither: it can be pushed but not pulled.

use levitas_registry::{block_has_tag, BlockInfo};
use levitas_world::is_air;

use super::{fire, name, plants, prop, Dir};

/// The most blocks one piston moves.
pub const PUSH_LIMIT: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reaction {
    /// Moved along.
    Push,
    /// Broken, dropping its items.
    Destroy,
    /// Stops the piston.
    Block,
    /// Nothing there (air or fluid): the push goes through.
    Empty,
}

pub fn is_piston(state: u16) -> bool {
    matches!(name(state), "minecraft:piston" | "minecraft:sticky_piston")
}

pub fn is_sticky(state: u16) -> bool {
    name(state) == "minecraft:sticky_piston"
}

pub fn is_extended(state: u16) -> bool {
    is_piston(state) && prop(state, "extended") == Some("true")
}

/// A block another block passes through while a piston moves it.
pub fn is_moving(state: u16) -> bool {
    name(state) == "minecraft:moving_piston"
}

pub fn is_head(state: u16) -> bool {
    name(state) == "minecraft:piston_head"
}

pub fn is_slime(state: u16) -> bool {
    name(state) == "minecraft:slime_block"
}

pub fn is_honey(state: u16) -> bool {
    name(state) == "minecraft:honey_block"
}

/// Whether the block takes its neighbours along when it moves.
pub fn drags(state: u16) -> bool {
    is_slime(state) || is_honey(state)
}

/// Whether `other` goes along with a moving slime or honey block it touches.
pub fn sticks_to(moving: u16, other: u16) -> bool {
    let odd_pair = (is_slime(moving) && is_honey(other)) || (is_honey(moving) && is_slime(other));
    drags(moving) && !odd_pair && can_be_pulled(other)
}

/// Whether a sticky piston can take the block back with it.
pub fn can_be_pulled(state: u16) -> bool {
    reaction(state) == Reaction::Push && !name(state).ends_with("glazed_terracotta")
}

/// Blocks that never move: the ones the wiki names, and those holding things.
fn never_moves(state: u16) -> bool {
    let n = name(state).trim_start_matches("minecraft:");
    BlockInfo::of(state).hardness < 0.0
        || is_extended(state)
        || block_has_tag(state, "minecraft:anvil")
        || block_has_tag(state, "minecraft:campfires")
        || block_has_tag(state, "minecraft:beehives")
        || block_has_tag(state, "minecraft:all_signs")
        || block_has_tag(state, "minecraft:banners")
        || [
            "chest",
            "command_block",
            "sculk_sensor",
            "_shelf",
            "structure_block",
        ]
        .iter()
        .any(|end| n.ends_with(end))
        || matches!(
            n,
            "barrel"
                | "barrier"
                | "beacon"
                | "bedrock"
                | "blast_furnace"
                | "brewing_stand"
                | "chiseled_bookshelf"
                | "conduit"
                | "crafter"
                | "creaking_heart"
                | "crying_obsidian"
                | "daylight_detector"
                | "dispenser"
                | "dropper"
                | "enchanting_table"
                | "end_gateway"
                | "end_portal"
                | "end_portal_frame"
                | "furnace"
                | "grindstone"
                | "hopper"
                | "jigsaw"
                | "jukebox"
                | "lectern"
                | "light"
                | "lodestone"
                | "moving_piston"
                | "nether_portal"
                | "obsidian"
                | "piston_head"
                | "potent_sulfur"
                | "reinforced_deepslate"
                | "respawn_anchor"
                | "sculk_catalyst"
                | "sculk_shrieker"
                | "smoker"
                | "spawner"
                | "test_block"
                | "test_instance_block"
                | "trial_spawner"
                | "vault"
        )
}

/// Blocks without a full shape that are pushed all the same. Of the corals only the dead
/// ones are.
fn small_but_pushed(state: u16) -> bool {
    let n = name(state).trim_start_matches("minecraft:");
    block_has_tag(state, "minecraft:wool_carpets")
        || block_has_tag(state, "minecraft:rails")
        || n == "powder_snow"
        || (n.starts_with("dead_") && n.contains("coral"))
}

/// Blocks a piston breaks.
fn breaks(state: u16) -> bool {
    let n = name(state).trim_start_matches("minecraft:");
    super::is_door(state)
        || super::is_bed(state)
        || fire::is_fire(state)
        || plants::is_leaves(state)
        || super::is_stalactite(state)
        || super::is_stalagmite(state)
        || block_has_tag(state, "minecraft:buttons")
        || block_has_tag(state, "minecraft:pressure_plates")
        || block_has_tag(state, "minecraft:candles")
        || block_has_tag(state, "minecraft:candle_cakes")
        || block_has_tag(state, "minecraft:flower_pots")
        || block_has_tag(state, "minecraft:shulker_boxes")
        || [
            "torch",
            "_skull",
            "_head",
            "copper_golem_statue",
            "moss_carpet",
        ]
        .iter()
        .any(|end| n.ends_with(end))
        || (n.ends_with("lantern") && n != "sea_lantern")
        || (n.contains("_coral") && !n.starts_with("dead_") && !n.ends_with("_block"))
        || matches!(
            n,
            "amethyst_cluster"
                | "small_amethyst_bud"
                | "medium_amethyst_bud"
                | "large_amethyst_bud"
                | "azalea"
                | "bamboo"
                | "bamboo_sapling"
                | "bell"
                | "big_dripleaf"
                | "big_dripleaf_stem"
                | "budding_amethyst"
                | "cactus"
                | "cake"
                | "carved_pumpkin"
                | "chorus_flower"
                | "chorus_plant"
                | "cobweb"
                | "cocoa"
                | "comparator"
                | "decorated_pot"
                | "dragon_egg"
                | "flowering_azalea"
                | "frogspawn"
                | "glow_lichen"
                | "jack_o_lantern"
                | "ladder"
                | "lever"
                | "lily_pad"
                | "melon"
                | "moss_block"
                | "pale_moss_block"
                | "pitcher_crop"
                | "pumpkin"
                | "redstone_wire"
                | "repeater"
                | "resin_clump"
                | "scaffolding"
                | "sculk_vein"
                | "sea_pickle"
                | "shelf_mushroom"
                | "snow"
                | "sniffer_egg"
                | "structure_void"
                | "suspicious_gravel"
                | "suspicious_sand"
                | "tripwire"
                | "tripwire_hook"
                | "turtle_egg"
                | "vine"
        )
}

/// How a block reacts to being pushed.
pub fn reaction(state: u16) -> Reaction {
    if is_air(state) {
        return Reaction::Empty;
    }
    // Water and lava give way. Water plants break.
    if matches!(
        name(state),
        "minecraft:water" | "minecraft:lava" | "minecraft:bubble_column"
    ) {
        return Reaction::Empty;
    }
    if never_moves(state) {
        return Reaction::Block;
    }
    if breaks(state) {
        return Reaction::Destroy;
    }
    if small_but_pushed(state) || !levitas_registry::collision_boxes(state).is_empty() {
        return Reaction::Push;
    }
    // What is left without a hitbox: flowers, grass, crops, mushrooms, sugar cane, ...
    Reaction::Destroy
}

/// The state a moved block arrives in: water in it is lost, and an observer that was
/// giving off power stops.
pub fn arrives_as(state: u16) -> u16 {
    let dry = super::with_bool(state, "waterlogged", false);
    if name(dry) == "minecraft:observer" {
        super::with_bool(dry, "powered", false)
    } else {
        dry
    }
}

/// The head of an extended piston.
pub fn head(facing: Dir, sticky: bool) -> u16 {
    part("minecraft:piston_head", facing, sticky)
}

/// The block standing in for one that a piston is moving.
pub fn moving(facing: Dir, sticky: bool) -> u16 {
    part("minecraft:moving_piston", facing, sticky)
}

fn part(block: &str, facing: Dir, sticky: bool) -> u16 {
    let base = BlockInfo::by_name(block).map_or(levitas_registry::block::AIR, |b| b.default_state);
    super::with(
        super::with(
            super::with_bool(base, "short", false),
            "facing",
            facing.name(),
        ),
        "type",
        if sticky { "sticky" } else { "normal" },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use levitas_registry::block;

    fn state(name: &str) -> u16 {
        BlockInfo::by_name(&format!("minecraft:{name}"))
            .unwrap_or_else(|| panic!("no block {name}"))
            .default_state
    }

    #[test]
    fn what_pistons_push_break_and_stop_at() {
        assert_eq!(reaction(block::STONE), Reaction::Push);
        for n in [
            "oak_slab",
            "observer",
            "slime_block",
            "honey_block",
            "redstone_block",
            "redstone_lamp",
            "white_glazed_terracotta",
            "oak_trapdoor",
            "oak_fence",
            "oak_fence_gate",
            "white_carpet",
            "rail",
            "powered_rail",
            "note_block",
            "target",
            "composter",
            "cauldron",
            "crafting_table",
            "tnt",
            "piston",
            "sticky_piston",
            "sand",
            "copper_bulb",
            "dead_tube_coral_fan",
            "loom",
            "mushroom_stem",
            "sculk",
            "sea_lantern",
            "powder_snow",
            "heavy_core",
            "tube_coral_block",
        ] {
            assert_eq!(reaction(state(n)), Reaction::Push, "{n}");
        }
        for n in [
            "torch",
            "redstone_torch",
            "poppy",
            "wheat",
            "sugar_cane",
            "bamboo",
            "oak_leaves",
            "melon",
            "pumpkin",
            "carved_pumpkin",
            "shulker_box",
            "bell",
            "redstone_wire",
            "repeater",
            "lever",
            "stone_button",
            "stone_pressure_plate",
            "oak_door",
            "white_bed",
            "decorated_pot",
            "skeleton_skull",
            "lantern",
            "candle",
            "cake",
            "cactus",
            "kelp",
            "scaffolding",
            "moss_carpet",
            "suspicious_sand",
            "copper_golem_statue",
            "snow",
            "ladder",
            "vine",
            "sweet_berry_bush",
            "azalea",
            "shelf_mushroom",
            "pitcher_crop",
            "tube_coral_fan",
        ] {
            assert_eq!(reaction(state(n)), Reaction::Destroy, "{n}");
        }
        for n in [
            "bedrock",
            "anvil",
            "damaged_anvil",
            "obsidian",
            "crying_obsidian",
            "respawn_anchor",
            "grindstone",
            "lodestone",
            "jukebox",
            "chest",
            "ender_chest",
            "copper_chest",
            "barrel",
            "hopper",
            "dispenser",
            "furnace",
            "beacon",
            "spawner",
            "oak_sign",
            "white_banner",
            "campfire",
            "beehive",
            "lectern",
            "oak_shelf",
            "chiseled_bookshelf",
            "daylight_detector",
            "sculk_sensor",
            "command_block",
            "nether_portal",
            "piston_head",
            "moving_piston",
            "conduit",
        ] {
            assert_eq!(reaction(state(n)), Reaction::Block, "{n}");
        }
        assert_eq!(reaction(block::AIR), Reaction::Empty);
        assert_eq!(reaction(block::WATER), Reaction::Empty);
        let out = crate::blocks::with_bool(state("piston"), "extended", true);
        assert_eq!(reaction(out), Reaction::Block);
    }

    #[test]
    fn slime_and_honey_drag_all_but_each_other_and_glazed_terracotta() {
        let (slime, honey) = (state("slime_block"), state("honey_block"));
        assert!(sticks_to(slime, slime) && sticks_to(honey, honey));
        assert!(!sticks_to(slime, honey) && !sticks_to(honey, slime));
        assert!(sticks_to(slime, block::STONE) && sticks_to(honey, block::STONE));
        assert!(!sticks_to(slime, state("red_glazed_terracotta")));
        assert!(!sticks_to(slime, state("obsidian")));
        assert!(!sticks_to(slime, state("poppy")));
        assert!(!sticks_to(block::STONE, slime));
    }
}
