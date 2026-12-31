//! `/advancement` and `/recipe`, after the Minecraft Wiki's pages about them: what they
//! change. `command_players.rs` reads their words, picks the players and says what came
//! of it.

use super::advancements::tree;
use super::*;

/// Which advancements a command is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    Everything,
    /// One, or one criterion of it.
    Only(String, Option<String>),
    /// One and all that come after it.
    From(String),
    /// One, all before it and all after it.
    Through(String),
    /// One and all before it.
    Until(String),
}

impl Scope {
    /// The name of the advancement it is about, if it is about one.
    pub fn name(&self) -> Option<&str> {
        match self {
            Scope::Everything => None,
            Scope::Only(name, _)
            | Scope::From(name)
            | Scope::Through(name)
            | Scope::Until(name) => Some(name),
        }
    }

    /// The advancements it takes in, in the order vanilla goes through them.
    fn advancements(&self) -> Vec<usize> {
        let t = tree();
        let Some(one) = self.name().map(|name| t.index(name)) else {
            return (0..t.list.len()).collect();
        };
        let Some(one) = one else {
            return Vec::new();
        };
        let mut all = Vec::new();
        if matches!(self, Scope::Through(_) | Scope::Until(_)) {
            all.extend(t.ancestors(one));
        }
        all.push(one);
        if matches!(self, Scope::From(_) | Scope::Through(_)) {
            t.descendants(one, &mut all);
        }
        all
    }
}

impl World {
    /// Grants a player what `scope` takes in, or takes it back. Returns how many
    /// advancements (or criteria) that changed.
    pub(super) fn change_advancements(&mut self, id: i32, grant: bool, scope: &Scope) -> usize {
        if let Scope::Only(name, Some(criterion)) = scope {
            let Some(key) = tree().criterion(name, criterion) else {
                return 0;
            };
            return usize::from(self.change_criterion(id, grant, key));
        }
        self.change_progress(id, grant, &scope.advancements())
    }

    /// Teaches a player a recipe, or every one, or takes it back. Returns how many were
    /// new, or known until now.
    pub(super) fn change_recipes(&mut self, id: i32, give: bool, recipe: Option<&str>) -> usize {
        let which: Vec<&str> = match recipe {
            Some(name) => vec![name],
            None => recipe_book::names().collect(),
        };
        if give {
            self.unlock_recipes(id, which.into_iter())
        } else {
            self.forget_recipes(id, which.into_iter())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::advancements::done;
    use super::super::doings_tests::world_with_player;
    use super::*;

    const STONE: &str = "minecraft:story/mine_stone";

    #[test]
    fn branches_of_the_tree_are_granted_and_revoked() {
        let (mut w, id, _frames) = world_with_player();
        let (root, stone, tools) = (
            "minecraft:story/root",
            STONE,
            "minecraft:story/upgrade_tools",
        );
        assert_eq!(
            w.change_advancements(id, true, &Scope::Until(STONE.into())),
            2
        );
        assert!(done(&w, id, root) && done(&w, id, stone) && !done(&w, id, tools));
        assert_eq!(
            w.change_advancements(id, true, &Scope::Until(STONE.into())),
            0
        );
        let after = w.change_advancements(id, true, &Scope::From(STONE.into()));
        assert!(after > 5 && done(&w, id, tools), "{after}");
        assert!(!done(&w, id, "minecraft:nether/brew_potion"));
        assert_eq!(
            w.change_advancements(id, false, &Scope::Through(STONE.into())),
            after + 2
        );
        assert!(!done(&w, id, root));
        assert!(w.change_advancements(id, true, &Scope::Everything) > 1500);
        assert!(done(&w, id, "minecraft:nether/brew_potion"));
    }

    #[test]
    fn single_criteria_can_be_granted() {
        let (mut w, id, _frames) = world_with_player();
        let diet = "minecraft:husbandry/balanced_diet";
        let one = Scope::Only(diet.into(), Some("apple".into()));
        assert_eq!(w.change_advancements(id, true, &one), 1);
        assert_eq!(w.change_advancements(id, true, &one), 0);
        assert!(!done(&w, id, diet));
        assert_eq!(w.change_advancements(id, false, &one), 1);
        assert_eq!(w.change_advancements(id, false, &one), 0);
    }

    #[test]
    fn recipes_are_given_and_taken() {
        let (mut w, id, _frames) = world_with_player();
        let one = Some("minecraft:furnace");
        assert_eq!(w.change_recipes(id, true, one), 1);
        assert_eq!(w.change_recipes(id, true, one), 0);
        let rest = w.change_recipes(id, true, None);
        assert!(rest > 1000, "{rest}");
        assert_eq!(w.change_recipes(id, false, None), rest + 1);
        assert!(!w.players[&id].recipe_book.knows("furnace"));
    }
}
