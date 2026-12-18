//! The order in which the title's recording threads take its parallel render
//! phases (`CLANCY_SUBRENDER_ORDER`, on by default), and a higher priority
//! for its two longest phases while they run (`CLANCY_SUBRENDER_BOOST`, off
//! by default). The queue is described in `clancy_game::hooks::PhaseOrder`.
//!
//! The title queues a batch's phases in the order of its list, and the
//! threads take them from the front. A long phase late in the list starts
//! late and the batch ends when it ends. With the order on:
//!
//! 1. The threads' start events, which the title sets at a batch's first
//!    task, are set when the batch's end is queued instead (at its lock, the
//!    events after its first unlock), so the whole batch is in the ring
//!    before a thread takes from it.
//! 2. At that lock the ring's ready phases that take 1.2 ms or more (by a
//!    running average of what each took, or what it was seen to take before
//!    it was timed) go to its front, the longest first, the others keeping
//!    their order behind them. A phase is ready when it has no semaphore or
//!    the phase it waits for is done.
//! 3. At a thread's pop, a ready phase of 3 ms or more that is longer than
//!    the front one (or any ready one, when the front one is not ready) is
//!    moved to the front, the ones it passes keeping their order.
//!
//! Two threads always take from the front in the title's order: a phase
//! moved ahead counts against the threads until it has run, and no more are
//! moved while the threads less two are running them (at most six). A ring
//! where every thread ran a phase moved ahead stopped every thread in the
//! title's ring of descriptors, which waits for the lists queued before.
//! Nothing is moved across a null (a batch's end), and the lists are
//! submitted in the title's order whatever order they were recorded in.
//!
//! The boost runs the lighting phase and the ray-tracing structures' phase
//! at `THREAD_PRIORITY_HIGHEST` or `THREAD_PRIORITY_TIME_CRITICAL` and gives
//! the thread its priority back after.

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};

use clancy_game::hooks::PhaseOrder;

/// The ring's length.
const RING: usize = 128;
/// The threads that always take from the front.
const FIFO_THREADS: u32 = 2;
/// The most phases moved ahead at a batch's start.
const HOIST_CAP: usize = 6;
/// What a phase takes, at least, to be moved ahead at a batch's start (us).
const HEAVY_US: u32 = 1_200;
/// ... and at a thread's pop.
const POP_HEAVY_US: u32 = 3_000;
/// A ring with more tasks than this is left as it is.
const MOST: usize = 120;
/// Slots of the running averages.
const SLOTS: usize = 499;

static TABLE: OnceLock<(&'static PhaseOrder, usize)> = OnceLock::new();
/// The order's hooks are all placed.
static ORDER: AtomicBool = AtomicBool::new(false);
/// The boost's priority, 0 for none.
static BOOST: AtomicI32 = AtomicI32::new(0);
/// The batch's first wake comes after the unlock (both unlocks hooked).
static WAKE_AT_UNLOCK: AtomicBool = AtomicBool::new(false);
static THREADS: AtomicU32 = AtomicU32::new(5);
/// The threads' start events of the batch, set at its end.
static PENDING: [AtomicUsize; 16] = [const { AtomicUsize::new(0) }; 16];
static PENDING_LEN: AtomicUsize = AtomicUsize::new(0);
/// What each phase took (us), by [`slot`].
static TOOK_US: [AtomicU32; 512] = [const { AtomicU32::new(0) }; 512];
static WAVE_POPS: AtomicU32 = AtomicU32::new(0);
static WAVE_THREADS: AtomicU32 = AtomicU32::new(5);
/// Phases moved ahead that have not run yet.
static ACTIVE: AtomicU32 = AtomicU32::new(0);
/// Of a batch's first pops, how many take one of its moved phases' counts.
static INITIAL: AtomicU32 = AtomicU32::new(0);
static MOVED: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// This thread's phase counts against [`ACTIVE`].
    static HOISTED: Cell<bool> = const { Cell::new(false) };
}

/// The order's switch (`CLANCY_SUBRENDER_ORDER`): on unless `0`, `off`, `false` or `no`.
fn order_asked() -> bool {
    order_word(clancy_core::switch::word("CLANCY_SUBRENDER_ORDER", ORDER_WORDS))
}

const ORDER_WORDS: &[&str] = &["0", "off", "false", "no", "1", "on", "true", "yes"];

/// On by default (measured: 13 to 16% more frames a second on six processor cores at 720p, the
/// same at 1440p where the card is the limit); only an off word turns it off.
fn order_word(word: Option<&str>) -> bool {
    !matches!(word, Some(w) if ["0", "off", "false", "no"].iter().any(|o| o.eq_ignore_ascii_case(w)))
}

#[test]
fn the_order_is_on_unless_turned_off() {
    assert!(order_word(None));
    assert!(order_word(Some("1")));
    assert!(order_word(Some("on")));
    assert!(!order_word(Some("0")));
    assert!(!order_word(Some("OFF")));
    assert!(!order_word(Some("no")));
}

/// The boost's priority (`CLANCY_SUBRENDER_BOOST`), if asked: `highest` or
/// `time_critical`; `0` or `off` (the default) is none.
fn boost_asked() -> Option<i32> {
    use windows_sys::Win32::System::Threading::{THREAD_PRIORITY_HIGHEST, THREAD_PRIORITY_TIME_CRITICAL};
    boost_word(clancy_core::switch::word("CLANCY_SUBRENDER_BOOST", BOOST_WORDS)).map(|w| {
        if w == Boost::Highest { THREAD_PRIORITY_HIGHEST } else { THREAD_PRIORITY_TIME_CRITICAL }
    })
}

const BOOST_WORDS: &[&str] = &["0", "off", "highest", "time_critical"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Boost {
    Highest,
    TimeCritical,
}

fn boost_word(word: Option<&str>) -> Option<Boost> {
    match word? {
        w if w.eq_ignore_ascii_case("highest") => Some(Boost::Highest),
        w if w.eq_ignore_ascii_case("time_critical") => Some(Boost::TimeCritical),
        _ => None,
    }
}

/// Places the hooks the switches ask for in the image at `base`, if it is a
/// build we have the queue for. Call after `crate::subrender`'s
/// `recording_threads` and before the title runs.
pub fn install(blake3_hex: &str, base: usize) {
    let order = order_asked();
    let boost = boost_asked();
    if !order && boost.is_none() {
        return;
    }
    let hooks = clancy_game::hooks::hooks(blake3_hex);
    let run_phases_rva = hooks.and_then(|h| h.subrender).map(|s| s.run_phases);
    let Some(q) = hooks.and_then(|h| h.phase_order.as_ref()) else {
        tracing::info!("hook: none for this build (render phase order): CLANCY_SUBRENDER_ORDER and CLANCY_SUBRENDER_BOOST do nothing");
        return;
    };
    let threads = crate::subrender::recording_thread_count();
    THREADS.store(threads as u32, Ordering::Relaxed);
    if TABLE.set((q, base)).is_err() {
        return;
    }
    // SAFETY (every call below): the table is for this exact image (its
    // hash), mapped at `base`; each call site's five bytes are compared
    // first; no title code runs yet.
    let site = |c: &clancy_game::hooks::CallSite, hook: usize| unsafe { clancy_loader::call_site(base + c.rva, &c.bytes, hook) };
    // Every site is compared before one is placed: the start events are
    // held back only where the batch's end gives them.
    // SAFETY: five bytes of this exact image's code, read only.
    let same = |c: &clancy_game::hooks::CallSite| unsafe { std::slice::from_raw_parts((base + c.rva) as *const u8, 5) } == c.bytes;
    let sites = [&q.flush_lock, &q.flush_unlocks[0], &q.flush_unlocks[1], &q.start_wake, &q.pop_lock, &q.exec_call];
    if let Some(c) = sites.iter().find(|c| !same(c)) {
        tracing::warn!("hook: the render phase queue's call at title+{:#x} is not the code the table names: CLANCY_SUBRENDER_ORDER and CLANCY_SUBRENDER_BOOST do nothing", c.rva);
        return;
    }
    // The task runner first: the boost needs it, and the order counts its
    // moved phases in it.
    if let Err(e) = site(&q.exec_call, exec as *const () as usize) {
        tracing::warn!("hook: the recording threads' task call at title+{:#x} not placed: {e}", q.exec_call.rva);
        return;
    }
    if let Some(priority) = boost {
        BOOST.store(priority, Ordering::Relaxed);
        tracing::info!("render phases: the lighting and ray-tracing structures' phases run at thread priority {priority} (CLANCY_SUBRENDER_BOOST)");
    }
    if order {
        match place_order(q, base, run_phases_rva, site) {
            Ok(()) => {
                ORDER.store(true, Ordering::Release);
                tracing::info!(
                    "render phases: the longest ready phases first, two of {threads} recording threads in the title's order (CLANCY_SUBRENDER_ORDER)"
                );
            }
            Err(e) => tracing::warn!("render phases: the order not placed: {e}; the title's order"),
        }
    }
}

/// The order's hooks: the batch's end first, so a start event held back
/// is always set; the pop last.
fn place_order(
    q: &PhaseOrder,
    base: usize,
    run_phases_rva: Option<usize>,
    site: impl Fn(&clancy_game::hooks::CallSite, usize) -> Result<(), clancy_loader::DetourError>,
) -> Result<(), String> {
    if !crate::subrender::run_phases_detoured() {
        // The phases' end sets any start event still held back.
        let rva = run_phases_rva.ok_or("frame_run_render_phases is not known for this build")?;
        // SAFETY: the image at `base`, read only.
        let end = unsafe { clancy_loader::function_ends(base, &[rva as u32]) }
            .first()
            .copied()
            .flatten()
            .ok_or("frame_run_render_phases is no function of the image")?;
        // SAFETY: this exact image's function, decoded by `detour_found`; no
        // title code runs yet.
        unsafe { clancy_loader::detour_found(base + rva, base + end as usize, run_phases as *const () as usize, &RUN_PHASES) }
            .map_err(|e| format!("frame_run_render_phases not detoured: {e}"))?;
    }
    site(&q.flush_lock, flush_lock as *const () as usize).map_err(|e| format!("the batch end's lock: {e}"))?;
    let unlocks = q.flush_unlocks.iter().map(|c| site(c, flush_unlock as *const () as usize)).filter(Result::is_ok).count();
    WAKE_AT_UNLOCK.store(unlocks == q.flush_unlocks.len(), Ordering::Release);
    site(&q.start_wake, start_wake as *const () as usize).map_err(|e| format!("the batch's start events: {e}"))?;
    site(&q.pop_lock, pop_lock as *const () as usize).map_err(|e| format!("the threads' pop: {e}"))?;
    Ok(())
}

/// `frame_run_render_phases` as it was, when only this module detours it.
static RUN_PHASES: AtomicUsize = AtomicUsize::new(0);

extern "system" fn run_phases(list: usize, b: usize, c: usize, d: usize) -> u64 {
    // SAFETY: the address the detour stored, of the function's moved start.
    let original: extern "system" fn(usize, usize, usize, usize) -> u64 = unsafe { std::mem::transmute(RUN_PHASES.load(Ordering::Acquire)) };
    let result = original(list, b, c, d);
    phases_run();
    result
}

/// The render thread's phases have run: any start event still held back is
/// set (a batch always ends in its lock, which sets them; this is in case).
pub(crate) fn phases_run() {
    wake_pending();
}

/// Sets the start events held back.
fn wake_pending() {
    let n = PENDING_LEN.swap(0, Ordering::AcqRel);
    if n == 0 {
        return;
    }
    let Some(&(q, base)) = TABLE.get() else { return };
    // SAFETY: the title's `SetEvent` thunk.
    let set_event: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(base + q.set_event) };
    for slot in &PENDING[..n.min(PENDING.len())] {
        let event = slot.swap(0, Ordering::AcqRel);
        if event != 0 {
            set_event(event);
        }
    }
}

/// In place of the title's `SetEvent` of a thread's start event at a
/// batch's first task (on the render thread): held back until the batch's
/// end, sixteen at most.
extern "system" fn start_wake(event: usize) -> usize {
    let &(q, base) = TABLE.get().expect("the table is set before the hook");
    let at = PENDING_LEN.load(Ordering::Relaxed);
    if at < PENDING.len() {
        PENDING[at].store(event, Ordering::Release);
        PENDING_LEN.store(at + 1, Ordering::Release);
        return 1;
    }
    // SAFETY: the title's `SetEvent` thunk.
    let set_event: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(base + q.set_event) };
    set_event(event)
}

/// The ring, its read index and its count, read under its lock.
///
/// # Safety
/// The ring's lock is held; `base` is the image's.
unsafe fn ring(q: &PhaseOrder, base: usize) -> (&'static mut [usize; RING], usize, usize, usize) {
    // SAFETY: the title's statics, by contract under their lock.
    unsafe {
        let read = ((base + q.read_at) as *const u32).read_volatile() as usize;
        let write = ((base + q.write_at) as *const u32).read_volatile() as usize;
        let count = ((base + q.count_at) as *const u32).read_volatile() as usize;
        (&mut *((base + q.ring) as *mut [usize; RING]), read, write, count)
    }
}

/// In place of the lock at a batch's end (render thread): the batch's ring
/// is ordered (step 2 of the module's docs) before the threads have their
/// start events.
extern "system" fn flush_lock(lock: usize) -> usize {
    let &(q, base) = TABLE.get().expect("the table is set before the hook");
    // SAFETY: the title's lock function, with its lock.
    let lock_fn: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(base + q.lock) };
    let result = lock_fn(lock);
    let pending = PENDING_LEN.load(Ordering::Acquire);
    if pending == 0 || !ORDER.load(Ordering::Acquire) {
        if pending != 0 && !WAKE_AT_UNLOCK.load(Ordering::Acquire) {
            wake_pending();
        }
        return result;
    }
    let previous_pops = WAVE_POPS.swap(0, Ordering::AcqRel);
    let workers = wave_threads(pending, THREADS.load(Ordering::Relaxed));
    let (room, carried) = begin_wave(&ACTIVE, &INITIAL, &WAVE_THREADS, previous_pops, workers);
    if room > 0 {
        // SAFETY: the ring's lock is held, and no thread has its start
        // event: none takes from the ring.
        let (ring, read, write, count) = unsafe { ring(q, base) };
        if count > 1 && count <= MOST && (read + count) % RING == write % RING {
            // SAFETY: tasks in the ring under its lock, not yet run (a task
            // and its phase live until run).
            let moved = order_wave(ring, read, count, carried, HOIST_CAP.min(room), |task| unsafe { weigh(q, base, task) }.1);
            grant(&ACTIVE, &INITIAL, moved as u32);
            MOVED.fetch_add(moved, Ordering::Relaxed);
        }
    }
    if !WAKE_AT_UNLOCK.load(Ordering::Acquire) {
        wake_pending();
    }
    result
}

/// In place of the unlocks at a batch's end: the start events held back
/// are set once the lock is given back.
extern "system" fn flush_unlock(lock: usize) -> usize {
    let &(q, base) = TABLE.get().expect("the table is set before the hook");
    // SAFETY: the title's unlock function, with its lock.
    let unlock_fn: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(base + q.unlock) };
    let result = unlock_fn(lock);
    wake_pending();
    result
}

/// In place of the lock of a recording thread's pop: a longer ready phase
/// goes to the front (step 3 of the module's docs).
extern "system" fn pop_lock(lock: usize) -> usize {
    let &(q, base) = TABLE.get().expect("the table is set before the hook");
    // SAFETY: the title's lock function, with its lock.
    let lock_fn: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(base + q.lock) };
    let result = lock_fn(lock);
    // SAFETY: the ring's lock is held.
    let (ring, read, _, count) = unsafe { ring(q, base) };
    if count == 0 || ring[(read + 1) % RING] == 0 {
        return result;
    }
    let pop = WAVE_POPS.fetch_add(1, Ordering::Relaxed);
    match pop_credit(pop, INITIAL.load(Ordering::Relaxed), WAVE_THREADS.load(Ordering::Relaxed), ACTIVE.load(Ordering::Acquire), count) {
        Credit::Initial => HOISTED.with(|h| h.set(true)),
        Credit::Fifo => {}
        Credit::MayMove => {
            // SAFETY: tasks in the ring under its lock, not yet run.
            if pick(ring, read, count, |task| unsafe { weigh(q, base, task) }).is_some() {
                ACTIVE.fetch_add(1, Ordering::AcqRel);
                HOISTED.with(|h| h.set(true));
                MOVED.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    result
}

/// A queued task's phase: whether it is ready, and what it takes (us).
///
/// # Safety
/// `task` is a task in the ring, under its lock, not yet run.
unsafe fn weigh(q: &PhaseOrder, base: usize, task: usize) -> (bool, u32) {
    // SAFETY: by contract: the task, its phase and the phase's semaphore
    // live until the task has run.
    unsafe {
        let phase = (task as *const usize).read();
        if phase == 0 {
            return (false, 0);
        }
        let semaphore = (phase as *const usize).read();
        if semaphore != 0 && (*(semaphore as *const AtomicI32)).load(Ordering::Acquire) >= 0 {
            return (false, 0);
        }
        let function = ((phase + 0x08) as *const usize).read().wrapping_sub(base);
        let id = ((phase + 0x1C) as *const u32).read();
        let took = TOOK_US[slot(id, function)].load(Ordering::Relaxed);
        (true, if took > 0 { took } else { seed(q.seeds, id, function) })
    }
}

/// What a phase was seen to take before it is timed (us).
fn seed(seeds: &[(usize, u32, u16)], id: u32, function: usize) -> u32 {
    seeds
        .iter()
        .find(|&&(f, i, _)| f == function && (i == id || i == u32::MAX))
        .map_or(0, |&(_, _, tenths)| u32::from(tenths) * 100)
}

/// The running average's slot of a phase, by its id and function.
fn slot(id: u32, function: usize) -> usize {
    (((id as usize).wrapping_mul(0x9E37_79B9) ^ (function >> 4).wrapping_mul(0x85EB_CA6B)) >> 4) % SLOTS
}

/// The running average after a phase took `us` (seven eighths of the last).
fn average(old: u32, us: u32) -> u32 {
    let us = us.min(50_000);
    if old == 0 { us } else { ((u64::from(old) * 7 + u64::from(us)) >> 3) as u32 }
}

fn now_us() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
}

/// In place of a recording thread's call of the task runner: the phase is
/// timed, boosted if asked, and a moved phase's count given back.
extern "system" fn exec(task: usize, context: usize, async_context: usize) -> u64 {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadPriority, SetThreadPriority};
    let &(q, base) = TABLE.get().expect("the table is set before the hook");
    let order = ORDER.load(Ordering::Relaxed);
    let boost = BOOST.load(Ordering::Relaxed);
    let mut timed = None;
    let mut raised = None;
    // SAFETY: the task the thread popped; its phase lives until it has run
    // (read before the runner, which frees it).
    let phase = if task == 0 { 0 } else { unsafe { (task as *const usize).read() } };
    if phase != 0 {
        // SAFETY: as above.
        let (function, id) = unsafe { (((phase + 0x08) as *const usize).read().wrapping_sub(base), ((phase + 0x1C) as *const u32).read()) };
        if order {
            timed = Some((slot(id, function), now_us()));
        }
        if boost != 0 && (function == q.lighting || (id, function) == q.ray_tracing) {
            // SAFETY: the calling thread's pseudo handle.
            unsafe {
                let me = GetCurrentThread();
                let now = GetThreadPriority(me);
                // `THREAD_PRIORITY_ERROR_RETURN` is `MAXLONG`.
                if now != i32::MAX && now < boost && SetThreadPriority(me, boost) != 0 {
                    raised = Some(now);
                }
            }
        }
    }
    // SAFETY: the title's task runner, with the title's arguments.
    let run: extern "system" fn(usize, usize, usize) -> u64 = unsafe { std::mem::transmute(base + q.exec) };
    let result = run(task, context, async_context);
    if let Some((slot, start)) = timed {
        let took = now_us().saturating_sub(start).min(u64::from(u32::MAX)) as u32;
        let cell = &TOOK_US[slot];
        cell.store(average(cell.load(Ordering::Relaxed), took), Ordering::Relaxed);
    }
    if let Some(old) = raised {
        // SAFETY: the calling thread's pseudo handle; its priority as it was.
        unsafe { SetThreadPriority(GetCurrentThread(), old) };
    }
    if HOISTED.with(|h| h.replace(false)) {
        release(&ACTIVE);
    }
    result
}

/// The threads a batch wakes.
fn wave_threads(pending: usize, threads: u32) -> u32 {
    pending.min(threads as usize).min(8) as u32
}

/// The phases that may still be moved ahead while `active` are.
fn room(threads: u32, active: u32) -> usize {
    threads.saturating_sub(FIFO_THREADS).saturating_sub(active) as usize
}

/// A batch's start: its threads, and the room for phases moved ahead and
/// the first pops whose counts the last batch left (none when every pop
/// came).
fn begin_wave(active: &AtomicU32, initial: &AtomicU32, wave: &AtomicU32, previous_pops: u32, threads: u32) -> (usize, usize) {
    wave.store(threads, Ordering::Relaxed);
    let carried = initial.load(Ordering::Relaxed).saturating_sub(previous_pops);
    initial.store(carried, Ordering::Relaxed);
    (room(threads, active.load(Ordering::Acquire)), carried as usize)
}

fn grant(active: &AtomicU32, initial: &AtomicU32, moved: u32) {
    if moved > 0 {
        initial.fetch_add(moved, Ordering::Relaxed);
        active.fetch_add(moved, Ordering::AcqRel);
    }
}

fn release(active: &AtomicU32) {
    let _ = active.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| Some(v.saturating_sub(1)));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Credit {
    /// One of the batch's first pops: it counts as a phase moved ahead.
    Initial,
    /// The front, as the title takes it.
    Fifo,
    /// The front, or a longer ready phase moved there.
    MayMove,
}

fn pop_credit(pop: u32, initial: u32, threads: u32, active: u32, count: usize) -> Credit {
    if pop < initial {
        Credit::Initial
    } else if count <= 1 || count > MOST || pop < threads || room(threads, active) == 0 {
        Credit::Fifo
    } else {
        Credit::MayMove
    }
}

/// Step 2: the ring's tasks from `read + 1` up to its first null, but the
/// first `carried`, ordered: of those that weigh [`HEAVY_US`] or more, the
/// `limit` heaviest first (heaviest first, the earlier first of equals),
/// then all the others in their order. How many were moved ahead.
fn order_wave(ring: &mut [usize; RING], read: usize, count: usize, carried: usize, limit: usize, weigh: impl Fn(usize) -> u32) -> usize {
    let at = |j: usize| (read + 1 + j) % RING;
    let bounded = (0..count).take_while(|&j| ring[at(j)] != 0).count();
    let pinned = carried.min(bounded);
    let tasks: Vec<(usize, u32)> = (pinned..bounded).map(|j| (ring[at(j)], weigh(ring[at(j)]))).collect();
    let mut heavy: Vec<usize> = (0..tasks.len()).filter(|&i| tasks[i].1 >= HEAVY_US).collect();
    heavy.sort_by(|&a, &b| tasks[b].1.cmp(&tasks[a].1).then(a.cmp(&b)));
    heavy.truncate(limit);
    let mut chosen = vec![false; tasks.len()];
    let mut out: Vec<usize> = Vec::with_capacity(tasks.len());
    for &i in &heavy {
        chosen[i] = true;
        out.push(tasks[i].0);
    }
    out.extend((0..tasks.len()).filter(|&i| !chosen[i]).map(|i| tasks[i].0));
    debug_assert!(same_tasks(&tasks.iter().map(|t| t.0).collect::<Vec<_>>(), &out));
    for (k, task) in out.into_iter().enumerate() {
        ring[at(pinned + k)] = task;
    }
    heavy.len()
}

/// Step 3: if a ready task behind the front, before the ring's first null,
/// weighs [`POP_HEAVY_US`] or more and more than the front, or the front is
/// not ready, the heaviest ready one goes to the front, the ones it passes
/// one place back. Where it was, if it moved one.
fn pick(ring: &mut [usize; RING], read: usize, count: usize, weigh: impl Fn(usize) -> (bool, u32)) -> Option<usize> {
    let at = |j: usize| (read + 1 + j) % RING;
    let head = ring[at(0)];
    if head == 0 {
        return None;
    }
    let (head_ready, head_us) = weigh(head);
    let (mut best, mut best_us) = (0, 0);
    for j in 1..count.min(RING) {
        let task = ring[at(j)];
        if task == 0 {
            break;
        }
        let (ready, us) = weigh(task);
        if ready && us > best_us {
            (best, best_us) = (j, us);
        }
    }
    if best == 0 || (head_ready && (best_us < POP_HEAVY_US || best_us <= head_us)) {
        return None;
    }
    let task = ring[at(best)];
    for k in (1..=best).rev() {
        ring[at(k)] = ring[at(k - 1)];
    }
    ring[at(0)] = task;
    Some(best)
}

/// The same tasks, in any order (a debug check of every reorder).
fn same_tasks(before: &[usize], after: &[usize]) -> bool {
    let mut a = before.to_vec();
    let mut b = after.to_vec();
    a.sort_unstable();
    b.sort_unstable();
    a == b
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ring of `tasks` (0 a null) from `read + 1` on, the rest 0.
    fn ring_of(read: usize, tasks: &[usize]) -> [usize; RING] {
        let mut ring = [0; RING];
        for (j, &t) in tasks.iter().enumerate() {
            ring[(read + 1 + j) % RING] = t;
        }
        ring
    }

    fn tasks_of(ring: &[usize; RING], read: usize, n: usize) -> Vec<usize> {
        (0..n).map(|j| ring[(read + 1 + j) % RING]).collect()
    }

    /// Tasks are numbered; task `t` weighs `t * 100` us, ready unless odd
    /// and above 50.
    fn weight(t: usize) -> u32 {
        t as u32 * 100
    }

    fn ready(t: usize) -> (bool, u32) {
        (t <= 50 || t % 2 == 0, weight(t))
    }

    #[test]
    fn a_batch_s_heavy_tasks_go_first_and_the_rest_keep_their_order() {
        for read in [0, 60, 120, 127] {
            let tasks = [3, 20, 5, 40, 13, 30, 2, 25, 12];
            let mut ring = ring_of(read, &tasks);
            let moved = order_wave(&mut ring, read, tasks.len(), 0, 3, weight);
            assert_eq!(moved, 3);
            assert_eq!(tasks_of(&ring, read, tasks.len()), [40, 30, 25, 3, 20, 5, 13, 2, 12], "read {read}");
            // Light tasks (under 1.2 ms) never move.
            let mut ring = ring_of(read, &[3, 5, 11, 2]);
            assert_eq!(order_wave(&mut ring, read, 4, 0, 6, weight), 0);
            assert_eq!(tasks_of(&ring, read, 4), [3, 5, 11, 2]);
        }
    }

    #[test]
    fn nothing_crosses_a_null_and_carried_pops_stay_at_the_front() {
        let tasks = [13, 2, 40, 0, 50, 0];
        let mut ring = ring_of(125, &tasks);
        let before = ring;
        assert_eq!(order_wave(&mut ring, 125, tasks.len(), 1, 6, weight), 1);
        assert_eq!(tasks_of(&ring, 125, tasks.len()), [13, 40, 2, 0, 50, 0]);
        // Slots outside the batch are untouched.
        for (i, (a, b)) in ring.iter().zip(before.iter()).enumerate() {
            if ![126, 127, 0].contains(&i) {
                assert_eq!(a, b, "slot {i}");
            }
        }
    }

    #[test]
    fn equal_weights_keep_the_title_s_order() {
        let mut ring = ring_of(0, &[1, 2, 3]);
        let moved = order_wave(&mut ring, 0, 3, 0, 6, |_| 2_000);
        assert_eq!(moved, 3);
        assert_eq!(tasks_of(&ring, 0, 3), [1, 2, 3]);
    }

    /// Every reorder is a permutation of the batch, the moved ones the
    /// heaviest, the rest in the title's order (a check over many rings).
    #[test]
    fn every_order_is_the_same_tasks_with_the_unmoved_in_order() {
        let mut seed = 0x1234_5678_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..2_000 {
            let n = (next() % 40) as usize + 1;
            let read = (next() % RING as u64) as usize;
            let tasks: Vec<usize> = (0..n).map(|_| (next() % 60 + 1) as usize).collect();
            let limit = (next() % 7) as usize;
            let carried = (next() % 3) as usize;
            let mut ring = ring_of(read, &tasks);
            let moved = order_wave(&mut ring, read, n, carried, limit, weight);
            let after = tasks_of(&ring, read, n);
            assert!(same_tasks(&tasks, &after));
            let pinned = carried.min(n);
            assert_eq!(after[..pinned], tasks[..pinned]);
            assert!(moved <= limit);
            let rest: Vec<usize> = after[pinned + moved..].to_vec();
            let mut expected = tasks[pinned..].to_vec();
            for t in &after[pinned..pinned + moved] {
                assert!(weight(*t) >= HEAVY_US);
                let i = expected.iter().position(|x| x == t).unwrap();
                expected.remove(i);
            }
            assert_eq!(rest, expected);
            let moved_tasks = &after[pinned..pinned + moved];
            for &t in rest.iter().filter(|&&t| weight(t) >= HEAVY_US) {
                // A heavy one left behind: the limit was reached, by ones as heavy.
                assert_eq!(moved, limit);
                assert!(moved_tasks.iter().all(|&m| weight(m) >= weight(t)));
            }
        }
    }

    #[test]
    fn a_pop_takes_a_much_longer_ready_phase_first() {
        // Front 10 (1 ms); 40 (4 ms) is ready: it goes first, the others one back.
        let mut ring = ring_of(126, &[10, 2, 40, 3, 0]);
        assert_eq!(pick(&mut ring, 126, 5, ready), Some(2));
        assert_eq!(tasks_of(&ring, 126, 5), [40, 10, 2, 3, 0]);
        // Under 3 ms, or not longer than the front: left.
        let mut ring = ring_of(0, &[10, 2, 29, 0]);
        assert_eq!(pick(&mut ring, 0, 4, ready), None);
        let mut ring = ring_of(0, &[45, 40, 0]);
        assert_eq!(pick(&mut ring, 0, 3, ready), None);
        // A phase not ready is never taken; past a null, nothing is looked at.
        let mut ring = ring_of(0, &[10, 51, 0, 60]);
        assert_eq!(pick(&mut ring, 0, 4, ready), None);
        assert_eq!(tasks_of(&ring, 0, 4), [10, 51, 0, 60]);
        // A front that is not ready gives way to any ready one.
        let mut ring = ring_of(0, &[51, 3, 2, 0]);
        assert_eq!(pick(&mut ring, 0, 4, ready), Some(1));
        assert_eq!(tasks_of(&ring, 0, 4), [3, 51, 2, 0]);
        // A null at the front: the thread stops; nothing moves.
        let mut ring = ring_of(0, &[0, 40]);
        assert_eq!(pick(&mut ring, 0, 2, ready), None);
    }

    #[test]
    fn two_threads_always_take_the_front() {
        for threads in 3..=8u32 {
            for active in 0..=threads {
                for pop in 0..3 * threads {
                    if pop_credit(pop, 0, threads, active, 60) == Credit::MayMove {
                        assert!(active < threads - FIFO_THREADS);
                    }
                }
            }
            let (active, initial, wave) = (AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0));
            let (room, carried) = begin_wave(&active, &initial, &wave, 0, threads);
            assert_eq!((room, carried), ((threads - FIFO_THREADS) as usize, 0));
            let moved = HOIST_CAP.min(room) as u32;
            grant(&active, &initial, moved);
            // The batch's first pops take the moved ones' counts, the next
            // ones take the front, and none may move while they run.
            let mut pops = 0;
            for _ in 0..moved {
                assert_eq!(pop_credit(pops, initial.load(Ordering::Relaxed), threads, active.load(Ordering::Relaxed), 40), Credit::Initial);
                pops += 1;
            }
            for _ in 0..2 * threads {
                assert_ne!(pop_credit(pops, initial.load(Ordering::Relaxed), threads, active.load(Ordering::Relaxed), 40), Credit::MayMove);
                pops += 1;
            }
            assert!(active.load(Ordering::Relaxed) <= threads - FIFO_THREADS);
            // One done: exactly one may move.
            release(&active);
            assert_eq!(pop_credit(pops, initial.load(Ordering::Relaxed), threads, active.load(Ordering::Relaxed), 40), Credit::MayMove);
            // A batch after every pop came carries nothing.
            assert_eq!(begin_wave(&active, &initial, &wave, pops, threads).1, 0);
        }
    }

    #[test]
    fn counts_never_go_below_zero() {
        let active = AtomicU32::new(0);
        release(&active);
        assert_eq!(active.load(Ordering::Relaxed), 0);
        assert_eq!(room(2, 0), 0);
        assert_eq!(room(1, 5), 0);
        assert_eq!(wave_threads(3, 8), 3);
        assert_eq!(wave_threads(16, 8), 8);
        assert_eq!(wave_threads(16, 6), 6);
    }

    #[test]
    fn the_average_and_its_slots() {
        assert_eq!(average(0, 4_000), 4_000);
        assert_eq!(average(8_000, 0), 7_000);
        assert_eq!(average(1, 1_000_000), (7 + 50_000) >> 3);
        for id in 0..100 {
            assert!(slot(id, 0x15B_4AA0) < SLOTS);
        }
        let seeds = [(0x111_C540, 25, 92), (0x111_C540, u32::MAX, 37)];
        assert_eq!(seed(&seeds, 25, 0x111_C540), 9_200);
        assert_eq!(seed(&seeds, 23, 0x111_C540), 3_700);
        assert_eq!(seed(&seeds, 23, 0x111_C541), 0);
    }

    #[test]
    fn the_boost_s_words() {
        assert_eq!(boost_word(None), None);
        assert_eq!(boost_word(Some("0")), None);
        assert_eq!(boost_word(Some("off")), None);
        assert_eq!(boost_word(Some("Highest")), Some(Boost::Highest));
        assert_eq!(boost_word(Some("time_critical")), Some(Boost::TimeCritical));
        for w in BOOST_WORDS {
            let _ = boost_word(Some(w));
        }
    }
}
