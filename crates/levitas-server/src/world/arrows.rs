//! Arrows: shot from bows by players and skeletons, flying under gravity, hurting what
//! they hit and sticking in blocks.
//!
//! Behaviour follows the Minecraft Wiki: an arrow loses 1% of its speed each tick and
//! falls 0.05 blocks per tick faster; on a hit it deals its base damage (2) times its
//! speed, rounded up, plus a random bonus when the bow was fully drawn. Arrows stuck in
//! blocks can be picked up when a player shot them, and vanish after a minute.

use levitas_protocol::angle;
use levitas_registry::{collision_boxes, entity_type};

use super::dragon::Struck;
use super::*;
use crate::world::survival::Damage;

const GRAVITY: f64 = 0.05;
const DRAG: f64 = 0.99;
const BASE_DAMAGE: f64 = 2.0;
/// Ticks an arrow stays stuck in a block.
const STUCK_TICKS: u32 = 1200;
/// Ticks before an arrow can hit the one who shot it (it starts inside them).
const SAFE_FROM_SHOOTER: u32 = 5;
/// Fraction of a block between two collision checks along the flight.
const SAMPLE: f64 = 0.1;
/// Ticks of drawing that make a fully drawn bow.
const FULL_DRAW: f64 = 20.0;

/// How an arrow leaves the bow: from where, which way, how fast (blocks per tick), how
/// wildly (0 is perfect aim), and whether the bow was fully drawn.
#[derive(Default)]
pub struct Shot {
    pub from: [f64; 3],
    pub dir: [f64; 3],
    pub speed: f64,
    pub inaccuracy: f64,
    pub critical: bool,
    /// Damage per unit of speed: 2, more with power.
    pub base_damage: f64,
    /// Whether players may pick the arrow up (not from infinity bows).
    pub pickup: bool,
    /// Whether the arrow is aflame (flame), setting what it hits on fire.
    pub flaming: bool,
    /// The potion of a tipped arrow.
    pub potion: Option<u8>,
    /// What the arrow does to what it hits, as a stray's slows it for 30 seconds.
    pub hit_effect: Option<levitas_registry::Effect>,
    /// The bow's punch level: extra knockback.
    pub punch: u32,
    /// How many more mobs a crossbow arrow with piercing goes through.
    pub pierce: u8,
    /// A thrown trident: the item itself, which comes back when picked up.
    pub trident: Option<Stack>,
    /// A spectral arrow (its glow is the `hit_effect`).
    pub spectral: bool,
    /// What shot it: a bow or crossbow.
    pub weapon: Option<Box<Stack>>,
}

pub struct Arrow {
    pub(super) pos: [f64; 3],
    pub(super) vel: [f64; 3],
    /// Entity ID of whoever shot it, and whether that was a player (who may pick it up).
    pub(super) shooter: i32,
    pub(super) by_player: bool,
    critical: bool,
    base_damage: f64,
    pub(super) pickup: bool,
    flaming: bool,
    potion: Option<u8>,
    hit_effect: Option<levitas_registry::Effect>,
    punch: u32,
    pub(super) stuck: Option<u32>,
    age: u32,
    pierce: u8,
    pierced: Vec<i32>,
    pub(super) trident: Option<Stack>,
    spectral: bool,
    /// A loyal trident flying back to its thrower.
    pub(super) returning: bool,
    /// Whether a trident already hit something (it then drops away).
    pub(super) dealt: bool,
    /// What a player shot it with, and what it has killed so far.
    weapon: Option<Box<Stack>>,
    victims: Vec<super::conditions::Subject>,
}

impl Arrow {
    pub(super) fn type_name(&self) -> &'static str {
        if self.trident.is_some() {
            "minecraft:trident"
        } else if self.spectral {
            "minecraft:spectral_arrow"
        } else {
            "minecraft:arrow"
        }
    }
}

/// Who an arrow hits.
pub(super) enum Hit {
    Block,
    Player(i32),
    Mob(i32),
    /// Something that took the arrow and is dealt with already (the dragon, a crystal).
    Gone,
}

impl World {
    /// Shoots an arrow for `shooter` (a player when `by_player`).
    pub(super) fn shoot_arrow(&mut self, shooter: i32, by_player: bool, shot: Shot) {
        let Shot {
            from,
            dir,
            speed,
            inaccuracy,
            critical,
            base_damage,
            pickup,
            flaming,
            potion,
            hit_effect,
            punch,
            pierce,
            trident,
            spectral,
            weapon,
        } = shot;
        let length = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2])
            .sqrt()
            .max(1e-9);
        let mut d = dir.map(|v| v / length);
        for v in &mut d {
            // A rough normal spread from the sum of uniform rolls.
            let spread: f64 = (0..4).map(|_| self.rng.f64() - 0.5).sum::<f64>() * 2.0;
            *v += spread * 0.0075 * inaccuracy;
        }
        let vel = d.map(|v| v * speed);
        super::vibrations::shot(self, shooter, from);
        let id = next_entity_id();
        let arrow = Arrow {
            pos: from,
            vel,
            shooter,
            by_player,
            critical,
            base_damage,
            pickup,
            flaming,
            potion,
            hit_effect,
            punch,
            stuck: None,
            age: 0,
            pierce,
            pierced: Vec::new(),
            trident,
            spectral,
            returning: false,
            dealt: false,
            weapon,
            victims: Vec::new(),
        };
        for packet in arrow_spawn(id, &arrow) {
            self.broadcast(packet, None);
        }
        self.arrows.insert(id, arrow);
        if trident.is_some() {
            self.play_sound_at("minecraft:item.trident.throw", from, 1.0, 1.0, None);
        } else if shooter != 0 {
            // (A dispenser makes its own sound.)
            let pitch = 1.0 / (self.rng.f64() as f32 * 0.4 + 1.2) + 0.5;
            self.play_sound_at("minecraft:entity.arrow.shoot", from, 1.0, pitch, None);
        }
    }

    pub(super) fn tick_arrows(&mut self) {
        let ids: Vec<i32> = self.arrows.keys().copied().collect();
        for id in ids {
            let Some(mut arrow) = self.arrows.remove(&id) else {
                continue;
            };
            arrow.age += 1;
            match self.trident_returns(id, &mut arrow) {
                Some(true) => continue,
                Some(false) => {
                    self.arrows.insert(id, arrow);
                    continue;
                }
                None => {}
            }
            if let Some(ticks) = arrow.stuck.as_mut() {
                *ticks += 1;
                if *ticks >= STUCK_TICKS || self.pick_up_arrow(id, &arrow) {
                    self.broadcast(items::remove_entity(id), None);
                    continue;
                }
                self.arrows.insert(id, arrow);
                continue;
            }
            if (arrow.age > STUCK_TICKS && arrow.trident.is_none())
                || arrow.pos[1] < f64::from(MIN_Y - 64)
            {
                self.broadcast(items::remove_entity(id), None);
                continue;
            }
            let burning = arrow.flaming;
            let missile = arrow.missile(id);
            let hit = self.with_missile(missile, |w| w.fly(&mut arrow));
            if arrow.flaming && !burning {
                // The dragon threw it back alight.
                self.broadcast(
                    Writer::packet(clientbound::SET_ENTITY_DATA)
                        .varint(id)
                        .u8(0) // flags every entity has
                        .varint(0) // a byte
                        .u8(0x01) // on fire
                        .u8(0xFF),
                    None,
                );
            }
            match hit {
                None => {
                    arrow.vel = arrow.vel.map(|v| v * DRAG);
                    arrow.vel[1] -= GRAVITY;
                    self.arrows.insert(id, arrow);
                }
                Some(Hit::Block) => {
                    let missile = arrow.missile(id);
                    self.with_missile(missile, |w| {
                        w.projectile_landed(arrow.pos, arrow.vel, true, arrow.shooter);
                    });
                    self.shoot_flower(arrow.pos, arrow.vel);
                    arrow.stuck = Some(0);
                    arrow.vel = [0.0; 3];
                    let sound = if arrow.trident.is_some() {
                        "minecraft:item.trident.hit_ground"
                    } else {
                        "minecraft:entity.arrow.hit"
                    };
                    self.play_sound_at(sound, arrow.pos, 1.0, 1.1, None);
                    // Tell clients where it ended up, in case their flight differed.
                    self.broadcast(
                        Writer::packet(clientbound::ENTITY_POSITION_SYNC)
                            .varint(id)
                            .varint(0) // a linear path
                            .f64(arrow.pos[0])
                            .f64(arrow.pos[1])
                            .f64(arrow.pos[2])
                            .f32(0.0)
                            .f32(0.0)
                            .bool(false),
                        None,
                    );
                    self.arrows.insert(id, arrow);
                }
                Some(hit) => {
                    // A shield turns the arrow away: it bounces back and falls.
                    if let Hit::Player(pid) = hit {
                        let from = [
                            arrow.pos[0] - arrow.vel[0] * 4.0,
                            arrow.pos[1],
                            arrow.pos[2] - arrow.vel[2] * 4.0,
                        ];
                        if self.shield_faces(pid, from) {
                            self.arrow_hits(id, &mut arrow, hit);
                            arrow.vel = arrow.vel.map(|v| v * -0.1);
                            arrow.pos = [
                                arrow.pos[0] + arrow.vel[0] * 5.0,
                                arrow.pos[1],
                                arrow.pos[2] + arrow.vel[2] * 5.0,
                            ];
                            arrow.critical = false;
                            self.arrows.insert(id, arrow);
                            continue;
                        }
                    }
                    // A trident falls away from what it hit; it stays to be picked up.
                    if arrow.trident.is_some() {
                        if !arrow.dealt {
                            let missile = arrow.missile(id);
                            self.with_missile(missile, |w| w.trident_hits(&mut arrow, hit));
                        }
                        self.arrows.insert(id, arrow);
                        continue;
                    }
                    // Piercing: on through the mob, to the next.
                    if let Hit::Mob(mid) = hit {
                        if arrow.pierce > 0 {
                            self.arrow_hits(id, &mut arrow, hit);
                            arrow.pierce -= 1;
                            arrow.pierced.push(mid);
                            self.arrows.insert(id, arrow);
                            continue;
                        }
                    }
                    self.arrow_hits(id, &mut arrow, hit);
                    self.broadcast(items::remove_entity(id), None);
                }
            }
        }
    }

    /// Moves an arrow along its velocity, stopping at the first block or entity in the
    /// way.
    fn fly(&mut self, arrow: &mut Arrow) -> Option<Hit> {
        let speed = arrow.vel.iter().map(|v| v * v).sum::<f64>().sqrt();
        let steps = (speed / SAMPLE).ceil().max(1.0) as usize;
        let step = arrow.vel.map(|v| v / steps as f64);
        let damage = (speed * arrow.base_damage).ceil() as f32;
        for _ in 0..steps {
            let next = [0, 1, 2].map(|i| arrow.pos[i] + step[i]);
            match self.dragon_or_crystal_at(next, damage, arrow.shooter, true) {
                Struck::Hit => {
                    arrow.pos = next;
                    return Some(Hit::Gone);
                }
                // Off a sitting dragon, burning.
                Struck::Bounced => {
                    arrow.vel = arrow.vel.map(|v| v * -0.1);
                    arrow.flaming = true;
                    return None;
                }
                Struck::Nothing => {}
            }
            if self.shoot_knot(next) {
                arrow.pos = next;
                return Some(Hit::Gone);
            }
            if let Some(hit) = self.entity_at(next, arrow) {
                arrow.pos = next;
                return Some(hit);
            }
            if self.point_in_block(next) {
                return Some(Hit::Block);
            }
            arrow.pos = next;
        }
        None
    }

    /// Whether a point lies inside a block's collision shape (or an unloaded chunk).
    pub(super) fn point_in_block(&self, at: [f64; 3]) -> bool {
        let pos = BlockPos::new(
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        );
        if !(MIN_Y..=MAX_Y).contains(&pos.y) {
            return false;
        }
        let Some(chunk) = self.chunks.get(&pos.chunk()) else {
            return true;
        };
        let state = chunk.get((pos.x & 15) as usize, pos.y, (pos.z & 15) as usize);
        let local = [
            at[0] - f64::from(pos.x),
            at[1] - f64::from(pos.y),
            at[2] - f64::from(pos.z),
        ];
        collision_boxes(state)
            .iter()
            .any(|b| (0..3).all(|i| local[i] >= f64::from(b[i]) && local[i] <= f64::from(b[i + 3])))
    }

    /// A player or mob whose hitbox contains `at`, other than the shooter early on.
    fn entity_at(&self, at: [f64; 3], arrow: &Arrow) -> Option<Hit> {
        let skip_shooter = arrow.age <= SAFE_FROM_SHOOTER;
        let inside = |pos: [f64; 3], width: f64, height: f64| {
            let half = width / 2.0 + 0.15; // the arrow's own size
            (at[0] - pos[0]).abs() <= half
                && (at[2] - pos[2]).abs() <= half
                && at[1] >= pos[1] - 0.15
                && at[1] <= pos[1] + height + 0.15
        };
        for (&id, p) in &self.players {
            if p.takes_part() && !(skip_shooter && id == arrow.shooter) && inside(p.pos, 0.6, 1.8) {
                return Some(Hit::Player(id));
            }
        }
        // A rider never hits the mob it rides, nor (early on) whoever rides with it.
        let mount = self
            .mobs
            .get(&arrow.shooter)
            .and_then(super::jockeys::mount_of);
        for (&id, m) in self.mobs.touching(at) {
            let (width, height) = m.size();
            if m.alive()
                && !(skip_shooter && id == arrow.shooter)
                && mount != Some(id)
                && !(skip_shooter && mount.is_some() && super::jockeys::mount_of(m) == mount)
                && !arrow.pierced.contains(&id)
                && inside(m.pos, width, height)
            {
                return Some(Hit::Mob(id));
            }
        }
        None
    }

    /// An arrow hits something, and what it kills is remembered: more may follow.
    fn arrow_hits(&mut self, id: i32, arrow: &mut Arrow, hit: Hit) {
        let missile = arrow.missile(id);
        let target = match hit {
            Hit::Player(id) | Hit::Mob(id) => id,
            Hit::Block | Hit::Gone => return,
        };
        let lives = |w: &World| match w.players.get(&target) {
            Some(p) => p.alive,
            None => w.mobs.get(&target).is_some_and(|m| m.alive()),
        };
        let shooter = arrow.shooter;
        let victim = (arrow.by_player && self.awaits(shooter, "minecraft:killed_by_arrow"))
            .then(|| self.subject(target).filter(|_| lives(self)))
            .flatten();
        self.with_missile(missile, |w| w.arrow_strikes(arrow, hit));
        if let Some(victim) = victim.filter(|_| !lives(self)) {
            arrow.victims.push(victim);
            let weapon = arrow.weapon.as_deref().copied().unwrap_or(Stack::EMPTY);
            self.killed_by_arrow(shooter, &arrow.victims, weapon);
        }
    }

    fn arrow_strikes(&mut self, arrow: &Arrow, hit: Hit) {
        let speed = arrow.vel.iter().map(|v| v * v).sum::<f64>().sqrt();
        let mut damage = (speed * arrow.base_damage).ceil();
        if arrow.critical {
            damage += f64::from(self.rng.below(damage as u32 / 2 + 2));
        }
        let damage = damage.min(f64::from(i32::MAX)) as f32;
        let horizontal = arrow.vel[0].hypot(arrow.vel[2]).max(1e-9);
        let away = [arrow.vel[0] / horizontal, arrow.vel[2] / horizontal];
        let shooter_name = if arrow.by_player {
            self.players
                .get(&arrow.shooter)
                .map_or("an arrow", |_| "a player")
        } else {
            self.mobs
                .get(&arrow.shooter)
                .map_or("Skeleton", |m| m.kind.display())
        };
        match hit {
            Hit::Player(id) => {
                let hurt =
                    self.damage_from(id, damage, Damage::Arrow(shooter_name), Some(arrow.shooter));
                if !hurt {
                    return;
                }
                if arrow.flaming {
                    self.ignite_player(id, 100);
                }
                let punch = 0.3 + 0.6 * f64::from(arrow.punch);
                self.push_player(id, [away[0] * punch, 0.1, away[1] * punch]);
                if let Some(effect) = arrow.hit_effect {
                    self.add_effect(id, effect);
                }
                // A tipped arrow gives its potion's effects for an eighth of the time
                // (instant ones in full).
                for mut effect in arrow
                    .potion
                    .map(crate::potions::effects)
                    .unwrap_or_default()
                {
                    effect.duration = (effect.duration / 8).max(1);
                    self.add_effect(id, effect);
                }
            }
            Hit::Mob(id) => {
                let by = arrow.by_player.then_some(arrow.shooter);
                // An arrow that did not hurt (dodged, or during the hurt cooldown) leaves
                // no fire or effects.
                if !self.hit_mob(id, damage, by, away, "minecraft:arrow") {
                    return self.play_sound_at(
                        "minecraft:entity.arrow.hit",
                        arrow.pos,
                        1.0,
                        1.1,
                        None,
                    );
                }
                if !arrow.by_player {
                    super::grudges::provoke(self, id, arrow.shooter);
                }
                if arrow.punch > 0 {
                    let punch = 0.6 * f64::from(arrow.punch);
                    if let Some(m) = self.mobs.get_mut(&id) {
                        m.push([away[0] * punch, 0.1, away[1] * punch]);
                    }
                }
                if arrow.flaming {
                    self.ignite_mob(id, 100);
                }
                if let Some(effect) = arrow.hit_effect {
                    self.add_mob_effect(id, effect);
                }
                for mut effect in arrow
                    .potion
                    .map(crate::potions::effects)
                    .unwrap_or_default()
                {
                    effect.duration = (effect.duration / 8).max(1);
                    self.add_mob_effect(id, effect);
                }
            }
            Hit::Block | Hit::Gone => {}
        }
        self.play_sound_at("minecraft:entity.arrow.hit", arrow.pos, 1.0, 1.1, None);
    }

    /// A player walking over an arrow they may take picks it up. Returns whether one did.
    fn pick_up_arrow(&mut self, id: i32, arrow: &Arrow) -> bool {
        if !arrow.pickup {
            return false;
        }
        let name = if arrow.spectral {
            "minecraft:spectral_arrow"
        } else if arrow.potion.is_some() {
            "minecraft:tipped_arrow"
        } else {
            "minecraft:arrow"
        };
        let Some(item) = ItemInfo::id_of(name) else {
            return false;
        };
        let picked = arrow.trident.unwrap_or_else(|| {
            let mut s = Stack::new(item, 1);
            s.potion = arrow.potion;
            s
        });
        let taker = self.players.iter().find(|(_, p)| {
            p.takes_part()
                && (p.pos[0] - arrow.pos[0]).abs() < 1.0
                && (p.pos[2] - arrow.pos[2]).abs() < 1.0
                && (p.pos[1] + 0.9 - arrow.pos[1]).abs() < 1.5
        });
        let Some((&pid, _)) = taker else {
            return false;
        };
        // A trident goes back to its thrower only.
        if arrow.trident.is_some() && pid != arrow.shooter {
            return false;
        }
        let p = self.players.get_mut(&pid).expect("found");
        if p.survival() {
            let (changed, left) = p.inventory.add(picked);
            if left > 0 {
                return false;
            }
            let updates: Vec<Writer> = changed
                .into_iter()
                .map(|slot| p.inventory.set_slot_packet(slot))
                .collect();
            for update in updates {
                self.send(pid, update);
            }
        }
        self.broadcast(
            Writer::packet(clientbound::TAKE_ITEM_ENTITY)
                .varint(id)
                .varint(pid)
                .varint(1),
            None,
        );
        true
    }

    /// Arrows in flight or stuck, for a player who just joined.
    pub(super) fn arrow_packets(&self) -> Vec<Writer> {
        self.arrows
            .iter()
            .flat_map(|(&id, arrow)| arrow_spawn(id, arrow))
            .collect()
    }

    /// A player starts drawing a bow; it shoots when they let go. Returns whether the
    /// item was a bow they can use (they need arrows unless in creative).
    pub(super) fn start_drawing(&mut self, id: i32, hand: i32) -> bool {
        let tick = self.now();
        let Some(p) = self.players.get_mut(&id) else {
            return false;
        };
        let held = p.inventory.slots[p.hand_slot(hand)];
        if held.info().map(|i| i.name) != Some("minecraft:bow") {
            return false;
        }
        let has_arrows = !p.survival() || find_arrows(p).is_some();
        if p.alive && has_arrows {
            p.drawing = Some((hand, tick));
        }
        true
    }

    /// A player lets go of a drawn bow: the longer it was drawn (up to a second), the
    /// faster the arrow flies.
    pub(super) fn release_bow(&mut self, id: i32) {
        let tick = self.now();
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        let Some((hand, start)) = p.drawing.take() else {
            return;
        };
        if !p.inventory.slots[p.hand_slot(hand)].is_named("minecraft:bow") {
            return;
        }
        let f = (tick.saturating_sub(start) as f64) / FULL_DRAW;
        let power = ((f * f + f * 2.0) / 3.0).min(1.0);
        if power < 0.1 {
            return;
        }
        let survival = p.survival();
        let arrow_slot = find_arrows(p);
        if survival && arrow_slot.is_none() {
            return;
        }
        let bow_slot = p.hand_slot(hand);
        let bow = p.inventory.slots[bow_slot].enchants;
        let ammo = arrow_slot.map_or(Stack::EMPTY, |slot| p.inventory.slots[slot]);
        let potion = ammo.potion.filter(|_| {
            ammo.info()
                .is_some_and(|i| i.name == "minecraft:tipped_arrow")
        });
        // Infinity spares plain arrows only; tipped ones are used up.
        let spectral = ammo.is_named("minecraft:spectral_arrow");
        let infinity = bow.level_of("minecraft:infinity") > 0 && potion.is_none() && !spectral;
        let power_level = bow.level_of("minecraft:power");
        let (eye, look, _) = p.eye_ray();
        if survival {
            // Infinity bows keep their arrows.
            if !infinity {
                let slot = arrow_slot.expect("checked");
                p.inventory.take(slot, 1);
                let update = p.inventory.set_slot_packet(slot);
                self.send(id, update);
            }
            self.damage_item(id, bow_slot, 1, ENTITY_EVENT_MAINHAND_BREAK);
        }
        let bow_item = self.players[&id].inventory.slots[bow_slot].item;
        self.stat(id, levitas_registry::stat_type::USED, bow_item, 1);
        let shot = Shot {
            from: eye,
            dir: look,
            speed: power * 3.0,
            inaccuracy: 1.0,
            critical: power >= 1.0,
            base_damage: BASE_DAMAGE
                + if power_level > 0 {
                    0.5 * f64::from(power_level) + 0.5
                } else {
                    0.0
                },
            pickup: survival && !infinity,
            flaming: bow.level_of("minecraft:flame") > 0,
            potion,
            spectral,
            hit_effect: spectral.then(glow),
            punch: bow.level_of("minecraft:punch"),
            ..Default::default()
        };
        self.shoot_arrow(id, true, shot);
    }
}

/// What a spectral arrow does to what it hits: it glows for ten seconds.
pub(super) fn glow() -> levitas_registry::Effect {
    levitas_registry::Effect {
        id: levitas_registry::mob_effect::GLOWING,
        duration: 200,
        amplifier: 0,
    }
}

/// What a skeleton's arrow does to what it hits: a stray's slows for 30 seconds, a
/// bogged's poisons for 4 and a parched's weakens for 30.
pub(super) fn skeleton_arrow_effect(
    kind: super::mobs::MobKind,
) -> Option<levitas_registry::Effect> {
    use levitas_registry::{mob_effect, Effect};
    let (id, seconds) = match kind {
        super::mobs::MobKind::Stray => (mob_effect::SLOWNESS, 30),
        super::mobs::MobKind::Bogged => (mob_effect::POISON, 4),
        super::mobs::MobKind::Parched => (mob_effect::WEAKNESS, 30),
        _ => return None,
    };
    Some(Effect {
        id,
        duration: seconds * 20,
        amplifier: 0,
    })
}

/// The inventory slot of the arrows a bow uses: offhand first, then the hotbar and the
/// rest of the inventory.
pub(super) fn find_arrows(p: &Player) -> Option<usize> {
    let arrows = [
        "minecraft:arrow",
        "minecraft:tipped_arrow",
        "minecraft:spectral_arrow",
    ]
    .map(ItemInfo::id_of);
    std::iter::once(OFFHAND)
        .chain(HOTBAR..HOTBAR + 9)
        .chain(9..HOTBAR)
        .find(|&slot| {
            let s = p.inventory.slots[slot];
            !s.is_empty() && arrows.contains(&Some(s.item))
        })
}

/// An arrow appearing: a tipped one trails particles of its potion's colour (entity
/// data 11, -1 for none).
fn arrow_spawn(id: i32, arrow: &Arrow) -> Vec<Writer> {
    const DATA_COLOR: u8 = 11;
    const SERIALIZER_VARINT: i32 = 1;
    let mut packets = vec![arrow_add(id, arrow)];
    if let Some(t) = arrow.trident {
        packets.push(super::ranged::trident_data(id, t));
    }
    if let Some(potion) = arrow.potion {
        let color = crate::potions::color(potion) | 0xFF00_0000_u32 as i32;
        packets.push(
            Writer::packet(clientbound::SET_ENTITY_DATA)
                .varint(id)
                .u8(DATA_COLOR)
                .varint(SERIALIZER_VARINT)
                .varint(color)
                .u8(0xFF),
        );
    }
    packets
}

fn arrow_add(id: i32, arrow: &Arrow) -> Writer {
    let yaw = (arrow.vel[0].atan2(arrow.vel[2])).to_degrees() as f32;
    let pitch = (arrow.vel[1].atan2(arrow.vel[0].hypot(arrow.vel[2]))).to_degrees() as f32;
    Writer::packet(clientbound::ADD_ENTITY)
        .varint(id)
        .uuid(id as u128)
        .varint(if arrow.trident.is_some() {
            entity_type::TRIDENT
        } else if arrow.spectral {
            entity_type::SPECTRAL_ARROW
        } else {
            entity_type::ARROW
        })
        .f64(arrow.pos[0])
        .f64(arrow.pos[1])
        .f64(arrow.pos[2])
        .lp_vec3([arrow.vel[0], arrow.vel[1], arrow.vel[2]])
        .u8(angle(pitch))
        .u8(angle(yaw))
        .u8(0)
        .varint(arrow.shooter + 1)
}

impl Arrow {
    pub(super) fn pos(&self) -> [f64; 3] {
        self.pos
    }

    /// It, as what strikes something.
    fn missile(&self, id: i32) -> super::deeds::Missile {
        super::deeds::Missile {
            id,
            name: self.entity_name(),
            pos: self.pos,
            kind: if self.trident.is_some() {
                "minecraft:trident"
            } else {
                "minecraft:arrow"
            },
            owner: Some(self.shooter).filter(|&s| s != 0),
        }
    }

    /// The type of entity it is.
    pub(super) fn entity_name(&self) -> &'static str {
        if self.trident.is_some() {
            "minecraft:trident"
        } else if self.spectral {
            "minecraft:spectral_arrow"
        } else {
            "minecraft:arrow"
        }
    }

    /// The arrow (or thrown trident) as vanilla saves it.
    pub(super) fn to_nbt(&self, owner: Option<u128>) -> levitas_nbt::Compound {
        let id = self.entity_name();
        let item = self.trident.unwrap_or_else(|| {
            let name = if self.spectral {
                "minecraft:spectral_arrow"
            } else if self.potion.is_some() {
                "minecraft:tipped_arrow"
            } else {
                "minecraft:arrow"
            };
            let mut s = Stack::new(ItemInfo::id_of(name).unwrap_or(0), 1);
            s.potion = self.potion;
            s
        });
        let mut nbt = levitas_nbt::Compound::new()
            .with("id", id)
            .with("Pos", super::saved_entities::doubles(self.pos))
            .with("Motion", super::saved_entities::doubles(self.vel))
            .with(
                "Rotation",
                vec![levitas_nbt::Tag::Float(0.0), levitas_nbt::Tag::Float(0.0)],
            )
            .with("inGround", self.stuck.is_some())
            .with("life", self.stuck.unwrap_or(0).min(i16::MAX as u32) as i16)
            .with("pickup", i8::from(self.pickup))
            .with("damage", self.base_damage)
            .with("crit", self.critical)
            .with("PierceLevel", self.pierce as i8)
            .with("item", item.to_nbt());
        if let Some(owner) = owner {
            nbt.insert("Owner", super::saved_entities::uuid_ints(owner));
        }
        if self.trident.is_some() {
            nbt.insert("DealtDamage", self.dealt);
        }
        if let Some(weapon) = &self.weapon {
            nbt.insert("weapon", weapon.to_nbt());
        }
        nbt
    }

    /// A saved arrow or thrown trident, with the entity ID of its owner if they are
    /// here.
    pub(super) fn from_nbt(nbt: &levitas_nbt::Compound, owner: Option<i32>) -> Option<Arrow> {
        let trident = match nbt.str("id")? {
            "minecraft:arrow" | "minecraft:spectral_arrow" => false,
            "minecraft:trident" => true,
            _ => return None,
        };
        let item = nbt
            .compound("item")
            .map(Stack::from_nbt)
            .unwrap_or(Stack::EMPTY);
        let in_ground = nbt.int("inGround").unwrap_or(0) != 0;
        Some(Arrow {
            pos: super::saved_entities::triple_of(nbt, "Pos")?,
            vel: super::saved_entities::triple_of(nbt, "Motion").unwrap_or([0.0; 3]),
            shooter: owner.unwrap_or(0),
            by_player: nbt.int("pickup").unwrap_or(0) == 1 || owner.is_some(),
            critical: nbt.int("crit").unwrap_or(0) != 0,
            base_damage: nbt.float("damage").unwrap_or(BASE_DAMAGE),
            pickup: nbt.int("pickup").unwrap_or(0) == 1,
            flaming: false,
            potion: if trident { None } else { item.potion },
            spectral: nbt.str("id") == Some("minecraft:spectral_arrow"),
            hit_effect: (nbt.str("id") == Some("minecraft:spectral_arrow")).then(glow),
            punch: 0,
            stuck: in_ground.then(|| nbt.int("life").unwrap_or(0).max(0) as u32),
            age: 0,
            pierce: nbt.int("PierceLevel").unwrap_or(0).clamp(0, 255) as u8,
            pierced: Vec::new(),
            trident: trident.then_some(item).filter(|s| !s.is_empty()),
            returning: false,
            dealt: nbt.int("DealtDamage").unwrap_or(0) != 0,
            weapon: nbt.compound("weapon").map(|w| Box::new(Stack::from_nbt(w))),
            victims: Vec::new(),
        })
    }

    pub(super) fn chunk(&self) -> (i32, i32) {
        super::chunk_of(self.pos)
    }
}

/// An arrow's spawn packets, for saved ones coming back.
pub(super) fn spawn_saved(id: i32, arrow: &Arrow) -> Vec<Writer> {
    arrow_spawn(id, arrow)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    fn world_with_player(at: [f64; 3]) -> (World, i32, mpsc::Receiver<Frame>) {
        let dir = std::env::temp_dir().join(format!(
            "levitas-arrows-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        let (mut world, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        world.chunk(0, 0);
        let (out, frames) = mpsc::channel(100_000);
        let id = next_entity_id();
        let profile = Profile {
            name: "Alice".to_owned(),
            uuid: 1,
            properties: Vec::new(),
        };
        world.players.insert(id, Player::new(profile, out, at));
        (world, id, frames)
    }

    #[test]
    fn tipped_arrows_give_an_eighth_of_their_potion() {
        let (mut w, id, _frames) = world_with_player([0.5, -60.0, 0.5]);
        let swiftness = crate::potions::id("minecraft:swiftness").unwrap();
        let full = crate::potions::effects(swiftness)[0].duration;
        let arrow = Arrow {
            pos: [0.5, -59.0, 0.5],
            vel: [0.0, 0.0, 1.0],
            shooter: 0,
            by_player: false,
            critical: false,
            base_damage: 2.0,
            pickup: false,
            flaming: false,
            potion: Some(swiftness),
            hit_effect: None,
            punch: 0,
            stuck: None,
            age: 0,
            pierce: 0,
            pierced: Vec::new(),
            trident: None,
            spectral: false,
            returning: false,
            dealt: false,
            weapon: None,
            victims: Vec::new(),
        };
        w.arrow_strikes(&arrow, Hit::Player(id));
        let effect = w.players[&id]
            .effect(levitas_registry::mob_effect::SPEED)
            .expect("swiftness");
        assert_eq!(effect.duration, full / 8);
    }

    #[test]
    fn a_strays_arrow_slows_for_thirty_seconds() {
        let (mut w, id, _frames) = world_with_player([0.5, -60.0, 0.5]);
        let arrow = Arrow {
            pos: [0.5, -59.0, 0.5],
            vel: [0.0, 0.0, 1.0],
            shooter: 0,
            by_player: false,
            critical: false,
            base_damage: 2.0,
            pickup: false,
            flaming: false,
            potion: None,
            hit_effect: skeleton_arrow_effect(super::mobs::MobKind::Stray),
            punch: 0,
            stuck: None,
            age: 0,
            pierce: 0,
            pierced: Vec::new(),
            trident: None,
            spectral: false,
            returning: false,
            dealt: false,
            weapon: None,
            victims: Vec::new(),
        };
        w.arrow_strikes(&arrow, Hit::Player(id));
        let slow = w.players[&id]
            .effect(levitas_registry::mob_effect::SLOWNESS)
            .expect("slowness");
        assert_eq!(slow.duration, 600);
        // An ordinary arrow does nothing of the kind.
        let plain = Arrow {
            hit_effect: None,
            ..arrow
        };
        w.players.get_mut(&id).unwrap().health = 20.0;
        w.clear_effects(id);
        w.arrow_strikes(&plain, Hit::Player(id));
        assert!(w.players[&id]
            .effect(levitas_registry::mob_effect::SLOWNESS)
            .is_none());
    }

    #[test]
    fn tipped_arrows_give_mobs_their_effects() {
        let (mut w, _player, _frames) = world_with_player([0.5, -60.0, 0.5]);
        let mob_id = next_entity_id();
        let cow = super::mobs::Mob::new(super::mobs::MobKind::Cow, [0.5, -60.0, 0.5], &mut w.rng);
        w.mobs.insert(mob_id, cow);

        let slowness = crate::potions::id("minecraft:slowness").unwrap();
        let full = crate::potions::effects(slowness)[0].duration;
        let arrow = Arrow {
            pos: [0.5, -59.0, 0.5],
            vel: [0.0, 0.0, 1.0],
            shooter: 0,
            by_player: false,
            critical: false,
            base_damage: 1.0,
            pickup: false,
            flaming: false,
            potion: Some(slowness),
            hit_effect: None,
            punch: 0,
            stuck: None,
            age: 0,
            pierce: 0,
            pierced: Vec::new(),
            trident: None,
            spectral: false,
            returning: false,
            dealt: false,
            weapon: None,
            victims: Vec::new(),
        };
        w.arrow_strikes(&arrow, Hit::Mob(mob_id));
        let effect = w.mobs[&mob_id]
            .effect(levitas_registry::mob_effect::SLOWNESS)
            .expect("slowness");
        assert_eq!(effect.duration, full / 8);
    }
}
