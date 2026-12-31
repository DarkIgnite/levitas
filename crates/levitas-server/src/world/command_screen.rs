//! Commands about what players see and who they are, each following its page of the
//! Minecraft Wiki: `/dialog`, `/posteffect`, `/waypoint` and `/fetchprofile`.

use std::sync::{Arc, Mutex, PoisonError};

use levitas_nbt::{Compound, Tag};

use super::commands::{fail, Args};
use super::execute::not_loaded;
use super::orders::Source;
use super::waypoints::color_of;
use super::*;
use crate::snbt::{self, Parsed};
use crate::text::Text;

/// The most post effects a player may have at once.
const MAX_POST_EFFECTS: usize = 64;
/// Ticks to wait for Mojang's answer about a profile.
const PATIENCE: u32 = 600;

pub(super) async fn run(a: Args<'_>, first: &str) -> Parsed<i32> {
    match first {
        "dialog" => dialog(a).await,
        "posteffect" => post_effect(a).await,
        "waypoint" => waypoint(a).await,
        _ => fetch_profile(a).await,
    }
}

async fn dialog(a: Args<'_>) -> Parsed<i32> {
    if a.has("clear") {
        let found = a.players("targets").await?;
        for f in &found {
            a.cx.on(f, |w, id| {
                w.send(id, Writer::packet(clientbound::CLEAR_DIALOG))
            })
            .await;
        }
        let names: Vec<Text> = found.iter().map(|f| f.text.clone()).collect();
        a.say_of(
            [
                "commands.dialog.clear.success.single",
                "commands.dialog.clear.success.multiple",
            ],
            ["Cleared dialog for %s", "Cleared dialog for %s players"],
            &names,
            vec![],
            0,
        )
        .await;
        return Ok(names.len() as i32);
    }
    let text = a.text("dialog");
    let wrong = |e: &str| {
        fail(
            "argument.resource_or_id.failed_to_parse",
            "Failed to parse structure: %s",
            vec![e.into()],
        )
    };
    let what = if text.starts_with('{') {
        Err(crate::dialogs::checked(&snbt::parse(text)?)
            .ok_or_else(|| wrong("not a dialog clients can show"))?)
    } else {
        let name = super::selectors::full_name(text);
        match crate::dialogs::id_of(&name) {
            Some(id) => Ok(id),
            None => {
                // One of a data pack: clients have not heard of it, so it is sent whole.
                let of = name.clone();
                let found = a.cx.here(move |w| w.functions.dialog(&of)).await;
                let found = found.ok_or_else(|| {
                    fail(
                        "argument.resource_or_id.no_such_element",
                        "Can't find element '%s' in registry '%s'",
                        vec![name.as_str().into(), "minecraft:dialog".into()],
                    )
                })?;
                Err((*found).clone())
            }
        }
    };
    let found = a.players("targets").await?;
    for f in &found {
        let what = what.clone();
        a.cx.on(f, move |w, id| {
            let packet = Writer::packet(clientbound::SHOW_DIALOG);
            let packet = match what {
                Ok(known) => packet.varint(known + 1),
                Err(whole) => packet.varint(0).bytes(&levitas_nbt::to_network(&whole)),
            };
            w.send(id, packet);
        })
        .await;
    }
    let names: Vec<Text> = found.iter().map(|f| f.text.clone()).collect();
    a.say_of(
        [
            "commands.dialog.show.success.single",
            "commands.dialog.show.success.multiple",
        ],
        ["Displayed dialog to %s", "Displayed dialog to %s players"],
        &names,
        vec![],
        0,
    )
    .await;
    Ok(names.len() as i32)
}

impl Player {
    /// Tells the client which post effects it has.
    pub(super) fn send_post_effects(&mut self) {
        let mut w = Writer::packet(clientbound::POST_EFFECTS);
        w = w.varint(self.post_effects.len() as i32);
        for e in &self.post_effects {
            w = w.string(e);
        }
        self.deliver(&frame(w));
    }
}

async fn post_effect(a: Args<'_>) -> Parsed<i32> {
    if a.has("list") {
        let one = a.target("target").await?;
        let has = a.cx.on(&one, |w, id| {
            w.players.get(&id).map(|p| p.post_effects.clone())
        });
        let has = has.await.flatten().unwrap_or_default();
        if has.is_empty() {
            a.answer(
                "commands.posteffect.list.none",
                "%s has no post effects",
                vec![one.text],
            )
            .await;
        } else {
            let names = has.iter().map(|e| Text::from(e.as_str())).collect();
            a.answer(
                "commands.posteffect.list.success",
                "%s has %s post effects: %s",
                vec![one.text, has.len().into(), Text::list(names)],
            )
            .await;
        }
        return Ok(has.len() as i32);
    }
    let effect = a.get("posteffect").map(super::selectors::full_name);
    let adds = a.has("add");
    let mut names = Vec::new();
    for f in a.players("targets").await? {
        let effect = effect.clone();
        let changed = a.cx.on(&f, move |w, id| {
            let Some(p) = w.players.get_mut(&id) else {
                return false;
            };
            let before = p.post_effects.len();
            match effect {
                None => p.post_effects.clear(),
                Some(e) if adds => {
                    if !p.post_effects.contains(&e) && before < MAX_POST_EFFECTS {
                        p.post_effects.push(e);
                    }
                }
                Some(e) => p.post_effects.retain(|has| *has != e),
            }
            let changed = p.post_effects.len() != before;
            if changed {
                p.send_post_effects();
            }
            changed
        });
        if changed.await == Some(true) {
            names.push(f.text);
        }
    }
    let (verb, english) = match (adds, &effect) {
        (true, _) => ("add", "Added post effect %s to %s"),
        (false, Some(_)) => ("remove", "Removed post effect %s from %s"),
        (false, None) => ("clear", "Removed all post effects from %s"),
    };
    if names.is_empty() {
        return Err(fail(
            &format!("commands.posteffect.{verb}.failed"),
            "Nothing changed. No post effect was added or removed",
            vec![],
        ));
    }
    let with: Vec<Text> = effect.into_iter().map(Text::from).collect();
    let at = with.len();
    a.say_of(
        [
            &format!("commands.posteffect.{verb}.success.single"),
            &format!("commands.posteffect.{verb}.success.multiple"),
        ],
        [english, &format!("{english} players")],
        &names,
        with,
        at,
    )
    .await;
    Ok(names.len() as i32)
}

async fn waypoint(a: Args<'_>) -> Parsed<i32> {
    if a.has("list") {
        let named = |w: &mut World| -> Vec<Text> {
            let all = w.tracked_waypoints();
            all.into_iter()
                .map(|(id, color)| {
                    let color = color.map_or("white".to_owned(), |c| format!("#{c:06X}"));
                    w.shown_name(id).with("color", color.as_str())
                })
                .collect()
        };
        let here = a.src.dimension;
        let all = a.cx.at(here, named).await?;
        let place = here.name();
        let n = all.len();
        if n == 0 {
            a.answer(
                "commands.waypoint.list.empty",
                "No waypoints in %s",
                vec![place.into()],
            )
            .await;
        } else {
            a.answer(
                "commands.waypoint.list.success",
                "%s waypoint(s) in %s: %s",
                vec![n.into(), place.into(), Text::list(all)],
            )
            .await;
        }
        return Ok(n as i32);
    }
    let one = a.target("waypoint").await?;
    let color = a.get("color").and_then(color_of);
    let style = a.get("style").map(super::selectors::full_name);
    let of_color = a.path().split(' ').any(|w| w == "color");
    let new = color;
    let changed = a.cx.on(&one, move |w, id| {
        w.change_icon(id, |icon| {
            match (of_color, new, style) {
                // Opaque, as the game saves it.
                (true, Some(c), _) => icon.insert("color", (c | 0xFF00_0000) as i32),
                (true, None, _) => {
                    icon.remove("color");
                }
                (false, _, Some(s)) => icon.insert("style", s),
                (false, _, None) => {
                    icon.remove("style");
                }
            };
        })
    });
    match changed.await {
        None => return Err(not_loaded()),
        Some(false) => {
            return Err(fail(
                "argument.waypoint.invalid",
                "Selected entity is not a waypoint",
                vec![],
            ))
        }
        Some(true) => {}
    }
    match (of_color, color) {
        (true, Some(c)) => {
            let shown = Text::from(format!("{c:06X}")).with("color", format!("#{c:06X}").as_str());
            a.say(
                "commands.waypoint.modify.color",
                "Waypoint color is now %s",
                vec![shown],
            )
            .await;
        }
        (true, None) => {
            a.say(
                "commands.waypoint.modify.color.reset",
                "Reset waypoint color",
                vec![],
            )
            .await;
        }
        (false, _) => {
            a.say(
                "commands.waypoint.modify.style",
                "Waypoint style changed",
                vec![],
            )
            .await;
        }
    }
    Ok(1)
}

type Answer = Arc<Mutex<Option<Option<crate::auth::Known>>>>;

/// A profile as items and commands write it.
fn profile_nbt((uuid, name, properties): &crate::auth::Known) -> Compound {
    let properties: Vec<Tag> = properties
        .iter()
        .map(|p| {
            let mut c = Compound::new()
                .with("name", p.name.as_str())
                .with("value", p.value.as_str());
            if let Some(s) = &p.signature {
                c.insert("signature", s.as_str());
            }
            Tag::Compound(c)
        })
        .collect();
    Compound::new()
        .with("id", super::saved_entities::uuid_ints(*uuid))
        .with("name", name.as_str())
        .with("properties", properties)
}

/// What is said of a profile once it is known: its component and a head to click for.
fn about(asked: &str, known: Option<crate::auth::Known>) -> Text {
    let Some(known) = known else {
        return Text::tr(
            "commands.fetchprofile.failure",
            "Failed to resolve profile for %s",
            vec![asked.into()],
        )
        .with("color", "red");
    };
    let written = snbt::write(&Tag::Compound(profile_nbt(&known)));
    let button = |key: &str, english: &str, action: &str, field: &str, value: String| {
        Text::tr(
            "chat.square_brackets",
            "[%s]",
            vec![Text::tr(key, english, vec![])],
        )
        .with("color", "green")
        .with(
            "click_event",
            Compound::new().with("action", action).with(field, value),
        )
    };
    Text::tr(
        "commands.fetchprofile.success",
        "Resolved profile for %s: %s %s",
        vec![
            known.1.as_str().into(),
            button(
                "commands.fetchprofile.copy_component",
                "Copy component",
                "copy_to_clipboard",
                "value",
                written.clone(),
            ),
            button(
                "commands.fetchprofile.give_item",
                "Give item",
                "suggest_command",
                "command",
                format!("/give @s minecraft:player_head[profile={written}]"),
            ),
        ],
    )
}

async fn fetch_profile(a: Args<'_>) -> Parsed<i32> {
    if a.has("entity") {
        let one = a.target("entity").await?;
        let known = a.cx.on(&one, |w, id| {
            let p = &w.players.get(&id)?.profile;
            Some((p.uuid, p.name.clone(), p.properties.clone()))
        });
        let known = known.await.flatten().ok_or_else(|| {
            fail(
                "commands.fetchprofile.no_profile",
                "%s has no profile",
                vec![one.text.clone()],
            )
        })?;
        a.cx.whisper(a.src, about(&one.name, Some(known))).await;
        return Ok(1);
    }
    let asked = a.get("name").or(a.get("id")).unwrap_or_default().to_owned();
    let uuid = a.get("id").and_then(snbt::parse_uuid);
    let answer = Answer::default();
    let (to, word) = (answer.clone(), asked.clone());
    tokio::spawn(async move {
        let found = match uuid {
            Some(uuid) => crate::auth::profile_by_id(uuid).await,
            None => crate::auth::profile_by_name(&word).await,
        };
        let found = found.unwrap_or_else(|e| {
            tracing::warn!("no profile for {word}: {e}");
            None
        });
        *to.lock().unwrap_or_else(PoisonError::into_inner) = Some(found);
    });
    // The command is done; the answer comes when it comes.
    let src: Source = a.src.clone();
    a.cx.here(move |w| {
        w.start(move |cx| async move {
            for _ in 0..PATIENCE {
                let came = answer.lock().unwrap_or_else(PoisonError::into_inner).take();
                if let Some(found) = came {
                    cx.whisper(&src, about(&asked, found)).await;
                    return;
                }
                cx.tick().await;
            }
            cx.whisper(&src, about(&asked, None)).await;
        });
    })
    .await;
    Ok(1)
}
