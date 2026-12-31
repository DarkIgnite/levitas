//! Cooldowns of items, after the Minecraft Wiki's "Cooldown" and "Data component format"
//! (`use_cooldown`) pages: after its use, no item of the same cooldown group can be used
//! by that player for a while. The group is the item itself unless the component names
//! one. Clients grey the items out by themselves once told.

use levitas_nbt::Tag;

use super::*;
use crate::components::{full_id, is_id};

/// The groups a player cannot use now, and the tick each is over.
#[derive(Default)]
pub struct Cooldowns(Vec<(String, u64)>);

impl Cooldowns {
    /// Makes the ticks relative to `now`, for the way to another dimension.
    pub(super) fn packed(&mut self, now: u64) {
        self.0.retain(|(_, until)| *until > now);
        for (_, until) in &mut self.0 {
            *until -= now;
        }
    }

    /// And back again.
    pub(super) fn unpacked(&mut self, now: u64) {
        for (_, until) in &mut self.0 {
            *until += now;
        }
    }
}

/// The cooldown group of a stack and how long its use lasts there, in ticks.
fn cooldown(stack: &Stack) -> Option<(String, u64)> {
    let Some(Tag::Compound(c)) = stack.component("minecraft:use_cooldown") else {
        return None;
    };
    // As many as the packet can tell.
    let ticks = (c.float("seconds").unwrap_or(0.0) * 20.0)
        .round()
        .min(f64::from(i32::MAX));
    // Clients cannot read a group that is no name.
    let group = match c.str("cooldown_group").filter(|g| is_id(g)) {
        Some(group) => full_id(group),
        None => stack.info()?.name.to_owned(),
    };
    (ticks >= 1.0).then_some((group, ticks as u64))
}

impl World {
    /// Whether player `id` has to wait before using `stack` again.
    pub(super) fn on_cooldown(&self, id: i32, stack: &Stack) -> bool {
        let Some(p) = self.players.get(&id).filter(|p| !p.cooldowns.0.is_empty()) else {
            return false;
        };
        let group = match cooldown(stack) {
            Some((group, _)) => group,
            None => stack.info().map_or(String::new(), |i| i.name.to_owned()),
        };
        p.cooldowns
            .0
            .iter()
            .any(|(g, until)| *g == group && *until > self.now())
    }

    /// A player used `stack`: its cooldown begins, if it has one.
    pub(super) fn start_cooldown(&mut self, id: i32, stack: &Stack) {
        let Some((group, ticks)) = cooldown(stack) else {
            return;
        };
        let now = self.now();
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        p.cooldowns
            .0
            .retain(|(g, until)| *until > now && *g != group);
        let packet = Writer::packet(clientbound::COOLDOWN)
            .string(&group)
            .varint(ticks as i32);
        p.cooldowns.0.push((group, now + ticks));
        self.send(id, packet);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_is_the_item_unless_the_component_names_one() {
        let stack = |name: &str| Stack::new(ItemInfo::id_of(name).unwrap(), 1);
        assert_eq!(
            cooldown(&stack("minecraft:wind_charge")),
            Some(("minecraft:wind_charge".to_owned(), 10))
        );
        assert_eq!(cooldown(&stack("minecraft:stone")), None);
        let slow = stack("minecraft:apple").with_component(
            "minecraft:use_cooldown",
            Some(Tag::Compound(
                levitas_nbt::Compound::new()
                    .with("seconds", 2.5f32)
                    .with("cooldown_group", "snacks"),
            )),
        );
        assert_eq!(cooldown(&slow), Some(("minecraft:snacks".to_owned(), 50)));
    }
}
