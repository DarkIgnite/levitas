//! The commands servers of the Paper family have beside vanilla's, for those who are used
//! to them: `/tps`, `/mspt`, `/ram`, `/tpsbar`, `/rambar`, `/ping`, `/uptime`, `/plugins`,
//! and, under `/levitas`, what other servers have under their own names.
//!
//! What they say was written down from outside, from the chat and the boss bars of a
//! running Leaf 26.3. Where Levitas works differently, so do the numbers:
//! - Each dimension ticks on its own. `/tps` and `/mspt` tell of the slowest one,
//!   `/levitas mspt` of each, and `/tpsbar` of the one the player is in.
//! - There is no Java heap with a limit. `/ram` tells what the whole process holds, of
//!   what the machine has.
//! - Chunks near players are either loaded and ticking or not there.
//!
//! Left out are those about things Levitas does not have: the Java heap, Bukkit
//! listeners, plugins to dump, configuration files to reload, and a restart
//! script. What spark tells there is in `monitors.rs`.

use std::collections::BTreeMap;

use levitas_nbt::Compound;
use levitas_protocol::Writer;
use levitas_registry::packet::play::clientbound;

use super::commands::Args;
use super::dimension::Dimension;
use super::pace::Runner;
use super::{frame, World};
use crate::memory::{self, Memory};
use crate::snbt::{Fail, Parsed};
use crate::text::{Text, WriteText};

/// Ticks between two looks at the bars, and between those at the compass.
const BAR_TICKS: u64 = 20;
const COMPASS_TICKS: u64 = 5;
/// Ticks between two updates of the pings in the tab list.
const PING_TICKS: u64 = 600;
/// The high half of the UUIDs of these bars, one beside that of `/bossbar`'s.
const BAR_UUIDS: u128 = 0x626F_7373_6261_4001 << 64;
/// Boss bar colours and the style with 20 notches.
const BLUE: u8 = 1;
const RED: u8 = 2;
const GREEN: u8 = 3;
const YELLOW: u8 = 4;
const NOTCHED_20: u8 = 4;
const GAME_EVENT_WIN: u8 = 4;
const GAME_EVENT_DEMO: u8 = 5;
/// `/levitas entity list` with one kind tells of this many chunks.
const MOST_CHUNKS: usize = 10;

/// How well something does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Grade {
    Good,
    Medium,
    Low,
}

impl Grade {
    /// Good up to one value, medium up to another. For more-is-better, negate all three.
    pub(super) fn of(v: f64, good: f64, medium: f64) -> Grade {
        if v < good {
            Grade::Good
        } else if v < medium {
            Grade::Medium
        } else {
            Grade::Low
        }
    }

    pub(super) fn of_tps(v: f64) -> Grade {
        Grade::of(-v, -18.0, -16.0)
    }

    pub(super) fn of_mspt(v: f64) -> Grade {
        Grade::of(v, 40.0, 50.0)
    }

    pub(super) fn color(self) -> &'static str {
        match self {
            Grade::Good => "green",
            Grade::Medium => "yellow",
            Grade::Low => "red",
        }
    }

    fn bar(self) -> u8 {
        match self {
            Grade::Good => GREEN,
            Grade::Medium => YELLOW,
            Grade::Low => RED,
        }
    }

    /// Text that goes from a light shade to a dark one.
    fn shaded(self, text: &str) -> Text {
        let (from, to) = match self {
            Grade::Good => ([0x55, 0xFF, 0x55], [0x00, 0xAA, 0x00]),
            Grade::Medium => ([0xFF, 0xFF, 0x55], [0xFF, 0xAA, 0x00]),
            Grade::Low => ([0xFF, 0x55, 0x55], [0xAA, 0x00, 0x00]),
        };
        let last = text.chars().count().saturating_sub(1).max(1) as i32;
        let shade = |i: i32| {
            let part = |c: usize| from[c] + (to[c] - from[c]) * i / last;
            format!("#{:02X}{:02X}{:02X}", part(0), part(1), part(2))
        };
        let chars = text.chars().enumerate();
        Text::joined(
            chars
                .map(|(i, c)| colored(c.to_string(), &shade(i as i32)))
                .collect(),
        )
    }
}

pub(super) fn colored(text: impl Into<Text>, color: &str) -> Text {
    text.into().with("color", color)
}

/// The boss bars a player asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Meter {
    Tps,
    Ram,
    Compass,
    Cpu,
}

impl Meter {
    const ALL: [Meter; 4] = [Meter::Tps, Meter::Ram, Meter::Compass, Meter::Cpu];

    fn ticks(self) -> u64 {
        match self {
            Meter::Compass => COMPASS_TICKS,
            _ => BAR_TICKS,
        }
    }

    fn packet(self, action: i32) -> Writer {
        Writer::packet(clientbound::BOSS_EVENT)
            .uuid(BAR_UUIDS | self as u128)
            .varint(action)
    }
}

/// What a player sees of the server: which bars, in which colour each was last sent, and
/// how long their answers take.
#[derive(Debug, Clone, Default)]
pub(super) struct Watching {
    shown: [Option<u8>; Meter::ALL.len()],
    ping: Option<i32>,
}

/// What a bar looks like.
struct Face {
    title: Text,
    full: f32,
    color: u8,
}

/// The slowest of some tick times and rates.
struct Speed {
    tps: [f64; 4],
    /// The average, least and most milliseconds over 5 s, 10 s and a minute.
    mspt: [[f64; 3]; 3],
}

impl Speed {
    fn of(runner: &Runner, rate: f64) -> Speed {
        Speed {
            tps: [5, 60, 300, 900].map(|s| runner.tps(s, rate)),
            mspt: [5, 10, 60].map(|s| runner.mspt(s * 20)),
        }
    }

    fn worst(all: &[(Dimension, Speed)]) -> Speed {
        let mut worst = Speed {
            tps: [f64::INFINITY; 4],
            mspt: [[0.0; 3]; 3],
        };
        for (_, s) in all {
            for i in 0..4 {
                worst.tps[i] = worst.tps[i].min(s.tps[i]);
            }
            for i in 0..3 {
                if s.mspt[i][0] >= worst.mspt[i][0] {
                    worst.mspt[i] = s.mspt[i];
                }
            }
        }
        worst
    }
}

/// `268.7M` or `4.0G`.
pub(super) fn size(bytes: u64) -> String {
    let mb = bytes as f64 / (1 << 20) as f64;
    if mb < 1024.0 {
        format!("{mb:.1}M")
    } else {
        format!("{:.1}G", mb / 1024.0)
    }
}

/// `268.7M/31.9G (1%)`, the first two shaded.
fn memory_parts(m: Memory) -> [Text; 4] {
    let grade = memory_grade(m);
    [
        grade.shaded(&size(m.used)),
        "/".into(),
        grade.shaded(&size(m.total)),
        format!(" ({:.0}%)", m.share() * 100.0).into(),
    ]
}

fn memory_grade(m: Memory) -> Grade {
    Grade::of(f64::from(m.share()), 0.5, 0.75)
}

/// `1.2/0.4/51.3`, each in its colour.
pub(super) fn times<const N: usize>(each: [f64; N]) -> Text {
    let each = each.map(|ms| colored(format!("{ms:.1}"), Grade::of_mspt(ms).color()));
    super::monitors::slashed(each.into())
}

/// Pairs of a label and a number: `Total: 882 Inactive: 0`.
pub(super) fn labelled(pairs: &[(&str, usize)]) -> Text {
    let mut parts = Vec::new();
    for (i, (label, n)) in pairs.iter().enumerate() {
        let gap = if i == 0 { "" } else { " " };
        parts.push(colored(format!("{gap}{label}: "), "blue"));
        parts.push(colored(n.to_string(), "dark_aqua"));
    }
    Text::joined(parts)
}

/// `01 day, 02 hours, 03 minutes, and 04 seconds`, without those in front that are zero.
pub(super) fn long_time(seconds: u64) -> String {
    let parts = [
        (seconds / 86_400, "day", ", "),
        (seconds / 3_600 % 24, "hour", ", "),
        (seconds / 60 % 60, "minute", ", and "),
        (seconds % 60, "second", ""),
    ];
    let mut out = String::new();
    for (i, (n, name, after)) in parts.into_iter().enumerate() {
        if n > 0 || i == 3 || !out.is_empty() {
            let s = if n == 1 { "" } else { "s" };
            // Seconds alone have no zero before them.
            out += &match out.is_empty() && i == 3 {
                true => format!("{n} {name}{s}{after}"),
                false => format!("{n:02} {name}{s}{after}"),
            };
        }
    }
    out
}

/// What a compass shows of the horizon, the way the player looks in the middle.
fn compass(yaw: f32) -> String {
    const WAYS: [&str; 8] = ["S", "SW", "W", "NW", "N", "NE", "E", "SE"];
    const GAP: &str = "  ·  ◈  ·  ◈  ·  ◈  ·  ";
    /// Characters shown to each side of the middle.
    const SIDE: usize = 25;
    let mut round: Vec<char> = Vec::new();
    let mut starts = Vec::new();
    for way in WAYS {
        starts.push(round.len());
        round.extend(way.chars());
        round.extend(GAP.chars());
    }
    starts.push(round.len());
    let eighths = f64::from(yaw.rem_euclid(360.0)) / 45.0;
    let i = (eighths as usize).min(7);
    let between = (starts[i + 1] - starts[i]) as f64 * (eighths - i as f64);
    let middle = starts[i] + between.round() as usize;
    (0..=2 * SIDE)
        .map(|k| round[(middle + round.len() + k - SIDE) % round.len()])
        .collect()
}

/// How the lines of `/version` begin.
pub(super) fn version() -> Text {
    let line = format!(
        "This server is running Levitas version {} (MC: {})",
        env!("CARGO_PKG_VERSION"),
        levitas_protocol::GAME_VERSION
    );
    let hover = Compound::new().with("action", "show_text").with(
        "value",
        Text::tr("chat.copy.click", "Click to Copy to Clipboard", vec![]).into_tag(),
    );
    let click = Compound::new()
        .with("action", "copy_to_clipboard")
        .with("value", line.as_str());
    Text::from(line)
        .with("hover_event", hover)
        .with("click_event", click)
}

pub(super) fn sorry(english: &str) -> Fail {
    Fail::new("commands.levitas.failed", english, vec![])
}

impl Args<'_> {
    pub(super) async fn told(&self, text: Text) {
        self.cx.whisper(self.src, text).await;
    }

    /// The players named, or the one who runs the command.
    async fn players_or_self(&self) -> Parsed<Vec<super::selectors::Found>> {
        if self.get("targets").is_none() && !self.src.player {
            return Err(Fail::new(
                "permissions.requires.player",
                "A player is required to run this command here",
                vec![],
            ));
        }
        self.players("targets").await
    }

    /// Asks every dimension that runs, or the one named.
    pub(super) async fn dimensions<T: Send + 'static>(
        &self,
        f: impl Fn(&mut World) -> T + Clone + Send + 'static,
    ) -> Parsed<Vec<(Dimension, T)>> {
        let only = match self.get("world") {
            Some(_) => Some(self.dimension("world")?),
            None => None,
        };
        let mut out = Vec::new();
        for d in Dimension::ALL {
            if only.is_some_and(|o| o != d) {
                continue;
            }
            // One that does not run has nothing to tell.
            if let Ok(v) = self.cx.at(d, f.clone()).await {
                out.push((d, v));
            }
        }
        if out.is_empty() {
            return Err(sorry("That dimension does not run"));
        }
        Ok(out)
    }

    fn dimension(&self, name: &str) -> Parsed<Dimension> {
        Dimension::from_name(self.text(name)).ok_or_else(|| {
            Fail::new(
                "argument.dimension.invalid",
                "Unknown dimension '%s'",
                vec![self.text(name).into()],
            )
        })
    }

    async fn speeds(&self) -> Parsed<Vec<(Dimension, Speed)>> {
        self.dimensions(|w| Speed::of(&w.runner, f64::from(w.pace.rate())))
            .await
    }
}

pub(super) async fn run(a: Args<'_>, first: &str) -> Parsed<i32> {
    match first {
        "tps" => tps(a).await,
        "mspt" => mspt(a).await,
        "ram" => {
            let m = memory::now().ok_or_else(|| sorry("Memory use is not known here"))?;
            let mut parts = vec![colored("Ram Usage: ", "green")];
            parts.extend(memory_parts(m).map(|t| t.or("color", "green")));
            a.told(Text::joined(parts)).await;
            Ok((m.used >> 20) as i32)
        }
        "uptime" => {
            let up = a.cx.here(|w| w.runner.uptime()).await.as_secs();
            let line = format!("Server uptime is {}", long_time(up));
            a.told(colored(line, "green")).await;
            Ok(up.min(i32::MAX as u64) as i32)
        }
        "ping" => pings_of(a).await,
        "tpsbar" => toggle(a, Meter::Tps, "Tpsbar").await,
        "rambar" => toggle(a, Meter::Ram, "Rambar").await,
        "cpubar" => toggle(a, Meter::Cpu, "Cpubar").await,
        "compass" => toggle(a, Meter::Compass, "Compass").await,
        "credits" => show_screen(a, GAME_EVENT_WIN, 1.0, "the end credits").await,
        "demo" => show_screen(a, GAME_EVENT_DEMO, 0.0, "the demo screen").await,
        "plugins" | "pl" => {
            a.told(colored("Server Plugins (0):", "white")).await;
            a.told(colored("Levitas cannot load plugins yet", "gray"))
                .await;
            Ok(0)
        }
        "about" | "ver" => {
            a.told(version()).await;
            Ok(1)
        }
        "version" => {
            a.told(version()).await;
            super::admin::version(a).await
        }
        _ => super::monitors::run(a).await,
    }
}

/// How long the client of each of some players takes to answer.
pub(super) async fn pings_of(a: Args<'_>) -> Parsed<i32> {
    let mut last = 0;
    for who in a.players_or_self().await? {
        let ping = a.cx.on(&who, |w, id| w.players.get(&id)?.ping());
        last = ping.await.flatten().unwrap_or(0);
        let line = Text::joined(vec![
            who.name.clone().into(),
            format!("'s ping is {last}ms").into(),
        ]);
        a.told(line.with("color", "green")).await;
    }
    Ok(last)
}

/// The tools among what `/levitas` has.
pub(super) async fn tool(a: Args<'_>, what: &str) -> Parsed<i32> {
    match what {
        "version" => {
            a.told(version()).await;
            Ok(1)
        }
        "mspt" => {
            let all = a.speeds().await?;
            a.told(mspt_heading()).await;
            for (d, s) in &all {
                let line = vec![
                    colored(format!("{}: ", d.name()), "aqua"),
                    Text::list(s.mspt.map(times).to_vec()),
                ];
                a.told(Text::joined(line)).await;
            }
            Ok(all.len() as i32)
        }
        "chunkinfo" => chunk_info(a).await,
        "entity" => entity_list(a).await,
        "mobcaps" => {
            let all = a.dimensions(|w| super::natural_spawning::caps(w)).await?;
            for (d, (chunks, caps)) in &all {
                a.told(Text::joined(vec![
                    "Mobcaps for world: ".into(),
                    colored(d.name(), "aqua"),
                    format!(" ({chunks} spawnable chunks)").into(),
                ]))
                .await;
                a.told(caps_line(caps)).await;
            }
            Ok(all.len() as i32)
        }
        "playermobcaps" => {
            let players = a.players_or_self().await?;
            for who in &players {
                let caps = a.cx.on(who, |w, id| {
                    let pos = w.players.get(&id)?.pos;
                    Some(super::natural_spawning::caps_around(w, pos))
                });
                let Some(caps) = caps.await.flatten() else {
                    continue;
                };
                a.told(Text::joined(vec![
                    "Mobcaps for player: ".into(),
                    colored(who.name.clone(), "green"),
                ]))
                .await;
                a.told(caps_line(&caps)).await;
            }
            Ok(players.len() as i32)
        }
        "dumpitem" => {
            let who = a.players_or_self().await?.swap_remove(0);
            let item = a.cx.on(&who, |w, id| {
                let p = w.players.get(&id)?;
                let held = p.inventory.held(p.held);
                (!held.is_empty()).then(|| held.to_nbt())
            });
            let item = item.await.flatten().unwrap_or_default();
            let id = item.str("id").unwrap_or("minecraft:air").to_owned();
            let mut parts = vec![colored(id, "yellow")];
            for (name, value) in item
                .compound("components")
                .into_iter()
                .flat_map(|c| c.iter())
            {
                parts.push(colored(format!("\n  {name}: "), "aqua"));
                parts.push(crate::text::pretty(value, false));
            }
            a.told(Text::joined(parts)).await;
            Ok(1)
        }
        "fixlight" => fix_light(a).await,
        _ => Err(sorry("There is no such tool")),
    }
}

async fn tps(a: Args<'_>) -> Parsed<i32> {
    let speed = Speed::worst(&a.speeds().await?);
    let each = speed.tps.map(|v| {
        // As on other servers a star marks more than there should be.
        let star = if v > 21.0 { "*" } else { "" };
        colored(
            format!("{star}{:.1}", v.min(20.0)),
            Grade::of_tps(v).color(),
        )
    });
    a.told(Text::joined(vec![
        colored("TPS from last 5s, 1m, 5m, 15m: ", "gold"),
        Text::list(each.to_vec()),
    ]))
    .await;
    if a.last() == "mem" {
        let m = memory::now().ok_or_else(|| sorry("Memory use is not known here"))?;
        let line = format!("{}/{} mb", m.used >> 20, m.total >> 20);
        a.told(Text::joined(vec![
            colored("Current Memory Usage: ", "gold"),
            colored(line, "green"),
        ]))
        .await;
    }
    Ok(speed.tps[0] as i32)
}

fn mspt_heading() -> Text {
    let mut parts = vec![colored("Server tick times ", "gold")];
    for (i, word) in ["avg", "min", "max"].into_iter().enumerate() {
        parts.push(colored(if i == 0 { "(" } else { "/" }, "yellow"));
        parts.push(colored(word, "gray"));
    }
    parts.push(colored(")", "yellow"));
    parts.push(colored(" from last 5s, 10s, 1m:", "gold"));
    Text::joined(parts)
}

async fn mspt(a: Args<'_>) -> Parsed<i32> {
    let speed = Speed::worst(&a.speeds().await?);
    a.told(mspt_heading()).await;
    a.told(Text::joined(vec![
        colored("◴ ", "gold"),
        Text::list(speed.mspt.map(times).to_vec()),
    ]))
    .await;
    Ok(speed.mspt[0][0] as i32)
}

async fn toggle(a: Args<'_>, meter: Meter, name: &str) -> Parsed<i32> {
    let players = a.players_or_self().await?;
    for who in &players {
        let on = a.cx.on(who, move |w, id| w.toggle_meter(id, meter));
        let Some(on) = on.await else { continue };
        let state = match on {
            true => colored(Text::tr("options.on", "ON", vec![]), "green"),
            false => colored(Text::tr("options.off", "OFF", vec![]), "red"),
        };
        a.told(Text::joined(vec![
            colored(format!("{name} toggled "), "green"),
            state,
            colored(" for ", "green"),
            colored(who.name.clone(), "green"),
        ]))
        .await;
    }
    Ok(players.len() as i32)
}

/// Shows players a screen their client has.
async fn show_screen(a: Args<'_>, event: u8, value: f32, what: &str) -> Parsed<i32> {
    let players = a.players_or_self().await?;
    for who in &players {
        a.cx.on(who, move |w, id| {
            let packet = Writer::packet(clientbound::GAME_EVENT).u8(event).f32(value);
            w.send(id, packet);
        })
        .await;
        let line = vec![
            who.name.clone().into(),
            format!(" has been shown {what}").into(),
        ];
        a.told(Text::joined(line).with("color", "green")).await;
    }
    Ok(players.len() as i32)
}

async fn chunk_info(a: Args<'_>) -> Parsed<i32> {
    let all = a.dimensions(|w| w.chunk_counts()).await?;
    let line = |[total, ticking]: [usize; 2]| {
        labelled(&[
            ("Total", total),
            ("Inactive", total - ticking),
            ("Full", 0),
            ("Block Ticking", 0),
            ("Entity Ticking", ticking),
        ])
    };
    let mut sum = [0, 0];
    let head = |name: &str| {
        Text::joined(vec![
            colored("Chunks in ", "blue"),
            colored(name, "green"),
            colored(":", "dark_aqua"),
        ])
    };
    for &(d, counts) in &all {
        sum = [sum[0] + counts[0], sum[1] + counts[1]];
        a.told(head(d.name())).await;
        a.told(line(counts)).await;
    }
    if all.len() > 1 {
        a.told(head("all listed worlds")).await;
        a.told(line(sum)).await;
    }
    Ok(sum[0] as i32)
}

/// How many of a kind of entity tick and how many do not, and in which chunks they are.
#[derive(Default)]
struct Herd {
    ticking: usize,
    still: usize,
    chunks: BTreeMap<(i32, i32), usize>,
}

async fn entity_list(a: Args<'_>) -> Parsed<i32> {
    if !a.path().contains(" list") {
        let usage = "Use /levitas entity list [filter] [world] to get entity info that matches the optional filter.";
        a.told(colored(usage, "red")).await;
        return Ok(0);
    }
    let only = a.get("filter").map(|_| a.id("filter"));
    let at = match a.get("world") {
        Some(_) => a.dimension("world")?,
        None => a.src.dimension,
    };
    let herds = a.cx.at(at, |w| w.herds()).await?;
    let mut herds: Vec<(String, Herd)> = herds
        .into_iter()
        .filter(|(kind, _)| only.as_ref().is_none_or(|o| o == kind))
        .collect();
    if herds.is_empty() {
        return Err(sorry("No entities found."));
    }
    herds.sort_by_key(|(_, h)| std::cmp::Reverse(h.ticking + h.still));
    let ticking: usize = herds.iter().map(|h| h.1.ticking).sum();
    let still: usize = herds.iter().map(|h| h.1.still).sum();
    let total = format!("Total Ticking: {ticking}, Total Non-Ticking: {still}");
    a.told(total.into()).await;
    if let (Some(_), [(kind, herd)]) = (&only, &herds[..]) {
        a.told(format!("Chunks with the most of {kind}:").into())
            .await;
        let mut chunks: Vec<_> = herd.chunks.iter().collect();
        chunks.sort_by_key(|(_, &n)| std::cmp::Reverse(n));
        for (&(x, z), n) in chunks.into_iter().take(MOST_CHUNKS) {
            // A click takes one there, as far up as they are now.
            let go = format!(
                "/execute in {} run tp @s {} ~ {}",
                at.name(),
                x * 16 + 8,
                z * 16 + 8
            );
            let click = Compound::new()
                .with("action", "suggest_command")
                .with("command", go);
            let line = Text::from(format!("  {n}: {x}, {z}"));
            a.told(line.with("click_event", click)).await;
        }
    } else {
        for (kind, h) in &herds {
            a.told(format!("  {} ({}) : {kind}", h.ticking, h.still).into())
                .await;
        }
    }
    Ok((ticking + still) as i32)
}

/// `monster: 43/70 | creature: 3/10`.
fn caps_line(caps: &[(&'static str, usize, usize)]) -> Text {
    let mut parts = Vec::new();
    for &(name, n, cap) in caps {
        if !parts.is_empty() {
            parts.push(colored(" | ", "gray"));
        }
        let full = if n >= cap { "red" } else { "green" };
        parts.push(colored(format!("{name}: "), "gray"));
        parts.push(colored(n.to_string(), full));
        parts.push(colored(format!("/{cap}"), "gray"));
    }
    Text::joined(parts)
}

async fn fix_light(a: Args<'_>) -> Parsed<i32> {
    let who = a.players_or_self().await?.swap_remove(0);
    let radius = a.int("radius", 2);
    let started = std::time::Instant::now();
    let done = a.cx.on(&who, move |w, id| {
        let centre = w.players.get(&id)?.center;
        Some(w.relight(centre, radius))
    });
    let done = done.await.flatten().unwrap_or(0);
    let took = started.elapsed().as_secs_f64() * 1000.0;
    a.told(Text::joined(vec![
        colored("Relit ", "dark_aqua"),
        colored(done.to_string(), "yellow"),
        colored(" chunks. Took ", "dark_aqua"),
        colored(format!("{took:.1}ms"), "yellow"),
    ]))
    .await;
    Ok(done as i32)
}

impl super::Player {
    /// How long their client takes to answer, in milliseconds.
    pub(super) fn ping(&self) -> Option<i32> {
        self.watching.ping
    }
}

impl World {
    /// All loaded chunks, and those that tick: near a player or kept loaded.
    pub(super) fn chunk_counts(&mut self) -> [usize; 2] {
        let ticking = self.chunks.keys().filter(|&c| self.is_ticking(c)).count();
        [self.chunks.len(), ticking]
    }

    fn is_ticking(&self, chunk: (i32, i32)) -> bool {
        self.forced.contains(&chunk) || self.players.values().any(|p| p.loaded.contains(&chunk))
    }

    fn herds(&mut self) -> BTreeMap<String, Herd> {
        let mut out: BTreeMap<String, Herd> = BTreeMap::new();
        self.each_entity(false, &mut |s| {
            let chunk = (
                (s.pos[0].floor() as i32) >> 4,
                (s.pos[2].floor() as i32) >> 4,
            );
            let herd = out.entry(s.kind.to_owned()).or_default();
            if self.is_ticking(chunk) {
                herd.ticking += 1;
            } else {
                herd.still += 1;
            }
            *herd.chunks.entry(chunk).or_default() += 1;
        });
        out
    }

    /// Works out the light of the loaded chunks around one anew, and shows it.
    fn relight(&mut self, (cx, cz): (i32, i32), radius: i32) -> usize {
        let around = (cx - radius..=cx + radius)
            .flat_map(|x| (cz - radius..=cz + radius).map(move |z| (x, z)));
        let here: Vec<(i32, i32)> = around.filter(|c| self.chunks.contains_key(c)).collect();
        let sky = self.dimension.has_sky();
        for at in &here {
            if let Some(chunk) = self.chunks.remove(at) {
                let lit = levitas_world::lighting::light_alone(chunk, sky);
                self.chunks.insert(*at, lit);
            }
        }
        for &at in &here {
            self.light.chunk_loaded(&mut self.chunks, at);
        }
        let span = self.dimension.span();
        for &(x, z) in &here {
            self.dirty.insert((x, z));
            let mut body = Vec::new();
            self.chunks[&(x, z)].light.encode(&mut body, span);
            let update = frame(
                Writer::packet(clientbound::LIGHT_UPDATE)
                    .varint(x)
                    .varint(z)
                    .bytes(&body),
            );
            for p in self.players.values_mut() {
                if p.loaded.contains(&(x, z)) {
                    p.deliver(&update);
                }
            }
        }
        here.len()
    }

    /// A player's client answered a keep-alive after so many milliseconds.
    pub(super) fn ponged(&mut self, id: i32, ms: i32) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        let ping = match p.watching.ping {
            Some(old) => (old * 3 + ms) / 4,
            None => ms,
        };
        p.watching.ping = Some(ping);
        self.tab.set_ping(p.profile.uuid, ping);
    }

    fn face(&self, id: i32, meter: Meter) -> Option<Face> {
        let p = self.players.get(&id)?;
        let label = |name: &str| [colored(name, "gray"), colored(": ", "yellow")];
        Some(match meter {
            Meter::Tps => {
                let speed = Speed::of(&self.runner, f64::from(self.pace.rate()));
                let (tps, mspt) = (speed.tps[0], speed.mspt[0][0]);
                let ping = p.watching.ping.unwrap_or(0);
                let mut title = Vec::new();
                title.extend(label("TPS"));
                title.push(Grade::of_tps(tps).shaded(&format!("{:.2}", tps.min(20.0))));
                title.extend(label(" MSPT"));
                title.push(Grade::of_mspt(mspt).shaded(&format!("{mspt:.2}")));
                title.extend(label(" Ping"));
                title.push(Grade::of(f64::from(ping), 100.0, 200.0).shaded(&ping.to_string()));
                title.push(colored("ms", "gray"));
                Face {
                    title: Text::joined(title),
                    full: (mspt / 50.0).clamp(0.0, 1.0) as f32,
                    color: Grade::of_mspt(mspt).bar(),
                }
            }
            Meter::Ram => {
                let m = memory::now()?;
                let mut title = Vec::new();
                title.extend(label("Ram"));
                title.extend(memory_parts(m).map(|t| t.or("color", "gray")));
                Face {
                    title: Text::joined(title),
                    full: m.share(),
                    color: memory_grade(m).bar(),
                }
            }
            Meter::Cpu => {
                let usage = crate::load::cpu(5)?;
                let grade = |share: f64| Grade::of(share, 0.65, 0.85);
                let shown = |share: f64| grade(share).shaded(&format!("{:.0}%", share * 100.0));
                let mut title = Vec::new();
                title.extend(label("Cpu"));
                title.push(shown(usage.process));
                title.extend(label(" Computer"));
                title.push(shown(usage.system));
                Face {
                    title: Text::joined(title),
                    full: usage.system as f32,
                    color: grade(usage.system).bar(),
                }
            }
            Meter::Compass => Face {
                title: compass(p.yaw).into(),
                full: 1.0,
                color: BLUE,
            },
        })
    }

    /// Shows a player a bar or takes it away. Returns whether they see it now.
    fn toggle_meter(&mut self, id: i32, meter: Meter) -> bool {
        let Some(p) = self.players.get_mut(&id) else {
            return false;
        };
        if p.watching.shown[meter as usize].take().is_some() {
            self.send(id, meter.packet(1));
            return false;
        }
        let Some(face) = self.face(id, meter) else {
            return false;
        };
        let style = match meter {
            Meter::Compass => 0,
            _ => NOTCHED_20,
        };
        let packet = meter
            .packet(0)
            .component(&face.title)
            .f32(face.full)
            .varint(i32::from(face.color))
            .varint(i32::from(style))
            .u8(0);
        self.send(id, packet);
        if let Some(p) = self.players.get_mut(&id) {
            p.watching.shown[meter as usize] = Some(face.color);
        }
        true
    }

    /// Keeps the bars and the pings of the tab list up to date. Goes on in a frozen game.
    pub(super) fn tick_meters(&mut self) {
        let now = self.runner.count();
        if now.is_multiple_of(PING_TICKS) && self.dimension == Dimension::Overworld {
            let packet = self.tab.pings();
            self.announce(packet);
        }
        if now.is_multiple_of(BAR_TICKS) {
            crate::load::note();
        }
        if !now.is_multiple_of(COMPASS_TICKS) {
            return;
        }
        for meter in Meter::ALL {
            if !now.is_multiple_of(meter.ticks()) {
                continue;
            }
            let seen = |p: &super::Player| p.watching.shown[meter as usize];
            let watching: Vec<(i32, u8)> = self
                .players
                .iter()
                .filter_map(|(&id, p)| Some((id, seen(p)?)))
                .collect();
            for (id, old) in watching {
                let Some(face) = self.face(id, meter) else {
                    continue;
                };
                if meter != Meter::Compass {
                    self.send(id, meter.packet(2).f32(face.full));
                }
                self.send(id, meter.packet(3).component(&face.title));
                if face.color != old {
                    let style = meter
                        .packet(4)
                        .varint(i32::from(face.color))
                        .varint(i32::from(NOTCHED_20));
                    self.send(id, style);
                    if let Some(p) = self.players.get_mut(&id) {
                        p.watching.shown[meter as usize] = Some(face.color);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::command_tests::{heard_player, join, run, world};
    use super::super::operator_tests::{packets, script, A, B};
    use super::super::orders::Source;
    use super::*;

    fn paced_ticks(w: &mut World, n: usize) {
        for _ in 0..n {
            w.paced_tick();
        }
    }

    #[test]
    fn times_and_sizes_read_like_on_leaf() {
        assert_eq!(long_time(23), "23 seconds");
        assert_eq!(long_time(61), "01 minute, and 01 second");
        assert_eq!(
            long_time(90_000),
            "01 day, 01 hour, 00 minutes, and 00 seconds"
        );
        assert_eq!(size(281_752_371), "268.7M");
        assert_eq!(size(4 << 30), "4.0G");
    }

    #[test]
    fn a_compass_has_ahead_in_its_middle() {
        for (yaw, way) in [
            (0.0, 'S'),
            (90.0, 'W'),
            (180.0, 'N'),
            (-90.0, 'E'),
            (360.0, 'S'),
        ] {
            let shown: Vec<char> = compass(yaw).chars().collect();
            assert_eq!((shown.len(), shown[25]), (51, way), "{yaw}");
        }
        assert!(compass(359.9).chars().all(|c| "NESW· ◈".contains(c)));
    }

    #[test]
    fn the_servers_speed_is_told() {
        let mut w = world();
        let a = join(&mut w, "Anna", A);
        paced_ticks(&mut w, 3);
        script(
            &mut w,
            a,
            &[
                (
                    "tps",
                    "TPS from last 5s, 1m, 5m, 15m: 20.0, 20.0, 20.0, 20.0",
                ),
                ("tps mem", " mb"),
                (
                    "mspt",
                    "Server tick times (avg/min/max) from last 5s, 10s, 1m:\n◴ ",
                ),
                ("ram", "Ram Usage: "),
                ("uptime", "Server uptime is 0 seconds"),
                ("ping", "Anna's ping is 0ms"),
                ("pl", "Server Plugins (0):"),
                ("ver", "This server is running Levitas version"),
                ("version", "protocol = 777"),
                ("minecraft:seed", "0"),
            ],
        );
        w.ponged(a, 100);
        w.ponged(a, 20);
        script(&mut w, a, &[("ping Anna", "Anna's ping is 80ms")]);
        // The console is no player, but may ask for others.
        let said = w.run_line(&Source::console(), &["ping"]);
        assert!(said.contains("A player is required"), "{said}");
        let said = w.run_line(&Source::console(), &["ping Anna"]);
        assert!(said.contains("80ms"), "{said}");
    }

    #[test]
    fn players_may_ask_little() {
        let mut w = world();
        let a = join(&mut w, "Anna", A);
        join(&mut w, "Ben", B);
        w.players.get_mut(&a).unwrap().level = 0;
        for line in ["ping", "plugins", "about", "version"] {
            let said = run(&mut w, a, line);
            assert!(!said.contains("Unknown"), "/{line} said: {said}");
            assert!(!said.contains("protocol ="), "/{line} said: {said}");
        }
        for line in ["ping Ben", "tps", "tpsbar", "levitas chunkinfo", "credits"] {
            let said = run(&mut w, a, line);
            assert!(
                said.contains("nknown") || said.contains("ncorrect"),
                "/{line} said: {said}"
            );
        }
    }

    #[test]
    fn bars_come_stay_fresh_and_go() {
        let mut w = world();
        let (a, mut frames) = heard_player(&mut w, "Anna", A);
        let mut actions = |w: &mut World, ticks: usize, line: &str| {
            if !line.is_empty() {
                run(w, a, line);
            }
            paced_ticks(w, ticks);
            packets(&mut frames, clientbound::BOSS_EVENT)
                .iter()
                .map(|p| {
                    let mut r = levitas_protocol::Reader::new(p);
                    let uuid = r.uuid().unwrap();
                    ((uuid & 0xF) as u8, r.varint().unwrap())
                })
                .collect::<Vec<_>>()
        };
        let tps = Meter::Tps as u8;
        let compass = Meter::Compass as u8;
        assert_eq!(actions(&mut w, 0, "tpsbar"), [(tps, 0)]);
        let seen = actions(&mut w, 20, "");
        assert!(
            seen.contains(&(tps, 2)) && seen.contains(&(tps, 3)),
            "{seen:?}"
        );
        assert_eq!(actions(&mut w, 0, "tpsbar"), [(tps, 1)]);
        assert_eq!(actions(&mut w, 40, ""), []);
        assert_eq!(
            actions(&mut w, 10, "compass"),
            [(compass, 0), (compass, 3), (compass, 3)]
        );
        assert_eq!(actions(&mut w, 0, "rambar"), [(Meter::Ram as u8, 0)]);
    }

    #[test]
    fn chunks_mobs_and_light_are_told_and_mended() {
        let mut w = world();
        let a = join(&mut w, "Anna", A);
        script(
            &mut w,
            a,
            &[
                ("summon cow 0 -60 0", "Summoned"),
                ("summon cow 20 -60 0", "Summoned"),
                ("levitas entity", "Use /levitas entity list"),
                ("levitas entity list", "2 (0) : minecraft:cow"),
                ("levitas entity list *", "1 (0) : minecraft:player"),
                ("levitas entity list cow", "1: 1, 0"),
                ("levitas entity list creeper", "No entities found."),
                ("levitas chunkinfo", "Total: 25 Inactive: 0"),
                (
                    "levitas chunkinfo minecraft:overworld",
                    "Entity Ticking: 25",
                ),
                ("levitas mobcaps", "(289 spawnable chunks)"),
                ("levitas playermobcaps", "creature: 2/10"),
            ],
        );
        // Light that is wrong, as a broken world may have it, is made right.
        let sky = |w: &World| {
            let section = ((-60 - levitas_world::MIN_Y) >> 4) as usize + 1;
            w.chunks[&(0, 0)].light.sky[section].get(8, 10, 8)
        };
        assert_eq!(sky(&w), 15);
        let light = &mut w.chunks.get_mut(&(0, 0)).unwrap().light;
        light.sky.fill(levitas_world::LightLayer::Uniform(0));
        assert_eq!(sky(&w), 0);
        script(&mut w, a, &[("levitas fixlight 1", "Relit 9 chunks.")]);
        assert_eq!(sky(&w), 15);
    }
}
