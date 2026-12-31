//! What an operator's commands do, and what the game does with scoreboards, teams, tags,
//! functions and game modes, seen through real ticks and the packets players get.

use levitas_protocol::Reader;

use super::command_tests::{heard_player, join, run, told, world};
use super::mobs::MobKind;
use super::*;

/// Runs lines and checks that what is said holds what is expected.
pub(super) fn script(w: &mut World, id: i32, lines: &[(&str, &str)]) {
    for (line, expected) in lines {
        let said = run(w, id, line);
        assert!(said.contains(expected), "/{line} said: {said}");
    }
}

/// The packets of one kind a player got, without length and ID; all others are dropped.
pub(super) fn packets(frames: &mut mpsc::Receiver<Frame>, kind: i32) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while let Ok(f) = frames.try_recv() {
        let mut r = Reader::new(&f);
        r.varint().unwrap();
        if r.varint().unwrap() == kind {
            out.push(f[f.len() - r.remaining()..].to_vec());
        }
    }
    out
}

pub(super) fn ticks(w: &mut World, n: usize) {
    for _ in 0..n {
        w.tick();
    }
}

fn hit(w: &mut World, by: i32, target: i32) {
    w.handle(Event::Attack { id: by, target });
}

pub(super) const A: [f64; 3] = [0.5, -60.0, 0.5];
pub(super) const B: [f64; 3] = [2.0, -60.0, 0.5];

#[test]
fn objectives_count_what_happens() {
    let mut w = world();
    let (a, b) = (join(&mut w, "Anna", A), join(&mut w, "Ben", B));
    script(
        &mut w,
        a,
        &[
            ("scoreboard objectives add hp health", "Created"),
            ("scoreboard objectives add lvl level", "Created"),
            ("scoreboard objectives add deaths deathCount", "Created"),
            ("scoreboard objectives add kills playerKillCount", "Created"),
            ("scoreboard objectives add total totalKillCount", "Created"),
            ("scoreboard objectives add tk teamkill.blue", "Created"),
            ("scoreboard objectives add kb killedByTeam.red", "Created"),
            (
                "scoreboard objectives add mined minecraft.mined:minecraft.grass_block",
                "Created",
            ),
            (
                "scoreboard objectives add jumps minecraft.custom:minecraft.jump",
                "Created",
            ),
            ("scoreboard objectives add x nonsense", "Unknown criterion"),
            ("team add r", "Created"),
            ("team add b", "Created"),
            ("team modify r color red", "red"),
            ("team modify b color blue", "blue"),
            ("team join r Anna", "Added"),
            ("team join b Ben", "Added"),
        ],
    );
    ticks(&mut w, 1);
    script(
        &mut w,
        a,
        &[
            ("scoreboard players get Ben hp", "Ben has 20"),
            ("scoreboard players set Ben hp 3", "read-only"),
            ("xp add Ben 4 levels", "Gave 4"),
            ("damage Ben 6 magic", "Applied 6"),
        ],
    );
    ticks(&mut w, 1);
    script(
        &mut w,
        a,
        &[
            ("scoreboard players get Ben hp", "Ben has 14"),
            ("scoreboard players get Ben lvl", "Ben has 4"),
            ("damage Ben 100 player_attack by Anna", "Applied"),
        ],
    );
    ticks(&mut w, 1);
    script(
        &mut w,
        a,
        &[
            ("scoreboard players get Ben deaths", "Ben has 1"),
            ("scoreboard players get Anna kills", "Anna has 1"),
            ("scoreboard players get Anna total", "Anna has 1"),
            ("scoreboard players get Anna tk", "Anna has 1"),
            ("scoreboard players get Ben kb", "Ben has 1"),
        ],
    );
    // A block broken by hand counts for the statistic.
    for status in [0, 2] {
        w.handle(Event::Dig {
            id: a,
            status,
            pos: BlockPos::new(1, -61, 1),
            sequence: 1,
        });
        ticks(&mut w, 30);
    }
    let said = run(&mut w, a, "scoreboard players get Anna mined");
    assert!(said.contains("Anna has 1"), "{said}");
    assert!(!w.players[&b].alive);
}

#[test]
fn a_shown_objective_reaches_clients_and_newcomers() {
    let mut w = world();
    let (a, mut frames) = heard_player(&mut w, "Anna", A);
    script(
        &mut w,
        a,
        &[
            ("scoreboard objectives add d dummy \"Points\"", "Created"),
            ("scoreboard players set Anna d 7", "to 7"),
        ],
    );
    ticks(&mut w, 1);
    assert_eq!(packets(&mut frames, clientbound::SET_OBJECTIVE).len(), 0);
    run(&mut w, a, "scoreboard objectives setdisplay sidebar d");
    ticks(&mut w, 1);
    let mut kinds = Vec::new();
    while let Ok(f) = frames.try_recv() {
        let mut r = Reader::new(&f);
        r.varint().unwrap();
        let id = r.varint().unwrap();
        if id == clientbound::SET_SCORE {
            assert_eq!(r.string(99).unwrap(), "Anna");
            assert_eq!(r.string(99).unwrap(), "d");
            assert_eq!(r.varint().unwrap(), 7);
        }
        kinds.push(id);
    }
    let at = |k: i32| kinds.iter().position(|x| *x == k);
    assert!(at(clientbound::SET_OBJECTIVE) < at(clientbound::SET_SCORE));
    assert!(at(clientbound::SET_DISPLAY_OBJECTIVE).is_some());
    // Someone who joins later gets it all at once.
    let (b, mut late) = heard_player(&mut w, "Ben", B);
    w.greet_with_board(b);
    let mut got = [0; 3];
    while let Ok(f) = late.try_recv() {
        let mut r = Reader::new(&f);
        r.varint().unwrap();
        match r.varint().unwrap() {
            clientbound::SET_OBJECTIVE => got[0] += 1,
            clientbound::SET_SCORE => got[1] += 1,
            clientbound::SET_DISPLAY_OBJECTIVE => got[2] += 1,
            _ => {}
        }
    }
    assert_eq!(got, [1, 1, 1]);
}

#[test]
fn triggers_are_for_everyone_who_may() {
    let mut w = world();
    let (a, b) = (join(&mut w, "Anna", A), join(&mut w, "Ben", B));
    w.players.get_mut(&b).unwrap().level = 0;
    run(&mut w, a, "scoreboard objectives add t trigger");
    let said = run(&mut w, b, "trigger t");
    assert!(said.contains("cannot trigger"), "{said}");
    assert!(run(&mut w, a, "scoreboard players enable Ben t").contains("Enabled"));
    assert!(run(&mut w, b, "trigger t set 9").contains("Triggered"));
    assert!(run(&mut w, b, "trigger t").contains("cannot trigger"));
    assert!(run(&mut w, a, "scoreboard players get Ben t").contains("Ben has 9"));
    let said = run(&mut w, b, "scoreboard players set Ben t 1");
    assert!(said.contains("Unknown or incomplete"), "{said}");
}

#[test]
fn team_mates_without_friendly_fire_do_not_hurt_each_other() {
    let mut w = world();
    let (a, b) = (join(&mut w, "Anna", A), join(&mut w, "Ben", B));
    run(&mut w, a, "team add t");
    run(&mut w, a, "team join t @a");
    ticks(&mut w, 40);
    hit(&mut w, a, b);
    let after = w.players[&b].health;
    assert!(after < 20.0, "friendly fire is on");
    run(&mut w, a, "team modify t friendlyFire false");
    ticks(&mut w, 40);
    let before = w.players[&b].health;
    hit(&mut w, a, b);
    assert!(w.players[&b].health >= before);
    run(&mut w, a, "team leave Ben");
    ticks(&mut w, 40);
    let before = w.players[&b].health;
    hit(&mut w, a, b);
    assert!(w.players[&b].health < before);
}

#[test]
fn mobs_leave_their_own_team_alone() {
    let mut w = world();
    let a = join(&mut w, "Anna", [4.5, -60.0, 0.5]);
    script(
        &mut w,
        a,
        &[
            ("difficulty normal", ""),
            ("time set midnight", "18000"),
            ("team add t", "Created"),
            ("summon husk 0.5 -60 0.5 {Tags:[\"h\"]}", "Summoned"),
            ("team join t @e[tag=h]", "Added"),
            ("team join t Anna", "Added"),
        ],
    );
    for _ in 0..200 {
        w.tick();
        let husk = w.mobs.values().find(|m| m.kind == MobKind::Husk);
        assert_eq!(husk.unwrap().hunting, None);
    }
    assert_eq!(w.players[&a].health, 20.0);
    run(&mut w, a, "team leave Anna");
    let hunted = (0..200).any(|_| {
        w.tick();
        w.mobs.values().any(|m| m.hunting == Some(a))
    });
    assert!(hunted, "once it is no friend any more");
}

#[test]
fn names_wear_their_team_and_deaths_are_told_to_whom_it_may_concern() {
    let mut w = world();
    let (a, mut heard) = heard_player(&mut w, "Anna", A);
    let (b, mut hears) = heard_player(&mut w, "Ben", B);
    for (id, name) in [(a, "Anna"), (b, "Ben")] {
        let uuid = w.players[&id].profile.uuid;
        w.tab.add(uuid, name, &[], 0);
        w.tab.set_place(uuid, id, Dimension::Overworld);
    }
    script(
        &mut w,
        a,
        &[
            ("team add t", "Created"),
            ("team modify t prefix \"[T] \"", "prefix"),
            ("team join t Anna", "Added"),
            ("say hi", "[[T] Anna] hi"),
            (
                "team modify t deathMessageVisibility hideForOtherTeams",
                "now",
            ),
        ],
    );
    ticks(&mut w, 1);
    told(&mut heard);
    told(&mut hears);
    w.handle(Event::Chat {
        id: a,
        message: "hello".to_owned(),
    });
    assert_eq!(told(&mut hears).trim(), "<[T] Anna> hello");
    run(&mut w, b, "kill Anna");
    assert!(told(&mut heard).contains("[T] Anna was killed"));
    assert!(!told(&mut hears).contains("was killed"));
}

#[test]
fn boss_bars_are_shown_changed_and_taken_away() {
    let mut w = world();
    let (a, mut frames) = heard_player(&mut w, "Anna", A);
    script(
        &mut w,
        a,
        &[
            ("bossbar add t:x {text:\"Hi\",color:red}", "[Hi]"),
            ("bossbar set t:x max 10", "10"),
            ("bossbar set t:x value 5", "5"),
            ("bossbar set t:x players @a", "1 player"),
        ],
    );
    ticks(&mut w, 1);
    let sent = packets(&mut frames, clientbound::BOSS_EVENT);
    assert_eq!(sent.len(), 1);
    let mut r = Reader::new(&sent[0]);
    r.uuid().unwrap();
    assert_eq!(r.varint().unwrap(), 0, "added");
    run(&mut w, a, "bossbar set t:x value 10");
    ticks(&mut w, 1);
    let sent = packets(&mut frames, clientbound::BOSS_EVENT);
    let mut r = Reader::new(&sent[0]);
    r.uuid().unwrap();
    assert_eq!((r.varint().unwrap(), r.f32().unwrap()), (2, 1.0));
    run(&mut w, a, "bossbar remove t:x");
    ticks(&mut w, 1);
    let sent = packets(&mut frames, clientbound::BOSS_EVENT);
    let mut r = Reader::new(&sent[0]);
    r.uuid().unwrap();
    assert_eq!(r.varint().unwrap(), 1, "removed");
}

#[test]
fn execute_goes_through_its_parts_one_by_one() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let _b = join(&mut w, "Ben", B);
    script(
        &mut w,
        a,
        &[
            ("scoreboard objectives add x dummy", "Created"),
            ("execute store result score #n x if entity @a", "count: 2"),
            ("scoreboard players get #n x", "#n has 2"),
            (
                "execute as @a at @s store success score @s x run setblock ~ ~3 ~ stone",
                "Changed",
            ),
            ("scoreboard players get Ben x", "Ben has 1"),
            (
                "execute at Ben positioned ~ ~3 ~ if block ~ ~ ~ stone run say above Ben",
                "above Ben",
            ),
            (
                "execute summon minecart at @s run data merge entity @s {Tags:[\"c\"]}",
                "Modified",
            ),
            ("ride Ben mount @e[tag=c,limit=1]", "started riding"),
            ("execute as Ben on vehicle run say brum", "brum"),
            (
                "execute as @e[tag=c] on passengers run say aboard",
                "[Ben] aboard",
            ),
            ("ride Ben dismount", "stopped riding"),
            (
                "summon pig 5 -60 5 {Passengers:[{id:\"zombie\",Tags:[\"up\"]}]}",
                "Summoned new Pig",
            ),
            (
                "execute as @e[tag=up] on vehicle run say oink",
                "[Pig] oink",
            ),
            (
                "summon area_effect_cloud 5 -60 5 {Tags:[\"cl\"],Radius:1f}",
                "Summoned",
            ),
            ("summon mannequin", "Unable to summon"),
            (
                "execute store result storage t:t a.b double 0.5 run scoreboard players get #n x",
                "has 2",
            ),
            ("data get storage t:t a.b", "1.0d"),
            (
                "execute store result block 2 -57 0 Items int 1 run seed",
                "not a block entity",
            ),
            ("execute if score #n x matches 3.. run say no", ""),
            ("execute unless score #n x matches 3.. run say yes", "yes"),
            (
                "execute if block 0 -61 0 #minecraft:mineable/shovel",
                "passed",
            ),
            ("execute if data storage t:t {a:{}}", "passed"),
            ("execute if data storage t:t zzz", "failed"),
            (
                "execute if blocks 0 -62 0 3 -62 3 0 -62 8 masked",
                "count: 16",
            ),
            ("execute rotated as Ben positioned as Ben run say p", "p"),
            ("execute facing entity Ben eyes run say f", "f"),
            ("execute align xz anchored eyes run say al", "al"),
            ("execute in the_nether run say far", "far"),
        ],
    );
}

#[test]
fn data_reaches_blocks_entities_and_storage() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    script(
        &mut w,
        a,
        &[
            (
                "setblock 5 -60 5 chest{Items:[{Slot:0b,id:\"stone\",count:3}]}",
                "Changed",
            ),
            ("data get block 5 -60 5 Items[0].count", "3"),
            (
                "data modify block 5 -60 5 Items append value {Slot:4b,id:\"dirt\",count:9}",
                "Modified",
            ),
            ("data get block 5 -60 5 Items[{Slot:4b}].count", "9"),
            ("data remove block 5 -60 5 Items[0]", "Modified"),
            (
                "execute if items block 5 -60 5 container.* dirt",
                "count: 9",
            ),
            ("execute if items block 5 -60 5 container.* stone", "failed"),
            (
                "summon pig 3 -60 3 {CustomName:{text:\"Zed\",color:red}}",
                "Summoned new Zed",
            ),
            (
                "data get entity @e[type=pig,limit=1] CustomName.color",
                "\"red\"",
            ),
            (
                "data merge entity @e[type=pig,limit=1] {Health:2f,Tags:[\"p\"]}",
                "Modified",
            ),
            ("data get entity @e[tag=p,limit=1] Health", "2.0f"),
            (
                "data merge entity Anna {Health:2f}",
                "Unable to modify player",
            ),
            ("data modify storage a:a l set value [3,1,2]", "Modified"),
            ("data modify storage a:a l[1] set value 7", "Modified"),
            ("data get storage a:a l", "[3, 7, 2]"),
            (
                "data modify storage a:a l[9] set value 7",
                "Found no elements",
            ),
            (
                "data modify storage a:a n set from entity Anna Pos[1]",
                "Modified",
            ),
            ("data get storage a:a n 10", "-600"),
            ("data get storage a:a l[", "[HERE]"),
        ],
    );
    let pig = w.mobs.values().find(|m| m.kind == MobKind::Pig).unwrap();
    assert_eq!(pig.health, 2.0);
}

#[test]
fn tags_and_selectors_find_what_they_should() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let _ = join(&mut w, "Ben", B);
    script(
        &mut w,
        a,
        &[
            ("summon armor_stand 5 -60 5", "Summoned"),
            ("summon arrow 5 -50 5", "Summoned"),
            ("summon snowball 5 -50 6", "Summoned"),
            ("summon marker 5 -50 6", "Summoned"),
            (
                "summon item 5 -50 7 {Item:{id:\"stone\",count:1}}",
                "Summoned",
            ),
            ("summon tnt 5 -50 7", "Summoned"),
            ("summon experience_orb 5 -50 9", "Summoned"),
            ("summon oak_boat 9 -60 9", "Summoned"),
            ("summon chest_minecart 9 -60 12", "Summoned"),
            ("tag @e[type=!player] add t", "Added tag 't' to 9 entities"),
            ("tag @e[tag=t,type=marker] list", "t"),
            ("execute if entity @e[tag=t]", "count: 9"),
            (
                "execute if entity @e[tag=t,limit=2,sort=nearest]",
                "count: 2",
            ),
            ("scoreboard objectives add s dummy", "Created"),
            ("scoreboard players set Ben s 5", "5"),
            ("execute if entity @a[scores={s=4..6}]", "count: 1"),
            ("execute if entity @a[nbt={foodLevel:20}]", "count: 2"),
            ("execute if entity @a[team=]", "count: 2"),
            ("execute if entity @a[gamemode=!survival]", "failed"),
            ("execute if entity @a[distance=..1]", "count: 1"),
            (
                "execute if entity @a[x=2,y=-60,z=0,dx=1,dy=1,dz=1]",
                "count: 1",
            ),
            (
                "execute if entity @a[predicate={condition:\"random_chance\",chance:1}]",
                "",
            ),
            ("kill @e[tag=t]", "Killed 9 entities"),
        ],
    );
    ticks(&mut w, 25);
    let left = run(&mut w, a, "execute if entity @e[tag=t]");
    assert!(left.contains("failed"), "{left}");
}

#[test]
fn functions_run_by_themselves_on_time_and_with_macros() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let f = w.functions.clone();
    f.define("t:hi", "say one\nsay two\nreturn 7\nsay never");
    f.define("t:up", "scoreboard players add #n x 1");
    f.define("t:mac", "$say $(word) $(n)");
    f.define("t:loop", "scoreboard players add #n x 1\nfunction t:loop");
    script(
        &mut w,
        a,
        &[
            ("scoreboard objectives add x dummy", "Created"),
            ("function t:hi", "7"),
            ("execute store result score #r x run function t:hi", ""),
            ("scoreboard players get #r x", "#r has 7"),
            ("function t:mac {word:\"yo\",n:3}", "yo 3"),
            ("function t:mac", "Missing argument"),
            ("function t:none", "Unknown function"),
            ("execute if function t:hi run say so", "so"),
            (
                "schedule function t:up 3t",
                "Scheduled function 't:up' in 3",
            ),
        ],
    );
    ticks(&mut w, 2);
    assert!(run(&mut w, a, "scoreboard players get #n x").contains("none is set"));
    ticks(&mut w, 2);
    assert!(run(&mut w, a, "scoreboard players get #n x").contains("#n has 1"));
    // One without an end stops at the limit.
    run(&mut w, a, "gamerule max_command_sequence_length 100");
    run(&mut w, a, "function t:loop");
    let said = run(&mut w, a, "scoreboard players get #n x");
    let n: i32 = said.split(' ').nth(2).unwrap().parse().unwrap();
    assert!((20..=101).contains(&n), "{said}");
}

#[test]
fn spectators_fly_through_and_touch_nothing() {
    let mut w = world();
    let (a, mut frames) = heard_player(&mut w, "Anna", A);
    let b = join(&mut w, "Ben", B);
    run(&mut w, b, "gamemode spectator Anna");
    let abilities = packets(&mut frames, clientbound::PLAYER_ABILITIES);
    assert_eq!(abilities.last().unwrap()[0] & 0b0111, 0b0111);
    // Not hurt, not hunted, picks up nothing, breaks nothing.
    script(
        &mut w,
        b,
        &[
            ("summon husk 1 -60 1 {Tags:[\"h\"]}", "Summoned"),
            ("gamemode creative Ben", ""),
            (
                "summon item 0.5 -60 0.5 {Item:{id:\"stone\",count:1},PickupDelay:0s}",
                "Summoned",
            ),
            ("damage Anna 5 magic", "invulnerable"),
        ],
    );
    for _ in 0..60 {
        w.tick();
        assert!(w.mobs.values().all(|m| m.hunting != Some(a)));
    }
    assert!(w.players[&a].inventory.slots.iter().all(Stack::is_empty));
    let ground = BlockPos::new(1, -61, 1);
    w.handle(Event::Dig {
        id: a,
        status: 0,
        pos: ground,
        sequence: 5,
    });
    assert_eq!(w.block(ground), block::GRASS_BLOCK);
    // Into the ground is fine for them.
    w.handle(Event::Move {
        id: a,
        pos: Some([0.5, -62.0, 0.5]),
        rot: None,
        on_ground: false,
    });
    assert_eq!(w.players[&a].pos[1], -62.0);
    // Ben's eyes, until she sneaks.
    w.handle(Event::Spectate {
        id: a,
        target: Some(b),
    });
    assert_eq!(w.players[&a].camera, Some(b));
    ticks(&mut w, 1);
    assert_eq!(w.players[&a].pos, w.players[&b].pos);
    w.handle(Event::Sneak {
        id: a,
        sneaking: true,
        forward: false,
        input: 0x20,
    });
    assert_eq!(w.players[&a].camera, None);
    // The void hurts even them, as /kill does.
    run(&mut w, b, "tp Anna 0 -140 0");
    let died = (0..200).any(|_| {
        w.tick();
        !w.players[&a].alive
    });
    assert!(died, "the void");
}

#[test]
fn adventurers_need_an_item_made_for_the_block() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    script(&mut w, a, &[("gamemode adventure", "Adventure")]);
    let ground = BlockPos::new(1, -61, 1);
    let dig = |w: &mut World| {
        w.players.get_mut(&a).unwrap().digging = None;
        for status in [0, 2] {
            w.handle(Event::Dig {
                id: a,
                status,
                pos: ground,
                sequence: 1,
            });
            ticks(w, 30);
        }
    };
    dig(&mut w);
    assert_eq!(w.block(ground), block::GRASS_BLOCK);
    let place = |w: &mut World| {
        w.handle(Event::UseItemOn {
            id: a,
            hand: 0,
            pos: BlockPos::new(3, -61, 3),
            face: 1,
            cursor: [0.5, 1.0, 0.5],
            sequence: 2,
        });
        w.block(BlockPos::new(3, -60, 3))
    };
    run(
        &mut w,
        a,
        "item replace entity @s weapon.mainhand with stone 5",
    );
    assert!(is_air(place(&mut w)));
    run(
        &mut w,
        a,
        "item replace entity @s weapon.mainhand with stone[can_place_on={blocks:\"grass_block\"}] 5",
    );
    assert_eq!(place(&mut w), block::STONE);
    run(
        &mut w,
        a,
        "item replace entity @s weapon.mainhand with \
         diamond_shovel[can_break={blocks:\"#minecraft:mineable/shovel\"}]",
    );
    dig(&mut w);
    assert!(is_air(w.block(ground)));
}

#[test]
fn signs_show_components_and_run_commands_when_operators_let_them() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let b = join(&mut w, "Ben", B);
    w.players.get_mut(&b).unwrap().level = 0;
    run(&mut w, a, "scoreboard objectives add x dummy");
    run(&mut w, a, "scoreboard players set Anna x 42");
    let text = "{front_text:{messages:[{score:{name:\"Anna\",objective:\"x\"}},\
                {text:\"go\",click_event:{action:\"run_command\",command:\"give @s stone 3\"}},\
                \"\",\"\"]}";
    for (allowed, count) in [("", 0), (",allow_op_features:1b", 3)] {
        run(&mut w, a, "setblock 2 -60 2 air");
        w.players.get_mut(&b).unwrap().pos = B;
        let line = format!("setblock 2 -60 2 oak_sign[rotation=0]{text}{allowed}}}");
        assert!(run(&mut w, a, &line).contains("Changed"));
        w.handle(Event::UseItemOn {
            id: b,
            hand: 0,
            pos: BlockPos::new(2, -60, 2),
            face: 3,
            cursor: [0.5, 0.5, 0.5],
            sequence: 1,
        });
        // Ben stands behind it at first: the front is what faces him.
        w.players.get_mut(&b).unwrap().pos = [2.5, -60.0, 4.5];
        w.handle(Event::UseItemOn {
            id: b,
            hand: 0,
            pos: BlockPos::new(2, -60, 2),
            face: 3,
            cursor: [0.5, 0.5, 0.5],
            sequence: 2,
        });
        let has: i32 = w.players[&b].inventory.slots.iter().map(|s| s.count).sum();
        assert_eq!(has, count);
    }
    let said = run(&mut w, a, "data get block 2 -60 2 front_text.messages[0]");
    assert!(said.contains("42"), "{said}");
}

#[test]
fn whatever_players_type_ends() {
    let mut w = world();
    let (a, frames) = heard_player(&mut w, "Anna", A);
    std::mem::forget(frames);
    let words = [
        "execute",
        "as",
        "@a",
        "@e[",
        "run",
        "if",
        "score",
        "~",
        "^",
        "data",
        "get",
        "storage",
        "a:b",
        "{",
        "}",
        "[",
        "]",
        "\"",
        "'",
        "\\",
        "-1",
        "1e999",
        "give",
        "tellraw",
        "é",
        "\u{0}",
        "function",
        "#x:y",
        "..",
        "=",
        ",",
        "limit=0",
        "9999999999999",
        "nbt={",
        "minecraft:",
        ":",
        "store",
        "result",
        "summon",
        "team",
        "bossbar",
        "help",
        "scoreboard",
        "players",
        "operation",
        "random",
        "value",
        "1..",
        "item",
        "replace",
        "loot",
        "",
    ];
    let mut rng = Rng::new(7);
    for level in [0, 4] {
        w.players.get_mut(&a).unwrap().level = level;
        for _ in 0..3000 {
            let n = 1 + rng.below(8);
            let line: Vec<&str> = (0..n)
                .map(|_| words[rng.below(words.len() as u32) as usize])
                .collect();
            let glue = if rng.below(4) == 0 { "" } else { " " };
            let line = line.join(glue);
            w.command(a, &line);
            w.suggest(a, 1, &format!("/{line}"));
        }
    }
    for long in [
        "execute as @a ".repeat(3000),
        format!("tellraw @a {}", "[".repeat(30_000)),
        format!(
            "tellraw @a {}\"a\"{}",
            "[".repeat(15_000),
            "]".repeat(15_000)
        ),
        format!("data get storage a:b {}", "a.".repeat(15_000)),
        format!("kill @e[{}]", "tag=a,".repeat(5_000)),
        format!("summon pig ~ ~ ~ {}", "{a:".repeat(10_000)),
    ] {
        w.command(a, &long);
        w.suggest(a, 2, &long);
    }
    assert_eq!(w.players.len(), 1);
}

#[test]
fn players_without_rights_reach_no_operators_commands() {
    let mut w = world();
    let (a, mut frames) = heard_player(&mut w, "Anna", A);
    w.players.get_mut(&a).unwrap().level = 0;
    for line in [
        "op Anna",
        "give diamond",
        "gm creative",
        "gamemode creative",
        "execute run op Anna",
        "execute as @a run give @s diamond",
        "function a:b",
        "stop",
        "data get entity @s",
        "scoreboard players set Anna x 1",
        "return run op Anna",
    ] {
        let said = run(&mut w, a, line);
        assert!(
            said.contains("Unknown or incomplete command"),
            "{line}: {said}"
        );
    }
    assert_eq!(
        run(&mut w, a, "msg @a hi").lines().next().unwrap(),
        "Selector not allowed"
    );
    w.handle(Event::ChangeMode { id: a, mode: 1 });
    assert_eq!(w.players[&a].mode, GAME_MODE_SURVIVAL);
    // They are not even told that there is more.
    told(&mut frames);
    w.suggest(a, 1, "/o");
    let sent = packets(&mut frames, clientbound::COMMAND_SUGGESTIONS);
    let mut r = Reader::new(&sent[0]);
    r.varint().unwrap();
    r.varint().unwrap();
    r.varint().unwrap();
    assert_eq!(r.varint().unwrap(), 0);
}

#[test]
fn forced_chunks_go_on_without_players() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    script(
        &mut w,
        a,
        &[
            ("forceload add 400 400", "Marked chunk"),
            ("forceload add 0 0 10000 10000", "Too many chunks"),
            ("forceload query 400 400", "is marked"),
        ],
    );
    ticks(&mut w, 8);
    assert!(w.is_loaded(BlockPos::new(400, 0, 400), BlockPos::new(400, 0, 400)));
    script(&mut w, a, &[("setblock 400 -60 400 stone", "Changed")]);
    run(&mut w, a, "forceload remove 400 400");
    assert!(run(&mut w, a, "forceload query").contains("No force loaded"));
}

#[test]
fn short_forms_of_old_still_work() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    script(
        &mut w,
        a,
        &[
            ("gm c", "Creative"),
            ("gamemode 0", "Survival"),
            ("gm sp Anna", "Spectator"),
            ("gm s", "Survival"),
            ("effect give speed", "Applied"),
            ("effect clear speed", "Removed effect"),
            ("effect clear", "no effects"),
            ("xp add 3 levels", "Gave 3"),
            ("xp query levels", "has 3"),
            ("give diamond_sword", "Gave 1"),
            ("enchant sharpness 2", "Applied"),
            ("spawnpoint", "Set spawn point"),
            ("time query daytime", "tick"),
            ("save-all", "Saving"),
            ("seed", "Seed"),
            ("tellraw Anna plain words", ""),
            ("title Anna title plain words", ""),
            ("worldborder set 100 5", "Shrinking"),
        ],
    );
}

/// The scoreboard is the server's: whoever is in the Nether sees what changes in the
/// Overworld, and the other way round.
#[tokio::test]
async fn the_scoreboard_is_the_same_in_every_dimension() {
    let mut realm = super::crossing_tests::Realm::new(super::crossing_tests::temp_dir(), 64);
    let (a, mut fa, _ra) = realm.player(Dimension::Overworld, "Anna", A);
    let (b, mut fb, _rb) = realm.player(Dimension::Nether, "Ben", B);
    for d in [Dimension::Overworld, Dimension::Nether] {
        realm.at(d).chunk(0, 0);
    }
    let over = realm.at(Dimension::Overworld);
    over.players.get_mut(&a).unwrap().level = 4;
    let nether = realm.at(Dimension::Nether);
    nether.players.get_mut(&b).unwrap().level = 4;
    realm.tick(2).await;
    let over = realm.at(Dimension::Overworld);
    script(
        over,
        a,
        &[
            ("scoreboard objectives add n dummy", "Created"),
            ("scoreboard objectives setdisplay sidebar n", "display"),
        ],
    );
    run(over, a, "scoreboard players set Ben n 4");
    realm.tick(3).await;
    assert_eq!(packets(&mut fb, clientbound::SET_SCORE).len(), 1);

    let nether = realm.at(Dimension::Nether);
    run(nether, b, "scoreboard players add Ben n 3");
    realm.tick(3).await;
    assert_eq!(packets(&mut fb, clientbound::SET_SCORE).len(), 1);
    let over = realm.at(Dimension::Overworld);
    // Ben is asked for in his own world, so the answer takes a moment.
    run(over, a, "scoreboard players get Ben n");
    realm.tick(1).await;
    let said = told(&mut fa);
    assert!(said.contains("Ben has 7"), "{said}");
}
