//! Animals, water mobs and bats that come back over time, and where slimes appear.
//!
//! Behaviour follows the Minecraft Wiki (Mob spawning, Slime, Moon, the mobs' own pages):
//! - Mobs come in categories, each with its own cap per player: 10 creatures (land
//!   animals), 15 ambient mobs (bats), 5 axolotls, 5 underground water creatures (glow
//!   squid), 5 water creatures (squid, dolphins, nautiluses) and 20 water ambient mobs
//!   (fish). Mobs within 128 blocks of a player count, persistent, named and riding ones
//!   do not; the caps for the whole world grow with the chunks players are near.
//! - Every 400 ticks each loaded chunk near a player whose creature cap is not reached
//!   tries to spawn up to three packs of a kind from its biome's list, each at a random
//!   height with its members a few blocks apart. The other categories try all the time;
//!   like Levitas' monsters they do so in a few random chunks around each player instead
//!   of in all of them, which fills the caps in seconds all the same.
//! - Nothing appears within 24 blocks of a player, nor beyond 128 blocks of all of them
//!   (64 for fish).
//! - Land animals need a light of 9 or more (day or night alike), room for their body, and
//!   the ground of their kind (the `*_spawnable_on` block tags): turtles sand near the sea
//!   level, polar bears ice on frozen oceans, ocelots also leaves (and one try in three
//!   fails), and so on. Striders appear on top of lava, whatever the light. Bats need
//!   dark stone (light 3 or less) without sky above.
//! - Squid, dolphins and fish need water above and below them, from 13 blocks under the
//!   sea level up to it (nautiluses 25 to 5 under it; tropical fish of lush caves any
//!   height), glow squid only darkness and y 30 or lower, axolotls clay
//!   below.
//! - Farm animals, rabbits, turtles, ocelots, striders and squid are babies 5% of the
//!   time, dolphins 10%.
//! - Water mobs and bats despawn like monsters: always beyond 128 blocks from every player
//!   (64 for fish), now and then beyond 32 (`World::despawns`). Tamed, named and bucketed
//!   ones stay, and so do axolotls and hoglins fed by a player or born from breeding, and
//!   nautiluses a player has used in any way. Land animals never despawn; as in Java
//!   Edition, fed and bred ones still count towards the cap (only in Bedrock Edition does
//!   feeding make every mob persistent), but those given a saddle, carpet or harness
//!   do not.
//! - Slimes appear in slime chunks below y 40, one try in ten, whatever the light; and in
//!   the swamps (`allows_surface_slime_spawns`) from y 51 to 69, half the time, where the
//!   light is at most a roll of 0 to 7 and the lit share of the moon beats another roll.
//!   They and magma cubes need room for a big one, and are bigger the higher the clamped
//!   regional difficulty.
//! - Drowned: one try in 15 in rivers; one in 40 elsewhere, 5 blocks under the sea level
//!   or deeper.

use levitas_registry::{SpawnPlace, TagRegistry};

use super::mobs::{Mob, MobKind};
use super::*;
use crate::blocks::fluid::{fluid_at, Fluid};
use crate::blocks::{sturdy, Dir};

/// Ticks between two rounds of land animals, and between those of the rest.
const CREATURE_TICKS: u64 = 400;
const OTHER_TICKS: u64 = 4;
/// Packs tried per chunk in a round of land animals.
const CREATURE_PACKS: usize = 3;
/// Chunks tried around each player in a round of the other mobs.
const OTHER_CHUNKS: usize = 12;
/// Mobs spawn this many chunks around players; 17 by 17 of them make a full cap.
const REACH_CHUNKS: i32 = 8;
const FULL_CAP_CHUNKS: usize = 289;
/// How close to a player nothing appears, and how far from all of them.
const TOO_CLOSE: f64 = 24.0;
const TOO_FAR: f64 = 128.0;
const TOO_FAR_FISH: f64 = 64.0;
/// Land animals need this much light; bats at most this much.
const ANIMAL_LIGHT: u8 = 9;
const BAT_LIGHT: i32 = 3;
/// Fish in rivers (`reduce_water_ambient_spawns`): one try in this many. The wiki only
/// says that the tag reduces them; the number is Levitas' own.
const RIVER_FISH_ONE_IN: u32 = 50;
/// Glow squid spawn at this height or lower.
const GLOW_SQUID_MAX_Y: i32 = 30;
/// Room a slime or magma cube needs, for the biggest size.
const BIG_SLIME: f64 = 2.08;
/// How lit the moon is on each day of its cycle, full first.
const MOON: [f64; 8] = [1.0, 0.75, 0.5, 0.25, 0.0, 0.25, 0.5, 0.75];

/// The categories this module spawns, in the order of [`Category::ALL`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Creature,
    Ambient,
    Axolotls,
    UndergroundWater,
    WaterCreature,
    WaterAmbient,
}

impl Category {
    pub const ALL: [Category; 6] = [
        Category::Creature,
        Category::Ambient,
        Category::Axolotls,
        Category::UndergroundWater,
        Category::WaterCreature,
        Category::WaterAmbient,
    ];

    /// Its key in a biome's `spawns_by_category`.
    pub fn key(self) -> &'static str {
        match self {
            Category::Creature => "creature",
            Category::Ambient => "ambient",
            Category::Axolotls => "axolotls",
            Category::UndergroundWater => "underground_water_creature",
            Category::WaterCreature => "water_creature",
            Category::WaterAmbient => "water_ambient",
        }
    }

    fn cap(self) -> usize {
        match self {
            Category::Creature => 10,
            Category::Ambient => 15,
            Category::Axolotls | Category::UndergroundWater | Category::WaterCreature => 5,
            Category::WaterAmbient => 20,
        }
    }
}

/// The category a mob counts to; `None` for monsters, villagers and golems.
fn category(kind: MobKind) -> Option<Category> {
    Some(match kind {
        MobKind::Bat => Category::Ambient,
        MobKind::Axolotl => Category::Axolotls,
        MobKind::GlowSquid => Category::UndergroundWater,
        MobKind::Squid | MobKind::Dolphin | MobKind::Nautilus => Category::WaterCreature,
        MobKind::Cod | MobKind::Salmon | MobKind::Pufferfish | MobKind::TropicalFish => {
            Category::WaterAmbient
        }
        MobKind::Villager | MobKind::IronGolem | MobKind::SnowGolem | MobKind::CopperGolem => {
            return None
        }
        k if k.is_monster() || !k.stats().is_some_and(|s| s.friendly) => return None,
        _ => Category::Creature,
    })
}

/// The most mobs of a kind in one pack.
pub(super) fn max_pack(kind: MobKind) -> u32 {
    match kind {
        MobKind::Wolf | MobKind::Cod | MobKind::TropicalFish => 8,
        MobKind::Horse | MobKind::Donkey => 6,
        _ => 4,
    }
}

/// How far from every player a mob that is neither monster nor chicken jockey may be
/// before it despawns; `None` for the ones that stay.
pub(super) fn despawn_distance(mob: &Mob) -> Option<f64> {
    if mob.owner.is_some() {
        return None;
    }
    match category(mob.kind)? {
        Category::Creature => None,
        Category::WaterAmbient => Some(TOO_FAR_FISH),
        _ => Some(TOO_FAR),
    }
}

/// A mob that was fed, or born from breeding: a kind that despawns now stays for good.
/// Others need no mark, and go on counting towards their cap.
pub(super) fn keep(mob: &mut Mob) {
    if mob.kind.is_monster() || despawn_distance(mob).is_some() {
        mob.persistent = true;
    }
}

/// A player used something (or an empty hand) on mob `id`: a nautilus stays from then on.
pub(super) fn player_used(w: &mut World, id: i32) {
    if let Some(mob) = w.mobs.get_mut(&id) {
        if matches!(mob.kind, MobKind::Nautilus | MobKind::ZombieNautilus) {
            mob.persistent = true;
        }
    }
}

fn biome_in(biome: &str, tag: &str) -> bool {
    let name = "minecraft:worldgen/biome";
    let Some(id) = SyncedRegistry::get(name).and_then(|r| r.id_of(biome)) else {
        return false;
    };
    TagRegistry::get(name).is_some_and(|t| t.members(tag).contains(&(id as i64)))
}

/// Mobs counted by category: around each player, and in all.
struct Counts {
    players: Vec<([f64; 3], [usize; 6])>,
    total: [usize; 6],
    /// Chunks near any player, which scale the caps for all.
    chunks: usize,
}

impl Counts {
    fn new(w: &World) -> Option<Counts> {
        let near: Vec<(i32, i32)> = w
            .players
            .values()
            .filter(|p| p.takes_part())
            .map(|p| BlockPos::new(p.pos[0].floor() as i32, 0, p.pos[2].floor() as i32).chunk())
            .collect();
        let chunks = match near.len() {
            0 => return None,
            1 => FULL_CAP_CHUNKS,
            _ => near
                .iter()
                .flat_map(|&c| around(c))
                .collect::<HashSet<_>>()
                .len(),
        };
        let mut counts = Counts {
            players: w
                .players
                .values()
                .filter(|p| p.takes_part())
                .map(|p| (p.pos, [0; 6]))
                .collect(),
            total: [0; 6],
            chunks,
        };
        for m in w.mobs.values() {
            if let Some(c) = category(m.kind).filter(|_| self::counts(m)) {
                counts.add(c, m.pos);
            }
        }
        Some(counts)
    }

    /// The categories with how many there are and may be, for `/paper mobcaps`.
    fn all(n: &[usize; 6], cap: impl Fn(Category) -> usize) -> Vec<(&'static str, usize, usize)> {
        Category::ALL
            .iter()
            .map(|&c| (c.key(), n[c as usize], cap(c)))
            .collect()
    }

    fn add(&mut self, c: Category, at: [f64; 3]) {
        self.total[c as usize] += 1;
        for (pos, n) in &mut self.players {
            if super::monsters::horizontal_distance(*pos, at) <= TOO_FAR {
                n[c as usize] += 1;
            }
        }
    }

    /// Whether chunk (`cx`, `cz`) may spawn more of category `c`.
    fn room(&self, c: Category, (cx, cz): (i32, i32)) -> bool {
        let centre = [f64::from(cx * 16 + 8), 0.0, f64::from(cz * 16 + 8)];
        self.total[c as usize] * FULL_CAP_CHUNKS < c.cap() * self.chunks
            && self.players.iter().any(|(pos, n)| {
                n[c as usize] < c.cap()
                    && super::monsters::horizontal_distance(*pos, centre) <= TOO_FAR
            })
    }
}

/// The chunks mobs may spawn in, and of each category how many mobs count against its cap.
/// Monsters are only capped for each player, so theirs grows with the players.
pub(super) fn caps(w: &World) -> (usize, Vec<(&'static str, usize, usize)>) {
    let players = w.players.values().filter(|p| p.takes_part()).count();
    let monsters = w
        .mobs
        .values()
        .filter(|m| super::monsters::counts(m))
        .count();
    let mut out = vec![("monster", monsters, super::monsters::MONSTER_CAP * players)];
    let Some(counts) = Counts::new(w) else {
        return (0, out);
    };
    let cap = |c: Category| (c.cap() * counts.chunks).div_ceil(FULL_CAP_CHUNKS);
    out.extend(Counts::all(&counts.total, cap));
    (counts.chunks, out)
}

/// The same for one player, who is at `pos`.
pub(super) fn caps_around(w: &World, pos: [f64; 3]) -> Vec<(&'static str, usize, usize)> {
    let near = |m: &&Mob| super::monsters::horizontal_distance(m.pos, pos) <= TOO_FAR;
    let mut n = [0; 6];
    let mut monsters = 0;
    for m in w.mobs.values().filter(near) {
        monsters += usize::from(super::monsters::counts(m));
        if let Some(c) = category(m.kind).filter(|_| counts(m)) {
            n[c as usize] += 1;
        }
    }
    let mut out = vec![("monster", monsters, super::monsters::MONSTER_CAP)];
    out.extend(Counts::all(&n, Category::cap));
    out
}

/// Whether a mob counts against the cap of its category: those that stay do not.
fn counts(m: &Mob) -> bool {
    !m.persistent && m.name.is_none() && m.vehicle.is_none()
}

/// The chunks a player in chunk `c` lets mobs spawn in.
fn around(c: (i32, i32)) -> impl Iterator<Item = (i32, i32)> {
    (-REACH_CHUNKS..=REACH_CHUNKS)
        .flat_map(move |dx| (-REACH_CHUNKS..=REACH_CHUNKS).map(move |dz| (c.0 + dx, c.1 + dz)))
}

/// Once a tick: rounds of animals, water mobs and bats.
pub(super) fn tick(w: &mut World) {
    if !w.tick.is_multiple_of(OTHER_TICKS) || !crate::rules::bool("spawn_mobs") {
        return;
    }
    let Some(mut counts) = Counts::new(w) else {
        return;
    };
    if w.tick.is_multiple_of(CREATURE_TICKS) {
        creature_round(w, &mut counts);
    }
    let centres: Vec<(i32, i32)> = w
        .players
        .values()
        .filter(|p| p.takes_part())
        .map(|p| p.center)
        .collect();
    let span = REACH_CHUNKS as u32 * 2 + 1;
    for centre in centres {
        for _ in 0..OTHER_CHUNKS {
            let chunk = (
                centre.0 - REACH_CHUNKS + w.rng.below(span) as i32,
                centre.1 - REACH_CHUNKS + w.rng.below(span) as i32,
            );
            for &c in &Category::ALL[1..] {
                if counts.room(c, chunk) {
                    spawn_pack(w, c, chunk, &mut counts);
                }
            }
        }
    }
}

/// A round of land animals over every chunk near a player, in random order.
fn creature_round(w: &mut World, counts: &mut Counts) {
    let near: HashSet<(i32, i32)> = w
        .players
        .values()
        .filter(|p| p.takes_part())
        .flat_map(|p| around(p.center))
        .filter(|c| w.chunks.contains_key(c))
        .collect();
    let mut chunks: Vec<(i32, i32)> = near.into_iter().collect();
    for i in (1..chunks.len()).rev() {
        chunks.swap(i, w.rng.below(i as u32 + 1) as usize);
    }
    for chunk in chunks {
        if !counts.room(Category::Creature, chunk) {
            continue;
        }
        for _ in 0..CREATURE_PACKS {
            spawn_pack(w, Category::Creature, chunk, counts);
        }
    }
}

/// Tries one pack of category `c` at a random spot of `chunk`.
fn spawn_pack(w: &mut World, c: Category, chunk: (i32, i32), counts: &mut Counts) {
    let x = chunk.0 * 16 + w.rng.below(16) as i32;
    let z = chunk.1 * 16 + w.rng.below(16) as i32;
    let Some(top) = w.top_block(x, z) else {
        return;
    };
    let bottom = w.dimension.span().min_y();
    if top < bottom {
        return;
    }
    let y = bottom + w.rng.below((top - bottom + 2) as u32) as i32;
    let Some(biome) = w.biome_at(x, y, z) else {
        return;
    };
    if c == Category::WaterAmbient
        && biome_in(&biome, "minecraft:reduce_water_ambient_spawns")
        && w.rng.below(RIVER_FISH_ONE_IN) != 0
    {
        return;
    }
    let Some((kind, size)) = w.biome_spawns.pick_category(&biome, c, &mut w.rng) else {
        return;
    };
    let (mut gx, mut gz) = (x, z);
    for _ in 0..size {
        gx += w.rng.below(6) as i32 - w.rng.below(6) as i32;
        gz += w.rng.below(6) as i32 - w.rng.below(6) as i32;
        let mut pos = BlockPos::new(gx, y, gz);
        if kind == MobKind::Strider {
            // From inside the lava up to its surface.
            while is_lava(w, pos.x, pos.y + 1, pos.z) {
                pos.y += 1;
            }
        }
        if !right_distance(w, kind, pos) || !may_spawn(w, kind, pos, &biome) {
            continue;
        }
        let mob = new_animal(w, kind, middle(pos), &biome);
        counts.add(c, mob.pos);
        w.mobs.insert(next_entity_id(), mob);
    }
}

fn middle(pos: BlockPos) -> [f64; 3] {
    [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    ]
}

/// Whether no player is too close to `pos`, and one is close enough.
fn right_distance(w: &World, kind: MobKind, pos: BlockPos) -> bool {
    let at = middle(pos);
    let nearest = w
        .players
        .values()
        .filter(|p| p.takes_part())
        .map(|p| {
            (0..3)
                .map(|i| (p.pos[i] - at[i]).powi(2))
                .sum::<f64>()
                .sqrt()
        })
        .fold(f64::INFINITY, f64::min);
    let far = if category(kind) == Some(Category::WaterAmbient) {
        TOO_FAR_FISH
    } else {
        TOO_FAR
    };
    (TOO_CLOSE..=far).contains(&nearest)
}

/// A new wild animal of `biome`: its coat, its own state, and whether it is a baby.
pub(super) fn new_animal(w: &mut World, kind: MobKind, at: [f64; 3], biome: &str) -> Mob {
    let mut mob = Mob::new(kind, at, &mut w.rng);
    match kind {
        MobKind::Wolf => mob.variant = super::mobs::wolf_variant_for(biome),
        MobKind::Fox => mob.variant = World::fox_variant_for(biome),
        _ => {}
    }
    let baby = match kind {
        MobKind::Cow
        | MobKind::Pig
        | MobKind::Sheep
        | MobKind::Chicken
        | MobKind::Mooshroom
        | MobKind::Rabbit
        | MobKind::Turtle
        | MobKind::Ocelot
        | MobKind::Strider
        | MobKind::Squid
        | MobKind::GlowSquid => 5,
        MobKind::Dolphin => 10,
        _ => 0,
    };
    if w.rng.below(100) < baby {
        mob.age = -24_000;
    }
    super::kin::spawned(w, &mut mob, biome);
    mob
}

/// Whether an animal of `kind` stands on `ground` when it spawns in `biome`.
fn ground_suits(kind: MobKind, ground: u16, biome: &str) -> bool {
    if is_air(ground) {
        return false; // the parrots' tag has air in it, but nothing stands on that
    }
    let tag = match kind {
        MobKind::Armadillo => "minecraft:armadillo_spawnable_on",
        MobKind::Camel => "minecraft:camels_spawnable_on",
        MobKind::Fox => "minecraft:foxes_spawnable_on",
        MobKind::Frog => "minecraft:frogs_spawnable_on",
        MobKind::Goat => "minecraft:goats_spawnable_on",
        MobKind::Mooshroom => "minecraft:mooshrooms_spawnable_on",
        MobKind::Parrot => "minecraft:parrots_spawnable_on",
        MobKind::Rabbit => "minecraft:rabbits_spawnable_on",
        MobKind::Wolf => "minecraft:wolves_spawnable_on",
        MobKind::Turtle => return crate::blocks::name(ground) == "minecraft:sand",
        MobKind::Ocelot if block_has_tag(ground, "minecraft:leaves") => return true,
        MobKind::PolarBear
            if biome_in(biome, "minecraft:polar_bears_spawn_on_alternate_blocks") =>
        {
            "minecraft:polar_bears_spawnable_on_alternate"
        }
        _ => "minecraft:animals_spawnable_on",
    };
    // Thin snow is no floor.
    block_has_tag(ground, tag)
        && (crate::blocks::name(ground) != "minecraft:snow" || sturdy(ground, Dir::Up))
}

/// Whether nothing at `pos` keeps a land mob's body out: solid blocks, water, rails,
/// or what would hurt it.
fn open(w: &World, pos: BlockPos) -> bool {
    w.loaded_block_at(pos).is_some_and(|s| {
        levitas_registry::collision_boxes(s).is_empty()
            && fluid_at(s).is_none()
            && !block_has_tag(s, "minecraft:prevent_mob_spawning_inside")
            && !block_has_tag(s, "minecraft:fire")
            && !matches!(
                crate::blocks::name(s),
                "minecraft:powder_snow" | "minecraft:sweet_berry_bush" | "minecraft:wither_rose"
            )
    })
}

fn is_lava(w: &World, x: i32, y: i32, z: i32) -> bool {
    w.loaded_block_at(BlockPos::new(x, y, z))
        .and_then(fluid_at)
        .is_some_and(|f| f.fluid == Fluid::Lava)
}

/// Whether a mob of `kind` (of the categories here) may appear at `pos` in `biome`.
pub(super) fn may_spawn(w: &mut World, kind: MobKind, pos: BlockPos, biome: &str) -> bool {
    let up = |dy: i32| BlockPos::new(pos.x, pos.y + dy, pos.z);
    let at = middle(pos);
    if !w.border.contains(pos.x, pos.z) || !w.mob_fits(kind, at) {
        return false;
    }
    let sea = w.dimension.sea_level();
    let Some(below) = w.loaded_block_at(up(-1)) else {
        return false;
    };
    let water = |w: &World, dy: i32| w.in_water([at[0], at[1] + f64::from(dy), at[2]]);
    let Some((sky, light)) = w.light_at(pos) else {
        return false;
    };
    match kind {
        MobKind::Strider => {
            is_lava(w, pos.x, pos.y, pos.z) && w.loaded_block_at(up(1)).is_some_and(is_air)
        }
        MobKind::Bat => {
            pos.y < sea
                && sky < 15
                && w.light_level(pos) <= BAT_LIGHT
                && block_has_tag(below, "minecraft:bats_spawnable_on")
                && open(w, pos)
        }
        MobKind::GlowSquid => {
            // Unlike the other water mobs, no water above or below is needed.
            pos.y <= GLOW_SQUID_MAX_Y && sky == 0 && light == 0 && water(w, 0)
        }
        MobKind::Axolotl => {
            water(w, 0)
                && crate::blocks::name(below) == "minecraft:clay"
                && w.loaded_block_at(up(1))
                    .is_some_and(|s| levitas_registry::collision_boxes(s).is_empty())
        }
        k if k
            .stats()
            .is_some_and(|s| s.spawns_in == SpawnPlace::InWater) =>
        {
            let heights = match k {
                MobKind::Nautilus => sea - 25..=sea - 5,
                MobKind::TropicalFish
                    if biome_in(biome, "minecraft:allows_tropical_fish_spawns_at_any_height") =>
                {
                    MIN_Y..=MAX_Y
                }
                _ => sea - 13..=sea,
            };
            heights.contains(&pos.y) && water(w, -1) && water(w, 0) && water(w, 1)
        }
        k => {
            if k == MobKind::Turtle && pos.y >= sea + 4 {
                return false;
            }
            if k == MobKind::Ocelot && (pos.y < sea || w.rng.below(3) == 0) {
                return false;
            }
            sky.max(light) >= ANIMAL_LIGHT
                && ground_suits(k, below, biome)
                && open(w, pos)
                && (k.size().1 <= 1.0 || open(w, up(1)))
        }
    }
}

/// Whether chunk (`cx`, `cz`) is a slime chunk of the world `seed`, by the rule the wiki
/// gives: a number under ten from Java's `Random`, seeded from both.
pub fn is_slime_chunk(seed: i64, cx: i32, cz: i32) -> bool {
    let mixed = seed
        .wrapping_add(i64::from(cx.wrapping_mul(cx).wrapping_mul(0x4c_1906)))
        .wrapping_add(i64::from(cx.wrapping_mul(0x5a_c0db)))
        .wrapping_add(i64::from(cz.wrapping_mul(cz)).wrapping_mul(0x43_07a7))
        .wrapping_add(i64::from(cz.wrapping_mul(0x5_f24f)))
        ^ 0x3ad8_025f;
    // `java.util.Random` as its documentation gives it, and its `nextInt(10)`.
    const MULTIPLIER: i64 = 0x5_DEEC_E66D;
    const MASK: i64 = (1 << 48) - 1;
    let mut state = (mixed ^ MULTIPLIER) & MASK;
    loop {
        state = state.wrapping_mul(MULTIPLIER).wrapping_add(0xB) & MASK;
        let bits = (state >> 17) as i32;
        let value = bits % 10;
        if bits.wrapping_sub(value).wrapping_add(9) >= 0 {
            return value == 0;
        }
    }
}

/// Whether the place suits a slime: a swamp's surface by moon and light, or a slime
/// chunk's depths. The ground and room are checked by the caller.
pub(super) fn slime_place(w: &mut World, pos: BlockPos, biome: &str) -> bool {
    let surface =
        (51..=69).contains(&pos.y) && biome_in(biome, "minecraft:allows_surface_slime_spawns");
    if surface
        && w.rng.below(2) == 0
        && MOON[(w.day_time.div_euclid(24_000)).rem_euclid(8) as usize] > w.rng.f64()
        && w.light_level(pos) <= w.rng.below(8) as i32
    {
        return true;
    }
    let (cx, cz) = pos.chunk();
    pos.y < 40 && w.rng.below(10) == 0 && is_slime_chunk(w.seed, cx, cz)
}

/// Whether there is room for the biggest slime or magma cube at `at`.
pub(super) fn slime_fits(w: &World, at: [f64; 3]) -> bool {
    w.box_fits(BIG_SLIME, BIG_SLIME, at)
}

/// The size a slime or magma cube spawns with: each a third of the time, one bigger the
/// more often the higher the clamped regional difficulty (up to half the time).
pub(super) fn roll_slime_size(w: &mut World, mob: &mut Mob) {
    let clamped = super::equipment::clamped_regional(w, mob.chunk());
    let mut size = w.rng.below(3);
    if size < 2 && w.rng.f64() < 0.5 * clamped {
        size += 1;
    }
    mob.slime_size = 1 << size;
    mob.health = f32::from(mob.slime_size * mob.slime_size);
}

/// Whether a drowned's try at `pos` goes on: rarely, and only deep down in the sea.
pub(super) fn drowned_place(w: &mut World, pos: BlockPos, biome: &str) -> bool {
    if biome_in(biome, "minecraft:more_frequent_drowned_spawns") {
        w.rng.below(15) == 0
    } else {
        pos.y < w.dimension.sea_level() - 5 && w.rng.below(40) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;
    use crate::rules::Difficulty;

    fn flat_world(reach: i32) -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-spawning-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        let (mut w, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        for cx in -reach..=reach {
            for cz in -reach..=reach {
                w.chunk(cx, cz);
            }
        }
        w.mobs.clear();
        w
    }

    fn add_player(w: &mut World, at: [f64; 3]) -> i32 {
        let (out, frames) = tokio::sync::mpsc::channel(100_000);
        std::mem::forget(frames);
        let id = next_entity_id();
        let profile = Profile {
            name: "Alice".to_owned(),
            uuid: id as u128,
            properties: Vec::new(),
        };
        w.players.insert(id, Player::new(profile, out, at));
        id
    }

    fn set(w: &mut World, name: &str, pos: BlockPos) {
        w.set_block(pos, BlockInfo::by_name(name).unwrap().default_state);
    }

    #[test]
    fn slime_chunks_match_the_wikis_java_snippet() {
        // Where the wiki's snippet, run on a real JVM, finds slime chunks.
        let known: [(i64, &[(i32, i32)]); 3] = [
            (
                12_345,
                &[
                    (-400_000, 7),
                    (-400_000, 16),
                    (-400_000, 23),
                    (-392_081, -1),
                    (-392_081, 16),
                ],
            ),
            (
                0,
                &[
                    (-400_000, 7),
                    (-400_000, 29),
                    (-392_081, 5),
                    (-392_081, 22),
                    (-392_081, 29),
                ],
            ),
            (
                -4_172_144_997_902_289_642,
                &[
                    (-400_000, 0),
                    (-400_000, 4),
                    (-400_000, 11),
                    (-400_000, 14),
                    (-400_000, 20),
                ],
            ),
        ];
        for (seed, chunks) in known {
            let found: Vec<(i32, i32)> = [-400_000, -392_081]
                .into_iter()
                .flat_map(|x| (-3..30).map(move |z| (x, z)))
                .filter(|&(x, z)| is_slime_chunk(seed, x, z))
                .take(5)
                .collect();
            assert_eq!(found, chunks, "seed {seed}");
        }
        let many = (0..100)
            .flat_map(|x| (0..100).map(move |z| (x, z)))
            .filter(|&(x, z)| is_slime_chunk(7, x, z))
            .count();
        assert!((850..1150).contains(&many), "one in ten: {many}");
    }

    #[test]
    fn emptied_land_fills_with_animals_again_up_to_the_cap() {
        let mut w = flat_world(4);
        add_player(&mut w, [8.5, -60.0, 8.5]);
        for round in 1..=60 {
            w.tick = round * CREATURE_TICKS;
            tick(&mut w);
        }
        // The cap is checked per chunk: 9 animals still let three packs of up to 6 come.
        let animals = w.mobs.len();
        assert!((10..=27).contains(&animals), "{animals} animals");
        for m in w.mobs.values() {
            assert_eq!(category(m.kind), Some(Category::Creature), "{:?}", m.kind);
            let d = (m.pos[0] - 8.5).hypot(m.pos[2] - 8.5);
            assert!(d >= TOO_CLOSE - 0.1, "not next to the player");
            assert_eq!(m.pos[1], -60.0, "on the grass");
        }
        // Not between rounds, and not without `spawn_mobs`.
        w.mobs.clear();
        for t in 1..CREATURE_TICKS {
            w.tick = t;
            tick(&mut w);
        }
        assert!(w.mobs.is_empty());
        // Named and persistent animals leave room for others.
        let mut counts = Counts::new(&w).unwrap();
        assert!(counts.room(Category::Creature, (0, 0)));
        for _ in 0..10 {
            counts.add(Category::Creature, [0.5, -60.0, 0.5]);
        }
        assert!(!counts.room(Category::Creature, (0, 0)), "full");
        for _ in 0..12 {
            let mut cow = Mob::new(MobKind::Cow, [0.5, -60.0, 0.5], &mut w.rng);
            cow.persistent = true;
            w.mobs.insert(next_entity_id(), cow);
        }
        assert!(Counts::new(&w).unwrap().room(Category::Creature, (0, 0)));
    }

    #[test]
    fn animals_need_their_own_ground_and_light() {
        let mut w = flat_world(1);
        let plains = "minecraft:plains";
        let at = BlockPos::new(4, -60, 4);
        assert!(may_spawn(&mut w, MobKind::Cow, at, plains));
        assert!(!may_spawn(&mut w, MobKind::Mooshroom, at, plains));
        set(&mut w, "minecraft:mycelium", BlockPos::new(4, -61, 4));
        assert!(may_spawn(&mut w, MobKind::Mooshroom, at, plains));
        assert!(!may_spawn(&mut w, MobKind::Cow, at, plains));
        // Camels on sand; polar bears on ice only on frozen oceans.
        set(&mut w, "minecraft:sand", BlockPos::new(4, -61, 4));
        assert!(may_spawn(&mut w, MobKind::Camel, at, "minecraft:desert"));
        set(&mut w, "minecraft:ice", BlockPos::new(4, -61, 4));
        assert!(!may_spawn(
            &mut w,
            MobKind::PolarBear,
            at,
            "minecraft:snowy_plains"
        ));
        assert!(may_spawn(
            &mut w,
            MobKind::PolarBear,
            at,
            "minecraft:frozen_ocean"
        ));
        // Not on thin snow, in water, or without room.
        set(&mut w, "minecraft:water", BlockPos::new(8, -60, 8));
        assert!(!may_spawn(
            &mut w,
            MobKind::Cow,
            BlockPos::new(8, -60, 8),
            plains
        ));
        set(&mut w, "minecraft:stone", BlockPos::new(10, -59, 10));
        assert!(!may_spawn(
            &mut w,
            MobKind::Cow,
            BlockPos::new(10, -60, 10),
            plains
        ));
        // Animals come at night too, but not in the dark of a closed room.
        w.day_time = 18_000;
        assert!(may_spawn(
            &mut w,
            MobKind::Pig,
            BlockPos::new(2, -60, 12),
            plains
        ));
        for dx in -2..=2 {
            for dz in -2..=2 {
                for dy in 0..4 {
                    if dy == 3 || i32::abs(dx) == 2 || i32::abs(dz) == 2 {
                        set(
                            &mut w,
                            "minecraft:stone",
                            BlockPos::new(-8 + dx, -60 + dy, -8 + dz),
                        );
                    }
                }
            }
        }
        assert!(!may_spawn(
            &mut w,
            MobKind::Pig,
            BlockPos::new(-8, -60, -8),
            plains
        ));
        // Bats like that room, on stone.
        assert!(!may_spawn(
            &mut w,
            MobKind::Bat,
            BlockPos::new(-8, -60, -8),
            plains
        ));
        set(&mut w, "minecraft:deepslate", BlockPos::new(-8, -61, -8));
        assert!(may_spawn(
            &mut w,
            MobKind::Bat,
            BlockPos::new(-8, -60, -8),
            plains
        ));
    }

    #[test]
    fn water_mobs_keep_to_their_heights_and_despawn_far_away() {
        let mut w = flat_world(1);
        for y in 40..=63 {
            for x in 3..=5 {
                for z in 3..=5 {
                    set(&mut w, "minecraft:water", BlockPos::new(x, y, z));
                }
            }
        }
        let ocean = "minecraft:ocean";
        let mut at = |kind, y| may_spawn(&mut w, kind, BlockPos::new(4, y, 4), ocean);
        assert!(at(MobKind::Cod, 55));
        assert!(!at(MobKind::Cod, 45), "too deep");
        assert!(!at(MobKind::Squid, 63), "no water above");
        assert!(at(MobKind::Nautilus, 45));
        assert!(!at(MobKind::GlowSquid, 45), "too high and too light");
        assert!(!at(MobKind::Cow, 55));
        // Glow squid are content with one block of water in the dark.
        for y in -45..=-42 {
            for x in 6..=10 {
                for z in 6..=10 {
                    set(&mut w, "minecraft:stone", BlockPos::new(x, y, z));
                }
            }
        }
        let pool = BlockPos::new(8, -44, 8);
        set(&mut w, "minecraft:water", pool);
        set(&mut w, "minecraft:air", BlockPos::new(8, -43, 8));
        assert!(may_spawn(&mut w, MobKind::GlowSquid, pool, ocean));
        assert!(!may_spawn(&mut w, MobKind::Squid, pool, ocean));
        add_player(&mut w, [0.5, 50.0, 0.5]);
        let cod = Mob::new(MobKind::Cod, [90.5, 50.0, 0.5], &mut w.rng);
        assert!(w.despawns(&cod), "fish go beyond 64 blocks");
        let mut bucketed = Mob::new(MobKind::Cod, [90.5, 50.0, 0.5], &mut w.rng);
        bucketed.persistent = true;
        assert!(!w.despawns(&bucketed));
        let cow = Mob::new(MobKind::Cow, [190.5, 50.0, 0.5], &mut w.rng);
        assert!(!w.despawns(&cow));
        let near = Mob::new(MobKind::Squid, [20.5, 50.0, 0.5], &mut w.rng);
        assert!((0..2_000).all(|_| !w.despawns(&near)));
    }

    #[test]
    fn mobs_players_looked_after_stay() {
        let mut w = flat_world(0);
        let alice = add_player(&mut w, [0.5, -60.0, 0.5]);
        let slot = w.players[&alice].hand_slot(0);
        let hold = |w: &mut World, item: &str| {
            let stack = Stack::new(ItemInfo::id_of(item).unwrap(), 64);
            w.players.get_mut(&alice).unwrap().inventory.slots[slot] = stack;
        };
        let add = |w: &mut World, kind| {
            let id = next_entity_id();
            let mob = Mob::new(kind, [1.5, -60.0, 0.5], &mut w.rng);
            w.mobs.insert(id, mob);
            id
        };
        // Two fed axolotls and their baby.
        let (a, b) = (add(&mut w, MobKind::Axolotl), add(&mut w, MobKind::Axolotl));
        hold(&mut w, "minecraft:tropical_fish_bucket");
        assert!(w.feed_animal(alice, a, slot));
        hold(&mut w, "minecraft:tropical_fish_bucket");
        assert!(w.feed_animal(alice, b, slot));
        let mut parent = w.mobs.remove(&a).unwrap();
        w.tick_breeding(a, &mut parent);
        w.mobs.insert(a, parent);
        assert_eq!(w.mobs.len(), 3, "a baby");
        assert!(w.mobs.values().any(|m| m.age < 0));
        let family: Vec<Mob> = std::mem::take(&mut w.mobs).into_values().collect();
        for mut m in family {
            m.pos = [500.5, -60.0, 0.5];
            assert!(!w.despawns(&m), "stays however far the player is");
            m.pos = [1.5, -60.0, 0.5];
            w.mobs.insert(next_entity_id(), m);
        }
        let of = |w: &World, c: Category| Counts::new(w).unwrap().total[c as usize];
        assert_eq!(of(&w, Category::Axolotls), 0, "nor do they count");
        let mut wild = Mob::new(MobKind::Axolotl, [500.5, -60.0, 0.5], &mut w.rng);
        assert!(w.despawns(&wild));
        wild.pos[0] = 1.5;
        w.mobs.insert(next_entity_id(), wild);
        assert_eq!(of(&w, Category::Axolotls), 1);
        // A fed hoglin stays; a fed cow counts on, as in Java Edition.
        let hoglin = add(&mut w, MobKind::Hoglin);
        assert!(w.feed_animal(alice, hoglin, slot));
        assert!(w.mobs[&hoglin].persistent);
        let cow = add(&mut w, MobKind::Cow);
        assert!(w.feed_animal(alice, cow, slot));
        assert_eq!(of(&w, Category::Creature), 1);
        // Any use of a nautilus keeps it.
        let nautilus = add(&mut w, MobKind::Nautilus);
        assert_eq!(of(&w, Category::WaterCreature), 1);
        w.use_on_mob(alice, nautilus, 0);
        assert!(w.mobs[&nautilus].persistent);
        assert_eq!(of(&w, Category::WaterCreature), 0);
    }

    #[test]
    fn slimes_come_in_slime_chunks_whatever_the_light() {
        let mut w = flat_world(0);
        let all: Vec<(i32, i32)> = (0..40).flat_map(|x| (0..40).map(move |z| (x, z))).collect();
        let slimy = *all
            .iter()
            .find(|c| is_slime_chunk(w.seed, c.0, c.1))
            .unwrap();
        let dry = *all
            .iter()
            .find(|c| !is_slime_chunk(w.seed, c.0, c.1))
            .unwrap();
        let hits = |w: &mut World, (cx, cz): (i32, i32), y: i32| {
            (0..5_000)
                .filter(|_| {
                    let at = BlockPos::new(cx * 16 + 3, y, cz * 16 + 3);
                    slime_place(w, at, "minecraft:plains")
                })
                .count()
        };
        let some = hits(&mut w, slimy, 39);
        assert!((380..620).contains(&some), "one try in ten: {some}");
        assert_eq!(hits(&mut w, slimy, 40), 0);
        assert_eq!(hits(&mut w, dry, -50), 0);
    }

    #[test]
    fn swamp_slimes_follow_the_moon() {
        let mut w = flat_world(0);
        let pos = BlockPos::new(4, 60, 4);
        let hits = |w: &mut World, pos: BlockPos| {
            (0..5_000)
                .filter(|_| slime_place(w, pos, "minecraft:swamp"))
                .count()
        };
        w.day_time = 18_000; // midnight of a full moon: sky light 15 - 11 = 4
        let full = hits(&mut w, pos);
        assert!((1_050..1_450).contains(&full), "half of half: {full}");
        w.day_time = 2 * 24_000 + 18_000;
        let half = hits(&mut w, pos);
        assert!((500..750).contains(&half), "half moon: {half}");
        w.day_time = 4 * 24_000 + 18_000;
        assert_eq!(hits(&mut w, pos), 0, "none under a new moon");
        w.day_time = 6_000;
        assert_eq!(hits(&mut w, pos), 0, "nor in full daylight");
        w.day_time = 18_000;
        assert_eq!(hits(&mut w, BlockPos::new(4, 70, 4)), 0, "nor too high");
    }

    #[test]
    fn slimes_grow_with_the_regional_difficulty() {
        let mut w = flat_world(0);
        let sizes = |w: &mut World| {
            let mut n = [0; 5];
            for _ in 0..9_000 {
                let mut s = Mob::new(MobKind::Slime, [0.5, -60.0, 0.5], &mut w.rng);
                roll_slime_size(w, &mut s);
                assert_eq!(s.health, f32::from(s.slime_size).powi(2));
                n[usize::from(s.slime_size)] += 1;
            }
            [n[1], n[2], n[4]]
        };
        crate::rules::set_difficulty(Difficulty::Easy);
        for n in sizes(&mut w) {
            assert!((2_700..3_300).contains(&n), "a third each: {n}");
        }
        crate::rules::set_difficulty(Difficulty::Hard);
        w.day_time = 64 * 24_000; // clamped to 0.875 where nobody lived
        let [small, medium, big] = sizes(&mut w);
        crate::rules::set_difficulty(Difficulty::Normal);
        assert!((1_500..1_880).contains(&small), "{small}");
        assert!((2_700..3_300).contains(&medium), "{medium}");
        assert!((4_000..4_620).contains(&big), "{big}");
    }
}
