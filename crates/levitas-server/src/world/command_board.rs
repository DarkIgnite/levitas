//! `/scoreboard`, `/trigger`, `/team`, `/teammsg`, `/bossbar` and `/tag`, each following
//! its page of the Minecraft Wiki. What they change is in `scoreboard.rs`, `teams.rs`,
//! `bossbars.rs` and `entity_data.rs`.

use levitas_nbt::Tag;

use super::commands::{fail, fill, Args};
use super::scoreboard::{self, Board, Format, Objective};
use super::*;
use crate::snbt::{self, Fail, Parsed};
use crate::text::{Text, COLORS};

type Holders = Vec<(String, Text)>;

pub(super) async fn run(a: Args<'_>, first: &str) -> Parsed<i32> {
    match first {
        "scoreboard" if a.after("scoreboard") == "objectives" => objectives(a).await,
        "scoreboard" => players(a).await,
        "trigger" => trigger(a).await,
        "team" => team(a).await,
        "teammsg" => teammsg(a).await,
        "bossbar" => bossbar(a).await,
        _ => tag(a).await,
    }
}

/// Changes or reads the scoreboard every dimension shares.
async fn on_board<T: Send + 'static>(
    a: &Args<'_>,
    f: impl FnOnce(&mut Board) -> T + Send + 'static,
) -> T {
    a.cx.here(move |w| w.board.with(f)).await
}

/// An objective that is there; `writable` if its scores are to be changed.
pub(super) async fn objective(a: &Args<'_>, name: &str, writable: bool) -> Parsed<String> {
    let id = a.text(name).to_owned();
    let of = id.clone();
    let there = on_board(a, move |b| b.objectives.get(&of).map(Objective::read_only)).await;
    match there {
        None => Err(fail(
            "arguments.objective.notFound",
            "Unknown scoreboard objective '%s'",
            vec![id.into()],
        )),
        Some(true) if writable => Err(fail(
            "arguments.objective.readonly",
            "Scoreboard objective '%s' is read-only",
            vec![id.into()],
        )),
        Some(_) => Ok(id),
    }
}

/// A boss bar that is there.
pub(super) async fn bar(a: &Args<'_>, name: &str) -> Parsed<String> {
    let id = a.id(name);
    let of = id.clone();
    if on_board(a, move |b| b.bars.all.contains_key(&of)).await {
        return Ok(id);
    }
    Err(fail(
        "commands.bossbar.unknown",
        "No boss bar exists with the ID '%s'",
        vec![id.into()],
    ))
}

async fn team_of(a: &Args<'_>, name: &str) -> Parsed<String> {
    let id = a.text(name).to_owned();
    let of = id.clone();
    if on_board(a, move |b| b.teams.contains_key(&of)).await {
        return Ok(id);
    }
    Err(fail("team.notFound", "Unknown team '%s'", vec![id.into()]))
}

/// How chat shows an objective: its name in brackets, its ID under the mouse.
async fn objective_text(a: &Args<'_>, id: &str) -> Text {
    let of = id.to_owned();
    let name = on_board(a, move |b| b.objectives.get(&of).map(|o| o.name.clone())).await;
    name.unwrap_or_else(|| id.into())
        .in_brackets(Some(id.into()))
}

async fn team_text(a: &Args<'_>, id: &str) -> Text {
    let of = id.to_owned();
    let shown = on_board(a, move |b| {
        let team = b.teams.get(&of)?;
        Some((team.name.clone(), team.color_name()))
    })
    .await;
    let Some((name, color)) = shown else {
        return id.into();
    };
    let text = name.in_brackets(Some(id.into()));
    match color {
        Some(c) => text.with("color", c),
        None => text.with("color", "white"),
    }
}

async fn bar_text(a: &Args<'_>, id: &str) -> Text {
    let of = id.to_owned();
    let shown = on_board(a, move |b| {
        let bar = b.bars.all.get(&of)?;
        Some((
            bar.name.clone(),
            super::bossbars::COLORS[usize::from(bar.color)],
        ))
    })
    .await;
    let Some((name, color)) = shown else {
        return id.into();
    };
    name.in_brackets(Some(id.into()))
        .with("color", chat_color(color))
}

/// The chat colour nearest to a bar's.
fn chat_color(bar: &str) -> &str {
    match bar {
        "pink" => "red",
        "purple" => "dark_blue",
        other => other,
    }
}

/// A component argument with its scores, selectors and NBT filled in.
async fn text_of(a: &Args<'_>, name: &str) -> Parsed<Text> {
    let text = a.component(name)?;
    fill(a.cx, a.src, text, None).await
}

/// A number format as the end of a path names it: `blank`, `fixed <contents>`,
/// `styled <style>`, or nothing.
async fn format_of(a: &Args<'_>) -> Parsed<Option<Format>> {
    Ok(match a.last() {
        "blank" => Some(Format::Blank),
        "<contents>" => Some(Format::Fixed(text_of(a, "contents").await?)),
        "<style>" => match snbt::parse(a.text("style"))? {
            Tag::Compound(style) => {
                // Checked and in the form clients read, as any text's style.
                let text = Text::from_tag(&Tag::Compound(style.with("text", ""))).map_err(|e| {
                    Fail::new(
                        "argument.style.invalid",
                        "Invalid style: %s",
                        vec![e.into()],
                    )
                })?;
                let mut style = text.into_compound();
                style.remove("text");
                Some(Format::Styled(style))
            }
            _ => None,
        },
        _ => None,
    })
}

async fn objectives(a: Args<'_>) -> Parsed<i32> {
    match a.after("objectives") {
        "add" => {
            let id = a.text("objective").to_owned();
            let name = match a.get("displayName") {
                Some(_) => text_of(&a, "displayName").await?,
                None => id.as_str().into(),
            };
            let criterion = a.text("criteria").to_owned();
            let hearts = criterion == "health";
            let new = Objective {
                criterion,
                name,
                hearts,
                auto_update: false,
                format: None,
            };
            let of = id.clone();
            let (made, count) =
                on_board(&a, move |b| (b.add_objective(&of, new), b.objectives.len())).await;
            if !made {
                return Err(fail(
                    "commands.scoreboard.objectives.add.duplicate",
                    "An objective already exists by that name",
                    vec![],
                ));
            }
            let shown = objective_text(&a, &id).await;
            a.say(
                "commands.scoreboard.objectives.add.success",
                "Created new objective %s",
                vec![shown],
            )
            .await;
            Ok(count as i32)
        }
        "list" => {
            let all: Vec<Text> = on_board(&a, |b| {
                let each = b.objectives.iter();
                each.map(|(id, o)| o.name.clone().in_brackets(Some(id.as_str().into())))
                    .collect()
            })
            .await;
            let n = all.len();
            if n == 0 {
                a.answer(
                    "commands.scoreboard.objectives.list.empty",
                    "There are no objectives",
                    vec![],
                )
                .await;
            } else {
                a.answer(
                    "commands.scoreboard.objectives.list.success",
                    "There are %s objective(s): %s",
                    vec![n.into(), Text::list(all)],
                )
                .await;
            }
            Ok(n as i32)
        }
        "remove" => {
            let id = objective(&a, "objective", false).await?;
            let shown = objective_text(&a, &id).await;
            let count = on_board(&a, move |b| {
                b.remove_objective(&id);
                b.objectives.len()
            })
            .await;
            a.say(
                "commands.scoreboard.objectives.remove.success",
                "Removed objective %s",
                vec![shown],
            )
            .await;
            Ok(count as i32)
        }
        "setdisplay" => set_display(a).await,
        _ => modify_objective(a).await,
    }
}

async fn set_display(a: Args<'_>) -> Parsed<i32> {
    let slot = a.text("slot");
    let number = scoreboard::slot_number(slot).unwrap_or(0);
    let id = match a.get("objective") {
        Some(_) => Some(objective(&a, "objective", false).await?),
        None => None,
    };
    let of = id.clone();
    let changed = on_board(&a, move |b| b.show(number, of.as_deref())).await;
    let same = |key: &str, english: &str| {
        Err(fail(
            &format!("commands.scoreboard.objectives.display.{key}"),
            english,
            vec![],
        ))
    };
    match id {
        None if !changed => same(
            "alreadyEmpty",
            "Nothing changed. That display slot is already empty",
        ),
        Some(_) if !changed => same(
            "alreadySet",
            "Nothing changed. That display slot is already showing that objective",
        ),
        None => {
            a.say(
                "commands.scoreboard.objectives.display.cleared",
                "Cleared any objectives in display slot %s",
                vec![slot.into()],
            )
            .await;
            Ok(0)
        }
        Some(id) => {
            let shown = objective_text(&a, &id).await;
            a.say(
                "commands.scoreboard.objectives.display.set",
                "Set display slot %s to show objective %s",
                vec![slot.into(), shown],
            )
            .await;
            Ok(0)
        }
    }
}

async fn modify_objective(a: Args<'_>) -> Parsed<i32> {
    let id = objective(&a, "objective", false).await?;
    let what = a.after("<objective>");
    let of = id.clone();
    match what {
        "displayname" => {
            let name = text_of(&a, "displayName").await?;
            on_board(&a, move |b| b.change_objective(&of, |o| o.name = name)).await;
            let shown = objective_text(&a, &id).await;
            a.say(
                "commands.scoreboard.objectives.modify.displayname",
                "Changed the display name of %s to %s",
                vec![id.into(), shown],
            )
            .await;
        }
        "rendertype" => {
            let hearts = a.last() == "hearts";
            on_board(&a, move |b| b.change_objective(&of, |o| o.hearts = hearts)).await;
            let shown = objective_text(&a, &id).await;
            a.say(
                "commands.scoreboard.objectives.modify.rendertype",
                "Changed the render type of objective %s",
                vec![shown],
            )
            .await;
        }
        "displayautoupdate" => {
            let on = a.flag("value");
            on_board(&a, move |b| b.change_objective(&of, |o| o.auto_update = on)).await;
            let shown = objective_text(&a, &id).await;
            let (key, english) = match on {
                true => ("enable", "Enabled display auto-update for objective %s"),
                false => ("disable", "Disabled display auto-update for objective %s"),
            };
            a.say(
                &format!("commands.scoreboard.objectives.modify.displayAutoUpdate.{key}"),
                english,
                vec![shown],
            )
            .await;
        }
        _ => {
            let format = format_of(&a).await?;
            let set = format.is_some();
            on_board(&a, move |b| b.change_objective(&of, |o| o.format = format)).await;
            let shown = objective_text(&a, &id).await;
            let (key, english) = match set {
                true => ("set", "Changed the default number format of objective %s"),
                false => ("clear", "Cleared the default number format of objective %s"),
            };
            a.say(
                &format!("commands.scoreboard.objectives.modify.objectiveFormat.{key}"),
                english,
                vec![shown],
            )
            .await;
        }
    }
    Ok(0)
}

async fn players(a: Args<'_>) -> Parsed<i32> {
    match a.after("players") {
        what @ ("set" | "add" | "remove") => {
            let who = a.holders("targets").await?;
            let id = objective(&a, "objective", true).await?;
            let n = a.int("score", 0);
            let (of, names) = (id.clone(), who.clone());
            let how = what.to_owned();
            let sum = on_board(&a, move |b| {
                let mut sum = 0i32;
                for (name, _) in &names {
                    b.change_score(name, &of, |s| {
                        s.value = match how.as_str() {
                            "set" => n,
                            "add" => s.value.wrapping_add(n),
                            _ => s.value.wrapping_sub(n),
                        };
                        sum = sum.wrapping_add(s.value);
                    });
                }
                sum
            })
            .await;
            let shown = objective_text(&a, &id).await;
            let single = who.len() == 1;
            let key = format!(
                "commands.scoreboard.players.{what}.success.{}",
                if single { "single" } else { "multiple" }
            );
            let whom = whom(&who);
            match (what, single) {
                ("set", true) => {
                    a.say(&key, "Set %s for %s to %s", vec![shown, whom, n.into()])
                        .await;
                }
                ("set", false) => {
                    let with = vec![shown, whom, n.into()];
                    a.say(&key, "Set %s for %s entities to %s", with).await;
                }
                ("add", true) => {
                    let with = vec![n.into(), shown, whom, sum.into()];
                    a.say(&key, "Added %s to %s for %s (now %s)", with).await;
                }
                ("add", false) => {
                    let with = vec![n.into(), shown, whom];
                    a.say(&key, "Added %s to %s for %s entities", with).await;
                }
                (_, true) => {
                    let with = vec![n.into(), shown, whom, sum.into()];
                    a.say(&key, "Removed %s from %s for %s (now %s)", with)
                        .await;
                }
                (_, false) => {
                    let with = vec![n.into(), shown, whom];
                    a.say(&key, "Removed %s from %s for %s entities", with)
                        .await;
                }
            }
            Ok(sum)
        }
        "get" => {
            let who = super::execute::one_holder(&a, "target").await?;
            let id = objective(&a, "objective", false).await?;
            let (h, of) = (who.clone(), id.clone());
            let score = on_board(&a, move |b| b.score(&h, &of).map(|s| s.value)).await;
            let Some(v) = score else {
                return Err(fail(
                    "commands.scoreboard.players.get.null",
                    "Can't get value of %s for %s; none is set",
                    vec![id.into(), who.into()],
                ));
            };
            let shown = objective_text(&a, &id).await;
            let name = a.holders("target").await?.swap_remove(0).1;
            a.answer(
                "commands.scoreboard.players.get.success",
                "%s has %s %s",
                vec![name, v.into(), shown],
            )
            .await;
            Ok(v)
        }
        "list" => list_players(a).await,
        "reset" => {
            let who = a.holders("targets").await?;
            let id = match a.get("objective") {
                Some(_) => Some(objective(&a, "objective", false).await?),
                None => None,
            };
            let (names, of) = (who.clone(), id.clone());
            on_board(&a, move |b| {
                for (name, _) in &names {
                    b.reset(name, of.as_deref());
                }
            })
            .await;
            let names: Vec<Text> = who.iter().map(|h| h.1.clone()).collect();
            match id {
                None => {
                    let keys = [
                        "commands.scoreboard.players.reset.all.single",
                        "commands.scoreboard.players.reset.all.multiple",
                    ];
                    let english = [
                        "Reset all scores for %s",
                        "Reset all scores for %s entities",
                    ];
                    a.say_of(keys, english, &names, vec![], 0).await;
                }
                Some(id) => {
                    let shown = objective_text(&a, &id).await;
                    let keys = [
                        "commands.scoreboard.players.reset.specific.single",
                        "commands.scoreboard.players.reset.specific.multiple",
                    ];
                    let english = ["Reset %s for %s", "Reset %s for %s entities"];
                    a.say_of(keys, english, &names, vec![shown], 1).await;
                }
            }
            Ok(who.len() as i32)
        }
        "enable" => {
            let who = a.holders("targets").await?;
            let id = objective(&a, "objective", false).await?;
            let (of, names) = (id.clone(), who.clone());
            let enabled = on_board(&a, move |b| {
                if b.objectives.get(&of)?.criterion != "trigger" {
                    return None;
                }
                let mut n = 0;
                for (name, _) in &names {
                    b.change_score(name, &of, |s| {
                        n += i32::from(s.locked);
                        s.locked = false;
                    });
                }
                Some(n)
            })
            .await;
            match enabled {
                None => Err(fail(
                    "commands.scoreboard.players.enable.invalid",
                    "Enable only works on trigger-objectives",
                    vec![],
                )),
                Some(0) => Err(fail(
                    "commands.scoreboard.players.enable.failed",
                    "Nothing changed. That trigger is already enabled",
                    vec![],
                )),
                Some(n) => {
                    let shown = objective_text(&a, &id).await;
                    let names: Vec<Text> = who.into_iter().map(|h| h.1).collect();
                    let keys = [
                        "commands.scoreboard.players.enable.success.single",
                        "commands.scoreboard.players.enable.success.multiple",
                    ];
                    let english = [
                        "Enabled trigger %s for %s",
                        "Enabled trigger %s for %s entities",
                    ];
                    a.say_of(keys, english, &names, vec![shown], 1).await;
                    Ok(n)
                }
            }
        }
        "operation" => operation(a).await,
        _ => display_players(a).await,
    }
}

/// The one name, or how many there are.
fn whom(who: &Holders) -> Text {
    match &who[..] {
        [one] => one.1.clone(),
        many => many.len().into(),
    }
}

async fn list_players(a: Args<'_>) -> Parsed<i32> {
    if a.get("target").is_none() {
        let all = on_board(&a, |b| b.holders()).await;
        let n = all.len();
        if n == 0 {
            a.answer(
                "commands.scoreboard.players.list.empty",
                "There are no tracked entities",
                vec![],
            )
            .await;
        } else {
            let names = all.into_iter().map(Text::from).collect();
            a.answer(
                "commands.scoreboard.players.list.success",
                "There are %s tracked entity/entities: %s",
                vec![n.into(), Text::list(names)],
            )
            .await;
        }
        return Ok(n as i32);
    }
    super::execute::one_holder(&a, "target").await?;
    let (who, name) = a.holders("target").await?.swap_remove(0);
    let scores = on_board(&a, move |b| b.scores_of(&who)).await;
    let n = scores.len();
    if n == 0 {
        a.answer(
            "commands.scoreboard.players.list.entity.empty",
            "%s has no scores to show",
            vec![name],
        )
        .await;
        return Ok(0);
    }
    a.answer(
        "commands.scoreboard.players.list.entity.success",
        "%s has %s score(s):",
        vec![name, n.into()],
    )
    .await;
    for (id, v) in scores {
        let shown = objective_text(&a, &id).await;
        a.answer(
            "commands.scoreboard.players.list.entity.entry",
            "%s: %s",
            vec![shown, v.into()],
        )
        .await;
    }
    Ok(n as i32)
}

async fn operation(a: Args<'_>) -> Parsed<i32> {
    let targets = a.holders("targets").await?;
    let into = objective(&a, "targetObjective", true).await?;
    let sources = a.holders("source").await?;
    let from = objective(&a, "sourceObjective", false).await?;
    let how = a.text("operation").to_owned();
    let (names, of) = (targets.clone(), into.clone());
    let sum = on_board(&a, move |b| {
        let mut sum = 0i32;
        for (target, _) in &names {
            for (source, _) in &sources {
                let theirs = b.score(source, &from).map_or(0, |s| s.value);
                let mut old = 0;
                let mut new = 0;
                b.change_score(target, &of, |s| {
                    old = s.value;
                    // Dividing rounds down, and by 0 changes nothing.
                    s.value = match how.as_str() {
                        "+=" => old.wrapping_add(theirs),
                        "-=" => old.wrapping_sub(theirs),
                        "*=" => old.wrapping_mul(theirs),
                        "/=" if theirs != 0 => floor_div(old, theirs),
                        "%=" if theirs != 0 => {
                            old.wrapping_sub(floor_div(old, theirs).wrapping_mul(theirs))
                        }
                        "<" => old.min(theirs),
                        ">" => old.max(theirs),
                        "=" | "><" => theirs,
                        _ => old,
                    };
                    new = s.value;
                });
                sum = sum.wrapping_add(new);
                if how == "><" {
                    b.set_score(source, &from, old);
                }
            }
        }
        sum
    })
    .await;
    let shown = objective_text(&a, &into).await;
    match &targets[..] {
        [one] => {
            a.say(
                "commands.scoreboard.players.operation.success.single",
                "Set %s for %s to %s",
                vec![shown, one.1.clone(), sum.into()],
            )
            .await;
        }
        many => {
            a.say(
                "commands.scoreboard.players.operation.success.multiple",
                "Updated %s for %s entities",
                vec![shown, many.len().into()],
            )
            .await;
        }
    }
    Ok(sum)
}

/// Division rounding down, which never overflows.
fn floor_div(a: i32, b: i32) -> i32 {
    let (q, r) = (a.wrapping_div(b), a.wrapping_rem(b));
    if r != 0 && (r < 0) != (b < 0) {
        q - 1
    } else {
        q
    }
}

async fn display_players(a: Args<'_>) -> Parsed<i32> {
    let who = a.holders("targets").await?;
    let id = objective(&a, "objective", false).await?;
    let of = id.clone();
    let holders: Vec<String> = who.iter().map(|h| h.0.clone()).collect();
    let (key, english) = if a.after("display") == "name" {
        let name = match a.get("name") {
            Some(_) => Some(text_of(&a, "name").await?),
            None => None,
        };
        let set = name.is_some();
        on_board(&a, move |b| {
            for h in &holders {
                b.change_score(h, &of, |s| s.display = name.clone());
            }
        })
        .await;
        match set {
            true => (
                "name.set.success",
                [
                    "Changed the display name of %s for %s to %s",
                    "Changed the display name for %s entities in %s to %s",
                ],
            ),
            false => (
                "name.clear.success",
                [
                    "Cleared the display name of %s in %s",
                    "Cleared the display name for %s entities in %s",
                ],
            ),
        }
    } else {
        let format = format_of(&a).await?;
        let set = format.is_some();
        on_board(&a, move |b| {
            for h in &holders {
                b.change_score(h, &of, |s| s.format = format.clone());
            }
        })
        .await;
        match set {
            true => (
                "numberFormat.set.success",
                [
                    "Changed the number format of %s in %s",
                    "Changed the number format for %s entities in %s",
                ],
            ),
            false => (
                "numberFormat.clear.success",
                [
                    "Cleared the number format of %s in %s",
                    "Cleared the number format for %s entities in %s",
                ],
            ),
        }
    };
    let names: Vec<Text> = who.into_iter().map(|h| h.1).collect();
    let mut with = vec![objective_text(&a, &id).await];
    if a.after("display") == "name" && a.get("name").is_some() {
        with.push(text_of(&a, "name").await?);
    }
    let key = |end: &str| format!("commands.scoreboard.players.display.{key}.{end}");
    a.say_of([&key("single"), &key("multiple")], english, &names, with, 0)
        .await;
    Ok(names.len() as i32)
}

/// `/trigger`, which any player may use on objectives enabled for them.
async fn trigger(a: Args<'_>) -> Parsed<i32> {
    let Some(holder) = a.src.holder().filter(|_| a.src.player) else {
        return Err(fail(
            "permissions.requires.player",
            "A player is required to run this command here",
            vec![],
        ));
    };
    let id = objective(&a, "objective", false).await?;
    let n = a.int("value", 1);
    let how = a.after("<objective>").to_owned();
    let of = id.clone();
    let done = on_board(&a, move |b| {
        if b.objectives
            .get(&of)
            .is_none_or(|o| o.criterion != "trigger")
        {
            return Err(fail(
                "commands.trigger.failed.invalid",
                "You can only trigger objectives that are 'trigger' type",
                vec![],
            ));
        }
        if b.score(&holder, &of).is_none_or(|s| s.locked) {
            return Err(fail(
                "commands.trigger.failed.unprimed",
                "You cannot trigger this objective yet",
                vec![],
            ));
        }
        let mut now = 0;
        b.change_score(&holder, &of, |s| {
            s.locked = true;
            s.value = match how.as_str() {
                "set" => n,
                _ => s.value.wrapping_add(n),
            };
            now = s.value;
        });
        Ok(now)
    })
    .await?;
    let shown = objective_text(&a, &id).await;
    match a.after("<objective>") {
        "add" => {
            a.answer(
                "commands.trigger.add.success",
                "Triggered %s (added %s to value)",
                vec![shown, n.into()],
            )
            .await;
        }
        "set" => {
            a.answer(
                "commands.trigger.set.success",
                "Triggered %s (set value to %s)",
                vec![shown, n.into()],
            )
            .await;
        }
        _ => {
            a.answer(
                "commands.trigger.simple.success",
                "Triggered %s",
                vec![shown],
            )
            .await;
        }
    }
    Ok(done)
}

async fn team(a: Args<'_>) -> Parsed<i32> {
    match a.after("team") {
        "add" => {
            let id = a.text("team").to_owned();
            let name = match a.get("displayName") {
                Some(_) => text_of(&a, "displayName").await?,
                None => id.as_str().into(),
            };
            let of = id.clone();
            let (made, count) = on_board(&a, move |b| (b.add_team(&of, name), b.teams.len())).await;
            if !made {
                return Err(fail(
                    "commands.team.add.duplicate",
                    "A team already exists by that name",
                    vec![],
                ));
            }
            let shown = team_text(&a, &id).await;
            a.say("commands.team.add.success", "Created team %s", vec![shown])
                .await;
            Ok(count as i32)
        }
        "remove" => {
            let id = team_of(&a, "team").await?;
            let shown = team_text(&a, &id).await;
            let count = on_board(&a, move |b| {
                b.remove_team(&id);
                b.teams.len()
            })
            .await;
            a.say(
                "commands.team.remove.success",
                "Removed team %s",
                vec![shown],
            )
            .await;
            Ok(count as i32)
        }
        "empty" => {
            let id = team_of(&a, "team").await?;
            let of = id.clone();
            let gone = on_board(&a, move |b| {
                let members = b.teams.get(&of).map(|t| t.members.clone());
                let members = members.unwrap_or_default();
                for m in &members {
                    b.leave(m);
                }
                members.len()
            })
            .await;
            if gone == 0 {
                return Err(fail(
                    "commands.team.empty.unchanged",
                    "Nothing changed. That team is already empty",
                    vec![],
                ));
            }
            let shown = team_text(&a, &id).await;
            a.say(
                "commands.team.empty.success",
                "Removed %s member(s) from team %s",
                vec![gone.into(), shown],
            )
            .await;
            Ok(gone as i32)
        }
        "join" => {
            let id = team_of(&a, "team").await?;
            let who = a.holders("members").await?;
            let (of, names) = (id.clone(), who.clone());
            on_board(&a, move |b| {
                for (name, _) in &names {
                    b.join(name, &of);
                }
            })
            .await;
            let shown = team_text(&a, &id).await;
            let names: Vec<Text> = who.into_iter().map(|h| h.1).collect();
            a.say_of(
                [
                    "commands.team.join.success.single",
                    "commands.team.join.success.multiple",
                ],
                ["Added %s to team %s", "Added %s members to team %s"],
                &names,
                vec![shown],
                0,
            )
            .await;
            Ok(names.len() as i32)
        }
        "leave" => {
            let who = a.holders("members").await?;
            let names = who.clone();
            on_board(&a, move |b| {
                for (name, _) in &names {
                    b.leave(name);
                }
            })
            .await;
            let names: Vec<Text> = who.into_iter().map(|h| h.1).collect();
            a.say_of(
                [
                    "commands.team.leave.success.single",
                    "commands.team.leave.success.multiple",
                ],
                [
                    "Removed %s from any team",
                    "Removed %s members from any team",
                ],
                &names,
                vec![],
                0,
            )
            .await;
            Ok(names.len() as i32)
        }
        "list" => list_teams(a).await,
        _ => modify_team(a).await,
    }
}

async fn list_teams(a: Args<'_>) -> Parsed<i32> {
    if a.get("team").is_some() {
        let id = team_of(&a, "team").await?;
        let of = id.clone();
        let members: Vec<Text> = on_board(&a, move |b| {
            let team = b.teams.get(&of).into_iter();
            team.flat_map(|t| t.members.iter().map(|m| m.as_str().into()))
                .collect()
        })
        .await;
        let shown = team_text(&a, &id).await;
        let n = members.len();
        if n == 0 {
            a.answer(
                "commands.team.list.members.empty",
                "There are no members on team %s",
                vec![shown],
            )
            .await;
        } else {
            a.answer(
                "commands.team.list.members.success",
                "Team %s has %s member(s): %s",
                vec![shown, n.into(), Text::list(members)],
            )
            .await;
        }
        return Ok(n as i32);
    }
    let ids: Vec<String> = on_board(&a, |b| b.teams.keys().cloned().collect()).await;
    let mut names = Vec::new();
    for id in &ids {
        names.push(team_text(&a, id).await);
    }
    if ids.is_empty() {
        a.answer(
            "commands.team.list.teams.empty",
            "There are no teams",
            vec![],
        )
        .await;
    } else {
        a.answer(
            "commands.team.list.teams.success",
            "There are %s team(s): %s",
            vec![ids.len().into(), Text::list(names)],
        )
        .await;
    }
    Ok(ids.len() as i32)
}

async fn modify_team(a: Args<'_>) -> Parsed<i32> {
    let id = team_of(&a, "team").await?;
    let what = a.after("<team>");
    let of = id.clone();
    let place = |all: &[&str]| all.iter().position(|n| *n == a.last()).unwrap_or(0) as u8;
    let same = |key: &str, english: &str| {
        Err(fail(
            &format!("commands.team.option.{key}"),
            english,
            vec![],
        ))
    };
    let change = |f: Box<dyn FnOnce(&mut super::teams::Team) + Send>| {
        on_board(&a, move |b| b.change_team(&of, f))
    };
    match what {
        "displayName" | "prefix" | "suffix" => {
            let text = text_of(&a, what).await?;
            let (which, new) = (what.to_owned(), text.clone());
            let changed = change(Box::new(move |t| match which.as_str() {
                "displayName" => t.name = new,
                "prefix" => t.prefix = new,
                _ => t.suffix = new,
            }))
            .await;
            match what {
                "displayName" if !changed => {
                    return same(
                        "name.unchanged",
                        "Nothing changed. That team already has that name",
                    )
                }
                "displayName" => {
                    let shown = team_text(&a, &id).await;
                    a.say(
                        "commands.team.option.name.success",
                        "Updated the name of team %s",
                        vec![shown],
                    )
                    .await;
                }
                "prefix" => {
                    a.say(
                        "commands.team.option.prefix.success",
                        "Team prefix set to %s",
                        vec![text],
                    )
                    .await;
                }
                _ => {
                    a.say(
                        "commands.team.option.suffix.success",
                        "Team suffix set to %s",
                        vec![text],
                    )
                    .await;
                }
            }
            return Ok(1);
        }
        "color" => {
            let color = a
                .get("value")
                .and_then(|v| COLORS.iter().position(|c| *c == v));
            let changed = change(Box::new(move |t| t.color = color.map(|c| c as u8))).await;
            if !changed {
                return same(
                    "color.unchanged",
                    "Nothing changed. That team already has that color",
                );
            }
            let shown = team_text(&a, &id).await;
            let name = color.map_or("reset", |c| COLORS[c]);
            a.say(
                "commands.team.option.color.success",
                "Updated the color of team %s to %s",
                vec![shown, name.into()],
            )
            .await;
            return Ok(0);
        }
        "friendlyFire" | "seeFriendlyInvisibles" => {
            let on = a.flag("allowed");
            let fire = what == "friendlyFire";
            let changed = change(Box::new(move |t| match fire {
                true => t.friendly_fire = on,
                false => t.see_invisible = on,
            }))
            .await;
            if !changed {
                return match (fire, on) {
                    (true, true) => same(
                        "friendlyfire.alreadyEnabled",
                        "Nothing changed. Friendly fire is already enabled for that team",
                    ),
                    (true, false) => same(
                        "friendlyfire.alreadyDisabled",
                        "Nothing changed. Friendly fire is already disabled for that team",
                    ),
                    (false, true) => same(
                        "seeFriendlyInvisibles.alreadyEnabled",
                        "Nothing changed. That team can already see invisible teammates",
                    ),
                    (false, false) => same(
                        "seeFriendlyInvisibles.alreadyDisabled",
                        "Nothing changed. That team already can't see invisible teammates",
                    ),
                };
            }
            let shown = team_text(&a, &id).await;
            let (key, english) = match (fire, on) {
                (true, true) => ("friendlyfire.enabled", "Enabled friendly fire for team %s"),
                (true, false) => (
                    "friendlyfire.disabled",
                    "Disabled friendly fire for team %s",
                ),
                (false, true) => (
                    "seeFriendlyInvisibles.enabled",
                    "Team %s can now see invisible teammates",
                ),
                (false, false) => (
                    "seeFriendlyInvisibles.disabled",
                    "Team %s can no longer see invisible teammates",
                ),
            };
            a.say(&format!("commands.team.option.{key}"), english, vec![shown])
                .await;
            return Ok(0);
        }
        _ => {}
    }
    // The rules that are one of four words.
    let rule = match what {
        "collisionRule" => place(&super::teams::COLLISION),
        _ => place(&super::teams::VISIBILITY),
    };
    let which = what.to_owned();
    let changed = change(Box::new(move |t| match which.as_str() {
        "collisionRule" => t.collision = rule,
        "nametagVisibility" => t.name_tags = rule,
        _ => t.death_messages = rule,
    }))
    .await;
    let (key, unchanged, english) = match what {
        "collisionRule" => (
            "collisionRule",
            "Nothing changed. Collision rule is already that value",
            "Collision rule for team %s is now \"%s\"",
        ),
        "nametagVisibility" => (
            "nametagVisibility",
            "Nothing changed. Nametag visibility is already that value",
            "Nametag visibility for team %s is now \"%s\"",
        ),
        _ => (
            "deathMessageVisibility",
            "Nothing changed. Death message visibility is already that value",
            "Death message visibility for team %s is now \"%s\"",
        ),
    };
    if !changed {
        return same(&format!("{key}.unchanged"), unchanged);
    }
    let shown = team_text(&a, &id).await;
    let word = a.last();
    let value = match what {
        "collisionRule" => Text::tr(&format!("team.collision.{word}"), word, vec![]),
        _ => Text::tr(&format!("team.visibility.{word}"), word, vec![]),
    };
    a.say(
        &format!("commands.team.option.{key}.success"),
        english,
        vec![shown, value],
    )
    .await;
    Ok(0)
}

/// `/teammsg`, to the sender's team.
async fn teammsg(a: Args<'_>) -> Parsed<i32> {
    let holder = a.src.holder().unwrap_or_default();
    let of = holder.clone();
    let found = on_board(&a, move |b| {
        b.team(&of).map(|(id, t)| (id.clone(), t.members.clone()))
    })
    .await;
    let Some((id, members)) = found else {
        return Err(fail(
            "commands.teammsg.failed.noteam",
            "You must be on a team to message your team",
            vec![],
        ));
    };
    let message = a.message("message").await?;
    let shown = team_text(&a, &id).await;
    let name = a.src.shown.clone();
    let n =
        a.cx.here(move |w| {
            let text = Text::tr(
                "chat.type.team.text",
                "%s <%s> %s",
                vec![shown.clone(), name.clone(), message.clone()],
            );
            let own = Text::tr(
                "chat.type.team.sent",
                "-> %s <%s> %s",
                vec![shown, name, message],
            );
            let there: Vec<String> = w
                .tab
                .present()
                .into_iter()
                .map(|p| p.name)
                .filter(|p| members.contains(p))
                .collect();
            for p in &there {
                let said = if *p == holder { &own } else { &text };
                w.send_anywhere(p, chat(said));
            }
            there.len()
        })
        .await;
    Ok(n as i32)
}

async fn bossbar(a: Args<'_>) -> Parsed<i32> {
    let what = a.after("bossbar");
    if what == "add" {
        let id = a.id("id");
        let name = text_of(&a, "name").await?;
        let of = id.clone();
        let (made, count) = on_board(&a, move |b| (b.bars.add(&of, name), b.bars.all.len())).await;
        if !made {
            return Err(fail(
                "commands.bossbar.create.failed",
                "A boss bar already exists with the ID '%s'",
                vec![id.into()],
            ));
        }
        let shown = bar_text(&a, &id).await;
        a.say(
            "commands.bossbar.create.success",
            "Created custom boss bar %s",
            vec![shown],
        )
        .await;
        return Ok(count as i32);
    }
    if what == "list" {
        let ids: Vec<String> = on_board(&a, |b| b.bars.all.keys().cloned().collect()).await;
        let mut names = Vec::new();
        for id in &ids {
            names.push(bar_text(&a, id).await);
        }
        if ids.is_empty() {
            a.answer(
                "commands.bossbar.list.bars.none",
                "There are no custom boss bars active",
                vec![],
            )
            .await;
        } else {
            a.answer(
                "commands.bossbar.list.bars.some",
                "There are %s custom boss bar(s) active: %s",
                vec![ids.len().into(), Text::list(names)],
            )
            .await;
        }
        return Ok(ids.len() as i32);
    }
    let id = bar(&a, "id").await?;
    let shown = bar_text(&a, &id).await;
    match what {
        "remove" => {
            let count = on_board(&a, move |b| {
                b.remove_bar(&id);
                b.bars.all.len()
            })
            .await;
            a.say(
                "commands.bossbar.remove.success",
                "Removed custom boss bar %s",
                vec![shown],
            )
            .await;
            Ok(count as i32)
        }
        "get" => get_bar(a, id, shown).await,
        _ => set_bar(a, id, shown).await,
    }
}

async fn get_bar(a: Args<'_>, id: String, shown: Text) -> Parsed<i32> {
    let bar = on_board(&a, move |b| b.bars.all.get(&id).cloned()).await;
    let Some(bar) = bar else {
        return Ok(0);
    };
    match a.last() {
        "value" => {
            a.say(
                "commands.bossbar.get.value",
                "Custom boss bar %s has a value of %s",
                vec![shown, bar.value.into()],
            )
            .await;
            Ok(bar.value)
        }
        "max" => {
            a.say(
                "commands.bossbar.get.max",
                "Custom boss bar %s has a maximum of %s",
                vec![shown, bar.max.into()],
            )
            .await;
            Ok(bar.max)
        }
        "visible" => {
            let (key, english) = match bar.visible {
                true => ("visible", "Custom boss bar %s is currently shown"),
                false => ("hidden", "Custom boss bar %s is currently hidden"),
            };
            a.say(
                &format!("commands.bossbar.get.visible.{key}"),
                english,
                vec![shown],
            )
            .await;
            Ok(i32::from(bar.visible))
        }
        _ => {
            let names: Vec<Text> =
                a.cx.here(move |w| {
                    let all = w.tab.present().into_iter();
                    all.filter(|p| bar.players.contains(&p.uuid))
                        .map(|p| p.name.into())
                        .collect()
                })
                .await;
            let n = names.len();
            if n == 0 {
                a.say(
                    "commands.bossbar.get.players.none",
                    "Custom boss bar %s has no players currently online",
                    vec![shown],
                )
                .await;
            } else {
                a.say(
                    "commands.bossbar.get.players.some",
                    "Custom boss bar %s has %s player(s) currently online: %s",
                    vec![shown, n.into(), Text::list(names)],
                )
                .await;
            }
            Ok(n as i32)
        }
    }
}

async fn set_bar(a: Args<'_>, id: String, shown: Text) -> Parsed<i32> {
    let what = a.after("<id>");
    let of = id.clone();
    let place = |all: &[&str]| all.iter().position(|n| *n == a.last()).unwrap_or(0) as u8;
    let change = |f: Box<dyn FnOnce(&mut super::bossbars::Bar) + Send>| {
        on_board(&a, move |b| b.change_bar(&of, f))
    };
    // (whether it changed, the end of the key, English for both, what goes in, the result)
    let (changed, same, said, with, result): (bool, &str, &str, Vec<Text>, i32) = match what {
        "name" => {
            let name = text_of(&a, "name").await?;
            let changed = change(Box::new(move |b| b.name = name)).await;
            let shown = bar_text(&a, &id).await;
            (
                changed,
                "Nothing changed. That's already the name of this boss bar",
                "Custom boss bar %s has been renamed",
                vec![shown],
                0,
            )
        }
        "color" => {
            let color = place(&super::bossbars::COLORS);
            (
                change(Box::new(move |b| b.color = color)).await,
                "Nothing changed. That's already the color of this boss bar",
                "Custom boss bar %s has changed color",
                vec![shown],
                0,
            )
        }
        "style" => {
            let style = place(&super::bossbars::STYLES);
            (
                change(Box::new(move |b| b.style = style)).await,
                "Nothing changed. That's already the style of this boss bar",
                "Custom boss bar %s has changed style",
                vec![shown],
                0,
            )
        }
        "value" => {
            let v = a.int("value", 0);
            (
                change(Box::new(move |b| b.value = v)).await,
                "Nothing changed. That's already the value of this boss bar",
                "Custom boss bar %s has changed value to %s",
                vec![shown, v.into()],
                v,
            )
        }
        "max" => {
            let v = a.int("max", 100);
            (
                change(Box::new(move |b| b.max = v)).await,
                "Nothing changed. That's already the max of this boss bar",
                "Custom boss bar %s has changed maximum to %s",
                vec![shown, v.into()],
                v,
            )
        }
        "visible" => {
            let on = a.flag("visible");
            let changed = change(Box::new(move |b| b.visible = on)).await;
            let (key, english) = match (changed, on) {
                (true, true) => (
                    "set.visible.success.visible",
                    "Custom boss bar %s is now visible",
                ),
                (true, false) => (
                    "set.visible.success.hidden",
                    "Custom boss bar %s is now hidden",
                ),
                (false, true) => (
                    "set.visibility.unchanged.visible",
                    "Nothing changed. The boss bar is already visible",
                ),
                (false, false) => (
                    "set.visibility.unchanged.hidden",
                    "Nothing changed. The boss bar is already hidden",
                ),
            };
            let key = format!("commands.bossbar.{key}");
            if !changed {
                return Err(fail(&key, english, vec![]));
            }
            a.say(&key, english, vec![shown]).await;
            return Ok(0);
        }
        _ => return set_bar_players(a, id, shown).await,
    };
    if !changed {
        let key = format!("commands.bossbar.set.{what}.unchanged");
        return Err(fail(&key, same, vec![]));
    }
    let key = format!("commands.bossbar.set.{what}.success");
    a.say(&key, said, with).await;
    Ok(result)
}

async fn set_bar_players(a: Args<'_>, id: String, shown: Text) -> Parsed<i32> {
    let found = match a.get("targets") {
        Some(_) => {
            // Nobody at all is fine here.
            let selector = a.selector("targets")?;
            let mut found = a.cx.select(a.src, &selector).await?;
            found.retain(|f| f.player);
            found
        }
        None => Vec::new(),
    };
    let names: Vec<Text> = found.iter().map(|f| f.text.clone()).collect();
    let players: std::collections::BTreeSet<u128> = found.iter().map(|f| f.uuid).collect();
    let changed = on_board(&a, move |b| b.change_bar(&id, |bar| bar.players = players)).await;
    if !changed {
        return Err(fail(
            "commands.bossbar.set.players.unchanged",
            "Nothing changed. Those players are already on the boss bar with nobody to add or remove",
            vec![],
        ));
    }
    let n = names.len();
    if n == 0 {
        a.say(
            "commands.bossbar.set.players.success.none",
            "Custom boss bar %s no longer has any players",
            vec![shown],
        )
        .await;
    } else {
        a.say(
            "commands.bossbar.set.players.success.some",
            "Custom boss bar %s now has %s player(s): %s",
            vec![shown, n.into(), Text::list(names)],
        )
        .await;
    }
    Ok(n as i32)
}

/// `/tag`, whose tags are saved with each entity.
async fn tag(a: Args<'_>) -> Parsed<i32> {
    let found = a.targets("targets").await?;
    let names: Vec<Text> = found.iter().map(|f| f.text.clone()).collect();
    if a.last() == "list" {
        let mut all = std::collections::BTreeSet::new();
        for f in &found {
            all.extend(a.cx.on(f, |w, id| w.tags_of(id)).await.unwrap_or_default());
        }
        let tags: Vec<Text> = all
            .into_iter()
            .map(|t| Text::from(t).with("color", "green"))
            .collect();
        let n = tags.len();
        let (keys, english, with): (_, _, Vec<Text>) = if n == 0 {
            (
                [
                    "commands.tag.list.single.empty",
                    "commands.tag.list.multiple.empty",
                ],
                ["%s has no tags", "There are no tags on the %s entities"],
                vec![],
            )
        } else {
            (
                [
                    "commands.tag.list.single.success",
                    "commands.tag.list.multiple.success",
                ],
                [
                    "%s has %s tags: %s",
                    "The %s entities have %s total tags: %s",
                ],
                vec![n.into(), Text::list(tags)],
            )
        };
        let mut all = vec![whom(
            &names.iter().map(|n| (String::new(), n.clone())).collect(),
        )];
        all.extend(with);
        let i = usize::from(names.len() != 1);
        a.answer(keys[i], english[i], all).await;
        return Ok(n as i32);
    }
    let add = a.has("add");
    let name = a.text("name").to_owned();
    let mut changed = 0;
    for f in &found {
        let name = name.clone();
        let done = a.cx.on(f, move |w, id| {
            let mut tags = w.tags_of(id);
            let there = tags.contains(&name);
            if there == add || (add && tags.len() >= super::entity_data::MAX_TAGS) {
                return false;
            }
            match add {
                true => tags.push(name),
                false => tags.retain(|t| *t != name),
            }
            w.set_tags(id, tags);
            true
        });
        changed += i32::from(done.await.unwrap_or(false));
    }
    if changed == 0 {
        return Err(match add {
            true => fail(
                "commands.tag.add.failed",
                "Target either already has the tag or has too many tags",
                vec![],
            ),
            false => fail(
                "commands.tag.remove.failed",
                "Target does not have this tag",
                vec![],
            ),
        });
    }
    let (keys, english) = match add {
        true => (
            [
                "commands.tag.add.success.single",
                "commands.tag.add.success.multiple",
            ],
            ["Added tag '%s' to %s", "Added tag '%s' to %s entities"],
        ),
        false => (
            [
                "commands.tag.remove.success.single",
                "commands.tag.remove.success.multiple",
            ],
            [
                "Removed tag '%s' from %s",
                "Removed tag '%s' from %s entities",
            ],
        ),
    };
    a.say_of(keys, english, &names, vec![name.into()], 1).await;
    Ok(changed)
}
