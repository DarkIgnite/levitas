//! Shulkers and their bullets.
//!
//! Behaviour follows the Minecraft Wiki (Shulker): a shulker sits fixed to a full block
//! face (its attach face: below, above or one of the four sides, so it can sit on
//! floors, ceilings and walls). It opens its shell now and then, and when a player is
//! within 16 blocks in sight it opens up and fires a bullet every 1 to 5.5 seconds.
//! Bullets home in on their target and on a hit deal 4 damage and give Levitation for
//! 10 seconds; a player can knock one out of the air. With its shell closed a shulker
//! has 20 armour. Hurt below half health it may teleport away.
//!
//! A shulker whose block face goes away first tries the other faces around it (below,
//! above, north, south, west, east) and otherwise teleports, every tick until it can
//! attach again. In a boat or minecart it sits upright, holds on to nothing and does not
//! teleport. Teleporting makes five tries at a random spot within 8 blocks: an air
//! block no other shulker sits in, next to a full face (not one tagged
//! `minecraft:shulker_does_not_teleport_to`) with room to open on the other side.
//!
//! Bullets hit any shulker in their way, even the one that fired them. A shulker hit by
//! another's bullet shoots back at it, and is not levitated. A shulker hit by a bullet
//! with its lid open that stays above half health teleports away, and if it got away a
//! new shulker of its colour appears where it was, with a chance of 100% less 20% for
//! every other shulker within 8 blocks. A shulker's colour (`Color`, 16 for the undyed
//! purple) is shown to clients and saved; in Java Edition only commands set it (dyes
//! colour shulkers in Bedrock Edition alone).

use super::mobs::{Mob, MobKind};
use super::*;
use crate::blocks::{self, Dir};
use crate::world::survival::Damage;
use levitas_registry::collision_boxes;

/// Entity data: the face it is attached to, how far its shell is open (0 to 100), its
/// colour.
const DATA_ATTACH_FACE: u8 = 16;
const DATA_PEEK: u8 = 17;
const DATA_COLOR: u8 = 18;
const SERIALIZER_BYTE: i32 = 0;
const SERIALIZER_DIRECTION: i32 = 12;
/// The colour of a shulker no dye touched.
pub const UNDYED: u8 = 16;
const RANGE: f64 = 16.0;
const BULLET_SPEED: f64 = 0.15;
const BULLET_LIFE: u32 = 300;
const BULLET_DAMAGE: f32 = 4.0;
const LEVITATION_TICKS: i32 = 200;
/// Armour of a closed shell.
const SHELL_ARMOR: f32 = 20.0;
/// Teleporting: tries, and how far each may go along every axis.
const TELEPORT_TRIES: u32 = 5;
const TELEPORT_RANGE: i32 = 8;
/// Other shulkers with at most this gap between them and it each take 20% off the chance to duplicate.
const CROWD_RANGE: f64 = 8.0;
/// What a bullet's hit counts as.
const BULLET_DAMAGE_TYPE: &str = "minecraft:mob_projectile";

/// A shulker bullet in flight.
pub struct Bullet {
    pub(super) pos: [f64; 3],
    vel: [f64; 3],
    shooter: i32,
    /// A player, or a mob (a shulker shooting back at another).
    target: i32,
    age: u32,
    /// Whether it has been out of its shooter's shell, and so can hit it.
    left_owner: bool,
}

impl Bullet {
    pub(super) fn pos(&self) -> [f64; 3] {
        self.pos
    }
}

/// What a shulker keeps of its own (`Mob::kin`): its colour.
struct Shell {
    color: u8,
}

/// A shulker's colour, 0-15 as dyes number them, or [`UNDYED`].
pub fn color(mob: &Mob) -> u8 {
    mob.kin
        .as_ref()
        .and_then(|k| k.downcast_ref::<Shell>())
        .map_or(UNDYED, |s| s.color)
}

/// Gives a shulker a colour (0-15, or [`UNDYED`]).
pub fn set_color(mob: &mut Mob, color: u8) {
    if mob.kind != MobKind::Shulker || (color == UNDYED && mob.kin.is_none()) {
        return;
    }
    mob.kin = Some(Box::new(Shell {
        color: color.min(UNDYED),
    }));
}

fn peek_data(id: i32, peek: u8) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_PEEK)
        .varint(SERIALIZER_BYTE)
        .u8(peek)
        .u8(0xFF)
}

fn attach_data(id: i32, face: u8) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_ATTACH_FACE)
        .varint(SERIALIZER_DIRECTION)
        .varint(i32::from(face))
        .u8(0xFF)
}

fn color_data(id: i32, color: u8) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_COLOR)
        .varint(SERIALIZER_BYTE)
        .u8(color)
        .u8(0xFF)
}

/// The packets showing a shulker as it is, after it spawned for someone.
pub fn spawn_extras(id: i32, mob: &Mob) -> Vec<Writer> {
    if mob.kind != MobKind::Shulker {
        return Vec::new();
    }
    let mut out = Vec::new();
    if mob.variant != 0 {
        out.push(attach_data(id, mob.variant));
    }
    if mob.charge > 0 {
        out.push(peek_data(id, mob.charge as u8));
    }
    if color(mob) != UNDYED {
        out.push(color_data(id, color(mob)));
    }
    out
}

/// Damage after a closed shell's armour (the usual armour formula, no toughness).
pub fn through_shell(mob: &Mob, damage: f32) -> f32 {
    if mob.kind != MobKind::Shulker || mob.charge > 0 {
        return damage;
    }
    let cut = (SHELL_ARMOR / 5.0)
        .max(SHELL_ARMOR - damage / 2.0)
        .min(20.0);
    damage * (1.0 - cut / 25.0)
}

/// The block a shulker sits in.
fn block_of(mob: &Mob) -> BlockPos {
    BlockPos::new(
        mob.pos[0].floor() as i32,
        mob.pos[1].floor() as i32,
        mob.pos[2].floor() as i32,
    )
}

/// The face a shulker is attached to.
fn attach_face(mob: &Mob) -> Dir {
    Dir::from_face(i32::from(mob.variant)).unwrap_or(Dir::Down)
}

/// The middle of a shulker's block.
fn centre(mob: &Mob) -> [f64; 3] {
    let b = block_of(mob);
    [
        f64::from(b.x) + 0.5,
        f64::from(b.y) + 0.5,
        f64::from(b.z) + 0.5,
    ]
}

/// Whether a point is inside a shulker's shell (its block, grown a little).
fn inside(mob: &Mob, at: [f64; 3]) -> bool {
    let c = centre(mob);
    (0..3).all(|i| (at[i] - c[i]).abs() <= 0.6)
}

fn bullet_spawn(id: i32, b: &Bullet) -> Writer {
    Writer::packet(clientbound::ADD_ENTITY)
        .varint(id)
        .uuid(id as u128)
        .varint(entity_type::SHULKER_BULLET)
        .f64(b.pos[0])
        .f64(b.pos[1])
        .f64(b.pos[2])
        .lp_vec3(b.vel)
        .u8(0)
        .u8(0)
        .u8(0)
        .varint(b.shooter)
}

fn bullet_sync(id: i32, b: &Bullet) -> Writer {
    Writer::packet(clientbound::ENTITY_POSITION_SYNC)
        .varint(id)
        .varint(0)
        .f64(b.pos[0])
        .f64(b.pos[1])
        .f64(b.pos[2])
        .f32(0.0)
        .f32(0.0)
        .bool(false)
}

impl World {
    /// A shulker's turn: hold on to its block (or teleport away), open up at players
    /// (or a shulker that shot it) in sight and shoot at them, otherwise open and close
    /// now and then.
    pub(super) fn tick_shulker(&mut self, id: i32, mob: &mut Mob) {
        if !self.shulker_holds_on(id, mob) {
            return;
        }
        mob.attack_cooldown = mob.attack_cooldown.saturating_sub(1);
        let eye = centre(mob);
        let close =
            |at: [f64; 3]| (0..3).map(|i| (at[i] - eye[i]).powi(2)).sum::<f64>().sqrt() <= RANGE;
        // A shulker that shot it is shot back at while it is around.
        let foe = mob
            .prey
            .and_then(|sid| self.mobs.get(&sid).map(|m| (sid, m)))
            .filter(|(_, m)| m.alive() && m.kind == MobKind::Shulker)
            .map(|(sid, m)| (sid, centre(m)))
            .filter(|&(_, at)| close(at));
        if foe.is_none() {
            mob.prey = None;
        }
        let target = foe.or_else(|| {
            self.players
                .iter()
                .filter(|(_, p)| p.alive && p.survival())
                .map(|(&pid, p)| (pid, [p.pos[0], p.pos[1] + 1.0, p.pos[2]]))
                .filter(|&(_, at)| close(at) && self.line_of_sight(eye, at))
                .min_by(|a, b| {
                    let d = |q: [f64; 3]| (0..3).map(|i| (q[i] - eye[i]).powi(2)).sum::<f64>();
                    d(a.1).total_cmp(&d(b.1))
                })
        });
        let peek = match target {
            Some(_) => 30,
            // Now and then it opens up for a look, and closes again.
            None if mob.charge == 0 && self.rng.below(200) == 0 => 30,
            None if mob.charge > 0 && self.rng.below(60) == 0 => 0,
            None => mob.charge,
        };
        if peek != mob.charge {
            mob.charge = peek;
            self.send_to_viewers(mob, peek_data(id, peek as u8));
            let sound = if peek > 0 {
                "minecraft:entity.shulker.open"
            } else {
                "minecraft:entity.shulker.close"
            };
            self.play_sound_at(sound, mob.pos, 1.0, 1.0, None);
        }
        let Some((pid, _)) = target else {
            return;
        };
        if foe.is_none() {
            mob.hunting = Some(pid);
        }
        if mob.attack_cooldown > 0 {
            return;
        }
        mob.attack_cooldown = 20 + self.rng.below(10) * 10;
        // Out of the open side of its shell.
        let out = attach_face(mob).opposite().step();
        let bullet = Bullet {
            pos: [0, 1, 2].map(|i| eye[i] + f64::from(out[i]) * 0.5),
            vel: out.map(|o| f64::from(o) * BULLET_SPEED),
            shooter: id,
            target: pid,
            age: 0,
            left_owner: false,
        };
        let bid = next_entity_id();
        self.broadcast(bullet_spawn(bid, &bullet), None);
        self.bullets.insert(bid, bullet);
        self.play_sound_at("minecraft:entity.shulker.shoot", mob.pos, 2.0, 1.0, None);
    }

    /// The face a shulker in `at` could attach to: the first full face around it
    /// (below, above, north, south, west, east) with room to open on the other side.
    fn shulker_face(&self, at: BlockPos) -> Option<Dir> {
        Dir::ALL.into_iter().find(|&dir| self.shulker_fits(at, dir))
    }

    /// Whether a shulker in `at` can sit on the face in direction `dir`: a full face,
    /// and room to open on the other side.
    fn shulker_fits(&self, at: BlockPos, dir: Dir) -> bool {
        self.loaded_block(blocks::offset(at, dir))
            .is_some_and(|s| blocks::sturdy(s, dir.opposite()))
            && self
                .loaded_block(blocks::offset(at, dir.opposite()))
                .is_some_and(|s| collision_boxes(s).is_empty())
    }

    /// A shulker keeps to its face, moves to another face of its block, or teleports
    /// away when it has none. Returns whether it is still where it was.
    fn shulker_holds_on(&mut self, id: i32, mob: &mut Mob) -> bool {
        if mob.vehicle.is_some() {
            if attach_face(mob) != Dir::Down {
                mob.variant = Dir::Down as u8;
                self.send_to_viewers(mob, attach_data(id, mob.variant));
            }
            return true;
        }
        let at = block_of(mob);
        let Some(here) = self.loaded_block(at) else {
            return true; // its chunk is going away
        };
        if is_air(here) && self.shulker_fits(at, attach_face(mob)) {
            return true;
        }
        if is_air(here) {
            if let Some(dir) = self.shulker_face(at) {
                mob.variant = dir as u8;
                self.send_to_viewers(mob, attach_data(id, mob.variant));
                return true;
            }
        }
        self.shulker_teleport(id, mob);
        false
    }

    /// Whether a mob or player is in the block at `at`.
    fn entity_in(&self, at: BlockPos) -> bool {
        let low = [at.x, at.y, at.z].map(f64::from);
        let overlaps = |pos: [f64; 3], (width, height): (f64, f64)| {
            let half = width / 2.0;
            pos[0] + half > low[0]
                && pos[0] - half < low[0] + 1.0
                && pos[2] + half > low[2]
                && pos[2] - half < low[2] + 1.0
                && pos[1] + height > low[1]
                && pos[1] < low[1] + 1.0
        };
        self.mobs
            .touching([low[0] + 0.5, low[1], low[2] + 0.5])
            .map(|(_, m)| m)
            .any(|m| m.alive() && overlaps(m.pos, m.size()))
            || self
                .players
                .values()
                .any(|p| p.takes_part() && overlaps(p.pos, (0.6, 1.8)))
    }

    /// A shulker teleports to a random spot within 8 blocks it can attach to (five
    /// tries). Returns whether it went; one in a boat or minecart stays there.
    pub(super) fn shulker_teleport(&mut self, id: i32, mob: &mut Mob) -> bool {
        if mob.vehicle.is_some() {
            return false;
        }
        let from = block_of(mob);
        let span = (TELEPORT_RANGE * 2 + 1) as u32;
        for _ in 0..TELEPORT_TRIES {
            let at = BlockPos::new(
                from.x + self.rng.below(span) as i32 - TELEPORT_RANGE,
                from.y + self.rng.below(span) as i32 - TELEPORT_RANGE,
                from.z + self.rng.below(span) as i32 - TELEPORT_RANGE,
            );
            if at == from || at.y <= MIN_Y || !self.loaded_block(at).is_some_and(is_air) {
                continue;
            }
            let Some(dir) = self.shulker_face(at) else {
                continue;
            };
            let open = blocks::offset(at, dir.opposite());
            if self.entity_in(at) || self.entity_in(open) {
                continue;
            }
            let wall = self.loaded_block(blocks::offset(at, dir)).unwrap_or(0);
            if levitas_registry::block_has_tag(wall, "minecraft:shulker_does_not_teleport_to") {
                continue;
            }
            mob.pos = [
                f64::from(at.x) + 0.5,
                f64::from(at.y),
                f64::from(at.z) + 0.5,
            ];
            mob.variant = dir as u8;
            mob.charge = 0;
            self.send_to_viewers(mob, attach_data(id, mob.variant));
            self.send_to_viewers(mob, peek_data(id, 0));
            self.play_sound_at("minecraft:entity.shulker.teleport", mob.pos, 1.0, 1.0, None);
            self.game_event(
                super::vibrations::Event::Teleport,
                mob.pos,
                super::vibrations::Cause::mob(id),
            );
            return true;
        }
        false
    }

    /// A shulker took damage and lived: below half health it may teleport away; hit by
    /// a bullet with its lid open it teleports, and may leave a copy of itself behind.
    pub(super) fn shulker_hurt(&mut self, id: i32, mob: &mut Mob, damage_type: &str) {
        if mob.kind != MobKind::Shulker {
            return;
        }
        if mob.health <= mob.max_health() / 2.0 {
            if self.rng.below(4) == 0 {
                self.shulker_teleport(id, mob);
            }
            return;
        }
        if damage_type != BULLET_DAMAGE_TYPE || mob.charge == 0 {
            return;
        }
        let was = mob.pos;
        if !self.shulker_teleport(id, mob) {
            return;
        }
        let crowd = self
            .mobs
            .of([MobKind::Shulker])
            .map(|(_, m)| m)
            .filter(|m| {
                m.kind == MobKind::Shulker
                    && m.alive()
                    && (0..3).all(|i| (m.pos[i] - was[i]).abs() < CROWD_RANGE + 1.0)
            })
            .count() as f64;
        if self.rng.f64() >= 1.0 - crowd * 0.2 {
            return;
        }
        let mut copy = Mob::new(MobKind::Shulker, was, &mut self.rng);
        set_color(&mut copy, color(mob));
        let cid = next_entity_id();
        // It finds a face of its own on its first turn.
        copy.variant = self.shulker_face(block_of(&copy)).map_or(0, |d| d as u8);
        self.mobs.insert(cid, copy);
    }

    /// Where a bullet's target is: a living player's middle, or a living mob's.
    fn bullet_aim(&self, target: i32) -> Option<[f64; 3]> {
        if let Some(p) = self.players.get(&target) {
            return p.alive.then_some([p.pos[0], p.pos[1] + 0.9, p.pos[2]]);
        }
        let m = self.mobs.get(&target).filter(|m| m.alive())?;
        Some(if m.kind == MobKind::Shulker {
            centre(m)
        } else {
            [m.pos[0], m.pos[1] + m.size().1 / 2.0, m.pos[2]]
        })
    }

    /// Bullets fly after their targets, and hit shulkers in the way.
    pub(super) fn tick_bullets(&mut self) {
        let ids: Vec<i32> = self.bullets.keys().copied().collect();
        for id in ids {
            let Some(mut b) = self.bullets.remove(&id) else {
                continue;
            };
            b.age += 1;
            let Some(aim) = self.bullet_aim(b.target).filter(|_| b.age < BULLET_LIFE) else {
                self.broadcast(items::remove_entity(id), None);
                continue;
            };
            // Turning towards the target a little each tick.
            let d = [aim[0] - b.pos[0], aim[1] - b.pos[1], aim[2] - b.pos[2]];
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-6);
            for (v, d) in b.vel.iter_mut().zip(d) {
                *v = *v * 0.8 + d / len * BULLET_SPEED * 0.2;
            }
            let next = [0, 1, 2].map(|i| b.pos[i] + b.vel[i]);
            let shooter_inside = self.mobs.get(&b.shooter).is_some_and(|m| inside(m, next));
            b.left_owner |= !shooter_inside;
            let in_the_way = self
                .mobs
                .of([MobKind::Shulker])
                .filter(|&(&mid, m)| {
                    m.kind == MobKind::Shulker
                        && m.alive()
                        && (mid != b.shooter || b.left_owner)
                        && inside(m, next)
                })
                .map(|(&mid, _)| mid)
                .next();
            if let Some(hit) = in_the_way.filter(|&hit| hit != b.target) {
                self.bullet_hits(id, &b, hit);
                continue;
            }
            if len < 0.8 || in_the_way.is_some() {
                self.bullet_hits(id, &b, b.target);
                continue;
            }
            let cell = BlockPos::new(
                next[0].floor() as i32,
                next[1].floor() as i32,
                next[2].floor() as i32,
            );
            if self.shoot_knot(next)
                || self
                    .loaded_block(cell)
                    .is_none_or(|s| !collision_boxes(s).is_empty())
            {
                self.projectile_landed(b.pos, b.vel, false, b.shooter);
                self.play_sound_at("minecraft:entity.shulker_bullet.hit", b.pos, 1.0, 1.0, None);
                self.broadcast(items::remove_entity(id), None);
                continue;
            }
            b.pos = next;
            self.broadcast(bullet_sync(id, &b), None);
            self.bullets.insert(id, b);
        }
    }

    /// A bullet strikes a player or a mob: damage and Levitation (not for shulkers,
    /// which turn on the shulker that shot it instead).
    fn bullet_hits(&mut self, id: i32, b: &Bullet, hit: i32) {
        let missile = super::deeds::Missile {
            id,
            name: "minecraft:shulker_bullet",
            pos: b.pos,
            kind: BULLET_DAMAGE_TYPE,
            owner: None,
        };
        self.with_missile(missile, |w| w.bullet_strikes(id, b, hit));
    }

    fn bullet_strikes(&mut self, id: i32, b: &Bullet, hit: i32) {
        self.broadcast(items::remove_entity(id), None);
        self.play_sound_at("minecraft:entity.shulker_bullet.hit", b.pos, 1.0, 1.0, None);
        if !self.players.contains_key(&hit) {
            let away = [b.vel[0], b.vel[2]];
            let len = away[0].hypot(away[1]).max(1e-6);
            self.hit_mob(
                hit,
                BULLET_DAMAGE,
                None,
                [away[0] / len, away[1] / len],
                BULLET_DAMAGE_TYPE,
            );
            if let Some(m) = self.mobs.get_mut(&hit) {
                if m.kind == MobKind::Shulker && hit != b.shooter {
                    m.prey = Some(b.shooter);
                }
            }
            return;
        }
        if self.damage_from(hit, BULLET_DAMAGE, Damage::Mob("Shulker"), Some(b.shooter)) {
            self.add_effect(
                hit,
                levitas_registry::Effect {
                    id: levitas_registry::mob_effect::LEVITATION,
                    duration: LEVITATION_TICKS,
                    amplifier: 0,
                },
            );
        }
    }

    /// A player knocks a bullet out of the air. Returns whether `target` was a bullet.
    pub(super) fn hit_bullet(&mut self, target: i32) -> bool {
        let Some(b) = self.bullets.remove(&target) else {
            return false;
        };
        self.broadcast(items::remove_entity(target), None);
        self.play_sound_at(
            "minecraft:entity.shulker_bullet.hurt",
            b.pos,
            1.0,
            1.0,
            None,
        );
        true
    }

    /// Bullets in flight, for a player who just arrived.
    pub(super) fn bullet_packets(&self) -> Vec<Writer> {
        self.bullets
            .iter()
            .map(|(&id, b)| bullet_spawn(id, b))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shulkers_shoot_bullets_that_levitate_their_target() {
        let dir = std::env::temp_dir().join(format!(
            "levitas-shulker-{}-{}",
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
        let profile = crate::connection::Profile {
            name: "Alice".to_owned(),
            uuid: 3,
            properties: Vec::new(),
        };
        w.players
            .insert(alice, Player::new(profile, out, [6.5, -60.0, 0.5]));
        let id = next_entity_id();
        let mut shulker = Mob::new(MobKind::Shulker, [0.5, -60.0, 0.5], &mut w.rng);
        w.tick_shulker(id, &mut shulker);
        assert!(shulker.charge > 0, "opens up at Alice");
        assert_eq!(w.bullets.len(), 1);
        for _ in 0..200 {
            w.tick_bullets();
            if w.bullets.is_empty() {
                break;
            }
        }
        assert!(w.bullets.is_empty(), "the bullet found her");
        assert!(w.players[&alice].health < 20.0);
        assert!(w.players[&alice]
            .effect(levitas_registry::mob_effect::LEVITATION)
            .is_some());
    }

    fn flat_world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-shulker-{}-{}",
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

    #[test]
    fn shulkers_attach_to_walls_and_ceilings() {
        let mut w = flat_world();
        let at = BlockPos::new(0, -50, 0);
        for dir in Dir::ALL {
            let wall = blocks::offset(at, dir);
            w.set_block(wall, block::STONE);
            let mut m = Mob::new(MobKind::Shulker, [0.5, -50.0, 0.5], &mut w.rng);
            m.variant = dir.opposite() as u8;
            assert!(w.shulker_holds_on(1, &mut m), "{dir:?}");
            assert_eq!(attach_face(&m), dir);
            let saved = Mob::from_nbt(&m.to_nbt(), &mut w.rng).unwrap();
            assert_eq!(attach_face(&saved), dir);
            w.set_block(wall, block::AIR);
        }
        // With nothing to hold on to it goes elsewhere, attached to something there.
        let mut m = Mob::new(MobKind::Shulker, [0.5, -57.0, 0.5], &mut w.rng);
        for _ in 0..500 {
            if w.shulker_holds_on(1, &mut m) {
                break;
            }
        }
        assert!(w.shulker_fits(block_of(&m), attach_face(&m)));
    }

    #[test]
    fn shulkers_keep_their_colour() {
        let mut w = flat_world();
        let mut m = Mob::new(MobKind::Shulker, [0.5, -60.0, 0.5], &mut w.rng);
        assert_eq!(m.to_nbt().int("Color"), Some(16));
        assert!(spawn_extras(1, &m).is_empty());
        set_color(&mut m, 5);
        let back = Mob::from_nbt(&m.to_nbt(), &mut w.rng).unwrap();
        assert_eq!(color(&back), 5);
        assert_eq!(spawn_extras(1, &back).len(), 1, "clients are told");
    }

    #[test]
    fn a_shulker_hit_by_a_bullet_leaves_a_copy_of_its_colour() {
        // How many shulkers there are after one is hit, over many tries.
        let try_out = |peek: i32, others: usize, damage_type: &str| {
            let mut w = flat_world();
            let mut copies = 0;
            for _ in 0..40 {
                w.mobs.clear();
                for i in 0..others {
                    let at = [f64::from(i as i32) - 1.5, -60.0, 4.5];
                    let m = Mob::new(MobKind::Shulker, at, &mut w.rng);
                    w.mobs.insert(next_entity_id(), m);
                }
                let id = next_entity_id();
                let mut m = Mob::new(MobKind::Shulker, [0.5, -60.0, 0.5], &mut w.rng);
                m.charge = peek;
                set_color(&mut m, 3);
                w.mobs.insert(id, m);
                w.hit_mob(id, 4.0, None, [1.0, 0.0], damage_type);
                if w.mobs.len() > others + 1 {
                    copies += 1;
                    let blue = w.mobs.values().filter(|m| color(m) == 3).count();
                    assert_eq!(blue, 2, "the copy has its colour");
                    assert_ne!(w.mobs[&id].pos, [0.5, -60.0, 0.5], "it teleported");
                }
            }
            copies
        };
        assert!(try_out(30, 0, BULLET_DAMAGE_TYPE) > 0);
        assert_eq!(try_out(0, 0, BULLET_DAMAGE_TYPE), 0, "closed");
        assert_eq!(try_out(30, 0, "minecraft:player_attack"), 0, "no bullet");
        assert_eq!(try_out(30, 5, BULLET_DAMAGE_TYPE), 0, "too crowded");
    }

    #[test]
    fn a_shulker_in_a_boat_sits_upright_and_stays() {
        let mut w = flat_world();
        // The boat floats: the shulker's block is water, with no face to hold on to.
        w.set_block(BlockPos::new(0, -50, 0), block::WATER);
        let id = next_entity_id();
        let mut m = Mob::new(MobKind::Shulker, [0.5, -50.0, 0.5], &mut w.rng);
        m.vehicle = Some(next_entity_id());
        m.variant = Dir::Up as u8;
        for _ in 0..50 {
            assert!(w.shulker_holds_on(id, &mut m));
            assert!(!w.shulker_teleport(id, &mut m));
        }
        assert_eq!(m.pos, [0.5, -50.0, 0.5]);
        assert_eq!(attach_face(&m), Dir::Down);
        // A bullet leaves no copy behind either.
        m.charge = 30;
        w.shulker_hurt(id, &mut m, BULLET_DAMAGE_TYPE);
        assert!(w.mobs.is_empty());
        // Out of it, it goes looking for a face again.
        m.vehicle = None;
        assert!(!w.shulker_holds_on(id, &mut m));
    }

    #[test]
    fn a_closed_shell_takes_far_less_damage() {
        let mut rng = Rng::new(1);
        let mut shulker = Mob::new(MobKind::Shulker, [0.5, -60.0, 0.5], &mut rng);
        shulker.charge = 0;
        assert!(
            (through_shell(&shulker, 10.0) - 4.0).abs() < 1e-4,
            "{}",
            through_shell(&shulker, 10.0)
        );
        shulker.charge = 30;
        assert_eq!(through_shell(&shulker, 10.0), 10.0);
    }
}
