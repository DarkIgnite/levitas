//! Chunks kept loaded by `/forceload`, following the Minecraft Wiki's Commands/forceload
//! page: each dimension's are its own, and they stay loaded with nobody near, also after
//! the server starts again.
//!
//! 26.3 keeps them in `chunk_tickets.dat` of the dimension. The wiki does not describe the
//! file; what is written here is a list of tickets with a chunk position and the type
//! `minecraft:forced`, which Levitas reads back.

use std::collections::BTreeSet;
use std::path::Path;

use levitas_nbt::{Compound, Tag};

use tracing::error;

use super::commands::{fail, Args};
use super::*;
use crate::snbt::Parsed;
use crate::text::Text;

const FILE: &str = "chunk_tickets";
const FORCED: &str = "minecraft:forced";
/// The level of a forced chunk's ticket: its entities are ticked.
const LEVEL: i32 = 31;
/// The most chunks one command may name.
const MAX_CHUNKS: i64 = 256;
/// How often chunks that are not there yet are asked for.
const LOOK_TICKS: u64 = 4;

pub(super) type Forced = BTreeSet<(i32, i32)>;

pub(super) fn load(folder: &Path) -> Forced {
    let Some(nbt) = storage::saved_data(folder, FILE) else {
        return Forced::new();
    };
    let tickets = nbt.list("tickets").unwrap_or_default().iter();
    tickets
        .filter_map(Tag::as_compound)
        .filter(|t| t.str("type") == Some(FORCED))
        .filter_map(|t| match t.int_array("chunk_pos")? {
            &[x, z] => Some((x, z)),
            _ => None,
        })
        .collect()
}

fn chunk_text(chunk: (i32, i32)) -> Text {
    format!("[{}, {}]", chunk.0, chunk.1).into()
}

impl World {
    pub(super) fn save_forced(&self) {
        let folder = self.dimension.folder(&self.dir);
        if self.forced.is_empty() && storage::saved_data(&folder, FILE).is_none() {
            return;
        }
        let tickets: Vec<Tag> = self
            .forced
            .iter()
            .map(|&(x, z)| {
                Tag::Compound(
                    Compound::new()
                        .with("type", FORCED)
                        .with("chunk_pos", vec![x, z])
                        .with("level", LEVEL)
                        .with("ticks_left", 0i64),
                )
            })
            .collect();
        let saved = storage::save_data(&folder, FILE, Compound::new().with("tickets", tickets));
        if let Err(e) = saved {
            error!("could not save the forced chunks: {e}");
        }
    }

    /// The forced chunks and, in real terrain, those around them: only chunks with all of
    /// their neighbours tick randomly.
    pub(super) fn forced_and_around(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        let reach = i32::from(self.generation.is_some());
        self.forced.iter().flat_map(move |&(x, z)| {
            (x - reach..=x + reach).flat_map(move |x| (z - reach..=z + reach).map(move |z| (x, z)))
        })
    }

    /// Loads forced chunks that are not there, those of generated terrain when it is ready.
    pub(super) fn tick_forced(&mut self) {
        if self.forced.is_empty() || !self.now().is_multiple_of(LOOK_TICKS) {
            return;
        }
        // One at a time: reading or making them takes a while. In turns, so that one that
        // does not come keeps no others waiting.
        let missing = || {
            self.forced_and_around()
                .filter(|c| !self.chunks.contains_key(c))
        };
        let Some(turn) = (self.now() / LOOK_TICKS).checked_rem(missing().count() as u64) else {
            return;
        };
        let next = missing().nth(turn as usize);
        if let Some((x, z)) = next {
            self.ensure_chunk(x, z);
        }
    }

    fn force(&mut self, chunks: &[(i32, i32)], on: bool) -> Vec<(i32, i32)> {
        let mut changed = chunks.to_vec();
        changed.retain(|&c| match on {
            true => self.forced.insert(c),
            false => self.forced.remove(&c),
        });
        changed
    }
}

fn chunk_of(pos: [f64; 2]) -> (i32, i32) {
    let at = |v: f64| (v.floor() as i32).div_euclid(16);
    (at(pos[0]), at(pos[1]))
}

/// `/forceload add|remove|query`.
pub(super) async fn run(a: Args<'_>) -> Parsed<i32> {
    let at = a.src.dimension;
    let name = Text::from(at.name());
    let on = a.has("add");
    if a.has("query") {
        if a.get("pos").is_some() {
            let chunk = chunk_of(a.flat("pos")?);
            if !a.cx.at(at, move |w| w.forced.contains(&chunk)).await? {
                return Err(fail(
                    "commands.forceload.query.failure",
                    "Chunk at %s in %s is not marked for force loading",
                    vec![chunk_text(chunk), name],
                ));
            }
            a.answer(
                "commands.forceload.query.success",
                "Chunk at %s in %s is marked for force loading",
                vec![chunk_text(chunk), name],
            )
            .await;
            return Ok(1);
        }
        let all: Vec<_> = a.cx.at(at, |w| w.forced.iter().copied().collect()).await?;
        return list(&a, all, name).await;
    }
    if a.last() == "all" {
        a.cx.at(at, |w| w.forced.clear()).await?;
        a.say(
            "commands.forceload.removed.all",
            "Unmarked all force loaded chunks in %s",
            vec![name],
        )
        .await;
        return Ok(0);
    }
    let from = a.flat("from")?;
    let to = match a.get("to") {
        Some(_) => a.flat("to")?,
        None => from,
    };
    if from.iter().chain(&to).any(|v| v.abs() > 3e7) {
        return Err(fail(
            "argument.pos.outofworld",
            "That position is out of this world!",
            vec![],
        ));
    }
    let (c, d) = (chunk_of(from), chunk_of(to));
    let (min, max) = ((c.0.min(d.0), c.1.min(d.1)), (c.0.max(d.0), c.1.max(d.1)));
    let many = i64::from(max.0 - min.0 + 1) * i64::from(max.1 - min.1 + 1);
    if many > MAX_CHUNKS {
        return Err(fail(
            "commands.forceload.toobig",
            "Too many chunks in the specified area (maximum %s, specified %s)",
            vec![MAX_CHUNKS.into(), many.into()],
        ));
    }
    let chunks: Vec<_> = (min.0..=max.0)
        .flat_map(|x| (min.1..=max.1).map(move |z| (x, z)))
        .collect();
    let changed = a.cx.at(at, move |w| w.force(&chunks, on)).await?;
    match (&changed[..], on) {
        ([], true) => {
            return Err(fail(
                "commands.forceload.added.failure",
                "No chunks were marked for force loading",
                vec![],
            ))
        }
        ([], false) => {
            return Err(fail(
                "commands.forceload.removed.failure",
                "No chunks were removed from force loading",
                vec![],
            ))
        }
        ([one], true) => {
            a.say(
                "commands.forceload.added.single",
                "Marked chunk %s in %s to be force loaded",
                vec![chunk_text(*one), name],
            )
            .await;
        }
        ([one], false) => {
            a.say(
                "commands.forceload.removed.single",
                "Unmarked chunk %s in %s for force loading",
                vec![chunk_text(*one), name],
            )
            .await;
        }
        (many, on) => {
            let (key, english) = match on {
                true => (
                    "commands.forceload.added.multiple",
                    "Marked %s chunks in %s from %s to %s to be force loaded",
                ),
                false => (
                    "commands.forceload.removed.multiple",
                    "Unmarked %s chunks in %s from %s to %s for force loading",
                ),
            };
            let with = vec![many.len().into(), name, chunk_text(min), chunk_text(max)];
            a.say(key, english, with).await;
        }
    }
    Ok(changed.len() as i32)
}

async fn list(a: &Args<'_>, all: Vec<(i32, i32)>, name: Text) -> Parsed<i32> {
    let shown: Vec<Text> = all.iter().map(|&c| chunk_text(c)).collect();
    match shown.len() {
        0 => {
            a.answer(
                "commands.forceload.added.none",
                "No force loaded chunks were found in %s",
                vec![name],
            )
            .await;
        }
        1 => {
            a.answer(
                "commands.forceload.list.single",
                "A force loaded chunk was found in %s at: %s",
                vec![name, Text::list(shown)],
            )
            .await;
        }
        n => {
            a.answer(
                "commands.forceload.list.multiple",
                "%s force loaded chunks were found in %s at: %s",
                vec![n.into(), name, Text::list(shown)],
            )
            .await;
        }
    }
    Ok(all.len() as i32)
}
