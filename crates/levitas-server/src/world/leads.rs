//! Leads and leash knots, following the Minecraft Wiki (Lead, and its "Leash knot"
//! section).
//!
//! - Using a lead on a leashable mob (the wiki's list; wolves, nautiluses and zombie
//!   nautiluses only while not hostile) ties it to the player; each mob takes a lead of
//!   its own, used up outside creative. Clients draw the lead from the Link Entities
//!   packet, sent again to every player who starts seeing the mob.
//! - A leashed mob stays near its holder: beyond 6 blocks (10 for a happy ghast) it
//!   walks back and is pulled along, the harder the further; beyond 12 blocks (16 for a
//!   happy ghast) the lead snaps and drops.
//! - Using any fence while holding leashed mobs within 7 blocks of it ties them to a
//!   leash knot on that fence. Using the knot ties the player's mobs to it as well, or,
//!   if the player holds none, hands all the mobs tied there to the player. Hitting the
//!   knot, or the fence going away, unties everything on it.
//! - Using a leashed mob again (held by this player, a knot or another mob) takes the
//!   lead off; a mob tied to a knot or a mob is untied only with an empty hand, so it can still be fed,
//!   sheared or ridden. Using a lead on a mob someone else leads snaps that lead and
//!   leashes the mob to the player. A lead taken off or broken drops at the mob, except
//!   that taking one off in creative drops nothing. A mob that dies or vanishes drops its
//!   lead; so does one whose holder leaves or dies.
//! - Shears used on a leashed mob, or on a mob holding leads, cut all its leads, which
//!   drop (Shears, "Shearing mobs"); used on a knot they untie it, as hitting it does.
//!   Cutting takes precedence over shearing wool or a harness, and wears the shears.
//! - Mobs can hold leads too: sneaking and using a leashable mob while leading others
//!   ties those to it (not to itself, nor in a loop). A ghastling holds none. Such a
//!   lead reaches as far as a player's, and snaps or drops as theirs does; while a
//!   happy ghast holds any, its "is leash holder" flag is set, and its leads hang from
//!   its underside. A holder whose chunk unloads is waited for as a saved one is.
//! - Boats, rafts and boats with chests are leashed, tied and cut as mobs are, and hold
//!   leads as mobs do (Lead, "Leashing mobs"; Boat, "Lead"); `towing.rs` pulls them, and
//!   hangs them and mobs too big for one below a happy ghast. Using a boat tied to a
//!   fence or a mob without a lead gets in it as usual.
//! - A mob put on a lead gets out of its boat or minecart, and one that gets in a boat
//!   or minecart loses its lead (Riding).
//! - A player using a firework rocket while gliding loses all the leads they hold, and
//!   a projectile that hits a knot unties it.
//! - A wandering trader holds its llamas on real leads: those drop when either dies,
//!   when they get too far apart, when the llama is sheared off, or when either gets in
//!   a boat. The llama then no longer leaves with the trader (Trader Llama).
//! - A mob led by a player who goes to another dimension stays on its lead until they
//!   come back. When a player logs out, what they lead leaves the world with them, and
//!   is back once they are; until then it is saved with the chunk it was in.
//! - Camel husks, zombie horses and zombie nautiluses cannot be leashed while a mob
//!   rides them.
//! - A trader llama leashed by a player leaves its wandering trader and no longer
//!   despawns with it (Trader Llama, "Despawning").
//! - Saved as vanilla: the mob's `leash` tag holds its holder's UUID (`{UUID: [I; ..]}`,
//!   a player's or a mob's) or, for a knot, the fence's position as an int array.
//!   Knots are saved with their chunk as `minecraft:leash_knot` entities. A mob whose holder cannot be found within
//!   5 seconds of loading drops its lead; one tied to a fence gets a knot there again,
//!   or drops its lead if the fence is gone. A trader llama saved on its wandering
//!   trader's lead follows that trader again.

use levitas_world::hash::{HashMap, HashSet};

use levitas_nbt::{Compound, Tag};
use levitas_registry::{block_has_tag, entity_type};

use super::mobs::{Mob, MobKind};
use super::regions::{share_map, share_set, Route, Shares};
use super::saved_entities::{doubles, triple_of, uuid_ints, uuid_of};
use super::*;

/// Where the module keeps its knots in `World::kin_state`.
const STATE_KEY: &str = "leads";
/// Beyond this a leashed mob heads back to its holder (a happy ghast's is longer).
const FREE: f64 = 6.0;
const HAPPY_GHAST_FREE: f64 = 10.0;
/// Beyond this the lead snaps.
const BREAK: f64 = 12.0;
const HAPPY_GHAST_BREAK: f64 = 16.0;
/// How far from a fence a player's leashed mobs may be to be tied to it.
const TIE_RANGE: f64 = 7.0;
/// How far away a player can use a boat.
const BOAT_REACH: f64 = 6.0;
/// Ticks a loaded mob waits for its holder to turn up before dropping its lead.
const HOLDER_WAIT_TICKS: u32 = 100;
/// In place of the ticks waited: the holder is a player in another dimension, whose
/// return is waited for as long as it takes.
const AWAY: u32 = u32::MAX;
/// Ticks between looks at whether a missing holder is a player who is not here.
const LOOK_EVERY: u32 = 20;
/// A mob tied to a fence tends to stay this close to it.
const FENCE_ROAM: f64 = 5.0;
/// The strongest pull a stretched lead gives in one tick, in blocks per tick.
const MAX_PULL: f64 = 0.4;
/// A knot sits this high in its fence block, and is this wide and tall.
const KNOT_HEIGHT: f64 = 0.375;
const KNOT_SIZE: (f64, f64) = (0.375, 0.5);
/// How far around a knot a projectile still hits it.
const SHOT_MARGIN: f64 = 0.15;

/// What holds a leashed mob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leash {
    /// A player, by entity ID, and their UUID (what is saved).
    Player { id: i32, uuid: u128 },
    /// A leash knot, by entity ID, on the fence at `pos`.
    Knot { id: i32, pos: BlockPos },
    /// Another mob or a boat, by entity ID, and its UUID (what is saved).
    Mob { id: i32, uuid: u128 },
    /// As read from a save, until the holder is found: an entity by UUID, with the
    /// ticks waited for it so far ([`AWAY`] for a player in another dimension)...
    Uuid { uuid: u128, waited: u32 },
    /// ... or the fence a knot ties it to.
    Fence(BlockPos),
}

impl Leash {
    /// The holder's entity ID, once known.
    pub(super) fn holder(self) -> Option<i32> {
        match self {
            Leash::Player { id, .. } | Leash::Knot { id, .. } | Leash::Mob { id, .. } => Some(id),
            _ => None,
        }
    }
}

/// A leash knot on a fence.
pub struct Knot {
    pub pos: BlockPos,
    uuid: u128,
}

impl Knot {
    pub fn chunk(&self) -> (i32, i32) {
        self.pos.chunk()
    }

    fn centre(&self) -> [f64; 3] {
        let p = self.pos;
        [
            f64::from(p.x) + 0.5,
            f64::from(p.y) + KNOT_HEIGHT,
            f64::from(p.z) + 0.5,
        ]
    }

    pub fn to_nbt(&self) -> Compound {
        let p = self.pos;
        Compound::new()
            .with("id", "minecraft:leash_knot")
            .with("UUID", uuid_ints(self.uuid))
            .with("Pos", doubles(self.centre()))
            .with("Motion", doubles([0.0; 3]))
            .with("Rotation", vec![Tag::Float(0.0), Tag::Float(0.0)])
            .with("block_pos", vec![p.x, p.y, p.z])
    }

    pub fn from_nbt(nbt: &Compound) -> Option<Knot> {
        if nbt.str("id")? != "minecraft:leash_knot" {
            return None;
        }
        let pos = match nbt.int_array("block_pos") {
            Some(&[x, y, z]) => BlockPos::new(x, y, z),
            _ => {
                let at = triple_of(nbt, "Pos")?;
                BlockPos::new(
                    at[0].floor() as i32,
                    at[1].floor() as i32,
                    at[2].floor() as i32,
                )
            }
        };
        let uuid = nbt.int_array("UUID").and_then(uuid_of).unwrap_or(0);
        Some(Knot { pos, uuid })
    }
}

/// The knots in the world, and the leashed mobs with where each was seen last (the
/// index the tick walks, and how it tells that one vanished).
#[derive(Default)]
pub(super) struct Leads {
    knots: HashMap<i32, Knot>,
    leashed: HashMap<i32, [f64; 3]>,
    /// The goal each mob pulled by its lead last had its path worked out for.
    goals: HashMap<i32, BlockPos>,
    /// The happy ghasts shown holding leads.
    ghast_holders: HashSet<i32>,
    /// What left the world with the player who led it.
    away: Vec<Stowed>,
}

/// A mob or boat out of the world while the player leading it is logged out.
struct Stowed {
    player: u128,
    chunk: (i32, i32),
    nbt: Compound,
}

fn state(w: &World) -> Option<&Leads> {
    w.kin_state
        .get(STATE_KEY)
        .and_then(|s| s.downcast_ref::<Leads>())
}

fn state_mut(w: &mut World) -> &mut Leads {
    let entry = w
        .kin_state
        .entry(STATE_KEY)
        .or_insert_with(|| Box::new(Leads::default()));
    if !entry.is::<Leads>() {
        *entry = Box::new(Leads::default());
    }
    entry
        .downcast_mut::<Leads>()
        .expect("just made sure it is one")
}

/// Whether a lead can be put on this mob (the wiki's list).
pub fn leashable(mob: &Mob) -> bool {
    use MobKind::*;
    match mob.kind {
        Allay | Armadillo | Axolotl | Bee | Camel | Cat | Chicken | CopperGolem | Cow | Dolphin
        | Donkey | Fox | Frog | GlowSquid | Goat | HappyGhast | Hoglin | Horse | IronGolem
        | Llama | Mooshroom | Mule | Ocelot | Parrot | Pig | PolarBear | Rabbit | Sheep
        | SkeletonHorse | Sniffer | SnowGolem | Squid | Strider | SulfurCube | TraderLlama
        | Zoglin => true,
        // Only while no (hostile) mob rides them.
        CamelHusk | ZombieHorse => !super::jockeys::has_riders(mob),
        // Only while not hostile.
        Wolf | Nautilus => mob.anger == 0 && mob.hunting.is_none(),
        ZombieNautilus => {
            mob.anger == 0 && mob.hunting.is_none() && !super::jockeys::has_riders(mob)
        }
        _ => false,
    }
}

/// Whether other mobs' leads can be tied to this mob: any leashable mob but a
/// ghastling.
fn can_hold(mob: &Mob) -> bool {
    match mob.kind {
        MobKind::HappyGhast => mob.age >= 0,
        MobKind::CamelHusk | MobKind::ZombieHorse => true,
        _ => leashable(mob),
    }
}

/// Where a mob holds the leads tied to it: a happy ghast under its body, others
/// halfway up.
fn hold_point(mob: &Mob) -> [f64; 3] {
    let up = if mob.kind == MobKind::HappyGhast {
        0.0
    } else {
        mob.size().1 * 0.5
    };
    [mob.pos[0], mob.pos[1] + up, mob.pos[2]]
}

fn reach_of(kind: MobKind) -> (f64, f64) {
    if kind == MobKind::HappyGhast {
        (HAPPY_GHAST_FREE, HAPPY_GHAST_BREAK)
    } else {
        (FREE, BREAK)
    }
}

/// Whether a player uses up leads, and gets them back when they come off: everyone but
/// creative players (adventure ones too).
fn pays(p: &Player) -> bool {
    p.mode != GAME_MODE_CREATIVE
}

fn holds_lead(stack: Stack) -> bool {
    stack.info().is_some_and(|i| i.name == "minecraft:lead")
}

fn holds_shears(stack: Stack) -> bool {
    stack.info().is_some_and(|i| i.name == "minecraft:shears")
}

fn chunk_of(at: [f64; 3]) -> (i32, i32) {
    (
        (at[0].floor() as i32).div_euclid(16),
        (at[2].floor() as i32).div_euclid(16),
    )
}

/// The block someone standing at `at` has their feet in.
fn feet_of(at: [f64; 3]) -> BlockPos {
    BlockPos::new(
        at[0].floor() as i32,
        (at[1] + 0.01).floor() as i32,
        at[2].floor() as i32,
    )
}

/// How far apart two block positions are, block by block.
fn blocks_apart(a: BlockPos, b: BlockPos) -> i32 {
    (a.x - b.x).abs() + (a.y - b.y).abs() + (a.z - b.z).abs()
}

fn is_fence(state: u16) -> bool {
    block_has_tag(state, "minecraft:fences")
}

/// The Link Entities packet: `mob` held by `holder`, or let go (-1).
pub(super) fn link(mob: i32, holder: i32) -> Writer {
    Writer::packet(clientbound::SET_ENTITY_LINK)
        .i32(mob)
        .i32(holder)
}

fn knot_spawn(id: i32, knot: &Knot) -> Writer {
    let at = knot.centre();
    Writer::packet(clientbound::ADD_ENTITY)
        .varint(id)
        .uuid(knot.uuid)
        .varint(entity_type::LEASH_KNOT)
        .f64(at[0])
        .f64(at[1])
        .f64(at[2])
        .lp_vec3([0.0, 0.0, 0.0])
        .u8(0)
        .u8(0)
        .u8(0)
        .varint(0)
}

/// Entity data showing a new viewer what holds the mob (sent after its spawn), and
/// that a happy ghast holds leads.
pub(super) fn spawn_extras(id: i32, mob: &Mob) -> Vec<Writer> {
    let mut out: Vec<Writer> = mob
        .leash
        .and_then(Leash::holder)
        .map(|holder| link(id, holder))
        .into_iter()
        .collect();
    if mob.kind == MobKind::HappyGhast && mob.leash_holder {
        out.push(holder_data(id, true));
    }
    out
}

fn holder_data(id: i32, holds: bool) -> Writer {
    super::happy_ghasts::bool_data(id, super::happy_ghasts::DATA_LEASH_HOLDER, holds)
}

pub(super) fn write_nbt(mob: &Mob, nbt: &mut Compound) {
    write_leash(mob.leash, nbt);
}

/// The `leash` tag of a mob or a boat.
pub(super) fn write_leash(leash: Option<Leash>, nbt: &mut Compound) {
    match leash {
        Some(Leash::Player { uuid, .. } | Leash::Mob { uuid, .. } | Leash::Uuid { uuid, .. }) => {
            nbt.insert("leash", Compound::new().with("UUID", uuid_ints(uuid)));
        }
        Some(Leash::Knot { pos, .. } | Leash::Fence(pos)) => {
            nbt.insert("leash", vec![pos.x, pos.y, pos.z]);
        }
        None => {}
    }
}

pub(super) fn read_nbt(mob: &mut Mob, nbt: &Compound) {
    mob.leash = read_leash(nbt);
}

pub(super) fn read_leash(nbt: &Compound) -> Option<Leash> {
    if let Some(&[x, y, z]) = nbt.int_array("leash") {
        Some(Leash::Fence(BlockPos::new(x, y, z)))
    } else {
        nbt.compound("leash")
            .and_then(|c| c.int_array("UUID"))
            .and_then(uuid_of)
            .map(|uuid| Leash::Uuid { uuid, waited: 0 })
    }
}

impl World {
    /// What holds the mob or boat `id` on a lead.
    fn leash_of(&self, id: i32) -> Option<Leash> {
        match self.mobs.get(&id) {
            Some(m) => m.leash,
            None => self.boats.get(&id)?.leash,
        }
    }

    pub(super) fn leash_holder(&self, id: i32) -> Option<i32> {
        self.leash_of(id)?.holder()
    }

    /// Where the mob or boat `id` is.
    fn led_pos(&self, id: i32) -> Option<[f64; 3]> {
        match self.mobs.get(&id) {
            Some(m) => Some(m.pos),
            None => self.boats.get(&id).map(|b| b.pos),
        }
    }

    /// Whether a trader llama is on a lead of someone other than a trader.
    pub(super) fn llama_led_away(&self, llama: &Mob) -> bool {
        match llama.leash {
            Some(Leash::Mob { id, .. }) => self
                .mobs
                .get(&id)
                .is_some_and(|m| m.kind != MobKind::WanderingTrader),
            leash => leash.is_some(),
        }
    }

    /// Adds a mob or boat that came with a lead (loaded from its chunk) to those the
    /// tick looks after.
    pub(super) fn track_leash(&mut self, id: i32) {
        if self.leash_of(id).is_some() {
            if let Some(pos) = self.led_pos(id) {
                state_mut(self).leashed.insert(id, pos);
            }
        }
    }

    /// Lets go of a lead that vanishes with its mob, so that nothing drops.
    pub(super) fn forget_lead(&mut self, id: i32) {
        if state(self).is_some_and(|s| s.leashed.contains_key(&id)) {
            state_mut(self).leashed.remove(&id);
        }
    }

    /// Ties a new wandering trader's llama to it.
    pub(super) fn leash_to_trader(&mut self, llama: i32, trader: i32) {
        if let Some(uuid) = self.mobs.get(&trader).map(|t| t.uuid) {
            self.leash_mob(llama, Leash::Mob { id: trader, uuid });
        }
    }

    /// Puts the mob or boat `mob` on a lead held by `holder`, telling its viewers. A mob
    /// gets out of the boat or minecart it sits in.
    fn leash_mob(&mut self, mob: i32, holder: Leash) {
        if let Some(boat) = self.boats.get_mut(&mob) {
            boat.leash = Some(holder);
            let pos = boat.pos;
            state_mut(self).leashed.insert(mob, pos);
            if let Some(h) = holder.holder() {
                self.broadcast(link(mob, h), None);
            }
            return;
        }
        self.take_out_of_vehicle(mob);
        let Some(m) = self.mobs.get_mut(&mob) else {
            return;
        };
        m.leash = Some(holder);
        if m.kind == MobKind::TraderLlama
            && holder.holder().is_some()
            && holder.holder() != m.leader
        {
            // Taken from its trader: it stays (Trader Llama, "Despawning").
            m.leader = None;
            m.persistent = true;
        }
        let pos = m.pos;
        state_mut(self).leashed.insert(mob, pos);
        if let Some(h) = holder.holder() {
            let m = self.mobs.get(&mob).expect("checked above");
            let viewers: Vec<i32> = m.viewers.iter().copied().collect();
            for v in viewers {
                self.send(v, link(mob, h));
            }
        }
    }

    /// Takes the lead off the mob or boat `mob`, dropping it as an item if `drop`.
    pub(super) fn unleash_mob(&mut self, mob: i32, drop: bool, sound: &str) {
        let pos = if let Some(boat) = self.boats.get_mut(&mob) {
            if boat.leash.take().is_none() {
                return;
            }
            let pos = boat.pos;
            self.broadcast(link(mob, -1), None);
            pos
        } else {
            let Some(m) = self.mobs.get_mut(&mob) else {
                return;
            };
            let Some(leash) = m.leash.take() else {
                return;
            };
            m.leash_pull = false;
            if m.kind == MobKind::TraderLlama && leash.holder() == m.leader {
                m.leader = None; // its trader's no more
            }
            if m.kind == MobKind::HappyGhast {
                super::happy_ghasts::lead_off(m);
            }
            let pos = m.pos;
            let viewers: Vec<i32> = m.viewers.iter().copied().collect();
            for v in viewers {
                self.send(v, link(mob, -1));
            }
            pos
        };
        let leads = state_mut(self);
        leads.leashed.remove(&mob);
        leads.goals.remove(&mob);
        self.play_sound_at(sound, pos, 1.0, 1.0, None);
        if drop {
            self.drop_lead(pos);
        }
    }

    fn drop_lead(&mut self, at: [f64; 3]) {
        if let Some(lead) = ItemInfo::id_of("minecraft:lead") {
            self.scatter_item([at[0], at[1] + 0.5, at[2]], Stack::new(lead, 1));
        }
    }

    /// Lets go of everything the mob, boat or player `holder` holds, the leads dropping
    /// if `drop`.
    pub(super) fn let_go_of_leads(&mut self, holder: i32, drop: bool) {
        for id in self.held_by(holder) {
            self.unleash_mob(id, drop, "minecraft:item.lead.untied");
        }
    }

    /// A gliding player used a firework rocket: all their leads come off.
    pub(super) fn rocket_breaks_leads(&mut self, player: i32) {
        let drop = self.players.get(&player).is_some_and(pays);
        self.let_go_of_leads(player, drop);
    }

    /// The mob `id` got in a boat or minecart: its lead drops, and those of a wandering
    /// trader's llamas unless they sit in there too.
    pub(super) fn got_in_vehicle(&mut self, id: i32) {
        self.unleash_mob(id, true, "minecraft:item.lead.untied");
        let Some(m) = self.mobs.get(&id) else {
            return;
        };
        if m.kind == MobKind::WanderingTrader {
            self.let_go_of_leads(id, true);
        }
    }

    /// The mobs and boats `holder` holds directly.
    fn held_by(&self, holder: i32) -> Vec<i32> {
        let Some(leads) = state(self) else {
            return Vec::new();
        };
        leads
            .leashed
            .keys()
            .copied()
            .filter(|&id| self.leash_of(id).and_then(Leash::holder) == Some(holder))
            .collect()
    }

    /// For a viewer just shown the mob `id`: the leads it holds. What is on them may have
    /// been in view all along, tied to a holder their client had forgotten.
    pub(super) fn held_links(&self, id: i32) -> Vec<Writer> {
        let held = self.held_by(id).into_iter();
        held.map(|led| link(led, id)).collect()
    }

    /// The mobs and boats just loaded whose saved holder is the mob or boat `holder`.
    fn waiting_for(&self, holder: i32) -> Vec<i32> {
        let by = match self.mobs.get(&holder) {
            Some(m) => Some(m.uuid),
            None => self.boats.get(&holder).map(|b| b.uuid()),
        };
        let leashed = state(self).into_iter().flat_map(|s| s.leashed.keys());
        leashed
            .copied()
            .filter(|&id| match self.leash_of(id) {
                Some(Leash::Uuid { uuid, .. }) => by == Some(uuid),
                _ => false,
            })
            .collect()
    }

    /// A player uses a boat with `hand`: leashing it, letting it go, cutting its leads or
    /// tying to it what they lead. Returns whether a lead was involved (they do not get
    /// in then).
    pub(super) fn use_lead_on_boat(&mut self, player: i32, target: i32, hand: i32) -> bool {
        let (Some(p), Some(boat)) = (self.players.get(&player), self.boats.get(&target)) else {
            return false;
        };
        let far = (0..3)
            .map(|i| (p.pos[i] - boat.pos[i]).powi(2))
            .sum::<f64>()
            > BOAT_REACH * BOAT_REACH;
        if !p.alive || far {
            return false;
        }
        let (at, leash) = (boat.pos, boat.leash);
        let slot = p.hand_slot(hand);
        let stack = p.inventory.slots[slot];
        let (drop, sneaking) = (pays(p), p.sneaking);
        let uuid = p.profile.uuid;
        if holds_shears(stack) && self.cut_leads(player, target, slot) {
            return true;
        }
        if sneaking && self.tie_to_mob(player, target) {
            return true;
        }
        match leash {
            Some(Leash::Player { id, .. }) if id == player => {
                self.unleash_mob(target, drop, "minecraft:item.lead.untied");
                return true;
            }
            _ if !holds_lead(stack) => return false,
            Some(_) => self.unleash_mob(target, true, "minecraft:item.lead.break"),
            None => {}
        }
        self.take_lead(player, slot);
        self.leash_mob(target, Leash::Player { id: player, uuid });
        self.play_sound_at("minecraft:item.lead.tied", at, 1.0, 1.0, None);
        true
    }

    /// A player uses `slot`'s item on a mob: leashing, unleashing or taking over its
    /// lead. Returns whether a lead was involved (nothing else happens then).
    pub(super) fn use_lead_on_mob(&mut self, player: i32, target: i32, slot: usize) -> bool {
        let (Some(p), Some(mob)) = (self.players.get(&player), self.mobs.get(&target)) else {
            return false;
        };
        let stack = p.inventory.slots[slot];
        let holding_lead = holds_lead(stack);
        let drop = pays(p);
        let uuid = p.profile.uuid;
        let sneaking = p.sneaking;
        let holdable = can_hold(mob);
        let to_player = Leash::Player { id: player, uuid };
        if holds_shears(stack) && self.cut_leads(player, target, slot) {
            return true;
        }
        if sneaking && holdable && self.tie_to_mob(player, target) {
            return true;
        }
        let Some(mob) = self.mobs.get(&target) else {
            return false;
        };
        match mob.leash {
            Some(Leash::Player { id, .. }) if id == player => {
                self.unleash_mob(target, drop, "minecraft:item.lead.untied");
                true
            }
            // With something in hand it is fed, sheared, ridden ... as usual. A trader's
            // llama takes shears, or a lead of one's own.
            Some(Leash::Knot { .. } | Leash::Mob { .. })
                if stack.is_empty() && mob.leader.is_none() =>
            {
                self.unleash_mob(target, drop, "minecraft:item.lead.untied");
                true
            }
            Some(_) if holding_lead => {
                // The old lead snaps; this player's takes its place.
                self.unleash_mob(target, true, "minecraft:item.lead.break");
                self.take_lead(player, slot);
                self.leash_mob(target, to_player);
                let at = self.mobs[&target].pos;
                self.play_sound_at("minecraft:item.lead.tied", at, 1.0, 1.0, None);
                true
            }
            Some(_) => false,
            None if holding_lead && leashable(mob) => {
                self.take_lead(player, slot);
                self.leash_mob(target, to_player);
                let at = self.mobs[&target].pos;
                self.play_sound_at("minecraft:item.lead.tied", at, 1.0, 1.0, None);
                true
            }
            None => false,
        }
    }

    /// Shears cut every lead on `target`, its own and those it holds. Returns whether
    /// there were any.
    fn cut_leads(&mut self, player: i32, target: i32, slot: usize) -> bool {
        let Some(p) = self.players.get(&player) else {
            return false;
        };
        let drop = pays(p);
        let survival = p.survival();
        let own = self.leash_of(target).is_some();
        let trader = self
            .mobs
            .get(&target)
            .is_some_and(|m| m.kind == MobKind::WanderingTrader);
        if trader {
            return false; // its llamas' leads are cut at the llamas
        }
        let held = self.held_by(target);
        if !own && held.is_empty() {
            return false;
        }
        for mob in held.into_iter().chain(own.then_some(target)) {
            self.unleash_mob(mob, drop, "minecraft:item.lead.untied");
        }
        if let Some(at) = self.led_pos(target) {
            self.play_sound_at("minecraft:item.shears.snip", at, 1.0, 1.0, None);
        }
        if survival {
            self.damage_item(player, slot, 1, ENTITY_EVENT_MAINHAND_BREAK);
        }
        true
    }

    /// Whether `mob` is among what holds `target`, directly or through other mobs.
    fn holds_through(&self, mob: i32, target: i32) -> bool {
        let mut at = target;
        for _ in 0..64 {
            match self.leash_of(at) {
                Some(Leash::Mob { id, .. }) if id == mob => return true,
                Some(Leash::Mob { id, .. }) => at = id,
                _ => return false,
            }
        }
        true // a chain this long: better not add to it
    }

    /// Ties the mobs and boats `player` leads to the mob or boat `target`. Returns
    /// whether there were any.
    fn tie_to_mob(&mut self, player: i32, target: i32) -> bool {
        let uuid = match self.mobs.get(&target) {
            Some(m) => Some(m.uuid),
            None => self.boats.get(&target).map(|b| b.uuid()),
        };
        let Some(uuid) = uuid else {
            return false;
        };
        let mobs: Vec<i32> = self
            .held_by(player)
            .into_iter()
            .filter(|&m| m != target && !self.holds_through(m, target))
            .collect();
        if mobs.is_empty() {
            return false;
        }
        for &mob in &mobs {
            self.leash_mob(mob, Leash::Mob { id: target, uuid });
        }
        if let Some(at) = self.led_pos(target) {
            self.play_sound_at("minecraft:item.lead.tied", at, 1.0, 1.0, None);
        }
        true
    }

    fn take_lead(&mut self, player: i32, slot: usize) {
        let Some(p) = self.players.get_mut(&player) else {
            return;
        };
        if pays(p) {
            p.inventory.take(slot, 1);
            let update = p.inventory.set_slot_packet(slot);
            self.send(player, update);
        }
    }

    /// The knot on the fence at `pos`, made if there is none.
    fn knot_at(&mut self, pos: BlockPos) -> i32 {
        if let Some((&id, _)) = state(self).and_then(|s| s.knots.iter().find(|(_, k)| k.pos == pos))
        {
            return id;
        }
        let uuid = (u128::from(self.rng.next_u64()) << 64) | u128::from(self.rng.next_u64());
        self.add_knot(Knot { pos, uuid })
    }

    fn add_knot(&mut self, knot: Knot) -> i32 {
        let id = next_entity_id();
        self.broadcast(knot_spawn(id, &knot), None);
        self.mob_chunks.insert(knot.chunk());
        state_mut(self).knots.insert(id, knot);
        id
    }

    fn remove_knot(&mut self, id: i32) -> Option<Knot> {
        let knot = state_mut(self).knots.remove(&id)?;
        self.broadcast(items::remove_entity(id), None);
        Some(knot)
    }

    /// Ties the mobs `player` leads within reach of `pos` to the knot there. Returns
    /// whether there were any.
    fn tie_to_fence(&mut self, player: i32, pos: BlockPos) -> bool {
        let centre = [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        ];
        let mobs: Vec<i32> = self
            .held_by(player)
            .into_iter()
            .filter(|&id| {
                self.led_pos(id).is_some_and(|at| {
                    (0..3).map(|i| (at[i] - centre[i]).powi(2)).sum::<f64>()
                        <= TIE_RANGE * TIE_RANGE
                })
            })
            .collect();
        if mobs.is_empty() {
            return false;
        }
        let knot = self.knot_at(pos);
        for mob in mobs {
            self.leash_mob(mob, Leash::Knot { id: knot, pos });
        }
        self.play_sound_at("minecraft:item.lead.tied", centre, 1.0, 1.0, None);
        true
    }

    /// A player uses a block: on a fence, their leashed mobs are tied to it. Returns
    /// whether that happened.
    pub(super) fn use_fence(&mut self, player: i32, pos: BlockPos, state: u16) -> bool {
        // Sneaking with something in hand uses the item instead (a lead still ties).
        let uses = self.players.get(&player).is_some_and(|p| {
            let stack = p.inventory.slots[p.hand_slot(0)];
            p.alive && (!p.sneaking || stack.is_empty() || holds_lead(stack))
        });
        uses && is_fence(state) && self.tie_to_fence(player, pos)
    }

    /// A player uses an entity: a knot takes the player's mobs, or gives its own to a
    /// player who leads none. Returns whether `target` is a knot.
    pub(super) fn use_knot(&mut self, player: i32, target: i32) -> bool {
        let Some(knot) = state(self).and_then(|s| s.knots.get(&target)) else {
            return false;
        };
        let pos = knot.pos;
        let near = self
            .players
            .get(&player)
            .is_some_and(|p| super::hanging::reaches(p, knot.centre()));
        if !near {
            return true;
        }
        // Shears untie it, as a hit does.
        let (slot, shears, drop, survival) = {
            let p = &self.players[&player];
            let slot = p.hand_slot(0);
            (
                slot,
                holds_shears(p.inventory.slots[slot]),
                pays(p),
                p.survival(),
            )
        };
        if shears {
            let centre = knot.centre();
            self.break_knot(target, drop);
            self.play_sound_at("minecraft:item.shears.snip", centre, 1.0, 1.0, None);
            if survival {
                self.damage_item(player, slot, 1, ENTITY_EVENT_MAINHAND_BREAK);
            }
            return true;
        }
        if self.tie_to_fence(player, pos) {
            return true;
        }
        let uuid = self.players[&player].profile.uuid;
        let tied = self.held_by(target);
        for &mob in &tied {
            self.leash_mob(mob, Leash::Player { id: player, uuid });
        }
        if !tied.is_empty() {
            let at = self.players[&player].pos;
            self.play_sound_at("minecraft:item.lead.untied", at, 1.0, 1.0, None);
        }
        self.remove_knot(target);
        true
    }

    /// A player hits an entity: a knot unties all its mobs and goes. Returns whether
    /// `target` is a knot.
    pub(super) fn hit_knot(&mut self, attacker: i32, target: i32) -> bool {
        let Some(centre) = state(self).and_then(|s| s.knots.get(&target).map(Knot::centre)) else {
            return false;
        };
        let Some(p) = self
            .players
            .get(&attacker)
            .filter(|p| super::hanging::reaches(p, centre))
        else {
            return true; // out of reach, or dead
        };
        let drop = pays(p);
        self.break_knot(target, drop);
        true
    }

    /// A projectile at `at`: a knot there comes undone, its leads dropping. Returns
    /// whether it hit one.
    pub(super) fn shoot_knot(&mut self, at: [f64; 3]) -> bool {
        let hit = state(self).and_then(|s| {
            s.knots.iter().find_map(|(&id, k)| {
                let c = k.centre();
                let beside = KNOT_SIZE.0 / 2.0 + SHOT_MARGIN;
                let up = at[1] - c[1];
                ((at[0] - c[0]).abs() <= beside
                    && (at[2] - c[2]).abs() <= beside
                    && (-SHOT_MARGIN..=KNOT_SIZE.1 + SHOT_MARGIN).contains(&up))
                .then_some(id)
            })
        });
        if let Some(id) = hit {
            self.break_knot(id, true);
        }
        hit.is_some()
    }

    pub(super) fn break_knot(&mut self, id: i32, drop: bool) {
        for mob in self.held_by(id) {
            self.unleash_mob(mob, drop, "minecraft:item.lead.untied");
        }
        if let Some(knot) = self.remove_knot(id) {
            self.play_sound_at("minecraft:item.lead.untied", knot.centre(), 1.0, 1.0, None);
        }
    }

    /// Once a tick: knots lose their fences, loaded leads find their holders, and
    /// leashed mobs are kept near what holds them. Only the leashed mobs are looked at.
    pub(super) fn tick_leads(&mut self) {
        if state(self).is_none_or(|s| {
            s.leashed.is_empty()
                && s.knots.is_empty()
                && s.ghast_holders.is_empty()
                && s.away.is_empty()
        }) {
            return; // nothing on a lead, no knots, no happy ghast shown holding leads
        }
        self.bring_back_led();
        // Knots whose fence is gone break.
        let fenceless: Vec<i32> = state(self)
            .map(|s| {
                s.knots
                    .iter()
                    .filter(|(_, k)| self.loaded_state(k.pos).is_some_and(|s| !is_fence(s)))
                    .map(|(&id, _)| id)
                    .collect()
            })
            .unwrap_or_default();
        for id in fenceless {
            self.break_knot(id, true);
        }

        let leashed: Vec<(i32, [f64; 3])> = state(self)
            .map(|s| s.leashed.iter().map(|(&id, &at)| (id, at)).collect())
            .unwrap_or_default();
        for (id, at) in leashed {
            // Taken out of the world meanwhile along with what held it.
            if !state(self).is_some_and(|s| s.leashed.contains_key(&id)) {
                continue;
            }
            let Some(now) = self.led_pos(id) else {
                // Gone without being unloaded (into a hive, converted away, ...): the
                // lead drops where it was. One unloaded with its chunk comes back with it.
                let leads = state_mut(self);
                leads.leashed.remove(&id);
                leads.goals.remove(&id);
                if self.chunks.contains_key(&chunk_of(at)) {
                    self.drop_lead(at);
                }
                continue;
            };
            if self.leash_of(id).is_none() {
                state_mut(self).leashed.remove(&id);
                continue;
            }
            if self.chunks.contains_key(&chunk_of(now)) {
                self.tick_leashed(id);
            }
            self.track_leash(id);
        }

        self.show_ghast_holders();

        // Knots with nothing tied to them go.
        let mut used = HashSet::default();
        let mut fences = HashSet::default();
        for id in state(self).into_iter().flat_map(|s| s.leashed.keys()) {
            match self.leash_of(*id) {
                Some(Leash::Knot { id: knot, .. }) => {
                    used.insert(knot);
                }
                Some(Leash::Fence(pos)) => {
                    fences.insert(pos);
                }
                _ => {}
            }
        }
        let empty: Vec<i32> = state(self)
            .map(|s| {
                s.knots
                    .iter()
                    .filter(|&(id, k)| {
                        self.chunks.contains_key(&k.chunk())
                            && !used.contains(id)
                            && !fences.contains(&k.pos)
                    })
                    .map(|(&id, _)| id)
                    .collect()
            })
            .unwrap_or_default();
        for id in empty {
            self.remove_knot(id);
        }
    }

    fn tick_leashed(&mut self, id: i32) {
        let Some(leash) = self.leash_of(id) else {
            return;
        };
        let kind = self.mobs.get(&id).map(|m| m.kind);
        if self.mobs.get(&id).is_some_and(|m| !m.alive()) {
            self.unleash_mob(id, true, "minecraft:item.lead.untied");
            return;
        }
        // Holders of loaded leads.
        let leash = match leash {
            Leash::Uuid { uuid, waited } => {
                let found = self
                    .players
                    .iter()
                    .find(|(_, p)| p.alive && p.profile.uuid == uuid)
                    .map(|(&pid, _)| pid);
                let look = found.is_none()
                    && if waited == AWAY {
                        self.tick.is_multiple_of(u64::from(LOOK_EVERY))
                    } else {
                        waited.is_multiple_of(LOOK_EVERY)
                    };
                // A mob or boat holding it (looked for now and then: it takes a walk
                // over all of them).
                let by_mob = if look && waited != AWAY {
                    let boat = self.boats.iter().find(|(_, b)| b.uuid() == uuid);
                    boat.map(|(&hid, _)| (hid, None)).or_else(|| {
                        self.mobs
                            .iter()
                            .find(|(_, m)| m.uuid == uuid && m.alive())
                            .map(|(&hid, m)| (hid, Some(m.kind)))
                    })
                } else {
                    None
                };
                // A player who is in another dimension is waited for; one who is logged
                // out takes it out of the world.
                if look && by_mob.is_none() {
                    if self.tab.has(uuid) {
                        self.set_leash(id, Leash::Uuid { uuid, waited: AWAY });
                        return;
                    }
                    if self.player_known(uuid) && self.stow_led(uuid, id) {
                        return;
                    }
                }
                match (found, by_mob) {
                    (Some(pid), _) => {
                        let holder = Leash::Player { id: pid, uuid };
                        self.leash_mob(id, holder);
                        holder
                    }
                    (None, Some((hid, by))) => {
                        if by == Some(MobKind::WanderingTrader)
                            && kind == Some(MobKind::TraderLlama)
                        {
                            // Back with its trader.
                            let m = self.mobs.get_mut(&id).expect("has a kind");
                            m.leader = Some(hid);
                        }
                        let holder = Leash::Mob { id: hid, uuid };
                        self.leash_mob(id, holder);
                        holder
                    }
                    (None, None) if waited == AWAY => return,
                    (None, None) if waited >= HOLDER_WAIT_TICKS => {
                        self.unleash_mob(id, true, "minecraft:item.lead.break");
                        return;
                    }
                    (None, None) => {
                        let waited = waited + 1;
                        self.set_leash(id, Leash::Uuid { uuid, waited });
                        return;
                    }
                }
            }
            Leash::Fence(pos) => match self.loaded_state(pos) {
                None => return, // its chunk is not loaded yet
                Some(s) if is_fence(s) => {
                    let knot = self.knot_at(pos);
                    let holder = Leash::Knot { id: knot, pos };
                    self.leash_mob(id, holder);
                    holder
                }
                Some(_) => {
                    self.unleash_mob(id, true, "minecraft:item.lead.break");
                    return;
                }
            },
            held => held,
        };
        // Where the lead is held, and the block to walk back to (the holder's feet).
        let mut ghast = None;
        let at = match leash {
            Leash::Player { id: pid, .. } => self
                .players
                .get(&pid)
                .filter(|p| p.takes_part())
                .map(|p| ([p.pos[0], p.pos[1] + 1.0, p.pos[2]], feet_of(p.pos))),
            Leash::Knot { id: knot, pos } => state(self)
                .and_then(|s| s.knots.get(&knot))
                .map(|k| (k.centre(), pos)),
            Leash::Mob { id: hid, uuid } => match self.mobs.get(&hid) {
                Some(h) if h.alive() => {
                    ghast = (h.kind == MobKind::HappyGhast).then_some(h.yaw);
                    Some((hold_point(h), feet_of(h.pos)))
                }
                Some(_) => None,
                None => match self.boats.get(&hid) {
                    Some(b) => Some((b.middle(), feet_of(b.pos))),
                    None => {
                        // Unloaded with its chunk, maybe: waited for as a saved holder is.
                        self.set_leash(id, Leash::Uuid { uuid, waited: 0 });
                        return;
                    }
                },
            },
            _ => None,
        };
        let Some((at, feet)) = at else {
            // The holder left, died or went.
            self.unleash_mob(id, true, "minecraft:item.lead.break");
            return;
        };
        if self.boats.contains_key(&id) {
            if !self.pull_boat(id, at, (FREE, BREAK), ghast) {
                self.unleash_mob(id, true, "minecraft:item.lead.break");
            }
            return;
        }
        let Some(mut mob) = self.mobs.remove(&id) else {
            return;
        };
        let (free, snap) = reach_of(mob.kind);
        let d = [0, 1, 2].map(|i| at[i] - mob.pos[i]);
        let distance = d.iter().map(|v| v * v).sum::<f64>().sqrt();
        if distance > snap {
            self.mobs.insert(id, mob);
            self.unleash_mob(id, true, "minecraft:item.lead.break");
            return;
        }
        // Wandering stays within the lead, and close to a fence.
        let roam = if matches!(leash, Leash::Knot { .. }) {
            FENCE_ROAM
        } else {
            free
        };
        if let Some((t, _)) = mob.target {
            if (t[0] - at[0]).hypot(t[1] - at[2]) > roam {
                mob.target = None;
                mob.path.clear();
            }
        }
        let steered = Self::horse_steered(&mob)
            || mob.vehicle.is_some()
            || (mob.kind == MobKind::HappyGhast && self.ridden_by_player(id));
        if distance > free && steered {
            // A lead has no pull on a mob its rider controls.
            mob.leash_pull = false;
        } else if distance > free {
            // Back towards the holder, and pulled the harder the more the lead stretches.
            // The lead steers it then (its own pathing waits), working its path out again
            // only now and then or when the holder has moved on.
            mob.leash_pull = true;
            if mob.kind.flies() {
                mob.fly_goal = Some(at);
            } else {
                let goals = &mut state_mut(self).goals;
                let search = goals.get(&id).is_none_or(|&g| blocks_apart(g, feet) > 2);
                if search {
                    goals.insert(id, feet);
                }
                self.steer_along(&mut mob, feet, search);
            }
            let pull = ((distance - free) * 0.05).min(MAX_PULL) / distance;
            mob.push([d[0] * pull, 0.0, d[2] * pull]);
            if d[1] > 1.0 {
                mob.vel[1] = mob.vel[1].max(d[1] * pull);
            }
            // Held back like this, it does not land hard.
            mob.fall_distance = mob.fall_distance.min(1.0);
        } else if mob.leash_pull {
            // Back within the lead: its own ways again.
            mob.leash_pull = false;
            mob.path.clear();
            state_mut(self).goals.remove(&id);
        }
        // Off the ground below a happy ghast, a big one hangs from four leads.
        if distance > free - 1.0 && !steered {
            if let Some(yaw) = ghast.filter(|_| super::towing::hangs_from_four(&mob)) {
                super::towing::hang(&mut mob, yaw);
            }
        }
        self.mobs.insert(id, mob);
    }

    /// Keeps the "is leash holder" flag of happy ghasts in step with the leads they hold.
    fn show_ghast_holders(&mut self) {
        let Some(leads) = state(self) else {
            return;
        };
        let holding: HashSet<i32> = leads
            .leashed
            .keys()
            .filter_map(|&id| match self.leash_of(id) {
                Some(Leash::Mob { id: hid, .. }) => Some(hid),
                _ => None,
            })
            .filter(|hid| {
                self.mobs
                    .get(hid)
                    .is_some_and(|h| h.kind == MobKind::HappyGhast)
            })
            .collect();
        if holding == leads.ghast_holders {
            return;
        }
        let shown = std::mem::take(&mut state_mut(self).ghast_holders);
        for (&ghast, holds) in holding
            .iter()
            .map(|g| (g, true))
            .chain(shown.difference(&holding).map(|g| (g, false)))
        {
            let Some(mut m) = self.mobs.remove(&ghast) else {
                continue;
            };
            if m.leash_holder != holds {
                m.leash_holder = holds;
                self.send_to_viewers(&m, holder_data(ghast, holds));
            }
            self.mobs.insert(ghast, m);
        }
        state_mut(self).ghast_holders = holding;
    }

    /// Changes a lead to one whose holder is waited for. Clients stop drawing it to where
    /// the holder last was; `leash_mob` shows it again.
    fn set_leash(&mut self, id: i32, leash: Leash) {
        let shown = self.leash_of(id).and_then(Leash::holder).is_some();
        if let Some(m) = self.mobs.get_mut(&id) {
            m.leash = Some(leash);
            m.leash_pull = false;
            if shown {
                let viewers: Vec<i32> = m.viewers.iter().copied().collect();
                for v in viewers {
                    self.send(v, link(id, -1));
                }
            }
        } else if let Some(b) = self.boats.get_mut(&id) {
            b.leash = Some(leash);
            if shown {
                self.broadcast(link(id, -1), None);
            }
        }
    }

    /// A player leaves this dimension: logged out, what they lead goes with them;
    /// otherwise it waits on its lead for them to come back.
    pub(super) fn holder_leaves(&mut self, player: i32, logged_out: bool) {
        let Some(uuid) = self
            .players
            .get(&player)
            .filter(|p| p.alive)
            .map(|p| p.profile.uuid)
        else {
            return; // the dead hold nothing
        };
        for id in self.held_by(player) {
            if !(logged_out && self.stow_led(uuid, id)) {
                self.set_leash(id, Leash::Uuid { uuid, waited: AWAY });
            }
        }
    }

    /// Takes what the player `uuid` leads (`id`, and all it holds in turn) out of the
    /// world until they are back. Nothing another player rides goes. Returns whether it
    /// went.
    fn stow_led(&mut self, uuid: u128, id: i32) -> bool {
        let mut chain = vec![id];
        let mut next = 0;
        while let Some(&at) = chain.get(next) {
            for holder in std::iter::once(at).chain(self.carried_by(at)) {
                let waiting = self.waiting_for(holder);
                for led in self.held_by(holder).into_iter().chain(waiting) {
                    if !chain.contains(&led) {
                        chain.push(led);
                    }
                }
            }
            next += 1;
        }
        chain.retain(|&at| !self.ridden_by_player(at));
        let loaded = |c: (i32, i32)| self.chunks.contains_key(&c);
        if chain.first() != Some(&id)
            || !chain
                .iter()
                .all(|&at| self.chunk_with(at).is_some_and(loaded))
        {
            return false; // saved with its chunk, it needs one that is loaded
        }
        for at in chain {
            let Some((chunk, nbt)) = self.take_saved(at) else {
                continue;
            };
            let leads = state_mut(self);
            leads.leashed.remove(&at);
            leads.goals.remove(&at);
            leads.away.push(Stowed {
                player: uuid,
                chunk,
                nbt,
            });
            self.mob_chunks.insert(chunk);
        }
        true
    }

    /// Players who are back have what they led brought back too.
    fn bring_back_led(&mut self) {
        let here = |w: &World, uuid: u128| {
            w.players
                .values()
                .any(|p| p.alive && p.profile.uuid == uuid)
        };
        if !state(self).is_some_and(|s| s.away.iter().any(|a| here(self, a.player))) {
            return;
        }
        let away = std::mem::take(&mut state_mut(self).away);
        let (back, away): (Vec<Stowed>, Vec<Stowed>) =
            away.into_iter().partition(|a| here(self, a.player));
        state_mut(self).away = away;
        for a in back {
            self.load_vehicle_or_mob(&a.nbt, a.chunk);
        }
    }

    /// The knots as entities: ID, UUID and position.
    pub(super) fn knots(&self) -> Vec<(i32, u128, [f64; 3])> {
        let knots = state(self).map(|s| s.knots.iter());
        let seen = knots.into_iter().flatten();
        seen.map(|(&id, k)| (id, k.uuid, k.centre())).collect()
    }

    /// What players joining are sent: the knots.
    pub(super) fn knot_packets(&self) -> Vec<Writer> {
        state(self)
            .map(|s| s.knots.iter().map(|(&id, k)| knot_spawn(id, k)).collect())
            .unwrap_or_default()
    }

    /// The saved forms of the knots in chunk (`cx`, `cz`), and of what was led there by
    /// players now logged out.
    pub(super) fn saved_knots(&self, cx: i32, cz: i32) -> Vec<Compound> {
        state(self)
            .map(|s| {
                s.knots
                    .values()
                    .filter(|k| k.chunk() == (cx, cz))
                    .map(Knot::to_nbt)
                    .chain(
                        s.away
                            .iter()
                            .filter(|a| a.chunk == (cx, cz))
                            .map(|a| a.nbt.clone()),
                    )
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Chunks with any of those in them.
    pub(super) fn knot_chunks(&self) -> Vec<(i32, i32)> {
        state(self)
            .map(|s| {
                let away = s.away.iter().map(|a| a.chunk);
                s.knots.values().map(Knot::chunk).chain(away).collect()
            })
            .unwrap_or_default()
    }

    /// Takes the knots of an unloading chunk out of the world: mobs still about that
    /// are tied to them wait for the fence to be loaded again.
    pub(super) fn unload_knots(&mut self, cx: i32, cz: i32) -> bool {
        let stowed = state(self).is_some_and(|s| s.away.iter().any(|a| a.chunk == (cx, cz)));
        if stowed {
            // Saved with the chunk, and stowed again if it loads before they are back.
            state_mut(self).away.retain(|a| a.chunk != (cx, cz));
        }
        let gone: Vec<(i32, BlockPos)> = state(self)
            .map(|s| {
                s.knots
                    .iter()
                    .filter(|(_, k)| k.chunk() == (cx, cz))
                    .map(|(&id, k)| (id, k.pos))
                    .collect()
            })
            .unwrap_or_default();
        for &(id, pos) in &gone {
            for mob in self.held_by(id) {
                self.set_leash(mob, Leash::Fence(pos));
            }
            self.remove_knot(id);
        }
        stowed || !gone.is_empty()
    }

    /// Brings back a knot from a loaded chunk. Returns whether `nbt` was one.
    pub(super) fn load_knot(&mut self, nbt: &Compound) -> bool {
        let Some(knot) = Knot::from_nbt(nbt) else {
            return false;
        };
        let taken = state(self).is_some_and(|s| s.knots.values().any(|k| k.pos == knot.pos));
        if !taken {
            self.add_knot(knot);
        }
        true
    }
}

impl Shares for Leads {
    fn share(&mut self, route: &Route) -> Vec<Self> {
        let knots = share_map(&mut self.knots, route, |_, knot| route.block(knot.pos));
        let leashed = share_map(&mut self.leashed, route, |&id, _| route.entity(id));
        let goals = share_map(&mut self.goals, route, |&id, _| route.entity(id));
        let holders = share_set(&mut self.ghast_holders, route, |&id| route.entity(id));
        knots
            .into_iter()
            .zip(leashed)
            .zip(goals.into_iter().zip(holders))
            .map(|((knots, leashed), (goals, ghast_holders))| Self {
                knots,
                leashed,
                goals,
                ghast_holders,
                away: Vec::new(),
            })
            .collect()
    }

    fn rejoin(&mut self, part: Self) {
        self.knots.extend(part.knots);
        self.leashed.extend(part.leashed);
        self.goals.extend(part.goals);
        self.ghast_holders.extend(part.ghast_holders);
        self.away.extend(part.away);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    fn world_with_player() -> (World, i32) {
        let dir = std::env::temp_dir().join(format!(
            "levitas-leads-{}-{}",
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
        let (out, frames) = tokio::sync::mpsc::channel(100_000);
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

    fn hold(w: &mut World, id: i32, item: &str, count: i32) -> usize {
        let p = w.players.get_mut(&id).unwrap();
        let slot = p.hand_slot(0);
        p.inventory.slots[slot] = Stack::new(ItemInfo::id_of(item).unwrap(), count);
        slot
    }

    fn cow(w: &mut World, at: [f64; 3]) -> i32 {
        let id = next_entity_id();
        let mob = Mob::new(MobKind::Cow, at, &mut w.rng);
        w.mobs.insert(id, mob);
        id
    }

    fn leads_on_ground(w: &World) -> i32 {
        let lead = ItemInfo::id_of("minecraft:lead").unwrap();
        w.items
            .values()
            .filter(|i| i.stack().item == lead)
            .map(|i| i.stack().count)
            .sum()
    }

    fn fence(w: &mut World, pos: BlockPos) {
        let state = BlockInfo::by_name("minecraft:oak_fence")
            .unwrap()
            .default_state;
        w.set_block(pos, state);
    }

    #[test]
    fn a_lead_leashes_a_cow_and_using_it_again_drops_the_lead() {
        let (mut w, alice) = world_with_player();
        let id = cow(&mut w, [2.5, -60.0, 0.5]);
        let slot = hold(&mut w, alice, "minecraft:lead", 2);
        assert!(w.use_lead_on_mob(alice, id, slot));
        assert_eq!(
            w.mobs[&id].leash,
            Some(Leash::Player {
                id: alice,
                uuid: 11
            })
        );
        assert_eq!(w.players[&alice].inventory.slots[slot].count, 1);
        assert_eq!(spawn_extras(id, &w.mobs[&id]).len(), 1);
        // Again: the lead comes off and drops.
        assert!(w.use_lead_on_mob(alice, id, slot));
        assert!(w.mobs[&id].leash.is_none());
        assert_eq!(leads_on_ground(&w), 1);
        assert!(spawn_extras(id, &w.mobs[&id]).is_empty());
    }

    #[test]
    fn only_leashable_mobs_take_a_lead() {
        let (mut w, alice) = world_with_player();
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        let id = next_entity_id();
        let zombie = Mob::new(MobKind::Zombie, [2.5, -60.0, 0.5], &mut w.rng);
        w.mobs.insert(id, zombie);
        assert!(!w.use_lead_on_mob(alice, id, slot));
        assert!(w.mobs[&id].leash.is_none());
        let mut wolf = Mob::new(MobKind::Wolf, [0.5, -60.0, 0.5], &mut w.rng);
        assert!(leashable(&wolf));
        wolf.anger = 100;
        assert!(!leashable(&wolf), "an angry wolf cannot be leashed");
    }

    #[test]
    fn leashed_mobs_are_pulled_back_and_the_lead_snaps_when_too_far() {
        let (mut w, alice) = world_with_player();
        let id = cow(&mut w, [9.5, -60.0, 0.5]);
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        w.use_lead_on_mob(alice, id, slot);
        // Nine blocks off: heading back, and pulled.
        w.tick_leads();
        let mob = &w.mobs[&id];
        assert!(mob.target.is_some_and(|(t, _)| t[0] < 9.5));
        assert!(mob.knockback[0] < 0.0, "pulled towards the holder");
        assert!(mob.leash.is_some());
        // Beyond twelve: snapped, the lead on the ground.
        w.mobs.get_mut(&id).unwrap().pos = [14.5, -60.0, 0.5];
        w.tick_leads();
        assert!(w.mobs[&id].leash.is_none());
        assert_eq!(leads_on_ground(&w), 1);
    }

    #[test]
    fn leashed_mobs_are_tied_to_a_fence_and_untied_from_the_knot() {
        let (mut w, alice) = world_with_player();
        let post = BlockPos::new(2, -60, 2);
        fence(&mut w, post);
        let a = cow(&mut w, [3.5, -60.0, 0.5]);
        let b = cow(&mut w, [0.5, -60.0, 3.5]);
        let slot = hold(&mut w, alice, "minecraft:lead", 2);
        w.use_lead_on_mob(alice, a, slot);
        w.use_lead_on_mob(alice, b, slot);
        let fence_state = w.block(post);
        assert!(w.use_fence(alice, post, fence_state));
        let knot = *state(&w).unwrap().knots.keys().next().unwrap();
        for m in [a, b] {
            assert_eq!(
                w.mobs[&m].leash,
                Some(Leash::Knot {
                    id: knot,
                    pos: post
                })
            );
        }
        // Using the knot with no mobs in hand gives them back to the player.
        assert!(w.use_knot(alice, knot));
        assert!(state(&w).unwrap().knots.is_empty());
        assert!(matches!(w.mobs[&a].leash, Some(Leash::Player { id, .. }) if id == alice));
        // Tied again, then the fence is broken: the knot goes and both leads drop.
        w.use_fence(alice, post, fence_state);
        assert_eq!(state(&w).unwrap().knots.len(), 1);
        w.set_block(post, levitas_registry::block::AIR);
        w.tick_leads();
        assert!(state(&w).unwrap().knots.is_empty());
        assert!(w.mobs[&a].leash.is_none() && w.mobs[&b].leash.is_none());
        assert_eq!(leads_on_ground(&w), 2);
    }

    #[test]
    fn hitting_a_knot_unties_its_mobs() {
        let (mut w, alice) = world_with_player();
        let post = BlockPos::new(2, -60, 2);
        fence(&mut w, post);
        let a = cow(&mut w, [3.5, -60.0, 0.5]);
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        w.use_lead_on_mob(alice, a, slot);
        let fence_state = w.block(post);
        w.use_fence(alice, post, fence_state);
        let knot = *state(&w).unwrap().knots.keys().next().unwrap();
        assert!(w.hit_knot(alice, knot));
        assert!(w.mobs[&a].leash.is_none());
        assert_eq!(leads_on_ground(&w), 1);
        assert!(state(&w).unwrap().knots.is_empty());
    }

    #[test]
    fn a_leashed_mob_that_vanishes_drops_its_lead() {
        let (mut w, alice) = world_with_player();
        let id = cow(&mut w, [2.5, -60.0, 0.5]);
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        w.use_lead_on_mob(alice, id, slot);
        w.tick_leads();
        // Gone without its chunk unloading (as into a hive).
        w.mobs.remove(&id);
        w.tick_leads();
        assert_eq!(leads_on_ground(&w), 1);
    }

    #[test]
    fn leashes_are_saved_as_vanilla() {
        let (mut w, _) = world_with_player();
        let mut mob = Mob::new(MobKind::Pig, [0.5, -60.0, 0.5], &mut w.rng);
        mob.leash = Some(Leash::Player { id: 5, uuid: 11 });
        let nbt = mob.to_nbt();
        let saved = nbt.compound("leash").and_then(|c| c.int_array("UUID"));
        assert_eq!(saved.and_then(uuid_of), Some(11));
        let back = Mob::read(&nbt, &mut w.rng).unwrap();
        assert_eq!(
            back.leash,
            Some(Leash::Uuid {
                uuid: 11,
                waited: 0
            })
        );
        mob.leash = Some(Leash::Knot {
            id: 3,
            pos: BlockPos::new(1, 2, 3),
        });
        let nbt = mob.to_nbt();
        assert_eq!(nbt.int_array("leash"), Some(&[1, 2, 3][..]));
        let back = Mob::read(&nbt, &mut w.rng).unwrap();
        assert_eq!(back.leash, Some(Leash::Fence(BlockPos::new(1, 2, 3))));
        // Unleashed, a kept copy does not bring the old leash back.
        let mut back = back;
        back.leash = None;
        assert!(back.to_nbt().get("leash").is_none());
    }

    #[test]
    fn loaded_leashes_find_their_holders_or_drop() {
        let (mut w, alice) = world_with_player();
        // Tied to a fence that is there: a knot appears on it.
        let post = BlockPos::new(2, -60, 2);
        fence(&mut w, post);
        let a = cow(&mut w, [3.5, -60.0, 0.5]);
        w.mobs.get_mut(&a).unwrap().leash = Some(Leash::Fence(post));
        // Held by Alice, who is online.
        let b = cow(&mut w, [1.5, -60.0, 0.5]);
        w.mobs.get_mut(&b).unwrap().leash = Some(Leash::Uuid {
            uuid: 11,
            waited: 0,
        });
        // Held by someone who never comes.
        let c = cow(&mut w, [0.5, -60.0, 1.5]);
        w.mobs.get_mut(&c).unwrap().leash = Some(Leash::Uuid {
            uuid: 99,
            waited: 0,
        });
        for id in [a, b, c] {
            w.track_leash(id);
        }
        w.tick_leads();
        assert!(matches!(w.mobs[&a].leash, Some(Leash::Knot { pos, .. }) if pos == post));
        assert_eq!(state(&w).unwrap().knots.len(), 1);
        assert!(matches!(w.mobs[&b].leash, Some(Leash::Player { id, .. }) if id == alice));
        for _ in 0..=HOLDER_WAIT_TICKS {
            w.tick_leads();
        }
        assert!(w.mobs[&c].leash.is_none());
        assert_eq!(leads_on_ground(&w), 1);
    }

    #[test]
    fn knots_are_saved_with_their_chunk() {
        let dir = std::env::temp_dir().join(format!(
            "levitas-knots-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        // A run long ago may have had the same process ID.
        let _ = std::fs::remove_dir_all(&dir);
        let new_world = || {
            World::new(
                dir.clone(),
                NewWorld {
                    kind: WorldKind::Flat,
                    seed: Some(0),
                },
            )
            .0
        };
        let mut w = new_world();
        w.chunk(0, 0);
        let post = BlockPos::new(2, -60, 2);
        fence(&mut w, post);
        let id = cow(&mut w, [3.5, -60.0, 0.5]);
        let knot = w.knot_at(post);
        w.leash_mob(
            id,
            Leash::Knot {
                id: knot,
                pos: post,
            },
        );
        w.save_all();

        let mut w = new_world();
        w.chunk(0, 0);
        let knots: Vec<BlockPos> = state(&w)
            .map(|s| s.knots.values().map(|k| k.pos).collect())
            .unwrap_or_default();
        assert_eq!(knots, vec![post]);
        let cow = w.mobs.values().find(|m| m.kind == MobKind::Cow).unwrap();
        assert_eq!(cow.leash, Some(Leash::Fence(post)));
        w.tick_leads();
        let cow = w.mobs.values().find(|m| m.kind == MobKind::Cow).unwrap();
        assert!(matches!(cow.leash, Some(Leash::Knot { pos, .. }) if pos == post));
        assert_eq!(
            state(&w).unwrap().knots.len(),
            1,
            "the saved knot, not a new one"
        );
    }

    #[test]
    fn a_pulled_mob_does_not_search_again_every_tick() {
        let (mut w, alice) = world_with_player();
        let id = cow(&mut w, [7.5, -60.0, 0.5]);
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        w.use_lead_on_mob(alice, id, slot);
        // The holder up in the air, where no path leads.
        w.players.get_mut(&alice).unwrap().pos = [0.5, -55.0, 0.5];
        w.tick_leads();
        assert!(w.mobs[&id].leash_pull);
        let first = w.mobs[&id].path_ticks;
        w.tick_leads();
        assert_eq!(w.mobs[&id].path_ticks, first - 1, "no new search");
        // Its own AI leaves the steering to the lead meanwhile.
        let mut mob = w.mobs.remove(&id).unwrap();
        let target = mob.target;
        w.follow_path(&mut mob, BlockPos::new(20, -60, 20));
        assert_eq!(mob.target, target);
        w.mobs.insert(id, mob);
        // Back within the lead: its own ways again.
        w.players.get_mut(&alice).unwrap().pos = [6.5, -60.0, 0.5];
        w.tick_leads();
        assert!(!w.mobs[&id].leash_pull);
    }

    #[test]
    fn adventure_players_use_up_leads_too() {
        let (mut w, alice) = world_with_player();
        w.players.get_mut(&alice).unwrap().mode = 2;
        let id = cow(&mut w, [2.5, -60.0, 0.5]);
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        w.use_lead_on_mob(alice, id, slot);
        assert!(w.players[&alice].inventory.slots[slot].is_empty());
        // Taking it off gives it back.
        w.use_lead_on_mob(alice, id, slot);
        assert_eq!(leads_on_ground(&w), 1);
        // A creative player neither uses one up nor gets one.
        w.players.get_mut(&alice).unwrap().mode = GAME_MODE_CREATIVE;
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        w.use_lead_on_mob(alice, id, slot);
        assert_eq!(w.players[&alice].inventory.slots[slot].count, 1);
        w.use_lead_on_mob(alice, id, slot);
        assert_eq!(leads_on_ground(&w), 1);
    }

    #[test]
    fn a_mob_tied_to_a_knot_is_untied_only_with_an_empty_hand() {
        let (mut w, alice) = world_with_player();
        let post = BlockPos::new(2, -60, 2);
        fence(&mut w, post);
        let a = cow(&mut w, [3.5, -60.0, 0.5]);
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        w.use_lead_on_mob(alice, a, slot);
        let fence_state = w.block(post);
        w.use_fence(alice, post, fence_state);
        let slot = hold(&mut w, alice, "minecraft:wheat", 1);
        assert!(!w.use_lead_on_mob(alice, a, slot), "fed as usual");
        assert!(matches!(w.mobs[&a].leash, Some(Leash::Knot { .. })));
        w.players.get_mut(&alice).unwrap().inventory.slots[slot] = Stack::EMPTY;
        assert!(w.use_lead_on_mob(alice, a, slot));
        assert!(w.mobs[&a].leash.is_none());
    }

    #[test]
    fn knots_cannot_be_hit_from_afar_and_sneaking_places_blocks() {
        let (mut w, alice) = world_with_player();
        let post = BlockPos::new(2, -60, 2);
        fence(&mut w, post);
        let a = cow(&mut w, [3.5, -60.0, 0.5]);
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        w.use_lead_on_mob(alice, a, slot);
        let fence_state = w.block(post);
        // Sneaking with a block in hand: no knot.
        hold(&mut w, alice, "minecraft:dirt", 1);
        w.players.get_mut(&alice).unwrap().sneaking = true;
        assert!(!w.use_fence(alice, post, fence_state));
        w.players.get_mut(&alice).unwrap().sneaking = false;
        assert!(w.use_fence(alice, post, fence_state));
        let knot = *state(&w).unwrap().knots.keys().next().unwrap();
        w.players.get_mut(&alice).unwrap().pos = [40.5, -60.0, 0.5];
        assert!(w.hit_knot(alice, knot));
        assert!(w.mobs[&a].leash.is_some(), "out of reach");
        assert_eq!(state(&w).unwrap().knots.len(), 1);
    }

    #[test]
    fn a_trader_llama_taken_from_its_trader_stays() {
        let (mut w, alice) = world_with_player();
        let trader = next_entity_id();
        let t = Mob::new(MobKind::WanderingTrader, [0.5, -60.0, 3.5], &mut w.rng);
        w.mobs.insert(trader, t);
        let llama = next_entity_id();
        let mut l = Mob::new(MobKind::TraderLlama, [2.5, -60.0, 0.5], &mut w.rng);
        l.leader = Some(trader);
        w.mobs.insert(llama, l);
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        w.use_lead_on_mob(alice, llama, slot);
        assert!(w.mobs[&llama].leader.is_none());
        assert!(w.mobs[&llama].persistent);
        // The trader goes: the llama does not.
        w.mobs.remove(&trader);
        w.tick_mobs();
        assert!(w.mobs.contains_key(&llama));
    }

    #[test]
    fn a_trader_llama_saved_on_its_traders_lead_follows_it_again() {
        let (mut w, _) = world_with_player();
        let trader = next_entity_id();
        let t = Mob::new(MobKind::WanderingTrader, [0.5, -60.0, 3.5], &mut w.rng);
        let trader_uuid = t.uuid;
        w.mobs.insert(trader, t);
        let llama = next_entity_id();
        let mut l = Mob::new(MobKind::TraderLlama, [2.5, -60.0, 0.5], &mut w.rng);
        l.leash = Some(Leash::Uuid {
            uuid: trader_uuid,
            waited: 0,
        });
        w.mobs.insert(llama, l);
        w.track_leash(llama);
        w.tick_leads();
        assert_eq!(w.mobs[&llama].leader, Some(trader));
        assert!(matches!(w.mobs[&llama].leash, Some(Leash::Mob { id, .. }) if id == trader));
        assert!(!w.mobs[&llama].persistent, "still leaves with it");
        assert_eq!(leads_on_ground(&w), 0);
    }

    #[test]
    fn shears_cut_a_lead_and_untie_a_knot() {
        let (mut w, alice) = world_with_player();
        let a = cow(&mut w, [2.5, -60.0, 0.5]);
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        w.use_lead_on_mob(alice, a, slot);
        let slot = hold(&mut w, alice, "minecraft:shears", 1);
        assert!(w.use_lead_on_mob(alice, a, slot));
        assert!(w.mobs[&a].leash.is_none());
        assert_eq!(leads_on_ground(&w), 1);
        assert_eq!(w.players[&alice].inventory.slots[slot].damage, 1);
        // Shears on a mob with no lead do nothing here (they shear wool elsewhere).
        assert!(!w.use_lead_on_mob(alice, a, slot));
        // On a knot, they untie it.
        let post = BlockPos::new(2, -60, 2);
        fence(&mut w, post);
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        w.use_lead_on_mob(alice, a, slot);
        let fence_state = w.block(post);
        w.use_fence(alice, post, fence_state);
        let knot = *state(&w).unwrap().knots.keys().next().unwrap();
        hold(&mut w, alice, "minecraft:shears", 1);
        assert!(w.use_knot(alice, knot));
        assert!(w.mobs[&a].leash.is_none());
        assert_eq!(leads_on_ground(&w), 2);
        assert!(state(&w).unwrap().knots.is_empty());
    }

    #[test]
    fn sneaking_ties_the_mobs_held_to_another_mob() {
        let (mut w, alice) = world_with_player();
        let a = cow(&mut w, [2.5, -60.0, 0.5]);
        let b = cow(&mut w, [0.5, -60.0, 2.5]);
        let holder = cow(&mut w, [1.5, -60.0, 1.5]);
        let holder_uuid = w.mobs[&holder].uuid;
        let slot = hold(&mut w, alice, "minecraft:lead", 2);
        w.use_lead_on_mob(alice, a, slot);
        w.use_lead_on_mob(alice, b, slot);
        w.players.get_mut(&alice).unwrap().sneaking = true;
        assert!(w.use_lead_on_mob(alice, holder, slot));
        for m in [a, b] {
            assert_eq!(
                w.mobs[&m].leash,
                Some(Leash::Mob {
                    id: holder,
                    uuid: holder_uuid
                })
            );
        }
        assert!(w.mobs[&holder].leash.is_none());
        // Using one of them with an empty hand takes its lead off, as from a knot.
        let c = cow(&mut w, [2.5, -60.0, 2.5]);
        let uuid = holder_uuid;
        w.leash_mob(c, Leash::Mob { id: holder, uuid });
        let slot = hold(&mut w, alice, "minecraft:wheat", 1);
        assert!(!w.use_lead_on_mob(alice, c, slot), "fed as usual");
        w.players.get_mut(&alice).unwrap().mode = GAME_MODE_CREATIVE;
        w.players.get_mut(&alice).unwrap().inventory.slots[slot] = Stack::EMPTY;
        assert!(w.use_lead_on_mob(alice, c, slot));
        assert!(w.mobs[&c].leash.is_none());
        assert_eq!(leads_on_ground(&w), 0, "nothing drops in creative");
        w.players.get_mut(&alice).unwrap().mode = GAME_MODE_SURVIVAL;
        // Such a lead holds as a player's: pulled back, then snapped beyond twelve.
        w.mobs.get_mut(&a).unwrap().pos = [10.5, -60.0, 1.5];
        w.tick_leads();
        assert!(w.mobs[&a].leash.is_some());
        assert!(w.mobs[&a].knockback[0] < 0.0, "pulled towards its holder");
        w.mobs.get_mut(&a).unwrap().pos = [15.5, -60.0, 1.5];
        w.tick_leads();
        assert!(w.mobs[&a].leash.is_none());
        assert_eq!(leads_on_ground(&w), 1);
        // Saved with the holder's UUID; the holder unloading is waited for.
        let nbt = w.mobs[&b].to_nbt();
        let saved = nbt.compound("leash").and_then(|c| c.int_array("UUID"));
        assert_eq!(saved.and_then(uuid_of), Some(holder_uuid));
        let away = w.mobs.remove(&holder).unwrap();
        w.tick_leads();
        assert!(matches!(w.mobs[&b].leash, Some(Leash::Uuid { .. })));
        w.mobs.insert(holder, away);
        w.tick_leads();
        assert!(matches!(w.mobs[&b].leash, Some(Leash::Mob { id, .. }) if id == holder));
        // No loops: the held mob cannot hold its holder.
        w.mobs.get_mut(&holder).unwrap().leash = Some(Leash::Player {
            id: alice,
            uuid: 11,
        });
        w.track_leash(holder);
        assert!(!w.tie_to_mob(alice, b));
        // Shears on the holder cut every lead it holds, and its own.
        let slot = hold(&mut w, alice, "minecraft:shears", 1);
        assert!(w.use_lead_on_mob(alice, holder, slot));
        assert!(w.mobs[&b].leash.is_none() && w.mobs[&holder].leash.is_none());
        assert_eq!(leads_on_ground(&w), 3);
    }

    #[test]
    fn happy_ghasts_show_the_leads_they_hold_and_ghastlings_hold_none() {
        let (mut w, alice) = world_with_player();
        let a = cow(&mut w, [2.5, -60.0, 0.5]);
        let ghast = next_entity_id();
        let g = Mob::new(MobKind::HappyGhast, [0.5, -56.0, 2.5], &mut w.rng);
        w.mobs.insert(ghast, g);
        let ghastling = next_entity_id();
        let mut g = Mob::new(MobKind::HappyGhast, [0.5, -58.0, 0.5], &mut w.rng);
        g.age = -24_000;
        w.mobs.insert(ghastling, g);
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        w.use_lead_on_mob(alice, a, slot);
        w.players.get_mut(&alice).unwrap().sneaking = true;
        assert!(!can_hold(&w.mobs[&ghastling]));
        assert!(w.use_lead_on_mob(alice, ghast, slot));
        assert!(matches!(w.mobs[&a].leash, Some(Leash::Mob { id, .. }) if id == ghast));
        w.tick_leads();
        assert!(w.mobs[&ghast].leash_holder);
        assert_eq!(spawn_extras(ghast, &w.mobs[&ghast]).len(), 1);
        // Cut: no longer shown holding.
        let slot = hold(&mut w, alice, "minecraft:shears", 1);
        assert!(w.use_lead_on_mob(alice, ghast, slot));
        w.tick_leads();
        assert!(!w.mobs[&ghast].leash_holder);
        assert!(spawn_extras(ghast, &w.mobs[&ghast]).is_empty());
    }

    #[test]
    fn ridden_camel_husks_and_zombie_horses_take_no_lead() {
        let (mut w, _) = world_with_player();
        let camel = next_entity_id();
        let c = Mob::new(MobKind::CamelHusk, [0.5, -60.0, 0.5], &mut w.rng);
        assert!(leashable(&c));
        w.mobs.insert(camel, c);
        let husk = next_entity_id();
        let h = Mob::new(MobKind::Husk, [0.5, -60.0, 0.5], &mut w.rng);
        w.mobs.insert(husk, h);
        super::super::jockeys::link(&mut w, husk, camel);
        assert!(!leashable(&w.mobs[&camel]));
    }

    #[test]
    fn a_rocket_used_while_gliding_breaks_every_lead() {
        let (mut w, alice) = world_with_player();
        for at in [[2.5, -60.0, 0.5], [0.5, -60.0, 2.5]] {
            let id = cow(&mut w, at);
            let slot = hold(&mut w, alice, "minecraft:lead", 1);
            assert!(w.use_lead_on_mob(alice, id, slot));
        }
        hold(&mut w, alice, "minecraft:firework_rocket", 2);
        w.players.get_mut(&alice).unwrap().on_ground = true;
        w.boost_with_rocket(alice, 0);
        assert!(w.mobs.values().all(|m| m.leash.is_some()), "not gliding");
        w.players.get_mut(&alice).unwrap().gliding = true;
        w.boost_with_rocket(alice, 0);
        assert!(w.mobs.values().all(|m| m.leash.is_none()));
        assert_eq!(leads_on_ground(&w), 2);
    }

    #[test]
    fn an_arrow_that_hits_a_knot_unties_it() {
        let (mut w, alice) = world_with_player();
        let post = BlockPos::new(2, -60, 2);
        fence(&mut w, post);
        let a = cow(&mut w, [3.5, -60.0, 0.5]);
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        w.use_lead_on_mob(alice, a, slot);
        let fence_state = w.block(post);
        w.use_fence(alice, post, fence_state);
        let shoot = |w: &mut World, y: f64| {
            let shot = super::super::arrows::Shot {
                from: [2.5, y, 6.5],
                dir: [0.0, 0.0, -1.0],
                speed: 2.0,
                inaccuracy: 0.0,
                critical: false,
                base_damage: 2.0,
                pickup: true,
                ..Default::default()
            };
            w.shoot_arrow(alice, true, shot);
            for _ in 0..4 {
                w.tick_arrows();
            }
        };
        shoot(&mut w, -57.0);
        assert!(w.mobs[&a].leash.is_some(), "above it");
        shoot(&mut w, -59.4);
        assert!(w.mobs[&a].leash.is_none());
        assert!(state(&w).unwrap().knots.is_empty());
        assert_eq!(leads_on_ground(&w), 1);
    }

    #[test]
    fn snowballs_and_fireballs_untie_knots_too() {
        for shot in ["snowball", "fireball"] {
            let (mut w, alice) = world_with_player();
            let post = BlockPos::new(2, -60, 2);
            fence(&mut w, post);
            let a = cow(&mut w, [2.5, -60.0, -1.5]);
            let slot = hold(&mut w, alice, "minecraft:lead", 1);
            assert!(w.use_lead_on_mob(alice, a, slot));
            let fence_state = w.block(post);
            assert!(w.use_fence(alice, post, fence_state));
            let from = [2.5, -59.4, 5.5];
            match shot {
                "snowball" => w.throw_snowball(alice, from, [0.0, 0.0, -1.5]),
                _ => w.shoot_fireball(alice, "Alice", from, [0.0, 0.0, -1.0], false),
            }
            for _ in 0..40 {
                w.tick += 1;
                w.tick_thrown();
                w.tick_fireballs();
            }
            assert!(w.mobs[&a].leash.is_none(), "{shot}");
            assert!(state(&w).unwrap().knots.is_empty(), "{shot}");
            assert_eq!(leads_on_ground(&w), 1, "{shot}");
        }
    }

    #[test]
    fn clients_are_told_when_a_holder_goes_and_when_it_comes_into_view() {
        let (mut w, alice) = world_with_player();
        let (out, mut frames) = tokio::sync::mpsc::channel(100_000);
        let bob = next_entity_id();
        let profile = Profile {
            name: "Bob".to_owned(),
            uuid: 12,
            properties: Vec::new(),
        };
        let mut p = Player::new(profile, out, [4.5, -60.0, 4.5]);
        p.loaded.insert((0, 0));
        w.players.insert(bob, p);
        let holder = cow(&mut w, [2.5, -60.0, 0.5]);
        let led = cow(&mut w, [3.5, -60.0, 0.5]);
        let uuid = w.mobs[&holder].uuid;
        w.leash_mob(led, Leash::Mob { id: holder, uuid });
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        assert!(w.use_lead_on_mob(alice, holder, slot));
        let mut told = |packet: Writer| {
            let want = packet.into_frame();
            let mut n = 0;
            while let Ok(f) = frames.try_recv() {
                n += usize::from(f[..] == want[..]);
            }
            n
        };
        // The one led is in view already; its holder is new to Bob.
        w.mobs.get_mut(&led).unwrap().viewers.insert(bob);
        for _ in 0..4 {
            w.tick += 1;
            w.tick_mobs();
        }
        assert!(w.mobs[&holder].viewers.contains(&bob));
        assert_eq!(told(link(led, holder)), 1);
        // Alice goes to another dimension: no lead is drawn to where she was.
        w.holder_leaves(alice, false);
        assert_eq!(told(link(holder, -1)), 1);
    }

    #[test]
    fn what_a_player_leads_leaves_and_comes_back_with_them() {
        let (mut w, alice) = world_with_player();
        w.save_player(alice);
        let id = cow(&mut w, [2.5, -60.0, 0.5]);
        let calf = cow(&mut w, [3.5, -60.0, 0.5]);
        let slot = hold(&mut w, alice, "minecraft:lead", 1);
        w.use_lead_on_mob(alice, id, slot);
        let uuid = w.mobs[&id].uuid;
        w.leash_mob(calf, Leash::Mob { id, uuid });
        // To another dimension: they wait on the lead.
        w.holder_leaves(alice, false);
        let mut p = w.players.remove(&alice).unwrap();
        w.tab.add(11, "Alice", &[], 0);
        for _ in 0..300 {
            w.tick += 1;
            w.tick_leads();
        }
        assert!(matches!(
            w.mobs[&id].leash,
            Some(Leash::Uuid { uuid: 11, .. })
        ));
        p.pos = [1.5, -60.0, 0.5];
        w.players.insert(alice, p);
        w.tick_leads();
        assert!(matches!(w.mobs[&id].leash, Some(Leash::Player { .. })));
        // Logged out: gone with them, but saved with the chunk.
        w.holder_leaves(alice, true);
        let p = w.players.remove(&alice).unwrap();
        w.tab.remove(11);
        assert!(w.mobs.is_empty());
        assert_eq!(w.saved_knots(0, 0).len(), 2);
        // The chunk unloads and loads meanwhile: gone again after a moment.
        w.save_mobs();
        w.unload_mobs(0, 0);
        assert!(w.saved_knots(0, 0).is_empty());
        w.load_mobs(0, 0);
        assert_eq!(w.mobs.len(), 2);
        for _ in 0..25 {
            w.tick += 1;
            w.tick_leads();
        }
        assert!(w.mobs.is_empty());
        w.players.insert(alice, p);
        for _ in 0..25 {
            w.tick += 1;
            w.tick_leads();
        }
        assert_eq!(w.mobs.len(), 2);
        let held = w
            .mobs
            .values()
            .filter(|m| matches!(m.leash, Some(Leash::Player { id, .. }) if id == alice));
        assert_eq!(held.count(), 1);
        let tied = w
            .mobs
            .values()
            .filter(|m| matches!(m.leash, Some(Leash::Mob { .. })));
        assert_eq!(tied.count(), 1, "still tied to the first");
        assert_eq!(leads_on_ground(&w), 0);
    }

    #[test]
    fn a_traders_llamas_are_on_its_leads() {
        let (mut w, _) = world_with_player();
        let (trader, llamas) = w.spawn_wandering_trader([0.5, -60.0, 3.5]);
        for l in &llamas {
            assert!(
                matches!(w.mobs[l].leash, Some(Leash::Mob { id, .. }) if id == trader),
                "led by it"
            );
        }
        // Leaving in peace, they take their leads along.
        w.mobs.get_mut(&trader).unwrap().despawn_timer = Some(5);
        for _ in 0..10 {
            w.tick += 1;
            w.tick_mobs();
            w.tick_leads();
        }
        assert!(w.mobs.is_empty());
        assert_eq!(leads_on_ground(&w), 0);
        // Dragged apart, the lead drops and the llama is no longer the trader's.
        let (_, llamas) = w.spawn_wandering_trader([0.5, -60.0, 3.5]);
        w.mobs.get_mut(&llamas[0]).unwrap().pos = [20.5, -60.0, 3.5];
        w.tick_leads();
        let l = &w.mobs[&llamas[0]];
        assert!(l.leash.is_none() && l.leader.is_none());
        assert_eq!(leads_on_ground(&w), 1);
    }

    #[test]
    fn a_lead_does_not_pull_a_horse_its_rider_steers() {
        let (mut w, alice) = world_with_player();
        let id = next_entity_id();
        let mut horse = Mob::new(MobKind::Horse, [9.0, -60.0, 0.5], &mut w.rng);
        horse.owner = Some(12);
        let h = horse.horse.as_mut().unwrap();
        h.saddled = true;
        h.rider = Some(next_entity_id());
        horse.leash = Some(Leash::Player {
            id: alice,
            uuid: 11,
        });
        w.mobs.insert(id, horse);
        w.track_leash(id);
        w.tick_leads();
        assert_eq!(w.mobs[&id].knockback, [0.0; 2]);
        w.mobs.get_mut(&id).unwrap().horse.as_mut().unwrap().rider = None;
        w.tick_leads();
        assert!(w.mobs[&id].knockback[0] < 0.0);
    }
}
