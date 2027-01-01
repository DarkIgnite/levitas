//! Where new chunks come from, and generating them away from the world thread.
//!
//! Generating real terrain takes milliseconds per chunk, far too long to do on the tick
//! thread for the hundreds of chunks a joining player needs. A pool of worker threads
//! generates the areas the world asks for and hands their chunks back through a channel.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use levitas_pumpkin::PumpkinTerrain;
use levitas_world::Chunk;
use tokio::sync::mpsc as tokio_mpsc;

/// A generator of chunks.
pub trait Terrain: Send + Sync {
    fn generate(&self, x: i32, z: i32) -> Chunk;

    /// Chunks per side of the square areas generated together: trees and structures
    /// cross chunk borders, so real terrain comes out right only a whole area at a time.
    fn area(&self) -> i32 {
        1
    }

    /// Every chunk of area (`ax`, `az`), the one holding chunks
    /// `ax * area..(ax + 1) * area` along x and likewise along z.
    fn generate_area(&self, ax: i32, az: i32) -> Vec<Generated> {
        vec![Generated::new((ax, az), self.generate(ax, az))]
    }

    /// Where players spawn in a new world: a block position to stand at.
    fn spawn_point(&self) -> [i32; 3];

    /// Whether generating is so cheap that chunks are made on the spot, and not worth
    /// saving until something changes in them.
    fn is_cheap(&self) -> bool {
        false
    }

    /// The nearest stronghold, for eyes of ender: `Err` while still being worked out.
    fn stronghold_near(&self, _x: i32, _z: i32) -> Result<Option<[i32; 3]>, ()> {
        Ok(None)
    }

    /// The nearest start of `structure` within `radius` chunks, for explorer maps.
    fn structure_near(&self, _structure: &str, _x: i32, _z: i32, _radius: i32) -> Option<[i32; 3]> {
        None
    }

    /// The nearest place with one of these biomes, looking `reach` blocks out in steps of
    /// `step` (sideways, and up and down), for `/locate`.
    fn biome_near(
        &self,
        _biomes: &[String],
        _from: [i32; 3],
        _reach: i32,
        _step: [i32; 2],
    ) -> Option<(String, [i32; 3])> {
        None
    }

    /// The pieces of every `structure` that may reach chunk (`x`, `z`): for each its
    /// lowest and highest block. `None` while that is still being worked out.
    fn structure_pieces(&self, _structure: &str, _x: i32, _z: i32) -> Option<Vec<[[i32; 3]; 2]>> {
        Some(Vec::new())
    }
}

impl Terrain for PumpkinTerrain {
    fn generate(&self, x: i32, z: i32) -> Chunk {
        PumpkinTerrain::generate(self, x, z)
    }

    fn spawn_point(&self) -> [i32; 3] {
        PumpkinTerrain::spawn_point(self)
    }

    fn area(&self) -> i32 {
        levitas_pumpkin::AREA
    }

    fn generate_area(&self, ax: i32, az: i32) -> Vec<Generated> {
        PumpkinTerrain::generate_area(self, ax, az)
    }

    fn stronghold_near(&self, x: i32, z: i32) -> Result<Option<[i32; 3]>, ()> {
        PumpkinTerrain::stronghold_near(self, x, z)
    }

    fn structure_near(&self, structure: &str, x: i32, z: i32, radius: i32) -> Option<[i32; 3]> {
        PumpkinTerrain::structure_near(self, structure, x, z, radius)
    }

    fn biome_near(
        &self,
        biomes: &[String],
        from: [i32; 3],
        reach: i32,
        step: [i32; 2],
    ) -> Option<(String, [i32; 3])> {
        PumpkinTerrain::biome_near(self, biomes, from, reach, step)
    }

    fn structure_pieces(&self, structure: &str, x: i32, z: i32) -> Option<Vec<[[i32; 3]; 2]>> {
        PumpkinTerrain::structure_pieces(self, structure, x, z)
    }
}

pub use levitas_world::Generated;

/// Worker threads that generate areas on request.
#[derive(Clone)]
pub struct GenerationPool {
    orders: Arc<Orders>,
}

/// The world's end of the queue: once it is gone, the workers stop.
struct Orders(Arc<Queue>);

#[derive(Default)]
struct Queue {
    jobs: Mutex<Jobs>,
    changed: Condvar,
}

#[derive(Default)]
struct Jobs {
    /// What is still to be made, in the order it was asked for.
    waiting: Vec<Job>,
    closed: bool,
}

struct Job {
    area: (i32, i32),
    /// How far it is from the nearest player who waits for it, squared; `None` if
    /// something else needs it.
    away: Option<i64>,
}

impl Queue {
    fn jobs(&self) -> MutexGuard<'_, Jobs> {
        self.jobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The most urgent area, once there is one. `None`: the world is gone.
    fn next(&self) -> Option<(i32, i32)> {
        let mut jobs = self.jobs();
        loop {
            if jobs.closed {
                return None;
            }
            let all = jobs.waiting.iter().enumerate();
            if let Some((i, _)) = all.min_by_key(|(_, job)| job.away) {
                return Some(jobs.waiting.remove(i).area);
            }
            jobs = self
                .changed
                .wait(jobs)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl Drop for Orders {
    fn drop(&mut self) {
        self.0.jobs().closed = true;
        self.0.changed.notify_all();
    }
}

impl GenerationPool {
    /// Starts `workers` threads; finished areas arrive on the returned receiver.
    pub fn start(
        terrain: Arc<dyn Terrain>,
        workers: usize,
    ) -> (Self, tokio_mpsc::UnboundedReceiver<Vec<Generated>>) {
        let queue = Arc::new(Queue::default());
        let (done, finished) = tokio_mpsc::unbounded_channel();
        for i in 0..workers.max(1) {
            let queue = Arc::clone(&queue);
            let done = done.clone();
            let terrain = Arc::clone(&terrain);
            std::thread::Builder::new()
                .name(format!("levitas-gen-{i}"))
                .spawn(move || {
                    while let Some((x, z)) = queue.next() {
                        if done.send(terrain.generate_area(x, z)).is_err() {
                            return;
                        }
                    }
                })
                .expect("generation thread starts");
        }
        let orders = Arc::new(Orders(queue));
        (GenerationPool { orders }, finished)
    }

    /// Asks for an area. If it is not `needed` for more than players to see it, it is only
    /// made as long as one would.
    pub fn request(&self, area: (i32, i32), needed: bool) {
        let queue = &self.orders.0;
        let away = (!needed).then_some(i64::MAX);
        queue.jobs().waiting.push(Job { area, away });
        queue.changed.notify_one();
    }

    /// An area asked for before is needed for more than players to see it after all.
    pub fn need(&self, area: (i32, i32)) {
        let mut jobs = self.orders.0.jobs();
        if let Some(job) = jobs.waiting.iter_mut().find(|job| job.area == area) {
            job.away = None;
        }
    }

    /// Tells where players are, in chunks, and how many chunks far they see; areas are
    /// `size` chunks wide. What is nearest to them is made first. Returns the areas that
    /// are not made after all, as whoever waited for them left.
    pub fn look_from(&self, players: &[(i32, i32)], sight: i32, size: i32) -> Vec<(i32, i32)> {
        let mut left = Vec::new();
        self.orders.0.jobs().waiting.retain_mut(|job| {
            if job.away.is_none() {
                return true;
            }
            let first = (job.area.0 * size, job.area.1 * size);
            let along =
                |from: i32, at: i32| i64::from((from - at).max(at - (from + size - 1)).max(0));
            let seen = players.iter().filter_map(|&(x, z)| {
                let (dx, dz) = (along(first.0, x), along(first.1, z));
                (dx.max(dz) <= i64::from(sight)).then_some(dx * dx + dz * dz)
            });
            job.away = seen.min();
            if job.away.is_none() {
                left.push(job.area);
            }
            job.away.is_some()
        });
        left
    }
}

/// Worker threads to use: all cores but one, which is left for the world and network.
pub fn default_workers() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get().saturating_sub(1).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flat::FlatGenerator;

    #[tokio::test]
    async fn pool_generates_requested_chunks() {
        let (pool, mut finished) = GenerationPool::start(Arc::new(FlatGenerator::new()), 2);
        for x in 0..4 {
            pool.request((x, -x), true);
        }
        let mut got: Vec<(i32, i32)> = Vec::new();
        for _ in 0..4 {
            got.extend(finished.recv().await.unwrap().into_iter().map(|g| g.pos));
        }
        got.sort_unstable();
        assert_eq!(got, [(0, 0), (1, -1), (2, -2), (3, -3)]);
    }

    #[test]
    fn the_nearest_areas_come_first_and_forsaken_ones_never() {
        let queue = Arc::new(Queue::default());
        let orders = Arc::new(Orders(Arc::clone(&queue)));
        let pool = GenerationPool { orders };
        for x in 0..4 {
            pool.request((x, 0), false);
        }
        pool.request((100, 0), true);
        // Areas are 8 chunks wide: the player stands in the third.
        assert_eq!(pool.look_from(&[(17, 3)], 10, 8), []);
        // One that no player waits for is needed by something else.
        assert_eq!(queue.next(), Some((100, 0)));
        assert_eq!(queue.next(), Some((2, 0)));
        // They went on, and the first areas are out of their sight.
        assert_eq!(pool.look_from(&[(30, 3)], 10, 8), [(0, 0), (1, 0)]);
        assert_eq!(queue.next(), Some((3, 0)));
        // Nobody sees this one any more either, but something came to need it.
        pool.request((5, 0), false);
        pool.need((5, 0));
        assert_eq!(pool.look_from(&[], 10, 8), []);
        assert_eq!(queue.next(), Some((5, 0)));
        drop(pool);
        assert_eq!(queue.next(), None);
    }
}
