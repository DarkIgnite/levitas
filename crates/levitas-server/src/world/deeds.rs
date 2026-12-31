//! What players do that advancements may be about, told to their criteria: one method for
//! each trigger with more to say than [`super::advancements::Trigger`] can carry, after
//! the Minecraft Wiki's "Advancement definition" page.

use levitas_registry::stat_type;

use super::advancements::Part;
use super::conditions::Subject;
use super::*;
use crate::click::Crafted;

impl World {
    /// A player bred two animals. `child` is missing where they lay eggs or spawn instead
    /// (turtles, frogs).
    pub(super) fn bred_animals(
        &mut self,
        id: i32,
        parents: &[Subject; 2],
        child: Option<&Subject>,
    ) {
        self.happened(id, "minecraft:bred_animals", |_| {
            let [parent, partner] = parents.clone();
            let mut parts = vec![
                ("parent", Part::Entity(parent)),
                ("partner", Part::Entity(partner)),
            ];
            parts.extend(child.map(|c| ("child", Part::Entity(c.clone()))));
            parts
        });
    }

    /// A player tamed an animal.
    pub(super) fn tamed(&mut self, id: i32, animal: Subject) {
        self.happened(id, "minecraft:tame_animal", |_| {
            vec![("entity", Part::Entity(animal))]
        });
    }

    /// A player bought trade `index` of a villager or wandering trader.
    pub(super) fn villager_traded(&mut self, id: i32, villager: i32, index: usize) {
        self.happened(id, "minecraft:villager_trade", |w| {
            let sold = w
                .mobs
                .get(&villager)
                .and_then(|m| m.villager.as_ref()?.offers.get(index))
                .map_or(Stack::EMPTY, |o| o.sell);
            vec![
                (
                    "villager",
                    Part::Entity(w.subject(villager).unwrap_or_default()),
                ),
                ("item", Part::Item(sold)),
            ]
        });
    }

    /// Counts what a player took from a crafting grid, stonecutter or smithing table.
    pub(super) fn has_crafted(&mut self, id: i32, crafted: Vec<Crafted>) {
        for made in crafted {
            self.stat(id, stat_type::CRAFTED, made.result.item, made.result.count);
            if let Some(recipe) = made.recipe {
                let name = self.recipes.name(recipe).to_owned();
                self.recipe_made(id, name, made.ingredients);
            }
        }
    }

    /// A player made something by a recipe.
    pub(super) fn recipe_made(&mut self, id: i32, recipe: String, ingredients: Vec<Stack>) {
        self.happened(id, "minecraft:recipe_crafted", |_| {
            vec![
                ("recipes", Part::Name(recipe)),
                ("ingredients", Part::Items(ingredients)),
            ]
        });
    }

    /// Puts a stack into a player's inventory; what does not fit falls before them.
    pub(super) fn give_stack(&mut self, id: i32, stack: Stack) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        let (changed, left) = p.inventory.add(stack);
        let updates: Vec<Writer> = changed
            .into_iter()
            .map(|slot| p.inventory.set_slot_packet(slot))
            .collect();
        for update in updates {
            self.send(id, update);
        }
        if left > 0 {
            self.throw_from_player(id, stack.with_count(left));
        }
    }

    /// Gives a player what a loot table rolls for them, dropping what does not fit.
    pub(super) fn give_loot(&mut self, id: i32, table: &str) {
        let mut rng = Rng::new(self.rng.next_u64());
        let stacks = self.loot.give(
            table,
            &mut LootContext {
                state: 0,
                tool: 0,
                rng: &mut rng,
                enchants: crate::enchanting::Enchantments::NONE,
                entity: Default::default(),
            },
        );
        for stack in stacks {
            self.give_stack(id, stack);
        }
    }
}
