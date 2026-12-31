//! Boss bars made with commands, following the Minecraft Wiki (Commands/bossbar, Boss
//! bar, and the Boss Event packet). Those of raids, the wither and the dragon are apart
//! from these. They are kept beside the scoreboard (`scoreboard.rs`).

use std::collections::{BTreeMap, BTreeSet};

use levitas_nbt::{Compound, Tag};
use levitas_protocol::Writer;
use levitas_registry::packet::play::clientbound;

use super::saved_entities::{uuid_ints, uuid_of};
use super::scoreboard::Board;
use crate::text::{Text, WriteText};

pub const COLORS: [&str; 7] = ["pink", "blue", "red", "green", "yellow", "purple", "white"];
pub const STYLES: [&str; 5] = [
    "progress",
    "notched_6",
    "notched_10",
    "notched_12",
    "notched_20",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    /// Only clients use it.
    uuid: u128,
    pub name: Text,
    pub color: u8,
    pub style: u8,
    pub value: i32,
    pub max: i32,
    pub visible: bool,
    /// The UUIDs of the players who see it.
    pub players: BTreeSet<u128>,
    /// `DarkenScreen`, `PlayBossMusic` and `CreateWorldFog`, which only the saved file sets.
    flags: u8,
}

const FLAGS: [&str; 3] = ["DarkenScreen", "PlayBossMusic", "CreateWorldFog"];

#[derive(Default)]
pub struct Bars {
    pub all: BTreeMap<String, Bar>,
    pub changed: bool,
    made: u64,
}

impl Bar {
    fn packet(&self, action: i32) -> Writer {
        let w = Writer::packet(clientbound::BOSS_EVENT)
            .uuid(self.uuid)
            .varint(action);
        let health = (self.value as f32 / self.max.max(1) as f32).clamp(0.0, 1.0);
        match action {
            0 => w
                .component(&self.name)
                .f32(health)
                .varint(i32::from(self.color))
                .varint(i32::from(self.style))
                .u8(self.flags),
            2 => w.f32(health),
            3 => w.component(&self.name),
            4 => w
                .varint(i32::from(self.color))
                .varint(i32::from(self.style)),
            _ => w,
        }
    }
}

impl Bars {
    pub fn add(&mut self, id: &str, name: Text) -> bool {
        if self.all.contains_key(id) {
            return false;
        }
        // A UUID of its own, told apart from entities' by its high half.
        self.made += 1;
        let uuid = u128::from(0x626F_7373_6261_4000u64) << 64
            | u128::from(std::process::id()) << 40
            | u128::from(self.made);
        self.all.insert(
            id.to_owned(),
            Bar {
                uuid,
                name,
                color: 6,
                style: 0,
                value: 0,
                max: 100,
                visible: true,
                players: BTreeSet::new(),
                flags: 0,
            },
        );
        self.changed = true;
        true
    }

    /// The bars a player who joins sees.
    pub fn greeting(&self, uuid: u128) -> Vec<Writer> {
        self.all
            .values()
            .filter(|b| b.visible && b.players.contains(&uuid))
            .map(|b| b.packet(0))
            .collect()
    }

    pub fn save(&self) -> Compound {
        let mut out = Compound::new();
        for (id, b) in &self.all {
            let players: Vec<Tag> = b.players.iter().map(|&p| uuid_ints(p).into()).collect();
            let mut c = Compound::new()
                .with("Name", b.name.tag().clone())
                .with("Visible", b.visible)
                .with("Value", b.value)
                .with("Max", b.max)
                .with("Color", COLORS[usize::from(b.color)])
                .with("Overlay", STYLES[usize::from(b.style)])
                .with("Players", players);
            for (i, flag) in FLAGS.iter().enumerate() {
                c.insert(*flag, b.flags >> i & 1 == 1);
            }
            out.insert(id.as_str(), c);
        }
        out
    }

    pub fn load(&mut self, nbt: &Compound) {
        for (id, tag) in nbt.iter() {
            let Some(c) = tag.as_compound() else { continue };
            self.add(id, c.get("Name").map_or(id.into(), Text::saved));
            let bar = self.all.get_mut(id).expect("just added");
            let one = |key: &str, of: &[&str], other: usize| {
                let place = c.str(key).and_then(|v| of.iter().position(|o| *o == v));
                place.unwrap_or(other) as u8
            };
            bar.visible = c.int("Visible").unwrap_or(1) != 0;
            bar.value = c.int("Value").unwrap_or(0).max(0) as i32;
            bar.max = c.int("Max").unwrap_or(100).clamp(1, i64::from(i32::MAX)) as i32;
            bar.color = one("Color", &COLORS, 6);
            bar.style = one("Overlay", &STYLES, 0);
            for (i, flag) in FLAGS.iter().enumerate() {
                bar.flags |= u8::from(c.int(flag).unwrap_or(0) != 0) << i;
            }
            let uuids = c.list("Players").unwrap_or_default().iter();
            bar.players = uuids
                .filter_map(|p| match p {
                    Tag::IntArray(ints) => uuid_of(ints),
                    _ => None,
                })
                .collect();
        }
    }
}

impl Board {
    pub fn remove_bar(&mut self, id: &str) {
        if let Some(b) = self.bars.all.remove(id) {
            self.bars.changed = true;
            if b.visible {
                self.news.tell(b.packet(1), b.players.into_iter().collect());
            }
        }
    }

    /// Changes a bar and tells who sees it. Returns whether that made a difference.
    pub fn change_bar(&mut self, id: &str, f: impl FnOnce(&mut Bar)) -> bool {
        let Some(bar) = self.bars.all.get_mut(id) else {
            return false;
        };
        let old = bar.clone();
        f(bar);
        if *bar == old {
            return false;
        }
        self.bars.changed = true;
        let seen = |b: &Bar| {
            if b.visible {
                b.players.clone()
            } else {
                BTreeSet::new()
            }
        };
        let (before, now) = (seen(&old), seen(bar));
        self.news
            .tell(bar.packet(1), before.difference(&now).copied().collect());
        self.news
            .tell(bar.packet(0), now.difference(&before).copied().collect());
        let stay: Vec<u128> = now.intersection(&before).copied().collect();
        let changes = [
            (2, (bar.value, bar.max) != (old.value, old.max)),
            (3, bar.name != old.name),
            (4, (bar.color, bar.style) != (old.color, old.style)),
        ];
        for (action, _) in changes.into_iter().filter(|c| c.1) {
            self.news.tell(bar.packet(action), stay.clone());
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::scoreboard::Shared;
    use super::*;

    #[test]
    fn only_who_sees_a_bar_hears_of_it() {
        let s = Shared::default();
        s.with(|b| {
            assert!(b.bars.add("a:b", "Bar".into()) && !b.bars.add("a:b", "Bar".into()));
            assert!(b.change_bar("a:b", |bar| bar.value = 5));
            assert_eq!(b.news.end(), 0);
            b.change_bar("a:b", |bar| bar.players = BTreeSet::from([7]));
            b.change_bar("a:b", |bar| bar.value = 50);
            assert_eq!(b.news.since(0, 7).count(), 2);
            assert_eq!(b.news.since(0, 8).count(), 0);
            assert_eq!(b.bars.greeting(7).len(), 1);
            b.change_bar("a:b", |bar| bar.visible = false);
            assert_eq!(b.bars.greeting(7).len(), 0);
            let mut again = Bars::default();
            again.load(&b.bars.save());
            assert_eq!(again.save(), b.bars.save());
        });
    }
}
