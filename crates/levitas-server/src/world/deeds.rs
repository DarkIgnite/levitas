//! What players do that advancements may be about, told to their criteria: one method for
//! each trigger with more to say than [`super::advancements::Trigger`] can carry, after
//! the Minecraft Wiki's "Advancement definition" page.

use levitas_registry::stat_type;

use super::advancements::Part;
use super::conditions::{Harm, Subject};
use super::*;
use crate::click::Crafted;

/// Ticks after a player's hit in which a mob's death is still their doing (5 seconds,
/// as the wiki gives for drops).
pub(super) const KILL_CREDIT: u64 = 100;
/// How far from a sculk catalyst a death still feeds it.
const CATALYST_RANGE: i32 = 8;

/// A projectile (or something else on its own way) that hits right now. What it hits
/// learns from it what struck: [`World::hit_mob`] and [`World::damage_from`] only know
/// who is behind it.
#[derive(Clone, Copy)]
pub struct Missile {
    pub id: i32,
    /// Its entity type.
    pub name: &'static str,
    pub pos: [f64; 3],
    /// The damage type of its hits.
    pub kind: &'static str,
    /// Who sent it, if anyone is known to have.
    pub owner: Option<i32>,
}

impl World {
    /// Runs `hit`, in which `missile` hits something.
    pub(super) fn with_missile<R>(
        &mut self,
        missile: Missile,
        hit: impl FnOnce(&mut World) -> R,
    ) -> R {
        let before = self.missile.replace(missile);
        let done = hit(self);
        self.missile = before;
        done
    }

    /// Damage as criteria ask about it: by what flies right now, or by `source` itself.
    pub(super) fn harm(&self, kind: &str, source: Option<i32>, dealt: f32, taken: f32) -> Harm {
        let sent = || self.missile.and_then(|m| m.owner);
        let source = source.or_else(sent).and_then(|s| self.subject(s));
        let (kind, direct) = match self.missile {
            Some(m) => {
                let direct = Subject {
                    id: m.id,
                    ..Subject::named(m.name, m.pos)
                };
                (m.kind, Some(direct))
            }
            None if self.smashing => ("minecraft:mace_smash", source.clone()),
            None => (kind, source.clone()),
        };
        Harm {
            kind: kind.to_owned(),
            direct,
            source,
            dealt,
            taken,
            blocked: false,
        }
    }

    /// A player hurt a mob or another player.
    pub(super) fn hurt_entity(&mut self, id: i32, victim: &Subject, harm: &Harm) {
        self.happened(id, "minecraft:player_hurt_entity", |_| {
            vec![
                ("entity", Part::Entity(victim.clone())),
                ("damage", Part::Harm(harm.clone())),
            ]
        });
    }

    /// A player killed a mob: statistics and advancements.
    pub(super) fn killed_mob(&mut self, id: i32, victim: Subject, harm: Harm) {
        use levitas_registry::custom_stat;
        self.stat(id, stat_type::KILLED, victim.kind, 1);
        self.stat(id, stat_type::CUSTOM, custom_stat::MOB_KILLS, 1);
        self.killed_entity(id, victim, harm);
    }

    /// A player killed `victim`, last hurt by `harm`.
    pub(super) fn killed_entity(&mut self, id: i32, victim: Subject, harm: Harm) {
        let near = "minecraft:kill_mob_near_sculk_catalyst";
        if self.awaits(id, near) && self.catalyst_near(victim.pos) {
            self.happened(id, near, |_| {
                vec![
                    ("entity", Part::Entity(victim.clone())),
                    ("killing_blow", Part::Blow(harm.clone())),
                ]
            });
        }
        self.happened(id, "minecraft:player_killed_entity", |_| {
            vec![
                ("entity", Part::Entity(victim)),
                ("killing_blow", Part::Blow(harm)),
            ]
        });
    }

    /// Whether a sculk catalyst hears a death at `at`.
    fn catalyst_near(&self, at: [f64; 3]) -> bool {
        let r = CATALYST_RANGE;
        let mid = super::conditions::block_of(at);
        let range = -r..=r;
        range.clone().any(|dy| {
            range.clone().any(|dx| {
                range.clone().any(|dz| {
                    dx * dx + dy * dy + dz * dz <= r * r
                        && self
                            .loaded_block(BlockPos::new(mid.x + dx, mid.y + dy, mid.z + dz))
                            .is_some_and(|s| crate::blocks::name(s) == "minecraft:sculk_catalyst")
                })
            })
        })
    }

    /// Something hurt player `id`, or their shield stopped it.
    pub(super) fn player_harmed(&mut self, id: i32, harm: Harm) {
        self.happened(id, "minecraft:entity_hurt_player", |_| {
            vec![("damage", Part::Harm(harm))]
        });
    }

    /// Player `id` was killed by `harm`, by some living thing.
    pub(super) fn killed_by(&mut self, id: i32, harm: Harm) {
        let Some(killer) = harm.source.clone() else {
            return;
        };
        self.happened(id, "minecraft:entity_killed_player", |_| {
            vec![
                ("entity", Part::Entity(killer)),
                ("killing_blow", Part::Blow(harm)),
            ]
        });
    }

    /// Player `id` killed what their arrow hit; `victims` are all it killed so far.
    pub(super) fn killed_by_arrow(&mut self, id: i32, victims: &[Subject], weapon: Stack) {
        self.happened(id, "minecraft:killed_by_arrow", |_| {
            let mut kinds: Vec<i32> = victims.iter().map(|v| v.kind).collect();
            kinds.sort_unstable();
            kinds.dedup();
            vec![
                (
                    "victims",
                    Part::Entities {
                        all: victims.to_vec(),
                        apart: true,
                    },
                ),
                ("unique_entity_types", Part::Number(kinds.len() as f64)),
                ("fired_from_weapon", Part::Item(weapon)),
            ]
        });
    }

    /// A player shot `crossbow`.
    pub(super) fn shot_crossbow(&mut self, id: i32, crossbow: Stack) {
        self.happened(id, "minecraft:shot_crossbow", |_| {
            vec![("item", Part::Item(crossbow))]
        });
    }

    /// The lightning a player called down with Channeling struck `victims`.
    pub(super) fn channeled(&mut self, id: i32, victims: &[Subject]) {
        self.happened(id, "minecraft:channeled_lightning", |_| {
            let all = victims.to_vec();
            vec![("victims", Part::Entities { all, apart: false })]
        });
    }

    /// A lightning bolt fades: players around saw it.
    pub(super) fn lightning_faded(&mut self, bolt: &Subject) {
        const TRIGGER: &str = "minecraft:lightning_strike";
        let seen: Vec<i32> = self
            .players
            .iter()
            .filter(|(_, p)| {
                (0..3)
                    .map(|i| (p.pos[i] - bolt.pos[i]).powi(2))
                    .sum::<f64>()
                    < 256.0 * 256.0
            })
            .map(|(&id, _)| id)
            .filter(|&id| self.awaits(id, TRIGGER))
            .collect();
        if seen.is_empty() {
            return;
        }
        // Those around it that it did not strike: within 15 blocks of it to each side and
        // up to 6 higher.
        let near = |at: [f64; 3]| {
            let d = [0, 1, 2].map(|i| at[i] - bolt.pos[i]);
            d[0].abs() <= 15.0 && d[2].abs() <= 15.0 && (-15.0..=21.0).contains(&d[1])
        };
        let struck = |id: i32| bolt.struck.iter().any(|s| s.id == id);
        let mut around: Vec<Subject> = self
            .mobs
            .iter()
            .filter(|(&id, m)| m.alive() && near(m.pos) && !struck(id))
            .map(|(&id, m)| Subject::mob(id, m))
            .collect();
        around.extend(
            self.players
                .iter()
                .filter(|(&id, p)| p.alive && near(p.pos) && !struck(id))
                .filter_map(|(&id, _)| self.subject(id)),
        );
        for id in seen {
            self.happened(id, TRIGGER, |_| {
                vec![
                    ("lightning", Part::Entity(bolt.clone())),
                    (
                        "bystander",
                        Part::Entities {
                            all: around.clone(),
                            apart: false,
                        },
                    ),
                ]
            });
        }
    }

    /// A player's projectile (the one flying right now) hit a target block.
    pub(super) fn target_hit(&mut self, id: i32, strength: u8) {
        let Some(m) = self.missile else {
            return;
        };
        self.happened(id, "minecraft:target_hit", |_| {
            let projectile = Subject {
                id: m.id,
                ..Subject::named(m.name, m.pos)
            };
            vec![
                ("projectile", Part::Entity(projectile)),
                ("signal_strength", Part::Number(f64::from(strength))),
            ]
        });
    }

    /// A player's charge with a spear has struck `count` mobs and players so far.
    pub(super) fn speared(&mut self, id: i32, count: usize) {
        self.happened(id, "minecraft:spear_mobs", |_| {
            vec![("count", Part::Number(count as f64))]
        });
    }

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
                // What a player makes they know from then on.
                self.learn(id, &[recipe]);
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
