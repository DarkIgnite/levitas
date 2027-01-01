//! Teams, following the Minecraft Wiki (Team, Commands/team, and the Set Player Team
//! packet). They live in the scoreboard and are saved with it (`scoreboard.rs`). Members
//! are players by name and other entities by UUID.

use std::collections::BTreeSet;

use levitas_nbt::{Compound, Tag};
use levitas_protocol::Writer;
use levitas_registry::packet::play::clientbound;

use super::scoreboard::Board;
use super::{uuid_string, World};
use crate::text::{Text, WriteText, COLORS};

/// Who sees name tags or death messages of a team's members, in protocol order.
pub const VISIBILITY: [&str; 4] = ["always", "never", "hideForOtherTeams", "hideForOwnTeam"];
/// Whom members push, in protocol order.
pub const COLLISION: [&str; 4] = ["always", "never", "pushOtherTeams", "pushOwnTeam"];

#[derive(Debug, Clone, PartialEq)]
pub struct Team {
    pub name: Text,
    /// Index into [`COLORS`].
    pub color: Option<u8>,
    pub friendly_fire: bool,
    pub see_invisible: bool,
    /// Indices into [`VISIBILITY`] and [`COLLISION`].
    pub name_tags: u8,
    pub death_messages: u8,
    pub collision: u8,
    pub prefix: Text,
    pub suffix: Text,
    pub members: BTreeSet<String>,
}

impl Team {
    fn new(name: Text) -> Team {
        Team {
            name,
            color: None,
            friendly_fire: true,
            see_invisible: true,
            name_tags: 0,
            death_messages: 0,
            collision: 0,
            prefix: Text::empty(),
            suffix: Text::empty(),
            members: BTreeSet::new(),
        }
    }

    pub fn color_name(&self) -> Option<&'static str> {
        self.color.map(|c| COLORS[usize::from(c)])
    }

    /// `name` the way a member's is shown.
    pub fn dress(&self, name: Text) -> Text {
        let color = |t: Text| match self.color_name() {
            Some(c) => t.or("color", c),
            None => t,
        };
        if self.prefix.is_empty() && self.suffix.is_empty() {
            return color(name);
        }
        color(Text::joined(vec![
            self.prefix.clone(),
            name,
            self.suffix.clone(),
        ]))
    }

    /// Method 0 makes the team, 2 changes it.
    pub(super) fn packet(&self, name: &str, method: u8) -> Writer {
        let w = Writer::packet(clientbound::SET_PLAYER_TEAM)
            .string(name)
            .u8(method)
            .component(&self.name)
            .component(&self.prefix)
            .component(&self.suffix)
            .varint(i32::from(self.name_tags))
            .varint(i32::from(self.collision));
        let w = match self.color {
            Some(c) => w.bool(true).varint(i32::from(c)),
            None => w.bool(false),
        };
        let w = w.u8(u8::from(self.friendly_fire) | u8::from(self.see_invisible) << 1);
        if method == 0 {
            write_members(w, self.members.iter())
        } else {
            w
        }
    }

    pub(super) fn save(&self, name: &str) -> Compound {
        let members: Vec<Tag> = self.members.iter().map(|m| m.as_str().into()).collect();
        let mut c = Compound::new()
            .with("Name", name)
            .with("DisplayName", self.name.tag().clone())
            .with("AllowFriendlyFire", self.friendly_fire)
            .with("SeeFriendlyInvisibles", self.see_invisible)
            .with("NameTagVisibility", VISIBILITY[usize::from(self.name_tags)])
            .with(
                "DeathMessageVisibility",
                VISIBILITY[usize::from(self.death_messages)],
            )
            .with("CollisionRule", COLLISION[usize::from(self.collision)])
            .with("MemberNamePrefix", self.prefix.tag().clone())
            .with("MemberNameSuffix", self.suffix.tag().clone())
            .with("Players", members);
        if let Some(color) = self.color_name() {
            c.insert("TeamColor", color);
        }
        c
    }

    pub(super) fn load(nbt: &Compound) -> Option<(String, Team)> {
        let name = nbt.str("Name")?;
        let text = |key: &str| nbt.get(key).map(Text::saved);
        let flag = |key: &str| nbt.int(key).unwrap_or(1) != 0;
        let one = |key: &str, of: &[&str]| {
            let place = nbt.str(key).and_then(|v| of.iter().position(|o| *o == v));
            place.unwrap_or(0) as u8
        };
        let team = Team {
            color: nbt
                .str("TeamColor")
                .and_then(|v| COLORS.iter().position(|c| *c == v))
                .map(|i| i as u8),
            friendly_fire: flag("AllowFriendlyFire"),
            see_invisible: flag("SeeFriendlyInvisibles"),
            name_tags: one("NameTagVisibility", &VISIBILITY),
            death_messages: one("DeathMessageVisibility", &VISIBILITY),
            collision: one("CollisionRule", &COLLISION),
            prefix: text("MemberNamePrefix").unwrap_or(Text::empty()),
            suffix: text("MemberNameSuffix").unwrap_or(Text::empty()),
            members: nbt
                .list("Players")
                .unwrap_or_default()
                .iter()
                .filter_map(|m| Some(m.as_str()?.to_owned()))
                .collect(),
            ..Team::new(text("DisplayName").unwrap_or(name.into()))
        };
        Some((name.to_owned(), team))
    }
}

fn write_members<'a>(w: Writer, members: impl ExactSizeIterator<Item = &'a String>) -> Writer {
    let mut w = w.varint(members.len() as i32);
    for m in members {
        w = w.string(m);
    }
    w
}

impl Board {
    pub fn add_team(&mut self, name: &str, shown: Text) -> bool {
        if self.teams.contains_key(name) {
            return false;
        }
        let team = Team::new(shown);
        self.news.add(team.packet(name, 0));
        self.teams.insert(name.to_owned(), team);
        self.changed = true;
        true
    }

    pub fn remove_team(&mut self, name: &str) {
        if let Some(team) = self.teams.remove(name) {
            for m in &team.members {
                self.team_of.remove(m);
            }
            let packet = Writer::packet(clientbound::SET_PLAYER_TEAM);
            self.news.add(packet.string(name).u8(1));
            self.changed = true;
        }
    }

    /// Changes a team's options, and tells everyone if that made a difference.
    pub fn change_team(&mut self, name: &str, f: impl FnOnce(&mut Team)) -> bool {
        let Some(team) = self.teams.get_mut(name) else {
            return false;
        };
        let before = team.clone();
        f(team);
        if *team == before {
            return false;
        }
        let packet = team.packet(name, 2);
        self.news.add(packet);
        self.changed = true;
        true
    }

    fn membership(&mut self, member: &str, team: &str, method: u8) {
        let w = Writer::packet(clientbound::SET_PLAYER_TEAM)
            .string(team)
            .u8(method);
        self.news
            .add(write_members(w, [&member.to_owned()].into_iter()));
        self.changed = true;
    }

    /// Puts someone into a team, out of the one they are in.
    pub fn join(&mut self, member: &str, team: &str) {
        if self.team_of.get(member).is_some_and(|t| t == team) || !self.teams.contains_key(team) {
            return;
        }
        self.leave(member);
        let members = &mut self.teams.get_mut(team).expect("checked").members;
        members.insert(member.to_owned());
        self.team_of.insert(member.to_owned(), team.to_owned());
        self.membership(member, team, 3);
    }

    pub fn leave(&mut self, member: &str) -> bool {
        let Some(old) = self.team_of.remove(member) else {
            return false;
        };
        if let Some(team) = self.teams.get_mut(&old) {
            team.members.remove(member);
        }
        self.membership(member, &old, 4);
        true
    }
}

impl World {
    /// The name scoreboards and teams know an entity by.
    pub(super) fn holder(&self, id: i32) -> Option<String> {
        match self.players.get(&id) {
            Some(p) => Some(p.profile.name.clone()),
            None => self.uuid_of_entity(id).map(uuid_string),
        }
    }

    /// A mob is gone for good, and with it its scores and its place in a team.
    pub(super) fn off_the_board(&mut self, uuid: u128) {
        if self.off_the_board_later(uuid) {
            return;
        }
        let name = uuid_string(uuid);
        self.board.with(|b| {
            b.reset(&name, None);
            b.leave(&name);
        });
    }

    /// Whether both are in the same team, and what it allows.
    fn common_team<T>(&self, a: i32, b: i32, f: impl Fn(&Team) -> T) -> Option<T> {
        if !self.board.has_teams() {
            return None;
        }
        let (a, b) = (self.holder(a)?, self.holder(b)?);
        let board = self.board.lock();
        let (name, team) = board.team(&a)?;
        (board.team_of.get(&b) == Some(name)).then(|| f(team))
    }

    /// Whether `a` may not hurt `b`, being in the same team.
    pub(super) fn spares(&self, a: i32, b: i32) -> bool {
        a != b && self.common_team(a, b, |t| !t.friendly_fire) == Some(true)
    }

    /// Whether someone is on the side of a mob: it does not attack its own team.
    pub(super) fn is_ally(&self, mob: &super::mobs::Mob, other: i32) -> bool {
        if !self.board.has_teams() {
            return false;
        }
        let Some(other) = self.holder(other) else {
            return false;
        };
        let board = self.board.lock();
        board
            .team_of
            .get(&uuid_string(mob.uuid))
            .is_some_and(|t| board.team_of.get(&other) == Some(t))
    }

    /// A mob leaves those of its team alone.
    pub(super) fn spare_allies(&self, mob: &mut super::mobs::Mob) {
        if !self.board.has_teams() {
            return;
        }
        for who in [mob.hunting, mob.prey, mob.grudge].into_iter().flatten() {
            if self.is_ally(mob, who) {
                for foe in [&mut mob.hunting, &mut mob.prey, &mut mob.grudge] {
                    *foe = foe.filter(|f| *f != who);
                }
            }
        }
    }

    /// An entity's name as chat shows it: with its team's colours, and for players a click
    /// that whispers to them.
    pub(super) fn dressed(&self, holder: &str, name: Text) -> Text {
        if !self.board.has_teams() {
            return name;
        }
        match self.board.lock().team(holder) {
            Some((_, team)) => team.dress(name),
            None => name,
        }
    }

    /// Sends a death message to whoever the victim's team lets see it.
    pub(super) fn announce_death(&mut self, victim: &str, message: Text) {
        tracing::info!("{}", message.plain());
        let packet = super::chat(&message);
        let team = {
            let b = self.board.lock();
            b.team(victim)
                .map(|(_, t)| (t.death_messages, t.members.clone()))
        };
        let Some((rule, members)) = team.filter(|(rule, _)| *rule != 0) else {
            self.announce(packet);
            return;
        };
        for p in self.tab.present() {
            let own = members.contains(&p.name);
            if (rule == 2 && own) || (rule == 3 && !own) {
                self.send_anywhere(&p.name, super::chat(&message));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::scoreboard::Shared;

    #[test]
    fn members_are_in_one_team_at_a_time() {
        let s = Shared::default();
        s.with(|b| {
            assert!(b.add_team("red", "Red".into()) && b.add_team("blue", "Blue".into()));
            assert!(!b.add_team("red", "Red".into()));
            b.join("Bob", "red");
            b.join("Bob", "blue");
            assert_eq!(b.team("Bob").unwrap().0, "blue");
            assert!(b.teams["red"].members.is_empty());
            assert!(b.change_team("blue", |t| t.color = Some(9)));
            assert!(!b.change_team("blue", |t| t.color = Some(9)));
            let shown = b.teams["blue"].dress("Bob".into());
            assert_eq!(shown.into_compound().str("color"), Some("blue"));
            b.change_team("blue", |t| t.prefix = "<".into());
            assert_eq!(b.teams["blue"].dress("Bob".into()).plain(), "<Bob");
            b.remove_team("blue");
            assert!(b.team("Bob").is_none() && !b.leave("Bob"));
        });
    }
}
