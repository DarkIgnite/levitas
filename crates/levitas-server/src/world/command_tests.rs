//! Commands from the line to what comes of them, run in a flat world.

use super::*;
use crate::connection::Profile;

/// A flat world with the chunks around the origin loaded: grass at y = -61.
pub(super) fn world() -> World {
    let dir = std::env::temp_dir().join(format!(
        "levitas-cmd-{}-{}",
        std::process::id(),
        next_entity_id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let (mut w, _) = World::new(
        dir,
        NewWorld {
            kind: WorldKind::Flat,
            seed: Some(0),
        },
    );
    for x in -2..=2 {
        for z in -2..=2 {
            w.chunk(x, z);
        }
    }
    w
}

/// An operator of level 4, and what they are sent.
pub(super) fn heard_player(
    w: &mut World,
    name: &str,
    at: [f64; 3],
) -> (i32, mpsc::Receiver<Frame>) {
    let (out, frames) = mpsc::channel(100_000);
    let id = next_entity_id();
    let profile = Profile {
        name: name.to_owned(),
        uuid: id as u128,
        properties: Vec::new(),
    };
    let mut p = Player::new(profile, out, at);
    p.level = 4;
    for x in -2..=2 {
        for z in -2..=2 {
            p.loaded.insert((x, z));
        }
    }
    w.players.insert(id, p);
    (id, frames)
}

pub(super) fn join(w: &mut World, name: &str, at: [f64; 3]) -> i32 {
    let (id, frames) = heard_player(w, name, at);
    std::mem::forget(frames);
    id
}

/// Runs a command as a player and returns what was said.
pub(super) fn run(w: &mut World, id: i32, line: &str) -> String {
    let src = w.source_of(id).unwrap();
    w.run_line(&src, &[line])
}

/// The texts in chat and on the screen a player was sent since the last time.
pub(super) fn told(frames: &mut mpsc::Receiver<Frame>) -> String {
    let mut out = String::new();
    while let Ok(f) = frames.try_recv() {
        if let Some(text) = text_of(&f) {
            out.push_str(&text);
            out.push('\n');
        }
    }
    out
}

/// The text a frame puts in chat or on the screen, in English.
pub(super) fn text_of(f: &[u8]) -> Option<String> {
    let mut r = levitas_protocol::Reader::new(f);
    r.varint().unwrap(); // its length
    let id = r.varint().unwrap();
    let mut body = &f[f.len() - r.remaining()..];
    match id {
        clientbound::SYSTEM_CHAT => body = &body[..body.len() - 1],
        clientbound::SET_TITLE_TEXT
        | clientbound::SET_SUBTITLE_TEXT
        | clientbound::SET_ACTION_BAR_TEXT => {}
        _ => return None,
    }
    let tag = levitas_nbt::from_network(body).unwrap();
    Some(crate::text::Text::from_tag(&tag).unwrap().plain())
}

fn pick(w: &mut World, id: i32, word: &str) -> Vec<i32> {
    let src = w.source_of(id).unwrap();
    let selector = super::selectors::Selector::read(&mut crate::snbt::Cursor::new(word)).unwrap();
    let found = w.find(&src, &selector).unwrap();
    w.pick(&src, &selector, found)
        .iter()
        .map(|f| f.id)
        .collect()
}

#[test]
fn selectors_pick_players() {
    let mut w = world();
    let a = join(&mut w, "Alice", [0.5, -60.0, 0.5]);
    let b = join(&mut w, "Bob", [10.5, -60.0, 0.5]);
    assert_eq!(pick(&mut w, a, "@s"), [a]);
    assert_eq!(pick(&mut w, a, "bob"), [b]);
    assert_eq!(pick(&mut w, a, "@p"), [a]);
    assert_eq!(pick(&mut w, b, "@p"), [b]);
    assert_eq!(pick(&mut w, a, "@a").len(), 2);
    assert!(pick(&mut w, a, "Nobody").is_empty());
    assert!(super::selectors::Selector::read(&mut crate::snbt::Cursor::new("@x")).is_err());
}

#[test]
fn players_are_given_cleared_killed_and_moved() {
    let mut w = world();
    let a = join(&mut w, "Alice", [0.5, -60.0, 0.5]);
    let b = join(&mut w, "Bob", [10.5, -60.0, 0.5]);
    assert!(run(&mut w, a, "give Bob diamond 5").contains("Gave 5"));
    let diamond = ItemInfo::id_of("minecraft:diamond").unwrap();
    let count = |w: &World, id: i32| -> i32 {
        w.players[&id]
            .inventory
            .slots
            .iter()
            .filter(|s| s.item == diamond)
            .map(|s| s.count)
            .sum()
    };
    assert_eq!(count(&w, b), 5);
    // Without a name it is for oneself.
    assert!(run(&mut w, a, "give diamond 5").contains("to Alice"));
    assert_eq!(count(&w, a), 5);
    // Counting and clearing.
    assert!(run(&mut w, a, "clear Bob diamond 0").contains("Found 5"));
    assert_eq!(count(&w, b), 5);
    assert!(run(&mut w, a, "clear Bob diamond 2").contains("Removed 2"));
    assert_eq!(count(&w, b), 3);
    assert!(run(&mut w, a, "clear Bob").contains("Removed 3"));
    assert_eq!(count(&w, b), 0);
    assert!(run(&mut w, a, "clear Bob").contains("No items"));
    // Teleporting a player to another.
    run(&mut w, a, "tp Bob Alice");
    assert!((w.players[&b].pos[0] - 0.5).abs() < 1e-9);
    assert!(run(&mut w, a, "tp 1 2 3").contains("1.500000, 2.000000, 3.500000"));
    // Killing.
    assert!(run(&mut w, a, "kill Bob").contains("Killed Bob"));
    assert!(!w.players[&b].alive);
    assert!(run(&mut w, a, "gamemode creative Alice").contains("game mode"));
    assert_eq!(w.players[&a].mode, GAME_MODE_CREATIVE);
}

#[test]
fn blocks_are_set_and_filled() {
    let mut w = world();
    let a = join(&mut w, "Alice", [0.5, -60.0, 0.5]);
    assert!(run(&mut w, a, "setblock 3 -60 3 stone").contains("Changed"));
    assert_eq!(w.block(BlockPos::new(3, -60, 3)), block::STONE);
    assert!(run(
        &mut w,
        a,
        "setblock ~2 ~ ~ oak_stairs[facing=north,half=top]"
    )
    .contains("Changed"));
    let stairs = w.block(BlockPos::new(2, -60, 0));
    assert_eq!(crate::blocks::prop(stairs, "facing"), Some("north"));
    assert_eq!(crate::blocks::prop(stairs, "half"), Some("top"));
    assert!(run(&mut w, a, "setblock 3 -60 3 dirt keep").contains("Could not"));
    assert!(run(&mut w, a, "setblock 3 -60 3 nonsense").contains("Unknown block"));
    assert!(run(&mut w, a, "setblock 3 -60 3 oak_stairs[facing=up]").contains("does not accept"));
    // A hollow box: only its shell is made.
    assert!(run(&mut w, a, "fill 5 -60 5 9 -56 9 glass hollow").contains("Successfully filled"));
    assert_eq!(
        BlockInfo::of(w.block(BlockPos::new(5, -60, 5))).name,
        "minecraft:glass"
    );
    assert!(is_air(w.block(BlockPos::new(7, -58, 7))));
    // Too much at once.
    assert!(run(&mut w, a, "fill 0 -60 0 100 100 100 stone").contains("Too many blocks"));
    // Outside what is loaded.
    assert!(run(&mut w, a, "fill 1000 -60 1000 1001 -60 1001 stone").contains("not loaded"));
}

#[test]
fn enchanting_the_item_in_hand() {
    let mut w = world();
    let a = join(&mut w, "Alice", [0.5, -60.0, 0.5]);
    assert!(run(&mut w, a, "enchant Alice sharpness 3").contains("not holding"));
    let sword = ItemInfo::id_of("minecraft:diamond_sword").unwrap();
    let slot = HOTBAR + w.players[&a].held;
    w.players.get_mut(&a).unwrap().inventory.slots[slot] = Stack::new(sword, 1);
    assert!(run(&mut w, a, "enchant Alice sharpness 3").contains("Applied"));
    assert_eq!(
        w.players[&a].inventory.slots[slot]
            .enchants
            .level_of("minecraft:sharpness"),
        3
    );
    assert!(run(&mut w, a, "enchant sharpness 9").contains("higher than the maximum level of 5"));
    assert!(run(&mut w, a, "enchant Alice nonsense").contains("Unknown enchantment"));
    // Smite does not go with sharpness.
    assert!(run(&mut w, a, "enchant Alice smite 1").contains("cannot support"));
}

#[test]
fn talking_and_the_world_spawn() {
    let mut w = world();
    let a = join(&mut w, "Alice", [0.5, -60.0, 0.5]);
    let _b = join(&mut w, "Bob", [10.5, -60.0, 0.5]);
    assert!(run(&mut w, a, "msg Bob hello there").contains("You whisper to Bob: hello there"));
    assert!(run(&mut w, a, "msg Nobody hi").contains("No player"));
    assert_eq!(run(&mut w, a, "me waves"), "* Alice waves");
    assert!(run(&mut w, a, "seed").starts_with("Seed: ["));
    assert!(run(&mut w, a, "setworldspawn 4 -60 4").contains("4, -60, 4"));
    assert_eq!(w.spawn, [4.5, -60.0, 4.5]);
}

#[test]
fn clone_copies_moves_and_refuses_to_overlap() {
    let mut w = world();
    let id = join(&mut w, "Cloner", [0.5, -60.0, 0.5]);
    for x in 0..3 {
        w.set_block(BlockPos::new(x, -55, 0), block::STONE);
    }
    w.set_block(BlockPos::new(1, -55, 1), block::GOLD_BLOCK);
    let said = run(&mut w, id, "clone 0 -55 0 2 -55 1 5 -55 5");
    assert_eq!(said, "Successfully cloned 6 block(s)");
    assert_eq!(w.block(BlockPos::new(6, -55, 6)), block::GOLD_BLOCK);
    assert_eq!(w.block(BlockPos::new(5, -55, 5)), block::STONE);
    let overlap = run(&mut w, id, "clone 0 -55 0 2 -55 1 1 -55 0");
    assert!(overlap.contains("overlap"), "{overlap}");
    // Move leaves air behind.
    run(&mut w, id, "clone 0 -55 0 2 -55 1 0 -55 8 masked move");
    assert_eq!(w.block(BlockPos::new(1, -55, 9)), block::GOLD_BLOCK);
    assert!(is_air(w.block(BlockPos::new(1, -55, 1))));
    assert!(is_air(w.block(BlockPos::new(0, -55, 0))));
    // A chest's contents are copied, and go along when it is moved.
    let chest = BlockPos::new(3, -55, 3);
    run(&mut w, id, "setblock 3 -55 3 chest");
    let diamond = ItemInfo::id_of("minecraft:diamond").unwrap();
    w.block_entities.get_mut(&chest).unwrap().items_mut()[0] = Stack::new(diamond, 5);
    run(&mut w, id, "clone 3 -55 3 3 -55 3 3 -55 12 replace move");
    let moved = BlockPos::new(3, -55, 12);
    assert_eq!(
        w.block_entities.get_mut(&moved).unwrap().items_mut()[0].count,
        5
    );
    assert!(!w.block_entities.contains_key(&chest));
}

#[test]
fn spawnpoint_sets_a_respawn_that_needs_no_bed() {
    let mut w = world();
    let id = join(&mut w, "Homer", [0.5, -60.0, 0.5]);
    let said = run(&mut w, id, "spawnpoint Homer 10 -60 12");
    assert!(said.contains("10, -60, 12"), "{said}");
    let at = w.respawn_spot(id, true).unwrap().pos;
    assert_eq!(at, [10.5, -60.0, 12.5]);
    // It survives saving and loading.
    let nbt = w.players[&id].to_nbt();
    let mut p = Player::new(
        Profile {
            uuid: 3,
            name: "Homer".to_owned(),
            properties: Vec::new(),
        },
        tokio::sync::mpsc::channel(1).0,
        [0.0; 3],
    );
    p.load_nbt(&nbt);
    assert!(p.respawn_forced);
    assert_eq!(p.respawn, Some(BlockPos::new(10, -60, 12)));
}

// TEMPORARY
#[tokio::test]
async fn explore() {
    let Ok(path) = std::env::var("LINES") else {
        return;
    };
    let mut realm = super::crossing_tests::Realm::new(super::crossing_tests::temp_dir(), 4096);
    let (_a, mut fa, _) = realm.player(Dimension::Overworld, "Anna", [0.5, -60.0, 0.5]);
    let (_b, mut fb, _) = realm.player(Dimension::Overworld, "Ben", [3.5, -60.0, 0.5]);
    let id = _a;
    for i in [_a, _b] {
        realm
            .at(Dimension::Overworld)
            .players
            .get_mut(&i)
            .unwrap()
            .level = 4;
    }
    for line in std::fs::read_to_string(path).unwrap().lines() {
        if let Some(n) = line.strip_prefix('#') {
            realm.tick(n.trim().parse().unwrap()).await;
            println!(
                "-- {n} ticks; Anna: {:?}; Ben: {:?}",
                told(&mut fa),
                told(&mut fb)
            );
            continue;
        }
        told(&mut fa);
        told(&mut fb);
        realm.at(Dimension::Overworld).command(id, line);
        realm.deliver().await;
        println!("> {line}\n{}", told(&mut fa).trim_end());
        let b = told(&mut fb);
        if !b.is_empty() {
            println!("   Ben hears: {}", b.trim_end());
        }
    }
}
