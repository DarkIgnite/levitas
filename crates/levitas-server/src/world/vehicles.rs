//! Mobs in boats and minecarts, following the Minecraft Wiki (Riding; Boat, "Mobs" and
//! "Passengers"; Minecart, "Mobs"; Lead).
//!
//! - A boat picks up mobs that touch its sides, if they are narrower than it and neither
//!   aquatic nor ambient (some others never get in; see `rides_boats`). A baby that grows
//!   too big for its boat gets out, hoglins aside. A minecart takes nearly any mob it
//!   runs into, and those that walk into one on rails.
//! - A mob cannot get out by itself. Putting a lead on it takes it out (`leads.rs`), and
//!   so does a powered activator rail; it is put down beside the vehicle, and is not
//!   picked up again for three seconds (vanilla waits a while too; the wiki gives no
//!   figure).
//! - Those aboard are saved inside the vehicle, as vanilla's `Passengers`, and sit in it
//!   again once it is loaded.

use levitas_nbt::{Compound, Tag};

use super::boats::{Boat, BOAT_HEIGHT, BOAT_WIDTH};
use super::minecarts::Cart;
use super::mobs::{Mob, MobKind};
use super::*;

/// Where the module keeps who got out lately in `World::kin_state`.
const STATE_KEY: &str = "vehicles";
/// Ticks before a mob taken out of a vehicle gets in one again.
const STAYS_OUT: u64 = 60;
/// How far from a vehicle's side a mob is picked up.
const PICK_UP: f64 = 0.2;
/// A minecart's size.
const CART_WIDTH: f64 = 0.98;
const CART_HEIGHT: f64 = 0.7;

/// What a mob may get in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Craft {
    Boat,
    /// A minecart, which picks up what it runs into only while `moving`.
    Cart {
        moving: bool,
    },
}

/// The mobs that got out lately, with the tick they may get in again.
type Out = HashMap<i32, u64>;

/// Whether a mob gets in boats (Boat, "Mobs").
pub(super) fn rides_boats(mob: &Mob) -> bool {
    use MobKind::*;
    mob.size().0 < BOAT_WIDTH
        && !matches!(
            mob.kind,
            Bat | Cod
                | Creaking
                | Dolphin
                | ElderGuardian
                | GlowSquid
                | IronGolem
                | Nautilus
                | Pufferfish
                | Salmon
                | Squid
                | SulfurCube
                | Tadpole
                | TropicalFish
                | Warden
                | Wither
                | ZombieNautilus
        )
}

/// Whether a mob gets in minecarts (Minecart, "Mobs").
fn rides_carts(mob: &Mob) -> bool {
    use MobKind::*;
    !matches!(mob.kind, Bat | IronGolem | Warden | Wither)
}

/// The mobs in the vehicle `id`.
fn aboard(w: &World, id: i32) -> Vec<i32> {
    if let Some(boat) = w.boats.get(&id) {
        return boat.mobs.clone();
    }
    w.carts.get(&id).and_then(|c| c.mob).into_iter().collect()
}

/// The vehicle that saves this mob inside it.
fn carrier(w: &World, mob: &Mob) -> Option<i32> {
    let v = mob.vehicle?;
    let listed = |id: &i32| w.mobs.get(id).is_some_and(|m| m.uuid == mob.uuid);
    let sits = match w.boats.get(&v) {
        Some(boat) => boat.mobs.iter().any(listed),
        None => w.carts.get(&v)?.mob.as_ref().is_some_and(listed),
    };
    sits.then_some(v)
}

/// Whether the mob is saved with the boat or minecart it sits in, not on its own.
pub(super) fn carried(w: &World, mob: &Mob) -> bool {
    carrier(w, mob).is_some()
}

/// The chunk the mob's boat or minecart is in, if it sits in one.
pub(super) fn chunk_of(w: &World, mob: &Mob) -> Option<(i32, i32)> {
    let v = carrier(w, mob)?;
    let boat = w.boats.get(&v).map(Boat::chunk);
    boat.or_else(|| w.carts.get(&v).map(Cart::chunk))
}

/// For a viewer just shown the mob: everyone in the boat or minecart it sits in.
pub(super) fn seated_packet(w: &World, mob: &Mob) -> Option<Writer> {
    let v = mob.vehicle?;
    match w.boats.get(&v) {
        Some(boat) => Some(super::boats::passengers(v, boat)),
        None => {
            let cart = w.carts.get(&v)?;
            Some(super::minecarts::passengers(v, cart.rider.or(cart.mob)))
        }
    }
}

/// Adds those aboard to a vehicle's saved form.
fn with_passengers(w: &World, mut nbt: Compound, mobs: &[i32]) -> Compound {
    let saved: Vec<Tag> = mobs
        .iter()
        .filter_map(|m| w.mobs.get(m))
        .filter(|m| m.alive())
        .map(|m| Tag::Compound(super::jockeys::to_nbt(w, m)))
        .collect();
    if !saved.is_empty() {
        nbt.insert("Passengers", saved);
    }
    nbt
}

/// A boat as saved, those aboard inside it.
pub(super) fn boat_nbt(w: &World, boat: &Boat) -> Compound {
    with_passengers(w, boat.to_nbt(), &boat.mobs)
}

/// A minecart as saved, its rider inside it.
pub(super) fn cart_nbt(w: &World, cart: &Cart) -> Compound {
    with_passengers(w, cart.to_nbt(), cart.mob.as_slice())
}

impl World {
    /// A mob touching a vehicle at `at` that gets in it.
    pub(super) fn mob_boarding(&self, at: [f64; 3], craft: Craft) -> Option<i32> {
        let (width, height) = match craft {
            Craft::Boat => (BOAT_WIDTH, BOAT_HEIGHT),
            Craft::Cart { .. } => (CART_WIDTH, CART_HEIGHT),
        };
        let out = self
            .kin_state
            .get(STATE_KEY)
            .and_then(|s| s.downcast_ref::<Out>());
        self.mobs.iter().find_map(|(&id, m)| {
            let (w, h) = m.size();
            let reach = (width + w) / 2.0 + PICK_UP;
            let near = (m.pos[0] - at[0]).abs() < reach
                && (m.pos[2] - at[2]).abs() < reach
                && m.pos[1] < at[1] + height
                && m.pos[1] + h > at[1];
            let boards = near
                && m.alive()
                && m.vehicle.is_none()
                && match craft {
                    Craft::Boat => rides_boats(m),
                    Craft::Cart { moving } => {
                        rides_carts(m) && (moving || (m.target.is_some() && m.on_ground_now()))
                    }
                }
                && m.villager.as_ref().is_none_or(|v| v.customer.is_none())
                && out
                    .and_then(|o| o.get(&id))
                    .is_none_or(|&until| self.tick >= until)
                && !self.ridden_by_player(id);
            boards.then_some(id)
        })
    }

    /// Whether a player rides the mob or boat `id`.
    pub(super) fn ridden_by_player(&self, id: i32) -> bool {
        self.players.values().any(|p| p.riding == Some(id))
    }

    /// Someone in a boat who has grown too big for it.
    pub(super) fn outgrown(&self, mobs: &[i32]) -> Option<i32> {
        mobs.iter().copied().find(|m| {
            self.mobs.get(m).is_some_and(|m| {
                !matches!(m.kind, MobKind::Hoglin | MobKind::Zoglin) && !rides_boats(m)
            })
        })
    }

    /// Takes `mob` out of the boat or minecart it sits in, or off the mob it rides.
    pub(super) fn take_out_of_vehicle(&mut self, mob: i32) {
        let Some(v) = self.mobs.get(&mob).and_then(|m| m.vehicle) else {
            return;
        };
        if let Some(boat) = self.boats.get_mut(&v) {
            boat.mobs.retain(|&m| m != mob);
            let at = boat.pos;
            let packet = super::boats::passengers(v, boat);
            self.broadcast(packet, None);
            self.put_beside(mob, at, BOAT_WIDTH);
        } else if let Some(cart) = self.carts.get_mut(&v) {
            cart.mob = None;
            let at = cart.pos;
            self.broadcast(super::minecarts::passengers(v, None), None);
            self.put_beside(mob, at, CART_WIDTH);
        } else {
            // Its mount lets go of it on its own turn (`jockeys::tick`).
            let m = self.mobs.get_mut(&mob).expect("has a vehicle");
            m.vehicle = None;
            if let Some(j) = m.jockey.as_mut() {
                j.mount = None;
            }
        }
    }

    /// Puts `mob` down next to the vehicle of `width` at `at` it was in, and keeps it out
    /// for a while.
    pub(super) fn put_beside(&mut self, mob: i32, at: [f64; 3], width: f64) {
        let Some(m) = self.mobs.get(&mob) else {
            return;
        };
        let (w, h) = m.size();
        let off = (width + w) / 2.0 + 0.1;
        let yaw = f64::from(m.yaw).to_radians();
        // Where it faces first, then around; level with the vehicle, or a step up.
        let beside = [0.0, 1.0].into_iter().find_map(|up| {
            (0..8).map(f64::from).find_map(|i| {
                let turn = yaw + i * std::f64::consts::FRAC_PI_4;
                let (dx, dz) = (-turn.sin(), turn.cos());
                // Clear of the vehicle's square side, not just of a circle.
                let far = off / dx.abs().max(dz.abs());
                let spot = [at[0] + dx * far, at[1] + up, at[2] + dz * far];
                self.box_fits(w, h, spot).then_some(spot)
            })
        });
        let until = self.tick + STAYS_OUT;
        let m = self.mobs.get_mut(&mob).expect("checked above");
        m.vehicle = None;
        m.pos = beside.unwrap_or([at[0], at[1] + 0.6, at[2]]);
        m.fall_distance = 0.0;
        let now = self.tick;
        let out = self
            .kin_state
            .entry(STATE_KEY)
            .or_insert_with(|| Box::new(Out::new()));
        if let Some(out) = out.downcast_mut::<Out>() {
            out.retain(|_, &mut t| t > now);
            out.insert(mob, until);
        }
    }

    /// Those carried by the mob or vehicle `id`.
    pub(super) fn carried_by(&self, id: i32) -> Vec<i32> {
        match self.mobs.get(&id) {
            Some(m) => m
                .jockey
                .as_ref()
                .map(|j| j.passengers.clone())
                .unwrap_or_default(),
            None => aboard(self, id),
        }
    }

    /// The chunk the mob or boat `id` is in.
    pub(super) fn chunk_with(&self, id: i32) -> Option<(i32, i32)> {
        match self.mobs.get(&id) {
            Some(m) => Some(m.chunk()),
            None => self.boats.get(&id).map(Boat::chunk),
        }
    }

    /// Takes the mob or boat `id` out of the world, those it carries included, as its
    /// chunk unloading would. Returns its chunk and saved form.
    pub(super) fn take_saved(&mut self, id: i32) -> Option<((i32, i32), Compound)> {
        let chunk = self.chunk_with(id)?;
        let nbt = match self.boats.get(&id) {
            Some(boat) => boat_nbt(self, boat),
            None => super::jockeys::to_nbt(self, self.mobs.get(&id)?),
        };
        self.take_away(id);
        Some((chunk, nbt))
    }

    fn take_away(&mut self, id: i32) {
        for rider in self.carried_by(id) {
            self.take_away(rider);
        }
        self.forget_lead(id);
        if self.boats.contains_key(&id) {
            self.close_cart_viewers(id);
            self.boats.remove(&id);
            self.broadcast(items::remove_entity(id), None);
            return;
        }
        self.raider_unloaded(id);
        if let Some(mut mob) = self.mobs.remove(&id) {
            self.send_to_viewers(&mob, items::remove_entity(id));
            super::kin::removed(self, &mut mob);
        }
    }

    /// Brings back a mob from its saved form, with all that rides it. Returns its ID.
    pub(super) fn load_mob(&mut self, nbt: &Compound, chunk: (i32, i32)) -> Option<i32> {
        let mob = Mob::from_nbt(nbt, &mut self.rng)?;
        self.mob_chunks.insert(mob.chunk());
        let id = next_entity_id();
        self.mobs.insert(id, mob);
        super::anger::load(self, id, nbt);
        self.track_leash(id);
        self.rejoin_raid(id);
        super::jockeys::load_passengers(self, id, nbt, chunk);
        Some(id)
    }

    /// Brings back a boat with those aboard. Returns whether `nbt` was one.
    pub(super) fn load_boat(&mut self, nbt: &Compound, chunk: (i32, i32)) -> bool {
        let Some(mut boat) = Boat::from_nbt(nbt, &mut self.rng) else {
            return false;
        };
        let id = next_entity_id();
        boat.mobs = self.load_aboard(id, nbt, chunk);
        self.mob_chunks.insert(boat.chunk());
        for packet in super::boats::spawn_packets(id, &boat) {
            self.broadcast(packet, None);
        }
        self.boats.insert(id, boat);
        self.track_leash(id);
        true
    }

    /// Brings back a minecart with its rider. Returns whether `nbt` was one.
    pub(super) fn load_cart(&mut self, nbt: &Compound, chunk: (i32, i32)) -> bool {
        let Some(mut cart) = Cart::from_nbt(nbt, &mut self.rng) else {
            return false;
        };
        let id = next_entity_id();
        cart.mob = self.load_aboard(id, nbt, chunk).first().copied();
        self.mob_chunks.insert(cart.chunk());
        for packet in super::minecarts::spawn_packets(id, &cart) {
            self.broadcast(packet, None);
        }
        self.carts.insert(id, cart);
        true
    }

    /// Those saved in the vehicle that becomes `id`. What is not a mob Levitas knows is
    /// kept as an entity of its own.
    fn load_aboard(&mut self, id: i32, nbt: &Compound, chunk: (i32, i32)) -> Vec<i32> {
        let mut mobs = Vec::new();
        for entity in nbt.list("Passengers").unwrap_or_default() {
            let Some(entity) = entity.as_compound() else {
                continue;
            };
            if let Some(mob) = self.load_mob(entity, chunk) {
                if let Some(m) = self.mobs.get_mut(&mob) {
                    m.vehicle = Some(id);
                }
                mobs.push(mob);
            } else if entity.str("id").and_then(MobKind::from_name).is_none() {
                self.kept_entities
                    .entry(chunk)
                    .or_default()
                    .push(entity.clone());
            }
        }
        mobs
    }

    /// Brings back what [`World::take_saved`] took.
    pub(super) fn load_vehicle_or_mob(&mut self, nbt: &Compound, chunk: (i32, i32)) {
        if !self.load_boat(nbt, chunk) {
            self.load_mob(nbt, chunk);
        }
    }
}
