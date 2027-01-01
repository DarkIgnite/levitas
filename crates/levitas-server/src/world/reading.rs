//! Chunks read from disk beside the ticks.
//!
//! Reading, unpacking and lighting a chunk takes milliseconds, and flying players ask for
//! hundreds a second. So worker threads do that, and the world only takes in what they
//! read. Whoever needs a chunk at once still gets it at once ([`World::chunk`]).
//!
//! A chunk may be loaded, changed, saved and forgotten while a worker holds its older
//! self. Every request therefore has a number, and only the answer to the latest one for
//! a chunk counts; saving the chunk meanwhile has it read once more. If it was loaded at
//! once meanwhile, the answer still has it sent to the players who wait for it.

use std::io;
use std::sync::{mpsc, Arc, Mutex};

use levitas_nbt::Compound;
use levitas_world::{anvil, lighting, RegionStorage};
use tokio::sync::mpsc as tokio_mpsc;

use super::World;

/// Threads that read, for each dimension.
const READERS: usize = 3;
/// Chunks taken in at once, to send them together.
const MOST_AT_ONCE: usize = 16;

/// A chunk as it was on disk, with its light worked out if it had none.
pub(super) struct SavedChunk {
    pub nbt: Compound,
    pub loaded: anvil::LoadedChunk,
}

/// What a worker found.
pub(super) struct Found {
    pos: (i32, i32),
    number: u64,
    chunk: Result<Option<SavedChunk>, String>,
    mobs: io::Result<Option<Compound>>,
}

/// The workers of one world.
pub(super) struct Readers {
    jobs: mpsc::Sender<((i32, i32), u64)>,
    found: tokio_mpsc::UnboundedReceiver<Found>,
}

/// Reads a chunk and gets it ready.
pub(super) fn read_chunk(
    storage: &RegionStorage,
    (x, z): (i32, i32),
    sky: bool,
) -> Result<Option<SavedChunk>, String> {
    let nbt = match storage.read(x, z) {
        Ok(Some(nbt)) => nbt,
        Ok(None) => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let Some(mut loaded) = anvil::from_nbt(&nbt).map_err(|e| format!("{e:?}"))? else {
        return Ok(None);
    };
    if !loaded.lit {
        loaded.chunk = lighting::light_alone(loaded.chunk, sky);
    }
    Ok(Some(SavedChunk { nbt, loaded }))
}

impl Readers {
    pub fn start(blocks: &RegionStorage, mobs: &RegionStorage, sky: bool) -> Readers {
        let (jobs, queue) = mpsc::channel::<((i32, i32), u64)>();
        let queue = Arc::new(Mutex::new(queue));
        let (done, found) = tokio_mpsc::unbounded_channel();
        for i in 0..READERS {
            let (queue, done) = (Arc::clone(&queue), done.clone());
            let (blocks, mobs) = (blocks.clone(), mobs.clone());
            std::thread::Builder::new()
                .name(format!("levitas-read-{i}"))
                .spawn(move || loop {
                    let job = match queue.lock() {
                        Ok(queue) => queue.recv(),
                        Err(_) => return,
                    };
                    let Ok((pos, number)) = job else {
                        return; // the world is gone
                    };
                    let answer = Found {
                        pos,
                        number,
                        chunk: read_chunk(&blocks, pos, sky),
                        mobs: mobs.read(pos.0, pos.1),
                    };
                    if done.send(answer).is_err() {
                        return;
                    }
                })
                .expect("reading thread starts");
        }
        Readers { jobs, found }
    }

    pub async fn next(readers: &mut Option<Readers>) -> Found {
        match readers {
            Some(r) => match r.found.recv().await {
                Some(found) => found,
                None => std::future::pending().await,
            },
            None => std::future::pending().await,
        }
    }
}

impl World {
    /// Has a chunk read that is on disk, unless it is being read already. `false` if it is
    /// not there, or if this world does all of its reading at once.
    ///
    /// It may be `needed` by more than players who would see it. Otherwise, should it turn
    /// out to be unfinished, it is only generated if somebody still looks.
    pub(super) fn request_saved(&mut self, pos: (i32, i32), needed: bool) -> bool {
        if let Some((_, for_more)) = self.reading.get_mut(&pos) {
            *for_more |= needed;
            return true;
        }
        if self.readers.is_none() || !self.storage.has(pos.0, pos.1) {
            return false;
        }
        self.request_reading(pos, needed)
    }

    fn request_reading(&mut self, pos: (i32, i32), needed: bool) -> bool {
        let Some(readers) = &self.readers else {
            return false;
        };
        self.requests += 1;
        if readers.jobs.send((pos, self.requests)).is_err() {
            return false; // no reader is left: read it at once
        }
        self.reading.insert(pos, (self.requests, needed));
        true
    }

    /// Something of a chunk was written: what a worker may be reading of it is old.
    pub(super) fn read_again(&mut self, pos: (i32, i32)) {
        if let Some(&(_, needed)) = self.reading.get(&pos) {
            if !self.request_reading(pos, needed) {
                self.reading.remove(&pos);
            }
        }
    }

    /// Takes in all that was read so far.
    pub(super) fn take_in_read(&mut self) {
        while let Some(found) = self.readers.as_mut().and_then(|r| r.found.try_recv().ok()) {
            self.chunks_read(found);
        }
    }

    /// Takes in a chunk that was read, and others that are ready, and shows them.
    pub(super) fn chunks_read(&mut self, first: Found) {
        let mut all = vec![first];
        while let Some(more) = self.readers.as_mut().and_then(|r| r.found.try_recv().ok()) {
            all.push(more);
            if all.len() == MOST_AT_ONCE {
                break;
            }
        }
        let mut new = Vec::with_capacity(all.len());
        for found in all {
            let pos = found.pos;
            let asked = self.reading.get(&pos);
            let Some(&(_, needed)) = asked.filter(|(number, _)| *number == found.number) else {
                continue;
            };
            self.reading.remove(&pos);
            if self.chunks.contains_key(&pos) {
                new.push(pos);
                continue;
            }
            match self.keep_chunk(pos, found.chunk) {
                Some(chunk) => {
                    self.chunks.insert(pos, chunk);
                    self.light.chunk_loaded(&mut self.chunks, pos);
                    self.keep_mobs(pos, found.mobs);
                    super::kin::chunk_loaded(self, pos);
                    new.push(pos);
                }
                // It cannot be read, or is unfinished: it is generated instead.
                None => self.request_generated(pos, needed),
            }
        }
        self.show_new_chunks(&new);
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;

    fn saved_world(name: &str) -> World {
        let dir = std::env::temp_dir().join(format!("levitas-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let new = NewWorld {
            kind: WorldKind::Noise,
            seed: Some(5),
        };
        let (mut w, _) = World::new(dir, new);
        for x in 0..3 {
            let mut chunk = Chunk::empty(0, levitas_world::Kind::biomes(64));
            chunk.set(1, 60, 1, block::STONE);
            w.chunks.insert((x, 0), chunk);
            w.dirty.insert((x, 0));
            w.save_chunk(x, 0);
        }
        w.chunks.clear();
        w.dirty.clear();
        w
    }

    async fn take_in(w: &mut World) {
        let found = Readers::next(&mut w.readers).await;
        w.chunks_read(found);
    }

    #[tokio::test]
    async fn saved_chunks_come_from_the_workers() {
        let mut w = saved_world("read");
        for x in 0..3 {
            assert!(!w.ensure_chunk(x, 0));
            assert!(!w.ensure_chunk(x, 0)); // asking twice reads once
        }
        assert_eq!((w.requests, w.generating.len()), (3, 0));
        while !w.reading.is_empty() {
            take_in(&mut w).await;
        }
        for x in 0..3 {
            assert!(w.ensure_chunk(x, 0));
            assert_eq!(w.chunks[&(x, 0)].get(1, 60, 1), block::STONE);
        }
        // What is not on disk is generated.
        assert!(!w.ensure_chunk(100, 100));
        assert_eq!((w.reading.len(), w.generating.len()), (0, 1));
    }

    #[tokio::test]
    async fn what_a_worker_read_too_early_does_not_count() {
        let mut w = saved_world("stale");
        assert!(!w.ensure_chunk(0, 0));
        // Meanwhile it is needed at once, changed, saved and forgotten.
        w.chunk(0, 0).set(1, 60, 1, block::DIRT);
        w.save_chunk(0, 0);
        w.chunks.clear();
        take_in(&mut w).await;
        // Both answers may come at once. The old self is not taken in either way.
        let now = |w: &World| w.chunks.get(&(0, 0)).map(|c| c.get(1, 60, 1));
        assert!(matches!(now(&w), None | Some(block::DIRT)));
        if !w.ensure_chunk(0, 0) {
            take_in(&mut w).await;
        }
        assert_eq!(w.chunks[&(0, 0)].get(1, 60, 1), block::DIRT);
        // Something saved while a worker reads has it read again.
        w.chunks.clear();
        assert!(!w.ensure_chunk(1, 0));
        let before = w.reading[&(1, 0)];
        w.read_again((1, 0));
        assert!(w.reading[&(1, 0)] > before);
        take_in(&mut w).await;
        if !w.reading.is_empty() {
            take_in(&mut w).await;
        }
        assert!(w.chunks.contains_key(&(1, 0)));
    }

    #[tokio::test]
    async fn a_chunk_needed_at_once_still_reaches_those_who_wait() {
        let mut w = saved_world("waiting");
        let player = super::super::sensing_tests::join(&mut w, [8.0, 61.0, 8.0]);
        while !w.reading.is_empty() {
            take_in(&mut w).await;
        }
        w.chunks.remove(&(2, 0));
        w.players.get_mut(&player).unwrap().loaded.remove(&(2, 0));
        assert!(!w.ensure_chunk(2, 0));
        w.chunk(2, 0); // a neighbour looks over the border
        assert!(!w.players[&player].loaded.contains(&(2, 0)));
        take_in(&mut w).await;
        assert!(w.players[&player].loaded.contains(&(2, 0)));
    }

    #[test]
    fn a_chunk_that_can_be_read_again_is_saved_again() {
        let mut w = saved_world("readable-again");
        let failed = Err("busy".to_owned());
        assert!(w.keep_chunk((0, 0), failed).is_none());
        assert!(w.unreadable.contains(&(0, 0)));
        let chunk = w.load_chunk(0, 0).expect("saved");
        assert!(!w.unreadable.contains(&(0, 0)));
        w.chunks.insert((0, 0), chunk);
        w.set_block(BlockPos::new(2, 60, 2), block::STONE);
        w.save_all();
        w.chunks.clear();
        let chunk = w.load_chunk(0, 0).expect("saved");
        assert_eq!(chunk.get(2, 60, 2), block::STONE);
    }

    #[test]
    fn mobs_of_a_chunk_that_cannot_be_read_stay_on_disk() {
        let mut w = saved_world("unreadable-blocks");
        w.unreadable.insert((9, 9));
        let area = levitas_world::Generated {
            pos: (9, 9),
            chunk: Chunk::empty(0, levitas_world::Kind::biomes(64)),
            block_entities: Vec::new(),
            entities: Vec::new(),
        };
        w.area_generated(vec![area]);
        assert!(w.unreadable_entities.contains(&(9, 9)));
    }

    #[test]
    fn chunks_around_forced_ones_stay_too() {
        let mut w = saved_world("forced-ring");
        w.forced.insert((1, 0));
        assert_eq!(w.forced_and_around().count(), 9);
        for x in 0..3 {
            let chunk = w.load_chunk(x, 0).expect("saved");
            w.chunks.insert((x, 0), chunk);
        }
        w.list_unseen_chunks();
        assert!(w.leaving.is_empty());
        w.forced.clear();
        w.list_unseen_chunks();
        assert_eq!(w.leaving.len(), 3);
    }

    #[tokio::test]
    async fn everything_that_came_is_done_before_a_tick() {
        let mut w = saved_world("catching-up");
        let player = super::super::sensing_tests::join(&mut w, [8.0, 61.0, 8.0]);
        let (events, mut inbox) = tokio_mpsc::channel(1000);
        let (areas, mut generated) = tokio_mpsc::unbounded_channel();
        for ms in 1..=500 {
            let pong = Event::Pong { id: player, ms };
            assert!(events.try_send(pong).is_ok());
        }
        let area = levitas_world::Generated {
            pos: (50, 50),
            chunk: Chunk::empty(0, levitas_world::Kind::biomes(64)),
            block_entities: Vec::new(),
            entities: Vec::new(),
        };
        assert!(areas.send(vec![area]).is_ok());
        w.catch_up(&mut inbox, &mut generated);
        assert!(inbox.is_empty() && generated.is_empty());
        assert!(w.chunks.contains_key(&(50, 50)));
    }

    /// Where the time of loading a chunk goes, on the world in LEVITAS_WORLD:
    /// `cargo test --release where_the_time -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement"]
    fn where_the_time_of_loading_goes() {
        let Some(dir) = std::env::var_os("LEVITAS_WORLD") else {
            return;
        };
        let new = NewWorld {
            kind: WorldKind::Noise,
            seed: None,
        };
        let (mut w, _) = World::new(std::path::PathBuf::from(dir), new);
        let mut took = [std::time::Duration::ZERO; 7];
        let mut n = 0;
        let mut bytes = 0;
        for i in 0..900 {
            let pos = (i % 30 - 15, i / 30 - 15);
            if !w.storage.has(pos.0, pos.1) {
                continue;
            }
            n += 1;
            let mut at = std::time::Instant::now();
            let mut lap = |i: usize| {
                took[i] += at.elapsed();
                at = std::time::Instant::now();
            };
            let nbt = w.storage.read(pos.0, pos.1).unwrap().unwrap();
            lap(0);
            let mut loaded = anvil::from_nbt(&nbt).unwrap().unwrap();
            lap(1);
            if !loaded.lit {
                loaded.chunk = lighting::light_alone(loaded.chunk, true);
            }
            lap(2);
            let chunk = w.keep_chunk(pos, Ok(Some(SavedChunk { nbt, loaded })));
            w.chunks.insert(pos, chunk.unwrap());
            lap(3);
            w.light.chunk_loaded(&mut w.chunks, pos);
            kin::chunk_loaded(&mut w, pos);
            lap(4);
            w.load_mobs(pos.0, pos.1);
            lap(5);
            bytes += w.chunk_frame(pos.0, pos.1).len();
            lap(6);
        }
        let names = [
            "read", "parse", "light", "keep", "borders", "mobs", "packet",
        ];
        for (name, t) in names.iter().zip(took) {
            println!(
                "{name:8} {:.3} ms",
                t.as_secs_f64() * 1000.0 / f64::from(n.max(1))
            );
        }
        println!("{n} chunks, {} bytes each", bytes / n.max(1) as usize);
    }
}
