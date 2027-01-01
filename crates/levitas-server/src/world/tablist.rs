//! The player list every client shows, shared by all dimensions.
//!
//! Each dimension is a world of its own, but a player is in one list for the whole
//! server: a client needs a player's entry to show their entity, wherever they log in
//! and whichever dimension they travel to, and drops it only when they leave the game.
//! So the entries live here, in one place, shared by the dimensions of a server (a
//! [`TabList`] handle each), rather than in each dimension's players.

use levitas_world::hash::HashSet;
use std::sync::{Arc, Mutex};

use super::dimension::Dimension;
use crate::auth::Property;

#[derive(Clone)]
struct Entry {
    uuid: u128,
    name: String,
    properties: Vec<Property>,
    mode: u8,
    /// The entity they are, their experience level, and which dimension they are in or
    /// on their way to; `None` until they are in one.
    place: Option<(i32, Dimension)>,
    level: i32,
    /// How long their client takes to answer, in milliseconds.
    ping: i32,
    /// Logins with this UUID that have not left yet: a second login does not end the
    /// first one, and the entry stays until both are gone.
    sessions: u32,
}

/// A player online, as far as every dimension knows them.
#[derive(Debug, Clone, PartialEq)]
pub struct Present {
    pub id: i32,
    pub uuid: u128,
    pub name: String,
    pub mode: u8,
    pub level: i32,
    pub dimension: Dimension,
}

/// The server's player list; clones share it.
#[derive(Clone, Default)]
pub struct TabList(Arc<Mutex<Vec<Entry>>>, Arc<Mutex<HashSet<u128>>>);

impl TabList {
    fn list(&self) -> std::sync::MutexGuard<'_, Vec<Entry>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Notes that a player is about to play, wherever they will: from reading their
    /// saved data until it is saved again when they leave. `false` if they already do.
    pub fn claim(&self, uuid: u128) -> bool {
        self.1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(uuid)
    }

    /// The player left, and is saved.
    pub fn release(&self, uuid: u128) {
        self.1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&uuid);
    }

    /// Adds a player who logged in (or updates their entry).
    pub fn add(&self, uuid: u128, name: &str, properties: &[Property], mode: u8) {
        let mut list = self.list();
        let sessions = list
            .iter()
            .find(|e| e.uuid == uuid)
            .map_or(0, |e| e.sessions);
        let place = list.iter().find(|e| e.uuid == uuid).and_then(|e| e.place);
        list.retain(|e| e.uuid != uuid);
        list.push(Entry {
            uuid,
            name: name.to_owned(),
            properties: properties.to_vec(),
            mode,
            place,
            level: 0,
            ping: 0,
            sessions: sessions + 1,
        });
    }

    /// A login of this player left the game. Returns whether that was their last one,
    /// so their entry is gone.
    pub fn remove(&self, uuid: u128) -> bool {
        let mut list = self.list();
        let Some(e) = list.iter_mut().find(|e| e.uuid == uuid) else {
            return false;
        };
        e.sessions = e.sessions.saturating_sub(1);
        if e.sessions > 0 {
            return false;
        }
        list.retain(|e| e.uuid != uuid);
        true
    }

    /// Whether this player is online, in whichever dimension.
    pub fn has(&self, uuid: u128) -> bool {
        self.list().iter().any(|e| e.uuid == uuid)
    }

    /// The player's entity is `id`, in `dimension` or about to be.
    pub fn set_place(&self, uuid: u128, id: i32, dimension: Dimension) {
        if let Some(e) = self.list().iter_mut().find(|e| e.uuid == uuid) {
            e.place = Some((id, dimension));
        }
    }

    /// The dimension the player who is entity `id` is in, or on their way to.
    pub fn place_of(&self, id: i32) -> Option<Dimension> {
        self.list()
            .iter()
            .filter_map(|e| e.place)
            .find(|&(other, _)| other == id)
            .map(|(_, dimension)| dimension)
    }

    pub fn set_level(&self, uuid: u128, level: i32) {
        if let Some(e) = self.list().iter_mut().find(|e| e.uuid == uuid) {
            e.level = level;
        }
    }

    pub fn set_ping(&self, uuid: u128, ping: i32) {
        if let Some(e) = self.list().iter_mut().find(|e| e.uuid == uuid) {
            e.ping = ping;
        }
    }

    /// A tab list update with everyone's ping.
    pub fn pings(&self) -> levitas_protocol::Writer {
        use levitas_registry::packet::play::clientbound;
        const UPDATE_LATENCY: u8 = 0x10;
        let list = self.list();
        let packet = levitas_protocol::Writer::packet(clientbound::PLAYER_INFO_UPDATE)
            .u8(UPDATE_LATENCY)
            .varint(list.len() as i32);
        list.iter()
            .fold(packet, |w, e| w.uuid(e.uuid).varint(e.ping))
    }

    /// Everyone online, in the order they came.
    pub fn present(&self) -> Vec<Present> {
        self.list()
            .iter()
            .filter_map(|e| {
                let (id, dimension) = e.place?;
                Some(Present {
                    id,
                    uuid: e.uuid,
                    name: e.name.clone(),
                    mode: e.mode,
                    level: e.level,
                    dimension,
                })
            })
            .collect()
    }

    pub fn set_mode(&self, uuid: u128, mode: u8) {
        if let Some(e) = self.list().iter_mut().find(|e| e.uuid == uuid) {
            e.mode = mode;
        }
    }

    /// A tab list update adding these players (`only`: just that one; otherwise everyone).
    pub fn packet(&self, only: Option<u128>) -> levitas_protocol::Writer {
        use levitas_registry::packet::play::clientbound;
        let list = self.list();
        let entries: Vec<&Entry> = list
            .iter()
            .filter(|e| only.is_none_or(|u| e.uuid == u))
            .collect();
        let mut packet = levitas_protocol::Writer::packet(clientbound::PLAYER_INFO_UPDATE)
            .u8(super::PLAYER_INFO_ACTIONS)
            .varint(entries.len() as i32);
        for e in entries {
            packet = packet.uuid(e.uuid).string(&e.name);
            packet = crate::connection::write_properties(packet, &e.properties)
                .varint(i32::from(e.mode)) // update game mode
                .bool(true) // update listed
                .varint(e.ping); // update latency
        }
        packet
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl TabList {
        fn named(&self, name: &str) -> Option<String> {
            let list = self.list();
            let e = list.iter().find(|e| e.name.eq_ignore_ascii_case(name))?;
            Some(e.name.clone())
        }
    }

    #[test]
    fn the_list_follows_logins_modes_and_leaving() {
        let tabs = TabList::default();
        let (a, b) = (0xA11CE, 0xB0B);
        tabs.add(a, "TabAlice", &[], 0);
        tabs.add(b, "TabBob", &[], 1);
        assert!(tabs.has(a));
        assert_eq!(tabs.named("tabbob").as_deref(), Some("TabBob"));
        // Another server's list is its own.
        assert!(TabList::default().named("tabalice").is_none());
        tabs.set_mode(b, 0);
        // Only the asked-for player, in the layout of a tab list update.
        let frame = tabs.packet(Some(b)).into_frame();
        let mut r = levitas_protocol::Reader::new(&frame);
        r.varint().unwrap(); // length
        r.varint().unwrap(); // packet ID
        r.u8().unwrap(); // actions
        assert_eq!(r.varint().unwrap(), 1);
        assert_eq!(r.uuid().unwrap(), b);
        assert_eq!(r.string(16).unwrap(), "TabBob");
        // A second login of Alice: her entry stays until both have left.
        tabs.add(a, "TabAlice", &[], 0);
        assert!(!tabs.remove(a));
        assert!(tabs.named("TabAlice").is_some());
        assert!(tabs.remove(a));
        assert!(tabs.remove(b));
        assert!(tabs.named("TabAlice").is_none());
    }
}
