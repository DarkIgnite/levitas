//! What a fox carries, whom it trusts, and how it pounces.
//!
//! Behaviour follows the Minecraft Wiki (Fox):
//! - A fox goes to items lying near it and picks one up in its mouth, which is its main
//!   hand. It prefers food: holding anything else, it drops that for food. Food it holds
//!   it eats after 30 seconds, with the food's side effects (a stew leaves its bowl,
//!   chorus fruit teleports it). A weapon in its mouth adds to its bite, enchantments
//!   included, and a totem of undying saves it from death. It drops what it holds when
//!   it dies. It picks nothing up while the `mob_griefing` rule is off.
//! - Asleep, it still picks up what lies right by it.
//! - A ripe sweet berry bush (age 2 or 3) within 16 blocks draws it: it drops what it
//!   held, picks the berries like a player would (the bush goes back to age 1), keeps
//!   one in its mouth and lets the rest fall.
//! - Land prey (chickens, rabbits, baby turtles) it stalks: it crouches, then leaps
//!   about four blocks up at it and bites where it lands. Red foxes prefer land prey,
//!   snow foxes fish. It falls 5 blocks unharmed.
//! - A baby bred by a player trusts them, and does not flee from them as it grows up;
//!   no fox flees from a player sneaking up on it. Trusted players are saved in
//!   `Trusted`, as vanilla saves them, and what it holds under `equipment`.
//! - It attacks what hurts a player it trusts within 15 blocks of it (in melee, or with
//!   arrows, fireballs and the like), but for a few kinds of mob, and other players it
//!   trusts. On Peaceful it does not.
//! - It runs from wolves and polar bears; one that trusts somebody does not mind tamed
//!   wolves. It snores asleep, and screeches at night with no player within 16 blocks.

use levitas_nbt::{Compound, Tag};
use levitas_registry::{mob_effect, OnConsume};

use super::effects::ActiveEffect;
use super::mobs::{yaw_towards, Mob, MobKind};
use super::*;
use crate::blocks::{prop, with};

/// Entity data index of the fox's flags (a byte), and the flags Levitas sets.
const DATA_FOX_FLAGS: u8 = 19;
const FLAG_CROUCHING: u8 = 0x04;
const FLAG_POUNCING: u8 = 0x10;
const FLAG_SLEEPING: u8 = 0x20;
const FLAG_DEFENDING: u8 = 0x80;
const SERIALIZER_BYTE: i32 = 0;
/// Chewing particles from the item in its mouth.
const ENTITY_EVENT_CHEW: i8 = 45;
const ENTITY_EVENT_TOTEM: i8 = 35;
/// Ticks food is held before it is eaten (30 seconds).
const EAT_AFTER: u32 = 600;
/// How far it looks for items, and how often (spread over the ticks by entity ID).
const ITEM_RANGE: f64 = 8.0;
const ITEM_SCAN_EVERY: u64 = 20;
/// How far it looks for ripe sweet berry bushes, and how often.
const BERRY_RANGE: i32 = 16;
const BERRY_HEIGHT: i32 = 4;
const BERRY_SCAN_EVERY: u64 = 100;
/// Ticks it tries to reach one item or bush, and how long it then leaves that one be.
const GIVE_UP_AFTER: u32 = 400;
const SHUN_TICKS: u64 = 2400;
/// Asleep it picks up only what lies this close.
const ASLEEP_REACH: f64 = 1.0;
/// Prey is hunted within this range.
const HUNT_RANGE: f64 = 8.0;
/// A pounce: crouching first, then a leap of this speed upwards, at prey this far off.
const CROUCH_TICKS: u32 = 15;
const LEAP_UP: f64 = 0.8;
const POUNCE_MIN: f64 = 2.0;
const POUNCE_MAX: f64 = 5.0;
const POUNCE_COOLDOWN: u32 = 60;
/// Ticks after dropping something before it picks anything up again.
const DROP_DELAY: u32 = 40;
/// It defends trusted players this close, and gives up on a foe this far off.
const DEFEND_RANGE: f64 = 15.0;
const DEFEND_CHASE: f64 = 24.0;
/// It runs from wolves and polar bears this close, for this long, looking this often.
const FLEE_RANGE: f64 = 8.0;
const FLEE_TICKS: u32 = 40;
const FLEE_SCAN_EVERY: u64 = 10;
/// No screeching with a player within this many blocks; otherwise one ambient sound in
/// so many at night is a screech (the wiki gives no odds).
const SCREECH_RANGE: f64 = 16.0;
const SCREECH_ODDS: u32 = 5;
/// The equipment packet's slot number for the main hand.
const MAIN_HAND: u8 = 0;

/// What the module keeps for a fox, in `Mob::kin`.
#[derive(Default)]
pub struct Fox {
    /// The item in its mouth, and for how many ticks it has held it.
    pub held: Stack,
    holding: u32,
    /// Players it trusts, by UUID.
    pub trusted: Vec<u128>,
    pounce: Pounce,
    pounce_cooldown: u32,
    /// The dropped item or berry bush it is going for.
    item: Option<i32>,
    berry: Option<BlockPos>,
    /// Where it was last heading, and the ticks spent on the way there.
    heading: Option<Goal>,
    going: u32,
    /// What it could not reach, and until which tick it leaves that alone.
    shunned: Vec<(Goal, u64)>,
    pickup_delay: u32,
    /// Who hurt a player it trusts: a mob or another player.
    foe: Option<i32>,
}

/// Something a fox goes to.
#[derive(Clone, Copy, PartialEq)]
enum Goal {
    Item(i32),
    Bush(BlockPos),
}

#[derive(Default, Clone, Copy, PartialEq, Debug)]
enum Pounce {
    #[default]
    Ready,
    Crouching(u32),
    Leaping(u32),
}

fn fox_of(mob: &Mob) -> Option<&Fox> {
    mob.kin.as_ref().and_then(|k| k.downcast_ref::<Fox>())
}

/// Takes the fox's state out of the mob (a fresh one if it had none), to be put back.
fn take(mob: &mut Mob) -> Box<Fox> {
    match mob.kin.take().map(|k| k.downcast::<Fox>()) {
        Some(Ok(f)) => f,
        _ => Box::default(),
    }
}

fn put(mob: &mut Mob, f: Box<Fox>) {
    mob.kin = Some(f);
}

/// Whether the fox trusts the player with this UUID.
pub(super) fn trusts(mob: &Mob, uuid: u128) -> bool {
    fox_of(mob).is_some_and(|f| f.trusted.contains(&uuid))
}

/// Whether it is fighting for a player it trusts.
pub(super) fn defending(mob: &Mob) -> bool {
    fox_of(mob).is_some_and(|f| f.foe.is_some())
}

/// What the fox holds in its mouth.
pub(super) fn held(mob: &Mob) -> Stack {
    fox_of(mob).map_or(Stack::EMPTY, |f| f.held)
}

/// Whether it keeps still: asleep, or crouching to pounce.
pub(super) fn still(mob: &Mob) -> bool {
    mob.sitting || fox_of(mob).is_some_and(|f| matches!(f.pounce, Pounce::Crouching(_)))
}

fn flags(mob: &Mob) -> u8 {
    match fox_of(mob) {
        Some(f) => flags_with(mob, f),
        None if mob.sitting => FLAG_SLEEPING,
        None => 0,
    }
}

/// The fox's coat and flags (asleep, crouching, pouncing).
pub(super) fn data(id: i32, mob: &Mob, type_index: u8, serializer_int: i32) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(type_index)
        .varint(serializer_int)
        .varint(i32::from(mob.variant))
        .u8(DATA_FOX_FLAGS)
        .varint(SERIALIZER_BYTE)
        .u8(flags(mob))
        .u8(0xFF)
}

fn flags_data(id: i32, mob: &Mob) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_FOX_FLAGS)
        .varint(SERIALIZER_BYTE)
        .u8(flags(mob))
        .u8(0xFF)
}

fn mouth_packet(id: i32, stack: Stack) -> Writer {
    let packet = Writer::packet(clientbound::SET_EQUIPMENT)
        .varint(id)
        .u8(MAIN_HAND);
    crate::inventory::write_stack(packet, stack)
}

/// What a new viewer must be shown besides its data: the item in its mouth.
pub(super) fn spawn_extras(id: i32, mob: &Mob) -> Vec<Writer> {
    let held = held(mob);
    if held.is_empty() {
        Vec::new()
    } else {
        vec![mouth_packet(id, held)]
    }
}

fn uuid_tag(uuid: u128) -> Tag {
    Tag::IntArray(vec![
        (uuid >> 96) as i32,
        (uuid >> 64) as i32,
        (uuid >> 32) as i32,
        uuid as i32,
    ])
}

fn uuid_of(tag: &Tag) -> Option<u128> {
    match tag {
        Tag::IntArray(v) => match v[..] {
            [a, b, c, d] => Some(
                (u128::from(a as u32) << 96)
                    | (u128::from(b as u32) << 64)
                    | (u128::from(c as u32) << 32)
                    | u128::from(d as u32),
            ),
            _ => None,
        },
        _ => None,
    }
}

/// Saves `Trusted` and the item in its mouth (always written, so that a copy kept
/// from loading does not bring back what it has since eaten).
pub(super) fn write_nbt(mob: &Mob, nbt: &mut Compound) {
    let (trusted, held) = fox_of(mob).map_or((Vec::new(), Stack::EMPTY), |f| {
        (f.trusted.iter().map(|&u| uuid_tag(u)).collect(), f.held)
    });
    nbt.insert("Trusted", trusted);
    let mut equipment = Compound::new();
    if !held.is_empty() {
        equipment.insert("mainhand", held.to_nbt());
    }
    nbt.insert("equipment", equipment);
    nbt.insert("Crouching", flags(mob) & FLAG_CROUCHING != 0);
}

pub(super) fn read_nbt(mob: &mut Mob, nbt: &Compound) {
    let mut f = take(mob);
    f.trusted = nbt
        .list("Trusted")
        .unwrap_or_default()
        .iter()
        .filter_map(uuid_of)
        .collect();
    f.held = nbt
        .compound("equipment")
        .and_then(|e| e.compound("mainhand"))
        .map_or(Stack::EMPTY, Stack::from_nbt);
    put(mob, f);
}

/// A baby fox was bred: it takes either parent's coat and trusts the players who fed
/// the parents.
pub(super) fn bred(w: &mut World, baby: &mut Mob, coats: [u8; 2], breeders: [Option<i32>; 2]) {
    baby.variant = coats[w.rng.below(2) as usize];
    let mut f = take(baby);
    for uuid in breeders
        .into_iter()
        .flatten()
        .filter_map(|p| w.players.get(&p).map(|p| p.profile.uuid))
    {
        if !f.trusted.contains(&uuid) {
            f.trusted.push(uuid);
        }
    }
    put(baby, f);
}

/// The fox died: what it held falls.
pub(super) fn killed(w: &mut World, mob: &mut Mob) {
    let mut f = take(mob);
    let held = std::mem::take(&mut f.held);
    put(mob, f);
    if !held.is_empty() && crate::rules::bool("mob_drops") {
        w.scatter_item(mob.pos, held);
    }
}

fn is_food(stack: Stack) -> bool {
    !stack.is_empty() && stack.info().is_some_and(|i| i.food.is_some())
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

/// The fox's own turn, around the sleeping its caller decides: it chews and eats what
/// it holds, hunts at night, and otherwise goes for items and berries. Returns whether
/// it is busy.
pub(super) fn tick(w: &mut World, id: i32, mob: &mut Mob, asleep: bool, night: bool) -> bool {
    let mut f = take(mob);
    let before = flags_with(mob, &f);
    chew(w, id, mob, &mut f);
    let busy = if asleep {
        f.pounce = Pounce::Ready;
        pick_up_asleep(w, id, mob, &mut f);
        true
    } else {
        // In love, it goes nowhere but to its partner (`breeding.rs`).
        if mob.love > 0 {
            f.pounce = Pounce::Ready;
        }
        fight(w, id, mob, &mut f)
            || flee(w, id, mob, &mut f)
            || (mob.panic == 0
                && mob.love == 0
                && ((night && hunt(w, mob, &mut f)) || forage(w, id, mob, &mut f)))
    };
    if mob.panic > 0 {
        f.pounce = Pounce::Ready;
    }
    put(mob, f);
    if flags(mob) != before {
        w.send_to_viewers(mob, flags_data(id, mob));
    }
    busy
}

fn flags_with(mob: &Mob, f: &Fox) -> u8 {
    let mut flags = if mob.sitting { FLAG_SLEEPING } else { 0 };
    match f.pounce {
        Pounce::Crouching(_) => flags |= FLAG_CROUCHING,
        Pounce::Leaping(_) => flags |= FLAG_POUNCING,
        Pounce::Ready => {}
    }
    if f.foe.is_some() {
        flags |= FLAG_DEFENDING;
    }
    flags
}

/// Holding food, it eats it after a while.
fn chew(w: &mut World, id: i32, mob: &mut Mob, f: &mut Fox) {
    f.pickup_delay = f.pickup_delay.saturating_sub(1);
    if !is_food(f.held) {
        f.holding = 0;
        return;
    }
    f.holding += 1;
    if f.holding < EAT_AFTER {
        return;
    }
    let food = std::mem::take(&mut f.held);
    f.holding = 0;
    w.send_to_viewers(mob, mouth_packet(id, Stack::EMPTY));
    w.send_to_viewers(mob, entity_event(id, ENTITY_EVENT_CHEW));
    w.play_sound_at("minecraft:entity.fox.eat", mob.pos, 1.0, 1.0, None);
    let Some(info) = food.info() else {
        return;
    };
    let Some(consumable) = info.consumable.as_ref() else {
        return;
    };
    for effect in consumable.effects {
        match effect {
            OnConsume::Apply {
                probability,
                effects,
            } if w.rng.f64() < f64::from(*probability) => {
                for e in *effects {
                    give(w, id, mob, e.id, e.amplifier, e.duration);
                }
            }
            OnConsume::Remove(ids) => mob.effects.retain(|e| !ids.contains(&e.id)),
            OnConsume::ClearAll => mob.effects.clear(),
            OnConsume::TeleportRandomly => teleport(w, mob),
            OnConsume::Apply { .. } => {}
        }
    }
    if let Some(left) = consumable.remainder.and_then(ItemInfo::id_of) {
        w.scatter_item(mob.pos, Stack::new(left, 1));
    }
}

/// Chorus fruit: to a random spot within 8 blocks where it can stand, in 16 tries.
fn teleport(w: &mut World, mob: &mut Mob) {
    for _ in 0..16 {
        let [dx, dy, dz] = [0; 3].map(|_| (w.rng.f64() - 0.5) * 16.0);
        let mut to = [mob.pos[0] + dx, (mob.pos[1] + dy).floor(), mob.pos[2] + dz];
        if !w.mob_fits(mob.kind, to) {
            continue;
        }
        // Down to the ground.
        let mut below = to;
        below[1] -= 1.0;
        while w.mob_fits(mob.kind, below) && to[1] > f64::from(MIN_Y) {
            to = below;
            below[1] -= 1.0;
        }
        if to[1] <= f64::from(MIN_Y) || w.in_water(to) {
            continue;
        }
        let from = std::mem::replace(&mut mob.pos, to);
        mob.target = None;
        mob.path.clear();
        for at in [from, to] {
            w.play_sound_at("minecraft:entity.fox.teleport", at, 1.0, 1.0, None);
        }
        return;
    }
}

/// A blow of `damage_type` took a mob's last health: a fox with a totem of undying in
/// its mouth lives on, as a player would.
pub(super) fn totem(w: &mut World, id: i32, mob: &mut Mob, damage_type: &str) {
    if mob.kind != MobKind::Fox
        || !mob.alive()
        || !held(mob).is_named("minecraft:totem_of_undying")
        || matches!(
            damage_type,
            "minecraft:out_of_world" | "minecraft:generic_kill"
        )
    {
        return;
    }
    let mut f = take(mob);
    f.held = Stack::EMPTY;
    put(mob, f);
    mob.health = 1.0;
    for old in std::mem::take(&mut mob.effects) {
        w.send_to_viewers(mob, super::effects::remove_packet(id, old.id));
    }
    give(w, id, mob, mob_effect::REGENERATION, 1, 900);
    give(w, id, mob, mob_effect::ABSORPTION, 1, 100);
    give(w, id, mob, mob_effect::FIRE_RESISTANCE, 0, 800);
    w.send_to_viewers(mob, mouth_packet(id, Stack::EMPTY));
    w.send_to_viewers(mob, entity_event(id, ENTITY_EVENT_TOTEM));
}

/// Plays a fox's snoring or screeching in place of its ambient sound. Returns whether
/// it did.
pub(super) fn ambient(w: &mut World, mob: &Mob) -> bool {
    if mob.kind != MobKind::Fox {
        return false;
    }
    let sound = if mob.sitting {
        "minecraft:entity.fox.sleep"
    } else {
        let night = w.dimension.has_sky() && w.day_time.rem_euclid(24_000) >= 12_000;
        let alone = !w
            .players
            .values()
            .any(|p| (0..3).all(|i| (p.pos[i] - mob.pos[i]).abs() <= SCREECH_RANGE));
        if !night || !alone || w.rng.below(SCREECH_ODDS) != 0 {
            return false;
        }
        "minecraft:entity.fox.screech"
    };
    let pitch = 0.8 + w.rng.f64() as f32 * 0.4;
    w.play_sound_at(sound, mob.pos, 1.0, pitch, None);
    true
}

/// Foxes look into the hits players took since the last time. This waits until every mob
/// has had its turn, as a mob is not in the mob map while it attacks.
pub(super) fn defend_all(w: &mut World) {
    let mut hits = std::mem::take(&mut w.fox_defences);
    for (victim, attacker) in hits.drain(..) {
        defend(w, victim, attacker);
    }
    w.fox_defences = hits;
}

/// `attacker` (a mob or another player) hurt player `victim`: foxes that trust the
/// victim turn on it.
fn defend(w: &mut World, victim: i32, attacker: i32) {
    if crate::rules::difficulty() == crate::rules::Difficulty::Peaceful {
        return;
    }
    let Some((at, uuid)) = w.players.get(&victim).map(|p| (p.pos, p.profile.uuid)) else {
        return;
    };
    let by_player = w.players.get(&attacker).map(|p| p.profile.uuid);
    let fights = match w.mobs.get(&attacker) {
        // Foxes put up with these (MC-166787, MC-172371).
        Some(m) => {
            m.alive()
                && !matches!(
                    m.kind,
                    MobKind::Dolphin
                        | MobKind::Goat
                        | MobKind::IronGolem
                        | MobKind::Bee
                        | MobKind::Slime
                        | MobKind::MagmaCube
                        | MobKind::Hoglin
                        | MobKind::Zoglin
                )
        }
        None => by_player.is_some() && attacker != victim,
    };
    if !fights {
        return;
    }
    let mut angry = Vec::new();
    for id in w.mobs.ids_of([MobKind::Fox]) {
        let mob = w.mobs.get_mut(&id).expect("listed");
        if mob.kind != MobKind::Fox
            || id == attacker
            || !mob.alive()
            || distance(mob.pos, at) > DEFEND_RANGE
            || !trusts(mob, uuid)
            || by_player.is_some_and(|p| trusts(mob, p))
        {
            continue;
        }
        let mut f = take(mob);
        if f.foe.is_none() {
            angry.push(mob.pos);
        }
        f.foe = Some(attacker);
        put(mob, f);
    }
    for at in angry {
        w.play_sound_at("minecraft:entity.fox.aggro", at, 1.0, 1.0, None);
    }
}

/// It goes after who hurt a player it trusts.
fn fight(w: &mut World, id: i32, mob: &mut Mob, f: &mut Fox) -> bool {
    let Some(foe) = f.foe else {
        return false;
    };
    let at = match (w.mobs.get(&foe), w.players.get(&foe)) {
        (Some(m), _) if m.alive() => Some(m.pos),
        (None, Some(p)) if p.alive && p.survival() => Some(p.pos),
        _ => None,
    };
    let Some(at) = at.filter(|&at| distance(at, mob.pos) <= DEFEND_CHASE) else {
        f.foe = None;
        return false;
    };
    // Fighting, it does not run away.
    mob.panic = 0;
    f.pounce = Pounce::Ready;
    mob.attack_cooldown = mob.attack_cooldown.saturating_sub(1);
    mob.head_yaw = yaw_towards(mob.pos, at);
    mob.target = Some(([at[0], at[2]], 20));
    if distance(at, mob.pos) <= 1.8 && mob.attack_cooldown == 0 {
        if w.mobs.contains_key(&foe) {
            bite(w, mob, f, foe, at);
        } else {
            mob.attack_cooldown = 20;
            let damage = mob.attack_damage() + weapon(f);
            w.damage_from(foe, damage, super::survival::Damage::Mob("Fox"), Some(id));
        }
    }
    true
}

/// It runs from wolves and polar bears close by.
fn flee(w: &mut World, id: i32, mob: &mut Mob, f: &mut Fox) -> bool {
    if !(w.tick + u64::from(id.unsigned_abs())).is_multiple_of(FLEE_SCAN_EVERY) {
        return false;
    }
    let trusting = !f.trusted.is_empty();
    let from = w
        .mobs
        .near(mob.pos, FLEE_RANGE)
        .map(|(_, m)| m)
        .filter(|m| {
            m.alive()
                && (m.kind == MobKind::PolarBear
                    || (m.kind == MobKind::Wolf && !(trusting && m.owner.is_some())))
        })
        .map(|m| (m.pos, distance(m.pos, mob.pos)))
        .filter(|&(_, d)| d <= FLEE_RANGE)
        .min_by(|a, b| a.1.total_cmp(&b.1));
    let Some((from, _)) = from else {
        return false;
    };
    f.pounce = Pounce::Ready;
    let fresh = mob.panic == 0;
    if fresh {
        mob.target = None;
    }
    mob.panic = FLEE_TICKS;
    mob.ai
        .scared([mob.pos[0] - from[0], mob.pos[2] - from[2]], fresh);
    true
}

/// Gives a mob that is out of the mob map (during its turn) a status effect.
pub(super) fn give(
    w: &mut World,
    id: i32,
    mob: &mut Mob,
    effect: i32,
    amplifier: u8,
    duration: i32,
) {
    let new = ActiveEffect {
        id: effect,
        amplifier,
        duration,
    };
    match mob.effects.iter_mut().find(|e| e.id == effect) {
        Some(old) if (old.amplifier, old.duration) < (amplifier, duration) => *old = new,
        Some(_) => return,
        None => mob.effects.push(new),
    }
    w.send_to_viewers(mob, super::effects::update_packet(id, &new));
}

/// Whether `kind` is prey that lives on land (pounced on) or fish.
fn prey_kind(w: &World, m: &Mob) -> Option<bool> {
    match m.kind {
        MobKind::Chicken | MobKind::Rabbit => Some(true),
        MobKind::Turtle if m.age < 0 && !w.in_water(m.pos) => Some(true),
        MobKind::Cod | MobKind::Salmon | MobKind::TropicalFish => Some(false),
        _ => None,
    }
}

/// At night: after prey close by, pouncing on what lives on land.
fn hunt(w: &mut World, mob: &mut Mob, f: &mut Fox) -> bool {
    mob.attack_cooldown = mob.attack_cooldown.saturating_sub(1);
    f.pounce_cooldown = f.pounce_cooldown.saturating_sub(1);
    // Red foxes go for land prey first, snow foxes for fish.
    let wants_fish = mob.variant == 1;
    let prey = w
        .mobs
        .near(mob.pos, HUNT_RANGE)
        .filter(|(_, m)| m.alive() && distance(m.pos, mob.pos) <= HUNT_RANGE)
        .filter_map(|(&mid, m)| prey_kind(w, m).map(|land| (mid, m.pos, land)))
        .min_by(|a, b| {
            let rank = |p: &(i32, [f64; 3], bool)| (p.2 == wants_fish, distance(p.1, mob.pos));
            let (ra, rb) = (rank(a), rank(b));
            ra.0.cmp(&rb.0).then(ra.1.total_cmp(&rb.1))
        });
    let Some((mid, at, land)) = prey else {
        f.pounce = Pounce::Ready;
        return false;
    };
    let d = distance(at, mob.pos);
    match f.pounce {
        Pounce::Crouching(t) => {
            mob.target = None;
            mob.path.clear();
            mob.yaw = yaw_towards(mob.pos, at);
            if t + 1 < CROUCH_TICKS {
                f.pounce = Pounce::Crouching(t + 1);
            } else {
                // Up and at it.
                let flat = (at[0] - mob.pos[0]).hypot(at[2] - mob.pos[2]).max(1e-6);
                let reach = flat * 0.1;
                mob.push([
                    (at[0] - mob.pos[0]) / flat * reach,
                    LEAP_UP,
                    (at[2] - mob.pos[2]) / flat * reach,
                ]);
                mob.target = Some(([at[0], at[2]], 20));
                f.pounce = Pounce::Leaping(0);
            }
            return true;
        }
        Pounce::Leaping(t) => {
            mob.target = Some(([at[0], at[2]], 20));
            if t > 2 && mob.on_ground_now() {
                f.pounce = Pounce::Ready;
                f.pounce_cooldown = POUNCE_COOLDOWN;
                // A pounce misses prey that moved away meanwhile.
                if d <= 1.8 {
                    bite(w, mob, f, mid, at);
                }
            } else {
                f.pounce = Pounce::Leaping(t + 1);
            }
            return true;
        }
        Pounce::Ready => {}
    }
    if land
        && mob.on_ground_now()
        && f.pounce_cooldown == 0
        && (POUNCE_MIN..=POUNCE_MAX).contains(&d)
    {
        f.pounce = Pounce::Crouching(0);
        mob.target = None;
        mob.path.clear();
        return true;
    }
    mob.target = Some(([at[0], at[2]], 20));
    if d <= 1.5 && mob.attack_cooldown == 0 {
        bite(w, mob, f, mid, at);
    }
    true
}

/// What the weapon in its mouth adds to its bite.
fn weapon(f: &Fox) -> f32 {
    f.held
        .info()
        .filter(|_| !f.held.is_empty())
        .map_or(0.0, |i| (i.attack_damage - 1.0).max(0.0))
}

/// Bites prey: a weapon in its mouth adds to the bite as it would to a player's blow,
/// with its enchantments.
fn bite(w: &mut World, mob: &mut Mob, f: &Fox, prey: i32, at: [f64; 3]) {
    mob.attack_cooldown = 20;
    let mut damage = mob.attack_damage() + weapon(f);
    let enchants = f.held.enchants;
    let level = |name: &str| enchants.level_of(name) as f32;
    let sharpness = level("minecraft:sharpness");
    if sharpness > 0.0 {
        damage += 0.5 * sharpness + 0.5;
    }
    if w.mob_tagged(prey, "minecraft:sensitive_to_smite") {
        damage += 2.5 * level("minecraft:smite");
    }
    if w.mob_tagged(prey, "minecraft:sensitive_to_bane_of_arthropods") {
        damage += 2.5 * level("minecraft:bane_of_arthropods");
    }
    if let Some(m) = w.mobs.get_mut(&prey) {
        m.looting = enchants;
    }
    w.play_sound_at("minecraft:entity.fox.bite", mob.pos, 1.0, 1.0, None);
    let flat = (at[0] - mob.pos[0]).hypot(at[2] - mob.pos[2]).max(1e-6);
    let away = [(at[0] - mob.pos[0]) / flat, (at[2] - mob.pos[2]) / flat];
    let landed = w.hit_mob(prey, damage, None, away, "minecraft:mob_attack");
    let fire = level("minecraft:fire_aspect") as i32;
    if landed && fire > 0 {
        w.ignite_mob(prey, 80 * fire);
    }
}

/// Goes for items lying about and ripe berries. Returns whether it is busy with that.
fn forage(w: &mut World, id: i32, mob: &mut Mob, f: &mut Fox) -> bool {
    if !crate::rules::bool("mob_griefing") || f.pickup_delay > 0 {
        f.item = None;
        f.berry = None;
        return false;
    }
    if let Some((iid, at)) = item_for(w, id, mob, f) {
        let flat = (at[0] - mob.pos[0]).hypot(at[2] - mob.pos[2]);
        if flat <= 1.0 && (at[1] - mob.pos[1]).abs() <= 1.0 {
            pick_up(w, id, mob, f, iid);
            return true;
        }
        return go(w, mob, f, Goal::Item(iid), at);
    }
    // Berries, unless it already has food in its mouth.
    if is_food(f.held) {
        f.berry = None;
        return false;
    }
    let going = f.berry;
    let Some(bush) = bush_for(w, id, mob, f) else {
        return false;
    };
    if going != Some(bush) {
        w.play_sound_at("minecraft:entity.fox.sniff", mob.pos, 1.0, 1.0, None);
    }
    let centre = [
        f64::from(bush.x) + 0.5,
        f64::from(bush.y),
        f64::from(bush.z) + 0.5,
    ];
    let flat = (centre[0] - mob.pos[0]).hypot(centre[2] - mob.pos[2]);
    if flat <= 1.3 && (centre[1] - mob.pos[1]).abs() <= 2.0 {
        harvest(w, id, mob, f, bush);
        return true;
    }
    go(w, mob, f, Goal::Bush(bush), centre)
}

/// On its way to an item or a bush at `at`; it gives up on one it cannot get to. Returns
/// whether it is still going.
fn go(w: &mut World, mob: &mut Mob, f: &mut Fox, goal: Goal, at: [f64; 3]) -> bool {
    if f.heading != Some(goal) {
        f.heading = Some(goal);
        f.going = 0;
    }
    if f.going >= GIVE_UP_AFTER {
        f.shunned.push((goal, w.tick + SHUN_TICKS));
        f.item = None;
        f.berry = None;
        f.heading = None;
        mob.target = None;
        mob.path.clear();
        return false;
    }
    if !mob.leash_pull {
        let to = BlockPos::new(
            at[0].floor() as i32,
            (at[1] + 0.01).floor() as i32,
            at[2].floor() as i32,
        );
        // Not `follow_path`, which would search anew every tick for a goal out of reach.
        w.steer_along(mob, to, f.going == 0);
    }
    f.going += 1;
    true
}

/// Whether it lately gave up on this one.
fn shuns(f: &Fox, goal: Goal) -> bool {
    f.shunned.iter().any(|&(g, _)| g == goal)
}

/// Asleep, it takes what lies right by it.
fn pick_up_asleep(w: &mut World, id: i32, mob: &Mob, f: &mut Fox) {
    f.item = None;
    f.berry = None;
    f.heading = None;
    if f.pickup_delay > 0
        || !(w.tick + u64::from(id.unsigned_abs())).is_multiple_of(ITEM_SCAN_EVERY)
        || !crate::rules::bool("mob_griefing")
    {
        return;
    }
    if let Some((iid, _)) = nearest_item(w, mob, f, ASLEEP_REACH) {
        pick_up(w, id, mob, f, iid);
    }
}

/// Whether the fox wants this stack, holding what it holds: anything in an empty mouth,
/// food instead of anything else.
fn wants(held: Stack, stack: Stack) -> bool {
    held.is_empty() || (!is_food(held) && is_food(stack))
}

/// The dropped item the fox is going for, and where it is.
fn item_for(w: &World, id: i32, mob: &Mob, f: &mut Fox) -> Option<(i32, [f64; 3])> {
    if let Some(iid) = f.item.take() {
        if let Some(item) = w.items.get(&iid) {
            if item.can_be_picked_up()
                && wants(f.held, item.stack_ref())
                && distance(item.pos(), mob.pos) <= ITEM_RANGE
            {
                f.item = Some(iid);
                return Some((iid, item.pos()));
            }
        }
    }
    if !(w.tick + u64::from(id.unsigned_abs())).is_multiple_of(ITEM_SCAN_EVERY) {
        return None;
    }
    f.shunned.retain(|&(_, until)| w.tick < until);
    let found = nearest_item(w, mob, f, ITEM_RANGE);
    f.item = found.map(|(iid, _)| iid);
    found
}

/// The nearest dropped item within `range` that it wants and did not give up on.
fn nearest_item(w: &World, mob: &Mob, f: &Fox, range: f64) -> Option<(i32, [f64; 3])> {
    w.items
        .iter()
        .filter(|(&iid, item)| {
            item.can_be_picked_up()
                && wants(f.held, item.stack_ref())
                && distance(item.pos(), mob.pos) <= range
                && !shuns(f, Goal::Item(iid))
        })
        .map(|(&iid, item)| (iid, item.pos()))
        .min_by(|a, b| distance(a.1, mob.pos).total_cmp(&distance(b.1, mob.pos)))
}

/// Takes one of the dropped stack into its mouth, dropping what it held.
fn pick_up(w: &mut World, id: i32, mob: &Mob, f: &mut Fox, iid: i32) {
    let Some(stack) = w.items.get(&iid).map(|i| i.stack_ref()) else {
        return;
    };
    f.item = None;
    f.heading = None;
    drop_held(w, mob, f);
    w.mob_takes(iid, || super::conditions::Subject::mob(id, mob));
    w.take_one_item(iid, id);
    f.held = stack.with_count(1);
    f.holding = 0;
    w.send_to_viewers(mob, mouth_packet(id, f.held));
}

/// Spits out what it holds.
fn drop_held(w: &mut World, mob: &Mob, f: &mut Fox) {
    let held = std::mem::take(&mut f.held);
    if held.is_empty() {
        return;
    }
    f.pickup_delay = DROP_DELAY;
    w.play_sound_at("minecraft:entity.fox.spit", mob.pos, 1.0, 1.0, None);
    let yaw = f64::from(mob.yaw).to_radians();
    let at = [mob.pos[0], mob.pos[1] + 0.4, mob.pos[2]];
    w.spawn_item_moving(held, at, [-yaw.sin() * 0.2, 0.2, yaw.cos() * 0.2]);
}

fn ripe(state: u16) -> bool {
    crate::blocks::name(state) == "minecraft:sweet_berry_bush"
        && prop(state, "age").is_some_and(|a| a == "2" || a == "3")
}

/// The ripe sweet berry bush the fox is going for.
fn bush_for(w: &World, id: i32, mob: &Mob, f: &mut Fox) -> Option<BlockPos> {
    if let Some(bush) = f.berry.take() {
        if w.loaded_state(bush).is_some_and(ripe) {
            f.berry = Some(bush);
            return Some(bush);
        }
    }
    if !(w.tick + u64::from(id.unsigned_abs())).is_multiple_of(BERRY_SCAN_EVERY) {
        return None;
    }
    let here = BlockPos::new(
        mob.pos[0].floor() as i32,
        mob.pos[1].floor() as i32,
        mob.pos[2].floor() as i32,
    );
    f.shunned.retain(|&(_, until)| w.tick < until);
    let mut best: Option<(i32, BlockPos)> = None;
    for dy in -BERRY_HEIGHT..=BERRY_HEIGHT {
        for dx in -BERRY_RANGE..=BERRY_RANGE {
            for dz in -BERRY_RANGE..=BERRY_RANGE {
                let d = dx * dx + dy * dy + dz * dz;
                if d > BERRY_RANGE * BERRY_RANGE || best.is_some_and(|(b, _)| b <= d) {
                    continue;
                }
                let pos = BlockPos::new(here.x + dx, here.y + dy, here.z + dz);
                if w.loaded_state(pos).is_some_and(ripe) && !shuns(f, Goal::Bush(pos)) {
                    best = Some((d, pos));
                }
            }
        }
    }
    f.berry = best.map(|(_, pos)| pos);
    f.berry
}

/// Picks a bush's berries: one into its mouth (dropping what it held), the rest fall.
fn harvest(w: &mut World, id: i32, mob: &Mob, f: &mut Fox, bush: BlockPos) {
    f.berry = None;
    f.heading = None;
    let Some(state) = w.loaded_state(bush).filter(|&s| ripe(s)) else {
        return;
    };
    let Some(berries) = ItemInfo::id_of("minecraft:sweet_berries") else {
        return;
    };
    let full = prop(state, "age") == Some("3");
    let count = 1 + w.rng.below(2) as i32 + i32::from(full);
    drop_held(w, mob, f);
    f.pickup_delay = 0;
    f.held = Stack::new(berries, 1);
    f.holding = 0;
    w.send_to_viewers(mob, mouth_packet(id, f.held));
    if count > 1 {
        w.drop_at_block(bush, Stack::new(berries, count - 1));
    }
    w.set_block(bush, with(state, "age", "1"));
    let at = [
        f64::from(bush.x) + 0.5,
        f64::from(bush.y) + 0.5,
        f64::from(bush.z) + 0.5,
    ];
    w.play_sound_at(
        "minecraft:block.sweet_berry_bush.pick_berries",
        at,
        1.0,
        1.0,
        None,
    );
}

/// Whom it bites for hurting a player it trusts.
pub(super) fn foe(mob: &Mob) -> Option<i32> {
    mob.kin.as_ref()?.downcast_ref::<Fox>()?.foe
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    fn world_with_player() -> (World, i32) {
        let dir = std::env::temp_dir().join(format!(
            "levitas-foxes-{}-{}",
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

    fn stack(item: &str) -> Stack {
        Stack::new(ItemInfo::id_of(item).unwrap(), 1)
    }

    fn fox(w: &mut World, at: [f64; 3]) -> Mob {
        Mob::new(MobKind::Fox, at, &mut w.rng)
    }

    /// Runs the fox's turn and its walking, for `ticks` ticks, by day and awake.
    fn run(w: &mut World, id: i32, mob: &mut Mob, ticks: u32) {
        for _ in 0..ticks {
            w.tick += 1;
            tick(w, id, mob, false, false);
            w.step(mob);
        }
    }

    #[test]
    fn foxes_pick_up_items_prefer_food_and_eat_it() {
        let (mut w, _) = world_with_player();
        let id = next_entity_id();
        let mut mob = fox(&mut w, [0.5, -60.0, 0.5]);
        w.spawn_item_moving(stack("minecraft:stick"), [3.5, -60.0, 0.5], [0.0; 3]);
        for _ in 0..20 {
            w.tick_items();
        }
        run(&mut w, id, &mut mob, 200);
        assert!(held(&mob).is_named("minecraft:stick"), "carries the stick");
        // Food is better: the stick is dropped for it.
        w.spawn_item_moving(stack("minecraft:chicken"), [0.5, -60.0, 3.5], [0.0; 3]);
        for _ in 0..20 {
            w.tick_items();
        }
        run(&mut w, id, &mut mob, 200);
        assert!(held(&mob).is_named("minecraft:chicken"), "swapped for food");
        assert!(w
            .items
            .values()
            .any(|i| i.stack().is_named("minecraft:stick")));
        mob.health = 5.0;
        run(&mut w, id, &mut mob, EAT_AFTER);
        assert!(!held(&mob).is_named("minecraft:chicken"), "eaten");
        assert_eq!(mob.health, 5.0, "food only has its side effects");
        let mut f = take(&mut mob);
        f.held = stack("minecraft:golden_apple");
        f.holding = EAT_AFTER - 1;
        chew(&mut w, id, &mut mob, &mut f);
        assert!(f.held.is_empty());
        let regenerates = |e: &ActiveEffect| e.id == mob_effect::REGENERATION;
        assert!(mob.effects.iter().any(regenerates));
        // What it holds is saved as vanilla saves equipment.
        let mut f = take(&mut mob);
        f.held = stack("minecraft:feather");
        f.trusted = vec![11, 1 << 100];
        put(&mut mob, f);
        let mut nbt = Compound::new();
        write_nbt(&mob, &mut nbt);
        assert_eq!(nbt.list("Trusted").map(<[Tag]>::len), Some(2));
        let mut back = fox(&mut w, [0.0; 3]);
        read_nbt(&mut back, &nbt);
        assert!(held(&back).is_named("minecraft:feather"));
        assert!(trusts(&back, 11) && trusts(&back, 1 << 100) && !trusts(&back, 12));
    }

    #[test]
    fn foxes_pick_ripe_sweet_berries() {
        let (mut w, _) = world_with_player();
        let id = next_entity_id();
        let bush = BlockPos::new(6, -60, 0);
        let ripe_bush = with(
            BlockInfo::by_name("minecraft:sweet_berry_bush")
                .unwrap()
                .default_state,
            "age",
            "3",
        );
        w.set_block(bush, ripe_bush);
        let mut mob = fox(&mut w, [0.5, -60.0, 0.5]);
        run(&mut w, id, &mut mob, 300);
        assert!(held(&mob).is_named("minecraft:sweet_berries"));
        assert_eq!(prop(w.block(bush), "age"), Some("1"), "picked");
        assert!(w
            .items
            .values()
            .any(|i| i.stack().is_named("minecraft:sweet_berries")));
    }

    #[test]
    fn foxes_give_up_on_bushes_they_cannot_reach() {
        let (mut w, _) = world_with_player();
        let id = next_entity_id();
        let info = BlockInfo::by_name("minecraft:sweet_berry_bush").unwrap();
        let bush = with(info.default_state, "age", "3");
        let dirt = BlockInfo::by_name("minecraft:dirt").unwrap().default_state;
        // The nearer one stands on a pillar.
        let high = BlockPos::new(4, -56, 0);
        for y in -60..-56 {
            w.set_block(BlockPos::new(4, y, 0), dirt);
        }
        w.set_block(high, bush);
        let low = BlockPos::new(-9, -60, 0);
        w.set_block(low, bush);
        let mut mob = fox(&mut w, [0.5, -60.0, 0.5]);
        run(&mut w, id, &mut mob, GIVE_UP_AFTER + 600);
        assert_eq!(prop(w.block(high), "age"), Some("3"));
        assert_eq!(prop(w.block(low), "age"), Some("1"), "went for the other");
    }

    #[test]
    fn sleeping_foxes_pick_up_what_lies_by_them() {
        let (mut w, alice) = world_with_player();
        w.day_time = 6000;
        w.players.get_mut(&alice).unwrap().sneaking = true;
        let id = next_entity_id();
        let mob = fox(&mut w, [18.5, -60.0, 20.5]);
        w.mobs.insert(id, mob);
        w.spawn_item_moving(stack("minecraft:stick"), [21.5, -60.0, 20.5], [0.0; 3]);
        let turns = |w: &mut World| {
            for _ in 0..60 {
                w.tick += 1;
                w.tick_items();
                w.tick_mobs();
            }
        };
        turns(&mut w);
        assert!(w.mobs[&id].sitting, "asleep");
        assert!(held(&w.mobs[&id]).is_empty(), "too far off");
        w.spawn_item_moving(stack("minecraft:feather"), [18.9, -60.0, 20.5], [0.0; 3]);
        turns(&mut w);
        assert!(w.mobs[&id].sitting, "still asleep");
        assert!(held(&w.mobs[&id]).is_named("minecraft:feather"));
    }

    #[test]
    fn fed_foxes_find_each_other_by_day() {
        let (mut w, alice) = world_with_player();
        w.day_time = 6000;
        w.players.get_mut(&alice).unwrap().sneaking = true;
        for x in [16.5, 22.5] {
            let mut mob = fox(&mut w, [x, -60.0, 21.5]);
            mob.love = 600;
            mob.helped_by = Some(alice);
            w.mobs.insert(next_entity_id(), mob);
        }
        for _ in 0..400 {
            w.tick += 1;
            w.tick_mobs();
        }
        let babies: Vec<&Mob> = w.mobs.values().filter(|m| m.age < 0).collect();
        assert_eq!(babies.len(), 1);
        assert!(trusts(babies[0], 11));
    }

    #[test]
    fn foxes_crouch_and_pounce_on_chickens() {
        let (mut w, _) = world_with_player();
        let id = next_entity_id();
        let chicken = next_entity_id();
        w.mobs.insert(
            chicken,
            Mob::new(MobKind::Chicken, [4.5, -60.0, 0.5], &mut w.rng),
        );
        let mut mob = fox(&mut w, [0.5, -60.0, 0.5]);
        mob.set_on_ground(true);
        let full = w.mobs[&chicken].health;
        let (mut crouched, mut leapt, mut top) = (false, false, -60.0_f64);
        for _ in 0..200 {
            w.tick += 1;
            tick(&mut w, id, &mut mob, false, true);
            crouched |= flags(&mob) & FLAG_CROUCHING != 0;
            leapt |= flags(&mob) & FLAG_POUNCING != 0;
            if !still(&mob) {
                w.step(&mut mob);
            }
            top = top.max(mob.pos[1]);
            if w.mobs[&chicken].health < full {
                break;
            }
        }
        assert!(crouched && leapt, "stalked and pounced");
        assert!(
            (-56.5..=-55.5).contains(&top),
            "about four blocks up: {top}"
        );
        assert_eq!(mob.health, mob.max_health(), "and down unharmed");
        assert!(w.mobs[&chicken].health < full, "bitten");
    }

    #[test]
    fn foxes_defend_players_they_trust() {
        let (mut w, alice) = world_with_player();
        let id = next_entity_id();
        let mut mob = fox(&mut w, [18.5, -60.0, 20.5]);
        w.mobs.insert(id, mob);
        let zombie = next_entity_id();
        let mut undead = Mob::new(MobKind::Zombie, [21.5, -60.0, 20.5], &mut w.rng);
        undead.persistent = true;
        w.day_time = 18_000;
        w.mobs.insert(zombie, undead);
        defend(&mut w, alice, zombie);
        assert!(!defending(&w.mobs[&id]), "no friend of Alice's yet");
        let mut f = take(w.mobs.get_mut(&id).unwrap());
        f.trusted.push(11);
        put(w.mobs.get_mut(&id).unwrap(), f);
        // A hit that does nothing does not matter.
        w.players.get_mut(&alice).unwrap().mode = 1;
        let hit = super::super::survival::Damage::Mob("Zombie");
        assert!(!w.damage_from(alice, 1.0, hit, Some(zombie)));
        defend_all(&mut w);
        assert!(!defending(&w.mobs[&id]), "a creative player");
        w.players.get_mut(&alice).unwrap().mode = 0;
        // The zombie strikes in its own turn.
        let health = w.players[&alice].health;
        for _ in 0..60 {
            w.tick += 1;
            w.tick_mobs();
            if w.players[&alice].health < health {
                break;
            }
        }
        assert!(w.players[&alice].health < health, "struck");
        assert!(defending(&w.mobs[&id]));
        assert!(flags(&w.mobs[&id]) & FLAG_DEFENDING != 0);
        mob = w.mobs.remove(&id).unwrap();
        let full = w.mobs[&zombie].health;
        run(&mut w, id, &mut mob, 100);
        assert!(w.mobs[&zombie].health < full, "bit the zombie");
        w.mobs.remove(&zombie);
        run(&mut w, id, &mut mob, 1);
        assert!(!defending(&mob), "over");
    }

    #[test]
    fn foxes_run_from_wolves_but_not_from_tame_ones_once_trusting() {
        let (mut w, _) = world_with_player();
        let wolf = next_entity_id();
        w.mobs
            .insert(wolf, Mob::new(MobKind::Wolf, [3.5, -60.0, 0.5], &mut w.rng));
        let mut mob = fox(&mut w, [0.5, -60.0, 0.5]);
        run(&mut w, 1, &mut mob, 10);
        assert!(mob.panic > 0);
        w.mobs.get_mut(&wolf).unwrap().owner = Some(11);
        let mut mob = fox(&mut w, [0.5, -60.0, 0.5]);
        let mut f = take(&mut mob);
        f.trusted.push(11);
        put(&mut mob, f);
        run(&mut w, 1, &mut mob, 10);
        assert_eq!(mob.panic, 0);
    }

    #[test]
    fn a_totem_saves_a_fox_once_and_chorus_fruit_teleports_it() {
        let (mut w, _) = world_with_player();
        let id = next_entity_id();
        let mut mob = fox(&mut w, [0.5, -60.0, 0.5]);
        let mut f = take(&mut mob);
        f.held = stack("minecraft:totem_of_undying");
        put(&mut mob, f);
        w.mobs.insert(id, mob);
        let hit = |w: &mut World| w.hit_mob(id, 100.0, None, [0.0; 2], "minecraft:mob_attack");
        hit(&mut w);
        assert!(w.mobs[&id].alive() && held(&w.mobs[&id]).is_empty());
        assert_eq!(w.mobs[&id].effects.len(), 3);
        w.mobs.get_mut(&id).unwrap().hurt_ticks = 0;
        w.mobs.get_mut(&id).unwrap().effects.clear();
        hit(&mut w);
        assert!(!w.mobs[&id].alive());

        let mut mob = fox(&mut w, [0.5, -60.0, 0.5]);
        let from = mob.pos;
        let mut f = take(&mut mob);
        f.held = stack("minecraft:chorus_fruit");
        f.holding = EAT_AFTER - 1;
        chew(&mut w, id, &mut mob, &mut f);
        assert_ne!(mob.pos, from);
        assert_eq!(mob.pos[1], -60.0, "on the ground");
    }

    #[test]
    fn bred_foxes_trust_the_breeder_and_keep_a_parents_coat() {
        let (mut w, alice) = world_with_player();
        let mut baby = fox(&mut w, [0.5, -60.0, 0.5]);
        bred(&mut w, &mut baby, [1, 1], [Some(alice), None]);
        assert!(trusts(&baby, 11));
        assert_eq!(baby.variant, 1);
        // The dead fox lets go of what it held.
        let mut f = take(&mut baby);
        f.held = stack("minecraft:emerald");
        put(&mut baby, f);
        killed(&mut w, &mut baby);
        assert!(held(&baby).is_empty());
        assert!(w
            .items
            .values()
            .any(|i| i.stack().is_named("minecraft:emerald")));
    }
}
