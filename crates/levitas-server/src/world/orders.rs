//! Who runs a command and where, and the things commands do to players and entities,
//! following the Minecraft Wiki's pages of the commands. How a command gets to them,
//! whichever dimension they are in, is in `command_runs.rs`; the commands themselves are
//! in `commands.rs` and the modules it names.

use super::dimension::Dimension;
use super::*;
use crate::text::Text;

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
    /// The name of whoever runs it, and how chat shows that.
    pub(super) name: String,
    pub(super) shown: Text,
    /// The player or entity it is, and which dimension that is in; the console is none.
    pub(super) who: Option<(i32, Dimension)>,
    pub(super) uuid: u128,
    pub(super) player: bool,
    pub(super) dimension: Dimension,
    pub(super) pos: [f64; 3],
    pub(super) yaw: f32,
    pub(super) pitch: f32,
    /// How high above `pos` it looks from, as `/execute anchored eyes` says.
    pub(super) eyes: f64,
    /// What it may do.
    pub(super) level: u8,
    /// Whether nobody hears of it: functions are quiet.
    pub(super) silent: bool,
}

impl Source {
    pub(super) fn console() -> Source {
        Source {
            reply: ReplyTo::Console,
            name: "Server".to_owned(),
            shown: "Server".into(),
            who: None,
            uuid: 0,
            player: false,
            dimension: Dimension::Overworld,
            pos: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            eyes: 0.0,
            level: 4,
            silent: false,
        }
    }

    /// The name scoreboards and teams know it by.
    pub(super) fn holder(&self) -> Option<String> {
        self.who?;
        Some(match self.player {
            true => self.name.clone(),
            false => uuid_string(self.uuid),
        })
    }

    /// Where it looks from.
    pub(super) fn eye(&self) -> [f64; 3] {
        [self.pos[0], self.pos[1] + self.eyes, self.pos[2]]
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
            let from = self.eye();
            let left = [yaw.cos(), 0.0, yaw.sin()];
            return Some(
                [0, 1, 2].map(|i| from[i] + left[i] * by[0] + up[i] * by[1] + ahead[i] * by[2]),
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
    pub(super) fn angles(&self, yaw: &str, pitch: &str) -> Option<(f32, f32)> {
        Some((
            coordinate(yaw, f64::from(self.yaw))? as f32,
            coordinate(pitch, f64::from(self.pitch))? as f32,
        ))
    }

    pub(super) fn look_at(&self, at: [f64; 3]) -> (f32, f32) {
        look(self.eye(), at)
    }
}

pub(super) fn look(from: [f64; 3], at: [f64; 3]) -> (f32, f32) {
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

/// Orders this dimension waits with: for players about to appear, or for the next tick.
#[derive(Default)]
pub(super) struct Orders {
    held: Vec<Event>,
}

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
            shown: self.shown_name(id),
            who: Some((id, self.dimension)),
            uuid: p.profile.uuid,
            player: true,
            dimension: self.dimension,
            pos: p.pos,
            yaw: p.yaw,
            pitch: p.pitch,
            level: p.level,
            ..Source::console()
        })
    }

    /// Tells whoever ran a command what came of it, wherever they are by now.
    pub(super) fn tell(&mut self, to: &ReplyTo, text: &Text) {
        match to {
            ReplyTo::Console => info!("{}", text.plain()),
            ReplyTo::Player { name, .. } => self.send_anywhere(name, chat(text)),
        }
    }

    /// Sends something to the player of this name, whichever dimension they are in.
    pub(super) fn send_anywhere(&mut self, name: &str, packet: Writer) {
        if self.sent_anywhere_later(name, &packet) {
            return;
        }
        let f = frame(packet);
        let mut here = false;
        for p in self.players.values_mut().filter(|p| p.profile.name == name) {
            p.deliver(&f);
            here = true;
        }
        if !here {
            self.direct_frame_elsewhere(name, f);
        }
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

    /// Commands for players who may have appeared by now, and those that wait for the tick.
    pub(super) fn tick_orders(&mut self) {
        if !self.orders.held.is_empty() {
            for event in std::mem::take(&mut self.orders.held) {
                self.handle(event);
            }
        }
    }

    /// The dragon, if `id` is its.
    fn dragon_with(&self, id: i32) -> Option<&dragon::Dragon> {
        self.fight.as_ref()?.dragon.as_ref().filter(|d| d.id == id)
    }

    pub(super) fn kill_by_command(&mut self, id: i32) {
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
                || self.falling_blocks.remove(&id).is_some()
                || self.thrown.remove(&id).is_some()
                || self.fireballs.remove(&id).is_some()
                || self.bullets.remove(&id).is_some()
                || self.bobbers.remove(&id).is_some()
                || self.rockets.remove(&id).is_some()
                || self.hanging.remove(&id).is_some()
                || self.area_effect_clouds.remove(&id).is_some()
                || self.evoker_fangs.remove(&id).is_some()
                || self.eyes.remove(&id).is_some()
                || self.stills.remove(&id).is_some();
            if gone {
                self.broadcast(items::remove_entity(id), None);
            } else if self.knots().iter().any(|k| k.0 == id) {
                self.break_knot(id, false);
            }
        }
    }

    pub(super) fn teleport_by_command(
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
            // Things in flight and things that lie about: clients are told at once.
            let own = if let Some(e) = self.arrows.get_mut(&id) {
                &mut e.pos
            } else if let Some(e) = self.orbs.get_mut(&id) {
                &mut e.pos
            } else if let Some(e) = self.thrown.get_mut(&id) {
                &mut e.pos
            } else if let Some(e) = self.fireballs.get_mut(&id) {
                &mut e.pos
            } else if let Some(e) = self.tnt.get_mut(&id) {
                &mut e.pos
            } else if let Some(e) = self.falling_blocks.get_mut(&id) {
                &mut e.pos
            } else if let Some(e) = self.area_effect_clouds.get_mut(&id) {
                &mut e.pos
            } else if let Some(e) = self.rockets.get_mut(&id) {
                &mut e.pos
            } else if let Some(e) = self.stills.get_mut(&id) {
                &mut e.pos
            } else {
                return false;
            };
            *own = pos;
            let (yaw, pitch) = look.unwrap_or_default();
            if let (Some(s), Some(_)) = (self.stills.get_mut(&id), look) {
                s.turn(yaw, pitch);
            }
            // On a linear path.
            let mut packet = Writer::packet(clientbound::ENTITY_POSITION_SYNC)
                .varint(id)
                .varint(0);
            for v in pos {
                packet = packet.f64(v);
            }
            self.broadcast(packet.f32(yaw).f32(pitch).bool(false), None);
        }
        true
    }

    /// Puts items into an inventory; what does not fit falls at the player's feet.
    pub(super) fn hand_out(&mut self, id: i32, stack: Stack, count: i32) -> i64 {
        // An empty stack (air) is nothing to hand out.
        if stack.item == 0 {
            return i64::from(count);
        }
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
}

/// Whole numbers for x and z mean the middle of a block.
pub(super) fn centred(pos: [f64; 3], words: &[&str]) -> [f64; 3] {
    let whole = |i: usize| words[i].parse::<i64>().is_ok();
    [0, 1, 2].map(|i| {
        if i != 1 && whole(i) {
            pos[i] + 0.5
        } else {
            pos[i]
        }
    })
}

impl Orders {
    /// Takes in those held in a part of the world.
    pub(super) fn take_in(&mut self, part: Self) {
        self.held.extend(part.held);
    }
}
