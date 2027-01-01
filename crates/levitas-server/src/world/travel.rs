//! Moving players between dimensions. Each dimension is its own world task, so a
//! traveller is handed over whole: the old dimension lets go of them, points their
//! connection at the new one, and sends them there with everything they carry.
//!
//! Whatever goes from one dimension to another does so as an event, through a queue of
//! its own for each pair of them: the sender never waits for room, and what it sends
//! arrives in the order it was sent.

use tokio::sync::watch;

use super::dimension::Dimension;
use super::portal::{turns, Entry, PLAYER_SIZE};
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
    /// To where their ender pearl landed.
    Pearl,
}

/// A player on their way into this dimension.
pub struct Arrival {
    pub(super) id: i32,
    pub(super) player: Box<Player>,
    pub(super) via: Via,
    /// Where in a Nether portal they went in.
    pub(super) entry: Option<Entry>,
    /// The dimension they come from.
    pub(super) from: Dimension,
}

/// How far from where they arrived a player's first move there may be. Moves they sent
/// before they knew they were in another dimension are further off, and dropped.
const FIRST_MOVE: f64 = 8.0;
/// Ticks after which any move is taken.
const FIRST_MOVE_TICKS: u64 = 200;

/// What the data-kept field of the respawn packet keeps: attributes and entity data.
const KEEP_ALL_DATA: u8 = 0x03;

impl World {
    /// Hands player `id` over to `to`, arriving at `pos`. Returns whether they left.
    pub(super) fn travel(&mut self, id: i32, to: Dimension, pos: [f64; 3]) -> bool {
        self.hand_over(id, to, Some(pos), Via::Command)
    }

    /// Sends player `id`, who went in at `entry`, through a Nether portal to `to`, to
    /// come out near `pos`.
    pub(super) fn hand_over_through_portal(
        &mut self,
        id: i32,
        to: Dimension,
        pos: [f64; 3],
        entry: Entry,
    ) {
        self.send_player(id, to, Some(pos), Via::NetherPortal, Some(entry));
    }

    pub(super) fn hand_over(
        &mut self,
        id: i32,
        to: Dimension,
        pos: Option<[f64; 3]>,
        via: Via,
    ) -> bool {
        self.send_player(id, to, pos, via, None)
    }

    fn send_player(
        &mut self,
        id: i32,
        to: Dimension,
        pos: Option<[f64; 3]>,
        via: Via,
        entry: Option<Entry>,
    ) -> bool {
        if self.crossing.stopping() || !self.links.contains_key(&to) {
            return false;
        }
        let Some(mut arrival) = self.take_player(id, to, pos, via) else {
            return false;
        };
        arrival.entry = entry;
        let route = arrival.player.route.clone();
        self.post(to, Event::Arrive(Box::new(arrival)));
        if let Some(route) = route {
            self.switch_route(&route, to);
        }
        true
    }

    /// Points a player's connection at `to`.
    pub(super) fn switch_route(&self, route: &Route, to: Dimension) {
        if let Some(link) = self.links.get(&to) {
            route.send_replace(link.clone());
        }
    }

    /// Takes player `id` out of this world, to be sent to `to`.
    pub(super) fn take_player(
        &mut self,
        id: i32,
        to: Dimension,
        pos: Option<[f64; 3]>,
        via: Via,
    ) -> Option<Arrival> {
        let logging_in = via == Via::Login;
        if !self.players.contains_key(&id) {
            return None;
        }
        if !logging_in {
            self.get_off(id);
            self.wake_up(id);
            self.save_maps(); // for the other dimension to read
            self.close_container(id);
            self.leave_fight(id);
            self.leave_raids(id);
            self.holder_leaves(id, false);
            super::anger::player_leaves(self, id);
        }
        let mut player = self.players.remove(&id)?;
        // Warden warnings go with them, as part of their saved data.
        let player_at = player.pos;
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
        if !logging_in {
            super::ways::leaves(&mut player, self.dimension, to, player_at);
        }
        if let Some(pos) = pos {
            player.pos = pos;
            player.sent_pos = pos;
            player.center = center_of(pos);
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
        player.shield_ready = player.shield_ready.saturating_sub(self.now());
        player.cooldowns.packed(self.now());
        player.step = Default::default();
        player.fall_distance = 0.0;
        player.in_dimension = to;
        self.tab.set_place(player.profile.uuid, id, to);
        Some(Arrival {
            id,
            player: Box::new(player),
            via,
            entry: None,
            from: self.dimension,
        })
    }

    /// A player arriving from another dimension, or logging in to this one.
    pub(super) fn arrive(&mut self, arrival: Arrival) {
        self.arrive_at(arrival, None);
    }

    /// The same for one whose vehicle or mount came out at `beside`.
    pub(super) fn arrive_at(&mut self, arrival: Arrival, beside: Option<[f64; 3]>) {
        let Arrival {
            id,
            player,
            via,
            entry,
            from,
        } = arrival;
        super::wardens::read_tracker(self, player.profile.uuid, &player.saved_extra);
        let mut player = *player;
        player.attack_reset = self.now();
        player.shield_ready += self.now();
        player.creative_drops = (0, 0);
        player.cooldowns.unpacked(self.now());
        player.in_dimension = self.dimension;
        // Operators may have changed while they were on the way.
        let level = crate::access::level_of(&player.profile.name, player.profile.uuid);
        let op_changed = std::mem::replace(&mut player.level, level) != level;
        self.forget_foreign_maps();
        self.players.insert(id, player);
        if op_changed && via != Via::Login {
            self.send_permissions(id);
        }
        let exit = match via {
            _ if beside.is_some() => beside,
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
                let entry = entry.unwrap_or(Entry::MIDDLE);
                let gate = self.portal_exit(near, entry.along_x);
                if turns(entry, gate) {
                    self.players.get_mut(&id).expect("just arrived").yaw += 90.0;
                }
                let exit = gate.exit(entry, PLAYER_SIZE);
                if self.box_fits(PLAYER_SIZE.0, PLAYER_SIZE.1, exit) {
                    Some(exit)
                } else {
                    Some(gate.exit(entry.centred(), PLAYER_SIZE))
                }
            }
            Via::EndPortal if self.dimension == Dimension::End => Some(self.end_platform()),
            Via::EndPortal => {
                // Back to where they respawn, whichever dimension that is in.
                let home = self.respawn_dimension(id);
                if home != self.dimension && self.hand_over(id, home, None, Via::EndPortal) {
                    return;
                }
                match self.respawn_spot(id, false) {
                    Some(spot) => {
                        self.players.get_mut(&id).expect("just arrived").yaw = spot.yaw;
                        Some(spot.pos)
                    }
                    None if self.dimension != Dimension::Overworld
                        && self.hand_over(id, Dimension::Overworld, None, Via::EndPortal) =>
                    {
                        return;
                    }
                    None => Some(self.spawn),
                }
            }
            Via::Command | Via::Pearl => None,
        };
        if let Some(exit) = exit {
            let p = self.players.get_mut(&id).expect("just arrived");
            p.pos = exit;
            p.sent_pos = exit;
            p.center = center_of(exit);
        }
        let until = self.now() + FIRST_MOVE_TICKS;
        let p = self.players.get_mut(&id).expect("just arrived");
        p.arrived = Some(until);
        p.yaw = p.yaw.rem_euclid(360.0);
        let p = &self.players[&id];
        let (pos, yaw, pitch) = (p.pos, p.yaw, p.pitch);
        let mode = (p.mode, p.previous_mode);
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
        if via == Via::Pearl {
            self.pearl_took(id);
        }
        if from != self.dimension {
            self.nether_travelled(id, from);
            self.advance(
                id,
                super::advancements::Trigger::ChangedDimension {
                    from: from.name(),
                    to: self.dimension.name(),
                },
            );
        }
    }

    /// Whether a move of player `id` to `pos` is one they made before they knew that
    /// they are in another dimension now.
    pub(super) fn stale_move(&mut self, id: i32, pos: [f64; 3]) -> bool {
        let now = self.now();
        let Some(p) = self.players.get_mut(&id) else {
            return true;
        };
        let Some(until) = p.arrived else {
            return false;
        };
        // From where they are by now: they may have been taken on by what they ride.
        let at = p.pos;
        if now < until && (0..3).any(|i| (pos[i] - at[i]).abs() > FIRST_MOVE) {
            return true;
        }
        p.arrived = None;
        false
    }

    /// An ender pearl whose thrower is not here landed at `pos`: it still takes them
    /// there, from whichever dimension they are in.
    pub(super) fn pearl_elsewhere(&mut self, owner: u128, pos: [f64; 3]) {
        let to = self.dimension;
        self.post_all(|_| Event::Pearl { owner, to, pos });
    }

    /// A pearl of the player `owner` landed at `pos` in `to`.
    pub(super) fn pearl_calls(&mut self, owner: u128, to: Dimension, pos: [f64; 3]) {
        let Some(id) = self.player_with(owner) else {
            // They may be about to appear here.
            let coming = self.tab.present().into_iter().any(|p| {
                p.uuid == owner && p.dimension == self.dimension && self.is_expected(p.id)
            });
            if coming {
                self.hold_event(Event::Pearl { owner, to, pos });
            }
            return;
        };
        if self.players.get(&id).is_some_and(|p| p.alive) {
            self.hand_over(id, to, Some(pos), Via::Pearl);
        }
    }

    /// Sends a message to everyone in every dimension but player `except`.
    pub(super) fn announce_except(&mut self, packet: Writer, except: i32) {
        let f = frame(packet);
        for (&id, p) in self.players.iter_mut() {
            if id != except {
                p.deliver(&f);
            }
        }
        for p in self.crossing.waiting_players() {
            p.deliver(&f);
        }
        self.forward(f);
    }

    /// Sends a private message to the player of this name in another dimension.
    pub(super) fn direct_elsewhere(&mut self, name: &str, packet: Writer) {
        self.direct_frame_elsewhere(name, frame(packet));
    }

    pub(super) fn direct_frame_elsewhere(&mut self, name: &str, f: Frame) {
        self.post_all(|_| Event::Direct {
            name: name.to_owned(),
            frame: f.clone(),
        });
    }

    fn forward(&mut self, f: Frame) {
        self.post_all(|_| Event::Announce { frame: f.clone() });
    }

    /// Sends an event to another dimension, without waiting for it.
    pub(super) fn post(&mut self, to: Dimension, event: Event) {
        let Some(event) = self.posted_later(to, event) else {
            return;
        };
        let Some(link) = self.links.get(&to) else {
            return;
        };
        let forwarder = self.forwarders.entry(to).or_insert_with(|| {
            // Sends one event at a time, so they keep their order.
            let (tx, mut rx) = mpsc::unbounded_channel::<Event>();
            let link = link.clone();
            tokio::spawn(async move {
                while let Some(event) = rx.recv().await {
                    if link.send(event).await.is_err() {
                        return;
                    }
                }
            });
            tx
        });
        let _ = forwarder.send(event);
    }

    /// Sends an event to every other dimension.
    pub(super) fn post_all(&mut self, event: impl Fn(Dimension) -> Event) {
        for to in Dimension::ALL {
            if self.links.contains_key(&to) {
                self.post(to, event(to));
            }
        }
    }

    /// Sends a message to everyone in every dimension.
    pub(super) fn announce(&mut self, packet: Writer) {
        if self.announced_later(&packet) {
            return;
        }
        let f = frame(packet);
        self.announce_here(&f);
        self.forward(f);
    }

    /// The part of it for this dimension, and those about to appear in it.
    pub(super) fn announce_here(&mut self, f: &Frame) {
        for p in self.players.values_mut() {
            p.deliver(f);
        }
        for p in self.crossing.waiting_players() {
            p.deliver(f);
        }
    }
}

fn center_of(pos: [f64; 3]) -> (i32, i32) {
    (
        (pos[0] / 16.0).floor() as i32,
        (pos[2] / 16.0).floor() as i32,
    )
}
