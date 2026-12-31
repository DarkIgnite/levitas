//! What flies or burns down is saved like everything else: lit TNT and thrown things with
//! the chunk they are in, and ender pearls with the player who threw them. A player who
//! leaves the game takes their pearls along; they fly on, in the dimension they were in,
//! once the player is back (Minecraft Wiki: TNT, Ender Pearl; Player.dat format). Pearls
//! they have in other dimensions stay there, saved with their chunk, and wait for them.

use levitas_nbt::{Compound, Tag};

use super::crossing::{Cargo, Traveller, Way};
use super::dimension::Dimension;
use super::saved_entities::triple_of;
use super::thrown::Thrown;
use super::tnt::PrimedTnt;
use super::*;

/// The pearls in a player's saved data, and where each is.
const PEARLS_KEY: &str = "ender_pearls";
const PEARL_DIMENSION: &str = "ender_pearl_dimension";

impl World {
    /// The saved forms of those in this chunk. Pearls of players here are not among them.
    pub(super) fn saved_flights(&self, chunk: (i32, i32)) -> Vec<Compound> {
        let mut out: Vec<Compound> = Vec::new();
        for (&id, t) in &self.tnt {
            if chunk_of(t.pos) == chunk {
                out.push(self.tagged(id, t.to_nbt()));
            }
        }
        for (&id, t) in &self.thrown {
            if chunk_of(t.pos) == chunk && !self.is_players_pearl(t) {
                out.push(self.tagged(id, t.to_nbt()));
            }
        }
        out
    }

    /// The player with this UUID, if they are in this dimension.
    pub(super) fn player_with(&self, uuid: u128) -> Option<i32> {
        self.players
            .iter()
            .find(|(_, p)| p.profile.uuid == uuid)
            .map(|(&id, _)| id)
    }

    /// Whether it is saved with a player here, and not with its chunk.
    fn is_players_pearl(&self, t: &Thrown) -> bool {
        t.is_pearl() && t.owner().is_some_and(|o| self.player_with(o).is_some())
    }

    pub(super) fn flight_chunks(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        let tnt = self.tnt.values().map(|t| chunk_of(t.pos));
        tnt.chain(self.thrown.values().map(|t| chunk_of(t.pos)))
    }

    /// Takes them out of the world with their chunk. Returns whether there were any.
    pub(super) fn unload_flights(&mut self, chunk: (i32, i32)) -> bool {
        let mut gone: Vec<i32> = Vec::new();
        for (&id, t) in &self.tnt {
            if chunk_of(t.pos) == chunk {
                gone.push(id);
            }
        }
        for (&id, t) in &self.thrown {
            if chunk_of(t.pos) == chunk && !self.is_players_pearl(t) {
                gone.push(id);
            }
        }
        for &id in &gone {
            self.tnt.remove(&id);
            self.thrown.remove(&id);
            self.broadcast(items::remove_entity(id), None);
        }
        !gone.is_empty()
    }

    /// Brings one back from a loaded chunk's entities. Returns whether it was one.
    pub(super) fn load_flight(&mut self, nbt: &Compound, owner: Option<i32>) -> bool {
        let id = next_entity_id();
        let (chunk, packets) = if let Some(t) = PrimedTnt::from_nbt(nbt) {
            let shown = (chunk_of(t.pos), Vec::from(tnt::spawn_packets(id, &t)));
            self.tnt.insert(id, t);
            shown
        } else if let Some(t) = Thrown::from_nbt(nbt, owner.unwrap_or(0)) {
            let packets = vec![thrown::spawn_packet(id, &t), thrown::item_data(id, &t)];
            let shown = (chunk_of(t.pos), packets);
            self.thrown.insert(id, t);
            shown
        } else {
            return false;
        };
        self.crossing.read_rest(id, nbt);
        self.mob_chunks.insert(chunk);
        for packet in packets {
            self.broadcast(packet, None);
        }
        true
    }

    /// A player leaves the game: the pearls they have in flight here are saved with them.
    pub(super) fn take_pearls_along(&mut self, id: i32) {
        let Some(owner) = self.players.get(&id).map(|p| p.profile.uuid) else {
            return;
        };
        let ids: Vec<i32> = self
            .thrown
            .iter()
            .filter(|(_, t)| t.is_pearl() && t.owner() == Some(owner))
            .map(|(&pearl, _)| pearl)
            .collect();
        if ids.is_empty() {
            return;
        }
        let mut saved = Vec::new();
        for pearl in ids {
            if let Some(t) = self.thrown.remove(&pearl) {
                saved.push(Tag::Compound(
                    t.to_nbt().with(PEARL_DIMENSION, self.dimension.name()),
                ));
            }
            self.broadcast(items::remove_entity(pearl), None);
        }
        if let Some(p) = self.players.get_mut(&id) {
            p.saved_extra.insert(PEARLS_KEY, saved);
        }
    }

    /// The player is back, and so are their pearls, wherever they were.
    pub(super) fn pearls_come_along(&mut self, id: i32) {
        let saved = self
            .players
            .get_mut(&id)
            .and_then(|p| p.saved_extra.remove(PEARLS_KEY));
        for nbt in saved.iter().filter_map(Tag::as_list).flatten() {
            let Some(nbt) = nbt.as_compound() else {
                continue;
            };
            let (Some(pearl), Some(pos)) = (Thrown::from_nbt(nbt, id), triple_of(nbt, "Pos"))
            else {
                continue;
            };
            let to = nbt
                .str(PEARL_DIMENSION)
                .and_then(Dimension::from_name)
                .unwrap_or(self.dimension);
            let traveller = Box::new(Traveller {
                id: next_entity_id(),
                cargo: Cargo::Thrown(pearl),
                size: (0.25, 0.25),
                way: Way::To(pos),
                lead: false,
                riders: Vec::new(),
                cooldown: 1,
                tags: Vec::new(),
                icon: None,
            });
            if to == self.dimension {
                self.entity_comes(traveller);
            } else {
                self.post(to, Event::Cross(traveller));
            }
        }
    }
}
