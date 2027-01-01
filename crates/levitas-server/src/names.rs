//! Custom names, as anvils and name tags give them.
//!
//! Stacks are small `Copy` values passed around everywhere, so a name is kept as a
//! `&'static str` from an interner: each distinct name is stored once for the life of
//! the server. Typing in an anvil's name box sends every prefix, so the interner is
//! capped; past the cap, new names are not taken.

use levitas_world::hash::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use levitas_nbt::Tag;

use crate::text::Text;

/// The longest name an anvil gives, in characters.
pub const MAX_LEN: usize = 50;
/// How many distinct names are kept at most.
const CAPACITY: usize = 1 << 16;

/// The interned copy of `name`, or `None` if the interner is full.
pub fn intern(name: &str) -> Option<&'static str> {
    static NAMES: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut names = NAMES
        .get_or_init(Default::default)
        .lock()
        .expect("the name interner");
    if let Some(&known) = names.get(name) {
        return Some(known);
    }
    if names.len() >= CAPACITY {
        return None;
    }
    let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
    names.insert(leaked);
    Some(leaked)
}

/// Names with colours, formats or translations: each has a copy of its plain text of its
/// own, by whose address the component is found again. So a name keeps its looks wherever
/// it is handed on to, while everything that compares names sees the plain text.
static STYLED: Mutex<Vec<(&'static str, Text)>> = Mutex::new(Vec::new());
/// Set once there is any, so that most servers never look.
static ANY: AtomicBool = AtomicBool::new(false);
/// How many of those are kept; more lose their looks.
const STYLED_MOST: usize = 4096;

/// A name out of a saved text component, with its looks.
pub fn read(tag: &Tag) -> Option<&'static str> {
    let text = Text::saved(tag);
    let plain = text.plain();
    if text.tag().as_str().is_some() || plain.is_empty() || plain.len() > 32_767 {
        return intern(&plain);
    }
    let mut styled = STYLED.lock().expect("the styled names");
    if let Some((name, _)) = styled.iter().find(|(_, t)| *t == text) {
        return Some(name);
    }
    if styled.len() >= STYLED_MOST {
        drop(styled);
        return intern(&plain);
    }
    let leaked: &'static str = Box::leak(plain.into_boxed_str());
    styled.push((leaked, text));
    ANY.store(true, Ordering::Release);
    Some(leaked)
}

/// A name as clients are shown it.
pub fn shown(name: &str) -> Text {
    look_up(name).unwrap_or_else(|| name.into())
}

/// The title of a window or a boss bar: a name, or what the game calls it.
pub fn title(name: &str) -> Text {
    look_up(name).unwrap_or_else(|| crate::text::phrase(name))
}

/// A name as it is saved.
pub fn saved(name: &str) -> Tag {
    look_up(name).map_or_else(|| Tag::String(name.to_owned()), Text::into_tag)
}

fn look_up(name: &str) -> Option<Text> {
    if !ANY.load(Ordering::Acquire) {
        return None;
    }
    let styled = STYLED.lock().expect("the styled names");
    let found = styled.iter().find(|(n, _)| std::ptr::eq(*n, name));
    found.map(|(_, t)| t.clone())
}

/// A name as a player may give it: no formatting codes or control characters, and at
/// most [`MAX_LEN`] characters.
pub fn clean(name: &str) -> String {
    name.chars()
        .filter(|&c| c != '\u{a7}' && !c.is_control())
        .take(MAX_LEN)
        .collect()
}

/// The plain text of a saved text component: NBT (1.21.5 and later) or JSON in a string
/// (older worlds).
pub fn plain_text(tag: &Tag) -> String {
    fn of_json(v: &serde_json::Value) -> String {
        match v {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Array(parts) => parts.iter().map(of_json).collect(),
            serde_json::Value::Object(o) => {
                let mut text = o.get("text").map(of_json).unwrap_or_default();
                if let Some(extra) = o.get("extra") {
                    text.push_str(&of_json(extra));
                }
                text
            }
            _ => String::new(),
        }
    }
    match tag {
        Tag::String(s) if s.starts_with('{') || s.starts_with('"') || s.starts_with('[') => {
            serde_json::from_str(s).map_or_else(|_| s.clone(), |v| of_json(&v))
        }
        Tag::String(s) => s.clone(),
        Tag::Compound(c) => {
            let mut text = c.str("text").unwrap_or("").to_owned();
            for part in c.list("extra").unwrap_or_default() {
                text.push_str(&plain_text(part));
            }
            text
        }
        Tag::List(parts) => parts.iter().map(plain_text).collect(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_stored_once_and_cleaned() {
        let a = intern("Excalibur").unwrap();
        let b = intern(&String::from("Excalibur")).unwrap();
        assert!(std::ptr::eq(a, b));
        assert_eq!(clean("\u{a7}cRed\u{7}"), "cRed");
        assert_eq!(clean(&"x".repeat(80)).len(), MAX_LEN);
        assert_eq!(plain_text(&Tag::String(r#"{"text":"Bob"}"#.into())), "Bob");
    }

    #[test]
    fn styled_names_keep_their_looks() {
        let red = Tag::Compound(
            levitas_nbt::Compound::new()
                .with("text", "Zed")
                .with("color", "red"),
        );
        let name = read(&red).unwrap();
        assert_eq!(name, "Zed");
        assert_eq!(saved(name), red);
        assert!(std::ptr::eq(name, read(&red).unwrap()));
        let plain = read(&Tag::String("Zed".into())).unwrap();
        assert_eq!(saved(plain), Tag::String("Zed".into()));
    }
}
