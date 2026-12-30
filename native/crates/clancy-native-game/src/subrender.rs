//! More recording threads than the build has: what the layer changes in the
//! title for it, for one exact executable. The mechanism and the order are
//! in `apps/clancy` `subrender.rs`.
//!
//! The title records its parallel render phases on five threads. A thread's
//! TLS block has a flag byte (1 on a recording thread) and an index byte
//! (the thread's number), and the title's per-thread data are static tables
//! addressed by the index ("by worker", five elements) or by index + flag
//! ("by slot", six: the render thread's and the five). An added thread gets
//! an index byte the build never used, far enough up that its elements of
//! every table lie behind the title's own, and every table is moved to
//! where it has that room.

/// What a table is addressed by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    /// The TLS index byte plus the flag byte: six elements in the build.
    Slot,
    /// The TLS index byte: five elements in the build.
    Worker,
    /// The thread's number among the recording threads (0, 1, 2, ...).
    Thread,
    /// The number of tasks under way when a task is made.
    Rank,
}

/// What an added thread's element of a table starts as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fill {
    Zero,
    /// Every byte 0xFF: the title's initialisers set the build's elements
    /// to -1, one by one.
    Ones,
    /// The bytes of the build's last element when the recording threads are
    /// first started: until then nothing has addressed that element by
    /// itself, so it holds what the title's initialisers and its "every
    /// element" code made of each.
    Copy,
}

/// A static table of the title's with an element per recording thread.
#[derive(Debug, Clone, Copy)]
pub struct Table {
    /// Its offset in the image and its length there.
    pub rva: usize,
    pub len: usize,
    /// An element's size.
    pub stride: usize,
    /// Where in the table each row's first element lies: one row, or
    /// several the code reaches from the first one's address.
    pub rows: &'static [usize],
    pub by: By,
    pub fill: Fill,
    /// How many instructions of the build address it.
    pub sites: u32,
    /// Instructions that reach it from an address outside it.
    pub extra: &'static [u32],
    /// 32-bit displacements that reach it from a register holding the
    /// address of an object it lies in, which stays: where, and the value.
    pub fields: &'static [(u32, i32)],
    /// Offsets in an element of pointers into the element itself, which a
    /// copy of it has to have aimed at the copy.
    pub fix: &'static [usize],
}

/// Title code rewritten in place: where, and the bytes there.
#[derive(Debug, Clone, Copy)]
pub struct Site {
    pub rva: usize,
    pub old: &'static [u8],
}

/// What is done for the added threads' elements after a call of the
/// title's that finishes the build's last element of an array (its rcx).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// The same call with each added element's address.
    Call,
    /// The last element's bytes copied to each added one: the title makes
    /// the elements alike and copies them itself with memcpy (viewports).
    Copy,
}

/// A call in code that builds or rewrites an array by worker or by slot
/// element by element, written out five or six times: the one on the last
/// element.
#[derive(Debug, Clone, Copy)]
pub struct Built {
    pub call: crate::mips::CallSite,
    pub stride: usize,
    pub by: By,
    pub act: Act,
    /// Where the last element of each array the code has just finished
    /// lies from the call's rcx.
    pub rows: &'static [isize],
    /// The array among `tables` the added elements are in, where the
    /// call's rcx is not its last element (a temporary the title then
    /// stores from).
    pub into: Option<usize>,
}

/// The seven viewports the title allocates for "the thread's slot, or the
/// one after it while the thread has a current viewport", all alike: the
/// added threads' are allocated after the function that makes them and
/// copied from the last after the one that refreshes them.
#[derive(Debug, Clone, Copy)]
pub struct SlotViewports {
    /// The table of their pointers among `tables`.
    pub table: usize,
    pub create: usize,
    pub refresh: usize,
    /// `xmem_new16(size) -> address`, and a viewport's size.
    pub allocate: usize,
    pub size: usize,
}

/// The queue object of async compute, which ends with an event per slot:
/// it is made longer and the added slots' events are made after its
/// constructor.
#[derive(Debug, Clone, Copy)]
pub struct AsyncQueue {
    /// `mov ecx, size` before the allocation and `mov edx, size` before the
    /// sized free.
    pub alloc: Site,
    pub free: Site,
    pub size: usize,
    /// The call of its constructor (`this`).
    pub construct: crate::mips::CallSite,
    /// The events' offset in the object (by slot) and
    /// `frame_event_create_auto() -> handle`.
    pub events_at: usize,
    pub event_create: usize,
}

/// The particle manager's three arrays by worker, which lie inside the
/// object: the object is made longer and the arrays are used at its end.
#[derive(Debug, Clone, Copy)]
pub struct Particles {
    /// `mov ecx, size` before the allocation and `mov edx, size` before the
    /// sized free.
    pub alloc: Site,
    pub free: Site,
    pub size: usize,
    /// The constructor (`this`), which fills the arrays where the build has
    /// them.
    pub constructor: usize,
    /// Each array's offset in the object, its element's size and the byte
    /// its elements are filled with.
    pub arrays: [(usize, usize, u8); 3],
    /// The 32-bit displacements that address an array: offset in the image,
    /// and which array.
    pub uses: &'static [(usize, usize)],
}

/// Dispatches beside the drawing with more recording threads than the build has. When its switch for that is on the title gives each recording
/// thread a second context, for lists of the compute queues, and it numbers all its contexts by one word's bits: not enough for one each.
#[derive(Debug, Clone, Copy)]
pub struct Beside {
    /// In `frame_run_render_phases`, where it makes the recording threads: the call `(descriptor) -> context` that makes a thread's second context.
    pub make: crate::mips::CallSite,
    /// The branch behind it that ends the making of threads at the first one that got none.
    pub without: Site,
    /// `g_rdev_async_compute_enabled_q` itself, a byte.
    pub switch: usize,
    /// Which kinds of work may go beside the drawing, a bit each: those it starts with, and the word. The threads that prepare a frame look into it; those
    /// that record one look into a copy, which the title makes by the call `handed` when a frame is handed over: nobody asks for the one before any more
    /// then, nor yet for the next.
    pub all_kinds: u32,
    /// Those of them that make frames shorter with the few second contexts there are for eight recording threads.
    pub good_kinds: u32,
    pub kinds: usize,
    pub handed: crate::mips::CallSite,
    /// How many contexts there can be: the render thread's, one for each recording thread, and the second ones.
    pub contexts: usize,
    /// In a recording thread's element of the table of threads: its context, and the second one, which it reads for each task once it has it (0: none).
    pub drawn_with: usize,
    pub at: usize,
    /// In a context: the other one of the pair, if it has one; and a mark that a pair shares (32 bits).
    pub pair: usize,
    pub mark: usize,
    /// Where a render phase has the function that records it.
    pub record: usize,
    /// The job number in a queued task, and the call that releases the ring lock after taking one.
    pub number: usize,
    pub unlock: CallSite,
    /// Instructions the lending hooks rely on but do not replace.
    pub checks: &'static [Site],
    /// The functions that record render phases and need no second context, in ascending order: of all the title adds phases with, those whose calls (and
    /// the functions they hand on) reach no code that takes the thread's second context without asking whether there is one.
    pub drawing: &'static [usize],
    /// The others, in ascending order, each with the kinds of work it takes that context for. One that is in neither list is taken to need it always.
    pub uses: &'static [(usize, u32)],
    /// In the pass that shoots the lighting's rays: the call that asks whether the ray structures are built beside the drawing. With a yes the pass has its
    /// second context wait for them, whether its rays go there or not. And the function that says whether they do.
    pub structures: crate::mips::CallSite,
    pub rays: usize,
    /// The calls of `() -> bool`, whether work without a kind of its own goes beside the drawing (it goes by one of the kinds), by those who record into the
    /// thread's second context with a yes. Some are in functions that stand in tables, so that nobody knows from which phases they come. (Four more calls are
    /// about the marks between such work and the drawing, two of them by phases that draw: their answer has to stay what it is.)
    pub general: &'static [crate::mips::CallSite],
    /// In a thread's static block: its flags, those of a thread that records a frame, and its second context (0: none).
    pub thread_flags: usize,
    pub records: u8,
    pub second: usize,
    /// The pointer to the object that sends those lists, in the order of the frame's tasks whichever is recorded first: it has a place for each of 64
    /// tasks, and one of them has the turn. A thread ends a task by a word to it for its second context, also when that recorded nothing; only then does
    /// the next task get the turn, and what it left is sent.
    pub sender: usize,
    /// Its functions that find a place by a task's number, with their first 14 bytes: `(this, number) -> place`, once the task 64 before it has left it
    /// (the calling thread waits); `(this, number, queue)`: the task that has the turn is done, and the turn goes on to the first one that is not;
    /// `(this)`: all places free, for the next frame.
    pub place: Site,
    pub pass_on: Site,
    pub frame_begins: Site,
    /// What the second of them calls: `(this) -> queue`, the queue used longest ago; `(this, queue, all, list, until)`, which sends what a task left;
    /// `(this, queue)`, a queue nothing is on any more.
    pub pick: usize,
    pub send: usize,
    pub unused: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct Subrender {
    pub tables: &'static [Table],
    /// The table of wait semaphores among `tables`, and
    /// `frame_sema_create(initial) -> handle`.
    pub wait_semaphores: usize,
    pub semaphore_create: usize,
    /// Functions that change every slot when called off a recording thread
    /// (`clancy_native_loader` `replay`), each with 0 (it is run again for an
    /// added slot) or the dirty bits it sets in every slot while it stores
    /// to the first only (they are set in the added slots' words). And the
    /// table of the dirty words among `tables`: three rows of a word per
    /// slot.
    pub replay: &'static [(usize, u32)],
    pub dirty_words: usize,
    /// `frame_run_render_phases(list)`: its first call makes the recording
    /// threads.
    pub run_phases: usize,
    /// `mov [count], 5`: the immediate is the instruction's last four bytes.
    pub count: Site,
    /// In `frame_subrender_worker_main`, `mov byte [rax + flag], 1` with the
    /// thread's number in sil and its TLS block in rax; rsi is not read
    /// again.
    pub index_store: Site,
    /// In `frame_worker_tagged_wait_q`, `movzx r10d, byte [rax + index]`:
    /// r10 becomes the waiter's tag (less one) and its semaphore's number.
    pub tag_index: Site,
    /// `cmp reg, 4`: the highest rank that has a page reservation.
    pub rank_bounds: [Site; 3],
    /// `mov byte [g_rdev_async_compute_enabled_q], 1`.
    pub async_compute: Site,
    pub beside: Beside,
    pub async_queue: AsyncQueue,
    /// `mov byte [mask], 0x1F`: a bit for each recording thread's context,
    /// which takes its "queue slot" (`ctx+0x12300`) from this mask when it
    /// is made; a context without one indexes with -1. The mask is a byte,
    /// so the recording threads are eight at most.
    pub context_slots: Site,
    /// A texture's state record has two pointers per queue slot, five of
    /// each (`first_use_rec` at +0, `worker_xrec` at +0x28): the six
    /// instructions that address them by the slot, in this order: in
    /// `gctx_record_first_use` the load of the first into r12, its store
    /// from r12 and the clearing of the second (record r13, slot rdi); in
    /// `gctx_worker_xrec_get_or_alloc` the load of the second into rbx, its
    /// store from rbx and the clearing of the first (record r14, slot r12).
    pub track_slots: [Site; 6],
    /// The local lights' shadow maps keep a view of each depth target for
    /// each of five recording threads (`[12 rows][5]` of {views, count}, 16
    /// bytes each, by the index byte): the two places in
    /// `rtgt_shadow_zcm_copy_map_q` that take this thread's view, `mov rax,
    /// [rax + rdx]` (rax 16 times the index byte, rdx the row) and the load
    /// of view rcx into r12 at the first, into r15 at the second.
    pub shadow_views: [Site; 2],
    /// In `tex_alloc_state_track`, the call that clears a record just
    /// allocated (rcx).
    pub track_made: crate::mips::CallSite,
    pub built: &'static [Built],
    pub slot_viewports: SlotViewports,
    /// Sizes of objects that end, or are made to end, with an array by
    /// worker (`mov ecx, size` at the allocation, `mov edx, size` at the
    /// sized free), and the size that holds the added elements.
    pub grown: &'static [(Site, u32)],
    /// A function that sets every element of a table (its number in
    /// `tables`) to -1, the build's five by name: the layer does it for the
    /// added ones after it.
    pub reset: (usize, usize),
    pub particles: Particles,
    /// Offsets of the flag and the index bytes in the TLS block.
    pub flag_at: usize,
    pub index_at: usize,
    /// The index bytes of the threads that can be added, in order.
    pub added: &'static [u8],
}

use crate::mips::CallSite;

include!("subrender_table.rs");

pub(crate) const SUBRENDER: Subrender = Subrender {
    tables: TABLES,
    wait_semaphores: SEMAPHORE_TABLE,
    semaphore_create: 0x166_2430,
    replay: REPLAY,
    dirty_words: DIRTY_TABLE,
    run_phases: 0x43C_38A0,
    count: Site { rva: 0x43C_38DC, old: &[0xC7, 0x05, 0x7A, 0x9D, 0x87, 0x05, 0x05, 0x00, 0x00, 0x00] },
    index_store: Site { rva: 0x43C_41DB, old: &[0xC6, 0x80, 0x10, 0x11, 0x00, 0x00, 0x01] },
    tag_index: Site { rva: 0x3_7A5D, old: &[0x44, 0x0F, 0xB6, 0x90, 0x94, 0x12, 0x00, 0x00] },
    rank_bounds: [
        Site { rva: 0x55C_C060, old: &[0x41, 0x83, 0xF9, 0x04] },
        Site { rva: 0x55C_C066, old: &[0x41, 0x83, 0xFA, 0x04] },
        Site { rva: 0x4DE_B657, old: &[0x48, 0x83, 0xF8, 0x04] },
    ],
    async_compute: Site { rva: 0x19F_4F78, old: &[0xC6, 0x05, 0xDA, 0xE9, 0xF4, 0x08, 0x01] },
    beside: Beside {
        make: CallSite { rva: 0x43C_39A3, bytes: [0xE8, 0x38, 0x50, 0x55, 0x01] },
        without: Site { rva: 0x43C_3935, old: &[0x0F, 0x85, 0x80, 0x00, 0x00, 0x00] },
        switch: 0xA94_3959,
        all_kinds: 0xDE4F,
        good_kinds: 0x5C43,
        kinds: 0x76B_8FE0,
        handed: CallSite { rva: 0x3D9_5E49, bytes: [0xE8, 0xE2, 0x36, 0x89, 0xFE] },
        contexts: 12,
        drawn_with: 0x28,
        at: 0x30,
        pair: 0x1_2188,
        mark: 8,
        record: 8,
        number: 0x2C,
        unlock: CallSite { rva: 0x43C_42DC, bytes: [0xE8, 0x4F, 0x73, 0xAD, 0x00] },
        checks: &[
            // task.number = r8d, and the worker's first and second contexts in r15's seat.
            Site { rva: 0x55C_C058, old: &[0x44, 0x89, 0x41, 0x2C] },
            Site { rva: 0x43C_42FD, old: &[0x49, 0x8B, 0x57, 0x28, 0x75, 0x06, 0x4D, 0x8B, 0x47, 0x30] },
            // rays, pick, send and unused are called directly by the replacements.
            Site { rva: 0x6B_6DA0, old: &[0xB9, 0x04, 0x00, 0x00, 0x00, 0xE9, 0xF6, 0x6F, 0xB7, 0x04] },
            Site { rva: 0x4FD_FFD0, old: &[0x8B, 0x41, 0x0C, 0x48, 0x8B, 0x11, 0x48, 0xC1, 0xE0, 0x04] },
            Site { rva: 0x4FE_0070, old: &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x28] },
            Site { rva: 0x4FE_0020, old: &[0x0F, 0xB6, 0xC2, 0x0F, 0xB6, 0x51, 0x08, 0x4C, 0x8B, 0x19] },
        ],
        drawing: &[
            0x28_0000, 0x44_13B0, 0x48_D680, 0x48_D6B0, 0x4A_DB60, 0x52_7B80, 0x55_7A90, 0x65_2950, 0x65_7280, 0x7E_5BE0, 0x7E_8BF0,
            0x82_F3A0, 0x8D_8210, 0x8E_8EB0, 0x96_A610, 0x98_6AE0, 0x9A_D240, 0xC4_B6C0, 0xD0_1B10, 0xD6_06A0, 0xD8_5520, 0xD8_B440,
            0xDB_6500, 0xDC_0120, 0xDC_05C0, 0xE5_0C80, 0xEC_9F30, 0xF0_8D20, 0xF2_3EA0, 0xFC_5720, 0xFD_2D80, 0xFD_AAD0, 0x115_44B0,
            0x119_1BF0, 0x11C_E190, 0x122_D9C0, 0x12E_2BB0, 0x132_B9A0, 0x135_3D40, 0x200_9790, 0x224_6990, 0x224_6A40, 0x329_7500,
            0x329_7510, 0x329_7520, 0x329_7530, 0x329_7540, 0x329_7550, 0x329_7560, 0x329_7570, 0x329_7580, 0x329_7590, 0x329_75A0,
            0x329_75B0, 0x329_75C0, 0x329_9F90, 0x329_C020, 0x329_D910, 0x32B_9E50,
        ],
        uses: &[
            (0x47_DF60, 0x2),
            (0x6B_6700, 0x4),
            (0x93_CD10, 0x40),
            (0xA8_DD00, 0x200),
            (0xC0_2530, 0x3900),
            (0xC4_CE50, 0x205),
            (0xCE_F7E0, 0x3B00),
            (0xD2_99F0, 0x4),
            (0xD3_AC60, 0x40A0),
            (0x125_8AD0, 0x4600),
            (0x130_4DD0, 0x400),
            (0x15B_4AA0, 0x820C),
        ],
        structures: CallSite { rva: 0x337_5E31, bytes: [0xE8, 0x5A, 0x0F, 0x34, 0xFD] },
        rays: 0x6B_6DA0,
        general: &[
            CallSite { rva: 0x38_FCB8, bytes: [0xE8, 0xB3, 0xE0, 0xE9, 0x04] },
            CallSite { rva: 0x3D_E981, bytes: [0xE8, 0xEA, 0xF3, 0xE4, 0x04] },
            CallSite { rva: 0x47_E0A4, bytes: [0xE8, 0xC7, 0xFC, 0xDA, 0x04] },
            CallSite { rva: 0x47_E124, bytes: [0xE8, 0x47, 0xFC, 0xDA, 0x04] },
            CallSite { rva: 0x47_E208, bytes: [0xE8, 0x63, 0xFB, 0xDA, 0x04] },
            CallSite { rva: 0x47_E339, bytes: [0xE8, 0x32, 0xFA, 0xDA, 0x04] },
            CallSite { rva: 0x200_F704, bytes: [0xE8, 0x67, 0xE6, 0x21, 0x03] },
            CallSite { rva: 0x25D_85C9, bytes: [0xE8, 0xA2, 0x57, 0xC5, 0x02] },
            CallSite { rva: 0x25D_8632, bytes: [0xE8, 0x39, 0x57, 0xC5, 0x02] },
            CallSite { rva: 0x25D_87C1, bytes: [0xE8, 0xAA, 0x55, 0xC5, 0x02] },
            CallSite { rva: 0x329_9E34, bytes: [0xE8, 0x37, 0x3F, 0xF9, 0x01] },
            CallSite { rva: 0x329_9EB4, bytes: [0xE8, 0xB7, 0x3E, 0xF9, 0x01] },
            CallSite { rva: 0x5D4_45C4, bytes: [0xE8, 0xA7, 0x97, 0x4E, 0xFF] },
            CallSite { rva: 0x5D4_4644, bytes: [0xE8, 0x27, 0x97, 0x4E, 0xFF] },
        ],
        thread_flags: 0x12D8,
        records: 6,
        second: 0x1108,
        sender: 0x75E_7088,
        place: Site { rva: 0x537_8C70, old: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC] },
        pass_on: Site { rva: 0x4FD_FD70, old: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83] },
        frame_begins: Site { rva: 0x55A_CD00, old: &[0x48, 0xB8, 0x00, 0x00, 0x00, 0x00, 0x01, 0xFF, 0x00, 0x00, 0xC5, 0xF8, 0x57, 0xC0] },
        pick: 0x4FD_FFD0,
        send: 0x4FE_0070,
        unused: 0x4FE_0020,
    },
    context_slots: Site { rva: 0x247_0CE4, old: &[0xC6, 0x05, 0x91, 0xCE, 0x16, 0x05, 0x1F] },
    track_slots: [
        Site { rva: 0x4DB_D74D, old: &[0x4D, 0x8B, 0x64, 0xFD, 0x00] },
        Site { rva: 0x4DB_D7E0, old: &[0x4D, 0x89, 0x64, 0xFD, 0x00] },
        Site { rva: 0x4DB_D7E9, old: &[0x49, 0xC7, 0x44, 0xFD, 0x28, 0x00, 0x00, 0x00, 0x00] },
        Site { rva: 0x4DB_E4EF, old: &[0x4B, 0x8B, 0x5C, 0xE6, 0x28] },
        Site { rva: 0x4DB_E572, old: &[0x4B, 0x89, 0x5C, 0xE6, 0x28] },
        Site { rva: 0x4DB_E57C, old: &[0x4B, 0xC7, 0x04, 0xE6, 0x00, 0x00, 0x00, 0x00] },
    ],
    shadow_views: [
        Site { rva: 0x106_4B45, old: &[0x48, 0x8B, 0x04, 0x10, 0x4C, 0x8B, 0x24, 0xC8] },
        Site { rva: 0x106_5347, old: &[0x48, 0x8B, 0x04, 0x10, 0x4C, 0x8B, 0x3C, 0xC8] },
    ],
    track_made: CallSite { rva: 0x48_D881, bytes: [0xE8, 0xFA, 0x2C, 0xAB, 0x05] },
    async_queue: AsyncQueue {
        alloc: Site { rva: 0x247_89AC, old: &[0xB9, 0x60, 0x08, 0x00, 0x00] },
        free: Site { rva: 0x248_B607, old: &[0xBA, 0x60, 0x08, 0x00, 0x00] },
        size: 0x860,
        construct: CallSite { rva: 0x247_89C8, bytes: [0xE8, 0xA3, 0x1C, 0x00, 0x00] },
        events_at: 0x830,
        event_create: 0x19E_CD00,
    },
    built: &[
        // `frame_viewport_ctor_q` on element 4 of a static array of
        // viewports by worker: a static initialiser's, and three a function
        // builds at its first call on the thread that makes it.
        Built { call: CallSite { rva: 0x325_219D, bytes: [0xE8, 0xFE, 0xF5, 0xF7, 0x01] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        Built { call: CallSite { rva: 0x32B_2E09, bytes: [0xE8, 0x92, 0xE9, 0xF1, 0x01] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        Built { call: CallSite { rva: 0x32B_439B, bytes: [0xE8, 0x00, 0xD4, 0xF1, 0x01] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        Built { call: CallSite { rva: 0x106_5E98, bytes: [0xE8, 0x03, 0xB9, 0x16, 0x04] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        Built { call: CallSite { rva: 0x354_C846, bytes: [0xE8, 0x55, 0x4F, 0xC8, 0x01] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        // The last write to element 4 where two of them are rewritten at
        // every call of their user.
        Built { call: CallSite { rva: 0x106_5707, bytes: [0xE8, 0x54, 0xAE, 0xED, 0x04] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        Built { call: CallSite { rva: 0x1D_C3DE, bytes: [0xE8, 0x5D, 0x57, 0xFF, 0x04] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        // The render-phase objects' viewports by worker (post effects,
        // alpha, mirror, and the G-buffer's three arrays): element 4 in the
        // constructor, and in the method that rewrites all of them every
        // frame, where its last call sits on the second array's element.
        Built { call: CallSite { rva: 0x5D4_48D7, bytes: [0xE8, 0xC4, 0xCE, 0x48, 0xFF] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        Built { call: CallSite { rva: 0x32B_5CB1, bytes: [0xE8, 0xEA, 0xBA, 0xF1, 0x01] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        Built { call: CallSite { rva: 0x1D1_8650, bytes: [0xE8, 0x0B, 0x7F, 0x22, 0x04] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        Built { call: CallSite { rva: 0x5C0_C668, bytes: [0xE8, 0x33, 0x51, 0x5C, 0xFF] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        Built { call: CallSite { rva: 0x5C0_C6A4, bytes: [0xE8, 0xF7, 0x50, 0x5C, 0xFF] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        Built { call: CallSite { rva: 0x5C0_C6E0, bytes: [0xE8, 0xBB, 0x50, 0x5C, 0xFF] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        Built { call: CallSite { rva: 0x200_EC63, bytes: [0xE8, 0xE8, 0x6B, 0x34, 0x03] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        Built { call: CallSite { rva: 0x557_74CC, bytes: [0xE8, 0x7F, 0xE3, 0xDD, 0xFF] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        Built { call: CallSite { rva: 0xCD_FE4D, bytes: [0xE8, 0x0E, 0x07, 0x26, 0x05] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[0], into: None },
        Built { call: CallSite { rva: 0x65_4996, bytes: [0xE8, 0xA5, 0xD1, 0xB7, 0x04] }, stride: 0x730, by: By::Worker, act: Act::Copy, rows: &[-0x23F0, 0, 0x23F0], into: None },
        // `desc_view_pool_alloc_thunk(&handle)` for slot 5's staging
        // descriptor: the handle comes back in a temporary.
        Built { call: CallSite { rva: 0x247_92E5, bytes: [0xE8, 0x76, 0x4B, 0xBF, 0xFD] }, stride: 8, by: By::Slot, act: Act::Call, rows: &[0], into: Some(STAGING_TABLE) },
    ],
    slot_viewports: SlotViewports { table: VIEWPORT_POINTERS_TABLE, create: 0x580_45B0, refresh: 0x249_3310, allocate: 0x4F9_7130, size: 0x730 },
    // The four render-phase objects, as long as index byte 25 needs.
    grown: &[
        (Site { rva: 0x1D8_86E7, old: &[0xB9, 0x90, 0x2B, 0x00, 0x00] }, 0xC260),
        (Site { rva: 0x32B_0B04, old: &[0xBA, 0x90, 0x2B, 0x00, 0x00] }, 0xC260),
        (Site { rva: 0x1D8_8669, old: &[0xB9, 0xE0, 0x2B, 0x00, 0x00] }, 0xC2A0),
        (Site { rva: 0x32B_9E34, old: &[0xBA, 0xE0, 0x2B, 0x00, 0x00] }, 0xC2A0),
        (Site { rva: 0x1D8_85FF, old: &[0xB9, 0x60, 0x99, 0x00, 0x00] }, 0xC290),
        (Site { rva: 0x329_B604, old: &[0xBA, 0x60, 0x99, 0x00, 0x00] }, 0xC290),
        (Site { rva: 0x1D8_81A5, old: &[0xB9, 0xC0, 0x73, 0x00, 0x00] }, 0x1_1510),
        (Site { rva: 0x329_6154, old: &[0xBA, 0xC0, 0x73, 0x00, 0x00] }, 0x1_1510),
    ],
    reset: (0x51_1AF0, RESET_TABLE),
    particles: Particles {
        alloc: Site { rva: 0x15E_08D1, old: &[0xB9, 0xB0, 0xB7, 0x02, 0x00] },
        free: Site { rva: 0x4AD_E444, old: &[0xBA, 0xB0, 0xB7, 0x02, 0x00] },
        size: 0x2_B7B0,
        constructor: 0x58A_4210,
        arrays: [(0x2_95E8, 4, 0xFF), (0x2_95FC, 4, 0xFF), (0x2_9610, 1, 0)],
        uses: PARTICLE_USES,
    },
    flag_at: 0x1110,
    index_at: 0x1294,
    // Far enough up that an added thread's element lies behind everything
    // of the build's in the arrays that have rows or fields behind them
    // (the dirty words' three rows of six; a phase object's viewports with
    // its other fields after them), and five in a row because rows of five
    // and of six lie back to back: two index bytes 5, 6, 7, 10, 12 or 14
    // apart would share an element.
    added: &[21, 22, 23, 24, 25],
};
