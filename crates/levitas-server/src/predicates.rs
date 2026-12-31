//! Tests of values and items as data packs write them, after the Minecraft Wiki's
//! "Item predicate" and "Data component predicate" pages. Shared by advancements, loot
//! tables and item arguments of commands; tests of entities and places, which need a
//! world, are in `world/predicates.rs`.
//!
//! Predicates are NBT here; those that come as JSON are converted once, when loaded.

use levitas_nbt::{Compound, Tag};
use levitas_registry::ItemInfo;

use crate::components::{full_id, set_contains};
use crate::inventory::Stack;

/// The kinds of component predicates (what `predicates` in an item predicate holds).
pub const KINDS: &[&str] = &[
    "minecraft:damage",
    "minecraft:enchantments",
    "minecraft:stored_enchantments",
    "minecraft:potion_contents",
    "minecraft:custom_data",
    "minecraft:container",
    "minecraft:bundle_contents",
    "minecraft:firework_explosion",
    "minecraft:fireworks",
    "minecraft:writable_book_content",
    "minecraft:written_book_content",
    "minecraft:attribute_modifiers",
    "minecraft:trim",
    "minecraft:jukebox_playable",
    "minecraft:villager/variant",
];

/// Whether `value` is the number given, or within `{min, max}` (either may be missing).
pub fn range(range: &Tag, value: f64) -> bool {
    match range {
        Tag::Compound(c) => {
            c.float("min").is_none_or(|min| value >= min)
                && c.float("max").is_none_or(|max| value <= max)
        }
        _ => range.as_f64() == Some(value),
    }
}

/// The range under `key` of a predicate, met by default when there is none.
pub fn in_range(predicate: &Compound, key: &str, value: f64) -> bool {
    predicate.get(key).is_none_or(|r| range(r, value))
}

/// Whether two values are the same whatever number types they were written with.
pub fn same(a: &Tag, b: &Tag) -> bool {
    match (a, b) {
        (Tag::Compound(a), Tag::Compound(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, value)| b.get(key).is_some_and(|other| same(value, other)))
        }
        (Tag::List(a), Tag::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        // A name may leave its namespace out.
        (Tag::String(a), Tag::String(b)) => a == b || full_id(a) == full_id(b),
        _ => match (a.as_f64(), b.as_f64()) {
            (Some(a), Some(b)) => a == b || a as f32 == b as f32,
            _ => a == b,
        },
    }
}

/// Whether a component has just this value, however either is written: a potion by its
/// name alone, a default spelled out, names in enchantments without a namespace.
pub fn is_value(name: &str, has: &Tag, wanted: &Tag) -> bool {
    same(has, wanted) || crate::item_extras::equal(name, has, wanted)
}

/// Whether `value` holds everything `wanted` does (NBT tests: extra tags are ignored, and
/// each wanted element of a list must be somewhere in it).
pub fn contains(value: &Tag, wanted: &Tag) -> bool {
    match (value, wanted) {
        (Tag::Compound(v), Tag::Compound(w)) => w
            .iter()
            .all(|(key, want)| v.get(key).is_some_and(|has| contains(has, want))),
        (Tag::List(v), Tag::List(w)) => {
            if w.is_empty() {
                v.is_empty()
            } else {
                w.iter().all(|want| v.iter().any(|has| contains(has, want)))
            }
        }
        _ => value == wanted,
    }
}

/// Whether NBT matches a test given as NBT or as SNBT in a string.
pub fn nbt(wanted: &Tag, value: &Tag) -> bool {
    match wanted {
        Tag::String(s) => {
            crate::item_syntax::parse_snbt(s).is_ok_and(|wanted| contains(value, &wanted))
        }
        _ => contains(value, wanted),
    }
}

/// Whether a stack passes an item predicate. An empty slot passes none.
pub fn item(predicate: &Tag, stack: &Stack) -> bool {
    let Some(p) = predicate.as_compound() else {
        return false;
    };
    let Some(info) = ItemInfo::get(stack.item).filter(|_| !stack.is_empty()) else {
        return false;
    };
    p.get("items")
        .is_none_or(|set| set_contains("minecraft:item", set, info.name))
        && in_range(p, "count", f64::from(stack.count))
        && components(p, &|name| stack.component(name), &|name, test| {
            component(name, test, stack)
        })
        && p.iter()
            .all(|(k, _)| matches!(k, "items" | "count" | "components" | "predicates"))
}

/// The `components` (exact values) and `predicates` (tests) of a predicate, against
/// whatever `has` finds by component name.
pub fn components(
    p: &Compound,
    has: &dyn Fn(&str) -> Option<Tag>,
    test: &dyn Fn(&str, &Tag) -> bool,
) -> bool {
    let exact = match p.get("components") {
        Some(Tag::Compound(c)) => c.iter().all(|(name, value)| {
            let name = full_id(name);
            has(&name).is_some_and(|component| is_value(&name, &component, value))
        }),
        Some(_) => false,
        None => true,
    };
    let partial = match p.get("predicates") {
        Some(Tag::Compound(c)) => c.iter().all(|(name, value)| test(&full_id(name), value)),
        Some(_) => false,
        None => true,
    };
    exact && partial
}

/// Whether a stack passes a component predicate; for a component without a kind of its
/// own, whether it has it at all.
pub fn component(name: &str, predicate: &Tag, stack: &Stack) -> bool {
    if name == "minecraft:damage" {
        // Only things that wear out have a damage to test.
        let Some(p) = predicate.as_compound() else {
            return false;
        };
        let max = stack.max_damage();
        return stack.component(name).is_some()
            && in_range(p, "damage", f64::from(stack.damage))
            && in_range(p, "durability", f64::from(max - stack.damage));
    }
    stack
        .component(name)
        .is_some_and(|value| value_passes(name, predicate, &value))
}

/// Whether a component's value passes the predicate of its kind.
pub fn value_passes(name: &str, predicate: &Tag, value: &Tag) -> bool {
    let empty = Compound::new();
    let p = predicate.as_compound().unwrap_or(&empty);
    let v = value.as_compound().unwrap_or(&empty);
    match name {
        "minecraft:enchantments" | "minecraft:stored_enchantments" => {
            let levels = v.compound("levels").unwrap_or(v);
            predicate.as_list().is_some_and(|tests| {
                tests
                    .iter()
                    .filter_map(Tag::as_compound)
                    .all(|test| enchantment(test, levels))
            })
        }
        "minecraft:potion_contents" => {
            // The short form names potions alone.
            let potions = p.get("potions").or(match predicate {
                Tag::Compound(_) => None,
                set => Some(set),
            });
            let potion = v.str("potion").or(value.as_str()).map(full_id);
            potions.is_none_or(|set| {
                potion
                    .as_deref()
                    .is_some_and(|name| set_contains("minecraft:potion", set, name))
            }) && collection(p.get("effects"), &potion_effects(v), &|test, effect| {
                test.as_compound().is_none_or(|t| {
                    effect.as_compound().is_some_and(|e| {
                        t.iter().all(|(name, test)| {
                            e.str("id").map(full_id) == Some(full_id(name))
                                && status_effect(test, e)
                        })
                    })
                })
            })
        }
        "minecraft:custom_data" => nbt(predicate, value),
        "minecraft:container" => {
            let stacks: Vec<Tag> = value
                .as_list()
                .unwrap_or_default()
                .iter()
                .filter_map(|t| t.as_compound()?.get("item").cloned())
                .collect();
            collection(p.get("items"), &stacks, &stack_passes)
        }
        "minecraft:bundle_contents" => collection(
            p.get("items"),
            value.as_list().unwrap_or_default(),
            &stack_passes,
        ),
        "minecraft:firework_explosion" => explosion(predicate, value),
        "minecraft:fireworks" => {
            in_range(
                p,
                "flight_duration",
                v.float("flight_duration").unwrap_or(1.0),
            ) && collection(
                p.get("explosions"),
                v.list("explosions").unwrap_or_default(),
                &explosion,
            )
        }
        "minecraft:writable_book_content" | "minecraft:written_book_content" => {
            let raw = |t: &Tag| match t {
                Tag::Compound(c) => c.get("raw").map(crate::names::plain_text),
                _ => Some(crate::names::plain_text(t)),
            };
            let text = |key: &str| {
                p.str(key)
                    .is_none_or(|want| v.get(key).and_then(raw).as_deref() == Some(want))
            };
            collection(
                p.get("pages"),
                v.list("pages").unwrap_or_default(),
                &|test, page| raw(test) == raw(page),
            ) && text("author")
                && text("title")
                && in_range(p, "generation", v.float("generation").unwrap_or(0.0))
                && p.int("resolved")
                    .is_none_or(|want| v.int("resolved").unwrap_or(0) == want)
        }
        "minecraft:attribute_modifiers" => collection(
            p.get("modifiers"),
            value.as_list().unwrap_or_default(),
            &|test, modifier| {
                let (Some(t), Some(m)) = (test.as_compound(), modifier.as_compound()) else {
                    return false;
                };
                let name = |key: &str| m.str(key).map(full_id).unwrap_or_default();
                t.get("attribute")
                    .is_none_or(|set| set_contains("minecraft:attribute", set, &name("type")))
                    && t.str("id").is_none_or(|id| full_id(id) == name("id"))
                    && in_range(t, "amount", m.float("amount").unwrap_or(0.0))
                    && t.str("operation")
                        .is_none_or(|o| m.str("operation") == Some(o))
                    && t.str("slot")
                        .is_none_or(|s| m.str("slot").unwrap_or("any") == s)
            },
        ),
        "minecraft:trim" => ["material", "pattern"].iter().all(|key| {
            p.get(key).is_none_or(|set| {
                v.str(key).is_some_and(|name| {
                    set_contains(&format!("minecraft:trim_{key}"), set, &full_id(name))
                })
            })
        }),
        "minecraft:jukebox_playable" => p.get("song").is_none_or(|set| {
            value
                .as_str()
                .is_some_and(|name| set_contains("minecraft:jukebox_song", set, &full_id(name)))
        }),
        "minecraft:villager/variant" => value
            .as_str()
            .is_some_and(|name| set_contains("minecraft:villager_type", predicate, &full_id(name))),
        // Any other component: that it is there is all that can be asked.
        _ => true,
    }
}

fn stack_passes(test: &Tag, saved: &Tag) -> bool {
    saved
        .as_compound()
        .is_some_and(|c| item(test, &Stack::from_nbt(c)))
}

fn potion_effects(v: &Compound) -> Vec<Tag> {
    let mut all = v.list("custom_effects").unwrap_or_default().to_vec();
    if let Some(id) = v
        .str("potion")
        .and_then(|p| crate::potions::id(&full_id(p)))
    {
        for e in crate::potions::effects(id) {
            let name = levitas_registry::mob_effect::NAMES
                .get(e.id as usize)
                .copied()
                .unwrap_or_default();
            all.push(Tag::Compound(
                Compound::new()
                    .with("id", name)
                    .with("amplifier", i32::from(e.amplifier))
                    .with("duration", e.duration),
            ));
        }
    }
    all
}

/// One status effect, given as `{amplifier, duration, ambient, show_particles}`, against
/// a `{amplifier, duration, ambient, visible}` test.
pub fn status_effect(test: &Tag, effect: &Compound) -> bool {
    let Some(t) = test.as_compound() else {
        return false;
    };
    in_range(t, "amplifier", effect.float("amplifier").unwrap_or(0.0))
        && in_range(t, "duration", effect.float("duration").unwrap_or(0.0))
        && t.int("ambient")
            .is_none_or(|want| effect.int("ambient").unwrap_or(0) == want)
        && t.int("visible")
            .is_none_or(|want| effect.int("show_particles").unwrap_or(1) == want)
}

fn enchantment(test: &Compound, levels: &Compound) -> bool {
    levels.iter().any(|(name, level)| {
        test.get("enchantments")
            .is_none_or(|set| set_contains("minecraft:enchantment", set, &full_id(name)))
            && in_range(test, "levels", level.as_f64().unwrap_or(0.0))
    })
}

fn explosion(test: &Tag, explosion: &Tag) -> bool {
    let (Some(t), Some(e)) = (test.as_compound(), explosion.as_compound()) else {
        return false;
    };
    t.str("shape").is_none_or(|s| e.str("shape") == Some(s))
        && ["has_trail", "has_twinkle"].iter().all(|key| {
            t.int(key)
                .is_none_or(|want| e.int(key).unwrap_or(0) == want)
        })
}

/// A test of a collection: `contains` (each of these is matched by some element),
/// `count` (so many elements match) and `size`.
pub fn collection(test: Option<&Tag>, all: &[Tag], passes: &dyn Fn(&Tag, &Tag) -> bool) -> bool {
    let Some(test) = test else {
        return true;
    };
    let Some(t) = test.as_compound() else {
        return false;
    };
    t.list("contains")
        .unwrap_or_default()
        .iter()
        .all(|want| all.iter().any(|has| passes(want, has)))
        && t.list("count").unwrap_or_default().iter().all(|want| {
            want.as_compound().is_some_and(|w| {
                let any = Tag::Compound(Compound::new());
                let test = w.get("test").unwrap_or(&any);
                let n = all.iter().filter(|has| passes(test, has)).count();
                in_range(w, "count", n as f64)
            })
        })
        && in_range(t, "size", all.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item_syntax::{item_stack, parse_snbt};

    fn passes(predicate: &str, stack: &str) -> bool {
        item(
            &parse_snbt(predicate).unwrap(),
            &item_stack(stack).unwrap().0.stack(1),
        )
    }

    #[test]
    fn item_predicates() {
        assert!(passes("{items:'#swords'}", "iron_sword"));
        assert!(passes("{items:[stone,dirt],count:{max:3}}", "dirt"));
        assert!(!passes("{items:[stone,dirt],count:2}", "dirt"));
        assert!(passes("{components:{damage:0}}", "iron_sword"));
        assert!(passes("{components:{damage:4b}}", "iron_sword[damage=4]"));
        assert!(!passes("{components:{damage:0}}", "stone"));
        // A test Levitas does not know is never met.
        assert!(!passes("{colour:1}", "stone"));
        assert!(!item(&parse_snbt("{}").unwrap(), &Stack::EMPTY));
    }

    #[test]
    fn component_predicates() {
        let silk = "{predicates:{enchantments:[{enchantments:'silk_touch',levels:{min:1}}]}}";
        assert!(passes(silk, "iron_axe[enchantments={silk_touch:1}]"));
        assert!(!passes(silk, "iron_axe[enchantments={sharpness:1}]"));
        assert!(passes(
            "{predicates:{jukebox_playable:{}}}",
            "music_disc_cat"
        ));
        assert!(!passes("{predicates:{jukebox_playable:{}}}", "stone"));
        assert!(passes(
            "{predicates:{potion_contents:'swiftness'}}",
            "potion[potion_contents=swiftness]"
        ));
        assert!(passes(
            "{predicates:{custom_data:{a:{b:1}}}}",
            "stone[custom_data={a:{b:1,c:2}}]"
        ));
        let holds = |n: i32| {
            format!("{{predicates:{{bundle_contents:{{items:{{contains:[{{items:stone}}],size:{n}}}}}}}}}")
        };
        let bundle = "bundle[bundle_contents=[{id:stone},{id:dirt,count:2}]]";
        assert!(passes(&holds(2), bundle));
        assert!(!passes(&holds(3), bundle));
        assert!(passes(
            "{predicates:{fireworks:{explosions:{count:[{test:{shape:star},count:1}]}}}}",
            "firework_rocket[fireworks={explosions:[{shape:star},{shape:burst}]}]"
        ));
        assert!(passes(
            "{predicates:{trim:{pattern:coast}}}",
            "iron_helmet[trim={pattern:coast,material:gold}]"
        ));
    }
}
