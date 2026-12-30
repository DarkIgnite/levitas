//! Players fighting with spears, following the Minecraft Wiki (Spear, Lunge):
//! - A jab strikes everything from 2 to 4.5 blocks away (6.5 in creative) along the
//!   player's view, each thing's box an eighth of a block wider than it is, through plants
//!   and cobwebs but not through solid blocks. It has to recharge in full first, and is
//!   never critical, sweeping or a sprint hit.
//! - Lunge throws the player forwards on every jab, for four exhaustion a level and a
//!   point of wear: not on a mount, gliding, in water or with fewer than 7 hunger points.
//! - Lowered (using the item, in either hand), the spear strikes whatever it runs into
//!   for 1 damage and the material's multiplier for each block a second the two move
//!   towards each other, the same thing at most once in ten ticks. Its three stages are
//!   those of `spears.rs`, with the speeds the items give. The attack charge does not
//!   matter, nor do strength and weakness; in the off hand enchantments do nothing.
//!
//! Clients report where they are, not how fast they go, so a player's speed is the length
//! of their latest step. Vanilla has the ten ticks start over once something is in reach
//! even if it was not hurt (MC-310858); here only a strike counts, as steps arrive unevenly.
//!
//! The wiki does not say how much a strike wears the spear: here a point for each jab that
//! hits something, and for each tick a charge does.

use levitas_registry::Kinetic;

use super::combat::Target;
use super::spears::{away_of, dot, enters_at, Blow, Body, AGAIN, TICKS_A_SECOND};
use super::*;
use crate::enchanting::Enchantments;

/// The nearest and farthest a player's spear strikes.
const NEAR: f64 = 2.0;
const FAR: f64 = 4.5;
const FAR_CREATIVE: f64 = 6.5;
/// How many ticks early a jab may come: the client's clock runs a little ahead.
const EARLY: f64 = 2.0;
/// The damage of a charge on top of what its speed adds: a bare hand's.
const HAND_DAMAGE: f32 = 1.0;
/// Lunge's push in blocks a tick, and its exhaustion, for each level.
pub(super) const LUNGE_PUSH: f64 = 0.458;
const LUNGE_EXHAUSTION: f32 = 4.0;
const LUNGE_FOOD: i32 = 7;
/// A step counts as a player's speed for this many ticks; a longer one is a teleport.
const STEP_TICKS: u64 = 3;
const LONGEST_STEP: f64 = 6.0;
const SPECTATOR: u8 = 3;
const STAB: i32 = 2;
const ENTITY_EVENT_SPEAR_HIT: i8 = 2;
const ENTITY_EVENT_OFFHAND_BREAK: i8 = 48;

/// A spear a player holds lowered.
pub struct Lowered {
    hand: i32,
    item: i32,
    since: u64,
    /// What it struck lately, and when.
    struck: Vec<(i32, u64)>,
    shown: u64,
}

fn spear(p: &Player, hand: i32) -> Option<Kinetic> {
    let stack = p.inventory.slots[p.hand_slot(hand)];
    if stack.is_empty() {
        return None;
    }
    ItemInfo::get(stack.item)?.kinetic
}

/// Whether the player's main hand holds a spear, which only strikes by jabs and charges.
pub(super) fn holds_spear(p: &Player) -> bool {
    spear(p, 0).is_some()
}

fn reach(p: &Player) -> (f64, f64) {
    let creative = p.mode == GAME_MODE_CREATIVE;
    (NEAR, if creative { FAR_CREATIVE } else { FAR })
}

/// The player, or what they steer, went from `before` to where they are now.
pub(super) fn stepped(w: &mut World, id: i32, before: [f64; 3]) {
    let tick = w.tick;
    if let Some(p) = w.players.get_mut(&id) {
        let step: [f64; 3] = std::array::from_fn(|i| p.pos[i] - before[i]);
        if step != [0.0; 3] {
            let teleported = dot(step, step) > LONGEST_STEP * LONGEST_STEP;
            p.step = (if teleported { [0.0; 3] } else { step }, tick);
        }
    }
}

/// How a player moves, in blocks a tick.
fn velocity(w: &World, id: i32) -> [f64; 3] {
    let Some(p) = w.players.get(&id) else {
        return [0.0; 3];
    };
    if let Some(cart) = p.riding.and_then(|v| w.carts.get(&v)) {
        return cart.vel;
    }
    // In the back seat one goes as fast as whoever steers.
    let steers = p
        .riding
        .and_then(|v| w.boats.get(&v)?.rider)
        .and_then(|r| w.players.get(&r))
        .unwrap_or(p);
    if w.tick < steers.step.1 + STEP_TICKS {
        steers.step.0
    } else {
        [0.0; 3]
    }
}

/// The players and mobs in the way of a player's spear, nearest first, with how fast they
/// move: not the player, what they ride, nor who rides with them.
fn in_the_way(w: &World, id: i32) -> Vec<(f64, Target, [f64; 3])> {
    let p = &w.players[&id];
    let (from, dir, _) = p.eye_ray();
    let (near, far) = reach(p);
    let along = |b: &Body| {
        let d = enters_at(b, from, dir);
        let point = std::array::from_fn(|i| from[i] + dir[i] * d);
        ((near..=far).contains(&d) && w.line_of_sight(from, point)).then_some(d)
    };
    let ride = p.riding;
    let vel = |pid: i32| velocity(w, pid);
    let mut found = Vec::new();
    // The widest mobs are 16 blocks across.
    let close = |at: [f64; 3]| (0..3).all(|i| (at[i] - from[i]).abs() < far + 17.0);
    for (&other, o) in &w.players {
        if other == id || (ride.is_some() && o.riding == ride) || !o.survival() || !close(o.pos) {
            continue;
        }
        let body = super::spears::body_of(w, &vel, other);
        if let Some((d, b)) = body.and_then(|b| Some((along(&b)?, b))) {
            found.push((d, Target::Player(other), b.vel));
        }
    }
    for (&other, m) in &w.mobs {
        if !close(m.pos) {
            continue;
        }
        let with = |v: i32| ride == Some(v);
        if with(other)
            || m.vehicle.is_some_and(with)
            || super::jockeys::mount_of(m).is_some_and(with)
        {
            continue;
        }
        let body = super::spears::body_of(w, &vel, other);
        if let Some((d, b)) = body.and_then(|b| Some((along(&b)?, b))) {
            found.push((d, Target::Mob(other), b.vel));
        }
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found
}

/// The other things a jab strikes: boats, minecarts, armour stands, pictures and frames,
/// fireballs and shulker bullets.
fn things_in_the_way(w: &World, id: i32) -> Vec<i32> {
    let p = &w.players[&id];
    let (from, dir, _) = p.eye_ray();
    let (near, far) = reach(p);
    let hit = |pos: [f64; 3], half: f64, height: f64| {
        let d = enters_at(&Body::still(pos, half, height), from, dir);
        // Things on walls touch the block behind them: stop just short of it.
        let point = std::array::from_fn(|i| from[i] + dir[i] * (d - 0.05));
        (near..=far).contains(&d) && w.line_of_sight(from, point)
    };
    let centred = |c: [f64; 3], half: f64| hit([c[0], c[1] - half, c[2]], half, half * 2.0);
    let boats = w.boats.iter().filter(|(_, b)| hit(b.pos, 0.6875, 0.5625));
    let carts = w.carts.iter().filter(|(_, c)| hit(c.pos, 0.49, 0.7));
    let stands = w
        .armor_stands
        .iter()
        .filter(|(_, s)| hit(s.pos, 0.25, 1.975));
    let hanging = w
        .hanging
        .iter()
        .filter(|(_, h)| h.cells().iter().any(|&c| centred(middle(c), 0.4)));
    let fireballs = w.fireballs.iter().filter(|(_, f)| centred(f.pos(), 0.5));
    let bullets = w.bullets.iter().filter(|(_, b)| centred(b.pos(), 0.16));
    boats
        .map(|(&i, _)| i)
        .chain(carts.map(|(&i, _)| i))
        .chain(stands.map(|(&i, _)| i))
        .chain(hanging.map(|(&i, _)| i))
        .chain(fireballs.map(|(&i, _)| i))
        .chain(bullets.map(|(&i, _)| i))
        .filter(|&i| p.riding != Some(i))
        .collect()
}

fn middle(b: BlockPos) -> [f64; 3] {
    [b.x, b.y, b.z].map(|v| f64::from(v) + 0.5)
}

/// A player jabs with the spear in their main hand.
pub(super) fn jab(w: &mut World, id: i32) {
    let tick = w.tick;
    let Some(p) = w.players.get(&id) else {
        return;
    };
    let stack = p.inventory.slots[p.hand_slot(0)];
    let Some(info) = ItemInfo::get(stack.item).filter(|_| holds_spear(p)) else {
        return;
    };
    let k = info.kinetic.expect("a spear");
    let cooldown = 20.0 / f64::from(info.attack_speed);
    let waited = tick.saturating_sub(p.attack_reset) as f64;
    if !p.alive || p.mode == SPECTATOR || p.lowered.is_some() || waited + EARLY < cooldown {
        return;
    }
    let base = (info.attack_damage + p.attack_bonus()).max(0.0);
    let (from, dir, _) = p.eye_ray();
    let (near, far) = reach(p);
    let (at, away) = (p.pos, away_of(dir));
    let enchants = stack.enchants;
    let push = 0.4 + 0.5 * f64::from(enchants.level_of("minecraft:knockback"));
    let targets = in_the_way(w, id);
    let things = things_in_the_way(w, id);

    let p = w.players.get_mut(&id).expect("player exists");
    p.attack_reset = tick;
    w.broadcast(
        Writer::packet(clientbound::SWING_ANIMATION)
            .varint(id)
            .varint(0)
            .varint(STAB)
            .varint(cooldown.round() as i32),
        Some(id),
    );
    w.play_sound_at(k.jab_sound, at, 1.0, 1.0, None);
    let mut hit = false;
    for (_, target, _) in targets {
        let damage = base + w.enchant_damage(&enchants, target);
        if w.hit_target(target, damage, id, away, push, true) {
            hit = true;
            w.sets_alight(target, &enchants);
        }
    }
    for thing in things {
        hit |= w.hit_thing(id, thing);
    }
    let steps = ((far - near) / 0.25) as usize;
    let fight = (0..=steps)
        .map(|n| near + n as f64 * 0.25)
        .map(|d| std::array::from_fn(|i| from[i] + dir[i] * d))
        .take_while(|&point| w.line_of_sight(from, point))
        .collect::<Vec<[f64; 3]>>();
    hit |= fight
        .into_iter()
        .any(|point| w.dragon_or_crystal_at(point, base));
    super::spears::push_tnt(w, &mut Vec::new(), (near, far), from, dir, away);
    if hit {
        if let Some(p) = w.players.get_mut(&id) {
            p.exhaustion += 0.1;
        }
        w.play_sound_at(k.hit_sound, at, 1.0, 1.0, None);
        wear(w, id, 0);
    }
    lunge(w, id, &enchants, dir);
}

/// A point of wear for the spear in `hand`.
fn wear(w: &mut World, id: i32, hand: i32) {
    let Some(p) = w.players.get(&id).filter(|p| p.survival()) else {
        return;
    };
    let event = if hand == 0 {
        ENTITY_EVENT_MAINHAND_BREAK
    } else {
        ENTITY_EVENT_OFFHAND_BREAK
    };
    w.damage_item(id, p.hand_slot(hand), 1, event);
}

/// Lunge throws the player forwards.
fn lunge(w: &mut World, id: i32, enchants: &Enchantments, dir: [f64; 3]) {
    let level = enchants.level_of("minecraft:lunge");
    let Some(p) = w.players.get(&id).filter(|p| level > 0 && p.alive) else {
        return;
    };
    let fed = p.mode == GAME_MODE_CREATIVE || p.food >= LUNGE_FOOD;
    if !fed || p.riding.is_some() || p.gliding || w.in_water(p.pos) {
        return;
    }
    let (at, on_ground) = (p.pos, p.on_ground);
    // The client sets its speed to what it is told: what it has, and the push. Looking up
    // or down loses the part of the push that goes that way.
    let own = velocity(w, id);
    let push = LUNGE_PUSH * f64::from(level);
    let up = if on_ground { 0.0 } else { own[1] };
    w.push_player(id, [own[0] + dir[0] * push, up, own[2] + dir[2] * push]);
    if let Some(p) = w.players.get_mut(&id).filter(|p| p.survival()) {
        p.exhaustion += LUNGE_EXHAUSTION * level as f32;
    }
    let sound = format!("minecraft:item.spear.lunge_{}", level.clamp(1, 3));
    w.play_sound_at(&sound, at, 1.0, 1.0, None);
    wear(w, id, 0);
}

/// Lowers the spear in `hand` for a charge. Returns whether there is one.
pub(super) fn lower(w: &mut World, id: i32, hand: i32) -> bool {
    let tick = w.tick;
    let Some(p) = w.players.get_mut(&id) else {
        return false;
    };
    let Some(k) = spear(p, hand) else {
        return false;
    };
    if p.alive && p.mode != SPECTATOR && p.lowered.is_none() {
        let at = p.pos;
        p.lowered = Some(Box::new(Lowered {
            hand,
            item: p.inventory.slots[p.hand_slot(hand)].item,
            since: tick,
            struck: Vec::new(),
            shown: 0,
        }));
        let packet = super::shields::living_flags(id, flags(hand));
        w.broadcast(packet, Some(id));
        w.play_sound_at(k.sound, at, 1.0, 1.0, None);
    }
    true
}

fn flags(hand: i32) -> u8 {
    use super::shields::{HAND_ACTIVE, OFFHAND_ACTIVE};
    HAND_ACTIVE | if hand == 1 { OFFHAND_ACTIVE } else { 0 }
}

/// Raises a lowered spear again.
pub(super) fn raise(w: &mut World, id: i32) {
    if w.players
        .get_mut(&id)
        .is_some_and(|p| p.lowered.take().is_some())
    {
        w.broadcast(super::shields::living_flags(id, 0), Some(id));
    }
}

/// The player holds another slot: a spear in the main hand goes up.
pub(super) fn switched(w: &mut World, id: i32) {
    let main = |l: &Lowered| l.hand == 0;
    if w.players
        .get(&id)
        .is_some_and(|p| p.lowered.as_deref().is_some_and(main))
    {
        raise(w, id);
    }
}

/// Lowered spears strike what they run into.
pub(super) fn tick(w: &mut World) {
    let charging: Vec<i32> = w
        .players
        .iter()
        .filter(|(_, p)| p.lowered.is_some())
        .map(|(&id, _)| id)
        .collect();
    for id in charging {
        let p = w.players.get_mut(&id).expect("listed above");
        let mut l = p.lowered.take().expect("listed above");
        let holds = p.inventory.slots[p.hand_slot(l.hand)].item == l.item;
        let k = spear(p, l.hand).filter(|_| holds && p.alive && p.mode != SPECTATOR);
        let Some(k) = k else {
            w.broadcast(super::shields::living_flags(id, 0), Some(id));
            continue;
        };
        if let Some(t) = (w.tick - l.since).checked_sub(u64::from(k.delay)) {
            strike(w, id, &mut l, k, t as u32);
        }
        // Thorns may have killed them.
        if let Some(p) = w.players.get_mut(&id).filter(|p| p.alive) {
            p.lowered = Some(l);
        }
    }
}

fn strike(w: &mut World, id: i32, l: &mut Lowered, k: Kinetic, t: u32) {
    if t > k.damage.ticks {
        return;
    }
    let now = w.tick;
    l.struck.retain(|&(_, when)| now < when + AGAIN);
    let p = &w.players[&id];
    let (from, dir, _) = p.eye_ray();
    let (range, at, slot) = (reach(p), p.pos, p.hand_slot(l.hand));
    let enchants = if l.hand == 0 {
        p.inventory.slots[slot].enchants
    } else {
        Enchantments::NONE
    };
    let away = away_of(dir);
    let pace = dot(velocity(w, id), dir) * TICKS_A_SECOND;
    let works = |limit: levitas_registry::KineticLimit, speed: f64| {
        t <= limit.ticks && speed >= limit.speed
    };
    let (pushes, throws) = (works(k.knockback, pace), works(k.dismount, pace));
    let mut hit = false;
    for (_, target, vel) in in_the_way(w, id) {
        let (Target::Player(victim) | Target::Mob(victim)) = target;
        let speed = pace - dot(vel, dir) * TICKS_A_SECOND;
        let hurts = works(k.damage, speed);
        if !(hurts || pushes || throws) || l.struck.iter().any(|&(s, _)| s == victim) {
            continue;
        }
        l.struck.push((victim, now));
        let damage = HAND_DAMAGE + (speed * f64::from(k.damage_multiplier)).floor() as f32;
        let blow = Blow {
            by: id,
            kind: None,
            from: at,
            enchants,
            damage: hurts.then_some(damage),
            pushes,
            throws,
            away,
        };
        hit |= super::spears::land(w, victim, &blow);
    }
    if pushes {
        hit |= super::spears::push_tnt(w, &mut l.struck, range, from, dir, away);
    }
    if !hit {
        return;
    }
    wear(w, id, l.hand);
    if now >= l.shown + AGAIN {
        l.shown = now;
        w.play_sound_at(k.hit_sound, at, 1.0, 1.0, None);
        w.broadcast(super::entity_event(id, ENTITY_EVENT_SPEAR_HIT), None);
    }
}

#[cfg(test)]
mod tests {
    use super::super::mobs::{Mob, MobKind};
    use super::*;

    const GROUND: f64 = -60.0;

    fn flat_world() -> World {
        let dir = std::env::temp_dir().join(format!(
            "levitas-player-spears-{}-{}",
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
        w.mobs.clear();
        w.tick = 1000;
        w
    }

    /// A player at the origin looking south, a spear in `hand`.
    fn join(w: &mut World, name: &str, at: [f64; 3]) -> (i32, mpsc::Receiver<Frame>) {
        let (out, frames) = mpsc::channel(100_000);
        let id = next_entity_id();
        let profile = crate::connection::Profile {
            name: name.to_owned(),
            uuid: id as u128,
            properties: Vec::new(),
        };
        w.players.insert(id, Player::new(profile, out, at));
        (id, frames)
    }

    fn arm(w: &mut World, id: i32, hand: i32, spear: &str, enchants: &[(&str, u32)]) {
        let item = ItemInfo::id_of(&format!("minecraft:{spear}")).expect("a spear");
        let mut stack = Stack::new(item, 1);
        for &(name, level) in enchants {
            let id = crate::enchanting::enchantment_id(name).expect("an enchantment");
            stack.enchants.set(id, level);
        }
        let p = w.players.get_mut(&id).unwrap();
        let slot = p.hand_slot(hand);
        p.inventory.slots[slot] = stack;
    }

    fn zombie(w: &mut World, at: [f64; 3]) -> i32 {
        let mut mob = Mob::new(MobKind::Zombie, at, &mut w.rng);
        mob.age = 0;
        mob.gear = None;
        let id = next_entity_id();
        w.mobs.insert(id, mob);
        id
    }

    fn health(w: &World, id: i32) -> f32 {
        w.mobs[&id].health
    }

    /// The player walks `step` a tick towards south for `ticks` ticks.
    fn walk(w: &mut World, id: i32, step: f64, ticks: usize) {
        for _ in 0..ticks {
            w.tick += 1;
            let before = w.players[&id].pos;
            w.players.get_mut(&id).unwrap().pos[2] += step;
            stepped(w, id, before);
            tick(w);
        }
    }

    fn wear_of(w: &World, id: i32, hand: i32) -> i32 {
        let p = &w.players[&id];
        p.inventory.slots[p.hand_slot(hand)].damage
    }

    #[test]
    fn a_jab_strikes_all_in_line_from_two_to_four_and_a_half_blocks() {
        let mut w = flat_world();
        let (alice, _f) = join(&mut w, "Alice", [0.5, GROUND, 0.5]);
        arm(&mut w, alice, 0, "iron_spear", &[]);
        let near = zombie(&mut w, [0.5, GROUND, 2.5]); // starts 1.575 away
        let first = zombie(&mut w, [0.5, GROUND, 3.5]);
        let second = zombie(&mut w, [0.5, GROUND, 4.9]);
        let far = zombie(&mut w, [0.5, GROUND, 5.6]); // starts 4.675 away
        let beside = zombie(&mut w, [1.7, GROUND, 3.5]);
        jab(&mut w, alice);
        for missed in [near, far, beside] {
            assert_eq!(health(&w, missed), 20.0);
        }
        // Iron's 3, less what two points of armour take.
        for hit in [first, second] {
            assert!((2.5..=3.0).contains(&(20.0 - health(&w, hit))));
        }
        assert_eq!(wear_of(&w, alice, 0), 1, "one point for the whole jab");

        // No jab until it has recharged, then as hard as before.
        let before = health(&w, first);
        w.mobs.get_mut(&first).unwrap().hurt_ticks = 0;
        w.tick += 10;
        jab(&mut w, alice);
        assert_eq!(health(&w, first), before);
        w.tick += 10;
        jab(&mut w, alice);
        assert!(health(&w, first) < before - 2.0);

        // In creative it reaches further.
        w.players.get_mut(&alice).unwrap().mode = GAME_MODE_CREATIVE;
        w.tick += 30;
        jab(&mut w, alice);
        assert!(health(&w, far) < 20.0);
    }

    #[test]
    fn the_client_asks_for_a_jab_and_attack_does_nothing() {
        let mut w = flat_world();
        let (alice, _f) = join(&mut w, "Alice", [0.5, GROUND, 0.5]);
        arm(&mut w, alice, 0, "iron_spear", &[]);
        let z = zombie(&mut w, [0.5, GROUND, 3.5]);
        w.attack(alice, z);
        assert_eq!(health(&w, z), 20.0);
        w.dig(alice, 7, BlockPos::new(0, 0, 0), 0);
        assert!(health(&w, z) < 20.0);
    }

    #[test]
    fn walls_stop_a_jab_and_cobwebs_do_not() {
        let mut w = flat_world();
        let (alice, _f) = join(&mut w, "Alice", [0.5, GROUND, 0.5]);
        arm(&mut w, alice, 0, "iron_spear", &[]);
        let z = zombie(&mut w, [0.5, GROUND, 4.0]);
        let between = BlockPos::new(0, -59, 2);
        w.set_block(between, block::STONE);
        jab(&mut w, alice);
        assert_eq!(health(&w, z), 20.0);
        w.set_block(between, block::COBWEB);
        w.tick += 30;
        jab(&mut w, alice);
        assert!(health(&w, z) < 20.0);
    }

    #[test]
    fn a_charge_hurts_by_speed_and_only_when_fast_enough() {
        // Sprinting (5.612 blocks a second), as the wiki's table has it.
        for (spear, damage) in [("wooden_spear", 4.0), ("iron_spear", 6.0)] {
            let mut w = flat_world();
            let (alice, _f) = join(&mut w, "Alice", [0.5, GROUND, -7.5]);
            let (bob, _g) = join(&mut w, "Bob", [0.5, GROUND, 0.5]);
            arm(&mut w, alice, 0, spear, &[]);
            assert!(lower(&mut w, alice, 0));
            walk(&mut w, alice, 0.2806, 20);
            let lost = 20.0 - w.players[&bob].health;
            assert_eq!(lost, damage, "{spear}");
            assert_eq!(wear_of(&w, alice, 0), 1);
        }
        // Walking (4.317) is too slow, and so is the first moment after lowering it.
        for (step, ticks) in [(0.2158, 28), (0.5, 11)] {
            let mut w = flat_world();
            let (alice, _f) = join(&mut w, "Alice", [0.5, GROUND, -7.0]);
            let (bob, _g) = join(&mut w, "Bob", [0.5, GROUND, 0.5]);
            arm(&mut w, alice, 0, "iron_spear", &[]);
            lower(&mut w, alice, 0);
            walk(&mut w, alice, step, ticks);
            assert_eq!(w.players[&bob].health, 20.0);
        }
    }

    #[test]
    fn a_charge_in_the_off_hand_works_without_enchantments() {
        for (hand, extra) in [(0, 3.0), (1, 0.0)] {
            let mut w = flat_world();
            let (alice, _f) = join(&mut w, "Alice", [0.5, GROUND, -7.5]);
            let (bob, _g) = join(&mut w, "Bob", [0.5, GROUND, 0.5]);
            arm(
                &mut w,
                alice,
                hand,
                "iron_spear",
                &[("minecraft:sharpness", 5)],
            );
            assert!(w.players[&bob].alive);
            w.use_item(alice, hand, 0);
            assert!(w.players[&alice].lowered.is_some());
            walk(&mut w, alice, 0.2806, 20);
            assert_eq!(w.players[&bob].health, 14.0 - extra);
            assert_eq!(wear_of(&w, alice, hand), 1);
        }
    }

    #[test]
    fn a_fast_charge_throws_riders_off() {
        for (step, thrown) in [(0.6, true), (0.4, false)] {
            let mut w = flat_world();
            let (alice, _f) = join(&mut w, "Alice", [0.5, GROUND, -8.5]);
            let (bob, _g) = join(&mut w, "Bob", [0.5, GROUND, 3.5]);
            let boat = super::super::boats::Boat::new(
                "minecraft:oak_boat",
                [0.5, GROUND, 3.5],
                0.0,
                &mut w.rng,
            );
            let boat_id = next_entity_id();
            w.boats.insert(boat_id, boat);
            w.boats.get_mut(&boat_id).unwrap().rider = Some(bob);
            w.players.get_mut(&bob).unwrap().riding = Some(boat_id);
            arm(&mut w, alice, 0, "iron_spear", &[]);
            lower(&mut w, alice, 0);
            for _ in 0..40 {
                walk(&mut w, alice, step, 1);
                if w.players[&bob].health < 20.0 {
                    break;
                }
            }
            assert!(w.players[&bob].health < 20.0, "it hits at any rate");
            assert_eq!(w.players[&bob].riding.is_none(), thrown);
        }
    }

    #[test]
    fn letting_go_switching_or_losing_the_spear_ends_a_charge() {
        let mut w = flat_world();
        let (alice, _f) = join(&mut w, "Alice", [0.5, GROUND, 0.5]);
        let lowered = |w: &World| w.players[&alice].lowered.is_some();
        arm(&mut w, alice, 0, "iron_spear", &[]);
        lower(&mut w, alice, 0);
        w.dig(alice, RELEASE_USE_ITEM, BlockPos::new(0, 0, 0), 0);
        assert!(!lowered(&w));
        lower(&mut w, alice, 0);
        w.handle(Event::HeldSlot { id: alice, slot: 3 });
        assert!(!lowered(&w));
        w.players.get_mut(&alice).unwrap().held = 0;
        lower(&mut w, alice, 0);
        let p = w.players.get_mut(&alice).unwrap();
        let slot = p.hand_slot(0);
        p.inventory.slots[slot] = Stack::EMPTY;
        tick(&mut w);
        assert!(!lowered(&w));
    }

    #[test]
    fn lunge_costs_food_and_wear_and_needs_both_feet_free() {
        let mut w = flat_world();
        let (alice, mut frames) = join(&mut w, "Alice", [0.5, GROUND, 0.5]);
        arm(&mut w, alice, 0, "iron_spear", &[("minecraft:lunge", 2)]);
        let mut pushed = |w: &mut World| {
            w.tick += 40;
            while frames.try_recv().is_ok() {}
            jab(w, alice);
            let expected = Writer::packet(clientbound::SET_ENTITY_MOTION)
                .varint(alice)
                .lp_vec3([0.0, 0.0, 0.916]);
            let expected = frame(expected);
            std::iter::from_fn(|| frames.try_recv().ok()).any(|f| f == expected)
        };
        assert!(pushed(&mut w));
        assert_eq!(w.players[&alice].exhaustion, 8.0);
        assert_eq!(wear_of(&w, alice, 0), 1);

        w.players.get_mut(&alice).unwrap().food = 6;
        assert!(!pushed(&mut w), "too hungry");
        w.players.get_mut(&alice).unwrap().food = 7;
        w.players.get_mut(&alice).unwrap().gliding = true;
        assert!(!pushed(&mut w), "gliding");
        w.players.get_mut(&alice).unwrap().gliding = false;
        w.set_block(BlockPos::new(0, -60, 0), block::WATER);
        assert!(!pushed(&mut w), "in water");
        assert_eq!(wear_of(&w, alice, 0), 1);
    }

    #[test]
    fn a_jab_breaks_boats_and_pushes_tnt_out_of_the_way() {
        let mut w = flat_world();
        let (alice, _f) = join(&mut w, "Alice", [0.5, GROUND, 0.5]);
        // Looking a little down.
        w.players.get_mut(&alice).unwrap().pitch = 24.0;
        arm(&mut w, alice, 0, "netherite_spear", &[]);
        let boat = super::super::boats::Boat::new(
            "minecraft:oak_boat",
            [0.5, GROUND, 4.0],
            0.0,
            &mut w.rng,
        );
        let id = next_entity_id();
        w.boats.insert(id, boat);
        jab(&mut w, alice);
        assert!(!w.boats.contains_key(&id));

        w.prime_tnt(BlockPos::new(0, -60, 3), 80);
        let tnt = *w.tnt.keys().next().unwrap();
        let still = w.tnt[&tnt].velocity();
        w.tick += 30;
        jab(&mut w, alice);
        let pushed = w.tnt[&tnt].velocity();
        assert!(pushed[2] > still[2] + 0.3 && pushed[1] == still[1]);
    }

    #[test]
    fn a_death_by_spear_is_told_as_one() {
        let mut w = flat_world();
        let (alice, mut frames) = join(&mut w, "Alice", [0.5, GROUND, 0.5]);
        let (bob, _g) = join(&mut w, "Bob", [0.5, GROUND, 3.5]);
        arm(&mut w, alice, 0, "iron_spear", &[]);
        w.players.get_mut(&bob).unwrap().health = 1.0;
        jab(&mut w, alice);
        assert!(!w.players[&bob].alive);
        let told = b"Bob was speared by Alice";
        assert!(std::iter::from_fn(|| frames.try_recv().ok())
            .any(|f| f.windows(told.len()).any(|part| part == told)));
    }

    #[test]
    fn the_hands_change_places() {
        let mut w = flat_world();
        let (alice, _f) = join(&mut w, "Alice", [0.5, GROUND, 0.5]);
        arm(&mut w, alice, 0, "iron_spear", &[]);
        lower(&mut w, alice, 0);
        w.dig(alice, SWAP_HANDS, BlockPos::new(0, 0, 0), 0);
        let p = &w.players[&alice];
        assert!(p.lowered.is_none() && spear(p, 1).is_some() && !holds_spear(p));
        w.dig(alice, SWAP_HANDS, BlockPos::new(0, 0, 0), 0);
        assert!(holds_spear(&w.players[&alice]));
    }
}
