//! Chorus plants and flowers: what holds them up and which way a plant's branches show,
//! following the Minecraft Wiki ("Chorus Plant", "Chorus Flower").

use levitas_protocol::BlockPos;
use levitas_registry::block_has_tag;

use super::{name, offset, with_bool, Dir};
use levitas_world::is_air;

pub fn is_plant(state: u16) -> bool {
    name(state) == "minecraft:chorus_plant"
}

pub fn is_flower(state: u16) -> bool {
    name(state) == "minecraft:chorus_flower"
}

fn holds_plant(state: u16) -> bool {
    is_plant(state) || block_has_tag(state, "minecraft:supports_chorus_plant")
}

/// A flower stands on end stone or a plant, or hangs beside exactly one plant with air
/// below.
pub fn flower_survives(pos: BlockPos, get: &mut impl FnMut(BlockPos) -> u16) -> bool {
    let below = get(offset(pos, Dir::Down));
    if is_plant(below) || block_has_tag(below, "minecraft:supports_chorus_flower") {
        return true;
    }
    is_air(below)
        && Dir::HORIZONTAL
            .into_iter()
            .filter(|&d| is_plant(get(offset(pos, d))))
            .count()
            == 1
}

/// A plant stands on end stone or another, or reaches out from one beside it that does.
/// Where it branches sideways it must not be closed in from above and below.
pub fn plant_survives(pos: BlockPos, get: &mut impl FnMut(BlockPos) -> u16) -> bool {
    let below = get(offset(pos, Dir::Down));
    let above = get(offset(pos, Dir::Up));
    let mut beside = false;
    let mut held = false;
    for d in Dir::HORIZONTAL {
        let side = offset(pos, d);
        if is_plant(get(side)) {
            beside = true;
            held |= holds_plant(get(offset(side, Dir::Down)));
        }
    }
    if beside && !is_air(below) && !is_air(above) {
        return false;
    }
    held || holds_plant(below)
}

/// A plant with its arms towards the plants, flowers and end stone around it.
pub fn connected(state: u16, pos: BlockPos, get: &mut impl FnMut(BlockPos) -> u16) -> u16 {
    let mut s = state;
    for d in Dir::ALL {
        let near = get(offset(pos, d));
        let joins = is_plant(near)
            || is_flower(near)
            || (d == Dir::Down && block_has_tag(near, "minecraft:supports_chorus_plant"));
        s = with_bool(s, d.name(), joins);
    }
    s
}
