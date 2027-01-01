//! Tests of the traffic between dimensions, with all three of them running.

use levitas_nbt::{Compound, Tag};
use tokio::sync::{oneshot, watch};

use super::boats::Boat;
use super::crossing::{Login, ENTITY_COOLDOWN};
use super::minecarts::{Cart, CartKind};
use super::mobs::{Mob, MobKind};
use super::saved_entities::triple_of;
use super::travel::Via;
use super::*;
use crate::flat::FlatGenerator;

pub(super) fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "levitas-crossing-{}-{}",
        std::process::id(),
        next_entity_id()
    ));
    // A run long ago may have had the same process ID.
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// The three dimensions of a server, all of them flat, run by hand.
pub(super) struct Realm {
    pub(super) worlds: Vec<World>,
    inboxes: Vec<mpsc::Receiver<Event>>,
    links: HashMap<Dimension, mpsc::Sender<Event>>,
}

impl Realm {
    pub(super) fn new(dir: PathBuf, room: usize) -> Realm {
        let new = NewWorld {
            kind: WorldKind::Flat,
            seed: Some(0),
        };
        let mut worlds: Vec<World> = Dimension::ALL
            .map(|d| World::new_in(dir.clone(), new, d).0)
            .into();
        let (links, inboxes): (Vec<_>, Vec<_>) = worlds
            .iter()
            .map(|w| {
                let (tx, rx) = mpsc::channel(room);
                ((w.dimension, tx), rx)
            })
            .unzip();
        let links: HashMap<_, _> = links.into_iter().collect();
        let tab = tablist::TabList::default();
        let w = &worlds[0];
        let shared = (
            w.board.clone(),
            w.functions.clone(),
            w.sequences.clone(),
            w.pace.clone(),
        );
        for w in &mut worlds {
            w.terrain = Arc::new(FlatGenerator::new());
            w.generation = None;
            w.tab = tab.clone();
            w.board = shared.0.clone();
            w.functions = shared.1.clone();
            w.sequences = shared.2.clone();
            w.pace = shared.3.clone();
            w.links = links.clone();
            w.links.remove(&w.dimension);
        }
        Realm {
            worlds,
            inboxes,
            links,
        }
    }

    pub(super) fn at(&mut self, d: Dimension) -> &mut World {
        self.worlds
            .iter_mut()
            .find(|w| w.dimension == d)
            .expect("runs")
    }

    /// Has every world handle what came in for it, until all is quiet.
    pub(super) async fn deliver(&mut self) {
        let mut quiet = 0;
        while quiet < 20 {
            quiet += 1;
            // The forwarders get their turns.
            tokio::task::yield_now().await;
            for (w, rx) in self.worlds.iter_mut().zip(&mut self.inboxes) {
                while let Ok(event) = rx.try_recv() {
                    w.handle(event);
                    quiet = 0;
                }
            }
        }
    }

    pub(super) async fn tick(&mut self, times: usize) {
        for _ in 0..times {
            for w in &mut self.worlds {
                w.tick();
            }
            self.deliver().await;
        }
    }

    /// Stops the server as the real one does.
    async fn stop(mut self) {
        let (tx, mut rx) = oneshot::channel();
        self.at(Dimension::Overworld)
            .handle(Event::Shutdown { done: tx });
        for _ in 0..50 {
            self.deliver().await;
            if rx.try_recv().is_ok() {
                return;
            }
        }
        panic!("the server does not stop");
    }

    /// A player with a connection of their own.
    pub(super) fn player(
        &mut self,
        d: Dimension,
        name: &str,
        pos: [f64; 3],
    ) -> (i32, mpsc::Receiver<Frame>, travel::Route) {
        let (tx, rx) = mpsc::channel(4096);
        let route = watch::channel(self.links[&d].clone()).0;
        let mut p = Player::new(profile(name), tx, pos);
        p.route = Some(route.clone());
        p.in_dimension = d;
        let id = next_entity_id();
        let w = self.at(d);
        w.tab.add(p.profile.uuid, name, &[], p.mode);
        w.tab.set_place(p.profile.uuid, id, d);
        w.players.insert(id, p);
        (id, rx, route)
    }
}

pub(super) fn profile(name: &str) -> Profile {
    Profile {
        uuid: name.bytes().fold(7, |a, b| a * 31 + u128::from(b)),
        name: name.to_owned(),
        properties: Vec::new(),
    }
}

/// A lit portal in the plane of z = `z`, its opening at x 3 and 4 and y -59 to -57.
fn portal(w: &mut World, z: i32) {
    let obsidian = BlockInfo::by_name("minecraft:obsidian")
        .unwrap()
        .default_state;
    w.chunk(0, 0);
    for i in 0..4 {
        for j in 0..5 {
            if i == 0 || i == 3 || j == 0 || j == 4 {
                w.set_block(BlockPos::new(2 + i, -60 + j, z), obsidian);
            }
        }
    }
    assert!(w.try_light_portal(BlockPos::new(3, -59, z)));
}

const IN_PORTAL: [f64; 3] = [3.6, -59.0, 2.5];

fn stack(name: &str, count: i32) -> Stack {
    Stack::new(ItemInfo::id_of(name).unwrap(), count)
}

/// A saved entity without where it is and how it moves.
fn traits(mut nbt: Compound) -> Compound {
    for key in [
        "Pos",
        "Motion",
        "Rotation",
        "OnGround",
        "FallDistance",
        "fall_distance",
    ] {
        nbt.remove(key);
    }
    if let Some(riders) = nbt.list("Passengers").map(<[Tag]>::to_vec) {
        let riders: Vec<Tag> = riders
            .into_iter()
            .map(|r| match r {
                Tag::Compound(c) => Tag::Compound(traits(c)),
                other => other,
            })
            .collect();
        nbt.insert("Passengers", riders);
    }
    nbt
}

#[tokio::test]
async fn every_kind_of_entity_goes_through_whole() {
    let mut realm = Realm::new(temp_dir(), 64);
    let w = realm.at(Dimension::Overworld);
    portal(w, 2);
    // A tame, named dog, sitting and hurt.
    let mut dog = Mob::new(MobKind::Wolf, IN_PORTAL, &mut w.rng);
    dog.owner = Some(0xABC);
    dog.health = 7.0;
    dog.age = 123;
    let dog_was = traits(super::jockeys::to_nbt(w, &dog));
    w.mobs.insert(next_entity_id(), dog);
    // A chest minecart with something in it.
    let mut cart = Cart::new(IN_PORTAL, &mut w.rng);
    cart.kind = CartKind::Chest;
    let mut chest = vec![Stack::EMPTY; minecarts::CART_CHEST_SLOTS].into_boxed_slice();
    chest[5] = stack("minecraft:diamond", 11);
    cart.chest = Some(chest);
    let cart_was = traits(super::vehicles::cart_nbt(w, &cart));
    w.carts.insert(next_entity_id(), cart);
    // A boat with a cow in it.
    let boat_id = next_entity_id();
    let mut boat = Boat::new("minecraft:oak_boat", IN_PORTAL, 30.0, &mut w.rng);
    let mut cow = Mob::new(MobKind::Cow, IN_PORTAL, &mut w.rng);
    cow.vehicle = Some(boat_id);
    let cow_id = next_entity_id();
    boat.mobs = vec![cow_id];
    w.mobs.insert(cow_id, cow);
    let boat_was = traits(super::vehicles::boat_nbt(w, &boat));
    assert!(boat_was.list("Passengers").is_some(), "{boat_was:?}");
    w.boats.insert(boat_id, boat);
    // An old item, TNT about to go off, falling sand, experience, an arrow, a snowball.
    let old = Compound::new()
        .with("id", "minecraft:item")
        .with("Pos", saved_entities::doubles(IN_PORTAL))
        .with("Motion", saved_entities::doubles([0.0, 0.0, 0.1]))
        .with("Age", 5000i16)
        .with("Item", stack("minecraft:emerald", 7).to_nbt());
    let item_id = next_entity_id();
    w.items
        .insert(item_id, items::ItemEntity::from_nbt(&old).unwrap());
    w.prime_tnt(BlockPos::new(3, -59, 2), 60);
    w.falling_blocks.insert(
        next_entity_id(),
        falling::FallingBlock {
            state: BlockInfo::by_name("minecraft:sand").unwrap().default_state,
            pos: IN_PORTAL,
            vel: [0.0; 3],
            fall_distance: 0.0,
            age: 3,
            viewers: HashSet::default(),
        },
    );
    w.spawn_xp(IN_PORTAL, 3);
    w.shoot_arrow(
        0,
        false,
        arrows::Shot {
            from: IN_PORTAL,
            dir: [0.0, 0.0, 1.0],
            speed: 0.4,
            base_damage: 2.0,
            pickup: true,
            ..Default::default()
        },
    );
    w.set_up_stand([3.5, -59.0, 2.5], 0.0);
    w.tick_crossings();
    assert!(w.mobs.is_empty() && w.carts.is_empty() && w.boats.is_empty());
    assert!(w.items.is_empty() && w.tnt.is_empty() && w.falling_blocks.is_empty());
    assert!(w.orbs.is_empty() && w.arrows.is_empty() && w.armor_stands.is_empty());

    realm.deliver().await;
    let nether = realm.at(Dimension::Nether);
    assert_eq!(nether.mobs.len(), 2);
    let dog = nether
        .mobs
        .values()
        .find(|m| m.kind == MobKind::Wolf)
        .unwrap();
    assert_eq!(traits(super::jockeys::to_nbt(nether, dog)), dog_was);
    assert!(nether
        .gate_at(super::block_index::cell_of(dog.pos))
        .is_some());
    let cart = nether.carts.values().next().unwrap();
    assert_eq!(traits(super::vehicles::cart_nbt(nether, cart)), cart_was);
    let boat = nether.boats.values().next().unwrap();
    assert_eq!(traits(super::vehicles::boat_nbt(nether, boat)), boat_was);
    let item = nether.items[&item_id].to_nbt();
    assert_eq!(item.int("Age"), Some(5000));
    assert_eq!(
        nether.items[&item_id].stack(),
        stack("minecraft:emerald", 7)
    );
    assert_eq!(triple_of(&item, "Motion"), Some([0.0, 0.0, 0.1]));
    assert_eq!(nether.tnt.len(), 1);
    assert_eq!(nether.falling_blocks.values().next().unwrap().age, 3);
    assert_eq!(nether.orbs.len(), 1);
    assert_eq!(nether.arrows.len(), 1);
    assert_eq!(nether.armor_stands.len(), 1);
}

#[tokio::test]
async fn entities_stay_until_they_were_out_of_the_portal_for_long() {
    let mut realm = Realm::new(temp_dir(), 64);
    let w = realm.at(Dimension::Overworld);
    portal(w, 2);
    let mut stand = armor_stands::ArmorStand::new(IN_PORTAL, 0.0, &mut w.rng);
    stand.pos = IN_PORTAL;
    let id = next_entity_id();
    w.armor_stands.insert(id, stand);
    w.tick_crossings();
    realm.deliver().await;
    let nether = realm.at(Dimension::Nether);
    // In the portal they came out of the wait does not even begin.
    for _ in 0..ENTITY_COOLDOWN + 50 {
        nether.tick_crossings();
    }
    assert!(nether.armor_stands.contains_key(&id));
    let inside = nether.armor_stands[&id].pos;
    nether.armor_stands.get_mut(&id).unwrap().pos = [inside[0], inside[1], inside[2] + 5.0];
    for _ in 0..ENTITY_COOLDOWN - 5 {
        nether.tick_crossings();
    }
    // Too soon: it starts over.
    nether.armor_stands.get_mut(&id).unwrap().pos = inside;
    nether.tick_crossings();
    nether.armor_stands.get_mut(&id).unwrap().pos = [inside[0], inside[1], inside[2] + 5.0];
    for _ in 0..20 {
        nether.tick_crossings();
    }
    nether.armor_stands.get_mut(&id).unwrap().pos = inside;
    nether.tick_crossings();
    assert!(nether.armor_stands.contains_key(&id));
    nether.armor_stands.get_mut(&id).unwrap().pos = [inside[0], inside[1], inside[2] + 5.0];
    for _ in 0..ENTITY_COOLDOWN {
        nether.tick_crossings();
    }
    nether.armor_stands.get_mut(&id).unwrap().pos = inside;
    nether.tick_crossings();
    assert!(nether.armor_stands.is_empty());
    realm.deliver().await;
    let back = &realm.at(Dimension::Overworld).armor_stands[&id];
    assert!((back.pos[0] - IN_PORTAL[0]).abs() < 1e-6, "{:?}", back.pos);
    assert_eq!(back.pos[1], -59.0);
}

#[tokio::test]
async fn a_leashed_mob_leaves_its_lead_on_the_other_side() {
    let mut realm = Realm::new(temp_dir(), 64);
    let w = realm.at(Dimension::Overworld);
    portal(w, 2);
    let mut cow = Mob::new(MobKind::Cow, IN_PORTAL, &mut w.rng);
    cow.leash = Some(leads::Leash::Player { id: 1, uuid: 1 });
    w.mobs.insert(next_entity_id(), cow);
    let mut wither = Mob::new(MobKind::Wither, IN_PORTAL, &mut w.rng);
    wither.health = 100.0;
    let boss = next_entity_id();
    w.mobs.insert(boss, wither);
    w.tick_crossings();
    assert!(w.mobs.contains_key(&boss), "withers stay");
    assert!(w.items.is_empty());
    realm.deliver().await;
    realm.tick(20).await;
    assert!(realm.at(Dimension::Overworld).items.is_empty(), "it stays");
    let nether = realm.at(Dimension::Nether);
    let cow = nether.mobs.values().next().unwrap();
    assert!(cow.leash.is_none());
    let item = nether.items.values().next().unwrap();
    assert_eq!(item.stack(), stack("minecraft:lead", 1));
}

#[tokio::test]
async fn a_boat_takes_all_on_it_along_and_they_sit_on() {
    let mut realm = Realm::new(temp_dir(), 256);
    let (anna, mut anna_rx, route) = realm.player(Dimension::Overworld, "Anna", IN_PORTAL);
    let (ben, _ben_rx, _) = realm.player(Dimension::Overworld, "Ben", IN_PORTAL);
    let w = realm.at(Dimension::Overworld);
    portal(w, 2);
    let boat = next_entity_id();
    w.boats.insert(
        boat,
        Boat::new("minecraft:oak_boat", IN_PORTAL, 0.0, &mut w.rng),
    );
    assert!(w.board_boat(anna, boat));
    assert!(w.board_boat(ben, boat));
    w.boats.get_mut(&boat).unwrap().pos = IN_PORTAL;
    w.tick_crossings();
    assert!(w.players.is_empty() && w.boats.is_empty());
    realm.deliver().await;
    let nether = realm.at(Dimension::Nether);
    let (&id, there) = nether.boats.iter().next().unwrap();
    assert_eq!((there.rider, there.second), (Some(anna), Some(ben)));
    assert_eq!(nether.players[&anna].riding, Some(id));
    assert_eq!(nether.players[&ben].riding, Some(id));
    assert_eq!(nether.players[&anna].in_dimension, Dimension::Nether);
    // Their connection leads there, and the client is told.
    assert!(route
        .borrow()
        .same_channel(&realm.links[&Dimension::Nether]));
    let mut packets = 0;
    while anna_rx.try_recv().is_ok() {
        packets += 1;
    }
    assert!(packets > 5);
}

#[tokio::test]
async fn riders_of_mounts_keep_their_seats() {
    for kind in [MobKind::Horse, MobKind::Camel, MobKind::HappyGhast] {
        let mut realm = Realm::new(temp_dir(), 256);
        let (anna, _rx, _) = realm.player(Dimension::Overworld, "Anna", IN_PORTAL);
        let w = realm.at(Dimension::Overworld);
        portal(w, 2);
        let id = next_entity_id();
        let mob = Mob::new(kind, IN_PORTAL, &mut w.rng);
        w.mobs.insert(id, mob);
        w.tick_mobs();
        if kind == MobKind::HappyGhast {
            happy_ghasts::sit_again(w, anna, id);
        } else {
            w.mount_horse(anna, id);
        }
        assert_eq!(w.players[&anna].riding, Some(id), "{kind:?}");
        w.mobs.get_mut(&id).unwrap().pos = IN_PORTAL;
        w.tick_crossings();
        assert!(w.mobs.is_empty() && w.players.is_empty(), "{kind:?}");
        realm.deliver().await;
        let nether = realm.at(Dimension::Nether);
        let (&there, _) = nether.mobs.iter().next().unwrap();
        assert_eq!(nether.players[&anna].riding, Some(there), "{kind:?}");
        realm.tick(3).await;
        let nether = realm.at(Dimension::Nether);
        assert_eq!(nether.players[&anna].riding, Some(there), "{kind:?}");
    }
}

#[tokio::test]
async fn a_busy_dimension_loses_nobody() {
    // Room for one event only: the rest has to wait outside.
    let mut realm = Realm::new(temp_dir(), 1);
    let w = realm.at(Dimension::Overworld);
    portal(w, 2);
    for n in 0..40 {
        w.drop_at(IN_PORTAL, n);
    }
    w.tick_crossings();
    assert!(w.items.is_empty());
    realm.deliver().await;
    let nether = realm.at(Dimension::Nether);
    let mut there: Vec<i32> = nether.items.values().map(|i| i.stack().count).collect();
    there.sort_unstable();
    assert_eq!(there, (1..=40).collect::<Vec<i32>>());
}

impl World {
    fn drop_at(&mut self, pos: [f64; 3], n: i32) {
        let nbt = Compound::new()
            .with("Pos", saved_entities::doubles(pos))
            .with("Item", stack("minecraft:stone", n + 1).to_nbt());
        self.items
            .insert(next_entity_id(), items::ItemEntity::from_nbt(&nbt).unwrap());
    }
}

#[tokio::test]
async fn whoever_travels_as_the_server_stops_arrives_and_is_saved_once() {
    let dir = temp_dir();
    let mut realm = Realm::new(dir.clone(), 1);
    let (anna, _rx, _) = realm.player(Dimension::Overworld, "Anna", IN_PORTAL);
    let w = realm.at(Dimension::Overworld);
    portal(w, 2);
    w.players.get_mut(&anna).unwrap().inventory.slots[36] = stack("minecraft:diamond", 9);
    for n in 0..10 {
        w.drop_at(IN_PORTAL, n);
    }
    let cow = Mob::new(MobKind::Cow, IN_PORTAL, &mut w.rng);
    w.mobs.insert(next_entity_id(), cow);
    w.tick_crossings();
    assert!(w.hand_over(
        anna,
        Dimension::Nether,
        Some([0.5, 71.0, 0.5]),
        Via::Command
    ));
    // Everybody is between the two now. What is in the portal later stays.
    let sheep = Mob::new(MobKind::Sheep, IN_PORTAL, &mut w.rng);
    w.mobs.insert(next_entity_id(), sheep);
    realm.stop().await;

    let mut realm = Realm::new(dir, 64);
    let count = |w: &mut World| {
        for x in -2..=2 {
            for z in -2..=2 {
                w.chunk(x, z);
            }
        }
        let kinds: Vec<MobKind> = w.mobs.values().map(|m| m.kind).collect();
        (w.items.len(), kinds)
    };
    assert_eq!(
        count(realm.at(Dimension::Overworld)),
        (0, vec![MobKind::Sheep])
    );
    assert_eq!(count(realm.at(Dimension::Nether)), (10, vec![MobKind::Cow]));
    // The player logs in where they were sent, with what they carried.
    let (tx, _rx) = mpsc::channel(4096);
    let id = next_entity_id();
    let route = watch::channel(realm.links[&Dimension::Overworld].clone()).0;
    realm.at(Dimension::Overworld).handle(Event::Join {
        id,
        profile: profile("Anna"),
        out: tx,
        route,
        settings: (0, 0),
    });
    realm.deliver().await;
    assert!(realm.at(Dimension::Overworld).players.is_empty());
    let p = &realm.at(Dimension::Nether).players[&id];
    assert_eq!(p.pos, [0.5, 71.0, 0.5]);
    assert_eq!(p.inventory.slots[36], stack("minecraft:diamond", 9));
}

#[tokio::test]
async fn a_connection_lost_on_the_way_still_saves_the_player() {
    let dir = temp_dir();
    let mut realm = Realm::new(dir.clone(), 64);
    let (anna, rx, _) = realm.player(Dimension::Overworld, "Anna", [0.5, -60.0, 0.5]);
    let w = realm.at(Dimension::Overworld);
    w.tab.claim(profile("Anna").uuid);
    w.chunk(0, 0);
    w.players.get_mut(&anna).unwrap().inventory.slots[36] = stack("minecraft:diamond", 9);
    assert!(w.hand_over(
        anna,
        Dimension::Nether,
        Some([0.5, 71.0, 0.5]),
        Via::Command
    ));
    // The connection closes, and says so where nobody listens any more.
    drop(rx);
    w.handle(Event::Leave { id: anna });
    realm.deliver().await;
    let nether = realm.at(Dimension::Nether);
    assert!(nether.players.get(&anna).is_some_and(|p| p.kicked));
    // As the world's own loop does with those.
    nether.leave(anna);
    let mut p = Player::new(profile("Anna"), mpsc::channel(1).0, [0.0; 3]);
    let bytes = std::fs::read(nether.player_path(p.profile.uuid)).unwrap();
    let (_, nbt) = levitas_nbt::from_gzip(&bytes).unwrap();
    p.load_nbt(&nbt);
    assert_eq!(nbt.str("Dimension"), Some("minecraft:the_nether"));
    assert_eq!(p.inventory.slots[36], stack("minecraft:diamond", 9));
}

#[tokio::test]
async fn a_second_login_waits_for_the_first_to_be_saved() {
    let mut realm = Realm::new(temp_dir(), 64);
    let login = |realm: &mut Realm| {
        let (tx, rx) = mpsc::channel(4096);
        let id = next_entity_id();
        let route = watch::channel(realm.links[&Dimension::Overworld].clone()).0;
        realm.at(Dimension::Overworld).log_in(Login {
            id,
            profile: profile("Anna"),
            out: tx,
            route,
            settings: (0, 0),
        });
        (id, rx)
    };
    let (first, _rx) = login(&mut realm);
    let w = realm.at(Dimension::Overworld);
    w.players.get_mut(&first).unwrap().inventory.slots[36] = stack("minecraft:diamond", 9);
    assert!(w.hand_over(
        first,
        Dimension::Nether,
        Some([0.5, 71.0, 0.5]),
        Via::Command
    ));
    let (second, _rx) = login(&mut realm);
    assert!(
        realm.at(Dimension::Overworld).players.is_empty(),
        "it waits"
    );
    realm.deliver().await;
    let nether = realm.at(Dimension::Nether);
    assert!(nether.players[&first].kicked);
    nether.leave(first);
    realm.tick(2).await;
    let nether = realm.at(Dimension::Nether);
    assert_eq!(
        nether.players[&second].inventory.slots[36],
        stack("minecraft:diamond", 9)
    );
    assert_eq!(nether.players.len(), 1);
}

#[tokio::test]
async fn players_take_what_they_ride_out_of_the_game_and_back() {
    let dir = temp_dir();
    let mut realm = Realm::new(dir.clone(), 64);
    let (anna, _rx, _) = realm.player(Dimension::Overworld, "Anna", [0.5, -60.0, 0.5]);
    let w = realm.at(Dimension::Overworld);
    w.chunk(0, 0);
    let horse = next_entity_id();
    let mob = Mob::new(MobKind::Horse, [0.5, -60.0, 0.5], &mut w.rng);
    w.mobs.insert(horse, mob);
    w.mount_horse(anna, horse);
    w.leave(anna);
    assert!(w.mobs.is_empty(), "it is saved with the player");
    let (tx, _rx) = mpsc::channel(4096);
    let route = watch::channel(realm.links[&Dimension::Overworld].clone()).0;
    let id = next_entity_id();
    let w = realm.at(Dimension::Overworld);
    w.join(id, profile("Anna"), tx, route, (0, 0));
    assert_eq!(w.mobs.len(), 1);
    let (&horse, _) = w.mobs.iter().next().unwrap();
    assert_eq!(w.players[&id].riding, Some(horse));
    // Only once: saving now does not double it.
    w.save_player(id);
    assert!(!w.players[&id]
        .saved_extra
        .iter()
        .any(|(k, _)| k == "RootVehicle"));
}

#[tokio::test]
async fn end_portals_take_entities_to_the_platform_and_back_to_the_world_spawn() {
    let mut realm = Realm::new(temp_dir(), 64);
    let end_portal = BlockInfo::by_name("minecraft:end_portal")
        .unwrap()
        .default_state;
    let w = realm.at(Dimension::Overworld);
    w.chunk(0, 0);
    w.set_block(BlockPos::new(3, -60, 3), end_portal);
    let cow = Mob::new(MobKind::Cow, [3.5, -60.0, 3.5], &mut w.rng);
    w.mobs.insert(next_entity_id(), cow);
    w.tick_crossings();
    assert!(w.mobs.is_empty());
    realm.deliver().await;
    let end = realm.at(Dimension::End);
    let (&cow, m) = end.mobs.iter().next().unwrap();
    assert_eq!(m.pos, [100.5, 49.0, 0.5]);
    end.set_block(BlockPos::new(100, 49, 0), end_portal);
    end.crossing = Default::default(); // long after
    end.tick_crossings();
    assert!(!end.mobs.contains_key(&cow));
    realm.deliver().await;
    let w = realm.at(Dimension::Overworld);
    let spawn = w.spawn;
    assert_eq!(w.mobs.values().next().unwrap().pos, spawn);
}

#[tokio::test]
async fn a_pearl_takes_its_thrower_to_the_dimension_it_lands_in() {
    let mut realm = Realm::new(temp_dir(), 64);
    let (anna, _rx, _) = realm.player(Dimension::Overworld, "Anna", [3.5, -59.0, -4.5]);
    let w = realm.at(Dimension::Overworld);
    portal(w, 2);
    let (_, near) = w.portal_leads([3.5, -58.0, 2.5]).unwrap();
    let nether = realm.at(Dimension::Nether);
    let gate = nether.portal_exit(near, true);
    for x in -2..4 {
        for y in -4..4 {
            let c = gate.corner;
            nether.set_block(BlockPos::new(c.x + x, c.y + y, c.z + 4), block::STONE);
        }
    }
    let w = realm.at(Dimension::Overworld);
    w.throw_from_block(
        thrown::ThrownKind::EnderPearl,
        stack("minecraft:ender_pearl", 1),
        [3.5, -57.5, -1.0],
        [0.0, 0.0, 0.9],
    );
    for t in w.thrown.values_mut() {
        t.thrown_by(anna, profile("Anna").uuid);
    }
    realm.tick(60).await;
    assert!(realm.at(Dimension::Overworld).players.is_empty());
    let nether = realm.at(Dimension::Nether);
    let p = &nether.players[&anna];
    assert!(p.health < 20.0, "it hurt");
    assert!(nether.thrown.is_empty());
}

#[tokio::test]
async fn respawn_anchors_work_from_everywhere_until_they_are_empty() {
    let mut realm = Realm::new(temp_dir(), 256);
    let at = BlockPos::new(4, 80, 4);
    let anchor = BlockInfo::by_name("minecraft:respawn_anchor")
        .unwrap()
        .default_state;
    let (anna, _rx, _) = realm.player(Dimension::Nether, "Anna", [6.5, 80.0, 4.5]);
    let nether = realm.at(Dimension::Nether);
    nether.chunk(0, 0);
    for x in 0..8 {
        for z in 0..8 {
            nether.set_block(BlockPos::new(x, 79, z), block::STONE);
        }
    }
    nether.set_block(at, anchor);
    // Without a charge nothing happens; glowstone gives it one, which sets the spawn.
    assert!(!nether.use_respawn_anchor(anna, 36, at, anchor));
    nether.players.get_mut(&anna).unwrap().inventory.slots[36] = stack("minecraft:glowstone", 1);
    assert!(nether.use_respawn_anchor(anna, 36, at, anchor));
    assert!(nether.players[&anna].inventory.slots[36].is_empty());
    let charged = nether.block(at);
    assert_eq!(crate::blocks::prop(charged, "charges"), Some("1"));
    assert_eq!(levitas_world::lighting::emission(charged), 3);
    assert!(nether.use_respawn_anchor(anna, 36, at, charged));
    assert_eq!(nether.players[&anna].respawn, Some(at));
    // They die in the End and come back beside the anchor, which is empty then.
    assert!(nether.hand_over(anna, Dimension::End, Some([0.5, 80.0, 0.5]), Via::Command));
    realm.deliver().await;
    for back in [Dimension::Nether, Dimension::Overworld] {
        let from = if back == Dimension::Nether {
            Dimension::End
        } else {
            Dimension::Nether
        };
        let w = realm.at(from);
        w.players.get_mut(&anna).unwrap().alive = false;
        w.respawn(anna);
        realm.deliver().await;
        let w = realm.at(back);
        let p = &w.players[&anna];
        assert!(p.alive);
        if back == Dimension::Nether {
            assert_eq!(p.pos, [4.5, 80.0, 3.5]);
            assert_eq!(crate::blocks::prop(w.block(at), "charges"), Some("0"));
        } else {
            assert_eq!(p.pos, w.spawn);
            assert_eq!(p.respawn, None, "the empty anchor is forgotten");
        }
    }
}

#[tokio::test]
async fn piglins_and_hoglins_turn_after_the_trip_to_the_overworld() {
    // One at a time: together they would fight.
    for (kind, becomes) in [
        (MobKind::Piglin, MobKind::ZombifiedPiglin),
        (MobKind::Hoglin, MobKind::Zoglin),
    ] {
        let mut realm = Realm::new(temp_dir(), 256);
        // Somebody who keeps the chunks in memory.
        let (anna, _frames, _) = realm.player(Dimension::Overworld, "Anna", [12.5, -60.0, 12.5]);
        let w = realm.at(Dimension::Overworld);
        w.players.get_mut(&anna).unwrap().mode = GAME_MODE_CREATIVE;
        w.update_view(anna);
        let w = realm.at(Dimension::Nether);
        w.chunk(0, 0);
        let mut mob = Mob::new(kind, [5.5, -60.0, 5.5], &mut w.rng);
        mob.persistent = true;
        let id = next_entity_id();
        w.mobs.insert(id, mob);
        assert!(w.send_mob(id, Dimension::Overworld, [5.5, -60.0, 5.5]));
        realm.deliver().await;
        assert!(realm.at(Dimension::Nether).mobs.is_empty());
        let w = realm.at(Dimension::Overworld);
        let kinds = |w: &World| w.mobs.values().map(|m| m.kind).collect::<Vec<_>>();
        assert_eq!(kinds(w), [kind]);
        for _ in 0..320 {
            w.tick();
        }
        assert!(kinds(w).contains(&becomes), "{:?}", kinds(w));
    }
}

#[tokio::test]
async fn pearls_vanish_when_their_thrower_dies_elsewhere() {
    let mut realm = Realm::new(temp_dir(), 256);
    let (anna, _frames, _) = realm.player(Dimension::End, "Anna", [0.5, -60.0, 0.5]);
    let w = realm.at(Dimension::Nether);
    w.chunk(0, 0);
    w.throw_from_block(
        thrown::ThrownKind::EnderPearl,
        stack("minecraft:ender_pearl", 1),
        [5.5, 100.0, 5.5],
        [0.0; 3],
    );
    for t in w.thrown.values_mut() {
        t.thrown_by(anna, profile("Anna").uuid);
    }
    assert_eq!(w.thrown.len(), 1);
    realm
        .at(Dimension::End)
        .damage(anna, f32::MAX, survival::Damage::Kill);
    realm.deliver().await;
    assert!(realm.at(Dimension::Nether).thrown.is_empty());
}

/// Reads what a player is sent until `text` is in it.
async fn hears(frames: &mut mpsc::Receiver<Frame>, text: &str) {
    let wait = async {
        while let Some(f) = frames.recv().await {
            if super::command_tests::text_of(&f).is_some_and(|t| t.contains(text)) {
                return;
            }
        }
        panic!("the connection ended without {text}");
    };
    tokio::time::timeout(std::time::Duration::from_secs(240), wait)
        .await
        .unwrap_or_else(|_| panic!("never heard {text}"));
}

/// The real thing: three world tasks, a player going from one to the next by command,
/// and the server stopping right behind the last one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn running_worlds_pass_a_player_on_and_stop_in_the_middle() {
    let dir = temp_dir();
    let new = NewWorld {
        kind: WorldKind::Flat,
        seed: Some(0),
    };
    let join = |world: &mpsc::Sender<Event>| {
        let (out, frames) = mpsc::channel(100_000);
        let route = watch::channel(world.clone()).0;
        let id = next_entity_id();
        let event = Event::Join {
            id,
            profile: profile("Rana"),
            out,
            route: route.clone(),
            settings: (0, 0),
        };
        (id, event, frames, route)
    };
    let command = |id: i32, line: &str| Event::Command {
        id,
        command: line.to_owned(),
    };

    let world = spawn(dir.clone(), new);
    let (id, event, mut frames, route) = join(&world);
    world.send(event).await.unwrap();
    hears(&mut frames, "Welcome").await;
    world.send(command(id, "give @s diamond 7")).await.unwrap();
    hears(&mut frames, "Gave 7").await;
    world
        .send(command(id, "execute in the_end run tp @s 0.5 90 0.5"))
        .await
        .unwrap();
    hears(&mut frames, "Teleported Rana").await;
    // Their connection leads to the End by now; the server's answer comes from there.
    let end = route.borrow().clone();
    assert!(!end.same_channel(&world));
    end.send(command(id, "give @a emerald 3")).await.unwrap();
    hears(&mut frames, "Gave 3").await;
    end.send(command(id, "execute in overworld run tp @s 4.5 80 4.5"))
        .await
        .unwrap();
    let (done, stopped) = oneshot::channel();
    world.send(Event::Shutdown { done }).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(240), stopped)
        .await
        .expect("the server stops")
        .unwrap();

    // Once more: everything they had is there, once, on whichever side they were.
    let world = spawn(dir, new);
    let (id, event, mut frames, route) = join(&world);
    world.send(event).await.unwrap();
    hears(&mut frames, "Welcome").await;
    let here = route.borrow().clone();
    here.send(command(id, "clear @s diamond 0")).await.unwrap();
    hears(&mut frames, "Found 7").await;
    here.send(command(id, "clear @s emerald 0")).await.unwrap();
    hears(&mut frames, "Found 3").await;
    let (done, stopped) = oneshot::channel();
    world.send(Event::Shutdown { done }).await.unwrap();
    stopped.await.unwrap();
}

#[tokio::test]
async fn tnt_that_came_through_a_portal_spares_portals() {
    let mut realm = Realm::new(temp_dir(), 64);
    let w = realm.at(Dimension::Overworld);
    portal(w, 2);
    // Lit on the spot it takes the portal with it, but for the frame.
    w.prime_tnt(BlockPos::new(3, -59, 3), 1);
    w.tick_tnt();
    assert!(is_air(w.block(BlockPos::new(3, -59, 2))));
    assert!(w.try_light_portal(BlockPos::new(3, -59, 2)));
    w.prime_tnt(BlockPos::new(3, -59, 2), 2);
    w.tick_crossings();
    realm.deliver().await;
    let nether = realm.at(Dimension::Nether);
    let at = nether.tnt.values().next().expect("it came through").pos;
    let block = super::block_index::cell_of(at);
    assert!(nether.gate_at(block).is_some());
    for _ in 0..2 {
        nether.tick_tnt();
    }
    assert!(nether.tnt.is_empty(), "it went off");
    assert!(nether.gate_at(block).is_some());
    assert!(!nether.crossing.spares_portals);
}

#[tokio::test]
async fn what_flies_as_the_server_stops_flies_on_later() {
    let dir = temp_dir();
    let mut realm = Realm::new(dir.clone(), 64);
    let (anna, _rx, _) = realm.player(Dimension::Overworld, "Anna", [8.5, -60.0, 8.5]);
    let w = realm.at(Dimension::Overworld);
    w.chunk(0, 0);
    w.prime_tnt(BlockPos::new(3, -20, 2), 60);
    for (kind, item, at) in [
        (thrown::ThrownKind::Snowball, "minecraft:snowball", 4.5),
        (thrown::ThrownKind::EnderPearl, "minecraft:ender_pearl", 6.5),
    ] {
        w.throw_from_block(kind, stack(item, 1), [at, 20.0, at], [0.0, 0.5, 0.0]);
    }
    for t in w.thrown.values_mut().filter(|t| t.is_pearl()) {
        t.thrown_by(anna, profile("Anna").uuid);
    }
    assert!(w.hand_over(
        anna,
        Dimension::Nether,
        Some([0.5, 71.0, 0.5]),
        Via::Command
    ));
    realm.deliver().await;
    // Hers in the Nether goes with her; the one she left behind waits in its chunk.
    let nether = realm.at(Dimension::Nether);
    nether.throw_from_block(
        thrown::ThrownKind::EnderPearl,
        stack("minecraft:ender_pearl", 1),
        [2.5, 100.0, 2.5],
        [0.0, 0.5, 0.0],
    );
    for t in nether.thrown.values_mut() {
        t.thrown_by(anna, profile("Anna").uuid);
    }
    realm.stop().await;

    let mut realm = Realm::new(dir, 64);
    let w = realm.at(Dimension::Overworld);
    w.chunk(0, 0);
    assert_eq!(w.tnt.len(), 1);
    let tnt = w.tnt.values().next().unwrap().to_nbt();
    assert_eq!(tnt.int("fuse"), Some(60));
    let snowballs = |w: &World| w.thrown.values().filter(|t| !t.is_pearl()).count();
    assert_eq!((w.thrown.len(), snowballs(w)), (2, 1));
    // The pearl hangs still until she is back.
    for _ in 0..5 {
        w.tick_thrown();
    }
    let left = |w: &World| w.thrown.values().find(|t| t.is_pearl()).map(|t| t.pos);
    assert_eq!(left(w), Some([6.5, 20.0, 6.5]));
    assert!(realm.at(Dimension::Nether).thrown.is_empty());
    let (tx, _rx) = mpsc::channel(4096);
    let id = next_entity_id();
    let route = watch::channel(realm.links[&Dimension::Overworld].clone()).0;
    realm.at(Dimension::Overworld).handle(Event::Join {
        id,
        profile: profile("Anna"),
        out: tx,
        route,
        settings: (0, 0),
    });
    realm.deliver().await;
    let nether = realm.at(Dimension::Nether);
    let pearl = nether.thrown.values().next().expect("her pearl is back");
    assert!(pearl.is_pearl() && pearl.thrower() == id);
    assert_eq!(pearl.pos, [2.5, 100.0, 2.5]);
    assert_eq!(pearl.vel, [0.0, 0.5, 0.0]);
    let extra = &nether.players[&id].saved_extra;
    assert!(!extra.iter().any(|(key, _)| key == "ender_pearls"));
    // The other one flies on now, and takes her along where it lands.
    nether.thrown.clear();
    for _ in 0..120 {
        realm.tick(1).await;
    }
    let w = realm.at(Dimension::Overworld);
    assert_eq!(left(w), None);
    assert!(
        w.players.contains_key(&id),
        "her pearl from before fetched her"
    );
}

#[tokio::test]
async fn raiders_who_take_a_portal_leave_their_raid() {
    let mut realm = Realm::new(temp_dir(), 64);
    let w = realm.at(Dimension::Overworld);
    portal(w, 2);
    w.start_raid([3.5, -59.0, 8.5], 1);
    let raid = *w.raids.keys().next().expect("a raid");
    let mut raider = Mob::new(MobKind::Pillager, IN_PORTAL, &mut w.rng);
    raider.raid_id = Some(raid);
    let id = next_entity_id();
    w.mobs.insert(id, raider);
    w.raids.get_mut(&raid).unwrap().raiders.insert(id);
    w.tick_crossings();
    let r = &w.raids[&raid];
    // Otherwise the wave would never be over.
    assert!(r.raiders.is_empty() && r.away.is_empty());
    realm.deliver().await;
    let mut there = realm.at(Dimension::Nether).mobs.values();
    assert!(there.next().is_some_and(|m| m.raid_id.is_none()));
}

#[tokio::test]
async fn first_moves_count_from_where_the_player_is_by_then() {
    let mut realm = Realm::new(temp_dir(), 256);
    let (anna, _rx, _) = realm.player(Dimension::Overworld, "Anna", [0.5, -60.0, 0.5]);
    let w = realm.at(Dimension::Overworld);
    w.chunk(0, 0);
    w.players.get_mut(&anna).unwrap().level = 0;
    assert!(w.travel(anna, Dimension::Nether, [0.5, 80.0, 0.5]));
    realm.deliver().await;
    let nether = realm.at(Dimension::Nether);
    assert!(
        nether.players[&anna].level == 4,
        "operators are looked up again"
    );
    // A move from before the trip is dropped...
    nether.move_player(anna, Some([200.5, -60.0, 0.5]), None, true);
    assert_eq!(nether.players[&anna].pos, [0.5, 80.0, 0.5]);
    // ... but one from where a boat or a command took them meanwhile is not.
    nether.teleport(anna, [60.5, 80.0, 0.5]);
    nether.move_player(anna, Some([60.7, 80.0, 0.5]), None, true);
    assert_eq!(nether.players[&anna].pos, [60.7, 80.0, 0.5]);
}
