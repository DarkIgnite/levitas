//! Shields, following the Minecraft Wiki: held up (using the item), a shield blocks
//! attacks, arrows, fireballs and explosions from the front once it has been raised for
//! a quarter of a second. Blocking a hit of 3 or more wears it down; an axe blow
//! knocks it down for five seconds.

use levitas_nbt::{Compound, Tag};

use super::*;
use crate::components::set_contains;

const BLOCKS: &str = "minecraft:blocks_attacks";
/// Seconds a warden's blow keeps a shield down.
const WARDEN_DISABLES: f32 = 5.0;

const ENTITY_EVENT_SHIELD_BLOCK: i8 = 29;
const ENTITY_EVENT_SHIELD_DISABLED: i8 = 30;
const ENTITY_EVENT_OFFHAND_BREAK: i8 = 48;
/// Living entity flags: whether a hand is in use, and which.
pub(super) const DATA_LIVING_FLAGS: u8 = 8;
pub(super) const SERIALIZER_BYTE: i32 = 0;
pub(super) const HAND_ACTIVE: u8 = 0x01;
pub(super) const OFFHAND_ACTIVE: u8 = 0x02;

/// How hard a shield pushes back a melee attacker it blocks.
const SHIELD_KNOCKBACK: f64 = 0.5;

/// Whether a stack is held up against attacks when it is used.
pub(super) fn is_shield(stack: &Stack) -> bool {
    !stack.is_empty() && stack.has_component(BLOCKS)
}

/// What a shield does against a blow of `amount` of a type of damage that comes from
/// `angle` degrees off the way its holder looks: how much it stops, or `None` if it does
/// nothing against it.
fn stops(blocks: &Compound, damage_type: &str, angle: f64, amount: f32) -> Option<f32> {
    let is = |set: &Tag| set_contains("minecraft:damage_type", set, damage_type);
    if blocks.get("bypassed_by").is_some_and(is) {
        return None;
    }
    let Some(rules) = blocks.list("damage_reductions") else {
        return (angle < 90.0).then_some(amount);
    };
    let mut stopped = None;
    for rule in rules.iter().filter_map(Tag::as_compound) {
        let widest = rule.float("horizontal_blocking_angle").unwrap_or(90.0);
        if angle >= widest || !rule.get("type").is_none_or(is) {
            continue;
        }
        let base = rule.float("base").unwrap_or(0.0) as f32;
        let factor = rule.float("factor").unwrap_or(0.0) as f32;
        let part = (base + factor * amount).clamp(0.0, amount);
        stopped = Some(stopped.unwrap_or(0.0) + part);
    }
    stopped.map(|s: f32| s.min(amount))
}

impl World {
    /// Raises the shield in `hand`, if there is one. Returns whether there was.
    pub(super) fn raise_shield(&mut self, id: i32, hand: i32) -> bool {
        let tick = self.now();
        let Some(p) = self.players.get_mut(&id) else {
            return false;
        };
        if !is_shield(&p.inventory.slots[p.hand_slot(hand)]) {
            return false;
        }
        if p.alive && tick >= p.shield_ready {
            p.blocking = Some((hand, tick));
        }
        true
    }

    /// Lowers a raised shield.
    pub(super) fn lower_shield(&mut self, id: i32) {
        if let Some(p) = self.players.get_mut(&id) {
            p.blocking = None;
        }
    }

    /// What is left of a hit of `amount` coming from `from` that the player's shield
    /// takes; `None` if it does not. A blocked hit wears the shield, and a blow with an
    /// axe or the like (`disables`, in seconds) knocks it down.
    pub(super) fn shield_blocks(
        &mut self,
        id: i32,
        amount: f32,
        from: [f64; 3],
        disables: f32,
        damage_type: &str,
    ) -> Option<f32> {
        let tick = self.now();
        let (hand, blocks, angle) = self.raised_shield(id, from)?;
        let stopped = stops(&blocks, damage_type, angle, amount)?;
        let p = &self.players[&id];
        let slot = p.hand_slot(hand);
        let shield = p.inventory.slots[slot];
        let survival = p.survival();
        self.broadcast(entity_event(id, ENTITY_EVENT_SHIELD_BLOCK), None);
        let worn = blocks.compound("item_damage");
        let worn = |key: &str, default: f64| -> f32 {
            worn.and_then(|w| w.float(key)).unwrap_or(default) as f32
        };
        if stopped > 0.0 && stopped >= worn("threshold", 0.0) && survival {
            let event = if hand == 1 {
                ENTITY_EVENT_OFFHAND_BREAK
            } else {
                ENTITY_EVENT_MAINHAND_BREAK
            };
            let wear = (worn("base", 0.0) + worn("factor", 1.5) * stopped).floor();
            self.damage_item(id, slot, wear as i32, event);
        }
        let scale = blocks.float("disable_cooldown_scale").unwrap_or(1.0) as f32;
        let down = (disables * scale * 20.0).round().clamp(0.0, 1e9) as u64;
        if down > 0 {
            self.lower_shield(id);
            let p = self.players.get_mut(&id).expect("player exists");
            p.shield_ready = tick + down;
            self.broadcast(entity_event(id, ENTITY_EVENT_SHIELD_DISABLED), None);
            // Greys the shield out until it can be raised again.
            self.send(
                id,
                Writer::packet(clientbound::COOLDOWN)
                    .string(shield.info().map_or("minecraft:shield", |i| i.name))
                    .varint(down as i32),
            );
        }
        Some(amount - stopped)
    }

    /// The hand of the raised shield (raised long enough), what it blocks, and how far
    /// off the player's view `from` is, in degrees.
    fn raised_shield(&self, id: i32, from: [f64; 3]) -> Option<(i32, Compound, f64)> {
        let p = self.players.get(&id)?;
        let (hand, since) = p.blocking?;
        let shield = p.inventory.slots[p.hand_slot(hand)];
        let Some(Tag::Compound(blocks)) = shield.component(BLOCKS) else {
            return None;
        };
        let delay = blocks.float("block_delay_seconds").unwrap_or(0.0) * 20.0;
        if self.now() < since + delay.clamp(0.0, 1e6).round() as u64 {
            return None;
        }
        let yaw = f64::from(p.yaw).to_radians();
        let look = [-yaw.sin(), yaw.cos()];
        let to = [from[0] - p.pos[0], from[2] - p.pos[2]];
        let far = to[0].hypot(to[1]);
        let along = to[0] * look[0] + to[1] * look[1];
        // From right on top of them it comes from nowhere.
        let angle = if far < 1e-9 {
            180.0
        } else {
            (along / far).clamp(-1.0, 1.0).acos().to_degrees()
        };
        Some((hand, blocks, angle))
    }

    /// Whether the player holds a raised shield towards an arrow from `from`.
    pub(super) fn shield_faces(&self, id: i32, from: [f64; 3]) -> bool {
        self.raised_shield(id, from)
            .and_then(|(_, blocks, angle)| stops(&blocks, "minecraft:arrow", angle, 1.0))
            .is_some_and(|stopped| stopped >= 1.0)
    }

    /// A melee attacker whose blow a shield stopped is pushed back.
    pub(super) fn shield_knockback(&mut self, id: i32, attacker: i32) {
        let Some(at) = self.players.get(&id).map(|p| p.pos) else {
            return;
        };
        let push = |from: [f64; 3]| {
            let d = [from[0] - at[0], from[2] - at[2]];
            let len = d[0].hypot(d[1]).max(1e-6);
            [
                d[0] / len * SHIELD_KNOCKBACK,
                0.2,
                d[1] / len * SHIELD_KNOCKBACK,
            ]
        };
        if let Some(m) = self.mobs.get_mut(&attacker) {
            let v = push(m.pos);
            m.push(v);
        } else if let Some(m) = self.known_mob(attacker) {
            self.retaliations
                .push(super::mobs::Retaliation::Push(attacker, push(m.pos)));
        } else if let Some(from) = self.players.get(&attacker).map(|p| p.pos) {
            if attacker != id {
                self.push_player(attacker, push(from));
            }
        }
    }

    /// Where an entity that caused damage is, and for how many seconds its blows keep
    /// shields down: as its weapon says, and a warden's always.
    pub(super) fn attacker(&self, source: i32) -> Option<([f64; 3], f32)> {
        let disables = |held: &Stack| super::item_uses::weapon(held).map_or(0.0, |w| w.1);
        if let Some(p) = self.players.get(&source) {
            let held = p.inventory.slots[p.hand_slot(0)];
            return Some((p.pos, disables(&held)));
        }
        let mob = self.known_mob(source)?;
        let seconds = if mob.kind == mobs::MobKind::Warden {
            WARDEN_DISABLES
        } else {
            let (item, extra) = mob.weapon;
            let held = Stack {
                extra,
                ..Stack::new(item, 1)
            };
            disables(&held)
        };
        Some((mob.pos, seconds))
    }
}

pub(super) fn living_flags(id: i32, flags: u8) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_LIVING_FLAGS)
        .varint(SERIALIZER_BYTE)
        .u8(flags)
        .u8(0xFF)
}

#[cfg(test)]
mod tests {
    /// Ticks a shield must be up before it blocks, and an axe keeps it down.
    const RAISE_TICKS: u64 = 5;
    const DISABLED_TICKS: u64 = 100;

    use super::survival::Damage;
    use super::*;
    use crate::connection::Profile;

    fn player(w: &mut World, name: &str, at: [f64; 3]) -> i32 {
        let (out, frames) = mpsc::channel(100_000);
        std::mem::forget(frames); // keep the channel open
        let id = next_entity_id();
        let profile = Profile {
            name: name.to_owned(),
            uuid: id as u128,
            properties: Vec::new(),
        };
        w.players.insert(id, Player::new(profile, out, at));
        id
    }

    fn item(name: &str) -> Stack {
        Stack::new(ItemInfo::id_of(&format!("minecraft:{name}")).unwrap(), 1)
    }

    #[test]
    fn raised_shields_block_hits_from_the_front() {
        let dir = std::env::temp_dir().join(format!("levitas-shield-{}", std::process::id()));
        let (mut w, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        // Alice looks south (+z), a shield in her offhand; Bob stands in front of her.
        let alice = player(&mut w, "Alice", [0.5, -60.0, 0.5]);
        let bob = player(&mut w, "Bob", [0.5, -60.0, 2.5]);
        w.players.get_mut(&alice).unwrap().inventory.slots[OFFHAND] = item("shield");
        let hit = |w: &mut World, by: i32| {
            w.players.get_mut(&alice).unwrap().hurt_ticks = 0;
            w.damage_from(alice, 4.0, Damage::Player(by), Some(by))
        };

        assert!(w.raise_shield(alice, 1));
        assert!(hit(&mut w, bob), "not up long enough yet");
        w.tick += RAISE_TICKS;
        let health = w.players[&alice].health;
        assert!(!hit(&mut w, bob), "blocked");
        assert_eq!(w.players[&alice].health, health);
        assert_eq!(w.players[&alice].inventory.slots[OFFHAND].damage, 5);

        // From behind the shield does nothing.
        let carol = player(&mut w, "Carol", [0.5, -60.0, -2.5]);
        assert!(hit(&mut w, carol));

        // An axe knocks the shield down for five seconds.
        let held = w.players[&bob].hand_slot(0);
        w.players.get_mut(&bob).unwrap().inventory.slots[held] = item("iron_axe");
        assert!(!hit(&mut w, bob));
        assert!(w.players[&alice].blocking.is_none());
        w.raise_shield(alice, 1);
        assert!(w.players[&alice].blocking.is_none(), "still knocked down");
        w.tick += DISABLED_TICKS;
        w.raise_shield(alice, 1);
        assert!(w.players[&alice].blocking.is_some());
    }

    #[test]
    fn blocked_blows_push_back_and_boosts_and_chorus_work() {
        let dir = std::env::temp_dir().join(format!("levitas-shield2-{}", std::process::id()));
        let (mut w, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        w.chunk(0, 0);
        let alice = player(&mut w, "Alice", [0.5, -60.0, 0.5]);
        w.players.get_mut(&alice).unwrap().inventory.slots[OFFHAND] = item("shield");
        assert!(w.raise_shield(alice, 1));
        w.tick += RAISE_TICKS;
        let zombie = next_entity_id();
        let m = super::super::mobs::Mob::new(
            super::super::mobs::MobKind::Zombie,
            [0.5, -60.0, 2.0],
            &mut w.rng,
        );
        w.mobs.insert(zombie, m);
        assert!(!w.damage_from(alice, 3.0, Damage::Mob("Zombie"), Some(zombie)));
        assert!(
            w.mobs[&zombie].knockback[1] > 0.0,
            "the zombie is pushed away"
        );

        // Health Boost II: 8 more health to fill.
        w.add_effect(
            alice,
            levitas_registry::Effect {
                id: levitas_registry::mob_effect::HEALTH_BOOST,
                duration: 200,
                amplifier: 1,
            },
        );
        assert_eq!(w.players[&alice].max_health(), 28.0);
        w.heal(alice, 100.0);
        assert_eq!(w.players[&alice].health, 28.0);

        // Chorus fruit lands the eater somewhere else, on their feet.
        let before = w.players[&alice].pos;
        w.teleport_randomly(alice, 16.0);
        let after = w.players[&alice].pos;
        assert!(before != after);
        assert!((after[0] - before[0]).abs() <= 8.0 && (after[2] - before[2]).abs() <= 8.0);
    }

    /// A mob is out of `World::mobs` during its own turn; its blows still count as its.
    #[test]
    fn blows_from_a_mobs_own_turn_are_known_as_its() {
        let dir = std::env::temp_dir().join(format!("levitas-turn-{}", std::process::id()));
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
        w.day_time = 18_000;
        let alice = player(&mut w, "Alice", [0.5, -60.0, 0.5]);
        let uuid = w.players[&alice].profile.uuid;
        let mob = |w: &mut World, kind, at: [f64; 3]| {
            let id = next_entity_id();
            let mut m = super::super::mobs::Mob::new(kind, at, &mut w.rng);
            m.age = 0;
            w.mobs.insert(id, m);
            id
        };
        let zombie = mob(
            &mut w,
            super::super::mobs::MobKind::Zombie,
            [0.5, -60.0, 1.7],
        );
        let wolf = mob(
            &mut w,
            super::super::mobs::MobKind::Wolf,
            [-6.5, -60.0, -6.5],
        );
        w.mobs.get_mut(&wolf).unwrap().owner = Some(uuid);
        let turns = |w: &mut World, done: &dyn Fn(&World) -> bool| {
            for _ in 0..200 {
                w.tick += 1;
                w.tick_mobs();
                if done(w) {
                    return true;
                }
            }
            false
        };

        // It connects: harder on Hard, the player's wolf takes note, and so do the stats.
        crate::rules::set_difficulty(crate::rules::Difficulty::Hard);
        assert!(turns(&mut w, &|w| w.players[&alice].last_damage > 0.0));
        crate::rules::set_difficulty(crate::rules::Difficulty::Normal);
        assert_eq!(w.players[&alice].last_damage, 4.5);
        assert!(w.players[&alice].hurt_by.is_some());
        assert_eq!(w.mobs[&wolf].prey, Some(zombie));

        // Against a raised shield it does nothing but push the zombie away.
        w.mobs.remove(&wolf);
        let p = w.players.get_mut(&alice).unwrap();
        p.inventory.slots[OFFHAND] = item("shield");
        p.hurt_ticks = 0;
        let health = p.health;
        w.mobs.get_mut(&zombie).unwrap().pos = [0.5, -60.0, 1.7];
        assert!(w.raise_shield(alice, 1));
        w.tick += RAISE_TICKS;
        assert!(turns(&mut w, &|w| {
            w.mobs[&zombie].knockback != [0.0; 2]
        }));
        assert_eq!(w.players[&alice].health, health);
    }
}
