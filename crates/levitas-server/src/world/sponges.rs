//! Sponges, following the Minecraft Wiki (Sponge): placed next to water, or touched by
//! it, one soaks up the water around it, the closest first: up to 118 blocks no more than
//! 6 steps away, each of them reached through others. It turns wet, and stays so until it
//! is smelted or put down in the Nether, where it dries at once in a puff of steam.

use std::collections::VecDeque;
use std::sync::OnceLock;

use super::*;
use crate::blocks::fluid::{fluid_at, Fluid};
use crate::blocks::{self, offset, with, Dir};

/// How many blocks of water a sponge takes, and from how many steps away.
const MOST: usize = 118;
const REACH: u8 = 6;
const LEVEL_EVENT_DRIES: i32 = 2009;

/// The states of a sponge and a wet one.
fn sponges() -> (u16, u16) {
    static STATES: OnceLock<(u16, u16)> = OnceLock::new();
    *STATES.get_or_init(|| {
        let state = |name| BlockInfo::by_name(name).map_or(block::AIR, |b| b.default_state);
        (state("minecraft:sponge"), state("minecraft:wet_sponge"))
    })
}

impl World {
    /// The block at `pos` was placed or something next to it changed: a sponge soaks up
    /// water, or dries.
    pub(super) fn sponge_reacts(&mut self, pos: BlockPos, state: u16) {
        let (dry, wet) = sponges();
        if state == wet && self.dimension.ultrawarm() {
            self.set_block_updating(pos, dry);
            self.level_event(LEVEL_EVENT_DRIES, pos, 0);
            let centre = [pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5);
            let pitch = 0.7 + self.rng.f64() as f32 * 0.14;
            self.play_sound_at("minecraft:block.wet_sponge.dries", centre, 1.0, pitch, None);
        } else if state == dry {
            self.soak_up(pos, wet);
        }
    }

    fn soak_up(&mut self, sponge: BlockPos, wet: u16) {
        let watery = |w: &World, pos: BlockPos| {
            w.loaded_block(pos)
                .filter(|&s| fluid_at(s).is_some_and(|f| f.fluid == Fluid::Water))
        };
        // Mostly there is none.
        if !Dir::ALL
            .iter()
            .any(|&d| watery(self, offset(sponge, d)).is_some())
        {
            return;
        }
        let mut seen = HashSet::from_iter([sponge]);
        let mut queue = VecDeque::from([(sponge, 0u8)]);
        let mut soaked = Vec::new();
        'search: while let Some((from, steps)) = queue.pop_front() {
            for d in Dir::ALL {
                let pos = offset(from, d);
                if !seen.insert(pos) {
                    continue;
                }
                let Some(state) = watery(self, pos) else {
                    continue;
                };
                soaked.push((pos, state));
                if soaked.len() == MOST {
                    break 'search;
                }
                if steps + 1 < REACH {
                    queue.push_back((pos, steps + 1));
                }
            }
        }
        // Wet before anything can react to the water going.
        self.set_block(sponge, wet);
        for &(pos, state) in &soaked {
            // Waterlogged blocks stay without their water; plants that live in it come off.
            if blocks::prop(state, "waterlogged").is_some() {
                self.set_block(pos, with(state, "waterlogged", "false"));
            } else if matches!(
                blocks::name(state),
                "minecraft:water" | "minecraft:bubble_column"
            ) {
                self.set_block(pos, block::AIR);
            } else if self.block(pos) == state {
                self.pop_block(pos, state);
            }
        }
        self.play_sound("minecraft:block.sponge.absorb", sponge, None);
        self.update_neighbors(sponge);
        for (pos, _) in soaked {
            self.update_neighbors(pos);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::dimension::Dimension;
    use super::*;

    fn world(dimension: Dimension) -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-sponge-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let flat = NewWorld {
            kind: WorldKind::Flat,
            seed: Some(0),
        };
        let mut w = World::new_in(dir, flat, dimension).0;
        for cx in -1..=1 {
            for cz in -1..=1 {
                w.chunk(cx, cz);
            }
        }
        w
    }

    fn water() -> u16 {
        Fluid::Water.block()
    }

    /// A pond this wide and deep with its middle at (0, y, 0), walled by nothing.
    fn pond(w: &mut World, half: i32, y: i32, depth: i32) {
        for x in -half..=half {
            for z in -half..=half {
                for dy in 0..depth {
                    w.set_block(BlockPos::new(x, y - dy, z), water());
                }
            }
        }
    }

    fn wet_blocks(w: &mut World) -> usize {
        let mut n = 0;
        for x in -10..=10 {
            for z in -10..=10 {
                for y in -60..-30 {
                    n += usize::from(fluid_at(w.block(BlockPos::new(x, y, z))).is_some());
                }
            }
        }
        n
    }

    #[test]
    fn a_sponge_soaks_up_the_closest_water_and_no_more_than_it_can() {
        let mut w = world(Dimension::Overworld);
        pond(&mut w, 7, -45, 9);
        let before = wet_blocks(&mut w);
        let sponge = BlockPos::new(0, -49, 0);
        w.set_block(sponge, block::AIR);
        w.set_block_updating(sponge, sponges().0);
        assert_eq!(w.block(sponge), sponges().1, "it is wet");
        assert_eq!(wet_blocks(&mut w), before - 1 - MOST);
        assert!(is_air(w.block(BlockPos::new(3, -49, 0))));
        // A wet one takes no more.
        w.set_block(BlockPos::new(1, -49, 0), water());
        w.update_neighbors(BlockPos::new(1, -49, 0));
        assert!(!is_air(w.block(BlockPos::new(1, -49, 0))));
    }

    #[test]
    fn a_sponge_reaches_six_steps_and_not_over_gaps() {
        let mut w = world(Dimension::Overworld);
        let y = -50;
        let sponge = BlockPos::new(0, y, 0);
        w.set_block_updating(sponge, sponges().0);
        assert_eq!(w.block(sponge), sponges().0, "nothing to soak up");
        for x in (1..=8).chain([-2]) {
            w.set_block(BlockPos::new(x, y, 0), water());
        }
        // Water that comes to it later is soaked up as well.
        w.update_neighbors(BlockPos::new(1, y, 0));
        assert_eq!(w.block(sponge), sponges().1);
        assert!(is_air(w.block(BlockPos::new(6, y, 0))));
        for x in [7, 8, -2] {
            assert!(!is_air(w.block(BlockPos::new(x, y, 0))), "{x}");
        }
    }

    #[test]
    fn waterlogged_blocks_stay_and_water_plants_come_off() {
        let mut w = world(Dimension::Overworld);
        let state = |name: &str| BlockInfo::by_name(name).unwrap().default_state;
        let y = -60;
        let slab = with(state("minecraft:oak_slab"), "waterlogged", "true");
        w.set_block(BlockPos::new(1, y, 0), slab);
        w.set_block(BlockPos::new(-1, y, 0), state("minecraft:seagrass"));
        w.set_block_updating(BlockPos::new(0, y, 0), sponges().0);
        assert_eq!(
            w.block(BlockPos::new(1, y, 0)),
            with(slab, "waterlogged", "false")
        );
        assert!(is_air(w.block(BlockPos::new(-1, y, 0))));
    }

    #[test]
    fn wet_sponges_dry_in_the_nether() {
        let mut w = world(Dimension::Overworld);
        let pos = BlockPos::new(0, -40, 0);
        w.set_block_updating(pos, sponges().1);
        assert_eq!(w.block(pos), sponges().1);
        let mut w = world(Dimension::Nether);
        w.set_block_updating(pos, sponges().1);
        assert_eq!(w.block(pos), sponges().0);
    }

    #[test]
    fn drying_a_sponge_fills_the_bucket_under_it() {
        let mut w = world(Dimension::Overworld);
        let at = BlockPos::new(1, -60, 1);
        let furnace = BlockInfo::by_name("minecraft:furnace").unwrap();
        w.set_block(at, furnace.default_state);
        let mut entity = containers::BlockEntity::for_block(furnace.default_state).unwrap();
        let item = |name: &str| Stack::new(ItemInfo::id_of(name).unwrap(), 1);
        entity.stacks_mut()[0] = item("minecraft:wet_sponge");
        // It lights with the last of its fuel; the bucket comes after.
        entity.stacks_mut()[1] = item("minecraft:coal");
        w.block_entities.insert(at, entity);
        w.tick_furnaces();
        w.block_entities.get_mut(&at).unwrap().stacks_mut()[1] = item("minecraft:bucket");
        for _ in 0..200 {
            w.tick_furnaces();
        }
        let items = w.block_entities[&at].stacks();
        assert!(items[0].is_empty());
        assert!(items[1].is_named("minecraft:water_bucket"));
        assert!(items[2].is_named("minecraft:sponge"));
    }
}
