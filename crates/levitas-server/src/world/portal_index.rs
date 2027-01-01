//! Where the Nether portals of a dimension are, for travellers to come out of the
//! nearest one. Loaded chunks have their portal blocks in the block index
//! (`block_index.rs`); those of chunks that left memory are remembered here and kept in
//! `levitas_portals.dat`, by chunk. A vanilla world lists its portals in its `poi`
//! region files (Point of Interest), which are looked at for chunks not loaded so far.
//! None of it is trusted blindly: the block itself has the last word.

use std::fs;
use std::path::{Path, PathBuf};

use levitas_nbt::{Compound, Tag};

use super::block_index::Watch;
use super::dimension::Dimension;
use super::portal::Gate;
use super::*;

const PORTALS_FILE: &str = "levitas_portals.dat";
/// The point of interest every portal block is.
const POI: &str = "minecraft:nether_portal";

/// What came of looking for a portal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Search {
    Found(Gate),
    /// There may be one, in a chunk that is still on its way.
    Wait,
    Nothing,
}

/// The portal blocks of chunks that are not in memory.
pub(super) struct Portals {
    away: HashMap<(i32, i32), Vec<BlockPos>>,
    /// The vanilla world's `poi` folder, if it has one, and its files opened so far.
    poi: Option<(PathBuf, RegionStorage)>,
    /// Chunks whose points of interest are known by now.
    looked: HashSet<(i32, i32)>,
    /// Whether the file is behind.
    changed: bool,
}

/// For a part of a world, where nobody looks for one.
impl Default for Portals {
    fn default() -> Self {
        Portals {
            away: HashMap::default(),
            poi: None,
            looked: HashSet::default(),
            changed: false,
        }
    }
}

impl Portals {
    /// Reads what is known of the dimension in `folder`.
    pub(super) fn load(folder: &Path) -> Portals {
        let poi = folder.join("poi");
        let mut portals = Portals {
            away: HashMap::default(),
            poi: poi
                .is_dir()
                .then(|| (poi.clone(), RegionStorage::new(&poi))),
            looked: HashSet::default(),
            changed: false,
        };
        let Some(nbt) = fs::read(folder.join(PORTALS_FILE))
            .ok()
            .and_then(|bytes| levitas_nbt::from_gzip(&bytes).ok())
            .map(|(_, nbt)| nbt)
        else {
            return portals;
        };
        for t in nbt.list("Portals").unwrap_or_default() {
            let Some(c) = t.as_compound() else {
                continue;
            };
            let at = |key: &str| c.int(key).map(|v| v as i32);
            let (Some(x), Some(y), Some(z)) = (at("x"), at("y"), at("z")) else {
                continue;
            };
            // Before, whole portals were kept, by corner and direction.
            let (dx, dz) = match c.int("AlongX") {
                None => (0, 0),
                Some(0) => (0, 1),
                Some(_) => (1, 0),
            };
            portals.remember(BlockPos::new(x, y, z));
            if (dx, dz) != (0, 0) {
                portals.remember(BlockPos::new(x + dx, y, z + dz));
            }
        }
        portals
    }

    fn remember(&mut self, pos: BlockPos) {
        let here = self.away.entry(pos.chunk()).or_default();
        if !here.contains(&pos) {
            here.push(pos);
        }
    }

    /// The portals' chunk `(x, z)` left memory, with these portal blocks in it.
    pub(super) fn chunk_left(&mut self, chunk: (i32, i32), blocks: Vec<BlockPos>) {
        self.looked.insert(chunk);
        let before = if blocks.is_empty() {
            self.away.remove(&chunk)
        } else {
            self.away.insert(chunk, blocks.clone())
        };
        self.changed |= before.unwrap_or_default() != blocks;
    }

    /// Takes in what the vanilla world noted down about a chunk that is not in memory.
    fn look_at_poi(&mut self, chunk: (i32, i32)) {
        let Some((folder, storage)) = &mut self.poi else {
            return;
        };
        if !self.looked.insert(chunk) {
            return;
        }
        // Reading would make a new file.
        let file = format!("r.{}.{}.mca", chunk.0 >> 5, chunk.1 >> 5);
        if !folder.join(file).exists() {
            return;
        }
        let nbt = match storage.read(chunk.0, chunk.1) {
            Ok(Some(nbt)) => nbt,
            Ok(None) => return,
            Err(e) => {
                warn!("the points of interest of chunk {chunk:?} are unreadable: {e}");
                return;
            }
        };
        let mut found = Vec::new();
        for (_, section) in nbt
            .compound("Sections")
            .into_iter()
            .flat_map(Compound::iter)
        {
            let records = section.as_compound().and_then(|s| s.list("Records"));
            for r in records.unwrap_or_default() {
                let Some(r) = r.as_compound().filter(|r| r.str("type") == Some(POI)) else {
                    continue;
                };
                if let Some(&[x, y, z]) = r.int_array("pos") {
                    found.push(BlockPos::new(x, y, z));
                }
            }
        }
        for pos in found {
            self.changed = true;
            self.remember(pos);
        }
    }
}

impl World {
    /// The portal closest to `target`, height included, within reach of this
    /// dimension. With `now`, whatever has to be read or generated for it is, on the spot.
    pub(super) fn find_portal(&mut self, target: BlockPos, now: bool) -> Search {
        let radius = match self.dimension {
            Dimension::Nether => 16,
            _ => 128,
        };
        let mut found: Vec<BlockPos> = Vec::new();
        for cx in (target.x - radius) >> 4..=(target.x + radius) >> 4 {
            for cz in (target.z - radius) >> 4..=(target.z + radius) >> 4 {
                let chunk = (cx, cz);
                if self.chunks.contains_key(&chunk) {
                    let here = self.block_index.in_chunk(Watch::NetherPortal, chunk);
                    found.extend(here.into_iter().flatten());
                } else {
                    self.portals.look_at_poi(chunk);
                    found.extend(self.portals.away.get(&chunk).into_iter().flatten());
                }
            }
        }
        found.retain(|p| {
            (p.x - target.x).abs() <= radius
                && (p.z - target.z).abs() <= radius
                && self.border.contains(p.x, p.z)
        });
        // Of those equally far away the lowest.
        found.sort_unstable_by_key(|p| {
            let away = |a: i32, b: i32| (i64::from(a) - i64::from(b)).pow(2);
            let distance = away(p.x, target.x) + away(p.y, target.y) + away(p.z, target.z);
            (distance, p.y, p.x, p.z)
        });
        for pos in found {
            let chunk = pos.chunk();
            self.crossing.hold(chunk, self.tick);
            if !now && !self.ensure_chunk(chunk.0, chunk.1) {
                return Search::Wait;
            }
            // Portals broken since are forgotten: their chunk is in memory now.
            if let Some(gate) = self.gate_at(pos) {
                return Search::Found(gate);
            }
            if let Some(here) = self.portals.away.get_mut(&chunk) {
                here.retain(|&p| p != pos);
                self.portals.changed = true;
            }
        }
        Search::Nothing
    }

    /// Writes down the portals, those of the chunks in memory among them, if there is
    /// anything new.
    pub(super) fn save_portals(&mut self) {
        for chunk in self.block_index.chunks_with(Watch::NetherPortal) {
            let blocks = sorted(self.block_index.in_chunk(Watch::NetherPortal, chunk));
            self.portals.chunk_left(chunk, blocks);
        }
        let gone: Vec<(i32, i32)> = self
            .portals
            .away
            .keys()
            .copied()
            .filter(|c| {
                self.chunks.contains_key(c)
                    && self.block_index.in_chunk(Watch::NetherPortal, *c).is_none()
            })
            .collect();
        for chunk in gone {
            self.portals.chunk_left(chunk, Vec::new());
        }
        if !self.portals.changed {
            return;
        }
        let list: Vec<Tag> = self
            .portals
            .away
            .values()
            .flatten()
            .map(|p| Tag::Compound(Compound::new().with("x", p.x).with("y", p.y).with("z", p.z)))
            .collect();
        let folder = self.dimension.folder(&self.dir);
        let nbt = Compound::new().with("Portals", list);
        let result = fs::create_dir_all(&folder)
            .and_then(|()| fs::write(folder.join(PORTALS_FILE), levitas_nbt::to_gzip("", &nbt)));
        match result {
            Ok(()) => self.portals.changed = false,
            Err(e) => tracing::error!("could not save the portal list: {e}"),
        }
    }

    /// A chunk is about to leave memory.
    pub(super) fn portals_leave(&mut self, chunk: (i32, i32)) {
        let blocks = sorted(self.block_index.in_chunk(Watch::NetherPortal, chunk));
        if !blocks.is_empty() || self.portals.away.contains_key(&chunk) {
            self.portals.chunk_left(chunk, blocks);
        }
    }
}

fn sorted(blocks: Option<&HashSet<BlockPos>>) -> Vec<BlockPos> {
    let mut blocks: Vec<BlockPos> = blocks.into_iter().flatten().copied().collect();
    blocks.sort_unstable_by_key(|p| (p.x, p.y, p.z));
    blocks
}
