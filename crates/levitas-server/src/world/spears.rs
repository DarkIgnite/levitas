//! Mobs fighting with spears, following the Minecraft Wiki (Spear, Zombie, Husk,
//! Zombified Piglin, Piglin):
//! - Zombies, husks, zombie villagers, zombified piglins and piglins holding a spear
//!   lower it and charge at their target, holding it through all three stages of the
//!   charge. Once that is over, or they are too close to their target, they walk away
//!   from it and turn around for another charge.
//! - What the spear runs into takes the attacker's own damage and, for each block a
//!   second the two move towards each other, the material's multiplier, rounded down.
//!   While the spear is engaged it also throws its victims off what they ride, and until
//!   it is tired it pushes them back, given enough speed of the attacker's own. Mobs need
//!   only a fifth of the speeds players do, and reach from 1 to 2.25 blocks.
//! - A spear strikes everything in its way, through plants and cobwebs but not through
//!   solid blocks, and the same thing at most once in ten ticks. It pushes primed TNT.
//!   Mobs run through by accident turn on the attacker (`grudges.rs`).
//! - On a mount (zombie horsemen, camel husk jockeys) the rider says where it goes and
//!   when it gallops (`jockeys.rs`).
//!
//! The figures of each material come from the items' `minecraft:kinetic_weapon`. From how
//! far off a mob charges, and how far it backs off, is not on the wiki; those are guesses.
//! Players' spears are in `player_spears.rs`, which shares how a strike lands.

use levitas_registry::{Kinetic, KineticLimit};

use super::combat::Target;
use super::equipment::MAIN_HAND;
use super::mobs::{Mob, MobKind};
use super::monsters::horizontal_distance;
use super::survival::Damage;
use super::*;
use crate::blocks::fluid::fluid_at;
use crate::enchanting::Enchantments;

/// It lowers its spear this far from its target, and backs off first when nearer than
/// `ROOM` (distances between the middles of the two).
const CHARGE_FROM: f64 = 10.0;
const ROOM: f64 = 3.0;
/// How far it backs off, and how long it takes over that at most.
const BACK_OFF: (f64, f64) = (7.0, 10.0);
const BACK_OFF_TICKS: u32 = 100;
/// What the speeds a charge asks for are scaled by for mobs.
const MOB_SPEEDS: f64 = 0.2;
/// The nearest and farthest a mob's spear strikes in a charge, and how much wider than
/// it is everything counts.
const REACH: (f64, f64) = (1.0, 2.25);
const MARGIN: f64 = 0.125;
/// Ticks until a charge strikes the same thing again, and shows and sounds a strike.
pub(super) const AGAIN: u64 = 10;
/// How often it looks for mobs it might run into, and how far.
const LOOK_TICKS: u64 = 10;
const LOOK_RANGE: f64 = 8.0;
const KNOCKBACK: f64 = 0.4;
const SPECTATOR: u8 = 3;
pub(super) const TICKS_A_SECOND: f64 = 20.0;
const ENTITY_EVENT_SPEAR_HIT: i8 = 2;
const TNT_HALF: f64 = 0.49;
const TNT_HEIGHT: f64 = 0.98;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    /// Walking up to the target, spear up.
    Approach,
    /// Spear lowered, for this many ticks.
    Charge(u32),
    /// Off to a spot away from the target, for this many ticks at most.
    BackOff([f64; 3], u32),
}

/// A mob's fight with its spear.
pub struct Charge {
    phase: Phase,
    /// It fought this tick; otherwise the fight is over.
    fresh: bool,
    /// Where it was a tick ago.
    pos: [f64; 3],
    /// Players near it: where they were a tick ago, and how fast they move.
    players: Vec<(i32, [f64; 3], [f64; 3])>,
    /// Mobs near it, as of the last look around, and when that was.
    mobs: Vec<i32>,
    looked: Option<u64>,
    /// What it struck lately, and when.
    struck: Vec<(i32, u64)>,
    shown: u64,
}

/// What a spear may run into.
pub(super) struct Body {
    pos: [f64; 3],
    half: f64,
    height: f64,
    eye: f64,
    /// Blocks a tick.
    pub vel: [f64; 3],
}

impl Body {
    pub(super) fn still(pos: [f64; 3], half: f64, height: f64) -> Self {
        Body {
            pos,
            half,
            height,
            eye: 0.0,
            vel: [0.0; 3],
        }
    }
}

/// A strike of a charging spear.
pub(super) struct Blow {
    pub by: i32,
    /// The kind of the mob that strikes, or none for a player.
    pub kind: Option<MobKind>,
    /// Where the attacker stands.
    pub from: [f64; 3],
    pub enchants: Enchantments,
    /// What it hurts by, before enchantments; none if it is too slow to.
    pub damage: Option<f32>,
    /// Whether it pushes back, and throws off mounts.
    pub pushes: bool,
    pub throws: bool,
    pub away: [f64; 2],
}

/// The spear a mob charges with, if it is of a kind that does.
fn weapon(mob: &Mob) -> Option<Kinetic> {
    if !matches!(
        mob.kind,
        MobKind::Zombie
            | MobKind::Husk
            | MobKind::ZombieVillager
            | MobKind::ZombifiedPiglin
            | MobKind::Piglin
    ) {
        return None;
    }
    held(mob)
}

fn held(mob: &Mob) -> Option<Kinetic> {
    let stack = super::equipment::get(mob, MAIN_HAND);
    if stack.is_empty() {
        return None;
    }
    stack.info()?.kinetic
}

/// Whether the mob has its spear lowered.
pub(super) fn charging(mob: &Mob) -> bool {
    mob.spear
        .as_ref()
        .is_some_and(|c| matches!(c.phase, Phase::Charge(_)))
}

/// Where a rider backing off wants its mount to go.
pub(super) fn steers(mob: &Mob) -> Option<[f64; 3]> {
    match mob.spear.as_ref()?.phase {
        Phase::BackOff(to, _) => Some(to),
        _ => None,
    }
}

/// The distances from which a mob that does not charge jabs with the spear it holds: half
/// a player's, on top of the half width of the one it strikes.
pub(super) fn jab_range(mob: &Mob) -> Option<(f64, f64)> {
    held(mob)?;
    Some((REACH.0, REACH.1 + 0.3 + MARGIN))
}

/// A mob that jabs steps back from a target too near for its spear. Returns whether it
/// does.
pub(super) fn makes_room(mob: &mut Mob, target: [f64; 3]) -> bool {
    let (dx, dz) = (mob.pos[0] - target[0], mob.pos[2] - target[2]);
    let distance = dx.hypot(dz);
    if jab_range(mob).is_none_or(|(near, _)| distance >= near + 0.2) {
        return false;
    }
    let (dx, dz) = if distance < 0.01 {
        let yaw = f64::from(mob.yaw).to_radians();
        (yaw.sin(), -yaw.cos())
    } else {
        (dx / distance, dz / distance)
    };
    mob.path.clear();
    mob.target = Some(([mob.pos[0] + dx * 2.0, mob.pos[2] + dz * 2.0], 5));
    true
}

/// The sound of a jab, and Lunge throwing the mob forwards (not from a mount or in water).
pub(super) fn jabbed(w: &mut World, mob: &mut Mob) {
    let Some(k) = held(mob) else {
        return;
    };
    w.play_sound_at(k.jab_sound, mob.pos, 1.0, 1.0, None);
    let level = super::equipment::get(mob, MAIN_HAND)
        .enchants
        .level_of("minecraft:lunge");
    let rides = mob.vehicle.is_some() || super::jockeys::mount_of(mob).is_some();
    if level == 0 || rides || w.in_water(mob.pos) {
        return;
    }
    let yaw = f64::from(mob.head_yaw).to_radians();
    let push = super::player_spears::LUNGE_PUSH * f64::from(level);
    mob.knockback[0] -= yaw.sin() * push;
    mob.knockback[1] += yaw.cos() * push;
    let sound = format!("minecraft:item.spear.lunge_{}", level.clamp(1, 3));
    w.play_sound_at(&sound, mob.pos, 1.0, 1.0, None);
}

/// The packet showing a new viewer a lowered spear.
pub(super) fn spawn_extras(id: i32, mob: &Mob) -> Option<Writer> {
    charging(mob).then(|| super::shields::living_flags(id, super::shields::HAND_ACTIVE))
}

/// Ends the fight of a mob that has no target any more, or no spear.
pub(super) fn tick(w: &mut World, id: i32, mob: &mut Mob) {
    let Some(c) = mob.spear.as_mut() else {
        return;
    };
    if std::mem::take(&mut c.fresh) {
        return;
    }
    if charging(mob) {
        w.send_to_viewers(mob, super::shields::living_flags(id, 0));
    }
    mob.spear = None;
}

/// A mob with a spear fights `foe` (a player or a mob): one tick of closing in, charging
/// or backing off. Returns false if it does not fight with a spear.
pub(super) fn fight(w: &mut World, id: i32, mob: &mut Mob, foe: i32) -> bool {
    let Some(k) = weapon(mob) else {
        return false;
    };
    let mut c = mob.spear.take().unwrap_or_else(|| {
        Box::new(Charge {
            phase: Phase::Approach,
            fresh: true,
            pos: mob.pos,
            players: Vec::new(),
            mobs: Vec::new(),
            looked: None,
            struck: Vec::new(),
            shown: 0,
        })
    });
    watch_players(w, mob, &mut c);
    let Some(at) = body(w, &c, foe) else {
        // `tick` sees that the fight is over.
        c.fresh = false;
        mob.spear = Some(c);
        return false;
    };
    c.fresh = true;
    let own: [f64; 3] = std::array::from_fn(|i| mob.pos[i] - c.pos[i]);
    c.pos = mob.pos;
    let distance = horizontal_distance(at.pos, mob.pos);
    let was_charging = matches!(c.phase, Phase::Charge(_));
    match c.phase {
        Phase::Approach => {
            if distance < ROOM {
                c.phase = back_off(w, mob, at.pos);
            } else if distance <= CHARGE_FROM && sees(w, mob, &at) {
                c.phase = Phase::Charge(0);
            }
        }
        Phase::Charge(t) => {
            c.phase = Phase::Charge(t + 1);
            if let Some(t) = (t + 1).checked_sub(k.delay) {
                strike(w, id, mob, &mut c, &at, k, t, own);
                if t >= k.damage.ticks || too_close(mob, &at) {
                    c.phase = back_off(w, mob, at.pos);
                }
            } else if too_close(mob, &at) {
                c.phase = back_off(w, mob, at.pos);
            }
        }
        Phase::BackOff(to, left) => {
            if left == 0 {
                // Cornered or followed: it charges from where it is.
                c.phase = if distance <= CHARGE_FROM && sees(w, mob, &at) {
                    Phase::Charge(0)
                } else {
                    Phase::Approach
                };
            } else if horizontal_distance(to, mob.pos) < 1.5 || distance >= BACK_OFF.1 {
                c.phase = Phase::Approach;
            } else {
                c.phase = Phase::BackOff(to, left - 1);
            }
        }
    }
    let now_charging = matches!(c.phase, Phase::Charge(_));
    let goal = match c.phase {
        Phase::BackOff(to, _) => to,
        _ => at.pos,
    };
    if now_charging != was_charging {
        let flags = if now_charging {
            w.play_sound_at(k.sound, mob.pos, 1.0, 1.0, None);
            super::shields::HAND_ACTIVE
        } else {
            0
        };
        w.send_to_viewers(mob, super::shields::living_flags(id, flags));
        // Turning around: the old path leads the wrong way.
        mob.path.clear();
    }
    let straight = now_charging && distance < ROOM + 1.0 && sees(w, mob, &at);
    mob.spear = Some(c);
    if super::jockeys::mount_of(mob).is_some() || straight {
        // A rider's mount finds the way (`steers`).
        mob.target = Some(([goal[0], goal[2]], 20));
    } else {
        w.follow_path(mob, feet_at(goal));
    }
    if !now_charging && goal != at.pos {
        mob.head_yaw = super::monsters::yaw_towards(mob.pos, goal);
    }
    true
}

fn feet_at(p: [f64; 3]) -> BlockPos {
    BlockPos::new(
        p[0].floor() as i32,
        (p[1] + 0.01).floor() as i32,
        p[2].floor() as i32,
    )
}

fn eye(mob: &Mob) -> [f64; 3] {
    [mob.pos[0], mob.pos[1] + mob.size().1 * 0.85, mob.pos[2]]
}

fn sees(w: &World, mob: &Mob, at: &Body) -> bool {
    w.line_of_sight(eye(mob), [at.pos[0], at.pos[1] + at.eye, at.pos[2]])
}

/// Whether the target got past the point of the spear.
fn too_close(mob: &Mob, at: &Body) -> bool {
    let (from, dir) = aim(mob, at);
    // Above its target, on a mount, it goes past before it turns.
    horizontal_distance(at.pos, mob.pos) < 1.0
        || (super::jockeys::mount_of(mob).is_none() && enters_at(at, from, dir) < REACH.0)
}

/// The mob's eye and the way it points its spear: at its target's eyes.
fn aim(mob: &Mob, at: &Body) -> ([f64; 3], [f64; 3]) {
    let from = eye(mob);
    let d = [
        at.pos[0] - from[0],
        at.pos[1] + at.eye - from[1],
        at.pos[2] - from[2],
    ];
    let length = dot(d, d).sqrt().max(1e-6);
    (from, d.map(|v| v / length))
}

pub(super) fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| a[i] * b[i]).sum()
}

/// How far along `dir` the box around `at` begins (0 inside it), or infinity.
pub(super) fn enters_at(at: &Body, from: [f64; 3], dir: [f64; 3]) -> f64 {
    let side = at.half + MARGIN;
    let lo = [at.pos[0] - side, at.pos[1] - MARGIN, at.pos[2] - side];
    let hi = [
        at.pos[0] + side,
        at.pos[1] + at.height + MARGIN,
        at.pos[2] + side,
    ];
    let (mut near, mut far) = (0.0f64, f64::INFINITY);
    for i in 0..3 {
        if dir[i].abs() < 1e-9 {
            if from[i] < lo[i] || from[i] > hi[i] {
                return f64::INFINITY;
            }
            continue;
        }
        let (a, b) = ((lo[i] - from[i]) / dir[i], (hi[i] - from[i]) / dir[i]);
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    if near <= far {
        near
    } else {
        f64::INFINITY
    }
}

/// Keeps track of how fast the players near a mob move, evened out over a few ticks as
/// their clients report it unevenly.
fn watch_players(w: &World, mob: &Mob, c: &mut Charge) {
    c.players.retain_mut(|(pid, last, vel)| {
        let Some(p) = w
            .players
            .get(pid)
            .filter(|p| p.takes_part() && horizontal_distance(p.pos, mob.pos) <= LOOK_RANGE)
        else {
            return false;
        };
        let moved: [f64; 3] = std::array::from_fn(|i| p.pos[i] - last[i]);
        // Teleporting is no speed.
        let moved = if dot(moved, moved) > 16.0 {
            [0.0; 3]
        } else {
            moved
        };
        *vel = std::array::from_fn(|i| (vel[i] + moved[i]) / 2.0);
        *last = p.pos;
        true
    });
    for (&pid, p) in &w.players {
        if p.takes_part()
            && p.mode != SPECTATOR
            && horizontal_distance(p.pos, mob.pos) <= LOOK_RANGE
            && !c.players.iter().any(|&(known, ..)| known == pid)
        {
            c.players.push((pid, p.pos, [0.0; 3]));
        }
    }
}

fn body(w: &World, c: &Charge, id: i32) -> Option<Body> {
    let vel = |pid: i32| {
        c.players
            .iter()
            .find(|&&(known, ..)| known == pid)
            .map_or([0.0; 3], |&(_, _, vel)| vel)
    };
    body_of(w, &vel, id)
}

/// The body of a player or mob, `player_vel` telling how fast players move.
pub(super) fn body_of(w: &World, player_vel: &dyn Fn(i32) -> [f64; 3], id: i32) -> Option<Body> {
    if let Some(p) = w.players.get(&id).filter(|p| p.alive) {
        let lying = p.gliding || p.swimming;
        let (height, eye) = if lying { (0.6, 0.4) } else { (1.8, 1.62) };
        return Some(Body {
            pos: super::player_spears::feet(w, p),
            half: 0.3,
            height,
            eye,
            vel: player_vel(id),
        });
    }
    let m = w.mobs.get(&id).filter(|m| m.alive())?;
    let (width, height) = m.size();
    // One that rides goes as fast as its mount, minecart or boat (which its player moves).
    let carried = m.vehicle.and_then(|v| match w.boats.get(&v) {
        Some(b) => b.rider.map(player_vel),
        None => w.carts.get(&v).map(|cart| cart.vel),
    });
    let mover = w
        .mobs
        .get(&super::jockeys::root(w, id, super::jockeys::mount_of(m)))?;
    Some(Body {
        pos: m.pos,
        half: width / 2.0,
        height,
        eye: height * 0.85,
        vel: carried.unwrap_or_else(|| match driver(mover) {
            Some(player) => player_vel(player),
            None => own_velocity(mover),
        }),
    })
}

/// The player whose client moves this mount, if one steers it.
pub(super) fn driver(mount: &Mob) -> Option<i32> {
    if World::horse_steered(mount) {
        return mount.horse.as_ref()?.rider;
    }
    super::happy_ghasts::pilot(mount)
}

/// How a mob moves that nobody steers.
pub(super) fn own_velocity(mob: &Mob) -> [f64; 3] {
    [
        mob.vel[0] + mob.knockback[0],
        // Standing on the ground gravity still tugs at it.
        if mob.on_ground_now() { 0.0 } else { mob.vel[1] },
        mob.vel[2] + mob.knockback[1],
    ]
}

/// A spot some way off on the other side of the mob from `foe`, if there is ground.
fn back_off(w: &mut World, mob: &Mob, foe: [f64; 3]) -> Phase {
    let (dx, dz) = (mob.pos[0] - foe[0], mob.pos[2] - foe[2]);
    let away = if dx.hypot(dz) < 0.01 {
        w.rng.f64() * std::f64::consts::TAU
    } else {
        dz.atan2(dx)
    };
    let base = feet_at(mob.pos).y;
    let mut to = None;
    for n in 0..12 {
        // Wider and wider to the sides.
        let turn = (w.rng.f64() - 0.5) * std::f64::consts::PI * (0.3 + f64::from(n) * 0.12);
        let far = BACK_OFF.0 + w.rng.f64() * (BACK_OFF.1 - BACK_OFF.0);
        let x = (foe[0] + (away + turn).cos() * far).floor() as i32;
        let z = (foe[2] + (away + turn).sin() * far).floor() as i32;
        let y = (base - 4..=base + 2).rev().find(|&y| {
            let below = w.loaded_state(BlockPos::new(x, y - 1, z));
            let here = w.loaded_state(BlockPos::new(x, y, z));
            below.is_some_and(|s| crate::blocks::sturdy(s, crate::blocks::Dir::Up))
                && here.is_some_and(|s| fluid_at(s).is_none())
                && w.mob_fits(
                    mob.kind,
                    [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
                )
        });
        if let Some(y) = y {
            to = Some([f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5]);
            break;
        }
    }
    // Nowhere to go: it waits before it charges again.
    Phase::BackOff(to.unwrap_or(mob.pos), BACK_OFF_TICKS)
}

/// The damage of a mob's charge at `speed` blocks a second towards each other.
fn charge_damage(kind: MobKind, k: Kinetic, speed: f64) -> f32 {
    // Bare-handed, and the least a spear does as the pages of the two piglins have it
    // (more than they get from the formula at their pace).
    let (own, least) = match kind {
        MobKind::Piglin => (5.0, 11.0),
        MobKind::ZombifiedPiglin => (5.0, 10.0),
        other => (other.attack_damage(), 0.0),
    };
    let ran = (speed.max(0.0) * f64::from(k.damage_multiplier)).floor() as f32;
    (own + ran).max(least)
}

/// Whether an effect of the charge still works `t` ticks after the delay, at `speed`
/// blocks a second.
fn works(limit: KineticLimit, t: u32, speed: f64) -> bool {
    t <= limit.ticks && speed >= limit.speed * MOB_SPEEDS
}

/// The lowered spear strikes what is in its way. `own` is how the mob moved this tick.
#[allow(clippy::too_many_arguments)]
fn strike(
    w: &mut World,
    id: i32,
    mob: &mut Mob,
    c: &mut Charge,
    at: &Body,
    k: Kinetic,
    t: u32,
    own: [f64; 3],
) {
    let now = w.tick;
    c.struck.retain(|&(_, when)| now < when + AGAIN);
    if c.looked.is_none_or(|at| now >= at + LOOK_TICKS) {
        c.looked = Some(now);
        c.mobs.clear();
        c.mobs.extend(
            w.mobs
                .near(mob.pos, LOOK_RANGE)
                .filter(|(_, m)| m.alive() && horizontal_distance(m.pos, mob.pos) <= LOOK_RANGE)
                .map(|(&m, _)| m),
        );
    }
    let (from, dir) = aim(mob, at);
    let mount = super::jockeys::root(w, id, super::jockeys::mount_of(mob));
    let pace = dot(own, dir) * TICKS_A_SECOND;
    let (pushes, throws) = (works(k.knockback, t, pace), works(k.dismount, t, pace));
    let away = away_of(dir);
    let mut hit = false;
    let near: Vec<i32> = c
        .players
        .iter()
        .map(|&(p, ..)| p)
        .chain(c.mobs.iter().copied())
        .filter(|v| !c.struck.iter().any(|(s, _)| s == v))
        .collect();
    for victim in near {
        let Some(b) = body(w, c, victim) else {
            continue;
        };
        let reach = enters_at(&b, from, dir);
        if !(REACH.0..=REACH.1).contains(&reach) {
            continue;
        }
        let point = std::array::from_fn(|i| from[i] + dir[i] * reach);
        // Not itself, what it rides or who rides with it.
        let kin = w.mobs.get(&victim).is_some_and(|m| {
            let mounted = super::jockeys::mount_of(m);
            super::jockeys::root(w, victim, mounted) == mount
        });
        if kin || !w.line_of_sight(from, point) {
            continue;
        }
        c.struck.push((victim, now));
        let speed = pace - dot(b.vel, dir) * TICKS_A_SECOND;
        let hurts = works(k.damage, t, speed);
        if hurts || pushes || throws {
            let blow = Blow {
                by: id,
                kind: Some(mob.kind),
                from: mob.pos,
                enchants: super::equipment::get(mob, MAIN_HAND).enchants,
                damage: hurts.then(|| charge_damage(mob.kind, k, speed)),
                pushes,
                throws,
                away,
            };
            hit |= land(w, victim, &blow);
        }
    }
    if pushes {
        hit |= push_tnt(w, &mut c.struck, REACH, from, dir, away);
    }
    if hit && now >= c.shown + AGAIN {
        c.shown = now;
        w.play_sound_at(k.hit_sound, mob.pos, 1.0, 1.0, None);
        w.send_to_viewers(mob, super::entity_event(id, ENTITY_EVENT_SPEAR_HIT));
    }
}

/// The way along the ground of a direction.
pub(super) fn away_of(dir: [f64; 3]) -> [f64; 2] {
    let flat = dir[0].hypot(dir[2]).max(1e-6);
    [dir[0] / flat, dir[2] / flat]
}

/// A strike lands on a player or mob. Returns whether anything came of it.
pub(super) fn land(w: &mut World, victim: i32, blow: &Blow) -> bool {
    if w.players.contains_key(&victim) {
        strike_player(w, victim, blow)
    } else {
        strike_mob(w, victim, blow)
    }
}

/// Runs a player through. Returns whether anything came of it: a shield stops it all.
fn strike_player(w: &mut World, player: i32, blow: &Blow) -> bool {
    let &Blow {
        by,
        pushes,
        throws,
        away,
        ..
    } = blow;
    let enchants = blow.enchants;
    if !w.players[&player].survival() {
        return false;
    }
    if let Some(damage) = blow.damage {
        let target = Target::Player(player);
        let damage = damage + w.enchant_damage(&enchants, target);
        let kind = blow
            .kind
            .map_or(Damage::Stab(by), |k| Damage::Spear(k.display()));
        if !w.damage_from(player, damage, kind, Some(by)) {
            return false;
        }
        w.sets_alight(target, &enchants);
        if blow.kind.is_none() {
            w.dealt(by, damage);
        }
    } else if w
        .shield_blocks(player, 0.0, blow.from, 0.0, "minecraft:spear")
        .is_some()
    {
        return false;
    }
    let Some(p) = w.players.get(&player).filter(|p| p.alive) else {
        return true;
    };
    if p.riding.is_some() {
        // Riders are never pushed, but thrown off.
        if throws {
            w.get_off(player);
        }
        return throws || blow.damage.is_some();
    }
    if pushes {
        let push = KNOCKBACK + 0.5 * f64::from(enchants.level_of("minecraft:knockback"));
        w.push_player(player, [away[0] * push, KNOCKBACK, away[1] * push]);
    }
    pushes || blow.damage.is_some()
}

/// Runs a mob through, as `strike_player`: it turns on the attacker for it.
fn strike_mob(w: &mut World, victim: i32, blow: &Blow) -> bool {
    let &Blow {
        by,
        pushes,
        throws,
        away,
        ..
    } = blow;
    let enchants = blow.enchants;
    let player = blow.kind.is_none().then_some(by);
    let Some(m) = w.mobs.get(&victim) else {
        return false;
    };
    let rides = m.vehicle.is_some();
    let (kind, health, up, push_before) = (m.kind, m.health, m.vel[1], m.knockback);
    let (smarting, last) = (m.hurt_ticks > 0, m.last_damage);
    let mut hurt = false;
    if let Some(damage) = blow.damage {
        let target = Target::Mob(victim);
        let damage = damage + w.enchant_damage(&enchants, target);
        // While it still smarts from another blow only what exceeds that one counts.
        let dealt = if smarting { damage - last } else { damage };
        let kills = dealt > 0.0 && health - dealt <= 0.0;
        if kills && blow.kind.is_some_and(|k| w.infects(k, kind)) {
            if let Some(villager) = w.mobs.remove(&victim) {
                w.infect(victim, villager);
            }
            return true;
        }
        hurt = w.hit_mob(victim, damage, player, away, "minecraft:spear");
        // `hit_mob` also pushes it and makes it hop: the push below is all there is.
        if let Some(m) = w.mobs.get_mut(&victim).filter(|_| hurt) {
            m.vel[1] = up;
            m.knockback = push_before;
        }
        if hurt {
            w.sets_alight(target, &enchants);
            match player {
                Some(p) => w.dealt(p, damage),
                None => super::grudges::provoke(w, victim, by),
            }
        }
    }
    let unmoved = matches!(
        kind,
        MobKind::IronGolem | MobKind::Warden | MobKind::Shulker | MobKind::Creaking
    );
    let Some(m) = w.mobs.get_mut(&victim).filter(|m| m.alive()) else {
        return hurt;
    };
    if rides {
        return (throws && throw_off(w, victim)) || hurt;
    }
    if pushes && !unmoved {
        let push = KNOCKBACK + 0.5 * f64::from(enchants.level_of("minecraft:knockback"));
        m.knockback = [0, 1].map(|i| m.knockback[i] / 2.0 + away[i] * push);
        if m.on_ground_now() {
            m.vel[1] = (m.vel[1] / 2.0 + KNOCKBACK).min(KNOCKBACK);
        }
        return true;
    }
    hurt
}

/// Throws a mob off the mob, boat or minecart it rides. Returns whether it rode one.
fn throw_off(w: &mut World, id: i32) -> bool {
    let Some(mut mob) = w.mobs.remove(&id) else {
        return false;
    };
    let mut off = super::jockeys::get_off(w, id, &mut mob);
    if let Some(v) = mob.vehicle.take() {
        off = true;
        if let Some(boat) = w.boats.get_mut(&v) {
            boat.mobs.retain(|&m| m != id);
            let packet = super::boats::passengers(v, boat);
            w.broadcast(packet, None);
        } else if let Some(cart) = w.carts.get_mut(&v) {
            cart.mob = None;
            let packet = super::minecarts::passengers(v, None);
            w.broadcast(packet, None);
        }
        // Out over the side that has room.
        let beside = [[1.5, 0.0], [-1.5, 0.0], [0.0, 1.5], [0.0, -1.5]]
            .map(|[x, z]| [mob.pos[0] + x, mob.pos[1] + 0.2, mob.pos[2] + z])
            .into_iter()
            .find(|&at| w.mob_fits(mob.kind, at));
        if let Some(at) = beside {
            mob.pos = at;
        }
    }
    w.mobs.insert(id, mob);
    off
}

/// Pushes the primed TNT in the way of the spear along the ground.
pub(super) fn push_tnt(
    w: &mut World,
    struck: &mut Vec<(i32, u64)>,
    (near, far): (f64, f64),
    from: [f64; 3],
    dir: [f64; 3],
    away: [f64; 2],
) -> bool {
    let mut moved = Vec::new();
    for (&id, tnt) in &mut w.tnt {
        let b = Body::still(tnt.pos(), TNT_HALF, TNT_HEIGHT);
        if (near..=far).contains(&enters_at(&b, from, dir)) && !struck.iter().any(|&(s, _)| s == id)
        {
            tnt.push([away[0] * KNOCKBACK, 0.0, away[1] * KNOCKBACK]);
            moved.push((id, tnt.velocity()));
        }
    }
    let any = !moved.is_empty();
    for (id, vel) in moved {
        struck.push((id, w.tick));
        w.broadcast(
            Writer::packet(clientbound::SET_ENTITY_MOTION)
                .varint(id)
                .lp_vec3(vel),
            None,
        );
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-spears-{}-{}",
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
        w.day_time = 18_000;
        w
    }

    fn join(w: &mut World, at: [f64; 3]) -> i32 {
        let (out, frames) = tokio::sync::mpsc::channel(100_000);
        std::mem::forget(frames);
        let profile = crate::connection::Profile {
            name: "Alice".to_owned(),
            uuid: 11,
            properties: Vec::new(),
        };
        let id = next_entity_id();
        w.players.insert(id, Player::new(profile, out, at));
        id
    }

    fn armed(w: &mut World, kind: MobKind, spear: &str, at: [f64; 3]) -> i32 {
        let mut mob = Mob::new(kind, at, &mut w.rng);
        mob.age = 0;
        mob.gear = None;
        let spear = ItemInfo::id_of(spear).expect("a spear");
        super::super::equipment::set(&mut mob, MAIN_HAND, Stack::new(spear, 1));
        let id = next_entity_id();
        w.mobs.insert(id, mob);
        id
    }

    fn add(w: &mut World, kind: MobKind, at: [f64; 3]) -> i32 {
        let mut mob = Mob::new(kind, at, &mut w.rng);
        mob.age = 0;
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

    fn kinetic(name: &str) -> Kinetic {
        ItemInfo::get(ItemInfo::id_of(name).unwrap())
            .unwrap()
            .kinetic
            .unwrap()
    }

    const IRON: &str = "minecraft:iron_spear";
    const GOLD: &str = "minecraft:golden_spear";

    #[test]
    fn the_figures_are_those_of_the_wiki() {
        // Multiplier, delay, then the ends of the stages, in seconds, and the speed that
        // throws riders off.
        let table = [
            ("wooden", 0.7, 0.75, [5.0, 10.0, 15.0], 14.0),
            ("golden", 0.7, 0.7, [3.5, 8.5, 13.75], 13.0),
            ("stone", 0.82, 0.7, [4.5, 9.0, 13.75], 13.0),
            ("copper", 0.82, 0.65, [4.0, 8.25, 12.5], 12.0),
            ("iron", 0.95, 0.6, [2.5, 6.75, 11.25], 11.0),
            ("diamond", 1.075, 0.5, [3.0, 6.5, 10.0], 10.0),
            ("netherite", 1.2, 0.4, [2.5, 5.5, 8.75], 9.0),
        ];
        for (name, times, delay, stages, throws) in table {
            let k = kinetic(&format!("minecraft:{name}_spear"));
            assert!((k.damage_multiplier - times).abs() < 1e-6, "{name}");
            assert_eq!(f64::from(k.delay) / 20.0, delay, "{name}");
            assert_eq!(
                [k.dismount.ticks, k.knockback.ticks, k.damage.ticks].map(|t| f64::from(t) / 20.0),
                stages,
                "{name}"
            );
            assert_eq!(k.dismount.speed, throws, "{name}");
            assert_eq!((k.knockback.speed, k.damage.speed), (5.1, 4.6), "{name}");
        }
        assert!(
            ItemInfo::get(ItemInfo::id_of("minecraft:iron_sword").unwrap())
                .unwrap()
                .kinetic
                .is_none()
        );
    }

    #[test]
    fn damage_grows_with_speed_and_effects_end_by_stage() {
        let iron = kinetic(IRON);
        assert_eq!(charge_damage(MobKind::Zombie, iron, 0.95), 3.0);
        assert_eq!(charge_damage(MobKind::Zombie, iron, 5.612), 8.0);
        assert_eq!(charge_damage(MobKind::Husk, iron, 5.612), 8.0);
        let gold = kinetic(GOLD);
        assert_eq!(charge_damage(MobKind::Piglin, gold, 1.0), 11.0);
        assert_eq!(charge_damage(MobKind::ZombifiedPiglin, gold, 1.0), 10.0);
        assert_eq!(charge_damage(MobKind::Piglin, gold, 20.1), 19.0);
        // A fifth of the speeds players need.
        assert!(!works(iron.damage, 0, 0.91) && works(iron.damage, 0, 0.93));
        assert!(!works(iron.knockback, 0, 1.0) && works(iron.knockback, 0, 1.03));
        assert!(!works(iron.dismount, 0, 2.1) && works(iron.dismount, 0, 2.3));
        assert!(works(iron.dismount, 50, 5.0) && !works(iron.dismount, 51, 5.0));
        assert!(works(iron.knockback, 135, 5.0) && !works(iron.knockback, 136, 5.0));
        assert!(works(iron.damage, 225, 5.0) && !works(iron.damage, 226, 5.0));
    }

    #[test]
    fn a_zombie_charges_backs_off_and_charges_again() {
        let mut w = flat_world();
        let alice = join(&mut w, [0.5, -60.0, 0.5]);
        let zombie = armed(&mut w, MobKind::Zombie, IRON, [9.5, -60.0, 0.5]);
        assert!(run(&mut w, 40, |w| charging(&w.mobs[&zombie])));
        let packets = w.mobs[&zombie].spawn_packets(zombie).len();
        assert!(run(&mut w, 200, |w| w.players[&alice].health < 20.0));
        let far = horizontal_distance(w.mobs[&zombie].pos, w.players[&alice].pos);
        assert!((1.3..2.8).contains(&far), "struck from {far}");
        // Too close now: it walks away, spear up.
        assert!(run(&mut w, 60, |w| !charging(&w.mobs[&zombie])));
        assert!(steers(&w.mobs[&zombie]).is_some());
        assert_eq!(w.mobs[&zombie].spawn_packets(zombie).len(), packets - 1);
        assert!(run(&mut w, 120, |w| {
            horizontal_distance(w.mobs[&zombie].pos, w.players[&alice].pos) > 5.0
        }));
        // And comes again.
        w.players.get_mut(&alice).unwrap().health = 20.0;
        w.players.get_mut(&alice).unwrap().hurt_ticks = 0;
        assert!(run(&mut w, 100, |w| charging(&w.mobs[&zombie])));
        assert!(run(&mut w, 200, |w| w.players[&alice].health < 20.0));
        // Without a target the spear comes up.
        w.players.get_mut(&alice).unwrap().mode = 1;
        run(&mut w, 1, |_| false);
        assert!(w.mobs[&zombie].spear.is_none());
    }

    #[test]
    fn a_charge_that_reaches_nobody_ends_after_all_three_stages() {
        let mut w = flat_world();
        let alice = join(&mut w, [0.5, -60.0, 0.5]);
        let zombie = armed(&mut w, MobKind::Husk, IRON, [8.5, -60.0, 0.5]);
        assert!(run(&mut w, 40, |w| charging(&w.mobs[&zombie])));
        let mut ticks = 0;
        while charging(&w.mobs[&zombie]) {
            // She keeps her distance.
            let x = w.mobs[&zombie].pos[0];
            w.players.get_mut(&alice).unwrap().pos = [x - 6.0, -60.0, w.mobs[&zombie].pos[2]];
            run(&mut w, 1, |_| false);
            ticks += 1;
            assert!(ticks < 400);
        }
        assert!((236..=239).contains(&ticks), "{ticks}");
        assert_eq!(w.players[&alice].health, 20.0);
    }

    #[test]
    fn who_charges_and_who_jabs() {
        let mut w = flat_world();
        for (kind, charges) in [
            (MobKind::Zombie, true),
            (MobKind::Husk, true),
            (MobKind::ZombieVillager, true),
            (MobKind::ZombifiedPiglin, true),
            (MobKind::Piglin, true),
            (MobKind::Drowned, false),
            (MobKind::Skeleton, false),
        ] {
            let id = armed(&mut w, kind, GOLD, [0.5, -60.0, 0.5]);
            let m = &w.mobs[&id];
            assert_eq!(weapon(m).is_some(), charges, "{kind:?}");
            assert!(jab_range(m).is_some());
        }
        // A drowned jabs from further off than its arm is long.
        let mut w = flat_world();
        let alice = join(&mut w, [0.5, -60.0, 0.5]);
        let id = armed(&mut w, MobKind::Drowned, IRON, [5.5, -60.0, 0.5]);
        assert!(run(&mut w, 200, |w| w.players[&alice].health < 20.0));
        assert!(horizontal_distance(w.mobs[&id].pos, [0.5, -60.0, 0.5]) > 2.0);
        assert!(w.mobs[&id].spear.is_none());
    }

    #[test]
    fn piglins_charge_players_and_hoglins() {
        let mut w = flat_world();
        w.dimension = crate::world::dimension::Dimension::Nether;
        let alice = join(&mut w, [0.5, -60.0, 0.5]);
        let piglin = armed(&mut w, MobKind::Piglin, GOLD, [9.5, -60.0, 0.5]);
        assert!(run(&mut w, 60, |w| charging(&w.mobs[&piglin])));
        assert!(run(&mut w, 200, |w| w.players[&alice].health < 20.0));

        let mut w = flat_world();
        w.dimension = crate::world::dimension::Dimension::Nether;
        let alice = join(&mut w, [0.5, -60.0, 20.5]);
        w.players.get_mut(&alice).unwrap().mode = 1;
        let piglin = armed(&mut w, MobKind::Piglin, GOLD, [9.5, -60.0, 0.5]);
        let hoglin = add(&mut w, MobKind::Hoglin, [0.5, -60.0, 0.5]);
        w.mobs.get_mut(&piglin).unwrap().prey = Some(hoglin);
        let full = w.mobs[&hoglin].health;
        assert!(run(&mut w, 300, |w| w
            .mobs
            .get(&hoglin)
            .is_some_and(|h| h.health <= full - 11.0)));
        assert!(run(&mut w, 20, |w| w.mobs[&hoglin].prey == Some(piglin)));
    }

    /// One strike by a mob at the origin moving along +x at `pace` blocks a second,
    /// `t` ticks into the charge, at `foe`.
    fn one_strike(w: &mut World, id: i32, foe: i32, t: u32, pace: f64) {
        let mut mob = w.mobs.remove(&id).unwrap();
        w.acting = Some(super::super::mobs::Acting::new(id, &mob));
        let mut c = Charge {
            phase: Phase::Charge(t),
            fresh: true,
            pos: mob.pos,
            players: Vec::new(),
            mobs: Vec::new(),
            looked: None,
            struck: Vec::new(),
            shown: 0,
        };
        watch_players(w, &mob, &mut c);
        let at = body(w, &c, foe).unwrap();
        let k = weapon(&mob).unwrap();
        strike(w, id, &mut mob, &mut c, &at, k, t, [pace / 20.0, 0.0, 0.0]);
        w.mobs.insert(id, mob);
        w.end_turn();
    }

    #[test]
    fn it_throws_riders_off_only_while_engaged_and_fast_enough() {
        for (t, pace, thrown) in [(10, 3.0, true), (10, 2.0, false), (60, 3.0, false)] {
            let mut w = flat_world();
            let id = armed(&mut w, MobKind::Zombie, IRON, [0.5, -60.0, 0.5]);
            let mount = add(&mut w, MobKind::Spider, [2.5, -60.0, 0.5]);
            let rider = add(&mut w, MobKind::Skeleton, [2.5, -59.5, 0.5]);
            super::super::jockeys::link(&mut w, rider, mount);
            one_strike(&mut w, id, rider, t, pace);
            assert_eq!(w.mobs[&rider].vehicle.is_none(), thrown, "{t} {pace}");
            assert!(w.mobs[&rider].health < 20.0);
            assert_eq!(w.mobs[&rider].knockback, [0.0; 2], "riders stay put");
            // A player in a minecart.
            let alice = join(&mut w, [0.5, -60.0, 2.5]);
            let horse = add(&mut w, MobKind::Horse, [0.5, -60.0, 2.5]);
            w.mobs
                .get_mut(&horse)
                .unwrap()
                .horse
                .as_mut()
                .unwrap()
                .rider = Some(alice);
            w.players.get_mut(&alice).unwrap().riding = Some(horse);
            let mut mob = w.mobs.remove(&id).unwrap();
            mob.pos = [-1.5, -60.0, 2.5];
            w.mobs.insert(id, mob);
            one_strike(&mut w, id, alice, t, pace);
            assert_eq!(w.players[&alice].riding.is_none(), thrown, "{t} {pace}");
        }
    }

    #[test]
    fn it_strikes_bystanders_who_turn_on_it_but_not_through_walls() {
        let mut w = flat_world();
        let alice = join(&mut w, [2.6, -60.0, 0.5]);
        let id = armed(&mut w, MobKind::Zombie, IRON, [0.5, -60.0, 0.5]);
        let spider = add(&mut w, MobKind::Creeper, [2.4, -60.0, 0.5]);
        one_strike(&mut w, id, alice, 0, 2.4);
        assert!(w.players[&alice].health < 20.0);
        assert_eq!(w.mobs[&spider].health, 15.0, "3 and 2 for its speed");
        assert_eq!(w.mobs[&spider].grudge, Some(id));
        assert!(w.mobs[&spider].knockback[0] > 0.3);
        // Standing still, nothing happens to those who stand still too.
        let mut w = flat_world();
        let alice = join(&mut w, [2.6, -60.0, 0.5]);
        let id = armed(&mut w, MobKind::Zombie, IRON, [0.5, -60.0, 0.5]);
        one_strike(&mut w, id, alice, 0, 0.0);
        assert_eq!(w.players[&alice].health, 20.0);
        for y in [-60, -59] {
            w.set_block(BlockPos::new(1, y, 0), block::STONE);
        }
        one_strike(&mut w, id, alice, 0, 2.4);
        assert_eq!(w.players[&alice].health, 20.0);
    }

    #[test]
    fn a_victim_running_into_it_makes_it_worse_and_one_running_away_better() {
        let hurt = |vel: f64| {
            let mut w = flat_world();
            let id = armed(&mut w, MobKind::Zombie, IRON, [0.5, -60.0, 0.5]);
            let golem = add(&mut w, MobKind::IronGolem, [2.8, -60.0, 0.5]);
            w.mobs.get_mut(&golem).unwrap().vel = [vel / 20.0, 0.0, 0.0];
            let full = w.mobs[&golem].health;
            one_strike(&mut w, id, golem, 0, 2.4);
            full - w.mobs[&golem].health
        };
        let standing = hurt(0.0);
        assert!(standing > 0.0);
        assert!(hurt(-5.0) > standing + 3.0);
        assert_eq!(hurt(3.0), 0.0);
    }

    #[test]
    fn a_drowned_with_a_spear_goes_on_jabbing_somebody_who_stands_still() {
        let mut w = flat_world();
        let alice = join(&mut w, [0.5, -60.0, 0.5]);
        armed(&mut w, MobKind::Drowned, IRON, [5.5, -60.0, 0.5]);
        let mut hits = 0;
        run(&mut w, 400, |w| {
            hits += i32::from(w.players[&alice].health < 20.0);
            false
        });
        assert!(hits > 0);
        // Jab after jab, not one on its way in.
        let mut jabs = 0;
        for _ in 0..400 {
            let p = w.players.get_mut(&alice).unwrap();
            (p.health, p.hurt_ticks) = (20.0, 0);
            run(&mut w, 1, |_| false);
            jabs += i32::from(w.players[&alice].health < 20.0);
        }
        assert!(jabs >= 5, "{jabs}");
    }

    #[test]
    fn a_zombie_on_foot_throws_a_player_off_a_horse() {
        let mut w = flat_world();
        let alice = join(&mut w, [0.5, -60.0, 0.5]);
        let horse = add(&mut w, MobKind::Horse, [0.5, -60.0, 0.5]);
        let h = w.mobs.get_mut(&horse).unwrap();
        // Tame, or it bucks her off itself, and saddled, or it bolts with her when struck.
        h.owner = Some(11);
        let state = h.horse.as_mut().unwrap();
        state.saddled = true;
        state.rider = Some(alice);
        w.players.get_mut(&alice).unwrap().riding = Some(horse);
        armed(&mut w, MobKind::Zombie, IRON, [5.5, -60.0, 0.5]);
        assert!(run(&mut w, 300, |w| w.players[&alice].health < 20.0));
        assert!(w.players[&alice].riding.is_none(), "by the same blow");
    }

    #[test]
    fn a_villager_run_through_in_a_minecart_turns_and_stays_in_it() {
        let mut w = flat_world();
        crate::rules::set_difficulty(crate::rules::Difficulty::Hard);
        let cart = next_entity_id();
        let new = super::super::minecarts::Cart::new([2.5, -60.0, 0.5], &mut w.rng);
        w.carts.insert(cart, new);
        let id = armed(&mut w, MobKind::Zombie, IRON, [0.5, -60.0, 0.5]);
        let villager = add(&mut w, MobKind::Villager, [2.5, -60.0, 0.5]);
        w.carts.get_mut(&cart).unwrap().mob = Some(villager);
        let m = w.mobs.get_mut(&villager).unwrap();
        m.vehicle = Some(cart);
        // Just struck as hard by something else: this blow does nothing.
        (m.health, m.hurt_ticks, m.last_damage) = (1.0, 10, 50.0);
        one_strike(&mut w, id, villager, 60, 2.4);
        assert_eq!(w.mobs[&villager].kind, MobKind::Villager);
        assert_eq!(w.mobs[&villager].health, 1.0);
        w.mobs.get_mut(&villager).unwrap().hurt_ticks = 0;
        one_strike(&mut w, id, villager, 60, 2.4);
        assert_eq!(w.mobs[&villager].kind, MobKind::ZombieVillager);
        assert_eq!(w.mobs[&villager].vehicle, Some(cart));
    }

    #[test]
    fn a_minecart_rolling_into_the_spear_makes_it_worse() {
        let mut w = flat_world();
        let cart = next_entity_id();
        let new = super::super::minecarts::Cart::new([2.5, -60.0, 0.5], &mut w.rng);
        w.carts.insert(cart, new);
        w.carts.get_mut(&cart).unwrap().vel = [-0.4, 0.0, 0.0];
        let id = armed(&mut w, MobKind::Zombie, IRON, [0.5, -60.0, 0.5]);
        let golem = add(&mut w, MobKind::Ravager, [2.8, -60.0, 0.5]);
        w.mobs.get_mut(&golem).unwrap().vehicle = Some(cart);
        let full = w.mobs[&golem].health;
        one_strike(&mut w, id, golem, 60, 0.0);
        // 8 blocks a second: 3 and 7.
        assert!(full - w.mobs[&golem].health > 8.0);
    }

    #[test]
    fn it_looks_for_mobs_around_it_only_now_and_then() {
        let mut w = flat_world();
        let alice = join(&mut w, [6.5, -60.0, 0.5]);
        let id = armed(&mut w, MobKind::Zombie, IRON, [0.5, -60.0, 0.5]);
        let mut looks = levitas_world::hash::HashSet::default();
        run(&mut w, 60, |w| {
            looks.extend(w.mobs[&id].spear.as_ref().and_then(|c| c.looked));
            false
        });
        assert!(w.players.contains_key(&alice));
        assert!((1..=7).contains(&looks.len()), "{looks:?}");
    }

    #[test]
    fn it_pushes_primed_tnt() {
        let mut w = flat_world();
        let id = armed(&mut w, MobKind::Zombie, IRON, [0.5, -60.0, 0.5]);
        let pig = add(&mut w, MobKind::Spider, [3.5, -60.0, 0.5]);
        w.prime_tnt(BlockPos::new(2, -60, 0), 80);
        let mut mob = w.mobs.remove(&id).unwrap();
        mob.age = -1; // low enough to hit it
        w.mobs.insert(id, mob);
        one_strike(&mut w, id, pig, 0, 2.4);
        assert!(w.tnt.values().all(|t| t.velocity()[0] > 0.3));
    }

    #[test]
    fn a_horseman_gallops_at_its_target_past_it_and_back() {
        let mut w = flat_world();
        let alice = join(&mut w, [0.5, -60.0, 0.5]);
        let horse = add(&mut w, MobKind::ZombieHorse, [9.5, -60.0, 0.5]);
        let zombie = armed(&mut w, MobKind::Zombie, IRON, [9.5, -60.0, 0.5]);
        super::super::jockeys::link(&mut w, zombie, horse);
        assert!(run(&mut w, 60, |w| {
            charging(&w.mobs[&zombie]) && w.mobs[&horse].jockey.as_ref().unwrap().gallop
        }));
        assert!(run(&mut w, 200, |w| w.players[&alice].health < 20.0));
        assert!(run(&mut w, 100, |w| steers(&w.mobs[&zombie]).is_some()));
        assert!(run(&mut w, 200, |w| {
            horizontal_distance(w.mobs[&horse].pos, w.players[&alice].pos) > 5.0
        }));
        assert!(!w.mobs[&horse].jockey.as_ref().unwrap().gallop || charging(&w.mobs[&zombie]));
        assert_eq!(w.mobs[&zombie].vehicle, Some(horse));
        w.players.get_mut(&alice).unwrap().health = 20.0;
        w.players.get_mut(&alice).unwrap().hurt_ticks = 0;
        assert!(
            run(&mut w, 400, |w| w.players[&alice].health < 20.0),
            "again"
        );
    }
}
