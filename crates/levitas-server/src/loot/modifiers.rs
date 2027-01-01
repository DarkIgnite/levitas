//! Item modifiers (loot functions), after the Minecraft Wiki's "Item modifier" page: what
//! a loot table or a command does to a stack. Those about counts, damage and enchantments
//! are in `loot.rs`; the ones here set components, most of them by their saved form.
//!
//! Left out are those that need what the context does not hold: `copy_components` and
//! `copy_name` (blocks keep what is theirs in `shulker_boxes.rs` and `bees.rs` when they
//! drop), `copy_custom_data` and `fill_player_head`. Maps of
//! `exploration_map` are drawn once the container is in its place (`villagers.rs`), and
//! taken out if there is nothing to show.

use levitas_world::hash::HashMap;

use levitas_nbt::{Compound, Tag};
use levitas_registry::{ItemInfo, TagRegistry};

use super::*;
use crate::components::full_id;
use crate::item_text::from_json;

/// The name of a loot function: its key is `function` in tables Levitas tidied up.
pub(super) fn kind(function: &Value) -> String {
    let name = function["function"].as_str().or(function["type"].as_str());
    full_id(name.unwrap_or_default())
}

/// `values` put into `there` the way a `mode` field says, with its `offset` and `size`.
fn listed(mut there: Vec<Tag>, values: Vec<Tag>, how: &Value) -> Vec<Tag> {
    let count = |key: &str| how[key].as_u64().map(|n| n as usize);
    let offset = count("offset").unwrap_or(0).min(there.len());
    match how["mode"].as_str().unwrap_or("replace_all") {
        "append" => there.extend(values),
        "insert" => {
            there.splice(offset..offset, values);
        }
        "replace_section" => {
            let size = count("size").unwrap_or(values.len());
            let end = (offset + size).min(there.len());
            there.splice(offset..end, values);
        }
        _ => there = values,
    }
    there
}

fn list_of(tag: Option<&Tag>) -> Vec<Tag> {
    tag.and_then(Tag::as_list).map_or(Vec::new(), <[_]>::to_vec)
}

fn compound_of(stack: &Stack, name: &str) -> Compound {
    match stack.component(name) {
        Some(Tag::Compound(c)) => c,
        _ => Compound::new(),
    }
}

fn set(stack: &mut Stack, name: &str, value: impl Into<Tag>) {
    *stack = stack.with_component(name, Some(value.into()));
}

/// The keys of `from` put over those of `into`, compounds within compounds too.
fn merge(into: &mut Compound, from: &Compound) {
    for (key, value) in from.iter() {
        let merged = match (into.get(key), value) {
            (Some(Tag::Compound(old)), Tag::Compound(new)) => {
                let mut old = old.clone();
                merge(&mut old, new);
                Tag::Compound(old)
            }
            _ => value.clone(),
        };
        into.remove(key);
        into.insert(key, merged);
    }
}

/// What an item becomes in a furnace.
fn smelted(item: i32) -> Option<i32> {
    static MADE: OnceLock<HashMap<i32, i32>> = OnceLock::new();
    let made = MADE.get_or_init(|| {
        let all: serde_json::Map<String, Value> =
            serde_json::from_str(levitas_registry::RECIPES_JSON).expect("recipes are valid JSON");
        let mut made = HashMap::default();
        for recipe in all.values() {
            if recipe["type"].as_str().map(full_id).as_deref() != Some("minecraft:smelting") {
                continue;
            }
            let result = recipe["result"]["id"]
                .as_str()
                .or(recipe["result"].as_str());
            let Some(result) = result.and_then(|r| ItemInfo::id_of(&full_id(r))) else {
                continue;
            };
            let ingredient = from_json(&recipe["ingredient"]);
            for item in crate::components::members("minecraft:item", &ingredient) {
                made.entry(item).or_insert(result);
            }
        }
        made
    });
    made.get(&item).copied()
}

/// A random member of a registry: of a tag, a list, or all of them.
fn pick(registry: &str, options: &Value, names: &[&'static str], rng: &mut Rng) -> Option<i32> {
    let from: Vec<i32> = match options {
        Value::Null => (0..names.len() as i32).collect(),
        Value::String(tag) if tag.starts_with('#') => TagRegistry::get(registry)?
            .members(&full_id(&tag[1..]))
            .iter()
            .map(|&id| id as i32)
            .collect(),
        other => crate::components::members(registry, &from_json(other)),
    };
    (!from.is_empty()).then(|| from[rng.below(from.len() as u32) as usize])
}

impl LootTables {
    /// Runs one modifier, or a list of them, on a stack.
    pub(super) fn modify_all(&self, all: &Value, stack: &mut Stack, ctx: &mut LootContext) {
        let one = std::slice::from_ref(all);
        for function in all.as_array().map_or(one, Vec::as_slice) {
            if function.is_object() && conditions(function, ctx) {
                self.apply_to(function, stack, ctx);
            }
        }
    }

    /// Runs the modifier `name` on a stack. Returns whether it is one of those here.
    pub(super) fn set_components(
        &self,
        name: &str,
        f: &Value,
        stack: &mut Stack,
        ctx: &mut LootContext,
    ) -> bool {
        match name {
            "minecraft:set_components" => {
                let Tag::Compound(wanted) = from_json(&f["components"]) else {
                    return true;
                };
                let mut own = stack.components();
                for (key, value) in wanted.iter() {
                    let (mark, name) = match key.strip_prefix('!') {
                        Some(name) => ("!", full_id(name)),
                        None => ("", full_id(key)),
                    };
                    own.remove(&name);
                    own.remove(&format!("!{name}"));
                    own.insert(format!("{mark}{name}"), value.clone());
                }
                *stack = stack.with_components(own);
            }
            "minecraft:set_name" => {
                let target = match f["target"].as_str() {
                    Some("item_name") => "minecraft:item_name",
                    _ => "minecraft:custom_name",
                };
                set(stack, target, from_json(&f["name"]));
            }
            "minecraft:set_lore" => {
                let there = list_of(stack.component("minecraft:lore").as_ref());
                let lines = list_of(Some(&from_json(&f["lore"])));
                set(
                    stack,
                    "minecraft:lore",
                    crate::item_text::list(listed(there, lines, f)),
                );
            }
            "minecraft:set_custom_data" => {
                let tag = match &f["tag"] {
                    Value::String(text) => crate::snbt::parse(text).ok(),
                    other => Some(from_json(other)),
                };
                if let Some(Tag::Compound(tag)) = tag {
                    let mut data = compound_of(stack, "minecraft:custom_data");
                    merge(&mut data, &tag);
                    set(stack, "minecraft:custom_data", data);
                }
            }
            "minecraft:set_item" => {
                let item = f["item"].as_str().map(full_id);
                if let Some(id) = item.and_then(|i| ItemInfo::id_of(&i)) {
                    let own = stack.components();
                    *stack = Stack::new(id, stack.count).with_components(own);
                }
            }
            "minecraft:furnace_smelt" => {
                if let Some(id) = smelted(stack.item) {
                    *stack = Stack::new(id, stack.count);
                }
            }
            "minecraft:copy_state" => {
                let block = levitas_registry::BlockInfo::of(ctx.state);
                let mut state = compound_of(stack, "minecraft:block_state");
                if f["block"].as_str().map(full_id).as_deref() == Some(block.name) {
                    for name in array(&f["properties"]).iter().filter_map(Value::as_str) {
                        if let Some(value) = block.property(ctx.state, name) {
                            state.remove(name);
                            state.insert(name, value);
                        }
                    }
                    set(stack, "minecraft:block_state", state);
                }
            }
            "minecraft:discard" => stack.count = 0,
            "minecraft:sequence" => self.modify_all(&f["functions"], stack, ctx),
            "minecraft:filtered" => {
                let filter = &f["item_filter"];
                let filter = from_json(filter);
                let asks = filter.as_compound().and_then(|f| f.compound("predicates"));
                if asks.is_some_and(|p| p.get("minecraft:map_id").is_some()) {
                    // Whether a map shows anything is known when it is drawn; those that
                    // are never drawn go.
                    if !crate::world::is_explorer_map(stack.item) && stack.map_id.is_none() {
                        self.modify_all(&f["on_fail"], stack, ctx);
                    }
                    return true;
                }
                let passes = crate::predicates::item(&filter, stack);
                let then = if passes { "on_pass" } else { "on_fail" };
                self.modify_all(&f[then], stack, ctx);
            }
            "minecraft:set_attributes" => self.set_attributes(f, stack, ctx),
            "minecraft:set_banner_pattern" => {
                let added = list_of(Some(&from_json(&f["patterns"])));
                let mut all = Vec::new();
                if f["append"].as_bool() == Some(true) {
                    all = list_of(stack.component("minecraft:banner_patterns").as_ref());
                }
                all.extend(added);
                set(stack, "minecraft:banner_patterns", Tag::List(all));
            }
            "minecraft:set_firework_explosion" => {
                let mut star = compound_of(stack, "minecraft:firework_explosion");
                if star.get("shape").is_none() {
                    star.insert("shape", "small_ball");
                }
                for key in ["shape", "colors", "fade_colors", "has_trail", "has_twinkle"] {
                    if let Some(value) = f.get(key) {
                        star.remove(key);
                        star.insert(key, from_json(value));
                    }
                }
                set(stack, "minecraft:firework_explosion", star);
            }
            "minecraft:set_fireworks" => {
                let mut rocket = compound_of(stack, "minecraft:fireworks");
                if let Some(e) = f.get("explosions") {
                    let there = list_of(rocket.get("explosions"));
                    let values = list_of(Some(&from_json(&e["values"])));
                    rocket.remove("explosions");
                    rocket.insert("explosions", Tag::List(listed(there, values, e)));
                }
                if let Some(flight) = f["flight_duration"].as_i64() {
                    rocket.remove("flight_duration");
                    rocket.insert("flight_duration", flight.clamp(0, 255) as i32);
                }
                set(stack, "minecraft:fireworks", rocket);
            }
            "minecraft:set_book_cover" => {
                let mut book = compound_of(stack, "minecraft:written_book_content");
                for key in ["author", "generation", "title"] {
                    if let Some(value) = f.get(key) {
                        book.remove(key);
                        book.insert(key, from_json(value));
                    }
                }
                for key in ["author", "title"] {
                    if book.get(key).is_none() {
                        book.insert(key, "");
                    }
                }
                set(stack, "minecraft:written_book_content", book);
            }
            "minecraft:set_written_book_pages" | "minecraft:set_writable_book_pages" => {
                let written = name == "minecraft:set_written_book_pages";
                let component = if written {
                    "minecraft:written_book_content"
                } else {
                    "minecraft:writable_book_content"
                };
                let mut book = compound_of(stack, component);
                let pages = listed(
                    list_of(book.get("pages")),
                    list_of(Some(&from_json(&f["pages"]))),
                    f,
                );
                book.remove("pages");
                book.insert("pages", crate::item_text::pages(pages));
                for key in ["author", "title"] {
                    if written && book.get(key).is_none() {
                        book.insert(key, "");
                    }
                }
                set(stack, component, book);
            }
            "minecraft:set_custom_model_data" => {
                let mut data = compound_of(stack, "minecraft:custom_model_data");
                for key in ["floats", "flags", "strings", "colors"] {
                    let Some(part) = f.get(key) else {
                        continue;
                    };
                    let values = array(&part["values"])
                        .iter()
                        .map(|v| match key {
                            "floats" => Tag::Float(number(v, ctx.rng) as f32),
                            "colors" if !v.is_array() => Tag::Int(int_number(v, ctx.rng)),
                            _ => from_json(v),
                        })
                        .collect();
                    let all = listed(list_of(data.get(key)), values, part);
                    data.remove(key);
                    data.insert(key, Tag::List(all));
                }
                set(stack, "minecraft:custom_model_data", data);
            }
            "minecraft:toggle_tooltips" => self.toggle_tooltips(f, stack),
            "minecraft:set_random_potion" => {
                let names = levitas_registry::potion::NAMES;
                if let Some(id) = pick("minecraft:potion", &f["options"], names, ctx.rng) {
                    stack.potion = Some(id as u8);
                }
            }
            "minecraft:set_random_dyes" => {
                // Mixed as in a crafting grid.
                let dyes = int_number(&f["id"], ctx.rng).clamp(0, 64);
                let dyes: Vec<usize> = (0..dyes).map(|_| ctx.rng.below(16) as usize).collect();
                if !dyes.is_empty() {
                    let mixed = crate::recipes::mix_dyes(stack.color, &dyes);
                    set(stack, "minecraft:dyed_color", mixed);
                }
            }
            "minecraft:set_loot_table" => {
                if let Some(table) = f["name"].as_str() {
                    let mut loot = Compound::new().with("loot_table", full_id(table));
                    if let Some(seed) = f["seed"].as_i64().filter(|&s| s != 0) {
                        loot.insert("seed", seed);
                    }
                    set(stack, "minecraft:container_loot", loot);
                }
            }
            "minecraft:set_contents" => {
                let mut made = Vec::new();
                for entry in array(&f["entries"]) {
                    let pool = serde_json::json!({ "pools": [{ "rolls": 1, "entries": [entry] }] });
                    self.roll(&pool, ctx, &mut made);
                }
                self.put_contents(f["component"].as_str().unwrap_or("container"), made, stack);
            }
            "minecraft:modify_contents" => {
                let component = f["component"].as_str().unwrap_or("container");
                let Some(Tag::List(held)) = stack.component(&full_id(component)) else {
                    return true;
                };
                let slots = full_id(component) == "minecraft:container";
                let mut all = Vec::new();
                for tag in held.iter().filter_map(Tag::as_compound) {
                    let item = if slots {
                        tag.compound("item")
                    } else {
                        Some(tag)
                    };
                    let mut one = item.map_or(Stack::EMPTY, Stack::from_nbt);
                    self.modify_all(&f["functions"], &mut one, ctx);
                    if one.count <= 0 {
                        continue;
                    }
                    all.push(Tag::Compound(if slots {
                        let slot = tag.int("slot").unwrap_or(0) as i32;
                        Compound::new()
                            .with("slot", slot)
                            .with("item", one.to_nbt())
                    } else {
                        one.to_nbt()
                    }));
                }
                set(stack, &full_id(component), Tag::List(all));
            }
            _ => return false,
        }
        true
    }

    fn set_attributes(&self, f: &Value, stack: &mut Stack, ctx: &mut LootContext) {
        const MODIFIERS: &str = "minecraft:attribute_modifiers";
        let mut all = Vec::new();
        if f["replace"].as_bool() == Some(false) {
            all = list_of(stack.component(MODIFIERS).as_ref());
        }
        for m in array(&f["modifiers"]) {
            let slot = match &m["slot"] {
                Value::Array(slots) if !slots.is_empty() => {
                    slots[ctx.rng.below(slots.len() as u32) as usize].as_str()
                }
                one => one.as_str(),
            };
            let (Some(kind), Some(id)) = (m["attribute"].as_str(), m["id"].as_str()) else {
                continue;
            };
            all.push(Tag::Compound(
                Compound::new()
                    .with("type", full_id(kind))
                    .with("id", full_id(id))
                    .with("amount", number(&m["amount"], ctx.rng))
                    .with("operation", m["operation"].as_str().unwrap_or("add_value"))
                    .with("slot", slot.unwrap_or("any")),
            ));
        }
        set(stack, MODIFIERS, Tag::List(all));
    }

    /// Hides or shows what some components add to the tooltip.
    fn toggle_tooltips(&self, f: &Value, stack: &mut Stack) {
        const DISPLAY: &str = "minecraft:tooltip_display";
        let Some(toggles) = f["toggles"].as_object() else {
            return;
        };
        let mut display = compound_of(stack, DISPLAY);
        let mut hidden = list_of(display.get("hidden_components"));
        for (name, shown) in toggles {
            let name = full_id(name);
            hidden.retain(|h| h.as_str().map(full_id).as_ref() != Some(&name));
            if shown.as_bool() == Some(false) {
                hidden.push(Tag::String(name));
            }
        }
        display.remove("hidden_components");
        display.insert("hidden_components", Tag::List(hidden));
        set(stack, DISPLAY, display);
    }

    /// Fills the bundle, crossbow or container item `stack` with `made`.
    fn put_contents(&self, component: &str, made: Vec<Stack>, stack: &mut Stack) {
        let component = full_id(component);
        let slots = component == "minecraft:container";
        let mut all = Vec::new();
        for (slot, one) in made.iter().filter(|s| s.count > 0).enumerate() {
            // Bundles take a stack at the most, containers a stack a slot.
            let one = one.with_count(one.count.min(one.max_stack()));
            all.push(Tag::Compound(if slots {
                Compound::new()
                    .with("slot", slot as i32)
                    .with("item", one.to_nbt())
            } else {
                one.to_nbt()
            }));
        }
        set(stack, &component, Tag::List(all));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modified(item: &str, modifiers: Value) -> Stack {
        let tables = LootTables::load();
        let (item, _) = crate::item_syntax::item_stack(item).unwrap();
        let mut stack = item.stack(1);
        let mut rng = Rng::new(4);
        let mut ctx = LootContext {
            state: 0,
            tool: 0,
            rng: &mut rng,
            enchants: Enchantments::NONE,
            entity: EntityProps::default(),
        };
        let none = serde_json::Map::new();
        let tidy = normalize(serde_json::json!({ "modifier": modifiers }), &none);
        tables.modify_all(&tidy["functions"], &mut stack, &mut ctx);
        stack
    }

    /// What `modifiers` make of `item` passes the predicate `expected`.
    fn check(item: &str, modifiers: Value, expected: &str) {
        let made = modified(item, modifiers);
        let (want, _) = crate::item_syntax::item_predicate(expected).unwrap();
        assert!(want.matches(&made), "{expected}: {made:?}");
    }

    #[test]
    fn modifiers_set_what_they_say() {
        use serde_json::json;
        check(
            "stick",
            json!([
                {"type": "minecraft:set_components",
                 "components": {"max_stack_size": 7, "!minecraft:rarity": {}}},
                {"type": "set_name", "name": "Wand"},
                {"type": "minecraft:set_count", "count": 5}
            ]),
            "stick[max_stack_size=7,custom_name=\"Wand\",count=5]",
        );
        check(
            "stick[lore=[\"a\",\"b\",\"c\"]]",
            json!({"type": "minecraft:set_lore", "lore": ["x"], "mode": "replace_section",
                   "offset": 1, "size": 2}),
            "stick[lore=[\"a\",\"x\"]]",
        );
        // A styled line among plain ones: saved and read again, both are there.
        let mixed = modified(
            "stick[lore=[\"a\"]]",
            json!({"type": "minecraft:set_lore", "lore": [{"text": "b", "color": "red"}],
                   "mode": "append"}),
        );
        let (want, _) =
            crate::item_syntax::item_predicate("stick[lore=[\"a\",{text:\"b\",color:red}]]")
                .unwrap();
        assert!(want.matches(&mixed), "{mixed:?}");
        let bytes = levitas_nbt::to_bytes("", &mixed.to_nbt());
        let saved = levitas_nbt::from_bytes(&bytes).unwrap().1;
        assert!(want.matches(&Stack::from_nbt(&saved)), "{saved:?}");
        let book = modified(
            "written_book[written_book_content={title:t,author:a,pages:[{raw:\"one\"}]}]",
            json!({"type": "minecraft:set_written_book_pages", "pages": ["two"],
                   "mode": "append"}),
        );
        let bytes = levitas_nbt::to_bytes("", &book.to_nbt());
        let saved = levitas_nbt::from_bytes(&bytes).unwrap().1;
        let content = saved
            .compound("components")
            .and_then(|c| c.compound("minecraft:written_book_content"));
        let pages = content.and_then(|c| c.list("pages")).unwrap();
        assert_eq!(pages.len(), 2, "{saved:?}");
        check(
            "stick[custom_data={a:{b:1},c:2}]",
            json!([{"type": "minecraft:set_custom_data", "tag": "{a:{d:3}}"},
                   {"type": "minecraft:set_custom_data", "tag": {"c": 4}}]),
            "stick[custom_data={a:{b:1,d:3},c:4}]",
        );
        check(
            "beef[custom_name=\"x\"]",
            json!({"type": "minecraft:furnace_smelt"}),
            "cooked_beef",
        );
        check(
            "leather_boots[damage=4]",
            json!({"type": "minecraft:set_item", "item": "minecraft:iron_boots"}),
            "iron_boots[damage=4]",
        );
        check(
            "chest",
            json!({"type": "minecraft:set_loot_table", "name": "chests/igloo_chest", "seed": 9}),
            "chest[container_loot={loot_table:'minecraft:chests/igloo_chest',seed:9L}]",
        );
        check(
            "stick",
            json!({"type": "minecraft:toggle_tooltips", "toggles": {"enchantments": false}}),
            "stick[tooltip_display={hidden_components:['minecraft:enchantments']}]",
        );
        check(
            "stick",
            json!({"type": "minecraft:set_attributes", "modifiers": [{"attribute": "scale",
                   "id": "a:b", "amount": 0.5, "operation": "add_value", "slot": ["feet"]}]}),
            "stick[attribute_modifiers=[{type:'minecraft:scale',id:'a:b',amount:0.5d,\
             operation:'add_value',slot:'feet'}]]",
        );
    }

    #[test]
    fn filters_sequences_and_contents_run_modifiers_of_their_own() {
        use serde_json::json;
        let filter = |item: &str| {
            modified(
                item,
                json!({"type": "minecraft:filtered", "item_filter": {"items": "stick"},
                       "on_pass": {"type": "minecraft:sequence", "functions": [
                           {"type": "minecraft:set_count", "count": 3}]},
                       "on_fail": {"type": "minecraft:discard"}}),
            )
        };
        assert_eq!((filter("stick").count, filter("stone").count), (3, 0));
        let bundle = modified(
            "bundle",
            json!([
                {"type": "minecraft:set_contents", "component": "bundle_contents", "entries": [
                    {"type": "minecraft:item", "name": "minecraft:beef"},
                    {"type": "minecraft:item", "name": "minecraft:stick"}]},
                {"type": "minecraft:modify_contents", "component": "bundle_contents",
                 "modifier": {"type": "minecraft:furnace_smelt"}}
            ]),
        );
        let inside: Vec<&str> = crate::bundles::contents(&bundle)
            .iter()
            .map(|s| s.info().unwrap().name)
            .collect();
        assert_eq!(inside, ["minecraft:cooked_beef", "minecraft:stick"]);
    }
}
