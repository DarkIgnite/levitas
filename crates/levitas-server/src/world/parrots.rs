//! Parrots on players' shoulders, dancing parrots, and parrots imitating monsters.
//!
//! Behaviour follows the Minecraft Wiki (Parrot):
//! - A tamed parrot that has not been told to sit flies to its owner and perches on
//!   their shoulder, the left one first, when the owner stands on the ground close to
//!   it. A perched parrot stops being an entity: the player's entity data shows it on
//!   the shoulder (the parrot's variant), and the player's file saves it whole under
//!   `ShoulderEntityLeft` / `ShoulderEntityRight`, as vanilla saves it.
//! - It gets off when the player sneaks, falls about 3/4 of a block, is hurt, touches
//!   water, powder snow or lava, flies in creative mode, glides, sleeps, burns, goes
//!   spectator, or dies. Freshly off a
//!   shoulder it waits a few seconds before it perches again.
//! - Parrots within 3 blocks of a jukebox when a disc starts playing dance (the client
//!   animates it from the song it hears; the parrot stays about meanwhile), and stop
//!   when the song ends or they fly off, after an owner who leaves for example.
//! - When making their ambient sound, parrots imitate a monster within 20 blocks
//!   (`entity.parrot.imitate.*`, at a baby's higher pitch), and occasionally one that is
//!   not around at all; never on Peaceful. The wiki gives no odds for either: Levitas
//!   imitates a nearby monster on half the ambient sounds, and a random one on 1 in 100.

use levitas_nbt::{Compound, Tag};

use super::mobs::{Mob, MobKind};
use super::*;

const GAME_MODE_SPECTATOR: u8 = 3;

/// Entity data indices of the player's left and right shoulder (Optional VarInt:
/// 0 for none, otherwise 1 + the parrot's variant).
const DATA_SHOULDER_LEFT: u8 = 19;
const DATA_SHOULDER_RIGHT: u8 = 20;
const SERIALIZER_OPTIONAL_VARINT: i32 = 19;
/// Saved shoulder parrots, left and right.
pub(super) const SHOULDER_KEYS: [&str; 2] = ["ShoulderEntityLeft", "ShoulderEntityRight"];
/// Ticks after getting off a shoulder before it perches again.
const RIDE_COOLDOWN: u32 = 100;
/// How close to its owner a parrot flies to perch, and how close it must get.
const SEEK_RANGE: f64 = 8.0;
const PERCH_REACH: f64 = 1.0;
/// A fall this far takes the parrots off.
const FALL_OFF: f64 = 0.75;
/// Parrots dance this close to a playing jukebox, checked this often.
const DANCE_RANGE: f64 = 3.0;
const DANCE_CHECK_EVERY: u64 = 20;
/// A dancing parrot follows its owner once they are this far off.
const DANCE_LEAVE: f64 = 5.0;
/// How fast a parrot that stays put comes down to the ground, in blocks a tick.
const FLUTTER: f64 = 0.15;
/// Monsters within this range are imitated.
const IMITATE_RANGE: f64 = 20.0;

/// What the module keeps for a parrot, in `Mob::kin`.
#[derive(Default)]
pub struct Parrot {
    ride_cooldown: u32,
    dancing: bool,
}

fn parrot_of(mob: &Mob) -> Option<&Parrot> {
    mob.kin.as_ref().and_then(|k| k.downcast_ref::<Parrot>())
}

fn parrot_mut(mob: &mut Mob) -> &mut Parrot {
    if !mob.kin.as_ref().is_some_and(|k| k.is::<Parrot>()) {
        mob.kin = Some(Box::<Parrot>::default());
    }
    mob.kin
        .as_mut()
        .and_then(|k| k.downcast_mut::<Parrot>())
        .expect("just set")
}

/// Whether it is dancing by a jukebox.
pub(super) fn dancing(mob: &Mob) -> bool {
    parrot_of(mob).is_some_and(|p| p.dancing)
}

/// It stays where it is, sitting or dancing; if it was in the air, it flutters down.
pub(super) fn settle(w: &mut World, mob: &mut Mob) {
    mob.target = None;
    mob.fly_goal = None;
    mob.path.clear();
    if mob.vehicle.is_none() {
        mob.vel[1] = mob.vel[1].max(-FLUTTER);
        w.step(mob);
    }
    mob.fall_distance = 0.0;
}

/// The parrot's own turn before following its owner: it dances by a playing jukebox,
/// and flies to its owner's shoulder. Returns whether it is busy with that.
pub(super) fn tick(w: &mut World, id: i32, mob: &mut Mob) -> bool {
    let check = (w.tick + u64::from(id.unsigned_abs())).is_multiple_of(DANCE_CHECK_EVERY);
    let was_dancing = dancing(mob);
    let dance = check.then(|| jukebox_playing_near(w, mob.pos, !was_dancing));
    let p = parrot_mut(mob);
    p.ride_cooldown = p.ride_cooldown.saturating_sub(1);
    if let Some(dance) = dance {
        p.dancing = dance;
    }
    let cooldown = p.ride_cooldown;
    // It dances on where it is, unless its owner has gone off.
    let left_behind = !mob.sitting
        && w.players
            .values()
            .any(|p| Some(p.profile.uuid) == mob.owner && distance(p.pos, mob.pos) > DANCE_LEAVE);
    if left_behind {
        parrot_mut(mob).dancing = false;
    }
    if dancing(mob) {
        settle(w, mob);
        return true;
    }
    if mob.sitting || cooldown > 0 {
        return false;
    }
    let Some(owner) = mob.owner else {
        return false;
    };
    let shoulder = w
        .players
        .values()
        .find(|p| p.profile.uuid == owner)
        .filter(|p| may_perch(w, p) && distance(p.pos, mob.pos) <= SEEK_RANGE)
        .map(|p| [p.pos[0], p.pos[1] + 1.4, p.pos[2]]);
    match shoulder {
        Some(at) => {
            mob.target = None;
            mob.fly_goal = Some(at);
            true
        }
        None => false,
    }
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

/// Whether a jukebox close by plays a disc (`fresh`: one that only just went in).
fn jukebox_playing_near(w: &World, at: [f64; 3], fresh: bool) -> bool {
    let r = DANCE_RANGE as i32;
    let (x, y, z) = (
        at[0].floor() as i32,
        at[1].floor() as i32,
        at[2].floor() as i32,
    );
    for dx in -r..=r {
        for dy in -r..=r {
            for dz in -r..=r {
                let pos = BlockPos::new(x + dx, y + dy, z + dz);
                if let Some(BlockEntity::Jukebox(j)) = w.block_entities.get(&pos) {
                    let centre = [
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ];
                    let plays = if fresh {
                        j.just_started(DANCE_CHECK_EVERY + 10)
                    } else {
                        j.signal() > 0
                    };
                    if plays && distance(centre, at) <= DANCE_RANGE + 0.5 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Whether the player is in a state to take a parrot onto a free shoulder.
fn may_perch(w: &World, p: &Player) -> bool {
    p.shoulders.iter().any(Option::is_none) && !falls_off(w, p) && p.on_ground
}

/// Whether parrots on the player's shoulders get off.
fn falls_off(w: &World, p: &Player) -> bool {
    !p.alive
        || p.sneaking
        || p.hurt_ticks > 0
        || p.fall_distance > FALL_OFF
        || p.gliding
        || (p.flying && !p.survival())
        || p.sleeping.is_some()
        || p.mode == GAME_MODE_SPECTATOR
        || (p.survival() && p.fire_ticks > 0)
        || w.in_water(p.pos)
        || w.loaded_state(BlockPos::new(
            p.pos[0].floor() as i32,
            p.pos[1].floor() as i32,
            p.pos[2].floor() as i32,
        ))
        .is_some_and(|s| {
            let name = crate::blocks::name(s);
            name == "minecraft:powder_snow"
                || (p.survival() && matches!(name, "minecraft:lava" | "minecraft:fire"))
        })
}

/// The value of a shoulder's entity data: 0 for none, 1 + the parrot's variant.
fn shoulder_value(saved: Option<&Compound>) -> i32 {
    saved.map_or(0, |nbt| {
        1 + nbt.int("Variant").unwrap_or(0).clamp(0, 4) as i32
    })
}

/// Appends the player's shoulders to their entity data (before its end marker).
pub(super) fn write_shoulders(packet: Writer, p: &Player) -> Writer {
    packet
        .u8(DATA_SHOULDER_LEFT)
        .varint(SERIALIZER_OPTIONAL_VARINT)
        .varint(shoulder_value(p.shoulders[0].as_ref()))
        .u8(DATA_SHOULDER_RIGHT)
        .varint(SERIALIZER_OPTIONAL_VARINT)
        .varint(shoulder_value(p.shoulders[1].as_ref()))
}

fn shoulders_packet(id: i32, p: &Player) -> Writer {
    write_shoulders(Writer::packet(clientbound::SET_ENTITY_DATA).varint(id), p).u8(0xFF)
}

/// Saves the parrots on the player's shoulders.
pub(super) fn write_nbt(p: &Player, nbt: &mut Compound) {
    for (key, saved) in SHOULDER_KEYS.into_iter().zip(&p.shoulders) {
        if let Some(saved) = saved {
            nbt.insert(key, saved.clone());
        }
    }
}

pub(super) fn read_nbt(p: &mut Player, nbt: &Compound) {
    for (key, slot) in SHOULDER_KEYS.into_iter().zip(&mut p.shoulders) {
        *slot = nbt
            .compound(key)
            .filter(|c| c.str("id") == Some("minecraft:parrot"))
            .cloned();
    }
}

/// Each tick: parrots get off shoulders, and tamed parrots close to their owner get on.
pub(super) fn tick_world(w: &mut World) {
    let riders: Vec<i32> = w
        .players
        .iter()
        .filter(|(_, p)| p.shoulders.iter().any(Option::is_some) && falls_off(w, p))
        .map(|(&id, _)| id)
        .collect();
    for id in riders {
        release(w, id);
    }
    // At most one parrot gets on in a tick.
    let perch = w
        .mobs
        .of([MobKind::Parrot])
        .filter(|(_, m)| {
            m.kind == MobKind::Parrot
                && m.alive()
                && !m.sitting
                && m.owner.is_some()
                && m.leash.is_none()
                && parrot_of(m).is_none_or(|p| p.ride_cooldown == 0)
        })
        .find_map(|(&mid, m)| {
            let (&pid, _) = w.players.iter().find(|(_, p)| {
                Some(p.profile.uuid) == m.owner
                    && may_perch(w, p)
                    && (m.pos[0] - p.pos[0]).hypot(m.pos[2] - p.pos[2]) <= PERCH_REACH
                    && (p.pos[1] - 0.5..=p.pos[1] + 2.5).contains(&m.pos[1])
            })?;
            Some((mid, pid))
        });
    if let Some((mid, pid)) = perch {
        perch_on(w, mid, pid);
    }
}

/// The parrot `mid` gets onto a free shoulder of player `pid`, the left one first.
fn perch_on(w: &mut World, mid: i32, pid: i32) {
    let Some(side) = w
        .players
        .get(&pid)
        .and_then(|p| p.shoulders.iter().position(Option::is_none))
    else {
        return;
    };
    let Some(mob) = w.mobs.remove(&mid) else {
        return;
    };
    w.send_to_viewers(&mob, items::remove_entity(mid));
    let mut saved = mob.to_nbt();
    // A perched parrot is no longer on a lead or in a vehicle.
    saved.remove("leash");
    let p = w.players.get_mut(&pid).expect("checked");
    p.shoulders[side] = Some(saved);
    let packet = shoulders_packet(pid, p);
    w.broadcast(packet, None);
}

/// The parrots on player `id`'s shoulders get off, beside them.
pub(super) fn release(w: &mut World, id: i32) {
    let Some(p) = w.players.get_mut(&id) else {
        return;
    };
    let saved = std::mem::take(&mut p.shoulders);
    let (pos, yaw) = (p.pos, f64::from(p.yaw).to_radians());
    let packet = shoulders_packet(id, p);
    for (side, nbt) in saved.into_iter().enumerate() {
        let Some(mut nbt) = nbt else {
            continue;
        };
        // Beside the shoulder it sat on: left is -x when facing +z.
        let side = if side == 0 { 0.4 } else { -0.4 };
        let at = [
            pos[0] + yaw.cos() * side,
            pos[1] + 1.4,
            pos[2] + yaw.sin() * side,
        ];
        nbt.insert(
            "Pos",
            at.iter().map(|&v| Tag::Double(v)).collect::<Vec<_>>(),
        );
        let Some(mut mob) = Mob::read(&nbt, &mut w.rng) else {
            continue;
        };
        mob.sitting = false;
        mob.fly_goal = None;
        parrot_mut(&mut mob).ride_cooldown = RIDE_COOLDOWN;
        w.mobs.insert(next_entity_id(), mob);
    }
    w.broadcast(packet, None);
}

/// The monsters parrots imitate (each has an `entity.parrot.imitate.*` sound).
const IMITATED: &[MobKind] = &[
    MobKind::Blaze,
    MobKind::Bogged,
    MobKind::Breeze,
    MobKind::CamelHusk,
    MobKind::CaveSpider,
    MobKind::Creaking,
    MobKind::Creeper,
    MobKind::Drowned,
    MobKind::ElderGuardian,
    MobKind::Endermite,
    MobKind::Evoker,
    MobKind::Ghast,
    MobKind::Guardian,
    MobKind::Hoglin,
    MobKind::Husk,
    MobKind::Illusioner,
    MobKind::MagmaCube,
    MobKind::Parched,
    MobKind::Phantom,
    MobKind::Piglin,
    MobKind::PiglinBrute,
    MobKind::Pillager,
    MobKind::Ravager,
    MobKind::Shulker,
    MobKind::Silverfish,
    MobKind::Skeleton,
    MobKind::Slime,
    MobKind::Spider,
    MobKind::Stray,
    MobKind::Vex,
    MobKind::Vindicator,
    MobKind::Warden,
    MobKind::Witch,
    MobKind::Wither,
    MobKind::WitherSkeleton,
    MobKind::Zoglin,
    MobKind::Zombie,
    MobKind::ZombieHorse,
    MobKind::ZombieNautilus,
    MobKind::ZombieVillager,
];

/// The imitation sound of `kind`. Cave spiders sound like spiders.
fn imitation(kind: MobKind) -> Option<String> {
    let kind = if kind == MobKind::CaveSpider {
        MobKind::Spider
    } else {
        kind
    };
    IMITATED.contains(&kind).then(|| {
        let name = kind.name().trim_start_matches("minecraft:");
        format!("minecraft:entity.parrot.imitate.{name}")
    })
}

/// The ambient sound of a parrot: an imitation if it makes one (and plays it).
/// Returns whether it did.
pub(super) fn imitate(w: &mut World, mob: &Mob) -> bool {
    if mob.kind != MobKind::Parrot
        || crate::rules::difficulty() == crate::rules::Difficulty::Peaceful
    {
        return false;
    }
    let near = w
        .mobs
        .near(mob.pos, IMITATE_RANGE)
        .map(|(_, m)| m)
        .filter(|m| m.alive() && distance(m.pos, mob.pos) <= IMITATE_RANGE)
        .filter_map(|m| imitation(m.kind))
        .next();
    let sound = match near {
        Some(sound) if w.rng.below(2) == 0 => sound,
        _ if w.rng.below(100) == 0 => {
            // Any of them, the ender dragon (which is not a mob here) included.
            let pick = w.rng.below(IMITATED.len() as u32 + 1) as usize;
            match IMITATED.get(pick) {
                Some(&kind) => imitation(kind).unwrap_or_default(),
                None => "minecraft:entity.parrot.imitate.ender_dragon".to_owned(),
            }
        }
        _ => return false,
    };
    // A baby's pitch: about 1.7, give or take a fifth.
    let pitch = 1.7 * (0.8 + w.rng.f64() as f32 * 0.4);
    w.play_sound_at(&sound, mob.pos, 1.0, pitch, None);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    fn world_with_player() -> (World, i32) {
        let dir = std::env::temp_dir().join(format!(
            "levitas-parrots-{}-{}",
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
        let (out, frames) = tokio::sync::mpsc::channel(100_000);
        std::mem::forget(frames);
        let alice = next_entity_id();
        let profile = Profile {
            name: "Alice".to_owned(),
            uuid: 11,
            properties: Vec::new(),
        };
        let mut p = Player::new(profile, out, [5.5, -60.0, 5.5]);
        p.on_ground = true;
        w.players.insert(alice, p);
        (w, alice)
    }

    /// Alice's parrot of variant 3, at `at`.
    fn add_parrot(w: &mut World, at: [f64; 3]) -> i32 {
        let id = next_entity_id();
        let mut mob = Mob::new(MobKind::Parrot, at, &mut w.rng);
        mob.owner = Some(11);
        mob.variant = 3;
        w.mobs.insert(id, mob);
        id
    }

    fn parrots(w: &World) -> usize {
        w.mobs
            .values()
            .filter(|m| m.kind == MobKind::Parrot)
            .count()
    }

    #[test]
    fn a_tamed_parrot_flies_onto_its_owners_shoulder_unless_sitting() {
        let (mut w, alice) = world_with_player();
        let id = add_parrot(&mut w, [9.5, -59.0, 5.5]);
        w.mobs.get_mut(&id).unwrap().sitting = true;
        for _ in 0..100 {
            w.tick += 1;
            w.tick_mobs();
            tick_world(&mut w);
        }
        assert_eq!(parrots(&w), 1, "told to sit");
        w.mobs.get_mut(&id).unwrap().sitting = false;
        for _ in 0..400 {
            w.tick += 1;
            w.tick_mobs();
            tick_world(&mut w);
        }
        assert_eq!(parrots(&w), 0);
        let p = &w.players[&alice];
        assert_eq!(shoulder_value(p.shoulders[0].as_ref()), 4, "on the left");
        assert_eq!(shoulder_value(p.shoulders[1].as_ref()), 0);
    }

    #[test]
    fn parrots_get_off_when_the_player_sneaks_swims_flies_or_is_hurt() {
        let (mut w, alice) = world_with_player();
        let water = BlockInfo::by_name("minecraft:water").unwrap().default_state;
        let feet = BlockPos::new(5, -60, 5);
        type Change = fn(&mut World, i32, bool);
        let changes: [Change; 5] = [
            |w, id, on| w.players.get_mut(&id).unwrap().sneaking = on,
            |w, id, on| w.players.get_mut(&id).unwrap().hurt_ticks = u32::from(on) * 10,
            |w, id, on| w.players.get_mut(&id).unwrap().fall_distance = f64::from(u8::from(on)),
            |w, id, on| {
                let p = w.players.get_mut(&id).unwrap();
                (p.mode, p.flying) = (u8::from(on), on);
            },
            |_, _, _| {},
        ];
        for (i, change) in changes.into_iter().enumerate() {
            // Two of them: one on each shoulder, and a third stays off.
            for _ in 0..3 {
                add_parrot(&mut w, [5.5, -59.0, 5.5]);
            }
            for _ in 0..3 {
                tick_world(&mut w);
            }
            assert!(w.players[&alice].shoulders.iter().all(Option::is_some));
            assert_eq!(parrots(&w), 1);
            change(&mut w, alice, true);
            if i == 4 {
                w.set_block(feet, water);
            }
            tick_world(&mut w);
            assert!(
                w.players[&alice].shoulders.iter().all(Option::is_none),
                "{i}"
            );
            assert_eq!(parrots(&w), 3);
            change(&mut w, alice, false);
            // The two that got off wait a while; the same birds, still hers.
            let waiting = w
                .mobs
                .values()
                .filter(|m| m.kind == MobKind::Parrot)
                .filter(|m| parrot_of(m).is_some_and(|p| p.ride_cooldown > 0))
                .inspect(|m| assert_eq!((m.owner, m.variant), (Some(11), 3)))
                .count();
            assert_eq!(waiting, 2);
            w.mobs.clear();
        }
    }

    #[test]
    fn shoulder_parrots_are_saved_with_the_player() {
        let (mut w, alice) = world_with_player();
        add_parrot(&mut w, [5.5, -59.0, 5.5]);
        tick_world(&mut w);
        let saved = w.players[&alice].to_nbt();
        let left = saved.compound("ShoulderEntityLeft").unwrap();
        assert_eq!(left.str("id"), Some("minecraft:parrot"));
        assert_eq!(left.int("Variant"), Some(3));
        assert!(saved.compound("ShoulderEntityRight").is_none());
        let p = w.players.get_mut(&alice).unwrap();
        p.shoulders = [None, None];
        p.load_nbt(&saved);
        assert_eq!(shoulder_value(p.shoulders[0].as_ref()), 4);
        // Once it is off, it is not saved again.
        release(&mut w, alice);
        let saved = w.players[&alice].to_nbt();
        assert!(saved.compound("ShoulderEntityLeft").is_none());
    }

    #[test]
    fn parrots_dance_when_a_disc_starts_close_by() {
        let (mut w, alice) = world_with_player();
        let at = BlockPos::new(1, -60, 1);
        let jukebox = BlockInfo::by_name("minecraft:jukebox")
            .unwrap()
            .default_state;
        w.set_block(at, jukebox);
        w.players.get_mut(&alice).unwrap().inventory.slots[36] =
            Stack::new(ItemInfo::id_of("minecraft:music_disc_cat").unwrap(), 1);
        let mut near = Mob::new(MobKind::Parrot, [2.5, -60.0, 1.5], &mut w.rng);
        let mut far = Mob::new(MobKind::Parrot, [9.5, -60.0, 1.5], &mut w.rng);
        assert!(w.use_jukebox(alice, 36, at, jukebox));
        let dances = |w: &mut World, mob: &mut Mob, ticks: u32| {
            for _ in 0..ticks {
                w.tick += 1;
                w.tick_jukeboxes();
                tick(w, 1, mob);
            }
            parrot_of(mob).is_some_and(|p| p.dancing)
        };
        assert!(dances(&mut w, &mut near, 20));
        assert!(!dances(&mut w, &mut far, 20));
        assert!(dances(&mut w, &mut near, 100), "still at it");
        // One that comes along later does not join in.
        far.pos = near.pos;
        assert!(!dances(&mut w, &mut far, 40));
        let state = w.block(at);
        w.use_jukebox(alice, 36, at, state);
        assert!(!dances(&mut w, &mut near, 20), "the music stopped");
    }

    #[test]
    fn dancing_and_sitting_parrots_stay_where_they_are() {
        let (mut w, alice) = world_with_player();
        let at = BlockPos::new(1, -60, 1);
        let jukebox = BlockInfo::by_name("minecraft:jukebox")
            .unwrap()
            .default_state;
        w.set_block(at, jukebox);
        w.players.get_mut(&alice).unwrap().inventory.slots[36] =
            Stack::new(ItemInfo::id_of("minecraft:music_disc_cat").unwrap(), 1);
        // One on the ground and one in the air; one far off, told to sit.
        let dancers = [[2.5, -60.0, 1.5], [1.5, -58.5, 2.5]].map(|at| {
            let id = add_parrot(&mut w, at);
            let mob = w.mobs.get_mut(&id).unwrap();
            mob.owner = None;
            parrot_mut(mob).dancing = true;
            id
        });
        let sitter = add_parrot(&mut w, [9.5, -58.0, 9.5]);
        w.mobs.get_mut(&sitter).unwrap().sitting = true;
        assert!(w.use_jukebox(alice, 36, at, jukebox));
        let run = |w: &mut World, ticks: u32| {
            for _ in 0..ticks {
                w.tick += 1;
                w.tick_jukeboxes();
                w.tick_mobs();
            }
        };
        run(&mut w, 60);
        let all = [dancers[0], dancers[1], sitter];
        let before = all.map(|id| w.mobs[&id].pos);
        assert_eq!(before[0], [2.5, -60.0, 1.5]);
        assert_eq!(before[1], [1.5, -60.0, 2.5], "came down");
        assert_eq!(before[2], [9.5, -60.0, 9.5], "came down");
        run(&mut w, 200);
        assert_eq!(all.map(|id| w.mobs[&id].pos), before);
        assert!(dancers.iter().all(|id| dancing(&w.mobs[id])));
        // One whose owner leaves flies after them.
        w.mobs.get_mut(&dancers[0]).unwrap().owner = Some(11);
        w.players.get_mut(&alice).unwrap().pos = [12.5, -60.0, 1.5];
        run(&mut w, 40);
        assert!(!dancing(&w.mobs[&dancers[0]]));
        assert_ne!(w.mobs[&dancers[0]].pos, before[0]);
    }

    #[test]
    fn parrots_imitate_monsters_close_by() {
        let (mut w, _) = world_with_player();
        let parrot = Mob::new(MobKind::Parrot, [5.5, -60.0, 5.5], &mut w.rng);
        let tries = 1000;
        let alone = (0..tries).filter(|_| imitate(&mut w, &parrot)).count();
        assert!(alone < 50, "now and then: {alone}");
        let zombie = Mob::new(MobKind::Zombie, [15.5, -60.0, 5.5], &mut w.rng);
        w.mobs.insert(next_entity_id(), zombie);
        let near = (0..tries).filter(|_| imitate(&mut w, &parrot)).count();
        assert!((400..620).contains(&near), "{near}");
        let sheep = Mob::new(MobKind::Sheep, [5.5, -60.0, 5.5], &mut w.rng);
        assert!(!imitate(&mut w, &sheep));
        // Every imitation is a sound the client knows.
        for &kind in IMITATED {
            let sound = imitation(kind).unwrap();
            assert!(levitas_registry::sound_id(&sound).is_some(), "{sound}");
        }
    }
}
