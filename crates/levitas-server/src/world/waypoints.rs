//! The locator bar and `/waypoint`, following the Minecraft Wiki (Locator Bar,
//! Commands/waypoint, and the Waypoint packet): each player is told where the others of
//! their dimension are, unless those hide.
//!
//! The further away someone is, the less a client is told: the block they are in while it
//! has that chunk, else the chunk, and beyond [`FAR`] blocks only the direction.

use levitas_nbt::{Compound, Tag};
use levitas_registry::{attribute, mob_effect};

use super::*;
use crate::text::COLORS;

/// From how far away only the direction is told.
const FAR: f64 = 332.0;
/// How much a direction changes before a client is told, in radians.
const TURN: f32 = 0.01;
/// Where an entity's icon is saved.
pub(super) const ICON: &str = "locator_bar_icon";
const DEFAULT_STYLE: &str = "minecraft:default";

/// What the colours of [`COLORS`] look like.
const LOOKS: [u32; 16] = [
    0x000000, 0x0000AA, 0x00AA00, 0x00AAAA, 0xAA0000, 0xAA00AA, 0xFFAA00, 0xAAAAAA, 0x555555,
    0x5555FF, 0x55FF55, 0x55FFFF, 0xFF5555, 0xFF55FF, 0xFFFF55, 0xFFFFFF,
];

/// The colour a name or six (or three) hexadecimal digits stand for.
pub(super) fn color_of(word: &str) -> Option<u32> {
    if let Some(i) = COLORS.iter().position(|c| *c == word) {
        return Some(LOOKS[i]);
    }
    let long: String = match word.len() {
        3 => word.chars().flat_map(|c| [c, c]).collect(),
        6 => word.to_owned(),
        _ => return None,
    };
    u32::from_str_radix(&long, 16).ok()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Place {
    Block(BlockPos),
    Chunk(i32, i32),
    Direction(f32),
}

impl Place {
    /// Whether `now` is worth telling where this was told before.
    fn differs(self, now: Place) -> bool {
        match (self, now) {
            (Place::Direction(a), Place::Direction(b)) => {
                let turn = (a - b).rem_euclid(std::f32::consts::TAU);
                turn.min(std::f32::consts::TAU - turn) > TURN
            }
            (a, b) => a != b,
        }
    }
}

/// The colour (the client picks one by the UUID if there is none) and the style.
type Icon = (Option<u32>, String);

/// What a client shows on its locator bar, by UUID.
pub(super) type Waypoints = HashMap<u128, (Icon, Place)>;

/// Something that shows up on the bars of others.
struct Transmitter {
    uuid: u128,
    pos: [f64; 3],
    range: f64,
    icon: Icon,
    spectator: bool,
}

fn packet(operation: i32, uuid: u128, icon: &Icon, place: Option<Place>) -> Writer {
    let w = Writer::packet(clientbound::WAYPOINT)
        .varint(operation)
        .bool(true)
        .uuid(uuid)
        .string(&icon.1)
        .bool(icon.0.is_some());
    let w = match icon.0 {
        Some(c) => w.bytes(&c.to_be_bytes()[1..]),
        None => w,
    };
    match place {
        None => w.varint(0),
        Some(Place::Block(p)) => w.varint(1).varint(p.x).varint(p.y).varint(p.z),
        Some(Place::Chunk(x, z)) => w.varint(2).varint(x).varint(z),
        Some(Place::Direction(a)) => w.varint(3).f32(a),
    }
}

impl World {
    /// The icon commands gave an entity.
    fn icon_data(&self, id: i32) -> Option<&Compound> {
        match self.players.get(&id) {
            Some(p) => p.saved_extra.compound(ICON),
            None => self.crossing.icons.get(&id),
        }
    }

    fn icon_of(&self, id: i32) -> Icon {
        let data = self.icon_data(id);
        let own = data.and_then(|c| c.int("color")).map(|c| c as u32);
        let of_team = || {
            let b = self.board.lock();
            let team = b.team_of.get(&self.holder(id)?)?;
            b.teams.get(team)?.color.map(|c| LOOKS[usize::from(c)])
        };
        let style = data
            .and_then(|c| c.str("style"))
            .and_then(crate::snbt::full_id);
        (
            own.or_else(of_team).map(|c| c & 0xFF_FFFF),
            style.unwrap_or(DEFAULT_STYLE.to_owned()),
        )
    }

    /// Changes the icon of a player, mob or armour stand. `false` for anything else.
    pub(super) fn change_icon(&mut self, id: i32, change: impl FnOnce(&mut Compound)) -> bool {
        let mut icon = self.icon_data(id).cloned().unwrap_or_default();
        change(&mut icon);
        if let Some(p) = self.players.get_mut(&id) {
            if icon.is_empty() {
                p.saved_extra.remove(ICON);
            } else {
                p.saved_extra.insert(ICON, icon);
            }
            return true;
        }
        if !self.mobs.contains_key(&id) && !self.armor_stands.contains_key(&id) {
            return false;
        }
        if icon.is_empty() {
            self.crossing.icons.remove(&id);
        } else {
            self.crossing.icons.insert(id, icon);
        }
        true
    }

    /// The mobs an attribute makes show up on locator bars, and how far.
    fn marked_mobs(&self) -> impl Iterator<Item = (i32, &mobs::Mob, f64)> {
        const RANGE: i32 = attribute::WAYPOINT_TRANSMIT_RANGE;
        self.mobs
            .iter()
            .filter(|(_, m)| m.attributes.touches(RANGE))
            .map(|(&id, m)| (id, m, m.attributes.apply(RANGE, 0.0, 0.0)))
            .filter(|(_, m, range)| *range > 0.0 && m.health > 0.0)
    }

    /// The entities with a waypoint: those that show up on bars, and those a command
    /// gave a colour. Each with its colour if it was given one.
    pub(super) fn tracked_waypoints(&self) -> Vec<(i32, Option<u32>)> {
        let mut all: Vec<i32> = self
            .players
            .iter()
            .filter(|(_, p)| p.attribute(attribute::WAYPOINT_TRANSMIT_RANGE, 6e7) > 0.0)
            .map(|(&id, _)| id)
            .chain(self.marked_mobs().map(|m| m.0))
            .chain(
                self.crossing
                    .icons
                    .iter()
                    .filter(|(id, c)| c.get("color").is_some() && self.entity(**id).is_some())
                    .map(|(&id, _)| id),
            )
            .collect();
        all.sort_unstable();
        all.dedup();
        all.into_iter()
            .map(|id| {
                let color = self.icon_data(id).and_then(|c| c.int("color"));
                (id, color.map(|c| c as u32 & 0xFF_FFFF))
            })
            .collect()
    }

    fn transmitters(&self) -> Vec<Transmitter> {
        if !crate::rules::bool("locator_bar") {
            return Vec::new();
        }
        let mut all: Vec<Transmitter> = self
            .marked_mobs()
            .map(|(id, m, range)| Transmitter {
                uuid: m.uuid,
                pos: m.pos,
                range,
                icon: self.icon_of(id),
                spectator: false,
            })
            .collect();
        // Nobody shows up on their own bar.
        if self.players.len() < 2 {
            return all;
        }
        for (&id, p) in &self.players {
            let hidden = p.sneaking || !p.alive || p.effect_level(mob_effect::INVISIBILITY) > 0;
            let range = p.attribute(attribute::WAYPOINT_TRANSMIT_RANGE, 6e7);
            if !hidden && range > 0.0 {
                all.push(Transmitter {
                    uuid: p.profile.uuid,
                    pos: p.pos,
                    range,
                    icon: self.icon_of(id),
                    spectator: p.is_spectator(),
                });
            }
        }
        all
    }

    /// Tells every player what changed on their locator bar.
    pub(super) fn tick_waypoints(&mut self) {
        let all = self.transmitters();
        if all.is_empty() && self.players.values().all(|p| p.waypoints.is_empty()) {
            return;
        }
        for p in self.players.values_mut() {
            let reach = p.attribute(attribute::WAYPOINT_RECEIVE_RANGE, 6e7);
            let mut shown: Waypoints =
                HashMap::with_capacity_and_hasher(p.waypoints.len(), Default::default());
            for t in &all {
                let d = [0, 1, 2].map(|i| t.pos[i] - p.pos[i]);
                let away = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                if t.uuid == p.profile.uuid
                    || away > reach.min(t.range)
                    || reach <= 0.0
                    || (t.spectator && !p.is_spectator())
                {
                    continue;
                }
                let block = super::block_index::cell_of(t.pos);
                let chunk = (block.x >> 4, block.z >> 4);
                let place = if d[0].hypot(d[2]) > FAR {
                    // The yaw to look at it with.
                    Place::Direction((-d[0]).atan2(d[2]) as f32)
                } else if p.loaded.contains(&chunk) {
                    Place::Block(block)
                } else {
                    Place::Chunk(chunk.0, chunk.1)
                };
                let was = p.waypoints.remove(&t.uuid);
                let told = match was {
                    Some((icon, before)) if icon == t.icon => {
                        if !before.differs(place) {
                            shown.insert(t.uuid, (icon, before));
                            continue;
                        }
                        2
                    }
                    Some((icon, _)) => {
                        p.deliver(&frame(packet(1, t.uuid, &icon, None)));
                        0
                    }
                    None => 0,
                };
                p.deliver(&frame(packet(told, t.uuid, &t.icon, Some(place))));
                shown.insert(t.uuid, (t.icon.clone(), place));
            }
            for (uuid, (icon, _)) in std::mem::replace(&mut p.waypoints, shown) {
                p.deliver(&frame(packet(1, uuid, &icon, None)));
            }
        }
    }
}

/// The saved icon in an entity's data, if there is a sound one.
pub(super) fn read_icon(nbt: &Compound) -> Option<Compound> {
    let saved = nbt.compound(ICON)?;
    let mut out = Compound::new();
    if let Some(c) = saved.get("color").and_then(Tag::as_i64) {
        out.insert("color", c as i32);
    }
    if let Some(s) = saved.str("style").and_then(crate::snbt::full_id) {
        out.insert("style", s);
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::super::command_tests::{heard_player, join, run, world};
    use super::super::operator_tests::{packets, script, ticks, A};
    use super::*;
    use levitas_protocol::Reader;

    /// What a client was told: the operation, the colour and the kind of place.
    fn told(frames: &mut mpsc::Receiver<Frame>) -> Vec<(i32, Option<u32>, i32)> {
        packets(frames, clientbound::WAYPOINT)
            .iter()
            .map(|body| {
                let mut r = Reader::new(body);
                let operation = r.varint().unwrap();
                assert!(r.bool().unwrap(), "known by UUID");
                r.uuid().unwrap();
                assert!(r.string(100).unwrap().contains(':'));
                let color = r.bool().unwrap().then(|| {
                    let c = r.bytes(3).unwrap();
                    u32::from_be_bytes([0, c[0], c[1], c[2]])
                });
                let kind = r.varint().unwrap();
                let rest = [0, 3, 2, 1][kind as usize];
                for _ in 0..rest {
                    if kind == 3 {
                        r.f32().unwrap();
                    } else {
                        r.varint().unwrap();
                    }
                }
                assert_eq!(r.remaining(), 0);
                (operation, color, kind)
            })
            .collect()
    }

    #[test]
    fn players_show_up_on_the_bars_of_others_unless_they_hide() {
        let mut w = world();
        let (a, mut frames) = heard_player(&mut w, "Anna", A);
        ticks(&mut w, 2);
        assert_eq!(told(&mut frames), [], "nobody else is there");
        let b = join(&mut w, "Ben", [4.5, -60.0, 0.5]);
        ticks(&mut w, 3);
        let first = told(&mut frames);
        assert_eq!(first.len(), 1, "{first:?}");
        assert_eq!((first[0].0, first[0].1), (0, None));
        // A step is told, standing still is not.
        w.players.get_mut(&b).unwrap().pos = [6.5, -60.0, 0.5];
        ticks(&mut w, 3);
        assert_eq!(told(&mut frames).len(), 1);
        // Far off only the way there is known.
        w.players.get_mut(&b).unwrap().pos = [900.5, -60.0, 0.5];
        w.tick_waypoints();
        assert_eq!(told(&mut frames), [(2, None, 3)]);
        w.players.get_mut(&b).unwrap().pos = [6.5, -60.0, 0.5];
        w.tick_waypoints();
        told(&mut frames);
        for hidden in [true, false] {
            w.players.get_mut(&b).unwrap().sneaking = hidden;
            w.tick_waypoints();
            let now = told(&mut frames);
            assert_eq!(now.len(), 1);
            assert_eq!(now[0].0, i32::from(hidden));
        }
        // Behind a carved pumpkin nobody is seen; what is worn is looked at every 4 ticks.
        run(
            &mut w,
            b,
            "item replace entity @s armor.head with carved_pumpkin",
        );
        ticks(&mut w, 5);
        assert_eq!(told(&mut frames), [(1, None, 0)]);
        run(&mut w, b, "item replace entity @s armor.head with air");
        ticks(&mut w, 5);
        assert_eq!(told(&mut frames)[0].0, 0);
        // Spectators are seen by their own kind only.
        run(&mut w, b, "gamemode spectator");
        ticks(&mut w, 2);
        assert_eq!(told(&mut frames), [(1, None, 0)]);
        run(&mut w, a, "gamemode spectator");
        ticks(&mut w, 2);
        assert_eq!(told(&mut frames)[0].0, 0);
    }

    #[test]
    fn waypoints_have_the_colours_commands_give_them() {
        let mut w = world();
        let (a, mut frames) = heard_player(&mut w, "Anna", A);
        let b = join(&mut w, "Ben", [4.5, -60.0, 0.5]);
        ticks(&mut w, 2);
        told(&mut frames);
        script(
            &mut w,
            b,
            &[
                ("team add reds", "Created"),
                ("team modify reds color red", "color"),
                ("team join reds Ben", "Added"),
            ],
        );
        ticks(&mut w, 1);
        let now = told(&mut frames);
        assert_eq!((now[0].0, now[1].1), (1, Some(0xFF5555)));
        script(
            &mut w,
            b,
            &[
                ("waypoint modify Ben color hex 00ff7f", "now 00FF7F"),
                ("waypoint modify Ben style set bowtie", "style"),
                ("waypoint list", "2 waypoint(s)"),
                ("summon pig 3 -60 3", "Summoned"),
                (
                    "waypoint modify @e[type=pig,limit=1] color gold",
                    "now FFAA00",
                ),
                ("waypoint list", "3 waypoint(s)"),
                ("summon item 3 -60 3 {Item:{id:stone}}", "Summoned"),
                (
                    "waypoint modify @e[type=item,limit=1] color gold",
                    "not a waypoint",
                ),
            ],
        );
        ticks(&mut w, 1);
        assert_eq!(told(&mut frames).last().unwrap().1, Some(0x00FF7F));
        // A pig shows up once it reaches far enough.
        script(
            &mut w,
            b,
            &[(
                "attribute @e[type=pig,limit=1] waypoint_transmit_range base set 100",
                "Base value",
            )],
        );
        ticks(&mut w, 1);
        let now = told(&mut frames);
        assert!(now.contains(&(0, Some(0xFFAA00), 1)), "{now:?}");
        let pig = *w.mobs.keys().next().unwrap();
        let saved = w.entity_nbt(pig).unwrap();
        assert_eq!(
            saved.compound(ICON).unwrap().int("color"),
            Some(i64::from(0xFFFF_AA00u32 as i32))
        );
        script(
            &mut w,
            b,
            &[
                ("waypoint modify Ben color reset", "Reset"),
                ("waypoint modify Ben style reset", "style"),
                ("gamerule locator_bar false", "false"),
            ],
        );
        assert!(w.players[&b].saved_extra.get(ICON).is_none());
        ticks(&mut w, 1);
        assert!(told(&mut frames).iter().any(|t| t.0 == 1));
        assert!(w.players[&a].waypoints.is_empty());
    }

    #[test]
    fn dialogs_and_post_effects_reach_the_client() {
        let mut w = world();
        let (a, mut frames) = heard_player(&mut w, "Anna", A);
        let shown = |frames: &mut mpsc::Receiver<Frame>, kind| packets(frames, kind);
        script(
            &mut w,
            a,
            &[("dialog show @s server_links", "Displayed dialog")],
        );
        let sent = shown(&mut frames, clientbound::SHOW_DIALOG);
        assert_eq!(sent.len(), 1);
        assert!(sent[0][0] > 0 && sent[0].len() == 1);
        script(
            &mut w,
            a,
            &[
                ("dialog show @s {type:notice,title:Hi}", "Displayed dialog"),
                ("dialog show @s {type:notice}", "Failed to parse"),
                ("dialog show @s a:b", "Can't find element"),
            ],
        );
        let sent = shown(&mut frames, clientbound::SHOW_DIALOG);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0][0], 0, "written out");
        assert!(levitas_nbt::from_network(&sent[0][1..]).is_ok());
        script(
            &mut w,
            a,
            &[
                ("dialog clear @s", "Cleared dialog"),
                ("posteffect add @s invert", "Added post effect"),
                ("posteffect add @s invert", "Nothing changed"),
                ("posteffect list @s", "1 post effects: minecraft:invert"),
                ("posteffect remove @s spider", "Nothing changed"),
                ("posteffect clear @s", "Removed all"),
                ("posteffect list @s", "no post effects"),
            ],
        );
        assert_eq!(shown(&mut frames, clientbound::POST_EFFECTS).len(), 2);
    }
}
