//! WDDM video-memory residency priorities (`ID3D12Device1::SetResidencyPriority`).
//!
//! By default every D3D12 heap and committed resource receives
//! `D3D12_RESIDENCY_PRIORITY_NORMAL`. On 6–12 GiB GPUs under memory pressure,
//! WDDM's video memory manager (`VidMm`) treats render targets, depth-stencil
//! buffers, frame-generation surfaces, and GPU work heaps the same as cold
//! streamed textures or system-memory staging buffers, causing eviction stalls
//! when hot frame resources are paged out across PCIe.
//!
//! This module assigns a four-tier priority hierarchy strictly within D3D12's
//! guaranteed non-privileged range (`LOW`..=`HIGH`; `MAXIMUM` is avoided per
//! Microsoft's D3D12 guidance because it is not guaranteed on all systems):
//!
//! - [`Priority::Critical`] (`D3D12_RESIDENCY_PRIORITY_HIGH`, `0xA001_0000`):
//!   committed render targets, depth-stencil textures and depth twins, frame
//!   generation and sharpening surfaces, and card-local buffer heaps (`heaps::Kind::Card`).
//! - [`Priority::Elevated`] (`0x9000_0000`, midpoint between `NORMAL` and `HIGH`):
//!   committed unordered-access textures, shader-writable card buffers, and
//!   CPU-visible VRAM (`GPU_UPLOAD` / NVAPI CVV) allocations.
//! - *(Untouched WDDM default `NORMAL`, `0x7800_0000`)*: read-only streamed and
//!   sampled textures, so WDDM trims cold streamed textures before hot targets.
//! - [`Priority::Low`] (`D3D12_RESIDENCY_PRIORITY_LOW`, `0x5000_0000`):
//!   system-memory upload, read-back, and shared staging heaps/buffers.
//!
//! Note: D3D12 requires `SetResidencyPriority` to be called on committed
//! resources or on the owning `ID3D12Heap` (never on placed resources).
//!
//! Enabled by default; set `CLANCY_RESIDENCY_PRIORITY=0` (or `off`/`false`/`no`)
//! to disable for A/B testing.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use windows::Win32::Foundation::{E_NOINTERFACE, E_NOTIMPL};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESIDENCY_PRIORITY, D3D12_RESIDENCY_PRIORITY_HIGH, D3D12_RESIDENCY_PRIORITY_LOW, ID3D12Device, ID3D12Device1,
    ID3D12Heap, ID3D12Pageable, ID3D12Resource,
};
use windows::core::Interface;

/// Midpoint between `D3D12_RESIDENCY_PRIORITY_NORMAL` (`0x7800_0000`) and
/// `D3D12_RESIDENCY_PRIORITY_HIGH` (`0xA001_0000`).
const PRIORITY_ELEVATED: D3D12_RESIDENCY_PRIORITY = D3D12_RESIDENCY_PRIORITY(0x9000_0000_u32 as i32);

/// Residency tier for a committed resource or `ID3D12Heap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Priority {
    /// Render targets, depth-stencil buffers, frame-gen/sharpening surfaces,
    /// and card-local buffer heaps (`D3D12_RESIDENCY_PRIORITY_HIGH`).
    Critical,
    /// Shader-writable UAV textures, card UAV buffers, and CPU-visible VRAM
    /// buffers (strictly above WDDM `NORMAL`, below `Critical`).
    Elevated,
    /// System-memory upload, read-back, and shared staging allocations
    /// (`D3D12_RESIDENCY_PRIORITY_LOW`).
    Low,
}

impl Priority {
    #[inline]
    pub(crate) const fn raw(self) -> D3D12_RESIDENCY_PRIORITY {
        match self {
            Self::Critical => D3D12_RESIDENCY_PRIORITY_HIGH,
            Self::Elevated => PRIORITY_ELEVATED,
            Self::Low => D3D12_RESIDENCY_PRIORITY_LOW,
        }
    }

    #[inline]
    const fn bucket(self) -> usize {
        match self {
            Self::Critical => 0,
            Self::Elevated => 1,
            Self::Low => 2,
        }
    }
}

/// Applied residency priority calls by tier (`[Critical, Elevated, Low]`) plus failures.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Cleared once if the runtime reports `ID3D12Device1` / `SetResidencyPriority` unsupported.
static SUPPORTED: AtomicBool = AtomicBool::new(true);

fn flag_on(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .map(str::trim)
        .is_none_or(|v| {
            v != "0"
                && !v.eq_ignore_ascii_case("off")
                && !v.eq_ignore_ascii_case("false")
                && !v.eq_ignore_ascii_case("no")
        })
}

/// Whether WDDM residency priority tagging is active (`CLANCY_RESIDENCY_PRIORITY`, default on).
#[inline]
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = flag_on(std::env::var_os("CLANCY_RESIDENCY_PRIORITY").as_deref());
        tracing::info!(on, "residency: WDDM tiered residency priorities (CLANCY_RESIDENCY_PRIORITY)");
        on
    })
}

/// Whether the shared alias pool's heaps (`crate::poolheap`, cards with a
/// budget under 10 GiB) are tagged [`Priority::Critical`], as the committed
/// render targets and depth buffers they stand for are
/// (`CLANCY_RESIDENCY_ALIAS_POOL`, default on, `0` turns it off; needs
/// `CLANCY_RESIDENCY_PRIORITY` on).
///
/// Left at the default priority, that heap (about 0.5 GiB of every pass's
/// targets) ranks under the card buffer heaps and is what the system moves
/// to the PC's memory when a new heap needs room: a kernel trace of a run
/// on a card of 8 GB (issue #3789) shows a 512 MiB heap of aliased placed
/// resources at the default class moved off the card for two new 128 MiB
/// heaps of the high class, 22 failed moves back, and the wait for the card
/// at 90 to 128 ms a frame from then on. On by default since a run on a
/// card of 8 GB (issue #4650) compared the two: without it 25.9 fps fell to
/// 7.7 with the wait for the card at 98 ms, with it 26.5 fps fell only to
/// 18 to 20 with the wait at 3 to 15 ms.
pub(crate) fn alias_pool() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = enabled() && flag_on(std::env::var_os("CLANCY_RESIDENCY_ALIAS_POOL").as_deref());
        tracing::info!(on, "residency: the shared alias pool's heaps at the render targets' priority (CLANCY_RESIDENCY_ALIAS_POOL)");
        on
    })
}

/// `CLANCY_RESIDENCY_VIEW_HEAPS`: refused, with a warning, whatever its value. It asked for the
/// shader-visible view and sampler heaps the layer makes to take the render targets' priority, so
/// that an 8 GB card Windows has to trim would page them out last. D3D12 takes a residency
/// priority for heaps and committed resources only: given a descriptor heap,
/// `SetResidencyPriority` removes the device (`DXGI_ERROR_INVALID_CALL`). Every run with the
/// switch on lost its device right after the first view heap was made, the next object made
/// finding it removed (1.10, `--card-budget 7178` on an RX 7800 XT, two runs of two). Nothing
/// else gives a descriptor heap a priority, so the switch is read only to say so, once.
pub(crate) fn refuse_view_heaps() {
    static SAID: OnceLock<()> = OnceLock::new();
    if view_heaps_for(std::env::var_os("CLANCY_RESIDENCY_VIEW_HEAPS").as_deref()) {
        SAID.get_or_init(|| {
            tracing::warn!(
                "residency: CLANCY_RESIDENCY_VIEW_HEAPS refused: a descriptor heap takes no residency priority \
                 (the call removes the device); the view and sampler heaps keep the system's default"
            );
        });
    }
}

/// Whether `CLANCY_RESIDENCY_VIEW_HEAPS` is set to a word that turns a switch on (what
/// [`refuse_view_heaps`] warns about).
fn view_heaps_for(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| matches!(v.to_string_lossy().trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

/// Classifies a committed texture's `D3D12_RESOURCE_FLAGS` bitmask into a
/// residency tier, or `None` to leave read-only/streamed textures at WDDM's
/// default `NORMAL` priority.
///
/// Bit definitions match `D3D12_RESOURCE_FLAGS`:
/// `0x1` = `ALLOW_RENDER_TARGET`, `0x2` = `ALLOW_DEPTH_STENCIL`,
/// `0x4` = `ALLOW_UNORDERED_ACCESS`.
#[inline]
pub(crate) const fn for_texture_flags(flags: u32) -> Option<Priority> {
    const ALLOW_RENDER_TARGET: u32 = 1;
    const ALLOW_DEPTH_STENCIL: u32 = 2;
    const ALLOW_UNORDERED_ACCESS: u32 = 4;
    if flags & (ALLOW_RENDER_TARGET | ALLOW_DEPTH_STENCIL) != 0 {
        Some(Priority::Critical)
    } else if flags & ALLOW_UNORDERED_ACCESS != 0 {
        Some(Priority::Elevated)
    } else {
        None
    }
}

/// Sets the WDDM residency priority of a **committed** `ID3D12Resource`.
///
/// Must not be called on placed resources (call [`set_heap`] on their owning
/// `ID3D12Heap` instead).
pub(crate) fn set_resource(device: &ID3D12Device, resource: &ID3D12Resource, priority: Priority) {
    if !enabled() || !SUPPORTED.load(Ordering::Relaxed) {
        return;
    }
    if let Ok(pageable) = resource.cast::<ID3D12Pageable>() {
        set_pageable(device, &pageable, priority);
    }
}

/// Sets the WDDM residency priority of an `ID3D12Heap` (covering all resources
/// placed inside it).
pub(crate) fn set_heap(device: &ID3D12Device, heap: &ID3D12Heap, priority: Priority) {
    if !enabled() || !SUPPORTED.load(Ordering::Relaxed) {
        return;
    }
    if let Ok(pageable) = heap.cast::<ID3D12Pageable>() {
        set_pageable(device, &pageable, priority);
    }
}

fn set_pageable(device: &ID3D12Device, pageable: &ID3D12Pageable, priority: Priority) {
    let Ok(device1) = device.cast::<ID3D12Device1>() else {
        if SUPPORTED.swap(false, Ordering::Relaxed) {
            tracing::info!("residency: ID3D12Device1 unavailable; leaving default residency priorities");
        }
        return;
    };
    let objects = [Some(pageable.clone())];
    let priorities = [priority.raw()];
    // SAFETY: `objects` and `priorities` are valid 1-element arrays backed by a live pageable.
    let result = unsafe { device1.SetResidencyPriority(1, objects.as_ptr(), priorities.as_ptr()) };
    match result {
        Ok(()) => {
            COUNTS[priority.bucket()].fetch_add(1, Ordering::Relaxed);
        }
        Err(e) if e.code() == E_NOTIMPL || e.code() == E_NOINTERFACE => {
            if SUPPORTED.swap(false, Ordering::Relaxed) {
                tracing::info!(error = %e, "residency: SetResidencyPriority unsupported; leaving default priorities");
            }
        }
        Err(e) => {
            COUNTS[3].fetch_add(1, Ordering::Relaxed);
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                tracing::debug!(error = %e, ?priority, "residency: SetResidencyPriority failed (said once)");
            }
        }
    }
}

// Committed read-only textures made resident in the background
// (`CLANCY_ASYNC_RESIDENT`): created not resident, handed to the system's
// paging queue (`ID3D12Device3::EnqueueMakeResident`) with a fence of ours, and
// every queue that submits after that waits on the card for the fence before
// its lists run ([`gate`]), so no list can read one before it is resident.
// Placed textures stay with their heaps.

/// A fence of the paging, with the last value asked of it.
struct PagingFence {
    fence: windows::Win32::Graphics::Direct3D12::ID3D12Fence,
    value: u64,
}

/// A texture handed to the paging queue and not yet resident: its fence and
/// value, and the queues (by pointer) already made to wait for it.
struct Paged {
    fence: PagingFence,
    waited: Vec<usize>,
}

/// The fences free for the next texture, and the pages not yet resident.
struct Paging {
    free: Vec<PagingFence>,
    pending: Vec<Paged>,
}

// SAFETY: D3D12 fences are free-threaded.
unsafe impl Send for Paging {}

static PAGING: std::sync::Mutex<Paging> = std::sync::Mutex::new(Paging { free: Vec::new(), pending: Vec::new() });
/// Entries in [`Paging::pending`]: 0 lets [`gate`] skip the lock.
static PENDING: AtomicU64 = AtomicU64::new(0);
/// Textures handed to the paging queue, refused (made resident as before),
/// queue waits put, waits on the processor where a queue could not wait.
static PAGED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn paging() -> std::sync::MutexGuard<'static, Paging> {
    PAGING.lock().unwrap_or_else(|e| e.into_inner())
}

/// `CLANCY_ASYNC_RESIDENT` (off; `1` turns it on). Read once.
pub(crate) fn async_resident() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = clancy_core::switch::on("CLANCY_ASYNC_RESIDENT");
        if on {
            tracing::info!("residency: committed read-only textures made resident in the background (CLANCY_ASYNC_RESIDENT)");
        }
        on
    })
}

/// Whether a committed texture of resource flags `flags` (host's) is made not
/// resident and paged in the background: read-only (no render target, depth
/// or unordered access), with the switch on.
pub(crate) fn pages_in_background(flags: u32, on: bool) -> bool {
    const TARGET_DEPTH_UNORDERED: u32 = 0x1 | 0x2 | 0x4;
    on && flags & TARGET_DEPTH_UNORDERED == 0
}

/// Hands `resource`, made with `D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT`, to the
/// paging queue, before any list can name it. False: refused (the device has
/// no `ID3D12Device3`, no fence, or the paging would go past the budget); the
/// caller makes the texture resident as before.
pub(crate) fn enqueue(device: &ID3D12Device, resource: &ID3D12Resource) -> bool {
    use windows::Win32::Graphics::Direct3D12::{D3D12_FENCE_FLAG_NONE, D3D12_RESIDENCY_FLAG_DENY_OVERBUDGET, ID3D12Device3};
    let refused = || {
        PAGED[1].fetch_add(1, Ordering::Relaxed);
        false
    };
    let (Ok(pageable), Ok(device3)) = (resource.cast::<ID3D12Pageable>(), device.cast::<ID3D12Device3>()) else {
        return refused();
    };
    // Outside the lock: the driver may take time.
    let free = paging().free.pop();
    let fence = match free {
        Some(f) => f,
        // SAFETY: plain fence creation on a live device.
        None => match unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) } {
            Ok(fence) => PagingFence { fence, value: 0 },
            Err(_) => return refused(),
        },
    };
    let value = fence.value + 1;
    // SAFETY: a live pageable of `device`, never resident yet, and a fence of
    // ours that this paging alone signals.
    let asked =
        unsafe { device3.EnqueueMakeResident(D3D12_RESIDENCY_FLAG_DENY_OVERBUDGET, &[Some(pageable)], &fence.fence, value) };
    let mut p = paging();
    if let Err(e) = asked {
        p.free.push(fence);
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::Relaxed) {
            tracing::info!(error = %e, "residency: the paging queue refused a texture; made resident at once (said once)");
        }
        return refused();
    }
    p.pending.push(Paged { fence: PagingFence { fence: fence.fence, value }, waited: Vec::new() });
    PENDING.store(p.pending.len() as u64, Ordering::Release);
    drop(p);
    let n = PAGED[0].fetch_add(1, Ordering::Relaxed) + 1;
    if n == 1 || n.is_multiple_of(4096) {
        let [paged, refused, queue_waits, cpu_waits] = paged_counts();
        tracing::info!(paged, refused, queue_waits, cpu_waits, "residency: textures made resident in the background (CLANCY_ASYNC_RESIDENT)");
    }
    true
}

/// Drops the pages that are resident (their fences free again; a lost
/// device's are dropped).
fn prune(p: &mut Paging) {
    let mut i = 0;
    while i < p.pending.len() {
        // SAFETY: a plain query of a live fence (`u64::MAX` once the device is removed).
        let completed = unsafe { p.pending[i].fence.fence.GetCompletedValue() };
        if completed >= p.pending[i].fence.value {
            let done = p.pending.swap_remove(i);
            if completed != u64::MAX {
                p.free.push(done.fence);
            }
        } else {
            i += 1;
        }
    }
    PENDING.store(p.pending.len() as u64, Ordering::Release);
}

/// Before an `ExecuteCommandLists` on `queue`: the queue waits, on the card,
/// for every texture handed to the paging queue and not yet resident that it
/// has not waited for already. A wait the queue refuses is done here, on the
/// processor, until the texture is resident or the device is lost. Nothing
/// (an atomic load) while nothing is being paged.
#[inline]
pub(crate) fn gate(queue: &windows::Win32::Graphics::Direct3D12::ID3D12CommandQueue) {
    if PENDING.load(Ordering::Acquire) != 0 {
        gate_pending(queue);
    }
}

#[inline(never)]
fn gate_pending(queue: &windows::Win32::Graphics::Direct3D12::ID3D12CommandQueue) {
    let key = queue.as_raw() as usize;
    let mut on_cpu = Vec::new();
    {
        let mut p = paging();
        prune(&mut p);
        for e in p.pending.iter_mut().filter(|e| !e.waited.contains(&key)) {
            // SAFETY: a live queue and fence.
            match unsafe { queue.Wait(&e.fence.fence, e.fence.value) } {
                Ok(()) => {
                    e.waited.push(key);
                    PAGED[2].fetch_add(1, Ordering::Relaxed);
                }
                Err(_) => on_cpu.push((e.fence.fence.clone(), e.fence.value)),
            }
        }
    }
    for (fence, value) in on_cpu {
        PAGED[3].fetch_add(1, Ordering::Relaxed);
        // SAFETY: plain fence queries; `u64::MAX` once the device is removed.
        while unsafe { fence.GetCompletedValue() } < value {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

/// Textures paged in the background, refused, queue waits, processor waits.
fn paged_counts() -> [u64; 4] {
    PAGED.each_ref().map(|n| n.load(Ordering::Relaxed))
}

#[cfg(test)]
pub(crate) fn counts() -> [u64; 4] {
    [
        COUNTS[0].load(Ordering::Relaxed),
        COUNTS[1].load(Ordering::Relaxed),
        COUNTS[2].load(Ordering::Relaxed),
        COUNTS[3].load(Ordering::Relaxed),
    ]
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES,
        D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESIDENCY_PRIORITY_HIGH,
        D3D12_RESIDENCY_PRIORITY_LOW, D3D12_RESIDENCY_PRIORITY_MAXIMUM, D3D12_RESIDENCY_PRIORITY_MINIMUM,
        D3D12_RESIDENCY_PRIORITY_NORMAL, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, D3D12CreateDevice, ID3D12Device,
        ID3D12Heap, ID3D12Resource,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

    use super::{Priority, counts, flag_on, for_texture_flags, set_heap, set_resource};

    #[test]
    fn env_flag_defaults_on_and_respects_disable_values() {
        assert!(flag_on(None));
        assert!(flag_on(Some(OsStr::new(""))));
        assert!(flag_on(Some(OsStr::new("1"))));
        assert!(flag_on(Some(OsStr::new("on"))));
        assert!(flag_on(Some(OsStr::new("true"))));
        for off in ["0", "off", "OFF", "false", "FALSE", "no", "NO", " 0 ", "off\r\n", "\tfalse "] {
            assert!(!flag_on(Some(OsStr::new(off))), "{off:?} should disable residency priorities");
        }
    }

    #[test]
    fn the_alias_pool_switch_is_on_unless_turned_off() {
        // `alias_pool` reads CLANCY_RESIDENCY_ALIAS_POOL with `flag_on`: unset is on.
        assert!(flag_on(None));
        for on in ["", "1", "on", "ON", "true", "Yes", " 1 ", "on\r\n"] {
            assert!(flag_on(Some(OsStr::new(on))), "{on:?} should keep the alias pool's priority");
        }
        for off in ["0", "off", "OFF", "false", "no", " 0 ", "0\r\n"] {
            assert!(!flag_on(Some(OsStr::new(off))), "{off:?} should leave the alias pool's priority alone");
        }
    }

    #[test]
    fn priority_ordering_stays_within_d3d12_guaranteed_range() {
        let min = D3D12_RESIDENCY_PRIORITY_MINIMUM.0 as u32;
        let low = Priority::Low.raw().0 as u32;
        let normal = D3D12_RESIDENCY_PRIORITY_NORMAL.0 as u32;
        let elevated = Priority::Elevated.raw().0 as u32;
        let critical = Priority::Critical.raw().0 as u32;
        let max = D3D12_RESIDENCY_PRIORITY_MAXIMUM.0 as u32;

        assert_eq!(low, D3D12_RESIDENCY_PRIORITY_LOW.0 as u32);
        assert_eq!(critical, D3D12_RESIDENCY_PRIORITY_HIGH.0 as u32);
        assert!(min < low);
        assert!(low < normal);
        assert!(normal < elevated);
        assert!(elevated < critical);
        assert!(critical < max);
    }

    #[test]
    fn texture_flags_classify_targets_uavs_and_read_only_textures() {
        // Plain read-only / streamed texture -> untouched WDDM NORMAL.
        assert_eq!(for_texture_flags(0), None);
        // Deny-shader-resource (0x8) without RT/DS/UAV -> untouched NORMAL.
        assert_eq!(for_texture_flags(0x8), None);
        // Render target, depth-stencil, or combined with UAV -> Critical.
        assert_eq!(for_texture_flags(0x1), Some(Priority::Critical));
        assert_eq!(for_texture_flags(0x2), Some(Priority::Critical));
        assert_eq!(for_texture_flags(0x1 | 0x4), Some(Priority::Critical));
        assert_eq!(for_texture_flags(0x2 | 0x4), Some(Priority::Critical));
        // Compute UAV-only texture -> Elevated.
        assert_eq!(for_texture_flags(0x4), Some(Priority::Elevated));
    }

    /// Only read-only textures are paged in the background, and only with the switch.
    #[test]
    fn read_only_textures_page_in_the_background_with_the_switch() {
        use super::pages_in_background;
        assert!(pages_in_background(0, true));
        assert!(pages_in_background(0x8, true));
        assert!(!pages_in_background(0, false));
        for flags in [0x1, 0x2, 0x4, 0x1 | 0x4, 0x2 | 0x8] {
            assert!(!pages_in_background(flags, true), "{flags:#x}");
        }
    }

    /// A texture made not resident is handed to the paging queue, a queue waits for it
    /// before its next submission, and it is resident once the fence is met.
    #[test]
    #[ignore = "requires a D3D12 device"]
    fn a_paged_texture_is_waited_for_by_the_next_submission_on_hardware() {
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_QUEUE_DESC, D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT,
            D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_TEXTURE_LAYOUT_UNKNOWN, ID3D12CommandQueue,
        };
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.expect("D3D12CreateDevice failed");
        let device = device.expect("D3D12 device missing");
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut texture: Option<ID3D12Resource> = None;
        // SAFETY: plain committed texture creation.
        unsafe {
            device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut texture,
            )
        }
        .expect("not resident texture");
        let texture = texture.unwrap();
        assert!(super::enqueue(&device, &texture), "the paging queue takes it");
        // SAFETY: plain queue creation.
        let queue: ID3D12CommandQueue = unsafe {
            device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
        }
        .unwrap();
        super::gate(&queue);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let mut p = super::paging();
            super::prune(&mut p);
            if p.pending.is_empty() {
                break;
            }
            drop(p);
            assert!(std::time::Instant::now() < deadline, "paged in within 5 s");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(super::paged_counts()[2] >= 1, "the queue waited for it");
    }

    #[test]
    #[ignore = "requires a D3D12 device"]
    fn set_residency_priority_succeeds_for_all_tiers_on_hardware() {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }
            .expect("D3D12CreateDevice failed");
        let device = device.expect("D3D12 device missing");

        let before = counts();

        // 1. Committed DEFAULT UAV buffer -> Elevated.
        let default_heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let uav_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: 65536,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut uav_buf: Option<ID3D12Resource> = None;
        // SAFETY: plain committed buffer creation.
        unsafe {
            device.CreateCommittedResource(
                &default_heap,
                D3D12_HEAP_FLAG_NONE,
                &uav_desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut uav_buf,
            )
        }
        .expect("CreateCommittedResource (default) failed");
        set_resource(&device, uav_buf.as_ref().unwrap(), Priority::Elevated);

        // 2. Committed UPLOAD buffer -> Low.
        let upload_heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let upload_desc = D3D12_RESOURCE_DESC { Flags: Default::default(), ..uav_desc };
        let mut upload_buf: Option<ID3D12Resource> = None;
        // SAFETY: plain committed upload buffer creation.
        unsafe {
            device.CreateCommittedResource(
                &upload_heap,
                D3D12_HEAP_FLAG_NONE,
                &upload_desc,
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut upload_buf,
            )
        }
        .expect("CreateCommittedResource (upload) failed");
        set_resource(&device, upload_buf.as_ref().unwrap(), Priority::Low);

        // 3. Card ID3D12Heap -> Critical.
        let heap_desc = D3D12_HEAP_DESC {
            SizeInBytes: 65536,
            Properties: default_heap,
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
        };
        let mut card_heap: Option<ID3D12Heap> = None;
        // SAFETY: plain heap creation.
        unsafe { device.CreateHeap(&heap_desc, &mut card_heap) }.expect("CreateHeap failed");
        set_heap(&device, card_heap.as_ref().unwrap(), Priority::Critical);

        let after = counts();
        assert_eq!(after[0] - before[0], 1, "Critical heap priority should succeed");
        assert_eq!(after[1] - before[1], 1, "Elevated resource priority should succeed");
        assert_eq!(after[2] - before[2], 1, "Low resource priority should succeed");
        assert_eq!(after[3] - before[3], 0, "no SetResidencyPriority errors expected");
    }
}

#[cfg(test)]
mod view_heap_tests {
    use super::view_heaps_for;
    use std::ffi::OsStr;

    #[test]
    fn the_view_heaps_switch_is_read_only_to_be_refused() {
        assert!(!view_heaps_for(None));
        for off in ["", "0", "off", "no", "junk"] {
            assert!(!view_heaps_for(Some(OsStr::new(off))), "{off:?}");
        }
        for on in ["1", "on", " TRUE ", "yes"] {
            assert!(view_heaps_for(Some(OsStr::new(on))), "{on:?}");
        }
    }

    /// Why the switch is refused: a residency priority given to a shader-visible descriptor heap
    /// removes the device, where an `ID3D12Heap`'s keeps it.
    #[test]
    #[ignore = "requires a D3D12 device (WARP)"]
    fn a_descriptor_heaps_residency_priority_removes_the_device_on_warp() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_DESCRIPTOR_HEAP_DESC, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT,
            D3D12_RESIDENCY_PRIORITY_HIGH, D3D12CreateDevice, ID3D12DescriptorHeap, ID3D12Device, ID3D12Device1, ID3D12Heap,
            ID3D12Pageable,
        };
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
        use windows::core::Interface;
        let warp_device = || -> ID3D12Device {
            // SAFETY: plain factory, adapter and device creation.
            let adapter: IDXGIAdapter = unsafe { CreateDXGIFactory1::<IDXGIFactory4>().expect("factory").EnumWarpAdapter() }.expect("WARP");
            let mut device: Option<ID3D12Device> = None;
            unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) }.expect("device");
            device.expect("device")
        };
        let set_high = |device: &ID3D12Device, pageable: ID3D12Pageable| {
            let device1: ID3D12Device1 = device.cast().expect("ID3D12Device1");
            let objects = [Some(pageable)];
            let priorities = [D3D12_RESIDENCY_PRIORITY_HIGH];
            // SAFETY: one live pageable of `device` and its priority.
            let set = unsafe { device1.SetResidencyPriority(1, objects.as_ptr(), priorities.as_ptr()) };
            // SAFETY: a plain query.
            let removed = unsafe { device.GetDeviceRemovedReason() };
            (set, removed)
        };
        // A card heap: the priority is taken, the device stays.
        let device = warp_device();
        let mut heap: Option<ID3D12Heap> = None;
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: 65536,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
        };
        // SAFETY: plain heap creation.
        unsafe { device.CreateHeap(&desc, &mut heap) }.expect("heap");
        let (set, removed) = set_high(&device, heap.expect("heap").cast().expect("pageable"));
        assert!(set.is_ok() && removed.is_ok(), "a heap's priority: {set:?}, removed {removed:?}");
        // A shader-visible view heap, as the layer's host heap is made: the device is removed.
        let device = warp_device();
        // SAFETY: plain descriptor heap creation.
        let views: ID3D12DescriptorHeap = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 4096,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
        }
        .expect("view heap");
        let (set, removed) = set_high(&device, views.cast().expect("pageable"));
        eprintln!("a view heap's priority: {set:?}, removed {removed:?}");
        assert!(set.is_err() || removed.is_err(), "a view heap's priority left the device as it was");
    }
}
