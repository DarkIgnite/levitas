//! `/advancement` and `/recipe`, after the Minecraft Wiki's pages about them: what they
//! change and how their words are read. The command framework picks the players and says
//! what came of it; it needs nothing but [`Scope::parse`], [`recipe_words`],
//! [`World::change_advancements`] and [`World::change_recipes`].

use super::advancements::tree;
use super::*;
use crate::components::full_id;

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
    /// Reads what follows the targets: `everything`, `only <advancement> [<criterion>]`,
    /// or `from`, `through` or `until` an advancement.
    pub fn parse(words: &[&str]) -> Result<Scope, String> {
        const USAGE: &str = "Usage: /advancement <grant|revoke> <targets> \
             everything|(only|from|through|until) <advancement> [criterion]";
        let known = |name: &str| {
            let name = full_id(name);
            match tree().index(&name) {
                Some(_) => Ok(name),
                None => Err(format!("Unknown advancement: {name}")),
            }
        };
        Ok(match words {
            ["everything"] => Scope::Everything,
            ["only", name] => Scope::Only(known(name)?, None),
            ["only", name, criterion @ ..] => {
                let (name, criterion) = (known(name)?, criterion.join(" "));
                if tree().criterion(&name, &criterion).is_none() {
                    return Err(format!(
                        "The advancement {name} does not contain the criterion '{criterion}'"
                    ));
                }
                Scope::Only(name, Some(criterion))
            }
            ["from", name] => Scope::From(known(name)?),
            ["through", name] => Scope::Through(known(name)?),
            ["until", name] => Scope::Until(known(name)?),
            _ => return Err(USAGE.to_owned()),
        })
    }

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

/// Reads what follows the targets of `/recipe`: every recipe (`None`) or one.
pub fn recipe_words(words: &[&str]) -> Result<Option<String>, String> {
    match words {
        ["*"] => Ok(None),
        [name] => {
            let name = full_id(name);
            match recipe_book::id_of(&name) {
                Some(_) => Ok(Some(name)),
                None => Err(format!("Unknown recipe: {name}")),
            }
        }
        _ => Err("Usage: /recipe <give|take> <targets> <*|recipe>".to_owned()),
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

    fn scope(text: &str) -> Scope {
        let words: Vec<&str> = text.split(' ').collect();
        Scope::parse(&words).unwrap()
    }

    #[test]
    fn branches_of_the_tree_are_granted_and_revoked() {
        let (mut w, id, _frames) = world_with_player();
        let (root, stone, tools) = (
            "minecraft:story/root",
            "minecraft:story/mine_stone",
            "minecraft:story/upgrade_tools",
        );
        assert_eq!(
            w.change_advancements(id, true, &scope("until story/mine_stone")),
            2
        );
        assert!(done(&w, id, root) && done(&w, id, stone) && !done(&w, id, tools));
        assert_eq!(
            w.change_advancements(id, true, &scope("until story/mine_stone")),
            0
        );
        let after = w.change_advancements(id, true, &scope("from story/mine_stone"));
        assert!(after > 5 && done(&w, id, tools), "{after}");
        assert!(!done(&w, id, "minecraft:nether/brew_potion"));
        assert_eq!(
            w.change_advancements(id, false, &scope("through story/mine_stone")),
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
        let one = scope("only husbandry/balanced_diet apple");
        assert_eq!(w.change_advancements(id, true, &one), 1);
        assert_eq!(w.change_advancements(id, true, &one), 0);
        assert!(!done(&w, id, diet));
        assert_eq!(w.change_advancements(id, false, &one), 1);
        assert_eq!(w.change_advancements(id, false, &one), 0);
        assert!(Scope::parse(&["only", "husbandry/balanced_diet", "gravel"]).is_err());
        assert!(Scope::parse(&["only", "husbandry/no_such"]).is_err());
        assert!(Scope::parse(&["from"]).is_err());
    }

    #[test]
    fn recipes_are_given_and_taken() {
        let (mut w, id, _frames) = world_with_player();
        let one = recipe_words(&["furnace"]).unwrap();
        assert_eq!(w.change_recipes(id, true, one.as_deref()), 1);
        assert_eq!(w.change_recipes(id, true, one.as_deref()), 0);
        let rest = w.change_recipes(id, true, None);
        assert!(rest > 1000, "{rest}");
        assert_eq!(w.change_recipes(id, false, None), rest + 1);
        assert!(!w.players[&id].recipe_book.knows("furnace"));
        assert!(recipe_words(&["no_such_recipe"]).is_err());
    }
}
