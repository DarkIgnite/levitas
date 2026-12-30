//! Whom an angry mob is angry at, while that player is not in its sight, and how both are
//! saved, following the Minecraft Wiki (Entity format, "Angerable"; Java Edition 25w41a):
//! wolves, bees, endermen, iron golems and zombified piglins keep `anger_end_time` (the
//! game time their anger ends at, a long) and `angry_at` (the UUID of whom they are angry
//! at, four ints).
//!
//! While its target is away (out of sight, logged out, or in another dimension) the mob
//! stays angry, and goes after them again if they come back in time.

use levitas_nbt::Compound;

use super::mobs::{Mob, MobKind};
use super::saved_entities::{uuid_ints, uuid_of};
use super::*;

/// Where the module keeps whom mobs wait for in `World::kin_state`.
const STATE_KEY: &str = "anger";
/// The longest anger read back, in ticks (a save may hold any time).
const MOST: i64 = 24_000;

/// A mob whose target is not in its sight.
struct Grudge {
    /// The mob's UUID.
    mob: u128,
    /// The player's.
    at: u128,
}

type Grudges = HashMap<i32, Grudge>;

fn grudges(w: &World) -> Option<&Grudges> {
    w.kin_state.get(STATE_KEY).and_then(|s| s.downcast_ref())
}

fn grudges_mut(w: &mut World) -> &mut Grudges {
    w.kin_state
        .entry(STATE_KEY)
        .or_insert_with(|| Box::new(Grudges::new()))
        .downcast_mut()
        .expect("only this module stores it")
}

fn angerable(kind: MobKind) -> bool {
    use MobKind::*;
    matches!(kind, Bee | Enderman | IronGolem | Wolf | ZombifiedPiglin)
}

/// How far such a mob notices whom it is angry at.
fn sight(kind: MobKind) -> f64 {
    match kind {
        MobKind::Bee => 48.0,
        MobKind::Wolf => 20.0,
        MobKind::IronGolem => 16.0,
        other => other.follow_range(),
    }
}

/// Whether the mob waits for the player it is angry at (and leaves others alone).
pub(super) fn waiting(w: &World, id: i32) -> bool {
    grudges(w).is_some_and(|g| g.contains_key(&id))
}

/// The mob loses sight of `player`, whom it is angry at: remembered, unless they are dead
/// or out of its reach for good.
pub(super) fn lost_sight(w: &mut World, id: i32, mob: &Mob, player: Option<i32>) {
    let Some(at) = player
        .and_then(|p| w.players.get(&p))
        .filter(|p| p.alive && p.survival())
        .map(|p| p.profile.uuid)
    else {
        return;
    };
    if mob.anger > 0 && angerable(mob.kind) {
        grudges_mut(w).insert(id, Grudge { mob: mob.uuid, at });
    }
}

/// A player leaves this dimension: those angry at them do not forget it.
pub(super) fn player_leaves(w: &mut World, player: i32) {
    let Some(at) = w
        .players
        .get(&player)
        .filter(|p| p.alive)
        .map(|p| p.profile.uuid)
    else {
        return;
    };
    let mut angry = Vec::new();
    for (&id, m) in &mut w.mobs {
        if m.anger > 0 && m.hunting == Some(player) && angerable(m.kind) {
            m.hunting = None;
            angry.push((id, Grudge { mob: m.uuid, at }));
        }
    }
    if !angry.is_empty() {
        grudges_mut(w).extend(angry);
    }
}

/// Once a tick: those waiting for someone go after them once they see them again. Only
/// the mobs with a grudge are looked at.
pub(super) fn tick(w: &mut World) {
    if grudges(w).is_none_or(HashMap::is_empty) {
        return;
    }
    let mut left = std::mem::take(grudges_mut(w));
    left.retain(|id, grudge| {
        let Some(m) = w.mobs.get_mut(id) else {
            return false;
        };
        if !m.alive() || m.anger == 0 || m.hunting.is_some() {
            return false;
        }
        let range = sight(m.kind);
        let found = w.players.iter().find(|(_, p)| {
            p.profile.uuid == grudge.at
                && p.alive
                && p.survival()
                && (p.pos[0] - m.pos[0]).hypot(p.pos[2] - m.pos[2]) <= range
        });
        m.hunting = found.map(|(&pid, _)| pid);
        m.hunting.is_none()
    });
    *grudges_mut(w) = left;
}

/// Saves how long the mob stays angry and at whom.
pub(super) fn save(w: &World, mob: &Mob, nbt: &mut Compound) {
    if mob.anger == 0 || !angerable(mob.kind) {
        return;
    }
    nbt.insert("anger_end_time", w.tick as i64 + i64::from(mob.anger));
    let at = mob
        .hunting
        .and_then(|p| w.players.get(&p))
        .map(|p| p.profile.uuid)
        .or_else(|| {
            grudges(w)?
                .values()
                .find(|g| g.mob == mob.uuid)
                .map(|g| g.at)
        });
    if let Some(at) = at {
        nbt.insert("angry_at", uuid_ints(at));
    }
}

/// Reads back what [`save`] wrote for the mob just loaded as `id`.
pub(super) fn load(w: &mut World, id: i32, nbt: &Compound) {
    let now = w.tick as i64;
    let Some(m) = w.mobs.get_mut(&id).filter(|m| angerable(m.kind)) else {
        return;
    };
    if let Some(end) = nbt.int("anger_end_time") {
        m.anger = end.saturating_sub(now).clamp(0, MOST) as u32;
    }
    let mob = m.uuid;
    if m.anger == 0 {
        return;
    }
    if let Some(at) = nbt.int_array("angry_at").and_then(uuid_of) {
        grudges_mut(w).insert(id, Grudge { mob, at });
    }
}
