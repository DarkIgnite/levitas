//! The chunks of a world, in memory by position.

use std::ops::Deref;

use levitas_world::hash::HashMap;
use levitas_world::Chunk;

#[derive(Default)]
pub struct Chunks {
    all: HashMap<(i32, i32), Chunk>,
    /// The positions in order, unless chunks came or went since.
    order: Option<Vec<(i32, i32)>>,
}

impl Chunks {
    pub fn insert(&mut self, pos: (i32, i32), chunk: Chunk) -> Option<Chunk> {
        let old = self.all.insert(pos, chunk);
        if old.is_none() {
            self.order = None;
        }
        old
    }

    pub fn remove(&mut self, pos: &(i32, i32)) -> Option<Chunk> {
        self.order = None;
        self.all.remove(pos)
    }

    #[cfg(test)]
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn get_mut(&mut self, pos: &(i32, i32)) -> Option<&mut Chunk> {
        self.all.get_mut(pos)
    }

    /// For the light, which changes chunks but not which there are.
    pub fn lit(&mut self) -> &mut HashMap<(i32, i32), Chunk> {
        &mut self.all
    }

    /// Where they are, in the order in which they have their turns.
    pub fn in_order(&mut self) -> &[(i32, i32)] {
        self.order.get_or_insert_with(|| {
            let mut order: Vec<_> = self.all.keys().copied().collect();
            order.sort_unstable();
            order
        })
    }
}

impl Deref for Chunks {
    type Target = HashMap<(i32, i32), Chunk>;

    fn deref(&self) -> &Self::Target {
        &self.all
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use levitas_world::Kind;

    #[test]
    fn the_order_follows_what_comes_and_goes() {
        let chunk = || Chunk::empty(0, Kind::biomes(64));
        let mut chunks = Chunks::default();
        for pos in [(2, 0), (-1, 5), (2, -3)] {
            chunks.insert(pos, chunk());
        }
        assert_eq!(chunks.in_order(), [(-1, 5), (2, -3), (2, 0)]);
        chunks.insert((0, 0), chunk());
        chunks.remove(&(2, -3));
        assert_eq!(chunks.in_order(), [(-1, 5), (0, 0), (2, 0)]);
    }
}
