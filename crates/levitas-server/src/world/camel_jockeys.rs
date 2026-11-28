//! Camel husk jockeys, following the Minecraft Wiki (Camel Husk, Husk, Parched):
//! - In Java Edition a husk that spawns naturally, where a camel husk's collision box
//!   fits, has a 10% chance to come riding a camel husk with a parched as the second
//!   passenger. Only one husk in each spawning pack can. The husk wields an iron spear.
//! - A baby husk that came riding a chicken rides the camel husk instead; the chicken
//!   stays, a jockey chicken that can despawn.
//! - The front passenger steers (the husk, then the parched once the husk is gone), as
//!   for every mob rider (`jockeys.rs`); a camel husk left without riders is passive and
//!   can be leashed and ridden again.
//!
//! The riders and the mount are linked through `jockeys.rs`, so they are saved as
//! vanilla saves them: the husk and the parched in the camel husk's `Passengers`.

use super::mobs::{Mob, MobKind};
use super::*;

/// The chance a naturally spawned husk comes as a camel husk jockey.
const CHANCE: f64 = 0.1;
/// Equipment slot of the main hand.
const MAIN_HAND: usize = 0;

/// A husk `husk` has just spawned naturally: it may come as a camel husk jockey.
/// Returns whether it did (the rest of its pack then cannot).
pub(super) fn roll(w: &mut World, husk: i32) -> bool {
    let Some(pos) = w
        .mobs
        .get(&husk)
        .filter(|m| m.kind == MobKind::Husk && m.alive())
        .map(|m| m.pos)
    else {
        return false;
    };
    if w.rng.f64() >= CHANCE || !w.mob_fits(MobKind::CamelHusk, pos) {
        return false;
    }
    mount(w, husk);
    true
}

/// Spawns a camel husk under the husk `husk`, with a parched behind it, and gives the
/// husk an iron spear.
fn mount(w: &mut World, husk: i32) {
    let Some(h) = w.mobs.get_mut(&husk) else {
        return;
    };
    let (pos, yaw) = (h.pos, h.yaw);
    if let Some(spear) = ItemInfo::id_of("minecraft:iron_spear") {
        h.jockey.get_or_insert_with(Box::default).equipment[MAIN_HAND] = Stack::new(spear, 1);
    }
    let mut camel = Mob::new(MobKind::CamelHusk, pos, &mut w.rng);
    camel.yaw = yaw;
    camel.head_yaw = yaw;
    let camel_id = next_entity_id();
    w.mobs.insert(camel_id, camel);
    // A baby off its chicken: the chicken lets go of it on its own next turn.
    super::jockeys::link(w, husk, camel_id);
    let mut parched = Mob::new(MobKind::Parched, pos, &mut w.rng);
    parched.yaw = yaw;
    let parched_id = next_entity_id();
    w.mobs.insert(parched_id, parched);
    super::jockeys::link(w, parched_id, camel_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-camel-jockeys-{}-{}",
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
        for cx in -1..=1 {
            for cz in -1..=1 {
                w.chunk(cx, cz);
            }
        }
        w
    }

    fn husk(w: &mut World) -> i32 {
        let mob = Mob::new(MobKind::Husk, [0.5, -60.0, 0.5], &mut w.rng);
        let id = next_entity_id();
        w.mobs.insert(id, mob);
        id
    }

    #[test]
    fn one_husk_in_ten_rides_a_camel_husk_with_a_parched() {
        let mut w = flat_world();
        let (mut tries, mut jockeys) = (0, 0);
        for _ in 0..5_000 {
            let id = husk(&mut w);
            tries += 1;
            if roll(&mut w, id) {
                jockeys += 1;
                let camel = w.mobs[&id].vehicle.expect("rides");
                assert_eq!(w.mobs[&camel].kind, MobKind::CamelHusk);
                let riders = &w.mobs[&camel].jockey.as_ref().unwrap().passengers;
                assert_eq!(riders.len(), 2);
                assert_eq!(riders[0], id, "the husk steers");
                assert_eq!(w.mobs[&riders[1]].kind, MobKind::Parched);
                let spear = w.mobs[&id].jockey.as_ref().unwrap().equipment[MAIN_HAND];
                assert_eq!(
                    ItemInfo::get(spear.item).map(|i| i.name),
                    Some("minecraft:iron_spear")
                );
                assert!(!super::super::leads::leashable(&w.mobs[&camel]));
            }
            w.mobs.clear();
        }
        let share = f64::from(jockeys) / f64::from(tries);
        assert!((0.08..0.12).contains(&share), "{share}");
    }

    #[test]
    fn only_husks_with_room_for_a_camel_ride_one() {
        let mut w = flat_world();
        // A zombie never does.
        let zombie = next_entity_id();
        let z = Mob::new(MobKind::Zombie, [0.5, -60.0, 0.5], &mut w.rng);
        w.mobs.insert(zombie, z);
        assert!((0..200).all(|_| !roll(&mut w, zombie)));
        // Under a low ceiling, no camel husk fits.
        let stone = BlockInfo::by_name("minecraft:stone").unwrap().default_state;
        for x in -2..=2 {
            for z in -2..=2 {
                w.set_block(BlockPos::new(x, -58, z), stone);
            }
        }
        let id = husk(&mut w);
        assert!((0..200).all(|_| !roll(&mut w, id)));
        assert!(w.mobs[&id].vehicle.is_none());
    }

    #[test]
    fn a_baby_husk_leaves_its_chicken_for_the_camel_husk() {
        let mut w = flat_world();
        let id = husk(&mut w);
        w.mobs.get_mut(&id).unwrap().age = -1;
        let chicken = next_entity_id();
        let c = Mob::new(MobKind::Chicken, [0.5, -60.0, 0.5], &mut w.rng);
        w.mobs.insert(chicken, c);
        super::super::jockeys::link(&mut w, id, chicken);
        mount(&mut w, id);
        let camel = w.mobs[&id].vehicle.unwrap();
        assert_eq!(w.mobs[&camel].kind, MobKind::CamelHusk);
        // The chicken lets go on its turn.
        let mut c = w.mobs.remove(&chicken).unwrap();
        super::super::jockeys::tick(&mut w, chicken, &mut c);
        assert!(c.jockey.as_ref().unwrap().passengers.is_empty());
        w.mobs.insert(chicken, c);
    }
}
