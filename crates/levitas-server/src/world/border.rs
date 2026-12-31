//! The world border and spawn protection, following the Minecraft Wiki's World border,
//! Commands/worldborder and Spawn protection pages.
//!
//! Each dimension has a border of its own, saved in its `world_border.dat`, and
//! `/worldborder` is about that of the dimension it runs in. Players do not get across
//! one (their clients see to it), and those outside of it take damage; mobs stop at it.
//! Around the world spawn only operators may build, as `spawn-protection` says.

use std::path::Path;

use super::commands::{fail, Args};
use super::dimension::Dimension;
use super::storage::{save_data, saved_data};
use super::survival::Damage;
use super::*;
use crate::snbt::Parsed;
use crate::text::Text;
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
            && self.players.get(&id).is_some_and(|p| p.level < 2)
    }

    /// Whether `pos` is in the square around the world spawn; 0 is none at all.
    fn is_protected(&self, radius: i32, pos: BlockPos) -> bool {
        let spawn = super::block_index::cell_of(self.spawn);
        radius > 0 && (pos.x - spawn.x).abs().max((pos.z - spawn.z).abs()) <= radius
    }
}

/// What came of changing a border: a translation key, its English, what goes into it, and
/// the command's result.
type Changed = Parsed<(&'static str, &'static str, Vec<Text>, i32)>;

fn wrong(key: &str, english: &str, with: Vec<Text>) -> Changed {
    Err(fail(&format!("commands.worldborder.{key}"), english, with))
}

fn two(v: f64) -> Text {
    format!("{v:.2}").into()
}

impl World {
    /// Resizes the border to `size` within `ticks`.
    fn resize_border(&mut self, size: f64, ticks: i64) -> Changed {
        let b = &mut self.border;
        if size == b.size {
            return wrong(
                "set.failed.nochange",
                "Nothing changed. The world border is already that size",
                vec![],
            );
        }
        if size < 1.0 {
            return wrong(
                "set.failed.small",
                "World border cannot be smaller than 1 block wide",
                vec![],
            );
        }
        if size > WIDEST {
            return wrong(
                "set.failed.big",
                "World border cannot be bigger than %s blocks wide",
                vec![format!("{WIDEST:.0}").into()],
            );
        }
        let grown = (size - b.size) as i32;
        let wide = Text::from(format!("{size:.1}"));
        let seconds = Text::from(format!("{:.1}", ticks as f64 / 20.0));
        let said = match (ticks, size > b.size) {
            (0, _) => (
                "commands.worldborder.set.immediate",
                "Set the world border to %s block(s) wide",
                vec![wide],
                grown,
            ),
            (_, true) => (
                "commands.worldborder.set.grow",
                "Growing the world border to %s blocks wide over %s seconds",
                vec![wide, seconds],
                grown,
            ),
            (_, false) => (
                "commands.worldborder.set.shrink",
                "Shrinking the world border to %s blocks wide over %s second(s)",
                vec![wide, seconds],
                grown,
            ),
        };
        b.target = size;
        b.ticks = ticks;
        if ticks == 0 {
            b.size = size;
        }
        let packet = b.size_packet();
        self.broadcast(packet, None);
        Ok(said)
    }

    fn move_border(&mut self, [x, z]: [f64; 2]) -> Changed {
        if x.abs() > FURTHEST || z.abs() > FURTHEST {
            return wrong(
                "set.failed.far",
                "World border cannot be further out than %s blocks",
                vec![format!("{FURTHEST:.0}").into()],
            );
        }
        if self.border.center == [x, z] {
            return wrong(
                "center.failed",
                "Nothing changed. The world border is already centered there",
                vec![],
            );
        }
        self.border.center = [x, z];
        self.broadcast(
            Writer::packet(clientbound::SET_BORDER_CENTER).f64(x).f64(z),
            None,
        );
        Ok((
            "commands.worldborder.center.success",
            "Set the center of the world border to %s, %s",
            vec![two(x), two(z)],
            0,
        ))
    }

    fn harm_border(&mut self, buffer: bool, value: f64) -> Changed {
        let b = &mut self.border;
        let old = if buffer { &mut b.buffer } else { &mut b.damage };
        if *old == value {
            return match buffer {
                true => wrong(
                    "damage.buffer.failed",
                    "Nothing changed. The world border damage buffer is already that distance",
                    vec![],
                ),
                false => wrong(
                    "damage.amount.failed",
                    "Nothing changed. The world border damage is already that amount",
                    vec![],
                ),
            };
        }
        *old = value;
        // The clients have no need to know.
        let said = match buffer {
            true => (
                "commands.worldborder.damage.buffer.success",
                "Set the world border damage buffer to %s block(s)",
            ),
            false => (
                "commands.worldborder.damage.amount.success",
                "Set the world border damage to %s per block each second",
            ),
        };
        Ok((said.0, said.1, vec![two(value)], value as i32))
    }

    fn warn_border(&mut self, time: bool, value: i32) -> Changed {
        let b = &mut self.border;
        let old = if time {
            &mut b.warning_time
        } else {
            &mut b.warning_blocks
        };
        if *old == value {
            return match time {
                true => wrong(
                    "warning.time.failed",
                    "Nothing changed. The world border warning is already that amount of time",
                    vec![],
                ),
                false => wrong(
                    "warning.distance.failed",
                    "Nothing changed. The world border warning is already that distance",
                    vec![],
                ),
            };
        }
        *old = value;
        let packet = if time {
            clientbound::SET_BORDER_WARNING_DELAY
        } else {
            clientbound::SET_BORDER_WARNING_DISTANCE
        };
        self.broadcast(Writer::packet(packet).varint(value), None);
        Ok(match time {
            true => (
                "commands.worldborder.warning.time.success",
                "Set the world border warning time to %s second(s)",
                vec![format!("{:.1}", f64::from(value) / 20.0).into()],
                value,
            ),
            false => (
                "commands.worldborder.warning.distance.success",
                "Set the world border warning distance to %s block(s)",
                vec![value.into()],
                value,
            ),
        })
    }
}

impl Args<'_> {
    /// `/worldborder ...`, for the border of the dimension it runs in.
    pub(super) async fn border(self) -> Parsed<i32> {
        let at = self.src.dimension;
        let value = |name: &str| self.number::<f64>(name).unwrap_or(0.0);
        let what = self.after("worldborder");
        if what == "get" {
            let size = self.cx.at(at, |w| w.border.size).await?;
            self.answer(
                "commands.worldborder.get",
                "The world border is currently %s block(s) wide",
                vec![format!("{size:.0}").into()],
            )
            .await;
            return Ok((size + 0.5).floor() as i32);
        }
        let (key, english, with, result) = match what {
            "center" => {
                let to = self.flat("pos")?;
                self.cx.at(at, move |w| w.move_border(to)).await??
            }
            "damage" => {
                let buffer = self.has("buffer");
                let v = value(if buffer { "distance" } else { "damagePerBlock" });
                self.cx.at(at, move |w| w.harm_border(buffer, v)).await??
            }
            "warning" => {
                let time = self.after("warning") == "time";
                let v = match time {
                    true => self.ticks("time"),
                    false => self.int("distance", 0),
                };
                self.cx.at(at, move |w| w.warn_border(time, v)).await??
            }
            _ => {
                let (add, distance) = (what == "add", value("distance"));
                let ticks = self.get("time").map_or(0, |_| self.ticks("time"));
                self.cx
                    .at(at, move |w| {
                        let from = if add { w.border.size } else { 0.0 };
                        w.resize_border(from + distance, i64::from(ticks))
                    })
                    .await??
            }
        };
        self.say(key, english, with).await;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::super::crossing_tests::Realm;
    use super::super::orders::Source;
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("levitas-border-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn run(w: &mut World, line: &str) -> String {
        let words: Vec<&str> = line.split(' ').collect();
        let console = Source {
            dimension: w.dimension,
            ..Source::console()
        };
        w.run_line(&console, &words)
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
}
