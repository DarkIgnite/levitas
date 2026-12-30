//! The End as a whole: the dragon's fight from the first crystal to the last gateway,
//! the ways out, and what is on the outer islands.

use std::path::{Path, PathBuf};

use levitas_nbt::{Compound, Tag};

use super::dimension::Dimension;
use super::dragon::{Phase, Struck, MAX_HEALTH};
use super::end_fight::gateway_spot;
use super::*;
use crate::blocks::{name, offset, Dir};
use crate::connection::Profile;

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "levitas-the-end-{}-{}",
        std::process::id(),
        next_entity_id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn end_in(dir: &Path) -> World {
    let new = NewWorld {
        kind: WorldKind::Flat,
        seed: Some(1),
    };
    let mut w = World::new_in(dir.to_path_buf(), new, Dimension::End).0;
    // Terrain at once, not from the workers.
    w.generation = None;
    w
}

fn state(name: &str) -> u16 {
    BlockInfo::by_name(name).unwrap().default_state
}

fn item(name: &str) -> i32 {
    ItemInfo::id_of(name).unwrap()
}

/// The arena with little in it but a floor and the pillars' bedrock, as making the real
/// one takes long.
fn arena(w: &mut World) {
    let biomes = SyncedRegistry::get("minecraft:worldgen/biome").unwrap();
    let kind = levitas_world::Kind::biomes(biomes.entries.len());
    let end = biomes.id_of("minecraft:the_end").unwrap() as u16;
    let mut floor = Chunk::empty(end, kind);
    for x in 0..16 {
        for z in 0..16 {
            for y in 55..=60 {
                floor.set(x, y, z, state("minecraft:end_stone"));
            }
        }
    }
    for x in -8..8 {
        for z in -8..8 {
            w.chunks.insert((x, z), floor.clone());
        }
    }
}

fn join(w: &mut World, at: [f64; 3]) -> i32 {
    let (out, _) = mpsc::channel(1_000_000);
    let id = next_entity_id();
    let profile = Profile {
        name: "Alice".to_owned(),
        uuid: 1,
        properties: Vec::new(),
    };
    w.players.insert(id, Player::new(profile, out, at));
    id
}

fn dragon(w: &World) -> &super::dragon::Dragon {
    w.fight.as_ref().unwrap().dragon.as_ref().expect("a dragon")
}

fn killed(w: &World) -> bool {
    w.fight.as_ref().unwrap().killed
}

fn podium(w: &World) -> BlockPos {
    w.fight.as_ref().unwrap().podium.unwrap()
}

/// Kills the dragon and waits until it is gone. Returns the experience it left.
fn slay(w: &mut World, player: i32) -> i32 {
    w.orbs.clear();
    assert!(w.hurt_dragon(1000.0, true, Some(player)));
    assert_eq!(dragon(w).phase, Phase::Dying);
    assert!(!w.hurt_dragon(1000.0, true, Some(player)), "it is dead");
    for _ in 0..2000 {
        w.tick_dragon_fight();
        if killed(w) {
            return w.orbs.values().map(|o| o.value).sum();
        }
    }
    panic!("it never burst");
}

fn gateways(w: &World) -> Vec<BlockPos> {
    (0..20)
        .map(gateway_spot)
        .filter(|&at| w.loaded_block(at).map(name) == Some("minecraft:end_gateway"))
        .collect()
}

/// Puts a crystal on every side of the portal, as a player does.
fn place_four(w: &mut World, player: i32) -> Vec<i32> {
    let p = podium(w);
    let before: HashSet<i32> = w.crystals.keys().copied().collect();
    for dir in Dir::HORIZONTAL {
        let [dx, _, dz] = dir.step();
        let slot = w.players[&player].hand_slot(0);
        w.players.get_mut(&player).unwrap().inventory.slots[slot] =
            Stack::new(item("minecraft:end_crystal"), 1);
        let rim = BlockPos::new(p.x + 3 * dx, p.y, p.z + 3 * dz);
        assert!(w.place_crystal(player, slot, rim));
    }
    let new = w.crystals.keys().copied().filter(|c| !before.contains(c));
    new.collect()
}

#[test]
fn the_dragon_dies_leaves_its_treasures_and_comes_back_for_four_crystals() {
    let dir = temp_dir();
    let mut w = end_in(&dir);
    arena(&mut w);
    let player = join(&mut w, [60.5, 61.0, 0.5]);
    w.players.get_mut(&player).unwrap().mode = GAME_MODE_CREATIVE;
    for _ in 0..30 {
        w.tick_dragon_fight();
    }
    assert_eq!(dragon(&w).health, MAX_HEALTH);
    assert_eq!(w.crystals.len(), 10);
    let p = podium(&w);
    assert_eq!(w.block(BlockPos::new(0, p.y + 3, 0)), block::BEDROCK);
    assert_eq!(w.block(BlockPos::new(1, p.y, 1)), block::AIR);

    let xp = slay(&mut w, player);
    assert_eq!(xp, 12_000);
    assert_eq!(
        name(w.block(BlockPos::new(1, p.y, 1))),
        "minecraft:end_portal"
    );
    let egg = BlockPos::new(0, p.y + 4, 0);
    assert_eq!(w.block(egg), block::DRAGON_EGG);
    assert_eq!(gateways(&w).len(), 1);
    let first = gateways(&w)[0];
    assert_eq!(w.block(offset(first, Dir::Up)), block::BEDROCK);

    // Three crystals do nothing; the fourth closes the portal.
    let four = place_four(&mut w, player);
    assert_eq!(four.len(), 4);
    assert_eq!(w.block(BlockPos::new(1, p.y, 1)), block::AIR);
    assert_eq!(w.block(egg), block::AIR, "the egg is lost");
    for _ in 0..150 {
        w.tick_dragon_fight();
    }
    // Breaking one calls it off.
    assert!(w.hit_crystal(player, four[0]));
    w.tick_dragon_fight();
    assert_eq!(
        name(w.block(BlockPos::new(1, p.y, 1))),
        "minecraft:end_portal"
    );
    assert!(killed(&w));
    for id in w.crystals.keys().copied().collect::<Vec<_>>() {
        w.take_crystal(id);
    }

    // The whole of it, with a restart half way.
    place_four(&mut w, player);
    for _ in 0..300 {
        w.tick_dragon_fight();
    }
    w.save_fight();
    w.save_mobs();
    let chunks = std::mem::take(&mut w.chunks);
    drop(w);
    let mut w = end_in(&dir);
    let load: Vec<(i32, i32)> = chunks.keys().copied().collect();
    for (at, chunk) in chunks {
        w.chunks.insert(at, chunk);
    }
    for (x, z) in load {
        w.load_mobs(x, z);
    }
    let player = join(&mut w, [60.5, 61.0, 0.5]);
    w.players.get_mut(&player).unwrap().mode = GAME_MODE_CREATIVE;
    let mut ticks = 300;
    while killed_or_new(&w) {
        w.tick_dragon_fight();
        ticks += 1;
        assert!(ticks < 700);
    }
    assert!((600..=606).contains(&ticks), "{ticks}");
    assert_eq!(dragon(&w).health, MAX_HEALTH);
    assert_eq!(
        w.crystals.len(),
        10,
        "one on every pillar, and none left below"
    );
    assert!(w
        .crystals
        .values()
        .all(|c| !c.invulnerable && c.beam.is_none()));
    let bars = (-60..60)
        .flat_map(|x| (-60..60).map(move |z| (x, z)))
        .filter(|&(x, z)| {
            let at = BlockPos::new(x, 79, z);
            w.loaded_block(at).map(name) == Some("minecraft:iron_bars")
        });
    assert!(bars.count() >= 16, "the second smallest has its cage");

    let xp = slay(&mut w, player);
    assert_eq!(xp, 500);
    assert_ne!(w.block(egg), block::DRAGON_EGG);
    assert_eq!(gateways(&w).len(), 2);

    // Nobody near: the fight holds nothing.
    w.players.clear();
    w.tick_dragon_fight();
    assert_eq!(w.fight_chunks().count(), 0);
}

fn killed_or_new(w: &World) -> bool {
    w.fight.as_ref().is_none_or(|f| f.dragon.is_none())
}

#[test]
fn the_dragon_goes_through_its_phases() {
    let mut w = end_in(&temp_dir());
    arena(&mut w);
    let player = join(&mut w, [10.5, 61.0, 0.5]);
    let mut seen = HashSet::new();
    let mut lost = false;
    for i in 0..200_000 {
        if i == 3000 {
            // Without crystals it comes down more often.
            for id in w.crystals.keys().copied().collect::<Vec<_>>() {
                w.take_crystal(id);
            }
        }
        // Near the portal for a while, then farther off.
        let near = (i / 2000) % 2 == 0;
        let p = w.players.get_mut(&player).unwrap();
        lost |= p.health < 20.0;
        p.health = 20.0;
        p.alive = true;
        p.pos = [if near { 10.5 } else { 45.5 }, 61.0, 0.5];
        w.tick += 1;
        w.tick_dragon_fight();
        w.tick_fireballs();
        w.tick_area_effect_clouds();
        if let Some(d) = w.fight.as_ref().and_then(|f| f.dragon.as_ref()) {
            seen.insert(d.phase as u8);
            let far = d.pos[0].hypot(d.pos[2]);
            assert!(
                far < 200.0 && d.pos[1] > 40.0 && d.pos[1] < 200.0,
                "{:?}",
                d.pos
            );
        }
        if seen.len() == 9 {
            break;
        }
    }
    assert_eq!(seen.len(), 9, "all but dying and hovering: {seen:?}");
    assert!(lost, "it hurt the player");
}

/// Ticks until the dragon sits.
fn until_it_sits(w: &mut World) {
    let d = w.fight.as_mut().unwrap().dragon.as_mut().unwrap();
    d.phase = Phase::Landing;
    d.pos = [0.5, 80.0, 0.5];
    for _ in 0..300 {
        w.tick_dragon_fight();
        if dragon(w).phase.is_sitting() {
            return;
        }
    }
    panic!("it never landed");
}

#[test]
fn a_sitting_dragon_throws_arrows_back_and_leaves_when_hurt() {
    let mut w = end_in(&temp_dir());
    arena(&mut w);
    let player = join(&mut w, [50.5, 61.0, 0.5]);
    w.players.get_mut(&player).unwrap().mode = GAME_MODE_CREATIVE;
    for _ in 0..30 {
        w.tick_dragon_fight();
    }
    for id in w.crystals.keys().copied().collect::<Vec<_>>() {
        w.take_crystal(id);
    }
    // Flying, an arrow in the head counts in full, elsewhere a quarter and one.
    let head = dragon(&w).parts()[0];
    let at = [head.0[0], head.0[1] + 0.5, head.0[2]];
    assert_eq!(w.dragon_or_crystal_at(at, 8.0, player, true), Struck::Hit);
    assert_eq!(dragon(&w).health, MAX_HEALTH - 8.0);
    assert!(!w.hurt_dragon(8.0, true, Some(player)), "too soon");
    until_it_sits(&mut w);
    let head = dragon(&w).parts()[0];
    let at = [head.0[0], head.0[1] + 0.5, head.0[2]];
    let before = dragon(&w).health;
    assert_eq!(
        w.dragon_or_crystal_at(at, 8.0, player, true),
        Struck::Bounced
    );
    assert_eq!(dragon(&w).health, before);
    for _ in 0..12 {
        w.tick_dragon_fight();
    }
    assert!(w.hurt_dragon(80.0, false, Some(player)));
    assert_eq!(dragon(&w).health, before - 21.0, "a quarter and one");
    assert!(dragon(&w).phase.is_sitting());
    for _ in 0..12 {
        w.tick_dragon_fight();
    }
    assert!(w.hurt_dragon(40.0, true, Some(player)));
    assert_eq!(dragon(&w).phase, Phase::TakingOff);
}

#[test]
fn a_crystal_heals_the_dragon_and_its_loss_hurts() {
    let mut w = end_in(&temp_dir());
    arena(&mut w);
    let player = join(&mut w, [50.5, 61.0, 0.5]);
    w.players.get_mut(&player).unwrap().mode = GAME_MODE_CREATIVE;
    for _ in 0..30 {
        w.tick_dragon_fight();
    }
    let (&id, at) = w.crystals.iter().next().map(|(i, c)| (i, c.pos)).unwrap();
    let d = w.fight.as_mut().unwrap().dragon.as_mut().unwrap();
    d.phase = Phase::Hovering;
    d.pos = [at[0], at[1] + 15.0, at[2]];
    d.health = 100.0;
    for _ in 0..100 {
        w.tick += 1;
        w.tick_dragon_fight();
    }
    assert_eq!(dragon(&w).health, 110.0);
    assert!(w.hit_crystal(player, id));
    assert!(dragon(&w).health <= 100.0);
    assert_eq!(w.crystals.len(), 9);
}

fn level_dat(dir: &Path, fight: Compound) {
    let root = Compound::new().with("Data", Compound::new().with("DragonFight", fight));
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("level.dat"), levitas_nbt::to_gzip("", &root)).unwrap();
}

#[test]
fn fights_of_older_worlds_are_taken_over() {
    // A dead dragon in vanilla's level.dat, two gateways gone.
    let dir = temp_dir();
    let left: Vec<Tag> = (0..18).map(Tag::Int).collect();
    level_dat(
        &dir,
        Compound::new()
            .with("DragonKilled", true)
            .with("PreviouslyKilled", true)
            .with("Gateways", left)
            .with("ExitPortalLocation", vec![0, 62, 0]),
    );
    let mut w = end_in(&dir);
    arena(&mut w);
    join(&mut w, [10.5, 61.0, 0.5]);
    for _ in 0..50 {
        w.tick_dragon_fight();
    }
    assert!(killed(&w) && w.fight.as_ref().unwrap().dragon.is_none());
    assert_eq!(podium(&w), BlockPos::new(0, 62, 0));
    assert!(w.crystals.is_empty() && gateways(&w).is_empty());

    // What Levitas itself wrote: the dragon is dead, and a gateway is owed.
    let dir = temp_dir();
    let mut w = end_in(&dir);
    let folder = w.dimension.folder(&w.dir);
    std::fs::create_dir_all(&folder).unwrap();
    let old = Compound::new()
        .with("DragonKilled", true)
        .with("Podium", vec![0, 61, 0]);
    std::fs::write(
        folder.join("levitas_dragon.dat"),
        levitas_nbt::to_gzip("", &old),
    )
    .unwrap();
    arena(&mut w);
    join(&mut w, [10.5, 61.0, 0.5]);
    for _ in 0..50 {
        w.tick_dragon_fight();
    }
    assert!(killed(&w));
    assert_eq!(gateways(&w).len(), 1);

    // The same with the fight going on: its crystals and health are kept.
    let dir = temp_dir();
    let mut w = end_in(&dir);
    let folder = w.dimension.folder(&w.dir);
    std::fs::create_dir_all(&folder).unwrap();
    let crystal = Compound::new()
        .with("x", 42.5)
        .with("y", 104.0)
        .with("z", 0.5);
    let old = Compound::new()
        .with("DragonKilled", false)
        .with("Podium", vec![0, 61, 0])
        .with("Crystals", vec![Tag::Compound(crystal)])
        .with("Health", 77.0f32);
    std::fs::write(
        folder.join("levitas_dragon.dat"),
        levitas_nbt::to_gzip("", &old),
    )
    .unwrap();
    arena(&mut w);
    join(&mut w, [10.5, 61.0, 0.5]);
    w.tick_dragon_fight();
    w.tick_dragon_fight();
    assert_eq!(w.crystals.len(), 1);
    assert_eq!(dragon(&w).health, 77.0);

    // Without any file, an open portal says that it is dead.
    let mut w = end_in(&temp_dir());
    arena(&mut w);
    for (x, z) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        w.set_block(BlockPos::new(x, 63, z), state("minecraft:end_portal"));
    }
    join(&mut w, [10.5, 61.0, 0.5]);
    for _ in 0..50 {
        w.tick_dragon_fight();
    }
    assert!(killed(&w) && w.crystals.is_empty());
    assert_eq!(podium(&w).y, 63);
}

#[test]
fn crystals_need_room_on_obsidian_burn_and_last() {
    let dir = temp_dir();
    let mut w = end_in(&dir);
    arena(&mut w);
    let player = join(&mut w, [8.5, 61.0, 8.5]);
    let slot = w.players[&player].hand_slot(0);
    let give = |w: &mut World| {
        w.players.get_mut(&player).unwrap().inventory.slots[slot] =
            Stack::new(item("minecraft:end_crystal"), 1);
    };
    give(&mut w);
    let base = BlockPos::new(4, 60, 4);
    assert!(w.place_crystal(player, slot, base));
    assert!(w.crystals.is_empty(), "end stone is no ground for it");
    w.set_block(base, block::OBSIDIAN);
    w.set_block(BlockPos::new(4, 62, 4), block::STONE);
    w.place_crystal(player, slot, base);
    assert!(w.crystals.is_empty(), "it needs two blocks of room");
    w.set_block(BlockPos::new(4, 62, 4), block::AIR);
    w.place_crystal(player, slot, base);
    assert_eq!(w.crystals.len(), 1);
    assert!(w.players[&player].inventory.slots[slot].is_empty());
    assert!(w.crystals.values().all(|c| !c.show_bottom));
    give(&mut w);
    w.place_crystal(player, slot, base);
    assert_eq!(w.crystals.len(), 1, "one is there already");
    w.tick_crystals();
    assert!(name(w.block(BlockPos::new(4, 61, 4))).ends_with("fire"));

    w.save_mobs();
    drop(w);
    let mut w = end_in(&dir);
    arena(&mut w);
    w.load_mobs(0, 0);
    assert_eq!(w.crystals.len(), 1);
    assert_eq!(w.crystals.values().next().unwrap().pos, [4.5, 61.0, 4.5]);
    // An arrow sets it off.
    w.shoot_arrow(
        0,
        false,
        arrows::Shot {
            from: [4.5, 62.0, 10.5],
            dir: [0.0, 0.0, -1.0],
            speed: 2.0,
            base_damage: 2.0,
            ..Default::default()
        },
    );
    for _ in 0..10 {
        w.tick_arrows();
    }
    assert!(w.crystals.is_empty());
    let hole = name(w.block(BlockPos::new(5, 60, 4)));
    assert_eq!(hole, "minecraft:air", "it blew a hole");
}

#[tokio::test]
async fn gateways_lead_out_and_back_for_all_kinds_of_things() {
    let dir = temp_dir();
    let mut w = end_in(&dir);
    arena(&mut w);
    let gate = gateway_spot(0);
    w.open_gateway(gate);
    let inside = [gate.x as f64 + 0.5, f64::from(gate.y), gate.z as f64 + 0.5];
    let player = join(&mut w, inside);
    w.tick_gateways();
    let at = w.players[&player].pos;
    assert!((740.0..1320.0).contains(&at[0].hypot(at[2])), "{at:?}");
    let feet = BlockPos::new(at[0].floor() as i32, at[1] as i32, at[2].floor() as i32);
    assert!(is_air(w.block(feet)) && !is_air(w.block(offset(feet, Dir::Down))));

    // Another gateway is there, and leads back beside the first.
    let far = w
        .block_index
        .all(super::block_index::Watch::Gateway)
        .into_iter()
        .find(|&g| g != gate)
        .expect("a way back");
    let back = [
        f64::from(far.x) + 0.5,
        f64::from(far.y),
        f64::from(far.z) + 0.5,
    ];
    let p = w.players.get_mut(&player).unwrap();
    p.pos = back;
    p.portal_cooldown = 0;
    w.tick_gateways();
    let at = w.players[&player].pos;
    let off = (at[0] - inside[0]).abs().max((at[2] - inside[2]).abs());
    assert!((2.0..=5.0).contains(&off), "{at:?}");

    // It glows for a while and takes nothing; then an item goes out to the same place.
    w.scatter_item(inside, Stack::new(block_item("minecraft:stone"), 1));
    let drop = *w.items.keys().next().unwrap();
    let there = |w: &World| {
        let p = w.items[&drop].pos();
        (p[0] - back[0]).abs() < 8.0 && (p[2] - back[2]).abs() < 8.0
    };
    w.items.get_mut(&drop).unwrap().shove(inside, [0.0; 3]);
    w.tick_gateways();
    assert!(!there(&w));
    for _ in 0..40 {
        w.tick_gateways();
    }
    assert!(there(&w));

    // Someone who throws a pearl into it goes through.
    for _ in 0..41 {
        w.tick_gateways();
    }
    assert!(w.pearl_in_gateway(inside, player));
    let at = w.players[&player].pos;
    assert!((at[0] - back[0]).abs() < 8.0 && (at[2] - back[2]).abs() < 8.0);

    // Where it leads is saved.
    let saved = w.gateways_nbt(gate.chunk());
    assert_eq!(
        saved[0].int_array("exit_portal"),
        Some(&[far.x, far.y, far.z][..])
    );
    let shown = w.portals_shown(gate.chunk());
    assert!(shown.iter().any(|(at, _, _)| *at == gate));
}

fn block_item(name: &str) -> i32 {
    item(name)
}

#[tokio::test]
async fn the_credits_roll_once() {
    let mut w = end_in(&temp_dir());
    let (tx, mut rx) = mpsc::channel(16);
    w.links.insert(Dimension::Overworld, tx);
    arena(&mut w);
    let portal = BlockPos::new(20, 61, 20);
    w.set_block(portal, state("minecraft:end_portal"));
    let player = join(&mut w, [20.5, 61.0, 20.5]);
    w.tick_end_portals();
    let p = &w.players[&player];
    assert!(p.credits && !p.alive);
    assert_eq!(p.saved_extra.int("seenCredits"), Some(1));
    w.tick_end_portals();
    assert!(w.players.contains_key(&player), "still watching");
    w.handle(Event::Respawn { id: player });
    let Some(Event::Arrive(arrival)) = rx.recv().await else {
        panic!("no arrival");
    };
    assert!(arrival.player.alive && !arrival.player.credits);

    // The second time they go straight on.
    let mut again = *arrival.player;
    again.pos = [20.5, 61.0, 20.5];
    again.portal_cooldown = 0;
    w.players.insert(player, again);
    w.tick_end_portals();
    assert!(!w.players.contains_key(&player));
    assert!(matches!(rx.recv().await, Some(Event::Arrive(_))));
}

#[test]
fn end_ships_carry_elytra_and_cities_their_shulkers() {
    let mut w = end_in(&temp_dir());
    // Where seed 1 has a ship.
    w.chunk(-141, 247);
    let elytra = item("minecraft:elytra");
    let frames = w.hanging.values().filter(|h| match &h.what {
        hanging::What::Frame { item, .. } => item.item == elytra,
        hanging::What::Painting { .. } => false,
    });
    assert_eq!(frames.count(), 1);
    let head = BlockPos::new(-2251, 147, 3957);
    assert_eq!(name(w.block(head)), "minecraft:dragon_wall_head");
    let skull = levitas_registry::block_entity_type::SKULL;
    let shown = w.portals_shown(head.chunk());
    assert!(shown
        .iter()
        .any(|&(at, kind, _)| at == head && kind == skull));
    assert!(w.mobs.values().any(|m| m.kind == mobs::MobKind::Shulker));
    let stand = BlockPos::new(-2226, 146, 3957);
    assert_eq!(name(w.block(stand)), "minecraft:brewing_stand");
    let potions = w.block_entities[&stand].stacks();
    assert_eq!(potions.iter().filter(|s| !s.is_empty()).count(), 2);

    // Another part of it has a gateway from the terrain, which leads to the platform.
    w.chunk(-178, 240);
    let gate = BlockPos::new(-2842, 66, 3845);
    assert_eq!(name(w.block(gate)), "minecraft:end_gateway");
    let player = join(&mut w, [-2841.5, 66.0, 3845.5]);
    w.tick_gateways();
    assert_eq!(w.players[&player].pos, [100.5, 50.0, 0.5]);
}

/// As the server runs it: whole ticks, with the terrain coming from the workers.
#[tokio::test]
async fn a_first_visit_ends_beyond_a_gateway() {
    let new = NewWorld {
        kind: WorldKind::Flat,
        seed: Some(1),
    };
    let (mut w, mut generated) = World::new_in(temp_dir(), new, Dimension::End);
    let player = join(&mut w, [100.5, 49.0, 0.5]);
    w.players.get_mut(&player).unwrap().mode = GAME_MODE_CREATIVE;
    let start = std::time::Instant::now();
    let mut run = |w: &mut World, done: &dyn Fn(&World) -> bool, what: &str| {
        while !done(w) {
            assert!(start.elapsed().as_secs() < 150, "{what}");
            while let Ok(area) = generated.try_recv() {
                w.area_generated(area);
            }
            w.tick();
            if !w.generating.is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    };
    let fights = |w: &World| w.fight.as_ref().is_some_and(|f| f.dragon.is_some());
    run(&mut w, &fights, "no dragon");
    assert_eq!(w.crystals.len(), 10);
    for c in w.crystals.values() {
        let under = c.pos.map(|v| v.floor() as i32);
        let under = BlockPos::new(under[0], under[1] - 1, under[2]);
        assert_eq!(w.loaded_block(under), Some(block::BEDROCK), "{under:?}");
    }
    assert!(w.hurt_dragon(1000.0, true, Some(player)));
    run(&mut w, &|w| !gateways(w).is_empty(), "no gateway");
    // Everything is saved and let go of but what is near the player.
    let gate = gateways(&w)[0];
    let inside = super::block_index::centre(gate);
    w.teleport(player, [inside[0], f64::from(gate.y), inside[2]]);
    let away = |w: &World| {
        let at = w.players[&player].pos;
        at[0].hypot(at[2]) > 700.0
    };
    run(&mut w, &away, "it led nowhere");
    let at = w.players[&player].pos;
    let below = BlockPos::new(at[0].floor() as i32, at[1] as i32 - 1, at[2].floor() as i32);
    assert!(!is_air(w.block(below)));
    // The arena is let go once nobody is there.
    for _ in 0..400 {
        w.tick();
    }
    assert!(!w.chunks.contains_key(&(0, 0)));
}
