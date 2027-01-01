//! Hostile mobs: hunting players, spawning in the dark, burning in daylight and
//! despawning far from players.
//!
//! Behaviour follows the Minecraft Wiki: monsters spawn where the block light is 0 and
//! the sky light (dimmed at night) is low, at least 24 blocks from any player, up to 70
//! around each player. They despawn at once beyond 128 blocks and now and then beyond 32.
//! Zombies burn in sunlight; spiders only hunt in the dark; creepers hiss for 1.5
//! seconds next to their target and explode.

use levitas_registry::collision_boxes;

use super::arrows::Shot;
use super::conditions::Subject;
use super::mobs::{Mob, MobKind};
use super::*;
use crate::blocks::fluid::{fluid_at, Fluid};
use crate::blocks::{sturdy, Dir};
use crate::world::survival::Damage;

/// Most monsters around one player.
/// Ticks awake (three days) before phantoms come.
const PHANTOM_AWAKE: i32 = 72_000;
pub(super) const MONSTER_CAP: usize = 70;
/// Monsters spawn this many chunks around players, whatever the view distance.
const MOB_SPAWN_CHUNKS: i32 = 8;
/// Monsters never spawn this close to a player.
pub(super) const SPAWN_DISTANCE: f64 = 24.0;
/// Spawn attempts per player per tick.
const SPAWN_ATTEMPTS: usize = 3;
/// Ticks between two melee attacks.
const ATTACK_TICKS: u32 = 20;
/// Ticks a creeper hisses before exploding, and how far its target may get away.
const FUSE_TICKS: u32 = 30;
const FUSE_CANCEL_DISTANCE: f64 = 7.0;
const CREEPER_POWER: f32 = 3.0;
const KNOCKBACK: f64 = 0.4;
/// Skeletons: how close they come, how far they shoot, ticks between shots, and how
/// fast and how wildly (on Normal difficulty) their arrows fly.
const SKELETON_KEEP_DISTANCE: f64 = 12.0;
const SKELETON_RANGE: f64 = 15.0;
const SKELETON_SHOT_TICKS: u32 = 60;
const SKELETON_SHOT_TICKS_HARD: u32 = 40;
/// Closer than this, archers back off.
const BACK_OFF: f64 = 4.0;
/// How long a skeleton circles one way.
const CIRCLE_TICKS: u64 = 60;
/// A monster this long without a player within 32 blocks may despawn.
const UNSEEN_TICKS: u32 = 600;
const SKELETON_ARROW_SPEED: f64 = 1.6;
const SKELETON_INACCURACY: f64 = 6.0;

const DATA_FLAGS: u8 = 0;
const ON_FIRE: u8 = 0x01;
const DATA_CREEPER_SWELL: u8 = 16;
const DATA_CREEPER_POWERED: u8 = 17;
const SERIALIZER_BOOLEAN: i32 = 8;
const SERIALIZER_BYTE: i32 = 0;
const SERIALIZER_INT: i32 = 1;

/// Whether two points are at most `range` blocks apart, height aside: the same answer as
/// [`horizontal_distance`] gives, which only close calls need.
fn within(a: [f64; 3], b: [f64; 3], range: f64) -> bool {
    let (dx, dz) = (a[0] - b[0], a[2] - b[2]);
    let (d, r) = (dx * dx + dz * dz, range * range);
    if (d - r).abs() > r * 1e-9 {
        d < r
    } else {
        horizontal_distance(a, b) <= range
    }
}

/// Whether a mob counts against the cap of monsters. Those that stay for good do not, as in
/// vanilla.
pub(super) fn counts(m: &Mob) -> bool {
    (m.kind.is_monster() || super::camels::wild_husk(m)) && !m.persistent && m.name.is_none()
}

impl World {
    /// How much the night (and rain) dims sky light: 0 at noon up to 11 at midnight.
    pub(super) fn sky_darken(&self) -> i32 {
        let of = (
            self.day_time,
            self.weather.rain_level.to_bits(),
            self.weather.thunder_level.to_bits(),
        );
        let (last, darken) = self.darkened.get();
        if last == of {
            return darken;
        }
        let darken = self.work_out_sky_darken();
        self.darkened.set((of, darken));
        darken
    }

    fn work_out_sky_darken(&self) -> i32 {
        // The sun's angle as the client computes it from the time of day.
        let d = ((self.day_time.rem_euclid(24_000) as f64) / 24_000.0 - 0.25).rem_euclid(1.0);
        let e = 0.5 - (d * std::f64::consts::PI).cos() / 2.0;
        let angle = (d * 2.0 + e) / 3.0;
        let mut light = 1.0 - ((angle * std::f64::consts::TAU).cos() * 2.0 + 0.5).clamp(0.0, 1.0);
        light = 1.0 - light;
        light *= 1.0 - f64::from(self.weather.rain_level) * 5.0 / 16.0;
        light *= 1.0 - f64::from(self.weather.rain_level * self.weather.thunder_level) * 5.0 / 16.0;
        ((1.0 - light) * 11.0) as i32
    }

    /// Sky light and block light at a block, if its chunk is loaded.
    pub(super) fn light_at(&self, pos: BlockPos) -> Option<(u8, u8)> {
        let (sky, block) = self.raw_light_at(pos)?;
        Some((if self.dimension.has_sky() { sky } else { 0 }, block))
    }

    pub(super) fn raw_light_at(&self, pos: BlockPos) -> Option<(u8, u8)> {
        if !(MIN_Y..=MAX_Y).contains(&pos.y) {
            return Some((15, 0));
        }
        let chunk = self.chunks.get(&pos.chunk())?;
        let section = ((pos.y - MIN_Y) >> 4) as usize + 1;
        let (x, y, z) = (
            (pos.x & 15) as usize,
            (pos.y & 15) as usize,
            (pos.z & 15) as usize,
        );
        Some((
            chunk.light.sky[section].get(x, y, z),
            chunk.light.block[section].get(x, y, z),
        ))
    }

    /// The light level a mob sees at `pos`: block light, or sky light dimmed by night.
    pub(super) fn light_level(&self, pos: BlockPos) -> i32 {
        let (sky, block) = self.light_at(pos).unwrap_or((0, 0));
        (i32::from(sky) - self.sky_darken()).max(i32::from(block))
    }

    /// A monster picks and chases its target, and attacks when close. Returns whether
    /// the monster is gone (a creeper that exploded).
    pub(super) fn hunt(&mut self, id: i32, mob: &mut Mob) -> bool {
        mob.attack_cooldown = mob.attack_cooldown.saturating_sub(1);
        // A mob that hurt it comes before any player (`grudges.rs`).
        let grudge = super::grudges::held(self, mob);
        // Creepers and phantoms keep away from cats, skeletons from wolves (`cats.rs`).
        if super::cats::keeps_away(self, mob) {
            return false;
        }
        if mob.kind == MobKind::Enderman {
            self.enderman_senses(id, mob);
        }
        // Zombified piglins and endermen leave players alone unless angered.
        if matches!(mob.kind, MobKind::ZombifiedPiglin | MobKind::Enderman) {
            mob.anger = mob.anger.saturating_sub(1);
            if mob.anger == 0 && grudge.is_none() {
                mob.hunting = None;
                return false;
            }
        }
        if super::piglins::is_piglin(mob.kind) {
            mob.anger = mob.anger.saturating_sub(1);
        }
        let range = mob.follow_range();
        let head = BlockPos::new(
            mob.pos[0].floor() as i32,
            (mob.pos[1] + mob.size().1 * 0.85).floor() as i32,
            mob.pos[2].floor() as i32,
        );
        let still_valid = mob
            .hunting
            .and_then(|pid| self.players.get(&pid))
            .is_some_and(|p| {
                p.alive && p.survival() && horizontal_distance(p.pos, mob.pos) <= range
            })
            && !mob.hunting.is_some_and(|pid| self.piglin_spares(mob, pid));
        if !still_valid {
            super::anger::lost_sight(self, id, mob, mob.hunting);
            mob.hunting = None;
        }
        // Spiders only turn hostile in the dark (unless something provoked them).
        let hostile = mob.kind.family() != MobKind::Spider || self.light_level(head) <= 7;
        if mob.hunting.is_none() && hostile && grudge.is_none() && !super::anger::waiting(self, id)
        {
            mob.hunting = self
                .players
                .iter()
                .filter(|(&pid, p)| p.alive && p.survival() && !self.piglin_spares(mob, pid))
                .filter(|(&pid, _)| !self.is_ally(mob, pid))
                .map(|(&pid, p)| (pid, horizontal_distance(p.pos, mob.pos)))
                .filter(|&(_, d)| d <= range)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(pid, _)| pid);
        }
        if super::axolotls::hunted_by(self, id, mob) {
            return false;
        }
        let mut target_is_mob = false;
        let (target, distance, dy) = if let Some(pid) = mob.hunting {
            let target = self.players[&pid].pos;
            let distance = horizontal_distance(target, mob.pos);
            let dy = target[1] - mob.pos[1];
            (target, distance, dy)
        } else if mob.kind.is_raider()
            || mob.kind.family() == MobKind::Zombie
            || mob.kind == MobKind::ZombieVillager
            || grudge.is_some()
        {
            let prey_valid = mob
                .prey
                .and_then(|mid| self.mobs.get(&mid))
                .is_some_and(|m| {
                    m.alive()
                        && (matches!(m.kind, MobKind::Villager | MobKind::IronGolem)
                            || mob.prey == grudge)
                        && horizontal_distance(m.pos, mob.pos) <= range
                });
            if !prey_valid {
                mob.prey = self
                    .mobs
                    .of([MobKind::Villager, MobKind::IronGolem])
                    .filter(|(_, m)| {
                        m.alive() && matches!(m.kind, MobKind::Villager | MobKind::IronGolem)
                    })
                    .filter(|(&mid, _)| !self.is_ally(mob, mid))
                    .map(|(&mid, m)| (mid, horizontal_distance(m.pos, mob.pos)))
                    .filter(|&(_, d)| d <= range)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(mid, _)| mid);
            }
            if let Some(mid) = mob.prey {
                target_is_mob = true;
                let target = self.mobs[&mid].pos;
                let distance = horizontal_distance(target, mob.pos);
                let dy = target[1] - mob.pos[1];
                (target, distance, dy)
            } else {
                return false;
            }
        } else {
            if mob.fuse.take().is_some() {
                self.send_to_viewers(mob, creeper_swell(id, false));
            }
            return false;
        };
        mob.head_yaw = yaw_towards(mob.pos, target);
        // Those with a spear charge with it (`spears.rs`).
        let foe = mob.prey.filter(|_| target_is_mob).or(mob.hunting);
        if foe.is_some_and(|foe| super::spears::fight(self, id, mob, foe)) {
            return false;
        }
        if super::jockeys::mount_of(mob).is_some() {
            // A rider's mount finds the way (spiders' paths go up walls, `spiders.rs`).
            mob.target = Some(([target[0], target[2]], 20));
        } else if mob.kind.family() == MobKind::MagmaCube || mob.kind.flies() {
            // Magma cubes hop towards their prey, ghasts and blazes fly.
        } else if super::spears::makes_room(mob, target) {
            // Too near to strike with its spear.
        } else {
            let goal = BlockPos::new(
                target[0].floor() as i32,
                (target[1] + 0.01).floor() as i32,
                target[2].floor() as i32,
            );
            self.follow_path(mob, goal);
        }

        if mob.kind == MobKind::Creeper {
            if mob.fuse.is_none() && distance < 3.0 && dy.abs() < 2.0 {
                mob.fuse = Some(0);
                self.send_to_viewers(mob, creeper_swell(id, true));
                self.play_sound_at("minecraft:entity.creeper.primed", mob.pos, 1.0, 0.5, None);
                self.game_event(
                    super::vibrations::Event::PrimeFuse,
                    mob.pos,
                    super::vibrations::Cause::mob(id),
                );
            } else if mob.fuse.is_some() && distance > FUSE_CANCEL_DISTANCE {
                mob.fuse = None;
                self.send_to_viewers(mob, creeper_swell(id, false));
            }
            if let Some(fuse) = mob.fuse.as_mut() {
                mob.target = None; // stands still while hissing
                *fuse += 1;
                if *fuse >= FUSE_TICKS {
                    self.send_to_viewers(mob, items::remove_entity(id));
                    let power = if mob.powered {
                        CREEPER_POWER * 2.0
                    } else {
                        CREEPER_POWER
                    };
                    self.head_due = mob.powered;
                    self.explode(mob.pos, power, "Creeper");
                    self.head_due = false;
                    return true;
                }
            }
            return false;
        }

        // Without a bow a skeleton charges and strikes (below).
        if mob.kind.family() == MobKind::Skeleton
            && super::equipment::holds(mob, super::equipment::MAIN_HAND, "minecraft:bow")
        {
            self.shoot_at(id, mob, target, distance);
            return false;
        }
        let crossbow_piglin = mob.kind == MobKind::Piglin
            && super::piglins::weapon(mob) == Some("minecraft:crossbow");
        if mob.kind == MobKind::Pillager || crossbow_piglin {
            if mob.attack_cooldown == 0 && distance <= 16.0 {
                self.shoot_at(id, mob, target, distance);
                self.play_sound_at("minecraft:item.crossbow.shoot", mob.pos, 1.0, 1.0, None);
                mob.attack_cooldown = 40;
            }
            return false;
        }
        if mob.kind == MobKind::Evoker {
            if mob.attack_cooldown == 0 && distance <= 24.0 {
                mob.attack_cooldown = 60;
                self.cast_evoker_fangs(id, mob.pos, target);
                self.play_sound_at(
                    "minecraft:entity.evoker.cast_spell",
                    mob.pos,
                    1.0,
                    1.0,
                    None,
                );
            }
            return false;
        }
        if mob.kind == MobKind::Witch {
            self.witch_attack(id, mob, target, distance);
            return false;
        }
        if matches!(mob.kind, MobKind::Guardian | MobKind::ElderGuardian) {
            self.guardian_attack(id, mob, target, target_is_mob);
            return false;
        }
        if mob.kind == MobKind::Ghast {
            self.ghast_attack(id, mob, target);
            return false;
        }
        // An enderman far from its prey now and then teleports closer.
        if mob.kind == MobKind::Enderman && distance > 12.0 && self.rng.below(40) == 0 {
            self.teleport_enderman(mob, target, 8.0);
        }
        if mob.kind == MobKind::Blaze && distance > 2.0 {
            self.blaze_attack(id, mob, target, distance);
            return false;
        }

        let (width, _) = mob.size();
        let mut reach = ((width * 2.0).powi(2) + 0.6).sqrt();
        // A rider strikes down at what stands beside its mount, past its flank.
        let mut above_ground = 0.0;
        if let Some(mount) = super::jockeys::mount_of(mob).and_then(|m| self.mobs.get(&m)) {
            reach += mount.size().0 / 2.0;
            above_ground = (mob.pos[1] - mount.pos[1]).max(0.0);
        }
        // A spear in any other hands jabs from further off, but not close by.
        let jab = super::spears::jab_range(mob);
        if jab.map_or(distance <= reach, |(near, far)| {
            (near..=far).contains(&distance)
        }) && dy < 1.5
            && dy > -1.5 - above_ground
            && mob.attack_cooldown == 0
            && mob.attack_damage() > 0.0
        {
            mob.attack_cooldown = ATTACK_TICKS;
            self.send_to_viewers(mob, super::swing(id, 0));
            if jab.is_some() {
                super::spears::jabbed(self, mob);
            }
            if mob.kind == MobKind::Ravager {
                self.play_sound_at("minecraft:entity.ravager.attack", mob.pos, 1.0, 1.0, None);
            }
            let knock = if mob.kind == MobKind::Ravager {
                1.5
            } else {
                KNOCKBACK
            };
            let damage = mob.attack_damage();
            if target_is_mob {
                if let Some(mid) = mob.prey {
                    if let Some(mut target_mob) = self.mobs.remove(&mid) {
                        let will_kill = target_mob.health - damage <= 0.0;
                        if will_kill && self.infects(mob.kind, target_mob.kind) {
                            self.infect(mid, target_mob);
                        } else {
                            let by = if jab.is_some() {
                                "minecraft:spear"
                            } else {
                                "mob"
                            };
                            self.hurt_mob(mid, &mut target_mob, damage, by);
                            // Dead ones too: their death plays out and clients drop them.
                            self.mobs.insert(mid, target_mob);
                        }
                    }
                }
            } else if let Some(pid) = mob.hunting {
                let name = mob.kind.display();
                let by = if jab.is_some() {
                    Damage::Spear(name)
                } else {
                    Damage::Mob(name)
                };
                let hurt = self.damage_from(pid, damage, by, Some(id));
                // A blocked blow pushes nobody.
                if hurt {
                    let yaw = f64::from(yaw_towards(mob.pos, target)).to_radians();
                    self.push_player(pid, [-yaw.sin() * knock, 0.36, yaw.cos() * knock]);
                    if let Some(effect) = melee_effect(mob.kind, crate::rules::difficulty()) {
                        self.add_effect(pid, effect);
                    }
                }
            }
        }
        false
    }

    /// Whether a villager `killer` kills turns: only for zombies, never on Easy, half
    /// the time on Normal, always on Hard.
    pub(super) fn infects(&mut self, killer: MobKind, victim: MobKind) -> bool {
        victim == MobKind::Villager
            && (killer.family() == MobKind::Zombie || killer == MobKind::ZombieVillager)
            && match crate::rules::difficulty() {
                crate::rules::Difficulty::Hard => true,
                crate::rules::Difficulty::Normal => self.rng.below(2) == 0,
                _ => false,
            }
    }

    /// A villager killed by a zombie turns into a zombie villager.
    pub(super) fn infect(&mut self, mid: i32, mut target_mob: Mob) {
        let pos = target_mob.pos;
        let mut villager = target_mob.villager.take();
        if let Some(v) = villager.as_mut() {
            v.customer = None;
        }
        let mut zv = Mob::new(MobKind::ZombieVillager, pos, &mut self.rng);
        zv.villager = villager;
        // The same creature, turned.
        zv.uuid = target_mob.uuid;
        zv.name = target_mob.name;
        zv.age = target_mob.age;
        zv.yaw = target_mob.yaw;
        // It stays in its boat or minecart, or on its mount.
        zv.vehicle = target_mob.vehicle;
        zv.jockey = target_mob.jockey.take();
        zv.viewers = std::mem::take(&mut target_mob.viewers);
        self.send_to_viewers(&zv, items::remove_entity(mid));
        for p in zv.spawn_packets(mid) {
            self.send_to_viewers(&zv, p);
        }
        super::jockeys::show_seated(self, &zv);
        self.play_sound_at(
            "minecraft:entity.zombie_villager.converted",
            pos,
            1.0,
            1.0,
            None,
        );
        self.mobs.insert(mid, zv);
    }

    /// Whether a monster may appear at `pos`: husks, strays and parched only where the sky
    /// is open.
    pub(super) fn sky_allows(&self, kind: MobKind, pos: BlockPos) -> bool {
        !matches!(kind, MobKind::Husk | MobKind::Stray | MobKind::Parched)
            || self.light_at(pos).is_some_and(|(sky, _)| sky >= 15)
    }

    fn witch_attack(&mut self, id: i32, mob: &mut Mob, target: [f64; 3], distance: f64) {
        if mob.attack_cooldown > 0 {
            return;
        }
        if mob.health < 15.0 && self.rng.below(4) == 0 {
            mob.health = (mob.health + 4.0).min(mob.kind.max_health());
            self.play_sound_at("minecraft:entity.witch.drink", mob.pos, 1.0, 1.0, None);
            mob.attack_cooldown = 30;
            return;
        }
        mob.attack_cooldown = 45;
        let potion = if distance > 8.0 {
            crate::potions::id("slowness").unwrap_or(0)
        } else if distance <= 3.0 {
            crate::potions::id("weakness").unwrap_or(0)
        } else {
            crate::potions::id("harming").unwrap_or(0)
        };

        let dx = target[0] - mob.pos[0];
        let dy = target[1] - (mob.pos[1] + 1.6);
        let dz = target[2] - mob.pos[2];
        let horiz = dx.hypot(dz).max(0.1);
        let speed = 0.75;
        let vx = (dx / horiz) * speed;
        let vy = (dy / horiz) * speed + 0.2;
        let vz = (dz / horiz) * speed;

        self.throw_splash_potion(
            id,
            [mob.pos[0], mob.pos[1] + 1.6, mob.pos[2]],
            [vx, vy, vz],
            potion,
        );
    }

    /// An enderman turns on a player who looks it in the eyes (unless they wear a carved
    /// pumpkin), and teleports away from water.
    fn enderman_senses(&mut self, id: i32, mob: &mut Mob) {
        let head = [mob.pos[0], mob.pos[1] + 2.55, mob.pos[2]];
        let feet = BlockPos::new(
            mob.pos[0].floor() as i32,
            mob.pos[1].floor() as i32,
            mob.pos[2].floor() as i32,
        );
        let wet = self
            .loaded_block_at(feet)
            .and_then(fluid_at)
            .is_some_and(|f| f.fluid == Fluid::Water)
            || (self.weather.is_raining()
                && self.dimension.has_sky()
                && self.light_at(feet).is_some_and(|(sky, _)| sky == 15));
        if wet {
            if self.tick.is_multiple_of(10) {
                self.hurt_mob(id, mob, 1.0, "minecraft:drown");
            }
            let at = mob.pos;
            self.teleport_enderman(mob, at, 32.0);
        }
        if mob.anger > 0 {
            return;
        }
        let pumpkin = ItemInfo::id_of("minecraft:carved_pumpkin");
        let staring = self
            .players
            .iter()
            .filter(|(_, p)| p.alive && p.survival())
            .filter(|(_, p)| Some(p.inventory.slots[5].item) != pumpkin)
            .find(|(_, p)| {
                let (eye, look, _) = p.eye_ray();
                let to = [0, 1, 2].map(|i| head[i] - eye[i]);
                let distance = (to[0] * to[0] + to[1] * to[1] + to[2] * to[2]).sqrt();
                if distance > 64.0 || distance < 1e-6 {
                    return false;
                }
                let dot: f64 = (0..3).map(|i| look[i] * to[i] / distance).sum();
                dot > 1.0 - 0.025 / distance && self.line_of_sight(eye, head)
            })
            .map(|(&pid, _)| pid);
        if let Some(pid) = staring {
            mob.anger = super::mobs::ENDERMAN_ANGER;
            mob.hunting = Some(pid);
            self.play_sound_at("minecraft:entity.enderman.stare", mob.pos, 2.5, 1.0, None);
            self.send_to_viewers(
                mob,
                Writer::packet(clientbound::SET_ENTITY_DATA)
                    .varint(id)
                    .u8(17) // screaming
                    .varint(8) // boolean
                    .bool(true)
                    .u8(0xFF),
            );
        }
    }

    /// A ghast that sees its target charges for a second, crying out halfway, then
    /// spits a fireball, and waits two seconds before charging again.
    fn ghast_attack(&mut self, id: i32, mob: &mut Mob, target: [f64; 3]) {
        let (_, height) = mob.size();
        let eye = [mob.pos[0], mob.pos[1] + height / 2.0, mob.pos[2]];
        let chest = [target[0], target[1] + 0.9, target[2]];
        mob.yaw = yaw_towards(mob.pos, target);
        let sees = self.line_of_sight(eye, [target[0], target[1] + 1.62, target[2]]);
        if !sees {
            if mob.charge > 0 {
                mob.charge -= 1;
            }
        } else {
            mob.charge += 1;
        }
        if mob.charge == 10 {
            self.play_sound_at("minecraft:entity.ghast.warn", mob.pos, 10.0, 1.0, None);
            self.send_to_viewers(mob, ghast_charging(id, true));
        }
        if mob.charge >= 20 {
            let dir = [0, 1, 2].map(|i| chest[i] - eye[i]);
            let horizontal = dir[0].hypot(dir[2]).max(1e-9);
            // From the front of the ghast's face.
            let from = [
                eye[0] + dir[0] / horizontal * 4.0 * 0.5,
                eye[1],
                eye[2] + dir[2] / horizontal * 4.0 * 0.5,
            ];
            self.shoot_fireball(id, "Ghast", from, dir, true);
            self.play_sound_at("minecraft:entity.ghast.shoot", mob.pos, 10.0, 1.0, None);
            self.send_to_viewers(mob, ghast_charging(id, false));
            mob.charge = -40;
        }
    }

    /// A blaze in range glows for three seconds, then throws three small fireballs a
    /// third of a second apart, and rests for five seconds.
    fn blaze_attack(&mut self, id: i32, mob: &mut Mob, target: [f64; 3], distance: f64) {
        let eye = [mob.pos[0], mob.pos[1] + 1.5, mob.pos[2]];
        let sees = self.line_of_sight(eye, [target[0], target[1] + 1.62, target[2]]);
        mob.charge -= 1;
        if mob.charge > 0 || !sees {
            return;
        }
        match mob.volley {
            0 => {
                mob.volley = 3;
                mob.charge = 60;
                self.send_to_viewers(mob, blaze_glowing(id, true));
            }
            left => {
                let spread = distance.sqrt() * 0.5 * 0.1;
                let mut dir =
                    [0, 1, 2].map(|i| target[i] + if i == 1 { 0.9 } else { 0.0 } - eye[i]);
                for v in &mut dir {
                    *v += (self.rng.f64() * 2.0 - 1.0) * spread * 4.0;
                }
                self.shoot_fireball(id, "Blaze", eye, dir, false);
                self.play_sound_at("minecraft:entity.blaze.shoot", mob.pos, 1.0, 1.0, None);
                mob.volley = left - 1;
                if mob.volley == 0 {
                    mob.charge = 100;
                    self.send_to_viewers(mob, blaze_glowing(id, false));
                } else {
                    mob.charge = 6;
                }
            }
        }
    }

    /// An archer shoots when it can see its target, and backs off from one who comes
    /// close; skeletons circle it meanwhile.
    pub(super) fn shoot_at(&mut self, id: i32, mob: &mut Mob, target: [f64; 3], distance: f64) {
        let eye = [mob.pos[0], mob.pos[1] + mob.size().1 * 0.85, mob.pos[2]];
        // Out of sight, or too far, it goes on along its path.
        if distance > SKELETON_RANGE
            || !self.line_of_sight(eye, [target[0], target[1] + 1.62, target[2]])
        {
            return;
        }
        if distance <= SKELETON_KEEP_DISTANCE {
            mob.target = None; // stand and shoot
            mob.yaw = mob.head_yaw;
            let away = [mob.pos[0] - target[0], mob.pos[2] - target[2]];
            let length = away[0].hypot(away[1]).max(1e-6);
            let away = [away[0] / length, away[1] / length];
            let back = if distance < BACK_OFF { 1.0 } else { 0.0 };
            let side = if mob.kind.family() != MobKind::Skeleton {
                0.0
            } else if ((self.tick + u64::from(id.unsigned_abs())) / CIRCLE_TICKS).is_multiple_of(2)
            {
                1.0
            } else {
                -1.0
            };
            if (back != 0.0 || side != 0.0) && super::jockeys::mount_of(mob).is_none() {
                let step = [
                    away[0] * back - away[1] * side,
                    away[1] * back + away[0] * side,
                ];
                mob.target = Some(([mob.pos[0] + step[0] * 2.0, mob.pos[2] + step[1] * 2.0], 2));
                mob.strafing = true;
            }
        }
        if mob.attack_cooldown > 0 {
            return;
        }
        let chest = [target[0], target[1] + 0.6, target[2]];
        // Aimed a little high, more the farther the target, to make up for the drop.
        let (dx, dy, dz) = (chest[0] - eye[0], chest[1] - eye[1], chest[2] - eye[2]);
        let lift = dx.hypot(dz) * 0.2;
        self.shoot_arrow(
            id,
            false,
            Shot {
                from: eye,
                dir: [dx, dy + lift, dz],
                speed: SKELETON_ARROW_SPEED,
                inaccuracy: SKELETON_INACCURACY,
                critical: false,
                base_damage: 2.0,
                pickup: false,
                flaming: false,
                potion: None,
                // A stray's arrows slow what they hit.
                hit_effect: super::arrows::skeleton_arrow_effect(mob.kind),
                punch: 0,
                ..Default::default()
            },
        );
        mob.attack_cooldown = if crate::rules::difficulty() == crate::rules::Difficulty::Hard {
            SKELETON_SHOT_TICKS_HARD
        } else {
            SKELETON_SHOT_TICKS
        };
    }

    /// A guardian's beam: it locks on to its prey in sight within 16 blocks, charges for
    /// four seconds (three for an elder guardian) and then hurts it for 6 (elder 8);
    /// losing sight breaks it off.
    fn guardian_attack(&mut self, id: i32, mob: &mut Mob, target: [f64; 3], at_mob: bool) {
        let elder = mob.kind == MobKind::ElderGuardian;
        let eye = [mob.pos[0], mob.pos[1] + mob.size().1 * 0.5, mob.pos[2]];
        let aim = [target[0], target[1] + 1.0, target[2]];
        let d = (0..3)
            .map(|i| (aim[i] - eye[i]).powi(2))
            .sum::<f64>()
            .sqrt();
        let prey = mob.hunting.filter(|_| !at_mob);
        let locked = prey.is_some() && d <= 16.0 && self.line_of_sight(eye, aim);
        if !locked {
            if mob.charge > 0 {
                mob.charge = 0;
                self.send_to_viewers(mob, guardian_beam(id, 0));
            }
            return;
        }
        let pid = prey.expect("checked");
        mob.target = None;
        mob.path.clear();
        if mob.charge == 0 {
            self.send_to_viewers(mob, guardian_beam(id, pid));
        }
        mob.charge += 1;
        let charge_ticks = if elder { 60 } else { 80 };
        if mob.charge >= charge_ticks {
            mob.charge = 0;
            let damage = if elder { 8.0 } else { 6.0 };
            self.damage_from(pid, damage, Damage::Mob(mob.kind.display()), Some(id));
            self.send_to_viewers(mob, guardian_beam(id, 0));
        }
    }

    /// Every minute an elder guardian gives players within 50 blocks Mining Fatigue III
    /// for five minutes, with its ghostly face, unless they have it already.
    pub(super) fn elder_guardian_curse(&mut self, mob: &Mob) {
        if mob.kind != MobKind::ElderGuardian || !self.tick.is_multiple_of(1200) {
            return;
        }
        let fatigue = levitas_registry::mob_effect::MINING_FATIGUE;
        let cursed: Vec<i32> = self
            .players
            .iter()
            .filter(|(_, p)| {
                p.takes_part()
                    && p.survival()
                    && (0..3).map(|i| (p.pos[i] - mob.pos[i]).powi(2)).sum::<f64>() <= 2500.0
                    && p.effect(fatigue)
                        .is_none_or(|e| e.amplifier < 2 || e.duration < 1200)
            })
            .map(|(&pid, _)| pid)
            .collect();
        for pid in cursed {
            self.add_effect(
                pid,
                levitas_registry::Effect {
                    id: fatigue,
                    duration: 6000,
                    amplifier: 2,
                },
            );
            // The elder guardian's face, and its curse sound.
            self.send(
                pid,
                Writer::packet(clientbound::GAME_EVENT)
                    .u8(GAME_EVENT_ELDER_GUARDIAN)
                    .f32(1.0),
            );
        }
    }

    /// Whether nothing solid is between two points.
    pub(super) fn line_of_sight(&self, from: [f64; 3], to: [f64; 3]) -> bool {
        let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
        let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let steps = (length / 0.25).ceil() as usize;
        (1..steps).all(|i| {
            let t = i as f64 / steps as f64;
            !self.point_in_block([from[0] + d[0] * t, from[1] + d[1] * t, from[2] + d[2] * t])
        })
    }

    /// Gives a player a push (knockback); the client moves itself.
    pub(super) fn push_player(&mut self, id: i32, velocity: [f64; 3]) {
        // Some armour holds its ground, but for the way up.
        let resists = self.players.get(&id).map_or(0.0, |p| {
            p.attribute(levitas_registry::attribute::KNOCKBACK_RESISTANCE, 0.0)
        });
        let share = 1.0 - resists.clamp(-2.0, 1.0);
        let velocity = [velocity[0] * share, velocity[1], velocity[2] * share];
        self.send(
            id,
            Writer::packet(clientbound::SET_ENTITY_MOTION)
                .varint(id)
                .lp_vec3(velocity),
        );
    }

    /// Sets a mob alight for `ticks`, as fire aspect and flaming arrows do, showing the
    /// flames to players if it was not burning yet.
    pub(super) fn ignite_mob(&mut self, id: i32, ticks: i32) {
        let Some(mut mob) = self.mobs.remove(&id) else {
            return;
        };
        let was_burning = mob.fire_ticks > 0;
        mob.fire_ticks = mob.fire_ticks.max(ticks.max(0) as u32);
        if !was_burning && mob.fire_ticks > 0 {
            self.send_to_viewers(
                &mob,
                Writer::packet(clientbound::SET_ENTITY_DATA)
                    .varint(id)
                    .u8(DATA_FLAGS)
                    .varint(SERIALIZER_BYTE)
                    .u8(ON_FIRE)
                    .u8(0xFF),
            );
        }
        self.mobs.insert(id, mob);
    }

    /// Zombies catch fire in direct sunlight and burn until they find shade or water.
    pub(super) fn burn_in_daylight(&mut self, id: i32, mob: &mut Mob) {
        let was_burning = mob.fire_ticks > 0;
        let feet = BlockPos::new(
            mob.pos[0].floor() as i32,
            mob.pos[1].floor() as i32,
            mob.pos[2].floor() as i32,
        );
        let in_water = self
            .chunks
            .get(&feet.chunk())
            .filter(|_| (MIN_Y..=MAX_Y).contains(&feet.y))
            .map(|c| c.get((feet.x & 15) as usize, feet.y, (feet.z & 15) as usize))
            .and_then(fluid_at)
            .is_some_and(|f| f.fluid == Fluid::Water);
        let in_lava = self
            .chunks
            .get(&feet.chunk())
            .filter(|_| (MIN_Y..=MAX_Y).contains(&feet.y))
            .map(|c| c.get((feet.x & 15) as usize, feet.y, (feet.z & 15) as usize))
            .and_then(fluid_at)
            .is_some_and(|f| f.fluid == Fluid::Lava);
        if in_lava
            && (mob.kind.fire_immune()
                || mob.effect_level(levitas_registry::mob_effect::FIRE_RESISTANCE) > 0)
        {
            mob.fire_ticks = 0;
        } else if in_lava {
            // Lava burns everything for 15 seconds, and hurts twice a second.
            mob.fire_ticks = mob.fire_ticks.max(300);
            if self.tick.is_multiple_of(10) {
                self.hurt_mob(id, mob, 4.0, "minecraft:lava");
            }
        } else if in_water {
            mob.fire_ticks = 0;
        } else if mob.kind.burns_in_daylight()
            && !super::horse_gear::armored(mob)
            && mob.effect_level(levitas_registry::mob_effect::FIRE_RESISTANCE) == 0
            && !self.weather.is_raining()
        {
            let head = BlockPos::new(
                feet.x,
                (mob.pos[1] + mob.size().1 * 0.85).floor() as i32,
                feet.z,
            );
            let under_sky = self.light_at(head).is_some_and(|(sky, _)| sky == 15);
            let level = f64::from(self.light_level(head).clamp(0, 15)) / 15.0;
            let brightness = level / (4.0 - 3.0 * level);
            if under_sky
                && brightness > 0.5
                && self.rng.f64() * 30.0 < (brightness - 0.4) * 2.0
                && !super::equipment::helmet_shields(self, id, mob)
            {
                mob.fire_ticks = 160;
            }
        }
        if mob.fire_ticks > 0 {
            mob.fire_ticks -= 1;
            if mob.fire_ticks.is_multiple_of(20) {
                self.hurt_mob(id, mob, 1.0, "minecraft:on_fire");
            }
        }
        if was_burning != (mob.fire_ticks > 0) {
            let flags = if mob.fire_ticks > 0 { ON_FIRE } else { 0 };
            self.send_to_viewers(
                mob,
                Writer::packet(clientbound::SET_ENTITY_DATA)
                    .varint(id)
                    .u8(DATA_FLAGS)
                    .varint(SERIALIZER_BYTE)
                    .u8(flags)
                    .u8(0xFF),
            );
        }
    }

    /// Damage from the world (fire, explosions) rather than a player.
    pub(super) fn hurt_mob(&mut self, id: i32, mob: &mut Mob, amount: f32, damage_type: &str) {
        // Mobs whose module decides what hurts them (creakings, withers, ...).
        let mut amount = super::kin::damage_taken(self, id, mob, amount, damage_type, None);
        amount = super::equipment::after_armor(mob, amount, damage_type);
        if amount <= 0.0 {
            return;
        }
        let resistance = mob.effect_level(levitas_registry::mob_effect::RESISTANCE);
        if resistance > 0 {
            amount *= (1.0 - 0.2 * resistance as f32).max(0.0);
        }
        if mob.effect_level(levitas_registry::mob_effect::FIRE_RESISTANCE) > 0
            && matches!(
                damage_type,
                "minecraft:in_fire" | "minecraft:on_fire" | "minecraft:lava"
            )
        {
            return;
        }
        if amount <= 0.0 {
            return;
        }
        // Wolf armour takes the hit for its wearer (`wolf_armor.rs`).
        let past = self.wolf_armor_absorbs(mob, amount, damage_type);
        let absorbed = past < amount;
        mob.health -= past;
        let kind = SyncedRegistry::get("minecraft:damage_type")
            .and_then(|r| r.id_of(damage_type))
            .unwrap_or(0);
        self.send_to_viewers(
            mob,
            Writer::packet(clientbound::DAMAGE_EVENT)
                .varint(id)
                .varint(kind)
                .varint(0)
                .varint(0)
                .bool(false),
        );
        if mob.health <= 0.0 {
            super::foxes::totem(self, id, mob, damage_type);
        }
        if mob.health <= 0.0 {
            // A player who hit it just before has killed it.
            let killer = mob
                .hit_by
                .filter(|&(_, at)| {
                    mob.dying.is_none() && self.tick.saturating_sub(at) <= deeds::KILL_CREDIT
                })
                .map(|(pid, _)| (pid, Subject::mob(id, mob)));
            self.blow = Some((damage_type.to_owned(), None));
            self.kill_mob(id, mob);
            if let Some((pid, victim)) = killer {
                let harm = self.harm(damage_type, None, amount, amount);
                self.killed_mob(pid, victim, harm);
            }
        } else {
            if !absorbed {
                let sound = format!("minecraft:entity.{}.hurt", super::kin::sound_name(mob));
                self.play_sound_at(&sound, mob.pos, 1.0, 1.0, None);
            }
            super::kin::hurt(self, id, mob, None);
        }
    }

    /// Whether a monster is too far from every player to stay: always beyond 128
    /// blocks, now and then beyond 32 once none was nearer for half a minute.
    pub(super) fn despawns(&mut self, mob: &Mob) -> bool {
        // Named mobs stay, and so do raiders: a raid is won by fighting them.
        // A zombie villager being cured stays too.
        // Structure mobs (elder guardians, mansion illagers, witches in huts) and
        // shulkers stay put.
        // Wardens leave only by digging back down.
        // Those in a boat or a minecart stay (`vehicles.rs`).
        // Water mobs and bats go like monsters, fish sooner; stray cats and wary
        // ocelots leave as monsters do.
        let limit = super::natural_spawning::despawn_distance(mob);
        if !(mob.kind.is_monster()
            || limit.is_some()
            || super::jockeys::chicken_jockey(mob)
            || super::camels::wild_husk(mob)
            || super::wolves::may_leave(mob))
            || mob.persistent
            || mob.kind == MobKind::Shulker
            || mob.kind == MobKind::Warden
            || mob.name.is_some()
            || mob.raid_id.is_some()
            || mob.converting.is_some()
            || mob.leash.is_some()
            || super::vehicles::kept_aboard(self, mob)
        {
            return false;
        }
        let nearest = self
            .players
            .values()
            .map(|p| {
                let d: f64 = (0..3).map(|i| (p.pos[i] - mob.pos[i]).powi(2)).sum();
                d.sqrt()
            })
            .fold(f64::INFINITY, f64::min);
        // Players in other regions are far away, but they are there.
        let nearest = match self.players_elsewhere() {
            [] => nearest,
            _ => nearest.min(f64::MAX),
        };
        // Nobody in the dimension: nothing goes.
        (nearest > limit.unwrap_or(128.0) && nearest.is_finite())
            || (nearest > 32.0
                && mob.unseen > UNSEEN_TICKS
                && nearest.is_finite()
                && self.rng.below(800) == 0)
    }

    /// Whether monsters are close enough to a bed to keep players awake.
    pub(super) fn monsters_near(&self, pos: BlockPos) -> bool {
        self.mobs
            .near([f64::from(pos.x), 0.0, f64::from(pos.z)], 8.0)
            .map(|(_, m)| m)
            .any(|m| {
                m.kind.is_monster()
                    && m.alive()
                    && (m.pos[0] - f64::from(pos.x)).abs() < 8.0
                    && (m.pos[2] - f64::from(pos.z)).abs() < 8.0
                    && (m.pos[1] - f64::from(pos.y)).abs() < 5.0
            })
    }

    /// Phantoms, every one to two minutes: over a player who has not slept for three days
    /// or more (more likely the longer), at night or in a thunderstorm, under the open
    /// sky, a group of one to (difficulty + 1) phantoms appears 20 to 34 blocks up.
    pub(super) fn tick_phantoms(&mut self) {
        self.phantom_timer = self.phantom_timer.saturating_sub(1);
        if self.phantom_timer > 0 {
            return;
        }
        self.phantom_timer = 1200 + self.rng.below(1200);
        let difficulty = crate::rules::difficulty();
        if !self.dimension.has_sky()
            || !crate::rules::bool("spawn_phantoms")
            || difficulty == crate::rules::Difficulty::Peaceful
            || (self.sky_darken() < 5 && !self.weather.is_thundering())
        {
            return;
        }
        let sea = self.dimension.sea_level();
        let sleepless: Vec<(i32, [f64; 3], i32)> = self
            .players
            .iter()
            .filter(|(_, p)| p.alive && p.survival() && p.pos[1] >= f64::from(sea))
            .map(|(&id, p)| {
                let awake = p.stats.get(
                    levitas_registry::stat_type::CUSTOM,
                    levitas_registry::custom_stat::TIME_SINCE_REST,
                );
                (id, p.pos, awake)
            })
            .collect();
        for (id, pos, awake) in sleepless {
            let head = BlockPos::new(
                pos[0].floor() as i32,
                (pos[1] + 1.62).floor() as i32,
                pos[2].floor() as i32,
            );
            if self.light_at(head).is_none_or(|(sky, _)| sky < 15) {
                continue;
            }
            if awake < PHANTOM_AWAKE || self.rng.below(awake.max(1) as u32) < PHANTOM_AWAKE as u32 {
                continue;
            }
            let up = 20 + self.rng.below(15) as i32;
            let at = [
                pos[0] + f64::from(self.rng.below(21) as i32 - 10),
                pos[1] + f64::from(up),
                pos[2] + f64::from(self.rng.below(21) as i32 - 10),
            ];
            let spot = BlockPos::new(
                at[0].floor() as i32,
                at[1].floor() as i32,
                at[2].floor() as i32,
            );
            if self.loaded_block(spot).is_none_or(|s| !is_air(s)) {
                continue;
            }
            let count = 1 + self.rng.below(difficulty as u32 + 1);
            for _ in 0..count {
                let mut phantom = Mob::new(MobKind::Phantom, at, &mut self.rng);
                phantom.hunting = Some(id);
                self.mobs.insert(next_entity_id(), phantom);
            }
        }
    }

    /// Tries to spawn monster groups in the dark around each player.
    pub(super) fn tick_monster_spawning(&mut self) {
        if !crate::rules::bool("spawn_mobs") || !crate::rules::bool("spawn_monsters") {
            return;
        }
        let players: Vec<([f64; 3], (i32, i32))> = self
            .players
            .values()
            .filter(|p| p.takes_part())
            .map(|p| (p.pos, p.center))
            .collect();
        let mut monsters: Vec<[f64; 3]> = Vec::new();
        let mut last = i32::MIN;
        for (pos, center) in players {
            // Those that came for the players before count as well.
            for (&id, m) in self.mobs.after(last) {
                last = id;
                if counts(m) {
                    monsters.push(m.pos);
                }
            }
            let near = |m: &&[f64; 3]| within(**m, pos, 128.0);
            if monsters.iter().filter(near).count() >= MONSTER_CAP {
                continue;
            }
            for _ in 0..SPAWN_ATTEMPTS {
                self.try_spawn_group(center);
            }
        }
    }

    fn try_spawn_group(&mut self, center: (i32, i32)) {
        let span = MOB_SPAWN_CHUNKS as u32 * 2 + 1;
        let cx = center.0 - MOB_SPAWN_CHUNKS + self.rng.below(span) as i32;
        let cz = center.1 - MOB_SPAWN_CHUNKS + self.rng.below(span) as i32;
        let x = cx * 16 + self.rng.below(16) as i32;
        let z = cz * 16 + self.rng.below(16) as i32;
        let Some(top) = self.top_block(x, z) else {
            return;
        };
        let bottom = self.dimension.span().min_y();
        if top < bottom {
            return;
        }
        let y = bottom + self.rng.below((top - bottom + 2) as u32) as i32;
        let Some(biome) = self.biome_at(x, y, z) else {
            return;
        };
        // Inside a fortress, monument, outpost or swamp hut, its own monsters.
        let structure = self.spawn_structure(BlockPos::new(x, y, z));
        let picked = match structure {
            Some(s) => self.structure_spawns.pick_monster(s, &mut self.rng),
            None => self.biome_spawns.pick_monster(biome, &mut self.rng),
        };
        let Some((kind, size)) = picked else {
            return;
        };
        // In Peaceful there are zombie horses only.
        if kind != MobKind::ZombieHorse
            && crate::rules::difficulty() == crate::rules::Difficulty::Peaceful
        {
            return;
        }
        // Outpost pillagers and monument guardians do not need the dark.
        let any_light =
            matches!(kind, MobKind::Pillager | MobKind::Guardian) && structure.is_some();
        // Ghasts turn up only one time in twenty.
        if kind == MobKind::Ghast && self.rng.below(20) != 0 {
            return;
        }
        // Jungles list ocelots among their monsters.
        if kind == MobKind::Ocelot {
            super::ocelots::spawn_group(self, BlockPos::new(x, y, z), size);
            return;
        }
        let (mut gx, mut gz) = (x, z);
        // Only one husk of a pack may come riding a camel husk.
        let mut camel_jockey = false;
        for _ in 0..size {
            gx += self.rng.below(11) as i32 - 5;
            gz += self.rng.below(11) as i32 - 5;
            let pos = BlockPos::new(gx, y, gz);
            let at = [f64::from(gx) + 0.5, f64::from(y), f64::from(gz) + 0.5];
            // A spider needs more room than the two blocks a zombie needs.
            let in_water = kind
                .stats()
                .is_some_and(|s| s.spawns_in == levitas_registry::SpawnPlace::InWater);
            let here = self.biome_at(gx, y, gz).unwrap_or_default();
            let placed = if in_water {
                self.monster_can_spawn_in_water(pos, any_light)
                    && (kind != MobKind::Drowned
                        || super::natural_spawning::drowned_place(self, pos, here))
            } else if kind == MobKind::Slime {
                // In slime chunks and swamps, by rules of their own.
                super::natural_spawning::slime_place(self, pos, here)
                    && self.monster_can_stand(pos)
                    && super::natural_spawning::slime_fits(self, at)
            } else if kind == MobKind::MagmaCube {
                self.monster_can_spawn(pos, any_light)
                    && super::natural_spawning::slime_fits(self, at)
            } else {
                self.monster_can_spawn(pos, any_light) && self.mob_fits(kind, at)
            };
            if placed
                && self.sky_allows(kind, pos)
                && (kind != MobKind::ZombieHorse || super::zombie_horsemen::place(self, pos))
            {
                let actual_kind = if kind == MobKind::Zombie && self.rng.below(20) == 0 {
                    MobKind::ZombieVillager
                } else {
                    kind
                };
                let mut mob = Mob::new(actual_kind, at, &mut self.rng);
                if matches!(kind, MobKind::Slime | MobKind::MagmaCube) {
                    super::natural_spawning::roll_slime_size(self, &mut mob);
                }
                let id = super::jockeys::spawn_natural(self, mob);
                if actual_kind == MobKind::Husk && !camel_jockey {
                    camel_jockey = super::camel_jockeys::roll(self, id);
                }
            }
        }
    }

    /// Whether a water monster (a drowned) may appear at `pos`: in water two blocks deep,
    /// far enough from players, and dark enough.
    fn monster_can_spawn_in_water(&mut self, pos: BlockPos, any_light: bool) -> bool {
        let water = |w: &World, dy: i32| {
            w.loaded_block_at(BlockPos::new(pos.x, pos.y + dy, pos.z))
                .and_then(fluid_at)
                .is_some_and(|f| f.fluid == crate::blocks::fluid::Fluid::Water)
        };
        if !water(self, 0) || !water(self, 1) {
            return false;
        }
        let centre = [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y),
            f64::from(pos.z) + 0.5,
        ];
        let too_close = self.players.values().any(|p| {
            let d: f64 = (0..3).map(|i| (p.pos[i] - centre[i]).powi(2)).sum();
            d.sqrt() < SPAWN_DISTANCE
        });
        if too_close {
            return false;
        }
        if any_light {
            // Guardians: one try in twenty where the sky shows through the water.
            let open = self.light_at(pos).is_some_and(|(sky, _)| sky >= 15);
            return !open || self.rng.below(20) == 0;
        }
        self.light_at(pos)
            .is_some_and(|(sky, block)| block == 0 && i32::from(sky) - self.sky_darken() <= 7)
    }

    /// The y of the highest block in a loaded column that is not air.
    pub(super) fn top_block(&self, x: i32, z: i32) -> Option<i32> {
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        let (lx, lz) = ((x & 15) as usize, (z & 15) as usize);
        chunk.highest(lx, lz, MAX_Y, |_| true)
    }

    /// Whether a monster may appear standing at `pos`: on a solid block mobs can spawn on,
    /// with room for its body, far enough from players, and dark enough.
    fn monster_can_spawn(&mut self, pos: BlockPos, any_light: bool) -> bool {
        self.monster_can_stand(pos) && self.dark_enough(pos, any_light)
    }

    /// The part of `monster_can_spawn` that light does not matter to.
    fn monster_can_stand(&self, pos: BlockPos) -> bool {
        let centre = [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y),
            f64::from(pos.z) + 0.5,
        ];
        let too_close = self.players.values().any(|p| {
            let d: f64 = (0..3).map(|i| (p.pos[i] - centre[i]).powi(2)).sum();
            d.sqrt() < SPAWN_DISTANCE
        });
        if too_close {
            return false;
        }
        let block = |w: &World, dy: i32| w.loaded_block_at(BlockPos::new(pos.x, pos.y + dy, pos.z));
        let (Some(below), Some(feet), Some(head)) =
            (block(self, -1), block(self, 0), block(self, 1))
        else {
            return false;
        };
        let open = |s: u16| collision_boxes(s).is_empty() && fluid_at(s).is_none();
        let ground_ok = sturdy(below, Dir::Up)
            && below != block::BEDROCK
            && !block_has_tag(below, "minecraft:leaves")
            && !block_has_tag(below, "minecraft:impermeable");
        ground_ok && open(feet) && open(head)
    }

    fn dark_enough(&mut self, pos: BlockPos, any_light: bool) -> bool {
        // Nether monsters do not care how dark it is.
        if !self.dimension.has_sky() {
            return true;
        }
        let Some((sky, light)) = self.light_at(pos) else {
            return false;
        };
        if any_light {
            // Pillagers at their outpost: anywhere not brightly lit by blocks.
            return light <= 8;
        }
        if light > 0 || u32::from(sky) > self.rng.below(32) {
            return false;
        }
        let level = (i32::from(sky) - self.sky_darken()).max(0);
        level <= self.rng.below(8) as i32
    }

    /// The structure whose own monsters spawn at `pos`, if any: a nether fortress (on its
    /// nether brick floors), a swamp hut (on its spruce floor in a swamp), an ocean
    /// monument or a pillager outpost (anywhere in the space around them).
    pub(super) fn spawn_structure(&mut self, pos: BlockPos) -> Option<&'static str> {
        let below = self.loaded_block_at(BlockPos::new(pos.x, pos.y - 1, pos.z))?;
        let floor = crate::blocks::name(below);
        if self.dimension == super::dimension::Dimension::Nether {
            return floor
                .starts_with("minecraft:nether_brick")
                .then_some("minecraft:fortress");
        }
        if !self.dimension.has_sky() {
            return None;
        }
        if floor == "minecraft:spruce_planks"
            && self.biome_at(pos.x, pos.y, pos.z) == Some("minecraft:swamp")
        {
            return Some("minecraft:swamp_hut");
        }
        let sea = self.dimension.sea_level();
        let chunk = pos.chunk();
        if !self.structure_cache.contains_key(&chunk) {
            if self.structure_cache.len() > 4096 {
                self.structure_cache.clear();
            }
            let (cx, cz) = (chunk.0 * 16 + 8, chunk.1 * 16 + 8);
            let found: Vec<(&'static str, [i32; 3])> =
                ["minecraft:monument", "minecraft:pillager_outpost"]
                    .into_iter()
                    .filter_map(|s| {
                        let at = self.terrain.structure_near(s, cx, cz, 1)?;
                        ((at[0] - cx).abs() <= 64 && (at[2] - cz).abs() <= 64).then_some((s, at))
                    })
                    .collect();
            self.structure_cache.insert(chunk, found);
        }
        self.structure_cache[&chunk].iter().find_map(|&(s, at)| {
            // Monuments are 58 blocks across, from the sea floor up to the surface;
            // outposts reach about 32 blocks round their tower.
            let (centre_x, centre_z) = ((at[0] & !15) + 8, (at[2] & !15) + 8);
            let inside = match s {
                "minecraft:monument" => {
                    (pos.x - centre_x).abs() <= 29
                        && (pos.z - centre_z).abs() <= 29
                        && (sea - 25..=sea).contains(&pos.y)
                }
                _ => {
                    (pos.x - centre_x).abs() <= 32
                        && (pos.z - centre_z).abs() <= 32
                        && pos.y >= sea - 10
                }
            };
            inside.then_some(s)
        })
    }

    pub(super) fn loaded_block_at(&self, pos: BlockPos) -> Option<u16> {
        if !(MIN_Y..=MAX_Y).contains(&pos.y) {
            return None;
        }
        let chunk = self.chunks.get(&pos.chunk())?;
        Some(chunk.get((pos.x & 15) as usize, pos.y, (pos.z & 15) as usize))
    }
}

/// Game event showing the elder guardian's face.
const GAME_EVENT_ELDER_GUARDIAN: u8 = 10;

/// Entity data pointing a guardian's beam at an entity (0 for none).
pub(super) fn guardian_beam(id: i32, target: i32) -> Writer {
    const DATA_BEAM_TARGET: u8 = 17;
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_BEAM_TARGET)
        .varint(1)
        .varint(target)
        .u8(0xFF)
}

pub(super) fn horizontal_distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

/// The yaw (degrees, Minecraft's convention) that faces from `from` towards `to`.
pub(super) fn yaw_towards(from: [f64; 3], to: [f64; 3]) -> f32 {
    let (dx, dz) = (to[0] - from[0], to[2] - from[2]);
    (-dx.atan2(dz)).to_degrees() as f32
}

/// A ghast's face opening or closing as it charges a fireball.
fn ghast_charging(id: i32, charging: bool) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(16)
        .varint(8) // boolean
        .bool(charging)
        .u8(0xFF)
}

/// A blaze glowing as it gets ready to throw fireballs.
fn blaze_glowing(id: i32, glowing: bool) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(16)
        .varint(SERIALIZER_BYTE)
        .u8(u8::from(glowing))
        .u8(0xFF)
}

/// A creeper charged (or not) by lightning.
pub(super) fn creeper_powered(id: i32, powered: bool) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_CREEPER_POWERED)
        .varint(SERIALIZER_BOOLEAN)
        .bool(powered)
        .u8(0xFF)
}

/// A creeper starting or stopping to swell.
fn creeper_swell(id: i32, swelling: bool) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_CREEPER_SWELL)
        .varint(SERIALIZER_INT)
        .varint(if swelling { 1 } else { -1 })
        .u8(0xFF)
}

/// What a melee hit from this mob does besides damage: husks make players hungry for a
/// few seconds more the harder the difficulty (the wiki's 7 seconds per step of regional
/// difficulty, taken as 1, 2 and 3 on Easy, Normal and Hard), cave spiders poison on
/// Normal (7 seconds) and Hard (15).
pub(super) fn melee_effect(
    kind: MobKind,
    difficulty: crate::rules::Difficulty,
) -> Option<levitas_registry::Effect> {
    use crate::rules::Difficulty;
    use levitas_registry::{mob_effect, Effect};
    match (kind, difficulty) {
        (MobKind::Husk, Difficulty::Easy) => Some(Effect {
            id: mob_effect::HUNGER,
            duration: 7 * 20,
            amplifier: 0,
        }),
        (MobKind::Husk, Difficulty::Normal) => Some(Effect {
            id: mob_effect::HUNGER,
            duration: 14 * 20,
            amplifier: 0,
        }),
        (MobKind::Husk, Difficulty::Hard) => Some(Effect {
            id: mob_effect::HUNGER,
            duration: 21 * 20,
            amplifier: 0,
        }),
        (MobKind::CaveSpider, Difficulty::Normal) => Some(Effect {
            id: mob_effect::POISON,
            duration: 7 * 20,
            amplifier: 0,
        }),
        (MobKind::CaveSpider, Difficulty::Hard) => Some(Effect {
            id: mob_effect::POISON,
            duration: 15 * 20,
            amplifier: 0,
        }),
        // A wither skeleton's blow withers for 10 seconds.
        (MobKind::WitherSkeleton, _) => Some(Effect {
            id: mob_effect::WITHER,
            duration: 10 * 20,
            amplifier: 0,
        }),
        _ => None,
    }
}
