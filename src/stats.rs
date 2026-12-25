//! What this process is using right now, read from Windows once a second.
use std::{
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::{Duration, Instant},
};

static DOWNLOADED: AtomicU64 = AtomicU64::new(0);

/// Called wherever something arrives from the network.
pub fn downloaded(bytes: usize) {
    DOWNLOADED.fetch_add(bytes as u64, Relaxed);
}

#[derive(Default)]
pub struct Stats {
    pub cpu: f32,    // percent of the whole PC, like Task Manager
    pub ram: u64,    // bytes
    pub speed: u64,  // bytes per second
    pub total: u64,  // bytes since start
    last: Option<(Instant, Duration)>,
}

impl Stats {
    pub fn update(&mut self) {
        if self.last.is_some_and(|(at, _)| at.elapsed() < Duration::from_secs(1)) {
            return;
        }
        let (now, used) = (Instant::now(), os::cpu_time());
        let total = DOWNLOADED.load(Relaxed);
        if let Some((at, before)) = self.last {
            let wall = now.duration_since(at).as_secs_f32();
            let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f32;
            self.cpu = used.saturating_sub(before).as_secs_f32() / wall / cores * 100.0;
            self.speed = ((total - self.total) as f32 / wall) as u64;
        }
        self.ram = os::memory();
        self.total = total;
        self.last = Some((now, used));
    }

    pub fn line(&self) -> String {
        format!(
            "cpu {:.1}%  ram {}  net ↓{}/s  total {}",
            self.cpu,
            size(self.ram),
            size(self.speed),
            size(self.total)
        )
    }
}

fn size(bytes: u64) -> String {
    match bytes {
        0..=999_999 => format!("{} KB", bytes / 1024),
        _ => format!("{:.1} MB", bytes as f32 / 1_048_576.0),
    }
}

#[cfg(windows)]
mod os {
    use std::{ffi::c_void, time::Duration};

    /// PROCESS_MEMORY_COUNTERS_EX2
    #[repr(C)]
    #[derive(Default)]
    struct Memory {
        size: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        quotas: [usize; 4],
        pagefile: usize,
        peak_pagefile: usize,
        private: usize,
        private_working_set: usize,
        shared_commit: u64,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessTimes(p: *mut c_void, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn K32GetProcessMemoryInfo(p: *mut c_void, out: *mut Memory, size: u32) -> i32;
    }

    pub fn cpu_time() -> Duration {
        let (mut a, mut b, mut kernel, mut user) = (0, 0, 0, 0);
        // SAFETY: four valid places for FILETIME values (100 ns units).
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut kernel, &mut user) };
        Duration::from_nanos((kernel + user) * 100)
    }

    /// The private working set: the "Memory" column of Task Manager.
    pub fn memory() -> u64 {
        let mut m = Memory::default();
        let full = std::mem::size_of::<Memory>() as u32;
        // SAFETY: the size passed never exceeds the struct. Older Windows only
        // accepts the first 72 bytes, which hold the plain working set.
        unsafe {
            if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, full) != 0 {
                return m.private_working_set as u64;
            }
            K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, 72);
        }
        m.working_set as u64
    }
}

#[cfg(not(windows))]
mod os {
    pub fn cpu_time() -> std::time::Duration {
        Default::default()
    }
    pub fn memory() -> u64 {
        0
    }
}
