//! Pistons and sticky pistons: moving up to 12 blocks, breaking the fragile ones in the
//! way, and pulling blocks back when sticky, with whatever slime and honey blocks among
//! them take along.
//!
//! Follows the Minecraft Wiki (Piston, Block update, Moving Piston, Slime Block, Honey
//! Block, Quasi-connectivity, Zero-ticking). A piston answers power on any side but its
//! front, and power that would reach the block above it. It looks at its power only when
//! something updates it, and then asks for a *block event*. Block events run once a tick,
//! after scheduled ticks and random ticks, and look at the power again. Clients animate
//! the move themselves from the event, so they are told of the blocks' new places only as
//! the blocks arrive.
//!
//! Blocks take two ticks to move, half a block each, and arrive at the start of the
//! third; until then a `moving_piston` stands in for each of them. A piston losing its
//! power before that retracts at once, and a sticky one then leaves the block behind:
//! the block is put in its place right away. Pushing entities along is up to
//! [`super::piston_push`].

use levitas_world::hash::HashSet;
use std::collections::{BTreeMap, VecDeque};

use levitas_nbt::Compound;
use levitas_registry::{block_entity_type, STATE_BLOCK};
use levitas_world::anvil::{state_from_nbt, state_nbt};

use super::redstone::OBSERVER_TICKS;
use super::regions::{Route, Shares};
use super::vibrations::{Cause, Event};
use super::*;
use crate::blocks::piston::{
    arrives_as, can_be_pulled, drags, head, is_extended, is_head, is_moving, is_piston, is_sticky,
    moving, reaction, sticks_to, Reaction, PUSH_LIMIT,
};
use crate::blocks::{self, offset, prop, with_bool, Dir};

/// What a piston's block event tells clients: go out, go back, or go back without the
/// block that was on its way.
const EVENT_EXTEND: u8 = 0;
const EVENT_RETRACT: u8 = 1;
const EVENT_DROP: u8 = 2;
/// Half steps a block takes to its new place.
const STEPS: u8 = 2;
/// The most block events in one tick; more wait for the next.
const MAX_EVENTS: usize = 10_000;

/// A block on its way, by the place it is going to.
pub struct Mover {
    pub pos: BlockPos,
    pub state: u16,
    /// The way its piston faces.
    pub facing: Dir,
    pub extending: bool,
    /// Whether this is the piston itself: its head going out, or its base while the head
    /// comes back.
    pub source: bool,
    /// Half blocks it has moved.
    pub steps: u8,
}

impl Mover {
    /// The way it moves.
    pub fn way(&self) -> Dir {
        if self.extending {
            self.facing
        } else {
            self.facing.opposite()
        }
    }

    /// Whether it stays where it is: a base waiting for its head.
    pub fn stands(&self) -> bool {
        self.source && !self.extending
    }

    /// Where it came from.
    fn left(&self) -> BlockPos {
        offset(self.pos, self.way().opposite())
    }

    /// The fields of vanilla's `minecraft:piston` block entity.
    fn data(&self) -> Compound {
        Compound::new()
            .with("blockState", state_nbt(self.state))
            .with("facing", self.facing.face() as i32)
            .with("progress", f32::from(self.steps) / f32::from(STEPS))
            .with("extending", self.extending)
            .with("source", self.source)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Action {
    Extend,
    Retract,
}

/// The pistons of a world that have something to do.
#[derive(Default)]
pub struct Pistons {
    /// Block events waiting for their turn, each for a kind of piston at a position.
    events: VecDeque<(BlockPos, u16, Action)>,
    /// The same, to look up.
    asked: HashSet<(BlockPos, u16, Action)>,
    /// Moving blocks in the order they set off.
    pub movers: BTreeMap<u64, Mover>,
    /// The same by the place they go to, and by the place they leave.
    to: HashMap<BlockPos, u64>,
    from: HashMap<BlockPos, u64>,
    next: u64,
    /// In a part of a world: what the next one was when it became one.
    came_with: u64,
    /// The part of a piston a creative player just broke: the rest drops nothing.
    pub no_drop: Option<BlockPos>,
}

impl Pistons {
    fn add(&mut self, mover: Mover) {
        self.put(self.next, mover);
        self.next += 1;
    }

    fn put(&mut self, id: u64, mover: Mover) {
        self.to.insert(mover.pos, id);
        if !mover.stands() {
            self.from.insert(mover.left(), id);
        }
        self.movers.insert(id, mover);
    }

    fn remove(&mut self, id: u64) -> Option<Mover> {
        let mover = self.movers.remove(&id)?;
        if self.to.get(&mover.pos) == Some(&id) {
            self.to.remove(&mover.pos);
        }
        let left = mover.left();
        if self.from.get(&left) == Some(&id) {
            self.from.remove(&left);
        }
        Some(mover)
    }

    /// Where blocks move.
    pub(super) fn places(&self) -> impl Iterator<Item = BlockPos> + '_ {
        self.movers.values().map(|m| m.pos)
    }

    /// The block moving into `pos`.
    pub fn arriving(&self, pos: BlockPos) -> Option<&Mover> {
        self.movers.get(self.to.get(&pos)?)
    }

    /// The block moving out of `pos`.
    pub fn leaving(&self, pos: BlockPos) -> Option<&Mover> {
        self.movers.get(self.from.get(&pos)?)
    }
}

/// The blocks a piston moves, and those it breaks on the way.
#[derive(Default)]
struct Plan {
    moved: Vec<BlockPos>,
    broken: Vec<BlockPos>,
}

impl World {
    /// Whether a piston at `pos` facing `facing` is powered: from any side but its
    /// front, or as if it were in the block above (quasi-connectivity).
    fn piston_powered(&self, pos: BlockPos, facing: Dir) -> bool {
        let sides = Dir::ALL
            .into_iter()
            .filter(|&d| d != facing)
            .any(|d| self.power_from(offset(pos, d), d.opposite(), true) > 0);
        sides || self.power_at(offset(pos, Dir::Up)) > 0
    }

    /// An updated piston: it asks to extend when powered, if it can, and to retract when
    /// not.
    pub(super) fn react_piston(&mut self, pos: BlockPos, state: u16) {
        let Some(facing) = blocks::facing(state) else {
            return;
        };
        let extended = is_extended(state);
        let powered = self.piston_powered(pos, facing);
        let action = if powered && !extended {
            if self.plan(offset(pos, facing), facing, pos, None).is_none() {
                return; // stuck
            }
            Action::Extend
        } else if !powered && extended {
            Action::Retract
        } else {
            return;
        };
        let event = (pos, BlockInfo::of(state).first_state, action);
        if self.pistons.asked.insert(event) {
            self.pistons.events.push_back(event);
        }
    }

    /// Runs the block events: pistons extend and retract. Those that a move sets off run
    /// in the same tick.
    pub(super) fn tick_block_events(&mut self) {
        for _ in 0..MAX_EVENTS {
            if self.redstone_waits() {
                return; // once the pistons' power is worked out
            }
            let Some(event) = self.pistons.events.pop_front() else {
                return;
            };
            self.pistons.asked.remove(&event);
            let (pos, kind, action) = event;
            let Some(state) = self.loaded_block(pos) else {
                continue;
            };
            if BlockInfo::of(state).first_state != kind {
                continue;
            }
            let Some(facing) = blocks::facing(state) else {
                continue;
            };
            // The power may have changed since the piston asked.
            let powered = self.piston_powered(pos, facing);
            match action {
                Action::Extend if powered && !is_extended(state) => {
                    self.extend(pos, state, facing);
                }
                Action::Retract if !powered && is_extended(state) => {
                    self.retract(pos, state, facing);
                }
                _ => {}
            }
            self.tick_redstone();
        }
    }

    /// Works out what moves when the block at `start` goes `way`, or `None` if something
    /// is in the way or it is too much. The piston at `base` never moves, and `gone` is
    /// where its head was.
    fn plan(
        &self,
        start: BlockPos,
        way: Dir,
        base: BlockPos,
        gone: Option<BlockPos>,
    ) -> Option<Plan> {
        let mut plan = Plan::default();
        // Blocks to look at: in the way of a moved one, or touching a sticky one.
        let mut near: Vec<(BlockPos, Option<u16>)> = vec![(start, None)];
        let mut next = 0;
        while let Some(&(at, dragged_by)) = near.get(next) {
            next += 1;
            if plan.moved.contains(&at) || plan.broken.contains(&at) {
                continue;
            }
            let state = if Some(at) == gone {
                Some(block::AIR)
            } else {
                self.loaded_block(at)
            };
            if let Some(sticky) = dragged_by {
                let held = at == base || !state.is_some_and(|s| sticks_to(sticky, s));
                if held {
                    continue;
                }
            }
            // Pistons move nothing out of the world or out of loaded chunks.
            let state = state?;
            if !self.border.contains(at.x, at.z) {
                return None;
            }
            match reaction(state) {
                Reaction::Empty => {}
                Reaction::Destroy => plan.broken.push(at),
                Reaction::Block => return None,
                Reaction::Push => {
                    if at == base
                        || plan.moved.len() == PUSH_LIMIT
                        || self.block_entities.contains_key(&at)
                    {
                        return None;
                    }
                    plan.moved.push(at);
                    let ahead = offset(at, way);
                    near.push((ahead, None));
                    if drags(state) {
                        near.extend(
                            Dir::ALL
                                .map(|d| offset(at, d))
                                .into_iter()
                                .filter(|&q| q != ahead)
                                .map(|q| (q, Some(state))),
                        );
                    }
                }
            }
        }
        // The furthest ahead go first.
        let step = way.step();
        plan.moved
            .sort_by_key(|p| -(p.x * step[0] + p.y * step[1] + p.z * step[2]));
        Some(plan)
    }

    /// Sets off the blocks of a plan. Returns the places that changed.
    fn set_off(&mut self, plan: &Plan, facing: Dir, extending: bool) -> Vec<BlockPos> {
        let way = if extending { facing } else { facing.opposite() };
        let states: Vec<u16> = plan.moved.iter().map(|&p| self.block(p)).collect();
        let mut touched = Vec::with_capacity(plan.moved.len() * 2);
        for (&from, &state) in plan.moved.iter().zip(&states) {
            let to = offset(from, way);
            self.pistons.add(Mover {
                pos: to,
                state,
                facing,
                extending,
                source: false,
                steps: 0,
            });
            self.set_block_unseen(to, moving(facing, false));
            touched.push(to);
        }
        for &from in &plan.moved {
            if !touched.contains(&from) {
                self.set_block_unseen(from, block::AIR);
                touched.push(from);
            }
        }
        touched
    }

    fn extend(&mut self, pos: BlockPos, state: u16, facing: Dir) {
        let front = offset(pos, facing);
        let Some(plan) = self.plan(front, facing, pos, None) else {
            return;
        };
        // Clients see the broken blocks go first, so they work out the same move.
        for &broken in &plan.broken {
            let old = self.block(broken);
            self.pop_block(broken, old);
        }
        self.piston_event(pos, state, EVENT_EXTEND, facing);
        let mut touched = self.set_off(&plan, facing, true);
        let sticky = is_sticky(state);
        self.pistons.add(Mover {
            pos: front,
            state: head(facing, sticky),
            facing,
            extending: true,
            source: true,
            steps: 0,
        });
        self.set_block_unseen(front, moving(facing, sticky));
        self.set_block_unseen(pos, with_bool(state, "extended", true));
        touched.push(front);
        touched.extend(&plan.broken);
        self.unsettle(touched);
        let pitch = 0.6 + self.rng.f64() as f32 * 0.25;
        self.piston_sound("minecraft:block.piston.extend", pos, pitch);
        let cause = Cause::by(None).with_block(state);
        self.block_event_heard(Event::BlockActivate, pos, cause);
    }

    fn retract(&mut self, pos: BlockPos, state: u16, facing: Dir) {
        let sticky = is_sticky(state);
        let front = offset(pos, facing);
        // Loads the chunk in front if needed, with what is moving in it.
        self.block(front);
        // A head still on its way out turns back at once. The block it was pushing is
        // put in its place, and a sticky piston leaves it there.
        let mut dropped = false;
        if let Some(&id) = self.pistons.to.get(&front) {
            if self.pistons.movers[&id].source {
                self.pistons.remove(id);
                let ahead = offset(front, facing);
                let pushed = self.pistons.to.get(&ahead).copied().filter(|id| {
                    let m = &self.pistons.movers[id];
                    m.extending && !m.source && m.facing == facing
                });
                if let Some(id) = pushed.filter(|_| sticky) {
                    dropped = true;
                    self.land(vec![id], true);
                }
            }
        }
        let action = if dropped { EVENT_DROP } else { EVENT_RETRACT };
        self.piston_event(pos, state, action, facing);

        self.pistons.add(Mover {
            pos,
            state: with_bool(state, "extended", false),
            facing,
            extending: false,
            source: true,
            steps: 0,
        });
        self.set_block_unseen(pos, moving(facing, sticky));
        let front_state = self.block(front);
        if is_head(front_state) || is_moving(front_state) {
            self.set_block_unseen(front, block::AIR);
        }
        let mut touched = vec![pos, front];
        if sticky && !dropped {
            let ahead = offset(front, facing);
            let pulls = self.loaded_block(ahead).is_some_and(can_be_pulled);
            if let Some(plan) = pulls
                .then(|| self.plan(ahead, facing.opposite(), pos, Some(front)))
                .flatten()
            {
                for &broken in &plan.broken {
                    let old = self.block(broken);
                    self.pop_block(broken, old);
                }
                touched.extend(&plan.broken);
                touched.extend(self.set_off(&plan, facing, false));
            }
        }
        self.unsettle(touched);
        let pitch = 0.6 + self.rng.f64() as f32 * 0.2;
        self.piston_sound("minecraft:block.piston.contract", pos, pitch);
        let cause = Cause::by(None).with_block(state);
        self.block_event_heard(Event::BlockDeactivate, pos, cause);
    }

    /// Lets the blocks around places a move emptied or filled see to their support.
    fn unsettle(&mut self, touched: Vec<BlockPos>) {
        for pos in touched {
            self.update_neighbors(pos);
        }
    }

    fn piston_sound(&mut self, name: &str, pos: BlockPos, pitch: f32) {
        let centre = [pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5);
        self.play_sound_at(name, centre, 0.5, pitch, None);
    }

    /// Tells clients to animate a piston. Sent before the blocks change, since clients
    /// work the move out from the blocks they still see.
    fn piston_event(&mut self, pos: BlockPos, state: u16, action: u8, facing: Dir) {
        self.broadcast(
            Writer::packet(clientbound::BLOCK_EVENT)
                .position(pos)
                .u8(action)
                .u8(facing.face() as u8)
                .varint(i32::from(STATE_BLOCK[usize::from(state)])),
            None,
        );
    }

    /// Moves the blocks on their way on by half a block, with the entities they push, and
    /// puts those that arrived in place.
    pub(super) fn tick_moving_blocks(&mut self) {
        if self.pistons.movers.is_empty() {
            return;
        }
        let arrived: Vec<u64> = self
            .pistons
            .movers
            .iter()
            .filter(|(_, m)| m.steps >= STEPS)
            .map(|(&id, _)| id)
            .collect();
        if !arrived.is_empty() {
            self.land(arrived, false);
            self.tick_redstone();
        }
        if self.pistons.movers.is_empty() {
            return;
        }
        super::piston_push::push_entities(self);
        for m in self.pistons.movers.values_mut() {
            m.steps += 1;
        }
    }

    /// Puts moving blocks in their places. They all arrive before any of them looks
    /// around, so ones holding each other up stay together. A block dropped on a short
    /// pulse keeps its water.
    fn land(&mut self, ids: Vec<u64>, dropped: bool) {
        let mut landed = Vec::with_capacity(ids.len());
        for id in ids {
            let Some(mover) = self.pistons.remove(id) else {
                continue;
            };
            if !self.loaded_block(mover.pos).is_some_and(is_moving) {
                continue;
            }
            let state = if dropped && prop(mover.state, "waterlogged") == Some("true") {
                mover.state
            } else {
                arrives_as(mover.state)
            };
            self.set_block(mover.pos, state);
            landed.push((mover.pos, state));
            // An observer sees that it moved; one caught pulsing just stops.
            if blocks::name(state) == "minecraft:observer" && state == mover.state {
                self.schedule(mover.pos, state, OBSERVER_TICKS);
            }
            // Clients moved the rest on their own; make sure they have it right.
            let left = if mover.stands() {
                offset(mover.pos, mover.facing)
            } else {
                mover.left()
            };
            if let Some(now) = self.loaded_block(left).filter(|&s| !is_moving(s)) {
                self.broadcast(block_update(left, now), None);
            }
        }
        for &(pos, state) in &landed {
            if self.block(pos) != state {
                continue;
            }
            let settled = blocks::updated(state, pos, &mut |q| self.block(q));
            if is_air(settled) {
                self.pop_block(pos, state);
            } else if settled != state {
                self.set_block(pos, settled);
            }
        }
        for (pos, _) in landed {
            self.update_neighbors(pos);
            let state = self.block(pos);
            self.check_falling(pos, state);
        }
    }

    /// Part of a piston or a moving block was replaced by something else: what belonged
    /// to it goes too, so nothing is left hanging or appears twice.
    pub(super) fn piston_part_replaced(&mut self, pos: BlockPos, old: u16, new: u16) {
        let now = self.loaded_block(pos).unwrap_or(block::AIR);
        let mut head_facing = None;
        if is_moving(old) && !is_moving(now) {
            if let Some(&id) = self.pistons.to.get(&pos) {
                let mover = self.pistons.remove(id).expect("listed");
                if is_head(mover.state) {
                    head_facing = Some(mover.facing);
                }
            }
        }
        if is_head(old) && !is_head(now) && !is_moving(now) {
            head_facing = blocks::facing(old);
        }
        // Without its head, an extended piston falls apart.
        if let Some(facing) = head_facing {
            let base = offset(pos, facing.opposite());
            let state = self.loaded_block(base).unwrap_or(block::AIR);
            if is_extended(state) && blocks::facing(state) == Some(facing) {
                if self.pistons.no_drop == Some(pos) {
                    self.set_block(base, block::AIR);
                } else {
                    self.pop_block(base, state);
                }
                self.update_neighbors(base);
            }
        }
        self.pistons.no_drop = self.pistons.no_drop.filter(|&q| q != pos);
        // And without its piston, a head on its way out is gone.
        if is_extended(old) && !is_piston(new) && !is_moving(new) {
            let front = offset(pos, blocks::facing(old).unwrap_or(Dir::Up));
            let id = self.pistons.to.get(&front).copied().filter(|id| {
                let m = &self.pistons.movers[id];
                m.source && m.extending && m.left() == pos
            });
            if let Some(id) = id {
                self.pistons.remove(id);
                self.set_block(front, block::AIR);
                self.update_neighbors(front);
            }
        }
    }

    /// The moving blocks of a chunk as vanilla saves them.
    pub(super) fn movers_nbt(&self, chunk: (i32, i32)) -> Vec<Compound> {
        self.pistons
            .movers
            .values()
            .filter(|m| m.pos.chunk() == chunk)
            .map(|m| {
                m.data()
                    .with("id", "minecraft:piston")
                    .with("x", m.pos.x)
                    .with("y", m.pos.y)
                    .with("z", m.pos.z)
            })
            .collect()
    }

    /// The same for the chunk packet, so players coming near see them.
    pub(super) fn movers_shown(
        &self,
        chunk: (i32, i32),
    ) -> impl Iterator<Item = (BlockPos, i32, Option<Compound>)> + '_ {
        self.pistons
            .movers
            .values()
            .filter(move |m| m.pos.chunk() == chunk)
            .map(|m| (m.pos, block_entity_type::PISTON, Some(m.data())))
    }

    /// Restores a moving block saved on its way.
    pub(super) fn load_mover(&mut self, pos: BlockPos, nbt: &Compound) {
        let Some(facing) = nbt.int("facing").and_then(|f| Dir::from_face(f as i32)) else {
            return;
        };
        let progress = nbt.float("progress").unwrap_or(0.0);
        self.pistons.add(Mover {
            pos,
            state: nbt.get("blockState").map_or(block::AIR, state_from_nbt),
            facing,
            extending: nbt.int("extending") == Some(1),
            source: nbt.int("source") == Some(1),
            steps: (progress * f64::from(STEPS)).clamp(0.0, f64::from(STEPS)) as u8,
        });
    }

    /// Forgets the moving blocks of an unloaded chunk (they were saved with it).
    pub(super) fn unload_movers(&mut self, chunk: (i32, i32)) {
        let ids: Vec<u64> = self
            .pistons
            .movers
            .iter()
            .filter(|(_, m)| m.pos.chunk() == chunk)
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            self.pistons.remove(id);
        }
    }
}

impl Shares for Pistons {
    fn share(&mut self, route: &Route) -> Vec<Self> {
        let mut parts: Vec<Self> = (0..route.parts)
            .map(|_| Self {
                next: self.next,
                came_with: self.next,
                ..Self::default()
            })
            .collect();
        for event in std::mem::take(&mut self.events) {
            match route.block(event.0) {
                0 => self.events.push_back(event),
                to => {
                    self.asked.remove(&event);
                    parts[to - 1].asked.insert(event);
                    parts[to - 1].events.push_back(event);
                }
            }
        }
        let leaving = self
            .movers
            .iter()
            .filter(|(_, m)| route.block(m.pos) > 0)
            .map(|(&id, _)| id);
        for id in leaving.collect::<Vec<_>>() {
            if let Some(mover) = self.remove(id) {
                parts[route.block(mover.pos) - 1].put(id, mover);
            }
        }
        parts
    }

    fn rejoin(&mut self, part: Self) {
        self.events.extend(part.events);
        self.asked.extend(part.asked);
        for (id, mover) in part.movers {
            // Other parts numbered theirs alike.
            if id >= part.came_with {
                self.add(mover);
            } else {
                self.put(id, mover);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::with;

    fn world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-piston-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        let _ = std::fs::remove_dir_all(&dir); // from an earlier process of this ID
        let (mut world, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        for cx in -1..=1 {
            for cz in -1..=1 {
                world.chunk(cx, cz);
            }
        }
        world
    }

    fn state(name: &str) -> u16 {
        BlockInfo::by_name(name).unwrap().default_state
    }

    fn settle(w: &mut World, ticks: u64) {
        for _ in 0..ticks {
            w.tick += 1;
            w.tick_scheduled();
            w.tick_redstone();
            w.tick_block_events();
            w.tick_moving_blocks();
        }
    }

    #[test]
    fn pistons_push_rows_and_sticky_ones_pull_back() {
        let mut w = world();
        let y = -60;
        let piston = BlockPos::new(0, y, 0);
        w.set_block(
            piston,
            with(state("minecraft:sticky_piston"), "facing", "east"),
        );
        for x in 1..=3 {
            w.set_block(BlockPos::new(x, y, 0), block::STONE);
        }
        let torch = BlockPos::new(4, y, 0);
        w.set_block(torch, state("minecraft:torch"));
        settle(&mut w, 2);

        let lever = BlockPos::new(-1, y, 0);
        let on = with_bool(
            with(
                with(state("minecraft:lever"), "face", "wall"),
                "facing",
                "west",
            ),
            "powered",
            true,
        );
        w.set_block(lever, on);
        settle(&mut w, 4);
        assert_eq!(prop(w.block(piston), "extended"), Some("true"));
        assert_eq!(
            blocks::name(w.block(BlockPos::new(1, y, 0))),
            "minecraft:piston_head"
        );
        for x in 2..=4 {
            assert_eq!(w.block(BlockPos::new(x, y, 0)), block::STONE, "x = {x}");
        }
        assert!(!w.items.is_empty(), "the torch broke and dropped");

        w.set_block(lever, with_bool(on, "powered", false));
        settle(&mut w, 4);
        assert_eq!(prop(w.block(piston), "extended"), Some("false"));
        assert_eq!(w.block(BlockPos::new(1, y, 0)), block::STONE, "pulled back");
        assert!(is_air(w.block(BlockPos::new(2, y, 0))));
    }

    #[test]
    fn pistons_cannot_push_obsidian_or_more_than_twelve() {
        let mut w = world();
        let y = -60;
        let piston = BlockPos::new(0, y, 0);
        w.set_block(piston, with(state("minecraft:piston"), "facing", "east"));
        w.set_block(BlockPos::new(1, y, 0), state("minecraft:obsidian"));
        w.set_block(
            BlockPos::new(0, y + 1, 0),
            state("minecraft:redstone_block"),
        );
        settle(&mut w, 4);
        assert_eq!(prop(w.block(piston), "extended"), Some("false"));

        // Thirteen blocks are one too many; twelve go.
        let row = |w: &mut World, n: i32| {
            for x in 1..=13 {
                let s = if x <= n { block::STONE } else { block::AIR };
                w.set_block(BlockPos::new(x, y, 3), s);
            }
        };
        let second = BlockPos::new(0, y, 3);
        w.set_block(second, with(state("minecraft:piston"), "facing", "east"));
        row(&mut w, 13);
        w.set_block(
            BlockPos::new(0, y + 1, 3),
            state("minecraft:redstone_block"),
        );
        settle(&mut w, 4);
        assert_eq!(prop(w.block(second), "extended"), Some("false"));
        // Like vanilla, the piston only looks again when something next to it changes.
        row(&mut w, 12);
        w.set_block(BlockPos::new(0, y + 1, 3), block::AIR);
        settle(&mut w, 2);
        w.set_block(
            BlockPos::new(0, y + 1, 3),
            state("minecraft:redstone_block"),
        );
        settle(&mut w, 4);
        assert_eq!(prop(w.block(second), "extended"), Some("true"));
        assert_eq!(w.block(BlockPos::new(13, y, 3)), block::STONE);
    }
}
