//! The chunks of a world, in memory by position.
//!
//! They lie in tiles of 8x8 chunks, the areas in which real terrain is generated as well:
//! a part of the world goes to another thread and comes back tile by tile (see
//! `regions.rs` of the server), and chunks next to each other are mostly found in one place.

use std::ops::Index;

use crate::hash::HashMap;
use crate::Chunk;

/// Chunks per side of a tile.
pub const TILE: i32 = 8;
const PER_TILE: usize = (TILE * TILE) as usize;

/// The tile a chunk is in.
pub fn tile_of((x, z): (i32, i32)) -> (i32, i32) {
    (x.div_euclid(TILE), z.div_euclid(TILE))
}

fn place((x, z): (i32, i32)) -> usize {
    (x.rem_euclid(TILE) * TILE + z.rem_euclid(TILE)) as usize
}

fn position(tile: (i32, i32), place: usize) -> (i32, i32) {
    let place = place as i32;
    (tile.0 * TILE + place / TILE, tile.1 * TILE + place % TILE)
}

#[derive(Clone)]
struct Tile<T> {
    there: [Option<T>; PER_TILE],
    len: usize,
}

impl<T> Tile<T> {
    fn new() -> Box<Self> {
        Box::new(Self {
            there: [const { None }; PER_TILE],
            len: 0,
        })
    }
}

/// Something for each of many chunks.
#[derive(Clone)]
pub struct Tiles<T> {
    tiles: HashMap<(i32, i32), Box<Tile<T>>>,
    len: usize,
}

/// One tile of them.
pub struct Apart<'a, T> {
    pub at: (i32, i32),
    tile: &'a mut Tile<T>,
}

impl<T> Apart<'_, T> {
    /// What is in it, in order.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = ((i32, i32), &mut T)> {
        let at = self.at;
        let there = self.tile.there.iter_mut().enumerate();
        there.filter_map(move |(i, t)| Some((position(at, i), t.as_mut()?)))
    }
}

/// The chunks themselves.
pub type Chunks = Tiles<Chunk>;

impl<T> Default for Tiles<T> {
    fn default() -> Self {
        Self {
            tiles: HashMap::default(),
            len: 0,
        }
    }
}

impl<T> Tiles<T> {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn get(&self, pos: &(i32, i32)) -> Option<&T> {
        self.tiles.get(&tile_of(*pos))?.there[place(*pos)].as_ref()
    }

    #[inline]
    pub fn get_mut(&mut self, pos: &(i32, i32)) -> Option<&mut T> {
        self.tiles.get_mut(&tile_of(*pos))?.there[place(*pos)].as_mut()
    }

    pub fn contains_key(&self, pos: &(i32, i32)) -> bool {
        self.get(pos).is_some()
    }

    pub fn insert(&mut self, pos: (i32, i32), new: T) -> Option<T> {
        let tile = self.tiles.entry(tile_of(pos)).or_insert_with(Tile::new);
        let old = tile.there[place(pos)].replace(new);
        if old.is_none() {
            tile.len += 1;
            self.len += 1;
        }
        old
    }

    pub fn remove(&mut self, pos: &(i32, i32)) -> Option<T> {
        let at = tile_of(*pos);
        let tile = self.tiles.get_mut(&at)?;
        let old = tile.there[place(*pos)].take()?;
        tile.len -= 1;
        if tile.len == 0 {
            self.tiles.remove(&at);
        }
        self.len -= 1;
        Some(old)
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// All of them, in no order that means anything.
    pub fn iter(&self) -> impl Iterator<Item = ((i32, i32), &T)> {
        self.tiles.iter().flat_map(|(&at, tile)| {
            let there = tile.there.iter().enumerate();
            there.filter_map(move |(i, t)| Some((position(at, i), t.as_ref()?)))
        })
    }

    pub fn keys(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.iter().map(|(pos, _)| pos)
    }

    /// Where they are, tile by tile: the order in which chunks have their turns.
    pub fn in_order(&self) -> Vec<(i32, i32)> {
        let mut tiles: Vec<_> = self.tiles.iter().collect();
        tiles.sort_unstable_by_key(|(at, _)| **at);
        let mut order = Vec::with_capacity(self.len);
        for (&at, tile) in tiles {
            let there = tile.there.iter().enumerate();
            order.extend(
                there
                    .filter(|(_, t)| t.is_some())
                    .map(|(i, _)| position(at, i)),
            );
        }
        order
    }

    /// Each tile on its own, in order, for several threads to change what is in them.
    pub fn apart(&mut self) -> Vec<Apart<'_, T>> {
        let mut tiles: Vec<_> = self
            .tiles
            .iter_mut()
            .map(|(&at, tile)| Apart { at, tile })
            .collect();
        tiles.sort_unstable_by_key(|t| t.at);
        tiles
    }

    /// The tiles with something in them, and how much.
    pub fn tiles(&self) -> impl Iterator<Item = ((i32, i32), usize)> + '_ {
        self.tiles.iter().map(|(&at, tile)| (at, tile.len))
    }

    /// Hands a tile over to `to`, which must not have it.
    pub fn hand_over(&mut self, tile: (i32, i32), to: &mut Self) {
        if let Some(t) = self.tiles.remove(&tile) {
            self.len -= t.len;
            to.len += t.len;
            to.tiles.insert(tile, t);
        }
    }

    /// Takes in all of `others`; what is here already stays. Returns the positions that
    /// stayed as they were.
    pub fn take_in(&mut self, others: Self) -> Vec<(i32, i32)> {
        let mut twice = Vec::new();
        for (at, mut tile) in others.tiles {
            match self.tiles.entry(at) {
                std::collections::hash_map::Entry::Vacant(free) => {
                    self.len += tile.len;
                    free.insert(tile);
                }
                std::collections::hash_map::Entry::Occupied(mut here) => {
                    let here = here.get_mut();
                    for (i, (mine, new)) in here.there.iter_mut().zip(&mut tile.there).enumerate() {
                        if new.is_none() {
                            continue;
                        }
                        if mine.is_some() {
                            twice.push(position(at, i));
                        } else {
                            *mine = new.take();
                            here.len += 1;
                            self.len += 1;
                        }
                    }
                }
            }
        }
        twice
    }
}

impl<T> Index<&(i32, i32)> for Tiles<T> {
    type Output = T;

    fn index(&self, pos: &(i32, i32)) -> &T {
        self.get(pos).expect("a chunk in memory")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some(at: &[(i32, i32)]) -> Tiles<u8> {
        let mut all = Tiles::default();
        for &pos in at {
            all.insert(pos, 1);
        }
        all
    }

    #[test]
    fn they_come_tile_by_tile() {
        let mut all = some(&[(2, 0), (-1, 5), (2, -3), (9, 1), (1, 7)]);
        assert_eq!(all.in_order(), [(-1, 5), (2, -3), (1, 7), (2, 0), (9, 1)]);
        assert!(all.remove(&(2, -3)).is_some() && all.remove(&(2, -3)).is_none());
        assert_eq!(all.in_order(), [(-1, 5), (1, 7), (2, 0), (9, 1)]);
        assert_eq!((all.len(), all.keys().count()), (4, 4));
        assert!(all.contains_key(&(-1, 5)) && !all.contains_key(&(7, 5)));
    }

    #[test]
    fn tiles_go_away_and_come_back() {
        let mut all = some(&[(0, 0), (7, 7), (8, 0), (-1, 0)]);
        let mut part = Tiles::default();
        all.hand_over((0, 0), &mut part);
        all.hand_over((5, 5), &mut part);
        assert_eq!((all.len(), part.len()), (2, 2));
        part.insert((3, 3), 2);
        part.insert((8, 0), 2); // came in both meanwhile
        all.insert((9, 0), 1);
        assert_eq!(all.take_in(part), [(8, 0)]);
        assert_eq!((all.len(), all[&(8, 0)], all[&(3, 3)]), (6, 1, 2));
        assert_eq!(all.in_order().len(), 6);
    }
}
