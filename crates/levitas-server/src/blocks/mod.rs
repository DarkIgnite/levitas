//! Block behaviour rules that do not depend on the rest of the world: directions, block
//! families, whether a block can stay where it is, and how it connects to its neighbours.
//! [`place`] computes the state of a block being placed.
//!
//! Functions read neighbours through a `get` closure so they can be tested without a world.

pub mod chorus;
pub mod fire;
pub mod fluid;
pub mod piston;
pub mod place;
pub mod plants;
pub mod portal;
pub mod redstone;

use levitas_protocol::BlockPos;
use levitas_registry::{block, block_has_tag, collision_boxes, face_sturdy, BlockInfo};
use levitas_world::is_air;

/// A direction, numbered like the protocol's block faces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dir {
    Down,
    Up,
    North,
    South,
    West,
    East,
}

impl Dir {
    pub const ALL: [Dir; 6] = [
        Dir::Down,
        Dir::Up,
        Dir::North,
        Dir::South,
        Dir::West,
        Dir::East,
    ];
    pub const HORIZONTAL: [Dir; 4] = [Dir::North, Dir::South, Dir::West, Dir::East];

    pub fn from_face(face: i32) -> Option<Dir> {
        usize::try_from(face)
            .ok()
            .and_then(|i| Dir::ALL.get(i).copied())
    }

    pub fn face(self) -> usize {
        self as usize
    }

    pub fn name(self) -> &'static str {
        ["down", "up", "north", "south", "west", "east"][self as usize]
    }

    pub fn from_name(name: &str) -> Option<Dir> {
        Dir::ALL.into_iter().find(|d| d.name() == name)
    }

    pub fn opposite(self) -> Dir {
        match self {
            Dir::Down => Dir::Up,
            Dir::Up => Dir::Down,
            Dir::North => Dir::South,
            Dir::South => Dir::North,
            Dir::West => Dir::East,
            Dir::East => Dir::West,
        }
    }

    /// Turned 90 degrees clockwise seen from above (horizontal directions only).
    pub fn clockwise(self) -> Dir {
        match self {
            Dir::North => Dir::East,
            Dir::East => Dir::South,
            Dir::South => Dir::West,
            Dir::West => Dir::North,
            vertical => vertical,
        }
    }

    pub fn counter_clockwise(self) -> Dir {
        self.clockwise().opposite()
    }

    /// One step in this direction, as `[x, y, z]`.
    pub fn step(self) -> [i32; 3] {
        match self {
            Dir::Down => [0, -1, 0],
            Dir::Up => [0, 1, 0],
            Dir::North => [0, 0, -1],
            Dir::South => [0, 0, 1],
            Dir::West => [-1, 0, 0],
            Dir::East => [1, 0, 0],
        }
    }

    pub fn is_horizontal(self) -> bool {
        !matches!(self, Dir::Down | Dir::Up)
    }

    pub fn axis(self) -> &'static str {
        match self {
            Dir::Down | Dir::Up => "y",
            Dir::North | Dir::South => "z",
            Dir::West | Dir::East => "x",
        }
    }

    /// The horizontal direction a player with this yaw faces.
    pub fn from_yaw(yaw: f32) -> Dir {
        match ((yaw / 90.0 + 0.5).floor() as i32).rem_euclid(4) {
            0 => Dir::South,
            1 => Dir::West,
            2 => Dir::North,
            _ => Dir::East,
        }
    }

    /// The direction a player looks in most, vertical included.
    pub fn from_look(yaw: f32, pitch: f32) -> Dir {
        if pitch > 45.0 {
            Dir::Down
        } else if pitch < -45.0 {
            Dir::Up
        } else {
            Dir::from_yaw(yaw)
        }
    }
}

pub fn offset(pos: BlockPos, dir: Dir) -> BlockPos {
    pos.offset(dir as i32)
}

/// Value of a property of `state`.
pub fn prop(state: u16, name: &str) -> Option<&'static str> {
    BlockInfo::of(state).property(state, name)
}

/// `state` with a property changed; unchanged if the block lacks it.
pub fn with(state: u16, name: &str, value: &str) -> u16 {
    BlockInfo::of(state)
        .with(state, name, value)
        .unwrap_or(state)
}

pub fn with_bool(state: u16, name: &str, value: bool) -> u16 {
    with(state, name, if value { "true" } else { "false" })
}

pub fn name(state: u16) -> &'static str {
    BlockInfo::of(state).name
}

pub fn same_block(a: u16, b: u16) -> bool {
    BlockInfo::of(a).first_state == BlockInfo::of(b).first_state
}

pub fn facing(state: u16) -> Option<Dir> {
    prop(state, "facing").and_then(Dir::from_name)
}

/// Wall-mounted variants of standing blocks: wall torches, signs, banners, heads, fans.
pub fn is_wall_mounted(state: u16) -> bool {
    let n = name(state);
    n.contains("_wall_") || n.starts_with("minecraft:wall_")
}

pub fn is_stairs(state: u16) -> bool {
    block_has_tag(state, "minecraft:stairs")
}

pub fn is_door(state: u16) -> bool {
    block_has_tag(state, "minecraft:doors")
}

/// Beds, straw beds included (they are not in the `beds` tag: villagers ignore them).
pub fn is_bed(state: u16) -> bool {
    block_has_tag(state, "minecraft:beds") || is_straw_bed(state)
}

/// A straw bed: slept in once, it never becomes a respawn point and falls apart when its
/// sleeper gets up.
pub fn is_straw_bed(state: u16) -> bool {
    name(state) == "minecraft:straw_bed"
}

pub fn is_chest(state: u16) -> bool {
    matches!(name(state), "minecraft:chest" | "minecraft:trapped_chest")
}

fn is_pane(state: u16) -> bool {
    let n = name(state);
    n.ends_with("glass_pane") || n == "minecraft:iron_bars"
}

/// The other half of a two-part block (doors, tall plants, beds), if `state` is one.
pub fn other_part(state: u16, pos: BlockPos) -> Option<BlockPos> {
    match prop(state, "half") {
        Some("lower") => return Some(offset(pos, Dir::Up)),
        Some("upper") => return Some(offset(pos, Dir::Down)),
        _ => {}
    }
    if is_bed(state) {
        let facing = facing(state)?;
        return Some(match prop(state, "part")? {
            "foot" => offset(pos, facing),
            _ => offset(pos, facing.opposite()),
        });
    }
    None
}

/// Whether `state` is a full block on its `dir` side, for attaching things to it.
pub fn sturdy(state: u16, dir: Dir) -> bool {
    face_sturdy(state, dir.face())
}

/// Whether the top of `state` can hold something small in its centre (a torch on a
/// fence post, for example).
fn supports_center_top(state: u16) -> bool {
    let samples = [7.5 / 16.0, 8.5 / 16.0];
    samples.iter().all(|&x| {
        samples.iter().all(|&z| {
            collision_boxes(state)
                .iter()
                .any(|b| b[4] >= 1.0 && b[0] <= x && x <= b[3] && b[2] <= z && z <= b[5])
        })
    })
}

/// Ground most plants grow on: dirt, grass, moss, mud and farmland (26.3's tag).
fn is_soil(state: u16) -> bool {
    block_has_tag(state, "minecraft:supports_vegetation")
}

/// Whether a block can stay at `pos` given its neighbours. Blocks that cannot are popped
/// off (dropping their loot) when a neighbour changes, and cannot be placed there.
pub fn can_survive(state: u16, pos: BlockPos, get: &mut impl FnMut(BlockPos) -> u16) -> bool {
    if fire::is_fire(state) {
        return fire::fire_survives(state, pos, get);
    }
    if name(state) == "minecraft:nether_portal" {
        return portal::portal_survives(state, pos, get);
    }
    // A piston head needs its extended piston behind it.
    if name(state) == "minecraft:piston_head" {
        let Some(f) = facing(state) else {
            return false;
        };
        let base = get(offset(pos, f.opposite()));
        return piston::is_piston(base)
            && facing(base) == Some(f)
            && prop(base, "extended") == Some("true");
    }
    if chorus::is_flower(state) {
        return chorus::flower_survives(pos, get);
    }
    if chorus::is_plant(state) {
        return chorus::plant_survives(pos, get);
    }
    let n = name(state);
    let below = |get: &mut dyn FnMut(BlockPos) -> u16| get(offset(pos, Dir::Down));

    // Frogspawn floats on a water source, and breaks as soon as that is gone.
    if n == "minecraft:frogspawn" {
        return fluid::fluid_at(below(get))
            .is_some_and(|f| f.fluid == fluid::Fluid::Water && f.source);
    }

    // The two parts of doors, tall plants and beds keep each other.
    if let Some(other) = other_part(state, pos) {
        let partner = get(other);
        let matches = same_block(partner, state)
            && match prop(state, "half") {
                Some("lower") => prop(partner, "half") == Some("upper"),
                Some("upper") => prop(partner, "half") == Some("lower"),
                _ => prop(partner, "part") != prop(state, "part"),
            };
        if !matches {
            return false;
        }
        if prop(state, "half") == Some("upper") {
            return true; // the lower half checks the ground
        }
    }

    // A ceiling hanging sign needs something above it; a wall one carries its own
    // bracket and stays.
    if block_has_tag(state, "minecraft:ceiling_hanging_signs") {
        let above = get(offset(pos, Dir::Up));
        return !collision_boxes(above).is_empty()
            || block_has_tag(above, "minecraft:all_hanging_signs");
    }
    if block_has_tag(state, "minecraft:wall_hanging_signs") {
        return true;
    }
    // A bell stands on a floor, hangs from a ceiling or from one or two walls.
    if n == "minecraft:bell" {
        let facing = facing(state).unwrap_or(Dir::North);
        let wall = |get: &mut dyn FnMut(BlockPos) -> u16, d: Dir| {
            sturdy(get(offset(pos, d)), d.opposite())
        };
        return match prop(state, "attachment") {
            Some("ceiling") => sturdy(get(offset(pos, Dir::Up)), Dir::Down),
            Some("single_wall") => wall(get, facing.opposite()),
            Some("double_wall") => wall(get, facing.opposite()) && wall(get, facing),
            _ => sturdy(below(get), Dir::Up),
        };
    }
    // Attached to the face of a neighbour.
    if let Some(face) = prop(state, "face") {
        let facing = facing(state).unwrap_or(Dir::North);
        return match face {
            "floor" => sturdy(below(get), Dir::Up),
            "ceiling" => sturdy(get(offset(pos, Dir::Up)), Dir::Down),
            _ => sturdy(get(offset(pos, facing.opposite())), facing),
        };
    }
    let wall_attached = is_wall_mounted(state)
        || matches!(
            n,
            "minecraft:ladder" | "minecraft:tripwire_hook" | "minecraft:shelf_mushroom"
        );
    if wall_attached && !n.contains("hanging") {
        if let Some(facing) = facing(state) {
            return sturdy(get(offset(pos, facing.opposite())), facing);
        }
    }
    if n == "minecraft:cocoa" {
        // On jungle logs and wood, stripped or not.
        let facing = facing(state).unwrap_or(Dir::North);
        return block_has_tag(get(offset(pos, facing)), "minecraft:jungle_logs");
    }
    if n.ends_with("lantern") && prop(state, "hanging") == Some("true") {
        let above = get(offset(pos, Dir::Up));
        return sturdy(above, Dir::Down) || name(above) == "minecraft:chain";
    }

    // Sitting on the block below.
    let ground = below(get);
    if block_has_tag(state, "minecraft:crops")
        || matches!(
            n,
            "minecraft:attached_melon_stem"
                | "minecraft:attached_pumpkin_stem"
                | "minecraft:torchflower_crop"
                | "minecraft:pitcher_crop"
        )
    {
        return name(ground) == "minecraft:farmland";
    }
    if n == "minecraft:nether_wart" {
        return block_has_tag(ground, "minecraft:supports_nether_wart");
    }
    if n == "minecraft:dead_bush" {
        return block_has_tag(ground, "minecraft:supports_dry_vegetation");
    }
    if n == "minecraft:cactus" {
        return same_block(ground, state) || block_has_tag(ground, "minecraft:supports_cactus");
    }
    if n == "minecraft:sugar_cane" {
        return same_block(ground, state) || block_has_tag(ground, "minecraft:supports_sugar_cane");
    }
    let plant = block_has_tag(state, "minecraft:small_flowers")
        || block_has_tag(state, "minecraft:saplings")
        || matches!(
            n,
            "minecraft:short_grass"
                | "minecraft:fern"
                | "minecraft:tall_grass"
                | "minecraft:large_fern"
                | "minecraft:sunflower"
                | "minecraft:lilac"
                | "minecraft:rose_bush"
                | "minecraft:peony"
                | "minecraft:sweet_berry_bush"
                | "minecraft:pink_petals"
                | "minecraft:wildflowers"
                | "minecraft:bush"
                | "minecraft:firefly_bush"
                | "minecraft:leaf_litter"
                | "minecraft:red_shrub"
        );
    // Dry grass also grows on sand and terracotta.
    if matches!(n, "minecraft:short_dry_grass" | "minecraft:tall_dry_grass") {
        return block_has_tag(ground, "minecraft:supports_dry_vegetation");
    }
    if plant {
        return is_soil(ground)
            || (n == "minecraft:wither_rose"
                && block_has_tag(ground, "minecraft:supports_wither_rose"));
    }
    if matches!(n, "minecraft:brown_mushroom" | "minecraft:red_mushroom") {
        return sturdy(ground, Dir::Up);
    }
    let needs_center = matches!(
        n,
        "minecraft:torch" | "minecraft:soul_torch" | "minecraft:redstone_torch"
    ) || block_has_tag(state, "minecraft:candles")
        || n.ends_with("lantern");
    if needs_center {
        return supports_center_top(ground);
    }
    if is_stalagmite(state) {
        return sturdy(ground, Dir::Up) || is_stalagmite(ground);
    }
    if n == "minecraft:scaffolding" {
        let supported_below = sturdy(ground, Dir::Up) || name(ground) == "minecraft:scaffolding";
        let supported_side = Dir::HORIZONTAL
            .into_iter()
            .any(|d| name(get(offset(pos, d))) == "minecraft:scaffolding");
        return supported_below || supported_side;
    }
    let needs_floor = n == "minecraft:redstone_wire"
        || n == "minecraft:repeater"
        || n == "minecraft:comparator"
        || n == "minecraft:snow"
        || block_has_tag(state, "minecraft:rails")
        || block_has_tag(state, "minecraft:pressure_plates")
        || block_has_tag(state, "minecraft:standing_signs")
        || matches!(n, "minecraft:moss_carpet" | "minecraft:pale_moss_carpet")
        || (block_has_tag(state, "minecraft:banners") && !is_wall_mounted(state))
        || (is_door(state) && prop(state, "half") == Some("lower"));
    if needs_floor {
        // Dust lies on hoppers, too.
        return sturdy(ground, Dir::Up)
            || (n == "minecraft:redstone_wire" && name(ground) == "minecraft:hopper");
    }
    if block_has_tag(state, "minecraft:wool_carpets") {
        return !is_air(ground);
    }
    if n == "minecraft:cake" || n.ends_with("_cake") {
        return !is_air(ground);
    }
    true
}

/// Recomputes properties that depend on neighbours: fence, pane and wall connections,
/// stair corners, double chests and the upper half of doors.
pub fn connect(state: u16, pos: BlockPos, get: &mut impl FnMut(BlockPos) -> u16) -> u16 {
    if block_has_tag(state, "minecraft:speleothems") {
        return speleothem_thickness(state, pos, get);
    }
    if block_has_tag(state, "minecraft:fences") {
        let mut s = state;
        for dir in Dir::HORIZONTAL {
            let neighbor = get(offset(pos, dir));
            s = with_bool(s, dir.name(), fence_connects(state, neighbor, dir));
        }
        return s;
    }
    if name(state) == "minecraft:tripwire" {
        let mut s = state;
        for dir in Dir::HORIZONTAL {
            let neighbor = get(offset(pos, dir));
            let connects = same_block(neighbor, state)
                || (name(neighbor) == "minecraft:tripwire_hook"
                    && facing(neighbor) == Some(dir.opposite()));
            s = with_bool(s, dir.name(), connects);
        }
        return s;
    }
    if is_pane(state) {
        let mut s = state;
        for dir in Dir::HORIZONTAL {
            let neighbor = get(offset(pos, dir));
            let connects = is_pane(neighbor)
                || block_has_tag(neighbor, "minecraft:walls")
                || (sturdy(neighbor, dir.opposite()) && !connection_exception(neighbor));
            s = with_bool(s, dir.name(), connects);
        }
        return s;
    }
    if block_has_tag(state, "minecraft:walls") {
        return wall_shape(state, pos, get);
    }
    if is_stairs(state) {
        return with(state, "shape", stairs_shape(state, pos, get));
    }
    if is_chest(state) {
        return chest_type(state, pos, get);
    }
    if chorus::is_plant(state) {
        return chorus::connected(state, pos, get);
    }
    // The upper half of a door mirrors the lower half's open and powered state.
    if is_door(state) && prop(state, "half") == Some("upper") {
        let lower = get(offset(pos, Dir::Down));
        if same_block(lower, state) {
            let mut s = state;
            for p in ["open", "powered", "facing"] {
                if let Some(v) = prop(lower, p) {
                    s = with(s, p, v);
                }
            }
            return s;
        }
    }
    state
}

/// Blocks that never connect to fences, panes and walls despite being solid.
fn connection_exception(state: u16) -> bool {
    block_has_tag(state, "minecraft:leaves")
        || block_has_tag(state, "minecraft:shulker_boxes")
        || matches!(
            name(state),
            "minecraft:barrier"
                | "minecraft:carved_pumpkin"
                | "minecraft:jack_o_lantern"
                | "minecraft:melon"
                | "minecraft:pumpkin"
        )
}

fn fence_connects(fence: u16, neighbor: u16, dir: Dir) -> bool {
    if block_has_tag(neighbor, "minecraft:fences") {
        // Wooden fences join wooden fences; nether brick fences join each other.
        return block_has_tag(neighbor, "minecraft:wooden_fences")
            == block_has_tag(fence, "minecraft:wooden_fences");
    }
    if block_has_tag(neighbor, "minecraft:fence_gates") {
        return facing(neighbor).is_some_and(|f| f.axis() != dir.axis());
    }
    sturdy(neighbor, dir.opposite()) && !connection_exception(neighbor)
}

fn wall_shape(state: u16, pos: BlockPos, get: &mut impl FnMut(BlockPos) -> u16) -> u16 {
    let above = get(offset(pos, Dir::Up));
    let mut s = state;
    let mut connected = [false; 4];
    for (i, dir) in Dir::HORIZONTAL.into_iter().enumerate() {
        let neighbor = get(offset(pos, dir));
        let connects = block_has_tag(neighbor, "minecraft:walls")
            || is_pane(neighbor)
            || (block_has_tag(neighbor, "minecraft:fence_gates")
                && facing(neighbor).is_some_and(|f| f.axis() != dir.axis()))
            || (sturdy(neighbor, dir.opposite()) && !connection_exception(neighbor));
        connected[i] = connects;
        // A side is tall when the block above covers it: a full face, or a wall
        // above running the same way.
        let covered = if block_has_tag(above, "minecraft:walls") {
            prop(above, dir.name()).is_some_and(|h| h != "none")
        } else {
            sturdy(above, Dir::Down)
        };
        let height = if !connects {
            "none"
        } else if covered {
            "tall"
        } else {
            "low"
        };
        s = with(s, dir.name(), height);
    }
    // The post shows unless the wall runs straight through with nothing on top.
    let [north, south, west, east] = connected;
    let straight = (north && south && !west && !east) || (west && east && !north && !south);
    // A straight run gets its post back under a wall with a post, or under what
    // stands on posts (torches, lanterns, signs, ...).
    let post = !straight
        || block_has_tag(above, "minecraft:wall_post_override")
        || (block_has_tag(above, "minecraft:walls") && prop(above, "up") == Some("true"));
    with_bool(s, "up", post)
}

fn stairs_shape(state: u16, pos: BlockPos, get: &mut impl FnMut(BlockPos) -> u16) -> &'static str {
    let Some(facing) = facing(state) else {
        return "straight";
    };
    let half = prop(state, "half");
    let can_take = |side: Dir, get: &mut dyn FnMut(BlockPos) -> u16| {
        let n = get(offset(pos, side));
        !is_stairs(n) || self::facing(n) != Some(facing) || prop(n, "half") != half
    };
    // Stairs in front make an outer corner, stairs behind an inner corner.
    let ahead = get(offset(pos, facing));
    if is_stairs(ahead) && prop(ahead, "half") == half {
        if let Some(other) = self::facing(ahead) {
            if other.axis() != facing.axis() && can_take(other.opposite(), get) {
                return if other == facing.counter_clockwise() {
                    "outer_left"
                } else {
                    "outer_right"
                };
            }
        }
    }
    let behind = get(offset(pos, facing.opposite()));
    if is_stairs(behind) && prop(behind, "half") == half {
        if let Some(other) = self::facing(behind) {
            if other.axis() != facing.axis() && can_take(other, get) {
                return if other == facing.counter_clockwise() {
                    "inner_left"
                } else {
                    "inner_right"
                };
            }
        }
    }
    "straight"
}

/// The side a double chest half's partner is on.
fn chest_partner_side(state: u16) -> Option<Dir> {
    let facing = facing(state)?;
    match prop(state, "type")? {
        "left" => Some(facing.clockwise()),
        "right" => Some(facing.counter_clockwise()),
        _ => None,
    }
}

/// Keeps double chests paired: a half whose partner is gone becomes single, and a single
/// chest next to a half that points at it becomes that half's partner.
fn chest_type(state: u16, pos: BlockPos, get: &mut impl FnMut(BlockPos) -> u16) -> u16 {
    let facing = facing(state).unwrap_or(Dir::North);
    if let Some(side) = chest_partner_side(state) {
        let partner = get(offset(pos, side));
        // The partner may still be single right after placement; it pairs on its own
        // update.
        let partner_side = chest_partner_side(partner);
        let paired = same_block(partner, state)
            && self::facing(partner) == Some(facing)
            && (partner_side.is_none() || partner_side == Some(side.opposite()));
        return if paired {
            state
        } else {
            with(state, "type", "single")
        };
    }
    for side in [facing.clockwise(), facing.counter_clockwise()] {
        let partner = get(offset(pos, side));
        if same_block(partner, state)
            && self::facing(partner) == Some(facing)
            && chest_partner_side(partner) == Some(side.opposite())
        {
            return with(
                state,
                "type",
                if side == facing.clockwise() {
                    "left"
                } else {
                    "right"
                },
            );
        }
    }
    state
}

/// For a double chest half, its partner's position.
pub fn chest_partner(state: u16, pos: BlockPos) -> Option<BlockPos> {
    chest_partner_side(state).map(|side| offset(pos, side))
}

/// Whether this block falls with gravity when unsupported from below.
pub fn is_gravity_block(state: u16) -> bool {
    block_has_tag(state, "minecraft:sand")
        || block_has_tag(state, "minecraft:concrete_powders")
        || block_has_tag(state, "minecraft:anvil")
        || matches!(
            name(state),
            "minecraft:gravel" | "minecraft:suspicious_gravel" | "minecraft:dragon_egg"
        )
}

/// A pointed dripstone or sulfur spike pointing down (stalactite, hangs from ceiling).
pub fn is_stalactite(state: u16) -> bool {
    block_has_tag(state, "minecraft:speleothems")
        && prop(state, "vertical_direction") == Some("down")
}

/// A pointed dripstone or sulfur spike pointing up (stalagmite, grows from ground).
pub fn is_stalagmite(state: u16) -> bool {
    block_has_tag(state, "minecraft:speleothems") && prop(state, "vertical_direction") == Some("up")
}

/// A stalagmite that hurts what falls on it more than the ground would: dripstone's do,
/// sulfur spikes' do not.
pub fn is_sharp_stalagmite(state: u16) -> bool {
    is_stalagmite(state) && name(state) == "minecraft:pointed_dripstone"
}

/// A pointed dripstone's or sulfur spike's thickness from the column it is in: `tip` at
/// the point (`tip_merge` where it meets one pointing the other way), `frustum` behind
/// the tip, `base` where the column starts and `middle` between.
fn speleothem_thickness(state: u16, pos: BlockPos, get: &mut impl FnMut(BlockPos) -> u16) -> u16 {
    let down = prop(state, "vertical_direction") == Some("down");
    let (toward, back) = if down {
        (Dir::Down, Dir::Up)
    } else {
        (Dir::Up, Dir::Down)
    };
    let same = |other: u16, pointing: &str| {
        name(other) == name(state) && prop(other, "vertical_direction") == Some(pointing)
    };
    let (this_way, other_way) = if down { ("down", "up") } else { ("up", "down") };
    let ahead = get(offset(pos, toward));
    let thickness = if same(ahead, other_way) {
        "tip_merge"
    } else if !same(ahead, this_way) {
        "tip"
    } else if matches!(prop(ahead, "thickness"), Some("tip" | "tip_merge")) {
        "frustum"
    } else if !same(get(offset(pos, back)), this_way) {
        "base"
    } else {
        "middle"
    };
    with(state, "thickness", thickness)
}

/// The sound of placing a block, for the players who did not place it. The data
/// generator does not give blocks' sound types, so they are worked out from the name:
/// a sound of the block's own (`block.anvil.place`), its family's (`_bricks`,
/// `_leaves`, cherry and bamboo wood, deepslate, copper, ...), the tag it is in
/// (wood, wool, sand, gravel, grass, glass), or stone.
pub fn place_sound(state: u16) -> String {
    let name = name(state).trim_start_matches("minecraft:");
    let has = |s: &str| levitas_registry::sound_id(&format!("minecraft:block.{s}.place")).is_some();
    let pick = |s: &str| format!("minecraft:block.{s}.place");
    // The block's own sound, or that of what it is made of.
    let base = name
        .trim_start_matches("waxed_")
        .trim_start_matches("exposed_")
        .trim_start_matches("weathered_")
        .trim_start_matches("oxidized_");
    for candidate in [
        name,
        base,
        base.trim_end_matches("_block"),
        base.trim_end_matches("_slab"),
        base.trim_end_matches("_stairs"),
        base.trim_end_matches("_wall"),
    ] {
        if has(candidate) {
            return pick(candidate);
        }
    }
    let family = [
        ("cherry", "cherry_wood"),
        ("bamboo", "bamboo_wood"),
        ("crimson", "nether_wood"),
        ("warped", "nether_wood"),
        ("deepslate_brick", "deepslate_bricks"),
        ("deepslate_tile", "deepslate_tiles"),
        ("polished_deepslate", "polished_deepslate"),
        ("deepslate", "deepslate"),
        ("tuff_brick", "tuff_bricks"),
        ("polished_tuff", "polished_tuff"),
        ("tuff", "tuff"),
        ("mud_brick", "mud_bricks"),
        ("nether_brick", "nether_bricks"),
        ("copper", "copper"),
        ("amethyst", "amethyst_block"),
        ("sculk", "sculk"),
        ("resin_brick", "resin_bricks"),
        ("sulfur", "sulfur"),
        ("cinnabar", "cinnabar"),
        ("_hanging_sign", "hanging_sign"),
        ("candle", "candle"),
        ("lantern", "lantern"),
        ("froglight", "froglight"),
        ("nylium", "nylium"),
        ("_stem", "stem"),
        ("_hyphae", "stem"),
        ("_roots", "roots"),
        ("coral_block", "coral_block"),
    ];
    for (part, sound) in family {
        if name.contains(part) && has(sound) {
            return pick(sound);
        }
    }
    let tagged = [
        ("minecraft:logs", "wood"),
        ("minecraft:planks", "wood"),
        ("minecraft:wooden_slabs", "wood"),
        ("minecraft:wooden_stairs", "wood"),
        ("minecraft:wooden_fences", "wood"),
        ("minecraft:wooden_doors", "wood"),
        ("minecraft:wooden_trapdoors", "wood"),
        ("minecraft:wooden_buttons", "wood"),
        ("minecraft:wooden_pressure_plates", "wood"),
        ("minecraft:fence_gates", "wood"),
        ("minecraft:signs", "wood"),
        ("minecraft:wool", "wool"),
        ("minecraft:wool_carpets", "wool"),
        ("minecraft:beds", "wood"),
        ("minecraft:sand", "sand"),
        ("minecraft:concrete_powders", "sand"),
        ("minecraft:leaves", "grass"),
        ("minecraft:saplings", "grass"),
        ("minecraft:flowers", "grass"),
        ("minecraft:crops", "grass"),
        ("minecraft:dirt", "gravel"),
        ("minecraft:ice", "glass"),
        ("minecraft:anvil", "anvil"),
    ];
    for (tag, sound) in tagged {
        if block_has_tag(state, tag) {
            return pick(sound);
        }
    }
    let by_name = [
        ("glass", "glass"),
        ("grass", "grass"),
        ("fern", "grass"),
        ("mushroom", "grass"),
        ("farmland", "gravel"),
        ("dirt", "gravel"),
        ("clay", "gravel"),
        ("podzol", "grass"),
        ("mycelium", "grass"),
        ("iron_", "metal"),
        ("gold", "metal"),
        ("diamond_block", "metal"),
        ("emerald_block", "metal"),
        ("lapis_block", "stone"),
        ("redstone_block", "metal"),
        ("hopper", "metal"),
        ("cauldron", "metal"),
        ("rail", "metal"),
        ("bell", "metal"),
        ("snow", "snow"),
        ("bookshelf", "wood"),
        ("chest", "wood"),
        ("barrel", "wood"),
        ("crafting_table", "wood"),
        ("lectern", "wood"),
        ("composter", "wood"),
        ("note_block", "wood"),
        ("jukebox", "wood"),
        ("_mushroom_block", "wood"),
    ];
    for (part, sound) in by_name {
        if name.contains(part) {
            return pick(sound);
        }
    }
    pick("stone")
}

/// Whether a falling block can fall through (or into) this block.
pub fn can_fall_through(state: u16) -> bool {
    is_air(state)
        || block_has_tag(state, "minecraft:replaceable")
        || block_has_tag(state, "minecraft:fire")
}

/// Whether a stalactite has a sturdy block or another stalactite above it to hold it up.
pub fn stalactite_supported(pos: BlockPos, get: &mut impl FnMut(BlockPos) -> u16) -> bool {
    let above = get(offset(pos, Dir::Up));
    sturdy(above, Dir::Down) || is_stalactite(above)
}

/// Turns concrete powder into its solid concrete counterpart.
pub fn concrete_from_powder(state: u16) -> Option<u16> {
    let concrete_name = name(state).strip_suffix("_powder")?;
    BlockInfo::by_name(concrete_name).map(|info| info.default_state)
}

/// Hardens concrete powder into concrete if it touches water on any horizontal side,
/// from above, or inside itself.
pub fn concrete_hardens(state: u16, pos: BlockPos, get: &mut impl FnMut(BlockPos) -> u16) -> u16 {
    if !block_has_tag(state, "minecraft:concrete_powders") {
        return state;
    }
    if fluid::fluid_at(state).is_some_and(|f| f.fluid == fluid::Fluid::Water) {
        return concrete_from_powder(state).unwrap_or(state);
    }
    let up = get(offset(pos, Dir::Up));
    if fluid::fluid_at(up).is_some_and(|f| f.fluid == fluid::Fluid::Water) {
        return concrete_from_powder(state).unwrap_or(state);
    }
    for dir in Dir::HORIZONTAL {
        let neighbor = get(offset(pos, dir));
        if fluid::fluid_at(neighbor).is_some_and(|f| f.fluid == fluid::Fluid::Water) {
            return concrete_from_powder(state).unwrap_or(state);
        }
    }
    state
}

/// What a block looks like after a neighbour changed: popped (air) if it can no longer
/// stay, otherwise with its connections refreshed.
pub fn updated(state: u16, pos: BlockPos, get: &mut impl FnMut(BlockPos) -> u16) -> u16 {
    if is_air(state) {
        return state;
    }
    if !can_survive(state, pos, get) {
        return block::AIR;
    }
    let state = concrete_hardens(state, pos, get);
    // A stem whose fruit is gone stands straight again.
    if let Some(dir) = facing(state).filter(|_| name(state).starts_with("minecraft:attached_")) {
        let fruit = get(offset(pos, dir));
        if let Some(stem) = plants::detached_stem(state, plants::stem_holds_fruit(state, fruit)) {
            return stem;
        }
    }
    if plants::is_leaves(state) {
        let distance = plants::leaf_distance(Dir::ALL.map(|d| get(offset(pos, d))));
        return with(state, "distance", &distance.to_string());
    }
    connect(state, pos, get)
}

/// Whether `state` is something a player opens or toggles by using it with any item.
pub fn toggles(state: u16) -> bool {
    let n = name(state);
    (is_door(state) && n != "minecraft:iron_door")
        || (block_has_tag(state, "minecraft:trapdoors") && n != "minecraft:iron_trapdoor")
        || block_has_tag(state, "minecraft:fence_gates")
        || matches!(
            n,
            "minecraft:lever"
                | "minecraft:repeater"
                | "minecraft:comparator"
                | "minecraft:daylight_detector"
                | "minecraft:note_block"
                | "minecraft:redstone_wire"
        )
        || block_has_tag(state, "minecraft:buttons")
}

#[cfg(test)]
mod tests;
