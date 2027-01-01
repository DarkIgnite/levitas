//! Mobs in boats and minecarts, following the Minecraft Wiki (Riding; Boat, "Mobs" and
//! "Passengers"; Minecart, "Mobs"; Lead).
//!
//! - A boat picks up mobs that touch its sides, if they are narrower than it and neither
//!   aquatic nor ambient (some others never get in; see `rides_boats`). A baby that grows
//!   too big for its boat gets out, hoglins aside. A minecart takes nearly any mob it
//!   runs into, and those that walk into one on rails.
//! - A mob cannot get out by itself. Putting a lead on it takes it out (`leads.rs`), and
//!   so does a powered activator rail. A minecart puts it down on one of the eight blocks
//!   around, in the wiki's order, where there is floor and room (as it does when it is
//!   broken); a boat beside itself, on land if it can. It is not picked up again for
//!   three seconds (vanilla waits a while too; the wiki gives no figure).
//! - Mobs in boats and minecarts do not despawn, but for endermites in minecarts.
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
pub(super) type Out = HashMap<i32, u64>;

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

/// Whether a mob does not despawn because of the boat or minecart it is in (an endermite
/// in a minecart still does).
pub(super) fn kept_aboard(w: &World, mob: &Mob) -> bool {
    mob.vehicle.is_some_and(|v| {
        w.boats.contains_key(&v) || (w.carts.contains_key(&v) && mob.kind != MobKind::Endermite)
    })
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
        self.mobs.touching(at).find_map(|(&id, m)| {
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
            let (at, heading) = (cart.pos, cart.heading());
            self.broadcast(super::minecarts::passengers(v, None), None);
            self.eject(mob, at, heading);
        } else {
            // Its mount lets go of it on its own turn (`jockeys::tick`).
            let m = self.mobs.get_mut(&mob).expect("has a vehicle");
            m.vehicle = None;
            if let Some(j) = m.jockey.as_mut() {
                j.mount = None;
            }
        }
    }

    /// A minecart at `at` going towards `heading` puts `mob` off, onto one of the eight
    /// blocks around it (Minecart, "Usage"): level with it, else one up, else one down;
    /// on top of the minecart if none will do.
    pub(super) fn eject(&mut self, mob: i32, at: [f64; 3], heading: [i32; 2]) {
        /// Blocks to the right and ahead, in the order they are tried.
        const AROUND: [[i32; 2]; 8] = [
            [1, 0],
            [-1, 0],
            [1, -1],
            [-1, -1],
            [1, 1],
            [-1, 1],
            [0, -1],
            [0, 1],
        ];
        let Some((w, h)) = self.mobs.get(&mob).map(Mob::size) else {
            return;
        };
        let [ax, az] = heading;
        let base = at.map(|v| (v + 0.01).floor() as i32);
        let spot = [0, 1, -1].into_iter().find_map(|up| {
            AROUND.into_iter().find_map(|[right, ahead]| {
                let cell = BlockPos::new(
                    base[0] - az * right + ax * ahead,
                    base[1] + up,
                    base[2] + ax * right + az * ahead,
                );
                let spot = [
                    f64::from(cell.x) + 0.5,
                    self.floor_in(cell)?,
                    f64::from(cell.z) + 0.5,
                ];
                self.box_fits(w, h, spot).then_some(spot)
            })
        });
        self.set_down(mob, spot.unwrap_or([at[0], at[1] + 0.6, at[2]]));
    }

    /// The height one stands at in `cell`: on something low in it (a slab, a carpet), or
    /// on the block below. Nowhere, if a block fills it.
    fn floor_in(&self, cell: BlockPos) -> Option<f64> {
        let top = |pos: BlockPos| {
            let boxes = levitas_registry::collision_boxes(self.loaded_state(pos)?);
            boxes.iter().map(|b| f64::from(b[4])).reduce(f64::max)
        };
        let below = BlockPos::new(cell.x, cell.y - 1, cell.z);
        let floor = f64::from(cell.y);
        match top(cell) {
            Some(t) => (t <= 0.5).then_some(floor + t),
            None => top(below).map(|t| floor - 1.0 + t),
        }
    }

    /// Puts `mob` down next to the boat of `width` at `at` it was in, on land if there is
    /// any beside it, and keeps it out for a while.
    pub(super) fn put_beside(&mut self, mob: i32, at: [f64; 3], width: f64) {
        let Some(m) = self.mobs.get(&mob) else {
            return;
        };
        let (w, h) = m.size();
        let off = (width + w) / 2.0 + 0.1;
        let yaw = f64::from(m.yaw).to_radians();
        // Where it faces first, then around; level with the boat, or a step up.
        let ways = [(true, 0.0), (true, 1.0), (false, 0.0), (false, 1.0)];
        let beside = ways.into_iter().find_map(|(on_land, up)| {
            (0..8).map(f64::from).find_map(|i| {
                let turn = yaw + i * std::f64::consts::FRAC_PI_4;
                let (dx, dz) = (-turn.sin(), turn.cos());
                // Clear of the vehicle's square side, not just of a circle.
                let far = off / dx.abs().max(dz.abs());
                let spot = [at[0] + dx * far, at[1] + up, at[2] + dz * far];
                let land = || !self.box_fits(w, h, [spot[0], spot[1] - 0.9, spot[2]]);
                (self.box_fits(w, h, spot) && (!on_land || land())).then_some(spot)
            })
        });
        self.set_down(mob, beside.unwrap_or([at[0], at[1] + 0.6, at[2]]));
    }

    /// Moves `mob`, no longer in a vehicle, to `spot`, and keeps it out for a while.
    fn set_down(&mut self, mob: i32, spot: [f64; 3]) {
        let until = self.tick + STAYS_OUT;
        let Some(m) = self.mobs.get_mut(&mob) else {
            return;
        };
        m.vehicle = None;
        m.pos = spot;
        m.fall_distance = 0.0;
        let now = self.tick;
        let out = self
            .kin_state
            .entry(STATE_KEY)
            .or_insert_with(|| Box::new(Out::default()));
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

    /// The chunk the mob, boat or minecart `id` is in.
    pub(super) fn chunk_with(&self, id: i32) -> Option<(i32, i32)> {
        match self.mobs.get(&id) {
            Some(m) => Some(m.chunk()),
            None => self
                .boats
                .get(&id)
                .map(Boat::chunk)
                .or_else(|| self.carts.get(&id).map(Cart::chunk)),
        }
    }

    /// Takes the mob, boat or minecart `id` out of the world, those it carries included, as its
    /// chunk unloading would. Returns its chunk and saved form.
    pub(super) fn take_saved(&mut self, id: i32) -> Option<((i32, i32), Compound)> {
        let chunk = self.chunk_with(id)?;
        let nbt = if let Some(boat) = self.boats.get(&id) {
            boat_nbt(self, boat)
        } else if let Some(cart) = self.carts.get(&id) {
            cart_nbt(self, cart)
        } else {
            super::jockeys::to_nbt(self, self.mobs.get(&id)?)
        };
        let nbt = self.tagged(id, nbt);
        self.crossing.tags.remove(&id);
        self.crossing.icons.remove(&id);
        self.take_away(id);
        Some((chunk, nbt))
    }

    fn take_away(&mut self, id: i32) {
        for rider in self.carried_by(id) {
            self.take_away(rider);
        }
        self.forget_lead(id);
        if self.boats.contains_key(&id) || self.carts.contains_key(&id) {
            self.close_cart_viewers(id);
            self.boats.remove(&id);
            self.carts.remove(&id);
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
        self.crossing.read_rest(id, nbt);
        super::jockeys::load_passengers(self, id, nbt, chunk);
        Some(id)
    }

    /// Brings back a boat with those aboard. Returns whether `nbt` was one.
    pub(super) fn load_boat(&mut self, nbt: &Compound, chunk: (i32, i32)) -> bool {
        self.bring_boat(nbt, chunk).is_some()
    }

    /// Brings back a boat with those aboard, and returns its ID.
    pub(super) fn bring_boat(&mut self, nbt: &Compound, chunk: (i32, i32)) -> Option<i32> {
        let mut boat = Boat::from_nbt(nbt, &mut self.rng)?;
        let id = next_entity_id();
        boat.mobs = self.load_aboard(id, nbt, chunk);
        self.mob_chunks.insert(boat.chunk());
        for packet in super::boats::spawn_packets(id, &boat) {
            self.broadcast(packet, None);
        }
        self.boats.insert(id, boat);
        self.track_leash(id);
        self.crossing.read_rest(id, nbt);
        Some(id)
    }

    /// Brings back a minecart with its rider. Returns whether `nbt` was one.
    pub(super) fn load_cart(&mut self, nbt: &Compound, chunk: (i32, i32)) -> bool {
        self.bring_cart(nbt, chunk).is_some()
    }

    /// Brings back a minecart with its rider, and returns its ID.
    pub(super) fn bring_cart(&mut self, nbt: &Compound, chunk: (i32, i32)) -> Option<i32> {
        let mut cart = Cart::from_nbt(nbt, &mut self.rng)?;
        let id = next_entity_id();
        let mut aboard = self.load_aboard(id, nbt, chunk).into_iter();
        cart.mob = aboard.next();
        for more in aboard {
            // Only one fits; commands may have put in others.
            if let Some(m) = self.mobs.get_mut(&more) {
                m.vehicle = None;
            }
        }
        self.mob_chunks.insert(cart.chunk());
        for packet in super::minecarts::spawn_packets(id, &cart) {
            self.broadcast(packet, None);
        }
        self.carts.insert(id, cart);
        self.crossing.read_rest(id, nbt);
        Some(id)
    }

    /// Those saved in the vehicle that becomes `id`. A boat in a minecart is set beside
    /// them in the world, and what is not a mob Levitas knows is kept as an entity of its
    /// own.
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
            } else if !self.load_boat(entity, chunk)
                && entity.str("id").and_then(MobKind::from_name).is_none()
            {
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

#[cfg(test)]
mod tests {
    use super::super::leads::Leash;
    use super::*;
    use crate::connection::Profile;

    fn world_in(dir: PathBuf) -> World {
        let new = NewWorld {
            kind: WorldKind::Flat,
            seed: Some(0),
        };
        let (mut w, _) = World::new(dir, new);
        for cx in -2..=2 {
            for cz in -2..=2 {
                w.chunk(cx, cz);
            }
        }
        w
    }

    fn a_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "levitas-vehicles-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        // A run long ago may have had the same process ID.
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn alice(w: &mut World) -> i32 {
        let (out, frames) = mpsc::channel(100_000);
        std::mem::forget(frames);
        let id = next_entity_id();
        let profile = Profile {
            name: "Alice".to_owned(),
            uuid: 11,
            properties: Vec::new(),
        };
        w.players
            .insert(id, Player::new(profile, out, [0.5, -60.0, 0.5]));
        id
    }

    fn mob(w: &mut World, kind: MobKind, at: [f64; 3]) -> i32 {
        let id = next_entity_id();
        let mut mob = Mob::new(kind, at, &mut w.rng);
        mob.age = 0;
        w.mobs.insert(id, mob);
        id
    }

    fn boat(w: &mut World, kind: &'static str, at: [f64; 3]) -> i32 {
        let id = next_entity_id();
        let boat = Boat::new(kind, at, 0.0, &mut w.rng);
        w.boats.insert(id, boat);
        id
    }

    fn turn(w: &mut World) {
        w.tick += 1;
        w.tick_mobs();
        w.tick_leads();
        w.tick_boats();
        w.tick_minecarts();
    }

    fn hold_lead(w: &mut World, id: i32) -> usize {
        let p = w.players.get_mut(&id).unwrap();
        let slot = p.hand_slot(0);
        p.inventory.slots[slot] = Stack::new(ItemInfo::id_of("minecraft:lead").unwrap(), 1);
        slot
    }

    #[test]
    fn a_leashed_mob_in_a_boat_loses_its_lead_and_a_lead_takes_it_out() {
        let mut w = world_in(a_dir());
        let alice = alice(&mut w);
        let pig = mob(&mut w, MobKind::Pig, [3.5, -60.0, 0.5]);
        let slot = hold_lead(&mut w, alice);
        assert!(w.use_lead_on_mob(alice, pig, slot));
        let id = boat(&mut w, "minecraft:oak_boat", [3.5, -60.0, 1.0]);
        for _ in 0..4 {
            turn(&mut w);
        }
        assert_eq!(w.boats[&id].mobs, vec![pig]);
        assert!(w.mobs[&pig].leash.is_none(), "it lets go of the lead");
        let lead = ItemInfo::id_of("minecraft:lead").unwrap();
        assert!(w.items.values().any(|i| i.stack().item == lead));
        // A new lead takes it out, beside the boat, and it does not get in again at once.
        let slot = hold_lead(&mut w, alice);
        assert!(w.use_lead_on_mob(alice, pig, slot));
        assert!(matches!(w.mobs[&pig].leash, Some(Leash::Player { .. })));
        assert!(w.boats[&id].mobs.is_empty());
        assert!(w.mobs[&pig].vehicle.is_none());
        let (p, b) = (w.mobs[&pig].pos, w.boats[&id].pos);
        assert!((p[0] - b[0]).abs().max((p[2] - b[2]).abs()) > BOAT_WIDTH / 2.0);
        for _ in 0..40 {
            turn(&mut w);
        }
        assert!(w.boats[&id].mobs.is_empty());
        assert!(w.mobs[&pig].leash.is_some());
    }

    #[test]
    fn a_lead_takes_a_mob_out_of_a_minecart() {
        let mut w = world_in(a_dir());
        let alice = alice(&mut w);
        let rail = BlockInfo::by_name("minecraft:rail").unwrap().default_state;
        for z in 0..6 {
            w.set_block(BlockPos::new(2, -60, z), rail);
        }
        let pig = mob(&mut w, MobKind::Pig, [2.5, -60.0, 3.5]);
        let cart = Compound::new()
            .with("id", "minecraft:minecart")
            .with(
                "Pos",
                vec![Tag::Double(2.5), Tag::Double(-60.0), Tag::Double(2.5)],
            )
            .with(
                "Motion",
                vec![Tag::Double(0.0), Tag::Double(0.0), Tag::Double(0.2)],
            );
        assert!(w.load_cart(&cart, (0, 0)));
        let id = *w.carts.keys().next().unwrap();
        for _ in 0..8 {
            turn(&mut w);
        }
        assert_eq!(w.carts[&id].mob, Some(pig));
        let slot = hold_lead(&mut w, alice);
        assert!(w.use_lead_on_mob(alice, pig, slot));
        assert_eq!(w.carts[&id].mob, None);
        assert!(w.mobs[&pig].vehicle.is_none() && w.mobs[&pig].leash.is_some());
        turn(&mut w);
        assert_eq!(w.carts[&id].mob, None);
    }

    /// A minecart at `at` that last went south, with a pig in it.
    fn cart_with_pig(w: &mut World, at: [f64; 3]) -> (i32, i32) {
        let pig = mob(w, MobKind::Pig, at);
        let cart = Compound::new()
            .with("id", "minecraft:minecart")
            .with("Pos", at.map(Tag::Double).to_vec())
            .with("Rotation", vec![Tag::Float(90.0), Tag::Float(0.0)]);
        assert!(w.load_cart(&cart, (0, 0)));
        let id = *w.carts.keys().max().unwrap();
        w.mobs.get_mut(&pig).unwrap().vehicle = Some(id);
        w.carts.get_mut(&id).unwrap().mob = Some(pig);
        (id, pig)
    }

    #[test]
    fn a_minecart_puts_its_rider_off_where_there_is_floor_and_room() {
        let mut w = world_in(a_dir());
        let stone = levitas_registry::block::STONE;
        let at = [4.5, -60.0, 4.5];
        let (_, pig) = cart_with_pig(&mut w, at);
        // Going south, its right is west.
        w.take_out_of_vehicle(pig);
        assert_eq!(w.mobs[&pig].pos, [3.5, -60.0, 4.5]);
        // Blocked there, it is the left; that dug away, behind to the right.
        let (_, pig) = cart_with_pig(&mut w, at);
        w.set_block(BlockPos::new(3, -60, 4), stone);
        w.take_out_of_vehicle(pig);
        assert_eq!(w.mobs[&pig].pos, [5.5, -60.0, 4.5]);
        let (_, pig) = cart_with_pig(&mut w, at);
        w.set_block(BlockPos::new(5, -61, 4), levitas_registry::block::AIR);
        w.take_out_of_vehicle(pig);
        assert_eq!(w.mobs[&pig].pos, [3.5, -60.0, 3.5]);
        // Walled in all around: up onto the wall.
        for x in 3..=5 {
            for z in 3..=5 {
                if (x, z) != (4, 4) {
                    w.set_block(BlockPos::new(x, -60, z), stone);
                }
            }
        }
        let (_, pig) = cart_with_pig(&mut w, at);
        w.take_out_of_vehicle(pig);
        assert_eq!(w.mobs[&pig].pos, [3.5, -59.0, 4.5]);
    }

    #[test]
    fn a_minecart_broken_puts_its_rider_down_beside_it() {
        let mut w = world_in(a_dir());
        let alice = alice(&mut w);
        let (id, pig) = cart_with_pig(&mut w, [2.5, -60.0, 2.5]);
        w.players.get_mut(&alice).unwrap().mode = GAME_MODE_CREATIVE;
        assert!(w.hit_cart(alice, id));
        assert!(w.carts.is_empty());
        assert!(w.mobs[&pig].vehicle.is_none());
        assert_eq!(w.mobs[&pig].pos, [1.5, -60.0, 2.5]);
    }

    #[test]
    fn monsters_in_boats_and_minecarts_stay() {
        let mut w = world_in(a_dir());
        let id = boat(&mut w, "minecraft:oak_boat", [4.5, -60.0, 4.5]);
        let (cart, _) = cart_with_pig(&mut w, [8.5, -60.0, 8.5]);
        let alice = alice(&mut w);
        w.players.get_mut(&alice).unwrap().pos = [300.5, -60.0, 0.5];
        let mut zombie = Mob::new(MobKind::Zombie, [4.5, -60.0, 4.5], &mut w.rng);
        assert!(w.despawns(&zombie), "no player within 128 blocks");
        for v in [id, cart] {
            zombie.vehicle = Some(v);
            assert!(!w.despawns(&zombie));
        }
        let mut mite = Mob::new(MobKind::Endermite, [8.5, -60.0, 8.5], &mut w.rng);
        mite.vehicle = Some(cart);
        assert!(w.despawns(&mite));
    }

    #[test]
    fn a_boat_saved_in_a_minecart_is_not_lost() {
        let mut w = world_in(a_dir());
        let id = boat(&mut w, "minecraft:oak_boat", [2.5, -60.0, 2.5]);
        let (_, nbt) = w.take_saved(id).unwrap();
        let cart = Compound::new()
            .with("id", "minecraft:minecart")
            .with("Pos", [2.5, -60.0, 2.5].map(Tag::Double).to_vec())
            .with("Passengers", vec![Tag::Compound(nbt)]);
        assert!(w.load_cart(&cart, (0, 0)));
        assert_eq!((w.carts.len(), w.boats.len()), (1, 1));
        assert!(w.kept_entities.is_empty());
        w.unload_mobs(0, 0);
        w.load_mobs(0, 0);
        assert_eq!((w.carts.len(), w.boats.len()), (1, 1));
    }

    #[test]
    fn boats_take_only_what_fits_them() {
        let mut w = world_in(a_dir());
        for (kind, age, rides) in [
            (MobKind::Pig, 0, true),
            (MobKind::Bee, 0, true),
            (MobKind::Villager, 0, true),
            (MobKind::Turtle, 0, true),
            (MobKind::Horse, 0, false),
            (MobKind::Horse, -24_000, true),
            (MobKind::IronGolem, 0, false),
            (MobKind::Squid, 0, false),
            (MobKind::Bat, 0, false),
            (MobKind::Warden, 0, false),
        ] {
            let mut m = Mob::new(kind, [0.5, -60.0, 0.5], &mut w.rng);
            m.age = age;
            assert_eq!(rides_boats(&m), rides, "{kind:?} {age}");
        }
        // A foal that grows up gets out.
        let foal = mob(&mut w, MobKind::Horse, [3.5, -60.0, 3.5]);
        w.mobs.get_mut(&foal).unwrap().age = -24_000;
        let id = boat(&mut w, "minecraft:oak_boat", [3.5, -60.0, 3.5]);
        for _ in 0..4 {
            turn(&mut w);
        }
        assert_eq!(w.boats[&id].mobs, vec![foal]);
        w.mobs.get_mut(&foal).unwrap().age = 0;
        for _ in 0..5 {
            turn(&mut w);
        }
        assert!(w.boats[&id].mobs.is_empty() && w.mobs[&foal].vehicle.is_none());
    }

    #[test]
    fn those_aboard_are_saved_in_the_boat_and_sit_in_it_again() {
        let dir = a_dir();
        let mut w = world_in(dir.clone());
        let id = boat(&mut w, "minecraft:oak_boat", [4.5, -60.0, 4.5]);
        for _ in 0..2 {
            let m = mob(&mut w, MobKind::Villager, [4.5, -60.0, 4.5]);
            w.mobs.get_mut(&m).unwrap().vehicle = Some(id);
            w.boats.get_mut(&id).unwrap().mobs.push(m);
        }
        let nbt = boat_nbt(&w, &w.boats[&id]);
        assert_eq!(nbt.list("Passengers").unwrap().len(), 2);
        w.save_all();
        drop(w);

        let mut w = world_in(dir);
        assert_eq!(w.mobs.len(), 2, "each of them once");
        let (&id, b) = w.boats.iter().next().unwrap();
        assert_eq!(b.mobs.len(), 2);
        assert!(w.mobs.values().all(|m| m.vehicle == Some(id)));
        turn(&mut w);
        assert_eq!(w.boats[&id].mobs.len(), 2);
        // The chunk unloading takes them along, and saves them no more than once.
        w.unload_mobs(0, 0);
        assert!(w.mobs.is_empty() && w.boats.is_empty());
        w.load_mobs(0, 0);
        assert_eq!((w.mobs.len(), w.boats.len()), (2, 1));
    }
}
