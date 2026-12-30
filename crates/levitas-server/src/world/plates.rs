//! Pressure plates: what presses them, how strongly, and when they come back up.
//!
//! Follows the Minecraft Wiki (Pressure Plate, Light and Heavy Weighted Pressure
//! Plate). A plate is pressed while an entity's collision box meets the quarter of a
//! block above it, as wide as the plate: any entity for wooden plates, players, mobs
//! and armour stands for stone ones. Weighted plates count entities (a stack of items
//! is one): the light one gives 1 for each, the heavy one 1 for every 10. A pressed
//! plate looks again every 20 ticks, a weighted one every 10, and comes up when nothing
//! is left on it. It gives weak power around it and strong power to the block below.

use super::touch::What;
use super::vibrations::{Cause, Event, Who};
use super::*;
use crate::blocks::{self, prop, with, with_bool};

/// Ticks between two looks at what stands on a pressed plate.
const PLATE_TICKS: u64 = 20;
const WEIGHTED_TICKS: u64 = 10;
/// The box above a plate that entities are felt in: its margin and height.
const MARGIN: f64 = 1.0 / 16.0;
const HEIGHT: f64 = 0.25;
/// How many entities each step of power takes on the two weighted plates.
const LIGHT_STEP: usize = 1;
const HEAVY_STEP: usize = 10;

/// Entities per step of power on a weighted plate; `None` for the others.
fn weighted_step(state: u16) -> Option<usize> {
    match blocks::name(state) {
        "minecraft:light_weighted_pressure_plate" => Some(LIGHT_STEP),
        "minecraft:heavy_weighted_pressure_plate" => Some(HEAVY_STEP),
        _ => None,
    }
}

/// The power a plate gives now.
fn plate_power(state: u16) -> u8 {
    match prop(state, "power") {
        Some(p) => p.parse().unwrap_or(0),
        None if prop(state, "powered") == Some("true") => 15,
        None => 0,
    }
}

fn plate_sound(state: u16, down: bool) -> String {
    let name = blocks::name(state);
    let family = if name.contains("weighted") {
        "metal"
    } else if block_has_tag(state, "minecraft:stone_pressure_plates") {
        "stone"
    } else if name.contains("bamboo") {
        "bamboo_wood"
    } else if name.contains("cherry") {
        "cherry_wood"
    } else if name.contains("crimson") || name.contains("warped") {
        "nether_wood"
    } else {
        "wooden"
    };
    let action = if down { "click_on" } else { "click_off" };
    format!("minecraft:block.{family}_pressure_plate.{action}")
}

impl World {
    /// The power what stands on the plate at `pos` calls for.
    fn plate_load(&self, pos: BlockPos, state: u16) -> u8 {
        let [x, y, z] = [pos.x, pos.y, pos.z].map(f64::from);
        let min = [x + MARGIN, y, z + MARGIN];
        let max = [x + 1.0 - MARGIN, y + HEIGHT, z + 1.0 - MARGIN];
        if let Some(step) = weighted_step(state) {
            return self
                .count_touching(min, max, |_| true)
                .div_ceil(step)
                .min(15) as u8;
        }
        let living_only = block_has_tag(state, "minecraft:stone_pressure_plates");
        let on_it = self.count_touching(min, max, |b| !living_only || b.what == What::Living);
        if on_it > 0 {
            15
        } else {
            0
        }
    }

    /// Something is in the block of the plate at `pos`: a plate that is up feels for it.
    pub(super) fn touch_plate(&mut self, pos: BlockPos, state: u16, who: Option<Who>) {
        if plate_power(state) == 0 {
            self.weigh_plate(pos, state, who);
        }
    }

    /// A pressed plate looks again at what is on it.
    pub(super) fn plate_tick(&mut self, pos: BlockPos, state: u16) {
        if plate_power(state) > 0 {
            self.weigh_plate(pos, state, None);
        }
    }

    fn weigh_plate(&mut self, pos: BlockPos, state: u16, who: Option<Who>) {
        let before = plate_power(state);
        let power = self.plate_load(pos, state);
        if power != before {
            let new = if weighted_step(state).is_some() {
                with(state, "power", &power.to_string())
            } else {
                with_bool(state, "powered", power > 0)
            };
            self.set_block(pos, new);
            if (power > 0) != (before > 0) {
                self.play_sound(&plate_sound(state, power > 0), pos, None);
                let event = if power > 0 {
                    Event::BlockActivate
                } else {
                    Event::BlockDeactivate
                };
                self.block_event_heard(event, pos, Cause::by(who));
            }
        }
        if power > 0 {
            let wait = if weighted_step(state).is_some() {
                WEIGHTED_TICKS
            } else {
                PLATE_TICKS
            };
            let state = self.block(pos);
            if !self.is_scheduled(pos, state) {
                self.schedule(pos, state, wait);
            }
        }
    }
}
