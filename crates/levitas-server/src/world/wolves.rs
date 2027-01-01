//! Wolves, following the Minecraft Wiki: wild ones are neutral until a player hits one,
//! when it and the wolves around it turn on that player (with a growl). A bone tames a
//! wild wolf one time in three; the tamed wolf sits at first, wears a red collar (dye
//! changes it), has 40 health, follows its owner, teleports to them when left far behind
//! and fights whatever the owner fights or what attacks the owner, or a stranger who
//! hits it. Meat and fish mend it (twice their food value, as the wiki's table gives)
//! and, at full health, put it in love mode. Right-clicking sits it down or stands it up
//! again; a sitting wolf gets up when it touches water or is hurt.
//!
//! Wild wolves hunt sheep, rabbits, foxes, baby turtles and the skeletons (wither
//! skeletons, strays, bogged and parched too) now and then; standing tamed wolves go
//! only after the skeletons on their own. A wolf that was in water or rain shakes itself
//! dry once out of it. Its health is sent to clients (index 9), which raise a tamed
//! wolf's tail with it, and it begs (index 20) while a player within 8 blocks holds a
//! bone or meat. Angry wolves growl, hurt tamed ones whine. Wolf armour is in
//! `wolf_armor.rs`.
//!
//! Cats are tamed the same way with raw cod or salmon: they sit, wear a collar,
//! follow and teleport, are mended and bred with fish, but never fight. Wild ones keep
//! away from players and hunt rabbits and baby turtles, and stray cats turn up around
//! villages. What else cats do (beds, chests, gifts, scaring creepers and phantoms) is
//! in `cats.rs`; ocelots are in `ocelots.rs` and share the hunting here.

use super::conditions::Subject;
use super::mobs::{Mob, MobKind};
use super::survival::Damage;
use super::*;

/// What wolves, cats and ocelots keep beyond the shared mob fields, in `Mob::kin`.
#[derive(Debug, Default)]
pub(super) struct Pet {
    /// Wolves: the armour in the body slot (empty when none, `wolf_armor.rs`).
    pub armor: Stack,
    /// Wolves: the health, begging and angry look viewers were last told.
    sent_health: Option<f32>,
    sent_armor: Option<Stack>,
    begging: bool,
    shown_prey: bool,
    /// Wolves: wet from water or rain, and ticks into shaking it off.
    wet: bool,
    shake: Option<u32>,
    /// Cats: the block sat on of their own accord, the block being walked to (with
    /// ticks left to get there), ticks left sitting, and ticks before looking again.
    pub perch: Option<BlockPos>,
    pub perch_goal: Option<(BlockPos, u32)>,
    pub perch_ticks: u32,
    pub perch_cooldown: u32,
    /// Cats: the head of the bed the sleeping owner lies in, while walking to it and
    /// then lying on it too, and whether they lay down at night.
    pub lie_goal: Option<(BlockPos, u32)>,
    pub lying: Option<BlockPos>,
    pub lying_at_night: bool,
    /// Ocelots: whether they trust players.
    pub trusting: bool,
    /// Stray cats and wary ocelots: the player holding fish near them, where they
    /// stood and which way they looked (yaw and pitch) last tick.
    pub watched: Option<(i32, [f64; 3], [f32; 2])>,
    /// Cats: the world tick before which they do not hiss again.
    pub hiss_after: u64,
    /// The last path search (`pet_walk`): ticks before the next, where it was for, and
    /// whether a way there was found.
    path_wait: u32,
    path_goal: Option<BlockPos>,
    path_reaches: bool,
    /// The prey being chased, the closest it was, and ticks spent getting no closer
    /// with no way to it.
    chased: Option<i32>,
    closest: f64,
    stuck: u32,
    /// Prey given up, not picked again until this world tick; and the tick before
    /// which no prey is looked for at all.
    given_up: Option<(i32, u64)>,
    hunt_after: u64,
    /// Stray cats and ocelots: ticks lived since loaded, before which they never leave.
    lived: u32,
}

pub(super) fn pet(mob: &Mob) -> Option<&Pet> {
    mob.kin.as_ref().and_then(|k| k.downcast_ref::<Pet>())
}

pub(super) fn pet_mut(mob: &mut Mob) -> &mut Pet {
    if !mob.kin.as_ref().is_some_and(|k| k.is::<Pet>()) {
        mob.kin = Some(Box::new(Pet::default()));
    }
    mob.kin
        .as_mut()
        .and_then(|k| k.downcast_mut::<Pet>())
        .expect("made above")
}

const DATA_HEALTH: u8 = 9;
const DATA_TAME_FLAGS: u8 = 18;
const DATA_BEGGING: u8 = 20;
const DATA_OWNER: u8 = 19;
const DATA_COLLAR: u8 = 21;
const DATA_ANGER: u8 = 22;
/// The coat (an ID in `wolf_variant`).
const DATA_WOLF_VARIANT: u8 = 23;
const SERIALIZER_WOLF_VARIANT: i32 = 25;
const SERIALIZER_BYTE: i32 = 0;
const SERIALIZER_VARINT: i32 = 1;
const SERIALIZER_VARLONG: i32 = 2;
const SERIALIZER_OWNER: i32 = 13;
const SERIALIZER_FLOAT: i32 = 3;
const SERIALIZER_BOOLEAN: i32 = 8;
const SITTING: u8 = 0x01;
const TAMED: u8 = 0x04;
/// A new collar is red.
pub const DEFAULT_COLLAR: u8 = 14;
pub const TAMED_HEALTH: f32 = 40.0;
const ENTITY_EVENT_ATTACK: i8 = 4;
const ENTITY_EVENT_TAME_FAILED: i8 = 6;
const ENTITY_EVENT_TAME_DONE: i8 = 7;
const ENTITY_EVENT_SHAKE: i8 = 8;
const ENTITY_EVENT_SHAKE_STOP: i8 = 56;
/// Ticks a shake takes.
const SHAKE_TICKS: u32 = 40;
/// How far a wolf notices a bone or meat in a hand, and its prey.
const BEG_RANGE: f64 = 8.0;
const PREY_RANGE: f64 = 16.0;
/// Below this a tamed wolf whines.
const WHINE_HEALTH: f32 = 20.0;
/// Cats and ocelots bite their prey this hard.
const CAT_BITE: f32 = 3.0;
/// A hunter without prey looks for some one tick in this many.
const PREY_CHANCE: u32 = 10;
/// An angry or hurt wolf growls or whines one tick in this many.
const MOOD_SOUND_CHANCE: u32 = 120;
/// Rabbits and foxes this close to a wolf run for this long; looked for this often.
const SCATTER_RANGE: f64 = 8.0;
const SCATTER_TICKS: u32 = 20;
const SCATTER_EVERY: u64 = 10;
/// Ticks before a stray cat or ocelot may leave.
const STAY_TICKS: u32 = 2400;
const REACH: f64 = 2.0;
const ATTACK_TICKS: u32 = 20;
/// Ticks of anger at a player who hit a wild wolf: 20 to 39 seconds.
const ANGER_MIN: u32 = 400;
const ANGER_SPREAD: u32 = 400;
/// The end of anger sent for wolves and bees that are angry. The field holds the game
/// tick anger ends at (since 1.21.11), but how long it lasts is the server's business (a
/// hunt has no set end), so this is a time that never comes; -1 follows once it is calm.
pub(super) const ANGRY_UNTIL_TOLD: i64 = i64::MAX / 2;
/// Ticks between two path searches of one of these mobs.
const SEARCH_EVERY: u32 = 10;
/// Ticks without getting closer to prey there is no way to before giving it up; ticks
/// before hunting again, and before going after that same prey again.
const STUCK_TICKS: u32 = 100;
const HUNT_REST: u64 = 200;
const GIVEN_UP_TICKS: u64 = 600;
/// How far the pack joins in, how far a hunt goes on, and how far an owner can be before
/// the wolf comes to them or jumps to them.
const PACK_RANGE: f64 = 16.0;
const HUNT_RANGE: f64 = 20.0;
const FOLLOW_DISTANCE: f64 = 5.0;
const TELEPORT_DISTANCE: f64 = 12.0;

/// How much health a food mends a wolf, or `None` if wolves do not eat it: twice its
/// food value, as the wiki's table gives.
pub fn meat_health(item: &str) -> Option<f32> {
    Some(match item {
        "minecraft:pufferfish" | "minecraft:tropical_fish" => 2.0,
        "minecraft:chicken" | "minecraft:mutton" | "minecraft:cod" | "minecraft:salmon" => 4.0,
        "minecraft:porkchop" | "minecraft:beef" | "minecraft:rabbit" => 6.0,
        "minecraft:rotten_flesh" => 8.0,
        "minecraft:cooked_cod" | "minecraft:cooked_rabbit" => 10.0,
        "minecraft:cooked_chicken" | "minecraft:cooked_mutton" | "minecraft:cooked_salmon" => 12.0,
        "minecraft:cooked_porkchop" | "minecraft:cooked_beef" => 16.0,
        "minecraft:rabbit_stew" => 20.0,
        _ => return None,
    })
}

/// The collar colour a dye gives, or `None` for anything else.
fn dye_colour(item: &str) -> Option<u8> {
    let name = item.strip_prefix("minecraft:")?.strip_suffix("_dye")?;
    super::mobs::COLORS
        .iter()
        .position(|&c| c == name)
        .map(|i| i as u8)
}

/// What tames, mends and breeds an animal of `kind`.
fn tames_with(kind: MobKind, item: &str) -> bool {
    match kind {
        MobKind::Cat => matches!(item, "minecraft:cod" | "minecraft:salmon"),
        _ => item == "minecraft:bone",
    }
}

fn mends(kind: MobKind, item: &str) -> Option<f32> {
    match kind {
        MobKind::Cat => matches!(item, "minecraft:cod" | "minecraft:salmon").then_some(2.0),
        _ => meat_health(item),
    }
}

/// A cat's look: its variant (an ID in `cat_variant`) and collar.
fn cat_data(mob: &Mob, packet: Writer) -> Writer {
    const DATA_CAT_VARIANT: u8 = 20;
    const DATA_CAT_COLLAR: u8 = 23;
    const SERIALIZER_CAT_VARIANT: i32 = 21;
    packet
        .u8(DATA_CAT_VARIANT)
        .varint(SERIALIZER_CAT_VARIANT)
        .varint(i32::from(mob.variant))
        .u8(DATA_CAT_COLLAR)
        .varint(SERIALIZER_VARINT)
        .varint(i32::from(mob.collar))
        .u8(0xFF)
}

/// The entity data telling clients a wolf's (or cat's) owner, pose, collar and anger.
pub fn wolf_data(mob: &Mob, id: i32) -> Writer {
    // A cat sitting on a chest or bed of its own accord shows as sitting too.
    let sits = mob.sitting || pet(mob).is_some_and(|p| p.perch.is_some());
    let flags = if sits { SITTING } else { 0 } | if mob.owner.is_some() { TAMED } else { 0 };
    let packet = Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_TAME_FLAGS)
        .varint(SERIALIZER_BYTE)
        .u8(flags)
        .u8(DATA_OWNER)
        .varint(SERIALIZER_OWNER);
    let packet = match mob.owner {
        Some(owner) => packet.bool(true).uuid(owner),
        None => packet.bool(false),
    };
    if mob.kind == MobKind::Cat {
        return cat_data(mob, packet);
    }
    // A parrot shares only the tamed animal's part.
    if mob.kind == MobKind::Parrot {
        return packet.u8(0xFF);
    }
    packet
        .u8(DATA_COLLAR)
        .varint(SERIALIZER_VARINT)
        .varint(i32::from(mob.collar))
        .u8(DATA_ANGER)
        .varint(SERIALIZER_VARLONG)
        .varlong(if mob.anger > 0 || mob.prey.is_some() {
            // Hunting, it looks angry too.
            ANGRY_UNTIL_TOLD
        } else {
            -1
        })
        .u8(DATA_WOLF_VARIANT)
        .varint(SERIALIZER_WOLF_VARIANT)
        .varint(i32::from(mob.variant))
        .u8(0xFF)
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

/// One boolean of entity data (wolves begging, cats lying, ocelots trusting).
pub(super) fn bool_data(id: i32, index: u8, value: bool) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(index)
        .varint(SERIALIZER_BOOLEAN)
        .bool(value)
        .u8(0xFF)
}

/// A wolf's health, which raises its tail when tamed.
fn health_data(id: i32, health: f32) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_HEALTH)
        .varint(SERIALIZER_FLOAT)
        .f32(health)
        .u8(0xFF)
}

/// The skeletons wolves hunt: the `minecraft:skeletons` entity tag but for skeleton
/// horses, which the wiki says they leave alone.
pub(super) fn skeleton(kind: MobKind) -> bool {
    matches!(
        kind,
        MobKind::Skeleton
            | MobKind::Stray
            | MobKind::WitherSkeleton
            | MobKind::Bogged
            | MobKind::Parched
    )
}

/// Whether `hunter` goes after `prey` of its own accord, as the wiki's pages have it:
/// wild wolves after sheep, rabbits, foxes, baby turtles and the skeletons, standing
/// tamed ones only after the skeletons; stray cats after rabbits and baby turtles;
/// ocelots after chickens and baby turtles.
fn hunts(hunter: &Mob, prey: &Mob) -> bool {
    let baby_turtle = prey.kind == MobKind::Turtle && prey.age < 0;
    match hunter.kind {
        MobKind::Wolf if hunter.owner.is_some() => skeleton(prey.kind),
        MobKind::Wolf => {
            skeleton(prey.kind)
                || baby_turtle
                || matches!(prey.kind, MobKind::Sheep | MobKind::Rabbit | MobKind::Fox)
                    && prey.owner.is_none()
        }
        MobKind::Cat => hunter.owner.is_none() && (baby_turtle || prey.kind == MobKind::Rabbit),
        MobKind::Ocelot => baby_turtle || prey.kind == MobKind::Chicken,
        _ => false,
    }
}

/// Hooks called from `kin.rs` for wolves, cats and ocelots.
pub(super) fn spawn_extras(id: i32, mob: &Mob) -> Vec<Writer> {
    let mut out = Vec::new();
    match mob.kind {
        MobKind::Wolf => {
            out.push(health_data(id, mob.health));
            out.extend(super::wolf_armor::spawn_extras(id, mob));
        }
        MobKind::Cat => out.extend(super::cats::spawn_extras(id, mob)),
        MobKind::Ocelot => out.extend(super::ocelots::spawn_extras(id, mob)),
        _ => {}
    }
    out
}

pub(super) fn write_nbt(mob: &Mob, nbt: &mut levitas_nbt::Compound) {
    match mob.kind {
        MobKind::Wolf => super::wolf_armor::write_nbt(mob, nbt),
        MobKind::Ocelot => super::ocelots::write_nbt(mob, nbt),
        _ => {}
    }
}

pub(super) fn read_nbt(mob: &mut Mob, nbt: &levitas_nbt::Compound) {
    match mob.kind {
        MobKind::Wolf => super::wolf_armor::read_nbt(mob, nbt),
        MobKind::Ocelot => super::ocelots::read_nbt(mob, nbt),
        _ => {}
    }
}

/// One more tick of a stray cat's or ocelot's life.
pub(super) fn lived_on(mob: &mut Mob) {
    let st = pet_mut(mob);
    st.lived = st.lived.saturating_add(1);
}

/// Whether a mob is a stray cat or wary ocelot that may despawn like a monster when
/// players are far.
pub(super) fn may_leave(mob: &Mob) -> bool {
    let wild = match mob.kind {
        MobKind::Cat => mob.owner.is_none(),
        MobKind::Ocelot => !super::ocelots::trusting(mob),
        _ => false,
    };
    wild && pet(mob).is_some_and(|p| p.lived >= STAY_TICKS)
}

/// The collar of a pup or kitten: the parents' colours mixed as dyes are, or else one
/// of the two.
fn mixed_collar(rng: &mut Rng, a: u8, b: u8) -> u8 {
    let pair = (a.min(b), a.max(b));
    // White 0, orange 1, magenta 2, light blue 3, yellow 4, lime 5, pink 6, gray 7,
    // light gray 8, cyan 9, purple 10, blue 11, green 13, red 14, black 15.
    match pair {
        (4, 14) => 1,
        (6, 10) => 2,
        (0, 11) => 3,
        (0, 13) => 5,
        (0, 14) => 6,
        (0, 15) => 7,
        (0, 7) => 8,
        (11, 13) => 9,
        (11, 14) => 10,
        _ if rng.below(2) == 0 => a,
        _ => b,
    }
}

/// A pup or kitten has the coat of one of its parents and their collars mixed.
pub(super) fn bred_baby(rng: &mut Rng, a: &Mob, b: &Mob, baby: &mut Mob) {
    baby.variant = if rng.below(2) == 0 {
        a.variant
    } else {
        b.variant
    };
    baby.collar = mixed_collar(rng, a.collar, b.collar);
}

/// Hurt while sitting, a wolf or cat gets up (a cat off its perch or bed too); a tamed
/// wolf turns on a stranger who hit it, and its owner's other standing wolves with it.
pub(super) fn hurt(w: &mut World, id: i32, mob: &mut Mob, attacker: Option<i32>) {
    if !matches!(mob.kind, MobKind::Wolf | MobKind::Cat) {
        return;
    }
    let perched = pet_mut(mob).perch.take().is_some();
    if pet_mut(mob).lying.take().is_some() {
        w.send_to_viewers(mob, bool_data(id, super::cats::DATA_LYING, false));
    }
    let st = pet_mut(mob);
    st.perch_goal = None;
    st.lie_goal = None;
    if mob.sitting || perched {
        mob.sitting = false;
        w.send_to_viewers(mob, wolf_data(mob, id));
    }
    let Some(owner) = mob.owner.filter(|_| mob.kind == MobKind::Wolf) else {
        return;
    };
    let Some(attacker) =
        attacker.filter(|a| w.players.get(a).is_some_and(|p| p.profile.uuid != owner))
    else {
        return;
    };
    mob.anger = ANGER_MIN + w.rng.below(ANGER_SPREAD);
    mob.hunting = Some(attacker);
    w.send_to_viewers(mob, wolf_data(mob, id));
    w.play_sound_at("minecraft:entity.wolf.growl", mob.pos, 1.0, 1.0, None);
    let at = mob.pos;
    let pack: Vec<i32> = w
        .mobs
        .of([MobKind::Wolf])
        .filter(|(_, m)| {
            m.kind == MobKind::Wolf
                && m.owner == Some(owner)
                && !m.sitting
                && m.alive()
                && distance(m.pos, at) <= PACK_RANGE
        })
        .map(|(&i, _)| i)
        .collect();
    for wolf in pack {
        let anger = ANGER_MIN + w.rng.below(ANGER_SPREAD);
        let mut m = w.mobs.remove(&wolf).expect("listed");
        m.anger = anger;
        m.hunting = Some(attacker);
        w.send_to_viewers(&m, wolf_data(&m, wolf));
        w.mobs.insert(wolf, m);
    }
}

impl World {
    /// A player right-clicks a wolf; an item that gets used up is taken here.
    pub(super) fn use_on_wolf(&mut self, id: i32, target: i32, slot: usize, held: &str) {
        if self
            .mobs
            .get(&target)
            .is_some_and(|m| m.kind == MobKind::Ocelot)
        {
            super::ocelots::use_on(self, id, target, slot, held);
            return;
        }
        let Some(mut mob) = self.mobs.remove(&target) else {
            return;
        };
        let uuid = self.players[&id].profile.uuid;
        let survival = self.players[&id].survival();
        let mut used = false;
        if mob.owner == Some(uuid) && self.use_wolf_armor(id, target, &mut mob, slot, held) {
            self.mobs.insert(target, mob);
            return;
        }
        // A cat sitting on a block of its own accord takes the order as one to sit.
        let perched = pet(&mob).is_some_and(|p| p.perch.is_some());
        if perched && mob.owner == Some(uuid) && dye_colour(held).is_none() {
            let st = pet_mut(&mut mob);
            st.perch = None;
            st.perch_cooldown = super::cats::PERCH_REST;
            if mends(mob.kind, held).is_none() {
                mob.sitting = false;
            }
        }
        match mob.owner {
            None => {
                if tames_with(mob.kind, held) && mob.anger == 0 {
                    used = true;
                    if self.rng.below(3) == 0 {
                        mob.owner = Some(uuid);
                        mob.sitting = true;
                        mob.health = mob.max_health();
                        mob.hunting = None;
                        mob.target = None;
                        mob.path.clear();
                        self.send_to_viewers(&mob, entity_event(target, ENTITY_EVENT_TAME_DONE));
                        self.send_to_viewers(&mob, wolf_data(&mob, target));
                        self.tamed(id, super::conditions::Subject::mob(target, &mob));
                    } else {
                        self.send_to_viewers(&mob, entity_event(target, ENTITY_EVENT_TAME_FAILED));
                    }
                }
            }
            Some(owner) if owner == uuid => {
                if let Some(colour) = dye_colour(held) {
                    if colour != mob.collar {
                        mob.collar = colour;
                        used = true;
                        self.send_to_viewers(&mob, wolf_data(&mob, target));
                    }
                } else if let Some(heal) = mends(mob.kind, held) {
                    if mob.health < mob.max_health() {
                        mob.health = (mob.health + heal).min(mob.max_health());
                        used = true;
                        let sound =
                            format!("minecraft:entity.{}.ambient", super::kin::sound_name(&mob));
                        self.play_sound_at(&sound, mob.pos, 1.0, 1.0, None);
                    } else if mob.age >= 0 {
                        // Fed at full health it falls in love instead.
                        self.mobs.insert(target, mob);
                        self.feed_animal(id, target, slot);
                        return;
                    }
                } else {
                    mob.sitting = !mob.sitting;
                    mob.target = None;
                    mob.path.clear();
                    mob.prey = None;
                    mob.hunting = None;
                    self.send_to_viewers(&mob, wolf_data(&mob, target));
                }
            }
            Some(_) => {}
        }
        self.mobs.insert(target, mob);
        if used && survival {
            let p = self.players.get_mut(&id).expect("player exists");
            p.inventory.take(slot, 1);
            let update = p.inventory.set_slot_packet(slot);
            self.send(id, update);
        }
    }

    /// A wolf's, cat's or ocelot's turn: sits, follows or teleports to its owner,
    /// hunts and fights.
    pub(super) fn tick_wolf(&mut self, id: i32, mob: &mut Mob) {
        if mob.kind == MobKind::Ocelot {
            super::ocelots::tick(self, id, mob);
            return;
        }
        mob.attack_cooldown = mob.attack_cooldown.saturating_sub(1);
        if mob.anger > 0 {
            mob.anger -= 1;
            if mob.anger == 0 {
                mob.hunting = None;
                self.send_to_viewers(mob, wolf_data(mob, id));
            }
        }
        if mob.kind == MobKind::Wolf {
            self.wolf_moods(id, mob);
        }
        if mob.kind == MobKind::Cat {
            lived_on(mob);
        }
        if mob.kind == MobKind::Cat && super::cats::tick(self, id, mob) {
            // On its way to, or on, a bed or a chest of its own accord.
            return;
        }
        if mob.sitting {
            mob.target = None;
            mob.path.clear();
            return;
        }
        // A stray cat's fright, and fish in a player's hand, come before hunting.
        if mob.kind == MobKind::Cat
            && mob.owner.is_none()
            && (mob.panic > 0 || self.tempting_player(mob).is_some())
        {
            mob.prey = None;
            return;
        }
        let owner_pos = mob.owner.and_then(|uuid| {
            self.players
                .values()
                .find(|p| p.profile.uuid == uuid && p.alive)
                .map(|p| p.pos)
        });
        // The player it is angry at, or the mob it is fighting.
        let hunted = mob
            .hunting
            .and_then(|pid| self.players.get(&pid))
            .filter(|p| p.alive && p.survival() && distance(p.pos, mob.pos) <= HUNT_RANGE)
            .map(|p| p.pos);
        if hunted.is_none() {
            super::anger::lost_sight(self, id, mob, mob.hunting);
            mob.hunting = None;
        }
        self.hunt_prey(id, mob);
        let target = match (hunted, mob.prey) {
            (Some(pos), _) => Some(pos),
            (None, Some(m)) => Some(self.mobs[&m].pos),
            (None, None) => None,
        };
        let Some(target) = target else {
            if let Some(owner) = owner_pos {
                let d = distance(owner, mob.pos);
                if d > TELEPORT_DISTANCE {
                    self.teleport_wolf(mob, owner);
                } else if d > FOLLOW_DISTANCE {
                    let goal = BlockPos::new(
                        owner[0].floor() as i32,
                        (owner[1] + 0.01).floor() as i32,
                        owner[2].floor() as i32,
                    );
                    self.pet_walk(mob, goal);
                }
            }
            return;
        };
        let player = hunted.and(mob.hunting);
        self.chase(id, mob, target, player);
    }

    /// Walks towards `goal` as `follow_path` does, but searches for a way only every so
    /// often, so that a goal it cannot reach does not cost a full search every tick.
    pub(super) fn pet_walk(&mut self, mob: &mut Mob, goal: BlockPos) {
        if mob.leash_pull {
            return; // its stretched lead steers it (`leads.rs`)
        }
        let feet = super::pathfinding::mob_feet(mob);
        let st = pet_mut(mob);
        st.path_wait = st.path_wait.saturating_sub(1);
        let ready = st.path_wait == 0;
        let moved = st
            .path_goal
            .is_none_or(|g| (g.x - goal.x).abs() + (g.y - goal.y).abs() + (g.z - goal.z).abs() > 2);
        let search = ready && (moved || mob.path.is_empty() || mob.path_ticks <= 1);
        if !search {
            // Keeps `steer_along` from searching of its own accord.
            mob.path_ticks = mob.path_ticks.max(2);
        }
        self.steer_along(mob, goal, search);
        if search {
            let reaches = feet == goal || mob.path.last() == Some(&goal);
            let st = pet_mut(mob);
            st.path_wait = SEARCH_EVERY;
            st.path_goal = Some(goal);
            st.path_reaches = reaches;
        }
    }

    /// Keeps track of whether a chase gets anywhere; prey with no way to it is given up
    /// after a while. Returns whether it was.
    fn gives_up(&mut self, mob: &mut Mob, prey: i32, target: [f64; 3]) -> bool {
        let gap = distance(target, mob.pos) + (target[1] - mob.pos[1]).abs();
        let now = self.tick;
        let st = pet_mut(mob);
        if st.chased != Some(prey) {
            st.chased = Some(prey);
            st.closest = gap;
            st.stuck = 0;
        }
        if st.path_reaches || gap <= REACH || gap < st.closest - 0.5 {
            st.closest = st.closest.min(gap);
            st.stuck = 0;
            return false;
        }
        st.stuck += 1;
        if st.stuck < STUCK_TICKS {
            return false;
        }
        st.chased = None;
        st.given_up = Some((prey, now + GIVEN_UP_TICKS));
        st.hunt_after = now + HUNT_REST;
        mob.prey = None;
        mob.target = None;
        mob.path.clear();
        true
    }

    /// Runs at `target` (the player `player`, or else its prey) and bites when close.
    pub(super) fn chase(&mut self, id: i32, mob: &mut Mob, target: [f64; 3], player: Option<i32>) {
        mob.head_yaw = super::mobs::yaw_towards(mob.pos, target);
        let goal = BlockPos::new(
            target[0].floor() as i32,
            (target[1] + 0.01).floor() as i32,
            target[2].floor() as i32,
        );
        self.pet_walk(mob, goal);
        if let (None, Some(prey)) = (player, mob.prey) {
            if self.gives_up(mob, prey, target) {
                return;
            }
        }
        let close = distance(target, mob.pos) <= REACH && (target[1] - mob.pos[1]).abs() < 2.0;
        if !close || mob.attack_cooldown > 0 {
            return;
        }
        mob.attack_cooldown = ATTACK_TICKS;
        let damage = if mob.kind == MobKind::Wolf {
            mob.attack_damage()
        } else {
            CAT_BITE
        };
        self.send_to_viewers(mob, entity_event(id, ENTITY_EVENT_ATTACK));
        match (player, mob.prey) {
            (Some(pid), _) => {
                self.damage_from(pid, damage, Damage::Mob("Wolf"), Some(id));
            }
            (None, Some(prey)) => {
                let d = [target[0] - mob.pos[0], target[2] - mob.pos[2]];
                let length = d[0].hypot(d[1]).max(1e-6);
                let away = [d[0] / length, d[1] / length];
                self.bite_prey(mob, prey, damage, away);
                super::grudges::provoke(self, prey, id);
            }
            (None, None) => {}
        }
    }

    /// Bites its prey. A tamed wolf's kill counts as its owner's: it gives experience
    /// and the drops kept for players, statistics and advancements.
    fn bite_prey(&mut self, mob: &Mob, prey: i32, damage: f32, away: [f64; 2]) {
        let owner = mob.owner.filter(|_| mob.kind == MobKind::Wolf);
        if owner.is_some() {
            if let Some(m) = self.mobs.get_mut(&prey) {
                m.killed_by_player = true;
            }
        }
        let before = owner
            .and_then(|_| self.mobs.get(&prey))
            .filter(|m| m.alive())
            .map(|m| Subject::mob(prey, m));
        self.hit_mob(prey, damage, None, away, "minecraft:mob_attack");
        let Some(victim) = before.filter(|_| self.mobs.get(&prey).is_some_and(|m| !m.alive()))
        else {
            return;
        };
        let killer = owner.and_then(|uuid| self.player_with(uuid));
        if let Some(pid) = killer {
            let mut harm = self.harm("minecraft:mob_attack", None, damage, damage);
            harm.direct = Some(Subject::mob(0, mob));
            harm.source = harm.direct.clone();
            self.killed_mob(pid, victim, harm);
        }
    }

    /// A mob hit a wolf (a skeleton's arrow, a llama's spit): it turns on that mob, and
    /// so do the wild wolves around a wild one, or the owner's other standing wolves
    /// around a tamed one.
    pub(super) fn wolf_struck_by(&mut self, wolf: i32, foe: i32) {
        let Some((owner, at)) = self
            .mobs
            .get(&wolf)
            .filter(|m| m.kind == MobKind::Wolf && m.alive())
            .map(|m| (m.owner, m.pos))
        else {
            return;
        };
        let spared = self.known_mob(foe).is_none_or(|f| {
            !f.alive
                || (owner.is_some()
                    && (f.owner == owner || matches!(f.kind, MobKind::Creeper | MobKind::Ghast)))
        });
        if spared || foe == wolf {
            return;
        }
        for id in self.mobs.ids_of([MobKind::Wolf]) {
            let m = self.mobs.get_mut(&id).expect("listed");
            if m.kind == MobKind::Wolf
                && id != foe
                && m.owner == owner
                && !m.sitting
                && m.hunting.is_none()
                && distance(m.pos, at) <= PACK_RANGE
            {
                m.prey = Some(foe);
            }
        }
    }

    /// Rabbits and foxes near a wolf run from it (a fox that trusts a player does not
    /// mind tamed ones).
    fn scatter_prey(&mut self, id: i32, mob: &Mob) {
        if !(self.tick + u64::from(id.unsigned_abs())).is_multiple_of(SCATTER_EVERY) {
            return;
        }
        for id in self.mobs.ids_of([MobKind::Rabbit, MobKind::Fox]) {
            let m = self.mobs.get_mut(&id).expect("listed");
            let runs = m.kind == MobKind::Rabbit
                || (m.kind == MobKind::Fox && (m.owner.is_none() || mob.owner.is_none()));
            if runs && m.alive() && m.panic == 0 && distance(m.pos, mob.pos) <= SCATTER_RANGE {
                if (m.pos[1] - mob.pos[1]).abs() > 4.0 {
                    continue;
                }
                m.panic = SCATTER_TICKS;
                m.target = None;
                let away = [m.pos[0] - mob.pos[0], m.pos[2] - mob.pos[2]];
                m.ai.scared(away, true);
            }
        }
    }

    /// Keeps up its prey, or now and then picks the nearest one it hunts (see `hunts`).
    pub(super) fn hunt_prey(&mut self, id: i32, mob: &mut Mob) {
        let prey_valid = mob
            .prey
            .and_then(|m| self.mobs.get(&m))
            .is_some_and(|m| m.alive() && distance(m.pos, mob.pos) <= HUNT_RANGE);
        if !prey_valid {
            mob.prey = None;
        }
        let now = self.tick;
        let (rested, given_up) = pet(mob).map_or((true, None), |p| {
            let shunned = p.given_up.filter(|g| now < g.1).map(|g| g.0);
            (now >= p.hunt_after, shunned)
        });
        if mob.prey.is_none()
            && rested
            && mob.hunting.is_none()
            && mob.age >= 0
            && self.rng.below(PREY_CHANCE) == 0
        {
            mob.prey = self
                .mobs
                .near(mob.pos, PREY_RANGE)
                .filter(|(&i, m)| i != id && Some(i) != given_up && m.alive() && hunts(mob, m))
                .map(|(&i, m)| {
                    let dy = (m.pos[1] - mob.pos[1]).abs();
                    (i, distance(m.pos, mob.pos), dy)
                })
                .filter(|&(_, d, dy)| d <= PREY_RANGE && dy <= 4.0)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _, _)| i);
        }
        if mob.kind == MobKind::Wolf {
            let shown = mob.prey.is_some();
            if std::mem::replace(&mut pet_mut(mob).shown_prey, shown) != shown {
                self.send_to_viewers(mob, wolf_data(mob, id));
            }
        }
    }

    /// A wolf's own doings: standing up in water, getting wet and shaking dry, begging,
    /// showing its health, and growling or whining.
    fn wolf_moods(&mut self, id: i32, mob: &mut Mob) {
        self.scatter_prey(id, mob);
        let in_water = self.in_water(mob.pos);
        let above = BlockPos::new(
            mob.pos[0].floor() as i32,
            mob.pos[1].floor() as i32 + 1,
            mob.pos[2].floor() as i32,
        );
        let rained_on = self.raining_at(above);
        if in_water && mob.sitting {
            mob.sitting = false;
            self.send_to_viewers(mob, wolf_data(mob, id));
        }
        // Wet, then shaking it off once out of the water and the rain.
        let on_ground = mob.on_ground_now();
        let st = pet_mut(mob);
        let mut event = None;
        if in_water || rained_on {
            st.wet = true;
            if st.shake.take().is_some() {
                event = Some(ENTITY_EVENT_SHAKE_STOP);
            }
        } else if st.wet && st.shake.is_none() && on_ground {
            st.shake = Some(0);
            event = Some(ENTITY_EVENT_SHAKE);
        } else if let Some(t) = st.shake.as_mut() {
            *t += 1;
            if *t >= SHAKE_TICKS {
                st.shake = None;
                st.wet = false;
            }
        }
        if let Some(event) = event {
            self.send_to_viewers(mob, entity_event(id, event));
            if event == ENTITY_EVENT_SHAKE {
                let pitch = 0.8 + self.rng.f64() as f32 * 0.4;
                self.play_sound_at("minecraft:entity.wolf.shake", mob.pos, 0.4, pitch, None);
                super::vibrations::acted(self, id, mob.pos);
            }
        }
        // Begging while a player close by holds a bone or its food.
        let tamed = mob.owner.is_some();
        let begging = self.players.values().any(|p| {
            p.takes_part()
                && distance(p.pos, mob.pos) <= BEG_RANGE
                && (p.pos[1] - mob.pos[1]).abs() <= BEG_RANGE
                && [p.hand_slot(0), p.hand_slot(1)].iter().any(|&slot| {
                    p.inventory.slots[slot].info().is_some_and(|i| {
                        i.name == "minecraft:bone" || (tamed && meat_health(i.name).is_some())
                    })
                })
        });
        let health = mob.health;
        let st = pet_mut(mob);
        let begging_changed = st.begging != begging;
        st.begging = begging;
        let health_changed = st.sent_health != Some(health);
        st.sent_health = Some(health);
        let armor = st.armor;
        let armor_changed = st.sent_armor.replace(armor).is_some_and(|a| a != armor);
        if begging_changed {
            self.send_to_viewers(mob, bool_data(id, DATA_BEGGING, begging));
        }
        if health_changed {
            self.send_to_viewers(mob, health_data(id, health));
        }
        if armor_changed {
            self.send_to_viewers(mob, super::wolf_armor::armor_packet(id, armor));
        }
        // Angry wolves growl, hurt tamed ones whine, now and then.
        let sound = if mob.anger > 0 || mob.hunting.is_some() || mob.prey.is_some() {
            Some("minecraft:entity.wolf.growl")
        } else if tamed && mob.health < WHINE_HEALTH {
            Some("minecraft:entity.wolf.whine")
        } else {
            None
        };
        if let Some(sound) = sound.filter(|_| self.rng.below(MOOD_SOUND_CHANCE) == 0) {
            let pitch = 0.8 + self.rng.f64() as f32 * 0.4;
            self.play_sound_at(sound, mob.pos, 1.0, pitch, None);
        }
    }

    /// Puts a wolf on firm ground near its owner.
    fn teleport_wolf(&mut self, mob: &mut Mob, owner: [f64; 3]) {
        for _ in 0..10 {
            let dx = f64::from(self.rng.below(7)) - 3.0;
            let dz = f64::from(self.rng.below(7)) - 3.0;
            if dx.abs() < 2.0 && dz.abs() < 2.0 {
                continue;
            }
            for dy in [0.0, 1.0, -1.0] {
                let spot = [owner[0] + dx, owner[1] + dy, owner[2] + dz];
                if self.mob_fits(mob.kind, spot) {
                    mob.pos = spot;
                    mob.path.clear();
                    mob.target = None;
                    return;
                }
            }
        }
    }

    /// A player hurt a wolf: a wild one and the wild wolves around it turn on that player.
    pub(super) fn wolf_hurt_by(&mut self, target: i32, attacker: i32) {
        let Some(at) = self
            .mobs
            .get(&target)
            .filter(|m| m.owner.is_none())
            .map(|m| m.pos)
        else {
            return;
        };
        let ids: Vec<i32> = self
            .mobs
            .of([MobKind::Wolf])
            .filter(|(_, m)| {
                m.kind == MobKind::Wolf
                    && m.owner.is_none()
                    && m.alive()
                    && distance(m.pos, at) <= PACK_RANGE
            })
            .map(|(&i, _)| i)
            .collect();
        for wolf in ids {
            let anger = ANGER_MIN + self.rng.below(ANGER_SPREAD);
            let mut mob = self.mobs.remove(&wolf).expect("listed");
            mob.anger = anger;
            mob.hunting = Some(attacker);
            self.send_to_viewers(&mob, wolf_data(&mob, wolf));
            self.mobs.insert(wolf, mob);
        }
        self.play_sound_at("minecraft:entity.wolf.growl", at, 1.0, 1.0, None);
    }

    /// The owner fought something, or was attacked: their standing tamed wolves join in.
    pub(super) fn rally_wolves(&mut self, owner: i32, enemy: i32) {
        let Some(uuid) = self.players.get(&owner).map(|p| p.profile.uuid) else {
            return;
        };
        let Some(foe) = self.known_mob(enemy) else {
            return;
        };
        // Wolves leave the owner's own pets alone, and keep away from creepers and
        // ghasts as vanilla's do.
        if !foe.alive
            || foe.owner == Some(uuid)
            || matches!(foe.kind, MobKind::Creeper | MobKind::Ghast)
        {
            return;
        }
        for id in self.mobs.ids_of([MobKind::Wolf]) {
            let wolf = self.mobs.get_mut(&id).expect("listed");
            if id != enemy
                && wolf.kind == MobKind::Wolf
                && wolf.owner == Some(uuid)
                && !wolf.sitting
            {
                wolf.prey = Some(enemy);
            }
        }
    }
}

impl World {
    /// Stray cats turn up in villages, as vanilla's cat spawner does every minute: next
    /// to a villager near a player, while fewer than five cats live around.
    pub(super) fn tick_village_cats(&mut self) {
        const EVERY: u64 = 1200;
        const RANGE: f64 = 48.0;
        const MAX_CATS: usize = 5;
        if !self.tick.is_multiple_of(EVERY) || !crate::rules::bool("spawn_mobs") {
            return;
        }
        let players: Vec<[f64; 3]> = self
            .players
            .values()
            .filter(|p| p.takes_part())
            .map(|p| p.pos)
            .collect();
        for at in players {
            let villagers: Vec<[f64; 3]> = self
                .mobs
                .near(at, RANGE)
                .map(|(_, m)| m)
                .filter(|m| {
                    m.alive() && m.kind == MobKind::Villager && distance(m.pos, at) <= RANGE
                })
                .map(|m| m.pos)
                .collect();
            if villagers.is_empty() {
                continue;
            }
            let cats = self
                .mobs
                .near(at, RANGE)
                .map(|(_, m)| m)
                .filter(|m| m.kind == MobKind::Cat && distance(m.pos, at) <= RANGE)
                .count();
            if cats >= MAX_CATS {
                continue;
            }
            let spot = villagers[self.rng.below(villagers.len() as u32) as usize];
            if self.mob_fits(MobKind::Cat, spot) {
                let cat = Mob::new(MobKind::Cat, spot, &mut self.rng);
                self.mobs.insert(next_entity_id(), cat);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;
    use tokio::sync::mpsc;

    const OWNER: i32 = 7;
    const SLOT: usize = 36;

    fn world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-wolf-{}-{}",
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
        for cx in 0..3 {
            w.chunk(cx, 0);
        }
        let (tx, _rx): (mpsc::Sender<Frame>, _) = mpsc::channel(16);
        let profile = Profile {
            uuid: 0xB0B,
            name: "Wolfy".to_owned(),
            properties: Vec::new(),
        };
        w.players
            .insert(OWNER, Player::new(profile, tx, [8.5, -60.0, 8.5]));
        w
    }

    fn give(w: &mut World, item: &str, count: i32) {
        let item = ItemInfo::id_of(item).expect("item");
        w.players.get_mut(&OWNER).unwrap().inventory.slots[SLOT] = Stack::new(item, count);
    }

    fn wolf(w: &mut World, pos: [f64; 3]) -> i32 {
        let id = next_entity_id();
        let mob = Mob::new(MobKind::Wolf, pos, &mut w.rng);
        w.mobs.insert(id, mob);
        id
    }

    fn tame(w: &mut World, id: i32) {
        give(w, "minecraft:bone", 64);
        for _ in 0..200 {
            w.use_on_wolf(OWNER, id, SLOT, "minecraft:bone");
            if w.mobs[&id].owner.is_some() {
                return;
            }
        }
        panic!("a bone never tamed the wolf");
    }

    #[test]
    fn cats_are_tamed_with_fish_keep_their_coat_and_turn_up_in_villages() {
        let mut w = world();
        let id = next_entity_id();
        w.mobs
            .insert(id, Mob::new(MobKind::Cat, [10.5, -60.0, 8.5], &mut w.rng));
        // A bone does nothing for a cat; fish does.
        give(&mut w, "minecraft:bone", 1);
        w.use_on_wolf(OWNER, id, SLOT, "minecraft:bone");
        assert!(w.mobs[&id].owner.is_none());
        give(&mut w, "minecraft:cod", 64);
        for _ in 0..200 {
            w.use_on_wolf(OWNER, id, SLOT, "minecraft:cod");
            if w.mobs[&id].owner.is_some() {
                break;
            }
        }
        let cat = &w.mobs[&id];
        assert_eq!(cat.owner, Some(0xB0B));
        assert!(cat.sitting);
        assert_eq!(cat.max_health(), 10.0, "tamed cats keep their health");
        // Its data carries its coat (index 20) and collar (23).
        let frame = wolf_data(cat, id).into_frame();
        let mut r = levitas_protocol::Reader::new(&frame);
        r.varint().unwrap();
        r.varint().unwrap();
        r.varint().unwrap();
        assert_eq!((r.u8().unwrap(), r.varint().unwrap()), (18, 0));
        r.u8().unwrap();
        assert_eq!((r.u8().unwrap(), r.varint().unwrap()), (19, 13));
        assert!(r.bool().unwrap());
        r.uuid().unwrap();
        assert_eq!((r.u8().unwrap(), r.varint().unwrap()), (20, 21));
        assert_eq!(r.varint().unwrap(), i32::from(cat.variant));
        assert_eq!((r.u8().unwrap(), r.varint().unwrap()), (23, 1));
        // The coat survives saving.
        w.mobs.get_mut(&id).unwrap().variant = 3;
        let back = Mob::read(&w.mobs[&id].to_nbt(), &mut w.rng).unwrap();
        assert_eq!((back.variant, back.owner), (3, Some(0xB0B)));
        // A village near a player gets a stray cat now and then.
        w.mobs.clear();
        w.mobs.insert(
            next_entity_id(),
            Mob::new(MobKind::Villager, [12.5, -60.0, 8.5], &mut w.rng),
        );
        w.tick = 1200;
        w.tick_village_cats();
        assert!(w.mobs.values().any(|m| m.kind == MobKind::Cat));
    }

    #[test]
    fn dyes_and_meat_are_told_apart() {
        assert_eq!(dye_colour("minecraft:red_dye"), Some(DEFAULT_COLLAR));
        assert_eq!(dye_colour("minecraft:white_dye"), Some(0));
        assert_eq!(dye_colour("minecraft:bone"), None);
        assert_eq!(meat_health("minecraft:cooked_beef"), Some(16.0));
        assert_eq!(meat_health("minecraft:wheat"), None);
    }

    #[test]
    fn bones_tame_a_wild_wolf_which_then_sits_with_a_red_collar() {
        let mut w = world();
        let id = wolf(&mut w, [10.5, -60.0, 8.5]);
        assert_eq!(w.mobs[&id].max_health(), 8.0);
        tame(&mut w, id);
        let wolf = &w.mobs[&id];
        assert_eq!(wolf.owner, Some(0xB0B));
        assert!(wolf.sitting);
        assert_eq!((wolf.health, wolf.max_health()), (40.0, 40.0));
        assert_eq!(wolf.collar, DEFAULT_COLLAR);
        // Bones were used up while trying.
        let left = w.players[&OWNER].inventory.slots[SLOT].count;
        assert!(left < 64);
    }

    #[test]
    fn the_owner_sits_dyes_and_feeds_but_a_stranger_cannot() {
        let mut w = world();
        let id = wolf(&mut w, [10.5, -60.0, 8.5]);
        tame(&mut w, id);
        // Standing up, then sitting down again.
        w.use_on_wolf(OWNER, id, SLOT, "");
        assert!(!w.mobs[&id].sitting);
        w.use_on_wolf(OWNER, id, SLOT, "");
        assert!(w.mobs[&id].sitting);
        // Dye changes the collar and is used up.
        give(&mut w, "minecraft:blue_dye", 2);
        w.use_on_wolf(OWNER, id, SLOT, "minecraft:blue_dye");
        assert_eq!(w.mobs[&id].collar, 11);
        assert_eq!(w.players[&OWNER].inventory.slots[SLOT].count, 1);
        // Meat mends a hurt wolf.
        w.mobs.get_mut(&id).unwrap().health = 10.0;
        give(&mut w, "minecraft:cooked_beef", 2);
        w.use_on_wolf(OWNER, id, SLOT, "minecraft:cooked_beef");
        assert_eq!(w.mobs[&id].health, 26.0);
        // Somebody else's wolf stays as it is.
        w.mobs.get_mut(&id).unwrap().owner = Some(0xDEAD);
        w.use_on_wolf(OWNER, id, SLOT, "");
        assert!(w.mobs[&id].sitting);
    }

    #[test]
    fn the_wolf_data_is_laid_out_as_26_3_reads_it() {
        let mut w = world();
        let id = wolf(&mut w, [10.5, -60.0, 8.5]);
        tame(&mut w, id);
        let frame = wolf_data(&w.mobs[&id], id).into_frame();
        let mut r = levitas_protocol::Reader::new(&frame);
        r.varint().unwrap(); // length
        r.varint().unwrap(); // packet ID
        assert_eq!(r.varint().unwrap(), id);
        assert_eq!((r.u8().unwrap(), r.varint().unwrap()), (18, 0));
        assert_eq!(r.u8().unwrap(), SITTING | TAMED);
        assert_eq!((r.u8().unwrap(), r.varint().unwrap()), (19, 13));
        assert!(r.bool().unwrap());
        assert_eq!(r.uuid().unwrap(), 0xB0B);
        assert_eq!((r.u8().unwrap(), r.varint().unwrap()), (21, 1));
        assert_eq!(r.varint().unwrap(), i32::from(DEFAULT_COLLAR));
        assert_eq!((r.u8().unwrap(), r.varint().unwrap()), (22, 2));
        assert_eq!(r.varlong().unwrap(), -1);
        // The coat: pale unless the biome grows another.
        assert_eq!((r.u8().unwrap(), r.varint().unwrap()), (23, 25));
        let pale = super::super::mobs::wolf_variant_for("minecraft:plains");
        assert_eq!(r.varint().unwrap(), i32::from(pale));
        assert_eq!(r.u8().unwrap(), 0xFF);
        let woods = super::super::mobs::wolf_variant_for("minecraft:forest");
        let rusty = super::super::mobs::wolf_variant_for("minecraft:sparse_jungle");
        let striped = super::super::mobs::wolf_variant_for("minecraft:eroded_badlands");
        assert!(woods != pale && rusty != pale && striped != pale && woods != rusty);
    }

    #[test]
    fn a_standing_wolf_follows_and_a_far_one_teleports_to_its_owner() {
        let mut w = world();
        let id = wolf(&mut w, [26.5, -60.0, 8.5]);
        tame(&mut w, id);
        let mut mob = w.mobs.remove(&id).unwrap();
        mob.sitting = false;
        w.tick_wolf(id, &mut mob);
        assert!(distance(mob.pos, [8.5, -60.0, 8.5]) <= 6.0);
        // Nearer, it walks instead.
        mob.pos = [16.5, -60.0, 8.5];
        w.tick_wolf(id, &mut mob);
        assert!(mob.target.is_some());
        // A sitting wolf stays put.
        mob.pos = [26.5, -60.0, 8.5];
        mob.sitting = true;
        w.tick_wolf(id, &mut mob);
        assert_eq!(mob.pos, [26.5, -60.0, 8.5]);
    }

    #[test]
    fn tamed_wolves_join_the_owners_fights() {
        let mut w = world();
        let id = wolf(&mut w, [10.5, -60.0, 8.5]);
        tame(&mut w, id);
        w.mobs.get_mut(&id).unwrap().sitting = false;
        let zombie = next_entity_id();
        let z = Mob::new(MobKind::Zombie, [12.5, -60.0, 8.5], &mut w.rng);
        w.mobs.insert(zombie, z);
        w.hit_mob(
            zombie,
            1.0,
            Some(OWNER),
            [0.0, 0.0],
            "minecraft:player_attack",
        );
        assert_eq!(w.mobs[&id].prey, Some(zombie));
        // A sitting wolf stays out of it.
        w.mobs.get_mut(&id).unwrap().prey = None;
        w.mobs.get_mut(&id).unwrap().sitting = true;
        w.hit_mob(zombie, 1.0, Some(OWNER), [0.0, 0.0], "minecraft:magic");
        assert_eq!(w.mobs[&id].prey, None);
    }

    #[test]
    fn hitting_a_wild_wolf_angers_the_pack_but_not_a_tamed_one() {
        let mut w = world();
        let hit = wolf(&mut w, [10.5, -60.0, 8.5]);
        let packmate = wolf(&mut w, [14.5, -60.0, 8.5]);
        let far = wolf(&mut w, [40.5, -60.0, 8.5]);
        w.hit_mob(hit, 1.0, Some(OWNER), [0.0, 0.0], "minecraft:player_attack");
        for angry in [hit, packmate] {
            assert!(w.mobs[&angry].anger >= ANGER_MIN);
            assert_eq!(w.mobs[&angry].hunting, Some(OWNER));
        }
        assert_eq!(w.mobs[&far].anger, 0);
        let pet = wolf(&mut w, [10.5, -60.0, 10.5]);
        tame(&mut w, pet);
        w.hit_mob(pet, 1.0, Some(OWNER), [0.0, 0.0], "minecraft:player_attack");
        assert_eq!(w.mobs[&pet].anger, 0);
    }

    #[test]
    fn a_wild_wolf_bites_the_player_who_angered_it() {
        let mut w = world();
        let id = wolf(&mut w, [9.5, -60.0, 8.5]);
        let mut mob = w.mobs.remove(&id).unwrap();
        mob.anger = 400;
        mob.hunting = Some(OWNER);
        let before = w.players[&OWNER].health;
        w.tick_wolf(id, &mut mob);
        assert!(w.players[&OWNER].health < before);
    }

    #[test]
    fn tamed_wolves_survive_saving_and_pups_inherit_the_owner() {
        let mut w = world();
        let id = wolf(&mut w, [10.5, -60.0, 8.5]);
        tame(&mut w, id);
        w.mobs.get_mut(&id).unwrap().collar = 3;
        let nbt = w.mobs[&id].to_nbt();
        let back = Mob::read(&nbt, &mut w.rng).expect("reads");
        assert_eq!(back.owner, Some(0xB0B));
        assert!(back.sitting);
        assert_eq!(back.collar, 3);
        assert_eq!(back.health, 40.0);
        // Two loving wolves, one tamed.
        let mate = wolf(&mut w, [10.5, -60.0, 9.5]);
        for i in [id, mate] {
            let m = w.mobs.get_mut(&i).unwrap();
            m.love = 100;
            m.sitting = false;
        }
        let mut first = w.mobs.remove(&id).unwrap();
        w.tick_breeding(id, &mut first);
        w.mobs.insert(id, first);
        let pup = w
            .mobs
            .values()
            .find(|m| m.kind == MobKind::Wolf && m.age < 0)
            .expect("a pup");
        assert_eq!(pup.owner, Some(0xB0B));
    }
    fn add(w: &mut World, kind: MobKind, pos: [f64; 3]) -> i32 {
        let id = next_entity_id();
        let mob = Mob::new(kind, pos, &mut w.rng);
        w.mobs.insert(id, mob);
        id
    }

    fn turns(w: &mut World, id: i32, n: usize) {
        for _ in 0..n {
            let mut mob = w.mobs.remove(&id).unwrap();
            w.tick_wolf(id, &mut mob);
            w.mobs.insert(id, mob);
        }
    }

    #[test]
    fn wild_wolves_hunt_sheep_but_tamed_ones_only_skeletons() {
        let mut w = world();
        let wild = wolf(&mut w, [10.5, -60.0, 8.5]);
        let sheep = add(&mut w, MobKind::Sheep, [13.5, -60.0, 8.5]);
        turns(&mut w, wild, 200);
        assert_eq!(w.mobs[&wild].prey, Some(sheep));
        w.mobs.remove(&wild);
        let id = wolf(&mut w, [10.5, -60.0, 8.5]);
        tame(&mut w, id);
        w.mobs.get_mut(&id).unwrap().sitting = false;
        turns(&mut w, id, 200);
        assert_eq!(w.mobs[&id].prey, None);
        let stray = add(&mut w, MobKind::Stray, [14.5, -60.0, 8.5]);
        turns(&mut w, id, 200);
        assert_eq!(w.mobs[&id].prey, Some(stray));
        // The stray runs from it.
        let mut s = w.mobs.remove(&stray).unwrap();
        super::super::cats::list_scarers(&mut w);
        assert!(super::super::cats::keeps_away(&mut w, &mut s));
        assert!(s.target.unwrap().0[0] > 14.5);
    }

    #[test]
    fn a_wolf_gives_up_penned_sheep_and_searches_only_now_and_then() {
        let mut w = world();
        // A sheep walled in on all sides.
        for x in 14..=18 {
            for z in 6..=10 {
                if x == 14 || x == 18 || z == 6 || z == 10 {
                    for y in -60..-57 {
                        w.set_block(BlockPos::new(x, y, z), block::STONE);
                    }
                }
            }
        }
        let sheep = add(&mut w, MobKind::Sheep, [16.5, -60.0, 8.5]);
        let id = wolf(&mut w, [13.5, -60.0, 8.5]);
        w.mobs.get_mut(&id).unwrap().prey = Some(sheep);
        let mut searches = 0;
        let mut ticks = 0;
        while w.mobs[&id].prey.is_some() {
            w.tick += 1;
            turns(&mut w, id, 1);
            searches += usize::from(pet(&w.mobs[&id]).unwrap().path_wait == SEARCH_EVERY);
            ticks += 1;
            assert!(ticks <= 2 * STUCK_TICKS, "never gave up");
        }
        assert!(searches <= 12, "{searches} searches in {ticks} ticks");
        // It leaves that sheep be for a while, then tries again.
        for _ in 0..GIVEN_UP_TICKS - 1 {
            w.tick += 1;
            turns(&mut w, id, 1);
            assert_eq!(w.mobs[&id].prey, None);
        }
        for _ in 0..500 {
            w.tick += 1;
            turns(&mut w, id, 1);
            if w.mobs[&id].prey.is_some() {
                break;
            }
        }
        assert_eq!(w.mobs[&id].prey, Some(sheep));
    }

    #[test]
    fn an_angry_wolf_looks_angry_however_old_the_world() {
        let mut w = world();
        let id = wolf(&mut w, [10.5, -60.0, 8.5]);
        let anger_sent = |mob: &Mob| {
            let frame = wolf_data(mob, id).into_frame();
            let mut r = levitas_protocol::Reader::new(&frame);
            for _ in 0..3 {
                r.varint().unwrap();
            }
            r.u8().unwrap();
            r.varint().unwrap();
            r.u8().unwrap();
            r.u8().unwrap();
            r.varint().unwrap();
            assert!(!r.bool().unwrap(), "no owner");
            r.u8().unwrap();
            r.varint().unwrap();
            r.varint().unwrap();
            assert_eq!((r.u8().unwrap(), r.varint().unwrap()), (22, 2));
            r.varlong().unwrap()
        };
        let mob = w.mobs.get_mut(&id).unwrap();
        assert_eq!(anger_sent(mob), -1);
        // A world twenty years old at 20 ticks a second.
        let old = 20 * 60 * 60 * 24 * 365 * 20;
        mob.anger = 100;
        assert!(anger_sent(mob) > old);
        mob.anger = 0;
        mob.prey = Some(1);
        assert!(anger_sent(mob) > old);
    }

    #[test]
    fn a_tamed_wolfs_kill_is_its_owners() {
        let mut w = world();
        let id = wolf(&mut w, [10.5, -60.0, 8.5]);
        tame(&mut w, id);
        let zombie = add(&mut w, MobKind::Zombie, [11.5, -60.0, 8.5]);
        w.mobs.get_mut(&zombie).unwrap().health = 1.0;
        let mob = w.mobs.get_mut(&id).unwrap();
        mob.sitting = false;
        mob.prey = Some(zombie);
        turns(&mut w, id, 1);
        assert!(!w.mobs[&zombie].alive());
        assert!(w.mobs[&zombie].killed_by_player);
        let kills = w.players[&OWNER].stats.get(
            levitas_registry::stat_type::CUSTOM,
            levitas_registry::custom_stat::MOB_KILLS,
        );
        assert_eq!(kills, 1);
    }

    #[test]
    fn a_wolf_shot_by_a_skeleton_turns_on_it_with_its_pack() {
        let mut w = world();
        let hit = wolf(&mut w, [10.5, -60.0, 8.5]);
        let mate = wolf(&mut w, [12.5, -60.0, 8.5]);
        let pillager = add(&mut w, MobKind::Pillager, [20.5, -60.0, 8.5]);
        w.wolf_struck_by(hit, pillager);
        assert_eq!(w.mobs[&hit].prey, Some(pillager));
        assert_eq!(w.mobs[&mate].prey, Some(pillager));
    }

    #[test]
    fn a_wet_wolf_shakes_dry_and_a_sitting_one_gets_up_in_water() {
        let mut w = world();
        let id = wolf(&mut w, [10.5, -60.0, 8.5]);
        tame(&mut w, id);
        let water = BlockInfo::by_name("minecraft:water").unwrap().default_state;
        let pool = BlockPos::new(10, -60, 8);
        w.set_block(pool, water);
        turns(&mut w, id, 1);
        assert!(!w.mobs[&id].sitting);
        assert!(pet(&w.mobs[&id]).unwrap().wet);
        w.set_block(pool, block::AIR);
        let mob = w.mobs.get_mut(&id).unwrap();
        mob.pos = [10.5, -60.0, 8.5];
        for _ in 0..5 {
            let mut mob = w.mobs.remove(&id).unwrap();
            w.step(&mut mob);
            w.mobs.insert(id, mob);
        }
        turns(&mut w, id, 1);
        assert!(pet(&w.mobs[&id]).unwrap().shake.is_some());
        turns(&mut w, id, SHAKE_TICKS as usize);
        let st = pet(&w.mobs[&id]).unwrap();
        assert!(!st.wet && st.shake.is_none());
    }

    #[test]
    fn wolves_beg_for_bones_and_scatter_rabbits() {
        let mut w = world();
        let id = wolf(&mut w, [10.5, -60.0, 8.5]);
        turns(&mut w, id, 1);
        assert!(!pet(&w.mobs[&id]).unwrap().begging);
        give(&mut w, "minecraft:bone", 1);
        turns(&mut w, id, 1);
        assert!(pet(&w.mobs[&id]).unwrap().begging);
        let rabbit = add(&mut w, MobKind::Rabbit, [13.5, -60.0, 8.5]);
        w.tick = 10 - u64::from(id.unsigned_abs() % 10);
        turns(&mut w, id, 1);
        assert!(w.mobs[&rabbit].panic > 0);
    }

    #[test]
    fn pups_mix_their_parents_collars() {
        let mut rng = Rng::new(1);
        assert_eq!(mixed_collar(&mut rng, 14, 4), 1);
        assert_eq!(mixed_collar(&mut rng, 0, 11), 3);
        for _ in 0..20 {
            assert!([12, 15].contains(&mixed_collar(&mut rng, 12, 15)));
        }
    }
}
