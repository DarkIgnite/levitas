//! What is said when a player dies (Minecraft Wiki: Death messages): translation keys, so
//! that everyone reads it in their language, with the names as their teams colour them.

use super::survival::Damage;
use super::*;
use crate::text::Text;

/// The damage types by name, with their message and its English; those that say something
/// else when somebody is to blame have a second one under `.player`.
const MESSAGES: [(&str, &str, &str); 41] = [
    ("arrow", "arrow", "%s was shot by %s"),
    ("cactus", "cactus", "%s was pricked to death"),
    ("campfire", "inFire", "%s went up in flames"),
    ("cramming", "cramming", "%s was squished too much"),
    (
        "dragon_breath",
        "dragonBreath",
        "%s was roasted in dragon's breath",
    ),
    ("drown", "drown", "%s drowned"),
    ("dry_out", "dryout", "%s died from dehydration"),
    ("ender_pearl", "fall", "%s hit the ground too hard"),
    ("explosion", "explosion", "%s blew up"),
    ("fall", "fall", "%s hit the ground too hard"),
    (
        "falling_anvil",
        "anvil",
        "%s was squashed by a falling anvil",
    ),
    (
        "falling_block",
        "fallingBlock",
        "%s was squashed by a falling block",
    ),
    (
        "falling_stalactite",
        "fallingStalactite",
        "%s was skewered by a falling stalactite",
    ),
    ("fireball", "fireball", "%s was fireballed by %s"),
    ("fireworks", "fireworks", "%s went off with a bang"),
    (
        "fly_into_wall",
        "flyIntoWall",
        "%s experienced kinetic energy",
    ),
    ("freeze", "freeze", "%s froze to death"),
    ("generic", "generic", "%s died"),
    ("generic_kill", "genericKill", "%s was killed"),
    ("hot_floor", "hotFloor", "%s discovered the floor was lava"),
    ("in_fire", "inFire", "%s went up in flames"),
    ("in_wall", "inWall", "%s suffocated in a wall"),
    ("lava", "lava", "%s tried to swim in lava"),
    (
        "lightning_bolt",
        "lightningBolt",
        "%s was struck by lightning",
    ),
    ("mace_smash", "mace_smash", "%s was smashed by %s"),
    ("magic", "magic", "%s was killed by magic"),
    ("on_fire", "onFire", "%s burned to death"),
    (
        "outside_border",
        "outsideBorder",
        "%s left the confines of this world",
    ),
    ("out_of_world", "outOfWorld", "%s fell out of the world"),
    ("player_attack", "player", "%s was slain by %s"),
    (
        "sonic_boom",
        "sonic_boom",
        "%s was obliterated by a sonically-charged shriek",
    ),
    ("spear", "spear", "%s was speared by %s"),
    ("stalagmite", "stalagmite", "%s was impaled on a stalagmite"),
    ("starve", "starve", "%s starved to death"),
    ("sting", "sting", "%s was stung to death"),
    (
        "sweet_berry_bush",
        "sweetBerryBush",
        "%s was poked to death by a sweet berry bush",
    ),
    ("thorns", "thorns", "%s was killed while trying to hurt %s"),
    ("thrown", "thrown", "%s was pummeled by %s"),
    ("wind_charge", "mob", "%s was slain by %s"),
    ("wither", "wither", "%s withered away"),
    (
        "wither_skull",
        "witherSkull",
        "%s was shot by a skull from %s",
    ),
];

/// The death message of whoever is called `victim`, killed by `killer` if by anyone.
pub(super) fn message(kind: Damage, victim: Text, killer: Option<Text>) -> Text {
    let name = kind.type_name().trim_start_matches("minecraft:");
    let (id, english) = MESSAGES
        .iter()
        .find(|m| m.0 == name)
        .map_or(("mob", "%s was slain by %s"), |m| (m.1, m.2));
    let two = english.matches("%s").count() == 2;
    match killer {
        Some(killer) if two => {
            Text::tr(&format!("death.attack.{id}"), english, vec![victim, killer])
        }
        Some(killer) if id == "explosion" => Text::tr(
            "death.attack.explosion.player",
            "%s was blown up by %s",
            vec![victim, killer],
        ),
        None if two => Text::tr("death.attack.generic", "%s died", vec![victim]),
        _ => Text::tr(&format!("death.attack.{id}"), english, vec![victim]),
    }
}

impl World {
    /// Who caused a player's death, as chat shows them.
    pub(super) fn killer_name(&self, kind: Damage, source: Option<i32>) -> Option<Text> {
        let id = match kind {
            Damage::Player(id) | Damage::Stab(id) => Some(id),
            _ => source,
        };
        if let Some(id) = id {
            // A mob in the middle of its turn is not among the others.
            if let Some(a) = self.known_mob(id).filter(|_| !self.mobs.contains_key(&id)) {
                return Some(super::entity_data::kind_text(a.kind.name()));
            }
            if self.entity(id).is_some() {
                return Some(self.shown_name(id));
            }
        }
        // Whoever it was is gone: what it was called is known.
        let name = kind.blamed()?;
        let known = mobs::MobKind::from_name(&format!(
            "minecraft:{}",
            name.to_lowercase().replace(' ', "_")
        ));
        Some(match known {
            Some(k) => super::entity_data::kind_text(k.name()),
            None => name.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deaths_are_told_by_translation_key() {
        let steve = || Text::from("Steve");
        let m = message(Damage::Mob("Zombie"), steve(), Some("Zombie".into()));
        assert_eq!(m.plain(), "Steve was slain by Zombie");
        let c = m.into_compound();
        assert_eq!(c.str("translate"), Some("death.attack.mob"));
        let m = message(
            Damage::Explosion("Creeper"),
            steve(),
            Some("Creeper".into()),
        );
        assert_eq!(m.plain(), "Steve was blown up by Creeper");
        assert_eq!(
            message(Damage::Drown, steve(), None).plain(),
            "Steve drowned"
        );
        let m = message(Damage::Other("minecraft:cactus"), steve(), None);
        assert_eq!(m.plain(), "Steve was pricked to death");
        // Every damage type of the data has a message.
        for name in SyncedRegistry::get("minecraft:damage_type")
            .unwrap()
            .entries
        {
            assert!(!message(Damage::Other(name), steve(), None).is_empty());
        }
    }
}
