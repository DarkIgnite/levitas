//! Every advancement with a place on the screen can be earned: each of their criteria is
//! met here by the thing it asks for, told through the functions the game tells it
//! with. No condition may be one that never passes.

use levitas_nbt::{Compound, Tag};
use levitas_registry::Effect;

use super::advancements::{displayed_criteria, met, Trigger};
use super::conditions::Subject;
use super::deeds::Missile;
use super::dimension::Dimension;
use super::mobs::Mob;
use super::*;
use crate::components::members;
use crate::connection::Profile;

/// Nothing but air, each chunk along x in a biome of its own, and one piece of every
/// structure around each of them.
struct Everywhere;

impl Terrain for Everywhere {
    fn generate(&self, x: i32, _z: i32) -> levitas_world::Chunk {
        let biomes = SyncedRegistry::get("minecraft:worldgen/biome").unwrap();
        let n = biomes.entries.len();
        let biome = x.rem_euclid(n as i32) as u16;
        levitas_world::Chunk::empty(biome, levitas_world::Kind::biomes(n))
    }

    fn spawn_point(&self) -> [i32; 3] {
        [0, 64, 0]
    }

    fn is_cheap(&self) -> bool {
        true
    }

    fn structure_pieces(&self, _: &str, _: i32, _: i32) -> Option<Vec<[[i32; 3]; 2]>> {
        Some(vec![[[-100_000; 3], [100_000; 3]]])
    }
}

const SPOT: BlockPos = BlockPos { x: 4, y: 70, z: 4 };

fn world() -> (World, i32, mpsc::Receiver<Frame>) {
    let dir = std::env::temp_dir().join(format!(
        "levitas-earning-{}-{}",
        std::process::id(),
        next_entity_id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let new = NewWorld {
        kind: WorldKind::Flat,
        seed: Some(0),
    };
    let (mut w, _) = World::new(dir, new);
    w.terrain = Arc::new(Everywhere);
    w.generation = None;
    for x in -1..=1 {
        for z in -1..=1 {
            w.chunk(x, z);
        }
    }
    let (out, frames) = mpsc::channel(1_000_000);
    let id = next_entity_id();
    let profile = Profile {
        name: "Alice".to_owned(),
        uuid: 1,
        properties: Vec::new(),
    };
    let player = Player::new(profile, out, [4.5, 70.0, 4.5]);
    w.players.insert(id, player);
    (w, id, frames)
}

fn stack(name: &str) -> Stack {
    Stack::new(ItemInfo::id_of(name).expect(name), 1)
}

/// The first of what a set (an ID, a tag or a list) names.
fn first(registry: &str, set: &Tag) -> String {
    let i = members(registry, set)[0];
    crate::components::entry_name(registry, i)
        .unwrap()
        .to_owned()
}

/// An item that an item predicate asks for.
fn item_for(test: &Tag) -> Stack {
    let c = test.as_compound().unwrap();
    let mut found = match c.get("items") {
        Some(set) => stack(&first("minecraft:item", set)),
        None if c.str("predicates").is_none() => {
            let p = c.compound("predicates").unwrap();
            if p.get("minecraft:enchantments").is_some() {
                let mut pick = stack("minecraft:diamond_pickaxe");
                let id = crate::enchanting::enchantment_id("minecraft:silk_touch").unwrap();
                pick.enchants.set(id, 1);
                pick
            } else {
                assert!(p.get("minecraft:jukebox_playable").is_some(), "{p:?}");
                stack("minecraft:music_disc_cat")
            }
        }
        None => panic!("{c:?}"),
    };
    if found.count == 0 {
        found.count = 1;
    }
    found
}

/// The entity predicate of a condition.
fn predicate(condition: &Tag) -> &Compound {
    let c = condition.as_compound().unwrap();
    assert_eq!(c.str("type"), Some("minecraft:entity_properties"), "{c:?}");
    c.compound("predicate").unwrap()
}

/// A real mob such as an entity predicate asks for, where there are mobs of its type,
/// brought into the world.
fn mob_for(w: &mut World, p: &Compound, pos: [f64; 3]) -> i32 {
    let kind = match p.get("minecraft:entity_type") {
        // The first that wears a banner: a pillager.
        Some(set)
            if p.get("minecraft:equipment")
                .is_some_and(|_| set.as_str() == Some("#minecraft:raiders")) =>
        {
            "minecraft:pillager".to_owned()
        }
        Some(set) => first("minecraft:entity_type", set),
        None => {
            let c = p.compound("minecraft:components").unwrap();
            let (name, _) = c.iter().next().unwrap();
            name.split_once('/').unwrap().0.to_owned()
        }
    };
    let mut saved = Compound::new()
        .with("id", kind.clone())
        .with("Pos", pos.map(Tag::Double).to_vec());
    for (name, value) in p
        .compound("minecraft:components")
        .into_iter()
        .flat_map(|c| c.iter())
    {
        let (_, what) = name.split_once('/').unwrap();
        saved.insert(what, value.clone());
    }
    let baby = p
        .compound("minecraft:flags")
        .is_some_and(|f| f.int("is_baby") == Some(1));
    if baby {
        saved.insert("Age", -1000);
    }
    let gear = p.compound("minecraft:equipment");
    if let Some(body) = gear.and_then(|g| g.get("body")) {
        let armor = item_for(body).to_nbt();
        saved.insert("equipment", Compound::new().with("body", armor));
    }
    let mut mob = Mob::from_nbt(&saved, &mut w.rng).unwrap_or_else(|| panic!("no mob {kind}"));
    mob.age = if baby { -1000 } else { 0 };
    // The banner of a captain.
    mob.is_patrol_leader = gear.is_some_and(|g| g.get("head").is_some());
    let id = next_entity_id();
    w.mobs.insert(id, mob);
    id
}

/// The entity a condition asks for: a real mob where Levitas has it as one.
fn entity_for(w: &mut World, condition: &Tag, pos: [f64; 3]) -> Subject {
    let p = predicate(condition).clone();
    let kind = p
        .get("minecraft:entity_type")
        .map(|t| first("minecraft:entity_type", t));
    match kind.as_deref() {
        // Not among the mobs.
        Some("minecraft:ender_dragon") => {
            Subject::of(levitas_registry::entity_type::ENDER_DRAGON, pos)
        }
        _ => {
            let id = mob_for(w, &p, pos);
            w.subject(id).unwrap()
        }
    }
}

/// A block of a state that a block predicate asks for.
fn state_for(p: &Compound) -> u16 {
    let name = first("minecraft:block", p.get("blocks").unwrap());
    let mut state = BlockInfo::by_name(&name).unwrap().default_state;
    for (prop, value) in p.compound("state").into_iter().flat_map(|c| c.iter()) {
        state = crate::blocks::with(state, prop, value.as_str().unwrap());
    }
    state
}

/// Builds what a condition on a place asks for, and returns the tool it wants used.
fn build(w: &mut World, condition: &Tag, tool: &mut Stack) {
    let c = condition.as_compound().unwrap();
    let kind = c.str("type").unwrap();
    match kind {
        "minecraft:all_of" => {
            for term in c.list("terms").unwrap() {
                build(w, term, tool);
            }
        }
        "minecraft:any_of" => build(w, &c.list("terms").unwrap()[0], tool),
        "minecraft:match_tool" => *tool = item_for(c.get("predicate").unwrap()),
        "minecraft:match_block" => {
            w.set_block(SPOT, state_for(c));
        }
        "minecraft:location_check" => {
            let by = |k: &str| c.int(k).unwrap_or(0) as i32;
            let at = BlockPos::new(
                SPOT.x + by("offsetX"),
                SPOT.y + by("offsetY"),
                SPOT.z + by("offsetZ"),
            );
            let p = c.compound("predicate").unwrap();
            for (key, value) in p.iter() {
                match key {
                    "block" => {
                        w.set_block(at, state_for(value.as_compound().unwrap()));
                    }
                    "smokey" => {
                        let fire = BlockInfo::by_name("minecraft:campfire").unwrap();
                        w.set_block(BlockPos::new(at.x, at.y - 1, at.z), fire.default_state);
                    }
                    "biomes" => {}
                    other => panic!("{other}"),
                }
            }
        }
        other => panic!("{other}"),
    }
}

/// Moves the chunk players stand in along to one of this biome.
fn go_to_biome(w: &mut World, id: i32, biome: &str) -> BlockPos {
    let biomes = SyncedRegistry::get("minecraft:worldgen/biome").unwrap();
    let x = biomes.id_of(biome).expect(biome);
    w.chunk(x, 0);
    let p = w.players.get_mut(&id).unwrap();
    p.pos = [f64::from(x * 16) + 4.5, 70.0, 4.5];
    BlockPos::new(x * 16 + 4, 70, 4)
}

fn fires(trigger: &str, w: &mut World, id: i32, c: &Compound) {
    let at = [4.5, 70.0, 6.5];
    let item = || c.get("item").map_or(stack("minecraft:stone"), item_for);
    let me = |w: &World| w.subject(id).unwrap();
    match trigger {
        "allay_drop_item_on_block" | "item_used_on_block" | "placed_block" => {
            let mut tool = stack("minecraft:stone");
            let test = c.get("location").unwrap();
            build(w, test, &mut tool);
            let mut spot = SPOT;
            if format!("{test:?}").contains("minecraft:meadow") {
                spot = go_to_biome(w, id, "minecraft:meadow");
                let jukebox = w.block(SPOT);
                w.set_block(spot, jukebox);
            }
            match trigger {
                "allay_drop_item_on_block" => w.allay_dropped(id, spot, tool),
                "placed_block" => w.placed_block(id, spot, tool),
                _ => {
                    let state = w.block(spot);
                    w.item_used_on(id, spot, state, tool);
                }
            }
        }
        "avoid_vibration" => w.vibration_avoided(id),
        "bee_nest_destroyed" => {
            let nest = BlockInfo::by_name("minecraft:bee_nest").unwrap();
            w.nest_destroyed(id, nest.default_state, item(), 3);
        }
        "bred_animals" => {
            let child = c.get("child").map(|test| entity_for(w, test, at));
            let parent = child.clone().unwrap_or_else(|| me(w));
            // Turtles and frogs lay eggs: the parents tell what they are.
            let parents = match c.get("parent") {
                Some(test) => entity_for(w, test, at),
                None => parent,
            };
            w.bred_animals(id, &[parents.clone(), parents], child.as_ref());
        }
        "brewed_potion" => w.potion_taken(id, stack("minecraft:potion")),
        "changed_dimension" => {
            let to = Dimension::ALL
                .into_iter()
                .find(|d| Some(d.name()) == c.str("to"))
                .unwrap();
            w.advance(
                id,
                Trigger::ChangedDimension {
                    from: "minecraft:overworld",
                    to: to.name(),
                },
            );
        }
        "channeled_lightning" => {
            let struck: Vec<Subject> = c
                .list("victims")
                .unwrap()
                .iter()
                .map(|v| entity_for(w, v, at))
                .collect();
            w.channeled(id, &struck);
        }
        "construct_beacon" => w.beacon_built(SPOT, 4),
        "consume_item" => w.advance(id, Trigger::ConsumeItem(item())),
        "crafter_recipe_crafted" => w.crafter_crafted(SPOT, c.str("recipes").unwrap(), &[]),
        "cured_zombie_villager" => w.advance(id, Trigger::CuredZombieVillager),
        "effects_changed" => {
            for (name, _) in c.compound("effects").into_iter().flat_map(|c| c.iter()) {
                let effect = crate::components::entry_id("minecraft:mob_effect", name).unwrap();
                w.add_effect(
                    id,
                    Effect {
                        id: effect,
                        duration: 1000,
                        amplifier: 0,
                    },
                );
            }
            let source = c.get("source").map(|s| entity_for(w, s, at));
            w.effects_changed(id, source);
        }
        "enchanted_item" => w.advance(
            id,
            Trigger::EnchantedItem {
                item: stack("minecraft:iron_sword"),
                levels: 1,
            },
        ),
        "enter_block" => {
            let name = c.str("blocks").unwrap();
            let state = BlockInfo::by_name(name).unwrap().default_state;
            w.advance(id, Trigger::EnteredBlock(state));
        }
        "entity_hurt_player" => {
            let archer = mob_for(
                w,
                &Compound::new().with("minecraft:entity_type", "minecraft:skeleton"),
                at,
            );
            let mut harm = w.harm("minecraft:arrow", Some(archer), 2.0, 0.0);
            harm.blocked = true;
            w.player_harmed(id, harm);
        }
        "entity_killed_player" => {
            let killer = mob_for(
                w,
                &Compound::new().with("minecraft:entity_type", "minecraft:zombie"),
                at,
            );
            let harm = w.harm("minecraft:mob_attack", Some(killer), 2.0, 2.0);
            w.killed_by(id, harm);
        }
        "fall_after_explosion" => {
            let missile = Missile {
                id: 0,
                name: "minecraft:wind_charge",
                pos: [4.5, 69.0, 4.5],
                kind: "minecraft:wind_charge",
                owner: None,
            };
            w.blown_up(id, [4.5, 70.0, 4.5], Some(missile), true);
            for dy in [8.0, -0.5] {
                w.players.get_mut(&id).unwrap().pos[1] += dy;
                w.way_went(id, dy, false, false);
            }
        }
        "fall_from_height" => {
            w.players.get_mut(&id).unwrap().pos[1] = -59.5;
            w.way_went(id, -380.0, true, false);
        }
        "filled_bucket" => w.advance(id, Trigger::FilledBucket(item())),
        "fishing_rod_hooked" => w.advance(id, Trigger::FishingRodHooked(item())),
        "hero_of_the_village" => w.advance(id, Trigger::HeroOfTheVillage),
        "inventory_changed" => {
            let items = c.list("items").unwrap();
            let p = w.players.get_mut(&id).unwrap();
            for (i, test) in items.iter().enumerate() {
                p.inventory.slots[HOTBAR + i] = item_for(test);
            }
            w.advance(id, Trigger::InventoryChanged);
        }
        "item_durability_changed" => {
            let strider = mob_for(
                w,
                &Compound::new().with("minecraft:entity_type", "minecraft:strider"),
                at,
            );
            w.players.get_mut(&id).unwrap().riding = Some(strider);
            w.durability_changed(id, item(), 1);
        }
        "kill_mob_near_sculk_catalyst" => {
            let catalyst = BlockInfo::by_name("minecraft:sculk_catalyst").unwrap();
            w.set_block(SPOT, catalyst.default_state);
            let kind = Compound::new().with("minecraft:entity_type", "minecraft:zombie");
            let dead = mob_for(w, &kind, at);
            let (dead, harm) = (
                w.subject(dead).unwrap(),
                w.harm("minecraft:player_attack", Some(id), 20.0, 20.0),
            );
            w.killed_entity(id, dead, harm);
        }
        "killed_by_arrow" => {
            let mut dead: Vec<Subject> = c
                .list("victims")
                .unwrap_or_default()
                .iter()
                .map(|v| entity_for(w, v, at))
                .collect();
            if dead.is_empty() {
                for kind in ["zombie", "skeleton", "creeper", "spider", "witch"] {
                    let name = format!("minecraft:{kind}");
                    let p = Compound::new().with("minecraft:entity_type", name);
                    let mob = mob_for(w, &p, at);
                    dead.push(w.subject(mob).unwrap());
                }
            }
            let bow = item_for(c.get("fired_from_weapon").unwrap());
            w.killed_by_arrow(id, &dead, bow);
        }
        "levitation" => {
            w.add_effect(
                id,
                Effect {
                    id: levitas_registry::mob_effect::LEVITATION,
                    duration: 1000,
                    amplifier: 0,
                },
            );
            w.tick_ways();
            w.players.get_mut(&id).unwrap().pos[1] += 51.0;
            w.tick_ways();
        }
        "lightning_strike" => {
            entity_for(w, c.get("bystander").unwrap(), at);
            let bolt = Subject::named("minecraft:lightning_bolt", at);
            w.lightning_faded(&bolt);
        }
        "location" => {
            let p = predicate(c.get("player").unwrap());
            if let Some(biome) = p
                .compound("minecraft:location")
                .and_then(|l| l.str("biomes"))
            {
                go_to_biome(w, id, biome);
            }
            if let Some(boots) = p
                .compound("minecraft:equipment")
                .and_then(|e| e.get("feet"))
            {
                let snow = BlockInfo::by_name("minecraft:powder_snow").unwrap();
                w.set_block(BlockPos::new(4, 69, 4), snow.default_state);
                let p = w.players.get_mut(&id).unwrap();
                p.on_ground = true;
                p.inventory.slots[8] = item_for(boots);
            }
            w.advance(id, Trigger::Location);
        }
        "nether_travel" => {
            let p = w.players.get_mut(&id).unwrap();
            let (from, to) = (Dimension::Overworld, Dimension::Nether);
            super::ways::leaves(p, from, to, [8000.0, 70.0, 0.0]);
            w.nether_travelled(id, Dimension::Nether);
        }
        "player_generates_container_loot" => w.loot_generated(id, c.str("loot_tables").unwrap()),
        "player_hurt_entity" => {
            let kind = Compound::new().with("minecraft:entity_type", "minecraft:zombie");
            let hurt = mob_for(w, &kind, at);
            let hurt = w.subject(hurt).unwrap();
            let blow = c.compound("damage").unwrap().compound("type").unwrap();
            let direct = blow.compound("direct_entity").unwrap();
            let kind = first(
                "minecraft:entity_type",
                direct.get("minecraft:entity_type").unwrap(),
            );
            if kind == "minecraft:player" {
                let p = w.players.get_mut(&id).unwrap();
                let slot = p.hand_slot(0);
                p.inventory.slots[slot] = stack("minecraft:mace");
                let harm = w.harm("minecraft:mace_smash", Some(id), 120.0, 20.0);
                w.hurt_entity(id, &hurt, &harm);
                return;
            }
            let (name, kind) = if kind == "minecraft:trident" {
                ("minecraft:trident", "minecraft:trident")
            } else {
                ("minecraft:arrow", "minecraft:arrow")
            };
            let shot = Missile {
                id: 0,
                name,
                pos: at,
                kind,
                owner: None,
            };
            w.with_missile(shot, |w| {
                let harm = w.harm("minecraft:player_attack", Some(id), 2.0, 2.0);
                w.hurt_entity(id, &hurt, &harm);
            });
        }
        "player_interacted_with_entity" => {
            let mob = entity_for(w, c.get("entity").unwrap(), at);
            w.interacted_with(id, mob, item());
        }
        "player_killed_entity" => {
            let Some(test) = c.get("entity") else {
                let mob = me(w);
                let harm = w.harm("minecraft:player_attack", Some(id), 2.0, 2.0);
                return w.killed_entity(id, mob, harm);
            };
            let far = predicate(test).get("minecraft:distance").is_some();
            let mob = entity_for(w, test, if far { [60.0, 70.0, 4.5] } else { at });
            let shot = match c.compound("killing_blow") {
                Some(blow) => match blow
                    .compound("direct_entity")
                    .and_then(|d| d.str("minecraft:entity_type"))
                {
                    Some("minecraft:breeze_wind_charge") => {
                        Some(("minecraft:breeze_wind_charge", "minecraft:wind_charge"))
                    }
                    Some("minecraft:fireball") => {
                        Some(("minecraft:fireball", "minecraft:fireball"))
                    }
                    Some(other) => panic!("{other}"),
                    None => Some(("minecraft:arrow", "minecraft:arrow")),
                },
                None => None,
            };
            let kill = |w: &mut World| {
                let harm = w.harm("minecraft:player_attack", Some(id), 2.0, 2.0);
                w.killed_entity(id, mob, harm);
            };
            match shot {
                Some((name, kind)) => {
                    let shot = Missile {
                        id: 0,
                        name,
                        pos: at,
                        kind,
                        owner: None,
                    };
                    w.with_missile(shot, kill);
                }
                None => kill(w),
            }
        }
        "player_sheared_equipment" => {
            let mob = entity_for(w, c.get("entity").unwrap(), at);
            w.sheared_off(id, mob, item());
        }
        "recipe_crafted" => {
            let recipe = c.str("recipes").unwrap().to_owned();
            let used = c
                .list("ingredients")
                .unwrap_or_default()
                .iter()
                .map(item_for)
                .collect();
            w.recipe_made(id, recipe, used);
        }
        "ride_entity_in_lava" => {
            let kind = Compound::new().with("minecraft:entity_type", "minecraft:strider");
            let strider = mob_for(w, &kind, at);
            let p = w.players.get_mut(&id).unwrap();
            p.riding = Some(strider);
            w.set_block(BlockPos::new(4, 70, 6), block::LAVA);
            w.tick_ways();
            w.players.get_mut(&id).unwrap().pos[0] += 51.0;
            w.tick_ways();
        }
        "shot_crossbow" => w.shot_crossbow(id, item()),
        "slept_in_bed" => w.advance(id, Trigger::SleptInBed),
        "slide_down_block" => {
            let honey = BlockInfo::by_name("minecraft:honey_block").unwrap();
            w.slid_down(id, honey.default_state);
        }
        "spear_mobs" => w.speared(id, 5),
        "started_riding" => {
            // Told of a player in a boat with a goat in `boats.rs`, so only the
            // conditions are looked at here.
            let goat = Subject::named("minecraft:goat", at);
            let mut boat = Subject::named("minecraft:oak_boat", at);
            boat.passengers.push(goat);
            let mut rider = me(w);
            rider.vehicle = Some(Box::new(boat));
            let test = predicate(c.get("player").unwrap()).clone();
            assert!(w.entity_passes(&Tag::Compound(test), &rider, None));
            let boat = "minecraft:husbandry/ride_a_boat_with_a_goat";
            let key = super::advancements::tree().criterion(boat, "ride_a_boat_with_a_goat");
            w.change_criterion(id, true, key.unwrap());
        }
        "summoned_entity" => {
            let set = predicate(c.get("entity").unwrap())
                .get("minecraft:entity_type")
                .unwrap()
                .clone();
            let kind = members("minecraft:entity_type", &set)[0];
            w.advance(id, Trigger::SummonedEntity(kind));
        }
        "tame_animal" => {
            let animal = match c.get("entity") {
                Some(test) => entity_for(w, test, at),
                None => me(w),
            };
            w.tamed(id, animal);
        }
        "target_hit" => {
            let shot = Missile {
                id: 0,
                name: "minecraft:arrow",
                pos: [40.5, 70.0, 4.5],
                kind: "minecraft:arrow",
                owner: None,
            };
            w.with_missile(shot, |w| w.target_hit(id, 15));
        }
        "thrown_item_picked_up_by_entity" => {
            let mob = entity_for(w, c.get("entity").unwrap(), at);
            w.throw_from_player(id, item());
            let thrown = *w.items.keys().max().unwrap();
            w.mob_takes(thrown, || mob);
        }
        "thrown_item_picked_up_by_player" => {
            let allay = entity_for(w, c.get("entity").unwrap(), at);
            w.player_takes(id, stack("minecraft:stone"), allay.id);
        }
        "used_totem" => {
            let p = w.players.get_mut(&id).unwrap();
            p.inventory.slots[OFFHAND] = item();
            assert!(w.saved_by_totem(id));
        }
        "using_item" => {
            let looks = predicate(c.get("player").unwrap())
                .compound("minecraft:type_specific/player")
                .unwrap()
                .compound("looking_at")
                .unwrap()
                .clone();
            let p = w.players.get_mut(&id).unwrap();
            (p.yaw, p.pitch) = (0.0, 0.0);
            let slot = p.hand_slot(0);
            p.inventory.slots[slot] = item();
            p.using_spyglass = Some(0);
            if looks.str("minecraft:entity_type") == Some("minecraft:ender_dragon") {
                let mut fight = super::end_fight::Fight::new(1, Vec::new());
                let dragon = super::dragon::Dragon::new([4.5, 70.0, 20.5], &mut w.rng);
                fight.dragon = Some(dragon);
                w.fight = Some(fight);
            } else {
                mob_for(w, &looks, [4.5, 71.2, 10.5]);
            }
            w.tick = 4;
            w.tick_items_in_use();
        }
        "villager_trade" => {
            w.players.get_mut(&id).unwrap().pos[1] = 319.5;
            w.villager_traded(id, 0, 0);
        }
        other => panic!("nothing fires {other}"),
    }
}

#[test]
fn every_advancement_on_the_screen_can_be_earned() {
    let mut open = Vec::new();
    let all = displayed_criteria();
    let shown: levitas_world::hash::HashSet<&str> = all.iter().map(|c| c.0).collect();
    assert_eq!(shown.len(), 126);
    let (mut w, id, mut frames) = world();
    for (advancement, name, trigger, conditions) in all {
        // Each starts from scratch: nothing that an earlier one left helps it.
        w.mobs.clear();
        w.items.clear();
        w.block_entities.clear();
        for dy in -2..=2 {
            for d in -2..=2 {
                w.set_block(BlockPos::new(SPOT.x + d, SPOT.y + dy, SPOT.z), block::AIR);
                w.set_block(BlockPos::new(SPOT.x, SPOT.y + dy, SPOT.z + d), block::AIR);
            }
        }
        w.clear_effects(id);
        let uneasy = advancement == "minecraft:nether/uneasy_alliance"
            || advancement == "minecraft:nether/ride_strider_in_overworld_lava";
        assert!(!uneasy || w.dimension == Dimension::Overworld);
        {
            let p = w.players.get_mut(&id).unwrap();
            p.pos = [4.5, 70.0, 4.5];
            p.riding = None;
            p.ways = Default::default();
            p.using_spyglass = None;
            p.inventory.slots.fill(Stack::EMPTY);
            p.advancements = Default::default();
        }
        w.sync_advancements(id, &[], true);
        let trigger = trigger.strip_prefix("minecraft:").unwrap();
        fires(trigger, &mut w, id, conditions);
        if !met(&w, id, advancement, name) {
            open.push(format!("{advancement} {name}"));
        }
        while frames.try_recv().is_ok() {}
    }
    assert!(open.is_empty(), "never met: {open:#?}");
}

#[test]
fn who_can_wait_does_not_hold_up_the_world_for_a_structure() {
    let dir = std::env::temp_dir().join(format!("levitas-finder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let new = NewWorld {
        kind: WorldKind::Noise,
        seed: Some(0),
    };
    let (mut w, _) = World::new(dir, new);
    w.terrain = Arc::new(Everywhere);
    let there = |w: &World| w.in_structure("minecraft:mansion", SPOT);
    assert!(!w.met_by_now(|| there(&w)), "it is looked for first");
    assert!(
        !w.met_by_now(|| !there(&w)),
        "nor is it known to be elsewhere"
    );
    let start = std::time::Instant::now();
    while !w.met_by_now(|| there(&w)) {
        assert!(start.elapsed().as_secs() < 30, "never found");
        std::thread::yield_now();
    }
    // Who cannot wait gets the answer at once.
    assert!(w.in_structure("minecraft:igloo", SPOT));
}
