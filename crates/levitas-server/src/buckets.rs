//! What a bucket of aquatic mob keeps of the mob in it.
//!
//! As the Minecraft Wiki (Bucket of Aquatic Mob, Data component format) describes it:
//! `minecraft:bucket_entity_data` holds the mob's `Health` (and `Age` for axolotls and
//! tadpoles, and the few other tags vanilla lets through), while its looks are item
//! components of their own: `minecraft:axolotl/variant`, `minecraft:salmon/size` and a
//! tropical fish's `minecraft:tropical_fish/pattern`, `.../base_color` and
//! `.../pattern_color`. The mob's name is the bucket's `minecraft:custom_name`.
//!
//! Stacks are `Copy`, so these components are interned here, in their saved form, and
//! a stack holds a handle (`Stack::bucket`). They are saved as they are and sent to
//! clients, which show a tropical fish's kind in the bucket's tooltip.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use levitas_nbt::{Compound, Tag};
use levitas_protocol::{Reader, Writer};
use levitas_registry::component;

/// The components kept here.
pub const COMPONENTS: &[&str] = &[
    ENTITY_DATA,
    AXOLOTL_VARIANT,
    SALMON_SIZE,
    TROPICAL_PATTERN,
    TROPICAL_BASE_COLOR,
    TROPICAL_PATTERN_COLOR,
];

pub const ENTITY_DATA: &str = "minecraft:bucket_entity_data";
pub const AXOLOTL_VARIANT: &str = "minecraft:axolotl/variant";
pub const SALMON_SIZE: &str = "minecraft:salmon/size";
pub const TROPICAL_PATTERN: &str = "minecraft:tropical_fish/pattern";
pub const TROPICAL_BASE_COLOR: &str = "minecraft:tropical_fish/base_color";
pub const TROPICAL_PATTERN_COLOR: &str = "minecraft:tropical_fish/pattern_color";

/// Axolotl colours, in their protocol order.
pub const AXOLOTL_VARIANTS: [&str; 5] = ["lucy", "wild", "gold", "cyan", "blue"];
/// Salmon sizes, in their protocol order.
pub const SALMON_SIZES: [&str; 3] = ["small", "medium", "large"];
/// Tropical fish patterns, in their protocol order: the six small shapes, then the six
/// large ones.
pub const TROPICAL_PATTERNS: [&str; 12] = [
    "kob",
    "sunstreak",
    "snooper",
    "dasher",
    "brinely",
    "spotty",
    "flopper",
    "stripey",
    "glitter",
    "blockfish",
    "betty",
    "clayfish",
];

const CAPACITY: usize = 1 << 16;
/// The most entity data taken from a creative client, in bytes: a mob's few tags fit
/// easily, and what is interned is never freed.
const MAX_CLIENT_DATA: usize = 1024;

struct Store {
    all: Vec<Compound>,
    index: HashMap<Vec<u8>, u32>,
}

fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(|| {
        Mutex::new(Store {
            all: Vec::new(),
            index: HashMap::new(),
        })
    })
}

/// Interns a set of bucket components (`None` if empty, or the store is full).
pub fn intern(components: Compound) -> Option<u32> {
    if components.is_empty() {
        return None;
    }
    let key = levitas_nbt::to_bytes("", &components);
    let mut s = store().lock().expect("the bucket store");
    if let Some(&id) = s.index.get(&key) {
        return Some(id);
    }
    if s.all.len() >= CAPACITY {
        return None;
    }
    let id = s.all.len() as u32;
    s.all.push(components);
    s.index.insert(key, id);
    Some(id)
}

/// The components behind a handle (empty for none).
pub fn get(handle: Option<u32>) -> Compound {
    handle
        .and_then(|h| {
            store()
                .lock()
                .expect("the bucket store")
                .all
                .get(h as usize)
                .cloned()
        })
        .unwrap_or_default()
}

/// The bucket components among a stack's saved components.
pub fn from_components(components: &Compound) -> Option<u32> {
    let mut kept = Compound::new();
    for &key in COMPONENTS {
        if let Some(tag) = components.get(key) {
            kept.insert(key, tag.clone());
        }
    }
    intern(kept)
}

/// Adds the kept components into a stack's saved components.
pub fn merge_into(handle: u32, components: &mut Compound) {
    for (key, tag) in get(Some(handle)).iter() {
        components.insert(key, tag.clone());
    }
}

fn enum_id(c: &Compound, key: &str, names: &[&str]) -> Option<i32> {
    let name = c.str(key)?;
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    names.iter().position(|&n| n == name).map(|i| i as i32)
}

/// The components with an enum on the wire: key, ID and names in protocol order.
fn enums() -> [(&'static str, i32, &'static [&'static str]); 5] {
    [
        (
            AXOLOTL_VARIANT,
            component::AXOLOTL_VARIANT,
            &AXOLOTL_VARIANTS,
        ),
        (SALMON_SIZE, component::SALMON_SIZE, &SALMON_SIZES),
        (
            TROPICAL_PATTERN,
            component::TROPICAL_FISH_PATTERN,
            &TROPICAL_PATTERNS,
        ),
        (
            TROPICAL_BASE_COLOR,
            component::TROPICAL_FISH_BASE_COLOR,
            &crate::banners::COLORS,
        ),
        (
            TROPICAL_PATTERN_COLOR,
            component::TROPICAL_FISH_PATTERN_COLOR,
            &crate::banners::COLORS,
        ),
    ]
}

/// Reads one component a client sent (its ID and value) into `kept`, in saved form.
/// Returns whether it is one of those kept here; one that makes no sense is dropped.
pub fn read(id: i32, data: &[u8], kept: &mut Compound) -> bool {
    if id == component::BUCKET_ENTITY_DATA {
        if data.len() <= MAX_CLIENT_DATA {
            if let Ok(Tag::Compound(c)) = levitas_nbt::from_network(data) {
                kept.insert(ENTITY_DATA, c);
            }
        }
        return true;
    }
    let Some((key, _, names)) = enums().into_iter().find(|e| e.1 == id) else {
        return false;
    };
    let name = Reader::new(data)
        .varint()
        .ok()
        .and_then(|v| usize::try_from(v).ok())
        .and_then(|v| names.get(v));
    if let Some(&name) = name {
        kept.insert(key, name);
    }
    true
}

/// A component's value on the wire.
enum Value {
    Nbt(Vec<u8>),
    Enum(i32),
}

/// The components as clients get them: ID and value of each one they can read.
fn encoded(handle: Option<u32>) -> Vec<(i32, Value)> {
    let c = get(handle);
    let mut out = Vec::new();
    if let Some(data) = c.compound(ENTITY_DATA) {
        out.push((
            component::BUCKET_ENTITY_DATA,
            Value::Nbt(levitas_nbt::to_network(&Tag::Compound(data.clone()))),
        ));
    }
    for (key, id, names) in enums() {
        if let Some(v) = enum_id(&c, key, names) {
            out.push((id, Value::Enum(v)));
        }
    }
    out
}

/// How many components `write` adds.
pub fn count(handle: Option<u32>) -> i32 {
    encoded(handle).len() as i32
}

/// Writes the components, each as its ID and value.
pub fn write(mut packet: Writer, handle: Option<u32>) -> Writer {
    for (id, value) in encoded(handle) {
        packet = match value {
            Value::Nbt(bytes) => packet.varint(id).bytes(&bytes),
            Value::Enum(v) => packet.varint(id).varint(v),
        };
    }
    packet
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn components_are_kept_and_written() {
        let saved = Compound::new()
            .with(ENTITY_DATA, Compound::new().with("Health", 2.5f32))
            .with(TROPICAL_PATTERN, "betty")
            .with(TROPICAL_BASE_COLOR, "red")
            .with(TROPICAL_PATTERN_COLOR, "white")
            .with("minecraft:custom_name", "Bob");
        let handle = from_components(&saved);
        assert!(handle.is_some());
        assert_eq!(handle, from_components(&saved), "interned");
        let mut out = Compound::new();
        merge_into(handle.unwrap(), &mut out);
        assert_eq!(out.str(TROPICAL_PATTERN), Some("betty"));
        assert!(out.get("minecraft:custom_name").is_none());
        assert_eq!(count(handle), 4);
        assert!(from_components(&Compound::new()).is_none());
    }

    #[test]
    fn components_from_creative_clients_are_read_back() {
        let saved = Compound::new()
            .with(
                ENTITY_DATA,
                Compound::new().with("Health", 2.5f32).with("Age", -1200),
            )
            .with(AXOLOTL_VARIANT, "cyan")
            .with(SALMON_SIZE, "large")
            .with(TROPICAL_PATTERN, "clayfish")
            .with(TROPICAL_BASE_COLOR, "red")
            .with(TROPICAL_PATTERN_COLOR, "black");
        let mut back = Compound::new();
        for (id, value) in encoded(intern(saved.clone())) {
            let data = match value {
                Value::Nbt(bytes) => bytes,
                Value::Enum(v) => vec![v as u8],
            };
            assert!(read(id, &data, &mut back));
        }
        assert_eq!(intern(back), intern(saved));
        // Nonsense is dropped, and other components are left to others.
        let mut none = Compound::new();
        assert!(read(component::SALMON_SIZE, &[3], &mut none));
        assert!(read(component::AXOLOTL_VARIANT, &[], &mut none));
        assert!(read(component::BUCKET_ENTITY_DATA, &[99], &mut none));
        assert!(!read(component::DAMAGE, &[1], &mut none));
        assert!(none.is_empty());
    }
}
