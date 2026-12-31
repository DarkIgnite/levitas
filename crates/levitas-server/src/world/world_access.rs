//! What commands, predicates and data paths ask of a world that nothing else needs: the
//! data of any block, who rides and leads whom, seats, damage of any type, and what a
//! place is like.

use levitas_nbt::{Compound, Tag};

use super::command_players::ItemTest;
use super::containers::View;
use super::survival::Damage;
use super::*;

/// How far under smoke a campfire may be.
const SMOKE: i32 = 5;

impl mobs::Mob {
    /// Whoever hurt it last and that it has not forgotten.
    pub(super) fn last_attacker(&self) -> Option<i32> {
        self.grudge.or(self.hunting)
    }

    /// Whom it is after.
    pub(super) fn prey(&self) -> Option<i32> {
        self.hunting.or(self.grudge)
    }

    pub(super) fn owner_uuid(&self) -> Option<u128> {
        self.owner
    }
}

/// The slot of a window's own grid that shows what it would make.
fn result_slot(view: View) -> Option<usize> {
    match view {
        View::Anvil(_) | View::Grindstone(_) | View::Cartography(_) | View::Merchant(_) => Some(2),
        View::Stonecutter(_) => Some(1),
        View::Smithing(_) | View::Loom(_) => Some(3),
        _ => None,
    }
}

impl World {
    /// A block entity as it would be saved; `None` if the block has none.
    pub(super) fn block_nbt(&self, pos: BlockPos) -> Option<Compound> {
        if let Some(e) = self.block_entities.get(&pos) {
            return Some(e.to_nbt(pos));
        }
        if let Some(nbt) = self.kept_block_entity(pos) {
            return Some(nbt.clone());
        }
        // One that nobody has opened yet is not there, but would be empty.
        let state = self.loaded_block(pos)?;
        BlockEntity::for_block(state).map(|e| e.to_nbt(pos))
    }

    /// Changes a block entity to what the data says. `false` if the block has none.
    pub(super) fn set_block_nbt(&mut self, pos: BlockPos, nbt: &Compound) -> bool {
        let Some(old) = self.block_nbt(pos) else {
            return false;
        };
        let mut nbt = nbt.clone();
        // It stays what and where it is.
        for key in ["id", "x", "y", "z"] {
            if let Some(v) = old.get(key) {
                nbt.insert(key, v.clone());
            }
        }
        let kept = self.kept.get_mut(&pos.chunk());
        if let Some(k) = kept.and_then(|k| k.block_entities.iter_mut().find(|k| k.0 == pos)) {
            k.2 = nbt;
        } else {
            let Some((_, mut new)) = BlockEntity::from_nbt(&nbt) else {
                return false;
            };
            if let Some(old) = self.block_entities.get_mut(&pos) {
                *new.viewers_mut() = std::mem::take(old.viewers_mut());
            }
            self.block_entities.insert(pos, new);
        }
        self.dirty.insert(pos.chunk());
        self.show_block_entity(pos);
        self.fill_sign(pos);
        true
    }

    /// Shows clients a block entity anew, and what is in it to whoever looks into it.
    pub(super) fn show_block_entity(&mut self, pos: BlockPos) {
        self.dirty.insert(pos.chunk());
        let Some(e) = self.block_entities.get_mut(&pos) else {
            return;
        };
        let viewers: Vec<i32> = e.viewers_mut().iter().copied().collect();
        let data = e.network_data().map(|d| (e.type_id(), d));
        if let Some((kind, data)) = data {
            let packet = Writer::packet(clientbound::BLOCK_ENTITY_DATA)
                .position(pos)
                .varint(kind)
                .bytes(&levitas_nbt::to_network(&Tag::Compound(data)));
            self.broadcast(packet, None);
        }
        for id in viewers {
            let open = self.players.get(&id).and_then(|p| p.open.as_ref());
            if let Some((window, view)) = open.map(|o| (o.window, o.view)) {
                self.resync_window(id, window, view);
            }
        }
    }

    pub(super) fn storage_nbt(&self, id: &str) -> Compound {
        self.board
            .lock()
            .storage
            .get(id)
            .cloned()
            .unwrap_or_default()
    }

    /// What an entity rides.
    pub(super) fn vehicle_of(&self, id: i32) -> Option<i32> {
        match self.players.get(&id) {
            Some(p) => p.riding,
            None => self.mobs.get(&id)?.vehicle,
        }
    }

    /// Who rides an entity, whoever steers it first.
    pub(super) fn passengers_of(&self, id: i32) -> Vec<i32> {
        let mut out: Vec<i32> = Vec::new();
        if let Some(b) = self.boats.get(&id) {
            out.extend(b.rider.iter().chain(&b.second).chain(&b.mobs));
        } else if let Some(c) = self.carts.get(&id) {
            out.extend(c.rider.iter().chain(&c.mob));
        } else {
            out.extend(self.mobs.get(&id).and_then(|m| m.horse.as_ref()?.rider));
            let mut more: Vec<i32> = self
                .players
                .iter()
                .filter(|(_, p)| p.riding == Some(id))
                .map(|(&p, _)| p)
                .chain(
                    self.mobs
                        .iter()
                        .filter(|(_, m)| m.vehicle == Some(id))
                        .map(|(&m, _)| m),
                )
                .filter(|p| !out.contains(p))
                .collect();
            more.sort_unstable();
            out.extend(more);
        }
        out
    }

    /// Who fired, threw or owns something.
    pub(super) fn origin_of(&self, id: i32) -> Option<i32> {
        if let Some(a) = self.arrows.get(&id) {
            return Some(a.shooter);
        }
        if let Some(f) = self.fireballs.get(&id) {
            return Some(f.shooter);
        }
        if let Some(b) = self.bobbers.get(&id) {
            return Some(b.owner);
        }
        let owner = self.thrown.get(&id)?.owner()?;
        let mut found = None;
        self.each_entity(false, &mut |s| {
            if s.uuid == owner {
                found = Some(s.id);
            }
        });
        found
    }

    /// Turns an entity to look somewhere.
    pub(super) fn turn(&mut self, id: i32, (yaw, pitch): (f32, f32)) {
        if let Some(p) = self.players.get_mut(&id) {
            (p.yaw, p.pitch) = (yaw, pitch);
            p.moved = true;
            // What is relative stays as it is: only the look changes.
            self.send(
                id,
                Writer::packet(clientbound::PLAYER_ROTATION)
                    .f32(yaw)
                    .bool(false)
                    .f32(pitch)
                    .bool(false),
            );
            return;
        }
        if let Some(m) = self.mobs.get_mut(&id) {
            (m.yaw, m.head_yaw) = (yaw, yaw);
        } else if let Some(b) = self.boats.get_mut(&id) {
            b.turn_to(yaw);
        } else if let Some(c) = self.carts.get_mut(&id) {
            c.yaw = yaw;
        } else if let Some(s) = self.armor_stands.get_mut(&id) {
            s.yaw = yaw;
        } else if let Some(s) = self.stills.get_mut(&id) {
            s.turn(yaw, pitch);
            return;
        } else {
            return;
        }
        let angle = |v: f32| (v * 256.0 / 360.0).floor() as i32 as u8;
        self.broadcast(
            Writer::packet(clientbound::MOVE_ENTITY_ROT)
                .varint(id)
                .u8(angle(yaw))
                .u8(angle(pitch))
                .bool(true),
            None,
        );
        self.broadcast(
            Writer::packet(clientbound::ROTATE_HEAD)
                .varint(id)
                .u8(angle(yaw)),
            None,
        );
    }

    /// Seats an entity on another, wherever they are. `false` if it has no room, or does
    /// not carry such a rider.
    pub(super) fn seat(&mut self, id: i32, on: i32) -> bool {
        // Nobody rides whoever rides them.
        let mut under = Some(on);
        for _ in 0..16 {
            if under == Some(id) {
                return false;
            }
            under = under.and_then(|u| self.vehicle_of(u));
        }
        if self.players.contains_key(&id) {
            let full = match (self.boats.get(&on), self.carts.get(&on)) {
                (Some(b), _) => b.taken() >= b.seats(),
                (_, Some(c)) => c.rider.is_some() || c.mob.is_some(),
                _ => false,
            };
            if full || self.players[&id].is_spectator() {
                return false;
            }
            self.sit_again(id, on);
            return self.players.get(&id).and_then(|p| p.riding) == Some(on);
        }
        if !self.mobs.contains_key(&id) {
            return false;
        }
        let packet = if let Some(b) = self.boats.get_mut(&on) {
            if b.taken() >= b.seats() {
                return false;
            }
            b.mobs.push(id);
            boats::passengers(on, b)
        } else if let Some(c) = self.carts.get_mut(&on) {
            if c.rider.is_some() || c.mob.is_some() {
                return false;
            }
            c.mob = Some(id);
            minecarts::passengers(on, c.mob)
        } else {
            if !self.mobs.contains_key(&on) || self.ridden_by_player(on) {
                return false;
            }
            jockeys::link(self, id, on);
            return self.mobs[&id].vehicle == Some(on);
        };
        self.mobs.get_mut(&id).expect("checked above").vehicle = Some(on);
        self.broadcast(packet, None);
        true
    }

    /// Hurts an entity with any type of damage. Returns whether it took any.
    pub(super) fn damage_by_command(
        &mut self,
        id: i32,
        amount: f32,
        kind: &str,
        cause: Option<i32>,
        at: Option<[f64; 3]>,
    ) -> bool {
        let known = SyncedRegistry::get("minecraft:damage_type").map_or(&[][..], |r| r.entries);
        let Some(&kind) = known.iter().find(|k| **k == kind) else {
            return false;
        };
        let away = |from: Option<[f64; 3]>, to: [f64; 3]| {
            let d = from.map_or([0.0; 2], |f| [to[0] - f[0], to[2] - f[2]]);
            let far = d[0].hypot(d[1]).max(1e-6);
            d.map(|v| v / far)
        };
        if let Some(p) = self.players.get(&id) {
            let before = p.health + p.absorption;
            let hit = self.damage_from(id, amount, Damage::Other(kind), cause);
            return hit && (amount == 0.0 || self.players[&id].health < before);
        }
        if let Some(m) = self.mobs.get(&id) {
            let by = cause.filter(|c| self.players.contains_key(c));
            let away = away(at, m.pos);
            return self.hit_mob(id, amount, by, away, kind);
        }
        if self
            .fight
            .as_ref()
            .and_then(|f| f.dragon.as_ref())
            .is_some_and(|d| d.id == id)
        {
            if let Some(d) = self.fight.as_mut().and_then(|f| f.dragon.as_mut()) {
                if amount >= d.health {
                    self.kill_by_command(id);
                } else {
                    d.health -= amount;
                }
            }
            return true;
        }
        // Things break at any harm.
        let breaks = self.items.contains_key(&id)
            || self.boats.contains_key(&id)
            || self.carts.contains_key(&id)
            || self.armor_stands.contains_key(&id)
            || self.hanging.contains_key(&id)
            || self.crystals.contains_key(&id);
        if breaks && amount > 0.0 {
            self.kill_by_command(id);
        }
        breaks
    }

    /// Takes the items out of a player's inventory that pass a test: at most `limit`, and
    /// with a limit of 0 they are only counted. Returns how many there were.
    pub(super) fn take_items(
        &mut self,
        id: i32,
        test: Option<&ItemTest>,
        limit: Option<i32>,
    ) -> i64 {
        let Some(p) = self.players.get_mut(&id) else {
            return 0;
        };
        let most = limit.map_or(i64::MAX, i64::from);
        let mut taken = 0i64;
        // What a grid would make is not there yet.
        let result = p.open.as_ref().and_then(|o| result_slot(o.view));
        let open = p.open.as_mut().map(|o| &mut o.grid[..]).unwrap_or_default();
        let open = open.iter_mut().enumerate();
        let open = open.filter(|(i, _)| Some(*i) != result).map(|(_, s)| s);
        let all = p.inventory.slots[1..]
            .iter_mut()
            .chain(std::iter::once(&mut p.inventory.carried))
            .chain(open);
        for s in all {
            if s.is_empty() || !test.is_none_or(|t| t.fits(s)) {
                continue;
            }
            let n = match most {
                0 => i64::from(s.count),
                most => i64::from(s.count).min(most - taken),
            };
            taken += n;
            if most != 0 {
                s.count -= n as i32;
                if s.count <= 0 {
                    *s = Stack::EMPTY;
                }
                if taken == most {
                    break;
                }
            }
        }
        if taken > 0 && most != 0 {
            p.inventory.slots[0] = self.recipes.craft(&p.inventory.slots[1..5], 2);
            if let Some(o) = &mut p.open {
                if matches!(o.view, View::Crafting) {
                    o.result = self.recipes.craft(&o.grid, 3);
                }
                // The others show theirs again with the next item put in.
                if let Some(i) = result {
                    o.grid[i] = Stack::EMPTY;
                }
            }
            let content = p.inventory.content_packet();
            let open = p.open.as_ref().map(|o| (o.window, o.view));
            self.send(id, content);
            if let Some((window, view)) = open {
                self.resync_window(id, window, view);
            }
        }
        taken
    }

    /// Whether nothing is between a place and the sky.
    pub(super) fn sees_sky(&self, at: BlockPos) -> bool {
        self.dimension.has_sky() && self.light_at(at).is_some_and(|(sky, _)| sky == 15)
    }

    /// Whether a lit campfire smokes under a place.
    pub(super) fn is_smoked(&self, at: BlockPos) -> bool {
        (1..=SMOKE).any(|down| {
            let state = self.loaded_block(BlockPos::new(at.x, at.y - down, at.z));
            state.is_some_and(|s| {
                blocks_name(s).ends_with("campfire")
                    && crate::blocks::prop(s, "lit") == Some("true")
            })
        })
    }

    /// Whether a place is in a piece of a structure, by what vanilla or the generator
    /// saved with the chunks.
    pub(super) fn is_in_structure(&self, at: BlockPos, wanted: &str) -> bool {
        let (x, z) = at.chunk();
        let known = |chunk: (i32, i32)| self.kept.get(&chunk)?.structures()?.as_compound();
        let Some(here) = known((x, z)) else {
            return false;
        };
        let names: Vec<String> = match super::command_world::structures_of(wanted) {
            Some(all) => all,
            None => return false,
        };
        let starts = |c: &Compound| c.compound("References").cloned().unwrap_or_default();
        let inside = |start: &Compound| {
            start.list("Children").unwrap_or_default().iter().any(|p| {
                let bb = p.as_compound().and_then(|p| p.int_array("BB"));
                matches!(bb, Some(&[a, b, c, d, e, f])
                    if (a..=d).contains(&at.x) && (b..=e).contains(&at.y) && (c..=f).contains(&at.z))
            })
        };
        starts(here).iter().any(|(name, chunks)| {
            let name = super::selectors::full_name(&name.to_lowercase());
            let Tag::LongArray(chunks) = chunks else {
                return false;
            };
            names.contains(&name)
                && chunks.iter().any(|&packed| {
                    let from = (packed as i32, (packed >> 32) as i32);
                    known(from)
                        .and_then(|s| s.compound("starts"))
                        .is_some_and(|s| {
                            s.iter().any(|(n, start)| {
                                super::selectors::full_name(&n.to_lowercase()) == name
                                    && start.as_compound().is_some_and(inside)
                            })
                        })
                })
        })
    }

    /// The world spawn changed: compasses point there, and the dead come back there.
    pub(super) fn tell_world_spawn(&mut self, pos: BlockPos, look: (f32, f32)) {
        self.spawn_look = look;
        self.broadcast(spawn_packet(pos, look), None);
    }

    /// Puts an entity into the world from its data, as one that was saved in `chunk`.
    pub(super) fn load_entity(&mut self, entity: &Compound, chunk: (i32, i32)) {
        if entity.str("id") == Some("minecraft:item") {
            if let Some(item) = items::ItemEntity::from_nbt(entity) {
                self.mob_chunks.insert(item.chunk());
                // Shown by `track_ground_entities` to whoever has the chunk.
                let id = next_entity_id();
                self.crossing.read_rest(id, entity);
                self.items.insert(id, item);
            }
            return;
        }
        if let Some(s) = armor_stands::ArmorStand::from_nbt(entity, &mut self.rng) {
            self.mob_chunks.insert(s.chunk());
            let id = next_entity_id();
            for packet in armor_stands::spawn_packets(id, &s) {
                self.broadcast(packet, None);
            }
            self.crossing.read_rest(id, entity);
            self.armor_stands.insert(id, s);
            return;
        }
        if let Some(h) = hanging::Hanging::from_nbt(entity, &mut self.rng) {
            self.mob_chunks.insert(h.chunk());
            let id = next_entity_id();
            for packet in hanging::spawn_packets(id, &h) {
                self.broadcast(packet, None);
            }
            self.crossing.read_rest(id, entity);
            self.hanging.insert(id, h);
            return;
        }
        if self.load_extra(entity)
            || self.load_cart(entity, chunk)
            || self.load_boat(entity, chunk)
            || self.load_mob(entity, chunk).is_some()
        {
            return;
        }
        // An entity Levitas does not handle yet: it goes back on disk unchanged.
        let known_mob = entity
            .str("id")
            .and_then(mobs::MobKind::from_name)
            .is_some();
        if !known_mob {
            let kept = self.kept_entities.entry(chunk).or_default();
            kept.push(entity.clone());
        }
    }
}

/// Where a client's compass points and which way one looks there.
pub(super) fn spawn_packet(pos: BlockPos, (yaw, pitch): (f32, f32)) -> Writer {
    Writer::packet(clientbound::SET_DEFAULT_SPAWN_POSITION)
        .string(Dimension::Overworld.name())
        .position(pos)
        .f32(yaw)
        .f32(pitch)
}

fn blocks_name(state: u16) -> &'static str {
    BlockInfo::of(state).name
}
