//! Game rules and difficulty, shared by every dimension of the world.
//!
//! The rules are vanilla 26.3's, by their vanilla names, saved in
//! `data/minecraft/game_rules.dat` the way vanilla saves them, so a world's rules carry
//! over in both directions. Rules from a 1.21.8 `level.dat` are read under their new names.
//! Every rule is kept and saved; the ones Levitas enforces are listed in ROADMAP.md.
//! The difficulty comes from `server.properties` at start, as on a vanilla dedicated
//! server, and `/difficulty` changes it until the next restart.

use std::sync::atomic::{AtomicI32, AtomicU8, Ordering::Relaxed};
use std::sync::OnceLock;

use levitas_world::hash::HashMap;

use levitas_nbt::Compound;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    Bool(bool),
    Int(i32),
}

impl Value {
    fn number(self) -> i32 {
        match self {
            Value::Bool(b) => i32::from(b),
            Value::Int(n) => n,
        }
    }

    fn text(self) -> String {
        match self {
            Value::Bool(b) => b.to_string(),
            Value::Int(n) => n.to_string(),
        }
    }

    /// The same kind of value, parsed from `text`.
    fn parse(self, text: &str) -> Option<Value> {
        match self {
            Value::Bool(_) => match text {
                "true" => Some(Value::Bool(true)),
                "false" => Some(Value::Bool(false)),
                _ => None,
            },
            Value::Int(_) => text.parse().ok().map(Value::Int),
        }
    }
}

use Value::{Bool, Int};

/// Every 26.3 game rule with its default, sorted by name. Saved and shown with the
/// `minecraft:` namespace, which commands may leave out.
const DEFAULTS: [(&str, Value); 59] = [
    ("advance_time", Bool(true)),
    ("advance_weather", Bool(true)),
    ("allow_entering_nether_using_portals", Bool(true)),
    ("block_drops", Bool(true)),
    ("block_explosion_drop_decay", Bool(true)),
    ("command_block_output", Bool(true)),
    ("command_blocks_work", Bool(true)),
    ("drowning_damage", Bool(true)),
    ("elytra_movement_check", Bool(true)),
    ("ender_pearls_vanish_on_death", Bool(true)),
    ("entity_drops", Bool(true)),
    ("fall_damage", Bool(true)),
    ("fire_damage", Bool(true)),
    ("fire_spread_radius_around_player", Int(128)),
    ("forgive_dead_players", Bool(true)),
    ("freeze_damage", Bool(true)),
    ("global_sound_events", Bool(true)),
    ("immediate_respawn", Bool(false)),
    ("keep_inventory", Bool(false)),
    ("lava_source_conversion", Bool(false)),
    ("limited_crafting", Bool(false)),
    ("locator_bar", Bool(true)),
    ("log_admin_commands", Bool(true)),
    ("max_block_modifications", Int(32768)),
    ("max_command_forks", Int(65536)),
    ("max_command_sequence_length", Int(65536)),
    ("max_entity_cramming", Int(24)),
    ("max_minecart_speed", Int(8)),
    ("max_snow_accumulation_height", Int(1)),
    ("mob_drops", Bool(true)),
    ("mob_explosion_drop_decay", Bool(true)),
    ("mob_griefing", Bool(true)),
    ("natural_health_regeneration", Bool(true)),
    ("player_movement_check", Bool(true)),
    ("players_nether_portal_creative_delay", Int(0)),
    ("players_nether_portal_default_delay", Int(80)),
    ("players_sleeping_percentage", Int(100)),
    ("projectiles_can_break_blocks", Bool(true)),
    ("pvp", Bool(true)),
    ("raids", Bool(true)),
    ("random_tick_speed", Int(3)),
    ("reduced_debug_info", Bool(false)),
    ("respawn_radius", Int(10)),
    ("send_command_feedback", Bool(true)),
    ("show_advancement_messages", Bool(true)),
    ("show_death_messages", Bool(true)),
    ("spawn_mobs", Bool(true)),
    ("spawn_monsters", Bool(true)),
    ("spawn_patrols", Bool(true)),
    ("spawn_phantoms", Bool(true)),
    ("spawn_wandering_traders", Bool(true)),
    ("spawn_wardens", Bool(true)),
    ("spawner_blocks_work", Bool(true)),
    ("spectators_generate_chunks", Bool(true)),
    ("spread_vines", Bool(true)),
    ("tnt_explodes", Bool(true)),
    ("tnt_explosion_drop_decay", Bool(false)),
    ("universal_anger", Bool(false)),
    ("water_source_conversion", Bool(true)),
];

/// 1.21.8 rule names and what they became, for worlds saved before 26.3. `true` marks
/// a rule whose meaning flipped (`disableRaids` became `raids`).
const RENAMED: [(&str, &str, bool); 54] = [
    (
        "allowEnteringNetherUsingPortals",
        "allow_entering_nether_using_portals",
        false,
    ),
    ("locatorBar", "locator_bar", false),
    ("tntExplodes", "tnt_explodes", false),
    ("tntExplosionDropDecay", "tnt_explosion_drop_decay", false),
    ("universalAnger", "universal_anger", false),
    ("waterSourceConversion", "water_source_conversion", false),
    ("announceAdvancements", "show_advancement_messages", false),
    (
        "blockExplosionDropDecay",
        "block_explosion_drop_decay",
        false,
    ),
    ("commandBlockOutput", "command_block_output", false),
    (
        "commandModificationBlockLimit",
        "max_block_modifications",
        false,
    ),
    ("disableElytraMovementCheck", "elytra_movement_check", true),
    ("disablePlayerMovementCheck", "player_movement_check", true),
    ("disableRaids", "raids", true),
    ("doDaylightCycle", "advance_time", false),
    ("doEntityDrops", "entity_drops", false),
    ("doImmediateRespawn", "immediate_respawn", false),
    ("doInsomnia", "spawn_phantoms", false),
    ("doLimitedCrafting", "limited_crafting", false),
    ("doMobLoot", "mob_drops", false),
    ("doMobSpawning", "spawn_mobs", false),
    ("doPatrolSpawning", "spawn_patrols", false),
    ("doTileDrops", "block_drops", false),
    ("doTraderSpawning", "spawn_wandering_traders", false),
    ("doVinesSpread", "spread_vines", false),
    ("doWardenSpawning", "spawn_wardens", false),
    ("doWeatherCycle", "advance_weather", false),
    ("drowningDamage", "drowning_damage", false),
    (
        "enderPearlsVanishOnDeath",
        "ender_pearls_vanish_on_death",
        false,
    ),
    ("fallDamage", "fall_damage", false),
    ("fireDamage", "fire_damage", false),
    ("forgiveDeadPlayers", "forgive_dead_players", false),
    ("freezeDamage", "freeze_damage", false),
    ("globalSoundEvents", "global_sound_events", false),
    ("keepInventory", "keep_inventory", false),
    ("lavaSourceConversion", "lava_source_conversion", false),
    ("logAdminCommands", "log_admin_commands", false),
    (
        "maxCommandChainLength",
        "max_command_sequence_length",
        false,
    ),
    ("maxCommandForkCount", "max_command_forks", false),
    ("maxEntityCramming", "max_entity_cramming", false),
    ("minecartMaxSpeed", "max_minecart_speed", false),
    ("mobExplosionDropDecay", "mob_explosion_drop_decay", false),
    ("mobGriefing", "mob_griefing", false),
    ("naturalRegeneration", "natural_health_regeneration", false),
    (
        "playersNetherPortalCreativeDelay",
        "players_nether_portal_creative_delay",
        false,
    ),
    (
        "playersNetherPortalDefaultDelay",
        "players_nether_portal_default_delay",
        false,
    ),
    (
        "playersSleepingPercentage",
        "players_sleeping_percentage",
        false,
    ),
    (
        "projectilesCanBreakBlocks",
        "projectiles_can_break_blocks",
        false,
    ),
    ("randomTickSpeed", "random_tick_speed", false),
    ("reducedDebugInfo", "reduced_debug_info", false),
    ("sendCommandFeedback", "send_command_feedback", false),
    ("showDeathMessages", "show_death_messages", false),
    (
        "snowAccumulationHeight",
        "max_snow_accumulation_height",
        false,
    ),
    ("spawnRadius", "respawn_radius", false),
    (
        "spectatorsGenerateChunks",
        "spectators_generate_chunks",
        false,
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Difficulty {
    Peaceful = 0,
    Easy = 1,
    Normal = 2,
    Hard = 3,
}

impl Difficulty {
    pub const ALL: [Difficulty; 4] = [
        Difficulty::Peaceful,
        Difficulty::Easy,
        Difficulty::Normal,
        Difficulty::Hard,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Difficulty::Peaceful => "peaceful",
            Difficulty::Easy => "easy",
            Difficulty::Normal => "normal",
            Difficulty::Hard => "hard",
        }
    }

    /// A difficulty by name or number, as `server.properties` and `/difficulty` take it.
    pub fn parse(text: &str) -> Option<Difficulty> {
        let text = text.trim();
        Difficulty::ALL
            .into_iter()
            .find(|d| d.name() == text || (*d as u8).to_string() == text)
    }
}

/// The rules in force: read many times for every mob, by all threads, and hardly ever
/// changed.
pub struct Rules {
    /// Numbers as they are, true as 1.
    values: [AtomicI32; DEFAULTS.len()],
    difficulty: AtomicU8,
}

impl Rules {
    fn new() -> Self {
        Rules {
            values: DEFAULTS.map(|(_, v)| AtomicI32::new(v.number())),
            difficulty: AtomicU8::new(
                Difficulty::parse(&crate::config::get().difficulty).unwrap_or(Difficulty::Easy)
                    as u8,
            ),
        }
    }
}

/// Asks the rules in force.
#[cfg(not(test))]
fn read<T>(f: impl FnOnce(&Rules) -> T) -> T {
    static RULES: OnceLock<Rules> = OnceLock::new();
    f(RULES.get_or_init(Rules::new))
}

// Tests run side by side, so each test thread has rules of its own.
#[cfg(test)]
thread_local! {
    static RULES: std::cell::RefCell<std::sync::Arc<Rules>> =
        std::cell::RefCell::new(std::sync::Arc::new(Rules::new()));
}

/// The rules of this thread, for others that work for the same test.
#[cfg(test)]
pub fn here() -> std::sync::Arc<Rules> {
    RULES.with(|r| r.borrow().clone())
}

#[cfg(test)]
pub fn go_by(rules: std::sync::Arc<Rules>) {
    RULES.set(rules);
}

#[cfg(test)]
fn read<T>(f: impl FnOnce(&Rules) -> T) -> T {
    RULES.with(|r| f(&r.borrow()))
}

fn index(name: &str) -> Option<usize> {
    static INDEX: OnceLock<HashMap<&str, usize>> = OnceLock::new();
    let index = INDEX.get_or_init(|| DEFAULTS.iter().zip(0..).map(|(r, i)| (r.0, i)).collect());
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    index.get(name).copied()
}

/// A rule's name without its namespace, as Levitas looks it up.
pub fn short_name(name: &str) -> Option<&'static str> {
    index(name).map(|i| DEFAULTS[i].0)
}

fn value(name: &str) -> Value {
    let i = index(name).unwrap_or_else(|| panic!("no game rule {name}"));
    let n = read(|r| r.values[i].load(Relaxed));
    match DEFAULTS[i].1 {
        Bool(_) => Bool(n != 0),
        Int(_) => Int(n),
    }
}

/// A true-or-false rule, such as `keep_inventory`.
pub fn bool(name: &str) -> bool {
    matches!(value(name), Bool(true))
}

/// A number rule, such as `random_tick_speed`.
pub fn int(name: &str) -> i32 {
    match value(name) {
        Int(n) => n,
        Bool(b) => i32::from(b),
    }
}

/// The rule's value as text, or `None` if there is no such rule.
pub fn get_text(name: &str) -> Option<String> {
    index(name).map(|_| value(name).text())
}

/// Sets a rule from text. Errors say why the value or rule was refused.
pub fn set(name: &str, text: &str) -> Result<(), String> {
    let i = index(name).ok_or_else(|| format!("Unknown game rule: {name}"))?;
    let new = DEFAULTS[i]
        .1
        .parse(text)
        .ok_or_else(|| format!("Invalid value for {name}: {text}"))?;
    read(|r| r.values[i].store(new.number(), Relaxed));
    Ok(())
}

pub fn difficulty() -> Difficulty {
    Difficulty::ALL[usize::from(read(|r| r.difficulty.load(Relaxed)))]
}

pub fn set_difficulty(d: Difficulty) {
    read(|r| r.difficulty.store(d as u8, Relaxed));
}

/// The rules as 26.3 saves them in `data/minecraft/game_rules.dat`: namespaced names,
/// true-or-false rules as bytes and number rules as ints.
pub fn to_nbt() -> Compound {
    let mut nbt = Compound::new();
    for (name, _) in DEFAULTS {
        let id = format!("minecraft:{name}");
        match value(name) {
            Bool(b) => nbt.insert(&id, b),
            Int(n) => nbt.insert(&id, n),
        }
    }
    nbt
}

/// Takes the rules a world saved; others keep their defaults. Reads 26.3's typed rules
/// and the `GameRules` text values of 1.21.8's `level.dat`, under either set of names.
pub fn load_nbt(nbt: &Compound) {
    for (name, tag) in nbt.iter() {
        // 26.3 replaced doFireTick with a radius around players, where 0 stops fire.
        if name == "doFireTick" {
            let off = tag.as_str() == Some("false") || tag.as_i64() == Some(0);
            if let (true, Some(i)) = (off, index("fire_spread_radius_around_player")) {
                read(|r| r.values[i].store(0, Relaxed));
            }
            continue;
        }
        let (name, flip) = match RENAMED.iter().find(|&&(old, _, _)| old == name) {
            Some(&(_, new, flip)) => (new, flip),
            None => (name, false),
        };
        let Some(i) = index(name) else {
            // Rules this version does not have are dropped.
            continue;
        };
        let value = match (DEFAULTS[i].1, tag.as_str()) {
            (Bool(_), Some(text)) => text.parse().ok().map(Bool),
            (Int(_), Some(text)) => text.parse().ok().map(Int),
            (Bool(_), None) => tag.as_i64().map(|n| Bool(n != 0)),
            (Int(_), None) => tag.as_i64().map(|n| Int(n as i32)),
        };
        if let Some(value) = value {
            let value = match value {
                Bool(b) if flip => Bool(!b),
                v => v,
            };
            read(|r| r.values[i].store(value.number(), Relaxed));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_are_sorted_for_lookup() {
        assert!(DEFAULTS.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn rules_parse_check_and_save() {
        assert_eq!(get_text("random_tick_speed").as_deref(), Some("3"));
        assert_eq!(
            get_text("minecraft:random_tick_speed").as_deref(),
            Some("3")
        );
        assert!(set("block_drops", "maybe").is_err());
        assert!(set("noSuchRule", "true").is_err());
        assert!(set("max_snow_accumulation_height", "4").is_ok());
        assert_eq!(int("max_snow_accumulation_height"), 4);
        let nbt = to_nbt();
        assert_eq!(nbt.int("minecraft:max_snow_accumulation_height"), Some(4));
        set("max_snow_accumulation_height", "1").unwrap();
        load_nbt(&nbt);
        assert_eq!(int("max_snow_accumulation_height"), 4);
        set("max_snow_accumulation_height", "1").unwrap();
        assert_eq!(Difficulty::parse("hard"), Some(Difficulty::Hard));
        assert_eq!(Difficulty::parse("0"), Some(Difficulty::Peaceful));
    }

    #[test]
    fn rules_saved_by_1_21_8_carry_over() {
        let old = Compound::new()
            .with("keepInventory", "true")
            // Rules are shared by every test: flip ones the game does not read.
            .with("disableElytraMovementCheck", "true")
            .with("universalAnger", "true")
            .with("randomTickSpeed", "5")
            .with("spawnChunkRadius", "2");
        load_nbt(&old);
        assert!(bool("keep_inventory"));
        assert!(!bool("elytra_movement_check"));
        assert!(bool("universal_anger"));
        assert_eq!(int("random_tick_speed"), 5);
        for (_, new, _) in RENAMED {
            assert!(index(new).is_some(), "{new}");
        }
    }

    #[test]
    fn every_26_3_rule_is_known() {
        let rules = levitas_registry::game_rule::NAMES;
        assert_eq!(rules.len(), DEFAULTS.len());
        for name in rules {
            assert!(index(name).is_some(), "{name}");
        }
    }
}
