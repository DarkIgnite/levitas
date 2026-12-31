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

/// Ends every use of an item that has left the hand (thrown, moved in the inventory,
/// broken): the client stops by itself and does not say so.
pub(super) fn end_stale_uses(w: &mut World) {
    let mut glasses = Vec::new();
    for (&id, p) in &mut w.players {
        let holds = |hand: i32, usable: &dyn Fn(&ItemInfo) -> bool| {
            let stack = p.inventory.slots[p.hand_slot(hand)];
            !stack.is_empty() && stack.info().is_some_and(usable)
        };
        let eating = p
            .eating
            .filter(|&(h, _)| holds(h, &|i| i.consumable.is_some()));
        let drawing = p.drawing.filter(|&(h, _)| {
            holds(h, &|i| {
                matches!(
                    i.name,
                    "minecraft:bow" | "minecraft:crossbow" | "minecraft:trident"
                )
            })
        });
        let blocking = p
            .blocking
            .filter(|&(h, _)| super::shields::is_shield(&p.inventory.slots[p.hand_slot(h)]));
        let brushing = p
            .brushing
            .filter(|b| holds(b.hand, &|i| i.name == "minecraft:brush"));
        let glass = p
            .using_spyglass
            .is_some_and(|h| !holds(h, &|i| i.name == "minecraft:spyglass"));
        let spear = p
            .lowered
            .as_ref()
            .is_some_and(|l| !holds(l.hand(), &|i| i.kinetic.is_some()));
        p.eating = eating;
        p.drawing = drawing;
        p.blocking = blocking;
        p.brushing = brushing;
        if spear {
            p.lowered = None;
        }
        if glass {
            glasses.push(id);
        }
    }
    for id in glasses {
        w.stop_spyglass(id);
    }
}

/// The flags for the hand the player is using.
fn busy_hand(p: &Player) -> u8 {
    let hand = p
        .eating
        .or(p.drawing)
        .or(p.blocking)
        .map(|(hand, _)| hand)
        .or(p.using_spyglass)
        .or(p.brushing.map(|b| b.hand))
        .or(p.lowered.as_ref().map(|l| l.hand()));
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
    if let Some(bed) = p.sleeping {
        packets.push(time::sleep_data(id, Some(bed)));
    }
    packets
}

/// Tells everyone what changed about how the others look.
pub(super) fn tick(w: &mut World) {
    end_stale_uses(w);
    let mut packets = Vec::new();
    let mut changed_gear = Vec::new();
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
            changed_gear.push(id);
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
    // Their own client needs the attack speed of a new weapon at once.
    for id in changed_gear {
        w.sync_attributes(id);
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
        // Alice knows what she holds, but not how fast she can strike with it.
        let to_her: Vec<Frame> = std::iter::from_fn(|| own.try_recv().ok()).collect();
        assert_eq!(to_her.len(), 2, "attributes, on each change");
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

    #[test]
    fn a_dropped_bow_does_not_come_back_drawn() {
        let mut w = world();
        let (alice, _own) = join(&mut w, "Alice");
        w.chunk(0, 0);
        put(&mut w, alice, HOTBAR, item("bow"));
        put(&mut w, alice, HOTBAR + 1, item("arrow"));
        w.use_item(alice, 0, 0);
        assert!(w.players[&alice].drawing.is_some());
        w.dig(alice, DROP_ITEM, BlockPos::new(0, 0, 0), 0);
        put(&mut w, alice, HOTBAR, item("bow"));
        w.tick += 40;
        w.dig(alice, RELEASE_USE_ITEM, BlockPos::new(0, 0, 0), 0);
        assert!(w.players[&alice].drawing.is_none());
        assert!(w.players[&alice].inventory.slots[HOTBAR + 1].count == 1);
    }

    #[test]
    fn the_off_hand_goes_on_when_the_main_hand_changes() {
        let mut w = world();
        let (alice, _own) = join(&mut w, "Alice");
        put(&mut w, alice, OFFHAND, item("golden_apple"));
        w.use_item(alice, 1, 0);
        w.handle(Event::HeldSlot { id: alice, slot: 5 });
        assert!(w.players[&alice].eating.is_some());
        put(&mut w, alice, OFFHAND, Stack::EMPTY);
        tick(&mut w);
        assert!(w.players[&alice].eating.is_none());
    }

    #[test]
    fn flames_and_beds_show_to_newcomers_and_end_with_death() {
        let mut w = world();
        let (alice, _own) = join(&mut w, "Alice");
        let burning = frame(hazards::flags_packet(alice, 1));
        let extras = |w: &World| -> Vec<Frame> {
            let packets = spawn_extras(alice, &w.players[&alice]);
            packets.into_iter().map(frame).collect()
        };
        w.ignite_player(alice, 100);
        assert!(extras(&w).contains(&burning));
        let p = w.players.get_mut(&alice).unwrap();
        p.alive = false;
        p.gliding = true;
        w.respawn(alice);
        assert!(extras(&w).is_empty());
        let bed = BlockPos::new(3, -60, 3);
        w.players.get_mut(&alice).unwrap().sleeping = Some(bed);
        assert_eq!(extras(&w), [frame(time::sleep_data(alice, Some(bed)))]);
    }
}
