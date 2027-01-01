//! Data packs and what they bring to commands: functions and their tags, predicates and
//! item modifiers; `/schedule` and stopwatches. Following the Minecraft Wiki (Data pack,
//! Function (Java Edition), Commands/schedule, Commands/stopwatch).
//!
//! Packs lie in the world's `datapacks` folder, each a folder or a zip file. Every world
//! task shares one [`Library`]. The functions of `#minecraft:load` run after a (re)load,
//! those of `#minecraft:tick` every tick, both from the overworld, and so do scheduled
//! ones. Without any, a tick costs a look at two flags.

use levitas_world::hash::HashSet;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use levitas_nbt::{Compound, Tag};
use serde_json::Value;

use super::command_runs::Busy;
use super::dimension::Dimension;
use super::grammar::{Command, TREE};
use super::orders::Source;
use super::*;
use crate::snbt::{Cursor, Fail};
use crate::text::Text;

/// Files read of one pack, and the size of each, at most.
const MAX_FILES: usize = 100_000;
const MAX_FILE: u64 = 2 << 20;
/// Commands scheduled at once at most.
const MAX_SCHEDULED: usize = 10_000;
const MAX_STOPWATCHES: usize = 10_000;

/// A line of a function.
pub(super) enum Step {
    Ready(Arc<Command>),
    /// Texts, each followed by the argument that goes there.
    Macro(Vec<(String, Option<String>)>),
}

pub(super) struct Body {
    pub steps: Vec<Step>,
    /// The commands, if none of the lines is a macro.
    pub plain: Option<Arc<Vec<Arc<Command>>>>,
}

#[derive(Debug, Clone)]
pub(super) struct Pack {
    /// `file/name`.
    pub name: String,
    pub description: Text,
    pub enabled: bool,
}

struct Scheduled {
    /// The world age it is due at.
    at: i64,
    name: String,
}

struct Stopwatch {
    before: Duration,
    since: Instant,
}

#[derive(Default)]
struct Library {
    dir: PathBuf,
    /// In the order they apply: later ones win.
    packs: Vec<Pack>,
    functions: BTreeMap<String, Arc<Body>>,
    tags: BTreeMap<String, Vec<String>>,
    predicates: BTreeMap<String, Arc<Tag>>,
    modifiers: BTreeMap<String, Arc<Value>>,
    dialogs: BTreeMap<String, Arc<Tag>>,
    schedule: Vec<Scheduled>,
    stopwatches: BTreeMap<String, Stopwatch>,
}

/// The library; clones share it.
#[derive(Clone, Default)]
pub(super) struct Functions {
    library: Arc<Mutex<Library>>,
    /// Whether anything is to be done each tick.
    ticking: Arc<AtomicBool>,
    scheduled: Arc<AtomicBool>,
    /// Whether the load functions are still to run.
    fresh: Arc<AtomicBool>,
    busy: Busy,
}

pub(super) fn no_stopwatch(id: &str) -> Fail {
    Fail::new(
        "commands.stopwatch.does_not_exist",
        "Stopwatch '%s' does not exist",
        vec![id.into()],
    )
}

fn write(dir: &Path, name: &str, data: Compound) {
    if let Err(e) = super::storage::save_data(dir, name, data) {
        tracing::error!("could not save {name}: {e}");
    }
}

impl Functions {
    fn lock(&self) -> MutexGuard<'_, Library> {
        self.library.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the packs of a world, and what was scheduled when it was saved. `packs` is
    /// `DataPacks` of `level.dat`.
    pub fn load(&self, dir: &Path, packs: Option<&Compound>) {
        let names = |key: &str| -> Vec<String> {
            let list = packs.and_then(|p| p.list(key)).unwrap_or_default();
            list.iter()
                .filter_map(|t| Some(t.as_str()?.to_owned()))
                .collect()
        };
        {
            let mut l = self.lock();
            l.dir = dir.to_owned();
            let (enabled, disabled) = (names("Enabled"), names("Disabled"));
            l.find_packs(&enabled, &disabled);
            if let Some(saved) = super::storage::saved_data(dir, "scheduled_events") {
                for e in saved.list("events").unwrap_or_default() {
                    let Tag::Compound(e) = e else { continue };
                    let callback = e.compound("callback");
                    let id = callback.and_then(|c| c.str("id"));
                    if let (Some(at), Some(id)) = (e.int("trigger_time"), id) {
                        let tag =
                            callback.and_then(|c| c.str("type")) == Some("minecraft:function_tag");
                        let name = if tag { format!("#{id}") } else { id.to_owned() };
                        l.schedule.push(Scheduled { at, name });
                    }
                }
            }
            if let Some(saved) = super::storage::saved_data(dir, "stopwatches") {
                let watches = saved.compound("stopwatches").cloned().unwrap_or_default();
                for (id, ms) in watches.iter() {
                    let watch = Stopwatch {
                        before: Duration::from_millis(ms.as_i64().unwrap_or(0).max(0) as u64),
                        since: Instant::now(),
                    };
                    l.stopwatches.insert(id.to_owned(), watch);
                }
            }
            self.scheduled
                .store(!l.schedule.is_empty(), Ordering::Release);
        }
        self.reload();
    }

    /// Reads everything again. Returns the names of the packs in use.
    pub fn reload(&self) -> Vec<String> {
        let mut l = self.lock();
        let known: Vec<String> = l.packs.iter().map(|p| p.name.clone()).collect();
        let on: Vec<String> = l.enabled();
        let off = known
            .into_iter()
            .filter(|n| !on.contains(n))
            .collect::<Vec<_>>();
        l.find_packs(&on, &off);
        l.read_packs();
        let ticks = l.tags.contains_key("minecraft:tick");
        self.ticking.store(ticks, Ordering::Release);
        let loads = l.tags.contains_key("minecraft:load");
        self.fresh.store(loads, Ordering::Release);
        l.enabled()
    }

    pub fn save(&self, dir: &Path) {
        let l = self.lock();
        let events: Vec<Tag> = l
            .schedule
            .iter()
            .map(|e| {
                let (kind, id) = match e.name.strip_prefix('#') {
                    Some(tag) => ("minecraft:function_tag", tag),
                    None => ("minecraft:function", e.name.as_str()),
                };
                Tag::Compound(
                    Compound::new()
                        .with("id", e.name.as_str())
                        .with("trigger_time", e.at)
                        .with(
                            "callback",
                            Compound::new().with("type", kind).with("id", id),
                        ),
                )
            })
            .collect();
        let had = |name: &str| super::storage::saved_data(dir, name).is_some();
        if !events.is_empty() || had("scheduled_events") {
            write(
                dir,
                "scheduled_events",
                Compound::new().with("events", events),
            );
        }
        if !l.stopwatches.is_empty() || had("stopwatches") {
            let mut all = Compound::new();
            for (id, w) in &l.stopwatches {
                all.insert(id, (w.before + w.since.elapsed()).as_millis() as i64);
            }
            write(dir, "stopwatches", Compound::new().with("stopwatches", all));
        }
    }

    /// `DataPacks` as `level.dat` keeps it.
    pub fn packs_nbt(&self) -> Compound {
        let l = self.lock();
        let names = |on: bool| -> Vec<Tag> {
            let some = l.packs.iter().filter(|p| p.enabled == on);
            some.map(|p| p.name.as_str().into()).collect()
        };
        let mut enabled: Vec<Tag> = vec!["vanilla".into()];
        enabled.extend(names(true));
        Compound::new()
            .with("Enabled", enabled)
            .with("Disabled", names(false))
    }

    pub fn packs(&self) -> Vec<Pack> {
        self.lock().packs.clone()
    }

    pub fn pack_names(&self) -> Vec<String> {
        let l = self.lock();
        l.packs
            .iter()
            .map(|p| crate::snbt::quote(&p.name))
            .collect()
    }

    /// Turns a pack on, at this place among those in use, or off. `false` if there is no
    /// such pack.
    pub fn enable(&self, name: &str, place: Option<(&str, bool)>, first: bool, on: bool) -> bool {
        let mut l = self.lock();
        l.look_for_new();
        let Some(i) = l.packs.iter().position(|p| p.name == name) else {
            return false;
        };
        let mut pack = l.packs.remove(i);
        pack.enabled = on;
        let at = match place {
            Some((other, after)) => {
                let at = l.packs.iter().position(|p| p.name == other);
                at.map_or(l.packs.len(), |at| at + usize::from(after))
            }
            None if first => 0,
            None => l.packs.len(),
        };
        l.packs.insert(at, pack);
        true
    }

    pub fn look_for_new(&self) {
        self.lock().look_for_new();
    }

    /// Makes an empty pack.
    pub fn create(&self, id: &str, description: &Text) -> std::io::Result<bool> {
        let dir = self.lock().dir.join("datapacks").join(id);
        if dir.exists() {
            return Ok(false);
        }
        std::fs::create_dir_all(dir.join("data"))?;
        let meta = serde_json::json!({ "pack": {
            "description": description.plain(),
            "min_format": 1, "max_format": 1000,
        }});
        std::fs::write(dir.join("pack.mcmeta"), meta.to_string())?;
        self.look_for_new();
        Ok(true)
    }

    /// The functions of this name, or of this tag.
    pub fn bodies(&self, id: &str, tag: bool) -> Vec<(String, Arc<Body>)> {
        let l = self.lock();
        let mut names = Vec::new();
        if tag {
            l.members(id, &mut names, &mut HashSet::default());
        } else {
            names.push(id.to_owned());
        }
        names
            .into_iter()
            .filter_map(|n| {
                let body = l.functions.get(&n)?.clone();
                Some((n, body))
            })
            .collect()
    }

    pub fn has_tag(&self, id: &str) -> bool {
        self.lock().tags.contains_key(id)
    }

    /// A structure template: one the world saved, or else a data pack's.
    pub fn template(&self, id: &str) -> Option<Compound> {
        let id = crate::snbt::full_id(id)?;
        let (space, path) = id.split_once(':')?;
        if [space, path]
            .iter()
            .any(|p| p.split('/').any(|p| p.starts_with('.')))
        {
            return None;
        }
        let (dir, packs) = {
            let l = self.lock();
            (l.dir.clone(), l.enabled())
        };
        let read = |bytes: Vec<u8>| Some(levitas_nbt::from_gzip(&bytes).ok()?.1);
        for folder in ["structure", "structures"] {
            let file = dir.join("generated").join(space).join(folder);
            if let Ok(bytes) = std::fs::read(file.join(format!("{path}.nbt"))) {
                return read(bytes);
            }
        }
        let wanted = format!("data/{space}/structure/{path}.nbt");
        packs.iter().rev().find_map(|name| {
            let pack = dir.join("datapacks").join(name.trim_start_matches("file/"));
            if pack.is_dir() {
                return read(std::fs::read(pack.join(&wanted)).ok()?);
            }
            let mut found = None;
            read_zip(&pack, &|n| n == wanted, &mut |_, bytes| found = read(bytes));
            found
        })
    }

    /// The names of functions and their tags, or of what is scheduled.
    pub fn names(&self, all: bool) -> Vec<String> {
        let l = self.lock();
        if !all {
            return l.schedule.iter().map(|s| s.name.clone()).collect();
        }
        let tags = l.tags.keys().map(|t| format!("#{t}"));
        l.functions.keys().cloned().chain(tags).collect()
    }

    pub fn predicate_names(&self) -> Vec<String> {
        self.lock().predicates.keys().cloned().collect()
    }

    pub fn predicate(&self, id: &str) -> Option<Arc<Tag>> {
        self.lock().predicates.get(id).cloned()
    }

    /// A dialog of a data pack, checked.
    pub fn dialog(&self, id: &str) -> Option<Arc<Tag>> {
        self.lock().dialogs.get(id).cloned()
    }

    pub fn dialog_names(&self) -> Vec<String> {
        self.lock().dialogs.keys().cloned().collect()
    }

    pub fn modifier(&self, id: &str) -> Option<Arc<Value>> {
        self.lock().modifiers.get(id).cloned()
    }

    /// Has a function run at this age of the world. `false` if there is too much already.
    pub fn schedule(&self, name: &str, at: i64, replace: bool) -> bool {
        let mut l = self.lock();
        if replace {
            l.schedule.retain(|s| s.name != name);
        }
        if l.schedule.len() >= MAX_SCHEDULED {
            return false;
        }
        l.schedule.push(Scheduled {
            at,
            name: name.to_owned(),
        });
        self.scheduled.store(true, Ordering::Release);
        true
    }

    /// Takes a function off the schedule. Returns how often it was on it.
    pub fn unschedule(&self, name: &str) -> usize {
        let mut l = self.lock();
        let before = l.schedule.len();
        l.schedule.retain(|s| s.name != name);
        before - l.schedule.len()
    }

    /// Those due by now, in order.
    fn due(&self, now: i64) -> Vec<String> {
        let mut l = self.lock();
        let mut due = Vec::new();
        l.schedule.retain(|s| {
            let waits = s.at > now;
            if !waits {
                due.push((s.at, s.name.clone()));
            }
            waits
        });
        due.sort_by_key(|d| d.0);
        self.scheduled
            .store(!l.schedule.is_empty(), Ordering::Release);
        due.into_iter().map(|d| d.1).collect()
    }

    /// Seconds a stopwatch has run.
    pub fn stopwatch(&self, id: &str) -> Option<f64> {
        let l = self.lock();
        let w = l.stopwatches.get(id)?;
        let ms = (w.before + w.since.elapsed()).as_millis();
        Some(ms as f64 / 1000.0)
    }

    pub fn stopwatch_names(&self) -> Vec<String> {
        self.lock().stopwatches.keys().cloned().collect()
    }

    /// Starts one: a new one (`false` if there is one of this name), or one there is.
    pub fn start_stopwatch(&self, id: &str, new: bool) -> bool {
        let mut l = self.lock();
        if l.stopwatches.contains_key(id) == new || (new && l.stopwatches.len() >= MAX_STOPWATCHES)
        {
            return false;
        }
        let watch = Stopwatch {
            before: Duration::ZERO,
            since: Instant::now(),
        };
        l.stopwatches.insert(id.to_owned(), watch);
        true
    }

    pub fn remove_stopwatch(&self, id: &str) -> bool {
        self.lock().stopwatches.remove(id).is_some()
    }

    #[cfg(test)]
    pub fn define(&self, name: &str, text: &str) {
        let body = body_of(name, text).unwrap();
        self.lock()
            .functions
            .insert(name.to_owned(), Arc::new(body));
    }
}

impl Library {
    fn enabled(&self) -> Vec<String> {
        let on = self.packs.iter().filter(|p| p.enabled);
        on.map(|p| p.name.clone()).collect()
    }

    fn members(&self, tag: &str, out: &mut Vec<String>, seen: &mut HashSet<String>) {
        if !seen.insert(tag.to_owned()) {
            return;
        }
        for name in self.tags.get(tag).into_iter().flatten() {
            match name.strip_prefix('#') {
                Some(other) => self.members(other, out, seen),
                None if out.contains(name) => {}
                None => out.push(name.clone()),
            }
        }
    }

    /// Lists the packs there are: those in use in their order, then new ones, which are
    /// used too, and those turned off.
    fn find_packs(&mut self, enabled: &[String], disabled: &[String]) {
        let mut there: BTreeMap<String, Text> = BTreeMap::new();
        let entries = std::fs::read_dir(self.dir.join("datapacks"));
        for e in entries.into_iter().flatten().flatten() {
            let file = e.file_name().to_string_lossy().into_owned();
            if let Some(description) = describe(&e.path()) {
                there.insert(format!("file/{file}"), description);
            }
        }
        self.packs.clear();
        for name in enabled {
            if let Some(description) = there.remove(name) {
                self.packs.push(Pack {
                    name: name.clone(),
                    description,
                    enabled: true,
                });
            }
        }
        for (name, description) in there {
            let enabled = !disabled.contains(&name);
            self.packs.push(Pack {
                name,
                description,
                enabled,
            });
        }
    }

    /// Lists new packs without using them yet.
    fn look_for_new(&mut self) {
        let old = std::mem::take(&mut self.packs);
        self.find_packs(&[], &[]);
        let mut now = Vec::new();
        for p in old {
            if let Some(i) = self.packs.iter().position(|n| n.name == p.name) {
                self.packs.remove(i);
                now.push(p);
            }
        }
        now.extend(self.packs.drain(..).map(|p| Pack {
            enabled: false,
            ..p
        }));
        self.packs = now;
    }

    fn read_packs(&mut self) {
        self.functions.clear();
        self.tags.clear();
        self.predicates.clear();
        self.modifiers.clear();
        self.dialogs.clear();
        let mut texts: BTreeMap<String, String> = BTreeMap::new();
        for name in self.enabled() {
            let file = name.trim_start_matches("file/");
            let path = self.dir.join("datapacks").join(file);
            read_pack(&path, &mut |file, bytes| {
                self.read_file(file, bytes, &mut texts);
            });
        }
        for (name, text) in texts {
            match body_of(&name, &text) {
                Ok(body) => {
                    self.functions.insert(name, Arc::new(body));
                }
                Err(e) => tracing::error!("Failed to load function {name}: {e}"),
            }
        }
        if !self.functions.is_empty() {
            info!("Loaded {} functions", self.functions.len());
        }
    }

    /// `data/<namespace>/<folder>/<path>`.
    fn read_file(&mut self, file: &str, bytes: Vec<u8>, texts: &mut BTreeMap<String, String>) {
        let mut parts = file.splitn(3, '/');
        let (Some("data"), Some(space), Some(rest)) = (parts.next(), parts.next(), parts.next())
        else {
            return;
        };
        let named = |folder: &str, end: &str| -> Option<String> {
            let path = rest.strip_prefix(folder)?.strip_suffix(end)?;
            crate::snbt::full_id(&format!("{space}:{path}"))
        };
        if let Some(name) = named("function/", ".mcfunction") {
            texts.insert(name, String::from_utf8_lossy(&bytes).into_owned());
            return;
        }
        if !rest.ends_with(".json") {
            return;
        }
        let json = || -> Option<Value> {
            serde_json::from_slice(&bytes)
                .map_err(|e| tracing::error!("{file} is not JSON: {e}"))
                .ok()
        };
        if let Some(name) = named("tags/function/", ".json") {
            let Some(json) = json() else { return };
            let list = self.tags.entry(name).or_default();
            if json["replace"] == true {
                list.clear();
            }
            for v in json["values"].as_array().into_iter().flatten() {
                let id = v.as_str().or_else(|| v["id"].as_str()).unwrap_or_default();
                let (hash, id) = match id.strip_prefix('#') {
                    Some(id) => ("#", id),
                    None => ("", id),
                };
                list.push(format!("{hash}{}", super::selectors::full_name(id)));
            }
        } else if let Some(name) = named("predicate/", ".json") {
            if let Some(json) = json() {
                let tag = super::predicates::tag_of(&json);
                self.predicates.insert(name, Arc::new(tag));
            }
        } else if let Some(name) = named("dialog/", ".json") {
            let Some(json) = json() else { return };
            match crate::dialogs::checked(&crate::item_text::from_json(&json)) {
                Some(d) => {
                    self.dialogs.insert(name, Arc::new(d));
                }
                None => tracing::error!("{file} is not a dialog clients can show"),
            }
        } else if let Some(name) = named("item_modifier/", ".json") {
            if let Some(json) = json() {
                self.modifiers.insert(name, Arc::new(json));
            }
        }
    }
}

/// The description in a pack's `pack.mcmeta`; `None` if it is no pack.
fn describe(path: &Path) -> Option<Text> {
    let mut found = None;
    let mut read = |file: &str, bytes: Vec<u8>| {
        if file == "pack.mcmeta" {
            found = Some(bytes);
        }
    };
    if path.is_dir() {
        read("pack.mcmeta", std::fs::read(path.join("pack.mcmeta")).ok()?);
    } else {
        read_zip(path, &|name| name == "pack.mcmeta", &mut read)?;
    }
    let json: Value = serde_json::from_slice(&found?).ok()?;
    let shown = &json["pack"]["description"];
    let text = crate::snbt::parse(&shown.to_string()).ok();
    Some(text.map_or_else(Text::empty, |t| Text::saved(&t)))
}

fn read_pack(path: &Path, f: &mut dyn FnMut(&str, Vec<u8>)) {
    if !path.is_dir() {
        if read_zip(path, &|name| name.starts_with("data/"), f).is_none() {
            tracing::error!("cannot read {}", path.display());
        }
        return;
    }
    let mut open = vec![(path.join("data"), "data".to_owned())];
    let mut left = MAX_FILES;
    while let Some((dir, name)) = open.pop() {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = format!("{name}/{}", e.file_name().to_string_lossy());
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() {
                open.push((e.path(), name));
            } else if left > 0 && e.metadata().is_ok_and(|m| m.len() <= MAX_FILE) {
                left -= 1;
                if let Ok(bytes) = std::fs::read(e.path()) {
                    f(&name, bytes);
                }
            }
        }
    }
}

/// Reads the files of a zip archive whose names are wanted (stored or deflated ones).
fn read_zip(
    path: &Path,
    wanted: &dyn Fn(&str) -> bool,
    f: &mut dyn FnMut(&str, Vec<u8>),
) -> Option<()> {
    const END: [u8; 4] = *b"PK\x05\x06";
    const ENTRY: [u8; 4] = *b"PK\x01\x02";
    if path.extension()? != "zip" {
        return None;
    }
    let all = std::fs::read(path).ok()?;
    let u16_at = |i: usize| {
        Some(usize::from(u16::from_le_bytes(
            all.get(i..i + 2)?.try_into().ok()?,
        )))
    };
    let u32_at = |i: usize| Some(u32::from_le_bytes(all.get(i..i + 4)?.try_into().ok()?) as usize);
    let end = all.windows(4).rposition(|w| w == END)?;
    let (count, mut at) = (u16_at(end + 10)?, u32_at(end + 16)?);
    for _ in 0..count.min(MAX_FILES) {
        if all.get(at..at + 4)? != ENTRY {
            return None;
        }
        let (method, packed) = (u16_at(at + 10)?, u32_at(at + 20)?);
        let (name, extra, comment) = (u16_at(at + 28)?, u16_at(at + 30)?, u16_at(at + 32)?);
        let local = u32_at(at + 42)?;
        let text = String::from_utf8_lossy(all.get(at + 46..at + 46 + name)?).into_owned();
        at += 46 + name + extra + comment;
        if !wanted(&text) || text.ends_with('/') {
            continue;
        }
        let from = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
        let data = all.get(from..from.checked_add(packed)?)?;
        let mut out = Vec::new();
        match method {
            0 => out.extend_from_slice(data),
            8 => {
                let mut reader = flate2::read::DeflateDecoder::new(data).take(MAX_FILE);
                reader.read_to_end(&mut out).ok()?;
            }
            _ => continue,
        }
        f(&text, out);
    }
    Some(())
}

/// Reads the text of a function.
fn body_of(name: &str, text: &str) -> Result<Body, String> {
    let level = crate::config::get().function_permission_level;
    let mut steps = Vec::new();
    let mut lines = text.lines().enumerate();
    while let Some((number, line)) = lines.next() {
        let mut line = line.trim().to_owned();
        // A backslash at the end goes on in the next line.
        while line.ends_with('\\') {
            line.pop();
            let Some((_, more)) = lines.next() else {
                return Err(format!("line {}: nothing after the \\", number + 1));
            };
            line.push_str(more.trim());
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(line) = line.strip_prefix('$') {
            steps.push(Step::Macro(pieces(line)?));
            continue;
        }
        if line.starts_with('/') {
            return Err(format!(
                "line {}: a command must not begin with /",
                number + 1
            ));
        }
        let command = TREE.parse(&line, level).map_err(|e| {
            format!(
                "Whilst parsing command on line {}: {} ({name})",
                number + 1,
                e.text.plain()
            )
        })?;
        steps.push(Step::Ready(Arc::new(command)));
    }
    let plain: Option<Vec<_>> = steps
        .iter()
        .map(|s| match s {
            Step::Ready(c) => Some(c.clone()),
            Step::Macro(_) => None,
        })
        .collect();
    Ok(Body {
        steps,
        plain: plain.map(Arc::new),
    })
}

/// Splits `say $(what)!` at its arguments.
/// Whether a line can be filled in as a macro.
pub fn is_macro(line: &str) -> bool {
    pieces(line).is_ok()
}

fn pieces(line: &str) -> Result<Vec<(String, Option<String>)>, String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(i) = rest.find("$(") {
        let end = rest[i..].find(')').ok_or("Unterminated macro variable")? + i;
        let key = &rest[i + 2..end];
        let fine = !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !fine {
            return Err(format!("Invalid macro variable name '{key}'"));
        }
        out.push((rest[..i].to_owned(), Some(key.to_owned())));
        rest = &rest[end + 1..];
    }
    if out.is_empty() {
        return Err("No variables in macro".to_owned());
    }
    out.push((rest.to_owned(), None));
    Ok(out)
}

impl World {
    /// Runs the functions of data packs that are due. The overworld does that.
    pub(super) fn tick_functions(&mut self) {
        if self.dimension != Dimension::Overworld {
            return;
        }
        let f = self.functions.clone();
        let flag = |b: &AtomicBool| b.load(Ordering::Acquire);
        let (fresh, ticking, scheduled) = (flag(&f.fresh), flag(&f.ticking), flag(&f.scheduled));
        if !fresh && !ticking && !scheduled {
            return;
        }
        // Those of the last tick may still be on their way through other dimensions.
        if !f.busy.begin() {
            return;
        }
        let mut names = Vec::new();
        if fresh {
            f.fresh.store(false, Ordering::Release);
            names.push("#minecraft:load".to_owned());
        }
        if ticking {
            names.push("#minecraft:tick".to_owned());
        }
        if scheduled {
            names.extend(f.due(self.tick as i64));
        }
        if names.is_empty() {
            f.busy.end();
            return;
        }
        let src = Source {
            pos: self.spawn,
            level: crate::config::get().function_permission_level,
            silent: true,
            ..Source::console()
        };
        self.start(move |cx| async move {
            for name in names {
                super::execute::run_functions(&cx, src.clone(), name).await;
            }
            f.busy.end();
        });
    }

    /// Whether a predicate, by its name or written out, holds for an entity at a place.
    pub(super) fn predicate_holds(&self, text: &str, id: Option<i32>, pos: [f64; 3]) -> bool {
        let predicate = if text.starts_with(['{', '[']) {
            Cursor::new(text).tag().ok().map(Arc::new)
        } else {
            self.functions.predicate(&super::selectors::full_name(text))
        };
        predicate.is_some_and(|p| super::predicates::holds(self, &p, id, pos))
    }

    /// Runs the function a completed advancement gives, as the player and without a word.
    pub(super) fn run_reward(&mut self, id: i32, function: &str) {
        let name = super::selectors::full_name(function);
        if self.functions.bodies(&name, false).is_empty() {
            tracing::warn!("an advancement asks for the function {name}, which there is none of");
            return;
        }
        let Some(src) = self.source_of(id) else {
            return;
        };
        let src = Source {
            level: crate::config::get().function_permission_level,
            silent: true,
            ..src
        };
        self.start(move |cx| async move {
            super::execute::run_functions(&cx, src, name).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn functions_are_read_line_by_line() {
        let body = body_of("a:b", "# comment\n\nsay hi\ntime set \\\n  5\n").unwrap();
        assert_eq!(body.plain.unwrap().len(), 2);
        let body = body_of("a:b", "$say $(who) is $(what)!\nseed").unwrap();
        assert!(body.plain.is_none());
        assert!(matches!(&body.steps[0], Step::Macro(p) if p.len() == 3));
        assert!(body_of("a:b", "say hi\nnonsense").is_err());
        assert!(body_of("a:b", "/say hi").is_err());
        assert!(body_of("a:b", "$say hi").is_err());
        assert!(body_of("a:b", "$say $(a").is_err());
        assert!(body_of("a:b", "op Ben").is_err(), "functions are no admins");
    }

    #[test]
    fn packs_are_found_read_and_turned_off() {
        let dir = std::env::temp_dir().join(format!("levitas-packs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pack = dir.join("datapacks/one");
        let write = |name: &str, text: &str| {
            let path = pack.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("pack.mcmeta", r#"{"pack":{"description":"Mine"}}"#);
        write("data/x/function/deep/a.mcfunction", "say a");
        write("data/x/function/bad.mcfunction", "nope");
        write(
            "data/minecraft/tags/function/load.json",
            r##"{"values":["x:deep/a",{"id":"#x:more","required":false}]}"##,
        );
        write(
            "data/x/predicate/p.json",
            r#"{"condition":"random_chance","chance":1}"#,
        );
        let f = Functions::default();
        f.load(&dir, None);
        assert_eq!(f.packs()[0].description.plain(), "Mine");
        assert_eq!(f.names(true), ["x:deep/a", "#minecraft:load"]);
        assert_eq!(f.bodies("minecraft:load", true).len(), 1);
        assert_eq!(f.bodies("x:bad", false).len(), 0);
        assert!(f.predicate("x:p").is_some());
        assert!(f.enable("file/one", None, false, false));
        f.reload();
        assert_eq!(f.names(true).len(), 0);
        let saved = f.packs_nbt();
        f.load(&dir, Some(&saved));
        assert!(!f.packs()[0].enabled);
        assert!(f.create("two", &"New".into()).unwrap());
        assert!(!f.create("two", &"New".into()).unwrap());
        assert_eq!(f.packs().len(), 2);
        assert!(f.schedule("x:deep/a", 5, true) && f.start_stopwatch("a:w", true));
        f.save(&dir);
        let again = Functions::default();
        again.load(&dir, None);
        assert_eq!(again.names(false), ["x:deep/a"]);
        assert!(again.stopwatch("a:w").is_some());
        assert_eq!(again.due(4).len(), 0);
        assert_eq!(again.due(5), ["x:deep/a"]);
    }
}
