//! How much memory the server uses, for `/ram` and the like.
//!
//! Neither the standard library nor any crate the server has tells; Windows and Linux each
//! have a simple way of their own.

/// In bytes: what the process holds in memory, and what the machine has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Memory {
    pub used: u64,
    pub total: u64,
    /// The most the process has held so far.
    pub peak: u64,
    /// What everything on the machine together leaves free.
    pub free: u64,
}

impl Memory {
    /// How full it is, from 0 to 1.
    pub fn share(self) -> f32 {
        (self.used as f64 / self.total.max(1) as f64).clamp(0.0, 1.0) as f32
    }
}

/// `None` where Levitas does not know how to ask.
pub fn now() -> Option<Memory> {
    system::now()
}

#[cfg(windows)]
mod system {
    use super::Memory;
    use std::ffi::c_void;

    /// `PROCESS_MEMORY_COUNTERS` of the Windows API.
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        quotas: [usize; 4],
        pagefile: usize,
        peak_pagefile: usize,
    }

    /// `MEMORYSTATUSEX` of the Windows API.
    #[repr(C)]
    #[derive(Default)]
    struct Status {
        size: u32,
        load: u32,
        total: u64,
        free: u64,
        others: [u64; 5],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(process: *mut c_void, out: *mut Counters, size: u32) -> i32;
        fn GlobalMemoryStatusEx(out: *mut Status) -> i32;
    }

    pub fn now() -> Option<Memory> {
        let size = std::mem::size_of::<Counters>() as u32;
        let mut counters = Counters {
            size,
            ..Default::default()
        };
        let mut status = Status {
            size: std::mem::size_of::<Status>() as u32,
            ..Default::default()
        };
        // SAFETY: both structs are laid out as Windows documents them, know their own size,
        // and outlive the calls; the handle of the current process needs no closing.
        let done = unsafe {
            K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) != 0
                && GlobalMemoryStatusEx(&mut status) != 0
        };
        done.then_some(Memory {
            used: counters.working_set as u64,
            total: status.total,
            peak: counters.peak_working_set as u64,
            free: status.free,
        })
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::Memory;

    pub fn now() -> Option<Memory> {
        Some(Memory {
            used: field("/proc/self/status", "VmRSS:")?,
            total: field("/proc/meminfo", "MemTotal:")?,
            peak: field("/proc/self/status", "VmHWM:")?,
            free: field("/proc/meminfo", "MemAvailable:")?,
        })
    }

    /// A line such as `VmRSS:     1234 kB`, in bytes.
    fn field(file: &str, name: &str) -> Option<u64> {
        let text = std::fs::read_to_string(file).ok()?;
        let line = text.lines().find_map(|l| l.strip_prefix(name))?;
        let kilobytes: u64 = line.split_whitespace().next()?.parse().ok()?;
        Some(kilobytes * 1024)
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod system {
    pub fn now() -> Option<super::Memory> {
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(any(windows, target_os = "linux"))]
    fn the_server_knows_its_memory() {
        let before = super::now().unwrap();
        assert!(before.used > 1 << 20 && before.used < before.total);
        // 64 MB more, touched so that they are really there.
        let block = std::hint::black_box(vec![1u8; 64 << 20]);
        let after = super::now().unwrap();
        assert!(
            after.used > before.used + (32 << 20),
            "{before:?} {after:?}"
        );
        assert_eq!(after.total, before.total);
        assert!(after.peak >= after.used && after.free < after.total);
        drop(block);
    }
}
