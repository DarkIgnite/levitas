//! The world task owns every chunk, player and dropped item and runs the 20 TPS game
//! loop. Connection tasks talk to it only through [`Event`]s and receive ready-to-write
//! packet frames, so world state needs no locks.

mod admin;
mod advancements;
mod ai;
mod allays;
mod anger;
mod archaeology;
mod armadillos;
mod armor_stands;
mod arrivals;
mod arrows;
mod attributes;
mod axolotls;
mod bats;
mod beacon;
mod bees;
mod block_entities;
mod block_index;
mod block_ticks;
mod boats;
mod border;
mod bossbars;
mod breeding;
mod breezes;
mod brewing;
mod building;
mod cakes;
mod camel_jockeys;
mod camels;
mod campfire;
mod caravans;
mod cats;
mod cauldron;
mod chorus;
mod clouds;
mod combat;
mod command_attributes;
mod command_board;
mod command_data;
mod command_players;
mod command_runs;
mod command_screen;
#[cfg(test)]
mod command_tests;
mod command_world;
mod commands;
mod conditions;
mod conduit;
mod containers;
mod conversions;
mod cooldowns;
mod copper;
mod copper_golems;
mod crafter;
mod creakings;
mod critters;
mod crossing;
#[cfg(test)]
mod crossing_tests;
mod crystals;
mod deaths;
mod deeds;
mod devices;
pub mod dimension;
mod dispensing;
mod doings;
#[cfg(test)]
mod doings_tests;
mod dolphins;
mod dragon;
mod dragon_egg;
#[cfg(test)]
mod earning_tests;
mod effects;
mod enchanting_table;
mod end_fight;
mod end_portal;
#[cfg(test)]
mod end_tests;
mod entities;
mod entity_data;
mod equipment;
mod execute;
mod experience;
mod explosion;
mod falling;
mod farm_animals;
mod farming;
mod fire;
mod fireballs;
mod fish;
mod fishing;
mod fluids;
mod forced_chunks;
mod foxes;
mod frogs;
mod functions;
mod gamemodes;
mod gateways;
mod goats;
mod golems;
pub mod grammar;
mod grudges;
mod hanging;
mod happy_ghasts;
mod hazards;
mod hoglin_jockeys;
mod hoppers;
mod horse_gear;
mod horses;
mod huge_mushroom;
mod item_attributes;
mod item_uses;
#[cfg(test)]
mod item_uses_tests;
mod items;
mod jockeys;
mod jukebox;
mod kin;
mod leads;
mod lectern;
mod llamas;
#[cfg(test)]
mod loot_tests;
mod mace;
#[cfg(test)]
mod machine_tests;
mod maps;
mod measuring;
mod minecarts;
mod mob_index;
mod mobs;
mod monitors;
mod monsters;
mod natural_spawning;
mod nature;
mod news;
mod numbers;
mod ocelots;
#[cfg(test)]
mod operator_edge_tests;
#[cfg(test)]
mod operator_tests;
mod orders;
#[cfg(test)]
mod orders_tests;
mod pace;
mod pandas;
mod parrots;
mod particles;
mod pathfinding;
mod piglins;
mod piston;
mod piston_push;
mod placing;
mod plates;
mod player_looks;
mod player_spears;
mod portal;
mod portal_index;
mod predicates;
mod progress_commands;
mod rabbits;
mod raids;
mod ranged;
mod reading;
pub mod recipe_book;
mod redstone;
#[cfg(test)]
mod redstone_machines;
mod regions;
mod respawning;
mod riding_input;
mod rockets;
mod saved_entities;
mod saved_flights;
mod scoreboard;
mod selectors;
#[cfg(test)]
mod sensing_tests;
mod sequences;
mod server_info;
mod shelves;
mod shields;
mod shulker_boxes;
mod shulkers;
mod signs;
mod slots;
mod sniffers;
mod spawn_eggs;
mod spawners;
mod spears;
mod spiders;
mod sponges;
mod stats;
#[cfg(test)]
mod steady_tests;
mod storage;
mod stores;
mod sulfur;
mod sulfur_cubes;
mod survival;
mod tablist;
mod targets;
mod teams;
mod thrown;
mod time;
mod tnt;
mod totems;
mod touch;
mod towing;
pub mod travel;
mod tripwire;
mod vaults;
mod vehicles;
mod vibrations;
mod village_life;
mod villagers;
mod wardens;
mod waypoints;
mod ways;
mod weather;
mod withers;
mod wolf_armor;
mod wolves;
mod world_access;
mod zombie_horsemen;

pub use admin::STOP;

use levitas_world::hash::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use levitas_protocol::{angle, varint, BlockPos, Writer};
use levitas_registry::packet::play::clientbound;
use levitas_registry::{block, block_has_tag, entity_type, BlockInfo, ItemInfo, SyncedRegistry};
use levitas_world::chunk::pack_heightmap;

use self::dimension::Dimension;
use levitas_world::{is_air, Chunk, Chunks, LightEngine, RegionStorage, Tiles, MAX_Y, MIN_Y};
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use crate::connection::Profile;
use crate::flat::FlatGenerator;
use crate::inventory::{Claim, Inventory, Stack, CRAFTING_GRID, HOTBAR, OFFHAND, SLOTS};
use crate::loot::{LootContext, LootTables};
use crate::recipes::Recipes;
use crate::rng::Rng;
use crate::terrain::{default_workers, Generated, GenerationPool, Terrain};
use crate::text::{Text, WriteText};
use containers::{BlockEntity, Open};
pub use functions::is_macro;
use items::ItemEntity;
use levitas_pumpkin::PumpkinTerrain;
pub use maps::MAX_SCALE as MAX_MAP_SCALE;
use pace::Lap;
use regions::Work;
pub use storage::uuid_string;
pub use storage::WorldKind;
use storage::{LevelData, AUTOSAVE_TICKS, UNLOAD_TICKS};
use survival::MAX_HEALTH;
/// Whether an item is a map that leads somewhere, once drawn.
pub use villagers::is_explorer_map;

/// Chunk radius sent around each player.
/// How many chunks around them players see, from `view-distance`.
pub fn view_distance() -> i32 {
    crate::config::get().view_distance
}
/// Frames a player may have queued before they are disconnected as too slow.
pub const OUTGOING_CAPACITY: usize = 4096;
const TICK: Duration = Duration::from_millis(50);

pub const GAME_MODE_SURVIVAL: u8 = 0;
pub const GAME_MODE_CREATIVE: u8 = 1;
pub const GAME_MODE_ADVENTURE: u8 = 2;
const GAME_EVENT_CHANGE_GAME_MODE: u8 = 3;
/// Heightmap kinds in the chunk packet.
const HEIGHTMAP_WORLD_SURFACE: i32 = 1;
const HEIGHTMAP_MOTION_BLOCKING: i32 = 4;
const HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES: i32 = 5;
const GAME_EVENT_START_WAITING_FOR_CHUNKS: u8 = 13;
/// Player info actions: add player, update game mode, update listed, update latency.
const PLAYER_INFO_ACTIONS: u8 = 0x01 | 0x04 | 0x08 | 0x10;
const PLAYER_INFO_UPDATE_GAME_MODE: u8 = 0x04;
const LEVEL_EVENT_BLOCK_BREAK: i32 = 2001;
const DIG_START: i32 = 0;
const DIG_CANCEL: i32 = 1;
const DIG_FINISH: i32 = 2;
/// A dig is accepted once the client's time would have broken 70% of the block, which
/// allows for network lag, as vanilla does.
const DIG_TOLERANCE: f32 = 0.7;
/// A structure and where it starts.
type StructureSite = (&'static str, [i32; 3]);
const ENTITY_EVENT_MAINHAND_BREAK: i8 = 47;
/// Breaking sound and particles for a helmet; the other armor slots follow it.
const ENTITY_EVENT_HEAD_BREAK: i8 = 49;
const DROP_STACK: i32 = 3;
const DROP_ITEM: i32 = 4;
const RELEASE_USE_ITEM: i32 = 5;
const SWAP_HANDS: i32 = 6;
const STAB: i32 = 7;
const SPECTATOR: u8 = 3;
/// How many items a player may throw from the creative inventory in this many ticks. The
/// wiki has no number: more than anyone clicks.
const CREATIVE_DROPS: u32 = 100;
const CREATIVE_DROPS_TICKS: u64 = 100;
/// Up to how many points of wear Unbreaking has its say about each one.
const MOST_WEAR_ROLLS: i32 = 10_000;
/// Creative clients set this slot to drop an item from the inventory screen.
const CREATIVE_DROP_SLOT: i16 = -1;

/// A length-prefixed packet, shared by every player it is sent to.
pub type Frame = Arc<[u8]>;

static NEXT_ENTITY_ID: AtomicI32 = AtomicI32::new(1);
/// Players on the server, in every dimension.
static ONLINE: AtomicI32 = AtomicI32::new(0);

pub fn online() -> i32 {
    ONLINE.load(Ordering::Relaxed)
}

pub fn next_entity_id() -> i32 {
    next_entity_ids(1)
}

/// `n` entity IDs in a row (the ender dragon's parts follow its own); returns the first.
pub fn next_entity_ids(n: i32) -> i32 {
    regions::ids_set_aside(n).unwrap_or_else(|| NEXT_ENTITY_ID.fetch_add(n, Ordering::Relaxed))
}

/// Something a player did, sent from their connection task to the world.
pub enum Event {
    /// Where the world spawn is now, and which way one looks there.
    WorldSpawn(BlockPos, (f32, f32)),
    Join {
        id: i32,
        profile: Profile,
        out: mpsc::Sender<Frame>,
        /// Lets the world point the connection at another dimension.
        route: travel::Route,
        /// The skin layers and main hand the client told during configuration: they
        /// travel with the player, wherever they log in.
        settings: (u8, u8),
    },
    /// A player handed over from another dimension.
    Arrive(Box<travel::Arrival>),
    /// The client answered a keep-alive after so many milliseconds.
    Pong {
        id: i32,
        ms: i32,
    },
    /// An entity from another dimension.
    Cross(Box<crossing::Traveller>),
    /// The ender pearl of a player landed at `pos` in `to`, another dimension.
    Pearl {
        owner: u128,
        to: Dimension,
        pos: [f64; 3],
    },
    /// Whoever threw these ender pearls died.
    PearlsVanish {
        owner: u128,
    },
    /// A command goes on here.
    CommandRun(Box<command_runs::Run>),
    /// Everything is to be saved now.
    Save,
    /// What time it is in the overworld.
    Time {
        day_time: i64,
        clocks: time::Clocks,
    },
    /// The dimension `from` sends nobody any more, the server being about to stop.
    /// `done` is answered once this one has saved.
    Stopping {
        from: Dimension,
        done: Option<oneshot::Sender<()>>,
    },
    /// A message for every player here, sent from another dimension.
    Announce {
        frame: Frame,
    },
    /// A private message for the player of this name here, sent from another dimension.
    Direct {
        name: String,
        frame: Frame,
    },
    /// A line typed into the server console.
    Console {
        line: String,
    },
    /// Disconnect this player if they are here (kicked or banned elsewhere).
    Kick {
        name: String,
        reason: Text,
    },
    /// A player has another permission level now.
    OpChanged {
        name: String,
        level: u8,
    },
    Leave {
        id: i32,
    },
    /// A client says it is where the teleport of that number put it.
    Arrived {
        id: i32,
        number: i32,
    },
    Move {
        id: i32,
        pos: Option<[f64; 3]>,
        rot: Option<(f32, f32)>,
        on_ground: bool,
    },
    Dig {
        id: i32,
        status: i32,
        pos: BlockPos,
        sequence: i32,
    },
    UseItemOn {
        id: i32,
        hand: i32,
        pos: BlockPos,
        face: i32,
        /// Where on the face the player clicked, each coordinate in 0..=1.
        cursor: [f32; 3],
        sequence: i32,
    },
    UseItem {
        id: i32,
        hand: i32,
        sequence: i32,
    },
    CreativeSlot {
        id: i32,
        slot: i16,
        /// The item in its saved form, `None` for an emptied slot.
        item: Option<Box<levitas_nbt::Compound>>,
    },
    /// A click in an open container. The client reports the resulting slots, which the
    /// server trusts for now (no server-side click simulation yet).
    ContainerClick {
        id: i32,
        window: i32,
        slot: i16,
        button: u8,
        mode: i32,
        changed: Vec<(i16, Claim)>,
        carried: Claim,
    },
    /// The pages written in a book and quill, and its title when signed.
    EditBook {
        id: i32,
        slot: i32,
        pages: Vec<String>,
        title: Option<String>,
    },
    /// The player opened their elytra.
    /// The rider of a mob jumps (a camel's dash).
    RiderJump {
        id: i32,
        power: i32,
    },
    StartGliding {
        id: i32,
    },
    /// A rider pressed the inventory key while on a horse or a chest boat.
    OpenVehicleInventory {
        id: i32,
    },
    /// A crafter slot switched off or on.
    SlotState {
        id: i32,
        window: i32,
        slot: i32,
        enabled: bool,
    },
    /// A recipe picked in the recipe book, once or as often as there is enough for.
    PlaceRecipe {
        id: i32,
        window: i32,
        recipe: i32,
        all: bool,
    },
    /// The player scrolled to an item of a bundle in the open window (-1: to none).
    BundlePick {
        id: i32,
        slot: i32,
        item: i32,
    },
    /// One of the four recipe books opened or closed, or its filter switched.
    RecipeBookSettings {
        id: i32,
        book: i32,
        open: bool,
        filter: bool,
    },
    /// A new recipe looked at in the book.
    RecipeSeen {
        id: i32,
        recipe: i32,
    },
    ContainerButton {
        id: i32,
        window: i32,
        button: i32,
    },
    /// The name typed into an anvil's box.
    RenameItem {
        id: i32,
        name: String,
    },
    /// A trade picked on a villager's trading screen.
    SelectTrade {
        id: i32,
        index: i32,
    },
    /// The text typed into a sign's editor.
    SignUpdate {
        id: i32,
        pos: BlockPos,
        front: bool,
        lines: [String; 4],
    },
    /// The effects chosen in a beacon window.
    SetBeacon {
        id: i32,
        primary: Option<i32>,
        secondary: Option<i32>,
    },
    ContainerClose {
        id: i32,
        window: i32,
    },
    HeldSlot {
        id: i32,
        slot: i16,
    },
    Swing {
        id: i32,
        hand: i32,
    },
    /// The player clicked "Leave Bed".
    LeaveBed {
        id: i32,
    },
    /// The player attacked an entity.
    Attack {
        id: i32,
        target: i32,
    },
    /// The player used the item in `hand` on an entity.
    /// A right-click on an entity at a point on it, relative to its position.
    UseEntityAt {
        id: i32,
        target: i32,
        hand: i32,
        at: [f64; 3],
    },
    Sprint {
        id: i32,
        sprinting: bool,
    },
    Sneak {
        id: i32,
        sneaking: bool,
        forward: bool,
        /// All the keys, as the Player Input packet's flags (`riding_input.rs`).
        input: u8,
    },
    /// A creative player started or stopped flying.
    Flying {
        id: i32,
        flying: bool,
    },
    /// Where a player's client moved the boat they ride.
    MoveVehicle {
        id: i32,
        pos: [f64; 3],
        yaw: f32,
    },
    PaddleBoat {
        id: i32,
        left: bool,
        right: bool,
    },
    Respawn {
        id: i32,
    },
    /// The client's skin layers (bit mask) and main hand (0 left, 1 right).
    Settings {
        id: i32,
        skin_parts: u8,
        main_hand: u8,
    },
    /// The statistics screen opened and asks for the numbers.
    RequestStats {
        id: i32,
    },
    Chat {
        id: i32,
        message: String,
    },
    Command {
        id: i32,
        command: String,
    },
    /// The client asks what may come next in a command.
    Suggest {
        id: i32,
        request: i32,
        text: String,
    },
    /// The client asks for another game mode (F3+N and F3+F4).
    ChangeMode {
        id: i32,
        mode: i32,
    },
    /// A spectator clicked on an entity, to look through its eyes.
    Spectate {
        id: i32,
        target: Option<i32>,
    },
    /// A spectator picked someone in the teleport menu.
    SpectatorTeleport {
        id: i32,
        to: u128,
    },
    /// Save everything and disconnect everyone; `done` is signalled when finished.
    Shutdown {
        done: oneshot::Sender<()>,
    },
}

/// How to create a world when `dir` has none yet.
#[derive(Debug, Clone, Copy)]
pub struct NewWorld {
    pub kind: WorldKind,
    /// The seed; random when `None`.
    pub seed: Option<i64>,
}

/// Starts the world tasks for the world saved in `dir` (created as `new` if missing),
/// one per dimension, and returns the overworld's channel, where connections start.
pub fn spawn(dir: impl Into<PathBuf>, new: NewWorld) -> mpsc::Sender<Event> {
    let dir = dir.into();
    let (overworld, generated) = World::new(dir.clone(), new);
    // The other dimensions share the overworld's seed and kind.
    let shared = NewWorld {
        kind: overworld.kind,
        seed: Some(overworld.seed),
    };
    let mut worlds = vec![(overworld, generated)];
    for dimension in Dimension::ALL.into_iter().skip(1) {
        worlds.push(World::new_in(dir.clone(), shared, dimension));
    }
    let channels: Vec<_> = worlds.iter().map(|_| mpsc::channel(1024)).collect();
    let senders: HashMap<Dimension, mpsc::Sender<Event>> = worlds
        .iter()
        .zip(&channels)
        .map(|((w, _), (tx, _))| (w.dimension, tx.clone()))
        .collect();
    let overworld_tx = senders[&Dimension::Overworld].clone();
    let tab = tablist::TabList::default();
    // The scoreboard and the data packs are the whole server's.
    let (board, functions, sequences, pace) = {
        let first = &worlds[0].0;
        (
            first.board.clone(),
            first.functions.clone(),
            first.sequences.clone(),
            first.pace.clone(),
        )
    };
    for ((mut world, generated), (_, rx)) in worlds.into_iter().zip(channels) {
        world.tab = tab.clone();
        world.board = board.clone();
        world.functions = functions.clone();
        world.sequences = sequences.clone();
        world.pace = pace.clone();
        world.links = senders
            .iter()
            .filter(|(&d, _)| d != world.dimension)
            .map(|(&d, tx)| (d, tx.clone()))
            .collect();
        tokio::spawn(world.run(rx, generated));
    }
    overworld_tx
}

/// The terrain generator for a dimension of a world of this kind. The Nether is the
/// Nether in flat worlds too.
fn terrain_for(kind: WorldKind, seed: i64, dimension: Dimension) -> Arc<dyn Terrain> {
    match (dimension, kind) {
        (Dimension::Nether, _) => Arc::new(PumpkinTerrain::nether(seed)),
        (Dimension::End, _) => Arc::new(PumpkinTerrain::end(seed)),
        (Dimension::Overworld, WorldKind::Flat) => Arc::new(FlatGenerator::new()),
        (Dimension::Overworld, WorldKind::Noise) => Arc::new(PumpkinTerrain::new(seed)),
    }
}

struct Player {
    profile: Profile,
    out: mpsc::Sender<Frame>,
    mode: u8,
    /// The game mode before this one, which the F3+N key goes back to.
    previous_mode: Option<u8>,
    /// Whose eyes a spectator looks through.
    camera: Option<i32>,
    /// The statistics objectives count, as they were last tick.
    counted: HashMap<(i32, i32), i32>,
    /// What the scoreboard last knew of them, and how much news of it they heard.
    followed: Option<(u64, scoreboard::State)>,
    heard: u64,
    pos: [f64; 3],
    yaw: f32,
    pitch: f32,
    on_ground: bool,
    /// Position other players last saw, to compute relative moves without drift.
    sent_pos: [f64; 3],
    moved: bool,
    center: (i32, i32),
    loaded: HashSet<(i32, i32)>,
    inventory: Inventory,
    held: usize,
    health: f32,
    food: i32,
    saturation: f32,
    exhaustion: f32,
    /// Ticks since the last natural heal or starvation damage.
    food_timer: u32,
    fall_distance: f64,
    sprinting: bool,
    sneaking: bool,
    alive: bool,
    /// Skin layers the client shows (bit mask) and its main hand (0 left, 1 right).
    skin_parts: u8,
    main_hand: u8,
    /// Hand and start tick of the food being eaten.
    eating: Option<(i32, u64)>,
    /// The block being dug in survival and the tick digging started.
    digging: Option<(BlockPos, u64)>,
    /// A drag across inventory slots in progress.
    drag: crate::click::Drag,
    /// Health, food or saturation changed and the client has not been told.
    health_dirty: bool,
    /// A container window open besides the inventory.
    open: Option<Open>,
    next_window: i32,
    /// Set when the player's outgoing queue overflowed or closed.
    kicked: bool,
    /// The head of the bed the player is lying in, and for how many ticks.
    sleeping: Option<BlockPos>,
    sleep_ticks: u32,
    /// The bed the player respawns at.
    respawn: Option<BlockPos>,
    /// Whether `respawn` was set by /spawnpoint (and needs no bed).
    respawn_forced: bool,
    /// The dimension `respawn` is in, and the way a player faces there.
    respawn_in: Dimension,
    respawn_yaw: f32,
    /// The dimension the player is in (or on the way to).
    in_dimension: Dimension,
    /// Until which tick their first move after coming into this dimension has to be near
    /// where they are; none once they made it.
    arrived: Option<u64>,
    arrival: arrivals::Arrival,
    /// The saved player file as it was read: keys Levitas does not manage (the ender
    /// chest, the recipe book, abilities, ...) are written back unchanged.
    saved_extra: levitas_nbt::Compound,
    /// The enchantment attributes the client was last sent (None: send them again).
    sent_attributes: Option<attributes::Modifiers>,
    /// What `/attribute` changed.
    attributes: command_attributes::Tuned,
    /// What the items they hold and wear change (`item_attributes.rs`).
    item_modifiers: Vec<(i32, attributes::Modifier)>,
    /// What their locator bar shows, and the effects over all they see.
    waypoints: waypoints::Waypoints,
    post_effects: Vec<String>,
    /// Tick the attack charge last started over (after an attack or switching items).
    attack_reset: u64,
    /// Hand and start tick of a bow being drawn.
    pub(super) drawing: Option<(i32, u64)>,
    /// Experience level, points towards the next level, and points collected in all.
    xp_level: i32,
    xp_points: i32,
    xp_total: i32,
    /// Ticks of air left under water (300 when full), ticks left burning, and ticks
    /// until lava, fire or magma can hurt again.
    air: i32,
    fire_ticks: i32,
    hazard_cooldown: u32,
    /// Where the player's connection sends its events; switched on changing dimension.
    route: Option<travel::Route>,
    /// The player's permission level: 0, or up to 4 for operators.
    level: u8,
    /// When they last did something, for the idle timeout.
    active: std::time::Instant,
    /// Ticks spent standing in a portal, and ticks until one may take them again.
    portal_ticks: u32,
    portal_cooldown: u32,
    /// What cannot be used again yet.
    cooldowns: cooldowns::Cooldowns,
    ways: ways::Ways,
    /// Whether they are watching the credits, on their way out of the End.
    credits: bool,
    watching: server_info::Watching,
    /// The boat or minecart the player sits in.
    riding: Option<i32>,
    /// What they ride, and where it was a tick ago (`stats.rs`).
    rode: Option<(i32, [f64; 3])>,
    /// Whether the player holds the forward key (to push a minecart).
    forward: bool,
    /// The movement keys held, as the Player Input packet's flags (`riding_input.rs`).
    input: u8,
    /// Hand and start tick of a raised shield.
    blocking: Option<(i32, u64)>,
    /// Tick from which the shield can be raised again, after an axe knocked it down.
    shield_ready: u64,
    /// Ticks left of the short invulnerability after being hurt, and the hit that
    /// started it: only harder hits get through meanwhile, and only by the difference.
    hurt_ticks: u32,
    last_damage: f32,
    /// Active status effects, and the extra health absorption gives.
    effects: Vec<effects::ActiveEffect>,
    absorption: f32,
    /// Seeds what enchanting tables offer; changes with every enchanting.
    enchant_seed: i32,
    /// A spear held lowered for a charge.
    lowered: Option<Box<player_spears::Lowered>>,
    /// The latest step the player took (or their mount, or boat), and when.
    step: ([f64; 3], u64),
    /// Hand using a spyglass.
    pub using_spyglass: Option<i32>,
    /// The block being brushed, if any.
    pub brushing: Option<archaeology::Brushing>,
    /// Gliding with an elytra.
    pub gliding: bool,
    /// Swimming (sprinting under water).
    pub swimming: bool,
    /// Flying about in creative mode, as the client says.
    pub flying: bool,
    /// The gear last shown to others.
    looks: player_looks::Looks,
    /// The flags and pose last sent to others.
    pub shown_pose: (u8, i32),
    /// Dimension and position where the player last died (for recovery compass).
    pub last_death: Option<(&'static str, BlockPos)>,
    /// Maps this player's client has been sent in full.
    pub known_maps: HashSet<i32>,
    /// Which advancement criteria the player has met, and which they were shown.
    pub advancements: advancements::Progress,
    pub stats: stats::Stats,
    /// The type of mob that last hurt the player, and when (for killed_by).
    pub hurt_by: Option<(i32, u64)>,
    /// The parrots on the left and right shoulder, saved whole as vanilla saves them.
    pub shoulders: [Option<levitas_nbt::Compound>; 2],
    /// The recipes they know, and how they have their recipe book open.
    pub recipe_book: recipe_book::RecipeBook,
    /// The item scrolled to in a bundle: the bundle's window slot and the item's place.
    bundle_pick: Option<(usize, usize)>,
    /// Since when, and how many, items were thrown from the creative inventory.
    creative_drops: (u64, u32),
}

impl Player {
    fn new(profile: Profile, out: mpsc::Sender<Frame>, spawn: [f64; 3]) -> Self {
        let profile_seed = profile.uuid as i32;
        Self {
            profile,
            out,
            mode: gamemodes::default(),
            previous_mode: None,
            camera: None,
            counted: HashMap::default(),
            followed: None,
            heard: 0,
            pos: spawn,
            yaw: 0.0,
            pitch: 0.0,
            on_ground: true,
            sent_pos: spawn,
            moved: false,
            center: (
                (spawn[0] / 16.0).floor() as i32,
                (spawn[2] / 16.0).floor() as i32,
            ),
            loaded: HashSet::default(),
            inventory: Inventory::new(),
            held: 0,
            health: MAX_HEALTH,
            food: 20,
            saturation: 5.0,
            exhaustion: 0.0,
            food_timer: 0,
            fall_distance: 0.0,
            sprinting: false,
            sneaking: false,
            alive: true,
            skin_parts: 0,
            main_hand: 1,
            eating: None,
            digging: None,
            drag: Default::default(),
            health_dirty: false,
            open: None,
            next_window: 0,
            kicked: false,
            sleeping: None,
            sleep_ticks: 0,
            respawn: None,
            respawn_forced: false,
            respawn_in: Dimension::Overworld,
            respawn_yaw: 0.0,
            in_dimension: Dimension::Overworld,
            arrived: None,
            arrival: Default::default(),
            saved_extra: levitas_nbt::Compound::new(),
            sent_attributes: None,
            attributes: Default::default(),
            item_modifiers: Vec::new(),
            waypoints: Default::default(),
            post_effects: Vec::new(),
            attack_reset: 0,
            drawing: None,
            xp_level: 0,
            xp_points: 0,
            xp_total: 0,
            air: 300,
            fire_ticks: 0,
            hazard_cooldown: 0,
            route: None,
            level: 0,
            active: std::time::Instant::now(),
            portal_ticks: 0,
            portal_cooldown: 0,
            cooldowns: Default::default(),
            ways: Default::default(),
            credits: false,
            watching: Default::default(),
            riding: None,
            rode: None,
            forward: false,
            input: 0,
            blocking: None,
            shield_ready: 0,
            hurt_ticks: 0,
            last_damage: 0.0,
            effects: Vec::new(),
            absorption: 0.0,
            enchant_seed: profile_seed,
            lowered: None,
            step: ([0.0; 3], 0),
            using_spyglass: None,
            brushing: None,
            gliding: false,
            swimming: false,
            flying: false,
            looks: Default::default(),
            shown_pose: (0, 0),
            last_death: None,
            known_maps: HashSet::default(),
            advancements: advancements::Progress::default(),
            stats: stats::Stats::default(),
            hurt_by: None,
            shoulders: [None, None],
            recipe_book: recipe_book::RecipeBook::default(),
            bundle_pick: None,
            creative_drops: (0, 0),
        }
    }

    fn deliver(&mut self, frame: &Frame) {
        if let Err(e) = self.out.try_send(frame.clone()) {
            if !self.kicked && matches!(e, mpsc::error::TrySendError::Full(_)) {
                warn!(
                    "{} cannot keep up with the server and is dropped",
                    self.profile.name
                );
            }
            self.kicked = true;
        }
    }

    /// Whether they can be hurt and use things up, as in survival and adventure mode.
    fn survival(&self) -> bool {
        matches!(self.mode, GAME_MODE_SURVIVAL | GAME_MODE_ADVENTURE)
    }

    /// Where the player's eyes are, which way they look, and how far they reach.
    fn eye_ray(&self) -> ([f64; 3], [f64; 3], f64) {
        let eye_height = if self.gliding || self.swimming {
            0.4
        } else if self.sneaking {
            1.27
        } else {
            1.62
        };
        let eye = [self.pos[0], self.pos[1] + eye_height, self.pos[2]];
        let (yaw, pitch) = (
            f64::from(self.yaw).to_radians(),
            f64::from(self.pitch).to_radians(),
        );
        let look = [
            -yaw.sin() * pitch.cos(),
            -pitch.sin(),
            yaw.cos() * pitch.cos(),
        ];
        let reach = if self.survival() { 4.5 } else { 5.0 };
        let id = levitas_registry::attribute::BLOCK_INTERACTION_RANGE;
        let reach = self.attribute(id, reach);
        (eye, look, reach)
    }

    /// Inventory slot of the item in `hand` (0 main hand, 1 offhand).
    fn hand_slot(&self, hand: i32) -> usize {
        if hand == 0 {
            HOTBAR + self.held
        } else {
            OFFHAND
        }
    }
}

struct World {
    /// Which dimension this world task runs.
    dimension: Dimension,
    /// The other dimensions' world tasks.
    links: HashMap<Dimension, mpsc::Sender<Event>>,
    /// One forwarder per other dimension, so what is sent there (travellers, and
    /// server-wide messages, the tab list's adds and removes among them) arrives in the
    /// order it was sent.
    forwarders: HashMap<Dimension, mpsc::UnboundedSender<Event>>,
    /// The player list of the whole server, shared with the other dimensions.
    tab: tablist::TabList,
    /// The server's scoreboard, teams, boss bars and command storage, and what of it
    /// matters every tick.
    board: scoreboard::Shared,
    glance: scoreboard::Glance,
    /// Its data packs.
    functions: functions::Functions,
    /// Random sequences by name.
    sequences: sequences::Sequences,
    /// How fast the game runs, and what this world made of it so far.
    pace: pace::Pace,
    runner: pace::Runner,
    /// Chunks kept loaded by command.
    forced: forced_chunks::Forced,
    /// Whether a search for a structure or biome is under way.
    searching: command_runs::Busy,
    /// Markers, interactions and displays.
    stills: entities::Entities<entity_data::Still>,
    /// Nether portals in the chunks not in memory, for travellers to come out of.
    portals: portal_index::Portals,
    /// Who and what is on the way between this dimension and the others.
    crossing: crossing::Crossings,
    border: border::Border,
    /// Commands other dimensions have a part in.
    orders: orders::Orders,
    /// The world folder: level.dat, data/, dimensions/ and players/.
    dir: PathBuf,
    storage: RegionStorage,
    /// Mobs are saved apart from blocks, in `entities/` region files like vanilla.
    entity_storage: RegionStorage,
    mobs: mob_index::Mobs,
    /// The mob whose turn it is: `tick_mobs` takes it out of `mobs` meanwhile.
    acting: Option<mobs::Acting>,
    /// The projectile that hits right now, while its damage is dealt (`deeds.rs`).
    missile: Option<deeds::Missile>,
    /// The blow that kills the mob dying right now: its damage type, and the entity
    /// behind it.
    blow: Option<(String, Option<i32>)>,
    /// Whether a charged creeper blows up right now and no mob has lost its head to it
    /// yet: only the first does.
    head_due: bool,
    /// Whether the blow being struck right now is a mace's smash (`mace.rs`).
    smashing: bool,
    /// What the acting mob gets back for its blows, once its turn is over.
    retaliations: Vec<mobs::Retaliation>,
    /// The cats, ocelots and wolves other mobs keep away from, listed anew every tick
    /// (`cats.rs`).
    scarers: Vec<(i32, mobs::MobKind, [f64; 3])>,
    /// Players hurt since foxes last looked, and by whom (`foxes.rs`).
    fox_defences: Vec<(i32, i32)>,
    arrows: entities::Entities<arrows::Arrow>,
    orbs: entities::Entities<experience::XpOrb>,
    /// Loaded chunks that held mobs at the last save, so emptied ones are saved too.
    mob_chunks: HashSet<(i32, i32)>,
    /// Saved entities Levitas does not handle (horses, cats, chest minecarts, ...), by
    /// entity chunk, written back unchanged; and entity chunks that could not be read,
    /// which are never written over.
    kept_entities: HashMap<(i32, i32), Vec<levitas_nbt::Compound>>,
    unreadable_entities: HashSet<(i32, i32)>,
    biome_spawns: Arc<mobs::BiomeSpawns>,
    structure_spawns: Arc<mobs::StructureSpawns>,
    /// Monuments and pillager outposts found near each chunk monsters tried to spawn in.
    structure_cache: HashMap<(i32, i32), Vec<StructureSite>>,
    chunks: Chunks,
    /// What `sky_darken` last said, and for which time of day, rain and thunder.
    darkened: std::cell::Cell<((i64, u32, u32), i32)>,
    /// Chunks changed since they were last saved.
    dirty: HashSet<(i32, i32)>,
    /// What saved chunks hold that Levitas does not handle, written back unchanged.
    kept: Tiles<storage::KeptChunkData>,
    /// Chunks on disk that could not be read: they are served regenerated for now but
    /// never saved, so the original stays as it was.
    unreadable: HashSet<(i32, i32)>,
    spawn: [f64; 3],
    players: entities::Entities<Player>,
    items: entities::Entities<ItemEntity>,
    falling_blocks: entities::Entities<falling::FallingBlock>,
    /// Lit TNT waiting to explode.
    tnt: entities::Entities<tnt::PrimedTnt>,
    fireballs: entities::Entities<fireballs::Fireball>,
    /// Ender pearls, snowballs and eggs in flight.
    thrown: entities::Entities<thrown::Thrown>,
    bullets: entities::Entities<shulkers::Bullet>,
    /// Crafters whose mouths are open.
    open_crafters: Vec<BlockPos>,
    /// The container broken last, until its item drops (`shulker_boxes.rs`).
    broken: Option<shulker_boxes::Broken>,
    /// Module-wide state of the mob modules behind `kin.rs`, by module name.
    #[allow(dead_code)]
    kin_state: kin::States,
    /// Where the blocks that feel or hear what goes on around them are.
    block_index: block_index::BlockIndex,
    vibrations: vibrations::Vibrations,
    /// Fishing bobbers out, by entity ID.
    bobbers: entities::Entities<fishing::Bobber>,
    /// Lightning bolts on show: their entity IDs and the tick they go.
    bolts: Vec<(conditions::Subject, u64)>,
    /// Where structures are, as far as anyone asked (`conditions.rs`).
    structure_spots: std::cell::RefCell<conditions::StructureSpots>,
    pub area_effect_clouds: entities::Entities<clouds::AreaEffectCloud>,
    pub raids: HashMap<u32, raids::Raid>,
    pub evoker_fangs: entities::Entities<raids::EvokerFang>,
    pub next_raid_id: u32,
    boats: entities::Entities<boats::Boat>,
    carts: entities::Entities<minecarts::Cart>,
    /// Firework rockets in flight.
    rockets: entities::Entities<rockets::Rocket>,
    /// Bells rung lately, and until when villagers near them hide.
    bell_alarms: Vec<(BlockPos, u64)>,
    /// Ticks until phantoms next try to find sleepless players.
    phantom_timer: u32,
    /// Item frames and paintings.
    hanging: entities::Entities<hanging::Hanging>,
    armor_stands: entities::Entities<armor_stands::ArmorStand>,
    crystals: entities::Entities<crystals::Crystal>,
    gateways: gateways::Gateways,
    /// Detector rails a cart is powering.
    detectors: HashSet<BlockPos>,
    eyes: entities::Entities<end_portal::EyeOfEnder>,
    /// The End's dragon fight, once started.
    fight: Option<end_fight::Fight>,
    /// Blocks changed this tick, for redstone to look around.
    redstone_dirty: Vec<BlockPos>,
    /// What redstone keeps track of beside the blocks themselves.
    circuits: redstone::Circuits,
    /// Pistons about to move and the blocks on their way.
    pistons: piston::Pistons,
    block_entities: block_entities::BlockEntities,
    scheduled: block_ticks::BlockTicks,
    terrain: Arc<dyn Terrain>,
    /// Workers generating chunks for expensive terrain.
    generation: Option<GenerationPool>,
    /// Chunks requested from the workers and not back yet.
    /// With whether more than players who would see them need them.
    generating: HashMap<(i32, i32), bool>,
    /// Those who read chunks beside the ticks, in worlds of real terrain; the chunks they
    /// are at, each with the number of the request; and how many requests there were.
    readers: Option<reading::Readers>,
    reading: HashMap<(i32, i32), (u64, bool)>,
    requests: u64,
    /// Chunks still to save, of some their mobs, and how many of them each tick.
    saving: Vec<((i32, i32), bool)>,
    saving_at_once: usize,
    /// Chunks nobody saw lately, to let go, and how many of them each tick.
    leaving: Vec<(i32, i32)>,
    leaving_at_once: usize,
    /// Keeps light right as blocks change.
    light: LightEngine,
    fluid_ticks: fluids::FluidTicks,
    /// Time of day in ticks (0 is sunrise); unlike `tick`, sleeping moves it on.
    day_time: i64,
    /// How the world clocks run, and what the End's shows (`time.rs`).
    clocks: time::Clocks,
    /// Which way one looks at the world spawn.
    spawn_look: (f32, f32),
    weather: time::Weather,
    seed: i64,
    kind: WorldKind,
    loot: Arc<LootTables>,
    recipes: Arc<Recipes>,
    rng: Rng,
    tick: u64,
    /// Ticks spent while the game stood still (`/tick freeze`).
    still: u64,
    /// Maps used here, loaded as needed (see `maps.rs`).
    maps: HashMap<i32, maps::MapData>,
    /// Set while this is only a part of a world (`regions.rs`).
    part: Option<regions::Part>,
    /// Entity IDs that were set aside for parts, and not needed.
    spare_ids: std::collections::VecDeque<(i32, i32)>,
    /// Whether parts tick one after the other: with so few cores that threads gain nothing.
    one_by_one: bool,
}

/// Which heightmaps of a chunk packet a block counts in, a bit for each: the surface, what
/// stops motion, and that without leaves.
fn in_heightmaps(state: u16) -> u8 {
    static TABLE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let row = |s: u16| {
        let blocking = !levitas_registry::collision_boxes(s).is_empty()
            || crate::blocks::fluid::fluid_at(s).is_some();
        let leaves = block_has_tag(s, "minecraft:leaves");
        u8::from(!is_air(s)) | u8::from(blocking) << 1 | u8::from(blocking && !leaves) << 2
    };
    let states = 0..levitas_registry::BLOCK_STATE_COUNT as u16;
    TABLE.get_or_init(|| states.map(row).collect())[usize::from(state)]
}

fn frame(packet: Writer) -> Frame {
    packet.into_frame().into()
}

impl World {
    /// The overworld of the world in `dir`.
    fn new(
        dir: PathBuf,
        new: NewWorld,
    ) -> (Self, tokio::sync::mpsc::UnboundedReceiver<Vec<Generated>>) {
        Self::new_in(dir, new, Dimension::Overworld)
    }

    fn new_in(
        dir: PathBuf,
        new: NewWorld,
        dimension: Dimension,
    ) -> (Self, tokio::sync::mpsc::UnboundedReceiver<Vec<Generated>>) {
        if dimension == Dimension::Overworld {
            let problems = storage::upgrade_layout(&dir);
            if !problems.is_empty() {
                for problem in &problems {
                    tracing::error!("{problem}");
                }
                // Starting would hide the old data behind the new folders for good.
                eprintln!(
                    "Levitas did not start: the world could not be moved into the 26.3 layout."
                );
                std::process::exit(1);
            }
        }
        let existing = LevelData::load(&dir);
        let created = existing.is_none();
        let mut level = existing.unwrap_or_else(|| LevelData {
            spawn: [0, 0, 0],
            time: 0,
            day_time: 0,
            clocks: time::Clocks::load(None, 0),
            packs: Default::default(),
            look: (0.0, 0.0),
            weather: time::Weather::default(),
            seed: new
                .seed
                .unwrap_or_else(|| Rng::from_time().next_u64() as i64),
            kind: new.kind,
            next_map_id: 0,
        });
        let terrain = terrain_for(level.kind, level.seed, dimension);
        if created && dimension == Dimension::Overworld {
            level.spawn = terrain.spawn_point();
            info!("created a new {:?} world, seed {}", level.kind, level.seed);
        }
        if dimension == Dimension::Overworld {
            info!("world folder: {}", dir.display());
        }
        let folder = dimension.folder(&dir);
        let (generation, generated) = if terrain.is_cheap() {
            (None, tokio::sync::mpsc::unbounded_channel().1)
        } else {
            let (pool, generated) = GenerationPool::start(Arc::clone(&terrain), default_workers());
            (Some(pool), generated)
        };
        let storage = RegionStorage::new(folder.join("region"));
        let entity_storage = RegionStorage::new(folder.join("entities"));
        let readers = generation
            .is_some()
            .then(|| reading::Readers::start(&storage, &entity_storage, dimension.has_sky()));
        let world = Self {
            dimension,
            links: HashMap::default(),
            forwarders: HashMap::default(),
            tab: tablist::TabList::default(),
            board: Default::default(),
            glance: Default::default(),
            functions: Default::default(),
            sequences: Default::default(),
            pace: Default::default(),
            runner: Default::default(),
            forced: forced_chunks::load(&folder),
            searching: Default::default(),
            stills: entities::Entities::default(),
            portals: portal_index::Portals::load(&folder),
            border: border::Border::load(&folder),
            crossing: Default::default(),
            orders: Default::default(),
            storage,
            entity_storage,
            mobs: mob_index::Mobs::default(),
            scarers: Vec::new(),
            fox_defences: Vec::new(),
            acting: None,
            missile: None,
            blow: None,
            head_due: false,
            smashing: false,
            retaliations: Vec::new(),
            arrows: entities::Entities::default(),
            orbs: entities::Entities::default(),
            mob_chunks: HashSet::default(),
            kept_entities: HashMap::default(),
            unreadable_entities: HashSet::default(),
            biome_spawns: mobs::BiomeSpawns::shared(),
            structure_spawns: mobs::StructureSpawns::shared(),
            structure_cache: HashMap::default(),
            dir,
            chunks: Chunks::default(),
            darkened: std::cell::Cell::new(((i64::MIN, 0, 0), 0)),
            dirty: HashSet::default(),
            spawn: [
                f64::from(level.spawn[0]) + 0.5,
                f64::from(level.spawn[1]),
                f64::from(level.spawn[2]) + 0.5,
            ],
            players: entities::Entities::default(),
            items: entities::Entities::default(),
            falling_blocks: entities::Entities::default(),
            tnt: entities::Entities::default(),
            fireballs: entities::Entities::default(),
            thrown: entities::Entities::default(),
            bullets: entities::Entities::default(),
            open_crafters: Vec::new(),
            broken: None,
            kin_state: HashMap::default(),
            block_index: Default::default(),
            vibrations: Default::default(),
            bobbers: entities::Entities::default(),
            bolts: Vec::new(),
            structure_spots: Default::default(),
            area_effect_clouds: entities::Entities::default(),
            raids: HashMap::default(),
            evoker_fangs: entities::Entities::default(),
            next_raid_id: 1,
            boats: entities::Entities::default(),
            carts: entities::Entities::default(),
            rockets: entities::Entities::default(),
            bell_alarms: Vec::new(),
            phantom_timer: 1200,
            hanging: entities::Entities::default(),
            armor_stands: entities::Entities::default(),
            crystals: entities::Entities::default(),
            gateways: gateways::Gateways::default(),
            detectors: HashSet::default(),
            eyes: entities::Entities::default(),
            fight: None,
            redstone_dirty: Vec::new(),
            circuits: redstone::Circuits::default(),
            pistons: piston::Pistons::default(),
            block_entities: block_entities::BlockEntities::default(),
            kept: Tiles::default(),
            unreadable: HashSet::default(),
            scheduled: block_ticks::BlockTicks::default(),
            terrain,
            generation,
            generating: HashMap::default(),
            readers,
            reading: HashMap::default(),
            requests: 0,
            saving: Vec::new(),
            saving_at_once: 0,
            leaving: Vec::new(),
            leaving_at_once: 0,
            light: LightEngine::new(),
            fluid_ticks: fluids::FluidTicks::default(),
            day_time: level.day_time,
            clocks: level.clocks,
            spawn_look: level.look,
            weather: level.weather.clone(),
            seed: level.seed,
            kind: level.kind,
            loot: LootTables::shared(),
            recipes: Recipes::shared(),
            rng: Rng::from_time(),
            tick: level.time.max(0) as u64,
            still: 0,
            maps: HashMap::default(),
            part: None,
            spare_ids: Default::default(),
            one_by_one: std::thread::available_parallelism().map_or(1, usize::from) < 3,
        };
        let mut world = world;
        world.load_raids();
        if dimension == Dimension::Overworld {
            world.board.load(&world.dir);
            world.sequences.load(&world.dir);
            world
                .functions
                .load(&world.dir, storage::data_packs(&world.dir).as_ref());
        }
        (world, generated)
    }

    async fn run(
        mut self,
        mut events: mpsc::Receiver<Event>,
        mut generated: tokio::sync::mpsc::UnboundedReceiver<Vec<Generated>>,
    ) {
        let mut next = tokio::time::Instant::now();
        loop {
            tokio::select! {
                event = events.recv() => match event {
                    Some(event) => self.handle(event),
                    None => return,
                },
                () = tokio::time::sleep_until(next) => {
                    let started = tokio::time::Instant::now();
                    // What piled up is part of the work of the tick, and of its time.
                    let work = std::time::Instant::now();
                    self.catch_up(&mut events, &mut generated);
                    self.paced_tick_since(work);
                    // Ticks missed are not made up for.
                    let wait = self.runner.wait(&self.pace);
                    next = (next + wait).max(started);
                    if wait.is_zero() {
                        // Even in a sprint the others get their turn.
                        tokio::task::yield_now().await;
                    }
                }
                Some(area) = generated.recv() => self.area_generated(area),
                found = reading::Readers::next(&mut self.readers) => self.chunks_read(found),
            }
            self.after_event();
        }
    }

    /// Takes in all that came before a tick. When ticks take longer than they should, the
    /// next one is always due, and without this whatever players do would pile up.
    fn catch_up(
        &mut self,
        events: &mut mpsc::Receiver<Event>,
        generated: &mut mpsc::UnboundedReceiver<Vec<Generated>>,
    ) {
        for _ in 0..events.len() {
            let Ok(event) = events.try_recv() else {
                break;
            };
            self.handle(event);
            self.after_event();
        }
        while let Ok(area) = generated.try_recv() {
            self.area_generated(area);
            self.after_event();
        }
        self.take_in_read();
        self.after_event();
    }

    /// What a click or a step set off works itself out before the next event.
    fn after_event(&mut self) {
        self.tick_redstone();
        let kicked: Vec<i32> = self
            .players
            .iter()
            .filter(|(_, p)| p.kicked)
            .map(|(&id, _)| id)
            .collect();
        for id in kicked {
            self.leave(id);
        }
    }

    fn handle(&mut self, event: Event) {
        self.is_active(&event);
        let Some(event) = self.allowed_to_spectators(event) else {
            return;
        };
        match event {
            Event::Join {
                id,
                profile,
                out,
                route,
                settings,
            } => self.log_in(crossing::Login {
                id,
                profile,
                out,
                route,
                settings,
            }),
            Event::Arrive(arrival) => self.player_comes(arrival),
            Event::Cross(traveller) => self.entity_comes(traveller),
            Event::PearlsVanish { owner } => self.pearls_vanish(owner),
            Event::Pearl { owner, to, pos } => self.pearl_calls(owner, to, pos),
            Event::CommandRun(run) => self.carry_on(run),
            Event::Save => self.save_all(),
            Event::Pong { id, ms } => self.ponged(id, ms),
            Event::Arrived { id, number } => self.teleport_confirmed(id, number),
            Event::Time { day_time, clocks } => self.clock_set(day_time, clocks),
            Event::WorldSpawn(pos, look) => {
                self.spawn = [
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y),
                    f64::from(pos.z) + 0.5,
                ];
                self.tell_world_spawn(pos, look);
            }
            Event::Stopping { from, done } => self.stopped_sending(from, done),
            Event::Announce { frame } => self.announce_here(&frame),
            Event::Direct { name, frame } => {
                let here = self.players.values_mut();
                for p in here
                    .chain(self.crossing.waiting_players())
                    .filter(|p| p.profile.name.eq_ignore_ascii_case(&name))
                {
                    p.deliver(&frame);
                }
            }
            Event::Console { line } => self.console(&line),
            Event::Kick { name, reason } => self.kick_here(&name, &reason),
            Event::OpChanged { name, level } => self.level_changed_here(&name, level),
            Event::Leave { id } => self.leave(id),
            Event::Move {
                id,
                pos,
                rot,
                on_ground,
            } => {
                if self.moves_elsewhere(id) {
                    return;
                }
                let before = self.players.get(&id).map(|p| p.pos);
                self.move_player(id, pos, rot, on_ground);
                if let Some(before) = before {
                    player_spears::stepped(self, id, before);
                }
            }
            Event::Dig {
                id,
                status,
                pos,
                sequence,
            } => self.dig(id, status, pos, sequence),
            Event::UseItemOn {
                id,
                hand,
                pos,
                face,
                cursor,
                sequence,
            } => vibrations::using_block(self, id, hand, pos, |w| {
                w.use_item_on(id, hand, pos, face, cursor, sequence)
            }),
            Event::UseItem { id, hand, sequence } => self.use_item(id, hand, sequence),
            Event::CreativeSlot { id, slot, item } => self.creative_item(id, slot, item.as_deref()),
            Event::ContainerClick {
                id,
                window,
                slot,
                button,
                mode,
                changed,
                carried,
            } => self.container_click(id, window, slot, button, mode, changed, carried),
            Event::ContainerClose { id, window } => self.container_closed(id, window),
            Event::SignUpdate {
                id,
                pos,
                front,
                lines,
            } => self.update_sign(id, pos, front, lines),
            Event::SelectTrade { id, index } => self.select_trade(id, index),
            Event::SetBeacon {
                id,
                primary,
                secondary,
            } => self.set_beacon(id, primary, secondary),
            Event::PlaceRecipe {
                id,
                window,
                recipe,
                all,
            } => self.place_recipe(id, window, recipe, all),
            Event::BundlePick { id, slot, item } => {
                if let Some(p) = self.players.get_mut(&id) {
                    p.bundle_pick = usize::try_from(slot).ok().zip(usize::try_from(item).ok());
                }
            }
            Event::RecipeBookSettings {
                id,
                book,
                open,
                filter,
            } => self.recipe_book_settings(id, book, open, filter),
            Event::RecipeSeen { id, recipe } => self.recipe_seen(id, recipe),
            Event::RenameItem { id, name } => self.rename_item(id, &name),
            Event::ContainerButton { id, window, button } => self.window_button(id, window, button),
            Event::EditBook {
                id,
                slot,
                pages,
                title,
            } => self.edit_book(id, slot, pages, title),
            Event::SlotState {
                id,
                window,
                slot,
                enabled,
            } => self.crafter_slot_state(id, window, slot, enabled),
            Event::HeldSlot { id, slot } => {
                let mut lower = false;
                let mut stop_glass = false;
                let now = self.now();
                if let (Some(p), Ok(slot)) = (self.players.get_mut(&id), usize::try_from(slot)) {
                    if slot < 9 {
                        p.held = slot;
                        // What the off hand does goes on.
                        p.eating = p.eating.filter(|&(hand, _)| hand != 0);
                        p.brushing = p.brushing.filter(|b| b.hand != 0);
                        p.drawing = p.drawing.filter(|&(hand, _)| hand != 0);
                        p.attack_reset = now;
                        lower = p.blocking.is_some_and(|(hand, _)| hand == 0);
                        stop_glass = p.using_spyglass.is_some_and(|hand| hand == 0);
                    }
                }
                player_spears::switched(self, id);
                if lower {
                    self.lower_shield(id);
                }
                if stop_glass {
                    self.stop_spyglass(id);
                }
            }
            Event::Swing { id, hand } => {
                self.broadcast(swing(id, hand), Some(id));
            }
            Event::LeaveBed { id } => self.wake_up(id),
            Event::Attack { id, target } => self.attack(id, target),
            Event::UseEntityAt {
                id,
                target,
                hand,
                at,
            } => {
                // Armor stands go by where on them the click was.
                if !self.use_armor_stand(id, target, hand, at[1])
                    && !self.use_lead_on_boat(id, target, hand)
                    && !self.board_boat(id, target)
                    && !self.board_cart(id, target)
                    && !self.use_hanging(id, target, hand)
                    && !self.use_knot(id, target)
                {
                    self.use_on_mob(id, target, hand);
                }
            }
            Event::Sprint { id, sprinting } => {
                if let Some(p) = self.players.get_mut(&id) {
                    p.sprinting = sprinting;
                }
                self.sync_player_pose(id);
            }
            Event::StartGliding { id } => self.start_gliding(id),
            Event::OpenVehicleInventory { id } => horse_gear::open_vehicle_inventory(self, id),
            Event::Flying { id, flying } => {
                if let Some(p) = self.players.get_mut(&id) {
                    p.flying = flying;
                }
            }
            Event::RiderJump { id, power } => {
                camels::rider_jumped(self, id, power);
            }
            Event::Sneak {
                id,
                sneaking,
                forward,
                input,
            } => {
                if let Some(p) = self.players.get_mut(&id) {
                    p.sneaking = sneaking;
                    p.forward = forward;
                    p.input = input;
                }
                self.sync_player_pose(id);
                // Sneaking gets a rider out of their boat.
                if sneaking {
                    self.get_off(id);
                }
            }
            Event::MoveVehicle { id, pos, yaw } => {
                let before = self.players.get(&id).map(|p| p.pos);
                match self.players.get(&id).and_then(|p| p.riding) {
                    Some(v)
                        if self
                            .mobs
                            .get(&v)
                            .is_some_and(|m| m.kind == mobs::MobKind::HappyGhast) =>
                    {
                        happy_ghasts::ghast_moved(self, id, v, pos, yaw);
                    }
                    Some(horse) if self.mobs.contains_key(&horse) => {
                        self.horse_moved(id, horse, pos, yaw)
                    }
                    _ => self.boat_moved(id, pos, yaw),
                }
                if let Some(before) = before {
                    player_spears::stepped(self, id, before);
                }
            }
            Event::PaddleBoat { id, left, right } => self.paddle(id, left, right),
            Event::Settings {
                id,
                skin_parts,
                main_hand,
            } => {
                let Some(p) = self.players.get_mut(&id) else {
                    return;
                };
                if (p.skin_parts, p.main_hand) != (skin_parts, main_hand) {
                    p.skin_parts = skin_parts;
                    p.main_hand = main_hand;
                    // Everyone, the player included: their own model reads it too.
                    let data = player_data(id, p);
                    self.broadcast(data, None);
                }
            }
            Event::RequestStats { id } => self.send_stats(id),
            Event::Respawn { id } => {
                if !self.credits_over(id) {
                    self.respawn(id);
                }
            }
            Event::Chat { id, message } => {
                if self.players.contains_key(&id) {
                    let line = Text::tr(
                        "chat.type.text",
                        "<%s> %s",
                        vec![self.shown_name(id), message.as_str().into()],
                    );
                    info!("{}", line.plain());
                    self.announce(chat(&line));
                }
            }
            Event::Command { id, command } => self.command(id, &command),
            Event::Suggest { id, request, text } => self.suggest(id, request, &text),
            Event::ChangeMode { id, mode } => self.mode_asked(id, mode),
            Event::Spectate { id, target } => self.spectator_clicked(id, target),
            Event::SpectatorTeleport { id, to } => self.spectator_teleports(id, to),
            Event::Shutdown { done } => {
                // The overworld, where shutdown starts, has the other dimensions save
                // too; `done` waits for all of them.
                let (mine, saved) = oneshot::channel();
                let mut all = vec![saved];
                self.begin_stopping(Some(mine));
                if self.dimension == Dimension::Overworld {
                    for to in Dimension::ALL {
                        if self.links.contains_key(&to) {
                            let (tx, rx) = oneshot::channel();
                            all.push(rx);
                            let from = self.dimension;
                            self.post(
                                to,
                                Event::Stopping {
                                    from,
                                    done: Some(tx),
                                },
                            );
                        }
                    }
                }
                tokio::spawn(async move {
                    for rx in all {
                        let _ = rx.await;
                    }
                    let _ = done.send(());
                });
            }
        }
    }

    fn join(
        &mut self,
        id: i32,
        profile: Profile,
        out: mpsc::Sender<Frame>,
        route: travel::Route,
        settings: (u8, u8),
    ) {
        let level = crate::access::level_of(&profile.name, profile.uuid);
        let mut player = Player::new(profile, out, self.spawn);
        player.route = Some(route);
        (player.skin_parts, player.main_hand) = settings;
        player.level = level;
        ONLINE.fetch_add(1, Ordering::Relaxed);
        self.players.insert(id, player);
        let saved_in = self.load_player(id);
        if crate::config::get().force_gamemode {
            self.players.get_mut(&id).expect("joined").mode = gamemodes::default();
        }
        let uuid = self.players[&id].profile.uuid;
        let saved = std::mem::take(&mut self.players.get_mut(&id).expect("joined").saved_extra);
        wardens::read_tracker(self, uuid, &saved);
        self.players.get_mut(&id).expect("joined").saved_extra = saved;
        self.load_advancements(id);
        self.load_stats(id);
        // A player who logged out in another dimension goes back there.
        if let Some(other) = saved_in.filter(|&d| d != self.dimension) {
            if self.hand_over(id, other, None, travel::Via::Login) {
                return;
            }
            // That dimension is not running: its coordinates mean nothing here.
            let spawn = self.spawn;
            if let Some(p) = self.players.get_mut(&id) {
                p.pos = spawn;
                p.sent_pos = spawn;
                p.center = (
                    (spawn[0] / 16.0).floor() as i32,
                    (spawn[2] / 16.0).floor() as i32,
                );
            }
        }
        self.welcome(id);
    }

    /// Logs a player in to this dimension: the login packet, the world around them,
    /// everyone else.
    fn welcome(&mut self, id: i32) {
        let name = self.players[&id].profile.name.clone();
        let mode = (self.players[&id].mode, self.players[&id].previous_mode);

        let mut login = Writer::packet(clientbound::LOGIN)
            .i32(id)
            .bool(false) // hardcore
            .varint(Dimension::ALL.len() as i32) // dimension names
            .string(Dimension::Overworld.name())
            .string(Dimension::Nether.name())
            .string(Dimension::End.name())
            .varint(crate::config::get().max_players as i32) // unused by the client
            .varint(view_distance())
            .varint(view_distance()) // simulation distance
            .bool(crate::rules::bool("reduced_debug_info"))
            .bool(!crate::rules::bool("immediate_respawn")) // respawn screen
            .bool(crate::rules::bool("limited_crafting"));
        let abilities = gamemodes::abilities_packet(&self.players[&id]);
        login = spawn_info(login, mode, self.dimension, self.players[&id].last_death)
            .bool(crate::config::get().online_mode)
            .bool(false); // enforces secure chat
        self.send(id, login);
        self.send(id, abilities);
        self.send(id, admin::difficulty_packet());
        self.send(
            id,
            Writer::packet(clientbound::GAME_EVENT)
                .u8(GAME_EVENT_START_WAITING_FOR_CHUNKS)
                .f32(0.0),
        );

        // The whole server's tab list to the newcomer, the newcomer's entry to everyone
        // else, in every dimension.
        let p = &self.players[&id];
        self.tab.add(
            p.profile.uuid,
            &p.profile.name,
            &p.profile.properties,
            p.mode,
        );
        let uuid = p.profile.uuid;
        self.tab.set_level(uuid, p.xp_level);
        self.tab.set_place(uuid, id, self.dimension);
        self.send(id, self.tab.packet(None));
        self.announce_except(self.tab.packet(Some(uuid)), id);
        for packet in spawn_player(id, &self.players[&id]) {
            self.broadcast(packet, Some(id));
        }
        self.send(id, player_data(id, &self.players[&id]));
        self.greet_with_board(id);
        self.send_entities_to(id);

        self.update_view(id);
        self.send_position(id);
        self.send_status(id);
        self.send_time_and_weather(id);
        self.send_permissions(id);
        self.send(id, self.pace.packet());
        let recipes = self.recipes.update_packet();
        self.send(id, recipes);
        self.send_recipe_book(id);
        self.sync_advancements(id, &[], true);
        self.send(
            id,
            system_chat(&format!(
                "Welcome to Levitas, {name}! Survival world. Try /gamemode creative, /give, /kill."
            )),
        );
        self.mount_comes_along(id);
        self.pearls_come_along(id);
        let shown = self.shown_name(id);
        self.announce_except(
            chat(
                &Text::tr(
                    "multiplayer.player.joined",
                    "%s joined the game",
                    vec![shown],
                )
                .with("color", "yellow"),
            ),
            id,
        );
        info!(name, "joined the world ({} online)", self.players.len());
    }

    fn leave(&mut self, id: i32) {
        self.take_mount_along(id);
        self.take_pearls_along(id);
        self.get_off(id);
        self.wake_up(id);
        self.close_container(id);
        self.leave_raids(id);
        self.holder_leaves(id, true);
        anger::player_leaves(self, id);
        self.stat(
            id,
            levitas_registry::stat_type::CUSTOM,
            levitas_registry::custom_stat::LEAVE_GAME,
            1,
        );
        self.save_player(id);
        let Some(player) = self.players.remove(&id) else {
            return;
        };
        self.tab.release(player.profile.uuid);
        wardens::forget_tracker(self, player.profile.uuid);
        ONLINE.fetch_sub(1, Ordering::Relaxed);
        self.broadcast(
            Writer::packet(clientbound::REMOVE_ENTITIES)
                .varint(1)
                .varint(id),
            None,
        );
        // Another login with the same UUID keeps the entry.
        if self.tab.remove(player.profile.uuid) {
            self.announce(
                Writer::packet(clientbound::PLAYER_INFO_REMOVE)
                    .varint(1)
                    .uuid(player.profile.uuid),
            );
        }
        let name = player.profile.name.clone();
        let shown = self.dressed(&name, name.as_str().into());
        self.announce(chat(
            &Text::tr("multiplayer.player.left", "%s left the game", vec![shown])
                .with("color", "yellow"),
        ));
        info!(name, "left the game ({} online)", self.players.len());
    }

    /// Spawns every other player and every dropped item for `id`, after joining or
    /// respawning (the client forgets all entities on respawn).
    fn send_entities_to(&mut self, id: i32) {
        let mut packets: Vec<Writer> = self
            .players
            .iter()
            .filter(|(&other, p)| other != id && p.alive)
            .flat_map(|(&other, p)| spawn_player(other, p))
            .collect();
        // Dropped items and falling blocks come with the chunks the player loads (see
        // `track_ground_entities`); the client has forgotten them.
        for item in self.items.values_mut() {
            item.viewers.remove(&id);
        }
        if let Some(fight) = &mut self.fight {
            fight.viewers_forget(id);
        }
        for falling in self.falling_blocks.values_mut() {
            falling.viewers.remove(&id);
        }
        for (&tnt_id, tnt) in &self.tnt {
            packets.extend(tnt::spawn_packets(tnt_id, tnt));
        }
        packets.extend(self.arrow_packets());
        packets.extend(self.fireball_packets());
        packets.extend(self.thrown_packets());
        packets.extend(self.bullet_packets());
        packets.extend(self.bobber_packets());
        packets.extend(self.area_effect_cloud_packets());
        packets.extend(self.evoker_fangs_packets());
        packets.extend(self.boat_packets());
        packets.extend(self.cart_packets());
        packets.extend(self.rocket_packets());
        packets.extend(self.hanging_packets());
        packets.extend(self.knot_packets());
        packets.extend(self.armor_stand_packets());
        packets.extend(self.eye_packets());
        packets.extend(self.crystal_packets());
        packets.extend(self.orb_packets());
        packets.extend(kin::projectile_packets(self));
        for packet in packets {
            self.send(id, packet);
        }
    }

    /// Health, food and the whole inventory.
    fn send_status(&mut self, id: i32) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        let health = survival::health_packet(p);
        let content = p.inventory.content_packet();
        let xp = experience::xp_packet(p);
        p.health_dirty = false;
        self.send(id, health);
        self.send(id, content);
        self.send(id, xp);
        self.send_effects(id);
    }

    /// Whether there is nothing to stand on within a block below `at`.
    fn nothing_below(&self, at: [f64; 3]) -> bool {
        let [x, y, z] = at.map(|v| v.floor() as i32);
        [y, y - 1].into_iter().all(|y| {
            self.loaded_block(BlockPos::new(x, y, z))
                .is_none_or(|s| levitas_registry::collision_boxes(s).is_empty())
        })
    }

    fn move_player(
        &mut self,
        id: i32,
        pos: Option<[f64; 3]>,
        rot: Option<(f32, f32)>,
        on_ground: bool,
    ) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        if !p.alive {
            return;
        }
        if p.arrived.is_some() && pos.is_some_and(|pos| self.stale_move(id, pos)) {
            return;
        }
        let p = self.players.get_mut(&id).expect("checked above");
        if let Some((yaw, pitch)) = rot {
            p.yaw = yaw;
            p.pitch = pitch;
        }
        let mut moved = None;
        if let Some(pos) = pos {
            let dy = pos[1] - p.pos[1];
            moved = Some(((pos[0] - p.pos[0]).hypot(pos[2] - p.pos[2]), dy));
            if p.survival() {
                let horizontal = (pos[0] - p.pos[0]).hypot(pos[2] - p.pos[2]);
                if p.sprinting {
                    p.exhaustion += 0.1 * horizontal as f32;
                }
                if p.on_ground && !on_ground && dy > 0.0 {
                    p.exhaustion += if p.sprinting { 0.2 } else { 0.05 };
                }
                if !on_ground && dy < 0.0 {
                    p.fall_distance -= dy;
                }
            }
            p.pos = pos;
        }
        if !p.survival() {
            p.fall_distance = 0.0;
        }
        // Water breaks a fall, and so does climbing.
        let feet = BlockPos::new(
            p.pos[0].floor() as i32,
            p.pos[1].floor() as i32,
            p.pos[2].floor() as i32,
        );
        let at_feet = self
            .chunks
            .get(&feet.chunk())
            .filter(|_| (MIN_Y..=MAX_Y).contains(&feet.y))
            .map_or(block::AIR, |c| {
                c.get((feet.x & 15) as usize, feet.y, (feet.z & 15) as usize)
            });
        let head_in_water = {
            let p = &self.players[&id];
            let eyes = BlockPos::new(
                p.pos[0].floor() as i32,
                (p.pos[1] + 1.62).floor() as i32,
                p.pos[2].floor() as i32,
            );
            self.loaded_block(eyes)
                .and_then(crate::blocks::fluid::fluid_at)
                .is_some_and(|f| f.fluid == crate::blocks::fluid::Fluid::Water)
        };
        let high = !on_ground && moved.is_some() && self.nothing_below(self.players[&id].pos);
        let p = self.players.get_mut(&id).expect("player exists");
        if crate::blocks::fluid::fluid_at(at_feet)
            .is_some_and(|f| f.fluid == crate::blocks::fluid::Fluid::Water)
            || block_has_tag(at_feet, "minecraft:climbable")
        {
            p.fall_distance = 0.0;
        }
        if let Some((horizontal, vertical)) = moved {
            let movement = stats::Movement {
                horizontal,
                vertical,
                on_ground,
                was_on_ground: p.on_ground,
                in_water: crate::blocks::fluid::fluid_at(at_feet)
                    .is_some_and(|f| f.fluid == crate::blocks::fluid::Fluid::Water),
                head_in_water,
                climbing: block_has_tag(at_feet, "minecraft:climbable"),
                gliding: p.gliding,
                high,
            };
            let (sneaking, sprinting) = (p.sneaking, p.sprinting);
            // Big jumps are teleports, not movement; rides count for the vehicle.
            if horizontal.hypot(vertical) < 10.0 && p.riding.is_none() {
                p.stats.moved(&movement, sneaking, sprinting);
            }
        }
        let caught = p.fall_distance == 0.0 && p.survival();
        let fallen = if on_ground {
            std::mem::take(&mut p.fall_distance)
        } else {
            0.0
        };
        p.stats.landed(fallen);
        p.on_ground = on_ground;
        p.moved = true;
        // Landing folds the elytra.
        let gliding = self.players.get(&id).is_some_and(|p| p.gliding);
        if gliding && (on_ground || !self.wears_elytra(id)) {
            if let Some(p) = self.players.get_mut(&id) {
                p.gliding = false;
            }
            self.send_player_flags(id);
        }
        if on_ground && pos.is_some() && !self.players[&id].is_spectator() {
            self.frost_walk(id);
        }
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };

        let chunk = (
            (p.pos[0] / 16.0).floor() as i32,
            (p.pos[2] / 16.0).floor() as i32,
        );
        if chunk != p.center {
            p.center = chunk;
            self.update_view(id);
        }
        let ground_pos = BlockPos::new(feet.x, feet.y - 1, feet.z);
        let at_ground = self
            .chunks
            .get(&ground_pos.chunk())
            .filter(|_| (MIN_Y..=MAX_Y).contains(&ground_pos.y))
            .map_or(block::AIR, |c| {
                c.get(
                    (ground_pos.x & 15) as usize,
                    ground_pos.y,
                    (ground_pos.z & 15) as usize,
                )
            });
        // Farmland is a little lower than a block, so the player stands inside it.
        if fallen > 0.0 {
            let soil = if crate::blocks::name(at_feet) == "minecraft:farmland" {
                feet
            } else {
                ground_pos
            };
            self.trample(soil, fallen);
        }
        let fallen = self.softened(id, fallen);
        // Landing on a shelf mushroom counts half the fall.
        let fallen = if [at_feet, at_ground]
            .iter()
            .any(|&s| crate::blocks::name(s) == "minecraft:shelf_mushroom")
        {
            fallen * 0.5
        } else {
            let sneaking = self.players[&id].sneaking;
            fallen
                * piston_push::fall_felt(at_ground, sneaking)
                    .min(piston_push::fall_felt(at_feet, sneaking))
        };
        if (crate::blocks::is_sharp_stalagmite(at_feet)
            || crate::blocks::is_sharp_stalagmite(at_ground))
            && fallen > 0.0
        {
            let dmg = (fallen * 2.0 - 1.0).floor().max(1.0) as f32;
            self.damage(id, dmg, survival::Damage::FallingStalactite);
        } else {
            // Jump boost lets players fall further unhurt; slow falling saves them.
            let p = &self.players[&id];
            use levitas_registry::attribute::{FALL_DAMAGE_MULTIPLIER, SAFE_FALL_DISTANCE};
            let safe = p.attribute(SAFE_FALL_DISTANCE, 3.0)
                + f64::from(p.effect_level(levitas_registry::mob_effect::JUMP_BOOST));
            let share = p.attribute(FALL_DAMAGE_MULTIPLIER, 1.0);
            let slow = p
                .effect(levitas_registry::mob_effect::SLOW_FALLING)
                .is_some();
            if fallen > safe && !slow {
                let hurt = ((fallen - safe) * share).ceil() as f32;
                self.damage(id, hurt, survival::Damage::Fall);
            }
        }
        if let Some((_, dy)) = moved {
            self.way_went(id, dy, on_ground, caught);
        }
    }

    fn dig(&mut self, id: i32, status: i32, pos: BlockPos, sequence: i32) {
        let Some(p) = self.players.get(&id) else {
            return;
        };
        let (alive, survival) = (p.alive, p.survival());
        let tool = p.inventory.held(p.held).item;
        let started = p.digging;
        match status {
            DIG_START | DIG_FINISH
                if alive && (self.is_off_limits(id, pos) || !self.may_break(id, pos)) =>
            {
                let state = self.block(pos);
                self.send(id, block_update(pos, state));
            }
            DIG_START | DIG_FINISH if alive => {
                let state = self.block(pos);
                if status == DIG_START
                    && survival
                    && crate::blocks::name(state) == "minecraft:note_block"
                {
                    self.play_note(pos);
                    use levitas_registry::{custom_stat, stat_type};
                    self.stat(id, stat_type::CUSTOM, custom_stat::PLAY_NOTEBLOCK, 1);
                }
                if is_air(state) {
                    // Nothing to do.
                } else if status == DIG_START
                    && survival
                    && state == block::DRAGON_EGG
                    && self.egg_teleports(pos)
                {
                    // It is somewhere else now.
                } else if !survival {
                    self.break_block(id, pos, state);
                } else {
                    let efficiency = self.players[&id]
                        .inventory
                        .held(self.players[&id].held)
                        .enchants
                        .level_of("minecraft:efficiency");
                    let progress = survival::break_progress_with(state, tool, efficiency)
                        * self.players[&id].dig_speed_factor();
                    let breaks = if status == DIG_START {
                        progress >= 1.0
                    } else {
                        // The client says it finished: check it dug long enough.
                        started.is_some_and(|(at, tick)| {
                            at == pos && progress * (self.now() - tick + 1) as f32 >= DIG_TOLERANCE
                        })
                    };
                    let now = self.now();
                    let p = self.players.get_mut(&id).expect("player exists");
                    p.digging = (status == DIG_START && !breaks).then_some((pos, now));
                    if breaks {
                        self.break_block(id, pos, state);
                    } else if status == DIG_FINISH {
                        // Too fast: put the block back on the client.
                        self.send(id, block_update(pos, state));
                    }
                }
            }
            DIG_CANCEL => {
                if let Some(p) = self.players.get_mut(&id) {
                    p.digging = None;
                }
            }
            DROP_STACK | DROP_ITEM if alive => self.drop_held(id, status == DROP_STACK),
            RELEASE_USE_ITEM => {
                vibrations::item_let_go(self, id);
                if let Some(p) = self.players.get_mut(&id) {
                    p.eating = None;
                    p.brushing = None;
                }
                self.lower_shield(id);
                self.stop_spyglass(id);
                player_spears::raise(self, id);
                if !self.release_ranged(id) {
                    self.release_bow(id);
                }
            }
            SWAP_HANDS if alive => self.swap_hands(id),
            STAB => player_spears::jab(self, id),
            _ => {}
        }
        if (DIG_START..=DIG_FINISH).contains(&status) {
            self.ack(id, sequence);
        }
    }

    /// The items in the main hand and the off hand change places; whatever the player was
    /// doing with them ends.
    fn swap_hands(&mut self, id: i32) {
        self.lower_shield(id);
        self.stop_spyglass(id);
        player_spears::raise(self, id);
        let tick = self.now();
        let Some(p) = self.players.get_mut(&id).filter(|p| p.mode != SPECTATOR) else {
            return;
        };
        p.eating = None;
        p.brushing = None;
        p.drawing = None;
        p.attack_reset = tick;
        let main = p.hand_slot(0);
        p.inventory.slots.swap(main, OFFHAND);
        let updates = [main, OFFHAND].map(|slot| p.inventory.set_slot_packet(slot));
        for update in updates {
            self.send(id, update);
        }
    }

    fn break_block(&mut self, id: i32, pos: BlockPos, state: u16) {
        self.piglins_guard(id, pos, state);
        kin::block_broken(self, id, pos, state);
        let hive_item = if bees::is_hive(state) {
            self.hive_broken(id, pos, state)
        } else {
            None
        };
        if let Some(p) = self.players.get_mut(&id) {
            let block = i32::from(levitas_registry::STATE_BLOCK[usize::from(state)]);
            p.stats.add(levitas_registry::stat_type::MINED, block, 1);
            let tool = p.inventory.held(p.held);
            if tool.info().is_some_and(|i| i.max_damage > 0) {
                p.stats.add(levitas_registry::stat_type::USED, tool.item, 1);
            }
        }
        // A decorated pot struck with a sword, axe, ... shatters into its sides.
        let held = self
            .players
            .get(&id)
            .map_or(0, |p| p.inventory.held(p.held).item);
        let shards = self.pot_shards(pos, held);
        let whole_pot = if shards.is_none() {
            hive_item
                .or_else(|| self.pot_item(pos))
                .or_else(|| self.banner_item(pos, state))
        } else {
            None
        };
        if self.players.get(&id).is_some_and(|p| !p.survival()) {
            self.pistons.no_drop = Some(pos);
        }
        self.set_block(pos, block::AIR);
        self.remove_block_entity(pos);
        // An infested block lets out its silverfish, unless mined with silk touch.
        if crate::blocks::name(state).starts_with("minecraft:infested_") {
            let silk = self.players.get(&id).is_some_and(|p| {
                p.survival()
                    && p.inventory
                        .held(p.held)
                        .enchants
                        .level_of("minecraft:silk_touch")
                        > 0
            });
            let creative = self.players.get(&id).is_some_and(|p| !p.survival());
            if !silk
                && !creative
                && crate::rules::difficulty() != crate::rules::Difficulty::Peaceful
            {
                let at = [
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y),
                    f64::from(pos.z) + 0.5,
                ];
                let silverfish = mobs::Mob::new(mobs::MobKind::Silverfish, at, &mut self.rng);
                self.mobs.insert(next_entity_id(), silverfish);
            }
        }
        if let Some(shards) = &shards {
            if self.players.get(&id).is_some_and(Player::survival) {
                for &s in shards {
                    self.drop_at_block(pos, s);
                }
            }
        }
        let effect = Writer::packet(clientbound::LEVEL_EVENT)
            .i32(LEVEL_EVENT_BLOCK_BREAK)
            .position(pos)
            .i32(i32::from(state))
            .bool(false);
        self.broadcast(effect, Some(id));

        let p = self.players.get_mut(&id).expect("player exists");
        let survival = p.survival();
        if survival {
            p.exhaustion += 0.005;
            let tool = p.inventory.held(p.held).item;
            let held_enchants = p.inventory.held(p.held).enchants;
            if let Some(pot) = whole_pot {
                self.drop_at_block(pos, pot);
            } else if survival::harvestable(state, tool) && shards.is_none() {
                let drops = self.loot.block_drops(&mut LootContext {
                    state,
                    tool,
                    rng: &mut self.rng,
                    enchants: held_enchants,
                    entity: Default::default(),
                });
                for stack in drops {
                    self.drop_at_block(pos, stack);
                }
                if held_enchants.level_of("minecraft:silk_touch") == 0 {
                    self.mined_xp(pos, state);
                }
            }
            self.wear_tool(id, state);
        } else if crate::blocks::name(state).ends_with("shulker_box") {
            self.drop_full_box(pos, state);
        } else if let Some(other) = crate::blocks::other_part(state, pos) {
            // In creative the other half goes too, without dropping anything.
            if crate::blocks::same_block(self.block(other), state) {
                self.set_block(other, block::AIR);
                self.update_neighbors(other);
            }
        }
        self.update_neighbors(pos);
    }

    /// A tool that broke a block loses durability (blocks that break instantly cost none).
    fn wear_tool(&mut self, id: i32, state: u16) {
        if BlockInfo::of(state).hardness == 0.0 {
            return;
        }
        let Some(p) = self.players.get(&id) else {
            return;
        };
        let slot = p.hand_slot(0);
        let stack = p.inventory.slots[slot];
        let Some(tool) = stack.info().and_then(|i| i.tool) else {
            return;
        };
        self.damage_item(id, slot, tool.damage_per_block, ENTITY_EVENT_MAINHAND_BREAK);
    }

    /// Uses up durability of the item in `slot`; when none is left the item breaks, with
    /// the break sound and particles (`break_event`) for everyone nearby.
    pub(super) fn damage_item(&mut self, id: i32, slot: usize, amount: i32, break_event: i8) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        let mut stack = p.inventory.slots[slot];
        let max = stack.info().map_or(0, |i| i.max_damage);
        if stack.is_empty() || max <= 0 || amount <= 0 {
            return;
        }
        // Unbreaking spares each point of wear: tools by level in level + 1, armor less.
        let unbreaking = stack.enchants.level_of("minecraft:unbreaking");
        let amount = if unbreaking > 0 {
            let armor = (5..9).contains(&slot);
            let share = if armor {
                0.6 + 0.4 / f64::from(unbreaking + 1)
            } else {
                1.0 / f64::from(unbreaking + 1)
            };
            // Components of items can ask for wear by the billion: what comes to the same
            // is worked out at once.
            if amount > MOST_WEAR_ROLLS {
                (f64::from(amount) * share) as i32
            } else {
                (0..amount).filter(|_| self.rng.f64() < share).count() as i32
            }
        } else {
            amount
        };
        if amount == 0 {
            return;
        }
        self.durability_changed(id, stack, amount);
        let p = self.players.get_mut(&id).expect("player exists");
        stack.damage = stack.damage.saturating_add(amount);
        let broke = stack.damage >= max;
        p.inventory.slots[slot] = if broke { Stack::EMPTY } else { stack };
        if broke {
            p.stats
                .add(levitas_registry::stat_type::BROKEN, stack.item, 1);
        }
        let update = p.inventory.set_slot_packet(slot);
        self.send(id, update);
        if broke {
            self.broadcast(entity_event(id, break_event), None);
        }
    }

    /// A creative player puts an item of their own making in a slot, or drops it.
    fn creative_item(&mut self, id: i32, slot: i16, item: Option<&levitas_nbt::Compound>) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        // Checked first: components are kept for the life of the server.
        if p.mode != GAME_MODE_CREATIVE {
            return;
        }
        let own = item.and_then(|i| i.compound("components"));
        if own.is_some_and(|c| !crate::item_extras::player_adds(c)) {
            let packet = p.inventory.content_packet();
            self.send(id, packet);
            return;
        }
        self.creative_slot(id, slot, item.map_or(Stack::EMPTY, Stack::from_nbt));
    }

    fn creative_slot(&mut self, id: i32, slot: i16, stack: Stack) {
        let now = self.now();
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        if p.mode != GAME_MODE_CREATIVE {
            return;
        }
        if slot == CREATIVE_DROP_SLOT {
            // A burst of these would fill the world with items.
            let (since, thrown) = &mut p.creative_drops;
            if now >= *since + CREATIVE_DROPS_TICKS {
                (*since, *thrown) = (now, 0);
            }
            *thrown += 1;
            if !stack.is_empty() && *thrown <= CREATIVE_DROPS {
                self.throw_from_player(id, stack);
            }
        } else if let Some(s) = usize::try_from(slot).ok().filter(|&s| s < SLOTS) {
            p.inventory.slots[s] = stack;
        }
    }

    /// A tick as `/tick` wants it: in a frozen game only players go on.
    #[cfg(test)]
    fn paced_tick(&mut self) {
        self.paced_tick_since(std::time::Instant::now());
    }

    fn paced_tick_since(&mut self, started: std::time::Instant) {
        self.runner.begins(started);
        self.hurry_generation();
        self.runner.lap(Lap::Messages);
        match self.runner.next(&self.pace) {
            pace::Next::Tick => self.tick(),
            pace::Next::Still => {
                self.still_tick();
                self.runner.lap(Lap::Players);
            }
        }
        self.runner.note(started.elapsed());
        self.tick_meters();
        let over = self.runner.sprint_over(&self.pace);
        if let Some((rate, each)) = over.filter(|_| self.dimension == Dimension::Overworld) {
            let src = orders::Source::console();
            let report = Text::tr(
                "commands.tick.sprint.report",
                "Sprint completed with %s ticks per second, or %s ms per tick",
                vec![format!("{rate:.0}").into(), format!("{each:.2}").into()],
            );
            self.feedback(&src, &report, true);
        }
    }

    /// What goes on in a frozen game: players move and are looked after, and commands run.
    fn still_tick(&mut self) {
        self.still += 1;
        player_looks::end_stale_uses(self);
        self.send_light_changes();
        self.tick_arrivals();
        self.show_moves();
        player_spears::tick(self);
        self.tick_survival();
        self.tick_hazards();
        self.tick_crossings();
        self.tick_orders();
        self.tick_cameras();
        self.tick_forced();
        self.tick_idlers();
        self.tick_portals();
        self.tick_end_portals();
        self.tick_effects();
        self.track_ground_entities();
        self.tick_brushing();
        self.tick_advancements();
        self.tick_attributes();
        player_looks::tick(self);
        self.tick_stats();
        self.tick_board();
        self.tick_waypoints();
        self.tell_news();
        self.runner.lap(Lap::Players);
        self.keep_house();
        self.runner.lap(Lap::Upkeep);
    }

    /// Ticks since the world began, those included in which the game stood still: what
    /// players do is timed by it, as they go on in a frozen game. `self.tick` times the
    /// rest.
    pub(super) fn now(&self) -> u64 {
        self.tick + self.still
    }

    /// Saves now and then, and lets go of what nobody needs any more.
    fn keep_house(&mut self) {
        if self.crossing.has_stopped() {
            return; // all is saved, and what is written now may only be half of something
        }
        if self.now().is_multiple_of(AUTOSAVE_TICKS) && self.pace.saves() {
            self.begin_saving();
        }
        self.save_some();
        if self.now().is_multiple_of(UNLOAD_TICKS) {
            self.list_unseen_chunks();
            self.prune_tags();
        }
        self.unload_some();
    }

    /// Broadcasts entity movement and runs survival and item updates.
    fn tick(&mut self) {
        self.tick_redstone();
        self.tick += 1;
        player_looks::end_stale_uses(self);
        self.send_light_changes();
        self.tick_arrivals();
        self.show_moves();
        // In the order of the wiki (Tick, "Game process"): scheduled block ticks, fluids,
        // random ticks and block events, then entities, then block entities. Redstone
        // settles after each. What costs the most runs region by region (`regions.rs`).
        self.in_regions(Work::Blocks, |w| {
            w.tick_scheduled();
            w.tick_fluids();
            w.tick_redstone();
            w.tick_random();
            w.tick_redstone();
            w.tick_block_events();
        });
        self.runner.lap(Lap::Blocks);
        if self.dimension.has_sky() {
            self.tick_time();
        } else {
            self.tick_clocks();
        }
        self.tick_weather_effects();
        self.in_regions(Work::Mobs, |w| {
            w.tick_touched_blocks();
            w.tick_falling_blocks();
            w.tick_tnt();
            w.tick_mobs();
            player_spears::tick(w);
        });
        self.runner.lap(Lap::Mobs);
        self.tick_leads();
        anger::tick(self);
        self.tick_arrows();
        self.tick_fireballs();
        self.tick_thrown();
        self.tick_bullets();
        self.tick_hives();
        kin::tick_world(self);
        parrots::tick_world(self);
        self.tick_bobbers();
        self.tick_area_effect_clouds();
        self.tick_boats();
        self.tick_minecarts();
        self.tick_rockets();
        self.tick_hanging();
        self.tick_armor_stands();
        self.tick_crystals();
        self.tick_eyes();
        self.tick_orbs();
        self.runner.lap(Lap::Things);
        self.tick_monster_spawning();
        natural_spawning::tick(self);
        self.tick_phantoms();
        self.runner.lap(Lap::Spawning);
        self.tick_brewing();
        self.tick_survival();
        self.tick_hazards();
        self.tick_potent_sulfur();
        self.tick_crossings();
        self.tick_orders();
        self.tick_functions();
        self.tick_cameras();
        self.tick_forced();
        self.tick_idlers();
        self.tick_border();
        self.tick_portals();
        self.tick_end_portals();
        self.tick_dragon_fight();
        self.tick_gateways();
        self.tick_raids();
        self.tick_evoker_fangs();
        self.tick_village_golem_spawning();
        self.tick_village_cats();
        self.tick_wandering_trader_spawning();
        self.tick_effects();
        self.runner.lap(Lap::Players);
        self.in_regions(Work::Things, |w| {
            w.tick_items();
            w.tick_redstone();
            w.tick_moving_blocks();
            w.tick_furnaces();
            w.tick_campfires();
            w.tick_hoppers();
            w.tick_crafters();
            w.track_ground_entities();
        });
        self.runner.lap(Lap::BlockEntities);
        self.tick_brushing();
        self.tick_brushables();
        self.tick_jukeboxes();
        self.tick_beacons();
        self.tick_maps();
        self.tick_advancements();
        self.tick_lodestone_compasses();
        self.tick_attributes();
        player_looks::tick(self);
        self.tick_stats();
        self.tick_conduits();
        self.tick_daylight_detectors();
        self.tick_spawners();
        self.tick_vaults();
        self.tick_redstone();
        self.tick_board();
        self.tick_waypoints();
        self.tell_news();
        self.runner.lap(Lap::Players);
        self.keep_house();
        self.runner.lap(Lap::Upkeep);
    }

    /// Shows everyone where the players went.
    fn show_moves(&mut self) {
        let mut packets = Vec::new();
        for (&id, p) in self.players.iter_mut().filter(|(_, p)| p.moved && p.alive) {
            p.moved = false;
            let delta = [0, 1, 2].map(|i| ((p.pos[i] - p.sent_pos[i]) * 4096.0).round());
            let movement = if delta.iter().all(|d| d.abs() <= f64::from(i16::MAX)) {
                for (sent, d) in p.sent_pos.iter_mut().zip(delta) {
                    *sent += d / 4096.0;
                }
                Writer::packet(clientbound::MOVE_ENTITY_POS_ROT)
                    .varint(id)
                    .varint(i32::from(p.on_ground)) // on the ground; no steps
                    .i16(delta[0] as i16)
                    .i16(delta[1] as i16)
                    .i16(delta[2] as i16)
                    .u8(angle(p.yaw))
                    .u8(angle(p.pitch))
            } else {
                p.sent_pos = p.pos;
                Writer::packet(clientbound::ENTITY_POSITION_SYNC)
                    .varint(id)
                    .varint(0) // a linear path
                    .f64(p.pos[0])
                    .f64(p.pos[1])
                    .f64(p.pos[2])
                    .f32(p.yaw)
                    .f32(p.pitch)
                    .bool(p.on_ground)
            };
            let head = Writer::packet(clientbound::ROTATE_HEAD)
                .varint(id)
                .u8(angle(p.yaw));
            packets.push((id, movement));
            packets.push((id, head));
        }
        for (id, packet) in packets {
            self.broadcast(packet, Some(id));
        }
    }

    /// Moves a player within this dimension.
    pub(super) fn teleport(&mut self, id: i32, pos: [f64; 3]) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        p.pos = pos;
        p.moved = true;
        p.ways = Default::default();
        p.fall_distance = 0.0;
        p.center = (
            (pos[0] / 16.0).floor() as i32,
            (pos[2] / 16.0).floor() as i32,
        );
        self.arrives(id);
    }

    /// Recenters a player's chunk view, unloading chunks that left the view distance and
    /// sending the ones that entered it.
    fn update_view(&mut self, id: i32) {
        if self.viewed_later(id) {
            return; // it may load chunks anywhere
        }
        let Some(p) = self.players.get(&id) else {
            return;
        };
        if p.arrival.is_waiting() {
            return; // the client is still somewhere else
        }
        let (cx, cz) = p.center;
        let in_view = |&(x, z): &(i32, i32)| {
            (x - cx).abs() <= view_distance() && (z - cz).abs() <= view_distance()
        };
        let gone: Vec<_> = p.loaded.iter().copied().filter(|c| !in_view(c)).collect();
        let mut new = Vec::new();
        for x in cx - view_distance()..=cx + view_distance() {
            for z in cz - view_distance()..=cz + view_distance() {
                if !p.loaded.contains(&(x, z)) {
                    new.push((x, z));
                }
            }
        }
        // Nearest first, so the area around the player appears first. Chunks that still
        // have to be generated are sent once they are ready.
        new.sort_by_key(|&(x, z)| (x - cx).pow(2) + (z - cz).pow(2));
        new.retain(|&(x, z)| self.get_chunk((x, z), false));
        let chunk_frames: Vec<Frame> = new.iter().map(|&(x, z)| self.chunk_frame(x, z)).collect();

        let p = self.players.get_mut(&id).expect("player exists");
        p.deliver(&frame(
            Writer::packet(clientbound::SET_CHUNK_CACHE_CENTER)
                .varint(cx)
                .varint(cz),
        ));
        for (x, z) in gone {
            p.loaded.remove(&(x, z));
            p.deliver(&frame(
                Writer::packet(clientbound::FORGET_LEVEL_CHUNK)
                    .i32(z)
                    .i32(x),
            ));
        }
        p.deliver(&frame(Writer::packet(clientbound::CHUNK_BATCH_START)));
        for (chunk, f) in new.iter().zip(&chunk_frames) {
            p.loaded.insert(*chunk);
            p.deliver(f);
        }
        p.deliver(&frame(
            Writer::packet(clientbound::CHUNK_BATCH_FINISHED).varint(new.len() as i32),
        ));
    }

    /// A chunk, loaded from disk or generated if it is not in memory yet. This generates
    /// on the spot if needed; [`World::ensure_chunk`] is for chunks a player is waiting for.
    fn chunk(&mut self, x: i32, z: i32) -> &mut Chunk {
        if !self.chunks.contains_key(&(x, z)) {
            match self.load_chunk(x, z) {
                Some(chunk) => {
                    self.chunks.insert((x, z), chunk);
                    self.light.chunk_loaded(&mut self.chunks, (x, z));
                    self.load_mobs(x, z);
                    kin::chunk_loaded(self, (x, z));
                }
                None if self.terrain.is_cheap() => {
                    // Cheap terrain is only saved once changed, but its mobs always are.
                    self.chunks.insert((x, z), self.terrain.generate(x, z));
                    self.light.chunk_loaded(&mut self.chunks, (x, z));
                    self.load_mobs(x, z);
                    kin::chunk_loaded(self, (x, z));
                }
                None => {
                    // Real terrain comes a whole area at a time; keep all of it.
                    let size = self.terrain.area();
                    let area = self
                        .terrain
                        .generate_area(x.div_euclid(size), z.div_euclid(size));
                    self.area_generated(area);
                }
            }
        }
        self.chunks.get_mut(&(x, z)).expect("just inserted")
    }

    /// Makes a chunk available if that is quick (in memory, on disk, or cheap terrain);
    /// otherwise asks the workers for it. Returns whether it is available now.
    fn ensure_chunk(&mut self, x: i32, z: i32) -> bool {
        self.get_chunk((x, z), true)
    }

    /// Like [`World::ensure_chunk`], for a chunk that may be `needed` even if no player
    /// is there to see it.
    fn get_chunk(&mut self, (x, z): (i32, i32), needed: bool) -> bool {
        if self.chunks.contains_key(&(x, z)) {
            return true;
        }
        if self.request_saved((x, z), needed) {
            return false;
        }
        if self.generation.is_some() {
            self.request_generated((x, z), needed);
            return false;
        }
        self.chunk(x, z);
        true
    }

    /// Asks the workers for the area a chunk is in.
    fn request_generated(&mut self, (x, z): (i32, i32), needed: bool) {
        use std::collections::hash_map::Entry;
        let size = self.terrain.area();
        let area = (x.div_euclid(size), z.div_euclid(size));
        let Some(pool) = &self.generation else {
            return;
        };
        match self.generating.entry(area) {
            Entry::Vacant(free) => {
                free.insert(needed);
                pool.request(area, needed);
            }
            // Asked for by a player's view, which it must outlast now.
            Entry::Occupied(mut asked) if needed && !asked.get() => {
                asked.insert(true);
                pool.need(area);
            }
            Entry::Occupied(_) => {}
        }
    }

    /// Has the workers make what is nearest to players first, and nothing that everybody
    /// who waited for it left behind: who comes back asks again.
    fn hurry_generation(&mut self) {
        let Some(pool) = self
            .generation
            .as_ref()
            .filter(|_| !self.generating.is_empty())
        else {
            return;
        };
        let players: Vec<(i32, i32)> = self.players.values().map(|p| p.center).collect();
        for area in pool.look_from(&players, view_distance(), self.terrain.area()) {
            self.generating.remove(&area);
        }
    }

    /// An area the workers finished: keep its chunks, and send them to everyone waiting
    /// for them.
    fn area_generated(&mut self, area: Vec<Generated>) {
        let size = self.terrain.area();
        if let Some(&Generated { pos: (x, z), .. }) = area.first() {
            self.generating
                .remove(&(x.div_euclid(size), z.div_euclid(size)));
        }
        let mut new = Vec::with_capacity(area.len());
        let mut fresh = Vec::new();
        let mut structure_mobs = Vec::new();
        for Generated {
            pos,
            chunk,
            block_entities,
            entities,
        } in area
        {
            // Chunks generated on the spot meanwhile, or saved before, stay as they are.
            if self.chunks.contains_key(&pos) {
                continue;
            }
            match self.load_chunk(pos.0, pos.1) {
                Some(saved) => {
                    self.chunks.insert(pos, saved);
                    self.load_mobs(pos.0, pos.1);
                }
                None => {
                    self.chunks.insert(pos, chunk);
                    self.dirty.insert(pos);
                    if self.unreadable.contains(&pos) {
                        // Its mobs stay as they are on disk, like its blocks.
                        self.unreadable_entities.insert(pos);
                    }
                    fresh.push(pos);
                    // Structure chests get their loot, dungeon spawners their mob.
                    for nbt in &block_entities {
                        self.add_block_entity(nbt, pos.0, pos.1);
                    }
                    // Villages come with their villagers.
                    structure_mobs.extend(entities);
                }
            }
            new.push(pos);
        }
        // Light runs across the borders with chunks loaded before.
        for &pos in &new {
            self.light.chunk_loaded(&mut self.chunks, pos);
            kin::chunk_loaded(self, pos);
        }
        self.spawn_structure_mobs(&structure_mobs);
        for &(x, z) in &fresh {
            self.settle_nests((x, z));
        }
        for (x, z) in fresh {
            self.find_spawners(x, z);
            self.spawn_animals_in_chunk(x, z);
        }
        self.show_new_chunks(&new);
    }

    /// Sends chunks that just came to everyone waiting for them.
    fn show_new_chunks(&mut self, new: &[(i32, i32)]) {
        let ids: Vec<i32> = self.players.keys().copied().collect();
        for id in ids {
            let p = &self.players[&id];
            if p.arrival.is_waiting() {
                continue; // these come along with where the player is
            }
            let waiting: Vec<(i32, i32)> = new
                .iter()
                .copied()
                .filter(|&(x, z)| {
                    (x - p.center.0).abs() <= view_distance()
                        && (z - p.center.1).abs() <= view_distance()
                        && !p.loaded.contains(&(x, z))
                })
                .collect();
            if waiting.is_empty() {
                continue;
            }
            let frames: Vec<Frame> = waiting
                .iter()
                .map(|&(x, z)| self.chunk_frame(x, z))
                .collect();
            let p = self.players.get_mut(&id).expect("player exists");
            p.deliver(&frame(Writer::packet(clientbound::CHUNK_BATCH_START)));
            for (pos, chunk) in waiting.iter().zip(&frames) {
                p.loaded.insert(*pos);
                p.deliver(chunk);
            }
            p.deliver(&frame(
                Writer::packet(clientbound::CHUNK_BATCH_FINISHED).varint(waiting.len() as i32),
            ));
        }
    }

    fn chunk_frame(&mut self, x: i32, z: i32) -> Frame {
        let mut body = Vec::with_capacity(64 * 1024);
        // The client places rain, snow and their sounds by these heightmaps, and does
        // not compute them itself.
        let chunk = self.chunk(x, z);
        let [surface, blocking, no_leaves] = chunk.heightmaps(in_heightmaps);
        let heightmaps = [
            (HEIGHTMAP_WORLD_SURFACE, surface),
            (HEIGHTMAP_MOTION_BLOCKING, blocking),
            (HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES, no_leaves),
        ];
        varint::write(&mut body, heightmaps.len() as i32);
        for (kind, heights) in heightmaps {
            varint::write(&mut body, kind);
            // Heights count from the bottom of the dimension.
            let below = (16 * self.dimension.span().first) as u16;
            let heights = heights.map(|h| h.saturating_sub(below));
            let longs = pack_heightmap(&heights);
            varint::write(&mut body, longs.len() as i32);
            for long in longs {
                body.extend_from_slice(&long.to_be_bytes());
            }
        }
        let span = self.dimension.span();
        self.chunk(x, z).encode_sections(&mut body, span);
        let entities = self.block_entities_in(x, z);
        varint::write(&mut body, entities.len() as i32);
        for (pos, kind, data) in entities {
            body.push(((pos.x & 15) << 4 | (pos.z & 15)) as u8);
            body.extend_from_slice(&(pos.y as i16).to_be_bytes());
            varint::write(&mut body, kind);
            match data {
                Some(data) => body
                    .extend_from_slice(&levitas_nbt::to_network(&levitas_nbt::Tag::Compound(data))),
                None => body.extend_from_slice(&[0x0A, 0x00]), // empty compound: no data
            }
        }
        self.chunk(x, z).light.encode(&mut body, span);
        frame(
            Writer::packet(clientbound::LEVEL_CHUNK_WITH_LIGHT)
                .i32(x)
                .i32(z)
                .bytes(&body),
        )
    }

    fn block(&mut self, pos: BlockPos) -> u16 {
        let (cx, cz) = pos.chunk();
        self.chunk(cx, cz)
            .get((pos.x & 15) as usize, pos.y, (pos.z & 15) as usize)
    }

    /// Changes a block and tells every player who has its chunk loaded.
    fn set_block(&mut self, pos: BlockPos, state: u16) {
        self.set_block_unseen(pos, state);
        let update = frame(block_update(pos, state));
        let chunk = pos.chunk();
        for p in self.players.values_mut() {
            if p.loaded.contains(&chunk) {
                p.deliver(&update);
            }
        }
    }

    /// Changes a block without telling clients, who work this one out on their own.
    fn set_block_unseen(&mut self, pos: BlockPos, state: u16) {
        let (cx, cz) = pos.chunk();
        let old =
            self.chunk(cx, cz)
                .set((pos.x & 15) as usize, pos.y, (pos.z & 15) as usize, state);
        self.dirty.insert((cx, cz));
        if old != state {
            self.block_changed(pos, old, state);
            self.block_index.changed(pos, old, state);
        }
        self.light
            .block_changed(&mut self.chunks, [pos.x, pos.y, pos.z], old, state);
        self.fluids_changed_around(pos);
    }

    /// Sends the light that changed since the last tick to players who see it, and
    /// remembers to save it.
    fn send_light_changes(&mut self) {
        for ((x, z), sky, block) in self.light.take_changes() {
            let Some(chunk) = self.chunks.get(&(x, z)) else {
                continue;
            };
            self.dirty.insert((x, z));
            let mut body = Vec::new();
            chunk
                .light
                .encode_sections(&mut body, sky, block, self.dimension.span());
            let update = frame(
                Writer::packet(clientbound::LIGHT_UPDATE)
                    .varint(x)
                    .varint(z)
                    .bytes(&body),
            );
            for p in self.players.values_mut() {
                if p.loaded.contains(&(x, z)) {
                    p.deliver(&update);
                }
            }
        }
    }

    /// Confirms the client's predicted block change with this sequence number.
    fn ack(&mut self, id: i32, sequence: i32) {
        self.send(
            id,
            Writer::packet(clientbound::BLOCK_CHANGED_ACK).varint(sequence),
        );
    }

    fn send(&mut self, id: i32, packet: Writer) {
        self.deliver_to(id, &frame(packet));
    }

    /// Delivers a frame that others may get as well.
    pub(super) fn deliver_to(&mut self, id: i32, f: &Frame) {
        match self.players.get_mut(&id) {
            Some(p) => p.deliver(f),
            None => self.send_later(id, f),
        }
    }

    /// Players who have chunk `chunk` loaded.
    pub(super) fn watchers_of(&self, chunk: (i32, i32)) -> HashSet<i32> {
        self.players
            .iter()
            .filter(|(_, p)| p.loaded.contains(&chunk))
            .map(|(&id, _)| id)
            .collect()
    }

    /// Shows dropped items and falling blocks to the players who have their chunk
    /// loaded and takes them away from those who no longer do; like mobs, each is
    /// looked at every third tick.
    fn track_ground_entities(&mut self) {
        let tick = self.now();
        let due = |id: i32| (tick + u64::from(id.unsigned_abs())).is_multiple_of(3);
        let item_ids: Vec<i32> = self.items.keys().copied().filter(|&id| due(id)).collect();
        for id in item_ids {
            let chunk = chunk_of(self.items[&id].pos());
            let watching = self.watchers_of(chunk);
            let item = &self.items[&id];
            let new: Vec<i32> = watching.difference(&item.viewers).copied().collect();
            let gone: Vec<i32> = item.viewers.difference(&watching).copied().collect();
            if new.is_empty() && gone.is_empty() {
                continue;
            }
            let spawn: Vec<_> = items::spawn_packets(id, item)
                .into_iter()
                .map(frame)
                .collect();
            for pid in new {
                if let Some(p) = self.players.get_mut(&pid) {
                    for f in &spawn {
                        p.deliver(f);
                    }
                }
            }
            for pid in gone {
                self.send(pid, items::remove_entity(id));
            }
            self.items.get_mut(&id).expect("listed").viewers = watching;
        }
        let falling_ids: Vec<i32> = self
            .falling_blocks
            .keys()
            .copied()
            .filter(|&id| due(id))
            .collect();
        for id in falling_ids {
            let f = &self.falling_blocks[&id];
            let watching = self.watchers_of(chunk_of(f.pos));
            let new: Vec<i32> = watching.difference(&f.viewers).copied().collect();
            let gone: Vec<i32> = f.viewers.difference(&watching).copied().collect();
            for pid in new {
                let packet = falling::spawn_packet(id, &self.falling_blocks[&id]);
                self.send(pid, packet);
            }
            for pid in gone {
                self.send(pid, items::remove_entity(id));
            }
            self.falling_blocks.get_mut(&id).expect("listed").viewers = watching;
        }
    }

    fn broadcast(&mut self, packet: Writer, except: Option<i32>) {
        let f = frame(packet);
        for (&id, p) in self.players.iter_mut() {
            if Some(id) != except {
                p.deliver(&f);
            }
        }
        self.tell_others(&f, except);
    }
}

/// The chunk a point is in.
pub(super) fn chunk_of(pos: [f64; 3]) -> (i32, i32) {
    (
        (pos[0] / 16.0).floor() as i32,
        (pos[2] / 16.0).floor() as i32,
    )
}

/// The spawn information shared by the login and respawn packets.
fn spawn_info(
    packet: Writer,
    (mode, previous): (u8, Option<u8>),
    dimension: Dimension,
    death: Option<(&str, BlockPos)>,
) -> Writer {
    let mut packet = packet
        .varint(dimension.type_id())
        .string(dimension.name())
        .i64(0) // hashed seed
        .varint(i32::from(mode))
        .varint(previous.map_or(0, |m| i32::from(m) + 1)) // 0: none
        .bool(false) // debug world
        .bool(true); // flat world
    if let Some((dim, pos)) = death {
        packet = packet.bool(true).string(dim).position(pos);
    } else {
        packet = packet.bool(false);
    }
    packet
        .varint(0) // portal cooldown
        .varint(dimension.sea_level())
}

fn position_packet(number: i32, pos: [f64; 3], yaw: f32, pitch: f32) -> Writer {
    Writer::packet(clientbound::PLAYER_POSITION)
        .varint(number)
        .f64(pos[0])
        .f64(pos[1])
        .f64(pos[2])
        .f64(0.0)
        .f64(0.0)
        .f64(0.0) // velocity
        .f32(yaw)
        .f32(pitch)
        .i32(0) // all values absolute
}

/// A text in chat.
fn chat(text: &Text) -> Writer {
    Writer::packet(clientbound::SYSTEM_CHAT)
        .component(text)
        .bool(false) // chat, not the action bar
}

fn system_chat(text: &str) -> Writer {
    Writer::packet(clientbound::SYSTEM_CHAT)
        .text(text)
        .bool(false) // chat, not the action bar
}

fn block_update(pos: BlockPos, state: u16) -> Writer {
    Writer::packet(clientbound::BLOCK_UPDATE)
        .position(pos)
        .varint(i32::from(state))
}

/// An entity swinging a hand (0 main, 1 off): a whack lasting vanilla's 6 ticks.
pub(super) fn swing(id: i32, hand: i32) -> Writer {
    const WHACK: i32 = 1;
    const SWING_TICKS: i32 = 6;
    Writer::packet(clientbound::SWING_ANIMATION)
        .varint(id)
        .varint(i32::from(hand != 0))
        .varint(WHACK)
        .varint(SWING_TICKS)
}

fn entity_event(id: i32, event: i8) -> Writer {
    Writer::packet(clientbound::ENTITY_EVENT).i32(id).i8(event)
}

/// Entity data of a player others see: the main hand (index 15) and the skin layers
/// shown (index 16), both set by the client.
fn player_data(id: i32, p: &Player) -> Writer {
    let packet = Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(15)
        .varint(42) // humanoid arm
        .varint(i32::from(p.main_hand))
        .u8(16)
        .varint(0) // byte
        .u8(p.skin_parts);
    parrots::write_shoulders(packet, p).u8(0xFF)
}

/// Packets that make a player's entity appear for others.
fn spawn_player(id: i32, p: &Player) -> Vec<Writer> {
    let mut packets = vec![
        Writer::packet(clientbound::ADD_ENTITY)
            .varint(id)
            .uuid(p.profile.uuid)
            .varint(entity_type::PLAYER)
            .f64(p.pos[0])
            .f64(p.pos[1])
            .f64(p.pos[2])
            .lp_vec3([0.0, 0.0, 0.0])
            .u8(angle(p.pitch))
            .u8(angle(p.yaw))
            .u8(angle(p.yaw)) // head yaw
            .varint(0), // entity data
        player_data(id, p),
        Writer::packet(clientbound::ROTATE_HEAD)
            .varint(id)
            .u8(angle(p.yaw)),
    ];
    packets.extend(player_looks::spawn_extras(id, p));
    packets
}

#[cfg(test)]
mod skin_tests {
    use super::*;

    #[test]
    fn a_players_skin_layers_come_with_the_entity() {
        let (tx, _rx) = mpsc::channel(4);
        let profile = Profile {
            uuid: 9,
            name: "Skinny".to_owned(),
            properties: Vec::new(),
        };
        let mut p = Player::new(profile, tx, [0.0, 0.0, 0.0]);
        p.skin_parts = 0x7F;
        p.main_hand = 0;
        let data = spawn_player(5, &p).swap_remove(1);
        let frame = data.into_frame();
        let mut r = levitas_protocol::Reader::new(&frame);
        r.varint().unwrap(); // length
        r.varint().unwrap(); // packet ID
        assert_eq!(r.varint().unwrap(), 5);
        assert_eq!((r.u8().unwrap(), r.varint().unwrap()), (15, 42));
        assert_eq!(r.varint().unwrap(), 0);
        assert_eq!((r.u8().unwrap(), r.varint().unwrap()), (16, 0));
        assert_eq!(r.u8().unwrap(), 0x7F);
        // No parrot on either shoulder.
        for index in [19, 20] {
            assert_eq!((r.u8().unwrap(), r.varint().unwrap()), (index, 19));
            assert_eq!(r.varint().unwrap(), 0);
        }
        assert_eq!(r.u8().unwrap(), 0xFF);
    }
}
