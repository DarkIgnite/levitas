//! Vibrations: what happens in the world, and the sculk sensors, sculk shriekers and
//! wardens that hear it.
//!
//! Follows the Minecraft Wiki (Vibration, Sculk Sensor, Calibrated Sculk Sensor, Sculk
//! Shrieker):
//! - Everything that makes a vibration calls [`World::game_event`] with what happened,
//!   where, and who caused it. Each event has a frequency from 1 to 15.
//! - A sculk sensor hears events within 8 blocks, a calibrated one within 16. It picks
//!   the nearest of one tick (of two as near, the higher frequency); the signal travels
//!   to it at one block per tick, shown by a particle, and nothing else is heard on its
//!   way. Then the sensor is active for 30 ticks (calibrated: 10) and gives power by how
//!   near the vibration was, and rests for 10 more.
//! - Wool between the two blocks stops a vibration; wool and carpets make none when
//!   placed, broken, walked on or dropped. Sneaking players make none by stepping,
//!   swimming, landing, shooting or using items. Wardens, spectators and sculk itself are
//!   never heard, and waterlogged sensors stay silent (their sound; they still hear).
//! - A calibrated sensor with power going into its amethyst side hears only the
//!   frequency of that power.
//! - Blocks of amethyst next to a sensor that heard something make a vibration of the
//!   same frequency themselves.
//! - A sensor set off by a player sets off the shriekers within 8 blocks, unless wool is
//!   in the way.
//!
//! What a listener is waiting for is saved in its block entity as vanilla writes it.
//! `block_index.rs` knows where the listeners are, so an event with none about costs a
//! look into an empty map.
//!
//! Players and mobs are watched here for steps, strokes, landings and splashes, only
//! while something could hear them. The wiki gives no spacing of steps: one is taken
//! when they set off and then every 1.67 blocks.

use levitas_nbt::{Compound, Tag};
use levitas_registry::{block_entity_type, collision_boxes};

use super::block_index::{cell_of, centre, Watch};
use super::regions::{share_list, Route, Shares};
use super::*;
use crate::blocks::fluid::{fluid_at, Fluid};
use crate::blocks::{self, facing, offset, prop, with, Dir};

const GAME_MODE_SPECTATOR: u8 = 3;
/// How far sensors and shriekers hear, in blocks.
const SENSOR_RANGE: f64 = 8.0;
const CALIBRATED_RANGE: f64 = 16.0;
const SHRIEKER_RANGE: f64 = 8.0;
/// How long a sensor stays active, and then rests, in ticks.
const ACTIVE_TICKS: u64 = 30;
const CALIBRATED_ACTIVE_TICKS: u64 = 10;
const COOLDOWN_TICKS: u64 = 10;
/// Blocks between two steps or strokes, and the ticks of standing still after which the
/// next move counts as setting off.
const STEP_LENGTH: f64 = 1.67;
const STILL_TICKS: u64 = 10;
/// Ticks between two vibrations of a gliding player.
const GLIDE_TICKS: u64 = 10;

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Event {
    Step,
    Swim,
    Flap,
    ProjectileLand,
    HitGround,
    Splash,
    Bounce,
    ItemInteractFinish,
    ProjectileShoot,
    InstrumentPlay,
    EntityAction,
    ElytraGlide,
    Unequip,
    EntityDismount,
    Equip,
    EntityMount,
    EntityInteract,
    Shear,
    EntityDamage,
    Drink,
    Eat,
    ContainerClose,
    BlockClose,
    BlockDeactivate,
    BlockDetach,
    ContainerOpen,
    BlockOpen,
    BlockActivate,
    BlockAttach,
    PrimeFuse,
    NoteBlockPlay,
    BlockChange,
    BlockDestroy,
    FluidPickup,
    BlockPlace,
    FluidPlace,
    EntityPlace,
    LightningStrike,
    Teleport,
    EntityDie,
    Explode,
    /// A block of amethyst passing on a vibration of this frequency.
    Resonate(u8),
    /// Heard by shriekers and wardens, not by sensors.
    TendrilsClicking,
    Shriek,
}

/// Every event but the resonating ones, with its name and frequency (0: no sensor
/// hears it).
const EVENTS: [(Event, &str, u8); 43] = [
    (Event::Step, "step", 1),
    (Event::Swim, "swim", 1),
    (Event::Flap, "flap", 1),
    (Event::ProjectileLand, "projectile_land", 2),
    (Event::HitGround, "hit_ground", 2),
    (Event::Splash, "splash", 2),
    (Event::Bounce, "bounce", 2),
    (Event::ItemInteractFinish, "item_interact_finish", 3),
    (Event::ProjectileShoot, "projectile_shoot", 3),
    (Event::InstrumentPlay, "instrument_play", 3),
    (Event::EntityAction, "entity_action", 4),
    (Event::ElytraGlide, "elytra_glide", 4),
    (Event::Unequip, "unequip", 4),
    (Event::EntityDismount, "entity_dismount", 5),
    (Event::Equip, "equip", 5),
    (Event::EntityMount, "entity_mount", 6),
    (Event::EntityInteract, "entity_interact", 6),
    (Event::Shear, "shear", 6),
    (Event::EntityDamage, "entity_damage", 7),
    (Event::Drink, "drink", 8),
    (Event::Eat, "eat", 8),
    (Event::ContainerClose, "container_close", 9),
    (Event::BlockClose, "block_close", 9),
    (Event::BlockDeactivate, "block_deactivate", 9),
    (Event::BlockDetach, "block_detach", 9),
    (Event::ContainerOpen, "container_open", 10),
    (Event::BlockOpen, "block_open", 10),
    (Event::BlockActivate, "block_activate", 10),
    (Event::BlockAttach, "block_attach", 10),
    (Event::PrimeFuse, "prime_fuse", 10),
    (Event::NoteBlockPlay, "note_block_play", 10),
    (Event::BlockChange, "block_change", 11),
    (Event::BlockDestroy, "block_destroy", 12),
    (Event::FluidPickup, "fluid_pickup", 12),
    (Event::BlockPlace, "block_place", 13),
    (Event::FluidPlace, "fluid_place", 13),
    (Event::EntityPlace, "entity_place", 14),
    (Event::LightningStrike, "lightning_strike", 14),
    (Event::Teleport, "teleport", 14),
    (Event::EntityDie, "entity_die", 15),
    (Event::Explode, "explode", 15),
    (Event::TendrilsClicking, "sculk_sensor_tendrils_clicking", 0),
    (Event::Shriek, "shriek", 0),
];

impl Event {
    /// Its registry name, as saved.
    fn name(self) -> String {
        match self {
            Event::Resonate(n) => format!("minecraft:resonate_{n}"),
            _ => EVENTS
                .iter()
                .find(|e| e.0 == self)
                .map_or_else(String::new, |e| format!("minecraft:{}", e.1)),
        }
    }

    fn from_name(name: &str) -> Option<Event> {
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        if let Some(n) = name.strip_prefix("resonate_") {
            return n
                .parse()
                .ok()
                .filter(|n| (1..=15).contains(n))
                .map(Event::Resonate);
        }
        EVENTS.iter().find(|e| e.1 == name).map(|e| e.0)
    }

    pub(super) fn frequency(self) -> u8 {
        match self {
            Event::Resonate(n) => n,
            _ => EVENTS.iter().find(|e| e.0 == self).map_or(0, |e| e.2),
        }
    }

    /// Whether sneaking keeps it from being heard
    /// (the `ignore_vibrations_sneaking` tag).
    fn muffled_by_sneaking(self) -> bool {
        matches!(
            self,
            Event::HitGround
                | Event::ProjectileShoot
                | Event::Step
                | Event::Swim
                | Event::ItemInteractFinish
        )
    }
}

/// A player or mob, by entity ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Who {
    Player(i32),
    Mob(i32),
}

impl Who {
    /// The player or mob with entity ID `id`, if there still is one.
    pub(super) fn of(w: &World, id: i32) -> Option<Who> {
        if w.players.contains_key(&id) {
            Some(Who::Player(id))
        } else {
            w.known_mob(id).map(|_| Who::Mob(id))
        }
    }
}

/// Who or what caused an event.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Cause {
    who: Option<Who>,
    /// Whoever threw or shot what caused it: they are to blame, but their sneaking does
    /// not muffle it.
    owner: Option<Who>,
    /// The block walked on, placed, broken or changed.
    block: Option<u16>,
    /// The item dropped.
    item: Option<i32>,
}

impl Cause {
    /// Nobody in particular.
    pub(super) const NONE: Cause = Cause {
        who: None,
        owner: None,
        block: None,
        item: None,
    };

    pub(super) fn by(who: Option<Who>) -> Cause {
        Cause { who, ..Cause::NONE }
    }

    pub(super) fn player(id: i32) -> Cause {
        Cause::by(Some(Who::Player(id)))
    }

    pub(super) fn mob(id: i32) -> Cause {
        Cause::by(Some(Who::Mob(id)))
    }

    /// A projectile or item let go by `owner`.
    pub(super) fn thing_of(owner: Option<Who>) -> Cause {
        Cause {
            owner,
            ..Cause::NONE
        }
    }

    pub(super) fn with_block(self, state: u16) -> Cause {
        Cause {
            block: Some(state),
            ..self
        }
    }

    pub(super) fn with_item(self, item: i32) -> Cause {
        Cause {
            item: Some(item),
            ..self
        }
    }

    /// Who is to blame.
    pub(super) fn blamed(&self) -> Option<Who> {
        self.who.or(self.owner)
    }

    fn player_to_blame(&self) -> Option<i32> {
        [self.who, self.owner].into_iter().find_map(|w| match w {
            Some(Who::Player(id)) => Some(id),
            _ => None,
        })
    }
}

/// An event a listener picked, and how it gets there.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Signal {
    event: Event,
    at: [f64; 3],
    distance: f64,
    cause: Cause,
    /// The UUIDs of who caused it and of who let the projectile go, as saved.
    source: Option<u128>,
    owner: Option<u128>,
}

impl Signal {
    fn to_nbt(self) -> Compound {
        let mut nbt = Compound::new()
            .with("game_event", self.event.name())
            .with("distance", self.distance as f32)
            .with(
                "pos",
                self.at.iter().map(|&v| Tag::Double(v)).collect::<Vec<_>>(),
            );
        if let Some(uuid) = self.source {
            nbt.insert("source", saved_entities::uuid_ints(uuid));
        }
        if let Some(uuid) = self.owner {
            nbt.insert("projectile_owner", saved_entities::uuid_ints(uuid));
        }
        nbt
    }

    fn from_nbt(nbt: &Compound) -> Option<Signal> {
        let pos: Vec<f64> = nbt.list("pos")?.iter().filter_map(Tag::as_f64).collect();
        let at = <[f64; 3]>::try_from(pos).ok()?;
        let uuid = |key: &str| nbt.int_array(key).and_then(saved_entities::uuid_of);
        Some(Signal {
            event: Event::from_name(nbt.str("game_event")?)?,
            at,
            distance: nbt.get("distance").and_then(Tag::as_f64).unwrap_or(0.0),
            cause: Cause::NONE,
            source: uuid("source"),
            owner: uuid("projectile_owner"),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Sensor,
    Calibrated,
    Shrieker,
}

impl Kind {
    fn of(name: &str) -> Option<Kind> {
        match name {
            "minecraft:sculk_sensor" => Some(Kind::Sensor),
            "minecraft:calibrated_sculk_sensor" => Some(Kind::Calibrated),
            "minecraft:sculk_shrieker" => Some(Kind::Shrieker),
            _ => None,
        }
    }

    fn range(self) -> f64 {
        match self {
            Kind::Sensor => SENSOR_RANGE,
            Kind::Calibrated => CALIBRATED_RANGE,
            Kind::Shrieker => SHRIEKER_RANGE,
        }
    }
}

/// The block entity of a sculk sensor or shrieker: what it is listening to.
#[derive(Debug)]
pub struct Listener {
    kind: Kind,
    /// The frequency a sensor last heard, for comparators.
    last_frequency: u8,
    /// The best event of the tick it happened in, not on its way yet.
    picked: Option<(Signal, u64)>,
    /// The signal on its way, and when it gets here.
    coming: Option<(Signal, u64)>,
    /// A sensor just placed hears nothing until this tick.
    deaf_until: u64,
    /// Kept from the save of a shrieker.
    warning_level: i32,
    pub viewers: HashSet<i32>,
}

impl Listener {
    fn new(kind: Kind) -> Listener {
        Listener {
            kind,
            last_frequency: 0,
            picked: None,
            coming: None,
            deaf_until: 0,
            warning_level: 0,
            viewers: HashSet::default(),
        }
    }

    /// The block entity for a block called `name`, if it listens.
    pub fn for_block(name: &str) -> Option<Listener> {
        Kind::of(name).map(Listener::new)
    }

    /// The name it is saved under, the same as its block's.
    pub fn id(&self) -> &'static str {
        match self.kind {
            Kind::Sensor => "minecraft:sculk_sensor",
            Kind::Calibrated => "minecraft:calibrated_sculk_sensor",
            Kind::Shrieker => "minecraft:sculk_shrieker",
        }
    }

    pub fn type_id(&self) -> i32 {
        match self.kind {
            Kind::Sensor => block_entity_type::SCULK_SENSOR,
            Kind::Calibrated => block_entity_type::CALIBRATED_SCULK_SENSOR,
            Kind::Shrieker => block_entity_type::SCULK_SHRIEKER,
        }
    }

    pub fn write_nbt(&self, nbt: &mut Compound) {
        let mut selector = Compound::new().with("tick", -1i64);
        if let Some((signal, tick)) = self.picked {
            selector = Compound::new()
                .with("tick", tick as i64)
                .with("event", signal.to_nbt());
        }
        let mut listener = Compound::new();
        let mut delay = 0;
        if let Some((signal, wait)) = self.coming {
            listener.insert("event", signal.to_nbt());
            delay = wait as i32;
        }
        listener.insert("event_delay", delay);
        listener.insert("selector", selector);
        nbt.insert("listener", listener);
        if self.kind == Kind::Shrieker {
            nbt.insert("warning_level", self.warning_level);
        } else {
            nbt.insert("last_vibration_frequency", i32::from(self.last_frequency));
        }
    }

    pub fn read_nbt(id: &str, nbt: &Compound) -> Option<Listener> {
        let mut l = Listener::for_block(id)?;
        l.last_frequency = nbt
            .int("last_vibration_frequency")
            .unwrap_or(0)
            .clamp(0, 15) as u8;
        l.warning_level = nbt.int("warning_level").unwrap_or(0) as i32;
        if let Some(listener) = nbt.compound("listener") {
            if let Some(signal) = listener.compound("event").and_then(Signal::from_nbt) {
                let delay = listener.int("event_delay").unwrap_or(0).max(0) as u64;
                l.coming = Some((signal, delay));
            } else if let Some(signal) = listener
                .compound("selector")
                .and_then(|s| s.compound("event"))
                .and_then(Signal::from_nbt)
            {
                l.picked = Some((signal, 0));
            }
        }
        Some(l)
    }

    fn waiting(&self) -> bool {
        self.picked.is_some() || self.coming.is_some()
    }
}

/// Something wardens may hear.
#[derive(Debug, Clone, Copy)]
pub(super) struct Heard {
    pub event: Event,
    pub at: [f64; 3],
    pub cause: Cause,
    tick: u64,
}

/// How a player or mob was last seen moving.
#[derive(Debug, Clone, Copy)]
struct Gait {
    pos: [f64; 3],
    /// Blocks moved since the last step.
    gone: f64,
    /// When it last moved, if it was seen to.
    moved: Option<u64>,
    on_ground: bool,
    /// How far it fell.
    fallen: f64,
    in_water: bool,
    /// What a player rides, and the armour they wear.
    riding: Option<i32>,
    worn: Option<[i32; 4]>,
    seen: u64,
}

/// What this module keeps for the world.
#[derive(Debug, Default)]
pub(super) struct Vibrations {
    /// Listeners with a signal picked or on its way.
    busy: Vec<BlockPos>,
    /// Events for wardens, of this tick and the last. Empty while no warden is about.
    heard: Vec<Heard>,
    /// When a warden last had its turn.
    warden_seen: Option<u64>,
    gaits: HashMap<i32, Gait>,
    /// How many events were raised while something listened.
    raised: u64,
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

/// Whether a block makes no vibrations (wool and carpets).
fn dampens(state: u16) -> bool {
    block_has_tag(state, "minecraft:dampens_vibrations")
}

fn sensor_phase(state: u16) -> Option<&'static str> {
    prop(state, "sculk_sensor_phase")
}

/// The side of a calibrated sensor that takes its input, and gives no power: the
/// amethyst, towards the player who placed it.
pub(super) fn input_side(state: u16) -> Option<Dir> {
    if blocks::name(state) != "minecraft:calibrated_sculk_sensor" {
        return None;
    }
    facing(state).map(Dir::opposite)
}

impl World {
    /// Something happened at `at` that sculk sensors and wardens may hear.
    pub(super) fn game_event(&mut self, event: Event, at: [f64; 3], cause: Cause) {
        let warden = self
            .vibrations
            .warden_seen
            .is_some_and(|t| t + 2 > self.tick);
        let sensors = !self.block_index.is_empty(Watch::Sensor) && event.frequency() > 0;
        let shriekers =
            event == Event::TendrilsClicking && !self.block_index.is_empty(Watch::Shrieker);
        if !(warden || sensors || shriekers) {
            return;
        }
        self.vibrations.raised += 1;
        if !self.makes_vibration(event, &cause) {
            self.sneaked_past(event, at, &cause, warden);
            return;
        }
        if warden && event != Event::Flap {
            self.vibrations.heard.push(Heard {
                event,
                at,
                cause,
                tick: self.tick,
            });
        }
        if sensors {
            for pos in self
                .block_index
                .near(Watch::Sensor, at, CALIBRATED_RANGE + 1.0)
            {
                self.offer(pos, event, at, cause);
            }
        }
        if shriekers {
            for pos in self
                .block_index
                .near(Watch::Shrieker, at, SHRIEKER_RANGE + 1.0)
            {
                self.offer(pos, event, at, cause);
            }
        }
    }

    /// Something happened to the block at `pos`.
    pub(super) fn block_event_heard(&mut self, event: Event, pos: BlockPos, cause: Cause) {
        self.game_event(event, centre(pos), cause);
    }

    /// Tells a player whose sneaking alone kept a sensor, shrieker or warden near `at`
    /// from hearing an event.
    fn sneaked_past(&mut self, event: Event, at: [f64; 3], cause: &Cause, warden: bool) {
        let Some(Who::Player(id)) = cause.who else {
            return;
        };
        if !event.muffled_by_sneaking() || !self.awaits(id, "minecraft:avoid_vibration") {
            return;
        }
        if self
            .players
            .get(&id)
            .is_none_or(|p| !p.sneaking || p.mode == GAME_MODE_SPECTATOR)
        {
            return;
        }
        let cell = cell_of(at);
        let sensor = self
            .block_index
            .near(Watch::Sensor, at, CALIBRATED_RANGE + 1.0)
            .into_iter()
            .any(|pos| {
                self.loaded_block(pos)
                    .and_then(|s| Some((s, Kind::of(blocks::name(s))?)))
                    .is_some_and(|(s, kind)| {
                        Self::can_hear(s, kind)
                            && distance(centre(cell), centre(pos)) <= kind.range()
                    })
            });
        let heard = sensor
            || (warden
                && self
                    .mobs
                    .of([mobs::MobKind::Warden])
                    .map(|(_, m)| m)
                    .any(|m| {
                        m.kind == mobs::MobKind::Warden && distance(m.pos, at) <= CALIBRATED_RANGE
                    }));
        if heard {
            self.vibration_avoided(id);
        }
    }

    /// Whether who and what caused an event lets it be heard at all.
    fn makes_vibration(&self, event: Event, cause: &Cause) -> bool {
        match cause.who {
            Some(Who::Player(id)) => {
                if self.players.get(&id).is_some_and(|p| {
                    p.mode == GAME_MODE_SPECTATOR || (p.sneaking && event.muffled_by_sneaking())
                }) {
                    return false;
                }
            }
            Some(Who::Mob(id))
                if self
                    .mobs
                    .get(&id)
                    .is_some_and(|m| m.kind == mobs::MobKind::Warden) =>
            {
                return false;
            }
            _ => {}
        }
        !cause.block.is_some_and(dampens)
            && !cause.item.and_then(ItemInfo::get).is_some_and(|i| {
                levitas_registry::item_has_tag(i.name, "minecraft:dampens_vibrations")
            })
    }

    /// Whether a sensor or shrieker could take a signal now.
    fn can_hear(state: u16, kind: Kind) -> bool {
        match kind {
            // One left shrieking by a save is idle really: `wardens.rs` knows.
            Kind::Shrieker => true,
            _ => sensor_phase(state) == Some("inactive"),
        }
    }

    /// The listener at `pos` hears of an event: it takes it if it can, and if it is a
    /// better one than what it picked this tick.
    fn offer(&mut self, pos: BlockPos, event: Event, at: [f64; 3], cause: Cause) {
        let Some(state) = self.loaded_block(pos) else {
            return;
        };
        let Some(kind) = Kind::of(blocks::name(state)) else {
            return;
        };
        if !Self::can_hear(state, kind) {
            return;
        }
        let from = cell_of(at);
        // A sensor does not hear itself being placed or broken.
        if from == pos && matches!(event, Event::BlockPlace | Event::BlockDestroy) {
            return;
        }
        let away = distance(centre(from), centre(pos));
        if away > kind.range() {
            return;
        }
        if kind == Kind::Shrieker && cause.player_to_blame().is_none() {
            return;
        }
        if let Some(side) = input_side(state) {
            let wanted = self.power_from(offset(pos, side), side.opposite(), true);
            if wanted > 0 && wanted != event.frequency() {
                return;
            }
        }
        let now = self.tick;
        let entity = self
            .block_entities
            .or_insert_with(pos, || BlockEntity::Listener(Box::new(Listener::new(kind))));
        let BlockEntity::Listener(l) = entity else {
            return;
        };
        if l.coming.is_some() || l.deaf_until > now {
            return;
        }
        if let Some((picked, tick)) = l.picked {
            let better = away < picked.distance
                || (away == picked.distance && event.frequency() > picked.event.frequency());
            if tick != now || !better {
                return;
            }
        }
        if self.wool_between(from, pos) {
            return;
        }
        let signal = Signal {
            event,
            at,
            distance: away,
            cause,
            source: self.uuid_of_who(cause.who),
            owner: self.uuid_of_who(cause.owner),
        };
        if let Some(BlockEntity::Listener(l)) = self.block_entities.get_mut(&pos) {
            l.picked = Some((signal, now));
        }
        if !self.vibrations.busy.contains(&pos) {
            self.vibrations.busy.push(pos);
        }
        self.dirty.insert(pos.chunk());
    }

    fn uuid_of_who(&self, who: Option<Who>) -> Option<u128> {
        match who? {
            Who::Player(id) => self.players.get(&id).map(|p| p.profile.uuid),
            Who::Mob(id) => self.mobs.get(&id).map(|m| m.uuid),
        }
    }

    /// The player to blame for a signal; one that was saved names them by UUID.
    fn player_behind(&self, signal: &Signal) -> Option<i32> {
        signal.cause.player_to_blame().or_else(|| {
            let uuids = [signal.source, signal.owner];
            self.players
                .iter()
                .find(|(_, p)| uuids.contains(&Some(p.profile.uuid)))
                .map(|(&id, _)| id)
        })
    }

    /// Whether wool stops a vibration between the middles of two blocks. A line running
    /// exactly along an edge is only stopped when it is stopped on every side of it.
    fn wool_between(&self, from: BlockPos, to: BlockPos) -> bool {
        const NUDGE: f64 = 1e-5;
        Dir::ALL.iter().all(|d| {
            let shift = d.step().map(|v| f64::from(v) * NUDGE);
            let line = |p: BlockPos| {
                let c = centre(p);
                [0, 1, 2].map(|i| c[i] + shift[i])
            };
            self.line_meets_wool(line(from), line(to), to)
        })
    }

    /// Whether a block that stops vibrations lies on the line from `a` to `b`, not
    /// counting the block at `end`.
    fn line_meets_wool(&self, a: [f64; 3], b: [f64; 3], end: BlockPos) -> bool {
        let d = [0, 1, 2].map(|i| b[i] - a[i]);
        let mut cell = a.map(|v| v.floor() as i32);
        // Along the line (0 to 1): where each axis next enters a new block, and the
        // distance between two of those.
        let mut next = [f64::INFINITY; 3];
        let mut step = [f64::INFINITY; 3];
        for i in 0..3 {
            if d[i] != 0.0 {
                step[i] = 1.0 / d[i].abs();
                let edge = f64::from(cell[i]) + if d[i] > 0.0 { 1.0 } else { 0.0 };
                next[i] = (edge - a[i]) / d[i];
            }
        }
        for _ in 0..64 {
            let pos = BlockPos::new(cell[0], cell[1], cell[2]);
            if pos == end {
                return false;
            }
            if self
                .loaded_block(pos)
                .is_some_and(|s| block_has_tag(s, "minecraft:occludes_vibration_signals"))
            {
                return true;
            }
            let axis = (0..3)
                .min_by(|&i, &j| next[i].total_cmp(&next[j]))
                .unwrap_or(0);
            if next[axis] > 1.0 {
                return false;
            }
            cell[axis] += if d[axis] > 0.0 { 1 } else { -1 };
            next[axis] += step[axis];
        }
        false
    }

    /// Signals set off and arrive.
    fn tick_listeners(&mut self) {
        let now = self.tick;
        for pos in std::mem::take(&mut self.vibrations.busy) {
            if !self.chunks.contains_key(&pos.chunk()) {
                continue;
            }
            let Some(BlockEntity::Listener(l)) = self.block_entities.get_mut(&pos) else {
                continue;
            };
            let mut arrived = None;
            if let Some((signal, wait)) = &mut l.coming {
                if *wait > 1 {
                    *wait -= 1;
                } else {
                    arrived = Some(*signal);
                    l.coming = None;
                }
            } else if let Some((signal, tick)) = l.picked {
                // Picked for good once its tick is over.
                if tick < now {
                    l.picked = None;
                    let wait = signal.distance.floor() as u64;
                    if wait == 0 {
                        arrived = Some(signal);
                    } else {
                        l.coming = Some((signal, wait));
                        self.show_signal(signal.at, pos, wait as i32);
                    }
                }
            }
            if let Some(signal) = arrived {
                self.signal_arrives(pos, signal);
            }
            let waiting = matches!(
                self.block_entities.get(&pos),
                Some(BlockEntity::Listener(l)) if l.waiting()
            );
            if waiting && !self.vibrations.busy.contains(&pos) {
                self.vibrations.busy.push(pos);
            }
            self.dirty.insert(pos.chunk());
        }
    }

    /// The particle travelling from `at` to the listener.
    fn show_signal(&mut self, at: [f64; 3], to: BlockPos, ticks: i32) {
        self.broadcast(
            Writer::packet(clientbound::LEVEL_PARTICLES)
                .varint(levitas_registry::particle::VIBRATION)
                .varint(0) // towards a block
                .position(to)
                .varint(ticks)
                .bool(false) // override limiter
                .bool(false) // always show
                .f64(at[0])
                .f64(at[1])
                .f64(at[2])
                .f32(0.0)
                .f32(0.0)
                .f32(0.0)
                .f32(0.0)
                .f32(0.0)
                .f32(0.0)
                .varint(1)
                .varint(0),
            None,
        );
    }

    fn signal_arrives(&mut self, pos: BlockPos, signal: Signal) {
        let Some(state) = self.loaded_block(pos) else {
            return;
        };
        let Some(kind) = Kind::of(blocks::name(state)) else {
            return;
        };
        if !Self::can_hear(state, kind) {
            return;
        }
        if kind == Kind::Shrieker {
            if let Some(player) = self.player_behind(&signal) {
                super::wardens::sensor_clicked(self, pos, player);
            }
            return;
        }
        let frequency = signal.event.frequency();
        if let Some(BlockEntity::Listener(l)) = self.block_entities.get_mut(&pos) {
            l.last_frequency = frequency;
        }
        let power = 15 - (15.0 / kind.range() * signal.distance).floor() as i32;
        let active = with(
            with(state, "power", &power.max(1).to_string()),
            "sculk_sensor_phase",
            "active",
        );
        self.set_block(pos, active);
        let ticks = match kind {
            Kind::Calibrated => CALIBRATED_ACTIVE_TICKS,
            _ => ACTIVE_TICKS,
        };
        self.schedule(pos, active, ticks);
        if prop(state, "waterlogged") != Some("true") {
            let pitch = self.rng.f64() as f32 * 0.2 + 0.8;
            self.play_sound_at(
                "minecraft:block.sculk_sensor.clicking",
                centre(pos),
                1.0,
                pitch,
                None,
            );
        }
        // Whoever made the vibration is to blame for the click as well.
        let cause = Cause {
            owner: self
                .player_behind(&signal)
                .map(Who::Player)
                .or(signal.cause.blamed()),
            ..Cause::NONE
        };
        self.block_event_heard(Event::TendrilsClicking, pos, cause);
        for dir in Dir::ALL {
            let beside = offset(pos, dir);
            if self
                .loaded_block(beside)
                .is_some_and(|s| block_has_tag(s, "minecraft:vibration_resonators"))
            {
                self.block_event_heard(Event::Resonate(frequency), beside, cause);
                // The wiki gives no pitch: an octave over the 15 frequencies.
                let pitch = 2f32.powf((f32::from(frequency) - 8.0) / 14.0);
                self.play_sound_at(
                    "minecraft:block.amethyst_block.resonate",
                    centre(beside),
                    1.0,
                    pitch,
                    None,
                );
            }
        }
    }

    /// The frequency a comparator reads from an active sensor, 0 from an idle one.
    pub(super) fn sensor_signal(&self, pos: BlockPos, state: u16) -> u8 {
        if sensor_phase(state) != Some("active") {
            return 0;
        }
        match self.block_entities.get(&pos) {
            Some(BlockEntity::Listener(l)) => l.last_frequency,
            _ => 0,
        }
    }

    /// A warden is about: events are kept for it from now on.
    pub(super) fn warden_listens(&mut self) {
        self.vibrations.warden_seen = Some(self.tick);
    }

    /// What wardens may have heard since their last turn.
    pub(super) fn heard_by_wardens(&self) -> &[Heard] {
        &self.vibrations.heard
    }

    /// Whether steps in this chunk could be heard.
    fn worth_listening(&self, chunk: (i32, i32), warden: bool) -> bool {
        warden
            || (-1..=1).any(|dx| {
                (-1..=1).any(|dz| {
                    self.block_index
                        .in_chunk(Watch::Sensor, (chunk.0 + dx, chunk.1 + dz))
                        .is_some()
                })
            })
    }

    /// Watches players and mobs move, for their steps, strokes, landings and splashes.
    fn tick_gaits(&mut self) {
        let now = self.tick;
        let warden = self.vibrations.warden_seen.is_some_and(|t| t + 2 > now);
        if self.block_index.is_empty(Watch::Sensor) && !warden {
            if !self.vibrations.gaits.is_empty() {
                self.vibrations.gaits.clear();
            }
            return;
        }
        let mut gaits = std::mem::take(&mut self.vibrations.gaits);
        let mut events: Vec<(Event, [f64; 3], Cause)> = Vec::new();
        {
            let mut watch = |who: Who, pos: [f64; 3], on_ground: Option<bool>, riding: bool| {
                let (Who::Player(id) | Who::Mob(id)) = who;
                let cell = cell_of([pos[0], pos[1] + 0.01, pos[2]]);
                if !self.worth_listening(cell.chunk(), warden) {
                    return;
                }
                let here = self.loaded_block(cell).unwrap_or(block::AIR);
                let below = self
                    .loaded_block(cell_of([pos[0], pos[1] - 0.2, pos[2]]))
                    .unwrap_or(block::AIR);
                let in_water = fluid_at(here).is_some_and(|f| f.fluid == Fluid::Water);
                let on_ground = on_ground.unwrap_or(false)
                    || (matches!(who, Who::Player(_)) && !collision_boxes(below).is_empty());
                let cause = Cause::by(Some(who));
                let Some(g) = gaits.get_mut(&id) else {
                    gaits.insert(
                        id,
                        Gait {
                            pos,
                            gone: 0.0,
                            moved: None,
                            on_ground,
                            fallen: 0.0,
                            in_water,
                            riding: None,
                            worn: None,
                            seen: now,
                        },
                    );
                    return;
                };
                g.seen = now;
                let across = (pos[0] - g.pos[0]).hypot(pos[2] - g.pos[2]);
                let down = g.pos[1] - pos[1];
                g.pos = pos;
                if riding || across.hypot(down) > 10.0 {
                    // A ride moves for them; a leap this long is a teleport.
                    g.gone = 0.0;
                    g.fallen = 0.0;
                    g.on_ground = on_ground;
                    g.in_water = in_water;
                    return;
                }
                // Carpet underfoot is in the block they stand in.
                let floor = if dampens(here) { here } else { below };
                if in_water && !g.in_water && (down > 0.0 || across > 0.0) {
                    events.push((Event::Splash, pos, cause));
                }
                if in_water {
                    g.fallen = 0.0;
                } else if down > 0.0 && !g.on_ground {
                    g.fallen += down;
                }
                if on_ground && !g.on_ground {
                    if g.fallen > 0.0 {
                        events.push((Event::HitGround, pos, cause.with_block(floor)));
                    }
                    g.fallen = 0.0;
                }
                g.on_ground = on_ground;
                g.in_water = in_water;
                let moved = if in_water { across.hypot(down) } else { across };
                if moved > 1e-3 && (on_ground || in_water) {
                    if g.moved.is_none_or(|t| t + STILL_TICKS < now) {
                        g.gone = STEP_LENGTH; // setting off
                    }
                    g.moved = Some(now);
                    g.gone += moved;
                    if g.gone >= STEP_LENGTH {
                        g.gone = 0.0;
                        if in_water && !on_ground {
                            events.push((Event::Swim, pos, cause));
                        } else {
                            events.push((Event::Step, pos, cause.with_block(floor)));
                        }
                    }
                }
            };
            for (&id, p) in &self.players {
                if p.alive && p.mode != GAME_MODE_SPECTATOR {
                    watch(
                        Who::Player(id),
                        p.pos,
                        Some(p.on_ground && !p.gliding),
                        p.riding.is_some(),
                    );
                }
            }
            for (&id, m) in &self.mobs {
                if m.alive() && m.kind != mobs::MobKind::Warden {
                    watch(
                        Who::Mob(id),
                        m.pos,
                        Some(m.on_ground_now()),
                        m.vehicle.is_some(),
                    );
                }
            }
            // Getting on and off, and putting armour on or taking it off.
            for (id, p) in &self.players {
                let Some(g) = gaits.get_mut(id) else {
                    continue;
                };
                let cause = Cause::player(*id);
                if g.riding != p.riding {
                    let event = if p.riding.is_some() {
                        Event::EntityMount
                    } else {
                        Event::EntityDismount
                    };
                    events.push((event, p.pos, cause));
                    g.riding = p.riding;
                }
                let worn = [5, 6, 7, 8].map(|s: usize| {
                    let piece = p.inventory.slots[s];
                    if piece.is_empty() {
                        -1
                    } else {
                        piece.item
                    }
                });
                if let Some(old) = g.worn.replace(worn) {
                    for (old, new) in old.into_iter().zip(worn) {
                        if new >= 0 && old != new {
                            events.push((Event::Equip, p.pos, cause));
                        } else if new < 0 && old >= 0 {
                            events.push((Event::Unequip, p.pos, cause));
                        }
                    }
                }
            }
            if now.is_multiple_of(GLIDE_TICKS) {
                for (&id, p) in &self.players {
                    if p.alive && p.gliding {
                        events.push((Event::ElytraGlide, p.pos, Cause::player(id)));
                    }
                }
                for (&id, m) in self.mobs.of([mobs::MobKind::Bat]) {
                    if m.kind == mobs::MobKind::Bat && m.alive() && !m.on_ground_now() {
                        events.push((Event::Flap, m.pos, Cause::mob(id)));
                    }
                }
            }
        }
        gaits.retain(|_, g| g.seen == now);
        self.vibrations.gaits = gaits;
        for (event, at, cause) in events {
            self.game_event(event, at, cause);
        }
    }
}

/// Runs the listeners and watches for steps. Called by `wardens.rs` each tick, which
/// needs both.
pub(super) fn tick(w: &mut World) {
    let now = w.tick;
    w.vibrations.heard.retain(|h| h.tick + 1 > now);
    w.tick_gaits();
    if !w.vibrations.busy.is_empty() {
        w.tick_listeners();
    }
}

/// A sensor's scheduled tick: after being active it rests, after resting it listens.
pub(super) fn scheduled_tick(w: &mut World, pos: BlockPos, state: u16) -> bool {
    let Some(phase) = sensor_phase(state) else {
        return false;
    };
    let quiet = with(state, "power", "0");
    match phase {
        "active" => {
            let resting = with(quiet, "sculk_sensor_phase", "cooldown");
            w.set_block(pos, resting);
            w.schedule(pos, resting, COOLDOWN_TICKS);
            if prop(state, "waterlogged") != Some("true") {
                let pitch = w.rng.f64() as f32 * 0.2 + 0.8;
                w.play_sound_at(
                    "minecraft:block.sculk_sensor.clicking_stop",
                    centre(pos),
                    1.0,
                    pitch,
                    None,
                );
            }
        }
        "cooldown" => w.set_block(pos, with(quiet, "sculk_sensor_phase", "inactive")),
        _ => {}
    }
    true
}

/// A player put a block down. A sensor rests before it hears anything.
pub(super) fn block_placed(w: &mut World, player: i32, pos: BlockPos, state: u16) {
    let cause = Cause::player(player).with_block(state);
    w.block_event_heard(Event::BlockPlace, pos, cause);
    let now = w.tick;
    if let Some(BlockEntity::Listener(l)) = w.block_entities.get_mut(&pos) {
        l.deaf_until = now + COOLDOWN_TICKS;
    }
}

/// Runs `act`, a player using the block at `pos`, and lets a change of that block be
/// heard when nothing about it was yet (a cake eaten, a lectern given a book, copper
/// waxed, ...).
pub(super) fn using_block(
    w: &mut World,
    player: i32,
    hand: i32,
    pos: BlockPos,
    act: impl FnOnce(&mut World),
) {
    let before = (w.loaded_block(pos), w.vibrations.raised);
    let bone_meal = w.players.get(&player).is_some_and(|p| {
        p.inventory.slots[p.hand_slot(hand)]
            .info()
            .is_some_and(|i| i.name == "minecraft:bone_meal")
    });
    act(w);
    let (Some(old), Some(new)) = (before.0, w.loaded_block(pos)) else {
        return;
    };
    if old == new || before.1 != w.vibrations.raised {
        return;
    }
    let level = |s: u16| {
        let name = blocks::name(s);
        name.ends_with("cauldron").then(|| match prop(s, "level") {
            Some(l) => l.parse::<i32>().unwrap_or(0),
            None if name == "minecraft:cauldron" => 0,
            None => 3,
        })
    };
    // Repeaters and comparators change their setting unheard.
    let event = match (blocks::name(old), level(old), level(new)) {
        ("minecraft:repeater" | "minecraft:comparator", ..) => return,
        (_, Some(a), Some(b)) if b > a => Event::FluidPlace,
        (_, Some(_), Some(_)) => Event::FluidPickup,
        _ if bone_meal => Event::ItemInteractFinish,
        _ => Event::BlockChange,
    };
    w.block_event_heard(event, pos, Cause::player(player));
}

/// A player stopped using what they held: a bow, a shield, a spyglass.
pub(super) fn item_let_go(w: &mut World, player: i32) {
    let Some(p) = w.players.get(&player) else {
        return;
    };
    if p.drawing.is_some() || p.blocking.is_some() || p.using_spyglass.is_some() {
        let at = p.pos;
        w.game_event(Event::ItemInteractFinish, at, Cause::player(player));
    }
}

/// A player ate or drank up an item. Milk makes no vibration of its own.
pub(super) fn consumed(w: &mut World, player: i32, item: i32) {
    let Some(at) = w.players.get(&player).map(|p| p.pos) else {
        return;
    };
    w.game_event(Event::ItemInteractFinish, at, Cause::player(player));
    let event = match ItemInfo::get(item).map_or("", |i| i.name) {
        "minecraft:milk_bucket" => return,
        "minecraft:potion" | "minecraft:ominous_bottle" => Event::Drink,
        _ => Event::Eat,
    };
    w.game_event(event, at, Cause::player(player));
}

/// A door, trapdoor or gate opened or closed.
pub(super) fn opened(w: &mut World, player: Option<i32>, pos: BlockPos, open: bool) {
    let event = if open {
        Event::BlockOpen
    } else {
        Event::BlockClose
    };
    w.block_event_heard(event, pos, Cause::by(player.map(Who::Player)));
}

/// A player used a button or lever.
pub(super) fn switched(w: &mut World, player: i32, pos: BlockPos, on: bool) {
    let event = if on {
        Event::BlockActivate
    } else {
        Event::BlockDeactivate
    };
    w.block_event_heard(event, pos, Cause::player(player));
}

/// A player opened or closed a chest, barrel or shulker box.
pub(super) fn container_used(w: &mut World, player: i32, pos: Option<BlockPos>, open: bool) {
    let Some((pos, state)) = pos.and_then(|p| Some((p, w.loaded_block(p)?))) else {
        return;
    };
    let lid = blocks::is_chest(state)
        || block_has_tag(state, "minecraft:shulker_boxes")
        || matches!(
            blocks::name(state),
            "minecraft:barrel" | "minecraft:ender_chest"
        );
    if lid {
        let event = if open {
            Event::ContainerOpen
        } else {
            Event::ContainerClose
        };
        w.block_event_heard(event, pos, Cause::player(player));
    }
}

/// A block lost its support. Rails and redstone on the floor go unheard.
pub(super) fn popped(w: &mut World, pos: BlockPos, state: u16) {
    if block_has_tag(state, "minecraft:rails")
        || matches!(
            blocks::name(state),
            "minecraft:redstone_wire" | "minecraft:repeater" | "minecraft:comparator"
        )
    {
        return;
    }
    w.block_event_heard(Event::BlockDestroy, pos, Cause::NONE.with_block(state));
}

/// `shooter` (0: nobody) shot or threw something from `at`.
pub(super) fn shot(w: &mut World, shooter: i32, at: [f64; 3]) {
    let who = Who::of(w, shooter);
    w.game_event(Event::ProjectileShoot, at, Cause::by(who));
}

/// A mob did something worth hearing: it shook, rolled up, dug, roared.
pub(super) fn acted(w: &mut World, mob: i32, at: [f64; 3]) {
    w.game_event(Event::EntityAction, at, Cause::mob(mob));
}

/// A player (0: a dispenser) sheared something at `at`.
pub(super) fn sheared(w: &mut World, player: i32, at: [f64; 3]) {
    let who = Who::of(w, player);
    w.game_event(Event::Shear, at, Cause::by(who));
}

/// A player fed or handled a mob at `at`.
pub(super) fn interacted(w: &mut World, player: i32, at: [f64; 3]) {
    w.game_event(Event::EntityInteract, at, Cause::player(player));
}

/// An entity was put into the world with an item.
pub(super) fn entity_placed(w: &mut World, player: Option<i32>, at: [f64; 3]) {
    w.game_event(Event::EntityPlace, at, Cause::by(player.map(Who::Player)));
}

/// A vehicle, armour stand or item frame broke, or a firework burst.
pub(super) fn entity_gone(w: &mut World, at: [f64; 3]) {
    w.game_event(Event::EntityDie, at, Cause::NONE);
}

/// Armour (or whatever else) was put on an armour stand or player at `at`, or taken off
/// a stand.
pub(super) fn worn(w: &mut World, player: Option<i32>, at: [f64; 3], on: bool) {
    let event = if on { Event::Equip } else { Event::Unequip };
    w.game_event(event, at, Cause::by(player.map(Who::Player)));
}

/// A block or item frame at `pos` changed: a dispenser waxed it, a player turned what
/// is in it.
pub(super) fn changed(w: &mut World, player: Option<i32>, pos: BlockPos) {
    w.block_event_heard(Event::BlockChange, pos, Cause::by(player.map(Who::Player)));
}

/// A player milked an animal or bottled honey at `at`.
pub(super) fn milked(w: &mut World, player: i32, at: [f64; 3]) {
    w.game_event(Event::FluidPickup, at, Cause::player(player));
}

/// A player filled or emptied a bucket or bottle at `pos`.
pub(super) fn fluid_moved(w: &mut World, player: i32, pos: BlockPos, picked_up: bool) {
    let event = if picked_up {
        Event::FluidPickup
    } else {
        Event::FluidPlace
    };
    w.block_event_heard(event, pos, Cause::player(player));
}

/// A player broke a block.
pub(super) fn block_broken(w: &mut World, player: i32, pos: BlockPos, state: u16) {
    let cause = Cause::player(player).with_block(state);
    w.block_event_heard(Event::BlockDestroy, pos, cause);
}

/// A chunk came into memory: signals saved on their way go on.
pub(super) fn chunk_loaded(w: &mut World, chunk: (i32, i32)) {
    for kind in [Watch::Sensor, Watch::Shrieker] {
        let Some(here) = w.block_index.in_chunk(kind, chunk) else {
            continue;
        };
        for pos in here {
            let waiting = matches!(
                w.block_entities.get(pos),
                Some(BlockEntity::Listener(l)) if l.waiting()
            );
            if waiting && !w.vibrations.busy.contains(pos) {
                w.vibrations.busy.push(*pos);
            }
        }
    }
}

impl Shares for Vibrations {
    fn share(&mut self, route: &Route) -> Vec<Self> {
        let busy = share_list(&mut self.busy, route, |&pos| route.block(pos));
        let heard = share_list(&mut self.heard, route, |h| route.point(h.at));
        let lists = busy.into_iter().zip(heard);
        lists
            .map(|(busy, heard)| Self {
                busy,
                heard,
                warden_seen: self.warden_seen,
                ..Self::default()
            })
            .collect()
    }

    fn rejoin(&mut self, part: Self) {
        self.busy.extend(part.busy);
        self.heard.extend(part.heard);
        self.warden_seen = self.warden_seen.max(part.warden_seen);
        self.raised += part.raised;
    }
}
