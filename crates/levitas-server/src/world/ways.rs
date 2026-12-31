//! Ways players go that advancements ask about, after the Minecraft Wiki's "Advancement
//! definition" page: falls, being blown up, levitation, riding over lava and travelling
//! through the Nether. Only where each began is remembered.
//!
//! A player thrown up by a wind charge of a player or dispenser takes fall damage only
//! for what they fall below where it burst (Wind Charge).

use levitas_nbt::Tag;

use super::advancements::Part;
use super::conditions::{block_of, Subject};
use super::deeds::Missile;
use super::*;
use crate::blocks::fluid::{fluid_at, Fluid};

/// Where a player entered the Nether, in their saved data as vanilla has it.
const ENTERED: &str = "entered_nether_pos";
/// Falls shorter than this are not worth asking about.
const SHORTEST_FALL: f64 = 1.0;

/// Where the ways a player is on began.
#[derive(Default)]
pub struct Ways {
    /// The highest point of the fall they are in.
    falling: Option<[f64; 3]>,
    blast: Option<Blast>,
    pub(super) levitating: Option<([f64; 3], u64)>,
    lava_ride: Option<[f64; 3]>,
}

/// An explosion that threw a player.
struct Blast {
    at: [f64; 3],
    /// What burst, if it was something on its way.
    cause: Option<Missile>,
    /// Whether it takes the edge off the fall.
    softens: bool,
    /// Whether they went up since, so that the next step down begins a fall.
    risen: bool,
}

impl World {
    /// An explosion or wind burst threw player `id`. `at` is where it burst; where they
    /// were counts.
    pub(super) fn blown_up(
        &mut self,
        id: i32,
        at: [f64; 3],
        cause: Option<Missile>,
        softens: bool,
    ) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        p.ways.blast = Some(Blast {
            at: [p.pos[0], p.pos[1].max(at[1].min(p.pos[1] + 0.5)), p.pos[2]],
            cause,
            softens,
            risen: false,
        });
    }

    /// A player moved by `dy`, and stands on the ground now or does not. `caught` when
    /// something soft (water, a ladder) broke their fall.
    pub(super) fn way_went(&mut self, id: i32, dy: f64, on_ground: bool, caught: bool) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        let at = p.pos;
        if dy > 0.0 {
            p.ways.falling = None;
        }
        let sliding = dy < 0.0 && !on_ground && !p.flying && !p.gliding && !caught;
        let mut blown = None;
        if let Some(blast) = &mut p.ways.blast {
            if dy > 0.0 {
                blast.risen = true;
            } else if dy < 0.0 && blast.risen {
                // From the top of the flight.
                blast.risen = false;
                blown = Some((blast.at, [at[0], at[1] - dy, at[2]], blast.cause));
            }
        }
        if dy < 0.0 && p.ways.falling.is_none() && !p.flying && !p.gliding {
            p.ways.falling = Some([at[0], at[1] - dy, at[2]]);
        }
        let mut fallen = None;
        if on_ground || caught {
            fallen = p.ways.falling.take();
            // The first steps after the burst are still on the ground.
            if dy < 0.0 {
                p.ways.blast = None;
            }
        }
        if let Some(honey) = sliding.then(|| self.honey_beside(at)).flatten() {
            // Honey slows the fall down as they cling to it.
            if let Some(p) = self.players.get_mut(&id) {
                p.fall_distance = p.fall_distance.min(1.0);
            }
            self.slid_down(id, honey);
        }
        if let Some((from, to, cause)) = blown {
            self.happened(id, "minecraft:fall_after_explosion", |_| {
                let mut parts = vec![
                    ("start_position", Part::Spot(from)),
                    ("distance", Part::Moved { from, to }),
                ];
                parts.extend(cause.map(|c| {
                    let cause = Subject {
                        id: c.id,
                        ..Subject::named(c.name, c.pos)
                    };
                    ("cause", Part::Entity(cause))
                }));
                parts
            });
        }
        let alive = self.players.get(&id).is_some_and(|p| p.alive);
        if let Some(from) = fallen.filter(|f| alive && f[1] - at[1] >= SHORTEST_FALL) {
            self.happened(id, "minecraft:fall_from_height", |_| {
                vec![
                    ("start_position", Part::Spot(from)),
                    ("distance", Part::Moved { from, to: at }),
                ]
            });
        }
    }

    /// How much of a fall of `fallen` blocks a player feels who was thrown up by a wind
    /// charge: only what is below where it burst.
    pub(super) fn softened(&self, id: i32, fallen: f64) -> f64 {
        let Some(p) = self.players.get(&id) else {
            return fallen;
        };
        match &p.ways.blast {
            Some(blast) if blast.softens => fallen.min((blast.at[1] - p.pos[1]).max(0.0)),
            _ => fallen,
        }
    }

    /// Levitation and rides through lava, once a tick.
    pub(super) fn tick_ways(&mut self) {
        let now = self.now();
        let mut floats: Vec<(i32, [f64; 3], u64)> = Vec::new();
        let mut rides: Vec<(i32, i32)> = Vec::new();
        for (&id, p) in &mut self.players {
            if p.effect(levitas_registry::mob_effect::LEVITATION).is_some() {
                let (from, since) = *p.ways.levitating.get_or_insert((p.pos, now));
                floats.push((id, from, now - since));
            } else {
                p.ways.levitating = None;
            }
            match p.riding {
                Some(mount) => rides.push((id, mount)),
                None => p.ways.lava_ride = None,
            }
        }
        for (id, from, ticks) in floats {
            self.happened(id, "minecraft:levitation", |w| {
                let to = w.players[&id].pos;
                vec![
                    ("distance", Part::Moved { from, to }),
                    ("duration", Part::Number(ticks as f64)),
                ]
            });
        }
        for (id, mount) in rides {
            let at = self.mobs.get(&mount).map(|m| m.pos);
            let on_lava = at.is_some_and(|at| self.in_or_on_lava(at));
            let Some(p) = self.players.get_mut(&id) else {
                continue;
            };
            if !on_lava {
                p.ways.lava_ride = None;
                continue;
            }
            let (to, from) = (p.pos, *p.ways.lava_ride.get_or_insert(p.pos));
            self.happened(id, "minecraft:ride_entity_in_lava", |_| {
                vec![
                    ("start_position", Part::Spot(from)),
                    ("distance", Part::Moved { from, to }),
                ]
            });
        }
    }

    fn in_or_on_lava(&self, at: [f64; 3]) -> bool {
        [0.0, -0.5].iter().any(|dy| {
            self.loaded_block(block_of([at[0], at[1] + dy, at[2]]))
                .and_then(fluid_at)
                .is_some_and(|f| f.fluid == Fluid::Lava)
        })
    }

    /// A player came out of a portal or was taken from `from` to this dimension; `left`
    /// is where they were there.
    pub(super) fn nether_travelled(&mut self, id: i32, from: super::dimension::Dimension) {
        use super::dimension::Dimension;
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        if (from, self.dimension) != (Dimension::Nether, Dimension::Overworld) {
            return;
        }
        let Some(from) = super::saved_entities::triple_of(&p.saved_extra, ENTERED) else {
            return;
        };
        p.saved_extra.remove(ENTERED);
        let to = p.pos;
        self.happened(id, "minecraft:nether_travel", |_| {
            vec![
                ("start_position", Part::Spot(from)),
                ("distance", Part::Moved { from, to }),
            ]
        });
    }
}

/// A player leaves `from` at `at` for `to`: into the Nether from the overworld, the place
/// is remembered.
pub(super) fn leaves(
    p: &mut Player,
    from: super::dimension::Dimension,
    to: super::dimension::Dimension,
    at: [f64; 3],
) {
    use super::dimension::Dimension;
    p.ways = Ways::default();
    if (from, to) == (Dimension::Overworld, Dimension::Nether) {
        let at: Vec<Tag> = super::saved_entities::doubles(at);
        p.saved_extra.insert(ENTERED, at);
    }
}
