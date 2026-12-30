//! Moving players between dimensions. Each dimension is its own world task, so a
//! traveller is handed over whole: the old dimension lets go of them, points their
//! connection at the new one, and sends them there with everything they carry.

use tokio::sync::watch;

use super::dimension::Dimension;
use super::*;

/// Where a connection sends its events: the dimension its player is in.
pub type Route = watch::Sender<mpsc::Sender<Event>>;

/// How a player comes into a dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// Logging in, having logged out here.
    Login,
    /// Respawning here after dying elsewhere.
    Respawn,
    /// Through a Nether portal: they come out of one here.
    NetherPortal,
    /// Through an End portal: onto the End's platform, or back to their spawn point.
    EndPortal,
    /// Sent by a command, to the position given.
    Command,
}

/// A player on their way into this dimension.
pub struct Arrival {
    pub(super) id: i32,
    pub(super) player: Box<Player>,
    pub(super) via: Via,
}

/// What the data-kept field of the respawn packet keeps: attributes and entity data.
const KEEP_ALL_DATA: u8 = 0x03;

impl World {
    /// Hands player `id` over to `to`, arriving at `pos`. Returns whether they left.
    pub(super) fn travel(&mut self, id: i32, to: Dimension, pos: [f64; 3]) -> bool {
        self.hand_over(id, to, Some(pos), Via::Command)
    }

    /// Sends player `id` through a portal to `to`, to come out near `pos`.
    pub(super) fn hand_over_through_portal(&mut self, id: i32, to: Dimension, pos: [f64; 3]) {
        self.hand_over(id, to, Some(pos), Via::NetherPortal);
    }

    pub(super) fn hand_over(
        &mut self,
        id: i32,
        to: Dimension,
        pos: Option<[f64; 3]>,
        via: Via,
    ) -> bool {
        let logging_in = via == Via::Login;
        if !logging_in {
            self.get_off(id);
        }
        let Some(link) = self.links.get(&to).cloned() else {
            return false;
        };
        if !logging_in {
            self.wake_up(id);
            self.close_container(id);
            self.leave_fight(id);
            self.leave_raids(id);
            self.holder_leaves(id, false);
            super::anger::player_leaves(self, id);
        }
        let Some(mut player) = self.players.remove(&id) else {
            return false;
        };
        // Warden warnings go with them, as part of their saved data.
        let uuid = player.profile.uuid;
        super::wardens::write_tracker(self, uuid, &mut player.saved_extra);
        super::wardens::forget_tracker(self, uuid);
        if !logging_in {
            self.broadcast(
                Writer::packet(clientbound::REMOVE_ENTITIES)
                    .varint(1)
                    .varint(id),
                None,
            );
        }
        if let Some(pos) = pos {
            player.pos = pos;
            player.sent_pos = pos;
            player.center = (
                (pos[0] / 16.0).floor() as i32,
                (pos[2] / 16.0).floor() as i32,
            );
        }
        if std::mem::take(&mut player.credits) {
            player.alive = true; // moved by a command while the credits rolled
        }
        // The client forgets its chunks and entities when it changes dimension.
        player.loaded.clear();
        player.sent_attributes = None;
        player.digging = None;
        player.eating = None;
        player.drawing = None;
        player.lowered = None;
        player.blocking = None;
        player.using_spyglass = None;
        player.brushing = None;
        // Every dimension counts its own ticks: what is left of a wait goes along.
        player.shield_ready = player.shield_ready.saturating_sub(self.tick);
        player.pearl_ready = player.pearl_ready.saturating_sub(self.tick);
        player.chorus_ready = player.chorus_ready.saturating_sub(self.tick);
        player.step = Default::default();
        player.fall_distance = 0.0;
        if let Some(route) = &player.route {
            route.send_replace(link.clone());
        }
        let arrival = Arrival {
            id,
            player: Box::new(player),
            via,
        };
        tokio::spawn(async move {
            let _ = link.send(Event::Arrive(Box::new(arrival))).await;
        });
        true
    }

    /// A player arriving from another dimension, or logging in to this one.
    pub(super) fn arrive(&mut self, arrival: Arrival) {
        let Arrival { id, player, via } = arrival;
        super::wardens::read_tracker(self, player.profile.uuid, &player.saved_extra);
        let mut player = *player;
        player.attack_reset = self.tick;
        player.shield_ready += self.tick;
        player.pearl_ready += self.tick;
        player.chorus_ready += self.tick;
        self.players.insert(id, player);
        let exit = match via {
            Via::Login => {
                self.welcome(id);
                return;
            }
            Via::Respawn => {
                self.respawn(id);
                return;
            }
            Via::NetherPortal => {
                let near = self.players[&id].pos;
                Some(self.portal_exit(near))
            }
            Via::EndPortal if self.dimension == Dimension::End => Some(self.end_platform()),
            Via::EndPortal => Some(self.respawn_point(id)),
            Via::Command => None,
        };
        if let Some(exit) = exit {
            let p = self.players.get_mut(&id).expect("just arrived");
            p.pos = exit;
            p.sent_pos = exit;
            p.center = (
                (exit[0] / 16.0).floor() as i32,
                (exit[2] / 16.0).floor() as i32,
            );
        }
        let p = &self.players[&id];
        let (pos, yaw, pitch, mode) = (p.pos, p.yaw, p.pitch, p.mode);
        let respawn = spawn_info(
            Writer::packet(clientbound::RESPAWN),
            mode,
            self.dimension,
            p.last_death,
        )
        .u8(KEEP_ALL_DATA);
        self.send(id, respawn);
        self.send(
            id,
            Writer::packet(clientbound::GAME_EVENT)
                .u8(GAME_EVENT_START_WAITING_FOR_CHUNKS)
                .f32(0.0),
        );
        self.update_view(id);
        self.send(id, position_packet(pos, yaw, pitch));
        self.send_status(id);
        self.send_time_and_weather(id);
        self.send_entities_to(id);
        for packet in spawn_player(id, &self.players[&id]) {
            self.broadcast(packet, Some(id));
        }
        self.send(id, super::player_data(id, &self.players[&id]));
        if matches!(via, Via::NetherPortal | Via::EndPortal) {
            self.after_portal_arrival(id);
        }
        // Portals lead between two known dimensions; a command could come from either.
        let here = self.dimension;
        let from = match via {
            Via::NetherPortal if here == Dimension::Nether => Some(Dimension::Overworld),
            Via::NetherPortal => Some(Dimension::Nether),
            Via::EndPortal if here == Dimension::End => Some(Dimension::Overworld),
            Via::EndPortal => Some(Dimension::End),
            _ => None,
        };
        self.advance(
            id,
            super::advancements::Trigger::ChangedDimension {
                from: from.map_or("", Dimension::name),
                to: here.name(),
            },
        );
    }

    /// Sends a message to everyone in every dimension but player `except`.
    pub(super) fn announce_except(&mut self, packet: Writer, except: i32) {
        let f = frame(packet);
        for (&id, p) in self.players.iter_mut() {
            if id != except {
                p.deliver(&f);
            }
        }
        self.forward(f);
    }

    /// Sends a private message to the player of this name in another dimension.
    pub(super) fn direct_elsewhere(&mut self, name: &str, packet: Writer) {
        let f = frame(packet);
        for link in self.links.values() {
            let (link, f, name) = (link.clone(), f.clone(), name.to_owned());
            tokio::spawn(async move {
                let _ = link.send(Event::Direct { name, frame: f }).await;
            });
        }
    }

    fn forward(&mut self, f: Frame) {
        for (&dimension, link) in &self.links {
            let forwarder = self.forwarders.entry(dimension).or_insert_with(|| {
                // Sends one message at a time, so they keep their order.
                let (tx, mut rx) = mpsc::unbounded_channel::<Frame>();
                let link = link.clone();
                tokio::spawn(async move {
                    while let Some(frame) = rx.recv().await {
                        if link.send(Event::Announce { frame }).await.is_err() {
                            return;
                        }
                    }
                });
                tx
            });
            let _ = forwarder.send(f.clone());
        }
    }

    /// Sends a message to everyone in every dimension.
    pub(super) fn announce(&mut self, packet: Writer) {
        let f = frame(packet);
        for p in self.players.values_mut() {
            p.deliver(&f);
        }
        self.forward(f);
    }
}
