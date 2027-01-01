//! Thrown items: ender pearls, snowballs and eggs, following the Minecraft Wiki.
//!
//! They fly from the thrower's eyes at 1.5 blocks per tick, falling 0.03 and keeping 99%
//! of their speed each tick. A pearl teleports its thrower to where it lands, for 5
//! damage, and can be thrown once a second. A snowball pushes what it hits and hurts
//! blazes; an egg hatches a chick one time in eight. Splash potions (and, for now,
//! lingering ones) break where they land and give players near their effects.

use levitas_registry::entity_type;

use super::mobs::{Mob, MobKind};
use super::*;

const SPEED: f64 = 1.5;
const GRAVITY: f64 = 0.03;
const DRAG: f64 = 0.99;
const SAMPLE: f64 = 0.25;
const SAFE_FROM_THROWER: u32 = 5;
const LIFETIME: u32 = 1200;
pub(super) const PEARL_DAMAGE: f32 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThrownKind {
    EnderPearl,
    Snowball,
    Egg,
    SplashPotion,
    LingeringPotion,
    ExperienceBottle,
}

impl Thrown {
    pub(super) fn type_name(&self) -> &'static str {
        self.kind.name()
    }
}

impl Thrown {
    #[cfg(test)]
    pub(super) fn thrown_by(&mut self, id: i32, uuid: u128) {
        self.thrower = id;
        self.owner = Some(uuid);
    }

    /// It, as what strikes something.
    fn missile(&self) -> super::deeds::Missile {
        super::deeds::Missile {
            id: 0,
            name: self.kind.name(),
            pos: self.pos,
            kind: "minecraft:thrown",
            owner: None,
        }
    }

    pub(super) fn is_pearl(&self) -> bool {
        self.kind == ThrownKind::EnderPearl
    }

    #[cfg(test)]
    pub(super) fn thrower(&self) -> i32 {
        self.thrower
    }

    /// The player who threw it, by UUID: they may log out and in again meanwhile.
    pub(super) fn owner(&self) -> Option<u128> {
        self.owner
    }

    pub(super) fn to_nbt(&self) -> levitas_nbt::Compound {
        let mut nbt = levitas_nbt::Compound::new()
            .with("id", self.kind.name())
            .with("Pos", super::saved_entities::doubles(self.pos))
            .with("Motion", super::saved_entities::doubles(self.vel))
            .with("Item", self.stack.to_nbt());
        if let Some(owner) = self.owner {
            nbt.insert("Owner", super::saved_entities::uuid_ints(owner));
        }
        nbt
    }

    pub(super) fn from_nbt(nbt: &levitas_nbt::Compound, thrower: i32) -> Option<Thrown> {
        let id = nbt.str("id")?;
        let kind = ThrownKind::ALL.into_iter().find(|k| k.name() == id)?;
        let mut stack = nbt.compound("Item").map_or(Stack::EMPTY, Stack::from_nbt);
        if stack.is_empty() {
            // The item is left out where it says nothing more than the entity does.
            stack = Stack::new(ItemInfo::id_of(id)?, 1);
        }
        Some(Thrown {
            kind,
            pos: super::saved_entities::triple_of(nbt, "Pos")?,
            vel: super::saved_entities::triple_of(nbt, "Motion").unwrap_or_default(),
            thrower,
            owner: nbt
                .int_array("Owner")
                .and_then(super::saved_entities::uuid_of),
            age: 0,
            stack,
        })
    }

    pub(super) fn pos(&self) -> [f64; 3] {
        self.pos
    }
}

impl ThrownKind {
    const ALL: [ThrownKind; 6] = [
        ThrownKind::EnderPearl,
        ThrownKind::Snowball,
        ThrownKind::Egg,
        ThrownKind::SplashPotion,
        ThrownKind::LingeringPotion,
        ThrownKind::ExperienceBottle,
    ];

    /// The entity's name, which is the item's too.
    fn name(self) -> &'static str {
        match self {
            ThrownKind::EnderPearl => "minecraft:ender_pearl",
            ThrownKind::Snowball => "minecraft:snowball",
            ThrownKind::Egg => "minecraft:egg",
            ThrownKind::SplashPotion => "minecraft:splash_potion",
            ThrownKind::LingeringPotion => "minecraft:lingering_potion",
            ThrownKind::ExperienceBottle => "minecraft:experience_bottle",
        }
    }

    pub fn of_item(name: &str) -> Option<ThrownKind> {
        match name {
            "minecraft:ender_pearl" => Some(ThrownKind::EnderPearl),
            "minecraft:snowball" => Some(ThrownKind::Snowball),
            "minecraft:egg" | "minecraft:brown_egg" | "minecraft:blue_egg" => Some(ThrownKind::Egg),
            "minecraft:splash_potion" => Some(ThrownKind::SplashPotion),
            "minecraft:lingering_potion" => Some(ThrownKind::LingeringPotion),
            "minecraft:experience_bottle" => Some(ThrownKind::ExperienceBottle),
            _ => None,
        }
    }

    fn entity_type(self) -> i32 {
        match self {
            ThrownKind::EnderPearl => entity_type::ENDER_PEARL,
            ThrownKind::Snowball => entity_type::SNOWBALL,
            ThrownKind::Egg => entity_type::EGG,
            ThrownKind::SplashPotion => entity_type::SPLASH_POTION,
            ThrownKind::LingeringPotion => entity_type::LINGERING_POTION,
            ThrownKind::ExperienceBottle => entity_type::EXPERIENCE_BOTTLE,
        }
    }

    fn sound(self) -> &'static str {
        match self {
            ThrownKind::EnderPearl => "minecraft:entity.ender_pearl.throw",
            ThrownKind::Snowball => "minecraft:entity.snowball.throw",
            ThrownKind::Egg => "minecraft:entity.egg.throw",
            ThrownKind::SplashPotion | ThrownKind::LingeringPotion => {
                "minecraft:entity.splash_potion.throw"
            }
            ThrownKind::ExperienceBottle => "minecraft:entity.experience_bottle.throw",
        }
    }
}

/// How often a flying pearl renews its hold on the chunk it is in.
const PEARL_TICKET_TICKS: u64 = 39;

pub struct Thrown {
    kind: ThrownKind,
    pub(super) pos: [f64; 3],
    pub(super) vel: [f64; 3],
    thrower: i32,
    owner: Option<u128>,
    age: u32,
    /// The thrown item, shown in flight (a potion's bottle colour).
    stack: Stack,
}

#[derive(Clone, Copy)]
enum Hit {
    Block,
    Player(i32),
    Mob(i32),
    /// It went into an End gateway.
    Gateway,
}

pub(super) fn spawn_packet(id: i32, t: &Thrown) -> Writer {
    Writer::packet(clientbound::ADD_ENTITY)
        .varint(id)
        .uuid(id as u128)
        .varint(t.kind.entity_type())
        .f64(t.pos[0])
        .f64(t.pos[1])
        .f64(t.pos[2])
        .lp_vec3([t.vel[0], t.vel[1], t.vel[2]])
        .u8(0)
        .u8(0)
        .u8(0)
        .varint(t.thrower)
}

/// The thrown item, which the client draws (data index 8, an item stack).
pub(super) fn item_data(id: i32, t: &Thrown) -> Writer {
    const DATA_ITEM: u8 = 8;
    const SERIALIZER_ITEM_STACK: i32 = 7;
    let packet = Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_ITEM)
        .varint(SERIALIZER_ITEM_STACK);
    crate::inventory::write_stack(packet, t.stack).u8(0xFF)
}

impl World {
    /// The ender pearls the player `owner` has in flight here are gone.
    pub(super) fn pearls_vanish(&mut self, owner: u128) {
        if self.pearls_gone_later(owner) {
            return; // they may be anywhere
        }
        let gone: Vec<i32> = self
            .thrown
            .iter()
            .filter(|(_, t)| t.owner == Some(owner) && t.kind == ThrownKind::EnderPearl)
            .map(|(&id, _)| id)
            .collect();
        for id in gone {
            self.thrown.remove(&id);
            self.broadcast(items::remove_entity(id), None);
        }
    }

    /// Throws what player `id` holds in `hand`, if it is something thrown. Returns
    /// whether it was.
    pub(super) fn throw_held(&mut self, id: i32, hand: i32) -> bool {
        let Some(p) = self.players.get(&id) else {
            return false;
        };
        let slot = p.hand_slot(hand);
        let stack = p.inventory.slots[slot];
        if stack.is_named("minecraft:wind_charge") {
            return self.throw_wind_charge(id, slot);
        }
        let Some(kind) = stack.info().and_then(|i| ThrownKind::of_item(i.name)) else {
            return false;
        };
        if !p.alive || stack.is_empty() {
            return true;
        }
        if self.on_cooldown(id, &stack) {
            return true;
        }
        let (eye, look, _) = p.eye_ray();
        let survival = p.survival();
        let owner = Some(p.profile.uuid);
        let thrown = Thrown {
            kind,
            pos: eye,
            vel: look.map(|v| v * SPEED),
            thrower: id,
            owner,
            age: 0,
            stack: stack.with_count(1),
        };
        let t_id = next_entity_id();
        self.broadcast(spawn_packet(t_id, &thrown), None);
        self.broadcast(item_data(t_id, &thrown), None);
        self.thrown.insert(t_id, thrown);
        let pitch = 0.4 / (self.rng.f64() as f32 * 0.4 + 0.8);
        self.play_sound_at(kind.sound(), eye, 0.5, pitch, None);
        super::vibrations::shot(self, id, eye);
        let p = self.players.get_mut(&id).expect("player exists");
        if survival {
            p.inventory.take(slot, 1);
            let update = p.inventory.set_slot_packet(slot);
            self.send(id, update);
        }
        self.start_cooldown(id, &stack);
        true
    }

    /// Something a dispenser throws.
    pub(super) fn throw_from_block(
        &mut self,
        kind: ThrownKind,
        stack: Stack,
        pos: [f64; 3],
        vel: [f64; 3],
    ) {
        let thrown = Thrown {
            kind,
            pos,
            vel,
            thrower: 0,
            owner: None,
            age: 0,
            stack,
        };
        let id = next_entity_id();
        self.broadcast(spawn_packet(id, &thrown), None);
        self.broadcast(item_data(id, &thrown), None);
        self.thrown.insert(id, thrown);
        super::vibrations::shot(self, 0, pos);
    }

    /// A snowball thrown by a mob (a snow golem).
    pub(super) fn throw_snowball(&mut self, thrower: i32, pos: [f64; 3], vel: [f64; 3]) {
        let Some(item) = ItemInfo::id_of("minecraft:snowball") else {
            return;
        };
        let thrown = Thrown {
            kind: ThrownKind::Snowball,
            pos,
            vel,
            thrower,
            owner: None,
            age: 0,
            stack: Stack::new(item, 1),
        };
        let t_id = next_entity_id();
        self.broadcast(spawn_packet(t_id, &thrown), None);
        self.broadcast(item_data(t_id, &thrown), None);
        self.thrown.insert(t_id, thrown);
        super::vibrations::shot(self, thrower, pos);
    }

    /// Throws a splash potion from an entity (like a witch).
    pub(super) fn throw_splash_potion(
        &mut self,
        thrower: i32,
        pos: [f64; 3],
        vel: [f64; 3],
        potion: u8,
    ) {
        let splash_item = ItemInfo::id_of("minecraft:splash_potion").unwrap_or(0);
        let mut stack = Stack::new(splash_item, 1);
        stack.potion = Some(potion);
        let thrown = Thrown {
            kind: ThrownKind::SplashPotion,
            pos,
            vel,
            thrower,
            owner: None,
            age: 0,
            stack,
        };
        let t_id = next_entity_id();
        self.broadcast(spawn_packet(t_id, &thrown), None);
        self.broadcast(item_data(t_id, &thrown), None);
        self.thrown.insert(t_id, thrown);
        self.play_sound_at("minecraft:entity.splash_potion.throw", pos, 0.5, 1.0, None);
        super::vibrations::shot(self, thrower, pos);
    }

    /// Thrown things in flight, for a player who just arrived.
    pub(super) fn thrown_packets(&self) -> Vec<Writer> {
        self.thrown
            .iter()
            .flat_map(|(&id, t)| [spawn_packet(id, t), item_data(id, t)])
            .collect()
    }

    pub(super) fn tick_thrown(&mut self) {
        let ids: Vec<i32> = self.thrown.keys().copied().collect();
        for id in ids {
            let Some(mut t) = self.thrown.remove(&id) else {
                continue;
            };
            if t.kind == ThrownKind::EnderPearl && !self.pearl_may_fly(&t) {
                self.thrown.insert(id, t);
                continue;
            }
            t.age += 1;
            if t.age > LIFETIME || t.pos[1] < f64::from(MIN_Y - 64) {
                self.broadcast(items::remove_entity(id), None);
                continue;
            }
            match self.thrown_flight(&mut t) {
                Some(Hit::Gateway) => self.broadcast(items::remove_entity(id), None),
                Some(hit) => {
                    self.broadcast(items::remove_entity(id), None);
                    if matches!(hit, Hit::Block) {
                        self.projectile_landed(t.pos, t.vel, false, t.thrower);
                        self.shoot_flower(t.pos, t.vel);
                    }
                    self.thrown_hits(&t, hit);
                }
                None => {
                    t.vel = t.vel.map(|v| v * DRAG);
                    t.vel[1] -= GRAVITY;
                    self.thrown.insert(id, t);
                }
            }
        }
    }

    /// Ender pearls keep the chunks they fly into loaded. Whether the next one is there.
    /// One left behind by a player who is not in the game hangs still until they are.
    fn pearl_may_fly(&mut self, t: &Thrown) -> bool {
        if let Some(owner) = t.owner {
            if self.player_with(owner).is_none() && !self.tab.has(owner) {
                return false;
            }
        }
        let next = [0, 1, 2].map(|i| t.pos[i] + t.vel[i]);
        let (cx, cz) = super::block_index::cell_of(next).chunk();
        if self.chunks.contains_key(&(cx, cz)) && !self.tick.is_multiple_of(PEARL_TICKET_TICKS) {
            return true;
        }
        self.crossing.hold((cx, cz), self.now());
        self.ensure_chunk(cx, cz)
    }

    fn thrown_flight(&mut self, t: &mut Thrown) -> Option<Hit> {
        let speed = (t.vel[0] * t.vel[0] + t.vel[1] * t.vel[1] + t.vel[2] * t.vel[2]).sqrt();
        let steps = (speed / SAMPLE).ceil().max(1.0) as usize;
        let step = t.vel.map(|v| v / steps as f64);
        for _ in 0..steps {
            let next = [0, 1, 2].map(|i| t.pos[i] + step[i]);
            let skip = t.age <= SAFE_FROM_THROWER;
            let inside = |pos: [f64; 3], width: f64, height: f64| {
                let half = width / 2.0 + 0.125;
                (next[0] - pos[0]).abs() <= half
                    && (next[2] - pos[2]).abs() <= half
                    && next[1] >= pos[1] - 0.125
                    && next[1] <= pos[1] + height + 0.125
            };
            let player = self.players.iter().find(|(&id, p)| {
                p.takes_part() && !(skip && id == t.thrower) && inside(p.pos, 0.6, 1.8)
            });
            if let Some((&id, _)) = player {
                t.pos = next;
                return Some(Hit::Player(id));
            }
            let mob = self.mobs.touching(next).find(|(_, m)| {
                let (w, h) = m.size();
                m.alive() && inside(m.pos, w, h)
            });
            if let Some((&id, _)) = mob {
                t.pos = next;
                return Some(Hit::Mob(id));
            }
            if t.kind == ThrownKind::EnderPearl {
                // They may have logged in again since.
                let thrower = t.owner.and_then(|o| self.player_with(o));
                if self.pearl_in_gateway(next, thrower.unwrap_or(t.thrower)) {
                    return Some(Hit::Gateway);
                }
            }
            if self.shoot_crystal(next, t.thrower)
                || self.dragon_at(next)
                || self.shoot_knot(next)
                || self.point_in_block(next)
            {
                return Some(Hit::Block);
            }
            t.pos = next;
        }
        None
    }

    fn thrown_hits(&mut self, t: &Thrown, hit: Hit) {
        let thrower = match t.owner {
            Some(owner) => self.player_with(owner),
            None => self.players.contains_key(&t.thrower).then_some(t.thrower),
        };
        let horizontal = t.vel[0].hypot(t.vel[2]).max(1e-9);
        let away = [t.vel[0] / horizontal, t.vel[2] / horizontal];
        match (t.kind, hit) {
            (ThrownKind::Snowball | ThrownKind::Egg, Hit::Mob(id)) => {
                // Snowballs hurt blazes; otherwise just a nudge.
                let blaze = self.mobs.get(&id).is_some_and(|m| m.kind == MobKind::Blaze);
                let damage = if blaze && t.kind == ThrownKind::Snowball {
                    3.0
                } else {
                    0.001
                };
                self.with_missile(t.missile(), |w| {
                    w.hit_mob(id, damage, thrower, away, "minecraft:thrown")
                });
            }
            (ThrownKind::Snowball | ThrownKind::Egg, Hit::Player(id)) => {
                self.push_player(id, [away[0] * 0.2, 0.1, away[1] * 0.2]);
            }
            _ => {}
        }
        match t.kind {
            ThrownKind::SplashPotion => {
                let direct_player = match hit {
                    Hit::Player(id) => Some(id),
                    _ => None,
                };
                let direct_mob = match hit {
                    Hit::Mob(id) => Some(id),
                    _ => None,
                };
                self.play_sound_at(
                    "minecraft:entity.splash_potion.break",
                    t.pos,
                    1.0,
                    1.0,
                    None,
                );
                self.splash(t.pos, t.stack.potion, direct_player, direct_mob);
                self.harm_dragon(t.pos, 4.0, t.stack.potion, thrower, false);
            }
            ThrownKind::LingeringPotion => {
                self.play_sound_at(
                    "minecraft:entity.splash_potion.break",
                    t.pos,
                    1.0,
                    1.0,
                    None,
                );
                let mut cloud_pos = t.pos;
                if self.point_in_block(cloud_pos) {
                    cloud_pos[1] = cloud_pos[1].floor() + 1.0;
                }
                // Water and other potions without effects leave no cloud in Java.
                let has_effects = t
                    .stack
                    .potion
                    .is_some_and(|p| !crate::potions::effects(p).is_empty());
                if has_effects {
                    self.spawn_lingering_cloud(cloud_pos, t.stack.potion, thrower);
                }
            }
            ThrownKind::ExperienceBottle => {
                // It bursts in blue drops and leaves 3 to 11 experience, 7 on average.
                self.splash_drops(t.pos);
                let amount = 3 + self.rng.below(5) + self.rng.below(5);
                self.spawn_xp(t.pos, amount as i32);
            }
            ThrownKind::EnderPearl => {
                match thrower {
                    Some(id) if self.players[&id].alive => {
                        self.teleport(id, t.pos);
                        self.pearl_took(id);
                    }
                    Some(_) => {}
                    // It finds them in another dimension too.
                    None => {
                        if let Some(owner) = t.owner {
                            self.pearl_elsewhere(owner, t.pos);
                        }
                    }
                }
            }
            ThrownKind::Egg if self.rng.below(8) == 0 => {
                // One time in 32 of those, four chicks.
                let chicks = if self.rng.below(32) == 0 { 4 } else { 1 };
                for _ in 0..chicks {
                    let mut chick = Mob::new(MobKind::Chicken, t.pos, &mut self.rng);
                    chick.age = -24_000;
                    chick.variant = super::farm_animals::hatched_from(t.stack.item);
                    self.mobs.insert(next_entity_id(), chick);
                }
            }
            _ => {}
        }
    }
}
