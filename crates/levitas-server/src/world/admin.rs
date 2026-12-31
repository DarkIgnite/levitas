//! Running the server, from the game or the server console, which may do anything:
//! operators, the whitelist, bans, kicks, game rules, the tick rate, data packs, saving.
//! Each command follows its page of the Minecraft Wiki.

use super::commands::{fail, Args};
use super::dimension::Dimension;
use super::orders::Source;
use super::*;
use crate::access::{self, Entry, List};
use crate::rules::Difficulty;
use crate::snbt::{Cursor, Parsed};
use crate::text::{Text, WriteText};

/// Entity event telling a client its permission level: 24 for none up to 28 for 4.
const ENTITY_EVENT_PERMISSION_0: i8 = 24;

/// Game events telling clients about rules they act on themselves.
const GAME_EVENT_IMMEDIATE_RESPAWN: u8 = 11;
const ENTITY_EVENT_REDUCED_DEBUG_INFO: i8 = 22;
const ENTITY_EVENT_FULL_DEBUG_INFO: i8 = 23;

/// Tells a client the difficulty (never locked).
pub fn difficulty_packet() -> Writer {
    Writer::packet(clientbound::CHANGE_DIFFICULTY)
        .u8(crate::rules::difficulty() as u8)
        .bool(false)
}

/// Told by the `stop` command; the server stops once it is.
pub static STOP: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// A player's permission level.
pub fn level_of(name: &str, uuid: u128) -> u8 {
    access::level_of(name, uuid)
}

/// Runs a command of this module.
pub(super) async fn run(a: Args<'_>, first: &str) -> Parsed<i32> {
    match first {
        "op" | "deop" => operators(a, first == "op").await,
        "ban" => ban(a).await,
        "ban-ip" => ban_ip(a).await,
        "pardon" => pardon(a).await,
        "pardon-ip" => pardon_ip(a).await,
        "banlist" => banlist(a).await,
        "kick" => kick(a).await,
        "whitelist" => whitelist(a).await,
        "list" => list(a).await,
        "say" => {
            let text = a.message("message").await?;
            let line = Text::tr(
                "chat.type.announcement",
                "[%s] %s",
                vec![a.src.shown.clone(), text],
            );
            proclaim(&a, line).await;
            Ok(1)
        }
        "me" => {
            let text = a.message("action").await?;
            let line = Text::tr(
                "chat.type.emote",
                "* %s %s",
                vec![a.src.shown.clone(), text],
            );
            proclaim(&a, line).await;
            Ok(1)
        }
        "help" => help(a).await,
        "difficulty" => difficulty(a).await,
        "gamerule" => gamerule(a).await,
        "random" => random(a).await,
        "schedule" => schedule(a).await,
        "tick" => tick(a).await,
        "stopwatch" => stopwatch(a).await,
        "datapack" => datapack(a).await,
        "reload" => {
            a.say("commands.reload.success", "Reloading!", vec![]).await;
            a.cx.here(|w| w.functions.reload()).await;
            Ok(1)
        }
        "save-all" => {
            a.say(
                "commands.save.saving",
                "Saving the game (this may take a moment!)",
                vec![],
            )
            .await;
            a.cx.here(|w| {
                w.save_all();
                w.post_all(|_| Event::Save);
            })
            .await;
            a.say("commands.save.success", "Saved the game", vec![])
                .await;
            Ok(1)
        }
        "save-on" | "save-off" => {
            let on = first == "save-on";
            let changed = a.cx.here(move |w| w.pace.set_saves(on)).await;
            let (key, english) = match (on, changed) {
                (true, true) => ("enabled", "Automatic saving is now enabled"),
                (false, true) => ("disabled", "Automatic saving is now disabled"),
                (true, false) => ("alreadyOn", "Saving is already turned on"),
                (false, false) => ("alreadyOff", "Saving is already turned off"),
            };
            let key = format!("commands.save.{key}");
            if !changed {
                return Err(fail(&key, english, vec![]));
            }
            a.say(&key, english, vec![]).await;
            Ok(1)
        }
        "setidletimeout" => {
            let minutes = a.int("minutes", 0);
            a.cx.here(move |w| {
                w.pace.set_idle_minutes(minutes);
            })
            .await;
            if minutes == 0 {
                a.say(
                    "commands.setidletimeout.success.disabled",
                    "The player idle timeout is now disabled",
                    vec![],
                )
                .await;
            } else {
                a.say(
                    "commands.setidletimeout.success",
                    "The player idle timeout is now %s minute(s)",
                    vec![minutes.into()],
                )
                .await;
            }
            Ok(minutes)
        }
        "compute" => {
            let v = super::command_data::computed(&a).await?;
            let whole = a.has("integer");
            let shown = if whole {
                Text::from(v as i32)
            } else {
                Text::from(v)
            };
            a.answer("commands.compute.success", "Computed %s", vec![shown])
                .await;
            Ok((v * a.number::<f64>("scale").unwrap_or(1.0)).floor() as i32)
        }
        "stop" => {
            a.say("commands.stop.stopping", "Stopping the server", vec![])
                .await;
            STOP.notify_one();
            Ok(1)
        }
        _ => Err(fail(
            "command.unknown.command",
            "Unknown or incomplete command, see below for error",
            vec![],
        )),
    }
}

/// Says something to everyone on the server.
async fn proclaim(a: &Args<'_>, line: Text) {
    #[cfg(test)]
    a.cx.note(&line);
    info!("{}", line.plain());
    a.cx.here(move |w| w.announce(chat(&line))).await;
}

fn nothing(key: &str, english: &str) -> crate::snbt::Fail {
    fail(key, english, vec![])
}

/// The player profiles an argument names: whom a selector picks, or a name as it is,
/// with the UUID (0 unless they are online: lists match by name too).
async fn profiles(a: &Args<'_>) -> Parsed<Vec<(String, u128)>> {
    let word = a.text("targets");
    if word.starts_with('@') {
        let found = a.players("targets").await?;
        return Ok(found.into_iter().map(|f| (f.name, f.uuid)).collect());
    }
    let word = word.to_owned();
    let given = crate::snbt::parse_uuid(&word);
    let online = a.cx.here(|w| w.tab.present()).await;
    let one = online
        .into_iter()
        .find(|p| p.name.eq_ignore_ascii_case(&word) || Some(p.uuid) == given);
    let known = one.map(|p| (p.name, p.uuid)).or_else(|| {
        // Someone on one of the lists may be named by their UUID.
        let lists = [List::Ops, List::Whitelist, List::Bans];
        let mut all = lists.into_iter().flat_map(access::all);
        let e = all.find(|e| given.is_some() && Some(e.uuid) == given)?;
        Some((e.name, e.uuid))
    });
    match known {
        Some(p) => Ok(vec![p]),
        None if given.is_some() || word.is_empty() || word.len() > 16 => Err(fail(
            "argument.player.unknown",
            "That player does not exist",
            vec![],
        )),
        None => Ok(vec![(word, 0)]),
    }
}

async fn operators(a: Args<'_>, op: bool) -> Parsed<i32> {
    let mut n = 0;
    for (name, uuid) in profiles(&a).await? {
        let changed = if op {
            access::add(List::Ops, Entry::new(&name, uuid))
        } else {
            access::remove(List::Ops, &name)
        };
        if !changed {
            continue;
        }
        n += 1;
        let level = if op { access::level_of(&name, uuid) } else { 0 };
        let who = name.clone();
        a.cx.here(move |w| w.set_level(&who, level)).await;
        let (key, english) = match op {
            true => ("commands.op.success", "Made %s a server operator"),
            false => (
                "commands.deop.success",
                "Made %s no longer a server operator",
            ),
        };
        a.say(key, english, vec![name.into()]).await;
    }
    match (n, op) {
        (0, true) => Err(nothing(
            "commands.op.failed",
            "Nothing changed. The player already is an operator",
        )),
        (0, false) => Err(nothing(
            "commands.deop.failed",
            "Nothing changed. The player is not an operator",
        )),
        _ => Ok(n),
    }
}

/// The reason given for a ban or a kick, or the usual one.
async fn reason(a: &Args<'_>, usual: Text) -> Parsed<Text> {
    match a.get("reason") {
        Some(_) => a.message("reason").await,
        None => Ok(usual),
    }
}

async fn ban(a: Args<'_>) -> Parsed<i32> {
    let why = reason(&a, access::BANNED.into()).await?.plain();
    let mut n = 0;
    for (name, uuid) in profiles(&a).await? {
        if !access::add(List::Bans, Entry::ban(&name, uuid, &why, &a.src.name)) {
            continue;
        }
        n += 1;
        a.say(
            "commands.ban.success",
            "Banned %s: %s",
            vec![name.as_str().into(), why.as_str().into()],
        )
        .await;
        a.cx.here(move |w| {
            let said = Text::tr(
                "multiplayer.disconnect.banned",
                "You are banned from this server",
                vec![],
            );
            w.kick_everywhere(&name, &said);
        })
        .await;
    }
    if n == 0 {
        return Err(nothing(
            "commands.ban.failed",
            "Nothing changed. The player is already banned",
        ));
    }
    Ok(n)
}

async fn ban_ip(a: Args<'_>) -> Parsed<i32> {
    let target = a.text("target");
    let address = target
        .parse::<std::net::IpAddr>()
        .ok()
        .or_else(|| access::address_of(target));
    let Some(address) = address else {
        return Err(fail(
            "commands.banip.invalid",
            "Invalid IP address or unknown player",
            vec![],
        ));
    };
    let shown = address.to_canonical().to_string();
    let why = reason(&a, access::BANNED.into()).await?.plain();
    if !access::add(List::Ips, Entry::ban(&shown, 0, &why, &a.src.name)) {
        return Err(nothing(
            "commands.banip.failed",
            "Nothing changed. That IP is already banned",
        ));
    }
    let address = address.to_canonical();
    let hit: Vec<String> =
        a.cx.here(move |w| {
            let on = w.tab.present().into_iter().map(|p| p.name);
            let hit: Vec<String> = on
                .filter(|n| access::address_of(n) == Some(address))
                .collect();
            for name in &hit {
                let said = Text::tr(
                    "multiplayer.disconnect.ip_banned",
                    "You have been IP banned from this server",
                    vec![],
                );
                w.kick_everywhere(name, &said);
            }
            hit
        })
        .await;
    a.say(
        "commands.banip.success",
        "Banned IP %s: %s",
        vec![shown.into(), why.into()],
    )
    .await;
    if !hit.is_empty() {
        a.say(
            "commands.banip.info",
            "This ban affects %s player(s): %s",
            vec![hit.len().into(), hit.join(", ").into()],
        )
        .await;
    }
    Ok(hit.len() as i32)
}

async fn pardon(a: Args<'_>) -> Parsed<i32> {
    let mut n = 0;
    for (name, _) in profiles(&a).await? {
        if access::remove(List::Bans, &name) {
            n += 1;
            a.say("commands.pardon.success", "Unbanned %s", vec![name.into()])
                .await;
        }
    }
    if n == 0 {
        return Err(nothing(
            "commands.pardon.failed",
            "Nothing changed. The player isn't banned",
        ));
    }
    Ok(n)
}

async fn pardon_ip(a: Args<'_>) -> Parsed<i32> {
    let Ok(address) = a.text("target").parse::<std::net::IpAddr>() else {
        return Err(fail(
            "commands.pardonip.invalid",
            "Invalid IP address",
            vec![],
        ));
    };
    let shown = address.to_canonical().to_string();
    if !access::remove(List::Ips, &shown) {
        return Err(nothing(
            "commands.pardonip.failed",
            "Nothing changed. That IP isn't banned",
        ));
    }
    a.say(
        "commands.pardonip.success",
        "Unbanned IP %s",
        vec![shown.into()],
    )
    .await;
    Ok(1)
}

async fn banlist(a: Args<'_>) -> Parsed<i32> {
    let mut all = Vec::new();
    if !a.has("ips") {
        all.extend(access::all(List::Bans));
    }
    if !a.has("players") {
        all.extend(access::all(List::Ips));
    }
    if all.is_empty() {
        a.answer("commands.banlist.none", "There are no bans", vec![])
            .await;
        return Ok(0);
    }
    a.answer(
        "commands.banlist.list",
        "There are %s ban(s):",
        vec![all.len().into()],
    )
    .await;
    for e in &all {
        a.answer(
            "commands.banlist.entry",
            "%s was banned by %s: %s",
            vec![
                e.name.as_str().into(),
                e.source.as_str().into(),
                e.reason.as_str().into(),
            ],
        )
        .await;
    }
    Ok(all.len() as i32)
}

async fn kick(a: Args<'_>) -> Parsed<i32> {
    let usual = Text::tr(
        "multiplayer.disconnect.kicked",
        "Kicked by an operator",
        vec![],
    );
    let why = reason(&a, usual).await?;
    let found = a.players("targets").await?;
    for f in &found {
        let (name, said) = (f.name.clone(), why.clone());
        a.cx.here(move |w| w.kick_everywhere(&name, &said)).await;
        a.say(
            "commands.kick.success",
            "Kicked %s: %s",
            vec![f.text.clone(), why.clone()],
        )
        .await;
    }
    Ok(found.len() as i32)
}

async fn whitelist(a: Args<'_>) -> Parsed<i32> {
    let what = a.after("whitelist");
    match what {
        "on" | "off" => {
            let on = what == "on";
            if !access::set_whitelist(on) {
                let (key, english) = match on {
                    true => ("alreadyOn", "Whitelist is already turned on"),
                    false => ("alreadyOff", "Whitelist is already turned off"),
                };
                return Err(nothing(&format!("commands.whitelist.{key}"), english));
            }
            let (key, english) = match on {
                true => ("enabled", "Whitelist is now turned on"),
                false => ("disabled", "Whitelist is now turned off"),
            };
            a.say(&format!("commands.whitelist.{key}"), english, vec![])
                .await;
            if on {
                enforce_whitelist(&a).await;
            }
            Ok(1)
        }
        "add" | "remove" => {
            let add = what == "add";
            let mut n = 0;
            for (name, uuid) in profiles(&a).await? {
                let changed = if add {
                    access::add(List::Whitelist, Entry::new(&name, uuid))
                } else {
                    access::remove(List::Whitelist, &name)
                };
                if !changed {
                    continue;
                }
                n += 1;
                let english = match add {
                    true => "Added %s to the whitelist",
                    false => "Removed %s from the whitelist",
                };
                let key = format!("commands.whitelist.{what}.success");
                a.say(&key, english, vec![name.into()]).await;
            }
            if n == 0 {
                let english = match add {
                    true => "Player is already whitelisted",
                    false => "Player is not whitelisted",
                };
                return Err(nothing(
                    &format!("commands.whitelist.{what}.failed"),
                    english,
                ));
            }
            if !add {
                enforce_whitelist(&a).await;
            }
            Ok(n)
        }
        "reload" => {
            access::reload_whitelist();
            a.say(
                "commands.whitelist.reloaded",
                "Reloaded the whitelist",
                vec![],
            )
            .await;
            enforce_whitelist(&a).await;
            Ok(1)
        }
        _ => {
            let names = access::names(List::Whitelist);
            if names.is_empty() {
                a.answer(
                    "commands.whitelist.none",
                    "There are no whitelisted players",
                    vec![],
                )
                .await;
            } else {
                a.answer(
                    "commands.whitelist.list",
                    "There are %s whitelisted player(s): %s",
                    vec![names.len().into(), names.join(", ").into()],
                )
                .await;
            }
            Ok(names.len() as i32)
        }
    }
}

/// Kicks those not on the whitelist, where `enforce-whitelist` says so.
async fn enforce_whitelist(a: &Args<'_>) {
    if !crate::config::get().enforce_whitelist {
        return;
    }
    a.cx.here(|w| {
        for p in w.tab.present() {
            if access::refusal(&p.name, p.uuid).is_some() {
                let said = Text::tr(
                    "multiplayer.disconnect.not_whitelisted",
                    "You are not white-listed on this server!",
                    vec![],
                );
                w.kick_everywhere(&p.name, &said);
            }
        }
    })
    .await;
}

async fn list(a: Args<'_>) -> Parsed<i32> {
    let uuids = a.has("uuids");
    let names: Vec<Text> =
        a.cx.here(move |w| {
            let on = w.tab.present();
            on.into_iter()
                .map(|p| {
                    let name = w.dressed(&p.name, p.name.as_str().into());
                    match uuids {
                        true => Text::tr(
                            "commands.list.nameAndId",
                            "%s (%s)",
                            vec![name, uuid_string(p.uuid).into()],
                        ),
                        false => name,
                    }
                })
                .collect()
        })
        .await;
    let n = names.len();
    a.answer(
        "commands.list.players",
        "There are %s of a max of %s players online: %s",
        vec![
            n.into(),
            (crate::config::get().max_players as i32).into(),
            Text::list(names),
        ],
    )
    .await;
    Ok(n as i32)
}

async fn help(a: Args<'_>) -> Parsed<i32> {
    let lines = super::grammar::TREE.help(a.src.level, a.get("command"));
    if lines.is_empty() {
        return Err(fail(
            "commands.help.failed",
            "Unknown command or insufficient permissions",
            vec![],
        ));
    }
    for line in &lines {
        a.cx.whisper(a.src, line.as_str().into()).await;
    }
    Ok(lines.len() as i32)
}

async fn difficulty(a: Args<'_>) -> Parsed<i32> {
    let shown = |d: Difficulty| {
        Text::tr(
            &format!("options.difficulty.{}", d.name()),
            &super::entity_data::title(d.name()),
            vec![],
        )
    };
    let now = crate::rules::difficulty();
    let Some(new) = Difficulty::parse(a.last()) else {
        a.answer(
            "commands.difficulty.query",
            "The difficulty is %s",
            vec![shown(now)],
        )
        .await;
        return Ok(now as i32);
    };
    if new == now {
        return Err(fail(
            "commands.difficulty.failure",
            "The difficulty did not change; it is already set to %s",
            vec![new.name().into()],
        ));
    }
    a.cx.here(move |w| {
        crate::rules::set_difficulty(new);
        w.announce(difficulty_packet());
    })
    .await;
    a.say(
        "commands.difficulty.success",
        "The difficulty has been set to %s",
        vec![shown(new)],
    )
    .await;
    Ok(0)
}

async fn gamerule(a: Args<'_>) -> Parsed<i32> {
    let rule = a.after("gamerule");
    let number = |text: &str| match text {
        "true" => 1,
        "false" => 0,
        n => n.parse().unwrap_or(0),
    };
    let Some(value) = a.get("value") else {
        let value = crate::rules::get_text(rule).unwrap_or_default();
        a.answer(
            "commands.gamerule.query",
            "Gamerule %s is currently set to: %s",
            vec![rule.into(), value.as_str().into()],
        )
        .await;
        return Ok(number(&value));
    };
    if let Err(e) = crate::rules::set(rule, value) {
        return Err(fail(
            "commands.levitas.gamerule.invalid",
            "%s",
            vec![e.into()],
        ));
    }
    let name = crate::rules::short_name(rule).unwrap_or_default();
    a.cx.here(move |w| w.rule_changed(name)).await;
    a.say(
        "commands.gamerule.set",
        "Gamerule %s is now set to: %s",
        vec![rule.into(), value.into()],
    )
    .await;
    Ok(number(value))
}

async fn random(a: Args<'_>) -> Parsed<i32> {
    let what = a.after("random");
    if what == "reset" {
        let how = a.number("seed").map(|salt| {
            let or_true = |name: &str| a.get(name).is_none() || a.flag(name);
            super::sequences::Seeding {
                salt,
                world_seed: or_true("includeWorldSeed"),
                own_name: or_true("includeSequenceId"),
            }
        });
        if a.get("sequence").is_none() {
            let n = a.cx.here(move |w| w.sequences.reset_all(how)).await;
            a.say(
                "commands.random.reset.all.success",
                "Reset %s random sequence(s)",
                vec![n.into()],
            )
            .await;
            return Ok(n as i32);
        }
        let name = a.id("sequence");
        let of = name.clone();
        a.cx.here(move |w| w.sequences.reset(&of, w.seed, how))
            .await;
        a.say(
            "commands.random.reset.success",
            "Reset random sequence %s",
            vec![name.into()],
        )
        .await;
        return Ok(1);
    }
    let range = super::grammar::read_range(&mut Cursor::new(a.text("range")), true)?;
    let min = range.0.unwrap_or(f64::from(i32::MIN)) as i32;
    let max = range.1.unwrap_or(f64::from(i32::MAX)) as i32;
    let span = i64::from(max) - i64::from(min) + 1;
    if span < 2 {
        return Err(fail(
            "commands.random.error.range_too_small",
            "The range of the random value must be at least 2",
            vec![],
        ));
    }
    if span > 2_147_483_646 {
        return Err(fail(
            "commands.random.error.range_too_large",
            "The range of the random value must be at most 2147483646",
            vec![],
        ));
    }
    let sequence = a.get("sequence").map(|_| a.id("sequence"));
    if sequence.is_some() && a.src.level < 2 {
        return Err(fail(
            "commands.levitas.random.sequence",
            "Only operators can use random sequences",
            vec![],
        ));
    }
    let n =
        a.cx.here(move |w| match sequence {
            Some(name) => w.sequences.draw(&name, w.seed, min, max),
            None => (i64::from(min) + (w.rng.f64() * span as f64) as i64) as i32,
        })
        .await;
    if what == "roll" {
        let line = Text::tr(
            "commands.random.roll",
            "%s rolled %s (from %s to %s)",
            vec![a.src.shown.clone(), n.into(), min.into(), max.into()],
        );
        proclaim(&a, line).await;
    } else {
        a.answer(
            "commands.random.sample.success",
            "Randomized value: %s",
            vec![n.into()],
        )
        .await;
    }
    Ok(n)
}

async fn schedule(a: Args<'_>) -> Parsed<i32> {
    let name = {
        let text = a.text("function");
        match text.strip_prefix('#') {
            Some(tag) => format!("#{}", super::selectors::full_name(tag)),
            None => super::selectors::full_name(text),
        }
    };
    if a.has("clear") {
        let of = name.clone();
        let n = a.cx.here(move |w| w.functions.unschedule(&of)).await;
        if n == 0 {
            return Err(fail(
                "commands.schedule.cleared.failure",
                "No schedules with id %s",
                vec![name.into()],
            ));
        }
        a.say(
            "commands.schedule.cleared.success",
            "Removed %s schedule(s) with id %s",
            vec![n.into(), name.into()],
        )
        .await;
        return Ok(n as i32);
    }
    let ticks = a.ticks("time");
    if ticks == 0 {
        return Err(fail(
            "commands.schedule.same_tick",
            "Can't schedule for current tick",
            vec![],
        ));
    }
    let (of, replace) = (name.clone(), !a.has("append"));
    let set =
        a.cx.at(Dimension::Overworld, move |w| {
            let (tag, id) = match of.strip_prefix('#') {
                Some(id) => (true, id),
                None => (false, of.as_str()),
            };
            let there = match tag {
                true => w.functions.has_tag(id),
                false => !w.functions.bodies(id, false).is_empty(),
            };
            let at = w.tick as i64 + i64::from(ticks);
            let done = there && w.functions.schedule(&of, at, replace);
            (there, done, at)
        })
        .await?;
    let (there, done, at) = set;
    if !there {
        return Err(fail(
            "arguments.function.unknown",
            "Unknown function %s",
            vec![name.into()],
        ));
    }
    if !done {
        return Err(fail(
            "commands.levitas.schedule.full",
            "Too much is scheduled already",
            vec![],
        ));
    }
    let (key, english) = match name.starts_with('#') {
        true => (
            "commands.schedule.created.tag",
            "Scheduled tag '%s' in %s tick(s) at gametime %s",
        ),
        false => (
            "commands.schedule.created.function",
            "Scheduled function '%s' in %s tick(s) at gametime %s",
        ),
    };
    a.say(key, english, vec![name.into(), ticks.into(), at.into()])
        .await;
    Ok((at % i64::from(i32::MAX)) as i32)
}

async fn tick(a: Args<'_>) -> Parsed<i32> {
    let what = a.after("tick");
    match what {
        "query" => {
            let (state, times) =
                a.cx.here(|w| ((w.pace.rate(), w.pace.is_frozen()), w.runner.times()))
                    .await;
            let (rate, frozen) = state;
            let ([average, p50, p95, p99], sample) = times;
            let ms = |v: f64| Text::from(format!("{v:.1}"));
            let target = 1000.0 / f64::from(rate);
            let (key, english) = match frozen {
                true => ("commands.tick.status.frozen", "The game is frozen"),
                false if average > target => (
                    "commands.tick.status.lagging",
                    "The game is running, but can't keep up with the target tick rate",
                ),
                false => (
                    "commands.tick.status.running",
                    "The game is running normally",
                ),
            };
            a.answer(key, english, vec![]).await;
            a.answer(
                "commands.tick.query.rate.running",
                "Target tick rate: %s per second.\nAverage time per tick: %sms (Target: %sms)",
                vec![format!("{rate:.1}").into(), ms(average), ms(target)],
            )
            .await;
            a.answer(
                "commands.tick.query.percentiles",
                "Percentiles: P50: %sms P95: %sms P99: %sms, sample: %s",
                vec![ms(p50), ms(p95), ms(p99), sample.into()],
            )
            .await;
            Ok(rate as i32)
        }
        "rate" => {
            let rate: f32 = a.number("rate").unwrap_or(super::pace::NORMAL);
            a.cx.here(move |w| {
                w.pace.set_rate(rate);
                w.announce(w.pace.packet());
            })
            .await;
            a.say(
                "commands.tick.rate.success",
                "Set the target tick rate to %s per second",
                vec![format!("{rate:.1}").into()],
            )
            .await;
            Ok(rate as i32)
        }
        "freeze" | "unfreeze" => {
            let on = what == "freeze";
            a.cx.here(move |w| {
                w.pace.freeze(on);
                w.announce(w.pace.packet());
            })
            .await;
            let (key, english) = match on {
                true => ("commands.tick.status.frozen", "The game is frozen"),
                false => (
                    "commands.tick.status.running",
                    "The game is running normally",
                ),
            };
            a.say(key, english, vec![]).await;
            Ok(i32::from(on))
        }
        _ => {
            let stop = a.last() == "stop";
            let ticks = match (stop, a.get("time")) {
                (true, _) => 0,
                (_, Some(_)) => a.ticks("time").max(1),
                _ => 1,
            };
            let step = what == "step";
            let done =
                a.cx.here(move |w| {
                    if !step {
                        w.pace.sprint(ticks as u32);
                        return true;
                    }
                    let done = w.pace.step(ticks as u32);
                    if done {
                        let told = Writer::packet(clientbound::TICKING_STEP).varint(ticks);
                        w.announce(told);
                    }
                    done
                })
                .await;
            let (key, english, with) = match (step, stop) {
                (true, true) => (
                    "commands.tick.step.stop.success",
                    "Interrupted the current tick step",
                    vec![],
                ),
                (true, false) => (
                    "commands.tick.step.success",
                    "Stepping %s tick(s)",
                    vec![ticks.into()],
                ),
                (false, true) => (
                    "commands.tick.sprint.stop.success",
                    "Interrupted the current tick sprint",
                    vec![],
                ),
                (false, false) => (
                    "commands.tick.status.sprinting",
                    "The game is sprinting",
                    vec![],
                ),
            };
            if !done {
                return Err(nothing(
                    "commands.tick.step.fail",
                    "Unable to step the game - the game must be frozen first",
                ));
            }
            a.say(key, english, with).await;
            Ok(1)
        }
    }
}

async fn stopwatch(a: Args<'_>) -> Parsed<i32> {
    let id = a.id("id");
    let what = a.after("stopwatch");
    let of = id.clone();
    if what == "query" {
        let time = a.cx.here(move |w| w.functions.stopwatch(&of)).await;
        let Some(seconds) = time else {
            return Err(super::functions::no_stopwatch(&id));
        };
        a.answer(
            "commands.stopwatch.query",
            "Stopwatch '%s' has elapsed %s second(s)",
            vec![id.into(), format!("{seconds:.3}").into()],
        )
        .await;
        let scale: f64 = a.number("scale").unwrap_or(1.0);
        return Ok((seconds * scale).floor() as i32);
    }
    let how = what.to_owned();
    let done =
        a.cx.here(move |w| match how.as_str() {
            "create" => w.functions.start_stopwatch(&of, true),
            "restart" => w.functions.start_stopwatch(&of, false),
            _ => w.functions.remove_stopwatch(&of),
        })
        .await;
    if !done && what == "create" {
        return Err(fail(
            "commands.stopwatch.already_exists",
            "Stopwatch '%s' already exists",
            vec![id.into()],
        ));
    }
    if !done {
        return Err(super::functions::no_stopwatch(&id));
    }
    let english = match what {
        "create" => "Created stopwatch '%s'",
        "restart" => "Restarted stopwatch '%s'",
        _ => "Removed stopwatch '%s'",
    };
    a.say(
        &format!("commands.stopwatch.{what}.success"),
        english,
        vec![id.into()],
    )
    .await;
    Ok(1)
}

fn pack_text(name: &str, description: Option<&Text>) -> Text {
    let from = if name == "vanilla" {
        "built-in"
    } else {
        "world"
    };
    let shown = Text::from(format!("{name} ({from})"));
    shown.in_brackets(description.cloned())
}

async fn datapack(a: Args<'_>) -> Parsed<i32> {
    let what = a.after("datapack");
    if what == "create" {
        let id = a.string("id");
        let fine = |c: char| c.is_ascii_alphanumeric() || "_-+. ".contains(c);
        // It becomes the name of a folder, and must not lead out of the one for packs.
        if id.is_empty()
            || id.len() > 100
            || !id.chars().all(fine)
            || id.starts_with('.')
            || id.ends_with(['.', ' '])
        {
            return Err(fail(
                "commands.datapack.create.invalid_name",
                "Invalid characters in new pack name '%s'",
                vec![id.into()],
            ));
        }
        let description = a.component("description")?;
        let of = id.clone();
        let made =
            a.cx.here(move |w| w.functions.create(&of, &description))
                .await;
        return match made {
            Ok(true) => {
                a.say(
                    "commands.datapack.create.success",
                    "Created new empty pack with name '%s'",
                    vec![id.into()],
                )
                .await;
                Ok(1)
            }
            Ok(false) => Err(fail(
                "commands.datapack.create.already_exists",
                "Pack with name '%s' already exists",
                vec![id.into()],
            )),
            Err(e) => {
                warn!("could not create the data pack {id}: {e}");
                Err(fail(
                    "commands.datapack.create.io_failure",
                    "Can't create pack with name '%s', check logs",
                    vec![id.into()],
                ))
            }
        };
    }
    let packs =
        a.cx.here(|w| {
            w.functions.look_for_new();
            w.functions.packs()
        })
        .await;
    if what == "list" {
        let mut n = 0;
        for on in [true, false] {
            let word = if on { "enabled" } else { "available" };
            if a.last() != "list" && a.last() != word {
                continue;
            }
            let mut names: Vec<Text> = Vec::new();
            if on {
                names.push(pack_text("vanilla", None));
            }
            let some = packs.iter().filter(|p| p.enabled == on);
            names.extend(some.map(|p| pack_text(&p.name, Some(&p.description))));
            n += names.len();
            if names.is_empty() {
                a.answer(
                    "commands.datapack.list.available.none",
                    "There are no more data packs available",
                    vec![],
                )
                .await;
                continue;
            }
            a.answer(
                &format!("commands.datapack.list.{word}.success"),
                &format!("There are %s data pack(s) {word}: %s"),
                vec![names.len().into(), Text::list(names)],
            )
            .await;
        }
        return Ok(n as i32);
    }
    let name = a.string("name");
    let on = what == "enable";
    let unknown = |name: &str| {
        fail(
            "commands.datapack.unknown",
            "Unknown data pack '%s'",
            vec![name.into()],
        )
    };
    let Some(pack) = packs.iter().find(|p| p.name == name) else {
        return Err(unknown(&name));
    };
    if pack.enabled == on {
        let (key, english) = match on {
            true => (
                "commands.datapack.enable.failed",
                "Pack '%s' is already enabled!",
            ),
            false => (
                "commands.datapack.disable.failed",
                "Pack '%s' is not enabled!",
            ),
        };
        return Err(fail(key, english, vec![name.into()]));
    }
    let place = a
        .get("existing")
        .map(|_| (a.string("existing"), a.has("after")));
    if let Some((other, _)) = &place {
        if !packs.iter().any(|p| p.name == *other && p.enabled) {
            return Err(unknown(other));
        }
    }
    let (word, english) = match on {
        true => ("enable", "Enabling data pack %s"),
        false => ("disable", "Disabling data pack %s"),
    };
    a.say(
        &format!("commands.datapack.modify.{word}"),
        english,
        vec![pack_text(&name, Some(&pack.description))],
    )
    .await;
    let first = a.last() == "first";
    let n =
        a.cx.here(move |w| {
            let place = place
                .as_ref()
                .map(|(other, after)| (other.as_str(), *after));
            w.functions.enable(&name, place, first, on);
            w.functions.reload().len()
        })
        .await;
    Ok(n as i32 + 1)
}

/// What vanilla's `/version` tells, for operators as there.
pub(super) async fn version(a: Args<'_>) -> Parsed<i32> {
    if a.src.level < 2 {
        return Ok(1);
    }
    let protocol = levitas_protocol::PROTOCOL_VERSION;
    let lines = [
        "Server version info:".to_owned(),
        format!("id = {}", levitas_protocol::GAME_VERSION),
        format!("name = {}", levitas_protocol::GAME_VERSION),
        format!("data = {}", levitas_registry::DATA_VERSION),
        "series = main".to_owned(),
        format!("protocol = {protocol} (0x{protocol:x})"),
        format!("server = Levitas {}", env!("CARGO_PKG_VERSION")),
        "stable = yes".to_owned(),
    ];
    for line in lines {
        a.cx.whisper(a.src, line.into()).await;
    }
    Ok(1)
}

impl World {
    /// Tells a player's client what they may do: their permission level and the
    /// commands it should offer.
    pub(super) fn send_permissions(&mut self, id: i32) {
        let Some(p) = self.players.get(&id) else {
            return;
        };
        let level = p.level.min(4);
        self.send(
            id,
            entity_event(id, ENTITY_EVENT_PERMISSION_0 + level as i8),
        );
        self.send(id, super::grammar::TREE.packet(level));
    }

    /// A line typed into the server console.
    pub(super) fn console(&mut self, line: &str) {
        if line.trim().is_empty() {
            return;
        }
        let mut src = Source::console();
        src.pos = self.spawn;
        self.issue(src, line);
    }

    /// Tells everyone's client about a rule it acts on itself.
    fn rule_changed(&mut self, rule: &str) {
        match rule {
            "immediate_respawn" => {
                let on = crate::rules::bool(rule);
                self.announce(
                    Writer::packet(clientbound::GAME_EVENT)
                        .u8(GAME_EVENT_IMMEDIATE_RESPAWN)
                        .f32(if on { 1.0 } else { 0.0 }),
                );
            }
            "reduced_debug_info" => {
                let event = if crate::rules::bool(rule) {
                    ENTITY_EVENT_REDUCED_DEBUG_INFO
                } else {
                    ENTITY_EVENT_FULL_DEBUG_INFO
                };
                let ids: Vec<i32> = self.players.keys().copied().collect();
                for id in ids {
                    self.send(id, entity_event(id, event));
                }
                // The event names each client's own entity.
                for p in self.tab.present() {
                    if !self.players.contains_key(&p.id) {
                        self.direct_elsewhere(&p.name, entity_event(p.id, event));
                    }
                }
            }
            _ => {}
        }
    }

    fn set_level(&mut self, name: &str, level: u8) {
        self.level_changed_here(name, level);
        // Operators in other dimensions hear of it too.
        self.post_all(|_| Event::OpChanged {
            name: name.to_owned(),
            level,
        });
    }

    /// Disconnects a player wherever they are.
    pub(super) fn kick_everywhere(&mut self, name: &str, reason: &Text) {
        self.kick_here(name, reason);
        self.post_all(|_| Event::Kick {
            name: name.to_owned(),
            reason: reason.clone(),
        });
    }

    pub(super) fn kick_here(&mut self, name: &str, reason: &Text) {
        let farewell = frame(Writer::packet(clientbound::DISCONNECT).component(reason));
        let ids: Vec<i32> = self
            .players
            .iter()
            .filter(|(_, p)| p.profile.name.eq_ignore_ascii_case(name))
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            if let Some(p) = self.players.get_mut(&id) {
                p.deliver(&farewell);
                p.kicked = true;
            }
        }
        // Those about to appear here leave as soon as they do.
        for p in self.crossing.waiting_players() {
            if p.profile.name.eq_ignore_ascii_case(name) {
                p.deliver(&farewell);
                p.kicked = true;
            }
        }
    }

    pub(super) fn level_changed_here(&mut self, name: &str, level: u8) {
        let ids: Vec<i32> = self
            .players
            .iter()
            .filter(|(_, p)| p.profile.name.eq_ignore_ascii_case(name))
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            if let Some(p) = self.players.get_mut(&id) {
                p.level = level;
            }
            self.send_permissions(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;
    use crate::rules;

    fn world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-rules-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        )
        .0
    }

    fn player(w: &mut World) -> i32 {
        let (out, frames) = mpsc::channel(100_000);
        std::mem::forget(frames); // keep the channel open
        let id = next_entity_id();
        let profile = Profile {
            name: "Alice".to_owned(),
            uuid: 1,
            properties: Vec::new(),
        };
        w.players
            .insert(id, Player::new(profile, out, [0.5, -60.0, 0.5]));
        id
    }

    #[test]
    fn game_rules_and_difficulty_from_the_console() {
        let mut w = world();
        w.console("gamerule keep_inventory true");
        assert!(rules::bool("keep_inventory"));
        w.console("gamerule keep_inventory sometimes");
        assert!(rules::bool("keep_inventory"), "bad values change nothing");
        w.console("difficulty hard");
        assert_eq!(rules::difficulty(), Difficulty::Hard);
        rules::set("keep_inventory", "false").unwrap();
        rules::set_difficulty(Difficulty::Normal);
    }

    #[test]
    fn kept_inventories_and_harmless_falls() {
        let mut w = world();
        let id = player(&mut w);
        let dirt = Stack::new(ItemInfo::id_of("minecraft:dirt").unwrap(), 5);
        w.players.get_mut(&id).unwrap().inventory.slots[10] = dirt;

        rules::set("fall_damage", "false").unwrap();
        w.damage(id, 5.0, survival::Damage::Fall);
        assert_eq!(w.players[&id].health, 20.0);

        rules::set("keep_inventory", "true").unwrap();
        w.damage(id, 100.0, survival::Damage::Kill);
        assert!(!w.players[&id].alive);
        assert_eq!(w.players[&id].inventory.slots[10], dirt);
        rules::set("keep_inventory", "false").unwrap();
        rules::set("fall_damage", "true").unwrap();
    }
}

#[cfg(test)]
mod naming_tests {
    use super::*;
    use crate::connection::Profile;

    #[test]
    fn anvils_rename_and_name_tags_name_mobs() {
        let dir = std::env::temp_dir().join(format!("levitas-names-{}", std::process::id()));
        let (mut w, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        w.chunk(0, 0);
        let (out, frames) = mpsc::channel(100_000);
        std::mem::forget(frames);
        let alice = next_entity_id();
        let profile = Profile {
            name: "Alice".to_owned(),
            uuid: 1,
            properties: Vec::new(),
        };
        w.players
            .insert(alice, Player::new(profile, out, [2.5, -60.0, 2.5]));
        w.players.get_mut(&alice).unwrap().xp_level = 5;
        let anvil = BlockPos::new(3, -60, 3);
        let state = BlockInfo::by_name("minecraft:anvil").unwrap().default_state;
        w.set_block(anvil, state);
        assert!(w.open_container(alice, anvil, state));
        let tag = Stack::new(ItemInfo::id_of("minecraft:name_tag").unwrap(), 1);
        w.players
            .get_mut(&alice)
            .unwrap()
            .open
            .as_mut()
            .unwrap()
            .grid[0] = tag;
        w.rename_item(alice, "Bessie");
        let window = w.players[&alice].open.as_ref().unwrap().window;
        w.container_click(alice, window, 2, 0, 0, Vec::new(), Stack::EMPTY);
        let named = w.players[&alice].inventory.carried;
        assert_eq!((named.item, named.name), (tag.item, Some("Bessie")));
        assert_eq!(w.players[&alice].xp_level, 4, "one level for the name");

        // The tag names a cow, which keeps the name when saved.
        let p = w.players.get_mut(&alice).unwrap();
        p.inventory.carried = Stack::EMPTY;
        let held = p.hand_slot(0);
        p.inventory.slots[held] = named;
        let cow = next_entity_id();
        w.mobs.insert(
            cow,
            super::mobs::Mob::new(super::mobs::MobKind::Cow, [3.5, -60.0, 2.5], &mut w.rng),
        );
        w.use_on_mob(alice, cow, 0);
        assert_eq!(w.mobs[&cow].name, Some("Bessie"));
        assert!(w.players[&alice].inventory.slots[held].is_empty());
    }
}
