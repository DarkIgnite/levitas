//! Commands and game modes where they are easily got wrong: a frozen game, functions of
//! every tick, data that has no end, saves of vanilla, and players only watching.

use std::time::Duration;

use super::command_tests::{join, run, world};
use super::mobs::MobKind;
use super::operator_tests::{script, ticks, A, B};
use super::*;

/// Puts a data pack into the world's folder and reads it.
fn pack(w: &mut World, files: &[(&str, &str)]) {
    let dir = w.dir.join("datapacks/one");
    let meta = ("pack.mcmeta", r#"{"pack":{"description":"Mine"}}"#);
    for (name, text) in files.iter().chain([&meta]) {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    w.functions.load(&w.dir, None);
}

#[test]
fn tick_functions_run_once_a_tick_and_rest_in_a_frozen_game() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    run(&mut w, a, "scoreboard objectives add x dummy");
    let up = "scoreboard players add #n x 1";
    pack(
        &mut w,
        &[
            ("data/t/function/up.mcfunction", up),
            (
                "data/minecraft/tags/function/tick.json",
                r#"{"values":["t:up"]}"#,
            ),
        ],
    );
    ticks(&mut w, 10);
    script(
        &mut w,
        a,
        &[
            ("scoreboard players get #n x", "#n has 10 "),
            ("tick freeze", "frozen"),
        ],
    );
    for _ in 0..10 {
        w.paced_tick();
    }
    script(
        &mut w,
        a,
        &[
            ("scoreboard players get #n x", "#n has 10 "),
            ("tick unfreeze", "running"),
        ],
    );
    w.paced_tick();
    script(&mut w, a, &[("scoreboard players get #n x", "#n has 11 ")]);
}

#[test]
fn players_go_on_in_a_frozen_game() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    script(
        &mut w,
        a,
        &[
            ("gamemode survival", ""),
            ("effect give @s speed 2", "Applied"),
            ("tick freeze", "frozen"),
        ],
    );
    let (ground, before) = (BlockPos::new(1, -61, 1), w.tick);
    let dig = |w: &mut World, status| {
        w.handle(Event::Dig {
            id: a,
            status,
            pos: ground,
            sequence: 1,
        });
    };
    dig(&mut w, 0);
    for _ in 0..30 {
        w.paced_tick();
    }
    dig(&mut w, 2);
    assert_eq!(w.block(ground), block::AIR, "mined in time");
    assert!(!w.players[&a].effects.is_empty());
    for _ in 0..20 {
        w.paced_tick();
    }
    assert!(w.players[&a].effects.is_empty(), "the effect ran out");
    // The void takes its time.
    let p = w.players.get_mut(&a).unwrap();
    p.pos = [0.5, -200.0, 0.5];
    p.health = 20.0;
    for _ in 0..20 {
        w.paced_tick();
    }
    let health = w.players[&a].health;
    assert!((8.0..20.0).contains(&health), "{health}");
    assert_eq!(w.tick, before, "the rest stood still");
}

#[test]
fn a_frozen_world_is_saved_all_the_same() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    script(
        &mut w,
        a,
        &[
            ("scoreboard objectives add kept dummy", "Created"),
            ("tick freeze", "frozen"),
        ],
    );
    let file = w.dir.join("data/minecraft/scoreboard.dat");
    let _ = std::fs::remove_file(&file);
    for _ in 0..=AUTOSAVE_TICKS {
        w.paced_tick();
    }
    assert!(file.exists());
}

#[test]
fn nobody_is_idle_for_what_they_did_before_the_timeout_was_set() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let long_ago = std::time::Instant::now().checked_sub(Duration::from_secs(300));
    let Some(long_ago) = long_ago else {
        return; // this computer has just started
    };
    w.players.get_mut(&a).unwrap().active = long_ago;
    w.pace.set_idle_minutes(0);
    let moves = Event::Move {
        id: a,
        pos: Some([1.0, -60.0, 0.5]),
        rot: None,
        on_ground: true,
    };
    w.is_active(&moves);
    w.pace.set_idle_minutes(1);
    ticks(&mut w, 20);
    assert!(!w.players[&a].kicked, "just moved");
    w.players.get_mut(&a).unwrap().active = long_ago;
    ticks(&mut w, 20);
    assert!(w.players[&a].kicked, "idle now");
}

#[test]
fn data_put_into_itself_comes_to_an_end() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    run(&mut w, a, "data modify storage t:deep a set value 1");
    let mut said = String::new();
    for _ in 0..600 {
        said = run(
            &mut w,
            a,
            "data modify storage t:deep a set from storage t:deep",
        );
    }
    assert!(said.contains("too deeply nested"), "{said}");
    // It can still be read when the server starts again.
    let dir = w.dir.clone();
    w.board.save(&dir);
    let again = scoreboard::Shared::default();
    again.load(&dir);
    assert!(again.lock().storage.contains_key("t:deep"));

    // Twice as much each time, which would soon be more than any computer has.
    run(&mut w, a, "data modify storage t:big l set value [1]");
    let double = "data modify storage t:big l append from storage t:big l[]";
    for _ in 0..30 {
        said = run(&mut w, a, double);
        if said.contains("too deeply nested") {
            break;
        }
    }
    assert!(said.contains("too deeply nested"), "{said}");
}

#[test]
fn storage_that_could_not_be_saved_is_saved_later() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    run(&mut w, a, "data modify storage t:s v set value 5");
    run(&mut w, a, "random value 1..5 t:seq");
    run(&mut w, a, "data modify storage ..:s v set value 5");
    let dir = w.dir.join("later");
    std::fs::create_dir_all(&dir).unwrap();
    // A file where the folder belongs.
    std::fs::write(dir.join("data"), "").unwrap();
    w.board.save(&dir);
    w.sequences.save(&dir);
    std::fs::remove_file(dir.join("data")).unwrap();
    w.board.save(&dir);
    w.sequences.save(&dir);
    let again = scoreboard::Shared::default();
    again.load(&dir);
    assert_eq!(again.lock().storage["t:s"].int("v"), Some(5));
    assert!(storage::saved_data(&dir, "random_sequences").is_some());
    assert!(!dir.join("command_storage.dat").exists(), "outside of data");
}

#[test]
fn predicates_naming_each_other_come_to_an_end() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    pack(
        &mut w,
        &[
            (
                "data/t/predicate/a.json",
                r#"{"condition":"any_of","terms":["t:b","t:b","t:b"]}"#,
            ),
            (
                "data/t/predicate/b.json",
                r#"{"condition":"any_of","terms":["t:a","t:a","t:a"]}"#,
            ),
            (
                "data/t/predicate/c.json",
                r#"[{"condition":"random_chance","chance":1},"t:d"]"#,
            ),
            (
                "data/t/predicate/d.json",
                r#"{"condition":"inverted","term":{"condition":"any_of","terms":[]}}"#,
            ),
        ],
    );
    script(
        &mut w,
        a,
        &[
            ("execute if predicate t:a run say yes", ""),
            ("execute if predicate t:a", "failed"),
            ("execute if predicate t:c", "passed"),
        ],
    );
}

#[test]
fn modifiers_of_effects_are_not_kept_from_vanilla_saves() {
    let nbt = crate::snbt::parse(
        "{attributes:[{id:\"minecraft:movement_speed\",base:0.1d,modifiers:[\
         {id:\"minecraft:effect.speed\",amount:0.4d,operation:\"add_multiplied_total\"},\
         {id:\"my:own\",amount:0.5d,operation:\"add_multiplied_total\"}]},\
         {id:\"minecraft:armor\",base:0d,modifiers:[\
         {id:\"minecraft:covered\",amount:20d,operation:\"add_value\"}]}]}",
    )
    .unwrap();
    let speed = levitas_registry::attribute::MOVEMENT_SPEED;
    let armor = levitas_registry::attribute::ARMOR;
    let read = command_attributes::Tuned::read(nbt.as_compound().unwrap(), |id| {
        if id == speed {
            0.1
        } else {
            0.0
        }
    });
    let v = read.apply(speed, 0.1, 0.1);
    assert!((v - 0.15).abs() < 1e-9, "{v}");
    assert_eq!(read.apply(armor, 0.0, 0.0), 0.0);
}

#[test]
fn spectators_are_not_in_the_way() {
    let mut w = world();
    let (a, b) = (
        join(&mut w, "Anna", A),
        join(&mut w, "Ben", [8.5, -60.0, 8.5]),
    );
    script(
        &mut w,
        b,
        &[
            ("gamemode survival Anna", ""),
            ("gamemode spectator Anna", ""),
            ("summon arrow 0.5 -57 0.5 {Motion:[0d,-1d,0d]}", "Summoned"),
            (
                "summon area_effect_cloud 0.5 -60 0.5 {Radius:3f,Duration:100,WaitTime:0,\
                 potion_contents:{potion:\"minecraft:long_swiftness\"}}",
                "Summoned",
            ),
        ],
    );
    ticks(&mut w, 30);
    assert_eq!(w.players[&a].health, 20.0);
    assert!(w.players[&a].effects.is_empty());
    let arrow = w.arrows.values().next().expect("it flew through her");
    assert!(arrow.pos[1] < -59.5, "{:?}", arrow.pos);
}

#[test]
fn chests_nobody_opened_yet_have_slots() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let pos = BlockPos::new(3, -60, 3);
    w.set_block(
        pos,
        levitas_registry::BlockInfo::by_name("minecraft:chest")
            .unwrap()
            .default_state,
    );
    w.block_entities.remove(&pos);
    script(
        &mut w,
        a,
        &[
            ("execute if items block 3 -60 3 container.* stone", "failed"),
            (
                "item replace block 3 -60 3 container.4 with stone 7",
                "Replaced",
            ),
            ("execute if items block 3 -60 3 container.4 stone", "7"),
            (
                "item replace block 3 -61 3 container.4 with stone 7",
                "not a container",
            ),
        ],
    );
}

#[test]
fn clearing_and_filling_a_grid_renews_what_it_makes() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let count = |w: &World| w.players[&a].inventory.slots[0].count;
    script(
        &mut w,
        a,
        &[(
            "item replace entity @s player.crafting.0 with oak_log",
            "Replaced",
        )],
    );
    assert_eq!(count(&w), 4, "planks");
    // What the grid would make is nothing she has.
    script(
        &mut w,
        a,
        &[
            ("clear @s oak_planks", "No items"),
            ("clear @s oak_log", "Removed 1 "),
        ],
    );
    assert_eq!(count(&w), 0);
}

#[test]
fn a_mob_stays_seated_and_what_it_is_when_its_data_changes() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    script(
        &mut w,
        a,
        &[
            ("summon chicken 4 -60 4 {NoAI:1b}", "Summoned"),
            ("summon zombie 4 -60 4", "Summoned"),
            (
                "ride @e[type=zombie,limit=1] mount @e[type=chicken,limit=1]",
                "started riding",
            ),
            (
                "data merge entity @e[type=chicken,limit=1] {id:\"minecraft:cow\",Tags:[\"c\"]}",
                "Modified",
            ),
            (
                "data merge entity @e[type=zombie,limit=1] {Tags:[\"z\"]}",
                "Modified",
            ),
            ("execute if entity @e[type=chicken,tag=c]", "passed"),
            (
                "execute as @e[tag=z] on vehicle if entity @s[type=chicken]",
                "passed",
            ),
            (
                "execute as @e[tag=c] on passengers if entity @s[type=zombie]",
                "passed",
            ),
            (
                "data merge entity @e[tag=c,limit=1] {Health:0f}",
                "Modified",
            ),
            ("execute if entity @e[tag=c]", "failed"),
        ],
    );
    assert_eq!(
        w.mobs
            .values()
            .filter(|m| m.kind == MobKind::Chicken && m.alive())
            .count(),
        0
    );
}

#[test]
fn bad_faces_sprites_and_fonts_reach_no_client() {
    let mut w = world();
    let a = join(&mut w, "Anna", B);
    for bad in [
        "{sprite:\"Bad Sprite\"}",
        "{sprite:\"a\",atlas:\"No!\"}",
        "{text:\"a\",font:\"NO WAY\"}",
        "{player:{id:\"x\"}}",
        "{player:{name:\"far too long for a name\"}}",
        "{player:{properties:[{name:\"textures\"}]}}",
        "{player:\"two words\"}",
    ] {
        let tag = crate::snbt::parse(bad).unwrap();
        assert!(crate::text::Text::from_tag(&tag).is_err(), "{bad}");
        let said = run(&mut w, a, &format!("tellraw @s {bad}"));
        assert!(said.contains("[HERE]") || said.contains("nvalid"), "{said}");
    }
    for fine in [
        "{sprite:\"block/stone\"}",
        "{player:\"Notch\"}",
        "{player:{name:\"Notch\",id:[I;1,2,3,4],properties:[{name:\"textures\",value:\"e\"}]}}",
        "{text:\"a\",font:\"minecraft:alt\"}",
    ] {
        let tag = crate::snbt::parse(fine).unwrap();
        assert!(crate::text::Text::from_tag(&tag).is_ok(), "{fine}");
    }
}

#[test]
fn dead_mobs_leave_the_scoreboard() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    script(
        &mut w,
        a,
        &[
            ("scoreboard objectives add x dummy", "Created"),
            ("team add red", "Created"),
            ("summon pig 4 -60 4", "Summoned"),
            ("scoreboard players set @e[type=pig] x 3", "Set"),
            ("scoreboard players set Anna x 3", "Set"),
            ("team join red @e[type=pig]", "Added"),
        ],
    );
    assert_eq!(w.board.lock().holders().len(), 2);
    script(&mut w, a, &[("kill @e[type=pig]", "Killed")]);
    ticks(&mut w, 30);
    assert_eq!(w.board.lock().holders(), ["Anna"]);
    assert!(w.board.lock().team_of.is_empty());
}

#[test]
fn completed_advancements_run_their_function_as_the_player() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    run(&mut w, a, "scoreboard objectives add x dummy");
    let up = "scoreboard players add @s x 1\nsay loud";
    pack(&mut w, &[("data/t/function/up.mcfunction", up)]);
    // A plain player: functions may do more than who sets them off.
    w.players.get_mut(&a).unwrap().level = 0;
    w.run_reward(a, "t:up");
    w.run_reward(a, "t:none");
    ticks(&mut w, 2);
    assert_eq!(w.board.lock().score("Anna", "x").unwrap().value, 1);
}

#[test]
fn items_in_commands_are_checked_whole() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    script(
        &mut w,
        a,
        &[
            ("give @s stone[nope=1]", "Unknown item component"),
            ("give @s stone[max_stack_size=100]", "Malformed"),
            ("give @s stone[damage=1,damage=2]", "repeated"),
            ("give @s stone[lore=[\"a\"]", "Expected"),
            ("give @s stone[lore=[\"a\"]]x", "whitespace"),
            ("give @s stone[lore=[\"a\"]] 3", "Gave 3"),
            ("clear @s *[lore|damage=3,count~{max:2}] 0", "No items"),
            ("clear @s *[lore|damage=3,count~{min:3}] 0", "Found 3"),
            ("clear @s stone[!lore]", "No items"),
        ],
    );
}

#[test]
fn predicates_of_packs_name_each_other_and_end() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let twice = r#"{"condition":"any_of","terms":["t:loop","t:loop"]}"#;
    pack(
        &mut w,
        &[
            (
                "data/t/predicate/red.json",
                r#"[{"condition":"entity_properties","entity":"this","predicate":{"team":"red"}},
                   {"condition":"entity_scores","entity":"this","scores":{"x":{"min":2}}}]"#,
            ),
            (
                "data/t/predicate/not_red.json",
                r#"{"condition":"inverted","term":"t:red"}"#,
            ),
            ("data/t/predicate/loop.json", twice),
        ],
    );
    script(
        &mut w,
        a,
        &[
            ("scoreboard objectives add x dummy", "Created"),
            ("team add red", "Created"),
            ("team join red", "Added"),
            ("scoreboard players set @s x 1", "Set"),
            ("execute if predicate t:red", "failed"),
            ("execute if predicate t:not_red", "passed"),
            ("scoreboard players set @s x 2", "Set"),
            ("execute if predicate t:red", "passed"),
            ("execute if predicate t:loop", "failed"),
            ("execute if predicate t:none", "failed"),
        ],
    );
}

#[test]
fn commands_and_items_change_the_same_attributes() {
    use levitas_registry::attribute::{ATTACK_DAMAGE, ENTITY_INTERACTION_RANGE};
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let sword = "stick[attribute_modifiers=[{type:attack_damage,id:\"t:i\",amount:1.0,\
                 operation:add_multiplied_total,slot:mainhand}]]";
    let give = format!("item replace entity @s weapon.mainhand with {sword}");
    script(
        &mut w,
        a,
        &[
            ("attribute @s attack_damage base set 3", "Base value"),
            (
                "attribute @s attack_damage modifier add t:c 2 add_value",
                "Added",
            ),
            (&give, "Replaced"),
        ],
    );
    ticks(&mut w, 1);
    // A base of 1 in the code is 3 now, 2 more, and all of that twice.
    assert_eq!(w.players[&a].attribute(ATTACK_DAMAGE, 1.0), 10.0);
    assert_eq!(w.players[&a].attribute(ENTITY_INTERACTION_RANGE, 3.0), 3.0);
}

#[test]
fn cooldowns_and_advancements_go_on_in_a_frozen_game() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let pearl = "stick[use_cooldown={seconds:1.0}]";
    let give = format!("item replace entity @s weapon.mainhand with {pearl}");
    script(&mut w, a, &[("tick freeze", "frozen"), (&give, "Replaced")]);
    let stack = w.players[&a].inventory.slots[w.players[&a].hand_slot(0)];
    w.start_cooldown(a, &stack);
    assert!(w.on_cooldown(a, &stack));
    script(&mut w, a, &[("give @s cobblestone", "Gave")]);
    for _ in 0..25 {
        w.paced_tick();
    }
    assert!(!w.on_cooldown(a, &stack));
    assert!(super::advancements::done(
        &w,
        a,
        "minecraft:story/mine_stone"
    ));
}

#[test]
fn loot_of_commands_asks_the_world() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let table = |tag: &str| {
        format!(
            "loot give @s loot {{pools:[{{rolls:1,entries:[{{type:item,name:diamond}}],\
             conditions:[{{condition:entity_properties,entity:this,\
             predicate:{{nbt:\"{{Tags:[{tag}]}}\"}}}}]}}]}}"
        )
    };
    script(&mut w, a, &[("tag @s add lucky", "Added")]);
    let diamonds = |w: &World| -> i32 {
        let all = w.players[&a].inventory.slots.iter();
        all.filter(|s| s.is_named("minecraft:diamond"))
            .map(|s| s.count)
            .sum()
    };
    run(&mut w, a, &table("poor"));
    assert_eq!(diamonds(&w), 0);
    let said = run(&mut w, a, &table("lucky"));
    assert_eq!(diamonds(&w), 1, "{said}");
}

#[test]
fn weakness_makes_a_blow_harmless_and_no_more() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let b = join(&mut w, "Ben", [A[0] + 1.0, A[1], A[2]]);
    script(&mut w, a, &[("effect give @s weakness 100 1", "Applied")]);
    ticks(&mut w, 30);
    let before = w.players[&b].health;
    w.attack(a, b);
    let p = &w.players[&b];
    assert_eq!((p.absorption, p.health), (0.0, before));
}

#[test]
fn items_given_past_a_full_inventory_fall_in_their_own_stacks() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    script(&mut w, a, &[("give @s dirt 2304", "Gave")]);
    let there = w.items.len();
    script(&mut w, a, &[("give @s stone[max_stack_size=1] 5", "Gave")]);
    assert_eq!(w.items.len() - there, 5);
}

#[test]
fn modifiers_and_tables_of_commands_keep_the_types_of_their_data() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let hand = "execute if items entity @s weapon.mainhand";
    let modify = "item modify entity @s weapon.mainhand";
    let give = "loot replace entity @s weapon.mainhand loot";
    script(
        &mut w,
        a,
        &[
            ("item replace entity @s weapon.mainhand with stick", ""),
            (
                &format!("{modify} {{function:set_custom_data,tag:{{type:\"wand\",a:5b,l:[1,'x'],i:[I;1,2]}}}}"),
                "",
            ),
            (&format!("{hand} *[custom_data={{type:\"wand\",a:5b,l:[1,'x'],i:[I;1,2]}}]"), "passed"),
            (&format!("{hand} *[custom_data~{{a:5}}]"), "failed"),
            (
                &format!("{give} {{pools:[{{rolls:1,entries:[{{type:item,name:stone,functions:[{{function:set_components,components:{{custom_data:{{b:2s}}}}}}]}}]}}]}}"),
                "",
            ),
            (&format!("{hand} stone[custom_data={{b:2s}}]"), "passed"),
            (
                &format!("{modify} {{function:filtered,item_filter:{{predicates:{{custom_data:{{b:2s}}}}}},on_pass:{{function:set_count,count:7}}}}"),
                "",
            ),
            (&format!("{hand} stone[count=7]"), "passed"),
            // The least is above the most.
            (&format!("{modify} {{function:limit_count,limit:{{min:5,max:2}}}}"), ""),
            (&format!("{hand} stone[count=2]"), "passed"),
        ],
    );
}

#[test]
fn tables_without_end_come_to_one() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let begun = std::time::Instant::now();
    let many = "rolls:2000000000,entries:[{type:item,name:stone}]";
    let twice = format!(
        "{{pools:[{{rolls:2000000000,entries:[{{type:loot_table,value:{{pools:[{{{many}}}]}}}}]}}]}}"
    );
    run(
        &mut w,
        a,
        &format!("loot give @s loot {{pools:[{{{many}}}]}}"),
    );
    run(&mut w, a, &format!("loot give @s loot {twice}"));
    run(
        &mut w,
        a,
        "loot give @s loot {pools:[{rolls:1,entries:[{type:item,name:stone,functions:[{function:set_count,count:{type:binomial,n:2000000000,p:0.5}}]}]}]}",
    );
    assert!(begun.elapsed() < Duration::from_secs(20));
    pack(
        &mut w,
        &[(
            "data/t/loot_table/me.json",
            r#"{"pools":[{"rolls":1,"entries":[{"type":"loot_table","value":"t:me"}]}]}"#,
        )],
    );
    run(&mut w, a, "loot give @s loot t:me");
}

#[test]
fn nobody_knows_the_light_where_nothing_is_loaded() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let dark = "predicate:{light:{light:{max:15}}}";
    script(
        &mut w,
        a,
        &[
            (
                &format!("execute if predicate {{condition:location_check,{dark}}}"),
                "passed",
            ),
            (
                &format!("execute if predicate {{condition:location_check,offsetX:100000,{dark}}}"),
                "failed",
            ),
            (
                "execute if predicate {condition:entity_properties,entity:this,predicate:{player:{gamemode:[survival]},type_specific:{}}}",
                "passed",
            ),
        ],
    );
}

#[test]
fn looking_into_a_chest_as_a_spectator_does_not_open_it() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let pos = BlockPos::new(1, -60, 0);
    script(
        &mut w,
        a,
        &[("setblock 1 -60 0 chest", ""), ("gamemode spectator", "")],
    );
    let mut chest = crate::world::containers::BlockEntity::for_block(w.block(pos)).unwrap();
    if let BlockEntity::Chest(c) = &mut chest {
        c.unopened = Some("minecraft:chests/simple_dungeon".into());
    }
    w.block_entities.insert(pos, chest);
    for (mode, left) in [("spectator", true), ("survival", false)] {
        run(&mut w, a, &format!("gamemode {mode}"));
        w.players.get_mut(&a).unwrap().open = None;
        w.use_item_on(a, 0, pos, 1, [0.5; 3], 1);
        assert!(w.players[&a].open.is_some(), "{mode}");
        let Some(BlockEntity::Chest(c)) = w.block_entities.get(&pos) else {
            panic!("a chest");
        };
        assert_eq!(c.unopened.is_some(), left, "{mode}");
    }
}

#[test]
fn the_armour_score_counts_what_the_items_have_of_their_own() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let wear = "item replace entity @s armor.chest with diamond_chestplate";
    run(&mut w, a, wear);
    ticks(&mut w, 2);
    assert_eq!(survival::armor_points(&w.players[&a]), 8.0);
    run(&mut w, a, &format!("{wear}[attribute_modifiers=[]]"));
    ticks(&mut w, 2);
    assert_eq!(survival::armor_points(&w.players[&a]), 0.0);
}

#[test]
fn time_goes_on_for_who_floats_in_a_frozen_game() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let every = "execute if predicate {condition:entity_properties,entity:this,predicate:{periodic_tick:2}}";
    w.still += 1;
    let one = run(&mut w, a, every);
    w.still += 1;
    let other = run(&mut w, a, every);
    assert_ne!(one, other);
    run(&mut w, a, "effect give @s levitation 100");
    w.tick_ways();
    let (_, since) = w.players[&a].ways.levitating.unwrap();
    assert_eq!(since, w.now());
}

#[test]
fn air_empties_a_slot() {
    let mut w = world();
    let a = join(&mut w, "Anna", A);
    let hand = "item replace entity @s weapon.mainhand with";
    script(
        &mut w,
        a,
        &[
            (&format!("{hand} stone 3"), "Replaced"),
            (&format!("{hand} air"), "Replaced"),
            ("execute if items entity @s weapon.mainhand *", "failed"),
            ("give @s air 5", "Gave"),
            ("clear @s", "No items"),
            ("give @s nothing_known", "Unknown item"),
        ],
    );
    let p = &w.players[&a];
    assert!(p.inventory.slots.iter().all(|s| s.count == 0));
    assert!(w.items.is_empty());
}
