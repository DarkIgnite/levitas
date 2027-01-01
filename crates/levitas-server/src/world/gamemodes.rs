//! The game modes and what each allows, following the Minecraft Wiki (Game mode,
//! Adventure, Spectator).
//!
//! [`Player::survival`] is true in survival and adventure: both are hurt, get hungry and
//! use things up. Adventure is told apart only where blocks are broken and placed: there
//! it takes an item whose `can_break` or `can_place_on` names the block. Spectators are
//! kept from everything they may not do in one place, [`World::allowed_to_spectators`],
//! before an event reaches the code for it.

use levitas_nbt::Tag;

use super::containers::View;
use super::*;

/// Flags of the abilities packet.
const INVULNERABLE: u8 = 1;
const FLYING: u8 = 2;
const MAY_FLY: u8 = 4;
const CREATIVE: u8 = 8;
/// How fast one flies and how far sprinting widens the view, unless something changes it.
const FLYING_SPEED: f32 = 0.05;
const WALKING_SPEED: f32 = 0.1;

#[cfg(not(test))]
mod chosen {
    use std::sync::atomic::{AtomicU8, Ordering};

    static MODE: AtomicU8 = AtomicU8::new(u8::MAX);

    pub fn get() -> Option<u8> {
        Some(MODE.load(Ordering::Relaxed)).filter(|&m| m != u8::MAX)
    }

    pub fn set(mode: u8) {
        MODE.store(mode, Ordering::Relaxed);
    }
}

#[cfg(test)]
pub(super) use chosen::{get as default_here, go_by};

/// The game mode of new players: what `/defaultgamemode` said, or `server.properties`.
pub(super) fn default() -> u8 {
    chosen::get().unwrap_or(crate::config::get().gamemode)
}

pub(super) fn set_default(mode: u8) {
    chosen::set(mode);
}

/// What a client may do by its game mode.
pub(super) fn abilities_packet(p: &Player) -> Writer {
    let mut flags = match p.mode {
        GAME_MODE_CREATIVE => INVULNERABLE | MAY_FLY | CREATIVE,
        SPECTATOR => INVULNERABLE | MAY_FLY | FLYING,
        _ => 0,
    };
    if p.flying && p.mode == GAME_MODE_CREATIVE {
        flags |= FLYING;
    }
    Writer::packet(clientbound::PLAYER_ABILITIES)
        .u8(flags)
        .f32(FLYING_SPEED)
        .f32(WALKING_SPEED)
}

/// The same as player files keep it.
pub(super) fn abilities_nbt(p: &Player) -> levitas_nbt::Compound {
    let (creative, spectator) = (p.mode == GAME_MODE_CREATIVE, p.is_spectator());
    levitas_nbt::Compound::new()
        .with("invulnerable", creative || spectator)
        .with("mayfly", creative || spectator)
        .with("flying", spectator || (creative && p.flying))
        .with("instabuild", creative)
        .with("mayBuild", p.mode < GAME_MODE_ADVENTURE)
        .with("flySpeed", FLYING_SPEED)
        .with("walkSpeed", WALKING_SPEED)
}

impl Player {
    /// Whether nothing in the world takes notice of them.
    pub(super) fn is_spectator(&self) -> bool {
        self.mode == SPECTATOR
    }

    /// Whether the world has to do with them: they are alive and no spectator.
    pub(super) fn takes_part(&self) -> bool {
        self.alive && !self.is_spectator()
    }
}

impl World {
    /// Puts a player into a game mode.
    pub(super) fn set_game_mode(&mut self, id: i32, mode: u8) {
        let Some(p) = self.players.get(&id) else {
            return;
        };
        if p.mode == mode {
            return;
        }
        let was_spectator = p.is_spectator();
        if mode == SPECTATOR {
            // Nothing holds them, and they hold nothing.
            self.get_off(id);
            self.wake_up(id);
            self.close_container(id);
            self.lower_shield(id);
            self.stop_spyglass(id);
            player_spears::raise(self, id);
            self.holder_leaves(id, false);
        } else if was_spectator {
            self.look_through(id, None);
        }
        let p = self.players.get_mut(&id).expect("looked up above");
        p.previous_mode = Some(p.mode);
        p.mode = mode;
        p.fall_distance = 0.0;
        p.digging = None;
        p.eating = None;
        p.drawing = None;
        p.brushing = None;
        p.gliding = false;
        p.flying = mode == SPECTATOR || (p.flying && mode == GAME_MODE_CREATIVE);
        if mode == SPECTATOR {
            p.fire_ticks = 0;
        }
        let uuid = p.profile.uuid;
        let abilities = abilities_packet(p);
        self.send(
            id,
            Writer::packet(clientbound::GAME_EVENT)
                .u8(GAME_EVENT_CHANGE_GAME_MODE)
                .f32(f32::from(mode)),
        );
        self.send(id, abilities);
        self.tab.set_mode(uuid, mode);
        self.announce(
            Writer::packet(clientbound::PLAYER_INFO_UPDATE)
                .u8(PLAYER_INFO_UPDATE_GAME_MODE)
                .varint(1)
                .uuid(uuid)
                .varint(i32::from(mode)),
        );
        self.send_player_flags(id);
    }

    /// A client asks for another game mode, by keys; operators get it.
    pub(super) fn mode_asked(&mut self, id: i32, mode: i32) {
        let Some(name) = u8::try_from(mode)
            .ok()
            .filter(|m| *m < 4)
            .map(super::selectors::mode_name)
        else {
            return;
        };
        if self.players.get(&id).is_some_and(|p| p.level >= 2) {
            if let Some(src) = self.source_of(id) {
                self.issue(src, &format!("gamemode {name}"));
            }
        }
    }

    /// What of an event is left for the world to do, given who it came from: spectators
    /// move, look, talk and run commands, and nothing else.
    pub(super) fn allowed_to_spectators(&mut self, event: Event) -> Option<Event> {
        let id = match &event {
            Event::Dig { id, .. }
            | Event::UseItemOn { id, .. }
            | Event::UseItem { id, .. }
            | Event::CreativeSlot { id, .. }
            | Event::ContainerClick { id, .. }
            | Event::EditBook { id, .. }
            | Event::RiderJump { id, .. }
            | Event::StartGliding { id }
            | Event::OpenVehicleInventory { id }
            | Event::SlotState { id, .. }
            | Event::ContainerButton { id, .. }
            | Event::RenameItem { id, .. }
            | Event::SelectTrade { id, .. }
            | Event::SignUpdate { id, .. }
            | Event::SetBeacon { id, .. }
            | Event::Swing { id, .. }
            | Event::Attack { id, .. }
            | Event::UseEntityAt { id, .. }
            | Event::Move { id, .. }
            | Event::Sneak { id, .. }
            | Event::MoveVehicle { id, .. }
            | Event::PaddleBoat { id, .. } => *id,
            _ => return Some(event),
        };
        let p = self.players.get(&id)?;
        if !p.is_spectator() {
            return Some(event);
        }
        match event {
            // Who looks through someone's eyes goes where they go.
            Event::Move { .. } if p.camera.is_some() => None,
            Event::Move { .. } => Some(event),
            Event::Sneak { sneaking, .. } => {
                if sneaking && p.camera.is_some() {
                    self.look_through(id, None);
                }
                None
            }
            Event::Dig { pos, sequence, .. } => {
                if let Some(state) = self.loaded_block(pos) {
                    self.send(id, block_update(pos, state));
                }
                self.ack(id, sequence);
                None
            }
            Event::UseItemOn {
                hand,
                pos,
                sequence,
                ..
            } => {
                self.ack(id, sequence);
                // They may look into what is in the world, not work with it.
                let there = self.loaded_block(pos).filter(|_| hand == 0);
                if let Some(state) = there.filter(|&s| holds_items(s)) {
                    self.open_container(id, pos, state);
                }
                None
            }
            Event::UseItem { sequence, .. } => {
                self.ack(id, sequence);
                None
            }
            Event::ContainerClick { window, .. } => {
                let view = match &p.open {
                    _ if window == 0 => Some(View::Inventory),
                    Some(open) if open.window == window => Some(open.view),
                    _ => None,
                };
                if let Some(view) = view {
                    self.resync_window(id, window, view);
                }
                None
            }
            _ => None,
        }
    }

    /// Shows a spectator the world through an entity's eyes, or their own again. `false`
    /// if there is nothing to look through.
    pub(super) fn look_through(&mut self, id: i32, target: Option<i32>) -> bool {
        if let Some(t) = target {
            if t == id || self.entity(t).is_none() {
                return false;
            }
        }
        let Some(p) = self.players.get_mut(&id) else {
            return false;
        };
        if target.is_some() && !p.is_spectator() {
            return false;
        }
        if p.camera == target {
            return true;
        }
        p.camera = target;
        let pos = p.pos;
        self.send(
            id,
            Writer::packet(clientbound::SET_CAMERA).varint(target.unwrap_or(id)),
        );
        if target.is_none() {
            self.teleport(id, pos);
        }
        true
    }

    /// A spectator clicked on an entity, or let go of it.
    pub(super) fn spectator_clicked(&mut self, id: i32, target: Option<i32>) {
        if self.players.get(&id).is_some_and(Player::is_spectator) {
            self.look_through(id, target);
        }
    }

    /// A spectator picked someone in the teleport menu, in whichever dimension.
    pub(super) fn spectator_teleports(&mut self, id: i32, to: u128) {
        if !self.players.get(&id).is_some_and(Player::is_spectator) {
            return;
        }
        let Some(who) = self.tab.present().into_iter().find(|p| p.uuid == to) else {
            // The packet may name any entity, not only players.
            let mut at = None;
            self.each_entity(false, &mut |s| {
                if s.uuid == to {
                    at = Some(s.pos);
                }
            });
            if let Some(pos) = at {
                self.look_through(id, None);
                self.teleport(id, pos);
            }
            return;
        };
        let from = self.dimension;
        self.start(move |cx| async move {
            let Some(there) = cx.follow(who.id, who.dimension).await else {
                return;
            };
            let target = who.id;
            let place = cx.at(there, move |w| {
                let p = w.players.get(&target)?;
                Some((p.pos, (p.yaw, p.pitch)))
            });
            let Ok(Some((pos, look))) = place.await else {
                return;
            };
            let Some(here) = cx.follow(id, from).await else {
                return;
            };
            let _ = cx
                .at(here, move |w| {
                    w.look_through(id, None);
                    w.teleport_by_command(id, there, pos, Some(look));
                })
                .await;
        });
    }

    /// Takes spectators along with whom they look through.
    pub(super) fn tick_cameras(&mut self) {
        let watching: Vec<(i32, i32)> = self
            .players
            .iter()
            .filter_map(|(&id, p)| Some((id, p.camera?)))
            .collect();
        for (id, target) in watching {
            let seen = self.entity(target).map(|s| (s.pos, s.yaw, s.pitch));
            let gone = self.players.get(&target).is_some_and(|p| !p.alive);
            let Some((pos, yaw, pitch)) = seen.filter(|_| !gone) else {
                self.look_through(id, None);
                continue;
            };
            let p = self.players.get_mut(&id).expect("listed");
            if (p.pos, p.yaw, p.pitch) == (pos, yaw, pitch) {
                continue;
            }
            (p.pos, p.yaw, p.pitch) = (pos, yaw, pitch);
            p.moved = true;
            let center = (
                (pos[0] / 16.0).floor() as i32,
                (pos[2] / 16.0).floor() as i32,
            );
            if center != p.center {
                p.center = center;
                self.update_view(id);
            }
        }
    }

    /// Whether a player may break the block at `pos` by hand, as far as their game mode
    /// goes.
    pub(super) fn may_break(&self, id: i32, pos: BlockPos) -> bool {
        let Some(p) = self.players.get(&id) else {
            return false;
        };
        match p.mode {
            GAME_MODE_ADVENTURE => {
                self.is_named_by(&p.inventory.held(p.held), "minecraft:can_break", pos)
            }
            SPECTATOR => false,
            _ => true,
        }
    }

    /// Whether a player may use what is in a slot on the block at `pos`, to place
    /// something there or change the block.
    pub(super) fn may_place(&self, id: i32, slot: usize, pos: BlockPos) -> bool {
        let Some(p) = self.players.get(&id) else {
            return false;
        };
        match p.mode {
            GAME_MODE_ADVENTURE => {
                self.is_named_by(&p.inventory.slots[slot], "minecraft:can_place_on", pos)
            }
            SPECTATOR => false,
            _ => true,
        }
    }

    /// Whether an item's component, a block predicate or a list of them, fits a block.
    fn is_named_by(&self, stack: &Stack, component: &str, pos: BlockPos) -> bool {
        if stack.is_empty() || stack.extra.is_none() {
            return false;
        }
        let fits = |p: &Tag| {
            p.as_compound()
                .is_some_and(|p| self.block_at_passes(p, pos, None))
        };
        match stack.component(component) {
            Some(Tag::List(all)) => all.iter().any(fits),
            Some(one) => fits(&one),
            None => false,
        }
    }
}

/// Whether a block is a container with items of its own, which spectators may look into.
fn holds_items(state: u16) -> bool {
    BlockEntity::for_block(state).is_some_and(|e| !e.stacks().is_empty())
}

// Tests run side by side, so each has a default of its own.
#[cfg(test)]
mod chosen {
    use std::cell::Cell;

    thread_local!(static MODE: Cell<Option<u8>> = const { Cell::new(None) });

    pub fn get() -> Option<u8> {
        MODE.get()
    }

    pub fn set(mode: u8) {
        MODE.set(Some(mode));
    }

    /// For other threads that work for the same test.
    pub fn go_by(mode: Option<u8>) {
        MODE.set(mode);
    }
}
