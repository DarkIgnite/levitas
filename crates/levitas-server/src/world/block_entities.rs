//! The block entities of a world, found by position, by kind and by chunk.
//!
//! Furnaces, hives and spawners act in every tick and chunks come and go all the time, while
//! most block entities are chests nobody looks into: whoever wants some of them goes by the
//! lists here instead of looking at all. The lists are in order of position, so that what
//! happens does not depend on how a hash map lies in memory.

use std::collections::BTreeSet;
use std::ops::Index;

use levitas_protocol::BlockPos;
use levitas_world::hash::HashMap;

use super::containers::BlockEntity;

#[derive(Default)]
pub struct BlockEntities {
    all: HashMap<BlockPos, BlockEntity>,
    kinds: [BTreeSet<BlockPos>; KINDS],
    /// Sorted by position as well.
    chunks: HashMap<(i32, i32), Vec<BlockPos>>,
}

/// The kinds that somebody asks for all of.
#[derive(Clone, Copy, PartialEq, Eq)]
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
        self.all.get(pos)
    }

    /// To change what is in one; it must stay of its kind.
    pub fn get_mut(&mut self, pos: &BlockPos) -> Option<&mut BlockEntity> {
        self.all.get_mut(pos)
    }

    pub fn contains_key(&self, pos: &BlockPos) -> bool {
        self.all.contains_key(pos)
    }

    pub fn insert(&mut self, pos: BlockPos, entity: BlockEntity) -> Option<BlockEntity> {
        let kind = kind_of(&entity);
        let old = self.all.insert(pos, entity);
        match &old {
            Some(old) => self.forget_kind(kind_of(old), &pos),
            None => {
                let there = self.chunks.entry(pos.chunk()).or_default();
                if let Err(at) = there.binary_search(&pos) {
                    there.insert(at, pos);
                }
            }
        }
        if let Some(kind) = kind {
            self.kinds[kind as usize].insert(pos);
        }
        old
    }

    /// Where all of a kind are, in order.
    pub fn of_kind(&self, kind: Kind) -> impl Iterator<Item = BlockPos> + '_ {
        self.kinds[kind as usize].iter().copied()
    }

    /// The one at `pos`, made up if there is none.
    pub fn or_insert_with(
        &mut self,
        pos: BlockPos,
        new: impl FnOnce() -> BlockEntity,
    ) -> &mut BlockEntity {
        if !self.all.contains_key(&pos) {
            self.insert(pos, new());
        }
        self.all.get_mut(&pos).expect("there now")
    }

    pub fn remove(&mut self, pos: &BlockPos) -> Option<BlockEntity> {
        let old = self.all.remove(pos)?;
        self.forget_kind(kind_of(&old), pos);
        if let Some(there) = self.chunks.get_mut(&pos.chunk()) {
            there.retain(|p| p != pos);
            if there.is_empty() {
                self.chunks.remove(&pos.chunk());
            }
        }
        Some(old)
    }

    fn forget_kind(&mut self, kind: Option<Kind>, pos: &BlockPos) {
        if let Some(kind) = kind {
            self.kinds[kind as usize].remove(pos);
        }
    }

    /// Lets go of all in a chunk.
    pub fn remove_chunk(&mut self, chunk: (i32, i32)) {
        for pos in self.chunks.remove(&chunk).unwrap_or_default() {
            if let Some(old) = self.all.remove(&pos) {
                self.forget_kind(kind_of(&old), &pos);
            }
        }
    }

    #[cfg(test)]
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Those in a chunk, in order.
    pub fn in_chunk(&self, chunk: (i32, i32)) -> impl Iterator<Item = (BlockPos, &BlockEntity)> {
        let there = self.chunks.get(&chunk).map_or(&[][..], Vec::as_slice);
        there
            .iter()
            .filter_map(|pos| Some((*pos, self.all.get(pos)?)))
    }
}

impl Index<&BlockPos> for BlockEntities {
    type Output = BlockEntity;

    fn index(&self, pos: &BlockPos) -> &BlockEntity {
        &self.all[pos]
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
