//! More of vanilla's commands, from the Minecraft Wiki's command pages: `/me`,
//! `/setblock`, `/fill`, `/clone`, `/setworldspawn`, `/seed` and `/save-all`. They run in
//! the dimension of whoever runs them, or where `/execute in` says. Those for players and
//! entities, wherever they are, are in `orders.rs`.

use super::orders::Source;
use super::*;

/// The most blocks `/fill` changes at once when the game rule is not lower.
const FILL_LIMIT_DEFAULT: i32 = 32_768;

/// A block as commands write it: `oak_stairs`, `minecraft:oak_stairs[facing=north]`.
fn parse_block(spec: &str) -> Result<u16, String> {
    let (name, props) = match spec.split_once('[') {
        Some((name, rest)) => (name, rest.strip_suffix(']').ok_or("Expected ']'")?),
        None => (spec, ""),
    };
    let full = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    let info = BlockInfo::by_name(&full).ok_or_else(|| format!("Unknown block type '{name}'"))?;
    let mut pairs = Vec::new();
    for part in props.split(',').filter(|p| !p.is_empty()) {
        let (key, value) = part
            .split_once('=')
            .ok_or_else(|| format!("Expected '=' in '{part}'"))?;
        let known = info
            .properties
            .iter()
            .find(|(k, _)| *k == key.trim())
            .ok_or_else(|| format!("{name} does not have the property '{key}'"))?;
        if !known.1.contains(&value.trim()) {
            return Err(format!("'{value}' is not a value of '{key}' for {name}"));
        }
        pairs.push((key.trim(), value.trim()));
    }
    Ok(info.state_with(pairs))
}

/// The plain text of a title argument: bare words, a quoted string or `{"text":"..."}`.
pub(super) fn title_text(words: &[&str]) -> String {
    let raw = words.join(" ");
    if let Ok(serde_json::Value::String(s)) = serde_json::from_str(&raw) {
        return s;
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
        if let Some(s) = v.get("text").and_then(serde_json::Value::as_str) {
            return s.to_owned();
        }
    }
    raw
}

/// Whether the block in `state` is what `spec` asks for: a block with all the properties
/// named, or one of a `#tag`.
pub(super) fn block_matches(state: u16, spec: &str) -> Result<bool, String> {
    if let Some(tag) = spec.strip_prefix('#') {
        return Ok(block_has_tag(state, &super::selectors::full_name(tag)));
    }
    let wanted = parse_block(spec)?;
    let (is, asked) = (BlockInfo::of(state), BlockInfo::of(wanted));
    let named = spec.split_once('[').map_or("", |(_, rest)| rest);
    Ok(is.name == asked.name
        && named
            .trim_end_matches(']')
            .split(',')
            .filter_map(|p| p.split_once('='))
            .all(|(key, value)| is.property(state, key.trim()) == Some(value.trim())))
}

impl World {
    /// Runs one of the commands of this module; `None` if `words` is not one.
    pub(super) fn extra_command(&mut self, src: &Source, words: &[&str]) -> Option<String> {
        let (&name, args) = words.split_first()?;
        Some(match name {
            "me" => {
                if args.is_empty() {
                    return Some("Usage: /me <action>".to_owned());
                }
                let line = format!("* {} {}", src.name, args.join(" "));
                self.announce(system_chat(&line));
                if src.reply == super::orders::ReplyTo::Console {
                    line
                } else {
                    String::new()
                }
            }
            "seed" => format!("Seed: [{}]", self.seed),
            "save-all" => {
                self.save_all();
                self.post_all(|_| Event::Save);
                "Saved the game".to_owned()
            }
            "setworldspawn" => {
                if self.dimension != super::dimension::Dimension::Overworld {
                    return Some("Can only set the world spawn for overworld".to_owned());
                }
                let at = match args {
                    [] => super::block_index::cell_of(src.pos),
                    _ => match src.block(args) {
                        Some(pos) => pos,
                        None => return Some("Usage: /setworldspawn [x y z]".to_owned()),
                    },
                };
                self.spawn = [
                    f64::from(at.x) + 0.5,
                    f64::from(at.y),
                    f64::from(at.z) + 0.5,
                ];
                format!("Set the world spawn point to {}, {}, {}", at.x, at.y, at.z)
            }
            "clone" => self.clone_command(src, args),
            "setblock" => self.setblock_command(src, args),
            "fill" => self.fill_command(src, args),
            _ => return None,
        })
    }

    /// `/setblock <x> <y> <z> <block> [destroy|keep|replace]`.
    fn setblock_command(&mut self, src: &Source, args: &[&str]) -> String {
        const USAGE: &str = "Usage: /setblock <x> <y> <z> <block> [destroy|keep|replace]";
        let (Some(pos), Some(spec)) = (args.get(..3).and_then(|w| src.block(w)), args.get(3))
        else {
            return USAGE.to_owned();
        };
        let state = match parse_block(spec) {
            Ok(state) => state,
            Err(e) => return e,
        };
        let Some(old) = self.loaded_block(pos) else {
            return "That position is not loaded".to_owned();
        };
        match args.get(4).copied() {
            Some("keep") if !is_air(old) => return "Could not set the block".to_owned(),
            Some("destroy") => self.break_block_for_command(pos, old),
            Some("replace") | None | Some("keep") => {}
            Some(_) => return USAGE.to_owned(),
        }
        self.place_by_command(pos, state);
        format!("Changed the block at {}, {}, {}", pos.x, pos.y, pos.z)
    }

    /// Puts `state` at `pos` the way a command does: the old block's contents go, the new
    /// block's come, and neighbours are told.
    fn place_by_command(&mut self, pos: BlockPos, state: u16) {
        self.remove_block_entity(pos);
        self.set_block_updating(pos, state);
        if let Some(entity) = BlockEntity::for_block(state) {
            self.block_entities.insert(pos, entity);
        }
    }

    /// Breaks a block with its drops and effect, as `destroy` does.
    fn break_block_for_command(&mut self, pos: BlockPos, old: u16) {
        self.broadcast(
            Writer::packet(clientbound::LEVEL_EVENT)
                .i32(2001)
                .position(pos)
                .i32(i32::from(old))
                .bool(false),
            None,
        );
        self.pop_block(pos, old);
    }

    /// `/fill <x1> <y1> <z1> <x2> <y2> <z2> <block> [replace|destroy|keep|hollow|outline]`.
    fn fill_command(&mut self, src: &Source, args: &[&str]) -> String {
        const USAGE: &str = "Usage: /fill <x1> <y1> <z1> <x2> <y2> <z2> <block> [replace|destroy|keep|hollow|outline]";
        let (Some(a), Some(b), Some(spec)) = (
            args.get(..3).and_then(|w| src.block(w)),
            args.get(3..6).and_then(|w| src.block(w)),
            args.get(6),
        ) else {
            return USAGE.to_owned();
        };
        let state = match parse_block(spec) {
            Ok(state) => state,
            Err(e) => return e,
        };
        let mode = args.get(7).copied().unwrap_or("replace");
        if !matches!(mode, "replace" | "destroy" | "keep" | "hollow" | "outline") {
            return USAGE.to_owned();
        }
        let (min, max) = (
            BlockPos::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z)),
            BlockPos::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z)),
        );
        let volume = i64::from(max.x - min.x + 1)
            * i64::from(max.y - min.y + 1)
            * i64::from(max.z - min.z + 1);
        let limit = crate::rules::int("max_block_modifications").max(0);
        let limit = if limit == 0 {
            FILL_LIMIT_DEFAULT
        } else {
            limit
        };
        if volume > i64::from(limit) {
            return format!(
                "Too many blocks in the specified area (maximum {limit}, specified {volume})"
            );
        }
        // Everything must be loaded before anything changes.
        for x in min.x..=max.x {
            for z in min.z..=max.z {
                for y in [min.y, max.y] {
                    if self.loaded_block(BlockPos::new(x, y, z)).is_none() {
                        return "That position is not loaded".to_owned();
                    }
                }
            }
        }
        let edge = |p: BlockPos| {
            p.x == min.x
                || p.x == max.x
                || p.y == min.y
                || p.y == max.y
                || p.z == min.z
                || p.z == max.z
        };
        let mut changed = 0;
        for x in min.x..=max.x {
            for y in min.y..=max.y {
                for z in min.z..=max.z {
                    let pos = BlockPos::new(x, y, z);
                    let Some(old) = self.loaded_block(pos) else {
                        continue;
                    };
                    let target = match mode {
                        "hollow" if !edge(pos) => block::AIR,
                        "outline" if !edge(pos) => continue,
                        "keep" if !is_air(old) => continue,
                        _ => state,
                    };
                    if old == target {
                        continue;
                    }
                    if mode == "destroy" {
                        self.break_block_for_command(pos, old);
                    }
                    self.place_by_command(pos, target);
                    changed += 1;
                }
            }
        }
        if changed == 0 {
            "No blocks were filled".to_owned()
        } else {
            format!("{changed} blocks were filled")
        }
    }

    /// `/clone <begin> <end> <destination> [replace|masked] [normal|force|move]`: copies a
    /// box of blocks, with what chests, signs and other block entities hold.
    fn clone_command(&mut self, src: &Source, args: &[&str]) -> String {
        const USAGE: &str =
            "Usage: /clone <x1 y1 z1> <x2 y2 z2> <x y z> [replace|masked] [normal|force|move]";
        let (Some(a), Some(b), Some(to)) = (
            args.get(..3).and_then(|w| src.block(w)),
            args.get(3..6).and_then(|w| src.block(w)),
            args.get(6..9).and_then(|w| src.block(w)),
        ) else {
            return USAGE.to_owned();
        };
        let mut masked = false;
        let mut overlap = "normal";
        for word in &args[9..] {
            match *word {
                "replace" => masked = false,
                "masked" => masked = true,
                "normal" | "force" | "move" => overlap = word,
                _ => return USAGE.to_owned(),
            }
        }
        let (min, max) = (
            BlockPos::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z)),
            BlockPos::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z)),
        );
        let size = (max.x - min.x, max.y - min.y, max.z - min.z);
        let volume = i64::from(size.0 + 1) * i64::from(size.1 + 1) * i64::from(size.2 + 1);
        let limit = crate::rules::int("max_block_modifications").max(0);
        let limit = if limit == 0 {
            FILL_LIMIT_DEFAULT
        } else {
            limit
        };
        if volume > i64::from(limit) {
            return format!(
                "Too many blocks in the specified area (maximum {limit}, specified {volume})"
            );
        }
        let end = BlockPos::new(to.x + size.0, to.y + size.1, to.z + size.2);
        let overlaps = to.x <= max.x
            && end.x >= min.x
            && to.y <= max.y
            && end.y >= min.y
            && to.z <= max.z
            && end.z >= min.z;
        if overlaps && overlap == "normal" {
            return "Source and destination can not overlap".to_owned();
        }
        // Copy everything first, so overlapping boxes work.
        let mut blocks = Vec::new();
        for x in 0..=size.0 {
            for y in 0..=size.1 {
                for z in 0..=size.2 {
                    let from = BlockPos::new(min.x + x, min.y + y, min.z + z);
                    let at = BlockPos::new(to.x + x, to.y + y, to.z + z);
                    let (Some(state), Some(_)) = (self.loaded_block(from), self.loaded_block(at))
                    else {
                        return "That position is not loaded".to_owned();
                    };
                    // Block entities go along as their saved form, placed at the copy.
                    let held = self.block_entities.get(&from).map(|e| e.to_nbt(at));
                    blocks.push((from, at, state, held));
                }
            }
        }
        let in_destination = |p: BlockPos| {
            p.x >= to.x
                && p.x <= end.x
                && p.y >= to.y
                && p.y <= end.y
                && p.z >= to.z
                && p.z <= end.z
        };
        if overlap == "move" {
            for (from, _, state, _) in &blocks {
                if !is_air(*state) && !in_destination(*from) {
                    // Moved, not dropped: what it held goes with the copy.
                    self.block_entities.remove(from);
                    self.place_by_command(*from, block::AIR);
                }
            }
        }
        let mut changed = 0;
        for (_, at, state, held) in &blocks {
            let (at, state) = (*at, *state);
            if masked && is_air(state) {
                continue;
            }
            if self.loaded_block(at) != Some(state) || held.is_some() {
                self.place_by_command(at, state);
            }
            if let Some((_, entity)) = held.as_ref().and_then(BlockEntity::from_nbt) {
                self.block_entities.insert(at, entity);
            }
            changed += 1;
        }
        if changed == 0 {
            "No blocks were cloned".to_owned()
        } else {
            format!("{changed} blocks were cloned")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    fn world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-commands-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        let (mut w, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        for cx in -1..=1 {
            for cz in -1..=1 {
                w.chunk(cx, cz);
            }
        }
        w
    }

    fn join(w: &mut World, name: &str, at: [f64; 3]) -> i32 {
        let (out, _frames) = mpsc::channel(100_000);
        std::mem::forget(_frames);
        let id = next_entity_id();
        let profile = Profile {
            name: name.to_owned(),
            uuid: id as u128,
            properties: Vec::new(),
        };
        w.players.insert(id, Player::new(profile, out, at));
        id
    }

    fn run(w: &mut World, id: i32, line: &str) -> String {
        let words = super::super::selectors::split_words(line);
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let src = w.source_of(id).unwrap();
        w.run_line(&src, &words)
    }

    fn pick(w: &mut World, id: i32, word: &str) -> Result<Vec<i32>, String> {
        let src = w.source_of(id).unwrap();
        let selector = super::super::selectors::Selector::parse(word)?;
        w.choose(&src, &selector).map(|c| c.here)
    }

    #[test]
    fn selectors_pick_players() {
        let mut w = world();
        let a = join(&mut w, "Alice", [0.5, -60.0, 0.5]);
        let b = join(&mut w, "Bob", [10.5, -60.0, 0.5]);
        assert_eq!(pick(&mut w, a, "@s"), Ok(vec![a]));
        assert_eq!(pick(&mut w, a, "bob"), Ok(vec![b]));
        assert_eq!(pick(&mut w, a, "@p"), Ok(vec![a]));
        assert_eq!(pick(&mut w, b, "@p"), Ok(vec![b]));
        let all = pick(&mut w, a, "@a").unwrap();
        assert_eq!(all.len(), 2);
        assert!(pick(&mut w, a, "Nobody").is_err());
        assert!(pick(&mut w, a, "@x").is_err());
    }

    #[test]
    fn players_are_given_cleared_killed_and_moved() {
        let mut w = world();
        let a = join(&mut w, "Alice", [0.5, -60.0, 0.5]);
        let b = join(&mut w, "Bob", [10.5, -60.0, 0.5]);
        assert!(run(&mut w, a, "give Bob diamond 5").contains("Gave 5"));
        let diamond = ItemInfo::id_of("minecraft:diamond").unwrap();
        let count = |w: &World, id: i32| -> i32 {
            w.players[&id]
                .inventory
                .slots
                .iter()
                .filter(|s| s.item == diamond)
                .map(|s| s.count)
                .sum()
        };
        assert_eq!(count(&w, b), 5);
        // Without a name it is for oneself.
        assert!(run(&mut w, a, "give diamond 5").contains("to Alice"));
        assert_eq!(count(&w, a), 5);
        // Counting and clearing.
        assert!(run(&mut w, a, "clear Bob diamond 0").contains("Found 5"));
        assert_eq!(count(&w, b), 5);
        assert!(run(&mut w, a, "clear Bob diamond 2").contains("Removed 2"));
        assert_eq!(count(&w, b), 3);
        assert!(run(&mut w, a, "clear Bob").contains("Removed 3"));
        assert_eq!(count(&w, b), 0);
        assert!(run(&mut w, a, "clear Bob").contains("No items"));
        // Teleporting a player to another.
        run(&mut w, a, "tp Bob Alice");
        assert!((w.players[&b].pos[0] - 0.5).abs() < 1e-9);
        assert!(run(&mut w, a, "tp 1 2 3").contains("1.5, 2.0, 3.5"));
        // Killing.
        assert!(run(&mut w, a, "kill Bob").contains("Killed Bob"));
        assert!(!w.players[&b].alive);
        assert!(run(&mut w, a, "gamemode creative Alice").contains("game mode"));
        assert_eq!(w.players[&a].mode, GAME_MODE_CREATIVE);
    }

    #[test]
    fn blocks_are_set_and_filled() {
        let mut w = world();
        let a = join(&mut w, "Alice", [0.5, -60.0, 0.5]);
        assert!(run(&mut w, a, "setblock 3 -60 3 stone").contains("Changed"));
        assert_eq!(w.block(BlockPos::new(3, -60, 3)), block::STONE);
        assert!(run(
            &mut w,
            a,
            "setblock ~2 ~ ~ oak_stairs[facing=north,half=top]"
        )
        .contains("Changed"));
        let stairs = w.block(BlockPos::new(2, -60, 0));
        assert_eq!(crate::blocks::prop(stairs, "facing"), Some("north"));
        assert_eq!(crate::blocks::prop(stairs, "half"), Some("top"));
        assert!(run(&mut w, a, "setblock 3 -60 3 dirt keep").contains("Could not"));
        assert!(run(&mut w, a, "setblock 3 -60 3 nonsense").contains("Unknown block"));
        assert!(run(&mut w, a, "setblock 3 -60 3 oak_stairs[facing=up]").contains("not a value"));
        // A hollow box: only its shell is made.
        assert!(run(&mut w, a, "fill 5 -60 5 9 -56 9 glass hollow").contains("blocks were filled"));
        assert_eq!(
            BlockInfo::of(w.block(BlockPos::new(5, -60, 5))).name,
            "minecraft:glass"
        );
        assert!(is_air(w.block(BlockPos::new(7, -58, 7))));
        // Too much at once.
        assert!(run(&mut w, a, "fill 0 -60 0 100 100 100 stone").contains("Too many blocks"));
        // Outside what is loaded.
        assert!(run(&mut w, a, "fill 1000 -60 1000 1001 -60 1001 stone").contains("not loaded"));
    }

    #[test]
    fn enchanting_the_item_in_hand() {
        let mut w = world();
        let a = join(&mut w, "Alice", [0.5, -60.0, 0.5]);
        assert!(run(&mut w, a, "enchant Alice sharpness 3").contains("Nothing changed"));
        let sword = ItemInfo::id_of("minecraft:diamond_sword").unwrap();
        let slot = HOTBAR + w.players[&a].held;
        w.players.get_mut(&a).unwrap().inventory.slots[slot] = Stack::new(sword, 1);
        assert!(run(&mut w, a, "enchant Alice sharpness 3").contains("Applied"));
        assert_eq!(
            w.players[&a].inventory.slots[slot]
                .enchants
                .level_of("minecraft:sharpness"),
            3
        );
        assert!(run(&mut w, a, "enchant sharpness 9").contains("does not support level 9"));
        assert!(run(&mut w, a, "enchant Alice nonsense").contains("Unknown enchantment"));
        // Smite does not go with sharpness.
        assert!(run(&mut w, a, "enchant Alice smite 1").contains("Nothing changed"));
    }

    #[test]
    fn talking_and_the_world_spawn() {
        let mut w = world();
        let a = join(&mut w, "Alice", [0.5, -60.0, 0.5]);
        let _b = join(&mut w, "Bob", [10.5, -60.0, 0.5]);
        assert!(run(&mut w, a, "msg Bob hello there").contains("You whisper to Bob: hello there"));
        assert!(run(&mut w, a, "msg Nobody hi").contains("No player"));
        assert_eq!(run(&mut w, a, "me waves"), "");
        assert!(run(&mut w, a, "seed").starts_with("Seed: ["));
        assert!(run(&mut w, a, "setworldspawn 4 -60 4").contains("4, -60, 4"));
        assert_eq!(w.spawn, [4.5, -60.0, 4.5]);
    }
}

#[cfg(test)]
mod title_tests {
    use super::*;

    #[test]
    fn title_text_takes_words_quotes_and_json() {
        assert_eq!(title_text(&["Hello", "there"]), "Hello there");
        assert_eq!(title_text(&["\"Quoted", "words\""]), "Quoted words");
        assert_eq!(
            title_text(&["{\"text\":\"Json\",\"color\":\"red\"}"]),
            "Json"
        );
    }
}

#[cfg(test)]
mod spawnpoint_tests {
    use super::*;
    use crate::connection::Profile;

    #[test]
    fn spawnpoint_sets_a_respawn_that_needs_no_bed() {
        let dir = std::env::temp_dir().join(format!("levitas-sp-{}", std::process::id()));
        let (mut w, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let profile = Profile {
            uuid: 3,
            name: "Homer".to_owned(),
            properties: Vec::new(),
        };
        w.players
            .insert(1, Player::new(profile, tx, [0.5, -60.0, 0.5]));
        let src = w.source_of(1).unwrap();
        let said = w.run_line(&src, &["spawnpoint", "Homer", "10", "-60", "12"]);
        assert!(said.contains("10, -60, 12"), "{said}");
        let at = w.respawn_spot(1, true).unwrap().pos;
        assert_eq!(at, [10.5, -60.0, 12.5]);
        // It survives saving and loading.
        let nbt = w.players[&1].to_nbt();
        let mut p = Player::new(
            Profile {
                uuid: 3,
                name: "Homer".to_owned(),
                properties: Vec::new(),
            },
            tokio::sync::mpsc::channel(1).0,
            [0.0; 3],
        );
        p.load_nbt(&nbt);
        assert!(p.respawn_forced);
        assert_eq!(p.respawn, Some(BlockPos::new(10, -60, 12)));
    }
}

#[cfg(test)]
mod clone_tests {
    use super::*;
    use crate::connection::Profile;

    #[test]
    fn clone_copies_moves_and_refuses_to_overlap() {
        let dir = std::env::temp_dir().join(format!("levitas-clone-{}", std::process::id()));
        let (mut w, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        w.chunk(0, 0);
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let profile = Profile {
            uuid: 4,
            name: "Cloner".to_owned(),
            properties: Vec::new(),
        };
        w.players
            .insert(1, Player::new(profile, tx, [0.5, -60.0, 0.5]));
        for x in 0..3 {
            w.set_block(BlockPos::new(x, -55, 0), block::STONE);
        }
        w.set_block(BlockPos::new(1, -55, 1), block::GOLD_BLOCK);
        let said = w.clone_command(
            &w.source_of(1).unwrap(),
            &["0", "-55", "0", "2", "-55", "1", "5", "-55", "5"],
        );
        assert_eq!(said, "6 blocks were cloned");
        assert_eq!(w.block(BlockPos::new(6, -55, 6)), block::GOLD_BLOCK);
        assert_eq!(w.block(BlockPos::new(5, -55, 5)), block::STONE);
        let overlap = w.clone_command(
            &w.source_of(1).unwrap(),
            &["0", "-55", "0", "2", "-55", "1", "1", "-55", "0"],
        );
        assert!(overlap.contains("overlap"), "{overlap}");
        // Move leaves air behind.
        w.clone_command(
            &w.source_of(1).unwrap(),
            &[
                "0", "-55", "0", "2", "-55", "1", "0", "-55", "8", "masked", "move",
            ],
        );
        assert_eq!(w.block(BlockPos::new(1, -55, 9)), block::GOLD_BLOCK);
        assert!(is_air(w.block(BlockPos::new(1, -55, 1))));
        assert!(is_air(w.block(BlockPos::new(0, -55, 0))));
        // A chest's contents are copied, and go along when it is moved.
        let chest = BlockPos::new(3, -55, 3);
        w.place_by_command(chest, block::CHEST);
        let diamond = ItemInfo::id_of("minecraft:diamond").unwrap();
        w.block_entities.get_mut(&chest).unwrap().items_mut()[0] = Stack::new(diamond, 5);
        w.clone_command(
            &w.source_of(1).unwrap(),
            &[
                "3", "-55", "3", "3", "-55", "3", "3", "-55", "12", "replace", "move",
            ],
        );
        let moved = BlockPos::new(3, -55, 12);
        assert_eq!(
            w.block_entities.get_mut(&moved).unwrap().items_mut()[0].count,
            5
        );
        assert!(!w.block_entities.contains_key(&chest));
    }
}
