//! Chat commands. A small built-in set until there is a command framework and plugins.
//!
//! The client learns the commands' syntax from a Brigadier command tree sent when a
//! player joins ([`command_tree`]); it uses it for tab completion and highlighting.

use levitas_registry::command_argument;

use super::dimension::Dimension;
use super::orders::Source;
use super::*;

const HELP: &str = "Commands: /advancement, /clear, /clone, /difficulty, /effect, /enchant, \
                    /execute, /fill, /gamemode, /gamerule, /give, /help, /kick, /kill, /list, \
                    /me, /msg, /playsound, /save-all, /say, /seed, /setblock, /setworldspawn, \
                    /spawnpoint, /summon, /tellraw, /time, /title, /tp, /weather, /worldborder, /xp";

impl World {
    /// A command a player typed.
    pub(super) fn command(&mut self, id: i32, command: &str) {
        let words = super::selectors::split_words(command);
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let Some(src) = self.source_of(id) else {
            return;
        };
        let first = words.first().copied().unwrap_or("");
        if !self.players[&id].op && !admin::EVERYONE.contains(&first) {
            self.send(
                id,
                system_chat("You do not have permission to use this command (ask an operator)"),
            );
            return;
        }
        // Selectors tell about players and entities anywhere.
        let whispers = matches!(first, "msg" | "tell" | "w");
        if whispers && !self.players[&id].op && words.get(1).is_some_and(|w| w.starts_with('@')) {
            self.send(id, system_chat("Selector not allowed"));
            return;
        }
        let reply = self.run_line(&src, &words);
        info!("{} ran /{command}: {reply}", src.name);
        self.tell(&src.reply, &reply);
    }

    /// Runs a command for a source in this dimension. Returns what to tell them, if that
    /// is known by now: other dimensions may have to answer first.
    pub(super) fn run_line(&mut self, src: &Source, words: &[&str]) -> String {
        // The console may write the slash, and `/execute ... run` too.
        let first = words.first().map_or("", |w| w.trim_start_matches('/'));
        let mut words = words.to_vec();
        if let Some(w) = words.first_mut() {
            *w = first;
        }
        if let Some(reply) = self.admin_command(&words, src) {
            return reply;
        }
        if let Some(reply) = self.order_command(src, &words) {
            return reply;
        }
        if let Some(reply) = self.extra_command(src, &words) {
            return reply;
        }
        let args = &words[words.len().min(1)..];
        match first {
            "time" => self.time_command(args.first().copied(), args.get(1).copied()),
            // There is one weather, the overworld's.
            "weather" if self.dimension != Dimension::Overworld => {
                let mut src = src.clone();
                src.dimension = Dimension::Overworld;
                self.relay(src, &words, None)
            }
            "worldborder" => self.worldborder_command(src, args),
            "weather" => match args {
                [kind, rest @ ..] => {
                    let ticks = rest
                        .first()
                        .and_then(|s| s.parse::<i32>().ok())
                        .map(|s| s.saturating_mul(20));
                    if self.set_weather(kind, ticks) {
                        format!("Set the weather to {kind}")
                    } else {
                        "Usage: /weather <clear|rain|thunder> [seconds]".to_owned()
                    }
                }
                [] => "Usage: /weather <clear|rain|thunder> [seconds]".to_owned(),
            },
            "summon" => match args {
                [mob, at @ ..] => {
                    let pos = match at {
                        [] => Some(src.pos),
                        at => src.coordinates(at),
                    };
                    match pos {
                        Some(pos) => self.summon(pos, mob),
                        None => "Usage: /summon <mob> [x y z]".to_owned(),
                    }
                }
                [] => format!("Usage: /summon <{}>", mobs::summonable().join("|")),
            },
            "execute" => self.execute_command(src, args),
            "help" => HELP.to_owned(),
            _ => format!("Unknown command: /{}. {HELP}", words.join(" ")),
        }
    }

    fn time_command(&mut self, action: Option<&str>, value: Option<&str>) -> String {
        const USAGE: &str =
            "Usage: /time <set|add> <ticks|day|noon|night|midnight> or /time query daytime";
        let named = |v: &str| match v {
            "day" => Some(1_000),
            "noon" => Some(6_000),
            "night" => Some(13_000),
            "midnight" => Some(18_000),
            other => other.parse::<i64>().ok(),
        };
        if self.dimension == Dimension::Nether {
            return format!("{} has no clock", self.dimension.name());
        }
        match (action, value.and_then(named)) {
            (Some("set"), Some(time)) => {
                // Like vanilla, setting the time keeps the day count.
                let day = self.day_time - self.day_time.rem_euclid(time::DAY_TICKS);
                self.day_time = day + time.rem_euclid(time::DAY_TICKS);
            }
            (Some("add"), Some(ticks)) => self.day_time += ticks,
            (Some("query"), _) => {
                let value = match value {
                    Some("gametime") => self.tick as i64,
                    Some("day") => self.day_time.div_euclid(time::DAY_TICKS),
                    _ => self.day_time.rem_euclid(time::DAY_TICKS),
                };
                return format!("The time is {value}");
            }
            _ => return USAGE.to_owned(),
        }
        self.broadcast(self.time_packet(), None);
        self.share_time();
        format!(
            "Set the time to {}",
            self.day_time.rem_euclid(time::DAY_TICKS)
        )
    }

    /// Changes a player's game mode, which every client is told.
    pub(super) fn set_game_mode(&mut self, id: i32, mode: u8) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        p.mode = mode;
        p.fall_distance = 0.0;
        let uuid = p.profile.uuid;
        self.send(
            id,
            Writer::packet(clientbound::GAME_EVENT)
                .u8(GAME_EVENT_CHANGE_GAME_MODE)
                .f32(f32::from(mode)),
        );
        self.tab.set_mode(uuid, mode);
        self.announce(
            Writer::packet(clientbound::PLAYER_INFO_UPDATE)
                .u8(PLAYER_INFO_UPDATE_GAME_MODE)
                .varint(1)
                .uuid(uuid)
                .varint(i32::from(mode)),
        );
    }
}

/// One node of a Brigadier command tree.
enum Node {
    Root,
    Literal(&'static str),
    /// An argument: its name, parser ID and parser properties.
    Argument(&'static str, i32, Vec<u8>),
}

struct TreeNode {
    node: Node,
    executable: bool,
    children: Vec<usize>,
    redirect: Option<usize>,
}

/// Entity arguments: only one, or only players.
const SINGLE: u8 = 1;
const PLAYERS: u8 = 2;

/// Builds a command tree, nodes listed parents first.
#[derive(Default)]
struct Tree {
    nodes: Vec<TreeNode>,
}

impl Tree {
    fn add(&mut self, parent: Option<usize>, node: Node, executable: bool) -> usize {
        let index = self.nodes.len();
        self.nodes.push(TreeNode {
            node,
            executable,
            children: Vec::new(),
            redirect: None,
        });
        if let Some(parent) = parent {
            self.nodes[parent].children.push(index);
        }
        index
    }

    fn literal(&mut self, parent: usize, name: &'static str, executable: bool) -> usize {
        self.add(Some(parent), Node::Literal(name), executable)
    }

    fn argument(
        &mut self,
        parent: usize,
        name: &'static str,
        parser: i32,
        props: Vec<u8>,
    ) -> usize {
        self.add(Some(parent), Node::Argument(name, parser, props), true)
    }

    fn packet(&self) -> Writer {
        const ROOT: u8 = 0;
        const LITERAL: u8 = 1;
        const ARGUMENT: u8 = 2;
        const EXECUTABLE: u8 = 0x04;
        const REDIRECT: u8 = 0x08;
        let mut packet = Writer::packet(clientbound::COMMANDS).varint(self.nodes.len() as i32);
        for n in &self.nodes {
            let kind = match n.node {
                Node::Root => ROOT,
                Node::Literal(_) => LITERAL,
                Node::Argument(..) => ARGUMENT,
            };
            let mut flags = kind;
            if n.executable {
                flags |= EXECUTABLE;
            }
            if n.redirect.is_some() {
                flags |= REDIRECT;
            }
            packet = packet.u8(flags).varint(n.children.len() as i32);
            for &child in &n.children {
                packet = packet.varint(child as i32);
            }
            if let Some(target) = n.redirect {
                packet = packet.varint(target as i32);
            }
            packet = match &n.node {
                Node::Root => packet,
                Node::Literal(name) => packet.string(name),
                Node::Argument(name, parser, props) => {
                    packet.string(name).varint(*parser).bytes(props)
                }
            };
        }
        packet.varint(0) // the root is node 0
    }
}

/// Properties of a `brigadier:integer` argument with a minimum.
fn at_least(min: i32) -> Vec<u8> {
    let mut props = vec![0x01];
    props.extend_from_slice(&min.to_be_bytes());
    props
}

/// The syntax of every command, for the client's tab completion.
/// The commands a player may use, for their client's tab completion: everything for
/// operators, only `/help` and `/list` for others.
pub(super) fn command_tree(op: bool) -> Writer {
    let integer = command_argument::BRIGADIER_INTEGER;
    let word = command_argument::BRIGADIER_STRING;
    let mut t = Tree::default();
    let root = t.add(None, Node::Root, false);
    t.literal(root, "help", true);
    t.literal(root, "list", true);
    for name in ["msg", "tell", "w"] {
        let node = t.literal(root, name, false);
        let target = t.argument(node, "targets", command_argument::ENTITY, vec![PLAYERS]);
        t.argument(target, "message", command_argument::MESSAGE, Vec::new());
    }
    let me = t.literal(root, "me", false);
    t.argument(me, "action", command_argument::MESSAGE, Vec::new());
    if !op {
        return t.packet();
    }
    let player = |t: &mut Tree, parent: usize| {
        t.argument(parent, "targets", command_argument::ENTITY, vec![PLAYERS])
    };
    let entities = |t: &mut Tree, parent: usize| {
        t.argument(parent, "targets", command_argument::ENTITY, vec![0])
    };

    // Running the server.
    for name in ["op", "deop", "pardon"] {
        let node = t.literal(root, name, false);
        t.argument(node, "player", word, vec![0]); // a single word
    }
    for name in ["ban", "kick"] {
        let node = t.literal(root, name, false);
        let player = t.argument(node, "player", word, vec![0]);
        t.argument(player, "reason", word, vec![2]); // the rest of the line
    }
    let whitelist = t.literal(root, "whitelist", false);
    for name in ["on", "off", "list"] {
        t.literal(whitelist, name, true);
    }
    for name in ["add", "remove"] {
        let node = t.literal(whitelist, name, false);
        t.argument(node, "player", word, vec![0]);
    }
    let say = t.literal(root, "say", false);
    t.argument(say, "message", word, vec![2]);

    let gamemode = t.literal(root, "gamemode", false);
    for mode in ["survival", "creative"] {
        let node = t.literal(gamemode, mode, true);
        player(&mut t, node);
    }
    let gm = t.literal(root, "gm", false);
    t.nodes[gm].redirect = Some(gamemode);

    let give = t.literal(root, "give", false);
    let item = t.argument(give, "item", command_argument::ITEM_STACK, Vec::new());
    t.argument(item, "count", integer, at_least(1));
    let who = player(&mut t, give);
    let item = t.argument(who, "item", command_argument::ITEM_STACK, Vec::new());
    t.argument(item, "count", integer, at_least(1));

    let kill = t.literal(root, "kill", true);
    entities(&mut t, kill);
    let clear = t.literal(root, "clear", true);
    let who = player(&mut t, clear);
    let item = t.argument(who, "item", command_argument::ITEM_PREDICATE, Vec::new());
    t.argument(item, "maxCount", integer, at_least(0));

    let pos = |t: &mut Tree, parent: usize, name: &'static str| {
        t.argument(parent, name, command_argument::BLOCK_POS, Vec::new())
    };
    let setblock = t.literal(root, "setblock", false);
    let at = pos(&mut t, setblock, "pos");
    let block = t.argument(at, "block", command_argument::BLOCK_STATE, Vec::new());
    for mode in ["destroy", "keep", "replace"] {
        t.literal(block, mode, true);
    }
    let fill = t.literal(root, "fill", false);
    let from = pos(&mut t, fill, "from");
    let to = pos(&mut t, from, "to");
    let block = t.argument(to, "block", command_argument::BLOCK_STATE, Vec::new());
    for mode in ["replace", "destroy", "keep", "hollow", "outline"] {
        t.literal(block, mode, true);
    }
    let clone = t.literal(root, "clone", false);
    let from = pos(&mut t, clone, "begin");
    let to = pos(&mut t, from, "end");
    let dest = pos(&mut t, to, "destination");
    for mask in ["replace", "masked"] {
        let node = t.literal(dest, mask, true);
        for mode in ["normal", "force", "move"] {
            t.literal(node, mode, true);
        }
    }
    let enchant = t.literal(root, "enchant", false);
    let who = player(&mut t, enchant);
    let mut registry = vec![b"minecraft:enchantment".len() as u8];
    registry.extend_from_slice(b"minecraft:enchantment");
    let which = t.argument(who, "enchantment", command_argument::RESOURCE, registry);
    t.argument(which, "level", integer, at_least(1));
    let spawnpoint = t.literal(root, "spawnpoint", true);
    let who = player(&mut t, spawnpoint);
    pos(&mut t, who, "pos");
    let playsound = t.literal(root, "playsound", false);
    let sound = t.argument(playsound, "sound", word, vec![0]);
    let source = t.argument(sound, "source", word, vec![0]);
    let who = player(&mut t, source);
    let at = pos(&mut t, who, "pos");
    let volume = t.argument(at, "volume", command_argument::BRIGADIER_FLOAT, vec![0]);
    t.argument(volume, "pitch", command_argument::BRIGADIER_FLOAT, vec![0]);
    let tellraw = t.literal(root, "tellraw", false);
    let who = player(&mut t, tellraw);
    t.argument(who, "message", command_argument::MESSAGE, Vec::new());
    let title = t.literal(root, "title", false);
    let who = player(&mut t, title);
    for name in ["title", "subtitle", "actionbar"] {
        let kind = t.literal(who, name, false);
        t.argument(kind, "title", command_argument::MESSAGE, Vec::new());
    }
    t.literal(who, "clear", true);
    t.literal(who, "reset", true);
    let times = t.literal(who, "times", false);
    let fade_in = t.argument(times, "fadeIn", integer, at_least(0));
    let stay = t.argument(fade_in, "stay", integer, at_least(0));
    t.argument(stay, "fadeOut", integer, at_least(0));
    let spawn = t.literal(root, "setworldspawn", true);
    pos(&mut t, spawn, "pos");
    t.literal(root, "seed", true);
    t.literal(root, "save-all", true);
    let summon = t.literal(root, "summon", false);
    for mob in mobs::summonable() {
        t.literal(summon, mob, true);
    }
    let time = t.literal(root, "time", false);
    let set = t.literal(time, "set", false);
    for name in ["day", "noon", "night", "midnight"] {
        t.literal(set, name, true);
    }
    t.argument(set, "time", integer, at_least(0));
    let add = t.literal(time, "add", false);
    t.argument(add, "time", integer, at_least(0));
    let query = t.literal(time, "query", false);
    for name in ["daytime", "gametime", "day"] {
        t.literal(query, name, true);
    }

    for name in ["xp", "experience"] {
        let xp = t.literal(root, name, false);
        let add = t.literal(xp, "add", false);
        let amount = t.argument(add, "amount", integer, at_least(0));
        for unit in ["points", "levels"] {
            t.literal(amount, unit, true);
        }
        for what in ["add", "set"] {
            let node = if what == "add" {
                add
            } else {
                t.literal(xp, what, false)
            };
            let who = player(&mut t, node);
            let amount = t.argument(who, "amount", integer, at_least(0));
            for unit in ["points", "levels"] {
                t.literal(amount, unit, true);
            }
        }
        let query = t.literal(xp, "query", true);
        let who = t.argument(
            query,
            "target",
            command_argument::ENTITY,
            vec![SINGLE | PLAYERS],
        );
        for unit in ["points", "levels"] {
            t.literal(who, unit, true);
        }
    }

    let effect = t.literal(root, "effect", false);
    let give = t.literal(effect, "give", false);
    let mut registry = Vec::new();
    let name = b"minecraft:mob_effect";
    registry.push(name.len() as u8);
    registry.extend_from_slice(name);
    let which = t.argument(give, "effect", command_argument::RESOURCE, registry.clone());
    let seconds = t.argument(which, "seconds", integer, at_least(1));
    t.literal(which, "infinite", true);
    t.argument(seconds, "amplifier", integer, at_least(0));
    let who = player(&mut t, give);
    let which = t.argument(who, "effect", command_argument::RESOURCE, registry.clone());
    let seconds = t.argument(which, "seconds", integer, at_least(1));
    let infinite = t.literal(which, "infinite", true);
    t.argument(infinite, "amplifier", integer, at_least(0));
    t.argument(seconds, "amplifier", integer, at_least(0));
    let clear = t.literal(effect, "clear", true);
    t.argument(
        clear,
        "effect",
        command_argument::RESOURCE,
        registry.clone(),
    );
    let who = player(&mut t, clear);
    t.argument(who, "effect", command_argument::RESOURCE, registry);

    for name in ["tp", "teleport"] {
        let tp = t.literal(root, name, false);
        t.argument(tp, "location", command_argument::VEC3, Vec::new());
        t.argument(tp, "destination", command_argument::ENTITY, vec![SINGLE]);
        let who = entities(&mut t, tp);
        t.argument(who, "destination", command_argument::ENTITY, vec![SINGLE]);
        let at = t.argument(who, "location", command_argument::VEC3, Vec::new());
        t.argument(at, "rotation", command_argument::ROTATION, Vec::new());
        let facing = t.literal(at, "facing", false);
        t.argument(facing, "facingLocation", command_argument::VEC3, Vec::new());
        let entity = t.literal(facing, "entity", false);
        t.argument(
            entity,
            "facingEntity",
            command_argument::ENTITY,
            vec![SINGLE],
        );
    }
    let advancement = t.literal(root, "advancement", false);
    for what in ["grant", "revoke"] {
        let node = t.literal(advancement, what, false);
        let who = player(&mut t, node);
        t.literal(who, "everything", true);
        let only = t.literal(who, "only", false);
        let name = command_argument::RESOURCE_LOCATION;
        let one = t.argument(only, "advancement", name, Vec::new());
        // The rest of the line, as the names of some criteria are not single words.
        t.argument(one, "criterion", word, vec![2]);
        for branch in ["from", "through", "until"] {
            let node = t.literal(who, branch, false);
            t.argument(node, "advancement", name, Vec::new());
        }
    }
    let recipe = t.literal(root, "recipe", false);
    for what in ["give", "take"] {
        let node = t.literal(recipe, what, false);
        let who = player(&mut t, node);
        t.literal(who, "*", true);
        let name = command_argument::RESOURCE_LOCATION;
        t.argument(who, "recipe", name, Vec::new());
    }
    execute_tree(&mut t, root);

    let gamerule = t.literal(root, "gamerule", false);
    for rule in crate::rules::names() {
        let node = t.literal(gamerule, rule, true);
        t.argument(node, "value", word, vec![0]);
    }
    let difficulty = t.literal(root, "difficulty", true);
    for d in crate::rules::Difficulty::ALL {
        t.literal(difficulty, d.name(), true);
    }

    let weather = t.literal(root, "weather", false);
    for kind in ["clear", "rain", "thunder"] {
        let node = t.literal(weather, kind, true);
        t.argument(node, "duration", integer, at_least(0));
    }
    border_tree(&mut t, root);
    t.packet()
}

fn border_tree(t: &mut Tree, root: usize) {
    const DOUBLE: i32 = command_argument::BRIGADIER_DOUBLE;
    const TIME: i32 = command_argument::TIME;
    let no_time = || 0i32.to_be_bytes().to_vec();
    let border = t.literal(root, "worldborder", false);
    t.literal(border, "get", true);
    for what in ["add", "set"] {
        let node = t.literal(border, what, false);
        let distance = t.argument(node, "distance", DOUBLE, vec![0]);
        t.argument(distance, "time", TIME, no_time());
    }
    let center = t.literal(border, "center", false);
    t.argument(center, "pos", command_argument::VEC2, Vec::new());
    let damage = t.literal(border, "damage", false);
    for what in ["amount", "buffer"] {
        let node = t.literal(damage, what, false);
        t.argument(node, "value", DOUBLE, vec![0]);
    }
    let warning = t.literal(border, "warning", false);
    let distance = t.literal(warning, "distance", false);
    let integer = command_argument::BRIGADIER_INTEGER;
    t.argument(distance, "distance", integer, at_least(0));
    let time = t.literal(warning, "time", false);
    t.argument(time, "time", TIME, no_time());
}

/// The syntax of `/execute`: every part leads back to its start, until `run` leads to
/// any command.
fn execute_tree(t: &mut Tree, root: usize) {
    let execute = t.literal(root, "execute", false);
    let run = t.literal(execute, "run", false);
    t.nodes[run].redirect = Some(root);
    // Adds an argument with which the command goes on.
    let last = |t: &mut Tree, parent: usize, name: &'static str, parser: i32, props: Vec<u8>| {
        let node = t.argument(parent, name, parser, props);
        t.nodes[node].executable = false;
        t.nodes[node].redirect = Some(execute);
        node
    };
    let within = t.literal(execute, "in", false);
    last(
        t,
        within,
        "dimension",
        command_argument::DIMENSION,
        Vec::new(),
    );
    for name in ["as", "at"] {
        let node = t.literal(execute, name, false);
        last(t, node, "targets", command_argument::ENTITY, vec![0]);
    }
    let positioned = t.literal(execute, "positioned", false);
    last(t, positioned, "pos", command_argument::VEC3, Vec::new());
    let rotated = t.literal(execute, "rotated", false);
    last(t, rotated, "rot", command_argument::ROTATION, Vec::new());
    for node in [positioned, rotated] {
        let of = t.literal(node, "as", false);
        last(t, of, "targets", command_argument::ENTITY, vec![0]);
    }
    let facing = t.literal(execute, "facing", false);
    last(t, facing, "pos", command_argument::VEC3, Vec::new());
    let entity = t.literal(facing, "entity", false);
    let who = t.argument(entity, "targets", command_argument::ENTITY, vec![0]);
    for anchor in ["eyes", "feet"] {
        let node = t.literal(who, anchor, false);
        t.nodes[node].redirect = Some(execute);
    }
    let align = t.literal(execute, "align", false);
    last(t, align, "axes", command_argument::SWIZZLE, Vec::new());
    for name in ["if", "unless"] {
        let test = t.literal(execute, name, false);
        let entity = t.literal(test, "entity", false);
        last(t, entity, "entities", command_argument::ENTITY, vec![0]);
        let dimension = t.literal(test, "dimension", false);
        last(
            t,
            dimension,
            "dimension",
            command_argument::DIMENSION,
            Vec::new(),
        );
        let loaded = t.literal(test, "loaded", false);
        last(t, loaded, "pos", command_argument::BLOCK_POS, Vec::new());
        let block = t.literal(test, "block", false);
        let at = t.argument(block, "pos", command_argument::BLOCK_POS, Vec::new());
        last(
            t,
            at,
            "block",
            command_argument::BLOCK_PREDICATE,
            Vec::new(),
        );
    }
}
