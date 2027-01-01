//! The entities of a world by ID, in the order of their IDs.
//!
//! IDs are handed out one after the other, so that is the order in which entities came,
//! which is the order vanilla ticks them in as well. What happens in a tick then depends on
//! nothing but the world, not on how a hash map happens to lie in memory.
//!
//! Entities stay in boxes: taking one out for its turn and putting it back moves a pointer.

use std::ops::Index;

use super::regions::{Placed, Route, Shares};

/// So many holes are left before closing them costs less than stepping over them.
const FEW_HOLES: usize = 32;

pub struct Entities<T> {
    /// In ascending order. Those taken out leave their place for when they come back.
    slots: Vec<(i32, Option<Box<T>>)>,
    len: usize,
}

impl<T> Default for Entities<T> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            len: 0,
        }
    }
}

impl<T> Entities<T> {
    /// Where an ID is, or where it would go.
    fn place(&self, id: i32) -> Result<usize, usize> {
        match self.slots.last() {
            Some(&(last, _)) if last < id => Err(self.slots.len()),
            None => Err(0),
            _ => self.slots.binary_search_by_key(&id, |s| s.0),
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get(&self, id: &i32) -> Option<&T> {
        self.slots[self.place(*id).ok()?].1.as_deref()
    }

    /// One with its ID, as [`Entities::iter`] gives them.
    pub fn entry(&self, id: i32) -> Option<(&i32, &T)> {
        let (id, entity) = &self.slots[self.place(id).ok()?];
        Some((id, entity.as_deref()?))
    }

    pub fn get_mut(&mut self, id: &i32) -> Option<&mut T> {
        let at = self.place(*id).ok()?;
        self.slots[at].1.as_deref_mut()
    }

    pub fn contains_key(&self, id: &i32) -> bool {
        self.get(id).is_some()
    }

    pub fn insert(&mut self, id: i32, entity: T) -> Option<T> {
        self.put(id, Box::new(entity)).map(|old| *old)
    }

    /// [`Entities::insert`] for one that was taken out with [`Entities::take`].
    pub fn put(&mut self, id: i32, entity: Box<T>) -> Option<Box<T>> {
        let old = match self.place(id) {
            Ok(at) => self.slots[at].1.replace(entity),
            Err(at) => {
                self.slots.insert(at, (id, Some(entity)));
                None
            }
        };
        self.len += usize::from(old.is_none());
        old
    }

    pub fn remove(&mut self, id: &i32) -> Option<T> {
        self.take(*id).map(|entity| *entity)
    }

    /// Takes one out in its box.
    pub fn take(&mut self, id: i32) -> Option<Box<T>> {
        let at = self.place(id).ok()?;
        let entity = self.slots[at].1.take()?;
        self.len -= 1;
        if self.slots.len() - self.len > FEW_HOLES + self.len / 2 {
            self.slots.retain(|s| s.1.is_some());
        }
        Some(entity)
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&i32, &mut T) -> bool) {
        self.slots
            .retain_mut(|(id, e)| e.as_deref_mut().is_some_and(|e| keep(id, e)));
        self.len = self.slots.len();
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        self.len = 0;
    }

    pub fn iter(&self) -> Iter<'_, T> {
        Iter(self.slots.iter())
    }

    pub fn iter_mut(&mut self) -> IterMut<'_, T> {
        IterMut(self.slots.iter_mut())
    }

    /// Those with greater IDs: what came since.
    pub fn after(&self, id: i32) -> Iter<'_, T> {
        let from = self.slots.partition_point(|s| s.0 <= id);
        Iter(self.slots[from..].iter())
    }

    pub fn keys(&self) -> impl Iterator<Item = &i32> + Clone {
        self.iter().map(|(id, _)| id)
    }

    pub fn values(&self) -> impl Iterator<Item = &T> + Clone {
        self.iter().map(|(_, e)| e)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.iter_mut().map(|(_, e)| e)
    }

    pub fn drain(&mut self) -> impl Iterator<Item = (i32, T)> {
        std::mem::take(self).into_iter()
    }
}

pub struct Iter<'a, T>(std::slice::Iter<'a, (i32, Option<Box<T>>)>);

impl<T> Clone for Iter<'_, T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<'a, T> Iterator for Iter<'a, T> {
    type Item = (&'a i32, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.0
            .find_map(|(id, e)| e.as_deref().map(|entity| (id, entity)))
    }
}

pub struct IterMut<'a, T>(std::slice::IterMut<'a, (i32, Option<Box<T>>)>);

impl<'a, T> Iterator for IterMut<'a, T> {
    type Item = (&'a i32, &'a mut T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.0
            .find_map(|(id, e)| e.as_deref_mut().map(|entity| (&*id, entity)))
    }
}

impl<'a, T> IntoIterator for &'a Entities<T> {
    type Item = (&'a i32, &'a T);
    type IntoIter = Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, T> IntoIterator for &'a mut Entities<T> {
    type Item = (&'a i32, &'a mut T);
    type IntoIter = IterMut<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl<T> IntoIterator for Entities<T> {
    type Item = (i32, T);
    type IntoIter = std::iter::FilterMap<
        std::vec::IntoIter<(i32, Option<Box<T>>)>,
        fn((i32, Option<Box<T>>)) -> Option<(i32, T)>,
    >;

    fn into_iter(self) -> Self::IntoIter {
        self.slots
            .into_iter()
            .filter_map(|(id, e)| e.map(|entity| (id, *entity)))
    }
}

impl<T> Extend<(i32, T)> for Entities<T> {
    fn extend<I: IntoIterator<Item = (i32, T)>>(&mut self, entities: I) {
        for (id, entity) in entities {
            self.insert(id, entity);
        }
    }
}

impl<T> FromIterator<(i32, T)> for Entities<T> {
    fn from_iter<I: IntoIterator<Item = (i32, T)>>(entities: I) -> Self {
        let mut all = Self::default();
        all.extend(entities);
        all
    }
}

impl<T> Index<&i32> for Entities<T> {
    type Output = T;

    fn index(&self, id: &i32) -> &T {
        self.get(id).expect("an entity of that ID")
    }
}

impl<T: Placed> Shares for Entities<T> {
    fn share(&mut self, route: &Route) -> Vec<Self> {
        let mut parts: Vec<Self> = (0..route.parts).map(|_| Self::default()).collect();
        for (id, slot) in &mut self.slots {
            let to = slot.as_deref().map_or(0, |e| route.point(e.place()));
            if to > 0 {
                let part = &mut parts[to - 1];
                part.slots.push((*id, slot.take()));
                part.len += 1;
                self.len -= 1;
            }
        }
        parts
    }

    fn rejoin(&mut self, part: Self) {
        let mut new = Vec::new();
        for (id, entity) in part.slots {
            if entity.is_none() {
                continue;
            }
            self.len += 1;
            // Most left their place here.
            match self.place(id) {
                Ok(at) => self.slots[at].1 = entity,
                Err(_) => new.push((id, entity)),
            }
        }
        if !new.is_empty() {
            self.slots.extend(new);
            self.slots.sort_by_key(|s| s.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn they_go_by_their_ids() {
        let mut e: Entities<char> = [(5, 'e'), (2, 'b'), (9, 'i')].into_iter().collect();
        e.insert(3, 'c');
        assert_eq!(e.values().collect::<String>(), "bcei");
        assert_eq!(e.remove(&3), Some('c'));
        assert_eq!(e.remove(&3), None);
        assert!(!e.contains_key(&3) && e.contains_key(&5) && e.len() == 3);
        // Back in the place it left.
        assert_eq!(e.insert(3, 'C'), None);
        assert_eq!(e.insert(5, 'E'), Some('e'));
        assert_eq!(
            e.iter().map(|(&id, _)| id).collect::<Vec<_>>(),
            [2, 3, 5, 9]
        );
        e.retain(|&id, _| id > 3);
        assert_eq!((e.len(), e[&5]), (2, 'E'));
    }

    #[test]
    fn holes_are_closed() {
        let mut e: Entities<i32> = (0..1000).map(|i| (i, i)).collect();
        for i in 0..990 {
            assert_eq!(e.remove(&i), Some(i));
        }
        assert_eq!(e.len(), 10);
        assert!(e.slots.len() <= 10 + FEW_HOLES + 5);
        assert!(e.keys().copied().eq(990..1000));
    }
}
