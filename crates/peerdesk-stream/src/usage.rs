//! CPU and memory of this process, for the live statistics.

use std::time::Instant;

pub struct Usage {
    last_cpu_100ns: u64,
    last_at: Instant,
    cores: u32,
}

impl Usage {
    pub fn new() -> Self {
        Self {
            last_cpu_100ns: cpu_time_100ns(),
            last_at: Instant::now(),
            cores: std::thread::available_parallelism().map_or(1, |n| n.get() as u32),
        }
    }

    /// (CPU percent of the whole machine since the last call, working set MB).
    pub fn sample(&mut self) -> (f32, u32) {
        let now = Instant::now();
        let cpu = cpu_time_100ns();
        let wall_100ns = now.duration_since(self.last_at).as_nanos() as f64 / 100.0;
        let percent = if wall_100ns > 0.0 {
            (cpu.saturating_sub(self.last_cpu_100ns) as f64 / wall_100ns / f64::from(self.cores)
                * 100.0) as f32
        } else {
            0.0
        };
        self.last_cpu_100ns = cpu;
        self.last_at = now;
        (percent, memory_mb())
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn cpu_time_100ns() -> u64 {
    use windows::Win32::{Foundation::FILETIME, System::Threading::*};
    let (mut c, mut e, mut k, mut u) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: valid out pointers; pseudo handle of the current process.
    if unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) }.is_err() {
        return 0;
    }
    let ft = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    ft(k) + ft(u)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn memory_mb() -> u32 {
    use windows::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };
    let mut pmc = PROCESS_MEMORY_COUNTERS::default();
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: `pmc` is a correctly sized out struct.
    if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, size) }.as_bool() {
        (pmc.WorkingSetSize / (1024 * 1024)) as u32
    } else {
        0
    }
}

#[cfg(not(windows))]
fn cpu_time_100ns() -> u64 {
    0
}

#[cfg(not(windows))]
fn memory_mb() -> u32 {
    0
}
