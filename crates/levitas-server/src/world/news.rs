//! What every client is told of things that belong to the whole server: scoreboards,
//! teams and boss bars. Any dimension may change them, and every player hears of each
//! change once and in the order it happened, wherever they are: the packets are kept in
//! one list, which each dimension reads to its own players. A player remembers how far
//! they have heard, and takes that along into other dimensions.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::{frame, Frame};
use levitas_protocol::Writer;

/// How long news is kept for players between two dimensions.
const KEPT: Duration = Duration::from_secs(180);

struct Item {
    frame: Frame,
    /// Only for the players with these UUIDs.
    only: Option<Vec<u128>>,
    when: Instant,
}

#[derive(Default)]
pub struct News {
    items: VecDeque<Item>,
    /// How many there were before the first of `items`.
    before: u64,
}

impl News {
    pub fn add(&mut self, packet: Writer) {
        self.push(packet, None);
    }

    pub fn tell(&mut self, packet: Writer, only: Vec<u128>) {
        if !only.is_empty() {
            self.push(packet, Some(only));
        }
    }

    fn push(&mut self, packet: Writer, only: Option<Vec<u128>>) {
        let now = Instant::now();
        while self.items.front().is_some_and(|i| now - i.when > KEPT) {
            self.items.pop_front();
            self.before += 1;
        }
        self.items.push_back(Item {
            frame: frame(packet),
            only,
            when: now,
        });
    }

    /// How much news there has been.
    pub fn end(&self) -> u64 {
        self.before + self.items.len() as u64
    }

    /// What this player has not heard since `from`.
    pub fn since(&self, from: u64, uuid: u128) -> impl Iterator<Item = &Frame> {
        let skip = from.saturating_sub(self.before) as usize;
        self.items
            .iter()
            .skip(skip)
            .filter(move |i| i.only.as_ref().is_none_or(|o| o.contains(&uuid)))
            .map(|i| &i.frame)
    }
}
