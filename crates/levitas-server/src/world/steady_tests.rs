//! Whether a change to how the world is worked out leaves the world as it was.
//!
//! A tick depends on nothing but the world, so the same start gives the same packets, random
//! numbers, blocks and entities each time. [`the_world_goes_on_as_it_did`] writes them down
//! tick by tick for a saved world full of life: run it before and after making something
//! quicker, and compare.

use super::command_tests::run;
use super::*;
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};

use levitas_world::hash::Quick;

/// Summoned around the first players, besides what lives in the world already.
const COMPANY: &[&str] = &[
    "zombie",
    "skeleton",
    "creeper",
    "spider",
    "enderman",
    "witch",
    "villager",
    "iron_golem",
    "wolf",
    "cat",
    "fox",
    "rabbit",
    "cow",
    "pig",
    "sheep",
    "chicken",
    "horse",
    "bee",
    "goat",
    "frog",
    "axolotl",
    "squid",
    "cod",
    "salmon",
    "dolphin",
    "turtle",
    "panda",
    "llama",
    "parrot",
    "bat",
    "slime",
    "phantom",
    "pillager",
    "vindicator",
    "ravager",
    "piglin",
    "hoglin",
    "zombified_piglin",
    "blaze",
    "ghast",
    "strider",
    "allay",
    "warden",
    "sniffer",
    "camel",
    "armadillo",
    "breeze",
    "snow_golem",
    "drowned",
    "husk",
    "stray",
    "copper_golem",
    "creaking",
    "happy_ghast",
    "wither",
];

struct Watched {
    w: World,
    players: Vec<(i32, mpsc::Receiver<Frame>)>,
    /// Of all packets so far.
    sent: Quick,
}

/// Twelve players `apart` blocks from each other, each with a world around them.
fn watched(dir: PathBuf, apart: f64) -> Watched {
    let new = NewWorld {
        kind: WorldKind::Noise,
        seed: Some(5),
    };
    let (mut w, _) = World::new(dir, new);
    // No threads besides: chunks come when they are asked for.
    w.generation = None;
    w.readers = None;
    w.rng = Rng::new(7);
    let mut players = Vec::new();
    for i in 0..12 {
        let (out, frames) = mpsc::channel(1_000_000);
        let id = next_entity_id();
        let profile = crate::connection::Profile {
            name: format!("Bot{i}"),
            uuid: id as u128,
            properties: Vec::new(),
        };
        let at = [
            f64::from(i % 4 - 2) * apart + 8.5,
            130.0,
            f64::from(i / 4 - 1) * apart + 8.5,
        ];
        let mut p = Player::new(profile, out, at);
        p.level = 4;
        p.center = (at[0] as i32 >> 4, at[2] as i32 >> 4);
        // A third fly on, the others stay where things happen.
        p.mode = if i % 3 == 0 {
            GAME_MODE_CREATIVE
        } else {
            GAME_MODE_SURVIVAL
        };
        w.players.insert(id, p);
        w.update_view(id);
        if i % 3 != 0 {
            let y = w.surface_y(at[0] as i32, at[2] as i32).expect("loaded");
            w.players.get_mut(&id).unwrap().pos[1] = f64::from(y);
        }
        players.push((id, frames));
    }
    let first = players[0].0;
    for line in [
        "time set midnight",
        "effect give @a resistance infinite 3",
        "effect give @a regeneration infinite 2",
    ] {
        run(&mut w, first, line);
    }
    // Company for two next to each other, and for one in the next row.
    for &(id, _) in &players[1..if apart > 400.0 { 6 } else { 3 }] {
        for (i, kind) in COMPANY.iter().enumerate() {
            let (dx, dz) = (i as i32 % 8 * 4 - 16, i as i32 / 8 * 4 - 16);
            run(&mut w, id, &format!("execute at @s positioned ~{dx} 200 ~{dz} positioned over motion_blocking run summon {kind} ~ ~ ~"));
        }
        for line in [
            "setblock ~10 ~5 ~ water",
            "setblock ~-10 ~5 ~ lava",
            "summon tnt ~12 ~ ~12",
            "summon item ~2 ~ ~2 {Item:{id:\"minecraft:diamond\",count:3}}",
            "setblock ~ ~6 ~6 gravel",
            "setblock ~4 ~ ~ furnace{Items:[{Slot:0b,id:\"minecraft:beef\",count:9},{Slot:1b,id:\"minecraft:coal\",count:2}]}",
            "setblock ~4 ~1 ~ hopper{Items:[{Slot:0b,id:\"minecraft:beef\",count:9}]}",
            "setblock ~6 ~ ~ spawner{SpawnData:{entity:{id:\"minecraft:zombie\"}}}",
            "summon arrow ~ ~20 ~3",
            "summon minecart ~3 ~ ~3",
            "summon experience_orb ~5 ~ ~5",
        ] {
            run(&mut w, id, line);
        }
    }
    Watched {
        w,
        players,
        sent: Quick::default(),
    }
}

impl Watched {
    fn tick(&mut self) {
        for (i, (id, _)) in self.players.iter().enumerate() {
            let Some(p) = self.w.players.get(id) else {
                continue;
            };
            let t = self.w.tick as f64;
            let to = match i % 3 {
                0 => [p.pos[0] + 0.5, p.pos[1], p.pos[2]],
                _ => [p.pos[0] + 0.05 * (t / 40.0).sin(), p.pos[1], p.pos[2]],
            };
            self.w
                .move_player(*id, Some(to), Some((t as f32, 10.0)), i % 3 != 0);
        }
        self.w.tick_redstone();
        self.w.tick();
        for (_, frames) in &mut self.players {
            while let Ok(f) = frames.try_recv() {
                f.hash(&mut self.sent);
            }
        }
    }

    /// All that is in the world, in one number each.
    fn all(&mut self) -> String {
        let hash = |t: &dyn Fn(&mut Quick)| {
            let mut h = Quick::default();
            t(&mut h);
            h.finish()
        };
        let w = &mut self.w;
        let mut chunks = w.chunks.in_order();
        chunks.sort_unstable();
        let w = &*w;
        let blocks = hash(&|h| {
            for &(x, z) in &chunks {
                let c = &w.chunks[&(x, z)];
                (x, z).hash(h);
                for s in c.sections() {
                    for i in 0..4096 {
                        s.get(i & 15, i >> 8, (i >> 4) & 15).hash(h);
                    }
                }
            }
        });
        let light = hash(&|h| {
            for at in &chunks {
                format!("{:?}", w.chunks[at].light).hash(h);
            }
        });
        let entities = hash(&|h| {
            for &(x, z) in &chunks {
                levitas_nbt::to_bytes("", &w.mob_chunk_nbt(x, z)).hash(h);
            }
        });
        let stores = hash(&|h| {
            for &at in &chunks {
                for (pos, e) in w.block_entities.in_chunk(at) {
                    levitas_nbt::to_bytes("", &e.to_nbt(pos)).hash(h);
                }
            }
        });
        let players = hash(&|h| {
            for p in w.players.values() {
                format!("{:?}", p.to_nbt()).hash(h);
            }
        });
        format!("blocks {blocks:x} light {light:x} entities {entities:x} stores {stores:x} players {players:x}")
    }
}

/// `LEVITAS_WORLD` is a copy of a world to run in, `LEVITAS_NOTES` the file to write.
/// `LEVITAS_APART` sets the players further apart than they can see, so that the world
/// falls into regions, and with `LEVITAS_ONE_BY_ONE` these do not run side by side.
/// `LEVITAS_SAVE` saves it all at the end.
#[test]
#[ignore = "for comparing by hand, with a world of its own"]
fn the_world_goes_on_as_it_did() {
    let var = |name| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let ticks: u64 = std::env::var("LEVITAS_TICKS").map_or(400, |t| t.parse().unwrap());
    let apart = std::env::var("LEVITAS_APART").map_or(320.0, |t| t.parse().unwrap());
    let mut s = watched(var("LEVITAS_WORLD").into(), apart);
    s.w.one_by_one = std::env::var_os("LEVITAS_ONE_BY_ONE").is_some();
    let mut notes = String::new();
    let started = std::time::Instant::now();
    for i in 0..ticks {
        s.tick();
        let w = &s.w;
        let (rng, sent) = (w.rng.clone(), s.sent.finish());
        let _ = write!(notes, "{i} {rng:?} sent {sent:x}");
        let _ = write!(
            notes,
            " mobs {} items {} chunks {}",
            w.mobs.len(),
            w.items.len(),
            w.chunks.len()
        );
        if (i + 1) % 100 == 0 {
            let _ = write!(notes, " {}", s.all());
        }
        notes.push('\n');
        std::fs::write(var("LEVITAS_NOTES"), &notes).unwrap();
    }
    println!("{ticks} ticks in {:.1?}", started.elapsed());
    if std::env::var_os("LEVITAS_SAVE").is_some() {
        s.w.shutdown(); // to start from where all terrain is there
    }
}
