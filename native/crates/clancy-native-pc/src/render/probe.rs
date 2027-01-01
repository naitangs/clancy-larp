//! Which of our memory lies outside the card (`CLANCY_NATIVE_PROBE=1`; for tests only: `docs/PC_RENDER.md`).
//!
//! Windows says how much it has moved out ([`super::strayed`]) and never what. The card itself knows: it reads what lies in the PC's memory over the bus, many
//! times slower. So a queue of our own reads a stretch of every piece of memory there is, with the time beside it, and the log says which were slow.
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;

use crate::d3d::err;

const EVERY: Duration = Duration::from_secs(5);
/// Read of each, at its beginning, its middle and its end.
const STRETCH: u64 = 1 << 20;
const MANY: usize = 8192;
const ACROSS: u32 = 1024;

/// A piece of memory: a heap, or a buffer with memory of its own.
enum What {
    Heap(ID3D12Heap, Option<ID3D12Resource>),
    Buffer(ID3D12Resource),
    Picture(ID3D12Resource),
}

struct Piece {
    kind: &'static str,
    bytes: u64,
    what: What,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Piece {}

static ALL: Mutex<Vec<Piece>> = Mutex::new(Vec::new());

pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("CLANCY_NATIVE_PROBE").is_ok_and(|v| v.trim() == "1"))
}

/// `CLANCY_NATIVE_AWAY=<kind>[/n],...`: memory of this kind (each n-th piece of it) is made beside the card, as if Windows had moved it out. To find out
/// what the card is slow with then.
pub(super) fn away(kind: &str, bytes: u64) -> bool {
    static KINDS: OnceLock<Vec<(String, u64, std::sync::atomic::AtomicU64)>> = OnceLock::new();
    let kinds = KINDS.get_or_init(|| {
        let said = std::env::var("CLANCY_NATIVE_AWAY").unwrap_or_default();
        let one = |k: &str| {
            let (kind, n) = k.trim().split_once('/').unwrap_or((k.trim(), "1"));
            (!kind.is_empty()).then(|| (kind.to_owned(), n.parse().unwrap_or(1).max(1), Default::default()))
        };
        said.split(',').filter_map(one).collect()
    });
    let its = kinds.iter().find(|k| k.0 == kind).is_some_and(|k| k.2.fetch_add(1, Relaxed).is_multiple_of(k.1));
    if its {
        tracing::info!("PC renderer: probe: {} KiB of {kind} are made beside the card", bytes >> 10);
    }
    its
}

/// `CLANCY_NATIVE_CROWD=<MiB>,<from>,<to>,<MiB>[,<at>,<MiB>]`: between these two seconds from now this process holds so much of the card's memory for nothing, above all
/// that the game has, and the next number of it from then on, or until the last second. To have Windows move out what it moves out on the players' full cards.
pub(super) fn crowds(device: &ID3D12Device) {
    let Ok(said) = std::env::var("CLANCY_NATIVE_CROWD") else { return };
    let all: Vec<u64> = said.split(',').filter_map(|n| n.trim().parse().ok()).collect();
    let Some(&[most, from, to, after]) = all.first_chunk::<4>() else { return };
    let last = all.get(4..6).map(<[u64]>::to_vec);
    struct Moved(ID3D12Device);
    // SAFETY: D3D12 objects are free-threaded.
    unsafe impl Send for Moved {}
    let device = Moved(device.clone());
    let _ = std::thread::Builder::new().name("pc-crowd".into()).spawn(move || {
        let device = device;
        let piece = || {
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut made: Option<ID3D12Resource> = None;
            let desc = super::space::buffer_desc(128 << 20, D3D12_RESOURCE_FLAG_NONE);
            // SAFETY: a plain creation.
            let _ = unsafe { device.0.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made) };
            made.inspect(|m| super::card::stays_whole(&device.0, m))
        };
        std::thread::sleep(Duration::from_secs(from));
        let mut held: Vec<ID3D12Resource> = (0..most / 128).filter_map(|_| piece()).collect();
        tracing::info!("PC renderer: probe: {} MiB of the card are held for nothing", held.len() * 128);
        std::thread::sleep(Duration::from_secs(to.saturating_sub(from)));
        held.truncate((after / 128) as usize);
        tracing::info!("PC renderer: probe: {} MiB of the card are held for nothing from now on", held.len() * 128);
        if let Some(&[at, left]) = last.as_deref() {
            std::thread::sleep(Duration::from_secs(at.saturating_sub(to)));
            held.truncate((left / 128) as usize);
            tracing::info!("PC renderer: probe: {} MiB of the card are held for nothing until the end", held.len() * 128);
        }
        std::mem::forget(held);
    });
}

/// The same of a picture with memory of its own. (Read while others may draw into it: only the time counts.)
pub(super) fn picture(device: &ID3D12Device, picture: &ID3D12Resource, bytes: u64) {
    // SAFETY: a plain question.
    if on() && bytes >= 4 << 20 && unsafe { picture.GetDesc() }.SampleDesc.Count == 1 {
        // SAFETY: as above.
        let flags = unsafe { picture.GetDesc() }.Flags;
        let kind = if flags.contains(D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL) {
            "depths"
        } else if flags.contains(D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET) {
            "targets"
        } else {
            "written"
        };
        add(device, Piece { kind, bytes, what: What::Picture(picture.clone()) });
    }
}

/// This heap of the card's is one of those looked at.
pub(super) fn heap(device: &ID3D12Device, kind: &'static str, heap: &ID3D12Heap) {
    if on() {
        // SAFETY: a plain question.
        let bytes = unsafe { heap.GetDesc() }.SizeInBytes;
        add(device, Piece { kind, bytes, what: What::Heap(heap.clone(), None) });
    }
}

/// The same of a buffer with memory of its own.
pub(super) fn buffer(device: &ID3D12Device, kind: &'static str, buffer: &ID3D12Resource) {
    if on() {
        // SAFETY: a plain question.
        let bytes = unsafe { buffer.GetDesc() }.Width;
        add(device, Piece { kind, bytes, what: What::Buffer(buffer.clone()) });
    }
}

fn add(device: &ID3D12Device, piece: Piece) {
    static BEGUN: AtomicBool = AtomicBool::new(false);
    ALL.lock().unwrap_or_else(|e| e.into_inner()).push(piece);
    if !BEGUN.swap(true, Relaxed) {
        struct Moved(ID3D12Device);
        // SAFETY: D3D12 objects are free-threaded.
        unsafe impl Send for Moved {}
        let device = Moved(device.clone());
        let _ = std::thread::Builder::new().name("pc-probe".into()).spawn(move || {
            let device = device;
            match Probe::new(&device.0) {
                Ok(p) => loop {
                    std::thread::sleep(EVERY);
                    match p.look() {
                        Ok(said) => tracing::info!("PC renderer: probe: {said}"),
                        Err(e) => tracing::warn!("PC renderer: probe: {e}"),
                    }
                },
                Err(e) => tracing::warn!("PC renderer: probe: {e}"),
            }
        });
    }
}

/// Whether nobody has it but these many of ours.
fn is_gone_but_for(u: &windows::core::IUnknown, ours: u32) -> bool {
    let raw = u.as_raw();
    // SAFETY: a live object, counted up and down again.
    unsafe {
        let table = *raw.cast::<*const windows::core::IUnknown_Vtbl>();
        ((*table).AddRef)(raw);
        ((*table).Release)(raw) <= ours
    }
}

struct Probe {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    event: HANDLE,
    marks: ID3D12QueryHeap,
    answers: ID3D12Resource,
    sink: ID3D12Resource,
    /// Ticks a second.
    rate: f64,
}

impl Probe {
    fn new(device: &ID3D12Device) -> Result<Probe, String> {
        // SAFETY: plain creations.
        unsafe {
            let of = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() };
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&of).map_err(err("a queue"))?;
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(of.Type).map_err(err("an allocator"))?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, of.Type, &allocator, None).map_err(err("a list"))?;
            list.Close().map_err(err("a list"))?;
            let of = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: MANY as u32 + 1, NodeMask: 0 };
            let mut marks: Option<ID3D12QueryHeap> = None;
            device.CreateQueryHeap(&of, &mut marks).map_err(err("timestamps"))?;
            let make = |kind, bytes, state| {
                let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
                let mut made: Option<ID3D12Resource> = None;
                device
                    .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &super::space::buffer_desc(bytes, D3D12_RESOURCE_FLAG_NONE), state, None, &mut made)
                    .map_err(err("a buffer"))?;
                made.ok_or("no buffer".to_owned())
            };
            Ok(Probe {
                rate: queue.GetTimestampFrequency().map_err(err("the clock"))? as f64,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(err("a fence"))?,
                event: CreateEventW(None, false, false, None).map_err(err("an event"))?,
                answers: make(D3D12_HEAP_TYPE_READBACK, (MANY as u64 + 1) * 8, D3D12_RESOURCE_STATE_COPY_DEST)?,
                // (It would go out of a full card itself, and what is read whole would look slow.)
                sink: make(D3D12_HEAP_TYPE_DEFAULT, 256 << 20, D3D12_RESOURCE_STATE_COMMON).inspect(|s| super::card::stays_whole(device, s))?,
                marks: marks.ok_or("no timestamps")?,
                device: device.clone(),
                queue,
                allocator,
                list,
            })
        }
    }

    /// The picture or the buffer over a heap: heaps for textures take no buffer.
    fn over(&self, heap: &ID3D12Heap) -> Option<ID3D12Resource> {
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain creations in a live heap. What lies there is only read.
        unsafe {
            let of = heap.GetDesc();
            if of.Flags.contains(D3D12_HEAP_FLAG_DENY_BUFFERS) {
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: u64::from(ACROSS),
                    Height: (of.SizeInBytes.min(64 << 20) / 4 / u64::from(ACROSS)) as u32,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_R32_UINT,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    ..Default::default()
                };
                let _ = self.device.CreatePlacedResource(heap, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made);
            } else {
                let desc = super::space::buffer_desc(of.SizeInBytes, D3D12_RESOURCE_FLAG_NONE);
                let _ = self.device.CreatePlacedResource(heap, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made);
            }
        }
        made
    }

    fn look(&self) -> Result<String, String> {
        // (Taken out while it is looked at: nobody waits for us.)
        let mut all = std::mem::take(&mut *ALL.lock().unwrap_or_else(|e| e.into_inner()));
        let before = all.len();
        all.retain(|p| {
            let one: Option<windows::core::IUnknown> = match &p.what {
                What::Heap(h, _) => h.cast().ok(),
                What::Buffer(b) | What::Picture(b) => b.cast().ok(),
            };
            // (Ours, and the one the question itself holds.)
            one.is_none_or(|u| !is_gone_but_for(&u, 2))
        });
        let gone = before - all.len();
        let said = self.time(&mut all);
        ALL.lock().unwrap_or_else(|e| e.into_inner()).append(&mut all);
        said.map(|s| format!("{s}; {gone} gone since the last look"))
    }

    fn time(&self, all: &mut [Piece]) -> Result<String, String> {
        for p in all.iter_mut() {
            if let What::Heap(h, over @ None) = &mut p.what {
                *over = self.over(h);
            }
        }
        let read: Vec<(usize, u64, &ID3D12Resource)> = all
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                let r = match &p.what {
                    What::Heap(_, over) => over.as_ref()?,
                    What::Buffer(b) | What::Picture(b) => b,
                };
                Some([0, p.bytes / 2, p.bytes.saturating_sub(STRETCH)].map(|at| (i, at & !0xffff, r)))
            })
            .flatten()
            .take(MANY)
            .collect();
        let mut best = vec![f64::MAX; read.len()];
        // (Other work of the card's lies between: the shortest of three counts.)
        for _ in 0..3 {
            self.run(&read, &mut best)?;
        }
        // (A depth picture is only read whole.)
        for (b, (.., r)) in best.iter_mut().zip(&read) {
            // SAFETY: a plain question.
            let of = unsafe { r.GetDesc() };
            if of.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL) {
                *b *= STRETCH as f64 / (of.Width * u64::from(of.Height) * 4).max(STRETCH) as f64;
            }
        }
        let mut sorted = best.clone();
        sorted.sort_by(f64::total_cmp);
        let usual = sorted.get(sorted.len() / 4).copied().unwrap_or_default();
        let mut named = Vec::new();
        for (n, &(i, _, r)) in read.iter().enumerate() {
            if n % 3 == 0 && matches!(all[i].what, What::Picture(_)) && best[n] > usual * 4.0 && named.len() < 24 {
                // SAFETY: a plain question.
                let of = unsafe { r.GetDesc() };
                named.push(format!("{}x{}x{} format {} {}", of.Width, of.Height, of.DepthOrArraySize, of.Format.0, all[i].kind));
            }
        }
        if !named.is_empty() {
            tracing::info!("PC renderer: probe: pictures outside: {}", named.join(", "));
        }
        // Per kind: how many and their bytes; a third of a piece counts for each slow stretch.
        let mut kinds: Vec<(&str, usize, u64, u64, f64)> = Vec::new();
        for (n, &(i, ..)) in read.iter().enumerate() {
            let p = &all[i];
            let k = match kinds.iter().position(|k| k.0 == p.kind) {
                Some(k) => k,
                None => {
                    kinds.push((p.kind, 0, 0, 0, 0.0));
                    kinds.len() - 1
                }
            };
            let k = &mut kinds[k];
            if n % 3 == 0 {
                k.1 += 1;
                k.2 += p.bytes;
            }
            if best[n] > usual * 4.0 {
                k.3 += p.bytes / 3;
            }
            k.4 = k.4.max(best[n]);
        }
        let of = |k: &(&str, usize, u64, u64, f64)| format!("{} {}: {} MiB, {} outside (slowest {:.0} us)", k.1, k.0, k.2 >> 20, k.3 >> 20, k.4);
        Ok(format!(
            "{} MiB outside says Windows; {:.0} us is usual; {}",
            super::strayed::bytes() >> 20,
            usual,
            kinds.iter().map(of).collect::<Vec<_>>().join(", ")
        ))
    }

    fn run(&self, read: &[(usize, u64, &ID3D12Resource)], best: &mut [f64]) -> Result<(), String> {
        // SAFETY: a list of our own, which the card is through with before it is begun again; all of it lives until then.
        unsafe {
            self.allocator.Reset().map_err(err("the allocator"))?;
            self.list.Reset(&self.allocator, None).map_err(err("the list"))?;
            self.list.EndQuery(&self.marks, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            for (n, &(_, at, from)) in read.iter().enumerate() {
                let of = from.GetDesc();
                if of.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
                    self.list.CopyBufferRegion(&self.sink, 0, from, at, STRETCH.min(of.Width - at));
                } else if of.Format != DXGI_FORMAT_R32_UINT || of.Width != u64::from(ACROSS) {
                    // A picture itself: a third of its first level's rows, at its beginning, its middle and its end, for each of the three.
                    let mut foot = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
                    self.device.GetCopyableFootprints(&of, 0, 1, 0, Some(&mut foot), None, None, None);
                    let high = foot.Footprint.Height;
                    let rows = ((STRETCH / u64::from(foot.Footprint.RowPitch.max(1))) as u32 & !3).clamp(4, high.max(4));
                    let top = (((n % 3) as u32 * (high.saturating_sub(rows))) / 2) & !3;
                    let whole = of.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
                    if !whole {
                        foot.Footprint.Height = rows;
                    }
                    foot.Footprint.Depth = 1;
                    let to = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::transmute_copy(&self.sink),
                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: foot },
                    };
                    let from = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::transmute_copy(from),
                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                    };
                    let part = D3D12_BOX { left: 0, top, front: 0, right: foot.Footprint.Width, bottom: (top + rows).min(high), back: 1 };
                    self.list.CopyTextureRegion(&to, 0, 0, 0, &from, (!whole).then_some(&part as *const _));
                } else {
                    let rows = (STRETCH / 4 / u64::from(ACROSS)) as u32;
                    let top = ((at / 4 / u64::from(ACROSS)) as u32).min(of.Height.saturating_sub(rows));
                    let foot = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: of.Format, Width: ACROSS, Height: rows, Depth: 1, RowPitch: ACROSS * 4 },
                    };
                    let to = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::transmute_copy(&self.sink),
                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: foot },
                    };
                    let from = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::transmute_copy(from),
                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                    };
                    let part = D3D12_BOX { left: 0, top, front: 0, right: ACROSS, bottom: top + rows, back: 1 };
                    self.list.CopyTextureRegion(&to, 0, 0, 0, &from, Some(&part));
                }
                // (All write to the same place: one after the other, or the times would lie in each other.)
                let wait = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
                self.list.ResourceBarrier(&[wait]);
                self.list.EndQuery(&self.marks, D3D12_QUERY_TYPE_TIMESTAMP, n as u32 + 1);
            }
            self.list.ResolveQueryData(&self.marks, D3D12_QUERY_TYPE_TIMESTAMP, 0, read.len() as u32 + 1, &self.answers, 0);
            self.list.Close().map_err(err("the list"))?;
            let next = self.fence.GetCompletedValue() + 1;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast().map_err(err("the list"))?)]);
            self.queue.Signal(&self.fence, next).map_err(err("the signal"))?;
            self.fence.SetEventOnCompletion(next, self.event).map_err(err("the wait"))?;
            if WaitForSingleObject(self.event, 20_000).0 != 0 {
                // (The list may not be begun again before it is through.)
                WaitForSingleObject(self.event, u32::MAX);
                return Err("the card took more than 20 s".into());
            }
            let mut seen = std::ptr::null_mut();
            self.answers.Map(0, None, Some(&mut seen)).map_err(err("the answers"))?;
            let ticks = std::slice::from_raw_parts(seen as *const u64, read.len() + 1);
            for (n, b) in best.iter_mut().enumerate() {
                *b = b.min(ticks[n + 1].saturating_sub(ticks[n]) as f64 / self.rate * 1e6);
            }
            self.answers.Unmap(0, None);
        }
        Ok(())
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        // SAFETY: opened by us.
        let _ = unsafe { CloseHandle(self.event) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heap_in_the_pcs_memory_is_seen_as_outside() {
        let Some(gpu) = super::super::testgpu::Gpu::get() else { return };
        let p = Probe::new(&gpu.device).unwrap();
        let heap = |properties, flags| {
            let of = D3D12_HEAP_DESC { SizeInBytes: 32 << 20, Properties: properties, Flags: flags, ..Default::default() };
            let mut made: Option<ID3D12Heap> = None;
            // SAFETY: a plain creation.
            unsafe { gpu.device.CreateHeap(&of, &mut made) }.unwrap();
            made.unwrap()
        };
        let card = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut all = Vec::new();
        for (kind, properties, flags, n) in [
            ("buffers", card, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, 8),
            ("textures", card, D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, 8),
            ("away", super::super::limit::ordinary(), D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, 2),
            ("textures away", super::super::limit::ordinary(), D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, 2),
        ] {
            all.extend((0..n).map(|_| Piece { kind, bytes: 32 << 20, what: What::Heap(heap(properties, flags), None) }));
        }
        let said = p.time(&mut all).unwrap();
        println!("{said}");
        // SAFETY: a plain question.
        unsafe { gpu.device.GetDeviceRemovedReason() }.unwrap();
        for right in ["8 buffers: 256 MiB, 0 outside", "8 textures: 256 MiB, 0 outside", "2 away: 64 MiB, 63 outside", "2 textures away: 64 MiB, 63 outside"] {
            assert!(said.contains(right), "{right}: {said}");
        }
    }
}
