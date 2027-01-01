//! Llama caravans, following the Minecraft Wiki (Llama, "Caravans"):
//! - A llama (or trader llama) leashed by a player leads a caravan: up to nine nearby
//!   llamas that are not in a caravan yet join it, each following the one before it in
//!   a line, ten llamas in all. Each leashed llama leads a caravan of its own, and a
//!   caravan never holds a second leashed llama: a follower that gets leashed leads the
//!   llamas behind it from then on.
//! - Llamas in a caravan, its leader too, do not breed.
//!
//! Where the wiki gives no figures, Levitas reads "nearby" as within 9 blocks across
//! and 4 up or down of the llama joined, looked for once a second; followers keep 2
//! blocks behind the llama ahead, and hurry the more the further they are behind, so
//! that they keep up with a sprinting player. A follower left more than 16 blocks behind, ridden,
//! leashed, or whose line no longer ends at a llama a player leashes, drops out. A
//! trader llama still following its wandering trader does not join. Caravans are not
//! saved; they form again.
//!
//! The link lives in the llama's own state (`llamas::Llama::caravan`).

use super::leads::Leash;
use super::llamas::{is_llama, peek, state};
use super::mobs::Mob;
use super::*;

/// Llamas in one caravan, its leader counted.
const MAX_LENGTH: usize = 10;
/// How far a llama looks for a caravan to join, across and up or down.
const JOIN_RANGE: f64 = 9.0;
const JOIN_HEIGHT: f64 = 4.0;
/// Ticks between looks for a caravan.
const LOOK_EVERY: u64 = 20;
/// How close a follower keeps to the llama ahead, and how far behind it gives up.
const GAP: f64 = 2.0;
const LOST: f64 = 16.0;
/// A follower walks this much faster for each block beyond the gap, up to a most (a
/// llama's pace times this is just over a player's sprint).
const HURRY: f64 = 1.0;
const MAX_HURRY: f64 = 3.25;
/// How far the llama ahead moves on before its follower looks for a new path.
const GOAL_MOVED: i32 = 2;

/// The llama `mob` follows, if it is in a caravan.
fn ahead(mob: &Mob) -> Option<i32> {
    peek(mob).and_then(|l| l.caravan)
}

/// Whether the llama leads a caravan: a player holds its lead.
fn leads(mob: &Mob) -> bool {
    matches!(mob.leash, Some(Leash::Player { .. }))
}

/// Whether a llama may follow in a caravan.
fn free(mob: &Mob) -> bool {
    mob.alive()
        && mob.leash.is_none()
        && mob.leader.is_none()
        && mob.vehicle.is_none()
        && mob.horse.as_ref().is_none_or(|h| h.rider.is_none())
}

/// The place in its line of the llama `id` (1 for the leader), if the line ends at a
/// llama a player leashes within the caravan's length.
fn place_in_line(w: &World, id: i32) -> Option<usize> {
    let mut at = id;
    for place in 1..=MAX_LENGTH {
        let m = w.mobs.get(&at).filter(|m| is_llama(m.kind) && m.alive())?;
        if leads(m) {
            return Some(place);
        }
        if !free(m) {
            return None;
        }
        at = ahead(m)?;
    }
    None
}

fn apart(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

/// Whether some llama follows `id`.
fn followed(w: &World, id: i32) -> bool {
    w.mobs
        .of([mobs::MobKind::Llama, mobs::MobKind::TraderLlama])
        .map(|(_, m)| m)
        .any(|m| is_llama(m.kind) && ahead(m) == Some(id))
}

/// A llama's turn: one in a caravan keeps up with the llama ahead, or drops out; a
/// free one now and then joins the end of a caravan nearby. The mob is out of
/// `w.mobs` meanwhile.
pub(super) fn tick(w: &mut World, id: i32, mob: &mut Mob) {
    if !is_llama(mob.kind) {
        return;
    }
    if mob.love > 0 && !may_love(w, mob) {
        mob.love = 0; // it joined a caravan, or was joined, while in love
    }
    if let Some(a) = ahead(mob) {
        let keeps = free(mob)
            && place_in_line(w, a).is_some()
            && w.mobs
                .get(&a)
                .is_some_and(|m| apart(m.pos, mob.pos) <= LOST);
        if keeps {
            follow(w, mob, a);
        } else {
            let llama = state(mob);
            llama.caravan = None;
            llama.caravan_gap = 0.0;
            llama.caravan_goal = None;
        }
        return;
    }
    if !free(mob) || !(w.tick + id.unsigned_abs() as u64).is_multiple_of(LOOK_EVERY) {
        return;
    }
    let pos = mob.pos;
    let mut near: Vec<(f64, i32)> = w
        .mobs
        .of([mobs::MobKind::Llama, mobs::MobKind::TraderLlama])
        .filter(|(_, m)| {
            is_llama(m.kind)
                && m.alive()
                && apart(m.pos, pos) <= JOIN_RANGE
                && (m.pos[1] - pos[1]).abs() <= JOIN_HEIGHT
        })
        .map(|(&c, m)| (apart(m.pos, pos), c))
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let tail = near
        .into_iter()
        .map(|(_, c)| c)
        .find(|&c| place_in_line(w, c).is_some_and(|place| place < MAX_LENGTH) && !followed(w, c));
    if let Some(tail) = tail {
        state(mob).caravan = Some(tail);
        follow(w, mob, tail);
    }
}

/// Walks after the llama ahead, stopping a little behind it.
fn follow(w: &mut World, mob: &mut Mob, ahead: i32) {
    let now = w.tick;
    let Some(leader) = w.mobs.get_mut(&ahead) else {
        return;
    };
    state(leader).followed_at = Some(now);
    let goal = leader.pos;
    let gap = apart(goal, mob.pos);
    let llama = state(mob);
    llama.caravan_gap = gap;
    if gap > GAP {
        let feet = BlockPos::new(
            goal[0].floor() as i32,
            (goal[1] + 0.01).floor() as i32,
            goal[2].floor() as i32,
        );
        // A new path only once the llama ahead has moved on (and now and then besides):
        // where none leads all the way, looking every tick would be wasted.
        let search = llama.caravan_goal.is_none_or(|g| {
            (g.x - feet.x).abs() + (g.y - feet.y).abs() + (g.z - feet.z).abs() > GOAL_MOVED
        });
        if search {
            llama.caravan_goal = Some(feet);
        }
        w.steer_along(mob, feet, search);
    } else {
        llama.caravan_goal = None;
        mob.target = None;
        mob.path.clear();
    }
}

/// How much faster than its kind a llama walks: one left behind in a caravan hurries.
pub(super) fn speed_factor(mob: &Mob) -> f64 {
    if !is_llama(mob.kind) || ahead(mob).is_none() {
        return 1.0;
    }
    let gap = peek(mob).map_or(0.0, |l| l.caravan_gap);
    (1.0 + (gap - GAP) * HURRY).clamp(1.0, MAX_HURRY)
}

/// Llamas in a caravan do not breed: neither its followers nor its leader.
pub(super) fn may_love(w: &World, mob: &Mob) -> bool {
    if !is_llama(mob.kind) {
        return true;
    }
    let followed = peek(mob)
        .and_then(|l| l.followed_at)
        .is_some_and(|t| w.tick <= t + 1);
    ahead(mob).is_none() && !followed
}

#[cfg(test)]
mod tests {
    use super::super::mobs::MobKind;
    use super::*;
    use crate::connection::Profile;

    fn world_with_player() -> (World, i32) {
        let dir = std::env::temp_dir().join(format!(
            "levitas-caravans-{}-{}",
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
        for cx in -2..=2 {
            for cz in -2..=2 {
                w.chunk(cx, cz);
            }
        }
        let (out, frames) = tokio::sync::mpsc::channel(100_000);
        std::mem::forget(frames);
        let alice = next_entity_id();
        let profile = Profile {
            name: "Alice".to_owned(),
            uuid: 11,
            properties: Vec::new(),
        };
        w.players
            .insert(alice, Player::new(profile, out, [0.5, -60.0, 0.5]));
        (w, alice)
    }

    fn llama(w: &mut World, at: [f64; 3]) -> i32 {
        let id = next_entity_id();
        let mob = Mob::new(MobKind::Llama, at, &mut w.rng);
        w.mobs.insert(id, mob);
        id
    }

    fn leash(w: &mut World, alice: i32, id: i32) {
        w.mobs.get_mut(&id).unwrap().leash = Some(Leash::Player {
            id: alice,
            uuid: 11,
        });
    }

    /// Gives each llama its turn, as often as it takes them all to have looked about.
    fn turns(w: &mut World, ticks: u64) {
        for _ in 0..ticks {
            w.tick += 1;
            let ids: Vec<i32> = w.mobs.keys().copied().collect();
            for id in ids {
                let mut mob = w.mobs.remove(&id).unwrap();
                tick(w, id, &mut mob);
                w.mobs.insert(id, mob);
            }
        }
    }

    fn caravan(w: &World, id: i32) -> Option<i32> {
        ahead(&w.mobs[&id])
    }

    #[test]
    fn a_leashed_llama_leads_up_to_nine_others_in_a_line() {
        let (mut w, alice) = world_with_player();
        let head = llama(&mut w, [2.5, -60.0, 0.5]);
        leash(&mut w, alice, head);
        let others: Vec<i32> = (0..11)
            .map(|i| {
                llama(
                    &mut w,
                    [3.5 + f64::from(i % 4), -60.0, 2.5 + f64::from(i / 4)],
                )
            })
            .collect();
        turns(&mut w, 3 * LOOK_EVERY * 11);
        let joined: Vec<i32> = others
            .iter()
            .copied()
            .filter(|&o| caravan(&w, o).is_some())
            .collect();
        assert_eq!(
            joined.len(),
            MAX_LENGTH - 1,
            "ten in all, the leader counted"
        );
        // One line: each llama is followed by at most one, and all lead back to the head.
        for &o in &joined {
            assert!(place_in_line(&w, o).is_some());
            let behind = joined
                .iter()
                .filter(|&&b| caravan(&w, b) == Some(o))
                .count();
            assert!(behind <= 1);
        }
        assert_eq!(
            joined
                .iter()
                .filter(|&&o| caravan(&w, o) == Some(head))
                .count(),
            1
        );
        // Followers walk after the llama ahead.
        let far = *joined
            .iter()
            .find(|&&o| {
                let a = caravan(&w, o).unwrap();
                apart(w.mobs[&a].pos, w.mobs[&o].pos) > GAP
            })
            .expect("someone is more than two blocks behind");
        let mut mob = w.mobs.remove(&far).unwrap();
        tick(&mut w, far, &mut mob);
        assert!(mob.target.is_some());
        w.mobs.insert(far, mob);
        // None of them breeds, the leader neither.
        assert!(!may_love(&w, &w.mobs[&joined[0]]));
        assert!(!may_love(&w, &w.mobs[&head]));
        let alone = llama(&mut w, [30.5, -60.0, 30.5]);
        assert!(may_love(&w, &w.mobs[&alone]));
    }

    #[test]
    fn a_caravan_keeps_up_with_a_walking_player() {
        let (mut w, alice) = world_with_player();
        for cx in 3..=5 {
            for cz in -2..=2 {
                w.chunk(cx, cz);
            }
        }
        let head = llama(&mut w, [-24.5, -60.0, 0.5]);
        leash(&mut w, alice, head);
        let others: Vec<i32> = (1..=9)
            .map(|i| llama(&mut w, [-24.5 - 0.7 * f64::from(i), -60.0, 0.5]))
            .collect();
        turns(&mut w, 11 * LOOK_EVERY);
        assert!(others.iter().all(|&o| caravan(&w, o).is_some()));
        for _ in 0..500 {
            w.tick += 1;
            w.players.get_mut(&alice).unwrap().pos[0] += 0.2;
            // The leader goes right along with its player.
            let at = w.players[&alice].pos[0] - 25.0;
            let m = w.mobs.get_mut(&head).unwrap();
            m.pos = [at, -60.0, 0.5];
            m.health = m.max_health();
            w.tick_mobs();
        }
        for &o in &others {
            assert!(caravan(&w, o).is_some(), "left behind");
            let a = caravan(&w, o).unwrap();
            assert!(apart(w.mobs[&a].pos, w.mobs[&o].pos) < 8.0);
        }
    }

    #[test]
    fn a_follower_that_cannot_get_there_does_not_search_every_tick() {
        let (mut w, alice) = world_with_player();
        let head = llama(&mut w, [2.5, -60.0, 0.5]);
        leash(&mut w, alice, head);
        let b = llama(&mut w, [8.5, -60.0, 0.5]);
        turns(&mut w, LOOK_EVERY);
        assert_eq!(caravan(&w, b), Some(head));
        // Up where no path leads.
        w.mobs.get_mut(&head).unwrap().pos = [2.5, -50.0, 0.5];
        turns(&mut w, 1);
        let first = w.mobs[&b].path_ticks;
        turns(&mut w, 1);
        assert_eq!(w.mobs[&b].path_ticks, first - 1, "no new search");
    }

    #[test]
    fn the_caravan_breaks_up_when_its_leader_is_let_go() {
        let (mut w, alice) = world_with_player();
        let head = llama(&mut w, [2.5, -60.0, 0.5]);
        leash(&mut w, alice, head);
        let a = llama(&mut w, [4.5, -60.0, 0.5]);
        let b = llama(&mut w, [6.5, -60.0, 0.5]);
        turns(&mut w, 2 * LOOK_EVERY);
        assert!(caravan(&w, a).is_some() && caravan(&w, b).is_some());
        // The middle one is leashed too: it leads the one behind it now.
        let behind_a = [a, b]
            .into_iter()
            .find(|&o| caravan(&w, o) == Some(head))
            .unwrap();
        let last = if behind_a == a { b } else { a };
        leash(&mut w, alice, behind_a);
        turns(&mut w, 1);
        assert_eq!(caravan(&w, behind_a), None);
        assert_eq!(caravan(&w, last), Some(behind_a));
        // Nobody leashed: everyone drops out.
        for id in [head, behind_a] {
            w.mobs.get_mut(&id).unwrap().leash = None;
        }
        turns(&mut w, 1);
        assert_eq!(caravan(&w, last), None);
    }

    #[test]
    fn llamas_far_away_or_tied_to_a_fence_lead_no_caravan() {
        let (mut w, _) = world_with_player();
        let head = llama(&mut w, [2.5, -60.0, 0.5]);
        w.mobs.get_mut(&head).unwrap().leash = Some(Leash::Fence(BlockPos::new(2, -60, 2)));
        let near = llama(&mut w, [4.5, -60.0, 0.5]);
        let far = llama(&mut w, [20.5, -60.0, 0.5]);
        turns(&mut w, 2 * LOOK_EVERY);
        assert_eq!(caravan(&w, near), None);
        assert_eq!(caravan(&w, far), None);
    }
}
