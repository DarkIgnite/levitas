//! Keeping sky light and block light right as blocks change.
//!
//! Light spreads from sources one block at a time, losing at least one level per step and
//! more through blocks that filter light (water, leaves). Sky light also falls straight
//! down without loss through fully clear blocks. A change runs in two passes, both
//! breadth-first: first light that may have come through the changed block is removed,
//! then light is spread again from every source next to the cleared region and from the
//! new block itself.
//!
//! Some blocks that let light in are solid on one side: a bottom slab's underside, the
//! back and bottom of stairs. Light does not pass through such a full face, in either
//! direction, so a bottom slab shades the block beneath it but not the ones beside it.

use crate::chunks::Chunks;
use crate::hash::HashMap;
use std::collections::VecDeque;
use std::sync::OnceLock;

use levitas_registry::{block, BlockInfo, BLOCK_STATE_COUNT};

use crate::chunk::{Chunk, MAX_Y, MIN_Y};
use crate::light::{ChunkLight, LightLayer};

const DIRECTIONS: [(i32, i32, i32); 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (-1, 0, 0),
    (1, 0, 0),
    (0, 0, -1),
    (0, 0, 1),
];

/// What light asks about a block state, worked out once for all of them.
struct Row {
    emission: u8,
    filter: u8,
    faces: u8,
}

fn row(state: u16) -> &'static Row {
    static TABLE: OnceLock<Vec<Row>> = OnceLock::new();
    let row = |s| Row {
        emission: emission_of(s),
        filter: BlockInfo::of(s).light_filter,
        faces: faces_of(s),
    };
    &TABLE.get_or_init(|| (0..BLOCK_STATE_COUNT as u16).map(row).collect())[usize::from(state)]
}

/// Light a block gives off in `state`. Blocks that switch on and off (furnaces,
/// redstone lamps, candles) give off light only while lit.
pub fn emission(state: u16) -> u8 {
    row(state).emission
}

fn emission_of(state: u16) -> u8 {
    let info = BlockInfo::of(state);
    if info.name == "minecraft:respawn_anchor" {
        // 3 with the first charge, 4 more with each other one.
        let charges: Option<u8> = info.property(state, "charges").and_then(|c| c.parse().ok());
        return charges
            .filter(|&c| c > 0)
            .map_or(0, |c| (4 * c - 1).min(15));
    }
    match info.property(state, "lit") {
        Some("false") => 0,
        Some("true") => match info.name {
            "minecraft:furnace" | "minecraft:smoker" | "minecraft:blast_furnace" => 13,
            "minecraft:redstone_lamp" => 15,
            // Copper bulbs grow dimmer as they oxidize.
            name if name.ends_with("copper_bulb") => {
                if name.contains("exposed_") {
                    12
                } else if name.contains("weathered_") {
                    8
                } else if name.contains("oxidized_") {
                    4
                } else {
                    15
                }
            }
            "minecraft:redstone_ore" | "minecraft:deepslate_redstone_ore" => 9,
            name if name.ends_with("candle") => {
                let candles = info.property(state, "candles").and_then(|c| c.parse().ok());
                3 * candles.unwrap_or(1u8)
            }
            name if name.ends_with("candle_cake") => 3,
            _ => info.light_emission,
        },
        _ => info.light_emission,
    }
}

/// How much light a block in `state` takes away as light passes into it.
pub fn filter(state: u16) -> u8 {
    row(state).filter
}

/// Bit for each of [`DIRECTIONS`] whose face of a block in `state` is solid all over
/// though the block lets light in elsewhere.
pub fn full_faces(state: u16) -> u8 {
    row(state).faces
}

fn faces_of(state: u16) -> u8 {
    const DOWN: u8 = 1;
    const UP: u8 = 2;
    let info = BlockInfo::of(state);
    if info.light_filter >= 15 {
        return 0;
    }
    let name = info.name;
    let half = |top: &str| match info.property(state, "half") {
        Some(h) if h == top => UP,
        _ => DOWN,
    };
    if name.ends_with("_slab") {
        return match info.property(state, "type") {
            Some("top") => UP,
            Some("double") => 0x3F,
            _ => DOWN,
        };
    }
    if name.ends_with("_stairs") {
        // Bits 2..=5: west, east, north, south.
        let side = |d: &str| match d {
            "west" => 1 << 2,
            "east" => 1 << 3,
            "north" => 1 << 4,
            _ => 1 << 5,
        };
        let facing = info.property(state, "facing").unwrap_or("north");
        let (left, right) = match facing {
            "north" => ("west", "east"),
            "east" => ("north", "south"),
            "south" => ("east", "west"),
            _ => ("south", "north"),
        };
        let back = match info.property(state, "shape") {
            Some("straight") | None => side(facing),
            Some("inner_left") => side(facing) | side(left),
            Some("inner_right") => side(facing) | side(right),
            _ => 0,
        };
        return half("top") | back;
    }
    match name {
        "minecraft:farmland" | "minecraft:dirt_path" => DOWN,
        _ => 0,
    }
}

/// Whether light can go from a block in `from` to its neighbour `to` in direction `d`
/// (an index into [`DIRECTIONS`]).
fn passes(from: u16, to: u16, d: usize) -> bool {
    full_faces(from) & (1 << d) == 0 && full_faces(to) & (1 << (d ^ 1)) == 0
}

/// The local x/z of a chunk's border column `i` and of the column across from it.
type BorderCells = fn(usize) -> ([usize; 2], [usize; 2]);

/// Which light: from the sky, or from blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Sky,
    Block,
}

/// Queues reused between updates, and the sections whose light changed.
#[derive(Default)]
pub struct LightEngine {
    remove: VecDeque<([i32; 3], u8)>,
    spread: VecDeque<([i32; 3], u8)>,
    /// Chunks with changed light: bit `i` of each mask is light section `i` (the
    /// protocol's numbering, starting one section below the world), for sky and block.
    changed: HashMap<(i32, i32), (u64, u64)>,
}

impl LightEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates the light around `pos` after its block changed from `old` to `new`.
    /// Chunks that are not loaded are left alone.
    pub fn block_changed(&mut self, chunks: &mut Chunks, pos: [i32; 3], old: u16, new: u16) {
        if emission(old) == emission(new)
            && filter(old) == filter(new)
            && full_faces(old) == full_faces(new)
        {
            return;
        }
        for kind in [Kind::Sky, Kind::Block] {
            self.relight(chunks, pos, kind, new);
        }
    }

    /// Light runs across the borders of a chunk that just loaded, both ways: wherever a
    /// block on one side is at least two levels brighter than the one across from it.
    pub fn chunk_loaded(&mut self, chunks: &mut Chunks, at: (i32, i32)) {
        if !chunks.contains_key(&at) {
            return;
        }
        let (bx, bz) = (at.0 * 16, at.1 * 16);
        // Neighbour offset, then the local x/z of the border column inside and across.
        let sides: [((i32, i32), BorderCells); 4] = [
            ((-1, 0), |i| ([0, i], [15, i])),
            ((1, 0), |i| ([15, i], [0, i])),
            ((0, -1), |i| ([i, 0], [i, 15])),
            ((0, 1), |i| ([i, 15], [i, 0])),
        ];
        for kind in [Kind::Sky, Kind::Block] {
            for ((dx, dz), cells) in sides {
                let Some(across) = chunks.get(&(at.0 + dx, at.1 + dz)) else {
                    continue;
                };
                let here = &chunks[&at];
                let (mine, theirs) = match kind {
                    Kind::Sky => (&here.light.sky, &across.light.sky),
                    Kind::Block => (&here.light.block, &across.light.block),
                };
                for section in 1..mine.len().min(theirs.len()) - 1 {
                    let (a, b) = (&mine[section], &theirs[section]);
                    if let (LightLayer::Uniform(la), LightLayer::Uniform(lb)) = (a, b) {
                        if la.abs_diff(*lb) < 2 {
                            continue;
                        }
                    }
                    let base_y = MIN_Y + (section as i32 - 1) * 16;
                    for i in 0..16 {
                        let ([ax, az], [cx, cz]) = cells(i);
                        for y in 0..16 {
                            let (la, lb) = (a.get(ax, y, az), b.get(cx, y, cz));
                            let world_y = base_y + y as i32;
                            if la >= lb + 2 {
                                self.spread
                                    .push_back(([bx + ax as i32, world_y, bz + az as i32], la));
                            } else if lb >= la + 2 {
                                let (ox, oz) = (bx + dx * 16, bz + dz * 16);
                                self.spread
                                    .push_back(([ox + cx as i32, world_y, oz + cz as i32], lb));
                            }
                        }
                    }
                }
            }
            let mut world = Access {
                chunks,
                changed: &mut self.changed,
                kind,
            };
            spread(&mut self.spread, &mut world);
        }
    }

    /// Sections changed since the last call: `(chunk, sky mask, block mask)`.
    /// Takes in what another engine changed.
    pub fn take_in(&mut self, other: Self) {
        for (chunk, (sky, block)) in other.changed {
            let all = self.changed.entry(chunk).or_default();
            all.0 |= sky;
            all.1 |= block;
        }
    }

    pub fn take_changes(&mut self) -> Vec<((i32, i32), u64, u64)> {
        self.changed
            .drain()
            .map(|(pos, (sky, block))| (pos, sky, block))
            .collect()
    }

    fn relight(&mut self, chunks: &mut Chunks, pos: [i32; 3], kind: Kind, state: u16) {
        let mut world = Access {
            chunks,
            changed: &mut self.changed,
            kind,
        };
        // Take away whatever light was here and everything that depended on it.
        if let Some(level) = world.light(pos).filter(|&l| l > 0) {
            world.set(pos, 0);
            self.remove.push_back((pos, level));
        }
        while let Some((at, level)) = self.remove.pop_front() {
            for (dx, dy, dz) in DIRECTIONS {
                let next = [at[0] + dx, at[1] + dy, at[2] + dz];
                let Some(current) = world.light(next).filter(|&l| l > 0) else {
                    continue;
                };
                let straight_down = kind == Kind::Sky && dy == -1 && level == 15;
                if current < level || (straight_down && current == 15) {
                    world.set(next, 0);
                    self.remove.push_back((next, current));
                    if kind == Kind::Block {
                        let own = world.state(next).map_or(0, emission);
                        if own > 0 {
                            world.set(next, own);
                            self.spread.push_back((next, own));
                        }
                    }
                } else {
                    // Lit from elsewhere: it will spread back into the cleared region.
                    self.spread.push_back((next, current));
                }
            }
        }
        // Light flows back in from the neighbors, and from the block itself.
        for (dx, dy, dz) in DIRECTIONS {
            let next = [pos[0] + dx, pos[1] + dy, pos[2] + dz];
            if let Some(level) = world.light(next).filter(|&l| l > 0) {
                self.spread.push_back((next, level));
            }
        }
        if kind == Kind::Block {
            let own = emission(state);
            if own > world.light(pos).unwrap_or(0) {
                world.set(pos, own);
                self.spread.push_back((pos, own));
            }
        }
        spread(&mut self.spread, &mut world);
    }
}

/// Works out all the light of a chunk that was saved without, as if there were nothing
/// around it; [`LightEngine::chunk_loaded`] then lets light across its borders.
pub fn light_alone(chunk: Chunk, sky: bool) -> Chunk {
    let at = (0, 0);
    let mut chunks = Chunks::default();
    chunks.insert(at, chunk);
    let mut changed = HashMap::default();
    let mut queue = VecDeque::new();
    let chunk = chunks.get_mut(&at).expect("just put in");
    chunk.light = ChunkLight::full_sky();
    chunk.light.block.fill(LightLayer::Uniform(0));
    // How far down daylight falls in each column: the lowest block it reaches.
    let mut lowest = [[MAX_Y + 1; 16]; 16];
    if sky {
        for (x, column) in lowest.iter_mut().enumerate() {
            for (z, lowest) in column.iter_mut().enumerate() {
                let mut above = block::AIR;
                for y in (MIN_Y..=MAX_Y).rev() {
                    let state = chunk.get(x, y, z);
                    // Air is the quick answer; other blocks may stop light of their own kind.
                    let air = state == block::AIR && above == block::AIR;
                    if !air && (filter(state) > 0 || !passes(above, state, 0)) {
                        break;
                    }
                    above = state;
                    *lowest = y;
                }
            }
        }
    }
    let highest = lowest.iter().flatten().copied().max().unwrap_or(MIN_Y);
    let sections = chunk.light.sky.len();
    for (i, layer) in chunk.light.sky.iter_mut().enumerate() {
        let bottom = MIN_Y + (i as i32 - 1) * 16;
        // Above the world there is only sky, and below it nothing.
        let open = sky && (i == sections - 1 || i > 0 && bottom >= highest);
        *layer = LightLayer::Uniform(if open { 15 } else { 0 });
        if open || i == 0 || i == sections - 1 {
            continue;
        }
        for (x, column) in lowest.iter().enumerate() {
            for (z, &lowest) in column.iter().enumerate() {
                for y in lowest.max(bottom)..bottom + 16 {
                    layer.set(x, (y - bottom) as usize, z, 15);
                }
            }
        }
    }
    // Daylight spreads from the lowest lit block, and into columns that are darker beside.
    for x in 0..16usize {
        for z in 0..16usize {
            let mine = lowest[x][z];
            let beside = [
                x.checked_sub(1).map(|x| lowest[x][z]),
                lowest.get(x + 1).map(|c| c[z]),
                z.checked_sub(1).map(|z| lowest[x][z]),
                lowest[x].get(z + 1).copied(),
            ];
            let top = beside.into_iter().flatten().max().unwrap_or(mine);
            for y in mine..top.max(mine + 1).min(MAX_Y + 1) {
                queue.push_back(([x as i32, y, z as i32], 15));
            }
        }
    }
    let mut world = Access {
        chunks: &mut chunks,
        changed: &mut changed,
        kind: Kind::Sky,
    };
    spread(&mut queue, &mut world);
    world.kind = Kind::Block;
    let bright: Vec<bool> = world.chunks[&at]
        .sections()
        .iter()
        .map(|s| s.blocks().may_contain_any(|b| emission(b) > 0))
        .collect();
    for y in MIN_Y..=MAX_Y {
        if !bright[((y - MIN_Y) / 16) as usize] {
            continue;
        }
        for x in 0..16 {
            for z in 0..16 {
                let own = world.state([x, y, z]).map_or(0, emission);
                if own > 0 {
                    world.set([x, y, z], own);
                    queue.push_back(([x, y, z], own));
                }
            }
        }
    }
    spread(&mut queue, &mut world);
    chunks.remove(&at).expect("still there")
}

/// Spreads the light queued in `queue` as far as it reaches.
fn spread(queue: &mut VecDeque<([i32; 3], u8)>, world: &mut Access) {
    let kind = world.kind;
    while let Some((at, _)) = queue.pop_front() {
        // What the cell holds now: removal may have cleared it after it was queued.
        let level = world.light(at).unwrap_or(0);
        if level <= 1 {
            continue;
        }
        let here = world.state(at).unwrap_or(0);
        for (d, (dx, dy, dz)) in DIRECTIONS.into_iter().enumerate() {
            let next = [at[0] + dx, at[1] + dy, at[2] + dz];
            let Some(state) = world.state(next) else {
                continue;
            };
            if !passes(here, state, d) {
                continue;
            }
            let filter = filter(state);
            let new = if kind == Kind::Sky && dy == -1 && level == 15 && filter == 0 {
                15
            } else {
                level.saturating_sub(filter.max(1))
            };
            if new > world.light(next).unwrap_or(15) {
                world.set(next, new);
                if new > 1 {
                    queue.push_back((next, new));
                }
            }
        }
    }
}

/// One kind of light across loaded chunks.
struct Access<'a> {
    chunks: &'a mut Chunks,
    changed: &'a mut HashMap<(i32, i32), (u64, u64)>,
    kind: Kind,
}

impl Access<'_> {
    fn locate(pos: [i32; 3]) -> Option<((i32, i32), usize, [usize; 3])> {
        if !(MIN_Y..=MAX_Y).contains(&pos[1]) {
            return None;
        }
        let section = ((pos[1] - MIN_Y) >> 4) as usize + 1;
        let local = [
            (pos[0] & 15) as usize,
            (pos[1] & 15) as usize,
            (pos[2] & 15) as usize,
        ];
        Some(((pos[0] >> 4, pos[2] >> 4), section, local))
    }

    fn state(&self, pos: [i32; 3]) -> Option<u16> {
        let (chunk, _, [x, _, z]) = Self::locate(pos)?;
        Some(self.chunks.get(&chunk)?.get(x, pos[1], z))
    }

    /// Light at `pos`; `None` outside the world or in a chunk that is not loaded.
    fn light(&self, pos: [i32; 3]) -> Option<u8> {
        let (chunk, section, [x, y, z]) = Self::locate(pos)?;
        let light = &self.chunks.get(&chunk)?.light;
        let layers = match self.kind {
            Kind::Sky => &light.sky,
            Kind::Block => &light.block,
        };
        Some(layers[section].get(x, y, z))
    }

    fn set(&mut self, pos: [i32; 3], level: u8) {
        let Some((chunk_pos, section, [x, y, z])) = Self::locate(pos) else {
            return;
        };
        let Some(chunk) = self.chunks.get_mut(&chunk_pos) else {
            return;
        };
        let layers = match self.kind {
            Kind::Sky => &mut chunk.light.sky,
            Kind::Block => &mut chunk.light.block,
        };
        layers[section].set(x, y, z, level);
        let masks = self.changed.entry(chunk_pos).or_default();
        match self.kind {
            Kind::Sky => masks.0 |= 1 << section,
            Kind::Block => masks.1 |= 1 << section,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paletted::Kind as Palette;

    /// A 3x3 chunk world of stone up to y = 63 with daylight above it, lit as the
    /// generator would.
    fn stone_world() -> Chunks {
        let mut chunks = Chunks::default();
        for cx in -1..=1 {
            for cz in -1..=1 {
                let mut chunk = Chunk::empty(0, Palette::biomes(64));
                for x in 0..16 {
                    for z in 0..16 {
                        for y in MIN_Y..64 {
                            chunk.set(x, y, z, block::STONE);
                        }
                    }
                }
                let mut light = ChunkLight::full_sky();
                // Sections 0..=8 hold y < 64.
                for layer in light.sky.iter_mut().take(9) {
                    *layer = LightLayer::Uniform(0);
                }
                chunk.light = light;
                chunks.insert((cx, cz), chunk);
            }
        }
        chunks
    }

    fn set(engine: &mut LightEngine, chunks: &mut Chunks, pos: [i32; 3], state: u16) {
        let (cx, cz) = (pos[0] >> 4, pos[2] >> 4);
        let old = chunks.get_mut(&(cx, cz)).unwrap().set(
            (pos[0] & 15) as usize,
            pos[1],
            (pos[2] & 15) as usize,
            state,
        );
        engine.block_changed(chunks, pos, old, state);
    }

    fn light(chunks: &Chunks, kind: Kind, pos: [i32; 3]) -> u8 {
        let mut changed = HashMap::default();
        let mut chunks = chunks.clone();
        Access {
            chunks: &mut chunks,
            changed: &mut changed,
            kind,
        }
        .light(pos)
        .unwrap()
    }

    #[test]
    fn torches_light_a_cave_and_take_it_back() {
        let (mut chunks, mut engine) = (stone_world(), LightEngine::new());
        // A tunnel along x at y = 10, crossing a chunk border.
        for x in -8..8 {
            set(&mut engine, &mut chunks, [x, 10, 0], block::AIR);
        }
        assert_eq!(light(&chunks, Kind::Block, [0, 10, 0]), 0);
        set(&mut engine, &mut chunks, [-3, 10, 0], block::TORCH);
        assert_eq!(light(&chunks, Kind::Block, [-3, 10, 0]), 14);
        assert_eq!(light(&chunks, Kind::Block, [2, 10, 0]), 9);
        // Light does not go into the stone.
        assert_eq!(light(&chunks, Kind::Block, [2, 11, 0]), 0);
        assert!(engine
            .take_changes()
            .iter()
            .any(|(pos, _, block)| *pos == (0, 0) && *block != 0));

        set(&mut engine, &mut chunks, [-3, 10, 0], block::AIR);
        assert_eq!(light(&chunks, Kind::Block, [2, 10, 0]), 0);
        assert_eq!(light(&chunks, Kind::Block, [-3, 10, 0]), 0);
    }

    #[test]
    fn digging_down_lets_the_sky_in() {
        let (mut chunks, mut engine) = (stone_world(), LightEngine::new());
        for y in (50..64).rev() {
            set(&mut engine, &mut chunks, [5, y, 5], block::AIR);
        }
        // Straight down a clear shaft, daylight does not fade.
        assert_eq!(light(&chunks, Kind::Sky, [5, 50, 5]), 15);
        // A side pocket at the bottom gets a little less.
        set(&mut engine, &mut chunks, [6, 50, 5], block::AIR);
        assert_eq!(light(&chunks, Kind::Sky, [6, 50, 5]), 14);

        // Covering the shaft takes the daylight away again.
        set(&mut engine, &mut chunks, [5, 63, 5], block::STONE);
        assert_eq!(light(&chunks, Kind::Sky, [5, 50, 5]), 0);
        assert_eq!(light(&chunks, Kind::Sky, [6, 50, 5]), 0);
    }

    #[test]
    fn a_bottom_slab_shades_below_it_but_not_beside_it() {
        let (mut chunks, mut engine) = (stone_world(), LightEngine::new());
        // A shaft at (5, 5), with a pocket beside its bottom.
        for y in (55..64).rev() {
            set(&mut engine, &mut chunks, [5, y, 5], block::AIR);
        }
        set(&mut engine, &mut chunks, [6, 60, 5], block::AIR);
        set(&mut engine, &mut chunks, [6, 59, 5], block::AIR);
        let slab = BlockInfo::by_name("minecraft:stone_slab").unwrap();
        let bottom = slab.state_with([("type", "bottom")]);
        assert_eq!(full_faces(bottom), 1);
        set(&mut engine, &mut chunks, [5, 60, 5], bottom);
        // Daylight reaches the slab and the pocket beside it, but not under it straight.
        assert_eq!(light(&chunks, Kind::Sky, [5, 60, 5]), 15);
        assert_eq!(light(&chunks, Kind::Sky, [6, 60, 5]), 14);
        // Under the slab, light only comes round through the pocket.
        assert_eq!(light(&chunks, Kind::Sky, [5, 59, 5]), 12);
        // A top slab seals the shaft from above.
        let top = slab.state_with([("type", "top")]);
        set(&mut engine, &mut chunks, [5, 60, 5], top);
        for pos in [[5, 60, 5], [6, 60, 5], [5, 59, 5], [5, 55, 5]] {
            assert_eq!(light(&chunks, Kind::Sky, pos), 0, "sealed: {pos:?}");
        }
        // Stairs facing east are solid on their east side.
        let stairs = BlockInfo::by_name("minecraft:oak_stairs").unwrap();
        let east = stairs.state_with([
            ("facing", "east"),
            ("half", "bottom"),
            ("shape", "straight"),
        ]);
        assert_eq!(full_faces(east), 1 | 1 << 3);
    }

    #[test]
    fn light_runs_across_into_a_chunk_that_loads() {
        let (mut chunks, mut engine) = (stone_world(), LightEngine::new());
        // A tunnel along x at y = 10 from chunk (0, 0) into chunk (1, 0).
        for x in 10..22 {
            set(&mut engine, &mut chunks, [x, 10, 0], block::AIR);
        }
        // Chunk (1, 0) goes away and comes back with its tunnel dark.
        let mut away = chunks.remove(&(1, 0)).unwrap();
        set(&mut engine, &mut chunks, [12, 10, 0], block::TORCH);
        assert_eq!(light(&chunks, Kind::Block, [15, 10, 0]), 11);
        away.light.block[1] = LightLayer::Uniform(0);
        chunks.insert((1, 0), away);
        engine.take_changes();
        engine.chunk_loaded(&mut chunks, (1, 0));
        assert_eq!(light(&chunks, Kind::Block, [16, 10, 0]), 10);
        assert_eq!(light(&chunks, Kind::Block, [20, 10, 0]), 6);
        assert!(engine
            .take_changes()
            .iter()
            .any(|(pos, _, _)| *pos == (1, 0)));
    }

    #[test]
    fn lit_state_decides_emission() {
        let furnace = BlockInfo::by_name("minecraft:furnace").unwrap();
        let lit = furnace.state_with([("lit", "true")]);
        assert_eq!(emission(lit), 13);
        assert_eq!(emission(furnace.state_with([("lit", "false")])), 0);
        assert_eq!(emission(block::TORCH), 14);
    }

    #[test]
    fn a_chunk_lit_alone_is_as_one_lit_block_by_block() {
        let slab = BlockInfo::by_name("minecraft:oak_slab").unwrap();
        let (top, bottom) = (
            slab.state_with([("type", "top")]),
            slab.state_with([("type", "bottom")]),
        );
        let changes: Vec<([i32; 3], u16)> = (40..64)
            .map(|y| ([5, y, 5], block::AIR)) // a shaft
            .chain((5..14).map(|x| ([x, 44, 5], block::AIR))) // a tunnel from it
            .chain([([13, 44, 6], block::TORCH), ([2, 20, 2], block::GLOWSTONE)])
            .chain((1..4).map(|x| ([x, 20, 3], block::AIR)))
            // A roof with something under it, and slabs over the shaft.
            .chain((6..15).flat_map(|x| (8..15).map(move |z| ([x, 80, z], block::STONE))))
            .chain([
                ([5, 63, 5], bottom),
                ([5, 62, 5], bottom), // the upper one has the lower in the dark
                ([5, 90, 5], top),
                ([8, 64, 9], bottom),
            ])
            .chain((0..3).map(|x| ([x, 70, 0], block::WATER)))
            .chain([
                ([15, 319, 15], block::STONE),
                ([0, 319, 0], block::GLOWSTONE),
            ])
            .collect();
        let chunk = stone_world().remove(&(0, 0)).unwrap();
        let mut chunks = Chunks::default();
        chunks.insert((0, 0), chunk);
        let mut engine = LightEngine::new();
        for (pos, new) in changes {
            set(&mut engine, &mut chunks, pos, new);
        }
        let by_block = chunks.remove(&(0, 0)).unwrap();
        let alone = light_alone(by_block.clone(), true);
        for y in MIN_Y..=MAX_Y {
            let section = ((y - MIN_Y) >> 4) as usize + 1;
            for x in 0..16 {
                for z in 0..16 {
                    let at = |light: &ChunkLight| {
                        let y = (y & 15) as usize;
                        (
                            light.sky[section].get(x, y, z),
                            light.block[section].get(x, y, z),
                        )
                    };
                    assert_eq!(at(&alone.light), at(&by_block.light), "at {x} {y} {z}");
                }
            }
        }
        // Without a sky there is only the light of blocks.
        let dark = light_alone(by_block, false);
        assert!(dark.light.sky.iter().all(|l| *l == LightLayer::Uniform(0)));
        assert_eq!(dark.light.block, alone.light.block);
    }
}
