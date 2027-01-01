//! Everything but lone players on its way from one dimension to another, following the
//! Minecraft Wiki (Nether portal, "Behavior"; End Portal (block); Minecart; Boat; Lead).
//!
//! - Mobs, items, projectiles, falling blocks, lit TNT, experience orbs, armour stands,
//!   boats and minecarts go through a portal the moment they touch it. Afterwards no
//!   portal takes them until they have been out of any for 15 seconds (half a second for
//!   boats and minecarts, a tenth for projectiles). Withers and ender dragons never go.
//! - A vehicle or mount goes with all who sit on it, players among them. With a player on
//!   it, it can go back as soon as it has left the portal.
//! - A lead breaks; it lies on the other side as an item.
//! - Through an End portal they come out on the End's platform, or at the world spawn.
//! - The chunks they come out in stay loaded for 15 seconds.
//!
//! A traveller is taken out of its world whole and sent to the other one as an event.
//! There it waits, if need be, until the chunks it comes out in are loaded or generated.
//! Neither world ever waits for the other. When the server stops, each world tells the
//! others that it sends nobody any more, and saves once it has heard that from all of
//! them, so that whoever was on the way has arrived.

use levitas_nbt::{Compound, Tag};
use tokio::sync::oneshot;

use super::block_index::{cell_of, Watch};
use super::dimension::Dimension;
use super::portal::{box_at, turned, turns, Entry};
use super::regions::{share_map, Route, Shares};
use super::saved_entities::{doubles, triple_of};
use super::travel::{Arrival, Via};
use super::*;

/// Ticks out of any portal before one takes an entity again...
pub(super) const ENTITY_COOLDOWN: u32 = 300;
/// ... a boat or minecart...
const VEHICLE_COOLDOWN: u32 = 10;
/// ... something shot or thrown...
const PROJECTILE_COOLDOWN: u32 = 2;
/// ... or what a player rides.
const RIDDEN_COOLDOWN: u32 = 1;
/// Ticks until the lead of something that came through can be picked up.
const LEAD_DELAY: u32 = 10;
/// How long the chunks around an arrival stay loaded.
const KEPT_TICKS: u64 = 300;
/// Ticks a stopping world waits for word from the others before it saves regardless.
const STOP_PATIENCE: u64 = 200;
/// Where the cooldown is saved.
const COOLDOWN_KEY: &str = "PortalCooldown";
/// What a player rode when they left the game, in their saved data.
const ROOT_VEHICLE: &str = "RootVehicle";
/// How much of an End portal's block is portal. The wiki gives no figure; this is about
/// how high it looks.
const END_PORTAL_HEIGHT: f64 = 0.75;

/// What travels: as it is where nothing refers to it, in its saved form otherwise.
#[allow(clippy::large_enum_variant)] // travellers are boxed as a whole
pub(super) enum Cargo {
    /// A mob, boat or minecart with all that sits on it.
    Saved(Compound),
    Item(ItemEntity),
    Orb(experience::XpOrb),
    Arrow(arrows::Arrow),
    Falling(falling::FallingBlock),
    Tnt(tnt::PrimedTnt),
    Thrown(thrown::Thrown),
    Fireball(fireballs::Fireball),
    Rocket(rockets::Rocket),
    Stand(armor_stands::ArmorStand),
}

/// Where a traveller comes out.
#[derive(Debug, Clone, Copy)]
pub(super) enum Way {
    /// Of the Nether portal closest to `near`, where it went into the other one.
    Portal { near: [f64; 3], entry: Entry },
    /// On the End's platform, or at the world spawn coming back.
    End,
    /// Right there, sent by a command.
    To([f64; 3]),
}

/// An entity on its way into another dimension.
pub struct Traveller {
    pub(super) id: i32,
    pub(super) cargo: Cargo,
    pub(super) size: (f64, f64),
    pub(super) way: Way,
    /// Whether it was on a lead, which arrives with it as an item.
    pub(super) lead: bool,
    /// The players on it, the one steering first.
    pub(super) riders: Vec<Arrival>,
    pub(super) cooldown: u32,
    pub(super) tags: Vec<String>,
    pub(super) icon: Option<Compound>,
}

/// Who waits for the chunks they come out in.
enum Party {
    Player(Box<Arrival>),
    Entity(Box<Traveller>),
}

/// Ticks out of portals left for an entity, and what they start over at in one.
struct Rest {
    left: u32,
    full: u32,
}

/// What a world keeps for the traffic with the others.
#[derive(Default)]
pub(super) struct Crossings {
    /// Entities no portal takes for now.
    rests: HashMap<i32, Rest>,
    /// The tags `/tag` gave entities other than players.
    pub(super) tags: HashMap<i32, Vec<String>>,
    /// How their waypoints look, where a command says so (`waypoints.rs`).
    pub(super) icons: HashMap<i32, Compound>,
    /// Chunks kept loaded, until which tick.
    kept: HashMap<(i32, i32), u64>,
    waiting: Vec<Party>,
    /// Players whose earlier login has to end first, and since when.
    logins: Vec<(u64, Login)>,
    stop: Option<Stop>,
    /// Set while TNT explodes that came through a Nether portal: it leaves them alone.
    pub(super) spares_portals: bool,
}

/// A player who logs in.
pub(super) struct Login {
    pub(super) id: i32,
    pub(super) profile: Profile,
    pub(super) out: mpsc::Sender<Frame>,
    pub(super) route: travel::Route,
    pub(super) settings: (u8, u8),
}

/// The world is about to save for the last time.
struct Stop {
    since: u64,
    /// The dimensions that may still send someone.
    open: HashSet<Dimension>,
    done: Vec<oneshot::Sender<()>>,
    saved: bool,
}

impl Crossings {
    /// Whether the world was saved for the last time.
    pub(super) fn has_stopped(&self) -> bool {
        self.stop.as_ref().is_some_and(|s| s.saved)
    }

    /// No portal takes entity `id` until it has been out of them for `ticks`.
    pub(super) fn rest(&mut self, id: i32, ticks: u32) {
        let full = ticks.max(1);
        self.rests.insert(id, Rest { left: full, full });
    }

    #[cfg(test)]
    pub(super) fn resting(&self, id: i32) -> bool {
        self.rests.contains_key(&id)
    }

    /// An entity's saved form with what is left of its cooldown.
    pub(super) fn saved(&self, id: i32, mut nbt: Compound) -> Tag {
        if let Some(rest) = self.rests.get(&id) {
            nbt.insert(COOLDOWN_KEY, rest.left as i32);
        }
        nbt.remove("Tags");
        if let Some(tags) = self.tags.get(&id) {
            let tags: Vec<Tag> = tags.iter().map(|t| t.as_str().into()).collect();
            nbt.insert("Tags", tags);
        }
        nbt.remove(super::waypoints::ICON);
        if let Some(icon) = self.icons.get(&id) {
            nbt.insert(super::waypoints::ICON, icon.clone());
        }
        Tag::Compound(nbt)
    }

    pub(super) fn read_rest(&mut self, id: i32, nbt: &Compound) {
        let tags = nbt.list("Tags").unwrap_or_default().iter();
        let tags: Vec<String> = tags
            .filter_map(|t| Some(t.as_str()?.to_owned()))
            .take(super::entity_data::MAX_TAGS)
            .collect();
        if !tags.is_empty() {
            self.tags.insert(id, tags);
        }
        if let Some(icon) = super::waypoints::read_icon(nbt) {
            self.icons.insert(id, icon);
        }
        let left = nbt.int(COOLDOWN_KEY).unwrap_or(0).clamp(0, 1200) as u32;
        if left > 0 {
            self.rests.insert(
                id,
                Rest {
                    left,
                    full: left.max(ENTITY_COOLDOWN),
                },
            );
        }
    }

    /// Keeps a chunk in memory for a while once it is there.
    pub(super) fn hold(&mut self, chunk: (i32, i32), now: u64) {
        self.kept.insert(chunk, now + KEPT_TICKS);
    }

    pub(super) fn holds(&self, chunk: (i32, i32)) -> bool {
        self.kept.contains_key(&chunk)
    }

    /// Whether nobody may leave any more, the server being about to stop.
    pub(super) fn stopping(&self) -> bool {
        self.stop.is_some()
    }

    /// Whether player `id` waits to appear here.
    pub(super) fn expects(&self, id: i32) -> bool {
        self.waiting.iter().any(|party| match party {
            Party::Player(a) => a.id == id,
            Party::Entity(t) => t.riders.iter().any(|a| a.id == id),
        })
    }

    /// The players still waiting to appear here.
    pub(super) fn waiting_players(&mut self) -> impl Iterator<Item = &mut Player> {
        self.waiting.iter_mut().flat_map(|party| {
            let arrivals: Box<dyn Iterator<Item = &mut Arrival>> = match party {
                Party::Player(a) => Box::new(std::iter::once(&mut **a)),
                Party::Entity(t) => Box::new(t.riders.iter_mut()),
            };
            arrivals.map(|a| &mut *a.player)
        })
    }
}

/// Which collection an entity about to leave is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Mob,
    Boat,
    Cart,
    Item,
    Orb,
    Arrow,
    Falling,
    Tnt,
    Thrown,
    Fireball,
    Rocket,
    Stand,
}

impl Kind {
    fn cooldown(self) -> u32 {
        match self {
            Kind::Boat | Kind::Cart => VEHICLE_COOLDOWN,
            Kind::Arrow | Kind::Thrown | Kind::Fireball | Kind::Rocket => PROJECTILE_COOLDOWN,
            _ => ENTITY_COOLDOWN,
        }
    }
}

/// An entity touching a portal block.
struct Touch {
    id: i32,
    kind: Kind,
    pos: [f64; 3],
    size: (f64, f64),
    /// Whether it is an End portal, and which block.
    end: bool,
    block: BlockPos,
}

impl World {
    /// Lets entities touching portals go through, those waiting for their chunks in,
    /// and chunks nobody came out in lately go. A world without portals, or without
    /// anybody in them, hardly notices.
    pub(super) fn tick_crossings(&mut self) {
        let now = self.now();
        if !self.crossing.kept.is_empty() {
            self.crossing.kept.retain(|_, until| *until > now);
        }
        if !self.crossing.waiting.is_empty() {
            for party in std::mem::take(&mut self.crossing.waiting) {
                self.receive(party);
            }
        }
        if !self.crossing.logins.is_empty() {
            for (since, login) in std::mem::take(&mut self.crossing.logins) {
                self.try_login(since, login);
            }
        }
        if let Some(stop) = &self.crossing.stop {
            if !stop.saved && now >= stop.since + STOP_PATIENCE {
                warn!("a dimension did not answer; the server stops without waiting for it");
                self.finish_stopping();
            }
            return;
        }
        let nowhere = self.block_index.is_empty(Watch::NetherPortal)
            && self.block_index.is_empty(Watch::EndPortal);
        if nowhere && self.crossing.rests.is_empty() {
            return;
        }
        let touching = if nowhere {
            Vec::new()
        } else {
            self.touching_portals()
        };
        let mut leaving = Vec::new();
        for touch in touching {
            match self.crossing.rests.get_mut(&touch.id) {
                // One more than is taken off below: no time out of portals this tick.
                Some(rest) => rest.left = rest.full + 1,
                None => leaving.push(touch),
            }
        }
        self.crossing.rests.retain(|_, rest| {
            rest.left -= 1;
            rest.left > 0
        });
        for touch in leaving {
            self.go_through(touch);
        }
    }

    /// A player logs in. If they are already playing, that ends first: they are saved,
    /// and only then is their data read again, so nothing they carry is doubled.
    pub(super) fn log_in(&mut self, login: Login) {
        self.try_login(self.now(), login);
    }

    fn try_login(&mut self, since: u64, login: Login) {
        if login.out.is_closed() {
            return;
        }
        if self.crossing.stopping() {
            let closed = Writer::packet(clientbound::DISCONNECT).component(&crate::text::Text::tr(
                "multiplayer.disconnect.server_shutdown",
                "Server closed",
                vec![],
            ));
            let _ = login.out.try_send(frame(closed));
            return;
        }
        if self.tab.claim(login.profile.uuid) {
            let Login {
                id,
                profile,
                out,
                route,
                settings,
            } = login;
            return self.join(id, profile, out, route, settings);
        }
        // Again and again, should they be between two dimensions just now.
        if (self.now() - since).is_multiple_of(20) {
            let name = login.profile.name.clone();
            let why = crate::text::Text::tr(
                "multiplayer.disconnect.duplicate_login",
                "You logged in from another location",
                vec![],
            );
            self.kick_everywhere(&name, &why);
        }
        self.crossing.logins.push((since, login));
    }

    /// A player who leaves the game takes what they ride along, unless another player
    /// sits on it too: it is saved with them.
    pub(super) fn take_mount_along(&mut self, id: i32) {
        let Some(mount) = self.players.get(&id).and_then(|p| p.riding) else {
            return;
        };
        if self.players_on(mount).len() != 1 {
            return;
        }
        let dead = self.mobs.get(&mount).is_some_and(|m| !m.alive());
        // What another mob or player leads stays with them.
        if dead || self.on_a_lead(mount) {
            return;
        }
        self.get_off(id);
        let Some((_, entity)) = self.take_saved(mount) else {
            return;
        };
        let mut root = Compound::new();
        if let Some(uuid) = entity.get("UUID") {
            root.insert("Attach", uuid.clone());
        }
        root.insert("Entity", entity);
        if let Some(p) = self.players.get_mut(&id) {
            p.saved_extra.insert(ROOT_VEHICLE, root);
        }
    }

    /// The other way round: a player logs in on what they rode.
    pub(super) fn mount_comes_along(&mut self, id: i32) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        let Some(root) = p.saved_extra.remove(ROOT_VEHICLE) else {
            return;
        };
        let entity = root.as_compound().and_then(|r| r.compound("Entity"));
        let pos = entity.and_then(|e| triple_of(e, "Pos"));
        let mount = entity.zip(pos).and_then(|(entity, pos)| {
            let chunk = cell_of(pos).chunk();
            self.chunk(chunk.0, chunk.1);
            self.mob_chunks.insert(chunk);
            self.unpack(0, Cargo::Saved(entity.clone()), pos, false)
        });
        match mount {
            Some(mount) => self.sit_again(id, mount),
            // Something Levitas does not know stays as it is.
            None => {
                if let Some(p) = self.players.get_mut(&id) {
                    p.saved_extra.insert(ROOT_VEHICLE, root);
                }
            }
        }
    }

    /// The portal block something of this size touches at `pos`, or did on its way
    /// there this tick.
    fn portal_on_the_way(
        &self,
        pos: [f64; 3],
        vel: [f64; 3],
        size: (f64, f64),
    ) -> Option<([f64; 3], bool, BlockPos)> {
        let far = vel.iter().fold(0.0f64, |a, v| a.max(v.abs()));
        let steps = (far / 0.25).ceil().clamp(1.0, 40.0) as i32;
        // From where it was to where it is.
        (0..steps).rev().find_map(|back| {
            let part = f64::from(back) / f64::from(steps);
            let at = [0, 1, 2].map(|i| pos[i] - vel[i] * part);
            let (min, max) = box_at(at, size);
            if let Some(block) = self.portal_touched(min, max) {
                return Some((at, false, block));
            }
            let block = self.watched_in(Watch::EndPortal, min, max, |cell, _| {
                min[1] < f64::from(cell.y) + END_PORTAL_HEIGHT
            })?;
            Some((at, true, block))
        })
    }

    fn touching_portals(&self) -> Vec<Touch> {
        let mut out = Vec::new();
        const STILL: [f64; 3] = [0.0; 3];
        let mut look = |id: i32, kind: Kind, pos: [f64; 3], vel: [f64; 3], size: (f64, f64)| {
            if let Some((pos, end, block)) = self.portal_on_the_way(pos, vel, size) {
                out.push(Touch {
                    id,
                    kind,
                    pos,
                    size,
                    end,
                    block,
                });
            }
        };
        for (&id, m) in &self.mobs {
            // Those riding something go with it.
            if m.alive() && m.vehicle.is_none() && m.kind != mobs::MobKind::Wither {
                look(id, Kind::Mob, m.pos, STILL, m.size());
            }
        }
        for (&id, i) in &self.items {
            look(id, Kind::Item, i.pos, i.vel, (0.25, 0.25));
        }
        for (&id, b) in &self.boats {
            look(id, Kind::Boat, b.pos, STILL, BOAT_SIZE);
        }
        for (&id, c) in &self.carts {
            look(id, Kind::Cart, c.pos, c.vel, CART_SIZE);
        }
        for (&id, o) in &self.orbs {
            look(id, Kind::Orb, o.pos, STILL, (0.5, 0.5));
        }
        for (&id, a) in &self.arrows {
            if a.stuck.is_none() && !a.returning {
                look(id, Kind::Arrow, a.pos, a.vel, (0.5, 0.5));
            }
        }
        for (&id, f) in &self.falling_blocks {
            look(id, Kind::Falling, f.pos, f.vel, (0.98, 0.98));
        }
        for (&id, t) in &self.tnt {
            look(id, Kind::Tnt, t.pos, t.vel, (0.98, 0.98));
        }
        for (&id, t) in &self.thrown {
            look(id, Kind::Thrown, t.pos, t.vel, (0.25, 0.25));
        }
        for (&id, f) in &self.fireballs {
            look(id, Kind::Fireball, f.pos, f.vel, (f.size(), f.size()));
        }
        for (&id, r) in &self.rockets {
            if r.attached.is_none() {
                look(id, Kind::Rocket, r.pos, r.vel, (0.25, 0.25));
            }
        }
        for (&id, s) in &self.armor_stands {
            look(id, Kind::Stand, s.pos, STILL, (0.5, 1.975));
        }
        out
    }

    fn go_through(&mut self, touch: Touch) {
        let (to, way) = if touch.end {
            let to = if self.dimension == Dimension::End {
                Dimension::Overworld
            } else {
                Dimension::End
            };
            (to, Way::End)
        } else {
            let Some((to, near)) = self.portal_leads(touch.pos) else {
                return;
            };
            let entry = self
                .gate_at(touch.block)
                .map_or(Entry::MIDDLE, |g| g.entry(touch.pos, touch.size));
            (to, Way::Portal { near, entry })
        };
        self.send_entity(touch.id, touch.kind, to, way, touch.size);
    }

    /// Takes an entity out of this world, with all on it, and sends it to `to`.
    /// Returns whether it went.
    fn send_entity(
        &mut self,
        id: i32,
        kind: Kind,
        to: Dimension,
        way: Way,
        size: (f64, f64),
    ) -> bool {
        if self.crossing.stopping() || !self.links.contains_key(&to) {
            return false;
        }
        let mut lead = false;
        let mut riders = Vec::new();
        let mut cooldown = kind.cooldown();
        let cargo = match kind {
            Kind::Mob | Kind::Boat | Kind::Cart => {
                if kind != Kind::Cart {
                    lead = self.on_a_lead(id);
                    self.unleash_mob(id, false, "minecraft:item.lead.untied");
                }
                let players = self.players_on(id);
                if !players.is_empty() {
                    cooldown = RIDDEN_COOLDOWN;
                }
                for player in players {
                    if let Some(p) = self.players.get_mut(&player) {
                        p.riding = None; // sits on it again on the other side
                    }
                    let via = match way {
                        Way::Portal { .. } => Via::NetherPortal,
                        Way::End => Via::EndPortal,
                        Way::To(_) => Via::Command,
                    };
                    riders.extend(self.take_player(player, to, None, via));
                }
                self.desert_raids(id);
                self.take_saved(id).map(|(_, nbt)| Cargo::Saved(nbt))
            }
            Kind::Item => self.items.remove(&id).map(Cargo::Item),
            Kind::Orb => self.orbs.remove(&id).map(Cargo::Orb),
            Kind::Arrow => self.arrows.remove(&id).map(Cargo::Arrow),
            Kind::Falling => self.falling_blocks.remove(&id).map(Cargo::Falling),
            Kind::Tnt => self.tnt.remove(&id).map(Cargo::Tnt),
            Kind::Thrown => self.thrown.remove(&id).map(Cargo::Thrown),
            Kind::Fireball => self.fireballs.remove(&id).map(Cargo::Fireball),
            Kind::Rocket => self.rockets.remove(&id).map(Cargo::Rocket),
            Kind::Stand => self.armor_stands.remove(&id).map(Cargo::Stand),
        };
        let Some(cargo) = cargo else {
            return false;
        };
        let tags = self.crossing.tags.remove(&id).unwrap_or_default();
        let icon = self.crossing.icons.remove(&id);
        if !matches!(cargo, Cargo::Saved(_)) {
            self.broadcast(items::remove_entity(id), None);
        }
        let routes: Vec<travel::Route> = riders
            .iter()
            .filter_map(|r| r.player.route.clone())
            .collect();
        self.post(
            to,
            Event::Cross(Box::new(Traveller {
                id,
                cargo,
                size,
                way,
                lead,
                riders,
                cooldown,
                tags,
                icon,
            })),
        );
        for route in routes {
            self.switch_route(&route, to);
        }
        true
    }

    /// Sends the mob, boat, minecart or armour stand `id` to `pos` in another dimension,
    /// as `/tp` does. Returns whether it went.
    pub(super) fn send_mob(&mut self, id: i32, to: Dimension, pos: [f64; 3]) -> bool {
        let (kind, size) = if let Some(m) = self.mobs.get(&id) {
            (Kind::Mob, m.size())
        } else if self.boats.contains_key(&id) {
            (Kind::Boat, BOAT_SIZE)
        } else if self.carts.contains_key(&id) {
            (Kind::Cart, CART_SIZE)
        } else if self.items.contains_key(&id) {
            (Kind::Item, (0.25, 0.25))
        } else if self.armor_stands.contains_key(&id) {
            (Kind::Stand, (0.5, 1.975))
        } else {
            return false;
        };
        if kind == Kind::Mob {
            self.take_out_of_vehicle(id);
        }
        for player in self.players_on(id) {
            self.get_off(player);
        }
        self.send_entity(id, kind, to, Way::To(pos), size)
    }

    fn on_a_lead(&self, id: i32) -> bool {
        self.mobs.get(&id).is_some_and(|m| m.leash.is_some())
            || self.boats.get(&id).is_some_and(|b| b.leash.is_some())
    }

    /// The players on the mob, boat or minecart `id`, the one steering first.
    pub(super) fn players_on(&self, id: i32) -> Vec<i32> {
        let mut on: Vec<i32> = self
            .players
            .iter()
            .filter(|(_, p)| p.riding == Some(id))
            .map(|(&player, _)| player)
            .collect();
        if on.len() > 1 {
            let first = match (self.boats.get(&id), self.mobs.get(&id)) {
                (Some(boat), _) => boat.rider,
                (_, Some(m)) => m
                    .horse
                    .as_ref()
                    .and_then(|h| h.rider)
                    .or_else(|| happy_ghasts::pilot(m)),
                _ => None,
            };
            on.sort_unstable_by_key(|&player| (Some(player) != first, player));
        }
        on
    }

    /// A player or entity sent here by another dimension.
    pub(super) fn player_comes(&mut self, arrival: Box<Arrival>) {
        self.receive(Party::Player(arrival));
    }

    pub(super) fn entity_comes(&mut self, traveller: Box<Traveller>) {
        self.receive(Party::Entity(traveller));
    }

    fn receive(&mut self, party: Party) {
        let ready = match &party {
            Party::Player(a) => match a.via {
                Via::NetherPortal => self.portal_exit_ready(a.player.pos),
                Via::EndPortal if self.dimension == Dimension::End => self.end_ready(),
                _ => true,
            },
            Party::Entity(t) => match t.way {
                Way::Portal { near, .. } => self.portal_exit_ready(near),
                Way::End => self.end_ready(),
                Way::To(pos) => self.ready_at(pos),
            },
        };
        if ready {
            self.let_in(party);
        } else {
            self.crossing.waiting.push(party);
        }
    }

    fn let_in(&mut self, party: Party) {
        match party {
            Party::Player(a) => self.arrive(*a),
            Party::Entity(t) => self.entity_arrives(*t),
        }
    }

    /// Whether the chunk at `pos` is in memory, asking for it if it is not.
    fn ready_at(&mut self, pos: [f64; 3]) -> bool {
        let (cx, cz) = cell_of(pos).chunk();
        self.crossing.hold((cx, cz), self.now());
        self.ensure_chunk(cx, cz)
    }

    fn end_ready(&mut self) -> bool {
        if self.dimension != Dimension::End {
            return self.ready_at(self.spawn);
        }
        // The platform reaches over a chunk border.
        let mut ready = true;
        for (x, z) in [(98.0, -2.0), (98.0, 2.0), (102.0, -2.0), (102.0, 2.0)] {
            ready &= self.ready_at([x, 49.0, z]);
        }
        ready
    }

    /// Puts an entity from another dimension into this one.
    pub(super) fn entity_arrives(&mut self, t: Traveller) {
        let mut turn = false;
        let pos = match t.way {
            Way::Portal { near, entry } => {
                let gate = self.portal_exit(near, entry.along_x);
                turn = turns(entry, gate);
                let pos = gate.exit(entry, t.size);
                if self.box_fits(t.size.0, t.size.1, pos) {
                    pos
                } else {
                    gate.exit(entry.centred(), t.size)
                }
            }
            Way::End if self.dimension == Dimension::End => self.end_platform(),
            Way::End => self.spawn,
            Way::To(pos) => pos,
        };
        let chunk = cell_of(pos).chunk();
        for dx in -1..=1 {
            for dz in -1..=1 {
                let c = (chunk.0 + dx, chunk.1 + dz);
                self.crossing.hold(c, self.now());
                self.ensure_chunk(c.0, c.1);
            }
        }
        self.chunk(chunk.0, chunk.1);
        self.mob_chunks.insert(chunk);
        let Some(id) = self.unpack(t.id, t.cargo, pos, turn) else {
            // Whatever became of it, the players on it are not lost.
            for rider in t.riders {
                self.arrive_at(rider, Some(pos));
            }
            return;
        };
        if !t.tags.is_empty() {
            self.crossing.tags.insert(id, t.tags);
        }
        if let Some(icon) = t.icon {
            self.crossing.icons.insert(id, icon);
        }
        if t.lead {
            if let Some(lead) = ItemInfo::id_of("minecraft:lead") {
                // It lies in the portal, and must not go straight back through it.
                let at = [pos[0], pos[1] + 0.5, pos[2]];
                let item = self.spawn_item(Stack::new(lead, 1), at, [0.0, 0.2, 0.0], LEAD_DELAY);
                self.crossing.rest(item, ENTITY_COOLDOWN);
            }
        }
        self.crossing.rest(id, t.cooldown);
        if let Some(tnt) = self.tnt.get_mut(&id) {
            tnt.spares_portals |= matches!(t.way, Way::Portal { .. });
        }
        for mut rider in t.riders {
            let player = rider.id;
            if turn {
                rider.player.yaw += 90.0;
            }
            self.arrive_at(rider, Some(pos));
            self.sit_again(player, id);
        }
    }

    /// Seats a player who came along on the vehicle or mount `id` on it.
    pub(super) fn sit_again(&mut self, player: i32, id: i32) {
        // They hold on, whatever keys they press.
        let sneaking = match self.players.get_mut(&player) {
            Some(p) if p.alive => std::mem::take(&mut p.sneaking),
            _ => return,
        };
        let packet = if let Some(boat) = self.boats.get_mut(&id) {
            if boat.rider.is_none() {
                boat.rider = Some(player);
            } else {
                boat.second = Some(player);
            }
            Some(boats::passengers(id, boat))
        } else if let Some(cart) = self.carts.get_mut(&id) {
            cart.rider = Some(player);
            Some(minecarts::passengers(id, cart.rider))
        } else {
            None
        };
        if let Some(packet) = packet {
            self.players.get_mut(&player).expect("checked").riding = Some(id);
            self.broadcast(packet, None);
        } else if let Some(m) = self.mobs.get(&id) {
            if m.kind == mobs::MobKind::HappyGhast {
                happy_ghasts::sit_again(self, player, id);
            } else if m.horse.as_ref().is_some_and(|h| h.rider.is_some()) {
                camels::sit_behind(self, player, id);
            } else {
                self.mount_horse(player, id);
            }
        }
        if let Some(p) = self.players.get_mut(&player) {
            p.sneaking = sneaking;
        }
    }

    /// Brings `cargo` into the world at `pos`. Returns its entity ID.
    fn unpack(&mut self, id: i32, cargo: Cargo, pos: [f64; 3], turn: bool) -> Option<i32> {
        let spin = |vel: &mut [f64; 3]| {
            if turn {
                *vel = turned(*vel);
            }
        };
        let mut shown: Vec<Writer> = Vec::new();
        match cargo {
            Cargo::Saved(mut nbt) => {
                move_saved(&mut nbt, pos, turn);
                let chunk = cell_of(pos).chunk();
                return self
                    .bring_cart(&nbt, chunk)
                    .or_else(|| self.bring_boat(&nbt, chunk))
                    .or_else(|| {
                        let id = self.load_mob(&nbt, chunk)?;
                        let vel = triple_of(&nbt, "Motion").unwrap_or_default();
                        self.mobs.get_mut(&id)?.vel = vel;
                        Some(id)
                    });
            }
            // The clients who have the chunk are shown these by `track_ground_entities`.
            Cargo::Item(mut i) => {
                i.pos = pos;
                spin(&mut i.vel);
                i.viewers.clear();
                self.items.insert(id, i);
            }
            Cargo::Falling(mut f) => {
                f.pos = pos;
                spin(&mut f.vel);
                f.viewers.clear();
                self.falling_blocks.insert(id, f);
            }
            Cargo::Orb(mut o) => {
                o.pos = pos;
                spin(&mut o.vel);
                shown.extend(experience::spawn_saved(id, &o));
                self.orbs.insert(id, o);
            }
            Cargo::Arrow(mut a) => {
                a.pos = pos;
                spin(&mut a.vel);
                shown.extend(arrows::spawn_saved(id, &a));
                self.arrows.insert(id, a);
            }
            Cargo::Tnt(mut t) => {
                t.pos = pos;
                spin(&mut t.vel);
                shown.extend(tnt::spawn_packets(id, &t));
                self.tnt.insert(id, t);
            }
            Cargo::Thrown(mut t) => {
                t.pos = pos;
                spin(&mut t.vel);
                shown.push(thrown::spawn_packet(id, &t));
                shown.push(thrown::item_data(id, &t));
                self.thrown.insert(id, t);
            }
            Cargo::Fireball(mut f) => {
                f.pos = pos;
                spin(&mut f.vel);
                shown.push(fireballs::spawn_packet(id, &f));
                self.fireballs.insert(id, f);
            }
            Cargo::Rocket(mut r) => {
                r.pos = pos;
                spin(&mut r.vel);
                shown.extend(rockets::spawn_packets(id, &r));
                self.rockets.insert(id, r);
            }
            Cargo::Stand(mut s) => {
                s.pos = pos;
                if turn {
                    s.yaw = (s.yaw + 90.0).rem_euclid(360.0);
                }
                shown.extend(armor_stands::spawn_packets(id, &s));
                self.armor_stands.insert(id, s);
            }
        }
        for packet in shown {
            self.broadcast(packet, None);
        }
        Some(id)
    }

    /// The server stops: nobody leaves this world from now on, which the others are
    /// told, and it saves once none of them can send anybody either. `done` is answered
    /// then.
    pub(super) fn begin_stopping(&mut self, done: Option<oneshot::Sender<()>>) {
        let new = self.crossing.stop.is_none();
        let (since, open) = (self.now(), self.links.keys().copied().collect());
        let stop = self.crossing.stop.get_or_insert_with(|| Stop {
            since,
            open,
            done: Vec::new(),
            saved: false,
        });
        stop.done.extend(done);
        if new {
            let from = self.dimension;
            let others: Vec<Dimension> = self.links.keys().copied().collect();
            for to in others {
                self.post(to, Event::Stopping { from, done: None });
            }
        }
        self.finish_if_alone();
    }

    /// Another dimension stopped sending anybody.
    pub(super) fn stopped_sending(&mut self, from: Dimension, done: Option<oneshot::Sender<()>>) {
        self.begin_stopping(done);
        if let Some(stop) = &mut self.crossing.stop {
            stop.open.remove(&from);
        }
        self.finish_if_alone();
    }

    fn finish_if_alone(&mut self) {
        let stop = self.crossing.stop.as_ref();
        if stop.is_some_and(|s| s.open.is_empty() || s.saved) {
            self.finish_stopping();
        }
    }

    fn finish_stopping(&mut self) {
        let Some(stop) = &mut self.crossing.stop else {
            return;
        };
        let done = std::mem::take(&mut stop.done);
        if !std::mem::replace(&mut stop.saved, true) {
            // Whoever still waits for a chunk gets it now.
            for party in std::mem::take(&mut self.crossing.waiting) {
                self.let_in(party);
            }
            self.shutdown();
        }
        for done in done {
            let _ = done.send(());
        }
    }
}

const BOAT_SIZE: (f64, f64) = (boats::BOAT_WIDTH, boats::BOAT_HEIGHT);
const CART_SIZE: (f64, f64) = (0.98, 0.7);

/// Changes where a saved entity and all on it are, turning them if need be.
fn move_saved(nbt: &mut Compound, pos: [f64; 3], turn: bool) {
    nbt.insert("Pos", doubles(pos));
    nbt.remove(COOLDOWN_KEY);
    if turn {
        if let Some(vel) = triple_of(nbt, "Motion") {
            nbt.insert("Motion", doubles(turned(vel)));
        }
        if let Some(&[Tag::Float(yaw), Tag::Float(pitch)]) = nbt.list("Rotation") {
            let yaw = (yaw + 90.0).rem_euclid(360.0);
            nbt.insert("Rotation", vec![Tag::Float(yaw), Tag::Float(pitch)]);
        }
    }
    let Some(riders) = nbt.list("Passengers").map(<[Tag]>::to_vec) else {
        return;
    };
    let moved: Vec<Tag> = riders
        .into_iter()
        .map(|rider| match rider {
            Tag::Compound(mut c) => {
                move_saved(&mut c, pos, turn);
                Tag::Compound(c)
            }
            other => other,
        })
        .collect();
    nbt.insert("Passengers", moved);
}

impl Shares for Crossings {
    /// What belongs to entities goes with them; the traffic stays.
    fn share(&mut self, route: &Route) -> Vec<Self> {
        let rests = share_map(&mut self.rests, route, |&id, _| route.entity(id));
        let tags = share_map(&mut self.tags, route, |&id, _| route.entity(id));
        let icons = share_map(&mut self.icons, route, |&id, _| route.entity(id));
        let maps = rests.into_iter().zip(tags).zip(icons);
        maps.map(|((rests, tags), icons)| Self {
            rests,
            tags,
            icons,
            ..Self::default()
        })
        .collect()
    }

    fn rejoin(&mut self, part: Self) {
        self.rests.extend(part.rests);
        self.tags.extend(part.tags);
        self.icons.extend(part.icons);
        self.kept.extend(part.kept);
        self.waiting.extend(part.waiting);
    }
}
