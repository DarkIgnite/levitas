//! Spiders on walls.
//!
//! Behaviour follows the Minecraft Wiki (Spider): spiders and cave spiders climb up
//! any wall they walk into, treating the sides of blocks like ladders: going up while
//! they push against one, and sliding down it no faster than a ladder lets one (0.15
//! blocks a tick) without taking fall damage. While a spider clings to a wall the
//! client is told so (Spider entity data, index 16, bit 0x01 "is climbing"), which
//! keeps its own prediction on the wall too. Their paths go up walls in the way
//! ([`super::pathfinding`]).

use super::mobs::{Mob, MobKind};
use super::*;

/// Entity data: the spider's flags byte and its climbing bit.
const DATA_FLAGS: u8 = 16;
const CLIMBING: u8 = 0x01;
const SERIALIZER_BYTE: i32 = 0;
/// Fastest a mob slides down a wall it clings to, in blocks per tick.
const SLIDE: f64 = 0.15;

/// What a spider last told its viewers, kept in `Mob::kin`.
struct Clinging(bool);

fn climbing_data(id: i32, climbing: bool) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_FLAGS)
        .varint(SERIALIZER_BYTE)
        .u8(if climbing { CLIMBING } else { 0 })
        .u8(0xFF)
}

fn was_climbing(mob: &Mob) -> bool {
    mob.kin
        .as_ref()
        .and_then(|k| k.downcast_ref::<Clinging>())
        .is_some_and(|c| c.0)
}

/// After a spider moved: against a wall it clings to it, falling slowly and forgetting
/// how far it fell; viewers learn when it starts or stops climbing.
pub(super) fn after_step(w: &mut World, id: i32, mob: &mut Mob) {
    if mob.kind.family() != MobKind::Spider {
        return;
    }
    let climbing = mob.blocked;
    if climbing {
        mob.fall_distance = 0.0;
        mob.vel[1] = mob.vel[1].max(-SLIDE);
    }
    if climbing == was_climbing(mob) {
        return;
    }
    match mob.kin.as_mut().and_then(|k| k.downcast_mut::<Clinging>()) {
        Some(c) => c.0 = climbing,
        None => mob.kin = Some(Box::new(Clinging(climbing))),
    }
    w.send_to_viewers(mob, climbing_data(id, climbing));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-spiders-{}-{}",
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
        w
    }

    /// A wall across the whole way, `height` blocks high, at x = `x`.
    fn wall(w: &mut World, x: i32, height: i32) {
        for z in -8..=8 {
            for y in -60..-60 + height {
                w.set_block(BlockPos::new(x, y, z), block::STONE);
            }
        }
    }

    #[test]
    fn spider_paths_go_up_walls_others_cannot_climb() {
        let mut w = flat_world();
        wall(&mut w, 3, 5);
        let from = BlockPos::new(0, -60, 0);
        let to = BlockPos::new(3, -55, 0);
        let spider = super::super::pathfinding::PathRules::of_kind(MobKind::Spider);
        let path = w.find_path_for(from, to, 1, spider).expect("a path");
        assert_eq!(path.last(), Some(&to), "{path:?}");
        let zombie = super::super::pathfinding::PathRules::of_kind(MobKind::Zombie);
        let path = w.find_path_for(from, to, 2, zombie).unwrap_or_default();
        assert_ne!(path.last(), Some(&to), "a zombie cannot climb");
    }

    #[test]
    fn hunting_spiders_climb_a_wall_to_their_prey() {
        let mut w = flat_world();
        wall(&mut w, 3, 4);
        let (out, frames) = tokio::sync::mpsc::channel(100_000);
        std::mem::forget(frames);
        let profile = crate::connection::Profile {
            name: "Webb".to_owned(),
            uuid: 11,
            properties: Vec::new(),
        };
        let pid = next_entity_id();
        // On top of the wall, at night.
        w.players
            .insert(pid, Player::new(profile, out, [3.5, -56.0, 0.5]));
        w.day_time = 18_000;
        let id = next_entity_id();
        let mut spider = Mob::new(MobKind::Spider, [-1.5, -60.0, 0.5], &mut w.rng);
        let mut highest = spider.pos[1];
        let mut clung = false;
        for _ in 0..200 {
            w.hunt(id, &mut spider);
            w.step(&mut spider);
            after_step(&mut w, id, &mut spider);
            clung |= was_climbing(&spider);
            highest = highest.max(spider.pos[1]);
        }
        assert!(clung, "it clung to the wall");
        assert!(highest >= -56.0, "climbed only to y {highest}");
    }

    #[test]
    fn a_spider_slides_down_a_wall_without_hurting_itself() {
        let mut w = flat_world();
        wall(&mut w, 1, 12);
        let id = next_entity_id();
        let mut spider = Mob::new(MobKind::Spider, [-0.2, -50.0, 0.5], &mut w.rng);
        let health = spider.health;
        for _ in 0..200 {
            // Pushing into the wall, as a spider climbing does, but falling.
            spider.target = Some(([5.0, 0.5], 20));
            spider.blocked = false;
            w.step(&mut spider);
            if spider.vel[1] > 0.0 {
                spider.vel[1] = -0.5; // no climbing up: let it fall along the wall
            }
            after_step(&mut w, id, &mut spider);
        }
        assert!(spider.pos[1] < -59.0, "came down to {}", spider.pos[1]);
        assert_eq!(spider.health, health, "no fall damage");
    }
}
