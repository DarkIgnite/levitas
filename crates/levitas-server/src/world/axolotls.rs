//! Axolotls in a fight: playing dead, helping players, and the mobs that hunt them.
//!
//! Behaviour follows the Minecraft Wiki (Axolotl, Regeneration, Drowned, Guardian):
//! - In water they attack drowned and guardians first, then fish, squid and tadpoles,
//!   for 2 damage a bite. After killing one that is not hostile they leave such prey
//!   alone for two minutes.
//! - Hurt under water, an axolotl plays dead one time in three, if besides a random
//!   number from 0 to 2 is below the damage or it had less than half its health: it
//!   sinks to the ground for 200 ticks with Regeneration I (which mends 4). Hostile mobs
//!   ignore it meanwhile. Out of water it does not play dead.
//! - A player who kills a mob axolotls are fighting is freed of Mining Fatigue and gets
//!   100 more ticks of Regeneration I for each of them, up to 2400 in all.
//! - Drowned and guardians attack axolotls that are not playing dead.

use levitas_registry::{mob_effect, Effect};

use super::mobs::{yaw_towards, Mob, MobKind};
use super::monsters::guardian_beam;
use super::*;

const DATA_VARIANT: u8 = 18;
const DATA_PLAYING_DEAD: u8 = 19;
const SERIALIZER_INT: i32 = 1;
const SERIALIZER_BOOL: i32 = 8;

/// Ticks it plays dead, with Regeneration as long.
const PLAY_DEAD_TICKS: u32 = 200;
/// How fast it sinks meanwhile, in blocks a tick.
const SINK: f64 = 0.05;
const BITE: f32 = 2.0;
const REACH: f64 = 1.5;
const ATTACK_COOLDOWN: u32 = 20;
const HUNT_RANGE: f64 = 8.0;
/// Ticks without hunting after killing prey that is not hostile.
const HUNT_COOLDOWN: u32 = 2400;
/// Regeneration for a player: ticks for each axolotl, and the most of it.
const HELP_TICKS: i32 = 100;
const HELP_MAX: i32 = 2400;
/// How far drowned notice axolotls, and how far a guardian's beam reaches.
const DROWNED_RANGE: f64 = 8.0;
const BEAM_RANGE: f64 = 16.0;
/// How often they look for one (spread over the ticks by entity ID).
const NOTICE_EVERY: u64 = 20;

/// What the module keeps for an axolotl, in `Mob::kin`.
#[derive(Default)]
struct Axolotl {
    /// Ticks left of playing dead.
    playing_dead: u32,
    hunt_cooldown: u32,
}

fn state(mob: &mut Mob) -> &mut Axolotl {
    if !mob.kin.as_ref().is_some_and(|k| k.is::<Axolotl>()) {
        mob.kin = Some(Box::<Axolotl>::default());
    }
    mob.kin
        .as_mut()
        .and_then(|k| k.downcast_mut::<Axolotl>())
        .expect("just set")
}

/// Whether the axolotl is playing dead.
pub(super) fn playing_dead(mob: &Mob) -> bool {
    mob.kin
        .as_ref()
        .and_then(|k| k.downcast_ref::<Axolotl>())
        .is_some_and(|a| a.playing_dead > 0)
}

/// Its colour, and whether it plays dead.
pub(super) fn data(id: i32, mob: &Mob) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_VARIANT)
        .varint(SERIALIZER_INT)
        .varint(i32::from(mob.variant))
        .u8(DATA_PLAYING_DEAD)
        .varint(SERIALIZER_BOOL)
        .bool(playing_dead(mob))
        .u8(0xFF)
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

/// Mobs axolotls always attack (the tag `axolotl_always_hostiles`).
fn hostile(kind: MobKind) -> bool {
    matches!(
        kind,
        MobKind::Drowned | MobKind::Guardian | MobKind::ElderGuardian
    )
}

/// Mobs axolotls hunt now and then (the tag `axolotl_hunt_targets`).
fn hunted(kind: MobKind) -> bool {
    matches!(
        kind,
        MobKind::TropicalFish
            | MobKind::Pufferfish
            | MobKind::Salmon
            | MobKind::Cod
            | MobKind::Squid
            | MobKind::GlowSquid
            | MobKind::Tadpole
    )
}

/// An axolotl's turn in the water. Returns whether it is busy.
pub(super) fn tick(w: &mut World, id: i32, mob: &mut Mob) -> bool {
    if !w.in_water(mob.pos) {
        mob.prey = None;
        if playing_dead(mob) {
            state(mob).playing_dead = 0;
            w.send_to_viewers(mob, data(id, mob));
        }
        return false;
    }
    mob.attack_cooldown = mob.attack_cooldown.saturating_sub(1);
    let s = state(mob);
    s.hunt_cooldown = s.hunt_cooldown.saturating_sub(1);
    let may_hunt = s.hunt_cooldown == 0;
    if s.playing_dead > 0 {
        s.playing_dead -= 1;
        let over = s.playing_dead == 0;
        mob.prey = None;
        mob.fly_goal = None;
        mob.panic = 0;
        let (width, height) = mob.size();
        mob.pos[1] += w.clip_move(mob.pos, width / 2.0, height, 1, -SINK);
        if over {
            w.send_to_viewers(mob, data(id, mob));
        }
        return true;
    }
    let prey = w
        .mobs
        .near(mob.pos, HUNT_RANGE)
        .filter(|(_, m)| {
            m.alive()
                && (hostile(m.kind) || (may_hunt && hunted(m.kind)))
                && distance(m.pos, mob.pos) <= HUNT_RANGE
        })
        .map(|(&mid, m)| (mid, m.pos, hostile(m.kind)))
        .min_by(|a, b| {
            (b.2.cmp(&a.2)).then(distance(a.1, mob.pos).total_cmp(&distance(b.1, mob.pos)))
        });
    mob.prey = prey.map(|(mid, ..)| mid);
    let Some((mid, at, is_hostile)) = prey else {
        return false;
    };
    mob.fly_goal = Some(at);
    if distance(at, mob.pos) <= REACH && mob.attack_cooldown == 0 {
        mob.attack_cooldown = ATTACK_COOLDOWN;
        w.play_sound_at("minecraft:entity.axolotl.attack", mob.pos, 1.0, 1.0, None);
        w.hit_mob(mid, BITE, None, [0.0, 0.0], "minecraft:mob_attack");
        if !is_hostile && w.mobs.get(&mid).is_none_or(|m| !m.alive()) {
            state(mob).hunt_cooldown = HUNT_COOLDOWN;
        }
    }
    true
}

/// It is about to take `damage`: under water it may play dead.
pub(super) fn about_to_be_hurt(w: &mut World, id: i32, mob: &mut Mob, damage: f32) {
    // A blow that kills, or one still shrugged off after the last, does nothing.
    if damage <= 0.0
        || damage >= mob.health
        || mob.hurt_ticks > 0
        || !mob.alive()
        || playing_dead(mob)
        || !w.in_water(mob.pos)
        || w.rng.below(3) != 0
    {
        return;
    }
    if (w.rng.below(3) as f32) < damage || mob.health < mob.max_health() / 2.0 {
        state(mob).playing_dead = PLAY_DEAD_TICKS;
        mob.prey = None;
        super::foxes::give(
            w,
            id,
            mob,
            mob_effect::REGENERATION,
            0,
            PLAY_DEAD_TICKS as i32,
        );
        w.send_to_viewers(mob, data(id, mob));
    }
}

/// Player `player` killed mob `target`: the axolotls fighting it thank them.
pub(super) fn helped(w: &mut World, player: i32, target: i32) {
    let helpers = w
        .mobs
        .of([MobKind::Axolotl])
        .map(|(_, m)| m)
        .filter(|m| m.kind == MobKind::Axolotl && m.alive() && m.prey == Some(target))
        .count() as i32;
    if helpers == 0 {
        return;
    }
    w.remove_effect(player, mob_effect::MINING_FATIGUE);
    let left = w
        .players
        .get(&player)
        .and_then(|p| p.effect(mob_effect::REGENERATION))
        .filter(|e| e.amplifier == 0)
        .map_or(0, |e| e.duration.max(0));
    w.add_effect(
        player,
        Effect {
            id: mob_effect::REGENERATION,
            duration: (left + helpers * HELP_TICKS).min(HELP_MAX),
            amplifier: 0,
        },
    );
    w.advance(
        player,
        super::advancements::Trigger::EffectFrom(MobKind::Axolotl.entity_type()),
    );
}

/// A drowned's or guardian's turn against an axolotl closer than the player it hunts.
/// Returns whether it is busy with one.
pub(super) fn hunted_by(w: &mut World, id: i32, mob: &mut Mob) -> bool {
    if !hostile(mob.kind) {
        return false;
    }
    let guardian = mob.kind != MobKind::Drowned;
    let range = if guardian { BEAM_RANGE } else { DROWNED_RANGE };
    let eye = [mob.pos[0], mob.pos[1] + mob.size().1 * 0.5, mob.pos[2]];
    let player_at = mob
        .hunting
        .and_then(|p| w.players.get(&p))
        .map_or(f64::INFINITY, |p| distance(p.pos, mob.pos));
    // Where an axolotl worth attacking is, and how far off.
    let fair = |mid: i32, m: &Mob| {
        let d = distance(m.pos, mob.pos);
        (m.kind == MobKind::Axolotl && d <= range && d < player_at && m.alive() && !playing_dead(m))
            .then_some((mid, m.pos, d))
    };
    // It keeps to the one it has, and looks for another only now and then.
    let mut found = mob
        .prey
        .and_then(|mid| w.mobs.get(&mid).and_then(|m| fair(mid, m)));
    if found.is_none() && (w.tick + u64::from(id.unsigned_abs())).is_multiple_of(NOTICE_EVERY) {
        found = w
            .mobs
            .of([MobKind::Axolotl])
            .filter_map(|(&mid, m)| fair(mid, m))
            .min_by(|a, b| a.2.total_cmp(&b.2));
    }
    let found =
        found.filter(|&(_, at, _)| !guardian || w.line_of_sight(eye, [at[0], at[1] + 0.2, at[2]]));
    let before = mob
        .prey
        .filter(|p| w.mobs.get(p).is_none_or(|m| m.kind == MobKind::Axolotl));
    let now = found.map(|(mid, ..)| mid);
    if guardian && before != now {
        // The beam lets go, and starts charging anew.
        if mob.charge > 0 {
            w.send_to_viewers(mob, guardian_beam(id, 0));
        }
        mob.charge = 0;
    }
    if before.is_some() || now.is_some() {
        mob.prey = now;
    }
    let Some((mid, at, d)) = found else {
        return false;
    };
    mob.head_yaw = yaw_towards(mob.pos, at);
    let away = [at[0] - mob.pos[0], at[2] - mob.pos[2]].map(|v| v / d.max(1e-6));
    if guardian {
        mob.target = None;
        mob.path.clear();
        if mob.charge == 0 {
            w.send_to_viewers(mob, guardian_beam(id, mid));
        }
        mob.charge += 1;
        let elder = mob.kind == MobKind::ElderGuardian;
        if mob.charge >= if elder { 60 } else { 80 } {
            mob.charge = 0;
            w.send_to_viewers(mob, guardian_beam(id, 0));
            let damage = if elder { 8.0 } else { 6.0 };
            w.hit_mob(mid, damage, None, away, "minecraft:mob_attack");
        }
        return true;
    }
    let goal = BlockPos::new(
        at[0].floor() as i32,
        (at[1] + 0.01).floor() as i32,
        at[2].floor() as i32,
    );
    w.follow_path(mob, goal);
    if d <= REACH && mob.attack_cooldown == 0 {
        mob.attack_cooldown = ATTACK_COOLDOWN;
        w.send_to_viewers(mob, super::swing(id, 0));
        w.hit_mob(mid, mob.attack_damage(), None, away, "minecraft:mob_attack");
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    /// A flat world with a pool of water, 11 blocks square and 4 deep, and a player.
    fn world_with_pool() -> (World, i32) {
        let dir = std::env::temp_dir().join(format!(
            "levitas-axolotls-{}-{}",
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
        let water = BlockInfo::by_name("minecraft:water").unwrap().default_state;
        for x in 0..=10 {
            for z in 0..=10 {
                for y in -60..=-57 {
                    w.set_block(BlockPos::new(x, y, z), water);
                }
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
            .insert(alice, Player::new(profile, out, [20.5, -60.0, 20.5]));
        (w, alice)
    }

    fn add(w: &mut World, kind: MobKind, at: [f64; 3]) -> i32 {
        let id = next_entity_id();
        let mob = Mob::new(kind, at, &mut w.rng);
        w.mobs.insert(id, mob);
        id
    }

    #[test]
    fn a_hurt_axolotl_plays_dead_one_time_in_three_and_mends() {
        let (mut w, _) = world_with_pool();
        let id = next_entity_id();
        let mut dead = 0;
        for _ in 0..600 {
            let mut mob = Mob::new(MobKind::Axolotl, [5.5, -59.0, 5.5], &mut w.rng);
            about_to_be_hurt(&mut w, id, &mut mob, 3.0);
            dead += i32::from(playing_dead(&mob));
        }
        assert!((130..270).contains(&dead), "{dead} of 600");
        // Not on land.
        for _ in 0..100 {
            let mut mob = Mob::new(MobKind::Axolotl, [-3.5, -60.0, 5.5], &mut w.rng);
            about_to_be_hurt(&mut w, id, &mut mob, 3.0);
            assert!(!playing_dead(&mob));
        }
        // Through the real hit, then the real ticks: it sinks, mends 4 and swims on.
        let id = loop {
            let id = add(&mut w, MobKind::Axolotl, [5.5, -58.0, 5.5]);
            w.hit_mob(id, 6.0, None, [0.0, 0.0], "minecraft:mob_attack");
            if playing_dead(&w.mobs[&id]) {
                break id;
            }
            w.mobs.remove(&id);
        };
        let hurt = w.mobs[&id].health;
        for _ in 0..100 {
            w.tick += 1;
            w.tick_mobs();
        }
        assert!(playing_dead(&w.mobs[&id]));
        assert!((w.mobs[&id].pos[1] + 60.0).abs() < 0.01, "on the ground");
        for _ in 0..100 {
            w.tick += 1;
            w.tick_mobs();
        }
        assert!(!playing_dead(&w.mobs[&id]), "over");
        let mended = w.mobs[&id].health - hurt;
        assert!((3.0..=4.0).contains(&mended), "{mended}");
    }

    #[test]
    fn axolotls_reward_the_player_who_kills_what_they_fight() {
        let (mut w, alice) = world_with_pool();
        let drowned = add(&mut w, MobKind::Drowned, [5.5, -60.0, 5.5]);
        let cod = add(&mut w, MobKind::Cod, [6.5, -59.0, 5.5]);
        for x in [4.5, 6.5] {
            let id = add(&mut w, MobKind::Axolotl, [x, -59.0, 5.5]);
            let mut mob = w.mobs.remove(&id).unwrap();
            assert!(tick(&mut w, id, &mut mob));
            assert_eq!(mob.prey, Some(drowned), "hostile mobs come first");
            w.mobs.insert(id, mob);
        }
        w.add_effect(
            alice,
            Effect {
                id: mob_effect::MINING_FATIGUE,
                duration: 6000,
                amplifier: 2,
            },
        );
        w.hit_mob(
            cod,
            100.0,
            Some(alice),
            [0.0, 0.0],
            "minecraft:player_attack",
        );
        assert!(w.players[&alice].effect(mob_effect::REGENERATION).is_none());
        // Past the moment it cannot be hurt again after an axolotl's bite.
        w.mobs.get_mut(&drowned).unwrap().hurt_ticks = 0;
        w.hit_mob(
            drowned,
            100.0,
            Some(alice),
            [0.0, 0.0],
            "minecraft:player_attack",
        );
        let p = &w.players[&alice];
        assert!(p.effect(mob_effect::MINING_FATIGUE).is_none());
        let regeneration = p.effect(mob_effect::REGENERATION).unwrap();
        assert_eq!((regeneration.duration, regeneration.amplifier), (200, 0));
        let tree = super::super::advancements::tree();
        let friendship = tree
            .index("minecraft:husbandry/kill_axolotl_target")
            .unwrap();
        assert!(p.advancements.is_done(friendship));
        // Never more than two minutes of it.
        let p = w.players.get_mut(&alice).unwrap();
        p.effects[0].duration = 2390;
        let foe = add(&mut w, MobKind::Drowned, [5.5, -60.0, 5.5]);
        for m in w.mobs.values_mut().filter(|m| m.kind == MobKind::Axolotl) {
            m.prey = Some(foe);
        }
        helped(&mut w, alice, foe);
        let regeneration = w.players[&alice].effect(mob_effect::REGENERATION).unwrap();
        assert_eq!(regeneration.duration, 2400);
    }

    #[test]
    fn axolotls_rest_from_hunting_after_a_fish() {
        let (mut w, _) = world_with_pool();
        let cod = add(&mut w, MobKind::Cod, [5.5, -59.0, 5.5]);
        w.mobs.get_mut(&cod).unwrap().health = 1.0;
        add(&mut w, MobKind::Salmon, [6.5, -59.0, 5.5]);
        let mut mob = Mob::new(MobKind::Axolotl, [5.0, -59.0, 5.5], &mut w.rng);
        assert!(tick(&mut w, 1, &mut mob));
        assert!(!w.mobs[&cod].alive());
        assert!(!tick(&mut w, 1, &mut mob), "leaves the salmon be");
        add(&mut w, MobKind::Guardian, [7.5, -59.0, 5.5]);
        assert!(tick(&mut w, 1, &mut mob), "but not a guardian");
    }

    #[test]
    fn guardians_and_drowned_attack_axolotls_unless_playing_dead() {
        for kind in [MobKind::Guardian, MobKind::Drowned] {
            let (mut w, _) = world_with_pool();
            let axolotl = add(&mut w, MobKind::Axolotl, [5.5, -60.0, 5.5]);
            let id = next_entity_id();
            let mut mob = Mob::new(kind, [4.5, -60.0, 5.5], &mut w.rng);
            state(w.mobs.get_mut(&axolotl).unwrap()).playing_dead = 50;
            for _ in 0..NOTICE_EVERY {
                w.tick += 1;
                assert!(!hunted_by(&mut w, id, &mut mob));
            }
            state(w.mobs.get_mut(&axolotl).unwrap()).playing_dead = 0;
            let full = w.mobs[&axolotl].health;
            let mut noticed = false;
            for _ in 0..80 + NOTICE_EVERY {
                if w.mobs[&axolotl].health < full {
                    break;
                }
                w.tick += 1;
                mob.attack_cooldown = mob.attack_cooldown.saturating_sub(1);
                let busy = hunted_by(&mut w, id, &mut mob);
                assert!(busy || !noticed, "keeps to it once noticed");
                noticed |= busy;
            }
            assert!(w.mobs[&axolotl].health < full, "{kind:?} hit it");
        }
    }
}
