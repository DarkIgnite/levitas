//! Zombie horsemen, following the Minecraft Wiki (Zombie Horse, Zombie):
//! - A zombie horse that spawns naturally always carries a zombie holding an iron spear,
//!   grown or a baby, which may wear armour. The horse itself is never a baby. They
//!   spawn on grass blocks, in the dark as zombies do. In Peaceful the horse spawns too,
//!   without a rider.
//! - The zombie steers (`jockeys.rs`) and charges with its spear (`spears.rs`). Off its
//!   rider the horse is passive. It comes and goes as monsters do until a player uses
//!   something on it (`camels::wild_husk`).

use super::mobs::{Mob, MobKind};
use super::*;

/// One rider in this many is a baby, as of all zombies.
const BABY_ONE_IN: u32 = 20;

/// Whether zombie horsemen may spawn at `pos`: on grass blocks only.
pub(super) fn place(w: &World, pos: BlockPos) -> bool {
    w.loaded_state(BlockPos::new(pos.x, pos.y - 1, pos.z))
        .is_some_and(|s| crate::blocks::name(s) == "minecraft:grass_block")
}

/// Puts a zombie with an iron spear on the zombie horse `horse`, which just spawned.
pub(super) fn mount(w: &mut World, horse: i32) {
    // In Peaceful they come alone.
    if crate::rules::difficulty() == crate::rules::Difficulty::Peaceful {
        return;
    }
    let Some((pos, yaw)) = w.mobs.get(&horse).map(|h| (h.pos, h.yaw)) else {
        return;
    };
    let mut zombie = Mob::new(MobKind::Zombie, pos, &mut w.rng);
    if w.rng.below(BABY_ONE_IN) == 0 {
        zombie.age = -1;
    }
    zombie.yaw = yaw;
    zombie.head_yaw = yaw;
    super::equipment::finalize_spawn(w, &mut zombie);
    if let Some(spear) = ItemInfo::id_of("minecraft:iron_spear") {
        super::equipment::set(
            &mut zombie,
            super::equipment::MAIN_HAND,
            Stack::new(spear, 1),
        );
    }
    let id = next_entity_id();
    w.mobs.insert(id, zombie);
    super::jockeys::link(w, id, horse);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-horsemen-{}-{}",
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

    #[test]
    fn zombie_horses_spawn_under_a_zombie_with_an_iron_spear() {
        let mut w = flat_world();
        let mut babies = 0;
        for _ in 0..1000 {
            let horse = Mob::new(MobKind::ZombieHorse, [0.5, -60.0, 0.5], &mut w.rng);
            let id = super::super::jockeys::spawn_natural(&mut w, horse);
            assert_eq!(w.mobs.len(), 2);
            assert!(w.mobs[&id].age >= 0);
            let rider = w.mobs[&id].jockey.as_ref().unwrap().passengers[0];
            let z = &w.mobs[&rider];
            assert_eq!((z.kind, z.vehicle), (MobKind::Zombie, Some(id)));
            assert!(super::super::equipment::holds(
                z,
                super::super::equipment::MAIN_HAND,
                "minecraft:iron_spear"
            ));
            babies += i32::from(z.age < 0);
            w.mobs.clear();
        }
        assert!((15..110).contains(&babies), "{babies}");
    }

    #[test]
    fn in_peaceful_the_horse_comes_alone_and_nothing_else_does() {
        let mut w = flat_world();
        for cx in -8..=8 {
            for cz in -8..=8 {
                w.chunk(cx, cz);
            }
        }
        w.day_time = 18_000;
        let (out, frames) = tokio::sync::mpsc::channel(100_000);
        std::mem::forget(frames);
        let profile = crate::connection::Profile {
            name: "Alice".to_owned(),
            uuid: 11,
            properties: Vec::new(),
        };
        w.players
            .insert(1, Player::new(profile, out, [0.5, -60.0, 0.5]));
        crate::rules::set_difficulty(crate::rules::Difficulty::Peaceful);
        // The dark falls as the world ticks.
        for _ in 0..200_000 {
            w.tick_monster_spawning();
            if !w.mobs.is_empty() {
                break;
            }
        }
        assert!(!w.mobs.is_empty());
        assert!(w
            .mobs
            .values()
            .all(|m| m.kind == MobKind::ZombieHorse && m.age >= 0));
        // Near one of them, or it is too far from her to stay.
        w.mobs.retain({
            let mut first = true;
            move |_, _| std::mem::take(&mut first)
        });
        let at = w.mobs.values().next().unwrap().pos;
        w.players.get_mut(&1).unwrap().pos = at;
        let before = w.mobs.len();
        w.tick_mobs();
        assert_eq!(w.mobs.len(), before, "they stay");
    }

    #[test]
    fn they_need_grass_and_a_wild_one_goes_again() {
        let mut w = flat_world();
        let pos = BlockPos::new(1, -60, 1);
        assert!(place(&w, pos));
        w.set_block(BlockPos::new(1, -61, 1), block::STONE);
        assert!(!place(&w, pos));
        let mut horse = Mob::new(MobKind::ZombieHorse, [0.5, -60.0, 0.5], &mut w.rng);
        let (out, frames) = tokio::sync::mpsc::channel(1000);
        std::mem::forget(frames);
        let profile = crate::connection::Profile {
            name: "Alice".to_owned(),
            uuid: 11,
            properties: Vec::new(),
        };
        w.players
            .insert(1, Player::new(profile, out, [200.5, -60.0, 0.5]));
        assert!(w.despawns(&horse), "nobody anywhere near");
        horse.owner = Some(7);
        assert!(!w.despawns(&horse), "a tame one stays");
    }
}
