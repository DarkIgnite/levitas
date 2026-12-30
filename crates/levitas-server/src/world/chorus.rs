//! Chorus flowers growing into chorus trees, and being shot down, following the
//! Minecraft Wiki ("Chorus Flower"). What holds plants and flowers up is in
//! `blocks/chorus.rs`.

use super::*;
use crate::blocks::chorus::{connected, is_flower, is_plant};
use crate::blocks::{offset, prop, with, Dir};

const LEVEL_EVENT_GROWS: i32 = 1033;
const LEVEL_EVENT_DIES: i32 = 1034;
/// The age at which a flower is done.
const DEAD: u32 = 5;

fn age(state: u16) -> u32 {
    prop(state, "age").and_then(|a| a.parse().ok()).unwrap_or(0)
}

/// How likely a flower grows upwards, in percent, over `stem` plant blocks standing on
/// end stone (`rooted`) or in the air.
fn upward_chance(stem: u32, rooted: bool) -> u32 {
    match (stem, rooted) {
        (0 | 1, _) => 100,
        (2, true) => 60,
        (2, false) => 50,
        (3, true) => 40,
        (3, false) => 25,
        (4, true) => 20,
        _ => 0,
    }
}

impl World {
    /// A random tick of a chorus flower.
    pub(super) fn grow_chorus(&mut self, pos: BlockPos, state: u16) {
        let above = offset(pos, Dir::Up);
        let age = age(state);
        if age >= DEAD || above.y > MAX_Y || !self.loaded_block(above).is_some_and(is_air) {
            return;
        }
        // The stem below it, and what that stands on.
        let mut stem = 0;
        let mut under = offset(pos, Dir::Down);
        while stem < 5 && self.loaded_block(under).is_some_and(is_plant) {
            stem += 1;
            under = offset(under, Dir::Down);
        }
        let rooted = self
            .loaded_block(under)
            .is_some_and(|s| block_has_tag(s, "minecraft:supports_chorus_flower"));

        let up = self.rng.below(100) < upward_chance(stem, rooted);
        if up && self.open_around(above, Some(Dir::Down)) {
            self.set_block(above, state);
            self.becomes_stem(pos);
            self.level_event(LEVEL_EVENT_GROWS, above, 0);
            return;
        }
        let mut branched = false;
        if age < DEAD - 1 {
            // 1 to 4 tries from an unbranched stem, 0 to 3 from a branch.
            let tries = self.rng.below(4) + u32::from(rooted);
            let older = with(state, "age", &(age + 1).to_string());
            for _ in 0..tries {
                let dir = Dir::HORIZONTAL[self.rng.below(4) as usize];
                let to = offset(pos, dir);
                let open = self.loaded_block(to).is_some_and(is_air)
                    && self
                        .loaded_block(offset(to, Dir::Down))
                        .is_some_and(is_air)
                    && Dir::HORIZONTAL
                        .into_iter()
                        .filter(|&d| d != dir.opposite())
                        .all(|d| self.loaded_block(offset(to, d)).is_some_and(is_air));
                if open {
                    self.set_block(to, older);
                    self.level_event(LEVEL_EVENT_GROWS, to, 0);
                    branched = true;
                }
            }
        }
        if branched {
            self.becomes_stem(pos);
        } else {
            self.set_block_updating(pos, with(state, "age", &DEAD.to_string()));
            self.level_event(LEVEL_EVENT_DIES, pos, 0);
        }
    }

    /// Whether `pos` is air with air on every side but `but` and below.
    fn open_around(&self, pos: BlockPos, but: Option<Dir>) -> bool {
        self.loaded_block(pos).is_some_and(is_air)
            && Dir::ALL
                .into_iter()
                .filter(|&d| Some(d) != but)
                .all(|d| {
                    let at = offset(pos, d);
                    at.y > MAX_Y || self.loaded_block(at).is_some_and(is_air)
                })
    }

    /// The flower at `pos` turns into a piece of the plant.
    fn becomes_stem(&mut self, pos: BlockPos) {
        let plant = BlockInfo::by_name("minecraft:chorus_plant")
            .expect("chorus plants exist")
            .default_state;
        let plant = connected(plant, pos, &mut |q| self.block(q));
        self.set_block_updating(pos, plant);
    }

    /// Something shot at `at`, flying along `vel`, knocks down the chorus flower it hit,
    /// which drops itself.
    pub(super) fn shoot_flower(&mut self, at: [f64; 3], vel: [f64; 3]) {
        if !crate::rules::bool("projectiles_can_break_blocks") {
            return;
        }
        let Some((pos, state, _)) = self.block_struck(at, vel) else {
            return;
        };
        if !is_flower(state) {
            return;
        }
        self.pop_block(pos, state);
        if let Some(item) = ItemInfo::id_of("minecraft:chorus_flower") {
            self.drop_at_block(pos, Stack::new(item, 1));
        }
        self.update_neighbors(pos);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-chorus-{}-{}",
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

    fn state(name: &str) -> u16 {
        BlockInfo::by_name(name).unwrap().default_state
    }

    fn all(w: &mut World, is: fn(u16) -> bool) -> Vec<(BlockPos, u16)> {
        let mut found = Vec::new();
        for x in -20..=20 {
            for z in -20..=20 {
                for y in -60..-30 {
                    let pos = BlockPos::new(x, y, z);
                    let s = w.block(pos);
                    if is(s) {
                        found.push((pos, s));
                    }
                }
            }
        }
        found
    }

    #[test]
    fn a_flower_on_end_stone_grows_into_a_tree_that_falls_with_its_foot() {
        for seed in 0..6 {
            let mut w = world();
            w.rng = Rng::new(seed);
            let root = BlockPos::new(0, -60, 0);
            w.set_block_updating(root, state("minecraft:end_stone"));
            let foot = offset(root, Dir::Up);
            w.set_block_updating(foot, state("minecraft:chorus_flower"));
            // Grown out: every flower is dead.
            for _ in 0..400 {
                let young: Vec<_> = all(&mut w, is_flower)
                    .into_iter()
                    .filter(|&(_, s)| age(s) < DEAD)
                    .collect();
                if young.is_empty() {
                    break;
                }
                for (pos, s) in young {
                    if w.block(pos) == s {
                        w.grow_chorus(pos, s);
                    }
                }
            }
            let flowers = all(&mut w, is_flower);
            let plants = all(&mut w, is_plant);
            assert!(!flowers.is_empty() && flowers.iter().all(|&(_, s)| age(s) == DEAD));
            assert!(plants.len() >= 2, "seed {seed}: {}", plants.len());
            // What has grown holds up by the rules it falls by.
            for (pos, s) in plants.iter().chain(&flowers) {
                let now = crate::blocks::updated(*s, *pos, &mut |q| w.block(q));
                assert_eq!(now, *s, "at {pos:?}");
            }
            // Without its foot all of it comes down; the flowers leave nothing.
            let s = w.block(foot);
            w.pop_block(foot, s);
            w.update_neighbors(foot);
            assert!(all(&mut w, |s| is_plant(s) || is_flower(s)).is_empty());
            let flower = ItemInfo::id_of("minecraft:chorus_flower").unwrap();
            assert!(w.items.values().all(|i| i.stack_ref().item != flower));
        }
    }

    #[test]
    fn a_covered_flower_waits_and_a_shot_one_drops() {
        let mut w = world();
        let root = BlockPos::new(0, -60, 0);
        w.set_block_updating(root, state("minecraft:end_stone"));
        let at = offset(root, Dir::Up);
        let flower = state("minecraft:chorus_flower");
        w.set_block_updating(at, flower);
        w.set_block_updating(offset(at, Dir::Up), block::STONE);
        w.grow_chorus(at, flower);
        assert_eq!(w.block(at), flower, "no room above: it does not even age");
        assert_eq!(w.rng.below(1), 0);
        w.shoot_arrow(
            0,
            false,
            arrows::Shot {
                from: [0.5, -58.5, 4.5],
                dir: [0.0, 0.0, -1.0],
                speed: 2.0,
                base_damage: 2.0,
                ..Default::default()
            },
        );
        for _ in 0..10 {
            w.tick_arrows();
        }
        assert_eq!(w.block(at), block::AIR);
        let item = ItemInfo::id_of("minecraft:chorus_flower").unwrap();
        assert_eq!(
            w.items
                .values()
                .filter(|i| i.stack_ref().item == item)
                .count(),
            1
        );
    }
}
