//! Temperature variants of cows, pigs and chickens, and the sound variants of cows,
//! pigs, chickens and wolves.
//!
//! Behaviour follows the Minecraft Wiki (Cow, Pig, Chicken, Wolf):
//! - Cows, pigs and chickens come temperate, warm or cold, by the biome they spawn in:
//!   26.3's `cow_variant`, `pig_variant` and `chicken_variant` registries give warm to
//!   `#minecraft:spawns_warm_variant_farm_animals`, cold to
//!   `#minecraft:spawns_cold_variant_farm_animals`, and temperate anywhere else. One
//!   from a spawn egg or command (or a chicken under a jockey) takes the biome it is in
//!   on its first turn. A baby takes the variant of one of its parents, whatever the
//!   biome it is bred in.
//! - Warm chickens lay brown eggs and cold chickens blue ones, and chicks hatched from a
//!   thrown egg are of the variant that lays it.
//! - A wolf pup has the coat of one of its parents.
//! - Each of these and wolves gets a random sound variant when it spawns (cows: classic
//!   or moody; pigs: big, classic or mini; chickens: classic or picky; wolves: angry,
//!   big, classic, cute, grumpy, puglin or sad, one in seven each), unrelated to its
//!   looks; a baby gets its own. The variant names the sounds it makes: babies of wolves,
//!   pigs and chickens have baby sounds whatever their variant (the registries'
//!   `baby_sounds`).
//! - Both are IDs in their registries, saved by name as vanilla does (`variant`,
//!   `sound_variant`) and sent in the mob's entity data.

use levitas_nbt::Compound;

use super::mobs::{Mob, MobKind};
use super::*;

/// A cow, pig or chicken whose variant waits for its first turn, to come from the biome
/// it is in.
pub const UNSETTLED: u8 = u8::MAX;

const TEMPERATE: &str = "minecraft:temperate";
const WARM: &str = "minecraft:warm";
const COLD: &str = "minecraft:cold";
const CLASSIC: &str = "minecraft:classic";

// Animal fields start at 18 (Ageable Mob takes 16 and 17); pigs have their boost time
// first, wolves their tame flags, owner, begging, collar, anger and coat.
const DATA_COW_VARIANT: u8 = 18;
const DATA_CHICKEN_VARIANT: u8 = 18;
const DATA_PIG_VARIANT: u8 = 19;
const DATA_WOLF_SOUND_VARIANT: u8 = 24;
const SERIALIZER_COW_VARIANT: i32 = 23;
const SERIALIZER_COW_SOUND_VARIANT: i32 = 24;
const SERIALIZER_WOLF_SOUND_VARIANT: i32 = 26;
const SERIALIZER_PIG_VARIANT: i32 = 28;
const SERIALIZER_PIG_SOUND_VARIANT: i32 = 29;
const SERIALIZER_CHICKEN_VARIANT: i32 = 30;
const SERIALIZER_CHICKEN_SOUND_VARIANT: i32 = 31;

fn has_variants(kind: MobKind) -> bool {
    matches!(kind, MobKind::Cow | MobKind::Pig | MobKind::Chicken)
}

fn variant_registry(kind: MobKind) -> Option<&'static SyncedRegistry> {
    SyncedRegistry::get(match kind {
        MobKind::Cow => "minecraft:cow_variant",
        MobKind::Pig => "minecraft:pig_variant",
        MobKind::Chicken => "minecraft:chicken_variant",
        _ => return None,
    })
}

fn sound_registry(kind: MobKind) -> Option<&'static SyncedRegistry> {
    SyncedRegistry::get(match kind {
        MobKind::Cow => "minecraft:cow_sound_variant",
        MobKind::Pig => "minecraft:pig_sound_variant",
        MobKind::Chicken => "minecraft:chicken_sound_variant",
        MobKind::Wolf => "minecraft:wolf_sound_variant",
        _ => return None,
    })
}

fn id_in(registry: Option<&'static SyncedRegistry>, name: &str, default: &str) -> u8 {
    registry
        .and_then(|r| r.id_of(name).or_else(|| r.id_of(default)))
        .map_or(0, |i| i as u8)
}

fn name_in(
    registry: Option<&'static SyncedRegistry>,
    id: u8,
    default: &'static str,
) -> &'static str {
    registry
        .and_then(|r| r.entries.get(usize::from(id)).copied())
        .unwrap_or(default)
}

/// The variant ID called `name` for a cow, pig or chicken (temperate if unknown).
pub fn variant_id(kind: MobKind, name: &str) -> u8 {
    id_in(variant_registry(kind), name, TEMPERATE)
}

/// The name of a cow's, pig's or chicken's variant.
pub fn variant_name(kind: MobKind, id: u8) -> &'static str {
    if id == UNSETTLED {
        return TEMPERATE;
    }
    name_in(variant_registry(kind), id, TEMPERATE)
}

fn sound_name_of(kind: MobKind, id: u8) -> &'static str {
    name_in(sound_registry(kind), id, CLASSIC)
}

/// A new mob's variant: cows, pigs and chickens wait for their biome.
pub fn new_variant(kind: MobKind) -> Option<u8> {
    has_variants(kind).then_some(UNSETTLED)
}

/// A new mob's sound variant, one of its registry's at random.
pub fn roll_sound(kind: MobKind, rng: &mut Rng) -> u8 {
    sound_registry(kind)
        .map(|r| r.entries.len() as u32)
        .filter(|&n| n > 0)
        .map_or(0, |n| rng.below(n) as u8)
}

/// The variant a biome grows, as the variants' spawn conditions say.
pub fn variant_for(kind: MobKind, biome: &str) -> u8 {
    let in_tag = |tag: &str| {
        let Some(id) = SyncedRegistry::get("minecraft:worldgen/biome").and_then(|r| r.id_of(biome))
        else {
            return false;
        };
        levitas_registry::TagRegistry::get("minecraft:worldgen/biome")
            .is_some_and(|t| t.members(tag).contains(&i64::from(id)))
    };
    let name = if in_tag("minecraft:spawns_warm_variant_farm_animals") {
        WARM
    } else if in_tag("minecraft:spawns_cold_variant_farm_animals") {
        COLD
    } else {
        TEMPERATE
    };
    variant_id(kind, name)
}

/// The egg a chicken lays: brown from a warm one, blue from a cold one.
pub fn egg_of(mob: &Mob) -> &'static str {
    match variant_name(MobKind::Chicken, mob.variant) {
        WARM => "minecraft:brown_egg",
        COLD => "minecraft:blue_egg",
        _ => "minecraft:egg",
    }
}

/// The variant of a chick hatched from an egg item, whatever biome it lands in.
pub fn hatched_from(egg: i32) -> u8 {
    let name = match ItemInfo::get(egg).map_or("", |i| i.name) {
        "minecraft:brown_egg" => WARM,
        "minecraft:blue_egg" => COLD,
        _ => TEMPERATE,
    };
    variant_id(MobKind::Chicken, name)
}

/// The sound family (`minecraft:entity.<family>.hurt`) of a mob's sound variant.
pub fn sound_family(mob: &Mob) -> &'static str {
    let baby = mob.age < 0;
    let name = sound_name_of(mob.kind, mob.sound_variant);
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    match (mob.kind, baby, short) {
        (MobKind::Wolf, true, _) => "baby_wolf",
        (MobKind::Pig, true, _) => "baby_pig",
        (MobKind::Chicken, true, _) => "baby_chicken",
        (MobKind::Wolf, _, "angry") => "wolf_angry",
        (MobKind::Wolf, _, "big") => "wolf_big",
        (MobKind::Wolf, _, "cute") => "wolf_cute",
        (MobKind::Wolf, _, "grumpy") => "wolf_grumpy",
        (MobKind::Wolf, _, "puglin") => "wolf_puglin",
        (MobKind::Wolf, _, "sad") => "wolf_sad",
        (MobKind::Cow, _, "moody") => "cow_moody",
        (MobKind::Pig, _, "big") => "pig_big",
        (MobKind::Pig, _, "mini") => "pig_mini",
        (MobKind::Chicken, _, "picky") => "chicken_picky",
        (kind, _, _) => kind.sound(),
    }
}

fn settle(mob: &mut Mob, biome: &str) {
    mob.variant = variant_for(mob.kind, biome);
}

pub(super) fn spawned(_w: &mut World, mob: &mut Mob, biome: &str) {
    if has_variants(mob.kind) {
        settle(mob, biome);
    }
}

/// A cow, pig or chicken from a spawn egg or command takes its biome's variant.
pub(super) fn tick(w: &mut World, id: i32, mob: &mut Mob) -> bool {
    if has_variants(mob.kind) && mob.variant == UNSETTLED {
        let at = BlockPos::new(
            mob.pos[0].floor() as i32,
            mob.pos[1].floor() as i32,
            mob.pos[2].floor() as i32,
        );
        let biome = w.biome_at(at.x, at.y, at.z).unwrap_or_default();
        settle(mob, &biome);
        for packet in spawn_extras(id, mob) {
            w.send_to_viewers(mob, packet);
        }
    }
    false
}

/// A baby takes the variant of one of its parents.
pub(super) fn baby_made(rng: &mut Rng, a: &Mob, b: &Mob, baby: &mut Mob) {
    if has_variants(baby.kind) || baby.kind == MobKind::Wolf {
        let parent = if rng.below(2) == 0 { a } else { b };
        baby.variant = parent.variant;
    }
}

pub(super) fn spawn_extras(id: i32, mob: &Mob) -> Vec<Writer> {
    let packet = Writer::packet(clientbound::SET_ENTITY_DATA).varint(id);
    let sound = i32::from(mob.sound_variant);
    let packet = match mob.kind {
        MobKind::Wolf => packet
            .u8(DATA_WOLF_SOUND_VARIANT)
            .varint(SERIALIZER_WOLF_SOUND_VARIANT)
            .varint(sound),
        kind if has_variants(kind) => {
            let (index, serializer, sound_serializer) = match kind {
                MobKind::Cow => (
                    DATA_COW_VARIANT,
                    SERIALIZER_COW_VARIANT,
                    SERIALIZER_COW_SOUND_VARIANT,
                ),
                MobKind::Pig => (
                    DATA_PIG_VARIANT,
                    SERIALIZER_PIG_VARIANT,
                    SERIALIZER_PIG_SOUND_VARIANT,
                ),
                _ => (
                    DATA_CHICKEN_VARIANT,
                    SERIALIZER_CHICKEN_VARIANT,
                    SERIALIZER_CHICKEN_SOUND_VARIANT,
                ),
            };
            let packet = if mob.variant == UNSETTLED {
                packet
            } else {
                packet
                    .u8(index)
                    .varint(serializer)
                    .varint(i32::from(mob.variant))
            };
            packet.u8(index + 1).varint(sound_serializer).varint(sound)
        }
        _ => return Vec::new(),
    };
    vec![packet.u8(0xFF)]
}

pub(super) fn write_nbt(mob: &Mob, nbt: &mut Compound) {
    if has_variants(mob.kind) {
        nbt.insert("variant", variant_name(mob.kind, mob.variant));
    }
    if sound_registry(mob.kind).is_some() {
        nbt.insert("sound_variant", sound_name_of(mob.kind, mob.sound_variant));
    }
}

pub(super) fn read_nbt(mob: &mut Mob, nbt: &Compound) {
    if has_variants(mob.kind) {
        // One saved without a variant is temperate, as in vanilla.
        mob.variant = variant_id(mob.kind, nbt.str("variant").unwrap_or(TEMPERATE));
    }
    if let Some(registry) = sound_registry(mob.kind) {
        mob.sound_variant = id_in(
            Some(registry),
            nbt.str("sound_variant").unwrap_or(CLASSIC),
            CLASSIC,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Profile;

    fn world_with_player() -> (World, i32) {
        let dir = std::env::temp_dir().join(format!(
            "levitas-farm-animals-{}-{}",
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
            uuid: 11,
            properties: Vec::new(),
        };
        w.players
            .insert(alice, Player::new(profile, out, [20.5, -60.0, 20.5]));
        (w, alice)
    }

    #[test]
    fn variants_follow_the_biome() {
        for kind in [MobKind::Cow, MobKind::Pig, MobKind::Chicken] {
            let name = |biome: &str| variant_name(kind, variant_for(kind, biome));
            assert_eq!(name("minecraft:desert"), WARM);
            assert_eq!(name("minecraft:snowy_plains"), COLD);
            assert_eq!(name("minecraft:plains"), TEMPERATE);
        }
    }

    #[test]
    fn a_spawned_animal_settles_on_its_first_turn() {
        let (mut w, _) = world_with_player();
        let mut cow = Mob::new(MobKind::Cow, [3.5, -60.0, 3.5], &mut w.rng);
        assert_eq!(cow.variant, UNSETTLED);
        tick(&mut w, 1, &mut cow);
        // The flat world is plains.
        assert_eq!(variant_name(MobKind::Cow, cow.variant), TEMPERATE);
        let mut pig = Mob::new(MobKind::Pig, [3.5, -60.0, 3.5], &mut w.rng);
        spawned(&mut w, &mut pig, "minecraft:badlands");
        assert_eq!(variant_name(MobKind::Pig, pig.variant), WARM);
    }

    #[test]
    fn variants_and_sounds_are_saved_by_name() {
        let (mut w, _) = world_with_player();
        let mut chicken = Mob::new(MobKind::Chicken, [3.5, -60.0, 3.5], &mut w.rng);
        chicken.variant = variant_id(MobKind::Chicken, COLD);
        chicken.sound_variant = id_in(sound_registry(MobKind::Chicken), "minecraft:picky", CLASSIC);
        let mut nbt = Compound::new();
        write_nbt(&chicken, &mut nbt);
        assert_eq!(nbt.str("variant"), Some(COLD));
        assert_eq!(nbt.str("sound_variant"), Some("minecraft:picky"));
        let mut back = Mob::new(MobKind::Chicken, [3.5, -60.0, 3.5], &mut w.rng);
        read_nbt(&mut back, &nbt);
        assert_eq!(back.variant, chicken.variant);
        assert_eq!(back.sound_variant, chicken.sound_variant);
        assert_eq!(egg_of(&back), "minecraft:blue_egg");
        let egg = ItemInfo::id_of("minecraft:blue_egg").unwrap();
        assert_eq!(hatched_from(egg), chicken.variant);
        assert_eq!(sound_family(&back), "chicken_picky");
        back.age = -100;
        assert_eq!(sound_family(&back), "baby_chicken");
        // Old saves without the tags are temperate and classic.
        read_nbt(&mut back, &Compound::new());
        assert_eq!(variant_name(MobKind::Chicken, back.variant), TEMPERATE);
        assert_eq!(egg_of(&back), "minecraft:egg");
    }

    #[test]
    fn wolves_roll_every_sound_variant() {
        let (mut w, _) = world_with_player();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..500 {
            let wolf = Mob::new(MobKind::Wolf, [3.5, -60.0, 3.5], &mut w.rng);
            seen.insert(sound_family(&wolf));
        }
        assert_eq!(seen.len(), 7, "{seen:?}");
        assert!(seen.contains("wolf") && seen.contains("wolf_puglin"));
    }

    #[test]
    fn babies_take_a_parents_variant() {
        let (mut w, _) = world_with_player();
        let mut a = Mob::new(MobKind::Cow, [3.5, -60.0, 3.5], &mut w.rng);
        let mut b = Mob::new(MobKind::Cow, [3.5, -60.0, 3.5], &mut w.rng);
        a.variant = variant_id(MobKind::Cow, WARM);
        b.variant = variant_id(MobKind::Cow, COLD);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..100 {
            let mut baby = Mob::new(MobKind::Cow, [3.5, -60.0, 3.5], &mut w.rng);
            baby_made(&mut w.rng, &a, &b, &mut baby);
            seen.insert(variant_name(MobKind::Cow, baby.variant));
        }
        assert_eq!(seen.len(), 2);
        assert!(!seen.contains(TEMPERATE));
    }
}
