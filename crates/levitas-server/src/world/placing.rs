//! `/place` (Minecraft Wiki: Commands/place, Structure file).
//!
//! Templates are read from the world's `generated` folder, where vanilla's structure
//! blocks save them, and from data packs. Of the features those are grown that Levitas can
//! grow outside of terrain generation: trees and huge mushrooms. Structures and jigsaws
//! exist only inside the terrain generator, so those two forms always fail.

use levitas_nbt::{Compound, Tag};

use super::command_world::BlockValue;
use super::commands::{fail, Args};
use super::execute::not_loaded;
use super::*;
use crate::blocks;
use crate::snbt::Parsed;

/// The most blocks a template may place: 48 blocks a side is all a structure block saves.
const MAX_BLOCKS: usize = 48 * 48 * 48 * 4;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Turn {
    /// Quarter turns clockwise, seen from above.
    quarters: u8,
    /// `left_right` turns north and south around, `front_back` east and west.
    left_right: bool,
    front_back: bool,
}

const SIDES: [&str; 4] = ["north", "east", "south", "west"];

impl Turn {
    fn of(rotation: Option<&str>, mirror: Option<&str>) -> Turn {
        Turn {
            quarters: match rotation {
                Some("clockwise_90") => 1,
                Some("180") => 2,
                Some("counterclockwise_90") => 3,
                _ => 0,
            },
            left_right: mirror == Some("left_right"),
            front_back: mirror == Some("front_back"),
        }
    }

    fn is_none(self) -> bool {
        self == Turn::default()
    }

    /// Where something `x` and `z` from the start goes.
    fn offset(self, x: f64, z: f64) -> (f64, f64) {
        let x = if self.front_back { -x } else { x };
        let z = if self.left_right { -z } else { z };
        match self.quarters {
            1 => (-z, x),
            2 => (-x, -z),
            3 => (z, -x),
            _ => (x, z),
        }
    }

    fn side(self, side: &str) -> &str {
        let Some(i) = SIDES.iter().position(|s| *s == side) else {
            return side; // up and down
        };
        let flipped = (self.left_right && i % 2 == 0) || (self.front_back && i % 2 == 1);
        let i = if flipped { i + 2 } else { i };
        SIDES[(i + usize::from(self.quarters)) % 4]
    }

    /// A block the way it stands after that.
    fn state(self, state: u16) -> u16 {
        if self.is_none() {
            return state;
        }
        let mirrored = self.left_right || self.front_back;
        let mut out = state;
        let all = BlockInfo::of(state).properties_of(state);
        for (key, value) in all {
            let new: String = match key {
                "facing" | "horizontal_facing" => self.side(value).to_owned(),
                "axis" | "horizontal_axis" if self.quarters % 2 == 1 => match value {
                    "x" => "z".to_owned(),
                    "z" => "x".to_owned(),
                    y => y.to_owned(),
                },
                // Sixteenths of a turn: signs, banners and heads.
                "rotation" => {
                    let mut r = value.parse::<i32>().unwrap_or(0);
                    if self.left_right {
                        r = 8 - r;
                    }
                    if self.front_back {
                        r = -r;
                    }
                    (r + 4 * i32::from(self.quarters))
                        .rem_euclid(16)
                        .to_string()
                }
                "hinge" if mirrored => if value == "left" { "right" } else { "left" }.to_owned(),
                "shape" if value.contains('_') => self.shape(value, mirrored),
                "orientation" => {
                    let parts: Vec<&str> = value.split('_').map(|s| self.side(s)).collect();
                    parts.join("_")
                }
                "type" if mirrored && matches!(value, "left" | "right") => {
                    if value == "left" { "right" } else { "left" }.to_owned()
                }
                side if SIDES.contains(&side) => {
                    // This side's value goes to where the side goes.
                    out = blocks::with(out, self.side(side), value);
                    continue;
                }
                _ => continue,
            };
            out = blocks::with(out, key, &new);
        }
        out
    }

    /// The shape of stairs and of rails.
    fn shape(self, value: &str, mirrored: bool) -> String {
        if value.ends_with("_left") || value.ends_with("_right") {
            if !mirrored {
                return value.to_owned();
            }
            return match value.strip_suffix("_left") {
                Some(v) => format!("{v}_right"),
                None => value.replace("_right", "_left"),
            };
        }
        if let Some(side) = value.strip_prefix("ascending_") {
            return format!("ascending_{}", self.side(side));
        }
        let mut two: Vec<&str> = value.split('_').map(|s| self.side(s)).collect();
        // They are named north and south first.
        two.sort_by_key(|s| match *s {
            "north" => 0,
            "south" => 1,
            _ if value == "east_west" || value == "north_south" => usize::from(*s == "west") + 1,
            _ => 2,
        });
        two.join("_")
    }
}

/// The state a palette entry names.
fn state_of(entry: &Compound) -> Option<u16> {
    let info = BlockInfo::by_name(entry.str("Name")?)?;
    let mut state = info.default_state;
    if let Some(properties) = entry.compound("Properties") {
        for (key, value) in properties.iter() {
            if let Some(v) = value.as_str() {
                state = info.with(state, key, v).unwrap_or(state);
            }
        }
    }
    Some(state)
}

fn three(nbt: &Compound, key: &str) -> Option<[f64; 3]> {
    let all: Vec<f64> = match nbt.get(key)? {
        Tag::IntArray(a) => a.iter().map(|&v| f64::from(v)).collect(),
        Tag::List(l) => l.iter().filter_map(Tag::as_f64).collect(),
        _ => return None,
    };
    <[f64; 3]>::try_from(all)
        .ok()
        .filter(|p| p.iter().all(|v| v.abs() < 1e5))
}

struct Order {
    at: BlockPos,
    turn: Turn,
    integrity: f64,
    seed: i32,
    strict: bool,
}

impl World {
    /// Places a template; how many blocks and entities it has.
    fn place_template(&mut self, template: &Compound, o: &Order) -> Parsed<usize> {
        let moved = |p: [f64; 3]| {
            let (x, z) = o.turn.offset(p[0], p[2]);
            BlockPos::new(o.at.x + x as i32, o.at.y + p[1] as i32, o.at.z + z as i32)
        };
        let palette = template
            .list("palette")
            .or_else(|| template.list("palettes")?.first()?.as_list())
            .unwrap_or_default();
        let palette: Vec<Option<u16>> = palette
            .iter()
            .map(|t| t.as_compound().and_then(state_of).map(|s| o.turn.state(s)))
            .collect();
        let mut rng = crate::rng::Rng::new(o.seed as u64);
        let mut blocks = Vec::new();
        for b in template
            .list("blocks")
            .unwrap_or_default()
            .iter()
            .take(MAX_BLOCKS)
        {
            let Some(b) = b.as_compound() else { continue };
            let index = b.int("state").and_then(|i| usize::try_from(i).ok());
            let state = index.and_then(|i| palette.get(i).copied().flatten());
            let (Some(state), Some(pos)) = (state, three(b, "pos")) else {
                continue;
            };
            if o.integrity < 1.0 && rng.f64() > o.integrity {
                continue;
            }
            let block = BlockValue {
                state,
                nbt: b.compound("nbt").cloned(),
            };
            blocks.push((moved(pos), block));
        }
        for (pos, _) in &blocks {
            if !self.is_loaded(*pos, *pos) {
                return Err(not_loaded());
            }
        }
        let mut placed = 0;
        for (pos, block) in &blocks {
            // What a structure block only marks as nothing stays as it is.
            if BlockInfo::of(block.state).name == "minecraft:structure_void" {
                continue;
            }
            self.place_by_command(*pos, block, true);
            placed += 1;
        }
        if !o.strict {
            for (pos, _) in &blocks {
                self.update_neighbors(*pos);
            }
        }
        for e in template
            .list("entities")
            .unwrap_or_default()
            .iter()
            .take(1024)
        {
            let Some(e) = e.as_compound() else { continue };
            let (Some(pos), Some(nbt)) = (three(e, "pos"), e.compound("nbt")) else {
                continue;
            };
            let Some(kind) = nbt.str("id").map(str::to_owned) else {
                continue;
            };
            // Turned about the middle of the block it starts in.
            let (x, z) = o.turn.offset(pos[0] - 0.5, pos[2] - 0.5);
            let at = [
                f64::from(o.at.x) + x + 0.5,
                f64::from(o.at.y) + pos[1],
                f64::from(o.at.z) + z + 0.5,
            ];
            let mut nbt = nbt.clone();
            nbt.remove("UUID");
            nbt.remove("Pos");
            if self.summon_entity(&kind, at, Some(nbt)).is_ok() {
                placed += 1;
            }
        }
        Ok(placed)
    }

    /// Grows a feature; `None` if Levitas does not know how to.
    fn place_feature(&mut self, name: &str, pos: BlockPos) -> Option<bool> {
        let block = |n: &str| BlockInfo::by_name(n).map(|b| b.default_state);
        if let Some(kind) = name.strip_prefix("huge_") {
            let small = block(&format!("minecraft:{kind}"))?;
            return Some(self.grow_huge_mushroom(pos, small));
        }
        let kind = [
            "acacia",
            "birch",
            "cherry",
            "dark_oak",
            "jungle_tree",
            "oak",
            "spruce",
        ]
        .into_iter()
        .find(|k| {
            name.strip_prefix(k)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('_'))
        })
        .or_else(|| name.contains("_poplar").then_some("poplar"))
        .filter(|_| !name.starts_with("fallen"))?;
        let kind = kind.trim_end_matches("_tree");
        let sapling = block(&format!("minecraft:{kind}_sapling"))?;
        Some(self.grow_tree_at(pos, sapling))
    }
}

pub(super) async fn run(a: Args<'_>) -> Parsed<i32> {
    let given = |name: &str| match a.get(name) {
        Some(_) => a.block(name),
        None => Ok(super::block_index::cell_of(a.src.pos)),
    };
    let here = |pos: BlockPos| vec![pos.x.into(), pos.y.into(), pos.z.into()];
    if a.get("template").is_some() {
        let id = a.id("template");
        let order = Order {
            at: given("pos")?,
            turn: Turn::of(a.get("rotation"), a.get("mirror")),
            integrity: a.number("integrity").unwrap_or(1.0),
            seed: a.int("seed", 0),
            strict: a.last() == "strict",
        };
        let of = id.clone();
        let template = a.cx.here(move |w| w.functions.template(&of)).await;
        let Some(template) = template else {
            return Err(fail(
                "commands.place.template.invalid",
                "There is no template with id \"%s\"",
                vec![id.into()],
            ));
        };
        let pos = order.at;
        let placed =
            a.cx.at(a.src.dimension, move |w| {
                w.place_template(&template, &order)
            })
            .await??;
        if placed == 0 {
            return Err(fail(
                "commands.place.template.failed",
                "Failed to place template",
                vec![],
            ));
        }
        let mut with = vec![id.into()];
        with.extend(here(pos));
        a.say(
            "commands.place.template.success",
            "Loaded template \"%s\" at %s, %s, %s",
            with,
        )
        .await;
        return Ok(1);
    }
    if a.get("feature").is_some() {
        let id = a.id("feature");
        let pos = given("pos")?;
        let name = id.trim_start_matches("minecraft:").to_owned();
        let placed =
            a.cx.at(a.src.dimension, move |w| {
                let (min, max) = (
                    BlockPos::new(pos.x - 16, pos.y, pos.z - 16),
                    BlockPos::new(pos.x + 16, pos.y, pos.z + 16),
                );
                if !w.is_loaded(min, max) {
                    return Err(not_loaded());
                }
                Ok(w.place_feature(&name, pos))
            })
            .await??;
        if placed != Some(true) {
            return Err(fail(
                "commands.place.feature.failed",
                "Failed to place feature",
                vec![],
            ));
        }
        let mut with = vec![id.into()];
        with.extend(here(pos));
        a.say(
            "commands.place.feature.success",
            "Placed \"%s\" at %s, %s, %s",
            with,
        )
        .await;
        return Ok(1);
    }
    // Structures are only made while terrain is generated.
    Err(if a.get("pool").is_some() {
        fail(
            "commands.place.jigsaw.failed",
            "Failed to generate jigsaw",
            vec![],
        )
    } else {
        fail(
            "commands.place.structure.failed",
            "Failed to place structure",
            vec![],
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(name: &str, properties: &[(&str, &str)]) -> u16 {
        let start = BlockInfo::by_name(name).unwrap().default_state;
        properties
            .iter()
            .fold(start, |s, (k, v)| blocks::with(s, k, v))
    }

    #[test]
    fn blocks_turn_and_are_mirrored() {
        let turn = Turn::of(Some("clockwise_90"), None);
        let stairs = |f, s| state("minecraft:oak_stairs", &[("facing", f), ("shape", s)]);
        assert_eq!(
            turn.state(stairs("north", "inner_left")),
            stairs("east", "inner_left")
        );
        let mirror = Turn::of(None, Some("left_right"));
        assert_eq!(
            mirror.state(stairs("north", "inner_left")),
            stairs("south", "inner_right")
        );
        assert_eq!(
            mirror.state(stairs("east", "straight")),
            stairs("east", "straight")
        );
        let log = |a| state("minecraft:oak_log", &[("axis", a)]);
        assert_eq!(turn.state(log("x")), log("z"));
        assert_eq!(turn.state(log("y")), log("y"));
        let rail = |s| state("minecraft:rail", &[("shape", s)]);
        for (from, to) in [
            ("north_south", "east_west"),
            ("east_west", "north_south"),
            ("south_east", "south_west"),
            ("north_west", "north_east"),
            ("ascending_north", "ascending_east"),
        ] {
            assert_eq!(turn.state(rail(from)), rail(to), "{from}");
        }
        let fence = |s: &str| state("minecraft:oak_fence", &[(s, "true")]);
        assert_eq!(turn.state(fence("north")), fence("east"));
        assert_eq!(turn.offset(2.0, 0.0), (0.0, 2.0));
    }
}
