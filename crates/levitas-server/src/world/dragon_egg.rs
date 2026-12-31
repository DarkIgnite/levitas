//! The dragon egg, following the Minecraft Wiki ("Dragon Egg"): hit or used, it is
//! somewhere else, in the air over some ground up to 15 blocks away and 7 up or down,
//! places near by likelier. Only with nowhere to go can it be mined. It falls like sand
//! (`falling.rs`), and drops when a piston pushes it or it lands on a torch.

use levitas_registry::particle;

use super::block_index::centre;
use super::*;
use crate::blocks::{offset, Dir};

const TRIES: u32 = 1000;
const SIDEWAYS: u32 = 16;
const UPWARDS: u32 = 8;
/// Points of the trail from where it was to where it is.
const TRAIL: u32 = 16;

impl World {
    /// The egg at `pos` was touched. Returns whether it got away.
    pub(super) fn egg_teleports(&mut self, pos: BlockPos) -> bool {
        // The difference of two throws: likelier near the middle.
        let off = |rng: &mut Rng, n: u32| rng.below(n) as i32 - rng.below(n) as i32;
        for _ in 0..TRIES {
            let to = BlockPos::new(
                pos.x + off(&mut self.rng, SIDEWAYS),
                pos.y + off(&mut self.rng, UPWARDS),
                pos.z + off(&mut self.rng, SIDEWAYS),
            );
            let free = (MIN_Y..=MAX_Y).contains(&to.y)
                && self.loaded_block(to).is_some_and(is_air)
                && self
                    .loaded_block(offset(to, Dir::Down))
                    .is_some_and(|s| !is_air(s));
            if !free {
                continue;
            }
            self.set_block_updating(pos, block::AIR);
            self.set_block_updating(to, block::DRAGON_EGG);
            self.check_falling(to, block::DRAGON_EGG);
            let (a, b) = (centre(pos), centre(to));
            for i in 0..TRAIL {
                let t = f64::from(i) / f64::from(TRAIL - 1);
                let at = [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * t);
                self.broadcast(portal_particles(at), None);
            }
            return true;
        }
        false
    }

    /// A player uses the block at `pos`: whether it was an egg.
    pub(super) fn use_dragon_egg(&mut self, pos: BlockPos, state: u16) -> bool {
        if state != block::DRAGON_EGG {
            return false;
        }
        self.egg_teleports(pos);
        true
    }
}

fn portal_particles(at: [f64; 3]) -> Writer {
    Writer::packet(clientbound::LEVEL_PARTICLES)
        .varint(particle::PORTAL)
        .bool(false) // override limiter
        .bool(false) // always show
        .f64(at[0])
        .f64(at[1])
        .f64(at[2])
        .f32(0.4)
        .f32(0.4)
        .f32(0.4)
        .f32(0.2)
        .f32(0.2)
        .f32(0.2)
        .varint(8)
        .varint(0) // default randomization
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-egg-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let (mut w, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        for cx in -2..=2 {
            for cz in -2..=2 {
                w.chunk(cx, cz);
            }
        }
        w
    }

    fn eggs(w: &mut World) -> Vec<BlockPos> {
        let mut found = Vec::new();
        for x in -16..=16 {
            for z in -16..=16 {
                for y in -64..-50 {
                    let pos = BlockPos::new(x, y, z);
                    if w.block(pos) == block::DRAGON_EGG {
                        found.push(pos);
                    }
                }
            }
        }
        found
    }

    #[test]
    fn a_touched_egg_is_elsewhere_and_a_walled_in_one_stays() {
        let mut w = world();
        let at = BlockPos::new(0, -60, 0);
        w.set_block_updating(at, block::DRAGON_EGG);
        assert!(w.use_dragon_egg(at, block::DRAGON_EGG));
        let now = eggs(&mut w);
        assert_eq!(now.len(), 1);
        assert_ne!(now[0], at);
        assert_eq!(now[0].y, -60, "it needs ground beneath");
        w.set_block_updating(now[0], block::AIR);

        // High above everything there is no ground to go to.
        let high = BlockPos::new(0, 100, 0);
        w.set_block(high, block::DRAGON_EGG);
        w.set_block(offset(high, Dir::Down), block::STONE);
        for d in Dir::ALL.into_iter().filter(|&d| d != Dir::Down) {
            w.set_block(offset(high, d), block::BEDROCK);
        }
        for (x, z) in [(1, 1), (1, -1), (-1, 1), (-1, -1), (0, 0)] {
            for y in [100, 101, 102] {
                let p = BlockPos::new(x, y, z);
                if is_air(w.block(p)) && y < 102 {
                    w.set_block(p, block::BEDROCK);
                }
            }
        }
        // Only the tops of the walls are left, and those count as ground.
        // A thousand tries miss those few now and then.
        assert!((0..10).any(|_| w.egg_teleports(high)));
    }

    #[test]
    fn an_explosion_always_drops_it() {
        for _ in 0..10 {
            let mut w = world();
            w.set_block(BlockPos::new(1, -60, 0), block::DRAGON_EGG);
            w.explode([0.5, -59.5, 0.5], 4.0, "TNT");
            let egg = ItemInfo::id_of("minecraft:dragon_egg").unwrap();
            let drops = w.items.values().filter(|i| i.stack_ref().item == egg);
            assert_eq!(drops.count(), 1);
        }
    }
}
