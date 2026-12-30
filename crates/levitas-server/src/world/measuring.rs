//! What a redstone comparator reads from the block behind it, following the Minecraft
//! Wiki (Redstone Comparator, "Measure block state"): how full a container is, how much
//! of a cake is left, the honey in a hive, the item in a frame, ...

use levitas_nbt::Compound;

use super::*;
use crate::blocks::redstone::{is_comparator, is_conductor, is_measurable, MAX_POWER};
use crate::blocks::{self, offset, prop, Dir};

/// How far a creaking can be from its heart before the comparator reads nothing.
const CREAKING_REACH: f64 = 32.0;

/// How full slots are: 0 when empty, else 1 to 15.
pub fn fullness<'a>(slots: impl Iterator<Item = &'a Stack>) -> u8 {
    let mut count = 0;
    let mut full = 0.0;
    for s in slots {
        count += 1;
        if !s.is_empty() {
            full += f64::from(s.count) / f64::from(s.max_stack());
        }
    }
    if full <= 0.0 {
        0
    } else {
        1 + (full / f64::from(count) * 14.0).floor() as u8
    }
}

fn number(state: u16, property: &str) -> u8 {
    prop(state, property)
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

impl World {
    /// The signal the block at `pos` gives a comparator, if comparators read it.
    pub(super) fn container_signal(&self, pos: BlockPos) -> Option<u8> {
        let state = self.loaded_block(pos)?;
        if !is_measurable(state) {
            return None;
        }
        let n = blocks::name(state);
        Some(match n {
            // Composters and cauldrons give their level.
            "minecraft:composter"
            | "minecraft:water_cauldron"
            | "minecraft:powder_snow_cauldron" => number(state, "level"),
            "minecraft:lava_cauldron" => 3,
            "minecraft:cauldron" => 0,
            // Two for every slice left.
            "minecraft:cake" => 14 - 2 * number(state, "bites"),
            "minecraft:beehive" | "minecraft:bee_nest" => number(state, "honey_level"),
            "minecraft:respawn_anchor" => match number(state, "charges") {
                0 => 0,
                charges => 4 * charges - 1,
            },
            "minecraft:end_portal_frame" => {
                if prop(state, "eye") == Some("true") {
                    MAX_POWER
                } else {
                    0
                }
            }
            "minecraft:sculk_sensor" | "minecraft:calibrated_sculk_sensor" => {
                self.circuits.sculk.get(&pos).copied().unwrap_or(0)
            }
            "minecraft:detector_rail" => self.cart_signal(pos, state),
            "minecraft:creaking_heart" => self.heart_signal(pos),
            "minecraft:chiseled_bookshelf" => self.bookshelf_signal(pos),
            _ if n.ends_with("command_block") => self
                .kept_block_entity(pos)
                .and_then(|nbt| nbt.int("SuccessCount"))
                .unwrap_or(0)
                .clamp(0, 15) as u8,
            _ if n.ends_with("_shelf") => self.shelf_signal(pos),
            _ if n.ends_with("candle_cake") => 14,
            _ if n.ends_with("copper_bulb") => {
                if prop(state, "lit") == Some("true") {
                    MAX_POWER
                } else {
                    0
                }
            }
            _ if n.ends_with("copper_golem_statue") => match prop(state, "copper_golem_pose") {
                Some("sitting") => 2,
                Some("running") => 3,
                Some("star") => 4,
                _ => 1,
            },
            _ => self.fill_signal(pos, state),
        })
    }

    /// How full a container is. A large chest counts as one, and a chest that cannot be
    /// opened reads as empty.
    fn fill_signal(&self, pos: BlockPos, state: u16) -> u8 {
        match self.block_entities.get(&pos) {
            Some(BlockEntity::Lectern(l)) => return l.signal(),
            Some(BlockEntity::Crafter(c)) => return c.signal(),
            Some(BlockEntity::Jukebox(j)) => return j.signal(),
            _ => {}
        }
        let own = self.block_entities.get(&pos);
        let slots = own.map(BlockEntity::stacks).unwrap_or_default();
        if !blocks::name(state).ends_with("chest") {
            return fullness(slots.iter());
        }
        let shut = |at: BlockPos| {
            self.loaded_block(offset(at, Dir::Up))
                .is_some_and(is_conductor)
                || super::cats::on_chest(self, at)
        };
        let partner = blocks::chest_partner(state, pos).filter(|&q| {
            self.loaded_block(q)
                .is_some_and(|s| blocks::same_block(s, state))
        });
        if shut(pos) || partner.is_some_and(shut) {
            return 0;
        }
        let other = partner
            .and_then(|q| self.block_entities.get(&q))
            .map(BlockEntity::stacks)
            .unwrap_or_default();
        fullness(slots.iter().chain(other.iter()))
    }

    /// The fullest chest or hopper minecart on a powered detector rail.
    fn cart_signal(&self, pos: BlockPos, state: u16) -> u8 {
        if prop(state, "powered") != Some("true") {
            return 0;
        }
        self.carts
            .values()
            .filter(|c| c.pos.map(|v| v.floor() as i32) == [pos.x, pos.y, pos.z])
            .filter_map(|c| c.chest.as_ref())
            .map(|slots| fullness(slots.iter()))
            .max()
            .unwrap_or(0)
    }

    /// A heart reads stronger the nearer its creaking is.
    fn heart_signal(&self, pos: BlockPos) -> u8 {
        self.mobs
            .values()
            .filter(|m| m.kind == mobs::MobKind::Creaking && m.home == Some(pos) && m.alive())
            .map(|m| {
                let centre = [pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5);
                let d: f64 = (0..3).map(|i| (m.pos[i] - centre[i]).powi(2)).sum();
                let near = (d.sqrt() / CREAKING_REACH).min(1.0);
                MAX_POWER - (near * f64::from(MAX_POWER)).floor() as u8
            })
            .max()
            .unwrap_or(0)
    }

    /// The slot a book last went into or came out of, counted from one.
    fn bookshelf_signal(&self, pos: BlockPos) -> u8 {
        self.kept_block_entity(pos)
            .and_then(|nbt| nbt.int("last_interacted_slot"))
            .map_or(0, |slot| (slot + 1).clamp(0, 6) as u8)
    }

    /// One, two and four for an item in a shelf's first, second and third slot.
    fn shelf_signal(&self, pos: BlockPos) -> u8 {
        self.kept_block_entity(pos)
            .and_then(|nbt| nbt.list("Items"))
            .unwrap_or_default()
            .iter()
            .filter_map(|i| i.as_compound()?.int("Slot"))
            .filter(|slot| (0..3).contains(slot))
            .fold(0, |bits, slot| bits | 1 << slot)
    }

    /// Notes the frequency of the vibration a sculk sensor last picked up (1 to 15, 0
    /// for none yet), which is what a comparator reads from it.
    #[allow(dead_code)] // for the sensors themselves, which are not in the game yet
    pub(super) fn set_sculk_frequency(&mut self, pos: BlockPos, frequency: u8) {
        self.circuits.sculk.insert(pos, frequency.min(MAX_POWER));
        self.redstone_dirty.push(pos);
    }

    /// An item frame in `pos` facing `facing`, as a comparator reads it: its item's
    /// rotation plus one, or 0 when empty.
    pub(super) fn frame_signal(&self, pos: BlockPos, facing: Dir) -> Option<u8> {
        self.hanging.values().find_map(|h| match h.what {
            super::hanging::What::Frame { item, rotation, .. }
                if h.block == pos && h.facing == facing =>
            {
                Some(if item.is_empty() { 0 } else { rotation % 8 + 1 })
            }
            _ => None,
        })
    }

    /// What a comparator reads at `pos`, looking in direction `back`: the block there or
    /// the item frame hung on its way, whichever is stronger.
    pub(super) fn measured(&self, pos: BlockPos, back: Dir) -> Option<u8> {
        self.container_signal(pos).max(self.frame_signal(pos, back))
    }

    /// The comparators that read the block at `pos`: right beside it, or behind one
    /// solid block.
    pub(super) fn comparators_reading(&self, pos: BlockPos) -> Vec<BlockPos> {
        let mut found = Vec::new();
        for d in [Dir::West, Dir::East, Dir::North, Dir::South] {
            let beside = offset(pos, d);
            let Some(state) = self.loaded_block(beside) else {
                continue;
            };
            let at = if is_conductor(state) {
                offset(beside, d)
            } else {
                beside
            };
            let reads = self
                .loaded_block(at)
                .is_some_and(|s| is_comparator(s) && blocks::facing(s) == Some(d.opposite()));
            if reads {
                found.push(at);
            }
        }
        found
    }

    /// A block entity Levitas keeps as it was saved without managing it.
    fn kept_block_entity(&self, pos: BlockPos) -> Option<&Compound> {
        self.kept
            .get(&pos.chunk())?
            .block_entities
            .iter()
            .find(|(at, _, _)| *at == pos)
            .map(|(_, _, nbt)| nbt)
    }
}
