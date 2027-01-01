//! Hoglin jockeys: baby piglins playing with baby hoglins.
//!
//! Behaviour follows the Minecraft Wiki (Hoglin, Piglin, Hoglin Jockey, Riding):
//! - Baby piglins run near baby hoglins and ride them. When there are more of them than
//!   baby hoglins, one now and then jumps on a baby piglin that is riding already: up to
//!   three sit on top of each other.
//! - The hoglin goes its own way under them, as they hunt nothing. They get off again
//!   after a while, when they are hurt or run from something, and when the hoglin grows
//!   up.
//! - Taken out of the Nether they turn into a zoglin jockey, baby zombified piglins still
//!   on their baby zoglin (`World::zombify`).
//!
//! Each piglin rides the one under it, linked through `jockeys.rs`, so that they are
//! saved as vanilla does: `Passengers` within `Passengers`. How long they ride and rest
//! is not on the wiki; the times here are guesses.

use super::jockeys;
use super::mobs::{Mob, MobKind};
use super::monsters::horizontal_distance;
use super::*;

/// How far a baby piglin sees a baby hoglin.
const SIGHT: f64 = 16.0;
/// Most piglins on one hoglin.
const STACK: usize = 3;
/// How close it must be to jump on (vertically, how far up it still gets).
const JUMP_ON: f64 = 1.5;
const JUMP_UP: f64 = 2.0;
/// The chance of jumping on another piglin, at each look around, when every hoglin is
/// taken.
const CLIMB_CHANCE: f64 = 0.1;
/// Ticks it rides, and ticks it then plays around on foot, at least and on top.
const RIDE: (u32, u32) = (200, 600);
const REST: (u32, u32) = (200, 400);
/// On foot it keeps within this distance of the hoglin it plays with.
const NEAR: f64 = 4.0;

/// How a baby piglin is playing.
#[derive(Default)]
pub struct Play {
    /// The hoglin it runs to or around, and the mob it wants to jump on.
    hoglin: Option<i32>,
    onto: Option<i32>,
    /// Ticks left on its mount, or until it wants on again.
    riding: u32,
    rest: u32,
}

/// Whether a mob is a young hoglin that carries piglins.
fn bears_piglins(m: &Mob) -> bool {
    m.kind == MobKind::Hoglin && m.alive() && m.age < 0
}

/// A baby piglin's turn on a mount. Returns whether it (still) rides a baby hoglin,
/// directly or on another piglin.
pub(super) fn ride(w: &mut World, id: i32, mob: &mut Mob) -> bool {
    let Some(mount) = jockeys::mount_of(mob).filter(|_| mob.age < 0) else {
        return false;
    };
    let kind = w.mobs.get(&mount).map(|m| m.kind);
    if !matches!(kind, Some(MobKind::Hoglin | MobKind::Piglin)) {
        // On something else (put there by a command): that is no game of theirs.
        return kind.is_some();
    }
    let ride_ticks = RIDE.0 + w.rng.below(RIDE.1);
    let play = super::piglins::play(mob);
    if play.riding == 0 {
        play.riding = ride_ticks; // just loaded
    }
    play.riding -= 1;
    let over = play.riding == 0;
    let root = jockeys::root(w, id, Some(mount));
    // The hoglin may turn into a zoglin a moment before they turn too.
    let carried = |m: &Mob| bears_piglins(m) || m.kind == MobKind::Zoglin;
    if over || !w.mobs.get(&root).is_some_and(carried) {
        stop(w, id, mob);
        return false;
    }
    true
}

/// A baby piglin gets off whatever piglin or hoglin it rides, and rests from riding.
pub(super) fn stop(w: &mut World, id: i32, mob: &mut Mob) {
    if mob.kind != MobKind::Piglin || mob.age >= 0 {
        return;
    }
    let on_kin = jockeys::mount_of(mob)
        .and_then(|m| w.mobs.get(&m))
        .is_some_and(|m| matches!(m.kind, MobKind::Hoglin | MobKind::Piglin));
    if !on_kin || !jockeys::get_off(w, id, mob) {
        return;
    }
    let rest = REST.0 + w.rng.below(REST.1);
    let play = super::piglins::play(mob);
    play.riding = 0;
    play.rest = rest;
    play.onto = None;
}

/// How many piglins sit on `hoglin`, and the topmost of them (or the hoglin).
fn stack_on(w: &World, hoglin: i32) -> (usize, i32) {
    let mut top = hoglin;
    let mut count = 0;
    while count < STACK {
        let next = w
            .mobs
            .get(&top)
            .and_then(|m| m.jockey.as_ref())
            .and_then(|j| j.passengers.first());
        let Some(&next) = next else {
            break;
        };
        top = next;
        count += 1;
    }
    (count, top)
}

/// A baby piglin on foot: it runs to a baby hoglin near it and jumps on, or on the
/// piglins already riding it, and otherwise runs about near it. It looks for one when it
/// looks around (`scan`).
pub(super) fn play(w: &mut World, id: i32, mob: &mut Mob, scan: bool) {
    if mob.vehicle.is_some() || mob.panic > 0 {
        return;
    }
    let climbs = scan && w.rng.f64() < CLIMB_CHANCE;
    let play = super::piglins::play(mob);
    play.rest = play.rest.saturating_sub(1);
    let rested = play.rest == 0;
    let own = mob.pos;
    let play = super::piglins::play(mob);
    if scan {
        let (mut free, mut nearest) = (None, None);
        let closer = |best: Option<(i32, f64)>, d: f64| best.is_none_or(|(_, b)| d < b);
        for (&hid, h) in w
            .mobs
            .of([MobKind::Hoglin])
            .filter(|(_, m)| bears_piglins(m))
        {
            let d = horizontal_distance(h.pos, own);
            if d > SIGHT || (h.pos[1] - own[1]).abs() > SIGHT / 2.0 {
                continue;
            }
            if closer(nearest, d) {
                nearest = Some((hid, d));
            }
            if !jockeys::has_riders(h) && closer(free, d) {
                free = Some((hid, d));
            }
        }
        let had = play.onto;
        play.hoglin = free.filter(|_| rested).or(nearest).map(|(h, _)| h);
        play.onto = match (free, nearest) {
            _ if !rested => None,
            (Some((h, _)), _) => Some(h),
            // Every one is taken: now and then onto the riders of the nearest, and once
            // it has made up its mind it keeps at it.
            (None, Some((h, _))) => {
                let (count, top) = stack_on(w, h);
                (count < STACK && top != id && (climbs || had.is_some())).then_some(top)
            }
            (None, None) => None,
        };
    }
    let (hoglin, onto) = (play.hoglin, play.onto);
    let Some(at) = hoglin
        .and_then(|h| w.mobs.get(&h))
        .filter(|m| m.alive())
        .map(|m| m.pos)
    else {
        let play = super::piglins::play(mob);
        (play.hoglin, play.onto) = (None, None);
        return;
    };
    if let Some(onto) = onto {
        // Taken in the meantime, by one of the others, or no longer on a hoglin itself?
        let under = jockeys::root(w, onto, w.mobs.get(&onto).and_then(jockeys::mount_of));
        let stands = w.mobs.get(&under).is_some_and(bears_piglins);
        let open = w
            .mobs
            .get(&onto)
            .filter(|m| stands && m.alive() && !jockeys::has_riders(m))
            .map(|m| m.pos);
        let Some(to) = open else {
            super::piglins::play(mob).onto = None;
            return;
        };
        if horizontal_distance(to, mob.pos) <= JUMP_ON && (to[1] - mob.pos[1]).abs() <= JUMP_UP {
            if jockeys::get_on(w, id, mob, onto) {
                let ticks = RIDE.0 + w.rng.below(RIDE.1);
                super::piglins::play(mob).riding = ticks;
                mob.target = None;
                mob.path.clear();
            }
            return;
        }
        run_to(w, mob, to);
    } else if horizontal_distance(at, mob.pos) > NEAR {
        run_to(w, mob, at);
    }
}

fn run_to(w: &mut World, mob: &mut Mob, to: [f64; 3]) {
    let goal = BlockPos::new(
        to[0].floor() as i32,
        (to[1] + 0.01).floor() as i32,
        to[2].floor() as i32,
    );
    // The hoglin runs about too, so the way there goes stale.
    let moved = mob
        .path
        .last()
        .is_some_and(|end| (end.x - goal.x).abs() + (end.z - goal.z).abs() > 2);
    w.piglin_walks(mob, goal, moved && mob.path_ticks + 5 < 20);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::dimension::Dimension;

    fn nether() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-hoglin-jockeys-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        let (mut w, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        for cx in -3..=3 {
            for cz in -3..=3 {
                w.chunk(cx, cz);
            }
        }
        // They keep their minds only in the Nether.
        w.dimension = Dimension::Nether;
        let (out, frames) = tokio::sync::mpsc::channel(100_000);
        std::mem::forget(frames);
        let profile = crate::connection::Profile {
            name: "Alice".to_owned(),
            uuid: 11,
            properties: Vec::new(),
        };
        let mut p = Player::new(profile, out, [0.5, -60.0, 20.5]);
        p.mode = 1;
        w.players.insert(next_entity_id(), p);
        w
    }

    fn baby(w: &mut World, kind: MobKind, at: [f64; 3]) -> i32 {
        let mut mob = Mob::new(kind, at, &mut w.rng);
        mob.age = if kind == MobKind::Hoglin { -20_000 } else { -1 };
        mob.gear = None;
        mob.persistent = true; // however far from Alice they stray
        let id = next_entity_id();
        w.mobs.insert(id, mob);
        id
    }

    fn run(w: &mut World, ticks: usize, mut done: impl FnMut(&World) -> bool) -> bool {
        (0..ticks).any(|_| {
            w.tick += 1;
            w.tick_mobs();
            done(w)
        })
    }

    #[test]
    fn a_baby_piglin_runs_to_a_baby_hoglin_rides_it_and_gets_off() {
        let mut w = nether();
        let hoglin = baby(&mut w, MobKind::Hoglin, [0.5, -60.0, 0.5]);
        let piglin = baby(&mut w, MobKind::Piglin, [8.5, -60.0, 0.5]);
        assert!(run(&mut w, 600, |w| w.mobs[&piglin].vehicle == Some(hoglin)));
        // It is carried about, on the hoglin's back.
        run(&mut w, 20, |_| false);
        let (h, p) = (w.mobs[&hoglin].pos, w.mobs[&piglin].pos);
        assert!(
            horizontal_distance(h, p) < 1.0 && p[1] > h[1],
            "{h:?} {p:?}"
        );
        assert!(run(&mut w, (RIDE.0 + RIDE.1) as usize + 5, |w| {
            w.mobs[&piglin].vehicle.is_none()
        }));
        assert!(!jockeys::has_riders(&w.mobs[&hoglin]));
        assert!(super::super::piglins::play(w.mobs.get_mut(&piglin).unwrap()).rest > 0);
        // Rested, it gets on again.
        assert!(run(&mut w, 2000, |w| w.mobs[&piglin].vehicle == Some(hoglin)));
    }

    #[test]
    fn three_of_four_stack_up_on_one_hoglin() {
        let mut w = nether();
        let hoglin = baby(&mut w, MobKind::Hoglin, [0.5, -60.0, 0.5]);
        for i in 0..4 {
            baby(&mut w, MobKind::Piglin, [f64::from(i) + 2.5, -60.0, 0.5]);
        }
        let mut most = 0;
        run(&mut w, 6000, |w| {
            let riding = w
                .mobs
                .iter()
                .filter(|(_, m)| m.vehicle.is_some())
                .filter(|(&id, m)| jockeys::root(w, id, m.vehicle) == hoglin)
                .count();
            assert!(riding <= STACK);
            assert!(w
                .mobs
                .values()
                .all(|m| { m.jockey.as_ref().is_none_or(|j| j.passengers.len() <= 1) }));
            most = most.max(riding);
            most == STACK
        });
        assert_eq!(most, STACK);
        // Each sits on the one below.
        let (count, top) = stack_on(&w, hoglin);
        assert_eq!(count, STACK);
        assert!(w.mobs[&top].pos[1] > w.mobs[&hoglin].pos[1] + 1.0);
    }

    fn jockey(w: &mut World, riders: usize) -> (i32, Vec<i32>) {
        let hoglin = baby(w, MobKind::Hoglin, [0.5, -60.0, 0.5]);
        let mut below = hoglin;
        let mut out = Vec::new();
        for _ in 0..riders {
            let p = baby(w, MobKind::Piglin, [0.5, -60.0, 0.5]);
            jockeys::link(w, p, below);
            // They do not tire of it during the test.
            let mob = w.mobs.get_mut(&p).unwrap();
            super::super::piglins::play(mob).riding = 10_000;
            out.push(p);
            below = p;
        }
        (hoglin, out)
    }

    #[test]
    fn hurt_riders_get_off_and_so_do_those_of_a_grown_hoglin() {
        let mut w = nether();
        let (hoglin, riders) = jockey(&mut w, 2);
        run(&mut w, 3, |_| false);
        assert_eq!(w.mobs[&riders[1]].vehicle, Some(riders[0]));
        w.hit_mob(riders[0], 1.0, None, [1.0, 0.0], "minecraft:mob_attack");
        assert_eq!(w.mobs[&riders[0]].vehicle, None);
        run(&mut w, 2, |_| false);
        assert_eq!(w.mobs[&riders[1]].vehicle, None, "no hoglin under it now");
        assert!(!jockeys::has_riders(&w.mobs[&hoglin]));

        let mut w = nether();
        let (hoglin, riders) = jockey(&mut w, 1);
        run(&mut w, 3, |_| false);
        assert_eq!(w.mobs[&riders[0]].vehicle, Some(hoglin));
        w.mobs.get_mut(&hoglin).unwrap().age = 0;
        run(&mut w, 2, |_| false);
        assert_eq!(w.mobs[&riders[0]].vehicle, None);
    }

    #[test]
    fn nobody_climbs_on_a_piglin_that_just_got_off() {
        let mut w = nether();
        let hoglin = baby(&mut w, MobKind::Hoglin, [2.5, -60.0, 0.5]);
        let other = baby(&mut w, MobKind::Piglin, [1.0, -60.0, 0.5]);
        let id = baby(&mut w, MobKind::Piglin, [0.5, -60.0, 0.5]);
        let mut mob = w.mobs.remove(&id).unwrap();
        let p = super::super::piglins::play(&mut mob);
        (p.hoglin, p.onto) = (Some(hoglin), Some(other));
        play(&mut w, id, &mut mob, false);
        assert_eq!(mob.vehicle, None);
        // On the hoglin again it may.
        jockeys::link(&mut w, other, hoglin);
        w.mobs.get_mut(&other).unwrap().pos = [1.0, -60.0, 0.5];
        super::super::piglins::play(&mut mob).onto = Some(other);
        play(&mut w, id, &mut mob, false);
        assert_eq!(mob.vehicle, Some(other));
    }

    #[test]
    fn the_stack_is_saved_as_passengers_of_passengers() {
        let mut w = nether();
        let (hoglin, _) = jockey(&mut w, 3);
        let nbt = jockeys::to_nbt(&w, &w.mobs[&hoglin]);
        let mut depth = 0;
        let mut at = &nbt;
        while let Some(p) = at.list("Passengers") {
            assert_eq!(p.len(), 1);
            at = p[0].as_compound().unwrap();
            assert_eq!(at.str("id"), Some("minecraft:piglin"));
            depth += 1;
        }
        assert_eq!(depth, 3);
        let mut back = nether();
        let mob = Mob::read(&nbt, &mut back.rng).unwrap();
        let id = next_entity_id();
        back.mobs.insert(id, mob);
        jockeys::load_passengers(&mut back, id, &nbt, (0, 0));
        run(&mut back, 5, |_| false);
        assert_eq!(stack_on(&back, id).0, 3, "they play on");
    }

    #[test]
    fn outside_the_nether_they_become_a_zoglin_jockey() {
        let mut w = nether();
        let (hoglin, riders) = jockey(&mut w, 2);
        w.dimension = Dimension::Overworld;
        w.day_time = 18_000;
        run(&mut w, 310, |_| false);
        assert_eq!(w.mobs[&hoglin].kind, MobKind::Zoglin);
        assert!(w.mobs[&hoglin].age < 0);
        assert_eq!(w.mobs[&riders[0]].kind, MobKind::ZombifiedPiglin);
        assert_eq!(w.mobs[&riders[0]].vehicle, Some(hoglin));
        assert_eq!(w.mobs[&riders[1]].vehicle, Some(riders[0]));
    }
}
