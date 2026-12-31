//! Random sequences, following the Minecraft Wiki (Random sequence format): numbers by
//! name that come out the same for the same world seed, for `/random`. Loot tables here
//! do not draw from them.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use levitas_nbt::{Compound, Tag};

/// The most sequences kept, as anyone who may use the command can make more.
const MOST: usize = 10_000;

/// How a sequence is seeded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seeding {
    pub salt: i32,
    pub world_seed: bool,
    pub own_name: bool,
}

const VANILLA: Seeding = Seeding {
    salt: 0,
    world_seed: true,
    own_name: true,
};

#[derive(Default)]
struct All {
    seeding: Option<Seeding>,
    sequences: BTreeMap<String, [u64; 2]>,
    changed: bool,
}

/// Every sequence of a world; clones share them.
#[derive(Clone, Default)]
pub struct Sequences(Arc<Mutex<All>>);

fn mix(mut v: u64) -> u64 {
    v = (v ^ (v >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    v = (v ^ (v >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    v ^ (v >> 31)
}

fn seeded(name: &str, seed: i64, how: Seeding) -> [u64; 2] {
    let mut v = i64::from(how.salt);
    if how.world_seed {
        v ^= seed;
    }
    let mut low = v as u64 ^ 0x6a09_e667_f3bc_c909;
    let mut high = low.wrapping_add(0x9e37_79b9_7f4a_7c15);
    if how.own_name {
        let hash = md5(name.as_bytes());
        low ^= u64::from_be_bytes(hash[..8].try_into().expect("8 bytes"));
        high ^= u64::from_be_bytes(hash[8..].try_into().expect("8 bytes"));
    }
    let state = [mix(low), mix(high)];
    if state == [0, 0] {
        // The generator would stand still.
        return [0x9e37_79b9_7f4a_7c15, 0x6a09_e667_f3bc_c909];
    }
    state
}

/// The next number of Xoroshiro128++.
fn next(s: &mut [u64; 2]) -> u64 {
    let [a, mut b] = *s;
    let out = a.wrapping_add(b).rotate_left(17).wrapping_add(a);
    b ^= a;
    *s = [a.rotate_left(49) ^ b ^ (b << 21), b.rotate_left(28)];
    out
}

/// A number from 0 to `n` - 1, each as likely.
fn below(s: &mut [u64; 2], n: u32) -> u32 {
    let mut wide = u64::from(next(s) as u32) * u64::from(n);
    if (wide as u32) < n {
        let least = n.wrapping_neg() % n;
        while (wide as u32) < least {
            wide = u64::from(next(s) as u32) * u64::from(n);
        }
    }
    (wide >> 32) as u32
}

impl Sequences {
    fn with<T>(&self, f: impl FnOnce(&mut All) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// A number from `min` to `max` out of a sequence, which starts if it is new.
    pub fn draw(&self, name: &str, seed: i64, min: i32, max: i32) -> i32 {
        let span = (i64::from(max) - i64::from(min) + 1).clamp(1, i64::from(u32::MAX)) as u32;
        self.with(|all| {
            let how = all.seeding.unwrap_or(VANILLA);
            let mut state = all
                .sequences
                .get(name)
                .copied()
                .unwrap_or_else(|| seeded(name, seed, how));
            let n = below(&mut state, span);
            if all.sequences.len() < MOST || all.sequences.contains_key(name) {
                all.sequences.insert(name.to_owned(), state);
            }
            all.changed = true;
            (i64::from(min) + i64::from(n)) as i32
        })
    }

    /// Starts a sequence over.
    pub fn reset(&self, name: &str, seed: i64, how: Option<Seeding>) {
        self.with(|all| {
            let how = how.or(all.seeding).unwrap_or(VANILLA);
            if all.sequences.len() < MOST || all.sequences.contains_key(name) {
                all.sequences
                    .insert(name.to_owned(), seeded(name, seed, how));
            }
            all.changed = true;
        });
    }

    /// Forgets every sequence; from now on they start this way. Returns how many there
    /// were.
    pub fn reset_all(&self, how: Option<Seeding>) -> usize {
        self.with(|all| {
            if how.is_some() {
                all.seeding = how;
            }
            all.changed = true;
            std::mem::take(&mut all.sequences).len()
        })
    }

    pub fn names(&self) -> Vec<String> {
        self.with(|all| all.sequences.keys().cloned().collect())
    }

    pub fn load(&self, dir: &Path) {
        let Some(nbt) = super::storage::saved_data(dir, "random_sequences") else {
            return;
        };
        self.with(|all| {
            let flag = |key: &str| nbt.int(key).is_none_or(|v| v != 0);
            all.seeding = Some(Seeding {
                salt: nbt.int("salt").unwrap_or(0) as i32,
                world_seed: flag("include_world_seed"),
                own_name: flag("include_sequence_id"),
            });
            let Some(sequences) = nbt.compound("sequences") else {
                return;
            };
            for (name, s) in sequences.iter() {
                let source = match s {
                    Tag::Compound(s) => s.get("source"),
                    _ => None,
                };
                if let Some(Tag::LongArray(v)) = source {
                    if let [low, high] = v[..] {
                        all.sequences
                            .insert(name.to_owned(), [low as u64, high as u64]);
                    }
                }
            }
        });
    }

    pub fn save(&self, dir: &Path) {
        let data = self.with(|all| {
            if !std::mem::take(&mut all.changed) {
                return None;
            }
            let how = all.seeding.unwrap_or(VANILLA);
            let mut sequences = Compound::new();
            for (name, s) in &all.sequences {
                let source = Tag::LongArray(vec![s[0] as i64, s[1] as i64]);
                sequences.insert(name, Compound::new().with("source", source));
            }
            Some(
                Compound::new()
                    .with("salt", how.salt)
                    .with("include_world_seed", how.world_seed)
                    .with("include_sequence_id", how.own_name)
                    .with("sequences", sequences),
            )
        });
        let Some(data) = data else { return };
        if let Err(e) = super::storage::save_data(dir, "random_sequences", data) {
            tracing::error!("could not save the random sequences: {e}");
        }
    }
}

/// MD5 (RFC 1321), which names are hashed with. No secret depends on it.
fn md5(text: &[u8]) -> [u8; 16] {
    const TURNS: [[u32; 4]; 4] = [
        [7, 12, 17, 22],
        [5, 9, 14, 20],
        [4, 11, 16, 23],
        [6, 10, 15, 21],
    ];
    let mut data = text.to_vec();
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&(text.len() as u64 * 8).to_le_bytes());
    let mut h: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    for block in data.chunks_exact(64) {
        let word =
            |i: usize| u32::from_le_bytes(block[i * 4..i * 4 + 4].try_into().expect("4 bytes"));
        let [mut a, mut b, mut c, mut d] = h;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let k = (((i + 1) as f64).sin().abs() * 4_294_967_296.0) as u32;
            let sum = a.wrapping_add(f).wrapping_add(k).wrapping_add(word(g));
            (a, d, c) = (d, c, b);
            b = b.wrapping_add(sum.rotate_left(TURNS[i / 16][i % 4]));
        }
        for (h, v) in h.iter_mut().zip([a, b, c, d]) {
            *h = h.wrapping_add(v);
        }
    }
    let mut out = [0; 16];
    for (out, h) in out.chunks_exact_mut(4).zip(h) {
        out.copy_from_slice(&h.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_are_md5() {
        let hex = |t: &str| md5(t.as_bytes()).map(|b| format!("{b:02x}")).concat();
        assert_eq!(hex(""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex("abc"), "900150983cd24fb0d6963f7d28e17f72");
        let long =
            "12345678901234567890123456789012345678901234567890123456789012345678901234567890";
        assert_eq!(hex(long), "57edf4a22be3c955ac49da2e2107b67a");
    }

    #[test]
    fn a_sequence_comes_out_the_same_and_is_saved() {
        let a = Sequences::default();
        let b = Sequences::default();
        let draw =
            |s: &Sequences| -> Vec<i32> { (0..20).map(|_| s.draw("a:b", 42, 1, 6)).collect() };
        let first = draw(&a);
        assert_eq!(first, draw(&b));
        assert!(first.iter().all(|n| (1..=6).contains(n)));
        assert_ne!(first, draw(&a), "it goes on");
        a.reset("a:b", 42, None);
        assert_eq!(first, draw(&a));
        let dir = std::env::temp_dir().join(format!("levitas-sequences-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        a.save(&dir);
        let c = Sequences::default();
        c.load(&dir);
        assert_eq!(draw(&a), draw(&c));
        assert_eq!(c.reset_all(None), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
