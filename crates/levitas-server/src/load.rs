//! How busy the processor is and how full the disk, for `/levitas tps` and the like.
//!
//! As with memory (`memory.rs`), each system is asked in its own way. A processor only
//! tells how long it has worked so far, so readings are kept: how busy it was of late is
//! the difference between two of them.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Readings are a second apart, and a quarter of an hour of them is kept.
const APART: Duration = Duration::from_millis(900);
const KEPT: usize = 901;

/// How long all cores together have worked since the computer started, in some unit.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Reading {
    /// Working or not.
    all: u64,
    /// Working for anyone.
    busy: u64,
    /// Working for this server.
    own: u64,
}

/// How much of all cores together was used, from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Usage {
    pub system: f64,
    pub process: f64,
}

/// Room on a disk, in bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Disk {
    pub used: u64,
    pub total: u64,
}

static HISTORY: Mutex<VecDeque<(Instant, Reading)>> = Mutex::new(VecDeque::new());

/// Takes a reading, unless the last one is fresh.
pub fn note() {
    let now = Instant::now();
    let mut kept = HISTORY.lock().unwrap_or_else(PoisonError::into_inner);
    if kept.back().is_some_and(|(at, _)| now - *at < APART) {
        return;
    }
    if let Some(reading) = system::cpu() {
        if kept.len() == KEPT {
            kept.pop_front();
        }
        kept.push_back((now, reading));
    }
}

/// How busy the processor was over the last so many seconds, or for as long as is known.
pub fn cpu(seconds: u64) -> Option<Usage> {
    let (now, latest) = (Instant::now(), system::cpu()?);
    let kept = HISTORY.lock().unwrap_or_else(PoisonError::into_inner);
    let window = Duration::from_secs(seconds);
    let outside = kept.iter().rev().find(|(at, _)| now - *at >= window);
    let &(_, before) = outside.or(kept.front())?;
    between(before, latest)
}

fn between(before: Reading, after: Reading) -> Option<Usage> {
    let all = after.all.saturating_sub(before.all);
    let share = |a: u64, b: u64| (a.saturating_sub(b) as f64 / all as f64).clamp(0.0, 1.0);
    (all > 0).then(|| Usage {
        system: share(after.busy, before.busy),
        process: share(after.own, before.own),
    })
}

/// The disk a folder is on. `None` where Levitas does not know how to ask.
pub fn disk(folder: &Path) -> Option<Disk> {
    system::disk(folder)
}

#[cfg(windows)]
mod system {
    use super::{Disk, Reading};
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    /// `FILETIME` of the Windows API: the low half first.
    type FileTime = [u32; 2];

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetSystemTimes(idle: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
        fn GetProcessTimes(
            process: *mut c_void,
            created: *mut FileTime,
            ended: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn GetDiskFreeSpaceExW(
            folder: *const u16,
            free_to_us: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }

    fn whole([low, high]: FileTime) -> u64 {
        u64::from(high) << 32 | u64::from(low)
    }

    pub fn cpu() -> Option<Reading> {
        let [mut idle, mut kernel, mut user] = [FileTime::default(); 3];
        let [mut created, mut ended, mut own_kernel, mut own_user] = [FileTime::default(); 4];
        // SAFETY: all pointers are to values that outlive the calls and have the size of
        // a `FILETIME`; the handle of the current process needs no closing.
        let done = unsafe {
            GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0
                && GetProcessTimes(
                    GetCurrentProcess(),
                    &mut created,
                    &mut ended,
                    &mut own_kernel,
                    &mut own_user,
                ) != 0
        };
        // The time in the kernel has the idle time in it.
        let all = whole(kernel) + whole(user);
        done.then(|| Reading {
            all,
            busy: all.saturating_sub(whole(idle)),
            own: whole(own_kernel) + whole(own_user),
        })
    }

    pub fn disk(folder: &Path) -> Option<Disk> {
        let folder = std::path::absolute(folder).ok()?;
        let name: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
        let (mut ours, mut total, mut free) = (0, 0, 0);
        // SAFETY: the name ends with a zero, and the numbers outlive the call.
        let done =
            unsafe { GetDiskFreeSpaceExW(name.as_ptr(), &mut ours, &mut total, &mut free) != 0 };
        done.then(|| Disk {
            used: total.saturating_sub(free),
            total,
        })
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::{Disk, Reading};
    use std::path::Path;

    pub fn cpu() -> Option<Reading> {
        let all = std::fs::read_to_string("/proc/stat").ok()?;
        let own = std::fs::read_to_string("/proc/self/stat").ok()?;
        read(&all, &own)
    }

    /// From the files as proc(5) describes them, both in clock ticks.
    fn read(all: &str, own: &str) -> Option<Reading> {
        // cpu user nice system idle iowait irq softirq steal; guests are in user already.
        let line = all.lines().next()?.strip_prefix("cpu ")?;
        let times: Vec<u64> = line
            .split_whitespace()
            .take(8)
            .map_while(|t| t.parse().ok())
            .collect();
        let sum: u64 = times.iter().sum();
        let idle = times.get(3)? + times.get(4).unwrap_or(&0);
        // The name, in brackets, may have spaces in it; the state comes after it.
        let (_, rest) = own.rsplit_once(')')?;
        let mut rest = rest.split_whitespace().skip(11);
        let user: u64 = rest.next()?.parse().ok()?;
        let system: u64 = rest.next()?.parse().ok()?;
        Some(Reading {
            all: sum,
            busy: sum - idle,
            own: user + system,
        })
    }

    /// Only laid out like this where a `long` has 64 bits.
    #[cfg(target_pointer_width = "64")]
    pub fn disk(folder: &Path) -> Option<Disk> {
        use std::os::unix::ffi::OsStrExt;
        extern "C" {
            fn statvfs(path: *const std::ffi::c_char, out: *mut [u64; 32]) -> i32;
        }
        let name = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
        // Larger than the struct. It begins with the block size, the fragment size, and
        // the blocks there are and are free, in fragments.
        let mut out = [0u64; 32];
        // SAFETY: the name ends with a zero, and `out` is large enough and aligned.
        let done = unsafe { statvfs(name.as_ptr(), &mut out) == 0 };
        let [_, fragment, all, free, ..] = out;
        done.then(|| Disk {
            used: all.saturating_sub(free) * fragment,
            total: all * fragment,
        })
    }

    #[cfg(not(target_pointer_width = "64"))]
    pub fn disk(_: &Path) -> Option<Disk> {
        None
    }

    #[cfg(test)]
    #[test]
    fn proc_files_are_read() {
        let all = "cpu  100 5 50 800 20 1 4 20 7 0\ncpu0 1 1 1 1\n";
        let own = "42 (my (odd) name) S 1 42 42 0 -1 4194304 9 0 0 0 30 12 0 0 20 0 8 0 100";
        let wanted = Reading {
            all: 1000,
            busy: 180,
            own: 42,
        };
        assert_eq!(read(all, own), Some(wanted));
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod system {
    use super::{Disk, Reading};

    pub fn cpu() -> Option<Reading> {
        None
    }

    pub fn disk(_: &std::path::Path) -> Option<Disk> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_are_of_the_time_between() {
        let r = |all, busy, own| Reading { all, busy, own };
        let got = between(r(1000, 500, 100), r(2000, 750, 200)).unwrap();
        assert_eq!((got.system, got.process), (0.25, 0.1));
        assert_eq!(between(r(5, 1, 1), r(5, 1, 1)), None);
    }

    #[test]
    #[cfg(any(windows, target_os = "linux"))]
    fn work_shows() {
        let before = system::cpu().unwrap();
        let start = Instant::now();
        let mut n = 0u64;
        while start.elapsed() < Duration::from_millis(300) {
            n = std::hint::black_box(n.wrapping_mul(31) + 1);
        }
        let after = system::cpu().unwrap();
        assert!(after.own > before.own, "{before:?} {after:?}");
        let usage = between(before, after).unwrap();
        // Some of a core at least, and no more than all that was done.
        assert!(usage.process > 0.0 && usage.system > 0.0, "{usage:?}");
        let disk = disk(Path::new(".")).unwrap();
        assert!(disk.used > 0 && disk.used < disk.total, "{disk:?}");
    }
}
