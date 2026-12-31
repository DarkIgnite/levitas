//! SNBT, the written form of NBT that commands take, following the Minecraft Wiki (NBT
//! format, section SNBT format), and the [`Cursor`] all command arguments are read with.
//!
//! JSON text is read by the same parser: quoted keys and strings, `true` and `false`
//! mean the same in both.

use levitas_nbt::{Compound, Tag};

use crate::text::Text;

/// Nesting deeper than this is refused, as in binary NBT.
const MAX_DEPTH: usize = 512;

/// Something wrong with a command, and where in its text.
#[derive(Debug, Clone, PartialEq)]
pub struct Fail {
    pub text: Text,
    /// The byte the error is at; `None` for commands that were understood but failed.
    pub at: Option<usize>,
}

impl Fail {
    /// `english` is said where the translation is not known, with `%s` for each of `with`.
    pub fn new(key: &str, english: &str, with: Vec<Text>) -> Fail {
        Fail {
            text: Text::tr(key, english, with),
            at: None,
        }
    }

    pub fn at(mut self, at: usize) -> Fail {
        self.at = self.at.or(Some(at));
        self
    }
}

pub type Parsed<T> = Result<T, Fail>;

/// A place in a text being read, always between two characters.
#[derive(Debug, Clone, Copy)]
pub struct Cursor<'a> {
    pub text: &'a str,
    pub at: usize,
}

/// Characters words need no quotes for.
pub fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+')
}

fn is_id_char(c: char) -> bool {
    c.is_ascii_digit() || c.is_ascii_lowercase() || matches!(c, '_' | '-' | '.' | '/' | ':')
}

impl<'a> Cursor<'a> {
    pub fn new(text: &'a str) -> Self {
        Cursor { text, at: 0 }
    }

    pub fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    pub fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    pub fn is_done(&self) -> bool {
        self.at >= self.text.len()
    }

    pub fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    /// Goes past `word` if it is what comes next.
    pub fn eat(&mut self, word: &str) -> bool {
        let found = self.rest().starts_with(word);
        if found {
            self.at += word.len();
        }
        found
    }

    pub fn skip_space(&mut self) {
        self.take_while(char::is_whitespace);
    }

    pub fn take_while(&mut self, fits: impl Fn(char) -> bool) -> &'a str {
        let rest = self.rest();
        let end = rest.find(|c| !fits(c)).unwrap_or(rest.len());
        self.at += end;
        &rest[..end]
    }

    /// Everything up to the next space.
    pub fn until_space(&mut self) -> &'a str {
        self.take_while(|c| c != ' ')
    }

    pub fn fail(&self, key: &str, english: &str, with: Vec<Text>) -> Fail {
        Fail::new(key, english, with).at(self.at)
    }

    pub fn expect(&mut self, c: char) -> Parsed<()> {
        if self.peek() == Some(c) {
            self.next();
            return Ok(());
        }
        Err(self.fail(
            "parsing.expected",
            "Expected '%s'",
            vec![c.to_string().into()],
        ))
    }

    /// An unquoted word, which may be empty.
    pub fn word(&mut self) -> &'a str {
        self.take_while(is_word_char)
    }

    /// A word, or anything in quotes.
    pub fn string(&mut self) -> Parsed<String> {
        match self.peek() {
            Some(quote @ ('"' | '\'')) => {
                self.next();
                self.quoted(quote)
            }
            _ => Ok(self.word().to_owned()),
        }
    }

    fn quoted(&mut self, quote: char) -> Parsed<String> {
        let mut out = String::new();
        loop {
            let at = self.at;
            let Some(c) = self.next() else {
                return Err(self.fail(
                    "parsing.quote.expected.end",
                    "Unclosed quoted string",
                    Vec::new(),
                ));
            };
            match c {
                c if c == quote => return Ok(out),
                '\\' => {
                    let bad = |c: &Cursor| {
                        let what = c.text[at..].chars().nth(1).map(String::from);
                        c.fail(
                            "parsing.quote.escape",
                            "Invalid escape sequence '%s' in quoted string",
                            vec![what.unwrap_or_default().into()],
                        )
                    };
                    let escaped = self.next();
                    let mut hex = |digits: usize| {
                        let text = self.rest().get(..digits)?;
                        let code = text
                            .chars()
                            .all(|c| c.is_ascii_hexdigit())
                            .then(|| u32::from_str_radix(text, 16).ok())??;
                        self.at += digits;
                        Some(code)
                    };
                    let c = match escaped {
                        Some('n') => Some('\n'),
                        Some('t') => Some('\t'),
                        Some('r') => Some('\r'),
                        Some('b') => Some('\u{8}'),
                        Some('f') => Some('\u{c}'),
                        Some('s') => Some(' '),
                        Some(c @ ('\\' | '"' | '\'' | '/')) => Some(c),
                        Some('x') => hex(2).and_then(char::from_u32),
                        Some('U') => hex(8).and_then(char::from_u32),
                        Some('u') => match hex(4) {
                            // Two halves of a character outside the first 65536.
                            Some(high @ 0xD800..=0xDBFF) => {
                                let low = self.eat("\\u").then(|| {
                                    let text = self.rest().get(..4)?;
                                    let low = u32::from_str_radix(text, 16).ok()?;
                                    self.at += 4;
                                    (0xDC00..0xE000).contains(&low).then_some(low)
                                });
                                low.flatten().and_then(|low| {
                                    char::from_u32(
                                        0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00),
                                    )
                                })
                            }
                            code => code.and_then(char::from_u32),
                        },
                        _ => None,
                    };
                    out.push(c.ok_or_else(|| bad(self))?);
                }
                c => out.push(c),
            }
        }
    }

    /// An identifier with its namespace, `minecraft` where none is given.
    pub fn id(&mut self) -> Parsed<String> {
        let start = self.at;
        let id = self.take_while(is_id_char);
        full_id(id)
            .ok_or_else(|| Fail::new("argument.id.invalid", "Invalid ID", Vec::new()).at(start))
    }

    pub fn int(&mut self) -> Parsed<i32> {
        self.number("integer", "int")
    }

    pub fn double(&mut self) -> Parsed<f64> {
        let start = self.at;
        let v: f64 = self.number("double", "double")?;
        if !v.is_finite() {
            self.at = start;
        }
        Ok(v)
    }

    pub fn number<T: std::str::FromStr>(&mut self, long: &str, short: &str) -> Parsed<T> {
        let start = self.at;
        let digits = self.take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-'));
        if digits.is_empty() {
            return Err(self.fail(
                &format!("parsing.{short}.expected"),
                &format!("Expected {long}"),
                Vec::new(),
            ));
        }
        digits.parse().map_err(|_| {
            self.at = start;
            self.fail(
                &format!("parsing.{short}.invalid"),
                &format!("Invalid {long} '%s'"),
                vec![digits.into()],
            )
        })
    }

    pub fn bool(&mut self) -> Parsed<bool> {
        let start = self.at;
        let word = self.word();
        let known = match word {
            "true" => return Ok(true),
            "false" => return Ok(false),
            "" => Fail::new("parsing.bool.expected", "Expected boolean", Vec::new()),
            word => Fail::new(
                "parsing.bool.invalid",
                "Invalid boolean, expected 'true' or 'false' but found '%s'",
                vec![word.into()],
            ),
        };
        self.at = start;
        Err(known.at(start))
    }

    /// Any SNBT value.
    pub fn tag(&mut self) -> Parsed<Tag> {
        self.value(0)
    }

    pub fn compound(&mut self) -> Parsed<Compound> {
        self.skip_space();
        if self.peek() != Some('{') {
            self.expect('{')?;
        }
        match self.value(0)? {
            Tag::Compound(c) => Ok(c),
            _ => Err(self.fail(
                "argument.nbt.expected.compound",
                "Expected compound tag",
                Vec::new(),
            )),
        }
    }

    fn value(&mut self, depth: usize) -> Parsed<Tag> {
        if depth > MAX_DEPTH {
            return Err(self.fail(
                "argument.nbt.too_deep",
                "NBT is nested too deep",
                Vec::new(),
            ));
        }
        self.skip_space();
        match self.peek() {
            Some('{') => {
                self.next();
                let mut out = Compound::new();
                loop {
                    self.skip_space();
                    if self.eat("}") {
                        return Ok(Tag::Compound(out));
                    }
                    let start = self.at;
                    let quoted = matches!(self.peek(), Some('"' | '\''));
                    let key = self.string()?;
                    if key.is_empty() && !quoted {
                        self.at = start;
                        return Err(self.fail(
                            "argument.nbt.expected.key",
                            "Expected key",
                            Vec::new(),
                        ));
                    }
                    self.skip_space();
                    self.expect(':')?;
                    let value = self.value(depth + 1)?;
                    out.insert(key, value);
                    self.skip_space();
                    if !self.eat(",") && self.peek() != Some('}') {
                        self.expect('}')?;
                    }
                }
            }
            Some('[') => {
                self.next();
                self.skip_space();
                for kind in ['B', 'I', 'L'] {
                    let mut ahead = *self;
                    if ahead.next() == Some(kind) {
                        ahead.skip_space();
                        if ahead.eat(";") {
                            *self = ahead;
                            return self.array(kind, depth);
                        }
                    }
                }
                let mut out = Vec::new();
                loop {
                    self.skip_space();
                    if self.eat("]") {
                        return Ok(Tag::List(out));
                    }
                    out.push(self.value(depth + 1)?);
                    self.skip_space();
                    if !self.eat(",") && self.peek() != Some(']') {
                        self.expect(']')?;
                    }
                }
            }
            Some('"' | '\'') => Ok(Tag::String(self.string()?)),
            _ => self.bare(depth),
        }
    }

    fn array(&mut self, kind: char, depth: usize) -> Parsed<Tag> {
        let mut out: Vec<i64> = Vec::new();
        loop {
            self.skip_space();
            if self.eat("]") {
                break;
            }
            let start = self.at;
            let element = self.value(depth + 1)?;
            let whole = matches!(
                element,
                Tag::Byte(_) | Tag::Short(_) | Tag::Int(_) | Tag::Long(_)
            );
            let v = element.as_i64().filter(|&v| {
                whole
                    && match kind {
                        'B' => i8::try_from(v).is_ok(),
                        'I' => i32::try_from(v).is_ok(),
                        _ => true,
                    }
            });
            let Some(v) = v else {
                self.at = start;
                return Err(self.fail(
                    "argument.nbt.array.mixed",
                    "Invalid array element type",
                    Vec::new(),
                ));
            };
            out.push(v);
            self.skip_space();
            if !self.eat(",") && self.peek() != Some(']') {
                self.expect(']')?;
            }
        }
        Ok(match kind {
            'B' => Tag::ByteArray(out.iter().map(|&v| v as i8).collect()),
            'I' => Tag::IntArray(out.iter().map(|&v| v as i32).collect()),
            _ => Tag::LongArray(out),
        })
    }

    /// A number, `true`, `false`, an unquoted string or `bool(...)` and `uuid(...)`.
    fn bare(&mut self, depth: usize) -> Parsed<Tag> {
        let start = self.at;
        let word = self.word();
        if word.is_empty() {
            return Err(self.fail("argument.nbt.expected.value", "Expected value", Vec::new()));
        }
        if self.peek() == Some('(') && matches!(word, "bool" | "uuid") {
            self.next();
            let inner = self.value(depth + 1)?;
            self.skip_space();
            self.expect(')')?;
            let made = match word {
                "bool" => inner.as_f64().map(|v| Tag::from(v != 0.0)),
                _ => inner
                    .as_str()
                    .and_then(parse_uuid)
                    .map(|u| Tag::IntArray(uuid_ints(u))),
            };
            return made.ok_or_else(|| {
                Fail::new("argument.nbt.expected.value", "Expected value", Vec::new()).at(start)
            });
        }
        match word {
            "true" => return Ok(Tag::Byte(1)),
            "false" => return Ok(Tag::Byte(0)),
            _ => {}
        }
        if !word.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.')) {
            return Ok(Tag::String(word.to_owned()));
        }
        number(word).ok_or_else(|| {
            Fail::new(
                "argument.nbt.number.invalid",
                "Failed to parse number: %s",
                vec![word.into()],
            )
            .at(start)
        })
    }
}

/// `minecraft:stone` for `stone`; `None` if it cannot be an identifier.
pub fn full_id(id: &str) -> Option<String> {
    let (space, path) = id.split_once(':').unwrap_or(("minecraft", id));
    let space = if space.is_empty() { "minecraft" } else { space };
    let fine = !path.is_empty()
        && !space.contains('/')
        && path.chars().all(|c| is_id_char(c) && c != ':')
        && space.chars().all(is_id_char);
    fine.then(|| format!("{space}:{path}"))
}

/// A number as SNBT writes it: `12`, `-1b`, `3.5f`, `0xFFub`, `1_000L`.
fn number(word: &str) -> Option<Tag> {
    if word.starts_with('_') || word.ends_with('_') {
        return None;
    }
    let word = word.replace('_', "").to_ascii_lowercase();
    let (negative, digits) = match word.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, word.strip_prefix('+').unwrap_or(&word)),
    };
    let radix = match digits.get(..2) {
        Some("0x") => 16,
        Some("0b") if digits.len() > 2 => 2,
        _ => 10,
    };
    let body = if radix == 10 { digits } else { &digits[2..] };
    // In hexadecimal numbers a `b` or `d` is a digit unless `s` or `u` stands before it.
    let (body, signed, suffix) = {
        let last = body.chars().last()?;
        let has_suffix = match last {
            'b' if radix == 16 => body.ends_with("sb") || body.ends_with("ub"),
            'b' | 's' | 'i' | 'l' => true,
            'f' | 'd' => radix == 10,
            _ => false,
        };
        let (rest, suffix) = if has_suffix {
            (&body[..body.len() - 1], Some(last))
        } else {
            (body, None)
        };
        match rest.chars().last() {
            Some('u') if suffix.is_some() => (&rest[..rest.len() - 1], Some(false), suffix),
            Some('s') if suffix.is_some() => (&rest[..rest.len() - 1], Some(true), suffix),
            _ => (rest, None, suffix),
        }
    };
    if !body.starts_with(|c: char| c.is_ascii_hexdigit() || c == '.') {
        return None;
    }
    let sign = if negative { "-" } else { "" };
    let fraction = radix == 10 && body.contains(['.', 'e']);
    if fraction || matches!(suffix, Some('f' | 'd')) {
        if signed.is_some() {
            return None;
        }
        let text = format!("{sign}{body}");
        return match suffix {
            Some('f') => text
                .parse()
                .ok()
                .filter(|v: &f32| v.is_finite())
                .map(Tag::Float),
            None | Some('d') => text
                .parse()
                .ok()
                .filter(|v: &f64| v.is_finite())
                .map(Tag::Double),
            _ => None,
        };
    }
    let v = i128::from_str_radix(body, radix).ok()?;
    let v = if negative { -v } else { v };
    // Hexadecimal and binary numbers are unsigned unless they say otherwise.
    let unsigned = signed.map_or(radix != 10, |s| !s);
    let fits = |bits: u32| {
        let half = 1i128 << (bits - 1);
        if unsigned {
            (0..half * 2).contains(&v)
        } else {
            (-half..half).contains(&v)
        }
    };
    match suffix {
        Some('b') if fits(8) => Some(Tag::Byte(v as i8)),
        Some('s') if fits(16) => Some(Tag::Short(v as i16)),
        None | Some('i') if fits(32) => Some(Tag::Int(v as i32)),
        Some('l') if fits(64) => Some(Tag::Long(v as i64)),
        _ => None,
    }
}

/// A UUID as vanilla writes it; leading zeros of its parts may be left out.
pub fn parse_uuid(word: &str) -> Option<u128> {
    let mut parts = word.split('-');
    let mut uuid = 0u128;
    for digits in [8, 4, 4, 4, 12] {
        let part = parts.next()?;
        if part.is_empty() || part.len() > digits || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        uuid = uuid << (4 * digits) | u128::from_str_radix(part, 16).ok()?;
    }
    parts.next().is_none().then_some(uuid)
}

pub fn uuid_ints(u: u128) -> Vec<i32> {
    [96, 64, 32, 0].map(|s| (u >> s) as i32).to_vec()
}

/// Reads a whole text as one value.
pub fn parse(text: &str) -> Parsed<Tag> {
    let mut c = Cursor::new(text);
    let tag = c.tag()?;
    c.skip_space();
    if c.is_done() {
        Ok(tag)
    } else {
        Err(c.fail(
            "argument.nbt.trailing",
            "Unexpected trailing data",
            Vec::new(),
        ))
    }
}

/// `text` in quotes, double ones unless it has some itself.
pub fn quote(text: &str) -> String {
    let q = if text.contains('"') && !text.contains('\'') {
        '\''
    } else {
        '"'
    };
    let mut out = String::from(q);
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c == q || c == '\\' => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

pub fn key(text: &str) -> String {
    let plain = !text.is_empty()
        && text.chars().all(is_word_char)
        && !text.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.'));
    if plain {
        text.to_owned()
    } else {
        quote(text)
    }
}

/// The number of a tag and the letter after it.
pub fn number_parts(tag: &Tag) -> Option<(String, &'static str)> {
    Some(match tag {
        Tag::Byte(v) => (v.to_string(), "b"),
        Tag::Short(v) => (v.to_string(), "s"),
        Tag::Int(v) => (v.to_string(), ""),
        Tag::Long(v) => (v.to_string(), "L"),
        Tag::Float(v) => (format!("{v:?}"), "f"),
        Tag::Double(v) => (format!("{v:?}"), "d"),
        _ => return None,
    })
}

/// A tag as SNBT. Strings are quoted.
pub fn write(tag: &Tag) -> String {
    let mut out = String::new();
    write_to(&mut out, tag);
    out
}

fn write_to(out: &mut String, tag: &Tag) {
    fn array<T: ToString>(out: &mut String, kind: &str, values: &[T], suffix: &str) {
        out.push_str(kind);
        for (i, v) in values.iter().enumerate() {
            out.push_str(if i == 0 { " " } else { ", " });
            out.push_str(&v.to_string());
            out.push_str(suffix);
        }
        out.push(']');
    }
    match tag {
        Tag::String(s) => out.push_str(&quote(s)),
        Tag::ByteArray(a) => array(out, "[B;", a, "B"),
        Tag::IntArray(a) => array(out, "[I;", a, ""),
        Tag::LongArray(a) => array(out, "[L;", a, "L"),
        Tag::List(l) => {
            out.push('[');
            for (i, t) in l.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_to(out, t);
            }
            out.push(']');
        }
        Tag::Compound(c) => {
            out.push('{');
            for (i, (k, t)) in c.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&key(k));
                out.push_str(": ");
                write_to(out, t);
            }
            out.push('}');
        }
        number => {
            let (digits, suffix) = number_parts(number).expect("all others are numbers");
            out.push_str(&digits);
            out.push_str(suffix);
        }
    }
}

/// Whether `tag` has everything `wanted` asks for (Testing NBT tags): compounds may have
/// more keys, and lists must have each wanted element somewhere.
pub fn matches(wanted: &Tag, tag: &Tag) -> bool {
    match (wanted, tag) {
        (Tag::Compound(w), Tag::Compound(t)) => w
            .iter()
            .all(|(k, v)| t.get(k).is_some_and(|has| matches(v, has))),
        (Tag::List(w), Tag::List(t)) => {
            w.is_empty() == t.is_empty() && w.iter().all(|v| t.iter().any(|has| matches(v, has)))
        }
        (w, t) => w == t,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snbt_reads_every_kind_of_value() {
        let t = parse(
            "{a:1b,'b c':[I;1,-2],c:[1,\"x\",{}],d:2.5,e:0xFFub,f:1_000L,g:true,h:word,i:\"\\u00e9\\n\",}",
        )
        .unwrap();
        let c = t.as_compound().unwrap();
        assert_eq!(c.get("a"), Some(&Tag::Byte(1)));
        assert_eq!(c.get("b c"), Some(&Tag::IntArray(vec![1, -2])));
        assert_eq!(c.list("c").unwrap().len(), 3);
        assert_eq!(c.get("d"), Some(&Tag::Double(2.5)));
        assert_eq!(c.get("e"), Some(&Tag::Byte(-1)));
        assert_eq!(c.get("f"), Some(&Tag::Long(1000)));
        assert_eq!(c.get("g"), Some(&Tag::Byte(1)));
        assert_eq!(c.str("h"), Some("word"));
        assert_eq!(c.str("i"), Some("é\n"));
        assert_eq!(parse(&write(&t)).unwrap(), t);
        assert_eq!(
            parse("uuid(f81d4fae-7dec-11d0-a765-00a0c91e6bf6)").unwrap(),
            Tag::IntArray(vec![
                -132_296_786,
                2_112_623_056,
                -1_486_552_928,
                -920_753_162
            ])
        );
    }

    #[test]
    fn bad_snbt_is_an_error_and_never_a_panic() {
        for bad in [
            "",
            "{",
            "{a",
            "{a:",
            "{a:1",
            "[",
            "[1",
            "[B;300]",
            "[I;a]",
            "12ab",
            "\"x",
            "\"\\q\"",
            "\"\\u12",
            "'\\ud800'",
            "0x",
            "-",
            "+",
            ".",
            "1e999",
            "{:1}",
            "{a:1}}",
            "é",
            "300b",
            "bool(",
            "uuid(1)",
            "\"\\u\u{e9}aa\"",
            "1_",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse(&"[".repeat(100_000)).is_err());
        assert!(parse(&"[I;".repeat(100_000)).is_err());
        assert!(parse(&"[L;bool(".repeat(100_000)).is_err());
    }

    #[test]
    fn tags_match_by_what_is_asked_for() {
        let has = parse("{a:1b,l:[{x:1},{x:2,y:3}]}").unwrap();
        for (wanted, fits) in [
            ("{}", true),
            ("{a:1b}", true),
            ("{a:1}", false),
            ("{l:[{y:3}]}", true),
            ("{l:[]}", false),
            ("{l:[{x:3}]}", false),
        ] {
            assert_eq!(matches(&parse(wanted).unwrap(), &has), fits, "{wanted}");
        }
    }
}
