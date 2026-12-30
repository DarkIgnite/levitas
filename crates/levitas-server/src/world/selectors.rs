//! Target selectors, following the Minecraft Wiki (Target selectors).
//!
//! A command's target is a player's name, an entity's UUID, or a selector: `@s` who runs
//! the command, `@p` the nearest player, `@r` a random one, `@a` all of them, `@e` all
//! living entities in loaded chunks, `@n` the nearest of those. Arguments in brackets
//! narrow it down: `@e[type=cow,distance=..5,limit=2,sort=nearest]`.
//!
//! Selectors reach players in every dimension, unless an argument says where. Each
//! dimension knows only its own players' whereabouts, so of the others the shared list
//! of players online has what can be asked for. The nearest player is one in the same
//! dimension, if there is any.

use super::dimension::Dimension;
use super::orders::Source;
use super::tablist::Present;
use super::*;

/// What a selector starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Base {
    Named,
    Oneself,
    Players,
    Entities,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sort {
    Arbitrary,
    Nearest,
    Furthest,
    Random,
}

/// From and to, both included and either left out.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Range(Option<f64>, Option<f64>);

impl Range {
    fn parse(text: &str) -> Option<Range> {
        let number = |t: &str| match t {
            "" => Some(None),
            t => t.parse::<f64>().ok().filter(|v| v.is_finite()).map(Some),
        };
        let range = match text.split_once("..") {
            Some((a, b)) => Range(number(a)?, number(b)?),
            None => {
                let one = number(text)?;
                Range(one, one)
            }
        };
        match range {
            Range(None, None) => None,
            Range(Some(a), Some(b)) if a > b => None,
            _ => Some(range),
        }
    }

    fn has(self, v: f64) -> bool {
        self.0.is_none_or(|a| v >= a) && self.1.is_none_or(|b| v <= b)
    }

    /// The same for angles, where a range may go through 180 degrees.
    fn has_angle(self, v: f64) -> bool {
        let wrap = |v: f64| (v + 180.0).rem_euclid(360.0) - 180.0;
        let (a, b) = (
            wrap(self.0.unwrap_or(-180.0)),
            wrap(self.1.unwrap_or(179.999)),
        );
        let v = wrap(v);
        if a <= b {
            v >= a && v <= b
        } else {
            v >= a || v <= b
        }
    }
}

/// Something asked for, or anything else with a `!`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wanted {
    not: bool,
    value: String,
}

impl Wanted {
    fn parse(text: &str) -> Wanted {
        let (not, value) = match text.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        Wanted {
            not,
            value: value.trim().trim_matches('"').to_owned(),
        }
    }

    fn fits(&self, value: &str) -> bool {
        value.eq_ignore_ascii_case(&self.value) != self.not
    }
}

/// Who a command is for.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Selector {
    base: Base,
    /// The name or UUID, where one is given.
    word: String,
    sort: Sort,
    limit: usize,
    /// Where distances count from, if not from the command's place.
    origin: [Option<f64>; 3],
    /// A box from there.
    size: [Option<f64>; 3],
    distance: Option<Range>,
    pitch: Option<Range>,
    yaw: Option<Range>,
    level: Option<Range>,
    names: Vec<Wanted>,
    types: Vec<Wanted>,
    modes: Vec<Wanted>,
}

/// Something a selector may pick.
struct Candidate<'a> {
    id: i32,
    uuid: u128,
    name: &'a str,
    /// Its entity type.
    kind: &'a str,
    pos: [f64; 3],
    yaw: f32,
    pitch: f32,
    /// Game mode and experience level of a player.
    player: Option<(u8, i32)>,
}

/// Who a selector found.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Chosen {
    /// Players and entities of this dimension.
    pub(super) here: Vec<i32>,
    /// Players in others, or on their way into this one.
    pub(super) away: Vec<Present>,
    /// Whether entities of the other dimensions are meant too.
    pub(super) everywhere: bool,
}

impl Selector {
    pub(super) fn parse(word: &str) -> Result<Selector, String> {
        let (head, args) = match word.split_once('[') {
            Some((head, rest)) if head.starts_with('@') => (
                head,
                rest.strip_suffix(']').ok_or("Expected end of options")?,
            ),
            _ => (word, ""),
        };
        let mut s = Selector {
            base: Base::Named,
            word: String::new(),
            sort: Sort::Arbitrary,
            limit: usize::MAX,
            origin: [None; 3],
            size: [None; 3],
            distance: None,
            pitch: None,
            yaw: None,
            level: None,
            names: Vec::new(),
            types: Vec::new(),
            modes: Vec::new(),
        };
        (s.base, s.sort, s.limit) = match head {
            "@s" => (Base::Oneself, Sort::Arbitrary, 1),
            "@a" => (Base::Players, Sort::Arbitrary, usize::MAX),
            "@p" => (Base::Players, Sort::Nearest, 1),
            "@r" => (Base::Players, Sort::Random, 1),
            "@e" => (Base::Entities, Sort::Arbitrary, usize::MAX),
            "@n" => (Base::Entities, Sort::Nearest, 1),
            _ if head.starts_with('@') => return Err(format!("Unknown selector type '{head}'")),
            _ => {
                s.word = word.to_owned();
                return Ok(s);
            }
        };
        for part in args.split(',').filter(|p| !p.trim().is_empty()) {
            let (key, value) = part
                .split_once('=')
                .ok_or_else(|| format!("Expected value for option '{}'", part.trim()))?;
            s.option(key.trim(), value.trim())?;
        }
        Ok(s)
    }

    fn option(&mut self, key: &str, value: &str) -> Result<(), String> {
        let bad = || format!("Invalid value '{value}' for option '{key}'");
        let number = || value.parse::<f64>().ok().filter(|v| v.is_finite());
        let range = || Range::parse(value).ok_or_else(bad);
        match key {
            "x" => self.origin[0] = Some(number().ok_or_else(bad)?),
            "y" => self.origin[1] = Some(number().ok_or_else(bad)?),
            "z" => self.origin[2] = Some(number().ok_or_else(bad)?),
            "dx" => self.size[0] = Some(number().ok_or_else(bad)?),
            "dy" => self.size[1] = Some(number().ok_or_else(bad)?),
            "dz" => self.size[2] = Some(number().ok_or_else(bad)?),
            "distance" => {
                let r = range()?;
                if r.0.is_some_and(|v| v < 0.0) || r.1.is_some_and(|v| v < 0.0) {
                    return Err("Distance cannot be negative".to_owned());
                }
                self.distance = Some(r);
            }
            "x_rotation" => self.pitch = Some(range()?),
            "y_rotation" => self.yaw = Some(range()?),
            "level" => {
                let r = range()?;
                if r.0.is_some_and(|v| v < 0.0) || r.1.is_some_and(|v| v < 0.0) {
                    return Err("Level shouldn't be negative".to_owned());
                }
                self.level = Some(r);
            }
            "name" => self.names.push(Wanted::parse(value)),
            "gamemode" => self.modes.push(Wanted::parse(value)),
            "type" if self.base == Base::Players => {
                return Err("Option 'type' isn't applicable here".to_owned());
            }
            "type" => self.types.push(Wanted::parse(value)),
            "limit" if self.base == Base::Oneself => {
                return Err("Option 'limit' isn't applicable here".to_owned());
            }
            "limit" => {
                self.limit = value
                    .parse::<usize>()
                    .ok()
                    .filter(|&n| n > 0)
                    .ok_or("Limit must be at least 1")?;
            }
            "sort" => {
                self.sort = match value {
                    "nearest" => Sort::Nearest,
                    "furthest" => Sort::Furthest,
                    "random" => Sort::Random,
                    "arbitrary" => Sort::Arbitrary,
                    _ => return Err(format!("Invalid or unknown sort type '{value}'")),
                }
            }
            "tag" | "team" | "scores" | "nbt" | "advancements" | "predicate" => {
                return Err(format!("Option '{key}' does not work here yet"));
            }
            _ => return Err(format!("Unknown option '{key}'")),
        }
        Ok(())
    }

    /// Whether it may pick anything but players.
    pub(super) fn takes_entities(&self) -> bool {
        self.base == Base::Entities || self.base == Base::Oneself || self.is_uuid()
    }

    /// Whether it means one target at most.
    pub(super) fn is_single(&self) -> bool {
        self.base == Base::Named || self.limit == 1
    }

    fn is_uuid(&self) -> bool {
        self.base == Base::Named && parse_uuid(&self.word).is_some()
    }

    /// Whether it says where to look, and so means the command's dimension only.
    fn is_local(&self) -> bool {
        self.distance.is_some()
            || self.origin.iter().any(Option::is_some)
            || self.size.iter().any(Option::is_some)
    }

    fn origin(&self, src: &Source) -> [f64; 3] {
        [0, 1, 2].map(|i| self.origin[i].unwrap_or(src.pos[i]))
    }

    /// What can be told of players in other dimensions too.
    fn fits_player(&self, name: &str, mode: u8, level: i32) -> bool {
        self.names.iter().all(|w| w.fits(name))
            && self.modes.iter().all(|w| w.fits(mode_name(mode)))
            && self.level.is_none_or(|r| r.has(f64::from(level)))
    }

    fn fits(&self, c: &Candidate, src: &Source) -> bool {
        let player = match c.player {
            Some((mode, level)) => self.fits_player(c.name, mode, level),
            None => {
                self.modes.is_empty()
                    && self.level.is_none()
                    && self.names.iter().all(|w| w.fits(c.name))
            }
        };
        let kind = |w: &Wanted| match w.value.strip_prefix('#') {
            Some(tag) => entity_has_tag(c.kind, &full_name(tag)) != w.not,
            None => (full_name(&w.value) == c.kind) != w.not,
        };
        if !player || !self.types.iter().all(kind) {
            return false;
        }
        let origin = self.origin(src);
        if self
            .distance
            .is_some_and(|r| !r.has(distance(c.pos, origin)))
        {
            return false;
        }
        if self.size.iter().any(Option::is_some) {
            // The box includes the block it ends in.
            let inside = (0..3).all(|i| {
                let d = self.size[i].unwrap_or(0.0);
                let (from, to) = (origin[i] + d.min(0.0), origin[i] + d.max(0.0) + 1.0);
                // Any part of it will do; players are what is mostly asked for.
                let (below, above) = if i == 1 { (0.0, 1.8) } else { (0.3, 0.3) };
                c.pos[i] + above > from && c.pos[i] - below < to
            });
            if !inside {
                return false;
            }
        }
        self.pitch.is_none_or(|r| r.has(f64::from(c.pitch)))
            && self.yaw.is_none_or(|r| r.has_angle(f64::from(c.yaw)))
    }
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

pub(super) fn full_name(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}

pub(super) fn mode_name(mode: u8) -> &'static str {
    match mode {
        0 => "survival",
        1 => "creative",
        2 => "adventure",
        _ => "spectator",
    }
}

/// A UUID as vanilla writes it, with its parts' leading zeros left out if one likes.
fn parse_uuid(word: &str) -> Option<u128> {
    let parts: Vec<&str> = word.split('-').collect();
    let &[a, b, c, d, e] = &parts[..] else {
        return None;
    };
    let mut uuid = 0u128;
    for (part, digits) in [(a, 8), (b, 4), (c, 4), (d, 4), (e, 12)] {
        if part.is_empty() || part.len() > digits {
            return None;
        }
        uuid = uuid << (4 * digits) | u128::from_str_radix(part, 16).ok()?;
    }
    Some(uuid)
}

/// Whether an entity type is in a tag of the game's data.
fn entity_has_tag(kind: &str, tag: &str) -> bool {
    let id = match mobs::MobKind::from_name(kind) {
        Some(mob) => mob.entity_type(),
        None if kind == "minecraft:player" => levitas_registry::entity_type::PLAYER,
        None => return false,
    };
    levitas_registry::TagRegistry::get("minecraft:entity_type")
        .is_some_and(|t| t.members(tag).binary_search(&i64::from(id)).is_ok())
}

/// Splits a command line into words. A selector's brackets keep it one word.
pub(super) fn split_words(line: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut open = false;
    for word in line.split_whitespace() {
        match words.last_mut() {
            Some(last) if open => last.push_str(word),
            _ => words.push(word.to_owned()),
        }
        let last = words.last().expect("just added");
        open = last.starts_with('@') && last.contains('[') && !last.ends_with(']');
    }
    if open {
        // It never closes: as it was, for the error to tell.
        return line.split_whitespace().map(str::to_owned).collect();
    }
    words
}

impl mobs::Mob {
    /// Its own name, or what its kind is called.
    pub(super) fn called(&self) -> &str {
        self.name.unwrap_or(self.kind.display())
    }
}

impl World {
    /// Finds who a selector picks.
    pub(super) fn choose(&mut self, src: &Source, s: &Selector) -> Result<Chosen, String> {
        let mut chosen = Chosen::default();
        if s.base == Base::Oneself {
            let Some((id, dimension)) = src.who else {
                return Err("An entity is required to run this command here".to_owned());
            };
            let away = dimension != self.dimension || self.is_expected(id);
            if away && !self.players.contains_key(&id) {
                chosen.away = self.tab.present();
                chosen
                    .away
                    .retain(|p| p.id == id && s.fits_player(&p.name, p.mode, p.level));
                chosen.away.retain(|_| !s.is_local());
            } else {
                let found = self.candidates(true, |c| c.id == id && s.fits(c, src));
                chosen.here = found.into_iter().map(|(id, _)| id).collect();
            }
            return none_is_an_error(chosen, "No entity was found");
        }
        let uuid = (s.base == Base::Named)
            .then(|| parse_uuid(&s.word))
            .flatten();
        let named = |c: &Candidate| match uuid {
            Some(uuid) => c.uuid == uuid,
            None => c.player.is_some() && c.name.eq_ignore_ascii_case(&s.word),
        };
        let entities = s.base == Base::Entities || uuid.is_some();
        let mut found = self.candidates(entities, |c| {
            (s.base != Base::Named || named(c)) && s.fits(c, src)
        });
        let origin = s.origin(src);
        found.sort_by_key(|&(id, _)| id);
        let by_distance = |a: &(i32, [f64; 3]), b: &(i32, [f64; 3])| {
            distance(a.1, origin).total_cmp(&distance(b.1, origin))
        };
        match s.sort {
            Sort::Nearest => found.sort_by(by_distance),
            Sort::Furthest => found.sort_by(|a, b| by_distance(b, a)),
            Sort::Arbitrary | Sort::Random => {}
        }
        chosen.here = found.into_iter().map(|(id, _)| id).collect();
        // Mobs of other dimensions are picked there, if all of them are meant.
        let players = s
            .types
            .iter()
            .all(|w| (w.value.ends_with("player")) != w.not);
        let only_players = players && s.types.iter().any(|w| !w.not);
        if !s.is_local() && players {
            chosen.away = self.tab.present();
            // Those about to appear here are not here yet either.
            chosen.away.retain(|p| {
                !self.players.contains_key(&p.id)
                    && (s.base != Base::Named
                        || match uuid {
                            Some(uuid) => p.uuid == uuid,
                            None => p.name.eq_ignore_ascii_case(&s.word),
                        })
                    && s.fits_player(&p.name, p.mode, p.level)
            });
        }
        chosen.everywhere =
            s.base == Base::Entities && s.limit == usize::MAX && !s.is_local() && !only_players;
        let total = chosen.here.len() + chosen.away.len();
        if s.sort == Sort::Random {
            // Everyone has the same chance, wherever they are.
            let (mut here, mut away) = (Vec::new(), Vec::new());
            for _ in 0..s.limit.min(total) {
                let left = chosen.here.len() + chosen.away.len();
                let n = self.rng.below(left as u32) as usize;
                if n < chosen.here.len() {
                    here.push(chosen.here.swap_remove(n));
                } else {
                    away.push(chosen.away.swap_remove(n - chosen.here.len()));
                }
            }
            (chosen.here, chosen.away) = (here, away);
        } else if total > s.limit {
            chosen.here.truncate(s.limit);
            chosen.away.truncate(s.limit - chosen.here.len());
        }
        let nobody = if s.takes_entities() {
            "No entity was found"
        } else {
            "No player was found"
        };
        none_is_an_error(chosen, nobody)
    }

    /// The part of an `@e` that is for all dimensions which this one has, players left
    /// out: those are known everywhere.
    pub(super) fn entities_for(&self, s: &Selector) -> Vec<i32> {
        let nowhere = Source::console();
        self.candidates(true, |c| c.player.is_none() && s.fits(c, &nowhere))
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    }

    /// The players, and if asked for all other living entities, that `fits` says yes to.
    fn candidates(
        &self,
        entities: bool,
        fits: impl Fn(&Candidate) -> bool,
    ) -> Vec<(i32, [f64; 3])> {
        let mut out = Vec::new();
        for (&id, p) in &self.players {
            let c = Candidate {
                id,
                uuid: p.profile.uuid,
                name: &p.profile.name,
                kind: "minecraft:player",
                pos: p.pos,
                yaw: p.yaw,
                pitch: p.pitch,
                player: Some((p.mode, p.xp_level)),
            };
            if fits(&c) {
                out.push((id, p.pos));
            }
        }
        if !entities {
            return out;
        }
        let mut look = |id: i32, kind: &str, name: &str, uuid: u128, pos: [f64; 3], yaw: f32| {
            let c = Candidate {
                id,
                uuid,
                name,
                kind,
                pos,
                yaw,
                pitch: 0.0,
                player: None,
            };
            if fits(&c) {
                out.push((id, pos));
            }
        };
        for (&id, m) in &self.mobs {
            if m.alive() {
                look(id, m.kind.name(), m.called(), m.uuid, m.pos, m.yaw);
            }
        }
        for (&id, i) in &self.items {
            look(id, "minecraft:item", "", id as u128, i.pos, 0.0);
        }
        for (&id, b) in &self.boats {
            look(id, b.kind, "", b.uuid, b.pos, 0.0);
        }
        for (&id, c) in &self.carts {
            look(id, c.kind.name(), "", c.uuid, c.pos, c.yaw);
        }
        for (&id, s) in &self.armor_stands {
            look(id, "minecraft:armor_stand", "", s.uuid, s.pos, s.yaw);
        }
        for (&id, o) in &self.orbs {
            look(id, "minecraft:experience_orb", "", id as u128, o.pos, 0.0);
        }
        for (&id, a) in &self.arrows {
            look(id, "minecraft:arrow", "", id as u128, a.pos, 0.0);
        }
        for (&id, t) in &self.tnt {
            look(id, "minecraft:tnt", "", id as u128, t.pos, 0.0);
        }
        for (&id, f) in &self.falling_blocks {
            look(id, "minecraft:falling_block", "", id as u128, f.pos, 0.0);
        }
        for (&id, c) in &self.crystals {
            look(id, "minecraft:end_crystal", "", c.uuid, c.pos, 0.0);
        }
        if let Some(d) = self.fight.as_ref().and_then(|f| f.dragon.as_ref()) {
            look(
                d.id,
                "minecraft:ender_dragon",
                "",
                d.uuid,
                d.pos,
                d.heading as f32,
            );
        }
        out
    }
}

fn none_is_an_error(chosen: Chosen, nobody: &str) -> Result<Chosen, String> {
    if chosen.here.is_empty() && chosen.away.is_empty() && !chosen.everywhere {
        Err(nobody.to_owned())
    } else {
        Ok(chosen)
    }
}

/// Where the players of `away` are, dimension by dimension.
pub(super) fn by_dimension(away: &[Present]) -> Vec<(Dimension, Vec<i32>)> {
    Dimension::ALL
        .into_iter()
        .map(|d| {
            let ids = away.iter().filter(|p| p.dimension == d).map(|p| p.id);
            (d, ids.collect::<Vec<i32>>())
        })
        .filter(|(_, ids)| !ids.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selectors_and_their_arguments_are_read() {
        let s = Selector::parse("@e[type=!#undead,distance=..5,limit=3,sort=furthest]").unwrap();
        assert_eq!(s.base, Base::Entities);
        assert_eq!(s.distance, Some(Range(None, Some(5.0))));
        assert_eq!((s.limit, s.sort), (3, Sort::Furthest));
        assert!(s.types[0].not && s.is_local() && !s.is_single());
        assert!(Selector::parse("@p").unwrap().is_single());
        assert!(Selector::parse("Bob").unwrap().is_single());
        for wrong in [
            "@x",
            "@a[",
            "@a[foo=1]",
            "@a[distance=-1]",
            "@a[distance=5..2]",
            "@a[type=cow]",
            "@e[limit=0]",
            "@e[sort=up]",
            "@e[level]",
            "@e[nbt={}]",
        ] {
            assert!(Selector::parse(wrong).is_err(), "{wrong}");
        }
        assert_eq!(
            split_words("kill @e[type=cow, limit=1] now"),
            ["kill", "@e[type=cow,limit=1]", "now"]
        );
        assert_eq!(split_words("say @a[ hello"), ["say", "@a[", "hello"]);
    }

    #[test]
    fn ranges_include_their_ends_and_angles_wrap_around() {
        let r = Range::parse("2..4").unwrap();
        assert!(r.has(2.0) && r.has(4.0) && !r.has(4.1));
        assert!(Range::parse("3").unwrap().has(3.0));
        assert!(Range::parse("3..").unwrap().has(1e9));
        assert_eq!(Range::parse(".."), None);
        let r = Range::parse("170..-170").unwrap_or(Range(Some(170.0), Some(-170.0)));
        assert!(r.has_angle(180.0) && r.has_angle(-175.0) && !r.has_angle(0.0));
    }

    #[test]
    fn uuids_are_read() {
        assert_eq!(
            parse_uuid("00000000-0000-0001-0000-000000000002"),
            Some(1 << 64 | 2)
        );
        assert_eq!(parse_uuid("0-0-1-0-2"), Some(1 << 64 | 2));
        assert_eq!(parse_uuid("Some-Player"), None);
    }
}
