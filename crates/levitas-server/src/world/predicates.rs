//! Predicates of data packs, and the number providers `/compute` evaluates, following the
//! Minecraft Wiki (Predicate, Number provider, Advancement definition's conditions).
//!
//! What a loot table or an enchantment would have to give (a damage source, a tool, an
//! explosion) is never there when a command asks, and conditions on it fail as the wiki
//! says. So do conditions on something Levitas does not know: no predicate holds by
//! mistake.

use std::sync::atomic::{AtomicU64, Ordering};

use levitas_nbt::Tag;
use serde_json::{json, Value};

use super::*;
use crate::data_paths::Path;

/// How deep predicates and numbers may refer to others.
const MAX_DEPTH: u32 = 32;
/// How many predicates one may ask in all: those naming each other over and over would
/// never come to an end.
const MAX_ASKED: u32 = 10_000;

thread_local! {
    /// How many more the predicate being looked at may ask.
    static LEFT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}
/// The most trials of a binomial number.
const MAX_TRIALS: i64 = 100_000;

/// NBT as the JSON it stands for.
pub(super) fn json_of(tag: &Tag) -> Value {
    match tag {
        Tag::Compound(c) => {
            Value::Object(c.iter().map(|(k, v)| (k.to_owned(), json_of(v))).collect())
        }
        Tag::List(l) => Value::Array(l.iter().map(json_of).collect()),
        Tag::String(s) => json!(s),
        Tag::Byte(b @ (0 | 1)) => json!(*b == 1),
        Tag::ByteArray(b) => json!(b),
        Tag::IntArray(b) => json!(b),
        Tag::LongArray(b) => json!(b),
        Tag::Float(f) => json!(f),
        Tag::Double(f) => json!(f),
        other => json!(other.as_i64()),
    }
}

/// The NBT some JSON stands for.
pub(super) fn tag_of(json: &Value) -> Tag {
    match json {
        Value::Null => Tag::from(""),
        Value::Bool(b) => Tag::Byte(i8::from(*b)),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i32::try_from(i).map_or(Tag::Long(i), Tag::Int),
            None => Tag::Double(n.as_f64().unwrap_or(0.0)),
        },
        Value::String(s) => Tag::from(s.as_str()),
        Value::Array(a) => Tag::List(a.iter().map(tag_of).collect()),
        Value::Object(o) => {
            let mut c = levitas_nbt::Compound::new();
            for (k, v) in o {
                c.insert(k, tag_of(v));
            }
            Tag::Compound(c)
        }
    }
}

/// A random number in 0..1. Asking a question of the world must not change it, so this is
/// not from the world's own numbers.
fn random() -> f64 {
    static STATE: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    // SplitMix64.
    let mut z = STATE.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}

fn short(id: &Value) -> &str {
    id.as_str()
        .unwrap_or_default()
        .trim_start_matches("minecraft:")
}

/// A number, or a string of one.
fn plain(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}

/// Whether `v` is the number asked for, or between `min` and `max`.
fn between(want: &Value, v: f64) -> bool {
    match want {
        Value::Object(o) => {
            o.get("min").and_then(plain).is_none_or(|min| v >= min)
                && o.get("max").and_then(plain).is_none_or(|max| v <= max)
        }
        other => plain(other).is_some_and(|w| w == v),
    }
}

/// Whether `id` is what is asked for: a name, a `#tag`, or one of a list of them.
fn one_of(registry: &str, want: &Value, id: &str) -> bool {
    match want {
        Value::Array(all) => all.iter().any(|w| one_of(registry, w, id)),
        Value::String(w) => super::command_world::is_or_has(registry, id, w),
        _ => false,
    }
}

/// Whether a predicate holds for an entity at a place.
pub(super) fn holds(w: &World, p: &Value, id: Option<i32>, pos: [f64; 3], depth: u32) -> bool {
    let left = if depth == 0 { MAX_ASKED } else { LEFT.get() };
    LEFT.set(left.saturating_sub(1));
    if depth > MAX_DEPTH || left == 0 {
        return false;
    }
    let again = |p: &Value| holds(w, p, id, pos, depth + 1);
    let term = |p: &Value| match p {
        Value::String(name) => w
            .functions
            .predicate(&super::selectors::full_name(name))
            .is_some_and(|p| again(&p)),
        other => again(other),
    };
    let p = match p {
        Value::Array(all) => return all.iter().all(term),
        Value::String(_) => return term(p),
        p => p,
    };
    let kind = match &p["condition"] {
        Value::Null => &p["type"],
        kind => kind,
    };
    let terms = |all: &Value, any: bool| match all {
        Value::Array(all) if any => all.iter().any(term),
        Value::Array(all) => all.iter().all(term),
        one => term(one),
    };
    let range = |want: &Value, v: f64| {
        let bound = |key: &str| match &want[key] {
            Value::Null => None,
            n => number(w, n, id, pos, depth + 1),
        };
        match want {
            Value::Object(o) if o.contains_key("min") || o.contains_key("max") => {
                bound("min").is_none_or(|m| v >= m) && bound("max").is_none_or(|m| v <= m)
            }
            other => number(w, other, id, pos, depth + 1) == Some(v),
        }
    };
    // Only "this" is there.
    let this = id.filter(|_| matches!(short(&p["entity"]), "this" | ""));
    match short(kind) {
        "all_of" => terms(&p["terms"], false),
        "any_of" => terms(&p["terms"], true),
        "inverted" => !term(&p["term"]),
        "random_chance" => {
            let chance = number(w, &p["chance"], id, pos, depth + 1);
            chance.is_some_and(|c| random() < c)
        }
        "random_chance_with_enchanted_bonus" => {
            plain(&p["unenchanted_chance"]).is_some_and(|c| random() < c)
        }
        "table_bonus" => plain(&p["chances"][0]).is_some_and(|c| random() < c),
        "survives_explosion" => true,
        "weather_check" => {
            let is = |key: &str, now: bool| p[key].as_bool().is_none_or(|b| b == now);
            is("raining", w.weather.is_raining()) && is("thundering", w.weather.is_thundering())
        }
        "time_check" => {
            let mut time = w.day_time;
            if let Some(period) = p["period"].as_i64().filter(|&n| n > 0) {
                time = time.rem_euclid(period);
            }
            range(&p["value"], time as f64)
        }
        "int_value_check" | "float_value_check" => {
            let v = number(w, &p["value"], id, pos, depth + 1);
            let test = if p["test"].is_null() {
                &p["range"]
            } else {
                &p["test"]
            };
            v.is_some_and(|v| range(test, v))
        }
        "location_check" => {
            let by = |key: &str| p[key].as_f64().unwrap_or(0.0);
            let at = [
                pos[0] + by("offsetX"),
                pos[1] + by("offsetY"),
                pos[2] + by("offsetZ"),
            ];
            location(w, &p["predicate"], at)
        }
        "match_block" => block(w, p, super::block_index::cell_of(pos)),
        "entity_scores" => {
            let Some(holder) = this.and_then(|id| w.holder(id)) else {
                return false;
            };
            let Some(scores) = p["scores"].as_object() else {
                return false;
            };
            scores.iter().all(|(objective, want)| {
                let v = {
                    let b = w.board.lock();
                    b.score(&holder, objective).map(|s| s.value)
                };
                v.is_some_and(|v| range(want, f64::from(v)))
            })
        }
        "entity_properties" => {
            this.is_some_and(|id| entity(w, &p["predicate"], id, pos, depth + 1))
        }
        _ => false,
    }
}

/// Whether an entity is as a predicate asks.
fn entity(w: &World, p: &Value, id: i32, from: [f64; 3], depth: u32) -> bool {
    let (Some(all), Some(seen)) = (p.as_object(), w.entity(id)) else {
        return p.is_null();
    };
    if depth > MAX_DEPTH {
        return false;
    }
    let nbt = || Tag::Compound(w.entity_nbt(id).unwrap_or_default());
    let feet = seen.pos;
    all.iter().all(|(key, want)| {
        match key.trim_start_matches("minecraft:") {
            "entity_type" | "type" => one_of("minecraft:entity_type", want, seen.kind),
            "distance" => {
                let d = [0, 1, 2].map(|i| (feet[i] - from[i]).abs());
                let is = |key: &str, v: f64| want[key].is_null() || between(&want[key], v);
                is("absolute", super::selectors::distance(feet, from))
                    && is("horizontal", d[0].hypot(d[2]))
                    && is("x", d[0])
                    && is("y", d[1])
                    && is("z", d[2])
            }
            "location" => location(w, want, feet),
            "stepping_on" => location(w, want, [feet[0], feet[1] - 0.2, feet[2]]),
            "movement_affected_by" => location(w, want, [feet[0], feet[1] - 0.500_001, feet[2]]),
            "nbt" => {
                let want = match want {
                    Value::String(s) => crate::snbt::parse(s).ok(),
                    other => Some(tag_of(other)),
                };
                want.is_some_and(|want| crate::snbt::matches(&want, &nbt()))
            }
            "team" => {
                let b = w.board.lock();
                let team = b.team_of.get(&super::entity_data::holder_of(&seen));
                want.as_str() == Some(team.map_or("", String::as_str))
            }
            "entity_tags" => {
                let tags = w.tags_of(id);
                let has = |t: &Value| t.as_str().is_some_and(|t| tags.iter().any(|o| o == t));
                let list = |key: &str| want[key].as_array();
                list("any_of").is_none_or(|l| l.iter().any(has))
                    && list("all_of").is_none_or(|l| l.iter().all(has))
                    && list("none_of").is_none_or(|l| !l.iter().any(has))
            }
            "effects" => {
                let active: Vec<(i32, i32, i32)> = match (seen.player, w.mobs.get(&id)) {
                    (Some(p), _) => effects_of(&p.effects),
                    (_, Some(m)) => effects_of(&m.effects),
                    _ => Vec::new(),
                };
                want.as_object().is_some_and(|o| {
                    o.iter().all(|(name, want)| {
                        let Some(effect) = effects::effect_id(name) else {
                            return false;
                        };
                        active.iter().any(|&(e, amplifier, ticks)| {
                            let is =
                                |k: &str, v: i32| want[k].is_null() || between(&want[k], v.into());
                            e == effect && is("amplifier", amplifier) && is("duration", ticks)
                        })
                    })
                })
            }
            "equipment" => want.as_object().is_some_and(|o| {
                o.iter().all(|(slot, want)| {
                    let slot = match slot.as_str() {
                        "mainhand" => "weapon.mainhand".to_owned(),
                        "offhand" => "weapon.offhand".to_owned(),
                        other => format!("armor.{other}"),
                    };
                    let there = w.stacks_of_entity(id, &slot);
                    there.iter().any(|(_, s)| item(want, s))
                })
            }),
            "slots" => want.as_object().is_some_and(|o| {
                o.iter().all(|(slots, want)| {
                    w.stacks_of_entity(id, slots)
                        .iter()
                        .any(|(_, s)| item(want, s))
                })
            }),
            "flags" => want.as_object().is_some_and(|o| {
                o.iter().all(|(flag, want)| {
                    let now = match (flag.as_str(), seen.player, w.mobs.get(&id)) {
                        ("is_on_fire", Some(p), _) => p.fire_ticks > 0,
                        ("is_on_fire", _, Some(m)) => m.fire_ticks > 0,
                        ("is_sneaking", Some(p), _) => p.sneaking,
                        ("is_sprinting", Some(p), _) => p.sprinting,
                        ("is_swimming", Some(p), _) => p.swimming,
                        ("is_on_ground", Some(p), _) => p.on_ground,
                        ("is_flying", Some(p), _) => p.flying || p.gliding,
                        ("is_fall_flying", Some(p), _) => p.gliding,
                        ("is_baby", _, Some(m)) => m.age < 0,
                        ("is_baby", ..) => return true,
                        _ => false,
                    };
                    want.as_bool() == Some(now)
                })
            }),
            "vehicle" => w
                .vehicle_of(id)
                .is_some_and(|v| entity(w, want, v, from, depth + 1)),
            "passenger" => w
                .passengers_of(id)
                .into_iter()
                .any(|v| entity(w, want, v, from, depth + 1)),
            "targeted_entity" => w
                .mobs
                .get(&id)
                .and_then(|m| m.hunting.or(m.prey))
                .is_some_and(|v| entity(w, want, v, from, depth + 1)),
            "movement" => {
                // In blocks a second.
                let v = w
                    .mobs
                    .get(&id)
                    .map_or([0.0; 3], |m| m.vel)
                    .map(|v| v * 20.0);
                let fallen = match (seen.player, w.mobs.get(&id)) {
                    (Some(p), _) => p.fall_distance,
                    (_, Some(m)) => m.fall_distance,
                    _ => 0.0,
                };
                let flat = v[0].hypot(v[2]);
                [
                    ("x", v[0]),
                    ("y", v[1]),
                    ("z", v[2]),
                    ("speed", flat.hypot(v[1])),
                    ("horizontal_speed", flat),
                    ("vertical_speed", v[1].abs()),
                    ("fall_distance", fallen),
                ]
                .iter()
                .all(|(key, v)| want[*key].is_null() || between(&want[*key], *v))
            }
            // Ages are not kept for all: the world's will do as well.
            "periodic_tick" => want
                .as_u64()
                .is_some_and(|n| n > 0 && w.tick.is_multiple_of(n)),
            "type_specific" => want.as_object().is_some_and(serde_json::Map::is_empty),
            "player" | "type_specific/player" => {
                let Some(p) = seen.player else { return false };
                want.as_object().is_some_and(|o| {
                    o.iter().all(|(key, want)| match key.as_str() {
                        "level" => between(want, f64::from(p.xp_level)),
                        "food" => {
                            let is = |k: &str, v: f64| want[k].is_null() || between(&want[k], v);
                            is("level", f64::from(p.food))
                                && is("saturation", f64::from(p.saturation))
                        }
                        "gamemode" => {
                            let mode = super::selectors::mode_name(p.mode);
                            want.as_array().is_some_and(|l| l.iter().any(|m| m == mode))
                        }
                        _ => false,
                    })
                })
            }
            _ => false,
        }
    })
}

fn effects_of(all: &[effects::ActiveEffect]) -> Vec<(i32, i32, i32)> {
    all.iter()
        .map(|e| (e.id, i32::from(e.amplifier), e.duration))
        .collect()
}

/// Whether a stack is as an item predicate asks.
pub(super) fn item(p: &Value, s: &Stack) -> bool {
    let Some(all) = p.as_object() else {
        return !s.is_empty();
    };
    if s.is_empty() {
        return false;
    }
    let name = ItemInfo::get(s.item).map_or("", |i| i.name);
    all.iter().all(|(key, want)| match key.as_str() {
        "items" => one_of("minecraft:item", want, name),
        "count" => between(want, f64::from(s.count)),
        "components" => {
            let nbt = s.to_nbt();
            let has = nbt.compound("components").cloned().unwrap_or_default();
            want.as_object().is_some_and(|o| {
                o.iter().all(|(k, v)| {
                    let k = super::selectors::full_name(k);
                    has.get(&k)
                        .is_some_and(|t| crate::snbt::matches(&tag_of(v), t))
                })
            })
        }
        "predicates" => want.as_object().is_some_and(|o| {
            o.iter()
                .all(|(k, v)| match k.trim_start_matches("minecraft:") {
                    "damage" => {
                        let most = ItemInfo::get(s.item).map_or(0, |i| i.max_damage);
                        let is = |k: &str, n: i32| v[k].is_null() || between(&v[k], n.into());
                        is("damage", s.damage) && is("durability", most - s.damage)
                    }
                    kind @ ("enchantments" | "stored_enchantments") => {
                        let stored = s.stores_enchantments();
                        if stored != (kind == "stored_enchantments") {
                            return false;
                        }
                        v.as_array().is_some_and(|all| {
                            all.iter().all(|want| {
                                s.enchants.iter().any(|(id, level)| {
                                    let name = crate::enchanting::enchantment_name(id);
                                    let kinds = &want["enchantments"];
                                    (kinds.is_null()
                                        || one_of(
                                            "minecraft:enchantment",
                                            kinds,
                                            name.unwrap_or_default(),
                                        ))
                                        && (want["levels"].is_null()
                                            || between(&want["levels"], f64::from(level)))
                                })
                            })
                        })
                    }
                    _ => false,
                })
        }),
        _ => false,
    })
}

pub(super) fn block(w: &World, p: &Value, at: BlockPos) -> bool {
    let Some(state) = w.loaded_block(at) else {
        return false;
    };
    let info = BlockInfo::of(state);
    if !p["blocks"].is_null() && !one_of("minecraft:block", &p["blocks"], info.name) {
        return false;
    }
    let states = p["state"].as_object().is_none_or(|o| {
        o.iter().all(|(key, want)| {
            let Some(v) = info.property(state, key) else {
                return false;
            };
            match want {
                Value::Object(_) => v.parse().is_ok_and(|v| between(want, v)),
                Value::String(s) => s == v,
                other => {
                    let text = other.to_string();
                    text == *v
                }
            }
        })
    });
    let nbt = p["nbt"].is_null() || {
        let want = match &p["nbt"] {
            Value::String(s) => crate::snbt::parse(s).ok(),
            other => Some(tag_of(other)),
        };
        let has = w.block_nbt(at);
        want.zip(has)
            .is_some_and(|(want, has)| crate::snbt::matches(&want, &Tag::Compound(has)))
    };
    states && nbt && p["components"].is_null() && p["predicates"].is_null()
}

fn location(w: &World, p: &Value, pos: [f64; 3]) -> bool {
    let Some(all) = p.as_object() else {
        return true;
    };
    let at = super::block_index::cell_of(pos);
    all.iter().all(|(key, want)| match key.as_str() {
        "position" => {
            let is = |k: &str, v: f64| want[k].is_null() || between(&want[k], v);
            is("x", pos[0]) && is("y", pos[1]) && is("z", pos[2])
        }
        "biomes" => w
            .biome_at(at.x, at.y, at.z)
            .is_some_and(|b| one_of("minecraft:worldgen/biome", want, &b)),
        "block" => block(w, want, at),
        "dimension" => {
            want.as_str().map(super::selectors::full_name).as_deref() == Some(w.dimension.name())
        }
        "fluid" => {
            let fluid = w.loaded_block(at).and_then(crate::blocks::fluid::fluid_at);
            let name =
                match fluid.map(|f| (f.fluid == crate::blocks::fluid::Fluid::Water, f.source)) {
                    None => "minecraft:empty",
                    Some((true, true)) => "minecraft:water",
                    Some((true, false)) => "minecraft:flowing_water",
                    Some((false, true)) => "minecraft:lava",
                    Some((false, false)) => "minecraft:flowing_lava",
                };
            want["state"].is_null()
                && w.loaded_block(at).is_some()
                && (want["fluids"].is_null() || one_of("minecraft:fluid", &want["fluids"], name))
        }
        "light" => {
            let level = w.loaded_block(at).map(|_| w.light_level(at));
            want["light"].is_null() || level.is_some_and(|l| between(&want["light"], f64::from(l)))
        }
        "can_see_sky" => want.as_bool() == Some(w.sees_sky(at)),
        "structures" => match want {
            Value::Array(all) => all
                .iter()
                .filter_map(Value::as_str)
                .any(|s| w.is_in_structure(at, s)),
            other => other.as_str().is_some_and(|s| w.is_in_structure(at, s)),
        },
        "smokey" => want.as_bool() == Some(w.is_smoked(at)),
        _ => false,
    })
}

/// A number provider as commands write it: a number or `{"type":...}`. Those of data packs
/// are not read, so a name is `None`.
pub(super) fn provider(text: &str) -> Option<Value> {
    match crate::snbt::parse(text).ok()? {
        Tag::String(_) => None,
        tag => Some(json_of(&tag)),
    }
}

/// What a number provider provides: a number, one by its name, or `{"type":...}`. `None`
/// if it cannot say.
pub(super) fn number(
    w: &World,
    n: &Value,
    id: Option<i32>,
    pos: [f64; 3],
    depth: u32,
) -> Option<f64> {
    if depth == 0 {
        LEFT.set(MAX_ASKED);
    }
    if depth > MAX_DEPTH {
        return None;
    }
    let get = |n: &Value| number(w, n, id, pos, depth + 1);
    let o = match n {
        Value::Object(o) => o,
        other => return other.as_f64(),
    };
    let field = |key: &str| o.get(key).and_then(get);
    let or_none = |key: &str| match o.get(key) {
        Some(n) => get(n),
        None => Some(0.0),
    };
    let list = || -> Option<Vec<f64>> {
        let all = ["inputs", "operands", "summands"]
            .iter()
            .find_map(|k| o.get(*k))?;
        match all {
            Value::Array(all) => all.iter().map(get).collect(),
            one => Some(vec![get(one)?]),
        }
    };
    let fine = |v: f64| v.is_finite().then_some(v);
    match short(o.get("type")?) {
        "constant" => o.get("value")?.as_f64(),
        "abs" => Some(field("input")?.abs()),
        "negate" => Some(-field("input")?),
        "ceil" => Some(field("input")?.ceil()),
        "floor" => Some(field("input")?.floor()),
        "truncate" | "from_float" => Some(field("input")?.trunc()),
        "from_int" => field("input"),
        "round" => Some((field("input")? + 0.5).floor()),
        "sin" => Some(field("input")?.sin()),
        "cos" => Some(field("input")?.cos()),
        "sqrt" => fine(field("input")?.sqrt()),
        "add" | "sum" => fine(list()?.iter().sum()),
        "mul" => fine(list()?.iter().product()),
        "avg" => {
            let all = list()?;
            fine(all.iter().sum::<f64>() / all.len() as f64)
        }
        "min" => list()?.into_iter().reduce(f64::min),
        "max" => list()?.into_iter().reduce(f64::max),
        "length" => fine(list()?.iter().map(|v| v * v).sum::<f64>().sqrt()),
        "sub" => Some(field("left")? - field("right")?),
        "div" => fine(field("left")? / field("right")?),
        "mod" => fine(field("left")? % field("right")?),
        "floor_div" => fine((field("left")? / field("right")?).floor()),
        "floor_mod" => {
            let (a, b) = (field("left")?, field("right")?);
            fine(a - b * (a / b).floor())
        }
        "pow" => fine(field("base")?.powf(field("exponent")?)),
        "uniform" => {
            let (min, max) = (field("min")?, field("max")?);
            if max <= min {
                return Some(min);
            }
            // Whole bounds are taken for a whole number's.
            Some(match min.fract() == 0.0 && max.fract() == 0.0 {
                true => (min + random() * (max - min + 1.0)).floor().min(max),
                false => min + random() * (max - min),
            })
        }
        "binomial" => {
            let (n, p) = (field("n")? as i64, field("p")?);
            Some((0..n.min(MAX_TRIALS)).filter(|_| random() < p).count() as f64)
        }
        "conditional" => {
            let holds = holds(w, o.get("condition")?, id, pos, depth + 1);
            or_none(if holds { "on_true" } else { "on_false" })
        }
        "number_dispatcher" => {
            for case in o.get("cases")?.as_array()? {
                if holds(w, &case["condition"], id, pos, depth + 1) {
                    return get(&case["value"]);
                }
            }
            or_none("default")
        }
        "weighted_list" => {
            let all = o.get("distribution")?.as_array()?;
            let weight = |e: &Value| e["weight"].as_f64().unwrap_or(1.0).max(0.0);
            let mut left = random() * all.iter().map(weight).sum::<f64>();
            for e in all {
                left -= weight(e);
                if left < 0.0 {
                    return get(&e["data"]);
                }
            }
            get(&all.last()?["data"])
        }
        "score" => {
            let target = o.get("target")?;
            let holder = match short(&target["type"]) {
                "fixed" => target["name"].as_str().map(str::to_owned),
                _ => {
                    let who = target["target"].as_str().or(target.as_str());
                    id.filter(|_| who == Some("this"))
                        .and_then(|id| w.holder(id))
                }
            };
            let objective = o.get("score")?.as_str()?;
            let v = holder.and_then(|h| {
                let b = w.board.lock();
                b.score(&h, objective).map(|s| f64::from(s.value))
            });
            let scale = o.get("scale").and_then(Value::as_f64).unwrap_or(1.0);
            v.map(|v| v * scale).or_else(|| or_none("fallback"))
        }
        "storage" => {
            let nbt = w.storage_nbt(&super::selectors::full_name(o.get("storage")?.as_str()?));
            let path = Path::parse(o.get("path")?.as_str()?).ok()?;
            let found = path.find(&Tag::Compound(nbt));
            found
                .first()
                .and_then(Tag::as_f64)
                .or_else(|| or_none("fallback"))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_computed() {
        let w = crate::world::command_tests::world();
        let n = |text: &str| number(&w, &serde_json::from_str(text).unwrap(), None, [0.0; 3], 0);
        assert_eq!(n("5"), Some(5.0));
        assert_eq!(
            n(r#"{"type":"add","inputs":[1,2,{"type":"negate","input":4}]}"#),
            Some(-1.0)
        );
        assert_eq!(
            n(r#"{"type":"minecraft:floor_mod","left":-7,"right":3}"#),
            Some(2.0)
        );
        assert_eq!(n(r#"{"type":"mod","left":-7,"right":3}"#), Some(-1.0));
        assert_eq!(n(r#"{"type":"div","left":1,"right":0}"#), None);
        assert_eq!(n(r#"{"type":"length","inputs":[3,4]}"#), Some(5.0));
        assert_eq!(n(r#"{"type":"nope"}"#), None);
        assert_eq!(
            n(r#"{"type":"score","target":{"type":"fixed","name":"x"},"score":"y","fallback":7}"#),
            Some(7.0)
        );
        for _ in 0..200 {
            let v = n(r#"{"type":"uniform","min":1,"max":3}"#).unwrap();
            assert!([1.0, 2.0, 3.0].contains(&v));
        }
        assert_eq!(
            n(
                r#"{"type":"conditional","condition":{"condition":"inverted","term":{"condition":"random_chance","chance":0}},"on_true":9}"#
            ),
            Some(9.0)
        );
    }

    #[test]
    fn what_is_not_known_never_holds() {
        let w = crate::world::command_tests::world();
        let p = |text: &str| {
            holds(
                &w,
                &serde_json::from_str(text).unwrap(),
                None,
                [0.5, -60.0, 0.5],
                0,
            )
        };
        assert!(p(r#"[]"#));
        assert!(!p(r#"{"condition":"killed_by_player"}"#));
        assert!(!p(r#"{"condition":"something_new"}"#));
        assert!(p(
            r#"{"condition":"location_check","offsetY":-1,"predicate":{"block":{"blocks":"grass_block"}}}"#
        ));
        assert!(!p(
            r#"{"condition":"location_check","predicate":{"whatever":1}}"#
        ));
        assert!(p(
            r#"{"condition":"any_of","terms":[{"condition":"random_chance","chance":0},{"condition":"random_chance","chance":1}]}"#
        ));
    }
}
