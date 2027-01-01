//! Paletted containers: the compact storage the protocol (and Anvil) use for block states
//! and biomes. A section with one kind of block costs a few bytes; a varied section stores
//! small palette indices instead of full state IDs.

use levitas_protocol::varint;

/// Sizing rules for one kind of container.
#[derive(Debug, Clone, Copy)]
pub struct Kind {
    /// Number of entries: 4096 blocks or 64 biomes per section.
    pub entries: usize,
    /// Smallest bits per entry for the indirect (palette) form.
    pub min_bits: u8,
    /// Largest bits per entry before switching to direct (global ID) storage.
    pub max_indirect_bits: u8,
    /// Bits per entry for direct storage: enough for every possible value.
    pub direct_bits: u8,
}

impl Kind {
    pub fn blocks() -> Self {
        Self {
            entries: 4096,
            min_bits: 4,
            max_indirect_bits: 8,
            direct_bits: bits_for(levitas_registry::BLOCK_STATE_COUNT),
        }
    }

    pub fn biomes(biome_count: usize) -> Self {
        Self {
            entries: 64,
            min_bits: 1,
            max_indirect_bits: 3,
            direct_bits: bits_for(biome_count),
        }
    }
}

/// Bits needed to store values `0..count`.
pub fn bits_for(count: usize) -> u8 {
    (usize::BITS - (count.max(2) - 1).leading_zeros()) as u8
}

#[derive(Debug, Clone)]
pub struct PalettedContainer {
    kind: Kind,
    storage: Storage,
}

#[derive(Debug, Clone)]
enum Storage {
    Single(u16),
    Indirect {
        palette: Vec<u16>,
        data: PackedArray,
    },
    Direct(PackedArray),
}

impl PalettedContainer {
    pub fn single(kind: Kind, value: u16) -> Self {
        Self {
            kind,
            storage: Storage::Single(value),
        }
    }

    pub fn get(&self, index: usize) -> u16 {
        match &self.storage {
            Storage::Single(value) => *value,
            Storage::Indirect { palette, data } => palette[data.get(index) as usize],
            Storage::Direct(data) => data.get(index) as u16,
        }
    }

    /// Sets an entry and returns the previous value.
    pub fn set(&mut self, index: usize, value: u16) -> u16 {
        let old = self.get(index);
        if old == value {
            return old;
        }
        let kind = self.kind;
        match &mut self.storage {
            Storage::Single(current) => {
                let palette = vec![*current, value];
                let mut data = PackedArray::new(kind.min_bits, kind.entries);
                data.set(index, 1);
                self.storage = Storage::Indirect { palette, data };
            }
            Storage::Indirect { palette, data } => {
                let slot = match palette.iter().position(|&p| p == value) {
                    Some(slot) => slot,
                    None => {
                        palette.push(value);
                        palette.len() - 1
                    }
                };
                if slot < 1 << data.bits {
                    data.set(index, slot as u64);
                } else if data.bits < kind.max_indirect_bits {
                    *data = data.repack(data.bits + 1);
                    data.set(index, slot as u64);
                } else {
                    let mut direct = PackedArray::new(kind.direct_bits, kind.entries);
                    data.for_each(|i, v| direct.set(i, u64::from(palette[v as usize])));
                    direct.set(index, u64::from(value));
                    self.storage = Storage::Direct(direct);
                }
            }
            Storage::Direct(data) => data.set(index, u64::from(value)),
        }
        old
    }

    /// Whether `value` might be in the container: a quick check of the palette, which
    /// may still list values since replaced.
    pub fn may_contain(&self, value: u16) -> bool {
        match &self.storage {
            Storage::Single(v) => *v == value,
            Storage::Indirect { palette, .. } => palette.contains(&value),
            Storage::Direct(_) => true,
        }
    }

    /// Whether a value `wanted` picks might be in the container (see `may_contain`).
    pub fn may_contain_any(&self, wanted: impl Fn(u16) -> bool) -> bool {
        match &self.storage {
            Storage::Single(v) => wanted(*v),
            Storage::Indirect { palette, .. } => palette.iter().any(|&v| wanted(v)),
            Storage::Direct(_) => true,
        }
    }

    /// Builds a container holding `values` (one per entry), in the most compact form.
    pub fn from_values(kind: Kind, values: &[u16]) -> Self {
        assert_eq!(values.len(), kind.entries);
        let mut palette: Vec<u16> = Vec::new();
        let mut indices: Vec<u16> = Vec::with_capacity(values.len());
        // Most blocks are like the one before.
        let mut last = None;
        for &v in values {
            let slot = match last {
                Some((value, slot)) if value == v => slot,
                _ => match palette.iter().position(|&p| p == v) {
                    Some(slot) => slot as u16,
                    None => {
                        palette.push(v);
                        palette.len() as u16 - 1
                    }
                },
            };
            last = Some((v, slot));
            indices.push(slot);
        }
        let storage = if palette.len() == 1 {
            Storage::Single(palette[0])
        } else {
            let bits = bits_for(palette.len()).max(kind.min_bits);
            if bits <= kind.max_indirect_bits {
                let mut data = PackedArray::new(bits, kind.entries);
                for (i, &slot) in indices.iter().enumerate() {
                    data.set(i, u64::from(slot));
                }
                Storage::Indirect { palette, data }
            } else {
                let mut data = PackedArray::new(kind.direct_bits, kind.entries);
                for (i, &v) in values.iter().enumerate() {
                    data.set(i, u64::from(v));
                }
                Storage::Direct(data)
            }
        };
        Self { kind, storage }
    }

    /// Every entry's value, in index order.
    pub fn values(&self) -> Vec<u16> {
        let mut values = vec![0; self.kind.entries];
        self.read_into(&mut values);
        values
    }

    /// Every entry's value, in index order, into `values`.
    pub fn read_into(&self, values: &mut [u16]) {
        match &self.storage {
            Storage::Single(value) => values.fill(*value),
            Storage::Indirect { palette, data } => {
                data.for_each(|i, v| values[i] = palette[v as usize]);
            }
            Storage::Direct(data) => data.for_each(|i, v| values[i] = v as u16),
        }
    }

    /// How many entries `wanted` picks; it is asked about each value once if there are few.
    pub fn count(&self, wanted: impl Fn(u16) -> bool) -> usize {
        match &self.storage {
            Storage::Single(v) => self.kind.entries * usize::from(wanted(*v)),
            Storage::Indirect { palette, data } => {
                let mut picked = [0usize; 256];
                for (slot, &v) in picked.iter_mut().zip(palette) {
                    *slot = usize::from(wanted(v));
                }
                let mut count = 0;
                if picked.contains(&1) {
                    data.for_each(|_, v| count += picked[v as usize & 255]);
                }
                count
            }
            Storage::Direct(data) => {
                let mut count = 0;
                data.for_each(|_, v| count += usize::from(wanted(v as u16)));
                count
            }
        }
    }

    /// Network form: bits per entry, palette, then the packed longs (no length prefix
    /// since 1.21.5).
    pub fn encode(&self, out: &mut Vec<u8>) {
        match &self.storage {
            Storage::Single(value) => {
                out.push(0);
                varint::write(out, i32::from(*value));
            }
            Storage::Indirect { palette, data } => {
                out.push(data.bits);
                varint::write(out, palette.len() as i32);
                for &p in palette {
                    varint::write(out, i32::from(p));
                }
                data.encode(out);
            }
            Storage::Direct(data) => {
                out.push(data.bits);
                data.encode(out);
            }
        }
    }
}

/// Fixed-width entries packed into longs, lowest bits first. Entries never straddle two
/// longs; leftover high bits are padding.
#[derive(Debug, Clone)]
struct PackedArray {
    bits: u8,
    /// Entries in each long, and 2^18 divided by that, rounded up: what dividing by it
    /// comes down to for indices below 4096.
    per_long: u8,
    reciprocal: u32,
    entries: u16,
    longs: Box<[u64]>,
}

impl PackedArray {
    fn new(bits: u8, entries: usize) -> Self {
        let per_long = 64 / bits;
        Self {
            bits,
            per_long,
            reciprocal: (1u32 << 18).div_ceil(u32::from(per_long)),
            entries: entries as u16,
            longs: vec![0; entries.div_ceil(usize::from(per_long))].into(),
        }
    }

    fn mask(&self) -> u64 {
        (1 << self.bits) - 1
    }

    /// Which long an entry is in, and how far up.
    #[inline]
    fn place(&self, index: usize) -> (usize, u32) {
        debug_assert!(index < 4096);
        let index = index as u32;
        let long = (index * self.reciprocal) >> 18;
        let within = index - long * u32::from(self.per_long);
        (long as usize, within * u32::from(self.bits))
    }

    #[inline]
    fn get(&self, index: usize) -> u64 {
        let (long, shift) = self.place(index);
        (self.longs[long] >> shift) & self.mask()
    }

    /// All entries in order.
    fn for_each(&self, mut f: impl FnMut(usize, u64)) {
        let (mask, per_long) = (self.mask(), usize::from(self.per_long));
        let entries = usize::from(self.entries);
        for (l, &long) in self.longs.iter().enumerate() {
            let mut long = long;
            let first = l * per_long;
            for i in first..(first + per_long).min(entries) {
                f(i, long & mask);
                long >>= self.bits;
            }
        }
    }

    fn set(&mut self, index: usize, value: u64) {
        let (long, shift) = self.place(index);
        let mask = self.mask();
        let long = &mut self.longs[long];
        *long = (*long & !(mask << shift)) | ((value & mask) << shift);
    }

    fn repack(&self, bits: u8) -> Self {
        let mut packed = Self::new(bits, usize::from(self.entries));
        self.for_each(|i, v| packed.set(i, v));
        packed
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.reserve(self.longs.len() * 8);
        for long in &self.longs {
            out.extend_from_slice(&long.to_be_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_bits_cover_all_block_states() {
        let kind = Kind::blocks();
        assert!(1usize << kind.direct_bits >= levitas_registry::BLOCK_STATE_COUNT);
        assert_eq!(bits_for(64), 6);
        assert_eq!(bits_for(65), 7);
    }

    #[test]
    fn grows_from_single_to_indirect_to_direct() {
        let mut c = PalettedContainer::single(Kind::blocks(), 0);
        assert_eq!(c.set(5, 7), 0);
        assert_eq!(c.get(5), 7);
        assert_eq!(c.get(6), 0);

        // 300 distinct values overflow an 8-bit palette and force direct storage.
        for i in 0..300u16 {
            c.set(usize::from(i) * 13, i + 1);
        }
        assert!(matches!(c.storage, Storage::Direct(_)));
        for i in 0..300u16 {
            assert_eq!(c.get(usize::from(i) * 13), i + 1);
        }
    }

    #[test]
    fn places_are_right_at_every_width() {
        for (bits, entries) in (1..=3).map(|b| (b, 64)).chain((4..=16).map(|b| (b, 4096))) {
            let data = PackedArray::new(bits, entries);
            let per_long = 64 / usize::from(bits);
            for i in 0..entries {
                let shift = (i % per_long) * usize::from(bits);
                assert_eq!(data.place(i), (i / per_long, shift as u32), "{bits} bits");
            }
        }
    }

    #[test]
    fn long_count_matches_entries_at_every_width() {
        let mut c = PalettedContainer::single(Kind::blocks(), 0);
        // 17 values need 5 bits: 12 per long, so ceil(4096 / 12) = 342 longs.
        for i in 0..17u16 {
            c.set(usize::from(i), i + 1);
        }
        let Storage::Indirect { data, .. } = &c.storage else {
            panic!("expected indirect storage");
        };
        assert_eq!(data.bits, 5);
        assert_eq!(data.longs.len(), 342);
    }

    #[test]
    fn from_values_picks_the_compact_form() {
        let kind = Kind::blocks();
        assert!(matches!(
            PalettedContainer::from_values(kind, &[3; 4096]).storage,
            Storage::Single(3)
        ));
        let mixed: Vec<u16> = (0..4096).map(|i| (i % 20) as u16).collect();
        let c = PalettedContainer::from_values(kind, &mixed);
        assert!(matches!(&c.storage, Storage::Indirect { data, .. } if data.bits == 5));
        assert_eq!(c.values(), mixed);
        let varied: Vec<u16> = (0..4096).map(|i| (i % 1000) as u16).collect();
        let c = PalettedContainer::from_values(kind, &varied);
        assert!(matches!(c.storage, Storage::Direct(_)));
        assert_eq!(c.values(), varied);
    }

    #[test]
    fn encoded_sizes() {
        let mut out = Vec::new();
        PalettedContainer::single(Kind::blocks(), 9).encode(&mut out);
        assert_eq!(out, [0, 9]);

        let mut c = PalettedContainer::single(Kind::blocks(), 0);
        c.set(0, 1);
        out.clear();
        c.encode(&mut out);
        // bits, palette length, two palette entries, 4096 * 4 bits = 256 longs.
        assert_eq!(out.len(), 1 + 1 + 2 + 256 * 8);
        assert_eq!(out[0], 4);
    }
}
