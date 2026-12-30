//! Tripwire and tripwire hooks.
//!
//! Follows the Minecraft Wiki (Tripwire Hook, String). A straight line of 1 to 40
//! tripwires between two hooks that face each other is a circuit: hooks and wires show
//! `attached`. An entity crossing a wire (not spectators, area effect clouds, eyes of
//! ender, markers, or items stuck in solid blocks) makes the wire `powered`, and with it
//! both hooks, which give weak power all round and strong power to the block they hang
//! on. The wire looks again every 10 ticks and lets go when nothing crosses it.
//! Destroying a wire powers the hooks for 10 ticks, unless shears cut it; breaking a
//! hook or what it hangs on gives no pulse.

use super::block_index::{centre, step_by};
use super::touch::What;
use super::vibrations::{Cause, Event, Who};
use super::*;
use crate::blocks::{self, facing, prop, with_bool, Dir};

/// The most wires between two hooks.
const MAX_WIRES: i32 = 40;
/// Ticks before a crossed wire looks again, and that a destroyed one powers its hooks.
const WIRE_TICKS: u64 = 10;
/// Bottom and top of a wire's hitbox, strung up between hooks and lying loose.
const TAUT: (f64, f64) = (1.0 / 16.0, 2.5 / 16.0);
const LOOSE: (f64, f64) = (0.0, 0.5);

pub(super) fn is_wire(state: u16) -> bool {
    blocks::name(state) == "minecraft:tripwire"
}

pub(super) fn is_hook(state: u16) -> bool {
    blocks::name(state) == "minecraft:tripwire_hook"
}

/// The first state and the count of a block's states.
fn states_of(name: &str) -> std::ops::Range<u16> {
    BlockInfo::by_name(name).map_or(0..0, |info| {
        let count: usize = info.properties.iter().map(|(_, v)| v.len()).product();
        info.first_state..info.first_state + count as u16
    })
}

/// Whether a wire or hook was put or taken away as a block went from `old` to `new`.
pub(super) fn came_or_went(old: u16, new: u16) -> bool {
    static STATES: std::sync::OnceLock<[std::ops::Range<u16>; 2]> = std::sync::OnceLock::new();
    let [wire, hook] = STATES.get_or_init(|| {
        [
            states_of("minecraft:tripwire"),
            states_of("minecraft:tripwire_hook"),
        ]
    });
    let kind = |s: u16| (wire.contains(&s), hook.contains(&s));
    kind(old) != kind(new)
}

fn on(state: u16, property: &str) -> bool {
    prop(state, property) == Some("true")
}

/// Two hooks facing each other, and the wires between them.
struct Circuit {
    /// The hook wires are counted from, the way it faces, and how many there are.
    start: BlockPos,
    dir: Dir,
    wires: i32,
}

impl World {
    /// The circuit the hook at `start` is one end of, with `missing` counted as if a
    /// wire were still there.
    fn circuit_from(&self, start: BlockPos, missing: Option<BlockPos>) -> Option<Circuit> {
        let dir = self
            .loaded_block(start)
            .filter(|&s| is_hook(s))
            .and_then(facing)?;
        for i in 1..=MAX_WIRES + 1 {
            let pos = step_by(start, dir, i);
            let state = self.loaded_block(pos)?;
            if is_wire(state) || Some(pos) == missing {
                continue;
            }
            let closed = i > 1 && is_hook(state) && facing(state) == Some(dir.opposite());
            return closed.then_some(Circuit {
                start,
                dir,
                wires: i - 1,
            });
        }
        None
    }

    /// Whether the line from `start` in direction `dir` goes on into a chunk that is not
    /// loaded, so that nobody can tell what is at its other end.
    fn line_unknown(&self, start: BlockPos, dir: Dir) -> bool {
        (1..=MAX_WIRES + 1)
            .map(|i| self.loaded_block(step_by(start, dir, i)))
            .find(|s| s.is_none_or(|s| !is_wire(s)))
            .is_some_and(|s| s.is_none())
    }

    /// The hook that `pos` is strung to in direction `dir`, over wires only.
    fn hook_towards(&self, pos: BlockPos, dir: Dir) -> Option<BlockPos> {
        for i in 1..=MAX_WIRES {
            let at = step_by(pos, dir, i);
            let state = self.loaded_block(at)?;
            if is_hook(state) {
                return (facing(state) == Some(dir.opposite())).then_some(at);
            }
            if !is_wire(state) {
                return None;
            }
        }
        None
    }

    /// Shows a hook `attached` and `powered`, with the sounds that go with it.
    fn set_hook(&mut self, pos: BlockPos, attached: bool, powered: bool, who: Option<Who>) {
        let Some(state) = self.loaded_block(pos).filter(|&s| is_hook(s)) else {
            return;
        };
        let was = (on(state, "attached"), on(state, "powered"));
        if was == (attached, powered) {
            return;
        }
        self.set_block(
            pos,
            with_bool(with_bool(state, "attached", attached), "powered", powered),
        );
        let (sound, pitch, event) = if powered && !was.1 {
            ("click_on", 0.6, Event::BlockActivate)
        } else if was.1 && !powered {
            ("click_off", 0.5, Event::BlockDeactivate)
        } else if attached && !was.0 {
            ("attach", 0.7, Event::BlockAttach)
        } else {
            let pitch = 1.2 / (self.rng.f64() as f32 * 0.2 + 0.9);
            ("detach", pitch, Event::BlockDetach)
        };
        let name = format!("minecraft:block.tripwire.{sound}");
        self.play_sound_at(&name, centre(pos), 0.4, pitch, None);
        self.block_event_heard(event, pos, Cause::by(who));
    }

    /// Works out the circuit of the hook at `pos` again: both hooks and the wires show
    /// it, and it is powered while a wire is. A hook on its own lets go of everything.
    fn refresh_hook(&mut self, pos: BlockPos, who: Option<Who>) {
        let Some(c) = self.circuit_from(pos, None) else {
            let dir = self
                .loaded_block(pos)
                .filter(|&s| is_hook(s))
                .and_then(facing);
            // A line that leaves the loaded chunks stays as it is.
            if let Some(dir) = dir.filter(|&d| !self.line_unknown(pos, d)) {
                self.set_hook(pos, false, false, who);
                self.loosen_wires(pos, dir);
            }
            return;
        };
        let mut powered = false;
        for i in 1..=c.wires {
            let at = step_by(c.start, c.dir, i);
            let state = self.block(at);
            powered |= on(state, "powered") && !on(state, "disarmed");
            let taut = with_bool(state, "attached", true);
            if taut != state {
                self.set_block(at, taut);
            }
        }
        let far = step_by(c.start, c.dir, c.wires + 1);
        self.set_hook(c.start, true, powered, who);
        self.set_hook(far, true, powered, who);
    }

    /// Wires leading away from `pos` in direction `dir` hang loose, unless the other
    /// line through them still holds them.
    fn loosen_wires(&mut self, pos: BlockPos, dir: Dir) {
        for i in 1..=MAX_WIRES {
            let at = step_by(pos, dir, i);
            let Some(state) = self.loaded_block(at).filter(|&s| is_wire(s)) else {
                return;
            };
            if !on(state, "attached") {
                continue;
            }
            let held = [Dir::South, Dir::West].into_iter().any(|d| {
                [d, d.opposite()]
                    .into_iter()
                    .any(|d| self.line_unknown(at, d))
                    || self
                        .hook_towards(at, d)
                        .is_some_and(|hook| self.circuit_from(hook, None).is_some())
            });
            if !held {
                self.set_block(at, with_bool(state, "attached", false));
            }
        }
    }

    /// Tells the hooks at the ends of both lines through the wire at `pos`.
    fn signal_hooks(&mut self, pos: BlockPos, who: Option<Who>) {
        for dir in [Dir::South, Dir::West] {
            if let Some(hook) = self.hook_towards(pos, dir) {
                self.refresh_hook(hook, who);
            }
        }
    }

    /// Whether an entity crosses the wire at `pos`.
    fn wire_crossed(&self, pos: BlockPos, state: u16) -> bool {
        let (bottom, top) = if on(state, "attached") { TAUT } else { LOOSE };
        let [x, y, z] = [pos.x, pos.y, pos.z].map(f64::from);
        self.count_touching([x, y + bottom, z], [x + 1.0, y + top, z + 1.0], |b| {
            // Items stuck in a solid block do not count.
            b.what != What::Item || {
                let middle = [0, 1, 2].map(|i| (b.min[i] + b.max[i]) / 2.0);
                !self.point_in_block(middle)
            }
        }) > 0
    }

    /// Something is in the block of the wire at `pos`.
    pub(super) fn touch_tripwire(&mut self, pos: BlockPos, state: u16, who: Option<Who>) {
        if on(state, "powered") || !self.wire_crossed(pos, state) {
            return;
        }
        self.set_block(pos, with_bool(state, "powered", true));
        self.signal_hooks(pos, who);
        let state = self.block(pos);
        self.schedule(pos, state, WIRE_TICKS);
    }

    /// A scheduled tick: a crossed wire looks again, a hook whose wire was destroyed
    /// lets go.
    pub(super) fn tripwire_tick(&mut self, pos: BlockPos, state: u16) {
        if is_hook(state) {
            self.refresh_hook(pos, None);
        } else if on(state, "powered") {
            if self.wire_crossed(pos, state) {
                self.schedule(pos, state, WIRE_TICKS);
            } else {
                self.set_block(pos, with_bool(state, "powered", false));
                self.signal_hooks(pos, None);
            }
        }
    }

    /// Looks at the wires and hooks that came or went since the last tick.
    pub(super) fn tripwires_changed(&mut self) {
        while let Some((pos, old, new)) = self.block_index.wires.pop() {
            if is_wire(new) {
                self.signal_hooks(pos, None);
            }
            if is_hook(new) {
                self.refresh_hook(pos, None);
            }
            if is_hook(old) {
                let Some(dir) = facing(old) else { continue };
                self.loosen_wires(pos, dir);
                if let Some(other) = self.hook_towards(pos, dir) {
                    self.refresh_hook(other, None);
                }
            }
            if is_wire(old) && !is_wire(new) {
                self.wire_gone(pos, old);
            }
        }
    }

    /// The wire at `pos` was destroyed: its circuits give one last pulse, or just go
    /// slack when shears cut it.
    fn wire_gone(&mut self, pos: BlockPos, old: u16) {
        for dir in [Dir::South, Dir::West] {
            let ends = [dir, dir.opposite()].map(|d| self.hook_towards(pos, d));
            let whole = ends
                .iter()
                .flatten()
                .next()
                .is_some_and(|&hook| self.circuit_from(hook, Some(pos)).is_some());
            for hook in ends.into_iter().flatten() {
                if whole && !on(old, "disarmed") {
                    self.set_hook(hook, true, true, None);
                    let state = self.block(hook);
                    self.schedule(hook, state, WIRE_TICKS);
                } else {
                    self.refresh_hook(hook, None);
                }
            }
        }
    }

    /// A player is about to break the block at `pos`: shears cut a tripwire without
    /// setting it off, and wear a little.
    pub(super) fn cut_tripwire(&mut self, player: i32, pos: BlockPos, state: u16) {
        if !is_wire(state) {
            return;
        }
        let sheared = self.players.get(&player).is_some_and(|p| {
            let held = p.inventory.slots[p.hand_slot(0)];
            !held.is_empty()
                && ItemInfo::get(held.item).is_some_and(|i| i.name == "minecraft:shears")
        });
        if sheared {
            self.set_block(pos, with_bool(state, "disarmed", true));
        }
    }
}
