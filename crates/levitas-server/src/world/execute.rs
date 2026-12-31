//! Running a line to its end: `/execute`, functions and `/return`, following the
//! Minecraft Wiki (Commands/execute, Commands/function, Commands/return).
//!
//! `/execute` goes from one subcommand to the next, each of them for every branch before
//! the next is looked at. What is then to be run lies on a stack of [`Work`], and so do
//! the functions that are under way, so that nothing calls itself however deep functions
//! go. Only a condition that is a function has a stack of its own; how deep those may go
//! is limited.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use levitas_nbt::{Compound, Tag};

use super::command_data::Holder;
use super::command_runs::Cx;
use super::commands::{carry_out, fail, Args};
use super::dimension::Dimension;
use super::functions::{Body, Step};
use super::grammar::{Command, Part, TREE};
use super::orders::Source;
use super::selectors::Found;
use super::*;
use crate::data_paths::Path;
use crate::snbt::{Cursor, Fail, Parsed};
use crate::text::Text;

/// How deep conditions that are functions may go.
const MAX_DEPTH: i64 = 32;
/// Functions and commands that may wait at once.
const MAX_WAITING: usize = 100_000;
/// The most blocks `if blocks` compares.
const MAX_COMPARED: i64 = 32_768;

/// Whether something worked, and its result.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Outcome {
    pub success: bool,
    pub result: i32,
}

impl Outcome {
    const FAILED: Outcome = Outcome {
        success: false,
        result: 0,
    };
}

/// Where `/execute store` puts an outcome.
#[derive(Clone)]
struct Store {
    /// The result, or else whether it worked.
    result: bool,
    place: Place,
}

#[derive(Clone)]
enum Place {
    Scores(Vec<String>, String),
    Data {
        holder: Holder,
        path: Path,
        kind: &'static str,
        scale: f64,
    },
    Bar {
        id: String,
        max: bool,
    },
}

/// Someone the rest of a command is run for.
#[derive(Clone)]
struct Branch {
    src: Source,
    stores: Vec<Store>,
}

enum Work {
    /// The last part of a line, for one branch.
    Do {
        branch: Branch,
        line: Arc<Command>,
        part: usize,
        returning: bool,
    },
    /// The rest of a function.
    Frame {
        body: Arc<Vec<Arc<Command>>>,
        next: usize,
        src: Source,
    },
    /// Waits for the functions above it, and adds up what they return.
    Group {
        name: String,
        found: Option<Outcome>,
        branch: Branch,
        /// Whether the first result ends the function this was called from too.
        returning: bool,
    },
}

/// Runs a line someone typed.
pub(super) async fn run(cx: &Cx, src: Source, line: Arc<Command>) {
    let mut stack = Vec::new();
    let mut last = String::new();
    begin(cx, src, line, &mut stack, &mut last).await;
    drive(cx, stack, last).await;
}

/// Runs functions from outside any command, as the ticks and `/schedule` do.
pub(super) async fn run_functions(cx: &Cx, src: Source, name: String) -> Option<Outcome> {
    let mut stack = Vec::new();
    let branch = Branch {
        src,
        stores: Vec::new(),
    };
    call(cx, branch, &name, Compound::new(), false, &mut stack)
        .await
        .ok()?;
    drive(cx, stack, String::new()).await
}

/// Works the stack off. Returns what the last function returned, if any did.
async fn drive(cx: &Cx, mut stack: Vec<Work>, mut last: String) -> Option<Outcome> {
    let mut outcome = None;
    while let Some(work) = stack.pop() {
        if stack.len() > MAX_WAITING || cx.is_spent() {
            tracing::warn!("a command was stopped: it ran too many others");
            return outcome;
        }
        match work {
            Work::Frame { body, next, src } => {
                let Some(line) = body.get(next).cloned() else {
                    continue; // it returned nothing
                };
                stack.push(Work::Frame {
                    body,
                    next: next + 1,
                    src: src.clone(),
                });
                begin(cx, src, line, &mut stack, &mut last).await;
            }
            Work::Do {
                branch,
                line,
                part,
                returning,
            } => {
                cx.spend();
                let done = finish(cx, &branch, &line, part, returning, &mut stack).await;
                let made = match done {
                    Ok(Some(made)) => made,
                    Ok(None) => continue, // functions have to run first
                    Err(e) => {
                        // Many branches mostly fail for the same reason.
                        let text = e.text.plain();
                        if text != last {
                            cx.complain(&branch.src, &line.line, e).await;
                            last = text;
                        }
                        Outcome::FAILED
                    }
                };
                keep(cx, &branch, made).await;
                if returning {
                    outcome = Some(made);
                    give_back(&mut stack, made);
                }
            }
            Work::Group {
                name,
                found,
                branch,
                returning,
            } => {
                if let Some(made) = found {
                    outcome = Some(made);
                    keep(cx, &branch, made).await;
                    if !returning {
                        let text = match made.success {
                            true => Text::tr(
                                "commands.function.result",
                                "Function %s returned %s",
                                vec![name.into(), made.result.into()],
                            ),
                            false => Text::tr(
                                "commands.function.result",
                                "Function %s returned %s",
                                vec![name.into(), 0.into()],
                            ),
                        };
                        cx.say(&branch.src, text).await;
                    }
                }
                if returning {
                    let made = found.unwrap_or(Outcome::FAILED);
                    outcome = Some(made);
                    give_back(&mut stack, made);
                }
            }
        }
    }
    outcome
}

/// Ends the function under way with this outcome.
fn give_back(stack: &mut Vec<Work>, made: Outcome) {
    // What is above the function belongs to it.
    while let Some(work) = stack.pop() {
        if matches!(work, Work::Frame { .. }) {
            break;
        }
    }
    let Some(at) = stack.iter().rposition(|w| matches!(w, Work::Group { .. })) else {
        return;
    };
    if let Work::Group {
        found, returning, ..
    } = &mut stack[at]
    {
        *found = Some(match *found {
            Some(before) => Outcome {
                success: before.success || made.success,
                result: before.result.wrapping_add(made.result),
            },
            None => made,
        });
        if *returning {
            stack.truncate(at + 1); // the other functions are not run any more
        }
    }
}

/// Goes through the parts of `/execute`, and puts what comes after them on the stack.
async fn begin(cx: &Cx, src: Source, line: Arc<Command>, stack: &mut Vec<Work>, last: &mut String) {
    let mut branches = vec![Branch {
        src,
        stores: Vec::new(),
    }];
    let mut returning = false;
    let end = line.parts.len().saturating_sub(1);
    for (i, part) in line.parts.iter().enumerate() {
        match part.path.as_str() {
            "return run" => {
                returning = true;
                continue;
            }
            "execute run" => continue,
            _ => {}
        }
        if i == end {
            break;
        }
        if !cx.spend() {
            return;
        }
        let mut next = Vec::new();
        for branch in branches {
            let src = branch.src.clone();
            match step(cx, branch, part).await {
                Ok(some) => next.extend(some),
                Err(e) => {
                    let text = e.text.plain();
                    if text != *last {
                        cx.complain(&src, &line.line, e).await;
                        *last = text;
                    }
                }
            }
            if next.len() > cx.budget.forks {
                let e = fail(
                    "command.forkLimit",
                    "Maximum number of contexts (%s) reached",
                    vec![cx.budget.forks.into()],
                );
                cx.complain(&src, &line.line, e).await;
                return;
            }
        }
        branches = next;
    }
    if branches.is_empty() && returning {
        // Nobody is left to run it for, which returns nothing.
        return;
    }
    for branch in branches.into_iter().rev() {
        stack.push(Work::Do {
            branch,
            line: line.clone(),
            part: end,
            returning,
        });
    }
}

/// Runs the last part of a line. `None` if functions were put on the stack for it.
async fn finish(
    cx: &Cx,
    branch: &Branch,
    line: &Command,
    part: usize,
    returning: bool,
    stack: &mut Vec<Work>,
) -> Parsed<Option<Outcome>> {
    let Some(part) = line.parts.get(part) else {
        return Ok(None);
    };
    let a = Args {
        cx,
        src: &branch.src,
        part,
    };
    let worked = |result| {
        Ok(Some(Outcome {
            success: true,
            result,
        }))
    };
    if part.path.starts_with("execute ") {
        let wanted = a.has("if");
        let count = condition(&a).await?;
        if (count > 0) != wanted {
            return Err(match (wanted, count) {
                (false, n) if counts(part) => fail(
                    "commands.execute.conditional.fail_count",
                    "Test failed, count: %s",
                    vec![n.into()],
                ),
                _ => fail("commands.execute.conditional.fail", "Test failed", vec![]),
            });
        }
        if wanted && counts(part) {
            a.answer(
                "commands.execute.conditional.pass_count",
                "Test passed, count: %s",
                vec![count.into()],
            )
            .await;
            return worked(count);
        }
        a.answer("commands.execute.conditional.pass", "Test passed", vec![])
            .await;
        return worked(1);
    }
    match part.path.as_str() {
        "return fail" => {
            end_function(cx, branch, stack, Outcome::FAILED, returning).await;
            Ok(None)
        }
        "return <value>" => {
            let made = Outcome {
                success: true,
                result: a.int("value", 0),
            };
            end_function(cx, branch, stack, made, returning).await;
            Ok(None)
        }
        path if path.starts_with("function ") => {
            let name = a.text("name").to_owned();
            let with = if a.has("with") {
                let kind = a.after("with");
                let holder = Holder::of(&a, kind, "source").await?;
                let nbt = Tag::Compound(holder.read(cx).await?);
                let found = match a.nbt_path("path")? {
                    Some(path) => path.single(&nbt)?,
                    None => nbt,
                };
                match found {
                    Tag::Compound(c) => c,
                    other => {
                        return Err(fail(
                            "commands.function.error.argument_not_compound",
                            "Invalid argument type: %s, expected Compound",
                            vec![crate::snbt::write(&other).into()],
                        ))
                    }
                }
            } else if a.get("arguments").is_some() {
                a.compound("arguments")?
            } else {
                Compound::new()
            };
            call(cx, branch.clone(), &name, with, returning, stack).await?;
            Ok(None)
        }
        _ => worked(carry_out(a).await?),
    }
}

/// `/return`: ends the function it is in, or the rest of what someone typed.
async fn end_function(
    cx: &Cx,
    branch: &Branch,
    stack: &mut Vec<Work>,
    made: Outcome,
    _returning: bool,
) {
    keep(cx, branch, made).await;
    give_back(stack, made);
}

/// Puts a function, or those of a tag, on the stack.
async fn call(
    cx: &Cx,
    branch: Branch,
    name: &str,
    with: Compound,
    returning: bool,
    stack: &mut Vec<Work>,
) -> Parsed<()> {
    let (is_tag, id) = match name.strip_prefix('#') {
        Some(tag) => (true, super::selectors::full_name(tag)),
        None => (false, super::selectors::full_name(name)),
    };
    let wanted = id.clone();
    let bodies: Vec<(String, Arc<Body>)> =
        cx.here(move |w| w.functions.bodies(&wanted, is_tag)).await;
    if bodies.is_empty() {
        return Err(if is_tag {
            fail(
                "arguments.function.tag.unknown",
                "Unknown function tag '%s'",
                vec![id.into()],
            )
        } else {
            fail(
                "arguments.function.unknown",
                "Unknown function '%s'",
                vec![id.into()],
            )
        });
    }
    let mut frames = Vec::new();
    for (name, body) in &bodies {
        frames.push(written_out(name, body, &with)?);
    }
    if !returning && !branch.src.silent {
        let text = match &bodies[..] {
            [(name, _)] => Text::tr(
                "commands.function.scheduled.single",
                "Running function %s",
                vec![name.as_str().into()],
            ),
            many => Text::tr(
                "commands.function.scheduled.multiple",
                "Running functions %s",
                vec![Text::list(
                    many.iter().map(|(n, _)| n.as_str().into()).collect(),
                )],
            ),
        };
        cx.say(&branch.src, text).await;
    }
    let mut src = branch.src.clone();
    src.silent = true;
    src.level = crate::config::get().function_permission_level;
    stack.push(Work::Group {
        name: name.to_owned(),
        found: None,
        branch,
        returning,
    });
    for body in frames.into_iter().rev() {
        stack.push(Work::Frame {
            body,
            next: 0,
            src: src.clone(),
        });
    }
    Ok(())
}

/// The commands of a function, with what was given put into its macro lines.
fn written_out(name: &str, body: &Body, with: &Compound) -> Parsed<Arc<Vec<Arc<Command>>>> {
    if let Some(plain) = &body.plain {
        return Ok(plain.clone());
    }
    let mut out = Vec::with_capacity(body.steps.len());
    let mut written: HashMap<&str, String> = HashMap::new();
    for step in &body.steps {
        let pieces = match step {
            Step::Ready(command) => {
                out.push(command.clone());
                continue;
            }
            Step::Macro(pieces) => pieces,
        };
        let mut line = String::new();
        for (text, key) in pieces {
            line.push_str(text);
            let Some(key) = key else { continue };
            if !written.contains_key(key.as_str()) {
                let Some(value) = with.get(key) else {
                    return Err(fail(
                        "commands.function.error.missing_argument",
                        "Missing argument %2$s to function %1$s",
                        vec![name.into(), key.as_str().into()],
                    ));
                };
                let value = match value {
                    Tag::String(s) => s.clone(),
                    // Numbers go in without their suffixes.
                    other => match crate::snbt::number_parts(other) {
                        Some((digits, _)) => digits,
                        None => crate::snbt::write(other),
                    },
                };
                written.insert(key, value);
            }
            line.push_str(&written[key.as_str()]);
        }
        let level = crate::config::get().function_permission_level;
        match TREE.parse(&line, level) {
            Ok(command) => out.push(Arc::new(command)),
            Err(e) => {
                return Err(fail(
                    "commands.function.error.parse",
                    "While instantiating macro %s: Command '%s' caused error: %s",
                    vec![name.into(), line.into(), e.text],
                ))
            }
        }
    }
    Ok(Arc::new(out))
}

/// Puts an outcome where `/execute store` said.
async fn keep(cx: &Cx, branch: &Branch, made: Outcome) {
    for store in &branch.stores {
        let v = match store.result {
            true => made.result,
            false => i32::from(made.success),
        };
        match &store.place {
            Place::Scores(holders, objective) => {
                let (holders, objective) = (holders.clone(), objective.clone());
                cx.here(move |w| {
                    w.board.with(|b| {
                        for h in &holders {
                            b.set_score(h, &objective, v);
                        }
                    });
                })
                .await;
            }
            Place::Data {
                holder,
                path,
                kind,
                scale,
            } => {
                let v = f64::from(v) * scale;
                let tag = match *kind {
                    "byte" => Tag::Byte(v as i32 as i8),
                    "short" => Tag::Short(v as i32 as i16),
                    "int" => Tag::Int(v as i32),
                    "long" => Tag::Long(v as i64),
                    "float" => Tag::Float(v as f32),
                    _ => Tag::Double(v),
                };
                if let Ok(nbt) = holder.read(cx).await {
                    let mut nbt = Tag::Compound(nbt);
                    if path.set(&mut nbt, &tag).is_ok() {
                        if let Tag::Compound(nbt) = nbt {
                            let _ = holder.write(cx, nbt).await;
                        }
                    }
                }
            }
            Place::Bar { id, max } => {
                let (id, max) = (id.clone(), *max);
                cx.here(move |w| {
                    w.board.with(|b| {
                        b.change_bar(&id, |bar| match max {
                            true => bar.max = v.max(1),
                            false => bar.value = v.max(0),
                        });
                    });
                })
                .await;
            }
        }
    }
}

/// Whether a condition is about how many there are.
fn counts(part: &Part) -> bool {
    let words: Vec<&str> = part.path.split(' ').collect();
    matches!(
        words.get(2),
        Some(&("entity" | "data" | "blocks" | "items" | "slots"))
    )
}

fn blocks_motion(state: u16) -> bool {
    block_has_tag(state, "minecraft:blocks_motion")
}

fn moved_to(src: &mut Source, f: &Found) {
    src.dimension = f.dimension;
    src.pos = f.pos;
    (src.yaw, src.pitch) = (f.yaw, f.pitch);
}

fn turned_into(src: &Source, f: &Found) -> Source {
    Source {
        name: f.name.clone(),
        shown: f.text.clone(),
        who: Some((f.id, f.dimension)),
        uuid: f.uuid,
        player: f.player,
        ..src.clone()
    }
}

/// One subcommand of `/execute`, for one branch: gives those it goes on with.
async fn step(cx: &Cx, mut branch: Branch, part: &Part) -> Parsed<Vec<Branch>> {
    let src = branch.src.clone();
    let a = Args {
        cx,
        src: &src,
        part,
    };
    let words: Vec<&str> = part.path.split(' ').collect();
    let many = |found: Vec<Found>, change: &dyn Fn(&mut Source, &Found)| {
        found
            .iter()
            .map(|f| {
                let mut b = branch.clone();
                change(&mut b.src, f);
                b
            })
            .collect::<Vec<_>>()
    };
    let select = |name: &'static str| async move {
        let selector = a.selector(name)?;
        cx.select(a.src, &selector).await
    };
    match words[1] {
        "as" => {
            return Ok(many(select("targets").await?, &|s, f| {
                *s = turned_into(s, f)
            }));
        }
        "at" => return Ok(many(select("targets").await?, &moved_to)),
        "on" => {
            let relation = words[2].to_owned();
            let Some((id, dimension)) = src.who else {
                return Ok(Vec::new());
            };
            let found = cx.at(dimension, move |w| w.related(id, &relation)).await?;
            return Ok(many(found, &|s, f| *s = turned_into(s, f)));
        }
        "summon" => {
            let kind = a.id("entity");
            let (dimension, pos) = (src.dimension, src.pos);
            let made = cx
                .at(dimension, move |w| w.summon_entity(&kind, pos, None))
                .await??;
            return Ok(many(vec![made], &|s, f| *s = turned_into(s, f)));
        }
        "align" => {
            for axis in a.text("axes").chars() {
                let i = "xyz".find(axis).unwrap_or(0);
                branch.src.pos[i] = branch.src.pos[i].floor();
            }
        }
        "anchored" => branch.src.eyes = eyes_of(cx, &src, a.text("anchor")).await,
        "facing" if words[2] == "entity" => {
            let eyes = a.text("anchor") == "eyes";
            let found = select("targets").await?;
            let mut out = Vec::new();
            for f in found {
                let up = if eyes { eye_height(cx, &f).await } else { 0.0 };
                let mut b = branch.clone();
                let at = [f.pos[0], f.pos[1] + up, f.pos[2]];
                (b.src.yaw, b.src.pitch) = src.look_at(at);
                out.push(b);
            }
            return Ok(out);
        }
        "facing" => {
            (branch.src.yaw, branch.src.pitch) = src.look_at(a.position("pos")?);
        }
        "in" => {
            let to = Dimension::from_name(&a.id("dimension")).unwrap_or(src.dimension);
            let scale = src.dimension.scale() / to.scale();
            branch.src.dimension = to;
            branch.src.pos[0] *= scale;
            branch.src.pos[2] *= scale;
        }
        "positioned" if words[2] == "as" => {
            return Ok(many(select("targets").await?, &|s, f| s.pos = f.pos));
        }
        "positioned" if words[2] == "over" => {
            let map = a.text("heightmap").to_owned();
            let cell = super::block_index::cell_of(src.pos);
            let top = cx
                .at(src.dimension, move |w| w.height_over(cell.x, cell.z, &map))
                .await?;
            let Some(top) = top else {
                return Err(not_loaded());
            };
            branch.src.pos[1] = f64::from(top);
        }
        "positioned" => {
            branch.src.pos = a.position("pos")?;
            branch.src.eyes = 0.0;
        }
        "rotated" if words[2] == "as" => {
            return Ok(many(select("targets").await?, &|s, f| {
                (s.yaw, s.pitch) = (f.yaw, f.pitch);
            }));
        }
        "rotated" => (branch.src.yaw, branch.src.pitch) = rotation(&a, "rot")?,
        "store" => {
            let result = words[2] == "result";
            let place = match words[3] {
                "score" => {
                    let holders = a.holders("targets").await?;
                    let objective = super::command_board::objective(&a, "objective", true).await?;
                    Place::Scores(holders.into_iter().map(|h| h.0).collect(), objective)
                }
                "bossbar" => {
                    let id = super::command_board::bar(&a, "id").await?;
                    let max = a.last() == "max";
                    Place::Bar { id, max }
                }
                kind => Place::Data {
                    holder: {
                        let holder = Holder::of(&a, kind, "target").await?;
                        if kind == "block" {
                            holder.read(cx).await?; // it has to be there
                        }
                        holder
                    },
                    path: a.nbt_path("path")?.expect("an argument"),
                    kind: ["byte", "short", "int", "long", "float", "double"]
                        .into_iter()
                        .find(|k| a.has(k))
                        .unwrap_or("int"),
                    scale: a.number("scale").unwrap_or(1.0),
                },
            };
            branch.stores.push(Store { result, place });
        }
        "if" | "unless" => {
            let holds = condition(&a).await? > 0;
            if holds != (words[1] == "if") {
                return Ok(Vec::new());
            }
        }
        _ => {}
    }
    Ok(vec![branch])
}

pub(super) fn not_loaded() -> Fail {
    fail(
        "argument.pos.unloaded",
        "That position is not loaded",
        vec![],
    )
}

/// How high the eyes of whoever runs this are, or 0 if it is to look from the feet.
pub(super) async fn eyes_of(cx: &Cx, src: &Source, anchor: &str) -> f64 {
    let Some((id, dimension)) = src.who.filter(|_| anchor == "eyes") else {
        return 0.0;
    };
    let height = cx.at(dimension, move |w| w.eye_height_of(id)).await;
    height.unwrap_or(0.0)
}

pub(super) async fn eye_height(cx: &Cx, f: &Found) -> f64 {
    let height = cx.on(f, |w, id| w.eye_height_of(id)).await;
    height.unwrap_or(0.0)
}

pub(super) fn rotation(a: &Args, name: &str) -> Parsed<(f32, f32)> {
    let mut words = a.text(name).split(' ');
    let (yaw, pitch) = (words.next(), words.next());
    a.src
        .angles(yaw.unwrap_or("~"), pitch.unwrap_or("~"))
        .ok_or_else(|| {
            fail(
                "argument.rotation.incomplete",
                "Incomplete (expected 2 coordinates)",
                vec![],
            )
        })
}

/// How often what `if` or `unless` asks for is the case; 0 is not at all.
fn condition<'a>(
    a: &'a Args<'a>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Parsed<i32>> + Send + 'a>> {
    // Functions within conditions come back here.
    Box::pin(fulfilled(a))
}

async fn fulfilled(a: &Args<'_>) -> Parsed<i32> {
    let (cx, src) = (a.cx, a.src);
    let words: Vec<&str> = a.path().split(' ').collect();
    let yes = |b: bool| Ok(i32::from(b));
    match words[2] {
        "biome" => {
            let pos = a.block("pos")?;
            let biome = cx
                .at(src.dimension, move |w| w.biome_at(pos.x, pos.y, pos.z))
                .await?
                .ok_or_else(not_loaded)?;
            yes(super::command_world::is_or_has(
                "minecraft:worldgen/biome",
                &biome,
                a.text("biome"),
            ))
        }
        "block" => {
            let pos = a.block("pos")?;
            let test = super::command_world::BlockTest::read(a.text("block"))?;
            let fits = cx
                .at(src.dimension, move |w| {
                    let state = w.loaded_block(pos)?;
                    Some(test.fits(w, pos, state))
                })
                .await?;
            yes(fits.ok_or_else(not_loaded)?)
        }
        "blocks" => {
            let (from, to) = (a.block("start")?, a.block("end")?);
            let there = a.block("destination")?;
            let masked = a.last() == "masked";
            let (min, max) = super::command_world::corners(from, to);
            let volume = super::command_world::volume(min, max);
            if volume > MAX_COMPARED {
                return Err(fail(
                    "commands.execute.blocks.toobig",
                    "Too many blocks in the specified area (maximum %s, specified %s)",
                    vec![MAX_COMPARED.into(), volume.into()],
                ));
            }
            cx.at(src.dimension, move |w| {
                w.same_blocks(min, max, there, masked)
            })
            .await?
            .ok_or_else(not_loaded)
            .map(|same| same.map_or(0, |n| n.max(1)))
        }
        "data" => {
            let holder = Holder::of(a, words[3], "source").await?;
            let nbt = Tag::Compound(holder.read(cx).await?);
            let path = a.nbt_path("path")?.expect("an argument");
            Ok(path.find(&nbt).len() as i32)
        }
        "dimension" => yes(Dimension::from_name(&a.id("dimension")) == Some(src.dimension)),
        "entity" => {
            let selector = a.selector("entities")?;
            Ok(cx.select(src, &selector).await?.len() as i32)
        }
        "function" => {
            if cx.budget.depth.fetch_add(1, Ordering::Relaxed) >= MAX_DEPTH {
                cx.budget.depth.fetch_sub(1, Ordering::Relaxed);
                return Err(fail(
                    "commands.levitas.too_deep",
                    "Functions within conditions go too deep",
                    vec![],
                ));
            }
            let mut stack = Vec::new();
            let mut quiet = src.clone();
            quiet.silent = true;
            let branch = Branch {
                src: quiet,
                stores: Vec::new(),
            };
            let called = call(
                cx,
                branch,
                a.text("name"),
                Compound::new(),
                true,
                &mut stack,
            )
            .await;
            // A condition is no function of its own: this one ends with it.
            let made = match called {
                Ok(()) => {
                    let run: Boxed<'_> = Box::pin(drive(cx, stack, String::new()));
                    run.await
                }
                Err(e) => {
                    cx.budget.depth.fetch_sub(1, Ordering::Relaxed);
                    return Err(e);
                }
            };
            cx.budget.depth.fetch_sub(1, Ordering::Relaxed);
            yes(made.is_some_and(|m| m.success && m.result != 0))
        }
        "items" | "slots" => {
            let holder = Holder::of(a, words[3], "source").await?;
            let stacks = super::command_data::stacks(a, &holder, "slots").await?;
            if words[2] == "slots" {
                return Ok(stacks.len() as i32);
            }
            let test = super::command_players::ItemTest::read(a.text("item_predicate"))?;
            Ok(stacks
                .iter()
                .filter(|(_, s)| !s.is_empty() && test.fits(s))
                .map(|(_, s)| s.count)
                .sum())
        }
        "loaded" => {
            let pos = a.block("pos")?;
            yes(cx
                .at(src.dimension, move |w| w.loaded_block(pos).is_some())
                .await?)
        }
        "predicate" => {
            let text = a.text("predicate").to_owned();
            let (who, pos) = (src.who, src.pos);
            yes(cx
                .at(src.dimension, move |w| {
                    let id = who.filter(|w2| w2.1 == w.dimension).map(|w2| w2.0);
                    w.predicate_holds(&text, id, pos)
                })
                .await?)
        }
        "score" => {
            let who = one_holder(a, "target").await?;
            let objective = super::command_board::objective(a, "targetObjective", false).await?;
            if a.get("range").is_some() {
                let range = super::grammar::read_range(&mut Cursor::new(a.text("range")), true)?;
                let v = score_of(cx, who, objective).await;
                let range = super::selectors::Range(range.0, range.1);
                return yes(v.is_some_and(|v| range.has(f64::from(v))));
            }
            let other = one_holder(a, "source").await?;
            let theirs = super::command_board::objective(a, "sourceObjective", false).await?;
            let (v, o) = (
                score_of(cx, who, objective).await,
                score_of(cx, other, theirs).await,
            );
            let (Some(v), Some(o)) = (v, o) else {
                return Ok(0);
            };
            yes(match words[5] {
                "<" => v < o,
                "<=" => v <= o,
                ">" => v > o,
                ">=" => v >= o,
                _ => v == o,
            })
        }
        "stopwatch" => {
            let id = a.id("id");
            let range = super::grammar::read_range(&mut Cursor::new(a.text("range")), false)?;
            let seconds = cx.here(move |w| w.functions.stopwatch(&id)).await;
            let Some(seconds) = seconds else {
                return Err(super::functions::no_stopwatch(&a.id("id")));
            };
            yes(super::selectors::Range(range.0, range.1).has(seconds))
        }
        _ => Ok(0),
    }
}

type Boxed<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = Option<Outcome>> + Send + 'a>>;

pub(super) async fn one_holder(a: &Args<'_>, name: &str) -> Parsed<String> {
    let mut all = a.holders(name).await?;
    if all.len() != 1 {
        return Err(fail(
            "argument.scoreHolder.empty",
            "No relevant score holders could be found",
            vec![],
        ));
    }
    Ok(all.swap_remove(0).0)
}

async fn score_of(cx: &Cx, holder: String, objective: String) -> Option<i32> {
    cx.here(move |w| {
        let b = w.board.lock();
        b.score(&holder, &objective).map(|s| s.value)
    })
    .await
}

impl World {
    /// How high the eyes of an entity are above its feet.
    pub(super) fn eye_height_of(&self, id: i32) -> f64 {
        if let Some(p) = self.players.get(&id) {
            return p.eye_ray().0[1] - p.pos[1];
        }
        // Most mobs look from 85% of their height.
        self.size_of(id).1 * 0.85
    }

    /// Those an entity has to do with in this way, as far as they are in this dimension.
    pub(super) fn related(&mut self, id: i32, relation: &str) -> Vec<Found> {
        let mut ids: Vec<i32> = Vec::new();
        match relation {
            "vehicle" => ids.extend(self.vehicle_of(id)),
            "passengers" => ids = self.passengers_of(id),
            "controller" => ids.extend(self.passengers_of(id).first()),
            _ => {
                let (mut one, mut uuid) = (None, None);
                if let Some(m) = self.mobs.get(&id) {
                    match relation {
                        "attacker" => one = m.last_attacker(),
                        "target" => one = m.prey(),
                        "owner" => uuid = m.owner_uuid(),
                        "leasher" => one = self.leash_holder(id),
                        _ => {}
                    }
                } else {
                    match relation {
                        "origin" => one = self.origin_of(id),
                        "leasher" => one = self.leash_holder(id),
                        _ => {}
                    }
                }
                if let Some(uuid) = uuid {
                    self.each_entity(false, &mut |s| {
                        if s.uuid == uuid {
                            one = Some(s.id);
                        }
                    });
                }
                ids.extend(one);
            }
        }
        ids.into_iter().filter_map(|id| self.found(id)).collect()
    }

    /// The entity `id` as a selector would find it.
    pub(super) fn found(&self, id: i32) -> Option<Found> {
        self.entity(id).map(|s| Found::of(self, &s))
    }

    /// The first free height over everything a heightmap counts. `None` if it is not
    /// loaded.
    pub(super) fn height_over(&self, x: i32, z: i32, map: &str) -> Option<i32> {
        let (low, high) = (self.dimension.min_y(), self.dimension.top_y());
        self.loaded_block(BlockPos::new(x, low, z))?;
        let counts = |state: u16| match map {
            "world_surface" => !is_air(state),
            "ocean_floor" => blocks_motion(state),
            "motion_blocking_no_leaves" => {
                (blocks_motion(state) || crate::blocks::fluid::fluid_at(state).is_some())
                    && !block_has_tag(state, "minecraft:leaves")
            }
            _ => blocks_motion(state) || crate::blocks::fluid::fluid_at(state).is_some(),
        };
        let top = (low..high).rev().find(|&y| {
            self.loaded_block(BlockPos::new(x, y, z))
                .is_some_and(counts)
        });
        Some(top.map_or(low, |y| y + 1))
    }
}
