//! Commands for players and entities, following the Minecraft Wiki's page of each: items,
//! game modes, effects, experience, moving about, titles, sounds, damage and attributes.

use levitas_nbt::{Compound, Tag};

use super::command_runs::Cx;
use super::commands::{fail, fill, is_from, Args};
use super::effects::{effect_id, effect_name};
use super::execute::{eye_height, rotation};
use super::selectors::Found;
use super::*;
use crate::enchanting::definition;
use crate::snbt::{self, Parsed};
use crate::text::Text;

/// The sound categories, by number.
const CATEGORIES: [&str; 11] = [
    "master", "music", "record", "weather", "block", "hostile", "neutral", "player", "ambient",
    "voice", "ui",
];
/// How many stacks `/give` hands out at most.
const MAX_GIVEN_STACKS: i32 = 100;
/// How often `/spreadplayers` looks for better places.
const SPREADS: usize = 10_000;
/// Ticks it waits for chunks to be made.
const SPREAD_WAIT: usize = 600;
/// How far out a teleport may lead.
const FURTHEST: f64 = 3e7;

type Refs<'a> = std::slice::Iter<'a, Found>;

/// Does something to each; returns those it worked for, and what came of it added up.
async fn each<T: Clone + Send + 'static>(
    cx: &Cx,
    found: Refs<'_>,
    what: T,
    f: fn(&mut World, i32, T) -> Option<i64>,
) -> (Vec<Text>, i64) {
    let mut names = Vec::new();
    let mut sum = 0;
    for one in found {
        let what = what.clone();
        if let Some(Some(n)) = cx.on(one, move |w, id| f(w, id, what)).await {
            names.push(one.text.clone());
            sum += n;
        }
    }
    (names, sum)
}

fn count(names: &[Text]) -> Parsed<i32> {
    Ok(names.len() as i32)
}

/// The name of an item as chat shows it, with the item under the mouse.
pub(super) fn item_text(stack: Stack) -> Text {
    let id = ItemInfo::get(stack.item).map_or("minecraft:air", |i| i.name);
    let kind = if BlockInfo::by_name(id).is_some() {
        "block"
    } else {
        "item"
    };
    let name = match stack.name {
        Some(n) => Text::from(n).with("italic", true),
        None => Text::tr(
            &format!("{kind}.{}", id.replace(':', ".")),
            &super::entity_data::title(id),
            vec![],
        ),
    };
    let mut hover = Compound::new()
        .with("action", "show_item")
        .with("id", id)
        .with("count", 1);
    if let Some(c) = stack.to_nbt().compound("components") {
        hover.insert("components", c.clone());
    }
    Text::tr("chat.square_brackets", "[%s]", vec![name]).with("hover_event", hover)
}

/// Splits `[a=1,b={c:[2]}]` after an item at its commas; the brackets are gone.
fn terms(text: &str, by: char) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut from, mut quote) = (0, 0, None);
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if let Some(q) = quote {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                _ if c == q => quote = None,
                _ => {}
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            _ if c == by && depth == 0 => {
                out.push(&text[from..i]);
                from = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&text[from..]);
    out.retain(|t| !t.trim().is_empty());
    out
}

/// An item as commands write it: `stick[custom_name="Wand",!damage]`. The components are
/// read by the item itself, as from a saved one.
pub(super) fn item_of(text: &str) -> Parsed<Stack> {
    let (id, rest) = text.split_once('[').unwrap_or((text, ""));
    let mut components = Compound::new();
    for term in terms(rest.strip_suffix(']').unwrap_or(rest), ',') {
        let term = term.trim();
        if let Some(gone) = term.strip_prefix('!') {
            let key = format!("!{}", super::selectors::full_name(gone));
            components.insert(&key, Compound::new());
            continue;
        }
        let Some((key, value)) = term.split_once('=') else {
            return Err(fail(
                "arguments.item.component.expected",
                "Expected item component",
                vec![],
            ));
        };
        components.insert(
            super::selectors::full_name(key.trim()),
            snbt::parse(value.trim())?,
        );
    }
    let mut nbt = Compound::new()
        .with("id", super::selectors::full_name(id))
        .with("count", 1);
    if components.iter().next().is_some() {
        nbt.insert("components", components);
    }
    let stack = Stack::from_nbt(&nbt);
    if stack.is_empty() {
        return Err(fail(
            "argument.item.id.invalid",
            "Unknown item '%s'",
            vec![id.into()],
        ));
    }
    Ok(stack)
}

/// What an item predicate asks for: `*`, `#tag` or an item, with tests of its components
/// after it: `[damage=3,custom_name,!enchantments,count~{min:2}|lore]`.
#[derive(Debug, Clone)]
pub(super) struct ItemTest(Vec<(String, Vec<Vec<Test>>)>);

#[derive(Debug, Clone)]
struct Test {
    not: bool,
    name: String,
    want: Want,
}

#[derive(Debug, Clone)]
enum Want {
    There,
    Is(Tag),
    Fits(serde_json::Value),
}

impl ItemTest {
    pub fn read(text: &str) -> Parsed<ItemTest> {
        let mut all = Vec::new();
        for one in terms(text, '|') {
            let (id, rest) = one.split_once('[').unwrap_or((one, ""));
            let mut tests = Vec::new();
            for term in terms(rest.strip_suffix(']').unwrap_or(rest), ',') {
                let any: Parsed<Vec<Test>> = terms(term, '|').into_iter().map(Test::read).collect();
                tests.push(any?);
            }
            all.push((id.to_owned(), tests));
        }
        Ok(ItemTest(all))
    }

    pub fn fits(&self, s: &Stack) -> bool {
        let Some(info) = ItemInfo::get(s.item).filter(|_| !s.is_empty()) else {
            return false;
        };
        self.0.iter().any(|(id, tests)| {
            (id == "*" || super::command_world::is_or_has("minecraft:item", info.name, id))
                && tests.iter().all(|any| any.iter().any(|t| t.fits(s)))
        })
    }
}

impl Test {
    fn read(text: &str) -> Parsed<Test> {
        let text = text.trim();
        let (not, text) = match text.strip_prefix('!') {
            Some(rest) => (true, rest.trim()),
            None => (false, text),
        };
        let end = text.find(['=', '~']).unwrap_or(text.len());
        let name = super::selectors::full_name(text[..end].trim());
        let want = match text[end..].chars().next() {
            Some('=') => Want::Is(snbt::parse(text[end + 1..].trim())?),
            Some(_) => Want::Fits(super::predicates::json_of(&snbt::parse(
                text[end + 1..].trim(),
            )?)),
            None => Want::There,
        };
        Ok(Test { not, name, want })
    }

    fn fits(&self, s: &Stack) -> bool {
        let nbt = s.to_nbt();
        let there = nbt.compound("components").and_then(|c| c.get(&self.name));
        let yes = match (&self.want, self.name.as_str()) {
            (Want::Is(v), "minecraft:count") => v.as_i64() == Some(i64::from(s.count)),
            (Want::Fits(v), "minecraft:count") => {
                super::predicates::item(&serde_json::json!({ "count": v }), s)
            }
            (Want::There, _) => there.is_some(),
            (Want::Is(v), _) => there == Some(v),
            (Want::Fits(v), name) => {
                let mut about = serde_json::Map::new();
                about.insert(name.to_owned(), v.clone());
                super::predicates::item(&serde_json::json!({ "predicates": about }), s)
            }
        };
        yes != self.not
    }
}

/// Runs a command of this module.
pub(super) async fn run(a: Args<'_>, first: &str) -> Parsed<i32> {
    match first {
        "give" => give(a).await,
        "clear" => clear(a).await,
        "gamemode" | "gm" => gamemode(a).await,
        "defaultgamemode" => {
            let mode = mode_number(a.text("gamemode"));
            let changed =
                a.cx.here(move |w| {
                    super::gamemodes::set_default(mode);
                    if !crate::config::get().force_gamemode {
                        return Vec::new();
                    }
                    let all = w.tab.present();
                    all.into_iter().filter(|p| p.mode != mode).collect()
                })
                .await;
            let mut n = 0;
            for p in &changed {
                if let Some(at) = a.cx.follow(p.id, p.dimension).await {
                    let id = p.id;
                    a.cx.at(at, move |w| w.set_game_mode(id, mode)).await?;
                    n += 1;
                }
            }
            a.say(
                "commands.defaultgamemode.success",
                "The default game mode is now %s",
                vec![mode_text(mode)],
            )
            .await;
            Ok(n)
        }
        "effect" => effect(a).await,
        "experience" => experience(a).await,
        "kill" => {
            let found = a.targets("targets").await?;
            let (names, _) = each(a.cx, found.iter(), (), |w, id, ()| {
                w.kill_by_command(id);
                Some(1)
            })
            .await;
            a.say_of(
                [
                    "commands.kill.success.single",
                    "commands.kill.success.multiple",
                ],
                ["Killed %s", "Killed %s entities"],
                &names,
                vec![],
                0,
            )
            .await;
            count(&names)
        }
        "teleport" => teleport(a).await,
        "msg" => msg(a).await,
        "tellraw" => {
            let text = a.component("message")?;
            let found = a.players("targets").await?;
            for f in &found {
                let text = fill(a.cx, a.src, text.clone(), Some(&f.name)).await?;
                a.cx.on(f, move |w, id| w.send(id, chat(&text))).await;
            }
            Ok(found.len() as i32)
        }
        "title" => title(a).await,
        "playsound" => playsound(a).await,
        "stopsound" => stopsound(a).await,
        "spawnpoint" => spawnpoint(a).await,
        "enchant" => enchant(a).await,
        "ride" => ride(a).await,
        "rotate" => rotate(a).await,
        "spectate" => spectate(a).await,
        "damage" => damage(a).await,
        "attribute" => super::command_attributes::run(a).await,
        "swing" => swing_arm(a).await,
        "spreadplayers" => spread(a).await,
        _ => transfer(a).await,
    }
}

async fn give(a: Args<'_>) -> Parsed<i32> {
    let stack = item_of(a.text("item"))?;
    let count = a.int("count", 1);
    let most = MAX_GIVEN_STACKS * stack.max_stack().max(1);
    if count > most {
        return Err(fail(
            "commands.give.failed.toomanyitems",
            "Can't give more than %s of %s",
            vec![most.into(), item_text(stack)],
        ));
    }
    let found = a.players("targets").await?;
    let (names, _) = each(a.cx, found.iter(), (stack, count), |w, id, (s, n)| {
        Some(w.hand_out(id, s, n))
    })
    .await;
    a.say_of(
        [
            "commands.give.success.single",
            "commands.give.success.multiple",
        ],
        ["Gave %s %s to %s", "Gave %s %s to %s players"],
        &names,
        vec![count.into(), item_text(stack)],
        2,
    )
    .await;
    self::count(&names)
}

async fn clear(a: Args<'_>) -> Parsed<i32> {
    let test = a.get("item").map(ItemTest::read).transpose()?;
    let limit: Option<i32> = a.number("maxCount");
    let found = a.players("targets").await?;
    let (_, n) = each(a.cx, found.iter(), (test, limit), |w, id, (t, l)| {
        Some(w.take_items(id, t.as_ref(), l))
    })
    .await;
    let names: Vec<Text> = found.iter().map(|f| f.text.clone()).collect();
    if n == 0 {
        let (key, english, whom) = match &names[..] {
            [one] => ("single", "No items were found on player %s", one.clone()),
            many => (
                "multiple",
                "No items were found on %s players",
                many.len().into(),
            ),
        };
        return Err(fail(&format!("clear.failed.{key}"), english, vec![whom]));
    }
    if limit == Some(0) {
        a.say_of(
            ["commands.clear.test.single", "commands.clear.test.multiple"],
            [
                "Found %s matching item(s) on player %s",
                "Found %s matching item(s) on %s players",
            ],
            &names,
            vec![n.into()],
            1,
        )
        .await;
    } else {
        a.say_of(
            [
                "commands.clear.success.single",
                "commands.clear.success.multiple",
            ],
            [
                "Removed %s item(s) from player %s",
                "Removed %s item(s) from %s players",
            ],
            &names,
            vec![n.into()],
            1,
        )
        .await;
    }
    Ok(n as i32)
}

pub(super) fn mode_number(name: &str) -> u8 {
    (0..4)
        .find(|&m| super::selectors::mode_name(m) == name)
        .or_else(|| {
            let short = super::grammar::SHORT_MODES.iter();
            short
                .zip(0..)
                .find(|(s, _)| **s == name)
                .map(|(_, i)| i % 4)
        })
        .unwrap_or(GAME_MODE_SURVIVAL)
}

fn mode_text(mode: u8) -> Text {
    let name = super::selectors::mode_name(mode);
    let english = format!("{} Mode", super::entity_data::title(name));
    Text::tr(&format!("gameMode.{name}"), &english, vec![])
}

async fn gamemode(a: Args<'_>) -> Parsed<i32> {
    let mode = mode_number(a.text("gamemode"));
    let found = a.players("target").await?;
    let mut n = 0;
    for f in &found {
        let changed =
            a.cx.on(f, move |w, id| {
                let is = w.players.get(&id).is_some_and(|p| p.mode != mode);
                if is {
                    w.set_game_mode(id, mode);
                }
                is
            })
            .await;
        if changed != Some(true) {
            continue;
        }
        n += 1;
        if is_from(a.src, f) {
            a.say(
                "commands.gamemode.success.self",
                "Set own game mode to %s",
                vec![mode_text(mode)],
            )
            .await;
            continue;
        }
        if crate::rules::bool("send_command_feedback") {
            let told = Text::tr(
                "gameMode.changed",
                "Your game mode has been updated to %s",
                vec![mode_text(mode)],
            );
            a.cx.on(f, move |w, id| w.send(id, chat(&told))).await;
        }
        a.say(
            "commands.gamemode.success.other",
            "Set %s's game mode to %s",
            vec![f.text.clone(), mode_text(mode)],
        )
        .await;
    }
    Ok(n)
}

fn effect_text(id: i32) -> Text {
    let name = effect_name(id).unwrap_or("minecraft:unknown");
    Text::tr(
        &format!("effect.{}", name.replace(':', ".")),
        &super::entity_data::title(name),
        vec![],
    )
}

async fn effect(a: Args<'_>) -> Parsed<i32> {
    let mut effect = effect_id(&a.id("effect"));
    if a.has("clear") {
        // `/effect clear <effect>` for oneself is Levitas's: no player has such a name.
        let alone = a.get("targets").filter(|_| effect.is_none());
        let found = match alone.and_then(effect_id) {
            Some(e) => {
                effect = Some(e);
                a.cx.select(a.src, &super::selectors::Selector::parse("@s")?)
                    .await?
            }
            None => a.targets("targets").await?,
        };
        let (names, _) = each(a.cx, found.iter(), effect, |w, id, effect| {
            let gone = match (w.players.contains_key(&id), effect) {
                (true, Some(e)) => usize::from(w.remove_effect(id, e)),
                (true, None) => w.clear_effects(id),
                (false, Some(e)) => usize::from(w.remove_mob_effect(id, e)),
                (false, None) => w.clear_mob_effects(id),
            };
            (gone > 0).then_some(1)
        })
        .await;
        let Some(e) = effect else {
            if names.is_empty() {
                return Err(fail(
                    "commands.effect.clear.everything.failed",
                    "Target has no effects to remove",
                    vec![],
                ));
            }
            a.say_of(
                [
                    "commands.effect.clear.everything.success.single",
                    "commands.effect.clear.everything.success.multiple",
                ],
                [
                    "Removed every effect from %s",
                    "Removed every effect from %s targets",
                ],
                &names,
                vec![],
                0,
            )
            .await;
            return count(&names);
        };
        if names.is_empty() {
            return Err(fail(
                "commands.effect.clear.specific.failed",
                "Target doesn't have the requested effect",
                vec![],
            ));
        }
        a.say_of(
            [
                "commands.effect.clear.specific.success.single",
                "commands.effect.clear.specific.success.multiple",
            ],
            [
                "Removed effect %s from %s",
                "Removed effect %s from %s targets",
            ],
            &names,
            vec![effect_text(e)],
            1,
        )
        .await;
        return count(&names);
    }
    let Some(e) = effect else {
        return Err(fail(
            "argument.resource.not_found",
            "Can't find element '%s' of type '%s'",
            vec![a.text("effect").into(), "minecraft:mob_effect".into()],
        ));
    };
    // Effects that work at once last one tick for each second given.
    let at_once = matches!(
        a.id("effect").as_str(),
        "minecraft:instant_health" | "minecraft:instant_damage" | "minecraft:saturation"
    );
    let duration = match (a.has("infinite"), a.number::<i32>("seconds")) {
        (true, _) => effects::INFINITE,
        (_, Some(s)) if at_once => s,
        (_, Some(s)) => s.saturating_mul(20),
        _ if at_once => 1,
        _ => 30 * 20,
    };
    let amplifier = a.int("amplifier", 0).clamp(0, 255) as u8;
    let found = a.targets("targets").await?;
    let (names, _) = each(
        a.cx,
        found.iter(),
        (e, duration, amplifier),
        |w, id, (e, duration, amplifier)| {
            let effect = levitas_registry::Effect {
                id: e,
                duration,
                amplifier,
            };
            if w.players.contains_key(&id) {
                w.add_effect(id, effect);
            } else if w.mobs.contains_key(&id) {
                w.add_mob_effect(id, effect);
            } else {
                return None;
            }
            Some(1)
        },
    )
    .await;
    if names.is_empty() {
        return Err(fail(
            "commands.effect.give.failed",
            "Unable to apply this effect (target is either immune to effects, or has something \
             stronger)",
            vec![],
        ));
    }
    a.say_of(
        [
            "commands.effect.give.success.single",
            "commands.effect.give.success.multiple",
        ],
        ["Applied effect %s to %s", "Applied effect %s to %s targets"],
        &names,
        vec![effect_text(e)],
        1,
    )
    .await;
    count(&names)
}

async fn experience(a: Args<'_>) -> Parsed<i32> {
    let levels = a.last() == "levels";
    let unit = if levels { "levels" } else { "points" };
    if a.has("query") {
        let who = a.players("target").await?.swap_remove(0);
        let n =
            a.cx.on(&who, move |w, id| {
                let p = &w.players[&id];
                if levels {
                    p.xp_level
                } else {
                    p.xp_points
                }
            })
            .await
            .unwrap_or(0);
        a.answer(
            &format!("commands.experience.query.{unit}"),
            &format!("%s has %s experience {unit}"),
            vec![who.text, n.into()],
        )
        .await;
        return Ok(n);
    }
    let set = a.has("set");
    let amount = a.int("amount", 0);
    let found = a.players("target").await?;
    let (names, _) = each(
        a.cx,
        found.iter(),
        (amount, levels, set),
        |w, id, (amount, levels, set)| {
            match (set, levels) {
                (false, true) => w.give_levels(id, amount),
                (false, false) => w.give_xp(id, amount),
                (true, _) => return w.set_xp(id, amount, levels).then_some(1),
            }
            Some(1)
        },
    )
    .await;
    if names.is_empty() {
        return Err(fail(
            "commands.experience.set.points.invalid",
            "Cannot set experience points above the maximum points for the player's current level",
            vec![],
        ));
    }
    let what = if set { "set" } else { "add" };
    let (verb, to) = if set { ("Set", "on") } else { ("Gave", "to") };
    a.say_of(
        [
            &format!("commands.experience.{what}.{unit}.success.single"),
            &format!("commands.experience.{what}.{unit}.success.multiple"),
        ],
        [
            &format!("{verb} %s experience {unit} {to} %s"),
            &format!("{verb} %s experience {unit} {to} %s players"),
        ],
        &names,
        vec![amount.into()],
        1,
    )
    .await;
    count(&names)
}

fn shown_pos(pos: [f64; 3]) -> Vec<Text> {
    pos.map(|v| Text::from(format!("{v:.6}"))).to_vec()
}

async fn teleport(a: Args<'_>) -> Parsed<i32> {
    let to_someone = a.get("destination").is_some();
    let destination = match to_someone {
        true => Some(a.target("destination").await?),
        false => None,
    };
    let found = a.targets("targets").await?;
    let (to, pos, look) = match &destination {
        Some(d) => (d.dimension, d.pos, Some((d.yaw, d.pitch))),
        None => {
            let pos = a.position("location")?;
            let look = match a.get("rotation") {
                Some(_) => Some(rotation(&a, "rotation")?),
                None => facing(&a).await?.map(|at| super::orders::look(pos, at)),
            };
            (a.src.dimension, pos, look)
        }
    };
    if pos[0].abs() > FURTHEST || pos[2].abs() > FURTHEST || pos[1].abs() > 2e7 {
        return Err(fail(
            "commands.teleport.invalidPosition",
            "Invalid position for teleport",
            vec![],
        ));
    }
    let mut names = Vec::new();
    for f in &found {
        // Whoever they are taken to may be on the move themselves.
        let (to, pos) = match &destination {
            Some(d) if d.id != f.id => {
                let now =
                    a.cx.on(d, |w, id| w.entity(id).map(|s| (w.dimension, s.pos)))
                        .await;
                now.flatten().unwrap_or((to, pos))
            }
            _ => (to, pos),
        };
        let done =
            a.cx.on(f, move |w, id| w.teleport_by_command(id, to, pos, look))
                .await;
        if done == Some(true) {
            names.push(f.text.clone());
        }
    }
    if names.is_empty() {
        return Err(fail(
            "argument.entity.notfound.entity",
            "No entity was found",
            vec![],
        ));
    }
    match destination {
        Some(d) => {
            a.say_of(
                [
                    "commands.teleport.success.entity.single",
                    "commands.teleport.success.entity.multiple",
                ],
                ["Teleported %s to %s", "Teleported %s entities to %s"],
                &names,
                vec![d.text],
                0,
            )
            .await;
        }
        None => {
            a.say_of(
                [
                    "commands.teleport.success.location.single",
                    "commands.teleport.success.location.multiple",
                ],
                [
                    "Teleported %s to %s, %s, %s",
                    "Teleported %s entities to %s, %s, %s",
                ],
                &names,
                shown_pos(pos),
                0,
            )
            .await;
        }
    }
    count(&names)
}

/// The point `facing` names, if it is there.
async fn facing(a: &Args<'_>) -> Parsed<Option<[f64; 3]>> {
    if a.get("facingLocation").is_some() {
        return a.position("facingLocation").map(Some);
    }
    if a.get("facingEntity").is_none() {
        return Ok(None);
    }
    let f = a.target("facingEntity").await?;
    let up = match a.text("facingAnchor") {
        "eyes" => eye_height(a.cx, &f).await,
        _ => 0.0,
    };
    Ok(Some([f.pos[0], f.pos[1] + up, f.pos[2]]))
}

async fn msg(a: Args<'_>) -> Parsed<i32> {
    let text = a.message("message").await?;
    let found = a.players("targets").await?;
    for f in &found {
        let line = |key: &str, english: &str, name: &Text| {
            Text::tr(
                &format!("commands.message.display.{key}"),
                english,
                vec![name.clone(), text.clone()],
            )
            .with("color", "gray")
            .with("italic", true)
        };
        let theirs = line("incoming", "%s whispers to you: %s", &a.src.shown);
        a.cx.on(f, move |w, id| w.send(id, chat(&theirs))).await;
        // One's own words are no feedback: the game rule does not hide them.
        let mine = line("outgoing", "You whisper to %s: %s", &f.text);
        a.cx.talk(a.src, mine).await;
    }
    Ok(found.len() as i32)
}

async fn title(a: Args<'_>) -> Parsed<i32> {
    let found = a.players("targets").await?;
    let names: Vec<Text> = found.iter().map(|f| f.text.clone()).collect();
    let what = a.after("<targets>");
    if a.get("title").is_some() {
        let text = a.component("title")?;
        let kind = match what {
            "title" => clientbound::SET_TITLE_TEXT,
            "subtitle" => clientbound::SET_SUBTITLE_TEXT,
            _ => clientbound::SET_ACTION_BAR_TEXT,
        };
        for f in &found {
            let text = fill(a.cx, a.src, text.clone(), Some(&f.name)).await?;
            let packet = crate::text::WriteText::component(Writer::packet(kind), &text);
            a.cx.on(f, move |w, id| w.send(id, packet)).await;
        }
        let shown = if what == "actionbar" {
            "actionbar title"
        } else {
            what
        };
        a.say_of(
            [
                &format!("commands.title.show.{what}.single"),
                &format!("commands.title.show.{what}.multiple"),
            ],
            [
                &format!("Showing new {shown} for %s"),
                &format!("Showing new {shown} for %s players"),
            ],
            &names,
            vec![],
            0,
        )
        .await;
        return Ok(found.len() as i32);
    }
    let times = [a.ticks("fadeIn"), a.ticks("stay"), a.ticks("fadeOut")];
    for f in &found {
        let packet = match what {
            "times" => Writer::packet(clientbound::SET_TITLES_ANIMATION)
                .i32(times[0])
                .i32(times[1])
                .i32(times[2]),
            other => Writer::packet(clientbound::CLEAR_TITLES).bool(other == "reset"),
        };
        a.cx.on(f, move |w, id| w.send(id, packet)).await;
    }
    let (key, english) = match what {
        "times" => ("times", "Changed title display times for %s"),
        "reset" => ("reset", "Reset title options for %s"),
        _ => ("cleared", "Cleared titles for %s"),
    };
    a.say_of(
        [
            &format!("commands.title.{key}.single"),
            &format!("commands.title.{key}.multiple"),
        ],
        [english, &format!("{english} players")],
        &names,
        vec![],
        0,
    )
    .await;
    Ok(found.len() as i32)
}

async fn playsound(a: Args<'_>) -> Parsed<i32> {
    let sound = a.id("sound");
    let category = CATEGORIES.iter().position(|c| a.has(c)).unwrap_or(0) as i32;
    let at = match a.get("pos") {
        Some(_) => a.position("pos")?,
        None => a.src.pos,
    };
    let volume: f32 = a.number("volume").unwrap_or(1.0);
    let pitch: f32 = a.number("pitch").unwrap_or(1.0);
    let least: f32 = a.number("minVolume").unwrap_or(0.0);
    let dimension = a.src.dimension;
    let found = a.players("targets").await?;
    let what = (sound.clone(), category, at, volume, pitch, least, dimension);
    let (names, _) = each(a.cx, found.iter(), what, |w, id, what| {
        let (sound, category, at, mut volume, pitch, least, dimension) = what;
        if w.dimension != dimension {
            return None;
        }
        let p = w.players.get(&id)?;
        // Heard from as far as it is loud; further off only at the least volume.
        let mut from = at;
        let d = [0, 1, 2].map(|i| at[i] - p.pos[i]);
        let far = super::selectors::distance(at, p.pos);
        if far > 16.0 * f64::from(volume.max(1.0)) {
            if least <= 0.0 {
                return None;
            }
            volume = least;
            from = [0, 1, 2].map(|i| p.pos[i] + d[i] / far * 2.0);
        }
        let fixed = |v: f64| (v * 8.0) as i32; // positions are sent in 1/8 blocks
        let seed = w.rng.next_u64() as i64;
        // One of a resource pack goes by its name.
        let packet = Writer::packet(clientbound::SOUND);
        let packet = match levitas_registry::sound_id(&sound) {
            Some(n) => packet.varint(n + 1),
            None => packet.varint(0).string(&sound).bool(false),
        };
        w.send(
            id,
            packet
                .varint(category)
                .i32(fixed(from[0]))
                .i32(fixed(from[1]))
                .i32(fixed(from[2]))
                .f32(volume)
                .f32(pitch)
                .i64(seed),
        );
        Some(1)
    })
    .await;
    if names.is_empty() {
        return Err(fail(
            "commands.playsound.failed",
            "The sound is too far away to be heard",
            vec![],
        ));
    }
    a.say_of(
        [
            "commands.playsound.success.single",
            "commands.playsound.success.multiple",
        ],
        ["Played sound %s to %s", "Played sound %s to %s players"],
        &names,
        vec![sound.into()],
        1,
    )
    .await;
    count(&names)
}

async fn stopsound(a: Args<'_>) -> Parsed<i32> {
    let category = CATEGORIES.iter().position(|c| a.has(c));
    let sound = a.get("sound").map(|_| a.id("sound"));
    let found = a.players("targets").await?;
    let what = (category, sound.clone());
    let (names, _) = each(a.cx, found.iter(), what, |w, id, (category, sound)| {
        let flags = u8::from(category.is_some()) | u8::from(sound.is_some()) << 1;
        let mut packet = Writer::packet(clientbound::STOP_SOUND).u8(flags);
        if let Some(c) = category {
            packet = packet.varint(c as i32);
        }
        if let Some(s) = &sound {
            packet = packet.string(s);
        }
        w.send(id, packet);
        Some(1)
    })
    .await;
    let source = category.map(|c| Text::from(CATEGORIES[c]));
    let (key, english, with) = match (source, sound) {
        (Some(c), Some(s)) => (
            "source.sound",
            "Stopped sound '%s' on source '%s'",
            vec![s.into(), c],
        ),
        (Some(c), None) => ("source.any", "Stopped all '%s' sounds", vec![c]),
        (None, Some(s)) => ("sourceless.sound", "Stopped sound '%s'", vec![s.into()]),
        (None, None) => ("sourceless.any", "Stopped all sounds", vec![]),
    };
    a.say(&format!("commands.stopsound.success.{key}"), english, with)
        .await;
    count(&names)
}

async fn spawnpoint(a: Args<'_>) -> Parsed<i32> {
    let at = match a.get("pos") {
        Some(_) => a.block("pos")?,
        None => super::block_index::cell_of(a.src.pos),
    };
    let (yaw, pitch) = match a.get("rotation") {
        Some(_) => rotation(&a, "rotation")?,
        None => (0.0, 0.0),
    };
    let dimension = a.src.dimension;
    let found = a.players("targets").await?;
    let (names, _) = each(
        a.cx,
        found.iter(),
        (at, dimension, yaw),
        |w, id, (at, dimension, yaw)| {
            let p = w.players.get_mut(&id)?;
            p.respawn = Some(at);
            p.respawn_in = dimension;
            p.respawn_yaw = yaw;
            p.respawn_forced = true;
            Some(1)
        },
    )
    .await;
    a.say_of(
        [
            "commands.spawnpoint.success.single",
            "commands.spawnpoint.success.multiple",
        ],
        [
            "Set spawn point to %s, %s, %s [%s, %s] in %s for %s",
            "Set spawn point to %s, %s, %s [%s, %s] in %s for %s players",
        ],
        &names,
        vec![
            at.x.into(),
            at.y.into(),
            at.z.into(),
            yaw.into(),
            pitch.into(),
            dimension.name().into(),
        ],
        6,
    )
    .await;
    count(&names)
}

async fn enchant(a: Args<'_>) -> Parsed<i32> {
    let name = a.id("enchantment");
    let Some(e) = crate::enchanting::enchantment_id(&name).and_then(definition) else {
        return Err(fail(
            "argument.resource.not_found",
            "Can't find element '%s' of type '%s'",
            vec![name.into(), "minecraft:enchantment".into()],
        ));
    };
    let level = a.int("level", 1) as u32;
    if level > e.max_level {
        return Err(fail(
            "commands.enchant.failed.level",
            "%s is higher than the maximum level of %s supported by that enchantment",
            vec![level.into(), e.max_level.into()],
        ));
    }
    let found = a.targets("targets").await?;
    let single = found.len() == 1;
    let mut names = Vec::new();
    let mut why = None;
    for f in &found {
        let done =
            a.cx.on(f, move |w, id| {
                let there = w.stacks_of_entity(id, "weapon.mainhand");
                let Some((_, mut stack)) = there.into_iter().next() else {
                    return Some("entity");
                };
                if stack.is_empty() {
                    return Some("itemless");
                }
                let clashes = |other| other != e.id && !e.compatible(other);
                if !e.supports(stack.item) || stack.enchants.iter().any(|(o, _)| clashes(o)) {
                    return Some("incompatible");
                }
                stack.enchants.set(e.id, level);
                w.put_into_entity(id, "weapon.mainhand", stack);
                None
            })
            .await;
        match done {
            Some(None) => names.push(f.text.clone()),
            Some(Some(reason)) => why = Some((reason, f.text.clone())),
            None => {}
        }
    }
    if names.is_empty() {
        return Err(match why.filter(|_| single) {
            Some(("itemless", who)) => fail(
                "commands.enchant.failed.itemless",
                "%s is not holding any item",
                vec![who],
            ),
            Some(("incompatible", who)) => fail(
                "commands.enchant.failed.incompatible",
                "%s cannot support that enchantment",
                vec![who],
            ),
            Some((_, who)) => fail(
                "commands.enchant.failed.entity",
                "%s is not a valid entity for this command",
                vec![who],
            ),
            None => fail(
                "commands.enchant.failed",
                "Nothing changed. Targets either have no item in their hands or the enchantment \
                 could not be applied",
                vec![],
            ),
        });
    }
    let shown = Text::tr(
        &format!("enchantment.{}", name.replace(':', ".")),
        &super::entity_data::title(&name),
        vec![],
    );
    a.say_of(
        [
            "commands.enchant.success.single",
            "commands.enchant.success.multiple",
        ],
        [
            "Applied enchantment %s to %s's item",
            "Applied enchantment %s to %s entities",
        ],
        &names,
        vec![shown],
        1,
    )
    .await;
    count(&names)
}

async fn ride(a: Args<'_>) -> Parsed<i32> {
    let who = a.target("target").await?;
    let on = a.cx.on(&who, |w, id| {
        let v = w.vehicle_of(id)?;
        w.found(v).map(|f| f.text)
    });
    let on = on.await.flatten();
    if a.has("dismount") {
        let Some(vehicle) = on else {
            return Err(fail(
                "commands.ride.not_riding",
                "%s is not riding any vehicle",
                vec![who.text],
            ));
        };
        a.cx.on(&who, |w, id| {
            w.get_off(id);
            w.take_out_of_vehicle(id);
        })
        .await;
        a.say(
            "commands.ride.dismount.success",
            "%s stopped riding %s",
            vec![who.text, vehicle],
        )
        .await;
        return Ok(1);
    }
    let vehicle = a.target("vehicle").await?;
    if vehicle.player {
        return Err(fail(
            "commands.ride.mount.failure.cant_ride_players",
            "Players can't be ridden",
            vec![],
        ));
    }
    if let Some(on) = on {
        return Err(fail(
            "commands.ride.already_riding",
            "%s is already riding %s",
            vec![who.text, on],
        ));
    }
    if vehicle.id == who.id {
        return Err(fail(
            "commands.ride.mount.failure.loop",
            "Can't mount entity on itself or any of its passengers",
            vec![],
        ));
    }
    if vehicle.dimension != who.dimension {
        return Err(fail(
            "commands.ride.mount.failure.wrong_dimension",
            "Can't mount entity in different dimension",
            vec![],
        ));
    }
    let on = vehicle.id;
    let done = a.cx.on(&who, move |w, id| w.seat(id, on)).await;
    if done != Some(true) {
        return Err(fail(
            "commands.ride.mount.failure.generic",
            "%s couldn't start riding %s",
            vec![who.text, vehicle.text],
        ));
    }
    a.say(
        "commands.ride.mount.success",
        "%s started riding %s",
        vec![who.text, vehicle.text],
    )
    .await;
    Ok(1)
}

async fn rotate(a: Args<'_>) -> Parsed<i32> {
    let who = a.target("target").await?;
    let look = match a.get("rotation") {
        Some(_) => rotation(&a, "rotation")?,
        None => {
            let at = facing(&a).await?.unwrap_or(who.pos);
            let up = eye_height(a.cx, &who).await;
            super::orders::look([who.pos[0], who.pos[1] + up, who.pos[2]], at)
        }
    };
    a.cx.on(&who, move |w, id| w.turn(id, look)).await;
    a.say("commands.rotate.success", "Rotated %s", vec![who.text])
        .await;
    Ok(1)
}

async fn spectate(a: Args<'_>) -> Parsed<i32> {
    let who = a.players("player").await?.swap_remove(0);
    let spectating =
        a.cx.on(&who, |w, id| w.players[&id].mode == SPECTATOR)
            .await;
    if spectating != Some(true) {
        return Err(fail(
            "commands.spectate.not_spectator",
            "%s is not in spectator mode",
            vec![who.text],
        ));
    }
    if a.get("target").is_none() {
        a.cx.on(&who, |w, id| w.look_through(id, None)).await;
        a.say(
            "commands.spectate.success.stopped",
            "No longer spectating an entity",
            vec![],
        )
        .await;
        return Ok(1);
    }
    let target = a.target("target").await?;
    if target.id == who.id {
        return Err(fail(
            "commands.spectate.self",
            "Cannot spectate yourself",
            vec![],
        ));
    }
    let (to, pos) = (target.dimension, target.pos);
    if to != who.dimension {
        a.cx.on(&who, move |w, id| w.teleport_by_command(id, to, pos, None))
            .await;
    }
    let it = target.id;
    let done =
        a.cx.on(&who, move |w, id| w.look_through(id, Some(it)))
            .await;
    if done != Some(true) {
        return Err(fail(
            "commands.spectate.cannot_spectate",
            "%s cannot be spectated",
            vec![target.text],
        ));
    }
    a.say(
        "commands.spectate.success.started",
        "Now spectating %s",
        vec![target.text],
    )
    .await;
    Ok(1)
}

async fn damage(a: Args<'_>) -> Parsed<i32> {
    let who = a.target("target").await?;
    let amount: f32 = a.number("amount").unwrap_or(0.0);
    let kind = match a.get("damageType") {
        Some(_) => a.id("damageType"),
        None => "minecraft:generic".to_owned(),
    };
    let by = match a.get("entity") {
        Some(_) => Some(a.target("entity").await?),
        None => None,
    };
    let cause = match a.get("cause") {
        Some(_) => Some(a.target("cause").await?),
        None => by,
    };
    let at = match a.get("location") {
        Some(_) => Some(a.position("location")?),
        None => cause.as_ref().map(|c| c.pos),
    };
    let cause = cause.map(|c| c.id);
    let hurt =
        a.cx.on(&who, move |w, id| {
            w.damage_by_command(id, amount, &kind, cause, at)
        })
        .await;
    if hurt != Some(true) {
        return Err(fail(
            "commands.damage.invulnerable",
            "Target is invulnerable to the given damage type",
            vec![],
        ));
    }
    a.say(
        "commands.damage.success",
        "Applied %s damage to %s",
        vec![amount.into(), who.text],
    )
    .await;
    Ok(1)
}

async fn swing_arm(a: Args<'_>) -> Parsed<i32> {
    let hand = i32::from(a.has("offhand"));
    let animation = match a.text("animation") {
        "none" => 0,
        "stab" => 2,
        _ => 1,
    };
    // Six ticks, as a swing without anything special takes.
    let ticks = match a.get("duration") {
        Some(_) => a.ticks("duration"),
        None => 6,
    };
    let found = a.targets("targets").await?;
    let (names, _) = each(
        a.cx,
        found.iter(),
        (hand, animation, ticks),
        |w, id, (hand, animation, ticks)| {
            if !w.players.contains_key(&id) && !w.mobs.contains_key(&id) {
                return None;
            }
            w.broadcast(
                Writer::packet(clientbound::SWING_ANIMATION)
                    .varint(id)
                    .varint(hand)
                    .varint(animation)
                    .varint(ticks),
                None,
            );
            Some(1)
        },
    )
    .await;
    if names.is_empty() {
        return Err(fail(
            "commands.swing.failed.notliving",
            "None of the entities can swing an arm",
            vec![],
        ));
    }
    a.say_of(
        [
            "commands.swing.success.single",
            "commands.swing.success.multiple",
        ],
        ["Made %s swing an arm", "Made %s entities swing an arm"],
        &names,
        vec![],
        0,
    )
    .await;
    count(&names)
}

/// What a try to find a place for `/spreadplayers` came to.
enum Spot {
    At([f64; 3]),
    TooNear,
    Unsafe,
    /// The chunk is not there yet.
    NotLoaded,
}

/// `/spreadplayers`: random places on the ground in a square, none nearer to another than
/// asked for. They are picked one after another; when no more fit, all are picked anew.
async fn spread(a: Args<'_>) -> Parsed<i32> {
    let center = a.flat("center")?;
    let apart = a.number::<f64>("spreadDistance").unwrap_or(0.0).max(0.0);
    let range = a.number::<f64>("maxRange").unwrap_or(1.0).max(1.0);
    let by_team = a.flag("respectTeams");
    let to = a.src.dimension;
    let low = to.min_y();
    let under = a.int("maxHeight", to.top_y());
    if under < low {
        return Err(fail(
            "commands.spreadplayers.failed.invalid.height",
            "Invalid maxHeight %s; expected higher than world minimum %s",
            vec![under.into(), low.into()],
        ));
    }
    let found = a.targets("targets").await?;
    // Those on one team share a place, and so do all without one.
    let mut groups: Vec<(Option<String>, Vec<Found>)> = Vec::new();
    if by_team {
        for f in found {
            let holder = f.holder();
            let team =
                a.cx.here(move |w| w.board.lock().team(&holder).map(|t| t.0.to_owned()))
                    .await;
            match groups.iter_mut().find(|g| g.0 == team) {
                Some(g) => g.1.push(f),
                None => groups.push((team, vec![f])),
            }
        }
    } else {
        groups.extend(found.into_iter().map(|f| (None, vec![f])));
    }
    let what = if by_team { "teams" } else { "entities" };
    let n = groups.len();
    let mut spots: Vec<[f64; 3]> = Vec::new();
    let (mut tries, mut waits, mut here) = (0, 0, 0);
    let mut wait_for = None;
    while spots.len() < n {
        tries += 1;
        if tries > SPREADS || waits > SPREAD_WAIT {
            return Err(fail(
                &format!("commands.spreadplayers.failed.{what}"),
                if by_team {
                    "Could not spread %s teams around %s, %s (too many entities for space - \
                     try using spread of at most %s)"
                } else {
                    "Could not spread %s entities around %s, %s (too many entities for space - \
                     try using spread of at most %s)"
                },
                vec![
                    n.into(),
                    format!("{:.2}", center[0]).into(),
                    format!("{:.2}", center[1]).into(),
                    format!("{:.2}", range * 2.0 / (n as f64).sqrt().max(1.0)).into(),
                ],
            ));
        }
        here += 1;
        if here > 200 {
            // The ones before stand in the way.
            spots.clear();
            here = 0;
        }
        let (taken, again) = (spots.clone(), wait_for.take());
        let spot = a.cx.at(to, move |w| {
            let at = again.unwrap_or_else(|| {
                [0, 1].map(|i: usize| {
                    let off = w.rng.f64() * 2.0 - 1.0;
                    (center[i] + off * range).floor() + 0.5
                })
            });
            (at, w.spread_spot(at, under, apart, &taken))
        });
        match spot.await? {
            (_, Spot::At(pos)) => {
                spots.push(pos);
                here = 0;
            }
            (at, Spot::NotLoaded) => {
                wait_for = Some(at);
                tries -= 1;
                here -= 1;
                waits += 1;
                a.cx.tick().await;
            }
            (_, Spot::TooNear | Spot::Unsafe) => {}
        }
    }
    for ((_, group), &pos) in groups.iter().zip(&spots) {
        for f in group {
            a.cx.on(f, move |w, id| w.teleport_by_command(id, to, pos, None))
                .await;
        }
    }
    let nearest = |i: usize| {
        let others = spots.iter().enumerate().filter(|o| o.0 != i);
        others
            .map(|(_, o)| (o[0] - spots[i][0]).hypot(o[2] - spots[i][2]))
            .fold(f64::INFINITY, f64::min)
    };
    let mean = if n > 1 {
        (0..n).map(nearest).sum::<f64>() / n as f64
    } else {
        0.0
    };
    a.say(
        &format!("commands.spreadplayers.success.{what}"),
        if by_team {
            "Spread %s teams around %s, %s with an average distance of %s blocks apart"
        } else {
            "Spread %s entities around %s, %s with an average distance of %s blocks apart"
        },
        vec![
            n.into(),
            format!("{:.2}", center[0]).into(),
            format!("{:.2}", center[1]).into(),
            format!("{mean:.2}").into(),
        ],
    )
    .await;
    Ok(n as i32)
}

impl World {
    fn spread_spot(&mut self, at: [f64; 2], under: i32, apart: f64, taken: &[[f64; 3]]) -> Spot {
        let near = |t: &[f64; 3]| (t[0] - at[0]).hypot(t[2] - at[1]) < apart;
        if taken.iter().any(near) {
            return Spot::TooNear;
        }
        let (x, z) = (at[0].floor() as i32, at[1].floor() as i32);
        if at.iter().any(|v| v.abs() > FURTHEST) {
            return Spot::Unsafe;
        }
        if !self.ensure_chunk(x.div_euclid(16), z.div_euclid(16)) {
            return Spot::NotLoaded;
        }
        let (low, top) = (self.dimension.min_y(), self.dimension.top_y());
        let air = |y: i32| {
            y > top
                || self
                    .loaded_block(BlockPos::new(x, y, z))
                    .is_some_and(is_air)
        };
        let high = under.min(top);
        let ground = (low..=high)
            .rev()
            .find(|&y| !air(y) && air(y + 1) && air(y + 2));
        let Some(y) = ground else {
            return Spot::Unsafe;
        };
        let state = self.loaded_block(BlockPos::new(x, y, z)).unwrap_or(0);
        if y >= under || !block_has_tag(state, "minecraft:entities_can_teleport_to") {
            return Spot::Unsafe;
        }
        Spot::At([at[0], f64::from(y + 1), at[1]])
    }
}

async fn transfer(a: Args<'_>) -> Parsed<i32> {
    let host = a.string("hostname");
    let port = a.int("port", 25565);
    let found = a.players("players").await?;
    let (names, _) = each(a.cx, found.iter(), (host.clone(), port), |w, id, (h, p)| {
        w.send(
            id,
            Writer::packet(clientbound::TRANSFER).string(&h).varint(p),
        );
        Some(1)
    })
    .await;
    a.say_of(
        [
            "commands.transfer.success.single",
            "commands.transfer.success.multiple",
        ],
        [
            "Transferring %s to %s:%s",
            "Transferring %s players to %s:%s",
        ],
        &names,
        vec![host.into(), port.into()],
        0,
    )
    .await;
    count(&names)
}

/// `/advancement`: grants or takes back whole advancements. Single criteria and the
/// branches of the tree (`from`, `through`, `until`) are not done here.
pub(super) async fn advancement(a: Args<'_>) -> Parsed<i32> {
    let grant = a.has("grant");
    let mut only = None;
    if a.get("advancement").is_some() {
        let id = a.id("advancement");
        if super::advancements::tree().index(&id).is_none() {
            return Err(fail(
                "advancement.advancementNotFound",
                "Unknown advancement: %s",
                vec![id.into()],
            ));
        }
        if a.get("criterion").is_some() || !a.has("only") {
            return Err(fail(
                "commands.levitas.not_yet",
                "Only whole advancements can be given or taken so far",
                vec![],
            ));
        }
        only = Some(id);
    }
    let found = a.players("targets").await?;
    let what = (grant, only.clone());
    let (names, n) = each(a.cx, found.iter(), what, |w, id, (grant, only)| {
        let n = w.advancement_by_command(id, grant, only.as_deref());
        (n > 0).then_some(n as i64)
    })
    .await;
    let verb = if grant { "grant" } else { "revoke" };
    if names.is_empty() {
        return Err(fail(
            &format!("commands.levitas.advancement.{verb}.failed"),
            "Nothing changed. There was no progress to grant or revoke",
            vec![],
        ));
    }
    let (did, to) = if grant {
        ("Granted", "to")
    } else {
        ("Revoked", "from")
    };
    let (key, english, with): (_, _, Vec<Text>) = match only {
        Some(id) => (
            "one",
            format!("{did} the advancement %s {to} %s"),
            vec![id.into()],
        ),
        None => (
            "many",
            format!("{did} %s advancements {to} %s"),
            vec![n.into()],
        ),
    };
    a.say_of(
        [
            &format!("commands.advancement.{verb}.{key}.to.one.success"),
            &format!("commands.advancement.{verb}.{key}.to.many.success"),
        ],
        [&english, &format!("{english} players")],
        &names,
        with,
        1,
    )
    .await;
    Ok(n as i32)
}
