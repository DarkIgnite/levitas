//! Scoreboards, following the Minecraft Wiki (Scoreboard, Scoreboard format, and the
//! Set Objective, Set Score, Reset Score and Set Display Objective packets).
//!
//! There is one scoreboard for the whole server, whose clones share it ([`Shared`]): the
//! objectives, the scores of players and of any other name, what is shown where, the
//! teams (`teams.rs`), the boss bars of `/bossbar` (`bossbars.rs`) and what commands store
//! (`/data ... storage`). Clients are told only of the objectives shown somewhere, as in
//! vanilla. It is saved with the world as `data/minecraft/scoreboard.dat`.

use levitas_world::hash::{HashMap, HashSet};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use levitas_nbt::{Compound, Tag};
use levitas_protocol::Writer;
use levitas_registry::packet::play::clientbound;
use levitas_registry::{custom_stat, entity_type, stat_type, ItemInfo};

use super::bossbars::Bars;
use super::news::News;
use super::teams::Team;
use super::Frame;
use crate::text::{Text, WriteText, COLORS};

/// The criteria without a part of their own.
const SIMPLE: [&str; 12] = [
    "dummy",
    "trigger",
    "deathCount",
    "playerKillCount",
    "totalKillCount",
    "health",
    "xp",
    "level",
    "food",
    "air",
    "armor",
    // `teamkill.<colour>` and `killedByTeam.<colour>` follow.
    "",
];

/// Those that follow the player's state; commands cannot change such a score.
pub const FOLLOWING: [&str; 6] = ["health", "xp", "level", "food", "air", "armor"];

const HEARTS: &str = "hearts";
const DISPLAY_SLOTS: usize = 19;

/// Every criterion that can be listed in full (statistics of blocks, items and entities
/// have thousands).
pub fn simple_criteria() -> Vec<String> {
    let mut all: Vec<String> = SIMPLE
        .iter()
        .filter(|c| !c.is_empty())
        .map(|&c| c.to_owned())
        .collect();
    for c in COLORS {
        all.push(format!("teamkill.{c}"));
        all.push(format!("killedByTeam.{c}"));
    }
    for c in custom_stat::NAMES {
        all.push(stat_criterion(stat_type::CUSTOM, c));
    }
    all
}

/// The criterion a statistic is: `minecraft.mined:minecraft.stone`.
fn stat_criterion(kind: i32, name: &str) -> String {
    let kind = stat_type::NAMES
        .get(kind as usize)
        .copied()
        .unwrap_or_default();
    format!("{}:{}", kind.replace(':', "."), name.replace(':', "."))
}

/// The statistic a criterion means, as its type and what it counts.
pub fn stat_of(criterion: &str) -> Option<(i32, i32)> {
    let (kind, name) = criterion.split_once(':')?;
    let full = |s: &str| match s.split_once('.') {
        Some((ns, path)) => format!("{ns}:{path}"),
        None => format!("minecraft:{s}"),
    };
    let (kind, name) = (full(kind), full(name));
    let kind = stat_type::NAMES.iter().position(|k| **k == *kind)? as i32;
    let place = |names: &[&str]| names.iter().position(|n| **n == *name).map(|i| i as i32);
    let id = match kind {
        stat_type::CUSTOM => place(custom_stat::NAMES),
        stat_type::KILLED | stat_type::KILLED_BY => place(entity_type::NAMES),
        stat_type::MINED => levitas_registry::BLOCKS
            .iter()
            .position(|b| b.name == name)
            .map(|i| i as i32),
        _ => ItemInfo::id_of(&name),
    }?;
    Some((kind, id))
}

pub fn is_criterion(name: &str) -> bool {
    let team = name
        .strip_prefix("teamkill.")
        .or_else(|| name.strip_prefix("killedByTeam."));
    !name.is_empty()
        && (SIMPLE.contains(&name)
            || team.is_some_and(|t| COLORS.contains(&t))
            || stat_of(name).is_some())
}

/// The number of a display slot.
pub fn slot_number(name: &str) -> Option<usize> {
    match name.strip_prefix("sidebar.team.") {
        Some(color) => COLORS.iter().position(|c| *c == color).map(|i| i + 3),
        None => super::grammar::DISPLAY_SLOTS
            .iter()
            .position(|s| *s == name),
    }
}

fn slot_name(slot: usize) -> String {
    match super::grammar::DISPLAY_SLOTS.get(slot) {
        Some(name) => (*name).to_owned(),
        None => format!("sidebar.team.{}", COLORS[slot - 3]),
    }
}

/// How the numbers of a score look.
#[derive(Debug, Clone, PartialEq)]
pub enum Format {
    Blank,
    /// The number with this style.
    Styled(Compound),
    /// This text instead.
    Fixed(Text),
}

impl Format {
    fn save(&self) -> Compound {
        match self {
            Format::Blank => Compound::new().with("type", "blank"),
            Format::Styled(style) => {
                let mut c = style.clone();
                c.insert("type", "styled");
                c
            }
            Format::Fixed(text) => Compound::new()
                .with("type", "fixed")
                .with("value", text.tag().clone()),
        }
    }

    fn load(nbt: &Compound) -> Option<Format> {
        Some(match nbt.str("type")?.trim_start_matches("minecraft:") {
            "blank" => Format::Blank,
            "fixed" => Format::Fixed(Text::saved(nbt.get("value")?)),
            "styled" => {
                let mut style = nbt.clone();
                style.remove("type");
                Format::Styled(style)
            }
            _ => return None,
        })
    }
}

fn write_format(w: Writer, format: Option<&Format>) -> Writer {
    match format {
        None => w.bool(false),
        Some(Format::Blank) => w.bool(true).varint(0),
        Some(Format::Styled(style)) => w
            .bool(true)
            .varint(1)
            .bytes(&levitas_nbt::to_network(&Tag::Compound(style.clone()))),
        Some(Format::Fixed(text)) => w.bool(true).varint(2).component(text),
    }
}

#[derive(Debug, Clone)]
pub struct Objective {
    pub criterion: String,
    pub name: Text,
    pub hearts: bool,
    /// Whether the shown names of its scores follow the entities' own.
    pub auto_update: bool,
    pub format: Option<Format>,
}

impl Objective {
    /// Whether commands may not change its scores.
    pub fn read_only(&self) -> bool {
        FOLLOWING.contains(&self.criterion.as_str())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Score {
    pub value: i32,
    /// Whether `/trigger` may not use it.
    pub locked: bool,
    pub display: Option<Text>,
    pub format: Option<Format>,
}

impl Default for Score {
    fn default() -> Self {
        Score {
            value: 0,
            locked: true,
            display: None,
            format: None,
        }
    }
}

#[derive(Default)]
pub struct Board {
    pub objectives: BTreeMap<String, Objective>,
    /// Scores by objective, then by holder.
    scores: BTreeMap<String, BTreeMap<String, Score>>,
    slots: [Option<String>; DISPLAY_SLOTS],
    pub teams: BTreeMap<String, Team>,
    /// The team of each member.
    pub team_of: HashMap<String, String>,
    pub bars: Bars,
    /// What commands stored: a compound for each name.
    pub storage: BTreeMap<String, Compound>,
    pub storage_changed: HashSet<String>,
    pub news: News,
    pub changed: bool,
}

/// A copy of what is asked for so often that nobody should wait for the lock.
#[derive(Default, Clone)]
pub struct Glance {
    seen: u64,
    /// The criteria anything counts for, and their objectives.
    pub criteria: HashMap<String, Vec<String>>,
    pub stats: HashMap<(i32, i32), Vec<String>>,
    /// Whether an objective follows the state of players.
    pub follows: bool,
}

/// The scoreboard; clones share it.
#[derive(Clone, Default)]
pub struct Shared {
    board: Arc<Mutex<Board>>,
    /// Counts the changes of objectives and teams.
    version: Arc<AtomicU64>,
    /// How much news there has been.
    told: Arc<AtomicU64>,
    /// Whether there is any team: mostly there is none, and nobody has to ask further.
    teams: Arc<AtomicBool>,
}

impl Shared {
    pub fn lock(&self) -> MutexGuard<'_, Board> {
        self.board
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Does something with the board, noting that it may have changed.
    pub fn with<T>(&self, f: impl FnOnce(&mut Board) -> T) -> T {
        let mut b = self.lock();
        let before = b.shape();
        let out = f(&mut b);
        if b.shape() != before {
            self.version.fetch_add(1, Ordering::Release);
        }
        self.told.store(b.news.end(), Ordering::Release);
        self.teams.store(!b.teams.is_empty(), Ordering::Release);
        out
    }

    pub fn has_teams(&self) -> bool {
        self.teams.load(Ordering::Acquire)
    }

    pub fn told(&self) -> u64 {
        self.told.load(Ordering::Acquire)
    }

    /// Brings `glance` up to date.
    pub fn look(&self, glance: &mut Glance) {
        // One more, so that a new glance is never up to date.
        let version = self.version.load(Ordering::Acquire) + 1;
        if glance.seen == version {
            return;
        }
        let b = self.lock();
        *glance = Glance {
            seen: version,
            ..Glance::default()
        };
        for (name, o) in &b.objectives {
            if o.criterion == "dummy" {
                continue;
            }
            glance.follows |= o.read_only();
            if let Some(stat) = stat_of(&o.criterion) {
                glance.stats.entry(stat).or_default().push(name.clone());
            }
            glance
                .criteria
                .entry(o.criterion.clone())
                .or_default()
                .push(name.clone());
        }
    }

    /// Reads the saved scoreboard and boss bars of a world.
    pub fn load(&self, dir: &Path) {
        self.with(|b| b.load(dir));
    }

    /// Saves them if anything changed.
    pub fn save(&self, dir: &Path) {
        self.lock().save(dir);
    }
}

impl Board {
    fn shape(&self) -> (usize, usize) {
        (self.objectives.len(), self.teams.len())
    }

    pub fn add_objective(&mut self, name: &str, objective: Objective) -> bool {
        if self.objectives.contains_key(name) {
            return false;
        }
        self.objectives.insert(name.to_owned(), objective);
        self.changed = true;
        true
    }

    pub fn remove_objective(&mut self, name: &str) -> bool {
        if self.objectives.remove(name).is_none() {
            return false;
        }
        self.changed = true;
        self.scores.remove(name);
        let shown = self.is_shown(name);
        for slot in &mut self.slots {
            slot.take_if(|s| s == name);
        }
        if shown {
            self.news.add(removed(name));
        }
        true
    }

    /// Changes an objective, and tells whoever sees it.
    pub fn change_objective(&mut self, name: &str, f: impl FnOnce(&mut Objective)) {
        let Some(o) = self.objectives.get_mut(name) else {
            return;
        };
        f(o);
        self.changed = true;
        let packet = objective_packet(name, o, 2);
        if self.is_shown(name) {
            self.news.add(packet);
        }
    }

    fn is_shown(&self, name: &str) -> bool {
        self.slots.iter().flatten().any(|s| s == name)
    }

    /// Shows an objective in a slot, or nothing. Returns whether that is new.
    pub fn show(&mut self, slot: usize, name: Option<&str>) -> bool {
        if self.slots[slot].as_deref() == name {
            return false;
        }
        self.changed = true;
        let old = self.slots[slot].take();
        if let Some(name) = name {
            if !self.is_shown(name) {
                for packet in self.introduction(name) {
                    self.news.add(packet);
                }
            }
            self.slots[slot] = Some(name.to_owned());
        }
        self.news.add(display_packet(slot, name));
        if let Some(old) = old.filter(|o| !self.is_shown(o)) {
            self.news.add(removed(&old));
        }
        true
    }

    /// An objective with all its scores, for clients that do not know it.
    fn introduction(&self, name: &str) -> Vec<Writer> {
        let mut out = Vec::new();
        if let Some(o) = self.objectives.get(name) {
            out.push(objective_packet(name, o, 0));
            for (holder, score) in self.scores.get(name).into_iter().flatten() {
                out.push(score_packet(holder, name, score));
            }
        }
        out
    }

    /// Everything a client has to know when its player joins.
    pub fn greeting(&self, uuid: u128) -> Vec<Writer> {
        let mut out: Vec<Writer> = self.teams.iter().map(|(n, t)| t.packet(n, 0)).collect();
        let mut known: Vec<&str> = Vec::new();
        for (slot, name) in self.slots.iter().enumerate() {
            let Some(name) = name else { continue };
            if !known.contains(&name.as_str()) {
                known.push(name);
                out.extend(self.introduction(name));
            }
            out.push(display_packet(slot, Some(name)));
        }
        out.extend(self.bars.greeting(uuid));
        out
    }

    pub fn score(&self, holder: &str, objective: &str) -> Option<&Score> {
        self.scores.get(objective)?.get(holder)
    }

    /// Changes a score, which there is from then on.
    pub fn change_score(&mut self, holder: &str, objective: &str, f: impl FnOnce(&mut Score)) {
        if !self.objectives.contains_key(objective) {
            return;
        }
        let shown = self.is_shown(objective);
        let scores = self.scores.entry(objective.to_owned()).or_default();
        let is_new = !scores.contains_key(holder);
        if is_new {
            scores.insert(holder.to_owned(), Score::default());
        }
        let score = scores.get_mut(holder).expect("just made");
        let before = score.clone();
        f(score);
        if is_new || *score != before {
            self.changed = true;
            if shown {
                let packet = score_packet(holder, objective, score);
                self.news.add(packet);
            }
        }
    }

    pub fn set_score(&mut self, holder: &str, objective: &str, value: i32) {
        self.change_score(holder, objective, |s| s.value = value);
    }

    /// Takes a holder's score, or all of theirs, away.
    pub fn reset(&mut self, holder: &str, objective: Option<&str>) {
        let mut told = false;
        let mut gone = false;
        for (name, scores) in &mut self.scores {
            if objective.is_none_or(|o| o == name) && scores.remove(holder).is_some() {
                gone = true;
                told |= self.slots.iter().flatten().any(|s| s == name);
            }
        }
        self.changed |= gone;
        if told {
            let packet = Writer::packet(clientbound::RESET_SCORE).string(holder);
            self.news.add(match objective {
                Some(o) => packet.bool(true).string(o),
                None => packet.bool(false),
            });
        }
    }

    /// Everyone with a score.
    pub fn holders(&self) -> Vec<String> {
        let mut all: Vec<String> = self
            .scores
            .values()
            .flat_map(|s| s.keys().cloned())
            .collect();
        all.sort();
        all.dedup();
        all
    }

    /// All scores of a holder, by objective.
    pub fn scores_of(&self, holder: &str) -> Vec<(String, i32)> {
        let mut out = Vec::new();
        for (name, scores) in &self.scores {
            if let Some(s) = scores.get(holder) {
                out.push((name.clone(), s.value));
            }
        }
        out
    }

    /// The team `holder` is in.
    pub fn team(&self, holder: &str) -> Option<(&String, &Team)> {
        self.teams.get_key_value(self.team_of.get(holder)?)
    }

    fn file(dir: &Path, name: &str) -> std::path::PathBuf {
        dir.join("data").join("minecraft").join(name)
    }

    fn load(&mut self, dir: &Path) {
        if let Some(nbt) = read_file(&Self::file(dir, "scoreboard.dat")) {
            self.load_nbt(&nbt);
        }
        if let Some(nbt) = read_file(&Self::file(dir, "custom_boss_events.dat")) {
            self.bars.load(&nbt);
        }
        self.load_storage(dir);
        self.changed = false;
        self.bars.changed = false;
    }

    fn save(&mut self, dir: &Path) {
        if self.changed && write_file(&Self::file(dir, "scoreboard.dat"), self.save_nbt()) {
            self.changed = false;
        }
        if self.bars.changed
            && write_file(&Self::file(dir, "custom_boss_events.dat"), self.bars.save())
        {
            self.bars.changed = false;
        }
        self.save_storage(dir);
    }

    /// Command storage is saved as `data/<namespace>/command_storage.dat`, each with the
    /// storages of a namespace under `contents`.
    fn load_storage(&mut self, dir: &Path) {
        let Ok(folders) = std::fs::read_dir(dir.join("data")) else {
            return;
        };
        for folder in folders.flatten() {
            let Ok(namespace) = folder.file_name().into_string() else {
                continue;
            };
            if let Some(nbt) = read_file(&folder.path().join("command_storage.dat")) {
                for (name, tag) in nbt.compound("contents").iter().flat_map(|c| c.iter()) {
                    if let Some(c) = tag.as_compound() {
                        self.storage
                            .insert(format!("{namespace}:{name}"), c.clone());
                    }
                }
            }
        }
    }

    fn save_storage(&mut self, dir: &Path) {
        let changed = std::mem::take(&mut self.storage_changed);
        let mut namespaces: Vec<&str> = changed
            .iter()
            .filter_map(|n| Some(n.split_once(':')?.0))
            .collect();
        namespaces.sort_unstable();
        namespaces.dedup();
        for namespace in namespaces {
            let mut contents = Compound::new();
            for (name, c) in &self.storage {
                if let Some((ns, path)) = name.split_once(':') {
                    if ns == namespace {
                        contents.insert(path, c.clone());
                    }
                }
            }
            // `.` and `..` are fine namespaces, but no folders of their own.
            if namespace.bytes().all(|b| b == b'.') {
                continue;
            }
            let file = dir.join("data").join(namespace).join("command_storage.dat");
            if !write_file(&file, Compound::new().with("contents", contents)) {
                // Tried again the next time.
                let again = changed
                    .iter()
                    .filter(|n| n.split(':').next() == Some(namespace));
                self.storage_changed.extend(again.cloned());
            }
        }
    }

    pub fn save_nbt(&self) -> Compound {
        let mut objectives: Vec<Tag> = Vec::new();
        for (name, o) in &self.objectives {
            let mut c = Compound::new()
                .with("Name", name.as_str())
                .with("CriteriaName", o.criterion.as_str())
                .with("DisplayName", o.name.tag().clone())
                .with("RenderType", if o.hearts { HEARTS } else { "integer" })
                .with("display_auto_update", o.auto_update);
            if let Some(f) = &o.format {
                c.insert("format", f.save());
            }
            objectives.push(c.into());
        }
        let mut scores: Vec<Tag> = Vec::new();
        for (objective, all) in &self.scores {
            for (holder, s) in all {
                let mut c = Compound::new()
                    .with("Name", holder.as_str())
                    .with("Objective", objective.as_str())
                    .with("Score", s.value)
                    .with("Locked", s.locked);
                if let Some(d) = &s.display {
                    c.insert("display", d.tag().clone());
                }
                if let Some(f) = &s.format {
                    c.insert("format", f.save());
                }
                scores.push(c.into());
            }
        }
        let mut slots = Compound::new();
        for (i, name) in self.slots.iter().enumerate() {
            if let Some(name) = name {
                slots.insert(slot_name(i), name.as_str());
            }
        }
        let teams: Vec<Tag> = self.teams.iter().map(|(n, t)| t.save(n).into()).collect();
        Compound::new()
            .with("Objectives", objectives)
            .with("PlayerScores", scores)
            .with("Teams", teams)
            .with("DisplaySlots", slots)
    }

    pub fn load_nbt(&mut self, nbt: &Compound) {
        let all = |key: &str| -> Vec<Compound> {
            let list = nbt.list(key).unwrap_or_default();
            list.iter()
                .filter_map(|t| t.as_compound().cloned())
                .collect()
        };
        let format = |c: &Compound| c.compound("format").and_then(Format::load);
        for c in all("Objectives") {
            let (Some(name), Some(criterion)) = (c.str("Name"), c.str("CriteriaName")) else {
                continue;
            };
            let objective = Objective {
                criterion: criterion.to_owned(),
                name: c.get("DisplayName").map_or(name.into(), Text::saved),
                hearts: c.str("RenderType") == Some(HEARTS),
                auto_update: c.int("display_auto_update").unwrap_or(0) != 0,
                format: format(&c),
            };
            self.objectives.insert(name.to_owned(), objective);
        }
        for c in all("PlayerScores") {
            let (Some(holder), Some(objective)) = (c.str("Name"), c.str("Objective")) else {
                continue;
            };
            if self.objectives.contains_key(objective) {
                let score = Score {
                    value: c.int("Score").unwrap_or(0) as i32,
                    locked: c.int("Locked").unwrap_or(1) != 0,
                    display: c.get("display").map(Text::saved),
                    format: format(&c),
                };
                let scores = self.scores.entry(objective.to_owned()).or_default();
                scores.insert(holder.to_owned(), score);
            }
        }
        for (name, tag) in nbt.compound("DisplaySlots").iter().flat_map(|c| c.iter()) {
            if let (Some(slot), Some(objective)) = (slot_number(name), tag.as_str()) {
                if self.objectives.contains_key(objective) {
                    self.slots[slot] = Some(objective.to_owned());
                }
            }
        }
        for c in all("Teams") {
            if let Some((name, team)) = Team::load(&c) {
                for member in &team.members {
                    self.team_of.insert(member.clone(), name.clone());
                }
                self.teams.insert(name, team);
            }
        }
    }
}

/// The `data` of one of the world's data files.
pub fn read_file(path: &Path) -> Option<Compound> {
    let bytes = std::fs::read(path).ok()?;
    match levitas_nbt::from_gzip(&bytes) {
        Ok((_, nbt)) => nbt.compound("data").cloned(),
        Err(e) => {
            // It must not be saved over.
            let kept = path.with_extension("dat_unreadable");
            tracing::error!(
                "{} is unreadable ({e}); kept as {}",
                path.display(),
                kept.display()
            );
            let _ = std::fs::rename(path, kept);
            None
        }
    }
}

pub fn write_file(path: &Path, data: Compound) -> bool {
    let nbt = Compound::new()
        .with("DataVersion", levitas_registry::DATA_VERSION)
        .with("data", data);
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| super::storage::write_atomic(path, &levitas_nbt::to_gzip("", &nbt)));
    if let Err(e) = &written {
        tracing::error!("could not save {}: {e}", path.display());
    }
    written.is_ok()
}

fn removed(name: &str) -> Writer {
    Writer::packet(clientbound::SET_OBJECTIVE)
        .string(name)
        .u8(1)
}

/// Method 0 makes the objective, 2 changes it.
fn objective_packet(name: &str, o: &Objective, method: u8) -> Writer {
    let w = Writer::packet(clientbound::SET_OBJECTIVE)
        .string(name)
        .u8(method)
        .component(&o.name)
        .varint(i32::from(o.hearts));
    write_format(w, o.format.as_ref())
}

fn score_packet(holder: &str, objective: &str, s: &Score) -> Writer {
    let w = Writer::packet(clientbound::SET_SCORE)
        .string(holder)
        .string(objective)
        .varint(s.value)
        .optional_component(s.display.as_ref());
    write_format(w, s.format.as_ref())
}

fn display_packet(slot: usize, name: Option<&str>) -> Writer {
    Writer::packet(clientbound::SET_DISPLAY_OBJECTIVE)
        .varint(slot as i32)
        .string(name.unwrap_or(""))
}

/// What the following criteria say of a player: health, xp, level, food, air, armour.
pub type State = [i32; 6];

impl super::World {
    /// Whether anything counts for this criterion, which is mostly not so.
    fn counting(&self, criterion: &str) -> bool {
        self.glance.criteria.contains_key(criterion)
    }

    /// Something a criterion counts happened to `holder` so many times.
    pub(super) fn count_for(&mut self, holder: &str, criterion: &str, n: i32) {
        if self.counted_later(holder, criterion, n) {
            return;
        }
        self.board.look(&mut self.glance);
        if !self.counting(criterion) {
            return;
        }
        let objectives = self.glance.criteria[criterion].clone();
        self.board.with(|b| {
            for o in objectives {
                b.change_score(holder, &o, |s| s.value = s.value.saturating_add(n));
            }
        });
    }

    /// Follows the state of the players, and tells everyone here what is new.
    pub(super) fn tick_board(&mut self) {
        self.board.look(&mut self.glance);
        if self.glance.follows {
            self.follow_players();
        }
        if !self.glance.stats.is_empty() {
            self.follow_stats();
        }
        self.tell_news();
    }

    /// Counts what is new in the statistics objectives are about.
    fn follow_stats(&mut self) {
        let mut new: Vec<(String, (i32, i32), i32, i32)> = Vec::new();
        for p in self.players.values_mut() {
            for &(kind, what) in self.glance.stats.keys() {
                let value = p.stats.get(kind, what);
                // What was there before anybody asked does not count.
                let before = p.counted.insert((kind, what), value).unwrap_or(value);
                if value != before {
                    new.push((p.profile.name.clone(), (kind, what), before, value));
                }
            }
        }
        if new.is_empty() {
            return;
        }
        let stats = &self.glance.stats;
        self.board.with(|b| {
            for (name, stat, before, value) in new {
                for o in &stats[&stat] {
                    b.change_score(&name, o, |s| {
                        s.value = if value > before {
                            s.value.saturating_add(value - before)
                        } else {
                            value // it began anew
                        }
                    });
                }
            }
        });
    }

    /// Counts for the criteria `teamkill.<colour>` and `killedByTeam.<colour>`.
    pub(super) fn count_team_kill(&mut self, killer: &str, victim: &str) {
        self.board.look(&mut self.glance);
        if !self.board.has_teams() {
            return;
        }
        let color = |name: &str| {
            let b = self.board.lock();
            let color = b.team(name).and_then(|(_, t)| t.color)?;
            Some(crate::text::COLORS[usize::from(color)])
        };
        let (theirs, ours) = (color(victim), color(killer));
        if let Some(c) = theirs {
            self.count_for(killer, &format!("teamkill.{c}"), 1);
        }
        if let Some(c) = ours {
            self.count_for(victim, &format!("killedByTeam.{c}"), 1);
        }
    }

    fn follow_players(&mut self) {
        let mut new: Vec<(String, State, Option<State>)> = Vec::new();
        for p in self.players.values_mut() {
            let state = [
                (p.health + p.absorption).ceil() as i32,
                p.xp_total,
                p.xp_level,
                p.food,
                p.air,
                super::survival::armor_points(p) as i32,
            ];
            if p.followed != Some((self.glance.seen, state)) {
                let before = p.followed.filter(|f| f.0 == self.glance.seen).map(|f| f.1);
                p.followed = Some((self.glance.seen, state));
                new.push((p.profile.name.clone(), state, before));
            }
        }
        if new.is_empty() {
            return;
        }
        let glance = &self.glance;
        self.board.with(|b| {
            for (name, state, before) in new {
                for (i, criterion) in FOLLOWING.iter().enumerate() {
                    if before.is_some_and(|b| b[i] == state[i]) {
                        continue;
                    }
                    for o in glance.criteria.get(*criterion).into_iter().flatten() {
                        b.set_score(&name, o, state[i]);
                    }
                }
            }
        });
    }

    /// Tells the players here what they have not heard yet.
    pub(super) fn tell_news(&mut self) {
        let told = self.board.told();
        if self.players.values().all(|p| p.heard >= told) {
            return;
        }
        let board = self.board.clone();
        let b = board.lock();
        let end = b.news.end();
        for p in self.players.values_mut() {
            let frames: Vec<Frame> = b.news.since(p.heard, p.profile.uuid).cloned().collect();
            p.heard = end;
            for f in frames {
                p.deliver(&f);
            }
        }
    }

    /// Tells a player who joins of the scoreboard, the teams and the boss bars.
    pub(super) fn greet_with_board(&mut self, id: i32) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        let packets = {
            let b = self.board.lock();
            p.heard = b.news.end();
            b.greeting(p.profile.uuid)
        };
        for packet in packets {
            self.send(id, packet);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy(name: &str) -> Objective {
        Objective {
            criterion: "dummy".to_owned(),
            name: name.into(),
            hearts: false,
            auto_update: false,
            format: None,
        }
    }

    #[test]
    fn criteria_are_known() {
        for good in [
            "dummy",
            "teamkill.red",
            "killedByTeam.aqua",
            "minecraft.mined:minecraft.stone",
            "minecraft.custom:minecraft.jump",
            "minecraft.killed:minecraft.zombie",
            "minecraft.used:minecraft.carrot_on_a_stick",
        ] {
            assert!(is_criterion(good), "{good}");
        }
        for bad in [
            "",
            "dumb",
            "teamkill.nope",
            "minecraft.mined:minecraft.nope",
        ] {
            assert!(!is_criterion(bad), "{bad}");
        }
        assert!(simple_criteria().iter().all(|c| is_criterion(c)));
    }

    #[test]
    fn clients_hear_only_of_what_is_shown() {
        let s = Shared::default();
        s.with(|b| {
            assert!(b.add_objective("a", dummy("A")));
            assert!(!b.add_objective("a", dummy("A")));
            b.set_score("Bob", "a", 3);
        });
        assert_eq!(s.told(), 0, "nobody sees it");
        s.with(|b| b.show(1, Some("a")));
        // The objective, the score and the place.
        assert_eq!(s.told(), 3);
        s.with(|b| b.set_score("Bob", "a", 3));
        assert_eq!(s.told(), 3, "nothing changed");
        s.with(|b| b.set_score("Bob", "a", 4));
        s.with(|b| b.reset("Bob", None));
        assert_eq!(s.told(), 5);
        assert_eq!(s.lock().greeting(1).len(), 2);
        s.with(|b| b.remove_objective("a"));
        assert_eq!(s.lock().greeting(1).len(), 0);
    }

    #[test]
    fn it_is_saved_and_read_back() {
        let mut b = Board::default();
        b.add_objective(
            "deaths",
            Objective {
                criterion: "deathCount".to_owned(),
                hearts: true,
                format: Some(Format::Styled(Compound::new().with("color", "red"))),
                ..dummy("Deaths")
            },
        );
        b.change_score("Bob", "deaths", |s| {
            s.value = -7;
            s.locked = false;
            s.display = Some("Bobby".into());
            s.format = Some(Format::Blank);
        });
        b.show(3 + 12, Some("deaths"));
        b.add_team("reds", "Reds".into());
        b.join("Bob", "reds");
        let mut again = Board::default();
        again.load_nbt(&b.save_nbt());
        assert_eq!(again.save_nbt(), b.save_nbt());
        assert_eq!(again.score("Bob", "deaths"), b.score("Bob", "deaths"));
        assert_eq!(again.slots[15].as_deref(), Some("deaths"));
        assert_eq!(again.team("Bob").unwrap().0, "reds");
    }
}
