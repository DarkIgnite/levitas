//! Text components, following the Minecraft Wiki (Text component format): text with
//! colours, formats, events and parts the client or the server fills in.
//!
//! A [`Text`] is kept the way it is saved and sent since 1.21.5: a string for plain text,
//! or a compound. Messages of the game are translation keys, so that everybody reads them
//! in their own language, with the English along for the console and for clients that do
//! not know the key.

use levitas_nbt::{Compound, Tag};
use levitas_protocol::Writer;

use crate::snbt;

/// How deep components may be nested when they are read or filled in, as in vanilla.
const MAX_DEPTH: usize = 100;

pub const COLORS: [&str; 16] = [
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

#[derive(Debug, Clone, PartialEq)]
pub struct Text(Tag);

impl From<&str> for Text {
    fn from(text: &str) -> Text {
        Text(Tag::String(text.to_owned()))
    }
}

impl From<String> for Text {
    fn from(text: String) -> Text {
        Text(Tag::String(text))
    }
}

macro_rules! from_numbers {
    ($($ty:ty),*) => {
        $(impl From<$ty> for Text {
            fn from(v: $ty) -> Text {
                v.to_string().into()
            }
        })*
    };
}

from_numbers!(i32, i64, u32, u64, usize, f32, f64);

impl Text {
    pub fn empty() -> Text {
        "".into()
    }

    /// A message of the game: `english` is what the translation `key` says in English, with
    /// a `%s` for each of `with`.
    pub fn tr(key: &str, english: &str, with: Vec<Text>) -> Text {
        let mut c = Compound::new()
            .with("translate", key)
            .with("fallback", english);
        if !with.is_empty() {
            c.insert("with", with.into_iter().map(|t| t.0).collect::<Vec<Tag>>());
        }
        Text(Tag::Compound(c))
    }

    /// Several parts after each other; none inherits the format of another.
    pub fn joined(parts: Vec<Text>) -> Text {
        let extra: Vec<Tag> = parts.into_iter().map(|t| t.0).collect();
        Text(Tag::Compound(
            Compound::new().with("text", "").with("extra", extra),
        ))
    }

    /// `parts` with ", " between them.
    pub fn list(parts: Vec<Text>) -> Text {
        let mut out = Vec::new();
        for part in parts {
            if !out.is_empty() {
                out.push(Text::from(", "));
            }
            out.push(part);
        }
        Text::joined(out)
    }

    /// `[name]`, in green, showing `about` under the mouse.
    pub fn in_brackets(self, about: Option<Text>) -> Text {
        let t = Text::tr("chat.square_brackets", "[%s]", vec![self]).with("color", "green");
        match about {
            Some(about) => t.with(
                "hover_event",
                Compound::new()
                    .with("action", "show_text")
                    .with("value", about.0),
            ),
            None => t,
        }
    }

    /// Sets a format field such as `color` or `bold`.
    pub fn with(self, key: &str, value: impl Into<Tag>) -> Text {
        let mut c = self.into_compound();
        c.insert(key, value);
        Text(Tag::Compound(c))
    }

    /// [`Text::with`], unless the field is there already.
    pub fn or(self, key: &str, value: impl Into<Tag>) -> Text {
        match self.0.as_compound() {
            Some(c) if c.get(key).is_some() => self,
            _ => self.with(key, value),
        }
    }

    pub fn into_compound(self) -> Compound {
        match self.0 {
            Tag::Compound(c) => c,
            Tag::String(s) => Compound::new().with("text", s),
            other => Compound::new().with("text", snbt::write(&other)),
        }
    }

    pub fn tag(&self) -> &Tag {
        &self.0
    }

    pub fn into_tag(self) -> Tag {
        self.0
    }

    /// Reads a component as commands take it and as it is saved.
    pub fn from_tag(tag: &Tag) -> Result<Text, String> {
        tidy(tag, 0).map(Text)
    }

    /// Reads a saved component; what does not make one is shown as it is.
    pub fn saved(tag: &Tag) -> Text {
        // Older worlds have it as JSON.
        if let Tag::String(s) = tag {
            if s.starts_with(['{', '[', '"']) {
                if let Some(t) = snbt::parse(s).ok().and_then(|t| Text::from_tag(&t).ok()) {
                    return t;
                }
            }
        }
        Text::from_tag(tag).unwrap_or_else(|_| snbt::write(tag).into())
    }

    /// What it says, in English and without colours: for the console.
    pub fn plain(&self) -> String {
        let mut out = String::new();
        plain(&self.0, &mut out, 0);
        out
    }

    pub fn is_empty(&self) -> bool {
        self.0.as_str() == Some("")
    }

    /// Whether the server has to fill something in before showing it.
    pub fn needs_filling(&self) -> bool {
        needs_filling(&self.0)
    }
}

fn needs_filling(tag: &Tag) -> bool {
    match tag {
        Tag::Compound(c) => {
            ["score", "selector", "nbt"]
                .iter()
                .any(|k| c.get(k).is_some())
                || ["extra", "with"]
                    .iter()
                    .filter_map(|k| c.list(k))
                    .flatten()
                    .any(needs_filling)
                || c.compound("hover_event")
                    .and_then(|h| h.get("value").or(h.get("name")))
                    .is_some_and(needs_filling)
        }
        Tag::List(l) => l.iter().any(needs_filling),
        _ => false,
    }
}

fn plain(tag: &Tag, out: &mut String, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    match tag {
        Tag::String(s) => out.push_str(s),
        Tag::List(l) => l.iter().for_each(|t| plain(t, out, depth + 1)),
        Tag::Compound(c) => {
            if let Some(text) = c.str("text") {
                out.push_str(text);
            } else if let Some(key) = c.str("translate") {
                let with = c.list("with").unwrap_or_default();
                fill(c.str("fallback").unwrap_or(key), with, out, depth);
            } else if let Some(key) = c.str("keybind") {
                out.push_str(key);
            }
            if let Some(extra) = c.list("extra") {
                extra.iter().for_each(|t| plain(t, out, depth + 1));
            }
        }
        number => out.push_str(&snbt::number_parts(number).map_or(String::new(), |(n, _)| n)),
    }
}

/// Puts `with` where a translation has `%s` (the next one) and `%2$s` (the second).
fn fill(english: &str, with: &[Tag], out: &mut String, depth: usize) {
    let mut rest = english;
    let mut next = 0;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix('%') {
            out.push('%');
            rest = after;
            continue;
        }
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let numbered = rest[digits..].strip_prefix("$s");
        let index = if let (Some(after), Ok(n)) = (numbered, rest[..digits].parse::<usize>()) {
            rest = after;
            n.wrapping_sub(1)
        } else if let Some(after) = rest.strip_prefix('s') {
            rest = after;
            next += 1;
            next - 1
        } else {
            out.push('%');
            continue;
        };
        if let Some(arg) = with.get(index) {
            plain(arg, out, depth + 1);
        }
    }
    out.push_str(rest);
}

/// Checks a component and gives it in its simplest form.
fn tidy(tag: &Tag, depth: usize) -> Result<Tag, String> {
    if depth > MAX_DEPTH {
        return Err("Too many nested components".into());
    }
    match tag {
        Tag::String(_) => Ok(tag.clone()),
        Tag::List(l) => {
            let mut parts = l.iter().map(|t| tidy(t, depth + 1));
            let first = parts
                .next()
                .ok_or("A list of components cannot be empty")??;
            let rest = parts.collect::<Result<Vec<Tag>, String>>()?;
            if rest.is_empty() {
                return Ok(first);
            }
            let mut c = Text(first).into_compound();
            let mut extra = c
                .remove("extra")
                .and_then(|t| t.as_list().map(<[Tag]>::to_vec))
                .unwrap_or_default();
            extra.extend(rest);
            c.insert("extra", extra);
            Ok(Tag::Compound(c))
        }
        Tag::Compound(c) => tidy_compound(c, depth).map(Tag::Compound),
        _ => Err(format!("Not a component: {}", snbt::write(tag))),
    }
}

fn tidy_compound(c: &Compound, depth: usize) -> Result<Compound, String> {
    let is_object = |c: &Compound| c.str("sprite").is_some() || c.get("player").is_some();
    let kinds = ["text", "translate", "score", "selector", "keybind", "nbt"];
    if !kinds.iter().any(|k| c.get(k).is_some()) && !is_object(c) {
        return Err("No key text, translate, score, selector, keybind, nbt or object".into());
    }
    let mut out = Compound::new();
    for (key, value) in c.iter() {
        let bad = || format!("Invalid value for '{key}': {}", snbt::write(value));
        let value = match key {
            "extra" => {
                let list = value.as_list().filter(|l| !l.is_empty()).ok_or_else(bad)?;
                Tag::List(tidy_all(list, depth)?)
            }
            "with" => Tag::List(
                value
                    .as_list()
                    .ok_or_else(bad)?
                    .iter()
                    // Numbers and booleans may stand for themselves here.
                    .map(|t| match t {
                        Tag::Byte(_) | Tag::Short(_) | Tag::Int(_) | Tag::Long(_) => Ok(t.clone()),
                        Tag::Float(_) | Tag::Double(_) => Ok(t.clone()),
                        t => tidy(t, depth + 1),
                    })
                    .collect::<Result<_, _>>()?,
            ),
            "separator" => tidy(value, depth + 1)?,
            "text" | "translate" | "fallback" | "selector" | "keybind" | "nbt" | "block"
            | "entity" | "storage" | "insertion" => {
                value.as_str().map(|_| value.clone()).ok_or_else(bad)?
            }
            "font" | "sprite" | "atlas" => {
                Tag::from(value.as_str().and_then(snbt::full_id).ok_or_else(bad)?)
            }
            "color" => match value.as_str() {
                Some(name) if is_color(name) => value.clone(),
                _ => return Err(bad()),
            },
            "bold" | "italic" | "underlined" | "strikethrough" | "obfuscated" | "interpret"
            | "plain" | "hat" => match value.as_i64() {
                Some(v) => Tag::from(v != 0),
                None => return Err(bad()),
            },
            "shadow_color" => match value {
                Tag::List(l) => {
                    let parts: Vec<f64> = l.iter().filter_map(Tag::as_f64).collect();
                    let &[r, g, b, a] = &parts[..] else {
                        return Err(bad());
                    };
                    let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).floor() as u32;
                    Tag::Int((byte(a) << 24 | byte(r) << 16 | byte(g) << 8 | byte(b)) as i32)
                }
                v => Tag::Int(v.as_i64().ok_or_else(bad)? as i32),
            },
            "score" => {
                let s = value.as_compound().ok_or_else(bad)?;
                let (Some(_), Some(_)) = (s.str("name"), s.str("objective")) else {
                    return Err(bad());
                };
                value.clone()
            }
            "player" => tidy_profile(value).ok_or_else(bad)?,
            "click_event" => {
                Tag::Compound(value.as_compound().and_then(click_event).ok_or_else(bad)?)
            }
            "hover_event" => Tag::Compound(tidy_hover(value, depth)?),
            // `type`, `source` and `object` follow from the rest, and a wrong one would throw
            // the reader out. What the game does not know nobody has to see.
            _ => continue,
        };
        out.insert(key, value);
    }
    Ok(out)
}

/// The profile of the player a component shows the face of, in the format of the
/// `profile` item component; clients refuse others by leaving.
fn tidy_profile(tag: &Tag) -> Option<Tag> {
    let is_name = |n: &str| n.len() <= 16 && n.bytes().all(|b| (0x21..0x7f).contains(&b));
    let c = match tag {
        Tag::String(name) => return is_name(name).then(|| tag.clone()),
        tag => tag.as_compound()?,
    };
    let mut out = Compound::new();
    for (key, value) in c.iter() {
        let value = match key {
            "name" => Tag::from(value.as_str().filter(|n| is_name(n))?),
            "id" => match value {
                Tag::IntArray(a) if a.len() == 4 => value.clone(),
                _ => return None,
            },
            "texture" | "cape" | "elytra" => Tag::from(value.as_str().and_then(snbt::full_id)?),
            "model" => Tag::from(value.as_str().filter(|m| matches!(*m, "wide" | "slim"))?),
            "properties" => {
                let all = value.as_list().filter(|l| l.len() <= 16)?;
                let one = |p: &Tag| -> Option<Tag> {
                    let p = p.as_compound()?;
                    let text = |key: &str, most: usize| p.str(key).filter(|t| t.len() <= most);
                    let mut out = Compound::new()
                        .with("name", text("name", 64)?)
                        .with("value", text("value", 32_767)?);
                    if p.get("signature").is_some() {
                        out.insert("signature", text("signature", 1024)?);
                    }
                    Some(out.into())
                };
                Tag::List(all.iter().map(one).collect::<Option<_>>()?)
            }
            _ => continue,
        };
        out.insert(key, value);
    }
    Some(out.into())
}

fn tidy_all(list: &[Tag], depth: usize) -> Result<Vec<Tag>, String> {
    list.iter().map(|t| tidy(t, depth + 1)).collect()
}

/// A colour's name or `#RRGGBB`.
pub fn is_color(name: &str) -> bool {
    COLORS.contains(&name)
        || name
            .strip_prefix('#')
            .is_some_and(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A click event with everything its action needs; the client refuses others by leaving.
pub fn click_event(c: &Compound) -> Option<Compound> {
    let action = c.str("action")?;
    let out = Compound::new().with("action", action);
    Some(match action {
        "open_url" => {
            let url = c.str("url")?;
            let web = ["http://", "https://"]
                .iter()
                .any(|p| url.to_ascii_lowercase().starts_with(p) && url.len() > p.len());
            let plain = url.is_ascii()
                && !url.contains([' ', '"', '<', '>', '\\', '^', '`', '{', '|', '}']);
            if !web || !plain || url.bytes().any(|b| b < 0x21) {
                return None;
            }
            out.with("url", url)
        }
        "run_command" | "suggest_command" => out.with("command", c.str("command")?),
        "change_page" => out.with("page", c.int("page").filter(|&p| p > 0)? as i32),
        "copy_to_clipboard" => out.with("value", c.str("value")?),
        "show_dialog" => match c.get("dialog")? {
            Tag::String(name) => {
                let name = snbt::full_id(name)?;
                crate::dialogs::id_of(&name)?;
                out.with("dialog", name)
            }
            whole => out.with("dialog", crate::dialogs::checked(whole)?),
        },
        "custom" => {
            let out = out.with("id", snbt::full_id(c.str("id")?)?);
            match c.get("payload") {
                Some(p) => out.with("payload", p.clone()),
                None => out,
            }
        }
        // `open_file` is for the client's own messages.
        _ => return None,
    })
}

fn tidy_hover(tag: &Tag, depth: usize) -> Result<Compound, String> {
    let bad = || format!("Invalid hover event: {}", snbt::write(tag));
    let c = tag.as_compound().ok_or_else(bad)?;
    let action = c.str("action").ok_or_else(bad)?;
    let out = Compound::new().with("action", action);
    Ok(match action {
        "show_text" => out.with("value", tidy(c.get("value").ok_or_else(bad)?, depth + 1)?),
        "show_item" => {
            let id = c.str("id").and_then(snbt::full_id).ok_or_else(bad)?;
            levitas_registry::ItemInfo::id_of(&id).ok_or_else(bad)?;
            let count = c.int("count").unwrap_or(1);
            if !(1..=99).contains(&count) {
                return Err(bad());
            }
            // Components of the item are left out: a wrong one would throw the reader out.
            out.with("id", id).with("count", count as i32)
        }
        "show_entity" => {
            let id = c.str("id").and_then(snbt::full_id).ok_or_else(bad)?;
            if !id.starts_with("minecraft:") {
                return Err(bad());
            }
            let uuid = match c.get("uuid") {
                Some(Tag::String(s)) => snbt::parse_uuid(s).map(snbt::uuid_ints),
                Some(Tag::IntArray(a)) if a.len() == 4 => Some(a.clone()),
                Some(Tag::List(l)) if l.len() == 4 => {
                    l.iter().map(|t| t.as_i64().map(|v| v as i32)).collect()
                }
                _ => None,
            };
            let out = out.with("id", id).with("uuid", uuid.ok_or_else(bad)?);
            match c.get("name") {
                Some(name) => out.with("name", tidy(name, depth + 1)?),
                None => out,
            }
        }
        _ => return Err(bad()),
    })
}

/// SNBT as `/data get` and `nbt` components show it: coloured, unless `plain_one`.
pub fn pretty(tag: &Tag, plain_one: bool) -> Text {
    let mut parts = Vec::new();
    pretty_to(tag, plain_one, &mut parts, 0);
    Text::joined(parts)
}

fn pretty_to(tag: &Tag, plain: bool, out: &mut Vec<Text>, depth: usize) {
    /// Longer or deeper values are cut short, as they only fill the chat.
    const MOST: usize = 2_000;
    if out.len() > MOST || depth > 64 {
        out.push("<...>".into());
        return;
    }
    let colored = |text: String, color: &str| {
        let t = Text::from(text);
        if plain {
            t
        } else {
            t.with("color", color)
        }
    };
    if let Some((digits, suffix)) = snbt::number_parts(tag) {
        out.push(colored(digits, "gold"));
        if !suffix.is_empty() {
            out.push(colored(suffix.to_owned(), "red"));
        }
        return;
    }
    let mut array = |kind: &str, values: Vec<String>, suffix: &str| {
        out.push("[".into());
        out.push(colored(kind.to_owned(), "red"));
        out.push(";".into());
        for (i, v) in values.into_iter().take(MOST).enumerate() {
            out.push(if i == 0 { " " } else { ", " }.into());
            out.push(colored(v, "gold"));
            if !suffix.is_empty() {
                out.push(colored(suffix.to_owned(), "red"));
            }
        }
        out.push("]".into());
    };
    match tag {
        Tag::String(s) => {
            let quoted = snbt::quote(s);
            let mark = &quoted[..1];
            out.push(mark.into());
            out.push(colored(quoted[1..quoted.len() - 1].to_owned(), "green"));
            out.push(mark.into());
        }
        Tag::ByteArray(a) => array("B", a.iter().map(ToString::to_string).collect(), "B"),
        Tag::IntArray(a) => array("I", a.iter().map(ToString::to_string).collect(), ""),
        Tag::LongArray(a) => array("L", a.iter().map(ToString::to_string).collect(), "L"),
        Tag::List(l) => {
            out.push("[".into());
            for (i, t) in l.iter().enumerate() {
                if i > 0 {
                    out.push(", ".into());
                }
                if out.len() > MOST {
                    out.push("<...>".into());
                    break;
                }
                pretty_to(t, plain, out, depth + 1);
            }
            out.push("]".into());
        }
        Tag::Compound(c) => {
            out.push("{".into());
            for (i, (k, t)) in c.iter().enumerate() {
                if i > 0 {
                    out.push(", ".into());
                }
                if out.len() > MOST {
                    out.push("<...>".into());
                    break;
                }
                out.push(colored(snbt::key(k), "aqua"));
                out.push(": ".into());
                pretty_to(t, plain, out, depth + 1);
            }
            out.push("}".into());
        }
        _ => {}
    }
}

/// The translation keys of what the game itself puts on the screen.
const PHRASES: [(&str, &str); 47] = [
    ("Crafting", "container.crafting"),
    ("Crafter", "container.crafter"),
    ("Enchant", "container.enchant"),
    ("Repair & Name", "container.repair"),
    ("Repair & Disenchant", "container.grindstone_title"),
    ("Stonecutter", "container.stonecutter"),
    ("Upgrade Gear", "container.upgrade"),
    ("Cartography Table", "container.cartography_table"),
    ("Beacon", "container.beacon"),
    ("Loom", "container.loom"),
    ("Brewing Stand", "container.brewing"),
    ("Large Chest", "container.chestDouble"),
    ("Chest", "container.chest"),
    ("Shulker Box", "container.shulkerBox"),
    ("Barrel", "container.barrel"),
    ("Item Hopper", "container.hopper"),
    ("Dropper", "container.dropper"),
    ("Dispenser", "container.dispenser"),
    ("Furnace", "container.furnace"),
    ("Smoker", "container.smoker"),
    ("Blast Furnace", "container.blast_furnace"),
    ("Lectern", "container.lectern"),
    ("Minecart with Hopper", "entity.minecraft.hopper_minecart"),
    ("Minecart with Chest", "entity.minecraft.chest_minecart"),
    ("Wandering Trader", "entity.minecraft.wandering_trader"),
    ("Villager", "entity.minecraft.villager"),
    ("Armorer", "entity.minecraft.villager.armorer"),
    ("Butcher", "entity.minecraft.villager.butcher"),
    ("Cartographer", "entity.minecraft.villager.cartographer"),
    ("Cleric", "entity.minecraft.villager.cleric"),
    ("Farmer", "entity.minecraft.villager.farmer"),
    ("Fisherman", "entity.minecraft.villager.fisherman"),
    ("Fletcher", "entity.minecraft.villager.fletcher"),
    ("Leatherworker", "entity.minecraft.villager.leatherworker"),
    ("Librarian", "entity.minecraft.villager.librarian"),
    ("Mason", "entity.minecraft.villager.mason"),
    ("Shepherd", "entity.minecraft.villager.shepherd"),
    ("Toolsmith", "entity.minecraft.villager.toolsmith"),
    ("Weaponsmith", "entity.minecraft.villager.weaponsmith"),
    ("Wither", "entity.minecraft.wither"),
    ("Ender Dragon", "entity.minecraft.ender_dragon"),
    ("Raid", "event.minecraft.raid"),
    ("Respawn point set", "block.minecraft.set_spawn"),
    (
        "You can sleep only at night or during thunderstorms",
        "block.minecraft.bed.no_sleep",
    ),
    (
        "You may not rest now; there are monsters nearby",
        "block.minecraft.bed.not_safe",
    ),
    ("This bed is occupied", "block.minecraft.bed.occupied"),
    (
        "This bed is too far away",
        "block.minecraft.bed.too_far_away",
    ),
];

/// A phrase of the game as clients show it in their language; anything else as it is.
pub fn phrase(english: &str) -> Text {
    if let Some((_, key)) = PHRASES.iter().find(|(e, _)| *e == english) {
        return Text::tr(key, english, Vec::new());
    }
    let Some(how) = english.strip_prefix("Raid - ") else {
        return english.into();
    };
    let more = match (how, how.strip_prefix("Raiders remaining: ")) {
        (_, Some(n)) => Text::tr(
            "event.minecraft.raid.raiders_remaining",
            "Raiders Remaining: %s",
            vec![n.into()],
        ),
        ("Victory", _) => Text::tr("event.minecraft.raid.victory", how, Vec::new()),
        _ => Text::tr("event.minecraft.raid.defeat", how, Vec::new()),
    };
    Text::joined(vec![phrase("Raid"), " - ".into(), more])
}

pub trait WriteText {
    fn component(self, text: &Text) -> Self;
    fn optional_component(self, text: Option<&Text>) -> Self;
}

impl WriteText for Writer {
    fn component(self, text: &Text) -> Self {
        self.bytes(&levitas_nbt::to_network(&text.0))
    }

    fn optional_component(self, text: Option<&Text>) -> Self {
        match text {
            Some(t) => self.bool(true).component(t),
            None => self.bool(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(snbt: &str) -> Result<Text, String> {
        Text::from_tag(&snbt::parse(snbt).unwrap())
    }

    #[test]
    fn components_are_read_checked_and_shown_in_english() {
        let t = read(r##"[{"text":"A","color":"#12ab34",bold:true},"B",{translate:"x.y",fallback:"%2$s-%s%%",with:["1","2"]}]"##).unwrap();
        assert_eq!(t.plain(), "AB2-1%");
        assert_eq!(read("['x']").unwrap(), Text::from("x"));
        assert!(read("{type:'object',sprite:'block/stone'}").is_ok());
        for bad in [
            "{}",
            "[]",
            "1",
            "{text:1}",
            "{text:a,color:pink}",
            "{text:a,extra:[]}",
            "{text:a,click_event:{action:open_file,path:'/x'}}",
            "{text:a,click_event:{action:open_url,url:'javascript:1'}}",
            "{text:a,click_event:{action:change_page,page:0}}",
            "{text:a,hover_event:{action:show_item,id:'nope'}}",
            "{score:{name:x}}",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
        let deep = format!("{}'x'{}", "[".repeat(300), "]".repeat(300));
        assert!(read(&deep).is_err());
    }

    #[test]
    fn values_are_shown_as_colored_snbt() {
        let tag = snbt::parse("{a:1b,b:['x'],c:[L;1L]}").unwrap();
        assert_eq!(
            pretty(&tag, false).plain(),
            r#"{a: 1b, b: ["x"], c: [L; 1L]}"#
        );
        assert!(read("{selector:'@a'}").unwrap().needs_filling());
        assert!(!read("a").unwrap().needs_filling());
    }
}
