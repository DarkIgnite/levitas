//! Mobs turning on the mobs that hurt them.
//!
//! The Minecraft Wiki has it on several pages: whoever charges with a spear and by
//! accident hurts a neutral or hostile mob (except goats) is attacked by it (Zombie,
//! Zombified Piglin, Piglin); a skeleton runs from wolves until one bites it, and then
//! shoots at that wolf (Skeleton). So does whatever a skeleton's stray arrow hits.
//!
//! Monsters remember whom in `Mob::grudge`, which goes before any player until that mob
//! is dead or out of reach, or a player hits them. Wolves, iron golems, piglins and
//! hoglins already hunt mobs in ways of their own and take it as their prey.

use super::mobs::{Mob, MobKind};
use super::monsters::horizontal_distance;
use super::*;

/// The mob `victim` was hurt by the mob `foe` (which may be having its turn): it turns
/// on it, if it is of a kind that would.
pub(super) fn provoke(w: &mut World, victim: i32, foe: i32) {
    let Some(by) = w.known_mob(foe).filter(|f| f.alive && victim != foe) else {
        return;
    };
    let Some(m) = w.mobs.get_mut(&victim).filter(|m| m.alive()) else {
        return;
    };
    if m.kind.is_raider() && by.kind.is_raider() {
        return; // raiders bear with each other
    }
    match m.kind {
        MobKind::Wolf => w.wolf_struck_by(victim, foe),
        MobKind::IronGolem => m.prey = Some(foe),
        // Babies run instead (`piglin_hurt`).
        MobKind::Piglin | MobKind::Hoglin => {
            if m.age >= 0 {
                m.prey = Some(foe);
            }
        }
        // These choose whom they fight themselves.
        kind if !kind.is_monster() || kind == MobKind::Shulker || super::kin::own_ai(kind) => {}
        _ => m.grudge = Some(foe),
    }
}

/// The mob that `mob` has turned on, made its prey; none once that is over.
pub(super) fn held(w: &World, mob: &mut Mob) -> Option<i32> {
    let foe = mob.grudge?;
    let near = w
        .mobs
        .get(&foe)
        .is_some_and(|f| f.alive() && horizontal_distance(f.pos, mob.pos) <= mob.follow_range());
    if near {
        mob.hunting = None;
        mob.prey = Some(foe);
        return Some(foe);
    }
    mob.grudge = None;
    if mob.prey == Some(foe) {
        mob.prey = None;
        mob.target = None;
        mob.path.clear();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-grudges-{}-{}",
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
        let profile = crate::connection::Profile {
            name: "Alice".to_owned(),
            uuid: 11,
            properties: Vec::new(),
        };
        // Someone about, or the monsters despawn; in creative, or they hunt her.
        let mut p = Player::new(profile, out, [0.5, -60.0, 14.5]);
        p.mode = 1;
        w.players.insert(next_entity_id(), p);
        w.day_time = 18_000;
        w
    }

    fn add(w: &mut World, kind: MobKind, at: [f64; 3]) -> i32 {
        let mob = Mob::new(kind, at, &mut w.rng);
        let id = next_entity_id();
        w.mobs.insert(id, mob);
        id
    }

    #[test]
    fn a_skeleton_runs_from_wolves_until_one_bites_it() {
        let mut w = flat_world();
        let skeleton = add(&mut w, MobKind::Skeleton, [0.5, -60.0, 0.5]);
        let wolf = add(&mut w, MobKind::Wolf, [-3.5, -60.0, 0.5]);
        // Sitting, so that it stays where it is.
        let m = w.mobs.get_mut(&wolf).unwrap();
        m.owner = Some(5);
        m.sitting = true;
        m.health = 40.0;
        for _ in 0..20 {
            w.tick += 1;
            w.tick_mobs();
        }
        assert!(w.mobs[&skeleton].pos[0] > 1.5, "it runs");
        assert!(w.arrows.is_empty(), "and does not shoot");
        w.hit_mob(skeleton, 1.0, None, [1.0, 0.0], "minecraft:mob_attack");
        provoke(&mut w, skeleton, wolf);
        for _ in 0..80 {
            w.tick += 1;
            w.tick_mobs();
        }
        assert_eq!(w.mobs[&skeleton].prey, Some(wolf));
        assert!(!w.arrows.is_empty(), "it shoots back");
        // It forgets a dead wolf.
        w.mobs.remove(&wolf);
        w.tick_mobs();
        assert_eq!(w.mobs[&skeleton].grudge, None);
        assert_eq!(w.mobs[&skeleton].prey, None);
    }

    #[test]
    fn a_wolf_that_catches_a_skeleton_is_fought_back() {
        let mut w = flat_world();
        let skeleton = add(&mut w, MobKind::Skeleton, [0.5, -60.0, 0.5]);
        let wolf = add(&mut w, MobKind::Wolf, [1.6, -60.0, 0.5]);
        w.mobs.get_mut(&wolf).unwrap().prey = Some(skeleton);
        let bitten = (0..200).any(|_| {
            w.tick += 1;
            w.tick_mobs();
            w.mobs[&skeleton].grudge == Some(wolf)
        });
        assert!(bitten);
    }

    #[test]
    fn neutral_mobs_turn_on_who_hurt_them_but_goats_and_cows_do_not() {
        let mut w = flat_world();
        let zombie = add(&mut w, MobKind::Zombie, [5.5, -60.0, 0.5]);
        let at = [0.5, -60.0, 0.5];
        for kind in [MobKind::ZombifiedPiglin, MobKind::Spider, MobKind::Creeper] {
            let id = add(&mut w, kind, at);
            provoke(&mut w, id, zombie);
            let mut m = w.mobs.remove(&id).unwrap();
            w.hunt(id, &mut m);
            assert_eq!(m.prey, Some(zombie), "{kind:?}");
            assert!(m.target.is_some(), "{kind:?} goes for it");
        }
        // Raiders bear with each other, not with others.
        let pillager = add(&mut w, MobKind::Pillager, [3.5, -60.0, 0.5]);
        let vindicator = add(&mut w, MobKind::Vindicator, at);
        provoke(&mut w, vindicator, pillager);
        assert_eq!(w.mobs[&vindicator].grudge, None);
        provoke(&mut w, vindicator, zombie);
        assert_eq!(w.mobs[&vindicator].grudge, Some(zombie));
        for kind in [MobKind::Goat, MobKind::Cow] {
            let id = add(&mut w, kind, at);
            provoke(&mut w, id, zombie);
            let m = &w.mobs[&id];
            assert!(m.prey.is_none() && m.grudge.is_none(), "{kind:?}");
        }
        let golem = add(&mut w, MobKind::IronGolem, at);
        provoke(&mut w, golem, zombie);
        assert_eq!(w.mobs[&golem].prey, Some(zombie));
    }
}
