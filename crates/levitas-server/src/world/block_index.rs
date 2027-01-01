//! Where the blocks that watch their surroundings are: pressure plates, tripwires and
//! buttons (which entities touch), sculk sensors and shriekers (which hear vibrations),
//! daylight detectors, hoppers, portals and End gateways, and heads, which clients only
//! draw with a block entity. Kept by chunk as blocks change and chunks come and go, so
//! nothing has to look through blocks for them each tick, and a world without any
//! spends nothing.

use std::sync::OnceLock;

use levitas_registry::STATE_BLOCK;

use super::regions::{share_list, Route, Shares};
use super::*;
use crate::blocks::{self, Dir};

/// What a block watches for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Watch {
    /// Entities touching it: pressure plates, tripwire and wooden buttons.
    Touch = 1,
    /// Vibrations: sculk sensors.
    Sensor = 2,
    /// Sculk shriekers.
    Shrieker = 3,
    /// The sky: daylight detectors.
    Detector = 4,
    /// Containers and items: hoppers.
    Hopper = 5,
    /// Who goes through: End gateways (`gateways.rs`).
    Gateway = 6,
    /// Nothing, but clients need a block entity to draw them: heads.
    Drawn = 7,
    /// Entities touching it, which it takes to another dimension.
    NetherPortal = 8,
    /// The same; clients need a block entity to draw it, too.
    EndPortal = 9,
    /// Players near them: vaults.
    Vault = 10,
}

const KINDS: usize = 10;

/// The order in which hoppers have their turns.
fn in_turn(p: &BlockPos) -> (i32, i32, i32) {
    (p.x, p.z, p.y)
}

type Places = HashMap<(i32, i32), HashSet<BlockPos>>;

/// The watching blocks of the loaded chunks.
#[derive(Debug, Default)]
pub(super) struct BlockIndex {
    places: [Places; KINDS],
    /// The hoppers in a fixed order, while none came or went.
    hoppers: Option<Vec<BlockPos>>,
    /// Tripwires and hooks that came or went, with what was there before and after,
    /// for `tripwire.rs` to look at in the same tick.
    pub(super) wires: Vec<(BlockPos, u16, u16)>,
}

/// What each block state watches for (0: nothing).
fn table() -> &'static [u8] {
    static TABLE: OnceLock<Vec<u8>> = OnceLock::new();
    TABLE.get_or_init(|| {
        (0..STATE_BLOCK.len())
            .map(|state| {
                let state = state as u16;
                let name = blocks::name(state);
                if name.ends_with("_pressure_plate")
                    || name == "minecraft:tripwire"
                    || block_has_tag(state, "minecraft:wooden_buttons")
                {
                    Watch::Touch as u8
                } else if name == "minecraft:sculk_sensor"
                    || name == "minecraft:calibrated_sculk_sensor"
                {
                    Watch::Sensor as u8
                } else if name == "minecraft:sculk_shrieker" {
                    Watch::Shrieker as u8
                } else if name == "minecraft:daylight_detector" {
                    Watch::Detector as u8
                } else if name == "minecraft:hopper" {
                    Watch::Hopper as u8
                } else if name == "minecraft:end_gateway" {
                    Watch::Gateway as u8
                } else if is_head(name) {
                    Watch::Drawn as u8
                } else if name == "minecraft:nether_portal" {
                    Watch::NetherPortal as u8
                } else if name == "minecraft:end_portal" {
                    Watch::EndPortal as u8
                } else if name == "minecraft:vault" {
                    Watch::Vault as u8
                } else {
                    0
                }
            })
            .collect()
    })
}

/// A mob's or player's head, on the floor or a wall.
fn is_head(name: &str) -> bool {
    (name.ends_with("_head") && name != "minecraft:piston_head") || name.ends_with("_skull")
}

fn watch_of(state: u16) -> u8 {
    table().get(usize::from(state)).copied().unwrap_or(0)
}

impl BlockIndex {
    fn of(&self, kind: Watch) -> &Places {
        &self.places[kind as usize - 1]
    }

    /// Whether no loaded chunk has any block of this kind.
    pub(super) fn is_empty(&self, kind: Watch) -> bool {
        self.of(kind).is_empty()
    }

    /// Those in one chunk.
    pub(super) fn in_chunk(&self, kind: Watch, chunk: (i32, i32)) -> Option<&HashSet<BlockPos>> {
        self.of(kind).get(&chunk)
    }

    /// The loaded chunks with any of them.
    pub(super) fn chunks_with(&self, kind: Watch) -> Vec<(i32, i32)> {
        self.of(kind).keys().copied().collect()
    }

    /// All of them, in any order.
    pub(super) fn all(&self, kind: Watch) -> Vec<BlockPos> {
        self.of(kind).values().flatten().copied().collect()
    }

    /// Those whose middle is within `radius` blocks of `at`, in any order.
    pub(super) fn near(&self, kind: Watch, at: [f64; 3], radius: f64) -> Vec<BlockPos> {
        let places = self.of(kind);
        let mut found = Vec::new();
        if places.is_empty() {
            return found;
        }
        let chunk = |v: f64| (v / 16.0).floor() as i32;
        for cx in chunk(at[0] - radius)..=chunk(at[0] + radius) {
            for cz in chunk(at[2] - radius)..=chunk(at[2] + radius) {
                let Some(here) = places.get(&(cx, cz)) else {
                    continue;
                };
                found.extend(here.iter().copied().filter(|p| {
                    let d = [
                        f64::from(p.x) + 0.5 - at[0],
                        f64::from(p.y) + 0.5 - at[1],
                        f64::from(p.z) + 0.5 - at[2],
                    ];
                    d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= radius * radius
                }));
            }
        }
        found
    }

    /// A block at `pos` went from `old` to `new`.
    pub(super) fn changed(&mut self, pos: BlockPos, old: u16, new: u16) {
        if old == new {
            return;
        }
        if super::tripwire::came_or_went(old, new) {
            self.wires.push((pos, old, new));
        }
        let (old, new) = (watch_of(old), watch_of(new));
        if old == new {
            return;
        }
        let chunk = pos.chunk();
        if old != 0 {
            self.hoppers = None;
            let places = &mut self.places[usize::from(old) - 1];
            if let Some(here) = places.get_mut(&chunk) {
                here.remove(&pos);
                if here.is_empty() {
                    places.remove(&chunk);
                }
            }
        }
        if new != 0 {
            self.add(pos, new);
        }
    }

    /// The hoppers to run this tick, west to east. They are given back afterwards.
    pub(super) fn take_hoppers(&mut self) -> Vec<BlockPos> {
        if self.is_empty(Watch::Hopper) {
            return Vec::new();
        }
        self.hoppers.take().unwrap_or_else(|| {
            let mut all = self.all(Watch::Hopper);
            all.sort_unstable_by_key(in_turn);
            all
        })
    }

    /// The list from `take_hoppers`, for the next tick.
    pub(super) fn give_back_hoppers(&mut self, all: Vec<BlockPos>) {
        if self
            .of(Watch::Hopper)
            .values()
            .map(HashSet::len)
            .sum::<usize>()
            == all.len()
        {
            self.hoppers = Some(all);
        }
    }

    fn add(&mut self, pos: BlockPos, kind: u8) {
        if kind == Watch::Hopper as u8 {
            self.hoppers = None;
        }
        self.places[usize::from(kind) - 1]
            .entry(pos.chunk())
            .or_default()
            .insert(pos);
    }

    fn forget(&mut self, chunk: (i32, i32)) {
        self.hoppers = None;
        for places in &mut self.places {
            places.remove(&chunk);
        }
    }
}

impl World {
    /// A watching block among the cells the box from `min` to `max` reaches into that
    /// also passes `test`. A look-up per chunk where there are none.
    pub(super) fn watched_in(
        &self,
        kind: Watch,
        min: [f64; 3],
        max: [f64; 3],
        test: impl Fn(BlockPos, u16) -> bool,
    ) -> Option<BlockPos> {
        if self.block_index.is_empty(kind) {
            return None;
        }
        let lo = min.map(|v| v.floor() as i32);
        let hi = max.map(|v| (v - 1e-7).floor() as i32);
        for cx in lo[0] >> 4..=hi[0] >> 4 {
            for cz in lo[2] >> 4..=hi[2] >> 4 {
                let Some(here) = self.block_index.in_chunk(kind, (cx, cz)) else {
                    continue;
                };
                for x in lo[0].max(cx * 16)..=hi[0].min(cx * 16 + 15) {
                    for z in lo[2].max(cz * 16)..=hi[2].min(cz * 16 + 15) {
                        for y in lo[1]..=hi[1] {
                            let pos = BlockPos::new(x, y, z);
                            if here.contains(&pos)
                                && self.loaded_block(pos).is_some_and(|s| test(pos, s))
                            {
                                return Some(pos);
                            }
                        }
                    }
                }
            }
        }
        None
    }
}

/// A chunk came into memory: the watching blocks in it are noted.
pub(super) fn chunk_loaded(w: &mut World, chunk: (i32, i32)) {
    w.block_index.forget(chunk);
    let Some(c) = w.chunks.get(&chunk) else {
        return;
    };
    for (s, section) in c.sections().iter().enumerate() {
        if section.is_empty() || !section.blocks().may_contain_any(|v| watch_of(v) != 0) {
            continue;
        }
        for i in 0..4096 {
            let state = section.blocks().get(i);
            if watch_of(state) == 0 {
                continue;
            }
            let pos = BlockPos::new(
                chunk.0 * 16 + (i % 16) as i32,
                MIN_Y + (s * 16 + i / 256) as i32,
                chunk.1 * 16 + (i / 16 % 16) as i32,
            );
            w.block_index.add(pos, watch_of(state));
        }
    }
}

/// A chunk left memory.
pub(super) fn chunk_unloaded(w: &mut World, chunk: (i32, i32)) {
    w.block_index.forget(chunk);
}

/// The centre of the block at `pos`.
pub(super) fn centre(pos: BlockPos) -> [f64; 3] {
    [pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5)
}

/// The block a point lies in.
pub(super) fn cell_of(at: [f64; 3]) -> BlockPos {
    let [x, y, z] = at.map(|v| v.floor() as i32);
    BlockPos::new(x, y, z)
}

/// The block `steps` blocks from `pos` in direction `dir`.
pub(super) fn step_by(pos: BlockPos, dir: Dir, steps: i32) -> BlockPos {
    let [x, y, z] = dir.step();
    BlockPos::new(pos.x + x * steps, pos.y + y * steps, pos.z + z * steps)
}

impl Shares for BlockIndex {
    fn share(&mut self, route: &Route) -> Vec<Self> {
        let mut parts: Vec<Self> = (0..route.parts).map(|_| Self::default()).collect();
        for (kind, places) in self.places.iter_mut().enumerate() {
            for (chunk, there) in places.extract_if(|&chunk, _| route.chunk(chunk) > 0) {
                parts[route.chunk(chunk) - 1].places[kind].insert(chunk, there);
            }
        }
        if let Some(hoppers) = &mut self.hoppers {
            let hoppers = share_list(hoppers, route, |&pos| route.block(pos));
            for (part, hoppers) in parts.iter_mut().zip(hoppers) {
                part.hoppers = Some(hoppers);
            }
        }
        let wires = share_list(&mut self.wires, route, |&(pos, ..)| route.block(pos));
        for (part, wires) in parts.iter_mut().zip(wires) {
            part.wires = wires;
        }
        parts
    }

    fn rejoin(&mut self, part: Self) {
        for (mine, back) in self.places.iter_mut().zip(part.places) {
            mine.extend(back);
        }
        self.hoppers = match (self.hoppers.take(), part.hoppers) {
            (Some(mut all), Some(back)) => {
                all.extend(back);
                all.sort_by_key(in_turn);
                Some(all)
            }
            _ => None,
        };
        self.wires.extend(part.wires);
    }
}
