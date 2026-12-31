//! How fast the game runs, following the Minecraft Wiki (Commands/tick), and a few more
//! switches the whole server shares: automatic saving and the idle timeout. Each world
//! has a clone of the same [`Pace`] and looks at it between ticks.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::*;

/// Ticks per second unless `/tick rate` says otherwise.
pub(super) const NORMAL: f32 = 20.0;
/// How many ticks the timings of `/tick query` are taken from.
const SAMPLE: usize = 100;

/// Ticks to run however the game stands. Another order has another number, so that each
/// world counts from the start again.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Order {
    number: u64,
    ticks: u32,
}

#[derive(Debug)]
struct State {
    rate: f32,
    frozen: bool,
    step: Order,
    sprint: Order,
}

struct Shared {
    state: Mutex<State>,
    /// Whether the state is anything but normal, to be quick about it when it is not.
    odd: AtomicBool,
    no_saving: AtomicBool,
    idle_minutes: AtomicI32,
}

#[derive(Clone)]
pub(super) struct Pace(Arc<Shared>);

impl Default for Pace {
    fn default() -> Self {
        Pace(Arc::new(Shared {
            state: Mutex::new(State {
                rate: NORMAL,
                frozen: false,
                step: Order::default(),
                sprint: Order::default(),
            }),
            odd: AtomicBool::new(false),
            no_saving: AtomicBool::new(false),
            idle_minutes: AtomicI32::new(crate::config::get().player_idle_timeout),
        }))
    }
}

impl Pace {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let mut s = self.lock();
        let out = f(&mut s);
        let odd = s.frozen || s.rate != NORMAL || s.sprint.ticks > 0;
        self.0.odd.store(odd, Ordering::Release);
        out
    }

    pub fn rate(&self) -> f32 {
        self.lock().rate
    }

    pub fn set_rate(&self, rate: f32) {
        self.change(|s| s.rate = rate);
    }

    pub fn is_frozen(&self) -> bool {
        self.lock().frozen
    }

    pub fn freeze(&self, on: bool) {
        self.change(|s| {
            s.frozen = on;
            s.step.ticks = 0;
        });
    }

    /// Runs some ticks of a frozen game. `false` if it is not frozen.
    pub fn step(&self, ticks: u32) -> bool {
        self.change(|s| {
            if s.frozen {
                s.step.number += 1;
                s.step.ticks = ticks;
            }
            s.frozen
        })
    }

    /// Runs ticks as fast as they go.
    pub fn sprint(&self, ticks: u32) {
        self.change(|s| {
            s.sprint.number += 1;
            s.sprint.ticks = ticks;
        });
    }

    fn end_sprint(&self, number: u64) {
        self.change(|s| {
            if s.sprint.number == number {
                s.sprint.ticks = 0;
            }
        });
    }

    pub fn saves(&self) -> bool {
        !self.0.no_saving.load(Ordering::Relaxed)
    }

    /// Turns saving by itself on or off. Returns whether that changed anything.
    pub fn set_saves(&self, on: bool) -> bool {
        self.0.no_saving.swap(!on, Ordering::Relaxed) == on
    }

    pub fn idle_minutes(&self) -> i32 {
        self.0.idle_minutes.load(Ordering::Relaxed)
    }

    pub fn set_idle_minutes(&self, minutes: i32) {
        self.0.idle_minutes.store(minutes, Ordering::Relaxed);
    }

    /// What clients are told: the rate and whether the game stands still.
    pub fn packet(&self) -> Writer {
        let s = self.lock();
        Writer::packet(clientbound::TICKING_STATE)
            .f32(s.rate)
            .bool(s.frozen)
    }
}

/// What one world did of the orders, and how long its ticks took.
#[derive(Default)]
pub(super) struct Runner {
    step: Order,
    sprint: Order,
    since: Option<Instant>,
    took: VecDeque<Duration>,
}

/// What a world does next.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Next {
    /// A tick like any other.
    Tick,
    /// Only what goes on in a frozen game.
    Still,
}

impl Runner {
    /// How long after one tick the next one starts.
    pub fn wait(&self, pace: &Pace) -> Duration {
        if !pace.0.odd.load(Ordering::Acquire) {
            return TICK;
        }
        let s = pace.lock();
        let done = if self.sprint.number == s.sprint.number {
            self.sprint.ticks
        } else {
            0
        };
        if s.sprint.ticks > done {
            return Duration::ZERO;
        }
        Duration::from_nanos((1e9 / f64::from(s.rate.clamp(1.0, 10_000.0))) as u64)
    }

    /// Counts the tick about to run against what was ordered.
    pub fn next(&mut self, pace: &Pace) -> Next {
        if !pace.0.odd.load(Ordering::Acquire) {
            return Next::Tick;
        }
        let s = pace.lock();
        if self.sprint.number != s.sprint.number {
            self.sprint = Order {
                number: s.sprint.number,
                ticks: 0,
            };
            self.since = Some(Instant::now());
        }
        if self.sprint.ticks < s.sprint.ticks {
            self.sprint.ticks += 1;
            return Next::Tick;
        }
        if !s.frozen {
            return Next::Tick;
        }
        if self.step.number != s.step.number {
            self.step = Order {
                number: s.step.number,
                ticks: 0,
            };
        }
        if self.step.ticks < s.step.ticks {
            self.step.ticks += 1;
            return Next::Tick;
        }
        Next::Still
    }

    /// The sprint that ended with this tick: ticks per second, and milliseconds each.
    pub fn sprint_over(&mut self, pace: &Pace) -> Option<(f64, f64)> {
        self.since?;
        let wanted = pace.lock().sprint;
        if wanted.number == self.sprint.number && self.sprint.ticks < wanted.ticks {
            return None;
        }
        let took = self.since.take()?.elapsed().as_secs_f64().max(1e-6);
        pace.end_sprint(self.sprint.number);
        let ticks = f64::from(self.sprint.ticks.max(1));
        Some((ticks / took, took * 1000.0 / ticks))
    }

    pub fn note(&mut self, took: Duration) {
        if self.took.len() == SAMPLE {
            self.took.pop_front();
        }
        self.took.push_back(took);
    }

    /// The average, and the 50th, 95th and 99th percentile, in milliseconds; and of how
    /// many ticks.
    pub fn times(&self) -> ([f64; 4], usize) {
        let mut all: Vec<f64> = self.took.iter().map(|d| d.as_secs_f64() * 1000.0).collect();
        if all.is_empty() {
            return ([0.0; 4], 0);
        }
        all.sort_by(f64::total_cmp);
        let at = |p: usize| all[(all.len() * p / 100).min(all.len() - 1)];
        let average = all.iter().sum::<f64>() / all.len() as f64;
        ([average, at(50), at(95), at(99)], all.len())
    }
}

impl World {
    /// Kicks whoever has done nothing for longer than the timeout allows.
    pub(super) fn tick_idlers(&mut self) {
        let minutes = self.pace.idle_minutes();
        if minutes <= 0 || !self.tick.is_multiple_of(20) {
            return;
        }
        let limit = Duration::from_secs(minutes as u64 * 60);
        let idle: Vec<String> = self
            .players
            .values()
            .filter(|p| p.active.elapsed() > limit)
            .map(|p| p.profile.name.clone())
            .collect();
        for name in idle {
            let reason = Text::tr(
                "multiplayer.disconnect.idling",
                "You have been idle for too long!",
                vec![],
            );
            self.kick_here(&name, &reason);
        }
    }

    /// Someone did something, so they are not idle.
    pub(super) fn is_active(&mut self, event: &Event) {
        let id = match event {
            Event::Move { id, .. }
            | Event::Dig { id, .. }
            | Event::UseItemOn { id, .. }
            | Event::UseItem { id, .. }
            | Event::ContainerClick { id, .. }
            | Event::Swing { id, .. }
            | Event::Attack { id, .. }
            | Event::UseEntityAt { id, .. }
            | Event::HeldSlot { id, .. }
            | Event::Sneak { id, .. }
            | Event::Chat { id, .. }
            | Event::Command { id, .. } => *id,
            _ => return,
        };
        if self.pace.idle_minutes() == 0 && !matches!(event, Event::Command { .. }) {
            return;
        }
        // Standing still, a client says where it is once a second all the same.
        if let Event::Move { pos, rot, .. } = event {
            let Some(p) = self.players.get(&id) else {
                return;
            };
            let moved = pos.is_some_and(|at| super::selectors::distance(at, p.pos) > 1e-3);
            if !moved && rot.is_none_or(|r| r == (p.yaw, p.pitch)) {
                return;
            }
        }
        if let Some(p) = self.players.get_mut(&id) {
            p.active = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frozen_game_stands_still_but_for_its_steps() {
        let pace = Pace::default();
        let mut world = Runner::default();
        assert_eq!(world.next(&pace), Next::Tick);
        assert!(!pace.step(3), "only a frozen game steps");
        pace.freeze(true);
        assert_eq!(world.next(&pace), Next::Still);
        assert!(pace.step(3));
        let ran = (0..10).filter(|_| world.next(&pace) == Next::Tick).count();
        assert_eq!(ran, 3);
        // Another world does its own three.
        let mut other = Runner::default();
        let ran = (0..10).filter(|_| other.next(&pace) == Next::Tick).count();
        assert_eq!(ran, 3);
        pace.freeze(false);
        assert_eq!(world.next(&pace), Next::Tick);
    }

    #[test]
    fn a_sprint_does_not_wait_and_says_how_fast_it_was() {
        let pace = Pace::default();
        let mut world = Runner::default();
        pace.set_rate(5.0);
        assert_eq!(world.wait(&pace), Duration::from_millis(200));
        pace.sprint(4);
        for i in 0..4 {
            assert_eq!(world.wait(&pace), Duration::ZERO);
            assert_eq!(world.next(&pace), Next::Tick);
            let over = world.sprint_over(&pace);
            assert_eq!(over.is_some(), i == 3);
        }
        assert_eq!(world.wait(&pace), Duration::from_millis(200));
        assert!(world.sprint_over(&pace).is_none());
    }
}
