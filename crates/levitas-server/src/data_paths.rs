//! NBT paths, following the Minecraft Wiki (NBT path): how `/data` and `/execute store`
//! say which part of some NBT they mean, such as `Inventory[{Slot:0b}].count`.

use levitas_nbt::{Compound, Tag};

use crate::snbt::{matches, Cursor, Fail, Parsed};

/// Longest path, and most values `/data modify` may leave behind.
const MAX_STEPS: usize = 256;

#[derive(Debug, Clone, PartialEq)]
enum Step {
    /// The root itself, if it fits.
    Root(Tag),
    Key(String),
    /// A compound of that name which fits.
    KeyMatching(String, Tag),
    All,
    Index(i32),
    /// The compounds of a list which fit.
    Matching(Tag),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    steps: Vec<Step>,
    text: String,
}

fn is_name_char(c: char) -> bool {
    !matches!(c, ' ' | '"' | '\'' | '[' | ']' | '.' | '{' | '}')
}

/// Elements of a list or array.
fn len_of(tag: &Tag) -> Option<usize> {
    match tag {
        Tag::List(l) => Some(l.len()),
        Tag::ByteArray(a) => Some(a.len()),
        Tag::IntArray(a) => Some(a.len()),
        Tag::LongArray(a) => Some(a.len()),
        _ => None,
    }
}

fn index_in(len: usize, i: i32) -> Option<usize> {
    let at = if i < 0 {
        i64::try_from(len).ok()? + i64::from(i)
    } else {
        i64::from(i)
    };
    usize::try_from(at).ok().filter(|&at| at < len)
}

impl Path {
    pub fn read(c: &mut Cursor) -> Parsed<Path> {
        let start = c.at;
        let bad = |c: &Cursor| {
            c.fail(
                "arguments.nbtpath.node.invalid",
                "Invalid NBT path element",
                Vec::new(),
            )
        };
        let mut steps = Vec::new();
        while let Some(next) = c.peek().filter(|&n| n != ' ') {
            if steps.len() >= MAX_STEPS {
                return Err(bad(c));
            }
            match next {
                '{' if steps.is_empty() => steps.push(Step::Root(Tag::Compound(c.compound()?))),
                '[' => {
                    c.next();
                    steps.push(match c.peek() {
                        Some('{') => Step::Matching(Tag::Compound(c.compound()?)),
                        Some(']') => Step::All,
                        _ => Step::Index(c.int()?),
                    });
                    c.expect(']')?;
                }
                _ => {
                    let name = match next {
                        '"' | '\'' => c.string()?,
                        _ => c.take_while(is_name_char).to_owned(),
                    };
                    if name.is_empty() {
                        return Err(bad(c));
                    }
                    steps.push(if c.peek() == Some('{') {
                        Step::KeyMatching(name, Tag::Compound(c.compound()?))
                    } else {
                        Step::Key(name)
                    });
                }
            }
            match c.peek() {
                None | Some(' ' | '[' | '{') => {}
                _ => c.expect('.')?,
            }
        }
        if steps.is_empty() {
            return Err(bad(c));
        }
        Ok(Path {
            steps,
            text: c.text[start..c.at].to_owned(),
        })
    }

    pub fn parse(text: &str) -> Parsed<Path> {
        let mut c = Cursor::new(text);
        let path = Path::read(&mut c)?;
        if c.is_done() {
            Ok(path)
        } else {
            Err(c.fail(
                "arguments.nbtpath.node.invalid",
                "Invalid NBT path element",
                Vec::new(),
            ))
        }
    }

    fn nothing(&self) -> Fail {
        Fail::new(
            "arguments.nbtpath.nothing_found",
            "Found no elements matching %s",
            vec![self.text.as_str().into()],
        )
    }

    /// Everything the path picks in `root`.
    pub fn find(&self, root: &Tag) -> Vec<Tag> {
        let mut found = vec![root.clone()];
        for step in &self.steps {
            let mut next = Vec::new();
            for tag in &found {
                step.find(tag, &mut next);
            }
            found = next;
        }
        found
    }

    /// The same, where it is an error to find nothing.
    pub fn get(&self, root: &Tag) -> Parsed<Vec<Tag>> {
        let found = self.find(root);
        if found.is_empty() {
            Err(self.nothing())
        } else {
            Ok(found)
        }
    }

    pub fn single(&self, root: &Tag) -> Parsed<Tag> {
        let mut found = self.get(root)?;
        if found.len() > 1 {
            return Err(Fail::new(
                "commands.data.get.multiple",
                "This argument accepts a single NBT value",
                Vec::new(),
            ));
        }
        Ok(found.remove(0))
    }

    /// Lets `change` change all it picks, making what is missing on the way if `make` says
    /// what the last step holds. Returns how often `change` said it changed something.
    pub fn change(
        &self,
        root: &mut Tag,
        make: Option<&Tag>,
        change: &mut dyn FnMut(&mut Tag) -> Parsed<bool>,
    ) -> Parsed<usize> {
        let mut found = 0;
        let changed = walk(&self.steps, root, make, &mut found, change)?;
        if found == 0 {
            return Err(self.nothing());
        }
        Ok(changed)
    }

    /// Puts `value` at the path. Returns how many places changed.
    pub fn set(&self, root: &mut Tag, value: &Tag) -> Parsed<usize> {
        self.change(root, Some(value), &mut |tag| {
            let changed = tag != value;
            *tag = value.clone();
            Ok(changed)
        })
    }

    /// Takes away all it picks. Returns how many that were.
    pub fn remove(&self, root: &mut Tag) -> usize {
        let Some((last, before)) = self.steps.split_last() else {
            return 0;
        };
        let mut removed = 0;
        let mut found = 0;
        let _ = walk(before, root, None, &mut found, &mut |tag| {
            removed += last.remove(tag);
            Ok(true)
        });
        removed
    }
}

impl std::fmt::Display for Path {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

/// An element of an array as a tag of its own.
fn element(tag: &Tag, at: usize) -> Option<Tag> {
    Some(match tag {
        Tag::List(l) => l.get(at)?.clone(),
        Tag::ByteArray(a) => Tag::Byte(*a.get(at)?),
        Tag::IntArray(a) => Tag::Int(*a.get(at)?),
        Tag::LongArray(a) => Tag::Long(*a.get(at)?),
        _ => return None,
    })
}

impl Step {
    fn find(&self, tag: &Tag, out: &mut Vec<Tag>) {
        match self {
            Step::Root(wanted) => out.extend(matches(wanted, tag).then(|| tag.clone())),
            Step::Key(k) => out.extend(tag.as_compound().and_then(|c| c.get(k)).cloned()),
            Step::KeyMatching(k, wanted) => out.extend(
                tag.as_compound()
                    .and_then(|c| c.get(k))
                    .filter(|t| matches(wanted, t))
                    .cloned(),
            ),
            Step::All => out.extend((0..len_of(tag).unwrap_or(0)).filter_map(|i| element(tag, i))),
            Step::Index(i) => out.extend(
                len_of(tag)
                    .and_then(|len| index_in(len, *i))
                    .and_then(|i| element(tag, i)),
            ),
            Step::Matching(wanted) => out.extend(
                tag.as_list()
                    .unwrap_or_default()
                    .iter()
                    .filter(|t| matches(wanted, t))
                    .cloned(),
            ),
        }
    }

    fn remove(&self, tag: &mut Tag) -> usize {
        fn take<T>(list: &mut Vec<T>, at: Option<usize>) -> usize {
            let n = list.len();
            match at {
                Some(at) => drop(list.remove(at)),
                None => list.clear(),
            }
            n - list.len()
        }
        match (self, &mut *tag) {
            (Step::Key(k), Tag::Compound(c)) => usize::from(c.remove(k).is_some()),
            (Step::KeyMatching(k, wanted), Tag::Compound(c)) => {
                let fits = c.get(k).is_some_and(|t| matches(wanted, t));
                usize::from(fits && c.remove(k).is_some())
            }
            (Step::Matching(wanted), Tag::List(l)) => {
                let n = l.len();
                l.retain(|t| !matches(wanted, t));
                n - l.len()
            }
            (Step::All | Step::Index(_), _) => {
                let len = len_of(tag).unwrap_or(0);
                let at = match self {
                    Step::Index(i) => match index_in(len, *i) {
                        Some(i) => Some(i),
                        None => return 0,
                    },
                    _ => None,
                };
                match tag {
                    Tag::List(l) => take(l, at),
                    Tag::ByteArray(a) => take(a, at),
                    Tag::IntArray(a) => take(a, at),
                    Tag::LongArray(a) => take(a, at),
                    _ => 0,
                }
            }
            _ => 0,
        }
    }
}

/// What to make where `rest` goes on and nothing is there yet.
fn made(rest: &[Step], last: &Tag) -> Tag {
    match rest.first() {
        None => last.clone(),
        Some(Step::All | Step::Index(_) | Step::Matching(_)) => Tag::List(Vec::new()),
        Some(_) => Tag::Compound(Compound::new()),
    }
}

fn walk(
    steps: &[Step],
    tag: &mut Tag,
    make: Option<&Tag>,
    found: &mut usize,
    change: &mut dyn FnMut(&mut Tag) -> Parsed<bool>,
) -> Parsed<usize> {
    let Some((step, rest)) = steps.split_first() else {
        *found += 1;
        return change(tag).map(usize::from);
    };
    // Elements of arrays are looked at as tags and put back if they still fit.
    if !matches!(tag, Tag::List(_)) {
        if let (Step::All | Step::Index(_), Some(len)) = (step, len_of(tag)) {
            let which = match step {
                Step::Index(i) => index_in(len, *i).map_or(0..0, |i| i..i + 1),
                _ => 0..len,
            };
            let mut n = 0;
            for i in which {
                let mut one = element(tag, i).expect("within the array");
                n += walk(rest, &mut one, make, found, change)?;
                match (&mut *tag, one) {
                    (Tag::ByteArray(a), Tag::Byte(v)) => a[i] = v,
                    (Tag::IntArray(a), Tag::Int(v)) => a[i] = v,
                    (Tag::LongArray(a), Tag::Long(v)) => a[i] = v,
                    _ => {}
                }
            }
            return Ok(n);
        }
    }
    match (step, tag) {
        (Step::Root(wanted), tag) if matches(wanted, tag) => walk(rest, tag, make, found, change),
        (Step::Key(k), Tag::Compound(c)) => {
            if c.get(k).is_none() {
                let Some(last) = make else { return Ok(0) };
                let mut new = made(rest, last);
                let before = *found;
                let n = walk(rest, &mut new, make, found, change)?;
                if *found > before {
                    c.insert(k.as_str(), new);
                    return Ok(n.max(1));
                }
                return Ok(0);
            }
            walk(
                rest,
                c.get_mut(k).expect("just looked"),
                make,
                found,
                change,
            )
        }
        (Step::KeyMatching(k, wanted), Tag::Compound(c)) => {
            if c.get(k).is_none() && make.is_some() {
                let mut new = wanted.clone();
                let before = *found;
                walk(rest, &mut new, make, found, change)?;
                if *found > before {
                    c.insert(k.as_str(), new);
                    return Ok(1);
                }
                return Ok(0);
            }
            match c.get_mut(k) {
                Some(t) if matches(wanted, t) => walk(rest, t, make, found, change),
                _ => Ok(0),
            }
        }
        (Step::Index(i), Tag::List(l)) => match index_in(l.len(), *i) {
            Some(i) => walk(rest, &mut l[i], make, found, change),
            None => Ok(0),
        },
        (Step::All, Tag::List(l)) => {
            if let (true, Some(last)) = (l.is_empty(), make) {
                l.push(made(rest, last));
            }
            let mut n = 0;
            for t in l {
                n += walk(rest, t, make, found, change)?;
            }
            Ok(n)
        }
        (Step::Matching(wanted), Tag::List(l)) => {
            if make.is_some() && !l.iter().any(|t| matches(wanted, t)) {
                l.push(wanted.clone());
            }
            let mut n = 0;
            for t in l.iter_mut().filter(|t| matches(wanted, t)) {
                n += walk(rest, t, make, found, change)?;
            }
            Ok(n)
        }
        _ => Ok(0),
    }
}

/// Merges `from` into `into`, compounds within each other too. Returns whether anything
/// changed.
pub fn merge(into: &mut Compound, from: &Compound) -> bool {
    let mut changed = false;
    for (k, v) in from.iter() {
        match (into.get_mut(k), v) {
            (Some(Tag::Compound(old)), Tag::Compound(new)) => changed |= merge(old, new),
            (Some(old), new) if old == new => {}
            _ => {
                into.insert(k, v.clone());
                changed = true;
            }
        }
    }
    changed
}

/// Puts `value` into a list or array at `index`, which may count from the end.
pub fn insert(tag: &mut Tag, index: i32, value: &Tag) -> Parsed<bool> {
    let expected = |tag: &Tag| {
        Fail::new(
            "commands.data.modify.expected_list",
            "Expected list, got: %s",
            vec![crate::snbt::write(tag).into()],
        )
    };
    let len = len_of(tag).ok_or_else(|| expected(tag))?;
    let at = if index < 0 {
        len as i64 + i64::from(index) + 1
    } else {
        i64::from(index)
    };
    let at = usize::try_from(at)
        .ok()
        .filter(|&at| at <= len)
        .ok_or_else(|| {
            Fail::new(
                "commands.data.modify.invalid_index",
                "Invalid list index: %s",
                vec![index.into()],
            )
        })?;
    let whole = value.as_i64();
    match (tag, whole) {
        (Tag::List(l), _) => l.insert(at, value.clone()),
        (Tag::ByteArray(a), Some(v)) => a.insert(at, v as i8),
        (Tag::IntArray(a), Some(v)) => a.insert(at, v as i32),
        (Tag::LongArray(a), Some(v)) => a.insert(at, v),
        _ => return Ok(false),
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snbt::{parse, write};

    fn found(path: &str, tag: &str) -> Vec<String> {
        let tag = parse(tag).unwrap();
        Path::parse(path)
            .unwrap()
            .find(&tag)
            .iter()
            .map(write)
            .collect()
    }

    #[test]
    fn paths_find_what_the_wiki_says() {
        let t = "{tag1:1b,tag2:[{foo:0},{foo:[]},{foo:{}}],\"a [b]\":{c:[I;4,5]}}";
        assert_eq!(found("tag2[].foo", t), ["0", "[]", "{}"]);
        assert_eq!(found("tag2.[-1].foo", t), ["{}"]);
        assert_eq!(found("tag2[{foo:0}]", t), ["{foo: 0}"]);
        assert_eq!(found("{tag1:1b}.tag1", t), ["1b"]);
        assert!(found("{tag1:2b}.tag1", t).is_empty());
        assert_eq!(found("\"a [b]\".c[1]", t), ["5"]);
        assert_eq!(found("\"a [b]\"{c:[I;4,5]}.c", t), ["[I; 4, 5]"]);
        assert!(found("tag1.x[3]", t).is_empty());
        for bad in ["", ".", "a..b", "a[", "a[x]", "a]", "a{", "[1", "a b"] {
            assert!(Path::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn values_are_set_made_and_removed() {
        let mut t = parse("{l:[{a:1},{a:2}],arr:[I;1,2]}").unwrap();
        let set =
            |t: &mut Tag, p: &str, v: &str| Path::parse(p).unwrap().set(t, &parse(v).unwrap());
        assert_eq!(set(&mut t, "new.deep.key", "5").unwrap(), 1);
        assert_eq!(set(&mut t, "l[].b", "x").unwrap(), 2);
        assert_eq!(set(&mut t, "l[{a:3}].c", "1").unwrap(), 1);
        assert_eq!(set(&mut t, "arr[0]", "9").unwrap(), 1);
        assert_eq!(set(&mut t, "arr[0]", "9").unwrap(), 0);
        assert!(set(&mut t, "l[7]", "9").is_err());
        assert_eq!(
            write(&t),
            "{l: [{a: 1, b: \"x\"}, {a: 2, b: \"x\"}, {a: 3, c: 1}], arr: [I; 9, 2], new: {deep: {key: 5}}}"
        );
        assert_eq!(Path::parse("l[{b:x}]").unwrap().remove(&mut t), 2);
        assert_eq!(Path::parse("arr[-1]").unwrap().remove(&mut t), 1);
        assert_eq!(Path::parse("nope").unwrap().remove(&mut t), 0);
        assert_eq!(
            write(&t),
            "{l: [{a: 3, c: 1}], arr: [I; 9], new: {deep: {key: 5}}}"
        );
        let mut l = parse("[1,2]").unwrap();
        assert!(insert(&mut l, -1, &Tag::Int(3)).unwrap());
        assert!(insert(&mut l, 0, &Tag::Int(0)).unwrap());
        assert!(insert(&mut l, 9, &Tag::Int(0)).is_err());
        assert_eq!(write(&l), "[0, 1, 2, 3]");
    }
}
