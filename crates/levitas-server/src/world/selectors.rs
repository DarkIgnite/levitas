//! Target selectors, following the Minecraft Wiki (Target selectors).
//!
//! A command's target is a player's name, an entity's UUID, or a selector: `@s` who runs
//! the command, `@p` the nearest player, `@r` a random one, `@a` all of them, `@e` all
//! entities in loaded chunks, `@n` the nearest of those. Arguments in brackets narrow it
//! down: `@e[type=cow,distance=..5,limit=2,sort=nearest]`.
//!
//! Selectors reach every dimension, unless an argument says where. Each dimension looks
//! for itself ([`World::find`]) and what all have found is put together
//! ([`World::pick`]); `command_runs.rs` goes from one to the next.

use levitas_nbt::{Compound, Tag};

use super::dimension::Dimension;
use super::entity_data::{holder_of, Seen};
use super::orders::Source;
use super::*;
use crate::snbt::{full_id, parse_uuid, Cursor, Fail, Parsed};
use crate::text::Text;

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
pub(super) struct Range(pub Option<f64>, pub Option<f64>);

impl Range {
    pub(super) fn has(self, v: f64) -> bool {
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

/// What is asked of an advancement: done or not, or some of its criteria.
#[derive(Debug, Clone, PartialEq)]
enum Progress {
    Done(bool),
    Criteria(Vec<(String, bool)>),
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
    tags: Vec<Wanted>,
    teams: Vec<Wanted>,
    predicates: Vec<Wanted>,
    nbt: Vec<(bool, Compound)>,
    scores: Vec<(String, Range)>,
    advancements: Vec<(String, Progress)>,
}

/// Someone or something a selector found.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Found {
    pub id: i32,
    pub uuid: u128,
    pub dimension: Dimension,
    pub pos: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub player: bool,
    pub kind: String,
    /// What it is called in English, and how chat shows it.
    pub name: String,
    pub text: Text,
}

impl Found {
    /// The name scoreboards and teams know it by.
    pub fn holder(&self) -> String {
        if self.player {
            self.name.clone()
        } else {
            uuid_string(self.uuid)
        }
    }

    /// Something that is there only for a moment, like a lightning bolt.
    pub fn thing(dimension: Dimension, kind: &str, pos: [f64; 3]) -> Found {
        Found {
            id: 0,
            uuid: 0,
            dimension,
            pos,
            yaw: 0.0,
            pitch: 0.0,
            player: false,
            kind: kind.to_owned(),
            name: super::entity_data::title(kind),
            text: super::entity_data::kind_text(kind),
        }
    }

    pub(super) fn of(w: &World, s: &Seen) -> Found {
        Found {
            id: s.id,
            uuid: s.uuid,
            dimension: w.dimension,
            pos: s.pos,
            yaw: s.yaw,
            pitch: s.pitch,
            player: s.player.is_some(),
            kind: s.kind.to_owned(),
            name: s.called(),
            text: w.dressed(&holder_of(s), s.text()),
        }
    }
}

fn option_error(at: usize, key: &str, english: &str, with: Vec<Text>) -> Fail {
    Fail::new(&format!("argument.entity.options.{key}"), english, with).at(at)
}

impl Selector {
    /// Reads a target at the cursor.
    pub(super) fn read(c: &mut Cursor) -> Parsed<Selector> {
        let start = c.at;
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
            tags: Vec::new(),
            teams: Vec::new(),
            predicates: Vec::new(),
            nbt: Vec::new(),
            scores: Vec::new(),
            advancements: Vec::new(),
        };
        if !c.eat("@") {
            s.word = c.string()?;
            let is_name = !s.word.is_empty() && s.word.chars().count() <= 16;
            if !is_name && parse_uuid(&s.word).is_none() {
                return Err(Fail::new(
                    "argument.entity.invalid",
                    "Invalid name or UUID",
                    Vec::new(),
                )
                .at(start));
            }
            return Ok(s);
        }
        (s.base, s.sort, s.limit) = match c.next() {
            Some('s') => (Base::Oneself, Sort::Arbitrary, 1),
            Some('a') => (Base::Players, Sort::Arbitrary, usize::MAX),
            Some('p') => (Base::Players, Sort::Nearest, 1),
            Some('r') => (Base::Players, Sort::Random, 1),
            Some('e') => (Base::Entities, Sort::Arbitrary, usize::MAX),
            Some('n') => (Base::Entities, Sort::Nearest, 1),
            None => {
                return Err(Fail::new(
                    "argument.entity.selector.missing",
                    "Missing selector type",
                    Vec::new(),
                )
                .at(start));
            }
            Some(other) => {
                return Err(Fail::new(
                    "argument.entity.selector.unknown",
                    "Unknown selector type '%s'",
                    vec![format!("@{other}").into()],
                )
                .at(start));
            }
        };
        if !c.eat("[") {
            return Ok(s);
        }
        let mut seen: Vec<String> = Vec::new();
        loop {
            c.skip_space();
            if c.eat("]") {
                return Ok(s);
            }
            let at = c.at;
            let key = c.string()?;
            c.skip_space();
            if !c.eat("=") {
                if c.is_done() {
                    break;
                }
                return Err(option_error(
                    at,
                    "valueless",
                    "Expected value for option '%s'",
                    vec![key.into()],
                ));
            }
            c.skip_space();
            s.option(&key, at, seen.contains(&key), c)?;
            seen.push(key);
            c.skip_space();
            if !c.eat(",") && c.peek() != Some(']') {
                break;
            }
        }
        Err(c.fail(
            "argument.entity.options.unterminated",
            "Expected end of options",
            Vec::new(),
        ))
    }

    #[cfg(test)]
    pub(super) fn parse(word: &str) -> Parsed<Selector> {
        let mut c = Cursor::new(word);
        let s = Selector::read(&mut c)?;
        match c.is_done() {
            true => Ok(s),
            false => Err(c.fail("", "trailing data", Vec::new())),
        }
    }

    /// Reads the value of an option.
    fn option(&mut self, key: &str, at: usize, again: bool, c: &mut Cursor) -> Parsed<()> {
        let once = |fine: bool| match fine {
            true => Ok(()),
            false => Err(option_error(
                at,
                "inapplicable",
                "Option '%s' isn't applicable here",
                vec![key.into()],
            )),
        };
        let start = c.at;
        let range = |c: &mut Cursor, whole| -> Parsed<Range> {
            super::grammar::read_range(c, whole).map(|(a, b)| Range(a, b))
        };
        let negative = |r: Range| r.0.is_some_and(|v| v < 0.0) || r.1.is_some_and(|v| v < 0.0);
        let wanted = |c: &mut Cursor| -> Parsed<Wanted> {
            let not = c.eat("!");
            c.skip_space();
            Ok(Wanted {
                not,
                value: c.string()?,
            })
        };
        let axis = |k: &str| "xyz".find(k.trim_start_matches('d')).unwrap_or(0);
        match key {
            "x" | "y" | "z" => {
                once(!again)?;
                self.origin[axis(key)] = Some(c.double()?);
            }
            "dx" | "dy" | "dz" => {
                once(!again)?;
                self.size[axis(key)] = Some(c.double()?);
            }
            "distance" => {
                once(!again)?;
                let r = range(c, false)?;
                if negative(r) {
                    return Err(option_error(
                        start,
                        "distance.negative",
                        "Distance cannot be negative",
                        Vec::new(),
                    ));
                }
                self.distance = Some(r);
            }
            "x_rotation" => {
                once(!again)?;
                self.pitch = Some(range(c, false).or_else(|_| angle_range(c, start))?);
            }
            "y_rotation" => {
                once(!again)?;
                self.yaw = Some(range(c, false).or_else(|_| angle_range(c, start))?);
            }
            "level" => {
                once(!again)?;
                let r = range(c, true)?;
                if negative(r) {
                    return Err(option_error(
                        start,
                        "level.negative",
                        "Level shouldn't be negative",
                        Vec::new(),
                    ));
                }
                self.level = Some(r);
            }
            "name" => {
                let w = wanted(c)?;
                once(self.names.iter().all(|o| o.not) && (w.not || !again))?;
                self.names.push(w);
            }
            "gamemode" => {
                let w = wanted(c)?;
                once(self.modes.iter().all(|o| o.not) && (w.not || !again))?;
                if !["survival", "creative", "adventure", "spectator"].contains(&w.value.as_str()) {
                    return Err(option_error(
                        start,
                        "mode.invalid",
                        "Invalid or unknown game mode '%s'",
                        vec![w.value.into()],
                    ));
                }
                self.modes.push(w);
            }
            "type" => {
                once(self.base != Base::Players)?;
                let not = c.eat("!");
                c.skip_space();
                let tag = c.eat("#");
                let id = c.id()?;
                once(self.types.iter().all(|o| o.not) && (not || !again))?;
                if !tag && !levitas_registry::entity_type::NAMES.contains(&id.as_str()) {
                    return Err(option_error(
                        start,
                        "type.invalid",
                        "Invalid or unknown entity type '%s'",
                        vec![id.into()],
                    ));
                }
                let value = if tag { format!("#{id}") } else { id };
                self.types.push(Wanted { not, value });
            }
            "tag" => self.tags.push(wanted(c)?),
            "team" => {
                let w = wanted(c)?;
                once(self.teams.iter().all(|o| o.not) && (w.not || !again))?;
                self.teams.push(w);
            }
            "predicate" => {
                let not = c.eat("!");
                c.skip_space();
                self.predicates.push(Wanted {
                    not,
                    value: c.id()?,
                });
            }
            "nbt" => {
                let not = c.eat("!");
                c.skip_space();
                self.nbt.push((not, c.compound()?));
            }
            "scores" => {
                once(!again)?;
                self.scores = entries(c, |c| Ok(c.word().to_owned()), |c| range(c, true))?;
            }
            "advancements" => {
                once(!again)?;
                let progress = |c: &mut Cursor| -> Parsed<Progress> {
                    if c.peek() == Some('{') {
                        let some = entries(c, |c| c.string(), |c| c.bool())?;
                        return Ok(Progress::Criteria(some));
                    }
                    Ok(Progress::Done(c.bool()?))
                };
                self.advancements = entries(c, |c| c.id(), progress)?;
            }
            "limit" => {
                once(self.base != Base::Oneself && !again)?;
                let n = c.int()?;
                if n < 1 {
                    return Err(option_error(
                        start,
                        "limit.toosmall",
                        "Limit must be at least 1",
                        Vec::new(),
                    ));
                }
                self.limit = n as usize;
            }
            "sort" => {
                once(self.base != Base::Oneself && !again)?;
                self.sort = match c.word() {
                    "nearest" => Sort::Nearest,
                    "furthest" => Sort::Furthest,
                    "random" => Sort::Random,
                    "arbitrary" => Sort::Arbitrary,
                    other => {
                        return Err(option_error(
                            start,
                            "sort.irreversible",
                            "Invalid or unknown sort type '%s'",
                            vec![other.into()],
                        ))
                    }
                }
            }
            _ => {
                return Err(option_error(
                    at,
                    "unknown",
                    "Unknown option '%s'",
                    vec![key.into()],
                ))
            }
        }
        Ok(())
    }

    /// Whether it means players only.
    pub(super) fn only_players(&self) -> bool {
        match self.base {
            Base::Named => parse_uuid(&self.word).is_none(),
            // Whether that is a player shows when it is looked for.
            Base::Oneself => true,
            Base::Players => true,
            Base::Entities => self
                .types
                .iter()
                .any(|t| !t.not && t.value == "minecraft:player"),
        }
    }

    /// Whether it means one target at most.
    pub(super) fn is_single(&self) -> bool {
        self.base == Base::Named || self.limit == 1
    }

    pub(super) fn is_oneself(&self) -> bool {
        self.base == Base::Oneself
    }

    /// Whether it is a name or UUID, not a selector.
    pub(super) fn is_named(&self) -> bool {
        self.base == Base::Named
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

    /// Whether everything it asks for is known of players whom no dimension has yet.
    fn asks_little(&self) -> bool {
        !self.is_local()
            && self.pitch.is_none()
            && self.yaw.is_none()
            && self.tags.is_empty()
            && self.predicates.is_empty()
            && self.nbt.is_empty()
            && self.advancements.is_empty()
    }

    fn fits_player(&self, name: &str, mode: u8, level: i32) -> bool {
        self.modes
            .iter()
            .all(|w| (mode_name(mode) == w.value) != w.not)
            && self.level.is_none_or(|r| r.has(f64::from(level)))
            && self.names.iter().all(|w| (w.value == name) != w.not)
    }

    fn fits_type(&self, kind: &str) -> bool {
        self.types.iter().all(|w| match w.value.strip_prefix('#') {
            Some(tag) => entity_has_tag(kind, tag) != w.not,
            None => (w.value == kind) != w.not,
        })
    }

    fn fits_board(&self, w: &World, holder: &str) -> bool {
        if self.teams.is_empty() && self.scores.is_empty() {
            return true;
        }
        let b = w.board.lock();
        let team = b.team_of.get(holder).map_or("", String::as_str);
        self.teams.iter().all(|w| (team == w.value) != w.not)
            && self.scores.iter().all(|(o, range)| {
                let score = b.score(holder, o);
                score.is_some_and(|s| range.has(f64::from(s.value)))
            })
    }

    /// Whether an entity of this dimension is one of those meant. What takes longest to
    /// find out comes last.
    fn fits(&self, w: &World, src: &Source, s: &Seen) -> bool {
        if !self.fits_type(s.kind) {
            return false;
        }
        match s.player {
            Some(p) => {
                if !self.fits_player(&p.profile.name, p.mode, p.xp_level) {
                    return false;
                }
            }
            None => {
                let named = |w: &Wanted| (s.called() == w.value) != w.not;
                // `gamemode=!creative` is true of anything that has none.
                let modes = self.modes.iter().all(|w| w.not);
                if self.level.is_some() || !modes || !self.names.iter().all(named) {
                    return false;
                }
            }
        }
        let origin = self.origin(src);
        if self
            .distance
            .is_some_and(|r| !r.has(distance(s.pos, origin)))
        {
            return false;
        }
        if self.size.iter().any(Option::is_some) {
            let (width, height) = w.size_of(s.id);
            // The box includes the block it ends in, and any part of the entity will do.
            let inside = (0..3).all(|i| {
                let d = self.size[i].unwrap_or(0.0);
                let (from, to) = (origin[i] + d.min(0.0), origin[i] + d.max(0.0) + 1.0);
                let (below, above) = match i {
                    1 => (0.0, height),
                    _ => (width / 2.0, width / 2.0),
                };
                s.pos[i] + above > from && s.pos[i] - below < to
            });
            if !inside {
                return false;
            }
        }
        if !self.pitch.is_none_or(|r| r.has_angle(f64::from(s.pitch)))
            || !self.yaw.is_none_or(|r| r.has_angle(f64::from(s.yaw)))
        {
            return false;
        }
        if !self.tags.is_empty() {
            let tags = w.tags_of(s.id);
            let has = |t: &Wanted| match t.value.as_str() {
                "" => tags.is_empty() != t.not,
                tag => tags.iter().any(|t| t == tag) != t.not,
            };
            if !self.tags.iter().all(has) {
                return false;
            }
        }
        let board = !self.teams.is_empty() || !self.scores.is_empty();
        if board && !self.fits_board(w, &holder_of(s)) {
            return false;
        }
        for (id, progress) in &self.advancements {
            let Some(p) = s.player else { return false };
            if !w.advancement_is(p, id, progress) {
                return false;
            }
        }
        if !self.nbt.is_empty() {
            let nbt = Tag::Compound(w.entity_nbt(s.id).unwrap_or_default());
            let has = |(not, wanted): &(bool, Compound)| {
                crate::snbt::matches(&Tag::Compound(wanted.clone()), &nbt) != *not
            };
            if !self.nbt.iter().all(has) {
                return false;
            }
        }
        self.predicates
            .iter()
            .all(|p| w.predicate_holds(&p.value, Some(s.id), s.pos) != p.not)
    }
}

/// Angles may go backwards: `170..-170` is what lies around 180.
fn angle_range(c: &mut Cursor, start: usize) -> Parsed<Range> {
    c.at = start;
    let a = c.take_while(|ch| ch.is_ascii_digit() || ch == '-');
    if !c.eat("..") {
        return Err(c.fail(
            "argument.range.empty",
            "Expected value or range of values",
            Vec::new(),
        ));
    }
    let b = c.take_while(|ch| ch.is_ascii_digit() || ch == '-');
    Ok(Range(a.parse().ok(), b.parse().ok()))
}

/// Reads `{key=value,...}`.
fn entries<K, V>(
    c: &mut Cursor,
    key: impl Fn(&mut Cursor) -> Parsed<K>,
    value: impl Fn(&mut Cursor) -> Parsed<V>,
) -> Parsed<Vec<(K, V)>> {
    let mut out = Vec::new();
    c.expect('{')?;
    loop {
        c.skip_space();
        if c.eat("}") {
            return Ok(out);
        }
        let k = key(c)?;
        c.skip_space();
        c.expect('=')?;
        c.skip_space();
        out.push((k, value(c)?));
        c.skip_space();
        if !c.eat(",") && c.peek() != Some('}') {
            return Err(c.fail("parsing.expected", "Expected '%s'", vec!["}".into()]));
        }
    }
}

pub(super) fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

pub(super) fn full_name(name: &str) -> String {
    full_id(name).unwrap_or_else(|| name.to_owned())
}

pub(super) fn mode_name(mode: u8) -> &'static str {
    match mode {
        0 => "survival",
        1 => "creative",
        2 => "adventure",
        _ => "spectator",
    }
}

/// Whether an entity type is in a tag of the game's data.
pub(super) fn entity_has_tag(kind: &str, tag: &str) -> bool {
    let names = levitas_registry::entity_type::NAMES;
    let Some(id) = names.iter().position(|n| **n == *kind) else {
        return false;
    };
    levitas_registry::TagRegistry::get("minecraft:entity_type")
        .is_some_and(|t| t.members(tag).binary_search(&(id as i64)).is_ok())
}

impl mobs::Mob {
    /// Its own name, or what its kind is called.
    pub(super) fn called(&self) -> &str {
        self.name.unwrap_or(self.kind.display())
    }
}

impl World {
    /// Width and height of an entity.
    pub(super) fn size_of(&self, id: i32) -> (f64, f64) {
        if self.players.contains_key(&id) {
            return (0.6, 1.8);
        }
        match self.mobs.get(&id) {
            Some(m) => m.size(),
            None if self.items.contains_key(&id) => (0.25, 0.25),
            None if self.armor_stands.contains_key(&id) => (0.5, 1.975),
            None if self.boats.contains_key(&id) => (1.375, 0.5625),
            None if self.stills.contains_key(&id) => (0.0, 0.0),
            None => (0.5, 0.5),
        }
    }

    /// Whether a player's advancement is as a selector asks.
    fn advancement_is(&self, p: &Player, id: &str, wanted: &Progress) -> bool {
        let tree = super::advancements::tree();
        let Some(index) = tree.index(id) else {
            return false;
        };
        match wanted {
            Progress::Done(done) => p.advancements.is_done(index) == *done,
            Progress::Criteria(all) => {
                let saved = p.advancements.to_json();
                all.iter()
                    .all(|(name, met)| saved[id]["criteria"][name].is_string() == *met)
            }
        }
    }

    /// The dimensions a selector's targets may be in, that of the command first.
    pub(super) fn dimensions_for(&self, src: &Source, s: &Selector) -> Vec<Dimension> {
        if let (Base::Oneself, Some((id, dimension))) = (s.base, src.who) {
            let now = self.tab.place_of(id).unwrap_or(dimension);
            // An entity that is no player is where it was, or gone.
            return vec![if src.player { now } else { dimension }];
        }
        if s.base == Base::Oneself {
            return vec![self.dimension]; // which finds that nobody runs it
        }
        let mut all = vec![src.dimension];
        if !s.is_local() {
            all.extend(Dimension::ALL.into_iter().filter(|&d| {
                d != src.dimension && (d == self.dimension || self.links.contains_key(&d))
            }));
        }
        if s.base != Base::Entities && !s.is_local() && parse_uuid(&s.word).is_none() {
            // Players are known to be somewhere: no need to ask where none is.
            let present = self.tab.present();
            let any_unlisted = !self.players.is_empty() && present.is_empty();
            all.retain(|&d| {
                any_unlisted || d == src.dimension || present.iter().any(|p| p.dimension == d)
            });
        }
        all
    }

    /// Finds those of this dimension a selector may mean.
    pub(super) fn find(&mut self, src: &Source, s: &Selector) -> Parsed<Vec<Found>> {
        let mut out = Vec::new();
        let uuid = (s.base == Base::Named)
            .then(|| parse_uuid(&s.word))
            .flatten();
        if s.base == Base::Oneself {
            let Some((id, _)) = src.who else {
                return Err(Fail::new(
                    "permissions.requires.entity",
                    "An entity is required to run this command here",
                    Vec::new(),
                ));
            };
            if let Some(seen) = self.entity(id) {
                let local = s.is_local() && src.dimension != self.dimension;
                if !local && s.fits(self, src, &seen) {
                    out.push(Found::of(self, &seen));
                }
                return Ok(out);
            }
        } else {
            let players = s.base == Base::Players || (s.base == Base::Named && uuid.is_none());
            self.each_entity(players, &mut |seen| {
                let named = match (s.base, uuid) {
                    (Base::Named, Some(uuid)) => seen.uuid == uuid,
                    (Base::Named, None) => {
                        let name = seen.name.unwrap_or_default();
                        name.eq_ignore_ascii_case(&s.word)
                    }
                    _ => true,
                };
                if named && s.fits(self, src, &seen) {
                    out.push(Found::of(self, &seen));
                }
            });
        }
        // Players on their way here are reached once they appear.
        let coming = s.asks_little() && s.fits_type("minecraft:player");
        for p in self.tab.present().into_iter().filter(|_| coming) {
            let meant = match s.base {
                Base::Oneself => src.who.is_some_and(|(id, _)| id == p.id),
                Base::Named => match uuid {
                    Some(uuid) => p.uuid == uuid,
                    None => p.name.eq_ignore_ascii_case(&s.word),
                },
                _ => true,
            };
            let known = s.fits_player(&p.name, p.mode, p.level) && s.fits_board(self, &p.name);
            if meant && known && p.dimension == self.dimension && !self.players.contains_key(&p.id)
            {
                out.push(Found {
                    id: p.id,
                    uuid: p.uuid,
                    dimension: self.dimension,
                    pos: src.pos,
                    yaw: 0.0,
                    pitch: 0.0,
                    player: true,
                    kind: "minecraft:player".to_owned(),
                    text: self.dressed(&p.name, p.name.as_str().into()),
                    name: p.name,
                });
            }
        }
        Ok(out)
    }

    /// Sorts what was found in all dimensions, and keeps as many as the selector wants.
    /// Those in the command's own dimension are the nearest.
    pub(super) fn pick(&mut self, src: &Source, s: &Selector, found: Vec<Found>) -> Vec<Found> {
        let mut found = found;
        found.sort_by_key(|f| f.id);
        found.dedup_by_key(|f| f.id);
        let origin = s.origin(src);
        let far = |f: &Found| (f.dimension != src.dimension, distance(f.pos, origin));
        let nearer = |a: &Found, b: &Found| {
            let (a, b) = (far(a), far(b));
            a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
        };
        match s.sort {
            Sort::Nearest => found.sort_by(nearer),
            Sort::Furthest => found.sort_by(|a, b| nearer(b, a)),
            Sort::Random => {
                for i in 0..found.len().min(s.limit) {
                    let left = (found.len() - i) as u32;
                    found.swap(i, i + self.rng.below(left) as usize);
                }
            }
            Sort::Arbitrary => {}
        }
        found.truncate(s.limit);
        found
    }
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
        let s = Selector::parse(
            "@a[ tag = !a, tag=b, team=, scores={x=1..,y=..-3}, nbt={a:1b}, \
             advancements={story/root=true,a:b={c=false}}, name=\"a b\", predicate=!x:y ]",
        )
        .unwrap();
        assert_eq!(s.tags.len(), 2);
        assert_eq!(s.teams[0].value, "");
        assert_eq!(s.scores[1], ("y".to_owned(), Range(None, Some(-3.0))));
        assert_eq!(s.advancements.len(), 2);
        assert_eq!(s.names[0].value, "a b");
        for wrong in [
            "@x",
            "@",
            "@a[",
            "@a[foo=1]",
            "@a[distance=-1]",
            "@a[distance=5..2]",
            "@a[type=cow]",
            "@e[type=dragonfly]",
            "@e[type=cow,type=pig]",
            "@e[limit=0]",
            "@s[limit=1]",
            "@e[sort=up]",
            "@e[level]",
            "@e[nbt=5]",
            "@e[x=1,x=2]",
            "a_name_that_is_much_too_long",
        ] {
            assert!(Selector::parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn ranges_include_their_ends_and_angles_wrap_around() {
        let r = Range(Some(2.0), Some(4.0));
        assert!(r.has(2.0) && r.has(4.0) && !r.has(4.1));
        let s = Selector::parse("@a[y_rotation=170..-170]").unwrap();
        let r = s.yaw.unwrap();
        assert!(r.has_angle(180.0) && r.has_angle(-175.0) && !r.has_angle(0.0));
    }
}
