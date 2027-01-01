//! `/levitas` and what it tells: how the server does, in more detail than `/tps` and
//! `/mspt`, and a few tools to look into the worlds. `/levitas tps` tells what admins of
//! Paper servers look up in the spark profiler, measured here by Levitas itself. Nothing
//! leaves the server.

use std::collections::VecDeque;

use super::commands::Args;
use super::dimension::Dimension;
use super::pace::Lap;
use super::server_info::{self, colored, labelled, long_time, size, sorry, Grade};
use super::World;
use crate::load::{self, Usage};
use crate::memory;
use crate::snbt::Parsed;
use crate::text::Text;

/// What `/levitas` can do, for its own list.
const USAGES: &[(&str, &str)] = &[
    ("tps", "ticks per second, tick times, CPU and memory"),
    ("health", "CPU, memory, disk and uptime in full"),
    ("timings [world]", "which part of a tick takes how long"),
    ("worlds", "what each dimension has to do"),
    ("mspt", "tick times of each dimension"),
    ("ping [players]", "how quickly clients answer"),
    ("chunkinfo [world]", "loaded chunks"),
    ("entity list [filter] [world]", "which entities there are"),
    ("mobcaps [world]", "how full the mob caps are"),
    ("playermobcaps [players]", "the same around a player"),
    ("dumpitem", "the data of the item you hold"),
    ("fixlight [radius]", "works the light out anew"),
    ("version", "the version of Levitas"),
];

/// What one dimension tells of its ticks.
struct Ticks {
    /// Over 5 s, 10 s, 1, 5 and 15 minutes.
    tps: [f64; 5],
    /// Least, median, 95th percentile and most milliseconds over 10 s and a minute.
    times: [[f64; 4]; 2],
}

impl Ticks {
    fn of(w: &World) -> Ticks {
        let rate = f64::from(w.pace.rate());
        Ticks {
            tps: [5, 10, 60, 300, 900].map(|s| w.runner.tps(s, rate)),
            times: [200, 1200].map(|ticks| w.runner.spread(ticks)),
        }
    }

    /// The dimensions tick side by side, so the slowest one is how the server does.
    fn worst(all: &[(Dimension, Ticks)]) -> Ticks {
        let mut worst = Ticks {
            tps: [f64::INFINITY; 5],
            times: [[0.0; 4]; 2],
        };
        for (_, t) in all {
            for (w, v) in worst.tps.iter_mut().zip(t.tps) {
                *w = w.min(v);
            }
            for (w, v) in worst.times.iter_mut().zip(t.times) {
                // By what most ticks take, not by a single slow one.
                if v[1] >= w[1] {
                    *w = v;
                }
            }
        }
        worst
    }
}

pub(super) async fn run(a: Args<'_>) -> Parsed<i32> {
    match a.after("levitas") {
        "tps" => tps(a).await,
        "health" => health(a).await,
        "timings" => timings(a).await,
        "worlds" => worlds(a).await,
        "ping" => pings(a).await,
        "" => {
            a.told(server_info::version()).await;
            for (usage, what) in USAGES {
                let line = vec![
                    colored(format!("/levitas {usage}"), "aqua"),
                    colored(format!("  {what}"), "gray"),
                ];
                a.told(Text::joined(line)).await;
            }
            Ok(USAGES.len() as i32)
        }
        other => server_info::tool(a, other).await,
    }
}

fn heading(text: &str) -> Text {
    Text::joined(vec![colored("» ", "aqua"), colored(text, "gold")])
}

/// A line under a heading.
fn under(text: Text) -> Text {
    Text::joined(vec!["   ".into(), text])
}

fn percent(share: f64) -> Text {
    let grade = Grade::of(share, 0.65, 0.85);
    colored(format!("{:.0}%", share * 100.0), grade.color())
}

/// How busy the processor was over 10 s, a minute and a quarter of an hour.
fn cpu_lines() -> [Text; 2] {
    let usage = [10, 60, 900].map(load::cpu);
    let line = |who: &str, of: fn(Usage) -> f64| {
        let each = usage.map(|u| u.map_or_else(|| colored("?", "gray"), |u| percent(of(u))));
        under(Text::joined(vec![
            Text::list(each.to_vec()),
            colored(format!("  ({who})"), "gray"),
        ]))
    };
    [
        line("whole computer", |u| u.system),
        line("this server", |u| u.process),
    ]
}

/// `[██████▒▒▒▒]`, so full.
fn gauge(share: f64) -> Text {
    const WIDTH: usize = 20;
    let full = ((share * WIDTH as f64).round() as usize).min(WIDTH);
    let color = Grade::of(share, 0.7, 0.85).color();
    Text::joined(vec![
        colored("[", "gray"),
        colored("█".repeat(full), color),
        colored("░".repeat(WIDTH - full), "dark_gray"),
        colored("]", "gray"),
    ])
}

/// `1.2G / 31.9G (4%)` and a gauge.
fn filled(used: u64, total: u64) -> [Text; 2] {
    let share = used as f64 / total.max(1) as f64;
    let line = vec![
        colored(size(used), "white"),
        colored(" / ", "gray"),
        colored(size(total), "white"),
        colored(" (", "gray"),
        percent(share),
        colored(")", "gray"),
    ];
    [under(Text::joined(line)), under(gauge(share))]
}

async fn tps(a: Args<'_>) -> Parsed<i32> {
    let ticks = Ticks::worst(&a.dimensions(|w| Ticks::of(w)).await?);
    a.told(heading("TPS from last 5s, 10s, 1m, 5m, 15m:")).await;
    let each = ticks.tps.map(|v| {
        let star = if v > 20.5 { "*" } else { "" };
        let text = format!("{star}{:.2}", v.min(20.0));
        colored(text, Grade::of_tps(v).color())
    });
    a.told(under(Text::list(each.to_vec()))).await;
    a.told(heading(
        "Tick durations (min/med/95%ile/max ms) from last 10s, 1m:",
    ))
    .await;
    let times = ticks.times.map(server_info::times);
    a.told(under(Text::list(times.to_vec()))).await;
    a.told(heading("CPU usage from last 10s, 1m, 15m:")).await;
    for line in cpu_lines() {
        a.told(line).await;
    }
    if let Some(m) = memory::now() {
        a.told(heading("Memory of this server, and of the computer:"))
            .await;
        let line = vec![
            colored(size(m.used), "green"),
            colored(format!(" (at most {} so far)", size(m.peak)), "gray"),
            colored(", ", "gray"),
            colored(size(m.total.saturating_sub(m.free)), "white"),
            colored(format!(" / {}", size(m.total)), "gray"),
        ];
        a.told(under(Text::joined(line))).await;
    }
    Ok(ticks.tps[0] as i32)
}

async fn health(a: Args<'_>) -> Parsed<i32> {
    a.told(heading("CPU usage from last 10s, 1m, 15m:")).await;
    for line in cpu_lines() {
        a.told(line).await;
    }
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    a.told(under(colored(format!("of {cores} threads"), "gray")))
        .await;
    if let Some(m) = memory::now() {
        a.told(heading("Memory of this server:")).await;
        for line in filled(m.used, m.total) {
            a.told(line).await;
        }
        let peak = format!("at most {} since it started", size(m.peak));
        a.told(under(colored(peak, "gray"))).await;
        a.told(heading("Memory of the whole computer:")).await;
        for line in filled(m.total.saturating_sub(m.free), m.total) {
            a.told(line).await;
        }
    }
    let (folder, up) = a.cx.here(|w| (w.dir.clone(), w.runner.uptime())).await;
    let players = a.dimensions(|w| w.players.len()).await?;
    let players: usize = players.iter().map(|(_, n)| n).sum();
    if let Some(d) = load::disk(&folder) {
        a.told(heading("Disk the world is on:")).await;
        for line in filled(d.used, d.total) {
            a.told(line).await;
        }
    }
    let most = crate::config::get().max_players;
    a.told(heading(&format!("Players: {players}/{most}"))).await;
    let up = long_time(up.as_secs());
    a.told(heading(&format!("Uptime: {up}"))).await;
    Ok(1)
}

async fn timings(a: Args<'_>) -> Parsed<i32> {
    let all = a
        .dimensions(|w| (w.runner.spread(200)[1], w.runner.laps()))
        .await?;
    // The slowest one unless asked for another.
    let slowest = all.iter().max_by(|a, b| a.1 .0.total_cmp(&b.1 .0));
    let Some((dimension, (_, laps))) = slowest else {
        return Err(sorry("That dimension does not run"));
    };
    let whole: f64 = laps.iter().map(|l| l[0]).sum();
    a.told(Text::joined(vec![
        colored("» ", "aqua"),
        colored("Where the time of a tick goes in ", "gold"),
        colored(dimension.name(), "aqua"),
        colored(format!(", {whole:.2}ms of 50ms (last 10s):"), "gold"),
    ]))
    .await;
    let mut parts: Vec<_> = Lap::ALL.iter().map(|l| l.1).zip(laps).collect();
    parts.sort_by(|a, b| b.1[0].total_cmp(&a.1[0]));
    for (name, &[average, most]) in parts {
        let share = average / whole.max(1e-9) * 100.0;
        let color = Grade::of_mspt(average).color();
        a.told(under(Text::joined(vec![
            colored(format!("{average:.2}ms"), color),
            colored(format!(" {share:.0}%  "), "gray"),
            colored(name, "white"),
            colored(format!("  (at most {most:.1}ms)"), "dark_gray"),
        ])))
        .await;
    }
    Ok(whole as i32)
}

/// What a dimension has to do.
struct Duties {
    tps: f64,
    mspt: f64,
    chunks: [usize; 2],
    counts: [usize; 5],
    /// Areas being generated, and chunks being read from disk.
    coming: [usize; 2],
    /// How many parts of it were ticked side by side.
    regions: usize,
}

async fn worlds(a: Args<'_>) -> Parsed<i32> {
    let all = a.dimensions(|w| w.duties()).await?;
    for (d, x) in &all {
        a.told(Text::joined(vec![
            colored("» ", "aqua"),
            colored(d.name(), "gold"),
            colored(":  ", "gray"),
            colored(
                format!("{:.1} TPS", x.tps.min(20.0)),
                Grade::of_tps(x.tps).color(),
            ),
            colored(", ", "gray"),
            colored(
                format!("{:.2} ms per tick", x.mspt),
                Grade::of_mspt(x.mspt).color(),
            ),
        ]))
        .await;
        let [players, mobs, entities, items, block_entities] = x.counts;
        a.told(under(labelled(&[
            ("Players", players),
            ("Mobs", mobs),
            ("Entities", entities),
            ("Items", items),
            ("Block entities", block_entities),
        ])))
        .await;
        a.told(under(labelled(&[
            ("Chunks", x.chunks[0]),
            ("Ticking", x.chunks[1]),
            ("Regions", x.regions),
            ("Areas to generate", x.coming[0]),
            ("Chunks to read", x.coming[1]),
        ])))
        .await;
    }
    Ok(all.len() as i32)
}

async fn pings(a: Args<'_>) -> Parsed<i32> {
    if a.get("targets").is_some() {
        return server_info::pings_of(a).await;
    }
    let all = a
        .dimensions(|w| {
            let pings = w.players.values().filter_map(|p| p.ping());
            pings.collect::<Vec<i32>>()
        })
        .await?;
    let mut all: Vec<i32> = all.into_iter().flat_map(|(_, p)| p).collect();
    if all.is_empty() {
        return Err(sorry("Nobody's client has answered yet"));
    }
    all.sort_unstable();
    let at = |p: usize| all[(all.len() * p / 100).min(all.len() - 1)];
    let each = [at(0), at(50), at(95), at(100)];
    let grade = |ms: i32| Grade::of(f64::from(ms), 100.0, 200.0).color();
    let title = format!("Ping of {} players (min/med/95%ile/max ms):", all.len());
    a.told(heading(&title)).await;
    let each: Vec<Text> = each
        .map(|ms| colored(ms.to_string(), grade(ms)))
        .into_iter()
        .collect();
    a.told(under(slashed(each))).await;
    Ok(at(50))
}

/// `1/2/3`.
pub(super) fn slashed(each: Vec<Text>) -> Text {
    let mut each = VecDeque::from(each);
    let mut parts = Vec::with_capacity(each.len() * 2);
    parts.extend(each.pop_front());
    for text in each {
        parts.push(colored("/", "gray"));
        parts.push(text);
    }
    Text::joined(parts)
}

impl World {
    fn duties(&mut self) -> Duties {
        let mut entities = 0;
        self.each_entity(false, &mut |_| entities += 1);
        let chunks = self.chunks.keys();
        let block_entities = chunks.map(|c| self.block_entities.in_chunk(c).count());
        let block_entities = block_entities.sum();
        Duties {
            tps: self.runner.tps(5, f64::from(self.pace.rate())),
            mspt: self.runner.mspt(100)[0],
            chunks: self.chunk_counts(),
            counts: [
                self.players.len(),
                self.mobs.len(),
                entities,
                self.items.len(),
                block_entities,
            ],
            coming: [self.generating.len(), self.reading.len()],
            regions: self.region_count(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::command_tests::{join, run, world};
    use super::super::operator_tests::{script, A};
    use super::super::orders::Source;
    use super::*;

    #[test]
    fn levitas_tells_how_it_does() {
        let mut w = world();
        let a = join(&mut w, "Anna", A);
        for _ in 0..25 {
            w.paced_tick();
        }
        w.ponged(a, 40);
        script(
            &mut w,
            a,
            &[
                ("levitas", "/levitas tps"),
                ("levitas tps", "TPS from last 5s, 10s, 1m, 5m, 15m:"),
                ("levitas tps", "CPU usage from last 10s, 1m, 15m:"),
                ("levitas health", "Disk the world is on:"),
                ("levitas health", "Players: 1/"),
                ("levitas timings", "Mob spawning"),
                ("levitas timings minecraft:overworld", "Mobs, falling"),
                ("levitas worlds", "Players: 1 Mobs: 0 Entities: 1"),
                ("levitas ping", "Ping of 1 players"),
                ("levitas ping Anna", "Anna's ping is 40ms"),
                ("levitas mspt", "minecraft:overworld: "),
                ("levitas version", "Levitas"),
                ("levitas dumpitem", "minecraft:air"),
            ],
        );
        // All of a tick is some part of it.
        let parts: f64 = w.runner.laps().iter().map(|l| l[0]).sum();
        let whole = w.runner.mspt(200)[0];
        assert!(
            (parts - whole).abs() < 0.05 * whole + 0.05,
            "{parts} {whole}"
        );
        // The console may ask as well.
        let said = w.run_line(&Source::console(), &["levitas tps"]);
        assert!(said.contains("Tick durations"), "{said}");
    }

    #[test]
    fn commands_named_after_other_servers_are_not_there() {
        let mut w = world();
        let a = join(&mut w, "Anna", A);
        for line in ["paper", "leaf mspt", "purpur version", "spark tps"] {
            let said = run(&mut w, a, line);
            assert!(said.contains("nknown"), "/{line} said: {said}");
        }
    }

    #[test]
    fn gauges_fill_up() {
        assert_eq!(gauge(0.0).plain().matches('█').count(), 0);
        assert_eq!(gauge(0.5).plain().matches('█').count(), 10);
        assert_eq!(gauge(7.0).plain().matches('█').count(), 20);
    }
}
