//! Redstone in the world: power reaching blocks, dust carrying it, and the blocks that
//! answer it (lamps, doors, trapdoors, fence gates, TNT, torches, repeaters, ...).
//!
//! Follows the Minecraft Wiki (Block update, Redstone mechanics, Redstone Dust, Redstone
//! Torch, Redstone Repeater, Redstone Comparator). A changed block updates the blocks
//! the wiki lists for it: the six around it when it becomes another block, further ones
//! when it gives off power. Only updated blocks look at their power again, which is what
//! block update detectors are built on. Torches, repeaters, comparators and observers
//! then switch a few ticks later.
//!
//! Changes are noted by [`World::set_block`] and worked through by
//! [`World::tick_redstone`], which runs after every single cause (a block tick, a piston,
//! a player's click), and what a change brings about comes before the changes noted after
//! it. Nothing depends on the order of a hash map, so a machine always runs the same.

use std::collections::{HashSet, VecDeque};

use levitas_nbt::Compound;

use super::*;
use crate::blocks::redstone::{
    as_cross, attached_to, diode_output, is_comparator, is_conductor, is_diode, is_measurable,
    is_observer, is_repeater, is_torch, is_wire, listens, may_give_power, repeater_delay, strong,
    weak, wire_fed_by, wire_feeds, wire_power, wire_shape, MAX_POWER,
};
use crate::blocks::{self, offset, prop, same_block, with, with_bool, Dir};

/// The most redstone work done in one tick, as a guard against runaway contraptions.
/// What is left over waits for the next tick, and so do block ticks and pistons.
const MAX_WORK: usize = 20_000;
/// A lamp stays lit this long after its power goes.
const LAMP_OFF_DELAY: u64 = 4;
const TORCH_DELAY: u64 = 2;
/// A torch turned off this often within so many ticks burns out, and may light again
/// after a longer rest.
const BURNOUT_CHANGES: usize = 8;
const BURNOUT_TICKS: u64 = 60;
const BURNOUT_REST: u64 = 160;
const LEVEL_EVENT_TORCH_BURNOUT: i32 = 1502;
/// How long pressure plates stay down after something leaves them.
const PLATE_TICKS: u64 = 20;
/// Observers pulse for two ticks, two ticks after what they watch changes.
pub(super) const OBSERVER_TICKS: u64 = 2;
const COMPARATOR_DELAY: u64 = 2;
/// The order blocks around a change are updated in (Block update, "Neighbor changed").
const AROUND: [Dir; 6] = [
    Dir::West,
    Dir::East,
    Dir::Down,
    Dir::Up,
    Dir::North,
    Dir::South,
];

/// Something redstone still has to look at.
enum Work {
    /// A block that changed, from one state to another.
    Changed(BlockPos, u16, u16),
    /// A block that something next to it updated.
    Update(BlockPos),
    /// A block whose contents changed, without the block itself changing.
    Refilled(BlockPos),
}

/// The state of the redstone in a world that its blocks do not show.
#[derive(Default)]
pub struct Circuits {
    /// Blocks changed since redstone last settled.
    changes: Vec<(BlockPos, u16, u16)>,
    /// What is left to do; the last entry comes first.
    work: Vec<Work>,
    /// The work done this tick.
    spent: usize,
    spent_at: u64,
    /// Set while dust takes its new power, which spreads on its own.
    laying_dust: bool,
    /// Comparators' output levels, which their block states do not hold.
    comparators: HashMap<BlockPos, u8>,
    /// When torches last turned off.
    torches: HashMap<BlockPos, VecDeque<u64>>,
    /// The frequency each sculk sensor last heard.
    pub(super) sculk: HashMap<BlockPos, u8>,
}

/// What of a block's state its power output comes from.
fn power_shown(state: u16) -> [Option<&'static str>; 3] {
    ["powered", "lit", "power"].map(|p| prop(state, p))
}

impl World {
    fn state_at(&self, pos: BlockPos) -> u16 {
        self.loaded_block(pos).unwrap_or(block::AIR)
    }

    /// The power the block `state` at `pos` gives towards `to`, strong or weak. Only
    /// comparators and jukeboxes need the world: what they give is not in their state.
    fn emitted(&self, pos: BlockPos, state: u16, to: Dir, strong_only: bool) -> u8 {
        if !may_give_power(state) {
            return 0;
        }
        if is_comparator(state) {
            return if diode_output(state) == Some(to) {
                self.comparator_output(pos, state)
            } else {
                0
            };
        }
        if let Some(BlockEntity::Jukebox(j)) = self.block_entities.get(&pos) {
            return if !strong_only && j.signal() > 0 {
                MAX_POWER
            } else {
                0
            };
        }
        if strong_only {
            strong(state, to)
        } else {
            weak(state, to)
        }
    }

    fn comparator_output(&self, pos: BlockPos, state: u16) -> u8 {
        self.circuits
            .comparators
            .get(&pos)
            .copied()
            .unwrap_or_else(|| {
                if prop(state, "powered") == Some("true") {
                    MAX_POWER
                } else {
                    0
                }
            })
    }

    /// Strong power going into the block at `pos` from its neighbours. Dust counts only
    /// when `with_dust`.
    fn strong_into(&self, pos: BlockPos, with_dust: bool) -> u8 {
        let mut most = 0;
        for d in Dir::ALL {
            let at = offset(pos, d);
            let from = self.state_at(at);
            if !may_give_power(from) || (!with_dust && is_wire(from)) {
                continue;
            }
            most = most.max(self.emitted(at, from, d.opposite(), true));
            if most == MAX_POWER {
                break;
            }
        }
        most
    }

    /// The power the block at `from` gives its neighbour in direction `to`: its own, and
    /// if it conducts, the strong power it gets.
    pub(super) fn power_from(&self, from: BlockPos, to: Dir, with_dust: bool) -> u8 {
        let state = self.state_at(from);
        let own = if !with_dust && is_wire(state) {
            0
        } else {
            self.emitted(from, state, to, false)
        };
        if own < MAX_POWER && is_conductor(state) {
            own.max(self.strong_into(from, with_dust))
        } else {
            own
        }
    }

    /// The strongest power reaching the block at `pos` from any side.
    pub(super) fn power_at(&self, pos: BlockPos) -> u8 {
        self.power_at_excluding(pos, true)
    }

    fn power_at_excluding(&self, pos: BlockPos, with_dust: bool) -> u8 {
        let mut most = 0;
        for d in Dir::ALL {
            most = most.max(self.power_from(offset(pos, d), d.opposite(), with_dust));
            if most == MAX_POWER {
                break;
            }
        }
        most
    }

    /// Notes that something about the block at `pos` changed that its state does not
    /// show (what a container holds, say), so comparators read it again.
    pub(super) fn redstone_changed(&mut self, pos: BlockPos) {
        self.redstone_dirty.push(pos);
    }

    /// Notes a changed block. Every change of a block comes through here.
    pub(super) fn block_changed(&mut self, pos: BlockPos, old: u16, new: u16) {
        if !self.circuits.laying_dust {
            self.circuits.changes.push((pos, old, new));
        }
    }

    /// Whether more was left to do than one tick allows.
    pub(super) fn redstone_waits(&self) -> bool {
        !self.circuits.work.is_empty()
    }

    /// Works out everything the changes noted so far bring about at once.
    pub(super) fn tick_redstone(&mut self) {
        if self.circuits.spent_at != self.tick {
            self.circuits.spent_at = self.tick;
            self.circuits.spent = 0;
        }
        loop {
            // What the last step caused goes on top, the first cause topmost.
            let circuits = &mut self.circuits;
            circuits
                .work
                .extend(self.redstone_dirty.drain(..).rev().map(Work::Refilled));
            circuits.work.extend(
                circuits
                    .changes
                    .drain(..)
                    .rev()
                    .map(|(pos, old, new)| Work::Changed(pos, old, new)),
            );
            if circuits.spent >= MAX_WORK {
                return; // on with it next tick
            }
            let Some(work) = circuits.work.pop() else {
                return;
            };
            circuits.spent += 1;
            match work {
                Work::Changed(pos, old, new) => self.spread_change(pos, old, new),
                Work::Update(pos) => self.update_block(pos),
                Work::Refilled(pos) => {
                    let state = self.state_at(pos);
                    let mut next = Vec::new();
                    if may_give_power(state) {
                        self.around(pos, &mut next);
                        self.around(offset(pos, Dir::Down), &mut next);
                    }
                    if block_has_tag(state, "minecraft:rails") {
                        self.rails_around(pos, &mut next);
                    }
                    if listens(state) {
                        next.push(pos);
                    }
                    next.extend(self.comparators_reading(pos));
                    self.enqueue(next);
                }
            }
        }
    }

    /// Adds updates to do next, the first one first.
    fn enqueue(&mut self, next: Vec<BlockPos>) {
        self.circuits
            .work
            .extend(next.into_iter().rev().map(Work::Update));
    }

    /// Lists the blocks around `pos` that care about updates.
    fn around(&self, pos: BlockPos, next: &mut Vec<BlockPos>) {
        for d in AROUND {
            let at = offset(pos, d);
            if self.loaded_block(at).is_some_and(listens) {
                next.push(at);
            }
        }
    }

    /// Lists the rails a rail at `pos` may pass its power on to.
    fn rails_around(&self, pos: BlockPos, next: &mut Vec<BlockPos>) {
        for d in Dir::HORIZONTAL {
            let beside = offset(pos, d);
            for at in [offset(beside, Dir::Down), beside, offset(beside, Dir::Up)] {
                if self
                    .loaded_block(at)
                    .is_some_and(|s| block_has_tag(s, "minecraft:rails"))
                {
                    next.push(at);
                }
            }
        }
    }

    /// Lists what a repeater, comparator or observer updates as its output changes: the
    /// block in front of it and those around that one.
    fn in_front(&self, pos: BlockPos, state: u16, next: &mut Vec<BlockPos>) {
        if let Some(out) = diode_output(state) {
            let front = offset(pos, out);
            if self.loaded_block(front).is_some_and(listens) {
                next.push(front);
            }
            self.around(front, next);
        }
    }

    /// Lets everything around a changed block know.
    fn spread_change(&mut self, pos: BlockPos, old: u16, new: u16) {
        self.wake_observers(pos);
        let same = same_block(old, new);
        if !same {
            self.forget_replaced(pos, old, new);
        }
        let mut next = Vec::new();
        if same {
            if is_wire(new) {
                self.wire_turned(pos, &mut next);
            } else if power_shown(old) != power_shown(new) {
                self.output_changed(pos, old, new, &mut next);
            } else if crate::blocks::piston::is_piston(new) {
                self.around(pos, &mut next);
            } else if is_comparator(new) || block_has_tag(new, "minecraft:rails") {
                next.push(pos); // another mode, or another way the rail runs
            }
        } else {
            self.shape_dust(pos, is_wire(new));
            if listens(new) {
                next.push(pos);
            }
            self.around(pos, &mut next);
            for state in [old, new] {
                self.power_appeared(pos, state, &mut next);
            }
            // Dust joins or leaves what is near it on other levels.
            for d in Dir::HORIZONTAL {
                let beside = offset(pos, d);
                for at in [offset(beside, Dir::Up), offset(beside, Dir::Down)] {
                    if self.loaded_block(at).is_some_and(is_wire) {
                        next.push(at);
                    }
                }
            }
        }
        if is_measurable(old) || is_measurable(new) {
            next.extend(self.comparators_reading(pos));
        }
        self.enqueue(next);
    }

    /// Observers watching `pos` start their pulse.
    pub(super) fn wake_observers(&mut self, pos: BlockPos) {
        for d in AROUND {
            let at = offset(pos, d);
            let Some(state) = self.loaded_block(at).filter(|&s| may_give_power(s)) else {
                continue;
            };
            if is_observer(state)
                && blocks::facing(state) == Some(d.opposite())
                && prop(state, "powered") != Some("true")
            {
                self.schedule(at, state, OBSERVER_TICKS);
            }
        }
    }

    /// Drops what was known of a block that is gone.
    fn forget_replaced(&mut self, pos: BlockPos, old: u16, new: u16) {
        if is_comparator(old) && !is_comparator(self.state_at(pos)) {
            self.circuits.comparators.remove(&pos);
        }
        if !self.circuits.sculk.is_empty()
            && !blocks::name(self.state_at(pos)).ends_with("sculk_sensor")
        {
            self.circuits.sculk.remove(&pos);
        }
        self.piston_part_replaced(pos, old, new);
    }

    /// Lists what a source giving off more or less power updates.
    fn output_changed(&self, pos: BlockPos, old: u16, new: u16, next: &mut Vec<BlockPos>) {
        if !may_give_power(new) {
            if block_has_tag(new, "minecraft:rails") {
                self.around(pos, next);
                self.around(offset(pos, Dir::Down), next);
                self.rails_around(pos, next);
            }
            return;
        }
        if is_diode(new) || is_observer(new) {
            self.in_front(pos, new, next);
            return;
        }
        self.around(pos, next);
        if is_torch(new) {
            for d in AROUND {
                self.around(offset(pos, d), next);
            }
            return;
        }
        for d in AROUND {
            if strong(old, d) != strong(new, d) {
                self.around(offset(pos, d), next);
            }
        }
    }

    /// Lists what a source further than next to it updates as it comes or goes.
    fn power_appeared(&self, pos: BlockPos, state: u16, next: &mut Vec<BlockPos>) {
        if !may_give_power(state) {
            if block_has_tag(state, "minecraft:rails") {
                self.rails_around(pos, next);
            }
            return;
        }
        if is_diode(state) || is_observer(state) {
            self.in_front(pos, state, next);
        } else if is_torch(state) || is_wire(state) {
            for d in AROUND {
                self.around(offset(pos, d), next);
            }
        } else {
            for d in AROUND {
                if strong(state, d) > 0 {
                    self.around(offset(pos, d), next);
                }
            }
        }
    }

    /// Lists what dust that turned to other sides updates. As in vanilla that is little:
    /// the blocks behind the solid ones beside it.
    fn wire_turned(&self, pos: BlockPos, next: &mut Vec<BlockPos>) {
        for d in Dir::HORIZONTAL {
            let beside = offset(pos, d);
            let state = self.state_at(beside);
            if is_conductor(state) {
                self.around(beside, next);
            }
        }
    }

    /// Works out the shape of the dust that a block coming or going at `pos` may turn:
    /// `placed` if it is dust itself.
    fn shape_dust(&mut self, pos: BlockPos, placed: bool) {
        let below = offset(pos, Dir::Down);
        let mut near = [pos; 14];
        near[1] = below;
        for (i, d) in Dir::HORIZONTAL.into_iter().enumerate() {
            let beside = offset(pos, d);
            near[2 + 3 * i] = beside;
            near[3 + 3 * i] = offset(beside, Dir::Up);
            near[4 + 3 * i] = offset(beside, Dir::Down);
        }
        for at in near {
            let Some(state) = self.loaded_block(at).filter(|&s| is_wire(s)) else {
                continue;
            };
            // Fresh dust with nothing around is a cross.
            let before = if placed && at == pos {
                as_cross(state)
            } else {
                state
            };
            let shaped = wire_shape(before, at, &mut |q| self.state_at(q));
            if shaped != state {
                self.set_block(at, shaped);
            }
        }
    }

    /// The power dust at `pos` should have: fed in from outside, or one less than the
    /// strongest dust passing it on.
    fn dust_target(&self, pos: BlockPos) -> u8 {
        let fed = self.power_at_excluding(pos, false);
        if fed == MAX_POWER {
            return fed;
        }
        wire_fed_by(pos, &mut |q| self.state_at(q))
            .iter()
            .map(|q| wire_power(self.state_at(q)).saturating_sub(1))
            .fold(fed, u8::max)
    }

    /// Dust that something updated: if its power is no longer right, that and the power
    /// of all dust depending on it is worked out again.
    fn update_dust(&mut self, start: BlockPos, state: u16) {
        let power = wire_power(state);
        let target = self.dust_target(start);
        if target == power {
            return;
        }
        // The dust touched so far: its power before and now.
        let mut touched: HashMap<BlockPos, (u8, u8)> = HashMap::new();
        let mut order = vec![start];
        let mut by_power: [Vec<BlockPos>; MAX_POWER as usize + 1] = Default::default();
        touched.insert(start, (power, target));
        if target > power {
            by_power[usize::from(target)].push(start);
        } else {
            // First everything that may have had its power from here goes dark...
            touched.insert(start, (power, 0));
            let mut next = 0;
            while next < order.len() {
                let pos = order[next];
                next += 1;
                let (had, _) = touched[&pos];
                for to in wire_feeds(pos, &mut |q| self.state_at(q)).iter() {
                    let has = wire_power(self.state_at(to));
                    if has > 0 && has < had && !touched.contains_key(&to) {
                        touched.insert(to, (has, 0));
                        order.push(to);
                    }
                }
            }
            // ...then what still gets power, from outside or from other dust, is lit.
            for &pos in &order {
                let mut fed = self.power_at_excluding(pos, false);
                for from in wire_fed_by(pos, &mut |q| self.state_at(q)).iter() {
                    if !touched.contains_key(&from) {
                        fed = fed.max(wire_power(self.state_at(from)).saturating_sub(1));
                    }
                }
                if fed > 0 {
                    touched.get_mut(&pos).expect("listed").1 = fed;
                    by_power[usize::from(fed)].push(pos);
                }
            }
        }
        // Power spreads from the strongest dust down, one less per block.
        for level in (2..=MAX_POWER).rev() {
            for pos in std::mem::take(&mut by_power[usize::from(level)]) {
                if touched[&pos].1 != level {
                    continue; // stronger power got there first
                }
                for to in wire_feeds(pos, &mut |q| self.state_at(q)).iter() {
                    let entry = touched.entry(to).or_insert_with(|| {
                        order.push(to);
                        let has = wire_power(self.state_at(to));
                        (has, has)
                    });
                    if entry.1 < level - 1 {
                        entry.1 = level - 1;
                        by_power[usize::from(level - 1)].push(to);
                    }
                }
            }
        }
        self.circuits.spent += order.len();
        order.retain(|pos| touched[pos].0 != touched[pos].1);

        self.circuits.laying_dust = true;
        for &pos in &order {
            let state = self.state_at(pos);
            self.set_block(pos, with(state, "power", &touched[&pos].1.to_string()));
        }
        self.circuits.laying_dust = false;
        // Then everything within two blocks of the dust hears of it, once.
        let mut heard = HashSet::new();
        let mut next = Vec::new();
        for &pos in &order {
            self.wake_observers(pos);
            self.around_unheard(pos, &mut heard, &mut next);
            for d in AROUND {
                self.around_unheard(offset(pos, d), &mut heard, &mut next);
            }
        }
        self.enqueue(next);
    }

    /// Lists the blocks around `middle` that answer power and were not listed yet. Each
    /// middle is looked around only once, too.
    fn around_unheard(
        &self,
        middle: BlockPos,
        heard: &mut HashSet<(BlockPos, bool)>,
        next: &mut Vec<BlockPos>,
    ) {
        if !heard.insert((middle, true)) {
            return;
        }
        for d in AROUND {
            let at = offset(middle, d);
            let cares = self
                .loaded_block(at)
                .is_some_and(|s| listens(s) && !is_wire(s));
            if cares && heard.insert((at, false)) {
                next.push(at);
            }
        }
    }

    /// A block next to a change looks at its power.
    fn update_block(&mut self, pos: BlockPos) {
        let Some(state) = self.loaded_block(pos) else {
            return;
        };
        if is_wire(state) {
            self.update_dust(pos, state);
        } else if listens(state) {
            self.react(pos, state);
        }
    }

    /// A component next to a change answers the power it now gets.
    fn react(&mut self, pos: BlockPos, state: u16) {
        let n = blocks::name(state);
        if crate::blocks::piston::is_piston(state) {
            self.react_piston(pos, state);
        } else if n == "minecraft:hopper" {
            self.react_hopper(pos, state);
        } else if n == "minecraft:note_block" {
            self.react_note_block(pos, state);
        } else if n == "minecraft:bell" {
            self.react_bell(pos, state);
        } else if n == "minecraft:powered_rail" || n == "minecraft:activator_rail" {
            self.react_rail(pos, state);
        } else if n == "minecraft:dropper" || n == "minecraft:dispenser" {
            self.react_dispenser(pos, state);
        } else if n == "minecraft:crafter" {
            self.react_crafter(pos, state);
        } else if blocks::is_door(state) {
            // The lower half decides for both.
            let lower = if prop(state, "half") == Some("upper") {
                offset(pos, Dir::Down)
            } else {
                pos
            };
            let state = self.state_at(lower);
            if blocks::is_door(state) && prop(state, "half") == Some("lower") {
                self.react_door(lower, state);
            }
        } else if block_has_tag(state, "minecraft:trapdoors")
            || block_has_tag(state, "minecraft:fence_gates")
        {
            let powered = self.power_at(pos) > 0;
            if (prop(state, "powered") == Some("true")) != powered {
                let new = with_bool(with_bool(state, "powered", powered), "open", powered);
                self.set_block(pos, new);
                if (prop(state, "open") == Some("true")) != powered {
                    self.play_open_sound(pos, state, powered);
                }
            }
        } else if n == "minecraft:redstone_lamp" {
            let powered = self.power_at(pos) > 0;
            let lit = prop(state, "lit") == Some("true");
            if powered && !lit {
                self.set_block(pos, with_bool(state, "lit", true));
            } else if !powered && lit {
                self.schedule(pos, state, LAMP_OFF_DELAY);
            }
        } else if n == "minecraft:tnt" {
            if self.power_at(pos) > 0 {
                self.set_block_updating(pos, block::AIR);
                self.prime_tnt(pos, super::tnt::FUSE);
            }
        } else if is_repeater(state) {
            // A powered repeater or comparator pointing into its side locks it.
            let locked = self.side_input(pos, state, true) > 0;
            if locked != (prop(state, "locked") == Some("true")) {
                self.set_block(pos, with_bool(state, "locked", locked));
            }
            let input = self.repeater_input(pos, state) > 0;
            let on = prop(state, "powered") == Some("true");
            if !locked && input != on {
                let priority = if self.faces_other_diode(pos, state) {
                    -3
                } else if on {
                    -2
                } else {
                    -1
                };
                self.schedule_with(pos, state, repeater_delay(state), priority);
            }
        } else if is_comparator(state) {
            if self.comparator_target(pos, state) != self.comparator_output(pos, state) {
                let priority = if self.faces_other_diode(pos, state) {
                    -1
                } else {
                    0
                };
                self.schedule_with(pos, state, COMPARATOR_DELAY, priority);
            }
        } else if is_torch(state)
            && self.torch_should_light(pos, state) != (prop(state, "lit") == Some("true"))
        {
            self.schedule(pos, state, TORCH_DELAY);
        }
    }

    fn react_door(&mut self, pos: BlockPos, state: u16) {
        let upper = offset(pos, Dir::Up);
        let powered = self.power_at(pos) > 0 || self.power_at(upper) > 0;
        if (prop(state, "powered") == Some("true")) == powered {
            return;
        }
        let new = with_bool(with_bool(state, "powered", powered), "open", powered);
        self.set_block(pos, new);
        let top = self.state_at(upper);
        if blocks::is_door(top) {
            let top = with_bool(with_bool(top, "powered", powered), "open", powered);
            self.set_block(upper, top);
        }
        if (prop(state, "open") == Some("true")) != powered {
            self.play_open_sound(pos, state, powered);
        }
    }

    /// Whether the block in front of a repeater or comparator is another one that does
    /// not face back into it. Such chains switch ahead of others (Redstone Repeater,
    /// "Scheduled tick priority").
    fn faces_other_diode(&self, pos: BlockPos, state: u16) -> bool {
        let Some(out) = diode_output(state) else {
            return false;
        };
        let front = self.state_at(offset(pos, out));
        is_diode(front) && blocks::facing(front) != Some(out)
    }

    fn play_open_sound(&mut self, pos: BlockPos, state: u16, open: bool) {
        let n = blocks::name(state);
        let kind = if n.contains("iron") {
            "iron"
        } else if n.contains("copper") {
            "copper"
        } else {
            "wooden"
        };
        let what = if blocks::is_door(state) {
            "door"
        } else if n.ends_with("trapdoor") {
            "trapdoor"
        } else {
            "fence_gate"
        };
        let action = if open { "open" } else { "close" };
        let sound = if what == "fence_gate" {
            format!("minecraft:block.fence_gate.{action}")
        } else {
            format!("minecraft:block.{kind}_{what}.{action}")
        };
        self.play_sound(&sound, pos, None);
    }

    /// The power arriving at a repeater's back.
    fn repeater_input(&self, pos: BlockPos, state: u16) -> u8 {
        let Some(back) = blocks::facing(state) else {
            return 0;
        };
        self.power_from(offset(pos, back), back.opposite(), true)
    }

    /// Power coming into a repeater's or comparator's sides. Dust, blocks of redstone and
    /// strong power straight from a component count, and only diodes when `diodes_only`.
    fn side_input(&self, pos: BlockPos, state: u16, diodes_only: bool) -> u8 {
        let Some(back) = blocks::facing(state) else {
            return 0;
        };
        [back.clockwise(), back.counter_clockwise()]
            .into_iter()
            .map(|side| {
                let at = offset(pos, side);
                let s = self.state_at(at);
                if diodes_only && !is_diode(s) {
                    0
                } else if is_wire(s) {
                    wire_power(s)
                } else if blocks::name(s) == "minecraft:redstone_block" {
                    MAX_POWER
                } else {
                    self.emitted(at, s, side.opposite(), true)
                }
            })
            .max()
            .unwrap_or(0)
    }

    /// What a comparator should give out: its back input, compared with or less its
    /// side input.
    fn comparator_target(&self, pos: BlockPos, state: u16) -> u8 {
        let Some(back) = blocks::facing(state) else {
            return 0;
        };
        let behind = offset(pos, back);
        // A container behind it is read instead of any power, and so is one behind the
        // solid block behind it unless that block is fully powered.
        let input = self.measured(behind, back).unwrap_or_else(|| {
            let power = self.power_from(behind, back.opposite(), true);
            if power < MAX_POWER && is_conductor(self.state_at(behind)) {
                self.measured(offset(behind, back), back).unwrap_or(power)
            } else {
                power
            }
        });
        let side = self.side_input(pos, state, false);
        if prop(state, "mode") == Some("subtract") {
            input.saturating_sub(side)
        } else if input >= side {
            input
        } else {
            0
        }
    }

    /// A torch is lit unless the block it stands on or hangs from is powered.
    fn torch_should_light(&self, pos: BlockPos, state: u16) -> bool {
        let Some(support) = attached_to(state) else {
            return true;
        };
        self.power_from(offset(pos, support), support.opposite(), true) == 0
    }

    /// How often the torch at `pos` turned off within the last 60 ticks.
    fn torch_flickers(&mut self, pos: BlockPos) -> usize {
        let now = self.tick;
        let Some(times) = self.circuits.torches.get_mut(&pos) else {
            return 0;
        };
        while times.front().is_some_and(|t| t + BURNOUT_TICKS < now) {
            times.pop_front();
        }
        if times.is_empty() {
            self.circuits.torches.remove(&pos);
            return 0;
        }
        times.len()
    }

    /// A torch switches. One forced off eight times within 60 ticks burns out: it stays
    /// dark until something updates it after it has calmed down.
    fn torch_tick(&mut self, pos: BlockPos, state: u16) {
        let light = self.torch_should_light(pos, state);
        if light == (prop(state, "lit") == Some("true")) {
            return;
        }
        if light {
            if self.torch_flickers(pos) < BURNOUT_CHANGES {
                self.set_block(pos, with_bool(state, "lit", true));
            }
            return;
        }
        self.set_block(pos, with_bool(state, "lit", false));
        let now = self.tick;
        self.circuits.torches.entry(pos).or_default().push_back(now);
        if self.torch_flickers(pos) >= BURNOUT_CHANGES {
            self.level_event(LEVEL_EVENT_TORCH_BURNOUT, pos, 0);
            self.schedule(pos, state, BURNOUT_REST);
        }
    }

    /// Forgets what is only needed for a while or for loaded chunks: how torches in
    /// unloaded chunks flickered.
    pub(super) fn unload_circuits(&mut self, chunk: (i32, i32)) {
        self.circuits.torches.retain(|p, _| p.chunk() != chunk);
        self.circuits.comparators.retain(|p, _| p.chunk() != chunk);
        self.circuits.sculk.retain(|p, _| p.chunk() != chunk);
    }

    /// The comparators of a chunk as vanilla saves them, with their output levels.
    pub(super) fn comparators_nbt(&self, chunk: (i32, i32)) -> Vec<Compound> {
        let mut found: Vec<(BlockPos, u8)> = self
            .circuits
            .comparators
            .iter()
            .filter(|(p, _)| p.chunk() == chunk)
            .map(|(&p, &level)| (p, level))
            .collect();
        found.sort_unstable_by_key(|(p, _)| (p.y, p.z, p.x));
        found
            .into_iter()
            .map(|(p, level)| {
                Compound::new()
                    .with("id", "minecraft:comparator")
                    .with("x", p.x)
                    .with("y", p.y)
                    .with("z", p.z)
                    .with("OutputSignal", i32::from(level))
            })
            .collect()
    }

    /// Restores a saved comparator's output level.
    pub(super) fn load_comparator(&mut self, pos: BlockPos, nbt: &Compound) {
        let level = nbt.int("OutputSignal").unwrap_or(0).clamp(0, 15) as u8;
        self.circuits.comparators.insert(pos, level);
    }

    /// A scheduled tick of a redstone component: torches and repeaters switch, lamps go
    /// out, pressure plates come back up.
    pub(super) fn redstone_tick(&mut self, pos: BlockPos, state: u16) {
        let n = blocks::name(state);
        if n == "minecraft:redstone_lamp" {
            if self.power_at(pos) == 0 {
                self.set_block(pos, with_bool(state, "lit", false));
            }
        } else if is_repeater(state) {
            self.repeater_tick(pos, state);
        } else if is_comparator(state) {
            let output = self.comparator_target(pos, state);
            let before = self.comparator_output(pos, state);
            self.circuits.comparators.insert(pos, output);
            let new = with_bool(state, "powered", output > 0);
            if new != state {
                self.set_block(pos, new);
            } else if output != before {
                let mut next = Vec::new();
                self.in_front(pos, state, &mut next);
                self.enqueue(next);
            }
        } else if n == "minecraft:dropper" || n == "minecraft:dispenser" {
            self.dispense(pos, state);
        } else if n == "minecraft:crafter" {
            self.crafter_craft(pos, state);
        } else if is_observer(state) {
            if prop(state, "powered") == Some("true") {
                self.set_block(pos, with_bool(state, "powered", false));
            } else {
                let on = with_bool(state, "powered", true);
                self.set_block(pos, on);
                self.schedule(pos, on, OBSERVER_TICKS);
            }
        } else if is_torch(state) {
            self.torch_tick(pos, state);
        } else if n.ends_with("_pressure_plate") {
            if !self.someone_on(pos) {
                self.set_plate(pos, state, false);
            } else {
                self.schedule(pos, state, PLATE_TICKS);
            }
        }
    }

    /// A repeater switches. One that is off always turns on, even if its input is gone
    /// again: a pulse shorter than its delay comes out as long as the delay.
    fn repeater_tick(&mut self, pos: BlockPos, state: u16) {
        if self.side_input(pos, state, true) > 0 {
            return; // locked
        }
        let input = self.repeater_input(pos, state) > 0;
        if prop(state, "powered") == Some("true") {
            if !input {
                self.set_block(pos, with_bool(state, "powered", false));
            }
            return;
        }
        let on = with_bool(state, "powered", true);
        self.set_block(pos, on);
        if !input {
            self.schedule_with(pos, on, repeater_delay(on), -2);
        }
    }

    /// Whether a player stands on the block at `pos`.
    fn someone_on(&self, pos: BlockPos) -> bool {
        self.players.values().any(|p| {
            p.alive
                && p.pos[0].floor() as i32 == pos.x
                && p.pos[2].floor() as i32 == pos.z
                && (p.pos[1] - f64::from(pos.y)).abs() < 0.5
        })
    }

    fn set_plate(&mut self, pos: BlockPos, state: u16, down: bool) {
        let new = if prop(state, "power").is_some() {
            with(state, "power", if down { "15" } else { "0" })
        } else {
            with_bool(state, "powered", down)
        };
        if new == state {
            return;
        }
        self.set_block(pos, new);
        let wooden =
            !blocks::name(state).contains("stone") && !blocks::name(state).contains("weighted");
        let sound = match (wooden, down) {
            (true, true) => "minecraft:block.wooden_pressure_plate.click_on",
            (true, false) => "minecraft:block.wooden_pressure_plate.click_off",
            (false, true) => "minecraft:block.stone_pressure_plate.click_on",
            (false, false) => "minecraft:block.stone_pressure_plate.click_off",
        };
        self.play_sound(sound, pos, None);
    }

    /// Players press down the pressure plates they stand on.
    pub(super) fn tick_pressure_plates(&mut self) {
        let feet: Vec<BlockPos> = self
            .players
            .values()
            .filter(|p| p.alive)
            .map(|p| {
                BlockPos::new(
                    p.pos[0].floor() as i32,
                    p.pos[1].floor() as i32,
                    p.pos[2].floor() as i32,
                )
            })
            .collect();
        for pos in feet {
            let Some(state) = self.loaded_block(pos) else {
                continue;
            };
            if !blocks::name(state).ends_with("_pressure_plate") {
                continue;
            }
            let down = prop(state, "powered") == Some("true")
                || prop(state, "power").is_some_and(|p| p != "0");
            if !down {
                self.set_plate(pos, state, true);
                let state = self.state_at(pos);
                self.schedule(pos, state, PLATE_TICKS);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::redstone::wire_power;

    fn world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-redstone-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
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

    /// Runs ticks of redstone and block ticks.
    fn settle(w: &mut World, ticks: u64) {
        for _ in 0..ticks {
            w.tick += 1;
            w.tick_scheduled();
            w.tick_redstone();
        }
    }

    #[test]
    fn dust_carries_power_fifteen_blocks_to_a_lamp() {
        let mut w = world();
        let y = -60;
        w.set_block(BlockPos::new(0, y, 0), state("minecraft:redstone_block"));
        for x in 1..=15 {
            w.set_block(BlockPos::new(x, y, 0), state("minecraft:redstone_wire"));
        }
        let lamp = BlockPos::new(16, y, 0);
        w.set_block(lamp, state("minecraft:redstone_lamp"));
        settle(&mut w, 2);
        assert_eq!(wire_power(w.block(BlockPos::new(1, y, 0))), 15);
        assert_eq!(wire_power(w.block(BlockPos::new(15, y, 0))), 1);
        assert_eq!(prop(w.block(lamp), "lit"), Some("true"));

        // Taking the power away turns the dust off and, a little later, the lamp.
        w.set_block(BlockPos::new(0, y, 0), block::AIR);
        settle(&mut w, 1);
        assert_eq!(wire_power(w.block(BlockPos::new(15, y, 0))), 0);
        settle(&mut w, 6);
        assert_eq!(prop(w.block(lamp), "lit"), Some("false"));
    }

    #[test]
    fn levers_open_iron_doors_and_light_tnt_through_blocks() {
        let mut w = world();
        let y = -60;
        let lever_pos = BlockPos::new(0, y, 0);
        let lever = with(state("minecraft:lever"), "face", "floor");
        w.set_block(lever_pos, lever);
        let door = BlockPos::new(1, y, 0);
        let lower = with(state("minecraft:iron_door"), "half", "lower");
        w.set_block(door, lower);
        w.set_block(offset(door, Dir::Up), with(lower, "half", "upper"));
        settle(&mut w, 2);
        assert_eq!(prop(w.block(door), "open"), Some("false"));

        w.set_block(lever_pos, with_bool(lever, "powered", true));
        settle(&mut w, 2);
        assert_eq!(prop(w.block(door), "open"), Some("true"));
        assert_eq!(prop(w.block(offset(door, Dir::Up)), "open"), Some("true"));

        // A lever on a block powers the block strongly, and TNT beside it goes off.
        let wall = BlockPos::new(5, y, 0);
        w.set_block(wall, block::STONE);
        let on_wall = with_bool(
            with(
                with(state("minecraft:lever"), "face", "wall"),
                "facing",
                "east",
            ),
            "powered",
            true,
        );
        w.set_block(BlockPos::new(6, y, 0), on_wall);
        w.set_block(BlockPos::new(4, y, 0), state("minecraft:tnt"));
        settle(&mut w, 2);
        assert!(is_air(w.block(BlockPos::new(4, y, 0))));
        assert_eq!(w.tnt.len(), 1);
    }

    #[test]
    fn a_torch_inverts_and_a_repeater_delays() {
        let mut w = world();
        let y = -60;
        // Lever on a block with a torch on its other side: the torch goes out.
        let block_pos = BlockPos::new(0, y, 0);
        w.set_block(block_pos, block::STONE);
        let torch_pos = BlockPos::new(1, y, 0);
        let torch = with(state("minecraft:redstone_wall_torch"), "facing", "east");
        w.set_block(torch_pos, torch);
        let lever_pos = BlockPos::new(-1, y, 0);
        let lever = with(
            with(state("minecraft:lever"), "face", "wall"),
            "facing",
            "west",
        );
        w.set_block(lever_pos, lever);
        settle(&mut w, 3);
        assert_eq!(prop(w.block(torch_pos), "lit"), Some("true"));
        w.set_block(lever_pos, with_bool(lever, "powered", true));
        settle(&mut w, 3);
        assert_eq!(prop(w.block(torch_pos), "lit"), Some("false"));

        // A repeater facing its input passes power on after its delay.
        let input = BlockPos::new(0, y, 5);
        w.set_block(input, state("minecraft:redstone_block"));
        let rep_pos = BlockPos::new(1, y, 5);
        let repeater = with(state("minecraft:repeater"), "facing", "west");
        w.set_block(rep_pos, repeater);
        let lamp = BlockPos::new(2, y, 5);
        w.set_block(lamp, state("minecraft:redstone_lamp"));
        settle(&mut w, 1);
        assert_eq!(prop(w.block(rep_pos), "powered"), Some("false"));
        settle(&mut w, 3);
        assert_eq!(prop(w.block(rep_pos), "powered"), Some("true"));
        assert_eq!(prop(w.block(lamp), "lit"), Some("true"));
    }

    #[test]
    fn observers_pulse_when_what_they_watch_changes() {
        let mut w = world();
        let y = -60;
        // Watching east (the block at x = 1), giving power west into a lamp.
        let observer = BlockPos::new(0, y, 0);
        w.set_block(
            observer,
            with(state("minecraft:observer"), "facing", "east"),
        );
        let lamp = BlockPos::new(-1, y, 0);
        w.set_block(lamp, state("minecraft:redstone_lamp"));
        settle(&mut w, 10);
        assert_eq!(prop(w.block(observer), "powered"), Some("false"));

        // Noticed in the next tick, the pulse comes two ticks later.
        w.set_block(BlockPos::new(1, y, 0), block::STONE);
        settle(&mut w, 3);
        assert_eq!(prop(w.block(observer), "powered"), Some("true"));
        assert_eq!(prop(w.block(lamp), "lit"), Some("true"));
        settle(&mut w, 2);
        assert_eq!(prop(w.block(observer), "powered"), Some("false"));
    }

    #[test]
    fn comparators_read_chests_and_subtract() {
        let mut w = world();
        let y = -60;
        let chest = BlockPos::new(0, y, 0);
        let chest_state = state("minecraft:chest");
        w.set_block(chest, chest_state);
        w.block_entities
            .insert(chest, BlockEntity::for_block(chest_state).unwrap());
        // Half a stack in a 27-slot chest is just over empty: signal 1.
        let comparator = BlockPos::new(1, y, 0);
        let cmp = with(state("minecraft:comparator"), "facing", "west");
        w.set_block(comparator, cmp);
        let dust = BlockPos::new(2, y, 0);
        w.set_block(dust, state("minecraft:redstone_wire"));
        settle(&mut w, 4);
        assert_eq!(wire_power(w.block(dust)), 0);

        let dirt = ItemInfo::id_of("minecraft:dirt").unwrap();
        let slots = w.block_entities.get_mut(&chest).unwrap().stacks_mut();
        for slot in &mut slots[..14] {
            *slot = Stack::new(dirt, 64);
        }
        w.redstone_changed(chest);
        settle(&mut w, 4);
        // 14 full slots of 27: 1 + floor(14 / 27 * 14) = 8.
        assert_eq!(wire_power(w.block(dust)), 8);

        // Subtract mode takes a side input away.
        let side = BlockPos::new(1, y, 1);
        w.set_block(side, state("minecraft:redstone_wire"));
        w.set_block(BlockPos::new(1, y, 2), state("minecraft:redstone_block"));
        let current = w.block(comparator);
        w.set_block(comparator, with(current, "mode", "subtract"));
        settle(&mut w, 4);
        assert_eq!(wire_power(w.block(dust)), 0, "8 - 15 is nothing");
    }

    #[test]
    fn a_repeater_pointing_into_another_locks_it() {
        let mut w = world();
        let y = -60;
        let input = BlockPos::new(0, y, 0);
        let locked = BlockPos::new(1, y, 0);
        let repeater = with(state("minecraft:repeater"), "facing", "west");
        w.set_block(locked, repeater);
        // A powered repeater at its side, pointing north into it.
        w.set_block(BlockPos::new(1, y, 2), state("minecraft:redstone_block"));
        w.set_block(
            BlockPos::new(1, y, 1),
            with(state("minecraft:repeater"), "facing", "south"),
        );
        settle(&mut w, 6);
        assert_eq!(prop(w.block(locked), "locked"), Some("true"));
        w.set_block(input, state("minecraft:redstone_block"));
        settle(&mut w, 6);
        assert_eq!(prop(w.block(locked), "powered"), Some("false"), "locked");
    }
}
