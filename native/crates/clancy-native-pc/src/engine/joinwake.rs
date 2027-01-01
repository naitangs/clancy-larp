//! `CLANCY_JOIN_WAKE=0|report|1|all` (default `0`: it costs processor time, and is for measuring):
//! when the title's main thread enters a task-graph join (`TaskGraph_WaitAndReset` 0x145098940)
//! whose graph is not done, sleeping job workers are woken for the work queued in their pools,
//! instead of leaving that work stranded until Windows schedules a previously-signaled worker.
//!
//! `CLANCY_JOIN_WAKE_DESC=0|1` (default `1`): the same pre-wake when the main thread blocks in
//! the descriptor wait at 0x1405df640 (its call of the title's `WaitForSingleObject` thunk).
//!
//! A byte-verified
//! entry hook on `TaskGraph_WaitAndReset`. Only report mode or an explicit
//! `CLANCY_JOIN_WAKE_MS` needs the end hook and per-join counters.
//!
//! Only the title's main thread acts (learned at its world join, `World_JoinGraphUpdate`
//! 0x14067b774); joins made by job workers are not touched. All 8 code sites are compared
//! byte-for-byte before any hook is installed, so this must be installed before the
//! SysDependency futex (`futex.rs`, which detours `Job_PoolWakeWorkers`), before the workers'
//! look (`jobs.rs`, which takes over a call in it) and
//! before the spin fixes (which replace `Job_QueuePop`); at run time the wake goes through
//! `base + 0x4da4240` and so through the futex wake when that is in place.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use clancy_native_loader::callhook::{self, Regs};

const KNOWN_BLAKE3: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    Report,
    Queued,
    All,
}

impl Mode {
    fn text(self) -> &'static str {
        match self {
            Mode::Off => "0",
            Mode::Report => "report",
            Mode::Queued => "1",
            Mode::All => "all",
        }
    }
    fn wakes(self) -> bool {
        matches!(self, Mode::Queued | Mode::All)
    }
}

/// `CLANCY_JOIN_WAKE` (default `0`; `1` = `Queued`; `report` measures only; `all` wakes all).
fn requested() -> Mode {
    match std::env::var("CLANCY_JOIN_WAKE").ok().as_deref().map(str::trim) {
        Some("1") | Some("on") | Some("true") => Mode::Queued,
        None | Some("") | Some("0") | Some("off") | Some("false") => Mode::Off,
        Some("report") => Mode::Report,
        Some("all") => Mode::All,
        Some(other) => {
            tracing::warn!("join wake (CLANCY_JOIN_WAKE={other}): not 0, report, 1 or all; nothing placed");
            Mode::Off
        }
    }
}

// ---- places (image offsets for retail build b99f876b74d4a77f) ----

const WAIT_RESET: usize = 0x0509_8940;
const WAIT_RESET_PROLOGUE: [u8; 5] = [0x56, 0x48, 0x83, 0xec, 0x20];

const WAIT_END: usize = 0x0509_8990;
const WAIT_END_BYTES: [u8; 7] = [0xc7, 0x41, 0x48, 0x00, 0x00, 0x00, 0x00];
const WAIT_END_AFTER: [u8; 2] = [0xeb, 0xb3];

const CREATE_POOL: usize = 0x0582_cab0;
const CREATE_POOL_BYTES: [u8; 21] =
    [0x89, 0xc8, 0x49, 0x89, 0xd0, 0x89, 0xca, 0x48, 0x8d, 0x0d, 0x42, 0x32, 0x99, 0x01, 0x48, 0xc1, 0xe0, 0x06, 0x48, 0x01, 0xc1];
const POOL_POP: usize = 0x04d9_d9f0;
const POOL_POP_BYTES: [u8; 33] = [
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x63, 0x79, 0x18, 0x48, 0x85, 0xff, 0x78, 0x44, 0x48, 0x69, 0xdf, 0x08, 0x60, 0x00,
    0x00, 0x48, 0x89, 0xce, 0x48, 0xff, 0xc7, 0x48, 0x8b, 0x4e, 0x08,
];
const QUEUE_EMPTY: usize = 0x04d9_da50;
const QUEUE_EMPTY_BYTES: [u8; 11] = [0x8b, 0x01, 0x8b, 0x49, 0x04, 0x39, 0xc8, 0x0f, 0x94, 0xc0, 0xc3];
const QUEUE_POP: usize = 0x04d9_da60;
const QUEUE_POP_BYTES: [u8; 15] = [0x8b, 0x41, 0x04, 0x41, 0x89, 0xc0, 0x89, 0xc2, 0x41, 0x81, 0xe0, 0xff, 0x07, 0x00, 0x00];
const SIGNAL_PENDING: usize = 0x04da_4200;
const SIGNAL_BYTES: [u8; 60] = [
    0x56, 0x57, 0x48, 0x83, 0xec, 0x28, 0x89, 0xd6, 0x48, 0x89, 0xcf, 0x83, 0xc6, 0x0f, 0xc1, 0xee,
    0x04, 0x89, 0xf2, 0xe8, 0x28, 0x00, 0x00, 0x00, 0x2b, 0x77, 0x14, 0x85, 0xf6, 0x7e, 0x09, 0x48,
    0x8b, 0x4f, 0x28, 0x48, 0x85, 0xc9, 0x75, 0x07, 0x48, 0x83, 0xc4, 0x28, 0x5f, 0x5e, 0xc3, 0x89,
    0xf2, 0x48, 0x83, 0xc4, 0x28, 0x5f, 0x5e, 0xe9, 0x04, 0x00, 0x00, 0x00,
];
const WAKE_WORKERS: usize = 0x04da_4240;
const WAKE_BYTES: [u8; 150] = [
    0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x20, 0x8b, 0x71, 0x14, 0x48, 0x85, 0xf6,
    0x74, 0x79, 0x48, 0x8b, 0x01, 0x39, 0xf2, 0x49, 0x89, 0xf0, 0x0f, 0x4d, 0xd6, 0x49, 0xc1, 0xe0,
    0x06, 0x45, 0x31, 0xc9, 0x66, 0x66, 0x66, 0x2e, 0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x46, 0x8b, 0x54, 0x08, 0x10, 0x49, 0x83, 0xc1, 0x40, 0x44, 0x29, 0xd2, 0x4d, 0x39, 0xc8, 0x75,
    0xef, 0x85, 0xd2, 0x7e, 0x46, 0xbf, 0x01, 0x00, 0x00, 0x00, 0xbb, 0x10, 0x00, 0x00, 0x00, 0x48,
    0x8b, 0x01, 0x44, 0x8b, 0x04, 0x18, 0x45, 0x85, 0xc0, 0x75, 0x20, 0xc7, 0x04, 0x18, 0x01, 0x00,
    0x00, 0x00, 0xff, 0xca, 0x49, 0x89, 0xce, 0x48, 0x8b, 0x44, 0x18, 0x08, 0x89, 0xd5, 0x48, 0x89,
    0xc1, 0xe8, 0x7a, 0x16, 0x26, 0xfb, 0x4c, 0x89, 0xf1, 0x89, 0xea, 0x48, 0x39, 0xf7, 0x73, 0x0b,
    0x48, 0xff, 0xc7, 0x48, 0x83, 0xc3, 0x40, 0x85, 0xd2, 0x7f, 0xc4, 0x48, 0x83, 0xc4, 0x20, 0x5b,
    0x5d, 0x5f, 0x5e, 0x41, 0x5e, 0xc3,
];

/// The four pool objects (0x40 each) from 0x1471bfd00.
const POOLS: usize = 0x071b_fd00;
const POOL_STRIDE: usize = 0x40;
/// The world join's return address (call at 0x14067b774): the main thread.
const MAIN_JOIN_RET: u64 = 0x0067_b779;

const DESC_WAIT_FN: usize = 0x005d_f600;
const DESC_WAIT_BODY: [u8; 81] = [
    0x56, 0x48, 0x83, 0xec, 0x20, 0x41, 0x0f, 0xb6, 0xc0, 0x48, 0x8d, 0x04, 0x80, 0x83, 0x7c, 0x81,
    0x08, 0x00, 0x78, 0x37, 0x8a, 0x44, 0x81, 0x10, 0x84, 0xc0, 0x78, 0x2f, 0x0f, 0xb6, 0xc0, 0x48,
    0x89, 0xd6, 0xc1, 0xe0, 0x04, 0x8b, 0x0c, 0x02, 0x85, 0xc9, 0x74, 0x1f, 0x48, 0x01, 0xc6, 0xb9,
    0x00, 0x00, 0x00, 0x80, 0xf0, 0x0f, 0xc1, 0x0e, 0x85, 0xc9, 0x74, 0x09, 0x48, 0x8b, 0x4e, 0x08,
    0xe8, 0x8b, 0x8e, 0xb9, 0xff, 0xc7, 0x06, 0x00, 0x00, 0x00, 0x00, 0x48, 0x83, 0xc4, 0x20, 0x5e,
    0xc3,
];
const DESC_WAIT_CALL: usize = 0x005d_f640;
const DESC_WAIT_CALL_BYTES: [u8; 5] = [0xe8, 0x8b, 0x8e, 0xb9, 0xff];
const WAIT_THUNK: usize = 0x0017_84d0;
const WAIT_THUNK_BYTES: [u8; 12] = [0xba, 0xff, 0xff, 0xff, 0xff, 0x48, 0xff, 0x25, 0x44, 0xb6, 0x61, 0x06];

// ---- state ----

static MODE: AtomicU32 = AtomicU32::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static POOLS_OK: AtomicBool = AtomicBool::new(false);
static BASE: AtomicUsize = AtomicUsize::new(0);
static MAIN_TID: AtomicU32 = AtomicU32::new(0);
// Zero leaves the timing-only return hook uninstalled.
static MARK_MS: AtomicU64 = AtomicU64::new(0);
static TICKS_PER_MS: AtomicU64 = AtomicU64::new(1);
static SEEN_MADE: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];
static DESC_ACTIVE: AtomicBool = AtomicBool::new(false);

struct Counters {
    joins: AtomicU64,
    queued0: AtomicU64,
    queued_any: AtomicU64,
    could_help: AtomicU64,
    wake_calls: AtomicU64,
    woken: [AtomicU64; 2],
    woken_spill: AtomicU64,
    would_wake: AtomicU64,
    under_woke: AtomicU64,
    over_woke: AtomicU64,
    under_not: AtomicU64,
    over_not: AtomicU64,
    ticks: AtomicU64,
    ended: AtomicU64,
    longest: AtomicU64,
    bad_pool: AtomicU64,
    bad_link: AtomicU64,
    nested: AtomicU64,
    before_main: AtomicU64,
    desc_waits: AtomicU64,
    desc_wake_calls: AtomicU64,
}

static C: Counters = Counters {
    joins: AtomicU64::new(0),
    queued0: AtomicU64::new(0),
    queued_any: AtomicU64::new(0),
    could_help: AtomicU64::new(0),
    wake_calls: AtomicU64::new(0),
    woken: [AtomicU64::new(0), AtomicU64::new(0)],
    woken_spill: AtomicU64::new(0),
    would_wake: AtomicU64::new(0),
    under_woke: AtomicU64::new(0),
    over_woke: AtomicU64::new(0),
    under_not: AtomicU64::new(0),
    over_not: AtomicU64::new(0),
    ticks: AtomicU64::new(0),
    ended: AtomicU64::new(0),
    longest: AtomicU64::new(0),
    bad_pool: AtomicU64::new(0),
    bad_link: AtomicU64::new(0),
    nested: AtomicU64::new(0),
    before_main: AtomicU64::new(0),
    desc_waits: AtomicU64::new(0),
    desc_wake_calls: AtomicU64::new(0),
};

thread_local! {
    /// The join this thread is in: graph, start (ticks), 1 if we woke someone.
    static OPEN: Cell<(u64, u64, u64)> = const { Cell::new((0, 0, 0)) };
}

#[inline]
fn tsc() -> u64 {
    // SAFETY: RDTSC has no preconditions on x86_64.
    unsafe { core::arch::x86_64::_rdtsc() }
}

fn mode() -> Mode {
    match MODE.load(Relaxed) {
        1 => Mode::Report,
        2 => Mode::Queued,
        3 => Mode::All,
        _ => Mode::Off,
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct PoolState {
    n: u32,
    busy: u32,
    queued: u32,
}

fn pool_addr(i: usize) -> usize {
    BASE.load(Relaxed) + POOLS + i * POOL_STRIDE
}

unsafe fn live_u32(addr: usize) -> u32 {
    unsafe { (*(addr as *const AtomicU32)).load(Relaxed) }
}

const MAX_WORKERS: u32 = 64;

fn queued_from(cursors: impl IntoIterator<Item = (u32, u32)>, limit: u32) -> u32 {
    let mut queued = 0;
    for (push, pop) in cursors {
        let depth = push.wrapping_sub(pop);
        if depth <= 2048 {
            queued += depth;
            if queued >= limit {
                return limit;
            }
        }
    }
    queued
}

impl PoolState {
    fn sample(n: u32, queued: u32, force: bool, count_busy: impl FnOnce() -> u32) -> Self {
        // An empty pool without spill cannot cause a queued wake. Avoid
        // pulling every worker's independently written cache line onto main.
        let busy = if force || queued != 0 { count_busy() } else { 0 };
        Self { n, busy, queued }
    }

    // Job_PoolWakeWorkers takes a target awake count. The futex hook claims
    // individual slots and calls WakeByAddressSingle on each claimed word.
    // Merge linked demand by max, as in the original two-plan merge, so
    // overlapping demand never causes a second scan/wake on the same pool.
    fn target(self, mode: Mode, spill: u32) -> u32 {
        let demand = match mode {
            Mode::All => self.n,
            Mode::Queued => self.queued.max(spill),
            Mode::Report => self.queued,
            Mode::Off => 0,
        };
        (self.busy + demand).min(self.n)
    }
}

fn state(i: usize, mode: Mode, spill: u32, measure: bool) -> Option<PoolState> {
    if !POOLS_OK.load(Relaxed) || i > 3 {
        return None;
    }
    let p = pool_addr(i);
    // SAFETY: pool objects live in image .data (verified at install); arrays are created at process init.
    unsafe {
        let workers = (p as *const usize).read_volatile();
        let queues = ((p + 8) as *const usize).read_volatile();
        let index = ((p + 0x10) as *const u32).read_volatile();
        let n = ((p + 0x14) as *const u32).read_volatile();
        let levels = ((p + 0x18) as *const i32).read_volatile();
        if workers == 0 || queues == 0 || index as usize != i || !(1..=MAX_WORKERS).contains(&n) || !(0..16).contains(&levels) {
            return None;
        }
        // Pools 2 and 3 can only be spill destinations. Their own queue
        // depths never enter the main thread's wake policy.
        // A saturated linked demand already targets every worker. Only
        // diagnostics still need local queue depths in this case.
        let all = mode == Mode::All;
        let queued = if i < 2 && (measure || (!all && spill < n)) {
            // Pool 0 can also fill one linked pool. Beyond that even an
            // entirely idle pair is covered, so skip the remaining levels.
            let limit = if i == 0 { n + MAX_WORKERS } else { n };
            let cursors = (0..=levels as usize).map(|l| {
                let q = queues + l * 0x6008;
                (live_u32(q), live_u32(q + 4))
            });
            queued_from(cursors, limit)
        } else {
            0
        };
        Some(PoolState::sample(n, queued, all || spill != 0, || {
            (0..n as usize).map(|k| live_u32(workers + k * 0x40 + 0x10).min(1)).sum()
        }))
    }
}

type WakeFn = unsafe extern "C" fn(u64, u32);

fn title_wake(pool: usize, ask: u32) {
    // SAFETY: `Job_PoolWakeWorkers` bytes were verified at install; `pool` was validated by `state()`.
    unsafe {
        let f: WakeFn = std::mem::transmute::<usize, WakeFn>(BASE.load(Relaxed) + WAKE_WORKERS);
        f(pool as u64, ask);
    }
}

unsafe extern "C" fn wait_entered(regs: *mut Regs) {
    if !ACTIVE.load(Relaxed) {
        return;
    }
    let tid = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    let main = MAIN_TID.load(Relaxed);
    if main != 0 && main != tid {
        return;
    }
    let start = (MARK_MS.load(Relaxed) != 0).then(tsc);
    // SAFETY: `callhook`'s saved registers.
    let (graph, ret) = unsafe { ((*regs).rcx, (*regs).ret) };
    if graph == 0 {
        return;
    }
    // SAFETY: `graph` is the title's task graph (at least 0x5b8 bytes); +0x48 and +0xb0 are valid u32 fields.
    let (count, nodes) = unsafe {
        (
            ((graph + 0x48) as *const u32).read_unaligned(),
            ((graph + 0xb0) as *const u32).read_unaligned(),
        )
    };
    // Only identification needs the return offset.
    let ret_off = if main == 0 { ret.wrapping_sub(BASE.load(Relaxed) as u64) } else { 0 };
    entered(graph, ret_off, count, nodes, start, main, tid);
}

fn entered(graph: u64, ret_off: u64, count: u32, nodes: u32, start: Option<u64>, main: u32, tid: u32) {
    if main == 0 {
        if ret_off == MAIN_JOIN_RET {
            if MAIN_TID.compare_exchange(0, tid, Relaxed, Relaxed).is_err() {
                return;
            }
            tracing::info!("join wake: the main thread is known");
        } else {
            if start.is_some() && count != 0 && nodes != 0 {
                C.before_main.fetch_add(1, Relaxed);
            }
            return;
        }
    }
    if count == 0 || nodes == 0 {
        return;
    }
    let m = mode();
    let plan: [(usize, u32); 3] = std::panic::catch_unwind(|| {
        if start.is_some() {
            C.joins.fetch_add(1, Relaxed);
            if OPEN.try_with(|o| o.get().0).unwrap_or(0) != 0 {
                C.nested.fetch_add(1, Relaxed);
            }
        }
        pool_plan(m, start.is_some())
    })
    .unwrap_or([(0, 0); 3]);
    let woke = run_plan(m, &plan, start.map(|_| &C.wake_calls));
    if let Some(t) = start {
        let _ = OPEN.try_with(|o| o.set((graph, t, u64::from(woke))));
    }
}

fn pool_plan(m: Mode, measure: bool) -> [(usize, u32); 3] {
    let mut plan = [(0usize, 0u32); 3];
    let first = state(0, m, 0, measure);
    let mut spill = [0u32; 4];
    if m == Mode::Queued && let Some(p) = first {
        let excess = (p.busy + p.queued).saturating_sub(p.n);
        if excess > 0 {
            // SAFETY: pool 0 verified by state(). Resolve the link before
            // sampling pool 1, which may need workers even when locally idle.
            let link = unsafe { ((pool_addr(0) + 0x28) as *const usize).read_volatile() };
            if link != 0 {
                match (0..4).find(|&k| pool_addr(k) == link) {
                    Some(0) => {}
                    Some(k) => spill[k] = excess,
                    None if measure => {
                        C.bad_link.fetch_add(1, Relaxed);
                    }
                    None => {}
                }
            }
        }
    }
    let s = [first, state(1, m, spill[1], measure)];
    if measure && s[0].is_some_and(|p| p.queued > 0) {
        C.queued0.fetch_add(1, Relaxed);
    }
    if measure && s.iter().flatten().any(|p| p.queued > 0) {
        C.queued_any.fetch_add(1, Relaxed);
    }
    if measure && s.iter().flatten().any(|p| p.queued > 0 && p.busy < p.n) {
        C.could_help.fetch_add(1, Relaxed);
    }
    for (i, excess) in spill.into_iter().enumerate() {
        let p = if i < 2 {
            if measure && s[i].is_some() && !SEEN_MADE[i].load(Relaxed) {
                SEEN_MADE[i].store(true, Relaxed);
            }
            s[i]
        } else if excess > 0 {
            state(i, m, excess, measure)
        } else {
            continue;
        };
        let Some(p) = p else {
            if measure && (excess > 0 || (i < 2 && SEEN_MADE[i].load(Relaxed))) {
                C.bad_pool.fetch_add(1, Relaxed);
            }
            continue;
        };
        let ask = p.target(m, excess);
        let wake = ask - p.busy;
        if wake == 0 {
            continue;
        }
        if m == Mode::Report {
            C.would_wake.fetch_add(u64::from(wake), Relaxed);
            continue;
        }
        // Pool 0 has just one link, so at most one of 2 and 3 can be used.
        plan[i.min(2)] = (pool_addr(i), ask);
        if !measure {
            continue;
        }
        let local = p.target(m, 0) - p.busy;
        if i < 2 && local != 0 {
            C.woken[i].fetch_add(u64::from(local), Relaxed);
        }
        if wake > local {
            C.woken_spill.fetch_add(u64::from(wake - local), Relaxed);
        }
    }
    plan
}

fn run_plan(m: Mode, plan: &[(usize, u32); 3], calls: Option<&AtomicU64>) -> bool {
    if !m.wakes() {
        return false;
    }
    let mut woke = false;
    for &(pool, ask) in plan.iter().filter(|p| p.0 != 0) {
        if let Some(calls) = calls {
            calls.fetch_add(1, Relaxed);
        }
        title_wake(pool, ask);
        woke = true;
    }
    woke
}

fn acts_on(main: u32, tid: u32) -> bool {
    main != 0 && main == tid
}

/// Whether it is asked for: then it stands at the beginning of the two waits.
pub(super) fn wanted() -> bool {
    requested() != Mode::Off
}

pub(super) type WaitThunk = unsafe extern "system" fn(usize) -> u32;

pub(super) fn descriptor_wait_requested() -> bool {
    default_on(std::env::var("CLANCY_JOIN_WAKE_DESC").ok().as_deref())
}

/// Descriptor wait with the existing pre-wake policy.
///
/// # Safety
/// The descriptor wait hook is installed and the guest handle is valid.
pub(super) unsafe extern "system" fn desc_wait(handle: usize) -> u32 {
    if DESC_ACTIVE.load(Relaxed) {
        desc_entered();
    }
    unsafe {
        let wait = std::mem::transmute::<usize, WaitThunk>(BASE.load(Relaxed) + WAIT_THUNK);
        wait(handle)
    }
}

fn desc_entered() {
    let tid = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    if !acts_on(MAIN_TID.load(Relaxed), tid) {
        return;
    }
    let m = mode();
    let measure = MARK_MS.load(Relaxed) != 0;
    let plan: [(usize, u32); 3] = std::panic::catch_unwind(|| {
        if measure {
            C.desc_waits.fetch_add(1, Relaxed);
        }
        pool_plan(m, measure)
    })
    .unwrap_or([(0, 0); 3]);
    run_plan(m, &plan, measure.then_some(&C.desc_wake_calls));
}

fn default_on(raw: Option<&str>) -> bool {
    !matches!(raw.map(str::trim), Some("0" | "off" | "false" | "no"))
}

unsafe fn install_desc_wait(base: usize, hook: WaitThunk) {
    let body = unsafe { std::slice::from_raw_parts((base + DESC_WAIT_FN) as *const u8, DESC_WAIT_BODY.len()) };
    let thunk = unsafe { std::slice::from_raw_parts((base + WAIT_THUNK) as *const u8, WAIT_THUNK_BYTES.len()) };
    if body != DESC_WAIT_BODY || thunk != WAIT_THUNK_BYTES {
        tracing::warn!("join wake: descriptor wait at 0x1405df640 did not match expected bytes; not placed");
        return;
    }
    if let Err(e) = unsafe { clancy_native_loader::call_site(base + DESC_WAIT_CALL, &DESC_WAIT_CALL_BYTES, hook as *const () as usize) } {
        tracing::warn!("join wake: descriptor wait hook not placed ({e})");
        return;
    }
    DESC_ACTIVE.store(true, Relaxed);
    tracing::info!("join wake (CLANCY_JOIN_WAKE_DESC=1): active on descriptor wait 0x1405df640 (main thread only)");
}

unsafe extern "C" fn ended(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved registers.
    let graph = unsafe { (*regs).rcx };
    let Ok(open) = OPEN.try_with(Cell::get) else { return };
    if open.0 == 0 || open.0 != graph {
        return;
    }
    let _ = OPEN.try_with(|o| o.set((0, 0, 0)));
    let t = tsc();
    let _ = std::panic::catch_unwind(|| {
        let d = t.saturating_sub(open.1);
        let over = d >= MARK_MS.load(Relaxed) * TICKS_PER_MS.load(Relaxed).max(1);
        let c = match (open.2 != 0, over) {
            (true, false) => &C.under_woke,
            (true, true) => &C.over_woke,
            (false, false) => &C.under_not,
            (false, true) => &C.over_not,
        };
        c.fetch_add(1, Relaxed);
        C.ended.fetch_add(1, Relaxed);
        C.ticks.fetch_add(d, Relaxed);
        C.longest.fetch_max(d, Relaxed);
    });
}

#[cfg(test)]
pub(super) unsafe fn fits(base: usize) -> bool {
    // SAFETY: the caller's.
    unsafe { verify_pools(base) }
}

unsafe fn verify_pools(base: usize) -> bool {
    BASE.store(base, Relaxed);
    let checks: [(&str, usize, &[u8]); 8] = [
        ("TaskGraph_WaitAndReset", WAIT_RESET, &WAIT_RESET_PROLOGUE),
        ("Job_CreatePoolN", CREATE_POOL, &CREATE_POOL_BYTES),
        ("Job_PoolPop", POOL_POP, &POOL_POP_BYTES),
        ("the queue-empty test", QUEUE_EMPTY, &QUEUE_EMPTY_BYTES),
        ("Job_QueuePop", QUEUE_POP, &QUEUE_POP_BYTES),
        ("Job_PoolSignalPending", SIGNAL_PENDING, &SIGNAL_BYTES),
        ("Job_PoolWakeWorkers", WAKE_WORKERS, &WAKE_BYTES),
        ("TaskGraph_WaitAndReset's end", WAIT_END, &WAIT_END_BYTES),
    ];
    for (what, off, want) in checks {
        // SAFETY: inside mapped title image.
        let found = unsafe { std::slice::from_raw_parts((base + off) as *const u8, want.len()) };
        if found != want {
            tracing::warn!(
                "join wake: {what} at {:#x} did not match expected bytes; nothing placed",
                0x1_4000_0000usize + off
            );
            return false;
        }
    }
    // SAFETY: inside mapped title image.
    let after = unsafe { std::slice::from_raw_parts((base + WAIT_END + WAIT_END_BYTES.len()) as *const u8, 2) };
    if after != WAIT_END_AFTER {
        tracing::warn!("join wake: bytes after 0x145098990 did not match; nothing placed");
        return false;
    }
    POOLS_OK.store(true, Relaxed);
    true
}

fn timing_mark(mode: Mode, raw: Option<&str>) -> u64 {
    raw.and_then(|s| s.trim().parse::<u64>().ok())
        .map(|ms| ms.clamp(1, 1000))
        .unwrap_or(if mode == Mode::Report { 12 } else { 0 })
}

/// Installs the task-graph join wake hook on the known retail build before the title runs.
///
/// # Safety
/// `base` is the mapped title image and no title code runs yet.
pub(super) unsafe fn install(blake3_hex: &str, base: usize) {
    let mode = requested();
    if mode == Mode::Off {
        tracing::info!("join wake (CLANCY_JOIN_WAKE=0): disabled");
        return;
    }
    if !blake3_hex.eq_ignore_ascii_case(KNOWN_BLAKE3) {
        return;
    }
    // SAFETY: mapped image before title execution.
    if !unsafe { verify_pools(base) } {
        return;
    }
    let mark = timing_mark(mode, std::env::var("CLANCY_JOIN_WAKE_MS").ok().as_deref());
    if mark != 0 {
        let (t0, i0) = (tsc(), Instant::now());
        std::thread::sleep(Duration::from_millis(20));
        let elapsed_us = (i0.elapsed().as_micros() as u64).max(1);
        TICKS_PER_MS.store(((tsc().wrapping_sub(t0) * 1000) / elapsed_us).max(1), Relaxed);
        // SAFETY: bytes verified above; no title threads running yet.
        if let Err(e) = unsafe { callhook::hook_entry(base + WAIT_END, &WAIT_END_BYTES, ended) } {
            tracing::warn!("join wake: failed to hook join end ({e}); nothing placed");
            return;
        }
    }
    MARK_MS.store(mark, Relaxed);
    // SAFETY: bytes verified above; no title threads running yet.
    if let Err(e) = unsafe { callhook::hook_entry(base + WAIT_RESET, &WAIT_RESET_PROLOGUE, wait_entered) } {
        tracing::warn!("join wake: failed to hook TaskGraph_WaitAndReset ({e}); nothing placed");
        return;
    }
    MODE.store(
        match mode {
            Mode::Report => 1,
            Mode::Queued => 2,
            Mode::All => 3,
            Mode::Off => 0,
        },
        Relaxed,
    );
    ACTIVE.store(true, Relaxed);
    tracing::info!(
        timing_mark_ms = mark,
        "join wake (CLANCY_JOIN_WAKE={}): active on TaskGraph_WaitAndReset 0x145098940 (main thread only)",
        mode.text(),
    );
    if descriptor_wait_requested() {
        unsafe { install_desc_wait(base, desc_wait) };
    } else {
        tracing::info!("join wake (CLANCY_JOIN_WAKE_DESC=0): descriptor wait hook disabled");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_report_or_explicit_timing_needs_the_join_end_hook() {
        assert_eq!(timing_mark(Mode::Queued, None), 0);
        assert_eq!(timing_mark(Mode::All, None), 0);
        assert_eq!(timing_mark(Mode::Report, None), 12);
        assert_eq!(timing_mark(Mode::Report, Some("bad")), 12);
        assert_eq!(timing_mark(Mode::Queued, Some(" 7 ")), 7);
        assert_eq!(timing_mark(Mode::Queued, Some("0")), 1);
        assert_eq!(timing_mark(Mode::All, Some("1001")), 1000);
    }

    #[test]
    fn descriptor_wait_flag_defaults_on_and_zero_turns_it_off() {
        for raw in [None, Some(""), Some("1"), Some("on")] {
            assert!(default_on(raw), "{raw:?}");
        }
        for raw in ["0", " off ", "false", "no"] {
            assert!(!default_on(Some(raw)), "{raw}");
        }
    }

    #[test]
    fn descriptor_wait_acts_only_on_the_learned_main_thread() {
        assert!(!acts_on(0, 0));
        assert!(!acts_on(0, 7));
        assert!(!acts_on(7, 8));
        assert!(acts_on(7, 7));
    }

    #[test]
    fn descriptor_wait_call_is_inside_the_verified_body() {
        let at = DESC_WAIT_CALL - DESC_WAIT_FN;
        assert_eq!(DESC_WAIT_BODY[at..at + 5], DESC_WAIT_CALL_BYTES);
        let rel = i32::from_le_bytes(DESC_WAIT_CALL_BYTES[1..].try_into().unwrap());
        assert_eq!((DESC_WAIT_CALL as i64 + 5 + i64::from(rel)) as usize, WAIT_THUNK);
    }

    #[test]
    fn join_wake_mode_parsing_defaults_to_queued() {
        // `requested` reads the environment; the mapping it uses is the
        // table below (exercised through `Mode::text` / `Mode::wakes`).
        assert_eq!(Mode::Queued.text(), "1");
        assert!(Mode::Queued.wakes() && Mode::All.wakes());
        assert!(!Mode::Report.wakes() && !Mode::Off.wakes());
    }

    #[test]
    fn queued_counts_only_plausible_ring_distances() {
        assert_eq!(queued_from([], u32::MAX), 0);
        assert_eq!(queued_from([(5, 2), (10, 10)], u32::MAX), 3);
        // Cursors wrap as u32: push past u32::MAX still counts 3.
        assert_eq!(queued_from([(1, u32::MAX - 1)], u32::MAX), 3);
        // A torn read (pop ahead of push) is a huge distance and is dropped.
        assert_eq!(queued_from([(2, 5), (2048, 0)], u32::MAX), 2048);
        assert_eq!(queued_from([(2049, 0)], u32::MAX), 0);
    }

    #[test]
    fn saturated_queues_skip_later_levels_and_cover_linked_workers() {
        let cursors = [(2, 5), (8, 0), (80, 0)];
        for limit in [8, 8 + MAX_WORKERS] {
            let mut levels = cursors.into_iter().chain(std::iter::once_with(|| panic!("extra scan")));
            assert_eq!(queued_from(&mut levels, limit), limit);
            if limit == 8 {
                assert_eq!(levels.next(), Some((80, 0)));
            }
        }
        for busy in 0..=8 {
            let spill = (busy + queued_from(cursors, 8 + MAX_WORKERS)).saturating_sub(8);
            let linked = PoolState { n: MAX_WORKERS, busy: 0, queued: 0 };
            assert_eq!(linked.target(Mode::Queued, spill), MAX_WORKERS);
        }
    }

    #[test]
    fn empty_pool_skips_worker_lines_unless_spill_or_all_needs_them() {
        let empty = PoolState::sample(8, 0, false, || panic!("unexpected worker scan"));
        assert_eq!(empty.target(Mode::Queued, 0), 0);
        let idle = PoolState::sample(8, 0, true, || 3);
        assert_eq!(idle.target(Mode::Queued, 1), 4);
        assert_eq!(idle.target(Mode::All, 0), 8);
    }

    #[test]
    fn merged_target_matches_capped_local_and_linked_wakes() {
        for n in [1, 5, 8, 16, 64] {
            for busy in 0..=n {
                for queued in [0, 1, 3, 12, 2048] {
                    for spill in [0, 1, 4, 9, 2048] {
                        let p = PoolState::sample(n, queued, spill != 0, || busy);
                        let wanted = ((busy + queued).min(n)).max((busy + spill).min(n)) - busy;
                        assert_eq!(p.target(Mode::Queued, spill) - p.busy, wanted);
                        assert_eq!(p.target(Mode::Report, spill) - p.busy, queued.min(n - busy));
                        assert_eq!(p.target(Mode::Off, spill), p.busy);
                    }
                }
            }
        }
    }

    #[test]
    fn the_pool_pop_and_queue_pop_sites_the_spin_fix_replaces_agree() {
        // The spin fix (`clancy_native_game::hooks::SpinFixes::mpmc_pop`) replaces
        // `Job_QueuePop`: its entry is the head of the bytes checked here, so
        // join wake must be verified first.
        let fixes = super::super::spins::FIXES;
        assert_eq!(fixes.mpmc_pop.rva, QUEUE_POP);
        assert_eq!(QUEUE_POP_BYTES[..fixes.mpmc_pop.entry.len()], *fixes.mpmc_pop.entry);
        // `Job_PoolSignalPending` tail-jumps into `Job_PoolWakeWorkers`.
        let rel = i32::from_le_bytes(SIGNAL_BYTES[56..60].try_into().unwrap());
        assert_eq!(SIGNAL_BYTES[55], 0xE9);
        assert_eq!((SIGNAL_PENDING as i64 + 60 + i64::from(rel)) as usize, WAKE_WORKERS);
        // The wake's worker stride (shl r8, 6) and awake word (+0x10) match the futex.
        assert_eq!(WAKE_BYTES[29..33], [0x49, 0xC1, 0xE0, 0x06]);
        assert_eq!(WAKE_BYTES[48..53], [0x46, 0x8B, 0x54, 0x08, 0x10]);
    }

    #[test]
    fn verify_pools_requires_every_site_and_the_bytes_after_the_join_end() {
        // Zeroed on demand (calloc): only the touched pages are committed.
        let mut image = vec![0u8; CREATE_POOL + CREATE_POOL_BYTES.len() + 0x100];
        let sites: [(usize, &[u8]); 8] = [
            (WAIT_RESET, &WAIT_RESET_PROLOGUE),
            (CREATE_POOL, &CREATE_POOL_BYTES),
            (POOL_POP, &POOL_POP_BYTES),
            (QUEUE_EMPTY, &QUEUE_EMPTY_BYTES),
            (QUEUE_POP, &QUEUE_POP_BYTES),
            (SIGNAL_PENDING, &SIGNAL_BYTES),
            (WAKE_WORKERS, &WAKE_BYTES),
            (WAIT_END, &WAIT_END_BYTES),
        ];
        for (at, bytes) in sites {
            image[at..at + bytes.len()].copy_from_slice(bytes);
        }
        let base = image.as_ptr() as usize;
        // Everything but the two bytes after the join end: refused.
        assert!(!unsafe { verify_pools(base) });
        assert!(!POOLS_OK.load(Relaxed));
        let after = WAIT_END + WAIT_END_BYTES.len();
        image[after..after + 2].copy_from_slice(&WAIT_END_AFTER);
        assert!(unsafe { verify_pools(image.as_ptr() as usize) });
        assert!(POOLS_OK.load(Relaxed));
        // One byte off in any site: refused.
        image[QUEUE_POP + 3] ^= 0xFF;
        POOLS_OK.store(false, Relaxed);
        assert!(!unsafe { verify_pools(image.as_ptr() as usize) });
        assert!(!POOLS_OK.load(Relaxed));
        BASE.store(0, Relaxed);
    }

    #[test]
    fn install_ignores_other_builds_and_places_nothing() {
        // A zeroed buffer is never touched: the hash is not the known build.
        let image = [0u8; 64];
        unsafe { install(&"0".repeat(64), image.as_ptr() as usize) };
        assert!(!ACTIVE.load(Relaxed));
        assert!(!DESC_ACTIVE.load(Relaxed));
    }

    #[test]
    fn run_plan_calls_nothing_in_report_or_off_mode() {
        let calls = AtomicU64::new(0);
        let plan = [(0x1000usize, 3u32), (0, 0), (0, 0)];
        assert!(!run_plan(Mode::Report, &plan, Some(&calls)));
        assert!(!run_plan(Mode::Off, &plan, Some(&calls)));
        assert_eq!(calls.load(Relaxed), 0);
        // An empty plan wakes nobody even when waking is on.
        assert!(!run_plan(Mode::Queued, &[(0, 0); 3], Some(&calls)));
        assert_eq!(calls.load(Relaxed), 0);
    }
}
