//! Anvil region files (`r.<x>.<z>.mca`): 32x32 chunks per file, stored in 4 KiB sectors.
//!
//! The file starts with two 4 KiB tables: 1024 chunk locations (3-byte sector offset,
//! 1-byte sector count) and 1024 modification times. Each chunk is a 4-byte length, a
//! compression byte and the compressed NBT. Chunks over 255 sectors go to an external
//! `c.<x>.<z>.mcc` file and set the compression byte's high bit.

use crate::hash::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};

use levitas_nbt::Compound;

const SECTOR: usize = 4096;
const HEADER_SECTORS: usize = 2;
const MAX_SECTORS_PER_CHUNK: usize = 255;
const GZIP: u8 = 1;
const ZLIB: u8 = 2;
const UNCOMPRESSED: u8 = 3;
const LZ4: u8 = 4;
const EXTERNAL: u8 = 0x80;

/// How new chunks are compressed: vanilla's `region-file-compression` (deflate, lz4 or
/// none). Chunks are read whatever way they were written.
static COMPRESSION: AtomicU8 = AtomicU8::new(ZLIB);

/// Sets the compression from `region-file-compression`'s value; unknown values keep
/// deflate. Returns whether the value was known.
pub fn set_compression(name: &str) -> bool {
    let kind = match name {
        "deflate" => ZLIB,
        "lz4" => LZ4,
        "none" => UNCOMPRESSED,
        _ => return false,
    };
    COMPRESSION.store(kind, Ordering::Relaxed);
    true
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub struct RegionFile {
    file: File,
    dir: PathBuf,
    region: (i32, i32),
    locations: [u32; 1024],
    timestamps: [u32; 1024],
    /// Which sectors of the file are in use.
    used: Vec<bool>,
}

impl RegionFile {
    /// Opens (or creates) the region file for region `(rx, rz)` in `dir`.
    pub fn open(dir: &Path, rx: i32, rz: i32) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("r.{rx}.{rz}.mca"));
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        let len = file.metadata()?.len() as usize;
        if len < HEADER_SECTORS * SECTOR {
            file.set_len((HEADER_SECTORS * SECTOR) as u64)?;
        }
        let mut header = vec![0u8; HEADER_SECTORS * SECTOR];
        file.seek(SeekFrom::Start(0))?;
        file.read_exact(&mut header)?;
        let word = |i: usize| u32::from_be_bytes(header[i * 4..i * 4 + 4].try_into().unwrap());

        let sectors = file.metadata()?.len() as usize / SECTOR;
        let mut region = Self {
            file,
            dir: dir.to_owned(),
            region: (rx, rz),
            locations: [0; 1024],
            timestamps: [0; 1024],
            used: vec![false; sectors.max(HEADER_SECTORS)],
        };
        region.used[..HEADER_SECTORS].fill(true);
        for i in 0..1024 {
            region.timestamps[i] = word(1024 + i);
            let location = word(i);
            let (offset, count) = ((location >> 8) as usize, (location & 0xFF) as usize);
            // Entries pointing into the header, past the end or onto another chunk are
            // treated as missing chunks rather than trusted.
            let valid = location != 0
                && offset >= HEADER_SECTORS
                && count > 0
                && offset + count <= sectors
                && !region.used[offset..offset + count].iter().any(|&u| u);
            if valid {
                region.locations[i] = location;
                region.used[offset..offset + count].fill(true);
            }
        }
        Ok(region)
    }

    fn index(lx: usize, lz: usize) -> usize {
        (lx & 31) + (lz & 31) * 32
    }

    fn external_path(&self, lx: usize, lz: usize) -> PathBuf {
        let x = self.region.0 * 32 + lx as i32;
        let z = self.region.1 * 32 + lz as i32;
        self.dir.join(format!("c.{x}.{z}.mcc"))
    }

    /// Whether a chunk (local coordinates 0..32) is stored.
    pub fn has(&self, lx: usize, lz: usize) -> bool {
        self.locations[Self::index(lx, lz)] != 0
    }

    /// The compressed NBT of a chunk and what it is compressed with, if it is stored.
    fn read_packed(&mut self, lx: usize, lz: usize) -> io::Result<Option<(u8, Vec<u8>)>> {
        let location = self.locations[Self::index(lx, lz)];
        if location == 0 {
            return Ok(None);
        }
        let (offset, count) = ((location >> 8) as usize, (location & 0xFF) as usize);
        let mut sectors = vec![0u8; count * SECTOR];
        self.file.seek(SeekFrom::Start((offset * SECTOR) as u64))?;
        self.file.read_exact(&mut sectors)?;
        let length = u32::from_be_bytes(sectors[..4].try_into().unwrap()) as usize;
        if length == 0 || length + 4 > sectors.len() {
            return Err(invalid(format!(
                "chunk {lx},{lz} has invalid length {length}"
            )));
        }
        let kind = sectors[4];
        let data = if kind & EXTERNAL != 0 {
            fs::read(self.external_path(lx, lz))?
        } else {
            sectors[5..4 + length].to_vec()
        };
        Ok(Some((kind & !EXTERNAL, data)))
    }

    /// The uncompressed NBT of a chunk, if it is stored.
    pub fn read(&mut self, lx: usize, lz: usize) -> io::Result<Option<Vec<u8>>> {
        self.read_packed(lx, lz)?
            .map(|(kind, data)| decompress(kind, &data))
            .transpose()
    }

    /// Stores a chunk's uncompressed NBT, compressed as `set_compression` chose (zlib
    /// unless told otherwise).
    pub fn write(&mut self, lx: usize, lz: usize, nbt: &[u8], timestamp: u32) -> io::Result<()> {
        let (kind, compressed) = compress(nbt)?;
        self.write_packed(lx, lz, kind, &compressed, timestamp)
    }

    fn write_packed(
        &mut self,
        lx: usize,
        lz: usize,
        kind: u8,
        compressed: &[u8],
        timestamp: u32,
    ) -> io::Result<()> {
        let external = 5 + compressed.len() > MAX_SECTORS_PER_CHUNK * SECTOR;
        let mut record = Vec::new();
        if external {
            fs::write(self.external_path(lx, lz), compressed)?;
            record.extend_from_slice(&1u32.to_be_bytes());
            record.push(kind | EXTERNAL);
        } else {
            record.extend_from_slice(&(compressed.len() as u32 + 1).to_be_bytes());
            record.push(kind);
            record.extend_from_slice(compressed);
        }
        let count = record.len().div_ceil(SECTOR);
        record.resize(count * SECTOR, 0);

        // Write to fresh sectors first and only then point the header at them and free
        // the old ones, so a crash mid-write leaves the previous copy intact.
        let offset = self.allocate(count);
        self.file.seek(SeekFrom::Start((offset * SECTOR) as u64))?;
        self.file.write_all(&record)?;

        let index = Self::index(lx, lz);
        let old = self.locations[index];
        self.locations[index] = ((offset as u32) << 8) | count as u32;
        self.timestamps[index] = timestamp;
        self.file.seek(SeekFrom::Start((index * 4) as u64))?;
        self.file.write_all(&self.locations[index].to_be_bytes())?;
        self.file
            .seek(SeekFrom::Start((SECTOR + index * 4) as u64))?;
        self.file.write_all(&timestamp.to_be_bytes())?;
        self.file.flush()?;

        if old != 0 {
            let (o, c) = ((old >> 8) as usize, (old & 0xFF) as usize);
            self.used[o..o + c].fill(false);
        }
        if !external {
            // A smaller copy replaced an oversized one.
            let _ = fs::remove_file(self.external_path(lx, lz));
        }
        Ok(())
    }

    /// Finds `count` free sectors (first fit), growing the file when needed.
    fn allocate(&mut self, count: usize) -> usize {
        let mut run = 0;
        for i in HEADER_SECTORS..self.used.len() {
            run = if self.used[i] { 0 } else { run + 1 };
            if run == count {
                let start = i + 1 - count;
                self.used[start..=i].fill(true);
                return start;
            }
        }
        let start = self.used.len() - run;
        self.used.resize(start + count, false);
        self.used[start..].fill(true);
        start
    }
}

/// Compresses with what new chunks are compressed with, and tells what that is.
fn compress(nbt: &[u8]) -> io::Result<(u8, Vec<u8>)> {
    let kind = COMPRESSION.load(Ordering::Relaxed);
    Ok(match kind {
        LZ4 => (kind, crate::lz4::compress(nbt)),
        UNCOMPRESSED => (kind, nbt.to_vec()),
        _ => {
            let level = flate2::Compression::default();
            let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), level);
            encoder.write_all(nbt)?;
            (kind, encoder.finish()?)
        }
    })
}

fn decompress(kind: u8, data: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    match kind {
        GZIP => {
            flate2::read::GzDecoder::new(data).read_to_end(&mut out)?;
        }
        ZLIB => {
            flate2::read::ZlibDecoder::new(data).read_to_end(&mut out)?;
        }
        UNCOMPRESSED => out.extend_from_slice(data),
        LZ4 => out = crate::lz4::decompress(data)?,
        other => return Err(invalid(format!("unknown chunk compression {other}"))),
    }
    Ok(out)
}

/// The region files of one dimension, opened on demand. Clones share them, so that other
/// threads can read chunks beside the world.
///
/// Chunks can be written later, by threads of its own: packing one takes milliseconds. One
/// that still waits for that is read from memory.
#[derive(Clone)]
pub struct RegionStorage {
    shared: Arc<Shared>,
    /// Where the writers get the chunks from; there are none before the first one.
    queue: Arc<OnceLock<mpsc::Sender<(i32, i32)>>>,
}

/// Threads that write, for each storage.
const WRITERS: usize = 2;
/// With so many chunks waiting to be written, whoever brings more has to wait too.
const MOST_WAITING: usize = 2048;
/// How often writing a chunk is tried again.
const TRIES: usize = 3;

/// Whoever holds `regions` may take `waiting` as well, but not the other way round.
struct Shared {
    regions: Mutex<Regions>,
    waiting: Mutex<Waiting>,
    /// Told whenever a chunk is no longer waiting.
    written: Condvar,
}

/// A chunk that could not be written, and why.
pub type Failure = ((i32, i32), io::Error);

/// Makes the NBT of a chunk, when it is written or read.
type Making = dyn Fn() -> Compound + Send + Sync;

#[derive(Default)]
struct Waiting {
    /// The latest of each chunk, with a number no other has.
    chunks: HashMap<(i32, i32), (u64, Arc<Making>)>,
    count: u64,
    failures: Vec<Failure>,
}

impl Shared {
    fn regions(&self) -> MutexGuard<'_, Regions> {
        self.regions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes the chunk that waits at `at`, unless another writer was quicker.
    fn write_waiting(&self, at: (i32, i32)) {
        let Some((number, making)) = self.waiting().chunks.get(&at).cloned() else {
            return;
        };
        let packed = pack(&making());
        let mut result = self.write_packed(at, number, &packed);
        // Something else may have the file open for a moment.
        for _ in 0..TRIES {
            if result.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            result = self.write_packed(at, number, &packed);
        }
        let mut waiting = self.waiting();
        if waiting.chunks.get(&at).map(|w| w.0) == Some(number) {
            waiting.chunks.remove(&at);
            if let Err(e) = result {
                waiting.failures.push((at, e));
            }
        }
        self.written.notify_all();
    }

    fn write_packed(
        &self,
        at: (i32, i32),
        number: u64,
        packed: &io::Result<(u8, Vec<u8>)>,
    ) -> io::Result<()> {
        let packed = packed
            .as_ref()
            .map_err(|e| io::Error::new(e.kind(), e.to_string()))?;
        let mut regions = self.regions();
        // Packed meanwhile, there may be a newer one; that has its own turn.
        if self.waiting().chunks.get(&at).map(|w| w.0) != Some(number) {
            return Ok(());
        }
        regions.write(at, packed)
    }

    fn wait_until(&self, most: usize) {
        let mut waiting = self.waiting();
        while waiting.chunks.len() > most {
            waiting = self
                .written
                .wait(waiting)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// The NBT of a chunk, compressed, and with what.
fn pack(nbt: &Compound) -> io::Result<(u8, Vec<u8>)> {
    compress(&levitas_nbt::to_bytes("", nbt))
}

struct Regions {
    dir: PathBuf,
    files: HashMap<(i32, i32), RegionFile>,
}

impl Regions {
    fn write(&mut self, (cx, cz): (i32, i32), (kind, packed): &(u8, Vec<u8>)) -> io::Result<()> {
        let timestamp = std::time::UNIX_EPOCH
            .elapsed()
            .unwrap_or_default()
            .as_secs() as u32;
        let (lx, lz) = ((cx & 31) as usize, (cz & 31) as usize);
        self.file(cx, cz)?
            .write_packed(lx, lz, *kind, packed, timestamp)
    }

    fn file(&mut self, cx: i32, cz: i32) -> io::Result<&mut RegionFile> {
        let region = (cx >> 5, cz >> 5);
        if !self.files.contains_key(&region) {
            let file = RegionFile::open(&self.dir, region.0, region.1)?;
            self.files.insert(region, file);
        }
        Ok(self.files.get_mut(&region).expect("just inserted"))
    }
}

impl RegionStorage {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            shared: Arc::new(Shared {
                regions: Mutex::new(Regions {
                    dir: dir.into(),
                    files: HashMap::default(),
                }),
                waiting: Mutex::default(),
                written: Condvar::new(),
            }),
            queue: Arc::default(),
        }
    }

    /// Whether chunk `(cx, cz)` has been saved. Quick: files keep that in memory. One that
    /// cannot be opened counts too, so that reading tells what is wrong.
    pub fn has(&self, cx: i32, cz: i32) -> bool {
        if self.shared.waiting().chunks.contains_key(&(cx, cz)) {
            return true;
        }
        self.shared
            .regions()
            .file(cx, cz)
            .map_or(true, |f| f.has((cx & 31) as usize, (cz & 31) as usize))
    }

    /// The NBT of chunk `(cx, cz)`, if it has been saved.
    pub fn read(&self, cx: i32, cz: i32) -> io::Result<Option<Compound>> {
        let waiting = self.shared.waiting().chunks.get(&(cx, cz)).cloned();
        if let Some((_, making)) = waiting {
            return Ok(Some(making()));
        }
        let packed = self
            .shared
            .regions()
            .file(cx, cz)?
            .read_packed((cx & 31) as usize, (cz & 31) as usize)?;
        // Unpacking takes longer than reading, and holds up nobody else.
        let Some((kind, data)) = packed else {
            return Ok(None);
        };
        Ok(Some(levitas_nbt::from_bytes(&decompress(kind, &data)?)?.1))
    }

    pub fn write(&self, cx: i32, cz: i32, nbt: &Compound) -> io::Result<()> {
        let packed = pack(nbt)?;
        let mut regions = self.shared.regions();
        // One that still waits is older.
        self.shared.waiting().chunks.remove(&(cx, cz));
        let result = regions.write((cx, cz), &packed);
        self.shared.written.notify_all();
        result
    }

    /// Has a chunk written by another thread. What goes wrong is told by
    /// [`RegionStorage::failures`].
    pub fn write_later(&self, cx: i32, cz: i32, nbt: Compound) {
        self.make_later(cx, cz, move || nbt.clone());
    }

    /// Like [`RegionStorage::write_later`], with the NBT made by that other thread too.
    pub fn make_later(
        &self,
        cx: i32,
        cz: i32,
        making: impl Fn() -> Compound + Send + Sync + 'static,
    ) {
        let queue = self.queue.get_or_init(|| self.start_writers());
        {
            let mut waiting = self.shared.waiting();
            waiting.count += 1;
            let number = waiting.count;
            waiting.chunks.insert((cx, cz), (number, Arc::new(making)));
        }
        if queue.send((cx, cz)).is_err() {
            self.shared.write_waiting((cx, cz)); // no writer is left
        }
        self.shared.wait_until(MOST_WAITING);
    }

    /// Waits until everything is written that was to be written later.
    pub fn flush(&self) {
        self.shared.wait_until(0);
    }

    /// What went wrong with writing later since this was last asked.
    pub fn failures(&self) -> Vec<Failure> {
        std::mem::take(&mut self.shared.waiting().failures)
    }

    /// The writers end once the storage is gone and all is written.
    fn start_writers(&self) -> mpsc::Sender<(i32, i32)> {
        let (queue, jobs) = mpsc::channel::<(i32, i32)>();
        let jobs = Arc::new(Mutex::new(jobs));
        for i in 0..WRITERS {
            let (jobs, shared) = (Arc::clone(&jobs), Arc::clone(&self.shared));
            std::thread::Builder::new()
                .name(format!("levitas-write-{i}"))
                .spawn(move || loop {
                    let job = jobs.lock().unwrap_or_else(PoisonError::into_inner).recv();
                    let Ok(at) = job else {
                        return;
                    };
                    shared.write_waiting(at);
                })
                .expect("writing thread starts");
        }
        queue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("levitas-region-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_latest_of_what_is_written_later_counts() {
        let dir = temp_dir("later");
        let storage = RegionStorage::new(&dir);
        let nbt = |v: i32| Compound::new().with("v", v);
        let value = |s: &RegionStorage, x| s.read(x, 0).unwrap().unwrap().int("v");
        for v in 0..50 {
            for x in 0..20 {
                storage.write_later(x, 0, nbt(v));
                assert!(storage.has(x, 0));
                assert_eq!(value(&storage, x), Some(i64::from(v)));
            }
        }
        storage.write(3, 0, &nbt(100)).unwrap();
        storage.flush();
        assert!(storage.failures().is_empty());
        let again = RegionStorage::new(&dir);
        assert_eq!(value(&again, 3), Some(100));
        assert_eq!(value(&again, 4), Some(49));
        // Nobody has to wait for it: it is written even if the storage goes.
        storage.write_later(5, 0, nbt(7));
        let shared = Arc::downgrade(&storage.shared);
        drop(storage);
        while shared.upgrade().is_some() {
            std::thread::yield_now();
        }
        assert_eq!(value(&RegionStorage::new(&dir), 5), Some(7));
    }

    #[test]
    fn what_cannot_be_written_is_told() {
        let dir = temp_dir("failing");
        // A file where the folder should be.
        fs::write(&dir, "in the way").unwrap();
        let storage = RegionStorage::new(&dir);
        storage.write_later(1, 2, Compound::new());
        storage.flush();
        let failures = storage.failures();
        assert_eq!(failures.iter().map(|f| f.0).collect::<Vec<_>>(), [(1, 2)]);
        // Out of the way in time, all is well.
        storage.write_later(1, 2, Compound::new());
        fs::remove_file(&dir).unwrap();
        storage.flush();
        assert!(storage.failures().is_empty() && storage.has(1, 2));
    }

    #[test]
    fn chunks_survive_reopening() {
        let dir = temp_dir("reopen");
        let storage = RegionStorage::new(&dir);
        for (x, z) in [(0, 0), (31, 31), (-1, -1), (40, -70)] {
            let nbt = Compound::new().with("x", x).with("z", z);
            storage.write(x, z, &nbt).unwrap();
        }
        // Overwrite one chunk with a bigger copy.
        let big = Compound::new().with("data", (0..20_000i64).collect::<Vec<_>>());
        storage.write(0, 0, &big).unwrap();
        drop(storage);

        let storage = RegionStorage::new(&dir);
        assert_eq!(storage.read(0, 0).unwrap(), Some(big));
        assert_eq!(storage.read(31, 31).unwrap().unwrap().int("x"), Some(31));
        assert_eq!(storage.read(40, -70).unwrap().unwrap().int("z"), Some(-70));
        assert_eq!(storage.read(5, 5).unwrap(), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn oversized_chunks_go_to_external_files() {
        let dir = temp_dir("external");
        let storage = RegionStorage::new(&dir);
        // Pseudo-random longs barely compress, so this is well over 1 MiB compressed.
        let mut x = 1u64;
        let noise: Vec<i64> = (0..200_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as i64
            })
            .collect();
        let nbt = Compound::new().with("noise", noise);
        storage.write(3, 4, &nbt).unwrap();
        assert!(dir.join("c.3.4.mcc").exists());
        drop(storage);
        assert_eq!(RegionStorage::new(&dir).read(3, 4).unwrap(), Some(nbt));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn freed_sectors_are_reused() {
        let dir = temp_dir("reuse");
        let mut region = RegionFile::open(&dir, 0, 0).unwrap();
        for _ in 0..10 {
            region.write(0, 0, &[1; 100], 0).unwrap();
        }
        // Rewriting one small chunk keeps the file at header + at most two sectors.
        assert!(region.used.len() <= HEADER_SECTORS + 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn lz4_chunks_are_written_and_read_back() {
        let dir = std::env::temp_dir().join(format!("levitas-lz4-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let nbt = Compound::new()
            .with("DataVersion", 4000)
            .with("Status", "minecraft:full");
        let bytes = levitas_nbt::to_bytes("", &nbt);
        let mut file = RegionFile::open(&dir, 0, 0).unwrap();
        // Written as vanilla does with region-file-compression=lz4.
        let record = {
            let packed = crate::lz4::compress(&bytes);
            let mut r = (packed.len() as u32 + 1).to_be_bytes().to_vec();
            r.push(LZ4);
            r.extend_from_slice(&packed);
            r
        };
        assert_eq!(record[4], 4);
        assert_eq!(decompress(LZ4, &record[5..]).unwrap(), bytes);
        // Written with lz4 chosen: the record says so, and it reads back.
        assert!(set_compression("lz4"));
        file.write(1, 1, &bytes, 0).unwrap();
        assert!(set_compression("deflate"));
        assert_eq!(file.read(1, 1).unwrap().unwrap(), bytes);
        let raw = fs::read(dir.join("r.0.0.mca")).unwrap();
        let location = u32::from_be_bytes(raw[(1 + 32) * 4..(1 + 32) * 4 + 4].try_into().unwrap());
        let at = (location >> 8) as usize * SECTOR;
        assert_eq!(raw[at + 4], LZ4);
        assert!(!set_compression("brotli"));
        let _ = fs::remove_dir_all(&dir);
    }
}
