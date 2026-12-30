//! End crystals, following the Minecraft Wiki ("End Crystal").
//!
//! They stand on the obsidian pillars of the End, where they heal the ender dragon
//! (`dragon.rs`), and players place them on obsidian or bedrock with two free blocks
//! above and nothing in the way. Any hit blows one up with a power of 6; only the blast
//! of another explosion makes it vanish without one of its own. In the End a crystal
//! keeps a fire burning where it stands. They are saved with their chunk like any other
//! entity.

use levitas_nbt::Compound;
use levitas_registry::entity_type;

use super::saved_entities::{doubles, triple_of, uuid_ints, uuid_of};
use super::*;
use crate::blocks::{offset, Dir};

const POWER: f32 = 6.0;
/// How far players may hit it from, with room for lag, as with mobs.
const REACH: f64 = 6.0;
/// Half its width, and its height.
const HALF: f64 = 1.0;
const HEIGHT: f64 = 2.0;
/// Entity data: where its beam goes, and whether it shows its bedrock base.
const DATA_BEAM: u8 = 8;
const DATA_SHOW_BOTTOM: u8 = 9;
const SERIALIZER_BOOLEAN: i32 = 8;
const SERIALIZER_OPTIONAL_POS: i32 = 11;

#[derive(Debug, Clone)]
pub(super) struct Crystal {
    pub(super) pos: [f64; 3],
    pub(super) uuid: u128,
    pub(super) beam: Option<BlockPos>,
    pub(super) show_bottom: bool,
    /// The crystals of the pillars cannot be hurt while the dragon is being summoned.
    pub(super) invulnerable: bool,
    /// Whatever else it was saved with.
    saved: Compound,
}

impl Crystal {
    pub(super) fn chunk(&self) -> (i32, i32) {
        super::block_index::cell_of(self.pos).chunk()
    }

    fn contains(&self, at: [f64; 3]) -> bool {
        (at[0] - self.pos[0]).abs() <= HALF
            && (at[2] - self.pos[2]).abs() <= HALF
            && (0.0..=HEIGHT).contains(&(at[1] - self.pos[1]))
    }

    pub(super) fn to_nbt(&self) -> Compound {
        let mut nbt = self.saved.clone();
        nbt.insert("id", "minecraft:end_crystal");
        nbt.insert("Pos", doubles(self.pos));
        nbt.insert("UUID", uuid_ints(self.uuid));
        nbt.insert("ShowBottom", self.show_bottom);
        nbt.insert("Invulnerable", self.invulnerable);
        match self.beam {
            Some(b) => nbt.insert("beam_target", vec![b.x, b.y, b.z]),
            None => {
                nbt.remove("beam_target");
            }
        }
        nbt
    }

    pub(super) fn from_nbt(nbt: &Compound, rng: &mut Rng) -> Option<Crystal> {
        if nbt.str("id") != Some("minecraft:end_crystal") {
            return None;
        }
        let beam = nbt
            .int_array("beam_target")
            .and_then(|b| match b {
                &[x, y, z] => Some(BlockPos::new(x, y, z)),
                _ => None,
            })
            // As versions before 1.20.5 wrote it.
            .or_else(|| {
                let c = nbt.compound("BeamTarget")?;
                Some(BlockPos::new(
                    c.int("X")? as i32,
                    c.int("Y")? as i32,
                    c.int("Z")? as i32,
                ))
            });
        let mut saved = nbt.clone();
        saved.remove("BeamTarget");
        Some(Crystal {
            pos: triple_of(nbt, "Pos")?,
            uuid: nbt
                .int_array("UUID")
                .and_then(uuid_of)
                .unwrap_or_else(|| random_uuid(rng)),
            beam,
            show_bottom: nbt.int("ShowBottom").unwrap_or(1) != 0,
            invulnerable: nbt.int("Invulnerable").unwrap_or(0) != 0,
            saved,
        })
    }
}

pub(super) fn random_uuid(rng: &mut Rng) -> u128 {
    // Version 4, variant 1, as random UUIDs are.
    let bits = (u128::from(rng.next_u64()) << 64) | u128::from(rng.next_u64());
    bits & !(0xF << 76) & !(0x3 << 62) | (0x4 << 76) | (0x2 << 62)
}

fn beam_data(id: i32, beam: Option<BlockPos>) -> Writer {
    let packet = Writer::packet(clientbound::SET_ENTITY_DATA)
        .varint(id)
        .u8(DATA_BEAM)
        .varint(SERIALIZER_OPTIONAL_POS)
        .bool(beam.is_some());
    match beam {
        Some(at) => packet.position(at),
        None => packet,
    }
    .u8(0xFF)
}

fn spawn_packets(id: i32, c: &Crystal) -> Vec<Writer> {
    let mut packets = vec![
        Writer::packet(clientbound::ADD_ENTITY)
            .varint(id)
            .uuid(c.uuid)
            .varint(entity_type::END_CRYSTAL)
            .f64(c.pos[0])
            .f64(c.pos[1])
            .f64(c.pos[2])
            .lp_vec3([0.0; 3])
            .u8(0)
            .u8(0)
            .u8(0)
            .varint(0),
        Writer::packet(clientbound::SET_ENTITY_DATA)
            .varint(id)
            .u8(DATA_SHOW_BOTTOM)
            .varint(SERIALIZER_BOOLEAN)
            .bool(c.show_bottom)
            .u8(0xFF),
    ];
    if c.beam.is_some() {
        packets.push(beam_data(id, c.beam));
    }
    packets
}

impl World {
    /// Every crystal, for a player who just arrived.
    pub(super) fn crystal_packets(&self) -> Vec<Writer> {
        self.crystals
            .iter()
            .flat_map(|(&id, c)| spawn_packets(id, c))
            .collect()
    }

    /// Puts a crystal at `pos` and returns its entity ID.
    pub(super) fn spawn_crystal(&mut self, pos: [f64; 3], show_bottom: bool) -> i32 {
        let crystal = Crystal {
            pos,
            uuid: random_uuid(&mut self.rng),
            beam: None,
            show_bottom,
            invulnerable: false,
            saved: Compound::new(),
        };
        self.add_crystal(crystal)
    }

    fn add_crystal(&mut self, crystal: Crystal) -> i32 {
        let id = next_entity_id();
        for packet in spawn_packets(id, &crystal) {
            self.broadcast(packet, None);
        }
        self.mob_chunks.insert(crystal.chunk());
        self.crystals.insert(id, crystal);
        id
    }

    /// Points a crystal's beam at a block, or puts it out.
    pub(super) fn aim_crystal(&mut self, id: i32, beam: Option<BlockPos>) {
        let Some(c) = self.crystals.get_mut(&id) else {
            return;
        };
        if c.beam != beam {
            c.beam = beam;
            self.broadcast(beam_data(id, beam), None);
        }
    }

    /// An end crystal used on obsidian or bedrock stands on it. Returns whether the held
    /// item was one.
    pub(super) fn place_crystal(&mut self, id: i32, slot: usize, clicked: BlockPos) -> bool {
        let Some(p) = self.players.get(&id) else {
            return false;
        };
        let stack = p.inventory.slots[slot];
        if stack
            .info()
            .is_none_or(|i| i.name != "minecraft:end_crystal")
        {
            return false;
        }
        let survival = p.survival();
        if !matches!(self.block(clicked), block::OBSIDIAN | block::BEDROCK) {
            return true;
        }
        let foot = offset(clicked, Dir::Up);
        let free = |w: &World, q: BlockPos| {
            w.loaded_block(q)
                .is_some_and(crate::blocks::place::replaceable)
        };
        if !free(self, foot) || !free(self, offset(foot, Dir::Up)) || self.anything_in(foot) {
            return true;
        }
        let at = [
            f64::from(foot.x) + 0.5,
            f64::from(foot.y),
            f64::from(foot.z) + 0.5,
        ];
        self.spawn_crystal(at, false);
        super::vibrations::entity_placed(self, Some(id), at);
        if survival {
            let p = self.players.get_mut(&id).expect("checked above");
            p.inventory.take(slot, 1);
            let update = p.inventory.set_slot_packet(slot);
            self.send(id, update);
        }
        self.crystal_placed(at);
        true
    }

    /// Whether any entity reaches into the space a crystal takes at `foot`: that block
    /// and the one above it.
    fn anything_in(&self, foot: BlockPos) -> bool {
        let min = [f64::from(foot.x), f64::from(foot.y), f64::from(foot.z)];
        let touches = |pos: [f64; 3], width: f64, height: f64| {
            let half = width / 2.0;
            pos[0] + half > min[0]
                && pos[0] - half < min[0] + 1.0
                && pos[2] + half > min[2]
                && pos[2] - half < min[2] + 1.0
                && pos[1] + height > min[1]
                && pos[1] < min[1] + 2.0
        };
        self.crystals
            .values()
            .any(|c| touches(c.pos, HALF * 2.0, HEIGHT))
            || self
                .players
                .values()
                .any(|p| p.alive && p.mode != SPECTATOR && touches(p.pos, 0.6, 1.8))
            || self.mobs.values().any(|m| {
                let (w, h) = m.size();
                m.alive() && touches(m.pos, w, h)
            })
            || self.items.values().any(|i| touches(i.pos(), 0.25, 0.25))
            || self.arrows.values().any(|a| touches(a.pos, 0.5, 0.5))
            || self
                .armor_stands
                .values()
                .any(|s| touches(s.pos, 0.5, 1.975))
            || self.boats.values().any(|b| touches(b.pos, 1.375, 0.5625))
            || self.carts.values().any(|c| touches(c.pos, 0.98, 0.7))
    }

    /// A player hit `target`. Returns whether it is a crystal.
    pub(super) fn hit_crystal(&mut self, player: i32, target: i32) -> bool {
        let Some(crystal) = self.crystals.get(&target) else {
            return false;
        };
        let near = self.players.get(&player).is_some_and(|p| {
            let (eye, _, _) = p.eye_ray();
            // To the nearest point of its box.
            let off = |i: usize, low: f64, high: f64| {
                let at = eye[i] - crystal.pos[i];
                (low - at).max(at - high).max(0.0)
            };
            let d = [
                off(0, -HALF, HALF),
                off(1, 0.0, HEIGHT),
                off(2, -HALF, HALF),
            ];
            p.alive && d.iter().map(|v| v * v).sum::<f64>().sqrt() <= REACH
        });
        if near {
            self.blow_up_crystal(target, Some(player));
        }
        true
    }

    /// Something flying, let go by `shooter`, is at `at`: a crystal there blows up.
    /// Returns whether there was one.
    pub(super) fn shoot_crystal(&mut self, at: [f64; 3], shooter: i32) -> bool {
        if self.crystals.is_empty() {
            return false;
        }
        let Some((&id, _)) = self.crystals.iter().find(|(_, c)| c.contains(at)) else {
            return false;
        };
        let by = self.players.contains_key(&shooter).then_some(shooter);
        self.blow_up_crystal(id, by);
        true
    }

    /// A crystal took damage: it is gone, and everything around it with it.
    pub(super) fn blow_up_crystal(&mut self, id: i32, by: Option<i32>) {
        if self.crystals.get(&id).is_none_or(|c| c.invulnerable) {
            return;
        }
        let Some(crystal) = self.take_crystal(id) else {
            return;
        };
        self.explode(crystal.pos, POWER, "End Crystal");
        self.crystal_destroyed(id, &crystal, by);
    }

    /// Takes a crystal out of the world without an explosion.
    pub(super) fn take_crystal(&mut self, id: i32) -> Option<Crystal> {
        let crystal = self.crystals.remove(&id)?;
        self.mob_chunks.insert(crystal.chunk());
        self.broadcast(items::remove_entity(id), None);
        Some(crystal)
    }

    /// Crystals within `reach` of an explosion vanish, without exploding themselves.
    pub(super) fn crystals_in_blast(&mut self, centre: [f64; 3], reach: f64) {
        if self.crystals.is_empty() {
            return;
        }
        let caught: Vec<i32> = self
            .crystals
            .iter()
            .filter(|(_, c)| {
                let d: f64 = (0..3).map(|i| (c.pos[i] - centre[i]).powi(2)).sum();
                !c.invulnerable && d.sqrt() <= reach
            })
            .map(|(&id, _)| id)
            .collect();
        for id in caught {
            if let Some(crystal) = self.take_crystal(id) {
                self.crystal_destroyed(id, &crystal, None);
            }
        }
    }

    /// In the End, crystals light the block they stand in again and again.
    pub(super) fn tick_crystals(&mut self) {
        if self.crystals.is_empty() || self.dimension != Dimension::End {
            return;
        }
        // The wiki has the fire replace any block; Levitas only fills air, so that no
        // block a piston pushed a crystal into is lost.
        let dark: Vec<BlockPos> = self
            .crystals
            .values()
            .map(|c| super::block_index::cell_of(c.pos))
            .filter(|&at| self.loaded_block(at).is_some_and(is_air))
            .collect();
        for at in dark {
            if let Some(fire) = crate::blocks::fire::fire_for(at, &mut |q| self.block(q)) {
                self.light_fire(at, fire);
            }
        }
    }

    pub(super) fn saved_crystals(&self, chunk: (i32, i32)) -> Vec<Compound> {
        self.crystals
            .values()
            .filter(|c| c.chunk() == chunk)
            .map(Crystal::to_nbt)
            .collect()
    }

    /// Takes the crystals of an unloading chunk out of memory. Returns whether there
    /// were any.
    pub(super) fn unload_crystals(&mut self, chunk: (i32, i32)) -> bool {
        let ids: Vec<i32> = self
            .crystals
            .iter()
            .filter(|(_, c)| c.chunk() == chunk)
            .map(|(&id, _)| id)
            .collect();
        for &id in &ids {
            self.crystals.remove(&id);
            self.broadcast(items::remove_entity(id), None);
        }
        !ids.is_empty()
    }

    pub(super) fn load_crystal(&mut self, nbt: &Compound) -> bool {
        let Some(crystal) = Crystal::from_nbt(nbt, &mut self.rng) else {
            return false;
        };
        self.add_crystal(crystal);
        true
    }
}
