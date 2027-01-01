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
/// How many tick times are kept: a minute of them.
const KEPT: usize = 1200;
/// Of how many ticks the time of each part is kept: ten seconds.
const LAPS: usize = 200;
/// Every so many ticks the time is noted, and a quarter of an hour of that is kept.
const MARK_TICKS: u64 = 20;
const MARKS: usize = 901;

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

/// The parts of a tick that are timed on their own, for `/levitas timings`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Lap {
    Messages,
    Blocks,
    Mobs,
    Things,
    Spawning,
    Players,
    BlockEntities,
    Upkeep,
}

impl Lap {
    pub const ALL: [(Lap, &'static str); 8] = [
        (Lap::Messages, "Network messages and new chunks"),
        (Lap::Blocks, "Block ticks, fluids and redstone"),
        (Lap::Mobs, "Mobs, falling blocks and TNT"),
        (Lap::Things, "Projectiles, vehicles and other entities"),
        (Lap::Spawning, "Mob spawning"),
        (
            Lap::Players,
            "Players, commands, portals, raids and the rest",
        ),
        (
            Lap::BlockEntities,
            "Items, hoppers and other block entities",
        ),
        (Lap::Upkeep, "Saving and unloading"),
    ];
}

/// What one world did of the orders, and how long its ticks took.
#[derive(Default)]
pub(super) struct Runner {
    step: Order,
    sprint: Order,
    since: Option<Instant>,
    /// Milliseconds, the latest last.
    took: VecDeque<f32>,
    /// When every 20th tick ended, for the last quarter of an hour.
    marks: VecDeque<Instant>,
    count: u64,
    began: Option<Instant>,
    /// Milliseconds of each part of the last ticks, and of this one.
    laps: VecDeque<[f32; Lap::ALL.len()]>,
    lap: [f32; Lap::ALL.len()],
    lap_began: Option<Instant>,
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
        self.note_at(took, Instant::now());
    }

    fn note_at(&mut self, took: Duration, now: Instant) {
        if self.took.len() == KEPT {
            self.took.pop_front();
        }
        self.took.push_back(took.as_secs_f32() * 1000.0);
        if self.laps.len() == LAPS {
            self.laps.pop_front();
        }
        self.laps.push_back(std::mem::take(&mut self.lap));
        self.began.get_or_insert(now);
        if self.count.is_multiple_of(MARK_TICKS) {
            if self.marks.len() == MARKS {
                self.marks.pop_front();
            }
            self.marks.push_back(now);
        }
        self.count += 1;
    }

    /// A tick began, maybe a little while ago.
    pub fn begins(&mut self, at: Instant) {
        self.lap_began = Some(at);
    }

    /// What was done since the last of these, or since the tick began, was this.
    pub fn lap(&mut self, what: Lap) {
        let now = Instant::now();
        if let Some(from) = self.lap_began.replace(now) {
            self.lap[what as usize] += (now - from).as_secs_f32() * 1000.0;
        }
    }

    /// The average and most milliseconds each part took in the last ticks.
    pub fn laps(&self) -> [[f64; 2]; Lap::ALL.len()] {
        let n = self.laps.len().max(1) as f64;
        std::array::from_fn(|i| {
            let each = || self.laps.iter().map(|l| f64::from(l[i]));
            [each().sum::<f64>() / n, each().fold(0.0, f64::max)]
        })
    }

    /// The least, the 50th and 95th percentile, and the most milliseconds of the last so
    /// many ticks.
    pub fn spread(&self, ticks: usize) -> [f64; 4] {
        let latest = self.took.iter().rev().take(ticks);
        let mut all: Vec<f64> = latest.map(|&ms| f64::from(ms)).collect();
        if all.is_empty() {
            return [0.0; 4];
        }
        all.sort_by(f64::total_cmp);
        let at = |p: usize| all[(all.len() * p / 100).min(all.len() - 1)];
        [at(0), at(50), at(95), at(100)]
    }

    /// Ticks run so far, those of a frozen game too.
    pub fn count(&self) -> u64 {
        self.count
    }

    pub fn uptime(&self) -> Duration {
        self.began.map_or(Duration::ZERO, |b| b.elapsed())
    }

    /// Ticks per second over about the last so many seconds; `rate` until there are any.
    pub fn tps(&self, seconds: u64, rate: f64) -> f64 {
        let Some(&last) = self.marks.back() else {
            return rate;
        };
        // Half a tick less, as marks are never exactly a second apart.
        let window = Duration::from_millis(seconds * 1000 - 25);
        let older = || self.marks.iter().rev().skip(1).enumerate();
        // Back to the first mark outside the window, so that a tick that took long counts
        // for as long as part of it is inside.
        let far = older()
            .find(|&(_, &at)| last - at >= window)
            .or_else(|| older().next_back());
        let Some((i, &first)) = far else {
            return rate;
        };
        let ticks = (i as u64 + 1) * MARK_TICKS;
        ticks as f64 / (last - first).as_secs_f64().max(1e-6)
    }

    /// The average, least and most milliseconds of the last so many ticks.
    pub fn mspt(&self, ticks: usize) -> [f64; 3] {
        let latest = || self.took.iter().rev().take(ticks).map(|&ms| f64::from(ms));
        let n = latest().count();
        if n == 0 {
            return [0.0; 3];
        }
        [
            latest().sum::<f64>() / n as f64,
            latest().fold(f64::INFINITY, f64::min),
            latest().fold(0.0, f64::max),
        ]
    }

    /// The average, and the 50th, 95th and 99th percentile, in milliseconds; and of how
    /// many ticks.
    pub fn times(&self) -> ([f64; 4], usize) {
        let mut all: Vec<f64> = self
            .took
            .iter()
            .rev()
            .take(SAMPLE)
            .map(|&ms| f64::from(ms))
            .collect();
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
        if minutes <= 0 || !self.now().is_multiple_of(20) {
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
    fn a_runner_knows_its_speed_over_a_while() {
        let start = Instant::now();
        let mut r = Runner::default();
        let mut at = start;
        assert_eq!(r.tps(5, 20.0), 20.0);
        // Two minutes as it should be, then ten seconds at half the speed.
        for i in 0..2_500u32 {
            let slow = i >= 2_400;
            at += Duration::from_millis(if slow { 100 } else { 50 });
            r.note_at(Duration::from_millis(if slow { 100 } else { 10 }), at);
        }
        let tps = |s| r.tps(s, 20.0);
        assert!((tps(5) - 10.0).abs() < 0.1, "{}", tps(5));
        assert!((18.0..19.5).contains(&tps(60)), "{}", tps(60));
        assert!(tps(300) > tps(60) && tps(300) < 20.0);
        assert_eq!(tps(300), tps(900)); // there is no more to go by
        assert_eq!(r.spread(200).map(f64::round), [10.0, 100.0, 100.0, 100.0]);
        assert_eq!(r.spread(1000).map(f64::round), [10.0, 10.0, 100.0, 100.0]);
        let near = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
        assert!(near(r.mspt(100), [100.0; 3]));
        assert!(near(r.mspt(200), [55.0, 10.0, 100.0]));
        assert_eq!(r.count(), 2_500);
        // One tick of ten seconds counts for as long as part of it is in the window.
        for ms in [10_000].into_iter().chain([50; 39]) {
            at += Duration::from_millis(ms);
            r.note_at(Duration::from_millis(ms), at);
        }
        assert!(r.tps(5, 20.0) < 5.0, "{}", r.tps(5, 20.0));
        for _ in 0..120 {
            at += Duration::from_millis(50);
            r.note_at(Duration::from_millis(10), at);
        }
        assert!((r.tps(5, 20.0) - 20.0).abs() < 0.1);
    }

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
