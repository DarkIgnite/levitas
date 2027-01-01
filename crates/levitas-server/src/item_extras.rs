//! The components of an item that `Stack` has no field for, or has one too small for: a
//! styled name, a potion of one's own, a lock, an attack range, anything a data pack or
//! command puts on an item, and the components it takes away (`!minecraft:food`).
//!
//! Stacks are `Copy`, so a set of these is stored once for the life of the server and a
//! stack holds a reference to it ([`Extra`]); two stacks with the same components hold
//! the same one. Next to the components as they are saved, a set keeps what is asked of
//! it often: its network form, and the item's properties ([`ItemInfo`]) as its
//! components change them. Reading one takes no lock.
//!
//! What a set keeps for a component `Stack` does have a field for only counts while that
//! field still says what the component did: renaming an item with a styled name leaves
//! the new name.

use levitas_world::hash::HashMap;
use std::fmt;
use std::sync::{Mutex, OnceLock, RwLock};

use levitas_nbt::{Compound, Tag};
use levitas_registry::{
    Consumable, Effect, Food, ItemInfo, OnConsume, Tool, ToolRule, ITEM_COMPONENTS,
};

use crate::components::{self, entry_id, full_id};
use crate::inventory::Stack;

/// The memory all sets may take before players can add no more of their own, by editing
/// bundles or in creative mode. What worlds hold is always kept: losing the contents of
/// a shulker box would be worse than the memory.
const PLAYER_LIMIT: usize = 256 << 20;

/// A set of components behind a stack.
#[derive(Clone, Copy)]
pub struct Extra(&'static Record);

impl PartialEq for Extra {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.0, other.0)
    }
}

impl Eq for Extra {}

impl fmt::Debug for Extra {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.0.saved)
    }
}

struct Record {
    /// As saved: `minecraft:lock`, `!minecraft:food`.
    saved: Compound,
    parts: Vec<Part>,
    /// The fields of a stack that say the same as the components here, as far as they
    /// can (`None` when none of them has a field).
    fields: Option<Box<Stack>>,
    /// Whether anything here changes the item's properties.
    changes: bool,
    /// The properties of each item that carries this set.
    infos: RwLock<Vec<(i32, &'static ItemInfo)>>,
}

/// One component of a set.
struct Part {
    name: &'static str,
    id: i32,
    /// The network form of its value; `None` if clients are not told of it.
    wire: Option<Box<[u8]>>,
    /// It is taken away rather than set.
    removed: bool,
    /// `Stack` has a field for it.
    field: bool,
}

/// What of a set applies to a stack now, for writing it out.
pub struct Applied {
    /// The stack without the fields the set speaks for.
    pub rest: Stack,
    parts: Vec<&'static Part>,
    saved: &'static Compound,
}

struct Store {
    index: HashMap<Vec<u8>, Extra>,
    bytes: usize,
}

fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(|| {
        Mutex::new(Store {
            index: HashMap::default(),
            bytes: 0,
        })
    })
}

/// Whether players may still add sets of their own (see [`PLAYER_LIMIT`]).
pub fn has_room() -> bool {
    store().lock().expect("the component store").bytes < PLAYER_LIMIT
}

/// Counts components a player made up in creative mode against [`PLAYER_LIMIT`]: names,
/// books and the like are kept elsewhere, for as long. Returns whether there is room.
pub fn player_adds(components: &Compound) -> bool {
    let size = levitas_nbt::to_bytes("", components).len();
    let mut s = store().lock().expect("the component store");
    if s.bytes >= PLAYER_LIMIT {
        return false;
    }
    s.bytes += size * 4;
    true
}

/// The default components of an item.
pub fn defaults(item: i32) -> &'static Compound {
    static PARSED: OnceLock<Vec<OnceLock<Compound>>> = OnceLock::new();
    static NONE: Compound = Compound::new();
    let all = PARSED.get_or_init(|| ITEM_COMPONENTS.iter().map(|_| OnceLock::new()).collect());
    let Some(slot) = usize::try_from(item).ok().and_then(|i| all.get(i)) else {
        return &NONE;
    };
    slot.get_or_init(|| {
        let json = serde_json::from_str(ITEM_COMPONENTS[item as usize]).unwrap_or_default();
        match crate::item_text::from_json(&json) {
            Tag::Compound(c) => c,
            _ => Compound::new(),
        }
    })
}

/// Whether two saved values are one component: by what clients would get, or, for those
/// not sent, by their contents.
pub fn equal(name: &str, a: &Tag, b: &Tag) -> bool {
    if a == b {
        return true;
    }
    if name == "minecraft:custom_name" {
        let (a, b) = (crate::item_text::simple(a), crate::item_text::simple(b));
        return a == b;
    }
    if name == "minecraft:pot_decorations" {
        let sides = |t| crate::inventory::pot_sides(t);
        return sides(a).is_some() && sides(a) == sides(b);
    }
    match (components::encode(name, a), components::encode(name, b)) {
        (Some(a), Some(b)) => a == b,
        _ => crate::predicates::same(a, b),
    }
}

/// The set for what `components` holds beyond the fields of `stack`, which was read from
/// them and has no set yet.
pub fn beyond(components: &Compound, stack: &Stack) -> Option<Extra> {
    if components.is_empty() {
        return None;
    }
    let own = stack.own_components();
    let defaults = defaults(stack.item);
    let mut rest = Compound::new();
    for (key, value) in components.iter() {
        if let Some(name) = key.strip_prefix('!') {
            // Taking away what is not there changes nothing.
            let known = components::id_of(name).is_some();
            if components.get(name).is_none() && (!known || defaults.get(name).is_some()) {
                rest.insert(key, Compound::new());
            }
            continue;
        }
        let kept = match own.get(key) {
            Some(own) => equal(key, own, value),
            None => defaults.get(key).is_some_and(|d| equal(key, d, value)),
        };
        // The name of a colour, or a level list, in the form of an older version.
        if !kept && !outdated(key, value, &own) {
            rest.insert(key, value.clone());
        }
    }
    intern(rest, Some(stack))
}

/// Whether a value is only an older way to write what the stack's field says.
fn outdated(key: &str, value: &Tag, own: &Compound) -> bool {
    match (key, value) {
        ("minecraft:dyed_color", Tag::Compound(c)) => {
            c.get("rgb").is_some() && own.get(key).is_some()
        }
        ("minecraft:enchantments" | "minecraft:stored_enchantments", Tag::Compound(c)) => c
            .compound("levels")
            .is_some_and(|l| l.is_empty() || own.get(key).is_some()),
        _ => false,
    }
}

/// The set of these components, for a stack made in the game (`None` if there are none).
pub fn unknown_of(components: &Compound) -> Option<Extra> {
    intern(components.clone(), None)
}

fn intern(mut saved: Compound, stack: Option<&Stack>) -> Option<Extra> {
    if saved.is_empty() {
        return None;
    }
    // In one order, however they were written.
    saved.sort();
    let key = levitas_nbt::to_bytes("", &saved);
    if let Some(&known) = store().lock().expect("the component store").index.get(&key) {
        return Some(known);
    }
    // Encoded without the lock: contents have sets of their own.
    let record = Record::new(saved, stack);
    let mut s = store().lock().expect("the component store");
    if let Some(&known) = s.index.get(&key) {
        return Some(known);
    }
    let sent: usize = record
        .parts
        .iter()
        .filter_map(|p| Some(p.wire.as_ref()?.len()))
        .sum();
    // Roughly: the key, the compound (about three times as large) and the rest.
    s.bytes += 256 + key.len() * 4 + sent;
    let extra = Extra(Box::leak(Box::new(record)));
    s.index.insert(key, extra);
    Some(extra)
}

impl Record {
    fn new(saved: Compound, stack: Option<&Stack>) -> Record {
        let mut parts = Vec::new();
        for (key, value) in saved.iter() {
            let (name, removed) = match key.strip_prefix('!') {
                Some(name) => (name, true),
                None => (key, false),
            };
            let Some((id, name)) =
                components::id_of(name).and_then(|id| Some((id, components::name_of(id)?)))
            else {
                continue;
            };
            parts.push(Part {
                name,
                id,
                wire: if removed {
                    Some(Box::default())
                } else {
                    components::encode(name, value).map(Vec::into_boxed_slice)
                },
                removed,
                field: Stack::has_field(name),
            });
        }
        Record {
            fields: stack
                .filter(|_| parts.iter().any(|p| p.field))
                .map(|s| Box::new(*s)),
            changes: parts.iter().any(|p| CHANGING.contains(&p.name)),
            parts,
            saved,
            infos: RwLock::default(),
        }
    }
}

impl Extra {
    /// The components as they are saved, without copying them.
    pub fn saved(self) -> &'static Compound {
        &self.0.saved
    }

    /// What of this set applies to `stack`, which has it.
    pub fn applied(self, stack: &Stack) -> Applied {
        let mut rest = *stack;
        let mut parts = Vec::with_capacity(self.0.parts.len());
        for part in &self.0.parts {
            if part.field {
                // The field changed since: it is right, not the component.
                let was = self.0.fields.as_deref().unwrap_or(&Stack::EMPTY);
                if !stack.same_field(was, part.name) {
                    continue;
                }
                if part.wire.is_some() {
                    rest.clear_field(part.name);
                }
            }
            parts.push(part);
        }
        Applied {
            rest,
            parts,
            saved: &self.0.saved,
        }
    }

    /// The properties of `item` with these components.
    pub fn info(self, item: i32) -> Option<&'static ItemInfo> {
        let base = ItemInfo::get(item)?;
        if !self.0.changes {
            return Some(base);
        }
        let find = |all: &[(i32, &'static ItemInfo)]| {
            all.iter().find(|(i, _)| *i == item).map(|&(_, info)| info)
        };
        if let Some(info) = find(&self.0.infos.read().expect("item properties")) {
            return Some(info);
        }
        let mut infos = self.0.infos.write().expect("item properties");
        if let Some(info) = find(&infos) {
            return Some(info);
        }
        let info: &'static ItemInfo = Box::leak(Box::new(changed(base, &self.0.saved)));
        infos.push((item, info));
        Some(info)
    }
}

impl Applied {
    /// How many components clients are told of, set and removed.
    pub fn counts(&self) -> (i32, i32) {
        let removed = self.sent().filter(|p| p.removed).count();
        ((self.sent().count() - removed) as i32, removed as i32)
    }

    fn sent(&self) -> impl Iterator<Item = &&'static Part> {
        self.parts.iter().filter(|p| p.wire.is_some())
    }

    /// Appends the components set, each as its type and value.
    pub fn put_set(&self, out: &mut Vec<u8>) {
        for part in self.sent().filter(|p| !p.removed) {
            levitas_protocol::varint::write(out, part.id);
            out.extend_from_slice(part.wire.as_deref().unwrap_or_default());
        }
    }

    /// Appends the types of the components removed.
    pub fn put_removed(&self, out: &mut Vec<u8>) {
        for part in self.sent().filter(|p| p.removed) {
            levitas_protocol::varint::write(out, part.id);
        }
    }

    /// Adds the components to a stack's saved ones.
    pub fn save(&self, components: &mut Compound) {
        for (key, value) in self.saved.iter() {
            let name = key.strip_prefix('!').unwrap_or(key);
            // Components of no known kind have no part, and are always kept.
            if self.parts.iter().any(|p| p.name == name) || components::id_of(name).is_none() {
                components.insert(key, value.clone());
            }
        }
    }
}

/// The components [`changed`] looks at.
const CHANGING: &[&str] = &[
    "minecraft:max_stack_size",
    "minecraft:max_damage",
    "minecraft:unbreakable",
    "minecraft:damage",
    "minecraft:food",
    "minecraft:consumable",
    "minecraft:use_remainder",
    "minecraft:tool",
    "minecraft:equippable",
    "minecraft:enchantable",
    "minecraft:repairable",
    "minecraft:attribute_modifiers",
    "minecraft:provides_trim_material",
    "minecraft:kinetic_weapon",
];

fn leak(text: &str) -> &'static str {
    Box::leak(text.to_owned().into_boxed_str())
}

/// The properties of an item with other components than its own.
fn changed(base: &ItemInfo, c: &Compound) -> ItemInfo {
    let mut info = base.clone();
    let gone = |name: &str| c.get(&format!("!{name}")).is_some();
    if let Some(n) = c.int("minecraft:max_stack_size") {
        info.max_stack = n.clamp(1, 99) as u8;
    } else if gone("minecraft:max_stack_size") {
        info.max_stack = 1;
    }
    if let Some(n) = c.int("minecraft:max_damage") {
        info.max_damage = n.clamp(1, i64::from(i32::MAX)) as i32;
        info.max_stack = 1;
    }
    // Without a damage to raise, or unbreakable, nothing wears the item out.
    if gone("minecraft:max_damage")
        || gone("minecraft:damage")
        || c.get("minecraft:unbreakable").is_some()
    {
        info.max_damage = 0;
    }
    if let Some(f) = c.compound("minecraft:food") {
        info.food = Some(Food {
            nutrition: f.int("nutrition").unwrap_or(0) as i32,
            saturation: f.float("saturation").unwrap_or(0.0) as f32,
            can_always_eat: f.int("can_always_eat") == Some(1),
        });
    } else if gone("minecraft:food") {
        info.food = None;
    }
    let remainder = if gone("minecraft:use_remainder") {
        None
    } else {
        match c.compound("minecraft:use_remainder") {
            Some(r) => r.str("id").map(|id| leak(&full_id(id))),
            None => base.consumable.as_ref().and_then(|b| b.remainder),
        }
    };
    if gone("minecraft:consumable") {
        info.consumable = None;
    } else if let Some(e) = c.compound("minecraft:consumable") {
        info.consumable = Some(consumable(e, remainder));
    } else if let Some(consumable) = &mut info.consumable {
        consumable.remainder = remainder;
    }
    if gone("minecraft:tool") {
        info.tool = None;
    } else if let Some(t) = c.compound("minecraft:tool") {
        info.tool = Some(tool(t));
    }
    if gone("minecraft:equippable") {
        info.equip_slot = None;
    } else if let Some(e) = c.compound("minecraft:equippable") {
        info.equip_slot = e.str("slot").map(leak);
    }
    if gone("minecraft:enchantable") {
        info.enchantability = 0;
    } else if let Some(e) = c.compound("minecraft:enchantable") {
        info.enchantability = e.int("value").unwrap_or(0).clamp(0, 255) as u8;
    }
    if gone("minecraft:repairable") {
        info.repair_with = None;
    } else if let Some(items) = c
        .compound("minecraft:repairable")
        .and_then(|r| r.get("items"))
    {
        // Several items are kept as one text, as `repair.rs` reads them.
        let names: Vec<&str> = match items {
            Tag::List(l) => l.iter().filter_map(Tag::as_str).collect(),
            other => other.as_str().into_iter().collect(),
        };
        let names: Vec<String> = names
            .into_iter()
            .map(|n| match n.strip_prefix('#') {
                Some(tag) => format!("#{}", full_id(tag)),
                None => full_id(n),
            })
            .collect();
        info.repair_with = Some(leak(&names.join(",")));
    }
    if let Some(m) = c.str("minecraft:provides_trim_material") {
        info.trim_material = Some(leak(&full_id(m)));
    } else if gone("minecraft:provides_trim_material") {
        info.trim_material = None;
    }
    if gone("minecraft:kinetic_weapon") {
        info.kinetic = None;
    }
    let none = [];
    let modifiers = c.list("minecraft:attribute_modifiers");
    if let Some(all) =
        modifiers.or_else(|| gone("minecraft:attribute_modifiers").then_some(&none[..]))
    {
        let worn = info.equip_slot;
        let sum = |attribute: &str, in_hand: bool| -> f32 {
            all.iter()
                .filter_map(Tag::as_compound)
                .filter(|m| {
                    m.str("type").map(full_id).as_deref() == Some(attribute)
                        && m.str("operation") == Some("add_value")
                        && slot_applies(
                            m.str("slot").unwrap_or("any"),
                            if in_hand {
                                "mainhand"
                            } else {
                                worn.unwrap_or("mainhand")
                            },
                        )
                })
                .filter_map(|m| m.float("amount"))
                // Far beyond the bounds of any attribute, and never adding up to NaN.
                .filter(|amount| !amount.is_nan())
                .map(|amount| amount.clamp(-1e6, 1e6))
                .sum::<f64>() as f32
        };
        // Within the bounds of the attributes.
        info.attack_damage = (1.0 + sum("minecraft:attack_damage", true)).clamp(0.0, 2048.0);
        info.attack_speed = (4.0 + sum("minecraft:attack_speed", true)).clamp(0.0, 1024.0);
        info.armor = sum("minecraft:armor", false).clamp(-30.0, 30.0);
        info.toughness = sum("minecraft:armor_toughness", false).clamp(-20.0, 20.0);
    }
    info
}

/// Whether an attribute modifier for the slot group `group` works in the slot `slot`.
pub fn slot_applies(group: &str, slot: &str) -> bool {
    match group {
        "any" => true,
        "hand" => matches!(slot, "mainhand" | "offhand"),
        "armor" => matches!(slot, "head" | "chest" | "legs" | "feet"),
        _ => group == slot,
    }
}

fn consumable(e: &Compound, remainder: Option<&'static str>) -> Consumable {
    let seconds = e.float("consume_seconds").unwrap_or(1.6).clamp(0.0, 1e6);
    let effects: Vec<OnConsume> = e
        .list("on_consume_effects")
        .unwrap_or_default()
        .iter()
        .filter_map(|t| on_consume(t.as_compound()?))
        .collect();
    Consumable {
        ticks: (seconds * 20.0) as u32,
        effects: Vec::leak(effects),
        remainder,
    }
}

/// A consume effect, for eating and for the death protection component.
pub fn on_consume(c: &Compound) -> Option<OnConsume> {
    Some(match full_id(c.str("type")?).as_str() {
        "minecraft:apply_effects" => {
            let effects: Vec<Effect> = c
                .list("effects")?
                .iter()
                .filter_map(|t| status_effect(t.as_compound()?))
                .collect();
            OnConsume::Apply {
                probability: c.float("probability").unwrap_or(1.0) as f32,
                effects: Vec::leak(effects),
            }
        }
        "minecraft:clear_all_effects" => OnConsume::ClearAll,
        "minecraft:remove_effects" => {
            let set = c.get("effects")?;
            let ids: Vec<i32> = levitas_registry::mob_effect::NAMES
                .iter()
                .enumerate()
                .filter(|(_, name)| components::set_contains("minecraft:mob_effect", set, name))
                .map(|(i, _)| i as i32)
                .collect();
            OnConsume::Remove(Vec::leak(ids))
        }
        "minecraft:teleport_randomly" => OnConsume::TeleportRandomly,
        // Sounds are the client's to hear from the component itself.
        _ => return None,
    })
}

/// A status effect as items save it.
pub fn status_effect(c: &Compound) -> Option<Effect> {
    Some(Effect {
        id: entry_id("minecraft:mob_effect", c.str("id")?)?,
        duration: c.int("duration").unwrap_or(1) as i32,
        amplifier: c.int("amplifier").unwrap_or(0) as u8,
    })
}

fn tool(t: &Compound) -> Tool {
    let blocks = levitas_registry::BLOCKS;
    let rules: Vec<ToolRule> = t
        .list("rules")
        .unwrap_or_default()
        .iter()
        .filter_map(Tag::as_compound)
        .filter_map(|r| {
            let set = r.get("blocks")?;
            let ids: Vec<i64> = (0..)
                .zip(blocks)
                .filter(|(_, b)| components::set_contains("minecraft:block", set, b.name))
                .map(|(i, _)| i)
                .collect();
            Some(ToolRule {
                blocks: Vec::leak(ids),
                correct_for_drops: r.int("correct_for_drops").map(|v| v != 0),
                speed: r.float("speed").map(|v| v as f32),
            })
        })
        .collect();
    Tool {
        rules: Vec::leak(rules),
        default_speed: t.float("default_mining_speed").unwrap_or(1.0) as f32,
        damage_per_block: t.int("damage_per_block").unwrap_or(1) as i32,
    }
}
