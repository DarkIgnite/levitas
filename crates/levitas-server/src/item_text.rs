//! Text components inside items (names, lore, book pages, signs), checked before they go
//! to a client: one it cannot read disconnects it.
//!
//! What a text may hold follows the Minecraft Wiki's Text component format. A text is
//! rebuilt from the parts known to be sound; anything else in it (an unknown colour, a
//! click event without its value) is dropped, and a text with no content at all is
//! refused.

use levitas_nbt::{Compound, Tag};

const MAX_DEPTH: usize = 32;

const COLORS: [&str; 16] = [
    "black",
    "dark_blue",
    "dark_green",
    "dark_aqua",
    "dark_red",
    "dark_purple",
    "gold",
    "gray",
    "dark_gray",
    "blue",
    "green",
    "aqua",
    "red",
    "light_purple",
    "yellow",
    "white",
];

/// The sound form of a text, or `None` if there is none. A text that is only its words is
/// a plain string, as the game writes it.
pub fn checked(tag: &Tag) -> Option<Tag> {
    let text = check(tag, 0)?;
    match text.as_compound() {
        Some(c) if c.len() == 1 && c.str("text").is_some() => c.get("text").cloned(),
        _ => Some(text),
    }
}

/// Texts as one list, whose elements NBT wants all of one type: plain strings unless one
/// of them is more than that.
pub fn list(parts: Vec<Tag>) -> Tag {
    if parts.iter().all(|t| matches!(t, Tag::String(_))) {
        return Tag::List(parts);
    }
    Tag::List(
        parts
            .into_iter()
            .map(|t| match t {
                Tag::Compound(_) => t,
                Tag::List(_) => Tag::Compound(Compound::new().with("text", "").with("extra", t)),
                other => Tag::Compound(Compound::new().with("text", other)),
            })
            .collect(),
    )
}

/// The pages of a book as one list: a page is a text, or `{raw: text, filtered: text}`,
/// which all of them are if one is.
pub fn pages(parts: Vec<Tag>) -> Tag {
    let pair = |t: &Tag| t.as_compound().is_some_and(|c| c.get("raw").is_some());
    if !parts.iter().any(pair) {
        return list(parts);
    }
    Tag::List(
        parts
            .into_iter()
            .map(|t| match pair(&t) {
                true => t,
                false => Tag::Compound(Compound::new().with("raw", t)),
            })
            .collect(),
    )
}

/// The simplest form of a text: a lone `{text: "..."}` is its string, and JSON in a
/// string (worlds from before 1.21.5) is what it says.
pub fn simple(tag: &Tag) -> Tag {
    match tag {
        Tag::String(s) if s.starts_with(['{', '[', '"']) => {
            match serde_json::from_str::<serde_json::Value>(s) {
                Ok(v) => simple(&from_json(&v)),
                Err(_) => tag.clone(),
            }
        }
        Tag::Compound(c) if c.len() == 1 => match c.get("text") {
            Some(Tag::String(s)) => Tag::String(s.clone()),
            _ => tag.clone(),
        },
        _ => tag.clone(),
    }
}

/// The only key of JSON that stands for NBT as it is, written out.
const KEPT: &str = "\0nbt";

/// NBT as JSON that [`from_json`] makes the very same NBT of.
pub fn kept(tag: &Tag) -> serde_json::Value {
    serde_json::json!({ KEPT: crate::snbt::write(tag) })
}

/// JSON as NBT, for texts and item components written that way.
pub fn from_json(value: &serde_json::Value) -> Tag {
    use serde_json::Value;
    match value {
        Value::Object(o) => {
            if let Some(tag) = o.get(KEPT).and_then(Value::as_str) {
                return crate::snbt::parse(tag).unwrap_or_else(|_| Compound::new().into());
            }
            let mut c = Compound::new();
            for (k, v) in o {
                c.insert(k.as_str(), from_json(v));
            }
            Tag::Compound(c)
        }
        Value::Array(all) => {
            let tags: Vec<Tag> = all.iter().map(from_json).collect();
            let same = tags
                .windows(2)
                .all(|w| std::mem::discriminant(&w[0]) == std::mem::discriminant(&w[1]));
            if same {
                Tag::List(tags)
            } else {
                list(tags)
            }
        }
        Value::String(s) => Tag::String(s.clone()),
        Value::Bool(b) => Tag::from(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i32::try_from(i).map_or(Tag::Long(i), Tag::Int),
            None => Tag::Double(n.as_f64().unwrap_or(0.0)),
        },
        Value::Null => Tag::String(String::new()),
    }
}

fn check(tag: &Tag, depth: usize) -> Option<Tag> {
    if depth > MAX_DEPTH {
        return None;
    }
    match tag {
        Tag::String(s) => Some(Tag::String(s.clone())),
        Tag::List(l) => {
            // Lists of mixed types are saved with each odd element in a `{"": ...}`.
            let parts = l
                .iter()
                .map(|t| match t {
                    Tag::Compound(c) if c.len() == 1 && c.get("").is_some() => {
                        check(c.get("")?, depth + 1)
                    }
                    _ => check(t, depth + 1),
                })
                .collect::<Option<Vec<Tag>>>()?;
            (!parts.is_empty()).then(|| list(parts))
        }
        Tag::Compound(c) => compound(c, depth).map(Tag::Compound),
        // A number or boolean stands for its text.
        Tag::Byte(v) if *v == 0 || *v == 1 => {
            Some(Tag::from(if *v == 1 { "true" } else { "false" }))
        }
        _ => Some(Tag::String(match tag.as_f64()? {
            v if v.fract() == 0.0 => tag.as_i64()?.to_string(),
            v => v.to_string(),
        })),
    }
}

fn compound(c: &Compound, depth: usize) -> Option<Compound> {
    let mut out = Compound::new();
    if let Some(text) = c.get("text") {
        out.insert("text", check(text, depth + 1)?.as_str()?);
    } else if let Some(key) = c.str("translate") {
        out.insert("translate", key);
        if let Some(fallback) = c.str("fallback") {
            out.insert("fallback", fallback);
        }
        let with = c.list("with").unwrap_or_default();
        if !with.is_empty() {
            out.insert("with", check(&Tag::List(with.to_vec()), depth + 1)?);
        }
    } else if let Some(key) = c.str("keybind") {
        out.insert("keybind", key);
    } else {
        // Names the server never resolved show as what was written.
        out.insert("text", c.str("selector")?);
    }
    if let Some(color) = c.str("color") {
        let hex = color.strip_prefix('#');
        if COLORS.contains(&color)
            || hex.is_some_and(|h| h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()))
        {
            out.insert("color", color);
        }
    }
    if let Some(shadow) = c.int("shadow_color") {
        out.insert("shadow_color", shadow as i32);
    }
    for style in [
        "bold",
        "italic",
        "underlined",
        "strikethrough",
        "obfuscated",
    ] {
        if let Some(on) = c.int(style) {
            out.insert(style, on != 0);
        }
    }
    if let Some(insertion) = c.str("insertion") {
        out.insert("insertion", insertion);
    }
    if let Some(font) = c.str("font").filter(|f| crate::components::is_id(f)) {
        out.insert("font", font);
    }
    if let Some(event) = c.compound("click_event").and_then(click) {
        out.insert("click_event", event);
    }
    if let Some(event) = c.compound("hover_event").and_then(|e| hover(e, depth)) {
        out.insert("hover_event", event);
    }
    let extra = c.list("extra").unwrap_or_default();
    if !extra.is_empty() {
        out.insert("extra", check(&Tag::List(extra.to_vec()), depth + 1)?);
    }
    Some(out)
}

fn click(event: &Compound) -> Option<Compound> {
    let action = event.str("action")?;
    let out = Compound::new().with("action", action);
    Some(match action {
        "open_url" => {
            let url = event.str("url")?;
            let plain = url
                .chars()
                .all(|c| c.is_ascii_graphic() && !"\"<>\\^`{|}".contains(c));
            let host = url
                .strip_prefix("https://")
                .or_else(|| url.strip_prefix("http://"))?;
            (plain && !host.is_empty()).then(|| out.with("url", url))?
        }
        "run_command" | "suggest_command" => out.with("command", event.str("command")?),
        "copy_to_clipboard" => out.with("value", event.str("value")?),
        "change_page" => {
            let page = event.int("page").filter(|p| (1..=100_000).contains(p))?;
            out.with("page", page as i32)
        }
        _ => return None,
    })
}

fn hover(event: &Compound, depth: usize) -> Option<Compound> {
    let action = event.str("action")?;
    let out = Compound::new().with("action", action);
    Some(match action {
        "show_text" => out.with("value", check(event.get("value")?, depth + 1)?),
        "show_item" => {
            let id = event.str("id")?;
            levitas_registry::ItemInfo::id_of(&crate::components::full_id(id))?;
            out.with("id", id)
                .with("count", event.int("count").unwrap_or(1).clamp(1, 99) as i32)
        }
        "show_entity" => {
            let id = event.str("id")?;
            crate::components::entry_id("minecraft:entity_type", id)?;
            let uuid = event.get("uuid").filter(|t| match t {
                Tag::IntArray(a) => a.len() == 4,
                _ => false,
            })?;
            let mut out = out.with("id", id).with("uuid", uuid.clone());
            if let Some(name) = event.get("name") {
                out.insert("name", check(name, depth + 1)?);
            }
            out
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_clients_read_is_left() {
        let text = Tag::Compound(
            Compound::new()
                .with("text", "Sword")
                .with("color", "blood")
                .with("bold", true)
                .with("click_event", Compound::new().with("action", "open_url"))
                .with("extra", vec![Tag::from("!")]),
        );
        let ok = checked(&text).unwrap();
        let c = ok.as_compound().unwrap();
        assert!(c.get("color").is_none() && c.get("click_event").is_none());
        assert_eq!(c.int("bold"), Some(1));
        assert!(c.list("extra").is_some());
        assert_eq!(checked(&Tag::Compound(Compound::new())), None);
        assert_eq!(checked(&Tag::List(Vec::new())), None);
        // Lists of strings and compounds become compounds throughout.
        let mixed = from_json(&serde_json::json!(["a", {"text": "b", "color": "red"}]));
        let l = checked(&mixed).unwrap();
        assert!(l
            .as_list()
            .unwrap()
            .iter()
            .all(|t| t.as_compound().is_some()));
        // Deeply nested texts are refused, not followed.
        let mut deep = Tag::from("x");
        for _ in 0..100 {
            deep = Tag::Compound(Compound::new().with("text", "").with("extra", vec![deep]));
        }
        assert_eq!(checked(&deep), None);
    }

    #[test]
    fn plain_texts_are_strings() {
        let bob = Tag::from("Bob");
        assert_eq!(
            simple(&Tag::Compound(Compound::new().with("text", "Bob"))),
            bob
        );
        assert_eq!(simple(&Tag::from("{\"text\":\"Bob\"}")), bob);
        assert_eq!(simple(&Tag::from("\"Bob\"")), bob);
        assert_eq!(simple(&Tag::from("[Bob")), Tag::from("[Bob"));
    }
}
