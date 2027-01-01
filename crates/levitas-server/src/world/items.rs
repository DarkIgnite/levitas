//! Dropped item entities: spawning, simple physics, pickup and despawning. The client
//! simulates item motion itself; the server runs a rough copy so pickups happen where the
//! item visibly lies.

use levitas_nbt::{Compound, Tag};

use super::vibrations::{Cause, Event, Who};
use super::*;
use crate::blocks::fluid::{fluid_at, Fluid};

/// Ticks before an item can be picked up.
const PICKUP_DELAY_BROKEN: u32 = 10;
const PICKUP_DELAY_THROWN: u32 = 40;
/// Items vanish after five minutes.
const DESPAWN_AGE: i32 = 6000;
/// The saved age of an item that never despawns.
const AGELESS: i32 = i16::MIN as i32;
const GRAVITY: f64 = 0.04;
/// An item's height, and half its width.
pub(super) const SIZE: f64 = 0.25;
pub(super) const HALF: f64 = 0.125;
/// How hard flowing water pushes an item each tick.
const WATER_PUSH: f64 = 0.014;
/// Entity data index of the item stack, and the item stack serializer.
const DATA_ITEM: u8 = 8;
const SERIALIZER_ITEM_STACK: i32 = 7;

pub struct ItemEntity {
    pub(super) stack: Stack,
    pub(super) pos: [f64; 3],
    pub(super) vel: [f64; 3],
    on_ground: bool,
    /// Negative for those that stay longer.
    age: i32,
    pickup_delay: u32,
    /// The player who threw it, to blame for the noise it makes.
    pub(super) thrower: Option<i32>,
    /// The mob that threw it: an allay bringing it.
    pub(super) brought_by: Option<i32>,
    /// Players who have it shown: those with its chunk loaded.
    pub(super) viewers: HashSet<i32>,
}

impl ItemEntity {
    pub(super) fn pos(&self) -> [f64; 3] {
        self.pos
    }

    pub(super) fn stack_ref(&self) -> Stack {
        self.stack
    }

    /// Whether its pickup delay is over.
    pub(super) fn can_be_picked_up(&self) -> bool {
        self.pickup_delay == 0
    }

    /// The player who threw it, if one did since the server started.
    pub(super) fn thrower(&self) -> Option<i32> {
        self.thrower
    }

    #[cfg(test)]
    pub fn stack(&self) -> Stack {
        self.stack
    }

    pub fn position(&self) -> [f64; 3] {
        self.pos
    }

    pub fn chunk(&self) -> (i32, i32) {
        (
            (self.pos[0] / 16.0).floor() as i32,
            (self.pos[2] / 16.0).floor() as i32,
        )
    }

    pub fn velocity(&self) -> [f64; 3] {
        self.vel
    }

    /// Moves it, as a piston does.
    pub fn shove(&mut self, to: [f64; 3], vel: [f64; 3]) {
        self.pos = to;
        self.vel = vel;
        self.on_ground = false;
    }

    /// The item as vanilla saves it in `entities/` region files.
    pub fn to_nbt(&self) -> Compound {
        let doubles = |v: [f64; 3]| v.iter().map(|&x| Tag::Double(x)).collect::<Vec<_>>();
        Compound::new()
            .with("id", "minecraft:item")
            .with("Pos", doubles(self.pos))
            .with("Motion", doubles(self.vel))
            .with("OnGround", self.on_ground)
            .with(
                "Age",
                self.age.clamp(i16::MIN.into(), i16::MAX.into()) as i16,
            )
            .with("PickupDelay", self.pickup_delay.min(i16::MAX as u32) as i16)
            .with("Item", self.stack.to_nbt())
    }

    pub fn from_nbt(nbt: &Compound) -> Option<ItemEntity> {
        let triple = |key: &str| -> Option<[f64; 3]> {
            let v: Vec<f64> = nbt.list(key)?.iter().filter_map(Tag::as_f64).collect();
            <[f64; 3]>::try_from(v).ok()
        };
        let stack = Stack::from_nbt(nbt.compound("Item")?);
        if stack.is_empty() {
            return None;
        }
        Some(ItemEntity {
            stack,
            pos: triple("Pos")?,
            vel: triple("Motion").unwrap_or([0.0; 3]),
            on_ground: nbt.int("OnGround").unwrap_or(0) != 0,
            age: nbt.int("Age").unwrap_or(0) as i32,
            pickup_delay: nbt.int("PickupDelay").unwrap_or(0).max(0) as u32,
            thrower: None,
            brought_by: None,
            viewers: HashSet::default(),
        })
    }
}

pub fn spawn_packets(id: i32, item: &ItemEntity) -> [Writer; 2] {
    // Velocity is sent in 1/8000 blocks per tick.
    [
        Writer::packet(clientbound::ADD_ENTITY)
            .varint(id)
            .uuid(id as u128) // unique enough for entities that are never persisted
            .varint(entity_type::ITEM)
            .f64(item.pos[0])
            .f64(item.pos[1])
            .f64(item.pos[2])
            .lp_vec3([item.vel[0], item.vel[1], item.vel[2]])
            .u8(0)
            .u8(0)
            .u8(0) // pitch, yaw, head yaw
            .varint(0), // entity data
        item_data(id, item.stack),
    ]
}

fn item_data(id: i32, stack: Stack) -> Writer {
    let packet = Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_ITEM)
        .varint(SERIALIZER_ITEM_STACK);
    crate::inventory::write_stack(packet, stack).u8(0xFF) // end of entity data
}

pub(super) fn remove_entity(id: i32) -> Writer {
    Writer::packet(clientbound::REMOVE_ENTITIES)
        .varint(1)
        .varint(id)
}

impl World {
    /// Drops an item flying off with `vel`, as a caught fish is thrown to the angler.
    pub(super) fn spawn_item_moving(&mut self, stack: Stack, pos: [f64; 3], vel: [f64; 3]) {
        self.spawn_item(stack, pos, vel, 0);
    }

    /// Pulls a dropped item along (a fishing rod reeling it in).
    pub(super) fn pull_item(&mut self, id: i32, by: [f64; 3]) {
        if let Some(item) = self.items.get_mut(&id) {
            for (v, b) in item.vel.iter_mut().zip(by) {
                *v += b;
            }
        }
    }

    pub(super) fn spawn_item(
        &mut self,
        stack: Stack,
        pos: [f64; 3],
        vel: [f64; 3],
        pickup_delay: u32,
    ) -> i32 {
        if stack.is_empty() {
            return 0;
        }
        let id = next_entity_id();
        let mut item = ItemEntity {
            stack,
            pos,
            vel,
            on_ground: false,
            age: 0,
            pickup_delay,
            thrower: None,
            brought_by: None,
            viewers: HashSet::default(),
        };
        item.viewers = self.watchers_of(chunk_of(pos));
        let viewers: Vec<i32> = item.viewers.iter().copied().collect();
        for packet in spawn_packets(id, &item) {
            let f = frame(packet);
            for &pid in &viewers {
                if let Some(p) = self.players.get_mut(&pid) {
                    p.deliver(&f);
                }
            }
        }
        self.items.insert(id, item);
        id
    }

    /// Pops an item out of a broken block, like vanilla's block drops.
    pub(super) fn drop_at_block(&mut self, pos: BlockPos, mut stack: Stack) {
        self.keep_contents(pos, &mut stack);
        let jitter = |rng: &mut Rng| rng.f64() * 0.5 - 0.25;
        let at = [
            f64::from(pos.x) + 0.5 + jitter(&mut self.rng),
            f64::from(pos.y) + 0.5 + jitter(&mut self.rng),
            f64::from(pos.z) + 0.5 + jitter(&mut self.rng),
        ];
        let vel = [self.rng.f64() * 0.2 - 0.1, 0.2, self.rng.f64() * 0.2 - 0.1];
        self.spawn_item(stack, at, vel, PICKUP_DELAY_BROKEN);
    }

    /// An item fired out of a dropper or dispenser.
    pub(super) fn spawn_dropped(&mut self, stack: Stack, at: [f64; 3], vel: [f64; 3]) {
        self.spawn_item(stack, at, vel, PICKUP_DELAY_BROKEN);
    }

    /// A hopper takes in items lying on top of it. Returns whether it took any.
    /// Changes what a dropped item is, telling everyone.
    pub(super) fn set_item_stack(&mut self, id: i32, stack: Stack) {
        if let Some(item) = self.items.get_mut(&id) {
            item.stack = stack;
            self.broadcast(item_data(id, stack), None);
        }
    }

    /// Scatters an item in a random direction, as a dying player's inventory does.
    pub(super) fn scatter_item(&mut self, pos: [f64; 3], stack: Stack) {
        let speed = self.rng.f64() * 0.5;
        let angle = self.rng.f64() * std::f64::consts::TAU;
        let vel = [-angle.sin() * speed, 0.2, angle.cos() * speed];
        let at = [pos[0], pos[1] + 1.32, pos[2]];
        self.spawn_item(stack, at, vel, PICKUP_DELAY_THROWN);
    }

    /// Drops what a boss leaves behind, which stays twice as long as other items.
    pub(super) fn drop_trophy(&mut self, pos: [f64; 3], stack: Stack) {
        let id = self.spawn_item(stack, pos, [0.0, 0.2, 0.0], PICKUP_DELAY_THROWN);
        if let Some(item) = self.items.get_mut(&id) {
            item.age = -DESPAWN_AGE;
        }
    }

    /// Throws an item from a player's eyes in the direction they look.
    pub(super) fn throw_from_player(&mut self, id: i32, stack: Stack) {
        let Some(p) = self.players.get(&id) else {
            return;
        };
        let (yaw, pitch) = (
            f64::from(p.yaw).to_radians(),
            f64::from(p.pitch).to_radians(),
        );
        let at = [p.pos[0], p.pos[1] + 1.32, p.pos[2]];
        let vel = [
            -yaw.sin() * pitch.cos() * 0.3,
            -pitch.sin() * 0.3 + 0.1,
            yaw.cos() * pitch.cos() * 0.3,
        ];
        self.stat(
            id,
            levitas_registry::stat_type::DROPPED,
            stack.item,
            stack.count,
        );
        self.stat(
            id,
            levitas_registry::stat_type::CUSTOM,
            levitas_registry::custom_stat::DROP,
            1,
        );
        let item = self.spawn_item(stack, at, vel, PICKUP_DELAY_THROWN);
        if let Some(item) = self.items.get_mut(&item) {
            item.thrower = Some(id);
        }
    }

    /// Drops one item, or the whole stack, from the selected hotbar slot (the Q key).
    pub(super) fn drop_held(&mut self, id: i32, whole_stack: bool) {
        let Some(p) = self.players.get_mut(&id) else {
            return;
        };
        let slot = p.hand_slot(0);
        let amount = if whole_stack { i32::MAX } else { 1 };
        let stack = p.inventory.take(slot, amount);
        if stack.is_empty() {
            return;
        }
        let update = p.inventory.set_slot_packet(slot);
        self.send(id, update);
        super::player_looks::end_stale_uses(self);
        self.throw_from_player(id, stack);
    }

    pub(super) fn tick_items(&mut self) {
        let ids: Vec<i32> = self.items.keys().copied().collect();
        for id in ids {
            let mut item = self.items.remove(&id).expect("item exists");
            if item.age != AGELESS {
                item.age += 1;
            }
            item.pickup_delay = item.pickup_delay.saturating_sub(1);
            self.move_item(&mut item);

            // Items that fall into lava burn up.
            let cell = BlockPos::new(
                item.pos[0].floor() as i32,
                item.pos[1].floor() as i32,
                item.pos[2].floor() as i32,
            );
            let in_lava = self
                .loaded_block(cell)
                .and_then(crate::blocks::fluid::fluid_at)
                .is_some_and(|f| f.fluid == crate::blocks::fluid::Fluid::Lava)
                && !super::item_uses::resists(&item.stack, "minecraft:lava");
            if in_lava {
                self.play_sound_at("minecraft:entity.generic.burn", item.pos, 0.4, 2.0, None);
                self.spill_box(&item.stack, item.pos);
            }
            if in_lava || item.age > DESPAWN_AGE || item.pos[1] < f64::from(MIN_Y - 64) {
                self.broadcast(remove_entity(id), None);
                continue;
            }
            if item.pickup_delay == 0 && self.pick_up(id, &mut item) {
                continue;
            }
            self.items.insert(id, item);
        }
    }

    fn move_item(&mut self, item: &mut ItemEntity) {
        let cell = |p: [f64; 3]| {
            BlockPos::new(
                p[0].floor() as i32,
                p[1].floor() as i32,
                p[2].floor() as i32,
            )
        };
        // Items in chunks nobody has loaded stay frozen, as in vanilla.
        if !self.chunks.contains_key(&cell(item.pos).chunk()) {
            return;
        }
        if item.on_ground {
            // Whatever it lay on may be gone.
            if self.clip_move(item.pos, HALF, SIZE, 1, -0.01) < -0.005 {
                item.on_ground = false;
            }
        }
        // Flowing water carries items along, and they float up through water.
        let here = cell(item.pos);
        let in_water = self
            .loaded_block(here)
            .and_then(fluid_at)
            .is_some_and(|f| f.fluid == Fluid::Water);
        if in_water {
            let flow = self.flow_vector(here, Fluid::Water);
            item.vel[0] += flow[0] * WATER_PUSH;
            item.vel[1] += flow[1] * WATER_PUSH;
            item.vel[2] += flow[2] * WATER_PUSH;
            if flow != [0.0; 3] {
                item.on_ground = false;
            }
        }
        if item.on_ground && item.vel[0].abs() < 1e-3 && item.vel[2].abs() < 1e-3 {
            return;
        }
        if in_water {
            item.vel[0] *= 0.99;
            item.vel[2] *= 0.99;
            if item.vel[1] < 0.06 {
                item.vel[1] += 5.0e-4;
            }
        } else if !item.on_ground {
            item.vel[1] -= GRAVITY;
        }
        // Closed in by a block: out through its top.
        if self.point_in_block([item.pos[0], item.pos[1] + HALF, item.pos[2]]) {
            item.pos[1] = item.pos[1].floor() + 1.0;
            item.vel[1] = 0.0;
            item.on_ground = true;
            return;
        }
        for axis in [0, 2] {
            let moved = self.clip_move(item.pos, HALF, SIZE, axis, item.vel[axis]);
            item.pos[axis] += moved;
            if moved != item.vel[axis] {
                item.vel[axis] = 0.0;
            }
        }
        let moved = self.clip_move(item.pos, HALF, SIZE, 1, item.vel[1]);
        item.pos[1] += moved;
        if moved != item.vel[1] {
            if item.vel[1] < 0.0 {
                if !item.on_ground {
                    self.item_lands(item);
                }
                item.on_ground = true;
            }
            item.vel[1] = 0.0;
        }
        let friction = if item.on_ground { 0.6 * 0.98 } else { 0.98 };
        item.vel[0] *= friction;
        item.vel[1] *= 0.98;
        item.vel[2] *= friction;
    }

    /// Sculk sensors hear an item come down, unless it or what it falls on is wool.
    fn item_lands(&mut self, item: &ItemEntity) {
        let cell = super::block_index::cell_of;
        let below = cell([item.pos[0], item.pos[1] - 0.2, item.pos[2]]);
        let floor = [cell(item.pos), below]
            .into_iter()
            .filter_map(|p| self.loaded_block(p))
            .find(|&s| !is_air(s))
            .unwrap_or(block::AIR);
        let cause = Cause::thing_of(item.thrower.map(Who::Player))
            .with_item(item.stack.item)
            .with_block(floor);
        self.game_event(Event::HitGround, item.pos, cause);
    }

    /// A mob takes one item off the dropped stack `id`, with the pickup animation.
    pub(super) fn take_one_item(&mut self, id: i32, collector: i32) {
        let Some(mut item) = self.items.remove(&id) else {
            return;
        };
        self.broadcast(
            Writer::packet(clientbound::TAKE_ITEM_ENTITY)
                .varint(id)
                .varint(collector)
                .varint(1),
            None,
        );
        item.stack.count -= 1;
        if item.stack.count <= 0 {
            self.broadcast(remove_entity(id), None);
            return;
        }
        let [_, update] = spawn_packets(id, &item);
        self.broadcast(update, None);
        self.items.insert(id, item);
    }

    /// Gives the item to a player touching it. Returns whether it was used up.
    fn pick_up(&mut self, id: i32, item: &mut ItemEntity) -> bool {
        // A player's pickup box is their hitbox (0.6 x 1.8) grown by 1 x 0.5 x 1.
        let collector = self.players.iter_mut().find(|(_, p)| {
            let d = [0, 1, 2].map(|i| item.pos[i] - p.pos[i]);
            p.takes_part() && d[0].abs() <= 1.3 && d[2].abs() <= 1.3 && (-0.5..=2.3).contains(&d[1])
        });
        let Some((&player_id, p)) = collector else {
            return false;
        };
        let (changed, left) = p.inventory.add(item.stack);
        let picked = item.stack.count - left;
        if picked == 0 {
            return false;
        }
        p.stats.add(
            levitas_registry::stat_type::PICKED_UP,
            item.stack.item,
            picked,
        );
        let updates: Vec<Writer> = changed
            .into_iter()
            .map(|slot| p.inventory.set_slot_packet(slot))
            .collect();
        // The pickup animation first, then the inventory change, as vanilla orders them.
        self.broadcast(
            Writer::packet(clientbound::TAKE_ITEM_ENTITY)
                .varint(id)
                .varint(player_id)
                .varint(picked),
            None,
        );
        for update in updates {
            self.send(player_id, update);
        }
        if let Some(by) = item.brought_by {
            self.player_takes(player_id, item.stack, by);
        }
        if left == 0 {
            self.broadcast(remove_entity(id), None);
            return true;
        }
        item.stack.count = left;
        self.broadcast(item_data(id, item.stack), None);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flowing_water_carries_items_downstream() {
        let dir = std::env::temp_dir().join(format!(
            "levitas-itemflow-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        let (mut w, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        for cx in -1..=1 {
            for cz in -1..=1 {
                w.chunk(cx, cz);
            }
        }
        // A source at x = 0 running east: levels 1 and 2 at x = 1 and 2.
        w.set_block(BlockPos::new(0, -60, 0), block::WATER);
        w.set_block(
            BlockPos::new(1, -60, 0),
            crate::blocks::with(block::WATER, "level", "1"),
        );
        w.set_block(
            BlockPos::new(2, -60, 0),
            crate::blocks::with(block::WATER, "level", "2"),
        );
        let flow = w.flow_vector(BlockPos::new(1, -60, 0), Fluid::Water);
        assert!(flow[0] > 0.9, "east: {flow:?}");
        assert_eq!(
            w.flow_vector(BlockPos::new(5, -60, 5), Fluid::Water),
            [0.0; 3]
        );
        let stone = ItemInfo::id_of("minecraft:stone").unwrap();
        w.spawn_item_moving(Stack::new(stone, 1), [1.2, -59.9, 0.5], [0.0; 3]);
        for _ in 0..20 {
            w.tick_items();
        }
        let item = w.items.values().next().unwrap();
        assert!(item.pos[0] > 1.5, "pushed east: {:?}", item.pos);
    }

    #[test]
    fn dropped_items_are_saved_with_their_chunk() {
        let dir = std::env::temp_dir().join(format!(
            "levitas-items-{}-{}",
            std::process::id(),
            next_entity_id()
        ));
        let new_world = || {
            World::new(
                dir.clone(),
                NewWorld {
                    kind: WorldKind::Flat,
                    seed: Some(0),
                },
            )
            .0
        };
        let diamond = ItemInfo::id_of("minecraft:diamond").unwrap();
        let mut world = new_world();
        world.chunk(0, 0);
        world.drop_at_block(BlockPos::new(3, -60, 3), Stack::new(diamond, 5));
        world.save_mobs();

        // Loading the chunk brings its entities back.
        let mut world = new_world();
        world.chunk(0, 0);
        let items: Vec<&ItemEntity> = world.items.values().collect();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].stack, Stack::new(diamond, 5));
        assert!((items[0].pos[0] - 3.5).abs() < 0.5);
    }

    #[test]
    fn items_are_shown_only_to_players_with_their_chunk() {
        let dir = std::env::temp_dir().join(format!("levitas-itemtrack-{}", std::process::id()));
        let (mut w, _) = World::new(
            dir,
            NewWorld {
                kind: WorldKind::Flat,
                seed: Some(0),
            },
        );
        w.chunk(0, 0);
        let (out, _frames) = tokio::sync::mpsc::channel(100_000);
        let profile = crate::connection::Profile {
            name: "Far".to_owned(),
            uuid: 3,
            properties: Vec::new(),
        };
        let pid = next_entity_id();
        w.players
            .insert(pid, Player::new(profile, out, [500.0, -60.0, 500.0]));
        let diamond = ItemInfo::id_of("minecraft:diamond").unwrap();
        w.drop_at_block(BlockPos::new(3, -60, 3), Stack::new(diamond, 1));
        let id = *w.items.keys().next().unwrap();
        assert!(
            w.items[&id].viewers.is_empty(),
            "the far player does not see it"
        );
        // Once the player has the chunk, the item comes into view.
        w.players.get_mut(&pid).unwrap().loaded.insert((0, 0));
        for _ in 0..3 {
            w.tick += 1;
            w.track_ground_entities();
        }
        assert!(w.items[&id].viewers.contains(&pid));
        w.players.get_mut(&pid).unwrap().loaded.clear();
        for _ in 0..3 {
            w.tick += 1;
            w.track_ground_entities();
        }
        assert!(w.items[&id].viewers.is_empty());
    }
}
