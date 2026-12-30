//! Redstone rules that depend only on block states: which blocks give off power and in
//! which directions, which blocks conduct it, and how redstone dust connects.
//!
//! Follows the Minecraft Wiki. Power comes as weak power, which only redstone
//! components pick up, and strong power, which also passes through a solid block to
//! dust next to it. Directions here point from the block giving power to the block
//! receiving it.

use std::sync::LazyLock;

use levitas_protocol::BlockPos;
use levitas_registry::{block_has_tag, is_full_cube, BlockInfo};

use super::{name, offset, prop, with, Dir};

pub const MAX_POWER: u8 = 15;

// What redstone needs to know of a state again and again, worked out once for all.
const WIRE: u8 = 1;
const REACTS: u8 = 2;
const SOURCE: u8 = 4;
const CONDUCTOR: u8 = 8;
const MEASURED: u8 = 16;

fn traits(state: u16) -> u8 {
    static TRAITS: LazyLock<Vec<u8>> = LazyLock::new(|| {
        (0..levitas_registry::STATE_BLOCK.len() as u16)
            .map(|s| {
                let bit = |on: bool, bit: u8| if on { bit } else { 0 };
                bit(name(s) == "minecraft:redstone_wire", WIRE)
                    | bit(answers_power(s), REACTS)
                    | bit(is_source(s), SOURCE)
                    | bit(conducts(s), CONDUCTOR)
                    | bit(measurable(s), MEASURED)
            })
            .collect()
    });
    TRAITS[usize::from(state)]
}

pub fn is_wire(state: u16) -> bool {
    traits(state) & WIRE != 0
}

/// Like [`is_source`], for hot paths.
pub fn may_give_power(state: u16) -> bool {
    traits(state) & SOURCE != 0
}

/// Whether a comparator reads something from the block: a container's fill, a cake's
/// slices, a composter's level, ...
pub fn is_measurable(state: u16) -> bool {
    traits(state) & MEASURED != 0
}

/// Whether a change nearby makes the block look at its power: dust or anything that
/// [`reacts`].
pub fn listens(state: u16) -> bool {
    traits(state) & (WIRE | REACTS) != 0
}

pub fn wire_power(state: u16) -> u8 {
    prop(state, "power")
        .and_then(|p| p.parse().ok())
        .unwrap_or(0)
}

fn is_on(state: u16, property: &str) -> bool {
    prop(state, property) == Some("true")
}

pub fn is_torch(state: u16) -> bool {
    matches!(
        name(state),
        "minecraft:redstone_torch" | "minecraft:redstone_wall_torch"
    )
}

pub fn is_repeater(state: u16) -> bool {
    name(state) == "minecraft:repeater"
}

pub fn is_comparator(state: u16) -> bool {
    name(state) == "minecraft:comparator"
}

pub fn is_observer(state: u16) -> bool {
    name(state) == "minecraft:observer"
}

/// Repeaters and comparators: they take power at the back and give it at the front.
pub fn is_diode(state: u16) -> bool {
    is_repeater(state) || is_comparator(state)
}

fn is_pressure_plate(state: u16) -> bool {
    name(state).ends_with("_pressure_plate")
}

/// The side a lever, button or torch hangs on, pointing from it to its support.
pub fn attached_to(state: u16) -> Option<Dir> {
    let n = name(state);
    if n == "minecraft:redstone_torch" {
        return Some(Dir::Down);
    }
    if n == "minecraft:redstone_wall_torch" {
        return super::facing(state).map(Dir::opposite);
    }
    match prop(state, "face")? {
        "floor" => Some(Dir::Down),
        "ceiling" => Some(Dir::Up),
        _ => super::facing(state).map(Dir::opposite),
    }
}

/// Whether a block gives off redstone power of its own.
pub fn is_source(state: u16) -> bool {
    let n = name(state);
    n == "minecraft:redstone_block"
        || n == "minecraft:lever"
        || block_has_tag(state, "minecraft:buttons")
        || is_pressure_plate(state)
        || is_torch(state)
        || is_diode(state)
        || is_observer(state)
        || n == "minecraft:redstone_wire"
        || n == "minecraft:jukebox"
        || n == "minecraft:daylight_detector"
        || n == "minecraft:detector_rail"
        || block_has_tag(state, "minecraft:lightning_rods")
        || n == "minecraft:lectern"
        || n == "minecraft:trapped_chest"
        || is_sensor(state)
}

/// Blocks that sense something other than redstone and give power for it.
fn is_sensor(state: u16) -> bool {
    matches!(
        name(state),
        "minecraft:tripwire_hook"
            | "minecraft:target"
            | "minecraft:sculk_sensor"
            | "minecraft:calibrated_sculk_sensor"
    )
}

/// The side of a calibrated sculk sensor with the amethyst, which takes a signal and
/// gives none.
fn is_input_side(state: u16, to: Dir) -> bool {
    name(state) == "minecraft:calibrated_sculk_sensor"
        && super::facing(state).map(Dir::opposite) == Some(to)
}

/// Whether a block carries power: solid and opaque, with the exceptions the wiki lists
/// (Conductivity).
pub fn is_conductor(state: u16) -> bool {
    traits(state) & CONDUCTOR != 0
}

fn conducts(state: u16) -> bool {
    let n = name(state);
    if matches!(
        n,
        "minecraft:soul_sand"
            | "minecraft:mud"
            | "minecraft:mangrove_roots"
            | "minecraft:slime_block"
            | "minecraft:redstone_lamp"
            | "minecraft:target"
            | "minecraft:barrier"
            | "minecraft:packed_ice"
            | "minecraft:blue_ice"
    ) {
        return true;
    }
    if matches!(
        n,
        "minecraft:redstone_block"
            | "minecraft:observer"
            | "minecraft:piston"
            | "minecraft:sticky_piston"
            | "minecraft:tnt"
            | "minecraft:glowstone"
            | "minecraft:composter"
            | "minecraft:honey_block"
            | "minecraft:hopper"
            | "minecraft:ice"
            | "minecraft:frosted_ice"
            | "minecraft:tinted_glass"
            | "minecraft:farmland"
            | "minecraft:dirt_path"
            | "minecraft:enchanting_table"
            | "minecraft:decorated_pot"
    ) || n.ends_with("copper_bulb")
        || n.ends_with("copper_grate")
        || block_has_tag(state, "minecraft:leaves")
    {
        return false;
    }
    is_full_cube(state)
        && (BlockInfo::of(state).light_filter == 15
            || block_has_tag(state, "minecraft:slabs") // a double one
            || block_has_tag(state, "minecraft:shulker_boxes"))
}

/// The blocks the wiki lists as measurable (Redstone Comparator, "Measure block state").
fn measurable(state: u16) -> bool {
    let n = name(state);
    block_has_tag(state, "minecraft:shulker_boxes")
        || block_has_tag(state, "minecraft:beehives")
        || block_has_tag(state, "minecraft:candle_cakes")
        || [
            "command_block",
            "copper_bulb",
            "copper_golem_statue",
            "_shelf",
            "cauldron",
            "copper_chest",
        ]
        .iter()
        .any(|end| n.ends_with(end))
        || matches!(
            n,
            "minecraft:chest"
                | "minecraft:trapped_chest"
                | "minecraft:barrel"
                | "minecraft:hopper"
                | "minecraft:dropper"
                | "minecraft:dispenser"
                | "minecraft:furnace"
                | "minecraft:smoker"
                | "minecraft:blast_furnace"
                | "minecraft:brewing_stand"
                | "minecraft:cake"
                | "minecraft:chiseled_bookshelf"
                | "minecraft:composter"
                | "minecraft:crafter"
                | "minecraft:creaking_heart"
                | "minecraft:decorated_pot"
                | "minecraft:detector_rail"
                | "minecraft:end_portal_frame"
                | "minecraft:jukebox"
                | "minecraft:lectern"
                | "minecraft:respawn_anchor"
                | "minecraft:sculk_sensor"
                | "minecraft:calibrated_sculk_sensor"
        )
}

/// The output side of a repeater or comparator: they face their input.
pub fn diode_output(state: u16) -> Option<Dir> {
    super::facing(state).map(Dir::opposite)
}

/// Weak power `state` gives the block in direction `to`.
pub fn weak(state: u16, to: Dir) -> u8 {
    let n = name(state);
    if n == "minecraft:redstone_block" {
        return MAX_POWER;
    }
    if block_has_tag(state, "minecraft:lightning_rods") || n == "minecraft:lectern" {
        return if is_on(state, "powered") {
            MAX_POWER
        } else {
            0
        };
    }
    if n == "minecraft:lever" || block_has_tag(state, "minecraft:buttons") {
        return if is_on(state, "powered") {
            MAX_POWER
        } else {
            0
        };
    }
    if is_pressure_plate(state) || n == "minecraft:daylight_detector" {
        return plate_power(state);
    }
    if is_sensor(state) {
        return if is_input_side(state, to) {
            0
        } else {
            plate_power(state)
        };
    }
    if n == "minecraft:detector_rail" {
        return if is_on(state, "powered") {
            MAX_POWER
        } else {
            0
        };
    }
    if is_torch(state) {
        let lit = is_on(state, "lit");
        return if lit && Some(to) != attached_to(state) {
            MAX_POWER
        } else {
            0
        };
    }
    if is_repeater(state) {
        return if is_on(state, "powered") && Some(to) == diode_output(state) {
            MAX_POWER
        } else {
            0
        };
    }
    if is_observer(state) {
        // An observer faces what it watches and pulses out of its back.
        return if is_on(state, "powered") && super::facing(state).map(Dir::opposite) == Some(to) {
            MAX_POWER
        } else {
            0
        };
    }
    if is_wire(state) {
        return match to {
            Dir::Up => 0,
            Dir::Down => wire_power(state),
            side => {
                if prop(state, side.name()).is_some_and(|c| c != "none") {
                    wire_power(state)
                } else {
                    0
                }
            }
        };
    }
    0
}

/// Strong power `state` gives the block in direction `to`, which passes on to dust.
pub fn strong(state: u16, to: Dir) -> u8 {
    let n = name(state);
    // A lectern turning a page powers the block under it.
    if n == "minecraft:lectern" {
        return if to == Dir::Down { weak(state, to) } else { 0 };
    }
    // A tripwire hook powers what it hangs on, a sculk sensor what it stands on.
    if n == "minecraft:tripwire_hook" {
        return if super::facing(state).map(Dir::opposite) == Some(to) {
            weak(state, to)
        } else {
            0
        };
    }
    if n == "minecraft:sculk_sensor" || n == "minecraft:calibrated_sculk_sensor" {
        return if to == Dir::Down { weak(state, to) } else { 0 };
    }
    // A struck lightning rod powers the block it stands on or hangs from.
    if block_has_tag(state, "minecraft:lightning_rods") {
        return if super::facing(state).is_some_and(|f| f.opposite() == to) {
            weak(state, to)
        } else {
            0
        };
    }
    if n == "minecraft:lever" || block_has_tag(state, "minecraft:buttons") {
        return if Some(to) == attached_to(state) {
            weak(state, to)
        } else {
            0
        };
    }
    if is_pressure_plate(state) || n == "minecraft:detector_rail" {
        return if to == Dir::Down { weak(state, to) } else { 0 };
    }
    if is_torch(state) {
        return if to == Dir::Up { weak(state, to) } else { 0 };
    }
    if is_repeater(state) || is_wire(state) || is_observer(state) {
        return weak(state, to);
    }
    0
}

fn plate_power(state: u16) -> u8 {
    match prop(state, "power") {
        Some(p) => p.parse().unwrap_or(0),
        None => {
            if is_on(state, "powered") {
                MAX_POWER
            } else {
                0
            }
        }
    }
}

/// Whether dust running towards `side` points at the block `state` there: other dust
/// and power sources, but repeaters only along their axis and observers only where they
/// give power.
fn dust_points_at(state: u16, side: Dir) -> bool {
    if is_repeater(state) {
        return super::facing(state).is_some_and(|f| f == side || f == side.opposite());
    }
    if is_observer(state) {
        return super::facing(state) == Some(side);
    }
    is_source(state) || name(state) == "minecraft:target"
}

/// Up to eight positions: the dust a piece of dust has to do with.
#[derive(Clone, Copy)]
pub struct Links {
    at: [BlockPos; 8],
    count: usize,
}

impl Links {
    fn new(pos: BlockPos) -> Links {
        Links {
            at: [pos; 8],
            count: 0,
        }
    }

    fn push(&mut self, pos: BlockPos) {
        self.at[self.count] = pos;
        self.count += 1;
    }

    pub fn iter(&self) -> impl Iterator<Item = BlockPos> + '_ {
        self.at[..self.count].iter().copied()
    }
}

/// The dust that dust at `pos` passes power to: beside it, up any block beside it unless
/// something solid lies on the dust, and down a step, but only off a block that
/// conducts (dust on glass, glowstone or a slab gives nothing down).
pub fn wire_feeds(pos: BlockPos, get: &mut impl FnMut(BlockPos) -> u16) -> Links {
    wire_links(pos, true, get)
}

/// The dust that passes power to dust at `pos`; the other way round from
/// [`wire_feeds`].
pub fn wire_fed_by(pos: BlockPos, get: &mut impl FnMut(BlockPos) -> u16) -> Links {
    wire_links(pos, false, get)
}

fn wire_links(pos: BlockPos, outwards: bool, get: &mut impl FnMut(BlockPos) -> u16) -> Links {
    let above_open = !is_conductor(get(offset(pos, Dir::Up)));
    let mut links = Links::new(pos);
    for side in Dir::HORIZONTAL {
        let beside = offset(pos, side);
        let state = get(beside);
        if is_wire(state) {
            links.push(beside);
            continue;
        }
        let up = offset(beside, Dir::Up);
        if above_open && (outwards || is_conductor(state)) && is_wire(get(up)) {
            links.push(up);
        }
        let down = offset(beside, Dir::Down);
        if !is_conductor(state)
            && is_wire(get(down))
            && (!outwards || is_conductor(get(offset(pos, Dir::Down))))
        {
            links.push(down);
        }
    }
    links
}

/// Whether dust connects to nothing at all, a dot on the ground.
pub fn is_dot(state: u16) -> bool {
    Dir::HORIZONTAL
        .iter()
        .all(|side| prop(state, side.name()) == Some("none"))
}

/// Dust pointing all four ways.
pub fn as_cross(state: u16) -> u16 {
    Dir::HORIZONTAL
        .iter()
        .fold(state, |s, side| with(s, side.name(), "side"))
}

/// The other shape of dust that connects to nothing: a click turns a cross into a dot
/// and back. `None` if the dust connects to something.
pub fn click_shape(
    state: u16,
    pos: BlockPos,
    get: &mut impl FnMut(BlockPos) -> u16,
) -> Option<u16> {
    let dot = Dir::HORIZONTAL
        .iter()
        .fold(state, |s, side| with(s, side.name(), "none"));
    // Dust that stays a dot has nothing to connect to.
    if wire_shape(dot, pos, get) != dot {
        return None;
    }
    Some(if state == dot { as_cross(state) } else { dot })
}

/// The dust's state with its side connections worked out: `up` where it climbs a
/// block, `side` where it runs into something, `none` elsewhere. Dust pointing only one
/// way also reaches out the other way, as a line. Dust with nothing to connect to is a
/// cross, unless it is a dot already.
pub fn wire_shape(state: u16, pos: BlockPos, get: &mut impl FnMut(BlockPos) -> u16) -> u16 {
    let above_open = !is_conductor(get(offset(pos, Dir::Up)));
    let mut sides = [("none", Dir::North); 4];
    for (i, side) in Dir::HORIZONTAL.into_iter().enumerate() {
        let beside = offset(pos, side);
        let next = get(beside);
        let connection = if above_open && !is_wire(next) && is_wire(get(offset(beside, Dir::Up))) {
            // It only climbs a face that holds it (not a slab's side, say).
            if super::sturdy(next, side.opposite()) {
                "up"
            } else {
                "side"
            }
        } else if is_wire(next)
            || dust_points_at(next, side)
            || (!is_conductor(next) && is_wire(get(offset(beside, Dir::Down))))
        {
            "side"
        } else {
            "none"
        };
        sides[i] = (connection, side);
    }
    let mut connected = sides.iter().filter(|(c, _)| *c != "none").map(|&(_, d)| d);
    match (connected.next(), connected.next()) {
        (None, _) => {
            return if is_dot(state) {
                state
            } else {
                as_cross(state)
            };
        }
        (Some(only), None) => {
            if let Some(entry) = sides.iter_mut().find(|(_, d)| *d == only.opposite()) {
                entry.0 = "side";
            }
        }
        _ => {}
    }
    sides.iter().fold(state, |s, &(connection, side)| {
        with(s, side.name(), connection)
    })
}

/// Whether redstone logic cares about this block: it gives, carries or uses power.
pub fn is_component(state: u16) -> bool {
    is_source(state) || reacts(state)
}

/// Whether a block changes when powered.
pub fn reacts(state: u16) -> bool {
    traits(state) & REACTS != 0
}

fn answers_power(state: u16) -> bool {
    let n = name(state);
    super::is_door(state)
        || block_has_tag(state, "minecraft:trapdoors")
        || block_has_tag(state, "minecraft:fence_gates")
        || n == "minecraft:redstone_lamp"
        || n == "minecraft:tnt"
        || n.ends_with("copper_bulb")
        || n.ends_with("_shelf")
        || is_torch(state)
        || is_diode(state)
        || super::piston::is_piston(state)
        || matches!(
            n,
            "minecraft:hopper"
                | "minecraft:dropper"
                | "minecraft:dispenser"
                | "minecraft:crafter"
                | "minecraft:note_block"
                | "minecraft:bell"
                | "minecraft:powered_rail"
                | "minecraft:activator_rail"
        )
}

/// The repeater's delay in game ticks (one to four redstone ticks).
pub fn repeater_delay(state: u16) -> u64 {
    prop(state, "delay")
        .and_then(|d| d.parse::<u64>().ok())
        .unwrap_or(1)
        * 2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(name: &str) -> u16 {
        BlockInfo::by_name(name).unwrap().default_state
    }

    #[test]
    fn sources_and_conductors() {
        assert!(is_conductor(state("minecraft:stone")));
        assert!(!is_conductor(state("minecraft:glass")));
        assert!(!is_conductor(state("minecraft:redstone_block")));
        assert_eq!(weak(state("minecraft:redstone_block"), Dir::North), 15);
        assert_eq!(strong(state("minecraft:redstone_block"), Dir::North), 0);
        // A standing torch powers everything but its support, and strongly only up.
        let torch = state("minecraft:redstone_torch");
        assert_eq!(weak(torch, Dir::North), 15);
        assert_eq!(weak(torch, Dir::Down), 0);
        assert_eq!(strong(torch, Dir::Up), 15);
        assert_eq!(strong(torch, Dir::North), 0);
    }

    #[test]
    fn conductors_have_their_exceptions() {
        for n in ["slime_block", "soul_sand", "mud", "redstone_lamp", "target"] {
            assert!(is_conductor(state(&format!("minecraft:{n}"))), "{n}");
        }
        for n in [
            "observer",
            "piston",
            "glowstone",
            "honey_block",
            "tnt",
            "ice",
            "oak_leaves",
            "copper_bulb",
            "oak_slab",
            "farmland",
        ] {
            assert!(!is_conductor(state(&format!("minecraft:{n}"))), "{n}");
        }
        let double = with(state("minecraft:oak_slab"), "type", "double");
        assert!(is_conductor(double));
    }

    #[test]
    fn dust_climbs_any_block_but_only_feeds_down_off_conductors() {
        let low = BlockPos::new(0, 0, 0);
        let step = BlockPos::new(1, 0, 0);
        let high = BlockPos::new(1, 1, 0);
        let wire = state("minecraft:redstone_wire");
        let view = |step_state: u16, roof: u16| {
            move |p: BlockPos| {
                if p == low || p == high {
                    wire
                } else if p == step {
                    step_state
                } else if p == offset(low, Dir::Up) {
                    roof
                } else {
                    levitas_registry::block::AIR
                }
            }
        };
        let stone = state("minecraft:stone");
        let glass = state("minecraft:glass");
        let has = |l: Links, p: BlockPos| l.iter().any(|q| q == p);
        let mut on_stone = view(stone, 0);
        assert!(has(wire_feeds(low, &mut on_stone), high));
        assert!(has(wire_feeds(high, &mut on_stone), low));
        assert!(has(wire_fed_by(low, &mut on_stone), high));
        let shape = wire_shape(wire, low, &mut on_stone);
        assert_eq!(prop(shape, "east"), Some("up"));
        let mut on_glass = view(glass, 0);
        assert!(has(wire_feeds(low, &mut on_glass), high));
        assert!(!has(wire_feeds(high, &mut on_glass), low));
        assert!(!has(wire_fed_by(low, &mut on_glass), high));
        // A solid block over the lower dust cuts the link; a slab does not.
        let mut cut = view(stone, stone);
        assert!(!has(wire_feeds(low, &mut cut), high));
        assert!(!has(wire_feeds(high, &mut cut), low));
        let mut slab = view(stone, state("minecraft:oak_slab"));
        assert!(has(wire_feeds(low, &mut slab), high));
    }

    #[test]
    fn lone_dust_is_a_cross_or_a_dot() {
        let pos = BlockPos::new(0, 0, 0);
        let mut nothing = |_: BlockPos| levitas_registry::block::AIR;
        let dot = state("minecraft:redstone_wire");
        assert!(is_dot(dot));
        let cross = click_shape(dot, pos, &mut nothing).unwrap();
        assert_eq!(cross, as_cross(dot));
        assert_eq!(wire_shape(cross, pos, &mut nothing), cross);
        assert_eq!(wire_shape(dot, pos, &mut nothing), dot);
        assert_eq!(click_shape(cross, pos, &mut nothing), Some(dot));
        // A lamp beside it does not draw it; a lever does.
        let mut lamp = |p: BlockPos| {
            if p == offset(pos, Dir::East) {
                state("minecraft:redstone_lamp")
            } else {
                0
            }
        };
        assert_eq!(wire_shape(dot, pos, &mut lamp), dot);
        let mut lever = |p: BlockPos| {
            if p == offset(pos, Dir::East) {
                state("minecraft:lever")
            } else {
                0
            }
        };
        let line = wire_shape(dot, pos, &mut lever);
        assert_eq!(prop(line, "east"), Some("side"));
        assert_eq!(prop(line, "west"), Some("side"));
        assert_eq!(prop(line, "north"), Some("none"));
        assert_eq!(click_shape(line, pos, &mut lever), None);
    }

    #[test]
    fn repeaters_send_power_away_from_their_input() {
        let repeater = with(state("minecraft:repeater"), "facing", "north");
        let on = with(repeater, "powered", "true");
        assert_eq!(weak(on, Dir::South), 15);
        assert_eq!(weak(on, Dir::North), 0);
        assert_eq!(strong(on, Dir::South), 15);
    }
}
