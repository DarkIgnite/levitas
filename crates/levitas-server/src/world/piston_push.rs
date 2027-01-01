//! Entities that moving blocks run into, following the Minecraft Wiki (Piston, Slime
//! Block, Honey Block).
//!
//! A block on its way pushes every entity in front of it as far as the block goes, unless
//! something solid stops the entity: it is then left inside the block. Slime blocks fling
//! entities away at a block a tick, and honey blocks carry along what stands on them.
//! Moving blocks also hold up what stands on them, see [`World::moving_shapes`].
//!
//! Players are not moved here. Their clients run the same animation and move themselves,
//! and the server takes the position they report, so the two never fight over it.

use super::*;
use crate::blocks::piston::{is_honey, is_slime};
use crate::blocks::{offset, Dir};

/// How far a block moves in a tick.
const STEP: f64 = 0.5;
/// Entities end up this far clear of the block that pushed them.
const GAP: f64 = 0.01;
/// How fast slime blocks fling entities, in blocks per tick (the wiki: 20 blocks/s).
const FLING: f64 = 1.0;

/// The collision boxes of a moving block, and where its corner is now.
pub(super) type MovingShape = (&'static [[f32; 6]], [f64; 3]);

/// A box in the world: its lowest and highest corner.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    lo: [f64; 3],
    hi: [f64; 3],
}

impl Bounds {
    /// The box of an entity standing at `pos`.
    fn standing(pos: [f64; 3], half: f64, height: f64) -> Bounds {
        Bounds {
            lo: [pos[0] - half, pos[1], pos[2] - half],
            hi: [pos[0] + half, pos[1] + height, pos[2] + half],
        }
    }

    fn overlaps_beside(&self, other: &Bounds, axis: usize) -> bool {
        (0..3)
            .filter(|&i| i != axis)
            .all(|i| self.lo[i] < other.hi[i] - 1e-7 && self.hi[i] > other.lo[i] + 1e-7)
    }
}

/// One solid part of a moving block at the start of its step.
struct Pusher {
    bounds: Bounds,
    axis: usize,
    sign: f64,
    slime: bool,
    honey: bool,
}

/// What a step does to an entity.
#[derive(Clone, Copy)]
struct Shove {
    by: [f64; 3],
    /// The speed a slime block gives it, by axis.
    fling: Option<(usize, f64)>,
}

fn axis_of(way: Dir) -> (usize, f64) {
    let step = way.step();
    let axis = step.iter().position(|&s| s != 0).unwrap_or(1);
    (axis, f64::from(step[axis]))
}

/// The pushers of this step, by the cells they pass through.
struct Step {
    pushers: Vec<Pusher>,
    cells: HashMap<BlockPos, Vec<usize>>,
    around: Bounds,
}

impl Step {
    fn new(w: &World) -> Step {
        let mut step = Step {
            pushers: Vec::new(),
            cells: HashMap::default(),
            around: Bounds {
                lo: [f64::MAX; 3],
                hi: [f64::MIN; 3],
            },
        };
        for m in w.pistons.movers.values().filter(|m| !m.stands()) {
            let way = m.way();
            let (axis, sign) = axis_of(way);
            let mut origin = [m.pos.x, m.pos.y, m.pos.z].map(f64::from);
            origin[axis] -= sign * (1.0 - f64::from(m.steps) * STEP);
            let first = step.pushers.len();
            for b in levitas_registry::collision_boxes(m.state) {
                step.pushers.push(Pusher {
                    bounds: Bounds {
                        lo: [0, 1, 2].map(|i| origin[i] + f64::from(b[i])),
                        hi: [0, 1, 2].map(|i| origin[i] + f64::from(b[i + 3])),
                    },
                    axis,
                    sign,
                    slime: is_slime(m.state) && m.extending,
                    honey: is_honey(m.state) && axis != 1,
                });
            }
            let from = offset(m.pos, way.opposite());
            // Things standing on it are in the cells above.
            for cell in [m.pos, from, offset(m.pos, Dir::Up), offset(from, Dir::Up)] {
                step.cells
                    .entry(cell)
                    .or_default()
                    .extend(first..step.pushers.len());
                let c = [cell.x, cell.y, cell.z].map(f64::from);
                for i in 0..3 {
                    step.around.lo[i] = step.around.lo[i].min(c[i]);
                    step.around.hi[i] = step.around.hi[i].max(c[i] + 1.0);
                }
            }
        }
        step
    }

    /// What the step does to an entity of this size, if anything.
    fn shove(&self, pos: [f64; 3], half: f64, height: f64) -> Option<Shove> {
        let body = Bounds::standing(pos, half, height);
        if (0..3).any(|i| body.lo[i] > self.around.hi[i] || body.hi[i] < self.around.lo[i]) {
            return None;
        }
        let mut shove = Shove {
            by: [0.0; 3],
            fling: None,
        };
        let mut touched = false;
        let cell = |v: f64| v.floor() as i32;
        for x in cell(body.lo[0] - GAP)..=cell(body.hi[0] + GAP) {
            for y in cell(body.lo[1] - GAP)..=cell(body.hi[1] + GAP) {
                for z in cell(body.lo[2] - GAP)..=cell(body.hi[2] + GAP) {
                    let Some(here) = self.cells.get(&BlockPos::new(x, y, z)) else {
                        continue;
                    };
                    for &i in here {
                        touched |= self.pushers[i].act(&body, &mut shove);
                    }
                }
            }
        }
        touched.then_some(shove)
    }
}

impl Pusher {
    /// Adds what this part does to `body`. Returns whether it does anything.
    fn act(&self, body: &Bounds, shove: &mut Shove) -> bool {
        let (axis, sign) = (self.axis, self.sign);
        let b = &self.bounds;
        if body.overlaps_beside(b, axis) {
            // How far the entity's back is behind where the block's front gets to.
            let reach = if sign > 0.0 {
                b.hi[axis] + STEP - body.lo[axis]
            } else {
                body.hi[axis] - (b.lo[axis] - STEP)
            };
            // Entities already behind the block are left alone.
            let ahead = if sign > 0.0 {
                body.hi[axis] > b.lo[axis]
            } else {
                body.lo[axis] < b.hi[axis]
            };
            if reach > 0.0 && ahead {
                let by = reach.min(STEP) + GAP;
                if by > shove.by[axis] * sign {
                    shove.by[axis] = by * sign;
                }
                if self.slime {
                    shove.fling = Some((axis, sign * FLING));
                }
                return true;
            }
        }
        // Honey carries what stands on it.
        let on_top = (body.lo[1] - b.hi[1]).abs() < 0.05 && body.overlaps_beside(b, 1);
        if self.honey && on_top && shove.by[axis] == 0.0 {
            shove.by[axis] = STEP * sign;
            return true;
        }
        false
    }
}

impl World {
    /// Where an entity ends up when shoved: as far as the blocks that are not moving
    /// allow.
    fn shoved(&self, pos: [f64; 3], half: f64, height: f64, shove: &Shove) -> [f64; 3] {
        let mut to = pos;
        for axis in 0..3 {
            to[axis] += self.clip_move_still(to, half, height, axis, shove.by[axis]);
        }
        to
    }

    /// The collision boxes of blocks a piston is moving into or out of a cell, each with
    /// where its corner is now.
    pub(super) fn moving_shapes(&self, cell: BlockPos) -> [Option<MovingShape>; 2] {
        if self.pistons.movers.is_empty() {
            return [None, None];
        }
        [self.pistons.arriving(cell), self.pistons.leaving(cell)].map(|mover| {
            let m = mover?;
            let mut origin = [m.pos.x, m.pos.y, m.pos.z].map(f64::from);
            if !m.stands() {
                let (axis, sign) = axis_of(m.way());
                origin[axis] -= sign * (1.0 - f64::from(m.steps) * STEP);
            }
            Some((levitas_registry::collision_boxes(m.state), origin))
        })
    }

    /// The upward speed of a mob stopped at `pos` while moving at `speed`: slime blocks
    /// throw back what falls on them, except for the light and flying ones the wiki lists
    /// (Slime Block, "Bouncing").
    pub(super) fn bounce(&self, kind: mobs::MobKind, pos: [f64; 3], speed: f64) -> f64 {
        use mobs::MobKind::{Bat, Bee, Chicken, Ghast, Parrot, Phantom, Vex};
        // Gravity alone, on a mob standing still, is no fall.
        if speed > -0.1 || matches!(kind, Bat | Bee | Chicken | Ghast | Parrot | Phantom | Vex) {
            return 0.0;
        }
        let below = [pos[0], pos[1] - 0.1, pos[2]].map(|v| v.floor() as i32);
        let ground = self.loaded_block(BlockPos::new(below[0], below[1], below[2]));
        if ground.is_some_and(is_slime) {
            -speed
        } else {
            0.0
        }
    }

    /// Shows where a pushed entity went and how fast it goes, for the kinds that are
    /// otherwise only corrected now and then.
    pub(super) fn show_shoved(&mut self, id: i32, pos: [f64; 3], vel: [f64; 3]) {
        self.broadcast(
            Writer::packet(clientbound::ENTITY_POSITION_SYNC)
                .varint(id)
                .varint(0) // a linear path
                .f64(pos[0])
                .f64(pos[1])
                .f64(pos[2])
                .f32(0.0)
                .f32(0.0)
                .bool(false),
            None,
        );
        self.broadcast(
            Writer::packet(clientbound::SET_ENTITY_MOTION)
                .varint(id)
                .lp_vec3(vel),
            None,
        );
    }
}

/// How much of a fall is felt on landing on `ground`: none on slime, which bounces what
/// does not sneak, and a fifth on honey.
pub fn fall_felt(ground: u16, sneaking: bool) -> f64 {
    if is_slime(ground) && !sneaking {
        0.0
    } else if is_honey(ground) {
        0.2
    } else {
        1.0
    }
}

/// The new speed of an entity a step shoved.
fn flung(mut vel: [f64; 3], shove: &Shove) -> [f64; 3] {
    if let Some((axis, speed)) = shove.fling {
        vel[axis] = speed;
    } else if shove.by[1] > 0.0 {
        vel[1] = vel[1].max(0.0);
    }
    vel
}

/// Moves on the entities in the way of the blocks that pistons are moving.
pub fn push_entities(w: &mut World) {
    let step = Step::new(w);
    if step.pushers.is_empty() {
        return;
    }

    let mobs: Vec<(i32, Shove)> = w
        .mobs
        .iter()
        // Riders go where their mount goes, and the dragon minds nothing.
        .filter(|(_, m)| m.vehicle.is_none())
        .filter_map(|(&id, m)| {
            let (width, height) = m.size();
            Some((id, step.shove(m.pos, width / 2.0, height)?))
        })
        .collect();
    for (id, shove) in mobs {
        let (pos, (width, height)) = (w.mobs[&id].pos, w.mobs[&id].size());
        let to = w.shoved(pos, width / 2.0, height, &shove);
        let m = w.mobs.get_mut(&id).expect("listed");
        m.pos = to;
        m.vel = flung(m.vel, &shove);
        match shove.fling {
            Some((0, speed)) => m.knockback[0] = speed,
            Some((2, speed)) => m.knockback[1] = speed,
            _ => {}
        }
        if shove.by[1] != 0.0 {
            m.fall_distance = 0.0;
        }
    }

    // The other kinds: their half width, height and where their position is kept.
    macro_rules! push {
        ($store:ident, $half:expr, $height:expr, $shown:expr, $get:expr, $set:expr) => {
            let hit: Vec<(i32, Shove)> = w
                .$store
                .iter()
                .filter_map(|(&id, e)| {
                    let (pos, _) = $get(e)?;
                    Some((id, step.shove(pos, $half, $height)?))
                })
                .collect();
            for (id, shove) in hit {
                let (pos, vel) = $get(&w.$store[&id]).expect("checked");
                let to = w.shoved(pos, $half, $height, &shove);
                let vel = flung(vel, &shove);
                $set(w.$store.get_mut(&id).expect("listed"), to, vel);
                if $shown {
                    w.show_shoved(id, to, vel);
                }
            }
        };
    }
    push!(
        items,
        0.125,
        0.25,
        true,
        |e: &items::ItemEntity| Some((e.pos(), e.velocity())),
        |e: &mut items::ItemEntity, to, vel| e.shove(to, vel)
    );
    push!(
        tnt,
        0.49,
        0.98,
        true,
        |e: &tnt::PrimedTnt| Some((e.pos(), e.velocity())),
        |e: &mut tnt::PrimedTnt, to, vel| e.shove(to, vel)
    );
    push!(
        orbs,
        0.25,
        0.5,
        true,
        |e: &experience::XpOrb| Some((e.pos(), e.velocity())),
        |e: &mut experience::XpOrb, to, vel| e.shove(to, vel)
    );
    push!(
        falling_blocks,
        0.49,
        0.98,
        true,
        |e: &falling::FallingBlock| Some((e.pos, e.vel)),
        |e: &mut falling::FallingBlock, to, vel| {
            e.pos = to;
            e.vel = vel;
        }
    );
    push!(
        arrows,
        0.25,
        0.5,
        true,
        |e: &arrows::Arrow| Some((e.pos, e.vel)),
        |e: &mut arrows::Arrow, to, vel| {
            e.pos = to;
            e.vel = vel;
        }
    );
    // A boat with a player at the oars is moved by that player's client.
    push!(
        boats,
        0.6875,
        0.5625,
        false,
        |e: &boats::Boat| e.rider.is_none().then_some((e.pos, e.vel)),
        |e: &mut boats::Boat, to, vel| {
            e.pos = to;
            e.vel = vel;
        }
    );
    push!(
        carts,
        0.49,
        0.7,
        false,
        |e: &minecarts::Cart| Some((e.pos, e.vel)),
        |e: &mut minecarts::Cart, to, vel| {
            e.pos = to;
            e.vel = vel;
        }
    );
    push!(
        armor_stands,
        0.25,
        1.975,
        true,
        |e: &armor_stands::ArmorStand| Some((e.pos, [0.0; 3])),
        |e: &mut armor_stands::ArmorStand, to, _| e.pos = to
    );
    push!(
        crystals,
        1.0,
        2.0,
        true,
        |e: &crystals::Crystal| Some((e.pos, [0.0; 3])),
        |e: &mut crystals::Crystal, to, _| e.pos = to
    );
}
