//! What cats do beyond what they share with wolves (`wolves.rs`), following the
//! Minecraft Wiki (Cat):
//! - A tamed cat that was not told to sit now and then climbs on a chest, the foot of
//!   a bed or a lit furnace within 4 blocks, at its own level or the one below, with
//!   room above, and sits there a while. A cat on a chest keeps it shut. Told to sit
//!   while there, it stays sitting; told again, it gets up. Fish held close by, being
//!   hurt, the block going away (or the furnace going out) and an owner far off bring
//!   it down too.
//! - When its owner sleeps, a tamed cat that is not sitting goes to the bed and lies on
//!   it. When the owner wakes in the morning after sleeping at night, it brings a gift
//!   seven times in ten: an item from the `gameplay/cat_morning_gift` loot table.
//! - Creepers keep 6 blocks away from cats and ocelots unless already hissing, and
//!   phantoms 16 blocks from cats, which hiss at one that was after a player.
//! - Stray cats (and ocelots, `ocelots.rs`) come to a player holding raw cod or salmon,
//!   but if that player moves or turns quickly within 6 blocks, or stops holding the
//!   fish, they bolt and keep away for a few seconds.

use super::mobs::{Mob, MobKind};
use super::wolves::{bool_data, pet, pet_mut, skeleton, wolf_data};
use super::*;
use crate::blocks::{self, prop};

/// Entity data: a cat lying down (on its owner's bed).
pub(super) const DATA_LYING: u8 = 21;
/// How far around a cat looks for something to sit on, and how often it looks.
const PERCH_RANGE: i32 = 4;
const PERCH_CHANCE: u32 = 100;
/// Ticks it gets to reach its perch, and how long it sits there at least (plus up to
/// as much again).
const PERCH_WALK: u32 = 200;
const PERCH_SIT: u32 = 1200;
/// Ticks before looking for another perch after leaving one.
pub(super) const PERCH_REST: u32 = 400;
/// Close enough to a perch or bed to hop on.
const HOP: f64 = 1.3;
/// How much higher or lower than its feet the block may be.
const HOP_HEIGHT: f64 = 1.5;
/// How far from its owner a cat leaves its perch, and how far it goes to their bed (the
/// one distance the wiki gives for cats and beds).
const OWNER_FAR: f64 = 12.0;
const BED_RANGE: f64 = 10.0;
/// Ticks it gets to reach the bed.
const BED_WALK: u32 = 400;
/// How likely a gift is in the morning, out of 10.
const GIFT_IN_TEN: u32 = 7;
/// Mornings run from day tick 0 to here; nights from 12542 to 23459.
const MORNING_UNTIL: i64 = 1000;
const NIGHT: std::ops::RangeInclusive<i64> = 12_542..=23_459;
/// How far creepers and phantoms keep from cats.
const CREEPER_KEEPS: f64 = 6.0;
const PHANTOM_KEEPS: f64 = 16.0;
/// How far skeletons keep from wolves.
const SKELETON_KEEPS: f64 = 6.0;
/// Wariness: how close a fish holder is watched, how far they may move and turn in a
/// tick (blocks, degrees), and how long the cat keeps away after bolting.
const WATCH_RANGE: f64 = 6.0;
const STILL_MOVE: f64 = 0.1;
const STILL_TURN: f32 = 5.0;
const BOLT_TICKS: u32 = 100;
/// Ticks between two hisses of a cat at phantoms.
const HISS_REST: u64 = 60;

/// How high a cat sits on a block it perches on, or `None` if it would not.
fn perch_height(state: u16) -> Option<f64> {
    let name = BlockInfo::of(state).name;
    if name == "minecraft:chest" {
        Some(0.875)
    } else if blocks::is_bed(state) && prop(state, "part") == Some("foot") {
        Some(0.5625)
    } else if name == "minecraft:furnace" && prop(state, "lit") == Some("true") {
        Some(1.0)
    } else {
        None
    }
}

fn centre(pos: BlockPos) -> [f64; 3] {
    [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    ]
}

fn distance3(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

fn horizontal(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

/// Whether a cat at `at` can hop onto the block at `pos`: right next to it, not on
/// another floor.
fn can_hop(at: [f64; 3], pos: BlockPos) -> bool {
    horizontal(centre(pos), at) <= HOP && (f64::from(pos.y) - at[1]).abs() <= HOP_HEIGHT
}

/// Whether a player holds raw cod or salmon.
fn holds_fish(p: &Player) -> bool {
    [p.hand_slot(0), p.hand_slot(1)].iter().any(|&slot| {
        p.inventory.slots[slot]
            .info()
            .is_some_and(|i| matches!(i.name, "minecraft:cod" | "minecraft:salmon"))
    })
}

pub(super) fn spawn_extras(id: i32, mob: &Mob) -> Vec<Writer> {
    if pet(mob).is_some_and(|p| p.lying.is_some()) {
        vec![bool_data(id, DATA_LYING, true)]
    } else {
        Vec::new()
    }
}

/// A cat's own turn, before the shared one. Returns whether it is busy on (or on its
/// way to) a bed or perch, which the shared following and hunting then leave be.
pub(super) fn tick(w: &mut World, id: i32, mob: &mut Mob) -> bool {
    let Some(owner) = mob.owner else {
        wary(w, mob);
        return false;
    };
    if mob.sitting {
        return false;
    }
    let owner = w
        .players
        .iter()
        .find(|(_, p)| p.profile.uuid == owner && p.alive)
        .map(|(&pid, p)| (pid, p.pos, p.sleeping));
    if w.lie_with_owner(id, mob, owner) {
        return true;
    }
    w.perch(id, mob, owner.map(|o| o.1))
}

/// A stray cat or wary ocelot watches the player holding fish close by: moving or
/// turning quickly, or putting the fish away, makes it bolt for a few seconds.
pub(super) fn wary(w: &mut World, mob: &mut Mob) {
    let near = w
        .players
        .iter()
        .filter(|(_, p)| p.alive && p.survival())
        .map(|(&pid, p)| (pid, p, horizontal(p.pos, mob.pos)))
        .filter(|&(_, p, d)| d <= WATCH_RANGE && (p.pos[1] - mob.pos[1]).abs() <= WATCH_RANGE)
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map(|(pid, p, _)| (pid, p.pos, [p.yaw, p.pitch], holds_fish(p)));
    let last = pet_mut(mob).watched.take();
    let Some((pid, pos, look, fish)) = near else {
        return;
    };
    let startled = match last {
        Some((was, at, facing)) if was == pid => {
            let moved = distance3(at, pos) > STILL_MOVE;
            let turn = (look[0] - facing[0]).rem_euclid(360.0);
            let turned =
                turn.min(360.0 - turn) > STILL_TURN || (look[1] - facing[1]).abs() > STILL_TURN;
            !fish || moved || turned
        }
        _ => false,
    };
    if startled {
        mob.panic = mob.panic.max(BOLT_TICKS);
        mob.target = None;
        mob.ai
            .scared([mob.pos[0] - pos[0], mob.pos[2] - pos[2]], true);
    } else if fish && mob.panic == 0 {
        pet_mut(mob).watched = Some((pid, pos, look));
    }
}

/// Whether a cat sits on the chest at `pos`, keeping it shut.
pub(super) fn on_chest(w: &World, pos: BlockPos) -> bool {
    w.mobs
        .near([f64::from(pos.x) + 0.5, 0.0, f64::from(pos.z) + 0.5], 1.0)
        .map(|(_, m)| m)
        .any(|m| {
            m.kind == MobKind::Cat
                && m.alive()
                && (m.sitting || pet(m).is_some_and(|p| p.perch.is_some()))
                && BlockPos::new(
                    m.pos[0].floor() as i32,
                    (m.pos[1] - 0.2).floor() as i32,
                    m.pos[2].floor() as i32,
                ) == pos
        })
}

/// Lists the living cats, ocelots and wolves for `keeps_away`, once a tick.
pub(super) fn list_scarers(w: &mut World) {
    w.scarers.clear();
    w.scarers.extend(
        w.mobs
            .of([MobKind::Cat, MobKind::Ocelot, MobKind::Wolf])
            .filter(|(_, m)| {
                matches!(m.kind, MobKind::Cat | MobKind::Ocelot | MobKind::Wolf) && m.alive()
            })
            .map(|(&id, m)| (id, m.kind, m.pos)),
    );
}

/// A creeper or phantom near a cat (or, for creepers, an ocelot) keeps away from it,
/// and so does a skeleton of any kind near a wolf. A cat hisses at a phantom it drives
/// off a player.
/// Returns whether it did, which takes the place of its hunting this tick.
pub(super) fn keeps_away(w: &mut World, mob: &mut Mob) -> bool {
    if w.scarers.is_empty() {
        return false;
    }
    let range = match mob.kind {
        // One already hissing goes on.
        MobKind::Creeper if mob.fuse.is_none() => CREEPER_KEEPS,
        MobKind::Phantom => PHANTOM_KEEPS,
        // Once a wolf has bitten it, a skeleton fights that wolf instead.
        kind if skeleton(kind) && mob.grudge.is_none() => SKELETON_KEEPS,
        _ => return false,
    };
    let scarer = w
        .scarers
        .iter()
        .filter(|(_, kind, _)| match kind {
            MobKind::Cat => !skeleton(mob.kind),
            MobKind::Ocelot => mob.kind == MobKind::Creeper,
            _ => skeleton(mob.kind),
        })
        .map(|&(id, _, pos)| (id, pos, distance3(pos, mob.pos)))
        .filter(|&(_, _, d)| d <= range)
        .min_by(|a, b| a.2.total_cmp(&b.2));
    let Some((cat_id, cat, _)) = scarer else {
        return false;
    };
    let d = [mob.pos[0] - cat[0], mob.pos[2] - cat[2]];
    let length = d[0].hypot(d[1]);
    let away = if length < 1e-3 {
        [1.0, 0.0]
    } else {
        [d[0] / length, d[1] / length]
    };
    if mob.kind == MobKind::Phantom {
        if mob.hunting.take().is_some() {
            hiss(w, cat_id);
        }
        mob.fly_goal = Some([
            mob.pos[0] + away[0] * range,
            mob.pos[1] + 4.0,
            mob.pos[2] + away[1] * range,
        ]);
    } else {
        mob.path.clear();
        mob.target = Some(([mob.pos[0] + away[0] * 8.0, mob.pos[2] + away[1] * 8.0], 20));
    }
    true
}

/// A cat hisses, unless it just did.
fn hiss(w: &mut World, cat: i32) {
    let now = w.tick;
    let Some(mob) = w.mobs.get_mut(&cat) else {
        return;
    };
    let st = pet_mut(mob);
    if now < st.hiss_after {
        return;
    }
    st.hiss_after = now + HISS_REST;
    let (pos, pitch) = (mob.pos, if mob.age < 0 { 1.5 } else { 1.0 });
    w.play_sound_at("minecraft:entity.cat.hiss", pos, 1.0, pitch, None);
}

impl World {
    /// Whether a cat sits on the chest at `pos` (either half of a double chest), so
    /// that it will not open.
    pub(super) fn cat_keeps_shut(&mut self, pos: BlockPos, state: u16) -> bool {
        let partner =
            blocks::chest_partner(state, pos).filter(|&q| blocks::same_block(self.block(q), state));
        on_chest(self, pos) || partner.is_some_and(|q| on_chest(self, q))
    }

    /// Goes to its sleeping owner's bed and lies on it; brings a gift when they wake
    /// in the morning. Returns whether it is busy with that.
    fn lie_with_owner(
        &mut self,
        id: i32,
        mob: &mut Mob,
        owner: Option<(i32, [f64; 3], Option<BlockPos>)>,
    ) -> bool {
        let bed = owner.and_then(|o| o.2);
        if let Some(head) = pet_mut(mob).lying {
            if bed == Some(head) {
                mob.target = None;
                mob.path.clear();
                return true;
            }
            // The owner got up.
            let st = pet_mut(mob);
            st.lying = None;
            let night = std::mem::take(&mut st.lying_at_night);
            self.send_to_viewers(mob, bool_data(id, DATA_LYING, false));
            let morning = self.day_time.rem_euclid(super::time::DAY_TICKS) < MORNING_UNTIL;
            if night && morning && self.rng.below(10) < GIFT_IN_TEN {
                self.morning_gift(mob);
            }
            return false;
        }
        let Some(head) = bed else {
            pet_mut(mob).lie_goal = None;
            return false;
        };
        let foot = blocks::other_part(self.block(head), head).unwrap_or(head);
        if distance3(centre(foot), mob.pos) > BED_RANGE {
            pet_mut(mob).lie_goal = None;
            return false;
        }
        let at = mob.pos;
        // One cat to a bed; one that never got there (no ticks left) does not keep it.
        let taken = self.mobs.values().any(|m| {
            pet(m).is_some_and(|p| {
                p.lying == Some(head) || p.lie_goal.is_some_and(|g| g.0 == head && g.1 > 0)
            })
        });
        let st = pet_mut(mob);
        let ticks = match st.lie_goal {
            Some((goal, ticks)) if goal == head => ticks,
            _ if taken => return false,
            _ => BED_WALK,
        };
        if ticks == 0 {
            return false;
        }
        st.perch = None;
        st.perch_goal = None;
        let spot = centre(foot);
        if can_hop(at, foot) {
            st.lie_goal = None;
            st.lying = Some(head);
            let time = self.day_time.rem_euclid(super::time::DAY_TICKS);
            st.lying_at_night = NIGHT.contains(&time);
            mob.pos = [spot[0], spot[1] + 0.5625, spot[2]];
            mob.vel = [0.0; 3];
            mob.target = None;
            mob.path.clear();
            self.send_to_viewers(mob, bool_data(id, DATA_LYING, true));
        } else {
            st.lie_goal = Some((head, ticks - 1));
            self.pet_walk(mob, BlockPos::new(foot.x, foot.y + 1, foot.z));
        }
        true
    }

    /// A gift from `gameplay/cat_morning_gift`, dropped where the cat is.
    fn morning_gift(&mut self, mob: &Mob) {
        let mut ctx = crate::loot::LootContext {
            state: 0,
            tool: 0,
            rng: &mut self.rng,
            enchants: crate::enchanting::Enchantments::NONE,
            entity: Default::default(),
        };
        let items = self.loot.gameplay("minecraft:cat_morning_gift", &mut ctx);
        for stack in items {
            self.scatter_item(mob.pos, stack);
        }
    }

    /// Sitting on a chest, bed or furnace of its own accord. Returns whether it is busy
    /// with that.
    fn perch(&mut self, id: i32, mob: &mut Mob, owner: Option<[f64; 3]>) -> bool {
        let fish_near = self
            .players
            .values()
            .any(|p| p.takes_part() && horizontal(p.pos, mob.pos) <= WATCH_RANGE && holds_fish(p));
        let at = mob.pos;
        let owner_far = owner.is_none_or(|o| horizontal(o, at) > OWNER_FAR);
        let st = pet_mut(mob);
        st.perch_cooldown = st.perch_cooldown.saturating_sub(1);
        if let Some(pos) = st.perch {
            let height = self.loaded_state(pos).and_then(perch_height);
            st.perch_ticks = st.perch_ticks.saturating_sub(1);
            if height.is_none() || fish_near || owner_far || st.perch_ticks == 0 {
                st.perch = None;
                st.perch_cooldown = PERCH_REST;
                self.send_to_viewers(mob, wolf_data(mob, id));
                return false;
            }
            mob.target = None;
            mob.path.clear();
            return true;
        }
        if let Some((pos, ticks)) = st.perch_goal {
            let height = self.loaded_state(pos).and_then(perch_height);
            let Some(height) = height.filter(|_| ticks > 0 && !fish_near && !owner_far) else {
                st.perch_goal = None;
                st.perch_cooldown = PERCH_REST;
                return false;
            };
            let spot = centre(pos);
            if can_hop(at, pos) {
                st.perch_goal = None;
                st.perch = Some(pos);
                st.perch_ticks = PERCH_SIT + self.rng.below(PERCH_SIT);
                mob.pos = [spot[0], spot[1] + height, spot[2]];
                mob.vel = [0.0; 3];
                mob.target = None;
                mob.path.clear();
                self.send_to_viewers(mob, wolf_data(mob, id));
            } else {
                st.perch_goal = Some((pos, ticks - 1));
                self.pet_walk(mob, BlockPos::new(pos.x, pos.y + 1, pos.z));
            }
            return true;
        }
        if st.perch_cooldown > 0 || owner_far || fish_near || self.rng.below(PERCH_CHANCE) != 0 {
            return false;
        }
        let Some(pos) = self.find_perch(mob) else {
            pet_mut(mob).perch_cooldown = PERCH_REST;
            return false;
        };
        pet_mut(mob).perch_goal = Some((pos, PERCH_WALK));
        true
    }

    /// The nearest free chest, bed foot or lit furnace around a cat.
    fn find_perch(&self, mob: &Mob) -> Option<BlockPos> {
        let (x, y, z) = (
            mob.pos[0].floor() as i32,
            mob.pos[1].floor() as i32,
            mob.pos[2].floor() as i32,
        );
        let mut best: Option<(BlockPos, i32)> = None;
        for dy in [0, -1] {
            for dx in -PERCH_RANGE..=PERCH_RANGE {
                for dz in -PERCH_RANGE..=PERCH_RANGE {
                    let pos = BlockPos::new(x + dx, y + dy, z + dz);
                    let Some(state) = self.loaded_state(pos) else {
                        continue;
                    };
                    if perch_height(state).is_none() {
                        continue;
                    }
                    let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
                    if !self.loaded_state(above).is_some_and(is_air) {
                        continue;
                    }
                    let taken = self.mobs.values().any(|m| {
                        pet(m).is_some_and(|p| {
                            p.perch == Some(pos) || p.perch_goal.is_some_and(|g| g.0 == pos)
                        })
                    });
                    let d = dx * dx + dz * dz;
                    if !taken && best.is_none_or(|(_, b)| d < b) {
                        best = Some((pos, d));
                    }
                }
            }
        }
        best.map(|(pos, _)| pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;
    use tokio::sync::mpsc;

    const OWNER: i32 = 7;

    fn world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-cats-{}-{}",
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
        for cx in 0..2 {
            for cz in 0..2 {
                w.chunk(cx, cz);
            }
        }
        let (tx, _rx): (mpsc::Sender<Frame>, _) = mpsc::channel(16);
        let profile = Profile {
            uuid: 0xCA7,
            name: "Kitty".to_owned(),
            properties: Vec::new(),
        };
        w.players
            .insert(OWNER, Player::new(profile, tx, [8.5, -60.0, 8.5]));
        w
    }

    fn state(name: &str) -> u16 {
        BlockInfo::by_name(name).expect(name).default_state
    }

    fn cat(w: &mut World, pos: [f64; 3], tamed: bool) -> i32 {
        let id = next_entity_id();
        let mut mob = Mob::new(MobKind::Cat, pos, &mut w.rng);
        if tamed {
            mob.owner = Some(0xCA7);
        }
        w.mobs.insert(id, mob);
        id
    }

    /// Ticks one mob as the world would, its own part only.
    fn turn(w: &mut World, id: i32) {
        let mut mob = w.mobs.remove(&id).unwrap();
        w.tick_wolf(id, &mut mob);
        if let Some((t, _)) = mob.target {
            // Walk straight there, a step a tick.
            let d = [t[0] - mob.pos[0], t[1] - mob.pos[2]];
            let length = d[0].hypot(d[1]);
            if length > 0.0 {
                let step = length.min(0.5);
                mob.pos[0] += d[0] / length * step;
                mob.pos[2] += d[1] / length * step;
            }
        }
        w.mobs.insert(id, mob);
    }

    #[test]
    fn a_tamed_cat_sits_on_a_chest_and_keeps_it_shut() {
        let mut w = world();
        let chest = BlockPos::new(11, -60, 8);
        w.set_block(chest, state("minecraft:chest"));
        let id = cat(&mut w, [9.5, -60.0, 8.5], true);
        for _ in 0..2000 {
            turn(&mut w, id);
            if pet(&w.mobs[&id]).is_some_and(|p| p.perch.is_some()) {
                break;
            }
        }
        let mob = &w.mobs[&id];
        assert_eq!(pet(mob).unwrap().perch, Some(chest));
        assert!((mob.pos[1] - (-59.125)).abs() < 1e-6);
        assert!(on_chest(&w, chest));
        // The chest does not open.
        let state = w.block(chest);
        assert!(w.cat_keeps_shut(chest, state));
        // Its owner tells it to sit, then to stand: it comes down.
        w.use_on_wolf(OWNER, id, 36, "");
        assert!(w.mobs[&id].sitting);
        assert!(on_chest(&w, chest));
        w.use_on_wolf(OWNER, id, 36, "");
        assert!(!w.mobs[&id].sitting);
        assert!(!on_chest(&w, chest));
    }

    #[test]
    fn a_cat_lies_on_its_sleeping_owners_bed_and_brings_gifts() {
        let mut w = world();
        let head = BlockPos::new(12, -60, 8);
        let foot = BlockPos::new(11, -60, 8);
        let bed = |part: &str| {
            let s = state("minecraft:red_bed");
            blocks::with(blocks::with(s, "facing", "east"), "part", part)
        };
        w.set_block(head, bed("head"));
        w.set_block(foot, bed("foot"));
        let mut gifts = 0;
        for _ in 0..30 {
            let id = cat(&mut w, [8.5, -60.0, 10.5], true);
            w.day_time = 13_000;
            w.players.get_mut(&OWNER).unwrap().sleeping = Some(head);
            for _ in 0..100 {
                turn(&mut w, id);
            }
            let st = pet(&w.mobs[&id]).unwrap();
            assert_eq!(st.lying, Some(head));
            assert!(st.lying_at_night);
            // Morning: the owner wakes.
            w.day_time = 24_000;
            w.players.get_mut(&OWNER).unwrap().sleeping = None;
            let before = w.items.len();
            turn(&mut w, id);
            assert_eq!(pet(&w.mobs[&id]).unwrap().lying, None);
            gifts += usize::from(w.items.len() > before);
            w.mobs.remove(&id);
        }
        // Seven times in ten.
        assert!((12..=29).contains(&gifts), "{gifts} gifts");
        // Waking in the middle of the night brings none.
        let id = cat(&mut w, [8.5, -60.0, 10.5], true);
        w.day_time = 13_000;
        w.players.get_mut(&OWNER).unwrap().sleeping = Some(head);
        for _ in 0..100 {
            turn(&mut w, id);
        }
        w.players.get_mut(&OWNER).unwrap().sleeping = None;
        let before = w.items.len();
        turn(&mut w, id);
        assert_eq!(w.items.len(), before);
    }

    #[test]
    fn a_cat_on_another_floor_is_not_pulled_onto_the_bed() {
        let mut w = world();
        let head = BlockPos::new(12, -56, 8);
        let foot = BlockPos::new(11, -56, 8);
        let bed = |part: &str| {
            let s = state("minecraft:red_bed");
            blocks::with(blocks::with(s, "facing", "east"), "part", part)
        };
        for x in 8..15 {
            for z in 5..12 {
                w.set_block(BlockPos::new(x, -57, z), block::STONE);
            }
        }
        w.set_block(head, bed("head"));
        w.set_block(foot, bed("foot"));
        w.day_time = 13_000;
        w.players.get_mut(&OWNER).unwrap().sleeping = Some(head);
        // Right below the bed, a storey down.
        let id = cat(&mut w, [11.5, -60.0, 8.5], true);
        for _ in 0..(BED_WALK + 50) {
            turn(&mut w, id);
            assert_eq!(w.mobs[&id].pos[1], -60.0);
        }
        assert_eq!(pet(&w.mobs[&id]).unwrap().lying, None);
        // It gave the bed up, so another cat may have it.
        let other = cat(&mut w, [9.5, -56.0, 8.5], true);
        for _ in 0..20 {
            turn(&mut w, other);
        }
        assert_eq!(pet(&w.mobs[&other]).unwrap().lying, Some(head));
    }

    #[test]
    fn a_scared_or_tempted_stray_cat_drops_its_prey() {
        let mut w = world();
        let id = cat(&mut w, [16.5, -60.0, 8.5], false);
        let rabbit = next_entity_id();
        let r = Mob::new(MobKind::Rabbit, [18.5, -60.0, 8.5], &mut w.rng);
        w.mobs.insert(rabbit, r);
        let m = w.mobs.get_mut(&id).unwrap();
        m.prey = Some(rabbit);
        m.panic = 20;
        turn(&mut w, id);
        assert_eq!(w.mobs[&id].prey, None);
        let cod = ItemInfo::id_of("minecraft:cod").unwrap();
        w.players.get_mut(&OWNER).unwrap().inventory.slots[36] = Stack::new(cod, 1);
        let m = w.mobs.get_mut(&id).unwrap();
        m.prey = Some(rabbit);
        m.panic = 0;
        turn(&mut w, id);
        assert_eq!(w.mobs[&id].prey, None);
    }

    #[test]
    fn creepers_and_phantoms_keep_away_from_cats() {
        let mut w = world();
        let id = cat(&mut w, [8.5, -60.0, 8.5], false);
        list_scarers(&mut w);
        let mut creeper = Mob::new(MobKind::Creeper, [11.5, -60.0, 8.5], &mut w.rng);
        assert!(keeps_away(&mut w, &mut creeper));
        let (t, _) = creeper.target.unwrap();
        assert!(t[0] > 11.5, "runs away from the cat");
        // Hissing already, it goes on.
        creeper.fuse = Some(3);
        assert!(!keeps_away(&mut w, &mut creeper));
        let mut far = Mob::new(MobKind::Creeper, [20.5, -60.0, 8.5], &mut w.rng);
        assert!(!keeps_away(&mut w, &mut far));
        let mut phantom = Mob::new(MobKind::Phantom, [8.5, -50.0, 18.5], &mut w.rng);
        phantom.hunting = Some(OWNER);
        assert!(keeps_away(&mut w, &mut phantom));
        assert_eq!(phantom.hunting, None);
        assert!(phantom.fly_goal.unwrap()[2] > 18.5);
        // The cat hissed at it, and will not again at once.
        assert_eq!(pet(&w.mobs[&id]).unwrap().hiss_after, w.tick + HISS_REST);
    }

    #[test]
    fn a_stray_cat_bolts_when_the_fish_holder_turns() {
        let mut w = world();
        let id = cat(&mut w, [11.5, -60.0, 8.5], false);
        let cod = ItemInfo::id_of("minecraft:cod").unwrap();
        w.players.get_mut(&OWNER).unwrap().inventory.slots[36] = Stack::new(cod, 1);
        turn(&mut w, id);
        assert_eq!(w.mobs[&id].panic, 0, "a still player is fine");
        turn(&mut w, id);
        assert_eq!(w.mobs[&id].panic, 0);
        w.players.get_mut(&OWNER).unwrap().yaw += 30.0;
        turn(&mut w, id);
        assert!(w.mobs[&id].panic > 0, "a quick turn scares it");
    }

    #[test]
    fn stray_cats_hunt_rabbits() {
        let mut w = world();
        let id = cat(&mut w, [8.5, -60.0, 12.5], false);
        let rabbit = next_entity_id();
        let r = Mob::new(MobKind::Rabbit, [10.5, -60.0, 12.5], &mut w.rng);
        w.mobs.insert(rabbit, r);
        for _ in 0..200 {
            turn(&mut w, id);
            if w.mobs[&id].prey.is_some() {
                break;
            }
        }
        assert_eq!(w.mobs[&id].prey, Some(rabbit));
    }
}
