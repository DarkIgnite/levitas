//! Placing, using and breaking blocks in the world, neighbour updates, and scheduled
//! block ticks. The rules themselves live in [`crate::blocks`].

use std::collections::VecDeque;

use levitas_nbt::{Compound, Tag};
use levitas_registry::{collision_boxes, sound_id, BlockInfo};

use super::*;
use crate::blocks::place::{place, PlaceContext};
use crate::blocks::{self, offset, prop, with, with_bool, Dir};

/// The most blocks one change may update in a chain, as a guard against loops.
const MAX_UPDATES: usize = 4096;
const SOUND_CATEGORY_BLOCKS: i32 = 4;
/// Ticks a button stays pressed.
const WOODEN_BUTTON_TICKS: u64 = 30;
const STONE_BUTTON_TICKS: u64 = 20;

/// What came of using an item on a block.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Used {
    /// The item did something to the block, or was placed.
    Item,
    /// The block was used, whatever was held: a door, a chest.
    Block,
    Nothing,
}

impl World {
    pub(super) fn use_item_on(
        &mut self,
        id: i32,
        hand: i32,
        pos: BlockPos,
        face: i32,
        cursor: [f32; 3],
        sequence: i32,
    ) {
        let Some(p) = self.players.get(&id) else {
            return;
        };
        let held = p.inventory.slots[p.hand_slot(hand)];
        let before = self.block(pos);
        if self.on_cooldown(id, &held) {
            self.resync_around(id, pos);
            return self.ack(id, sequence);
        }
        let used = self.use_on_block(id, hand, pos, face, cursor);
        self.ack(id, sequence);
        match used {
            Used::Item => self.item_used_on(id, pos, before, held),
            Used::Block => self.block_clicked(id, pos, held),
            Used::Nothing => {}
        }
    }

    /// Uses what a player holds on a block, or the block itself.
    fn use_on_block(
        &mut self,
        id: i32,
        hand: i32,
        pos: BlockPos,
        face: i32,
        cursor: [f32; 3],
    ) -> Used {
        let Some(p) = self.players.get(&id) else {
            return Used::Nothing;
        };
        let slot = p.hand_slot(hand);
        let stack = p.inventory.slots[slot];
        let (alive, survival) = (p.alive, p.survival());
        let (yaw, pitch, sneaking) = (p.yaw, p.pitch, p.sneaking);
        let Some(face) = Dir::from_face(face).filter(|_| alive) else {
            return Used::Nothing;
        };

        if self.is_off_limits(id, pos) {
            self.resync_around(id, offset(pos, face));
            return Used::Nothing;
        }

        // Using a container or a door works unless sneaking with something in hand.
        let clicked = self.block(pos);
        let may_use = hand == 0 && !(sneaking && !stack.is_empty());
        if hand == 0 && self.use_bell(id, pos, clicked, face, cursor[1]) {
            return Used::Block;
        }
        if hand == 0 && self.use_fence(id, pos, clicked) {
            return Used::Block;
        }
        if self.use_hive(id, slot, pos, clicked) {
            return Used::Item;
        }
        match self.use_vault(id, slot, pos, clicked) {
            Some(true) => return Used::Item,
            Some(false) => return Used::Block,
            None => {}
        }
        if hand == 0 && super::kin::block_used(self, id, slot, pos, clicked) {
            return Used::Item;
        }
        if may_use
            && (self.open_container(id, pos, clicked)
                || self.use_dragon_egg(pos, clicked)
                || self.interact(id, pos, clicked))
        {
            return Used::Block;
        }
        if may_use
            && (self.use_sign(id, slot, pos, clicked)
                || self.use_farm_block(id, slot, pos, clicked)
                || self.use_decorated_pot(id, slot, pos, clicked)
                || self.use_shelf(id, slot, pos, clicked, face, cursor)
                || self.use_jukebox(id, slot, pos, clicked)
                || self.use_lectern(id, slot, pos, clicked)
                || self.use_cauldron(id, slot, pos, clicked)
                || self.use_flower_pot(id, slot, pos, clicked)
                || self.use_respawn_anchor(id, slot, pos, clicked))
        {
            return Used::Item;
        }

        // In adventure mode what follows takes an item made for this block, but for lighting
        // TNT.
        let held = ItemInfo::get(stack.item).map_or("", |i| i.name);
        let lights = blocks::name(clicked) == "minecraft:tnt"
            && matches!(held, "minecraft:flint_and_steel" | "minecraft:fire_charge");
        if !lights && !self.may_place(id, slot, pos) {
            self.resync_around(id, offset(pos, face));
            return Used::Nothing;
        }

        if self.place_minecart(id, slot, pos)
            || self.place_hanging(id, slot, pos, face)
            || self.place_armor_stand(id, slot, pos, face)
            || self.place_crystal(id, slot, pos)
            || self.egg_on_block(id, slot, pos, face)
        {
            return Used::Item;
        }
        if self.use_rocket_on(id, slot, pos, face) {
            return Used::Item;
        }
        if !stack.is_empty() && self.start_brushing(id, hand, pos, face, clicked) {
            return Used::Item;
        }
        if !stack.is_empty() && self.use_tool_on_block(id, slot, pos, face, clicked) {
            return Used::Item;
        }

        let block_state = stack.info().map_or(block::AIR, |i| i.block);
        if !stack.is_empty() && block_state != block::AIR {
            let ctx = PlaceContext {
                clicked: pos,
                face,
                cursor,
                yaw,
                pitch,
                sneaking,
            };
            let placed = place(block_state, &ctx, &mut |q| self.block(q));
            match placed {
                Some(blocks) if !self.obstructed(&blocks) => {
                    for &(q, state) in &blocks {
                        let state = super::bees::placed_state(state, &stack);
                        self.set_block(q, state);
                        if let Some(mut entity) = BlockEntity::for_block(state) {
                            super::bees::fill_from_item(&mut entity, &stack);
                            super::shulker_boxes::fill_from_item(&mut entity, &stack);
                            if let BlockEntity::Chest(chest) = &mut entity {
                                super::item_uses::fill_placed(self, chest, &stack);
                            }
                            if let (BlockEntity::Pot(pot), Some(sides)) =
                                (&mut entity, stack.sherds)
                            {
                                pot.sherds = sides.map(i32::from);
                            }
                            if let BlockEntity::Banner(banner) = &mut entity {
                                banner.patterns = stack.patterns;
                            }
                            self.block_entities.insert(q, entity);
                        }
                    }
                    for &(q, state) in &blocks {
                        self.update_neighbors(q);
                        self.check_falling(q, state);
                    }
                    if let Some(&(q, placed)) = blocks.first() {
                        // The placer's client plays the sound itself.
                        let sound = crate::blocks::place_sound(placed);
                        let at = [q.x, q.y, q.z].map(|v| f64::from(v) + 0.5);
                        self.play_sound_at(&sound, at, 1.0, 0.8, Some(id));
                        self.sign_placed(id, q);
                        self.try_build_golem(q);
                        super::kin::block_placed(self, id, q, placed);
                        self.placed_block(id, q, stack);
                    }
                    let used = self.players[&id].inventory.slots[slot].item;
                    self.stat(id, levitas_registry::stat_type::USED, used, 1);
                    if survival {
                        let p = self.players.get_mut(&id).expect("player exists");
                        p.inventory.take(slot, 1);
                        let update = p.inventory.set_slot_packet(slot);
                        self.send(id, update);
                    }
                    return Used::Item;
                }
                // Undo whatever the client predicted around the click.
                _ => self.resync_around(id, offset(pos, face)),
            }
        }
        Used::Nothing
    }

    /// Whether any of the blocks would overlap a player.
    fn obstructed(&self, blocks: &[(BlockPos, u16)]) -> bool {
        blocks.iter().any(|&(pos, state)| {
            collision_boxes(state).iter().any(|b| {
                let min = [
                    f64::from(pos.x) + f64::from(b[0]),
                    f64::from(pos.y) + f64::from(b[1]),
                    f64::from(pos.z) + f64::from(b[2]),
                ];
                let max = [
                    f64::from(pos.x) + f64::from(b[3]),
                    f64::from(pos.y) + f64::from(b[4]),
                    f64::from(pos.z) + f64::from(b[5]),
                ];
                self.players
                    .values()
                    .filter(|p| p.alive && !p.is_spectator())
                    .any(|p| {
                        let lo = [p.pos[0] - 0.3, p.pos[1], p.pos[2] - 0.3];
                        let hi = [p.pos[0] + 0.3, p.pos[1] + 1.8, p.pos[2] + 0.3];
                        (0..3).all(|i| min[i] < hi[i] && lo[i] < max[i])
                    })
            })
        })
    }

    /// Sends the real blocks at and around `center` to a player whose prediction failed.
    fn resync_around(&mut self, id: i32, center: BlockPos) {
        let positions: Vec<BlockPos> = std::iter::once(center)
            .chain(Dir::ALL.map(|d| offset(center, d)))
            .collect();
        for pos in positions {
            let state = self.block(pos);
            self.send(id, block_update(pos, state));
        }
    }

    /// Opens, closes, flips or presses a block. Returns whether it was something to use.
    fn interact(&mut self, id: i32, pos: BlockPos, state: u16) -> bool {
        if self.use_bed(id, pos, state) {
            return true;
        }
        if self.eat_cake(id, pos, state) {
            return true;
        }
        if !blocks::toggles(state) {
            return false;
        }
        let name = blocks::name(state);
        let adjusts = matches!(
            name,
            "minecraft:daylight_detector"
                | "minecraft:comparator"
                | "minecraft:repeater"
                | "minecraft:redstone_wire"
        );
        if adjusts
            && self
                .players
                .get(&id)
                .is_some_and(|p| p.mode == GAME_MODE_ADVENTURE)
        {
            return false;
        }
        if block_has_tag(state, "minecraft:buttons") {
            if prop(state, "powered") != Some("true") {
                let delay = if block_has_tag(state, "minecraft:wooden_buttons") {
                    WOODEN_BUTTON_TICKS
                } else {
                    STONE_BUTTON_TICKS
                };
                self.set_block_updating(pos, with_bool(state, "powered", true));
                self.schedule(pos, state, delay);
                self.play_sound(&button_sound(name, true), pos, Some(id));
                super::vibrations::switched(self, id, pos, true);
            }
            return true;
        }
        if name == "minecraft:note_block" {
            self.tune_note_block(pos, state);
            use levitas_registry::{custom_stat, stat_type};
            self.stat(id, stat_type::CUSTOM, custom_stat::TUNE_NOTEBLOCK, 1);
            return true;
        }
        if name == "minecraft:daylight_detector" {
            self.invert_daylight_detector(pos, state);
            return true;
        }
        if name == "minecraft:comparator" {
            let subtract = prop(state, "mode") != Some("subtract");
            let mode = if subtract { "subtract" } else { "compare" };
            self.set_block(pos, with(state, "mode", mode));
            self.play_sound_pitched(
                "minecraft:block.comparator.click",
                pos,
                None,
                if subtract { 0.55 } else { 0.5 },
            );
            return true;
        }
        if name == "minecraft:repeater" {
            // Each use adds a redstone tick of delay, up to four, then starts over.
            let delay: u8 = prop(state, "delay")
                .and_then(|d| d.parse().ok())
                .unwrap_or(1);
            let next = delay % 4 + 1;
            self.set_block(pos, with(state, "delay", &next.to_string()));
            return true;
        }
        if name == "minecraft:redstone_wire" {
            // Dust that connects to nothing turns from a cross into a dot and back.
            let shape = blocks::redstone::click_shape(state, pos, &mut |q| self.block(q));
            if let Some(new) = shape {
                self.set_block(pos, new);
            }
            return shape.is_some();
        }
        if name == "minecraft:lever" {
            let on = prop(state, "powered") != Some("true");
            self.set_block_updating(pos, with_bool(state, "powered", on));
            self.play_sound_pitched(
                "minecraft:block.lever.click",
                pos,
                Some(id),
                if on { 0.6 } else { 0.5 },
            );
            super::vibrations::switched(self, id, pos, on);
            return true;
        }
        // Doors keep their open state on the lower half; the upper half follows it.
        let pos = if blocks::is_door(state) && prop(state, "half") == Some("upper") {
            offset(pos, Dir::Down)
        } else {
            pos
        };
        let state = self.block(pos);
        let opening = prop(state, "open") != Some("true");
        let mut new = with_bool(state, "open", opening);
        if block_has_tag(state, "minecraft:fence_gates") && opening {
            // A gate swings away from whoever opens it.
            let player = Dir::from_yaw(self.players[&id].yaw);
            if prop(state, "facing") == Some(player.opposite().name()) {
                new = with(new, "facing", player.name());
            }
        }
        self.set_block_updating(pos, new);
        self.play_sound(&toggle_sound(state, opening), pos, Some(id));
        super::vibrations::opened(self, Some(id), pos, opening);
        true
    }

    /// Sets a block and lets its neighbours react.
    pub(super) fn set_block_updating(&mut self, pos: BlockPos, state: u16) {
        self.set_block(pos, state);
        self.update_neighbors(pos);
        self.check_falling(pos, state);
    }

    /// Re-evaluates the blocks around `origin` after it changed, and so on outwards for as
    /// long as blocks keep changing. Blocks that lose their support pop off with drops.
    pub(super) fn update_neighbors(&mut self, origin: BlockPos) {
        let mut queue: VecDeque<BlockPos> = Dir::ALL.map(|d| offset(origin, d)).into();
        let mut budget = MAX_UPDATES;
        while let Some(pos) = queue.pop_front() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            // Updates do not load chunks or reach outside the world.
            if !(MIN_Y..=MAX_Y).contains(&pos.y) || !self.chunks.contains_key(&pos.chunk()) {
                continue;
            }
            let old = self.block(pos);
            let new = blocks::updated(old, pos, &mut |q| self.block(q));
            if new == old {
                self.check_falling(pos, old);
                continue;
            }
            if is_air(new) {
                self.pop_block(pos, old);
            } else {
                self.set_block(pos, new);
            }
            self.check_falling(pos, new);
            queue.extend(Dir::ALL.map(|d| offset(pos, d)));
        }
    }

    pub(super) fn check_falling(&mut self, pos: BlockPos, state: u16) {
        if !self.chunks.contains_key(&pos.chunk()) {
            return;
        }
        self.sponge_reacts(pos, state);
        let can_fall = if blocks::is_gravity_block(state) {
            pos.y > MIN_Y && blocks::can_fall_through(self.block(offset(pos, Dir::Down)))
        } else if blocks::is_stalactite(state) {
            pos.y > MIN_Y && !blocks::stalactite_supported(pos, &mut |q| self.block(q))
        } else {
            false
        };
        if can_fall {
            self.schedule(pos, state, 2);
        }
    }

    /// A block knocked off by an update: it disappears and drops its loot.
    pub(super) fn pop_block(&mut self, pos: BlockPos, state: u16) {
        super::vibrations::popped(self, pos, state);
        self.wash_away(pos, state);
    }

    /// Breaks a block a fluid flows into, which sculk sensors do not hear.
    pub(super) fn wash_away(&mut self, pos: BlockPos, state: u16) {
        // Pots and banners drop with their sherds and layers.
        let own = self.pot_item(pos).or_else(|| self.banner_item(pos, state));
        self.set_block(pos, block::AIR);
        self.remove_block_entity(pos);
        self.broadcast(
            Writer::packet(clientbound::LEVEL_EVENT)
                .i32(LEVEL_EVENT_BLOCK_BREAK)
                .position(pos)
                .i32(i32::from(state))
                .bool(false),
            None,
        );
        if let Some(own) = own {
            self.drop_at_block(pos, own);
            return;
        }
        // Chorus flowers only drop when broken by hand or shot.
        if blocks::chorus::is_flower(state) {
            return;
        }
        let drops = self.loot.block_drops(&mut LootContext {
            state,
            tool: 0,
            rng: &mut self.rng,
            enchants: Default::default(),
            entity: Default::default(),
        });
        for stack in drops {
            self.drop_at_block(pos, stack);
        }
    }

    /// Whether a block tick is waiting for this block at `pos`.
    pub(super) fn is_scheduled(&self, pos: BlockPos, state: u16) -> bool {
        self.scheduled
            .contains(pos, BlockInfo::of(state).first_state)
    }

    /// Has the block at `pos` tick `delay` ticks from now, unless a tick is waiting for
    /// it already.
    pub(super) fn schedule(&mut self, pos: BlockPos, state: u16, delay: u64) {
        self.schedule_with(pos, state, delay, 0);
    }

    /// Like [`World::schedule`], ahead of the ticks with a higher `priority`.
    pub(super) fn schedule_with(&mut self, pos: BlockPos, state: u16, delay: u64, priority: i8) {
        let block = BlockInfo::of(state).first_state;
        // Never within the same tick, which could go on for ever.
        let due = self.tick + delay.max(1);
        if self.scheduled.add(due, priority, pos, block) {
            self.dirty.insert(pos.chunk());
        }
    }

    /// Runs the block ticks that are due. What each one powers settles before the next.
    pub(super) fn tick_scheduled(&mut self) {
        for _ in 0..super::block_ticks::MAX_TICKS {
            // A machine too big for one tick runs slower, rather than piling up work.
            if self.redstone_waits() {
                return;
            }
            let Some((pos, block)) = self.scheduled.pop_due(self.tick) else {
                return;
            };
            self.run_block_tick(pos, block);
            self.tick_redstone();
        }
    }

    /// One block tick, for `block` in any of its states; nothing if it is gone.
    fn run_block_tick(&mut self, pos: BlockPos, block: u16) {
        if !self.chunks.contains_key(&pos.chunk()) {
            return;
        }
        self.dirty.insert(pos.chunk());
        let state = self.block(pos);
        if BlockInfo::of(state).first_state != block {
            return;
        }
        self.lectern_tick(pos, state);
        super::kin::scheduled_tick(self, pos, state);
        if block_has_tag(state, "minecraft:lightning_rods")
            && prop(state, "powered") == Some("true")
        {
            self.set_block_updating(pos, with_bool(state, "powered", false));
        }
        if block_has_tag(state, "minecraft:buttons")
            && prop(state, "powered") == Some("true")
            && !self.button_held(pos, state)
        {
            self.set_block_updating(pos, with_bool(state, "powered", false));
            self.play_sound(&button_sound(blocks::name(state), false), pos, None);
        }
        let can_fall = if blocks::is_gravity_block(state) {
            pos.y > MIN_Y && blocks::can_fall_through(self.block(offset(pos, Dir::Down)))
        } else if blocks::is_stalactite(state) {
            pos.y > MIN_Y && !blocks::stalactite_supported(pos, &mut |q| self.block(q))
        } else {
            false
        };
        if can_fall {
            self.spawn_falling_block(pos, state);
        }
        if crate::blocks::fire::is_fire(state) {
            self.fire_tick(pos, state);
        }
        self.composter_tick(pos, state);
        self.frosted_ice_tick(pos, state);
        if crate::blocks::redstone::is_component(state) {
            self.redstone_tick(pos, state);
        }
    }

    /// Scheduled ticks in a chunk, in the vanilla `block_ticks` form.
    pub(super) fn scheduled_ticks_in(&self, cx: i32, cz: i32) -> Vec<Compound> {
        self.scheduled.save((cx, cz), self.tick)
    }

    /// Restores scheduled ticks saved with a chunk.
    pub(super) fn load_scheduled_ticks(&mut self, ticks: &[Tag]) {
        self.scheduled.load(ticks, self.tick);
    }

    /// Forgets scheduled ticks of an unloaded chunk (they were saved with it).
    pub(super) fn drop_scheduled_ticks(&mut self, cx: i32, cz: i32) {
        self.scheduled.drop_chunk((cx, cz));
    }

    pub(super) fn play_sound(&mut self, name: &str, pos: BlockPos, except: Option<i32>) {
        let pitch = self.rng.f64() as f32 * 0.1 + 0.9;
        self.play_sound_pitched(name, pos, except, pitch);
    }

    /// Plays a sound at a block for everyone but `except` (who already heard it, having
    /// predicted the action).
    fn play_sound_pitched(&mut self, name: &str, pos: BlockPos, except: Option<i32>, pitch: f32) {
        let centre = [pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5);
        self.play_sound_at(name, centre, 1.0, pitch, except);
    }

    /// Plays a block sound at a point for everyone but `except`.
    pub(super) fn play_sound_at(
        &mut self,
        name: &str,
        at: [f64; 3],
        volume: f32,
        pitch: f32,
        except: Option<i32>,
    ) {
        let Some(sound) = sound_id(name) else {
            return;
        };
        let seed = self.rng.next_u64() as i64;
        let fixed = |v: f64| (v * 8.0) as i32; // positions are sent in 1/8 blocks
        self.broadcast(
            Writer::packet(clientbound::SOUND)
                .varint(sound + 1)
                .varint(SOUND_CATEGORY_BLOCKS)
                .i32(fixed(at[0]))
                .i32(fixed(at[1]))
                .i32(fixed(at[2]))
                .f32(volume)
                .f32(pitch)
                .i64(seed),
            except,
        );
    }
}

/// The wood (or metal) family a door, trapdoor, gate or button sounds like.
fn sound_family(name: &str) -> &'static str {
    if name.contains("bamboo") {
        "bamboo_wood"
    } else if name.contains("cherry") {
        "cherry_wood"
    } else if name.contains("crimson") || name.contains("warped") {
        "nether_wood"
    } else if name.contains("copper") {
        "copper"
    } else if name.contains("iron") {
        "iron"
    } else {
        "wooden"
    }
}

pub(super) fn toggle_sound(state: u16, opening: bool) -> String {
    let name = blocks::name(state);
    let family = sound_family(name);
    let action = if opening { "open" } else { "close" };
    let kind = if blocks::is_door(state) {
        format!("{family}_door")
    } else if block_has_tag(state, "minecraft:trapdoors") {
        format!("{family}_trapdoor")
    } else if family == "wooden" {
        "fence_gate".to_owned()
    } else {
        format!("{family}_fence_gate")
    };
    format!("minecraft:block.{kind}.{action}")
}

pub(super) fn button_sound(name: &str, on: bool) -> String {
    let family = match sound_family(name) {
        "wooden" if name.contains("stone") || name.contains("blackstone") => "stone",
        family => family,
    };
    let action = if on { "click_on" } else { "click_off" };
    format!("minecraft:block.{family}_button.{action}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_exist() {
        let door = BlockInfo::by_name("minecraft:cherry_door")
            .unwrap()
            .default_state;
        assert!(sound_id(&toggle_sound(door, true)).is_some());
        let gate = BlockInfo::by_name("minecraft:oak_fence_gate")
            .unwrap()
            .default_state;
        assert!(sound_id(&toggle_sound(gate, false)).is_some());
        let trapdoor = BlockInfo::by_name("minecraft:warped_trapdoor")
            .unwrap()
            .default_state;
        assert!(sound_id(&toggle_sound(trapdoor, true)).is_some());
        for button in [
            "minecraft:stone_button",
            "minecraft:oak_button",
            "minecraft:polished_blackstone_button",
        ] {
            assert!(sound_id(&button_sound(button, true)).is_some(), "{button}");
        }
    }
}
