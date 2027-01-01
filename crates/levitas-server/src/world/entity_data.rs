//! Any entity, whatever map of the world it is in, as commands see it: what it is and
//! where, its tags (Minecraft Wiki: Commands/tag), and its data as NBT, which `/data` and
//! others read and change (Entity format).

use levitas_nbt::{Compound, Tag};

use super::saved_entities::{doubles, triple_of, uuid_ints};
use super::*;
use crate::text::Text;

/// The most tags an entity can have.
pub const MAX_TAGS: usize = 1024;

/// What there is to know of an entity at a glance.
#[derive(Clone, Copy)]
pub(super) struct Seen<'a> {
    pub id: i32,
    pub uuid: u128,
    /// Its entity type.
    pub kind: &'a str,
    pub pos: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    /// The name it was given.
    pub name: Option<&'a str>,
    pub player: Option<&'a Player>,
}

impl Seen<'_> {
    /// What it is called in English: by its name, or else by its kind.
    pub fn called(&self) -> String {
        match self.name {
            Some(n) => n.to_owned(),
            None => title(self.kind),
        }
    }

    /// How chat shows it, without its team's colours.
    pub fn text(&self) -> Text {
        let name = match self.name {
            Some(n) => crate::names::shown(n),
            None => kind_text(self.kind),
        };
        let uuid = uuid_string(self.uuid);
        let mut hover = Compound::new()
            .with("action", "show_entity")
            .with("id", self.kind)
            .with("uuid", uuid.as_str());
        if self.name.is_some() {
            hover.insert("name", name.tag().clone());
        }
        let shown = name.with("hover_event", hover);
        if self.player.is_none() {
            return shown.with("insertion", uuid);
        }
        let name = self.name.unwrap_or_default();
        shown.with("insertion", name).with(
            "click_event",
            Compound::new()
                .with("action", "suggest_command")
                .with("command", format!("/tell {name} ")),
        )
    }
}

/// `minecraft:iron_golem` as `Iron Golem`.
pub(super) fn title(id: &str) -> String {
    let path = id.split_once(':').map_or(id, |(_, p)| p);
    let mut out = String::new();
    for word in path.split('_') {
        let mut chars = word.chars();
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(chars.next().map(|c| c.to_ascii_uppercase()));
        out.push_str(chars.as_str());
    }
    out
}

/// The name of an entity type.
pub(super) fn kind_text(kind: &str) -> Text {
    Text::tr(
        &format!("entity.{}", kind.replace(':', ".")),
        &title(kind),
        Vec::new(),
    )
}

impl World {
    /// Shows `f` every entity of this dimension, players first.
    pub(super) fn each_entity<'a>(&'a self, players_only: bool, f: &mut dyn FnMut(Seen<'a>)) {
        for (&id, p) in &self.players {
            f(seen_player(id, p));
        }
        if players_only {
            return;
        }
        for (&id, m) in self.mobs.iter().filter(|(_, m)| m.alive()) {
            f(seen_mob(id, m));
        }
        let thing = |id: i32, kind: &'a str, uuid: u128, pos: [f64; 3]| Seen {
            id,
            uuid,
            kind,
            pos,
            yaw: 0.0,
            pitch: 0.0,
            name: None,
            player: None,
        };
        let own = |id: i32| id as u128;
        for (&id, i) in &self.items {
            f(thing(id, "minecraft:item", own(id), i.pos));
        }
        for (&id, b) in &self.boats {
            f(Seen {
                yaw: b.yaw(),
                ..thing(id, b.kind, b.uuid, b.pos)
            });
        }
        for (&id, c) in &self.carts {
            f(Seen {
                yaw: c.yaw,
                ..thing(id, c.kind.name(), c.uuid, c.pos)
            });
        }
        for (&id, s) in &self.armor_stands {
            f(Seen {
                yaw: s.yaw,
                ..thing(id, "minecraft:armor_stand", s.uuid, s.pos)
            });
        }
        for (&id, o) in &self.orbs {
            f(thing(id, "minecraft:experience_orb", own(id), o.pos));
        }
        for (&id, a) in &self.arrows {
            f(thing(id, a.type_name(), own(id), a.pos));
        }
        for (&id, t) in &self.tnt {
            f(thing(id, "minecraft:tnt", own(id), t.pos));
        }
        for (&id, b) in &self.falling_blocks {
            f(thing(id, "minecraft:falling_block", own(id), b.pos));
        }
        for (&id, c) in &self.crystals {
            f(thing(id, "minecraft:end_crystal", c.uuid, c.pos));
        }
        for (&id, t) in &self.thrown {
            f(thing(id, t.type_name(), own(id), t.pos));
        }
        for (&id, b) in &self.fireballs {
            f(thing(id, b.type_name(), own(id), b.pos));
        }
        for (&id, b) in &self.bullets {
            f(thing(id, "minecraft:shulker_bullet", own(id), b.pos()));
        }
        for (&id, b) in &self.bobbers {
            f(thing(id, "minecraft:fishing_bobber", own(id), b.pos));
        }
        for (&id, r) in &self.rockets {
            f(thing(id, "minecraft:firework_rocket", own(id), r.pos));
        }
        for (&id, h) in &self.hanging {
            f(thing(id, h.type_name(), h.uuid(), h.centre()));
        }
        for (&id, c) in &self.area_effect_clouds {
            f(thing(id, "minecraft:area_effect_cloud", own(id), c.pos));
        }
        for (&id, e) in &self.evoker_fangs {
            f(thing(id, "minecraft:evoker_fangs", own(id), e.pos));
        }
        for (&id, e) in &self.eyes {
            f(thing(id, "minecraft:eye_of_ender", own(id), e.pos()));
        }
        for (id, uuid, pos) in self.knots() {
            f(thing(id, "minecraft:leash_knot", uuid, pos));
        }
        for (&id, s) in &self.stills {
            f(s.seen(id));
        }
        if let Some(d) = self.fight.as_ref().and_then(|f| f.dragon.as_ref()) {
            f(Seen {
                yaw: d.heading as f32,
                ..thing(d.id, "minecraft:ender_dragon", d.uuid, d.pos)
            });
        }
    }

    /// The entity `id`, if it is in this dimension.
    pub(super) fn entity(&self, id: i32) -> Option<Seen<'_>> {
        if let Some(p) = self.players.get(&id) {
            return Some(seen_player(id, p));
        }
        if let Some(m) = self.mobs.get(&id) {
            return Some(seen_mob(id, m));
        }
        // The kinds there may be thousands of; the rest are few enough to go through.
        let thing = |kind, uuid, pos, yaw| Seen {
            id,
            uuid,
            kind,
            pos,
            yaw,
            pitch: 0.0,
            name: None,
            player: None,
        };
        let own = id as u128;
        if let Some(i) = self.items.get(&id) {
            return Some(thing("minecraft:item", own, i.pos, 0.0));
        }
        if let Some(o) = self.orbs.get(&id) {
            return Some(thing("minecraft:experience_orb", own, o.pos, 0.0));
        }
        if let Some(a) = self.arrows.get(&id) {
            return Some(thing(a.type_name(), own, a.pos, 0.0));
        }
        if let Some(s) = self.stills.get(&id) {
            return Some(s.seen(id));
        }
        let mut found = None;
        self.each_entity(false, &mut |s| {
            if s.id == id {
                found = Some(s);
            }
        });
        found
    }

    pub(super) fn uuid_of_entity(&self, id: i32) -> Option<u128> {
        self.entity(id).map(|s| s.uuid)
    }

    /// How chat shows an entity, its team's colours and all.
    pub(super) fn shown_name(&self, id: i32) -> Text {
        match self.entity(id) {
            Some(s) => self.dressed(&holder_of(&s), s.text()),
            None => Text::from("?"),
        }
    }

    /// The tags `/tag` gave an entity.
    pub(super) fn tags_of(&self, id: i32) -> Vec<String> {
        match self.players.get(&id) {
            Some(p) => {
                let list = p.saved_extra.list("Tags").unwrap_or_default().iter();
                list.filter_map(|t| Some(t.as_str()?.to_owned())).collect()
            }
            None => self.crossing.tags.get(&id).cloned().unwrap_or_default(),
        }
    }

    pub(super) fn set_tags(&mut self, id: i32, tags: Vec<String>) {
        if let Some(p) = self.players.get_mut(&id) {
            if tags.is_empty() {
                p.saved_extra.remove("Tags");
            } else {
                let tags: Vec<Tag> = tags.into_iter().map(Tag::from).collect();
                p.saved_extra.insert("Tags", tags);
            }
        } else if tags.is_empty() {
            self.crossing.tags.remove(&id);
        } else {
            self.crossing.tags.insert(id, tags);
        }
    }

    /// An entity's data as it would be saved.
    pub(super) fn entity_nbt(&self, id: i32) -> Option<Compound> {
        if let Some(p) = self.players.get(&id) {
            let mut nbt = p
                .to_nbt()
                .with("UUID", uuid_ints(p.profile.uuid))
                .with("Motion", doubles([0.0; 3]))
                .with("Dimension", self.dimension.name())
                .with("fall_distance", p.fall_distance);
            nbt.insert("Health", p.health);
            let held = p.inventory.slots[p.hand_slot(0)];
            if !held.is_empty() {
                nbt.insert("SelectedItem", held.to_nbt());
            }
            return Some(nbt);
        }
        let seen = self.entity(id)?;
        let nbt = if let Some(m) = self.mobs.get(&id) {
            super::jockeys::to_nbt(self, m)
        } else if let Some(i) = self.items.get(&id) {
            i.to_nbt()
        } else if let Some(b) = self.boats.get(&id) {
            super::vehicles::boat_nbt(self, b)
        } else if let Some(c) = self.carts.get(&id) {
            super::vehicles::cart_nbt(self, c)
        } else if let Some(s) = self.armor_stands.get(&id) {
            s.to_nbt()
        } else if let Some(o) = self.orbs.get(&id) {
            o.to_nbt()
        } else if let Some(a) = self.arrows.get(&id) {
            a.to_nbt(self.players.get(&a.shooter).map(|p| p.profile.uuid))
        } else if let Some(t) = self.tnt.get(&id) {
            t.to_nbt()
        } else if let Some(f) = self.falling_blocks.get(&id) {
            f.to_nbt()
        } else if let Some(t) = self.thrown.get(&id) {
            t.to_nbt()
        } else if let Some(h) = self.hanging.get(&id) {
            h.to_nbt()
        } else if let Some(c) = self.crystals.get(&id) {
            c.to_nbt()
        } else if let Some(s) = self.stills.get(&id) {
            s.to_nbt()
        } else if let Some(d) = self.fight.as_ref().and_then(|f| f.dragon.as_ref()) {
            d.to_nbt()
        } else {
            Compound::new()
        };
        let mut nbt = nbt;
        for (key, value) in [
            ("id", Tag::from(seen.kind)),
            ("UUID", uuid_ints(seen.uuid).into()),
            ("Pos", doubles(seen.pos).into()),
            ("Motion", doubles([0.0; 3]).into()),
            (
                "Rotation",
                vec![Tag::Float(seen.yaw), Tag::Float(seen.pitch)].into(),
            ),
        ] {
            if nbt.get(key).is_none() {
                nbt.insert(key, value);
            }
        }
        match self.crossing.saved(id, nbt) {
            Tag::Compound(c) => Some(c),
            _ => None,
        }
    }

    /// Changes an entity to be what `nbt` says, which its own data was changed into; it
    /// stays the same entity. Players are never changed so.
    pub(super) fn set_entity_nbt(&mut self, id: i32, nbt: &Compound) -> bool {
        let tags: Vec<String> = nbt
            .list("Tags")
            .unwrap_or_default()
            .iter()
            .filter_map(|t| Some(t.as_str()?.to_owned()))
            .take(MAX_TAGS)
            .collect();
        if self.players.contains_key(&id) {
            return false;
        }
        let mut nbt = nbt.clone();
        // Out of the world nothing can be put.
        if let Some(pos) = triple_of(&nbt, "Pos") {
            let fine = pos[0].abs() < 3e7 && pos[2].abs() < 3e7 && pos[1].abs() < 2e7;
            if !fine {
                nbt.insert("Pos", doubles(self.entity(id).map_or([0.0; 3], |s| s.pos)));
            }
        }
        let motion =
            triple_of(&nbt, "Motion").map(|m| m.map(|v| if v.abs() > 10.0 { 0.0 } else { v }));
        let done = if let Some(old) = self.mobs.get(&id) {
            let (uuid, age_seen) = (old.uuid, old.age);
            if nbt.float("Health").is_some_and(|h| h <= 0.0) {
                self.kill_by_command(id);
                return true;
            }
            // It stays what it is.
            nbt.insert("id", old.kind.name());
            let Some(mut mob) = mobs::Mob::from_nbt(&nbt, &mut self.rng) else {
                return false;
            };
            mob.health = mob.health.min(mob.max_health());
            mob.uuid = uuid;
            mob.age = nbt.int("Age").map_or(age_seen, |a| a as i32);
            if let Some(v) = motion {
                mob.vel = v;
            }
            let mut old = self.mobs.remove(&id).expect("checked");
            keep_seats(&mut old, &mut mob);
            self.mobs.insert(id, mob);
            self.send_to_viewers(&old, items::remove_entity(id));
            super::anger::load(self, id, &nbt);
            self.track_leash(id);
            true
        } else if self.items.contains_key(&id) {
            replace(&mut self.items, id, items::ItemEntity::from_nbt(&nbt))
        } else if self.boats.contains_key(&id) {
            let boat = boats::Boat::from_nbt(&nbt, &mut self.rng);
            let made = boat.map(|mut b| {
                let old = &self.boats[&id];
                (b.rider, b.second, b.mobs) = (old.rider, old.second, old.mobs.clone());
                b
            });
            let packets = made.as_ref().map(|b| boats::spawn_packets(id, b));
            replace(&mut self.boats, id, made) && self.show_again(id, packets)
        } else if self.carts.contains_key(&id) {
            let cart = minecarts::Cart::from_nbt(&nbt, &mut self.rng);
            let made = cart.map(|mut c| {
                (c.rider, c.mob) = (self.carts[&id].rider, self.carts[&id].mob);
                c
            });
            let packets = made.as_ref().map(|c| minecarts::spawn_packets(id, c));
            replace(&mut self.carts, id, made) && self.show_again(id, packets)
        } else if self.armor_stands.contains_key(&id) {
            let made = armor_stands::ArmorStand::from_nbt(&nbt, &mut self.rng);
            let packets = made.as_ref().map(|s| armor_stands::spawn_packets(id, s));
            replace(&mut self.armor_stands, id, made) && self.show_again(id, packets)
        } else if self.hanging.contains_key(&id) {
            let made = hanging::Hanging::from_nbt(&nbt, &mut self.rng);
            let packets = made.as_ref().map(|h| hanging::spawn_packets(id, h));
            replace(&mut self.hanging, id, made) && self.show_again(id, packets)
        } else if self.orbs.contains_key(&id) {
            let made = experience::XpOrb::from_nbt(&nbt);
            let packets = made.as_ref().map(|o| experience::spawn_saved(id, o));
            replace(&mut self.orbs, id, made) && self.show_again(id, packets)
        } else if let Some(shooter) = self.arrows.get(&id).map(|a| a.shooter) {
            let made = arrows::Arrow::from_nbt(&nbt, Some(shooter));
            let packets = made.as_ref().map(|a| arrows::spawn_saved(id, a));
            replace(&mut self.arrows, id, made) && self.show_again(id, packets)
        } else if self.tnt.contains_key(&id) {
            let made = tnt::PrimedTnt::from_nbt(&nbt);
            let packets = made.as_ref().map(|t| tnt::spawn_packets(id, t));
            replace(&mut self.tnt, id, made) && self.show_again(id, packets)
        } else if self.falling_blocks.contains_key(&id) {
            // Shown again to whoever has the chunk.
            let made = falling::FallingBlock::from_nbt(&nbt);
            if made.is_some() {
                self.broadcast(items::remove_entity(id), None);
            }
            replace(&mut self.falling_blocks, id, made)
        } else if let Some(s) = self.stills.get_mut(&id) {
            s.change(&nbt);
            true
        } else {
            false
        };
        if done {
            self.set_tags(id, tags);
            match super::waypoints::read_icon(&nbt) {
                Some(icon) => self.crossing.icons.insert(id, icon),
                None => self.crossing.icons.remove(&id),
            };
        }
        done
    }

    fn show_again(&mut self, id: i32, packets: Option<impl IntoIterator<Item = Writer>>) -> bool {
        self.broadcast(items::remove_entity(id), None);
        for p in packets.into_iter().flatten() {
            self.broadcast(p, None);
        }
        true
    }

    /// Forgets the tags of entities that are gone.
    pub(super) fn prune_tags(&mut self) {
        if self.crossing.tags.is_empty() && self.crossing.icons.is_empty() {
            return;
        }
        let mut there = HashSet::default();
        self.each_entity(false, &mut |s| {
            there.insert(s.id);
        });
        self.crossing.tags.retain(|id, _| there.contains(id));
        self.crossing.icons.retain(|id, _| there.contains(id));
    }
}

/// Who rides a mob and what it rides stays so when its data changes.
fn keep_seats(old: &mut mobs::Mob, new: &mut mobs::Mob) {
    new.vehicle = old.vehicle;
    if let (Some(o), Some(n)) = (&old.horse, &mut new.horse) {
        (n.rider, n.ridden_for) = (o.rider, o.ridden_for);
    }
    if let Some(o) = old.jockey.as_mut() {
        let n = new.jockey.get_or_insert_with(Box::default);
        n.passengers = std::mem::take(&mut o.passengers);
        n.mount = o.mount;
    }
    happy_ghasts::keep_riders(old, new);
}

fn replace<T>(map: &mut super::entities::Entities<T>, id: i32, new: Option<T>) -> bool {
    let made = new.is_some();
    if let Some(new) = new {
        map.insert(id, new);
    }
    made
}

fn seen_player(id: i32, p: &Player) -> Seen<'_> {
    Seen {
        id,
        uuid: p.profile.uuid,
        kind: "minecraft:player",
        pos: p.pos,
        yaw: p.yaw,
        pitch: p.pitch,
        name: Some(&p.profile.name),
        player: Some(p),
    }
}

fn seen_mob(id: i32, m: &mobs::Mob) -> Seen<'_> {
    Seen {
        id,
        uuid: m.uuid,
        kind: m.kind.name(),
        pos: m.pos,
        yaw: m.yaw,
        pitch: 0.0,
        name: m.name,
        player: None,
    }
}

/// The name scoreboards and teams know it by.
pub(super) fn holder_of(s: &Seen) -> String {
    match s.player {
        Some(p) => p.profile.name.clone(),
        None => uuid_string(s.uuid),
    }
}

/// An entity that only stands where commands put it: markers, interactions and displays
/// (Minecraft Wiki: Marker, Interaction, Display). Clients are shown none of them yet, but
/// commands find them, and they are saved.
pub(super) struct Still {
    uuid: u128,
    pub(super) pos: [f64; 3],
    nbt: Compound,
}

const STILLS: [&str; 5] = [
    "minecraft:marker",
    "minecraft:interaction",
    "minecraft:block_display",
    "minecraft:item_display",
    "minecraft:text_display",
];

impl Still {
    pub(super) fn new(kind: &str, pos: [f64; 3], uuid: u128) -> Option<Still> {
        STILLS.contains(&kind).then(|| Still {
            uuid,
            pos,
            nbt: Compound::new().with("id", kind),
        })
    }

    pub(super) fn from_nbt(nbt: &Compound, rng: &mut Rng) -> Option<Still> {
        let kind = nbt.str("id")?;
        let uuid = nbt
            .int_array("UUID")
            .and_then(super::saved_entities::uuid_of)
            .unwrap_or_else(|| super::crystals::random_uuid(rng));
        let mut still = Still::new(kind, triple_of(nbt, "Pos")?, uuid)?;
        still.nbt = nbt.clone();
        Some(still)
    }

    pub(super) fn to_nbt(&self) -> Compound {
        self.nbt
            .clone()
            .with("UUID", uuid_ints(self.uuid))
            .with("Pos", doubles(self.pos))
    }

    fn look(&self) -> (f32, f32) {
        match self.nbt.list("Rotation").unwrap_or_default() {
            [yaw, pitch, ..] => (
                yaw.as_f64().unwrap_or(0.0) as f32,
                pitch.as_f64().unwrap_or(0.0) as f32,
            ),
            _ => (0.0, 0.0),
        }
    }

    pub(super) fn turn(&mut self, yaw: f32, pitch: f32) {
        self.nbt
            .insert("Rotation", vec![Tag::Float(yaw), Tag::Float(pitch)]);
    }

    fn change(&mut self, nbt: &Compound) {
        self.pos = triple_of(nbt, "Pos").unwrap_or(self.pos);
        let kind = self.nbt.str("id").unwrap_or_default().to_owned();
        self.nbt = nbt.clone();
        self.nbt.insert("id", kind);
        self.nbt.remove("Tags");
        self.nbt.remove(super::waypoints::ICON);
    }

    fn seen(&self, id: i32) -> Seen<'_> {
        let (yaw, pitch) = self.look();
        Seen {
            id,
            uuid: self.uuid,
            kind: self.nbt.str("id").unwrap_or("minecraft:marker"),
            pos: self.pos,
            yaw,
            pitch,
            name: self.nbt.str("CustomName"),
            player: None,
        }
    }
}
