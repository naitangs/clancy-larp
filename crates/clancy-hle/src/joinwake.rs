//! Job workers woken when the title's main thread waits for its work, build
//! 1.0.2.1 only (`CLANCY_JOIN_WAKE`: `0` or `off`, the default; `1` or `on`;
//! `all`).
//!
//! The title's job system has pools of worker threads (four pool objects of
//! 0x40 bytes at title+0x71BFD00: `+0x00` the workers, 0x40 each, `+0x10`
//! a worker's awake flag and `+0x18` its event; `+0x08` the queues, one per
//! priority level, 0x6008 each, a push and a pop cursor at their start;
//! `+0x10` the pool's index; `+0x14` its workers; `+0x18` its highest
//! level; `+0x28` the pool that takes what it has no worker for). Who queues
//! work wakes a worker for every sixteen jobs (title+0x4DA4200), so a batch
//! of fewer jobs wakes one, and the rest wait until that one or another that
//! Windows schedules later takes them.
//!
//! When the main thread enters a task graph's join (title+0x5098940) and
//! the graph is not done, or waits in the descriptor wait (title+0x5DF600),
//! the title's own wake (title+0x4DA4240) is asked for as many workers of
//! pools 0 and 1 as are busy plus queued jobs (`all`: every worker), and
//! what pool 0 has no worker for goes to the pool it hands over to, as the
//! title's queueing does. The wake sets an asleep worker's flag and its
//! event and does nothing to an awake one; it is the function the title
//! calls itself from any thread. Only the main thread acts, learned at its
//! world join (the call at title+0x67B774); a worker's joins are left alone.
//! Every site is compared before a hook is placed.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};

use clancy_loader::callhook::{self, Regs};

const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// A task graph's join (`fn(graph)`): `push rsi; sub rsp, 20h`. The graph's
/// count of unfinished nodes is at +0x48, its node count at +0xB0.
const JOIN: usize = 0x509_8940;
const JOIN_ENTRY: [u8; 5] = [0x56, 0x48, 0x83, 0xEC, 0x20];
/// The main thread's world join: `call` the join, whose return is the one
/// [`MAIN_JOIN_RETURN`] names.
const MAIN_JOIN_CALL: usize = 0x67_B774;
const MAIN_JOIN_CALL_BYTES: [u8; 5] = [0xE8, 0xC7, 0xD1, 0xA1, 0x04];
const MAIN_JOIN_RETURN: u64 = 0x67_B779;
/// The pool objects, made by title+0x582CAB0 (`lea rcx, [pools]; shl rax,
/// 6; add rcx, rax`).
const POOLS: usize = 0x71B_FD00;
const POOL_STRIDE: usize = 0x40;
const MAKE_POOL: usize = 0x582_CAB0;
const MAKE_POOL_BYTES: [u8; 21] =
    [0x89, 0xC8, 0x49, 0x89, 0xD0, 0x89, 0xCA, 0x48, 0x8D, 0x0D, 0x42, 0x32, 0x99, 0x01, 0x48, 0xC1, 0xE0, 0x06, 0x48, 0x01, 0xC1];
/// A pool's pop (the levels at +0x18, a queue 0x6008 long, the queues at +8).
const POOL_POP: usize = 0x4D9_D9F0;
const POOL_POP_BYTES: [u8; 33] = [
    0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x63, 0x79, 0x18, 0x48, 0x85, 0xFF, 0x78, 0x44, 0x48, 0x69, 0xDF, 0x08, 0x60, 0x00,
    0x00, 0x48, 0x89, 0xCE, 0x48, 0xFF, 0xC7, 0x48, 0x8B, 0x4E, 0x08,
];
/// A queue's empty test (push cursor = pop cursor).
const QUEUE_EMPTY: usize = 0x4D9_DA50;
const QUEUE_EMPTY_BYTES: [u8; 11] = [0x8B, 0x01, 0x8B, 0x49, 0x04, 0x39, 0xC8, 0x0F, 0x94, 0xC0, 0xC3];
/// What queueing calls: a worker for every sixteen jobs, the rest to the
/// pool at +0x28.
const SIGNAL: usize = 0x4DA_4200;
const SIGNAL_BYTES: [u8; 60] = [
    0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x89, 0xD6, 0x48, 0x89, 0xCF, 0x83, 0xC6, 0x0F, 0xC1, 0xEE, 0x04, 0x89, 0xF2, 0xE8, 0x28, 0x00,
    0x00, 0x00, 0x2B, 0x77, 0x14, 0x85, 0xF6, 0x7E, 0x09, 0x48, 0x8B, 0x4F, 0x28, 0x48, 0x85, 0xC9, 0x75, 0x07, 0x48, 0x83, 0xC4, 0x28,
    0x5F, 0x5E, 0xC3, 0x89, 0xF2, 0x48, 0x83, 0xC4, 0x28, 0x5F, 0x5E, 0xE9, 0x04, 0x00, 0x00, 0x00,
];
/// `fn(pool, ask)`: wakes asleep workers until `ask` less the awake ones are.
const WAKE: usize = 0x4DA_4240;
const WAKE_BYTES: [u8; 150] = [
    0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x8B, 0x71, 0x14, 0x48, 0x85, 0xF6, 0x74, 0x79, 0x48, 0x8B, 0x01, 0x39,
    0xF2, 0x49, 0x89, 0xF0, 0x0F, 0x4D, 0xD6, 0x49, 0xC1, 0xE0, 0x06, 0x45, 0x31, 0xC9, 0x66, 0x66, 0x66, 0x2E, 0x0F, 0x1F, 0x84, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x46, 0x8B, 0x54, 0x08, 0x10, 0x49, 0x83, 0xC1, 0x40, 0x44, 0x29, 0xD2, 0x4D, 0x39, 0xC8, 0x75, 0xEF, 0x85,
    0xD2, 0x7E, 0x46, 0xBF, 0x01, 0x00, 0x00, 0x00, 0xBB, 0x10, 0x00, 0x00, 0x00, 0x48, 0x8B, 0x01, 0x44, 0x8B, 0x04, 0x18, 0x45, 0x85,
    0xC0, 0x75, 0x20, 0xC7, 0x04, 0x18, 0x01, 0x00, 0x00, 0x00, 0xFF, 0xCA, 0x49, 0x89, 0xCE, 0x48, 0x8B, 0x44, 0x18, 0x08, 0x89, 0xD5,
    0x48, 0x89, 0xC1, 0xE8, 0x7A, 0x16, 0x26, 0xFB, 0x4C, 0x89, 0xF1, 0x89, 0xEA, 0x48, 0x39, 0xF7, 0x73, 0x0B, 0x48, 0xFF, 0xC7, 0x48,
    0x83, 0xC3, 0x40, 0x85, 0xD2, 0x7F, 0xC4, 0x48, 0x83, 0xC4, 0x20, 0x5B, 0x5D, 0x5F, 0x5E, 0x41, 0x5E, 0xC3,
];
/// The descriptor wait (`fn(table, slots, index)`), whose wait is a call of
/// the title's infinite-wait thunk.
const DESCRIPTOR_WAIT: usize = 0x5D_F600;
const DESCRIPTOR_WAIT_BYTES: [u8; 81] = [
    0x56, 0x48, 0x83, 0xEC, 0x20, 0x41, 0x0F, 0xB6, 0xC0, 0x48, 0x8D, 0x04, 0x80, 0x83, 0x7C, 0x81, 0x08, 0x00, 0x78, 0x37, 0x8A, 0x44,
    0x81, 0x10, 0x84, 0xC0, 0x78, 0x2F, 0x0F, 0xB6, 0xC0, 0x48, 0x89, 0xD6, 0xC1, 0xE0, 0x04, 0x8B, 0x0C, 0x02, 0x85, 0xC9, 0x74, 0x1F,
    0x48, 0x01, 0xC6, 0xB9, 0x00, 0x00, 0x00, 0x80, 0xF0, 0x0F, 0xC1, 0x0E, 0x85, 0xC9, 0x74, 0x09, 0x48, 0x8B, 0x4E, 0x08, 0xE8, 0x8B,
    0x8E, 0xB9, 0xFF, 0xC7, 0x06, 0x00, 0x00, 0x00, 0x00, 0x48, 0x83, 0xC4, 0x20, 0x5E, 0xC3,
];
const DESCRIPTOR_WAIT_CALL: usize = 0x5D_F640;
const DESCRIPTOR_WAIT_CALL_BYTES: [u8; 5] = [0xE8, 0x8B, 0x8E, 0xB9, 0xFF];
/// `mov edx, -1; jmp [WaitForSingleObject]`.
const WAIT_THUNK: usize = 0x17_84D0;
const WAIT_THUNK_BYTES: [u8; 12] = [0xBA, 0xFF, 0xFF, 0xFF, 0xFF, 0x48, 0xFF, 0x25, 0x44, 0xB6, 0x61, 0x06];

/// What `CLANCY_JOIN_WAKE` asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// As many as are busy plus queued jobs, and the overflow pool.
    Queued,
    /// Every worker of pools 0 and 1.
    All,
}

fn mode_of(word: Option<&str>) -> Option<Mode> {
    match word? {
        w if w == "1" || w.eq_ignore_ascii_case("on") => Some(Mode::Queued),
        w if w.eq_ignore_ascii_case("all") => Some(Mode::All),
        _ => None,
    }
}

static BASE: AtomicUsize = AtomicUsize::new(0);
/// 1 queued, 2 all; 0 until the hooks are placed.
static MODE: AtomicU32 = AtomicU32::new(0);
static MAIN: AtomicU32 = AtomicU32::new(0);
static DESCRIPTOR: AtomicBool = AtomicBool::new(false);

fn mode() -> Option<Mode> {
    match MODE.load(Relaxed) {
        1 => Some(Mode::Queued),
        2 => Some(Mode::All),
        _ => None,
    }
}

/// A pool's workers, how many are awake, and its queued jobs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Pool {
    workers: u32,
    awake: u32,
    queued: u32,
}

/// The jobs queued over the levels' (push, pop) cursors; a level whose
/// cursors are more than a queue apart (being changed) counts none.
fn queued(cursors: &[(u32, u32)]) -> u32 {
    cursors.iter().map(|&(push, pop)| push.wrapping_sub(pop)).filter(|&d| d <= 2048).sum()
}

fn pool_at(i: usize) -> usize {
    BASE.load(Relaxed) + POOLS + i * POOL_STRIDE
}

/// Pool `i` as it is now, if it is made and looks as it should.
fn pool(i: usize) -> Option<Pool> {
    if i > 3 || BASE.load(Relaxed) == 0 {
        return None;
    }
    let p = pool_at(i);
    // SAFETY: the pool objects lie in the image's data (compared at
    // install); their arrays are made at the title's start and kept. The
    // fields are read as the title's threads change them: a value read in a
    // change counts a job or a worker more or less.
    unsafe {
        let workers = (p as *const usize).read_volatile();
        let queues = ((p + 8) as *const usize).read_volatile();
        let index = ((p + 0x10) as *const u32).read_volatile();
        let n = ((p + 0x14) as *const u32).read_volatile();
        let levels = ((p + 0x18) as *const i32).read_volatile();
        if workers == 0 || queues == 0 || index as usize != i || !(1..=64).contains(&n) || !(0..16).contains(&levels) {
            return None;
        }
        let read = |at: usize| (*(at as *const std::sync::atomic::AtomicU32)).load(Relaxed);
        let awake = (0..n as usize).map(|k| read(workers + k * 0x40 + 0x10).min(1)).sum();
        let mut cursors = [(0u32, 0u32); 16];
        for (level, c) in cursors.iter_mut().enumerate().take(levels as usize + 1) {
            let q = queues + level * 0x6008;
            *c = (read(q), read(q + 4));
        }
        Some(Pool { workers: n, awake, queued: queued(&cursors[..levels as usize + 1]) })
    }
}

/// The wakes to ask (pool index, workers to ask for; 0 none): pools 0 and
/// 1, and pool 0's overflow pool (`spill`, its index and state) with what
/// pool 0 has no worker for.
fn plan(mode: Mode, pools: [Option<Pool>; 2], spill: Option<(usize, Pool)>) -> [(usize, u32); 3] {
    let mut plan = [(0usize, 0u32); 3];
    for (i, p) in pools.iter().enumerate() {
        if let Some(p) = p {
            let ask = match mode {
                Mode::All => p.workers,
                Mode::Queued => (p.awake + p.queued).min(p.workers),
            };
            if ask > p.awake {
                plan[i] = (i, ask);
            }
        }
    }
    if mode == Mode::Queued
        && let Some(p) = pools[0]
        && let Some((k, q)) = spill
        && k != 0
    {
        let excess = (p.awake + p.queued).saturating_sub(p.workers);
        let ask = (q.awake + excess).min(q.workers);
        if excess > 0 && ask > q.awake {
            if k == 1 && plan[1].1 != 0 {
                plan[1].1 = plan[1].1.max(ask);
            } else {
                plan[2] = (k, ask);
            }
        }
    }
    plan
}

/// The main thread is waiting: the plan's wakes.
fn wake_for_wait() {
    let Some(mode) = mode() else { return };
    let pools = [pool(0), pool(1)];
    let spill = pools[0].and_then(|_| {
        // SAFETY: pool 0 was found as it should be.
        let link = unsafe { ((pool_at(0) + 0x28) as *const usize).read_volatile() };
        let k = (0..4).find(|&k| link != 0 && pool_at(k) == link)?;
        Some((k, pool(k)?))
    });
    for (i, ask) in plan(mode, pools, spill) {
        if ask != 0 {
            // SAFETY: the title's wake, compared at install, with a pool
            // found as it should be.
            let wake: unsafe extern "C" fn(usize, u32) = unsafe { std::mem::transmute(BASE.load(Relaxed) + WAKE) };
            unsafe { wake(pool_at(i), ask) };
        }
    }
}

fn this_thread() -> u32 {
    // SAFETY: no preconditions.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// At the join's entry: the main thread (learned at its world join) wakes
/// workers if the graph is not done.
unsafe extern "C" fn join_entered(regs: *mut Regs) {
    // SAFETY: the hook's saved registers.
    let (graph, ret) = unsafe { ((*regs).rcx, (*regs).ret) };
    if graph == 0 {
        return;
    }
    let me = this_thread();
    let main = MAIN.load(Relaxed);
    if main == 0 {
        if ret.wrapping_sub(BASE.load(Relaxed) as u64) != MAIN_JOIN_RETURN || MAIN.compare_exchange(0, me, Relaxed, Relaxed).is_err() {
            return;
        }
        tracing::info!("join wake: the title's main thread is {me}");
    } else if main != me {
        return;
    }
    // SAFETY: the title's task graph: its unfinished count and its nodes.
    let (unfinished, nodes) = unsafe { (((graph + 0x48) as *const u32).read_volatile(), ((graph + 0xB0) as *const u32).read_volatile()) };
    if unfinished != 0 && nodes != 0 {
        wake_for_wait();
    }
}

/// In place of the descriptor wait's call of the wait thunk: the main
/// thread wakes workers, then waits as the title does.
unsafe extern "system" fn descriptor_wait(handle: usize) -> u32 {
    let main = MAIN.load(Relaxed);
    if main != 0 && main == this_thread() {
        wake_for_wait();
    }
    // SAFETY: the title's thunk, compared at install, with its argument.
    let wait: unsafe extern "system" fn(usize) -> u32 = unsafe { std::mem::transmute(BASE.load(Relaxed) + WAIT_THUNK) };
    unsafe { wait(handle) }
}

/// Places the join wake if `CLANCY_JOIN_WAKE` asks for it and the image at
/// `base` is build 1.0.2.1 with every site as expected.
///
/// # Safety
/// `base` is the mapped title image and no title code runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    let Some(mode) = mode_of(clancy_core::switch::word("CLANCY_JOIN_WAKE", &["0", "off", "1", "on", "all"])) else {
        return;
    };
    if !blake3_hex.eq_ignore_ascii_case(BUILD) {
        tracing::warn!("join wake: not this build; CLANCY_JOIN_WAKE does nothing");
        return;
    }
    let sites: [(&str, usize, &[u8]); 10] = [
        ("the task graph's join", JOIN, &JOIN_ENTRY),
        ("the world join's call", MAIN_JOIN_CALL, &MAIN_JOIN_CALL_BYTES),
        ("the pools' maker", MAKE_POOL, &MAKE_POOL_BYTES),
        ("a pool's pop", POOL_POP, &POOL_POP_BYTES),
        ("a queue's empty test", QUEUE_EMPTY, &QUEUE_EMPTY_BYTES),
        ("the queueing's wake", SIGNAL, &SIGNAL_BYTES),
        ("the wake", WAKE, &WAKE_BYTES),
        ("the descriptor wait", DESCRIPTOR_WAIT, &DESCRIPTOR_WAIT_BYTES),
        ("the descriptor wait's call", DESCRIPTOR_WAIT_CALL, &DESCRIPTOR_WAIT_CALL_BYTES),
        ("the wait thunk", WAIT_THUNK, &WAIT_THUNK_BYTES),
    ];
    for (what, at, bytes) in sites {
        // SAFETY: the mapped image, read only.
        if unsafe { std::slice::from_raw_parts((base + at) as *const u8, bytes.len()) } != bytes {
            tracing::warn!("join wake: {what} at title+{at:#x} is not the code expected; nothing placed");
            return;
        }
    }
    BASE.store(base, Relaxed);
    // SAFETY: the entry compared above (whole instructions without a
    // relative operand); no title code runs yet.
    if let Err(e) = unsafe { callhook::hook_entry(base + JOIN, &JOIN_ENTRY, join_entered) } {
        tracing::warn!("join wake: the task graph's join at title+{JOIN:#x} not hooked: {e}");
        return;
    }
    // SAFETY: a direct call of this image, compared above; the hook has the
    // thunk's signature; no title code runs yet.
    match unsafe { clancy_loader::call_site(base + DESCRIPTOR_WAIT_CALL, &DESCRIPTOR_WAIT_CALL_BYTES, descriptor_wait as *const () as usize) } {
        Ok(()) => DESCRIPTOR.store(true, Relaxed),
        Err(e) => tracing::warn!("join wake: the descriptor wait at title+{DESCRIPTOR_WAIT_CALL:#x} not hooked: {e}; the joins alone"),
    }
    MODE.store(if mode == Mode::All { 2 } else { 1 }, Relaxed);
    tracing::info!(
        "join wake: the main thread's task graph joins{} wake the job workers for the queued work ({mode:?}, CLANCY_JOIN_WAKE)",
        if DESCRIPTOR.load(Relaxed) { " and descriptor waits" } else { "" }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(workers: u32, awake: u32, queued: u32) -> Pool {
        Pool { workers, awake, queued }
    }

    #[test]
    fn as_many_as_the_queued_work_and_never_fewer_than_awake() {
        // 2 awake, 3 queued of 8: ask for 5.
        assert_eq!(plan(Mode::Queued, [Some(p(8, 2, 3)), None], None), [(0, 5), (0, 0), (0, 0)]);
        // Nothing queued: none.
        assert_eq!(plan(Mode::Queued, [Some(p(8, 2, 0)), Some(p(4, 4, 9))], None), [(0, 0); 3]);
        // More queued than workers: all of them; `all` asks for all anyway.
        assert_eq!(plan(Mode::Queued, [None, Some(p(4, 1, 40))], None), [(0, 0), (1, 4), (0, 0)]);
        assert_eq!(plan(Mode::All, [Some(p(8, 2, 0)), Some(p(4, 4, 0))], None), [(0, 8), (0, 0), (0, 0)]);
    }

    #[test]
    fn what_pool_0_has_no_worker_for_goes_to_its_overflow_pool() {
        // Pool 0: 8 workers, 6 awake, 5 queued: 3 over, to pool 2 (1 awake of 4).
        assert_eq!(plan(Mode::Queued, [Some(p(8, 6, 5)), None], Some((2, p(4, 1, 0)))), [(0, 8), (0, 0), (2, 4)]);
        // To pool 1, already asked for: the larger ask.
        assert_eq!(plan(Mode::Queued, [Some(p(8, 6, 5)), Some(p(4, 0, 1))], Some((1, p(4, 0, 1)))), [(0, 8), (1, 3), (0, 0)]);
        // Pool 0 itself, or nothing over: no overflow wake. `all` never spills.
        assert_eq!(plan(Mode::Queued, [Some(p(8, 6, 5)), None], Some((0, p(8, 6, 5))))[2], (0, 0));
        assert_eq!(plan(Mode::Queued, [Some(p(8, 2, 5)), None], Some((2, p(4, 0, 0))))[2], (0, 0));
        assert_eq!(plan(Mode::All, [Some(p(8, 6, 5)), None], Some((2, p(4, 1, 0))))[2], (0, 0));
    }

    #[test]
    fn cursors_being_changed_count_no_jobs() {
        assert_eq!(queued(&[(10, 7), (3, 3)]), 3);
        assert_eq!(queued(&[(5, u32::MAX - 1)]), 7);
        assert_eq!(queued(&[(7, 10)]), 0);
    }

    #[test]
    fn the_switch_s_words() {
        assert_eq!(mode_of(None), None);
        assert_eq!(mode_of(Some("0")), None);
        assert_eq!(mode_of(Some("off")), None);
        assert_eq!(mode_of(Some("1")), Some(Mode::Queued));
        assert_eq!(mode_of(Some("On")), Some(Mode::Queued));
        assert_eq!(mode_of(Some("all")), Some(Mode::All));
    }

    #[test]
    fn the_calls_reach_what_they_name() {
        let target = |site: usize, bytes: &[u8]| (site as i64 + 5 + i64::from(i32::from_le_bytes(bytes[1..5].try_into().unwrap()))) as usize;
        assert_eq!(target(MAIN_JOIN_CALL, &MAIN_JOIN_CALL_BYTES), JOIN);
        assert_eq!(MAIN_JOIN_CALL as u64 + 5, MAIN_JOIN_RETURN);
        assert_eq!(target(DESCRIPTOR_WAIT_CALL, &DESCRIPTOR_WAIT_CALL_BYTES), WAIT_THUNK);
        let at = DESCRIPTOR_WAIT_CALL - DESCRIPTOR_WAIT;
        assert_eq!(DESCRIPTOR_WAIT_BYTES[at..at + 5], DESCRIPTOR_WAIT_CALL_BYTES);
        // The queueing's wake calls the wake, and the pools' maker's `lea`
        // names the pools.
        assert_eq!(target(SIGNAL + 0x13, &SIGNAL_BYTES[0x13..0x18]), WAKE);
        let disp = i32::from_le_bytes(MAKE_POOL_BYTES[10..14].try_into().unwrap());
        assert_eq!((MAKE_POOL as i64 + 14 + i64::from(disp)) as usize, POOLS);
    }
}
