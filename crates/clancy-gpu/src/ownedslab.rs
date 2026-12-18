//! Host copies of memory the GPU owns outside the title's alias pool
//! (`crate::shadow`'s owned copies), placed in heaps shared by many.
//!
//! Each such copy was a committed buffer of its own. Making one is a call
//! into the kernel, 1 to 3 ms on an RTX 5060, on the title's render thread
//! that binds the view asking for it. A frame reset made about 210 of them
//! in one frame (190 to 370 ms of the reset's stall), and the world's entry
//! 2,320 (640 ms). Placing a buffer in a heap made already takes
//! microseconds.
//!
//! A copy is placed at the next free offset of the heap made last, and a
//! range is never placed twice: a heap is zeroed when it is made, so a copy
//! starts with zeroed bytes, as a committed buffer did. When a copy does not
//! fit, a new heap is made and the last one is let go here: each placed copy
//! holds its heap (`crate::poolheap::hold`), so a heap goes with the last
//! copy in it, after the card is done with that copy. A copy larger than
//! [`LARGEST`] is committed as before, and so is one whose heap or placement
//! the host refuses.
//!
//! **What heaps keep.** A copy that lives on keeps its whole heap, with the
//! ranges of copies gone before it. So the bytes of the copies alive
//! (`Counts::live`) and of the heaps they keep (`Counts::kept`) are
//! counted, and a heap is made only while the heaps kept, with it, stay
//! within twice the copies alive and [`SLACK`] ([`may_grow`]). Past that a
//! copy is committed on its own until copies are let go. So the heaps
//! kept never pass twice the most bytes of copies alive at once, the slack
//! and the heap being filled; a committed buffer each kept the bytes alive.
//!
//! **Ranges placed again** (`CLANCY_SLAB_REUSE=1`, off by default). The
//! heaps of [`reuse_buffer`] place a copy in a range freed by another. The
//! range of a copy is freed at its buffer's last release (a tag the buffer
//! holds, [`Freed`]), once the submissions running then have finished
//! (`crate::host::retire`); it is cleared on the copy queue at the next
//! submission ([`take_clears`]), and placed again only once that
//! submission has finished ([`Cleared`]): a copy placed in it starts with
//! zeroed bytes and nothing the card may still run reads or writes them, as
//! with a range never placed. An empty heap is let go while another is
//! empty. The heaps kept stay within the same bound ([`may_grow`]), the
//! ranges freed and not cleared yet counted as alive.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::{AcqRel, Acquire, Relaxed, Release}};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_PROPERTIES,
    D3D12_HEAP_TYPE_DEFAULT, ID3D12Heap, ID3D12Resource,
};
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface};

/// The bytes of a heap.
const HEAP: u64 = 16 << 20;
/// The largest copy placed: one heap holds 16 of them at least.
const LARGEST: u64 = 1 << 20;
/// A buffer's placement alignment.
const ALIGN: u64 = 1 << 16;
/// What the heaps kept may hold past twice the copies alive.
const SLACK: u64 = 64 << 20;
/// [`SLACK`] on an AMD card under 10 GB ([`slack`]): a heap made is one
/// pinned in the card's memory until the last copy in it goes, and an 8 GB
/// card has little to spare.
const SMALL_AMD_SLACK: u64 = 16 << 20;

/// The slack the heaps kept may hold ([`may_grow`]): [`SMALL_AMD_SLACK`] on
/// an AMD card under 10 GB (`crate::cardmem::small_card`, a `--card-budget`
/// under it counts), [`SLACK`] on any other, and until the card is known.
fn slack() -> u64 {
    static SMALL_AMD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if let Some(&small_amd) = SMALL_AMD.get() {
        return slack_for(small_amd);
    }
    let Some(small) = crate::cardmem::small_card() else { return SLACK };
    slack_for(*SMALL_AMD.get_or_init(|| small && clancy_shader::emit::host_is_amd_now()))
}

fn slack_for(small_amd: bool) -> u64 {
    if small_amd { SMALL_AMD_SLACK } else { SLACK }
}

/// The bytes of copies placed and alive, and of the heaps that hold them
/// (with the one placed in now).
#[derive(Default)]
struct Counts {
    live: AtomicU64,
    kept: AtomicU64,
}

static COUNTS: Counts = Counts {
    live: AtomicU64::new(0),
    kept: AtomicU64::new(0),
};

/// A heap's share of `Counts::kept`, given back when the last copy in it
/// and the heap's turn as the one placed in are over.
struct Book {
    counts: &'static Counts,
}

impl Drop for Book {
    fn drop(&mut self) {
        self.counts.kept.fetch_sub(HEAP, Relaxed);
    }
}

/// A copy's place: kept with the copy, it counts the copy's bytes as alive
/// and its heap as kept until the copy is let go.
pub(crate) struct Placed {
    book: Arc<Book>,
    bytes: u64,
}

impl Drop for Placed {
    fn drop(&mut self) {
        self.book.counts.live.fetch_sub(self.bytes, Relaxed);
    }
}

/// Where in a heap whose next free offset is `next` a buffer of `size`
/// bytes goes (the offset, and the next free one after it); `None` if it
/// does not fit.
fn fit(next: u64, size: u64) -> Option<(u64, u64)> {
    let at = next.checked_next_multiple_of(ALIGN)?;
    let end = at.checked_add(size.checked_next_multiple_of(ALIGN)?)?;
    (end <= HEAP).then_some((at, end))
}

/// Whether one more heap may be made for a copy of `size` bytes, with
/// `live` bytes of copies alive, `kept` bytes of heaps kept and `slack`
/// ([`slack`]).
fn may_grow(live: u64, kept: u64, size: u64, slack: u64) -> bool {
    kept.saturating_add(HEAP)
        <= live
            .saturating_add(size)
            .saturating_mul(2)
            .saturating_add(slack)
}

/// The heap placed in now, and its next free offset.
struct Now<H> {
    heap: H,
    next: u64,
    book: Arc<Book>,
}

/// The heaps copies are placed in, of `H` (a host heap; a stand-in in the
/// tests).
struct Slabs<H> {
    counts: &'static Counts,
    now: Option<Now<H>>,
}

impl<H: Clone> Slabs<H> {
    /// A heap and an offset in it, never placed before, for a buffer of
    /// `size` bytes, made by `make` if the last does not hold it; `None`
    /// for a copy to commit on its own.
    #[cfg(test)]
    fn place(&mut self, size: u64, make: impl FnOnce() -> Option<H>) -> Option<(H, u64, Placed)> {
        let mut gone = None;
        self.place_keeping(size, SLACK, make, &mut gone)
    }

    /// [`Slabs::place`], the heap placed in before put in `gone` when it is
    /// let go for a new one: the caller drops it once the slabs' lock is let
    /// go, as it may be the heap's last reference, and its release waits in
    /// the driver while other placements would wait on the lock.
    fn place_keeping(
        &mut self,
        size: u64,
        slack: u64,
        make: impl FnOnce() -> Option<H>,
        gone: &mut Option<H>,
    ) -> Option<(H, u64, Placed)> {
        if size == 0 || size > LARGEST {
            return None;
        }
        let bytes = size.next_multiple_of(ALIGN);
        let counts = self.counts;
        if let Some(n) = self.now.as_mut()
            && let Some((at, end)) = fit(n.next, bytes)
        {
            n.next = end;
            counts.live.fetch_add(bytes, Relaxed);
            let placed = Placed {
                book: n.book.clone(),
                bytes,
            };
            return Some((n.heap.clone(), at, placed));
        }
        // The last heap is let go here (the copies in it hold it): its book
        // now, the heap itself by the caller, after the lock.
        *gone = self.now.take().map(|n| n.heap);
        if !may_grow(counts.live.load(Relaxed), counts.kept.load(Relaxed), bytes, slack) {
            return None;
        }
        let heap = make()?;
        // Counted only once the placement is certain.
        let (at, end) = fit(0, bytes)?;
        counts.kept.fetch_add(HEAP, Relaxed);
        let book = Arc::new(Book { counts });
        counts.live.fetch_add(bytes, Relaxed);
        let placed = Placed {
            book: book.clone(),
            bytes,
        };
        self.now = Some(Now {
            heap: heap.clone(),
            next: end,
            book,
        });
        Some((heap, at, placed))
    }
}

static SLABS: Mutex<Slabs<ID3D12Heap>> = Mutex::new(Slabs {
    counts: &COUNTS,
    now: None,
});

/// A heap and an offset in it, never placed before, for a buffer of
/// `size` bytes, and the place to keep with the copy; `None` for a copy to
/// commit on its own.
pub(crate) fn place(size: u64) -> Option<(ID3D12Heap, u64, Placed)> {
    let mut gone = None;
    // Asked before the lock: the card's size is asked of the host.
    let slack = slack();
    let placed = SLABS.lock().unwrap_or_else(|e| e.into_inner()).place_keeping(size, slack, make, &mut gone);
    // The heap let go, dropped with the lock let go (its release may wait in the driver).
    drop(gone);
    placed
}

fn make() -> Option<ID3D12Heap> {
    let host = crate::host::host()?;
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: HEAP,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    let made = unsafe { host.device.CreateHeap(&desc, &mut heap) };
    let Some(heap) = made.as_ref().ok().and(heap) else {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(error = ?made.err(), "host copies: no heap to place them in: each is made on its own (said once)")
        });
        return None;
    };
    crate::hostmem::heap(crate::hostmem::Pool::Copies, &heap);
    crate::host::name(&heap, || "host copies of memory the GPU owns".to_owned());
    tracing::debug!(
        live_mb = COUNTS.live.load(Relaxed) >> 20,
        kept_mb = (COUNTS.kept.load(Relaxed) + HEAP) >> 20,
        "host copies: a heap made for copies of memory the GPU owns"
    );
    Some(heap)
}

/// `CLANCY_SLAB_REUSE=1`: copies placed in ranges freed by others
/// ([`reuse_buffer`]), with `CLANCY_COPY_SLAB` on. Off by default.
pub(crate) fn reuse_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = clancy_core::switch::on("CLANCY_SLAB_REUSE");
        tracing::info!(on, "perf: owned host copies placed in ranges freed by others (CLANCY_SLAB_REUSE)");
        on
    })
}

/// The ranges of one heap of [`reuse_buffer`]: those never placed (from
/// `fresh` on, zeroed as the heap was made) and those freed and cleared
/// (`free`, by offset, touching ones joined). The rest is held: placed in a
/// live copy, or freed and waiting for its lists and its clear.
#[derive(Debug)]
struct Ranges {
    size: u64,
    fresh: u64,
    free: BTreeMap<u64, u64>,
    held: u64,
}

impl Ranges {
    fn new(size: u64) -> Ranges {
        Ranges { size, fresh: 0, free: BTreeMap::new(), held: 0 }
    }

    /// Bytes that may be placed (never placed, or cleared).
    fn room(&self) -> u64 {
        self.size - self.held
    }

    /// Where `bytes` (a multiple of [`ALIGN`]) go: the smallest cleared
    /// range that holds them, else the bytes never placed; `None` if neither
    /// does.
    fn find(&self, bytes: u64) -> Option<u64> {
        self.free
            .iter()
            .filter(|&(_, &len)| len >= bytes)
            .min_by_key(|&(&at, &len)| (len, at))
            .map(|(&at, _)| at)
            .or_else(|| (self.size - self.fresh >= bytes).then_some(self.fresh))
    }

    /// Takes `bytes` at `at`, as [`Ranges::find`] gave it.
    fn take(&mut self, at: u64, bytes: u64) {
        if at == self.fresh && !self.free.contains_key(&at) {
            self.fresh += bytes;
        } else {
            let len = self.free.remove(&at).expect("a cleared range");
            if len > bytes {
                self.free.insert(at + bytes, len - bytes);
            }
        }
        self.held += bytes;
    }

    /// `bytes` at `at`, held, cleared now: placed again from here.
    fn give(&mut self, mut at: u64, bytes: u64) {
        self.held -= bytes;
        let mut len = bytes;
        if let Some((&before, &n)) = self.free.range(..at).next_back()
            && before + n == at
        {
            self.free.remove(&before);
            at = before;
            len += n;
        }
        if let Some(n) = self.free.remove(&(at + len)) {
            len += n;
        }
        // A cleared range that reaches the bytes never placed joins them.
        if at + len == self.fresh {
            self.fresh = at;
        } else {
            self.free.insert(at, len);
        }
    }
}

/// A heap of [`reuse_buffer`] (of `H`: the host heap and a buffer over all
/// of it, which the clears write; a stand-in in the tests).
struct Reused<H> {
    id: u64,
    heap: H,
    ranges: Ranges,
    _book: Book,
}

/// The heaps of [`reuse_buffer`].
struct Reuse<H> {
    counts: &'static Counts,
    heaps: Vec<Reused<H>>,
}

impl<H: Clone> Reuse<H> {
    /// A range of `size` bytes and its heap, in the heap with the least
    /// room that holds it, else in a heap made by `make` within the bound
    /// ([`may_grow`]); `None` for a copy to place otherwise. Counted as
    /// alive until [`Reuse::give`].
    fn place(&mut self, size: u64, slack: u64, make: impl FnOnce() -> Option<H>) -> Option<(u64, H, u64, u64)> {
        if size == 0 || size > LARGEST {
            return None;
        }
        let bytes = size.next_multiple_of(ALIGN);
        let found = self
            .heaps
            .iter_mut()
            .filter(|h| h.ranges.room() >= bytes)
            .filter_map(|h| h.ranges.find(bytes).map(|at| (h, at)))
            .min_by_key(|(h, _)| h.ranges.room());
        let counts = self.counts;
        if let Some((h, at)) = found {
            h.ranges.take(at, bytes);
            counts.live.fetch_add(bytes, Relaxed);
            return Some((h.id, h.heap.clone(), at, bytes));
        }
        if !may_grow(counts.live.load(Relaxed), counts.kept.load(Relaxed), bytes, slack) {
            return None;
        }
        let heap = make()?;
        counts.kept.fetch_add(HEAP, Relaxed);
        let mut ranges = Ranges::new(HEAP);
        ranges.take(0, bytes);
        counts.live.fetch_add(bytes, Relaxed);
        let id = crate::host::fresh_id();
        self.heaps.push(Reused { id, heap: heap.clone(), ranges, _book: Book { counts } });
        Some((id, heap, 0, bytes))
    }

    /// `bytes` at `at` of heap `id` placed again from here; a heap left
    /// empty is taken out (for the caller to drop after the lock) while
    /// another is empty.
    fn give(&mut self, id: u64, at: u64, bytes: u64) -> Option<Reused<H>> {
        let i = self.heaps.iter().position(|h| h.id == id)?;
        self.heaps[i].ranges.give(at, bytes);
        self.counts.live.fetch_sub(bytes, Relaxed);
        let empty = |h: &Reused<H>| h.ranges.held == 0;
        if empty(&self.heaps[i]) && self.heaps.iter().filter(|h| empty(h)).count() > 1 {
            return Some(self.heaps.swap_remove(i));
        }
        None
    }

    /// The heap of `id`, while it is kept.
    fn heap(&self, id: u64) -> Option<H> {
        self.heaps.iter().find(|h| h.id == id).map(|h| h.heap.clone())
    }
}

/// A heap of [`reuse_buffer`] and a buffer over all of it, which the
/// clears of its ranges write.
#[derive(Clone)]
struct HostHeap {
    heap: ID3D12Heap,
    whole: ID3D12Resource,
}

static REUSE: Mutex<Reuse<HostHeap>> = Mutex::new(Reuse { counts: &COUNTS, heaps: Vec::new() });

/// A range of a copy of [`reuse_buffer`]'s, held by its buffer (in a
/// [`Tag`]); it keeps the heap for as long as the buffer is.
struct Slot {
    id: u64,
    _heap: ID3D12Heap,
    at: u64,
    bytes: u64,
}

/// A slot whose buffer is gone and whose lists have run: dropped, it
/// waits for its clear ([`take_clears`]).
struct Freed(Option<Slot>);

impl Drop for Freed {
    fn drop(&mut self) {
        if let Some(slot) = self.0.take() {
            CLEARS.lock().unwrap_or_else(|e| e.into_inner()).push(slot);
            CLEARS_WAITING.store(true, Release);
        }
    }
}

/// The ranges freed, waiting to be cleared.
static CLEARS: Mutex<Vec<Slot>> = Mutex::new(Vec::new());
static CLEARS_WAITING: AtomicBool = AtomicBool::new(false);

/// Ranges cleared by a submission: dropped once it has finished, they are
/// placed again. Holds what the clears read and write.
pub(crate) struct Cleared {
    slots: Vec<Slot>,
    _buffers: Vec<ID3D12Resource>,
}

impl Drop for Cleared {
    fn drop(&mut self) {
        let mut gone = Vec::new();
        {
            let mut reuse = REUSE.lock().unwrap_or_else(|e| e.into_inner());
            for s in &self.slots {
                gone.extend(reuse.give(s.id, s.at, s.bytes));
            }
        }
        if !gone.is_empty() {
            tracing::debug!(heaps = gone.len(), "host copies: an empty heap of ranges placed again let go");
        }
        // The heaps let go here, with the lock let go: their release may wait in the driver.
        drop(gone);
    }
}

/// Whether ranges wait for their clear ([`take_clears`]).
pub(crate) fn clears_waiting() -> bool {
    CLEARS_WAITING.load(Acquire)
}

/// The clears of the ranges freed so far, for the copy queue under the
/// submission lock: `(zeros, the heap's buffer, at, len)` each, at most
/// [`LARGEST`] a clear, and what to retire once they are sent
/// (`crate::host::retire`, dropped once the submission has finished).
pub(crate) fn take_clears() -> Option<(Vec<(ID3D12Resource, ID3D12Resource, u64, u64)>, Cleared)> {
    let zeros = zero_source()?.clone();
    let slots = {
        let mut clears = CLEARS.lock().unwrap_or_else(|e| e.into_inner());
        CLEARS_WAITING.store(false, Release);
        std::mem::take(&mut *clears)
    };
    if slots.is_empty() {
        return None;
    }
    let mut copies = Vec::new();
    let mut buffers = vec![zeros.clone()];
    {
        let reuse = REUSE.lock().unwrap_or_else(|e| e.into_inner());
        for s in &slots {
            // A heap is let go only once every range of it is back.
            let Some(h) = reuse.heap(s.id) else { continue };
            for (at, len) in chunks(s.at, s.bytes) {
                copies.push((zeros.clone(), h.whole.clone(), at, len));
            }
            buffers.push(h.whole);
        }
    }
    Some((copies, Cleared { slots, _buffers: buffers }))
}

/// `[at, at + bytes)` in pieces of [`LARGEST`] at most: what one copy from
/// the zeros covers.
fn chunks(at: u64, bytes: u64) -> impl Iterator<Item = (u64, u64)> {
    (0..bytes.div_ceil(LARGEST)).map(move |k| {
        let from = k * LARGEST;
        (at + from, (bytes - from).min(LARGEST))
    })
}

/// [`LARGEST`] zeroed bytes in the card's memory, never written: what the
/// clears copy. `None` where it cannot be made (no range is then placed
/// again).
fn zero_source() -> Option<&'static ID3D12Resource> {
    static ZEROS: OnceLock<Option<ID3D12Resource>> = OnceLock::new();
    ZEROS
        .get_or_init(|| {
            let zeros = crate::host::host()?.uav_buffer(crate::hostmem::Pool::Copies, LARGEST);
            if let Some(z) = &zeros {
                crate::host::name(z, || "zeros the freed ranges of host copies are cleared with".to_owned());
            }
            zeros
        })
        .as_ref()
}

/// A buffer of `size` bytes for an owned copy, in a range of a heap of
/// ranges placed again (`CLANCY_SLAB_REUSE`): one never placed, or one
/// freed by another copy and cleared since. `None` for a copy to place or
/// commit as without the switch.
pub(crate) fn reuse_buffer(size: u64) -> Option<ID3D12Resource> {
    let host = crate::host::host()?;
    zero_source()?;
    let slack = slack();
    let (id, h, at, bytes) =
        REUSE.lock().unwrap_or_else(|e| e.into_inner()).place(size, slack, make_reused)?;
    let given_back = |reason: &str| -> Option<ID3D12Resource> {
        // Never used by the card: back as it was (cleared, or never placed).
        let gone = REUSE.lock().unwrap_or_else(|e| e.into_inner()).give(id, at, bytes);
        drop(gone);
        tracing::debug!(reason, "host copies: a range placed again not used");
        None
    };
    let Some(buffer) = host.owned_title_buffer(size, Some((&h.heap, at))) else {
        return given_back("no buffer");
    };
    let tag = Tag::unknown(Slot { id, _heap: h.heap, at, bytes });
    // SAFETY: a live buffer; it holds the tag until its last release.
    if unsafe { buffer.SetPrivateDataInterface(&TAG, &tag) }.is_err() {
        // The tag's last release now frees the range (the buffer goes unused).
        drop(buffer);
        drop(tag);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::warn!("host copies: a buffer could not hold its range (said once)"));
        return None;
    }
    drop(tag);
    Some(buffer)
}

/// A heap for [`reuse_buffer`], with a buffer over all of it.
fn make_reused() -> Option<HostHeap> {
    let heap = make()?;
    let whole = crate::host::host()?.owned_title_buffer(HEAP, Some((&heap, 0)))?;
    crate::host::name(&whole, || "a heap of host copies, whole (its freed ranges are cleared through it)".to_owned());
    Some(HostHeap { heap, whole })
}

/// The private data a buffer of [`reuse_buffer`] holds its [`Tag`] by.
// {3C5E8A12-77D4-4B9E-A1F0-6B2D90C4E751}
const TAG: GUID = GUID::from_u128(0x3c5e8a12_77d4_4b9e_a1f0_6b2d90c4e751);

/// What a buffer of [`reuse_buffer`] holds: at its last release (the
/// buffer's own), the slot is retired, then freed ([`Freed`]).
#[repr(C)]
struct Tag {
    methods: &'static IUnknown_Vtbl,
    refs: AtomicU32,
    slot: Option<Slot>,
}

impl Tag {
    const METHODS: IUnknown_Vtbl = IUnknown_Vtbl { QueryInterface: Self::query, AddRef: Self::add_ref, Release: Self::release };

    fn unknown(slot: Slot) -> IUnknown {
        let tag = Box::new(Tag { methods: &Self::METHODS, refs: AtomicU32::new(1), slot: Some(slot) });
        // SAFETY: repr(C) with the IUnknown table first, one reference owned.
        unsafe { IUnknown::from_raw(Box::into_raw(tag).cast()) }
    }

    unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        use windows::Win32::Foundation::{E_NOINTERFACE, E_POINTER, S_OK};
        if out.is_null() {
            return E_POINTER;
        }
        // SAFETY: the caller passes a live tag and valid pointers.
        unsafe {
            if !iid.is_null() && *iid == IUnknown::IID {
                Self::add_ref(this);
                *out = this;
                return S_OK;
            }
            *out = std::ptr::null_mut();
        }
        E_NOINTERFACE
    }

    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        // SAFETY: a live tag of this table's type.
        unsafe { &*this.cast::<Tag>() }.refs.fetch_add(1, Relaxed) + 1
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        // SAFETY: the call gives up one reference of a live tag.
        let left = unsafe { &*this.cast::<Tag>() }.refs.fetch_sub(1, AcqRel) - 1;
        if left == 0 {
            // SAFETY: the last reference to the box `unknown` made.
            let mut tag = unsafe { Box::from_raw(this.cast::<Tag>()) };
            if let Some(slot) = tag.slot.take() {
                // Freed once the submissions running now have finished: a
                // list of theirs may still use the bytes (and, with the hold
                // of heaps, once every list live now has run).
                let bytes = slot.bytes;
                crate::host::retire_as(crate::host::Retiring::CopyHeap, bytes, Freed(Some(slot)));
            }
        }
        left
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts() -> &'static Counts {
        Box::leak(Box::default())
    }

    #[test]
    fn copies_are_placed_one_after_another_on_64_kib() {
        assert_eq!(fit(0, 1), Some((0, ALIGN)));
        assert_eq!(fit(ALIGN, 3 * ALIGN), Some((ALIGN, 4 * ALIGN)));
        assert_eq!(fit(ALIGN + 1, ALIGN), Some((2 * ALIGN, 3 * ALIGN)));
    }

    #[test]
    fn a_copy_that_does_not_fit_asks_for_a_new_heap() {
        assert_eq!(fit(HEAP - ALIGN, ALIGN), Some((HEAP - ALIGN, HEAP)));
        assert_eq!(fit(HEAP - ALIGN, ALIGN + 1), None);
        assert_eq!(fit(HEAP, 1), None);
        assert_eq!(fit(u64::MAX - 1, ALIGN), None);
    }

    #[test]
    fn the_largest_copy_fits_a_fresh_heap_many_times() {
        const { assert!(LARGEST <= HEAP / 16) };
        assert_eq!(fit(0, LARGEST), Some((0, LARGEST)));
    }

    #[test]
    fn copies_and_heaps_are_counted_until_let_go() {
        let c = counts();
        let mut slabs = Slabs::<u32> {
            counts: c,
            now: None,
        };
        let a = slabs.place(1, || Some(1)).unwrap();
        let b = slabs.place(ALIGN + 1, || unreachable!()).unwrap();
        assert_eq!((a.0, a.1, b.0, b.1), (1, 0, 1, ALIGN));
        assert_eq!(
            (c.live.load(Relaxed), c.kept.load(Relaxed)),
            (3 * ALIGN, HEAP)
        );
        assert!(slabs.place(LARGEST + 1, || unreachable!()).is_none());
        drop((a, b));
        assert_eq!(c.live.load(Relaxed), 0);
        // The heap placed in now is still kept.
        assert_eq!(c.kept.load(Relaxed), HEAP);
        slabs.now = None;
        assert_eq!(c.kept.load(Relaxed), 0);
    }

    /// Places 200,000 copies of 64 KiB, the `n`th let go `life(n)` copies
    /// later (never for `None`), and checks after each that the heaps kept
    /// stay within twice the most copies alive so far, the slack and the
    /// heap being filled. Returns the copies placed, those left to commit,
    /// and the bytes of copies alive and of heaps kept at the end.
    fn churn(life: impl Fn(u32) -> Option<u32>) -> (u32, u32, u64, u64) {
        let c = counts();
        let mut slabs = Slabs::<u32> {
            counts: c,
            now: None,
        };
        let mut alive: std::collections::BTreeMap<u32, Vec<Placed>> = Default::default();
        let mut forever = Vec::new();
        let (mut placed, mut committed, mut most) = (0, 0, 0);
        for n in 0..200_000u32 {
            alive.remove(&n);
            match slabs.place(ALIGN, || Some(n)) {
                Some((_, _, p)) => {
                    placed += 1;
                    match life(n) {
                        Some(l) => alive.entry(n + l.max(1)).or_default().push(p),
                        None => forever.push(p),
                    }
                }
                None => committed += 1,
            }
            let (live, kept) = (c.live.load(Relaxed), c.kept.load(Relaxed));
            most = most.max(live);
            assert!(
                kept <= 2 * most + SLACK + HEAP,
                "kept {kept} most alive {most} at {n}"
            );
        }
        (
            placed,
            committed,
            c.live.load(Relaxed),
            c.kept.load(Relaxed),
        )
    }

    /// Copies let go after a few hundred others, as a frame's are: all are
    /// placed.
    #[test]
    fn short_lived_copies_are_all_placed() {
        let (placed, committed, _, kept) = churn(|n| Some(200 + n % 300));
        assert_eq!((placed, committed), (200_000, 0));
        // The copies of about two heaps alive at the end.
        assert!(kept <= 3 * HEAP, "kept {kept}");
    }

    /// Lifetimes from one copy to about 100,000, spread: the heaps kept stay
    /// within the bound, and every copy is placed or committed.
    #[test]
    fn staggered_lifetimes_stay_within_the_bound() {
        let (placed, committed, _, _) = churn(|n| Some(n.wrapping_mul(2_654_435_761) % 100_000));
        assert_eq!(placed + committed, 200_000);
    }

    /// One copy in seven kept for good pins every heap: past the bound the
    /// rest are committed on their own, and the heaps kept stay within it.
    #[test]
    fn copies_kept_for_good_fall_back_to_their_own_buffers() {
        let (placed, committed, _, _) = churn(|n| (n % 7 != 0).then_some(300));
        assert!(
            placed > 0 && committed > 0,
            "placed {placed} committed {committed}"
        );
    }

    /// An AMD card under 10 GB keeps 16 MiB of slack past twice the copies
    /// alive, any other card 64 MiB.
    #[test]
    fn a_small_amd_card_keeps_less_slack() {
        assert_eq!(slack_for(true), 16 << 20);
        assert_eq!(slack_for(false), SLACK);
        // No copy alive: one heap fits in the slack of either.
        assert!(may_grow(0, 0, LARGEST, slack_for(true)));
        // Three heaps kept for 1 MiB alive: room in 64 MiB of slack, not in 16.
        assert!(may_grow(LARGEST, 3 * HEAP, LARGEST, slack_for(false)));
        assert!(!may_grow(LARGEST, 3 * HEAP, LARGEST, slack_for(true)));
    }

    #[test]
    fn ranges_are_placed_in_the_smallest_cleared_range_then_the_fresh_bytes() {
        let mut r = Ranges::new(HEAP);
        for k in 0..4 {
            assert_eq!(r.find(ALIGN), Some(k * ALIGN));
            r.take(k * ALIGN, ALIGN);
        }
        assert_eq!((r.fresh, r.held), (4 * ALIGN, 4 * ALIGN));
        // Freed and cleared: 0..1 and 2..4 (64 KiB units), apart.
        r.give(0, ALIGN);
        r.give(2 * ALIGN, ALIGN);
        r.give(3 * ALIGN, ALIGN);
        // 3 joined 2, and both reach the fresh bytes: they are fresh again.
        assert_eq!((r.fresh, r.free.len()), (2 * ALIGN, 1));
        assert_eq!(r.find(ALIGN), Some(0));
        r.take(0, ALIGN);
        assert!(r.free.is_empty());
        assert_eq!(r.find(2 * ALIGN), Some(2 * ALIGN));
        assert_eq!(r.room(), HEAP - 2 * ALIGN);
    }

    #[test]
    fn a_range_is_split_and_joined_back() {
        let mut r = Ranges::new(HEAP);
        r.take(0, 8 * ALIGN);
        r.take(8 * ALIGN, ALIGN);
        r.give(0, 8 * ALIGN);
        assert_eq!(r.find(3 * ALIGN), Some(0));
        r.take(0, 3 * ALIGN);
        assert_eq!(r.free.get(&(3 * ALIGN)), Some(&(5 * ALIGN)));
        // The smallest range that holds the bytes wins.
        r.give(0, 3 * ALIGN);
        assert_eq!(r.free.get(&0), Some(&(8 * ALIGN)));
        r.give(8 * ALIGN, ALIGN);
        assert_eq!((r.fresh, r.held, r.free.len()), (0, 0, 0));
        // A full heap with no cleared range holds nothing more.
        let mut full = Ranges::new(2 * ALIGN);
        full.take(0, 2 * ALIGN);
        assert_eq!(full.find(ALIGN), None);
    }

    fn reuse() -> Reuse<u32> {
        Reuse { counts: counts(), heaps: Vec::new() }
    }

    #[test]
    fn a_freed_range_is_placed_again_once_given_back() {
        let mut r = reuse();
        let (id, heap, a, bytes) = r.place(ALIGN, SLACK, || Some(7)).unwrap();
        assert_eq!((heap, a, bytes), (7, 0, ALIGN));
        let (_, _, b, _) = r.place(ALIGN, SLACK, || unreachable!()).unwrap();
        assert_eq!(b, ALIGN);
        // Freed but not given back (its lists, its clear): not placed again.
        let (_, _, c, _) = r.place(ALIGN, SLACK, || unreachable!()).unwrap();
        assert_eq!(c, 2 * ALIGN);
        assert!(r.give(id, a, ALIGN).is_none());
        let (_, _, d, _) = r.place(ALIGN, SLACK, || unreachable!()).unwrap();
        assert_eq!(d, a, "the cleared range first");
        assert_eq!(r.counts.live.load(Relaxed), 3 * ALIGN);
        assert_eq!(r.counts.kept.load(Relaxed), HEAP);
    }

    #[test]
    fn an_empty_heap_goes_while_another_is_empty() {
        let mut r = reuse();
        let mut made = 0;
        let mut placed = Vec::new();
        // Two heaps' worth.
        for _ in 0..(2 * HEAP / LARGEST) {
            placed.push(r.place(LARGEST, SLACK, || { made += 1; Some(made) }).unwrap());
        }
        assert_eq!((made, r.heaps.len()), (2, 2));
        let mut gone = Vec::new();
        for (id, _, at, bytes) in placed {
            gone.extend(r.give(id, at, bytes).map(|h| h.heap));
        }
        // One empty heap kept for the copies to come.
        assert_eq!((gone.len(), r.heaps.len()), (1, 1));
        assert_eq!(r.counts.live.load(Relaxed), 0);
        assert_eq!(r.counts.kept.load(Relaxed), HEAP);
    }

    #[test]
    fn reused_heaps_stay_within_the_bound() {
        let mut r = reuse();
        let mut alive: std::collections::VecDeque<(u64, u64, u64)> = Default::default();
        let (mut most, mut committed, mut made) = (0, 0, 0);
        for n in 0..100_000u64 {
            let size = ALIGN * (1 + n * 2_654_435_761 % 16);
            match r.place(size, SLACK, || {
                made += 1;
                Some(n as u32)
            }) {
                Some((id, _, at, bytes)) => alive.push_back((id, at, bytes)),
                None => committed += 1,
            }
            // Each freed a few hundred copies later.
            while alive.len() > 300 {
                let (id, at, bytes) = alive.pop_front().unwrap();
                drop(r.give(id, at, bytes));
            }
            let (live, kept) = (r.counts.live.load(Relaxed), r.counts.kept.load(Relaxed));
            most = most.max(live);
            assert!(kept <= 2 * most + SLACK + HEAP, "kept {kept} most alive {most} at {n}");
        }
        assert_eq!(committed, 0);
        // Some 54 GB placed in all, 3,400 heaps' worth: ranges are placed again.
        assert!(made < 100, "{made} heaps made");
    }

    #[test]
    fn clears_cover_a_range_in_pieces_of_the_zeros() {
        assert_eq!(chunks(ALIGN, ALIGN).collect::<Vec<_>>(), [(ALIGN, ALIGN)]);
        let three = chunks(0, 2 * LARGEST + ALIGN).collect::<Vec<_>>();
        assert_eq!(three, [(0, LARGEST), (LARGEST, LARGEST), (2 * LARGEST, ALIGN)]);
    }
}
