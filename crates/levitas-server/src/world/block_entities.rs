//! The block entities of a world, found by position, by kind and by chunk.
//!
//! Furnaces, hives and spawners act in every tick and chunks come and go all the time, while
//! most block entities are chests nobody looks into: whoever wants some of them goes by the
//! lists here instead of looking at all. They go chunk by chunk and by position within
//! each, so that what happens does not depend on how a hash map lies in memory.

use std::collections::BTreeSet;
use std::ops::Index;

use levitas_protocol::BlockPos;
use levitas_world::Tiles;

use super::containers::BlockEntity;
use super::regions::{Route, Shares};

#[derive(Default)]
pub struct BlockEntities {
    chunks: Tiles<Box<Stores>>,
    /// The chunks with some of a kind.
    kinds: [BTreeSet<(i32, i32)>; KINDS],
}

/// Those of a chunk, in order of position.
#[derive(Default)]
struct Stores {
    all: Vec<(BlockPos, BlockEntity)>,
    /// In order as well, kind by kind.
    kinds: Vec<(Kind, BlockPos)>,
}

impl Stores {
    fn place(&self, pos: &BlockPos) -> Result<usize, usize> {
        self.all.binary_search_by_key(pos, |s| s.0)
    }

    fn of_kind(&self, kind: Kind) -> &[(Kind, BlockPos)] {
        let from = self.kinds.partition_point(|k| k.0 < kind);
        let some = self.kinds[from..].partition_point(|k| k.0 == kind);
        &self.kinds[from..from + some]
    }
}

/// The kinds that somebody asks for all of.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Beacon,
    Beehive,
    Brewing,
    Brushable,
    Campfire,
    Chest,
    Conduit,
    Furnace,
    Jukebox,
    Spawner,
}

const KINDS: usize = 10;

fn kind_of(entity: &BlockEntity) -> Option<Kind> {
    Some(match entity {
        BlockEntity::Beacon(_) => Kind::Beacon,
        BlockEntity::Beehive(_) => Kind::Beehive,
        BlockEntity::Brewing(_) => Kind::Brewing,
        BlockEntity::Brushable(_) => Kind::Brushable,
        BlockEntity::Campfire(_) => Kind::Campfire,
        BlockEntity::Chest(_) => Kind::Chest,
        BlockEntity::Conduit(_) => Kind::Conduit,
        BlockEntity::Furnace(_) => Kind::Furnace,
        BlockEntity::Jukebox(_) => Kind::Jukebox,
        BlockEntity::Spawner(_) => Kind::Spawner,
        _ => return None,
    })
}

impl BlockEntities {
    pub fn get(&self, pos: &BlockPos) -> Option<&BlockEntity> {
        let there = self.chunks.get(&pos.chunk())?;
        Some(&there.all[there.place(pos).ok()?].1)
    }

    /// To change what is in one; it must stay of its kind.
    pub fn get_mut(&mut self, pos: &BlockPos) -> Option<&mut BlockEntity> {
        let there = self.chunks.get_mut(&pos.chunk())?;
        let at = there.place(pos).ok()?;
        Some(&mut there.all[at].1)
    }

    pub fn contains_key(&self, pos: &BlockPos) -> bool {
        self.get(pos).is_some()
    }

    pub fn insert(&mut self, pos: BlockPos, entity: BlockEntity) -> Option<BlockEntity> {
        let old = self.remove(&pos);
        let chunk = pos.chunk();
        if !self.chunks.contains_key(&chunk) {
            self.chunks.insert(chunk, Box::default());
        }
        let there = self.chunks.get_mut(&chunk).expect("there now");
        if let Some(kind) = kind_of(&entity) {
            if let Err(at) = there.kinds.binary_search(&(kind, pos)) {
                there.kinds.insert(at, (kind, pos));
            }
            self.kinds[kind as usize].insert(chunk);
        }
        if let Err(at) = there.place(&pos) {
            there.all.insert(at, (pos, entity));
        }
        old
    }

    /// Where all of a kind are, in order.
    pub fn of_kind(&self, kind: Kind) -> impl Iterator<Item = BlockPos> + '_ {
        let chunks = self.kinds[kind as usize].iter();
        chunks.flat_map(move |chunk| self.chunks[chunk].of_kind(kind).iter().map(|k| k.1))
    }

    /// The one at `pos`, made up if there is none.
    pub fn or_insert_with(
        &mut self,
        pos: BlockPos,
        new: impl FnOnce() -> BlockEntity,
    ) -> &mut BlockEntity {
        if !self.contains_key(&pos) {
            self.insert(pos, new());
        }
        self.get_mut(&pos).expect("there now")
    }

    pub fn remove(&mut self, pos: &BlockPos) -> Option<BlockEntity> {
        let chunk = pos.chunk();
        let there = self.chunks.get_mut(&chunk)?;
        let (_, old) = there.all.remove(there.place(pos).ok()?);
        if let Some(kind) = kind_of(&old) {
            if let Ok(at) = there.kinds.binary_search(&(kind, *pos)) {
                there.kinds.remove(at);
            }
            if there.of_kind(kind).is_empty() {
                self.kinds[kind as usize].remove(&chunk);
            }
        }
        if there.all.is_empty() {
            self.chunks.remove(&chunk);
        }
        Some(old)
    }

    /// Lets go of all in a chunk.
    pub fn remove_chunk(&mut self, chunk: (i32, i32)) {
        for (kind, _) in self.chunks.remove(&chunk).iter().flat_map(|c| &c.kinds) {
            self.kinds[*kind as usize].remove(&chunk);
        }
    }

    #[cfg(test)]
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Those in a chunk, in order.
    pub fn in_chunk(&self, chunk: (i32, i32)) -> impl Iterator<Item = (BlockPos, &BlockEntity)> {
        let there = self.chunks.get(&chunk).map_or(&[][..], |c| &c.all);
        there.iter().map(|(pos, e)| (*pos, e))
    }
}

impl Shares for BlockEntities {
    fn share(&mut self, route: &Route) -> Vec<Self> {
        let chunks = self.chunks.share(route).into_iter();
        let mut parts: Vec<Self> = chunks
            .map(|chunks| Self {
                chunks,
                ..Self::default()
            })
            .collect();
        for (kind, all) in self.kinds.iter_mut().enumerate() {
            for chunk in all.extract_if(.., |&chunk| route.chunk(chunk) > 0) {
                parts[route.chunk(chunk) - 1].kinds[kind].insert(chunk);
            }
        }
        parts
    }

    fn rejoin(&mut self, part: Self) {
        self.chunks.rejoin(part.chunks);
        for (mine, back) in self.kinds.iter_mut().zip(part.kinds) {
            mine.extend(back);
        }
    }
}

impl Index<&BlockPos> for BlockEntities {
    type Output = BlockEntity;

    fn index(&self, pos: &BlockPos) -> &BlockEntity {
        self.get(pos).expect("a block entity there")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use levitas_registry::block;

    #[test]
    fn lists_follow_what_is_there() {
        let chest = || BlockEntity::for_block(block::CHEST).unwrap();
        let hive = || BlockEntity::Beehive(Box::default());
        let (a, b, far) = (
            BlockPos::new(1, 5, 1),
            BlockPos::new(3, 4, 1),
            BlockPos::new(99, 5, 1),
        );
        let mut all = BlockEntities::default();
        all.insert(far, chest());
        all.insert(b, chest());
        all.insert(a, chest());
        assert!(all.of_kind(Kind::Chest).eq([a, b, far]));
        assert!(all.in_chunk((0, 0)).map(|(pos, _)| pos).eq([a, b]));
        // Another kind takes its place.
        assert!(all.insert(a, hive()).is_some());
        assert!(all.of_kind(Kind::Chest).eq([b, far]));
        assert!(all.of_kind(Kind::Beehive).eq([a]));
        assert!(matches!(
            all.or_insert_with(a, chest),
            BlockEntity::Beehive(_)
        ));
        assert!(all.remove(&b).is_some() && all.remove(&b).is_none());
        assert!(all.in_chunk((0, 0)).map(|(pos, _)| pos).eq([a]));
        all.remove_chunk((0, 0));
        assert!(!all.contains_key(&a) && all.contains_key(&far));
        assert_eq!(all.of_kind(Kind::Beehive).count(), 0);
    }
}
