//! What dispensers do with their items, following the table on the Minecraft Wiki's
//! Dispenser page (and Dispense behavior, for what 26.3 made of it).
//!
//! Projectiles fly, vehicles, armour stands, shulker boxes, fluids and spawn eggs are
//! placed, armour and animal gear go onto whoever stands in the block in front, tools
//! work on it and wear, and all else is dropped as a dropper would. The items a use
//! leaves behind (an emptied bucket, a filled bottle) stay in the dispenser, or come out
//! of its front when it is full.

use levitas_registry::item_has_tag;

use super::boats::{BOAT_WIDTH, FLOAT_DEPTH};
use super::hoppers::{
    LEVEL_EVENT_DISPENSE, LEVEL_EVENT_DISPENSE_FAIL, LEVEL_EVENT_SHOOT, LEVEL_EVENT_SMOKE,
};
use super::minecarts::CartKind;
use super::mobs::MobKind;
use super::thrown::ThrownKind;
use super::*;
use crate::blocks::fluid::{can_hold_fluid, can_waterlog, fluid_at, Fluid};
use crate::blocks::{self, offset, prop, with, with_bool, Dir};

const GAME_MODE_SPECTATOR: u8 = 3;
/// Speed (blocks a tick) and inaccuracy of what a dispenser shoots. Potions fly
/// farther, "as if thrown harder": the wiki gives no numbers, so they are Levitas's.
const POWER: f64 = 1.1;
const UNCERTAINTY: f64 = 6.0;
const POTION_POWER: f64 = 1.375;
const POTION_UNCERTAINTY: f64 = 3.0;
/// How far one point of inaccuracy may turn a shot.
const SPREAD: f64 = 0.0172;
/// Points a brush wears by brushing an armadillo.
const BRUSH_WEAR: i32 = 16;
/// The charges a respawn anchor holds.
use super::respawning::MAX_CHARGES;

/// What became of the item.
enum Outcome {
    /// Used up.
    Used,
    /// Used up, turning into another item.
    Became(Box<Stack>),
    /// A tool: worn by so many points.
    Worn(i32),
    /// Shot, with the sound of that.
    Shot,
    /// Used up without the click (spawn eggs, and what has a sound of its own).
    Silent,
    /// The hive code has seen to the slot already.
    Settled,
    /// Nothing happened, and it stays in.
    Nothing,
    /// It has no use here: it is dropped.
    Dropped,
}

/// Uses one of the `stack` in `slot` of the dispenser at `pos`.
pub(super) fn dispense(w: &mut World, pos: BlockPos, facing: Dir, slot: usize, stack: Stack) {
    let outcome = use_item(w, pos, facing, slot, stack);
    let event = match outcome {
        Outcome::Dropped => return w.shoot_out(pos, facing, slot, stack),
        Outcome::Nothing => return w.level_event(LEVEL_EVENT_DISPENSE_FAIL, pos, 0),
        Outcome::Used => {
            w.take_one(pos, slot);
            Some(LEVEL_EVENT_DISPENSE)
        }
        Outcome::Shot => {
            w.take_one(pos, slot);
            Some(LEVEL_EVENT_SHOOT)
        }
        Outcome::Silent => {
            w.take_one(pos, slot);
            None
        }
        Outcome::Became(other) => {
            if stack.count == 1 {
                w.set_dispenser_slot(pos, slot, *other);
            } else {
                w.take_one(pos, slot);
                let rest = w.insert_stack(pos, facing, *other);
                if !rest.is_empty() {
                    w.eject_item(pos, facing, rest);
                }
            }
            Some(LEVEL_EVENT_DISPENSE)
        }
        Outcome::Worn(points) => {
            w.wear_dispensed(pos, slot, points);
            Some(LEVEL_EVENT_DISPENSE)
        }
        Outcome::Settled => Some(LEVEL_EVENT_DISPENSE),
    };
    if let Some(event) = event {
        w.level_event(event, pos, 0);
    }
    w.level_event(LEVEL_EVENT_SMOKE, pos, facing.face() as i32);
}

fn used_if(done: bool, otherwise: Outcome) -> Outcome {
    if done {
        Outcome::Used
    } else {
        otherwise
    }
}

fn use_item(w: &mut World, pos: BlockPos, facing: Dir, slot: usize, stack: Stack) -> Outcome {
    let Some(info) = stack.info() else {
        return Outcome::Dropped;
    };
    let name = info.name;
    let front = offset(pos, facing);
    let Some(state) = w.loaded_block(front) else {
        return Outcome::Nothing;
    };
    if w.dispense_at_hive(pos, facing, slot, stack) {
        return Outcome::Settled;
    }
    if let Some(done) = shoot(w, pos, facing, name, stack) {
        return done;
    }
    if let Some(done) = pour(w, front, name, stack, state) {
        return done;
    }
    match name {
        "minecraft:bucket" => scoop(w, front, state),
        "minecraft:glass_bottle" => {
            let water = fluid_at(state).is_some_and(|f| f.source && f.fluid == Fluid::Water);
            if !water {
                return Outcome::Dropped;
            }
            w.play_sound("minecraft:item.bottle.fill", front, None);
            super::vibrations::fluid_moved(w, 0, front, true);
            Outcome::Became(Box::new(crate::potions::stack("minecraft:potion", "water")))
        }
        "minecraft:potion"
            if stack.potion == crate::potions::id("water")
                && block_has_tag(state, "minecraft:convertible_to_mud") =>
        {
            w.set_block_updating(front, state_of("minecraft:mud"));
            w.play_sound("minecraft:item.bottle.empty", front, None);
            became("minecraft:glass_bottle")
        }
        "minecraft:bone_meal" => {
            used_if(w.fertilize_from_dispenser(front, state), Outcome::Nothing)
        }
        "minecraft:honeycomb" => used_if(w.dispense_wax(front, state), Outcome::Dropped),
        "minecraft:tnt" => {
            // In the block in front, whatever is there.
            w.prime_tnt(front, tnt::FUSE);
            Outcome::Used
        }
        "minecraft:flint_and_steel" => ignite(w, front, state),
        "minecraft:shears" => shear(w, front),
        "minecraft:brush" => {
            let armadillo = mobs_in(w, front)
                .into_iter()
                .find(|id| w.mobs[id].kind == MobKind::Armadillo);
            match armadillo {
                Some(id) => {
                    super::armadillos::brush(w, id);
                    Outcome::Worn(BRUSH_WEAR)
                }
                None => Outcome::Dropped,
            }
        }
        "minecraft:glowstone" if blocks::name(state) == "minecraft:respawn_anchor" => {
            let charges: u8 = prop(state, "charges")
                .and_then(|c| c.parse().ok())
                .unwrap_or(0);
            if charges >= MAX_CHARGES {
                return Outcome::Nothing;
            }
            w.charge_anchor(front, state);
            super::vibrations::changed(w, None, front);
            Outcome::Used
        }
        "minecraft:armor_stand" => {
            let free = |w: &World, q: BlockPos| {
                w.loaded_state(q)
                    .is_some_and(|s| levitas_registry::collision_boxes(s).is_empty())
            };
            if !free(w, front) || !free(w, offset(front, Dir::Up)) {
                return Outcome::Dropped;
            }
            w.set_up_stand(middle(front), yaw_of(facing));
            Outcome::Used
        }
        "minecraft:wither_skeleton_skull" => {
            if build(w, front, state, name, facing) {
                Outcome::Used
            } else {
                used_if(equip(w, front, stack, info), Outcome::Nothing)
            }
        }
        "minecraft:carved_pumpkin" => {
            if build(w, front, state, name, facing) {
                Outcome::Used
            } else {
                used_if(equip(w, front, stack, info), Outcome::Nothing)
            }
        }
        _ if name.ends_with("shulker_box") => {
            // It opens upwards unless there is nothing below it.
            let below = w
                .loaded_block(offset(front, Dir::Down))
                .unwrap_or(block::AIR);
            let up = if is_air(below) { facing } else { Dir::Up };
            used_if(
                replaceable(state) && w.place_shulker_box(front, up, stack),
                Outcome::Nothing,
            )
        }
        _ if name.ends_with("_spawn_egg") => hatch(w, front, name, stack),
        _ if super::boats::boat_kind(name).is_some() => {
            used_if(launch_boat(w, front, facing, name, state), Outcome::Dropped)
        }
        _ if CartKind::from_name(name).is_some() => {
            used_if(put_on_rails(w, front, name, state), Outcome::Dropped)
        }
        _ if equip(w, front, stack, info) => Outcome::Used,
        // Heads that find no one to wear them stay in.
        _ if item_has_tag(name, "minecraft:skulls") => Outcome::Nothing,
        _ => Outcome::Dropped,
    }
}

fn state_of(name: &str) -> u16 {
    BlockInfo::by_name(name).map_or(block::AIR, |b| b.default_state)
}

fn became(name: &str) -> Outcome {
    match ItemInfo::id_of(name) {
        Some(item) => Outcome::Became(Box::new(Stack::new(item, 1))),
        None => Outcome::Used,
    }
}

fn replaceable(state: u16) -> bool {
    is_air(state) || block_has_tag(state, "minecraft:replaceable")
}

/// The middle of a block's floor.
fn middle(pos: BlockPos) -> [f64; 3] {
    [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    ]
}

/// The yaw of something facing `dir` (up and down: south).
fn yaw_of(dir: Dir) -> f32 {
    match dir {
        Dir::West => 90.0,
        Dir::North => 180.0,
        Dir::East => 270.0,
        _ => 0.0,
    }
}

/// Whether a body standing at `at` reaches into the block at `pos`.
fn reaches(pos: BlockPos, at: [f64; 3], (width, height): (f64, f64)) -> bool {
    let low = [pos.x, pos.y, pos.z].map(f64::from);
    let half = width / 2.0;
    at[0] + half > low[0]
        && at[0] - half < low[0] + 1.0
        && at[1] + height > low[1]
        && at[1] < low[1] + 1.0
        && at[2] + half > low[2]
        && at[2] - half < low[2] + 1.0
}

/// The living mobs in a block, the oldest first.
fn mobs_in(w: &World, pos: BlockPos) -> Vec<i32> {
    let mut found: Vec<i32> = w
        .mobs
        .touching([f64::from(pos.x) + 0.5, 0.0, f64::from(pos.z) + 0.5])
        .filter(|(_, m)| m.alive() && reaches(pos, m.pos, m.size()))
        .map(|(&id, _)| id)
        .collect();
    found.sort_unstable();
    found
}

/// Shoots `stack` if it is something that flies.
fn shoot(w: &mut World, pos: BlockPos, facing: Dir, name: &str, stack: Stack) -> Option<Outcome> {
    let step = facing.step().map(f64::from);
    let from = [0, 1, 2].map(|i| f64::from([pos.x, pos.y, pos.z][i]) + 0.5 + 0.7 * step[i]);
    let dir = [step[0], step[1] + 0.1, step[2]];
    match name {
        "minecraft:arrow" | "minecraft:tipped_arrow" | "minecraft:spectral_arrow" => {
            let spectral = name == "minecraft:spectral_arrow";
            w.shoot_arrow(
                0,
                false,
                arrows::Shot {
                    from,
                    dir,
                    speed: POWER,
                    inaccuracy: UNCERTAINTY,
                    base_damage: 2.0,
                    // Anyone may pick them up.
                    pickup: true,
                    potion: stack.potion.filter(|_| !spectral),
                    spectral,
                    hit_effect: spectral.then(arrows::glow),
                    ..Default::default()
                },
            );
        }
        "minecraft:firework_rocket" => {
            w.launch_rocket(
                stack.with_count(1),
                from,
                step.map(|v| v * 0.5),
                None,
                None,
                true,
            );
            return Some(Outcome::Silent);
        }
        "minecraft:fire_charge" => {
            let aimed = scattered(w, step, 1.0, POTION_UNCERTAINTY);
            w.play_sound_at("minecraft:entity.blaze.shoot", from, 1.0, 1.0, None);
            w.shoot_fireball(0, "Dispenser", from, aimed, false);
            return Some(Outcome::Silent);
        }
        "minecraft:wind_charge" => {
            let vel = scattered(w, step, 1.0, UNCERTAINTY);
            super::breezes::shoot_small_charge(w, 0, from, vel);
            return Some(Outcome::Silent);
        }
        _ => {
            // Ender pearls are not thrown but dropped.
            let kind = ThrownKind::of_item(name).filter(|k| *k != ThrownKind::EnderPearl)?;
            let (power, uncertainty) = match kind {
                ThrownKind::Snowball | ThrownKind::Egg => (POWER, UNCERTAINTY),
                _ => (POTION_POWER, POTION_UNCERTAINTY),
            };
            let vel = scattered(w, dir, power, uncertainty);
            w.throw_from_block(kind, stack.with_count(1), from, vel);
        }
    }
    Some(Outcome::Shot)
}

/// A shot along `dir` at `speed`, off by its `uncertainty`.
fn scattered(w: &mut World, dir: [f64; 3], speed: f64, uncertainty: f64) -> [f64; 3] {
    let length = dir.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-9);
    dir.map(|v| (v / length + (w.rng.f64() - w.rng.f64()) * SPREAD * uncertainty) * speed)
}

/// Empties a filled bucket into the block in front.
fn pour(w: &mut World, front: BlockPos, name: &str, stack: Stack, state: u16) -> Option<Outcome> {
    let mob = super::critters::mob_in_bucket(name);
    let water = match name {
        "minecraft:water_bucket" => true,
        "minecraft:lava_bucket" => false,
        "minecraft:powder_snow_bucket" => {
            if !replaceable(state) || blocks::name(state) == "minecraft:powder_snow" {
                return Some(Outcome::Dropped);
            }
            w.set_block_updating(front, state_of("minecraft:powder_snow"));
            w.play_sound("minecraft:item.bucket.empty_powder_snow", front, None);
            return Some(became("minecraft:bucket"));
        }
        // No water comes with a sulfur cube.
        "minecraft:sulfur_cube_bucket" => {
            if !replaceable(state) {
                return Some(Outcome::Dropped);
            }
            w.release_from_bucket(stack, front);
            return Some(became("minecraft:bucket"));
        }
        _ if mob.is_some() => true,
        _ => return None,
    };
    let floods = water && can_waterlog(state);
    // Poured into a Nether portal it takes its place.
    let portal = blocks::name(state) == "minecraft:nether_portal";
    if !(floods || can_hold_fluid(state) || replaceable(state) || portal) {
        return Some(Outcome::Dropped);
    }
    // In the Nether water boils away, and the mob comes out alone.
    if water && w.dimension.ultrawarm() {
        w.play_sound("minecraft:block.fire.extinguish", front, None);
    } else {
        let filled = if floods {
            with_bool(state, "waterlogged", true)
        } else {
            if !is_air(state) && fluid_at(state).is_none() {
                w.pop_block(front, state);
            }
            if water {
                block::WATER
            } else {
                block::LAVA
            }
        };
        w.set_block_updating(front, filled);
        let sound = match (mob, water) {
            // Mobs have a sound of their own.
            (Some(_), _) => None,
            (None, true) => Some("minecraft:item.bucket.empty"),
            (None, false) => Some("minecraft:item.bucket.empty_lava"),
        };
        if let Some(sound) = sound {
            w.play_sound(sound, front, None);
        }
        super::vibrations::fluid_moved(w, 0, front, false);
    }
    if mob.is_some() {
        w.release_from_bucket(stack, front);
    }
    Some(became("minecraft:bucket"))
}

/// An empty bucket takes the fluid source or powder snow in front.
fn scoop(w: &mut World, front: BlockPos, state: u16) -> Outcome {
    let source = fluid_at(state).filter(|f| f.source).map(|f| f.fluid);
    let (left, filled, sound) = match source {
        _ if blocks::name(state) == "minecraft:powder_snow" => {
            (block::AIR, "powder_snow_bucket", "fill_powder_snow")
        }
        Some(Fluid::Water) if prop(state, "waterlogged").is_some() => (
            with_bool(state, "waterlogged", false),
            "water_bucket",
            "fill",
        ),
        Some(Fluid::Water) if blocks::name(state) == "minecraft:water" => {
            (block::AIR, "water_bucket", "fill")
        }
        Some(Fluid::Lava) => (block::AIR, "lava_bucket", "fill_lava"),
        _ => return Outcome::Dropped,
    };
    w.set_block_updating(front, left);
    w.play_sound(&format!("minecraft:item.bucket.{sound}"), front, None);
    super::vibrations::fluid_moved(w, 0, front, true);
    became(&format!("minecraft:{filled}"))
}

/// Flint and steel: lights TNT, campfires, candles, or a fire.
fn ignite(w: &mut World, front: BlockPos, state: u16) -> Outcome {
    let name = blocks::name(state);
    if name == "minecraft:tnt" {
        w.set_block_updating(front, block::AIR);
        w.prime_tnt(front, tnt::FUSE);
    } else if (name.ends_with("campfire")
        || name.ends_with("candle")
        || name.ends_with("candle_cake"))
        && prop(state, "lit") == Some("false")
        && prop(state, "waterlogged") != Some("true")
    {
        w.set_block_updating(front, with(state, "lit", "true"));
        super::vibrations::changed(w, None, front);
    } else if w.try_light_portal(front) {
        // Fire opens it even where it could not burn.
    } else if let Some(fire) = blocks::fire::fire_for(front, &mut |q| w.block(q)) {
        w.light_fire(front, fire);
        w.block_event_heard(
            super::vibrations::Event::BlockPlace,
            front,
            super::vibrations::Cause::NONE.with_block(fire),
        );
    } else {
        return Outcome::Nothing;
    }
    w.play_sound("minecraft:item.flintandsteel.use", front, None);
    Outcome::Worn(1)
}

/// Shears on whoever is in front: a leashed mob is let off its lead, others sheared.
fn shear(w: &mut World, front: BlockPos) -> Outcome {
    for id in mobs_in(w, front) {
        let mob = &w.mobs[&id];
        if mob.leash.is_some() {
            w.unleash_mob(id, true, "minecraft:item.shears.snip");
            return Outcome::Worn(1);
        }
        if mob.sheared {
            continue;
        }
        if mob.kind == MobKind::SulfurCube {
            if super::sulfur_cubes::shear(w, id) {
                return Outcome::Worn(1);
            }
            continue;
        }
        match mob.kind {
            MobKind::Sheep if mob.age >= 0 => w.shear_sheep(0, id, 0),
            MobKind::Bogged => w.shear_bogged(0, id, 0),
            MobKind::SnowGolem => w.shear_snow_golem(0, id, 0),
            MobKind::Mooshroom if mob.age >= 0 => w.shear_mooshroom(0, id, 0),
            _ => continue,
        }
        return Outcome::Worn(1);
    }
    Outcome::Nothing
}

/// Sets down a skull or pumpkin in front if that completes a wither or a golem, which
/// is then built. Returns whether it was.
fn build(w: &mut World, front: BlockPos, state: u16, name: &str, facing: Dir) -> bool {
    // Not in water, though players can build a wither there.
    if !replaceable(state) || fluid_at(state).is_some() {
        return false;
    }
    let near = |test: &dyn Fn(u16) -> bool| {
        Dir::ALL
            .into_iter()
            .any(|d| w.loaded_block(offset(front, d)).is_some_and(test))
    };
    let skull = name == "minecraft:wither_skeleton_skull";
    let hopeful = if skull {
        crate::rules::difficulty() != crate::rules::Difficulty::Peaceful
            && near(&|s| block_has_tag(s, "minecraft:wither_summon_base_blocks"))
    } else {
        near(&|s| s == block::SNOW_BLOCK || s == block::IRON_BLOCK)
            || super::copper_golems::copper_next_to(w, front).is_some()
    };
    if !hopeful {
        return false;
    }
    let mut placed = state_of(name);
    if !skull && Dir::HORIZONTAL.contains(&facing) {
        placed = with(placed, "facing", facing.name());
    }
    w.set_block(front, placed);
    if skull {
        super::withers::block_placed(w, 0, front, placed);
    } else {
        w.try_build_golem(front);
        super::copper_golems::block_placed(w, 0, front, placed);
    }
    if w.block(front) == placed {
        w.set_block(front, state);
        return false;
    }
    true
}

/// A spawn egg's mob comes out in front.
fn hatch(w: &mut World, front: BlockPos, name: &str, stack: Stack) -> Outcome {
    let Some(kind) = name.strip_suffix("_spawn_egg").and_then(MobKind::from_name) else {
        return Outcome::Dropped;
    };
    let at = middle(front);
    let biome = w.biome_at(front.x, front.y, front.z).unwrap_or_default();
    let mut mob = if kind == MobKind::Villager {
        super::villagers::summoned(at, biome, &mut w.rng)
    } else {
        super::natural_spawning::new_animal(w, kind, at, biome)
    };
    super::equipment::finalize_spawn(w, &mut mob);
    if stack.name.is_some() {
        mob.name = stack.name;
        mob.persistent = true;
    }
    w.mobs.insert(next_entity_id(), mob);
    super::vibrations::entity_placed(w, None, at);
    Outcome::Silent
}

/// Sets a boat on the water in front, or under the air there.
fn launch_boat(w: &mut World, front: BlockPos, facing: Dir, name: &str, state: u16) -> bool {
    let wet = |s: u16| fluid_at(s).is_some_and(|f| f.fluid == Fluid::Water);
    let below = w
        .loaded_block(offset(front, Dir::Down))
        .unwrap_or(block::AIR);
    let surface = if wet(state) {
        f64::from(front.y) + 1.0
    } else if is_air(state) && wet(below) {
        f64::from(front.y)
    } else {
        return false;
    };
    // Clear of the dispenser it comes from.
    let ahead = (BOAT_WIDTH - 1.0) / 2.0 + 0.0625;
    let step = facing.step().map(f64::from);
    let at = [
        f64::from(front.x) + 0.5 + step[0] * ahead,
        surface - FLOAT_DEPTH,
        f64::from(front.z) + 0.5 + step[2] * ahead,
    ];
    w.launch_boat(name, at, yaw_of(facing))
}

/// Sets a minecart on the rail in front, or on one below the air there.
fn put_on_rails(w: &mut World, front: BlockPos, name: &str, state: u16) -> bool {
    if super::minecarts::is_rail(state) {
        return w.put_cart_on(name, front, state);
    }
    let under = offset(front, Dir::Down);
    match w.loaded_block(under) {
        Some(rail) if is_air(state) && super::minecarts::is_rail(rail) => {
            w.put_cart_on(name, under, rail)
        }
        _ => false,
    }
}

/// Puts armour, a head, a shield or an animal's gear on whoever is in front and has
/// that slot free. Returns whether someone wears it now.
fn equip(w: &mut World, front: BlockPos, stack: Stack, info: &ItemInfo) -> bool {
    let one = stack.with_count(1);
    let name = info.name;
    let worn = match info.equip_slot {
        Some("head") => Some((equipment::HEAD, 5)),
        Some("chest") => Some((equipment::CHEST, 6)),
        Some("legs") => Some((equipment::LEGS, 7)),
        Some("feet") => Some((equipment::FEET, 8)),
        Some("offhand") => Some((equipment::OFF_HAND, OFFHAND)),
        _ => None,
    };
    let Some((slot, player_slot)) = worn else {
        // A saddle, armour, carpet, harness or chest for an animal.
        if info.equip_slot.is_none() && name != "minecraft:chest" {
            return false;
        }
        return mobs_in(w, front).into_iter().any(|id| {
            super::horse_gear::dispensed(w, id, name, one)
                || super::happy_ghasts::dispensed(w, id, name, one)
                || super::wolf_armor::dispensed(w, id, name, one)
        });
    };
    let sound = equip_sound(name);
    let player = w
        .players
        .iter()
        .filter(|(_, p)| {
            p.alive
                && p.mode != GAME_MODE_SPECTATOR
                && reaches(front, p.pos, (0.6, 1.8))
                && p.inventory.slots[player_slot].is_empty()
        })
        .map(|(&id, _)| id)
        .min();
    if let Some(id) = player {
        let p = w.players.get_mut(&id).expect("just found");
        p.inventory.slots[player_slot] = one;
        let at = p.pos;
        let update = p.inventory.set_slot_packet(player_slot);
        w.send(id, update);
        w.play_sound_at(sound, at, 1.0, 1.0, None);
        super::vibrations::worn(w, None, at, true);
        return true;
    }
    if let Some(at) = w.dress_stand(slot, one, |at| reaches(front, at, (0.5, 1.975))) {
        w.play_sound_at(sound, at, 1.0, 1.0, None);
        return true;
    }
    for id in mobs_in(w, front) {
        let Some(mut mob) = w.mobs.remove(&id) else {
            continue;
        };
        let dressed = equipment::dress(w, id, &mut mob, slot, one);
        let at = mob.pos;
        w.mobs.insert(id, mob);
        if dressed {
            w.play_sound_at(sound, at, 1.0, 1.0, None);
            return true;
        }
    }
    false
}

/// The sound of putting a piece of armour on, by what it is made of.
fn equip_sound(name: &str) -> &'static str {
    let is = |what: &str| name.starts_with(&format!("minecraft:{what}"));
    if is("leather_") {
        "minecraft:item.armor.equip_leather"
    } else if is("chainmail_") {
        "minecraft:item.armor.equip_chain"
    } else if is("copper_") {
        "minecraft:item.armor.equip_copper"
    } else if is("iron_") {
        "minecraft:item.armor.equip_iron"
    } else if is("golden_") {
        "minecraft:item.armor.equip_gold"
    } else if is("diamond_") {
        "minecraft:item.armor.equip_diamond"
    } else if is("netherite_") {
        "minecraft:item.armor.equip_netherite"
    } else if is("turtle_") {
        "minecraft:item.armor.equip_turtle"
    } else if is("elytra") {
        "minecraft:item.armor.equip_elytra"
    } else {
        "minecraft:item.armor.equip_generic"
    }
}
