//! The queue of scheduled block ticks, following the Minecraft Wiki (Tick, "Scheduled
//! tick"; Chunk format, "Tile ticks").
//!
//! A tick belongs to a block at a position and runs once its delay is over. Ticks due
//! together run by priority (lower first) and then in the order they were scheduled. A
//! block has at most one tick waiting at a time, and at most 65,536 run in a game tick;
//! the rest wait for the next one.

use levitas_world::hash::HashSet;
use std::collections::BTreeMap;

use levitas_nbt::{Compound, Tag};
use levitas_protocol::BlockPos;
use levitas_registry::BlockInfo;

use super::regions::{Route, Shares};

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
    /// In a part of a world: what the next one was when it became one.
    came_with: u64,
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

    /// Takes out the first tick due at `now`. Taken one at a time, the ticks behind it
    /// still count as waiting: a repeater about to switch does not ask for another tick
    /// when one before it updates it.
    pub fn pop_due(&mut self, now: u64) -> Option<(BlockPos, u16)> {
        let first = self.queue.first_entry()?;
        if first.key().due > now {
            return None;
        }
        let tick = first.remove();
        self.waiting.remove(&tick);
        Some(tick)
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

impl Shares for BlockTicks {
    fn share(&mut self, route: &Route) -> Vec<Self> {
        let mut parts: Vec<Self> = (0..route.parts)
            .map(|_| Self {
                next: self.next,
                came_with: self.next,
                ..Self::default()
            })
            .collect();
        let leaves = |_: &Turn, (pos, _): &mut (BlockPos, u16)| route.block(*pos) > 0;
        for (turn, tick) in self.queue.extract_if(.., leaves) {
            let part = &mut parts[route.block(tick.0) - 1];
            self.waiting.remove(&tick);
            part.waiting.insert(tick);
            part.queue.insert(turn, tick);
        }
        parts
    }

    fn rejoin(&mut self, part: Self) {
        for (mut turn, tick) in part.queue {
            // Other parts numbered theirs alike.
            if turn.number >= part.came_with {
                turn.number = self.next;
                self.next += 1;
            }
            self.queue.insert(turn, tick);
        }
        self.waiting.extend(part.waiting);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use levitas_registry::block;

    fn take_due(t: &mut BlockTicks, now: u64) -> Vec<(BlockPos, u16)> {
        std::iter::from_fn(|| t.pop_due(now)).collect()
    }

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
        assert!(take_due(&mut t, 100).is_empty());
        let order = |due: Vec<(BlockPos, u16)>| due.iter().map(|d| d.0.x).collect::<Vec<_>>();
        assert_eq!(order(take_due(&mut t, 101)), [3]);
        assert_eq!(order(take_due(&mut t, 102)), [5, 2, 1, 4]);
        assert!(
            t.add(9, 0, at(1), block::STONE),
            "it may be scheduled again"
        );
        t.drop_chunk((0, 0));
        assert!(!t.contains(at(1), block::STONE));
    }
}
