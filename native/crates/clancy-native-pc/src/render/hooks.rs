//! The engine's graphics functions, replaced (`docs/PC_RENDER.md`, "The engine's functions").
//!
//! Every function of the engine's that records a command is here, in one of three ways:
//!
//! * **Ours** ([`ours`]): draws, dispatches, copies, clears, queries, barriers. The engine's code for them does not run any more.
//! * **Passed on** ([`PASSED`]): its waits for other queues, its writes behind the work, the ends of its segments. They go into the
//!   engine's own list, which has nothing else in it. Our list ends before them, so everything stays in the engine's order.
//! * **Listened to** ([`listened`]): what becomes of its lists, buffers, views, the arena and the frame.
//!
//! Nothing here may unwind into the engine: a panic is counted and the call returns.
use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use super::buffers::Buffers;
use super::clock;
use super::device::Device;
use super::engine::{self, COMPUTE_BLOCK, GRAPHICS_BLOCK, at, block, rva};
use super::filled::{self, Filled};
use super::given_back::GivenBack;
use super::labels;
use super::objects;
use super::on256;
use super::pool::{MORE, Pool};
use super::present::FrameEnd;
use super::screen::Screen;
use super::recorder::{Inbox, Recorder, Renderer, Said, Work, waiting};
use super::asleep::Beds;
use super::sheet::Sheets;
use super::stock::Stock;
use super::submit::Submission;
use super::tokens::{Kept, Left};
use super::turns::{Card, Turns};
use super::views::TITLE;
use super::written;
use crate::title::get;

/// What we keep for a context of the engine's, for good.
struct Context {
    ctx: usize,
    inbox: Arc<Inbox>,
    recorder: UnsafeCell<Option<Recorder>>,
    /// A command of this context is being recorded.
    busy: Cell<bool>,
    object: Kept,
    /// What it put into its pages of the frames' memory.
    filled: RefCell<Filled>,
}

// SAFETY: one thread at a time records into a context of the engine's, and only that one touches what is in the cells; the engine hands
// contexts from thread to thread with its own locks.
unsafe impl Send for Context {}
// SAFETY: as above.
unsafe impl Sync for Context {}

/// Places in the image beside [`rva`].
mod place {
    /// The variable with the first persistent view's record; the engine's record of the heap samplers are made in.
    pub(super) const VIEWS: usize = 0xA94_3AA8;
    pub(super) const SAMPLERS: usize = 0x75E_7408;
    /// Go through the queries that are open in a context.
    pub(super) const OPEN_QUERIES_END: usize = 0x5_71B0;
    pub(super) const OPEN_QUERIES_BEGIN: usize = 0x5_7250;
    /// Has the frame heaps begin anew; its two calls, the first of which comes with every frame.
    pub(super) const HEAPS_TURN: usize = 0x267_84B0;
    pub(super) const HEAPS_TURN_CALLS: [(usize, [u8; 5]); 2] = [(0x267_86C4, [0xE8, 0xE7, 0xFD, 0xFF, 0xFF]), (0x267_8484, [0xE8, 0x27, 0, 0, 0])];
    /// Describes a draw for the card (transforms, commands, bounds, a record of 92 bytes that names them); its only call.
    pub(super) const DESCRIBE_DRAW: usize = 0x35A_3B80;
    pub(super) const DESCRIBE_DRAW_CALLED: usize = 0x1_3A73;
    pub(super) const DESCRIBE_DRAW_CALL: [u8; 5] = [0xE8, 0x08, 0x01, 0x59, 0x03];
}

/// The log's many lines, put together at the end of a frame every so many. All of them in one frame made that one late, every few seconds, so each
/// frame puts one part of them together. (`CLANCY_NATIVE_REPORT_SPREAD=0`: all at once.)
#[derive(Default)]
pub(super) struct Report {
    /// The parts that are still to come.
    left: AtomicUsize,
}

impl Report {
    pub(super) const PARTS: usize = 35;

    /// The parts for this frame. `begins`: the lines are due again; what is left of the last ones comes before them then.
    pub(super) fn parts(&self, begins: bool, spread: bool) -> impl Iterator<Item = usize> + use<> {
        let left = self.left.load(Relaxed);
        let next = Self::PARTS - left;
        let (rest, new) = match (begins, spread) {
            (true, true) => (next..Self::PARTS, 0..1),
            (true, false) => (next..Self::PARTS, 0..Self::PARTS),
            (false, _) => (next..Self::PARTS.min(next + 1), 0..0),
        };
        let left = if begins { Self::PARTS - new.end } else { left.saturating_sub(1) };
        self.left.store(left, Relaxed);
        rest.chain(new)
    }
}

struct State {
    base: usize,
    r: Arc<Renderer>,
    lists: Arc<Submission>,
    screen: Arc<Screen>,
    device: &'static Device,
    buffers: Buffers,
    pool: Pool,
    left: Left,
    given_back: GivenBack,
    stock: Stock,
    turns: Turns,
    contexts: RwLock<HashMap<usize, &'static Context>>,
    frame_end: FrameEnd,
    /// What the last turn of the frame heaps found that the engine had not said ([`Stock::unsaid`]).
    unsaid: Mutex<String>,
    sheets: Mutex<Sheets>,
    beds: Mutex<Beds>,
    panics: AtomicU64,
    report: Report,
    spreads: bool,
}

static STATE: OnceLock<State> = OnceLock::new();

/// Where the engine's program is mapped, once its functions are ours.
pub(super) fn base() -> Option<usize> {
    STATE.get().map(|s| s.base)
}

pub(super) fn space() -> Option<&'static super::space::Space> {
    STATE.get().map(|s| s.r.space.as_ref())
}

pub(super) fn textures() -> Option<&'static super::textures::Textures> {
    STATE.get().map(|s| s.r.textures.as_ref())
}

pub(super) fn pipelines_waiting() -> u64 {
    STATE.get().map_or(0, |s| s.r.programs.waiting())
}

pub(super) fn pictures_given_up() -> u64 {
    STATE.get().map_or(0, |s| s.r.textures.given_up())
}

/// See [`Submission::how_far`].
pub(super) fn how_far() -> Option<String> {
    STATE.get().map(|s| s.lists.how_far())
}

/// Whether a list on its way may still need what nobody has made use of since then: for five seconds at the least, and until the card is through with every
/// list that was begun before. (By the clock alone it went under a list that was begun and stood still for longer.)
pub(crate) fn may_need(since: std::time::Instant) -> bool {
    since.elapsed() < std::time::Duration::from_secs(5) || STATE.get().is_some_and(|s| !s.lists.through(since))
}

/// Draws, those left out until their pipeline is there, and pipelines made ([`super::figures`]).
pub(super) fn drawn() -> Option<[u64; 3]> {
    STATE.get().map(|s| s.r.drawn())
}

/// Bytes of the engine's own textures, and of the title's memory on the card.
pub(super) fn kept() -> Option<[u64; 2]> {
    STATE.get().map(|s| s.r.bytes_kept())
}

/// Rays are traced through structures of ours.
pub(super) fn rays() -> bool {
    STATE.get().is_some_and(|s| s.r.rays.on())
}

pub(super) fn draws(object: usize) -> bool {
    STATE.get().is_some_and(|s| s.r.draws(object))
}

impl State {
    fn context(&self, ctx: usize) -> Option<&'static Context> {
        thread_local!(static LAST: Cell<Option<&'static Context>> = const { Cell::new(None) });
        if let Some(c) = LAST.get()
            && c.ctx == ctx
        {
            return Some(c);
        }
        if ctx == 0 {
            return None;
        }
        let known = self.contexts.read().unwrap_or_else(|e| e.into_inner()).get(&ctx).copied();
        let c = known.unwrap_or_else(|| {
            let mut all = self.contexts.write().unwrap_or_else(|e| e.into_inner());
            all.entry(ctx).or_insert_with(|| {
                Box::leak(Box::new(Context { ctx, inbox: Arc::default(), recorder: UnsafeCell::new(None), busy: Cell::new(false), object: Kept::default(), filled: RefCell::default() }))
            })
        });
        LAST.set(Some(c));
        Some(c)
    }

    fn panicked(&self, what: &str) {
        self.panics.fetch_add(1, Relaxed);
        self.r.why(&format!("a panic in {what}"));
    }
}

/// Runs `f` with the recorder of a context, on the thread that has it. `compute`: a compute queue's.
fn with(ctx: usize, compute: bool, what: &'static str, f: impl FnOnce(&mut Recorder)) {
    let Some(s) = STATE.get() else { return };
    let Some(c) = s.context(ctx) else { return };
    if c.busy.replace(true) {
        s.r.why(&format!("{what} inside another command of its context"));
        return;
    }
    let done = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: this thread has the context, and nothing else has the cell as long as it is marked busy.
        let cell = unsafe { &mut *c.recorder.get() };
        if cell.is_none() {
            match Recorder::new(s.r.clone(), ctx, compute, c.inbox.clone()) {
                Ok(r) => *cell = Some(r),
                Err(why) => return s.r.why(&why),
            }
        }
        if let Some(r) = cell {
            f(r);
        }
    }));
    c.busy.set(false);
    if done.is_err() {
        s.panicked(what);
    }
}

/// Runs `f` with the recorder whose context has the engine's list `token` open, on the thread that records it.
pub(super) fn recording(token: usize, f: impl FnOnce(&mut Recorder)) {
    let Some(s) = STATE.get() else { return };
    if token == 0 {
        return;
    }
    let blocks = [(super::engine::GRAPHICS_BLOCK, false), (super::engine::COMPUTE_BLOCK, true)];
    let found = {
        let all = s.contexts.read().unwrap_or_else(|e| e.into_inner());
        // SAFETY: contexts of the engine's stay for good; a list is in one of them at most, and it is this thread's.
        all.values().find_map(|c| blocks.into_iter().find(|&(block, _)| unsafe { get::<usize>(c.ctx + block + super::engine::block::LIST) } == token).map(|(_, compute)| (c.ctx, compute)))
    };
    if let Some((ctx, compute)) = found {
        with(ctx, compute, "the upscaler", f);
    }
}

/// Runs `f` for a hook that is not about a context.
fn listening(what: &str, f: impl FnOnce(&State)) {
    if let Some(s) = STATE.get()
        && catch_unwind(AssertUnwindSafe(|| f(s))).is_err()
    {
        s.panicked(what);
    }
}

// ---------------------------------------------------------------------------
// Ours.
// ---------------------------------------------------------------------------

/// An argument that says yes or no: a byte. What its caller left in the register above it belongs to nobody.
pub(super) fn yes(argument: u64) -> bool {
    argument & 0xff != 0
}

/// Functions in place of the engine's: `name(arguments) of context, whether a compute queue's, what to do with its recorder`.
macro_rules! own {
    ($($name:ident($($arg:ident: $t:ty),*) of $ctx:expr, $compute:literal, |$r:ident| $body:expr;)*) => {$(
        #[allow(unused_unsafe, reason = "one of them is safe")]
        extern "system" fn $name($($arg: $t),*) {
            // SAFETY: a call of the engine's: its context, which this thread has, and objects of its that are alive.
            with($ctx, $compute, stringify!($name), |$r| unsafe { $body });
        }
    )*};
}

own! {
    draw(ctx: usize, count: u32, instances: u32, first: u32) of ctx, false, |r| r.draw(Work::Vertices { count, instances, first });
    draw_one(ctx: usize, count: u32, first: u32, base: i32) of ctx, false, |r| r.draw(Work::Indices { count, instances: 1, first, base });
    draw_indexed(ctx: usize, count: u32, instances: u32, first: u32, base: i32) of ctx, false, |r| r.draw(Work::Indices { count, instances, first, base });
    draw_mesh(ctx: usize, count: u32) of ctx, false, |r| r.draw(Work::Groups { count });
    draw_from(ctx: usize, buffer: usize, offset: u32) of ctx, false, |r| r.draw(Work::Indirect { kind: 0, address: r.arguments_in(buffer, offset) });
    draw_indexed_from(ctx: usize, buffer: usize, offset: u32) of ctx, false, |r| r.draw(Work::Indirect { kind: 1, address: r.arguments_in(buffer, offset) });
    draw_mesh_from(ctx: usize, buffer: usize, offset: u32) of ctx, false, |r| r.draw(Work::Indirect { kind: 3, address: r.arguments_in(buffer, offset) });
    draw_at(ctx: usize, address: u64) of ctx, false, |r| r.draw(Work::Indirect { kind: 0, address });
    draw_indexed_at(ctx: usize, address: u64) of ctx, false, |r| r.draw(Work::Indirect { kind: 1, address });
    draw_mesh_at(ctx: usize, address: u64) of ctx, false, |r| r.draw(Work::Indirect { kind: 3, address });
    dispatch(ctx: usize, x: u32, y: u32, z: u32) of ctx, false, |r| r.dispatch([x, y, z], None);
    dispatch_from(ctx: usize, buffer: usize, offset: u32) of ctx, false, |r| r.dispatch([0; 3], Some(r.arguments_in(buffer, offset)));
    dispatch_at(ctx: usize, base: u64, offset: u32) of ctx, false, |r| r.dispatch([0; 3], Some(base + u64::from(offset)));
    async_dispatch(ctx: usize, x: u32, y: u32, z: u32) of ctx, true, |r| r.dispatch([x, y, z], None);
    async_dispatch_from(ctx: usize, buffer: usize, offset: u32) of ctx, true, |r| r.dispatch([0; 3], Some(r.arguments_in(buffer, offset)));
    async_dispatch_at(ctx: usize, address: u64) of ctx, true, |r| r.dispatch([0; 3], Some(address));
    copy(b: usize, to: usize, from: usize) of b.wrapping_sub(GRAPHICS_BLOCK), false, |r| r.copy(to, from);
    copy_item(ctx: usize, item: usize) of ctx, false, |r| r.copy_item(item);
    clear(ctx: usize, targets: u32, depth: u64, stencil: u64) of ctx, false, |r| r.clear(targets, yes(depth), yes(stencil));
    query_begins(ctx: usize, q: usize, i: u32) of ctx, false, |r| r.begin_query(q, i);
    queries_resolved(ctx: usize, q: usize) of ctx, false, |r| r.resolve_queries(q);
    caches_flushed(ctx: usize) of ctx, false, |r| r.tracker.memory();
    segment_queries_end(ctx: usize) of ctx, false, |r| through_queries(place::OPEN_QUERIES_END, query_ends_at, r, ctx);
    segment_queries_begin(ctx: usize) of ctx, false, |r| through_queries(place::OPEN_QUERIES_BEGIN, query_begins_at, r, ctx);
}

/// What the engine's walk through a context's open queries calls for each: what we gave it, the query object, its place.
type ForQuery = extern "system" fn(*mut Recorder, usize, u32);

extern "system" fn query_ends_at(r: *mut Recorder, q: usize, n: u32) {
    // SAFETY: the recorder [`through_queries`] has in hand, a query object of the engine's.
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe { (*r).query_ends_at(q, n) }));
}

extern "system" fn query_begins_at(r: *mut Recorder, q: usize, n: u32) {
    // SAFETY: as above.
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe { (*r).query_begins_at(q, n) }));
}

/// The engine's walk `walk` through the queries that are open, with `each` in place of what it records. (The one that begins them gives each a
/// new place first.)
///
/// # Safety
/// `ctx` is the recorder's context, on its thread.
unsafe fn through_queries(walk: usize, each: ForQuery, r: &mut Recorder, ctx: usize) {
    let Some(s) = STATE.get() else { return };
    // SAFETY: the engine's function: the context's lists of queries, and what to call (a value, the function with that value first).
    unsafe {
        let walk = std::mem::transmute::<usize, extern "system" fn(usize, *const [usize; 4])>(s.base + walk);
        walk(ctx + at::QUERIES, &[&raw mut *r as usize, each as *const () as usize, 0, 0]);
    }
}

/// What the PC does not have: the shading rate, which the game sets for the console's tiles, and the unpacking of a target before it is read.
/// And the barriers between one segment's last use of a texture and the next one's first, which the engine puts into the main context as it
/// publishes: every texture is at home at both ends of every list of ours.
extern "system" fn nothing() {}

/// The barriers that wait go to the recorder, whatever it is doing.
fn barriers(b: usize, back: usize) {
    // SAFETY: a call of the engine's with a block of a context this thread has.
    if unsafe { get::<u32>(b + block::GROUP_COUNT) } == 0 {
        return;
    }
    match STATE.get().and_then(|s| s.context(b - back)) {
        // SAFETY: as above.
        Some(c) => unsafe { c.inbox.put_waiting(b) },
        // SAFETY: as above. (Nobody hears of them, and they are over all the same.)
        None => unsafe { waiting(b, &mut Vec::new()) },
    }
}

extern "system" fn flush(b: usize) {
    barriers(b, GRAPHICS_BLOCK);
}
extern "system" fn async_flush(b: usize) {
    barriers(b, COMPUTE_BLOCK);
}

// ---------------------------------------------------------------------------
// Passed on.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Goes {
    /// It is in the engine's list from here on, or the engine goes on with another: what is drawn later is in the next of ours.
    Behind,
    /// The segment ends.
    Ends,
}

struct Passed {
    name: &'static str,
    /// What the function's first argument is behind the context.
    back: usize,
    compute: bool,
    goes: Goes,
}

/// By the number its thunk has.
static PASSED: [Passed; 11] = {
    const fn p(name: &'static str, back: usize, compute: bool, goes: Goes) -> Passed {
        Passed { name, back, compute, goes }
    }
    use Goes::*;
    const G: usize = GRAPHICS_BLOCK;
    const C: usize = COMPUTE_BLOCK;
    [
        p("a segment's end", G, false, Ends),
        p("a frame's last segment's end", 0, false, Ends),
        p("a list's split", 0, false, Behind),
        p("a write behind the work", G, false, Behind),
        p("a word's write behind the work", G, false, Behind),
        p("a wait", G, false, Behind),
        p("an async segment's end", C, true, Ends),
        p("an async context's end", C, true, Ends),
        p("an async write behind the work", C, true, Behind),
        p("an async word's write behind the work", C, true, Behind),
        p("an async wait", C, true, Behind),
    ]
};

/// Our list ends in front of what the engine puts into its own. (`second` and `third`: what the engine's function gets besides, if it does.)
extern "system" fn before(first: usize, which: u32, second: usize, third: u64) {
    let p = &PASSED[which as usize];
    if labels::on() {
        noted(p, first, second, third);
    }
    with(first.wrapping_sub(p.back), p.compute, p.name, |r| {
        // (2 and 4: the engine's list is closed for another one in the same segment, to sort its work by what it is for, or gets a word written that says
        // how far the card came. Nobody waits for either, and an end of ours costs a barrier for everything, twice.)
        if matches!(which, 2 | 4) {
            r.goes_on(which == 2);
        } else {
            r.end();
        }
        // SAFETY: a call of the engine's with a context this thread has.
        unsafe { r.barriers() };
        if p.goes == Goes::Ends {
            // SAFETY: as above, in front of the engine's own list still.
            unsafe { r.skin_is_over() };
            r.segment();
        }
    });
    if p.goes == Goes::Ends {
        let ctx = first.wrapping_sub(p.back);
        listening("a segment's end", |s| {
            if let Some(c) = s.context(ctx) {
                // SAFETY: as above.
                let place = unsafe {
                    let b = ctx + if p.compute { COMPUTE_BLOCK } else { GRAPHICS_BLOCK };
                    c.object.ends(b);
                    get::<usize>(b + filled::PLACE)
                };
                c.filled.borrow_mut().ends(place).for_each(|(at, bytes)| s.r.space.page_filled(at, bytes));
            }
        });
    }
}

/// For [`labels`]: a wait, or a write behind the work.
fn noted(p: &'static Passed, first: usize, second: usize, third: u64) {
    /// Where the object of such a write has the address.
    const ADDRESS: usize = 0x50;
    listening("a label", |s| {
        let ctx = first.wrapping_sub(p.back);
        // SAFETY: the arguments of the engine's own call.
        unsafe {
            if p.name.ends_with("wait") {
                labels::note(s.base, p.name, ctx, second as u64, Some(third));
            } else if p.name.ends_with("a write behind the work") || p.name.ends_with("async write behind the work") {
                labels::note(s.base, p.name, ctx, get(second + ADDRESS), None);
            }
        }
    });
}

/// A function in front of one of the engine's that then runs as its caller called it: every register a callee may change is kept (rax, rcx,
/// rdx, r8 to r11, the flags, ymm0 to ymm15 whole), so nothing has to be known of its arguments. (Eight pushes and 552 bytes behind the
/// return address: the stack is on 16 bytes for the call.)
macro_rules! thunks {
    ($($name:ident, $original:ident, $which:literal;)*) => {$(
        static $original: AtomicUsize = AtomicUsize::new(0);
        #[unsafe(naked)]
        unsafe extern "system" fn $name() {
            core::arch::naked_asm!(
                "push rax",
                "push rcx",
                "push rdx",
                "push r8",
                "push r9",
                "push r10",
                "push r11",
                "pushfq",
                "sub rsp, 552",
                "vmovups [rsp + 32], ymm0",
                "vmovups [rsp + 64], ymm1",
                "vmovups [rsp + 96], ymm2",
                "vmovups [rsp + 128], ymm3",
                "vmovups [rsp + 160], ymm4",
                "vmovups [rsp + 192], ymm5",
                "vmovups [rsp + 224], ymm6",
                "vmovups [rsp + 256], ymm7",
                "vmovups [rsp + 288], ymm8",
                "vmovups [rsp + 320], ymm9",
                "vmovups [rsp + 352], ymm10",
                "vmovups [rsp + 384], ymm11",
                "vmovups [rsp + 416], ymm12",
                "vmovups [rsp + 448], ymm13",
                "vmovups [rsp + 480], ymm14",
                "vmovups [rsp + 512], ymm15",
                "mov r9, r8",
                "mov r8, rdx",
                "mov edx, {which}",
                "call {before}",
                "vmovups ymm0, [rsp + 32]",
                "vmovups ymm1, [rsp + 64]",
                "vmovups ymm2, [rsp + 96]",
                "vmovups ymm3, [rsp + 128]",
                "vmovups ymm4, [rsp + 160]",
                "vmovups ymm5, [rsp + 192]",
                "vmovups ymm6, [rsp + 224]",
                "vmovups ymm7, [rsp + 256]",
                "vmovups ymm8, [rsp + 288]",
                "vmovups ymm9, [rsp + 320]",
                "vmovups ymm10, [rsp + 352]",
                "vmovups ymm11, [rsp + 384]",
                "vmovups ymm12, [rsp + 416]",
                "vmovups ymm13, [rsp + 448]",
                "vmovups ymm14, [rsp + 480]",
                "vmovups ymm15, [rsp + 512]",
                "add rsp, 552",
                "popfq",
                "pop r11",
                "pop r10",
                "pop r9",
                "pop r8",
                "pop rdx",
                "pop rcx",
                "pop rax",
                "jmp qword ptr [rip + {original}]",
                which = const $which,
                before = sym before,
                original = sym $original,
            )
        }
    )*};
}

thunks! {
    segment_ends, O_SEGMENT, 0;
    frame_segment_ends, O_FRAME_SEGMENT, 1;
    list_splits, O_SPLIT, 2;
    label, O_LABEL, 3;
    label_word, O_LABEL_WORD, 4;
    wait, O_WAIT, 5;
    async_segment_ends, O_ASYNC_SEGMENT, 6;
    async_ends, O_ASYNC_ENDS, 7;
    async_label, O_ASYNC_LABEL, 8;
    async_label_word, O_ASYNC_LABEL_WORD, 9;
    async_wait, O_ASYNC_WAIT, 10;
}

// ---------------------------------------------------------------------------
// Listened to.
// ---------------------------------------------------------------------------

/// Calls a function as it was.
macro_rules! original {
    ($slot:ident, fn($($t:ty),*) -> $r:ty, $($arg:expr),*) => {{
        // SAFETY: what the detour left there: the engine's function, with this signature.
        let original = unsafe { std::mem::transmute::<usize, extern "system" fn($($t),*) -> $r>($slot.load(Acquire)) };
        original($($arg),*)
    }};
}

macro_rules! slots {
    ($($slot:ident)*) => { $(static $slot: AtomicUsize = AtomicUsize::new(0);)* };
}
slots! { O_TAKE O_ASYNC_TAKE O_FIRST_USE O_VIEW O_ARENA O_MATERIAL O_CREATE O_UNLOCK O_RELEASE O_FRAME_END }
slots! { O_TABLE_VIEW O_TABLE_UNORDERED O_TABLE_CONSTANTS O_TABLE_BYTES O_FRAMES_LAID_OUT O_FRAMES_SHARED_OUT O_PAGE O_ASYNC_PAGE O_HEAP_ROOM }
slots! { O_VERTICES_DENTED O_VERTICES_EDITED O_VERTICES_MIXED }

/// The engine is about to take a list from its pool.
fn takes(b: usize, back: usize) {
    listening("a list to come", |s| {
        if let Some(c) = s.context(b - back) {
            // SAFETY: a block of a context of the engine's, which this thread has.
            unsafe { c.object.takes(b) };
        }
    });
}
extern "system" fn take(b: usize) -> u64 {
    takes(b, GRAPHICS_BLOCK);
    original!(O_TAKE, fn(usize) -> u64, b)
}
extern "system" fn async_take(b: usize) -> u64 {
    takes(b, COMPUTE_BLOCK);
    original!(O_ASYNC_TAKE, fn(usize) -> u64, b)
}

impl Card for State {
    fn copy(&self, at: usize, bytes: usize) {
        // SAFETY: memory of the engine's that it is done with, but for what it goes on changing in its lasting data.
        unsafe { self.r.space.written_back_whole(at, bytes) };
    }

    fn copy_lasting(&self, at: usize, bytes: usize) {
        // SAFETY: as above; persistent lasting-data pool may shadow-diff unchanged 64-byte lines.
        unsafe { self.r.space.written_back_lasting(at, bytes) };
    }

    /// The engine's processor is through with what the graphics queue waits for at the beginning of a frame: its count goes into a word.
    fn told(&self, count: u64) {
        // SAFETY: the engine's own variable: where the word is (0: nowhere yet).
        unsafe {
            let word = get::<usize>(self.base + rva::COUNTED);
            if word != 0 {
                AtomicU64::from_ptr(word as *mut u64).store(count, Release);
                self.lists.told(word as u64, count);
            }
        }
    }
}

/// The engine counts a frame whose data its processor is through with, just before it starts the job that has the card see it.
extern "system" fn counts() {
    // SAFETY: the engine's image.
    listening("the count of a frame", |s| unsafe { s.turns.counts() });
}

/// That job. (It says that it is done.)
extern "system" fn frame_done() -> u64 {
    listening("the data of a frame", |s| {
        // SAFETY: the engine's image.
        unsafe { s.turns.job(s) };
    });
    1
}

/// A thread of the engine's wants a queue to be as far as `word` says: a count of 56 bits, the queue's number above it. On the console it
/// watched the memory; here it sleeps.
extern "system" fn queue_awaited(fence: usize, word: u64, _how: u64) {
    listening("a wait for a queue", |s| {
        // SAFETY: the queue's fence, which the engine has from its device.
        if !unsafe { objects::wait(fence, word & (1 << 56) - 1) } {
            s.r.why("a wait for a queue whose fence is none of ours");
        }
    });
}

/// A texture is wanted in a state for the first time in a segment: the context, what kind of use, the texture, the part, the state.
extern "system" fn first_use(ctx: usize, kind: u64, object: usize, range: *const [u16; 3], state: u64) -> u64 {
    listening("a texture's first use", |s| {
        if let Some(c) = s.context(ctx) {
            // SAFETY: a texture object and a part of it, alive for the call.
            let (object, range) = unsafe { (get::<usize>(object + 0x20), get::<[u16; 3]>(range as usize)) };
            c.inbox.put([Said::First { object, range, written: state & 0x3f == 5 }]);
        }
    });
    original!(O_FIRST_USE, fn(usize, u64, usize, *const [u16; 3], u64) -> u64, ctx, kind, object, range, state)
}

/// A view's record is written (`kind` 0), or a sampler's.
extern "system" fn view(record: usize, kind: u32) -> u64 {
    let result = original!(O_VIEW, fn(usize, u32) -> u64, record, kind);
    listening("a view's record", |s| s.view(record, kind));
    result
}

/// The engine's ready tables (what the passes of a frame share: camera, light, the scene's textures) are filled once a frame with copies of
/// records, which no [`view`] follows. One entry is written: the table, what its layout says of the entry, what is shown.
extern "system" fn table_view(table: usize, entry: usize, object: usize) -> u64 {
    let result = original!(O_TABLE_VIEW, fn(usize, usize, usize) -> u64, table, entry, object);
    table_entry(table, entry);
    result
}
extern "system" fn table_unordered(table: usize, entry: usize, object: usize) -> u64 {
    let result = original!(O_TABLE_UNORDERED, fn(usize, usize, usize) -> u64, table, entry, object);
    table_entry(table, entry);
    result
}
/// The same with plain bytes to be shown.
extern "system" fn table_bytes(table: usize, entry: usize, bytes: usize) -> u64 {
    let result = original!(O_TABLE_BYTES, fn(usize, usize, usize) -> u64, table, entry, bytes);
    table_entry(table, entry);
    result
}
fn table_entry(table: usize, entry: usize) {
    // SAFETY: a table of the engine's and an entry of its layout, as its own function has just read them.
    listening("a ready table's entry", |s| unsafe { s.entry(get::<usize>(table + 0x10), get::<u32>(entry)) });
}
/// The same for constants: the table's records, what the layout says of the entry, the buffer.
extern "system" fn table_constants(records: usize, entry: u32, object: usize) -> u64 {
    let result = original!(O_TABLE_CONSTANTS, fn(usize, u32, usize) -> u64, records, entry, object);
    listening("a ready table's constants", |s| s.entry(records, entry));
    result
}

impl State {
    /// Bits 16 to 25 of what a layout says of an entry are its place among the table's records.
    fn entry(&self, records: usize, entry: u32) {
        self.r.ready_written.fetch_add(1, Relaxed);
        let record = records + 32 * (entry as usize >> 16 & 0x3ff);
        if let Some(slot) = self.place(record) {
            // SAFETY: a record of the engine's persistent heap it has just written.
            unsafe { self.r.views.entry(slot, record as u64) };
        }
    }

    /// The number of a persistent record.
    fn place(&self, record: usize) -> Option<u32> {
        // SAFETY: a variable of the engine's, set before it writes a record.
        let slot = record.wrapping_sub(unsafe { get::<usize>(self.base + place::VIEWS) }) / 32;
        if slot >= TITLE as usize {
            self.r.why("a view's record outside the engine's heap");
            return None;
        }
        Some(slot as u32)
    }

    fn view(&self, record: usize, kind: u32) {
        // SAFETY: variables of the engine's, set before it writes a record; a record it has just written.
        unsafe {
            if kind == 0 {
                if let Some(slot) = self.place(record) {
                    self.r.views.record(slot, record as u64);
                }
            } else {
                let heap = self.base + place::SAMPLERS;
                let (start, step) = (get::<usize>(heap + 0x20), get::<u32>(heap + 0x30).max(16) as usize);
                self.r.views.sampler_record((record.wrapping_sub(start) / step) as u32, record as u64);
            }
        }
    }
}

/// The engine is about to lay the frames' own data out, by the sizes in its settings: larger, for the materials' constants ([`Pool`]).
extern "system" fn frames_laid_out() -> u64 {
    listening("the size of the frames' data", |s| {
        // SAFETY: the engine reads its settings in the function this stands before.
        match unsafe { engine::more_frames(s.base, MORE) } {
            Ok(()) => s.pool.larger.store(true, Relaxed),
            Err(why) => s.r.why(&why),
        }
    });
    original!(O_FRAMES_LAID_OUT, fn() -> u64,)
}
/// And to share it out: how much of it each of its uses gets, in KiB. The eighth number is the materials' constants.
extern "system" fn frames_shared_out(sizes: *mut [u32; 8], a: u64, b: i32) -> u64 {
    listening("the shares of the frames' data", |s| {
        if s.pool.larger.load(Relaxed) {
            // SAFETY: the numbers of the caller's, which it has made for this call.
            unsafe { (*sizes)[7] += (MORE >> 10) as u32 };
        }
    });
    let answer = original!(O_FRAMES_SHARED_OUT, fn(*mut [u32; 8], u64, i32) -> u64, sizes, a, b);
    HEAPS_LAID.store(true, Release);
    answer
}

/// The frame heaps have their sizes and their memory ([`frames_shared_out`]).
static HEAPS_LAID: AtomicBool = AtomicBool::new(false);
/// The engine gives them that within three seconds of its start. (Its first thread does, and does not wait for the one that draws.)
const LAID_WITHIN: Duration = Duration::from_secs(15);

/// Whether that came true within `most`, and how long it took.
pub(super) fn comes_true(what: &AtomicBool, most: Duration) -> (bool, Duration) {
    let from = Instant::now();
    loop {
        let (is, gone) = (what.load(Acquire), from.elapsed());
        if is || gone >= most {
            return (is, gone);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Room in a frame heap is asked for. At the start the thread that draws may do so for the loading screen before the first thread has given the
/// heaps their sizes: nothing keeps it from that. A heap without a size has no room, and one that runs over stops the game (`int3` at `+0x31F50`).
/// So it waits here, where nothing else is left to it.
extern "system" fn heap_room(bytes: u64, align: u64, heap: u64) -> u64 {
    if !HEAPS_LAID.load(Acquire)
        && let Some(s) = STATE.get()
    {
        let word = s.base + rva::FRAME_HEAPS + 8 * (heap as u32 as usize).min(5);
        // SAFETY: a variable of the engine's that its threads change. (Who lays them out may ask for room himself, once the sizes are there.)
        if unsafe { AtomicU64::from_ptr(word as *mut u64) }.load(Acquire) >> 32 == 0 {
            match comes_true(&HEAPS_LAID, LAID_WITHIN) {
                (true, time) => tracing::info!("PC renderer: the game drew before its frame heaps were laid out, and waited {time:?} for them"),
                (false, time) => tracing::error!("PC renderer: the game draws, and its frame heaps are not laid out after {time:?}: it stops"),
            }
        }
    }
    original!(O_HEAP_ROOM, fn(u64, u64, u64) -> u64, bytes, align, heap)
}

/// A context takes a page of the frames' memory, and waits for it if the card still reads from the oldest one.
extern "system" fn page(ctx: usize, pointer: usize, bytes: usize) -> u64 {
    let from = Instant::now();
    let result = original!(O_PAGE, fn(usize, usize, usize) -> u64, ctx, pointer, bytes);
    listening("a page", |s| {
        s.stock.page(from.elapsed());
        filled(s, ctx, GRAPHICS_BLOCK, pointer, bytes);
    });
    result
}
extern "system" fn async_page(ctx: usize, pointer: usize, bytes: usize) -> u64 {
    let result = original!(O_ASYNC_PAGE, fn(usize, usize, usize) -> u64, ctx, pointer, bytes);
    listening("an async page", |s| filled(s, ctx, COMPUTE_BLOCK, pointer, bytes));
    result
}
/// The context's block names the page before still; where the new one is and how much room it has stands where the engine is told.
fn filled(s: &State, ctx: usize, block: usize, pointer: usize, bytes: usize) {
    if let Some(c) = s.context(ctx) {
        // SAFETY: a context of the engine's that this thread has, and two variables of its caller's, which were filled just now.
        let (place, from, bytes) = unsafe { (get::<usize>(ctx + block + filled::PLACE), get::<usize>(pointer), get::<usize>(bytes)) };
        c.filled.borrow_mut().page(place, from, bytes);
    }
}

/// In place of the engine's call that has the frame heaps begin anew.
extern "system" fn heaps_turn() {
    let Some(s) = STATE.get() else { return };
    super::reflex::frame_built();
    listening("the frame heaps' turn", |s| {
        // SAFETY: the engine's image.
        let all = s.r.space.cached().map_or(Vec::new(), |c| unsafe { s.stock.unsaid(c) });
        if !all.is_empty() {
            let bytes: usize = all.iter().map(|(_, (.., n))| n).sum();
            let some: Vec<_> = all.iter().take(24).map(|(heap, (at, len, n))| format!("{heap}:{at:#x}+{len:#x} ({n})")).collect();
            let text = format!("{bytes} bytes in {} stretches: {}", all.len(), some.join(" "));
            s.r.why_of("bytes of a frame heap that the engine did not say it is done with", || text.clone());
            *s.unsaid.lock().unwrap_or_else(|e| e.into_inner()) = text;
        }
    });
    // SAFETY: the engine's image, and the function that was called here.
    unsafe {
        s.stock.heaps();
        s.turns.turning();
        std::mem::transmute::<usize, extern "system" fn()>(s.base + place::HEAPS_TURN)();
    }
    // SAFETY: as above.
    listening("the data of a frame", |s| unsafe { s.turns.turned(s) });
}

/// The memory of the frames' own data is set up: the processor writes right into the card's.
extern "system" fn arena(base: usize, pages: u32, bytes: u32) -> u64 {
    let mut to = base;
    listening("the arena", |s| {
        // SAFETY: the engine calls this as the last step of setting the block up.
        match unsafe { engine::move_frames(s.base, base, |address, len, named, read| s.r.space.arena(address, len, named, read)) } {
            Ok((new, len)) => {
                tracing::info!("PC renderer: the frames' data ({pages} pages of {bytes} bytes at {base:#x}, {} MiB with the heaps behind) lies in memory of ours", len >> 20);
                to = new;
            }
            Err(why) => {
                tracing::error!(why, "PC renderer: the frames' data stays in the title's memory, and the card does not see it");
                s.r.why("no arena in the card's memory");
            }
        }
    });
    original!(O_ARENA, fn(usize, u32, u32) -> u64, to, pages, bytes)
}

/// The engine has the processor's caches written back over a stretch of memory, so that the card sees what is there. On a PC the card sees
/// everything but what lies in memory with a copy on the card ([`super::cached`]), so that is all there is to do.
extern "system" fn written_back(at: usize, bytes: usize) {
    listening("memory written back", |s| {
        // SAFETY: memory of the engine's that it says it is done with.
        if unsafe { s.r.space.written_back(at, bytes) }
            && let Some(c) = s.r.space.cached()
        {
            c.said_by(|| engine::called_from(s.base), bytes);
        }
    });
}

/// In place of the engine's call that describes a draw: the block with its record, 92 bytes, is said to be done before the record is written.
/// The function that puts the draw into a batch completes the record and says so again; a draw that goes into none has a record the card
/// never gets ([`super::cached`]). So we say it, once the record is there.
extern "system" fn draw_described(draw: usize, of: usize, more: u64, pass: u64, last: u64) {
    /// Where a draw has the address of its record, and the bytes of one.
    const RECORD: usize = 0x60;
    const BYTES: usize = 0x5c;
    let Some(s) = STATE.get() else { return };
    // SAFETY: the engine's image, the function that was called here with its arguments, and the draw it filled.
    unsafe {
        std::mem::transmute::<usize, extern "system" fn(usize, usize, u64, u64, u64)>(s.base + place::DESCRIBE_DRAW)(draw, of, more, pass, last);
        written_back(get::<usize>(draw + RECORD), BYTES);
    }
}

/// Room in the frames' memory, as passes ask for it through the engine's interface. Mostly for constants, on the 16 bytes that were enough for
/// the console: a card of a PC takes constants from multiples of 256 only. (Where the engine asks without the interface, the app has changed
/// the number in its code: `constant_uploads`.)
extern "system" fn room(api: usize, bytes: u32, align: u32) -> usize {
    room_of(rva::ROOM, api, bytes, align)
}
extern "system" fn async_room(api: usize, bytes: u32, align: u32) -> usize {
    room_of(rva::ROOM_ASYNC, api, bytes, align)
}
fn room_of(place: usize, api: usize, bytes: u32, align: u32) -> usize {
    let Some(s) = STATE.get() else { return 0 };
    // SAFETY: the engine's own function, called as its interface does, whose second field is the context.
    unsafe {
        let take: extern "system" fn(usize, u32, u32) -> usize = std::mem::transmute(s.base + place);
        take(get::<usize>(api + 8), bytes, align.max(256))
    }
}

/// Room for constants of a material's, for as long as they do not change ([`Pool`]).
extern "system" fn material_room(to: *mut [u64; 2], bytes: u64) -> u64 {
    let Some(s) = STATE.get() else { return 0 };
    let mut next = s.pool.one_at_a_time();
    // SAFETY: the engine's image, and its place for the address and the frame of the last draw with it.
    unsafe {
        if let Some(room) = s.pool.take(s.base, bytes, &mut next) {
            to.write([room.address, 0]);
            if room.shared {
                s.r.why("the materials' constants are full: some lie on top of each other");
            }
            return room.address;
        }
    }
    original!(O_MATERIAL, fn(*mut [u64; 2], u64) -> u64, to, bytes)
}

/// What a buffer is made with: the bytes to put into it, how many, and memory it has already.
type Init = [u64; 3];

/// Memory on 256 bytes for a buffer of constants the engine is about to make, with its bytes in it: where the engine takes any memory for a
/// buffer itself, it asks for 16, and programs could name the constants of such a buffer only in a copy, which goes stale as soon as the
/// card writes them. `None`: it is no such buffer, or there is no memory.
///
/// # Safety
/// As the engine's own function: its buffer object, about to be made, and what it is made with.
unsafe fn constants_memory(base: usize, object: usize, init: *const Init) -> Option<u64> {
    // SAFETY: the caller's; the engine's function, by its address.
    unsafe {
        let (count, stride) = (get::<u32>(object + 8), get::<u16>(object + 0xc) & 0xfff);
        let bytes = u32::from(stride).wrapping_mul(count);
        let (bind, kinds) = (get::<u16>(object + 0xe), get::<u8>(object + 0x10));
        let [from, len, memory] = if init.is_null() { [0; 3] } else { init.read() };
        if bind & 4 == 0 || memory != 0 || bytes == 0 {
            return None;
        }
        let take: extern "system" fn(u32, u32, u32, u32) -> u64 = std::mem::transmute(base + rva::MEMORY);
        let at = take(u32::from(kinds >> 3 & 3), u32::from(kinds & 3), bytes, 256);
        if at == 0 {
            return None;
        }
        // (The memory is the buffer's own: it is given back with it, also where making it fails.)
        ((object + 0x10) as *mut u8).write(kinds | 4);
        if from != 0 {
            std::ptr::copy_nonoverlapping(from as *const u8, at as *mut u8, len as usize);
        }
        Some(at)
    }
}

extern "system" fn created(object: usize, init: *const Init) -> u64 {
    // SAFETY: the engine's own call.
    let ours = STATE.get().and_then(|s| unsafe { constants_memory(s.base, object, init) }).map(|at| [0, 0, at]);
    let init = ours.as_ref().map_or(init, std::ptr::from_ref);
    let result = original!(O_CREATE, fn(usize, *const Init) -> u64, object, init);
    if result & 0xff != 0 {
        // SAFETY: the buffer the engine has just made.
        listening("a buffer's creation", |s| unsafe { s.buffers.created(object) });
    }
    result
}

/// The engine's unlock takes the lock alone. Ours is told as well where it was called from, and what its caller has in rbx (`written.rs`).
#[unsafe(naked)]
extern "system" fn unlocked(lock: usize) -> u64 {
    core::arch::naked_asm!("mov rdx, [rsp]", "mov r8, rbx", "jmp {to}", to = sym unlocked_from)
}

extern "system" fn unlocked_from(lock: usize, back: usize, rbx: usize) -> u64 {
    // SAFETY: the engine's lock, still open; the title lies where it is.
    listening("an unlock", |s| unsafe { s.buffers.unlocked(lock, written::bytes(s.base, back, rbx)) });
    original!(O_UNLOCK, fn(usize) -> u64, lock)
}

extern "system" fn released(object: usize) -> u64 {
    listening("a buffer's end", |s| s.buffers.released(object));
    original!(O_RELEASE, fn(usize) -> u64, object)
}

/// The engine gives a single view's place back to its pool: later ([`super::given_back`]).
extern "system" fn view_given_back(record: u64) -> u64 {
    // SAFETY: a call of the engine's, which is done with the place.
    listening("a view's place that is given back", |s| unsafe { s.given_back.give(s.r.views.now(), record) });
    0
}

/// Streamed memory goes back to the pager.
pub(super) fn streamed_out(address: usize, bytes: usize) {
    listening("streamed memory's end", |s| s.buffers.streamed_out(address as u64, bytes as u64));
}

/// The engine fills the vertices of a mesh it changes (a car's dents, say) in three functions, and without a lock. The mesh keeps its copy of now at
/// +32, and that its vertex buffer at +32.
fn vertices(as_it_was: &AtomicUsize, mesh: usize, b: u64, c: u64, d: u64) -> u64 {
    // SAFETY: what the detour left there: the engine's function, which takes no more than these.
    let original = unsafe { std::mem::transmute::<usize, extern "system" fn(usize, u64, u64, u64) -> u64>(as_it_was.load(Acquire)) };
    let result = original(mesh, b, c, d);
    listening("a mesh's vertices", |s| {
        // SAFETY: the engine's mesh, with a copy and a buffer or without, which lives through its call.
        unsafe {
            let copy = get::<usize>(mesh + 32);
            let buffer = if copy == 0 { 0 } else { get::<usize>(copy + 32) };
            if buffer != 0 {
                s.buffers.filled(buffer);
            }
        }
    });
    result
}
extern "system" fn vertices_dented(mesh: usize, b: u64, c: u64, d: u64) -> u64 {
    vertices(&O_VERTICES_DENTED, mesh, b, c, d)
}
extern "system" fn vertices_edited(mesh: usize, b: u64, c: u64, d: u64) -> u64 {
    vertices(&O_VERTICES_EDITED, mesh, b, c, d)
}
extern "system" fn vertices_mixed(mesh: usize, b: u64, c: u64, d: u64) -> u64 {
    vertices(&O_VERTICES_MIXED, mesh, b, c, d)
}

/// The video player has a new picture: its planes lie at the addresses of their textures, in one of three sets. (All the engine does here is to
/// write the processor's cache back.)
extern "system" fn video_decoded(player: usize) {
    /// In the player: whether it does without textures, what it is doing, which set it has filled, and the sets: five planes each, an address
    /// and whether there is one.
    const NO_TEXTURES: usize = 408;
    const STATE: usize = 452;
    const PLAYS: u8 = 9;
    const SET: usize = 108;
    const SETS: usize = 112;
    listening("a video's picture", |s| {
        // SAFETY: the engine's player, which lives through its call.
        unsafe {
            let set = get::<u32>(player + SET) as usize;
            if get::<u8>(player + NO_TEXTURES) != 0 || get::<u8>(player + STATE) != PLAYS || set >= 3 {
                return;
            }
            for plane in 0..5 {
                let at = player + SETS + 80 * set + 16 * plane;
                let (address, there) = (get::<u64>(at), get::<u32>(at + 8));
                if there != 0 && address != 0 {
                    s.device.files().memory_written(address);
                }
            }
        }
    });
}

/// Query `i` of `q` ends.
extern "system" fn query_ends(ctx: usize, q: usize, i: u32) {
    // SAFETY: a query object of the engine's.
    let time = unsafe { get::<u8>(q + 0x3a) } == 2;
    // SAFETY: a call of the engine's: its context, which this thread has.
    with(ctx, false, "a query's end", |r| unsafe {
        if time {
            r.end_time(q, i);
        } else {
            r.end_query(q, i);
        }
    });
}

/// The frame is over: the engine has it shown.
extern "system" fn frame_ends() -> u64 {
    listening("the frame's end", |s| {
        let ctx = s.frame_end.context();
        // SAFETY: the engine's thread at the end of its frame, with the context it goes on to use itself.
        with(ctx, false, "the frame's end", |r| unsafe {
            r.rows_in_place();
            if super::listing::on() {
                super::listing::lay("-buffers.txt".into(), s.buffers.all().into_bytes());
                if labels::on() {
                    super::listing::lay("-labels.txt".into(), labels::text(s.base).into_bytes());
                }
            }
            s.sheets.lock().unwrap_or_else(|e| e.into_inner()).frame(r);
            s.beds.lock().unwrap_or_else(|e| e.into_inner()).frame(r);
        });
        s.r.frame();
        super::dlss::retire_idle();
        super::frames::ends(s.r.counts.draws.load(Relaxed));
        super::many::OURS.frame(s.r.counts.dispatches.load(Relaxed));
        super::lead::ended();
        s.r.views.settle();
        // SAFETY: the engine's image, with its pool, and records it gave back.
        unsafe {
            s.given_back.frame(s.r.views.now(), |record| {
                if let Some(place) = s.place(record as usize) {
                    s.r.views.given_back(place, record);
                }
            });
        }
        // SAFETY: the engine's image, which is past the end of a frame.
        unsafe { s.left.look() };
        if let Some(line) = clock::frame() {
            tracing::info!("PC renderer: {line}");
        }
        super::work::frame();
        super::alike::frame(&s.r.space);
        s.forgotten();
        let mut parts = s.report.parts(s.frame_end.says(), s.spreads).peekable();
        if parts.peek().is_some() {
            let began = std::time::Instant::now();
            parts.for_each(|part| s.say(part));
            super::slow::spent(super::slow::On::Report, began.elapsed());
        }
    });
    original!(O_FRAME_END, fn() -> u64,)
}

impl State {
    /// For the check of [`super::cached`]: now and then, what lay in the memory for frames and the engine did not say it is done with.
    fn forgotten(&self) {
        const OFTEN: u64 = 300;
        const LATER: u64 = 12;
        let Some(c) = self.r.space.cached().filter(|c| c.watched()) else { return };
        match self.r.ends.all() % OFTEN {
            0 => c.look(),
            LATER => {
                let mut all = c.forgotten();
                let bytes: usize = all.iter().map(|(_, len)| len).sum();
                all.sort_by_key(|(_, len)| std::cmp::Reverse(*len));
                // SAFETY: the engine's image.
                let most: Vec<_> = all.iter().take(24).map(|(at, len)| unsafe { format!("{} +{len:#x}", self.stock.name(*at)) }).collect();
                tracing::info!("PC renderer: pages of the frames' data that nobody touched for {LATER} frames and the engine did not say it is done with: {} KiB in {} stretches: {}", bytes >> 10, all.len(), most.join("; "));
            }
            _ => {}
        }
    }

    /// One of the [`Report::PARTS`] parts of the log's lines, in their order.
    fn say(&self, part: usize) {
        let r = &self.r;
        let ours = |line: String| tracing::info!("PC renderer: {line}");
        let other = |line: Option<String>| line.into_iter().for_each(|line| tracing::info!("{line}"));
        match part {
            0 => ours(r.line()),
            1 => ours(r.kept.line()),
            2 => ours(r.space.line()),
            3 => ours(r.textures.line()),
            4 => ours(r.views.line()),
            5 => ours(r.programs.line()),
            6 => ours(r.rays.line()),
            7 => ours(self.buffers.line()),
            8 => ours(self.lists.line()),
            9 => ours(self.screen.line()),
            10 => ours(self.given_back.line()),
            11 => ours(r.views.files.line()),
            // SAFETY: the engine's image.
            12 => ours(unsafe { self.pool.line(self.base) }),
            13 => ours(self.device.line()),
            // SAFETY: as above.
            14 => ours(unsafe { self.left.line() }),
            // SAFETY: as above.
            15 => ours(unsafe { self.stock.line() }),
            16 => ours(self.turns.line()),
            17 => other(crate::system::line()),
            18 => other(crate::system::others()),
            19 => other(crate::engine::order::line()),
            20 => other(crate::engine::bones::line()),
            21 => other(crate::engine::object_room::line()),
            22 => other(super::reflex::line()),
            23 => other(super::antilag::line()),
            24 => other(super::lead::line()),
            25 => other(super::tick::line()),
            26 => other(super::warp::line()),
            27 => other(super::streamline::line()),
            28 => crate::engine::jobs::lines().into_iter().chain(crate::engine::waits::lines()).for_each(|line| tracing::info!("{line}")),
            29 => super::work::line().into_iter().for_each(ours),
            30 => clock::running().filter(|_| clock::wanted() > 0).into_iter().for_each(|clock| ours(clock.line())),
            31 => self.say_unsaid(),
            32 => super::strangers::watch(),
            // (Libraries of drivers and overlays load long after the start.)
            33 => {
                if let Some(who) = clancy_native_loader::take_back_the_reports() {
                    tracing::info!("crashes were reported to {who}: they are written to crashes.log again");
                }
            }
            _ => {
                let contexts = self.contexts.read().unwrap_or_else(|e| e.into_inner()).len();
                let panics = self.panics.load(Relaxed);
                tracing::info!("PC renderer: {}; {contexts} contexts, {panics} panics; {}", self.frame_end.line(), r.ends.line());
            }
        }
    }

    fn say_unsaid(&self) {
        if let Some(c) = self.r.space.cached().filter(|c| c.watched()) {
            let last = std::mem::take(&mut *self.unsaid.lock().unwrap_or_else(|e| e.into_inner()));
            tracing::info!("PC renderer: when the frame heaps last turned, the engine had not said it is done with {last}");
            let who: Vec<_> = c.who().iter().map(|(by, n, bytes)| format!("+{by:#x} {n}x {} KiB", bytes >> 10)).collect();
            tracing::info!("PC renderer: who said it is done with memory since the last line: {}", who.join(", "));
        }
    }
}

/// Functions of the engine's: where, how it begins, what stands in its place, where the way to it as it was is kept.
macro_rules! table {
    ($($rva:literal $entry:ident $by:ident $($original:ident)?;)*) => {
        vec![$(Hook { name: stringify!($by), rva: $rva, entry: $entry, by: $by as *const () as usize, original: table!(@ $($original)?) }),*]
    };
    (@ $original:ident) => { Some(&$original) };
    (@) => { None };
}

#[path = "hooks_rays.rs"]
pub(super) mod rays;

// ---------------------------------------------------------------------------
// The table.
// ---------------------------------------------------------------------------

/// The first whole instructions of the engine's functions: what they save, and the room they make.
mod entry {
    pub(super) const R15_R14_R13: &[u8] = &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55];
    pub(super) const R15_R14_R12: &[u8] = &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54];
    pub(super) const R15_R14_RSI: &[u8] = &[0x41, 0x57, 0x41, 0x56, 0x56];
    pub(super) const R14_RSI_RDI_RBX: &[u8] = &[0x41, 0x56, 0x56, 0x57, 0x53];
    pub(super) const RBP_R15_R14: &[u8] = &[0x55, 0x41, 0x57, 0x41, 0x56];
    pub(super) const RSI_RDI_RBX_30: &[u8] = &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30];
    pub(super) const RSI_RDI_RBX_20: &[u8] = &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20];
    pub(super) const RSI_RDI_RBP_RBX_28: &[u8] = &[0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28];
    pub(super) const RSI_RDI_38: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38];
    pub(super) const RSI_RDI_28: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28];
    pub(super) const RSI_RBX_28: &[u8] = &[0x56, 0x53, 0x48, 0x83, 0xEC, 0x28];
    pub(super) const RSI_20: &[u8] = &[0x56, 0x48, 0x83, 0xEC, 0x20];
    pub(super) const RSI_30: &[u8] = &[0x56, 0x48, 0x83, 0xEC, 0x30];
    pub(super) const RSI_40: &[u8] = &[0x56, 0x48, 0x83, 0xEC, 0x40];
    pub(super) const RSI_50: &[u8] = &[0x56, 0x48, 0x83, 0xEC, 0x50];
    /// The barriers' count is compared with none.
    pub(super) const COUNT: &[u8] = &[0x83, 0xB9, 0xA0, 0xB1, 0x01, 0x00, 0x00];
    pub(super) const VIEW: &[u8] = &[0x48, 0x83, 0xEC, 0x28, 0x49, 0x89, 0xC9];
    /// `r8` (what is shown) is compared with nothing; before that, for constants, `rax` is where its record's address stands.
    pub(super) const ENTRY: &[u8] = &[0x48, 0x83, 0xEC, 0x28, 0x4D, 0x85, 0xC0];
    pub(super) const ENTRY_CONSTANTS: &[u8] = &[0x48, 0x83, 0xEC, 0x28, 0x49, 0x8D, 0x40, 0x38, 0x4D, 0x85, 0xC0];
    /// The context is taken from the interface, and the jump to where the room is taken.
    pub(super) const ROOM: &[u8] = &[0x48, 0x8B, 0x49, 0x08, 0xE9, 0x37, 0xE6, 0x90, 0x02];
    pub(super) const ROOM_ASYNC: &[u8] = &[0x48, 0x8B, 0x49, 0x08, 0xE9, 0xE7, 0x02, 0x9A, 0x02];
    pub(super) const UNLOCK: &[u8] = &[0x49, 0x89, 0xC8, 0x48, 0x8B, 0x49, 0x10];
    /// The last byte's address, and the first one's line.
    pub(super) const COUNTS: &[u8] = &[0x48, 0xFF, 0x05, 0xE9, 0xF1, 0x58, 0x06, 0xC3];
    pub(super) const FRAME_DONE: &[u8] = &[0x48, 0x83, 0xEC, 0x28, 0x8B, 0x15, 0xEE, 0x60, 0x13, 0x05];
    pub(super) const WRITE_BACK: &[u8] = &[0x48, 0x8D, 0x44, 0x0A, 0xFF, 0x48, 0x83, 0xE1, 0xC0];
    /// The third argument goes into `r9d`, the place for a comparison into `r8`.
    pub(super) const AWAIT: &[u8] = &[0x48, 0x83, 0xEC, 0x48, 0x45, 0x89, 0xC1, 0x4C, 0x8D, 0x44, 0x24, 0x28];
    /// `rax` is the record's distance from the pool's first.
    pub(super) const GIVE_BACK: &[u8] = &[0x48, 0x89, 0xC8, 0x48, 0x2B, 0x05, 0x5E, 0x6F, 0x63, 0x02];
    /// The second argument goes into `eax`.
    pub(super) const HEAP_ROOM: &[u8] = &[0x48, 0x83, 0xEC, 0x28, 0x89, 0xD0];
    /// `dl` is compared with nothing.
    pub(super) const WHICH_HEAP: &[u8] = &[0x48, 0x83, 0xEC, 0x28, 0x84, 0xD2];
    /// `eax` is four times the argument.
    pub(super) const FLAGS: &[u8] = &[0x8D, 0x04, 0x8D, 0x00, 0x00, 0x00, 0x00];
}

/// One function of the engine's: where it is, how it begins, what stands in its place, and where to keep the way to it as it was (`None`: it is
/// gone for good).
struct Hook {
    name: &'static str,
    rva: usize,
    entry: &'static [u8],
    by: usize,
    original: Option<&'static AtomicUsize>,
}

fn hooks() -> Vec<Hook> {
    use entry::*;
    let mut all = table! {
        0xB_FA70 R15_R14_R13 draw;
        0x27_4750 R15_R14_R13 draw_one;
        0x248_CE00 R15_R14_R13 draw_indexed;
        0x555_E640 R14_RSI_RDI_RBX draw_mesh;
        0x248_D000 R15_R14_R13 draw_from;
        0x248_D350 R15_R14_R13 draw_indexed_from;
        0x4E3_3E10 R15_R14_R13 draw_mesh_from;
        0x248_D1B0 R15_R14_R12 draw_at;
        0x248_D500 R15_R14_R12 draw_indexed_at;
        0x555_E800 R15_R14_R12 draw_mesh_at;
        0x5_6A20 R15_R14_R13 dispatch;
        0x248_CA90 R15_R14_R13 dispatch_from;
        0x248_CBE0 R15_R14_R13 dispatch_at;
        0x13_E340 R15_R14_R12 async_dispatch;
        0x9_4360 R15_R14_RSI async_dispatch_from;
        0x248_CD20 R14_RSI_RDI_RBX async_dispatch_at;
        0x4F_4210 R15_R14_R13 copy;
        0x97_9650 RSI_RDI_RBX_30 copy_item;
        0x50A_5EB0 R15_R14_R13 clear;
        0x4F5_5040 RSI_RDI_RBX_20 query_begins;
        0x248_4330 R15_R14_R12 queries_resolved;
        0x156_0960 RSI_30 caches_flushed;
        0x5_7130 RSI_50 segment_queries_end;
        0x5_70C0 RSI_50 segment_queries_begin;
        0x248_C140 RSI_20 nothing;
        0x248_C1B0 RSI_RDI_38 nothing;
        0x248_C230 R14_RSI_RDI_RBX nothing;
        0x247_4F80 R14_RSI_RDI_RBX nothing;
        0x4E3_4020 COUNT flush;
        0x3_20E0 RSI_20 flush;
        0x4DA_61A0 COUNT async_flush;
        0x4DA_61B0 RSI_20 async_flush;

        0x5_7300 R15_R14_RSI segment_ends O_SEGMENT;
        0x4DA_9FC0 RSI_RBX_28 frame_segment_ends O_FRAME_SEGMENT;
        0x504_03A0 RSI_RDI_28 list_splits O_SPLIT;
        0x6C_6630 RSI_RDI_28 label O_LABEL;
        0x4ED_4670 RSI_RDI_28 label_word O_LABEL_WORD;
        0x248_4AD0 RSI_RDI_RBX_30 wait O_WAIT;
        0x9_4460 R15_R14_RSI async_segment_ends O_ASYNC_SEGMENT;
        0x4FB_3B70 RSI_30 async_ends O_ASYNC_ENDS;
        0x7D_2150 RSI_RDI_28 async_label O_ASYNC_LABEL;
        0x248_FFD0 RSI_RDI_RBX_30 async_label_word O_ASYNC_LABEL_WORD;
        0x248_FF40 RSI_RDI_RBX_30 async_wait O_ASYNC_WAIT;

        0x4DB_D700 R15_R14_R13 first_use O_FIRST_USE;
        0x4EC_C830 VIEW view O_VIEW;
        0x4FD_2B50 ENTRY table_view O_TABLE_VIEW;
        0x4FD_2C60 ENTRY table_unordered O_TABLE_UNORDERED;
        0x4FD_2BF0 ENTRY_CONSTANTS table_constants O_TABLE_CONSTANTS;
        0x4E3_1BB0 R14_RSI_RDI_RBX table_bytes O_TABLE_BYTES;
        0x5C5_FF00 R15_R14_RSI frames_laid_out O_FRAMES_LAID_OUT;
        0x247_AC20 RSI_RDI_RBX_20 arena O_ARENA;
        0x4E4_B670 WRITE_BACK written_back;
        0xCC_8170 R15_R14_R13 frames_shared_out O_FRAMES_SHARED_OUT;
        0x4E3_19C0 HEAP_ROOM heap_room O_HEAP_ROOM;
        0x49B0 R15_R14_RSI page O_PAGE;
        0x3_1B90 R15_R14_RSI async_page O_ASYNC_PAGE;
        0x249_0DA0 ROOM room;
        0x249_2130 ROOM_ASYNC async_room;
        0xF_9F00 R15_R14_R12 material_room O_MATERIAL;
        0x6_DC20 R15_R14_RSI created O_CREATE;
        0x4E8_ABE0 UNLOCK unlocked O_UNLOCK;
        0x4FA_FDB0 RSI_40 released O_RELEASE;
        0x9B_1CC0 R15_R14_R13 vertices_dented O_VERTICES_DENTED;
        0xF8_33E0 R15_R14_R13 vertices_edited O_VERTICES_EDITED;
        0x336_1680 R15_R14_R13 vertices_mixed O_VERTICES_MIXED;
        0x532_F140 RSI_RDI_RBX_20 video_decoded;
        0x4FB_0580 GIVE_BACK view_given_back;
        0x248_2AE0 RSI_RDI_RBP_RBX_28 query_ends;
        0x30_2810 COUNTS counts;
        0x267_8250 FRAME_DONE frame_done;
        0x4FB_0A90 AWAIT queue_awaited;
        0x248_46D0 R15_R14_R13 frame_ends O_FRAME_END;
    };
    all.push(Hook { name: "take", rva: rva::TAKE, entry: R14_RSI_RDI_RBX, by: take as *const () as usize, original: Some(&O_TAKE) });
    all.push(Hook { name: "async_take", rva: rva::TAKE_ASYNC, entry: R14_RSI_RDI_RBX, by: async_take as *const () as usize, original: Some(&O_ASYNC_TAKE) });
    all.extend(rays::hooks());
    all
}

/// Where the functions are, how they begin, and whether they still run (behind their hook), from the lowest on.
#[cfg(test)]
pub(super) fn places() -> Vec<(usize, &'static [u8], bool)> {
    let mut all: Vec<_> = hooks().iter().map(|h| (h.rva, h.entry, h.original.is_some())).collect();
    all.sort_unstable();
    all
}

/// Puts everything in place. On an error the engine is not fit to run: it must not be started.
///
/// # Safety
/// The image at `base` is the build the table is for ([`crate::title::BUILD`]), mapped for good, and none of its code runs yet.
pub(super) unsafe fn install(base: usize, r: Arc<Renderer>, lists: Arc<Submission>, screen: Arc<Screen>, device: &'static Device) -> Result<(), String> {
    let table = hooks();
    if let Some(h) = table.iter().find(|h| {
        // SAFETY: mapped code of the image.
        let there = unsafe { std::slice::from_raw_parts((base + h.rva) as *const u8, h.entry.len()) };
        there != h.entry
    }) {
        return Err(format!("the engine's function for {} at {:#x} does not begin as it should (another change of it?)", h.name, h.rva));
    }
    let moved = |address, len| listening("a buffer's views", |s| s.r.views.moved(address, len));
    let buffers = Buffers::new(r.space.clone(), Box::new(|record| listening("constants' record", |s| s.view(record, 0))), Box::new(moved));
    let state = State { base, r, lists, screen, device, buffers, pool: Pool::default(), left: Left::new(base), given_back: GivenBack::new(base + rva::VIEW_POOL), stock: Stock::new(base), turns: Turns::new(base), contexts: RwLock::default(), frame_end: FrameEnd::new(), unsaid: Mutex::default(), sheets: Mutex::default(), beds: Mutex::default(), panics: AtomicU64::new(0), report: Report::default(), spreads: super::stays_on("CLANCY_NATIVE_REPORT_SPREAD") };
    if STATE.set(state).is_err() {
        return Err("the PC renderer is installed already".into());
    }
    for h in &table {
        // SAFETY: the caller's; the entries were just compared, and are whole instructions without branches or operands relative to them.
        unsafe {
            match h.original {
                Some(o) => clancy_native_loader::detour(base + h.rva, h.entry, &[], h.by, o),
                None => clancy_native_loader::replace(base + h.rva, h.entry, h.by),
            }
        }
        .map_err(|e| format!("the engine's function for {} at {:#x}: {e}", h.name, h.rva))?;
    }
    // SAFETY: the caller's.
    unsafe {
        for (at, was) in place::HEAPS_TURN_CALLS {
            clancy_native_loader::call_site(base + at, &was, heaps_turn as *const () as usize).map_err(|e| format!("the turn of the frame heaps: {e}"))?;
        }
        clancy_native_loader::call_site(base + place::DESCRIBE_DRAW_CALLED, &place::DESCRIBE_DRAW_CALL, draw_described as *const () as usize)
            .map_err(|e| format!("the description of a draw: {e}"))?;
        rays::install(base)?;
        on256::install(base)?;
        super::rows_asked::install(base);
    }
    tracing::info!("PC renderer: {} functions of the engine's are replaced or watched", table.len());
    Ok(())
}
