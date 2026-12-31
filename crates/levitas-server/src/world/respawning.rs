//! Where players come back to life, following the Minecraft Wiki (Bed, "Setting the
//! spawn point"; Respawn Anchor; Spawn).
//!
//! - A bed in the overworld, a charged respawn anchor in the Nether, or `/spawnpoint` in
//!   any dimension: the last of them used is where a player respawns, wherever they died.
//! - They stand up beside the bed or anchor, facing it. If it is gone, empty, or there is
//!   no room, they respawn at the world spawn instead, are told so, and it is forgotten.
//! - Respawning at an anchor takes one of its up to four charges, which glowstone gives
//!   it. Coming back from the End takes none.
//! - In other dimensions using a charged anchor makes it explode.

use super::dimension::Dimension;
use super::portal::PLAYER_SIZE;
use super::survival::Damage;
use super::time::{action_bar, game_event};
use super::*;
use crate::blocks::{self, offset, prop, with, Dir};
use crate::inventory::OFFHAND;
use levitas_registry::collision_boxes;

/// "You have no home bed or charged Respawn Anchor, or it was obstructed".
const GAME_EVENT_NO_RESPAWN_BLOCK: u8 = 0;
/// How many charges an anchor takes.
pub(super) const MAX_CHARGES: u8 = 4;
/// The power it explodes with where it does not work.
const EXPLOSION_POWER: f32 = 5.0;

/// The columns around an anchor in the order they are tried. The wiki shows the order in
/// a picture only; here the four sides come first, then the corners.
const AROUND: [(i32, i32); 8] = [
    (0, -1),
    (-1, 0),
    (0, 1),
    (1, 0),
    (-1, -1),
    (1, -1),
    (-1, 1),
    (1, 1),
];

/// Where and how a player comes back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Spot {
    pub(super) pos: [f64; 3],
    pub(super) yaw: f32,
}

fn is_anchor(state: u16) -> bool {
    blocks::name(state) == "minecraft:respawn_anchor"
}

fn charges(state: u16) -> u8 {
    prop(state, "charges")
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

/// The way someone at `from` faces to look at the middle of `block`.
fn yaw_towards(from: [f64; 3], block: BlockPos) -> f32 {
    let dx = f64::from(block.x) + 0.5 - from[0];
    let dz = f64::from(block.z) + 0.5 - from[2];
    (-dx).atan2(dz).to_degrees() as f32
}

impl World {
    /// The dimension player `id` respawns in.
    pub(super) fn respawn_dimension(&self, id: i32) -> Dimension {
        match self.players.get(&id) {
            Some(p) if p.respawn.is_some() => p.respawn_in,
            _ => Dimension::Overworld,
        }
    }

    /// Where player `id` comes back in this dimension: beside their bed or anchor (whose
    /// charge is used if they `died`). `None` if they have none here that works, which is
    /// then forgotten and, if they died, told.
    pub(super) fn respawn_spot(&mut self, id: i32, died: bool) -> Option<Spot> {
        let p = self.players.get(&id)?;
        let at = p.respawn.filter(|_| p.respawn_in == self.dimension)?;
        let (forced, yaw) = (p.respawn_forced, p.respawn_yaw);
        if forced {
            let pos = [
                f64::from(at.x) + 0.5,
                f64::from(at.y),
                f64::from(at.z) + 0.5,
            ];
            return Some(Spot { pos, yaw });
        }
        // Beside it may be the next chunk over.
        for (dx, dz) in [(-3, -3), (-3, 3), (3, -3), (3, 3)] {
            let (cx, cz) = BlockPos::new(at.x + dx, at.y, at.z + dz).chunk();
            self.chunk(cx, cz);
        }
        let state = self.block(at);
        if blocks::is_bed(state) && self.dimension.beds_work() {
            if let Some(pos) = self.spot_by_bed(at, state, yaw) {
                return Some(pos);
            }
        } else if is_anchor(state) && charges(state) > 0 && self.dimension == Dimension::Nether {
            if let Some(spot) = self.spot_by_anchor(at) {
                if died {
                    let left = (charges(state) - 1).to_string();
                    self.set_block_updating(at, with(state, "charges", &left));
                    self.play_sound("minecraft:block.respawn_anchor.deplete", at, None);
                }
                return Some(spot);
            }
        }
        if died {
            self.players.get_mut(&id)?.respawn = None;
            self.send(id, game_event(GAME_EVENT_NO_RESPAWN_BLOCK, 0.0));
        }
        None
    }

    /// A place beside a bed for someone who looked to `yaw` when they last used it:
    /// around it from the side of its head they stood on, then on top of it.
    pub(super) fn spot_by_bed(&self, at: BlockPos, state: u16, yaw: f32) -> Option<Spot> {
        let head_first = prop(state, "part") == Some("head");
        let other = blocks::other_part(state, at)?;
        let (head, foot) = if head_first { (at, other) } else { (other, at) };
        // Along the bed towards its head, and to its right.
        let (fx, fz) = (head.x - foot.x, head.z - foot.z);
        let (rx, rz) = (-fz, fx);
        let look = f64::from(yaw).to_radians();
        let to_right = -look.sin() * f64::from(rx) + look.cos() * f64::from(rz);
        // Whoever looks to the right stands on the left.
        let side = if to_right > 1e-4 { -1 } else { 1 };
        // Steps from the head towards the foot, and to the side.
        const RING: [(i32, i32); 10] = [
            (0, 1),
            (1, 1),
            (2, 1),
            (2, 0),
            (2, -1),
            (1, -1),
            (0, -1),
            (-1, -1),
            (-1, 0),
            (-1, 1),
        ];
        RING.iter()
            .find_map(|&(back, out)| {
                let x = head.x - fx * back + rx * out * side;
                let z = head.z - fz * back + rz * out * side;
                // The floor may be a block lower than the bed's.
                (0..2).find_map(|down| self.standing_in(BlockPos::new(x, head.y - down, z)))
            })
            .or_else(|| self.standing_in(BlockPos::new(head.x, head.y + 1, head.z)))
            .or_else(|| self.standing_in(BlockPos::new(foot.x, foot.y + 1, foot.z)))
            .or_else(|| self.standing_in(head))
            .or_else(|| self.standing_in(foot))
            .map(|pos| Spot {
                pos,
                yaw: yaw_towards(pos, head),
            })
    }

    /// A place around an anchor: on its level or one below, column by column, then a
    /// level higher, on top of it last.
    fn spot_by_anchor(&self, at: BlockPos) -> Option<Spot> {
        let column = |(dx, dz): (i32, i32), dy: i32| {
            self.standing_in(BlockPos::new(at.x + dx, at.y + dy, at.z + dz))
        };
        AROUND
            .iter()
            .find_map(|&c| column(c, 0).or_else(|| column(c, -1)))
            .or_else(|| AROUND.iter().find_map(|&c| column(c, 1)))
            .or_else(|| column((0, 0), 1))
            .map(|pos| Spot {
                pos,
                yaw: yaw_towards(pos, at),
            })
    }

    /// Where a player's feet are if they stand in the block at `at`, if they can: on
    /// something in it, or on the block under it, with room above and nothing that hurts.
    fn standing_in(&self, at: BlockPos) -> Option<[f64; 3]> {
        let top = |state: u16| {
            collision_boxes(state)
                .iter()
                .map(|b| f64::from(b[4]))
                .fold(0.0, f64::max)
        };
        let here = self.loaded_state(at)?;
        let below = self.loaded_state(offset(at, Dir::Down))?;
        let up = match top(here) {
            h if h > 0.0 && h < 1.0 => h,
            h if h >= 1.0 => return None,
            // A fence or the like below reaches into this block.
            _ => top(below) - 1.0,
        };
        if up < 0.0 {
            return None;
        }
        let hurts = |s: u16| {
            crate::blocks::fluid::fluid_at(s)
                .is_some_and(|f| f.fluid == crate::blocks::fluid::Fluid::Lava)
                || block_has_tag(s, "minecraft:fire")
                || matches!(
                    blocks::name(s),
                    "minecraft:cactus"
                        | "minecraft:magma_block"
                        | "minecraft:sweet_berry_bush"
                        | "minecraft:wither_rose"
                        | "minecraft:powder_snow"
                )
                || (blocks::name(s).ends_with("campfire") && prop(s, "lit") == Some("true"))
        };
        if hurts(here) || hurts(below) {
            return None;
        }
        let pos = [
            f64::from(at.x) + 0.5,
            f64::from(at.y) + up,
            f64::from(at.z) + 0.5,
        ];
        self.box_fits(PLAYER_SIZE.0, PLAYER_SIZE.1, pos)
            .then_some(pos)
    }

    /// A player uses a respawn anchor with what is in `slot`: glowstone charges it,
    /// anything else makes it where they respawn. Returns whether the click was handled.
    pub(super) fn use_respawn_anchor(
        &mut self,
        id: i32,
        slot: usize,
        pos: BlockPos,
        state: u16,
    ) -> bool {
        if !is_anchor(state) || self.players.get(&id).is_none_or(|p| !p.alive) {
            return false;
        }
        let charges = charges(state);
        let p = &self.players[&id];
        let holds = |slot: usize| p.inventory.slots[slot].is_named("minecraft:glowstone");
        if charges < MAX_CHARGES && holds(slot) {
            let stack = p.inventory.slots[slot];
            let survival = p.survival();
            let fuller = self.charge_anchor(pos, state);
            super::vibrations::changed(self, Some(id), pos);
            self.advance(
                id,
                super::advancements::Trigger::ItemUsedOnBlock {
                    item: stack,
                    state: fuller,
                },
            );
            self.stat(id, levitas_registry::stat_type::USED, stack.item, 1);
            if survival {
                let p = self.players.get_mut(&id).expect("player exists");
                p.inventory.take(slot, 1);
                let update = p.inventory.set_slot_packet(slot);
                self.send(id, update);
            }
            return true;
        }
        // Glowstone in the other hand has its turn next.
        if charges < MAX_CHARGES && slot != OFFHAND && holds(OFFHAND) {
            return false;
        }
        if charges == 0 {
            return false;
        }
        if self.dimension != Dimension::Nether {
            self.set_block_updating(pos, block::AIR);
            let centre = [pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5);
            self.explode_with_fire(centre, EXPLOSION_POWER, "[Intentional Game Design]");
            return true;
        }
        let here = self.dimension;
        let p = self.players.get_mut(&id).expect("player exists");
        if p.respawn != Some(pos) || p.respawn_in != here || p.respawn_forced {
            p.respawn = Some(pos);
            p.respawn_in = here;
            p.respawn_forced = false;
            p.respawn_yaw = 0.0;
            self.send(id, action_bar("Respawn point set"));
            self.play_sound("minecraft:block.respawn_anchor.set_spawn", pos, None);
        }
        true
    }

    /// Gives the anchor at `pos` one more charge. Returns its new state.
    pub(super) fn charge_anchor(&mut self, pos: BlockPos, state: u16) -> u16 {
        let more = (charges(state) + 1).min(MAX_CHARGES).to_string();
        let fuller = with(state, "charges", &more);
        self.set_block_updating(pos, fuller);
        self.play_sound("minecraft:block.respawn_anchor.charge", pos, None);
        fuller
    }

    /// The ender pearl of a player landed where they are now: it hurts, and one in
    /// twenty brings an endermite along.
    pub(super) fn pearl_took(&mut self, id: i32) {
        let Some(pos) = self.players.get(&id).map(|p| p.pos) else {
            return;
        };
        self.play_sound_at("minecraft:entity.player.teleport", pos, 1.0, 1.0, None);
        self.damage(id, thrown::PEARL_DAMAGE, Damage::Fall);
        if self.rng.below(20) == 0
            && crate::rules::difficulty() != crate::rules::Difficulty::Peaceful
        {
            let mite = mobs::Mob::new(mobs::MobKind::Endermite, pos, &mut self.rng);
            self.mobs.insert(next_entity_id(), mite);
        }
    }

    /// The day goes on in every dimension, though only the overworld shows it: what
    /// depends on it, such as how hard mobs hit, is the same everywhere.
    pub(super) fn clock_set(&mut self, day_time: i64, clocks: time::Clocks) {
        self.day_time = day_time;
        self.clocks = clocks;
        self.broadcast(self.time_packet(), None);
    }

    /// Tells the other dimensions what time it is.
    pub(super) fn share_time(&mut self) {
        let (day_time, clocks) = (self.day_time, self.clocks);
        self.post_all(|_| Event::Time { day_time, clocks });
    }
}
