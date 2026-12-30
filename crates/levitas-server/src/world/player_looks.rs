//! What players see of each other: the items in both hands, the armour they wear, and
//! which hand is busy with its item (eating, drawing a bow, holding up a shield, ...).
//!
//! Much changes what a player holds (clicks, wear, stacks used up, commands), so once a
//! tick everything is compared with what the others were last shown, and they are told
//! the difference. Those who come later get what the others see, so that the next
//! difference is right for them too.
//!
//! The player's own client knows all of this already and is not told.

use super::shields::{living_flags, HAND_ACTIVE, OFFHAND_ACTIVE};
use super::*;
use crate::inventory::write_stack;

/// Equipment slots as the packet numbers them: main hand, off hand, feet, legs, chest,
/// head.
const SLOTS_SHOWN: usize = 6;
/// Says that another slot follows in the packet.
const MORE: u8 = 0x80;

/// What the others were last shown.
#[derive(Default)]
pub struct Looks {
    worn: [Stack; SLOTS_SHOWN],
    /// Living entity flags: whether a hand is in use, and which.
    hand: u8,
}

fn worn(p: &Player) -> [Stack; SLOTS_SHOWN] {
    let s = &p.inventory.slots;
    let shown = [s[p.hand_slot(0)], s[OFFHAND], s[8], s[7], s[6], s[5]];
    // Slots emptied by use may keep the item with a count of zero.
    shown.map(|s| if s.is_empty() { Stack::EMPTY } else { s })
}

/// The flags for the hand the player is using, if its item can be used that way (it may
/// have been dropped meanwhile).
fn busy_hand(p: &Player) -> u8 {
    let item = |hand: i32| {
        let stack = p.inventory.slots[p.hand_slot(hand)];
        (!stack.is_empty())
            .then(|| ItemInfo::get(stack.item))
            .flatten()
    };
    let hand = [
        p.eating
            .map(|(hand, _)| hand)
            .filter(|&h| item(h).is_some_and(|i| i.consumable.is_some())),
        p.drawing.map(|(hand, _)| hand).filter(|&h| {
            item(h).is_some_and(|i| {
                matches!(
                    i.name,
                    "minecraft:bow" | "minecraft:crossbow" | "minecraft:trident"
                )
            })
        }),
        p.blocking
            .map(|(hand, _)| hand)
            .filter(|&h| item(h).is_some_and(|i| i.name == "minecraft:shield")),
        p.using_spyglass
            .filter(|&h| item(h).is_some_and(|i| i.name == "minecraft:spyglass")),
        p.brushing
            .as_ref()
            .map(|b| b.hand)
            .filter(|&h| item(h).is_some_and(|i| i.name == "minecraft:brush")),
        p.lowered
            .as_ref()
            .map(|l| l.hand())
            .filter(|&h| item(h).is_some_and(|i| i.kinetic.is_some())),
    ]
    .into_iter()
    .flatten()
    .next();
    match hand {
        Some(_) if !p.alive => 0,
        Some(1) => HAND_ACTIVE | OFFHAND_ACTIVE,
        Some(_) => HAND_ACTIVE,
        None => 0,
    }
}

/// The packet showing some slots, or none if there are none.
fn equipment_packet(id: i32, shown: &[(usize, Stack)]) -> Option<Writer> {
    let last = shown.len().checked_sub(1)?;
    let mut packet = Writer::packet(clientbound::SET_EQUIPMENT).varint(id);
    for (n, &(slot, stack)) in shown.iter().enumerate() {
        let more = if n < last { MORE } else { 0 };
        packet = write_stack(packet.u8(slot as u8 | more), stack);
    }
    Some(packet)
}

/// What a player's entity comes with for someone who just got to see it: what everyone
/// else sees.
pub(super) fn spawn_extras(id: i32, p: &Player) -> Vec<Writer> {
    let shown: Vec<(usize, Stack)> = p
        .looks
        .worn
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, s)| !s.is_empty())
        .collect();
    let mut packets: Vec<Writer> = equipment_packet(id, &shown).into_iter().collect();
    if p.looks.hand != 0 {
        packets.push(living_flags(id, p.looks.hand));
    }
    let (flags, pose) = p.shown_pose;
    if (flags, pose) != (0, 0) {
        packets.push(hazards::flags_packet(id, flags));
        if p.sleeping.is_none() {
            packets.push(hazards::pose_packet(id, pose));
        }
    }
    packets
}

/// Tells everyone what changed about how the others look.
pub(super) fn tick(w: &mut World) {
    let mut packets = Vec::new();
    for (&id, p) in &mut w.players {
        let now = worn(p);
        if now != p.looks.worn {
            let changed: Vec<(usize, Stack)> = now
                .into_iter()
                .enumerate()
                .filter(|&(slot, stack)| stack != p.looks.worn[slot])
                .collect();
            packets.extend(equipment_packet(id, &changed).map(|packet| (id, packet)));
            p.looks.worn = now;
        }
        // After the item it is busy with.
        let hand = busy_hand(p);
        if hand != p.looks.hand {
            packets.push((id, living_flags(id, hand)));
            p.looks.hand = hand;
        }
    }
    for (id, packet) in packets {
        w.broadcast(packet, Some(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-looks-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        let (w, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        w
    }

    fn join(w: &mut World, name: &str) -> (i32, mpsc::Receiver<Frame>) {
        let (out, frames) = mpsc::channel(10_000);
        let id = next_entity_id();
        let profile = Profile {
            name: name.to_owned(),
            uuid: id as u128,
            properties: Vec::new(),
        };
        let p = Player::new(profile, out, [0.5, -60.0, 0.5]);
        w.players.insert(id, p);
        (id, frames)
    }

    fn item(name: &str) -> Stack {
        Stack::new(ItemInfo::id_of(&format!("minecraft:{name}")).unwrap(), 1)
    }

    fn put(w: &mut World, id: i32, slot: usize, stack: Stack) {
        w.players.get_mut(&id).unwrap().inventory.slots[slot] = stack;
    }

    /// Ticks, and says which packets came.
    fn seen(w: &mut World, frames: &mut mpsc::Receiver<Frame>) -> Vec<Frame> {
        tick(w);
        std::iter::from_fn(|| frames.try_recv().ok()).collect()
    }

    fn equipment(id: i32, shown: &[(usize, Stack)]) -> Frame {
        frame(equipment_packet(id, shown).unwrap())
    }

    #[test]
    fn others_see_what_changes_in_hands_and_armour() {
        let mut w = world();
        let (alice, mut own) = join(&mut w, "Alice");
        let (_, mut bobs) = join(&mut w, "Bob");
        let (sword, helmet, boots) = (
            item("iron_sword"),
            item("golden_helmet"),
            item("leather_boots"),
        );
        put(&mut w, alice, HOTBAR, sword);
        put(&mut w, alice, 5, helmet);
        put(&mut w, alice, 8, boots);
        let expected = equipment(alice, &[(0, sword), (2, boots), (5, helmet)]);
        assert_eq!(seen(&mut w, &mut bobs), [expected]);
        assert!(seen(&mut w, &mut bobs).is_empty(), "nothing changed");

        // Another slot of the hotbar, empty.
        w.handle(Event::HeldSlot { id: alice, slot: 4 });
        let expected = equipment(alice, &[(0, Stack::EMPTY)]);
        assert_eq!(seen(&mut w, &mut bobs), [expected]);
        // Things elsewhere in the inventory are nobody's business.
        put(&mut w, alice, 20, sword);
        assert!(seen(&mut w, &mut bobs).is_empty());
        assert!(own.try_recv().is_err(), "Alice knows what she holds");
    }

    #[test]
    fn newcomers_see_what_the_others_see() {
        let mut w = world();
        let (alice, _own) = join(&mut w, "Alice");
        let (_, mut bobs) = join(&mut w, "Bob");
        let (shield, sword) = (item("shield"), item("iron_sword"));
        put(&mut w, alice, OFFHAND, shield);
        w.use_item(alice, 1, 0);
        seen(&mut w, &mut bobs);
        // Picked up and put away again before the next tick, while Carol comes.
        put(&mut w, alice, HOTBAR, sword);
        let extras: Vec<Frame> = spawn_extras(alice, &w.players[&alice])
            .into_iter()
            .map(frame)
            .collect();
        put(&mut w, alice, HOTBAR, Stack::EMPTY);
        assert_eq!(
            extras,
            [
                equipment(alice, &[(1, shield)]),
                frame(living_flags(alice, HAND_ACTIVE | OFFHAND_ACTIVE)),
            ]
        );
        assert!(seen(&mut w, &mut bobs).is_empty());
    }

    #[test]
    fn a_busy_hand_shows_until_it_stops() {
        for name in ["bow", "spyglass", "shield", "iron_spear", "golden_apple"] {
            let mut w = world();
            let (alice, _own) = join(&mut w, "Alice");
            let (_, mut bobs) = join(&mut w, "Bob");
            put(&mut w, alice, HOTBAR, item(name));
            put(&mut w, alice, HOTBAR + 1, item("arrow"));
            seen(&mut w, &mut bobs);
            let busy = frame(living_flags(alice, HAND_ACTIVE));
            let idle = frame(living_flags(alice, 0));
            w.use_item(alice, 0, 0);
            assert!(seen(&mut w, &mut bobs).contains(&busy), "{name}");
            w.dig(alice, RELEASE_USE_ITEM, BlockPos::new(0, 0, 0), 0);
            assert!(seen(&mut w, &mut bobs).contains(&idle), "{name}");
            // Changing to another slot ends it too, and so does dropping it.
            w.use_item(alice, 0, 0);
            assert!(seen(&mut w, &mut bobs).contains(&busy), "{name}");
            w.handle(Event::HeldSlot { id: alice, slot: 5 });
            assert!(seen(&mut w, &mut bobs).contains(&idle), "{name}");
            w.handle(Event::HeldSlot { id: alice, slot: 0 });
            assert!(!seen(&mut w, &mut bobs).contains(&busy), "{name}");
            w.use_item(alice, 0, 0);
            assert!(seen(&mut w, &mut bobs).contains(&busy), "{name}");
            put(&mut w, alice, HOTBAR, Stack::EMPTY);
            assert!(!seen(&mut w, &mut bobs).contains(&busy), "{name}");
            assert_eq!(w.players[&alice].looks.hand, 0, "{name}");
        }
    }
}
