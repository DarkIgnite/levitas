use levitas_world::hash::HashMap;

use levitas_protocol::BlockPos;
use levitas_registry::{block, BlockInfo};

use super::place::{place, wall_variant, PlaceContext};
use super::*;

/// A tiny world: stone below y = 0, air above, plus whatever a test sets.
struct World(HashMap<BlockPos, u16>);

impl World {
    fn new() -> Self {
        World(HashMap::default())
    }

    fn get(&self, pos: BlockPos) -> u16 {
        self.0
            .get(&pos)
            .copied()
            .unwrap_or(if pos.y < 0 { block::STONE } else { block::AIR })
    }

    fn set(&mut self, pos: BlockPos, state: u16) {
        self.0.insert(pos, state);
    }

    /// Places `block` like a player would and stores the result.
    fn place(&mut self, block: u16, ctx: PlaceContext) -> Option<Vec<(BlockPos, u16)>> {
        let snapshot = World(self.0.clone());
        let placed = place(block, &ctx, &mut |p| snapshot.get(p))?;
        for &(pos, state) in &placed {
            self.set(pos, state);
        }
        Some(placed)
    }

    /// Re-evaluates the block at `pos` as if a neighbour changed.
    fn update(&mut self, pos: BlockPos) -> u16 {
        let snapshot = World(self.0.clone());
        let state = updated(self.get(pos), pos, &mut |p| snapshot.get(p));
        self.set(pos, state);
        state
    }
}

fn state(name: &str) -> u16 {
    BlockInfo::by_name(name).unwrap().default_state
}

fn pos(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

/// Clicking the top of the block below `(x, 0, z)`, looking with this yaw.
fn on_ground(x: i32, z: i32, yaw: f32) -> PlaceContext {
    PlaceContext {
        clicked: pos(x, -1, z),
        face: Dir::Up,
        cursor: [0.5, 1.0, 0.5],
        yaw,
        pitch: 30.0,
        sneaking: false,
    }
}

/// Clicking the `face` side of the block at `clicked`, `cursor_y` high.
fn on_side(clicked: BlockPos, face: Dir, cursor_y: f32, yaw: f32) -> PlaceContext {
    PlaceContext {
        clicked,
        face,
        cursor: [0.5, cursor_y, 0.5],
        yaw,
        pitch: 0.0,
        sneaking: false,
    }
}

const NORTH_YAW: f32 = 180.0;
const EAST_YAW: f32 = 270.0;

#[test]
fn directions() {
    assert_eq!(Dir::from_yaw(0.0), Dir::South);
    assert_eq!(Dir::from_yaw(90.0), Dir::West);
    assert_eq!(Dir::from_yaw(-90.0), Dir::East);
    assert_eq!(Dir::from_yaw(181.0), Dir::North);
    assert_eq!(Dir::North.clockwise(), Dir::East);
    assert_eq!(Dir::from_look(0.0, 80.0), Dir::Down);
}

#[test]
fn furnaces_face_the_player_and_stairs_face_away() {
    let mut w = World::new();
    let placed = w
        .place(state("minecraft:furnace"), on_ground(0, 0, NORTH_YAW))
        .unwrap();
    assert_eq!(prop(placed[0].1, "facing"), Some("south"));
    let placed = w
        .place(state("minecraft:oak_stairs"), on_ground(2, 0, NORTH_YAW))
        .unwrap();
    assert_eq!(prop(placed[0].1, "facing"), Some("north"));
    assert_eq!(prop(placed[0].1, "half"), Some("bottom"));
}

#[test]
fn upside_down_stairs_and_top_slabs_from_high_side_clicks() {
    let mut w = World::new();
    w.set(pos(0, 0, 0), block::STONE);
    let ctx = on_side(pos(0, 0, 0), Dir::East, 0.8, NORTH_YAW);
    let stairs = w.place(state("minecraft:oak_stairs"), ctx).unwrap()[0].1;
    assert_eq!(prop(stairs, "half"), Some("top"));
    let ctx = on_side(pos(0, 0, 0), Dir::West, 0.8, NORTH_YAW);
    let slab = w.place(state("minecraft:oak_slab"), ctx).unwrap()[0].1;
    assert_eq!(prop(slab, "type"), Some("top"));
}

#[test]
fn slabs_merge_into_double_slabs() {
    let mut w = World::new();
    w.place(state("minecraft:oak_slab"), on_ground(0, 0, 0.0))
        .unwrap();
    // Clicking the top of the bottom slab fills it up.
    let ctx = PlaceContext {
        clicked: pos(0, 0, 0),
        face: Dir::Up,
        cursor: [0.5, 0.5, 0.5],
        yaw: 0.0,
        pitch: 60.0,
        sneaking: false,
    };
    let placed = w.place(state("minecraft:oak_slab"), ctx).unwrap();
    assert_eq!(placed[0].0, pos(0, 0, 0));
    assert_eq!(prop(placed[0].1, "type"), Some("double"));
    // A different slab does not merge; it goes on top.
    let placed = w.place(state("minecraft:stone_slab"), ctx).unwrap();
    assert_eq!(placed[0].0, pos(0, 1, 0));
}

#[test]
fn logs_follow_the_clicked_face() {
    let mut w = World::new();
    w.set(pos(0, 0, 0), block::STONE);
    let log = state("minecraft:oak_log");
    assert_eq!(
        prop(
            w.place(log, on_side(pos(0, 0, 0), Dir::East, 0.5, 0.0))
                .unwrap()[0]
                .1,
            "axis"
        ),
        Some("x")
    );
    assert_eq!(
        prop(
            w.place(log, on_side(pos(0, 0, 0), Dir::North, 0.5, 0.0))
                .unwrap()[0]
                .1,
            "axis"
        ),
        Some("z")
    );
    assert_eq!(
        prop(w.place(log, on_ground(5, 5, 0.0)).unwrap()[0].1, "axis"),
        Some("y")
    );
}

#[test]
fn torches_stand_or_hang_on_walls() {
    let mut w = World::new();
    w.set(pos(0, 0, 0), block::STONE);
    let torch = state("minecraft:torch");
    let standing = w.place(torch, on_ground(3, 3, 0.0)).unwrap()[0].1;
    assert_eq!(name(standing), "minecraft:torch");
    let wall = w
        .place(torch, on_side(pos(0, 0, 0), Dir::South, 0.5, 0.0))
        .unwrap()[0]
        .1;
    assert_eq!(name(wall), "minecraft:wall_torch");
    assert_eq!(prop(wall, "facing"), Some("south"));
    // Not under a block, and not in mid-air.
    assert!(w
        .place(torch, on_side(pos(0, 0, 0), Dir::Down, 0.0, 0.0))
        .is_none());
    assert_eq!(
        wall_variant(state("minecraft:oak_sign")).map(name),
        Some("minecraft:oak_wall_sign")
    );
    assert_eq!(
        wall_variant(state("minecraft:white_banner")).map(name),
        Some("minecraft:white_wall_banner")
    );
    assert_eq!(wall_variant(block::STONE), None);
}

#[test]
fn torches_fit_on_fence_posts() {
    let mut w = World::new();
    w.place(state("minecraft:oak_fence"), on_ground(0, 0, 0.0))
        .unwrap();
    let ctx = PlaceContext {
        clicked: pos(0, 0, 0),
        face: Dir::Up,
        cursor: [0.5, 1.0, 0.5],
        yaw: 0.0,
        pitch: 60.0,
        sneaking: false,
    };
    assert!(w.place(state("minecraft:torch"), ctx).is_some());
}

#[test]
fn doors_take_two_blocks_and_hinge_next_to_each_other() {
    let mut w = World::new();
    let door = state("minecraft:oak_door");
    let placed = w.place(door, on_ground(0, 0, NORTH_YAW)).unwrap();
    assert_eq!(placed.len(), 2);
    assert_eq!(
        placed[1],
        (pos(0, 1, 0), with(placed[0].1, "half", "upper"))
    );
    assert_eq!(prop(placed[0].1, "facing"), Some("north"));
    let first_hinge = prop(placed[0].1, "hinge").unwrap();
    // A door on the other side of the first one hinges the opposite way: a double door.
    let neighbor_x = if first_hinge == "left" { 1 } else { -1 };
    let second = w.place(door, on_ground(neighbor_x, 0, NORTH_YAW)).unwrap()[0].1;
    assert_ne!(prop(second, "hinge"), Some(first_hinge));
    // No room under a ceiling.
    w.set(pos(5, 1, 5), block::STONE);
    assert!(w.place(door, on_ground(5, 5, NORTH_YAW)).is_none());
}

#[test]
fn beds_take_two_blocks() {
    let mut w = World::new();
    let placed = w
        .place(state("minecraft:red_bed"), on_ground(0, 0, EAST_YAW))
        .unwrap();
    assert_eq!(placed.len(), 2);
    assert_eq!(prop(placed[0].1, "part"), Some("foot"));
    assert_eq!(placed[1].0, pos(1, 0, 0));
    assert_eq!(prop(placed[1].1, "part"), Some("head"));
}

#[test]
fn fences_connect_to_fences_and_solid_blocks() {
    let mut w = World::new();
    let fence = state("minecraft:oak_fence");
    w.place(fence, on_ground(0, 0, 0.0)).unwrap();
    w.set(pos(-1, 0, 0), block::STONE);
    w.set(pos(0, 0, -1), state("minecraft:oak_leaves"));
    let second = w.place(fence, on_ground(1, 0, 0.0)).unwrap()[0].1;
    assert_eq!(prop(second, "west"), Some("true"));
    let first = w.update(pos(0, 0, 0));
    assert_eq!(prop(first, "east"), Some("true"), "joins the new fence");
    assert_eq!(prop(first, "west"), Some("true"), "joins stone");
    assert_eq!(prop(first, "north"), Some("false"), "not leaves");
}

#[test]
fn stairs_form_corners() {
    let mut w = World::new();
    let stairs = state("minecraft:oak_stairs");
    // Stairs facing north with stairs facing east in front of them: an outer corner.
    w.place(stairs, on_ground(0, -1, EAST_YAW)).unwrap();
    let corner = w.place(stairs, on_ground(0, 0, NORTH_YAW)).unwrap()[0].1;
    assert_eq!(prop(corner, "shape"), Some("outer_right"));
}

#[test]
fn chests_pair_up_unless_sneaking() {
    let mut w = World::new();
    let chest = state("minecraft:chest");
    let first = w.place(chest, on_ground(0, 0, NORTH_YAW)).unwrap()[0].1;
    assert_eq!(prop(first, "type"), Some("single"));
    let second = w.place(chest, on_ground(1, 0, NORTH_YAW)).unwrap()[0].1;
    assert_ne!(prop(second, "type"), Some("single"));
    let first = w.update(pos(0, 0, 0));
    assert_ne!(prop(first, "type"), Some("single"));
    assert_eq!(chest_partner(first, pos(0, 0, 0)), Some(pos(1, 0, 0)));
    assert_eq!(chest_partner(second, pos(1, 0, 0)), Some(pos(0, 0, 0)));
    let mut sneak = on_ground(-1, 0, NORTH_YAW);
    sneak.sneaking = true;
    assert_eq!(
        prop(w.place(chest, sneak).unwrap()[0].1, "type"),
        Some("single")
    );
    // Breaking one half leaves the other single.
    w.set(pos(1, 0, 0), block::AIR);
    assert_eq!(prop(w.update(pos(0, 0, 0)), "type"), Some("single"));
}

#[test]
fn unsupported_blocks_pop_off() {
    let mut w = World::new();
    w.set(pos(0, 0, 0), block::STONE);
    w.place(
        state("minecraft:torch"),
        on_side(pos(0, 0, 0), Dir::East, 0.5, 0.0),
    )
    .unwrap();
    w.place(state("minecraft:oak_door"), on_ground(5, 0, 0.0))
        .unwrap();
    w.place(state("minecraft:poppy"), on_ground(8, 0, 0.0));
    w.set(pos(0, 0, 0), block::AIR);
    assert_eq!(w.update(pos(1, 0, 0)), block::AIR, "wall torch falls off");
    w.set(pos(5, 0, 0), block::AIR);
    assert_eq!(
        w.update(pos(5, 1, 0)),
        block::AIR,
        "upper door half goes with the lower"
    );
    // Flowers need soil: stone below is not enough.
    assert!(w
        .place(state("minecraft:poppy"), on_ground(9, 0, 0.0))
        .is_none());
}

#[test]
fn buttons_and_pistons() {
    let mut w = World::new();
    w.set(pos(0, 0, 0), block::STONE);
    let button = w
        .place(
            state("minecraft:stone_button"),
            on_side(pos(0, 0, 0), Dir::West, 0.5, 0.0),
        )
        .unwrap()[0]
        .1;
    assert_eq!(
        (prop(button, "face"), prop(button, "facing")),
        (Some("wall"), Some("west"))
    );
    let floor = w
        .place(state("minecraft:stone_button"), on_ground(4, 4, NORTH_YAW))
        .unwrap()[0]
        .1;
    assert_eq!(
        (prop(floor, "face"), prop(floor, "facing")),
        (Some("floor"), Some("north"))
    );
    let mut look_down = on_ground(6, 6, 0.0);
    look_down.pitch = 80.0;
    let piston = w.place(state("minecraft:piston"), look_down).unwrap()[0].1;
    assert_eq!(prop(piston, "facing"), Some("up"));
}

#[test]
fn gravity_blocks_recognized() {
    assert!(is_gravity_block(state("minecraft:sand")));
    assert!(is_gravity_block(state("minecraft:red_sand")));
    assert!(is_gravity_block(state("minecraft:gravel")));
    assert!(is_gravity_block(state("minecraft:suspicious_sand")));
    assert!(is_gravity_block(state("minecraft:suspicious_gravel")));
    assert!(is_gravity_block(state("minecraft:white_concrete_powder")));
    assert!(is_gravity_block(state("minecraft:black_concrete_powder")));
    assert!(is_gravity_block(state("minecraft:anvil")));
    assert!(is_gravity_block(state("minecraft:chipped_anvil")));
    assert!(is_gravity_block(state("minecraft:damaged_anvil")));
    assert!(is_gravity_block(state("minecraft:dragon_egg")));

    assert!(!is_gravity_block(block::STONE));
    assert!(!is_gravity_block(block::DIRT));
    assert!(!is_gravity_block(block::AIR));
}

#[test]
fn concrete_powder_hardens_on_water_contact() {
    let mut w = World::new();
    let powder = state("minecraft:red_concrete_powder");
    let concrete = state("minecraft:red_concrete");
    let water = state("minecraft:water");

    // Without water, powder stays powder.
    let p1 = pos(1, 1, 1);
    w.set(p1, powder);
    assert_eq!(w.update(p1), powder);

    // With water on the side, powder hardens.
    w.set(pos(2, 1, 1), water);
    assert_eq!(w.update(p1), concrete);

    // With water on top, powder hardens.
    let p2 = pos(5, 1, 5);
    w.set(p2, powder);
    w.set(pos(5, 2, 5), water);
    assert_eq!(w.update(p2), concrete);
}

#[test]
fn pointed_dripstone_orientation_and_support() {
    let mut w = World::new();
    let stone = block::STONE;
    let stalactite = with(
        state("minecraft:pointed_dripstone"),
        "vertical_direction",
        "down",
    );
    let stalagmite = with(
        state("minecraft:pointed_dripstone"),
        "vertical_direction",
        "up",
    );

    assert!(is_stalactite(stalactite));
    assert!(!is_stalactite(stalagmite));
    assert!(is_stalagmite(stalagmite));
    assert!(!is_stalagmite(stalactite));

    // Stalagmite on stone floor survives, pops when floor removed.
    let floor = pos(0, 0, 0);
    let drip_pos = pos(0, 1, 0);
    w.set(floor, stone);
    w.set(drip_pos, stalagmite);
    assert_eq!(w.update(drip_pos), stalagmite);
    w.set(floor, block::AIR);
    assert_eq!(w.update(drip_pos), block::AIR);

    // Stalactite hanging from stone ceiling is supported.
    let ceiling = pos(3, 3, 3);
    let hang_pos = pos(3, 2, 3);
    w.set(ceiling, stone);
    w.set(hang_pos, stalactite);
    assert!(stalactite_supported(hang_pos, &mut |q| w.get(q)));
    w.set(ceiling, block::AIR);
    assert!(!stalactite_supported(hang_pos, &mut |q| w.get(q)));
}

#[test]
fn blocks_new_in_26_3_place_and_hold_on_like_their_kin() {
    let mut w = World::new();
    // Straw beds take two blocks like any bed.
    let straw = w
        .place(state("minecraft:straw_bed"), on_ground(0, 0, EAST_YAW))
        .unwrap();
    assert_eq!(straw.len(), 2);
    assert!(is_bed(straw[0].1) && is_straw_bed(straw[1].1));
    assert!(!is_straw_bed(state("minecraft:red_bed")));

    // A red shrub grows on soil, not on bare stone.
    let shrub = state("minecraft:red_shrub");
    assert!(w.place(shrub, on_ground(5, 5, 0.0)).is_none());
    w.set(pos(6, -1, 6), state("minecraft:grass_block"));
    assert!(w.place(shrub, on_ground(6, 6, 0.0)).is_some());
    // Grass is no longer in 26.3's `dirt` tag; flowers and saplings still grow on it.
    w.set(pos(7, -1, 7), state("minecraft:grass_block"));
    assert!(w
        .place(state("minecraft:poppy"), on_ground(7, 7, 0.0))
        .is_some());
    w.set(pos(8, -1, 8), state("minecraft:podzol"));
    assert!(w
        .place(state("minecraft:poplar_sapling"), on_ground(8, 8, 0.0))
        .is_some());

    // A shelf mushroom sticks out of the side of a full block and falls off without it.
    w.set(pos(10, 0, 0), block::STONE);
    let mushroom = state("minecraft:shelf_mushroom");
    let placed = w
        .place(mushroom, on_side(pos(10, 0, 0), Dir::South, 0.5, 0.0))
        .unwrap()[0];
    assert_eq!(placed.0, pos(10, 0, 1));
    assert_eq!(prop(placed.1, "facing"), Some("south"));
    assert!(
        w.place(mushroom, on_ground(12, 12, 0.0)).is_none(),
        "not on top of blocks"
    );
    w.set(pos(10, 0, 0), block::AIR);
    assert!(is_air(w.update(pos(10, 0, 1))));

    // Sulfur spikes hang from ceilings and stand on floors, like dripstone.
    let spike = state("minecraft:sulfur_spike");
    w.set(pos(20, 3, 0), block::STONE);
    let hanging = w
        .place(spike, on_side(pos(20, 3, 0), Dir::Down, 0.0, 0.0))
        .unwrap()[0]
        .1;
    assert!(is_stalactite(hanging));
    let standing = w.place(spike, on_ground(22, 0, 0.0)).unwrap()[0].1;
    assert!(is_stalagmite(standing));
    // A column of spikes thins towards its tip.
    w.set(pos(24, 5, 0), block::STONE);
    for y in (1..5).rev() {
        let below = pos(24, y + 1, 0);
        let placed = w.place(spike, on_side(below, Dir::Down, 0.0, 0.0)).unwrap();
        for (p, s) in placed {
            w.set(p, s);
        }
        for yy in y..5 {
            let p = pos(24, yy, 0);
            let s = w.update(p);
            w.set(p, s);
        }
    }
    let thick = |w: &mut World, y: i32| prop(w.update(pos(24, y, 0)), "thickness").unwrap();
    assert_eq!(thick(&mut w, 1), "tip");
    assert_eq!(thick(&mut w, 2), "frustum");
    assert_eq!(thick(&mut w, 3), "middle");
    assert_eq!(thick(&mut w, 4), "base");
    // Only dripstone makes a fall onto it worse.
    assert!(!is_sharp_stalagmite(standing));
    assert!(is_sharp_stalagmite(with(
        state("minecraft:pointed_dripstone"),
        "vertical_direction",
        "up"
    )));
}

#[test]
fn dry_grass_grows_on_sand_and_terracotta() {
    let grass = levitas_registry::BlockInfo::by_name("minecraft:short_dry_grass")
        .unwrap()
        .default_state;
    for ground in ["minecraft:sand", "minecraft:terracotta", "minecraft:dirt"] {
        let below = levitas_registry::BlockInfo::by_name(ground)
            .unwrap()
            .default_state;
        let pos = BlockPos::new(0, 64, 0);
        let mut get = |p: BlockPos| if p.y == 63 { below } else { block::AIR };
        assert!(can_survive(grass, pos, &mut get), "{ground}");
    }
}

#[test]
fn walls_rise_under_what_covers_them() {
    let mut w = World::new();
    let wall = state("minecraft:cobblestone_wall");
    for x in 0..3 {
        w.set(pos(x, 0, 0), wall);
    }
    for x in 0..3 {
        w.update(pos(x, 0, 0));
    }
    // A straight run has no post and low sides.
    let mid = w.update(pos(1, 0, 0));
    assert_eq!(prop(mid, "up"), Some("false"));
    assert_eq!(prop(mid, "east"), Some("low"));
    // A full block on top makes the sides tall, the run stays post-free.
    w.set(pos(1, 1, 0), block::STONE);
    let mid = w.update(pos(1, 0, 0));
    assert_eq!(prop(mid, "east"), Some("tall"));
    assert_eq!(prop(mid, "up"), Some("false"));
    // A torch on top brings the post back.
    w.set(pos(1, 1, 0), state("minecraft:torch"));
    let mid = w.update(pos(1, 0, 0));
    assert_eq!(prop(mid, "up"), Some("true"));
    assert_eq!(prop(mid, "east"), Some("low"));
}

#[test]
fn bells_stand_hang_from_ceilings_and_walls() {
    let mut w = World::new();
    let bell = state("minecraft:bell");
    // On the floor, facing away from the player (looking south, it faces north).
    let floor = w.place(bell, on_ground(0, 0, 0.0)).unwrap()[0].1;
    assert_eq!(prop(floor, "attachment"), Some("floor"));
    assert_eq!(prop(floor, "facing"), Some("north"));
    // Under a block.
    w.set(pos(10, 3, 0), block::STONE);
    let ceiling = w
        .place(bell, on_side(pos(10, 3, 0), Dir::Down, 0.0, 0.0))
        .unwrap()[0]
        .1;
    assert_eq!(prop(ceiling, "attachment"), Some("ceiling"));
    // On a wall, facing away from it; between two walls, held by both.
    w.set(pos(12, 1, 0), block::STONE);
    let single = w
        .place(bell, on_side(pos(12, 1, 0), Dir::East, 0.5, 90.0))
        .unwrap()[0]
        .1;
    assert_eq!(prop(single, "attachment"), Some("single_wall"));
    assert_eq!(prop(single, "facing"), Some("east"));
    w.set(pos(13, 1, 0), block::AIR);
    w.set(pos(14, 1, 0), block::STONE);
    let double = w
        .place(bell, on_side(pos(12, 1, 0), Dir::East, 0.5, 90.0))
        .unwrap()[0]
        .1;
    assert_eq!(prop(double, "attachment"), Some("double_wall"));
    // Its wall gone, a single wall bell drops.
    w.set(pos(13, 1, 0), single);
    w.set(pos(14, 1, 0), block::AIR);
    w.set(pos(12, 1, 0), block::AIR);
    assert!(is_air(w.update(pos(13, 1, 0))));
    // Pistons break bells and cocoa pods; flowing water bursts cocoa.
    assert!(matches!(piston::reaction(bell), piston::Reaction::Destroy));
    assert!(matches!(
        piston::reaction(state("minecraft:cocoa")),
        piston::Reaction::Destroy
    ));
    assert!(fluid::can_hold_fluid(state("minecraft:cocoa")));
}

#[test]
fn hanging_signs_hang_like_vanilla_ones() {
    let mut w = World::new();
    let sign = state("minecraft:oak_hanging_sign");
    // Under a full block: straight chains, four directions.
    w.set(pos(0, 3, 0), block::STONE);
    let straight = w
        .place(sign, on_side(pos(0, 3, 0), Dir::Down, 0.0, 30.0))
        .unwrap()[0]
        .1;
    assert_eq!(prop(straight, "attached"), Some("false"));
    let r: i32 = prop(straight, "rotation").unwrap().parse().unwrap();
    assert_eq!(r % 4, 0);
    // Under a chain: the chains meet, sixteen directions.
    w.set(pos(2, 3, 0), state("minecraft:iron_chain"));
    let pointed = w
        .place(sign, on_side(pos(2, 3, 0), Dir::Down, 0.0, 30.0))
        .unwrap()[0]
        .1;
    assert_eq!(prop(pointed, "attached"), Some("true"));
    // Nothing above: it drops.
    w.set(pos(2, 3, 0), block::AIR);
    assert!(is_air(w.update(pos(2, 2, 0))));
    // On a wall: it sticks out, facing along the wall, and keeps its bracket after.
    w.set(pos(5, 1, 0), block::STONE);
    let placed = w
        .place(sign, on_side(pos(5, 1, 0), Dir::East, 0.5, 90.0))
        .unwrap()[0];
    assert!(name(placed.1).ends_with("_wall_hanging_sign"));
    let facing = prop(placed.1, "facing").unwrap();
    assert!(facing == "north" || facing == "south", "{facing}");
    w.set(pos(5, 1, 0), block::AIR);
    assert!(!is_air(w.update(placed.0)));
    // Not on the side of a chain.
    w.set(pos(8, 1, 0), state("minecraft:iron_chain"));
    assert!(w
        .place(sign, on_side(pos(8, 1, 0), Dir::East, 0.5, 90.0))
        .is_none());
}

#[test]
fn blocks_placed_into_still_water_are_waterlogged() {
    let mut w = World::new();
    w.set(pos(0, 0, 0), block::WATER);
    let slab = w
        .place(state("minecraft:oak_slab"), on_ground(0, 0, NORTH_YAW))
        .unwrap()[0]
        .1;
    assert_eq!(prop(slab, "waterlogged"), Some("true"));
    // Flowing water is washed out instead.
    w.set(pos(2, 0, 0), with(block::WATER, "level", "3"));
    let fence = w
        .place(state("minecraft:oak_fence"), on_ground(2, 0, NORTH_YAW))
        .unwrap()[0]
        .1;
    assert_eq!(prop(fence, "waterlogged"), Some("false"));
}
