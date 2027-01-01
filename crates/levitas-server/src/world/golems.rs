//! Iron golems, following the Minecraft Wiki: they guard villages, going after monsters
//! (creepers excepted) within 16 blocks and flinging them up with a heavy blow, and turn
//! on a player who hits them, unless a player built them. Four iron blocks in a T with a
//! carved pumpkin on top make one. An iron ingot mends 25 health. They take no fall
//! damage and shrug off knockback, and drop iron ingots and poppies.

use levitas_registry::block;

use super::mobs::{Mob, MobKind};
use super::survival::Damage;
use super::*;
use crate::blocks::{self, offset, Dir};

/// Entity data: whether a player built the golem.
const DATA_GOLEM_FLAGS: u8 = 16;
const SERIALIZER_BYTE: i32 = 0;
const PLAYER_CREATED: u8 = 0x01;
const ENTITY_EVENT_ATTACK: i8 = 4;
const RANGE: f64 = 16.0;
const REACH: f64 = 2.5;
const ATTACK_TICKS: u32 = 20;
/// Ticks a golem stays angry at a player who hit it.
const ANGER_TICKS: u32 = 600;
const REPAIR: f32 = 25.0;

/// The data telling clients whether a golem was built by a player.
/// Entity data for whether a snow golem wears its pumpkin.
pub fn snow_golem_data(id: i32, pumpkin: bool) -> Writer {
    const DATA_PUMPKIN: u8 = 16;
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_PUMPKIN)
        .varint(0)
        .u8(if pumpkin { 0x10 } else { 0 })
        .u8(0xFF)
}

pub fn golem_data(id: i32, player_created: bool) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_GOLEM_FLAGS)
        .varint(SERIALIZER_BYTE)
        .u8(if player_created { PLAYER_CREATED } else { 0 })
        .u8(0xFF)
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

impl World {
    /// A golem's turn: keep after its target or find one, and strike when close.
    pub(super) fn tick_golem(&mut self, id: i32, mob: &mut Mob) {
        mob.attack_cooldown = mob.attack_cooldown.saturating_sub(1);
        mob.anger = mob.anger.saturating_sub(1);
        if mob.anger == 0 {
            mob.hunting = None;
        }
        let angry_at = mob
            .hunting
            .and_then(|pid| self.players.get(&pid))
            .filter(|p| p.alive && p.survival() && distance(p.pos, mob.pos) <= RANGE)
            .map(|p| p.pos);
        if angry_at.is_none() {
            super::anger::lost_sight(self, id, mob, mob.hunting);
            mob.hunting = None;
        }
        let prey_valid = mob
            .prey
            .and_then(|m| self.mobs.get(&m))
            .is_some_and(|m| m.alive() && distance(m.pos, mob.pos) <= RANGE);
        if !prey_valid {
            mob.prey = self
                .mobs
                .near(mob.pos, RANGE)
                .filter(|(_, m)| {
                    m.alive()
                        && m.kind.is_monster()
                        && m.kind != MobKind::Creeper
                        && distance(m.pos, mob.pos) <= RANGE
                })
                .min_by(|a, b| distance(a.1.pos, mob.pos).total_cmp(&distance(b.1.pos, mob.pos)))
                .map(|(&m, _)| m);
        }
        let target = match (angry_at, mob.prey) {
            (Some(pos), _) => pos,
            (None, Some(m)) => self.mobs[&m].pos,
            (None, None) => return,
        };
        mob.head_yaw = super::mobs::yaw_towards(mob.pos, target);
        let goal = BlockPos::new(
            target[0].floor() as i32,
            (target[1] + 0.01).floor() as i32,
            target[2].floor() as i32,
        );
        self.follow_path(mob, goal);
        let close = distance(target, mob.pos) <= REACH && (target[1] - mob.pos[1]).abs() < 2.0;
        if !close || mob.attack_cooldown > 0 {
            return;
        }
        mob.attack_cooldown = ATTACK_TICKS;
        // 7.5 to 21.5 on Normal; players get it scaled by the difficulty.
        let damage = 7.5 + self.rng.below(15) as f32;
        self.send_to_viewers(mob, entity_event(id, ENTITY_EVENT_ATTACK));
        self.play_sound_at(
            "minecraft:entity.iron_golem.attack",
            mob.pos,
            1.0,
            1.0,
            None,
        );
        match (mob.hunting.filter(|_| angry_at.is_some()), mob.prey) {
            (Some(pid), _) => {
                if self.damage_from(pid, damage, Damage::Mob("Iron Golem"), Some(id)) {
                    self.push_player(pid, [0.0, 0.4, 0.0]);
                }
            }
            (None, Some(prey)) => {
                let away = [0.0, 0.0];
                if self.hit_mob(prey, damage, None, away, "minecraft:mob_attack") {
                    if let Some(m) = self.mobs.get_mut(&prey) {
                        m.push([0.0, 0.4, 0.0]);
                    }
                }
            }
            (None, None) => {}
        }
    }

    /// A player hit a golem: one a player built shrugs it off, any other turns on them.
    pub(super) fn golem_hit_by(mob: &mut Mob, player: i32) {
        if !mob.player_created {
            mob.hunting = Some(player);
            mob.anger = ANGER_TICKS;
        }
    }

    /// An iron ingot used on a hurt golem mends it. Returns whether it did.
    pub(super) fn repair_golem(&mut self, id: i32, target: i32, slot: usize) -> bool {
        let Some(mob) = self.mobs.get_mut(&target) else {
            return false;
        };
        let max = MobKind::IronGolem.max_health();
        if mob.kind != MobKind::IronGolem || mob.health >= max {
            return false;
        }
        mob.health = (mob.health + REPAIR).min(max);
        let pos = mob.pos;
        let pitch = 1.0 + (self.rng.f64() as f32 - self.rng.f64() as f32) * 0.2;
        self.play_sound_at("minecraft:entity.iron_golem.repair", pos, 1.0, pitch, None);
        let p = self.players.get_mut(&id).expect("the user exists");
        if p.survival() {
            p.inventory.take(slot, 1);
            let update = p.inventory.set_slot_packet(slot);
            self.send(id, update);
        }
        true
    }

    /// A carved pumpkin just placed on top of four iron blocks in a T (the space under
    /// the arms empty) turns them into an iron golem.
    pub(super) fn try_build_golem(&mut self, head: BlockPos) {
        let name = blocks::name(self.block(head));
        if !matches!(
            name,
            "minecraft:carved_pumpkin" | "minecraft:jack_o_lantern"
        ) {
            return;
        }
        let body = offset(head, Dir::Down);
        let legs = offset(body, Dir::Down);
        // Two snow blocks make a snow golem.
        if self.block(body) == block::SNOW_BLOCK && self.block(legs) == block::SNOW_BLOCK {
            for q in [head, body, legs] {
                self.set_block_updating(q, block::AIR);
            }
            let at = [
                f64::from(legs.x) + 0.5,
                f64::from(legs.y),
                f64::from(legs.z) + 0.5,
            ];
            let golem = Mob::new(MobKind::SnowGolem, at, &mut self.rng);
            self.mobs.insert(next_entity_id(), golem);
            let builders: Vec<i32> = self
                .players
                .iter()
                .filter(|(_, p)| (0..3).map(|i| (p.pos[i] - at[i]).powi(2)).sum::<f64>() <= 25.0)
                .map(|(&pid, _)| pid)
                .collect();
            for pid in builders {
                self.advance(
                    pid,
                    super::advancements::Trigger::SummonedEntity(entity_type::SNOW_GOLEM),
                );
            }
            return;
        }
        if self.block(body) != block::IRON_BLOCK || self.block(legs) != block::IRON_BLOCK {
            return;
        }
        for (a, b) in [(Dir::West, Dir::East), (Dir::North, Dir::South)] {
            let arms = [offset(body, a), offset(body, b)];
            let under = [offset(arms[0], Dir::Down), offset(arms[1], Dir::Down)];
            let built = arms.iter().all(|&q| self.block(q) == block::IRON_BLOCK)
                && under.iter().all(|&q| is_air(self.block(q)));
            if !built {
                continue;
            }
            for q in [head, body, legs, arms[0], arms[1]] {
                self.set_block_updating(q, block::AIR);
            }
            let at = [
                f64::from(legs.x) + 0.5,
                f64::from(legs.y),
                f64::from(legs.z) + 0.5,
            ];
            let mut golem = Mob::new(MobKind::IronGolem, at, &mut self.rng);
            golem.player_created = true;
            self.mobs.insert(next_entity_id(), golem);
            // Players close by built it.
            let builders: Vec<i32> = self
                .players
                .iter()
                .filter(|(_, p)| (0..3).map(|i| (p.pos[i] - at[i]).powi(2)).sum::<f64>() <= 25.0)
                .map(|(&pid, _)| pid)
                .collect();
            for pid in builders {
                self.advance(
                    pid,
                    super::advancements::Trigger::SummonedEntity(entity_type::IRON_GOLEM),
                );
            }
            return;
        }
    }

    /// A snow golem's turn: it leaves snow where it walks (not in the Nether, where it
    /// melts instead) and throws a snowball at the nearest monster within 10 blocks
    /// every second.
    pub(super) fn tick_snow_golem(&mut self, id: i32, mob: &mut Mob) {
        if self.dimension.ultrawarm() {
            if self.tick.is_multiple_of(20) {
                self.hurt_mob(id, mob, 1.0, "minecraft:on_fire");
            }
            return;
        }
        let feet = BlockPos::new(
            mob.pos[0].floor() as i32,
            mob.pos[1].floor() as i32,
            mob.pos[2].floor() as i32,
        );
        if mob.on_ground_now()
            && self.loaded_block(feet).is_some_and(is_air)
            && blocks::sturdy(self.block(offset(feet, Dir::Down)), Dir::Up)
        {
            self.set_block_updating(feet, block::SNOW);
        }
        mob.attack_cooldown = mob.attack_cooldown.saturating_sub(1);
        if mob.attack_cooldown > 0 {
            return;
        }
        let target = self
            .mobs
            .near(mob.pos, 10.0)
            .filter(|(_, m)| m.alive() && m.kind.is_monster() && distance(m.pos, mob.pos) <= 10.0)
            .min_by(|a, b| distance(a.1.pos, mob.pos).total_cmp(&distance(b.1.pos, mob.pos)))
            .map(|(_, m)| [m.pos[0], m.pos[1] + m.size().1 * 0.6, m.pos[2]]);
        let Some(target) = target else {
            return;
        };
        mob.attack_cooldown = 20;
        mob.head_yaw = super::mobs::yaw_towards(mob.pos, target);
        let eye = [mob.pos[0], mob.pos[1] + 1.7, mob.pos[2]];
        let d = [target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]];
        let flat = d[0].hypot(d[2]);
        // Aimed a little high to make up for the fall.
        let aim = [d[0], d[1] + flat * 0.2, d[2]];
        let len = (aim[0] * aim[0] + aim[1] * aim[1] + aim[2] * aim[2])
            .sqrt()
            .max(1e-6);
        let vel = aim.map(|v| v / len * 1.6);
        self.throw_snowball(id, eye, vel);
        self.play_sound_at("minecraft:entity.snow_golem.shoot", mob.pos, 1.0, 0.8, None);
    }

    /// Shears the pumpkin off a snow golem's head.
    pub(super) fn shear_snow_golem(&mut self, id: i32, target: i32, slot: usize) {
        let Some(mut mob) = self.mobs.remove(&target) else {
            return;
        };
        if mob.sheared {
            self.mobs.insert(target, mob);
            return;
        }
        mob.sheared = true;
        self.send_to_viewers(&mob, snow_golem_data(target, false));
        self.play_sound_at("minecraft:entity.snow_golem.shear", mob.pos, 1.0, 1.0, None);
        super::vibrations::sheared(self, id, mob.pos);
        if let Some(item) = ItemInfo::id_of("minecraft:carved_pumpkin") {
            self.scatter_item(
                [mob.pos[0], mob.pos[1] + 1.7, mob.pos[2]],
                Stack::new(item, 1),
            );
        }
        self.mobs.insert(target, mob);
        if self.players.get(&id).is_some_and(|p| p.survival()) {
            self.damage_item(id, slot, 1, ENTITY_EVENT_MAINHAND_BREAK);
        }
    }

    /// Checks for clusters of panicking villagers and spawns an Iron Golem to protect them.
    pub(super) fn tick_village_golem_spawning(&mut self) {
        if !self.tick.is_multiple_of(100) {
            return;
        }
        let panicking_villagers: Vec<[f64; 3]> = self
            .mobs
            .of([MobKind::Villager])
            .map(|(_, m)| m)
            .filter(|m| m.alive() && m.kind == MobKind::Villager && m.panic_ticks > 0)
            .map(|m| m.pos)
            .collect();
        for &pos in &panicking_villagers {
            let count = panicking_villagers
                .iter()
                .filter(|&&other| (other[0] - pos[0]).hypot(other[2] - pos[2]) <= 32.0)
                .count();
            if count >= 3 {
                let has_golem = self.mobs.of([MobKind::IronGolem]).map(|(_, m)| m).any(|m| {
                    m.alive()
                        && m.kind == MobKind::IronGolem
                        && (m.pos[0] - pos[0]).hypot(m.pos[2] - pos[2]) <= 32.0
                });
                if !has_golem {
                    let gid = next_entity_id();
                    let spawn_pos = [pos[0] + 1.0, pos[1], pos[2] + 1.0];
                    let mut golem = Mob::new(MobKind::IronGolem, spawn_pos, &mut self.rng);
                    golem.player_created = false;
                    self.mobs.insert(gid, golem);
                    self.play_sound_at(
                        "minecraft:entity.iron_golem.repair",
                        spawn_pos,
                        1.0,
                        1.0,
                        None,
                    );
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-golem-{}-{}",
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
        w.chunk(0, 0);
        w
    }

    #[test]
    fn iron_blocks_and_a_pumpkin_make_a_golem() {
        let mut w = world();
        let base = BlockPos::new(5, -60, 5);
        let body = offset(base, Dir::Up);
        for q in [base, body, offset(body, Dir::East), offset(body, Dir::West)] {
            w.set_block(q, block::IRON_BLOCK);
        }
        let head = offset(body, Dir::Up);
        w.set_block(head, block::CARVED_PUMPKIN);
        w.try_build_golem(head);
        let golem = w.mobs.values().find(|m| m.kind == MobKind::IronGolem);
        assert!(golem.is_some_and(|g| g.player_created));
        assert!(is_air(w.block(body)) && is_air(w.block(head)));
    }

    #[test]
    fn snow_golems_are_built_trail_snow_and_throw_snowballs() {
        let mut w = world();
        let legs = BlockPos::new(5, -60, 5);
        let body = offset(legs, Dir::Up);
        let head = offset(body, Dir::Up);
        w.set_block(legs, block::SNOW_BLOCK);
        w.set_block(body, block::SNOW_BLOCK);
        w.set_block(head, block::CARVED_PUMPKIN);
        w.try_build_golem(head);
        let (&id, _) = w
            .mobs
            .iter()
            .find(|(_, m)| m.kind == MobKind::SnowGolem)
            .unwrap();
        assert!(is_air(w.block(body)));
        let mut golem = w.mobs.remove(&id).unwrap();
        golem.pos = [5.5, -60.0, 5.5];
        // On the ground it leaves snow behind.
        for _ in 0..40 {
            w.tick_snow_golem(id, &mut golem);
            if w.block(legs) == block::SNOW {
                break;
            }
        }
        let zombie = Mob::new(MobKind::Zombie, [9.5, -60.0, 5.5], &mut w.rng);
        w.mobs.insert(next_entity_id(), zombie);
        golem.attack_cooldown = 0;
        let before = w.thrown.len();
        w.tick_snow_golem(id, &mut golem);
        assert_eq!(w.thrown.len(), before + 1, "a snowball at the zombie");
    }

    #[test]
    fn golems_go_after_monsters_and_leave_creepers_be() {
        let mut w = world();
        let golem_id = next_entity_id();
        w.mobs.insert(
            golem_id,
            Mob::new(MobKind::IronGolem, [2.5, -60.0, 2.5], &mut w.rng),
        );
        let creeper = next_entity_id();
        w.mobs.insert(
            creeper,
            Mob::new(MobKind::Creeper, [3.5, -60.0, 2.5], &mut w.rng),
        );
        let zombie = next_entity_id();
        w.mobs.insert(
            zombie,
            Mob::new(MobKind::Zombie, [4.0, -60.0, 2.5], &mut w.rng),
        );
        let mut g = w.mobs.remove(&golem_id).unwrap();
        w.tick_golem(golem_id, &mut g);
        assert_eq!(g.prey, Some(zombie));
        assert!(w.mobs[&zombie].health < MobKind::Zombie.max_health());
        assert_eq!(w.mobs[&creeper].health, MobKind::Creeper.max_health());
    }

    #[test]
    fn panicking_villagers_spawn_iron_golem() {
        let mut w = world();
        for i in 0..3 {
            let vid = next_entity_id();
            let mut villager = Mob::new(MobKind::Villager, [f64::from(i), -60.0, 0.0], &mut w.rng);
            villager.panic_ticks = 100;
            w.mobs.insert(vid, villager);
        }
        w.tick = 100;
        w.tick_village_golem_spawning();
        let golem = w.mobs.values().find(|m| m.kind == MobKind::IronGolem);
        assert!(golem.is_some_and(|g| !g.player_created));
    }
}
