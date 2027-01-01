//! Hash maps for the world: quick, and the same in every run.
//!
//! The standard library's maps guard against keys an attacker chose, at several times the
//! cost, and put things in another order in each run. A world looks up chunks and entities
//! many times for every mob in every tick, and a tick has to come out the same however it is
//! worked out, so its maps do without both. Keys are positions, IDs and names: of what the
//! game has, and of players, who can be as many as the server lets in.

use std::hash::{BuildHasherDefault, Hasher};

pub type HashMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<Quick>>;
pub type HashSet<K> = std::collections::HashSet<K, BuildHasherDefault<Quick>>;

/// Multiplies each word into the state and folds the two halves of the product together, so
/// that all bits of the key reach all bits of the hash.
#[derive(Clone, Copy, Debug)]
pub struct Quick(u64);

const START: u64 = 0x243F_6A88_85A3_08D3;
const FACTOR: u64 = 0x9E37_79B9_7F4A_7C15;

impl Default for Quick {
    #[inline]
    fn default() -> Self {
        Self(START)
    }
}

impl Quick {
    #[inline]
    fn mix(&mut self, word: u64) {
        let product = u128::from(self.0 ^ word) * u128::from(FACTOR);
        self.0 = (product as u64) ^ ((product >> 64) as u64);
    }
}

impl Hasher for Quick {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<8>();
        for word in words {
            self.mix(u64::from_le_bytes(*word));
        }
        if !rest.is_empty() {
            let mut last = [0; 8];
            last[..rest.len()].copy_from_slice(rest);
            self.mix(u64::from_le_bytes(last) ^ ((rest.len() as u64) << 56));
        }
    }

    #[inline]
    fn write_u8(&mut self, n: u8) {
        self.mix(u64::from(n));
    }

    #[inline]
    fn write_u16(&mut self, n: u16) {
        self.mix(u64::from(n));
    }

    #[inline]
    fn write_u32(&mut self, n: u32) {
        self.mix(u64::from(n));
    }

    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.mix(n);
    }

    #[inline]
    fn write_u128(&mut self, n: u128) {
        self.mix(n as u64);
        self.mix((n >> 64) as u64);
    }

    #[inline]
    fn write_usize(&mut self, n: usize) {
        self.mix(n as u64);
    }

    #[inline]
    fn write_i32(&mut self, n: i32) {
        self.mix(u64::from(n as u32));
    }

    #[inline]
    fn write_i64(&mut self, n: i64) {
        self.mix(n as u64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::BuildHasher;

    fn hash<T: std::hash::Hash>(t: T) -> u64 {
        BuildHasherDefault::<Quick>::default().hash_one(t)
    }

    #[test]
    fn chunks_spread_over_a_table() {
        // As many places as chunks: at random about 37 in 100 stay empty.
        let places: HashSet<u64> = (-64..64)
            .flat_map(|x: i32| (-64..64).map(move |z: i32| hash((x, z)) % (1 << 14)))
            .collect();
        assert!(places.len() > 9_500, "{}", places.len());
        // The top bits tell apart what shares a place.
        let tops: HashSet<u64> = (0..128).map(|x: i32| hash((x, 7)) >> 57).collect();
        assert!(tops.len() > 64, "{}", tops.len());
    }

    #[test]
    fn names_differ_by_all_of_their_letters() {
        let names = [
            "",
            "a",
            "b",
            "aaaaaaaa",
            "aaaaaaaab",
            "baaaaaaa",
            "aaaaaaaa\0",
        ];
        let hashes: HashSet<u64> = names.iter().map(|n| hash(*n)).collect();
        assert_eq!(hashes.len(), names.len());
    }
}
