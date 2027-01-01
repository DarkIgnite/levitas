//! The connection side of the play state: decodes the player's packets into world
//! [`Event`]s and writes the frames the world sends back.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use levitas_protocol::{Reader, Writer};
use levitas_registry::packet::play::{clientbound, serverbound};
use tokio::sync::mpsc;

use crate::connection::{invalid, read_packet, ClientReader, Conn, Outgoing, Profile};
use crate::inventory::{Claim, Stack};
use crate::world::{self, Event, Frame, OUTGOING_CAPACITY};

const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(10);
/// The protocol caps the slots one container click may change.
const MAX_CHANGED_SLOTS: i32 = 128;
/// The protocol caps the components a hashed stack names.
const MAX_COMPONENTS: i32 = 256;
const CLIENT_COMMAND_RESPAWN: i32 = 0;
const CLIENT_COMMAND_REQUEST_STATS: i32 = 1;
/// Flag in the player input packet for the sneak key.
const INPUT_FORWARD: u8 = 0x01;
const INPUT_SNEAK: u8 = 0x20;
const PLAYER_COMMAND_LEAVE_BED: i32 = 0;
const PLAYER_COMMAND_START_SPRINTING: i32 = 1;
const PLAYER_COMMAND_STOP_SPRINTING: i32 = 2;
const PLAYER_COMMAND_START_GLIDING: i32 = 6;
/// A rider starts a jump (camels dash, horses leap), with its jump boost.
const PLAYER_COMMAND_START_RIDING_JUMP: i32 = 3;
/// A rider pressed the inventory key: their horse's (or chest boat's) inventory opens.
const PLAYER_COMMAND_OPEN_VEHICLE_INVENTORY: i32 = 5;

pub async fn run(conn: Conn, profile: Profile, world: mpsc::Sender<Event>) -> io::Result<()> {
    let Conn {
        mut reader,
        out,
        compressed,
        skin_parts,
        main_hand,
    } = conn;
    let id = world::next_entity_id();
    let (tx, rx) = mpsc::channel(OUTGOING_CAPACITY);
    let asked = Arc::new(Asked::default());
    let writer = tokio::spawn(write_loop(out, rx, asked.clone()));
    // Events go to whichever dimension the player is in; the world switches this.
    let (route, current) = tokio::sync::watch::channel(world.clone());
    if world
        .send(Event::Join {
            id,
            profile,
            out: tx,
            route,
            settings: (skin_parts, main_hand),
        })
        .await
        .is_err()
    {
        writer.abort();
        return Ok(());
    }
    let result = read_loop(&mut reader, id, &current, compressed, &asked).await;
    let world = current.borrow().clone();
    let _ = world.send(Event::Leave { id }).await;
    writer.abort();
    result
}

/// The keep-alive a client has yet to answer, for its ping.
#[derive(Default)]
struct Asked(Mutex<Option<(i64, Instant)>>);

impl Asked {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<(i64, Instant)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The ID of a new one.
    fn ask(&self) -> i64 {
        let id = std::time::UNIX_EPOCH
            .elapsed()
            .unwrap_or_default()
            .as_millis() as i64;
        *self.lock() = Some((id, Instant::now()));
        id
    }

    /// How many milliseconds the answer took, if this packet is it.
    fn answered(&self, packet: &[u8]) -> Option<i32> {
        let mut r = Reader::new(packet);
        if r.varint().ok()? != serverbound::KEEP_ALIVE {
            return None;
        }
        let id = r.i64().ok()?;
        let (_, at) = self.lock().take_if(|(asked, _)| *asked == id)?;
        Some(at.elapsed().as_millis().min(i32::MAX as u128) as i32)
    }
}

/// Writes frames from the world as they come, flushing whenever the queue runs dry.
async fn write_loop(
    mut out: Outgoing,
    mut frames: mpsc::Receiver<Frame>,
    asked: Arc<Asked>,
) -> io::Result<()> {
    let mut keep_alive = tokio::time::interval(KEEP_ALIVE_INTERVAL);
    loop {
        tokio::select! {
            frame = frames.recv() => {
                // The world dropped this player (left, or too slow to keep up).
                let Some(frame) = frame else { return Ok(()) };
                out.write_frame(&frame).await?;
                while let Ok(frame) = frames.try_recv() {
                    out.write_frame(&frame).await?;
                }
                out.flush().await?;
            }
            _ = keep_alive.tick() => {
                let id = asked.ask();
                out.send(Writer::packet(clientbound::KEEP_ALIVE).i64(id)).await?;
            }
        }
    }
}

async fn read_loop(
    reader: &mut ClientReader,
    id: i32,
    route: &tokio::sync::watch::Receiver<mpsc::Sender<Event>>,
    compressed: bool,
    asked: &Asked,
) -> io::Result<()> {
    loop {
        let packet = match read_packet(reader, compressed).await {
            Ok(packet) => packet,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        };
        let event = match asked.answered(&packet) {
            Some(ms) => Some(Event::Pong { id, ms }),
            None => decode(id, &packet)?,
        };
        if let Some(event) = event {
            let world = route.borrow().clone();
            if world.send(event).await.is_err() {
                return Ok(());
            }
        }
    }
}

/// Turns a serverbound play packet into a world event. Packets the server does not act
/// on yet (keep-alive replies, settings, ...) give `None`.
fn decode(id: i32, packet: &[u8]) -> io::Result<Option<Event>> {
    let mut r = Reader::new(packet);
    let on_ground = |flags: u8| flags & 1 != 0;
    let event = match r.varint()? {
        serverbound::ACCEPT_TELEPORTATION => Event::Arrived {
            id,
            number: r.varint()?,
        },
        serverbound::MOVE_PLAYER_POS => {
            let pos = [r.f64()?, r.f64()?, r.f64()?];
            Event::Move {
                id,
                pos: Some(pos),
                rot: None,
                on_ground: on_ground(r.u8()?),
            }
        }
        serverbound::MOVE_PLAYER_POS_ROT => {
            let pos = [r.f64()?, r.f64()?, r.f64()?];
            let rot = (r.f32()?, r.f32()?);
            Event::Move {
                id,
                pos: Some(pos),
                rot: Some(rot),
                on_ground: on_ground(r.u8()?),
            }
        }
        serverbound::MOVE_PLAYER_ROT => {
            let rot = (r.f32()?, r.f32()?);
            Event::Move {
                id,
                pos: None,
                rot: Some(rot),
                on_ground: on_ground(r.u8()?),
            }
        }
        serverbound::MOVE_PLAYER_STATUS_ONLY => Event::Move {
            id,
            pos: None,
            rot: None,
            on_ground: on_ground(r.u8()?),
        },
        serverbound::PLAYER_ACTION => {
            let status = r.varint()?;
            let pos = r.position()?;
            let _face = r.u8()?;
            Event::Dig {
                id,
                status,
                pos,
                sequence: r.varint()?,
            }
        }
        serverbound::USE_ITEM_ON => {
            let hand = r.varint()?;
            let pos = r.position()?;
            let face = r.varint()?;
            let cursor = [r.f32()?, r.f32()?, r.f32()?].map(|c| c.clamp(0.0, 1.0));
            let _inside_block = r.bool()?;
            let _world_border_hit = r.bool()?;
            Event::UseItemOn {
                id,
                hand,
                pos,
                face,
                cursor,
                sequence: r.varint()?,
            }
        }
        serverbound::SET_CREATIVE_MODE_SLOT => {
            let slot = r.i16()?;
            // Turned into a stack by the world, once it knows the player may do this.
            let item = crate::components::read_untrusted(&mut r)?.map(Box::new);
            Event::CreativeSlot { id, slot, item }
        }
        serverbound::CONTAINER_CLICK => {
            let window = r.varint()?;
            let _state_id = r.varint()?;
            let slot = r.i16()?;
            let button = r.u8()?;
            let mode = r.varint()?;
            let count = r.varint()?;
            if !(0..=MAX_CHANGED_SLOTS).contains(&count) {
                return Err(invalid(format!("container click changes {count} slots")));
            }
            let mut changed = Vec::new();
            for _ in 0..count {
                let slot = r.i16()?;
                changed.push((slot, hashed_stack(&mut r)?));
            }
            Event::ContainerClick {
                id,
                window,
                slot,
                button,
                mode,
                changed,
                carried: hashed_stack(&mut r)?,
            }
        }
        serverbound::EDIT_BOOK => {
            let slot = r.varint()?;
            let count = r.varint()?.clamp(0, 100);
            let mut pages = Vec::new();
            for _ in 0..count {
                pages.push(r.string(8192)?.to_owned());
            }
            let title = if r.bool()? {
                Some(r.string(128)?.to_owned())
            } else {
                None
            };
            Event::EditBook {
                id,
                slot,
                pages,
                title,
            }
        }
        serverbound::CONTAINER_SLOT_STATE_CHANGED => Event::SlotState {
            id,
            slot: r.varint()?,
            window: r.varint()?,
            enabled: r.bool()?,
        },
        serverbound::CONTAINER_BUTTON_CLICK => Event::ContainerButton {
            id,
            window: r.varint()?,
            button: r.varint()?,
        },
        serverbound::MOVE_VEHICLE => Event::MoveVehicle {
            id,
            pos: [r.f64()?, r.f64()?, r.f64()?],
            yaw: r.f32()?,
        },
        serverbound::PADDLE_BOAT => Event::PaddleBoat {
            id,
            left: r.bool()?,
            right: r.bool()?,
        },
        serverbound::PLACE_RECIPE => Event::PlaceRecipe {
            id,
            window: r.varint()?,
            recipe: r.varint()?,
            all: r.bool()?,
        },
        serverbound::RECIPE_BOOK_CHANGE_SETTINGS => Event::RecipeBookSettings {
            id,
            book: r.varint()?,
            open: r.bool()?,
            filter: r.bool()?,
        },
        serverbound::BUNDLE_ITEM_SELECTED => Event::BundlePick {
            id,
            slot: r.varint()?,
            item: r.varint()?,
        },
        serverbound::RECIPE_BOOK_SEEN_RECIPE => Event::RecipeSeen {
            id,
            recipe: r.varint()?,
        },
        serverbound::RENAME_ITEM => Event::RenameItem {
            id,
            name: r.string(32767)?.to_owned(),
        },
        serverbound::SELECT_TRADE => Event::SelectTrade {
            id,
            index: r.varint()?,
        },
        serverbound::SET_BEACON => {
            let has_primary = r.bool()?;
            let primary = if has_primary { Some(r.varint()?) } else { None };
            let has_secondary = r.bool()?;
            let secondary = if has_secondary {
                Some(r.varint()?)
            } else {
                None
            };
            Event::SetBeacon {
                id,
                primary,
                secondary,
            }
        }
        serverbound::SIGN_UPDATE => {
            let pos = r.position()?;
            let mut lines: [String; 4] = Default::default();
            for line in &mut lines {
                *line = r.string(384)?.to_owned();
            }
            // The text slot: 0 is the back, 1 the front.
            let front = r.varint()? == 1;
            Event::SignUpdate {
                id,
                pos,
                front,
                lines,
            }
        }
        serverbound::CONTAINER_CLOSE => Event::ContainerClose {
            id,
            window: r.varint()?,
        },
        serverbound::USE_ITEM => Event::UseItem {
            id,
            hand: r.varint()?,
            sequence: r.varint()?,
        },
        serverbound::PLAYER_INPUT => {
            let flags = r.u8()?;
            Event::Sneak {
                id,
                sneaking: flags & INPUT_SNEAK != 0,
                forward: flags & INPUT_FORWARD != 0,
                input: flags,
            }
        }
        serverbound::PLAYER_ABILITIES => Event::Flying {
            id,
            flying: r.u8()? & 0x02 != 0,
        },
        serverbound::CLIENT_INFORMATION => match crate::connection::client_settings(&mut r) {
            Some((skin_parts, main_hand)) => Event::Settings {
                id,
                skin_parts,
                main_hand,
            },
            None => return Ok(None),
        },
        serverbound::CLIENT_COMMAND => match r.varint()? {
            CLIENT_COMMAND_RESPAWN => Event::Respawn { id },
            CLIENT_COMMAND_REQUEST_STATS => Event::RequestStats { id },
            _ => return Ok(None),
        },
        serverbound::INTERACT => {
            let target = r.varint()?;
            let hand = r.varint()?;
            let at = r.lp_vec3()?;
            Event::UseEntityAt {
                id,
                target,
                hand,
                at,
            }
        }
        serverbound::ATTACK => Event::Attack {
            id,
            target: r.varint()?,
        },
        serverbound::PLAYER_COMMAND => {
            let _entity = r.varint()?;
            match r.varint()? {
                PLAYER_COMMAND_LEAVE_BED => Event::LeaveBed { id },
                PLAYER_COMMAND_START_SPRINTING => Event::Sprint {
                    id,
                    sprinting: true,
                },
                PLAYER_COMMAND_STOP_SPRINTING => Event::Sprint {
                    id,
                    sprinting: false,
                },
                PLAYER_COMMAND_START_GLIDING => Event::StartGliding { id },
                PLAYER_COMMAND_START_RIDING_JUMP => Event::RiderJump {
                    id,
                    power: r.varint().unwrap_or(0),
                },
                PLAYER_COMMAND_OPEN_VEHICLE_INVENTORY => Event::OpenVehicleInventory { id },
                _ => return Ok(None),
            }
        }
        serverbound::SET_CARRIED_ITEM => Event::HeldSlot { id, slot: r.i16()? },
        // A punch swings the main hand.
        serverbound::PUNCH => Event::Swing { id, hand: 0 },
        serverbound::CHAT => Event::Chat {
            id,
            message: r.string(256)?.to_owned(),
        },
        // The signatures of a signed one are not looked at: Levitas sends system chat.
        serverbound::CHAT_COMMAND | serverbound::CHAT_COMMAND_SIGNED => Event::Command {
            id,
            command: r.string(32767)?.to_owned(),
        },
        serverbound::COMMAND_SUGGESTION => Event::Suggest {
            id,
            request: r.varint()?,
            text: r.string(32500)?.to_owned(),
        },
        serverbound::CHANGE_GAME_MODE => Event::ChangeMode {
            id,
            mode: r.varint()?,
        },
        // Zero is a click on nothing, other numbers are one more than the entity's.
        serverbound::SPECTATOR_ACTION => Event::Spectate {
            id,
            target: r.varint()?.checked_sub(1).filter(|&t| t >= 0),
        },
        serverbound::TELEPORT_TO_ENTITY => {
            let high = r.i64()? as u64;
            let low = r.i64()? as u64;
            Event::SpectatorTeleport {
                id,
                to: u128::from(high) << 64 | u128::from(low),
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(event))
}

/// Reads a hashed item stack (sent by container clicks since 1.21.5): the item and count,
/// plus its components' types and hashes. How the hashes are made is not documented, so
/// only the types are compared with what the server has.
fn hashed_stack(r: &mut Reader<'_>) -> io::Result<Claim> {
    if !r.bool()? {
        return Ok(Claim::default());
    }
    let (item, count) = (r.varint()?, r.varint()?);
    let mut claim = Claim::from(Stack::new(item, count));
    for removed in [false, true] {
        let n = r.varint()?;
        if !(0..=MAX_COMPONENTS).contains(&n) {
            return Err(invalid(format!("an item with {n} components")));
        }
        for _ in 0..n {
            claim.add(r.varint()?, removed);
            if !removed {
                let _hash = r.i32()?;
            }
        }
    }
    Ok(claim)
}

#[cfg(test)]
mod creative_tests {
    use super::*;

    #[test]
    fn creative_stacks_keep_only_ids_clients_know() {
        use levitas_registry::component;
        let read = |item: i32, count: i32, components: &[(i32, Vec<u8>)]| {
            let mut frame = Writer::raw()
                .varint(count)
                .varint(item)
                .varint(components.len() as i32)
                .varint(0);
            for (kind, data) in components {
                frame = frame.varint(*kind).varint(data.len() as i32).bytes(data);
            }
            let bytes = frame.into_bytes();
            crate::components::read_untrusted(&mut Reader::new(&bytes))
                .unwrap()
                .map(|c| Stack::from_nbt(&c))
        };
        assert!(read(1_000_000, 1, &[]).is_none());
        let stone = levitas_registry::ItemInfo::id_of("minecraft:stone").unwrap();
        let potion = Writer::raw()
            .bool(true)
            .varint(250)
            .bool(false)
            .varint(0)
            .bool(false);
        let s = read(
            stone,
            500,
            &[
                (component::POTION_CONTENTS, potion.into_bytes()),
                (
                    component::TRIM,
                    Writer::raw().varint(60_000).varint(1).into_bytes(),
                ),
                (9999, vec![1, 2, 3]),
                (component::RARITY, vec![2]),
                (component::LORE, vec![1, 8, 0, 2, b'h', b'i']),
            ],
        )
        .unwrap();
        assert_eq!((s.item, s.count), (stone, 99));
        assert!(s.potion.is_none() && s.trim.is_none());
        let c = s.components();
        assert_eq!(c.str("minecraft:rarity"), Some("rare"));
        assert_eq!(c.list("minecraft:lore").unwrap()[0].as_str(), Some("hi"));
        assert_eq!(c.len(), 2);
        let frame = Writer::packet(0)
            .varint(2)
            .varint(9999)
            .varint(1)
            .varint(0)
            .varint(3)
            .into_frame();
        let mut r = Reader::new(&frame);
        r.varint().unwrap(); // length
        r.varint().unwrap(); // packet ID
        let e = crate::enchanting::Enchantments::read(&mut r).unwrap();
        assert_eq!(e.iter().count(), 1, "the unknown enchantment is dropped");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creative_buckets_keep_their_mob() {
        let item = levitas_registry::ItemInfo::id_of("minecraft:axolotl_bucket").unwrap();
        let entity = levitas_nbt::to_network(&levitas_nbt::Tag::Compound(
            levitas_nbt::Compound::new().with("Health", 5.0f32),
        ));
        let frame = levitas_protocol::Writer::packet(serverbound::SET_CREATIVE_MODE_SLOT)
            .i16(36)
            .varint(1)
            .varint(item)
            .varint(2)
            .varint(0)
            .varint(levitas_registry::component::BUCKET_ENTITY_DATA)
            .varint(entity.len() as i32)
            .bytes(&entity)
            .varint(levitas_registry::component::AXOLOTL_VARIANT)
            .varint(1)
            .varint(3)
            .into_frame();
        // The frame's length comes first (one byte for one this short).
        let Some(Event::CreativeSlot {
            item: Some(item), ..
        }) = decode(1, &frame[1..]).unwrap()
        else {
            panic!("a creative slot");
        };
        let stack = Stack::from_nbt(&item);
        let kept = crate::buckets::get(stack.bucket);
        assert_eq!(kept.str(crate::buckets::AXOLOTL_VARIANT), Some("cyan"));
        let data = kept.compound(crate::buckets::ENTITY_DATA).unwrap();
        assert_eq!(data.float("Health"), Some(5.0));
    }
}
