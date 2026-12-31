//! `/particle`: what a particle is written like in commands (Minecraft Wiki:
//! Commands/particle, Particle format) and in the packet that shows it (Java Edition
//! protocol/Particles).

use levitas_nbt::{Compound, Tag};

use super::commands::fail;
use super::*;
use crate::snbt::{Cursor, Parsed};

/// How far particles are seen, and with `force`.
const SEEN: f64 = 32.0;
const SEEN_FORCED: f64 = 512.0;

/// A particle and its options, ready to be sent.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Particle {
    pub name: String,
    kind: i32,
    options: Vec<u8>,
}

/// Where and how many.
#[derive(Debug, Clone, Copy)]
pub(super) struct Cloud {
    pub at: [f64; 3],
    pub spread: [f64; 3],
    pub speed: f32,
    pub count: i32,
    pub force: bool,
}

/// A colour: one number, or a list of parts from 0 to 1, with the opacity last if there
/// is one.
fn color(tag: &Tag) -> Option<i32> {
    if let Some(v) = tag.as_i64() {
        return Some(v as i32);
    }
    let Tag::List(parts) = tag else {
        return None;
    };
    let parts: Option<Vec<f64>> = parts.iter().map(Tag::as_f64).collect();
    let part = |v: f64| (v.clamp(0.0, 1.0) * 255.0).floor() as u32;
    let (rgb, alpha) = match parts?[..] {
        [r, g, b] => ([r, g, b], 1.0),
        [r, g, b, a] => ([r, g, b], a),
        _ => return None,
    };
    let packed = part(alpha) << 24 | part(rgb[0]) << 16 | part(rgb[1]) << 8 | part(rgb[2]);
    Some(packed as i32)
}

impl Particle {
    /// Reads `dust{color:[1,0,0],scale:1}`.
    pub fn read(text: &str) -> Parsed<Particle> {
        let mut c = Cursor::new(text);
        let name = c.id()?;
        let bad = |what: &str| {
            fail(
                "particle.invalidOptions",
                "Can't parse particle options: %s",
                vec![what.into()],
            )
        };
        let kind = levitas_registry::particle::NAMES
            .iter()
            .position(|n| *n == name)
            .ok_or_else(|| {
                fail(
                    "particle.notFound",
                    "Unknown particle: %s",
                    vec![name.as_str().into()],
                )
            })? as i32;
        let nbt = match c.peek() {
            Some('{') => c.compound()?,
            _ => Compound::new(),
        };
        let w = options(&name, &nbt).map_err(|key| bad(&format!("No key {key}")))?;
        // The writer begins with the packet's ID, one byte here.
        let options = w.into_frame()[1..].to_vec();
        Ok(Particle {
            name,
            kind,
            options,
        })
    }

    pub fn packet(&self, c: &Cloud) -> Writer {
        Writer::packet(clientbound::LEVEL_PARTICLES)
            .varint(self.kind)
            .bytes(&self.options)
            .bool(c.force) // past the client's limit of particles
            .bool(c.force) // even if it is set to show few
            .f64(c.at[0])
            .f64(c.at[1])
            .f64(c.at[2])
            .f32(c.spread[0] as f32)
            .f32(c.spread[1] as f32)
            .f32(c.spread[2] as f32)
            .f32(c.speed)
            .f32(c.speed)
            .f32(c.speed)
            .varint(c.count)
            .varint(0) // default randomization
    }
}

/// The options of a particle as clients read them, or the name of the one that is missing.
fn options<'a>(name: &str, nbt: &Compound) -> Result<Writer, &'a str> {
    let w = Writer::packet(0);
    let float = |key: &'a str| nbt.float(key).map(|v| v as f32).ok_or(key);
    let int = |key: &'a str| nbt.int(key).map(|v| v as i32).ok_or(key);
    let tint = |key: &'a str| nbt.get(key).and_then(color).ok_or(key);
    let power = || nbt.float("power").unwrap_or(1.0) as f32;
    Ok(match name.strip_prefix("minecraft:").unwrap_or(name) {
        "block" | "block_marker" | "falling_dust" | "dust_pillar" | "block_crumble" => {
            let state = nbt.get("block_state").and_then(block_of);
            w.varint(i32::from(state.ok_or("block_state")?))
        }
        "dust" => w.i32(tint("color")?).f32(float("scale")?.clamp(0.01, 4.0)),
        "dust_color_transition" => w
            .i32(tint("from_color")?)
            .i32(tint("to_color")?)
            .f32(float("scale")?.clamp(0.01, 4.0)),
        "effect" | "instant_effect" => w
            .i32(nbt.get("color").and_then(color).unwrap_or(-1))
            .f32(power()),
        "entity_effect" | "flash" | "tinted_leaves" => w.i32(tint("color")?),
        "dragon_breath" => w.f32(power()),
        "sculk_charge" => w.f32(float("roll")?),
        "shriek" => w.varint(int("delay")?),
        // The wiki's Particle format does not name the fields of the geysers' options;
        // these are the names on the protocol page.
        "geyser" | "geyser_plume" => w.i32(int("water_blocks")?),
        "geyser_base" | "geyser_poof" => w
            .i32(int("water_blocks")?)
            .f32(float("burst_impulse_base")?),
        "item" => {
            let saved = match nbt.get("item") {
                Some(Tag::String(id)) => {
                    Compound::new().with("id", super::selectors::full_name(id))
                }
                Some(Tag::Compound(c)) => c.clone(),
                _ => return Err("item"),
            };
            let stack = Stack::from_nbt(&saved.with("count", 1));
            if stack.is_empty() {
                return Err("item");
            }
            // As a stack template, like the results of recipes in 26.3. The protocol page
            // still says a slot, which is as long for a single item without components.
            crate::inventory::write_template(w, stack)
        }
        "trail" => {
            let target = nbt.get("target").and_then(triple).ok_or("target")?;
            w.f64(target[0])
                .f64(target[1])
                .f64(target[2])
                .i32(tint("color")?)
                .varint(int("duration")?)
        }
        "vibration" => {
            let to = nbt.compound("destination").ok_or("destination")?;
            let pos = to.get("pos").and_then(triple).ok_or("pos")?;
            w.varint(0) // a block
                .position(super::block_index::cell_of(pos))
                .varint(int("arrival_in_ticks")?)
        }
        _ => w,
    })
}

fn triple(tag: &Tag) -> Option<[f64; 3]> {
    if let Tag::IntArray(v) = tag {
        return <[i32; 3]>::try_from(&v[..]).ok().map(|v| v.map(f64::from));
    }
    let Tag::List(list) = tag else {
        return None;
    };
    let all: Option<Vec<f64>> = list.iter().map(Tag::as_f64).collect();
    all?.try_into().ok()
}

/// A block state by its name, or as `{Name:...,Properties:{...}}`.
pub(super) fn block_of(tag: &Tag) -> Option<u16> {
    match tag {
        Tag::String(id) => {
            BlockInfo::by_name(&super::selectors::full_name(id)).map(|b| b.default_state)
        }
        Tag::Compound(c) => {
            let id = c.str("Name").or_else(|| c.str("id"))?;
            let info = BlockInfo::by_name(&super::selectors::full_name(id))?;
            let props = c
                .compound("Properties")
                .or_else(|| c.compound("properties"));
            let pairs = props.into_iter().flat_map(Compound::iter);
            Some(info.state_with(pairs.filter_map(|(k, v)| Some((k, v.as_str()?)))))
        }
        _ => None,
    }
}

impl World {
    /// Shows particles to players near enough, or to some of them. Returns to how many.
    pub(super) fn show_particles(
        &mut self,
        particle: &Particle,
        cloud: &Cloud,
        viewers: Option<&[i32]>,
    ) -> i32 {
        let f = frame(particle.packet(cloud));
        let reach = if cloud.force { SEEN_FORCED } else { SEEN };
        let mut shown = 0;
        for (id, p) in &mut self.players {
            if viewers.is_some_and(|v| !v.contains(id)) {
                continue;
            }
            let far: f64 = (0..3).map(|i| (p.pos[i] - cloud.at[i]).powi(2)).sum();
            if far < reach * reach {
                p.deliver(&f);
                shown += 1;
            }
        }
        shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_read_as_the_wiki_says() {
        let len = |t: &str| Particle::read(t).map(|p| p.options.len());
        assert_eq!(len("flame"), Ok(0));
        assert_eq!(len("dust{color:[1.0,0.5,0.0],scale:1}"), Ok(8));
        assert_eq!(len("minecraft:entity_effect{color:[1,0,0,0.5]}"), Ok(4));
        assert_eq!(len("block{block_state:stone}"), Ok(1));
        assert_eq!(
            len("falling_dust{block_state:{Name:\"oak_log\",Properties:{axis:x}}}"),
            Ok(2)
        );
        assert_eq!(len("trail{target:[1,2,3],color:255,duration:20}"), Ok(29));
        assert!(len("dust").is_err());
        assert!(len("item{item:nope}").is_err());
        assert!(len("nope").is_err());
        assert_eq!(
            color(&Tag::from(vec![Tag::from(1), Tag::from(0), Tag::from(0)])),
            Some(0xFFFF_0000_u32 as i32)
        );
    }
}
