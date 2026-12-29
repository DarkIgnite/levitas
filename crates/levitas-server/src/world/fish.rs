//! Fish and squid: schools, pufferfish puffing up, ink clouds, tropical fish patterns,
//! and what a bucket keeps of the mob it holds.
//!
//! Behaviour follows the Minecraft Wiki (Cod, Salmon, Tropical Fish, Pufferfish, Squid,
//! Glow Squid, Bucket of Aquatic Mob):
//! - Cod, salmon and tropical fish swim in schools: a fish on its own joins one of its
//!   kind close by (at most 9 cod, 7 salmon or 7 tropical fish to a school) and follows
//!   its leader about. Salmon now and then leave their school.
//! - A tropical fish's look is packed in its `Variant`: shape in the lowest byte, the
//!   shape's pattern in the next, then base colour and pattern colour. Nine schools in
//!   ten are one of the 22 common kinds, the rest any shape, pattern and colours; fish
//!   of one wild school look alike, while those from spawn eggs, commands and creative
//!   buckets each roll their own.
//! - Salmon come small, medium or large (weights 30, 50 and 15), half, one and one and a
//!   half times the medium size; saved as vanilla's `type`.
//! - A pufferfish puffs up when a survival player or a mob outside the entity type tag
//!   `#minecraft:not_scary_for_pufferfish` comes within 2 blocks: half puffed first,
//!   fully puffed if the threat
//!   stays, and it lets the air out slowly once it is gone. Touching a puffed one stings:
//!   2 damage and 3 seconds of Poison half puffed, 3 damage and 6 seconds fully puffed
//!   (on Normal; players take none on Peaceful). Saved as vanilla's `PuffState`.
//! - A squid hurt in water squirts a cloud of ink and darts away from what hurt it; a
//!   glow squid also goes dark for 5 seconds.
//! - A water bucket keeps the mob's health (and age, for axolotls and tadpoles) in its
//!   `minecraft:bucket_entity_data`, its name as the bucket's name, and its looks
//!   (`axolotl/variant`, `salmon/size`, `tropical_fish/pattern`, `.../base_color`, `.../pattern_color`);
//!   emptying the bucket lets that mob out again.

use levitas_nbt::Compound;
use levitas_registry::{mob_effect, Effect};

use super::mobs::{Mob, MobKind};
use super::survival::Damage;
use super::*;
use crate::buckets;
use crate::rules::Difficulty;

// Fish fields start at 16 (Mob ends at 15): whether it came from a bucket, then the
// pufferfish's puff state, the salmon's size or the tropical fish's variant. Squid are Ageable Mobs, so a
// glow squid's dark ticks come at 18.
const DATA_PUFF_STATE: u8 = 17;
const DATA_TROPICAL_VARIANT: u8 = 17;
const DATA_SALMON_SIZE: u8 = 17;
const DATA_DARK_TICKS: u8 = 18;
const SERIALIZER_VARINT: i32 = 1;

/// The 22 common tropical fish (clownfish, triggerfish, ... red lipped blenny).
const COMMON_TROPICAL: [i32; 22] = [
    65536, 459008, 917504, 918273, 918529, 16778497, 50660352, 50726144, 67108865, 67110144,
    67371009, 67699456, 67764993, 101253888, 117441025, 117441793, 117506305, 117899265, 118161664,
    185008129, 234882305, 235340288,
];

/// A medium salmon, in `buckets::SALMON_SIZES`.
const MEDIUM: u8 = 1;

/// Tags a bucket keeps besides health and age, for every mob that fits in one; the last
/// for axolotls and tadpoles only. Levitas keeps them as they were saved.
const BUCKET_FLAGS: [&str; 6] = [
    "NoAI",
    "Silent",
    "NoGravity",
    "Glowing",
    "Invulnerable",
    "AgeLocked",
];

/// How close a threat comes before a pufferfish puffs up.
const PUFF_RANGE: f64 = 2.0;
/// Ticks a threat stays before a half puffed pufferfish puffs up fully.
const FULL_PUFF_AFTER: u32 = 40;
/// How often a pufferfish looks for mobs close by (each on its own ticks).
const LOOK_EVERY: u64 = 5;
/// Ticks without a threat before a pufferfish lets out some air.
const DEFLATE_AFTER: u32 = 60;
/// Ticks between two stings of one pufferfish.
const STING_COOLDOWN: u32 = 10;
/// Ticks a hurt glow squid stays dark.
const DARK_TICKS: i32 = 100;
/// How far a squid darts away from what hurt it.
const DART: f64 = 6.0;
/// How far a lone fish looks for a school, and how often.
const SCHOOL_SEARCH: f64 = 8.0;
const SCHOOL_SEARCH_EVERY: u64 = 20;
/// A school's fish keep this close to their leader; further than `SCHOOL_LOST` the
/// school breaks up.
const SCHOOL_CLOSE: f64 = 2.5;
const SCHOOL_LOST: f64 = 16.0;
/// One salmon in this many leaves its school each tick.
const SALMON_STRAY: u32 = 2400;

/// A fish's or squid's own state, kept in `Mob::kin`.
#[derive(Clone, Copy, Default)]
struct Water {
    /// Its look is settled (a tropical fish or salmon from a spawn egg or command rolls one on its
    /// first turn).
    settled: bool,
    /// A tropical fish's packed variant.
    pattern: i32,
    /// A salmon's size, in `buckets::SALMON_SIZES` (medium until it is rolled).
    salmon: Option<u8>,
    /// A pufferfish's puff state (0 to 2), whether a threat is there (and whether one
    /// is a mob, as of the last look), ticks since that or its puff state changed, and
    /// ticks until it can sting again.
    puff: u8,
    threat: bool,
    mob_near: bool,
    puff_ticks: u32,
    sting_cooldown: u32,
    /// A glow squid's dark ticks left.
    dark: i32,
}

fn state(mob: &mut Mob) -> &mut Water {
    if !mob.kin.as_ref().is_some_and(|k| k.is::<Water>()) {
        mob.kin = Some(Box::new(Water::default()));
    }
    mob.kin
        .as_mut()
        .and_then(|k| k.downcast_mut::<Water>())
        .expect("just set")
}

fn read_state(mob: &Mob) -> Water {
    mob.kin
        .as_ref()
        .and_then(|k| k.downcast_ref::<Water>())
        .copied()
        .unwrap_or_default()
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

/// The mobs this module looks after.
pub fn is_fish(kind: MobKind) -> bool {
    matches!(
        kind,
        MobKind::Cod
            | MobKind::Salmon
            | MobKind::TropicalFish
            | MobKind::Pufferfish
            | MobKind::Squid
            | MobKind::GlowSquid
    )
}

fn schools(kind: MobKind) -> Option<usize> {
    match kind {
        MobKind::Cod => Some(9),
        MobKind::Salmon | MobKind::TropicalFish => Some(7),
        _ => None,
    }
}

/// A new tropical fish's look: one of the common kinds nine times in ten.
pub fn roll_pattern(rng: &mut Rng) -> i32 {
    if rng.below(10) < 9 {
        return COMMON_TROPICAL[rng.below(COMMON_TROPICAL.len() as u32) as usize];
    }
    let shape = rng.below(2) as i32;
    let pattern = rng.below(6) as i32;
    let base = rng.below(16) as i32;
    let color = rng.below(16) as i32;
    shape | (pattern << 8) | (base << 16) | (color << 24)
}

/// A packed tropical fish variant as its pattern name and two dye colours.
fn unpack(variant: i32) -> (&'static str, &'static str, &'static str) {
    let shape = (variant & 0xFF).clamp(0, 1) as usize;
    let pattern = ((variant >> 8) & 0xFF).clamp(0, 5) as usize;
    let base = ((variant >> 16) & 0xF) as usize;
    let color = ((variant >> 24) & 0xF) as usize;
    (
        buckets::TROPICAL_PATTERNS[shape * 6 + pattern],
        crate::banners::COLORS[base],
        crate::banners::COLORS[color],
    )
}

fn pack(pattern: &str, base: &str, color: &str) -> Option<i32> {
    let index = buckets::TROPICAL_PATTERNS
        .iter()
        .position(|&p| p == pattern)? as i32;
    let base = i32::from(crate::banners::color_index(base)?);
    let color = i32::from(crate::banners::color_index(color)?);
    Some((index / 6) | ((index % 6) << 8) | (base << 16) | (color << 24))
}

/// A new salmon's size.
fn roll_salmon(rng: &mut Rng) -> u8 {
    match rng.below(95) {
        0..=29 => 0,
        30..=79 => MEDIUM,
        _ => 2,
    }
}

/// The size of a salmon or pufferfish, which depends on its state (`None` for others).
pub fn size(mob: &Mob) -> Option<(f64, f64)> {
    let scale = match mob.kind {
        MobKind::Salmon => match read_state(mob).salmon.unwrap_or(MEDIUM) {
            0 => 0.5,
            1 => 1.0,
            _ => 1.5,
        },
        MobKind::Pufferfish => match read_state(mob).puff {
            0 => 0.5,
            1 => 0.7,
            _ => 1.0,
        },
        _ => return None,
    };
    let (width, height) = mob.kind.size();
    Some((width * scale, height * scale))
}

fn data(id: i32, index: u8, value: i32) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(index)
        .varint(SERIALIZER_VARINT)
        .varint(value)
        .u8(0xFF)
}

/// Gives a new fish its look; one of a wild `school` takes its neighbours'.
fn settle(w: &mut World, mob: &mut Mob, school: bool) {
    if mob.kind == MobKind::TropicalFish {
        let near = school
            .then(|| {
                w.mobs
                    .values()
                    .filter(|m| m.kind == MobKind::TropicalFish && distance(m.pos, mob.pos) < 6.0)
                    .map(read_state)
                    .find(|s| s.settled)
            })
            .flatten();
        let pattern = match near {
            Some(s) => s.pattern,
            None => roll_pattern(&mut w.rng),
        };
        state(mob).pattern = pattern;
    }
    if mob.kind == MobKind::Salmon {
        state(mob).salmon = Some(roll_salmon(&mut w.rng));
    }
    state(mob).settled = true;
}

pub(super) fn spawned(w: &mut World, mob: &mut Mob, _biome: &str) {
    settle(w, mob, true);
}

pub(super) fn tick(w: &mut World, id: i32, mob: &mut Mob) -> bool {
    if !read_state(mob).settled {
        settle(w, mob, false);
        for packet in spawn_extras(id, mob) {
            w.send_to_viewers(mob, packet);
        }
    }
    match mob.kind {
        MobKind::Pufferfish => puff(w, id, mob),
        MobKind::GlowSquid => {
            let s = state(mob);
            if s.dark > 0 {
                s.dark -= 1;
            }
        }
        _ => {}
    }
    if let Some(max) = schools(mob.kind) {
        school(w, id, mob, max);
    }
    false
}

/// Whether a pufferfish puffs up at (and stings) this kind of mob.
fn threatens(kind: MobKind) -> bool {
    static CALM: std::sync::OnceLock<&'static [i64]> = std::sync::OnceLock::new();
    let calm = CALM.get_or_init(|| {
        levitas_registry::TagRegistry::get("minecraft:entity_type")
            .map_or(&[], |t| t.members("minecraft:not_scary_for_pufferfish"))
    });
    !calm.contains(&i64::from(kind.entity_type()))
}

fn puff(w: &mut World, id: i32, mob: &mut Mob) {
    let reach = PUFF_RANGE + mob.size().0 / 2.0;
    let player_near = w
        .players
        .values()
        .any(|p| p.alive && p.survival() && distance(p.pos, mob.pos) <= reach);
    let look = (w.tick + id as u64).is_multiple_of(LOOK_EVERY);
    let mob_near = if look {
        w.mobs
            .values()
            .any(|m| distance(m.pos, mob.pos) <= reach && m.alive() && threatens(m.kind))
    } else {
        read_state(mob).mob_near
    };
    let threat = player_near || mob_near;
    let s = state(mob);
    s.mob_near = mob_near;
    s.sting_cooldown = s.sting_cooldown.saturating_sub(1);
    if s.threat != threat {
        s.threat = threat;
        s.puff_ticks = 0;
    }
    let before = s.puff;
    if threat {
        if s.puff == 0 {
            s.puff = 1;
            s.puff_ticks = 0;
        } else if s.puff == 1 {
            s.puff_ticks += 1;
            if s.puff_ticks >= FULL_PUFF_AFTER {
                s.puff = 2;
            }
        }
    } else if s.puff > 0 {
        s.puff_ticks += 1;
        if s.puff_ticks >= DEFLATE_AFTER {
            s.puff -= 1;
            s.puff_ticks = 0;
        }
    }
    let now = s.puff;
    if now != before {
        let sound = if now > before {
            "minecraft:entity.puffer_fish.blow_up"
        } else {
            "minecraft:entity.puffer_fish.blow_out"
        };
        w.play_sound_at(sound, mob.pos, 1.0, 1.0, None);
        w.send_to_viewers(mob, data(id, DATA_PUFF_STATE, i32::from(now)));
    }
    if now > 0 && threat && state(mob).sting_cooldown == 0 && sting(w, mob, now, mob_near) {
        state(mob).sting_cooldown = STING_COOLDOWN;
    }
}

/// A puffed pufferfish stings what touches it, mobs only if some are near. Returns
/// whether it stung anything.
fn sting(w: &mut World, mob: &Mob, puff: u8, mob_near: bool) -> bool {
    let half = mob.size().0 / 2.0;
    let touches = |pos: [f64; 3], width: f64, height: f64| {
        (pos[0] - mob.pos[0]).abs() < half + width / 2.0
            && (pos[2] - mob.pos[2]).abs() < half + width / 2.0
            && pos[1] < mob.pos[1] + half * 2.0
            && mob.pos[1] < pos[1] + height
    };
    let poison = Effect {
        id: mob_effect::POISON,
        duration: 60 * i32::from(puff),
        amplifier: 0,
    };
    let difficulty = crate::rules::difficulty();
    let mut stung = false;
    if difficulty != Difficulty::Peaceful {
        // The fish is out of `World::mobs` on its turn, so the difficulty is applied here.
        let damage = match (puff, difficulty) {
            (1, Difficulty::Hard) => 3.0,
            (1, _) => 2.0,
            (_, Difficulty::Easy) => 2.5,
            (_, Difficulty::Hard) => 4.5,
            _ => 3.0,
        };
        // Players are stung from a little further than mobs.
        let victims: Vec<i32> = w
            .players
            .iter()
            .filter(|(_, p)| p.alive && p.survival() && touches(p.pos, 0.6 + 0.4, 1.8))
            .map(|(&pid, _)| pid)
            .collect();
        for pid in victims {
            if w.damage_from(pid, damage, Damage::Mob("Pufferfish"), None) {
                w.add_effect(pid, poison);
            }
            stung = true;
        }
    }
    let mobs: Vec<i32> = mob_near
        .then(|| w.mobs.iter())
        .into_iter()
        .flatten()
        .filter(|(_, m)| {
            let (width, height) = m.size();
            m.alive() && threatens(m.kind) && touches(m.pos, width, height)
        })
        .map(|(&mid, _)| mid)
        .collect();
    for mid in mobs {
        let damage = if puff == 1 { 2.0 } else { 3.0 };
        w.hit_mob(mid, damage, None, [0.0, 0.0], "minecraft:mob_attack");
        w.add_mob_effect(mid, poison);
        stung = true;
    }
    if stung {
        w.play_sound_at(
            "minecraft:entity.puffer_fish.sting",
            mob.pos,
            1.0,
            1.0,
            None,
        );
    }
    stung
}

/// A fish keeps to its school, or looks for one.
fn school(w: &mut World, id: i32, mob: &mut Mob, max: usize) {
    if let Some(leader) = mob.leader {
        let lead = w
            .mobs
            .get(&leader)
            .filter(|l| l.alive() && l.kind == mob.kind && l.leader.is_none())
            .map(|l| (l.pos, l.fly_goal))
            .filter(|&(pos, _)| distance(pos, mob.pos) < SCHOOL_LOST);
        let strays = mob.kind == MobKind::Salmon && w.rng.below(SALMON_STRAY) == 0;
        let Some((pos, goal)) = lead.filter(|_| !strays) else {
            mob.leader = None;
            return;
        };
        // Each fish keeps its own place in the school.
        let angle = f64::from(id.rem_euclid(360)) * std::f64::consts::PI / 180.0;
        let offset = [angle.cos() * 1.2, 0.0, angle.sin() * 1.2];
        let base = if distance(pos, mob.pos) > SCHOOL_CLOSE {
            pos
        } else {
            goal.unwrap_or(pos)
        };
        let target = [base[0] + offset[0], base[1], base[2] + offset[2]];
        mob.fly_goal = Some(if w.in_water(target) { target } else { pos });
        return;
    }
    if !(w.tick + id as u64).is_multiple_of(SCHOOL_SEARCH_EVERY) {
        return;
    }
    // A fish others follow leads, and does not join another school.
    let followers =
        |w: &World, lead: i32| w.mobs.values().filter(|m| m.leader == Some(lead)).count();
    if followers(w, id) > 0 {
        return;
    }
    let candidate = w
        .mobs
        .iter()
        .filter(|(_, m)| {
            m.alive()
                && m.kind == mob.kind
                && m.leader.is_none()
                && distance(m.pos, mob.pos) <= SCHOOL_SEARCH
        })
        .min_by(|a, b| distance(a.1.pos, mob.pos).total_cmp(&distance(b.1.pos, mob.pos)))
        .map(|(&lead, _)| lead);
    if let Some(lead) = candidate.filter(|&l| 1 + followers(w, l) < max) {
        mob.leader = Some(lead);
    }
}

/// A squid hurt in water squirts ink and darts away; a glow squid goes dark.
pub(super) fn hurt(w: &mut World, id: i32, mob: &mut Mob, attacker: Option<i32>) {
    if !matches!(mob.kind, MobKind::Squid | MobKind::GlowSquid) || !w.in_water(mob.pos) {
        return;
    }
    let glow = mob.kind == MobKind::GlowSquid;
    let (particle, sound) = if glow {
        (
            levitas_registry::particle::GLOW_SQUID_INK,
            "minecraft:entity.glow_squid.squirt",
        )
    } else {
        (
            levitas_registry::particle::SQUID_INK,
            "minecraft:entity.squid.squirt",
        )
    };
    let at = [mob.pos[0], mob.pos[1] + 0.5, mob.pos[2]];
    let ink = Writer::packet(clientbound::LEVEL_PARTICLES)
        .varint(particle)
        .bool(false) // override limiter
        .bool(false) // always show
        .f64(at[0])
        .f64(at[1])
        .f64(at[2])
        .f32(0.4)
        .f32(0.4)
        .f32(0.4) // spread
        .f32(0.1)
        .f32(0.1)
        .f32(0.1) // speed
        .varint(30)
        .varint(0);
    w.send_to_viewers(mob, ink);
    w.play_sound_at(sound, mob.pos, 1.0, 1.0, None);
    // Away from what hurt it, rising a little.
    let from = attacker
        .and_then(|a| w.players.get(&a).map(|p| p.pos))
        .unwrap_or([
            mob.pos[0] + w.rng.f64() - 0.5,
            mob.pos[1],
            mob.pos[2] + w.rng.f64() - 0.5,
        ]);
    let away = [mob.pos[0] - from[0], mob.pos[2] - from[2]];
    let length = away[0].hypot(away[1]).max(1e-3);
    let goal = [
        mob.pos[0] + away[0] / length * DART,
        mob.pos[1] + 0.5,
        mob.pos[2] + away[1] / length * DART,
    ];
    mob.fly_goal = Some(if w.in_water(goal) {
        goal
    } else {
        [mob.pos[0], mob.pos[1] + 0.5, mob.pos[2]]
    });
    mob.panic = 40;
    if glow {
        state(mob).dark = DARK_TICKS;
        w.send_to_viewers(mob, data(id, DATA_DARK_TICKS, DARK_TICKS));
    }
}

pub(super) fn spawn_extras(id: i32, mob: &Mob) -> Vec<Writer> {
    let s = read_state(mob);
    match mob.kind {
        MobKind::TropicalFish if s.settled => vec![data(id, DATA_TROPICAL_VARIANT, s.pattern)],
        MobKind::Salmon if s.settled => vec![data(
            id,
            DATA_SALMON_SIZE,
            i32::from(s.salmon.unwrap_or(MEDIUM)),
        )],
        MobKind::Pufferfish if s.puff > 0 => vec![data(id, DATA_PUFF_STATE, i32::from(s.puff))],
        MobKind::GlowSquid if s.dark > 0 => vec![data(id, DATA_DARK_TICKS, s.dark)],
        _ => Vec::new(),
    }
}

pub(super) fn write_nbt(mob: &Mob, nbt: &mut Compound) {
    let s = read_state(mob);
    match mob.kind {
        MobKind::TropicalFish if s.settled => nbt.insert("Variant", s.pattern),
        MobKind::Salmon => {
            let size = usize::from(s.salmon.unwrap_or(MEDIUM));
            nbt.insert("type", buckets::SALMON_SIZES[size.min(2)]);
        }
        MobKind::Pufferfish => nbt.insert("PuffState", i32::from(s.puff)),
        MobKind::GlowSquid => nbt.insert("DarkTicksRemaining", s.dark.max(0)),
        _ => {}
    }
}

pub(super) fn read_nbt(mob: &mut Mob, nbt: &Compound) {
    let kind = mob.kind;
    let s = state(mob);
    s.settled = true;
    match kind {
        // Those saved before sizes were kept are medium.
        MobKind::Salmon => s.salmon = Some(nbt.str("type").and_then(salmon_id).unwrap_or(MEDIUM)),
        MobKind::TropicalFish => s.pattern = nbt.int("Variant").unwrap_or(0) as i32,
        MobKind::Pufferfish => s.puff = nbt.int("PuffState").unwrap_or(0).clamp(0, 2) as u8,
        MobKind::GlowSquid => s.dark = nbt.int("DarkTicksRemaining").unwrap_or(0).max(0) as i32,
        _ => {}
    }
}

fn salmon_id(name: &str) -> Option<u8> {
    buckets::SALMON_SIZES
        .iter()
        .position(|&n| n == name)
        .map(|i| i as u8)
}

/// Whether a bucket keeps `flag` for this kind of mob.
fn keeps_flag(kind: MobKind, flag: &str) -> bool {
    flag != "AgeLocked" || matches!(kind, MobKind::Axolotl | MobKind::Tadpole)
}

/// The components a bucket keeps of the mob scooped into it.
pub fn bucket_components(mob: &Mob) -> Compound {
    let mut data = Compound::new().with("Health", mob.health);
    match mob.kind {
        MobKind::Axolotl => data.insert("Age", mob.age),
        // Vanilla counts a tadpole's age up from 0 to 24000.
        MobKind::Tadpole => data.insert("Age", (mob.age + 24_000).max(0)),
        _ => {}
    }
    if let Some(kept) = &mob.kept {
        for flag in BUCKET_FLAGS {
            if let Some(tag) = kept.get(flag).filter(|_| keeps_flag(mob.kind, flag)) {
                data.insert(flag, tag.clone());
            }
        }
    }
    let mut c = Compound::new().with(buckets::ENTITY_DATA, data);
    match mob.kind {
        MobKind::Axolotl => {
            let name = buckets::AXOLOTL_VARIANTS
                .get(usize::from(mob.variant))
                .copied()
                .unwrap_or("lucy");
            c.insert(buckets::AXOLOTL_VARIANT, name);
        }
        MobKind::Salmon => {
            let size = usize::from(read_state(mob).salmon.unwrap_or(MEDIUM));
            c.insert(buckets::SALMON_SIZE, buckets::SALMON_SIZES[size.min(2)]);
        }
        MobKind::TropicalFish if read_state(mob).settled => {
            let (pattern, base, color) = unpack(read_state(mob).pattern);
            c.insert(buckets::TROPICAL_PATTERN, pattern);
            c.insert(buckets::TROPICAL_BASE_COLOR, base);
            c.insert(buckets::TROPICAL_PATTERN_COLOR, color);
        }
        _ => {}
    }
    c
}

/// A mob let out of a bucket takes back what the bucket kept.
pub fn from_bucket(mob: &mut Mob, c: &Compound) {
    if let Some(data) = c.compound(buckets::ENTITY_DATA) {
        if let Some(health) = data.float("Health") {
            mob.health = (health as f32).clamp(0.5, mob.max_health());
        }
        if let Some(age) = data.int("Age") {
            match mob.kind {
                MobKind::Axolotl => mob.age = age as i32,
                MobKind::Tadpole => mob.age = (age.clamp(0, 23_999) as i32 - 24_000).min(-1),
                _ => {}
            }
        }
        let mut flags = Compound::new();
        for flag in BUCKET_FLAGS {
            if let Some(tag) = data.get(flag).filter(|_| keeps_flag(mob.kind, flag)) {
                flags.insert(flag, tag.clone());
            }
        }
        if !flags.is_empty() {
            mob.kept = Some(Box::new(flags));
        }
    }
    match mob.kind {
        // A bucket without a size (from the creative inventory) holds a random one.
        MobKind::Salmon => {
            if let Some(size) = c.str(buckets::SALMON_SIZE).and_then(salmon_id) {
                let s = state(mob);
                s.salmon = Some(size);
                s.settled = true;
            }
        }
        MobKind::Axolotl => {
            if let Some(i) = c.str(buckets::AXOLOTL_VARIANT).and_then(|v| {
                let v = v.strip_prefix("minecraft:").unwrap_or(v);
                buckets::AXOLOTL_VARIANTS.iter().position(|&n| n == v)
            }) {
                mob.variant = i as u8;
            }
        }
        MobKind::TropicalFish => {
            let packed = pack(
                c.str(buckets::TROPICAL_PATTERN).unwrap_or("kob"),
                c.str(buckets::TROPICAL_BASE_COLOR).unwrap_or("white"),
                c.str(buckets::TROPICAL_PATTERN_COLOR).unwrap_or("white"),
            );
            // A bucket without a look (from the creative inventory) holds a random fish.
            if c.get(buckets::TROPICAL_PATTERN).is_some() {
                let s = state(mob);
                s.pattern = packed.unwrap_or(0);
                s.settled = true;
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    fn world_with_player() -> (World, i32) {
        let dir = std::env::temp_dir().join(format!(
            "levitas-fish-{}-{}",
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
        let profile = Profile {
            name: "Alice".to_owned(),
            uuid: 11,
            properties: Vec::new(),
        };
        w.players
            .insert(alice, Player::new(profile, out, [40.5, -60.0, 40.5]));
        (w, alice)
    }

    /// Fills a box of the flat world with water.
    fn pool(w: &mut World, from: BlockPos, to: BlockPos) {
        let water = BlockInfo::by_name("minecraft:water").unwrap().default_state;
        for x in from.x..=to.x {
            for y in from.y..=to.y {
                for z in from.z..=to.z {
                    w.set_block(BlockPos::new(x, y, z), water);
                }
            }
        }
    }

    #[test]
    fn tropical_patterns_pack_and_unpack() {
        for &v in &COMMON_TROPICAL {
            let (p, b, c) = unpack(v);
            assert_eq!(pack(p, b, c), Some(v), "{p} {b} {c}");
        }
        assert_eq!(unpack(65536), ("kob", "orange", "white"), "clownfish");
        let mut rng = Rng::new(1);
        for _ in 0..200 {
            let v = roll_pattern(&mut rng);
            let (p, b, c) = unpack(v);
            assert_eq!(pack(p, b, c), Some(v));
        }
    }

    #[test]
    fn pufferfish_puff_up_sting_and_deflate() {
        let (mut w, alice) = world_with_player();
        let mut fish = Mob::new(MobKind::Pufferfish, [40.5, -60.0, 41.0], &mut w.rng);
        let before = w.players[&alice].health;
        tick(&mut w, 1, &mut fish);
        assert_eq!(read_state(&fish).puff, 1, "half puffed");
        for _ in 0..FULL_PUFF_AFTER + 1 {
            tick(&mut w, 1, &mut fish);
        }
        assert_eq!(read_state(&fish).puff, 2, "fully puffed");
        // Touching it stings and poisons.
        w.players.get_mut(&alice).unwrap().pos = [40.5, -60.0, 40.9];
        state(&mut fish).sting_cooldown = 0;
        tick(&mut w, 1, &mut fish);
        assert!(w.players[&alice].health < before, "stung");
        assert!(w.players[&alice].effect(mob_effect::POISON).is_some());
        // Gone, it lets the air out.
        w.players.get_mut(&alice).unwrap().pos = [60.5, -60.0, 60.5];
        for _ in 0..DEFLATE_AFTER * 2 + 2 {
            tick(&mut w, 1, &mut fish);
        }
        assert_eq!(read_state(&fish).puff, 0);
        let mut nbt = Compound::new();
        write_nbt(&fish, &mut nbt);
        assert_eq!(nbt.int("PuffState"), Some(0));
    }

    #[test]
    fn pufferfish_stay_puffed_after_the_threat_leaves() {
        let (mut w, alice) = world_with_player();
        let near = w.players[&alice].pos;
        let far = [60.5, -60.0, 60.5];
        let mut fish = Mob::new(MobKind::Pufferfish, [40.5, -60.0, 42.0], &mut w.rng);
        let wait = |w: &mut World, fish: &mut Mob, at: [f64; 3], ticks: u32| {
            w.players.get_mut(&alice).unwrap().pos = at;
            for _ in 0..ticks {
                tick(w, 1, fish);
            }
            read_state(fish).puff
        };
        assert_eq!(wait(&mut w, &mut fish, near, 45), 2);
        assert_eq!(wait(&mut w, &mut fish, far, DEFLATE_AFTER - 1), 2);
        assert_eq!(wait(&mut w, &mut fish, far, 1), 1);
        // A threat that comes back has to stay the whole time again.
        assert_eq!(wait(&mut w, &mut fish, far, DEFLATE_AFTER - 1), 1);
        assert_eq!(wait(&mut w, &mut fish, near, FULL_PUFF_AFTER - 1), 1);
        assert_eq!(wait(&mut w, &mut fish, near, 1), 2);
    }

    #[test]
    fn pufferfish_fear_what_the_tag_does_not_list() {
        for kind in [
            MobKind::Turtle,
            MobKind::SulfurCube,
            MobKind::Cod,
            MobKind::Pufferfish,
            MobKind::Squid,
            MobKind::Tadpole,
            MobKind::Guardian,
        ] {
            assert!(!threatens(kind), "{}", kind.name());
        }
        for kind in [MobKind::Axolotl, MobKind::Drowned, MobKind::Cow] {
            assert!(threatens(kind), "{}", kind.name());
        }
        let (mut w, _) = world_with_player();
        let mut fish = Mob::new(MobKind::Pufferfish, [8.5, -60.0, 8.5], &mut w.rng);
        let turtle = Mob::new(MobKind::Turtle, [8.5, -60.0, 9.0], &mut w.rng);
        w.mobs.insert(500, turtle);
        for _ in 0..10 {
            w.tick += 1;
            tick(&mut w, 1, &mut fish);
        }
        assert_eq!(read_state(&fish).puff, 0);
        let cow = Mob::new(MobKind::Cow, [8.5, -60.0, 9.0], &mut w.rng);
        let health = cow.health;
        w.mobs.insert(501, cow);
        for _ in 0..10 {
            w.tick += 1;
            tick(&mut w, 1, &mut fish);
        }
        assert_eq!(read_state(&fish).puff, 1);
        assert!(w.mobs[&501].health < health, "the cow is stung");
        assert!(w.mobs[&500].effects.is_empty(), "the turtle is not");
    }

    #[test]
    fn only_wild_schools_share_a_look() {
        let (mut w, _) = world_with_player();
        let mut first = Mob::new(MobKind::TropicalFish, [8.5, -60.0, 8.5], &mut w.rng);
        spawned(&mut w, &mut first, "minecraft:warm_ocean");
        let look = read_state(&first).pattern;
        w.mobs.insert(500, first);
        let mut other_looks = 0;
        for _ in 0..50 {
            let mut wild = Mob::new(MobKind::TropicalFish, [8.5, -60.0, 9.5], &mut w.rng);
            spawned(&mut w, &mut wild, "minecraft:warm_ocean");
            assert_eq!(read_state(&wild).pattern, look);
            // From a spawn egg, a command or a creative bucket.
            let mut egg = Mob::new(MobKind::TropicalFish, [8.5, -60.0, 9.5], &mut w.rng);
            tick(&mut w, 1, &mut egg);
            other_looks += u32::from(read_state(&egg).pattern != look);
        }
        assert!(other_looks > 25, "{other_looks}");
    }

    #[test]
    fn a_fish_from_a_bucket_stays_one_when_loaded() {
        let (mut w, _) = world_with_player();
        let mut nbt = Mob::new(MobKind::Cod, [3.5, -60.0, 3.5], &mut w.rng).to_nbt();
        assert_eq!(nbt.int("FromBucket"), Some(0));
        assert!(nbt.get("PersistenceRequired").is_none());
        nbt.insert("FromBucket", true);
        let cod = Mob::read(&nbt, &mut w.rng).unwrap();
        assert!(cod.persistent);
        assert_eq!(cod.to_nbt().int("FromBucket"), Some(1));
    }

    #[test]
    fn fish_form_schools_and_follow_the_leader() {
        let (mut w, _) = world_with_player();
        pool(&mut w, BlockPos::new(0, -60, 0), BlockPos::new(15, -57, 15));
        let leader = next_entity_id();
        w.mobs.insert(
            leader,
            Mob::new(MobKind::Cod, [8.5, -59.0, 8.5], &mut w.rng),
        );
        let mut joined = 0;
        for i in 0..12 {
            let id = next_entity_id();
            let mut cod = Mob::new(
                MobKind::Cod,
                [6.5 + f64::from(i % 4), -59.0, 6.5],
                &mut w.rng,
            );
            for t in 0..SCHOOL_SEARCH_EVERY {
                w.tick = t;
                tick(&mut w, id, &mut cod);
                if cod.leader.is_some() {
                    break;
                }
            }
            if cod.leader == Some(leader) {
                joined += 1;
                // It swims towards its leader.
                let goal = cod.fly_goal;
                tick(&mut w, id, &mut cod);
                assert!(cod.fly_goal.is_some() || goal.is_some());
            }
            w.mobs.insert(id, cod);
        }
        assert_eq!(joined, 8, "a school of nine cod at most");
        // Followers do not lead others.
        assert!(w
            .mobs
            .values()
            .filter_map(|m| m.leader)
            .all(|l| w.mobs[&l].leader.is_none()));
    }

    #[test]
    fn salmon_come_in_three_sizes() {
        let (mut w, _) = world_with_player();
        let mut counts = [0u32; 3];
        for _ in 0..950 {
            let mut salmon = Mob::new(MobKind::Salmon, [3.5, -60.0, 3.5], &mut w.rng);
            assert_eq!(
                salmon.size(),
                MobKind::Salmon.size(),
                "medium until settled"
            );
            spawned(&mut w, &mut salmon, "minecraft:river");
            let size = read_state(&salmon).salmon.unwrap();
            counts[usize::from(size)] += 1;
            let mut nbt = Compound::new();
            write_nbt(&salmon, &mut nbt);
            let mut back = Mob::new(MobKind::Salmon, [3.5, -60.0, 3.5], &mut w.rng);
            read_nbt(&mut back, &nbt);
            assert_eq!(back.size(), salmon.size());
        }
        assert!(
            counts[1] > counts[0] && counts[0] > counts[2] && counts[2] > 50,
            "{counts:?}"
        );
    }

    #[test]
    fn hurt_squid_ink_and_dart_away() {
        let (mut w, alice) = world_with_player();
        pool(&mut w, BlockPos::new(0, -60, 0), BlockPos::new(15, -57, 15));
        let mut squid = Mob::new(MobKind::GlowSquid, [8.5, -59.0, 8.5], &mut w.rng);
        w.players.get_mut(&alice).unwrap().pos = [6.5, -59.0, 8.5];
        hurt(&mut w, 1, &mut squid, Some(alice));
        assert!(squid.panic > 0);
        let goal = squid.fly_goal.unwrap();
        assert!(goal[0] > squid.pos[0], "away from the player");
        assert_eq!(read_state(&squid).dark, DARK_TICKS);
    }

    #[test]
    fn buckets_keep_health_age_and_looks() {
        let (mut w, _) = world_with_player();
        let mut axolotl = Mob::new(MobKind::Axolotl, [3.5, -60.0, 3.5], &mut w.rng);
        axolotl.variant = 3;
        axolotl.age = -1200;
        axolotl.health = 5.0;
        let c = bucket_components(&axolotl);
        let mut back = Mob::new(MobKind::Axolotl, [3.5, -60.0, 3.5], &mut w.rng);
        from_bucket(&mut back, &c);
        assert_eq!((back.variant, back.age, back.health), (3, -1200, 5.0));
        assert_eq!(c.str(buckets::AXOLOTL_VARIANT), Some("cyan"));

        let mut fish = Mob::new(MobKind::TropicalFish, [3.5, -60.0, 3.5], &mut w.rng);
        state(&mut fish).settled = true;
        state(&mut fish).pattern = 918529;
        let c = bucket_components(&fish);
        assert_eq!(c.str(buckets::TROPICAL_PATTERN), Some("betty"));
        let mut back = Mob::new(MobKind::TropicalFish, [3.5, -60.0, 3.5], &mut w.rng);
        from_bucket(&mut back, &c);
        assert_eq!(read_state(&back).pattern, 918529);

        let mut salmon = Mob::new(MobKind::Salmon, [3.5, -60.0, 3.5], &mut w.rng);
        state(&mut salmon).salmon = Some(2);
        salmon.kept = Some(Box::new(Compound::new().with("Silent", true).with("X", 1)));
        let c = bucket_components(&salmon);
        assert_eq!(c.str(buckets::SALMON_SIZE), Some("large"));
        let mut back = Mob::new(MobKind::Salmon, [3.5, -60.0, 3.5], &mut w.rng);
        from_bucket(&mut back, &c);
        assert_eq!(read_state(&back).salmon, Some(2));
        let nbt = back.kept.as_ref().expect("flags kept");
        assert!(nbt.get("Silent").is_some() && nbt.get("X").is_none());

        let mut tadpole = Mob::new(MobKind::Tadpole, [3.5, -60.0, 3.5], &mut w.rng);
        tadpole.age = -4000;
        let c = bucket_components(&tadpole);
        assert_eq!(
            c.compound(buckets::ENTITY_DATA).unwrap().int("Age"),
            Some(20_000)
        );
        let mut back = Mob::new(MobKind::Tadpole, [3.5, -60.0, 3.5], &mut w.rng);
        from_bucket(&mut back, &c);
        assert_eq!(back.age, -4000);
    }
}
