//! The mace's smash attack, after the Minecraft Wiki's "Mace" page: hitting something
//! after a fall of a block and a half or more deals 4 extra damage for each of the first
//! three blocks fallen, 2 for each of the next five and 1 for each after that, and half a
//! point more a block and level of Density. The fall is forgiven, and whoever is within
//! two and a half blocks of what was struck is thrown back. With Wind Burst the player is
//! thrown up again. Breach (the wiki's "Breach" page) lets blows of any height past armour.
//!
//! The wiki does not say how hard the others are thrown: here as hard as
//! [`SHOCK`] next to the target, less further away.

use super::combat::Target;
use super::*;
use crate::enchanting::Enchantments;

/// The shortest fall for a smash attack.
const SMASH_FALL: f64 = 1.5;
/// From here the ground is heard to break.
const HEAVY_FALL: f64 = 5.0;
/// How far from the target others are thrown back, and how hard at most.
const SHOCK_RANGE: f64 = 2.5;
const SHOCK: f64 = 0.7;
/// How hard Wind Burst throws up, by level: a wind charge's burst (1.22) times the
/// enchantment's multipliers.
const WIND_BURST: [f64; 3] = [1.2, 1.75, 2.2];
const BURST: f64 = 1.0;

/// The extra damage of a smash after a fall of `fallen` blocks.
pub(super) fn smash_bonus(fallen: f64, enchants: &Enchantments) -> f32 {
    let first = fallen.min(3.0);
    let next = (fallen - 3.0).clamp(0.0, 5.0);
    let rest = (fallen - 8.0).max(0.0);
    let density = f64::from(enchants.level_of("minecraft:density"));
    (first * 4.0 + next * 2.0 + rest + fallen * 0.5 * density) as f32
}

/// The level event of a smash, told how many particles it raises: the wiki does not say
/// how many.
const LEVEL_EVENT_SMASH: i32 = 2013;
const SMASH_PARTICLES: i32 = 500;

/// The share of a blow each level of Breach gets past armour that would stop it.
const BREACH: f32 = 0.15;

/// How far `p` has fallen, if hitting something with a mace now smashes it.
pub(super) fn smashes(p: &Player) -> Option<f64> {
    let falls = !p.on_ground
        && !p.gliding
        && !p.flying
        && p.riding.is_none()
        && p.fall_distance >= SMASH_FALL
        && p.effect(levitas_registry::mob_effect::SLOW_FALLING)
            .is_none()
        && p.inventory.held(p.held).is_named("minecraft:mace");
    falls.then_some(p.fall_distance)
}

impl World {
    /// What is left of a melee blow of `amount` by player `by`, of which armour let `past`
    /// through: Breach takes from what armour stops.
    pub(super) fn breached(&self, by: i32, amount: f32, past: f32) -> f32 {
        let level = self.players.get(&by).map_or(0, |p| {
            let held = p.inventory.held(p.held);
            held.enchants.level_of("minecraft:breach")
        });
        if level == 0 || past >= amount {
            return past;
        }
        (past + amount * BREACH * level as f32).min(amount)
    }

    /// A smash attack of `attacker` after a fall of `fallen` blocks hit `target`, which
    /// stood at `at`.
    pub(super) fn smashed(&mut self, attacker: i32, target: Target, at: [f64; 3], fallen: f64) {
        let Some(p) = self.players.get_mut(&attacker) else {
            return;
        };
        p.fall_distance = 0.0;
        p.ways = Default::default();
        let from = p.pos;
        let burst = p
            .inventory
            .held(p.held)
            .enchants
            .level_of("minecraft:wind_burst");
        let grounded = match target {
            Target::Mob(id) => self.mobs.get(&id).is_some_and(|m| m.on_ground),
            Target::Player(id) => self.players.get(&id).is_some_and(|p| p.on_ground),
        };
        let sound = match (grounded, fallen > HEAVY_FALL) {
            (false, _) => "minecraft:item.mace.smash_air",
            (true, false) => "minecraft:item.mace.smash_ground",
            (true, true) => "minecraft:item.mace.smash_ground_heavy",
        };
        self.play_sound_at(sound, from, 1.0, 1.0, None);
        if grounded {
            // Dust of what the target stands on.
            let below = BlockPos::new(
                at[0].floor() as i32,
                (at[1] - 0.1).floor() as i32,
                at[2].floor() as i32,
            );
            self.broadcast(
                Writer::packet(clientbound::LEVEL_EVENT)
                    .i32(LEVEL_EVENT_SMASH)
                    .position(below)
                    .i32(SMASH_PARTICLES)
                    .bool(false),
                None,
            );
        }
        self.shock(attacker, target, at);
        let push = match burst {
            // The velocity set cancels their fall, so that the next smash can follow.
            0 => [0.0, 0.01, 0.0],
            level => {
                let by = WIND_BURST[(level as usize).min(WIND_BURST.len()) - 1];
                self.play_sound_at(
                    "minecraft:entity.wind_charge.wind_burst",
                    from,
                    1.0,
                    1.0,
                    None,
                );
                self.blown_up(attacker, from, None, false);
                [0.0, BURST * by, 0.0]
            }
        };
        self.push_player(attacker, push);
    }

    /// Throws back whoever is around what was smashed.
    fn shock(&mut self, attacker: i32, target: Target, at: [f64; 3]) {
        let push = |pos: [f64; 3]| -> Option<[f64; 3]> {
            let d = [0, 1, 2].map(|i| pos[i] - at[i]);
            let far = d.iter().map(|v| v * v).sum::<f64>().sqrt();
            if far > SHOCK_RANGE {
                return None;
            }
            let strength = (1.0 - far / SHOCK_RANGE) * SHOCK;
            let flat = d[0].hypot(d[2]).max(1e-6);
            Some([d[0] / flat * strength, SHOCK * 0.5, d[2] / flat * strength])
        };
        for (&id, m) in &mut self.mobs {
            if Target::Mob(id) == target || !m.alive() || m.kind == mobs::MobKind::Warden {
                continue;
            }
            if let Some(v) = push(m.pos) {
                m.knockback[0] += v[0];
                m.knockback[1] += v[2];
                m.vel[1] = m.vel[1].max(v[1]);
            }
        }
        let pushed: Vec<(i32, [f64; 3])> = self
            .players
            .iter()
            .filter(|(&id, p)| {
                id != attacker && Target::Player(id) != target && p.alive && !p.flying
            })
            .filter_map(|(&id, p)| Some((id, push(p.pos)?)))
            .collect();
        for (id, v) in pushed {
            self.push_player(id, v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_longer_the_fall_the_harder_the_smash() {
        let none = Enchantments::NONE;
        assert_eq!(smash_bonus(2.0, &none), 8.0);
        assert_eq!(smash_bonus(3.0, &none), 12.0);
        assert_eq!(smash_bonus(8.0, &none), 22.0);
        assert_eq!(smash_bonus(30.0, &none), 44.0);
    }
}
