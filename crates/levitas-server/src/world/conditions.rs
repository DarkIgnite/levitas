//! Tests of entities, places and damage as data packs write them, after the Minecraft
//! Wiki's "Predicate", "Entity predicate" (Predicate § Entity properties) and "Damage
//! type predicate" pages. Shared by advancements, loot tables and commands; tests of
//! items alone are in [`crate::predicates`].
//!
//! An entity is tested through a [`Subject`], a copy of what can be asked about it: mobs
//! are out of the world's map during their own turn, killed ones are gone after it, and
//! dragons and crystals never were in it. Subjects are only made once something open asks
//! for them.
//!
//! What a predicate asks that Levitas does not know fails, so nothing is granted by
//! mistake.

use levitas_world::hash::HashMap;
use std::cell::{Cell, OnceCell};
use std::sync::{mpsc, Arc};

use levitas_nbt::Tag;
use levitas_registry::{stat_type, TagRegistry};

use super::mobs::{Mob, MobKind};
use super::predicates::Asking;
use super::regions::{share_map, Route, Shares};
use super::*;
use crate::components::{entry_id, entry_name, full_id, set_contains};
use crate::predicates::{self, in_range, range};

/// How wide and high a player is.
const PLAYER_SIZE: (f64, f64) = (0.6, 1.8);
/// How far a player's look reaches, for `looking_at`.
const LOOK_RANGE: f64 = 100.0;
/// The most chunk columns whose structures are remembered.
const REMEMBERED: usize = 4096;

/// The slots `equipment` asks about, in the order of [`Subject::equipment`].
const WORN: [&str; 8] = [
    "mainhand", "offhand", "head", "chest", "legs", "feet", "body", "saddle",
];

/// The dye colours, by number.
const DYES: &[&str] = &[
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

/// Boxes of structure pieces near a chunk, by structure (see [`World::in_structure`]).
#[derive(Default)]
pub struct StructureSpots {
    known: HashMap<(i32, i32), Vec<(String, Pieces)>>,
    /// Finds structures beside the ticks, once somebody asked who can wait.
    finder: Option<Finder>,
    /// What it is at.
    asked: HashSet<Spot>,
    /// Whether who asks now can wait: then what is not known yet counts as not there.
    patient: bool,
    /// Whether that happened.
    missed: bool,
    /// Whether these are those of a part of a world, whose questions wait until the finder
    /// is at hand.
    away: bool,
    asked_away: Vec<Spot>,
}

/// A structure by name, and the chunk it is wanted near.
type Spot = (String, (i32, i32));

/// A thread that works out where structures are.
struct Finder {
    jobs: mpsc::Sender<Spot>,
    found: mpsc::Receiver<(Spot, Option<Pieces>)>,
}

/// So much the finder may have to do; what comes on top is asked again another time.
const MOST_ASKED: usize = 256;

impl Finder {
    fn start(terrain: Arc<dyn Terrain>) -> Finder {
        let (jobs, queue) = mpsc::channel::<Spot>();
        let (done, found) = mpsc::channel();
        std::thread::Builder::new()
            .name("levitas-find".to_owned())
            .spawn(move || {
                for (name, chunk) in queue {
                    let pieces = pieces_near(&*terrain, &name, chunk);
                    if done.send(((name, chunk), pieces)).is_err() {
                        return;
                    }
                }
            })
            .expect("finding thread starts");
        Finder { jobs, found }
    }
}

/// The pieces of a structure that reach into a chunk. `None` if that is not known yet.
fn pieces_near(terrain: &dyn Terrain, name: &str, (cx, cz): (i32, i32)) -> Option<Pieces> {
    let mut pieces = terrain.structure_pieces(name, cx, cz)?;
    pieces.retain(|[lo, hi]| {
        lo[0] <= cx * 16 + 15 && hi[0] >= cx * 16 && lo[2] <= cz * 16 + 15 && hi[2] >= cz * 16
    });
    Some(pieces)
}

impl StructureSpots {
    fn keep(&mut self, (name, chunk): Spot, pieces: Pieces) {
        if self.known.len() >= REMEMBERED {
            self.known.clear();
        }
        self.known.entry(chunk).or_default().push((name, pieces));
    }

    /// Has a structure looked for that somebody can wait for.
    fn ask(&mut self, spot: Spot, terrain: &Arc<dyn Terrain>) {
        self.missed = true;
        if self.away {
            return self.asked_away.push(spot);
        }
        if self.asked.len() >= MOST_ASKED || self.asked.contains(&spot) {
            return;
        }
        let finder = self
            .finder
            .get_or_insert_with(|| Finder::start(Arc::clone(terrain)));
        if finder.jobs.send(spot.clone()).is_ok() {
            self.asked.insert(spot);
        }
    }

    /// Takes in what was found meanwhile.
    fn take_in(&mut self) {
        let found = self.finder.iter().flat_map(|f| f.found.try_iter());
        for (spot, pieces) in found.collect::<Vec<_>>() {
            self.asked.remove(&spot);
            if let Some(pieces) = pieces {
                self.keep(spot, pieces);
            }
        }
    }
}

/// Structure pieces: each one's lowest and highest block.
type Pieces = Vec<[[i32; 3]; 2]>;

/// What can be asked about an entity.
#[derive(Clone, Default)]
pub struct Subject {
    /// Its entity ID, 0 for one that is only told of.
    pub id: i32,
    /// The registry ID of its type.
    pub kind: i32,
    pub pos: [f64; 3],
    /// Blocks per tick.
    pub vel: [f64; 3],
    pub fall_distance: f64,
    pub baby: bool,
    /// Whether it is a living thing: `is_baby` is not asked of others.
    pub ages: bool,
    pub on_fire: bool,
    pub sneaking: bool,
    pub sprinting: bool,
    pub swimming: bool,
    pub on_ground: bool,
    pub flying: bool,
    pub gliding: bool,
    /// What it holds and wears, as [`WORN`] lists it.
    pub equipment: [Stack; 8],
    pub effects: Vec<super::effects::ActiveEffect>,
    /// Its saved form, for `nbt` and what the kinds have of their own.
    pub nbt: levitas_nbt::Compound,
    pub vehicle: Option<Box<Subject>>,
    pub passengers: Vec<Subject>,
    /// Lightning only: the fires it lit, and what it struck.
    pub fires: i32,
    pub struck: Vec<Subject>,
    /// Bobbers only: whether it floats in open water.
    pub open_water: bool,
    /// Raiders only: whether it leads a patrol, and whether it is part of a raid.
    pub captain: bool,
    pub raiding: bool,
}

impl Subject {
    /// An entity of which only the type and the place are known.
    pub fn of(kind: i32, pos: [f64; 3]) -> Subject {
        Subject {
            kind,
            pos,
            ..Subject::default()
        }
    }

    /// An entity by its type's name, at `pos`.
    pub fn named(name: &str, pos: [f64; 3]) -> Subject {
        Subject::of(entry_id("minecraft:entity_type", name).unwrap_or(-1), pos)
    }

    pub fn mob(id: i32, mob: &Mob) -> Subject {
        let gear = |slot| super::equipment::get(mob, slot);
        let held = match mob.kind {
            MobKind::Fox => super::foxes::held(mob),
            _ => gear(super::equipment::MAIN_HAND),
        };
        Subject {
            id,
            kind: mob.kind.entity_type(),
            pos: mob.pos,
            vel: mob.vel,
            fall_distance: mob.fall_distance,
            baby: mob.age < 0,
            ages: true,
            on_fire: mob.fire_ticks > 0,
            on_ground: mob.on_ground,
            equipment: [
                held,
                gear(super::equipment::OFF_HAND),
                if super::equipment::wears_banner(mob) {
                    super::equipment::ominous_banner()
                } else {
                    gear(super::equipment::HEAD)
                },
                gear(super::equipment::CHEST),
                gear(super::equipment::LEGS),
                gear(super::equipment::FEET),
                super::wolf_armor::worn(mob),
                Stack::EMPTY,
            ],
            effects: mob.effects.clone(),
            nbt: mob.to_nbt(),
            captain: mob.is_patrol_leader,
            raiding: mob.raid_id.is_some(),
            ..Subject::default()
        }
        .with_saved_gear()
    }

    /// Takes the body and saddle slots from the saved form where nothing else had them
    /// (horses, llamas, nautiluses, happy ghasts, ...).
    fn with_saved_gear(mut self) -> Subject {
        for (slot, name) in WORN.iter().enumerate() {
            if self.equipment[slot].is_empty() {
                if let Some(saved) = self
                    .nbt
                    .compound("equipment")
                    .and_then(|e| e.compound(name))
                {
                    self.equipment[slot] = Stack::from_nbt(saved);
                }
            }
        }
        self
    }

    fn player(id: i32, p: &Player) -> Subject {
        let slot = |s: usize| p.inventory.slots[s];
        Subject {
            id,
            kind: entity_type::PLAYER,
            pos: p.pos,
            vel: p.step.0,
            fall_distance: p.fall_distance,
            on_fire: p.fire_ticks > 0,
            sneaking: p.sneaking,
            sprinting: p.sprinting,
            swimming: p.swimming,
            ages: true,
            on_ground: p.on_ground,
            flying: p.flying || p.gliding,
            gliding: p.gliding,
            equipment: [
                p.inventory.held(p.held),
                slot(OFFHAND),
                slot(5),
                slot(6),
                slot(7),
                slot(8),
                Stack::EMPTY,
                Stack::EMPTY,
            ],
            effects: p.effects.clone(),
            ..Subject::default()
        }
    }

    /// A component of the entity, as `components` in an entity predicate asks for it:
    /// the variants and colours kinds have.
    fn component(&self, name: &str) -> Option<Tag> {
        if name == "minecraft:custom_name" {
            return self.nbt.get("CustomName").cloned();
        }
        let own = entry_name("minecraft:entity_type", self.kind)?;
        let (of, what) = name.split_once('/')?;
        // Tropical fish and villagers have several, the zombie kinds share the names.
        let shared = matches!(
            (own, of),
            ("minecraft:zombie_villager", "minecraft:villager")
                | ("minecraft:trader_llama", "minecraft:llama")
        );
        if own != of && !shared {
            return None;
        }
        let n = &self.nbt;
        let named = |names: &[&str], key: &str| {
            let i = usize::try_from(n.int(key)?).ok()?;
            Some(Tag::String((*names.get(i)?).to_owned()))
        };
        let dye = |key: &str| named(DYES, key);
        match (of.strip_prefix("minecraft:")?, what) {
            ("wolf" | "cat", "collar") => dye("CollarColor"),
            ("sheep" | "shulker", "color") => dye("Color"),
            ("fox" | "mooshroom", "variant") => n.get("Type").cloned(),
            ("rabbit", "variant") => match n.int("RabbitType")? {
                99 => Some(Tag::String("evil".to_owned())),
                _ => named(
                    &["brown", "white", "black", "white_splotched", "gold", "salt"],
                    "RabbitType",
                ),
            },
            ("parrot", "variant") => named(
                &["red_blue", "blue", "green", "yellow_blue", "gray"],
                "Variant",
            ),
            ("llama", "variant") => named(&["creamy", "white", "brown", "gray"], "Variant"),
            ("axolotl", "variant") => named(&["lucy", "wild", "gold", "cyan", "blue"], "Variant"),
            ("horse", "variant") => {
                let i = usize::try_from(n.int("Variant")? & 0xFF).ok()?;
                let names = [
                    "white",
                    "creamy",
                    "chestnut",
                    "brown",
                    "black",
                    "gray",
                    "dark_brown",
                ];
                Some(Tag::String((*names.get(i)?).to_owned()))
            }
            ("salmon", "size") => n.get("type").cloned(),
            ("villager", "variant") => n.compound("VillagerData")?.get("type").cloned(),
            (_, "variant" | "sound_variant") => n.get(what).cloned(),
            _ => None,
        }
    }
}

/// Damage as `damage` in a criterion asks about it, and `damage_source_properties`.
#[derive(Clone, Default)]
pub struct Harm {
    /// The damage type (`minecraft:arrow`, ...).
    pub kind: String,
    /// What hit (an arrow) and who is behind it (the archer).
    pub direct: Option<Subject>,
    pub source: Option<Subject>,
    /// Before anything softened it, and what was left.
    pub dealt: f32,
    pub taken: f32,
    pub blocked: bool,
}

/// An entity that is looked up once it is asked about.
pub(super) struct Late<'a> {
    world: &'a World,
    id: i32,
    found: OnceCell<Option<Subject>>,
}

impl<'a> Late<'a> {
    pub(super) fn new(world: &'a World, id: i32) -> Late<'a> {
        let found = OnceCell::new();
        Late { world, id, found }
    }

    /// Without who rides it and what it rides, which are looked up where they are asked for.
    fn get(&self) -> Option<&Subject> {
        let find = || self.world.lone_subject(self.id);
        self.found.get_or_init(find).as_ref()
    }
}

/// What a condition can ask about, as far as there is any. The rest fails.
#[derive(Default)]
pub struct Asked<'a> {
    /// The entities by their names in conditions.
    pub this: Option<&'a Subject>,
    /// `this` where it is only looked up if a condition is about it.
    pub(super) late: Option<&'a Late<'a>>,
    pub attacker: Option<&'a Subject>,
    pub direct_attacker: Option<&'a Subject>,
    pub killed_by_player: Option<&'a Subject>,
    pub interacting: Option<&'a Subject>,
    pub origin: Option<[f64; 3]>,
    /// The block asked about, where it is not what the world has at the origin now.
    pub state: Option<u16>,
    pub tool: Option<Stack>,
    pub harm: Option<&'a Harm>,
    pub explosion_radius: Option<f32>,
    pub enchantment_active: Option<bool>,
    /// Seeds the random conditions.
    pub dice: Cell<u64>,
}

impl Asked<'_> {
    pub(super) fn roll(&self) -> f64 {
        let mut rng = Rng::new(self.dice.get());
        let roll = rng.f64();
        self.dice.set(rng.next_u64());
        roll
    }

    pub(super) fn entity(&self, name: &str) -> Option<&Subject> {
        match name {
            "this" => self.this.or_else(|| self.late?.get()),
            "attacker" | "killer" => self.attacker,
            "direct_attacker" | "direct_killer" => self.direct_attacker,
            "attacking_player" | "killer_player" => self.killed_by_player,
            "interacting_entity" => self.interacting,
            _ => None,
        }
    }
}

/// A whole number property against `value` or `{min, max}`.
fn state_property(state: u16, name: &str, want: &Tag) -> bool {
    let Some(has) = crate::blocks::prop(state, name) else {
        return false;
    };
    match want {
        Tag::String(s) => s == has,
        Tag::Compound(c) => {
            let Ok(n) = has.parse::<f64>() else {
                return false;
            };
            let bound = |key: &str| match c.get(key) {
                Some(Tag::String(s)) => s.parse::<f64>().ok(),
                Some(t) => t.as_f64(),
                None => None,
            };
            bound("min").is_none_or(|m| n >= m) && bound("max").is_none_or(|m| n <= m)
        }
        // `true` and `4` written without quotes.
        other => other.as_f64().is_some_and(|n| match has {
            "true" => n == 1.0,
            "false" => n == 0.0,
            _ => has.parse() == Ok(n),
        }),
    }
}

/// Whether a block state has the properties asked for.
pub fn state_passes(state: u16, want: &Tag) -> bool {
    want.as_compound()
        .is_some_and(|w| w.iter().all(|(name, v)| state_property(state, name, v)))
}

/// The `blocks` and `state` of a block predicate.
fn block_passes(p: &levitas_nbt::Compound, state: u16) -> bool {
    p.get("blocks")
        .is_none_or(|set| set_contains("minecraft:block", set, crate::blocks::name(state)))
        && p.get("state").is_none_or(|want| state_passes(state, want))
}

fn distance_passes(p: &levitas_nbt::Compound, from: [f64; 3], to: [f64; 3]) -> bool {
    let d = [0, 1, 2].map(|i| (to[i] - from[i]).abs());
    p.iter().all(|(key, want)| {
        let value = match key {
            "absolute" => (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt(),
            "horizontal" => d[0].hypot(d[2]),
            "x" => d[0],
            "y" => d[1],
            "z" => d[2],
            _ => return false,
        };
        range(want, value)
    })
}

/// Whether the distance between two points passes a distance predicate.
pub fn distance(p: &Tag, from: [f64; 3], to: [f64; 3]) -> bool {
    p.as_compound()
        .is_some_and(|p| distance_passes(p, from, to))
}

impl World {
    /// Whether two names are the entity's type: the `entity_type` of a predicate.
    fn kind_passes(&self, set: &Tag, kind: i32) -> bool {
        entry_name("minecraft:entity_type", kind)
            .is_some_and(|name| set_contains("minecraft:entity_type", set, name))
    }

    /// The entity `id` as it is now, with what it rides and who rides it.
    pub(super) fn subject(&self, id: i32) -> Option<Subject> {
        let mut s = self.lone_subject(id)?;
        s.vehicle = self.vehicle_of(id).and_then(|v| {
            let mut v = self.lone_subject(v)?;
            v.passengers = self.riders(v.id);
            Some(Box::new(v))
        });
        s.passengers = self.riders(id);
        Some(s)
    }

    /// Who rides an entity.
    fn riders(&self, id: i32) -> Vec<Subject> {
        let all = self.passengers_of(id).into_iter();
        all.filter_map(|id| self.lone_subject(id)).collect()
    }

    pub(super) fn lone_subject(&self, id: i32) -> Option<Subject> {
        if let Some(p) = self.players.get(&id) {
            let mut s = Subject::player(id, p);
            // The latest step, if they still move.
            if self.now().saturating_sub(p.step.1) > 1 {
                s.vel = [0.0; 3];
            }
            return Some(s);
        }
        if let Some(m) = self.mobs.get(&id) {
            return Some(Subject::mob(id, m));
        }
        if let Some(a) = self.acting.filter(|a| a.id == id) {
            return Some(Subject {
                id,
                ..Subject::of(a.kind.entity_type(), a.pos)
            });
        }
        let named = |name: &str, pos| Subject {
            id,
            ..Subject::named(name, pos)
        };
        if let Some(b) = self.boats.get(&id) {
            return Some(named(b.kind, b.pos));
        }
        if let Some(c) = self.carts.get(&id) {
            return Some(named(c.kind.name(), c.pos));
        }
        if let Some(a) = self.arrows.get(&id) {
            return Some(named(a.entity_name(), a.pos));
        }
        // Everything else there is: items, armour stands, displays, the dragon, ...
        let seen = self.entity(id)?;
        let worn = |slot: &str| {
            let row = if slot.ends_with("hand") {
                "weapon"
            } else {
                "armor"
            };
            let there = self.stacks_of_entity(id, &format!("{row}.{slot}"));
            there.first().map_or(Stack::EMPTY, |s| s.1)
        };
        Some(Subject {
            equipment: WORN.map(worn),
            ..named(seen.kind, seen.pos)
        })
    }

    /// Whether a condition (one, or a list that must all hold) is met.
    pub(super) fn passes(&self, condition: &Tag, asked: &Asked) -> bool {
        let Some(_asking) = Asking::begin() else {
            return false;
        };
        let c = match condition {
            Tag::List(all) => return all.iter().all(|c| self.passes(c, asked)),
            // One of a data pack, by its name.
            Tag::String(name) => {
                let named = self.functions.predicate(&full_id(name));
                return named.is_some_and(|p| self.passes(&p, asked));
            }
            Tag::Compound(c) => c,
            _ => return false,
        };
        let Some(kind) = c.str("type").or_else(|| c.str("condition")).map(full_id) else {
            // A bare entity predicate, as old packs have them.
            return asked
                .entity("this")
                .is_some_and(|s| self.entity_passes(condition, s, asked.origin));
        };
        let terms = |any: bool| match c.get("terms") {
            Some(Tag::List(all)) if any => all.iter().any(|t| self.passes(t, asked)),
            Some(all) => self.passes(all, asked),
            None => !any,
        };
        let number = |key: &str, level: u32| c.get(key).and_then(|n| self.number(n, asked, level));
        let empty = Tag::Compound(levitas_nbt::Compound::new());
        match kind.strip_prefix("minecraft:").unwrap_or(&kind) {
            "all_of" => terms(false),
            "any_of" => terms(true),
            "inverted" => c.get("term").is_some_and(|t| !self.passes(t, asked)),
            "entity_properties" => {
                asked
                    .entity(c.str("entity").unwrap_or("this"))
                    .is_some_and(|s| {
                        self.entity_passes(c.get("predicate").unwrap_or(&empty), s, asked.origin)
                    })
            }
            "location_check" => asked.origin.is_some_and(|at| {
                let by = |key: &str| c.float(key).unwrap_or(0.0);
                let offset = [by("offsetX"), by("offsetY"), by("offsetZ")];
                let at = [0, 1, 2].map(|i| at[i] + offset[i]);
                let state = asked.state.filter(|_| offset == [0.0; 3]);
                self.place_passes(c.get("predicate").unwrap_or(&empty), at, state)
            }),
            "match_block" => asked
                .origin
                .is_some_and(|at| self.block_at_passes(c, block_of(at), asked.state)),
            "block_state_property" => {
                let state = asked
                    .state
                    .or_else(|| self.loaded_block(block_of(asked.origin?)));
                state.is_some_and(|state| {
                    c.str("block")
                        .is_none_or(|b| full_id(b) == crate::blocks::name(state))
                        && c.compound("properties").is_none_or(|p| {
                            p.iter().all(|(name, v)| state_property(state, name, v))
                        })
                })
            }
            "match_tool" => asked
                .tool
                .is_some_and(|t| predicates::item(c.get("predicate").unwrap_or(&empty), &t)),
            "damage_source_properties" => asked.harm.is_some_and(|h| {
                self.harm_type_passes(c.get("predicate").unwrap_or(&empty), h, asked.origin)
            }),
            "killed_by_player" => asked.killed_by_player.is_some(),
            "survives_explosion" => asked
                .explosion_radius
                .is_none_or(|r| r <= 0.0 || asked.roll() <= f64::from(1.0 / r)),
            "random_chance" => number("chance", 0).is_some_and(|chance| asked.roll() < chance),
            "random_chance_with_enchanted_bonus" => {
                let level = c.str("enchantment").map_or(0, |name| {
                    asked
                        .attacker
                        .map_or(0, |a| a.equipment[0].enchants.level_of(&full_id(name)))
                });
                let chance = match level {
                    0 => number("unenchanted_chance", 0),
                    level => number("enchanted_chance", level),
                };
                chance.is_some_and(|chance| asked.roll() < chance)
            }
            "table_bonus" => {
                let level = c.str("enchantment").map_or(0, |name| {
                    asked
                        .tool
                        .map_or(0, |t| t.enchants.level_of(&full_id(name)))
                });
                let chances = c.list("chances").unwrap_or_default();
                let i = (level as usize).min(chances.len().saturating_sub(1));
                asked.roll() < chances.get(i).and_then(Tag::as_f64).unwrap_or(0.0)
            }
            "enchantment_active_check" => {
                asked.enchantment_active == Some(c.int("active").unwrap_or(1) != 0)
            }
            "weather_check" => {
                let is = |key: &str, now: bool| c.int(key).is_none_or(|w| (w != 0) == now);
                is("raining", self.weather.is_raining())
                    && is("thundering", self.weather.is_thundering())
            }
            "time_check" => {
                // The overworld's clock is the only one that runs so far.
                let mut time = self.day_time;
                if let Some(period) = c.get("period").and_then(Tag::as_f64).filter(|&p| p >= 1.0) {
                    time = time.rem_euclid(period as i64);
                }
                c.get("value")
                    .is_some_and(|v| self.number_within(v, time as f64, asked))
            }
            "float_value_check" | "int_value_check" | "value_check" => {
                let test = c.get("test").or_else(|| c.get("range"));
                number("value", 0)
                    .zip(test)
                    .is_some_and(|(value, test)| self.number_within(test, value, asked))
            }
            "entity_scores" => {
                let holder = asked
                    .entity(c.str("entity").unwrap_or("this"))
                    .and_then(|s| self.holder(s.id));
                let (Some(holder), Some(scores)) = (holder, c.compound("scores")) else {
                    return false;
                };
                scores.iter().all(|(objective, want)| {
                    let v = {
                        let b = self.board.lock();
                        b.score(&holder, objective).map(|s| s.value)
                    };
                    v.is_some_and(|v| self.number_within(want, f64::from(v), asked))
                })
            }
            _ => false,
        }
    }

    /// Whether an entity passes an entity predicate; distances are from `from`.
    pub(super) fn entity_passes(
        &self,
        predicate: &Tag,
        s: &Subject,
        from: Option<[f64; 3]>,
    ) -> bool {
        let (Some(p), Some(_asking)) = (predicate.as_compound(), Asking::begin()) else {
            return false;
        };
        p.iter().all(|(key, value)| {
            let key = key.strip_prefix("minecraft:").unwrap_or(key);
            let c = value.as_compound();
            // Older packs, and loot tables as `loot.rs` tidies them, have the kind in it.
            let of = c
                .filter(|_| key == "type_specific")
                .and_then(|c| c.str("type"));
            let of = of.map(|t| format!("type_specific/{}", t.trim_start_matches("minecraft:")));
            let key = of.as_deref().unwrap_or(key);
            match key {
                "entity_type" | "type" => self.kind_passes(value, s.kind),
                "components" | "predicates" => predicates::components(
                    &levitas_nbt::Compound::new().with(key, value.clone()),
                    &|name| s.component(name),
                    &|name, test| {
                        s.component(name)
                            .is_some_and(|v| predicates::value_passes(name, test, &v))
                    },
                ),
                "distance" => {
                    from.is_some_and(|from| c.is_some_and(|c| distance_passes(c, from, s.pos)))
                }
                "effects" => c.is_some_and(|c| effects_pass(c, &s.effects)),
                "entity_tags" => c.is_some_and(|c| self.tags_pass(c, s)),
                "equipment" => c.is_some_and(|c| {
                    c.iter().all(|(slot, test)| {
                        WORN.iter()
                            .position(|w| *w == slot)
                            .is_some_and(|i| predicates::item(test, &s.equipment[i]))
                    })
                }),
                "flags" => c.is_some_and(|c| flags_pass(c, s)),
                "location" => self.place_passes(value, s.pos, None),
                "stepping_on" => {
                    // The block under its feet, or what it stands in when that is lower
                    // than a block (carpets).
                    let under = [s.pos[0], s.pos[1] - 0.2, s.pos[2]];
                    s.on_ground && self.place_passes(value, under, None)
                }
                "movement_affected_by" => {
                    let under = [s.pos[0], s.pos[1] - 0.500001, s.pos[2]];
                    self.place_passes(value, under, None)
                }
                "movement" => c.is_some_and(|c| movement_passes(c, s)),
                "nbt" => {
                    // A mob in the middle of its turn, or dead, is not in the world.
                    let saved = self.entity_nbt(s.id).unwrap_or_else(|| s.nbt.clone());
                    predicates::nbt(value, &Tag::Compound(saved))
                }
                // Subjects know the next one up and down; those beyond are looked up.
                "passenger" if s.passengers.is_empty() => self
                    .riders(s.id)
                    .iter()
                    .any(|rider| self.entity_passes(value, rider, from)),
                "passenger" => s
                    .passengers
                    .iter()
                    .any(|rider| self.entity_passes(value, rider, from)),
                "vehicle" => match &s.vehicle {
                    Some(v) => self.entity_passes(value, v, from),
                    None => self
                        .vehicle_of(s.id)
                        .and_then(|v| self.lone_subject(v))
                        .is_some_and(|v| self.entity_passes(value, &v, from)),
                },
                "team" => {
                    let b = self.board.lock();
                    let team = self.holder(s.id).and_then(|h| b.team_of.get(&h));
                    value.as_str() == Some(team.map_or("", String::as_str))
                }
                "periodic_tick" => value
                    .as_f64()
                    .is_some_and(|n| n >= 1.0 && self.now().is_multiple_of(n as u64)),
                "slots" => {
                    c.is_some_and(|c| c.iter().all(|(slot, test)| self.slots_pass(slot, test, s)))
                }
                "targeted_entity" => self
                    .mobs
                    .get(&s.id)
                    .and_then(|m| m.hunting.or(m.prey))
                    .and_then(|prey| self.subject(prey))
                    .is_some_and(|prey| self.entity_passes(value, &prey, from)),
                "type_specific/fishing_hook" => c.is_some_and(|c| {
                    c.int("in_open_water")
                        .is_none_or(|w| (w != 0) == s.open_water)
                }),
                "type_specific/lightning" => c.is_some_and(|c| {
                    in_range(c, "blocks_set_on_fire", f64::from(s.fires))
                        && c.get("entity_struck").is_none_or(|test| {
                            s.struck.iter().any(|e| self.entity_passes(test, e, from))
                        })
                }),
                "type_specific/raider" => c.is_some_and(|c| {
                    c.int("is_captain").is_none_or(|w| (w != 0) == s.captain)
                        && c.int("has_raid").is_none_or(|w| (w != 0) == s.raiding)
                }),
                "type_specific/sheep" => c.is_some_and(|c| {
                    c.int("sheared")
                        .is_none_or(|w| (w != 0) == (s.nbt.int("Sheared").unwrap_or(0) != 0))
                }),
                "type_specific/cube_mob" => c.is_some_and(|c| {
                    // Saved one lower than it is counted.
                    s.nbt
                        .int("Size")
                        .is_some_and(|size| in_range(c, "size", size as f64 + 1.0))
                }),
                "type_specific" => c.is_some_and(|c| c.is_empty()),
                "player" | "type_specific/player" => c.is_some_and(|c| self.player_passes(c, s.id)),
                _ => false,
            }
        })
    }

    fn tags_pass(&self, c: &levitas_nbt::Compound, s: &Subject) -> bool {
        let given = self.tags_of(s.id);
        let saved = s.nbt.list("Tags").unwrap_or_default();
        let has =
            |t: &Tag| saved.contains(t) || t.as_str().is_some_and(|t| given.iter().any(|g| g == t));
        let list = |key: &str| c.list(key);
        list("any_of").is_none_or(|l| l.iter().any(has))
            && list("all_of").is_none_or(|l| l.iter().all(has))
            && list("none_of").is_none_or(|l| !l.iter().any(has))
    }

    /// `slots` of an entity predicate: some slot of the range holds what is asked for.
    fn slots_pass(&self, range: &str, test: &Tag, s: &Subject) -> bool {
        let worn = |slot: &str| {
            WORN.iter()
                .position(|w| *w == slot)
                .is_some_and(|i| predicates::item(test, &s.equipment[i]))
        };
        match range {
            "weapon" | "weapon.mainhand" => return worn("mainhand"),
            "weapon.offhand" => return worn("offhand"),
            "weapon.*" => return worn("mainhand") || worn("offhand"),
            "saddle" => return worn("saddle"),
            "armor.*" => return WORN[2..7].iter().any(|slot| worn(slot)),
            _ => {
                if let Some(slot) = range.strip_prefix("armor.") {
                    return worn(slot);
                }
            }
        }
        self.stacks_of_entity(s.id, range)
            .iter()
            .any(|(_, stack)| predicates::item(test, stack))
    }

    /// `type_specific/player`.
    fn player_passes(&self, c: &levitas_nbt::Compound, id: i32) -> bool {
        let Some(p) = self.players.get(&id) else {
            return false;
        };
        c.iter().all(|(key, value)| match key {
            "looking_at" => self
                .looked_at(id)
                .is_some_and(|s| self.entity_passes(value, &s, Some(p.pos))),
            "gamemode" => {
                let mode = super::selectors::mode_name(p.mode);
                match value {
                    Tag::List(l) => l.iter().any(|m| m.as_str() == Some(mode)),
                    m => m.as_str() == Some(mode),
                }
            }
            "level" => range(value, f64::from(p.xp_level)),
            "food" => value.as_compound().is_some_and(|f| {
                in_range(f, "level", f64::from(p.food))
                    && in_range(f, "saturation", f64::from(p.saturation))
            }),
            "input" => value.as_compound().is_some_and(|wanted| {
                let input = super::riding_input::keys(p);
                wanted.iter().all(|(name, want)| {
                    let bit = [
                        "forward", "backward", "left", "right", "jump", "sneak", "sprint",
                    ]
                    .iter()
                    .position(|n| *n == name);
                    bit.is_some_and(|b| {
                        (input >> b & 1 != 0) == (want.as_f64().unwrap_or(0.0) != 0.0)
                    })
                })
            }),
            "advancements" => value.as_compound().is_some_and(|wanted| {
                wanted
                    .iter()
                    .all(|(name, want)| p.advancements.passes(&full_id(name), want))
            }),
            "recipes" => value.as_compound().is_some_and(|wanted| {
                wanted.iter().all(|(name, want)| {
                    p.recipe_book.knows(&full_id(name)) == (want.as_f64() == Some(1.0))
                })
            }),
            "stats" => value.as_list().is_some_and(|wanted| {
                wanted.iter().all(|w| {
                    w.as_compound().is_some_and(|w| {
                        let (Some(kind), Some(stat)) = (w.str("type"), w.str("stat")) else {
                            return false;
                        };
                        stat_ids(kind, stat).is_some_and(|(kind, stat)| {
                            in_range(w, "value", f64::from(p.stats.get(kind, stat)))
                        })
                    })
                })
            }),
            _ => false,
        })
    }

    /// The entity a player looks at: the nearest one their look meets before a block.
    pub(super) fn looked_at(&self, id: i32) -> Option<Subject> {
        let p = self.players.get(&id)?;
        let (eye, d, _) = p.eye_ray();
        let mut best: Option<(f64, i32)> = None;
        let mut meet = |id: i32, pos: [f64; 3], (width, height): (f64, f64)| {
            let half = width / 2.0;
            let lo = [pos[0] - half, pos[1], pos[2] - half];
            let hi = [pos[0] + half, pos[1] + height, pos[2] + half];
            if let Some(t) = enters_box(eye, d, lo, hi).filter(|&t| t <= LOOK_RANGE) {
                if best.is_none_or(|(b, _)| t < b) {
                    best = Some((t, id));
                }
            }
        };
        for (&mid, m) in self.mobs.iter().filter(|(_, m)| m.alive()) {
            meet(mid, m.pos, m.size());
        }
        for (&pid, other) in self.players.iter().filter(|(&pid, o)| pid != id && o.alive) {
            meet(pid, other.pos, PLAYER_SIZE);
        }
        if let Some(dragon) = self.fight.as_ref().and_then(|f| f.dragon.as_ref()) {
            // As large as the whole dragon, wings and all.
            meet(dragon.id, dragon.pos, (16.0, 8.0));
        }
        let (t, seen) = best?;
        let to = [0, 1, 2].map(|i| eye[i] + d[i] * t);
        self.line_of_sight(eye, to).then(|| self.subject(seen))?
    }

    /// Whether the place `at` passes a location predicate; `state` is the block there
    /// where the world has another one by now.
    pub(super) fn place_passes(&self, predicate: &Tag, at: [f64; 3], state: Option<u16>) -> bool {
        let Some(p) = predicate.as_compound() else {
            return false;
        };
        let pos = block_of(at);
        p.iter().all(|(key, value)| match key {
            "biomes" => self
                .biome_at(pos.x, pos.y, pos.z)
                .is_some_and(|b| set_contains("minecraft:worldgen/biome", value, b)),
            "dimension" => value
                .as_str()
                .is_some_and(|d| full_id(d) == self.dimension.name()),
            "position" => value.as_compound().is_some_and(|c| {
                c.iter().all(|(axis, want)| match axis {
                    "x" => range(want, at[0]),
                    "y" => range(want, at[1]),
                    "z" => range(want, at[2]),
                    _ => false,
                })
            }),
            "block" => value
                .as_compound()
                .is_some_and(|c| self.block_at_passes(c, pos, state)),
            "fluid" => value.as_compound().is_some_and(|c| {
                use crate::blocks::fluid::{fluid_at, Fluid};
                let fluid = state.or_else(|| self.loaded_block(pos)).and_then(fluid_at);
                let name = match fluid.map(|f| (f.fluid, f.source)) {
                    None => "minecraft:empty",
                    Some((Fluid::Water, true)) => "minecraft:water",
                    Some((Fluid::Water, false)) => "minecraft:flowing_water",
                    Some((Fluid::Lava, true)) => "minecraft:lava",
                    Some((Fluid::Lava, false)) => "minecraft:flowing_lava",
                };
                c.get("state").is_none()
                    && (state.is_some() || self.loaded_block(pos).is_some())
                    && c.get("fluids")
                        .is_none_or(|set| set_contains("minecraft:fluid", set, name))
            }),
            "light" => value
                .as_compound()
                // Where nothing is loaded nobody knows how light it is.
                .filter(|c| c.get("light").is_none() || self.loaded_block(pos).is_some())
                .is_some_and(|c| in_range(c, "light", f64::from(self.light_level(pos)))),
            "smokey" => value
                .as_f64()
                .is_some_and(|want| (want != 0.0) == self.campfire_below(pos)),
            "can_see_sky" => value
                .as_f64()
                .is_some_and(|want| (want != 0.0) == self.sees_sky(pos)),
            "structures" => self.structures_pass(value, pos),
            _ => false,
        })
    }

    /// Whether the block at `pos` (or `state` in its place) passes a block predicate.
    pub(super) fn block_at_passes(
        &self,
        p: &levitas_nbt::Compound,
        pos: BlockPos,
        state: Option<u16>,
    ) -> bool {
        let Some(state) = state.or_else(|| self.loaded_block(pos)) else {
            return false;
        };
        if !block_passes(p, state) {
            return false;
        }
        if p.get("nbt").is_none() && p.get("components").is_none() && p.get("predicates").is_none()
        {
            return true;
        }
        let Some(saved) = self.block_nbt(pos) else {
            return false;
        };
        let own = saved.compound("components").cloned().unwrap_or_default();
        p.get("nbt")
            .is_none_or(|n| predicates::nbt(n, &Tag::Compound(saved.clone())))
            && predicates::components(p, &|name| own.get(name).cloned(), &|name, test| {
                own.get(name)
                    .is_some_and(|v| predicates::value_passes(name, test, v))
            })
    }

    fn structures_pass(&self, set: &Tag, pos: BlockPos) -> bool {
        match set {
            Tag::List(l) => l.iter().any(|s| self.structures_pass(s, pos)),
            // What was saved with the chunks, or else what the generator would put there.
            Tag::String(s) if self.is_in_structure(pos, s) => true,
            Tag::String(s) => match s.strip_prefix('#') {
                Some(tag) => structure_tag(&full_id(tag))
                    .iter()
                    .any(|name| self.in_structure(name, pos)),
                None => self.in_structure(&full_id(s), pos),
            },
            _ => false,
        }
    }

    /// Whether something is met, asked by one who can ask again later: whatever needs a
    /// structure that has yet to be looked for is not, for now. Looking takes long where
    /// nobody has been, too long for a tick.
    pub(super) fn met_by_now(&self, met: impl FnOnce() -> bool) -> bool {
        {
            let mut spots = self.structure_spots.borrow_mut();
            spots.take_in();
            for spot in std::mem::take(&mut spots.asked_away) {
                if !spots.away {
                    spots.ask(spot, &self.terrain);
                }
            }
            spots.patient = self.generation.is_some();
            spots.missed = false;
        }
        let met = met();
        let mut spots = self.structure_spots.borrow_mut();
        spots.patient = false;
        met && !spots.missed
    }

    /// Whether `pos` lies within a piece of a structure.
    pub(super) fn in_structure(&self, name: &str, pos: BlockPos) -> bool {
        let inside = |pieces: &Pieces| {
            pieces.iter().any(|[lo, hi]| {
                let p = [pos.x, pos.y, pos.z];
                (0..3).all(|i| (lo[i]..=hi[i]).contains(&p[i]))
            })
        };
        let mut spots = self.structure_spots.borrow_mut();
        if let Some((_, pieces)) = spots
            .known
            .get(&pos.chunk())
            .and_then(|c| c.iter().find(|(n, _)| n == name))
        {
            return inside(pieces);
        }
        if spots.patient {
            spots.ask((name.to_owned(), pos.chunk()), &self.terrain);
            return false;
        }
        let Some(near) = pieces_near(&*self.terrain, name, pos.chunk()) else {
            return false; // Not known yet: asked again next time.
        };
        let found = inside(&near);
        spots.keep((name.to_owned(), pos.chunk()), near);
        found
    }

    /// Whether damage passes the `type` of a damage predicate.
    pub(super) fn harm_type_passes(&self, p: &Tag, h: &Harm, from: Option<[f64; 3]>) -> bool {
        let Some(p) = p.as_compound() else {
            return false;
        };
        let entity = |test: &Tag, s: &Option<Subject>| {
            s.as_ref()
                .is_some_and(|s| self.entity_passes(test, s, from))
        };
        p.iter().all(|(key, value)| match key {
            "tags" => value.as_list().is_some_and(|tags| {
                tags.iter().all(|t| {
                    t.as_compound().is_some_and(|t| {
                        let Some(id) = t.str("id") else {
                            return false;
                        };
                        let tag = format!("#{}", id.trim_start_matches('#'));
                        let has = set_contains("minecraft:damage_type", &Tag::String(tag), &h.kind);
                        has == (t.int("expected").unwrap_or(1) != 0)
                    })
                })
            }),
            "direct_entity" => entity(value, &h.direct),
            "source_entity" => entity(value, &h.source),
            "is_direct" => value.as_f64().is_some_and(|want| {
                let direct = h.direct.as_ref().map(|s| s.id) == h.source.as_ref().map(|s| s.id);
                (want != 0.0) == direct
            }),
            _ => false,
        })
    }

    /// Whether damage passes a damage predicate.
    pub(super) fn harm_passes(&self, p: &Tag, h: &Harm, from: Option<[f64; 3]>) -> bool {
        let Some(p) = p.as_compound() else {
            return false;
        };
        p.iter().all(|(key, value)| match key {
            "dealt" => range(value, f64::from(h.dealt)),
            "taken" => range(value, f64::from(h.taken)),
            "blocked" => value.as_f64().is_some_and(|b| (b != 0.0) == h.blocked),
            "source_entity" => h
                .source
                .as_ref()
                .is_some_and(|s| self.entity_passes(value, s, from)),
            "type" => self.harm_type_passes(value, h, from),
            _ => false,
        })
    }
}

/// Where along `d` (a unit vector) from `eye` a box begins, if it is met at all.
fn enters_box(eye: [f64; 3], d: [f64; 3], lo: [f64; 3], hi: [f64; 3]) -> Option<f64> {
    let (mut near, mut far) = (0.0f64, f64::MAX);
    for i in 0..3 {
        if d[i].abs() < 1e-9 {
            if eye[i] < lo[i] || eye[i] > hi[i] {
                return None;
            }
            continue;
        }
        let (a, b) = ((lo[i] - eye[i]) / d[i], (hi[i] - eye[i]) / d[i]);
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    (near <= far).then_some(near)
}

pub fn block_of(at: [f64; 3]) -> BlockPos {
    let [x, y, z] = at.map(|v| v.floor() as i32);
    BlockPos::new(x, y, z)
}

/// Whether status effects pass an `effects` map: each one there, as strong as asked.
pub fn effects_pass(wanted: &levitas_nbt::Compound, has: &[super::effects::ActiveEffect]) -> bool {
    wanted.iter().all(|(name, test)| {
        entry_id("minecraft:mob_effect", &full_id(name)).is_some_and(|id| {
            has.iter().find(|e| e.id == id).is_some_and(|e| {
                let effect = levitas_nbt::Compound::new()
                    .with("amplifier", i32::from(e.amplifier))
                    .with("duration", e.duration);
                predicates::status_effect(test, &effect)
            })
        })
    })
}

fn flags_pass(c: &levitas_nbt::Compound, s: &Subject) -> bool {
    c.iter().all(|(flag, want)| {
        let is = match flag {
            "is_baby" if !s.ages => return true,
            "is_baby" => s.baby,
            "is_on_fire" => s.on_fire,
            "is_sneaking" => s.sneaking,
            "is_sprinting" => s.sprinting,
            "is_swimming" => s.swimming,
            "is_on_ground" => s.on_ground,
            "is_flying" => s.flying,
            "is_fall_flying" => s.gliding,
            _ => return false,
        };
        want.as_f64().is_some_and(|w| (w != 0.0) == is)
    })
}

/// `movement`: speeds in blocks per second.
fn movement_passes(c: &levitas_nbt::Compound, s: &Subject) -> bool {
    let v = s.vel.map(|v| v * 20.0);
    c.iter().all(|(key, want)| {
        let value = match key {
            "x" => v[0],
            "y" => v[1],
            "z" => v[2],
            "speed" => (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt(),
            "horizontal_speed" => v[0].hypot(v[2]),
            "vertical_speed" => v[1].abs(),
            "fall_distance" => s.fall_distance,
            _ => return false,
        };
        range(want, value)
    })
}

/// A statistic's type and number, from their names.
pub fn stat_ids(kind: &str, stat: &str) -> Option<(i32, i32)> {
    let kind = full_id(kind);
    let category = entry_id("minecraft:stat_type", &kind)?;
    let registry = match category {
        stat_type::MINED => "minecraft:block",
        stat_type::KILLED | stat_type::KILLED_BY => "minecraft:entity_type",
        stat_type::CUSTOM => "minecraft:custom_stat",
        _ => "minecraft:item",
    };
    Some((category, entry_id(registry, &full_id(stat))?))
}

/// The structures of a structure tag. Only those a predicate may name: structures are
/// no registry clients know, so their tags come from the data as they are.
fn structure_tag(tag: &str) -> Vec<&'static str> {
    TagRegistry::get("minecraft:worldgen/structure")
        .map(|r| {
            r.members(tag)
                .iter()
                .filter_map(|&id| entry_name("minecraft:worldgen/structure", id as i32))
                .collect()
        })
        .unwrap_or_default()
}

impl Shares for StructureSpots {
    fn share(&mut self, route: &Route) -> Vec<Self> {
        share_map(&mut self.known, route, |&chunk, _| route.chunk(chunk))
            .into_iter()
            .map(|known| Self {
                known,
                away: true,
                ..Self::default()
            })
            .collect()
    }

    fn rejoin(&mut self, part: Self) {
        self.known.extend(part.known);
        self.asked_away.extend(part.asked_away);
    }
}
