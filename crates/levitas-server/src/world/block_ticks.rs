//! The queue of scheduled block ticks, following the Minecraft Wiki (Tick, "Scheduled
//! tick"; Chunk format, "Tile ticks").
//!
//! A tick belongs to a block at a position and runs once its delay is over. Ticks due
//! together run by priority (lower first) and then in the order they were scheduled. A
//! block has at most one tick waiting at a time, and at most 65,536 run in a game tick;
//! the rest wait for the next one.

use std::collections::{BTreeMap, HashSet};

use levitas_nbt::{Compound, Tag};
use levitas_protocol::BlockPos;
use levitas_registry::BlockInfo;

/// The most ticks that run in one game tick.
pub const MAX_TICKS: usize = 65_536;

/// When a tick runs: by time, then priority, then age.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Turn {
    due: u64,
    priority: i8,
    number: u64,
}

#[derive(Default)]
pub struct BlockTicks {
    queue: BTreeMap<Turn, (BlockPos, u16)>,
    /// The blocks (by their first state) with a tick waiting.
    waiting: HashSet<(BlockPos, u16)>,
    next: u64,
}

impl BlockTicks {
    /// Whether a tick waits for this block (given by its first state) at `pos`.
    pub fn contains(&self, pos: BlockPos, block: u16) -> bool {
        self.waiting.contains(&(pos, block))
    }

    /// Adds a tick unless the block has one waiting already. Returns whether it did.
    pub fn add(&mut self, due: u64, priority: i8, pos: BlockPos, block: u16) -> bool {
        if !self.waiting.insert((pos, block)) {
            return false;
        }
        let turn = Turn {
            due,
            priority,
            number: self.next,
        };
        self.next += 1;
        self.queue.insert(turn, (pos, block));
        true
    }

    /// Takes out the ticks due at `now`, in the order they run.
    pub fn take_due(&mut self, now: u64) -> Vec<(BlockPos, u16)> {
        let mut due = Vec::new();
        while due.len() < MAX_TICKS {
            match self.queue.first_entry() {
                Some(e) if e.key().due <= now => {
                    let tick = e.remove();
                    self.waiting.remove(&tick);
                    due.push(tick);
                }
                _ => break,
            }
        }
        due
    }

    /// The ticks of a chunk in the vanilla `block_ticks` form, in the order they run.
    pub fn save(&self, chunk: (i32, i32), now: u64) -> Vec<Compound> {
        self.queue
            .iter()
            .filter(|(_, (pos, _))| pos.chunk() == chunk)
            .map(|(turn, (pos, block))| {
                Compound::new()
                    .with("i", BlockInfo::of(*block).name)
                    .with("x", pos.x)
                    .with("y", pos.y)
                    .with("z", pos.z)
                    .with("t", turn.due.saturating_sub(now) as i32)
                    .with("p", i32::from(turn.priority))
            })
            .collect()
    }

    /// Restores ticks saved with a chunk.
    pub fn load(&mut self, ticks: &[Tag], now: u64) {
        for tick in ticks.iter().filter_map(Tag::as_compound) {
            let (Some(name), Some(x), Some(y), Some(z)) =
                (tick.str("i"), tick.int("x"), tick.int("y"), tick.int("z"))
            else {
                continue;
            };
            let Some(info) = BlockInfo::by_name(name) else {
                continue;
            };
            self.add(
                now + tick.int("t").unwrap_or(0).max(0) as u64,
                tick.int("p").unwrap_or(0).clamp(-3, 3) as i8,
                BlockPos::new(x as i32, y as i32, z as i32),
                info.first_state,
            );
        }
    }

    /// Forgets the ticks of an unloaded chunk (they were saved with it).
    pub fn drop_chunk(&mut self, chunk: (i32, i32)) {
        self.queue.retain(|_, (pos, _)| pos.chunk() != chunk);
        self.waiting.retain(|(pos, _)| pos.chunk() != chunk);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use levitas_registry::block;

    #[test]
    fn ticks_run_by_time_then_priority_then_age() {
        let mut t = BlockTicks::default();
        let at = |x| BlockPos::new(x, 0, 0);
        t.add(5, 0, at(1), block::STONE);
        t.add(5, -1, at(2), block::STONE);
        t.add(4, 0, at(3), block::STONE);
        t.add(5, 0, at(4), block::STONE);
        t.add(5, -3, at(5), block::STONE);
        assert!(!t.add(9, 0, at(1), block::STONE), "one tick per block");
        // The order survives saving.
        let saved: Vec<Tag> = t.save((0, 0), 3).into_iter().map(Tag::Compound).collect();
        let mut t = BlockTicks::default();
        t.load(&saved, 100);
        assert!(t.take_due(100).is_empty());
        let order = |due: Vec<(BlockPos, u16)>| due.iter().map(|d| d.0.x).collect::<Vec<_>>();
        assert_eq!(order(t.take_due(101)), [3]);
        assert_eq!(order(t.take_due(102)), [5, 2, 1, 4]);
        assert!(
            t.add(9, 0, at(1), block::STONE),
            "it may be scheduled again"
        );
        t.drop_chunk((0, 0));
        assert!(!t.contains(at(1), block::STONE));
    }

    #[test]
    fn too_many_ticks_wait_for_the_next_turn() {
        let mut t = BlockTicks::default();
        for i in 0..MAX_TICKS as i32 + 10 {
            t.add(1, 0, BlockPos::new(i, 0, 0), block::STONE);
        }
        assert_eq!(t.take_due(1).len(), MAX_TICKS);
        assert_eq!(t.take_due(2).len(), 10);
    }
}
