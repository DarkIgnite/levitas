//! Projectiles landing on blocks: target blocks give power by how near the middle they
//! are hit, bells ring, sculk sensors hear it; arrows holding down wooden buttons; and
//! copper bulbs, which a pulse turns on or off.
//!
//! Follows the Minecraft Wiki (Target, Bell, Button, Vibration). A target gives power
//! for 20 ticks when an arrow or trident hits it, for 8 ticks for any other projectile.
//! How the distance from the middle turns into 1 to 15 is not on the wiki; the formula
//! is adapted from Pumpkin (`pumpkin-core/src/block/blocks/redstone/target_block.rs`,
//! Copyright the Pumpkin contributors, GPL-3.0). A target that is still giving power
//! takes no new hit.

use super::block_index::cell_of;
use super::touch::What;
use super::vibrations::{Cause, Event, Who};
use super::*;
use crate::blocks::redstone::attached_to;
use crate::blocks::{self, prop, with, with_bool, Dir};
use levitas_registry::collision_boxes;

const ARROW_TICKS: u64 = 20;
const OTHER_TICKS: u64 = 8;
/// How far ahead of where a projectile stopped the block it hit is looked for, and in
/// steps of what length.
const LOOK_AHEAD: f64 = 1.5;
const LOOK_STEP: f64 = 0.02;
/// Ticks an arrow keeps a wooden button down at a time.
const WOODEN_BUTTON_TICKS: u64 = 30;

/// The power of a target hit at `at`, from 1 at its edges to 15 in the middle of the
/// side that was hit.
fn strength(at: [f64; 3], block: BlockPos) -> u8 {
    let origin = [block.x, block.y, block.z].map(f64::from);
    let mut off = [0, 1, 2].map(|i| (at[i] - origin[i] - 0.5).abs());
    // The largest is the axis the side faces along; the next is the distance on it.
    off.sort_by(f64::total_cmp);
    let near = ((0.5 - off[1]) / 0.5).clamp(0.0, 1.0);
    ((15.0 * near).ceil() as u8).clamp(1, 15)
}

/// Whether `at` is inside what stops a projectile in the block `state` at `pos`.
fn inside(state: u16, pos: BlockPos, at: [f64; 3]) -> bool {
    let origin = [pos.x, pos.y, pos.z].map(f64::from);
    collision_boxes(state).iter().any(|b| {
        (0..3).all(|i| {
            let v = at[i] - origin[i];
            v >= f64::from(b[i]) && v <= f64::from(b[i + 3])
        })
    })
}

impl World {
    /// The block a projectile that stopped at `at`, flying along `vel`, ran into, and
    /// where it met it.
    pub(super) fn block_struck(
        &self,
        at: [f64; 3],
        vel: [f64; 3],
    ) -> Option<(BlockPos, u16, [f64; 3])> {
        let length = vel.iter().map(|v| v * v).sum::<f64>().sqrt();
        let along = if length > 1e-6 {
            vel.map(|v| v / length * LOOK_STEP)
        } else {
            [0.0, -LOOK_STEP, 0.0]
        };
        (0..=(LOOK_AHEAD / LOOK_STEP) as i32).find_map(|i| {
            let p = [0, 1, 2].map(|k| at[k] + along[k] * f64::from(i));
            let pos = cell_of(p);
            let state = self.loaded_block(pos)?;
            inside(state, pos, p).then_some((pos, state, p))
        })
    }

    /// A projectile let go by `shooter` came down on a block at `at`, flying along
    /// `vel`. `arrow` for arrows and tridents; dispensers shoot as nobody (0).
    pub(super) fn projectile_landed(
        &mut self,
        at: [f64; 3],
        vel: [f64; 3],
        arrow: bool,
        shooter: i32,
    ) {
        let owner = Who::of(self, shooter);
        let Some((pos, state, hit)) = self.block_struck(at, vel) else {
            self.game_event(Event::ProjectileLand, at, Cause::thing_of(owner));
            return;
        };
        self.game_event(Event::ProjectileLand, hit, Cause::thing_of(owner));
        match blocks::name(state) {
            "minecraft:bell" => {
                let from = Dir::from_yaw((-vel[0]).atan2(vel[2]).to_degrees() as f32).opposite();
                self.ring_bell(pos, from);
            }
            "minecraft:target" => {
                if let Some(Who::Player(id)) = owner {
                    self.target_hit(id, strength(hit, pos));
                    self.stat(
                        id,
                        levitas_registry::stat_type::CUSTOM,
                        levitas_registry::custom_stat::TARGET_HIT,
                        1,
                    );
                }
                if !self.is_scheduled(pos, state) {
                    let lit = with(state, "power", &strength(hit, pos).to_string());
                    self.set_block(pos, lit);
                    let ticks = if arrow { ARROW_TICKS } else { OTHER_TICKS };
                    self.schedule(pos, lit, ticks);
                }
            }
            _ => {}
        }
    }

    /// Whether an arrow or trident touches the button at `pos`.
    fn arrow_on_button(&self, pos: BlockPos, state: u16) -> bool {
        let Some(on) = attached_to(state) else {
            return false;
        };
        // 6 wide, 4 across and 2 deep (sixteenths of a block), lying against its block.
        let turned = matches!(blocks::facing(state), Some(Dir::East | Dir::West));
        let mut half = [3.0 / 16.0, 2.0 / 16.0, 3.0 / 16.0];
        if !on.is_horizontal() {
            half = if turned {
                [2.0 / 16.0, 1.0 / 16.0, 3.0 / 16.0]
            } else {
                [3.0 / 16.0, 1.0 / 16.0, 2.0 / 16.0]
            };
        }
        let step = on.step();
        let mut middle = super::block_index::centre(pos);
        for i in 0..3 {
            if step[i] != 0 {
                half[i] = 1.0 / 16.0;
                middle[i] += f64::from(step[i]) * 7.0 / 16.0;
            }
        }
        let min = [0, 1, 2].map(|i| middle[i] - half[i]);
        let max = [0, 1, 2].map(|i| middle[i] + half[i]);
        self.count_touching(min, max, |b| b.what == What::Arrow) > 0
    }

    /// Something is in the block of the wooden button at `pos`: arrows press it.
    pub(super) fn touch_button(&mut self, pos: BlockPos, state: u16) {
        if prop(state, "powered") != Some("true") && self.arrow_on_button(pos, state) {
            let down = with_bool(state, "powered", true);
            self.set_block_updating(pos, down);
            self.schedule(pos, down, WOODEN_BUTTON_TICKS);
            self.play_sound(
                &building::button_sound(blocks::name(state), true),
                pos,
                None,
            );
            self.block_event_heard(Event::BlockActivate, pos, Cause::NONE);
        }
    }

    /// Whether the button at `pos`, due to come up, stays down for an arrow in it.
    pub(super) fn button_held(&mut self, pos: BlockPos, state: u16) -> bool {
        let held =
            block_has_tag(state, "minecraft:wooden_buttons") && self.arrow_on_button(pos, state);
        if held {
            self.schedule(pos, state, WOODEN_BUTTON_TICKS);
        } else {
            self.block_event_heard(Event::BlockDeactivate, pos, Cause::NONE);
        }
        held
    }
}

/// A copper bulb turns on or off at once when power arrives, and shows that it gets
/// power for as long as it does.
pub(super) fn react_bulb(w: &mut World, pos: BlockPos, state: u16) {
    let powered = w.power_at(pos) > 0;
    if (prop(state, "powered") == Some("true")) == powered {
        return;
    }
    let mut new = with_bool(state, "powered", powered);
    if powered {
        let lit = prop(state, "lit") != Some("true");
        new = with_bool(new, "lit", lit);
        let sound = if lit { "turn_on" } else { "turn_off" };
        w.play_sound(&format!("minecraft:block.copper_bulb.{sound}"), pos, None);
    }
    w.set_block(pos, new);
}

/// A target stops giving power.
pub(super) fn scheduled_tick(w: &mut World, pos: BlockPos, state: u16) -> bool {
    if blocks::name(state) != "minecraft:target" {
        return false;
    }
    if prop(state, "power") != Some("0") {
        w.set_block(pos, with(state, "power", "0"));
    }
    true
}
