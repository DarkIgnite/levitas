//! The world border and spawn protection, following the Minecraft Wiki's World border,
//! Commands/worldborder and Spawn protection pages.
//!
//! Each dimension has a border of its own, saved in its `world_border.dat`, and
//! `/worldborder` is about that of the dimension it runs in. Players do not get across
//! one (their clients see to it), and those outside of it take damage; mobs stop at it.
//! Around the world spawn only operators may build, as `spawn-protection` says.

use std::path::Path;

use super::dimension::Dimension;
use super::orders::{coordinate, Source};
use super::storage::{save_data, saved_data};
use super::survival::Damage;
use super::*;
use levitas_nbt::Compound;

/// The largest border, and the furthest its center may be.
const WIDEST: f64 = 59_999_968.0;
const FURTHEST: f64 = 29_999_984.0;
/// How often a border on the move tells the clients where it is. They move it by
/// themselves between; this only keeps them from drifting off.
const SYNC_TICKS: u64 = 20;
/// Names of the file and of its fields, as on the wiki.
const FILE: &str = "world_border";

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Border {
    center: [f64; 2],
    size: f64,
    /// The size it is growing or shrinking to, and the ticks until it is that.
    target: f64,
    ticks: i64,
    /// Damage a second for each block beyond the buffer around the border.
    damage: f64,
    buffer: f64,
    warning_blocks: i32,
    /// In ticks.
    warning_time: i32,
}

impl Default for Border {
    fn default() -> Self {
        Border {
            center: [0.0; 2],
            size: WIDEST,
            target: WIDEST,
            ticks: 0,
            damage: 0.2,
            buffer: 5.0,
            warning_blocks: 5,
            warning_time: 15 * 20,
        }
    }
}

impl Border {
    /// Reads the border of the dimension saved in `folder`.
    pub(super) fn load(folder: &Path) -> Border {
        let Some(nbt) = saved_data(folder, FILE) else {
            return Border::default();
        };
        let d = Border::default();
        let number =
            |key: &str, default: f64| nbt.float(key).filter(|v| v.is_finite()).unwrap_or(default);
        let whole = |key: &str, default: i32| nbt.int(key).map_or(default, |v| v as i32);
        let size = number("size", WIDEST);
        Border {
            center: [number("center_x", 0.0), number("center_z", 0.0)],
            size,
            target: number("lerp_target", size),
            ticks: nbt.int("lerp_time").unwrap_or(0).max(0),
            damage: number("damage_per_block", d.damage),
            buffer: number("safe_zone", d.buffer),
            warning_blocks: whole("warning_blocks", d.warning_blocks),
            warning_time: whole("warning_time", d.warning_time),
        }
    }

    pub(super) fn save(&self, folder: &Path) -> std::io::Result<()> {
        // A world without a border to speak of has no file.
        if *self == Border::default() && saved_data(folder, FILE).is_none() {
            return Ok(());
        }
        let nbt = Compound::new()
            .with("center_x", self.center[0])
            .with("center_z", self.center[1])
            .with("damage_per_block", self.damage)
            .with("lerp_target", self.target)
            .with("lerp_time", self.ticks)
            .with("safe_zone", self.buffer)
            .with("size", self.size)
            .with("warning_blocks", self.warning_blocks)
            .with("warning_time", self.warning_time);
        save_data(folder, FILE, nbt)
    }

    /// The least and greatest x (0) or z (1) inside.
    fn range(&self, axis: usize) -> (f64, f64) {
        let half = self.size.max(0.0) / 2.0;
        (
            (self.center[axis] - half).max(-FURTHEST),
            (self.center[axis] + half).min(FURTHEST),
        )
    }

    /// Whether any of the block column at `x`, `z` is inside.
    pub(super) fn contains(&self, x: i32, z: i32) -> bool {
        [x, z].into_iter().enumerate().all(|(axis, v)| {
            let (min, max) = self.range(axis);
            f64::from(v) + 1.0 > min && f64::from(v) < max
        })
    }

    /// How far outside of the border a place is; negative inside.
    fn outside(&self, pos: [f64; 3]) -> f64 {
        [pos[0], pos[2]]
            .into_iter()
            .enumerate()
            .map(|(axis, v)| {
                let (min, max) = self.range(axis);
                (min - v).max(v - max)
            })
            .fold(f64::NEG_INFINITY, f64::max)
    }

    /// The nearest place inside, a little off the edge.
    pub(super) fn within(&self, pos: [f64; 3]) -> [f64; 3] {
        let clamp = |axis: usize, v: f64| {
            let (min, max) = self.range(axis);
            if max - min < 1.0 {
                self.center[axis]
            } else {
                v.clamp(min, max - 1.0)
            }
        };
        [clamp(0, pos[0]), pos[1], clamp(1, pos[2])]
    }

    /// Keeps something that was inside at `from` from getting out.
    pub(super) fn keep_in(&self, from: [f64; 3], pos: &mut [f64; 3]) {
        if self.outside(*pos) <= 0.0 || self.outside(from) > 0.0 {
            return;
        }
        for (axis, i) in [(0, 0), (1, 2)] {
            let (min, max) = self.range(axis);
            pos[i] = pos[i].clamp(min, max);
        }
    }

    fn packet(&self) -> Writer {
        Writer::packet(clientbound::INITIALIZE_BORDER)
            .f64(self.center[0])
            .f64(self.center[1])
            .f64(self.size)
            .f64(self.target)
            .varlong(self.ticks)
            .varint(FURTHEST as i32)
            .varint(self.warning_blocks)
            .varint(self.warning_time)
    }

    /// The size, and how it changes. The wiki's protocol page still has the time in
    /// milliseconds, but its history says borders move by game ticks since 1.21.11.
    fn size_packet(&self) -> Writer {
        if self.ticks == 0 {
            Writer::packet(clientbound::SET_BORDER_SIZE).f64(self.size)
        } else {
            Writer::packet(clientbound::SET_BORDER_LERP_SIZE)
                .f64(self.size)
                .f64(self.target)
                .varlong(self.ticks)
        }
    }

    /// One tick of growing or shrinking.
    fn step(&mut self) {
        self.size += (self.target - self.size) / self.ticks as f64;
        self.ticks -= 1;
        if self.ticks == 0 {
            self.size = self.target;
        }
    }
}

/// A time in ticks, or with a suffix in seconds (`s`) or days (`d`).
fn time(word: &str) -> Option<i64> {
    let (number, each) = match word.as_bytes().last()? {
        b's' => (&word[..word.len() - 1], 20.0),
        b'd' => (&word[..word.len() - 1], 24_000.0),
        b't' => (&word[..word.len() - 1], 1.0),
        _ => (word, 1.0),
    };
    let ticks = number.parse::<f64>().ok()? * each;
    (0.0..=f64::from(i32::MAX))
        .contains(&ticks)
        .then_some(ticks.round() as i64)
}

impl World {
    pub(super) fn send_border(&mut self, id: i32) {
        let packet = self.border.packet();
        self.send(id, packet);
    }

    pub(super) fn save_border(&self) {
        let folder = self.dimension.folder(&self.dir);
        if let Err(e) = self.border.save(&folder) {
            tracing::error!("could not save the world border: {e}");
        }
    }

    pub(super) fn tick_border(&mut self) {
        if self.border.ticks > 0 {
            self.border.step();
            if self.border.ticks == 0 || self.tick.is_multiple_of(SYNC_TICKS) {
                self.broadcast(self.border.size_packet(), None);
            }
        }
        if !self.tick.is_multiple_of(20) || self.border.damage <= 0.0 {
            return;
        }
        let hurt: Vec<(i32, f32)> = self
            .players
            .iter()
            .filter(|(_, p)| p.alive && p.survival())
            .filter_map(|(&id, p)| {
                let beyond = self.border.outside(p.pos) - self.border.buffer;
                (beyond > 0.0).then_some((id, (beyond * self.border.damage) as f32))
            })
            .collect();
        for (id, amount) in hurt {
            self.damage(id, amount, Damage::OutsideBorder);
        }
    }

    /// Whether player `id` may not change or use the block at `pos`: it is outside the
    /// world border, or the world spawn is near and they are no operator.
    pub(super) fn is_off_limits(&self, id: i32, pos: BlockPos) -> bool {
        if !self.border.contains(pos.x, pos.z) {
            return true;
        }
        let radius = crate::config::get().spawn_protection;
        self.dimension == Dimension::Overworld
            && self.is_protected(radius, pos)
            && crate::access::has_ops()
            && self.players.get(&id).is_some_and(|p| !p.op)
    }

    /// Whether `pos` is in the square around the world spawn; 0 is none at all.
    fn is_protected(&self, radius: i32, pos: BlockPos) -> bool {
        let spawn = super::block_index::cell_of(self.spawn);
        radius > 0 && (pos.x - spawn.x).abs().max((pos.z - spawn.z).abs()) <= radius
    }

    /// `/worldborder ...`, for the border of this dimension.
    pub(super) fn worldborder_command(&mut self, src: &Source, args: &[&str]) -> String {
        self.change_border(src, args).unwrap_or_else(|e| e)
    }

    fn change_border(&mut self, src: &Source, args: &[&str]) -> Result<String, String> {
        const USAGE: &str = "Usage: /worldborder add|set <distance> [time], center <x> <z>, \
                             damage amount|buffer <value>, get, warning distance|time <value>";
        let number = |w: &str| w.parse::<f64>().ok().filter(|v| v.is_finite());
        let positive = |w: &str| number(w).filter(|&v| v >= 0.0).ok_or(USAGE);
        let b = &mut self.border;
        let (said, packet) = match args {
            ["get"] => {
                return Ok(format!(
                    "The world border is currently {:.0} block(s) wide",
                    b.size
                ))
            }
            [what @ ("add" | "set"), distance, rest @ ..] if rest.len() < 2 => {
                let distance = number(distance).ok_or(USAGE)?;
                let ticks = match rest.first() {
                    Some(t) => time(t).ok_or(USAGE)?,
                    None => 0,
                };
                let size = if *what == "add" {
                    b.size + distance
                } else {
                    distance
                };
                if size == b.size {
                    return Err("Nothing changed. The world border is already that size".into());
                }
                if size < 1.0 {
                    return Err("World border cannot be smaller than 1 block wide".into());
                }
                if size > WIDEST {
                    return Err(format!(
                        "World border cannot be bigger than {WIDEST:.0} blocks wide"
                    ));
                }
                let how = match (ticks, size > b.size) {
                    (0, _) => format!("Set the world border to {size:.1} block(s) wide"),
                    (_, grows) => format!(
                        "{} the world border to {size:.1} blocks wide over {:.1} second(s)",
                        if grows { "Growing" } else { "Shrinking" },
                        ticks as f64 / 20.0
                    ),
                };
                b.target = size;
                b.ticks = ticks;
                if ticks == 0 {
                    b.size = size;
                }
                (how, b.size_packet())
            }
            ["center", x, z] => {
                let at = [coordinate(x, src.pos[0]), coordinate(z, src.pos[2])];
                let [Some(x), Some(z)] = at else {
                    return Err(USAGE.to_owned());
                };
                if x.abs() > FURTHEST || z.abs() > FURTHEST {
                    return Err(format!(
                        "World border cannot be further out than {FURTHEST:.0} blocks"
                    ));
                }
                if b.center == [x, z] {
                    return Err(
                        "Nothing changed. The world border is already centered there".into(),
                    );
                }
                b.center = [x, z];
                (
                    format!("Set the center of the world border to {x:.2}, {z:.2}"),
                    Writer::packet(clientbound::SET_BORDER_CENTER).f64(x).f64(z),
                )
            }
            ["damage", what @ ("amount" | "buffer"), value] => {
                let value = positive(value)?;
                let (old, name) = match *what {
                    "amount" => (&mut b.damage, "damage to"),
                    _ => (&mut b.buffer, "damage buffer to"),
                };
                if *old == value {
                    return Err("Nothing changed. The world border damage is already that".into());
                }
                *old = value;
                // The clients have no need to know.
                return Ok(format!("Set the world border {name} {value:.2}"));
            }
            ["warning", "distance", value] => {
                let value = value.parse().ok().filter(|&v: &i32| v >= 0).ok_or(USAGE)?;
                if b.warning_blocks == value {
                    return Err("Nothing changed. The world border warning is already that".into());
                }
                b.warning_blocks = value;
                (
                    format!("Set the world border warning distance to {value} block(s)"),
                    Writer::packet(clientbound::SET_BORDER_WARNING_DISTANCE).varint(value),
                )
            }
            ["warning", "time", value] => {
                let value = time(value).ok_or(USAGE)? as i32;
                if b.warning_time == value {
                    return Err("Nothing changed. The world border warning is already that".into());
                }
                b.warning_time = value;
                (
                    format!("Set the world border warning time to {} ticks", value),
                    Writer::packet(clientbound::SET_BORDER_WARNING_DELAY).varint(value),
                )
            }
            _ => return Err(USAGE.to_owned()),
        };
        self.broadcast(packet, None);
        Ok(said)
    }
}

#[cfg(test)]
mod tests {
    use super::super::crossing_tests::Realm;
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("levitas-border-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn run(w: &mut World, line: &str) -> String {
        let words: Vec<&str> = line.split(' ').collect();
        w.run_line(&Source::console(), &words)
    }

    #[tokio::test]
    async fn borders_are_set_per_dimension_move_and_are_saved() {
        let mut realm = Realm::new(dir("moves"), 64);
        let (_anna, _frames, _) = realm.player(Dimension::Nether, "Anna", [0.5, 80.0, 0.5]);
        let w = realm.at(Dimension::Nether);
        assert!(run(w, "worldborder get").contains("59999968"));
        assert!(run(w, "worldborder set 0.5").contains("smaller"));
        assert!(run(w, "worldborder add 1").contains("bigger"));
        assert!(run(w, "worldborder set 100").contains("100.0"));
        assert!(run(w, "worldborder set 100").contains("Nothing changed"));
        assert!(run(w, "worldborder center 10 -10").contains("10.00, -10.00"));
        assert!(w.border.contains(59, 39) && !w.border.contains(60, 39));
        assert!(w.border.contains(-40, -60) && !w.border.contains(-41, -60));
        assert!(run(w, "worldborder set 40 2s").contains("Shrinking"));
        realm.tick(20).await;
        let w = realm.at(Dimension::Nether);
        assert!((w.border.size - 70.0).abs() < 1e-6, "{}", w.border.size);
        let folder = Dimension::Nether.folder(&dir("saved"));
        w.border.save(&folder).unwrap();
        assert_eq!(Border::load(&folder), w.border);
        realm.tick(25).await;
        assert_eq!(realm.at(Dimension::Nether).border.size, 40.0);
        // The overworld's is as it was.
        assert_eq!(realm.at(Dimension::Overworld).border, Border::default());
    }

    #[tokio::test]
    async fn being_outside_hurts_and_mobs_stay_inside() {
        let mut realm = Realm::new(dir("hurts"), 256);
        let far = [28.5, -60.0, 0.5];
        let (anna, _frames, _) = realm.player(Dimension::Overworld, "Anna", far);
        let (bob, _more, _) = realm.player(Dimension::Overworld, "Bob", [13.5, -60.0, 0.5]);
        let w = realm.at(Dimension::Overworld);
        run(w, "worldborder set 20");
        let cow = mobs::Mob::new(mobs::MobKind::Cow, [9.5, -60.0, 0.5], &mut w.rng);
        let cow_id = next_entity_id();
        w.mobs.insert(cow_id, cow);
        for _ in 0..100 {
            // It wants out.
            let cow = w.mobs.get_mut(&cow_id).unwrap();
            cow.vel = [0.5, 0.0, 0.0];
            w.tick();
        }
        assert!(w.mobs[&cow_id].pos[0] <= 10.0);
        // 13.5 blocks beyond the buffer, at 0.2 a second each.
        let left = w.players[&anna].health;
        assert!(left < 20.0 - 2.0 * 2.7 + 0.1, "{left}");
        assert_eq!(w.players[&bob].health, 20.0);
        // Nothing can be built or broken out there.
        let block = BlockPos::new(12, -61, 0);
        let state = w.block(block);
        w.players.get_mut(&bob).unwrap().mode = GAME_MODE_CREATIVE;
        w.dig(bob, DIG_START, block, 1);
        assert_eq!(w.block(block), state);
        w.dig(bob, DIG_START, BlockPos::new(9, -61, 0), 2);
        assert!(is_air(w.block(BlockPos::new(9, -61, 0))));
    }

    #[test]
    fn the_spawn_square_is_as_wide_as_the_setting_says() {
        let mut realm = Realm::new(dir("spawn"), 1);
        let w = realm.at(Dimension::Overworld);
        let spawn = super::super::block_index::cell_of(w.spawn);
        let at = |x: i32, z: i32| BlockPos::new(spawn.x + x, 200, spawn.z + z);
        assert!(w.is_protected(16, at(16, -16)));
        assert!(!w.is_protected(16, at(17, 0)));
        assert!(!w.is_protected(0, at(0, 0)));
    }

    #[test]
    fn times_have_units() {
        assert_eq!(time("30"), Some(30));
        assert_eq!(time("1.5s"), Some(30));
        assert_eq!(time("2d"), Some(48_000));
        assert_eq!(time("-1"), None);
        assert_eq!(time("s"), None);
    }
}
