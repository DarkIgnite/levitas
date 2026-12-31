//! `/attribute`, and what it leaves on an entity (Minecraft Wiki: Commands/attribute,
//! Attribute): another base value and modifiers of its own. Nearly no entity has any, so
//! what an attribute is without them stays with whoever asks for it, and
//! [`Tuned::apply`] puts them on top.

use std::collections::BTreeMap;

use levitas_nbt::{Compound, Tag};
use levitas_registry::attribute;

use super::attributes::Modifier;
use super::commands::{fail, Args};
use super::*;
use crate::snbt::Parsed;
use crate::text::Text;

/// The most modifiers one attribute of one entity takes from commands.
const MAX_MODIFIERS: usize = 256;

/// Every attribute's default and range.
const RANGES: [(&str, f64, f64, f64); 40] = [
    ("air_drag_modifier", 1.0, 0.0, 2048.0),
    ("armor", 0.0, 0.0, 30.0),
    ("armor_toughness", 0.0, 0.0, 20.0),
    ("attack_damage", 2.0, 0.0, 2048.0),
    ("attack_knockback", 0.0, 0.0, 5.0),
    ("attack_speed", 4.0, 0.0, 1024.0),
    ("below_name_distance", 10.0, 0.0, 512.0),
    ("block_break_speed", 1.0, 0.0, 1024.0),
    ("block_interaction_range", 4.5, 0.0, 64.0),
    ("bounciness", 0.0, 0.0, 1.0),
    ("burning_time", 1.0, 0.0, 1024.0),
    ("camera_distance", 4.0, 0.0, 32.0),
    ("entity_interaction_range", 3.0, 0.0, 64.0),
    ("explosion_knockback_resistance", 0.0, 0.0, 1.0),
    ("fall_damage_multiplier", 1.0, 0.0, 100.0),
    ("flying_speed", 0.4, 0.0, 1024.0),
    ("follow_range", 32.0, 0.0, 2048.0),
    ("friction_modifier", 1.0, 0.0, 2048.0),
    ("gravity", 0.08, -1.0, 1.0),
    ("jump_strength", 0.42, 0.0, 32.0),
    ("knockback_resistance", 0.0, -2.0, 1.0),
    ("luck", 0.0, -1024.0, 1024.0),
    ("max_absorption", 0.0, 0.0, 2048.0),
    ("max_health", 20.0, 1.0, 1024.0),
    ("mining_efficiency", 0.0, 0.0, 1024.0),
    ("movement_efficiency", 0.0, 0.0, 1.0),
    ("movement_speed", 0.7, 0.0, 1024.0),
    ("name_tag_distance", 64.0, 0.0, 512.0),
    ("oxygen_bonus", 0.0, 0.0, 1024.0),
    ("safe_fall_distance", 3.0, -1024.0, 1024.0),
    ("scale", 1.0, 0.0625, 16.0),
    ("sneaking_speed", 0.3, 0.0, 1.0),
    ("spawn_reinforcements", 0.0, 0.0, 1.0),
    ("step_height", 0.6, 0.0, 10.0),
    ("submerged_mining_speed", 0.2, 0.0, 20.0),
    ("sweeping_damage_ratio", 0.0, 0.0, 1.0),
    ("tempt_range", 10.0, 0.0, 2048.0),
    ("water_movement_efficiency", 0.0, 0.0, 1.0),
    ("waypoint_receive_range", 0.0, 0.0, 6e7),
    ("waypoint_transmit_range", 0.0, 0.0, 6e7),
];

/// Those only players have.
const PLAYERS_ONLY: [i32; 8] = [
    attribute::ATTACK_SPEED,
    attribute::BLOCK_BREAK_SPEED,
    attribute::BLOCK_INTERACTION_RANGE,
    attribute::ENTITY_INTERACTION_RANGE,
    attribute::LUCK,
    attribute::MINING_EFFICIENCY,
    attribute::SUBMERGED_MINING_SPEED,
    attribute::SWEEPING_DAMAGE_RATIO,
];

/// Those horses roll for themselves (`horses.rs`).
const OF_HORSES: [i32; 3] = [
    attribute::MOVEMENT_SPEED,
    attribute::JUMP_STRENGTH,
    attribute::MAX_HEALTH,
];

fn short_name(id: i32) -> &'static str {
    let name = usize::try_from(id)
        .ok()
        .and_then(|i| attribute::NAMES.get(i));
    name.map_or("", |n| n.trim_start_matches("minecraft:"))
}

fn range(id: i32) -> (f64, f64, f64) {
    let name = short_name(id);
    RANGES
        .iter()
        .find(|r| r.0 == name)
        .map_or((0.0, f64::MIN, f64::MAX), |r| (r.1, r.2, r.3))
}

/// An attribute's base value for a player.
pub(super) fn base_of_player(id: i32) -> f64 {
    match id {
        attribute::ATTACK_DAMAGE => 1.0,
        attribute::MOVEMENT_SPEED => 0.1,
        attribute::WAYPOINT_RECEIVE_RANGE | attribute::WAYPOINT_TRANSMIT_RANGE => 6e7,
        other => range(other).0,
    }
}

/// A value with modifiers on it: first what is added, then the shares of that, then what
/// multiplies it all.
fn modified<'a>(base: f64, all: impl Iterator<Item = &'a Modifier> + Clone) -> f64 {
    let of = |op: u8| all.clone().filter(move |m| m.2 == op).map(|m| m.1);
    let sum = base + of(0).sum::<f64>();
    let sum = sum + sum * of(1).sum::<f64>();
    of(2).fold(sum, |v, m| v * (1.0 + m))
}

fn within(id: i32, v: f64) -> f64 {
    let (_, min, max) = range(id);
    if v.is_nan() {
        min
    } else {
        v.clamp(min, max)
    }
}

/// What commands changed about an entity's attributes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tuned {
    pub(super) base: BTreeMap<i32, f64>,
    pub(super) added: BTreeMap<i32, Vec<Modifier>>,
}

impl Player {
    /// What an attribute comes to that is `value` with all that Levitas itself puts on it
    /// (`ItemInfo`, effects, ...): with what `/attribute` changed, and the modifiers of
    /// what the player holds and wears (`item_attributes.rs`).
    pub(super) fn attribute(&self, id: i32, value: f64) -> f64 {
        let (tuned, items) = (&self.attributes, &self.item_modifiers);
        if !tuned.touches(id) && !items.iter().any(|(a, _)| *a == id) {
            return value;
        }
        let shift = tuned.base.get(&id).map_or(0.0, |b| b - base_of_player(id));
        let added = tuned.added.get(&id).map_or(&[][..], |a| a);
        let items = items.iter().filter(|(a, _)| *a == id).map(|(_, m)| m);
        let all = modified(value + shift, added.iter().chain(items));
        // Amounts too large to add up cancel out into nothing sensible.
        if all.is_nan() {
            return value;
        }
        within(id, all)
    }
}

impl Tuned {
    pub fn is_empty(&self) -> bool {
        self.base.is_empty() && self.added.is_empty()
    }

    pub(super) fn touches(&self, id: i32) -> bool {
        self.base.contains_key(&id) || self.added.contains_key(&id)
    }

    /// The attributes that are not as they would be.
    pub(super) fn touched(&self) -> impl Iterator<Item = i32> + '_ {
        let more = self.added.keys().filter(|id| !self.base.contains_key(id));
        self.base.keys().chain(more).copied()
    }

    /// What an attribute comes to that has `base` as its own base value and is `value`
    /// with all that Levitas itself puts on it.
    pub fn apply(&self, id: i32, base: f64, value: f64) -> f64 {
        if self.is_empty() || !self.touches(id) {
            return value;
        }
        let value = value + self.base.get(&id).map_or(0.0, |b| b - base);
        let added = self.added.get(&id).map_or(&[][..], |a| a);
        within(id, modified(value, added.iter()))
    }

    /// The same for something that is only known as a multiple of an attribute.
    pub fn factor(&self, id: i32, base: f64) -> f64 {
        if self.is_empty() || base == 0.0 {
            return 1.0;
        }
        self.apply(id, base, base) / base
    }

    /// Writes them into an entity's data.
    pub(super) fn write(&self, nbt: &mut Compound, base: impl Fn(i32) -> f64) {
        if self.is_empty() {
            return;
        }
        let mut out: Vec<Tag> = nbt.list("attributes").unwrap_or_default().to_vec();
        for id in self.touched() {
            let name = attribute::NAMES[id as usize];
            out.retain(|t| t.as_compound().and_then(|c| c.str("id")) != Some(name));
            let added = self.added.get(&id).map_or(&[][..], |a| a);
            let base = self.base.get(&id).copied().unwrap_or_else(|| base(id));
            let mut one = Compound::new().with("id", name).with("base", base);
            if !added.is_empty() {
                let list: Vec<Tag> = added
                    .iter()
                    .map(|(id, amount, op)| {
                        Tag::Compound(
                            Compound::new()
                                .with("id", id.as_str())
                                .with("amount", *amount)
                                .with("operation", OPERATIONS[usize::from(*op).min(2)]),
                        )
                    })
                    .collect();
                one.insert("modifiers", list);
            }
            out.push(Tag::Compound(one));
        }
        nbt.insert("attributes", out);
    }

    /// Reads them back: base values unlike `base`, and every modifier but those the game
    /// works out by itself, which vanilla saves as well.
    pub(super) fn read(nbt: &Compound, base: impl Fn(i32) -> f64) -> Tuned {
        let mut out = Tuned::default();
        for one in nbt.list("attributes").unwrap_or_default() {
            let Some(one) = one.as_compound() else {
                continue;
            };
            let Some(id) = one.str("id").and_then(id_of) else {
                continue;
            };
            let v = one.get("base").and_then(Tag::as_f64);
            if let Some(v) = v.filter(|v| v.is_finite() && (v - base(id)).abs() > 1e-6) {
                out.base.insert(id, v);
            }
            let mods: Vec<Modifier> = one
                .list("modifiers")
                .unwrap_or_default()
                .iter()
                .filter_map(|m| {
                    let m = m.as_compound()?;
                    if is_made_anew(m.str("id")?) {
                        return None;
                    }
                    let amount = m.get("amount")?.as_f64().filter(|v| v.is_finite())?;
                    let op = OPERATIONS
                        .iter()
                        .position(|&o| Some(o) == m.str("operation"))?;
                    Some((m.str("id")?.to_owned(), amount, op as u8))
                })
                .take(MAX_MODIFIERS)
                .collect();
            if !mods.is_empty() {
                out.added.insert(id, mods);
            }
        }
        out
    }
}

const OPERATIONS: [&str; 3] = ["add_value", "add_multiplied_base", "add_multiplied_total"];

/// Whether a modifier comes from what an entity is or has now, not from a command: a
/// status effect, or the shell of a shulker (Minecraft Wiki: Attribute, "Vanilla
/// modifiers"). Kept, it would count twice, and stay when its cause is gone.
fn is_made_anew(id: &str) -> bool {
    let id = id.strip_prefix("minecraft:").unwrap_or(id);
    id.starts_with("effect.") || id == "covered"
}

fn id_of(name: &str) -> Option<i32> {
    let name = super::selectors::full_name(name);
    let at = attribute::NAMES.iter().position(|n| *n == name);
    at.map(|i| i as i32)
}

impl mobs::Mob {
    /// The base value of an attribute, `None` if this kind of mob does not have it.
    fn attribute_base(&self, id: i32) -> Option<f64> {
        if PLAYERS_ONLY.contains(&id) {
            return None;
        }
        let s = self.kind.stats()?;
        if let Some(h) = &self.horse {
            match id {
                attribute::MOVEMENT_SPEED => return Some(h.speed),
                attribute::JUMP_STRENGTH => return Some(h.jump),
                attribute::MAX_HEALTH => return Some(f64::from(h.max_health)),
                _ => {}
            }
        }
        Some(match id {
            attribute::MAX_HEALTH => f64::from(self.natural_health()),
            attribute::MOVEMENT_SPEED if s.speed > 0.0 => s.speed,
            attribute::FLYING_SPEED => Some(s.flying_speed).filter(|v| *v > 0.0)?,
            attribute::ATTACK_DAMAGE => Some(f64::from(s.attack)).filter(|v| *v > 0.0)?,
            attribute::FOLLOW_RANGE => s.follow,
            attribute::ARMOR => f64::from(s.armor),
            attribute::KNOCKBACK_RESISTANCE => s.knockback_resistance,
            other => range(other).0,
        })
    }

    /// Reads what commands changed back from an entity's data.
    pub(super) fn read_attributes(&mut self, nbt: &Compound) {
        if nbt.list("attributes").is_some_and(|l| !l.is_empty()) {
            let own = |id| self.attribute_base(id).unwrap_or(range(id).0);
            // Vanilla rolls some of these for each mob; they are kept as they are.
            let mut read = Tuned::read(nbt, own);
            if self.horse.is_some() {
                read.base.retain(|id, _| !OF_HORSES.contains(id));
            }
            self.attributes = read;
        }
    }

    pub(super) fn write_attributes(&self, nbt: &mut Compound) {
        let own = |id| self.attribute_base(id).unwrap_or(range(id).0);
        self.attributes.write(nbt, own);
    }

    /// Tells clients of what commands changed, for one it is shown to.
    pub(super) fn attributes_packet(&self, id: i32) -> Option<Writer> {
        if self.attributes.is_empty() {
            return None;
        }
        let all: super::attributes::Modifiers = self
            .attributes
            .touched()
            .filter_map(|a| {
                let base = self.attributes.base.get(&a).copied();
                let added = self.attributes.added.get(&a).cloned().unwrap_or_default();
                Some((a, base.or_else(|| self.attribute_base(a))?, added))
            })
            .collect();
        Some(super::attributes::attributes_packet(id, &all))
    }
}

/// What `/attribute` is to do to one attribute.
#[derive(Clone)]
enum Do {
    Look,
    Base(f64),
    Reset,
    Add(Modifier),
    Remove(String),
}

/// An attribute after that: its value, its base value and its modifiers.
struct Now {
    value: f64,
    base: f64,
    modifiers: Vec<Modifier>,
    /// What was asked for could not be done.
    refused: bool,
}

/// Changes what is tuned; `false` if that is refused.
fn change(tuned: &mut Tuned, id: i32, what: Do) -> bool {
    match what {
        Do::Look => {}
        Do::Base(v) => {
            tuned.base.insert(id, v);
        }
        Do::Reset => {
            tuned.base.remove(&id);
        }
        Do::Add(m) => {
            let list = tuned.added.entry(id).or_default();
            if list.len() >= MAX_MODIFIERS || list.iter().any(|x| x.0 == m.0) {
                return false;
            }
            list.push(m);
        }
        Do::Remove(name) => {
            let Some(list) = tuned.added.get_mut(&id) else {
                return false;
            };
            let before = list.len();
            list.retain(|m| m.0 != name);
            let removed = list.len() < before;
            if list.is_empty() {
                tuned.added.remove(&id);
            }
            return removed;
        }
    }
    true
}

impl World {
    /// Does something to an attribute of an entity. `None` if it is no living entity,
    /// `Some(None)` if it does not have the attribute.
    fn attribute(&mut self, id: i32, attribute: i32, what: Do) -> Option<Option<Now>> {
        if let Some(p) = self.players.get_mut(&id) {
            let taken = matches!(&what, Do::Add(m)
                if super::attributes::modifiers(p)
                    .iter()
                    .any(|(a, _, all)| *a == attribute && all.iter().any(|x| x.0 == m.0)));
            let refused = taken || !change(&mut p.attributes, attribute, what);
            let all = super::attributes::modifiers(p);
            let base = p.attributes.base.get(&attribute).copied();
            let base = base.unwrap_or(base_of_player(attribute));
            let found = all.into_iter().find(|(a, _, _)| *a == attribute);
            let modifiers = found.map_or_else(
                || {
                    p.attributes
                        .added
                        .get(&attribute)
                        .cloned()
                        .unwrap_or_default()
                },
                |f| f.2,
            );
            let most = p.max_health();
            p.health = p.health.min(most);
            self.sync_attributes(id);
            return Some(Some(Now {
                value: within(attribute, modified(base, modifiers.iter())),
                base,
                modifiers,
                refused,
            }));
        }
        let m = self.mobs.get_mut(&id)?;
        let Some(own) = m.attribute_base(attribute) else {
            return Some(None);
        };
        let looks = matches!(what, Do::Look);
        let refused = !change(&mut m.attributes, attribute, what);
        let mut own = own;
        if let Some(h) = m.horse.as_mut().filter(|_| OF_HORSES.contains(&attribute)) {
            if let Some(v) = m.attributes.base.remove(&attribute) {
                own = within(attribute, v);
                match attribute {
                    attribute::MOVEMENT_SPEED => h.speed = own,
                    attribute::JUMP_STRENGTH => h.jump = own,
                    _ => h.max_health = own as f32,
                }
            }
        }
        m.health = m.health.min(m.max_health());
        let base = m.attributes.base.get(&attribute).copied().unwrap_or(own);
        let modifiers = m
            .attributes
            .added
            .get(&attribute)
            .cloned()
            .unwrap_or_default();
        let natural = match attribute {
            attribute::ARMOR => f64::from(super::equipment::armor(m).0),
            attribute::ARMOR_TOUGHNESS => f64::from(super::equipment::armor(m).1),
            attribute::ATTACK_DAMAGE => f64::from(m.attack_damage()),
            _ => within(attribute, modified(base, modifiers.iter())),
        };
        if !looks && !refused {
            // Sent whole: one that was reset goes back to what it was.
            let one = vec![(attribute, base, modifiers.clone())];
            let packet = super::attributes::attributes_packet(id, &one);
            self.broadcast(packet, None);
        }
        Some(Some(Now {
            value: natural,
            base,
            modifiers,
            refused,
        }))
    }
}

fn number(v: f64) -> Text {
    Text::from(format!("{v:?}"))
}

/// A command's result: the number times the scale, without its fraction.
fn scaled(a: &Args, v: f64) -> i32 {
    (v * a.number("scale").unwrap_or(1.0)) as i32
}

pub(super) async fn run(a: Args<'_>) -> Parsed<i32> {
    let who = a.target("target").await?;
    let id = id_of(a.text("attribute")).unwrap_or(-1);
    let name = || {
        let short = short_name(id);
        Text::tr(&format!("attribute.name.{short}"), short, vec![])
    };
    let modifier = a.get("id").map(|_| a.id("id")).unwrap_or_default();
    let value = a.number::<f64>("value").unwrap_or(0.0);
    let what = if a.has("add") {
        let op = OPERATIONS.iter().position(|o| *o == a.last()).unwrap_or(0);
        Do::Add((modifier.clone(), value, op as u8))
    } else if a.has("remove") {
        Do::Remove(modifier.clone())
    } else if a.has("reset") {
        Do::Reset
    } else if a.has("set") {
        Do::Base(value)
    } else {
        Do::Look
    };
    let does = what.clone();
    let now = a.cx.on(&who, move |w, e| w.attribute(e, id, does)).await;
    let Some(now) = now.flatten() else {
        return Err(fail(
            "commands.attribute.failed.entity",
            "%s is not a valid entity for this command",
            vec![who.text],
        ));
    };
    let Some(now) = now else {
        return Err(fail(
            "commands.attribute.failed.no_attribute",
            "Entity %s has no attribute %s",
            vec![who.text, name()],
        ));
    };
    let entity = who.text;
    let no_modifier = |entity: Text| {
        fail(
            "commands.attribute.failed.no_modifier",
            "Attribute %s for entity %s has no modifier %s",
            vec![name(), entity, modifier.as_str().into()],
        )
    };
    match what {
        Do::Look if !modifier.is_empty() => {
            let Some(m) = now.modifiers.iter().find(|m| m.0 == modifier) else {
                return Err(no_modifier(entity));
            };
            a.answer(
                "commands.attribute.modifier.value.get.success",
                "Value of modifier %s on attribute %s for entity %s is %s",
                vec![modifier.as_str().into(), name(), entity, number(m.1)],
            )
            .await;
            Ok(scaled(&a, m.1))
        }
        Do::Look => {
            let (key, english, v) = if a.has("base") {
                (
                    "commands.attribute.base_value.get.success",
                    "Base value of attribute %s for entity %s is %s",
                    now.base,
                )
            } else {
                (
                    "commands.attribute.value.get.success",
                    "Value of attribute %s for entity %s is %s",
                    now.value,
                )
            };
            a.answer(key, english, vec![name(), entity, number(v)])
                .await;
            Ok(scaled(&a, v))
        }
        Do::Base(v) => {
            a.say(
                "commands.attribute.base_value.set.success",
                "Base value for attribute %s for entity %s set to %s",
                vec![name(), entity, number(v)],
            )
            .await;
            Ok(1)
        }
        Do::Reset => {
            a.say(
                "commands.attribute.base_value.reset.success",
                "Base value for attribute %s for entity %s reset to default %s",
                vec![name(), entity, number(now.base)],
            )
            .await;
            Ok(1)
        }
        Do::Add(_) if now.refused => Err(fail(
            "commands.attribute.failed.modifier_already_present",
            "Modifier %s is already present on attribute %s for entity %s",
            vec![modifier.into(), name(), entity],
        )),
        Do::Add(_) => {
            a.say(
                "commands.attribute.modifier.add.success",
                "Added modifier %s to attribute %s for entity %s",
                vec![modifier.into(), name(), entity],
            )
            .await;
            Ok(1)
        }
        Do::Remove(_) if now.refused => Err(no_modifier(entity)),
        Do::Remove(_) => {
            a.say(
                "commands.attribute.modifier.remove.success",
                "Removed modifier %s from attribute %s for entity %s",
                vec![modifier.into(), name(), entity],
            )
            .await;
            Ok(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_attribute_has_a_range_and_modifiers_add_up() {
        for (id, name) in attribute::NAMES.iter().enumerate() {
            assert!(range(id as i32).2 < f64::MAX, "{name} has no range");
        }
        let mut t = Tuned::default();
        let id = attribute::MAX_HEALTH;
        assert_eq!(t.apply(id, 20.0, 24.0), 24.0);
        t.base.insert(id, 40.0);
        assert_eq!(t.apply(id, 20.0, 24.0), 44.0);
        let list = [("a", 6.0, 0), ("b", 0.5, 1), ("c", 1.0, 2)];
        let list = list.map(|(n, v, o)| (n.to_owned(), v, o)).to_vec();
        t.added.insert(id, list);
        assert_eq!(t.apply(id, 20.0, 24.0), (44.0 + 6.0) * 1.5 * 2.0);
        t.base.insert(id, 1e9);
        assert_eq!(t.apply(id, 20.0, 20.0), 1024.0);

        let mut nbt = Compound::new();
        t.write(&mut nbt, |_| 20.0);
        assert_eq!(Tuned::read(&nbt, |_| 20.0), t);
    }
}
