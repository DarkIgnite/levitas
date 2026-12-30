//! Which entities touch a block: the boxes of everything in the world, for pressure
//! plates (`plates.rs`), tripwire (`tripwire.rs`) and wooden buttons (`targets.rs`).

use super::block_index::Watch;
use super::vibrations::Who;
use super::*;

const GAME_MODE_SPECTATOR: u8 = 3;

/// What kind of thing touches a block. Pressure plates of stone only answer to the
/// living, wooden buttons only to arrows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum What {
    /// Players, mobs and armour stands.
    Living,
    Item,
    /// Arrows and tridents, in flight or stuck.
    Arrow,
    /// Everything else that has a body.
    Other,
}

/// An entity's collision box.
#[derive(Debug, Clone, Copy)]
pub(super) struct Body {
    pub what: What,
    /// The player or mob it is.
    pub who: Option<Who>,
    pub min: [f64; 3],
    pub max: [f64; 3],
}

fn body(what: What, pos: [f64; 3], width: f64, height: f64) -> Body {
    let half = width / 2.0;
    Body {
        what,
        who: None,
        min: [pos[0] - half, pos[1], pos[2] - half],
        max: [pos[0] + half, pos[1] + height, pos[2] + half],
    }
}

impl Body {
    pub(super) fn meets(&self, min: [f64; 3], max: [f64; 3]) -> bool {
        (0..3).all(|i| self.min[i] < max[i] && self.max[i] > min[i])
    }
}

impl World {
    /// Calls `f` with the box of every entity that can press or cross something: not
    /// spectators, area effect clouds, eyes of ender or markers.
    pub(super) fn each_body(&self, mut f: impl FnMut(Body)) {
        use What::*;
        for (&id, p) in &self.players {
            if p.alive && p.mode != GAME_MODE_SPECTATOR {
                let height = if p.gliding || p.swimming {
                    0.6
                } else if p.sneaking {
                    1.5
                } else {
                    1.8
                };
                f(Body {
                    who: Some(Who::Player(id)),
                    ..body(Living, p.pos, 0.6, height)
                });
            }
        }
        for (&id, m) in &self.mobs {
            // Bats weigh nothing: the wiki has them press no plates, and nothing says
            // they do cross tripwire.
            if m.alive() && m.kind != mobs::MobKind::Bat {
                let (width, height) = m.size();
                f(Body {
                    who: Some(Who::Mob(id)),
                    ..body(Living, m.pos, width, height)
                });
            }
        }
        for s in self.armor_stands.values() {
            if !s.is_marker() {
                f(body(Living, s.pos, 0.5, 1.975));
            }
        }
        for i in self.items.values() {
            f(body(Item, i.position(), 0.25, 0.25));
        }
        for a in self.arrows.values() {
            f(body(Arrow, a.pos(), 0.5, 0.5));
        }
        let mut other = |pos, width, height| f(body(Other, pos, width, height));
        for o in self.orbs.values() {
            other(o.pos(), 0.5, 0.5);
        }
        for t in self.thrown.values() {
            other(t.pos(), 0.25, 0.25);
        }
        for t in self.tnt.values() {
            other(t.pos(), 0.98, 0.98);
        }
        for b in self.falling_blocks.values() {
            other(b.pos, 0.98, 0.98);
        }
        for b in self.boats.values() {
            other(b.pos, 1.375, 0.5625);
        }
        for c in self.carts.values() {
            other(c.pos, 0.98, 0.7);
        }
        for b in self.bullets.values() {
            other(b.pos(), 0.3125, 0.3125);
        }
        for b in self.bobbers.values() {
            other(b.pos, 0.25, 0.25);
        }
        for r in self.rockets.values() {
            other(r.pos, 0.25, 0.25);
        }
        for b in self.fireballs.values() {
            let size = b.size();
            other(b.pos(), size, size);
        }
    }

    /// How many entities picked by `wanted` touch the box from `min` to `max`.
    pub(super) fn count_touching(
        &self,
        min: [f64; 3],
        max: [f64; 3],
        wanted: impl Fn(&Body) -> bool,
    ) -> usize {
        let mut count = 0;
        self.each_body(|b| count += usize::from(b.meets(min, max) && wanted(&b)));
        count
    }

    /// Entities press the plates, cross the tripwires and push the buttons they touch.
    /// Costs nothing where the loaded chunks have none of these.
    pub(super) fn tick_touched_blocks(&mut self) {
        self.tripwires_changed();
        if self.block_index.is_empty(Watch::Touch) {
            return;
        }
        // Each touched block once, with who touches it.
        let mut touched: Vec<(BlockPos, Option<Who>)> = Vec::new();
        self.each_body(|b| {
            let lo = b.min.map(|v| v.floor() as i32);
            let hi = b.max.map(|v| (v - 1e-7).floor() as i32);
            for cx in lo[0] >> 4..=hi[0] >> 4 {
                for cz in lo[2] >> 4..=hi[2] >> 4 {
                    let Some(here) = self.block_index.in_chunk(Watch::Touch, (cx, cz)) else {
                        continue;
                    };
                    for x in lo[0].max(cx * 16)..=hi[0].min(cx * 16 + 15) {
                        for z in lo[2].max(cz * 16)..=hi[2].min(cz * 16 + 15) {
                            for y in lo[1]..=hi[1] {
                                let pos = BlockPos::new(x, y, z);
                                if here.contains(&pos) && !touched.iter().any(|t| t.0 == pos) {
                                    touched.push((pos, b.who));
                                }
                            }
                        }
                    }
                }
            }
        });
        for (pos, who) in touched {
            let Some(state) = self.loaded_block(pos) else {
                continue;
            };
            let name = crate::blocks::name(state);
            if name.ends_with("_pressure_plate") {
                self.touch_plate(pos, state, who);
            } else if name == "minecraft:tripwire" {
                self.touch_tripwire(pos, state, who);
            } else {
                self.touch_button(pos, state);
            }
        }
    }
}
