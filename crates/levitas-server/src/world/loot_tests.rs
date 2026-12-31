//! Loot that depends on how something died or where it lies, through the calls that kill
//! and catch.

use super::doings_tests::{hold, stack, world_with_player};
use super::mobs::{Mob, MobKind};
use super::*;

fn add(w: &mut World, kind: MobKind, at: [f64; 3]) -> i32 {
    let id = next_entity_id();
    let mob = Mob::new(kind, at, &mut w.rng);
    w.mobs.insert(id, mob);
    id
}

/// Names and counts of what lies about, taken away.
fn dropped(w: &mut World) -> Vec<(&'static str, i32)> {
    let all = w.items.drain().map(|(_, i)| i.stack());
    all.map(|s| (s.info().unwrap().name, s.count)).collect()
}

const AT: [f64; 3] = [6.5, -60.0, 6.5];

#[test]
fn meat_of_burning_animals_and_of_flaming_swords_is_cooked() {
    let (mut w, id, _frames) = world_with_player();
    let mut killed = |sword: &str, burning: bool| {
        hold(
            &mut w,
            id,
            crate::item_syntax::item_stack(sword).unwrap().0.stack(1),
        );
        let cow = add(&mut w, MobKind::Cow, AT);
        if burning {
            w.mobs.get_mut(&cow).unwrap().fire_ticks = 100;
        }
        w.hit_mob(cow, 100.0, Some(id), [0.0; 2], "minecraft:player_attack");
        let drops = dropped(&mut w);
        let has = |name: &str| drops.iter().any(|d| d.0 == name);
        (has("minecraft:beef"), has("minecraft:cooked_beef"))
    };
    assert_eq!(killed("iron_sword", false), (true, false));
    assert_eq!(killed("iron_sword", true), (false, true));
    let flaming = "iron_sword[enchantments={fire_aspect:1}]";
    assert_eq!(killed(flaming, false), (false, true));
}

#[test]
fn creepers_shot_by_skeletons_leave_music_discs() {
    let (mut w, _id, _frames) = world_with_player();
    for (archer, disc) in [(MobKind::Skeleton, true), (MobKind::Pillager, false)] {
        let archer = add(&mut w, archer, [4.5, -60.0, 14.5]);
        let creeper = add(&mut w, MobKind::Creeper, [4.5, -60.0, 10.5]);
        w.mobs.get_mut(&creeper).unwrap().health = 0.5;
        w.shoot_arrow(
            archer,
            false,
            arrows::Shot {
                from: [4.5, -59.0, 13.0],
                dir: [0.0, 0.0, -1.0],
                speed: 2.0,
                base_damage: 4.0,
                ..Default::default()
            },
        );
        for _ in 0..10 {
            w.tick_arrows();
        }
        assert!(!w.mobs[&creeper].alive());
        let drops = dropped(&mut w);
        let found = drops.iter().any(|d| d.0.contains("music_disc"));
        assert_eq!(found, disc, "{drops:?}");
    }
}

#[test]
fn ghasts_leave_tears_to_their_own_fireball_and_turtles_bowls_to_lightning() {
    let (mut w, id, _frames) = world_with_player();
    let has = |w: &mut World, name: &str| dropped(w).iter().any(|d| d.0 == name);
    let ghast = add(&mut w, MobKind::Ghast, AT);
    let ball = deeds::Missile {
        id: 0,
        name: "minecraft:fireball",
        pos: AT,
        kind: "minecraft:fireball",
        owner: None,
    };
    w.with_missile(ball, |w| {
        w.hit_mob(ghast, 1000.0, Some(id), [0.0; 2], "minecraft:fireball")
    });
    assert!(has(&mut w, "minecraft:music_disc_tears"));
    let ghast = add(&mut w, MobKind::Ghast, AT);
    w.hit_mob(ghast, 1000.0, Some(id), [0.0; 2], "minecraft:player_attack");
    assert!(!has(&mut w, "minecraft:music_disc_tears"));
    let turtle = add(&mut w, MobKind::Turtle, AT);
    w.mobs.get_mut(&turtle).unwrap().health = 1.0;
    w.strike_lightning(AT);
    assert!(has(&mut w, "minecraft:bowl"));
}

#[test]
fn chicken_jockeys_leave_their_disc_and_strays_slowing_arrows() {
    let (mut w, id, _frames) = world_with_player();
    let chicken = add(&mut w, MobKind::Chicken, AT);
    let baby = add(&mut w, MobKind::Zombie, AT);
    let m = w.mobs.get_mut(&baby).unwrap();
    m.age = -24_000;
    m.vehicle = Some(chicken);
    w.hit_mob(baby, 1000.0, Some(id), [0.0; 2], "minecraft:player_attack");
    let drops = dropped(&mut w);
    let disc = "minecraft:music_disc_lava_chicken";
    assert!(drops.iter().any(|d| d.0 == disc), "{drops:?}");

    let tipped = stack("minecraft:tipped_arrow").item;
    let mut slowing = false;
    for _ in 0..60 {
        let stray = add(&mut w, MobKind::Stray, AT);
        w.hit_mob(stray, 1000.0, Some(id), [0.0; 2], "minecraft:player_attack");
        for (_, i) in w.items.drain() {
            if i.stack().item == tipped {
                assert_eq!(i.stack().potion, crate::potions::id("minecraft:slowness"));
                slowing = true;
            }
        }
    }
    assert!(slowing);
}

#[test]
fn size_colour_and_pose_tell_what_drops() {
    let (mut w, id, _frames) = world_with_player();
    let mut cream = [0, 0];
    for _ in 0..40 {
        for (i, size) in [1, 2].into_iter().enumerate() {
            let cube = add(&mut w, MobKind::MagmaCube, AT);
            w.mobs.get_mut(&cube).unwrap().slime_size = size;
            w.hit_mob(cube, 1000.0, Some(id), [0.0; 2], "minecraft:player_attack");
            let drops = dropped(&mut w);
            cream[i] += drops.iter().filter(|d| d.0.ends_with("cream")).count();
        }
    }
    assert!(cream[0] == 0 && cream[1] > 0, "{cream:?}");
    let sheep = add(&mut w, MobKind::Sheep, AT);
    w.mobs.get_mut(&sheep).unwrap().color = 14;
    w.hit_mob(sheep, 1000.0, Some(id), [0.0; 2], "minecraft:player_attack");
    let drops = dropped(&mut w);
    assert!(drops.contains(&("minecraft:red_wool", 1)), "{drops:?}");

    // A statue keeps its pose as an item, and takes it when it is placed.
    let pos = BlockPos::new(3, -60, 3);
    let statue = super::doings_tests::state("minecraft:copper_golem_statue");
    let statue = crate::blocks::with(statue, "copper_golem_pose", "star");
    w.set_block(pos, statue);
    w.pop_block(pos, statue);
    let item = w.items.values().next().unwrap().stack();
    let placed = super::doings_tests::state("minecraft:copper_golem_statue");
    assert_eq!(super::bees::placed_state(placed, &item), statue);
}

#[test]
fn a_charged_creeper_takes_one_head() {
    let (mut w, _id, _frames) = world_with_player();
    for x in 0..3 {
        add(&mut w, MobKind::Zombie, [6.5 + f64::from(x), -60.0, 6.5]);
    }
    w.head_due = true;
    w.blast([7.5, -59.0, 6.5], 6.0, "Creeper", false);
    let heads: Vec<_> = dropped(&mut w)
        .into_iter()
        .filter(|d| d.0 == "minecraft:zombie_head")
        .collect();
    assert_eq!(heads, [("minecraft:zombie_head", 1)]);
}
