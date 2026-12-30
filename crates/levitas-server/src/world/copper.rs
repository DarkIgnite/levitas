//! Copper blocks weathering, following the Minecraft Wiki (Oxidation, Waxing, Lightning,
//! Dispenser pages):
//! - Unwaxed copper blocks (blocks, cut copper, stairs, slabs, chiseled copper, grates,
//!   bulbs, doors, trapdoors, bars, chains, lanterns, lightning rods, chests, statues)
//!   go from unaffected to exposed, weathered and oxidized on random ticks: 64 in 1125
//!   ticks look at the unwaxed copper within four blocks (taxicab), where any less
//!   oxidized block holds this one back and more oxidized ones make it likelier.
//! - An axe takes the wax off, or else one stage; honeycomb (used by a player or fired
//!   by a dispenser) waxes a block of any stage. On doors and trapdoors a player has to
//!   sneak, or they open; a shield in the off hand goes before the axe unless sneaking.
//! - Lightning striking unwaxed copper cleans that block fully, and then walks three to
//!   five times over up to eight copper blocks around it, taking one stage off each.
//! - Both halves of a door change together, as do those of a large chest. The lower half
//!   of a door gets its random ticks, so a door ages at the pace of one block.
//!
//! What copper chests and statues do when used is in `copper_golems.rs`.

use std::sync::LazyLock;

use levitas_registry::{item_has_tag, STATE_BLOCK};

use super::advancements::Trigger;
use super::copper_golems::{split_copper, stage_prefix, OXIDIZED};
use super::*;
use crate::blocks::{self, prop};
use crate::inventory::OFFHAND;

/// Level events for the particles (and the waxing sound).
const LEVEL_EVENT_ELECTRIC_SPARK: i32 = 3002;
/// Data of the electric spark event: sparks over the block's faces. 0 to 2 would draw
/// them along an axis instead, as for a lightning rod.
const SPARK_ON_FACES: i32 = -1;
const LEVEL_EVENT_WAX_ON: i32 = 3003;
const LEVEL_EVENT_WAX_OFF: i32 = 3004;
const LEVEL_EVENT_SCRAPE: i32 = 3005;
const ENTITY_EVENT_OFFHAND_BREAK: i8 = 48;
/// Chance that a random tick looks at whether the block oxidizes at all.
const PRE_OXIDATION: f64 = 64.0 / 1125.0;
/// How far other copper blocks count, in taxicab distance.
const REACH: i32 = 4;
/// Blocks looked at around each step of lightning's walks.
const LOOKS: u32 = 10;

/// What copper block a block is: waxed or not, and its oxidation stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Copper {
    waxed: bool,
    stage: u8,
}

/// The kind of every block, by block id, as names are too slow for random ticks.
static KINDS: LazyLock<Vec<Option<Copper>>> = LazyLock::new(|| {
    let mut kinds: Vec<Option<Copper>> = Vec::new();
    for (state, &id) in STATE_BLOCK.iter().enumerate() {
        let id = usize::from(id);
        if id >= kinds.len() {
            kinds.resize(id + 1, None);
        }
        let first = state == 0 || STATE_BLOCK[state - 1] != STATE_BLOCK[state];
        if first {
            kinds[id] = by_name(blocks::name(state as u16));
        }
    }
    kinds
});

fn by_name(name: &str) -> Option<Copper> {
    let (waxed, stage, base) = split_copper(name);
    // Copper that oxidizes has waxed forms; ore, raw copper and torches do not.
    BlockInfo::by_name(&variant_name(base, true, 1))?;
    Some(Copper { waxed, stage })
}

/// The name of a copper block. The full block is `copper_block`, but `exposed_copper`.
fn variant_name(base: &str, waxed: bool, stage: u8) -> String {
    let base = match (base, stage) {
        ("copper", 0) => "copper_block",
        ("copper_block", 1..) => "copper",
        _ => base,
    };
    let wax = if waxed { "waxed_" } else { "" };
    format!("minecraft:{wax}{}{base}", stage_prefix(stage))
}

fn copper_of(state: u16) -> Option<Copper> {
    KINDS[usize::from(STATE_BLOCK[usize::from(state)])]
}

/// The oxidation stage of an unwaxed copper block.
pub(super) fn weathering_stage(state: u16) -> Option<u8> {
    copper_of(state).filter(|c| !c.waxed).map(|c| c.stage)
}

/// The copper block `state` with this waxing and stage, its properties kept.
fn variant(state: u16, waxed: bool, stage: u8) -> Option<u16> {
    copper_of(state)?;
    let (_, _, base) = split_copper(blocks::name(state));
    let info = BlockInfo::by_name(&variant_name(base, waxed, stage))?;
    Some(info.state_with(BlockInfo::of(state).properties_of(state)))
}

pub(super) fn ticks_randomly(state: u16) -> bool {
    weathering_stage(state).is_some_and(|stage| stage < OXIDIZED)
        && !(blocks::is_door(state) && prop(state, "half") == Some("upper"))
}

/// A random tick at `pos`. Returns whether `state` is copper that oxidizes.
pub(super) fn block_tick(w: &mut World, pos: BlockPos, state: u16) -> bool {
    if !ticks_randomly(state) {
        return false;
    }
    let stage = weathering_stage(state).expect("it ticks");
    if oxidizes_now(w, pos, stage) {
        w.set_copper(pos, state, false, stage + 1);
    }
    true
}

/// Whether a random tick moves the unwaxed copper block at `pos`, at `stage`, one stage
/// further: copper within four blocks (taxicab) that is less oxidized holds it back,
/// more oxidized copper makes it likelier.
pub(super) fn oxidizes_now(w: &mut World, pos: BlockPos, stage: u8) -> bool {
    if w.rng.f64() >= PRE_OXIDATION {
        return false; // no pre-oxidation this time
    }
    let (mut nearby, mut ahead) = (0u32, 0u32);
    for dx in -REACH..=REACH {
        for dy in -REACH..=REACH {
            for dz in -REACH..=REACH {
                let d = dx.abs() + dy.abs() + dz.abs();
                if d == 0 || d > REACH {
                    continue;
                }
                let q = BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz);
                let Some(other) = w.loaded_block(q).and_then(weathering_stage) else {
                    continue;
                };
                if other < stage {
                    return false;
                }
                nearby += 1;
                if other > stage {
                    ahead += 1;
                }
            }
        }
    }
    let c = f64::from(ahead + 1) / f64::from(nearby + 1);
    let m = if stage == 0 { 0.75 } else { 1.0 };
    w.rng.f64() < m * c * c
}

impl World {
    /// Gives the copper block at `pos` this waxing and stage, together with the other
    /// half of a door or large chest.
    fn set_copper(&mut self, pos: BlockPos, state: u16, waxed: bool, stage: u8) {
        if block_has_tag(state, "minecraft:copper_chests") {
            self.set_copper_chest(pos, state, waxed, stage);
            return;
        }
        let Some(new) = variant(state, waxed, stage) else {
            return;
        };
        let other = blocks::other_part(state, pos)
            .filter(|_| blocks::is_door(state))
            .and_then(|q| Some((q, self.loaded_block(q)?)))
            .filter(|&(_, s)| blocks::same_block(s, state))
            .and_then(|(q, s)| Some((q, variant(s, waxed, stage)?)));
        // Both halves of a door before any update, or each would find the other gone.
        self.set_block(pos, new);
        if let Some((q, s)) = other {
            self.set_block(q, s);
            self.update_neighbors(q);
        }
        self.update_neighbors(pos);
        // A rod giving off power: the pending tick was for the block it was.
        if block_has_tag(new, "minecraft:lightning_rods") && prop(new, "powered") == Some("true") {
            self.schedule(pos, new, super::weather::ROD_POWER_TICKS);
        }
    }

    /// Player `id` uses honeycomb or an axe on copper. Returns whether it did something.
    pub(super) fn use_on_copper(
        &mut self,
        id: i32,
        slot: usize,
        pos: BlockPos,
        clicked: u16,
    ) -> bool {
        let Some(Copper { waxed, stage }) = copper_of(clicked) else {
            return false;
        };
        let Some(p) = self.players.get(&id) else {
            return false;
        };
        let stack = p.inventory.slots[slot];
        let (sneaking, survival) = (p.sneaking, p.survival());
        // Doors and trapdoors open instead.
        if stack.is_empty() || (blocks::toggles(clicked) && !sneaking) {
            return false;
        }
        let shield = ItemInfo::get(p.inventory.slots[OFFHAND].item)
            .is_some_and(|i| i.name == "minecraft:shield");
        let held = ItemInfo::get(stack.item).map_or("", |i| i.name);
        if held == "minecraft:honeycomb" {
            if waxed {
                return false;
            }
            self.used_on_block(id, stack, clicked);
            self.set_copper(pos, clicked, true, stage);
            self.copper_event(LEVEL_EVENT_WAX_ON, pos, Some(id));
            if survival {
                let p = self.players.get_mut(&id).expect("player exists");
                p.inventory.take(slot, 1);
                let update = p.inventory.set_slot_packet(slot);
                self.send(id, update);
            }
            return true;
        }
        if !item_has_tag(held, "minecraft:axes") || (!waxed && stage == 0) {
            return false;
        }
        if shield && slot != OFFHAND && !sneaking {
            return false; // the shield is raised instead
        }
        let (event, sound, left) = if waxed {
            (LEVEL_EVENT_WAX_OFF, "minecraft:item.axe.wax_off", stage)
        } else {
            (LEVEL_EVENT_SCRAPE, "minecraft:item.axe.scrape", stage - 1)
        };
        self.used_on_block(id, stack, clicked);
        self.set_copper(pos, clicked, false, left);
        self.copper_event(event, pos, Some(id));
        // The player's own client shows and plays it itself.
        self.play_sound(sound, pos, Some(id));
        if survival {
            let broken = if slot == OFFHAND {
                ENTITY_EVENT_OFFHAND_BREAK
            } else {
                ENTITY_EVENT_MAINHAND_BREAK
            };
            self.damage_item(id, slot, 1, broken);
        }
        true
    }

    /// Waxes the copper in front of a dispenser. Returns whether there was any to wax.
    pub(super) fn dispense_wax(&mut self, pos: BlockPos, state: u16) -> bool {
        let Some(stage) = weathering_stage(state) else {
            return false;
        };
        self.set_copper(pos, state, true, stage);
        self.copper_event(LEVEL_EVENT_WAX_ON, pos, None);
        super::vibrations::changed(self, None, pos);
        true
    }

    /// Lightning struck the block at `pos`.
    pub(super) fn lightning_cleans(&mut self, pos: BlockPos) {
        let state = self.block(pos);
        let Some(stage) = weathering_stage(state) else {
            return;
        };
        if stage > 0 {
            self.set_copper(pos, state, false, 0);
        }
        for _ in 0..3 + self.rng.below(3) {
            let mut at = pos;
            for _ in 0..1 + self.rng.below(8) {
                let Some((next, state, stage)) = self.copper_near(at) else {
                    break;
                };
                if stage > 0 {
                    self.set_copper(next, state, false, stage - 1);
                    self.level_event(LEVEL_EVENT_ELECTRIC_SPARK, next, SPARK_ON_FACES);
                }
                at = next;
            }
        }
    }

    /// The first unwaxed copper among ten random blocks of the 3x3x3 around `at`.
    fn copper_near(&mut self, at: BlockPos) -> Option<(BlockPos, u16, u8)> {
        for _ in 0..LOOKS {
            let [x, y, z] = [at.x, at.y, at.z].map(|v| v + self.rng.below(3) as i32 - 1);
            let q = BlockPos::new(x, y, z);
            let Some(state) = self.loaded_block(q) else {
                continue;
            };
            if let Some(stage) = weathering_stage(state) {
                return Some((q, state, stage));
            }
        }
        None
    }

    /// Tells a player's advancements that `stack` was used on the block `state` (as it
    /// was before).
    pub(super) fn used_on_block(&mut self, id: i32, stack: Stack, state: u16) {
        self.advance(id, Trigger::ItemUsedOnBlock { item: stack, state });
    }

    fn copper_event(&mut self, event: i32, pos: BlockPos, except: Option<i32>) {
        self.broadcast(
            Writer::packet(clientbound::LEVEL_EVENT)
                .i32(event)
                .position(pos)
                .i32(0)
                .bool(false),
            except,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::{offset, with, Dir};
    use crate::connection::Profile;

    const SLOT: usize = 36;
    const AT: BlockPos = BlockPos { x: 4, y: -60, z: 4 };

    fn world_with_player() -> (World, i32) {
        let dir = std::env::temp_dir().join(format!(
            "levitas-copper-{}-{}",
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
        let (out, frames) = tokio::sync::mpsc::channel(100_000);
        std::mem::forget(frames);
        let alice = next_entity_id();
        let profile = Profile {
            name: "Alice".to_owned(),
            uuid: 12,
            properties: Vec::new(),
        };
        w.players
            .insert(alice, Player::new(profile, out, [1.5, -60.0, 1.5]));
        (w, alice)
    }

    fn state(name: &str) -> u16 {
        BlockInfo::by_name(&format!("minecraft:{name}"))
            .unwrap_or_else(|| panic!("{name}"))
            .default_state
    }

    fn name_at(w: &mut World, pos: BlockPos) -> &'static str {
        blocks::name(w.block(pos)).trim_start_matches("minecraft:")
    }

    fn hold(w: &mut World, id: i32, name: &str, count: i32) {
        let item = ItemInfo::id_of(&format!("minecraft:{name}")).unwrap();
        w.players.get_mut(&id).unwrap().inventory.slots[SLOT] = Stack::new(item, count);
    }

    fn click(w: &mut World, id: i32, pos: BlockPos) {
        w.use_item_on(id, 0, pos, 1, [0.5, 1.0, 0.5], 1);
    }

    /// Random ticks at `pos` until it changes (or for very long).
    fn weather(w: &mut World, pos: BlockPos) {
        let before = w.block(pos);
        for _ in 0..3_000 {
            block_tick(w, pos, before);
            if w.block(pos) != before {
                return;
            }
        }
    }

    /// Places a copper door with its lower half at `pos`.
    fn door(w: &mut World, pos: BlockPos, name: &str) {
        w.set_block(pos, with(state(name), "half", "lower"));
        let upper = offset(pos, Dir::Up);
        w.set_block(upper, with(state(name), "half", "upper"));
    }

    #[test]
    fn every_kind_of_copper_has_all_its_variants() {
        for base in [
            "copper_block",
            "chiseled_copper",
            "cut_copper",
            "cut_copper_stairs",
            "cut_copper_slab",
            "copper_grate",
            "copper_bulb",
            "copper_door",
            "copper_trapdoor",
            "copper_bars",
            "copper_chain",
            "copper_lantern",
            "copper_chest",
            "copper_golem_statue",
            "lightning_rod",
        ] {
            let fresh = state(base);
            assert!(ticks_randomly(fresh) || base == "copper_door", "{base}");
            for stage in 0..=OXIDIZED {
                let open = variant(fresh, false, stage).unwrap();
                assert_eq!(weathering_stage(open), Some(stage), "{base} {stage}");
                let waxed = variant(open, true, stage).unwrap();
                assert_eq!(copper_of(waxed), Some(Copper { waxed: true, stage }));
                assert!(!ticks_randomly(waxed));
                // And back to where it started.
                assert_eq!(variant(waxed, false, 0), Some(fresh));
            }
            assert!(!ticks_randomly(variant(fresh, false, OXIDIZED).unwrap()));
        }
        for other in ["copper_ore", "raw_copper_block", "copper_torch", "stone"] {
            assert_eq!(copper_of(state(other)), None, "{other}");
        }
    }

    #[test]
    fn copper_weathers_through_its_stages_and_keeps_its_properties() {
        let (mut w, _) = world_with_player();
        let stairs = with(state("cut_copper_stairs"), "facing", "east");
        let stairs = with(stairs, "waterlogged", "true");
        w.set_block(AT, stairs);
        for name in ["exposed", "weathered", "oxidized"] {
            weather(&mut w, AT);
            assert_eq!(name_at(&mut w, AT), format!("{name}_cut_copper_stairs"));
        }
        let s = w.block(AT);
        assert_eq!(prop(s, "facing"), Some("east"));
        assert_eq!(prop(s, "waterlogged"), Some("true"));
        assert!(!block_tick(&mut w, AT, s), "nothing after oxidized");
        // Less oxidized copper within four blocks holds a block back.
        w.set_block(AT, state("exposed_copper"));
        w.set_block(BlockPos::new(AT.x + 2, AT.y, AT.z), state("copper_block"));
        weather(&mut w, AT);
        assert_eq!(name_at(&mut w, AT), "exposed_copper");
        // Waxed copper does not.
        let waxed = state("waxed_copper_block");
        w.set_block(BlockPos::new(AT.x + 2, AT.y, AT.z), waxed);
        weather(&mut w, AT);
        assert_eq!(name_at(&mut w, AT), "weathered_copper");
    }

    #[test]
    fn doors_change_as_one() {
        let (mut w, alice) = world_with_player();
        door(&mut w, AT, "copper_door");
        let upper = offset(AT, Dir::Up);
        assert!(!ticks_randomly(w.block(upper)));
        weather(&mut w, AT);
        assert_eq!(name_at(&mut w, AT), "exposed_copper_door");
        assert_eq!(name_at(&mut w, upper), "exposed_copper_door");
        assert_eq!(prop(w.block(upper), "half"), Some("upper"));
        // Used without sneaking it opens, whatever is in the hand.
        hold(&mut w, alice, "honeycomb", 2);
        click(&mut w, alice, upper);
        assert_eq!(name_at(&mut w, AT), "exposed_copper_door");
        assert_eq!(prop(w.block(AT), "open"), Some("true"));
        w.players.get_mut(&alice).unwrap().sneaking = true;
        click(&mut w, alice, upper);
        assert_eq!(name_at(&mut w, AT), "waxed_exposed_copper_door");
        assert_eq!(name_at(&mut w, upper), "waxed_exposed_copper_door");
        assert_eq!(prop(w.block(AT), "open"), Some("true"));
    }

    #[test]
    fn axes_take_off_wax_then_patina_and_honeycomb_waxes() {
        let (mut w, alice) = world_with_player();
        w.set_block(AT, state("weathered_copper"));
        hold(&mut w, alice, "honeycomb", 2);
        click(&mut w, alice, AT);
        assert_eq!(name_at(&mut w, AT), "waxed_weathered_copper");
        click(&mut w, alice, AT);
        let slot = |w: &World| w.players[&alice].inventory.slots[SLOT];
        assert_eq!(slot(&w).count, 1, "waxed only once");
        hold(&mut w, alice, "iron_axe", 1);
        for expected in ["weathered_copper", "exposed_copper", "copper_block"] {
            click(&mut w, alice, AT);
            assert_eq!(name_at(&mut w, AT), expected);
        }
        assert_eq!(slot(&w).damage, 3);
        click(&mut w, alice, AT);
        assert_eq!(slot(&w).damage, 3, "nothing left to scrape");
    }

    #[test]
    fn a_shield_in_the_off_hand_goes_before_scraping() {
        let (mut w, alice) = world_with_player();
        w.set_block(AT, state("oxidized_copper"));
        hold(&mut w, alice, "iron_axe", 1);
        let shield = ItemInfo::id_of("minecraft:shield").unwrap();
        w.players.get_mut(&alice).unwrap().inventory.slots[OFFHAND] = Stack::new(shield, 1);
        click(&mut w, alice, AT);
        assert_eq!(name_at(&mut w, AT), "oxidized_copper");
        w.players.get_mut(&alice).unwrap().sneaking = true;
        click(&mut w, alice, AT);
        assert_eq!(name_at(&mut w, AT), "weathered_copper");
    }

    #[test]
    fn dispensers_wax_copper() {
        let (mut w, _) = world_with_player();
        let facing = with(state("dispenser"), "facing", "east");
        w.set_block(AT, facing);
        w.block_entities
            .insert(AT, BlockEntity::for_block(facing).unwrap());
        let front = offset(AT, Dir::East);
        w.set_block(front, state("exposed_copper_bulb"));
        let honeycomb = Stack::new(ItemInfo::id_of("minecraft:honeycomb").unwrap(), 2);
        w.block_entities.get_mut(&AT).unwrap().stacks_mut()[0] = honeycomb;
        w.dispense(AT, facing);
        assert_eq!(name_at(&mut w, front), "waxed_exposed_copper_bulb");
        let left = |w: &mut World| w.block_entities.get_mut(&AT).unwrap().stacks_mut()[0].count;
        assert_eq!(left(&mut w), 1);
        assert!(w.items.is_empty());
        // Already waxed: thrown out as an item.
        w.dispense(AT, facing);
        assert_eq!(left(&mut w), 0);
        assert_eq!(w.items.len(), 1);
    }

    #[test]
    fn lightning_cleans_what_it_strikes_and_copper_around() {
        let (mut w, _) = world_with_player();
        let strike = [4.5, -59.0, 4.5];
        let floor: Vec<BlockPos> = (0..9)
            .flat_map(|x| (0..9).map(move |z| BlockPos::new(x, -60, z)))
            .collect();
        for &pos in &floor {
            w.set_block(pos, state("oxidized_copper"));
        }
        w.strike_lightning(strike);
        assert_eq!(name_at(&mut w, AT), "copper_block");
        let cleaned = |w: &mut World| {
            let oxidized = state("oxidized_copper");
            floor.iter().filter(|&&p| w.block(p) != oxidized).count()
        };
        // One bolt cleans 41 blocks at most; the walks of a few reach some for sure.
        assert!((1..=41).contains(&cleaned(&mut w)));
        for _ in 0..10 {
            w.strike_lightning(strike);
        }
        assert!(cleaned(&mut w) > 1);
        // Waxed copper is left alone.
        for &pos in &floor {
            w.set_block(pos, state("waxed_oxidized_copper"));
        }
        w.strike_lightning(strike);
        assert_eq!(name_at(&mut w, AT), "waxed_oxidized_copper");
        // A struck rod is cleaned and still gives off power.
        for &pos in &floor {
            w.set_block(pos, state("oxidized_copper"));
        }
        let rod = offset(AT, Dir::Up);
        w.set_block(rod, state("exposed_lightning_rod"));
        w.strike_lightning([4.5, -58.0, 4.5]);
        assert_eq!(name_at(&mut w, rod), "lightning_rod");
        assert_eq!(prop(w.block(rod), "powered"), Some("true"));
    }

    #[test]
    fn copper_bulbs_dim_as_they_oxidize() {
        let lit = with(state("copper_bulb"), "lit", "true");
        for (stage, light) in [(0, 15), (1, 12), (2, 8), (3, 4)] {
            for waxed in [false, true] {
                let s = variant(lit, waxed, stage).unwrap();
                assert_eq!(levitas_world::lighting::emission(s), light);
            }
        }
        assert_eq!(levitas_world::lighting::emission(state("copper_bulb")), 0);
    }
}
