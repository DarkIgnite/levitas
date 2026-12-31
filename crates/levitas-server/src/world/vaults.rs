//! Vaults, after the Minecraft Wiki's "Vault" page: they light up while a player who has
//! not opened them is close, take a trial key (an ominous one if ominous), and give what
//! their loot table rolls, one stack a second. Each player opens a vault once; it
//! remembers the last 128.
//!
//! Vaults without a configuration of their own go by their block state: the wiki gives
//! the defaults of a plain one, and an ominous one takes ominous keys and gives the
//! ominous rewards.
//!
//! Only vaults of loaded chunks are looked at, a few times a second, and an idle one
//! costs a look at who is near.

use levitas_nbt::{Compound, Tag};

use super::*;
use crate::blocks::{self, prop, with};

/// How many players a vault remembers.
const REMEMBERED: usize = 128;
/// How often vaults look around.
const LOOK_EVERY: u64 = 5;
/// The ID of spectator mode.
const GAME_MODE_SPECTATOR: u8 = 3;
/// Ticks from the key to the open shutter, and between stacks.
const UNLOCK_TICKS: u64 = 14;
const EJECT_TICKS: u64 = 20;

/// The block entity of a vault.
#[derive(Default)]
pub struct Vault {
    /// Its settings, as saved: only what differs from the defaults.
    config: Compound,
    rewarded: Vec<u128>,
    /// What it still has to give, the next one last.
    queue: Vec<Stack>,
    total: i32,
    /// The tick of its next step while it unlocks and gives.
    resumes: u64,
    /// Who it sees, for clients to draw sparks from.
    connected: Vec<u128>,
    shown: Stack,
    pub viewers: HashSet<i32>,
}

impl Vault {
    pub fn read_nbt(nbt: &Compound) -> Vault {
        let empty = Compound::new();
        let server = nbt.compound("server_data").unwrap_or(&empty);
        let uuids = |list: Option<&[Tag]>| {
            list.unwrap_or_default()
                .iter()
                .filter_map(|t| match t {
                    Tag::IntArray(v) => super::saved_entities::uuid_of(v),
                    _ => None,
                })
                .collect::<Vec<u128>>()
        };
        Vault {
            config: nbt.compound("config").cloned().unwrap_or_default(),
            rewarded: uuids(server.list("rewarded_players")),
            queue: server
                .list("items_to_eject")
                .unwrap_or_default()
                .iter()
                .filter_map(|t| t.as_compound().map(Stack::from_nbt))
                .filter(|s| !s.is_empty())
                .collect(),
            total: server.int("total_ejections_needed").unwrap_or(0) as i32,
            resumes: server.int("state_updating_resumes_at").unwrap_or(0).max(0) as u64,
            ..Vault::default()
        }
    }

    pub fn write_nbt(&self, nbt: &mut Compound) {
        let uuids: Vec<Tag> = self
            .rewarded
            .iter()
            .map(|&u| Tag::IntArray(super::saved_entities::uuid_ints(u)))
            .collect();
        let queue: Vec<Tag> = self
            .queue
            .iter()
            .map(|s| Tag::Compound(s.to_nbt()))
            .collect();
        nbt.insert("config", self.config.clone());
        nbt.insert(
            "server_data",
            Compound::new()
                .with("rewarded_players", uuids)
                .with("items_to_eject", queue)
                .with("total_ejections_needed", self.total)
                .with("state_updating_resumes_at", self.resumes as i64),
        );
        nbt.insert("shared_data", self.shared());
    }

    fn shared(&self) -> Compound {
        let connected: Vec<Tag> = self
            .connected
            .iter()
            .map(|&u| Tag::IntArray(super::saved_entities::uuid_ints(u)))
            .collect();
        let mut shared = Compound::new().with("connected_players", connected).with(
            "connected_particles_range",
            self.range("deactivation_range", 4.5),
        );
        if !self.shown.is_empty() {
            shared.insert("display_item", self.shown.to_nbt());
        }
        shared
    }

    /// What clients draw it from.
    pub fn network_data(&self) -> Compound {
        Compound::new().with("shared_data", self.shared())
    }

    fn range(&self, name: &str, default: f64) -> f64 {
        self.config.float(name).unwrap_or(default).clamp(0.0, 64.0)
    }

    fn loot_table(&self, ominous: bool) -> &str {
        self.config.str("loot_table").unwrap_or(if ominous {
            "minecraft:chests/trial_chambers/reward_ominous"
        } else {
            "minecraft:chests/trial_chambers/reward"
        })
    }

    /// Whether `stack` is the key it takes.
    fn opened_by(&self, stack: &Stack, ominous: bool) -> bool {
        match self.config.compound("key_item").map(Stack::from_nbt) {
            Some(key) if !key.is_empty() => {
                stack.same_kind(&key) && stack.count >= key.count.max(1)
            }
            _ if ominous => stack.is_named("minecraft:ominous_trial_key"),
            _ => stack.is_named("minecraft:trial_key"),
        }
    }
}

fn is_vault(state: u16) -> bool {
    blocks::name(state) == "minecraft:vault"
}

fn ominous(state: u16) -> bool {
    prop(state, "ominous") == Some("true")
}

fn centre(pos: BlockPos) -> [f64; 3] {
    [pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5)
}

impl World {
    /// The vault at `pos`, made up if the block has no data yet.
    fn vault(&mut self, pos: BlockPos) -> Option<&mut Vault> {
        let entity = self
            .block_entities
            .entry(pos)
            .or_insert_with(|| BlockEntity::Vault(Box::default()));
        match entity {
            BlockEntity::Vault(v) => Some(v),
            _ => None,
        }
    }

    /// A player uses `slot`'s item on a vault: `None` if the block is none, otherwise
    /// whether it unlocks.
    pub(super) fn use_vault(
        &mut self,
        id: i32,
        slot: usize,
        pos: BlockPos,
        state: u16,
    ) -> Option<bool> {
        if !is_vault(state) {
            return None;
        }
        let p = self.players.get(&id)?;
        let (stack, uuid, survival) = (p.inventory.slots[slot], p.profile.uuid, p.survival());
        if stack.is_empty() || prop(state, "vault_state") != Some("active") {
            return None;
        }
        let bad = ominous(state);
        let vault = self.vault(pos)?;
        let refused = if vault.rewarded.contains(&uuid) {
            Some("minecraft:block.vault.reject_rewarded_player")
        } else if !vault.opened_by(&stack, bad) {
            Some("minecraft:block.vault.insert_item_fail")
        } else {
            None
        };
        if let Some(sound) = refused {
            self.play_sound(sound, pos, None);
            return Some(false);
        }
        let price = vault
            .config
            .compound("key_item")
            .map_or(1, |k| Stack::from_nbt(k).count.max(1));
        let table = vault.loot_table(bad).to_owned();
        let mut rng = Rng::new(self.rng.next_u64());
        let loot = self.loot.give(
            &table,
            &mut LootContext {
                state: 0,
                tool: 0,
                rng: &mut rng,
                enchants: crate::enchanting::Enchantments::NONE,
                entity: Default::default(),
            },
        );
        self.stat(id, levitas_registry::stat_type::USED, stack.item, 1);
        if survival {
            if let Some(p) = self.players.get_mut(&id) {
                p.inventory.take(slot, price);
                let update = p.inventory.set_slot_packet(slot);
                self.send(id, update);
            }
        }
        let resumes = self.tick + UNLOCK_TICKS;
        let vault = self.vault(pos)?;
        if vault.rewarded.len() >= REMEMBERED {
            vault.rewarded.remove(0);
        }
        vault.rewarded.push(uuid);
        vault.total = loot.len() as i32;
        vault.queue = loot;
        vault.queue.reverse();
        vault.shown = Stack::EMPTY;
        vault.resumes = resumes;
        self.play_sound("minecraft:block.vault.insert_item", pos, None);
        self.vault_becomes(pos, state, "unlocking");
        Some(true)
    }

    fn vault_becomes(&mut self, pos: BlockPos, state: u16, phase: &str) {
        self.set_block(pos, with(state, "vault_state", phase));
        self.dirty.insert(pos.chunk());
        if let Some(BlockEntity::Vault(v)) = self.block_entities.get(&pos) {
            let (kind, data) = (levitas_registry::block_entity_type::VAULT, v.network_data());
            self.send_block_entity_data(pos, kind, data);
        }
    }

    pub(super) fn tick_vaults(&mut self) {
        use super::block_index::Watch;
        if self.block_index.is_empty(Watch::Vault) {
            return;
        }
        for pos in self.block_index.all(Watch::Vault) {
            let Some(state) = self.loaded_block(pos) else {
                continue;
            };
            match prop(state, "vault_state") {
                Some("unlocking" | "ejecting") => self.vault_gives(pos, state),
                Some(now) if self.tick.is_multiple_of(LOOK_EVERY) => {
                    self.vault_looks(pos, state, now == "active");
                }
                _ => {}
            }
        }
    }

    /// An idle vault looks for players who have not opened it.
    fn vault_looks(&mut self, pos: BlockPos, state: u16, active: bool) {
        let at = centre(pos);
        let near = |p: &Player, range: f64| {
            p.alive
                && p.mode != GAME_MODE_SPECTATOR
                && (0..3).map(|i| (p.pos[i] - at[i]).powi(2)).sum::<f64>() <= range * range
        };
        // Most vaults have no one near: they are not even given data.
        if !active && !self.players.values().any(|p| near(p, 64.0)) {
            return;
        }
        let Some(vault) = self.vault(pos) else {
            return;
        };
        let range = if active {
            vault.range("deactivation_range", 4.5)
        } else {
            vault.range("activation_range", 4.0)
        };
        let rewarded = std::mem::take(&mut vault.rewarded);
        let seen: Vec<u128> = self
            .players
            .values()
            .filter(|p| near(p, range) && !rewarded.contains(&p.profile.uuid))
            .map(|p| p.profile.uuid)
            .collect();
        let bad = ominous(state);
        let Some(vault) = self.vault(pos) else {
            return;
        };
        vault.rewarded = rewarded;
        let changed = vault.connected != seen;
        vault.connected = seen;
        let sees = !vault.connected.is_empty();
        // What it might give goes by in it once a second.
        let table = sees.then(|| {
            let name = vault.config.str("override_loot_table_to_display");
            name.unwrap_or(vault.loot_table(bad)).to_owned()
        });
        let cycles = sees && self.tick.is_multiple_of(20);
        if let Some(table) = table.filter(|_| cycles || changed) {
            let mut rng = Rng::new(self.rng.next_u64());
            let shown = self
                .loot
                .give(
                    &table,
                    &mut LootContext {
                        state: 0,
                        tool: 0,
                        rng: &mut rng,
                        enchants: crate::enchanting::Enchantments::NONE,
                        entity: Default::default(),
                    },
                )
                .first()
                .copied()
                .unwrap_or(Stack::EMPTY);
            if let Some(vault) = self.vault(pos) {
                vault.shown = shown;
            }
        } else if !sees {
            if let Some(vault) = self.vault(pos) {
                vault.shown = Stack::EMPTY;
            }
        }
        if sees != active {
            let (phase, sound) = if sees {
                ("active", "minecraft:block.vault.activate")
            } else {
                ("inactive", "minecraft:block.vault.deactivate")
            };
            self.play_sound(sound, pos, None);
            self.vault_becomes(pos, state, phase);
        } else if cycles || changed {
            if let Some(BlockEntity::Vault(v)) = self.block_entities.get(&pos) {
                let (kind, data) = (levitas_registry::block_entity_type::VAULT, v.network_data());
                self.send_block_entity_data(pos, kind, data);
            }
        }
    }

    /// The next step of a vault that unlocks or gives.
    fn vault_gives(&mut self, pos: BlockPos, state: u16) {
        let now = self.tick;
        let Some(vault) = self.vault(pos) else {
            return;
        };
        // Never longer than it can take: a saved vault may come from another world, whose
        // clock was ahead.
        if now < vault.resumes && vault.resumes - now <= EJECT_TICKS {
            return;
        }
        vault.resumes = now + EJECT_TICKS;
        if prop(state, "vault_state") == Some("unlocking") {
            vault.shown = vault.queue.last().copied().unwrap_or(Stack::EMPTY);
            self.play_sound("minecraft:block.vault.open_shutter", pos, None);
            self.vault_becomes(pos, state, "ejecting");
            return;
        }
        let next = vault.queue.pop();
        vault.shown = vault.queue.last().copied().unwrap_or(Stack::EMPTY);
        self.dirty.insert(pos.chunk());
        match next {
            Some(stack) => {
                let c = centre(pos);
                let mut spread = || (self.rng.f64() - 0.5) * 0.1;
                let vel = [spread(), 0.3, spread()];
                self.spawn_dropped(stack, [c[0], c[1] + 0.7, c[2]], vel);
                self.play_sound("minecraft:block.vault.eject_item", pos, None);
                self.vault_becomes(pos, state, "ejecting");
            }
            None => {
                if let Some(vault) = self.vault(pos) {
                    vault.total = 0;
                    vault.connected.clear();
                }
                self.play_sound("minecraft:block.vault.close_shutter", pos, None);
                self.vault_becomes(pos, state, "inactive");
            }
        }
    }
}
