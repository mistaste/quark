//! Opt-in developer profiling for ordinary synthetic extraction workloads.
//! The counters are process-wide; measure one extraction at a time, and reset
//! only after all workers have joined. No user data, paths or telemetry.
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    StageInit,
    DirectoryCreate,
    FileCreate,
    FileCreateLockWait,
    ProviderInclusive,
    OutputWrite,
    Flush,
    FileProvenance,
    FileProvenanceLockWait,
    DurableSync,
    DirectoryProvenance,
    VerifyStage,
    SourceGuard,
    Publish,
}
const PHASES: [Phase; 14] = [
    Phase::StageInit,
    Phase::DirectoryCreate,
    Phase::FileCreate,
    Phase::FileCreateLockWait,
    Phase::ProviderInclusive,
    Phase::OutputWrite,
    Phase::Flush,
    Phase::FileProvenance,
    Phase::FileProvenanceLockWait,
    Phase::DurableSync,
    Phase::DirectoryProvenance,
    Phase::VerifyStage,
    Phase::SourceGuard,
    Phase::Publish,
];
const N: usize = PHASES.len();
struct Counters {
    calls: AtomicU64,
    wall_ns: AtomicU64,
    cpu_ns: AtomicU64,
    cpu_samples: AtomicU64,
}
impl Counters {
    const fn new() -> Self {
        Self {
            calls: AtomicU64::new(0),
            wall_ns: AtomicU64::new(0),
            cpu_ns: AtomicU64::new(0),
            cpu_samples: AtomicU64::new(0),
        }
    }
}
static COUNTERS: [Counters; N] = [const { Counters::new() }; N];

#[derive(Clone, Copy, Debug)]
pub struct Measurement {
    pub phase: Phase,
    pub calls: u64,
    /// Sum of elapsed durations across all callers, not total operation wall time.
    pub wall_ns: u64,
    /// CPU duration from successful thread CPU clock samples only.
    pub cpu_ns: u64,
    pub cpu_samples: u64,
}

/// Reset only in an isolated benchmark with no active extraction.
pub fn reset() {
    for c in &COUNTERS {
        for counter in [&c.calls, &c.wall_ns, &c.cpu_ns, &c.cpu_samples] {
            counter.store(0, Ordering::Relaxed);
        }
    }
}

/// Get a consistent snapshot after the measured operation and its workers end.
pub fn snapshot() -> [Measurement; N] {
    std::array::from_fn(|i| {
        let c = &COUNTERS[i];
        Measurement {
            phase: PHASES[i],
            calls: c.calls.load(Ordering::Relaxed),
            wall_ns: c.wall_ns.load(Ordering::Relaxed),
            cpu_ns: c.cpu_ns.load(Ordering::Relaxed),
            cpu_samples: c.cpu_samples.load(Ordering::Relaxed),
        }
    })
}

pub(crate) struct Scope {
    phase: Phase,
    wall_start: Instant,
    cpu_start: Option<u64>,
}
impl Scope {
    pub(crate) fn start(phase: Phase) -> Self {
        let cpu_start = thread_cpu_ns();
        Self {
            phase,
            wall_start: Instant::now(),
            cpu_start,
        }
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        let wall = self
            .wall_start
            .elapsed()
            .as_nanos()
            .min(u128::from(u64::MAX)) as u64;
        let cpu = self
            .cpu_start
            .and_then(|start| thread_cpu_ns()?.checked_sub(start));
        let counters = &COUNTERS[self.phase as usize];
        counters.calls.fetch_add(1, Ordering::Relaxed);
        counters.wall_ns.fetch_add(wall, Ordering::Relaxed);
        if let Some(cpu) = cpu {
            counters.cpu_ns.fetch_add(cpu, Ordering::Relaxed);
            counters.cpu_samples.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[cfg(windows)]
fn thread_cpu_ns() -> Option<u64> {
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentThread, GetThreadTimes},
    };
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: valid current-thread pseudo handle; each writable FILETIME is
    // initialized and distinct. No handle ownership is transferred.
    let ok = unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return None;
    }
    let units = |v: FILETIME| (u64::from(v.dwHighDateTime) << 32) | u64::from(v.dwLowDateTime);
    units(kernel).checked_add(units(user))?.checked_mul(100)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn thread_cpu_ns() -> Option<u64> {
    let mut ts = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: the clock reads current-thread CPU time into a valid out pointer.
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, ts.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: successful clock_gettime initialized the timespec.
    let ts = unsafe { ts.assume_init() };
    u64::try_from(ts.tv_sec)
        .ok()?
        .checked_mul(1_000_000_000)?
        .checked_add(u64::try_from(ts.tv_nsec).ok()?)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn thread_cpu_ns() -> Option<u64> {
    None
}
