//! The mobs of a world, found by where they are and by kind as well as by ID.
//!
//! Most of what mobs do begins with a look for others of some kind close by. With thousands
//! of mobs, asking all of them each time is what costs the most in a tick, so whoever looks
//! goes by these lists. They only narrow down who is asked: every look still checks distance
//! and kind itself, and goes through the mobs in the order of their IDs.

use std::ops::Deref;

use levitas_world::hash::HashMap;

use super::entities::{Entities, IterMut};
use super::mobs::{Mob, MobKind};
use super::regions::{Route, Shares};

/// The chunk and kind a mob was listed with.
type Listed = ((i32, i32), MobKind);

#[derive(Default)]
pub struct Mobs {
    all: Entities<Mob>,
    listed: HashMap<i32, Listed>,
    /// IDs in ascending order; some may be of mobs that are gone.
    chunks: HashMap<(i32, i32), Vec<i32>>,
    kinds: HashMap<MobKind, Vec<i32>>,
    /// Half the width of the widest mob so far.
    widest: f64,
    /// A mob somebody may have changed since it was listed, or whether any may have been.
    loose: Option<i32>,
    all_loose: bool,
    /// So many more may be listed while parts of the world are away.
    lent: usize,
}

fn enlist(ids: &mut Vec<i32>, id: i32) {
    match ids.last() {
        Some(&last) if last >= id => {
            if let Err(at) = ids.binary_search(&id) {
                ids.insert(at, id);
            }
        }
        _ => ids.push(id),
    }
}

fn strike(ids: &mut Vec<i32>, id: i32) {
    if let Ok(at) = ids.binary_search(&id) {
        ids.remove(at);
    }
}

impl Mobs {
    /// Lists a mob as it is now.
    fn list(&mut self, id: i32) {
        let Some(m) = self.all.get(&id) else {
            return;
        };
        let now = (m.chunk(), m.kind);
        self.widest = self.widest.max(m.size().0 / 2.0);
        let before = self.listed.insert(id, now);
        if before == Some(now) {
            return;
        }
        if let Some((chunk, kind)) = before {
            if chunk != now.0 {
                if let Some(ids) = self.chunks.get_mut(&chunk) {
                    strike(ids, id);
                    if ids.is_empty() {
                        self.chunks.remove(&chunk);
                    }
                }
            }
            if kind != now.1 {
                if let Some(ids) = self.kinds.get_mut(&kind) {
                    strike(ids, id);
                }
            }
        }
        enlist(self.chunks.entry(now.0).or_default(), id);
        enlist(self.kinds.entry(now.1).or_default(), id);
    }

    /// Brings the lists up to date, before anything else changes.
    pub(super) fn settle(&mut self) {
        // Mobs that are gone stay listed for a while, as most of those taken out come back.
        if self.all_loose || self.listed.len() > 2 * self.all.len() + 64 + self.lent {
            self.listed.clear();
            self.chunks.clear();
            self.kinds.clear();
            let ids: Vec<i32> = self.all.keys().copied().collect();
            for id in ids {
                self.list(id);
            }
            self.all_loose = false;
            self.loose = None;
        } else if let Some(id) = self.loose.take() {
            self.list(id);
        }
    }

    pub fn get_mut(&mut self, id: &i32) -> Option<&mut Mob> {
        self.settle();
        let mob = self.all.get_mut(id)?;
        self.loose = Some(*id);
        Some(mob)
    }

    pub fn insert(&mut self, id: i32, mob: Mob) -> Option<Mob> {
        self.put(id, Box::new(mob)).map(|old| *old)
    }

    /// [`Mobs::insert`] for one that was taken out with [`Mobs::take`].
    pub fn put(&mut self, id: i32, mob: Box<Mob>) -> Option<Box<Mob>> {
        self.settle();
        let old = self.all.put(id, mob);
        self.list(id);
        old
    }

    pub fn remove(&mut self, id: &i32) -> Option<Mob> {
        self.take(*id).map(|mob| *mob)
    }

    pub fn take(&mut self, id: i32) -> Option<Box<Mob>> {
        self.settle();
        self.all.take(id)
    }

    /// All of them, to change any. Listing them anew costs as much as a look at each, so
    /// better ask for those meant with [`Mobs::ids_of`] or [`Mobs::ids_near`].
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Mob> {
        self.all_loose = true;
        self.all.values_mut()
    }

    pub fn iter_mut(&mut self) -> IterMut<'_, Mob> {
        self.all_loose = true;
        self.all.iter_mut()
    }

    #[cfg(test)]
    pub fn retain(&mut self, keep: impl FnMut(&i32, &mut Mob) -> bool) {
        self.all_loose = true;
        self.all.retain(keep);
    }

    #[cfg(test)]
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    #[cfg(test)]
    pub fn drain(&mut self) -> impl Iterator<Item = (i32, Mob)> {
        std::mem::take(self).all.into_iter()
    }

    /// The IDs in some lists, in order, with the one that may belong there by now.
    fn gather<'a>(&self, lists: impl Iterator<Item = &'a Vec<i32>>) -> Vec<i32> {
        let mut ids: Vec<i32> = Vec::new();
        let mut several = false;
        for list in lists {
            several |= !ids.is_empty();
            ids.extend_from_slice(list);
        }
        if several {
            ids.sort_unstable();
        }
        if let Some(loose) = self.loose {
            enlist(&mut ids, loose);
        }
        ids
    }

    /// The mobs of some kinds.
    pub fn of<const N: usize>(&self, kinds: [MobKind; N]) -> impl Iterator<Item = (&i32, &Mob)> {
        let ids = if self.all_loose {
            self.all.keys().copied().collect()
        } else {
            self.gather(kinds.iter().filter_map(|k| self.kinds.get(k)))
        };
        ids.into_iter()
            .filter_map(|id| self.all.entry(id))
            .filter(move |(_, m)| kinds.contains(&m.kind))
    }

    /// The mobs in all chunks that a square `reach` blocks around a point touches: all
    /// whose feet are within `reach` of it, and more.
    pub fn near(&self, at: [f64; 3], reach: f64) -> impl Iterator<Item = (&i32, &Mob)> {
        let chunk = |v: f64| (v / 16.0).floor() as i32;
        let reach = reach + 0.01; // whatever rounding makes of a distance
        let (x0, x1) = (chunk(at[0] - reach), chunk(at[0] + reach));
        let (z0, z1) = (chunk(at[2] - reach), chunk(at[2] + reach));
        let across = |a: i32, b: i32| (i64::from(b) - i64::from(a) + 1).max(0) as u64;
        let many = across(x0, x1).saturating_mul(across(z0, z1));
        let few = !self.all_loose && many <= self.chunks.len() as u64;
        let ids = few.then(|| {
            let chunks = (x0..=x1).flat_map(|x| (z0..=z1).map(move |z| (x, z)));
            self.gather(chunks.filter_map(|c| self.chunks.get(&c)))
        });
        let all = ids.is_none().then(|| self.all.iter());
        let some = ids.into_iter().flatten();
        some.filter_map(|id| self.all.entry(id))
            .chain(all.into_iter().flatten())
    }

    /// The mobs whose bodies may come within a block of a point.
    pub fn touching(&self, at: [f64; 3]) -> impl Iterator<Item = (&i32, &Mob)> {
        self.touching_within(at, 1.5)
    }

    /// The mobs whose bodies may come within `reach` blocks of a point.
    pub fn touching_within(&self, at: [f64; 3], reach: f64) -> impl Iterator<Item = (&i32, &Mob)> {
        let loose = self.loose.and_then(|id| self.all.get(&id));
        let widest = self.widest.max(loose.map_or(0.0, |m| m.size().0 / 2.0));
        self.near(at, widest + reach)
    }

    pub fn ids_of<const N: usize>(&self, kinds: [MobKind; N]) -> Vec<i32> {
        self.of(kinds).map(|(&id, _)| id).collect()
    }

    pub fn ids_near(&self, at: [f64; 3], reach: f64) -> Vec<i32> {
        self.near(at, reach).map(|(&id, _)| id).collect()
    }

    /// The mobs in a chunk.
    pub fn in_chunk(&self, chunk: (i32, i32)) -> impl Iterator<Item = (&i32, &Mob)> {
        let middle = |c: i32| f64::from(c) * 16.0 + 8.0;
        self.near([middle(chunk.0), 0.0, middle(chunk.1)], 1.0)
            .filter(move |(_, m)| m.chunk() == chunk)
    }
}

impl Deref for Mobs {
    type Target = Entities<Mob>;

    fn deref(&self) -> &Entities<Mob> {
        &self.all
    }
}

impl<'a> IntoIterator for &'a Mobs {
    type Item = (&'a i32, &'a Mob);
    type IntoIter = super::entities::Iter<'a, Mob>;

    fn into_iter(self) -> Self::IntoIter {
        self.all.iter()
    }
}

impl<'a> IntoIterator for &'a mut Mobs {
    type Item = (&'a i32, &'a mut Mob);
    type IntoIter = IterMut<'a, Mob>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl Extend<(i32, Mob)> for Mobs {
    fn extend<I: IntoIterator<Item = (i32, Mob)>>(&mut self, mobs: I) {
        for (id, mob) in mobs {
            self.insert(id, mob);
        }
    }
}

impl Shares for Mobs {
    fn share(&mut self, route: &Route) -> Vec<Self> {
        self.settle();
        let parts = self.all.share(route).into_iter();
        // Those that leave stay listed here, as most of them come back where they were.
        self.lent = parts.len().min(1) * self.listed.len();
        parts
            .map(|all| Self {
                all,
                all_loose: true,
                ..Self::default()
            })
            .collect()
    }

    fn rejoin(&mut self, part: Self) {
        self.lent = 0;
        let back: Vec<i32> = part.all.keys().copied().collect();
        self.all.rejoin(part.all);
        self.settle();
        for id in back {
            self.list(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn mob(kind: MobKind, x: f64, z: f64) -> Mob {
        Mob::new(kind, [x, 64.0, z], &mut Rng::new(1))
    }

    fn near(mobs: &Mobs, x: f64) -> Vec<i32> {
        mobs.ids_near([x, 64.0, 0.5], 3.0)
    }

    #[test]
    fn lists_follow_mobs_that_move_change_and_go() {
        let mut mobs = Mobs::default();
        // Enough chunks with mobs that a look goes by the lists.
        for i in 0..40 {
            mobs.insert(i, mob(MobKind::Cow, f64::from(i) * 64.0 + 0.5, 0.5));
        }
        mobs.insert(50, mob(MobKind::Pig, 64.5, 0.5));
        mobs.insert(45, mob(MobKind::Pig, 64.5, -0.5));
        assert_eq!(near(&mobs, 64.5), [1, 45, 50]);
        assert_eq!(mobs.ids_of([MobKind::Pig]), [45, 50]);
        // Changed in place: found where it is now, at once and later.
        mobs.get_mut(&1).unwrap().pos[0] = 128.5;
        assert_eq!(near(&mobs, 128.5), [1, 2]);
        assert!(mobs
            .near([64.5, 64.0, 0.5], 3.0)
            .all(|(&i, m)| i != 1 || m.pos[0] > 100.0));
        mobs.get_mut(&45).unwrap().kind = MobKind::Cow;
        assert_eq!(mobs.ids_of([MobKind::Pig]), [50]);
        assert_eq!(near(&mobs, 64.5), [45, 50]);
        // Out for its turn, and back somewhere else.
        let mut out = mobs.take(50).unwrap();
        assert_eq!(near(&mobs, 64.5), [45]);
        out.pos[0] = 0.5;
        mobs.put(50, out);
        assert_eq!(near(&mobs, 0.5), [0, 50]);
        for m in mobs.values_mut() {
            m.pos[0] += 64.0;
        }
        // Anything may be anywhere now, so all are asked until they are listed anew.
        assert_eq!(near(&mobs, 64.5).len(), mobs.len());
        mobs.settle();
        assert_eq!(near(&mobs, 64.5), [0, 50]);
        for i in 0..40 {
            mobs.remove(&i);
        }
        assert_eq!(mobs.ids_of([MobKind::Cow, MobKind::Pig]), [45, 50]);
    }

    #[test]
    fn wide_mobs_are_touched_from_afar() {
        let mut mobs = Mobs::default();
        for i in 0..40 {
            mobs.insert(i, mob(MobKind::Cow, f64::from(i) * 64.0 + 0.5, 300.5));
        }
        let mut slime = mob(MobKind::Slime, 40.5, 0.5);
        slime.slime_size = 100;
        mobs.insert(50, slime);
        assert!(mobs.touching([18.0, 64.0, 0.5]).any(|(&id, _)| id == 50));
    }
}
