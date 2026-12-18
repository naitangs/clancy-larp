//! The layer's allocator of streamed memory, in place of the title's pager.
//!
//! **What it replaces.** The title's pager hands streamed resources
//! address ranges in two windows (A for the CPU, B for the GPU) and
//! maps pool pages under them with page-mapping calls on its own copy
//! queue. Here the windows are one
//! arena of ordinary title memory, write-watched like any plain reservation
//! (`crate::watch`), and nothing is mapped or unmapped in it: the
//! front end replaces the pager's entry points whole (`apps/clancy`
//! `hooks::stream_pager`) and they call this module. `xmem_pager_init`
//! publishes the arena as both windows, so every address the title derives
//! from them (window B to A and back) is the arena address itself; the
//! title's own windows stay reserved and idle.
//!
//! **The arena.** A reservation of the window's size in the title's own
//! window's address range, made by the runtime as the title's plain
//! reservations are (`clancy_hle` xmem `XMemVirtualAlloc`, registered in
//! `crate::regions`). Its pages are committed where the title's pager
//! mapped pool pages and decommitted where it unmapped them: a block's
//! first pages, as many as its chunk's size rounded to 64 KiB (the title
//! maps no more of a block), and a small page, at the hand-out; all of them
//! when the block or the emptied small page goes back to the free ones
//! (one a storage read still writes: when it leaves its rest). So what the
//! process has committed of the arena is what is handed out, and a title
//! or layer access to memory given back faults as it would on the console
//! once the unmap ran, where it read whatever the next owner wrote. The
//! layer's own reads of title memory at an address it holds from before a
//! release go through the kernel and fail there (`crate::safecopy`). Two
//! of its accesses come after the recording. The rectangle expansion
//! (`crate::draw`) reads its vertices at the submission: a streamed
//! buffer's only where a pipeline got no rectangle stage and its vertex
//! buffer is a piece (the pieces' line counts those reads). It reads a
//! piece's system copy with a copy that fails instead of faulting
//! (`crate::safecopy` `copy_known`): a page decommitted by then leaves the
//! rectangles zeroed and not drawn (counted in the pieces' line), and one
//! handed out again holds the next owner's bytes, as on the console. A
//! read-back's rows (`crate::host` `read_backs`) are written to the
//! address of the title's buffer object, which for a streamed buffer is
//! its piece's and no memory at all (`crate::pieces`).
//!
//! **The shapes.** As the title's pager hands them out:
//! - A chunk of over 61441 bytes gets a block of its own: 64 KiB pages, a
//!   power of two of them, aligned to the block's size, from a buddy
//!   allocator over the arena's pages ([`Buddy`]); the lowest free address
//!   that fits is taken.
//! - A smaller chunk gets 4 KiB slots in a small page (one 64 KiB page of 16
//!   slots); a chunk of the CPU (a resource map's virtual chunk) and one of
//!   the GPU (a physical chunk) never share a page. The first run of free
//!   slots that fits is taken, in the lowest page that has one.
//! - A map with a page count (`small_pages`, the trim of its last virtual
//!   chunk) gives back all of that chunk but its first slots: its page
//!   becomes a small page whose first `small_pages` slots stay handed out.
//!
//! **The budget.** The title's counter `g_mem_stream_pool_used` is kept as
//! the title's pager keeps it, under the title's own lock
//! (`g_xmem_pager_lock`, through the title's lock functions): a block adds
//! its chunk's size rounded to 64 KiB at the map's success, a new small
//! page adds 64 KiB, a small page emptied takes it back. A map whose
//! estimate does not fit under `g_mem_stream_pool_budget` is refused and
//! sets `g_mem_stream_starved`; a new small page is refused when the
//! counter stands at the budget. The peak is kept. This module keeps its
//! own count from what it holds, for the frame line beside the title's.
//!
//! **The loan.** A budget [`lower_budget`] lowered holds the title to less
//! than its console gives it, and while the game runs the title copes by
//! its own means (its fit, its pressure levels). It cannot while it holds
//! the game until the streaming around a point is in (its streaming pause,
//! [`STREAMING_PAUSE`] of `g_sys_pause_q`): with the pool full of what it
//! may not give back, nothing it waits for can come in, and
//! `xmem_stream_pressure_frame_update_q` takes that for a deadlock. Once
//! the pool was refused at its highest pressure level with nothing to give
//! back three times, and the requests it watches neither fell in number
//! nor moved since its last look, it breaks into the debugger while the
//! pause is held: `int3`, exception 0x80000003 at title+0x2279daa in build
//! 1.0.2.1, with `al` = 2 (the pause byte) at the break (#1523). So in that
//! pause a hand-out the lowered budget refuses raises the budget instead
//! (a loan, [`Locked::lend`]): by what the hand-out needs and [`LOAN_STEP`]
//! more, up to a ceiling of the pool's use and the card's room under its
//! target, at most the title's own budget ([`loan_ceiling`]), which every
//! new look at the card in the pause may lower ([`Locked::pause_ceiling`]).
//! The ceiling bounds all the pool's growth in the pause: the budget the
//! title sees stands at most at it, never under the use ([`Locked::settle`]),
//! so a hand-out under the lowered budget and the title's own reservations
//! from the pool are held to the card's room too. The budget is settled so as
//! a hand-out starts, again before each of its loans, and as a hand-out or a
//! release ends: a loan is decided against the very ceiling the budget was
//! just held to, and the title gets its lock back with the budget held to the
//! last look read. A look that comes between two hand-outs or releases is
//! taken at the next. With no figures of the card nothing is lent and
//! nothing held. A map refused after its loans (a
//! later chunk that finds no room, the arena not open) takes them back
//! ([`Locked::unlend`]): only what is handed out stays lent. Once the pause
//! is over the budget goes back at every hand-out and release to the one it
//! rests at, the lowered one or the elastic one where that has risen
//! ([`rest_budget`]): at once where the pause held it under, with the use
//! where it lent past ([`repaid`]), never under the use. The elastic rise is
//! no loan: it is kept apart ([`ELASTIC_NOW`]) and nothing repays it.
//!
//! **The GPU side.** Nothing of the arena is on the card: a buffer whose
//! memory lies in it has a piece of the layer's buffers (`crate::pieces`),
//! made from its bytes there and released when the memory comes back here
//! (a block, a small page's slots), and the ray-tracing structures named
//! in that memory end with it (`crate::rt::released`). Mip levels hold no
//! range of the arena: they are held under handles (`crate::mips`). A
//! loaded texture's bytes come with its chunk and go to the card under a
//! handle at the place; the pages that hold nothing else stay handed out
//! and committed, their content given up (`crate::streamed::placed`). Where
//! the title's pager would have unmapped pages of window B, the texture
//! events hear it (`crate::texevents::unmapped`).
//!
//! **Reads in flight.** The title's pager counts a block's users: a storage
//! read into a block holds it from its enqueue to its batch's poll, so a
//! block released meanwhile is not handed out again until the read is done.
//! Here a block or an emptied small page that a read the layer serves still
//! writes ([`install`]'s question, answered by the storage queue) rests
//! until it does not, and is looked at again before the next block is taken.
//! The title's count leaves at the release, as the title's does.
//!
//! **Checks.** A wrong hand-out corrupts memory silently. Every hand-out is
//! taken from free space only, so two live ones cannot overlap; every
//! release is checked against what is live there (a block of that shape, or
//! slots all handed out), and one that does not match is refused and said
//! loudly ([`breach`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// The pager's page and a small page's slot.
pub const PAGE: usize = 64 << 10;
const SLOT: usize = 4 << 10;
/// The smallest chunk that gets a block of its own (the title's
/// `xmem_pager_alloc_resource_map`: a chunk of 0 to 61441 bytes gets slots).
const BIG: u64 = 61442;
/// Orders of the buddy allocator: blocks of 1 to 2^MAX_ORDER pages.
const MAX_ORDER: usize = 20;

/// Where the title keeps what the allocator works with: offsets resolved to
/// addresses in its image.
#[derive(Clone, Copy, Debug)]
pub struct Title {
    /// `g_xmem_pager_lock` and the title's functions that take and give
    /// it (`fn(&lock)`).
    pub lock: usize,
    pub lock_fn: usize,
    pub unlock_fn: usize,
    /// `g_mem_stream_pool_used`, `g_mem_stream_pool_budget` (eight bytes
    /// each), `g_mem_stream_starved` (a byte) and the peak of the used
    /// count (eight bytes).
    pub used: usize,
    pub budget: usize,
    pub starved: usize,
    pub peak: usize,
    /// `g_mem_stream_category_budgets`: [`CATEGORIES`] budgets of eight
    /// bytes each.
    pub categories: usize,
    /// `g_sys_pause_q`, the title's pause reasons (a byte), of which
    /// [`STREAMING_PAUSE`] is the one the loan goes by; 0: none known (no
    /// loan).
    pub pause: usize,
}

/// The bit of `g_sys_pause_q` held while the title holds the game until
/// the streaming around a point is in (module comment, **The loan**).
/// `sys_pause_update_q` holds a bit for each kind of pause request held,
/// bit 1 for kind 2, and the title makes a request of kind 2 at one site
/// only: the wait for the streaming around a point, while some of what it
/// counts there is not in.
pub const STREAMING_PAUSE: u8 = 1 << 1;

/// The least a loan raises the budget by past what its hand-out needs: room
/// for the next hand-outs of the same wait, and for the title's own
/// reservations from the pool (its jobs' pages, which it refuses itself at
/// the budget) without a loan each.
const LOAN_STEP: u64 = 64 << 20;

/// The title's streaming categories, each with a budget of its own.
const CATEGORIES: usize = 10;

/// Where the title keeps the allocator's lock and counters ([`install`]).
static TITLE: OnceLock<Title> = OnceLock::new();
/// The pool budget the launch asked for, in bytes; 0 for the title's own
/// ([`install`], [`lower_budget`]).
static ASKED: AtomicU64 = AtomicU64::new(0);
/// The title's own pool budget and the one [`lower_budget`] lowered it to,
/// in bytes; both 0 while the title's stands (nothing is lent).
static OWN: AtomicU64 = AtomicU64::new(0);
static LOWERED: AtomicU64 = AtomicU64::new(0);
/// The most the pool may hold in the title's streaming pause held now
/// ([`Locked::pause_ceiling`]), set at the pause's first hand-out or
/// release with figures of the card; 0 while none is set in one.
static CEILING: AtomicU64 = AtomicU64::new(0);
/// The count of looks at the card ([`crate::cardmem::room`]) that
/// [`CEILING`] was last set at.
static CEILING_LOOK: AtomicU64 = AtomicU64::new(0);
/// Loans made since the start ([`Locked::lend`]).
static LOANS: AtomicU64 = AtomicU64::new(0);
/// [`LOANS`] when the budget lent was last said to be back ([`Locked::settle`]).
static REPAID_SAID: AtomicU64 = AtomicU64::new(0);
/// What was said in the streaming pause held now ([`SAID_LENT`],
/// [`SAID_HELD`], [`SAID_BLIND`], [`SAID_PAUSE`]), each once a pause; cleared as it ends.
static PAUSE_SAID: AtomicU8 = AtomicU8::new(0);
const SAID_LENT: u8 = 1;
const SAID_HELD: u8 = 2;
const SAID_BLIND: u8 = 4;
/// The pause's start, with its ceiling.
const SAID_PAUSE: u8 = 8;
/// Whether a storage read the layer serves, not finished, writes `[at, at +
/// len)` (`clancy_hle` dstorage `destination_in_flight`).
static IN_FLIGHT: OnceLock<fn(usize, usize) -> bool> = OnceLock::new();
/// The arena's start and length, from [`open`].
static ARENA: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
/// The length of the reservation [`open`] was given, which the title is told as its windows'
/// size (the arena is its whole 64 KiB pages).
static RESERVED: AtomicUsize = AtomicUsize::new(0);

/// Whether any of `[at, at + len)` lies in the address range of streamed memory: the
/// reservation published as the pager's windows, `[base, base + its size)` as the title tests
/// an address against them (false before [`open`]). No buffer of `crate::rt` that holds
/// ray-tracing structures has a card range that meets it, so a structure's card address is
/// never a prebuilt structure's title address, nor an address the title would rebase as one
/// of its windows'.
pub(crate) fn meets_window(at: u64, len: u64) -> bool {
    let (base, size) = (ARENA[0].load(Relaxed) as u64, RESERVED.load(Relaxed) as u64);
    size != 0 && at < base + size && base < at.saturating_add(len.max(1))
}

/// Whether `[at, at + len)` lies in the arena (none before [`open`]).
pub(crate) fn in_arena(at: usize, len: usize) -> bool {
    let (base, size) = (ARENA[0].load(Relaxed), ARENA[1].load(Relaxed));
    size != 0 && at >= base && at.checked_add(len).is_some_and(|end| end <= base + size)
}

/// The front end replaced the pager's entry points; `title` is where the
/// title keeps its lock and counters, `in_flight` whether a storage read
/// still writes a range, `budget` the pool budget the launch asked for in
/// place of the title's ([`lower_budget`]). Call before the title runs.
pub fn install(title: Title, in_flight: fn(usize, usize) -> bool, budget: Option<u64>) {
    let _ = TITLE.set(title);
    let _ = IN_FLIGHT.set(in_flight);
    ASKED.store(budget.unwrap_or(0), Relaxed);
}

/// The pool budget to lower the title's to: the launch's own where it asked
/// for one, else — on a card whose dedicated memory is under 10 GiB — a
/// third of the smaller of that and the process's current card budget,
/// else none (the title's stands). The classification is by the adapter's
/// physical memory, not the process budget (which moves with other
/// processes and `--card-budget`): a large card under pressure is not a
/// small card. The title's budgets are sized for a console's memory and
/// it asks the system nothing, so on an 8 GB card the unasked-for budget
/// streams past what the card can hold beside the title's other memory
/// and the layer's own heaps; a third leaves that memory its room while
/// staying near the 2500 MB the setup guide recommends there.
/// [`lower_budget`] still only ever lowers.
///
/// Sized by the card (the default since 1.6.4; `CLANCY_STREAM_AUTO=third` keeps the third): a
/// card under 7 GiB gets [`AUTO_SMALL_MB`], one under 10 GiB [`AUTO_MEDIUM_MB`]. The third gave
/// some 1745 MB on 6 GB cards, under the title's own stop at a starved pool (0x80000003 at
/// +0x2279daa, seen at 2000 MB and below), and some 2400 MB on 8 GB cards, where players'
/// logs show the pool full and millions of hand-outs refused a minute (blurry textures that
/// load late); the budgets players found to work were 2200-2500 on 6 GB and 2500-3000 on 8 GB.
fn auto_stream_budget(asked: u64, process_budget: u64, physical: u64, sized: bool) -> u64 {
    if asked != 0 {
        return asked;
    }
    if physical == 0 || physical >= (10 << 30) {
        return 0;
    }
    if sized {
        let mb = if physical < (7 << 30) { AUTO_SMALL_MB } else { AUTO_MEDIUM_MB };
        return mb << 20;
    }
    (process_budget.min(physical) / 3) & !0xFFFF
}

/// The automatic pool budget of a card under 7 GiB (6 GB cards), in MB.
const AUTO_SMALL_MB: u64 = 2300;
/// The automatic pool budget of a card from 7 to 10 GiB (8 GB cards), in MB. 2500 was measured
/// against it for 1.8.4 (`--card-budget 7178`, two runs of each): 37 and 47 million hand-outs
/// refused in 5 minutes against none to 4,839, the 99th percentile frame 47 and 54 ms against 33
/// and 29, and the card's use no lower (the layer's other pools take what the pool gives up).
/// 3000 since 1.8.5, the top of what players found to work: a player's 8 GB card (RTX 5060) kept
/// its textures from going coarse and sharp again with it. Not measured here against 2800.
const AUTO_MEDIUM_MB: u64 = 3000;

/// The automatic pool budget for the host adapter ([`auto_stream_budget`] with no budget asked
/// for), from the system's figures of this moment, the adapter's dedicated memory, the card
/// budget the launch named (`--card-budget`, 0 for none) and whether the adapter's memory is
/// the PC's own (`uma`). 0: the title's budget stands.
///
/// A card is sized by its dedicated memory. An integrated GPU's dedicated memory is only the
/// part of the PC's memory set aside for it (128 MB to a few GB), which says nothing of what
/// it can hold (by it every integrated GPU was lowered as a 6 GB card); it is sized instead by the
/// system's budget of the GPU's memory for this process (`Figures::system`, which a
/// `--card-budget` does not lower). Where the driver does not say which the adapter is, or an
/// integrated GPU has no figures, the title's budget stands. A named card budget below the
/// memory sizes it as a card of that much, as for a card.
///
/// An integrated GPU whose budget is zero has no memory left, and one whose third rounds to
/// zero (under 192 KiB) is near that: 0 would leave the title's whole pool in place, so both
/// get the least automatic budget ([`AUTO_SMALL_MB`]). A card's zero third keeps the title's,
/// as before.
fn auto_stream_budget_for_adapter(
    figures: Option<crate::cardmem::Figures>,
    dedicated: u64,
    named: u64,
    uma: Option<bool>,
    sized: bool,
) -> u64 {
    let Some(uma) = uma else {
        return 0;
    };
    let process = figures.map_or(0, |f| f.budget);
    let mut memory = if uma {
        let Some(figures) = figures else {
            return 0;
        };
        if figures.budget == 0 {
            return AUTO_SMALL_MB << 20;
        }
        figures.system
    } else {
        dedicated
    };
    if named != 0 && named < memory {
        memory = named;
    }
    let budget = auto_stream_budget(0, process, memory, sized);
    if uma && budget == 0 && memory != 0 && memory < (10 << 30) {
        return AUTO_SMALL_MB << 20;
    }
    budget
}

/// The most [`fifths_budget`] gives, in bytes.
const FIFTHS_MOST: u64 = 4000 << 20;
/// The least [`fifths_budget`] gives (at most half the process's budget).
const FIFTHS_LEAST: u64 = 2880 << 20;

/// `CLANCY_STREAM_AUTO_FIFTHS` (off; `1` turns it on): the automatic pool
/// budget of a card from 7 to 10 GiB is [`fifths_budget`] instead of
/// [`AUTO_MEDIUM_MB`]. Read once.
fn stream_auto_fifths() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| clancy_core::switch::on("CLANCY_STREAM_AUTO_FIFTHS"))
}

/// The automatic pool budget of a card of `memory` bytes from 7 to 10 GiB
/// with the process's card budget `process` (`CLANCY_STREAM_AUTO_FIFTHS`):
/// three fifths of the smaller of the two, at most [`FIFTHS_MOST`] and at
/// least [`FIFTHS_LEAST`] (or half the process's budget, if less), and never
/// past two thirds of the process's budget; a multiple of 64 KiB. `None` for
/// another card, or with no process budget.
fn fifths_budget(process: u64, memory: u64) -> Option<u64> {
    if process == 0 || !((7 << 30)..(10 << 30)).contains(&memory) {
        return None;
    }
    let least = FIFTHS_LEAST.min(process / 2);
    let target = (process.min(memory) * 3 / 5).min(FIFTHS_MOST).max(least);
    Some(target.min(process - process.div_ceil(3)) & !0xFFFF)
}

/// Whether the automatic budget is sized by the card ([`auto_stream_budget`]): on unless
/// `CLANCY_STREAM_AUTO=third`.
fn auto_sized() -> bool {
    !std::env::var("CLANCY_STREAM_AUTO").is_ok_and(|v| v.trim().eq_ignore_ascii_case("third"))
}

/// Where the title's pool budget came from: [`BUDGET_TITLES`] until
/// [`lower_budget`] lowers it.
static BUDGET_FROM: AtomicU8 = AtomicU8::new(BUDGET_TITLES);
const BUDGET_TITLES: u8 = 0;
const BUDGET_ASKED: u8 = 1;
const BUDGET_AUTO: u8 = 2;
const BUDGET_RAISED: u8 = 3;

/// [`BUDGET_FROM`] in words, for the refusal line.
fn budget_from(from: u8) -> &'static str {
    match from {
        BUDGET_ASKED => "asked for at launch",
        BUDGET_AUTO => "automatic for this card's memory",
        BUDGET_RAISED => "raised for a card of 14 GiB or more (CLANCY_STREAM_POOL_12G)",
        _ => "the title's own",
    }
}

/// The pool budget [`raised_budget`] gives when none is asked for: 12 GiB.
const RAISED_DEFAULT: u64 = 12 << 30;
/// The most a budget asked for at launch is raised to.
const RAISED_MOST: u64 = 16 << 30;
/// The least dedicated memory of a card whose pool is raised (16 GB cards and up).
const RAISED_MIN_CARD: u64 = 14 << 30;
/// The most 64 KiB pages the title's mip job may be told are free
/// ([`clamp_free_bytes`]).
pub const FREE_PAGES_MOST: u64 = 0x7FFF;

/// The title's mip job's allocation (title+0x20CF700, `fn(free_bytes)`) is
/// detoured to [`clamp_free_bytes`]: without it the pool is never raised.
static FREE_CLAMP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The pool's budget was raised ([`lower_budget`]): the detour clamps from now on.
static RAISED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `CLANCY_STREAM_POOL_12G` (off; `1` turns it on): on a card of 14 GiB or
/// more the title's pool budget, 6236 MB as Series X, is raised to 12 GiB
/// (or to a budget asked for at launch above the title's, up to 16 GiB),
/// within three fifths of the card's memory (three quarters for one asked
/// for) and three quarters of the pager's arena, the category budgets in the
/// same ratio. Only with the title's mip job clamped ([`clamp_free_bytes`]).
/// Read once.
pub fn stream_pool_12g() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = clancy_core::switch::on("CLANCY_STREAM_POOL_12G");
        if on {
            tracing::info!("streamed memory: the pool may be raised past the title's budget on cards of 14 GiB or more (CLANCY_STREAM_POOL_12G)");
        }
        on
    })
}

/// The detour of the title's mip job allocation is in place (or not).
pub fn set_free_clamp(placed: bool) {
    FREE_CLAMP.store(placed, std::sync::atomic::Ordering::Release);
}

/// Whether the pool's budget was raised past the title's ([`stream_pool_12g`]).
pub fn raised() -> bool {
    RAISED.load(std::sync::atomic::Ordering::Acquire)
}

/// The free bytes the title's mip job allocation is given with a raised pool:
/// at most [`FREE_PAGES_MOST`] pages of 64 KiB. The job keeps
/// `free_bytes >> 16` as a 32-bit count and later shifts it back left by 16
/// in 32 bits, which a pool raised past 2 GiB free would overflow into a
/// negative size. A count of zero or less is passed as it is.
pub fn clamp_free_bytes(free_bytes: i64) -> u64 {
    if free_bytes <= 0 {
        free_bytes as u64
    } else {
        ((free_bytes as u64 >> 16).min(FREE_PAGES_MOST)) << 16
    }
}

/// The raised pool budget for a title's `own`, a budget `asked` for at
/// launch (0: none), an arena of `arena` bytes and a card of `card` bytes;
/// `None` where it would be no raise.
fn raised_budget(asked: u64, own: u64, arena: u64, card: u64) -> Option<u64> {
    if own == 0 || card < RAISED_MIN_CARD {
        return None;
    }
    let mut target = if asked > own {
        asked.min(RAISED_MOST).min(card * 3 / 4)
    } else {
        RAISED_DEFAULT.min(card * 3 / 5)
    };
    if arena > 0 {
        target = target.min(arena * 3 / 4);
    }
    let target = target & !0xFFFF;
    (target > own).then_some(target)
}

/// [`lower_budget`] with [`stream_pool_12g`] on a card of 14 GiB or more:
/// whether it dealt with the budget (raised it, or left the title's on
/// purpose) or [`lower_budget`] goes on as without the switch.
fn raise_budget(asked: u64, card: u64) -> bool {
    if !stream_pool_12g() || card < RAISED_MIN_CARD {
        return false;
    }
    let t = title();
    // SAFETY: the title's pool budget, eight bytes in its mapped image.
    let own = unsafe { (t.budget as *const u64).read_volatile() };
    if asked != 0 && asked <= own {
        return false;
    }
    if !FREE_CLAMP.load(std::sync::atomic::Ordering::Acquire) {
        tracing::warn!(
            title_mb = own >> 20,
            "streamed memory: the pool is not raised (CLANCY_STREAM_POOL_12G): the title's mip job allocation is not              detoured to clamp its free pages; the title's budget stays"
        );
        return true;
    }
    let arena = RESERVED.load(Relaxed) as u64;
    let Some(target) = raised_budget(asked, own, arena, card) else {
        tracing::info!(
            title_mb = own >> 20,
            arena_mb = arena >> 20,
            card_mb = card >> 20,
            "streamed memory: the pool is not raised (CLANCY_STREAM_POOL_12G): no room above the title's budget"
        );
        return true;
    };
    RAISED.store(true, std::sync::atomic::Ordering::Release);
    let mut categories = [[0u64; 2]; CATEGORIES];
    for (i, c) in categories.iter_mut().enumerate() {
        let at = (t.categories + i * 8) as *mut u64;
        // SAFETY: the title's ten budgets in its mapped image, as in `lower_budget`.
        unsafe {
            c[0] = at.read_volatile();
            c[1] = ((u128::from(c[0]) * u128::from(target) / u128::from(own)) as u64) & !0xFFFF;
            at.write_volatile(c[1]);
        }
    }
    // SAFETY: the title's pool budget, as above.
    unsafe { (t.budget as *mut u64).write_volatile(target) };
    BUDGET_FROM.store(if asked > own { BUDGET_ASKED } else { BUDGET_RAISED }, Relaxed);
    let mb = |i: usize| categories.iter().map(|c| format!("{:.1}", c[i] as f64 / 1048576.0)).collect::<Vec<_>>().join(", ");
    tracing::info!(
        "streamed memory: the title's pool budget raised from {} MB to {} MB (CLANCY_STREAM_POOL_12G, its mip job's \
         free pages clamped), its category budgets from {} MB to {} MB",
        own >> 20,
        target >> 20,
        mb(0),
        mb(1)
    );
    true
}

/// A category budget under this stays the title's own when the pool's is lowered (1.9).
const SMALL_CATEGORY: u64 = 64 << 20;

/// The budget of a category whose title's own is `own_category`, with the pool's lowered from
/// `own` to `asked`: in the same ratio, a multiple of 64 KiB, but a small one (under
/// [`SMALL_CATEGORY`]) stays the title's. The small ones (16, 8, 16 and 1 MB as Series X)
/// save little lowered, and on 8 GB cards the title crashed in its script interpreter reading a
/// page of a running script that was not there (+0x3de62ca, +0x3de5030), after many streamed
/// loads were refused: what the small categories hold is not known, and the title may not
/// take a refusal there.
fn lowered_category(own_category: u64, asked: u64, own: u64) -> u64 {
    if own_category < SMALL_CATEGORY || own == 0 {
        return own_category;
    }
    ((u128::from(own_category) * u128::from(asked) / u128::from(own)) as u64) & !0xFFFF
}

/// The budget the launch asked for (`clancy run --stream-budget`) takes
/// the place of the title's, with the category budgets lowered in its
/// ratio. Where the launch asked for none and the adapter's dedicated
/// memory is under 10 GiB (an integrated GPU's budget of the PC's memory),
/// a budget sized by it is asked for instead
/// ([`auto_stream_budget_for_adapter`]).
///
/// The title's budgets are constants its graphics init sets by the console
/// it sees (`xmem_set_stream_budgets`: the pool's and one for each
/// category), sized for a console's memory; it asks the system nothing.
/// The card's memory the layer takes for streamed textures and buffers
/// follows what the title streams, so a card with less memory than the
/// console needs the title to stream less, and the budgets are the title's
/// own means for that: its fit lowers the level caps of the lowest
/// priority owners of a category that is over its budget, and a hand-out
/// past the pool's is refused. Lowering the pool's alone would refuse
/// loads without telling the fit what to thin, hence the categories.
///
/// Called from [`open`]: the title's init calls the pager's init right
/// after it has set the budgets and has read the pool's for nothing but
/// that call's arguments, and no hand-out comes before it. A budget is a
/// multiple of 64 KiB, as the title counts its use (a small page is
/// refused where the use equals the budget). Only lower: one at or above
/// the title's leaves the title's, which is the most the pool takes, and says
/// so once ([`above_own_line`]). Either kind of lowered budget, asked for or
/// automatic, is elastic from there ([`set_elastic`]).
fn lower_budget() {
    let asked = ASKED.load(Relaxed) & !0xFFFF;
    let from = if asked != 0 { BUDGET_ASKED } else { BUDGET_AUTO };
    let host = crate::host::host();
    let uma = host.and_then(crate::host::Host::uma);
    if uma == Some(false) {
        // A card budget the launch named below the card's memory sizes it as a card of that much.
        let dedicated = host.map_or(0, crate::host::Host::adapter_memory);
        let named = crate::cardmem::asked();
        let card = if named != 0 && named < dedicated { named } else { dedicated };
        if raise_budget(asked, card) {
            return;
        }
    }
    let source = if asked != 0 {
        "--stream-budget"
    } else if uma == Some(true) {
        "auto for this integrated GPU's memory budget"
    } else {
        "auto for this card's memory"
    };
    // A card budget the launch named (`--card-budget`) below the card's memory sizes it as a
    // card of that much (how a smaller card is played on a larger one to measure it).
    let asked = if asked != 0 {
        asked
    } else {
        let dedicated = host.map_or(0, crate::host::Host::adapter_memory);
        let named = crate::cardmem::asked();
        let figures = crate::cardmem::figures();
        let fifths = (uma == Some(false) && auto_sized() && stream_auto_fifths())
            .then(|| {
                let card = if named != 0 && named < dedicated { named } else { dedicated };
                fifths_budget(figures.map_or(0, |f| f.budget), card)
            })
            .flatten();
        match fifths {
            Some(fifths) => {
                tracing::info!(mb = fifths >> 20, "streamed memory: the automatic budget at three fifths of the card's (CLANCY_STREAM_AUTO_FIFTHS)");
                fifths
            }
            None => auto_stream_budget_for_adapter(figures, dedicated, named, uma, auto_sized()),
        }
    };
    if asked == 0 {
        return;
    }
    let t = title();
    // SAFETY: the title's pool budget, eight bytes in its mapped image.
    let own = unsafe { (t.budget as *const u64).read_volatile() };
    if own == 0 || asked >= own {
        tracing::warn!(asked_mb = asked >> 20, title_mb = own >> 20, "{}", above_own_line(asked, own, source));
        return;
    }
    let mut categories = [[0u64; 2]; CATEGORIES];
    for (i, c) in categories.iter_mut().enumerate() {
        let at = (t.categories + i * 8) as *mut u64;
        // SAFETY: the title's ten budgets, eight bytes each, in its mapped
        // image; its init thread is in the pager's init and nothing reads
        // them before a hand-out.
        unsafe {
            c[0] = at.read_volatile();
            c[1] = lowered_category(c[0], asked, own);
            at.write_volatile(c[1]);
        }
    }
    // SAFETY: the title's pool budget, as above.
    unsafe { (t.budget as *mut u64).write_volatile(asked) };
    OWN.store(own, Relaxed);
    LOWERED.store(asked, Relaxed);
    BUDGET_FROM.store(from, Relaxed);
    set_elastic(asked, own, (ARENA[1].load(Relaxed) as u64) & !0xFFFF);
    let mb = |i: usize| categories.iter().map(|c| format!("{:.1}", c[i] as f64 / 1048576.0)).collect::<Vec<_>>().join(", ");
    tracing::info!(
        "streamed memory: the title's pool budget lowered from {} MB to {} MB ({}), its category budgets from {} MB to {} MB",
        own >> 20,
        asked >> 20,
        source,
        mb(0),
        mb(1)
    );
}

/// The line said once where the budget `asked` for (bytes, from `source`) is
/// not under the title's `own`: nothing is lowered, and nothing raises the pool
/// past the title's own budget either, which the title's pager is held to. On a
/// 12 GB card a budget asked for above the title's 6236 MB changed nothing: the
/// pool used about 3.4 GB of it.
fn above_own_line(asked: u64, own: u64, source: &str) -> String {
    format!(
        "streamed memory: the budget asked for ({source}, {} MB) is not below the title's own pool budget of {} MB, \
         which stays: the pool never takes more than the title's own budget, so a raise above it is ignored",
        asked >> 20,
        own >> 20
    )
}

/// The elastic budget of a pool budget lowered to `lowered` from the title's
/// `own`, in an arena of `arena` bytes: it starts at the lowered one and may
/// rise to the title's own within the arena ("The elastic budget"), whether
/// the lowered one was asked for at launch or set for the card.
fn set_elastic(lowered: u64, own: u64, arena: u64) {
    ELASTIC_MOST.store(own.min(arena).max(lowered), Relaxed);
    ELASTIC_BASE.store(lowered, Relaxed);
    ELASTIC_NOW.store(lowered, Relaxed);
}

/// The arena `[base, base + len)` was reserved (in place of
/// `xmem_pager_init`): hand-outs come from it from now on.
pub fn open(base: usize, len: usize) {
    let pages = (len / PAGE) as u32;
    RESERVED.store(len, Relaxed);
    ARENA[0].store(base, Relaxed);
    ARENA[1].store(pages as usize * PAGE, Relaxed);
    *state() = Some(State::new(base, pages));
    lower_budget();
    tracing::debug!(
        base = format_args!("{base:#x}"),
        len = format_args!("{:#x}", pages as usize * PAGE),
        "streamed memory: the layer's allocator serves the pager's hand-outs from this arena (both of the pager's \
         windows)"
    );
    // A structure buffer made before the range was known may meet it (counted).
    crate::rt::window_opened(base as u64, len as u64);
}

/// The arena of `len` bytes could not be reserved: the pager's windows
/// stay unset (said).
pub fn not_reserved(len: usize) {
    tracing::error!(
        len = format_args!("{len:#x}"),
        "streamed memory: the arena could not be reserved; the pager's windows stay unset"
    );
}

fn title() -> &'static Title {
    TITLE.get().expect("the allocator is installed before the title runs")
}

/// The title's lock, held while this lives.
struct Locked(&'static Title);

impl Locked {
    fn take() -> Locked {
        let t = title();
        // SAFETY: the title's lock function on its lock, as its pager calls it.
        let lock: extern "system" fn(usize) = unsafe { std::mem::transmute(t.lock_fn) };
        lock(t.lock);
        Locked(t)
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        // SAFETY: as above.
        let unlock: extern "system" fn(usize) = unsafe { std::mem::transmute(self.0.unlock_fn) };
        unlock(self.0.lock);
    }
}

impl Locked {
    fn used(&self) -> u64 {
        // SAFETY: the title's counter, eight bytes in its image; written
        // under the lock this holds.
        unsafe { (self.0.used as *const u64).read_volatile() }
    }
    fn set_used(&self, v: u64) {
        // SAFETY: as above.
        unsafe { (self.0.used as *mut u64).write_volatile(v) }
    }
    fn budget(&self) -> u64 {
        // SAFETY: as above.
        unsafe { (self.0.budget as *const u64).read_volatile() }
    }
    fn starve(&self) {
        // SAFETY: the title's flag, a byte in its image.
        unsafe { (self.0.starved as *mut u8).write_volatile(1) }
    }
    fn peak(&self) {
        let used = self.used();
        // SAFETY: the title's peak, eight bytes in its image.
        unsafe {
            let peak = self.0.peak as *mut u64;
            if peak.read_volatile() < used {
                peak.write_volatile(used);
            }
        }
    }
    fn set_budget(&self, v: u64) {
        // SAFETY: the title's pool budget, eight bytes in its image; the
        // title reads it under the lock this holds (its own reservations
        // from the pool, `xmem_pool_reserve_q`, take the same lock).
        unsafe { (self.0.budget as *mut u64).write_volatile(v) }
    }
    /// Whether the title is known to be outside its streaming pause
    /// ([`STREAMING_PAUSE`]): false where its pause byte is not known. Not
    /// gone by `CLANCY_STREAM_LOAN`, which is the loan's switch alone.
    fn outside_streaming_pause(&self) -> bool {
        // SAFETY: as in `streaming_pause`.
        self.0.pause != 0 && unsafe { (self.0.pause as *const u8).read_volatile() } & STREAMING_PAUSE == 0
    }

    /// Whether the title holds its streaming pause ([`STREAMING_PAUSE`]);
    /// never with `CLANCY_STREAM_LOAN=0` ([`stream_loan_on`]), which leaves
    /// the lowered budget as before the loan.
    fn streaming_pause(&self) -> bool {
        if !stream_loan_on() {
            return false;
        }
        // SAFETY: the title's pause reasons, a byte in its image, written
        // under the title's own lock of its pause requests: a read without
        // it sees the byte before or after a change, either of which is a
        // state the title was in.
        self.0.pause != 0 && unsafe { (self.0.pause as *const u8).read_volatile() } & STREAMING_PAUSE != 0
    }

    /// A hand-out of `asked` bytes does not fit under the budget as the
    /// hand-out's settle left it. The budget is settled again first
    /// ([`Locked::settle`]): a look at the card or a change of the pause
    /// since then is taken before anything is decided, and a loan is decided
    /// against the very ceiling that settle held the budget to, never with
    /// the budget over it (review on #2203). Then true where the hand-out fits
    /// under the budget so settled; in the title's streaming pause, true
    /// where the budget is raised to fit it ([`loan`]); false (the hand-out
    /// is refused) outside the pause, where no budget was lowered, with no
    /// figures of the card, or where it would not fit under the pause's
    /// ceiling ([`Locked::pause_ceiling`]). The first loan of a pause is
    /// said, and a pause with no figures to lend by.
    fn lend(&self, asked: u64) -> bool {
        #[cfg(test)]
        tests::at_lend();
        let pause = self.settle();
        let Some(need) = self.used().checked_add(asked) else {
            return false;
        };
        if need <= self.budget() {
            return true;
        }
        let mb = |b: u64| b >> 20;
        let (ceiling, room) = match pause {
            Pause::Off => return false,
            Pause::Blind => {
                if PAUSE_SAID.fetch_or(SAID_BLIND, Relaxed) & SAID_BLIND == 0 {
                    tracing::info!(
                        "streamed memory: the title holds the game for the streaming around a point and its pool is \
                         full at {} MB, with no figures of the card's memory: nothing is lent in this pause",
                        mb(self.used())
                    );
                }
                return false;
            }
            Pause::Held { ceiling, room } => (ceiling, room),
        };
        let Some(to) = loan(self.used(), asked, self.budget(), ceiling) else {
            return false;
        };
        if PAUSE_SAID.fetch_or(SAID_LENT, Relaxed) & SAID_LENT == 0 {
            tracing::info!(
                budget_mb = mb(self.budget()),
                own_mb = mb(OWN.load(Relaxed)),
                card_room_mb = mb(room),
                past_room = loan_past_room(),
                "streamed memory: the title holds the game for the streaming around a point and its pool is full at \
                 {} MB: hand-outs past the budget are lent in this pause up to {} MB, its use and the card's room \
                 (so that it does not take the pool for deadlocked)",
                mb(self.used()),
                mb(ceiling)
            );
        }
        self.set_budget(to);
        LOANS.fetch_add(1, Relaxed);
        true
    }

    /// The most the pool may hold in the title's streaming pause
    /// ([`loan_ceiling`]), by the card's `room` at the `look` a settle took
    /// ([`crate::cardmem::room`]): set at the pause's first hand-out or
    /// release with figures of the card, then at every new look lowered to
    /// what that look gives with the use then, never raised and never under
    /// the use. A ceiling of one look would not see the room fall as the
    /// card's other memory grows over a long pause. Taking a look's room
    /// again with the use grown since would count that growth twice before
    /// the card shows it, so only a new look moves the ceiling, and only
    /// down: the pool's own loads, once on the card, take from the room what
    /// they add to the use, and leave the sum where it was.
    fn pause_ceiling(&self, look: u64, room: u64) -> u64 {
        let ceiling = CEILING.load(Relaxed);
        if ceiling != 0 && CEILING_LOOK.load(Relaxed) == look {
            return ceiling;
        }
        let used = self.used();
        let fresh = pause_ceiling_for(used, OWN.load(Relaxed), Some(room), loan_past_room());
        let ceiling = if ceiling == 0 { fresh } else { ceiling.min(fresh).max(used) };
        CEILING.store(ceiling, Relaxed);
        CEILING_LOOK.store(look, Relaxed);
        ceiling
    }

    /// The budget and the count of loans now, for [`Locked::unlend`].
    fn loans(&self) -> (u64, u64) {
        (self.budget(), LOANS.load(Relaxed))
    }

    /// A hand-out refused after loans made for it ([`Locked::lend`]) leaves
    /// nothing handed out: the budget goes back to what it was `before`
    /// them ([`Locked::loans`], taken under the same hold of the lock), and
    /// so does the count of loans. Never under the use: the title's count is
    /// back where it was then, and at most the budget then. The hand-out's
    /// last settle ([`alloc_map`]) then keeps it to the pause as it is by
    /// then.
    fn unlend(&self, before: (u64, u64)) {
        LOANS.store(before.1, Relaxed);
        if self.budget() != before.0 {
            self.set_budget(before.0.max(self.used().saturating_add(0xFFFF) & !0xFFFF));
        }
    }

    /// The budget the title sees, kept to its streaming pause; at every
    /// hand-out and release. In the pause, with a lowered budget and figures
    /// of the card, the budget stands at most at the pause's ceiling, never
    /// under the use ([`Locked::pause_ceiling`]): the card's room bounds all
    /// the pool's growth in the pause, not only what a loan lets past the
    /// lowered budget ([`Locked::lend`]), but also the hand-outs that fit
    /// under it and the title's own reservations from the pool, which it
    /// checks against the budget itself. With no figures the budget is left
    /// as it stands, as without the pause. Once the pause is over the budget
    /// goes back to the lowered one: at once where the pause held it under,
    /// with the use where it lent past ([`repaid`]). Said once a pause where
    /// the pause held the budget under the lowered one, and at the end of a
    /// pause where anything was said in it. The pause byte and the card's
    /// room are read once each, and what was found is given back ([`Pause`]):
    /// a loan is decided by it ([`Locked::lend`]), so by the ceiling the
    /// budget was held to.
    fn settle(&self) -> Pause {
        let lowered = LOWERED.load(Relaxed);
        if lowered == 0 {
            return Pause::Off;
        }
        let budget = self.budget();
        let mb = |b: u64| b >> 20;
        if !self.streaming_pause() {
            let rest = rest_budget();
            if CEILING.load(Relaxed) == 0 && budget == rest && PAUSE_SAID.load(Relaxed) == 0 {
                return Pause::Off;
            }
            CEILING.store(0, Relaxed);
            if PAUSE_SAID.swap(0, Relaxed) != 0 {
                tracing::info!(
                    loans = LOANS.load(Relaxed),
                    "streamed memory: the title's streaming pause is over with the budget at {} MB (in use {} MB); \
                     it goes back to {} MB{}",
                    mb(budget),
                    mb(self.used()),
                    mb(rest),
                    if budget > rest { " as the use falls" } else { "" }
                );
            }
            let to = if budget < rest { rest } else { repaid(budget, rest, self.used()) };
            if to != budget {
                self.set_budget(to);
                // Said once for the loans made since the last time it was said.
                let loans = LOANS.load(Relaxed);
                if budget > rest && to == rest && REPAID_SAID.swap(loans, Relaxed) != loans {
                    tracing::info!("streamed memory: the budget lent is back at {} MB", mb(rest));
                }
            }
            return Pause::Off;
        }
        let (look, room) = crate::cardmem::room();
        // With no figures of the card: blind, unless lent past the card's room anyway.
        let room = match room {
            Some(room) => room,
            None if loan_past_room() => 0,
            None => return Pause::Blind,
        };
        let ceiling = self.pause_ceiling(look, room);
        let used = self.used();
        if PAUSE_SAID.fetch_or(SAID_PAUSE, Relaxed) & SAID_PAUSE == 0 {
            tracing::info!(
                used_mb = mb(used),
                budget_mb = mb(budget),
                ceiling_mb = mb(ceiling),
                card_room_mb = mb(room),
                past_room = loan_past_room(),
                "streamed memory: the title holds the game for the streaming around a point"
            );
        }
        // In 64 KiB, as every budget: the ceiling down to one, the use up.
        let held = (ceiling & !0xFFFF).max(used.saturating_add(0xFFFF) & !0xFFFF);
        if budget > held {
            self.set_budget(held);
            if held < lowered && PAUSE_SAID.fetch_or(SAID_HELD, Relaxed) & SAID_HELD == 0 {
                tracing::info!(
                    card_room_mb = mb(room),
                    "streamed memory: the title holds the game for the streaming around a point with {} MB of its \
                     pool in use: its budget stands at {} MB in this pause, under the {} MB asked for, so that the \
                     pool does not grow past the card's room",
                    mb(used),
                    mb(held),
                    mb(lowered)
                );
            }
        }
        Pause::Held { ceiling, room }
    }
}

/// The title's streaming pause as a settle found it ([`Locked::settle`]):
/// what a loan is decided by.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pause {
    /// No budget lowered, or no streaming pause held: nothing is lent.
    Off,
    /// The pause held, with no figures of the card: nothing is lent or held.
    Blind,
    /// The pause held, with the pool's `ceiling` ([`Locked::pause_ceiling`])
    /// that the budget was held to, and the card's `room` at its look.
    Held { ceiling: u64, room: u64 },
}

/// The budget a hand-out of `asked` bytes raises the pool's to while the
/// title holds its streaming pause, with `used` in use: enough for it and
/// [`LOAN_STEP`] more, never under `budget`, and never over `ceiling`, not
/// even where `budget` stands over it (review on #2203: it comes down to the
/// ceiling); `None` where the hand-out would not fit under `ceiling` (it is
/// refused). Multiples of 64 KiB, as the title counts its use: the ceiling
/// is taken down to one first, so a loan is never rounded under what it
/// lends for.
fn loan(used: u64, asked: u64, budget: u64, ceiling: u64) -> Option<u64> {
    let ceiling = ceiling & !0xFFFF;
    let need = used.checked_add(asked)?;
    (need <= ceiling).then(|| (need.saturating_add(LOAN_STEP) & !0xFFFF).max(budget).min(ceiling))
}

/// The most the pool may hold in a streaming pause, at a look at the card:
/// what it holds (`used`, the title's count of all its pages, of the CPU's
/// chunks and of the GPU's) and as much more as the card has `room` for
/// under its target, at most the title's `own` budget; never under `used`,
/// so no page held is taken from the pool. The room is the card's free
/// memory past everything on it, the GPU-backed part of the pool included,
/// so it is added to the use. Never to the budget: the part of the budget
/// over the use holds nothing, on the card or anywhere. A hand-out's kind
/// is not known when the budget is raised for the next ones, so all growth
/// is counted against the room, though the CPU's chunks take none of it.
/// With no figures from the system (`room` `None`) nothing past `used`.
fn loan_ceiling(used: u64, own: u64, room: Option<u64>) -> u64 {
    let Some(room) = room else { return used };
    (own.min(used.saturating_add(room)) & !0xFFFF).max(used)
}

/// The ceiling of a streaming pause at a look at the card ([`loan_ceiling`]);
/// with `past_room` ([`loan_past_room`]) the title's `own` budget whatever
/// the card's room: the title is held until its streaming is done, and a
/// pool kept under its use and the card's room leaves it held until its own
/// deadlock check ends the game. Past the room the system moves other card
/// memory out (a slower frame), which is what the game would have had.
fn pause_ceiling_for(used: u64, own: u64, room: Option<u64>, past_room: bool) -> u64 {
    let by_room = loan_ceiling(used, own, room);
    if past_room { by_room.max(own & !0xFFFF) } else { by_room }
}

/// The budget the title's rests at out of its streaming pause, in bytes: the
/// lowered one, or the elastic one where that has risen past it
/// ([`ELASTIC_NOW`]). A loan is repaid down to it, never under it.
fn rest_budget() -> u64 {
    LOWERED.load(Relaxed).max(ELASTIC_NOW.load(Relaxed))
}

/// The budget once the streaming pause is over, with `used` in use: down
/// to the use (in 64 KiB) or to the `lowered` one (the budget it rests at,
/// [`rest_budget`]), whichever is more, and never up.
fn repaid(budget: u64, lowered: u64, used: u64) -> u64 {
    budget.min(lowered.max(used.saturating_add(0xFFFF) & !0xFFFF))
}

/// What a block was handed out for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// A resource map's virtual chunk: the CPU's.
    Cpu,
    /// A physical chunk: the GPU's.
    Gpu,
}

#[derive(Clone, Copy, Debug)]
struct Block {
    order: u8,
    kind: Kind,
    /// Its first pages that are committed: its chunk's.
    committed: u32,
}

/// A small page: whether it holds GPU chunks, and which of its 16 slots are
/// handed out.
#[derive(Clone, Copy, Debug)]
struct Small {
    gpu: bool,
    used: u16,
}

/// The longest run of free slots in a small page's bitmap: its start and
/// length.
fn longest_free(used: u16) -> (u32, u32) {
    let (mut best, mut at, mut run) = ((0, 0), 0, 0);
    for slot in 0..16 {
        if used >> slot & 1 == 0 {
            if run == 0 {
                at = slot;
            }
            run += 1;
            if run > best.1 {
                best = (at, run);
            }
        } else {
            run = 0;
        }
    }
    best
}

/// The first run of `n` free slots in a small page's bitmap.
fn first_fit(used: u16, n: u32) -> Option<u32> {
    let mask = ((1u32 << n) - 1) as u16;
    (0..=16 - n).find(|&slot| used & (mask << slot) == 0)
}

/// The buddy allocator over the arena's pages: free blocks by order, each
/// at a page aligned to its size.
struct Buddy {
    free: Vec<BTreeSet<u32>>,
}

impl Buddy {
    fn new(pages: u32) -> Buddy {
        let mut free = vec![BTreeSet::new(); MAX_ORDER + 1];
        let mut at = 0u32;
        while at < pages {
            let order = (0..=MAX_ORDER as u32)
                .rev()
                .find(|&k| at.is_multiple_of(1 << k) && at as u64 + (1u64 << k) <= pages as u64)
                .unwrap_or(0);
            free[order as usize].insert(at);
            at += 1 << order;
        }
        Buddy { free }
    }

    /// A block of 2^`order` pages: the lowest free one that fits.
    fn take(&mut self, order: usize) -> Option<u32> {
        let (mut k, at) =
            (order..=MAX_ORDER).filter_map(|k| Some((k, *self.free[k].first()?))).min_by_key(|&(_, at)| at)?;
        self.free[k].remove(&at);
        while k > order {
            k -= 1;
            self.free[k].insert(at + (1 << k));
        }
        Some(at)
    }

    fn give(&mut self, mut at: u32, mut order: usize) {
        while order < MAX_ORDER {
            let buddy = at ^ (1 << order);
            if !self.free[order].remove(&buddy) {
                break;
            }
            at = at.min(buddy);
            order += 1;
        }
        self.free[order].insert(at);
    }
}

/// The order of the block for `bytes`: the power of two of pages that holds
/// them.
fn order_for(bytes: u64) -> usize {
    let pages = bytes.div_ceil(PAGE as u64).max(1);
    pages.next_power_of_two().trailing_zeros() as usize
}

fn round64k(bytes: u64) -> u64 {
    bytes.wrapping_add(0xFFFF) & !0xFFFF
}

struct State {
    base: usize,
    pages: u32,
    buddy: Buddy,
    /// Live blocks by first page.
    blocks: BTreeMap<u32, Block>,
    /// Small pages by page, and per class (CPU 0, GPU 1) and longest free
    /// run (1 to 16) the pages that have it.
    small: BTreeMap<u32, Small>,
    runs: [[BTreeSet<u32>; 17]; 2],
    /// Blocks given back while a storage read still wrote them (first
    /// page, order and committed pages): free again once it does not
    /// ([`State::settle`]).
    resting: Vec<(u32, usize, u32)>,
    /// What is handed out, by the allocator's own count: blocks of chunks
    /// (their chunks' bytes rounded to 64 KiB), small pages (64 KiB each).
    counted: u64,
}

/// Settles resting blocks in place, keeping the vector's allocation for later waits.
fn settle_resting(
    resting: &mut Vec<(u32, usize, u32)>,
    mut written: impl FnMut(u32, usize) -> bool,
    mut release: impl FnMut(u32, usize, u32),
) {
    let mut i = 0;
    while i < resting.len() {
        let (page, order, committed) = resting[i];
        if written(page, order) {
            i += 1;
        } else {
            // Resting ranges are independent; their order does not affect release.
            resting.swap_remove(i);
            release(page, order, committed);
        }
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

impl State {
    fn new(base: usize, pages: u32) -> State {
        State {
            base,
            pages,
            buddy: Buddy::new(pages),
            blocks: BTreeMap::new(),
            small: BTreeMap::new(),
            runs: std::array::from_fn(|_| std::array::from_fn(|_| BTreeSet::new())),
            resting: Vec::new(),
            counted: 0,
        }
    }

    fn address(&self, page: u32) -> usize {
        self.base + page as usize * PAGE
    }

    /// The arena page of `address`, if it lies in the arena.
    fn page_of(&self, address: usize) -> Option<u32> {
        let off = address.checked_sub(self.base)?;
        let page = (off / PAGE) as u32;
        (page < self.pages).then_some(page)
    }

    /// Whether a storage read still writes the block of 2^`order` pages at
    /// `page`. Asks the scheduler's destination index with the allocator's
    /// lock held: counted, with its time.
    fn written(&self, page: u32, order: usize) -> bool {
        Self::written_at(self.base, page, order)
    }

    fn written_at(base: usize, page: u32, order: usize) -> bool {
        let Some(f) = IN_FLIGHT.get() else { return false };
        let started = std::time::Instant::now();
        let written = f(base + page as usize * PAGE, PAGE << order);
        add(IN_FLIGHT_ASKS, 1);
        add(IN_FLIGHT_NS, started.elapsed().as_nanos() as u64);
        written
    }

    /// A block nothing holds any more, its first `committed` pages
    /// committed, goes back to the free ones and its pages to the system,
    /// unless a storage read still writes it: then it rests as it is.
    fn give(&mut self, page: u32, order: usize, committed: u32) {
        if self.written(page, order) {
            self.resting.push((page, order, committed));
            add(RESTED, 1);
        } else {
            self.decommit(page, committed);
            self.buddy.give(page, order);
        }
    }

    /// The resting blocks whose reads are done go back to the free ones.
    fn settle(&mut self) {
        let base = self.base;
        let (resting, buddy) = (&mut self.resting, &mut self.buddy);
        settle_resting(
            resting,
            |page, order| Self::written_at(base, page, order),
            |page, order, committed| {
                Self::decommit_at(base, page, committed);
                buddy.give(page, order);
            },
        );
    }

    /// Commits `pages` pages from `page`, which a hand-out takes from the
    /// free ones (none of them committed); false if the host refused.
    fn commit(&self, page: u32, pages: u32) -> bool {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, PAGE_READWRITE, VirtualAlloc};
        let _zone = clancy_tracy::zone_fine!("streamed: arena pages committed");
        let started = std::time::Instant::now();
        let (at, len) = (self.address(page), pages as usize * PAGE);
        // SAFETY: inside the arena's reservation, which is ours.
        let done = unsafe { VirtualAlloc(at as *const _, len, MEM_COMMIT, PAGE_READWRITE) };
        add(SYSTEM_NS, started.elapsed().as_nanos() as u64);
        if done.is_null() {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_COMMITMENT_LIMIT) {
                COMMIT_LIMIT_REFUSALS.fetch_add(1, Relaxed);
            }
            // Said in full the first times: at the system's commit limit the
            // title tries again and again, and each try was an error line.
            if COMMIT_REFUSALS_SAID.fetch_add(1, Relaxed) < COMMIT_REFUSALS_SAY {
                tracing::error!(
                    at = format_args!("{at:#x}"),
                    len = format_args!("{len:#x}"),
                    error = error.to_string(),
                    "streamed memory: the host refused to commit pages of the arena; the hand-out is refused"
                );
            }
            return false;
        }
        add(COMMITS, 1);
        COMMITTED.fetch_add(len as u64, Relaxed);
        true
    }

    /// The `pages` committed pages from `page`, of a block that goes back
    /// to the free ones, go back to the system. Refused (said): they stay
    /// committed and counted, a later hand-out's commit finds them so, and
    /// the count of committed bytes runs high by them from then on.
    fn decommit(&self, page: u32, pages: u32) {
        Self::decommit_at(self.base, page, pages);
    }

    fn decommit_at(base: usize, page: u32, pages: u32) {
        use windows_sys::Win32::System::Memory::{MEM_DECOMMIT, VirtualFree};
        let _zone = clancy_tracy::zone_fine!("streamed: arena pages decommitted");
        let started = std::time::Instant::now();
        let (at, len) = (base + page as usize * PAGE, pages as usize * PAGE);
        // SAFETY: pages of the arena's reservation that nothing is handed
        // out in and no storage read writes (`give`, `settle`).
        let done = unsafe { VirtualFree(at as *mut _, len, MEM_DECOMMIT) } != 0;
        add(SYSTEM_NS, started.elapsed().as_nanos() as u64);
        if !done {
            tracing::error!(
                at = format_args!("{at:#x}"),
                len = format_args!("{len:#x}"),
                error = std::io::Error::last_os_error().to_string(),
                "streamed memory: the host refused to decommit pages of the arena; they stay committed"
            );
            return;
        }
        add(DECOMMITS, 1);
        COMMITTED.fetch_sub(len as u64, Relaxed);
    }

    /// A block that holds `bytes`, handed out as `kind`: it counts `bytes`
    /// (a multiple of 64 KiB).
    fn block(&mut self, bytes: u64, kind: Kind) -> Option<usize> {
        let order = order_for(bytes);
        self.settle();
        let Some(page) = self.buddy.take(order) else {
            refuse(REFUSED_ROOM, round64k(bytes));
            return None;
        };
        let committed = (round64k(bytes) / PAGE as u64) as u32;
        if !self.commit(page, committed) {
            self.buddy.give(page, order);
            refuse(REFUSED_ROOM, round64k(bytes));
            return None;
        }
        self.blocks.insert(page, Block { order: order as u8, kind, committed });
        self.counted += round64k(bytes);
        Some(self.address(page))
    }

    /// Gives back the block at `address` that was handed out as `kind` for
    /// `bytes`: its bytes counted, or None (said) if no such block is live.
    fn unblock(&mut self, address: usize, bytes: u64, kind: Kind, what: &str) -> Option<Block> {
        let page = self.page_of(address).filter(|&p| self.address(p) == address);
        let Some((page, b)) = page.and_then(|p| Some((p, *self.blocks.get(&p)?))) else {
            breach(format_args!("{what}: {address:#x}+{bytes:#x} is no block handed out; nothing is given back"));
            return None;
        };
        if b.kind != kind || (PAGE << b.order) < round64k(bytes) as usize {
            breach(format_args!(
                "{what}: {address:#x}+{bytes:#x} does not match the block handed out there ({:?}, {:#x} bytes); \
                 nothing is given back",
                b.kind,
                PAGE << b.order
            ));
            return None;
        }
        // The buffers whose memory lies in it have their pieces released, and the
        // ray-tracing structures named in it end, before the block is given back
        // (decommitted, or free to hand out): a read of a piece's copy made at a
        // submission holds the pieces' lock and is waited for here (lock order:
        // this one, then the pieces').
        crate::pieces::released(address, PAGE << b.order);
        crate::rt::released(address, PAGE << b.order);
        self.blocks.remove(&page);
        self.give(page, b.order as usize, b.committed);
        self.counted = self.counted.saturating_sub(round64k(bytes));
        Some(b)
    }

    fn index(&mut self, page: u32, s: Small, on: bool) {
        let run = if s.used == u16::MAX { 0 } else { longest_free(s.used).1 } as usize;
        if run == 0 {
            return;
        }
        let set = &mut self.runs[usize::from(s.gpu)][run];
        if on {
            set.insert(page);
        } else {
            set.remove(&page);
        }
    }

    fn set_small(&mut self, page: u32, s: Small) {
        if let Some(old) = self.small.insert(page, s) {
            self.index(page, old, false);
        }
        self.index(page, s, true);
    }

    /// `n` slots (1 to 16) in a small page of the class, from an existing
    /// page if one has them; a new page adds 64 KiB to the title's count,
    /// unless it stands at the budget.
    fn slots(&mut self, t: &Locked, n: u32, gpu: bool) -> Option<usize> {
        if n <= 15 {
            let found = (n as usize..=16)
                .filter_map(|run| self.runs[usize::from(gpu)][run].first().copied())
                .min();
            if let Some(page) = found {
                let mut s = self.small[&page];
                let slot = first_fit(s.used, n).expect("a page indexed by its longest free run has it");
                s.used |= (((1u32 << n) - 1) as u16) << slot;
                self.set_small(page, s);
                return Some(self.address(page) + slot as usize * SLOT);
            }
        }
        let asked = u64::from(n) * SLOT as u64;
        // At or past it: a budget stepping back from a loan stands at the
        // use, never under it ([`repaid`]), but no small page may take the
        // use past it.
        if t.used() >= t.budget() && !t.lend(PAGE as u64) {
            refuse(REFUSED_BUDGET, asked);
            return None;
        }
        self.settle();
        let Some(page) = self.buddy.take(0) else {
            refuse(REFUSED_ROOM, asked);
            return None;
        };
        if !self.commit(page, 1) {
            self.buddy.give(page, 0);
            refuse(REFUSED_ROOM, asked);
            return None;
        }
        t.set_used(t.used() + PAGE as u64);
        self.counted += PAGE as u64;
        self.set_small(page, Small { gpu, used: ((1u32 << n) - 1) as u16 });
        add(SMALL_PAGES, 1);
        Some(self.address(page))
    }

    /// Gives back `n` slots from `address` (the title's
    /// `xmem_pager_free_small`): a page handed out as a one-page block
    /// becomes a small page first, all of its slots handed out; a small page
    /// emptied goes back, and takes 64 KiB from the title's count.
    fn unslot(&mut self, t: &Locked, address: usize, n: u32, what: &str) {
        let Some(page) = self.page_of(address) else {
            breach(format_args!("{what}: {address:#x} is outside the arena; nothing is given back"));
            return;
        };
        let slot = ((address - self.address(page)) / SLOT) as u32;
        if n == 0 || slot + n > 16 || !address.is_multiple_of(SLOT) {
            breach(format_args!(
                "{what}: {n} slots from {address:#x} do not lie in one small page; nothing is given back"
            ));
            return;
        }
        if !self.small.contains_key(&page) {
            match self.blocks.get(&page) {
                Some(b) if b.order == 0 => {
                    let gpu = b.kind == Kind::Gpu;
                    self.blocks.remove(&page);
                    // Its 64 KiB stay counted, as the small page's.
                    self.set_small(page, Small { gpu, used: u16::MAX });
                    add(MADE_SMALL, 1);
                }
                _ => {
                    breach(format_args!(
                        "{what}: {n} slots from {address:#x}, a page that is no small page; nothing is given back"
                    ));
                    return;
                }
            }
        }
        let mut s = self.small[&page];
        let mask = (((1u32 << n) - 1) as u16) << slot;
        if s.used & mask != mask {
            breach(format_args!(
                "{what}: {n} slots from {address:#x}, of which some were not handed out (page {:#06x}); nothing is \
                 given back",
                s.used
            ));
            return;
        }
        s.used &= !mask;
        // The buffers whose memory lies in the slots have their pieces
        // released, and the ray-tracing structures named in them end.
        crate::pieces::released(address, (n as usize) << 12);
        crate::rt::released(address, (n as usize) << 12);
        if s.used != 0 {
            self.set_small(page, s);
            return;
        }
        self.index(page, self.small[&page], false);
        self.small.remove(&page);
        self.give(page, 0, 1);
        t.set_used(t.used().wrapping_sub(PAGE as u64));
        self.counted = self.counted.saturating_sub(PAGE as u64);
        add(SMALL_EMPTIED, 1);
        // The title's pager unmaps it for both processors.
        let at = self.address(page);
        crate::texevents::unmapped(at, PAGE);
    }
}

/// A chunk of a resource map, 24 bytes from +16: `{source, destination,
/// size}`; the virtual chunks first.
///
/// # Safety
/// `map` is a live resource map with at least `i + 1` chunks.
unsafe fn chunk(map: *mut u8, i: usize) -> *mut u64 {
    // SAFETY: by the contract.
    unsafe { map.add(16 + 24 * i).cast::<u64>() }
}

/// In place of `xmem_pager_alloc_resource_map(cmds, map)`: every chunk of
/// the map gets its memory (the destination of each written in the map,
/// the map's base the first chunk's), or none does. True if they did.
///
/// # Safety
/// `map` is the title's resource map (`virtual_count` at +0,
/// `physical_count` at +1, the base at +8, the chunks from +16), alive and
/// the caller's for the call.
pub unsafe fn alloc_map(map: *mut u8) -> bool {
    let t = Locked::take();
    // SAFETY: by the contract.
    let done = unsafe { alloc_map_locked(&t, map) };
    // However the hand-out ended, the title gets its lock back with the
    // budget settled by the pause and the card's room as they are now: a
    // look or a change of the pause that came while it ran, or loans taken
    // back, are not left to the next hand-out or release (review on #2203).
    t.settle();
    drop(t);
    if done {
        REFUSAL_STREAK.set((0, 0));
    } else if past_refusal_burst(GIVEN_BACK.load(Relaxed)) {
        // Out of the title's lock: the threads that give memory back get it and the core.
        std::thread::yield_now();
    }
    done
}

/// Releases that gave memory back ([`free_map`]): a thread refused again and
/// again with none of these between its tries asks for what is not there.
static GIVEN_BACK: AtomicU64 = AtomicU64::new(0);

/// Refusals in a row on one thread with nothing given back between them
/// before it yields its core on each further one. A short run (the title
/// trying a smaller level of detail) goes back to it at once.
const REFUSAL_BURST: u32 = 16;

thread_local! {
    /// This thread's refusals in a row, and the count of [`GIVEN_BACK`] at the last one.
    static REFUSAL_STREAK: std::cell::Cell<(u64, u32)> = const { std::cell::Cell::new((0, 0)) };
}

/// Counts a refusal of this thread's, `given_back` the count of releases
/// that gave memory back as it is now; true once the streak is past
/// [`REFUSAL_BURST`].
///
/// With the pool full, the title's streaming threads (its frame thread
/// among them) try their hand-outs again in a tight loop, each try taking
/// the title's lock and a core from the threads that would free memory. Past
/// the burst the refused thread yields: a yield returns at once when no other
/// thread is ready to run, and never sleeps out a timer tick as a timed wait
/// would (about 15.6 ms on Windows), so the title's frame thread is never held.
/// A release in between starts the streak again.
fn past_refusal_burst(given_back: u64) -> bool {
    let (seen, streak) = REFUSAL_STREAK.get();
    let streak = if streak == 0 || seen != given_back { 1 } else { streak.saturating_add(1) };
    REFUSAL_STREAK.set((given_back, streak));
    streak > REFUSAL_BURST
}

/// [`alloc_map`] under the title's lock, `t`.
///
/// # Safety
/// As [`alloc_map`].
unsafe fn alloc_map_locked(t: &Locked, map: *mut u8) -> bool {
    // SAFETY: the map's header and chunks, by the contract.
    let (virtuals, physicals) = unsafe { (usize::from(map.read()), usize::from(map.add(1).read())) };
    let count = virtuals + physicals;
    // SAFETY: as above.
    let size = |i: usize| unsafe { chunk(map, i).add(2).read_unaligned() };
    // The title's estimate before any hand-out: blocks by their 64 KiB, the
    // slots of the small chunks (4 KiB each, summed in 32 bits) by the 64
    // KiB pages they would fill together.
    let (mut slots, mut blocks) = (0u32, 0u64);
    for i in 0..count {
        let s = size(i);
        if s.wrapping_add(4095) < 0x10000 {
            slots = slots.wrapping_add((s.wrapping_add(4095) & 0xF000) as u32);
        } else {
            blocks = blocks.wrapping_add(round64k(s));
        }
    }
    let total = blocks.wrapping_add(u64::from(slots.wrapping_add(0xFFFF) & 0xFFFF_0000));
    t.settle();
    // As the budget stands before any loan of this map's (for the map, or
    // for a new small page of it): a map refused after them takes them back.
    let before = t.loans();
    if t.used().wrapping_add(total) > t.budget() && !t.lend(total) {
        t.starve();
        refuse(REFUSED_BUDGET, total);
        return false;
    }
    let mut g = state();
    let Some(st) = g.as_mut() else {
        t.unlend(before);
        breach(format_args!("a resource map's hand-out before the arena was opened; it is refused"));
        return false;
    };
    // Every commit of the arena is made under the state's lock, held here.
    let limit_refusals = COMMIT_LIMIT_REFUSALS.load(Relaxed);
    let mut done = 0;
    for i in 0..count {
        let s = size(i);
        let gpu = i >= virtuals;
        let at = if s < BIG {
            st.slots(t, slots_for(s), gpu)
        } else {
            st.block(round64k(s), if gpu { Kind::Gpu } else { Kind::Cpu })
        };
        let Some(at) = at else { break };
        // SAFETY: as above.
        unsafe { chunk(map, i).add(1).write_unaligned(at as u64) };
        done += 1;
    }
    if done < count {
        // What was handed out goes back, the last first; the title's count
        // keeps only what its small pages did.
        for i in (0..done).rev() {
            let s = size(i);
            // SAFETY: as above.
            let at = unsafe { chunk(map, i).add(1).read_unaligned() } as usize;
            if s < BIG {
                st.unslot(t, at, slots_for(s), "a refused map's hand-out back");
            } else {
                let kind = if i >= virtuals { Kind::Gpu } else { Kind::Cpu };
                let _ = st.unblock(at, round64k(s), kind, "a refused map's hand-out back");
            }
        }
        // Nothing of the map stays handed out (the title's count is back
        // where it was), and nothing it was lent stays lent, in the pause or
        // out of it (`settle` keeps a loan through the pause).
        t.unlend(before);
        add(REFUSED_MAPS, 1);
        if starves_for_commit(COMMIT_LIMIT_REFUSALS.load(Relaxed) != limit_refusals, t.outside_streaming_pause()) {
            t.starve();
            if !COMMIT_STARVED_SAID.swap(true, Relaxed) {
                tracing::warn!(
                    "streamed memory: Windows' commit limit refused the arena's pages; the title's pool is told it is \
                     short, as at its budget, so its streaming gives memory back (said once)"
                );
            }
        }
        return false;
    }
    for i in 0..count {
        let s = size(i);
        let gpu = i >= virtuals;
        if s >= BIG {
            t.set_used(t.used().wrapping_add(round64k(s)));
            add(if gpu { BLOCKS_GPU } else { BLOCKS_CPU }, 1);
        } else {
            add(if gpu { SLOTS_GPU } else { SLOTS_CPU }, 1);
        }
    }
    t.peak();
    // SAFETY: as above; the title's map takes its first chunk's address as
    // its base (whatever +24 holds when the map is empty).
    unsafe { map.add(8).cast::<u64>().write_unaligned(map.add(24).cast::<u64>().read_unaligned()) };
    true
}

/// The slots of a small chunk of `size` bytes; a chunk of no bytes takes
/// one, so that its address is its own.
fn slots_for(size: u64) -> u32 {
    (size.wrapping_add(4095) >> 12).clamp(1, 16) as u32
}

/// In place of `xmem_pager_free_resource_map(cmds, map)`: the map's chunks
/// go back, but with a page count at +2 (`small_pages`) the last virtual
/// chunk keeps its first `small_pages` slots (as a small page), and the
/// title's loop then walks one chunk fewer from the first.
///
/// # Safety
/// As [`alloc_map`].
pub unsafe fn free_map(map: *mut u8) {
    let t = Locked::take();
    // SAFETY: the map's header, by the contract.
    let (mut virtuals, physicals, kept) =
        unsafe { (usize::from(map.read()), usize::from(map.add(1).read()), map.add(2).cast::<u16>().read_unaligned()) };
    // SAFETY: the map's chunks.
    let field = |i: usize, f: usize| unsafe { chunk(map, i).add(f).read_unaligned() };
    let mut g = state();
    let Some(st) = g.as_mut() else {
        breach(format_args!("a resource map's release before the arena was opened; nothing is given back"));
        return;
    };
    // The first physical chunk, as the header says.
    let first_physical = virtuals;
    if kept != 0 && virtuals != 0 {
        let i = virtuals - 1;
        let (at, size) = (field(i, 1) as usize, field(i, 2));
        trim(st, &t, at, size, kept);
        virtuals -= 1;
    } else if kept != 0 {
        breach(format_args!("a map with a page count and no virtual chunk; the count is not read"));
    }
    if kept != 0 && physicals != 0 {
        breach(format_args!(
            "a map with a page count and {physicals} physical chunks: the title's release walks its chunks from the \
             first to one before the last, as here"
        ));
    }
    for i in 0..virtuals + physicals {
        let (at, size) = (field(i, 1) as usize, field(i, 2));
        let gpu = i >= first_physical;
        if size < BIG {
            st.unslot(&t, at, slots_for(size), "a map's small chunk");
            add(if gpu { FREED_SLOTS_GPU } else { FREED_SLOTS_CPU }, 1);
            continue;
        }
        let bytes = round64k(size);
        if st.unblock(at, bytes, if gpu { Kind::Gpu } else { Kind::Cpu }, "a map's chunk").is_none() {
            continue;
        }
        t.set_used(t.used().wrapping_sub(bytes));
        add(if gpu { FREED_GPU } else { FREED_CPU }, 1);
        if gpu {
            crate::texevents::unmapped(at, bytes as usize);
        }
    }
    t.settle();
    // Refused threads start their streak again: something may fit now.
    GIVEN_BACK.fetch_add(1, Relaxed);
}

/// The trim of the chunk at `at`, `size` bytes, to its first `kept` slots
/// (the title's release of a map with a page count): the 64 KiB pages past
/// the kept slots' go back (and leave the title's count), and the kept
/// slots' last page becomes a small page whose slots past them go back.
fn trim(st: &mut State, t: &Locked, at: usize, size: u64, kept: u16) {
    add(TRIMS, 1);
    let keep = (u64::from(kept) << 12).wrapping_add(0xFFFF) & 0x1FFF_0000;
    let gone = (size.wrapping_add(4095) & !0xFFFF).wrapping_sub(keep);
    if size >= BIG {
        let Some(page) = st.page_of(at).filter(|&p| st.address(p) == at) else {
            breach(format_args!("a trim of {at:#x}+{size:#x}, which is no block; nothing is given back"));
            return;
        };
        let Some(b) = st.blocks.get(&page).copied() else {
            breach(format_args!("a trim of {at:#x}+{size:#x}, which is no block; nothing is given back"));
            return;
        };
        if b.order != 0 || gone != 0 {
            // The title's trim writer trims chunks of at most 64 KiB, which
            // are one page.
            breach(format_args!(
                "a trim of {at:#x}+{size:#x} to {kept} slots, a block of {} pages: not a shape the title makes; the \
                 chunk is kept whole",
                1u32 << b.order
            ));
            return;
        }
        if kept & 0xF != 0 {
            st.unslot(t, at + (usize::from(kept) << 12), 16 - u32::from(kept & 0xF), "a trim");
        }
        return;
    }
    // A chunk of slots: the slots past the kept ones go back. Under 61441
    // bytes the title's own arithmetic would also give back a range of
    // pages that is not there (its 64 KiB rounding of the size is 0 and of
    // the kept slots is not).
    if gone != 0 {
        breach(format_args!(
            "a trim of the small chunk {at:#x}+{size:#x} to {kept} slots, which the title's release would mishandle; \
             its slots past those go back"
        ));
    }
    let n = slots_for(size);
    if u32::from(kept) < n {
        st.unslot(t, at + (usize::from(kept) << 12), n - u32::from(kept), "a trim of a small chunk");
    }
}

/// Something the allocator was asked that does not match what it holds:
/// said loudly (the first [`SAID`] of them), counted for the report.
fn breach(what: std::fmt::Arguments) {
    const SAID: u64 = 64;
    let n = BREACHES.fetch_add(1, Relaxed);
    if n < SAID {
        tracing::error!("streamed memory: {what} (an invariant of the allocator broken; {} so far)", n + 1);
    } else if n == SAID {
        tracing::error!("streamed memory: further broken invariants are counted in the report only");
    }
}

// Per-frame counts.
const BLOCKS_CPU: usize = 0;
const BLOCKS_GPU: usize = 1;
const SLOTS_CPU: usize = 2;
const SLOTS_GPU: usize = 3;
const FREED_CPU: usize = 5;
const FREED_GPU: usize = 6;
const FREED_SLOTS_CPU: usize = 7;
const FREED_SLOTS_GPU: usize = 8;
const SMALL_PAGES: usize = 10;
const SMALL_EMPTIED: usize = 11;
const MADE_SMALL: usize = 12;
const TRIMS: usize = 13;
const REFUSED_BUDGET: usize = 14;
const REFUSED_MAPS: usize = 15;
const REFUSED_ROOM: usize = 16;
const RESTED: usize = 21;
const COMMITS: usize = 22;
const DECOMMITS: usize = 23;
/// Nanoseconds in the system's commits and decommits.
const SYSTEM_NS: usize = 24;
/// Asks whether a storage read writes a block ([`State::written`]), and
/// the nanoseconds in them.
const IN_FLIGHT_ASKS: usize = 25;
const IN_FLIGHT_NS: usize = 26;
/// The bytes asked for by the hand-outs refused for the budget and for room
/// (a refused map's estimate; a refused chunk's blocks or slots).
const REFUSED_BUDGET_BYTES: usize = 27;
const REFUSED_ROOM_BYTES: usize = 28;
const COUNTS: usize = 29;

static FRAME: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
static BREACHES: AtomicU64 = AtomicU64::new(0);
/// Bytes of the arena committed now.
static COMMITTED: AtomicU64 = AtomicU64::new(0);

fn add(i: usize, n: u64) {
    FRAME[i].fetch_add(n, Relaxed);
}

/// `ERROR_COMMITMENT_LIMIT`: the system's commit limit refused a commit.
const ERROR_COMMITMENT_LIMIT: i32 = 1455;
/// Commits of the arena the system's commit limit refused, since the start.
static COMMIT_LIMIT_REFUSALS: AtomicU64 = AtomicU64::new(0);
/// Refused commits of the arena said so far, and how many are said in full.
static COMMIT_REFUSALS_SAID: AtomicU64 = AtomicU64::new(0);
const COMMIT_REFUSALS_SAY: u64 = 8;
/// Whether a map refused for the commit limit starved the title's pool yet.
static COMMIT_STARVED_SAID: AtomicBool = AtomicBool::new(false);

/// Whether a refused map tells the title its pool is starved for the commit:
/// the system's commit limit refused one of its commits (`at_limit`), and the
/// title is known to be outside its streaming pause (`outside_pause`). The
/// arena counted such a refusal as one for room only, with nothing said to
/// the title: its streaming never gave memory back, so the commit never came
/// back either. Starved, it gives back as at its budget. Never in the pause,
/// where a starved pool with nothing to give back is what the title takes for
/// a deadlock and breaks on (`STREAMING_PAUSE`, #1523).
fn starves_for_commit(at_limit: bool, outside_pause: bool) -> bool {
    at_limit && outside_pause
}

/// A hand-out of `bytes` refused for the reason `i` ([`REFUSED_BUDGET`] or
/// [`REFUSED_ROOM`]): counted, and its bytes summed.
fn refuse(i: usize, bytes: u64) {
    add(i, 1);
    REFUSED_TOTAL.fetch_add(1, Relaxed);
    if i == REFUSED_BUDGET {
        REFUSED_FOR_BUDGET.fetch_add(1, Relaxed);
    }
    add(if i == REFUSED_BUDGET { REFUSED_BUDGET_BYTES } else { REFUSED_ROOM_BYTES }, bytes);
}

/// Hand-outs refused since the start, for any reason: never reset, so a
/// reader takes differences (`crate::cardmem`'s streaming pressure).
static REFUSED_TOTAL: AtomicU64 = AtomicU64::new(0);

/// The streamed pool as the streaming pressure reads it: hand-outs refused
/// since the start (all, and those for the budget), and the title's pool use
/// and budget in bytes. `None` before the arena is open (the title's counters
/// are not known yet).
pub(crate) fn pressure_sample() -> Option<([u64; 2], u64, u64)> {
    if ARENA[1].load(Relaxed) == 0 {
        return None;
    }
    let (used, budget) = title_use();
    Some(([REFUSED_TOTAL.load(Relaxed), REFUSED_FOR_BUDGET.load(Relaxed)], used, budget))
}

/// The streamed pool for the minute's line (`crate::cardmem::stream_minute`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PoolMinute {
    /// The title's pool use and budget, bytes.
    pub(crate) used: u64,
    pub(crate) budget: u64,
    /// Where the budget came from ([`budget_from`]).
    pub(crate) from: &'static str,
    /// The elastic budget's least and most, bytes; 0 where it is not elastic.
    pub(crate) base: u64,
    pub(crate) most: u64,
    /// Hand-outs refused since the start (all reasons).
    pub(crate) refused: u64,
}

/// [`PoolMinute`] now; `None` before the arena is open.
pub(crate) fn pool_minute() -> Option<PoolMinute> {
    if ARENA[1].load(Relaxed) == 0 {
        return None;
    }
    let (used, budget) = title_use();
    Some(PoolMinute {
        used,
        budget,
        from: budget_from(BUDGET_FROM.load(Relaxed)),
        base: ELASTIC_BASE.load(Relaxed),
        most: ELASTIC_MOST.load(Relaxed),
        refused: REFUSED_TOTAL.load(Relaxed),
    })
}

/// Hand-outs refused for the title's budget since the start (of
/// [`REFUSED_TOTAL`]).
static REFUSED_FOR_BUDGET: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// The elastic budget.
//
// The budget lowered for a small card ([`lower_budget`]) is what the title's
// streaming holds as it runs; a new scene asks for more at once, while the
// old one's memory is still held. At the budget the title's pager refuses,
// and the title retries until its own fit has let the old scene go: seconds
// of models and textures not there (roads, faces), with the card's memory
// under its target all the while (a drive on a 6 GB card: the pool at 2399
// of 2400 MB, 13,439 refusals in a frame, the card at 2.7 of 4.9 GB). So
// while the title is refused for the budget and the card has room under its
// target, the budget rises by [`ELASTIC_STEP`] a frame, up to the title's own
// budget and the arena; once the refusals have stopped for [`ELASTIC_CALM`]
// frames, or the card is past its target, it goes back down by a step a frame
// toward the lowered one, never under what the pool holds then: a budget
// lowered under the pool's use had the title retry tens of thousands of
// times a frame and shed slowly (`crate::cardmem` module comment), one at its
// use refuses only what is new, as at any budget. A budget the launch asked
// for (`--stream-budget`) is elastic as the automatic one, to the same bounds:
// it is where the pool starts and the least it comes back to, not a cap. Past
// the title's own budget nothing rises: the title's pager is held to it, and
// a refusal at it is said once ([`elastic_step`]).
//
// The card's use counts the free space in the texture heaps (`crate::texheap`),
// which the pool's next textures are placed in before any heap is made: on a
// 6 GB card the use sat at the target with 170-250 MB of it free there, and
// the budget never rose from its floor while the title was refused tens of
// millions of hand-outs a minute. That room, less the
// allocator's one spare heap, counts as room under the target.

/// The budget set for this card, and the most the elastic one rises to (the
/// title's own, within the arena); 0: none set, nothing moves.
static ELASTIC_BASE: AtomicU64 = AtomicU64::new(0);
static ELASTIC_MOST: AtomicU64 = AtomicU64::new(0);
/// The elastic budget now, between [`ELASTIC_BASE`] and [`ELASTIC_MOST`]: its own
/// state, apart from the title's budget, which a loan in the streaming pause also
/// raises. Out of the pause the title's budget rests at it ([`rest_budget`]), so a
/// loan's repayment never takes back the elastic rise. Written under the title's lock.
static ELASTIC_NOW: AtomicU64 = AtomicU64::new(0);
/// Whether a refusal at the elastic budget's most was said ([`elastic_step`]).
static ELASTIC_TOP_SAID: AtomicBool = AtomicBool::new(false);
/// Refusals for the budget at the last step, and frames since one.
static ELASTIC_SEEN: AtomicU64 = AtomicU64::new(0);
static ELASTIC_CALM_FRAMES: AtomicU64 = AtomicU64::new(0);
const ELASTIC_STEP: u64 = 32 << 20;
const ELASTIC_CALM: u64 = 300;

/// Whether the elastic budget can rise a step: under `most`, with the card's
/// use a step under its target.
fn elastic_grows(budget: u64, most: u64, card: u64, room: u64, target: u64) -> bool {
    card.saturating_sub(room) + ELASTIC_STEP <= target && budget < most
}

/// The most the pool could hold now: its budget, or its use and the card's
/// room under the target where the elastic budget may rise to that.
fn elastic_roof(budget: u64, most: u64, used: u64, card: u64, room: u64, target: u64) -> u64 {
    budget.max(most.min(used + target.saturating_sub(card.saturating_sub(room))))
}

/// For the streaming pressure (`crate::cardmem`): whether the budget rises at
/// a refusal, which is then no shortage, and [`elastic_roof`]. `None`: the
/// budget is not elastic.
pub(crate) fn elastic_room(used: u64, budget: u64, card: u64, room: u64, target: u64) -> Option<(bool, u64)> {
    if ELASTIC_BASE.load(Relaxed) == 0 {
        return None;
    }
    let most = ELASTIC_MOST.load(Relaxed);
    Some((elastic_grows(budget, most, card, room, target), elastic_roof(budget, most, used, card, room, target)))
}

/// The elastic budget's next value: `budget` now, `base` and `most` its
/// bounds, the pool's use `used`, refusals for the budget this frame,
/// `calm` frames without any, and the card's use against its target, of it
/// `room` free in the texture heaps for the pool's next textures.
#[allow(clippy::too_many_arguments)]
fn elastic_next(
    budget: u64,
    base: u64,
    most: u64,
    used: u64,
    refused: u64,
    calm: u64,
    card: u64,
    room: u64,
    target: u64,
) -> u64 {
    if refused > 0 && elastic_grows(budget, most, card, room, target) {
        return (budget + ELASTIC_STEP).min(most);
    }
    if budget > base && refused == 0 && (calm >= ELASTIC_CALM || card > target) {
        // Never under the pool's use, rounded up to a step.
        let floor = base.max(used.div_ceil(ELASTIC_STEP) * ELASTIC_STEP);
        return budget.saturating_sub(ELASTIC_STEP).max(floor).min(budget);
    }
    budget
}

/// One frame's step of the elastic budget (comment above), with the card's
/// use, the free space in the texture heaps and the target: the new budget
/// if it moved.
pub(crate) fn elastic_tick(card: u64, room: u64, target: u64) -> Option<u64> {
    if ELASTIC_BASE.load(Relaxed) == 0 || ARENA[1].load(Relaxed) == 0 {
        return None;
    }
    elastic_step(REFUSED_FOR_BUDGET.load(Relaxed), card, room, target)
}

/// [`elastic_tick`] with `total` refusals for the budget since the start. The
/// elastic budget steps from its own value ([`ELASTIC_NOW`]), not from the
/// title's, which a loan may have raised; the title's then follows it under
/// its lock as at a hand-out ([`Locked::settle`]): out of the streaming pause
/// it rests at the new one, a loan over it still repaid as the use falls.
fn elastic_step(total: u64, card: u64, room: u64, target: u64) -> Option<u64> {
    let base = ELASTIC_BASE.load(Relaxed);
    let refused = total.saturating_sub(ELASTIC_SEEN.swap(total, Relaxed));
    let calm = if refused > 0 {
        ELASTIC_CALM_FRAMES.store(0, Relaxed);
        0
    } else {
        ELASTIC_CALM_FRAMES.fetch_add(1, Relaxed) + 1
    };
    let now = ELASTIC_NOW.load(Relaxed).max(base);
    let most = ELASTIC_MOST.load(Relaxed);
    let (used, _) = title_use();
    if refused > 0 && now >= most && !ELASTIC_TOP_SAID.swap(true, Relaxed) {
        tracing::info!(
            refused,
            used_mb = used >> 20,
            "streamed memory: the pool is refused at the title's own budget of {} MB, which the elastic budget does \
             not rise past (a budget asked for above it is ignored)",
            most >> 20
        );
    }
    let next = elastic_next(now, base, most, used, refused, calm, card, room, target);
    if next == now {
        return None;
    }
    let l = Locked::take();
    ELASTIC_NOW.store(next, Relaxed);
    l.settle();
    drop(l);
    Some(next)
}

/// The shortest time between two INFO lines of refused hand-outs.
const REFUSALS_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// Hand-outs refused for the title's budget and for room in the arena: how
/// many, and the bytes they asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Refused {
    budget: u64,
    budget_bytes: u64,
    room: u64,
    room_bytes: u64,
}

/// Hand-outs refused since the last INFO line about them, so a pool held at
/// its budget shows in the log of every build (the frame line below is DEBUG
/// only) without a line each frame (#375).
struct Refusals {
    /// When the last line was said; `None` before the first.
    said: Option<std::time::Instant>,
    sum: Refused,
}

impl Refusals {
    const fn new() -> Self {
        Self {
            said: None,
            sum: Refused { budget: 0, budget_bytes: 0, room: 0, room_bytes: 0 },
        }
    }

    /// Adds the refusals of one report. Returns the refusals to say now and
    /// the time since the last line (`None` for the first), at most once a
    /// [`REFUSALS_EVERY`]; the sums start again from zero once said.
    fn note(
        &mut self,
        now: std::time::Instant,
        r: Refused,
    ) -> Option<(Refused, Option<std::time::Duration>)> {
        let sum = &mut self.sum;
        // Saturating: a garbage estimate must not panic a debug build.
        sum.budget = sum.budget.saturating_add(r.budget);
        sum.budget_bytes = sum.budget_bytes.saturating_add(r.budget_bytes);
        sum.room = sum.room.saturating_add(r.room);
        sum.room_bytes = sum.room_bytes.saturating_add(r.room_bytes);
        if sum.budget == 0 && sum.room == 0 {
            return None;
        }
        let since = self.said.map(|s| now.saturating_duration_since(s));
        if since.is_some_and(|d| d < REFUSALS_EVERY) {
            return None;
        }
        self.said = Some(now);
        Some((std::mem::take(&mut self.sum), since))
    }

    /// Whether refusals are summed but not said yet.
    fn held(&self) -> bool {
        self.sum != Refused::default()
    }
}

/// Whether a report must take [`REFUSALS`]' lock: it has refusals (or their
/// bytes) to add, or some are held for a later line.
fn must_note(r: Refused, held: bool) -> bool {
    held || r != Refused::default()
}

/// The INFO line of the refusals `r` said `since` the last (`None`: since
/// the start), with the title's pool's use and budget in bytes and where
/// the budget came from ([`budget_from`]).
fn refusals_line(
    r: Refused,
    since: Option<std::time::Duration>,
    used: u64,
    budget: u64,
    from: &str,
) -> String {
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    let since = since.map_or_else(
        || "since the start".to_owned(),
        |d| format!("in the last {} s", d.as_secs()),
    );
    let refusals = if r.budget == 1 { "refusal" } else { "refusals" };
    format!(
        "streamed memory: {} {refusals} of {:.1} MB in all for the title's budget and {} of {:.1} MB \
         for room in the arena {since} (in use {:.1} MB of a {:.1} MB budget, {from}); while \
         refused, the title may show lower-detail or missing streamed models and textures",
        r.budget,
        mb(r.budget_bytes),
        r.room,
        mb(r.room_bytes),
        mb(used),
        mb(budget),
    )
}

/// Refusals for the title's budget in one line's period (at least
/// [`REFUSALS_EVERY`]) from which a budget asked for at launch is said to
/// keep the pool full; start-up blips are a few.
const STARVED_REFUSALS: u64 = 10_000;

/// Whether the refusals `r` of one line show the budget asked for at launch
/// ([`BUDGET_ASKED`]) keeping the pool full. Not from the use: a period of
/// millions had more than a MB free. A budget the user did not set never is.
fn starved_by_asked_budget(r: Refused, from: u8) -> bool {
    from == BUDGET_ASKED && r.budget >= STARVED_REFUSALS
}

/// The WARN line, said once, of the refusals `r` said `since` the last under
/// a `budget` (bytes) asked for at launch ([`starved_by_asked_budget`]).
fn starved_line(r: Refused, since: Option<std::time::Duration>, budget: u64) -> String {
    let since = since.map_or_else(
        || "since the start".to_owned(),
        |d| format!("in the last {} s", d.as_secs()),
    );
    format!(
        "streamed memory: the title's budget of {} MB was asked for at launch, and {} streamed loads were \
         refused for it {since}; the title asks for them again, so streamed models and textures stay \
         lower-detail or missing. If the card has the memory, raise the Streaming budget (stream_budget \
         in the settings menu, or --stream-budget) or leave it at default",
        budget >> 20,
        r.budget,
    )
}

/// Whether [`starved_line`] was said.
static STARVED_SAID: AtomicBool = AtomicBool::new(false);

static REFUSALS: Mutex<Refusals> = Mutex::new(Refusals::new());
/// [`Refusals::held`] as of the last report, so a report with nothing
/// refused and nothing held skips the lock.
static REFUSALS_HELD: AtomicBool = AtomicBool::new(false);

/// What the title's streamed pool may still take: its budget less its use, in bytes (`None`
/// before the allocator is installed). For the alias pool's choice (`crate::poolheap`): made
/// before the world's textures stream in, it leaves them their room.
pub(crate) fn stream_left() -> Option<u64> {
    TITLE.get()?;
    let (used, budget) = title_use();
    Some(budget.saturating_sub(used))
}

/// The title's streamed pool's use and budget, in bytes.
fn title_use() -> (u64, u64) {
    let t = title();
    // SAFETY: the title's counters, eight bytes each in its image; read
    // without its lock, for the log.
    unsafe {
        (
            (t.used as *const u64).read_volatile(),
            (t.budget as *const u64).read_volatile(),
        )
    }
}

/// The shortest time between two INFO lines of content given up.
/// The shortest time between two lines of content given up once the session's
/// first has gone out at INFO.
const GIVEN_UP_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// Content given up since the last line about it, so a pool losing pages shows
/// in the log of every build (the frame line below is DEBUG only, and its own
/// window counters are compiled out of a release build) without a line each
/// second.
///
/// The first line of a session is INFO and the rest DEBUG, because giving
/// pages back is **routine**: [`crate::streamed::placed`] discards the
/// texture pages of every chunk it places, so a healthy pool feeding a moving
/// camera does this constantly. Said at INFO every minute it would bury the
/// file it is meant to help read, and it would stop meaning "something went
/// missing". One INFO line states the fact once; the rate is what the log is
/// for, and `CLANCY_LOG` can turn the rest on.
struct GivenUp {
    /// When the last line was said; `None` before the first.
    said: Option<std::time::Instant>,
    /// [`crate::mips::given_up_bytes`] as of the last report.
    seen: u64,
    /// Bytes given up since the last line: added to at each report, said
    /// (and reset) when the line goes out.
    pending: u64,
}

impl GivenUp {
    const fn new() -> Self {
        Self { said: None, seen: 0, pending: 0 }
    }

    /// Adds one report's total and returns the bytes to say now with the
    /// time since the last line (`None` for the first) and whether this is
    /// the session's first line, at most once a [`GIVEN_UP_EVERY`]; the bytes
    /// start again from zero once said.
    fn note(
        &mut self,
        now: std::time::Instant,
        total: u64,
    ) -> Option<(u64, Option<std::time::Duration>, bool)> {
        // Saturating: the total counts from the start, so this cannot go
        // back, but a garbage figure must not panic a debug build.
        self.pending = self.pending.saturating_add(total.saturating_sub(self.seen));
        // Monotonic even if two reports arrive out of order: a caller samples
        // the total before taking the lock, so an older sample can reach
        // `note` after a newer one. Setting `seen` backwards would make the
        // next report count the same bytes again (a double count in a line
        // meant to be conservative). The total only ever rises, so the larger
        // sample is always the newer one.
        self.seen = self.seen.max(total);
        if self.pending == 0 {
            return None;
        }
        let since = self.said.map(|s| now.saturating_duration_since(s));
        let first = self.said.is_none();
        if since.is_some_and(|d| d < GIVEN_UP_EVERY) {
            return None;
        }
        self.said = Some(now);
        Some((std::mem::take(&mut self.pending), since, first))
    }
}

static GIVEN_UP: Mutex<GivenUp> = Mutex::new(GivenUp::new());

/// Takes this report's [`crate::mips::given_up_bytes`] and returns the bytes
/// given up to say now, or `None` if no line is due.
///
/// The lock is taken on every report, with no atomics in front of it. A
/// fast path that skipped the lock when "nothing moved and nothing is held"
/// cannot be made correct with two relaxed counters: a report can read
/// `held = false` before another thread's report sets `held = true` and
/// advances `seen`, then read that new `seen`, and skip the lock while bytes
/// are held for a line. If the total never rose again those bytes would
/// never be said. One counter would have to carry both facts, i.e. be the
/// same lock under another name.
///
/// What the unlock costs is nothing worth the care: [`line`] runs off the
/// meter's frame, so this is a few times a second on the presenter's own
/// thread, and `note` returns before doing any work when there is nothing to
/// say.
///
/// The window figure has to be a difference taken here. `mips` counts the
/// total since the start in every build ([`crate::mips::given_up_bytes`]),
/// but the per-window counters for the same quantity beside it
/// (`DISCARDED_BYTES`, `RESET_BYTES`) are compiled out of a release build
/// (`crate::mips::add`), and the one line that prints them is DEBUG.
fn given_up_since(
    now: std::time::Instant,
) -> Option<(u64, Option<std::time::Duration>, bool)> {
    let total = crate::mips::given_up_bytes();
    let mut g = GIVEN_UP.lock().unwrap_or_else(|e| e.into_inner());
    // `note` keeps `seen` monotonic itself, so a sample taken before another
    // caller's is harmless: it adds nothing and says nothing.
    g.note(now, total)
}

/// The line of `bytes` of loaded textures' pages given up `since` the last
/// line (`None`: since the process started).
///
/// It does not say whether anything was also refused for the budget: that
/// has a line of its own (#631), and guessing here could contradict it.
/// What it does say is where the bytes went, because that is the part a
/// reader of the log would otherwise have to infer from silence.
///
/// The first line counts from process start, not from the layer's start:
/// [`crate::mips::given_up_bytes`] is a plain atomic that begins at zero, and
/// nothing seeds it, so the only interval the first figure can honestly be is
/// the whole process's.
fn given_up_line(bytes: u64, since: Option<std::time::Duration>) -> String {
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    let since = since.map_or_else(
        || "since the process started".to_owned(),
        |d| format!("in the last {} s", d.as_secs()),
    );
    format!(
        "streamed memory: {:.1} MB of loaded textures' pages given up to the system {since}; those bytes are still \
         committed and their textures are on the card, so a texture read again from there is fetched from storage \
         rather than found in the PC's memory",
        mb(bytes)
    )
}

/// The allocator's frame line, in every build, beside the line of changes
/// of title memory's mapping (`crate::host`).
pub(crate) fn line(frames: f64) {
    if ARENA[1].load(Relaxed) == 0 {
        return;
    }
    let n: [u64; COUNTS] = std::array::from_fn(|i| FRAME[i].swap(0, Relaxed));
    let c: [f64; COUNTS] = n.map(|n| n as f64 / frames);
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    let refused = Refused {
        budget: n[REFUSED_BUDGET],
        budget_bytes: n[REFUSED_BUDGET_BYTES],
        room: n[REFUSED_ROOM],
        room_bytes: n[REFUSED_ROOM_BYTES],
    };
    let said = if must_note(refused, REFUSALS_HELD.load(Relaxed)) {
        let mut r = REFUSALS.lock().unwrap_or_else(|e| e.into_inner());
        let said = r.note(std::time::Instant::now(), refused);
        REFUSALS_HELD.store(r.held(), Relaxed);
        said
    } else {
        None
    };
    if let Some((r, since)) = said {
        let (used, budget) = title_use();
        let from = BUDGET_FROM.load(Relaxed);
        let words = budget_from(from);
        tracing::info!("{}", refusals_line(r, since, used, budget, words));
        if starved_by_asked_budget(r, from) && !STARVED_SAID.swap(true, Relaxed) {
            tracing::warn!("{}", starved_line(r, since, budget));
        }
    }
    // Content the pool gave back to the system while refusing nothing: the
    // case the refusal line above (#631) cannot cover, and the common one once
    // the pool rests at its budget rather than above it. Above the DEBUG return
    // below, so it can be said in every build - at INFO once a session, since
    // `crate::streamed::placed` gives pages up routinely and a repeating INFO
    // line would both bury the log and stop meaning anything; every later
    // line is DEBUG.
    if let Some((bytes, since, first)) = given_up_since(std::time::Instant::now()) {
        if first {
            tracing::info!("{}", given_up_line(bytes, since));
        } else {
            tracing::debug!("{}", given_up_line(bytes, since));
        }
    }
    // The registry walk and allocator lock below are only for the debug
    // line. Do not stop a title present or streaming worker for a hidden line.
    if !tracing::enabled!(tracing::Level::DEBUG) { return; }
    let (counted, resting) = state().as_ref().map_or((0, 0), |s| (s.counted, s.resting.len()));
    let (used, budget) = title_use();
    let (textures, texture_bytes, texture_pages) =
        crate::texevents::placed_in(ARENA[0].load(Relaxed) as u64, ARENA[1].load(Relaxed) as u64);
    tracing::debug!(
        "streamed memory per frame (the layer's allocator): handed out {:.1} CPU blocks, {:.1} GPU blocks, {:.1} CPU \
         slot runs, {:.1} GPU slot runs ({:.1} new small pages); given back {:.1} CPU blocks, {:.1} GPU blocks, \
         {:.1} CPU slot runs, {:.1} GPU slot runs ({:.1} small pages emptied, {:.2} trims, {:.2} blocks made small \
         pages); refused {:.2} for the budget, {:.2} maps undone, {:.2} for room in the arena; blocks given back \
         under a read {:.2} (resting now {}); now in use {:.1} MB by its count, {:.1} MB by the title's \
         (g_mem_stream_pool_used, budget {:.1} MB), arena committed {:.1} MB ({:.1} commits and {:.1} decommits a \
         frame, {:.3} ms in them); {:.1} asks whether a storage read writes a block, {:.3} ms in them; \
         textures placed in it now {} of \
         {:.1} MB, {:.1} MB of that on pages that hold nothing else; loaded textures' pages given up to the system \
         since the start {:.1} MB; broken invariants since the start {}",
        c[BLOCKS_CPU],
        c[BLOCKS_GPU],
        c[SLOTS_CPU],
        c[SLOTS_GPU],
        c[SMALL_PAGES],
        c[FREED_CPU],
        c[FREED_GPU],
        c[FREED_SLOTS_CPU],
        c[FREED_SLOTS_GPU],
        c[SMALL_EMPTIED],
        c[TRIMS],
        c[MADE_SMALL],
        c[REFUSED_BUDGET],
        c[REFUSED_MAPS],
        c[REFUSED_ROOM],
        c[RESTED],
        resting,
        mb(counted),
        mb(used),
        mb(budget),
        mb(COMMITTED.load(Relaxed)),
        c[COMMITS],
        c[DECOMMITS],
        c[SYSTEM_NS] / 1e6,
        c[IN_FLIGHT_ASKS],
        c[IN_FLIGHT_NS] / 1e6,
        textures,
        mb(texture_bytes),
        mb(texture_pages),
        mb(crate::mips::given_up_bytes()),
        BREACHES.load(Relaxed),
    );
}

/// Whether the budget is lent while the title waits on its streaming pause
/// (`CLANCY_STREAM_LOAN`, on unless `0` or `off`): the title's own deadlock
/// check (`int3` at +0x2279daa) ends the game when the lowered budget of an
/// 8 GB card leaves the pool full of what it may not give back while the
/// game is held for streaming.
fn stream_loan_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let off = std::env::var("CLANCY_STREAM_LOAN").ok().is_some_and(|v| {
            let v = v.trim();
            v == "0" || v.eq_ignore_ascii_case("off")
        });
        !off
    })
}

/// Whether a streaming pause lends past the card's room, up to the title's
/// own budget (`CLANCY_STREAM_LOAN_PAST_ROOM`, on unless `0` or `off`).
/// Players' logs (RX 9060 XT 8 GB, 1.5.0): the card full, the pause's ceiling
/// was the pool's use (card_room_mb=0), the budget stood under it, no loan
/// was made, and loading a save ended in the title's deadlock check
/// (0x80000003 at +0x2279daa). Off in tests unless a test turns it on.
fn loan_past_room() -> bool {
    #[cfg(test)]
    {
        tests::PAST_ROOM.get()
    }
    #[cfg(not(test))]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| {
            let off = std::env::var("CLANCY_STREAM_LOAN_PAST_ROOM").ok().is_some_and(|v| {
                let v = v.trim();
                v == "0" || v.eq_ignore_ascii_case("off")
            });
            !off
        })
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_map_refused_at_the_commit_limit_starves_the_pool_outside_the_pause_only() {
        assert!(super::starves_for_commit(true, true));
        assert!(!super::starves_for_commit(true, false), "in the pause, or with the pause unknown");
        assert!(!super::starves_for_commit(false, true), "refused for room in the arena: as before");
    }

    #[test]
    fn a_small_category_keeps_the_titles_budget() {
        let mb = |n: u64| n << 20;
        // Series X's 3977 MB pool lowered to 3000: the large categories in its ratio.
        assert_eq!(super::lowered_category(mb(1029), mb(3000), mb(3977)), 0x3083_0000);
        assert_eq!(super::lowered_category(mb(100), mb(3000), mb(3977)) >> 20, 75);
        // The small ones stay.
        for small in [16, 8, 1, 0] {
            assert_eq!(super::lowered_category(mb(small), mb(3000), mb(3977)), mb(small));
        }
    }

    use super::*;
    use std::time::{Duration, Instant};

    /// Refusals go back at once for a burst, then yield; a success or a
    /// release between two refusals starts the streak again.
    #[test]
    fn refusals_past_a_burst_yield_until_memory_comes_back() {
        REFUSAL_STREAK.set((0, 0));
        assert!((0..REFUSAL_BURST).all(|_| !past_refusal_burst(7)));
        assert!(past_refusal_burst(7));
        assert!(past_refusal_burst(7));
        // A release since the last refusal: a new burst.
        assert!(!past_refusal_burst(8));
        assert!((1..REFUSAL_BURST).all(|_| !past_refusal_burst(8)));
        assert!(past_refusal_burst(8));
        // A hand-out that succeeded ends the streak.
        REFUSAL_STREAK.set((0, 0));
        assert!(!past_refusal_burst(8));
    }

    thread_local! {
        /// [`loan_past_room`] for this test thread.
        pub(super) static PAST_ROOM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[test]
    fn past_the_room_a_pause_may_reach_the_titles_own_budget() {
        let mb = |n: u64| n << 20;
        // The players' log: 2377 MB in use, no room on the card, 3977 MB the title's own.
        assert_eq!(pause_ceiling_for(mb(2377), mb(3977), Some(0), false), mb(2377));
        assert_eq!(pause_ceiling_for(mb(2377), mb(3977), Some(0), true), mb(3977));
        // Room enough: the same either way.
        assert_eq!(pause_ceiling_for(mb(2377), mb(3977), Some(mb(4000)), true), mb(3977));
        assert_eq!(pause_ceiling_for(mb(2377), mb(3977), Some(mb(500)), false), mb(2877));
        // No figures of the card: the use alone, or the title's own past the room.
        assert_eq!(pause_ceiling_for(mb(2377), mb(3977), None, false), mb(2377));
        assert_eq!(pause_ceiling_for(mb(2377), mb(3977), None, true), mb(3977));
        // Never under the use.
        assert_eq!(pause_ceiling_for(mb(4100), mb(3977), Some(0), true), mb(4100));
    }

    #[test]
    fn the_pools_roof_counts_the_cards_room_and_a_rise_is_no_shortage() {
        const MB: u64 = 1 << 20;
        let (most, target) = (3977 * MB, 6645 * MB);
        // Shrunk to its use with the card under its target: room again.
        let roof = elastic_roof(2400 * MB, most, 2328 * MB, 6186 * MB, 0, target);
        assert_eq!(roof, 2787 * MB);
        assert!(2328 * MB * 1000 / roof < 900);
        // The card at or past its target: the budget alone.
        assert_eq!(elastic_roof(3552 * MB, most, 3537 * MB, 6700 * MB, 0, target), 3552 * MB);
        // Never past the title's own.
        assert_eq!(elastic_roof(3900 * MB, most, 3890 * MB, 5000 * MB, 0, target), most);
        assert!(elastic_grows(3008 * MB, most, 5500 * MB, 0, target));
        assert!(!elastic_grows(most, most, 5500 * MB, 0, target));
        assert!(!elastic_grows(3008 * MB, most, target, 0, target));
    }

    /// The budget follows the pool's use down, so against the budget the pool stays
    /// full after a scene: against what it could hold, the pressure comes off.
    #[test]
    fn the_pressure_comes_off_once_the_elastic_budget_fell_to_the_pools_use() {
        use crate::cardmem::{MOST_PRESSURE, Pressure, Sample};
        const MB: u64 = 1 << 20;
        let (base, most, target) = (2400 * MB, 3977 * MB, 6645 * MB);
        let (used, card) = (2769 * MB, 5900 * MB);
        // What the pressure ends at, the pool's use taken against `full` of the budget, with
        // a full pool holding the level (`CLANCY_STREAM_FULL_POOL_CALM=0`) or not.
        let after_with = |full: &dyn Fn(u64) -> u64, full_holds: bool| {
            let mut p = Pressure::default();
            while p.level < MOST_PRESSURE {
                p.step(Sample { refused: 1, pool_milli: 1000, full_holds, card_most: 0 });
            }
            let mut budget = most;
            for calm in 0..20_000 {
                budget = elastic_next(budget, base, most, used, 0, calm, card, 0, target);
                let pool_milli = used * 1000 / full(budget);
                p.step(Sample { refused: 0, pool_milli, full_holds, card_most: 0 });
            }
            (p.level, budget)
        };
        let after = |full: &dyn Fn(u64) -> u64| after_with(full, true);
        assert_eq!(after(&|budget| budget).1, 2784 * MB);
        assert_eq!(after(&|budget| elastic_roof(budget, most, used, card, 0, target)).0, 0);
        assert_eq!(after(&|budget| budget).0, MOST_PRESSURE);
        // A full pool that takes what it asks is calm: the pressure comes off either way.
        assert_eq!(after_with(&|budget| budget, false).0, 0);
    }

    #[test]
    fn the_elastic_budget_rises_for_a_scene_while_the_card_has_room_and_never_drops_under_the_use() {
        const MB: u64 = 1 << 20;
        let (base, most) = (2400 * MB, 3968 * MB);
        let target = 4899 * MB;
        // Refused at the budget, the card with room: one step up a frame.
        assert_eq!(elastic_next(base, base, most, base, 500, 0, 2700 * MB, 0, target), base + ELASTIC_STEP);
        // Not past the title's own.
        assert_eq!(elastic_next(most, base, most, most, 500, 0, 2700 * MB, 0, target), most);
        // The card at its target: refused as before, no rise.
        assert_eq!(elastic_next(base, base, most, base, 500, 0, target, 0, target), base);
        // At its target with room in the texture heaps: that room counts.
        assert_eq!(elastic_next(base, base, most, base, 500, 0, target, 200 * MB, target), base + ELASTIC_STEP);
        // Less room than a step: no rise.
        assert_eq!(elastic_next(base, base, most, base, 500, 0, target, ELASTIC_STEP / 2, target), base);
        // Room never lowers it: calm or past the target it goes down as before.
        assert_eq!(elastic_next(3000 * MB, base, most, 1500 * MB, 0, 1, target + MB, 500 * MB, target), 3000 * MB - ELASTIC_STEP);
        // Calm: a step down a frame, toward the lowered budget.
        let raised = 3000 * MB;
        assert_eq!(elastic_next(raised, base, most, 1500 * MB, 0, ELASTIC_CALM, 4000 * MB, 0, target), raised - ELASTIC_STEP);
        // Never under the pool's use (rounded up to a step).
        assert_eq!(elastic_next(raised, base, most, 2990 * MB, 0, ELASTIC_CALM, 4000 * MB, 0, target), raised);
        // The card past its target lowers it without the calm, still not under the use.
        assert_eq!(elastic_next(raised, base, most, 2500 * MB, 0, 1, 5000 * MB, 0, target), raised - ELASTIC_STEP);
        // Not calm yet and the card with room: it stays.
        assert_eq!(elastic_next(raised, base, most, 1500 * MB, 0, 10, 4000 * MB, 0, target), raised);
        // At the lowered budget nothing goes lower.
        assert_eq!(elastic_next(base, base, most, 100 * MB, 0, ELASTIC_CALM, 6000 * MB, 0, target), base);
    }

    /// Three fifths of an 8 GB card's budget, at most 4000 MiB and two thirds of the
    /// process's budget, at least 2880 MiB (or half the process's budget); other cards none.
    #[test]
    fn fifths_budget_of_7_to_10_gib_cards() {
        const MIB: u64 = 1 << 20;
        assert_eq!(fifths_budget(7_400 * MIB, 8 << 30), Some(4000 * MIB));
        assert_eq!(fifths_budget(6_000 * MIB, 8 << 30), Some(3600 * MIB));
        assert_eq!(fifths_budget(4_000 * MIB, 8 << 30), Some(2400 * MIB));
        assert_eq!(fifths_budget(9_000 * MIB, 7 << 30), Some(4000 * MIB), "by the card's memory, at most 4000");
        assert_eq!(fifths_budget(1_000 * MIB, 8 << 30), Some(600 * MIB));
        assert_eq!(fifths_budget(8 << 30, 6 << 30), None);
        assert_eq!(fifths_budget(10 << 30, 10 << 30), None);
        assert_eq!(fifths_budget(0, 8 << 30), None);
        for p in [5_123_456_789u64, 7_777_777_777] {
            assert_eq!(fifths_budget(p, 8 << 30).unwrap() & 0xFFFF, 0);
        }
    }

    /// The raised pool: 12 GiB within three fifths of the card and three quarters of the
    /// arena, one asked for up to 16 GiB within three quarters of the card; none on a card
    /// under 14 GiB or where it would be no raise.
    #[test]
    fn raised_budget_by_card_arena_and_ask() {
        const GIB: u64 = 1 << 30;
        const MIB: u64 = 1 << 20;
        let own = 6236 * MIB;
        assert_eq!(raised_budget(0, own, 0, 12 * GIB), None);
        assert_eq!(raised_budget(0, own, 0, 16 * GIB), Some((16 * GIB * 3 / 5) & !0xFFFF));
        assert_eq!(raised_budget(0, own, 0, 24 * GIB), Some(12 * GIB));
        assert_eq!(raised_budget(0, own, 12 * GIB, 24 * GIB), Some(9 * GIB));
        assert_eq!(raised_budget(0, own, 8 * GIB, 24 * GIB), None, "the arena leaves no raise");
        assert_eq!(raised_budget(20 * GIB, own, 0, 32 * GIB), Some(16 * GIB));
        assert_eq!(raised_budget(20 * GIB, own, 0, 16 * GIB), Some(12 * GIB));
        assert_eq!(raised_budget(0, 0, 0, 24 * GIB), None);
        for b in [raised_budget(0, own, 0, 17 * GIB + 12345), raised_budget(13 * GIB + 7, own, 0, 24 * GIB)] {
            assert_eq!(b.unwrap() & 0xFFFF, 0, "a multiple of 64 KiB");
        }
    }

    /// The mip job's free bytes are clamped to 0x7FFF pages of 64 KiB, and pass as they are
    /// at zero or less and under the clamp.
    #[test]
    fn free_bytes_clamped_to_the_jobs_count() {
        assert_eq!(clamp_free_bytes(0), 0);
        assert_eq!(clamp_free_bytes(-65536), (-65536i64) as u64);
        assert_eq!(clamp_free_bytes(65536 * 10), 65536 * 10);
        assert_eq!(clamp_free_bytes(65536 * 10 + 5), 65536 * 10, "whole pages, as the job keeps them");
        assert_eq!(clamp_free_bytes(8 << 30), FREE_PAGES_MOST << 16);
        assert_eq!(((clamp_free_bytes(i64::MAX) >> 16) as u32) << 16, (FREE_PAGES_MOST as u32) << 16);
        assert!((((clamp_free_bytes(i64::MAX) >> 16) as u32) << 16) as i32 > 0, "no overflow in 32 bits");
    }

    #[test]
    fn auto_stream_budget_only_lowers_small_cards_without_an_asked_budget() {
        const MIB: u64 = 1 << 20;
        // An asked-for budget always stands, whatever the card.
        for sized in [false, true] {
            assert_eq!(auto_stream_budget(2000 * MIB, 8 << 30, 8 << 30, sized), 2000 * MIB);
            assert_eq!(auto_stream_budget(2000 * MIB, 16 << 30, 16 << 30, sized), 2000 * MIB);
            // A larger adapter whose process budget currently sits below the
            // gate (pressure) is not a small card.
            assert_eq!(auto_stream_budget(0, 8 << 30, 16 << 30, sized), 0);
            assert_eq!(auto_stream_budget(0, 4 << 30, 16 << 30, sized), 0);
            // At and above the physical gate, and with either figure unknown,
            // nothing is asked for.
            assert_eq!(auto_stream_budget(0, 10 << 30, 10 << 30, sized), 0);
            assert_eq!(auto_stream_budget(0, 16 << 30, 16 << 30, sized), 0);
            assert_eq!(auto_stream_budget(0, 0, 0, sized), 0);
            assert_eq!(auto_stream_budget(0, 8 << 30, 0, sized), 0);
        }
        // The third (CLANCY_STREAM_AUTO=third): of the smaller of process
        // budget and the adapter's physical memory.
        assert_eq!(auto_stream_budget(0, 8 << 30, 8 << 30, false), ((8 << 30) / 3) & !0xFFFF);
        assert_eq!(auto_stream_budget(0, 6 << 30, 8 << 30, false), 2 << 30);
        // Sized: 2300 MB under 7 GiB (6 GB cards), 3000 MB under 10 GiB (8 GB), whatever the
        // process budget; never under the title's stop at 2000 MB.
        assert_eq!(auto_stream_budget(0, 5 << 30, 6 << 30, true), 2300 * MIB);
        assert_eq!(auto_stream_budget(0, 7 << 30, 8 << 30, true), 3000 * MIB);
        assert_eq!(auto_stream_budget(0, 4 << 30, 8 << 30, true), 3000 * MIB);
    }

    fn sample(system: u64, budget: u64) -> Option<crate::cardmem::Figures> {
        Some(crate::cardmem::Figures { budget, system, used: 0 })
    }

    #[test]
    fn an_integrated_gpu_is_sized_by_its_memory_budget_not_its_dedicated_share() {
        const MIB: u64 = 1 << 20;
        let uma = |system, budget, sized| {
            auto_stream_budget_for_adapter(sample(system, budget), 512 * MIB, 0, Some(true), sized)
        };
        // A 512 MB share sized it as a 6 GB card; 9,240 MB of budget is an 8 GB card's.
        assert_eq!(auto_stream_budget(0, 9_240 * MIB, 512 * MIB, true), 2300 * MIB);
        assert_eq!(uma(9_240 * MIB, 9_240 * MIB, true), 3000 * MIB);
        assert_eq!(uma(6 << 30, 6 << 30, true), 2300 * MIB);
        // The third: of the process's budget, rounded down to 64 KiB.
        assert_eq!(uma(9_240 * MIB, 9_240 * MIB, false), 3_080 * MIB);
        assert_eq!(uma(9_240 * MIB, 8_924 * MIB, false), 2_974 * MIB + 640 * 1024);
        // At and above 10 GiB of budget the title's stands, as for a card.
        for sized in [false, true] {
            assert_eq!(uma(10 << 30, 10 << 30, sized), 0);
            assert_eq!(uma(12 << 30, 6 << 30, sized), 0);
            assert_eq!(uma(12 << 30, 1, sized), 0);
        }
    }

    #[test]
    fn an_integrated_gpu_with_no_memory_left_gets_the_least_automatic_budget() {
        const MIB: u64 = 1 << 20;
        for sized in [false, true] {
            // A budget of zero is no memory left, whatever the gate says.
            for system in [0, 8 << 30, 12 << 30] {
                let asked = auto_stream_budget_for_adapter(sample(system, 0), 512 * MIB, 0, Some(true), sized);
                assert_eq!(asked, AUTO_SMALL_MB << 20, "system = {system}, sized = {sized}");
            }
        }
        // A third that rounds to zero (a budget under 192 KiB) gets it too; one of 64 KiB is
        // kept, as the third is for a card.
        for budget in [1, 196_607] {
            let asked = auto_stream_budget_for_adapter(sample(8 << 30, budget), 512 * MIB, 0, Some(true), false);
            assert_eq!(asked, AUTO_SMALL_MB << 20, "budget = {budget}");
        }
        let asked = auto_stream_budget_for_adapter(sample(8 << 30, 196_608), 512 * MIB, 0, Some(true), false);
        assert_eq!(asked, 64 << 10);
        // Sized, the budget is the integrated GPU's size, whatever the process's share.
        let asked = auto_stream_budget_for_adapter(sample(8 << 30, 1), 512 * MIB, 0, Some(true), true);
        assert_eq!(asked, 3000 * MIB);
    }

    #[test]
    fn an_unknown_architecture_or_an_integrated_gpu_without_figures_keeps_the_titles_budget() {
        for sized in [false, true] {
            assert_eq!(auto_stream_budget_for_adapter(sample(8 << 30, 8 << 30), 8 << 30, 0, None, sized), 0);
            assert_eq!(auto_stream_budget_for_adapter(None, 8 << 30, 0, Some(true), sized), 0);
        }
        // A card needs no figures to be sized; its third does.
        assert_eq!(auto_stream_budget_for_adapter(None, 8 << 30, 0, Some(false), true), 3000 << 20);
        assert_eq!(auto_stream_budget_for_adapter(None, 8 << 30, 0, Some(false), false), 0);
    }

    #[test]
    fn a_card_is_sized_as_before_by_its_dedicated_memory_and_a_named_card_budget() {
        const MIB: u64 = 1 << 20;
        for sized in [false, true] {
            for (dedicated, budget) in [(8u64 << 30, 9u64 << 30), (6 << 30, 5226 * MIB), (16 << 30, 4 << 30), (0, 8 << 30)] {
                assert_eq!(
                    auto_stream_budget_for_adapter(sample(9 << 30, budget), dedicated, 0, Some(false), sized),
                    auto_stream_budget(0, budget, dedicated, sized),
                    "dedicated = {dedicated}, budget = {budget}, sized = {sized}"
                );
            }
            // A card's third of zero keeps the title's.
            assert_eq!(auto_stream_budget_for_adapter(sample(9 << 30, 1), 8 << 30, 0, Some(false), false), 0);
        }
        // A card budget named under the memory sizes the adapter as one of that much.
        assert_eq!(auto_stream_budget_for_adapter(sample(16 << 30, 6 << 30), 16 << 30, 6 << 30, Some(false), true), 2300 * MIB);
        assert_eq!(auto_stream_budget_for_adapter(sample(16 << 30, 8 << 30), 512 * MIB, 8 << 30, Some(true), true), 3000 * MIB);
    }

    fn refused(budget: u64, budget_bytes: u64, room: u64, room_bytes: u64) -> Refused {
        Refused { budget, budget_bytes, room, room_bytes }
    }

    #[test]
    fn settling_resting_entries_reuses_capacity_while_reads_remain_in_flight() {
        let mut resting = Vec::with_capacity(8);
        resting.extend([(1u32, 0usize, 1u32), (2, 0, 1), (3, 0, 1), (4, 0, 1)]);
        let capacity = resting.capacity();
        let mut released = [0u32; 2];
        let mut released_count = 0;

        settle_resting(
            &mut resting,
            |page, _| page % 2 == 0,
            |page, _, _| {
                released[released_count] = page;
                released_count += 1;
            },
        );

        released.sort_unstable();
        assert_eq!(released, [1, 3]);
        assert_eq!(resting.len(), 2);
        assert!(resting.iter().all(|(page, _, _)| page % 2 == 0));
        assert_eq!(resting.capacity(), capacity);

        for _ in 0..32 {
            settle_resting(
                &mut resting,
                |_, _| true,
                |_, _, _| panic!("in-flight entries must remain"),
            );
            assert_eq!(resting.capacity(), capacity);
        }
    }

    #[test]
    fn refusals_quiet_until_a_hand_out_is_refused() {
        let mut r = Refusals::new();
        let t0 = Instant::now();
        assert_eq!(r.note(t0, Refused::default()), None);
        assert_eq!(r.note(t0 + Duration::from_secs(600), Refused::default()), None);
    }

    #[test]
    fn first_refusal_said_at_once_then_at_most_once_a_period() {
        let mut r = Refusals::new();
        let t0 = Instant::now();
        assert_eq!(
            r.note(t0, refused(3, 3 << 20, 1, 64 << 10)),
            Some((refused(3, 3 << 20, 1, 64 << 10), None))
        );
        // Within the period: counted and summed, not said.
        assert_eq!(
            r.note(t0 + Duration::from_secs(1), refused(5, 5 << 20, 0, 0)),
            None
        );
        assert_eq!(
            r.note(
                t0 + REFUSALS_EVERY - Duration::from_millis(1),
                refused(2, 8 << 10, 4, 4 << 20)
            ),
            None
        );
        // At the period: the sums since the last line, per reason, and the time since it.
        assert_eq!(
            r.note(t0 + REFUSALS_EVERY, Refused::default()),
            Some((refused(7, (5 << 20) + (8 << 10), 4, 4 << 20), Some(REFUSALS_EVERY)))
        );
        // Counts and bytes start again from zero.
        assert_eq!(r.note(t0 + 3 * REFUSALS_EVERY, Refused::default()), None);
        assert_eq!(
            r.note(t0 + 3 * REFUSALS_EVERY, refused(0, 0, 2, 128 << 10)),
            Some((refused(0, 0, 2, 128 << 10), Some(2 * REFUSALS_EVERY)))
        );
    }

    #[test]
    fn refusals_line_says_the_bytes_refused_per_reason() {
        let line = refusals_line(
            refused(12, 48 << 20, 3, 1_258_291),
            Some(REFUSALS_EVERY),
            1998 << 20,
            2000 << 20,
            budget_from(BUDGET_AUTO),
        );
        assert_eq!(
            line,
            "streamed memory: 12 refusals of 48.0 MB in all for the title's budget and 3 of 1.2 MB \
             for room in the arena in the last 60 s (in use 1998.0 MB of a 2000.0 MB budget, \
             automatic for this card's memory); while refused, the title may show lower-detail or \
             missing streamed models and textures"
        );
        let first = refusals_line(
            refused(1, 64 << 10, 0, 0),
            None,
            0,
            0,
            budget_from(BUDGET_TITLES),
        );
        assert!(first.contains(
            "1 refusal of 0.1 MB in all for the title's budget and 0 of 0.0 MB for room in the \
             arena since the start (in use 0.0 MB of a 0.0 MB budget, the title's own)"
        ));
        assert_eq!(budget_from(BUDGET_ASKED), "asked for at launch");
    }

    #[test]
    fn only_an_asked_budget_refusing_thousands_a_period_warns() {
        // The reporter's period (#4320): 28,034,417 refusals under 2600 MB
        // asked for at launch.
        let storm = refused(28_034_417, 4_842_576_000_000, 0, 0);
        assert!(starved_by_asked_budget(storm, BUDGET_ASKED));
        // The user set nothing: the title's own budget, or the automatic one.
        assert!(!starved_by_asked_budget(storm, BUDGET_AUTO));
        assert!(!starved_by_asked_budget(storm, BUDGET_TITLES));
        // A start-up blip, and the boundary.
        for (n, warns) in [(4, false), (9_999, false), (10_000, true)] {
            let r = refused(n, n << 16, 0, 0);
            assert_eq!(starved_by_asked_budget(r, BUDGET_ASKED), warns, "{n}");
        }
        // Refusals for room in the arena are not the budget's.
        let room = refused(0, 0, 1_000_000, 0);
        assert!(!starved_by_asked_budget(room, BUDGET_ASKED));

        let line = starved_line(storm, Some(Duration::from_secs(60)), 2600 << 20);
        assert!(line.contains("2600 MB"), "{line}");
        assert!(line.contains("28034417 streamed loads"), "{line}");
        assert!(line.contains("in the last 60 s"), "{line}");
        assert!(line.contains("stream_budget"), "{line}");
        assert!(line.contains("--stream-budget"), "{line}");
    }

    #[test]
    fn the_lock_is_taken_only_with_refusals_new_or_held() {
        assert!(!must_note(Refused::default(), false));
        assert!(must_note(Refused::default(), true));
        assert!(must_note(refused(0, 0, 1, 0), false));
        // Bytes swapped in the report after their count still go in.
        assert!(must_note(refused(0, 64 << 10, 0, 0), false));
        let mut r = Refusals::new();
        let t0 = Instant::now();
        assert!(!r.held());
        assert!(r.note(t0, refused(1, 1, 0, 0)).is_some());
        assert!(!r.held());
        assert_eq!(r.note(t0, refused(0, 0, 1, 1)), None);
        assert!(r.held());
        assert!(r.note(t0 + REFUSALS_EVERY, Refused::default()).is_some());
        assert!(!r.held());
    }

    #[test]
    fn refusal_sums_saturate() {
        let mut r = Refusals::new();
        let t0 = Instant::now();
        assert!(r.note(t0, refused(1, 1, 0, 0)).is_some());
        assert_eq!(r.note(t0, refused(1, u64::MAX, 0, 0)), None);
        assert_eq!(
            r.note(t0 + REFUSALS_EVERY, Refused::default()),
            Some((refused(1, u64::MAX, 0, 0), Some(REFUSALS_EVERY)))
        );
    }

    const MIB: u64 = 1 << 20;

    #[test]
    fn a_loan_fits_the_hand_out_and_a_step_up_to_the_ceiling() {
        // The pool full at a budget of 2000 MB (#1523): a hand-out of 4 MB
        // raises it by what it needs and the step.
        assert_eq!(loan(2000 * MIB, 4 * MIB, 2000 * MIB, 3977 * MIB), Some(2068 * MIB));
        // Near the ceiling: up to it and no further.
        assert_eq!(loan(3950 * MIB, 4 * MIB, 3950 * MIB, 3977 * MIB), Some(3977 * MIB));
        // Past it: refused, as with no loan.
        assert_eq!(loan(3975 * MIB, 4 * MIB, 3975 * MIB, 3977 * MIB), None);
        // Never under the budget.
        assert_eq!(loan(2000 * MIB, 4 * MIB, 3000 * MIB, 3977 * MIB), Some(3000 * MIB));
        // A garbage estimate that overflows is refused.
        assert_eq!(loan(u64::MAX, 1, 0, u64::MAX), None);
        // Review on 487fafd (#2203): a budget over the ceiling (a new look
        // lowered it), with a hand-out that fits under the ceiling: the
        // ceiling, never the budget over it.
        assert_eq!(loan(2000 * MIB, 64 * MIB, 2164 * MIB, 2100 * MIB), Some(2100 * MIB));
        // And past the ceiling, refused.
        assert_eq!(loan(2000 * MIB, 200 * MIB, 2164 * MIB, 2100 * MIB), None);
        // A use and a ceiling off the title's 64 KiB: the ceiling is taken
        // down to 64 KiB first, so a hand-out between the two is refused,
        // never lent a budget rounded under it.
        let k64 = 64 << 10;
        assert_eq!(loan(2000 * MIB + k64 / 2, k64, 2000 * MIB, 2000 * MIB + 7 * k64 / 4), None);
        assert_eq!(loan(2000 * MIB, k64, 2000 * MIB, 2000 * MIB + k64 + 1), Some(2000 * MIB + k64));
    }

    #[test]
    fn the_ceiling_is_the_use_and_the_cards_room_never_the_budget() {
        // #2216: a budget of 2000 MB with 1500 MB in use and 500 MB of room
        // on the card may hold 2000 MB, not the budget and the room (2500).
        assert_eq!(loan_ceiling(1500 * MIB, 3977 * MIB, Some(500 * MIB)), 2000 * MIB);
        // The review's second case: with 100 MB of room, 1600 MB, not 2100.
        assert_eq!(loan_ceiling(1500 * MIB, 3977 * MIB, Some(100 * MIB)), 1600 * MIB);
        assert_eq!(loan_ceiling(2000 * MIB, 3977 * MIB, Some(700 * MIB)), 2700 * MIB);
        // At most the title's own budget.
        assert_eq!(loan_ceiling(3000 * MIB, 3977 * MIB, Some(2000 * MIB)), 3977 * MIB);
        // No room: what is held, all of it (the CPU's chunks with the GPU's).
        assert_eq!(loan_ceiling(1500 * MIB, 3977 * MIB, Some(0)), 1500 * MIB);
        // A use past the title's budget is kept, never cut under.
        assert_eq!(loan_ceiling(4000 * MIB, 3977 * MIB, Some(0)), 4000 * MIB);
        // No figures from the system: nothing past what is held.
        assert_eq!(loan_ceiling(1500 * MIB, 3977 * MIB, None), 1500 * MIB);
    }

    #[test]
    fn a_budget_lent_steps_back_with_the_use_and_never_under_it() {
        assert_eq!(repaid(3000 * MIB, 2000 * MIB, 2500 * MIB), 2500 * MIB);
        // The use in 64 KiB, as the title counts it.
        assert_eq!(repaid(3000 * MIB, 2000 * MIB, 2500 * MIB + 1), 2500 * MIB + 0x10000);
        assert_eq!(repaid(3000 * MIB, 2000 * MIB, 1800 * MIB), 2000 * MIB);
        // Never up.
        assert_eq!(repaid(2500 * MIB, 2000 * MIB, 2600 * MIB), 2500 * MIB);
        assert_eq!(repaid(2000 * MIB, 2000 * MIB, 2600 * MIB), 2000 * MIB);
    }

    // A title of statics for the tests that take its lock: its counters,
    // budgets and pause byte, and lock functions that do nothing. Those
    // tests run one at a time ([`title_of_statics`]) and set what they read.
    static T_USED: AtomicU64 = AtomicU64::new(0);
    static T_BUDGET: AtomicU64 = AtomicU64::new(0);
    static T_STARVED: AtomicU8 = AtomicU8::new(0);
    static T_PEAK: AtomicU64 = AtomicU64::new(0);
    static T_CATEGORIES: [AtomicU64; CATEGORIES] = [const { AtomicU64::new(0) }; CATEGORIES];
    static T_PAUSE: AtomicU8 = AtomicU8::new(0);
    static SERIAL: Mutex<()> = Mutex::new(());

    thread_local! {
        /// What a test does as the next loan starts ([`Locked::lend`]), once:
        /// a look at the card or a change of the pause that comes between a
        /// hand-out's settle and its loan.
        static AT_LEND: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    }

    /// As a loan starts: what a test set for it ([`AT_LEND`]).
    pub(super) fn at_lend() {
        if let Some(f) = AT_LEND.with(|a| a.borrow_mut().take()) {
            f();
        }
    }

    /// `f` runs as the next loan starts, and only then.
    fn at_next_lend(f: impl FnOnce() + 'static) {
        AT_LEND.with(|a| *a.borrow_mut() = Some(Box::new(f)));
    }

    /// Takes back what no loan ran ([`at_next_lend`]); whether there was any.
    fn unarm_lend() -> bool {
        AT_LEND.with(|a| a.borrow_mut().take()).is_some()
    }

    /// Installs the title of statics (once), holds the tests that use it
    /// one at a time, and sets its pool at `used` of a budget lowered to
    /// `lowered` from 3977 MB, out of any pause, with nothing lent, and a
    /// look at the card that gives 4 GiB of room.
    fn title_of_statics(used: u64, lowered: u64) -> std::sync::MutexGuard<'static, ()> {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        extern "system" fn nothing(_: usize) {}
        let _ = TITLE.set(Title {
            lock: 0,
            lock_fn: nothing as *const () as usize,
            unlock_fn: nothing as *const () as usize,
            used: T_USED.as_ptr() as usize,
            budget: T_BUDGET.as_ptr() as usize,
            starved: T_STARVED.as_ptr() as usize,
            peak: T_PEAK.as_ptr() as usize,
            categories: T_CATEGORIES.as_ptr() as usize,
            pause: T_PAUSE.as_ptr() as usize,
        });
        T_USED.store(used, Relaxed);
        T_BUDGET.store(lowered, Relaxed);
        T_STARVED.store(0, Relaxed);
        T_PAUSE.store(0, Relaxed);
        OWN.store(3977 * MIB, Relaxed);
        LOWERED.store(lowered, Relaxed);
        CEILING.store(0, Relaxed);
        LOANS.store(0, Relaxed);
        REPAID_SAID.store(0, Relaxed);
        PAUSE_SAID.store(0, Relaxed);
        ELASTIC_BASE.store(0, Relaxed);
        ELASTIC_MOST.store(0, Relaxed);
        ELASTIC_NOW.store(0, Relaxed);
        ELASTIC_SEEN.store(0, Relaxed);
        ELASTIC_CALM_FRAMES.store(0, Relaxed);
        ELASTIC_TOP_SAID.store(false, Relaxed);
        unarm_lend();
        crate::cardmem::set_room(Some(4096 * MIB));
        serial
    }

    #[test]
    fn only_the_streaming_pause_lends_and_the_loan_is_repaid_after_it() {
        let _serial = title_of_statics(2000 * MIB, 2000 * MIB);
        let t = Locked::take();

        // While the game runs, the lowered budget refuses as before.
        assert!(!t.lend(4 * MIB));
        assert_eq!(T_BUDGET.load(Relaxed), 2000 * MIB);
        // Another kind of pause alone lends nothing.
        T_PAUSE.store(1, Relaxed);
        assert!(!t.lend(4 * MIB));
        // The streaming pause (alone or with the other) lends.
        T_PAUSE.store(STREAMING_PAUSE | 1, Relaxed);
        assert!(t.lend(4 * MIB));
        assert_eq!(T_BUDGET.load(Relaxed), 2068 * MIB);
        assert_eq!(CEILING.load(Relaxed), 3977 * MIB);
        T_USED.store(2004 * MIB, Relaxed);
        // In the pause nothing is repaid.
        t.settle();
        assert_eq!(T_BUDGET.load(Relaxed), 2068 * MIB);
        // Over: back to the use, then to the lowered budget as it falls.
        T_PAUSE.store(0, Relaxed);
        t.settle();
        assert_eq!(CEILING.load(Relaxed), 0);
        assert_eq!(T_BUDGET.load(Relaxed), 2004 * MIB);
        T_USED.store(1900 * MIB, Relaxed);
        t.settle();
        assert_eq!(T_BUDGET.load(Relaxed), 2000 * MIB);
        // With no budget lowered nothing is lent.
        LOWERED.store(0, Relaxed);
        T_PAUSE.store(STREAMING_PAUSE, Relaxed);
        T_USED.store(2000 * MIB, Relaxed);
        assert!(!t.lend(4 * MIB));
        assert_eq!(T_BUDGET.load(Relaxed), 2000 * MIB);
    }

    /// The elastic budget of a 3000 MB budget that rises to the title's 3977 MB, on
    /// the title of statics.
    fn elastic_of_statics(used: u64) -> std::sync::MutexGuard<'static, ()> {
        let serial = title_of_statics(used, 3000 * MIB);
        ELASTIC_BASE.store(3000 * MIB, Relaxed);
        ELASTIC_MOST.store(3977 * MIB, Relaxed);
        ELASTIC_NOW.store(3000 * MIB, Relaxed);
        serial
    }

    /// An 8 GB card's run: the elastic budget rose a step a frame and the next
    /// hand-out's settle took each step back as a loan repaid, so the pool sat at
    /// its 3000 MB with millions of refusals a minute. The rise is kept apart and
    /// stays through every settle.
    #[test]
    fn a_settle_keeps_the_elastic_rise() {
        let _serial = elastic_of_statics(3000 * MIB);
        let (card, target) = (6400 * MIB, 6963 * MIB);
        assert_eq!(elastic_step(100, card, 0, target), Some(3000 * MIB + ELASTIC_STEP));
        assert_eq!(T_BUDGET.load(Relaxed), 3000 * MIB + ELASTIC_STEP);
        // A hand-out's settle, out of the pause: the rise stays.
        Locked::take().settle();
        assert_eq!(T_BUDGET.load(Relaxed), 3000 * MIB + ELASTIC_STEP);
        // The next frame's refusals: a step more, kept too.
        assert_eq!(elastic_step(200, card, 0, target), Some(3000 * MIB + 2 * ELASTIC_STEP));
        Locked::take().settle();
        assert_eq!(T_BUDGET.load(Relaxed), 3000 * MIB + 2 * ELASTIC_STEP);
        assert_eq!(ELASTIC_NOW.load(Relaxed), 3000 * MIB + 2 * ELASTIC_STEP);
        // No refusals in a frame: it stays.
        assert_eq!(elastic_step(200, card, 0, target), None);
        Locked::take().settle();
        assert_eq!(T_BUDGET.load(Relaxed), 3000 * MIB + 2 * ELASTIC_STEP);
    }

    /// A budget asked for at launch is elastic as the automatic one, to the same
    /// bounds; one at or above the title's lowers nothing and says why.
    #[test]
    fn an_asked_budget_rises_as_the_automatic_one_up_to_the_titles_own() {
        let _serial = title_of_statics(2800 * MIB, 2800 * MIB);
        set_elastic(2800 * MIB, 3977 * MIB, 4096 * MIB);
        assert_eq!(ELASTIC_MOST.load(Relaxed), 3977 * MIB);
        let (card, target) = (5000 * MIB, 7147 * MIB);
        let mut total = 0;
        let mut budget = 2800 * MIB;
        while let Some(next) = {
            total += 1000;
            T_USED.store(T_BUDGET.load(Relaxed), Relaxed);
            elastic_step(total, card, 0, target)
        } {
            assert_eq!(next, (budget + ELASTIC_STEP).min(3977 * MIB));
            assert_eq!(T_BUDGET.load(Relaxed), next);
            budget = next;
        }
        // At the title's own, and no further.
        assert_eq!(budget, 3977 * MIB);
        assert!(ELASTIC_TOP_SAID.load(Relaxed));
        // Within the arena where that is the smaller.
        set_elastic(2800 * MIB, 3977 * MIB, 3200 * MIB);
        assert_eq!(ELASTIC_MOST.load(Relaxed), 3200 * MIB);
        // A raise above the title's own: the line says it is ignored.
        let line = above_own_line(8000 * MIB, 6236 * MIB, "--stream-budget");
        assert!(line.contains("--stream-budget, 8000 MB"), "{line}");
        assert!(line.contains("6236 MB"), "{line}");
        assert!(line.contains("a raise above it is ignored"), "{line}");
    }

    /// A loan made in the streaming pause is repaid down to the elastic budget
    /// where that has risen past the lowered one, never under it; a lowering of
    /// the elastic budget takes the title's down with it out of the pause.
    #[test]
    fn a_loan_is_repaid_down_to_the_elastic_budget_and_no_further() {
        let _serial = elastic_of_statics(3000 * MIB);
        let (card, target) = (6400 * MIB, 6963 * MIB);
        assert_eq!(elastic_step(100, card, 0, target), Some(3032 * MIB));
        assert_eq!(elastic_step(200, card, 0, target), Some(3064 * MIB));
        T_USED.store(3064 * MIB, Relaxed);
        // A loan in the pause.
        T_PAUSE.store(STREAMING_PAUSE, Relaxed);
        let t = Locked::take();
        assert!(t.lend(4 * MIB));
        assert_eq!(T_BUDGET.load(Relaxed), 3132 * MIB);
        // Over, with the use back down: repaid to the elastic budget, not to 3000.
        T_PAUSE.store(0, Relaxed);
        T_USED.store(2500 * MIB, Relaxed);
        t.settle();
        assert_eq!(T_BUDGET.load(Relaxed), 3064 * MIB);
        drop(t);
        // Calm: the elastic budget steps down, and the title's with it.
        ELASTIC_CALM_FRAMES.store(ELASTIC_CALM, Relaxed);
        assert_eq!(elastic_step(200, card, 0, target), Some(3032 * MIB));
        assert_eq!(T_BUDGET.load(Relaxed), 3032 * MIB);
    }

    /// A resource map of `sizes`, all virtual chunks, as the title lays one
    /// out: the counts at +0 and +1, the chunks' `{source, destination,
    /// size}` from +16.
    fn map_of(sizes: &[u64]) -> Vec<u8> {
        map_of_kinds(sizes, &[])
    }

    /// A resource map of `virtuals` (the CPU's chunks) then `physicals`
    /// (the GPU's).
    fn map_of_kinds(virtuals: &[u64], physicals: &[u64]) -> Vec<u8> {
        let sizes: Vec<u64> = virtuals.iter().chain(physicals).copied().collect();
        let mut map = vec![0u8; 16 + 24 * sizes.len()];
        map[0] = virtuals.len() as u8;
        map[1] = physicals.len() as u8;
        for (i, size) in sizes.iter().enumerate() {
            map[16 + 24 * i + 16..16 + 24 * i + 24].copy_from_slice(&size.to_le_bytes());
        }
        map
    }

    /// In the streaming pause, a map whose estimate is lent for, of which a
    /// small chunk makes a new small page (the title's count up 64 KiB) and
    /// a later chunk finds no room in the arena, is refused with nothing
    /// handed out, and nothing lent either: the budget, the count and the
    /// loans are where they were before the map. Then the arena has room
    /// again for that later chunk alone, which is lent for and stays lent.
    #[test]
    fn a_map_refused_after_its_loan_gives_the_loan_back() {
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        let _serial = title_of_statics(2000 * MIB, 2000 * MIB);
        T_PAUSE.store(STREAMING_PAUSE, Relaxed);
        // An arena of two pages: the small page takes the first, and a block
        // of two pages then finds no room.
        // SAFETY: a new reservation, the test's own.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 2 * PAGE, MEM_RESERVE, PAGE_READWRITE) } as usize;
        assert_ne!(base, 0, "the test's arena was reserved");
        *state() = Some(State::new(base, 2));

        let mut map = map_of(&[4096, 2 * PAGE as u64]);
        // SAFETY: a map of the title's shape, the test's own for the call.
        assert!(!unsafe { alloc_map(map.as_mut_ptr()) });
        assert_eq!(T_USED.load(Relaxed), 2000 * MIB, "the small page went back with the map");
        assert_eq!(T_BUDGET.load(Relaxed), 2000 * MIB, "the map's loan went back with it");
        assert_eq!(LOANS.load(Relaxed), 0);
        assert!(state().as_ref().is_some_and(|s| s.small.is_empty() && s.blocks.is_empty()));

        // The block alone fits the arena now: lent for, handed out, kept.
        let mut map = map_of(&[2 * PAGE as u64]);
        // SAFETY: as above.
        assert!(unsafe { alloc_map(map.as_mut_ptr()) });
        assert_eq!(T_USED.load(Relaxed), 2000 * MIB + 2 * PAGE as u64);
        assert_eq!(T_BUDGET.load(Relaxed), 2064 * MIB + 2 * PAGE as u64);
        assert_eq!(LOANS.load(Relaxed), 1);
        // SAFETY: as above.
        unsafe { free_map(map.as_mut_ptr()) };
        assert_eq!(T_USED.load(Relaxed), 2000 * MIB);

        *state() = None;
        // SAFETY: the test's reservation; nothing in it is handed out now.
        unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
    }

    /// The review's case (#2216) end to end, with pages of the CPU in the
    /// use: a budget of three pages with two of them held by a CPU chunk,
    /// and a card with room for one more page. A GPU chunk of two pages
    /// fits the budget and the room (four pages) but not the use and the
    /// room (three): refused, with nothing lent and the CPU's pages kept.
    /// In a pause with room for two pages it is lent for.
    #[test]
    fn a_loan_grows_the_pool_by_the_cards_room_past_its_use_not_its_budget() {
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        let page = PAGE as u64;
        let _serial = title_of_statics(0, 3 * page);
        // SAFETY: a new reservation, the test's own.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 4 * PAGE, MEM_RESERVE, PAGE_READWRITE) } as usize;
        assert_ne!(base, 0, "the test's arena was reserved");
        *state() = Some(State::new(base, 4));

        // Out of the pause, two pages of the CPU under the budget of three.
        let mut cpu = map_of_kinds(&[2 * page], &[]);
        // SAFETY: a map of the title's shape, the test's own for the call.
        assert!(unsafe { alloc_map(cpu.as_mut_ptr()) });
        assert_eq!(T_USED.load(Relaxed), 2 * page);

        // In the pause, room for one page: two of the GPU's are refused.
        T_PAUSE.store(STREAMING_PAUSE, Relaxed);
        crate::cardmem::set_room(Some(page));
        let mut gpu = map_of_kinds(&[], &[2 * page]);
        // SAFETY: as above.
        assert!(!unsafe { alloc_map(gpu.as_mut_ptr()) });
        assert_eq!(T_BUDGET.load(Relaxed), 3 * page, "nothing was lent past the use and the room");
        assert_eq!(T_USED.load(Relaxed), 2 * page, "the CPU's pages are kept");
        assert_eq!(LOANS.load(Relaxed), 0);

        // A ceiling never rises within a pause: the next pause, with room
        // for two pages, lends for it, up to the use and the room.
        T_PAUSE.store(0, Relaxed);
        Locked::take().settle();
        T_PAUSE.store(STREAMING_PAUSE, Relaxed);
        crate::cardmem::set_room(Some(2 * page));
        // SAFETY: as above.
        assert!(unsafe { alloc_map(gpu.as_mut_ptr()) });
        assert_eq!(T_USED.load(Relaxed), 4 * page);
        assert_eq!(T_BUDGET.load(Relaxed), 4 * page);
        assert_eq!(LOANS.load(Relaxed), 1);

        // SAFETY: as above, each map handed out once.
        unsafe {
            free_map(gpu.as_mut_ptr());
            free_map(cpu.as_mut_ptr());
        }
        assert_eq!(T_USED.load(Relaxed), 0);
        *state() = None;
        // SAFETY: the test's reservation; nothing in it is handed out now.
        unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
    }

    /// Over a long pause the card's room can fall as its other memory
    /// grows: a new look lowers the ceiling and a budget lent past it comes
    /// back to it, never under the use; a look with more room does not raise
    /// it again within the pause.
    #[test]
    fn the_pause_ceiling_follows_a_falling_card_room_and_never_rises() {
        let _serial = title_of_statics(2000 * MIB, 2000 * MIB);
        T_PAUSE.store(STREAMING_PAUSE, Relaxed);
        crate::cardmem::set_room(Some(400 * MIB));
        let t = Locked::take();
        assert!(t.lend(100 * MIB));
        assert_eq!(CEILING.load(Relaxed), 2400 * MIB);
        assert_eq!(T_BUDGET.load(Relaxed), 2164 * MIB);
        T_USED.store(2100 * MIB, Relaxed);

        // The card's other memory took the room: back to the use.
        crate::cardmem::set_room(Some(0));
        t.settle();
        assert_eq!(CEILING.load(Relaxed), 2100 * MIB);
        assert_eq!(T_BUDGET.load(Relaxed), 2100 * MIB);
        // Room again: the ceiling stays where it fell in this pause.
        crate::cardmem::set_room(Some(1000 * MIB));
        assert!(!t.lend(64 * MIB));
        assert_eq!(CEILING.load(Relaxed), 2100 * MIB);
        assert_eq!(T_BUDGET.load(Relaxed), 2100 * MIB);

        // Over: back down with the use, to the lowered budget.
        T_PAUSE.store(0, Relaxed);
        T_USED.store(1900 * MIB, Relaxed);
        t.settle();
        assert_eq!(CEILING.load(Relaxed), 0);
        assert_eq!(T_BUDGET.load(Relaxed), 2000 * MIB);
    }

    /// With no figures of the card's memory, nothing is lent in the pause
    /// and nothing held: the lowered budget stands as before.
    #[test]
    fn with_no_figures_of_the_card_nothing_is_lent() {
        let _serial = title_of_statics(2000 * MIB, 2000 * MIB);
        T_PAUSE.store(STREAMING_PAUSE, Relaxed);
        crate::cardmem::set_room(None);
        let t = Locked::take();
        assert!(!t.lend(4 * MIB));
        assert_eq!(T_BUDGET.load(Relaxed), 2000 * MIB);
        assert_eq!(LOANS.load(Relaxed), 0);
        // Nor is the budget held under the lowered one.
        T_USED.store(1500 * MIB, Relaxed);
        t.settle();
        assert_eq!(T_BUDGET.load(Relaxed), 2000 * MIB);
    }

    /// The review's case on 62316b7 (#2203): a budget of three pages with
    /// one held by a CPU chunk, and room on the card for one more page. A
    /// GPU chunk of two pages fits the lowered budget (three pages), but in
    /// the pause the budget stands at the use and the room (two pages), and
    /// it is refused with nothing lent and the CPU's page kept. Once the
    /// pause is over the budget is the lowered one again, and in a pause with
    /// room for two pages the chunk goes in under the budget, with no loan.
    #[test]
    fn in_the_pause_a_hand_out_under_the_budget_is_held_to_the_cards_room() {
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        let page = PAGE as u64;
        let _serial = title_of_statics(0, 3 * page);
        // SAFETY: a new reservation, the test's own.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 4 * PAGE, MEM_RESERVE, PAGE_READWRITE) } as usize;
        assert_ne!(base, 0, "the test's arena was reserved");
        *state() = Some(State::new(base, 4));

        let mut cpu = map_of_kinds(&[page], &[]);
        // SAFETY: a map of the title's shape, the test's own for the call.
        assert!(unsafe { alloc_map(cpu.as_mut_ptr()) });
        assert_eq!(T_USED.load(Relaxed), page);

        T_PAUSE.store(STREAMING_PAUSE, Relaxed);
        crate::cardmem::set_room(Some(page));
        let mut gpu = map_of_kinds(&[], &[2 * page]);
        // SAFETY: as above.
        assert!(!unsafe { alloc_map(gpu.as_mut_ptr()) });
        assert_eq!(T_BUDGET.load(Relaxed), 2 * page, "the budget the title sees is the use and the room");
        assert_eq!(T_USED.load(Relaxed), page, "the CPU's page is kept");
        assert_eq!(LOANS.load(Relaxed), 0);

        T_PAUSE.store(0, Relaxed);
        Locked::take().settle();
        assert_eq!(T_BUDGET.load(Relaxed), 3 * page, "back to the lowered budget");
        T_PAUSE.store(STREAMING_PAUSE, Relaxed);
        crate::cardmem::set_room(Some(2 * page));
        // SAFETY: as above.
        assert!(unsafe { alloc_map(gpu.as_mut_ptr()) });
        assert_eq!(T_USED.load(Relaxed), 3 * page);
        assert_eq!(T_BUDGET.load(Relaxed), 3 * page);
        assert_eq!(LOANS.load(Relaxed), 0, "under the budget: no loan");

        // SAFETY: as above, each map handed out once.
        unsafe {
            free_map(gpu.as_mut_ptr());
            free_map(cpu.as_mut_ptr());
        }
        assert_eq!(T_USED.load(Relaxed), 0);
        *state() = None;
        // SAFETY: the test's reservation; nothing in it is handed out now.
        unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
    }

    /// The small pages' side of the same: in the pause with room for two
    /// more pages than the use (one, a CPU chunk's), a map of three chunks
    /// of 36 KiB passes its estimate (two pages, as if they shared them), but
    /// nine slots each do not share a page: the third needs a third new
    /// page, past the budget held at the use and the room. It is refused,
    /// nothing is lent, and the two pages already made go back with the map.
    #[test]
    fn in_the_pause_a_new_small_page_past_the_cards_room_is_refused_and_rolled_back() {
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        let page = PAGE as u64;
        let _serial = title_of_statics(0, 10 * page);
        // SAFETY: a new reservation, the test's own.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 8 * PAGE, MEM_RESERVE, PAGE_READWRITE) } as usize;
        assert_ne!(base, 0, "the test's arena was reserved");
        *state() = Some(State::new(base, 8));

        let mut cpu = map_of_kinds(&[page], &[]);
        // SAFETY: a map of the title's shape, the test's own for the call.
        assert!(unsafe { alloc_map(cpu.as_mut_ptr()) });
        T_PAUSE.store(STREAMING_PAUSE, Relaxed);
        crate::cardmem::set_room(Some(2 * page));

        let mut small = map_of(&[36 << 10, 36 << 10, 36 << 10]);
        // SAFETY: as above.
        assert!(!unsafe { alloc_map(small.as_mut_ptr()) });
        assert_eq!(T_BUDGET.load(Relaxed), 3 * page, "held at the use and the room");
        assert_eq!(T_USED.load(Relaxed), page, "the small pages went back with the map");
        assert_eq!(LOANS.load(Relaxed), 0);
        assert!(state().as_ref().is_some_and(|s| s.small.is_empty()));

        // SAFETY: as above.
        unsafe { free_map(cpu.as_mut_ptr()) };
        *state() = None;
        // SAFETY: the test's reservation; nothing in it is handed out now.
        unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
    }

    /// Review on 487fafd (#2203): a new look lowers the pause's ceiling
    /// under a budget a loan raised, and before any settle a hand-out that
    /// fits under the new ceiling asks for a loan. The budget is held to the
    /// ceiling first: the hand-out fits there with no loan, and the budget
    /// the title sees is the ceiling, not the budget lent before. A hand-out
    /// past a ceiling lowered again is refused, the budget held to it all
    /// the same.
    #[test]
    fn a_loan_is_decided_with_the_budget_held_to_a_ceiling_a_new_look_lowered() {
        let _serial = title_of_statics(2000 * MIB, 2000 * MIB);
        T_PAUSE.store(STREAMING_PAUSE, Relaxed);
        crate::cardmem::set_room(Some(400 * MIB));
        assert!(Locked::take().lend(100 * MIB));
        assert_eq!(T_BUDGET.load(Relaxed), 2164 * MIB);
        assert_eq!(LOANS.load(Relaxed), 1);

        // The card's room falls to 100 MB: a ceiling of 2100 MB, under the
        // budget of 2164 MB, and a hand-out of 64 MB fits under both.
        crate::cardmem::set_room(Some(100 * MIB));
        assert!(Locked::take().lend(64 * MIB));
        assert_eq!(CEILING.load(Relaxed), 2100 * MIB);
        assert_eq!(T_BUDGET.load(Relaxed), 2100 * MIB, "held to the ceiling, not left at the budget lent");
        assert_eq!(LOANS.load(Relaxed), 1, "it fits under the ceiling: no loan");

        // Lower again, and a hand-out past it: refused, the budget held.
        crate::cardmem::set_room(Some(50 * MIB));
        assert!(!Locked::take().lend(64 * MIB));
        assert_eq!(CEILING.load(Relaxed), 2050 * MIB);
        assert_eq!(T_BUDGET.load(Relaxed), 2050 * MIB);
        assert_eq!(LOANS.load(Relaxed), 1);
    }

    /// The same end to end: a look that takes the card's room comes between
    /// a map's settle and its loan. The loan is decided by it, and the map,
    /// which does not fit, is refused with the budget held to its ceiling,
    /// not left over it for the title's own reservations until the next
    /// hand-out or release. The same where the pause itself begins between
    /// them.
    #[test]
    fn a_look_between_a_maps_settle_and_its_loan_holds_the_budget_it_leaves() {
        let _serial = title_of_statics(1500 * MIB, 2000 * MIB);
        T_PAUSE.store(STREAMING_PAUSE, Relaxed);
        // A map of 600 MB: past the budget, and refused before the arena is
        // asked, so there is none.
        let mut map = map_of(&[600 * MIB]);
        at_next_lend(|| crate::cardmem::set_room(Some(0)));
        // SAFETY: a map of the title's shape, the test's own for the call.
        assert!(!unsafe { alloc_map(map.as_mut_ptr()) });
        assert!(!unarm_lend(), "the look came as the loan started");
        assert_eq!(CEILING.load(Relaxed), 1500 * MIB, "no room on the card: the use");
        assert_eq!(T_BUDGET.load(Relaxed), 1500 * MIB, "the budget the title sees is held to it");
        assert_eq!(T_USED.load(Relaxed), 1500 * MIB);
        assert_eq!(LOANS.load(Relaxed), 0);

        // The pause is over, and begins again between the settle and the
        // loan, with room on the card for 300 MB: the map is refused, and the
        // budget held to 1800 MB.
        T_PAUSE.store(0, Relaxed);
        crate::cardmem::set_room(Some(4096 * MIB));
        Locked::take().settle();
        assert_eq!(T_BUDGET.load(Relaxed), 2000 * MIB);
        at_next_lend(|| {
            T_PAUSE.store(STREAMING_PAUSE, Relaxed);
            crate::cardmem::set_room(Some(300 * MIB));
        });
        // SAFETY: as above.
        assert!(!unsafe { alloc_map(map.as_mut_ptr()) });
        assert!(!unarm_lend(), "the pause began as the loan started");
        assert_eq!(CEILING.load(Relaxed), 1800 * MIB);
        assert_eq!(T_BUDGET.load(Relaxed), 1800 * MIB);
        assert_eq!(LOANS.load(Relaxed), 0);
    }

    /// A small generator for the walk below: xorshift64*, from a seed other
    /// than 0.
    struct Walk(u64);

    impl Walk {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }

        /// A chunk's size: one for slots, or one for a block of up to four
        /// pages.
        fn chunk(&mut self) -> u64 {
            let page = PAGE as u64;
            if self.below(2) == 0 { 1 + self.below(BIG - 1) } else { (1 + self.below(4)) * page - self.below(page / 2) }
        }
    }

    /// The pause and the card's room against whatever comes between (review
    /// on #2203): a walk of maps handed out and released, the title's own
    /// reservations from the pool and their release, looks at the card (with
    /// figures or none), and the pause held and let go, some of them as a
    /// loan starts, between a map's settle and its loan. After every
    /// hand-out and release:
    /// - in the pause, with figures, the budget the title sees stands at
    ///   most at the ceiling or the use, and the ceiling at most at the use
    ///   and the room of the last look (the most the pool held since that
    ///   look, any settle that read it saw no more), at most the title's own
    ///   budget; it never rises within a pause;
    /// - out of it, the budget is the lowered one, or steps back to it with
    ///   the use;
    /// - nothing is lent while the pause is not held, nor with no figures;
    /// - a budget a hand-out or a release lowers is never under the use;
    /// - the title's count is what the maps and its own reservations hold,
    ///   and a refused map leaves it, and the loans, as they were.
    #[test]
    fn the_budget_keeps_to_the_pause_and_the_cards_room_whatever_comes_between() {
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        let page = PAGE as u64;
        let up = |b: u64| b.saturating_add(0xFFFF) & !0xFFFF;
        let (start, lowered, own) = (1900 * MIB, 2000 * MIB, 3977 * MIB);
        // What the walks went through: loans, refused maps, budgets held
        // under the lowered one, budgets stepping back after a pause, and
        // looks and pauses that came as a loan started.
        let (mut lent, mut refused, mut held, mut stepping, mut between_looks, mut between_pauses) = (0, 0, 0, 0, 0, 0);
        for seed in [1u64, 2, 3, 1523, 2203, 2216, 0x5EED, 0xC0FFEE] {
            let _serial = title_of_statics(start, lowered);
            // SAFETY: a new reservation, the test's own.
            let base = unsafe { VirtualAlloc(std::ptr::null(), 64 * PAGE, MEM_RESERVE, PAGE_READWRITE) } as usize;
            assert_ne!(base, 0, "the test's arena was reserved");
            *state() = Some(State::new(base, 64));
            let mut walk = Walk(seed);
            let mut maps: Vec<Vec<u8>> = Vec::new();
            // The title's own reservations: the use at the start is theirs.
            let mut reserved = start;
            // The room of the last look (`title_of_statics`' at first), the
            // most the pool held since it, the pause's runs (a new one at
            // each change), and the ceiling last seen in a run.
            let mut room = Some(4096 * MIB);
            let mut held_since_look = start;
            let mut run = 0u64;
            let mut last = (u64::MAX, 0u64);
            for step in 0..3000 {
                let (used0, budget0, loans0) = (T_USED.load(Relaxed), T_BUDGET.load(Relaxed), LOANS.load(Relaxed));
                let paused0 = T_PAUSE.load(Relaxed) & STREAMING_PAUSE != 0;
                let room0 = room;
                // A hand-out or a release ran: the title's count is checked
                // against what is handed out, and the budget against the
                // pause. `between`: something came as one of its loans began.
                let (mut hooked, mut between) = (false, false);
                let mut ok = true;
                match walk.below(16) {
                    0..=5 => {
                        let virtuals: Vec<u64> = (0..walk.below(4)).map(|_| walk.chunk()).collect();
                        let mut physicals: Vec<u64> = (0..walk.below(4)).map(|_| walk.chunk()).collect();
                        if virtuals.is_empty() && physicals.is_empty() {
                            physicals.push(walk.chunk());
                        }
                        // A settle while it runs sees the use with at most
                        // a new small page for each of its small chunks.
                        let small = virtuals.iter().chain(&physicals).filter(|&&s| s < BIG).count() as u64;
                        let mut map = map_of_kinds(&virtuals, &physicals);
                        let (mut look, mut toggle) = (None, false);
                        if walk.below(3) == 0 {
                            if walk.below(2) == 0 {
                                look = Some(if walk.below(8) == 0 { None } else { Some(walk.below(700) * MIB) });
                            }
                            toggle = look.is_none() || walk.below(3) == 0;
                            at_next_lend(move || {
                                if let Some(r) = look {
                                    crate::cardmem::set_room(r);
                                }
                                if toggle {
                                    T_PAUSE.fetch_xor(STREAMING_PAUSE, Relaxed);
                                }
                            });
                            between = !unarm_lend_after(|| {
                                // SAFETY: a map of the title's shape, the test's own for the call.
                                ok = unsafe { alloc_map(map.as_mut_ptr()) };
                            });
                        } else {
                            // SAFETY: as above.
                            ok = unsafe { alloc_map(map.as_mut_ptr()) };
                        }
                        if between {
                            if let Some(r) = look {
                                room = r;
                                held_since_look = used0 + small * page;
                                between_looks += 1;
                            }
                            if toggle {
                                run += 1;
                                between_pauses += 1;
                            }
                        }
                        held_since_look = held_since_look.max(used0 + small * page);
                        if ok {
                            maps.push(map);
                        } else {
                            refused += 1;
                            let at = format!("seed {seed} step {step}: a refused map");
                            assert_eq!(T_USED.load(Relaxed), used0, "{at} gave back all it was handed");
                            assert_eq!(LOANS.load(Relaxed), loans0, "{at} gave back its loans");
                        }
                        hooked = true;
                    }
                    6..=8 => {
                        if !maps.is_empty() {
                            let mut map = maps.swap_remove(walk.below(maps.len() as u64) as usize);
                            // SAFETY: a map handed out above, once.
                            unsafe { free_map(map.as_mut_ptr()) };
                            hooked = true;
                        }
                    }
                    9 | 10 => {
                        // The title's own reservation, as `xmem_pool_reserve_q`
                        // makes it: refused past the budget.
                        let ask = (1 + walk.below(640)) * page;
                        let (u, b) = (T_USED.load(Relaxed), T_BUDGET.load(Relaxed));
                        if u + ask > b {
                            T_STARVED.store(1, Relaxed);
                        } else {
                            T_USED.store(u + ask, Relaxed);
                            reserved += ask;
                        }
                    }
                    11 => {
                        let back = walk.below(reserved.min(640 * page) / page + 1) * page;
                        T_USED.fetch_sub(back, Relaxed);
                        reserved -= back;
                    }
                    12 | 13 => {
                        room = if walk.below(8) == 0 { None } else { Some(walk.below(700) * MIB) };
                        crate::cardmem::set_room(room);
                        held_since_look = T_USED.load(Relaxed);
                    }
                    _ => {
                        T_PAUSE.fetch_xor(STREAMING_PAUSE, Relaxed);
                        if walk.below(4) == 0 {
                            // The other kind of pause, which lends nothing.
                            T_PAUSE.fetch_xor(1, Relaxed);
                        }
                        run += 1;
                    }
                }
                held_since_look = held_since_look.max(T_USED.load(Relaxed));
                if !hooked {
                    continue;
                }
                let (used, budget, ceiling, loans) =
                    (T_USED.load(Relaxed), T_BUDGET.load(Relaxed), CEILING.load(Relaxed), LOANS.load(Relaxed));
                let paused = T_PAUSE.load(Relaxed) & STREAMING_PAUSE != 0;
                let at = format!("seed {seed} step {step}: used {used:#x} budget {budget:#x} ceiling {ceiling:#x}");
                let counted = state().as_ref().map_or(0, |s| s.counted);
                assert_eq!(used, reserved + counted, "{at}: the title's count is what is held");
                assert!(budget <= own.max(up(used)), "{at}: past the title's own budget");
                if budget < budget0 {
                    assert!(budget >= up(used.min(used0)), "{at}: lowered under the use");
                }
                if loans > loans0 {
                    lent += 1;
                }
                if !between && !(paused0 && paused) {
                    assert_eq!(loans, loans0, "{at}: lent out of the pause");
                }
                if !between && room0.is_none() {
                    assert_eq!(loans, loans0, "{at}: lent with no figures");
                }
                if paused {
                    let Some(r) = room else { continue };
                    assert!(budget <= (ceiling & !0xFFFF).max(up(used)), "{at}: the budget over the ceiling");
                    let most = (own.min(held_since_look + r) & !0xFFFF).max(held_since_look);
                    assert!(ceiling != 0 && ceiling <= most, "{at}: the ceiling past the use and the room ({most:#x})");
                    if last.0 == run {
                        assert!(ceiling <= last.1, "{at}: the ceiling rose within a pause");
                    }
                    last = (run, ceiling);
                    held += u64::from(budget < lowered);
                } else {
                    assert_eq!(ceiling, 0, "{at}: a ceiling out of the pause");
                    assert!(budget == lowered || (budget > lowered && budget <= up(used)), "{at}: out of the pause");
                    stepping += u64::from(budget > lowered);
                }
            }
            for mut map in maps {
                // SAFETY: the maps handed out above, each once.
                unsafe { free_map(map.as_mut_ptr()) };
            }
            assert_eq!(T_USED.load(Relaxed), reserved, "seed {seed}: all the maps gave back what they held");
            assert!(state().as_ref().is_some_and(|s| s.counted == 0 && s.blocks.is_empty() && s.small.is_empty()));
            *state() = None;
            // SAFETY: the test's reservation; nothing in it is handed out now.
            unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
        }
        // The walks went through what they are for.
        for (n, what) in [
            (lent, "loans"),
            (refused, "refused maps"),
            (held, "budgets held under the lowered one"),
            (stepping, "budgets stepping back"),
            (between_looks, "looks between a settle and a loan"),
            (between_pauses, "pauses changed between a settle and a loan"),
        ] {
            assert!(n > 0, "no {what} in the walks");
        }
    }

    /// Runs `f`, then takes back what no loan in it ran ([`at_next_lend`]);
    /// whether there was any.
    fn unarm_lend_after(f: impl FnOnce()) -> bool {
        f();
        unarm_lend()
    }

    #[test]
    fn content_given_up_while_nothing_is_refused_says_a_line_at_most_once_a_minute() {
        const MIB: u64 = 1 << 20;
        let t0 = Instant::now();
        let mut g = GivenUp::new();
        // Nothing given up since the start: no line, however many reports.
        assert_eq!(g.note(t0, 0), None);
        assert_eq!(g.note(t0 + Duration::from_secs(3), 0), None);
        // The first bytes given up say a line at once, the whole window, and
        // are marked as the session's first so the caller can say it at INFO.
        assert_eq!(
            g.note(t0 + Duration::from_secs(10), 8 * MIB),
            Some((8 * MIB, None, true))
        );
        // Then the throttle holds, but the bytes are kept, not dropped.
        assert_eq!(g.note(t0 + Duration::from_secs(30), 12 * MIB), None);
        // A report one millisecond early is still too early.
        assert_eq!(
            g.note(
                t0 + GIVEN_UP_EVERY + Duration::from_secs(10) - Duration::from_millis(1),
                20 * MIB
            ),
            None
        );
        // At the minute the window's bytes go out together. (The gap is
        // from when the last line was said, at t0 + 10 s.) This one is not
        // the session's first, so it is for DEBUG.
        assert_eq!(
            g.note(t0 + GIVEN_UP_EVERY + Duration::from_secs(10), 20 * MIB),
            Some((12 * MIB, Some(GIVEN_UP_EVERY), false))
        );
        // A report where the total did not move says nothing, even once the
        // throttle has expired.
        assert_eq!(g.note(t0 + Duration::from_secs(150), 20 * MIB), None);
        // The next window counts from where the last line left the total,
        // and says how long it has been since that line.
        assert_eq!(
            g.note(t0 + Duration::from_secs(200), 28 * MIB),
            Some((8 * MIB, Some(Duration::from_secs(130)), false))
        );
    }

    #[test]
    fn a_line_about_given_up_content_says_the_window_and_its_limit() {
        let first = given_up_line(3 << 20, None);
        assert!(first.contains("3.0 MB"), "{first}");
        // The counter is process-wide and starts at zero, so the first line
        // must not claim to cover only the layer's own lifetime.
        assert!(first.contains("since the process started"), "{first}");
        assert!(!first.contains("since the layer started"), "{first}");
        // It must not claim anything about refusals: that is #631's line.
        assert!(!first.contains("nothing refused"), "{first}");
        assert!(first.contains("committed"), "{first}");
        let later = given_up_line((3 << 20) + (1 << 19), Some(GIVEN_UP_EVERY));
        assert!(later.contains("3.5 MB"), "{later}");
        assert!(later.contains("in the last 60 s"), "{later}");
    }

    #[test]
    fn a_report_whose_total_has_not_moved_still_says_the_bytes_it_holds() {
        // The bug this guards, in both the shapes it had: a report that
        // only asked whether the total moved would skip the lock, and bytes
        // held back by the throttle would wait for the next page given up -
        // which on a pool that has gone quiet may never come. Reading the
        // "held" flag beside the total as two relaxed atomics let a report
        // read a stale "not held" against a fresh total and skip the lock
        // with bytes held, so the lock is now taken on every report.
        const MIB: u64 = 1 << 20;
        let t0 = Instant::now();
        let mut g = GivenUp::new();
        // Nothing given up yet: the lock changes nothing.
        assert_eq!(g.note(t0, 0), None);
        // The first bytes go out at once, so the window opens.
        assert_eq!(g.note(t0, 10 * MIB), Some((10 * MIB, None, true)));
        // More bytes inside the throttle are held, not said.
        assert_eq!(g.note(t0 + Duration::from_secs(5), 20 * MIB), None);
        // The total then does not move at all. A report whose fast path
        // asked "did it move, and is anything held?" could answer "no" with
        // a stale flag and never take the lock again; taking it, the held
        // bytes go out as soon as the throttle allows, with no further page
        // given up needed.
        assert_eq!(
            g.note(t0 + GIVEN_UP_EVERY, 20 * MIB),
            Some((10 * MIB, Some(GIVEN_UP_EVERY), false))
        );
        // And with them said, further reports with nothing new are quiet.
        assert_eq!(g.note(t0 + Duration::from_secs(200), 20 * MIB), None);
    }

    #[test]
    fn an_older_report_arriving_late_does_not_count_its_bytes_twice() {
        // The total is sampled before the lock, so with more than one caller
        // an older sample can reach `note` after a newer one. `seen` must then
        // stay at the larger figure, or the next report sees a fall, adds the
        // difference again, and the line overstates what was given up.
        const MIB: u64 = 1 << 20;
        let t0 = Instant::now();
        let mut g = GivenUp::new();
        assert_eq!(g.note(t0, 10 * MIB), Some((10 * MIB, None, true)));
        // A stale sample of 8 MiB arrives after the 10 MiB one. Nothing new was
        // given up, so it must neither say a line nor move `seen` back.
        assert_eq!(g.note(t0 + Duration::from_secs(1), 8 * MIB), None);
        assert_eq!(g.seen, 10 * MIB);
        // The next genuine rise counts only the bytes beyond 10 MiB.
        assert_eq!(
            g.note(t0 + GIVEN_UP_EVERY, 12 * MIB),
            Some((2 * MIB, Some(GIVEN_UP_EVERY), false))
        );
    }
}
