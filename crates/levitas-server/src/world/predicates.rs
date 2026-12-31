//! Predicates and number providers as commands ask for them (`/execute if predicate`,
//! selectors, `/compute`), following the Minecraft Wiki (Predicate, Number provider). The
//! conditions themselves are in `conditions.rs`, shared with advancements and loot.
//!
//! What a loot table or an enchantment would have to give (a damage source, a tool, an
//! explosion) is never there when a command asks, and conditions on it fail as the wiki
//! says. So do conditions on something Levitas does not know: no predicate holds by
//! mistake.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

use levitas_nbt::Tag;
use serde_json::{json, Value};

use super::conditions::{Asked, Late};
use super::*;

/// How deep predicates and numbers may refer to others.
const MAX_DEPTH: u32 = 32;
/// How many predicates and numbers one may ask in all: those naming each other over and
/// over would never come to an end.
const MAX_ASKED: u32 = 10_000;

thread_local! {
    /// How deep the question being answered is, and how many more it may ask.
    static ASKING: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
}

/// A question being answered, for as long as this is kept.
pub(super) struct Asking(());

impl Asking {
    /// `None` if the first question asked too much already.
    pub(super) fn begin() -> Option<Asking> {
        let (depth, left) = ASKING.get();
        let left = if depth == 0 { MAX_ASKED } else { left };
        if depth > MAX_DEPTH || left == 0 {
            return None;
        }
        ASKING.set((depth + 1, left - 1));
        Some(Asking(()))
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        let (depth, left) = ASKING.get();
        ASKING.set((depth - 1, left));
    }
}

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

/// The same for loot tables and item modifiers: what goes on into items keeps the types
/// JSON has no word for.
pub(super) fn loot_json_of(tag: &Tag) -> Value {
    match tag {
        Tag::Compound(c) => {
            let field = |(key, v): (&str, &Tag)| {
                let data = matches!(key, "components" | "tag" | "predicates" | "nbt")
                    && matches!(v, Tag::Compound(_));
                let v = match data {
                    true => crate::item_text::kept(v),
                    false => loot_json_of(v),
                };
                (key.to_owned(), v)
            };
            Value::Object(c.iter().map(field).collect())
        }
        Tag::List(l) => Value::Array(l.iter().map(loot_json_of).collect()),
        other => json_of(other),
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

/// What commands can ask about: an entity and a place.
fn asked<T>(w: &World, id: Option<i32>, pos: [f64; 3], question: impl FnOnce(&Asked) -> T) -> T {
    let late = id.map(|id| Late::new(w, id));
    question(&Asked {
        late: late.as_ref(),
        origin: Some(pos),
        dice: Cell::new(random().to_bits()),
        ..Asked::default()
    })
}

/// Whether a predicate holds for an entity at a place.
pub(super) fn holds(w: &World, p: &Tag, id: Option<i32>, pos: [f64; 3]) -> bool {
    asked(w, id, pos, |asked| w.passes(p, asked))
}

/// A number provider as commands write it: a number or `{"type":...}`. Those of data packs
/// are not read, so a name is `None`.
pub(super) fn provider(text: &str) -> Option<Tag> {
    crate::snbt::parse(text)
        .ok()
        .filter(|tag| !matches!(tag, Tag::String(_)))
}

/// What a number provider provides. `None` if it cannot say.
pub(super) fn number(w: &World, n: &Tag, id: Option<i32>, pos: [f64; 3]) -> Option<f64> {
    asked(w, id, pos, |asked| w.number(n, asked, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_computed() {
        let w = crate::world::command_tests::world();
        let n = |text: &str| {
            number(
                &w,
                &tag_of(&serde_json::from_str(text).unwrap()),
                None,
                [0.0; 3],
            )
        };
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
                &tag_of(&serde_json::from_str(text).unwrap()),
                None,
                [0.5, -60.0, 0.5],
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
