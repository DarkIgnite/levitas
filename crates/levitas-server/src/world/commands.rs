//! Commands, from the line someone typed to the module that carries it out.
//!
//! What a line may look like is in `grammar.rs`, how it runs in `command_runs.rs`, and
//! `/execute` and functions in `execute.rs` and `functions.rs`. Here a command is given to
//! the family it belongs to, each a module: `command_players.rs`, `command_world.rs`,
//! `command_board.rs`, `command_data.rs` and `admin.rs`. A family matches on the path the
//! line took through the grammar, such as `give <targets> <item> <count>`, and reads the
//! arguments from an [`Args`]. What a command returns is its result, which `/execute
//! store` and `/return run` use.

use levitas_nbt::{Compound, Tag};

use super::command_runs::Cx;
use super::grammar::{Command, Kind, Node, Part, TREE};
use super::orders::Source;
use super::selectors::{Found, Selector};
use super::*;
use crate::data_paths::Path;
use crate::snbt::{self, Cursor, Fail, Parsed};
use crate::text::Text;

/// The most suggestions sent at once.
const MAX_SUGGESTIONS: usize = 1000;
/// How many parts of one text the server fills in at most.
const MAX_FILLED: usize = 2000;

/// Shorthand for an error with its translation key.
pub(super) fn fail(key: &str, english: &str, with: Vec<Text>) -> Fail {
    Fail::new(key, english, with)
}

/// One command being run: who runs it, and what it says.
#[derive(Clone, Copy)]
pub(super) struct Args<'a> {
    pub cx: &'a Cx,
    pub src: &'a Source,
    pub part: &'a Part,
}

impl<'a> Args<'a> {
    pub fn path(&self) -> &'a str {
        &self.part.path
    }

    /// Whether this word is on the path.
    pub fn has(&self, word: &str) -> bool {
        self.part.path.split(' ').any(|w| w == word)
    }

    /// The last word of the path.
    pub fn last(&self) -> &'a str {
        self.part.path.rsplit(' ').next().unwrap_or_default()
    }

    /// The word after `word` on the path.
    pub fn after(&self, word: &str) -> &'a str {
        let mut words = self.part.path.split(' ').skip_while(|w| *w != word);
        words.nth(1).unwrap_or_default()
    }

    pub fn get(&self, name: &str) -> Option<&'a str> {
        let args = &self.part.args;
        args.iter()
            .rev()
            .find(|a| a.0 == name)
            .map(|a| a.1.as_str())
    }

    pub fn text(&self, name: &str) -> &'a str {
        self.get(name).unwrap_or_default()
    }

    /// A string argument without its quotes.
    pub fn string(&self, name: &str) -> String {
        let text = self.text(name);
        Cursor::new(text).string().unwrap_or(text.to_owned())
    }

    pub fn number<T: std::str::FromStr>(&self, name: &str) -> Option<T> {
        self.get(name)?.parse().ok()
    }

    pub fn int(&self, name: &str, other: i32) -> i32 {
        self.number(name).unwrap_or(other)
    }

    pub fn flag(&self, name: &str) -> bool {
        self.get(name) == Some("true")
    }

    pub fn ticks(&self, name: &str) -> i32 {
        super::grammar::time_of(self.text(name))
    }

    pub fn id(&self, name: &str) -> String {
        super::selectors::full_name(self.text(name))
    }

    pub fn component(&self, name: &str) -> Parsed<Text> {
        let text = self.text(name);
        if !text.starts_with(['{', '[', '"', '\'']) {
            return Ok(text.into());
        }
        let tag = snbt::parse(text)?;
        Text::from_tag(&tag).map_err(|e| {
            fail(
                "argument.component.invalid",
                "Invalid chat component: %s",
                vec![e.into()],
            )
        })
    }

    pub fn compound(&self, name: &str) -> Parsed<Compound> {
        Cursor::new(self.text(name)).compound()
    }

    pub fn nbt_path(&self, name: &str) -> Parsed<Option<Path>> {
        self.get(name).map(Path::parse).transpose()
    }

    pub fn position(&self, name: &str) -> Parsed<[f64; 3]> {
        let words: Vec<&str> = self.text(name).split(' ').collect();
        self.src
            .coordinates(&words)
            .map(|pos| super::orders::centred(pos, &words))
            .ok_or_else(|| {
                fail(
                    "argument.pos.missing.double",
                    "Expected a coordinate",
                    vec![],
                )
            })
    }

    pub fn block(&self, name: &str) -> Parsed<BlockPos> {
        let words: Vec<&str> = self.text(name).split(' ').collect();
        let pos = self
            .src
            .coordinates(&words)
            .filter(|p| p[0].abs() <= 3e7 && p[2].abs() <= 3e7 && p[1].abs() <= 2e7)
            .ok_or_else(|| {
                fail(
                    "argument.pos.outofworld",
                    "That position is out of this world!",
                    vec![],
                )
            })?;
        Ok(super::block_index::cell_of(pos))
    }

    /// Two coordinates, x and z.
    pub fn flat(&self, name: &str) -> Parsed<[f64; 2]> {
        let words: Vec<&str> = self.text(name).split(' ').collect();
        let at = |i: usize, own: f64| {
            words
                .get(i)
                .and_then(|w| super::orders::coordinate(w, own))
                .ok_or_else(|| {
                    fail(
                        "argument.pos.missing.double",
                        "Expected a coordinate",
                        vec![],
                    )
                })
        };
        Ok([at(0, self.src.pos[0])?, at(1, self.src.pos[2])?])
    }

    pub fn selector(&self, name: &str) -> Parsed<Selector> {
        Selector::read(&mut Cursor::new(self.get(name).unwrap_or("@s")))
    }

    /// Everyone and everything an argument picks; the one who runs the command if it is
    /// left out. Nobody at all is an error.
    pub async fn targets(&self, name: &str) -> Parsed<Vec<Found>> {
        let selector = self.selector(name)?;
        let found = self.cx.select(self.src, &selector).await?;
        if found.is_empty() {
            return Err(match selector.only_players() && !selector.is_oneself() {
                true => fail(
                    "argument.entity.notfound.player",
                    "No player was found",
                    vec![],
                ),
                false => fail(
                    "argument.entity.notfound.entity",
                    "No entity was found",
                    vec![],
                ),
            });
        }
        Ok(found)
    }

    /// The same, where only players will do.
    pub async fn players(&self, name: &str) -> Parsed<Vec<Found>> {
        let mut found = self.targets(name).await?;
        found.retain(|f| f.player);
        if found.is_empty() {
            return Err(fail(
                "permissions.requires.player",
                "A player is required to run this command here",
                vec![],
            ));
        }
        Ok(found)
    }

    pub async fn target(&self, name: &str) -> Parsed<Found> {
        Ok(self.targets(name).await?.swap_remove(0))
    }

    /// Names on the scoreboard: a selector's, everyone's with `*`, or just the name given.
    pub async fn holders(&self, name: &str) -> Parsed<Vec<(String, Text)>> {
        let word = self.get(name).unwrap_or("@s");
        if word == "*" {
            let all = self.cx.here(|w| w.board.lock().holders()).await;
            if all.is_empty() {
                return Err(fail(
                    "argument.scoreHolder.empty",
                    "No relevant score holders could be found",
                    vec![],
                ));
            }
            return Ok(all.into_iter().map(|h| (h.clone(), h.into())).collect());
        }
        if !word.starts_with('@') {
            // The UUID of an entity, and the name of a player as they write it.
            let named = Selector::read(&mut Cursor::new(word));
            let found = match named {
                Ok(s) => self.cx.select(self.src, &s).await?,
                Err(_) => Vec::new(),
            };
            return Ok(match found.first() {
                Some(f) => vec![(f.holder(), f.text.clone())],
                None => vec![(word.to_owned(), word.into())],
            });
        }
        let found = self.targets(name).await?;
        Ok(found.into_iter().map(|f| (f.holder(), f.text)).collect())
    }

    /// Tells what came of it.
    pub async fn say(&self, key: &str, english: &str, with: Vec<Text>) {
        self.cx.say(self.src, Text::tr(key, english, with)).await;
    }

    /// Tells it only to whoever asked.
    pub async fn answer(&self, key: &str, english: &str, with: Vec<Text>) {
        self.cx
            .whisper(self.src, Text::tr(key, english, with))
            .await;
    }

    /// Tells about one or many: `key.single` with the name, `key.multiple` with how many.
    pub async fn say_of(
        &self,
        key: [&str; 2],
        english: [&str; 2],
        who: &[Text],
        mut with: Vec<Text>,
        at: usize,
    ) {
        let i = usize::from(who.len() != 1);
        let whom = match who {
            [one] => one.clone(),
            many => many.len().into(),
        };
        with.insert(at.min(with.len()), whom);
        self.say(key[i], english[i], with).await;
    }

    /// A message argument, with its selectors replaced by whom they pick if the command
    /// may use any.
    pub async fn message(&self, name: &str) -> Parsed<Text> {
        let text = self.text(name);
        if self.src.level < 2 || !text.contains('@') {
            return Ok(text.into());
        }
        let mut parts: Vec<Text> = Vec::new();
        let (mut from, mut at) = (0, 0);
        while let Some(i) = text[at..].find('@') {
            let start = at + i;
            let mut c = Cursor { text, at: start };
            match Selector::read(&mut c) {
                Ok(s) => {
                    parts.push(text[from..start].into());
                    let found = self.cx.select(self.src, &s).await?;
                    parts.push(Text::list(found.into_iter().map(|f| f.text).collect()));
                    from = c.at;
                    at = c.at;
                }
                // An @ like any other, unless it was meant to be a selector.
                Err(e) if text[start + 1..].starts_with(|c: char| "parsen".contains(c)) => {
                    let after = text[start + 1..].chars().nth(1);
                    if after == Some('[') {
                        return Err(e);
                    }
                    at = start + 1;
                }
                Err(_) => at = start + 1,
            }
        }
        if parts.is_empty() {
            return Ok(text.into());
        }
        parts.push(text[from..].into());
        Ok(Text::joined(parts))
    }
}

/// Fills in what of a text only the server knows: scores, selectors and NBT. `viewer` is
/// whom `*` in a score means.
pub(super) async fn fill(cx: &Cx, src: &Source, text: Text, viewer: Option<&str>) -> Parsed<Text> {
    if !text.needs_filling() {
        return Ok(text);
    }
    let mut left = MAX_FILLED;
    let tag = fill_tag(cx, src, text.into_tag(), viewer, &mut left).await?;
    Ok(Text::saved(&tag))
}

type Filled<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = Parsed<Tag>> + Send + 'a>>;

fn fill_tag<'a>(
    cx: &'a Cx,
    src: &'a Source,
    tag: Tag,
    viewer: Option<&'a str>,
    left: &'a mut usize,
) -> Filled<'a> {
    // Texts are not nested deeper than `Text::from_tag` lets them.
    Box::pin(async move {
        if *left == 0 {
            return Ok(tag);
        }
        *left -= 1;
        let mut c = match tag {
            Tag::Compound(c) => c,
            Tag::List(list) => {
                let mut out = Vec::new();
                for t in list {
                    out.push(fill_tag(cx, src, t, viewer, left).await?);
                }
                return Ok(Tag::List(out));
            }
            other => return Ok(other),
        };
        for key in ["extra", "with", "separator"] {
            if let Some(t) = c.remove(key) {
                c.insert(key, fill_tag(cx, src, t, viewer, left).await?);
            }
        }
        if let Some(mut hover) = c.remove("hover_event") {
            if let Tag::Compound(h) = &mut hover {
                if h.str("action") == Some("show_text") {
                    if let Some(v) = h.remove("value") {
                        h.insert("value", fill_tag(cx, src, v, viewer, left).await?);
                    }
                }
            }
            c.insert("hover_event", hover);
        }
        let shown = if let Some(score) = c.compound("score").cloned() {
            c.remove("score");
            Some(score_text(cx, src, &score, viewer).await?)
        } else if let Some(word) = c.str("selector").map(str::to_owned) {
            c.remove("selector");
            let selector = Selector::read(&mut Cursor::new(&word))?;
            let found = cx.select(src, &selector).await?;
            let names = found.into_iter().map(|f| f.text).collect();
            Some(joined_with(names, c.remove("separator")))
        } else if c.str("nbt").is_some() {
            Some(nbt_text(cx, src, &mut c).await?)
        } else {
            None
        };
        if let Some(shown) = shown {
            // It goes first, before what the text has as `extra`, in the text's format.
            let mut extra = vec![shown.into_tag()];
            if let Some(Tag::List(more)) = c.remove("extra") {
                extra.extend(more);
            }
            c.insert("text", "");
            c.insert("extra", extra);
        }
        Ok(Tag::Compound(c))
    })
}

fn joined_with(parts: Vec<Text>, separator: Option<Tag>) -> Text {
    let separator = separator
        .map(|t| Text::saved(&t))
        .unwrap_or_else(|| Text::from(", ").with("color", "gray"));
    let mut out = Vec::new();
    for part in parts {
        if !out.is_empty() {
            out.push(separator.clone());
        }
        out.push(part);
    }
    match out.len() {
        1 => out.remove(0),
        _ => Text::joined(out),
    }
}

async fn score_text(cx: &Cx, src: &Source, score: &Compound, viewer: Option<&str>) -> Parsed<Text> {
    let name = score.str("name").unwrap_or_default().to_owned();
    let objective = score.str("objective").unwrap_or_default().to_owned();
    let holder = if name == "*" {
        viewer.map(str::to_owned).or_else(|| src.holder())
    } else if name.starts_with('@') {
        let selector = Selector::read(&mut Cursor::new(&name))?;
        let found = cx.select(src, &selector).await?;
        if found.len() > 1 {
            return Err(fail(
                "argument.entity.toomany",
                "Only one entity is allowed, but the provided selector allows more than one",
                vec![],
            ));
        }
        found.first().map(Found::holder)
    } else {
        Some(name)
    };
    let shown = cx
        .here(move |w| {
            let b = w.board.lock();
            let score = holder.as_deref().and_then(|h| b.score(h, &objective))?;
            Some(score.value.to_string())
        })
        .await;
    Ok(shown.unwrap_or_default().into())
}

/// `{"nbt":<path>,"entity"|"block"|"storage":...,"interpret":...,"separator":...}`.
async fn nbt_text(cx: &Cx, src: &Source, c: &mut Compound) -> Parsed<Text> {
    let path = match c.remove("nbt") {
        Some(Tag::String(p)) => Path::parse(&p)?,
        _ => return Ok(Text::empty()),
    };
    let interpret = matches!(c.remove("interpret"), Some(t) if t.as_i64() == Some(1));
    let plain = matches!(c.remove("plain"), Some(t) if t.as_i64() == Some(1));
    let mut roots: Vec<Tag> = Vec::new();
    if let Some(Tag::String(word)) = c.remove("entity") {
        let selector = Selector::read(&mut Cursor::new(&word))?;
        for f in cx.select(src, &selector).await? {
            let nbt = cx.on(&f, |w, id| w.entity_nbt(id)).await.flatten();
            roots.extend(nbt.map(Tag::Compound));
        }
    } else if let Some(Tag::String(at)) = c.remove("block") {
        let words: Vec<&str> = at.split(' ').collect();
        if let Some(pos) = src.block(&words) {
            let nbt = cx.at(src.dimension, move |w| w.block_nbt(pos)).await?;
            roots.extend(nbt.map(Tag::Compound));
        }
    } else if let Some(Tag::String(id)) = c.remove("storage") {
        let id = super::selectors::full_name(&id);
        roots.push(cx.here(move |w| w.storage_nbt(&id)).await.into());
    }
    let mut parts = Vec::new();
    for root in &roots {
        for found in path.find(root) {
            parts.push(match &found {
                _ if interpret => Text::saved(&found),
                Tag::String(s) => s.as_str().into(),
                other => crate::text::pretty(other, plain),
            });
        }
    }
    Ok(joined_with(parts, c.remove("separator")))
}

/// Carries out one command that is not `/execute`, `/function` or `/return`. Returns its
/// result.
pub(super) async fn carry_out(a: Args<'_>) -> Parsed<i32> {
    let first = a.path().split(' ').next().unwrap_or_default();
    match first {
        "give" | "clear" | "gamemode" | "gm" | "defaultgamemode" | "effect" | "experience"
        | "kill" | "teleport" | "msg" | "tellraw" | "title" | "playsound" | "stopsound"
        | "spawnpoint" | "enchant" | "ride" | "rotate" | "spectate" | "damage" | "attribute"
        | "swing" | "spreadplayers" | "transfer" => super::command_players::run(a, first).await,
        "setblock" | "fill" | "clone" | "fillbiome" | "place" | "forceload" | "locate"
        | "summon" | "particle" | "setworldspawn" | "seed" | "time" | "weather" | "worldborder" => {
            super::command_world::run(a, first).await
        }
        "scoreboard" | "trigger" | "team" | "teammsg" | "bossbar" | "tag" => {
            super::command_board::run(a, first).await
        }
        "data" | "item" | "loot" => super::command_data::run(a, first).await,
        "advancement" => super::command_players::advancement(a).await,
        "tps" | "mspt" | "ram" | "uptime" | "ping" | "tpsbar" | "rambar" | "cpubar" | "compass"
        | "credits" | "demo" | "plugins" | "pl" | "about" | "ver" | "version" | "levitas" => {
            super::server_info::run(a, first).await
        }
        "recipe" => super::command_players::recipe(a).await,
        "dialog" | "posteffect" | "waypoint" | "fetchprofile" => {
            super::command_screen::run(a, first).await
        }
        _ => super::admin::run(a, first).await,
    }
}

impl World {
    /// A command a player typed.
    pub(super) fn command(&mut self, id: i32, line: &str) {
        let Some(src) = self.source_of(id) else {
            return;
        };
        info!("{} issued server command: /{line}", src.name);
        self.issue(src, line);
    }

    /// Reads and starts a command.
    pub(super) fn issue(&mut self, src: Source, line: &str) -> Cx {
        // The console may write the slash too.
        let line = without_owner(line.trim_start().trim_start_matches('/')).to_owned();
        let parsed = TREE.parse(&line, src.level);
        self.start(move |cx| async move {
            match parsed {
                Ok(command) => match may_use(&src, &command) {
                    Ok(()) => super::execute::run(&cx, src, Arc::new(command)).await,
                    Err(e) => cx.complain(&src, &command.line, e).await,
                },
                Err(e) => cx.complain(&src, &line, e).await,
            }
        })
    }

    /// Runs a command at once and returns what was said, one message a line.
    #[cfg(test)]
    pub(super) fn run_line(&mut self, src: &Source, words: &[&str]) -> String {
        let cx = self.issue(src.clone(), &words.join(" "));
        let heard = cx.heard.lock().unwrap().clone();
        heard
    }

    /// What may come next in the command a player is typing.
    pub(super) fn suggest(&mut self, id: i32, request: i32, text: &str) {
        let Some(src) = self.source_of(id) else {
            return;
        };
        let line = text.strip_prefix('/').unwrap_or(text);
        let skipped = text.len() - line.len();
        let (at, mut all) = TREE.complete(line, src.level, &|path, node| self.known(path, node));
        all.truncate(MAX_SUGGESTIONS);
        // Clients count in UTF-16 units.
        let units = |s: &str| s.encode_utf16().count() as i32;
        let mut packet = Writer::packet(clientbound::COMMAND_SUGGESTIONS)
            .varint(request)
            .varint(skipped as i32 + units(&line[..at]))
            .varint(units(&line[at..]))
            .varint(all.len() as i32);
        for text in all {
            packet = packet.string(&text).bool(false);
        }
        self.send(id, packet);
    }

    /// The names an argument may be that only the server knows.
    fn known(&self, path: &str, node: &Node) -> Vec<String> {
        let players = || {
            self.tab
                .present()
                .into_iter()
                .map(|p| p.name)
                .collect::<Vec<_>>()
        };
        let keys = |b: &mut dyn Iterator<Item = &String>| b.cloned().collect::<Vec<_>>();
        let first = path.split(' ').next().unwrap_or_default();
        match (&node.kind, node.name.as_str()) {
            (Some(Kind::Entity { .. }), _) => players(),
            (Some(Kind::ScoreHolder { .. }), _) => {
                let mut all = players();
                all.extend(self.board.lock().holders());
                all.push("*".to_owned());
                all
            }
            (Some(Kind::Word), "name") if first == "tag" => {
                let mut all = Vec::new();
                self.each_entity(false, &mut |s| all.extend(self.tags_of(s.id)));
                all.sort();
                all.dedup();
                all
            }
            (Some(Kind::Phrase), "name" | "existing") if first == "datapack" => {
                self.functions.pack_names()
            }
            (Some(Kind::Greedy), "command") => TREE.nodes[0]
                .children
                .iter()
                .map(|&c| TREE.nodes[c].name.clone())
                .collect(),
            (Some(Kind::Other(parser)), name) => match parser.as_str() {
                "objective" => keys(&mut self.board.lock().objectives.keys()),
                "team" => keys(&mut self.board.lock().teams.keys()),
                "function" => self.functions.names(true),
                "game_profile" => match first {
                    "pardon" => crate::access::names(crate::access::List::Bans),
                    "deop" => crate::access::names(crate::access::List::Ops),
                    _ => players(),
                },
                "resource_location" => match (first, name) {
                    ("levitas", _) => levitas_registry::entity_type::NAMES
                        .iter()
                        .map(|n| (*n).to_owned())
                        .collect(),
                    ("bossbar", _) => keys(&mut self.board.lock().bars.all.keys()),
                    ("stopwatch", _) => self.functions.stopwatch_names(),
                    ("schedule", _) => self.functions.names(false),
                    ("time", _) => super::time::MARKERS
                        .iter()
                        .map(|m| format!("minecraft:{}", m.0))
                        .collect(),
                    (_, "sound") => levitas_registry::SOUND_EVENTS
                        .iter()
                        .map(|s| s.0.to_owned())
                        .collect(),
                    (_, "storage" | "source" | "sourceStorage" | "target" | "targetStorage") => {
                        keys(&mut self.board.lock().storage.keys())
                    }
                    ("execute", _) => keys(&mut self.board.lock().bars.all.keys()),
                    _ => Vec::new(),
                },
                "loot_table" => self.loot.names(),
                "loot_predicate" => self.functions.predicate_names(),
                "dialog" => self.functions.dialog_names(),
                "swizzle" => ["x", "xy", "xyz", "xz", "y", "yz", "z"]
                    .map(str::to_owned)
                    .to_vec(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }
}

/// Servers of the Paper family know commands also by whose they are: `minecraft:give`.
fn without_owner(line: &str) -> &str {
    ["minecraft:", "bukkit:", "paper:", "spigot:", "purpur:"]
        .iter()
        .find_map(|owner| line.strip_prefix(owner))
        .unwrap_or(line)
}

/// Checks what the grammar does not know: selectors are for operators, as they tell about
/// players and entities anywhere.
fn may_use(src: &Source, command: &Command) -> Parsed<()> {
    if src.level >= 2 {
        return Ok(());
    }
    for part in &command.parts {
        for (name, text) in &part.args {
            // The text of a message is not looked into.
            if name == "targets" && text.starts_with('@') {
                return Err(fail(
                    "argument.entity.selector.not_allowed",
                    "Selector not allowed",
                    vec![],
                ));
            }
        }
    }
    Ok(())
}

/// Whether a command is run as this player.
pub(super) fn is_from(src: &Source, who: &Found) -> bool {
    src.who.is_some_and(|(id, _)| id == who.id)
}
