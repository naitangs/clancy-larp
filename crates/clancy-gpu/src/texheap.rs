//! Host textures for the textures the title places, cut from heaps that
//! stay.
//!
//! A committed texture is an allocation of the graphics kernel's on
//! Microsoft's runtime, and the title places textures by the thousand a
//! second while it streams: a capture of a drive had 171,774 of them in
//! 150 s at 0.31 ms each on the title's render thread, 72% of the time of
//! its long frames. A texture placed in a heap that
//! is there already asks the kernel for nothing.
//!
//! The heaps and their pieces are D3D12 Memory Allocator's (`d3d12ma/`,
//! built by `build.rs`), behind the functions here: heaps of [`block`]
//! bytes in two pools of the layer's, by what they may hold
//! (`d3d12ma/shim.cpp` has why the pools are the layer's and their heaps of
//! one size), and a piece taken back when the host destroys the texture
//! placed in it (the piece is the texture's private data).
//!
//! Whether a heap may be made for a texture is the budget's word
//! (`crate::cardmem::may_grow`): while the card's use with one more heap is
//! at or under the target, it may; from there a texture takes free space of
//! the heaps there are, which `crate::mips` holds free by dropping kept
//! textures. A texture that finds no room there has a heap made all the
//! same, counted: it is one the title shows. A texture larger than a heap
//! has a heap of its own, counted.
//!
//! A texture that takes 128 KiB or less at the default 64 KiB is placed
//! on 4 KiB instead where the host allows it and it then takes less
//! (`d3d12ma/shim.cpp` `on_4k`): the title streams tens of thousands of
//! textures smaller than 64 KiB, and at the default each takes that. They
//! have heaps of their own, so that their coming and going leaves the
//! larger textures' heaps whole spaces.
//! Counted with the budget's line (`crate::cardmem`).
//!
//! The layer lets a texture go only once the submissions that name
//! it have finished, so a piece is not taken again while the card may use
//! it. A piece holds what the texture before it held: the levels a
//! placement shows are uploaded before they are read
//! (`crate::texevents`).

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_DESC, D3D12_RESOURCE_STATES, ID3D12Heap, ID3D12Resource};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};
use windows::core::{HRESULT, Interface};

unsafe extern "C" {
    fn clancy_d3d12ma_create(
        device: *mut c_void,
        adapter: *mut c_void,
        block: u64,
        sized: windows::core::BOOL,
        heaps: *mut *mut c_void,
    ) -> HRESULT;
    fn clancy_d3d12ma_texture(
        heaps: *mut c_void,
        device: *mut c_void,
        desc: *const D3D12_RESOURCE_DESC,
        state: i32,
        grow: i32,
        texture: *mut *mut c_void,
        bytes: *mut u64,
        how: *mut u32,
        saved: *mut u64,
    ) -> HRESULT;
    fn clancy_d3d12ma_bytes(heaps: *mut c_void, all: *mut u64, taken: *mut u64);
    fn clancy_d3d12ma_blocks(heaps: *mut c_void, count: *mut u64, bytes: *mut u64);
    fn clancy_d3d12ma_where(heaps: *mut c_void, texture: *mut c_void, heap: *mut u64, taken: *mut u64, size: *mut u64);
    fn clancy_d3d12ma_sparse(heaps: *mut c_void, most: u64, sparse: *mut u64, cap: u64, count: *mut u64, free: *mut u64);
    fn clancy_d3d12ma_relocate(
        heaps: *mut c_void,
        device: *mut c_void,
        old: *mut c_void,
        state: i32,
        texture: *mut *mut c_void,
        bytes: *mut u64,
    ) -> HRESULT;
    fn clancy_d3d12ma_keep_empty_heaps(keep: windows::core::BOOL);
    fn clancy_d3d12ma_empty_bytes(heaps: *mut c_void) -> u64;
    fn clancy_d3d12ma_oldest_empty_ms(heaps: *mut c_void) -> u64;
    fn clancy_d3d12ma_keep_empty(heaps: *mut c_void, max_bytes: u64, min_age_ms: u64);
}

/// Whether the pools keep the heaps that empty, under a ceiling in bytes set
/// once a frame by the card's room ([`keep_empty`]), instead of giving one
/// back the moment its last texture goes (`CLANCY_TEXHEAP_KEEP_EMPTY`, on by
/// default; `0` gives them back as before). A page fault inside a freed heap of placed
/// textures (#1215, on an RX 6600 with heaps of 16 MB) is the case: the title
/// cuts its textures from ranges it owns on the console, where a late read of
/// a texture gone finds old data and never faults; here the heap given back
/// faults. The hold of 1.9.8 keeps a heap until the lists that name it have
/// run; this covers a late read that no list of ours names.
pub(crate) fn keep_empty_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("CLANCY_TEXHEAP_KEEP_EMPTY").is_none() || clancy_core::switch::on("CLANCY_TEXHEAP_KEEP_EMPTY");
        tracing::info!(on, "placed textures: empty heaps kept under a ceiling by the card's room (CLANCY_TEXHEAP_KEEP_EMPTY)");
        on
    })
}

/// The most a heap's empty age can be held to (`CLANCY_TEXHEAP_EMPTY_MIN_MS`): a minute.
const EMPTY_MIN_MS_MOST: u64 = 60_000;

/// `CLANCY_TEXHEAP_EMPTY_MIN_MS` read: the ms, up to [`EMPTY_MIN_MS_MOST`]; 0 (off)
/// when unset, empty, 0 or not a number (`Err` with the value, to be warned).
fn parse_empty_min_ms(value: Option<&str>) -> Result<u64, String> {
    let Some(said) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(0);
    };
    said.parse::<u64>().map(|ms| ms.min(EMPTY_MIN_MS_MOST)).map_err(|_| said.to_owned())
}

/// With [`keep_empty_on`], the least time a heap must have been empty before
/// [`keep_empty`] gives it back to the driver, in ms (`CLANCY_TEXHEAP_EMPTY_MIN_MS`,
/// off by default; at most a minute). Without it the heap empty the longest goes
/// at the first look over the ceiling, however young: on a card with no room the
/// ceiling is two heaps, and three emptied in one frame send one back at the next
/// look, where a late read of a texture that was in it (a view no list of ours
/// names) faults inside a freed heap. Its cost: empty heaps held over the ceiling
/// for up to that long.
pub(crate) fn empty_min_ms() -> u64 {
    static MS: OnceLock<u64> = OnceLock::new();
    *MS.get_or_init(|| {
        let value = std::env::var("CLANCY_TEXHEAP_EMPTY_MIN_MS").ok();
        let ms = parse_empty_min_ms(value.as_deref()).unwrap_or_else(|said| {
            tracing::warn!("CLANCY_TEXHEAP_EMPTY_MIN_MS: {said:?} is not a number of ms; off");
            0
        });
        if keep_empty_on() {
            tracing::info!(
                ms,
                "placed textures: an empty heap goes back only once empty this long (CLANCY_TEXHEAP_EMPTY_MIN_MS, 0: any age)"
            );
        }
        ms
    })
}

#[test]
fn the_empty_heaps_least_age_is_off_unless_a_number() {
    assert_eq!(parse_empty_min_ms(None), Ok(0));
    assert_eq!(parse_empty_min_ms(Some("")), Ok(0));
    assert_eq!(parse_empty_min_ms(Some(" 0 ")), Ok(0));
    assert_eq!(parse_empty_min_ms(Some("500")), Ok(500));
    assert_eq!(parse_empty_min_ms(Some(" 2000 ")), Ok(2000));
    assert_eq!(parse_empty_min_ms(Some("999999")), Ok(EMPTY_MIN_MS_MOST));
    assert_eq!(parse_empty_min_ms(Some("on")), Err("on".to_owned()));
    assert_eq!(parse_empty_min_ms(Some("-5")), Err("-5".to_owned()));
}

/// The most bytes of empty heaps a look found since the last line, and the
/// ceiling said last ([`keep_empty`], [`empty_since_line`]).
static EMPTY_MOST: AtomicU64 = AtomicU64::new(0);
static EMPTY_CEILING: AtomicU64 = AtomicU64::new(0);

/// With [`keep_empty_on`], gives the pools' empty heaps back to the driver
/// until they hold `most` bytes or fewer together, the one empty the longest
/// first, whichever pool holds it, none empty for less than [`empty_min_ms`];
/// nothing otherwise. Said once a frame by `crate::cardmem` with its ceiling
/// (`crate::cardmem::spare_bytes`).
pub(crate) fn keep_empty(most: u64) {
    let Some(allocator) = ALLOCATOR.get().filter(|_| keep_empty_on()) else {
        return;
    };
    EMPTY_CEILING.store(most, Ordering::Relaxed);
    // SAFETY: the allocator is live for the run.
    unsafe {
        EMPTY_MOST.fetch_max(clancy_d3d12ma_empty_bytes(allocator.0), Ordering::Relaxed);
        clancy_d3d12ma_keep_empty(allocator.0, most, empty_min_ms());
    }
}

/// With [`keep_empty_on`], the bytes of the pools' empty heaps now; 0
/// otherwise or before the first texture. Counts the pools keep, no pass.
pub(crate) fn empty_bytes() -> u64 {
    match ALLOCATOR.get().filter(|_| keep_empty_on()) {
        // SAFETY: the allocator is live for the run.
        Some(allocator) => unsafe { clancy_d3d12ma_empty_bytes(allocator.0) },
        None => 0,
    }
}

/// For the budget's line, with [`keep_empty_on`]: the most bytes of empty
/// heaps a look found since the last line, the ceiling said last, and how
/// long the heap empty the longest has been empty, in ms. A pass over the
/// heaps: for a line, not a frame.
pub(crate) fn empty_since_line() -> Option<[u64; 3]> {
    let allocator = ALLOCATOR.get().filter(|_| keep_empty_on())?;
    // SAFETY: the allocator is live for the run.
    let oldest = unsafe { clancy_d3d12ma_oldest_empty_ms(allocator.0) };
    Some([EMPTY_MOST.swap(0, Ordering::Relaxed), EMPTY_CEILING.load(Ordering::Relaxed), oldest])
}

/// The size of a heap of the pools' by default: 32 MB, half the allocator's
/// own default (a drive through the world: 36% of the heaps' space free
/// with 64 MB, 24% with 32 MB; mv2, mv4).
const BLOCK_DEFAULT: u64 = 32 << 20;

/// The size of a heap of the pools': textures of up to this are cut from
/// such heaps. `CLANCY_TEXHEAP_MB=<MB>` (16 to 256, a power of two), else
/// [`BLOCK_DEFAULT`]. A heap goes back only once every texture in it is
/// gone: textures streamed out leave free space in heaps that a texture
/// still in use holds (a drive through the world: 1 GB free in them).
pub(crate) fn block() -> u64 {
    static SIZE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *SIZE.get_or_init(|| {
        std::env::var("CLANCY_TEXHEAP_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|mb| (16..=256).contains(mb) && mb.is_power_of_two())
            .map_or(BLOCK_DEFAULT, |mb| mb << 20)
    })
}

/// Whether the textures that are no targets are kept apart by size, each
/// class in heaps of its own size (`d3d12ma/shim.cpp`); `CLANCY_TEXHEAP_SIZED=0`
/// keeps them in one pool. On an 8 GB card's limits (g8-*, 09/12) the heaps
/// held 165-222 MB free against 353-636 MB, and the card's use was ~120 MB
/// lower at its peak, the frame rate the same.
fn sized() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = !std::env::var("CLANCY_TEXHEAP_SIZED").is_ok_and(|v| v.trim() == "0");
        tracing::info!(on, "placed textures: kept apart by size (CLANCY_TEXHEAP_SIZED)");
        on
    })
}

/// The allocator and its pools (the shim's `Heaps`), kept for the run.
struct Allocator(*mut c_void);
// SAFETY: D3D12 Memory Allocator's allocator is made for use from any
// thread (its own locks).
unsafe impl Send for Allocator {}
// SAFETY: as above.
unsafe impl Sync for Allocator {}

/// The first rest after a failed make of the allocator; each failure in a
/// row doubles it, up to [`MOST_REST_MS`].
const FIRST_REST_MS: u64 = 1000;
/// The longest rest between two tries.
const MOST_REST_MS: u64 = 60_000;

/// How long to wait after the `failures`-th failed make in a row.
fn rest_ms(failures: u32) -> u64 {
    FIRST_REST_MS.saturating_mul(1 << failures.saturating_sub(1).min(6)).min(MOST_REST_MS)
}

/// The allocator, made at the first placement that needs it. A make that
/// fails (no factory, no adapter by the device's id, the allocator's own
/// refusal: things that may be passing, such as a device busy at start) is
/// not kept as the run's answer: placements in the rest after it go
/// without, and the first one after the rest tries again.
struct AllocatorCell {
    made: OnceLock<Allocator>,
    /// Held over a make: one at a time, and a placement that comes while
    /// another makes waits for that one's outcome.
    making: Mutex<()>,
    /// Failed makes since the last that worked (or the start).
    failures: AtomicU32,
    /// [`crate::host::now_ms`] from which a make may be tried again.
    next_try: AtomicU64,
}

impl AllocatorCell {
    const fn new() -> Self {
        AllocatorCell {
            made: OnceLock::new(),
            making: Mutex::new(()),
            failures: AtomicU32::new(0),
            next_try: AtomicU64::new(0),
        }
    }

    fn get(&self) -> Option<&Allocator> {
        self.made.get()
    }

    /// The allocator, made by `make` if it is not and no rest stands
    /// (`now`: the clock in ms, asked again after a failed make, so the
    /// rest counts from the failure and not from the start of a slow make).
    fn get_or_make(&self, now: impl Fn() -> u64, make: impl FnOnce() -> Option<Allocator>) -> Option<&Allocator> {
        if let Some(made) = self.get() {
            return Some(made);
        }
        if now() < self.next_try.load(Ordering::Acquire) {
            return None;
        }
        let _making = self.making.lock().unwrap_or_else(|e| e.into_inner());
        // (Another make may have ended while this one waited.)
        if let Some(made) = self.get() {
            return Some(made);
        }
        if now() < self.next_try.load(Ordering::Acquire) {
            return None;
        }
        match make() {
            Some(made) => {
                self.failures.store(0, Ordering::Relaxed);
                self.next_try.store(0, Ordering::Release);
                Some(self.made.get_or_init(|| made))
            }
            None => {
                let failures = self.failures.fetch_add(1, Ordering::Relaxed).saturating_add(1);
                self.next_try.store(now().saturating_add(rest_ms(failures)), Ordering::Release);
                None
            }
        }
    }
}

static ALLOCATOR: AllocatorCell = AllocatorCell::new();

fn allocator(host: &crate::host::Host) -> Option<&'static Allocator> {
    ALLOCATOR.get_or_make(crate::host::now_ms, || make_allocator(host))
}

/// Whether the allocator is made (a placement that found none may have
/// come in a rest after a failed make, [`AllocatorCell`]).
pub(crate) fn allocator_ready() -> bool {
    ALLOCATOR.get().is_some()
}

fn make_allocator(host: &crate::host::Host) -> Option<Allocator> {
    // SAFETY: plain queries and object creation; the allocator
    // holds the device and the adapter it is given.
    let made = unsafe {
        (|| -> windows::core::Result<Allocator> {
            let adapter: IDXGIAdapter = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))?
                .EnumAdapterByLuid(host.device.GetAdapterLuid())?;
            let mut allocator = std::ptr::null_mut();
            clancy_d3d12ma_keep_empty_heaps(keep_empty_on().into());
            clancy_d3d12ma_create(host.device.as_raw(), adapter.as_raw(), block(), sized().into(), &mut allocator)
                .ok()?;
            Ok(Allocator(allocator))
        })()
    };
    match made {
        Ok(allocator) => {
            tracing::info!(
                "placed textures: host textures cut from D3D12 Memory Allocator's heaps of {} MB in the \
                 layer's pools, a heap made while the card's budget allows",
                block() >> 20
            );
            Some(allocator)
        }
        // The first failure of a run of them is said loudly; the tries
        // after it quietly.
        Err(e) if ALLOCATOR.failures.load(Ordering::Relaxed) == 0 => {
            tracing::error!(
                error = %e,
                "placed textures: no allocator for their host textures: none is made; tried again after a rest"
            );
            None
        }
        Err(e) => {
            tracing::debug!(error = %e, "placed textures: no allocator for their host textures, again");
            None
        }
    }
}

/// A host texture of `desc` (the host's layout) in `state`, placed in a
/// piece of a heap of the allocator's (module comment: whether one may be
/// made for it). `None`, said once, if the allocator or the host refuses
/// it.
#[track_caller]
pub(crate) fn texture(
    host: &crate::host::Host,
    desc: *const D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Option<ID3D12Resource> {
    if crate::host::lost() {
        return None;
    }
    let allocator = allocator(host)?;
    let mut texture = std::ptr::null_mut();
    let (mut bytes, mut how, mut saved) = (0u64, 0u32, 0u64);
    let grow = crate::cardmem::may_grow(block());
    // SAFETY: the allocator and the device are live; `desc` is a whole
    // description the caller holds; the out pointers are ours.
    let made = unsafe {
        clancy_d3d12ma_texture(
            allocator.0,
            host.device.as_raw(),
            desc,
            state.0,
            grow.into(),
            &mut texture,
            &mut bytes,
            &mut how,
            &mut saved,
        )
    };
    if made.is_err() || texture.is_null() {
        // D3D12MA answered out of memory on a removed device (#1035): the
        // device's removal reason is asked.
        if made.is_err() && crate::host::creation_lost(&made.into(), "a placed texture's creation") {
            return None;
        }
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::error!(
                error = %windows::core::Error::from(made),
                bytes,
                "placed textures: a host texture could not be placed in a heap: none is made (said once)"
            );
        });
        return None;
    }
    match how & 3 {
        1 => crate::cardmem::add(crate::cardmem::PAST_TARGET, 1),
        2 => crate::cardmem::add(crate::cardmem::OWN_HEAP, 1),
        _ => {}
    }
    crate::cardmem::add(crate::cardmem::PLACED, 1);
    if how & 4 != 0 {
        crate::cardmem::add(crate::cardmem::PLACED_SMALL, 1);
        crate::cardmem::add(crate::cardmem::PLACED_SMALL_SAVED, saved);
    }
    crate::made::at("texture placed in a heap", bytes);
    // SAFETY: a reference the call gave us.
    let texture = unsafe { ID3D12Resource::from_raw(texture) };
    // For a report of a page fault, whose freed heaps had no name: these were the only ones. (The
    // allocator makes them unseen; naming one again at its next texture costs little, and only
    // while names are on.)
    if crate::host::names_on()
        && let Some(at) = heap_of(&texture).filter(|&h| h != 0)
    {
        let at = at as usize as *mut c_void;
        // SAFETY: the heap `texture` lies in, alive while `texture` is; borrowed for the call.
        if let Some(heap) = unsafe { ID3D12Heap::from_raw_borrowed(&at) } {
            crate::host::name(heap, || "a heap of placed textures".into());
        }
    }
    Some(texture)
}

/// The bytes of the heaps on the card and, of them, those in pieces taken
/// (the allocator's own counts); `None` before the first texture. A piece
/// given back is free space of its heap, for the next texture: the heap
/// itself goes back to the system only when it is empty, so letting
/// textures go lowers the second figure and, as a rule, not the card's
/// memory in use.
pub(crate) fn bytes() -> Option<[u64; 2]> {
    let allocator = ALLOCATOR.get()?;
    let (mut heaps, mut taken) = (0u64, 0u64);
    // SAFETY: the allocator is live for the run; the out pointers are ours.
    unsafe { clancy_d3d12ma_bytes(allocator.0, &mut heaps, &mut taken) };
    Some([heaps, taken])
}

/// The pools' heaps, their count and bytes, and the bytes of all the
/// allocator's heaps (the rest are heaps of one texture); `None` before
/// the first texture. A pass over the heaps: for a line, not a frame.
pub(crate) fn blocks() -> Option<[u64; 3]> {
    let allocator = ALLOCATOR.get()?;
    let (mut count, mut pooled, mut all, mut taken) = (0u64, 0u64, 0u64, 0u64);
    // SAFETY: the allocator is live for the run; the out pointers are ours.
    unsafe {
        clancy_d3d12ma_blocks(allocator.0, &mut count, &mut pooled);
        clancy_d3d12ma_bytes(allocator.0, &mut all, &mut taken);
    }
    Some([count, pooled, all])
}

/// The heap `texture` was placed in, as a number (never 0); `None` for a
/// texture with a heap of its own, or one not placed here.
pub(crate) fn heap_of(texture: &ID3D12Resource) -> Option<u64> {
    let allocator = ALLOCATOR.get()?;
    let (mut heap, mut taken, mut size) = (0u64, 0u64, 0u64);
    // SAFETY: the allocator is live for the run, the texture is the caller's
    // live reference; the out pointers are ours.
    unsafe { clancy_d3d12ma_where(allocator.0, texture.as_raw(), &mut heap, &mut taken, &mut size) };
    (heap != 0).then_some(heap)
}

/// The heaps of the pools for textures that are no targets that hold at
/// most `most_milli` thousandths of their size, those that hold least first
/// (at most `cap`), and the free bytes of the other heaps of those pools.
pub(crate) fn sparse(most_milli: u64, cap: usize) -> Option<(Vec<u64>, u64)> {
    let allocator = ALLOCATOR.get()?;
    let mut heaps = vec![0u64; cap];
    let (mut count, mut free) = (0u64, 0u64);
    // SAFETY: the allocator is live for the run; `heaps` has room for `cap`
    // numbers; the out pointers are ours.
    unsafe { clancy_d3d12ma_sparse(allocator.0, most_milli, heaps.as_mut_ptr(), cap as u64, &mut count, &mut free) };
    heaps.truncate(count as usize);
    Some((heaps, free))
}

/// A texture like `old` (its description, in the copy-destination state),
/// placed in the free space of a heap that holds more than `old`'s heap: no
/// heap is made for it. `None` where there is no such room, or `old` was not
/// placed in a pool's heap. `old` is left as it is: the caller copies it into
/// the new texture and lets it go, and its heap empties with the last.
pub(crate) fn relocate(host: &crate::host::Host, old: &ID3D12Resource) -> Option<(ID3D12Resource, u64)> {
    use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COPY_DEST;
    let allocator = ALLOCATOR.get()?;
    let mut texture = std::ptr::null_mut();
    let mut bytes = 0u64;
    // SAFETY: the allocator, the device and `old` are live; the out pointers
    // are ours.
    let made = unsafe {
        clancy_d3d12ma_relocate(
            allocator.0,
            host.device.as_raw(),
            old.as_raw(),
            D3D12_RESOURCE_STATE_COPY_DEST.0,
            &mut texture,
            &mut bytes,
        )
    };
    if made.is_err() || texture.is_null() {
        return None;
    }
    crate::made::at("texture moved to a fuller heap", bytes);
    // SAFETY: a reference the call gave us.
    Some((unsafe { ID3D12Resource::from_raw(texture) }, bytes))
}

/// Whether the pools' heaps hold enough free space for their textures to be
/// moved together ([`sparse`], `crate::mips` `compact`): `heaps` bytes of
/// heaps of `block` bytes, `taken` of them in pieces. A heap's worth of free
/// space is the allocator's own slack (it keeps one empty heap); past
/// [`COMPACT_SLACK_BLOCKS`] heaps' worth and a quarter of the heaps, the
/// free space is stranded in heaps that hold a few textures each. With the
/// card past its target (`card_over`) the quarter is not waited for: the
/// streaming pressure thins textures then, and on a 6 GB card in a drive
/// 31 heaps held 182 MB free (18%) while it did.
pub(crate) fn compaction_wanted(heaps: u64, taken: u64, block: u64, card_over: bool) -> bool {
    let free = heaps.saturating_sub(taken);
    block != 0 && free >= block * COMPACT_SLACK_BLOCKS && (card_over || free * 4 >= heaps)
}

/// [`compaction_wanted`]'s free space, in heaps.
const COMPACT_SLACK_BLOCKS: u64 = 3;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A stand-in for the allocator's handle, never used as one.
    fn fake() -> Allocator {
        Allocator(std::ptr::NonNull::<u8>::dangling().as_ptr().cast())
    }

    #[test]
    fn the_rest_after_a_failed_make_doubles_up_to_a_minute() {
        assert_eq!(rest_ms(1), 1000);
        assert_eq!(rest_ms(2), 2000);
        assert_eq!(rest_ms(3), 4000);
        assert_eq!(rest_ms(7), MOST_REST_MS);
        assert_eq!(rest_ms(u32::MAX), MOST_REST_MS);
    }

    #[test]
    fn a_failed_make_is_tried_again_after_its_rest_and_a_made_one_kept() {
        let cell = AllocatorCell::new();
        let now = Cell::new(0);
        let tries = Cell::new(0);
        let fail = || {
            tries.set(tries.get() + 1);
            None
        };
        // At the clock's start (0): a failure is a rest all the same.
        assert!(cell.get_or_make(|| now.get(), fail).is_none());
        assert_eq!(tries.get(), 1);
        now.set(999);
        assert!(cell.get_or_make(|| now.get(), fail).is_none());
        assert_eq!(tries.get(), 1, "no try inside the rest");
        // Rested: tried again, failing again, now for two seconds.
        now.set(1000);
        assert!(cell.get_or_make(|| now.get(), fail).is_none());
        assert_eq!(tries.get(), 2);
        now.set(2999);
        assert!(cell.get_or_make(|| now.get(), fail).is_none());
        assert_eq!(tries.get(), 2);
        now.set(3000);
        assert!(cell.get_or_make(|| now.get(), || Some(fake())).is_some());
        assert_eq!(cell.failures.load(Ordering::Relaxed), 0);
        // Made: kept, and no make runs again.
        assert!(cell.get_or_make(|| now.get(), fail).is_some());
        assert_eq!(tries.get(), 2);
    }

    #[test]
    fn the_rest_counts_from_the_failure_not_from_the_start_of_the_make() {
        let cell = AllocatorCell::new();
        let now = Cell::new(100);
        // A make that takes five seconds and fails.
        let slow = || {
            now.set(now.get() + 5000);
            None
        };
        assert!(cell.get_or_make(|| now.get(), slow).is_none());
        assert_eq!(now.get(), 5100);
        let tried = Cell::new(false);
        let mark = || {
            tried.set(true);
            None
        };
        now.set(6099);
        assert!(cell.get_or_make(|| now.get(), mark).is_none());
        assert!(!tried.get(), "a whole rest after the failure");
        now.set(6100);
        assert!(cell.get_or_make(|| now.get(), mark).is_none());
        assert!(tried.get());
    }

    #[test]
    fn compaction_waits_for_stranded_space() {
        const B: u64 = 32 << 20;
        // Full heaps, or one heap's worth free: nothing to gain.
        assert!(!compaction_wanted(20 * B, 20 * B, B, false));
        assert!(!compaction_wanted(20 * B, 19 * B, B, false));
        // A drive on a 6 GB card: 37 heaps holding 16 heaps' worth.
        assert!(compaction_wanted(37 * B, 16 * B, B, false));
        // Three heaps free of forty: under a quarter.
        assert!(!compaction_wanted(40 * B, 37 * B, B, false));
        // No heaps, or an allocator not made.
        assert!(!compaction_wanted(0, 0, B, false));
        assert!(!compaction_wanted(10 * B, 0, 0, false));
    }

    #[test]
    fn past_the_cards_target_the_slack_alone_decides() {
        const B: u64 = 32 << 20;
        // 31 heaps with 182 MB free: under a quarter, taken only when the card is over.
        let (heaps, taken) = (31 * B, 31 * B - (182 << 20));
        assert!(!compaction_wanted(heaps, taken, B, false));
        assert!(compaction_wanted(heaps, taken, B, true));
        // The allocator's own slack is never moved for.
        assert!(!compaction_wanted(40 * B, 38 * B, B, true));
        assert!(!compaction_wanted(10 * B, 0, 0, true));
    }

    unsafe extern "C" {
        fn clancy_d3d12ma_fail_growths(count: i32);
    }

    /// The shim's counts of its heaps grow a map and a list, which throw where
    /// memory is short: the shim answers a failure and gives the allocator's
    /// piece back, and nothing is thrown across to Rust (which would end the
    /// process). On WARP, which every Windows has.
    #[test]
    fn a_failed_growth_of_the_shims_counts_is_an_answer_and_gives_the_piece_back() {
        use windows::Win32::Foundation::E_OUTOFMEMORY;
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
        use windows::Win32::Graphics::Dxgi::CreateDXGIFactory1;
        // SAFETY: plain DXGI and D3D12 calls; the shim's on a device and
        // allocator made here, with pointers to live locals.
        unsafe {
            let Ok(adapter) = CreateDXGIFactory1::<IDXGIFactory4>().and_then(|f| f.EnumWarpAdapter::<IDXGIAdapter>()) else {
                eprintln!("no WARP adapter: skipped");
                return;
            };
            let mut device: Option<ID3D12Device> = None;
            if D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).is_err() {
                eprintln!("no WARP device: skipped");
                return;
            }
            let device = device.expect("device");
            let mut heaps = std::ptr::null_mut();
            clancy_d3d12ma_create(device.as_raw(), adapter.as_raw(), BLOCK_DEFAULT, false.into(), &mut heaps).ok().expect("allocator");
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 64,
                Height: 64,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            let place = |texture: &mut *mut c_void| {
                let (mut bytes, mut how, mut saved) = (0, 0, 0);
                clancy_d3d12ma_texture(heaps, device.as_raw(), &desc, D3D12_RESOURCE_STATE_COMMON.0, 1, texture, &mut bytes, &mut how, &mut saved)
            };
            let taken = || {
                let (mut all, mut taken) = (0, 0);
                clancy_d3d12ma_bytes(heaps, &mut all, &mut taken);
                taken
            };

            // Both tries (on 4 KiB, then at the default alignment) fail to count their piece.
            clancy_d3d12ma_fail_growths(2);
            let mut texture = std::ptr::null_mut();
            assert_eq!(place(&mut texture), E_OUTOFMEMORY);
            assert!(texture.is_null());
            assert_eq!(taken(), 0, "the allocator's piece is given back");

            // And the shim works on: no lock is left taken, nothing is counted twice.
            clancy_d3d12ma_fail_growths(0);
            place(&mut texture).ok().expect("placed once memory is there");
            let texture = ID3D12Resource::from_raw(texture);
            assert!(taken() > 0);

            // The sparse heaps' list cannot grow: none is found, nothing is free.
            let (mut sparse, mut count, mut free) = ([0u64; 4], 7, 7);
            clancy_d3d12ma_fail_growths(1);
            clancy_d3d12ma_sparse(heaps, 1000, sparse.as_mut_ptr(), 4, &mut count, &mut free);
            assert_eq!((count, free), (0, 0));
            clancy_d3d12ma_sparse(heaps, 1000, sparse.as_mut_ptr(), 4, &mut count, &mut free);
            assert_eq!(count, 1, "the heap the texture is in, once the list can grow");

            drop(texture);
            assert_eq!(taken(), 0);
        }
    }

    /// With empty heaps kept (`CLANCY_TEXHEAP_KEEP_EMPTY`), no heap goes back
    /// as it empties, and a ceiling gives back the heaps empty the longest
    /// first, down to it. On WARP. Ignored in the full run: the keep is the
    /// allocator's for the whole process, so it runs alone
    /// (`cargo test -p clancy-gpu --lib -- --ignored empty_heaps`).
    #[test]
    #[ignore = "sets the allocator's keep of empty heaps for the whole process"]
    fn empty_heaps_are_kept_and_the_oldest_go_first_down_to_the_ceiling() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
        use windows::Win32::Graphics::Dxgi::CreateDXGIFactory1;
        // SAFETY: plain DXGI and D3D12 calls; the shim's on a device and
        // allocator made here, with pointers to live locals.
        unsafe {
            let Ok(adapter) = CreateDXGIFactory1::<IDXGIFactory4>().and_then(|f| f.EnumWarpAdapter::<IDXGIAdapter>()) else {
                eprintln!("no WARP adapter: skipped");
                return;
            };
            let mut device: Option<ID3D12Device> = None;
            if D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).is_err() {
                eprintln!("no WARP device: skipped");
                return;
            }
            let device = device.expect("device");
            clancy_d3d12ma_keep_empty_heaps(true.into());
            let mut heaps = std::ptr::null_mut();
            clancy_d3d12ma_create(device.as_raw(), adapter.as_raw(), BLOCK_DEFAULT, false.into(), &mut heaps).ok().expect("allocator");
            // 16 MB each: two to a heap of 32 MB.
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 2048,
                Height: 2048,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            let place = || {
                let (mut texture, mut bytes, mut how, mut saved) = (std::ptr::null_mut(), 0, 0, 0);
                clancy_d3d12ma_texture(heaps, device.as_raw(), &desc, D3D12_RESOURCE_STATE_COMMON.0, 1, &mut texture, &mut bytes, &mut how, &mut saved)
                    .ok()
                    .expect("placed");
                ID3D12Resource::from_raw(texture)
            };
            let count = || {
                let (mut count, mut bytes) = (0, 0);
                clancy_d3d12ma_blocks(heaps, &mut count, &mut bytes);
                count
            };
            let mut textures: Vec<ID3D12Resource> = (0..4).map(|_| place()).collect();
            assert_eq!(count(), 2, "four textures of 16 MB in heaps of 32 MB");
            drop(textures.drain(..2));
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(textures);
            assert_eq!(count(), 2, "no heap goes back as it empties");
            assert_eq!(clancy_d3d12ma_empty_bytes(heaps), 2 * BLOCK_DEFAULT);

            clancy_d3d12ma_keep_empty(heaps, 2 * BLOCK_DEFAULT, 0);
            assert_eq!(count(), 2, "at the ceiling none goes");
            // Past the ceiling, with a least age neither heap has: none goes.
            clancy_d3d12ma_keep_empty(heaps, 0, 60_000);
            assert_eq!(count(), 2, "a heap emptied less than the least age ago stays");
            let first = clancy_d3d12ma_oldest_empty_ms(heaps);
            clancy_d3d12ma_keep_empty(heaps, BLOCK_DEFAULT, 0);
            assert_eq!((count(), clancy_d3d12ma_empty_bytes(heaps)), (1, BLOCK_DEFAULT), "one past the ceiling goes");
            let second = clancy_d3d12ma_oldest_empty_ms(heaps);
            assert!(second + 200 <= first, "the heap emptied first went: {first} ms, then {second} ms");

            // A texture takes the kept heap again, with no heap made.
            let again = place();
            assert_eq!((count(), clancy_d3d12ma_empty_bytes(heaps)), (1, 0));
            drop(again);
            clancy_d3d12ma_keep_empty(heaps, 0, 0);
            assert_eq!((count(), clancy_d3d12ma_empty_bytes(heaps), clancy_d3d12ma_oldest_empty_ms(heaps)), (0, 0, 0));

            // A least age only the heap emptied first has: past the ceiling, that one goes and
            // the younger one stays.
            let mut textures: Vec<ID3D12Resource> = (0..4).map(|_| place()).collect();
            drop(textures.drain(..2));
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(textures);
            let first = clancy_d3d12ma_oldest_empty_ms(heaps);
            clancy_d3d12ma_keep_empty(heaps, 0, first.saturating_sub(100).max(1));
            assert_eq!((count(), clancy_d3d12ma_empty_bytes(heaps)), (1, BLOCK_DEFAULT), "the old one goes, the young one stays");
            clancy_d3d12ma_keep_empty(heaps, 0, 0);
            assert_eq!(count(), 0);
            clancy_d3d12ma_keep_empty_heaps(false.into());
        }
    }
}
