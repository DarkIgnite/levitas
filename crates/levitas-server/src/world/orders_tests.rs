//! Tests of commands on players and entities in other dimensions.

use super::crossing_tests::Realm;
use super::mobs::{Mob, MobKind};
use super::orders::ReplyTo;
use super::*;

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "levitas-orders-{}-{}",
        std::process::id(),
        next_entity_id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

struct Stage {
    realm: Realm,
    ids: [i32; 3],
    frames: [mpsc::Receiver<Frame>; 3],
}

/// Anna in the overworld, Ben in the Nether, Cleo in the End.
async fn stage() -> Stage {
    let mut realm = Realm::new(temp_dir(), 256);
    let (anna, a, _) = realm.player(Dimension::Overworld, "Anna", [0.5, -60.0, 0.5]);
    let (ben, b, _) = realm.player(Dimension::Nether, "Ben", [8.5, 80.0, 8.5]);
    let (cleo, c, _) = realm.player(Dimension::End, "Cleo", [1.5, 60.0, 1.5]);
    for d in Dimension::ALL {
        let w = realm.at(d);
        w.chunk(0, 0);
        for p in w.players.values_mut() {
            p.op = true;
        }
    }
    Stage {
        realm,
        ids: [anna, ben, cleo],
        frames: [a, b, c],
    }
}

impl Stage {
    /// Everything player `n` was told in chat since the last time.
    fn heard(&mut self, n: usize) -> String {
        let mut out = String::new();
        while let Ok(f) = self.frames[n].try_recv() {
            out.push_str(&String::from_utf8_lossy(&f));
            out.push('\n');
        }
        out
    }

    /// Anna runs a command. Returns what she hears.
    async fn run(&mut self, line: &str) -> String {
        self.heard(0);
        let anna = self.ids[0];
        self.realm.at(Dimension::Overworld).command(anna, line);
        self.realm.deliver().await;
        self.heard(0)
    }

    fn player(&mut self, d: Dimension, n: usize) -> &mut Player {
        let id = self.ids[n];
        self.realm.at(d).players.get_mut(&id).unwrap()
    }
}

const NETHER: Dimension = Dimension::Nether;
const END: Dimension = Dimension::End;

#[tokio::test]
async fn commands_reach_players_everywhere_and_answer_once() {
    let mut s = stage().await;
    let count = |p: &Player| -> i32 { p.inventory.slots.iter().map(|s| s.count).sum() };
    let said = s.run("give @a minecraft:diamond 3").await;
    assert_eq!(said.matches("Gave 3").count(), 1, "{said}");
    assert!(said.contains("to 3 players"), "{said}");
    assert_eq!(count(s.player(NETHER, 1)), 3);
    assert_eq!(count(s.player(END, 2)), 3);
    assert!(s.run("clear Ben diamond 2").await.contains("Removed 2"));
    assert_eq!(count(s.player(NETHER, 1)), 1);

    assert!(s.run("gamemode creative Ben").await.contains("Set Ben's"));
    assert_eq!(s.player(NETHER, 1).mode, GAME_MODE_CREATIVE);
    assert!(s.run("gamemode survival Ben").await.contains("Survival"));
    assert!(s.run("xp add Ben 5 levels").await.contains("Gave 5"));
    assert_eq!(s.player(NETHER, 1).xp_level, 5);
    assert!(s.run("xp query Ben levels").await.contains("Ben has 5"));
    // The level is known everywhere.
    assert!(s.run("xp add @a[level=5..] 1 levels").await.contains("Ben"));
    assert!(s.run("effect give Cleo speed 10").await.contains("Cleo"));
    assert_eq!(s.player(END, 2).effects.len(), 1);
    assert!(s.run("effect clear Cleo").await.contains("Removed"));
    assert!(s.run("effect clear Cleo").await.contains("no effects"));

    s.heard(1);
    assert!(s.run("msg Ben hi there").await.contains("to Ben: hi there"));
    assert!(s.heard(1).contains("Anna whispers to you: hi there"));
    assert!(s.run("title @a title Hello").await.contains("3 players"));
    assert!(s.heard(2).contains("Hello"));
    assert!(s.run("list").await.contains("Anna, Ben, Cleo"));
    let said = s.run("playsound entity.cow.ambient master Ben").await;
    assert!(said.contains("Played sound"), "{said}");
    assert!(s.run("give Nobody diamond").await.contains("No player"));

    assert!(s.run("kill Cleo").await.contains("Killed Cleo"));
    assert!(!s.player(END, 2).alive);
    // Only those asked for: nobody else is dead.
    assert!(s.player(NETHER, 1).alive);
}

#[tokio::test]
async fn teleporting_joins_players_of_any_two_dimensions() {
    let mut s = stage().await;
    // Oneself to someone else.
    assert!(s.run("tp Ben").await.contains("Teleported Anna"));
    assert_eq!(s.player(NETHER, 0).pos, [8.5, 80.0, 8.5]);
    // Someone in the End to someone in the Nether, from the overworld's console.
    let w = s.realm.at(Dimension::Overworld);
    w.console("tp Cleo Ben");
    s.realm.deliver().await;
    assert_eq!(s.player(NETHER, 2).pos, [8.5, 80.0, 8.5]);
    // All of them to a place in the End.
    let anna = s.ids[0];
    s.realm
        .at(NETHER)
        .command(anna, "execute in the_end run tp @a 4 70 4 90 0");
    s.realm.deliver().await;
    for n in 0..3 {
        assert_eq!(s.player(END, n).pos, [4.5, 70.0, 4.5]);
        assert_eq!(s.player(END, n).yaw, 90.0);
    }
    assert!(s.heard(0).contains("Teleported 3 entities"));
    // Mobs go too, with who they are.
    let w = s.realm.at(Dimension::Overworld);
    let mut cow = Mob::new(MobKind::Cow, [2.5, -60.0, 2.5], &mut w.rng);
    cow.health = 3.0;
    w.mobs.insert(next_entity_id(), cow);
    w.console("tp @e[type=cow] Cleo");
    s.realm.deliver().await;
    let end = s.realm.at(END);
    let cow = end.mobs.values().find(|m| m.kind == MobKind::Cow).unwrap();
    assert_eq!((cow.pos, cow.health), ([4.5, 70.0, 4.5], 3.0));
}

#[tokio::test]
async fn execute_changes_who_and_where() {
    let mut s = stage().await;
    // Coordinates shrink on the way into the Nether.
    s.player(Dimension::Overworld, 0).pos = [80.0, -60.0, 16.0];
    s.run("execute in the_nether run tp ~ ~140 ~").await;
    assert_eq!(s.player(NETHER, 0).pos, [10.0, 80.0, 2.0]);
    // As and at everyone: a stone under each, wherever they are.
    let anna = s.ids[0];
    let w = s.realm.at(NETHER);
    w.command(anna, "execute at @a run setblock ~ ~-1 ~ gold_block");
    s.realm.deliver().await;
    let gold = BlockInfo::by_name("minecraft:gold_block")
        .unwrap()
        .default_state;
    assert_eq!(s.realm.at(NETHER).block(BlockPos::new(8, 79, 8)), gold);
    assert_eq!(s.realm.at(END).block(BlockPos::new(1, 59, 1)), gold);
    assert_eq!(s.heard(0).matches("Changed the block").count(), 3);
    s.heard(2);
    let w = s.realm.at(NETHER);
    w.command(anna, "execute as Cleo run me waves");
    w.command(anna, "execute if entity Cleo run say yes");
    w.command(anna, "execute unless entity Cleo run say no");
    w.command(anna, "execute if block 8 79 8 gold_block run say gold");
    s.realm.deliver().await;
    let heard = s.heard(2);
    assert!(heard.contains("* Cleo waves") && heard.contains("yes"));
    assert!(heard.contains("gold") && !heard.contains("] no"));
}

#[tokio::test]
async fn selectors_pick_entities_by_their_arguments() {
    let mut s = stage().await;
    for d in Dimension::ALL {
        let w = s.realm.at(d);
        for x in [2.5, 6.5, 10.5] {
            let pig = Mob::new(MobKind::Pig, [x, 80.0, 2.5], &mut w.rng);
            w.mobs.insert(next_entity_id(), pig);
        }
        let zombie = Mob::new(MobKind::Zombie, [2.5, 80.0, 6.5], &mut w.rng);
        w.mobs.insert(next_entity_id(), zombie);
    }
    let alive = |w: &World| w.mobs.values().filter(|m| m.alive()).count();
    // A place means this dimension only.
    let said = s.run("kill @e[type=pig,x=2,y=80,z=2,distance=..5]").await;
    assert!(said.contains("Killed 2 entities"), "{said}");
    assert_eq!(alive(s.realm.at(Dimension::Overworld)), 2);
    assert_eq!(alive(s.realm.at(NETHER)), 4);
    // Mobs go by the name on their tag, or else by what they are.
    let w = s.realm.at(NETHER);
    let mut bob = Mob::new(MobKind::Cow, [2.5, 80.0, 9.5], &mut w.rng);
    bob.name = crate::names::intern("Bob");
    w.mobs.insert(next_entity_id(), bob);
    let said = s.run("kill @e[name=Bob]").await;
    assert!(said.contains("Killed Bob"), "{said}");
    assert!(s
        .run("execute as @e[name=Pig,limit=1] run say hi")
        .await
        .contains("[Pig] hi"));
    let said = s.run("kill @e[type=#undead]").await;
    assert!(said.contains("Killed 3 entities"), "{said}");
    assert_eq!(alive(s.realm.at(NETHER)), 3);
    let said = s.run("kill @n[type=!player]").await;
    assert!(said.contains("Killed Pig"), "{said}");
    let said = s.run("kill @e[type=pig]").await;
    assert!(said.contains("Killed 6 entities"), "{said}");
    assert!(s.run("kill @e[type=pig]").await.contains("No entity"));
    assert!(s.player(END, 2).alive);
}

#[tokio::test]
async fn an_order_follows_a_player_on_the_move() {
    let mut s = stage().await;
    let (anna, ben) = (s.ids[0], s.ids[1]);
    // Ben goes to the End while the diamonds are on their way to the Nether.
    let w = s.realm.at(Dimension::Overworld);
    w.command(anna, "give Ben diamond 4");
    let w = s.realm.at(NETHER);
    assert!(w.travel(ben, END, [1.5, 60.0, 5.5]));
    s.realm.deliver().await;
    let p = s.player(END, 1);
    assert_eq!(p.inventory.slots.iter().map(|s| s.count).sum::<i32>(), 4);
    assert!(s.heard(0).contains("Gave 4"));
    // Whoever left before the answer still hears it; the console does too.
    let w = s.realm.at(Dimension::Overworld);
    w.command(anna, "give Ben diamond 4");
    assert!(w.travel(anna, NETHER, [1.5, 80.0, 5.5]));
    s.realm.deliver().await;
    assert!(s.heard(0).contains("Gave 4"));
}

#[tokio::test]
async fn players_about_to_appear_are_reached_once_they_do() {
    let mut s = stage().await;
    let [anna, ben, _] = s.ids;
    // Anna has left for the Nether, where nobody has seen her yet.
    let w = s.realm.at(Dimension::Overworld);
    assert!(w.travel(anna, NETHER, [1.5, 80.0, 5.5]));
    let nether = s.realm.at(NETHER);
    nether.command(ben, "give @a diamond 3");
    nether.command(ben, "execute at Anna run summon pig");
    nether.command(ben, "tp Ben Anna");
    assert_eq!(nether.players.len(), 1);
    s.realm.deliver().await;
    s.realm.tick(2).await;
    let nether = s.realm.at(NETHER);
    let pig = nether.mobs.values().find(|m| m.kind == MobKind::Pig);
    assert!((pig.expect("summoned").pos[2] - 5.5).abs() < 1.0);
    let near = nether.players[&ben].pos;
    assert!(
        (near[0] - 1.5).abs() < 0.1 && (near[2] - 5.5).abs() < 0.1,
        "{near:?}"
    );
    let has = |p: &Player| p.inventory.slots.iter().map(|s| s.count).sum::<i32>();
    assert_eq!(has(s.player(NETHER, 0)), 3);
    assert_eq!(has(s.player(NETHER, 1)), 3);
    assert_eq!(has(s.player(END, 2)), 3);
    let heard = s.heard(1);
    assert!(heard.contains("to 3 players"), "{heard}");
    assert!(!heard.contains("was found"), "{heard}");
}

#[tokio::test]
async fn only_operators_whisper_to_selectors() {
    let mut s = stage().await;
    s.player(Dimension::Overworld, 0).op = false;
    assert!(s.run("msg @a psst").await.contains("Selector not allowed"));
    assert!(!s.heard(1).contains("psst"));
    s.run("msg Ben psst").await;
    assert!(s.heard(1).contains("psst"));
}

#[tokio::test]
async fn time_and_rules_are_shared_by_the_dimensions() {
    let mut s = stage().await;
    s.run("time set noon").await;
    for d in Dimension::ALL {
        assert_eq!(s.realm.at(d).day_time, 6000);
    }
    let anna = s.ids[0];
    assert!(s
        .realm
        .at(Dimension::Overworld)
        .travel(anna, NETHER, [0.5, 80.0, 0.5]));
    s.realm.deliver().await;
    s.heard(0);
    let w = s.realm.at(NETHER);
    w.command(anna, "time set night");
    w.command(anna, "weather thunder");
    w.command(anna, "seed");
    s.realm.deliver().await;
    let heard = s.heard(0);
    assert!(heard.contains("has no clock") && heard.contains("weather to thunder"));
    assert!(s.realm.at(Dimension::Overworld).weather.thundering);
    let src = s.realm.at(NETHER).source_of(anna).unwrap();
    assert_eq!(
        src.reply,
        ReplyTo::Player {
            id: anna,
            name: "Anna".to_owned()
        }
    );
}

#[tokio::test]
async fn items_with_components_recipes_and_advancements_are_given() {
    let mut s = stage().await;
    let id = s.ids[0];
    let said = s
        .run("give @s diamond_sword[damage=3,custom_name=\"Old one\",!attribute_modifiers] 2")
        .await;
    assert!(said.contains("Gave 2"), "{said}");
    s.run("give Anna stick 5").await;
    let has = |s: &mut Stage, test: &str| -> i32 {
        let (test, _) = crate::item_syntax::item_predicate(test).unwrap();
        let p = &s.realm.at(Dimension::Overworld).players[&id];
        let slots = p.inventory.slots.iter();
        slots.filter(|i| test.matches(i)).map(|i| i.count).sum()
    };
    assert_eq!(
        has(&mut s, "diamond_sword[damage=3,!attribute_modifiers]"),
        2
    );
    assert_eq!(has(&mut s, "stick"), 5);
    assert!(s
        .run("give @s diamond_sword[damage=]")
        .await
        .contains("at position"));
    assert!(s
        .run("clear @s *[damage~{damage:{min:1}}] 1")
        .await
        .contains("Removed 1"));
    assert_eq!(has(&mut s, "diamond_sword"), 1);
    assert!(s.run("clear @s #swords[x").await.contains("position"));
    assert!(s.run("recipe give @s furnace").await.contains("Unlocked 1"));
    assert!(s.run("recipe give @s furnace").await.contains("No new"));
    assert!(s.run("recipe take @s *").await.contains("Took"));
    let one = "advancement grant @s only husbandry/balanced_diet apple";
    assert!(s.run(one).await.contains("criterion 'apple'"));
    let until = "advancement grant @s until story/upgrade_tools";
    assert!(s.run(until).await.contains("Granted 3"));
}
