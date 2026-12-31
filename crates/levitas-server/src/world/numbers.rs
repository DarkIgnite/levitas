//! Number providers of data packs, following the Minecraft Wiki (Number provider): what
//! predicates compare, and what `/compute` works out.

use levitas_nbt::Tag;

use super::conditions::Asked;
use super::predicates::Asking;
use super::*;
use crate::components::full_id;
use crate::data_paths::Path;

/// The most trials of a binomial number.
const MAX_TRIALS: i64 = 100_000;

impl World {
    /// What a number provider provides: a number, or one by its `type`. `level` is that of
    /// the enchantment asked about, if one is. `None` if it cannot say.
    pub(super) fn number(&self, n: &Tag, asked: &Asked, level: u32) -> Option<f64> {
        let c = match n {
            Tag::Compound(c) => c,
            other => return other.as_f64(),
        };
        let _asking = Asking::begin()?;
        let get = |n: &Tag| self.number(n, asked, level);
        let field = |key: &str| c.get(key).and_then(get);
        let or_none = |key: &str| match c.get(key) {
            Some(n) => get(n),
            None => Some(0.0),
        };
        let list = || -> Option<Vec<f64>> {
            let all = ["inputs", "operands", "summands"]
                .iter()
                .find_map(|k| c.get(k))?;
            match all {
                Tag::List(all) => all.iter().map(get).collect(),
                one => Some(vec![get(one)?]),
            }
        };
        let fine = |v: f64| v.is_finite().then_some(v);
        let kind = match c.str("type") {
            Some(kind) => full_id(kind),
            // Older packs leave it out.
            None if c.get("min").is_some() => "minecraft:uniform".to_owned(),
            None => return None,
        };
        match kind.strip_prefix("minecraft:")? {
            "constant" => c.get("value")?.as_f64(),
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
                    true => (min + asked.roll() * (max - min + 1.0)).floor().min(max),
                    false => min + asked.roll() * (max - min),
                })
            }
            "binomial" => {
                let (n, p) = (field("n")? as i64, field("p")?);
                let n = n.min(MAX_TRIALS);
                Some((0..n).filter(|_| asked.roll() < p).count() as f64)
            }
            "linear" => {
                let above = f64::from(level.max(1) - 1);
                Some(field("base")? + field("per_level_above_first")? * above)
            }
            "enchantment_level" => field("amount"),
            "conditional" => {
                let holds = self.passes(c.get("condition")?, asked);
                or_none(if holds { "on_true" } else { "on_false" })
            }
            "number_dispatcher" => {
                for case in c.list("cases")? {
                    let case = case.as_compound()?;
                    if self.passes(case.get("condition")?, asked) {
                        return get(case.get("value")?);
                    }
                }
                or_none("default")
            }
            "weighted_list" => {
                let all = c.list("distribution")?;
                let all: Vec<_> = all.iter().filter_map(Tag::as_compound).collect();
                let weight = |e: &levitas_nbt::Compound| e.float("weight").unwrap_or(1.0).max(0.0);
                let mut left = asked.roll() * all.iter().map(|e| weight(e)).sum::<f64>();
                for e in &all {
                    left -= weight(e);
                    if left < 0.0 {
                        return get(e.get("data")?);
                    }
                }
                get(all.last()?.get("data")?)
            }
            "score" => {
                let target = c.get("target")?;
                let about = target.as_compound();
                let fixed = about
                    .filter(|t| t.str("type").is_some_and(|t| t.ends_with("fixed")))
                    .and_then(|t| t.str("name"));
                let holder = match fixed {
                    Some(name) => Some(name.to_owned()),
                    None => {
                        let who = about
                            .and_then(|t| t.str("target"))
                            .or_else(|| target.as_str());
                        who.and_then(|who| asked.entity(who))
                            .and_then(|s| self.holder(s.id))
                    }
                };
                let objective = c.str("score")?;
                let v = holder.and_then(|h| {
                    let b = self.board.lock();
                    b.score(&h, objective).map(|s| f64::from(s.value))
                });
                let scale = c.float("scale").unwrap_or(1.0);
                v.map(|v| v * scale).or_else(|| or_none("fallback"))
            }
            "storage" => {
                let nbt = self.storage_nbt(&full_id(c.str("storage")?));
                let path = Path::parse(c.str("path")?).ok()?;
                let found = path.find(&Tag::Compound(nbt));
                found
                    .first()
                    .and_then(Tag::as_f64)
                    .or_else(|| or_none("fallback"))
            }
            _ => None,
        }
    }

    /// Whether a number is in a range whose ends are number providers, or is the one
    /// provided.
    pub(super) fn number_within(&self, range: &Tag, value: f64, asked: &Asked) -> bool {
        let bounds = range
            .as_compound()
            .filter(|c| c.get("type").is_none() && (c.get("min").or(c.get("max"))).is_some());
        let Some(c) = bounds else {
            return self.number(range, asked, 0) == Some(value);
        };
        let bound = |key: &str, passes: &dyn Fn(f64) -> bool| match c.get(key) {
            Some(n) => self.number(n, asked, 0).is_some_and(passes),
            None => true,
        };
        bound("min", &|min| value >= min) && bound("max", &|max| value <= max)
    }
}
