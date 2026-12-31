//! `/data`, `/item` and `/loot`, each following its page of the Minecraft Wiki. What they
//! work on is a [`Holder`]: a block, an entity or a storage, wherever it is.

use levitas_nbt::{Compound, Tag};

use super::command_players::item_of;
use super::command_runs::Cx;
use super::commands::{fail, Args};
use super::conditions::Asked;
use super::dimension::Dimension;
use super::execute::not_loaded;
use super::selectors::Found;
use super::*;
use crate::data_paths::{self, Path};
use crate::loot::EntityProps;
use crate::snbt::{self, Fail, Parsed};
use crate::text::Text;

/// The longest a string made by `/data modify ... string` or a list may get here.
const MAX_PATHS: usize = 100_000;
/// How deep and how large the data of one thing may get.
const MAX_NESTED: usize = 500;
const MAX_SIZE: usize = 20_000_000;

pub(super) async fn run(a: Args<'_>, first: &str) -> Parsed<i32> {
    match first {
        "data" => data(a).await,
        "item" => item(a).await,
        _ => loot(a).await,
    }
}

/// Something with data, or with slots.
#[derive(Debug, Clone)]
pub(super) enum Holder {
    Block(Dimension, BlockPos),
    Entity(Box<Found>),
    Storage(String),
}

impl Holder {
    /// The holder an argument names; `role` is `target` or `source`.
    pub async fn of(a: &Args<'_>, kind: &str, role: &str) -> Parsed<Holder> {
        Ok(match kind {
            "block" => Holder::Block(a.src.dimension, a.block(role)?),
            "entity" => Holder::Entity(Box::new(a.target(role).await?)),
            _ => Holder::Storage(a.id(role)),
        })
    }

    pub async fn read(&self, cx: &Cx) -> Parsed<Compound> {
        match self {
            Holder::Block(d, pos) => {
                let pos = *pos;
                let found = cx
                    .at(*d, move |w| w.loaded_block(pos).map(|_| w.block_nbt(pos)))
                    .await?;
                found.ok_or_else(not_loaded)?.ok_or_else(|| {
                    fail(
                        "commands.data.block.invalid",
                        "The target block is not a block entity",
                        vec![],
                    )
                })
            }
            Holder::Entity(f) => {
                let nbt = cx.on(f, |w, id| w.entity_nbt(id)).await.flatten();
                nbt.ok_or_else(|| {
                    fail(
                        "argument.entity.notfound.entity",
                        "No entity was found",
                        vec![],
                    )
                })
            }
            Holder::Storage(id) => {
                let id = id.clone();
                Ok(cx.here(move |w| w.storage_nbt(&id)).await)
            }
        }
    }

    pub async fn write(&self, cx: &Cx, nbt: Compound) -> Parsed<()> {
        match self {
            Holder::Block(d, pos) => {
                let pos = *pos;
                cx.at(*d, move |w| w.set_block_nbt(pos, &nbt)).await?;
            }
            Holder::Entity(f) if f.player => {
                return Err(fail(
                    "commands.data.entity.invalid",
                    "Unable to modify player data",
                    vec![],
                ))
            }
            Holder::Entity(f) => {
                cx.on(f, move |w, id| w.set_entity_nbt(id, &nbt)).await;
            }
            Holder::Storage(id) => {
                let id = id.clone();
                cx.here(move |w| {
                    w.board.with(|b| {
                        b.storage_changed.insert(id.clone());
                        b.changed = true;
                        b.storage.insert(id, nbt);
                    });
                })
                .await;
            }
        }
        Ok(())
    }

    /// What messages end with: the holder's part of the key, and what goes in.
    fn about(&self) -> (&'static str, Vec<Text>) {
        match self {
            Holder::Block(_, p) => ("block", vec![p.x.into(), p.y.into(), p.z.into()]),
            Holder::Entity(f) => ("entity", vec![f.text.clone()]),
            Holder::Storage(id) => ("storage", vec![id.as_str().into()]),
        }
    }

    async fn say_changed(&self, a: &Args<'_>) {
        let (kind, with) = self.about();
        let english = match kind {
            "block" => "Modified block data of %s, %s, %s",
            "entity" => "Modified entity data of %s",
            _ => "Modified storage %s",
        };
        a.say(&format!("commands.data.{kind}.modified"), english, with)
            .await;
    }
}

/// What is in some slots of a block or an entity.
pub(super) async fn stacks(
    a: &Args<'_>,
    holder: &Holder,
    slots: &str,
) -> Parsed<Vec<(String, Stack)>> {
    let slots = a.text(slots).to_owned();
    slots_of(a.cx, holder, slots).await
}

async fn slots_of(cx: &Cx, holder: &Holder, slots: String) -> Parsed<Vec<(String, Stack)>> {
    Ok(match holder {
        Holder::Block(d, pos) => {
            let (at, pos) = (*pos, *pos);
            let found = cx
                .at(*d, move |w| {
                    w.loaded_block(pos).map(|_| w.stacks_of_block(pos, &slots))
                })
                .await?;
            found.ok_or_else(not_loaded)?.ok_or_else(|| {
                fail(
                    "commands.item.source.not_a_container",
                    "Source position %s, %s, %s is not a container",
                    vec![at.x.into(), at.y.into(), at.z.into()],
                )
            })?
        }
        Holder::Entity(f) => cx
            .on(f, move |w, id| w.stacks_of_entity(id, &slots))
            .await
            .unwrap_or_default(),
        Holder::Storage(_) => Vec::new(),
    })
}

/// Puts a stack into a slot. `false` if it does not go there.
async fn put(cx: &Cx, holder: &Holder, slot: String, stack: Stack) -> bool {
    match holder {
        Holder::Block(d, pos) => {
            let pos = *pos;
            let done = cx
                .at(*d, move |w| w.put_into_block(pos, &slot, stack))
                .await;
            done.unwrap_or(false)
        }
        Holder::Entity(f) => {
            let done = cx.on(f, move |w, id| w.put_into_entity(id, &slot, stack));
            done.await.unwrap_or(false)
        }
        Holder::Storage(_) => false,
    }
}

/// Whether data can be saved and read again: vanilla allows 512 levels, of which files
/// need a few themselves. It also has to stay within `left` values and letters, or what a
/// function puts into itself again and again would take all memory there is.
fn fits(tag: &Tag, depth: usize, left: &mut usize) -> bool {
    let own = match tag {
        Tag::String(s) => s.len(),
        Tag::ByteArray(a) => a.len(),
        Tag::IntArray(a) => a.len(),
        Tag::LongArray(a) => a.len(),
        _ => 1,
    };
    let Some(rest) = left.checked_sub(own).filter(|_| depth <= MAX_NESTED) else {
        return false;
    };
    *left = rest;
    match tag {
        Tag::List(l) => l.iter().all(|t| fits(t, depth + 1, left)),
        Tag::Compound(c) => c.iter().all(|(k, t)| {
            *left = left.saturating_sub(k.len());
            fits(t, depth + 1, left)
        }),
        _ => true,
    }
}

fn no_change() -> Fail {
    fail(
        "commands.data.merge.failed",
        "Nothing changed. The specified properties already have these values",
        vec![],
    )
}

async fn data(a: Args<'_>) -> Parsed<i32> {
    let what = a.after("data");
    if what == "get" {
        return get(a).await;
    }
    let holder = Holder::of(&a, a.after(what), "target").await?;
    let old = holder.read(a.cx).await?;
    let mut new = Tag::Compound(old.clone());
    let changed = match what {
        "merge" => {
            let nbt = a.compound("nbt")?;
            match &mut new {
                Tag::Compound(c) => usize::from(data_paths::merge(c, &nbt)),
                _ => 0,
            }
        }
        "remove" => {
            let path = a.nbt_path("path")?.expect("an argument");
            path.remove(&mut new)
        }
        _ => {
            let path = a.nbt_path("targetPath")?.expect("an argument");
            let values = values(&a).await?;
            modify(&a, &path, &mut new, values)?
        }
    };
    let Tag::Compound(new) = new else {
        return Err(no_change());
    };
    if changed == 0 || new == old {
        return Err(no_change());
    }
    let mut left = MAX_SIZE;
    if !new.iter().all(|(_, t)| fits(t, 1, &mut left)) {
        return Err(fail(
            "arguments.nbtpath.too_deep",
            "Resulting NBT too deeply nested",
            vec![],
        ));
    }
    if let Holder::Entity(f) = &holder {
        if f.player {
            return Err(fail(
                "commands.data.entity.invalid",
                "Unable to modify player data",
                vec![],
            ));
        }
    }
    holder.write(a.cx, new).await?;
    holder.say_changed(&a).await;
    Ok(changed as i32)
}

/// Does what `append`, `set` and the rest say. Returns how much changed.
fn modify(a: &Args, path: &Path, root: &mut Tag, values: Vec<Tag>) -> Parsed<usize> {
    let words: Vec<&str> = a.path().split(' ').collect();
    // `data modify <holder> <target> <targetPath> <how>`
    let how = words.get(5).copied().unwrap_or_default();
    let nothing = || {
        fail(
            "commands.data.modify.expected_value",
            "Expected a value, got nothing",
            vec![],
        )
    };
    match how {
        "set" => {
            let last = values.last().ok_or_else(nothing)?;
            path.set(root, last)
        }
        "merge" => {
            let mut all = Compound::new();
            for v in &values {
                let Tag::Compound(c) = v else {
                    return Err(fail(
                        "commands.data.modify.expected_object",
                        "Expected object, got: %s",
                        vec![snbt::write(v).into()],
                    ));
                };
                data_paths::merge(&mut all, c);
            }
            let empty = Tag::Compound(Compound::new());
            path.change(root, Some(&empty), &mut |tag| match tag {
                Tag::Compound(c) => Ok(data_paths::merge(c, &all)),
                other => Err(fail(
                    "commands.data.modify.expected_object",
                    "Expected object, got: %s",
                    vec![snbt::write(other).into()],
                )),
            })
        }
        _ => {
            let first = match how {
                "prepend" => 0,
                "append" => -1,
                _ => a.int("index", 0),
            };
            let empty = Tag::List(Vec::new());
            path.change(root, Some(&empty), &mut |tag| {
                let mut changed = false;
                let mut index = first;
                for v in &values {
                    changed |= data_paths::insert(tag, index, v)?;
                    // The next one goes after this one; from the end, that is where it was.
                    if index >= 0 {
                        index += 1;
                    }
                }
                Ok(changed)
            })
        }
    }
}

/// What `value`, `from`, `string` or `compute` gives.
async fn values(a: &Args<'_>) -> Parsed<Vec<Tag>> {
    if a.get("value").is_some() {
        return Ok(vec![snbt::parse(a.text("value"))?]);
    }
    if a.has("compute") {
        let v = computed(a).await?;
        return Ok(vec![match a.has("integer") {
            true => Tag::Int(v as i32),
            false => Tag::Float(v as f32),
        }]);
    }
    let string = a.has("string");
    let kind = a.after(if string { "string" } else { "from" });
    let root = Tag::Compound(Holder::of(a, kind, "source").await?.read(a.cx).await?);
    let found = match a.nbt_path("sourcePath")? {
        Some(path) => path.get(&root)?,
        None => vec![root],
    };
    if !string {
        return Ok(found);
    }
    found
        .iter()
        .take(MAX_PATHS)
        .map(|tag| {
            let text = match tag {
                Tag::String(s) => s.clone(),
                Tag::List(_) | Tag::Compound(_) => {
                    return Err(fail(
                        "commands.data.modify.expected_value",
                        "Expected value, got: %s",
                        vec![snbt::write(tag).into()],
                    ))
                }
                other => match snbt::number_parts(other) {
                    Some((number, _)) => number,
                    None => snbt::write(other),
                },
            };
            cut(&text, a.number("start"), a.number("end")).map(Tag::from)
        })
        .collect()
}

/// Part of a string; both ends may count from its end.
fn cut(text: &str, start: Option<i32>, end: Option<i32>) -> Parsed<String> {
    // Counted in UTF-16, as Minecraft's strings are.
    let units: Vec<u16> = text.encode_utf16().collect();
    let len = units.len() as i64;
    let place = |v: i32| i64::from(v) + if v < 0 { len } else { 0 };
    let (from, to) = (place(start.unwrap_or(0)), end.map_or(len, place));
    if from < 0 || to > len || from > to {
        return Err(fail(
            "commands.data.modify.invalid_substring",
            "Invalid substring indices: %s to %s",
            vec![from.into(), to.into()],
        ));
    }
    Ok(String::from_utf16_lossy(&units[from as usize..to as usize]))
}

/// What a number provider gives, for `compute default|block <pos>|entity <target>
/// float|integer <provider>`.
pub(super) async fn computed(a: &Args<'_>) -> Parsed<f64> {
    let text = a.text("provider");
    let provider = match super::predicates::provider(text) {
        Some(p) => p,
        None => {
            return Err(fail(
                "argument.resource_or_id.no_such_element",
                "Can't find element '%s' in registry '%s'",
                vec![text.into(), "minecraft:context_float_provider".into()],
            ))
        }
    };
    let (mut at, mut pos, mut id) = (
        a.src.dimension,
        a.src.pos,
        a.src.who.filter(|w| w.1 == a.src.dimension).map(|w| w.0),
    );
    match a.after("compute") {
        "block" => pos = centre(a.block("computePos")?),
        "entity" => {
            let who = a.target("computeTarget").await?;
            (at, pos, id) = (who.dimension, who.pos, Some(who.id));
        }
        _ => {}
    }
    let v =
        a.cx.at(at, move |w| {
            super::predicates::number(w, &provider, id, pos)
        })
        .await?;
    v.ok_or_else(|| {
        fail(
            "commands.levitas.compute.failed",
            "The number cannot be computed here",
            vec![],
        )
    })
}

fn centre(p: BlockPos) -> [f64; 3] {
    [p.x, p.y, p.z].map(|v| f64::from(v) + 0.5)
}

async fn get(a: Args<'_>) -> Parsed<i32> {
    let holder = Holder::of(&a, a.after("get"), "target").await?;
    let root = Tag::Compound(holder.read(a.cx).await?);
    let (kind, mut with) = holder.about();
    let Some(path) = a.nbt_path("path")? else {
        with.push(crate::text::pretty(&root, false));
        let english = match kind {
            "block" => "%s, %s, %s has the following block data: %s",
            "entity" => "%s has the following entity data: %s",
            _ => "Storage %s has the following contents: %s",
        };
        a.answer(&format!("commands.data.{kind}.query"), english, with)
            .await;
        return Ok(1);
    };
    let found = path.single(&root)?;
    if a.get("scale").is_some() {
        let scale: f64 = a.number("scale").unwrap_or(1.0);
        let Some(v) = found.as_f64() else {
            return Err(fail(
                "commands.data.get.invalid",
                "Can't get %s; only numeric tags are allowed",
                vec![a.text("path").into()],
            ));
        };
        let made = (v * scale).floor() as i32;
        let mut all = vec![a.text("path").into()];
        all.extend(with);
        all.push(format!("{scale:.2}").into());
        all.push(made.into());
        let english = match kind {
            "block" => "%s on block %s, %s, %s after scale factor of %s is %s",
            "entity" => "%s on %s after scale factor of %s is %s",
            _ => "%s in storage %s after scale factor of %s is %s",
        };
        a.answer(&format!("commands.data.{kind}.get"), english, all)
            .await;
        return Ok(made);
    }
    let result = match &found {
        Tag::String(s) => s.encode_utf16().count() as i32,
        Tag::List(l) => l.len() as i32,
        Tag::Compound(c) => c.len() as i32,
        Tag::ByteArray(v) => v.len() as i32,
        Tag::IntArray(v) => v.len() as i32,
        Tag::LongArray(v) => v.len() as i32,
        number => number.as_f64().unwrap_or(0.0).floor() as i32,
    };
    with.push(crate::text::pretty(&found, false));
    let english = match kind {
        "block" => "%s, %s, %s has the following block data: %s",
        "entity" => "%s has the following entity data: %s",
        _ => "Storage %s has the following contents: %s",
    };
    a.answer(&format!("commands.data.{kind}.query"), english, with)
        .await;
    Ok(result)
}

/// An item with how many of it, for `with <item> [<count>]`.
fn counted(a: &Args) -> Parsed<Stack> {
    let stack = item_of(a.text("item"))?;
    let count = a.int("count", 1);
    if count > stack.max_stack() {
        let name = ItemInfo::get(stack.item).map_or("", |i| i.name);
        return Err(fail(
            "arguments.item.overstacked",
            "%s can only stack up to %s",
            vec![name.into(), stack.max_stack().into()],
        ));
    }
    if stack.is_empty() {
        return Ok(Stack::EMPTY);
    }
    Ok(stack.with_count(count))
}

/// A slot modifier: by its name in a data pack, or written out.
async fn modifier(a: &Args<'_>) -> Parsed<Option<std::sync::Arc<serde_json::Value>>> {
    let Some(text) = a.get("modifier") else {
        return Ok(None);
    };
    if text.starts_with(['{', '[']) {
        let json = super::predicates::loot_json_of(&snbt::parse(text)?);
        return Ok(Some(std::sync::Arc::new(json)));
    }
    let id = super::selectors::full_name(text);
    let of = id.clone();
    let found = a.cx.here(move |w| w.functions.modifier(&of)).await;
    found.map(Some).ok_or_else(|| {
        fail(
            "argument.resource_or_id.no_such_element",
            "Can't find element '%s' in registry '%s'",
            vec![id.into(), "minecraft:item_modifier".into()],
        )
    })
}

async fn modified(
    a: &Args<'_>,
    how: &Option<std::sync::Arc<serde_json::Value>>,
    stack: Stack,
) -> Stack {
    let Some(how) = how.clone().filter(|_| !stack.is_empty()) else {
        return stack;
    };
    let (who, pos) = (a.src.who.map(|w| w.0), a.src.pos);
    a.cx.here(move |w| {
        let this = who.and_then(|id| w.subject(id));
        let asked = Asked {
            this: this.as_ref(),
            origin: Some(pos),
            dice: std::cell::Cell::new(w.rng.next_u64()),
            ..Asked::default()
        };
        let mut rng = Rng::new(w.rng.next_u64());
        let mut ctx = LootContext {
            state: block::AIR,
            tool: 0,
            rng: &mut rng,
            enchants: crate::enchanting::Enchantments::NONE,
            entity: EntityProps {
                judge: Some(&|c| w.passes(c, &asked)),
                ..EntityProps::default()
            },
        };
        w.loot.modify(&how, stack, &mut ctx)
    })
    .await
}

async fn item(a: Args<'_>) -> Parsed<i32> {
    let what = a.after("item");
    let kind = a.after(what);
    let targets: Vec<Holder> = match kind {
        "block" => vec![Holder::of(&a, "block", "target").await?],
        _ => {
            let found = a.targets("target").await?;
            found
                .into_iter()
                .map(|f| Holder::Entity(Box::new(f)))
                .collect()
        }
    };
    let slots = a.text("slots").to_owned();
    let how = modifier(&a).await?;
    // What goes in, one after another.
    let new: Vec<Stack> = if a.get("item").is_some() {
        vec![counted(&a)?]
    } else if what == "modify" {
        Vec::new()
    } else {
        let from = Holder::of(&a, a.after("from"), "source").await?;
        let there = stacks(&a, &from, "sourceSlots").await?;
        if there.is_empty() {
            return Err(fail(
                "commands.item.source.no_such_slot",
                "The source does not have slot %s",
                vec![a.text("sourceSlots").into()],
            ));
        }
        let mut out = Vec::new();
        for (_, stack) in there {
            out.push(modified(&a, &how, stack).await);
        }
        out
    };
    let mut done: Vec<Text> = Vec::new();
    let mut last = new.first().copied().unwrap_or(Stack::EMPTY);
    let mut any_slot = false;
    for t in &targets {
        let there = match slots_of(a.cx, t, slots.clone()).await {
            Ok(there) => there,
            Err(e) if kind != "block" || e.at.is_some() => return Err(e),
            Err(e) => {
                let Holder::Block(_, p) = t else {
                    return Err(e);
                };
                return Err(fail(
                    "commands.item.target.not_a_container",
                    "Target position %s, %s, %s is not a container",
                    vec![p.x.into(), p.y.into(), p.z.into()],
                ));
            }
        };
        any_slot |= !there.is_empty();
        let mut changed = false;
        for (i, (slot, old)) in there.into_iter().enumerate() {
            let stack = match what {
                "modify" => {
                    if old.is_empty() {
                        continue;
                    }
                    last = modified(&a, &how, old).await;
                    last
                }
                // One slot into another; more than one source has nowhere to go.
                "replace" if i >= new.len() && a.get("item").is_none() => break,
                "override" if a.get("item").is_none() => {
                    new.get(i).copied().unwrap_or(Stack::EMPTY)
                }
                _ => new[i % new.len()],
            };
            changed |= put(a.cx, t, slot, stack).await;
        }
        if changed {
            if let Holder::Entity(f) = t {
                done.push(f.text.clone());
            } else {
                done.push(Text::empty());
            }
        }
    }
    if !any_slot {
        return Err(fail(
            "commands.item.target.no_such_slot",
            "The target does not have slot %s",
            vec![slots.into()],
        ));
    }
    if done.is_empty() {
        return Err(fail(
            "commands.item.target.no_changes",
            "No targets accepted item into slot %s",
            vec![slots.into()],
        ));
    }
    let name = super::command_players::item_text(last);
    if let Holder::Block(_, p) = &targets[0] {
        a.say(
            "commands.item.block.set.success",
            "Replaced a slot at %s, %s, %s with %s",
            vec![p.x.into(), p.y.into(), p.z.into(), name],
        )
        .await;
        return Ok(1);
    }
    a.say_of(
        [
            "commands.item.entity.set.success.single",
            "commands.item.entity.set.success.multiple",
        ],
        [
            "Replaced a slot on %s with %s",
            "Replaced a slot on %s entities with %s",
        ],
        &done,
        vec![name],
        0,
    )
    .await;
    Ok(done.len() as i32)
}

impl World {
    /// What a loot table gives, by its name or written out, to `who` (if anyone) at a
    /// place. `None` if there is none.
    fn roll_loot(
        &mut self,
        table: &str,
        tool: Stack,
        fishing: bool,
        who: Option<i32>,
        pos: [f64; 3],
    ) -> Option<Vec<Stack>> {
        let this = who.and_then(|id| self.subject(id));
        let asked = Asked {
            this: this.as_ref(),
            origin: Some(pos),
            tool: Some(tool).filter(|t| !t.is_empty()),
            dice: std::cell::Cell::new(self.rng.next_u64()),
            ..Asked::default()
        };
        let mut rng = Rng::new(self.rng.next_u64());
        let mut ctx = LootContext {
            state: block::AIR,
            tool: tool.item,
            rng: &mut rng,
            enchants: tool.enchants,
            entity: EntityProps {
                luck: match fishing {
                    true => tool.enchants.level_of("minecraft:luck_of_the_sea") as i32,
                    false => 0,
                },
                judge: Some(&|c| self.passes(c, &asked)),
                ..EntityProps::default()
            },
        };
        if table.starts_with('{') {
            let json = super::predicates::loot_json_of(&snbt::parse(table).ok()?);
            return Some(self.loot.inline(json, &mut ctx));
        }
        self.loot
            .named(&super::selectors::full_name(table), &mut ctx)
    }

    /// What mining a block with a tool would give.
    fn mined_loot(&mut self, pos: BlockPos, tool: Stack, who: Option<i32>) -> Option<Vec<Stack>> {
        let state = self.loaded_block(pos)?;
        let this = who.and_then(|id| self.subject(id));
        let asked = Asked {
            this: this.as_ref(),
            origin: Some([pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5)),
            state: Some(state),
            tool: Some(tool),
            dice: std::cell::Cell::new(self.rng.next_u64()),
            ..Asked::default()
        };
        let mut rng = Rng::new(self.rng.next_u64());
        let drops = self.loot.block_drops(&mut LootContext {
            state,
            tool: tool.item,
            rng: &mut rng,
            enchants: tool.enchants,
            entity: EntityProps {
                judge: Some(&|c| self.passes(c, &asked)),
                ..EntityProps::default()
            },
        });
        Some(drops)
    }

    /// What killing an entity would give. `None` if it has no loot.
    fn killed_loot(&mut self, id: i32, by: Option<i32>) -> Option<Vec<Stack>> {
        let weapon = by
            .and_then(|by| self.players.get(&by))
            .map(|p| p.inventory.slots[p.hand_slot(0)]);
        let Some(mob) = self.mobs.get(&id) else {
            return self.entity(id)?.player.map(|_| Vec::new());
        };
        let victim = self.subject(id);
        let killer = by.and_then(|by| self.subject(by));
        let asked = Asked {
            this: victim.as_ref(),
            attacker: killer.as_ref(),
            direct_attacker: killer.as_ref(),
            killed_by_player: killer.as_ref().filter(|_| weapon.is_some()),
            origin: Some(mob.pos),
            dice: std::cell::Cell::new(self.rng.next_u64()),
            ..Asked::default()
        };
        let mut rng = Rng::new(self.rng.next_u64());
        let mut ctx = LootContext {
            state: block::AIR,
            tool: 0,
            rng: &mut rng,
            enchants: weapon.map_or(crate::enchanting::Enchantments::NONE, |w| w.enchants),
            entity: EntityProps {
                killed_by_player: weapon.is_some(),
                judge: Some(&|c| self.passes(c, &asked)),
                ..mob.loot_props()
            },
        };
        Some(self.loot.entity_drops(mob.kind.name(), &mut ctx))
    }
}

/// The tool of `fish` and `mine`: one written out, or what is in a hand of whoever runs it.
async fn tool(a: &Args<'_>) -> Parsed<Stack> {
    if a.get("tool").is_some() {
        return item_of(a.text("tool"));
    }
    let hand = match a.last() {
        "mainhand" => "weapon.mainhand",
        "offhand" => "weapon.offhand",
        _ => return Ok(Stack::EMPTY),
    };
    let Some((id, at)) = a.src.who else {
        return Err(fail(
            "permissions.requires.entity",
            "An entity is required to run this command here",
            vec![],
        ));
    };
    let found = a.cx.at(at, move |w| w.stacks_of_entity(id, hand)).await?;
    found.first().map(|s| s.1).ok_or_else(|| {
        fail(
            "commands.drop.no_held_items",
            "Entity can't hold any items",
            vec![],
        )
    })
}

async fn loot(a: Args<'_>) -> Parsed<i32> {
    let words: Vec<&str> = a.path().split(' ').collect();
    let at_source = words
        .iter()
        .skip(2)
        .position(|w| matches!(*w, "fish" | "loot" | "kill" | "mine"))
        .map_or(0, |i| i + 2);
    let source = words[at_source];
    let here = a.src.dimension;
    let who = a.src.who.map(|w| w.0);
    let (items, about) = match source {
        "kill" => {
            let victim = a.target("target").await?;
            let found = a.cx.on(&victim, move |w, id| w.killed_loot(id, who)).await;
            let items = found.flatten().ok_or_else(|| {
                fail(
                    "commands.drop.no_loot_table.entity",
                    "Entity %s has no loot table",
                    vec![victim.text.clone()],
                )
            })?;
            (
                items,
                Some(format!("minecraft:entities/{}", short(&victim.kind))),
            )
        }
        "mine" => {
            let (pos, tool) = (a.block("pos")?, tool(&a).await?);
            let found = a.cx.at(here, move |w| w.mined_loot(pos, tool, who)).await?;
            (found.ok_or_else(not_loaded)?, None)
        }
        _ => {
            let table = a.text("loot_table").to_owned();
            let tool = if source == "fish" {
                tool(&a).await?
            } else {
                Stack::EMPTY
            };
            let (fishing, pos) = (source == "fish", a.src.pos);
            let name = table.clone();
            let found =
                a.cx.at(here, move |w| w.roll_loot(&table, tool, fishing, who, pos))
                    .await?;
            let items = found.ok_or_else(|| {
                fail(
                    "argument.resource_or_id.no_such_element",
                    "Can't find element '%s' in registry '%s'",
                    vec![name.as_str().into(), "minecraft:loot_table".into()],
                )
            })?;
            let about = (!name.starts_with('{')).then(|| super::selectors::full_name(&name));
            (items, about)
        }
    };
    match a.after("loot") {
        "give" => {
            for f in a.players("players").await? {
                for &stack in &items {
                    a.cx.on(&f, move |w, id| w.hand_out(id, stack, stack.count))
                        .await;
                }
            }
        }
        "spawn" => {
            let at = a.position("targetPos")?;
            let items = items.clone();
            a.cx.at(here, move |w| {
                for stack in items {
                    w.spawn_item_moving(stack, at, [0.0, 0.2, 0.0]);
                }
            })
            .await?;
        }
        "insert" => {
            let pos = a.block("targetPos")?;
            let holder = Holder::Block(here, pos);
            let slots = slots_of(a.cx, &holder, "container.*".to_owned()).await?;
            insert(&a, &holder, slots, &items).await;
        }
        _ => {
            let targets = match a.after("replace") {
                "block" => vec![Holder::Block(here, a.block("targetPos")?)],
                _ => {
                    let found = a.targets("entities").await?;
                    found
                        .into_iter()
                        .map(|f| Holder::Entity(Box::new(f)))
                        .collect()
                }
            };
            let (row, first) = super::slots::parts(a.text("slot"));
            let count = a.number("count").unwrap_or(items.len());
            for t in &targets {
                for i in 0..count.min(64) {
                    let slot = match (row, i) {
                        (_, 0) => a.text("slot").to_owned(),
                        _ => format!("{row}.{}", first + i),
                    };
                    let stack = items.get(i).copied().unwrap_or(Stack::EMPTY);
                    put(a.cx, t, slot, stack).await;
                }
            }
        }
    }
    let n = items.len();
    let shown = |s: &Stack| super::command_players::item_text(*s);
    match (&items[..], about) {
        ([one], None) => {
            a.answer(
                "commands.drop.success.single",
                "Dropped %s %s",
                vec![one.count.into(), shown(one)],
            )
            .await;
        }
        ([one], Some(table)) => {
            a.answer(
                "commands.drop.success.single_with_table",
                "Dropped %s %s from loot table %s",
                vec![one.count.into(), shown(one), table.into()],
            )
            .await;
        }
        (_, None) => {
            a.answer(
                "commands.drop.success.multiple",
                "Dropped %s items",
                vec![n.into()],
            )
            .await;
        }
        (_, Some(table)) => {
            a.answer(
                "commands.drop.success.multiple_with_table",
                "Dropped %s items from loot table %s",
                vec![n.into(), table.into()],
            )
            .await;
        }
    }
    Ok(n as i32)
}

fn short(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

/// Fills up what is in a container already, then its empty slots; the rest is lost.
async fn insert(a: &Args<'_>, holder: &Holder, slots: Vec<(String, Stack)>, items: &[Stack]) {
    let mut slots = slots;
    for &item in items {
        let mut left = item.count;
        for only_same in [true, false] {
            for (name, there) in &mut slots {
                if left <= 0 || there.is_empty() == only_same {
                    continue;
                }
                if only_same && there.with_count(1) != item.with_count(1) {
                    continue;
                }
                let held = if there.is_empty() { 0 } else { there.count };
                let fits = (item.max_stack() - held).clamp(0, left);
                if fits == 0 {
                    continue;
                }
                let stack = item.with_count(held + fits);
                if put(a.cx, holder, name.clone(), stack).await {
                    *there = stack;
                    left -= fits;
                }
            }
        }
    }
}
