//! Advancements, from the 26.3 data and the Minecraft Wiki's "Advancement" and protocol
//! pages: the tree shown on the advancements screen, criteria granted as players do
//! things, toasts and chat announcements, rewards (experience, recipes and loot), and
//! progress saved in `players/advancements/<uuid>.json` as vanilla saves it. Those that
//! only teach recipes are in the same tree but never shown.
//!
//! Something that happens tells what took part ([`Part`]); the conditions of a criterion
//! are looked up by name among those and tested by `conditions.rs` and `predicates.rs`.
//! A condition Levitas does not understand is never met, so nothing is granted by
//! mistake (`earning_tests.rs` proves that every shown one can be earned). Where an advancement sits on the
//! screen is worked out here: one column per level of the tree, one row per leaf.

use levitas_world::hash::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

use levitas_nbt::{Compound, Tag};
use levitas_registry::{ADVANCEMENTS_JSON, DATA_VERSION, RECIPE_ADVANCEMENTS_JSON};
use serde_json::Value;
use tracing::error;

use super::conditions::{Asked, Harm, Subject};
use super::*;
use crate::components::{full_id, set_contains};
use crate::inventory::write_template;
use crate::predicates;

/// How often inventories and positions are checked against criteria.
const CHECK_TICKS: u64 = 10;

/// The player inventory's crafting result and 2x2 grid come first.
const CRAFTING_SLOTS: usize = 5;

/// Something a player did that may meet criteria: the plain ones, named here for their
/// callers. Those with more to tell go through [`World::happened`].
#[derive(Debug, Clone, Copy)]
pub enum Trigger {
    /// Checked now and then against the whole inventory.
    InventoryChanged,
    /// Checked now and then against where the player is.
    Location,
    ConsumeItem(Stack),
    /// The player reeled in this catch.
    FishingRodHooked(Stack),
    ChangedDimension {
        from: &'static str,
        to: &'static str,
    },
    EnchantedItem {
        item: Stack,
        levels: i32,
    },
    SleptInBed,
    CuredZombieVillager,
    HeroOfTheVillage,
    /// The player built a mob from blocks (an iron golem, ...).
    SummonedEntity(i32),
    /// A bucket the player filled, as it is now.
    FilledBucket(Stack),
    /// An entity of this type gave the player a status effect.
    EffectFrom(i32),
    /// The player went into a block of this state (an End gateway).
    EnteredBlock(u16),
}

/// Something known about what happened, by the name conditions ask for it.
#[derive(Clone)]
pub enum Part {
    /// An entity, asked about with conditions on `this`.
    Entity(Subject),
    /// Several, of which each of a list of conditions has to be met by one; by one of
    /// its own when `apart`.
    Entities {
        all: Vec<Subject>,
        apart: bool,
    },
    Item(Stack),
    /// Several, each asked-for item being one of its own.
    Items(Vec<Stack>),
    Number(f64),
    /// The ID of a dimension, loot table or recipe.
    Name(String),
    /// A block or place, asked about with conditions: where, the block's state where the
    /// world has another by now, and the item used.
    Place {
        at: [f64; 3],
        state: Option<u16>,
        tool: Stack,
    },
    /// A place, asked about with a location predicate.
    Spot([f64; 3]),
    Block(u16),
    Harm(Harm),
    /// Damage of which only the type is asked: a killing blow.
    Blow(Harm),
    /// The way between two places.
    Moved {
        from: [f64; 3],
        to: [f64; 3],
    },
    Effects,
}

pub type Parts = Vec<(&'static str, Part)>;

impl Trigger {
    fn name(self) -> &'static str {
        match self {
            Trigger::InventoryChanged => "minecraft:inventory_changed",
            Trigger::Location => "minecraft:location",
            Trigger::ConsumeItem(_) => "minecraft:consume_item",
            Trigger::FishingRodHooked(_) => "minecraft:fishing_rod_hooked",
            Trigger::ChangedDimension { .. } => "minecraft:changed_dimension",
            Trigger::EnchantedItem { .. } => "minecraft:enchanted_item",
            Trigger::SleptInBed => "minecraft:slept_in_bed",
            Trigger::CuredZombieVillager => "minecraft:cured_zombie_villager",
            Trigger::HeroOfTheVillage => "minecraft:hero_of_the_village",
            Trigger::SummonedEntity(_) => "minecraft:summoned_entity",
            Trigger::FilledBucket(_) => "minecraft:filled_bucket",
            Trigger::EffectFrom(_) => "minecraft:effects_changed",
            Trigger::EnteredBlock(_) => "minecraft:enter_block",
        }
    }

    fn parts(self, at: [f64; 3]) -> Parts {
        match self {
            Trigger::InventoryChanged
            | Trigger::Location
            | Trigger::SleptInBed
            | Trigger::CuredZombieVillager
            | Trigger::HeroOfTheVillage => Vec::new(),
            Trigger::SummonedEntity(kind) => {
                vec![("entity", Part::Entity(Subject::of(kind, at)))]
            }
            Trigger::EffectFrom(kind) => vec![
                ("source", Part::Entity(Subject::of(kind, at))),
                ("effects", Part::Effects),
            ],
            Trigger::ConsumeItem(stack)
            | Trigger::FilledBucket(stack)
            | Trigger::FishingRodHooked(stack) => vec![("item", Part::Item(stack))],
            Trigger::ChangedDimension { from, to } => vec![
                ("from", Part::Name(from.to_owned())),
                ("to", Part::Name(to.to_owned())),
            ],
            Trigger::EnchantedItem { item, levels } => vec![
                ("item", Part::Item(item)),
                ("levels", Part::Number(f64::from(levels))),
            ],
            Trigger::EnteredBlock(state) => {
                vec![
                    ("blocks", Part::Block(state)),
                    ("state", Part::Block(state)),
                ]
            }
        }
    }
}

/// The frame drawn around an advancement, in protocol order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameType {
    Task = 0,
    Challenge = 1,
    Goal = 2,
}

struct Display {
    title: Value,
    description: Value,
    icon: Stack,
    frame: FrameType,
    background: Option<String>,
    show_toast: bool,
    announce: bool,
    hidden: bool,
    /// Where it sits on the advancements screen.
    x: f32,
    y: f32,
}

struct Criterion {
    name: String,
    trigger: String,
    conditions: Compound,
}

pub struct Advancement {
    pub id: String,
    parent: Option<usize>,
    display: Option<Display>,
    criteria: Vec<Criterion>,
    /// Groups of criterion indices: one of each group must be met.
    requirements: Vec<Vec<usize>>,
    telemetry: bool,
    experience: i32,
    /// The recipes it unlocks, the loot tables it gives and the function it runs.
    recipes: Vec<String>,
    loot: Vec<String>,
    function: Option<String>,
}

/// Every advancement, with what links them.
pub struct Tree {
    pub list: Vec<Advancement>,
    by_id: HashMap<String, usize>,
    children: Vec<Vec<usize>>,
    /// Criteria (advancement, criterion) by trigger name.
    by_trigger: HashMap<String, Vec<(usize, usize)>>,
    /// The criteria met by having one item, by item, and the other criteria about
    /// inventories: nearly all are of the first kind, two for every recipe.
    by_item: HashMap<i32, Vec<(usize, usize)>>,
    inventories: Vec<(usize, usize)>,
    /// The criteria met by knowing a recipe, by its ID.
    by_recipe: HashMap<String, Vec<(usize, usize)>>,
    /// The advancements with a place on the screen come first: so many.
    shown: usize,
}

/// The names in a JSON list of strings.
fn names(list: &Value) -> Vec<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| n.as_str().map(full_id))
        .collect()
}

/// The items one of which is all an `inventory_changed` criterion asks for.
fn only_an_item(conditions: &Compound) -> Option<&Tag> {
    let [test] = conditions.list("items").filter(|_| conditions.len() == 1)? else {
        return None;
    };
    test.as_compound().filter(|t| t.len() == 1)?.get("items")
}

/// The advancements, loaded once.
pub fn tree() -> &'static Tree {
    static TREE: OnceLock<Tree> = OnceLock::new();
    TREE.get_or_init(|| Tree::load(&[ADVANCEMENTS_JSON, RECIPE_ADVANCEMENTS_JSON]))
}

fn icon(value: &Value) -> Stack {
    let item = value["id"]
        .as_str()
        .and_then(ItemInfo::id_of)
        .or_else(|| ItemInfo::id_of("minecraft:stone"))
        .unwrap_or(0);
    Stack::new(item, value["count"].as_i64().unwrap_or(1) as i32)
}

impl Tree {
    fn load(files: &[&str]) -> Tree {
        let all: Vec<(String, Value)> = files
            .iter()
            .flat_map(|json| {
                serde_json::from_str::<serde_json::Map<String, Value>>(json)
                    .expect("advancements are valid JSON")
            })
            .collect();
        let mut list = Vec::new();
        let mut parents = Vec::new();
        for (id, a) in &all {
            let criteria: Vec<Criterion> = a["criteria"]
                .as_object()
                .map(|c| {
                    c.iter()
                        .map(|(name, c)| Criterion {
                            name: name.clone(),
                            trigger: c["trigger"].as_str().unwrap_or("").to_owned(),
                            conditions: match crate::item_text::from_json(&c["conditions"]) {
                                Tag::Compound(conditions) => conditions,
                                _ => Compound::new(),
                            },
                        })
                        .collect()
                })
                .unwrap_or_default();
            let index_of = |name: &str| criteria.iter().position(|c| c.name == name);
            // Without requirements every criterion is needed.
            let requirements = match a["requirements"].as_array() {
                Some(groups) => groups
                    .iter()
                    .map(|g| {
                        g.as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|n| index_of(n.as_str()?))
                            .collect()
                    })
                    .collect(),
                None => (0..criteria.len()).map(|i| vec![i]).collect(),
            };
            let display = a.get("display").filter(|d| d.is_object()).map(|d| Display {
                title: d["title"].clone(),
                description: d["description"].clone(),
                icon: icon(&d["icon"]),
                frame: match d["frame"].as_str() {
                    Some("challenge") => FrameType::Challenge,
                    Some("goal") => FrameType::Goal,
                    _ => FrameType::Task,
                },
                background: d["background"].as_str().map(str::to_owned),
                show_toast: d["show_toast"].as_bool().unwrap_or(true),
                announce: d["announce_to_chat"].as_bool().unwrap_or(true),
                hidden: d["hidden"].as_bool().unwrap_or(false),
                x: 0.0,
                y: 0.0,
            });
            parents.push(a["parent"].as_str().map(str::to_owned));
            list.push(Advancement {
                id: id.clone(),
                parent: None,
                display,
                criteria,
                requirements,
                telemetry: a["sends_telemetry_event"].as_bool().unwrap_or(false),
                experience: a["rewards"]["experience"].as_i64().unwrap_or(0) as i32,
                recipes: names(&a["rewards"]["recipes"]),
                loot: names(&a["rewards"]["loot"]),
                function: a["rewards"]["function"].as_str().map(str::to_owned),
            });
        }
        let by_id: HashMap<String, usize> = list
            .iter()
            .enumerate()
            .map(|(i, a)| (a.id.clone(), i))
            .collect();
        let mut children = vec![Vec::new(); list.len()];
        for (i, parent) in parents.into_iter().enumerate() {
            list[i].parent = parent.and_then(|p| by_id.get(&p).copied());
            if let Some(p) = list[i].parent {
                children[p].push(i);
            }
        }
        // Children in a stable order: by name.
        for kids in &mut children {
            kids.sort_by(|&a, &b| list[a].id.cmp(&list[b].id));
        }
        let mut by_trigger: HashMap<String, Vec<(usize, usize)>> = HashMap::default();
        let mut by_item: HashMap<i32, Vec<(usize, usize)>> = HashMap::default();
        let mut by_recipe: HashMap<String, Vec<(usize, usize)>> = HashMap::default();
        let mut inventories = Vec::new();
        for (a, adv) in list.iter().enumerate() {
            for (c, crit) in adv.criteria.iter().enumerate() {
                if crit.trigger == "minecraft:recipe_unlocked" {
                    if let Some(recipe) = crit.conditions.str("recipe") {
                        by_recipe.entry(full_id(recipe)).or_default().push((a, c));
                        continue;
                    }
                }
                if crit.trigger == "minecraft:inventory_changed" {
                    match only_an_item(&crit.conditions) {
                        Some(set) => {
                            for item in crate::components::members("minecraft:item", set) {
                                by_item.entry(item).or_default().push((a, c));
                            }
                        }
                        None => inventories.push((a, c)),
                    }
                    continue;
                }
                by_trigger
                    .entry(crit.trigger.clone())
                    .or_default()
                    .push((a, c));
            }
        }
        let shown = list
            .iter()
            .rposition(|a| a.display.is_some())
            .map_or(0, |last| last + 1);
        let mut tree = Tree {
            list,
            by_id,
            children,
            by_trigger,
            by_item,
            inventories,
            by_recipe,
            shown,
        };
        let roots: Vec<usize> = (0..tree.shown)
            .filter(|&i| tree.list[i].parent.is_none())
            .collect();
        for root in roots {
            let mut row = 0.0;
            tree.place(root, 0.0, &mut row);
        }
        tree
    }

    /// Lays out the subtree under `i`: each level one column further right, each leaf on
    /// a row of its own, and a parent level with its first child.
    fn place(&mut self, i: usize, column: f32, row: &mut f32) -> f32 {
        let kids = self.children[i].clone();
        let y = if kids.is_empty() {
            let y = *row;
            *row += 1.0;
            y
        } else {
            let mut first = None;
            for kid in kids {
                let y = self.place(kid, column + 1.0, row);
                first.get_or_insert(y);
            }
            first.unwrap_or(*row)
        };
        if let Some(d) = &mut self.list[i].display {
            d.x = column;
            d.y = y;
        }
        y
    }

    /// A criterion of an advancement, by both their names.
    pub fn criterion(&self, advancement: &str, name: &str) -> Option<(usize, usize)> {
        let a = self.index(advancement)?;
        let c = self.list[a].criteria.iter().position(|c| c.name == name)?;
        Some((a, c))
    }

    /// The advancements before one, the nearest first.
    pub fn ancestors(&self, a: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.list[a].parent, |&a| self.list[a].parent)
    }

    /// Adds the advancements after one, each branch to its end before the next.
    pub fn descendants(&self, a: usize, all: &mut Vec<usize>) {
        for &child in &self.children[a] {
            all.push(child);
            self.descendants(child, all);
        }
    }

    pub fn index(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied()
    }
}

/// A player's progress: when each criterion was met, in milliseconds since 1970.
#[derive(Debug, Default, Clone)]
pub struct Progress {
    met: HashMap<(usize, usize), i64>,
    /// Saved entries Levitas does not track (the recipe unlocks, datapack ones):
    /// written back unchanged.
    kept: serde_json::Map<String, Value>,
    /// The advancements this player's client has been sent.
    sent: HashSet<usize>,
    /// The inventory as it was last looked through; empty when it has to be again.
    looked: Vec<Stack>,
}

impl Progress {
    fn has(&self, a: usize, c: usize) -> bool {
        self.met.contains_key(&(a, c))
    }

    pub fn is_done(&self, a: usize) -> bool {
        let adv = &tree().list[a];
        !adv.requirements.is_empty()
            && adv
                .requirements
                .iter()
                .all(|group| group.iter().any(|&c| self.has(a, c)))
    }

    /// Whether the advancement `name` is as a predicate wants it: done or not, or its
    /// criteria so.
    pub fn passes(&self, name: &str, want: &Tag) -> bool {
        let Some(a) = tree().index(name) else {
            return false;
        };
        match want {
            Tag::Compound(criteria) => criteria.iter().all(|(name, want)| {
                tree().list[a]
                    .criteria
                    .iter()
                    .position(|c| c.name == name)
                    .is_some_and(|c| self.has(a, c) == (want.as_f64() == Some(1.0)))
            }),
            want => self.is_done(a) == (want.as_f64() == Some(1.0)),
        }
    }

    /// Whether the advancements screen shows `a`: once it, its parent or its grandparent
    /// is done (a tab appears with its root); hidden ones only once done.
    fn visible(&self, a: usize) -> bool {
        let t = tree();
        let Some(display) = &t.list[a].display else {
            return false;
        };
        if self.is_done(a) {
            return true;
        }
        if display.hidden {
            return false;
        }
        let Some(parent) = t.list[a].parent else {
            return false;
        };
        self.is_done(parent) || t.list[parent].parent.is_some_and(|g| self.is_done(g))
    }

    /// The advancements to send that the client lacks: the visible ones, each after its
    /// ancestors (the client drops the whole tree when a parent is missing, as when a
    /// breeding advancement is done before its tab's root).
    fn to_send(&self) -> Vec<usize> {
        let t = tree();
        let mut out: Vec<usize> = Vec::new();
        for a in 0..t.shown {
            if self.sent.contains(&a) || !self.visible(a) {
                continue;
            }
            let mut chain = vec![a];
            let mut top = a;
            while let Some(parent) = t.list[top].parent {
                if self.sent.contains(&parent) {
                    break;
                }
                chain.push(parent);
                top = parent;
            }
            for x in chain.into_iter().rev() {
                if !out.contains(&x) {
                    out.push(x);
                }
            }
        }
        out
    }

    /// The vanilla saved form.
    pub fn to_json(&self) -> Value {
        let t = tree();
        let mut out = serde_json::Map::new();
        let mut ids: Vec<usize> = self.met.keys().map(|&(a, _)| a).collect();
        ids.sort_unstable();
        ids.dedup();
        for a in ids {
            let adv = &t.list[a];
            let mut criteria = serde_json::Map::new();
            for (c, crit) in adv.criteria.iter().enumerate() {
                if let Some(&at) = self.met.get(&(a, c)) {
                    criteria.insert(crit.name.clone(), Value::String(format_date(at)));
                }
            }
            let mut entry = serde_json::Map::new();
            entry.insert("criteria".into(), Value::Object(criteria));
            entry.insert("done".into(), Value::Bool(self.is_done(a)));
            out.insert(adv.id.clone(), Value::Object(entry));
        }
        for (id, entry) in &self.kept {
            out.entry(id.clone()).or_insert_with(|| entry.clone());
        }
        out.insert("DataVersion".into(), Value::from(DATA_VERSION));
        Value::Object(out)
    }

    pub fn from_json(json: &Value) -> Progress {
        let t = tree();
        let mut progress = Progress::default();
        let Some(all) = json.as_object() else {
            return progress;
        };
        for (id, entry) in all {
            let Some(a) = t.index(id) else {
                if id != "DataVersion" {
                    progress.kept.insert(id.clone(), entry.clone());
                }
                continue;
            };
            for (name, date) in entry["criteria"].as_object().into_iter().flatten() {
                if let Some(c) = t.list[a].criteria.iter().position(|c| &c.name == name) {
                    let at = date
                        .as_str()
                        .and_then(parse_date)
                        .unwrap_or_else(now_millis);
                    progress.met.insert((a, c), at);
                }
            }
        }
        progress
    }
}

fn now_millis() -> i64 {
    if cfg!(test) {
        return 1_800_000_000_000; // so that the same happens in every run
    }
    std::time::UNIX_EPOCH
        .elapsed()
        .map_or(0, |d| d.as_millis() as i64)
}

/// Days since 1970-01-01 to a calendar date (the proleptic Gregorian calendar).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// A calendar date to days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A time as vanilla writes it in advancement files: `2026-11-01 12:30:00 +0000`.
fn format_date(millis: i64) -> String {
    let secs = millis.div_euclid(1000);
    let (y, m, d) = civil(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} +0000",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

fn parse_date(text: &str) -> Option<i64> {
    let (date, rest) = text.split_once(' ')?;
    let (time, zone) = rest.split_once(' ').unwrap_or((rest, "+0000"));
    let mut d = date.split('-').map(|p| p.parse::<i64>());
    let (y, m, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let mut t = time.split(':').map(|p| p.parse::<i64>());
    let (h, min, s) = (t.next()?.ok()?, t.next()?.ok()?, t.next()?.ok()?);
    let sign = if zone.starts_with('-') { -1 } else { 1 };
    let offset = zone
        .trim_start_matches(['+', '-'])
        .parse::<i64>()
        .unwrap_or(0);
    let offset = sign * (offset / 100 * 3600 + offset % 100 * 60);
    let days = days_from_civil(y, m as u32, day as u32);
    Some(((days * 86_400 + h * 3600 + min * 60 + s) - offset) * 1000)
}

/// A JSON text component as the network's NBT form.
fn json_tag(value: &Value) -> Tag {
    match value {
        Value::Object(o) => {
            let mut c = Compound::new();
            for (k, v) in o {
                c.insert(k.as_str(), json_tag(v));
            }
            Tag::Compound(c)
        }
        Value::Array(list) => {
            // NBT lists hold one type; text lists are made compounds throughout.
            Tag::List(
                list.iter()
                    .map(|v| match json_tag(v) {
                        Tag::Compound(c) => Tag::Compound(c),
                        Tag::String(s) => Tag::Compound(Compound::new().with("text", s)),
                        other => Tag::Compound(Compound::new().with("", other)),
                    })
                    .collect(),
            )
        }
        Value::String(s) => Tag::String(s.clone()),
        Value::Bool(b) => Tag::Byte(i8::from(*b)),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Tag::Int(i as i32),
            None => Tag::Double(n.as_f64().unwrap_or(0.0)),
        },
        Value::Null => Tag::String(String::new()),
    }
}

fn text(packet: Writer, value: &Value) -> Writer {
    packet.bytes(&levitas_nbt::to_network(&json_tag(value)))
}

/// One advancement as the update packet carries it.
fn write_advancement(mut packet: Writer, a: usize) -> Writer {
    let t = tree();
    let adv = &t.list[a];
    packet = packet.string(&adv.id);
    packet = match adv.parent {
        Some(p) => packet.bool(true).string(&t.list[p].id),
        None => packet.bool(false),
    };
    packet = match &adv.display {
        None => packet.bool(false),
        Some(d) => {
            let mut packet = text(text(packet.bool(true), &d.title), &d.description);
            // The icon is an item stack template: item, count, components.
            packet = write_template(packet, d.icon).varint(d.frame as i32);
            let flags = i32::from(d.background.is_some())
                | i32::from(d.show_toast) << 1
                | i32::from(d.hidden) << 2;
            packet = packet.i32(flags);
            if let Some(background) = &d.background {
                packet = packet.string(background);
            }
            packet
        }
    };
    packet = packet.varint(adv.requirements.len() as i32);
    for group in &adv.requirements {
        packet = packet.varint(group.len() as i32);
        for &c in group {
            packet = packet.string(&adv.criteria[c].name);
        }
    }
    // Since 26.x the place on the screen ends every advancement, shown or not (seen in
    // a vanilla 26.3 server's packets; the wiki still has it inside the display).
    let (x, y) = adv.display.as_ref().map_or((0.0, 0.0), |d| (d.x, d.y));
    packet.bool(adv.telemetry).f32(x).f32(y)
}

fn write_progress(mut packet: Writer, progress: &Progress, a: usize) -> Writer {
    let adv = &tree().list[a];
    packet = packet.string(&adv.id).varint(adv.criteria.len() as i32);
    for (c, crit) in adv.criteria.iter().enumerate() {
        packet = packet.string(&crit.name);
        packet = match progress.met.get(&(a, c)) {
            Some(&at) => packet.bool(true).i64(at),
            None => packet.bool(false),
        };
    }
    packet
}

/// An advancements update: newly shown advancements, then the progress of `changed`.
fn update_packet(
    reset: bool,
    added: &[usize],
    progress: &Progress,
    changed: &[usize],
    show: bool,
) -> Writer {
    let mut packet = Writer::packet(clientbound::UPDATE_ADVANCEMENTS)
        .bool(reset)
        .varint(added.len() as i32);
    for &a in added {
        packet = write_advancement(packet, a);
    }
    packet = packet.varint(0).varint(changed.len() as i32); // nothing removed
    for &a in changed {
        packet = write_progress(packet, progress, a);
    }
    packet.bool(show)
}

impl World {
    /// Whether a condition named `key` of a criterion is met by what is known.
    fn part_passes(&self, part: &Part, value: &Tag, at: [f64; 3], id: i32) -> bool {
        let meets = |condition: &Tag, s: &Subject| {
            self.passes(
                condition,
                &Asked {
                    this: Some(s),
                    origin: Some(at),
                    ..Asked::default()
                },
            )
        };
        match part {
            Part::Entity(s) => meets(value, s),
            Part::Entities { all, apart } => {
                let wanted = value.as_list().unwrap_or(std::slice::from_ref(value));
                if *apart {
                    each_by_its_own(wanted, all, &meets)
                } else {
                    wanted.iter().all(|w| all.iter().any(|s| meets(w, s)))
                }
            }
            Part::Item(stack) => predicates::item(value, stack),
            Part::Items(all) => value
                .as_list()
                .is_some_and(|w| each_by_its_own(w, all, &predicates::item)),
            Part::Number(n) => predicates::range(value, *n),
            Part::Name(name) => match value {
                Tag::List(l) => l
                    .iter()
                    .any(|v| v.as_str().map(full_id).as_deref() == Some(name)),
                v => v.as_str().map(full_id).as_deref() == Some(name),
            },
            Part::Place { at, state, tool } => self.passes(
                value,
                &Asked {
                    origin: Some(*at),
                    state: *state,
                    tool: Some(*tool),
                    ..Asked::default()
                },
            ),
            Part::Spot(at) => self.place_passes(value, *at, None),
            Part::Block(state) => match value {
                // Either the blocks, or the properties of the state.
                Tag::Compound(_) => super::conditions::state_passes(*state, value),
                set => set_contains("minecraft:block", set, crate::blocks::name(*state)),
            },
            Part::Harm(h) => self.harm_passes(value, h, Some(at)),
            Part::Blow(h) => self.harm_type_passes(value, h, Some(at)),
            Part::Moved { from, to } => super::conditions::distance(value, *from, *to),
            Part::Effects => self.players.get(&id).is_some_and(|p| {
                value
                    .as_compound()
                    .is_some_and(|w| super::conditions::effects_pass(w, &p.effects))
            }),
        }
    }

    /// Whether all conditions of a criterion are met. One that nothing is known about
    /// is not.
    fn criterion_met(&self, id: i32, me: &Subject, conditions: &Compound, parts: &Parts) -> bool {
        conditions.iter().all(|(key, value)| {
            if key == "player" {
                let asked = Asked {
                    this: Some(me),
                    origin: Some(me.pos),
                    ..Asked::default()
                };
                return self.passes(value, &asked);
            }
            parts
                .iter()
                .find(|(name, _)| *name == key)
                .is_some_and(|(_, part)| self.part_passes(part, value, me.pos, id))
        })
    }

    /// Whether a player still has criteria of this trigger to meet: worth asking before
    /// working out what is hard to know.
    pub(super) fn awaits(&self, id: i32, trigger: &str) -> bool {
        let Some(candidates) = tree().by_trigger.get(trigger) else {
            return false;
        };
        self.players
            .get(&id)
            .is_some_and(|p| candidates.iter().any(|&(a, c)| !p.advancements.has(a, c)))
    }

    /// Something happened that criteria of `trigger` may be about: grants player `id`
    /// what it meets. `parts` tells what is known about it, and is only asked when the
    /// player still has such criteria to meet.
    pub(super) fn happened(&mut self, id: i32, trigger: &str, parts: impl FnOnce(&World) -> Parts) {
        if !self.awaits(id, trigger) {
            return;
        }
        let parts = parts(self);
        self.meet(id, &tree().by_trigger[trigger], &parts, false);
    }

    /// Grants player `id` those of `candidates` that `parts` meets; `again` tells that this
    /// is asked again and again anyway.
    fn meet(&mut self, id: i32, candidates: &[(usize, usize)], parts: &Parts, again: bool) {
        let (Some(p), Some(me)) = (self.players.get(&id), self.subject(id)) else {
            return;
        };
        let t = tree();
        let met: Vec<(usize, usize)> = candidates
            .iter()
            .copied()
            .filter(|&(a, c)| {
                let met = || self.criterion_met(id, &me, &t.list[a].criteria[c].conditions, parts);
                !p.advancements.has(a, c) && if again { self.met_by_now(met) } else { met() }
            })
            .collect();
        if !met.is_empty() {
            self.grant(id, &met);
        }
    }

    /// Grants whatever criteria `trigger` meets for player `id`, then tells them.
    pub(super) fn advance(&mut self, id: i32, trigger: Trigger) {
        if matches!(trigger, Trigger::InventoryChanged) {
            return self.look_through_items(id);
        }
        if matches!(trigger, Trigger::Location) {
            if self.awaits(id, trigger.name()) {
                let parts = trigger.parts(self.players.get(&id).map_or([0.0; 3], |p| p.pos));
                self.meet(id, &tree().by_trigger[trigger.name()], &parts, true);
            }
            return;
        }
        self.happened(id, trigger.name(), |w| {
            trigger.parts(w.players.get(&id).map_or([0.0; 3], |p| p.pos))
        });
    }

    /// Grants what the player's inventory meets, if it changed since it was last looked
    /// through. Only items that were not there then are looked up, each in the short
    /// list of criteria about it.
    fn look_through_items(&mut self, id: i32) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        // The real inventory: not the crafting grid or its result.
        let now = &p.inventory.slots[CRAFTING_SLOTS..];
        if p.advancements.looked == now {
            return;
        }
        let t = tree();
        let mut met: Vec<(usize, usize)> = Vec::new();
        for (slot, stack) in now.iter().enumerate().filter(|(_, s)| !s.is_empty()) {
            let known = p
                .advancements
                .looked
                .get(slot)
                .is_some_and(|old| old.item == stack.item && !old.is_empty());
            if known {
                continue;
            }
            for &(a, c) in t.by_item.get(&stack.item).into_iter().flatten() {
                if !p.advancements.has(a, c) && !met.contains(&(a, c)) {
                    met.push((a, c));
                }
            }
        }
        p.advancements.looked.clear();
        p.advancements.looked.extend_from_slice(now);
        let others: Vec<(usize, usize)> = t
            .inventories
            .iter()
            .copied()
            .filter(|&(a, c)| !p.advancements.has(a, c))
            .filter(|&(a, c)| inventory_passes(&t.list[a].criteria[c].conditions, now))
            .collect();
        met.extend(others);
        if let Some(me) = self.subject(id).filter(|_| !met.is_empty()) {
            met.retain(|&(a, c)| {
                t.list[a].criteria[c]
                    .conditions
                    .get("player")
                    .is_none_or(|test| {
                        self.passes(
                            test,
                            &Asked {
                                this: Some(&me),
                                origin: Some(me.pos),
                                ..Asked::default()
                            },
                        )
                    })
            });
            if !met.is_empty() {
                self.grant(id, &met);
            }
        }
    }

    /// A player now knows a recipe: the advancements that would teach it are met.
    pub(super) fn recipe_learnt(&mut self, id: i32, recipe: &str) {
        if let Some(candidates) = tree().by_recipe.get(recipe) {
            let parts = vec![("recipe", Part::Name(recipe.to_owned()))];
            self.meet(id, candidates, &parts, false);
        }
    }

    /// A player used `stack` on the block at `pos`, which was `state` if it is not what
    /// it was any more.
    pub(super) fn used_on_block(
        &mut self,
        id: i32,
        pos: BlockPos,
        stack: Stack,
        state: Option<u16>,
    ) {
        self.happened(id, "minecraft:item_used_on_block", |_| {
            let at = [pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5);
            vec![(
                "location",
                Part::Place {
                    at,
                    state,
                    tool: stack,
                },
            )]
        });
    }

    /// Marks criteria met, rewards and announces what that completes, and sends the
    /// changes (and anything they reveal) to the player.
    pub(super) fn grant(&mut self, id: i32, criteria: &[(usize, usize)]) {
        let t = tree();
        let now = now_millis();
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        let was_done: HashSet<usize> = criteria
            .iter()
            .map(|&(a, _)| a)
            .filter(|&a| p.advancements.is_done(a))
            .collect();
        for &key in criteria {
            p.advancements.met.entry(key).or_insert(now);
        }
        let mut changed: Vec<usize> = criteria.iter().map(|&(a, _)| a).collect();
        changed.sort_unstable();
        changed.dedup();
        let completed: Vec<usize> = changed
            .iter()
            .copied()
            .filter(|&a| !was_done.contains(&a) && p.advancements.is_done(a))
            .collect();
        let name = p.profile.name.clone();
        for &a in &completed {
            let adv = &t.list[a];
            if adv.experience > 0 {
                self.give_xp(id, adv.experience);
            }
            if let Some(d) = adv.display.as_ref().filter(|d| d.announce) {
                if crate::rules::bool("show_advancement_messages") {
                    // Every player on the server, in any dimension.
                    self.announce(announcement(&name, d));
                }
            }
        }
        self.sync_advancements(id, &changed, false);
        for a in completed {
            self.reward(id, &t.list[a]);
        }
    }

    /// The recipes and loot a completed advancement gives.
    pub(super) fn reward(&mut self, id: i32, adv: &'static Advancement) {
        if self.rewarded_later(id, adv) {
            return; // it may run functions, which reach anywhere
        }
        if !adv.recipes.is_empty() {
            self.unlock_recipes(id, adv.recipes.iter().map(String::as_str));
        }
        for table in &adv.loot {
            self.give_loot(id, table);
        }
        if let Some(function) = &adv.function {
            self.run_reward(id, function);
        }
    }

    /// Grants `which` to a player or takes them back. Returns how many changed.
    pub(super) fn change_progress(&mut self, id: i32, grant: bool, which: &[usize]) -> usize {
        let t = tree();
        let Some(p) = self.players.get_mut(&id) else {
            return 0;
        };
        if grant {
            let open: Vec<usize> = which
                .iter()
                .copied()
                .filter(|&a| !p.advancements.is_done(a) && !t.list[a].criteria.is_empty())
                .collect();
            let criteria: Vec<(usize, usize)> = open
                .iter()
                .flat_map(|&a| (0..t.list[a].criteria.len()).map(move |c| (a, c)))
                .collect();
            if !criteria.is_empty() {
                self.grant(id, &criteria);
            }
            return open.len();
        }
        let which: HashSet<usize> = which.iter().copied().collect();
        let begun: HashSet<usize> = p
            .advancements
            .met
            .keys()
            .map(|&(a, _)| a)
            .filter(|a| which.contains(a))
            .collect();
        p.advancements.met.retain(|(a, _), _| !begun.contains(a));
        p.advancements.looked.clear();
        if !begun.is_empty() {
            self.sync_advancements(id, &[], true);
        }
        begun.len()
    }

    /// Grants a player one criterion or takes it back. Returns whether that changed it.
    pub(super) fn change_criterion(&mut self, id: i32, grant: bool, key: (usize, usize)) -> bool {
        let Some(p) = self.players.get_mut(&id) else {
            return false;
        };
        if p.advancements.has(key.0, key.1) == grant {
            return false;
        }
        if grant {
            self.grant(id, &[key]);
        } else {
            p.advancements.met.remove(&key);
            p.advancements.looked.clear();
            self.sync_advancements(id, &[], true);
        }
        true
    }

    /// Sends the player the advancements they can now see that they had not been sent,
    /// and the progress of `changed` (of everything visible when `reset`).
    pub(super) fn sync_advancements(&mut self, id: i32, changed: &[usize], reset: bool) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        if reset {
            p.advancements.sent.clear();
        }
        let progress = &p.advancements;
        let added = progress.to_send();
        let mut update: Vec<usize> = changed
            .iter()
            .copied()
            .filter(|a| progress.sent.contains(a) || added.contains(a))
            .collect();
        for &a in &added {
            if !update.contains(&a) {
                update.push(a);
            }
        }
        if !reset && added.is_empty() && update.is_empty() {
            return;
        }
        // A vanilla 26.3 server sets the last flag on every update, the first included.
        let packet = update_packet(reset, &added, progress, &update, true);
        p.advancements.sent.extend(added);
        self.send(id, packet);
    }

    /// Checks inventories and positions against their criteria now and then.
    pub(super) fn tick_advancements(&mut self) {
        self.tick_ways();
        self.tick_items_in_use();
        if !self.now().is_multiple_of(CHECK_TICKS) {
            return;
        }
        let ids: Vec<i32> = self
            .players
            .iter()
            .filter(|(_, p)| p.takes_part())
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            self.advance(id, Trigger::InventoryChanged);
            self.advance(id, Trigger::Location);
        }
    }

    fn advancements_path(&self, uuid: u128) -> PathBuf {
        self.dir
            .join("players")
            .join("advancements")
            .join(format!("{}.json", storage::uuid_string(uuid)))
    }

    /// Reads a joining player's progress.
    pub(super) fn load_advancements(&mut self, id: i32) {
        let Some(p) = self.players.get(&id) else {
            return;
        };
        let path = self.advancements_path(p.profile.uuid);
        let progress = super::storage::read_json(&path)
            .map(|json| Progress::from_json(&json))
            .unwrap_or_default();
        if let Some(p) = self.players.get_mut(&id) {
            p.advancements = progress;
        }
    }

    pub(super) fn save_advancements(&self, id: i32) {
        let Some(p) = self.players.get(&id) else {
            return;
        };
        let path = self.advancements_path(p.profile.uuid);
        let json = p.advancements.to_json();
        let saved = path
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| super::storage::write_atomic(&path, json.to_string().as_bytes()));
        if let Err(e) = saved {
            error!("could not save advancements to {}: {e}", path.display());
        }
    }
}

/// Matches every wanted thing with one of its own.
fn each_by_its_own<T>(wanted: &[Tag], all: &[T], fits: &dyn Fn(&Tag, &T) -> bool) -> bool {
    fn next<T>(
        wanted: &[Tag],
        all: &[T],
        used: &mut Vec<bool>,
        fits: &dyn Fn(&Tag, &T) -> bool,
    ) -> bool {
        let Some((first, rest)) = wanted.split_first() else {
            return true;
        };
        (0..all.len()).any(|i| {
            if used[i] || !fits(first, &all[i]) {
                return false;
            }
            used[i] = true;
            let found = next(rest, all, used, fits);
            used[i] = false;
            found
        })
    }
    // Far more than anything vanilla asks for, and few enough to be tried out.
    wanted.len() <= all.len()
        && wanted.len() <= 12
        && next(wanted, all, &mut vec![false; all.len()], fits)
}

/// Whether an inventory meets the conditions of an `inventory_changed` criterion, the
/// one on the player aside.
fn inventory_passes(conditions: &Compound, slots: &[Stack]) -> bool {
    conditions.iter().all(|(key, value)| match key {
        "player" => true,
        "items" => value.as_list().is_some_and(|tests| {
            tests
                .iter()
                .all(|test| slots.iter().any(|s| predicates::item(test, s)))
        }),
        "slots" => value.as_compound().is_some_and(|c| {
            let count =
                |test: &dyn Fn(&Stack) -> bool| slots.iter().filter(|s| test(s)).count() as f64;
            predicates::in_range(c, "empty", count(&|s| s.is_empty()))
                && predicates::in_range(c, "occupied", count(&|s| !s.is_empty()))
                && predicates::in_range(
                    c,
                    "full",
                    count(&|s| !s.is_empty() && s.count >= s.max_stack()),
                )
        }),
        _ => false,
    })
}

/// "<player> has made the advancement [<title>]", as a chat message.
fn announcement(player: &str, d: &Display) -> Writer {
    let (key, color) = match d.frame {
        FrameType::Task => ("chat.type.advancement.task", "green"),
        FrameType::Goal => ("chat.type.advancement.goal", "green"),
        FrameType::Challenge => ("chat.type.advancement.challenge", "dark_purple"),
    };
    let message = serde_json::json!({
        "translate": key,
        "with": [
            {"text": player},
            {"translate": "chat.square_brackets", "with": [d.title], "color": color},
        ],
    });
    text(Writer::packet(clientbound::SYSTEM_CHAT), &message).bool(false)
}

/// Whether a player has the advancement called `name`, for tests.
#[cfg(test)]
pub(super) fn done(w: &World, id: i32, name: &str) -> bool {
    let a = tree().index(name).expect(name);
    w.players[&id].advancements.is_done(a)
}

/// The criteria of all advancements with a place on the screen: the advancement, the
/// criterion, its trigger and its conditions.
#[cfg(test)]
pub(super) fn displayed_criteria(
) -> Vec<(&'static str, &'static str, &'static str, &'static Compound)> {
    let t = tree();
    t.list
        .iter()
        .filter(|a| a.display.is_some())
        .flat_map(|a| {
            a.criteria
                .iter()
                .map(|c| (&*a.id, &*c.name, &*c.trigger, &c.conditions))
        })
        .collect()
}

/// Whether a player has met a criterion.
#[cfg(test)]
pub(super) fn met(w: &World, id: i32, advancement: &str, name: &str) -> bool {
    let a = tree().index(advancement).expect(advancement);
    let c = &tree().list[a].criteria;
    let c = c.iter().position(|c| c.name == name).expect(name);
    w.players[&id].advancements.has(a, c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    fn world_with_player() -> (World, i32, mpsc::Receiver<Frame>) {
        let dir = std::env::temp_dir().join(format!(
            "levitas-advancements-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        let (mut world, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        world.chunk(0, 0);
        let (out, frames) = mpsc::channel(100_000);
        let id = next_entity_id();
        let profile = Profile {
            name: "Alice".to_owned(),
            uuid: 1,
            properties: Vec::new(),
        };
        world
            .players
            .insert(id, Player::new(profile, out, [0.5, -60.0, 0.5]));
        (world, id, frames)
    }

    #[test]
    fn waxing_and_scraping_copper_count() {
        let (mut w, alice, _frames) = world_with_player();
        w.advance(alice, Trigger::Location); // sets the tracking up
        let stack = |name: &str| Stack::new(ItemInfo::id_of(name).unwrap(), 1);
        let state = |name: &str| BlockInfo::by_name(name).unwrap().default_state;
        let at = BlockPos::new(0, -61, 0);
        let (comb, axe) = (stack("minecraft:honeycomb"), stack("minecraft:iron_axe"));
        let (on, off) = ("minecraft:husbandry/wax_on", "minecraft:husbandry/wax_off");
        w.used_on_block(alice, at, comb, Some(state("minecraft:stone")));
        w.used_on_block(alice, at, axe, Some(state("minecraft:exposed_copper")));
        assert!(!done(&w, alice, on) && !done(&w, alice, off));
        w.used_on_block(alice, at, comb, Some(state("minecraft:exposed_copper")));
        assert!(done(&w, alice, on) && !done(&w, alice, off));
        w.used_on_block(
            alice,
            at,
            axe,
            Some(state("minecraft:waxed_exposed_copper")),
        );
        assert!(done(&w, alice, off));
    }

    #[test]
    fn saved_entries_levitas_does_not_track_are_kept() {
        let saved = serde_json::json!({
            "minecraft:recipes/misc/charcoal": {"criteria": {"has_log": "2026-01-01 10:00:00 +0000"}, "done": true},
            "DataVersion": 4440
        });
        let out = Progress::from_json(&saved).to_json();
        assert!(out.get("minecraft:recipes/misc/charcoal").is_some());
    }

    #[test]
    fn a_done_advancement_is_sent_after_its_undone_ancestors() {
        let t = tree();
        let child = t.index("minecraft:husbandry/breed_an_animal").unwrap();
        let root = t.index("minecraft:husbandry/root").unwrap();
        let mut progress = Progress::default();
        progress.met.insert((child, 0), 1);
        let send = progress.to_send();
        let (at_root, at_child) = (
            send.iter().position(|&a| a == root),
            send.iter().position(|&a| a == child),
        );
        assert!(at_root.is_some() && at_child.is_some(), "{send:?}");
        assert!(at_root < at_child, "the parent goes first");
        // Once sent, they are not sent again.
        progress.sent.extend(send);
        assert!(progress.to_send().is_empty());
    }

    #[test]
    fn the_tree_loads_with_parents_and_places() {
        let t = tree();
        assert!(t.list.len() > 100);
        let root = t.index("minecraft:story/root").unwrap();
        let stone = t.index("minecraft:story/mine_stone").unwrap();
        assert_eq!(t.list[stone].parent, Some(root));
        let (r, s) = (
            t.list[root].display.as_ref().unwrap(),
            t.list[stone].display.as_ref().unwrap(),
        );
        assert_eq!((r.x, s.x), (0.0, 1.0));
        // No two advancements of a tab share a spot.
        let mut spots = HashSet::default();
        for (i, a) in t.list.iter().enumerate() {
            let Some(d) = &a.display else { continue };
            let mut top = i;
            while let Some(p) = t.list[top].parent {
                top = p;
            }
            assert!(spots.insert((top, d.x as i32, d.y as i32)), "{}", a.id);
        }
    }

    #[test]
    fn crafting_a_table_starts_the_story_and_the_next_steps_appear() {
        let (mut w, id, mut frames) = world_with_player();
        w.sync_advancements(id, &[], true);
        let table = ItemInfo::id_of("minecraft:crafting_table").unwrap();
        w.players.get_mut(&id).unwrap().inventory.slots[HOTBAR] = Stack::new(table, 1);
        w.advance(id, Trigger::InventoryChanged);
        assert!(done(&w, id, "minecraft:story/root"));
        assert!(!done(&w, id, "minecraft:story/mine_stone"));
        // A cobblestone gets the next one.
        let cobble = ItemInfo::id_of("minecraft:cobblestone").unwrap();
        w.players.get_mut(&id).unwrap().inventory.slots[HOTBAR + 1] = Stack::new(cobble, 3);
        w.advance(id, Trigger::InventoryChanged);
        assert!(done(&w, id, "minecraft:story/mine_stone"));
        // The client got the tree, then updates.
        let mut updates = 0;
        while let Ok(frame) = frames.try_recv() {
            let body: &[u8] = &frame;
            let mut r = levitas_protocol::Reader::new(body);
            r.varint().unwrap();
            if r.varint().unwrap() == clientbound::UPDATE_ADVANCEMENTS {
                updates += 1;
            }
        }
        assert!(updates >= 3);
    }

    #[test]
    fn conditions_match_what_they_say_and_nothing_else() {
        let (mut w, id, _frames) = world_with_player();
        let blaze = entity_type::NAMES
            .iter()
            .position(|&n| n == "minecraft:blaze")
            .unwrap() as i32;
        let zombie = entity_type::ZOMBIE;
        w.killed_entity(id, Subject::of(zombie, [0.0; 3]), Harm::default());
        assert!(done(&w, id, "minecraft:adventure/kill_a_mob"));
        let kill_all = tree().index("minecraft:adventure/kill_all_mobs").unwrap();
        let has = |w: &World, name: &str| {
            let c = tree().list[kill_all]
                .criteria
                .iter()
                .position(|c| c.name == name)
                .unwrap();
            w.players[&id].advancements.has(kill_all, c)
        };
        assert!(has(&w, "minecraft:zombie") && !has(&w, "minecraft:blaze"));
        w.killed_entity(id, Subject::of(blaze, [0.0; 3]), Harm::default());
        assert!(has(&w, "minecraft:blaze"));
        // Changing dimension: only to where the criterion says.
        w.advance(
            id,
            Trigger::ChangedDimension {
                from: "minecraft:overworld",
                to: "minecraft:the_end",
            },
        );
        assert!(!done(&w, id, "minecraft:story/enter_the_nether"));
        w.advance(
            id,
            Trigger::ChangedDimension {
                from: "minecraft:overworld",
                to: "minecraft:the_nether",
            },
        );
        assert!(done(&w, id, "minecraft:story/enter_the_nether"));
        // The flat world is plains: one biome for Adventuring Time, not a fortress.
        w.advance(id, Trigger::Location);
        let time = tree()
            .index("minecraft:adventure/adventuring_time")
            .unwrap();
        assert!(w.players[&id]
            .advancements
            .met
            .keys()
            .any(|&(a, _)| a == time));
        assert!(!done(&w, id, "minecraft:nether/find_fortress"));
    }

    #[test]
    fn advancements_are_written_as_a_vanilla_26_3_server_writes_them() {
        // Taken apart the way a vanilla 26.3 server's packet was: the icon is an item
        // stack template, and the place on the screen comes after the telemetry flag.
        let t = tree();
        let a = t.index("minecraft:story/mine_stone").unwrap();
        let frame = write_advancement(Writer::packet(0), a).into_frame();
        let mut r = levitas_protocol::Reader::new(&frame);
        r.varint().unwrap(); // length
        r.varint().unwrap(); // packet ID
        assert_eq!(r.string(64).unwrap(), "minecraft:story/mine_stone");
        assert!(r.bool().unwrap());
        assert_eq!(r.string(64).unwrap(), "minecraft:story/root");
        assert!(r.bool().unwrap(), "shown");
        for _ in 0..2 {
            // Title and description: {translate: ...} compounds.
            assert_eq!(r.u8().unwrap(), 10);
            let mut depth = 1;
            while depth > 0 {
                match r.u8().unwrap() {
                    0 => depth -= 1,
                    8 => {
                        let n = r.u16().unwrap() as usize;
                        r.bytes(n).unwrap();
                        let n = r.u16().unwrap() as usize;
                        r.bytes(n).unwrap();
                    }
                    other => panic!("tag {other}"),
                }
            }
        }
        assert_eq!(
            r.varint().unwrap(),
            ItemInfo::id_of("minecraft:wooden_pickaxe").unwrap()
        );
        assert_eq!((r.varint().unwrap(), r.varint().unwrap()), (1, 0));
        r.varint().unwrap(); // components removed
        assert_eq!(r.varint().unwrap(), 0, "a task");
        assert_eq!(r.i32().unwrap(), 2, "a toast, no background");
        assert_eq!((r.varint().unwrap(), r.varint().unwrap()), (1, 1));
        assert_eq!(r.string(64).unwrap(), "get_stone");
        assert!(r.bool().unwrap(), "telemetry");
        assert_eq!(r.f32().unwrap(), 1.0, "one column right of the root");
        r.f32().unwrap();
        assert!(r.bytes(1).is_err());
    }

    #[test]
    fn progress_is_saved_as_vanilla_writes_it() {
        let (mut w, id, _frames) = world_with_player();
        w.advance(id, Trigger::SleptInBed);
        assert!(done(&w, id, "minecraft:adventure/sleep_in_bed"));
        w.save_advancements(id);
        let path = w.advancements_path(1);
        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let entry = &saved["minecraft:adventure/sleep_in_bed"];
        assert_eq!(entry["done"], Value::Bool(true));
        let date = entry["criteria"]["slept_in_bed"].as_str().unwrap();
        assert!(date.ends_with(" +0000") && date.len() == 25, "{date}");
        w.players.get_mut(&id).unwrap().advancements = Progress::default();
        w.load_advancements(id);
        assert!(done(&w, id, "minecraft:adventure/sleep_in_bed"));
        assert_eq!(format_date(0), "1970-01-01 00:00:00 +0000");
        assert_eq!(
            parse_date("2026-11-01 12:30:05 +0000"),
            Some(1_793_536_205_000)
        );
        let at = 1_793_536_205_000;
        assert_eq!(parse_date(&format_date(at)), Some(at));
    }
}
