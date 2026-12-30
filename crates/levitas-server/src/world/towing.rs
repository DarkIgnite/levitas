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

use super::boats::{Boat, BOAT_HEIGHT, BOAT_WIDTH, FLOAT_DEPTH};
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
/// How fast it comes up from under water.
const RISE: f64 = 0.1;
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
        if pull < AT_REST {
            return true;
        }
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
            let here = (boat.pos[1] + 0.05).floor();
            let dy = if water(self.loaded_state(feet(here))) {
                if water(self.loaded_state(feet(here + 1.0))) {
                    RISE
                } else {
                    here + 1.0 - FLOAT_DEPTH - boat.pos[1]
                }
            } else if afloat {
                -FLOAT_DEPTH
            } else {
                boat.vel[1] - GRAVITY
            };
            // As one body: it stays level on the shore until all of it is over water.
            let moved = self.clip_move(boat.pos, half, BOAT_HEIGHT, 1, dy);
            boat.pos[1] += moved;
            let falls = !afloat && moved == dy;
            boat.vel[1] = if falls { dy.min(0.0) } else { 0.0 };
            boat.falls_at(-boat.vel[1]);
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

#[cfg(test)]
mod tests {
    use super::super::leads::Leash;
    use super::*;
    use crate::connection::Profile;

    fn world_with_player() -> (World, i32) {
        let dir = std::env::temp_dir().join(format!(
            "levitas-towing-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        // A run long ago may have had the same process ID.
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
        let (out, frames) = mpsc::channel(100_000);
        std::mem::forget(frames);
        let alice = next_entity_id();
        let profile = Profile {
            name: "Alice".to_owned(),
            uuid: 11,
            properties: Vec::new(),
        };
        w.players
            .insert(alice, Player::new(profile, out, [0.5, -60.0, 0.5]));
        (w, alice)
    }

    fn boat(w: &mut World, at: [f64; 3]) -> i32 {
        let id = next_entity_id();
        let boat = Boat::new("minecraft:oak_boat", at, 0.0, &mut w.rng);
        w.boats.insert(id, boat);
        id
    }

    /// Puts a lead in Alice's hand and uses it on the boat.
    fn lead(w: &mut World, alice: i32, boat: i32) {
        hold(w, alice, "minecraft:lead", 1);
        assert!(w.use_lead_on_boat(alice, boat, 0));
    }

    fn hold(w: &mut World, id: i32, item: &str, count: i32) -> usize {
        let p = w.players.get_mut(&id).unwrap();
        let slot = p.hand_slot(0);
        p.inventory.slots[slot] = Stack::new(ItemInfo::id_of(item).unwrap(), count);
        slot
    }

    fn turn(w: &mut World) {
        w.tick += 1;
        w.tick_mobs();
        w.tick_leads();
        w.tick_boats();
    }

    fn leads_on_ground(w: &World) -> i32 {
        let lead = ItemInfo::id_of("minecraft:lead").unwrap();
        let of = w.items.values().filter(|i| i.stack().item == lead);
        of.map(|i| i.stack().count).sum()
    }

    #[test]
    fn a_boat_on_a_lead_follows_the_player_over_land_and_water() {
        let (mut w, alice) = world_with_player();
        for x in 5..=14 {
            for z in 0..=2 {
                w.set_block(BlockPos::new(x, -61, z), levitas_registry::block::WATER);
            }
        }
        let id = boat(&mut w, [2.5, -60.0, 1.5]);
        // Within the lead it stays where it is.
        lead(&mut w, alice, id);
        for _ in 0..10 {
            turn(&mut w);
        }
        assert_eq!(w.boats[&id].pos, [2.5, -60.0, 1.5]);
        // At a sprint across the pool and off again: the boat keeps up.
        let mut x = 2.5;
        let mut floated = false;
        while x < 28.0 {
            x += 0.28;
            w.players.get_mut(&alice).unwrap().pos = [x, -60.0, 1.5];
            turn(&mut w);
            floated |= (w.boats[&id].pos[1] - (-60.0 - 0.15)).abs() < 1e-9;
            assert!(w.boats[&id].leash.is_some(), "held at {x}");
        }
        assert!(floated, "through the water");
        for _ in 0..60 {
            turn(&mut w);
        }
        let b = &w.boats[&id];
        assert!(b.pos[0] > 20.0, "{:?}", b.pos);
        assert_eq!(b.pos[1], -60.0, "back on land");
        assert!((b.yaw() + 90.0).abs() < 5.0, "bow towards the player");
        let rest = b.pos;
        for _ in 0..20 {
            turn(&mut w);
        }
        assert_eq!(w.boats[&id].pos, rest, "it comes to rest");
    }

    #[test]
    fn a_boat_too_far_away_snaps_its_lead_and_one_ridden_is_not_pulled() {
        let (mut w, alice) = world_with_player();
        let id = boat(&mut w, [4.5, -60.0, 0.5]);
        lead(&mut w, alice, id);
        let bob = next_entity_id();
        let (out, frames) = mpsc::channel(100_000);
        std::mem::forget(frames);
        let profile = Profile {
            name: "Bob".to_owned(),
            uuid: 12,
            properties: Vec::new(),
        };
        w.players
            .insert(bob, Player::new(profile, out, [4.5, -60.0, 1.5]));
        assert!(w.board_boat(bob, id));
        w.players.get_mut(&alice).unwrap().pos = [-5.5, -60.0, 0.5];
        for _ in 0..20 {
            turn(&mut w);
        }
        assert_eq!(w.boats[&id].pos, [4.5, -60.0, 0.5], "its rider steers");
        assert!(w.boats[&id].leash.is_some());
        w.get_off(bob);
        for _ in 0..20 {
            turn(&mut w);
        }
        assert!(w.boats[&id].pos[0] < 4.0, "pulled once no one rides it");
        w.players.get_mut(&alice).unwrap().pos = [-20.5, -60.0, 0.5];
        turn(&mut w);
        assert!(w.boats[&id].leash.is_none());
        assert_eq!(leads_on_ground(&w), 1);
    }

    #[test]
    fn a_boat_is_tied_to_a_fence_cut_and_saved_with_its_lead() {
        let (mut w, alice) = world_with_player();
        let post = BlockPos::new(2, -60, 2);
        let fence = BlockInfo::by_name("minecraft:oak_fence")
            .unwrap()
            .default_state;
        w.set_block(post, fence);
        let id = boat(&mut w, [4.5, -60.0, 0.5]);
        lead(&mut w, alice, id);
        assert!(w.players[&alice].inventory.slots[w.players[&alice].hand_slot(0)].is_empty());
        assert!(w.use_fence(alice, post, fence));
        assert!(matches!(w.boats[&id].leash, Some(Leash::Knot { pos, .. }) if pos == post));
        // A viewer is told of the lead, and it is saved as a mob's is.
        assert_eq!(
            super::super::boats::spawn_packets(id, &w.boats[&id]).len(),
            2
        );
        let nbt = w.boats[&id].to_nbt();
        assert_eq!(nbt.int_array("leash"), Some(&[2, -60, 2][..]));
        // Saved and loaded, it is on the knot again.
        let (chunk, nbt) = w.take_saved(id).unwrap();
        assert!(w.load_boat(&nbt, chunk));
        let id = *w.boats.keys().next().unwrap();
        turn(&mut w);
        assert!(matches!(w.boats[&id].leash, Some(Leash::Knot { pos, .. }) if pos == post));
        assert_eq!(leads_on_ground(&w), 0);
        // Shears cut it loose.
        hold(&mut w, alice, "minecraft:shears", 1);
        assert!(w.use_lead_on_boat(alice, id, 0));
        assert!(w.boats[&id].leash.is_none());
        assert_eq!(leads_on_ground(&w), 1);
        // With nothing of leads in hand, the boat is boarded as ever.
        hold(&mut w, alice, "minecraft:dirt", 1);
        assert!(!w.use_lead_on_boat(alice, id, 0));
    }

    #[test]
    fn a_boat_broken_drops_its_lead_and_those_tied_to_it() {
        let (mut w, alice) = world_with_player();
        let a = boat(&mut w, [3.5, -60.0, 0.5]);
        let b = boat(&mut w, [0.5, -60.0, 3.5]);
        lead(&mut w, alice, a);
        w.players.get_mut(&alice).unwrap().sneaking = true;
        assert!(w.use_lead_on_boat(alice, b, 0), "tied to the other boat");
        w.players.get_mut(&alice).unwrap().sneaking = false;
        assert!(matches!(w.boats[&a].leash, Some(Leash::Mob { id, .. }) if id == b));
        lead(&mut w, alice, b);
        turn(&mut w);
        hold(&mut w, alice, "minecraft:diamond_axe", 1);
        while w.boats.contains_key(&b) {
            w.hit_boat(alice, b);
        }
        assert!(w.boats[&a].leash.is_none());
        assert_eq!(leads_on_ground(&w), 2);
    }

    #[test]
    fn a_happy_ghast_lifts_a_boat_and_a_horse_in_line_with_it() {
        let (mut w, _) = world_with_player();
        let ghast = next_entity_id();
        let mut g = Mob::new(MobKind::HappyGhast, [0.5, -54.0, 0.5], &mut w.rng);
        g.yaw = 90.0;
        let uuid = g.uuid;
        w.mobs.insert(ghast, g);
        let id = boat(&mut w, [0.5, -60.0, 0.5]);
        let horse = next_entity_id();
        let mut h = Mob::new(MobKind::Horse, [2.5, -60.0, 0.5], &mut w.rng);
        h.age = 0;
        assert!(hangs_from_four(&h));
        h.leash = Some(Leash::Mob { id: ghast, uuid });
        w.mobs.insert(horse, h);
        w.boats.get_mut(&id).unwrap().leash = Some(Leash::Mob { id: ghast, uuid });
        w.track_leash(id);
        w.track_leash(horse);
        // Up it goes, twenty blocks; what hangs from it comes along.
        for i in 0..400 {
            let up = f64::from(i.min(200)) * 0.1;
            let g = w.mobs.get_mut(&ghast).unwrap();
            g.pos = [0.5, -54.0 + up, 0.5];
            g.yaw = 90.0;
            turn(&mut w);
        }
        let b = &w.boats[&id];
        assert!(b.leash.is_some());
        assert!(
            (-42.5..-39.0).contains(&b.pos[1]),
            "hangs below it: {:?}",
            b.pos
        );
        let off = |yaw: f32| (yaw - w.mobs[&ghast].yaw + 180.0).rem_euclid(360.0) - 180.0;
        assert!(off(b.yaw()).abs() < 1.0, "lined up: {}", off(b.yaw()));
        let before = b.pos;
        let h = &w.mobs[&horse];
        assert!(h.leash.is_some());
        assert!(h.pos[1] > -44.0, "{:?}", h.pos);
        assert!(off(h.yaw).abs() < 1.0, "lined up: {}", off(h.yaw));
        let health = h.health;
        for _ in 0..20 {
            w.mobs.get_mut(&ghast).unwrap().pos = [0.5, -34.0, 0.5];
            turn(&mut w);
        }
        let now = w.boats[&id].pos;
        assert!((now[1] - before[1]).abs() < 0.05, "it does not bounce");
        assert_eq!(w.mobs[&horse].health, health);
    }

    #[test]
    fn a_happy_ghast_carries_a_boat_and_a_horse_across_country() {
        let (mut w, _) = world_with_player();
        let ghast = next_entity_id();
        let g = Mob::new(MobKind::HappyGhast, [-20.5, -54.0, 0.5], &mut w.rng);
        let uuid = g.uuid;
        w.mobs.insert(ghast, g);
        let id = boat(&mut w, [-20.5, -60.0, 0.5]);
        let pig = next_entity_id();
        let mut p = Mob::new(MobKind::Pig, [-20.5, -60.0, 0.5], &mut w.rng);
        p.vehicle = Some(id);
        w.mobs.insert(pig, p);
        w.boats.get_mut(&id).unwrap().mobs.push(pig);
        let horse = next_entity_id();
        let mut h = Mob::new(MobKind::Horse, [-18.5, -60.0, 0.5], &mut w.rng);
        h.age = 0;
        h.leash = Some(Leash::Mob { id: ghast, uuid });
        w.mobs.insert(horse, h);
        w.boats.get_mut(&id).unwrap().leash = Some(Leash::Mob { id: ghast, uuid });
        w.track_leash(id);
        w.track_leash(horse);
        // Up ten blocks, then away at five blocks a second for fifty blocks.
        for i in 0..300 {
            let (up, on) = (
                f64::from(i.min(100)) * 0.1,
                f64::from((i - 100).max(0)) * 0.25,
            );
            let g = w.mobs.get_mut(&ghast).unwrap();
            g.pos = [-20.5 + on, -54.0 + up, 0.5];
            g.yaw = -90.0;
            turn(&mut w);
            assert!(w.boats[&id].leash.is_some(), "the boat's lead at {i}");
            assert!(w.mobs[&horse].leash.is_some(), "the horse's lead at {i}");
        }
        assert!(w.boats[&id].pos[0] > 20.0, "{:?}", w.boats[&id].pos);
        assert!(w.boats[&id].pos[1] > -55.0, "{:?}", w.boats[&id].pos);
        assert!(w.mobs[&horse].pos[0] > 20.0, "{:?}", w.mobs[&horse].pos);
        assert!(w.mobs[&horse].pos[1] > -55.0, "{:?}", w.mobs[&horse].pos);
        assert_eq!(w.boats[&id].mobs, vec![pig]);
        assert!((w.mobs[&pig].pos[0] - w.boats[&id].pos[0]).abs() < 1.0);
    }

    #[test]
    fn turning_goes_the_short_way() {
        assert_eq!(turned(175.0, -175.0), -175.0);
        assert_eq!(turned(0.0, 90.0), 10.0);
        assert_eq!(turned(-170.0, 100.0), 180.0_f32.rem_euclid(360.0) - 360.0);
    }
}
