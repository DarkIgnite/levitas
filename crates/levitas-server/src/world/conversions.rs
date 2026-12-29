//! Mobs that turn into another kind where they stand: zombies drowning, skeletons
//! freezing.
//!
//! Behaviour follows the Minecraft Wiki (Zombie, Husk, Drowned, Skeleton, Stray):
//! - A zombie or husk (babies too, but not zombie villagers, zombified piglins or
//!   drowned) whose head is under water for 30 seconds starts converting: it shakes, and
//!   15 seconds later a zombie becomes a drowned and a husk a zombie (which may then
//!   drown in turn). Once started it cannot be stopped, even out of the water.
//! - A skeleton (not a bogged, parched or wither skeleton) inside powder snow for 7
//!   seconds starts shaking, and 15 seconds later becomes a stray.
//! - The new mob has full health and keeps its name, what it holds and wears (with their
//!   drop chances), whether it picks up loot, its age and whether it stays; it plays the
//!   conversion sound.
//! - Saved as vanilla: `InWaterTime` and `DrownedConversionTime` for zombies and husks,
//!   `StrayConversionTime` for skeletons (-1 while nothing is under way). The shaking is
//!   the zombie's "is becoming a drowned" and the skeleton's "is being converted into a
//!   stray" entity data.
//!
//! - Zombies and skeletons of every kind but the drowned (and iron golems) sink instead of
//!   floating, so that they do end up under water (`sinks`).
//!
//! The state lives in `Mob::conversion`.

use levitas_nbt::Compound;

use super::mobs::{Mob, MobKind};
use super::*;
use crate::blocks::fluid::{fluid_at, Fluid};

/// Ticks under water before a zombie starts converting, in powder snow before a
/// skeleton does, and how long the shaking lasts.
const WATER_TICKS: i32 = 600;
const SNOW_TICKS: i32 = 140;
const SHAKE_TICKS: i32 = 300;

/// Entity data: a zombie's "is becoming a drowned" (Mob ends at 15; zombies add baby
/// at 16 and an unused type at 17), a skeleton's "is being converted into a stray".
const DATA_ZOMBIE_CONVERTING: u8 = 18;
const DATA_SKELETON_CONVERTING: u8 = 16;
const SERIALIZER_BOOLEAN: i32 = 8;

/// How far along a conversion is: ticks in water (or powder snow), and ticks of
/// shaking left once it started.
#[derive(Clone, Copy, Debug)]
pub struct Conversion {
    pub soaking: i32,
    pub shaking: i32,
}

impl Default for Conversion {
    fn default() -> Self {
        Conversion {
            soaking: -1,
            shaking: -1,
        }
    }
}

/// What a mob drowns into.
fn drowns_into(kind: MobKind) -> Option<MobKind> {
    match kind {
        MobKind::Zombie => Some(MobKind::Drowned),
        MobKind::Husk => Some(MobKind::Zombie),
        _ => None,
    }
}

/// Whether it sinks in water, where other land mobs swim up.
pub(super) fn sinks(kind: MobKind) -> bool {
    (super::jockeys::zombie_kin(kind) && kind != MobKind::Drowned)
        || kind.family() == MobKind::Skeleton
        || matches!(kind, MobKind::WitherSkeleton | MobKind::IronGolem)
}

fn data_index(kind: MobKind) -> Option<u8> {
    match kind {
        MobKind::Zombie | MobKind::Husk => Some(DATA_ZOMBIE_CONVERTING),
        MobKind::Skeleton => Some(DATA_SKELETON_CONVERTING),
        _ => None,
    }
}

fn shaking_data(id: i32, index: u8, on: bool) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(index)
        .varint(SERIALIZER_BOOLEAN)
        .bool(on)
        .u8(0xFF)
}

/// The packet showing a new viewer that the mob shakes.
pub(super) fn spawn_extras(id: i32, mob: &Mob) -> Option<Writer> {
    let index = data_index(mob.kind)?;
    (mob.conversion.shaking >= 0).then(|| shaking_data(id, index, true))
}

/// Whether the block at the mob's eyes is water.
fn eyes_in_water(w: &World, mob: &Mob) -> bool {
    let eye = mob.pos[1] + mob.size().1 * 0.85;
    let at = BlockPos::new(
        mob.pos[0].floor() as i32,
        eye.floor() as i32,
        mob.pos[2].floor() as i32,
    );
    w.loaded_block_at(at)
        .and_then(fluid_at)
        .is_some_and(|f| f.fluid == Fluid::Water)
}

/// Whether some of the mob's body is inside powder snow.
fn in_powder_snow(w: &World, mob: &Mob) -> bool {
    let height = mob.size().1;
    let (x, z) = (mob.pos[0].floor() as i32, mob.pos[2].floor() as i32);
    let low = mob.pos[1].floor() as i32;
    let high = (mob.pos[1] + height - 0.01).floor() as i32;
    (low..=high).any(|y| {
        w.loaded_block_at(BlockPos::new(x, y, z))
            .is_some_and(|s| crate::blocks::name(s) == "minecraft:powder_snow")
    })
}

/// Once a tick: soaks the mob, and when it has shaken long enough, turns it.
pub(super) fn tick(w: &mut World, id: i32, mob: &mut Mob) {
    let kind = mob.kind;
    let into = match kind {
        MobKind::Skeleton => MobKind::Stray,
        k => match drowns_into(k) {
            Some(into) => into,
            None => return,
        },
    };
    if !mob.alive() {
        return;
    }
    let c = &mut mob.conversion;
    if c.shaking >= 0 {
        c.shaking -= 1;
        if c.shaking < 0 {
            convert(w, id, mob, into);
        }
        return;
    }
    let (soaked, needed) = if kind == MobKind::Skeleton {
        (in_powder_snow(w, mob), SNOW_TICKS)
    } else {
        (eyes_in_water(w, mob), WATER_TICKS)
    };
    let c = &mut mob.conversion;
    if !soaked {
        c.soaking = -1;
        return;
    }
    c.soaking = c.soaking.max(0) + 1;
    if c.soaking >= needed {
        c.soaking = -1;
        c.shaking = SHAKE_TICKS;
        if let Some(index) = data_index(kind) {
            w.send_to_viewers(mob, shaking_data(id, index, true));
        }
    }
}

/// Turns the mob into `into`, keeping what carries over; players see the new kind.
fn convert(w: &mut World, id: i32, mob: &mut Mob, into: MobKind) {
    let sound = match mob.kind {
        MobKind::Husk => "minecraft:entity.husk.converted_to_zombie",
        MobKind::Skeleton => "minecraft:entity.skeleton.converted_to_stray",
        _ => "minecraft:entity.zombie.converted_to_drowned",
    };
    mob.kind = into;
    mob.conversion = Conversion::default();
    mob.health = mob.max_health();
    mob.fire_ticks = 0;
    mob.path.clear();
    mob.target = None;
    w.send_to_viewers(mob, items::remove_entity(id));
    for p in mob.spawn_packets(id) {
        w.send_to_viewers(mob, p);
    }
    // Clients forgot who it was riding.
    if let Some(mount) = super::jockeys::mount_of(mob) {
        let riders = w
            .mobs
            .get(&mount)
            .and_then(|m| m.jockey.as_ref())
            .map(|j| j.passengers.clone());
        if let Some(riders) = riders {
            w.send_to_viewers(mob, super::jockeys::passengers_packet(mount, &riders));
        }
    } else if let Some(v) = mob.vehicle {
        let seated = w.boats.get(&v).map_or_else(
            || {
                let rider = w.carts.get(&v)?.mob?;
                Some(super::minecarts::passengers(v, Some(rider)))
            },
            |boat| Some(super::boats::passengers(v, boat)),
        );
        if let Some(packet) = seated {
            w.send_to_viewers(mob, packet);
        }
    }
    w.play_sound_at(sound, mob.pos, 1.0, 1.0, None);
}

/// Saved tags: `InWaterTime` and `DrownedConversionTime`, or `StrayConversionTime`.
pub(super) fn write_nbt(mob: &Mob, nbt: &mut Compound) {
    let c = mob.conversion;
    match mob.kind {
        MobKind::Zombie | MobKind::Husk => {
            nbt.insert("InWaterTime", c.soaking);
            nbt.insert("DrownedConversionTime", c.shaking);
        }
        MobKind::Skeleton => nbt.insert("StrayConversionTime", c.shaking),
        _ => {}
    }
}

pub(super) fn read_nbt(mob: &mut Mob, nbt: &Compound) {
    let read = |key: &str| nbt.int(key).map_or(-1, |t| (t as i32).max(-1));
    match mob.kind {
        MobKind::Zombie | MobKind::Husk => {
            mob.conversion = Conversion {
                soaking: read("InWaterTime"),
                shaking: read("DrownedConversionTime"),
            };
        }
        MobKind::Skeleton => {
            mob.conversion = Conversion {
                soaking: -1,
                shaking: read("StrayConversionTime"),
            };
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-conversions-{}-{}",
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

    fn fill(w: &mut World, name: &str, at: [i32; 3], height: i32) {
        let state = BlockInfo::by_name(name).unwrap().default_state;
        for dy in 0..height {
            w.set_block(BlockPos::new(at[0], at[1] + dy, at[2]), state);
        }
    }

    fn run(w: &mut World, id: i32, mob: &mut Mob, ticks: i32) {
        for _ in 0..ticks {
            tick(w, id, mob);
        }
    }

    #[test]
    fn zombies_drown_into_drowned_and_husks_into_zombies() {
        let mut w = flat_world();
        fill(&mut w, "minecraft:water", [0, -60, 0], 3);
        let mut z = Mob::new(MobKind::Husk, [0.5, -60.0, 0.5], &mut w.rng);
        z.name = crate::names::intern("Bob");
        z.health = 5.0;
        super::super::equipment::set(
            &mut z,
            super::super::equipment::HEAD,
            Stack::new(ItemInfo::id_of("minecraft:iron_helmet").unwrap(), 1),
        );
        let id = next_entity_id();
        run(&mut w, id, &mut z, WATER_TICKS - 1);
        assert_eq!(z.conversion.shaking, -1, "not yet");
        run(&mut w, id, &mut z, 1);
        assert_eq!(z.conversion.shaking, SHAKE_TICKS, "shaking");
        // Out of the water it still goes on.
        z.pos = [5.5, -60.0, 5.5];
        run(&mut w, id, &mut z, SHAKE_TICKS + 1);
        assert_eq!(z.kind, MobKind::Zombie);
        assert_eq!(z.health, MobKind::Zombie.max_health(), "full health");
        assert_eq!(z.name, crate::names::intern("Bob"));
        assert!(
            super::super::equipment::wears_helmet(&z),
            "keeps its helmet"
        );
        // A zombie under water goes on to a drowned.
        z.pos = [0.5, -60.0, 0.5];
        run(&mut w, id, &mut z, WATER_TICKS + SHAKE_TICKS + 1);
        assert_eq!(z.kind, MobKind::Drowned);
        // A drowned stays one.
        run(&mut w, id, &mut z, WATER_TICKS + SHAKE_TICKS + 1);
        assert_eq!(z.kind, MobKind::Drowned);
    }

    #[test]
    fn a_zombie_that_turns_in_a_boat_keeps_its_seat() {
        let mut w = flat_world();
        let (out, mut frames) = tokio::sync::mpsc::channel(1_000);
        let alice = next_entity_id();
        let profile = crate::connection::Profile {
            name: "Alice".to_owned(),
            uuid: 1,
            properties: Vec::new(),
        };
        w.players
            .insert(alice, Player::new(profile, out, [3.5, -60.0, 0.5]));
        let (id, boat_id) = (next_entity_id(), next_entity_id());
        let mut boat = super::super::boats::Boat::new(
            "minecraft:oak_boat",
            [0.5, -60.0, 0.5],
            0.0,
            &mut w.rng,
        );
        boat.mobs.push(id);
        let seated = frame(super::super::boats::passengers(boat_id, &boat));
        w.boats.insert(boat_id, boat);
        let mut z = Mob::new(MobKind::Zombie, [0.5, -60.0, 0.5], &mut w.rng);
        z.vehicle = Some(boat_id);
        z.viewers.insert(alice);
        z.conversion.shaking = 0;
        tick(&mut w, id, &mut z);
        assert_eq!(z.kind, MobKind::Drowned);
        let sent: Vec<_> = std::iter::from_fn(|| frames.try_recv().ok()).collect();
        assert!(
            sent.contains(&seated),
            "the boat's passengers are sent again"
        );
    }

    #[test]
    fn zombies_sink_and_cows_float() {
        let mut w = flat_world();
        for x in 0..3 {
            for z in 0..3 {
                fill(&mut w, "minecraft:water", [x, -60, z], 6);
            }
        }
        let mut fall = |kind| {
            let mut m = Mob::new(kind, [1.5, -56.0, 1.5], &mut w.rng);
            for _ in 0..400 {
                w.step(&mut m);
            }
            m.pos[1]
        };
        for kind in [MobKind::Zombie, MobKind::Skeleton, MobKind::IronGolem] {
            assert!((fall(kind) + 60.0).abs() < 1e-6, "{kind:?} on the bottom");
        }
        assert!(fall(MobKind::Cow) > -56.0);
    }

    #[test]
    fn leaving_the_water_before_it_starts_resets_the_count() {
        let mut w = flat_world();
        fill(&mut w, "minecraft:water", [0, -60, 0], 3);
        let mut z = Mob::new(MobKind::Zombie, [0.5, -60.0, 0.5], &mut w.rng);
        let id = next_entity_id();
        run(&mut w, id, &mut z, WATER_TICKS - 10);
        z.pos = [5.5, -60.0, 5.5];
        run(&mut w, id, &mut z, 1);
        z.pos = [0.5, -60.0, 0.5];
        run(&mut w, id, &mut z, 20);
        assert_eq!(z.conversion.shaking, -1);
        // Feet in water with the head above it do not count.
        let mut v = Mob::new(MobKind::Zombie, [0.5, -59.0, 0.5], &mut w.rng);
        fill(&mut w, "minecraft:air", [0, -58, 0], 1);
        run(&mut w, id, &mut v, WATER_TICKS + 5);
        assert_eq!(v.conversion.shaking, -1);
        // Zombie villagers never drown into anything.
        let mut zv = Mob::new(MobKind::ZombieVillager, [0.5, -60.0, 0.5], &mut w.rng);
        run(&mut w, id, &mut zv, WATER_TICKS + SHAKE_TICKS + 5);
        assert_eq!(zv.kind, MobKind::ZombieVillager);
    }

    #[test]
    fn skeletons_freeze_into_strays_in_powder_snow() {
        let mut w = flat_world();
        fill(&mut w, "minecraft:powder_snow", [0, -60, 0], 2);
        let mut s = Mob::new(MobKind::Skeleton, [0.5, -60.0, 0.5], &mut w.rng);
        let id = next_entity_id();
        run(&mut w, id, &mut s, SNOW_TICKS);
        assert_eq!(s.conversion.shaking, SHAKE_TICKS);
        assert!(spawn_extras(id, &s).is_some(), "shown shaking");
        let nbt = s.to_nbt();
        assert_eq!(nbt.int("StrayConversionTime"), Some(i64::from(SHAKE_TICKS)));
        let mut back = Mob::read(&nbt, &mut w.rng).unwrap();
        assert_eq!(back.conversion.shaking, SHAKE_TICKS, "saved");
        run(&mut w, id, &mut back, SHAKE_TICKS + 1);
        assert_eq!(back.kind, MobKind::Stray);
        assert!(
            super::super::equipment::holds(
                &back,
                super::super::equipment::MAIN_HAND,
                "minecraft:bow"
            ),
            "keeps its bow"
        );
        // Bogged do not.
        let mut b = Mob::new(MobKind::Bogged, [0.5, -60.0, 0.5], &mut w.rng);
        run(&mut w, id, &mut b, SNOW_TICKS + SHAKE_TICKS + 5);
        assert_eq!(b.kind, MobKind::Bogged);
    }
}
