//! The player inventory, in the slot layout of the player's inventory menu:
//! 0 crafting result, 1-4 crafting grid, 5-8 armor, 9-35 main, 36-44 hotbar, 45 offhand.

use levitas_nbt::{Compound, Tag};
use levitas_protocol::{BlockPos, Writer};
use levitas_registry::{component, ItemInfo, SyncedRegistry};

use crate::components::full_id;
use crate::enchanting::Enchantments;
use crate::item_extras::{Applied, Extra};

pub const SLOTS: usize = 46;
pub const CRAFTING_GRID: std::ops::RangeInclusive<usize> = 1..=4;
pub const HOTBAR: usize = 36;
pub const OFFHAND: usize = 45;

/// A lodestone compass's tracking target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LodestoneTracker {
    pub dimension: &'static str,
    pub pos: BlockPos,
    pub tracked: bool,
    /// The lodestone was broken: the compass spins (no target is written).
    pub lost: bool,
}

/// An item stack. A count of zero or less means the slot is empty.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stack {
    pub item: i32,
    pub count: i32,
    /// Durability used up (the `minecraft:damage` component); 0 when undamaged.
    pub damage: i32,
    /// Enchantments: on the item, or stored in an enchanted book.
    pub enchants: Enchantments,
    /// The anvil's prior work penalty (the `minecraft:repair_cost` component).
    pub repair_cost: i32,
    /// An armor trim (the `minecraft:trim` component).
    pub trim: Option<Trim>,
    /// The potion in a bottle or tipped arrow (the `minecraft:potion_contents`
    /// component), by potion ID.
    pub potion: Option<u8>,
    /// A name given at an anvil (the `minecraft:custom_name` component).
    pub name: Option<&'static str>,
    /// The colour of dyed leather armor, `0xRRGGBB` (the `minecraft:dyed_color`
    /// component).
    pub color: Option<i32>,
    /// A lodestone compass target (the `minecraft:lodestone_tracker` component).
    pub lodestone: Option<LodestoneTracker>,
    /// A map ID (the `minecraft:map_id` component).
    pub map_id: Option<i32>,
    /// A cartography table's pending change to a map (the `minecraft:map_post_processing`
    /// component): `MAP_LOCK` or `MAP_SCALE`. The world turns it into a new map.
    pub map_post: Option<u8>,
    /// An explorer map's destination marker (the `minecraft:map_decorations` component).
    pub map_target: Option<MapTarget>,
    /// A suspicious stew's effect and its duration in ticks (the
    /// `minecraft:suspicious_stew_effects` component, one effect).
    pub stew: Option<(u8, i32)>,
    /// An ominous bottle's Bad Omen level less one (`minecraft:ominous_bottle_amplifier`).
    pub ominous: Option<u8>,
    /// A goat horn's sound, by `minecraft:instrument` registry ID.
    pub instrument: Option<u8>,
    /// A loaded crossbow's projectiles (the `minecraft:charged_projectiles` component).
    pub charged: Option<Charged>,
    /// A decorated pot's four sides (`minecraft:pot_decorations`): back, left, right,
    /// front, by item ID.
    pub sherds: Option<[u16; 4]>,
    /// A book's pages (and title), by handle in the book store (`crate::books`).
    pub book: Option<u32>,
    /// A banner's (or shield's) layers, by handle in `crate::banners`.
    pub patterns: Option<u32>,
    /// A shield's banner colour (`minecraft:base_color`).
    pub base_color: Option<u8>,
    /// A firework star's explosion or a rocket's flight and explosions, by handle in
    /// `crate::fireworks`.
    pub firework: Option<u32>,
    /// A bucket of aquatic mob's mob: its `minecraft:bucket_entity_data` and looks, by
    /// handle in `crate::buckets`.
    pub bucket: Option<u32>,
    /// Every other component, and those the fields above are too small for
    /// (`crate::item_extras`).
    pub extra: Option<Extra>,
}

/// What a crossbow is loaded with: an arrow (tipped with a potion, perhaps), as many
/// times as it shoots (three with multishot).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Charged {
    pub item: i32,
    pub count: u8,
    pub potion: Option<u8>,
    /// A loaded firework rocket's contents.
    pub firework: Option<u32>,
}

impl Charged {
    fn stack(self) -> Stack {
        let mut s = Stack::new(self.item, 1);
        s.potion = self.potion;
        s.firework = self.firework;
        s
    }
}

fn effect_name(id: u8) -> &'static str {
    levitas_registry::mob_effect::NAMES
        .get(usize::from(id))
        .copied()
        .unwrap_or("minecraft:speed")
}

fn instrument_registry() -> Option<&'static SyncedRegistry> {
    SyncedRegistry::get("minecraft:instrument")
}

/// The marker an explorer map shows where its structure is: a map decoration type and
/// the block it stands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapTarget {
    pub decoration: u8,
    pub x: i32,
    pub z: i32,
}

impl MapTarget {
    fn decoration_name(self) -> &'static str {
        levitas_registry::map_decoration::NAMES
            .get(usize::from(self.decoration))
            .copied()
            .unwrap_or("minecraft:red_x")
    }

    /// The component's value: one decoration under the key vanilla uses for targets.
    fn to_nbt(self) -> Compound {
        Compound::new().with(
            "+",
            Compound::new()
                .with("type", self.decoration_name())
                .with("x", f64::from(self.x))
                .with("z", f64::from(self.z))
                .with("rotation", 180.0f32),
        )
    }

    fn from_nbt(c: &Compound) -> Option<MapTarget> {
        let (_, Tag::Compound(d)) = c.iter().next()? else {
            return None;
        };
        let name = d.str("type")?;
        let decoration = levitas_registry::map_decoration::NAMES
            .iter()
            .position(|&n| n == name)? as u8;
        Some(MapTarget {
            decoration,
            x: d.float("x")?.floor() as i32,
            z: d.float("z")?.floor() as i32,
        })
    }
}

/// An item as saved before 1.20.5 (`Count`, and `tag` with `Damage`, `Enchantments`,
/// `display`, ...) in the components form, as the game's own upgrade does for the
/// parts Levitas keeps.
fn upgrade_legacy_item(old: &Compound) -> Compound {
    let mut item = Compound::new();
    if let Some(id) = old.str("id") {
        item.insert("id", id);
    }
    item.insert("count", old.int("Count").unwrap_or(1) as i32);
    let Some(tag) = old.compound("tag") else {
        return item;
    };
    let mut c = Compound::new();
    if let Some(damage) = tag.int("Damage").filter(|&d| d > 0) {
        c.insert("minecraft:damage", damage as i32);
    }
    if let Some(cost) = tag.int("RepairCost").filter(|&d| d > 0) {
        c.insert("minecraft:repair_cost", cost as i32);
    }
    for (key, component) in [
        ("Enchantments", "minecraft:enchantments"),
        ("StoredEnchantments", "minecraft:stored_enchantments"),
    ] {
        let mut levels = Compound::new();
        for e in tag
            .list(key)
            .unwrap_or_default()
            .iter()
            .filter_map(Tag::as_compound)
        {
            if let (Some(id), Some(lvl)) = (e.str("id"), e.int("lvl")) {
                levels.insert(id, lvl.clamp(1, 255) as i32);
            }
        }
        if !levels.is_empty() {
            c.insert(component, levels);
        }
    }
    if let Some(display) = tag.compound("display") {
        if let Some(name) = display.str("Name").and_then(legacy_text) {
            c.insert("minecraft:custom_name", name.as_str());
        }
        if let Some(color) = display.int("color") {
            c.insert("minecraft:dyed_color", color as i32);
        }
    }
    if let Some(potion) = tag.str("Potion") {
        c.insert(
            "minecraft:potion_contents",
            Compound::new().with("potion", potion),
        );
    }
    if let Some(map) = tag.int("map") {
        c.insert("minecraft:map_id", map as i32);
    }
    if let Some(trim) = tag.compound("Trim") {
        c.insert("minecraft:trim", trim.clone());
    }
    if let Some(pos) = tag.compound("LodestonePos") {
        let (x, y, z) = (pos.int("X"), pos.int("Y"), pos.int("Z"));
        let mut tracker = Compound::new().with("tracked", tag.int("LodestoneTracked") != Some(0));
        if let (Some(x), Some(y), Some(z)) = (x, y, z) {
            tracker.insert(
                "target",
                Compound::new()
                    .with("pos", vec![x as i32, y as i32, z as i32])
                    .with(
                        "dimension",
                        tag.str("LodestoneDimension")
                            .unwrap_or("minecraft:overworld"),
                    ),
            );
        }
        c.insert("minecraft:lodestone_tracker", tracker);
    }
    if !c.is_empty() {
        item.insert("components", c);
    }
    item
}

/// The plain text of a name saved as a JSON text component (`{"text":"Bob"}`).
fn legacy_text(json: &str) -> Option<String> {
    fn walk(v: &serde_json::Value, out: &mut String) {
        match v {
            serde_json::Value::String(s) => out.push_str(s),
            serde_json::Value::Array(parts) => parts.iter().for_each(|p| walk(p, out)),
            serde_json::Value::Object(o) => {
                if let Some(t) = o.get("text").and_then(|t| t.as_str()) {
                    out.push_str(t);
                }
                if let Some(extra) = o.get("extra") {
                    walk(extra, out);
                }
            }
            _ => {}
        }
    }
    let mut out = String::new();
    match serde_json::from_str::<serde_json::Value>(json) {
        Ok(v) => walk(&v, &mut out),
        Err(_) => out.push_str(json),
    }
    (!out.is_empty()).then_some(out)
}

/// `map_post` values, as 26.3 numbers them.
pub const MAP_LOCK: u8 = 0;
pub const MAP_SCALE: u8 = 1;

/// An armor trim: entries of the trim material and trim pattern registries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trim {
    pub material: u16,
    pub pattern: u16,
}

impl Trim {
    fn registry(name: &str) -> Option<&'static SyncedRegistry> {
        SyncedRegistry::get(name)
    }

    /// A trim from its material and pattern names (`minecraft:gold`, `minecraft:bolt`).
    pub fn named(material: &str, pattern: &str) -> Option<Trim> {
        Some(Trim {
            material: Self::registry("minecraft:trim_material")?.id_of(&full_id(material))? as u16,
            pattern: Self::registry("minecraft:trim_pattern")?.id_of(&full_id(pattern))? as u16,
        })
    }

    pub fn material_name(self) -> &'static str {
        Self::registry("minecraft:trim_material")
            .and_then(|r| r.entries.get(usize::from(self.material)))
            .copied()
            .unwrap_or("minecraft:iron")
    }

    pub fn pattern_name(self) -> &'static str {
        Self::registry("minecraft:trim_pattern")
            .and_then(|r| r.entries.get(usize::from(self.pattern)))
            .copied()
            .unwrap_or("minecraft:coast")
    }
}

impl Stack {
    pub const EMPTY: Stack = Stack {
        item: 0,
        count: 0,
        damage: 0,
        enchants: Enchantments::NONE,
        repair_cost: 0,
        trim: None,
        potion: None,
        name: None,
        color: None,
        lodestone: None,
        map_id: None,
        map_post: None,
        map_target: None,
        stew: None,
        ominous: None,
        instrument: None,
        charged: None,
        sherds: None,
        book: None,
        patterns: None,
        base_color: None,
        firework: None,
        bucket: None,
        extra: None,
    };

    pub fn new(item: i32, count: i32) -> Self {
        Self {
            item,
            count,
            ..Stack::EMPTY
        }
    }

    /// Whether this stack is of the item `name`.
    pub fn is_named(&self, name: &str) -> bool {
        ItemInfo::get(self.item).is_some_and(|i| i.name == name)
    }

    /// Whether this is a written (signed) book.
    pub fn is_written_book(&self) -> bool {
        ItemInfo::get(self.item).is_some_and(|i| i.name == "minecraft:written_book")
    }

    /// The same item with the same components, in another amount.
    pub fn with_count(self, count: i32) -> Self {
        if count <= 0 {
            Stack::EMPTY
        } else {
            Self { count, ..self }
        }
    }

    /// Whether two stacks can merge: the same item with the same components.
    pub fn same_kind(&self, other: &Stack) -> bool {
        self.item == other.item
            && self.damage == other.damage
            && self.enchants == other.enchants
            && self.repair_cost == other.repair_cost
            && self.trim == other.trim
            && self.potion == other.potion
            && self.name == other.name
            && self.color == other.color
            && self.lodestone == other.lodestone
            && self.map_id == other.map_id
            && self.map_post == other.map_post
            && self.map_target == other.map_target
            && self.stew == other.stew
            && self.ominous == other.ominous
            && self.instrument == other.instrument
            && self.charged == other.charged
            && self.sherds == other.sherds
            && self.book == other.book
            && self.patterns == other.patterns
            && self.base_color == other.base_color
            && self.firework == other.firework
            && self.bucket == other.bucket
            && self.extra == other.extra
    }

    pub fn is_empty(&self) -> bool {
        self.count <= 0 || self.item == 0
    }

    pub fn max_stack(&self) -> i32 {
        self.info().map_or(64, |i| i32::from(i.max_stack))
    }

    /// The item's properties, as this stack's own components change them. What does not
    /// wear out (or is unbreakable) has a `max_damage` of 0 here.
    pub fn info(&self) -> Option<&'static ItemInfo> {
        match self.extra {
            None => ItemInfo::get(self.item),
            Some(extra) => extra.info(self.item),
        }
    }

    /// The `minecraft:max_damage` component (0 without one), also of what is unbreakable.
    pub fn max_damage(&self) -> i32 {
        match self.extra {
            None => ItemInfo::get(self.item).map_or(0, |i| i.max_damage),
            Some(_) => self
                .component("minecraft:max_damage")
                .and_then(|t| t.as_i64())
                .unwrap_or(0) as i32,
        }
    }

    /// A component of this stack in its saved form: its own, or its item's default.
    /// `None` if it has none, or it was removed.
    pub fn component(&self, name: &str) -> Option<Tag> {
        if self.is_empty() {
            return None;
        }
        let own = self.components();
        match own.get(name) {
            Some(value) => Some(value.clone()),
            None if own.get(&format!("!{name}")).is_some() => None,
            None => crate::item_extras::defaults(self.item).get(name).cloned(),
        }
    }

    /// Whether this stack has a component, its own or its item's default.
    pub fn has_component(&self, name: &str) -> bool {
        if self.extra.is_none() && !Stack::has_field(name) {
            return !self.is_empty() && crate::item_extras::defaults(self.item).get(name).is_some();
        }
        self.component(name).is_some()
    }

    /// This stack with a component set, or removed (`None`).
    pub fn with_component(self, name: &str, value: Option<Tag>) -> Stack {
        let mut components = self.components();
        components.remove(name);
        components.remove(&format!("!{name}"));
        match value {
            Some(value) => components.insert(name, value),
            None => components.insert(format!("!{name}"), Compound::new()),
        }
        self.with_components(components)
    }

    /// This stack with these components, in their saved form, in place of its own.
    pub fn with_components(self, components: Compound) -> Stack {
        let nbt = Compound::new()
            .with("id", ItemInfo::get(self.item).map_or("", |i| i.name))
            .with("count", self.count)
            .with("components", components);
        Stack::from_nbt(&nbt)
    }

    /// The components that differ from the item's defaults, in their saved form.
    pub fn components(&self) -> Compound {
        match self.extra {
            None => self.own_components(),
            Some(extra) => {
                let applied = extra.applied(self);
                let mut components = applied.rest.own_components();
                applied.save(&mut components);
                components
            }
        }
    }

    /// Whether the enchantments are stored (an enchanted book) rather than active.
    pub fn stores_enchantments(&self) -> bool {
        ItemInfo::get(self.item).is_some_and(|i| i.name == "minecraft:enchanted_book")
    }

    /// The vanilla saved form: `{id, count, components}`.
    pub fn to_nbt(self) -> Compound {
        let name = ItemInfo::get(self.item).map_or("minecraft:air", |i| i.name);
        let mut nbt = Compound::new().with("id", name).with("count", self.count);
        let components = self.components();
        if !components.is_empty() {
            nbt.insert("components", components);
        }
        nbt
    }

    /// The components the fields of this stack stand for, in their saved form.
    pub fn own_components(&self) -> Compound {
        let mut components = Compound::new();
        if self.damage > 0 {
            components.insert("minecraft:damage", self.damage);
        }
        if !self.enchants.is_empty() {
            let key = if self.stores_enchantments() {
                "minecraft:stored_enchantments"
            } else {
                "minecraft:enchantments"
            };
            components.insert(key, self.enchants.to_nbt());
        }
        if self.repair_cost > 0 {
            components.insert("minecraft:repair_cost", self.repair_cost);
        }
        if let Some(name) = self.name {
            components.insert("minecraft:custom_name", name);
        }
        if let Some(name) = self.potion.and_then(crate::potions::name) {
            components.insert(
                "minecraft:potion_contents",
                Compound::new().with("potion", name),
            );
        }
        if let Some(color) = self.color {
            components.insert("minecraft:dyed_color", color);
        }
        if let Some(trim) = self.trim {
            components.insert(
                "minecraft:trim",
                Compound::new()
                    .with("material", trim.material_name())
                    .with("pattern", trim.pattern_name()),
            );
        }
        if let Some(tracker) = self.lodestone {
            let mut c = Compound::new().with("tracked", tracker.tracked);
            if !tracker.lost {
                let target = Compound::new()
                    .with("dimension", tracker.dimension)
                    .with("pos", vec![tracker.pos.x, tracker.pos.y, tracker.pos.z]);
                c.insert("target", target);
            }
            components.insert("minecraft:lodestone_tracker", c);
        }
        if let Some(map_id) = self.map_id {
            components.insert("minecraft:map_id", map_id);
        }
        if let Some(post) = self.map_post {
            components.insert("minecraft:map_post_processing", i32::from(post));
        }
        if let Some(target) = self.map_target {
            components.insert("minecraft:map_decorations", target.to_nbt());
        }
        if let Some((effect, duration)) = self.stew {
            components.insert(
                "minecraft:suspicious_stew_effects",
                vec![Tag::Compound(
                    Compound::new()
                        .with("id", effect_name(effect))
                        .with("duration", duration),
                )],
            );
        }
        if let Some(amp) = self.ominous {
            components.insert("minecraft:ominous_bottle_amplifier", i32::from(amp));
        }
        if self.patterns.is_some() {
            components.insert(
                "minecraft:banner_patterns",
                crate::banners::to_nbt(self.patterns),
            );
        }
        if self.firework.is_some() {
            let f = crate::fireworks::get(self.firework);
            if self.is_named("minecraft:firework_star") {
                components.insert(
                    "minecraft:firework_explosion",
                    crate::fireworks::star_nbt(&f),
                );
            } else {
                components.insert("minecraft:fireworks", crate::fireworks::rocket_nbt(&f));
            }
        }
        if let Some(c) = self.base_color {
            components.insert(
                "minecraft:base_color",
                crate::banners::COLORS[usize::from(c) % 16],
            );
        }
        if let Some(book) = self.book {
            let contents = crate::books::get(book);
            if self.is_written_book() {
                components.insert(
                    "minecraft:written_book_content",
                    crate::books::written_nbt(&contents),
                );
            } else {
                components.insert(
                    "minecraft:writable_book_content",
                    crate::books::writable_nbt(&contents),
                );
            }
        }
        if let Some(sides) = self.sherds {
            components.insert("minecraft:pot_decorations", pot_faces(sides));
        }
        if let Some(c) = self.charged {
            let shots: Vec<Tag> = (0..c.count)
                .map(|_| Tag::Compound(c.stack().to_nbt()))
                .collect();
            components.insert("minecraft:charged_projectiles", shots);
        }
        if let Some(name) = self
            .instrument
            .and_then(|i| instrument_registry()?.entries.get(usize::from(i)).copied())
        {
            components.insert("minecraft:instrument", name);
        }
        if let Some(bucket) = self.bucket {
            crate::buckets::merge_into(bucket, &mut components);
        }
        components
    }

    /// Reads a saved stack; unknown items come back empty.
    pub fn from_nbt(nbt: &Compound) -> Stack {
        // Items saved before 1.20.5: a `Count` byte and a `tag` compound.
        if nbt.get("components").is_none()
            && (nbt.get("Count").is_some() || nbt.get("tag").is_some())
        {
            return Stack::from_nbt(&upgrade_legacy_item(nbt));
        }
        let Some(item) = nbt
            .str("id")
            .and_then(|id| crate::components::entry_id("minecraft:item", id))
        else {
            return Stack::EMPTY;
        };
        let count = nbt.int("count").unwrap_or(1) as i32;
        let components = nbt.compound("components");
        // Names may be written without their namespace.
        let named;
        let components = match components {
            Some(c) if c.iter().any(|(key, _)| !key.contains(':')) => {
                let mut full = Compound::new();
                for (key, value) in c.iter() {
                    let (mark, name) = match key.strip_prefix('!') {
                        Some(name) => ("!", name),
                        None => ("", key),
                    };
                    let name = full_id(name);
                    full.insert(format!("{mark}{name}"), value.clone());
                }
                named = full;
                Some(&named)
            }
            other => other,
        };
        let damage = components
            .and_then(|c| c.int("minecraft:damage"))
            .unwrap_or(0) as i32;
        let enchants = components
            .and_then(|c| {
                c.compound("minecraft:enchantments")
                    .or_else(|| c.compound("minecraft:stored_enchantments"))
            })
            .map_or(Enchantments::NONE, Enchantments::from_nbt);
        let repair_cost = components
            .and_then(|c| c.int("minecraft:repair_cost"))
            .unwrap_or(0)
            .clamp(0, i64::from(i32::MAX)) as i32;
        let lodestone = components
            .and_then(|c| c.compound("minecraft:lodestone_tracker"))
            .and_then(|c| {
                let tracked = c.int("tracked") != Some(0);
                let Some(target) = c.compound("target") else {
                    // A compass whose lodestone is gone spins.
                    return Some(LodestoneTracker {
                        dimension: "minecraft:overworld",
                        pos: BlockPos::new(0, 0, 0),
                        tracked,
                        lost: true,
                    });
                };
                let dim = match target.str("dimension") {
                    Some("minecraft:the_nether") => "minecraft:the_nether",
                    Some("minecraft:the_end") => "minecraft:the_end",
                    _ => "minecraft:overworld",
                };
                let pos = match target.int_array("pos")? {
                    &[x, y, z] => BlockPos::new(x, y, z),
                    _ => return None,
                };
                Some(LodestoneTracker {
                    dimension: dim,
                    pos,
                    tracked,
                    lost: false,
                })
            });
        let map_id = components
            .and_then(|c| c.int("minecraft:map_id"))
            .map(|id| id as i32);
        let map_post = components
            .and_then(|c| c.int("minecraft:map_post_processing"))
            .and_then(|v| u8::try_from(v).ok())
            .filter(|&v| v <= MAP_SCALE);
        let mut stack = Stack {
            item,
            count,
            damage: damage.max(0),
            enchants,
            repair_cost,
            name: components
                .and_then(|c| c.get("minecraft:custom_name"))
                .map(crate::names::plain_text)
                .and_then(|n| crate::names::intern(&n)),
            potion: components.and_then(potion_of),
            trim: components
                .and_then(|c| c.compound("minecraft:trim"))
                .and_then(|t| Trim::named(t.str("material")?, t.str("pattern")?)),
            // Before 1.21.5 the colour was saved as {rgb: N}.
            color: components
                .and_then(|c| {
                    c.int("minecraft:dyed_color")
                        .or_else(|| c.compound("minecraft:dyed_color")?.int("rgb"))
                })
                .map(|c| c as i32 & 0xFF_FFFF),
            lodestone,
            map_id,
            map_post,
            map_target: components
                .and_then(|c| c.compound("minecraft:map_decorations"))
                .and_then(MapTarget::from_nbt),
            stew: components
                .and_then(|c| c.list("minecraft:suspicious_stew_effects"))
                .and_then(|l| l.first()?.as_compound())
                .and_then(|e| {
                    let name = full_id(e.str("id")?);
                    let id = levitas_registry::mob_effect::NAMES
                        .iter()
                        .position(|&n| n == name)?;
                    Some((id as u8, e.int("duration").unwrap_or(160) as i32))
                }),
            extra: None,
            bucket: components.and_then(crate::buckets::from_components),
            firework: components.and_then(|c| {
                c.compound("minecraft:firework_explosion")
                    .and_then(crate::fireworks::star_from)
                    .or_else(|| {
                        c.compound("minecraft:fireworks")
                            .and_then(crate::fireworks::rocket_from)
                    })
            }),
            patterns: components
                .and_then(|c| c.list("minecraft:banner_patterns"))
                .and_then(crate::banners::from_nbt),
            base_color: components
                .and_then(|c| c.str("minecraft:base_color"))
                .and_then(crate::banners::color_index),
            book: components.and_then(|c| {
                let (content, written) = match c.compound("minecraft:written_book_content") {
                    Some(w) => (w, true),
                    None => (c.compound("minecraft:writable_book_content")?, false),
                };
                crate::books::intern(crate::books::from_nbt(content, written))
            }),
            sherds: components
                .and_then(|c| c.get("minecraft:pot_decorations"))
                .and_then(pot_sides),
            charged: components
                .and_then(|c| c.list("minecraft:charged_projectiles"))
                .and_then(|l| {
                    // Only what `Charged` keeps is read: a projectile may be loaded with
                    // projectiles of its own, and so on.
                    let first = l.first()?.as_compound()?;
                    let own = first.compound("components");
                    let item = crate::components::entry_id("minecraft:item", first.str("id")?)?;
                    (item != 0 && first.int("count").unwrap_or(1) > 0).then_some(Charged {
                        item,
                        count: l.len().min(3) as u8,
                        potion: own.and_then(potion_of),
                        firework: own
                            .and_then(|c| c.compound("minecraft:fireworks"))
                            .and_then(crate::fireworks::rocket_from),
                    })
                }),
            ominous: components
                .and_then(|c| c.int("minecraft:ominous_bottle_amplifier"))
                .map(|a| a.clamp(0, 4) as u8),
            instrument: components
                .and_then(|c| c.str("minecraft:instrument"))
                .and_then(|n| instrument_registry()?.id_of(&full_id(n)))
                .map(|i| i as u8),
        };
        stack.extra = components.and_then(|c| crate::item_extras::beyond(c, &stack));
        stack
    }
}

/// The potion named in a stack's components.
fn potion_of(components: &Compound) -> Option<u8> {
    match components.get("minecraft:potion_contents")? {
        // A potion name alone is the short form.
        Tag::String(name) => crate::potions::id(&full_id(name)),
        Tag::Compound(c) => crate::potions::id(&full_id(c.str("potion")?)),
        _ => None,
    }
}

macro_rules! fields {
    ($($field:ident: $($name:literal)|+;)*) => {
        impl Stack {
            /// Whether the component `name` has a field of its own here.
            pub fn has_field(name: &str) -> bool {
                match name {
                    $($($name)|+ => true,)*
                    _ => false,
                }
            }

            /// Whether two stacks agree in the field for the component `name`.
            pub fn same_field(&self, other: &Stack, name: &str) -> bool {
                match name {
                    $($($name)|+ => self.$field == other.$field,)*
                    _ => true,
                }
            }

            /// Empties the field for the component `name`.
            pub fn clear_field(&mut self, name: &str) {
                match name {
                    $($($name)|+ => self.$field = Stack::EMPTY.$field,)*
                    _ => {}
                }
            }
        }
    };
}

fields! {
    damage: "minecraft:damage";
    enchants: "minecraft:enchantments" | "minecraft:stored_enchantments";
    repair_cost: "minecraft:repair_cost";
    trim: "minecraft:trim";
    potion: "minecraft:potion_contents";
    name: "minecraft:custom_name";
    color: "minecraft:dyed_color";
    lodestone: "minecraft:lodestone_tracker";
    map_id: "minecraft:map_id";
    map_post: "minecraft:map_post_processing";
    map_target: "minecraft:map_decorations";
    stew: "minecraft:suspicious_stew_effects";
    ominous: "minecraft:ominous_bottle_amplifier";
    instrument: "minecraft:instrument";
    charged: "minecraft:charged_projectiles";
    sherds: "minecraft:pot_decorations";
    book: "minecraft:writable_book_content" | "minecraft:written_book_content";
    patterns: "minecraft:banner_patterns";
    base_color: "minecraft:base_color";
    firework: "minecraft:firework_explosion" | "minecraft:fireworks";
    bucket: "minecraft:bucket_entity_data" | "minecraft:axolotl/variant"
        | "minecraft:salmon/size" | "minecraft:tropical_fish/pattern"
        | "minecraft:tropical_fish/base_color" | "minecraft:tropical_fish/pattern_color";
}

/// The faces of a decorated pot as `pot_decorations` names them, in the order of
/// [`Stack::sherds`].
const POT_FACES: [&str; 4] = ["back", "left", "right", "front"];

/// The sides of a pot as its component and the placed pot have them.
pub fn pot_faces(sides: [u16; 4]) -> Compound {
    let mut faces = Compound::new();
    for (face, item) in POT_FACES.iter().zip(sides) {
        let name = ItemInfo::get(i32::from(item)).map_or("minecraft:brick", |i| i.name);
        faces.insert(*face, Compound::new().with("id", name));
    }
    faces
}

/// The sides of a pot from its component: since 26.3 a stack for each face, before that
/// a list of item names. A face without one is plain brick. `None` if a face holds more
/// than a plain item, which only the component itself can say.
pub fn pot_sides(tag: &Tag) -> Option<[u16; 4]> {
    let brick = ItemInfo::id_of("minecraft:brick")?;
    let mut sides = [brick; 4];
    match tag {
        Tag::List(l) => {
            for (side, t) in sides.iter_mut().zip(l) {
                *side = t.as_str().and_then(ItemInfo::id_of_saved).unwrap_or(brick);
            }
        }
        Tag::Compound(c) => {
            for (side, face) in sides.iter_mut().zip(POT_FACES) {
                let Some(stack) = c.compound(face) else {
                    continue;
                };
                *side = ItemInfo::id_of_saved(stack.str("id")?)?;
                if stack.get("components").is_some() || stack.int("count").unwrap_or(1) != 1 {
                    return None;
                }
            }
        }
        _ => return None,
    }
    Some(sides.map(|id| id as u16))
}

/// Stacks as a saved item list: each entry is a stack with a `Slot` byte.
pub fn items_to_nbt(stacks: impl IntoIterator<Item = (usize, Stack)>) -> Vec<Tag> {
    stacks
        .into_iter()
        .filter(|(_, s)| !s.is_empty())
        .map(|(slot, s)| Tag::Compound(s.to_nbt().with("Slot", slot as i8)))
        .collect()
}

/// Reads a saved item list as `(slot, stack)` pairs.
pub fn items_from_nbt(list: &[Tag]) -> Vec<(usize, Stack)> {
    list.iter()
        .filter_map(Tag::as_compound)
        .filter_map(|c| {
            let slot = usize::try_from(c.int("Slot")? as i8).ok()?;
            let stack = Stack::from_nbt(c);
            (!stack.is_empty()).then_some((slot, stack))
        })
        .collect()
}

/// What a client says is in a slot: the item, the count and which components it has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Claim {
    item: i32,
    count: i32,
    /// The component types added and removed, mixed into one number whatever their order.
    kinds: u64,
}

impl Claim {
    /// Notes a component by its type.
    pub fn add(&mut self, kind: i32, removed: bool) {
        // SplitMix64's mixing step spreads the types over all bits.
        let mut z = (i64::from(kind) as u64 * 2 + u64::from(removed) + 1)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        self.kinds = self.kinds.wrapping_add(z ^ (z >> 27));
    }
}

impl From<Stack> for Claim {
    fn from(stack: Stack) -> Claim {
        if stack.is_empty() {
            return Claim::default();
        }
        let mut claim = Claim {
            item: stack.item,
            count: stack.count,
            kinds: 0,
        };
        if stack == Stack::new(stack.item, stack.count) {
            return claim;
        }
        for (key, value) in stack.components().iter() {
            let removed = key.starts_with('!');
            let name = key.trim_start_matches('!');
            // What clients are not told of they do not have.
            if let Some(kind) = crate::components::id_of(name)
                .filter(|_| removed || crate::components::encode(name, value).is_some())
            {
                claim.add(kind, removed);
            }
        }
        claim
    }
}

/// Appends a stack in the protocol's slot format: count, item, then the components that
/// differ from the item's defaults.
pub fn write_stack(packet: Writer, stack: Stack) -> Writer {
    if stack.is_empty() {
        return packet.varint(0);
    }
    write_components(packet.varint(stack.count).varint(stack.item), &stack)
}

/// Appends a stack the way 26.3 writes item stack templates (the result of a recipe in a
/// slot display): item, count, then the components. A template is never empty.
pub fn write_template(packet: Writer, stack: Stack) -> Writer {
    write_components(packet.varint(stack.item).varint(stack.count), &stack)
}

/// Appends the components of a stack that differ from its item's defaults, for stacks
/// inside other components.
pub fn put_components(stack: &Stack, out: &mut Vec<u8>) {
    out.extend(write_components(Writer::raw(), stack).into_bytes());
}

/// The components of a stack that differ from its item's defaults.
fn write_components(packet: Writer, stack: &Stack) -> Writer {
    let Some(extra) = stack.extra else {
        return write_fields(packet, stack, None);
    };
    let applied = extra.applied(stack);
    write_fields(packet, &applied.rest, Some(&applied))
}

fn write_fields(packet: Writer, stack: &Stack, extra: Option<&Applied>) -> Writer {
    // Both counts come first (components to add, then to remove), then the components.
    let damaged = stack.damage > 0;
    let enchanted = !stack.enchants.is_empty();
    let worked = stack.repair_cost > 0;
    let trimmed = stack.trim.is_some();
    let brewed = stack.potion.is_some();
    let named = stack.name.is_some();
    let dyed = stack.color.is_some();
    let lodestone = stack.lodestone.is_some();
    let mapped = stack.map_id.is_some();
    let processing = stack.map_post.is_some();
    let targeted = stack.map_target.is_some();
    let stewed = stack.stew.is_some();
    let ominous = stack.ominous.is_some();
    let horned = stack.instrument.is_some();
    let loaded = stack.charged.is_some();
    let booked = stack.book.is_some();
    let patterned = stack.patterns.is_some();
    let fired = stack.firework.is_some();
    let based = stack.base_color.is_some();
    let added = i32::from(damaged)
        + i32::from(processing)
        + i32::from(dyed)
        + i32::from(enchanted)
        + i32::from(worked)
        + i32::from(trimmed)
        + i32::from(brewed)
        + i32::from(named)
        + i32::from(lodestone)
        + i32::from(mapped)
        + i32::from(targeted)
        + i32::from(stewed)
        + i32::from(ominous)
        + i32::from(horned)
        + i32::from(loaded)
        + i32::from(booked)
        + i32::from(patterned)
        + i32::from(fired)
        + i32::from(based)
        + crate::buckets::count(stack.bucket);
    let (more, removed) = extra.map_or((0, 0), Applied::counts);
    let mut packet = packet.varint(added + more).varint(removed);
    if damaged {
        packet = packet.varint(component::DAMAGE).varint(stack.damage);
    }
    if enchanted {
        let kind = if stack.stores_enchantments() {
            component::STORED_ENCHANTMENTS
        } else {
            component::ENCHANTMENTS
        };
        packet = stack.enchants.write(packet.varint(kind));
    }
    if worked {
        packet = packet
            .varint(component::REPAIR_COST)
            .varint(stack.repair_cost);
    }
    if let Some(name) = &stack.name {
        // A text component, as a plain NBT string.
        packet = packet.varint(component::CUSTOM_NAME).text(name);
    }
    if let Some(potion) = stack.potion {
        // The potion, then no custom colour, no custom effects and no custom name.
        packet = packet
            .varint(component::POTION_CONTENTS)
            .bool(true)
            .varint(i32::from(potion))
            .bool(false)
            .varint(0)
            .bool(false);
    }
    if let Some(color) = stack.color {
        packet = packet.varint(component::DYED_COLOR).i32(color);
    }
    if let Some(trim) = stack.trim {
        // Registry holders: the entry's ID plus one (zero would be an inline value).
        packet = packet
            .varint(component::TRIM)
            .varint(i32::from(trim.material) + 1)
            .varint(i32::from(trim.pattern) + 1);
    }
    if let Some(tracker) = stack.lodestone {
        packet = packet.varint(component::LODESTONE_TRACKER);
        packet = if tracker.lost {
            packet.bool(false)
        } else {
            packet
                .bool(true)
                .string(tracker.dimension)
                .position(tracker.pos)
        };
        packet = packet.bool(tracker.tracked);
    }
    if let Some(map_id) = stack.map_id {
        packet = packet.varint(component::MAP_ID).varint(map_id);
    }
    if let Some(post) = stack.map_post {
        packet = packet
            .varint(component::MAP_POST_PROCESSING)
            .varint(i32::from(post));
    }
    if let Some(target) = stack.map_target {
        packet = packet
            .varint(component::MAP_DECORATIONS)
            .bytes(&levitas_nbt::to_network(&Tag::Compound(target.to_nbt())));
    }
    if let Some((effect, duration)) = stack.stew {
        packet = packet
            .varint(component::SUSPICIOUS_STEW_EFFECTS)
            .varint(1)
            .varint(i32::from(effect))
            .varint(duration);
    }
    if let Some(amp) = stack.ominous {
        packet = packet
            .varint(component::OMINOUS_BOTTLE_AMPLIFIER)
            .varint(i32::from(amp));
    }
    if stack.patterns.is_some() {
        packet = crate::banners::write(packet.varint(component::BANNER_PATTERNS), stack.patterns);
    }
    if stack.firework.is_some() {
        let f = crate::fireworks::get(stack.firework);
        packet = if stack.is_named("minecraft:firework_star") {
            crate::fireworks::write_star(packet.varint(component::FIREWORK_EXPLOSION), &f)
        } else {
            crate::fireworks::write_rocket(packet.varint(component::FIREWORKS), &f)
        };
    }
    if let Some(c) = stack.base_color {
        packet = packet.varint(component::BASE_COLOR).varint(i32::from(c));
    }
    if let Some(book) = stack.book {
        let written = stack.is_written_book();
        let id = if written {
            component::WRITTEN_BOOK_CONTENT
        } else {
            component::WRITABLE_BOOK_CONTENT
        };
        packet =
            crate::books::write_component(packet.varint(id), &crate::books::get(book), written);
    }
    // A pot's sides (`stack.sherds`) are not sent: see `components::UNSENT`.
    if let Some(c) = stack.charged {
        packet = packet
            .varint(component::CHARGED_PROJECTILES)
            .varint(i32::from(c.count));
        for _ in 0..c.count {
            packet = write_template(packet, c.stack());
        }
    }
    if let Some(i) = stack.instrument {
        // A registry holder: the ID plus one.
        packet = packet
            .varint(component::INSTRUMENT)
            .varint(i32::from(i) + 1);
    }
    let packet = crate::buckets::write(packet, stack.bucket);
    let Some(extra) = extra else {
        return packet;
    };
    let mut parts = Vec::new();
    extra.put_set(&mut parts);
    extra.put_removed(&mut parts);
    packet.bytes(&parts)
}

pub struct Inventory {
    pub slots: [Stack; SLOTS],
    /// The stack on the cursor while the inventory screen is open.
    pub carried: Stack,
    /// Increases with every change the server sends, as the protocol expects.
    pub state_id: i32,
}

impl Inventory {
    pub fn new() -> Self {
        Self {
            slots: [Stack::EMPTY; SLOTS],
            carried: Stack::EMPTY,
            state_id: 0,
        }
    }

    pub fn held(&self, hotbar_slot: usize) -> Stack {
        self.slots[HOTBAR + hotbar_slot]
    }

    /// Adds items the way vanilla does: onto matching stacks first, then into empty
    /// slots, hotbar before main inventory. Returns the slots changed and how many items
    /// did not fit.
    pub fn add(&mut self, stack: Stack) -> (Vec<usize>, i32) {
        let max = stack.max_stack();
        let mut count = stack.count;
        let order: Vec<usize> = (HOTBAR..HOTBAR + 9).chain(9..HOTBAR).collect();
        let mut changed = Vec::new();
        for &slot in &order {
            let s = &mut self.slots[slot];
            if count > 0 && !s.is_empty() && s.same_kind(&stack) && s.count < max {
                let moved = count.min(max - s.count);
                s.count += moved;
                count -= moved;
                changed.push(slot);
            }
        }
        for &slot in &order {
            if count > 0 && self.slots[slot].is_empty() {
                let moved = count.min(max);
                self.slots[slot] = stack.with_count(moved);
                count -= moved;
                changed.push(slot);
            }
        }
        (changed, count)
    }

    /// Removes up to `amount` items from a slot and returns them.
    pub fn take(&mut self, slot: usize, amount: i32) -> Stack {
        let s = &mut self.slots[slot];
        if s.is_empty() {
            return Stack::EMPTY;
        }
        let taken = amount.min(s.count);
        let removed = s.with_count(taken);
        *s = s.with_count(s.count - taken);
        removed
    }

    /// Empties the inventory, returning everything that was in it.
    pub fn drain(&mut self) -> Vec<Stack> {
        let all = self
            .slots
            .iter()
            .chain([&self.carried])
            .copied()
            .filter(|s| !s.is_empty())
            .collect();
        self.slots = [Stack::EMPTY; SLOTS];
        self.carried = Stack::EMPTY;
        all
    }

    fn next_state_id(&mut self) -> i32 {
        self.state_id = self.state_id.wrapping_add(1) & 0x7FFF;
        self.state_id
    }

    /// Updates one slot of the player inventory window.
    pub fn set_slot_packet(&mut self, slot: usize) -> Writer {
        let stack = self.slots[slot];
        self.window_slot_packet(0, slot, stack)
    }

    /// Updates one slot of any window the player has open.
    pub fn window_slot_packet(&mut self, window: i32, slot: usize, stack: Stack) -> Writer {
        use levitas_registry::packet::play::clientbound;
        let state_id = self.next_state_id();
        let packet = Writer::packet(clientbound::CONTAINER_SET_SLOT)
            .varint(window)
            .varint(state_id)
            .i16(slot as i16);
        write_stack(packet, stack)
    }

    /// The whole player inventory window.
    pub fn content_packet(&mut self) -> Writer {
        let slots = self.slots;
        self.window_content_packet(0, &slots)
    }

    /// Every slot of a window, plus the cursor stack.
    pub fn window_content_packet(&mut self, window: i32, slots: &[Stack]) -> Writer {
        use levitas_registry::packet::play::clientbound;
        let state_id = self.next_state_id();
        let mut packet = Writer::packet(clientbound::CONTAINER_SET_CONTENT)
            .varint(window)
            .varint(state_id)
            .varint(slots.len() as i32);
        for &s in slots {
            packet = write_stack(packet, s);
        }
        write_stack(packet, self.carried)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str) -> i32 {
        ItemInfo::id_of(name).unwrap()
    }

    #[test]
    fn add_fills_stacks_then_hotbar_then_main() {
        let mut inv = Inventory::new();
        let dirt = item("minecraft:dirt");
        assert_eq!(inv.add(Stack::new(dirt, 70)), (vec![HOTBAR, HOTBAR + 1], 0));
        assert_eq!(inv.slots[HOTBAR], Stack::new(dirt, 64));
        assert_eq!(inv.slots[HOTBAR + 1], Stack::new(dirt, 6));
        assert_eq!(inv.add(Stack::new(dirt, 10)), (vec![HOTBAR + 1], 0));
        assert_eq!(inv.slots[HOTBAR + 1].count, 16);
    }

    #[test]
    fn unstackable_items_take_one_slot_each() {
        let mut inv = Inventory::new();
        let pickaxe = item("minecraft:iron_pickaxe");
        let (changed, left) = inv.add(Stack::new(pickaxe, 2));
        assert_eq!(changed.len(), 2);
        assert_eq!(left, 0);
    }

    #[test]
    fn full_inventory_reports_leftover() {
        let mut inv = Inventory::new();
        let stone = item("minecraft:stone");
        let (_, left) = inv.add(Stack::new(stone, 64 * 37));
        assert_eq!(left, 64);
    }

    #[test]
    fn take() {
        let mut inv = Inventory::new();
        let dirt = item("minecraft:dirt");
        inv.add(Stack::new(dirt, 5));
        assert_eq!(inv.take(HOTBAR, 2), Stack::new(dirt, 2));
        assert_eq!(inv.slots[HOTBAR], Stack::new(dirt, 3));
        assert_eq!(inv.take(HOTBAR, 9), Stack::new(dirt, 3));
        assert!(inv.slots[HOTBAR].is_empty());
    }

    #[test]
    fn damaged_tools_keep_their_damage() {
        let mut inv = Inventory::new();
        let pickaxe = Stack {
            damage: 12,
            ..Stack::new(item("minecraft:iron_pickaxe"), 1)
        };
        inv.add(pickaxe);
        assert_eq!(inv.slots[HOTBAR], pickaxe);
        let nbt = pickaxe.to_nbt();
        assert_eq!(Stack::from_nbt(&nbt), pickaxe);
        // Damaged and undamaged copies do not merge.
        let dirt = item("minecraft:dirt");
        assert!(Stack::new(dirt, 1).same_kind(&Stack::new(dirt, 5)));
        assert!(!pickaxe.same_kind(&Stack::new(pickaxe.item, 1)));
    }

    #[test]
    fn slots_list_both_component_counts_before_the_components() {
        let sword = item("minecraft:netherite_sword");
        let mut stack = Stack::new(sword, 1);
        stack.damage = 1;
        let damaged = write_stack(Writer::packet(0), stack).into_frame();
        let expected = Writer::packet(0)
            .varint(1)
            .varint(sword)
            .varint(1) // components to add
            .varint(0) // components to remove
            .varint(component::DAMAGE)
            .varint(1)
            .into_frame();
        assert_eq!(damaged, expected);
        let fresh = write_stack(Writer::packet(0), Stack::new(sword, 1)).into_frame();
        let expected = Writer::packet(0)
            .varint(1)
            .varint(sword)
            .varint(0)
            .varint(0)
            .into_frame();
        assert_eq!(fresh, expected);
    }

    #[test]
    fn enchanted_stacks_send_and_save_their_enchantments() {
        let sharpness = crate::enchanting::enchantment_id("minecraft:sharpness").unwrap();
        let mut stack = Stack::new(item("minecraft:diamond_sword"), 1);
        stack.enchants.set(sharpness, 5);
        let sent = write_stack(Writer::packet(0), stack).into_frame();
        let expected = Writer::packet(0)
            .varint(1)
            .varint(stack.item)
            .varint(1)
            .varint(0)
            .varint(component::ENCHANTMENTS)
            .varint(1)
            .varint(sharpness)
            .varint(5)
            .into_frame();
        assert_eq!(sent, expected);
        assert_eq!(Stack::from_nbt(&stack.to_nbt()), stack);
        // Books store theirs.
        let mut book = Stack::new(item("minecraft:enchanted_book"), 1);
        book.enchants = stack.enchants;
        let nbt = book.to_nbt();
        assert!(nbt
            .compound("components")
            .unwrap()
            .compound("minecraft:stored_enchantments")
            .is_some());
        assert!(!stack.same_kind(&Stack::new(stack.item, 1)));
    }

    #[test]
    fn lodestone_compass_nbt_and_packet() {
        let compass = item("minecraft:compass");
        let tracker = LodestoneTracker {
            dimension: "minecraft:overworld",
            pos: BlockPos::new(10, 64, -20),
            tracked: true,
            lost: false,
        };
        let mut stack = Stack::new(compass, 1);
        stack.lodestone = Some(tracker);

        let nbt = stack.to_nbt();
        let loaded = Stack::from_nbt(&nbt);
        assert_eq!(loaded, stack);

        let sent = write_stack(Writer::packet(0), stack).into_frame();
        let expected = Writer::packet(0)
            .varint(1)
            .varint(compass)
            .varint(1) // 1 component added
            .varint(0) // 0 removed
            .varint(component::LODESTONE_TRACKER)
            .bool(true)
            .string("minecraft:overworld")
            .position(BlockPos::new(10, 64, -20))
            .bool(true)
            .into_frame();
        assert_eq!(sent, expected);
    }

    #[test]
    fn map_id_and_locked_nbt_and_packet() {
        let filled_map = item("minecraft:filled_map");
        let mut stack = Stack::new(filled_map, 1);
        stack.map_id = Some(42);
        stack.map_post = Some(MAP_LOCK);

        let nbt = stack.to_nbt();
        let loaded = Stack::from_nbt(&nbt);
        assert_eq!(loaded, stack);

        let sent = write_stack(Writer::packet(0), stack).into_frame();
        let expected = Writer::packet(0)
            .varint(1)
            .varint(filled_map)
            .varint(2) // the map ID and the post-processing mark
            .varint(0)
            .varint(component::MAP_ID)
            .varint(42)
            .varint(component::MAP_POST_PROCESSING)
            .varint(0) // lock
            .into_frame();
        assert_eq!(sent, expected);
    }

    #[test]
    fn explorer_map_target_saves_and_is_sent() {
        let map = item("minecraft:ocean_monument_map");
        let mut stack = Stack::new(map, 1);
        stack.map_id = Some(7);
        stack.map_target = Some(MapTarget {
            decoration: levitas_registry::map_decoration::MONUMENT as u8,
            x: -300,
            z: 812,
        });
        let nbt = stack.to_nbt();
        let deco = nbt
            .compound("components")
            .and_then(|c| c.compound("minecraft:map_decorations"))
            .and_then(|c| c.compound("+"))
            .unwrap();
        assert_eq!(deco.str("type"), Some("minecraft:monument"));
        assert_eq!(Stack::from_nbt(&nbt), stack);
        let sent = write_stack(Writer::packet(0), stack).into_frame();
        let tail = levitas_nbt::to_network(&Tag::Compound(stack.map_target.unwrap().to_nbt()));
        assert!(sent.ends_with(&tail));
    }

    #[test]
    fn items_saved_before_1_20_5_keep_their_data() {
        let old = Compound::new()
            .with("id", "minecraft:diamond_sword")
            .with("Count", 1i8)
            .with(
                "tag",
                Compound::new()
                    .with("Damage", 12)
                    .with("RepairCost", 3)
                    .with(
                        "Enchantments",
                        vec![Tag::Compound(
                            Compound::new()
                                .with("id", "minecraft:sharpness")
                                .with("lvl", 4i16),
                        )],
                    )
                    .with(
                        "display",
                        Compound::new().with("Name", "{\"text\":\"Old\",\"extra\":[\" Blade\"]}"),
                    ),
            );
        let s = Stack::from_nbt(&old);
        assert_eq!(s.item, item("minecraft:diamond_sword"));
        assert_eq!((s.count, s.damage, s.repair_cost), (1, 12, 3));
        assert_eq!(s.enchants.level_of("minecraft:sharpness"), 4);
        assert_eq!(s.name, Some("Old Blade"));
        let book = Compound::new()
            .with("id", "minecraft:enchanted_book")
            .with("Count", 1i8)
            .with(
                "tag",
                Compound::new().with(
                    "StoredEnchantments",
                    vec![Tag::Compound(
                        Compound::new()
                            .with("id", "minecraft:mending")
                            .with("lvl", 1i16),
                    )],
                ),
            );
        assert_eq!(
            Stack::from_nbt(&book)
                .enchants
                .level_of("minecraft:mending"),
            1
        );
        let stack = Compound::new()
            .with("id", "minecraft:cobblestone")
            .with("Count", 37i8);
        assert_eq!(Stack::from_nbt(&stack).count, 37);
    }

    #[test]
    fn components_levitas_does_not_handle_are_saved_back() {
        let saved = Compound::new()
            .with("id", "minecraft:diamond_sword")
            .with("count", 1)
            .with(
                "components",
                Compound::new()
                    .with("minecraft:damage", 3)
                    .with("minecraft:custom_data", Compound::new().with("shop_id", 42))
                    .with("minecraft:rarity", "epic")
                    .with("minecraft:unbreakable", Compound::new()),
            );
        let stack = Stack::from_nbt(&saved);
        assert_eq!(stack.damage, 3);
        assert!(stack.extra.is_some());
        let back = stack.to_nbt();
        let c = back.compound("components").unwrap();
        assert_eq!(
            c.compound("minecraft:custom_data")
                .and_then(|d| d.int("shop_id")),
            Some(42)
        );
        assert_eq!(c.str("minecraft:rarity"), Some("epic"));
        assert!(c.get("minecraft:unbreakable").is_some());
        assert_eq!(c.int("minecraft:damage"), Some(3));
        // Two such swords still stack with each other, not with plain ones.
        assert!(stack.same_kind(&Stack::from_nbt(&saved)));
        assert!(!stack.same_kind(&Stack::new(stack.item, 1)));
        // Clients are told of all of them.
        let sent = write_stack(Writer::packet(0), stack).into_frame();
        let custom = levitas_nbt::to_network(&Tag::Compound(Compound::new().with("shop_id", 42)));
        let expected = Writer::packet(0)
            .varint(1)
            .varint(stack.item)
            .varint(4)
            .varint(0)
            .varint(component::DAMAGE)
            .varint(3)
            .varint(component::CUSTOM_DATA)
            .bytes(&custom)
            .varint(component::RARITY)
            .varint(3)
            .varint(component::UNBREAKABLE)
            .into_frame();
        assert_eq!(sent, expected);
    }
}
