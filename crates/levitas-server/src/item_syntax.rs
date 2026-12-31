//! Items as commands write them, after the Minecraft Wiki's "Argument types" and
//! "SNBT format" pages: `diamond_sword[damage=3,!attribute_modifiers]` for a stack, and
//! `#swords[damage~{durability:{min:3}}|!damage]` for a test of stacks.
//!
//! The public entry points are [`item_stack`], [`item_predicate`] and [`parse_snbt`].
//! The first two read one argument from the start of a command's rest and say how much
//! of it they used; errors carry where in the text they are.

use std::fmt;

use levitas_nbt::{Compound, Tag};
use levitas_registry::ItemInfo;

use crate::components::{self, full_id};
use crate::inventory::Stack;

/// What is wrong with an argument, and where (in bytes from its start).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub message: String,
    pub at: usize,
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at position {}", self.message, self.at)
    }
}

type Parsed<T> = Result<T, SyntaxError>;

/// An item with components, as `item_stack` arguments give it: a stack but for its size.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemInput {
    pub item: i32,
    /// The components set (`minecraft:damage`) and removed (`!minecraft:damage`), as they
    /// are saved.
    pub components: Compound,
}

impl ItemInput {
    /// A stack of `count` of it.
    pub fn stack(&self, count: i32) -> Stack {
        let mut nbt = Compound::new()
            .with("id", ItemInfo::get(self.item).map_or("", |i| i.name))
            .with("count", count);
        if !self.components.is_empty() {
            nbt.insert("components", self.components.clone());
        }
        Stack::from_nbt(&nbt).with_count(count)
    }
}

/// A test of item stacks, as `item_predicate` arguments give it.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemPredicate {
    kind: Kind,
    /// All of these must pass, each by any one of its alternatives.
    tests: Vec<Vec<Test>>,
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Any,
    Item(i32),
    Tag(String),
}

#[derive(Debug, Clone, PartialEq)]
struct Test {
    negated: bool,
    check: Check,
}

#[derive(Debug, Clone, PartialEq)]
enum Check {
    Always,
    Count(Tag),
    Has(String),
    Equals(String, Tag),
    Matches(String, Tag),
}

impl ItemPredicate {
    /// Whether `stack` passes. An empty slot never does.
    pub fn matches(&self, stack: &Stack) -> bool {
        if stack.is_empty() {
            return false;
        }
        let kind = match &self.kind {
            Kind::Any => true,
            Kind::Item(item) => stack.item == *item,
            Kind::Tag(tag) => ItemInfo::get(stack.item)
                .is_some_and(|i| levitas_registry::item_has_tag(i.name, tag)),
        };
        kind && self
            .tests
            .iter()
            .all(|any| any.iter().any(|t| t.check.passes(stack) != t.negated))
    }
}

impl Check {
    fn passes(&self, stack: &Stack) -> bool {
        match self {
            Check::Always => true,
            Check::Count(range) => crate::predicates::range(range, f64::from(stack.count)),
            Check::Has(name) => stack.component(name).is_some(),
            Check::Equals(name, value) => stack
                .component(name)
                .is_some_and(|has| crate::predicates::is_value(name, &has, value)),
            Check::Matches(name, predicate) => crate::predicates::component(name, predicate, stack),
        }
    }
}

/// Reads an item with components from the start of `text`; returns it and the length of
/// what it took.
pub fn item_stack(text: &str) -> Parsed<(ItemInput, usize)> {
    let mut p = Parser { text, at: 0 };
    let item = p.item()?;
    let mut components = Compound::new();
    if p.eat('[') {
        p.space();
        while !p.eat(']') {
            let start = p.at;
            let removed = p.eat('!');
            p.space();
            let name = p.component_name()?;
            let key = if removed {
                format!("!{name}")
            } else {
                name.clone()
            };
            if components.get(&name).is_some() || components.get(&format!("!{name}")).is_some() {
                return Err(p.error_at(start, format!("Item component '{name}' was repeated")));
            }
            if removed {
                components.insert(key, Compound::new());
            } else {
                p.space();
                p.expect('=')?;
                p.space();
                let from = p.at;
                let value = p.value(0)?;
                if !components::valid(&name, &value) {
                    return Err(p.error_at(from, format!("Malformed '{name}' component")));
                }
                components.insert(key, value);
            }
            p.space();
            if !p.eat(',') && p.peek() != Some(']') {
                return Err(p.error("Expected ']'"));
            }
            p.space();
        }
    }
    Ok((ItemInput { item, components }, p.at))
}

/// Reads an item test from the start of `text`; returns it and the length of what it
/// took.
pub fn item_predicate(text: &str) -> Parsed<(ItemPredicate, usize)> {
    let mut p = Parser { text, at: 0 };
    let kind = if p.eat('*') {
        Kind::Any
    } else if p.eat('#') {
        let start = p.at;
        let tag = full_id(p.id());
        let known = levitas_registry::TagRegistry::get("minecraft:item")
            .is_some_and(|r| r.tags.iter().any(|(name, _)| *name == tag));
        if !known {
            return Err(p.error_at(start, format!("Unknown item tag '{tag}'")));
        }
        Kind::Tag(tag)
    } else {
        Kind::Item(p.item()?)
    };
    let mut tests = Vec::new();
    if p.eat('[') {
        p.space();
        while !p.eat(']') {
            let mut any = vec![p.test()?];
            p.space();
            while p.eat('|') {
                p.space();
                any.push(p.test()?);
                p.space();
            }
            tests.push(any);
            if !p.eat(',') && p.peek() != Some(']') {
                return Err(p.error("Expected ']'"));
            }
            p.space();
        }
    }
    Ok((ItemPredicate { kind, tests }, p.at))
}

/// Reads a whole text as one SNBT value.
pub fn parse_snbt(text: &str) -> Parsed<Tag> {
    let mut p = Parser { text, at: 0 };
    p.space();
    let value = p.value(0)?;
    p.space();
    if p.at < text.len() {
        return Err(p.error("Unexpected trailing data"));
    }
    Ok(value)
}

/// How deep SNBT may nest, as NBT itself may.
const MAX_DEPTH: usize = 512;

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        let found = self.peek() == Some(c);
        if found {
            self.at += c.len_utf8();
        }
        found
    }

    fn space(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.next();
        }
    }

    fn expect(&mut self, c: char) -> Parsed<()> {
        if self.eat(c) {
            Ok(())
        } else {
            Err(self.error(format!("Expected '{c}'")))
        }
    }

    fn error(&self, message: impl Into<String>) -> SyntaxError {
        self.error_at(self.at, message)
    }

    fn error_at(&self, at: usize, message: impl Into<String>) -> SyntaxError {
        SyntaxError {
            message: message.into(),
            at,
        }
    }

    fn take_while(&mut self, ok: impl Fn(char) -> bool) -> &'a str {
        let start = self.at;
        while self.peek().is_some_and(&ok) {
            self.next();
        }
        &self.text[start..self.at]
    }

    fn id(&mut self) -> &'a str {
        self.take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-.:/".contains(c))
    }

    fn item(&mut self) -> Parsed<i32> {
        let start = self.at;
        let name = full_id(self.id());
        ItemInfo::id_of(&name)
            .filter(|&i| i != 0)
            .ok_or_else(|| self.error_at(start, format!("Unknown item '{name}'")))
    }

    fn component_name(&mut self) -> Parsed<String> {
        let start = self.at;
        let id = self.id();
        if id.is_empty() {
            return Err(self.error_at(start, "Expected an item component"));
        }
        let name = full_id(id);
        if components::id_of(&name).is_none() {
            return Err(self.error_at(start, format!("Unknown item component '{name}'")));
        }
        Ok(name)
    }

    /// One test of an item predicate: `name`, `name=value` or `name~value`.
    fn test(&mut self) -> Parsed<Test> {
        let negated = self.eat('!');
        self.space();
        let start = self.at;
        let id = self.id();
        if id.is_empty() {
            return Err(self.error_at(start, "Expected an item component or predicate"));
        }
        let name = full_id(id);
        self.space();
        let count = name == "minecraft:count";
        let component = components::id_of(&name).is_some();
        let check = if self.eat('=') {
            self.space();
            let from = self.at;
            let value = self.value(0)?;
            if count {
                value
                    .as_i64()
                    .ok_or_else(|| self.error_at(from, "Expected an integer"))?;
                Check::Count(value)
            } else if !component {
                return Err(self.error_at(start, format!("Unknown item component '{name}'")));
            } else if !components::valid(&name, &value) {
                return Err(self.error_at(from, format!("Malformed '{name}' component")));
            } else {
                Check::Equals(name, value)
            }
        } else if self.eat('~') {
            self.space();
            let value = self.value(0)?;
            if count {
                Check::Count(value)
            } else if component || crate::predicates::KINDS.contains(&name.as_str()) {
                Check::Matches(name, value)
            } else {
                return Err(self.error_at(start, format!("Unknown item predicate '{name}'")));
            }
        } else if count {
            Check::Always
        } else if component {
            Check::Has(name)
        } else {
            return Err(self.error_at(start, format!("Unknown item component '{name}'")));
        };
        Ok(Test { negated, check })
    }

    fn value(&mut self, depth: usize) -> Parsed<Tag> {
        if depth >= MAX_DEPTH {
            return Err(self.error("Nested too deep"));
        }
        match self.peek() {
            None => Err(self.error("Expected a value")),
            Some('{') => self.compound(depth).map(Tag::Compound),
            Some('[') => self.list(depth),
            Some(c @ ('"' | '\'')) => self.quoted(c).map(Tag::String),
            Some(_) => self.bare(),
        }
    }

    fn compound(&mut self, depth: usize) -> Parsed<Compound> {
        self.expect('{')?;
        let mut c = Compound::new();
        self.space();
        while !self.eat('}') {
            let start = self.at;
            let key = match self.peek() {
                Some(q @ ('"' | '\'')) => self.quoted(q)?,
                _ => self.take_while(is_bare).to_owned(),
            };
            if self.at == start {
                return Err(self.error("Expected a key"));
            }
            self.space();
            self.expect(':')?;
            self.space();
            let value = self.value(depth + 1)?;
            c.insert(key, value);
            self.space();
            if !self.eat(',') && self.peek() != Some('}') {
                return Err(self.error("Expected '}'"));
            }
            self.space();
        }
        Ok(c)
    }

    fn list(&mut self, depth: usize) -> Parsed<Tag> {
        self.expect('[')?;
        let rest = &self.text[self.at..];
        let array = ['B', 'I', 'L']
            .into_iter()
            .find(|&k| rest.starts_with(k) && rest[1..].trim_start().starts_with(';'));
        if array.is_some() {
            self.next();
            self.space();
            self.expect(';')?;
        }
        self.space();
        let mut items = Vec::new();
        while !self.eat(']') {
            let from = self.at;
            let value = self.value(depth + 1)?;
            if array.is_some() && value.as_i64().is_none() {
                return Err(self.error_at(from, "Expected an integer"));
            }
            items.push(value);
            self.space();
            if !self.eat(',') && self.peek() != Some(']') {
                return Err(self.error("Expected ']'"));
            }
            self.space();
        }
        let ints = |items: &[Tag]| -> Vec<i64> { items.iter().filter_map(Tag::as_i64).collect() };
        Ok(match array {
            Some('B') => Tag::ByteArray(ints(&items).into_iter().map(|v| v as i8).collect()),
            Some('I') => Tag::IntArray(ints(&items).into_iter().map(|v| v as i32).collect()),
            Some(_) => Tag::LongArray(ints(&items)),
            None => uniform(items),
        })
    }

    fn quoted(&mut self, quote: char) -> Parsed<String> {
        self.expect(quote)?;
        let mut out = String::new();
        loop {
            let at = self.at;
            match self.next() {
                None => return Err(self.error("Unclosed quoted string")),
                Some(c) if c == quote => return Ok(out),
                Some('\\') => {
                    let c = self
                        .next()
                        .ok_or_else(|| self.error("Unclosed quoted string"))?;
                    out.push(match c {
                        '\\' | '"' | '\'' => c,
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        's' => ' ',
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        'x' => self.escape(at, 2)?,
                        'u' => self.escape(at, 4)?,
                        'U' => self.escape(at, 8)?,
                        _ => return Err(self.error_at(at, "Invalid escape sequence")),
                    });
                }
                Some(c) => out.push(c),
            }
        }
    }

    /// A character by its code, in `digits` hexadecimal digits.
    fn escape(&mut self, at: usize, digits: usize) -> Parsed<char> {
        self.text
            .get(self.at..self.at + digits)
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .and_then(char::from_u32)
            .inspect(|_| self.at += digits)
            .ok_or_else(|| self.error_at(at, "Invalid escape sequence"))
    }

    /// An unquoted value: a number, a boolean, one of the two operations, or a string.
    fn bare(&mut self) -> Parsed<Tag> {
        let start = self.at;
        let word = self.take_while(is_bare);
        if word.is_empty() {
            return Err(self.error("Expected a value"));
        }
        if self.peek() == Some('(') {
            return self.operation(word, start);
        }
        if let Some(number) = number(word) {
            return Ok(number);
        }
        match word {
            "true" => return Ok(Tag::Byte(1)),
            "false" => return Ok(Tag::Byte(0)),
            _ => {}
        }
        // A bare string may not start as a number would.
        if word.starts_with(|c: char| c.is_ascii_digit() || "+-.".contains(c)) {
            return Err(self.error_at(start, format!("Invalid number '{word}'")));
        }
        Ok(Tag::String(word.to_owned()))
    }

    fn operation(&mut self, name: &str, start: usize) -> Parsed<Tag> {
        self.expect('(')?;
        self.space();
        let value = self.value(MAX_DEPTH - 1)?;
        self.space();
        self.expect(')')?;
        let result = match name {
            "bool" => value.as_f64().map(|v| Tag::from(v != 0.0)),
            "uuid" => value.as_str().and_then(uuid),
            _ => None,
        };
        result.ok_or_else(|| self.error_at(start, format!("No such operation: {name}")))
    }
}

/// The characters an unquoted key or value is made of.
fn is_bare(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_-.+".contains(c)
}

fn uuid(text: &str) -> Option<Tag> {
    let hex: String = text.chars().filter(|&c| c != '-').collect();
    let v = u128::from_str_radix(&hex, 16)
        .ok()
        .filter(|_| hex.len() == 32)?;
    Some(Tag::IntArray(
        [96, 64, 32, 0].map(|s| (v >> s) as u32 as i32).to_vec(),
    ))
}

/// NBT lists hold one type: numbers of several become the widest, anything else is
/// wrapped in compounds the way the game does.
fn uniform(items: Vec<Tag>) -> Tag {
    let kind = std::mem::discriminant::<Tag>;
    if items.windows(2).all(|w| kind(&w[0]) == kind(&w[1])) {
        return Tag::List(items);
    }
    Tag::List(
        items
            .into_iter()
            .map(|t| match t {
                Tag::Compound(c) => Tag::Compound(c),
                other => Tag::Compound(Compound::new().with("", other)),
            })
            .collect(),
    )
}

/// A number: `12`, `0x1F`, `0b101`, `1_000`, `3b`, `200ub`, `1.5f`, `1e3`, ...
fn number(word: &str) -> Option<Tag> {
    let (sign, digits) = match word.as_bytes().first()? {
        b'-' => (-1, &word[1..]),
        b'+' => (1, &word[1..]),
        _ => (1, word),
    };
    if digits.starts_with('_') || !digits.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
        return None;
    }
    let clean: String = digits.chars().filter(|&c| c != '_').collect();
    let lower = clean.to_ascii_lowercase();
    let (radix, body) = match (lower.strip_prefix("0x"), lower.strip_prefix("0b")) {
        (Some(hex), _) => (16, hex),
        // `0b` alone is a zero byte.
        (_, Some(bin)) if bin.starts_with(['0', '1']) => (2, bin),
        _ => (10, lower.as_str()),
    };
    // An integer, perhaps with its type (and signedness) behind it.
    let integer = |body: &str, suffix: &str| -> Option<Tag> {
        let v = i128::from_str_radix(body, radix).ok()? * i128::from(sign);
        let unsigned = suffix.starts_with('u') || (radix != 10 && !suffix.starts_with('s'));
        let kind = suffix.trim_start_matches(['u', 's'].as_slice());
        let fits = |bits: u32| {
            let half = 1i128 << (bits - 1);
            (-half..half).contains(&v) || (unsigned && (0..half * 2).contains(&v))
        };
        Some(match (suffix, kind) {
            ("s", _) | (_, "s") if fits(16) => Tag::Short(v as i16),
            (_, "b") if fits(8) => Tag::Byte(v as i8),
            (_, "l") if fits(64) => Tag::Long(v as i64),
            (_, "i" | "") if suffix != "s" && fits(32) => Tag::Int(v as i32),
            _ => return None,
        })
    };
    if radix == 16 {
        // `b` is a digit there: only types behind `u` or `s`, and `l`, can follow.
        for suffix in [
            "ub", "sb", "us", "ss", "ui", "si", "ul", "sl", "l", "s", "i", "",
        ] {
            if let Some(tag) = body.strip_suffix(suffix).and_then(|b| integer(b, suffix)) {
                return Some(tag);
            }
        }
        return None;
    }
    for suffix in [
        "ub", "sb", "us", "ss", "ui", "si", "ul", "sl", "b", "s", "l", "i", "",
    ] {
        let Some(rest) = body.strip_suffix(suffix) else {
            continue;
        };
        if let Some(tag) = integer(rest, suffix) {
            return Some(tag);
        }
    }
    if radix != 10 {
        return None;
    }
    let decimal = |s: &str| {
        s.starts_with(|c: char| c.is_ascii_digit() || c == '.')
            .then(|| s.parse::<f64>().ok())
            .flatten()
            .filter(|v| v.is_finite())
            .map(|v| v * f64::from(sign))
    };
    if let Some(v) = lower.strip_suffix('f').and_then(decimal) {
        return Some(Tag::Float(v as f32));
    }
    if let Some(v) = lower.strip_suffix('d').and_then(decimal) {
        return Some(Tag::Double(v));
    }
    lower
        .contains(['.', 'e'])
        .then(|| decimal(&lower))
        .flatten()
        .map(Tag::Double)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snbt_values() {
        let t = |s: &str| parse_snbt(s).unwrap();
        assert_eq!(t("12"), Tag::Int(12));
        assert_eq!(t("-3b"), Tag::Byte(-3));
        assert_eq!(t("0b"), Tag::Byte(0));
        assert_eq!(t("200ub"), Tag::Byte(-56));
        assert_eq!(t("7s"), Tag::Short(7));
        assert_eq!(t("0xFF"), Tag::Int(255));
        assert_eq!(t("0b101"), Tag::Int(5));
        assert_eq!(t("1_000L"), Tag::Long(1000));
        assert_eq!(t("1.5f"), Tag::Float(1.5));
        assert_eq!(t(".5"), Tag::Double(0.5));
        assert_eq!(t("1e3"), Tag::Double(1000.0));
        assert_eq!(t("true"), Tag::Byte(1));
        assert_eq!(t("bool(3)"), Tag::Byte(1));
        assert_eq!(t("hello"), Tag::from("hello"));
        assert_eq!(t(r#""a\"b\u0041\n""#), Tag::from("a\"bA\n"));
        assert_eq!(t("[I; 1, 2]"), Tag::IntArray(vec![1, 2]));
        assert_eq!(t("[B;1b,true]"), Tag::ByteArray(vec![1, 1]));
        assert_eq!(
            t("uuid(\"00000001-0000-0002-0000-000300000004\")"),
            Tag::IntArray(vec![1, 2, 3, 4])
        );
        let c = t("{ a: {b:[1,2,]}, 'c d': \"x\" }");
        let c = c.as_compound().unwrap();
        assert_eq!(c.str("c d"), Some("x"));
        assert_eq!(c.compound("a").unwrap().list("b").unwrap().len(), 2);
        for bad in [
            "", "{", "{a}", "[1", "12abc", "\"x", "{a:1} x", "300b", "[I;x]", "\\",
        ] {
            assert!(parse_snbt(bad).is_err(), "{bad}");
        }
        assert!(parse_snbt(&"[".repeat(5000)).is_err());
    }

    #[test]
    fn items_with_components() {
        let text = "diamond_sword[damage=3, !minecraft:lore ,custom_name='Edge'] 2";
        let (input, used) = item_stack(text).unwrap();
        assert_eq!(&text[used..], " 2");
        let stack = input.stack(1);
        assert!(stack.is_named("minecraft:diamond_sword"));
        assert_eq!((stack.damage, stack.name), (3, Some("Edge")));
        assert_eq!(item_stack("minecraft:stone 64").unwrap().1, 15);
        let fails = |text: &str, message: &str, at: usize| {
            let e = item_stack(text).unwrap_err();
            assert!(e.message.contains(message), "{text}: {e}");
            assert_eq!(e.at, at, "{text}: {e}");
        };
        fails("nope", "Unknown item 'minecraft:nope'", 0);
        fails("stone[nope=1]", "Unknown item component", 6);
        fails("stone[damage=1,damage=2]", "repeated", 15);
        fails("stone[max_stack_size=100]", "Malformed", 21);
        fails("stone[damage 1]", "Expected '='", 13);
        fails("stone[damage=1", "Expected ']'", 14);
    }

    #[test]
    fn predicates_test_items() {
        let is = |predicate: &str, item: &str, count: i32| {
            let (p, used) = item_predicate(predicate).unwrap();
            assert_eq!(used, predicate.len());
            p.matches(&item_stack(item).unwrap().0.stack(count))
        };
        assert!(is("*", "stone", 1));
        assert!(is("stone", "stone", 1));
        assert!(!is("stone", "dirt", 1));
        assert!(is("#minecraft:swords", "diamond_sword", 1));
        assert!(is("*[damage]", "diamond_sword", 1));
        assert!(!is("*[damage]", "stone", 1));
        assert!(is("*[!damage]", "stone", 1));
        assert!(is("*[damage=3]", "diamond_sword[damage=3]", 1));
        assert!(is("*[damage~{durability:{min:3}}]", "diamond_sword", 1));
        assert!(!is(
            "*[damage~{durability:{min:3}}]",
            "diamond_sword[damage=1560]",
            1
        ));
        assert!(is("*[count~{max:2}]", "stone", 2));
        assert!(!is("*[count=1]", "stone", 2));
        assert!(is("*[!damage|damage=0, count=1]", "diamond_sword", 1));
        assert!(!is(
            "*[!damage|damage=0, count=1]",
            "diamond_sword[damage=2]",
            1
        ));
        // However the value is written.
        let potion = "potion[potion_contents='swiftness']";
        assert!(is("*[potion_contents={potion:'swiftness'}]", potion, 1));
        assert!(is("*[potion_contents='swiftness']", potion, 1));
        assert!(!is("*[potion_contents='healing']", potion, 1));
        assert!(item_predicate("*[nope]").is_err());
        assert!(item_predicate("#nope").is_err());
    }
}
