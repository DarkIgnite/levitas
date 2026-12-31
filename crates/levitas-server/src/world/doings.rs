//! What players do with blocks, items and gentle mobs, told to their advancements, after
//! the Minecraft Wiki's "Advancement definition" page (its list of triggers). Fights are
//! in [`super::deeds`], ways travelled in [`super::ways`].

use super::advancements::Part;
use super::conditions::{block_of, Subject};
use super::*;
use crate::blocks;

/// How far from a crafter, on each axis, players learn what it crafted, and from a beacon
/// that it was built.
const CRAFTER_RANGE: f64 = 8.0;
const BEACON_RANGE: [f64; 3] = [10.0, 5.0, 10.0];

fn centre(pos: BlockPos) -> [f64; 3] {
    [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    ]
}

/// Tools that change the block they are used on: advancements ask what it was.
fn asks_before(tool: &Stack) -> bool {
    tool.is_named("minecraft:honeycomb")
        || tool.is_named("minecraft:glass_bottle")
        || tool
            .info()
            .is_some_and(|i| levitas_registry::item_has_tag(i.name, "minecraft:axes"))
}

impl World {
    /// A player used `tool` on the block at `pos`, which was `before`.
    pub(super) fn item_used_on(&mut self, id: i32, pos: BlockPos, before: u16, tool: Stack) {
        if tool.is_empty() {
            return;
        }
        let state = asks_before(&tool).then_some(before);
        self.happened(id, "minecraft:item_used_on_block", |_| {
            let at = centre(pos);
            vec![("location", Part::Place { at, state, tool })]
        });
    }

    /// A player clicked on the block at `pos` with what they hold, whatever came of it.
    pub(super) fn block_clicked(&mut self, id: i32, pos: BlockPos, held: Stack) {
        let trigger = if held.is_empty() {
            "minecraft:default_block_use"
        } else {
            "minecraft:any_block_use"
        };
        self.happened(id, trigger, |_| {
            let at = centre(pos);
            vec![(
                "location",
                Part::Place {
                    at,
                    state: None,
                    tool: held,
                },
            )]
        });
    }

    /// A player placed a block at `pos` with `tool`.
    pub(super) fn placed_block(&mut self, id: i32, pos: BlockPos, tool: Stack) {
        self.happened(id, "minecraft:placed_block", |_| {
            let at = centre(pos);
            vec![(
                "location",
                Part::Place {
                    at,
                    state: None,
                    tool,
                },
            )]
        });
    }

    /// A player broke a nest or hive with `bees` in it.
    pub(super) fn nest_destroyed(&mut self, id: i32, state: u16, tool: Stack, bees: usize) {
        self.happened(id, "minecraft:bee_nest_destroyed", |_| {
            vec![
                ("blocks", Part::Block(state)),
                ("item", Part::Item(tool)),
                ("num_bees_inside", Part::Number(bees as f64)),
            ]
        });
    }

    /// A player clings to the side of the block `state` on their way down.
    pub(super) fn slid_down(&mut self, id: i32, state: u16) {
        self.happened(id, "minecraft:slide_down_block", |_| {
            vec![
                ("blocks", Part::Block(state)),
                ("state", Part::Block(state)),
            ]
        });
    }

    /// A player took a potion out of a brewing stand.
    pub(super) fn potion_taken(&mut self, id: i32, potion: Stack) {
        self.happened(id, "minecraft:brewed_potion", |_| {
            let name = match potion
                .component("minecraft:potion_contents")
                .as_ref()
                .and_then(|t| t.as_compound())
                .and_then(|c| c.str("potion"))
            {
                Some(name) => crate::components::full_id(name),
                None => "minecraft:empty".to_owned(),
            };
            vec![("potion", Part::Name(name))]
        });
    }

    /// The crafter at `pos` crafted `recipe` from `used`: players close by learn of it.
    pub(super) fn crafter_crafted(&mut self, pos: BlockPos, recipe: &str, used: &[Stack]) {
        const TRIGGER: &str = "minecraft:crafter_recipe_crafted";
        let at = centre(pos);
        let near: Vec<i32> = self
            .players
            .iter()
            .filter(|(_, p)| (0..3).all(|i| (p.pos[i] - at[i]).abs() <= CRAFTER_RANGE + 0.5))
            .map(|(&id, _)| id)
            .collect();
        for id in near {
            self.happened(id, TRIGGER, |_| {
                vec![
                    ("recipes", Part::Name(recipe.to_owned())),
                    ("ingredients", Part::Items(used.to_vec())),
                ]
            });
        }
    }

    /// The beacon at `pos` stands on `levels` levels: players around it built it.
    pub(super) fn beacon_built(&mut self, pos: BlockPos, levels: i32) {
        let at = centre(pos);
        let near: Vec<i32> = self
            .players
            .iter()
            .filter(|(_, p)| (0..3).all(|i| (p.pos[i] - at[i]).abs() <= BEACON_RANGE[i]))
            .map(|(&id, _)| id)
            .collect();
        for id in near {
            self.happened(id, "minecraft:construct_beacon", |_| {
                vec![("level", Part::Number(f64::from(levels)))]
            });
        }
    }

    /// The effects of a player changed, through `source` if something gave them.
    pub(super) fn effects_changed(&mut self, id: i32, source: Option<Subject>) {
        self.happened(id, "minecraft:effects_changed", |_| {
            let mut parts = vec![("effects", Part::Effects)];
            parts.extend(source.map(|s| ("source", Part::Entity(s))));
            parts
        });
    }

    /// A player's `before` in a slot wore by `by`.
    pub(super) fn durability_changed(&mut self, id: i32, before: Stack, by: i32) {
        self.happened(id, "minecraft:item_durability_changed", |_| {
            let left = before
                .max_damage()
                .saturating_sub(before.damage)
                .saturating_sub(by);
            vec![
                ("item", Part::Item(before)),
                ("durability", Part::Number(f64::from(left))),
                ("delta", Part::Number(f64::from(-by))),
            ]
        });
    }

    /// Player `id`, or someone with them, got on what they ride.
    pub(super) fn boarded(&mut self, id: i32) {
        self.happened(id, "minecraft:started_riding", |_| Vec::new());
    }

    /// A player was the first to look into a container with this loot table.
    pub(super) fn loot_generated(&mut self, id: i32, table: &str) {
        self.happened(id, "minecraft:player_generates_container_loot", |_| {
            let table = crate::components::full_id(table);
            vec![("loot_tables", Part::Name(table))]
        });
    }

    /// The first player to open the container at `pos` of a structure.
    pub(super) fn container_first_opened(&mut self, id: i32, pos: BlockPos) {
        let Some(BlockEntity::Chest(c)) = self.block_entities.get_mut(&pos) else {
            return;
        };
        if let Some(table) = c.unopened.take() {
            self.dirty.insert(pos.chunk());
            self.loot_generated(id, &table);
        }
    }

    /// The mob `by` takes the dropped item `item` that a player threw, if one did.
    pub(super) fn mob_takes(&mut self, item: i32, by: impl FnOnce() -> Subject) {
        const TRIGGER: &str = "minecraft:thrown_item_picked_up_by_entity";
        let Some(item) = self.items.get(&item) else {
            return;
        };
        let (Some(thrower), stack) = (item.thrower(), item.stack_ref()) else {
            return;
        };
        self.happened(thrower, TRIGGER, |_| {
            vec![("item", Part::Item(stack)), ("entity", Part::Entity(by()))]
        });
    }

    /// A player picks up an item that the mob `by` threw.
    pub(super) fn player_takes(&mut self, id: i32, item: Stack, by: i32) {
        const TRIGGER: &str = "minecraft:thrown_item_picked_up_by_player";
        self.happened(id, TRIGGER, |w| {
            let mut parts = vec![("item", Part::Item(item))];
            parts.extend(w.subject(by).map(|s| ("entity", Part::Entity(s))));
            parts
        });
    }

    /// An allay that likes player `id` drops `item` on the block at `pos`.
    pub(super) fn allay_dropped(&mut self, id: i32, pos: BlockPos, item: Stack) {
        self.happened(id, "minecraft:allay_drop_item_on_block", |_| {
            vec![(
                "location",
                Part::Place {
                    at: centre(pos),
                    state: None,
                    tool: item,
                },
            )]
        });
    }

    /// A player used `item` on `mob`, which is now as given.
    pub(super) fn interacted_with(&mut self, id: i32, mob: Subject, item: Stack) {
        self.happened(id, "minecraft:player_interacted_with_entity", |_| {
            vec![("item", Part::Item(item)), ("entity", Part::Entity(mob))]
        });
    }

    /// A player sheared `item` off a mob.
    pub(super) fn sheared_off(&mut self, id: i32, mob: Subject, item: Stack) {
        self.happened(id, "minecraft:player_sheared_equipment", |_| {
            vec![("item", Part::Item(item)), ("entity", Part::Entity(mob))]
        });
    }

    /// A player holding still or sneaking kept a sensor from hearing them.
    pub(super) fn vibration_avoided(&mut self, id: i32) {
        self.happened(id, "minecraft:avoid_vibration", |_| Vec::new());
    }

    /// A player was saved by `totem`.
    pub(super) fn totem_used(&mut self, id: i32, totem: Stack) {
        self.happened(id, "minecraft:used_totem", |_| {
            vec![("item", Part::Item(totem))]
        });
    }

    /// Tells what players look through or eat right now.
    pub(super) fn tick_items_in_use(&mut self) {
        if !self.now().is_multiple_of(4) {
            return;
        }
        let using: Vec<(i32, Stack)> = self
            .players
            .iter()
            .filter_map(|(&id, p)| {
                let hand = p.using_spyglass.or(p.eating.map(|(hand, _)| hand))?;
                Some((id, p.inventory.slots[p.hand_slot(hand)]))
            })
            .collect();
        for (id, item) in using {
            self.happened(id, "minecraft:using_item", |_| {
                vec![("item", Part::Item(item))]
            });
        }
    }

    /// Whether a player on their way down holds on to the side of a honey block, whose
    /// sides are a sixteenth of a block in.
    pub(super) fn honey_beside(&self, at: [f64; 3]) -> Option<u16> {
        // Half the player's width, and a little more than what honey is set back.
        const REACH: f64 = 0.3 + 0.001;
        [[REACH, 0.0], [-REACH, 0.0], [0.0, REACH], [0.0, -REACH]]
            .iter()
            .find_map(|d| {
                let spot = block_of([at[0] + d[0], at[1], at[2] + d[1]]);
                self.loaded_block(spot)
                    .filter(|&s| blocks::name(s) == "minecraft:honey_block")
            })
    }
}
