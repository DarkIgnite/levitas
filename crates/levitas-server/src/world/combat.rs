//! Players attacking: mobs and other players, critical hits, sprint knockback and
//! sweeping blows.
//!
//! Behaviour follows the Minecraft Wiki: damage comes from the held item and how far the
//! attack has recharged; a fully charged hit while falling is critical (x1.5); a charged
//! hit while sprinting knocks the target back further; a charged sword hit on the ground
//! that is neither also sweeps everything within a block of the target for 1 damage.

use levitas_registry::particle;

use super::*;
use crate::components::full_id;
use crate::enchanting::Enchantments;
use crate::world::survival::Damage;

/// How far a player can reach an entity.
const REACH: f64 = 6.0;
/// The base knockback of a hit, and what sprinting adds.
const KNOCKBACK: f64 = 0.4;
const SPRINT_KNOCKBACK: f64 = 0.5;
/// Sweeping hits land within this many blocks of the target (vertically less) and of the
/// attacker.
const SWEEP_SPREAD: f64 = 1.0;
const SWEEP_SPREAD_UP: f64 = 0.25;
const SWEEP_RANGE: f64 = 3.0;
const SWEEP_DAMAGE: f32 = 1.0;
const ANIMATE_CRITICAL: u8 = 1;
const PLAYER_HEIGHT: f64 = 1.8;

/// Something a player can hit.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    Player(i32),
    Mob(i32),
}

impl Player {
    /// How long a blow with an item of this attack speed takes to recharge, in ticks:
    /// haste makes it a tenth faster a level, mining fatigue a tenth slower.
    pub(super) fn attack_ticks(&self, item_speed: f32) -> f64 {
        use levitas_registry::mob_effect::{HASTE, MINING_FATIGUE};
        let haste = 1.0 + 0.1 * f64::from(self.effect_level(HASTE));
        let fatigue = 1.0 - 0.1 * f64::from(self.effect_level(MINING_FATIGUE));
        20.0 / (f64::from(item_speed) * haste * fatigue).max(0.01)
    }
}

impl World {
    /// A player hits an entity with what they hold.
    pub(super) fn attack(&mut self, attacker: i32, target: i32) {
        // Spears strike by jabs and charges only (`player_spears.rs`).
        if self
            .players
            .get(&attacker)
            .is_some_and(super::player_spears::holds_spear)
            || self.attack_dragon(attacker, target)
            || self.hit_crystal(attacker, target)
            || self.hit_thing(attacker, target)
        {
            return;
        }
        let Some(p) = self.players.get(&attacker) else {
            return;
        };
        let target = if self.players.contains_key(&target) && target != attacker {
            Target::Player(target)
        } else if self.mobs.contains_key(&target) {
            Target::Mob(target)
        } else {
            return;
        };
        let Some((pos, height)) = self.target_body(target) else {
            return;
        };
        if !p.alive || !within_reach(p, pos, height) {
            return;
        }

        let slot = p.hand_slot(0);
        let item = p.inventory.slots[slot].info();
        let (damage, speed) = item.map_or((1.0, 4.0), |i| (i.attack_damage, i.attack_speed));
        let speed = p.attribute(levitas_registry::attribute::ATTACK_SPEED, speed.into()) as f32;
        let cooldown = p.attack_ticks(speed);
        let charge = ((self.now().saturating_sub(p.attack_reset) as f64 + 0.5) / cooldown).min(1.0);
        let needed = p.inventory.slots[slot].component("minecraft:minimum_attack_charge");
        if needed.is_some_and(|n| charge < n.as_f64().unwrap_or(0.0)) {
            return;
        }
        let own = f64::from(damage + p.attack_bonus());
        let base_damage = p.attribute(levitas_registry::attribute::ATTACK_DAMAGE, own);
        // Weakness takes away no more than there is.
        let base_damage = base_damage.max(0.0) as f32;
        let enchants = p.inventory.slots[slot].enchants;
        let mut damage = base_damage * (0.2 + (charge * charge) as f32 * 0.8)
            + self.enchant_damage(&enchants, target) * charge as f32;
        let smash = super::mace::smashes(p);
        if let Some(fallen) = smash {
            damage += super::mace::smash_bonus(fallen, &enchants);
        }
        let charged = charge > 0.9;
        let critical = charged && p.fall_distance > 0.0 && !p.on_ground && !p.sprinting;
        if critical {
            damage *= 1.5;
        }
        let sprint_hit = charged && p.sprinting;
        let sweep = charged
            && !critical
            && !sprint_hit
            && p.on_ground
            && item.is_some_and(|i| i.name.ends_with("_sword"));
        let yaw = f64::from(p.yaw).to_radians();
        let away = [-yaw.sin(), yaw.cos()];
        let attacker_pos = p.pos;

        let now = self.now();
        let p = self.players.get_mut(&attacker).expect("player exists");
        p.attack_reset = now;
        p.exhaustion += 0.1;

        let knockback = KNOCKBACK
            + if sprint_hit { SPRINT_KNOCKBACK } else { 0.0 }
            + 0.5 * f64::from(enchants.level_of("minecraft:knockback"));
        self.smashing = smash.is_some();
        let hit = self.hit_target(target, damage, attacker, away, knockback, false);
        self.smashing = false;
        if !hit {
            self.attack_sound(attacker_pos, "minecraft:entity.player.attack.nodamage");
            return;
        }
        if let Some(fallen) = smash {
            self.smashed(attacker, target, pos, fallen);
        }
        self.sets_alight(target, &enchants);
        if sprint_hit {
            // A knockback hit ends the sprint.
            if let Some(p) = self.players.get_mut(&attacker) {
                p.sprinting = false;
            }
        }
        let sound = if critical {
            "minecraft:entity.player.attack.crit"
        } else if sprint_hit {
            "minecraft:entity.player.attack.knockback"
        } else if sweep {
            "minecraft:entity.player.attack.sweep"
        } else if charged {
            "minecraft:entity.player.attack.strong"
        } else {
            "minecraft:entity.player.attack.weak"
        };
        self.attack_sound(attacker_pos, sound);
        if critical {
            let id = match target {
                Target::Player(id) | Target::Mob(id) => id,
            };
            self.broadcast(
                Writer::packet(clientbound::ANIMATE)
                    .varint(id)
                    .u8(ANIMATE_CRITICAL),
                None,
            );
        }
        if sweep {
            // Sweeping edge passes on part of the blow's damage.
            let edge = enchants.level_of("minecraft:sweeping_edge") as f32;
            let sweep_damage = SWEEP_DAMAGE + base_damage * edge / (edge + 1.0);
            self.sweep(attacker, target, pos, attacker_pos, away, sweep_damage);
        }
        self.weapon_used(attacker, slot);
    }

    /// Hits something that is neither a mob nor a player. Returns whether it is one.
    pub(super) fn hit_thing(&mut self, attacker: i32, target: i32) -> bool {
        self.deflect_fireball(attacker, target)
            || super::breezes::deflect_charge(self, attacker, target)
            || self.hit_bullet(target)
            || self.hit_boat(attacker, target)
            || self.hit_cart(attacker, target)
            || self.hit_hanging(attacker, target)
            || self.hit_knot(attacker, target)
            || self.hit_armor_stand(attacker, target)
    }

    /// Fire aspect sets who was hit alight.
    pub(super) fn sets_alight(&mut self, target: Target, enchants: &Enchantments) {
        let level = enchants.level_of("minecraft:fire_aspect");
        if level > 0 {
            let ticks = 80 * level as i32;
            match target {
                Target::Mob(id) => self.ignite_mob(id, ticks),
                Target::Player(id) => self.ignite_player(id, ticks),
            }
        }
    }

    /// Where an entity stands and how tall it is.
    fn target_body(&self, target: Target) -> Option<([f64; 3], f64)> {
        match target {
            Target::Player(id) => self
                .players
                .get(&id)
                .filter(|p| p.takes_part())
                .map(|p| (p.pos, PLAYER_HEIGHT)),
            Target::Mob(id) => self
                .mobs
                .get(&id)
                .filter(|m| m.alive())
                .map(|m| (m.pos, m.size().1)),
        }
    }

    /// Hurts and knocks back what was hit, by a jab of a spear or any other blow. Returns
    /// whether the hit did anything.
    pub(super) fn hit_target(
        &mut self,
        target: Target,
        damage: f32,
        attacker: i32,
        away: [f64; 2],
        knockback: f64,
        jab: bool,
    ) -> bool {
        let (kind, by) = if jab {
            (Damage::Stab(attacker), "minecraft:spear")
        } else if self.smashing {
            (Damage::Player(attacker), "minecraft:mace_smash")
        } else {
            (Damage::Player(attacker), "minecraft:player_attack")
        };
        // An item may deal a kind of damage of its own (players take it as any blow).
        let own = self
            .players
            .get(&attacker)
            .filter(|_| !jab && !self.smashing)
            .map(|p| p.inventory.slots[p.hand_slot(0)])
            .filter(|held| held.extra.is_some())
            .and_then(|held| held.component("minecraft:damage_type"));
        let own = own.as_ref().and_then(|t| t.as_str()).map(full_id);
        let by = own.as_deref().unwrap_or(by);
        let hit = match target {
            Target::Mob(id) => {
                // `hit_mob` pushes by the base knockback along `away`.
                let away = away.map(|v| v * knockback / KNOCKBACK);
                self.hit_mob(id, damage, Some(attacker), away, by)
            }
            Target::Player(id) => {
                if !self.damage_from(id, damage, kind, Some(attacker)) {
                    return false;
                }
                self.push_player(id, [away[0] * knockback, KNOCKBACK, away[1] * knockback]);
                true
            }
        };
        if hit {
            self.dealt(attacker, damage);
        }
        hit
    }

    /// Damage statistics count tenths of a health point.
    pub(super) fn dealt(&mut self, attacker: i32, damage: f32) {
        self.stat(
            attacker,
            levitas_registry::stat_type::CUSTOM,
            levitas_registry::custom_stat::DAMAGE_DEALT,
            (damage * 10.0).round() as i32,
        );
    }

    /// A sweeping blow: everything else close to the target takes a light hit.
    fn sweep(
        &mut self,
        attacker: i32,
        target: Target,
        at: [f64; 3],
        attacker_pos: [f64; 3],
        away: [f64; 2],
        damage: f32,
    ) {
        let near = |pos: [f64; 3], height: f64| {
            let beside = (pos[0] - at[0]).abs() <= SWEEP_SPREAD + 0.6
                && (pos[2] - at[2]).abs() <= SWEEP_SPREAD + 0.6
                && pos[1] <= at[1] + PLAYER_HEIGHT + SWEEP_SPREAD_UP
                && pos[1] + height >= at[1] - SWEEP_SPREAD_UP;
            let d: f64 = (0..3).map(|i| (pos[i] - attacker_pos[i]).powi(2)).sum();
            beside && d < SWEEP_RANGE * SWEEP_RANGE
        };
        let mut hit: Vec<Target> = self
            .mobs
            .near(at, SWEEP_SPREAD + 0.6)
            .filter(|(_, m)| m.alive() && near(m.pos, m.size().1))
            .map(|(&id, _)| Target::Mob(id))
            .collect();
        hit.extend(
            self.players
                .iter()
                .filter(|(&id, p)| id != attacker && p.takes_part() && near(p.pos, PLAYER_HEIGHT))
                .map(|(&id, _)| Target::Player(id)),
        );
        for other in hit.into_iter().filter(|&t| t != target) {
            self.hit_target(other, damage, attacker, away, KNOCKBACK, false);
        }

        let at = [
            attacker_pos[0] + away[0],
            attacker_pos[1] + PLAYER_HEIGHT * 0.5,
            attacker_pos[2] + away[1],
        ];
        self.broadcast(
            Writer::packet(clientbound::LEVEL_PARTICLES)
                .varint(particle::SWEEP_ATTACK)
                .bool(false) // override limiter
                .bool(false) // always show
                .f64(at[0] + away[0] * 0.5)
                .f64(at[1])
                .f64(at[2] + away[1] * 0.5)
                .f32(0.0)
                .f32(0.0)
                .f32(0.0) // no spread
                .f32(0.0)
                .f32(0.0)
                .f32(0.0) // no speed
                .varint(1)
                .varint(0), // default randomization
            None,
        );
    }

    /// Extra damage from the weapon's enchantments against this target: sharpness
    /// against anything, smite against the undead, bane of arthropods against spiders.
    pub(super) fn enchant_damage(&self, enchants: &Enchantments, target: Target) -> f32 {
        let level = |name: &str| enchants.level_of(name) as f32;
        let mut extra = 0.0;
        let sharpness = level("minecraft:sharpness");
        if sharpness > 0.0 {
            extra += 0.5 * sharpness + 0.5;
        }
        if let Target::Mob(id) = target {
            if self.mob_tagged(id, "minecraft:sensitive_to_smite") {
                extra += 2.5 * level("minecraft:smite");
            }
            if self.mob_tagged(id, "minecraft:sensitive_to_bane_of_arthropods") {
                extra += 2.5 * level("minecraft:bane_of_arthropods");
            }
        }
        extra
    }

    fn attack_sound(&mut self, at: [f64; 3], sound: &str) {
        self.play_sound_at(sound, at, 1.0, 1.0, None);
    }
}

/// Whether an entity standing at `pos`, `height` tall, is within the player's reach.
fn within_reach(p: &Player, pos: [f64; 3], height: f64) -> bool {
    let (eye, _, _) = p.eye_ray();
    let centre = [pos[0], pos[1] + height / 2.0, pos[2]];
    let d: f64 = (0..3).map(|i| (eye[i] - centre[i]).powi(2)).sum();
    let id = levitas_registry::attribute::ENTITY_INTERACTION_RANGE;
    d.sqrt() <= p.attribute(id, REACH)
}
