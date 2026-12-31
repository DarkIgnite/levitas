//! Commands for a world: its blocks, biomes, structures, time, weather, border and what is
//! summoned into it, each following its page of the Minecraft Wiki.

use std::sync::Mutex;

use levitas_nbt::{Compound, Tag};

use super::commands::{fail, Args};
use super::dimension::Dimension;
use super::execute::not_loaded;
use super::particles::{Cloud, Particle};
use super::time::Clocks;
use super::*;
use crate::snbt::{Cursor, Fail, Parsed};
use crate::text::Text;

/// The most blocks changed at once when the game rule says nothing useful.
const FILL_LIMIT_DEFAULT: i32 = 32_768;
/// How far `/locate` looks for biomes, in which steps, and for points of interest.
const BIOME_REACH: i32 = 6400;
const BIOME_STEP: [i32; 2] = [32, 64];
const POI_REACH: i32 = 256;
/// How many regions out it looks for structures, as explorer maps do.
const STRUCTURE_REACH: i32 = 100;
/// Ticks a command waits for the terrain generator to find something.
const SEARCH_TICKS: u32 = 20 * 120;

/// Runs a command of this module.
pub(super) async fn run(a: Args<'_>, first: &str) -> Parsed<i32> {
    match first {
        "setblock" => setblock(a).await,
        "fill" => fill(a).await,
        "clone" => clone(a).await,
        "fillbiome" => fillbiome(a).await,
        "place" => super::placing::run(a).await,
        "forceload" => super::forced_chunks::run(a).await,
        "locate" => locate(a).await,
        "summon" => summon(a).await,
        "particle" => particle(a).await,
        "setworldspawn" => setworldspawn(a).await,
        "seed" => {
            let seed = a.cx.here(|w| w.seed).await;
            let shown = copied(&seed.to_string());
            a.answer("commands.seed.success", "Seed: %s", vec![shown])
                .await;
            Ok(seed as i32)
        }
        "time" => time(a).await,
        "weather" => weather(a).await,
        _ => a.border().await,
    }
}

/// A text that is copied when clicked, in green brackets.
fn copied(text: &str) -> Text {
    Text::tr("chat.square_brackets", "[%s]", vec![text.into()])
        .with("color", "green")
        .with("insertion", text)
        .with(
            "click_event",
            Compound::new()
                .with("action", "copy_to_clipboard")
                .with("value", text),
        )
        .with(
            "hover_event",
            Compound::new().with("action", "show_text").with(
                "value",
                Text::tr("chat.copy.click", "Click to Copy to Clipboard", vec![]).into_tag(),
            ),
        )
}

/// Whether `id` is `wanted`, or in it if that is a `#tag`.
pub(super) fn is_or_has(registry: &str, id: &str, wanted: &str) -> bool {
    let Some(tag) = wanted.strip_prefix('#') else {
        return super::selectors::full_name(wanted) == super::selectors::full_name(id);
    };
    let (tag, id) = (
        super::selectors::full_name(tag),
        super::selectors::full_name(id),
    );
    match registry {
        "minecraft:block" => {
            BlockInfo::by_name(&id).is_some_and(|b| block_has_tag(b.default_state, &tag))
        }
        "minecraft:item" => levitas_registry::item_has_tag(&id, &tag),
        "minecraft:entity_type" => super::selectors::entity_has_tag(&id, &tag),
        _ => {
            let number = super::grammar::registry_names(registry)
                .iter()
                .position(|n| *n == id);
            let tags = levitas_registry::TagRegistry::get(registry);
            match (number, tags) {
                (Some(n), Some(t)) => t.members(&tag).binary_search(&(n as i64)).is_ok(),
                _ => false,
            }
        }
    }
}

/// A block as commands write it: `oak_stairs[facing=north]{...}`.
#[derive(Debug, Clone)]
pub(super) struct BlockValue {
    pub state: u16,
    pub nbt: Option<Compound>,
}

/// What a block predicate asks for: a block or a `#tag`, properties, and data.
#[derive(Debug, Clone)]
pub(super) struct BlockTest {
    /// The block, or the tag with its `#`.
    id: String,
    properties: Vec<(String, String)>,
    nbt: Option<Tag>,
}

/// The grammar has read it before, so nothing much can be wrong with it.
fn block_parts(text: &str) -> Parsed<BlockTest> {
    let mut c = Cursor::new(text);
    let tag = c.eat("#");
    let mut id = c.id()?;
    if tag {
        id.insert(0, '#');
    }
    let mut properties = Vec::new();
    if c.eat("[") {
        loop {
            c.skip_space();
            if c.eat("]") {
                break;
            }
            let key = c.string()?;
            c.skip_space();
            c.expect('=')?;
            c.skip_space();
            properties.push((key, c.string()?));
            c.skip_space();
            if !c.eat(",") && c.peek() != Some(']') {
                c.expect(']')?;
            }
        }
    }
    let nbt = match c.peek() {
        Some('{') => Some(Tag::Compound(c.compound()?)),
        _ => None,
    };
    Ok(BlockTest {
        id,
        properties,
        nbt,
    })
}

impl BlockValue {
    pub fn read(text: &str) -> Parsed<BlockValue> {
        let parts = block_parts(text)?;
        let info = BlockInfo::by_name(&parts.id).ok_or_else(|| {
            fail(
                "argument.block.id.invalid",
                "Unknown block type '%s'",
                vec![parts.id.as_str().into()],
            )
        })?;
        let pairs = parts.properties.iter();
        Ok(BlockValue {
            state: info.state_with(pairs.map(|(k, v)| (k.as_str(), v.as_str()))),
            nbt: match parts.nbt {
                Some(Tag::Compound(c)) => Some(c),
                _ => None,
            },
        })
    }
}

impl BlockTest {
    pub fn read(text: &str) -> Parsed<BlockTest> {
        block_parts(text)
    }

    pub fn fits(&self, w: &World, pos: BlockPos, state: u16) -> bool {
        let info = BlockInfo::of(state);
        let is = match self.id.strip_prefix('#') {
            Some(tag) => block_has_tag(state, tag),
            None => info.name == self.id,
        };
        is && self
            .properties
            .iter()
            .all(|(k, v)| info.property(state, k) == Some(v.as_str()))
            && self.nbt.as_ref().is_none_or(|want| {
                w.block_nbt(pos)
                    .is_some_and(|nbt| crate::snbt::matches(want, &Tag::Compound(nbt)))
            })
    }
}

/// The least and greatest corner of the box two blocks span.
pub(super) fn corners(a: BlockPos, b: BlockPos) -> (BlockPos, BlockPos) {
    (
        BlockPos::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z)),
        BlockPos::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z)),
    )
}

pub(super) fn volume(min: BlockPos, max: BlockPos) -> i64 {
    let side = |a: i32, b: i32| i64::from(b) - i64::from(a) + 1;
    side(min.x, max.x)
        .saturating_mul(side(min.y, max.y))
        .saturating_mul(side(min.z, max.z))
}

/// Checks a box against `max_block_modifications`.
fn small_enough(key: &str, min: BlockPos, max: BlockPos) -> Parsed<()> {
    let limit = match crate::rules::int("max_block_modifications") {
        v if v > 0 => v,
        _ => FILL_LIMIT_DEFAULT,
    };
    let volume = volume(min, max);
    if volume > i64::from(limit) {
        return Err(fail(
            key,
            "Too many blocks in the specified area (maximum %s, specified %s)",
            vec![limit.into(), volume.into()],
        ));
    }
    Ok(())
}

fn each_block(min: BlockPos, max: BlockPos) -> impl Iterator<Item = BlockPos> {
    (min.y..=max.y).flat_map(move |y| {
        (min.x..=max.x).flat_map(move |x| (min.z..=max.z).map(move |z| BlockPos::new(x, y, z)))
    })
}

fn spot(pos: BlockPos) -> Vec<Text> {
    vec![pos.x.into(), pos.y.into(), pos.z.into()]
}

impl World {
    /// Whether every block of a box is there to be read and changed.
    pub(super) fn is_loaded(&self, min: BlockPos, max: BlockPos) -> bool {
        let height = self.dimension.min_y()..=self.dimension.top_y();
        height.contains(&min.y)
            && height.contains(&max.y)
            && (min.x.div_euclid(16)..=max.x.div_euclid(16)).all(|x| {
                (min.z.div_euclid(16)..=max.z.div_euclid(16))
                    .all(|z| self.chunks.contains_key(&(x, z)))
            })
    }

    /// Puts a block somewhere the way a command does: the old block's contents go, the new
    /// block's come, and neighbours are told unless it is to be `strict`.
    pub(super) fn place_by_command(&mut self, pos: BlockPos, block: &BlockValue, strict: bool) {
        self.remove_block_entity(pos);
        if strict {
            self.set_block(pos, block.state);
        } else {
            self.set_block_updating(pos, block.state);
        }
        if let Some(entity) = BlockEntity::for_block(block.state) {
            self.block_entities.insert(pos, entity);
        }
        if let Some(nbt) = &block.nbt {
            let mut all = self.block_nbt(pos).unwrap_or_default();
            crate::data_paths::merge(&mut all, nbt);
            self.set_block_nbt(pos, &all);
        }
    }

    /// Breaks a block with its drops and effect, as `destroy` does.
    fn break_block_for_command(&mut self, pos: BlockPos, old: u16) {
        self.broadcast(
            Writer::packet(clientbound::LEVEL_EVENT)
                .i32(2001)
                .position(pos)
                .i32(i32::from(old))
                .bool(false),
            None,
        );
        self.pop_block(pos, old);
    }

    fn setblock(&mut self, pos: BlockPos, block: &BlockValue, mode: &str) -> Parsed<bool> {
        let old = self.loaded_block(pos).ok_or_else(not_loaded)?;
        match mode {
            "keep" if !is_air(old) => return Ok(false),
            "destroy" if !is_air(old) => self.break_block_for_command(pos, old),
            _ if old == block.state && block.nbt.is_none() => return Ok(false),
            _ => {}
        }
        self.place_by_command(pos, block, mode == "strict");
        Ok(true)
    }

    fn fill(
        &mut self,
        (min, max): (BlockPos, BlockPos),
        block: &BlockValue,
        filter: Option<&BlockTest>,
        mode: &str,
    ) -> Parsed<i32> {
        if !self.is_loaded(min, max) {
            return Err(not_loaded());
        }
        let air = BlockValue {
            state: block::AIR,
            nbt: None,
        };
        let is_edge = |p: BlockPos| {
            [
                (p.x, min.x, max.x),
                (p.y, min.y, max.y),
                (p.z, min.z, max.z),
            ]
            .iter()
            .any(|&(v, from, to)| v == from || v == to)
        };
        let mut changed = 0;
        for pos in each_block(min, max) {
            let Some(old) = self.loaded_block(pos) else {
                continue;
            };
            if filter.is_some_and(|f| !f.fits(self, pos, old)) {
                continue;
            }
            let new = match mode {
                "hollow" if !is_edge(pos) => &air,
                "outline" if !is_edge(pos) => continue,
                "keep" if !is_air(old) => continue,
                _ => block,
            };
            if old == new.state && new.nbt.is_none() {
                continue;
            }
            if mode == "destroy" && !is_air(old) {
                self.break_block_for_command(pos, old);
            }
            self.place_by_command(pos, new, mode == "strict");
            changed += 1;
        }
        Ok(changed)
    }

    /// Reads a box of blocks for `/clone`, with what they hold; `gone` takes them away.
    fn copy_blocks(
        &mut self,
        (min, max): (BlockPos, BlockPos),
        wanted: impl Fn(&World, BlockPos, u16) -> bool,
        gone: bool,
    ) -> Parsed<Vec<(BlockPos, BlockValue)>> {
        if !self.is_loaded(min, max) {
            return Err(not_loaded());
        }
        let mut out = Vec::new();
        for pos in each_block(min, max) {
            let Some(state) = self.loaded_block(pos) else {
                continue;
            };
            if wanted(self, pos, state) {
                let nbt = self.block_nbt(pos);
                out.push((pos, BlockValue { state, nbt }));
            }
        }
        if gone {
            for (pos, block) in &out {
                if !is_air(block.state) {
                    // Moved, not dropped: what it held goes with the copy.
                    self.block_entities.remove(pos);
                    self.set_block(*pos, block::AIR);
                }
            }
            for (pos, _) in &out {
                self.update_neighbors(*pos);
            }
        }
        Ok(out)
    }

    /// Whether two boxes hold the same: `None` if not all is loaded, `Some(None)` if they
    /// differ, otherwise how many blocks were compared.
    pub(super) fn same_blocks(
        &self,
        min: BlockPos,
        max: BlockPos,
        there: BlockPos,
        masked: bool,
    ) -> Option<Option<i32>> {
        let to = |p: BlockPos| {
            BlockPos::new(
                p.x - min.x + there.x,
                p.y - min.y + there.y,
                p.z - min.z + there.z,
            )
        };
        if !self.is_loaded(min, max) || !self.is_loaded(there, to(max)) {
            return None;
        }
        let mut compared = 0;
        for pos in each_block(min, max) {
            let state = self.loaded_block(pos)?;
            if masked && is_air(state) {
                continue;
            }
            let other = to(pos);
            let data = |p: BlockPos| {
                self.block_nbt(p).map(|mut nbt| {
                    for key in ["x", "y", "z"] {
                        nbt.remove(key);
                    }
                    nbt
                })
            };
            if self.loaded_block(other)? != state || data(pos) != data(other) {
                return Some(None);
            }
            compared += 1;
        }
        Some(Some(compared))
    }

    /// Changes the biomes of a box, in cells of four blocks. Returns how many cells
    /// changed, or `None` if not all is loaded.
    fn fill_biome(
        &mut self,
        (min, max): (BlockPos, BlockPos),
        biome: u16,
        only: Option<&str>,
    ) -> Option<i32> {
        if !self.is_loaded(min, max) {
            return None;
        }
        let cells = |a: i32, b: i32| (a >> 2)..=(b >> 2);
        let mut changed = 0;
        let mut chunks = std::collections::BTreeSet::new();
        for x in cells(min.x, max.x) {
            for z in cells(min.z, max.z) {
                for y in cells(min.y, max.y) {
                    let at = [x * 4, y * 4, z * 4];
                    let old = self.biome_at(at[0], at[1], at[2])?;
                    let fits = |w: &str| is_or_has("minecraft:worldgen/biome", &old, w);
                    if only.is_some_and(|w| !fits(w)) {
                        continue;
                    }
                    let chunk = (at[0].div_euclid(16), at[2].div_euclid(16));
                    let c = self.chunks.get_mut(&chunk)?;
                    let (lx, lz) = ((at[0] & 15) as usize, (at[2] & 15) as usize);
                    c.set_biome(lx, at[1], lz, biome);
                    changed += 1;
                    chunks.insert(chunk);
                }
            }
        }
        for (x, z) in chunks {
            self.dirty.insert((x, z));
            // Whoever sees the chunk is shown it anew.
            let shown = self.chunk_frame(x, z);
            for p in self.players.values_mut() {
                if p.loaded.contains(&(x, z)) {
                    p.deliver(&shown);
                }
            }
        }
        Some(changed)
    }

    /// Makes an entity for `/summon`: a mob with what a spawned one gets, or anything as
    /// its data says.
    pub(super) fn summon_entity(
        &mut self,
        kind: &str,
        pos: [f64; 3],
        mut nbt: Option<Compound>,
    ) -> Parsed<selectors::Found> {
        // Who rides it comes along, one after the other: the data may nest deeply.
        let mut waiting: Vec<(i32, Compound)> = Vec::new();
        let riders = riders_of(nbt.as_mut());
        let made = self.summon_one(kind, pos, nbt)?;
        waiting.extend(riders.into_iter().map(|r| (made.id, r)));
        while let Some((under, mut rider)) = waiting.pop() {
            let kind = super::selectors::full_name(rider.str("id").unwrap_or_default());
            let riders = riders_of(Some(&mut rider));
            if let Ok(up) = self.summon_one(&kind, pos, Some(rider)) {
                self.seat(up.id, under);
                waiting.extend(riders.into_iter().map(|r| (up.id, r)));
            }
        }
        Ok(made)
    }

    fn summon_one(
        &mut self,
        kind: &str,
        pos: [f64; 3],
        nbt: Option<Compound>,
    ) -> Parsed<selectors::Found> {
        let failed = || fail("commands.summon.failed", "Unable to summon entity", vec![]);
        if pos.iter().any(|v| !v.is_finite()) || pos[0].abs() > 3e7 || pos[2].abs() > 3e7 {
            return Err(fail(
                "commands.summon.invalidPosition",
                "Invalid position for summon",
                vec![],
            ));
        }
        if let Some(uuid) = nbt
            .as_ref()
            .and_then(|n| n.int_array("UUID"))
            .and_then(saved_entities::uuid_of)
        {
            let mut there = false;
            self.each_entity(false, &mut |s| there |= s.uuid == uuid);
            if there {
                return Err(fail(
                    "commands.summon.failed.uuid",
                    "Unable to summon entity due to duplicate UUIDs",
                    vec![],
                ));
            }
        }
        if kind == "minecraft:lightning_bolt" {
            self.strike_lightning(pos);
            return Ok(selectors::Found::thing(self.dimension, kind, pos));
        }
        // IDs only count up: whatever comes now has a higher one.
        let before = next_entity_id();
        if let (None, Some(mob)) = (&nbt, mobs::MobKind::from_name(kind)) {
            let mut mob = if mob == mobs::MobKind::Villager {
                let biome = self
                    .biome_at(pos[0] as i32, pos[1] as i32, pos[2] as i32)
                    .unwrap_or_default();
                villagers::summoned(pos, &biome, &mut self.rng)
            } else {
                mobs::Mob::new(mob, pos, &mut self.rng)
            };
            equipment::finalize_spawn(self, &mut mob);
            self.mobs.insert(next_entity_id(), mob);
        } else {
            let (custom, mut nbt) = (nbt.is_some(), nbt.unwrap_or_default());
            nbt.insert("id", kind);
            nbt.insert("Pos", saved_entities::doubles(pos));
            let cell = super::block_index::cell_of(pos);
            match kind {
                // What hangs is told where, and to face south, unless the data says so.
                "minecraft:item_frame"
                | "minecraft:glow_item_frame"
                | "minecraft:painting"
                | "minecraft:leash_knot" => {
                    nbt.insert("block_pos", vec![cell.x, cell.y, cell.z]);
                    if nbt.get("Facing").is_none() {
                        nbt.insert("Facing", 3i8);
                    }
                    if nbt.get("facing").is_none() {
                        nbt.insert("facing", 0i8);
                    }
                }
                "minecraft:tnt" if nbt.get("fuse").is_none() => nbt.insert("fuse", 80i16),
                "minecraft:falling_block" if nbt.get("BlockState").is_none() => {
                    nbt.insert("BlockState", Compound::new().with("Name", "minecraft:sand"))
                }
                _ => {}
            }
            if let Some(state) = nbt.compound("BlockState") {
                let name = super::selectors::full_name(state.str("Name").unwrap_or_default());
                let state = state.clone().with("Name", name);
                nbt.insert("BlockState", state);
            }
            if let Some(mob) = mobs::MobKind::from_name(kind) {
                // What the data leaves out is as in any new one.
                let (health, _) = (nbt.get("Health").is_some(), custom);
                let mut fresh = mobs::Mob::new(mob, pos, &mut self.rng).to_nbt();
                if !health {
                    fresh.remove("Health");
                }
                fresh.remove("UUID");
                crate::data_paths::merge(&mut fresh, &nbt);
                nbt = fresh;
            }
            if !self.summon_flying(kind, pos, &nbt) {
                let kept = |w: &World| w.kept_entities.get(&cell.chunk()).map_or(0, Vec::len);
                let before = kept(self);
                self.load_entity(&nbt, cell.chunk());
                // What Levitas does not know is not left in the world's files.
                if kept(self) > before {
                    if let Some(k) = self.kept_entities.get_mut(&cell.chunk()) {
                        k.truncate(before);
                    }
                }
            }
        }
        let mut found = None;
        self.each_entity(false, &mut |s| {
            if s.id > before && found.is_none_or(|f: entity_data::Seen| s.id < f.id) {
                found = Some(s);
            }
        });
        let id = found.map(|s| s.id).ok_or_else(failed)?;
        self.found(id).ok_or_else(failed)
    }

    /// Fireballs, rockets and clouds, which are not kept in the world's files. A fireball
    /// without a motion goes down.
    fn summon_flying(&mut self, kind: &str, pos: [f64; 3], nbt: &Compound) -> bool {
        let motion = saved_entities::triple_of(nbt, "Motion")
            .filter(|m| m.iter().all(|v| v.is_finite()) && m.iter().any(|v| v.abs() > 1e-6));
        let dir = motion.unwrap_or([0.0, -1.0, 0.0]);
        match kind {
            "minecraft:small_fireball" => self.shoot_fireball(0, "Small Fireball", pos, dir, false),
            "minecraft:fireball" => self.shoot_fireball(0, "Fireball", pos, dir, true),
            "minecraft:dragon_fireball" => self.shoot_dragon_fireball(0, pos, dir),
            "minecraft:firework_rocket" => {
                let item = nbt.compound("FireworksItem").map(Stack::from_nbt);
                let stack = item.filter(|s| !s.is_empty()).unwrap_or_else(|| {
                    Stack::new(ItemInfo::id_of("minecraft:firework_rocket").unwrap_or(0), 1)
                });
                let angled = nbt.int("ShotAtAngle").unwrap_or(0) != 0;
                let vel = motion.unwrap_or([0.0, 0.05, 0.0]);
                self.launch_rocket(stack, pos, vel, None, None, angled);
            }
            "minecraft:area_effect_cloud" => {
                let potion = nbt
                    .compound("potion_contents")
                    .and_then(|p| p.str("potion"));
                let potion = potion.map(super::selectors::full_name);
                let potion = potion.and_then(|p| crate::potions::id(&p));
                let mut cloud = clouds::AreaEffectCloud::new_lingering(pos, potion, None);
                let float = |key: &str, now: f32| {
                    nbt.float(key)
                        .map_or(now, |v| (v as f32).clamp(-32.0, 32.0))
                };
                cloud.radius = float("Radius", cloud.radius).max(0.0);
                cloud.radius_on_use = float("RadiusOnUse", cloud.radius_on_use);
                cloud.radius_per_tick = float("RadiusPerTick", cloud.radius_per_tick);
                let int = |key: &str, now: i32| nbt.int(key).map_or(now, |v| v as i32);
                cloud.duration = int("Duration", cloud.duration);
                cloud.wait_time = int("WaitTime", cloud.wait_time);
                self.show_cloud(cloud);
            }
            _ => return false,
        }
        true
    }

    /// The nearest block of a kind within reach that is loaded.
    fn nearest_poi(&self, wanted: &str, at: BlockPos) -> Option<(BlockPos, String)> {
        let mut fits: HashMap<u16, Option<&'static str>> = HashMap::new();
        let fits = std::cell::RefCell::new(&mut fits);
        let poi = |state: u16| -> Option<&'static str> {
            *fits.borrow_mut().entry(state).or_insert_with(|| {
                poi_of(state).filter(|p| is_or_has("minecraft:point_of_interest_type", p, wanted))
            })
        };
        let mut best: Option<(i64, BlockPos, &str)> = None;
        for (&(x, z), chunk) in &self.chunks {
            let off = |c: i32, v: i32| (c * 16 - v).max(v - c * 16 - 15).max(0);
            if off(x, at.x) > POI_REACH || off(z, at.z) > POI_REACH {
                continue;
            }
            for (s, section) in chunk.sections().iter().enumerate() {
                if section.is_empty() || !section.blocks().may_contain_any(|b| poi(b).is_some()) {
                    continue;
                }
                for (i, &state) in section.blocks().values().iter().enumerate() {
                    let Some(name) = poi(state) else {
                        continue;
                    };
                    let pos = BlockPos::new(
                        x * 16 + (i & 15) as i32,
                        MIN_Y + (s * 16 + (i >> 8)) as i32,
                        z * 16 + ((i >> 4) & 15) as i32,
                    );
                    let far = [pos.x - at.x, pos.y - at.y, pos.z - at.z]
                        .map(|d| i64::from(d) * i64::from(d))
                        .iter()
                        .sum::<i64>();
                    let reach = i64::from(POI_REACH).pow(2);
                    if far <= reach && best.is_none_or(|b| far < b.0) {
                        best = Some((far, pos, name));
                    }
                }
            }
        }
        best.map(|(_, pos, name)| (pos, name.to_owned()))
    }
}

/// The point of interest a block is (Minecraft Wiki: Point of Interest).
fn poi_of(state: u16) -> Option<&'static str> {
    let info = BlockInfo::of(state);
    let prop = |name: &str, value: &str| info.property(state, name) == Some(value);
    Some(match info.name.strip_prefix("minecraft:")? {
        "blast_furnace" => "minecraft:armorer",
        "smoker" => "minecraft:butcher",
        "cartography_table" => "minecraft:cartographer",
        "brewing_stand" => "minecraft:cleric",
        "composter" => "minecraft:farmer",
        "barrel" => "minecraft:fisherman",
        "fletching_table" => "minecraft:fletcher",
        "cauldron" | "water_cauldron" | "lava_cauldron" | "powder_snow_cauldron" => {
            "minecraft:leatherworker"
        }
        "lectern" => "minecraft:librarian",
        "stonecutter" => "minecraft:mason",
        "loom" => "minecraft:shepherd",
        "smithing_table" => "minecraft:toolsmith",
        "grindstone" => "minecraft:weaponsmith",
        "bell" => "minecraft:meeting",
        "beehive" => "minecraft:beehive",
        "bee_nest" => "minecraft:bee_nest",
        "nether_portal" => "minecraft:nether_portal",
        "lodestone" => "minecraft:lodestone",
        "lightning_rod" => "minecraft:lightning_rod",
        n if n.ends_with("lightning_rod") => "minecraft:lightning_rod",
        // A bed is one where its head is.
        n if n.ends_with("_bed") && prop("part", "head") => "minecraft:home",
        _ => return None,
    })
}

async fn setblock(a: Args<'_>) -> Parsed<i32> {
    let pos = a.block("pos")?;
    let block = BlockValue::read(a.text("block"))?;
    let mode = a.last().to_owned();
    let done =
        a.cx.at(a.src.dimension, move |w| w.setblock(pos, &block, &mode))
            .await??;
    if !done {
        return Err(fail(
            "commands.setblock.failed",
            "Could not set the block",
            vec![],
        ));
    }
    a.say(
        "commands.setblock.success",
        "Changed the block at %s, %s, %s",
        spot(pos),
    )
    .await;
    Ok(1)
}

async fn fill(a: Args<'_>) -> Parsed<i32> {
    let area = corners(a.block("from")?, a.block("to")?);
    small_enough("commands.fill.toobig", area.0, area.1)?;
    let block = BlockValue::read(a.text("block"))?;
    let filter = a.get("filter").map(BlockTest::read).transpose()?;
    let mode = a.last().to_owned();
    let changed =
        a.cx.at(a.src.dimension, move |w| {
            w.fill(area, &block, filter.as_ref(), &mode)
        })
        .await??;
    if changed == 0 {
        return Err(fail(
            "commands.fill.failed",
            "No blocks were filled",
            vec![],
        ));
    }
    a.say(
        "commands.fill.success",
        "Successfully filled %s block(s)",
        vec![changed.into()],
    )
    .await;
    Ok(changed)
}

async fn clone(a: Args<'_>) -> Parsed<i32> {
    let dimension = |name: &str| match a.get(name) {
        Some(_) => Dimension::from_name(&a.id(name)).ok_or_else(not_loaded),
        None => Ok(a.src.dimension),
    };
    let (from, to) = (dimension("sourceDimension")?, dimension("targetDimension")?);
    let (min, max) = corners(a.block("begin")?, a.block("end")?);
    let start = a.block("destination")?;
    small_enough("commands.clone.toobig", min, max)?;
    let moved = move |p: BlockPos| {
        BlockPos::new(
            p.x - min.x + start.x,
            p.y - min.y + start.y,
            p.z - min.z + start.z,
        )
    };
    let end = moved(max);
    let overlaps = from == to
        && start.x <= max.x
        && end.x >= min.x
        && start.y <= max.y
        && end.y >= min.y
        && start.z <= max.z
        && end.z >= min.z;
    let (force, gone) = (a.last() == "force", a.last() == "move");
    if overlaps && !force && !gone {
        return Err(fail(
            "commands.clone.overlap",
            "The source and destination areas cannot overlap",
            vec![],
        ));
    }
    let strict = a.has("strict");
    let masked = a.has("masked");
    let filter = a.get("filter").map(BlockTest::read).transpose()?;
    // Where it goes has to be there before anything is taken away.
    let there = a.cx.at(to, move |w| w.is_loaded(start, end)).await?;
    if !there {
        return Err(not_loaded());
    }
    let blocks =
        a.cx.at(from, move |w| {
            let wanted = |w: &World, pos: BlockPos, state: u16| {
                !(masked && is_air(state)) && filter.as_ref().is_none_or(|f| f.fits(w, pos, state))
            };
            w.copy_blocks((min, max), wanted, gone)
        })
        .await??;
    let cloned =
        a.cx.at(to, move |w| {
            for (pos, block) in &blocks {
                let at = moved(*pos);
                if w.loaded_block(at) != Some(block.state) || block.nbt.is_some() {
                    w.place_by_command(at, block, strict);
                }
            }
            blocks.len() as i32
        })
        .await?;
    if cloned == 0 {
        return Err(fail(
            "commands.clone.failed",
            "No blocks were cloned",
            vec![],
        ));
    }
    a.say(
        "commands.clone.success",
        "Successfully cloned %s block(s)",
        vec![cloned.into()],
    )
    .await;
    Ok(cloned)
}

async fn fillbiome(a: Args<'_>) -> Parsed<i32> {
    let (min, max) = corners(a.block("from")?, a.block("to")?);
    small_enough("commands.fillbiome.toobig", min, max)?;
    let biome = SyncedRegistry::get("minecraft:worldgen/biome")
        .and_then(|r| r.id_of(&a.id("biome")))
        .unwrap_or(0) as u16;
    let only = a.get("filter").map(str::to_owned);
    let changed =
        a.cx.at(a.src.dimension, move |w| {
            w.fill_biome((min, max), biome, only.as_deref())
        })
        .await?
        .ok_or_else(not_loaded)?;
    let mut with = vec![changed.into()];
    with.extend(spot(min));
    with.extend(spot(max));
    a.say(
        "commands.fillbiome.success.count",
        "%s biome entry(s) set between %s, %s, %s and %s, %s, %s",
        with,
    )
    .await;
    Ok(changed)
}

/// Has something worked out on a thread of its own while the command waits, so that no
/// world does.
async fn worked_out<T: Send + 'static>(
    a: &Args<'_>,
    f: impl FnOnce(&dyn Terrain) -> T + Send + 'static,
) -> Parsed<Option<T>> {
    let out = Arc::new(Mutex::new(None));
    let into = out.clone();
    let (terrain, busy) =
        a.cx.at(a.src.dimension, |w| {
            (w.terrain.clone(), w.searching.clone())
        })
        .await?;
    if !busy.begin() {
        return Err(fail(
            "commands.levitas.locate.busy",
            "Something else is being looked for already",
            vec![],
        ));
    }
    let over = busy.clone();
    let started = std::thread::Builder::new()
        .name("levitas-locate".to_owned())
        .spawn(move || {
            // Whatever happens to the search, the next one may begin.
            struct End(super::command_runs::Busy);
            impl Drop for End {
                fn drop(&mut self) {
                    self.0.end();
                }
            }
            let _end = End(over);
            let found = f(&*terrain);
            *into.lock().unwrap_or_else(|e| e.into_inner()) = Some(found);
        });
    if started.is_err() {
        busy.end();
        return Ok(None);
    }
    for _ in 0..SEARCH_TICKS {
        let found = out.lock().unwrap_or_else(|e| e.into_inner()).take();
        if found.is_some() {
            return Ok(found);
        }
        a.cx.tick().await;
    }
    Ok(None)
}

/// Coordinates that suggest going there when clicked.
fn way_to(x: i32, y: Option<i32>, z: i32) -> Text {
    let y = y.map_or("~".to_owned(), |y| y.to_string());
    Text::tr(
        "chat.square_brackets",
        "[%s]",
        vec![Text::tr(
            "chat.coordinates",
            "%s, %s, %s",
            vec![x.into(), y.as_str().into(), z.into()],
        )],
    )
    .with("color", "green")
    .with(
        "click_event",
        Compound::new()
            .with("action", "suggest_command")
            .with("command", format!("/tp @s {x} {y} {z}")),
    )
    .with(
        "hover_event",
        Compound::new().with("action", "show_text").with(
            "value",
            Text::tr("chat.coordinates.tooltip", "Click to teleport", vec![]).into_tag(),
        ),
    )
}

async fn locate(a: Args<'_>) -> Parsed<i32> {
    let from = super::block_index::cell_of(a.src.pos);
    let what = a.after("locate").to_owned();
    let wanted = a.text(&what).to_owned();
    let nothing = |key: &str, english: &str| fail(key, english, vec![wanted.as_str().into()]);
    // (what it is, where, whether the height is known)
    let (name, at, high) = match what.as_str() {
        "structure" => {
            let kinds = structures_of(&wanted).ok_or_else(|| {
                nothing(
                    "commands.locate.structure.invalid",
                    "There is no structure with type \"%s\"",
                )
            })?;
            let found = worked_out(&a, move |t| nearest_structure(t, &kinds, from)).await?;
            let (name, at) = found.flatten().ok_or_else(|| {
                nothing(
                    "commands.locate.structure.not_found",
                    "Could not find a structure of type \"%s\" nearby",
                )
            })?;
            (name, at, false)
        }
        "biome" => {
            let names: Vec<String> = super::grammar::registry_names("minecraft:worldgen/biome")
                .iter()
                .filter(|b| is_or_has("minecraft:worldgen/biome", b, &wanted))
                .map(|b| (*b).to_owned())
                .collect();
            let found = worked_out(&a, move |t| {
                t.biome_near(&names, [from.x, from.y, from.z], BIOME_REACH, BIOME_STEP)
            })
            .await?;
            let (name, at) = found.flatten().ok_or_else(|| {
                nothing(
                    "commands.locate.biome.not_found",
                    "Could not find a biome of type \"%s\" within reasonable distance",
                )
            })?;
            (name, at, true)
        }
        _ => {
            let kind = wanted.clone();
            let found =
                a.cx.at(a.src.dimension, move |w| w.nearest_poi(&kind, from))
                    .await?;
            let (pos, name) = found.ok_or_else(|| {
                nothing(
                    "commands.locate.poi.not_found",
                    "Could not find a point of interest of type \"%s\" within reasonable distance",
                )
            })?;
            (name, [pos.x, pos.y, pos.z], true)
        }
    };
    let off = [at[0] - from.x, at[1] - from.y, at[2] - from.z].map(f64::from);
    let far = if high {
        off.iter().map(|d| d * d).sum::<f64>().sqrt()
    } else {
        off[0].hypot(off[2])
    } as i32;
    let shown = if wanted.starts_with('#') {
        format!("{wanted} ({name})")
    } else {
        name
    };
    a.answer(
        &format!("commands.locate.{what}.success"),
        "The nearest %s is at %s (%s blocks away)",
        vec![
            shown.into(),
            way_to(at[0], high.then_some(at[1]), at[2]),
            far.into(),
        ],
    )
    .await;
    Ok(far)
}

/// The structures a name or `#tag` stands for. The tags of structures are the wiki's, as
/// Structure tag (Java Edition) lists them.
pub(super) fn structures_of(wanted: &str) -> Option<Vec<String>> {
    let all = super::grammar::registry_names("minecraft:worldgen/structure");
    let id = super::selectors::full_name(wanted.strip_prefix('#').unwrap_or(wanted));
    if !wanted.starts_with('#') {
        return all.contains(&id.as_str()).then(|| vec![id]);
    }
    let start = match id.strip_prefix("minecraft:")? {
        "village" => "village_",
        "mineshaft" => "mineshaft",
        "ocean_ruin" => "ocean_ruin_",
        "ruined_portal" => "ruined_portal",
        "shipwreck" => "shipwreck",
        "eye_of_ender_located" => "stronghold",
        "dolphin_located" => {
            return Some(
                all.iter()
                    .filter(|n| n.contains("ocean_ruin") || n.contains("shipwreck"))
                    .map(|n| (*n).to_owned())
                    .collect(),
            )
        }
        "on_ocean_explorer_maps" => "monument",
        "on_woodland_explorer_maps" => "mansion",
        "on_treasure_maps" => "buried_treasure",
        "on_trial_chambers_maps" => "trial_chambers",
        "cats_spawn_in" | "cats_spawn_as_black" | "on_swamp_explorer_maps" => "swamp_hut",
        "on_jungle_explorer_maps" => "jungle_pyramid",
        "on_desert_village_maps" => "village_desert",
        "on_plains_village_maps" => "village_plains",
        "on_savanna_village_maps" => "village_savanna",
        "on_snowy_village_maps" => "village_snowy",
        "on_taiga_village_maps" => "village_taiga",
        _ => return None,
    };
    let start = format!("minecraft:{start}");
    let fits = all.iter().filter(|n| n.starts_with(&start));
    Some(fits.map(|n| (*n).to_owned()).collect())
}

fn nearest_structure(
    t: &dyn Terrain,
    kinds: &[String],
    from: BlockPos,
) -> Option<(String, [i32; 3])> {
    let mut best: Option<(i64, String, [i32; 3])> = None;
    for kind in kinds {
        let at = if kind == "minecraft:stronghold" {
            // Their places are worked out on first use.
            let mut tries = 0;
            loop {
                match t.stronghold_near(from.x, from.z) {
                    Ok(at) => break at,
                    Err(()) if tries < 600 => {
                        tries += 1;
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    Err(()) => break None,
                }
            }
        } else {
            t.structure_near(kind, from.x, from.z, STRUCTURE_REACH)
        };
        let Some(at) = at else {
            continue;
        };
        let far = i64::from(at[0] - from.x).pow(2) + i64::from(at[2] - from.z).pow(2);
        if best.as_ref().is_none_or(|b| far < b.0) {
            best = Some((far, kind.clone(), at));
        }
    }
    best.map(|(_, kind, at)| (kind, at))
}

/// Takes the riders out of an entity's data.
fn riders_of(nbt: Option<&mut Compound>) -> Vec<Compound> {
    let riders = nbt.and_then(|n| n.remove("Passengers"));
    riders
        .iter()
        .flat_map(|r| r.as_list().unwrap_or_default())
        .filter_map(|r| r.as_compound().cloned())
        .collect()
}

async fn summon(a: Args<'_>) -> Parsed<i32> {
    let kind = a.id("entity");
    let pos = match a.get("pos") {
        Some(_) => a.position("pos")?,
        None => a.src.pos,
    };
    let nbt = a.get("nbt").map(|_| a.compound("nbt")).transpose()?;
    let made =
        a.cx.at(a.src.dimension, move |w| w.summon_entity(&kind, pos, nbt))
            .await??;
    a.say(
        "commands.summon.success",
        "Summoned new %s",
        vec![made.text],
    )
    .await;
    Ok(1)
}

async fn particle(a: Args<'_>) -> Parsed<i32> {
    let particle = Particle::read(a.text("name"))?;
    let spread = match a.get("delta") {
        Some(_) => {
            // Plain numbers, whatever block they would be the middle of.
            let words: Vec<&str> = a.text("delta").split(' ').collect();
            a.src.coordinates(&words).ok_or_else(|| {
                fail(
                    "argument.pos.missing.double",
                    "Expected a coordinate",
                    vec![],
                )
            })?
        }
        None => [0.0; 3],
    };
    let cloud = Cloud {
        at: match a.get("pos") {
            Some(_) => a.position("pos")?,
            None => a.src.pos,
        },
        spread,
        speed: a.number("speed").unwrap_or(0.0),
        count: a.int("count", 0),
        force: a.has("force"),
    };
    let viewers = match a.get("viewers") {
        Some(_) => Some(
            a.players("viewers")
                .await?
                .iter()
                .map(|f| f.id)
                .collect::<Vec<_>>(),
        ),
        None => None,
    };
    let name = particle.name.clone();
    let shown =
        a.cx.at(a.src.dimension, move |w| {
            w.show_particles(&particle, &cloud, viewers.as_deref())
        })
        .await?;
    if shown == 0 {
        return Err(fail(
            "commands.particle.failed",
            "The particle was not visible for anybody",
            vec![],
        ));
    }
    a.say(
        "commands.particle.success",
        "Displaying particle %s",
        vec![name.into()],
    )
    .await;
    Ok(shown)
}

async fn setworldspawn(a: Args<'_>) -> Parsed<i32> {
    if a.src.dimension != Dimension::Overworld {
        return Err(fail(
            "commands.setworldspawn.failure.not_overworld",
            "Can only set the world spawn for overworld",
            vec![],
        ));
    }
    let pos = match a.get("pos") {
        Some(_) => a.block("pos")?,
        None => super::block_index::cell_of(a.src.pos),
    };
    let (yaw, pitch) = match a.get("rotation") {
        Some(_) => super::execute::rotation(&a, "rotation")?,
        None => (0.0, 0.0),
    };
    a.cx.at(Dimension::Overworld, move |w| {
        w.spawn = [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y),
            f64::from(pos.z) + 0.5,
        ];
        w.spawn_look = (yaw, pitch);
        // Compasses point there.
        w.post_all(|_| Event::WorldSpawn(pos, (yaw, pitch)));
        w.tell_world_spawn(pos, (yaw, pitch));
    })
    .await?;
    let mut with = spot(pos);
    with.extend([yaw.into(), pitch.into(), Dimension::Overworld.name().into()]);
    a.say(
        "commands.setworldspawn.success",
        "Set the world spawn point to %s, %s, %s [%s, %s] in %s",
        with,
    )
    .await;
    Ok(1)
}

async fn time(a: Args<'_>) -> Parsed<i32> {
    let default = match a.src.dimension {
        Dimension::Overworld => Some("minecraft:overworld"),
        Dimension::End => Some("minecraft:the_end"),
        Dimension::Nether => None,
    };
    let clock = match a.get("clock") {
        Some(_) => a.id("clock"),
        None => default
            .ok_or_else(|| {
                fail(
                    "commands.time.no_default_clock",
                    "There is no default clock in this dimension",
                    vec![],
                )
            })?
            .to_owned(),
    };
    let i = Clocks::index(&clock).ok_or_else(|| {
        fail(
            "argument.resource.not_found",
            "Can't find element '%s' of type '%s'",
            vec![clock.as_str().into(), "minecraft:world_clock".into()],
        )
    })?;
    let name = Text::from(clock.as_str());
    let at = Dimension::Overworld;
    if a.has("query") {
        let (age, total) = a.cx.at(at, move |w| (w.tick as i64, w.clock(i))).await?;
        if a.last() == "gametime" {
            let shown = (age % i64::from(i32::MAX)) as i32;
            a.answer(
                "commands.time.query.gametime",
                "The game time is %s tick(s)",
                vec![shown.into()],
            )
            .await;
            return Ok(shown);
        }
        if a.get("timeline").is_none() {
            let day = a.last() == "daytime"; // the short form main had
            let shown = if day {
                total.rem_euclid(super::time::DAY_TICKS)
            } else {
                total
            };
            a.answer(
                "commands.time.query.absolute",
                "The clock %s is at %s tick(s)",
                vec![name, shown.into()],
            )
            .await;
            return Ok(shown as i32);
        }
        let timeline = a.id("timeline");
        let known = super::time::TIMELINES.iter().find(|t| t.0 == timeline);
        let Some(&(_, period)) = known.filter(|_| i == 0) else {
            return Err(fail(
                "commands.time.wrong_timeline_for_clock",
                "Timeline %s does not use clock %s",
                vec![timeline.into(), name],
            ));
        };
        let line = Text::from(timeline);
        if a.last() == "repetition" {
            let n = period.map_or(0, |p| total.div_euclid(p));
            a.answer(
                "commands.time.query.timeline.repetitions",
                "Timeline %s has repeated %s time(s)",
                vec![line, n.into()],
            )
            .await;
            return Ok(n as i32);
        }
        let now = period.map_or(total, |p| total.rem_euclid(p));
        a.answer(
            "commands.time.query.timeline",
            "Timeline %s is at %s tick(s)",
            vec![line, now.into()],
        )
        .await;
        return Ok(now as i32);
    }
    let same = |key: &str, english: &str| Err::<i32, Fail>(fail(key, english, vec![name.clone()]));
    if matches!(a.last(), "pause" | "resume") {
        let pause = a.last() == "pause";
        let was = a.cx.at(at, move |w| w.pause_clock(i, pause)).await?;
        if was == pause {
            return match pause {
                true => same("commands.time.already_paused", "Clock %s is already paused"),
                false => same(
                    "commands.time.already_running",
                    "Clock %s is already running",
                ),
            };
        }
        match pause {
            true => {
                a.say("commands.time.pause", "Paused clock %s", vec![name])
                    .await
            }
            false => {
                a.say("commands.time.resume", "Resumed clock %s", vec![name])
                    .await
            }
        }
        return Ok(1);
    }
    if a.last() == "<rate>" {
        let rate = a.number("rate").unwrap_or(1.0);
        let was = a.cx.at(at, move |w| w.rate_clock(i, rate)).await?;
        if was == rate {
            return same(
                "commands.time.same_rate",
                "Clock %s already runs at that rate",
            );
        }
        a.say(
            "commands.time.rate",
            "Set the rate of clock %s to %s",
            vec![name, rate.into()],
        )
        .await;
        return Ok(1);
    }
    let add = a.has("add");
    let ticks = match a.get("timemarker") {
        Some(_) => {
            let marker = a.id("timemarker");
            let known = super::time::MARKERS.iter();
            let mut found =
                known.filter(|m| i == 0 && marker.strip_prefix("minecraft:") == Some(m.0));
            match found.next() {
                Some(m) => m.1,
                None => {
                    return Err(fail(
                        "commands.time.set.unknown_marker",
                        "Clock %s has no time marker %s",
                        vec![name, marker.into()],
                    ))
                }
            }
        }
        None => i64::from(a.ticks("time")),
    };
    let now = a.cx.at(at, move |w| w.set_clock(i, ticks, add)).await?;
    a.say(
        "commands.time.set.absolute",
        "Set the clock %s to %s tick(s)",
        vec![name, now.into()],
    )
    .await;
    Ok(now as i32)
}

async fn weather(a: Args<'_>) -> Parsed<i32> {
    let kind = a.after("weather").to_owned();
    let ticks = a.get("duration").map(|_| a.ticks("duration"));
    let (key, english) = match kind.as_str() {
        "clear" => ("commands.weather.set.clear", "Set the weather to clear"),
        "rain" => ("commands.weather.set.rain", "Set the weather to rain"),
        _ => (
            "commands.weather.set.thunder",
            "Set the weather to rain & thunder",
        ),
    };
    // There is one weather, the overworld's.
    a.cx.at(Dimension::Overworld, move |w| w.set_weather(&kind, ticks))
        .await?;
    a.say(key, english, vec![]).await;
    Ok(ticks.unwrap_or(-1))
}
