//! Dispatches beside the drawing, with more recording threads than the engine was built with.
//!
//! The engine can record some of a frame's dispatches into lists for queues of their own, and the card does them while it draws. Each of its recording
//! threads has a second context for such lists. It numbers its contexts by the bits of one word, twelve of them: with the render thread's and one for
//! each of eight threads three are left.
//!
//! So those are lent. A job that records such lists is only taken by a thread that gets one with it ([`super::order`]), and before the thread takes its
//! next job it gives that back ([`Beside::lend`], [`Beside::take_back`]). Which jobs need one goes by the function that records them and by the kinds of work
//! that may go there ([`Beside::needs`]): of most it is known what they use it for, and any other is taken for one that cannot do without. That matters: with
//! only such jobs left and all contexts lent a thread has nothing to do, and the lighting alone is a sixth of a frame's recording.
//!
//! **In whose turn the lists are sent.** The engine sends them in the order of the frame's jobs, whichever is recorded first. Its sender has a place for
//! each of 64 jobs, with what the job left there before its turn came, and whether it is done. A job has the place of the one 64 before it, and a thread
//! that needs it waits until that one is done. With the longest job first that would be the rule: it stands among the last of a frame, and a frame in the
//! city has 78. So the three functions that find a place by a job's number are replaced by the same over [`COUNT`] places of ours. What is in a place, what
//! the engine's other code does with it and the order of the lists are as they were.
//!
//! The turn waits for every job, also for those that record none of these lists: a thread says so for its second context when the job is done. Without
//! one nobody would, so the thread says it itself then ([`Beside::nothing`]). Not before: a job that only draws may leave a mark the dispatches wait for,
//! or be the last that waits for one of theirs, and either is kept in its place.
//!
//! **Which work.** The engine tells sixteen kinds apart, and asks wherever it has some of one whether that may go beside the drawing. `CLANCY_NATIVE_BESIDE` says
//! which may ([`asked`]). All that ask about one frame have to get the same answer, or somebody waits for a mark nobody leaves; so what may changes between
//! two frames only, where the engine takes it over itself ([`handed_over`]). Not all of them are worth it: a job that needs one of the few contexts may have
//! to wait, and with it a thread; so unless told otherwise only those go that made frames shorter wherever that was measured.
//!
//! Work without a kind of its own is recorded by functions the engine has in tables, so that nobody can say which jobs come there. In a job without a second
//! context it stays with the drawing ([`general_beside`]).
use std::arch::x86_64::cmpxchg16b;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Mutex, Once, OnceLock, PoisonError};

use clancy_native_game::mips::CallSite;
use clancy_native_game::subrender::{self, Site};

/// How many places: more than a frame has jobs.
pub(super) const COUNT: usize = 256;

/// No queue chosen, in a place or in a mark.
const NONE: u8 = 0xFF;

/// A place's state (the byte at bit 32): the job has the turn; it is done and its last lists are to be sent; it is done and there are none.
const TURN: u8 = 1;
const DONE: u8 = 2;
const DONE_EMPTY: u8 = DONE | TURN;

/// A job's place, as the engine lays it out.
#[repr(C, align(32))]
struct Place {
    /// From the lowest bit: the number of the job that has it (32 bits), its state (8), the queue its lists go to (8), and who waits for the place (8, nobody
    /// here). The upper half: what the job left to send, the last first.
    word: UnsafeCell<u128>,
    /// The marks (fences in memory) whose first work the job has, and those whose last it has: the works between them go to one queue.
    first: UnsafeCell<usize>,
    last: UnsafeCell<usize>,
}

// SAFETY: the words are only read and written whole, by one instruction; the marks only by the thread that records the job or passes the turn on.
unsafe impl Sync for Place {}

static PLACES: [Place; COUNT] = [const { Place { word: UnsafeCell::new(0), first: UnsafeCell::new(0), last: UnsafeCell::new(0) } }; COUNT];

/// The sender's functions that stay the engine's.
struct Sender {
    /// `(sender) -> queue`: the one used longest ago.
    pick: extern "system" fn(usize) -> u8,
    /// `(sender, queue, all, list, until)`: sends what was left, the oldest first, up to and without `until`; `all`: the last of them too.
    send: extern "system" fn(usize, u8, u8, usize, usize),
    /// `(sender, queue)`: no mark is on the queue any more.
    unused: extern "system" fn(usize, u8),
}

/// What the engine has for it, once it is set up.
pub(super) struct Beside {
    pub(super) table: &'static subrender::Beside,
    base: usize,
    /// Where its switch for all of it is, its two words of the kinds of work that may (for the frame that is prepared, then for the one that is recorded),
    /// and its pointer to the sender.
    switch: usize,
    kinds_at: usize,
    sender_at: usize,
    sender: Sender,
    places: &'static [Place],
    /// How many contexts there are to lend, how many the engine was asked for so far, and those nobody has.
    contexts: u32,
    asked: AtomicU32,
    free: Mutex<Vec<usize>>,
    /// The kinds of work that may; with several of these each has its stretch of frames ([`Self::stretch_ends`]).
    may: Vec<u32>,
    turn: AtomicUsize,
}

static BESIDE: OnceLock<Beside> = OnceLock::new();

/// How often general work would have gone beside the drawing in a job without a second context ([`general_beside`]).
static STAYED: AtomicU32 = AtomicU32::new(0);

/// `None`: every recording thread has a second context of its own, or none does.
pub(super) fn get() -> Option<&'static Beside> {
    BESIDE.get()
}

/// The same for the functions in place of the engine's, which only run once it is set. Were it not, that is said once: they are asked many times a frame.
fn installed() -> Option<&'static Beside> {
    static SAID: Once = Once::new();
    let b = BESIDE.get();
    if b.is_none() {
        SAID.call_once(|| tracing::warn!("the engine: asked about dispatches beside the drawing before that was set up"));
    }
    b
}

/// What `CLANCY_NATIVE_BESIDE` asks for: `on` for `all` the engine would have, or kinds of work, a bit each (hexadecimal). Several of these with a `+` in between take
/// turns, a stretch between two reports of the renderer's each: so one run says what each is worth. `None`: nothing goes beside the drawing.
pub(super) fn asked(said: &str, all: u32) -> Option<Vec<u32>> {
    let of = |one: &str| match one.trim() {
        "on" => Some(all),
        kinds => u32::from_str_radix(kinds.trim_start_matches("0x"), 16).ok().map(|k| k & all),
    };
    match said.trim().to_ascii_lowercase().as_str() {
        "0" | "off" | "" => None,
        some => some.split('+').map(of).collect(),
    }
}

/// How many second contexts there can be beside the render thread's and one for each of `threads` recording threads.
fn left(contexts: usize, threads: usize) -> u32 {
    contexts.saturating_sub(1 + threads).min(threads) as u32
}

/// The function a call of the engine's goes to.
pub(super) fn goes_to(base: usize, call: &CallSite) -> usize {
    let [_, to @ ..] = call.bytes;
    (base + call.rva + 5).wrapping_add_signed(i32::from_le_bytes(to) as isize)
}

unsafe fn get_at<T: Copy>(at: usize) -> T {
    // SAFETY: the caller's.
    unsafe { (at as *const T).read_volatile() }
}

unsafe fn put_at<T>(at: usize, value: T) {
    // SAFETY: the caller's.
    unsafe { (at as *mut T).write_volatile(value) }
}

impl Beside {
    pub(super) fn contexts(&self) -> u32 {
        self.contexts
    }

    pub(super) fn free(&self) -> u32 {
        self.free.lock().unwrap_or_else(PoisonError::into_inner).len() as u32
    }

    /// The engine's own switch for all of it: off if a context could not be made ([`make`]). Then no job needs one.
    pub(super) fn on(&self) -> bool {
        // SAFETY: the engine's byte.
        unsafe { get_at::<u8>(self.switch) & 1 != 0 }
    }

    /// The kinds of work that may go beside the drawing now.
    pub(super) fn may(&self) -> u32 {
        self.may[self.turn.load(Relaxed) % self.may.len()]
    }

    /// The next of several choices has its turn, from the next frame on that is handed over.
    pub(super) fn stretch_ends(&self) {
        self.turn.fetch_add(1, Relaxed);
    }

    /// How often work stayed with the drawing that could have gone beside it, for want of a context, since somebody asked.
    pub(super) fn stayed(&self) -> u32 {
        STAYED.swap(0, Relaxed)
    }

    /// The function that records a job, from the program's beginning. `record`: what the engine queues it with.
    ///
    /// # Safety
    /// A record of the engine's.
    pub(super) unsafe fn function(&self, record: usize) -> usize {
        // SAFETY: the caller's.
        unsafe { get_at::<usize>(record + self.table.record) }.wrapping_sub(self.base)
    }

    /// The kinds of work that may go beside the drawing in the frame that is recorded or in the one that is prepared: what the engine asks once a frame, while it
    /// prepares it, it answered for one of these.
    fn in_use(&self) -> u32 {
        // SAFETY: the engine's words, which are written where a frame is handed over only.
        unsafe { get_at::<u32>(self.kinds_at) | get_at::<u32>(self.kinds_at + 4) }
    }

    /// Whether a job needs a second context. `record`: what the engine queues it with.
    ///
    /// # Safety
    /// A record of the engine's.
    pub(super) unsafe fn needs(&self, record: usize) -> bool {
        // SAFETY: the caller's.
        let job = unsafe { self.function(record) };
        let uses = self.table.uses;
        match uses.binary_search_by_key(&job, |u| u.0) {
            Ok(k) => uses[k].1 & self.in_use() != 0,
            Err(_) => self.table.drawing.binary_search(&job).is_err(),
        }
    }

    /// Lends the thread at `seat` a second context for the job it is about to take. `false`: there is none.
    ///
    /// # Safety
    /// `seat` is the calling thread's element of the engine's table of recording threads, which has none now.
    pub(super) unsafe fn lend(&self, seat: usize) -> bool {
        let Some(second) = self.free.lock().unwrap_or_else(PoisonError::into_inner).pop() else { return false };
        let t = self.table;
        // SAFETY: the caller's, and contexts of the engine's: nobody else has the second one now, and the thread is in no job.
        unsafe {
            let first = get_at::<usize>(seat + t.drawn_with);
            put_at(first + t.pair, second);
            put_at(second + t.pair, first);
            put_at(second + t.mark, get_at::<u32>(first + t.mark));
            put_at(seat + t.at, second);
        }
        true
    }

    /// Takes back what the thread at `seat` was lent, if it was.
    ///
    /// # Safety
    /// See [`Self::lend`]; its job is done.
    pub(super) unsafe fn take_back(&self, seat: usize) {
        let t = self.table;
        // SAFETY: as there.
        unsafe {
            let second = get_at::<usize>(seat + t.at);
            if second == 0 {
                return;
            }
            put_at(seat + t.at, 0usize);
            put_at(get_at::<usize>(seat + t.drawn_with) + t.pair, 0usize);
            put_at(second + t.pair, 0usize);
            self.free.lock().unwrap_or_else(PoisonError::into_inner).push(second);
        }
    }

    /// Job `number` of the frame was recorded without a second context: there are no lists of it.
    ///
    /// # Safety
    /// The calling thread recorded it just now, and nobody else speaks for it.
    pub(super) unsafe fn nothing(&self, number: u32) {
        // SAFETY: the engine's switch and its pointer to the sender; its own functions use the instruction.
        unsafe {
            let sender = get_at::<usize>(self.sender_at);
            if self.on() && sender != 0 && has_turn(find(self.places, number)) {
                pass_on(&self.sender, self.places, sender, number, NONE);
            }
        }
    }
}

/// A place's word, read whole (the instruction writes back what it found).
#[target_feature(enable = "cmpxchg16b")]
unsafe fn load(word: *mut u128) -> u128 {
    // SAFETY: a place's word, by the caller's word.
    unsafe { cmpxchg16b(word, 0, 0, SeqCst, SeqCst) }
}

fn free_word(number: u32, state: u8) -> u128 {
    u128::from(number) | u128::from(state) << 32 | u128::from(NONE) << 40
}

/// All places free for the next frame, the first with the turn.
fn free_all(places: &[Place]) {
    for (number, place) in (0u32..).zip(places) {
        // SAFETY: no job of the frame is there yet.
        unsafe {
            place.word.get().write(free_word(number, if number == 0 { TURN } else { 0 }));
            place.first.get().write(0);
            place.last.get().write(0);
        }
    }
}

/// The place of job `number`, once it is free for it.
///
/// # Safety
/// The processor has `cmpxchg16b`.
#[target_feature(enable = "cmpxchg16b")]
unsafe fn find(places: &[Place], number: u32) -> &Place {
    let place = &places[number as usize % places.len()];
    // SAFETY: a place's word.
    while unsafe { load(place.word.get()) } as u32 != number {
        // (A frame of more jobs than places: until the one that has it is done. The engine's event for this is not used.)
        std::thread::yield_now();
    }
    place
}

/// Job `number` has the turn and is done; `queue` is the one its lists went to ([`NONE`]: as its place says). Its place becomes free, and so do those of
/// the jobs behind it that are done, once what they left is sent. The first that is not done gets the turn.
///
/// # Safety
/// The calling thread speaks for job `number`, which has the turn, `sender` is the engine's object, and the processor has `cmpxchg16b`.
#[target_feature(enable = "cmpxchg16b")]
unsafe fn pass_on(engine: &Sender, places: &[Place], sender: usize, mut number: u32, mut queue: u8) {
    // SAFETY (the whole body): the sender's fields and the marks' as the engine's function reads and writes them, on the thread it would; a place's word is
    // changed whole.
    unsafe {
        let first_queue = ((sender + 0x8) as *const u8).read();
        let queues = ((sender + 0xC) as *const u32).read();
        // How many marks are on each queue.
        let marks = ((sender + 0x10) as *const *mut u32).read();
        loop {
            let place = &places[number as usize % places.len()];
            let word = place.word.get();
            let mut seen = load(word);
            // What of the job's list was sent.
            let mut sent = 0usize;
            loop {
                let state = (seen >> 32) as u8;
                let list = (seen >> 64) as usize;
                if state != 0 {
                    break;
                }
                if list != sent {
                    if queue == NONE {
                        queue = (engine.pick)(sender);
                    }
                    (engine.send)(sender, queue, 1, list, sent);
                    sent = list;
                }
                // The turn, with the queue; the list is taken.
                let turn = (seen & 0x00FF_0000_FFFF_FFFF) | u128::from(queue) << 40 | u128::from(TURN) << 32;
                let found = cmpxchg16b(word, seen, turn, SeqCst, SeqCst);
                if found == seen {
                    return;
                }
                seen = found;
            }
            let (state, list) = ((seen >> 32) as u8, (seen >> 64) as usize);
            let mut to = if queue == NONE { (seen >> 40) as u8 } else { queue };
            if list != sent {
                if to == NONE {
                    to = (engine.pick)(sender);
                }
                (engine.send)(sender, to, u8::from(state == DONE), list, sent);
            }
            if to != NONE {
                let on_it = marks.add(usize::from(to.wrapping_sub(first_queue)));
                let mut mark = place.first.get().read();
                while mark != 0 {
                    let queue_of = (mark + 0x30) as *mut u8;
                    if queue_of.read() == NONE {
                        queue_of.write(to);
                        on_it.write(on_it.read().wrapping_add(1));
                    }
                    mark = ((mark + 0x38) as *const usize).read();
                }
                if on_it.read() == 0 {
                    (engine.unused)(sender, to);
                }
            }
            place.first.get().write(0);
            let mut mark = place.last.get().read();
            while mark != 0 {
                let queue_of = (mark + 0x30) as *mut u8;
                let was = queue_of.read();
                let k = u32::from(was).wrapping_sub(u32::from(first_queue));
                if k < queues {
                    let on_it = marks.add(k as usize);
                    on_it.write(on_it.read().wrapping_sub(1));
                    if on_it.read() == 0 {
                        (engine.unused)(sender, was);
                    }
                }
                let next = ((mark + 0x40) as *const usize).read();
                queue_of.write(NONE);
                ((mark + 0x38) as *mut [usize; 2]).write([0; 2]);
                mark = next;
            }
            place.last.get().write(0);
            let free = free_word(number.wrapping_add(places.len() as u32), 0);
            loop {
                let found = cmpxchg16b(word, seen, free, SeqCst, SeqCst);
                if found == seen {
                    break;
                }
                seen = found;
            }
            number = number.wrapping_add(1);
            queue = NONE;
        }
    }
}

/// Whether the job at `place`, which leaves nothing to send, has the turn; else its place says from now on that it is done, and the turn passes it.
///
/// # Safety
/// The processor has `cmpxchg16b`.
#[target_feature(enable = "cmpxchg16b")]
unsafe fn has_turn(place: &Place) -> bool {
    let word = place.word.get();
    // SAFETY (both): a place's word, changed whole.
    let mut seen = unsafe { load(word) };
    loop {
        if (seen >> 32) as u8 != 0 {
            return true;
        }
        let found = unsafe { cmpxchg16b(word, seen, seen | u128::from(DONE_EMPTY) << 32, SeqCst, SeqCst) };
        if found == seen {
            return false;
        }
        seen = found;
    }
}

/// In place of the engine's `(sender, number) -> place`.
extern "system" fn place_of(_sender: usize, number: u32) -> usize {
    // SAFETY: the engine's own function uses the instruction.
    unsafe { find(&PLACES, number) }.word.get() as usize
}

/// In place of the engine's `(sender, number, queue)`.
extern "system" fn turn_passed(sender: usize, number: u32, queue: u8) {
    let Some(b) = installed() else { return };
    // SAFETY: the engine calls it on the thread that has the turn.
    unsafe { pass_on(&b.sender, &PLACES, sender, number, queue) };
}

/// In place of the engine's `(sender)`.
extern "system" fn frame_begins(_sender: usize) {
    free_all(&PLACES);
}

/// Behind the engine's call that takes over for the threads that record a frame what those that prepared it were told: what the next one's are.
fn handed_over(_: usize, _: usize) {
    if let Some(b) = BESIDE.get() {
        // SAFETY: the engine's word, which others only read.
        unsafe { put_at(b.kinds_at, b.may()) };
    }
}

/// In place of the engine's question whether the ray structures are built beside the drawing, where the pass that shoots the lighting's rays asks it. With a yes
/// that has its second context wait for them, even if its rays go with the first: a wait for nothing, and the job may have no second one then.
extern "system" fn structures_beside() -> u8 {
    // (No: nothing goes beside the drawing then.)
    let Some(b) = installed() else { return 0 };
    // SAFETY: two questions of the engine's, which take nothing: the one the call was to, and whether this pass's rays go there.
    let [structures, rays] =
        [goes_to(b.base, &b.table.structures), b.base + b.table.rays].map(|at| unsafe { std::mem::transmute::<usize, extern "system" fn() -> u8>(at) }());
    structures & rays
}

/// Whether the thread with this static block records a job without a second context.
///
/// # Safety
/// A block of the engine's.
unsafe fn has_none(table: &subrender::Beside, block: usize) -> bool {
    // SAFETY: the caller's.
    unsafe { get_at::<u8>(block + table.thread_flags) & table.records != 0 && get_at::<usize>(block + table.second) == 0 }
}

/// In place of the engine's question whether work without a kind of its own goes beside the drawing, where whoever asks records it into the thread's second
/// context with a yes: a job that nobody knows to do so has none ([`Beside::needs`]). (Not where the same is asked for the marks between such work and the
/// drawing. Those who draw leave one for it, or wait for its, by the same answer, and need no second context for that.)
extern "system" fn general_beside() -> u8 {
    let Some(b) = installed() else { return 0 };
    // SAFETY: the engine's function that the calls were to, which takes nothing.
    let goes = unsafe { std::mem::transmute::<usize, extern "system" fn() -> u8>(goes_to(b.base, &b.table.general[0])) }();
    let block = super::thread_block();
    // SAFETY: the calling thread's own.
    if goes != 0 && block != 0 && unsafe { has_none(b.table, block) } {
        STAYED.fetch_add(1, Relaxed);
        return 0;
    }
    goes
}

/// In place of the engine's call that makes a recording thread's second context, once for each before any of them runs. None gets one for good: as many as
/// there can be are made and kept to be lent.
extern "system" fn make(descriptor: usize) -> usize {
    let Some(b) = BESIDE.get() else { return 0 };
    if b.asked.fetch_add(1, Relaxed) >= b.contexts {
        return 0;
    }
    // SAFETY: the function the call was to, with its argument; then what it made, which nobody has yet.
    unsafe {
        let engines: extern "system" fn(usize) -> usize = std::mem::transmute(goes_to(b.base, &b.table.make));
        let second = engines(descriptor);
        if second == 0 {
            // (Then nothing is recorded into such lists; the threads do not run yet.)
            tracing::warn!("the engine: no context for dispatches beside the drawing: there are none");
            put_at(b.switch, 0u8);
            return 0;
        }
        let first = get_at::<usize>(second + b.table.pair);
        if first != 0 {
            put_at(first + b.table.pair, 0usize);
        }
        put_at(second + b.table.pair, 0usize);
        b.free.lock().unwrap_or_else(PoisonError::into_inner).push(second);
    }
    0
}

/// Check the whole group before changing any worker count or sender instruction.
pub(super) fn verify(base: usize, s: &subrender::Subrender, take: &CallSite) -> Result<(), String> {
    let t = &s.beside;
    let check = |rva, bytes: &[u8]| {
        if super::image::matches(base, rva, bytes) { Ok(()) } else { Err(format!("unexpected bytes at title+{rva:#x}")) }
    };
    for site in [&s.count, &s.context_slots, &s.async_compute, &t.without, &t.place, &t.pass_on, &t.frame_begins].into_iter().chain(t.checks) {
        check(site.rva, site.old)?;
    }
    for site in [take, &t.unlock, &t.make, &t.structures, &t.handed].into_iter().chain(t.general) {
        check(site.rva, &site.bytes)?;
    }
    Ok(())
}

/// The caller rolls back all writes on failure and publishes the sender only after committing the worker count.
///
/// # Safety
/// The engine's program is mapped at `base` and does not run yet.
pub(super) unsafe fn install(
    table: &'static subrender::Beside, base: usize, threads: usize, may: Vec<u32>, saved: &mut Vec<super::patch_pair::SavedPatch>,
) -> Result<Beside, String> {
    let contexts = left(table.contexts, threads);
    if contexts == 0 {
        return Err("no contexts are left for it".into());
    }
    if !std::is_x86_feature_detected!("cmpxchg16b") {
        return Err("the processor cannot change sixteen bytes at once".into());
    }
    // SAFETY: the functions at these places of this program (the table's).
    let sender = unsafe {
        Sender {
            pick: std::mem::transmute::<usize, extern "system" fn(usize) -> u8>(base + table.pick),
            send: std::mem::transmute::<usize, extern "system" fn(usize, u8, u8, usize, usize)>(base + table.send),
            unused: std::mem::transmute::<usize, extern "system" fn(usize, u8)>(base + table.unused),
        }
    };
    let mut remember = |rva, bytes: &[u8]| saved.push(super::patch_pair::SavedPatch { addr: base + rva, orig: bytes.to_vec() });
    let patch = |site: &Site, new: &[u8]| {
        // SAFETY: the bytes are compared, and the program does not run yet.
        unsafe { clancy_native_loader::patch(base + site.rva, site.old, new) }.map_err(|e| format!("at +{:#x}: {e}", site.rva))
    };
    let replace = |site: &Site, ours: usize| {
        // `jmp [rip]` and the address, over the function's first 14 bytes: nothing of it runs any more.
        let mut jump = vec![0xFF, 0x25, 0, 0, 0, 0];
        jump.extend((ours as u64).to_le_bytes());
        patch(site, &jump)
    };
    for (site, hook) in [
        (&table.place, place_of as *const () as usize),
        (&table.pass_on, turn_passed as *const () as usize),
        (&table.frame_begins, frame_begins as *const () as usize),
    ] {
        replace(site, hook)?;
        remember(site.rva, site.old);
    }
    let general = table.general.iter().map(|site| (site, general_beside as *const () as usize));
    for (site, ours) in [(&table.make, make as *const () as usize), (&table.structures, structures_beside as *const () as usize)].into_iter().chain(general) {
        // SAFETY: as above.
        unsafe { clancy_native_loader::call_site(base + site.rva, &site.bytes, ours) }.map_err(|e| format!("at +{:#x}: {e}", site.rva))?;
        remember(site.rva, &site.bytes);
    }
    // SAFETY: as above.
    unsafe { clancy_native_loader::call_after(base + table.handed.rva, &table.handed.bytes, handed_over, 0) }.map_err(|e| format!("at +{:#x}: {e}", table.handed.rva))?;
    remember(table.handed.rva, &table.handed.bytes);
    // `nop word [rax + rax]`: a thread without one is as good as any.
    patch(&table.without, &[0x66, 0x0F, 0x1F, 0x44, 0x00, 0x00])?;
    remember(table.without.rva, table.without.old);
    Ok(Beside {
        table,
        base,
        switch: base + table.switch,
        kinds_at: base + table.kinds,
        sender_at: base + table.sender,
        sender,
        places: &PLACES,
        contexts,
        asked: AtomicU32::new(0),
        free: Mutex::default(),
        may,
        turn: AtomicUsize::new(0),
    })
}

pub(super) fn publish(b: Beside) -> Result<(), String> {
    BESIDE.set(b).map_err(|_| "recording threads: sender already installed".into())
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::RefCell;

    use super::*;

    thread_local! {
        static DID: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    fn did(what: String) {
        DID.with_borrow_mut(|d| d.push(what));
    }

    extern "system" fn pick(_: usize) -> u8 {
        did("pick".into());
        7
    }

    extern "system" fn send(_: usize, queue: u8, all: u8, list: usize, until: usize) {
        did(format!("send {list:#x}..{until:#x} on {queue}, all {all}"));
    }

    extern "system" fn unused(_: usize, queue: u8) {
        did(format!("unused {queue}"));
    }

    const FAKE: Sender = Sender { pick, send, unused };

    /// `contexts` to lend, for a program that is mapped at `base`.
    pub(in super::super) fn fake(base: usize, contexts: Vec<usize>) -> &'static Beside {
        let table = &clancy_native_game::hooks::hooks(crate::title::BUILD).unwrap().subrender.unwrap().beside;
        fn stays<T>(what: T) -> usize {
            std::ptr::from_ref(Box::leak(Box::new(what))) as usize
        }
        let sender = stays(Fields { used: 0, first: 6, queues: 4, marks: Box::leak(Box::new([0u32; 4])).as_mut_ptr() });
        Box::leak(Box::new(Beside {
            table,
            base,
            switch: stays(1u8),
            kinds_at: stays([table.all_kinds; 2]),
            sender_at: stays(sender),
            sender: FAKE,
            places: Box::leak(Box::new(places::<COUNT>())),
            contexts: contexts.len() as u32,
            asked: AtomicU32::new(0),
            free: Mutex::new(contexts),
            may: vec![table.all_kinds, 0x40],
            turn: AtomicUsize::new(0),
        }))
    }

    #[test]
    fn what_may_go_beside_the_drawing_is_chosen_and_takes_turns() {
        const ALL: u32 = 0xDE4F;
        assert_eq!(["0", " off ", "", "maybe", "4+x"].map(|said| asked(said, ALL)), [const { None }; 5]);
        assert_eq!(["on", "0x40", "8", "10"].map(|said| asked(said, ALL)), [ALL, 0x40, 8, 0].map(|k| Some(vec![k])));
        assert_eq!(asked("on+00+5e43", ALL), Some(vec![ALL, 0, 0x5E43]));
        let b = fake(0, vec![]);
        let stretch = || (b.may(), b.stretch_ends()).0;
        assert_eq!([stretch(), stretch(), stretch(), stretch()], [ALL, 0x40, ALL, 0x40]);
    }

    #[test]
    fn all_calls_about_general_work_are_to_one_function() {
        let b = fake(0x1000, vec![]);
        assert_eq!(b.table.general.iter().map(|site| goes_to(b.base, site)).collect::<std::collections::BTreeSet<_>>(), [0x1000 + 0x522_DD70].into());
    }

    #[test]
    fn a_thread_without_a_second_context_is_known() {
        let table = fake(0, vec![]).table;
        let mut block = vec![0u64; 0x260];
        let at = block.as_mut_ptr() as usize;
        // SAFETY: the test's own block.
        let with = |flags: u8, second: usize| unsafe {
            put_at(at + table.thread_flags, flags);
            put_at(at + table.second, second);
            has_none(table, at)
        };
        assert_eq!([with(0, 0), with(1, 0), with(4, 0x1000), with(4, 0), with(2, 0), with(7, 0)], [false, false, false, true, true, true]);
    }

    /// Whether job `number` still has its place, as whoever leaves a mark there needs it (and waits for it, in the game).
    pub(in super::super) fn has_its_place(b: &Beside, number: u32) -> bool {
        word(&b.places[number as usize % COUNT]) as u32 == number
    }

    /// The end of a frame of so many jobs: whether the turn went past all of them and no further. The next can begin.
    pub(in super::super) fn frame_ends(b: &Beside, jobs: u32) -> bool {
        let turn = |k: u32| (word(&b.places[k as usize]) >> 32) as u8 == TURN;
        let all = (0..jobs).all(|k| word(&b.places[k as usize]) == free_word(k + COUNT as u32, 0)) && has_its_place(b, jobs) && turn(jobs);
        free_all(b.places);
        all
    }

    /// The engine's sender, as far as it is read here: queues 6 to 9.
    #[repr(C)]
    struct Fields {
        used: usize,
        first: u8,
        queues: u32,
        marks: *mut u32,
    }

    #[repr(C, align(16))]
    struct Mark {
        pad: [u8; 0x30],
        queue: u8,
        next_first: usize,
        next_last: usize,
    }

    fn places<const N: usize>() -> [Place; N] {
        let places = [const { Place { word: UnsafeCell::new(0), first: UnsafeCell::new(0), last: UnsafeCell::new(0) } }; N];
        free_all(&places);
        places
    }

    fn word(place: &Place) -> u128 {
        // SAFETY: the test's own.
        unsafe { place.word.get().read() }
    }

    #[test]
    fn the_layout_is_the_engines() {
        assert_eq!(std::mem::size_of::<Place>(), 32);
        assert_eq!((std::mem::offset_of!(Place, first), std::mem::offset_of!(Place, last)), (0x10, 0x18));
        assert_eq!((std::mem::offset_of!(Fields, first), std::mem::offset_of!(Fields, queues), std::mem::offset_of!(Fields, marks)), (8, 12, 16));
        assert_eq!((std::mem::offset_of!(Mark, queue), std::mem::offset_of!(Mark, next_first), std::mem::offset_of!(Mark, next_last)), (0x30, 0x38, 0x40));
        // As the engine makes them free: the first has the turn.
        let p = places::<4>();
        assert_eq!((word(&p[0]), word(&p[3])), (0xFF01_0000_0000, 0xFF00_0000_0003));
    }

    #[test]
    fn jobs_done_in_any_order_are_sent_in_theirs() {
        DID.with_borrow_mut(Vec::clear);
        let p = places::<8>();
        let mut marks = [0u32; 4];
        let sender = Fields { used: 0, first: 6, queues: 4, marks: marks.as_mut_ptr() };
        let at = std::ptr::from_ref(&sender) as usize;
        // SAFETY (the whole test): places, a sender and a list of our own.
        unsafe {
            // Job 2 is done first and left a list; 1 has nothing; 3 is under way and left a list as well; 0 has the turn.
            p[2].word.get().write(word(&p[2]) | u128::from(DONE) << 32 | 0xAAA0 << 64);
            assert!(!has_turn(&p[1]));
            assert_eq!((word(&p[1]) >> 32) as u8, DONE_EMPTY);
            p[3].word.get().write(word(&p[3]) | 0xBBB0 << 64);
            assert!(has_turn(&p[0]) && DID.with_borrow(Vec::is_empty));
            pass_on(&FAKE, &p, at, 0, NONE);
        }
        assert_eq!(
            DID.take(),
            [
                // Nothing of 0 and 1; all of 2, on a queue picked for it, which no mark holds.
                "pick", "send 0xaaa0..0x0 on 7, all 1", "unused 7",
                // What 3 left so far, with the turn.
                "pick", "send 0xbbb0..0x0 on 7, all 1",
            ]
        );
        for (k, number) in [(0, 8), (1, 9), (2, 10)] {
            assert_eq!(word(&p[k]), free_word(number, 0), "free for job {number}");
        }
        assert_eq!(word(&p[3]), free_word(3, 0) & !(0xFF << 40) | 7 << 40 | u128::from(TURN) << 32, "job 3 has the turn and queue 7");
        assert_eq!(word(&p[4]), free_word(4, 0), "not its turn");
        // 3 is done: 4 has the turn, and the next round of numbers fits in.
        unsafe { pass_on(&FAKE, &p, at, 3, 7) };
        assert_eq!(DID.take(), ["unused 7"]);
        assert_eq!((word(&p[3]), (word(&p[4]) >> 32) as u8), (free_word(11, 0), TURN));
    }

    #[test]
    fn a_late_head_does_not_block_the_65th_job_and_all_256_places_wrap() {
        let b = fake(0, vec![]);
        assert_eq!(COUNT, 256);
        for round in 0..2 {
            let first = round * COUNT as u32;
            // SAFETY: exactly one completion per job. The oldest finishes last.
            unsafe {
                for n in (first + 1..first + COUNT as u32).rev() {
                    assert!(has_its_place(b, n));
                    b.nothing(n);
                }
                b.nothing(first);
            }
            assert_eq!(word(&b.places[0]), free_word(first + COUNT as u32, TURN));
        }
    }

    #[test]
    fn works_between_two_marks_stay_on_one_queue() {
        DID.with_borrow_mut(Vec::clear);
        let p = places::<8>();
        let mut marks = [0u32; 4];
        let sender = Fields { used: 0, first: 6, queues: 4, marks: marks.as_mut_ptr() };
        let at = std::ptr::from_ref(&sender) as usize;
        // SAFETY: the test's array.
        let on_queues = || unsafe { sender.marks.cast::<[u32; 4]>().read() };
        let mut second = Mark { pad: [0; 0x30], queue: NONE, next_first: 0, next_last: 0 };
        let mut first = Mark { pad: [0; 0x30], queue: NONE, next_first: std::ptr::from_mut(&mut second) as usize, next_last: 0 };
        let (a, b) = (std::ptr::from_mut(&mut first) as usize, std::ptr::from_mut(&mut second) as usize);
        // SAFETY: as above.
        unsafe {
            // Job 0 begins both on queue 8, job 1 ends them (b, then a).
            p[0].first.get().write(a);
            put_at(b + 0x40, a);
            pass_on(&FAKE, &p, at, 0, 8);
            assert_eq!(on_queues(), [0, 0, 2, 0]);
            assert_eq!([a, b].map(|m| get_at::<u8>(m + 0x30)), [8, 8]);
            assert!(DID.take().is_empty(), "held: not unused");
            p[1].last.get().write(b);
            pass_on(&FAKE, &p, at, 1, NONE);
            assert_eq!(on_queues(), [0; 4]);
            assert_eq!([a, b].map(|m| get_at::<u8>(m + 0x30)), [NONE; 2]);
            assert_eq!([a, b].map(|m| get_at::<[usize; 2]>(m + 0x38)), [[0; 2]; 2]);
            assert_eq!(DID.take(), ["unused 8"]);
            assert_eq!((p[0].first.get().read(), p[1].last.get().read()), (0, 0));
        }
    }

    #[test]
    fn a_job_that_only_draws_leaves_marks_too() {
        let b = fake(0, vec![]);
        let mut theirs = Mark { pad: [0; 0x30], queue: 7, next_first: 0, next_last: 0 };
        let theirs = std::ptr::from_mut(&mut theirs) as usize;
        // SAFETY (the whole test): places, a sender and marks of our own.
        unsafe {
            let sender = get_at::<usize>(b.sender_at) as *const Fields;
            let on_queues = || (*sender).marks.cast::<[u32; 4]>().read();
            (*sender).marks.add(1).write(1);
            // Job 1 is the last that waits for a mark queue 7 wrote; it is recorded before job 0.
            assert!(has_its_place(b, 1));
            b.places[1].last.get().write(theirs);
            b.nothing(1);
            assert_eq!((has_its_place(b, 1), on_queues()), (true, [0, 1, 0, 0]), "0 has the turn");
            b.nothing(0);
            // The turn went past both, and the mark is free for the next frame.
            assert_eq!((has_its_place(b, 0), has_its_place(b, 1), on_queues(), get_at::<u8>(theirs + 0x30)), (false, false, [0; 4], NONE));
        }
        assert!(frame_ends(b, 2));
        assert!(has_its_place(b, 0) && !frame_ends(b, 1));
    }

    #[test]
    fn a_context_is_lent_as_a_pair_and_comes_back() {
        let room = |words: usize| Box::leak(vec![0u64; words].into_boxed_slice()).as_ptr() as usize;
        let (first, second, seat) = (room(0x2500), room(0x2500), room(8));
        let b = fake(0, vec![second]);
        let t = b.table;
        // SAFETY (the whole test): memory of ours, as long as what is read and written there.
        unsafe {
            put_at(seat + t.drawn_with, first);
            put_at(first + t.mark, 0x3Eu32);
            let pair = || (get_at::<usize>(seat + t.at), get_at::<usize>(first + t.pair), get_at::<usize>(second + t.pair));
            b.take_back(seat);
            assert_eq!((b.free(), pair()), (1, (0, 0, 0)), "it had none");
            assert!(b.lend(seat));
            assert_eq!((b.free(), pair(), get_at::<u32>(second + t.mark)), (0, (second, second, first), 0x3E));
            assert!(!b.lend(room(8)), "there is no other");
            b.take_back(seat);
            assert_eq!((b.free(), pair()), (1, (0, 0, 0)));
        }
    }

    #[test]
    fn what_is_left_of_the_engines_contexts() {
        assert_eq!((5..=8).map(|threads| left(12, threads)).collect::<Vec<_>>(), [5, 5, 4, 3]);
        assert_eq!(left(5, 8), 0);
    }

    #[test]
    fn a_job_needs_one_for_what_it_uses_it_for() {
        let b = fake(0x1_4000_0000, vec![]);
        let t = b.table;
        assert!(t.drawing.is_sorted() && t.uses.is_sorted_by_key(|u| u.0));
        assert!(t.uses.iter().all(|u| u.1 != 0 && t.drawing.binary_search(&u.0).is_err()));
        let needs = |[prepared, recorded]: [u32; 2]| {
            // SAFETY: the test's own words, and records of ours.
            unsafe { put_at(b.kinds_at, [prepared, recorded]) };
            // The trees and the pre-pass, which draw; the lighting, the ray structures, the water; one that is not known.
            [0x4A_DB60, 0x135_3D40, 0x15B_4AA0, 0x93_CD10, 0x125_8AD0, 0x1234].map(|job| unsafe { b.needs([0usize, 0x1_4000_0000 + job].as_ptr() as usize) })
        };
        assert_eq!(needs([t.all_kinds; 2]), [false, false, true, true, true, true]);
        assert_eq!(needs([0x5C43; 2]), [false, false, false, true, true, true]);
        assert_eq!(needs([0; 2]), [false, false, false, false, false, true]);
        // What may in one of two frames only.
        assert_eq!((needs([0x40, 0x8]), needs([0x8, 0x40])), ([false, false, true, true, false, true], [false, false, true, true, false, true]));
    }
}
