//! Loot tables: what a broken block or a killed mob drops. Tables are the vanilla JSON
//! from the data generator, evaluated with the context Levitas tracks so far: the block
//! state, the tool item and its enchantments (silk touch, fortune, looting) and a few
//! mob properties. Chest tables fill the containers structures generate with.

mod modifiers;

use levitas_world::hash::HashMap;
use std::cell::Cell;
use std::sync::OnceLock;

use levitas_registry::{
    BlockInfo, ItemInfo, TagRegistry, BLOCK_LOOT_JSON, CHEST_LOOT_JSON, ENTITY_LOOT_JSON,
    PREDICATES_JSON,
};
use serde_json::Value;

use crate::enchanting::{self, Enchantments};
use crate::inventory::Stack;
use crate::rng::Rng;

pub struct LootTables {
    blocks: HashMap<String, Value>,
    /// Entity tables, keyed `minecraft:<entity>` (and `minecraft:sheep/<color>`).
    entities: HashMap<String, Value>,
    /// Chest tables, keyed `minecraft:<path under chests/>`.
    chests: HashMap<String, Value>,
    /// Gameplay tables (fishing, ...), keyed `minecraft:<path under gameplay/>`.
    gameplay: HashMap<String, Value>,
    archaeology: HashMap<String, Value>,
    pots: HashMap<String, Value>,
    /// Those of the smaller folders (`dispensers/`, `equipment/`, ...), by full name.
    others: HashMap<String, Value>,
    item_ids: HashMap<&'static str, i32>,
}

/// What a loot table is rolled with.
pub struct LootContext<'a> {
    pub state: u16,
    /// Item ID of the tool used, 0 for an empty hand.
    pub tool: i32,
    pub rng: &'a mut Rng,
    /// Enchantments of the tool, or of the weapon that killed the mob.
    pub enchants: Enchantments,
    /// The mob whose loot is rolled, for `entity_properties` conditions.
    pub entity: EntityProps<'a>,
}

/// What loot conditions may ask about the mob that died.
#[derive(Clone, Default)]
pub struct EntityProps<'a> {
    pub on_fire: bool,
    /// A sheep's wool colour (`white`, `black`, ...) and whether it was sheared.
    pub sheep_color: Option<&'static str>,
    pub sheared: bool,
    /// A slime's or magma cube's size as vanilla counts it: 1, 2 or 4.
    pub cube_size: Option<i32>,
    pub killed_by_player: bool,
    /// A fishing bobber in open water (for treasure).
    pub in_open_water: bool,
    /// Luck (Luck of the Sea): each point shifts entries by their `quality`.
    pub luck: i32,
    /// Answers the conditions this module cannot, from the world: the rest of what a
    /// table may ask about entities, damage and places (`world/conditions.rs`). Without
    /// it they fail.
    pub judge: Option<Judge<'a>>,
}

/// Tells whether a condition is met.
pub type Judge<'a> = &'a dyn Fn(&levitas_nbt::Tag) -> bool;

impl LootTables {
    /// One for all dimensions, as it never changes.
    pub fn shared() -> std::sync::Arc<Self> {
        static ALL: std::sync::OnceLock<std::sync::Arc<LootTables>> = std::sync::OnceLock::new();
        std::sync::Arc::clone(ALL.get_or_init(|| std::sync::Arc::new(Self::load())))
    }

    pub fn load() -> Self {
        let blocks: serde_json::Map<String, Value> =
            serde_json::from_str(BLOCK_LOOT_JSON).expect("block loot tables are valid JSON");
        let entities: serde_json::Map<String, Value> =
            serde_json::from_str(ENTITY_LOOT_JSON).expect("entity loot tables are valid JSON");
        let chests: serde_json::Map<String, Value> =
            serde_json::from_str(CHEST_LOOT_JSON).expect("chest loot tables are valid JSON");
        let gameplay: serde_json::Map<String, Value> =
            serde_json::from_str(levitas_registry::GAMEPLAY_LOOT_JSON)
                .expect("gameplay loot tables are valid JSON");
        let archaeology: serde_json::Map<String, Value> =
            serde_json::from_str(levitas_registry::ARCHAEOLOGY_LOOT_JSON)
                .expect("archaeology loot tables are valid JSON");
        let pots: serde_json::Map<String, Value> =
            serde_json::from_str(levitas_registry::POT_LOOT_JSON)
                .expect("pot loot tables are valid JSON");
        let item_ids = levitas_registry::ITEMS
            .iter()
            .enumerate()
            .map(|(id, item)| (item.name, id as i32))
            .collect();
        let predicates: serde_json::Map<String, Value> =
            serde_json::from_str(PREDICATES_JSON).expect("predicates are valid JSON");
        let tidy = |m: serde_json::Map<String, Value>| {
            m.into_iter()
                .map(|(name, table)| (name, normalize(table, &predicates)))
                .collect()
        };
        let mut others = HashMap::default();
        for (folder, json) in levitas_registry::OTHER_LOOT_JSON {
            let tables: serde_json::Map<String, Value> =
                serde_json::from_str(json).expect("loot tables are valid JSON");
            for (name, table) in tables {
                let path = name.strip_prefix("minecraft:").unwrap_or(&name);
                others.insert(
                    format!("minecraft:{folder}/{path}"),
                    normalize(table, &predicates),
                );
            }
        }
        Self {
            others,
            blocks: tidy(blocks),
            entities: tidy(entities),
            chests: tidy(chests),
            gameplay: tidy(gameplay),
            archaeology: tidy(archaeology),
            pots: tidy(pots),
            item_ids,
        }
    }

    /// Items dropped by breaking a block.
    pub fn block_drops(&self, ctx: &mut LootContext) -> Vec<Stack> {
        if !crate::rules::bool("block_drops") {
            return Vec::new();
        }
        let name = BlockInfo::of(ctx.state).name;
        // Wall-mounted variants (wall torches, wall signs, ...) have no table of their own
        // and drop like the standing block.
        let standing = name
            .replacen("_wall_", "_", 1)
            .replacen("minecraft:wall_", "minecraft:", 1);
        let Some(table) = self.blocks.get(name).or_else(|| self.blocks.get(&standing)) else {
            return Vec::new();
        };
        let mut drops = Vec::new();
        self.roll(table, ctx, &mut drops);
        drops
    }

    /// What a fishing rod reels in, from `gameplay/fishing`, as whole stacks (treasure
    /// comes enchanted and worn).
    pub fn fishing(&self, ctx: &mut LootContext) -> Vec<Stack> {
        let mut catch = Vec::new();
        if let Some(table) = self.gameplay.get("minecraft:fishing") {
            self.roll(table, ctx, &mut catch);
        }
        catch
    }

    /// What a gameplay table (`minecraft:piglin_bartering`, ...) gives, as whole stacks.
    pub fn gameplay(&self, name: &str, ctx: &mut LootContext) -> Vec<Stack> {
        let mut out = Vec::new();
        if let Some(table) = self.gameplay.get(name) {
            self.roll(table, ctx, &mut out);
        }
        out
    }

    /// What any table gives by its full name (`minecraft:chests/igloo_chest`), as whole
    /// stacks.
    pub fn give(&self, name: &str, ctx: &mut LootContext) -> Vec<Stack> {
        let mut out = Vec::new();
        if let Some(table) = self.table(name) {
            self.roll(table, ctx, &mut out);
        }
        out
    }

    /// Items dropped by a mob of `entity` type (e.g. `minecraft:cow`) when it dies.
    pub fn entity_drops(&self, entity: &str, ctx: &mut LootContext) -> Vec<Stack> {
        if !crate::rules::bool("mob_drops") {
            return Vec::new();
        }
        let mut drops = Vec::new();
        if let Some(table) = self.entities.get(entity) {
            self.roll(table, ctx, &mut drops);
        }
        drops
    }

    /// Fills a container from chest table `name` (`minecraft:chests/...`), rolled with
    /// `seed` (0 for any). As in vanilla, the items land in random empty slots, with
    /// some stacks split up to fill more of them. Returns whether the table exists.
    pub fn fill(&self, name: &str, seed: i64, slots: &mut [Stack]) -> bool {
        self.fill_with(name, seed, slots, None)
    }

    /// [`LootTables::fill`], with `judge` to answer what the table asks about the place.
    pub fn fill_with(
        &self,
        name: &str,
        seed: i64,
        slots: &mut [Stack],
        judge: Option<Judge>,
    ) -> bool {
        let Some(table) = self.table(name) else {
            return false;
        };
        let mut rng = if seed == 0 {
            Rng::from_time()
        } else {
            Rng::new(seed as u64)
        };
        let mut stacks = Vec::new();
        self.roll(
            table,
            &mut LootContext {
                state: 0,
                tool: 0,
                rng: &mut rng,
                enchants: Enchantments::NONE,
                entity: EntityProps {
                    judge,
                    ..EntityProps::default()
                },
            },
            &mut stacks,
        );
        spread(stacks, slots, &mut rng);
        true
    }

    /// What table `name` gives, of whatever kind it is.
    pub fn named(&self, name: &str, ctx: &mut LootContext) -> Option<Vec<Stack>> {
        let mut out = Vec::new();
        self.roll(self.table(name)?, ctx, &mut out);
        Some(out)
    }

    /// What a table written out in a command gives.
    pub fn inline(&self, table: Value, ctx: &mut LootContext) -> Vec<Stack> {
        let mut out = Vec::new();
        self.roll(&normalize(table, &serde_json::Map::new()), ctx, &mut out);
        out
    }

    /// Runs an item modifier, or a list of them, on a stack.
    pub fn modify(&self, modifier: &Value, mut stack: Stack, ctx: &mut LootContext) -> Stack {
        let list = match modifier {
            Value::Array(all) => all.clone(),
            one => vec![one.clone()],
        };
        let whole = serde_json::json!({ "modifier": list });
        let whole = normalize(whole, &serde_json::Map::new());
        let _work = Work::begin();
        for function in array(&whole["functions"]) {
            if conditions(function, ctx) {
                self.apply_to(function, &mut stack, ctx);
            }
        }
        if stack.count <= 0 {
            return Stack::EMPTY;
        }
        stack.with_count(stack.count.min(stack.max_stack()))
    }

    /// Every table there is.
    pub fn names(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (kind, tables) in [
            ("blocks", &self.blocks),
            ("entities", &self.entities),
            ("chests", &self.chests),
            ("gameplay", &self.gameplay),
            ("archaeology", &self.archaeology),
            ("pots", &self.pots),
        ] {
            out.extend(tables.keys().map(|name| {
                let path = name.strip_prefix("minecraft:").unwrap_or(name);
                format!("minecraft:{kind}/{path}")
            }));
        }
        out.extend(self.others.keys().cloned());
        out.sort();
        out
    }

    /// The table a `minecraft:loot_table` entry refers to.
    fn table(&self, name: &str) -> Option<&Value> {
        let path = name.strip_prefix("minecraft:").unwrap_or(name);
        if let Some(entity) = path.strip_prefix("entities/") {
            return self.entities.get(&format!("minecraft:{entity}"));
        }
        if let Some(chest) = path.strip_prefix("chests/") {
            return self.chests.get(&format!("minecraft:{chest}"));
        }
        if let Some(gameplay) = path.strip_prefix("gameplay/") {
            return self.gameplay.get(&format!("minecraft:{gameplay}"));
        }
        if let Some(found) = path.strip_prefix("archaeology/") {
            return self.archaeology.get(&format!("minecraft:{found}"));
        }
        if let Some(pot) = path.strip_prefix("pots/") {
            return self.pots.get(&format!("minecraft:{pot}"));
        }
        if let Some(block) = path.strip_prefix("blocks/") {
            return self.blocks.get(&format!("minecraft:{block}"));
        }
        self.others.get(&format!("minecraft:{path}"))
    }

    fn roll(&self, table: &Value, ctx: &mut LootContext, drops: &mut Vec<Stack>) {
        let _work = Work::begin();
        // Tables that lead to themselves would never come to an end.
        if WORK.get().0 > MAX_DEPTH {
            return;
        }
        for pool in array(&table["pools"]) {
            if !conditions(pool, ctx) {
                continue;
            }
            let rolls = int_number(&pool["rolls"], ctx.rng);
            let entries = array(&pool["entries"]).len() as i64;
            for _ in 0..rolls {
                if spend(1 + entries) <= entries || drops.len() >= MAX_DROPS {
                    break;
                }
                let mut candidates = Vec::new();
                for entry in array(&pool["entries"]) {
                    expand(entry, ctx, &mut candidates);
                }
                let total: u32 = candidates
                    .iter()
                    .fold(0, |sum, (_, w)| sum.saturating_add(*w));
                if total == 0 {
                    continue;
                }
                let mut pick = ctx.rng.below(total);
                let chosen = candidates.iter().find(|(_, w)| {
                    if pick < *w {
                        true
                    } else {
                        pick -= w;
                        false
                    }
                });
                let Some((entry, _)) = chosen else { continue };
                let mut made = Vec::new();
                match entry["type"].as_str().unwrap_or_default() {
                    "minecraft:loot_table" => match &entry["value"] {
                        Value::String(name) => {
                            if let Some(nested) = self.table(name) {
                                self.roll(nested, ctx, &mut made);
                            }
                        }
                        inline => self.roll(inline, ctx, &mut made),
                    },
                    "minecraft:item" => {
                        let id = entry["name"].as_str().and_then(|n| self.item_ids.get(n));
                        made.extend(id.map(|&id| Stack::new(id, 1)));
                    }
                    // Every item of the tag (with `expand` they are entries of their own).
                    "minecraft:tag" => {
                        let all = tag_items(entry);
                        made.extend(all.iter().map(|&id| Stack::new(id, 1)));
                    }
                    _ => {} // empty, or `dynamic`: what blocks hold falls out elsewhere
                }
                for mut stack in made {
                    for function in array(&entry["functions"])
                        .iter()
                        .chain(array(&pool["functions"]))
                        .chain(array(&table["functions"]))
                    {
                        if conditions(function, ctx) {
                            self.apply_to(function, &mut stack, ctx);
                        }
                    }
                    stack.count = spend(i64::from(stack.count)) as i32;
                    if stack.count > 0 {
                        drops.push(stack);
                    }
                }
            }
        }
    }
}

impl LootTables {
    /// Runs a loot function on a dropped stack.
    fn apply_to(&self, function: &Value, stack: &mut Stack, ctx: &mut LootContext) {
        let name = modifiers::kind(function);
        match name.as_str() {
            "minecraft:set_damage" => {
                let max = f64::from(stack.max_damage());
                if max > 0.0 {
                    // The share of durability left.
                    let mut left = number(&function["damage"], ctx.rng);
                    if function["add"].as_bool() == Some(true) {
                        left += 1.0 - f64::from(stack.damage) / max;
                    }
                    stack.damage = ((1.0 - left.clamp(0.0, 1.0)) * max).round() as i32;
                }
            }
            "minecraft:set_potion" => {
                stack.potion = function["id"].as_str().and_then(crate::potions::id);
            }
            // One of the listed effects, its duration in seconds.
            "minecraft:set_stew_effect" => {
                let effects = array(&function["effects"]);
                if !effects.is_empty() {
                    let e = &effects[ctx.rng.below(effects.len() as u32) as usize];
                    let id = e["type"].as_str().and_then(|n| {
                        levitas_registry::mob_effect::NAMES
                            .iter()
                            .position(|&x| x == n)
                    });
                    if let Some(id) = id {
                        let seconds = int_number(&e["duration"], ctx.rng).max(1);
                        stack.stew = Some((id as u8, seconds * 20));
                    }
                }
            }
            "minecraft:set_ominous_bottle_amplifier" => {
                stack.ominous = Some(int_number(&function["amplifier"], ctx.rng).clamp(0, 4) as u8);
            }
            // A random instrument of the tag.
            "minecraft:set_instrument" => {
                let tag = function["options"].as_str().unwrap_or_default();
                let tag = tag.strip_prefix('#').unwrap_or(tag);
                let members = levitas_registry::TagRegistry::get("minecraft:instrument")
                    .map(|t| t.members(tag).to_vec())
                    .unwrap_or_default();
                if !members.is_empty() {
                    let pick = members[ctx.rng.below(members.len() as u32) as usize];
                    stack.instrument = Some(pick as u8);
                }
            }
            "minecraft:set_enchantments" => {
                if let Some(map) = function["enchantments"].as_object() {
                    let add = function["add"].as_bool() == Some(true);
                    for (name, level) in map {
                        let name = crate::components::full_id(name);
                        if let Some(id) = enchanting::enchantment_id(&name) {
                            let mut level = int_number(level, ctx.rng);
                            if add {
                                level += stack.enchants.level_of(&name) as i32;
                            }
                            // Below 1 it is taken off.
                            self.enchant(stack, id, level.clamp(0, 255) as u32);
                        }
                    }
                }
            }
            "minecraft:enchant_randomly" => {
                let picked = enchanting::random_for_loot(ctx.rng, stack.item, &function["options"]);
                if let Some((id, level)) = picked {
                    self.enchant(stack, id, level);
                }
            }
            "minecraft:enchant_with_levels" => {
                let level = int_number(&function["levels"], ctx.rng).max(0) as u32;
                let options = &function["options"];
                for (id, l) in enchanting::select_for_loot(ctx.rng, stack.item, level, options) {
                    self.enchant(stack, id, l);
                }
            }
            // With an explosion each item may be lost; only tables rolled for one know.
            _ if self.set_components(&name, function, stack, ctx) => {}
            _ => stack.count = apply(&name, function, stack.count, ctx),
        }
    }

    /// Enchants a stack; a book becomes an enchanted book holding the enchantment.
    fn enchant(&self, stack: &mut Stack, id: i32, level: u32) {
        if stack.info().is_some_and(|i| i.name == "minecraft:book") {
            if let Some(&book) = self.item_ids.get("minecraft:enchanted_book") {
                stack.item = book;
            }
        }
        stack.enchants.set(id, level);
    }
}

/// Dropped stacks as `(item ID, count)` pairs.
#[cfg(test)]
fn pairs(stacks: Vec<Stack>) -> Vec<(i32, i32)> {
    stacks.into_iter().map(|s| (s.item, s.count)).collect()
}

/// Puts rolled stacks into random empty slots, splitting oversized stacks, and then
/// splitting others while there are slots to spare.
fn spread(stacks: Vec<Stack>, slots: &mut [Stack], rng: &mut Rng) {
    let mut free: Vec<usize> = (0..slots.len()).filter(|&i| slots[i].count == 0).collect();
    shuffle(&mut free, rng);
    let mut piles = Vec::new();
    for mut stack in stacks {
        let max = stack.info().map_or(64, |i| i32::from(i.max_stack.max(1)));
        while stack.count > max {
            piles.push(Stack {
                count: max,
                ..stack
            });
            stack.count -= max;
        }
        piles.push(stack);
    }
    while piles.len() < free.len() {
        let splittable: Vec<usize> = (0..piles.len()).filter(|&i| piles[i].count > 1).collect();
        if splittable.is_empty() {
            break;
        }
        let i = splittable[rng.below(splittable.len() as u32) as usize];
        let part = 1 + rng.below((piles[i].count / 2) as u32) as i32;
        piles[i].count -= part;
        piles.push(Stack {
            count: part,
            ..piles[i]
        });
    }
    shuffle(&mut piles, rng);
    for (pile, slot) in piles.into_iter().zip(free) {
        slots[slot] = pile;
    }
}

fn shuffle<T>(list: &mut [T], rng: &mut Rng) {
    for i in (1..list.len()).rev() {
        list.swap(i, rng.below(i as u32 + 1) as usize);
    }
}

/// 26.x loot tables in the shape this evaluator reads: a `condition` (one inline
/// condition with a `type`, a named predicate, or a list) becomes a `conditions` list of
/// conditions keyed `condition`; a `modifier` (one or a list, keyed `type`) becomes a
/// `functions` list keyed `function`; renamed conditions and entity predicate fields get
/// their older names. Older tables pass through unchanged.
fn normalize(value: Value, predicates: &serde_json::Map<String, Value>) -> Value {
    match value {
        Value::Array(list) => {
            let mut out = Vec::with_capacity(list.len());
            for v in list {
                let v = normalize(v, predicates);
                if v["type"] == "minecraft:tag" && v["expand"] == true {
                    // An entry for every item of the tag, each with the entry's weight.
                    for id in tag_items(&v) {
                        let mut one = v.clone();
                        one["type"] = "minecraft:item".into();
                        one["name"] = ItemInfo::get(id).map_or("", |i| i.name).into();
                        out.push(one);
                    }
                } else {
                    out.push(v);
                }
            }
            Value::Array(out)
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, v) in map {
                match key.as_str() {
                    "condition"
                        if !v.is_string()
                            || v.as_str().is_some_and(|s| predicates.contains_key(s)) =>
                    {
                        let list: Vec<Value> = match v {
                            Value::Array(l) => l,
                            one => vec![one],
                        };
                        let conditions = list
                            .into_iter()
                            .map(|c| condition_of(c, predicates))
                            .collect();
                        out.insert("conditions".to_owned(), Value::Array(conditions));
                    }
                    "modifier" => {
                        let list: Vec<Value> = match v {
                            Value::Array(l) => l,
                            one => vec![one],
                        };
                        let functions = list
                            .into_iter()
                            .map(|f| {
                                let mut f = normalize(f, predicates);
                                if let Some(obj) = f.as_object_mut() {
                                    if let Some(t) = obj.remove("type") {
                                        obj.insert("function".to_owned(), t);
                                    }
                                }
                                f
                            })
                            .collect();
                        out.insert("functions".to_owned(), Value::Array(functions));
                    }
                    "predicate" => {
                        out.insert(key, entity_predicate(normalize(v, predicates)));
                    }
                    // Not the tables' own: what is in there is kept as it is written.
                    "components" | "tag" | "predicates" | "nbt" => {
                        out.insert(key, v);
                    }
                    "type" | "function" if v.is_string() => {
                        out.insert(key, full_name(&v));
                    }
                    _ => {
                        out.insert(key, normalize(v, predicates));
                    }
                }
            }
            let names_one = ["minecraft:item", "minecraft:tag", "minecraft:dynamic"]
                .iter()
                .any(|kind| out.get("type").is_some_and(|t| t == kind));
            if let Some(name) = out.get_mut("name").filter(|n| names_one && n.is_string()) {
                *name = full_name(name);
            }
            Value::Object(out)
        }
        other => other,
    }
}

/// An ID with its namespace, which hand-written tables may leave out.
fn full_name(id: &Value) -> Value {
    let id = id.as_str().unwrap_or_default();
    match id.strip_prefix('#') {
        Some(tag) => format!("#{}", crate::components::full_id(tag)).into(),
        None => crate::components::full_id(id).into(),
    }
}

/// One condition in the older shape, keyed `condition`.
fn condition_of(c: Value, predicates: &serde_json::Map<String, Value>) -> Value {
    let c = match c {
        Value::String(name) => predicates.get(&name).cloned().unwrap_or(Value::Null),
        other => other,
    };
    let mut c = normalize(c, predicates);
    let Some(obj) = c.as_object_mut() else {
        return c;
    };
    if let Some(t) = obj.remove("type") {
        obj.insert("condition".to_owned(), t);
    }
    // `match_block` is the old `block_state_property`.
    if obj.get("condition").and_then(Value::as_str) == Some("minecraft:match_block") {
        obj.insert(
            "condition".to_owned(),
            Value::String("minecraft:block_state_property".to_owned()),
        );
        if let Some(state) = obj.remove("state") {
            obj.insert("properties".to_owned(), state);
        }
    }
    // The terms of `any_of`, `all_of` and `inverted` are conditions too.
    for key in ["terms", "term"] {
        if let Some(t) = obj.remove(key) {
            let t = match t {
                Value::Array(l) => {
                    Value::Array(l.into_iter().map(|x| condition_of(x, predicates)).collect())
                }
                one => condition_of(one, predicates),
            };
            obj.insert(key.to_owned(), t);
        }
    }
    c
}

/// Entity predicate fields under their older names.
fn entity_predicate(p: Value) -> Value {
    let Value::Object(map) = p else {
        return p;
    };
    let mut out = serde_json::Map::new();
    for (key, v) in map {
        match key.as_str() {
            "minecraft:flags" => {
                out.insert("flags".to_owned(), v);
            }
            "minecraft:components" => {
                out.insert("components".to_owned(), v);
            }
            "minecraft:equipment" => {
                out.insert("equipment".to_owned(), v);
            }
            k if k.starts_with("minecraft:type_specific/") => {
                let mut v = v;
                if let Some(obj) = v.as_object_mut() {
                    let kind = format!("minecraft:{}", &k["minecraft:type_specific/".len()..]);
                    obj.insert("type".to_owned(), Value::String(kind));
                }
                out.insert("type_specific".to_owned(), v);
            }
            _ => {
                out.insert(key, v);
            }
        }
    }
    Value::Object(out)
}

/// The items a `minecraft:tag` entry names, `items` since 26.x and `name` before.
fn tag_items(entry: &Value) -> Vec<i32> {
    let name = entry["items"].as_str().or(entry["name"].as_str());
    let tag = name.unwrap_or_default().trim_start_matches('#');
    crate::components::members(
        "minecraft:item",
        &levitas_nbt::Tag::String(format!("#{}", crate::components::full_id(tag))),
    )
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// Adds the entries `entry` expands to, with their weights. Returns whether its
/// conditions passed, which decides how `alternatives` and `sequence` continue.
fn expand<'a>(entry: &'a Value, ctx: &mut LootContext, out: &mut Vec<(&'a Value, u32)>) -> bool {
    if !conditions(entry, ctx) {
        return false;
    }
    match entry["type"].as_str().unwrap_or_default() {
        "minecraft:alternatives" => array(&entry["children"])
            .iter()
            .any(|child| expand(child, ctx, out)),
        "minecraft:group" => {
            for child in array(&entry["children"]) {
                expand(child, ctx, out);
            }
            true
        }
        "minecraft:sequence" => {
            for child in array(&entry["children"]) {
                if !expand(child, ctx, out) {
                    break;
                }
            }
            true
        }
        _ => {
            // Luck moves the weight by the entry's quality, as vanilla's fishing does.
            let weight = entry["weight"].as_i64().unwrap_or(1)
                + entry["quality"].as_i64().unwrap_or(0) * i64::from(ctx.entity.luck);
            out.push((entry, weight.max(0) as u32));
            true
        }
    }
}

fn conditions(holder: &Value, ctx: &mut LootContext) -> bool {
    array(&holder["conditions"])
        .iter()
        .all(|c| condition(c, ctx))
}

fn condition(c: &Value, ctx: &mut LootContext) -> bool {
    let kind = c["condition"].as_str().or(c["type"].as_str());
    match crate::components::full_id(kind.unwrap_or_default()).as_str() {
        "minecraft:survives_explosion" => true,
        "minecraft:killed_by_player" => ctx.entity.killed_by_player,
        "minecraft:match_tool" => match_tool(&c["predicate"], ctx.tool, &ctx.enchants),
        "minecraft:random_chance" => ctx.rng.f64() < number(&c["chance"], ctx.rng),
        "minecraft:random_chance_with_enchanted_bonus" => {
            let level = enchant_level(c, ctx);
            let chance = if level > 0 {
                leveled(&c["enchanted_chance"], level, ctx.rng)
            } else {
                number(&c["unenchanted_chance"], ctx.rng)
            };
            ctx.rng.f64() < chance
        }
        "minecraft:table_bonus" => {
            let chances = array(&c["chances"]);
            let level = enchant_level(c, ctx) as usize;
            let chance = chances
                .get(level.min(chances.len().saturating_sub(1)))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            ctx.rng.f64() < chance
        }
        "minecraft:block_state_property" => block_state_matches(&c["properties"], ctx.state),
        "minecraft:entity_properties" if c["entity"] == "this" && ctx.entity.judge.is_none() => {
            entity_matches(&c["predicate"], &ctx.entity)
        }
        "minecraft:inverted" => !condition(&c["term"], ctx),
        "minecraft:any_of" => array(&c["terms"]).iter().any(|t| condition(t, ctx)),
        "minecraft:all_of" => array(&c["terms"]).iter().all(|t| condition(t, ctx)),
        _ => ctx
            .entity
            .judge
            .is_some_and(|judge| judge(&crate::item_text::from_json(c))),
    }
}

/// The level of the enchantment a condition or function names, on the tool or weapon.
fn enchant_level(holder: &Value, ctx: &LootContext) -> u32 {
    holder["enchantment"]
        .as_str()
        .map_or(0, |e| ctx.enchants.level_of(e))
}

/// A number provider that may depend on an enchantment level (`minecraft:linear`).
fn leveled(value: &Value, level: u32, rng: &mut Rng) -> f64 {
    if value["type"] == "minecraft:linear" {
        let base = value["base"].as_f64().unwrap_or(0.0);
        let per = value["per_level_above_first"].as_f64().unwrap_or(0.0);
        return base + per * f64::from(level.saturating_sub(1));
    }
    number(value, rng)
}

/// Matches an item predicate: the items, and enchantment requirements on them. Other
/// component predicates never match.
fn match_tool(predicate: &Value, tool: i32, enchants: &Enchantments) -> bool {
    if let Some(predicates) = predicate.get("predicates").and_then(Value::as_object) {
        for (key, wanted) in predicates {
            if key != "minecraft:enchantments" {
                return false;
            }
            let all = array(wanted).iter().all(|w| {
                let names: Vec<&str> = match &w["enchantments"] {
                    Value::String(s) => vec![s.as_str()],
                    Value::Array(l) => l.iter().filter_map(Value::as_str).collect(),
                    _ => Vec::new(),
                };
                let min = w["levels"]["min"].as_u64().unwrap_or(1) as u32;
                let max = w["levels"]["max"].as_u64().map_or(u32::MAX, |m| m as u32);
                names.iter().any(|n| {
                    let level = enchants.level_of(n);
                    level > 0 && (min..=max).contains(&level)
                })
            });
            if !all {
                return false;
            }
        }
    }
    let Some(items) = predicate.get("items") else {
        return true;
    };
    let name = ItemInfo::get(tool).map_or("minecraft:air", |i| i.name);
    let matches = |spec: &str| match spec.strip_prefix('#') {
        Some(tag) => TagRegistry::get("minecraft:item")
            .is_some_and(|t| t.members(tag).binary_search(&i64::from(tool)).is_ok()),
        None => spec == name,
    };
    match items {
        Value::String(s) => matches(s),
        Value::Array(list) => list.iter().filter_map(Value::as_str).any(matches),
        _ => false,
    }
}

/// Matches the parts of an entity predicate Levitas knows; anything else fails.
fn entity_matches(predicate: &Value, entity: &EntityProps) -> bool {
    let Some(fields) = predicate.as_object() else {
        return false;
    };
    fields.iter().all(|(key, wanted)| match key.as_str() {
        "flags" => wanted.as_object().is_some_and(|flags| {
            flags.iter().all(|(flag, value)| match flag.as_str() {
                "is_on_fire" => value.as_bool() == Some(entity.on_fire),
                _ => false,
            })
        }),
        "components" => wanted.as_object().is_some_and(|components| {
            components.iter().all(|(name, value)| {
                name == "minecraft:sheep/color" && value.as_str() == entity.sheep_color
            })
        }),
        "type_specific" => match wanted["type"].as_str() {
            Some("minecraft:fishing_hook") => wanted
                .get("in_open_water")
                .is_none_or(|w| w.as_bool() == Some(entity.in_open_water)),
            Some("minecraft:sheep") => wanted
                .get("sheared")
                .is_none_or(|s| s.as_bool() == Some(entity.sheared)),
            Some("minecraft:cube_mob") => entity.cube_size.is_some_and(|size| {
                let size = i64::from(size);
                match &wanted["size"] {
                    Value::Number(n) => n.as_i64() == Some(size),
                    Value::Object(range) => {
                        range
                            .get("min")
                            .and_then(Value::as_i64)
                            .is_none_or(|m| size >= m)
                            && range
                                .get("max")
                                .and_then(Value::as_i64)
                                .is_none_or(|m| size <= m)
                    }
                    _ => false,
                }
            }),
            _ => false,
        },
        _ => false,
    })
}

fn block_state_matches(properties: &Value, state: u16) -> bool {
    let block = BlockInfo::of(state);
    let Some(properties) = properties.as_object() else {
        return true;
    };
    properties.iter().all(|(name, wanted)| {
        let Some(actual) = block.property(state, name) else {
            return false;
        };
        match wanted {
            Value::String(s) => actual == s,
            Value::Object(range) => {
                let Ok(actual) = actual.parse::<i64>() else {
                    return false;
                };
                let min = range.get("min").and_then(Value::as_i64).unwrap_or(i64::MIN);
                let max = range.get("max").and_then(Value::as_i64).unwrap_or(i64::MAX);
                (min..=max).contains(&actual)
            }
            _ => false,
        }
    })
}

fn apply(name: &str, function: &Value, count: i32, ctx: &mut LootContext) -> i32 {
    let level = enchant_level(function, ctx);
    let rng = &mut *ctx.rng;
    match name {
        "minecraft:set_count" => {
            let n = int_number(&function["count"], rng);
            if function["add"].as_bool() == Some(true) {
                count.saturating_add(n)
            } else {
                n
            }
        }
        "minecraft:apply_bonus" => match function["formula"].as_str().unwrap_or_default() {
            "minecraft:binomial_with_bonus_count" => {
                let extra =
                    function["parameters"]["extra"].as_i64().unwrap_or(0) + i64::from(level);
                let p = function["parameters"]["probability"]
                    .as_f64()
                    .unwrap_or(0.0);
                count + (0..spend(extra)).filter(|_| rng.f64() < p).count() as i32
            }
            // Fortune multiplies ore drops by 1 to level + 1, favouring 1.
            "minecraft:ore_drops" if level > 0 => {
                let bonus = rng.below(level + 2) as i32 - 1;
                count.saturating_mul(bonus.max(0) + 1)
            }
            "minecraft:uniform_bonus_count" => {
                let multiplier = function["parameters"]["bonusMultiplier"]
                    .as_u64()
                    .unwrap_or(1) as u32;
                count.saturating_add(
                    rng.below(multiplier.saturating_mul(level).saturating_add(1)) as i32,
                )
            }
            _ => count,
        },
        // Looting: each level adds up to the given count.
        "minecraft:enchanted_count_increase" if level > 0 => {
            let per = number(&function["count"], rng);
            let more = count.saturating_add((per * f64::from(level)).round() as i32);
            match function["limit"].as_i64() {
                Some(limit) if limit > 0 => more.min(limit as i32),
                _ => more,
            }
        }
        "minecraft:limit_count" => {
            let limit = &function["limit"];
            if let Some(n) = limit.as_i64() {
                return n as i32;
            }
            let min = limit.get("min").map_or(i32::MIN, |v| number(v, rng) as i32);
            let max = limit.get("max").map_or(i32::MAX, |v| number(v, rng) as i32);
            count.max(min).min(max)
        }
        _ => count,
    }
}

/// How deep tables may refer to others.
const MAX_DEPTH: u32 = 32;
/// The most stacks one table gives.
const MAX_DROPS: usize = 10_000;
/// How many entries are looked at and dice thrown for one table or modifier in all, with
/// everything it refers to: no table of the game comes near.
const MAX_WORK: i64 = 200_000;

thread_local! {
    /// How deep in tables the one being rolled is, and how much work is left.
    static WORK: Cell<(u32, i64)> = const { Cell::new((0, MAX_WORK)) };
}

/// A table being rolled, for as long as this is kept.
struct Work;

impl Work {
    fn begin() -> Work {
        let (depth, left) = WORK.get();
        WORK.set((depth + 1, if depth == 0 { MAX_WORK } else { left }));
        Work
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let (depth, left) = WORK.get();
        // What is asked outside of tables has all of it again.
        WORK.set((depth - 1, if depth == 1 { MAX_WORK } else { left }));
    }
}

/// Takes `n` from the work left. Returns how much of it there was.
fn spend(n: i64) -> i64 {
    let (depth, left) = WORK.get();
    let n = n.clamp(0, left);
    if depth > 0 {
        WORK.set((depth, left - n));
    }
    n
}

/// A number provider read as a whole number, as vanilla does for counts, rolls and
/// levels: a uniform range includes both of its ends (`0` to `2` is 0, 1 or 2), where
/// read as a fraction it is spread evenly between them.
fn int_number(value: &Value, rng: &mut Rng) -> i32 {
    if value["type"].as_str() == Some("minecraft:uniform") {
        let min = number(&value["min"], rng).floor() as i32;
        let max = number(&value["max"], rng).floor() as i32;
        return if max <= min {
            min
        } else {
            // Not as whole numbers: the two may be further apart than one can say.
            (f64::from(min) + (rng.f64() * (f64::from(max) - f64::from(min) + 1.0)).floor()) as i32
        };
    }
    number(value, rng).floor() as i32
}

/// Evaluates a number provider: a plain number, or a constant/uniform/binomial object.
fn number(value: &Value, rng: &mut Rng) -> f64 {
    if let Some(n) = value.as_f64() {
        return n;
    }
    match value["type"].as_str().unwrap_or("minecraft:constant") {
        "minecraft:uniform" => {
            let min = number(&value["min"], rng);
            let max = number(&value["max"], rng);
            min + rng.f64() * (max - min)
        }
        "minecraft:binomial" => {
            let n = number(&value["n"], rng) as i64;
            let p = number(&value["p"], rng);
            (0..spend(n)).filter(|_| rng.f64() < p).count() as f64
        }
        _ => value["value"].as_f64().unwrap_or(0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use levitas_registry::block;

    fn drops(state: u16, tool: &str) -> Vec<(i32, i32)> {
        enchanted_drops(state, tool, Enchantments::NONE)
    }

    fn enchanted_drops(state: u16, tool: &str, enchants: Enchantments) -> Vec<(i32, i32)> {
        let tables = LootTables::load();
        let tool = ItemInfo::id_of(tool).unwrap_or(0);
        let mut rng = Rng::new(1);
        pairs(tables.block_drops(&mut LootContext {
            state,
            tool,
            rng: &mut rng,
            enchants,
            entity: Default::default(),
        }))
    }

    fn item(name: &str) -> i32 {
        ItemInfo::id_of(name).unwrap()
    }

    #[test]
    fn stone_drops_cobblestone_without_silk_touch() {
        assert_eq!(
            drops(block::STONE, "minecraft:wooden_pickaxe"),
            [(item("minecraft:cobblestone"), 1)]
        );
    }

    fn with(name: &str, level: u32) -> Enchantments {
        let mut e = Enchantments::NONE;
        e.set(crate::enchanting::enchantment_id(name).unwrap(), level);
        e
    }

    #[test]
    fn silk_touch_keeps_blocks_whole() {
        let silk = with("minecraft:silk_touch", 1);
        assert_eq!(
            enchanted_drops(block::STONE, "minecraft:wooden_pickaxe", silk),
            [(item("minecraft:stone"), 1)]
        );
        let ore = levitas_registry::BlockInfo::by_name("minecraft:diamond_ore")
            .unwrap()
            .default_state;
        assert_eq!(
            enchanted_drops(ore, "minecraft:iron_pickaxe", silk),
            [(item("minecraft:diamond_ore"), 1)]
        );
    }

    #[test]
    fn fortune_multiplies_ore_drops() {
        let ore = levitas_registry::BlockInfo::by_name("minecraft:diamond_ore")
            .unwrap()
            .default_state;
        let fortune = with("minecraft:fortune", 3);
        let tables = LootTables::load();
        let mut rng = Rng::new(3);
        let total: i32 = (0..200)
            .flat_map(|_| {
                tables.block_drops(&mut LootContext {
                    state: ore,
                    tool: item("minecraft:iron_pickaxe"),
                    rng: &mut rng,
                    enchants: fortune,
                    entity: Default::default(),
                })
            })
            .map(|s| s.count)
            .sum();
        // Fortune III averages 2.2 diamonds an ore.
        assert!((350..550).contains(&total), "{total}");
    }

    #[test]
    fn grass_block_drops_dirt() {
        assert_eq!(
            drops(block::GRASS_BLOCK, "minecraft:air"),
            [(item("minecraft:dirt"), 1)]
        );
    }

    #[test]
    fn wall_variants_drop_like_standing_blocks() {
        let wall = |name: &str| BlockInfo::by_name(name).unwrap().default_state;
        assert_eq!(
            drops(wall("minecraft:wall_torch"), "minecraft:air"),
            [(item("minecraft:torch"), 1)]
        );
        assert_eq!(
            drops(wall("minecraft:oak_wall_sign"), "minecraft:air"),
            [(item("minecraft:oak_sign"), 1)]
        );
        assert_eq!(
            drops(wall("minecraft:spruce_wall_hanging_sign"), "minecraft:air"),
            [(item("minecraft:spruce_hanging_sign"), 1)]
        );
        assert!(drops(wall("minecraft:piston_head"), "minecraft:air").is_empty());
    }

    #[test]
    fn glass_needs_silk_touch() {
        assert!(drops(block::GLASS, "minecraft:air").is_empty());
    }

    #[test]
    fn mature_wheat_drops_wheat_and_seeds() {
        let wheat = BlockInfo::of(block::WHEAT);
        let ripe = drops(wheat.first_state + 7, "minecraft:air");
        assert!(ripe.contains(&(item("minecraft:wheat"), 1)));
        assert!(ripe
            .iter()
            .any(|&(i, _)| i == item("minecraft:wheat_seeds")));
        let young = drops(wheat.first_state, "minecraft:air");
        assert!(!young.iter().any(|&(i, _)| i == item("minecraft:wheat")));
    }

    fn mob_drops(entity: &str, props: EntityProps, seed: u64) -> Vec<(i32, i32)> {
        let tables = LootTables::load();
        let mut rng = Rng::new(seed);
        pairs(tables.entity_drops(
            entity,
            &mut LootContext {
                state: block::AIR,
                tool: 0,
                rng: &mut rng,
                enchants: Default::default(),
                entity: props,
            },
        ))
    }

    #[test]
    fn cows_drop_raw_beef_and_sometimes_leather() {
        for seed in 0..20 {
            let drops = mob_drops("minecraft:cow", EntityProps::default(), seed);
            let beef: i32 = drops
                .iter()
                .filter(|(i, _)| *i == item("minecraft:beef"))
                .map(|(_, n)| n)
                .sum();
            // Not cooked: the cow was not on fire.
            assert!((1..=3).contains(&beef), "{drops:?}");
            assert!(drops
                .iter()
                .all(|(i, n)| *i != item("minecraft:leather") || *n <= 2));
        }
    }

    #[test]
    fn sheep_drop_wool_of_their_colour_unless_sheared() {
        let black = EntityProps {
            sheep_color: Some("black"),
            ..Default::default()
        };
        let drops = mob_drops("minecraft:sheep", black.clone(), 3);
        assert!(
            drops.contains(&(item("minecraft:black_wool"), 1)),
            "{drops:?}"
        );
        assert!(drops.iter().any(|(i, _)| *i == item("minecraft:mutton")));
        let sheared = EntityProps {
            sheared: true,
            ..black
        };
        let drops = mob_drops("minecraft:sheep", sheared, 3);
        assert!(!drops
            .iter()
            .any(|(i, _)| *i == item("minecraft:black_wool")));
    }

    #[test]
    fn slimes_and_magma_cubes_drop_by_size() {
        let mut rng = Rng::new(7);
        let mut drops = |entity: &str, size: i32, item: i32| -> i32 {
            (0..400)
                .flat_map(|_| {
                    tables().entity_drops(
                        entity,
                        &mut LootContext {
                            state: block::AIR,
                            tool: 0,
                            rng: &mut rng,
                            enchants: Default::default(),
                            entity: EntityProps {
                                cube_size: Some(size),
                                killed_by_player: true,
                                ..Default::default()
                            },
                        },
                    )
                })
                .filter(|s| s.item == item)
                .map(|s| s.count)
                .sum()
        };
        // Only the smallest slimes drop slimeballs, up to two each.
        let slimeball = item("minecraft:slime_ball");
        let small = drops("minecraft:slime", 1, slimeball);
        assert!((300..=500).contains(&small), "{small}");
        assert_eq!(drops("minecraft:slime", 2, slimeball), 0);
        assert_eq!(drops("minecraft:slime", 4, slimeball), 0);
        // Magma cubes drop cream from size 2 up.
        let cream = item("minecraft:magma_cream");
        assert_eq!(drops("minecraft:magma_cube", 1, cream), 0);
        assert!(drops("minecraft:magma_cube", 2, cream) > 0);
        assert!(drops("minecraft:magma_cube", 4, cream) > 0);
    }

    fn tables() -> &'static LootTables {
        static TABLES: std::sync::OnceLock<LootTables> = std::sync::OnceLock::new();
        TABLES.get_or_init(LootTables::load)
    }

    fn chest(table: &str, seed: i64) -> Vec<Stack> {
        let mut slots = vec![Stack::EMPTY; 27];
        assert!(tables().fill(table, seed, &mut slots), "{table}");
        slots.into_iter().filter(|s| s.count > 0).collect()
    }

    #[test]
    fn structure_chests_fill_from_their_tables() {
        // Buried treasure always holds a heart of the sea.
        let heart = item("minecraft:heart_of_the_sea");
        for seed in 1..20 {
            let items = chest("minecraft:chests/buried_treasure", seed);
            assert!(items.iter().any(|s| s.item == heart), "{items:?}");
            for s in &items {
                let max = ItemInfo::get(s.item).unwrap().max_stack;
                assert!(s.count >= 1 && s.count <= i32::from(max), "{s:?}");
            }
        }
        // Village chests sit under chests/village/.
        assert!(!chest("minecraft:chests/village/village_weaponsmith", 5).is_empty());
        // The same seed gives the same chest.
        assert_eq!(
            chest("minecraft:chests/simple_dungeon", 9),
            chest("minecraft:chests/simple_dungeon", 9)
        );
        let mut slots = vec![Stack::EMPTY; 27];
        assert!(!tables().fill("minecraft:chests/nothing_here", 1, &mut slots));
    }

    #[test]
    fn chest_loot_comes_enchanted_and_worn() {
        let book = item("minecraft:enchanted_book");
        let (mut books, mut enchanted_gear, mut worn) = (0, 0, 0);
        for seed in 1..200 {
            for s in chest("minecraft:chests/end_city_treasure", seed)
                .into_iter()
                .chain(chest("minecraft:chests/simple_dungeon", seed))
                .chain(chest("minecraft:chests/bastion_other", seed))
            {
                if s.item == book {
                    assert!(!s.enchants.is_empty());
                    books += 1;
                } else if !s.enchants.is_empty() {
                    enchanted_gear += 1;
                }
                if s.damage > 0 {
                    worn += 1;
                    assert!(s.damage < ItemInfo::get(s.item).unwrap().max_damage);
                }
            }
        }
        assert!(
            books > 0 && enchanted_gear > 0 && worn > 0,
            "{books} {enchanted_gear} {worn}"
        );
    }

    #[test]
    fn chest_loot_sets_stew_effects_bottle_levels_and_horns() {
        let loot = LootTables::load();
        let mut found = (false, false, false);
        for seed in 1..400 {
            for table in [
                "minecraft:chests/ancient_city_ice_box",
                "minecraft:chests/trial_chambers/reward_ominous_common",
                "minecraft:chests/pillager_outpost",
            ] {
                let mut slots = [Stack::EMPTY; 27];
                assert!(loot.fill(table, seed, &mut slots));
                for s in slots.iter().filter(|s| !s.is_empty()) {
                    let name = ItemInfo::get(s.item).unwrap().name;
                    if name == "minecraft:suspicious_stew" {
                        let (_, ticks) = s.stew.expect("stew has an effect");
                        assert!((20..=400).contains(&ticks));
                        found.0 = true;
                    }
                    if name == "minecraft:ominous_bottle" {
                        assert!((2..=4).contains(&s.ominous.expect("bottle level")));
                        found.1 = true;
                    }
                    if name == "minecraft:goat_horn" {
                        assert!(s.instrument.is_some());
                        found.2 = true;
                    }
                }
            }
        }
        assert!(found.0 && found.1 && found.2, "{found:?}");
        // They are saved and read back.
        let mut stew = Stack::new(ItemInfo::id_of("minecraft:suspicious_stew").unwrap(), 1);
        stew.stew = Some((levitas_registry::mob_effect::NIGHT_VISION as u8, 160));
        assert_eq!(Stack::from_nbt(&stew.to_nbt()), stew);
    }
}
