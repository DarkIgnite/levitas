//! Eating cake, after the Minecraft Wiki's "Cake" page: a slice is 2 points of hunger and
//! 0.4 of saturation, and the seventh leaves nothing. A candle on a whole cake falls off
//! when it is eaten from. Using a cake while full does nothing.

use levitas_registry::{custom_stat, stat_type};

use super::*;
use crate::blocks::{name, prop, with};

/// Slices of a whole cake.
const SLICES: u8 = 7;
const HUNGER: i32 = 2;
const SATURATION: f32 = 0.4;

impl World {
    /// Player `id` uses the block at `pos`: whether it is a cake they ate from.
    pub(super) fn eat_cake(&mut self, id: i32, pos: BlockPos, state: u16) -> bool {
        let cake = name(state);
        let candle = cake
            .strip_prefix("minecraft:")
            .and_then(|n| n.strip_suffix("candle_cake"));
        if cake != "minecraft:cake" && candle.is_none() {
            return false;
        }
        let Some(p) = self.players.get_mut(&id) else {
            return false;
        };
        if !p.alive || (p.food >= 20 && p.survival()) {
            return false;
        }
        p.food = (p.food + HUNGER).min(20);
        p.saturation = (p.saturation + SATURATION).min(p.food as f32);
        p.health_dirty = true;
        self.stat(id, stat_type::CUSTOM, custom_stat::EAT_CAKE_SLICE, 1);
        if let Some(color) = candle {
            // "" for a plain one, "red_" for a red one.
            if let Some(item) = ItemInfo::id_of(&format!("minecraft:{color}candle")) {
                self.drop_at_block(pos, Stack::new(item, 1));
            }
        }
        let eaten: u8 = prop(state, "bites")
            .and_then(|b| b.parse().ok())
            .unwrap_or(0)
            + 1;
        let left = if eaten >= SLICES {
            block::AIR
        } else {
            let whole = BlockInfo::by_name("minecraft:cake").map_or(state, |b| b.default_state);
            with(whole, "bites", &eaten.to_string())
        };
        self.set_block_updating(pos, left);
        true
    }
}
