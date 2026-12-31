//! Commands on players and entities wherever they are, following the Minecraft Wiki's
//! pages of the commands (`/tp`, `/kill`, `/give`, `/execute`, ...).
//!
//! A command runs in the dimension it is executed in, whose world looks up its targets
//! (`selectors.rs`). What is to be done to them is an [`Order`]. Those in this dimension
//! get it at once; for those elsewhere it is sent to their world, which answers with a
//! [`Tally`]. Once all have answered whoever ran the command, a player or the console, is
//! told, once. Nobody waits: an order is remembered under a number until then, and for a
//! few seconds at most.

use super::dimension::Dimension;
use super::effects::{effect_id, effect_name};
use super::progress_commands::{recipe_words, Scope};
use super::selectors::{by_dimension, full_name, mode_name, Selector};
use super::*;
use crate::enchanting::definition;
use crate::item_syntax::{item_predicate, item_stack, ItemInput, ItemPredicate};
use levitas_registry::Effect;

/// Ticks to wait for other dimensions to answer.
const PATIENCE: u64 = 100;
/// How often an order may follow a player from one dimension to the next.
const MAX_HOPS: u8 = 5;
/// Height of the eyes of a player, which `facing entity ... eyes` looks at.
const EYES: f64 = 1.62;

/// Who hears what came of a command.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum ReplyTo {
    Player { id: i32, name: String },
    Console,
}

/// Who runs a command, and where: `/execute` changes either.
#[derive(Debug, Clone)]
pub struct Source {
    pub(super) reply: ReplyTo,
    /// The name of whoever runs it.
    pub(super) name: String,
    /// The player or entity it is, and which dimension that is in; the console is none.
    pub(super) who: Option<(i32, Dimension)>,
    pub(super) dimension: Dimension,
    pub(super) pos: [f64; 3],
    pub(super) yaw: f32,
    pub(super) pitch: f32,
}

impl Source {
    pub(super) fn console() -> Source {
        Source {
            reply: ReplyTo::Console,
            name: "Server".to_owned(),
            who: None,
            dimension: Dimension::Overworld,
            pos: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
        }
    }

    /// Three coordinates: `~` ones count from here, `^` ones along where this looks.
    pub(super) fn coordinates(&self, words: &[&str]) -> Option<[f64; 3]> {
        let [x, y, z] = words else {
            return None;
        };
        if words.iter().any(|w| w.starts_with('^')) {
            let mut by = [0.0; 3];
            for (v, w) in by.iter_mut().zip(words) {
                *v = match w.strip_prefix('^')? {
                    "" => 0.0,
                    n => n.parse().ok().filter(|v: &f64| v.is_finite())?,
                };
            }
            let (yaw, pitch) = (
                f64::from(self.yaw).to_radians(),
                f64::from(self.pitch).to_radians(),
            );
            let ahead = [
                -yaw.sin() * pitch.cos(),
                -pitch.sin(),
                yaw.cos() * pitch.cos(),
            ];
            let up = [
                -yaw.sin() * pitch.sin(),
                pitch.cos(),
                yaw.cos() * pitch.sin(),
            ];
            let left = [yaw.cos(), 0.0, yaw.sin()];
            return Some(
                [0, 1, 2].map(|i| self.pos[i] + left[i] * by[0] + up[i] * by[1] + ahead[i] * by[2]),
            );
        }
        Some([
            coordinate(x, self.pos[0])?,
            coordinate(y, self.pos[1])?,
            coordinate(z, self.pos[2])?,
        ])
    }

    pub(super) fn block(&self, words: &[&str]) -> Option<BlockPos> {
        self.coordinates(words).map(super::block_index::cell_of)
    }

    /// A yaw and pitch, relative to where this looks with `~`.
    fn angles(&self, yaw: &str, pitch: &str) -> Option<(f32, f32)> {
        Some((
            coordinate(yaw, f64::from(self.yaw))? as f32,
            coordinate(pitch, f64::from(self.pitch))? as f32,
        ))
    }

    fn look_at(&self, at: [f64; 3]) -> (f32, f32) {
        look(self.pos, at)
    }
}

fn look(from: [f64; 3], at: [f64; 3]) -> (f32, f32) {
    let d = [0, 1, 2].map(|i| at[i] - from[i]);
    let flat = d[0].hypot(d[2]);
    (
        (-d[0]).atan2(d[2]).to_degrees() as f32,
        (-d[1]).atan2(flat).to_degrees() as f32,
    )
}

/// What a coordinate argument can be: `~` and `~1.5` are relative to `own`.
pub(super) fn coordinate(word: &str, own: f64) -> Option<f64> {
    match word.strip_prefix('~') {
        Some("") => Some(own),
        Some(offset) => offset.parse::<f64>().ok().map(|o| own + o),
        None => word.parse().ok(),
    }
    .filter(|v: &f64| v.is_finite())
}

/// Whether a word is the start of a coordinate (`12`, `-3.5`, `~`, `~2`, `^1`).
pub(super) fn looks_like_coordinate(word: &str) -> bool {
    word.starts_with(['~', '^']) || word.parse::<f64>().is_ok()
}

/// What sending something to a player was about.
#[derive(Clone)]
pub enum Said {
    Title,
    Whisper(String),
    /// Nothing is said back.
    Nothing,
}

/// Something to be done to the targets of a command.
#[derive(Clone)]
pub enum Order {
    Kill,
    Give {
        stack: Stack,
        name: String,
        count: i32,
    },
    GameMode(u8),
    /// Takes items that pass, or anything, up to so many; with 0 it only counts.
    Clear {
        item: Option<ItemPredicate>,
        limit: Option<i32>,
    },
    AddEffect(Effect),
    /// Ends this effect, or all.
    ClearEffects(Option<i32>),
    Xp {
        amount: i32,
        levels: bool,
        set: bool,
    },
    AskXp {
        levels: bool,
    },
    Send {
        frames: Vec<Frame>,
        said: Said,
    },
    Sound {
        name: String,
        category: i32,
        at: Option<[f64; 3]>,
        volume: f32,
        pitch: f32,
        least: f32,
    },
    SpawnPoint {
        at: BlockPos,
        dimension: Dimension,
        yaw: f32,
    },
    Enchant {
        enchantment: i32,
        level: u32,
    },
    /// Grants or takes back advancements.
    Advancement {
        grant: bool,
        scope: Scope,
    },
    /// Teaches or takes back a recipe, or all.
    Recipe {
        give: bool,
        recipe: Option<String>,
    },
    Teleport {
        to: Dimension,
        pos: [f64; 3],
        look: Option<(f32, f32)>,
    },
}

/// What came of an order in one dimension, or all together.
#[derive(Debug, Clone, Default)]
pub struct Tally {
    /// Whom it worked for.
    names: Vec<String>,
    /// How many items, points or effects it was about.
    amount: i64,
}

impl Tally {
    fn add(&mut self, other: Tally) {
        self.names.extend(other.names);
        self.amount += other.amount;
    }
}

/// An order sent to another dimension.
pub struct Errand {
    from: Dimension,
    ticket: u64,
    order: Order,
    ids: Vec<i32>,
    /// Entities it is for beside those.
    also: Option<Selector>,
    hops: u8,
}

/// Players and entities to be taken to someone who is in another dimension.
pub struct Fetch {
    from: Dimension,
    ticket: u64,
    to: i32,
    groups: Vec<(Dimension, Vec<i32>)>,
    hops: u8,
}

/// A command going on in another dimension.
pub struct Relay {
    src: Source,
    words: Vec<String>,
    /// It runs from where this player is.
    at: Option<i32>,
    hops: u8,
}

struct Pending {
    reply: ReplyTo,
    order: Order,
    tally: Tally,
    /// How many answers are missing.
    waiting: usize,
    since: u64,
}

/// The orders this dimension waits for answers to.
#[derive(Default)]
pub(super) struct Orders {
    last: u64,
    pending: HashMap<u64, Pending>,
    /// For players about to appear here.
    held: Vec<Event>,
}

/// What `/playsound` calls the kinds of sounds, in protocol order.
const CATEGORIES: [&str; 11] = [
    "master", "music", "record", "weather", "block", "hostile", "neutral", "player", "ambient",
    "voice", "ui",
];

impl World {
    /// The source of a command player `id` types.
    pub(super) fn source_of(&self, id: i32) -> Option<Source> {
        let p = self.players.get(&id)?;
        Some(Source {
            reply: ReplyTo::Player {
                id,
                name: p.profile.name.clone(),
            },
            name: p.profile.name.clone(),
            who: Some((id, self.dimension)),
            dimension: self.dimension,
            pos: p.pos,
            yaw: p.yaw,
            pitch: p.pitch,
        })
    }

    /// Tells whoever ran a command what came of it, wherever they are by now.
    pub(super) fn tell(&mut self, to: &ReplyTo, text: &str) {
        if text.is_empty() {
            return;
        }
        match to {
            ReplyTo::Console => info!("{text}"),
            ReplyTo::Player { id, .. } if self.players.contains_key(id) => {
                self.send(*id, system_chat(text));
            }
            ReplyTo::Player { name, .. } => self.direct_elsewhere(name, system_chat(text)),
        }
    }

    /// Goes on with a command in another dimension.
    pub(super) fn relay(&mut self, src: Source, words: &[&str], at: Option<i32>) -> String {
        let to = src.dimension;
        if to != self.dimension && !self.links.contains_key(&to) {
            return format!("Cannot reach {}", to.name());
        }
        let words = words.iter().map(|&w| w.to_owned()).collect();
        let relay = Box::new(Relay {
            src,
            words,
            at,
            hops: 0,
        });
        if to == self.dimension {
            self.relayed(relay);
        } else {
            self.post(to, Event::Relay(relay));
        }
        String::new()
    }

    pub(super) fn relayed(&mut self, mut r: Box<Relay>) {
        if let Some(id) = r.at {
            if self.is_expected(id) {
                self.orders.held.push(Event::Relay(r));
                return;
            }
            let Some(p) = self.players.get(&id) else {
                // They moved on.
                let there = self.tab.present().into_iter().find(|p| p.id == id);
                if let Some(p) = there.filter(|p| p.dimension != self.dimension) {
                    if r.hops < MAX_HOPS {
                        r.hops += 1;
                        r.src.dimension = p.dimension;
                        self.post(p.dimension, Event::Relay(r));
                    }
                }
                return;
            };
            r.src.pos = p.pos;
            (r.src.yaw, r.src.pitch) = (p.yaw, p.pitch);
        }
        let words: Vec<&str> = r.words.iter().map(String::as_str).collect();
        let said = self.run_line(&r.src, &words);
        self.tell(&r.src.reply, &said);
    }

    /// Whether player `id` is on their way into this dimension: waiting for its chunks,
    /// or sent but not even received yet.
    pub(super) fn is_expected(&self, id: i32) -> bool {
        !self.players.contains_key(&id)
            && (self.crossing.expects(id) || self.tab.place_of(id) == Some(self.dimension))
    }

    /// Handles an event again on the next tick, when someone may have appeared.
    pub(super) fn hold_event(&mut self, event: Event) {
        self.orders.held.push(event);
    }

    /// Gives `order` to whoever `who` picks. Returns what to say, which is nothing if
    /// other dimensions have to answer first.
    fn give_order(&mut self, src: &Source, who: &str, order: Order) -> String {
        let picked = Selector::parse(who).and_then(|s| {
            let entities = matches!(order, Order::Kill | Order::Teleport { .. });
            if !entities && s.takes_entities() && !who.starts_with("@s") {
                return Err("Only players may be affected by this command".to_owned());
            }
            self.choose(src, &s).map(|chosen| (s, chosen))
        });
        let (selector, chosen) = match picked {
            Ok(found) => found,
            Err(e) => return e,
        };
        let tally = self.carry_out(&order, &chosen.here);
        let mut errands: Vec<(Dimension, Vec<i32>)> = by_dimension(&chosen.away);
        if chosen.everywhere {
            for d in Dimension::ALL {
                if d != self.dimension && errands.iter().all(|(e, _)| *e != d) {
                    errands.push((d, Vec::new()));
                }
            }
        }
        errands.retain(|(d, _)| *d == self.dimension || self.links.contains_key(d));
        let ticket = self.expect_answers(src, &order, tally, errands.len());
        let Some(ticket) = ticket else {
            let done = self.orders.pending.remove(&self.orders.last);
            return done.map_or(String::new(), |p| said(&p.order, &p.tally, &p.reply));
        };
        for (d, ids) in errands {
            let errand = Errand {
                from: self.dimension,
                ticket,
                order: order.clone(),
                ids,
                also: chosen.everywhere.then(|| selector.clone()),
                hops: 0,
            };
            if d == self.dimension {
                self.errand_comes(Box::new(errand)); // waits until they are here
            } else {
                self.post(d, Event::Errand(Box::new(errand)));
            }
        }
        String::new()
    }

    /// Remembers an order until `waiting` answers came. `None` if there are none to
    /// wait for.
    fn expect_answers(
        &mut self,
        src: &Source,
        order: &Order,
        tally: Tally,
        waiting: usize,
    ) -> Option<u64> {
        self.orders.last += 1;
        let ticket = self.orders.last;
        self.orders.pending.insert(
            ticket,
            Pending {
                reply: src.reply.clone(),
                order: order.clone(),
                tally,
                waiting,
                since: self.tick,
            },
        );
        (waiting > 0).then_some(ticket)
    }

    /// An order from another dimension.
    pub(super) fn errand_comes(&mut self, errand: Box<Errand>) {
        if errand.ids.iter().any(|&id| self.is_expected(id)) {
            self.orders.held.push(Event::Errand(errand));
            return;
        }
        let Errand {
            from,
            ticket,
            order,
            ids,
            also,
            hops,
        } = *errand;
        let (mut here, gone): (Vec<i32>, Vec<i32>) =
            ids.into_iter().partition(|id| self.has_entity(*id));
        if let Some(selector) = also {
            here.extend(self.entities_for(&selector));
        }
        let tally = self.carry_out(&order, &here);
        // Whoever went on to yet another dimension meanwhile gets it there.
        let mut more = 0;
        if !gone.is_empty() && hops < MAX_HOPS {
            let mut away = self.tab.present();
            away.retain(|p| gone.contains(&p.id) && p.dimension != self.dimension);
            for (d, ids) in by_dimension(&away) {
                if self.links.contains_key(&d) {
                    more += 1;
                    let next = Errand {
                        from,
                        ticket,
                        order: order.clone(),
                        ids,
                        also: None,
                        hops: hops + 1,
                    };
                    self.post(d, Event::Errand(Box::new(next)));
                }
            }
        }
        self.answer(from, ticket, tally, more);
    }

    fn answer(&mut self, to: Dimension, ticket: u64, tally: Tally, more: usize) {
        if to == self.dimension {
            self.answered(ticket, tally, more);
        } else {
            self.post(
                to,
                Event::Answer {
                    ticket,
                    tally,
                    more,
                },
            );
        }
    }

    /// Another dimension tells what came of an order; `more` answers are yet to come.
    pub(super) fn answered(&mut self, ticket: u64, tally: Tally, more: usize) {
        let Some(p) = self.orders.pending.get_mut(&ticket) else {
            return;
        };
        p.tally.add(tally);
        p.waiting = (p.waiting + more).saturating_sub(1);
        if p.waiting == 0 {
            self.conclude(ticket);
        }
    }

    fn conclude(&mut self, ticket: u64) {
        if let Some(p) = self.orders.pending.remove(&ticket) {
            let text = said(&p.order, &p.tally, &p.reply);
            self.tell(&p.reply, &text);
        }
    }

    /// Orders for players who have appeared by now, and those nobody answers.
    pub(super) fn tick_orders(&mut self) {
        if !self.orders.held.is_empty() {
            for event in std::mem::take(&mut self.orders.held) {
                self.handle(event);
            }
        }
        if self.orders.pending.is_empty() {
            return;
        }
        let late: Vec<u64> = self
            .orders
            .pending
            .iter()
            .filter(|(_, p)| p.since + PATIENCE < self.tick)
            .map(|(&ticket, _)| ticket)
            .collect();
        for ticket in late {
            self.conclude(ticket);
        }
    }

    /// Someone in another dimension is to be joined: it is this world that knows where.
    pub(super) fn fetch_comes(&mut self, mut fetch: Box<Fetch>) {
        if self.is_expected(fetch.to) {
            self.orders.held.push(Event::Fetch(fetch));
            return;
        }
        let place = self.whereabouts(fetch.to);
        let Some((pos, look)) = place else {
            let there = self.tab.present().into_iter().find(|p| p.id == fetch.to);
            match there.filter(|p| p.dimension != self.dimension && fetch.hops < MAX_HOPS) {
                Some(p) => {
                    fetch.hops += 1;
                    if p.dimension == fetch.from || self.links.contains_key(&p.dimension) {
                        self.post(p.dimension, Event::Fetch(fetch));
                    }
                }
                None => {
                    for _ in 0..fetch.groups.len() {
                        self.answer(fetch.from, fetch.ticket, Tally::default(), 0);
                    }
                }
            }
            return;
        };
        let order = Order::Teleport {
            to: self.dimension,
            pos,
            look: Some(look),
        };
        for (d, ids) in fetch.groups {
            let errand = Box::new(Errand {
                from: fetch.from,
                ticket: fetch.ticket,
                order: order.clone(),
                ids,
                also: None,
                hops: 0,
            });
            if d == self.dimension {
                self.errand_comes(errand);
            } else {
                self.post(d, Event::Errand(errand));
            }
        }
    }

    fn has_entity(&self, id: i32) -> bool {
        self.players.contains_key(&id) || self.whereabouts(id).is_some()
    }

    /// Where a player or entity is, and which way it looks.
    fn whereabouts(&self, id: i32) -> Option<([f64; 3], (f32, f32))> {
        if let Some(p) = self.players.get(&id) {
            return Some((p.pos, (p.yaw, p.pitch)));
        }
        if let Some(m) = self.mobs.get(&id) {
            return Some((m.pos, (m.yaw, 0.0)));
        }
        let pos = self
            .items
            .get(&id)
            .map(|i| i.pos)
            .or_else(|| self.boats.get(&id).map(|b| b.pos))
            .or_else(|| self.carts.get(&id).map(|c| c.pos))
            .or_else(|| self.armor_stands.get(&id).map(|s| s.pos))
            .or_else(|| self.orbs.get(&id).map(|o| o.pos))
            .or_else(|| self.arrows.get(&id).map(|a| a.pos))
            .or_else(|| self.tnt.get(&id).map(|t| t.pos))
            .or_else(|| self.falling_blocks.get(&id).map(|f| f.pos))
            .or_else(|| self.crystals.get(&id).map(|c| c.pos))
            .or_else(|| self.dragon_with(id).map(|d| d.pos))?;
        Some((pos, (0.0, 0.0)))
    }

    /// Does what an order says to these players and entities of this dimension.
    fn carry_out(&mut self, order: &Order, ids: &[i32]) -> Tally {
        let mut tally = Tally::default();
        for &id in ids {
            let name = match self.players.get(&id) {
                Some(p) => p.profile.name.clone(),
                None => match self.mobs.get(&id) {
                    Some(m) => m.called().to_owned(),
                    None => "entity".to_owned(),
                },
            };
            if let Some(amount) = self.obey(order, id) {
                tally.names.push(name);
                tally.amount += amount;
            }
        }
        tally
    }

    /// Does it to one. `None` if it does not work for them.
    fn obey(&mut self, order: &Order, id: i32) -> Option<i64> {
        match order {
            Order::Kill => {
                self.kill_by_command(id);
                return Some(0);
            }
            &Order::Teleport { to, pos, look } => {
                return self.teleport_by_command(id, to, pos, look).then_some(0);
            }
            _ => {}
        }
        // The rest is for players.
        let p = self.players.get_mut(&id)?;
        Some(match order {
            Order::Kill | Order::Teleport { .. } => unreachable!("done above"),
            &Order::Give { stack, count, .. } => self.hand_out(id, stack, count),
            &Order::GameMode(mode) => {
                self.set_game_mode(id, mode);
                0
            }
            Order::Clear { item, limit } => {
                let taken = self.take_items(id, item.as_ref(), *limit);
                if taken == 0 {
                    return None;
                }
                taken
            }
            Order::AddEffect(effect) => {
                self.add_effect(
                    id,
                    Effect {
                        id: effect.id,
                        duration: effect.duration,
                        amplifier: effect.amplifier,
                    },
                );
                0
            }
            Order::ClearEffects(Some(effect)) => {
                if !self.remove_effect(id, *effect) {
                    return None;
                }
                1
            }
            Order::ClearEffects(None) => match self.clear_effects(id) {
                0 => return None,
                n => n as i64,
            },
            &Order::Xp {
                amount,
                levels,
                set,
            } => {
                match (set, levels) {
                    (false, true) => self.give_levels(id, amount),
                    (false, false) => self.give_xp(id, amount),
                    (true, _) => {
                        if !self.set_xp(id, amount, levels) {
                            return None;
                        }
                    }
                }
                0
            }
            Order::AskXp { levels } => i64::from(if *levels { p.xp_level } else { p.xp_points }),
            Order::Send { frames, .. } => {
                for f in frames {
                    p.deliver(f);
                }
                0
            }
            &Order::Sound {
                ref name,
                category,
                at,
                volume,
                pitch,
                least,
            } => {
                // Heard from as far as it is loud; further off only at the least volume.
                let mut from = at.unwrap_or(p.pos);
                let mut volume = volume;
                let d = [0, 1, 2].map(|i| from[i] - p.pos[i]);
                let far = d.iter().map(|v| v * v).sum::<f64>().sqrt();
                if far > 16.0 * f64::from(volume.max(1.0)) {
                    if least <= 0.0 {
                        return None;
                    }
                    volume = least;
                    from = [0, 1, 2].map(|i| p.pos[i] + d[i] / far * 2.0);
                }
                let sound = levitas_registry::sound_id(name)?;
                let fixed = |v: f64| (v * 8.0) as i32; // positions are sent in 1/8 blocks
                let seed = self.rng.next_u64() as i64;
                self.send(
                    id,
                    Writer::packet(clientbound::SOUND)
                        .varint(sound + 1)
                        .varint(category)
                        .i32(fixed(from[0]))
                        .i32(fixed(from[1]))
                        .i32(fixed(from[2]))
                        .f32(volume)
                        .f32(pitch)
                        .i64(seed),
                );
                0
            }
            &Order::SpawnPoint { at, dimension, yaw } => {
                p.respawn = Some(at);
                p.respawn_in = dimension;
                p.respawn_yaw = yaw;
                p.respawn_forced = true;
                0
            }
            &Order::Enchant { enchantment, level } => {
                let enchantment = definition(enchantment)?;
                let slot = p.hand_slot(0);
                let mut stack = p.inventory.slots[slot];
                if stack.is_empty()
                    || !enchantment.supports(stack.item)
                    || stack
                        .enchants
                        .iter()
                        .any(|(other, _)| other != enchantment.id && !enchantment.compatible(other))
                {
                    return None;
                }
                stack.enchants.set(enchantment.id, level);
                p.inventory.slots[slot] = stack;
                let update = p.inventory.set_slot_packet(slot);
                self.send(id, update);
                0
            }
            Order::Advancement { grant, scope } => {
                match self.change_advancements(id, *grant, scope) {
                    0 => return None,
                    n => n as i64,
                }
            }
            Order::Recipe { give, recipe } => {
                match self.change_recipes(id, *give, recipe.as_deref()) {
                    0 => return None,
                    n => n as i64,
                }
            }
        })
    }

    /// The dragon, if `id` is its.
    fn dragon_with(&self, id: i32) -> Option<&dragon::Dragon> {
        self.fight.as_ref()?.dragon.as_ref().filter(|d| d.id == id)
    }

    fn kill_by_command(&mut self, id: i32) {
        if self.players.contains_key(&id) {
            self.damage(id, f32::MAX, survival::Damage::Kill);
        } else if let Some(mut mob) = self.mobs.remove(&id) {
            self.kill_mob(id, &mut mob);
            self.mobs.insert(id, mob);
        } else if self.dragon_with(id).is_some() {
            // It still flies back to the portal to die, so the way out opens.
            self.hurt_dragon(f32::MAX, true, None);
        } else if self.crystals.contains_key(&id) {
            self.take_crystal(id);
        } else {
            // Whoever sits in it stays behind.
            for player in self.players_on(id) {
                self.get_off(player);
            }
            let mut aboard = self
                .boats
                .get(&id)
                .map(|b| b.mobs.clone())
                .unwrap_or_default();
            aboard.extend(self.carts.get(&id).and_then(|c| c.mob));
            for mob in aboard {
                self.take_out_of_vehicle(mob);
            }
            self.close_cart_viewers(id);
            let gone = self.items.remove(&id).is_some()
                || self.boats.remove(&id).is_some()
                || self.carts.remove(&id).is_some()
                || self.armor_stands.remove(&id).is_some()
                || self.orbs.remove(&id).is_some()
                || self.arrows.remove(&id).is_some()
                || self.tnt.remove(&id).is_some()
                || self.falling_blocks.remove(&id).is_some();
            if gone {
                self.broadcast(items::remove_entity(id), None);
            }
        }
    }

    fn teleport_by_command(
        &mut self,
        id: i32,
        to: Dimension,
        pos: [f64; 3],
        look: Option<(f32, f32)>,
    ) -> bool {
        if self.players.contains_key(&id) {
            self.get_off(id);
            self.wake_up(id);
            let p = self.players.get_mut(&id).expect("checked");
            if let Some((yaw, pitch)) = look {
                p.yaw = yaw;
                p.pitch = pitch.clamp(-90.0, 90.0);
            }
            if to != self.dimension {
                return self.travel(id, to, pos);
            }
            self.teleport(id, pos);
            return true;
        }
        if to != self.dimension {
            return self.send_mob(id, to, pos);
        }
        if self.mobs.contains_key(&id) {
            self.take_out_of_vehicle(id);
            let m = self.mobs.get_mut(&id).expect("checked");
            m.pos = pos;
            m.path.clear();
            if let Some((yaw, _)) = look {
                m.yaw = yaw;
            }
        } else if let Some(i) = self.items.get_mut(&id) {
            i.pos = pos;
        } else if let Some(b) = self.boats.get_mut(&id) {
            b.pos = pos;
        } else if let Some(c) = self.carts.get_mut(&id) {
            c.pos = pos;
        } else if let Some(s) = self.armor_stands.get_mut(&id) {
            s.pos = pos;
        } else {
            return false;
        }
        true
    }

    /// Runs the commands on players and entities. `None` if `words` is something else.
    pub(super) fn order_command(&mut self, src: &Source, words: &[&str]) -> Option<String> {
        let (&name, args) = words.split_first()?;
        let run = match name {
            "gamemode" | "gm" => self.gamemode_command(src, args),
            "give" => self.give_command(src, args),
            "kill" => match args {
                [] => Ok(self.give_order(src, "@s", Order::Kill)),
                [who] => Ok(self.give_order(src, who, Order::Kill)),
                _ => Err("Usage: /kill [targets]".to_owned()),
            },
            "clear" => self.clear_command(src, args),
            "effect" => self.effect_command(src, args),
            "xp" | "experience" => self.xp_command(src, args),
            "tp" | "teleport" => self.tp_command(src, args),
            "msg" | "tell" | "w" => match args {
                [who, text @ ..] if !text.is_empty() => {
                    let text = text.join(" ");
                    let whisper = format!("{} whispers to you: {text}", src.name);
                    let order = Order::Send {
                        frames: vec![frame(system_chat(&whisper))],
                        said: Said::Whisper(text),
                    };
                    Ok(self.give_order(src, who, order))
                }
                _ => Err("Usage: /msg <player> <message>".to_owned()),
            },
            "tellraw" => match args {
                [who, text @ ..] if !text.is_empty() => {
                    let order = Order::Send {
                        frames: vec![frame(system_chat(&commands_extra::title_text(text)))],
                        said: Said::Nothing,
                    };
                    Ok(self.give_order(src, who, order))
                }
                _ => Err("Usage: /tellraw <targets> <message>".to_owned()),
            },
            "title" => title_order(args).map(|(who, order)| self.give_order(src, who, order)),
            "playsound" => {
                sound_order(src, args).map(|(who, order)| self.give_order(src, &who, order))
            }
            "spawnpoint" => self.spawnpoint_command(src, args),
            "enchant" => self.enchant_command(src, args),
            "advancement" => {
                advancement_order(args).map(|(who, order)| self.give_order(src, who, order))
            }
            "recipe" => recipe_order(args).map(|(who, order)| self.give_order(src, who, order)),
            _ => return None,
        };
        Some(run.unwrap_or_else(|e| e))
    }

    fn gamemode_command(&mut self, src: &Source, args: &[&str]) -> Result<String, String> {
        let (mode, who) = match args {
            [mode] => (mode, "@s"),
            [mode, who] => (mode, *who),
            _ => return Err("Usage: /gamemode <survival|creative> [player]".to_owned()),
        };
        let mode = match *mode {
            "survival" | "s" | "0" => GAME_MODE_SURVIVAL,
            "creative" | "c" | "1" => GAME_MODE_CREATIVE,
            "adventure" | "a" | "2" | "spectator" | "sp" | "3" => {
                return Err("Only survival and creative exist here so far".to_owned());
            }
            _ => return Err("Usage: /gamemode <survival|creative> [player]".to_owned()),
        };
        Ok(self.give_order(src, who, Order::GameMode(mode)))
    }

    /// `/give <targets> <item> [count]`, and `/give <item> [count]` for oneself. The item
    /// may have components, with spaces in them.
    fn give_command(&mut self, src: &Source, args: &[&str]) -> Result<String, String> {
        const USAGE: &str = "Usage: /give [player] <item> [count]";
        let text = args.join(" ");
        // Whichever makes sense: an item and perhaps a number, or a player before that.
        let read = |text: &str| -> Result<(ItemInput, i32), String> {
            let (input, used) = item_stack(text).map_err(|e| e.to_string())?;
            let count = match text[used..].trim() {
                "" => 1,
                n => n.parse().ok().filter(|&n| n > 0).ok_or(USAGE)?,
            };
            Ok((input, count))
        };
        let (who, (input, count)) = match (read(&text), args.split_first()) {
            (Ok(found), _) => ("@s", found),
            (Err(_), Some((who, rest))) if !rest.is_empty() => (*who, read(&rest.join(" "))?),
            (Err(e), _) => return Err(e),
        };
        let stack = input.stack(1);
        let name = ItemInfo::get(input.item).map_or("", |i| i.name).to_owned();
        // A hundred stacks at most.
        let most = 100 * stack.max_stack().max(1);
        if count > most {
            return Err(format!("Can't give more than {most} of [{name}]"));
        }
        Ok(self.give_order(src, who, Order::Give { stack, name, count }))
    }

    /// Puts items into an inventory; what does not fit falls at the player's feet.
    pub(super) fn hand_out(&mut self, id: i32, stack: Stack, count: i32) -> i64 {
        let Some(p) = self.players.get_mut(&id) else {
            return 0;
        };
        let pos = p.pos;
        let (changed, mut left) = p.inventory.add(stack.with_count(count));
        let updates: Vec<Writer> = changed
            .into_iter()
            .map(|slot| p.inventory.set_slot_packet(slot))
            .collect();
        for update in updates {
            self.send(id, update);
        }
        let most = stack.max_stack().max(1);
        while left > 0 {
            let some = left.min(most);
            self.scatter_item([pos[0], pos[1] + 0.5, pos[2]], stack.with_count(some));
            left -= some;
        }
        i64::from(count)
    }

    /// `/clear [targets] [item] [count]`.
    fn clear_command(&mut self, src: &Source, args: &[&str]) -> Result<String, String> {
        const USAGE: &str = "Usage: /clear [player] [item] [count]";
        let who = args.first().copied().unwrap_or("@s");
        let rest = args.get(1..).unwrap_or_default().join(" ");
        let (mut item, mut limit) = (None, None);
        if !rest.is_empty() {
            let (test, used) = item_predicate(&rest).map_err(|e| e.to_string())?;
            item = Some(test);
            limit = match rest[used..].trim() {
                "" => None,
                n => Some(n.parse().ok().filter(|&n: &i32| n >= 0).ok_or(USAGE)?),
            };
        }
        Ok(self.give_order(src, who, Order::Clear { item, limit }))
    }

    fn take_items(&mut self, id: i32, item: Option<&ItemPredicate>, limit: Option<i32>) -> i64 {
        let Some(p) = self.players.get_mut(&id) else {
            return 0;
        };
        let mut total = 0;
        let mut left = limit.unwrap_or(i32::MAX);
        for slot in 0..p.inventory.slots.len() {
            let stack = p.inventory.slots[slot];
            if stack.is_empty() || item.is_some_and(|i| !i.matches(&stack)) {
                continue;
            }
            if limit == Some(0) {
                total += i64::from(stack.count);
                continue;
            }
            let take = stack.count.min(left);
            total += i64::from(take);
            left -= take;
            p.inventory.slots[slot] = stack.with_count(stack.count - take);
        }
        if limit != Some(0) && total > 0 {
            let content = p.inventory.content_packet();
            self.send(id, content);
        }
        total
    }

    /// `/effect give <targets> <effect> [<seconds>|infinite] [amplifier]` and `/effect
    /// clear [targets] [effect]`; both also take an effect alone, for oneself.
    pub(super) fn effect_command(&mut self, src: &Source, args: &[&str]) -> Result<String, String> {
        const USAGE: &str = "Usage: /effect give <player> <effect> [seconds] [amplifier] or \
                             /effect clear [player] [effect]";
        match args {
            ["give", rest @ ..] => {
                let short = rest.first().is_some_and(|w| effect_id(w).is_some())
                    && rest.get(1).is_none_or(|w| effect_id(w).is_none());
                let (who, rest) = match rest {
                    rest if short => ("@s", rest),
                    [who, rest @ ..] => (*who, rest),
                    [] => return Err(USAGE.to_owned()),
                };
                let Some(&effect) = rest.first() else {
                    return Err(USAGE.to_owned());
                };
                let id = effect_id(effect).ok_or_else(|| format!("Unknown effect: {effect}"))?;
                let duration = match rest.get(1) {
                    Some(&"infinite") => effects::INFINITE,
                    Some(s) => match s.parse::<i32>() {
                        Ok(seconds) if seconds > 0 => seconds.saturating_mul(20),
                        _ => return Err(USAGE.to_owned()),
                    },
                    None => 30 * 20,
                };
                let amplifier = match rest.get(2) {
                    Some(a) => a.parse::<u8>().map_err(|_| USAGE)?,
                    None => 0,
                };
                let order = Order::AddEffect(Effect {
                    id,
                    duration,
                    amplifier,
                });
                Ok(self.give_order(src, who, order))
            }
            ["clear"] => Ok(self.give_order(src, "@s", Order::ClearEffects(None))),
            ["clear", one] => Ok(match effect_id(one) {
                Some(effect) => self.give_order(src, "@s", Order::ClearEffects(Some(effect))),
                None => self.give_order(src, one, Order::ClearEffects(None)),
            }),
            ["clear", who, effect] => {
                let id = effect_id(effect).ok_or_else(|| format!("Unknown effect: {effect}"))?;
                Ok(self.give_order(src, who, Order::ClearEffects(Some(id))))
            }
            _ => Err(USAGE.to_owned()),
        }
    }

    /// `/xp add|set <targets> <amount> [points|levels]`, `/xp query <target>
    /// [points|levels]`; without targets for oneself.
    fn xp_command(&mut self, src: &Source, args: &[&str]) -> Result<String, String> {
        const USAGE: &str = "Usage: /xp <add|set> [player] <amount> [points|levels] or \
                             /xp query [player] [points|levels]";
        let unit = |w: Option<&&str>| match w {
            None | Some(&"points") => Ok(false),
            Some(&"levels") => Ok(true),
            Some(_) => Err(USAGE.to_owned()),
        };
        match args {
            ["query", rest @ ..] => {
                let (who, rest) = match rest {
                    [] | ["points" | "levels"] => ("@s", rest),
                    [who, rest @ ..] => (*who, rest),
                };
                let levels = unit(rest.first())?;
                if !Selector::parse(who)?.is_single() {
                    return Err("Only one player is allowed".to_owned());
                }
                Ok(self.give_order(src, who, Order::AskXp { levels }))
            }
            [what @ ("add" | "set"), rest @ ..] => {
                let (who, rest) = match rest {
                    [amount, ..] if amount.parse::<i32>().is_ok() => ("@s", rest),
                    [who, rest @ ..] => (*who, rest),
                    [] => return Err(USAGE.to_owned()),
                };
                let set = *what == "set";
                let amount = rest
                    .first()
                    .and_then(|a| a.parse::<i32>().ok())
                    .filter(|&a| !set || a >= 0)
                    .ok_or(USAGE)?;
                let levels = unit(rest.get(1))?;
                let order = Order::Xp {
                    amount,
                    levels,
                    set,
                };
                Ok(self.give_order(src, who, order))
            }
            _ => Err(USAGE.to_owned()),
        }
    }

    /// `/tp [targets] <destination>`: to coordinates, with a way to look or something to
    /// look at, or to a player or entity, whichever dimension they are in.
    fn tp_command(&mut self, src: &Source, args: &[&str]) -> Result<String, String> {
        const USAGE: &str = "Usage: /tp [targets] <x> <y> <z> [<yaw> <pitch>|facing ...] or \
                             /tp [targets] <player>";
        let coordinates =
            |w: &[&str]| w.len() >= 3 && w[..3].iter().all(|w| looks_like_coordinate(w));
        let (who, rest) = match args {
            [] => return Err(USAGE.to_owned()),
            [_] => ("@s", args),
            _ if coordinates(args) && (args.len() == 3 || !coordinates(&args[1..])) => ("@s", args),
            [who, rest @ ..] => (*who, rest),
        };
        if let [to] = rest {
            return self.tp_to_someone(src, who, to);
        }
        if !coordinates(rest) {
            return Err(USAGE.to_owned());
        }
        let pos = src
            .coordinates(&rest[..3])
            .ok_or("Invalid coordinates")
            .map(|pos| centred(pos, &rest[..3]))?;
        if pos[0].abs() > 3e7 || pos[2].abs() > 3e7 || pos[1].abs() > 2e7 {
            return Err("Invalid position for teleport".to_owned());
        }
        let look = match &rest[3..] {
            [] => None,
            [yaw, pitch] => Some(src.angles(yaw, pitch).ok_or(USAGE)?),
            ["facing", "entity", whom, anchor @ ..] => {
                let at = self.someone_here(src, whom)?;
                Some(look(pos, eyes_or_feet(at, anchor.first())))
            }
            ["facing", at @ ..] => Some(look(pos, src.coordinates(at).ok_or(USAGE)?)),
            _ => return Err(USAGE.to_owned()),
        };
        let order = Order::Teleport {
            to: self.dimension,
            pos,
            look,
        };
        Ok(self.give_order(src, who, order))
    }

    fn tp_to_someone(&mut self, src: &Source, who: &str, to: &str) -> Result<String, String> {
        let to = Selector::parse(to)?;
        if !to.is_single() {
            return Err("Only one entity is allowed".to_owned());
        }
        let goal = self.choose(src, &to)?;
        if let Some(&id) = goal.here.first() {
            let (pos, look) = self.whereabouts(id).ok_or("No entity was found")?;
            let order = Order::Teleport {
                to: self.dimension,
                pos,
                look: Some(look),
            };
            return Ok(self.give_order(src, who, order));
        }
        // Where they are only their own dimension knows: it does the rest.
        let there = goal.away.first().ok_or("No entity was found")?;
        let chosen = self.choose(src, &Selector::parse(who)?)?;
        let mut groups = by_dimension(&chosen.away);
        if !chosen.here.is_empty() {
            match groups.iter_mut().find(|(d, _)| *d == self.dimension) {
                Some((_, coming)) => coming.extend(chosen.here),
                None => groups.push((self.dimension, chosen.here)),
            }
        }
        groups.retain(|(d, _)| *d == self.dimension || self.links.contains_key(d));
        if there.dimension != self.dimension && !self.links.contains_key(&there.dimension) {
            return Err(format!("Cannot reach {}", there.dimension.name()));
        }
        // Only what it is called matters for the reply.
        let order = Order::Teleport {
            to: there.dimension,
            pos: [0.0; 3],
            look: None,
        };
        let Some(ticket) = self.expect_answers(src, &order, Tally::default(), groups.len()) else {
            return Err("No entity was found".to_owned());
        };
        let fetch = Fetch {
            from: self.dimension,
            ticket,
            to: there.id,
            groups,
            hops: 0,
        };
        if there.dimension == self.dimension {
            self.fetch_comes(Box::new(fetch)); // waits until they are here
        } else {
            self.post(there.dimension, Event::Fetch(Box::new(fetch)));
        }
        Ok(String::new())
    }

    /// Where the one player or entity of this dimension is that `word` picks.
    fn someone_here(&mut self, src: &Source, word: &str) -> Result<[f64; 3], String> {
        let chosen = self.choose(src, &Selector::parse(word)?)?;
        chosen
            .here
            .first()
            .and_then(|&id| self.whereabouts(id))
            .map(|(pos, _)| pos)
            .ok_or_else(|| "They are in another dimension".to_owned())
    }

    /// `/spawnpoint [targets] [x y z] [angle]`: where the players come back after dying,
    /// bed or not, in the dimension it is run in.
    fn spawnpoint_command(&mut self, src: &Source, args: &[&str]) -> Result<String, String> {
        const USAGE: &str = "Usage: /spawnpoint [targets] [x y z] [angle]";
        let (who, rest) = match args {
            [who, rest @ ..] if !looks_like_coordinate(who) => (*who, rest),
            rest => ("@s", rest),
        };
        let at = match rest.len() {
            0 => super::block_index::cell_of(src.pos),
            3..=5 => src.block(&rest[..3]).ok_or(USAGE)?,
            _ => return Err(USAGE.to_owned()),
        };
        let yaw = match rest.get(3) {
            Some(yaw) => coordinate(yaw, f64::from(src.yaw)).ok_or(USAGE)? as f32,
            None => 0.0,
        };
        let order = Order::SpawnPoint {
            at,
            dimension: self.dimension,
            yaw,
        };
        Ok(self.give_order(src, who, order))
    }

    /// `/enchant <targets> <enchantment> [level]`: on the item in the main hand.
    fn enchant_command(&mut self, src: &Source, args: &[&str]) -> Result<String, String> {
        let known = |word: &str| {
            SyncedRegistry::get("minecraft:enchantment")
                .and_then(|r| r.id_of(&full_name(word)))
                .and_then(definition)
        };
        let (who, rest) = match args {
            [who, rest @ ..] if !rest.is_empty() && known(who).is_none() => (*who, rest),
            _ => ("@s", args),
        };
        let wanted = rest
            .first()
            .ok_or("Usage: /enchant <player> <enchantment> [level]")?;
        let full = full_name(wanted);
        let enchantment = known(wanted).ok_or(format!("Unknown enchantment: {full}"))?;
        let level = rest.get(1).and_then(|l| l.parse::<u32>().ok()).unwrap_or(1);
        if level == 0 || level > enchantment.max_level {
            return Err(format!(
                "{full} does not support level {level} (maximum {})",
                enchantment.max_level
            ));
        }
        let order = Order::Enchant {
            enchantment: enchantment.id,
            level,
        };
        Ok(self.give_order(src, who, order))
    }

    /// `/execute ...`: each word pair changes who runs what follows, from where, or
    /// whether at all.
    pub(super) fn execute_command(&mut self, src: &Source, args: &[&str]) -> String {
        let mut src = src.clone();
        self.execute(&mut src, args).unwrap_or_else(|e| e)
    }

    fn execute(&mut self, src: &mut Source, args: &[&str]) -> Result<String, String> {
        const USAGE: &str = "Usage: /execute <as|at|in|positioned|rotated|facing|align|if|unless> \
                             ... run <command>";
        // The rest, for a dimension to go on with.
        let onwards = |rest: &[&str]| {
            let mut words: Vec<String> = vec!["execute".to_owned()];
            words.extend(rest.iter().map(|&w| w.to_owned()));
            words
        };
        match args {
            ["run", command @ ..] if !command.is_empty() => Ok(self.run_line(src, command)),
            ["in", name, rest @ ..] => {
                let to = Dimension::from_name(name)
                    .ok_or_else(|| format!("Unknown dimension: {name}"))?;
                let scale = src.dimension.scale() / to.scale();
                src.pos[0] *= scale;
                src.pos[2] *= scale;
                src.dimension = to;
                if to == self.dimension {
                    return self.execute(src, rest);
                }
                let words = onwards(rest);
                let words: Vec<&str> = words.iter().map(String::as_str).collect();
                Ok(self.relay(src.clone(), &words, None))
            }
            ["as", who, rest @ ..] => {
                let chosen = self.choose(src, &Selector::parse(who)?)?;
                let mut each: Vec<Source> = Vec::new();
                for &id in &chosen.here {
                    let name = match (self.players.get(&id), self.mobs.get(&id)) {
                        (Some(p), _) => p.profile.name.clone(),
                        (_, Some(m)) => m.called().to_owned(),
                        _ => "Entity".to_owned(),
                    };
                    let mut s = src.clone();
                    s.name = name;
                    s.who = Some((id, self.dimension));
                    each.push(s);
                }
                for p in chosen.away {
                    let mut s = src.clone();
                    s.name = p.name;
                    s.who = Some((p.id, p.dimension));
                    each.push(s);
                }
                self.execute_each(each, rest);
                Ok(String::new())
            }
            ["at", who, rest @ ..] => {
                let chosen = self.choose(src, &Selector::parse(who)?)?;
                let mut each: Vec<Source> = Vec::new();
                for &id in &chosen.here {
                    let Some((pos, look)) = self.whereabouts(id) else {
                        continue;
                    };
                    let mut s = src.clone();
                    s.pos = pos;
                    (s.yaw, s.pitch) = look;
                    s.dimension = self.dimension;
                    each.push(s);
                }
                self.execute_each(each, rest);
                // Where the others are only their dimension knows.
                let words = onwards(rest);
                let words: Vec<&str> = words.iter().map(String::as_str).collect();
                for p in chosen.away {
                    let mut s = src.clone();
                    s.dimension = p.dimension;
                    self.relay(s, &words, Some(p.id));
                }
                Ok(String::new())
            }
            ["positioned", "as", who, rest @ ..] => {
                src.pos = self.someone_here(src, who)?;
                self.execute(src, rest)
            }
            ["positioned", x, y, z, rest @ ..] => {
                let words = [*x, *y, *z];
                src.pos = src
                    .coordinates(&words)
                    .map(|pos| centred(pos, &words))
                    .ok_or(USAGE)?;
                self.execute(src, rest)
            }
            ["rotated", "as", who, rest @ ..] => {
                let chosen = self.choose(src, &Selector::parse(who)?)?;
                let look = chosen.here.first().and_then(|&id| self.whereabouts(id));
                (src.yaw, src.pitch) = look.ok_or("They are in another dimension")?.1;
                self.execute(src, rest)
            }
            ["rotated", yaw, pitch, rest @ ..] => {
                (src.yaw, src.pitch) = src.angles(yaw, pitch).ok_or(USAGE)?;
                self.execute(src, rest)
            }
            ["facing", "entity", who, anchor @ ("eyes" | "feet"), rest @ ..] => {
                let at = self.someone_here(src, who)?;
                (src.yaw, src.pitch) = src.look_at(eyes_or_feet(at, Some(anchor)));
                self.execute(src, rest)
            }
            ["facing", x, y, z, rest @ ..] => {
                let at = src.coordinates(&[*x, *y, *z]).ok_or(USAGE)?;
                (src.yaw, src.pitch) = src.look_at(at);
                self.execute(src, rest)
            }
            ["align", axes, rest @ ..] => {
                for c in axes.chars() {
                    let i = "xyz".find(c).ok_or(USAGE)?;
                    src.pos[i] = src.pos[i].floor();
                }
                self.execute(src, rest)
            }
            [word @ ("if" | "unless"), rest @ ..] => {
                let (holds, rest) = match rest {
                    ["entity", who, rest @ ..] => {
                        let found = self.choose(src, &Selector::parse(who)?);
                        (
                            found.is_ok_and(|c| !c.here.is_empty() || !c.away.is_empty()),
                            rest,
                        )
                    }
                    ["dimension", name, rest @ ..] => {
                        (Dimension::from_name(name) == Some(self.dimension), rest)
                    }
                    ["loaded", x, y, z, rest @ ..] => {
                        let at = src.block(&[*x, *y, *z]).ok_or(USAGE)?;
                        (self.chunks.contains_key(&at.chunk()), rest)
                    }
                    ["block", x, y, z, wanted, rest @ ..] => {
                        let at = src.block(&[*x, *y, *z]).ok_or(USAGE)?;
                        let there = self.loaded_state(at).ok_or("That position is not loaded")?;
                        (commands_extra::block_matches(there, wanted)?, rest)
                    }
                    _ => return Err(USAGE.to_owned()),
                };
                let passed = holds == (*word == "if");
                match (passed, rest) {
                    (true, []) => Ok("Test passed".to_owned()),
                    (true, rest) => self.execute(src, rest),
                    (false, _) => Ok("Test failed".to_owned()),
                }
            }
            _ => Err(USAGE.to_owned()),
        }
    }

    /// Goes on for each of several sources, telling what comes of it one by one.
    fn execute_each(&mut self, each: Vec<Source>, rest: &[&str]) {
        for mut s in each {
            let text = self.execute(&mut s, rest).unwrap_or_else(|e| e);
            self.tell(&s.reply, &text);
        }
    }
}

/// Whole numbers for x and z mean the middle of a block.
fn centred(pos: [f64; 3], words: &[&str]) -> [f64; 3] {
    let whole = |i: usize| words[i].parse::<i64>().is_ok();
    [0, 1, 2].map(|i| {
        if i != 1 && whole(i) {
            pos[i] + 0.5
        } else {
            pos[i]
        }
    })
}

fn eyes_or_feet(at: [f64; 3], anchor: Option<&&str>) -> [f64; 3] {
    match anchor {
        Some(&"eyes") => [at[0], at[1] + EYES, at[2]],
        _ => at,
    }
}

/// `/title <targets> title|subtitle|actionbar <text>`, `clear`, `reset` and `times <fade
/// in> <stay> <fade out>` (ticks).
fn title_order<'a>(args: &[&'a str]) -> Result<(&'a str, Order), String> {
    const USAGE: &str = "Usage: /title <targets> title|subtitle|actionbar|clear|reset|times ...";
    let [who, what, rest @ ..] = args else {
        return Err(USAGE.to_owned());
    };
    let packet = match *what {
        "title" | "subtitle" | "actionbar" if !rest.is_empty() => {
            let kind = match *what {
                "title" => clientbound::SET_TITLE_TEXT,
                "subtitle" => clientbound::SET_SUBTITLE_TEXT,
                _ => clientbound::SET_ACTION_BAR_TEXT,
            };
            Writer::packet(kind).text(&commands_extra::title_text(rest))
        }
        "clear" => Writer::packet(clientbound::CLEAR_TITLES).bool(false),
        "reset" => Writer::packet(clientbound::CLEAR_TITLES).bool(true),
        "times" => {
            let times: Vec<i32> = rest.iter().filter_map(|a| a.parse().ok()).collect();
            let &[fade_in, stay, fade_out] = &times[..] else {
                return Err("Usage: /title <targets> times <fade in> <stay> <fade out>".to_owned());
            };
            Writer::packet(clientbound::SET_TITLES_ANIMATION)
                .i32(fade_in)
                .i32(stay)
                .i32(fade_out)
        }
        _ => return Err(USAGE.to_owned()),
    };
    let order = Order::Send {
        frames: vec![frame(packet)],
        said: Said::Title,
    };
    Ok((who, order))
}

/// `/playsound <sound> [source] [targets] [x y z] [volume] [pitch] [minimum volume]`:
/// only the targets hear it.
fn sound_order(src: &Source, args: &[&str]) -> Result<(String, Order), String> {
    const USAGE: &str =
        "Usage: /playsound <sound> [source] [targets] [x y z] [volume] [pitch] [min volume]";
    let name = full_name(args.first().ok_or(USAGE)?);
    if levitas_registry::sound_id(&name).is_none() {
        return Err(format!("Unknown sound: {name}"));
    }
    let category = match args.get(1) {
        Some(word) => CATEGORIES.iter().position(|c| c == word).ok_or(USAGE)?,
        None => 0,
    };
    let rest = args.get(3..).unwrap_or_default();
    let (at, rest) = match rest {
        [x, y, z, rest @ ..] if looks_like_coordinate(z) => {
            (Some(src.coordinates(&[*x, *y, *z]).ok_or(USAGE)?), rest)
        }
        _ => (None, rest),
    };
    let number = |i: usize, default: f32| match rest.get(i) {
        Some(v) => v.parse::<f32>().ok().filter(|v| *v >= 0.0).ok_or(USAGE),
        None => Ok(default),
    };
    let order = Order::Sound {
        name,
        category: category as i32,
        at,
        volume: number(0, 1.0)?,
        pitch: number(1, 1.0)?.clamp(0.5, 2.0),
        least: number(2, 0.0)?.min(1.0),
    };
    let who = args.get(2).copied().unwrap_or("@s");
    Ok((who.to_owned(), order))
}

/// `/advancement grant|revoke <targets> everything|only <advancement>`.
fn advancement_order<'a>(args: &[&'a str]) -> Result<(&'a str, Order), String> {
    let [what @ ("grant" | "revoke"), who, which @ ..] = args else {
        return Err("Usage: /advancement <grant|revoke> <targets> ...".to_owned());
    };
    let (grant, scope) = (*what == "grant", Scope::parse(which)?);
    Ok((who, Order::Advancement { grant, scope }))
}

/// `/recipe <give|take> <targets> <*|recipe>`.
fn recipe_order<'a>(args: &[&'a str]) -> Result<(&'a str, Order), String> {
    let [what @ ("give" | "take"), who, which @ ..] = args else {
        return Err("Usage: /recipe <give|take> <targets> <*|recipe>".to_owned());
    };
    let (give, recipe) = (*what == "give", recipe_words(which)?);
    Ok((who, Order::Recipe { give, recipe }))
}

/// What to tell whoever gave an order.
fn said(order: &Order, tally: &Tally, reply: &ReplyTo) -> String {
    let n = tally.amount;
    let oneself = matches!(
        (reply, &tally.names[..]),
        (ReplyTo::Player { name, .. }, [one]) if one == name
    );
    let players = match &tally.names[..] {
        [one] => one.clone(),
        many => format!("{} players", many.len()),
    };
    let entities = match &tally.names[..] {
        [one] => one.clone(),
        many => format!("{} entities", many.len()),
    };
    if tally.names.is_empty() {
        return match order {
            Order::Clear { .. } => "No items were found".to_owned(),
            Order::Enchant { .. } => {
                "Nothing changed. The target either has no item in their main hand or the \
                 enchantment cannot be applied"
                    .to_owned()
            }
            Order::ClearEffects(_) => "Target has no effects to remove".to_owned(),
            Order::Sound { .. } => "The sound is too far away to be heard".to_owned(),
            Order::Advancement { .. } => {
                "Nothing changed. There was no progress to grant or revoke".to_owned()
            }
            Order::Recipe { give: true, .. } => "No new recipes were learned".to_owned(),
            Order::Recipe { .. } => "No recipes could be forgotten".to_owned(),
            Order::Xp { .. } => "Cannot set experience points above the maximum points for \
                                 the player's current level"
                .to_owned(),
            Order::Send {
                said: Said::Nothing,
                ..
            } => String::new(),
            Order::Kill | Order::Teleport { .. } => "No entity was found".to_owned(),
            _ => "No player was found".to_owned(),
        };
    }
    let unit = |levels: bool| if levels { "levels" } else { "points" };
    match order {
        Order::Kill => format!("Killed {entities}"),
        Order::Give { name, count, .. } => format!("Gave {count} [{name}] to {players}"),
        Order::GameMode(mode) => {
            let mode = match mode_name(*mode) {
                "creative" => "Creative",
                _ => "Survival",
            };
            if oneself {
                format!("Set own game mode to {mode} Mode")
            } else {
                format!("Set {players}'s game mode to {mode} Mode")
            }
        }
        Order::Clear { limit: Some(0), .. } => {
            format!("Found {n} matching item(s) on {players}")
        }
        Order::Clear { .. } => format!("Removed {n} item(s) from {players}"),
        Order::AddEffect(e) => format!(
            "Applied effect {} to {players}",
            effect_name(e.id).unwrap_or("?")
        ),
        Order::ClearEffects(Some(e)) => format!(
            "Removed effect {} from {players}",
            effect_name(*e).unwrap_or("?")
        ),
        Order::ClearEffects(None) => format!("Removed every effect from {players}"),
        Order::Xp {
            amount,
            levels,
            set: false,
        } => format!("Gave {amount} experience {} to {players}", unit(*levels)),
        Order::Xp { amount, levels, .. } => {
            format!("Set {amount} experience {} on {players}", unit(*levels))
        }
        Order::AskXp { levels } => format!("{players} has {n} experience {}", unit(*levels)),
        Order::Send { said, .. } => match said {
            Said::Title => format!("Showed the title to {players}"),
            Said::Whisper(text) => format!("You whisper to {players}: {text}"),
            Said::Nothing => String::new(),
        },
        Order::Sound { name, .. } => format!("Played sound {name} to {players}"),
        Order::SpawnPoint { at, dimension, yaw } => format!(
            "Set spawn point to {}, {}, {} [{yaw}] in {} for {players}",
            at.x,
            at.y,
            at.z,
            dimension.name()
        ),
        Order::Enchant { .. } => {
            format!("Applied enchantment to {players}")
        }
        Order::Advancement { grant, scope } => {
            let (did, to) = if *grant {
                ("Granted", "to")
            } else {
                ("Revoked", "from")
            };
            match scope {
                Scope::Only(name, None) => {
                    format!("{did} the advancement [{name}] {to} {players}")
                }
                Scope::Only(name, Some(criterion)) => {
                    format!("{did} criterion '{criterion}' of [{name}] {to} {players}")
                }
                _ => format!("{did} {n} advancements {to} {players}"),
            }
        }
        Order::Recipe { give: true, .. } => format!("Unlocked {n} recipe(s) for {players}"),
        Order::Recipe { .. } => format!("Took {n} recipe(s) from {players}"),
        Order::Teleport { to, pos, .. } => {
            if *pos == [0.0; 3] {
                format!("Teleported {entities} to {}", to.name())
            } else {
                format!(
                    "Teleported {entities} to {:.1}, {:.1}, {:.1}",
                    pos[0], pos[1], pos[2]
                )
            }
        }
    }
}
