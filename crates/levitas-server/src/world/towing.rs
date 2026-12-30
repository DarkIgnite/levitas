//! Boats on leads, following the Minecraft Wiki (Lead, "Leashing mobs"; Boat, "Lead";
//! Happy Ghast, "Carrying leashed entities").
//!
//! - A boat, raft or boat with chest on a lead is pulled along once the lead is taut:
//!   over water, ground and ice, off the shore, and up into the air when what holds it
//!   goes higher than the lead reaches. The mobs aboard go along, which is how mobs that
//!   take no lead can be led. The lead snaps where a mob's does (`leads.rs`).
//! - A lead has no effect on a boat a player rides: their client moves it.
//! - A boat on a happy ghast's lead, and a mob too big for a boat (horses, donkeys,
//!   mules, skeleton and zombie horses, camels, camel husks and sniffers), hang below it
//!   from four leads: lined up with the ghast, not swinging about. Clients draw the four
//!   leads themselves from the ordinary Link Entities packet.
//!
//! The wiki gives no figures for how hard a lead pulls a boat; Levitas uses a spring that
//! starts at six blocks, strong enough to follow a sprinting player.

use super::boats::{Boat, BOAT_HEIGHT, BOAT_WIDTH};
use super::mobs::{yaw_towards, Mob, MobKind};
use super::*;
use crate::blocks::fluid::{fluid_at, Fluid};

/// Speed a taut lead gives a boat each tick, per block it is stretched, and at most.
const SPRING: f64 = 0.05;
const MAX_PULL: f64 = 0.4;
const GRAVITY: f64 = 0.04;
/// How much of its speed a boat keeps each tick on water, on ground, on ice, on blue ice
/// and in the air.
const GLIDE_WATER: f64 = 0.9;
const GLIDE_GROUND: f64 = 0.6;
const GLIDE_ICE: f64 = 0.98;
const GLIDE_BLUE_ICE: f64 = 0.989;
const GLIDE_AIR: f64 = 0.95;
/// The same up and down while it hangs, so that it settles instead of bouncing.
const SETTLE: f64 = 0.9;
/// A lip this high (the shore above the water) does not stop a boat being pulled.
const STEP: f64 = 0.2;
/// Below this speed it has stopped.
const AT_REST: f64 = 0.003;
/// Degrees it turns in one tick.
const TURN: f32 = 10.0;

/// `yaw` turned a little towards `goal`, the short way round.
fn turned(yaw: f32, goal: f32) -> f32 {
    let off = (goal - yaw + 180.0).rem_euclid(360.0) - 180.0;
    (yaw + off.clamp(-TURN, TURN) + 180.0).rem_euclid(360.0) - 180.0
}

/// Whether a mob on a happy ghast's lead hangs from four (the wiki's list, grown up).
pub(super) fn hangs_from_four(mob: &Mob) -> bool {
    use MobKind::*;
    matches!(
        mob.kind,
        Horse | Donkey | Mule | SkeletonHorse | ZombieHorse | Camel | CamelHusk | Sniffer
    ) && mob.size().0 >= BOAT_WIDTH
}

/// Keeps a mob hanging from a happy ghast that faces `yaw` in line with it.
pub(super) fn hang(mob: &mut Mob, yaw: f32) {
    if mob.on_ground_now() {
        return; // on its feet it goes its own way
    }
    mob.target = None;
    mob.path.clear();
    mob.vel[0] = 0.0;
    mob.vel[2] = 0.0;
    mob.yaw = turned(mob.yaw, yaw);
    mob.head_yaw = mob.yaw;
}

impl World {
    /// The lead of boat `id`, held at `at`, pulls once longer than `free`. Below a happy
    /// ghast facing `ghast`, the boat lines up with it. Returns whether the lead held (it
    /// snaps beyond `snap`).
    pub(super) fn pull_boat(
        &mut self,
        id: i32,
        at: [f64; 3],
        (free, snap): (f64, f64),
        ghast: Option<f32>,
    ) -> bool {
        let Some(boat) = self.boats.get_mut(&id) else {
            return false;
        };
        let from = boat.middle();
        let d = [0, 1, 2].map(|i| at[i] - from[i]);
        let distance = d.iter().map(|v| v * v).sum::<f64>().sqrt();
        if distance > snap {
            return false;
        }
        boat.tension = None;
        if distance <= free || boat.rider.is_some() {
            return true;
        }
        let pull = ((distance - free) * SPRING).min(MAX_PULL);
        boat.tension = Some(d.map(|v| v / distance * pull));
        let goal = match ghast {
            Some(yaw) => Some(yaw),
            None if d[0].hypot(d[2]) > 1.0 => Some(yaw_towards(from, at)),
            None => None, // straight above: it hangs as it is
        };
        if let Some(goal) = goal {
            boat.turn_to(turned(boat.yaw(), goal));
        }
        true
    }

    /// Moves a boat (out of `boats` meanwhile) that its lead pulls, or that still glides
    /// on after being pulled. Returns whether it did; otherwise it only drifts.
    pub(super) fn tow(&mut self, boat: &mut Boat) -> bool {
        let taut = boat.tension.take();
        if taut.is_none() && boat.vel.iter().all(|v| v.abs() < AT_REST) {
            boat.vel = [0.0; 3];
            return false;
        }
        let pull = taut.unwrap_or_default();
        let feet = |y: f64| {
            BlockPos::new(
                boat.pos[0].floor() as i32,
                y.floor() as i32,
                boat.pos[2].floor() as i32,
            )
        };
        let water = |state: Option<u16>| {
            state
                .and_then(fluid_at)
                .is_some_and(|f| f.fluid == Fluid::Water)
        };
        let half = BOAT_WIDTH / 2.0;
        let under = self.loaded_state(feet(boat.pos[1] - 0.01));
        let afloat = water(self.loaded_state(feet(boat.pos[1] + 0.05))) || water(under);
        let resting = self.clip_move(boat.pos, half, BOAT_HEIGHT, 1, -0.01) > -0.005;
        let glide = if afloat {
            GLIDE_WATER
        } else if resting {
            match under.map(crate::blocks::name) {
                Some("minecraft:blue_ice") => GLIDE_BLUE_ICE,
                Some("minecraft:ice" | "minecraft:packed_ice" | "minecraft:frosted_ice") => {
                    GLIDE_ICE
                }
                _ => GLIDE_GROUND,
            }
        } else {
            GLIDE_AIR
        };

        // Up and down: afloat or on the ground it stays there unless it is lifted off.
        let lifted = pull[1] > GRAVITY;
        if taut.is_some() && (lifted || !(afloat || resting)) {
            boat.vel[1] = (boat.vel[1] + pull[1] - GRAVITY) * SETTLE;
            let dy = self.clip_move(boat.pos, half, BOAT_HEIGHT, 1, boat.vel[1]);
            if (dy - boat.vel[1]).abs() > 1e-9 {
                boat.vel[1] = 0.0;
            }
            boat.pos[1] += dy;
            boat.falls_at(0.0);
        } else {
            if boat.vel[1] != 0.0 {
                boat.falls_at((-boat.vel[1]).max(0.0));
                boat.vel[1] = 0.0;
            }
            self.drift(boat);
        }

        for axis in [0, 2] {
            boat.vel[axis] = boat.vel[axis] * glide + pull[axis];
            let want = boat.vel[axis];
            let mut moved = self.clip_move(boat.pos, half, BOAT_HEIGHT, axis, want);
            if (moved - want).abs() > 1e-9 && taut.is_some() {
                // Over the lip of the shore.
                let up = self.clip_move(boat.pos, half, BOAT_HEIGHT, 1, STEP);
                let raised = [boat.pos[0], boat.pos[1] + up, boat.pos[2]];
                let over = self.clip_move(raised, half, BOAT_HEIGHT, axis, want);
                if over.abs() > moved.abs() + 1e-9 {
                    boat.pos[1] += up;
                    moved = over;
                }
            }
            if (moved - want).abs() > 1e-9 {
                boat.vel[axis] = 0.0;
            }
            boat.pos[axis] += moved;
        }
        true
    }
}
