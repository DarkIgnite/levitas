//! Chunks without their features yet, kept for the areas next to the one that made them.
//!
//! Up to its caves a chunk is the same whichever area it is made for, and that is most of
//! the work. The features of an area reach into the chunks around it, so without this
//! every chunk near a border would be made from scratch by up to four areas.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use pumpkin_data::{BlockState, BlockStateId};
use pumpkin_world::chunk_system::StagedChunkEnum;
use pumpkin_world::generation::proto_chunk::ProtoChunk;

use crate::{AREA, ROUGH_MARGIN};

/// A chunk with its caves, but nothing on it yet.
pub struct Rough {
    biomes: Box<[u8]>,
    /// Each block and how many of it follow each other, layer by layer.
    blocks: Box<[(BlockStateId, u16)]>,
    heights: Box<[[i16; 256]; 6]>,
}

/// The height maps of a chunk.
fn heights(c: &mut ProtoChunk) -> [&mut [i16; 256]; 6] {
    [
        &mut c.flat_surface_height_map,
        &mut c.flat_ocean_floor_height_map,
        &mut c.flat_surface_wg_height_map,
        &mut c.flat_ocean_floor_wg_height_map,
        &mut c.flat_motion_blocking_height_map,
        &mut c.flat_motion_blocking_no_leaves_height_map,
    ]
}

impl Rough {
    pub fn of(c: &mut ProtoChunk) -> Self {
        let mut blocks: Vec<(BlockStateId, u16)> = Vec::new();
        for y in 0..i32::from(c.height()) {
            for z in 0..16 {
                for x in 0..16 {
                    let state = c.get_block_state_raw(x, y, z);
                    match blocks.last_mut() {
                        Some((same, n)) if *same == state && *n < u16::MAX => *n += 1,
                        _ => blocks.push((state, 1)),
                    }
                }
            }
        }
        Self {
            biomes: c.flat_biome_map.clone(),
            blocks: blocks.into(),
            heights: Box::new(heights(c).map(|h| *h)),
        }
    }

    /// Gives a new chunk its biomes, as the step that works them out would.
    pub fn give_biomes(&self, c: &mut ProtoChunk) {
        c.flat_biome_map.copy_from_slice(&self.biomes);
        c.stage = StagedChunkEnum::Biomes;
    }

    /// Gives a chunk that knows its structures everything up to its caves.
    pub fn give_blocks(&self, c: &mut ProtoChunk) {
        let bottom = i32::from(c.bottom_y());
        let mut at = 0;
        for &(id, n) in &self.blocks {
            let end = at + i32::from(n);
            if id != BlockStateId::AIR {
                let state = BlockState::from_id(id);
                for i in at..end {
                    c.set_block_state(i & 15, bottom + (i >> 8), (i >> 4) & 15, state);
                }
            }
            at = end;
        }
        for (mine, known) in heights(c).into_iter().zip(self.heights.iter()) {
            *mine = *known;
        }
        c.stage = StagedChunkEnum::Carvers;
    }
}

/// How many chunks are kept at most, for areas that may never come.
const KEPT: usize = 1024;

enum Slot {
    /// Some area is making it.
    Coming,
    /// Made, and for how many more areas.
    Ready(Arc<Rough>, u8),
}

/// What [`RoughChunks::ask`] says.
pub enum Answer {
    Ready(Arc<Rough>),
    /// Whoever asked is to make it, and to [`Promise::keep`] it.
    Yours,
    /// Another area is making it.
    Coming,
}

#[derive(Default)]
struct Slots {
    by_place: HashMap<(i32, i32), Slot>,
    /// Those that are ready, oldest first; some may be gone again.
    order: VecDeque<(i32, i32)>,
}

/// The chunks several areas share.
#[derive(Default)]
pub struct RoughChunks {
    slots: Mutex<Slots>,
    changed: Condvar,
}

/// How many areas need chunk (`x`, `z`).
pub fn areas_of((x, z): (i32, i32)) -> u8 {
    let along = |c: i32| {
        let c = c.rem_euclid(AREA);
        1 + u8::from(!(ROUGH_MARGIN..AREA - ROUGH_MARGIN).contains(&c))
    };
    along(x) * along(z)
}

impl RoughChunks {
    fn slots(&self) -> MutexGuard<'_, Slots> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn ask(&self, at: (i32, i32)) -> Answer {
        self.slots().ask(at)
    }

    /// Like [`Self::ask`], once nobody else is making it.
    pub fn wait_for(&self, at: (i32, i32)) -> Answer {
        let mut slots = self.slots();
        loop {
            match slots.ask(at) {
                Answer::Coming => {
                    slots = self
                        .changed
                        .wait(slots)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                answer => return answer,
            }
        }
    }

    /// Keeps a chunk for the other areas that need it. `None`: it will not be made.
    fn made(&self, at: (i32, i32), rough: Option<Rough>) {
        let mut slots = self.slots();
        match rough {
            Some(rough) => {
                let left = areas_of(at) - 1;
                slots
                    .by_place
                    .insert(at, Slot::Ready(Arc::new(rough), left));
                slots.order.push_back(at);
                while slots.order.len() > KEPT {
                    let Some(old) = slots.order.pop_front() else {
                        break;
                    };
                    if matches!(slots.by_place.get(&old), Some(Slot::Ready(..))) {
                        slots.by_place.remove(&old);
                    }
                }
            }
            None => {
                slots.by_place.remove(&at);
            }
        }
        drop(slots);
        self.changed.notify_all();
    }

    #[cfg(test)]
    pub fn holds(&self, at: (i32, i32)) -> bool {
        self.slots().by_place.contains_key(&at)
    }
}

impl Slots {
    fn ask(&mut self, at: (i32, i32)) -> Answer {
        match self.by_place.get_mut(&at) {
            None => {
                self.by_place.insert(at, Slot::Coming);
                Answer::Yours
            }
            Some(Slot::Coming) => Answer::Coming,
            Some(Slot::Ready(rough, left)) => {
                let rough = Arc::clone(rough);
                *left -= 1;
                if *left == 0 {
                    self.by_place.remove(&at);
                    self.order.retain(|&o| o != at);
                }
                Answer::Ready(rough)
            }
        }
    }
}

/// That a chunk will be made. Should that fail, others need not wait for it.
pub struct Promise<'a> {
    to: &'a RoughChunks,
    at: (i32, i32),
    rough: Option<Rough>,
}

impl<'a> Promise<'a> {
    pub fn new(to: &'a RoughChunks, at: (i32, i32)) -> Self {
        let rough = None;
        Self { to, at, rough }
    }

    pub fn keep(mut self, rough: Rough) {
        self.rough = Some(rough);
    }
}

impl Drop for Promise<'_> {
    fn drop(&mut self) {
        self.to.made(self.at, self.rough.take());
    }
}
