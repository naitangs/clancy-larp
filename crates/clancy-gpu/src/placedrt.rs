//! Render targets placed in a heap of their own instead of committed
//! (`CLANCY_PLACED_RT`; by default on an RTX 50 only, [`enabled`]).
//!
//! On NVIDIA's driver a committed 2D render target of one sample in one of
//! [`FORMATS`] was measured to take three times its
//! `GetResourceAllocationInfo` size of the card's memory, and its heap's
//! size when placed at offset 0 of a heap of that size; why is not known.
//! An RTX 5070 Ti had creations of 256-byte objects refused for want of
//! memory with the card at 9.8 of 15.2 GB, then a DEVICE_RESET (#1216).
//! With the switch on, `crate::resource`'s `host_texture` makes such a texture
//! with [`make`] where it would make it committed (never one placed in the
//! alias pool's heap): the same description, layout, clear value and
//! castable list, in a heap of its own that the texture holds, so that the
//! heap goes when the texture does, through the same retirement as a
//! committed one. D3D12 asks that a placed render target be initialised
//! before any other use: it is discarded and cleared to 0 (the bytes a
//! committed one starts with) on a queue of this module's own, waited for.
//! A step refused: warned once, counted, made committed as before.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, HANDLE};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    DXGI_FORMAT_R10G10B10A2_UNORM,
};
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED;
use windows::core::Interface;

/// Whether render targets are placed in a heap of their own: `CLANCY_PLACED_RT`
/// where it is set (`1` on any card, `0` off), else on an RTX 50 (Blackwell,
/// by the card's own vendor id, native Windows) and off on every other card.
/// RTX 50 cards lost the device in their first minutes, and an RTX 5060 of
/// 8 GB had its memory outside the pools grow past its budget by the 8th
/// minute. Decided once the host is made, and said once with why.
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    if let Some(&on) = ON.get() {
        return on;
    }
    let asked = asked();
    // Before the host is made the card is not known: answered without being kept.
    let Some(host) = crate::host::host_if_initialized() else {
        return asked.unwrap_or(false);
    };
    *ON.get_or_init(|| {
        let (on, why) = decide(asked, host.is_nvidia_blackwell());
        tracing::info!(
            on,
            why,
            "render targets (2D, one sample, R8G8B8A8_UNORM, _SRGB, B8G8R8A8_UNORM, R10G10B10A2_UNORM) placed in a \
             heap of their own instead of committed (CLANCY_PLACED_RT)"
        );
        on
    })
}

/// `CLANCY_PLACED_RT` as set: `None` unset or empty, else the switch's word.
fn asked() -> Option<bool> {
    let set = std::env::var_os("CLANCY_PLACED_RT").is_some_and(|v| !v.to_string_lossy().trim().is_empty());
    set.then(|| clancy_core::switch::on("CLANCY_PLACED_RT"))
}

/// On or off, and why: `asked` the switch as set (`None`: unset), `blackwell`
/// whether the card is an RTX 50.
fn decide(asked: Option<bool>, blackwell: bool) -> (bool, &'static str) {
    match asked {
        Some(on) => (on, "CLANCY_PLACED_RT set"),
        None if blackwell => (true, "an RTX 50: on unless CLANCY_PLACED_RT=0"),
        None => (false, "not an RTX 50: off unless CLANCY_PLACED_RT=1"),
    }
}

/// The formats of the measurement.
const FORMATS: [DXGI_FORMAT; 4] =
    [DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM];

/// Whether a texture of host description `d` is placed ([`make`]) instead
/// of committed: 2D, one sample, a render target, in one of [`FORMATS`].
pub(crate) fn eligible(d: &D3D12_RESOURCE_DESC) -> bool {
    d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && d.SampleDesc.Count == 1
        && d.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0 != 0
        && FORMATS.contains(&d.Format)
}

/// The size and alignment of the heap of a texture of allocation size and
/// alignment `plain` and, where known, those made castable: the larger of
/// each, the alignment at least a heap's 64 KiB, the size a multiple of it.
fn heap_size(plain: (u64, u64), castable: Option<(u64, u64)>) -> (u64, u64) {
    let (size, alignment) = castable.map_or(plain, |c| (plain.0.max(c.0), plain.1.max(c.1)));
    let alignment = alignment.max(64 << 10);
    (size.next_multiple_of(alignment), alignment)
}

/// Whether a direct queue may take a texture to `layout`: the common and
/// generic layouts (0 to 11) and the direct queue's own (18 to 23).
fn direct_layout(layout: u32) -> bool {
    matches!(layout, 0..=11 | 18..=23)
}

/// The mip levels of a texture of `d` (0 in the description: all).
fn mips(d: &D3D12_RESOURCE_DESC) -> u32 {
    match d.MipLevels {
        0 => 64 - d.Width.max(u64::from(d.Height)).max(1).leading_zeros(),
        n => u32::from(n),
    }
}

/// Textures placed, their heaps' bytes and those made committed after a
/// refusal, since the start; the initialisations' microseconds, in all and
/// the longest.
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
const PLACED: usize = 0;
const BYTES: usize = 1;
const REFUSED: usize = 2;
const INIT_US: usize = 3;
const INIT_US_MAX: usize = 4;

/// A texture [`make`] placed, and its heap, which the texture holds: the
/// caller counts the heap and sets its residency priority.
pub(crate) struct Placed {
    pub(crate) texture: ID3D12Resource,
    pub(crate) heap: ID3D12Heap,
}

type Refused = (&'static str, windows::core::Error);

/// The texture of host description `plain` ([`eligible`]; `desc1`: the
/// same) in host layout `layout`, with clear value `clear` and castable to
/// `casts`, as `host_texture` would make it committed, placed at offset 0
/// of a heap of its own and initialised. `None`: a step was refused (warned
/// once, counted) and nothing is left made; the caller makes it committed.
pub(crate) fn make(
    host: &crate::host::Host,
    device: &ID3D12Device10,
    plain: &D3D12_RESOURCE_DESC,
    desc1: &D3D12_RESOURCE_DESC1,
    layout: u32,
    clear: Option<*const D3D12_CLEAR_VALUE>,
    casts: &[u32],
) -> Option<Placed> {
    let made = if ready(&host.device) {
        let castable = crate::poolheap::castable_info(host, plain, casts);
        place(device, plain, desc1, layout, clear, casts, castable)
            .and_then(|p| init(&host.device, &p.texture, layout).map(|()| p))
    } else {
        Err(("the initialising queue", E_FAIL.into()))
    };
    match made {
        Ok(p) => {
            COUNTS[PLACED].fetch_add(1, Relaxed);
            // SAFETY: a plain query of a live heap.
            COUNTS[BYTES].fetch_add(unsafe { p.heap.GetDesc() }.SizeInBytes, Relaxed);
            crate::host::name(&p.heap, || {
                format!("heap of texture {}x{} f{} flags {:#x}", plain.Width, plain.Height, plain.Format.0, plain.Flags.0)
            });
            Some(p)
        }
        Err((step, error)) => {
            COUNTS[REFUSED].fetch_add(1, Relaxed);
            crate::host::note_out_of_memory(&error, "a render target's heap of its own");
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(
                    step, %error, desc = ?plain, layout,
                    "a render target could not be placed in a heap of its own: committed instead (CLANCY_PLACED_RT; \
                     said once, counted)"
                );
            });
            None
        }
    }
}

/// [`make`]'s texture and heap, not initialised; `castable`: the size and
/// alignment of the texture made castable, where known.
fn place(
    device: &ID3D12Device10,
    plain: &D3D12_RESOURCE_DESC,
    desc1: &D3D12_RESOURCE_DESC1,
    layout: u32,
    clear: Option<*const D3D12_CLEAR_VALUE>,
    casts: &[u32],
    castable: Option<(u64, u64)>,
) -> Result<Placed, Refused> {
    let refused = |step| move |e| (step, e);
    if !direct_layout(layout) {
        return Err(("layout", E_INVALIDARG.into()));
    }
    // SAFETY: a plain query on a live device.
    let info = unsafe { device.GetResourceAllocationInfo(0, &[*plain]) };
    if info.SizeInBytes == u64::MAX || info.Alignment == 0 {
        return Err(("GetResourceAllocationInfo", E_INVALIDARG.into()));
    }
    let (size, alignment) = heap_size((info.SizeInBytes, info.Alignment), castable);
    // DEFAULT, not CREATE_NOT_ZEROED: as a committed texture's heap.
    let heap_desc = D3D12_HEAP_DESC {
        SizeInBytes: size,
        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
        Alignment: alignment,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    unsafe { device.CreateHeap(&heap_desc, &mut heap) }.map_err(refused("CreateHeap"))?;
    let heap = heap.ok_or(("CreateHeap", E_FAIL.into()))?;
    let formats: Vec<DXGI_FORMAT> = casts.iter().map(|&f| DXGI_FORMAT(f as i32)).collect();
    let mut texture: Option<ID3D12Resource> = None;
    // SAFETY: a live heap of the size the device gives the description (and
    // its castable list) at offset 0; the description, clear value and
    // formats as the committed creation is given them.
    unsafe {
        device.CreatePlacedResource2(
            &heap,
            0,
            desc1,
            D3D12_BARRIER_LAYOUT(layout as i32),
            clear,
            (!formats.is_empty()).then_some(formats.as_slice()),
            &mut texture,
        )
    }
    .map_err(refused("CreatePlacedResource2"))?;
    let texture = texture.ok_or(("CreatePlacedResource2", E_FAIL.into()))?;
    // The texture holds its heap: the host releases its reference when it
    // destroys the texture, so the heap goes with it, after the same
    // retirement as a committed texture.
    // {6C2F43D1-9A57-4E0B-B3C8-2D7E91A04F65}
    const HOLD: windows::core::GUID = windows::core::GUID::from_u128(0x6c2f_43d1_9a57_4e0b_b3c8_2d7e_91a0_4f65);
    // SAFETY: a plain call on a live object.
    unsafe { texture.SetPrivateDataInterface(&HOLD, &heap) }.map_err(refused("SetPrivateDataInterface"))?;
    Ok(Placed { texture, heap })
}

/// The RTV slots of [`Init`]: one per mip level (15 at most).
const RTV_SLOTS: u32 = 16;

/// What initialises placed textures: a direct queue, list and fence of its
/// own, and a CPU heap of render target views. Used under [`INIT`]'s lock.
struct Init {
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList7,
    fence: ID3D12Fence,
    value: u64,
    rtv: ID3D12DescriptorHeap,
    step: usize,
    /// Something failed (recording, closing, sending or waiting): nothing is
    /// recorded again, and every later texture is made committed.
    broken: bool,
    /// A list was sent and not seen finished: its allocator, and what it
    /// names, may still be read by the card, so they are never reset or freed.
    in_flight: bool,
}

// SAFETY: D3D12 objects are free-threaded; the list and its allocator are
// used by one thread at a time ([`INIT`]'s lock).
unsafe impl Send for Init {}

impl Init {
    fn new(device: &ID3D12Device) -> windows::core::Result<Init> {
        let direct = D3D12_COMMAND_LIST_TYPE_DIRECT;
        let rtv = D3D12_DESCRIPTOR_HEAP_TYPE_RTV;
        // SAFETY: plain creations on a live device.
        let mut init = unsafe {
            let queue_desc = D3D12_COMMAND_QUEUE_DESC { Type: direct, ..Default::default() };
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(direct)?;
            let list: ID3D12GraphicsCommandList7 = device.CreateCommandList(0, direct, &allocator, None::<&ID3D12PipelineState>)?;
            list.Close()?;
            let rtv_desc = D3D12_DESCRIPTOR_HEAP_DESC { Type: rtv, NumDescriptors: RTV_SLOTS, ..Default::default() };
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&queue_desc)?;
            crate::host::name(&queue, || "placed render targets' initialising queue".to_owned());
            Init {
                queue,
                allocator,
                list,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                value: 0,
                rtv: device.CreateDescriptorHeap(&rtv_desc)?,
                step: device.GetDescriptorHandleIncrementSize(rtv) as usize,
                broken: false,
                in_flight: false,
            }
        };
        // An empty submission first: the first texture's does not also pay
        // for the list's first memory.
        if let Err(e) = init.submit(|_| ()) {
            if init.in_flight {
                // Possibly still running: kept, never freed.
                std::mem::forget(init);
            }
            return Err(e);
        }
        Ok(init)
    }

    /// Records with `record`, sends, and waits for the card to finish it.
    fn submit(&mut self, record: impl FnOnce(&ID3D12GraphicsCommandList7)) -> windows::core::Result<()> {
        if self.broken {
            return Err(E_FAIL.into());
        }
        // The allocator is reset only once the fence shows the last list
        // sent on it finished.
        if let Err(e) = self.finished() {
            self.broken = true;
            self.in_flight = true;
            return Err(e);
        }
        // SAFETY: the allocator's last list finished (checked just above);
        // our list, queue and fence.
        unsafe {
            // Recorded and closed, not sent: on a failure nothing is in
            // flight, but the list's state is unknown, so it is not used again.
            let recorded = (|| -> windows::core::Result<ID3D12CommandList> {
                self.allocator.Reset()?;
                self.list.Reset(&self.allocator, None::<&ID3D12PipelineState>)?;
                record(&self.list);
                self.list.Close()?;
                self.list.cast()
            })();
            let list = match recorded {
                Ok(list) => list,
                Err(e) => {
                    self.broken = true;
                    return Err(e);
                }
            };
            self.queue.ExecuteCommandLists(&[Some(list)]);
            self.value += 1;
            // A null event: returns once the fence has the value (a removed
            // device reports u64::MAX).
            let waited = self
                .queue
                .Signal(&self.fence, self.value)
                .and_then(|()| self.fence.SetEventOnCompletion(self.value, HANDLE::default()))
                .and_then(|()| self.finished());
            if waited.is_err() {
                self.broken = true;
                self.in_flight = true;
            }
            waited
        }
    }

    /// `Ok` when the fence has reached the value of the last list sent: an
    /// error for a removed device (`u64::MAX`) or a value short of it.
    fn finished(&self) -> windows::core::Result<()> {
        // SAFETY: a plain query of our fence.
        match unsafe { self.fence.GetCompletedValue() } {
            u64::MAX => Err(DXGI_ERROR_DEVICE_REMOVED.into()),
            v if v < self.value => Err(E_FAIL.into()),
            _ => Ok(()),
        }
    }

    /// Initialises `texture`, just placed and not yet used, as D3D12 asks of
    /// a placed render target before any other operation: a barrier from
    /// UNDEFINED to RENDER_TARGET with the discard flag, a clear of every
    /// subresource to 0, and a barrier to `layout`, the one it was made in.
    /// Waited for: ready ahead of anything any queue is sent afterwards.
    fn run(&mut self, device: &ID3D12Device, texture: &ID3D12Resource, layout: u32) -> windows::core::Result<()> {
        if self.broken {
            return Err(E_FAIL.into());
        }
        // SAFETY: a live texture.
        let d = unsafe { texture.GetDesc() };
        let mips = mips(&d);
        if mips > RTV_SLOTS {
            return Err(E_INVALIDARG.into());
        }
        // SAFETY: a plain query of our heap.
        let start = unsafe { self.rtv.GetCPUDescriptorHandleForHeapStart() }.ptr;
        let step = self.step;
        let slot = |m: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + m as usize * step };
        for m in 0..mips {
            let view = D3D12_RENDER_TARGET_VIEW_DESC {
                Format: d.Format,
                ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2DARRAY,
                Anonymous: D3D12_RENDER_TARGET_VIEW_DESC_0 {
                    Texture2DArray: D3D12_TEX2D_ARRAY_RTV {
                        MipSlice: m,
                        ArraySize: u32::from(d.DepthOrArraySize),
                        ..Default::default()
                    },
                },
            };
            // SAFETY: a view of one mip level (all slices) of a live texture
            // in its own format, in a slot of our heap.
            unsafe { device.CreateRenderTargetView(texture, Some(&view), slot(m)) };
        }
        let target = D3D12_BARRIER_LAYOUT_RENDER_TARGET;
        let none = (D3D12_BARRIER_SYNC_NONE, D3D12_BARRIER_ACCESS_NO_ACCESS);
        let rt = (D3D12_BARRIER_SYNC_RENDER_TARGET, D3D12_BARRIER_ACCESS_RENDER_TARGET);
        let barrier = |before: (_, _, _), after: (_, _, _), flags| D3D12_TEXTURE_BARRIER {
            SyncBefore: before.0,
            SyncAfter: after.0,
            AccessBefore: before.1,
            AccessAfter: after.1,
            LayoutBefore: before.2,
            LayoutAfter: after.2,
            // SAFETY: borrowed, no reference taken: `texture` outlives the
            // recording and the wait for it.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            // Every subresource.
            Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
            Flags: flags,
        };
        let barriers = [
            barrier((none.0, none.1, D3D12_BARRIER_LAYOUT_UNDEFINED), (rt.0, rt.1, target), D3D12_TEXTURE_BARRIER_FLAG_DISCARD),
            barrier((rt.0, rt.1, target), (none.0, none.1, D3D12_BARRIER_LAYOUT(layout as i32)), Default::default()),
        ];
        let group = |b: &D3D12_TEXTURE_BARRIER| D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: b },
        };
        let done = self.submit(|list| {
            // SAFETY: barriers of a live texture, views in our heap.
            unsafe {
                list.Barrier(&[group(&barriers[0])]);
                for m in 0..mips {
                    list.ClearRenderTargetView(slot(m), &[0.0; 4], None);
                }
                if layout != target.0 as u32 {
                    list.Barrier(&[group(&barriers[1])]);
                }
            }
        });
        if done.is_err() && self.in_flight {
            // The list may still write the texture: it (and the heap it
            // holds) is kept for good, never freed under the card.
            std::mem::forget(texture.clone());
        }
        done
    }
}

/// The [`Init`] of the host's device, made at the first placed texture;
/// `Err` when it could not be.
static INIT: Mutex<Option<Result<Init, ()>>> = Mutex::new(None);

/// Whether the host's [`Init`] is there (made at the first call) and
/// usable: nothing is placed otherwise.
fn ready(device: &ID3D12Device) -> bool {
    let mut g = INIT.lock().unwrap_or_else(|e| e.into_inner());
    let init = g.get_or_insert_with(|| {
        Init::new(device).map_err(|e| tracing::warn!(error = %e, "no queue to initialise placed render targets"))
    });
    init.as_ref().is_ok_and(|i| !i.broken)
}

/// [`Init::run`] on the host's [`Init`] ([`ready`]), timed from asking for it.
fn init(device: &ID3D12Device, texture: &ID3D12Resource, layout: u32) -> Result<(), Refused> {
    let began = Instant::now();
    let mut g = INIT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(Ok(init)) = g.as_mut() else {
        return Err(("the initialising queue", E_FAIL.into()));
    };
    let done = init.run(device, texture, layout).map_err(|e| ("initialisation", e));
    drop(g);
    let us = began.elapsed().as_micros() as u64;
    COUNTS[INIT_US].fetch_add(us, Relaxed);
    COUNTS[INIT_US_MAX].fetch_max(us, Relaxed);
    done
}

/// Once a second: with the switch on, what was placed, when it changed, at
/// most once a minute.
pub(crate) fn second() {
    static SAID: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
    if !enabled() {
        return;
    }
    let [placed, bytes, refused, us, us_max] = COUNTS.each_ref().map(|c| c.load(Relaxed));
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    let seen = placed + refused;
    if seen == 0 || said.is_some_and(|(at, n)| n == seen || at.elapsed().as_secs() < 60) {
        return;
    }
    *said = Some((Instant::now(), seen));
    tracing::info!(
        "render targets placed in a heap of their own since the start (CLANCY_PLACED_RT): {placed}, {} MB; made \
         committed after a refusal: {refused}; their initialisation {} ms in all, the longest {} ms",
        bytes >> 20,
        us / 1000,
        us_max / 1000,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_R8G8B8A8_TYPELESS, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
    };

    fn target(format: DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS, w: u64, h: u32) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: w,
            Height: h,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: flags,
            ..Default::default()
        }
    }

    #[test]
    fn on_by_default_for_an_rtx_50_only_and_the_switch_wins() {
        assert!(decide(None, true).0);
        assert!(!decide(None, false).0);
        assert!(!decide(Some(false), true).0);
        assert!(decide(Some(true), false).0);
    }

    #[test]
    fn only_single_sample_2d_targets_of_the_four_formats_are_eligible() {
        let rt = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        let uav = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        for format in FORMATS {
            assert!(eligible(&target(format, rt, 3840, 2160)), "{format:?}");
            assert!(eligible(&target(format, rt | uav, 3840, 2160)), "{format:?} with UAV");
            assert!(!eligible(&target(format, uav, 3840, 2160)), "{format:?} not a target");
            let mut d = target(format, rt, 3840, 2160);
            d.SampleDesc.Count = 4;
            assert!(!eligible(&d), "{format:?} with 4 samples");
            d = target(format, rt, 3840, 2160);
            d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE3D;
            assert!(!eligible(&d), "{format:?} 3D");
        }
        for format in [DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R8G8B8A8_TYPELESS] {
            assert!(!eligible(&target(format, rt, 3840, 2160)), "{format:?}");
        }
        assert!(!eligible(&target(DXGI_FORMAT_D32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, 3840, 2160)));
    }

    #[test]
    fn heap_size_is_the_larger_size_on_the_larger_alignment_at_least_64_kib() {
        let k64 = 64 << 10;
        assert_eq!(heap_size((33_423_360, k64), None), (33_423_360, k64));
        assert_eq!(heap_size((33_423_360, k64), Some((33_488_896, k64))), (33_488_896, k64));
        assert_eq!(heap_size((33_423_360, k64), Some((k64, k64))), (33_423_360, k64));
        assert_eq!(heap_size((100_000, 4096), None), (131_072, k64));
        assert_eq!(heap_size((131_072, k64), Some((131_072, 4 << 20))), (4 << 20, 4 << 20));
    }

    #[test]
    fn direct_layouts_and_mip_counts() {
        assert!((0..=11).chain(18..=23).all(direct_layout));
        assert!(!(12..=17).chain([24, 30, 31, D3D12_BARRIER_LAYOUT_UNDEFINED.0 as u32]).any(direct_layout));
        let mut d = target(DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, 3840, 2160);
        assert_eq!(mips(&d), 1);
        d.MipLevels = 0;
        assert_eq!(mips(&d), 12);
        (d.Width, d.Height) = (1, 1);
        assert_eq!(mips(&d), 1);
    }

    /// On WARP, which every Windows has: a target is placed at offset 0 of a
    /// heap of its own of the size the device gives, in the layouts it is
    /// made in, and initialised on the module's queue.
    #[test]
    fn a_target_is_placed_in_a_heap_of_its_own_and_initialised_on_warp() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
        // SAFETY: plain DXGI and D3D12 creations and queries.
        let device = unsafe {
            let Ok(adapter) = CreateDXGIFactory1::<IDXGIFactory4>().and_then(|f| f.EnumWarpAdapter::<IDXGIAdapter>()) else {
                eprintln!("no WARP adapter: skipped");
                return;
            };
            let mut device: Option<ID3D12Device> = None;
            if D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).is_err() {
                eprintln!("no WARP device: skipped");
                return;
            }
            device.expect("device")
        };
        let Ok(device10) = device.cast::<ID3D12Device10>() else {
            eprintln!("no ID3D12Device10 on WARP: skipped");
            return;
        };
        let mut init = Init::new(&device).expect("the initialising queue");
        let d = target(DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, 1920, 1080);
        let desc1 = D3D12_RESOURCE_DESC1 {
            Dimension: d.Dimension,
            Width: d.Width,
            Height: d.Height,
            DepthOrArraySize: d.DepthOrArraySize,
            MipLevels: d.MipLevels,
            Format: d.Format,
            SampleDesc: d.SampleDesc,
            Flags: d.Flags,
            ..Default::default()
        };
        for layout in [D3D12_BARRIER_LAYOUT_COMMON, D3D12_BARRIER_LAYOUT_RENDER_TARGET] {
            let layout = layout.0 as u32;
            let p = place(&device10, &d, &desc1, layout, None, &[], None).expect("placed");
            // SAFETY: plain queries.
            let (size, heap_size) = unsafe { (device.GetResourceAllocationInfo(0, &[d]).SizeInBytes, p.heap.GetDesc().SizeInBytes) };
            assert_eq!(heap_size, size.next_multiple_of(64 << 10));
            init.run(&device, &p.texture, layout).expect("initialised");
            assert!(!init.broken && !init.in_flight);
            drop(p);
        }
    }
}
