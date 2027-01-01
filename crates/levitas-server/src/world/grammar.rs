//! What commands look like: one tree of literals and arguments, following the Minecraft
//! Wiki (Commands, Argument types) and wiki.vg's Command Data.
//!
//! The tree is the one the game's own data generator reports, less the commands for
//! debugging and for sharing a single player world, plus a few short forms (`EXTRAS`).
//! Everything uses this one tree: the graph sent to clients, reading a line with an error
//! where vanilla shows one, what may come next (tab completion), and who may use what.
//!
//! Reading a line gives a [`Command`]: the path walked through the tree, such as
//! `give <targets> <item> <count>`, and the text of each argument. The commands match on
//! that path (`commands.rs`).

use std::sync::LazyLock;

use levitas_protocol::Writer;
use levitas_registry::packet::play::clientbound;
use levitas_registry::{command_argument, BlockInfo, SyncedRegistry};
use serde_json::Value;

use super::selectors::Selector;
use crate::data_paths::Path;
use crate::snbt::{full_id, Cursor, Fail, Parsed};
use crate::text::{Text, COLORS};

/// Commands left out of the tree: debugging tools, those of a single player world, and
/// those of things Levitas does not have (dialogs, post effects, the locator bar).
const LEFT_OUT: [&str; 6] = ["debug", "jfr", "perf", "publish", "test", "unpublish"];

/// Short forms beside vanilla's, tried when vanilla's do not fit. `<x:y>` is the argument
/// `x` of the kind the command `y`'s argument of that name has.
const EXTRAS: &[&str] = &[
    "gm <gamemode>",
    "gm <gamemode> <target>",
    "give <item>",
    "give <item> <count>",
    "effect give <effect>",
    "effect give <effect> infinite",
    "effect give <effect> infinite <amplifier>",
    "effect give <effect> <seconds>",
    "effect give <effect> <seconds> <amplifier>",
    "enchant <enchantment>",
    "enchant <enchantment> <level>",
    "experience add <amount>",
    "experience add <amount> levels",
    "experience add <amount> points",
    "experience set <amount>",
    "experience set <amount> levels",
    "experience set <amount> points",
    "experience query levels",
    "experience query points",
    "spawnpoint <pos>",
    "spawnpoint <pos> <rotation>",
    "time query daytime",
];

/// Commands of Levitas' own, as servers of the Paper family have them (`server_info.rs`),
/// and the permission level they take.
const OWN: &[(&str, u8)] = &[
    ("about", 0),
    ("ver", 0),
    ("plugins", 0),
    ("pl", 0),
    ("ping", 0),
    ("ping <targets>", 2),
    ("tps", 2),
    ("tps mem", 2),
    ("mspt", 2),
    ("ram", 2),
    ("uptime", 2),
    ("tpsbar", 2),
    ("tpsbar <targets>", 2),
    ("rambar", 2),
    ("rambar <targets>", 2),
    ("cpubar", 2),
    ("cpubar <targets>", 2),
    ("compass", 2),
    ("compass <targets>", 2),
    ("credits", 2),
    ("credits <targets>", 2),
    ("demo", 2),
    ("demo <targets>", 2),
    ("levitas", 2),
    ("levitas version", 2),
    ("levitas chunkinfo", 2),
    ("levitas chunkinfo <world>", 2),
    ("levitas dumpitem", 2),
    ("levitas entity", 2),
    ("levitas entity list", 2),
    ("levitas entity list *", 2),
    ("levitas entity list * <world>", 2),
    ("levitas entity list <filter>", 2),
    ("levitas entity list <filter> <world>", 2),
    ("levitas fixlight", 2),
    ("levitas fixlight <radius>", 2),
    ("levitas mobcaps", 2),
    ("levitas mobcaps <world>", 2),
    ("levitas playermobcaps", 2),
    ("levitas playermobcaps <targets>", 2),
    ("levitas mspt", 2),
    ("levitas tps", 2),
    ("levitas health", 2),
    ("levitas timings", 2),
    ("levitas timings <world>", 2),
    ("levitas worlds", 2),
    ("levitas ping", 2),
    ("levitas ping <targets>", 2),
];

/// Places of the tree looked at for one line at most.
const MAX_LOOKS: u32 = 20_000;

/// A kind of argument.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Bool,
    Int(i32, i32),
    Float(f32, f32),
    Double(f64, f64),
    Word,
    Phrase,
    Greedy,
    Entity {
        single: bool,
        players: bool,
    },
    ScoreHolder {
        many: bool,
    },
    Time(i32),
    /// Something of a registry, and whether a `#tag` will do.
    Resource(String, bool),
    /// The other parsers, by their name without `minecraft:`.
    Other(String),
}

pub struct Node {
    pub name: String,
    /// `None` for literals and the root.
    pub kind: Option<Kind>,
    parser: String,
    pub executable: bool,
    /// The permission level it takes.
    pub level: u8,
    pub children: Vec<usize>,
    redirect: Option<usize>,
    /// Whether it is one of [`EXTRAS`].
    extra: bool,
}

pub struct Tree {
    pub nodes: Vec<Node>,
}

/// One command of a line. `/execute` starts another with each of its parts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Part {
    /// `give <targets> <item>`.
    pub path: String,
    pub args: Vec<(String, String)>,
    /// Where in the line it begins and ends.
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Command {
    pub line: String,
    pub parts: Vec<Part>,
}

pub static TREE: LazyLock<Tree> = LazyLock::new(Tree::load);

fn unknown_command(at: usize) -> Fail {
    Fail::new(
        "command.unknown.command",
        "Unknown or incomplete command, see below for error",
        Vec::new(),
    )
    .at(at)
}

fn unknown_argument(at: usize) -> Fail {
    Fail::new(
        "command.unknown.argument",
        "Incorrect argument for command",
        Vec::new(),
    )
    .at(at)
}

impl Tree {
    fn load() -> Tree {
        let json: Value =
            serde_json::from_str(levitas_registry::COMMANDS_JSON).expect("made at build time");
        let mut tree = Tree { nodes: Vec::new() };
        let mut redirects = Vec::new();
        tree.add("", &json, 0, &mut redirects);
        tree.nodes[0]
            .children
            .clone()
            .into_iter()
            .filter(|&c| LEFT_OUT.contains(&tree.nodes[c].name.as_str()))
            .collect::<Vec<_>>()
            .into_iter()
            .for_each(|c| tree.nodes[0].children.retain(|&other| other != c));
        for (from, to) in redirects {
            tree.nodes[from].redirect = to.iter().try_fold(0, |at, name| tree.child(at, name));
        }
        for line in EXTRAS {
            tree.add_extra(line);
        }
        for &(line, level) in OWN {
            tree.add_own(line, level);
        }
        // Which server this is anyone may ask, though vanilla's answer is for operators.
        if let Some(version) = tree.child(0, "version") {
            tree.nodes[version].level = 0;
        }
        tree
    }

    fn child(&self, at: usize, name: &str) -> Option<usize> {
        let children = &self.nodes[at].children;
        children
            .iter()
            .copied()
            .find(|&c| self.nodes[c].name == name)
    }

    fn add(
        &mut self,
        name: &str,
        json: &Value,
        level: u8,
        redirects: &mut Vec<(usize, Vec<String>)>,
    ) -> usize {
        let index = self.nodes.len();
        let level = match json["permissions"]["permission"]["level"].as_str() {
            Some("moderators") => 1,
            Some("gamemasters") => 2,
            Some("admins") => 3,
            Some("owners") => 4,
            _ => level,
        };
        let parser = json["parser"].as_str().unwrap_or_default().to_owned();
        let kind = (json["type"] == "argument").then(|| kind_of(&parser, &json["properties"]));
        let executable = json["executable"] == true;
        self.nodes.push(Node {
            name: name.to_owned(),
            kind,
            parser,
            executable,
            level,
            children: Vec::new(),
            redirect: None,
            extra: false,
        });
        if let Some(children) = json["children"].as_object() {
            for (name, child) in children {
                let child = self.add(name, child, level, redirects);
                self.nodes[index].children.push(child);
            }
        } else if let Some(to) = json["redirect"].as_array() {
            let to = to
                .iter()
                .filter_map(|w| Some(w.as_str()?.to_owned()))
                .collect();
            redirects.push((index, to));
        } else if !executable && json["type"] == "literal" {
            // `execute run` and `return run` go on with any command; the report has no
            // word for that.
            redirects.push((index, Vec::new()));
        }
        index
    }

    /// Adds a line such as `give <item> <count>`, whose arguments are of the kinds they are
    /// anywhere else in that command.
    fn add_extra(&mut self, line: &str) {
        let mut at = 0;
        let mut first = 0;
        for word in line.split(' ') {
            let name = word.trim_matches(['<', '>']);
            let is_argument = name != word;
            let old = self.nodes[at].children.iter().copied().find(|&c| {
                self.nodes[c].name == name && self.nodes[c].kind.is_some() == is_argument
            });
            at = old.unwrap_or_else(|| {
                let (kind, parser) = if is_argument {
                    let like = if self.nodes[first].name == "gm" {
                        self.child(0, "gamemode").expect("a command")
                    } else {
                        first
                    };
                    let node = self.find_argument(like, name).expect("known argument");
                    (
                        self.nodes[node].kind.clone(),
                        self.nodes[node].parser.clone(),
                    )
                } else {
                    (None, String::new())
                };
                let level = match self.nodes[at].level {
                    0 => 2,
                    level => level,
                };
                self.nodes.push(Node {
                    name: name.to_owned(),
                    kind,
                    parser,
                    executable: false,
                    level,
                    children: Vec::new(),
                    redirect: None,
                    extra: true,
                });
                let new = self.nodes.len() - 1;
                self.nodes[at].children.push(new);
                new
            });
            if first == 0 {
                first = at;
            }
        }
        self.nodes[at].executable = true;
    }

    fn add_own(&mut self, line: &str, level: u8) {
        let mut at = 0;
        for word in line.split(' ') {
            let name = word.trim_matches(['<', '>']);
            if let Some(old) = self.child(at, name) {
                at = old;
                continue;
            }
            let of = |command: &str, argument: &str| {
                let command = self.child(0, command).expect("a command");
                let node = self.find_argument(command, argument).expect("its argument");
                let node = &self.nodes[node];
                (node.kind.clone(), node.parser.clone())
            };
            let (kind, parser) = match word {
                "<targets>" => of("give", "targets"),
                "<world>" => of("execute", "dimension"),
                "<filter>" => of("bossbar", "id"),
                "<radius>" => (Some(Kind::Int(0, 10)), "brigadier:integer".to_owned()),
                _ => (None, String::new()),
            };
            self.nodes.push(Node {
                name: name.to_owned(),
                kind,
                parser,
                executable: false,
                level,
                children: Vec::new(),
                redirect: None,
                extra: false,
            });
            let new = self.nodes.len() - 1;
            self.nodes[at].children.push(new);
            at = new;
        }
        self.nodes[at].executable = true;
    }

    fn find_argument(&self, below: usize, name: &str) -> Option<usize> {
        self.nodes[below].children.iter().find_map(|&c| {
            let fits = self.nodes[c].name == name && self.nodes[c].kind.is_some();
            fits.then_some(c).or_else(|| self.find_argument(c, name))
        })
    }

    /// Reads a line, without its slash, for someone of this permission level.
    pub fn parse(&self, line: &str, level: u8) -> Parsed<Command> {
        let mut command = Command {
            line: line.to_owned(),
            parts: Vec::new(),
        };
        let mut looks = 0;
        let mut at = 0;
        let mut from = 0;
        loop {
            let mut walk = Walk {
                tree: self,
                line,
                level,
                looks: &mut looks,
                worst: None,
            };
            let mut steps = Vec::new();
            let Some((end, next)) = walk.down(from, at, &mut steps) else {
                return Err(walk.worst.unwrap_or_else(|| unknown_command(at)));
            };
            // The parts of `/execute` keep its name before them.
            let mut part = Part {
                path: self.nodes[from].name.clone(),
                args: Vec::new(),
                start: at,
                end,
            };
            for (node, a, b) in steps {
                let node = &self.nodes[node];
                if !part.path.is_empty() {
                    part.path.push(' ');
                }
                if node.kind.is_some() {
                    part.path += &format!("<{}>", node.name);
                    part.args.push((node.name.clone(), line[a..b].to_owned()));
                } else {
                    part.path += &node.name;
                }
            }
            // `/w`, `/tp` and the like are read as what they stand for.
            let alias = next.is_some_and(|n| n != 0 && !part.path.contains(' '));
            if !alias {
                command.parts.push(part);
            }
            let Some(next) = next else {
                return Ok(command);
            };
            from = next;
            at = end + 1;
        }
    }

    /// What may come at the end of an unfinished line: where it begins, and each text.
    pub fn complete(
        &self,
        line: &str,
        level: u8,
        more: &dyn Fn(&str, &Node) -> Vec<String>,
    ) -> (usize, Vec<String>) {
        let mut open = vec![(0usize, 0usize, String::new())];
        let mut out: Vec<String> = Vec::new();
        let mut start = 0;
        let mut looks = 0;
        while let Some((node, at, path)) = open.pop() {
            for &child in &self.nodes[node].children {
                looks += 1;
                if looks > MAX_LOOKS {
                    return (start, out);
                }
                let n = &self.nodes[child];
                if n.level > level {
                    continue;
                }
                let mut c = Cursor { text: line, at };
                let read = match &n.kind {
                    None => c.eat(&n.name),
                    Some(kind) => kind.read(&mut c).is_ok(),
                };
                let path = format!("{path} {}", n.name);
                if read && c.peek() == Some(' ') {
                    let next = n.redirect.unwrap_or(child);
                    // Where it goes on somewhere else, so does the path.
                    let path = match n.redirect {
                        None => path,
                        Some(0) => String::new(),
                        Some(r) => self.nodes[r].name.clone(),
                    };
                    open.push((next, c.at + 1, path));
                    continue;
                }
                if at < start {
                    continue;
                }
                let typed = &line[at..];
                let texts = match &n.kind {
                    None => vec![n.name.clone()],
                    Some(kind) => {
                        let mut all = more(path.trim_start(), n);
                        all.extend(kind.examples());
                        all
                    }
                };
                // What reads the most of the line is what was meant.
                if at > start {
                    out.clear();
                    start = at;
                }
                out.extend(texts.into_iter().filter(|t| fits_typed(t, typed)));
            }
        }
        out.sort();
        out.dedup();
        (start, out)
    }

    /// The commands someone of this level may use, for their client.
    pub fn packet(&self, level: u8) -> Writer {
        const LITERAL: u8 = 1;
        const ARGUMENT: u8 = 2;
        const EXECUTABLE: u8 = 0x04;
        const REDIRECT: u8 = 0x08;
        const SUGGESTIONS: u8 = 0x10;
        const RESTRICTED: u8 = 0x20;
        // The nodes they may see, and the numbers these get.
        let mut shown = vec![0usize];
        let mut number = vec![usize::MAX; self.nodes.len()];
        number[0] = 0;
        let mut next = 0;
        while let Some(&at) = shown.get(next) {
            next += 1;
            for &c in &self.nodes[at].children {
                if self.nodes[c].level <= level && number[c] == usize::MAX {
                    number[c] = shown.len();
                    shown.push(c);
                }
            }
        }
        let mut packet = Writer::packet(clientbound::COMMANDS).varint(shown.len() as i32);
        for &at in &shown {
            let n = &self.nodes[at];
            let redirect = n.redirect.map(|r| number[r]).filter(|&r| r != usize::MAX);
            let asks = suggestions(n);
            let mut flags = match (&n.kind, at) {
                (_, 0) => 0,
                (None, _) => LITERAL,
                (Some(_), _) => ARGUMENT,
            };
            flags |= if n.executable { EXECUTABLE } else { 0 };
            flags |= if redirect.is_some() { REDIRECT } else { 0 };
            flags |= if asks.is_some() { SUGGESTIONS } else { 0 };
            flags |= if n.level > 0 { RESTRICTED } else { 0 };
            let children: Vec<usize> = n
                .children
                .iter()
                .map(|&c| number[c])
                .filter(|&c| c != usize::MAX)
                .collect();
            packet = packet.u8(flags).varint(children.len() as i32);
            for c in children {
                packet = packet.varint(c as i32);
            }
            if let Some(to) = redirect {
                packet = packet.varint(to as i32);
            }
            if at != 0 {
                packet = packet.string(&n.name);
            }
            if let Some(kind) = &n.kind {
                let id = command_argument::NAMES
                    .iter()
                    .position(|p| *p == n.parser)
                    .expect("parsers are in the registry");
                packet = kind.properties(packet.varint(id as i32));
            }
            if let Some(asks) = asks {
                packet = packet.string(asks);
            }
        }
        packet.varint(0) // the root is node 0
    }

    /// The first words of the commands someone of this level may use, and their syntax.
    pub fn help(&self, level: u8, only: Option<&str>) -> Vec<String> {
        let mut out = Vec::new();
        for &c in &self.nodes[0].children {
            let n = &self.nodes[c];
            if n.level > level || only.is_some_and(|o| o != n.name) {
                continue;
            }
            if let Some(to) = n.redirect {
                out.push(format!("/{} -> {}", n.name, self.nodes[to].name));
            } else if only.is_some() {
                self.lines(c, level, format!("/{}", n.name), &mut out);
            } else {
                out.push(self.usage(c, level));
            }
        }
        out
    }

    fn usage(&self, at: usize, level: u8) -> String {
        let n = &self.nodes[at];
        let mut next: Vec<String> = n
            .children
            .iter()
            .filter(|&&c| self.nodes[c].level <= level && !self.nodes[c].extra)
            .map(|&c| self.word(c))
            .collect();
        next.dedup();
        let next = match (&next[..], n.executable) {
            ([], _) => String::new(),
            ([one], true) => format!(" [{one}]"),
            ([one], false) => format!(" {one}"),
            (many, true) => format!(" [{}]", many.join("|")),
            (many, false) => format!(" ({})", many.join("|")),
        };
        format!("/{}{next}", n.name)
    }

    fn word(&self, at: usize) -> String {
        let n = &self.nodes[at];
        match n.kind {
            Some(_) => format!("<{}>", n.name),
            None => n.name.clone(),
        }
    }

    fn lines(&self, at: usize, level: u8, so_far: String, out: &mut Vec<String>) {
        /// Enough to fill the chat.
        const MOST: usize = 40;
        if out.len() >= MOST {
            return;
        }
        let n = &self.nodes[at];
        if n.executable || n.redirect.is_some() {
            out.push(match n.redirect {
                Some(_) => format!("{so_far} ..."),
                None => so_far.clone(),
            });
        }
        for &c in &n.children {
            if self.nodes[c].level <= level && !self.nodes[c].extra {
                self.lines(c, level, format!("{so_far} {}", self.word(c)), out);
            }
        }
    }
}

/// Whether a suggestion goes on from what was typed, as vanilla sees it: the start of the
/// whole or of any part of it.
fn fits_typed(text: &str, typed: &str) -> bool {
    let (text, typed) = (text.to_lowercase(), typed.to_lowercase());
    text.starts_with(&typed)
        || text
            .match_indices(['.', '_', '/', ':'])
            .any(|(i, _)| text[i + 1..].starts_with(&typed))
}

struct Walk<'a> {
    tree: &'a Tree,
    line: &'a str,
    level: u8,
    looks: &'a mut u32,
    /// The error furthest into the line.
    worst: Option<Fail>,
}

impl Walk<'_> {
    fn blame(&mut self, fail: Fail) {
        let at = |f: &Option<Fail>| f.as_ref().map(|f| f.at.unwrap_or(0));
        let new = Some(fail);
        if at(&new) > at(&self.worst) {
            self.worst = new;
        }
    }

    /// Goes on from `node` at byte `at`. Returns where the command ends and the node the
    /// next one starts from, if there is one.
    fn down(
        &mut self,
        node: usize,
        at: usize,
        steps: &mut Vec<(usize, usize, usize)>,
    ) -> Option<(usize, Option<usize>)> {
        let tree = self.tree;
        let line = self.line;
        let word = Cursor { text: line, at }.until_space();
        let children = &tree.nodes[node].children;
        let allowed = |c: &usize| tree.nodes[*c].level <= self.level;
        let literal = children
            .iter()
            .copied()
            .find(|&c| tree.nodes[c].kind.is_none() && tree.nodes[c].name == word && allowed(&c));
        let candidates: Vec<usize> = match literal {
            Some(c) => vec![c],
            None => children
                .iter()
                .copied()
                .filter(|&c| tree.nodes[c].kind.is_some() && allowed(&c))
                .collect(),
        };
        if candidates.is_empty() {
            self.blame(match node {
                0 => unknown_command(at),
                _ => unknown_argument(at),
            });
        }
        for c in candidates {
            *self.looks += 1;
            if *self.looks > MAX_LOOKS {
                return None;
            }
            let n = &tree.nodes[c];
            let mut cursor = Cursor { text: line, at };
            if let Some(kind) = &n.kind {
                if let Err(e) = kind.read(&mut cursor) {
                    self.blame(e.at(at));
                    continue;
                }
            } else {
                cursor.at += n.name.len();
            }
            if !cursor.is_done() && cursor.peek() != Some(' ') {
                self.blame(cursor.fail(
                    "command.expected.separator",
                    "Expected whitespace to end one argument, but found trailing data",
                    Vec::new(),
                ));
                continue;
            }
            steps.push((c, at, cursor.at));
            // One space at the very end is no argument.
            let over = cursor.is_done() || cursor.rest() == " ";
            if over {
                if n.executable {
                    return Some((line.len(), None));
                }
                self.blame(unknown_command(cursor.at));
            } else if let Some(next) = n.redirect {
                return Some((cursor.at, Some(next)));
            } else if n.children.is_empty() {
                self.blame(unknown_argument(cursor.at + 1));
            } else if let Some(found) = self.down(c, cursor.at + 1, steps) {
                return Some(found);
            }
            steps.pop();
        }
        None
    }
}

/// Where a client gets the suggestions of an argument from, unless its parser knows.
fn suggestions(n: &Node) -> Option<&'static str> {
    let kind = n.kind.as_ref()?;
    match (kind, n.name.as_str()) {
        (Kind::Other(p), "sound") if p == "resource_location" => Some("minecraft:available_sounds"),
        (Kind::Resource(r, _), "entity") if r == "minecraft:entity_type" => {
            Some("minecraft:summonable_entities")
        }
        (Kind::Other(p), _) if matches!(p.as_str(), "resource_location" | "game_profile") => {
            Some("minecraft:ask_server")
        }
        (Kind::Word | Kind::Phrase, name) if name != "objective" && name != "team" => {
            Some("minecraft:ask_server")
        }
        (Kind::Greedy, "command" | "criterion") => Some("minecraft:ask_server"),
        (Kind::Other(p), "objective") if p == "objective" => Some("minecraft:ask_server"),
        (Kind::ScoreHolder { .. }, _) => Some("minecraft:ask_server"),
        _ => None,
    }
}

fn kind_of(parser: &str, props: &Value) -> Kind {
    let int = |key: &str, other: i32| props[key].as_i64().map_or(other, |v| v as i32);
    let float = |key: &str, other: f64| props[key].as_f64().unwrap_or(other);
    let registry = || props["registry"].as_str().unwrap_or_default().to_owned();
    match parser {
        "brigadier:bool" => Kind::Bool,
        "brigadier:integer" => Kind::Int(int("min", i32::MIN), int("max", i32::MAX)),
        "brigadier:float" => Kind::Float(
            float("min", f64::from(f32::MIN)) as f32,
            float("max", f64::from(f32::MAX)) as f32,
        ),
        "brigadier:double" => Kind::Double(float("min", f64::MIN), float("max", f64::MAX)),
        "brigadier:string" => match props["type"].as_str() {
            Some("word") => Kind::Word,
            Some("phrase") => Kind::Phrase,
            _ => Kind::Greedy,
        },
        "minecraft:entity" => Kind::Entity {
            single: props["amount"] == "single",
            players: props["type"] == "players",
        },
        "minecraft:score_holder" => Kind::ScoreHolder {
            many: props["amount"] == "multiple",
        },
        "minecraft:time" => Kind::Time(int("min", 0)),
        "minecraft:resource" | "minecraft:resource_key" | "minecraft:resource_selector" => {
            Kind::Resource(registry(), false)
        }
        "minecraft:resource_or_tag" | "minecraft:resource_or_tag_key" => {
            Kind::Resource(registry(), true)
        }
        other => Kind::Other(other.trim_start_matches("minecraft:").to_owned()),
    }
}

/// Everything in a registry, or nothing for those Levitas has no list of.
pub fn registry_names(registry: &str) -> Vec<&'static str> {
    static JSON_KEYS: LazyLock<[Vec<&'static str>; 3]> = LazyLock::new(|| {
        let keys = |json: &'static str| -> Vec<&'static str> {
            let all: serde_json::Map<String, Value> =
                serde_json::from_str(json).unwrap_or_default();
            all.keys().map(|k| &*k.clone().leak()).collect()
        };
        [
            keys(levitas_registry::STRUCTURES_JSON),
            keys(levitas_registry::ADVANCEMENTS_JSON),
            keys(levitas_registry::RECIPES_JSON),
        ]
    });
    match registry {
        "minecraft:entity_type" => levitas_registry::entity_type::NAMES.to_vec(),
        "minecraft:mob_effect" => levitas_registry::mob_effect::NAMES.to_vec(),
        "minecraft:attribute" => levitas_registry::attribute::NAMES.to_vec(),
        "minecraft:point_of_interest_type" => levitas_registry::point_of_interest::NAMES.to_vec(),
        "minecraft:worldgen/structure" => JSON_KEYS[0].clone(),
        "minecraft:advancement" => JSON_KEYS[1].clone(),
        "minecraft:recipe" => JSON_KEYS[2].clone(),
        other => SyncedRegistry::get(other).map_or(Vec::new(), |r| r.entries.to_vec()),
    }
}

/// Reads `a..b`, `a..`, `..b` or `a`.
pub fn read_range(c: &mut Cursor, whole: bool) -> Parsed<(Option<f64>, Option<f64>)> {
    let start = c.at;
    let bad = |at| {
        Fail::new(
            "argument.range.empty",
            "Expected value or range of values",
            Vec::new(),
        )
        .at(at)
    };
    let number = |c: &mut Cursor| -> Parsed<Option<f64>> {
        let at = c.at;
        let rest = c.rest();
        // A dot belongs to the number unless another follows.
        let mut end = 0;
        for (i, ch) in rest.char_indices() {
            let dot = ch == '.' && !whole && !rest[i + 1..].starts_with('.');
            if ch.is_ascii_digit() || (ch == '-' && i == 0) || dot {
                end = i + 1;
            } else {
                break;
            }
        }
        if end == 0 {
            return Ok(None);
        }
        c.at += end;
        let v = if whole {
            rest[..end].parse::<i32>().ok().map(f64::from)
        } else {
            rest[..end].parse::<f64>().ok().filter(|v| v.is_finite())
        };
        v.map(Some).ok_or_else(|| bad(at))
    };
    let from = number(c)?;
    let to = if c.eat("..") { number(c)? } else { from };
    if from.is_none() && to.is_none() {
        return Err(bad(start));
    }
    if from.zip(to).is_some_and(|(a, b)| a > b) {
        return Err(Fail::new(
            "argument.range.swapped",
            "Min cannot be bigger than max",
            Vec::new(),
        )
        .at(start));
    }
    Ok((from, to))
}

/// Reads one coordinate: `12`, `-3.5`, `~`, `~2` or `^1`.
fn read_coordinate(c: &mut Cursor, whole: bool) -> Parsed<char> {
    let kind = match c.peek() {
        Some(k @ ('~' | '^')) => {
            c.next();
            k
        }
        _ => ' ',
    };
    if kind != ' ' && matches!(c.peek(), None | Some(' ')) {
        return Ok(kind);
    }
    if whole && kind == ' ' {
        c.int()
            .map_err(|e| match c.is_done() || c.peek() == Some(' ') {
                true => Fail::new(
                    "argument.pos.missing.int",
                    "Expected a block position",
                    Vec::new(),
                )
                .at(c.at),
                false => e,
            })?;
        if c.peek() == Some('.') {
            return Err(c.fail(
                "argument.pos.missing.int",
                "Expected a block position",
                Vec::new(),
            ));
        }
    } else {
        c.double()?;
    }
    Ok(kind)
}

/// Reads `n` coordinates with a space between them.
fn read_coordinates(c: &mut Cursor, n: usize, whole: bool, local: bool) -> Parsed<()> {
    let start = c.at;
    let mut kinds = String::new();
    for i in 0..n {
        if i > 0 && !c.eat(" ") {
            let (key, english) = match n {
                3 => (
                    "argument.pos3d.incomplete",
                    "Incomplete (expected 3 coordinates)",
                ),
                _ => (
                    "argument.pos2d.incomplete",
                    "Incomplete (expected 2 coordinates)",
                ),
            };
            return Err(Fail::new(key, english, Vec::new()).at(start));
        }
        kinds.push(read_coordinate(c, whole)?);
    }
    let carets = kinds.matches('^').count();
    if carets > 0 && (carets < n || !local) {
        return Err(Fail::new(
            "argument.pos.mixed",
            "Cannot mix world & local coordinates (everything must either use ^ or not)",
            Vec::new(),
        )
        .at(start));
    }
    Ok(())
}

fn one_of(c: &mut Cursor, words: &[&str], key: &str, english: &str) -> Parsed<()> {
    let start = c.at;
    let word = c.word();
    if words.contains(&word) {
        return Ok(());
    }
    c.at = start;
    Err(c.fail(key, english, vec![word.into()]))
}

/// Skips `[...]` or `{...}` with everything in it.
fn skip_brackets(c: &mut Cursor) -> Parsed<()> {
    let mut open = Vec::new();
    while let Some(next) = c.peek() {
        match next {
            '"' | '\'' => {
                c.string()?;
                continue;
            }
            '[' => open.push(']'),
            '{' => open.push('}'),
            ']' | '}' => {
                if open.pop() != Some(next) {
                    break;
                }
                if open.is_empty() {
                    c.next();
                    return Ok(());
                }
            }
            _ => {}
        }
        c.next();
    }
    Err(c.fail("parsing.expected", "Expected '%s'", vec!["]".into()]))
}

/// Reads a block: `stone`, `oak_stairs[facing=north]{...}`, or `#logs` if tags will do.
fn read_block(c: &mut Cursor, tags: bool) -> Parsed<()> {
    let start = c.at;
    if tags && c.eat("#") {
        let tag = c.id()?;
        let known = levitas_registry::TagRegistry::get("minecraft:block")
            .is_some_and(|t| t.tags.iter().any(|(name, _)| *name == tag));
        if !known {
            return Err(Fail::new(
                "arguments.block.tag.unknown",
                "Unknown block tag '%s'",
                vec![tag.into()],
            )
            .at(start));
        }
        if c.peek() == Some('[') {
            skip_brackets(c)?;
        }
    } else {
        let id = c.id()?;
        let info = BlockInfo::by_name(&id).ok_or_else(|| {
            Fail::new(
                "argument.block.id.invalid",
                "Unknown block type '%s'",
                vec![id.as_str().into()],
            )
            .at(start)
        })?;
        if c.eat("[") {
            let mut seen: Vec<&str> = Vec::new();
            loop {
                c.skip_space();
                if c.eat("]") {
                    break;
                }
                let at = c.at;
                let key = c.string()?;
                let about = |key: &str, english: &str, more: Vec<Text>| {
                    let mut with = vec![Text::from(info.name)];
                    with.extend(more);
                    Fail::new(key, english, with)
                };
                let Some((name, values)) = info.properties.iter().find(|(k, _)| *k == key) else {
                    return Err(about(
                        "argument.block.property.unknown",
                        "Block %s does not have property '%s'",
                        vec![key.into()],
                    )
                    .at(at));
                };
                if seen.contains(name) {
                    return Err(about(
                        "argument.block.property.duplicate",
                        "Property '%2$s' can only be set once for block %1$s",
                        vec![key.into()],
                    )
                    .at(at));
                }
                seen.push(name);
                c.skip_space();
                c.expect('=')?;
                c.skip_space();
                let at = c.at;
                let value = c.string()?;
                if !values.contains(&value.as_str()) {
                    return Err(about(
                        "argument.block.property.invalid",
                        "Block %s does not accept '%s' for %s property",
                        vec![value.into(), key.into()],
                    )
                    .at(at));
                }
                c.skip_space();
                if !c.eat(",") && c.peek() != Some(']') {
                    return Err(c.fail(
                        "argument.block.property.unclosed",
                        "Expected closing ] for block state properties",
                        Vec::new(),
                    ));
                }
            }
        }
    }
    if c.peek() == Some('{') {
        c.compound()?;
    }
    Ok(())
}

/// Reads an item with its components, or a test of items.
fn read_item(c: &mut Cursor, predicate: bool) -> Parsed<()> {
    let used = if predicate {
        crate::item_syntax::item_predicate(c.rest()).map(|(_, used)| used)
    } else {
        crate::item_syntax::item_stack(c.rest()).map(|(_, used)| used)
    };
    let start = c.at;
    c.at += used.map_err(|e| Fail {
        at: e.at.map(|at| start + at),
        ..e
    })?;
    Ok(())
}

pub const DISPLAY_SLOTS: [&str; 3] = ["list", "sidebar", "below_name"];
pub const OPERATIONS: [&str; 9] = ["=", "+=", "-=", "*=", "/=", "%=", "<", ">", "><"];
const MODES: [&str; 4] = ["survival", "creative", "adventure", "spectator"];
pub const SHORT_MODES: [&str; 8] = ["s", "c", "a", "sp", "0", "1", "2", "3"];
const HEIGHTMAPS: [&str; 4] = [
    "world_surface",
    "motion_blocking",
    "motion_blocking_no_leaves",
    "ocean_floor",
];

impl Kind {
    /// Reads an argument of this kind, or says what is wrong with it.
    fn read(&self, c: &mut Cursor) -> Parsed<()> {
        let start = c.at;
        let within = |low: bool, high: bool, what: &str, v: Text, min: Text, max: Text| {
            let bound = if low {
                ("low", "less", min)
            } else {
                ("big", "more", max)
            };
            (low || high).then(|| {
                Fail::new(
                    &format!("argument.{what}.{}", bound.0),
                    &format!("{what} must not be {} than %s, found %s", bound.1),
                    vec![bound.2, v],
                )
                .at(start)
            })
        };
        let check = |fail: Option<Fail>| fail.map_or(Ok(()), Err);
        match self {
            Kind::Bool => c.bool().map(drop),
            Kind::Int(min, max) => {
                let v = c.int()?;
                check(within(
                    v < *min,
                    v > *max,
                    "integer",
                    v.into(),
                    (*min).into(),
                    (*max).into(),
                ))
            }
            Kind::Float(min, max) => {
                let v: f32 = c.number("float", "float")?;
                check(within(
                    v < *min,
                    v > *max,
                    "float",
                    v.into(),
                    (*min).into(),
                    (*max).into(),
                ))
            }
            Kind::Double(min, max) => {
                let v = c.double()?;
                check(within(
                    v < *min,
                    v > *max,
                    "double",
                    v.into(),
                    (*min).into(),
                    (*max).into(),
                ))
            }
            Kind::Word => match c.word() {
                "" => Err(unknown_argument(start)),
                _ => Ok(()),
            },
            Kind::Phrase => {
                let text = c.string()?;
                if text.is_empty() && c.at == start {
                    return Err(unknown_argument(start));
                }
                Ok(())
            }
            Kind::Greedy => {
                c.at = c.text.len();
                Ok(())
            }
            Kind::Entity { single, players } => {
                let s = Selector::read(c)?;
                if *single && !s.is_single() {
                    return Err(if *players {
                        Fail::new(
                            "argument.player.toomany",
                            "Only one player is allowed, but the provided selector allows more than one",
                            Vec::new(),
                        )
                    } else {
                        Fail::new(
                            "argument.entity.toomany",
                            "Only one entity is allowed, but the provided selector allows more than one",
                            Vec::new(),
                        )
                    }
                    .at(start));
                }
                if *players && !s.only_players() {
                    return Err(Fail::new(
                        "argument.player.entities",
                        "Only players may be affected by this command, but the provided selector includes entities",
                        Vec::new(),
                    )
                    .at(start));
                }
                Ok(())
            }
            Kind::ScoreHolder { many } => {
                if c.peek() == Some('@') {
                    let s = Selector::read(c)?;
                    if !*many && !s.is_single() {
                        return Err(Fail::new(
                            "argument.entity.toomany",
                            "Only one entity is allowed, but the provided selector allows more than one",
                            Vec::new(),
                        )
                        .at(start));
                    }
                    return Ok(());
                }
                if c.until_space().is_empty() {
                    return Err(unknown_argument(start));
                }
                Ok(())
            }
            Kind::Time(min) => {
                let v: f32 = c.number("float", "float")?;
                let ticks = ticks(v, c.word()).ok_or_else(|| {
                    Fail::new("argument.time.invalid_unit", "Invalid unit", Vec::new()).at(start)
                })?;
                if ticks < *min {
                    return Err(Fail::new(
                        "argument.time.tick_count_too_low",
                        "Tick count must not be less than %s, found %s",
                        vec![(*min).into(), ticks.into()],
                    )
                    .at(start));
                }
                Ok(())
            }
            Kind::Resource(registry, tags) => {
                let tag = *tags && c.eat("#");
                let id = c.id()?;
                let names = registry_names(registry);
                let known = if tag {
                    // Tags of structures are not among those Levitas reads.
                    levitas_registry::TagRegistry::get(registry)
                        .is_none_or(|t| t.tags.iter().any(|(name, _)| *name == id))
                } else {
                    names.is_empty() || names.contains(&id.as_str())
                };
                if known {
                    return Ok(());
                }
                Err(Fail::new(
                    "argument.resource.not_found",
                    "Can't find element '%s' of type '%s'",
                    vec![id.into(), registry.as_str().into()],
                )
                .at(start))
            }
            Kind::Other(parser) => read_other(parser, c),
        }
    }

    fn examples(&self) -> Vec<String> {
        let owned = |list: &[&str]| list.iter().map(|&s| s.to_owned()).collect();
        match self {
            Kind::Bool => owned(&["true", "false"]),
            Kind::Entity { players, .. } => {
                let mut all = vec!["@a", "@p", "@r", "@s"];
                if !players {
                    all.extend(["@e", "@n"]);
                }
                owned(&all)
            }
            Kind::Resource(registry, tags) => {
                let mut all: Vec<String> = owned(&registry_names(registry));
                if let (true, Some(t)) = (*tags, levitas_registry::TagRegistry::get(registry)) {
                    all.extend(t.tags.iter().map(|(name, _)| format!("#{name}")));
                }
                all
            }
            Kind::Other(p) => match p.as_str() {
                "gamemode" => owned(&MODES),
                "dimension" => super::dimension::Dimension::ALL
                    .iter()
                    .map(|d| d.name().to_owned())
                    .collect(),
                "entity_anchor" => owned(&["eyes", "feet"]),
                "heightmap" => owned(&HEIGHTMAPS),
                "operation" => owned(&OPERATIONS),
                "swing_animation" => owned(&["none", "stab", "whack"]),
                "team_color" => owned(&COLORS),
                "template_mirror" => owned(&["front_back", "left_right", "none"]),
                "template_rotation" => {
                    owned(&["180", "clockwise_90", "counterclockwise_90", "none"])
                }
                "scoreboard_slot" => {
                    let teams = COLORS.iter().map(|c| format!("sidebar.team.{c}"));
                    DISPLAY_SLOTS
                        .iter()
                        .map(|&s| s.to_owned())
                        .chain(teams)
                        .collect()
                }
                "item_stack" => levitas_registry::ITEMS
                    .iter()
                    .skip(1)
                    .map(|i| i.name.to_owned())
                    .collect(),
                "block_state" | "block_predicate" => levitas_registry::BLOCKS
                    .iter()
                    .map(|b| b.name.to_owned())
                    .collect(),
                "objective_criteria" => super::scoreboard::simple_criteria(),
                "particle" => owned(levitas_registry::particle::NAMES),
                "item_slot" | "slot_source" => super::slots::names(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn properties(&self, w: Writer) -> Writer {
        match self {
            Kind::Int(min, max) => {
                let flags = u8::from(*min != i32::MIN) | u8::from(*max != i32::MAX) << 1;
                let w = w.u8(flags);
                let w = if flags & 1 != 0 { w.i32(*min) } else { w };
                if flags & 2 != 0 {
                    w.i32(*max)
                } else {
                    w
                }
            }
            Kind::Float(min, max) => {
                let flags = u8::from(*min != f32::MIN) | u8::from(*max != f32::MAX) << 1;
                let w = w.u8(flags);
                let w = if flags & 1 != 0 { w.f32(*min) } else { w };
                if flags & 2 != 0 {
                    w.f32(*max)
                } else {
                    w
                }
            }
            Kind::Double(min, max) => {
                let flags = u8::from(*min != f64::MIN) | u8::from(*max != f64::MAX) << 1;
                let w = w.u8(flags);
                let w = if flags & 1 != 0 { w.f64(*min) } else { w };
                if flags & 2 != 0 {
                    w.f64(*max)
                } else {
                    w
                }
            }
            Kind::Word => w.varint(0),
            Kind::Phrase => w.varint(1),
            Kind::Greedy => w.varint(2),
            Kind::Entity { single, players } => w.u8(u8::from(*single) | u8::from(*players) << 1),
            Kind::ScoreHolder { many } => w.u8(u8::from(*many)),
            Kind::Time(min) => w.i32(*min),
            Kind::Resource(registry, _) => w.string(registry),
            Kind::Bool | Kind::Other(_) => w,
        }
    }
}

/// A time such as `5`, `2s` or `0.5d` in ticks.
fn ticks(v: f32, unit: &str) -> Option<i32> {
    let each = match unit {
        "" | "t" => 1.0,
        "s" => 20.0,
        "d" => 24_000.0,
        _ => return None,
    };
    Some((v * each).round() as i32)
}

/// The ticks of a time argument that was read before.
pub fn time_of(text: &str) -> i32 {
    let mut c = Cursor::new(text);
    let v = c.number("float", "float").unwrap_or(0.0);
    ticks(v, c.word()).unwrap_or(0)
}

fn read_other(parser: &str, c: &mut Cursor) -> Parsed<()> {
    let start = c.at;
    match parser {
        "block_pos" => read_coordinates(c, 3, true, true),
        "column_pos" => read_coordinates(c, 2, true, false),
        "vec3" => read_coordinates(c, 3, false, true),
        "vec2" => read_coordinates(c, 2, false, false),
        "rotation" => read_coordinates(c, 2, false, false),
        "block_state" => read_block(c, false),
        "block_predicate" => read_block(c, true),
        "item_stack" => read_item(c, false),
        "item_predicate" => read_item(c, true),
        "nbt_path" => Path::read(c).map(drop),
        "nbt_compound_tag" => c.compound().map(drop),
        "nbt_tag" => c.tag().map(drop),
        // Plain words will do too, to the end of the line, where vanilla wants quotes.
        "component" if c.peek().is_some_and(|f| !"{[\"'".contains(f)) => {
            c.at = c.text.len();
            Ok(())
        }
        "component" | "style" => {
            let tag = c.tag()?;
            let bad = |e: String| {
                Fail::new(
                    "argument.component.invalid",
                    "Invalid chat component: %s",
                    vec![e.into()],
                )
                .at(start)
            };
            let tag = match (parser, tag) {
                ("style", levitas_nbt::Tag::Compound(s)) => {
                    levitas_nbt::Tag::Compound(s.with("text", ""))
                }
                (_, tag) => tag,
            };
            Text::from_tag(&tag).map(drop).map_err(bad)
        }
        "message" => {
            c.at = c.text.len();
            Ok(())
        }
        // The short names and numbers of old are Levitas's.
        "gamemode" => one_of(
            c,
            &[&MODES[..], &SHORT_MODES].concat(),
            "argument.gamemode.invalid",
            "Unknown game mode: %s",
        ),
        "dimension" => {
            let id = c.id()?;
            match super::dimension::Dimension::from_name(&id) {
                Some(_) => Ok(()),
                None => Err(Fail::new(
                    "argument.dimension.invalid",
                    "Unknown dimension '%s'",
                    vec![id.into()],
                )
                .at(start)),
            }
        }
        "entity_anchor" => one_of(
            c,
            &["eyes", "feet"],
            "argument.anchor.invalid",
            "Invalid entity anchor position %s",
        ),
        "heightmap" => one_of(
            c,
            &HEIGHTMAPS,
            "argument.enum.invalid",
            "Invalid value \"%s\"",
        ),
        "swing_animation" => one_of(
            c,
            &["none", "whack", "stab"],
            "argument.enum.invalid",
            "Invalid value \"%s\"",
        ),
        "team_color" => one_of(c, &COLORS, "argument.color.invalid", "Unknown color '%s'"),
        "template_mirror" => one_of(
            c,
            &["none", "left_right", "front_back"],
            "argument.enum.invalid",
            "Invalid value \"%s\"",
        ),
        "template_rotation" => one_of(
            c,
            &["none", "clockwise_90", "180", "counterclockwise_90"],
            "argument.enum.invalid",
            "Invalid value \"%s\"",
        ),
        "hex_color" => {
            let word = c.word();
            let fine = matches!(word.len(), 3 | 6) && word.bytes().all(|b| b.is_ascii_hexdigit());
            if fine {
                return Ok(());
            }
            Err(Fail::new(
                "argument.hexcolor.invalid",
                "Invalid hex color code '%s'",
                vec![word.into()],
            )
            .at(start))
        }
        "swizzle" => {
            let word = c.until_space();
            let fine = !word.is_empty()
                && word.chars().all(|ch| "xyz".contains(ch))
                && word.char_indices().all(|(i, ch)| !word[..i].contains(ch));
            if fine {
                return Ok(());
            }
            Err(Fail::new(
                "arguments.swizzle.invalid",
                "Invalid swizzle, expected combination of 'x', 'y' and 'z'",
                Vec::new(),
            )
            .at(start))
        }
        "int_range" => read_range(c, true).map(drop),
        "float_range" => read_range(c, false).map(drop),
        "operation" => {
            let word = c.until_space();
            if OPERATIONS.contains(&word) {
                return Ok(());
            }
            Err(Fail::new(
                "arguments.operation.invalid",
                "Invalid operation",
                Vec::new(),
            )
            .at(start))
        }
        "scoreboard_slot" => {
            let word = c.word();
            let team = word
                .strip_prefix("sidebar.team.")
                .is_some_and(|t| COLORS.contains(&t));
            if team || DISPLAY_SLOTS.contains(&word) {
                return Ok(());
            }
            Err(Fail::new(
                "argument.scoreboardDisplaySlot.invalid",
                "Unknown display slot '%s'",
                vec![word.into()],
            )
            .at(start))
        }
        "objective_criteria" => {
            let word = c.until_space();
            if super::scoreboard::is_criterion(word) {
                return Ok(());
            }
            Err(Fail::new(
                "argument.criteria.invalid",
                "Unknown criterion '%s'",
                vec![word.into()],
            )
            .at(start))
        }
        "objective" | "team" => match c.word() {
            "" => Err(unknown_argument(start)),
            _ => Ok(()),
        },
        "item_slot" | "slot_source" => super::slots::read(c, parser == "slot_source"),
        "particle" => {
            let id = c.id()?;
            if !levitas_registry::particle::NAMES.contains(&id.as_str()) {
                return Err(Fail::new(
                    "particle.notFound",
                    "Unknown particle: %s",
                    vec![id.into()],
                )
                .at(start));
            }
            if c.peek() == Some('{') {
                c.compound()?;
            }
            Ok(())
        }
        "function" => {
            c.eat("#");
            c.id().map(drop)
        }
        "game_profile" => {
            if c.peek() == Some('@') {
                return Selector::read(c).map(drop);
            }
            match c.until_space() {
                "" => Err(unknown_argument(start)),
                _ => Ok(()),
            }
        }
        "uuid" => {
            let word = c.word();
            match crate::snbt::parse_uuid(word) {
                Some(_) => Ok(()),
                None => {
                    Err(Fail::new("argument.uuid.invalid", "Invalid UUID", Vec::new()).at(start))
                }
            }
        }
        // A name, or the thing itself written out.
        "loot_table"
        | "loot_predicate"
        | "loot_modifier"
        | "dialog"
        | "context_int_provider"
        | "context_float_provider" => match c.peek() {
            Some('{' | '[') => c.tag().map(drop),
            Some(d) if parser.starts_with("context") && (d.is_ascii_digit() || d == '-') => {
                c.double().map(drop)
            }
            _ => c.id().map(drop),
        },
        // `resource_location`, `resource_key` and the rest are names.
        _ => {
            let at = c.at;
            let word = c.until_space();
            match full_id(word) {
                Some(_) => Ok(()),
                None => {
                    c.at = at;
                    Err(c.fail("argument.id.invalid", "Invalid ID", Vec::new()))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(line: &str) -> String {
        match TREE.parse(line, 4) {
            Ok(c) => c
                .parts
                .iter()
                .map(|p| p.path.as_str())
                .collect::<Vec<_>>()
                .join(" / "),
            Err(e) => format!("{} @{}", e.text.plain(), e.at.unwrap()),
        }
    }

    #[test]
    fn a_long_line_is_completed_by_where_it_got_to() {
        let seen = std::cell::RefCell::new(Vec::new());
        let line = format!("execute {}as ", "as @a ".repeat(50));
        TREE.complete(&line, 4, &|path, _| {
            seen.borrow_mut().push(path.to_owned());
            Vec::new()
        });
        let last = seen.borrow().last().cloned();
        assert_eq!(last.as_deref(), Some("execute as targets"));
    }

    /// Counts the nodes below a node of the report.
    fn count(json: &Value) -> usize {
        let children = json["children"].as_object();
        1 + children.map_or(0, |c| c.values().map(count).sum())
    }

    #[test]
    fn the_tree_is_vanillas_but_for_what_is_listed() {
        let json: Value = serde_json::from_str(levitas_registry::COMMANDS_JSON).unwrap();
        fn same(tree: &Tree, at: usize, json: &Value, path: &str, missing: &mut Vec<String>) {
            for (name, child) in json["children"].as_object().into_iter().flatten() {
                let is_argument = child["type"] == "argument";
                let found = tree.nodes[at].children.iter().copied().find(|&c| {
                    tree.nodes[c].name == *name && tree.nodes[c].kind.is_some() == is_argument
                });
                let path = format!("{path} {name}");
                match found {
                    Some(c) => {
                        let n = &tree.nodes[c];
                        assert!(!n.extra, "{path}");
                        assert_eq!(n.executable, child["executable"] == true, "{path}");
                        same(tree, c, child, &path, missing);
                    }
                    None => missing.push(path.trim().to_owned()),
                }
            }
        }
        let mut missing = Vec::new();
        same(&TREE, 0, &json, "", &mut missing);
        missing.sort();
        assert_eq!(missing, LEFT_OUT);
        assert!(count(&json) > 2_000);
    }

    #[test]
    fn lines_are_read_into_paths_and_arguments() {
        assert_eq!(path("give @a stone 3"), "give <targets> <item> <count>");
        assert_eq!(path("give diamond 5"), "give <item> <count>");
        assert_eq!(path("give diamond"), "give <item>");
        assert_eq!(path("xp add 10 levels"), "experience add <amount> levels");
        assert_eq!(path("tp 1 2 3"), "teleport <location>");
        assert_eq!(path("tp Ben"), "teleport <destination>");
        assert_eq!(
            path("tp @s ~ ~1 ~ facing entity @p eyes"),
            "teleport <targets> <location> facing entity <facingEntity> <facingAnchor>"
        );
        assert_eq!(
            path("execute as @a at @s if block ~ ~-1 ~ stone run say hi there"),
            "execute as <targets> / execute at <targets> / execute if block <pos> <block> / execute run / say <message>"
        );
        assert_eq!(path("w Ben hi"), "msg <targets> <message>");
        assert_eq!(
            path("effect give poison 60 4"),
            "effect give <effect> <seconds> <amplifier>"
        );
        let c = TREE
            .parse(
                "give @a[limit=1, name=\"a b\"] stone[custom_data={y:']'}] 3",
                2,
            )
            .unwrap();
        assert_eq!(c.parts[0].args[0].1, "@a[limit=1, name=\"a b\"]");
        assert_eq!(c.parts[0].args[1].1, "stone[custom_data={y:']'}]");
    }

    #[test]
    fn errors_are_where_vanilla_shows_them() {
        for (line, error) in [
            (
                "nope",
                "Unknown or incomplete command, see below for error @0",
            ),
            ("", "Unknown or incomplete command, see below for error @0"),
            (
                "time set",
                "Unknown or incomplete command, see below for error @8",
            ),
            (
                "give @a stoneX",
                "Expected whitespace to end one argument, but found trailing data @13",
            ),
            ("give @a nope", "Unknown item 'minecraft:nope' @8"),
            (
                "give @a stone 0",
                "integer must not be less than 1, found 0 @14",
            ),
            ("setblock 1 2 stone", "Expected integer @13"),
            (
                "setblock 1 2 3 oak_log[axis=q]",
                "Block minecraft:oak_log does not accept 'q' for axis property @28",
            ),
            ("gamemode wizard", "Unknown game mode: wizard @9"),
            ("kill @x", "Unknown selector type '@x' @5"),
            (
                "execute if score a",
                "Unknown or incomplete command, see below for error @18",
            ),
            ("seed 5", "Incorrect argument for command @5"),
        ] {
            assert_eq!(path(line), error, "{line}");
        }
        // Nobody learns of commands they may not use.
        assert!(TREE.parse("op Ben", 2).is_err());
        assert!(TREE.parse("op Ben", 3).is_ok());
        assert!(TREE.parse("kill", 0).is_err());
        assert!(TREE.parse("me waves", 0).is_ok());
        assert!(TREE.parse("random value 1..5", 0).is_ok());
        assert!(TREE.parse("random value 1..5 a:b", 0).is_err());
    }

    #[test]
    fn unfinished_lines_are_completed() {
        let more = |_: &str, n: &Node| match n.name.as_str() {
            "targets" => vec!["Ben".to_owned()],
            _ => Vec::new(),
        };
        let done = |line: &str, level: u8| TREE.complete(line, level, &more);
        assert_eq!(done("gamem", 2), (0, vec!["gamemode".to_owned()]));
        assert_eq!(done("gamem", 0).1.len(), 0);
        let (at, all) = done("give @a diamond_sw", 2);
        assert_eq!((at, all), (8, vec!["minecraft:diamond_sword".to_owned()]));
        assert_eq!(done("kill B", 2), (5, vec!["Ben".to_owned()]));
        let (at, all) = done("execute as @a run time set ", 2);
        assert_eq!(at, 27);
        assert!(all.is_empty() || all.iter().all(|a| !a.is_empty()));
        assert!(done("weather ", 2).1.contains(&"rain".to_owned()));
    }

    #[test]
    fn any_line_is_read_without_a_panic() {
        let bits = [
            "execute",
            "as",
            "@e[",
            "]",
            "@s",
            "run",
            "if",
            "score",
            "a",
            "..",
            "~",
            "^",
            "{",
            "}",
            "\"",
            "é",
            "data",
            "modify",
            "storage",
            "x:y",
            "a.b[0]",
            "set",
            "value",
            " ",
            "  ",
            "-",
            "1",
            "return",
            "=",
            "!",
            ",",
            "team",
            "@a[scores={a=1..}]",
            "tag=",
            "\\",
            "#",
            "item",
        ];
        let mut rng = crate::rng::Rng::new(7);
        for _ in 0..20_000 {
            let mut line = String::new();
            for _ in 0..rng.below(12) {
                line.push_str(bits[rng.below(bits.len() as u32) as usize]);
                if rng.below(3) > 0 {
                    line.push(' ');
                }
            }
            let _ = TREE.parse(&line, 4);
            let _ = TREE.complete(&line, 4, &|_, _| Vec::new());
        }
        let long = format!("execute {}run seed", "as @s ".repeat(2_300));
        assert_eq!(TREE.parse(&long, 4).unwrap().parts.len(), 2_302);
        let _ = TREE.parse(&"return run ".repeat(2_900), 4);
        let _ = TREE.complete(&"execute if block ~ ~ ~ ".repeat(1_400), 4, &|_, _| {
            Vec::new()
        });
    }
}
