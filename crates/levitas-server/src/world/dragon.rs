//! The ender dragon, following the Minecraft Wiki ("Ender Dragon").
//!
//! The dragon circles the island, outside the ring of pillars while crystals are left
//! and inside it afterwards. Now and then, and whenever a crystal is destroyed, it flies
//! at a player and spits a fireball. At the end of a round it may come down on the exit
//! portal, where it roars and breathes at players near it, charges at one farther off,
//! or takes off again. A fatal blow sends it back to the portal, where it rises for ten
//! seconds and bursts into experience.
//!
//! It flies through everything and wrecks most of it, its wings throw what they touch
//! into the air and its head bites. Only players and explosions hurt it: in full on the
//! head, a quarter plus one elsewhere. The fight around it (crystals, the portal, the
//! boss bar, summoning it again) is in `end_fight.rs`.
//!
//! The wiki names the phases and what leads from one to the next, but gives no numbers
//! for the flight itself; those here (speeds, turning, the rounds it flies) were chosen
//! by eye. Positions of its parts likewise follow the look of the model.

use levitas_nbt::Compound;
use levitas_registry::{entity_type, stat_type};

use super::crystals::random_uuid;
use super::saved_entities::{doubles, triple_of, uuid_ints, uuid_of};
use super::survival::Damage;
use super::*;
use crate::rules::{difficulty, Difficulty};

pub(super) const MAX_HEALTH: f32 = 200.0;
/// The parts it is hit by, with the entity IDs after its own: head, neck, body, three of
/// the tail, two wings.
pub(super) const PARTS: i32 = 8;
const HEAD: usize = 0;
const BODY: usize = 2;
const WINGS: [usize; 2] = [6, 7];

/// Entity data: a living entity's health, and the dragon's phase.
const DATA_HEALTH: u8 = 9;
const DATA_PHASE: u8 = 16;
const SERIALIZER_VARINT: i32 = 1;
const SERIALIZER_FLOAT: i32 = 3;

const LEVEL_EVENT_SHOOTS: i32 = 1017;
const LEVEL_EVENT_DIES: i32 = 1028;
const LEVEL_EVENT_BREAKS_BLOCKS: i32 = 2008;

/// How far from its target it looks for the next one.
const REACHED: f64 = 10.0;
const LOST: f64 = 150.0;
/// The rounds it flies: around the pillars, or inside their ring.
const OUTER_RADIUS: f64 = 60.0;
const OUTER_POINTS: usize = 12;
const INNER_RADIUS: f64 = 28.0;
const INNER_POINTS: usize = 8;
/// Blocks per tick when circling, charging and coming down.
const CRUISE: f64 = 0.9;
const CHARGE: f64 = 1.4;
const DESCENT: f64 = 0.5;
/// Degrees it can turn in a tick.
const TURN: f64 = 5.0;

const FIREBALL_RANGE: f64 = 64.0;
/// Ticks it has to see its target before it spits, and to give up without a chance to.
const AIM_TICKS: u32 = 5;
const STRAFE_LIMIT: u32 = 300;
/// One round in so many ends with a fireball even without a crystal being destroyed.
const FIREBALL_ODDS: u32 = 4;

/// On the portal: how long it looks around before roaring, before going for someone
/// farther off, and how long it roars and breathes.
const SCAN_TICKS: u32 = 25;
const SCAN_LIMIT: u32 = 100;
const ROAR_TICKS: u32 = 25;
const BREATH_TICKS: u32 = 60;
const BREATH_RANGE: f64 = 20.0;
const MOST_BREATHS: u32 = 4;
/// The harmful middle of the breath is 3 to 4 blocks across.
const BREATH_RADIUS: f32 = 2.0;
/// More damage than this while it sits makes it take off.
const SITTING_DAMAGE: f32 = 50.0;
const CHARGE_LIMIT: u32 = 200;

/// Ticks between two hits, and during which its wings and head do nothing.
const HURT_TICKS: u32 = 10;
/// A death within 5 seconds of a player's hit is a kill of theirs.
const KILL_CREDIT: u32 = 100;
const HEAD_DAMAGE: f32 = 10.0;
const WING_DAMAGE: f32 = 5.0;

/// Its death: how long it rises, and when experience starts to pour out.
pub(super) const DEATH_TICKS: u32 = 200;
const DEATH_XP_FROM: u32 = 150;
const FIRST_KILL_XP: i32 = 12_000;
const LATER_KILL_XP: i32 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Circling,
    Strafing,
    /// On the way to the portal to land.
    Approaching,
    Landing,
    TakingOff,
    Breathing,
    Scanning,
    Roaring,
    Charging,
    Dying,
    Hovering,
}

impl Phase {
    const ALL: [Phase; 11] = [
        Phase::Circling,
        Phase::Strafing,
        Phase::Approaching,
        Phase::Landing,
        Phase::TakingOff,
        Phase::Breathing,
        Phase::Scanning,
        Phase::Roaring,
        Phase::Charging,
        Phase::Dying,
        Phase::Hovering,
    ];

    pub(super) fn is_sitting(self) -> bool {
        matches!(self, Phase::Breathing | Phase::Scanning | Phase::Roaring)
    }
}

/// What a flying thing did to the dragon or a crystal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Struck {
    Nothing,
    Hit,
    /// A sitting dragon throws arrows and tridents back, burning.
    Bounced,
}

pub struct Dragon {
    /// Its entity ID; its parts have the eight after it.
    pub(super) id: i32,
    pub(super) uuid: u128,
    pub(super) pos: [f64; 3],
    vel: [f64; 3],
    /// Where it flies, in degrees as other entities have it. Its model looks the other
    /// way, so clients get this turned by half.
    pub(super) heading: f64,
    pub(super) health: f32,
    pub(super) phase: Phase,
    /// Ticks in this phase.
    timer: u32,
    /// The points still ahead of it, the next one last.
    route: Vec<[f64; 3]>,
    clockwise: bool,
    prey: Option<i32>,
    /// Ticks it has had its prey in sight.
    aimed: u32,
    breaths: u32,
    sitting_damage: f32,
    hurt_ticks: u32,
    last_damage: f32,
    /// While a blow to the head is fresh, hits anywhere count in full.
    head_open: u32,
    /// The player who hurt it last, and how many ticks more its death is their doing.
    hunter: Option<(i32, u32)>,
    /// Ticks since the fatal blow landed it on the portal.
    pub(super) death: u32,
}

fn length(v: [f64; 3]) -> f64 {
    v.iter().map(|x| x * x).sum::<f64>().sqrt()
}

fn minus(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| a[i] - b[i])
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    length(minus(a, b))
}

/// The heading from `from` to `to`, in degrees.
fn towards(from: [f64; 3], to: [f64; 3]) -> f64 {
    (-(to[0] - from[0])).atan2(to[2] - from[2]).to_degrees()
}

impl Dragon {
    pub(super) fn new(pos: [f64; 3], rng: &mut Rng) -> Dragon {
        Dragon {
            id: next_entity_ids(1 + PARTS),
            uuid: random_uuid(rng),
            pos,
            vel: [0.0; 3],
            heading: rng.f64() * 360.0,
            health: MAX_HEALTH,
            phase: Phase::Circling,
            timer: 0,
            route: Vec::new(),
            clockwise: rng.below(2) == 0,
            prey: None,
            aimed: 0,
            breaths: 0,
            sitting_damage: 0.0,
            hurt_ticks: 0,
            last_damage: 0.0,
            head_open: 0,
            hunter: None,
            death: 0,
        }
    }

    pub(super) fn to_nbt(&self) -> Compound {
        let phase = Phase::ALL
            .iter()
            .position(|&p| p == self.phase)
            .unwrap_or(0) as i32;
        Compound::new()
            .with("id", "minecraft:ender_dragon")
            .with("Pos", doubles(self.pos))
            .with("Motion", doubles([0.0; 3]))
            .with(
                "Rotation",
                vec![
                    levitas_nbt::Tag::Float(self.shown_yaw()),
                    levitas_nbt::Tag::Float(0.0),
                ],
            )
            .with("UUID", uuid_ints(self.uuid))
            .with("Health", self.health)
            .with("DragonPhase", phase)
            .with("DragonDeathTime", self.death as i32)
            .with("sitting_damage_received", self.sitting_damage)
    }

    pub(super) fn from_nbt(nbt: &Compound, rng: &mut Rng) -> Option<Dragon> {
        if nbt.str("id") != Some("minecraft:ender_dragon") {
            return None;
        }
        let mut dragon = Dragon::new(triple_of(nbt, "Pos")?, rng);
        if let Some(uuid) = nbt.int_array("UUID").and_then(uuid_of) {
            dragon.uuid = uuid;
        }
        if let Some(yaw) = nbt
            .list("Rotation")
            .and_then(|r| r.first())
            .and_then(levitas_nbt::Tag::as_f64)
        {
            dragon.heading = yaw - 180.0;
        }
        dragon.health = nbt
            .float("Health")
            .map_or(MAX_HEALTH, |h| (h as f32).clamp(0.0, MAX_HEALTH));
        dragon.phase = nbt
            .int("DragonPhase")
            .and_then(|p| Phase::ALL.get(usize::try_from(p).ok()?))
            .copied()
            .unwrap_or(Phase::Circling);
        dragon.death = nbt.int("DragonDeathTime").unwrap_or(0).max(0) as u32;
        if dragon.death > 0 || dragon.health <= 0.0 {
            dragon.phase = Phase::Dying;
        }
        dragon.sitting_damage = nbt.float("sitting_damage_received").unwrap_or(0.0) as f32;
        Some(dragon)
    }

    fn enter(&mut self, phase: Phase) {
        self.phase = phase;
        self.timer = 0;
        self.aimed = 0;
        self.route.clear();
    }

    fn shown_yaw(&self) -> f32 {
        (self.heading + 180.0).rem_euclid(360.0) as f32
    }

    fn pitch(&self) -> f32 {
        let along = self.vel[0].hypot(self.vel[2]);
        if self.phase.is_sitting() || along < 1e-3 {
            0.0
        } else {
            (-self.vel[1].atan2(along)).to_degrees() as f32
        }
    }

    /// The parts it can be hit on: the middle of each one's base, its width and height.
    pub(super) fn parts(&self) -> [([f64; 3], f64, f64); PARTS as usize] {
        let yaw = self.heading.to_radians();
        let ahead = [-yaw.sin(), yaw.cos()];
        let slope = if self.phase.is_sitting() {
            0.0
        } else {
            (self.vel[1] / self.vel[0].hypot(self.vel[2]).max(0.2)).clamp(-1.0, 1.0)
        };
        let at = |along: f64, side: f64, up: f64| {
            [
                self.pos[0] + ahead[0] * along - ahead[1] * side,
                self.pos[1] + up + slope * along * 0.5,
                self.pos[2] + ahead[1] * along + ahead[0] * side,
            ]
        };
        [
            (at(6.5, 0.0, 1.5), 1.5, 1.5),
            (at(4.5, 0.0, 0.5), 3.0, 3.0),
            (at(0.5, 0.0, 0.0), 5.0, 3.0),
            (at(-3.5, 0.0, 1.5), 2.0, 2.0),
            (at(-5.5, 0.0, 1.5), 2.0, 2.0),
            (at(-7.5, 0.0, 1.5), 2.0, 2.0),
            (at(0.5, 4.5, 2.0), 4.0, 2.0),
            (at(0.5, -4.5, 2.0), 4.0, 2.0),
        ]
    }

    /// The part at a point, the head before the others.
    fn part_at(&self, at: [f64; 3], margin: f64) -> Option<usize> {
        if distance(at, self.pos) > 14.0 {
            return None;
        }
        self.parts()
            .iter()
            .position(|&(base, width, height)| touches(base, width, height, at, margin, 0.0))
    }

    /// Everything a player who comes into sight of it has to know.
    pub(super) fn spawn_packets(&self) -> Vec<Writer> {
        vec![
            Writer::packet(clientbound::ADD_ENTITY)
                .varint(self.id)
                .uuid(self.uuid)
                .varint(entity_type::ENDER_DRAGON)
                .f64(self.pos[0])
                .f64(self.pos[1])
                .f64(self.pos[2])
                .lp_vec3([0.0; 3])
                .u8(angle(self.pitch()))
                .u8(angle(self.shown_yaw()))
                .u8(angle(self.shown_yaw()))
                .varint(0),
            self.data_packet(),
        ]
    }

    pub(super) fn data_packet(&self) -> Writer {
        let phase = Phase::ALL
            .iter()
            .position(|&p| p == self.phase)
            .unwrap_or(0) as i32;
        Writer::packet(clientbound::SET_ENTITY_DATA)
            .varint(self.id)
            .u8(DATA_HEALTH)
            .varint(SERIALIZER_FLOAT)
            .f32(self.health)
            .u8(DATA_PHASE)
            .varint(SERIALIZER_VARINT)
            .varint(phase)
            .u8(0xFF)
    }
}

/// Whether a box on `base` reaches a body (or, without a size, a point) at `at`.
fn touches(base: [f64; 3], width: f64, height: f64, at: [f64; 3], half: f64, tall: f64) -> bool {
    let reach = width / 2.0 + half;
    (at[0] - base[0]).abs() <= reach
        && (at[2] - base[2]).abs() <= reach
        && at[1] + tall >= base[1] - 0.1
        && at[1] <= base[1] + height + 0.1
}

impl World {
    /// One tick of the dragon's life. `crystals` are left on the pillars. Returns the
    /// dragon, unless it just died.
    pub(super) fn tick_dragon(
        &mut self,
        mut d: Dragon,
        podium: BlockPos,
        crystals: usize,
        first: bool,
    ) -> Option<Dragon> {
        let (phase, health) = (d.phase, d.health);
        d.timer += 1;
        d.hurt_ticks = d.hurt_ticks.saturating_sub(1);
        d.head_open = d.head_open.saturating_sub(1);
        d.hunter = d
            .hunter
            .and_then(|(p, left)| Some((p, left.checked_sub(1)?)));
        // On top of the portal's pillar, or whatever stands in its middle.
        let perch_y = self.highest_loaded(0, 0).map_or(0, |y| y + 1);
        let perch = [0.5, f64::from(perch_y), 0.5];
        let mut players: Vec<(i32, [f64; 3])> = self
            .players
            .iter()
            .filter(|(_, p)| p.alive && p.survival())
            .map(|(&id, p)| (id, p.pos))
            .filter(|&(_, at)| distance(at, d.pos) <= LOST)
            .collect();
        players.sort_by(|a, b| distance(a.1, d.pos).total_cmp(&distance(b.1, d.pos)));

        match d.phase {
            Phase::Circling => self.dragon_circles(&mut d, podium, crystals, &players),
            Phase::Strafing => self.dragon_strafes(&mut d, &players),
            Phase::Approaching => {
                if let Some(&goal) = d.route.last() {
                    d.fly(goal, CRUISE);
                    if distance(goal, d.pos) < REACHED || d.timer > STRAFE_LIMIT {
                        d.enter(Phase::Landing);
                    }
                } else {
                    // From the side away from the nearest player.
                    let away = players.first().map_or(self.rng.f64() * 360.0, |&(_, at)| {
                        towards(at, [0.5, at[1], 0.5])
                    });
                    let yaw = away.to_radians();
                    d.route = vec![[-yaw.sin() * 40.0, perch[1] + 14.0, yaw.cos() * 40.0]];
                }
            }
            Phase::Landing => {
                let to = minus(perch, d.pos);
                let left = length(to);
                if left < 1.0 {
                    d.pos = perch;
                    d.vel = [0.0; 3];
                    d.breaths = 0;
                    d.enter(Phase::Scanning);
                } else {
                    d.glide(to, DESCENT.min(left * 0.1 + 0.1));
                }
            }
            Phase::Scanning | Phase::Roaring | Phase::Breathing => {
                self.dragon_perches(&mut d, perch, &players);
            }
            Phase::TakingOff => {
                let goal = match d.route.last() {
                    Some(&goal) => goal,
                    None => {
                        let yaw = d.heading.to_radians();
                        let goal = [-yaw.sin() * 45.0, perch[1] + 20.0, yaw.cos() * 45.0];
                        d.route = vec![goal];
                        goal
                    }
                };
                d.fly(goal, CRUISE);
                if distance(goal, d.pos) < REACHED || d.timer > STRAFE_LIMIT {
                    d.enter(Phase::Circling);
                }
            }
            Phase::Charging => {
                let goal = d.route.last().copied().unwrap_or(perch);
                d.fly(goal, CHARGE);
                let left = distance(goal, d.pos);
                if left < 4.0 || left > LOST || d.timer > CHARGE_LIMIT {
                    d.enter(Phase::Circling);
                }
            }
            Phase::Hovering => d.vel = [0.0; 3],
            Phase::Dying => {
                if self.dragon_dies(&mut d, perch, first) {
                    return None;
                }
            }
        }

        if d.death == 0 {
            self.wreck_blocks(&d);
            if d.hurt_ticks == 0 && !d.phase.is_sitting() {
                self.dragon_touches(&d);
            }
        }
        if (phase, health) != (d.phase, d.health) {
            self.tell_fight_viewers(d.data_packet());
        }
        self.tell_fight_viewers(
            Writer::packet(clientbound::ENTITY_POSITION_SYNC)
                .varint(d.id)
                .varint(0) // a linear path
                .f64(d.pos[0])
                .f64(d.pos[1])
                .f64(d.pos[2])
                .f32(d.shown_yaw())
                .f32(d.pitch())
                .bool(false),
        );
        Some(d)
    }

    /// The highest block that is not air in a column of a loaded chunk.
    pub(super) fn highest_loaded(&self, x: i32, z: i32) -> Option<i32> {
        let chunk = self.chunks.get(&BlockPos::new(x, 0, z).chunk())?;
        (MIN_Y..=MAX_Y)
            .rev()
            .find(|&y| !is_air(chunk.get((x & 15) as usize, y, (z & 15) as usize)))
    }

    /// Rounds around the island; what happens at the end of one.
    fn dragon_circles(
        &mut self,
        d: &mut Dragon,
        podium: BlockPos,
        crystals: usize,
        players: &[(i32, [f64; 3])],
    ) {
        if let Some(&goal) = d.route.last() {
            let left = distance(goal, d.pos);
            if (REACHED..=LOST).contains(&left) {
                d.fly(goal, CRUISE);
                return;
            }
            d.route.pop();
            if left > LOST {
                d.route.clear();
            } else if d.route.is_empty() {
                // The end of the round.
                if self.rng.below(3 + crystals as u32) == 0 {
                    d.enter(Phase::Approaching);
                    return;
                }
                let prey = players.first().map(|&(id, _)| id);
                if prey.is_some() && self.rng.below(FIREBALL_ODDS) == 0 {
                    d.enter(Phase::Strafing);
                    d.prey = prey;
                    return;
                }
            }
        }
        if d.route.is_empty() {
            self.plan_round(d, podium, crystals);
        }
        let goal = d.route.last().copied().unwrap_or(d.pos);
        d.fly(goal, CRUISE);
    }

    /// The points of the next round: from the nearest one on, a part of the ring.
    fn plan_round(&mut self, d: &mut Dragon, podium: BlockPos, crystals: usize) {
        let (radius, points) = if crystals > 0 {
            (OUTER_RADIUS, OUTER_POINTS)
        } else {
            (INNER_RADIUS, INNER_POINTS)
        };
        if self.rng.below(8) == 0 {
            d.clockwise = !d.clockwise;
        }
        let turn = std::f64::consts::TAU / points as f64;
        let now = (d.pos[2].atan2(d.pos[0]) / turn).round() as i64;
        let steps = 2 + self.rng.below(points as u32 - 2) as i64;
        let way = if d.clockwise { 1 } else { -1 };
        for i in (1..=steps).rev() {
            let angle = (now + i * way) as f64 * turn;
            let (x, z) = (angle.cos() * radius, angle.sin() * radius);
            let ground = self
                .highest_loaded(x.floor() as i32, z.floor() as i32)
                .unwrap_or(podium.y);
            // Over the ground there, but not above the clouds of a tall tower.
            let y = f64::from(ground.clamp(podium.y, podium.y + 40)) + 12.0;
            d.route.push([x, y + self.rng.f64() * 15.0, z]);
        }
    }

    /// Flies at its prey until it can spit a fireball at it.
    fn dragon_strafes(&mut self, d: &mut Dragon, players: &[(i32, [f64; 3])]) {
        let prey = players
            .iter()
            .find(|(id, _)| Some(*id) == d.prey)
            .copied()
            .or(players.first().copied());
        let Some((id, at)) = prey.filter(|_| d.timer <= STRAFE_LIMIT) else {
            d.enter(Phase::Circling);
            return;
        };
        d.prey = Some(id);
        // Over the player's head, and past it when it gets there without having shot.
        let above = [at[0], at[1] + 12.0, at[2]];
        if distance(above, d.pos) > REACHED {
            d.fly(above, CRUISE);
        } else {
            let yaw = d.heading.to_radians();
            let on = [
                d.pos[0] - yaw.sin() * 20.0,
                above[1],
                d.pos[2] + yaw.cos() * 20.0,
            ];
            d.fly(on, CRUISE);
        }
        let head = d.parts()[HEAD].0;
        let eyes = [at[0], at[1] + 1.0, at[2]];
        let seen = distance(eyes, head) <= FIREBALL_RANGE && self.line_of_sight(head, eyes);
        d.aimed = if seen { d.aimed + 1 } else { 0 };
        if d.aimed < AIM_TICKS {
            return;
        }
        let from = [head[0], head[1] + 0.5, head[2]];
        self.shoot_dragon_fireball(d.id, from, minus(at, from));
        self.level_event(LEVEL_EVENT_SHOOTS, super::block_index::cell_of(from), 0);
        d.enter(Phase::Circling);
    }

    /// Sitting on the portal: looks for someone, roars and breathes.
    fn dragon_perches(&mut self, d: &mut Dragon, perch: [f64; 3], players: &[(i32, [f64; 3])]) {
        d.pos = perch;
        d.vel = [0.0; 3];
        let near = players.iter().find(|(_, at)| {
            let flat = (at[0] - perch[0]).hypot(at[2] - perch[2]);
            flat <= BREATH_RANGE && (at[1] - perch[1]).abs() <= BREATH_RANGE
        });
        match d.phase {
            Phase::Scanning => {
                if let Some(&(_, at)) = near {
                    d.turn(towards(d.pos, at), TURN);
                }
                if difficulty() == Difficulty::Peaceful {
                    if d.timer >= SCAN_TICKS {
                        d.enter(Phase::TakingOff);
                    }
                } else if near.is_some() && d.timer >= SCAN_TICKS {
                    d.enter(Phase::Roaring);
                    let pitch = 0.8 + self.rng.f64() as f32 * 0.3;
                    let growl = "minecraft:entity.ender_dragon.growl";
                    self.play_sound_at(growl, d.pos, 2.5, pitch, None);
                } else if d.timer >= SCAN_LIMIT {
                    match players.first() {
                        Some(&(_, at)) => {
                            d.enter(Phase::Charging);
                            d.route = vec![at];
                        }
                        None => d.enter(Phase::TakingOff),
                    }
                }
            }
            Phase::Roaring if d.timer >= ROAR_TICKS => {
                d.enter(Phase::Breathing);
                d.breaths += 1;
                let at = self.breath_lands(d);
                self.spawn_breath(at, BREATH_RADIUS, BREATH_TICKS as i32);
            }
            Phase::Breathing if d.timer >= BREATH_TICKS => {
                if d.breaths >= MOST_BREATHS {
                    d.enter(Phase::TakingOff);
                } else {
                    d.enter(Phase::Scanning);
                }
            }
            _ => {}
        }
    }

    /// Where the breath strikes a block: down and ahead from the head, or in the air
    /// where there is nothing below.
    fn breath_lands(&self, d: &Dragon) -> [f64; 3] {
        let head = d.parts()[HEAD].0;
        let yaw = d.heading.to_radians();
        let mut at = [head[0] - yaw.sin(), head[1], head[2] + yaw.cos()];
        for _ in 0..10 {
            let below = [at[0], at[1] - 1.0, at[2]];
            if self.point_in_block(below) {
                return [at[0], at[1].floor(), at[2]];
            }
            at = below;
        }
        at
    }

    /// Flies to the portal, then rises and bursts. Returns whether it is gone.
    fn dragon_dies(&mut self, d: &mut Dragon, perch: [f64; 3], first: bool) -> bool {
        if d.death == 0 {
            let left = distance(perch, d.pos);
            let stuck = d.timer > 600;
            if (1.0..=LOST).contains(&left) && !stuck && d.health > 0.0 {
                // Not once it is inside blocks it cannot break.
                let inside = self.point_in_block([d.pos[0], d.pos[1] + 1.5, d.pos[2]]);
                if !(inside && left > 6.0) {
                    d.glide(minus(perch, d.pos), CRUISE.min(left * 0.1 + 0.2));
                    return false;
                }
            }
            d.vel = [0.0; 3];
            d.health = 0.0;
            // Heard in all of the End, or not at all.
            if crate::rules::bool("global_sound_events") {
                let at = super::block_index::cell_of(d.pos);
                self.broadcast(
                    Writer::packet(clientbound::LEVEL_EVENT)
                        .i32(LEVEL_EVENT_DIES)
                        .position(at)
                        .i32(0)
                        .bool(true),
                    None,
                );
            }
        }
        d.death += 1;
        d.pos[1] += 0.1;
        d.heading += 20.0;
        let total = if first { FIRST_KILL_XP } else { LATER_KILL_XP };
        if d.death > DEATH_XP_FROM && d.death.is_multiple_of(5) {
            self.spawn_xp(d.pos, total * 8 / 100);
        }
        if d.death < DEATH_TICKS {
            return false;
        }
        self.spawn_xp(d.pos, total * 20 / 100);
        self.game_event(
            super::vibrations::Event::EntityDie,
            d.pos,
            super::vibrations::Cause::NONE,
        );
        true
    }

    /// Breaks the blocks it flies through, without drops.
    fn wreck_blocks(&mut self, d: &Dragon) {
        if !crate::rules::bool("mob_griefing") {
            return;
        }
        let mut hit = Vec::new();
        for &(base, width, height) in &d.parts()[HEAD..=BODY] {
            let low = |v: f64| v.floor() as i32;
            for x in low(base[0] - width / 2.0)..=low(base[0] + width / 2.0) {
                for z in low(base[2] - width / 2.0)..=low(base[2] + width / 2.0) {
                    for y in low(base[1])..=low(base[1] + height) {
                        let pos = BlockPos::new(x, y, z);
                        let breaks = self.loaded_block(pos).is_some_and(|s| {
                            !is_air(s)
                                && !block_has_tag(s, "minecraft:dragon_immune")
                                && !block_has_tag(s, "minecraft:dragon_transparent")
                        });
                        if breaks && !hit.contains(&pos) {
                            hit.push(pos);
                        }
                    }
                }
            }
        }
        if hit.is_empty() {
            return;
        }
        for &pos in &hit {
            self.remove_block_entity(pos);
            self.set_block_updating(pos, block::AIR);
        }
        let at = hit[self.rng.below(hit.len() as u32) as usize];
        self.level_event(LEVEL_EVENT_BREAKS_BLOCKS, at, 0);
    }

    /// Its wings hit and throw what they touch, its head bites.
    fn dragon_touches(&mut self, d: &Dragon) {
        if difficulty() == Difficulty::Peaceful {
            return;
        }
        let parts = d.parts();
        let struck = |at: [f64; 3], width: f64, height: f64| -> Option<bool> {
            if distance(at, d.pos) > 16.0 {
                return None;
            }
            let on = |i: usize| {
                let (base, w, h) = parts[i];
                touches(base, w, h, at, width / 2.0, height)
            };
            if on(HEAD) {
                Some(true)
            } else {
                WINGS.iter().any(|&i| on(i)).then_some(false)
            }
        };
        let players: Vec<(i32, [f64; 3], bool)> = self
            .players
            .iter()
            .filter(|(_, p)| p.alive && p.survival())
            .filter_map(|(&id, p)| Some((id, p.pos, struck(p.pos, 0.6, 1.8)?)))
            .collect();
        let mobs: Vec<(i32, [f64; 3], bool)> = self
            .mobs
            .iter()
            .filter(|(_, m)| m.alive())
            .filter_map(|(&id, m)| {
                let (w, h) = m.size();
                Some((id, m.pos, struck(m.pos, w, h)?))
            })
            .collect();
        let away = |at: [f64; 3]| {
            let to = [at[0] - d.pos[0], at[2] - d.pos[2]];
            let l = to[0].hypot(to[1]).max(1e-6);
            [to[0] / l, to[1] / l]
        };
        for (id, at, head) in players {
            // The dragon is no mob of `World::mobs`, so the difficulty counts here.
            let base = if head { HEAD_DAMAGE } else { WING_DAMAGE };
            let damage = match difficulty() {
                Difficulty::Easy => (base / 2.0 + 1.0).min(base),
                Difficulty::Hard => base * 1.5,
                _ => base,
            };
            self.damage_from(id, damage, Damage::Mob("Ender Dragon"), Some(d.id));
            if !head {
                let a = away(at);
                self.push_player(id, [a[0] * 1.2, 1.1, a[1] * 1.2]);
            }
        }
        for (id, at, head) in mobs {
            let base = if head { HEAD_DAMAGE } else { WING_DAMAGE };
            let a = away(at);
            self.hit_mob(id, base, None, a, "minecraft:mob_attack");
            if let Some(m) = self.mobs.get_mut(&id).filter(|_| !head) {
                m.push([a[0] * 1.2, 1.1, a[1] * 1.2]);
            }
        }
    }

    /// Hurts the dragon. `player` is who did it, if one did; explosions come without.
    pub(super) fn hurt_dragon(&mut self, amount: f32, head: bool, player: Option<i32>) -> bool {
        let Some(mut d) = self.fight.as_mut().and_then(|f| f.dragon.take()) else {
            return false;
        };
        let hurt = self.hurt(&mut d, amount, head, player);
        if hurt {
            self.dragon_health_changed(&d);
        }
        if let Some(fight) = self.fight.as_mut() {
            fight.dragon = Some(d);
        }
        hurt
    }

    fn hurt(&mut self, d: &mut Dragon, amount: f32, head: bool, player: Option<i32>) -> bool {
        if d.phase == Phase::Dying || amount <= 0.0 {
            return false;
        }
        if head {
            d.head_open = HURT_TICKS;
        }
        let mut damage = if d.head_open > 0 {
            amount
        } else {
            amount / 4.0 + amount.min(1.0)
        };
        // Right after a hit only a harder one counts, and only by the difference.
        if d.hurt_ticks > 0 {
            if damage <= d.last_damage {
                return false;
            }
            (damage, d.last_damage) = (damage - d.last_damage, damage);
        } else {
            d.last_damage = damage;
        }
        d.hurt_ticks = HURT_TICKS;
        d.health -= damage;
        if let Some(p) = player {
            d.hunter = Some((p, KILL_CREDIT));
        }
        if let Some(p) = player.and_then(|p| self.players.get_mut(&p)) {
            let tenths = (damage * 10.0).round() as i32;
            p.stats.add(
                stat_type::CUSTOM,
                levitas_registry::custom_stat::DAMAGE_DEALT,
                tenths,
            );
        }
        let kind_name = if player.is_some() {
            "minecraft:player_attack"
        } else {
            "minecraft:explosion"
        };
        let kind = SyncedRegistry::get("minecraft:damage_type")
            .and_then(|r| r.id_of(kind_name))
            .unwrap_or(0);
        let victim = super::conditions::Subject {
            id: d.id,
            ..super::conditions::Subject::of(entity_type::ENDER_DRAGON, d.pos)
        };
        if let Some(p) = player {
            let harm = self.harm(kind_name, player, amount, damage);
            self.hurt_entity(p, &victim, &harm);
        }
        let cause = player.map_or(0, |p| p + 1);
        self.tell_fight_viewers(
            Writer::packet(clientbound::DAMAGE_EVENT)
                .varint(d.id)
                .varint(kind)
                .varint(cause)
                .varint(cause)
                .bool(false),
        );
        let pitch = 0.8 + self.rng.f64() as f32 * 0.4;
        let sound = "minecraft:entity.ender_dragon.hurt";
        self.play_sound_at(sound, d.pos, 5.0, pitch, None);

        if d.health <= 0.0 {
            // Not dead before it is back at the portal.
            d.health = 1.0;
            d.enter(Phase::Dying);
            // A bed or crystal finishing it off counts for who hurt it just before.
            if let Some((p, _)) = d.hunter {
                self.stat(p, stat_type::KILLED, entity_type::ENDER_DRAGON, 1);
                let harm = self.harm(kind_name, player, amount, damage);
                self.killed_entity(p, victim, harm);
            }
        } else if d.phase.is_sitting() {
            d.sitting_damage += damage;
            if d.sitting_damage > SITTING_DAMAGE {
                d.sitting_damage = 0.0;
                d.enter(Phase::TakingOff);
            }
        } else if d.phase == Phase::Circling {
            // It turns for a point just behind itself, and from there to another.
            let yaw = d.heading.to_radians();
            d.route = vec![[
                d.pos[0] + yaw.sin() * (REACHED + 2.0),
                d.pos[1],
                d.pos[2] - yaw.cos() * (REACHED + 2.0),
            ]];
        }
        true
    }

    /// A player hits `target`: whether it is the dragon or one of its parts.
    pub(super) fn attack_dragon(&mut self, player: i32, target: i32) -> bool {
        let Some(d) = self.fight.as_ref().and_then(|f| f.dragon.as_ref()) else {
            return false;
        };
        let part = target - d.id;
        if !(0..=PARTS).contains(&part) {
            return false;
        }
        let reach_of = |i: usize| {
            let (base, w, h) = d.parts()[i];
            (base, w, h)
        };
        // The dragon itself cannot be hit, only its parts.
        let Some(part) = usize::try_from(part - 1).ok() else {
            return true;
        };
        let (base, width, height) = reach_of(part);
        let Some(p) = self.players.get(&player).filter(|p| p.alive) else {
            return true;
        };
        let (eye, _, reach) = p.eye_ray();
        // Clients work out where the parts are themselves: a wide margin.
        let near = [0, 1, 2].map(|i| {
            let (lo, hi) = if i == 1 {
                (base[1], base[1] + height)
            } else {
                (base[i] - width / 2.0, base[i] + width / 2.0)
            };
            (lo - eye[i]).max(eye[i] - hi).max(0.0)
        });
        if length(near) > reach + 6.0 {
            return true;
        }
        let slot = p.hand_slot(0);
        let stack = p.inventory.slots[slot];
        let item = stack.info();
        let (damage, speed) = item.map_or((1.0, 4.0), |i| (i.attack_damage, i.attack_speed));
        let cooldown = p.attack_ticks(speed);
        let charge = ((self.now().saturating_sub(p.attack_reset) as f64 + 0.5) / cooldown).min(1.0);
        let sharp = stack.enchants.level_of("minecraft:sharpness") as f32;
        let sharp = if sharp > 0.0 { 0.5 * sharp + 0.5 } else { 0.0 };
        // No critical hits on the dragon.
        let damage = (damage + p.attack_bonus()).max(0.0) * (0.2 + (charge * charge) as f32 * 0.8)
            + sharp * charge as f32;
        let (at, survival) = (p.pos, p.survival());
        let now = self.now();
        if let Some(p) = self.players.get_mut(&player) {
            p.attack_reset = now;
            p.exhaustion += 0.1;
        }
        let hurt = self.hurt_dragon(damage, part == HEAD, Some(player));
        let sound = match (hurt, charge > 0.9) {
            (false, _) => "minecraft:entity.player.attack.nodamage",
            (_, true) => "minecraft:entity.player.attack.strong",
            _ => "minecraft:entity.player.attack.weak",
        };
        self.play_sound_at(sound, at, 1.0, 1.0, None);
        if hurt && survival && item.is_some_and(|i| i.max_damage > 0) {
            self.damage_item(player, slot, 1, ENTITY_EVENT_MAINHAND_BREAK);
        }
        true
    }

    /// Something flying, let go by `shooter`, is at `at`: it hits the dragon or breaks a
    /// crystal there. Only what players shoot hurts the dragon,
    /// and what `bounces` does not while it sits.
    pub(super) fn dragon_or_crystal_at(
        &mut self,
        at: [f64; 3],
        damage: f32,
        shooter: i32,
        bounces: bool,
    ) -> Struck {
        if self.shoot_crystal(at, shooter) {
            return Struck::Hit;
        }
        let Some(d) = self.fight.as_ref().and_then(|f| f.dragon.as_ref()) else {
            return Struck::Nothing;
        };
        if d.death > 0 {
            return Struck::Nothing;
        }
        let Some(part) = d.part_at(at, 0.15) else {
            return Struck::Nothing;
        };
        if bounces && d.phase.is_sitting() {
            return Struck::Bounced;
        }
        if self.players.contains_key(&shooter) {
            self.hurt_dragon(damage, part == HEAD, Some(shooter));
        }
        Struck::Hit
    }

    /// Whether a thrown thing at `at` hit the dragon, which takes no harm from it.
    pub(super) fn dragon_at(&self, at: [f64; 3]) -> bool {
        self.fight
            .as_ref()
            .and_then(|f| f.dragon.as_ref())
            .is_some_and(|d| d.death == 0 && d.part_at(at, 0.15).is_some())
    }

    /// An explosion hurts the dragon by how close it is to its nearest part.
    pub(super) fn dragon_in_blast(
        &mut self,
        centre: [f64; 3],
        reach: f64,
        damage_of: impl Fn(f64) -> f32,
    ) {
        let Some(d) = self.fight.as_ref().and_then(|f| f.dragon.as_ref()) else {
            return;
        };
        if distance(d.pos, centre) > reach + 12.0 {
            return;
        }
        let nearest = d
            .parts()
            .iter()
            .enumerate()
            .map(|(i, &(base, _, height))| {
                let middle = [base[0], base[1] + height / 2.0, base[2]];
                (i, distance(middle, centre))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((part, far)) = nearest.filter(|&(_, far)| far <= reach) {
            self.hurt_dragon(damage_of(1.0 - far / reach), part == HEAD, None);
        }
    }

    /// A firework rocket shot by a player bursts near the dragon, also a sitting one.
    pub(super) fn dragon_in_burst(&mut self, at: [f64; 3], range: f64, full: f64, by: Option<i32>) {
        let Some(by) = by.filter(|by| self.players.contains_key(by)) else {
            return;
        };
        let Some(far) = self.far_from_dragon(at).filter(|&far| far < range) else {
            return;
        };
        let damage = full * ((range - far) / range).sqrt();
        self.hurt_dragon(damage as f32, false, Some(by));
    }

    /// Blocks from `at` to the nearest part of the dragon.
    fn far_from_dragon(&self, at: [f64; 3]) -> Option<f64> {
        let d = self.fight.as_ref()?.dragon.as_ref()?;
        d.parts()
            .iter()
            .map(|&(base, width, height)| {
                let middle = [base[0], base[1] + height / 2.0, base[2]];
                (distance(middle, at) - width / 2.0).max(0.0)
            })
            .min_by(f64::total_cmp)
    }

    /// Harming from a player's splash or `lingering` potion, the only effect that works on
    /// the dragon.
    pub(super) fn harm_dragon(
        &mut self,
        at: [f64; 3],
        radius: f64,
        potion: Option<u8>,
        by: Option<i32>,
        lingering: bool,
    ) {
        let Some(by) = by.filter(|by| self.players.contains_key(by)) else {
            return;
        };
        let Some(far) = self.far_from_dragon(at).filter(|&far| far < radius) else {
            return;
        };
        let harm: f32 = potion
            .map(crate::potions::effects)
            .unwrap_or_default()
            .iter()
            .filter(|e| e.id == levitas_registry::mob_effect::INSTANT_DAMAGE)
            .map(|e| 6.0 * f32::from(1u8 << e.amplifier.min(5)))
            .sum();
        if harm > 0.0 {
            // Half of it from a cloud; a splash is weaker with distance.
            let share = if lingering {
                0.5
            } else {
                (1.0 - far / radius) as f32
            };
            self.hurt_dragon((harm * share).round(), false, Some(by));
        }
    }
}

impl Dragon {
    /// Turns towards `yaw` by at most `most` degrees.
    fn turn(&mut self, yaw: f64, most: f64) {
        let by = (yaw - self.heading + 180.0).rem_euclid(360.0) - 180.0;
        self.heading = (self.heading + by.clamp(-most, most)).rem_euclid(360.0);
    }

    /// Flies on, bending its way towards `goal`: a big body with a wide turn, slower the
    /// sharper it has to turn.
    fn fly(&mut self, goal: [f64; 3], speed: f64) {
        let wanted = towards(self.pos, goal);
        self.turn(wanted, TURN);
        let off = ((wanted - self.heading + 180.0).rem_euclid(360.0) - 180.0).abs();
        let speed = speed * (1.0 - off / 180.0 * 0.6);
        let yaw = self.heading.to_radians();
        let level = (goal[0] - self.pos[0]).hypot(goal[2] - self.pos[2]);
        let climb = ((goal[1] - self.pos[1]) / (level / speed).max(8.0)).clamp(-0.6, 0.6);
        let to = [-yaw.sin() * speed, climb, yaw.cos() * speed];
        for (v, t) in self.vel.iter_mut().zip(to) {
            *v += (t - *v) * 0.2;
        }
        for (p, v) in self.pos.iter_mut().zip(self.vel) {
            *p += v;
        }
    }

    /// Moves straight along `to`, as when coming down on the portal.
    fn glide(&mut self, to: [f64; 3], speed: f64) {
        let l = length(to).max(1e-6);
        self.vel = to.map(|v| v / l * speed.min(l));
        if to[0].hypot(to[2]) > 1.0 {
            let yaw = (-to[0]).atan2(to[2]).to_degrees();
            self.turn(yaw, TURN);
        }
        for (p, v) in self.pos.iter_mut().zip(self.vel) {
            *p += v;
        }
    }

    /// A crystal is gone: it goes for whoever did it.
    pub(super) fn avenge(&mut self, prey: Option<i32>) {
        if matches!(self.phase, Phase::Circling | Phase::Strafing) {
            self.enter(Phase::Strafing);
            self.prey = prey;
        }
    }
}
