//! The pool of what is streamed ("Memory" in docs/PC_SYSTEM.md).
//!
//! The engine asks for the memory of a resource as a list: chunks for the processor, then chunks for the card, all of them or none. The console's
//! program puts every chunk together from pages of 64 KiB, at one address for each processor. Here the pool is one range of addresses, the same
//! for both, with memory where something lies in it.
//!
//! A chunk of up to 61,441 bytes takes slots of 4 KiB in a page it shares with others of its kind. A larger one takes whole pages, from an address
//! that is a multiple of the next power of two: that makes it easy to find room and to join what comes back, and wastes nothing but addresses.
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use super::aim::{self, Aim, KINDS, TEXTURES};
use super::memory::{self, PAGE};

const SLOT: usize = 4 << 10;
const SLOTS: u32 = (PAGE / SLOT) as u32;
/// From this size on a chunk has pages of its own.
const LARGE: u64 = 61_442;
/// The sizes of blocks: 1, 2, 4 … 2^20 pages.
const ORDERS: usize = 21;
/// How much of what came back keeps its memory for those who come next: Windows takes its time to give some and to take it.
const KEPT: usize = 256 << 20;
/// So many entries of what came back and is in use again may always wait for their turn ([`Kept::order`]).
const OVER: usize = 1024;
/// How often in a row a list may be refused before the thread that asks waits for something to come back, and how long it does. (It asks again at
/// once, and those who would give something back have to get their turn.)
const PATIENCE: u32 = 16;
const MOMENT: Duration = Duration::from_millis(1);

// ---- The engine's list ---------------------------------------------------------------------------------------------------------------------

/// How many chunks there are for the processor and for the card (a byte each), how many slots of the processor's last one stay when the list is
/// given back (two bytes), from byte 8 on the address of the first, and from byte 16 on for each chunk three words: what it came from, where it is
/// and how many bytes it has.
#[derive(Clone, Copy)]
struct List(*mut u8);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Side {
    Processor,
    Card,
}

impl List {
    /// # Safety
    /// `at` is a whole list of the engine's, and nobody else has it while this lives.
    unsafe fn new(at: *mut u8) -> List {
        List(at)
    }

    fn read<T: Copy>(self, at: usize) -> T {
        // SAFETY: inside the list ([`Self::new`]).
        unsafe { self.0.add(at).cast::<T>().read_unaligned() }
    }

    fn write(self, at: usize, value: u64) {
        // SAFETY: inside the list ([`Self::new`]).
        unsafe { self.0.add(at).cast::<u64>().write_unaligned(value) }
    }

    fn of_processor(self) -> usize {
        usize::from(self.read::<u8>(0))
    }

    fn count(self) -> usize {
        self.of_processor() + usize::from(self.read::<u8>(1))
    }

    fn side(self, chunk: usize) -> Side {
        if chunk < self.of_processor() { Side::Processor } else { Side::Card }
    }

    /// How many slots of a chunk stay when the list goes back.
    fn stays(self, chunk: usize) -> u32 {
        if chunk + 1 == self.of_processor() { u32::from(self.read::<u16>(2)) } else { 0 }
    }

    fn address(self, chunk: usize) -> usize {
        self.read::<u64>(24 + 24 * chunk) as usize
    }

    fn bytes(self, chunk: usize) -> u64 {
        self.read(32 + 24 * chunk)
    }

    fn put(self, chunk: usize, address: usize) {
        self.write(24 + 24 * chunk, address as u64);
    }

    /// (With no chunk at all the engine takes what stands where the first would have its address.)
    fn put_first(self) {
        self.write(8, self.read(24));
    }
}

/// How many slots a chunk takes. (One of no bytes takes one, so that its address is its own.)
fn slots_of(bytes: u64) -> u32 {
    bytes.div_ceil(SLOT as u64).clamp(1, u64::from(u32::MAX)) as u32
}

/// How many pages one takes that has them for itself.
fn pages_of(bytes: u64) -> u32 {
    slots_of(bytes).div_ceil(SLOTS)
}

// ---- Room ----------------------------------------------------------------------------------------------------------------------------------

/// The pages nobody has, in blocks of powers of two that begin at multiples of their size.
struct Free([BTreeSet<u32>; ORDERS]);

impl Free {
    fn new(pages: u32) -> Free {
        let mut free = Free(std::array::from_fn(|_| BTreeSet::new()));
        let mut at = 0;
        while at < pages {
            let fits = |order: &usize| at.is_multiple_of(1 << order) && pages - at >= 1 << order;
            let order = (0..ORDERS).rev().find(fits).unwrap_or(0);
            free.0[order].insert(at);
            at += 1 << order;
        }
        free
    }

    fn order_for(pages: u32) -> usize {
        pages.checked_next_power_of_two().map_or(ORDERS, |n| n.trailing_zeros() as usize)
    }

    /// The lowest block of 2^`order` pages: what is in use stays together that way.
    fn take(&mut self, order: usize) -> Option<u32> {
        let (at, mut have) = (order..ORDERS).filter_map(|k| Some((*self.0[k].first()?, k))).min()?;
        self.0[have].remove(&at);
        while have > order {
            have -= 1;
            self.0[have].insert(at + (1 << have));
        }
        Some(at)
    }

    fn give(&mut self, mut at: u32, mut order: usize) {
        while order + 1 < ORDERS && self.0[order].remove(&(at ^ 1 << order)) {
            at &= !(1 << order);
            order += 1;
        }
        self.0[order].insert(at);
    }
}

/// The pages that came back and still have their memory.
struct Kept {
    is: Box<[u64]>,
    pages: u32,
    /// As they came: from which page, how many, and the how manieth it was. (What is no longer kept stays in here until its turn comes, or until most of
    /// them are such.)
    order: VecDeque<(u32, u32, u32)>,
    /// Which time each page came back last. An entry of an earlier time says nothing about it any more: it has not waited since then.
    came: Box<[u32]>,
    times: u32,
    most: u32,
}

impl Kept {
    fn new(pages: u32, most: u32) -> Kept {
        Kept { is: vec![0; (pages as usize).div_ceil(64)].into(), pages: 0, order: VecDeque::new(), came: vec![0; pages as usize].into(), times: 0, most }
    }

    /// A mask for each word touched by the half-open page range.
    fn masks(page: u32, pages: u32) -> impl Iterator<Item = (usize, u64)> {
        let end = page + pages;
        (page / 64..end.div_ceil(64)).map(move |word| {
            let base = word * 64;
            let low = u64::MAX << page.saturating_sub(base);
            let high = u64::MAX >> 64u32.saturating_sub(end - base);
            (word as usize, low & high)
        })
    }

    /// `pages` from `page` on are in use again. Whether all of them have memory.
    #[inline]
    fn take(&mut self, page: u32, pages: u32) -> bool {
        if pages == 1 {
            let word = &mut self.is[(page / 64) as usize];
            let mask = 1 << (page % 64);
            let had = *word & mask != 0;
            *word &= !mask;
            self.pages -= u32::from(had);
            return had;
        }
        let mut had = 0;
        for (word, mask) in Self::masks(page, pages) {
            had += (self.is[word] & mask).count_ones();
            self.is[word] &= !mask;
        }
        self.pages -= had;
        had == pages
    }

    /// They came back. `gone` gets those that have waited the longest, once there are too many: what is no longer kept has no memory.
    fn give(&mut self, page: u32, pages: u32, mut gone: impl FnMut(u32, u32)) {
        if pages == 1 {
            self.is[(page / 64) as usize] |= 1 << (page % 64);
        } else {
            for (word, mask) in Self::masks(page, pages) {
                self.is[word] |= mask;
            }
        }
        self.pages += pages;
        self.times = self.times.wrapping_add(1);
        self.came[page as usize..][..pages as usize].fill(self.times);
        self.order.push_back((page, pages, self.times));
        self.forget();
        while self.pages > self.most {
            let Some((from, n, time)) = self.order.pop_front() else { return };
            if n == 1 {
                if self.came[from as usize] == time && self.take(from, n) {
                    gone(from, 1);
                }
                continue;
            }
            self.release(from, n, time, &mut gone);
        }
    }

    /// Those of a word's pages in `mask` that are kept since `time`, and not since a later one.
    fn since(&self, word: usize, mask: u64, time: u32) -> u64 {
        let mut live = self.is[word] & mask;
        let mut left = live;
        while left != 0 {
            let bit = left.trailing_zeros();
            left &= left - 1;
            if self.came[word * 64 + bit as usize] != time {
                live &= !(1 << bit);
            }
        }
        live
    }

    /// Entries that say nothing any more go once they are half of all. (Each other one has a page of its own, so there are no more of those than pages.)
    fn forget(&mut self) {
        if self.order.len() <= 2 * (self.pages as usize).max(OVER) {
            return;
        }
        let mut order = std::mem::take(&mut self.order);
        order.retain(|&(from, n, time)| Self::masks(from, n).any(|(word, mask)| self.since(word, mask, time) != 0));
        self.order = order;
    }

    /// A queued range may be partly or entirely in use again, or back since a later `time`. Release each
    /// remaining run once, even if it crosses several words.
    fn release(&mut self, from: u32, n: u32, time: u32, gone: &mut impl FnMut(u32, u32)) {
        let (mut start, mut end) = (0, 0);
        for (word, mask) in Self::masks(from, n) {
            let mut live = self.since(word, mask, time);
            if live == 0 {
                continue;
            }
            self.is[word] &= !live;
            self.pages -= live.count_ones();
            // Each run begins at the lowest set bit left in this word.
            while live != 0 {
                let bit = live.trailing_zeros();
                let count = (live >> bit).trailing_ones();
                let at = word as u32 * 64 + bit;
                if at != end {
                    if start < end {
                        gone(start, end - start);
                    }
                    start = at;
                }
                end = at + count;
                if bit + count == 64 {
                    break;
                }
                live &= u64::MAX << (bit + count);
            }
        }
        if start < end {
            gone(start, end - start);
        }
    }
}

/// The longest run of free slots in a page.
fn longest_run(used: u16) -> u32 {
    let (mut free, mut run) = (!used, 0);
    while free != 0 {
        free &= free << 1;
        run += 1;
    }
    run
}

fn mask(slot: u32, n: u32) -> u16 {
    (((1u32 << n) - 1) << slot) as u16
}

/// The first run of `n` free slots.
fn first_run(used: u16, n: u32) -> Option<u32> {
    (0..=SLOTS - n).find(|&slot| used & mask(slot, n) == 0)
}

// ---- The pool ------------------------------------------------------------------------------------------------------------------------------

/// What the engine keeps about the pool, and reads in many places: the bytes in use and the most there have been, how many there may be, and
/// whether something was refused because of that.
struct Figures {
    used: &'static AtomicU64,
    most: &'static AtomicU64,
    budget: &'static AtomicU64,
    starved: &'static AtomicU8,
}

/// Pages one chunk has for itself: a block, and how many slots of it, from the first on.
#[derive(Clone, Copy, Debug)]
struct Block {
    order: usize,
    slots: u32,
    side: Side,
}

impl Block {
    /// The pages with memory.
    fn pages(&self) -> u32 {
        self.slots.div_ceil(SLOTS)
    }
    /// The slots of the chunk in one of its pages.
    fn slots_in(&self, page: u32) -> u16 {
        mask(0, self.slots.saturating_sub(page.saturating_mul(SLOTS)).min(SLOTS))
    }
}

/// A page in slots.
#[derive(Clone, Copy, Debug)]
struct Shared {
    side: Side,
    used: u16,
}

struct Pool {
    at: usize,
    pages: u32,
    free: Free,
    kept: Kept,
    blocks: BTreeMap<u32, Block>,
    shared: BTreeMap<u32, Shared>,
    /// For each side and length of the longest free run: the shared pages that have it.
    room: [[BTreeSet<u32>; SLOTS as usize + 1]; 2],
    /// Blocks that came back while something is still being read into them.
    landing: Vec<(u32, usize, u32)>,
    figures: Figures,
    /// Whether something is being read into these bytes.
    awaited: fn(usize, usize) -> bool,
    refused_in_a_row: u32,
    counts: Counts,
}

#[derive(Default)]
struct Counts {
    out: u64,
    back: u64,
    over_budget: u64,
    no_room: u64,
    landed_late: u64,
}

impl Pool {
    fn new(at: usize, bytes: usize, figures: Figures, awaited: fn(usize, usize) -> bool) -> Pool {
        let pages = (bytes / PAGE) as u32;
        Pool {
            at,
            pages,
            free: Free::new(pages),
            kept: Kept::new(pages, (KEPT / PAGE) as u32),
            blocks: BTreeMap::new(),
            shared: BTreeMap::new(),
            room: std::array::from_fn(|_| std::array::from_fn(|_| BTreeSet::new())),
            landing: Vec::new(),
            figures,
            awaited,
            refused_in_a_row: 0,
            counts: Counts::default(),
        }
    }

    fn address(&self, page: u32) -> usize {
        self.at + page as usize * PAGE
    }

    fn page(&self, address: usize) -> Option<u32> {
        let page = address.checked_sub(self.at)? / PAGE;
        (page < self.pages as usize).then_some(page as u32)
    }

    /// Whether `bytes` more may be in use.
    fn allowed(&mut self, bytes: u64) -> bool {
        let yes = self.figures.used.load(Relaxed).saturating_add(bytes) <= self.figures.budget.load(Relaxed);
        if !yes {
            self.figures.starved.store(1, Relaxed);
            self.counts.over_budget += 1;
        }
        yes
    }

    fn charge(&self, pages: u32) {
        let used = self.figures.used.fetch_add(u64::from(pages) * PAGE as u64, Relaxed);
        self.figures.most.fetch_max(used + u64::from(pages) * PAGE as u64, Relaxed);
    }

    fn discharge(&self, pages: u32) {
        self.figures.used.fetch_sub(u64::from(pages) * PAGE as u64, Relaxed);
    }

    /// 2^`order` pages, `pages` of them with memory.
    fn take(&mut self, order: usize, pages: u32) -> Option<u32> {
        self.land();
        let page = if order < ORDERS { self.free.take(order) } else { None };
        let Some(page) = page else {
            self.counts.no_room += 1;
            return None;
        };
        if !self.kept.take(page, pages) && !memory::commit(self.address(page), pages as usize * PAGE) {
            self.free.give(page, order);
            self.counts.no_room += 1;
            return None;
        }
        self.charge(pages);
        Some(page)
    }

    /// Pages that nobody has any more.
    fn give(&mut self, page: u32, order: usize, pages: u32) {
        self.discharge(pages);
        if (self.awaited)(self.address(page), pages as usize * PAGE) {
            self.counts.landed_late += 1;
            self.landing.push((page, order, pages));
        } else {
            self.rest(page, order, pages);
        }
    }

    fn rest(&mut self, page: u32, order: usize, pages: u32) {
        let at = self.at;
        self.kept.give(page, pages, |page, pages| memory::empty(at + page as usize * PAGE, pages as usize * PAGE));
        self.free.give(page, order);
    }

    /// Those into which nothing is read any more.
    fn land(&mut self) {
        let mut i = 0;
        while i < self.landing.len() {
            let (page, order, pages) = self.landing[i];
            if (self.awaited)(self.address(page), pages as usize * PAGE) {
                i += 1;
            } else {
                self.landing.swap_remove(i);
                self.rest(page, order, pages);
            }
        }
    }

    fn block(&mut self, bytes: u64, side: Side) -> Option<usize> {
        let pages = pages_of(bytes);
        let order = Free::order_for(pages);
        let page = self.take(order, pages)?;
        self.blocks.insert(page, Block { order, slots: slots_of(bytes), side });
        Some(self.address(page))
    }

    /// Writes down which slots of a shared page are in use; none: the page goes back.
    fn share(&mut self, page: u32, side: Side, used: u16) {
        let room = &mut self.room[side as usize];
        if let Some(before) = self.shared.get(&page) {
            room[longest_run(before.used) as usize].remove(&page);
        }
        if used == 0 {
            self.shared.remove(&page);
            self.give(page, 0, 1);
        } else {
            room[longest_run(used) as usize].insert(page);
            self.shared.insert(page, Shared { side, used });
        }
    }

    /// (`promised` bytes of the budget are for chunks still to come.)
    fn slots(&mut self, n: u32, side: Side, promised: u64) -> Option<usize> {
        // The lowest page with room for them.
        let page = (n..=SLOTS).filter_map(|run| self.room[side as usize][run as usize].first().copied()).min();
        let (page, used) = match page {
            Some(page) => (page, self.shared[&page].used),
            None if !self.allowed(PAGE as u64 + promised) => return None,
            None => (self.take(0, 1)?, 0),
        };
        let slot = first_run(used, n)?;
        self.share(page, side, used | mask(slot, n));
        Some(self.address(page) + slot as usize * SLOT)
    }

    /// The chunks of a list, or none of them.
    fn hand_out(&mut self, list: List) -> bool {
        let chunks = 0..list.count();
        let large = chunks.clone().map(|i| list.bytes(i)).filter(|&bytes| bytes >= LARGE);
        let mut promised = large.fold(0u64, |sum, bytes| sum.saturating_add(u64::from(pages_of(bytes)) * PAGE as u64));
        if !self.allowed(promised) {
            return false;
        }
        for i in chunks {
            let (bytes, side) = (list.bytes(i), list.side(i));
            let at = if bytes < LARGE {
                self.slots(slots_of(bytes), side, promised)
            } else {
                promised -= u64::from(pages_of(bytes)) * PAGE as u64;
                self.block(bytes, side)
            };
            let Some(at) = at else {
                (0..i).rev().for_each(|i| self.back(list.address(i), slots_of(list.bytes(i))));
                return false;
            };
            list.put(i, at);
        }
        list.put_first();
        self.counts.out += 1;
        true
    }

    /// Whether all of these slots of a page are in use.
    fn has(&self, page: u32, slots: u16) -> bool {
        let used = match self.shared.get(&page) {
            Some(shared) => shared.used,
            None => self.blocks.range(..=page).next_back().map_or(0, |(first, block)| block.slots_in(page - first)),
        };
        used & slots == slots
    }

    /// `slots` slots from `at` on go back. That is a whole chunk, or a piece of one: the engine splits some that have pages of their own, and is done
    /// with the pieces one by one.
    fn back(&mut self, at: usize, slots: u32) {
        let first = self.page(at).filter(|_| at.is_multiple_of(SLOT));
        let slot = (at % PAGE / SLOT) as u32;
        if let Some(page) = first.filter(|page| slot == 0 && self.blocks.get(page).is_some_and(|block| block.slots == slots))
            && let Some(block) = self.blocks.remove(&page)
        {
            return self.give(page, block.order, block.pages());
        }
        // Page by page.
        let pieces = |page: u32| {
            (0..(slot + slots).div_ceil(SLOTS)).map(move |i| {
                let from = if i == 0 { slot } else { 0 };
                (page + i, mask(from, (slot + slots - i * SLOTS).min(SLOTS) - from))
            })
        };
        let Some(first) = first.filter(|&page| pieces(page).all(|(page, slots)| self.has(page, slots))) else {
            return wrong(format_args!("{slots} slots at {at:#x} come back, and not all of them are somebody's"));
        };
        for (page, slots) in pieces(first) {
            if !self.shared.contains_key(&page) {
                self.split(page);
            }
            if let Some(&Shared { side, used }) = self.shared.get(&page) {
                self.share(page, side, used & !slots);
            }
        }
    }

    /// The pages of the block a page lies in are shared ones from now on.
    fn split(&mut self, page: u32) {
        let Some((&first, &block)) = self.blocks.range(..=page).next_back() else { return };
        self.blocks.remove(&first);
        for i in 0..1 << block.order {
            // (Those at the end have no memory, and count for nothing.)
            if i < block.pages() { self.share(first + i, block.side, block.slots_in(i)) } else { self.free.give(first + i, 0) }
        }
    }

    /// All chunks of a list; of the processor's last one, what is to stay stays.
    fn give_back(&mut self, list: List) {
        for i in 0..list.count() {
            let (slots, stays) = (slots_of(list.bytes(i)), list.stays(i));
            if stays < slots {
                self.back(list.address(i) + stays as usize * SLOT, slots - stays);
            }
        }
        self.counts.back += 1;
    }
}

/// The engine and the pool do not agree. What it is about stays in use.
fn wrong(what: std::fmt::Arguments) {
    const SAID: u64 = 32;
    static COUNT: AtomicU64 = AtomicU64::new(0);
    #[cfg(test)]
    tests::WRONG.set(tests::WRONG.get() + 1);
    if COUNT.fetch_add(1, Relaxed) < SAID {
        tracing::error!("streamed memory: {what}");
    }
}

// ---- In the place of the engine's ----------------------------------------------------------------------------------------------------------

/// Where the engine keeps what it knows of the pool.
mod place {
    /// The range, once for each processor, and its size.
    pub const RANGE: [usize; 2] = [0x9E1_DAC0, 0x9E1_DAD0];
    pub const BYTES: usize = 0x9E1_DAC8;
    /// The range that was set aside when the program began, and its size.
    pub const ASIDE: usize = 0x71B_F970;
    pub const ASIDE_BYTES: usize = 0x71B_F980;
    pub const USED: usize = 0x98D_26D8;
    pub const MOST: usize = 0x75D_DB98;
    pub const BUDGET: usize = 0x9C3_E060;
    pub const STARVED: usize = 0x98D_26D0;
    /// The budgets of ten kinds of things, and how much there is of each.
    pub const SHARES: usize = 0x98D_26E0;
    pub const OF_KINDS: usize = 0x9C3_E120;
    /// How large the engine makes textures: 1 is as large as it wants them, half is the least.
    pub const SIZE: usize = 0x712_9328;
}

static POOL: OnceLock<Mutex<Pool>> = OnceLock::new();
static CAME_BACK: Condvar = Condvar::new();
static ASKED: OnceLock<Asked> = OnceLock::new();
/// The budgets while they follow the room on the card, and when they were looked at last.
static AIM: Mutex<Option<(Aim, Instant)>> = Mutex::new(None);

/// What the pool has to know from others.
pub struct Asked {
    /// How much the engine should aim to have streamed in; nothing: as much as it wants to. (See [`super::aim`].)
    pub target: Option<u64>,
    /// That is only where it begins: it may have more while the card has room.
    pub follows: bool,
    /// Whether something is being read into these bytes.
    pub awaited: fn(usize, usize) -> bool,
}

fn pool() -> Option<MutexGuard<'static, Pool>> {
    Some(POOL.get()?.lock().unwrap_or_else(PoisonError::into_inner))
}

/// A word of the engine's for each kind of thing.
fn of_kinds(rva: usize) -> [&'static AtomicU64; KINDS] {
    // SAFETY: ten variables of the engine's in a row, which it reads and writes one by one, for as long as the program runs.
    std::array::from_fn(|i| unsafe { AtomicU64::from_ptr((super::base() + rva + 8 * i) as *mut u64) })
}

/// Sets the pool up, after the engine has set its budgets.
extern "system" fn begin(bytes: usize, _memory: usize) -> bool {
    let word = |rva: usize| (super::base() + rva) as *mut u64;
    // SAFETY: variables of the engine's, which this function sets; nobody reads them before it is done.
    let (there, aside) = unsafe { (word(place::RANGE[0]).read(), [word(place::ASIDE).read(), word(place::ASIDE_BYTES).read()]) };
    if there != 0 {
        return false;
    }
    let (at, bytes) = match aside {
        [at, aside] if at != 0 && aside != 0 => (at as usize, aside as usize),
        _ => match memory::range(bytes, 0, false) {
            Some(at) => (at, bytes),
            None => return false,
        },
    };
    // SAFETY: as above; the engine reads and writes its figures word by word.
    unsafe {
        place::RANGE.iter().for_each(|&rva| word(rva).write(at as u64));
        word(place::BYTES).write(bytes as u64);
        let figure = |rva: usize| AtomicU64::from_ptr(word(rva));
        let starved = AtomicU8::from_ptr(word(place::STARVED).cast());
        let figures = Figures { used: figure(place::USED), most: figure(place::MOST), budget: figure(place::BUDGET), starved };
        let asked = ASKED.get();
        let budget = figures.budget.load(Relaxed);
        // The engine shows less detail of what matters least of a kind that is over its budget. The pool itself stays as large as it is: what has to
        // be there, such as a map or a phone, comes out of it too, and has nobody to make room for it.
        if let Some((asked, target)) = asked.and_then(|asked| Some((asked, asked.target?))).filter(|&(_, target)| target < budget) {
            let shares = of_kinds(place::SHARES);
            let aim = Aim::new(shares.map(|share| share.load(Relaxed)), target, budget);
            shares.iter().zip(aim.now).for_each(|(share, now)| share.store(now, Relaxed));
            tracing::info!(
                "streamed memory: the engine aims for {} MiB, in a pool of {} MiB{}",
                target >> 20,
                budget >> 20,
                if asked.follows { ", and for more while the card has room" } else { "" }
            );
            if asked.follows {
                *AIM.lock().unwrap_or_else(PoisonError::into_inner) = Some((aim, Instant::now()));
            }
        }
        let awaited = asked.map_or((|_, _| false) as fn(usize, usize) -> bool, |asked| asked.awaited);
        POOL.set(Mutex::new(Pool::new(at, bytes, figures, awaited))).is_ok()
    }
}

/// The world has to have been drawn for so long before the engine aims for more. While the game loads the card looks empty, and what is brought on
/// the strength of that is there when the world comes on top.
const STANDS: Duration = Duration::from_secs(12);

fn world_stands(drawn: bool, now: Instant) -> bool {
    static SINCE: OnceLock<Instant> = OnceLock::new();
    if drawn {
        SINCE.get_or_init(|| now);
    }
    SINCE.get().is_some_and(|&since| now.saturating_duration_since(since) >= STANDS)
}

/// Once a second the budgets follow the room on the card.
pub(super) fn follow() {
    crate::engine::texture_relief::frame(|| {
        let least = AIM.lock().unwrap_or_else(PoisonError::into_inner).as_ref().is_none_or(|(aim, _)| aim.end() == Some(false));
        (crate::render::card_memory_left().map(|([left, _], _)| left), least)
    });
    let mut aim = AIM.lock().unwrap_or_else(PoisonError::into_inner);
    let Some((aim, last)) = aim.as_mut().filter(|(_, last)| last.elapsed() >= Duration::from_secs(1)) else { return };
    *last = Instant::now();
    let stands = world_stands(crate::render::frames::world_drawn(), Instant::now());
    let (left, more) = crate::render::card_memory_left().map_or((None, false), |([left, beside_kept], spare)| (Some(left), stands && spare && beside_kept >= aim::ROOM));
    let before = aim.end();
    if aim.step(of_kinds(place::OF_KINDS).map(|used| used.load(Relaxed)), left, more) {
        of_kinds(place::SHARES).iter().zip(aim.now).for_each(|(share, now)| share.store(now, Relaxed));
        if let Some(most) = aim.end().filter(|_| before != aim.end()) {
            let what = if most { "the card has room: the engine aims for as much as on the console" } else { "the card is full: the engine aims for less again" };
            tracing::debug!("streamed memory: {what}");
        }
    }
}

/// How it stands with textures, and which other kinds are over their budget.
fn kinds_line(used: [u64; KINDS], shares: [u64; KINDS], size: f32) -> String {
    let over = (0..KINDS).filter(|&i| i != TEXTURES && used[i] > shares[i]);
    let over: Vec<_> = over.map(|i| format!("kind {i} has {} of {} MiB", used[i] >> 20, shares[i] >> 20)).collect();
    let over = if over.is_empty() { String::new() } else { format!(", over their budget: {}", over.join(", ")) };
    format!("textures have {} of {} MiB and {:.0} % of their size{over}", used[TEXTURES] >> 20, shares[TEXTURES] >> 20, size * 100.0)
}

/// What the pool is full of, while lists are refused: the engine waits with whatever comes close until something else has gone.
fn full_line(refused: u64, used: [u64; KINDS]) -> String {
    if refused == 0 {
        return String::new();
    }
    let kinds: Vec<_> = used.iter().map(|bytes| (bytes >> 20).to_string()).collect();
    format!("; the pool is full: the ten kinds have {} MiB of it ({})", used.iter().sum::<u64>() >> 20, kinds.join(", "))
}

/// The engine wants the memory of a list. (What it passes first are the console's orders for its page tables.)
extern "system" fn hand_out(_orders: usize, list: *mut u8) -> bool {
    let Some(mut pool) = pool() else { return false };
    // SAFETY: the engine's list, which is this call's.
    if pool.hand_out(unsafe { List::new(list) }) {
        pool.refused_in_a_row = 0;
        return true;
    }
    pool.refused_in_a_row += 1;
    if pool.refused_in_a_row > PATIENCE {
        drop(CAME_BACK.wait_timeout(pool, MOMENT));
    }
    false
}

/// It is done with a list.
extern "system" fn give_back(_orders: usize, list: *mut u8) {
    // SAFETY: the engine's list, which is this call's.
    let list = unsafe { List::new(list) };
    // (The renderer hears first: as soon as the pool has the memory, somebody else can get it.)
    for i in 0..list.count() {
        let (stays, bytes) = (list.stays(i) as usize * SLOT, (list.bytes(i) as usize).max(1).next_multiple_of(SLOT));
        if stays < bytes {
            crate::render::memory_goes(list.address(i) + stays, bytes - stays);
        }
    }
    if let Some(mut pool) = pool() {
        pool.give_back(list);
    }
    CAME_BACK.notify_all();
}

/// Which of the console's pages lie behind an address: none do.
extern "system" fn no_pages(_address: usize, _bytes: usize) -> u32 {
    0
}

/// The engine writes the lines of the processor's cache that hold a list back to memory, if both processors have the same address for it. The
/// card gets what is streamed as a copy.
extern "system" fn nothing_to_write_back(_list: usize) {}

/// How it stands, for the log.
pub(super) fn line() -> String {
    let Some(mut pool) = pool() else { return "streamed memory: none yet".into() };
    let counts = std::mem::take(&mut pool.counts);
    let figures = |rva| of_kinds(rva).map(|figure| figure.load(Relaxed));
    // SAFETY: a number of the engine's, which one of its threads writes.
    let size = f32::from_bits(unsafe { AtomicU32::from_ptr((super::base() + place::SIZE) as *mut u32) }.load(Relaxed));
    let used = figures(place::OF_KINDS);
    let kinds = kinds_line(used, figures(place::SHARES), size)
        + &full_line(counts.over_budget, used)
        + &crate::engine::texture_relief::line().map_or_else(String::new, |line| format!(", {line}"));
    let mb = |bytes: &AtomicU64| bytes.load(Relaxed) >> 20;
    format!(
        "streamed memory: {} of {} MiB in use, {} at the most, {} MiB more kept; since the last line {} lists out, {} back, {} refused for the budget and {} for want \
         of room, {} blocks came back before their data had arrived; {kinds}",
        mb(pool.figures.used),
        mb(pool.figures.budget),
        mb(pool.figures.most),
        pool.kept.pages as usize * PAGE >> 20,
        counts.out,
        counts.back,
        counts.over_budget,
        counts.no_room,
        counts.landed_late,
    )
}

/// # Safety
/// `base` is where the game's program is mapped, of the build this is for, and nothing of it runs yet.
pub(super) unsafe fn install(base: usize, asked: Asked) -> Result<(), String> {
    let _ = ASKED.set(asked);
    let replace = |what: &str, rva: usize, entry: &[u8], ours: usize| {
        // SAFETY: a function of the build's, compared with how it begins, and ours takes what it takes.
        unsafe { super::take(&format!("the pool of what is streamed, {what}"), base, rva, entry, ours) }
    };
    replace("its beginning", 0x1E6_C110, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54], begin as *const () as usize)?;
    replace("a list out", 0x14_C640, &[0x41, 0x56, 0x56, 0x57, 0x53], hand_out as *const () as usize)?;
    replace("a list back", 0x4F8_ED40, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], give_back as *const () as usize)?;
    replace("the console's pages", 0x4FF_D920, &[0x41, 0x56, 0x56, 0x57, 0x53], no_pages as *const () as usize)?;
    replace("the cache's lines", 0x50F_75C0, &[0x48, 0x8B, 0x05, 0xF9, 0x64, 0xD2, 0x04], nothing_to_write_back as *const () as usize)
}

#[cfg(test)]
#[path = "streamed_tests.rs"]
mod tests;
