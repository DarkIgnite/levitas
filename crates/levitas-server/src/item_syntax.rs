//! Items as commands write them, after the Minecraft Wiki's "Argument types" and
//! "SNBT format" pages: `diamond_sword[damage=3,!attribute_modifiers]` for a stack, and
//! `#swords[damage~{durability:{min:3}}|!damage]` for a test of stacks.
//!
//! [`item_stack`] and [`item_predicate`] read one argument from the start of a command's
//! rest and say how much of it they used; errors carry where in the text they are. The
//! values are read by the SNBT reader of the commands ([`crate::snbt`]).

use levitas_nbt::{Compound, Tag};
use levitas_registry::ItemInfo;

use crate::components;
use crate::inventory::Stack;
use crate::snbt::{Cursor, Fail, Parsed};

/// An item with components, as `item_stack` arguments give it: a stack but for its size.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemInput {
    pub item: i32,
    /// The components set (`minecraft:damage`) and removed (`!minecraft:damage`), as they
    /// are saved.
    pub components: Compound,
}

impl ItemInput {
    /// A stack of `count` of it; of air there is none.
    pub fn stack(&self, count: i32) -> Stack {
        if self.item == 0 {
            return Stack::EMPTY;
        }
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
    let mut p = Parser(Cursor::new(text));
    let item = p.item()?;
    let mut components = Compound::new();
    if p.eat('[') {
        p.space();
        while !p.eat(']') {
            let start = p.0.at;
            let removed = p.eat('!');
            p.space();
            let name = p.component_name()?;
            let key = if removed {
                format!("!{name}")
            } else {
                name.clone()
            };
            if components.get(&name).is_some() || components.get(&format!("!{name}")).is_some() {
                return Err(Fail::new(
                    "arguments.item.component.repeated",
                    "Item component '%s' was repeated, but only one value can be specified",
                    vec![name.into()],
                )
                .at(start));
            }
            if removed {
                components.insert(key, Compound::new());
            } else {
                p.space();
                p.0.expect('=')?;
                p.space();
                let from = p.0.at;
                let value = p.value()?;
                if !components::valid(&name, &value) {
                    return Err(malformed(&name, from));
                }
                components.insert(key, value);
            }
            p.space();
            if !p.eat(',') && p.peek() != Some(']') {
                p.0.expect(']')?;
            }
            p.space();
        }
    }
    Ok((ItemInput { item, components }, p.0.at))
}

/// Reads an item test from the start of `text`; returns it and the length of what it
/// took.
pub fn item_predicate(text: &str) -> Parsed<(ItemPredicate, usize)> {
    let mut p = Parser(Cursor::new(text));
    let start = p.0.at;
    let kind = if p.eat('*') {
        Kind::Any
    } else if p.eat('#') {
        let tag = p.0.id()?;
        let known = levitas_registry::TagRegistry::get("minecraft:item")
            .is_some_and(|r| r.tags.iter().any(|(name, _)| *name == tag));
        if !known {
            return Err(Fail::new(
                "arguments.item.tag.unknown",
                "Unknown item tag '%s'",
                vec![tag.into()],
            )
            .at(start));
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
                p.0.expect(']')?;
            }
            p.space();
        }
    }
    Ok((ItemPredicate { kind, tests }, p.0.at))
}

/// A text being read, by the reader all command arguments use.
struct Parser<'a>(Cursor<'a>);

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.0.peek()
    }

    fn eat(&mut self, c: char) -> bool {
        let found = self.0.peek() == Some(c);
        if found {
            self.0.next();
        }
        found
    }

    fn space(&mut self) {
        self.0.skip_space();
    }

    fn value(&mut self) -> Parsed<Tag> {
        self.0.tag()
    }

    fn item(&mut self) -> Parsed<i32> {
        let start = self.0.at;
        let name = self.0.id()?;
        ItemInfo::id_of(&name).ok_or_else(|| {
            Fail::new(
                "argument.item.id.invalid",
                "Unknown item '%s'",
                vec![name.into()],
            )
            .at(start)
        })
    }

    /// The name of a component or predicate, whether there is one or not.
    fn name(&mut self) -> Parsed<String> {
        if !self
            .peek()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            return Err(self.0.fail(
                "arguments.item.component.expected",
                "Expected item component",
                Vec::new(),
            ));
        }
        self.0.id()
    }

    fn component_name(&mut self) -> Parsed<String> {
        let start = self.0.at;
        let name = self.name()?;
        if components::id_of(&name).is_none() {
            return Err(unknown_component(name, start));
        }
        Ok(name)
    }

    /// One test of an item predicate: `name`, `name=value` or `name~value`.
    fn test(&mut self) -> Parsed<Test> {
        let negated = self.eat('!');
        self.space();
        let start = self.0.at;
        let name = self.name()?;
        self.space();
        let count = name == "minecraft:count";
        let component = components::id_of(&name).is_some();
        let check = if self.eat('=') {
            self.space();
            let from = self.0.at;
            let value = self.value()?;
            if count {
                if value.as_i64().is_none() {
                    return Err(malformed(&name, from));
                }
                Check::Count(value)
            } else if !component {
                return Err(unknown_component(name, start));
            } else if !components::valid(&name, &value) {
                return Err(malformed(&name, from));
            } else {
                Check::Equals(name, value)
            }
        } else if self.eat('~') {
            self.space();
            let value = self.value()?;
            if count {
                Check::Count(value)
            } else if component || crate::predicates::KINDS.contains(&name.as_str()) {
                Check::Matches(name, value)
            } else {
                return Err(Fail::new(
                    "arguments.item.predicate.unknown",
                    "Unknown item predicate '%s'",
                    vec![name.into()],
                )
                .at(start));
            }
        } else if count {
            Check::Always
        } else if component {
            Check::Has(name)
        } else {
            return Err(unknown_component(name, start));
        };
        Ok(Test { negated, check })
    }
}

fn unknown_component(name: String, at: usize) -> Fail {
    Fail::new(
        "arguments.item.component.unknown",
        "Unknown item component '%s'",
        vec![name.into()],
    )
    .at(at)
}

fn malformed(name: &str, at: usize) -> Fail {
    Fail::new(
        "arguments.item.component.malformed",
        "Malformed '%s' component",
        vec![name.into()],
    )
    .at(at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snbt::parse;

    #[test]
    fn snbt_values() {
        let t = |s: &str| parse(s).unwrap();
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
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse(&"[".repeat(5000)).is_err());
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
            let said = e.text.plain();
            assert!(said.contains(message), "{text}: {said}");
            assert_eq!(e.at, Some(at), "{text}: {said}");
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
