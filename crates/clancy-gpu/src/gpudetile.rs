//! Detiling of streamed block-compressed mip levels on the card
//! (`CLANCY_GPU_DETILE`), for the mip handles' reads (`crate::mips`).
//!
//! A read whose levels are of a block-compressed format (elements of 8 or 16
//! bytes, 4 by 4 texels), single-sampled, in a mode the layout library
//! addresses (linear, or one without pipe or bank XOR), is not detiled by
//! the CPU: its bytes are copied as they are into upload memory of a scratch
//! arena ([`stage`]), and a compute pass of ours writes each level's
//! elements where the CPU would have written them, into the arena's card
//! buffer at the footprints the upload's copies read. Anything else, a
//! failure, or no room in the arenas: the CPU's detiling, unchanged.
//!
//! **Order.** The op is the CPU path's upload (`crate::mips::Op::Upload`,
//! with its `card` part), queued at the same point under the same lock; only
//! its source buffer differs. The drain (`Host::mips_send`) records every
//! card detile of its ops at the start of its one list ([`record`]), before
//! any of its copies: a detile reads only staged bytes, which the CPU wrote
//! before its op was queued, and writes only its own piece of an arena's
//! card buffer, which nothing else touches. A barrier then makes those
//! buffers copy sources, and the copies into the textures run in the order,
//! with the barriers, the CPU path's would ([`end`] takes the buffers back
//! to the common state).
//!
//! **Arenas.** At most [`ARENAS`] pairs (upload memory for the tiled bytes, a
//! card buffer for the detiled ones) of [`ARENA`] bytes each, made when
//! first needed and kept for the run. A piece is cut from the end of one;
//! an arena is empty again when no op holds a piece of it and the last
//! submission whose drain sent one has finished (`crate::host::finished`).
//! A cut never waits: with no room (a burst), the read is detiled on the CPU.
//!
//! **The address.** The shader's (`SHADER`) is the layout's
//! (`clancy_formats::texture::Layout::offset`): blocks along the rows of
//! the level's pitch, and inside a block the bits of the element's position
//! spread as the mode's pattern says (`Layout::block_bits`), the mip tail's
//! position added first. The tests run a port of its index computation
//! (`tests::addresses`) against the CPU's detiling for every supported mode,
//! element size and size class; `CLANCY_GPU_DETILE=check` has the card's
//! result of one read in [`CHECK_EVERY`] read back and compared, byte for
//! byte, with the CPU's detiling of the same read ([`compared`]).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use clancy_formats::texture::{Dimension, Layout, Swizzle};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

/// Bytes of each arena's two buffers.
const ARENA: u64 = 24 << 20;
/// Arenas at most.
const ARENAS: usize = 3;
/// `check`: one read in this many is detiled on both and compared.
const CHECK_EVERY: u64 = 4;
/// The shader's constants.
const WORDS: usize = 23;

const SHADER: &str = r"
cbuffer K : register(b0) {
    uint W, H, E, BASE, SLICE, FIRST, BZ, BW, BH, BLK, BPR, TX, TY, TZ, XB, YB, ZB, NB, ROWP, DEPTHP, TLEN, OLEN, LIN;
};
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);
uint spread(uint c, uint bits, uint n) {
    uint o = 0;
    [unroll] for (uint i = 0; i < 8; i++) {
        if (i < n) o |= ((c >> i) & 1) << ((bits >> (4 * i)) & 15);
    }
    return o;
}
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= W || id.y >= H) return;
    uint z = FIRST + id.z;
    uint at = BASE + (z >> BZ) * SLICE;
    if (LIN != 0) {
        at += (id.y * BPR + id.x) << E;
    } else {
        uint x = id.x + TX, y = id.y + TY;
        at += ((y >> BH) * BPR + (x >> BW)) << BLK;
        at += spread(x & ((1u << BW) - 1), XB, NB & 255) | spread(y & ((1u << BH) - 1), YB, (NB >> 8) & 255)
            | spread((z & ((1u << BZ) - 1)) + TZ, ZB, NB >> 16);
    }
    uint to = id.z * DEPTHP + id.y * ROWP + (id.x << E);
    uint n = 1u << E;
    if (at + n > TLEN || to + n > OLEN) return;
    if (E == 4) dst.Store4(to, src.Load4(at)); else dst.Store2(to, src.Load2(at));
}
";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Off,
    Auto,
    Check,
}

fn parse(value: Option<&str>) -> Mode {
    match value.map(str::trim) {
        None | Some("" | "0" | "off") => Mode::Off,
        Some("auto" | "1" | "on") => Mode::Auto,
        Some("check") => Mode::Check,
        Some(other) => {
            tracing::warn!("CLANCY_GPU_DETILE={other}: not auto, 0 or check; off");
            Mode::Off
        }
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| parse(std::env::var("CLANCY_GPU_DETILE").ok().as_deref()))
}

/// Whether reads may be detiled on the card: asked for (off unless set: the
/// path has not been driven in play yet), and the pass made.
pub(crate) fn on() -> bool {
    mode() != Mode::Off && pipeline().is_some()
}

struct Pipe {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pipe {}
unsafe impl Sync for Pipe {}

fn make_pipe(device: &ID3D12Device) -> windows::core::Result<Pipe> {
    use crate::host::{root_param_constants, root_param_descriptor};
    let root = crate::host::root_signature_from_params(
        device,
        &[
            root_param_constants(0, WORDS as u32),
            root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 0),
            root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
        ],
    )?;
    let code = crate::host::compile(SHADER, windows::core::s!("main"), windows::core::s!("cs_5_1"))?;
    // SAFETY: the description points at the live code and root signature
    // through the call.
    let pso = unsafe {
        device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        })
    }?;
    Ok(Pipe { root, pso })
}

/// The pass, made by the first read that asks; `None` for the run when off
/// or when it cannot be made (said once).
fn pipeline() -> Option<&'static Pipe> {
    static PIPE: OnceLock<Option<Pipe>> = OnceLock::new();
    PIPE.get_or_init(|| {
        let mode = mode();
        if mode == Mode::Off {
            return None;
        }
        let made = crate::host::host().map(|h| make_pipe(&h.device));
        match made {
            Some(Ok(pipe)) => {
                tracing::info!("CLANCY_GPU_DETILE={mode:?}: block-compressed mip reads are detiled on the card");
                Some(pipe)
            }
            Some(Err(e)) => {
                tracing::warn!("CLANCY_GPU_DETILE: the pass could not be made ({e}); mip reads are detiled on the CPU");
                None
            }
            None => None,
        }
    })
    .as_ref()
}

/// One level of one slice for the pass: the shader's constants, where its
/// footprint lies from the op's piece of the card buffer, its depth.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Job {
    k: [u32; WORDS],
    offset: u64,
    depth: u32,
}

/// The job that detiles mip `mip` of slice `slice` of `layout` out of a
/// read of `tiled_len` bytes into footprint `f` (`rows` rows) as
/// `Layout::detile` would, or `None` where the pass does not do it or the
/// CPU's detiling would refuse it.
pub(crate) fn job(
    layout: &Layout,
    mip: u32,
    slice: u32,
    f: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    rows: u32,
    tiled_len: u64,
) -> Option<Job> {
    let d = &layout.desc;
    if d.block != 4 || !matches!(d.element_bytes, 8 | 16) || d.samples != 1 || !layout.addressable() {
        return None;
    }
    let m = layout.mips.get(mip as usize)?;
    let first = match d.dimension {
        Dimension::Tex3d if slice != 0 => return None,
        Dimension::Tex3d => 0,
        _ => slice,
    };
    let n = u64::from(d.element_bytes);
    let pitch = u64::from(f.Footprint.RowPitch);
    let depth_pitch = pitch * u64::from(rows);
    let out_len = depth_pitch * u64::from(f.Footprint.Depth);
    let slice_len = u64::from(m.height.max(1) - 1) * pitch + u64::from(m.width) * n;
    let need = u64::from(m.depth.max(1) - 1) * depth_pitch + slice_len;
    let fits = first < layout.slices
        && pitch >= u64::from(m.width) * n
        && (m.depth <= 1 || depth_pitch >= slice_len)
        && need <= out_len
        && tiled_len >= layout.bytes_from(mip)
        && [tiled_len, layout.size, out_len].iter().all(|&v| v <= u64::from(u32::MAX));
    if !fits {
        return None;
    }
    let linear = d.swizzle == Swizzle::LINEAR;
    let bits = if linear { Default::default() } else { layout.block_bits()? };
    if bits.iter().any(|b| b.len() > 8) {
        return None;
    }
    let pack = |b: &[u32]| b.iter().enumerate().map(|(i, &p)| p << (4 * i)).sum::<u32>();
    let tail = m.tail.map_or([0; 3], |t| [t.x, t.y, t.z]);
    let bw = layout.block[0].trailing_zeros();
    let k = [
        m.width,
        m.height,
        n.trailing_zeros(),
        m.offset as u32,
        layout.slice_size as u32,
        first,
        if layout.thick { layout.block[2].trailing_zeros() } else { 0 },
        bw,
        layout.block[1].trailing_zeros(),
        if linear { 0 } else { layout.alignment.trailing_zeros() },
        if linear { m.pitch } else { m.pitch >> bw },
        tail[0],
        tail[1],
        tail[2],
        pack(&bits[0]),
        pack(&bits[1]),
        pack(&bits[2]),
        bits[0].len() as u32 | (bits[1].len() as u32) << 8 | (bits[2].len() as u32) << 16,
        pitch as u32,
        depth_pitch as u32,
        tiled_len as u32,
        out_len as u32,
        u32::from(linear),
    ];
    Some(Job { k, offset: f.Offset, depth: m.depth.max(1) })
}

struct Arena {
    tiled: ID3D12Resource,
    data: *mut u8,
    out: ID3D12Resource,
    used: [u64; 2],
    /// Ops that hold a piece of it.
    pending: u32,
    /// The last submission whose drain sent a piece of it.
    last: u64,
}

struct Pool {
    arenas: Vec<Arena>,
    /// An arena is being made; or one could not be, and no more will be.
    making: bool,
}

// SAFETY: the mapping of upload buffers the pool keeps for the run; D3D12
// objects are free-threaded.
unsafe impl Send for Pool {}

static POOL: Mutex<Pool> = Mutex::new(Pool { arenas: Vec::new(), making: false });

fn pool() -> std::sync::MutexGuard<'static, Pool> {
    POOL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Counts since the start: reads detiled on the card, their bytes, reads
/// left to the CPU for want of room, checks compared, checks that differed.
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
const CARD: usize = 0;
const CARD_BYTES: usize = 1;
const NO_ROOM: usize = 2;
const COMPARED: usize = 3;
const DIFFERENT: usize = 4;

fn make_arena() -> Option<Arena> {
    let host = crate::host::host()?;
    let (tiled, data) = host.upload_buffer(crate::hostmem::Pool::Upload, ARENA)?;
    let out = buffer(&host.device, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, ARENA)?;
    crate::host::name(&out, || "mip detiling on the card: scratch".into());
    Some(Arena { tiled, data, out, used: [0; 2], pending: 0, last: 0 })
}

/// A buffer of `len` bytes in its heap's first state.
fn buffer(device: &ID3D12Device, heap: D3D12_HEAP_TYPE, flags: D3D12_RESOURCE_FLAGS, len: u64) -> Option<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: len,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let state = match heap {
        D3D12_HEAP_TYPE_READBACK => D3D12_RESOURCE_STATE_COPY_DEST,
        D3D12_HEAP_TYPE_UPLOAD => D3D12_RESOURCE_STATE_GENERIC_READ,
        _ => D3D12_RESOURCE_STATE_COMMON,
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a buffer.
    let result = unsafe {
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() },
            D3D12_HEAP_FLAG_NONE,
            &desc,
            state,
            None,
            &mut made,
        )
    };
    result.ok().and(made)
}

/// A piece of `tiled` and `out` bytes of one arena: its index, where the
/// pieces start. Never waits for room; makes an arena (outside the lock)
/// while there are fewer than [`ARENAS`].
fn cut(tiled: u64, out: u64) -> Option<(usize, [u64; 2])> {
    let want = [tiled.next_multiple_of(256), out.next_multiple_of(512)];
    if want.iter().any(|&w| w > ARENA) {
        return None;
    }
    for _ in 0..2 {
        let mut p = pool();
        let finished = crate::host::finished();
        for a in p.arenas.iter_mut().filter(|a| a.pending == 0 && a.last <= finished) {
            a.used = [0; 2];
        }
        if let Some((i, a)) =
            p.arenas.iter_mut().enumerate().find(|(_, a)| a.used[0] + want[0] <= ARENA && a.used[1] + want[1] <= ARENA)
        {
            let at = a.used;
            a.used = [at[0] + want[0], at[1] + want[1]];
            a.pending += 1;
            return Some((i, at));
        }
        if p.making || p.arenas.len() >= ARENAS {
            return None;
        }
        p.making = true;
        drop(p);
        let made = make_arena();
        let mut p = pool();
        p.making = made.is_none();
        p.arenas.push(made?);
    }
    None
}

/// What a read detiled on the card holds until its drain's submission is
/// behind it: its piece of an arena, its jobs.
pub(crate) struct Card {
    arena: usize,
    tiled: ID3D12Resource,
    out: ID3D12Resource,
    at: [u64; 2],
    jobs: Vec<Job>,
    check: Option<Check>,
}

#[derive(Clone)]
struct Check {
    readback: ID3D12Resource,
    expected: std::sync::Arc<[u8]>,
    jobs: Vec<Job>,
}

impl Drop for Card {
    fn drop(&mut self) {
        if let Some(a) = pool().arenas.get_mut(self.arena) {
            a.pending -= 1;
        }
    }
}

/// `tiled` (a read's bytes) staged for `jobs`, whose footprints lie in
/// `total` bytes: the card buffer the upload's copies read, where their
/// piece starts in it, and the card part of the op. `cpu` detiles the read
/// into memory of `total` bytes as the CPU path would, for the check.
/// `None`: no room, or no pass; the caller detiles on the CPU.
pub(crate) fn stage(
    tiled: &[u8],
    total: u64,
    jobs: Vec<Job>,
    cpu: impl FnOnce(*mut u8) -> bool,
) -> Option<(ID3D12Resource, u64, Box<Card>)> {
    if jobs.is_empty() || pipeline().is_none() {
        return None;
    }
    let Some((arena, at)) = cut(tiled.len() as u64, total) else {
        COUNTS[NO_ROOM].fetch_add(1, Relaxed);
        return None;
    };
    let (tiled_buffer, data, out) = {
        let p = pool();
        let a = &p.arenas[arena];
        (a.tiled.clone(), a.data, a.out.clone())
    };
    // SAFETY: the piece lies in the arena's mapping and is this card's
    // until it is dropped.
    unsafe { std::ptr::copy_nonoverlapping(tiled.as_ptr(), data.add(at[0] as usize), tiled.len()) };
    let mut card = Box::new(Card { arena, tiled: tiled_buffer, out: out.clone(), at, jobs, check: None });
    if mode() == Mode::Check && COUNTS[CARD].load(Relaxed).is_multiple_of(CHECK_EVERY) {
        let mut expected = vec![0u8; total as usize];
        let readback =
            crate::host::host().and_then(|h| buffer(&h.device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, total));
        if let Some(readback) = readback.filter(|_| cpu(expected.as_mut_ptr())) {
            card.check = Some(Check { readback, expected: expected.into(), jobs: card.jobs.clone() });
        }
    }
    COUNTS[CARD].fetch_add(1, Relaxed);
    COUNTS[CARD_BYTES].fetch_add(total, Relaxed);
    Some((out, at[1], card))
}

/// Checks whose readback is recorded, by the submission they wait for.
static CHECKS: Mutex<Vec<(u64, Check)>> = Mutex::new(Vec::new());

/// Records `cards`' detiles in `list` (the drain's for submission `number`),
/// ahead of its copies, and leaves their card buffers copy sources: those
/// buffers, for [`end`].
///
/// # Safety
/// `list` is open and is sent ahead of submission `number`.
pub(crate) unsafe fn record(list: &ID3D12GraphicsCommandList, number: u64, cards: &[&Card]) -> Vec<ID3D12Resource> {
    compared();
    let Some(pipe) = pipeline().filter(|_| !cards.is_empty()) else { return Vec::new() };
    let mut outs: Vec<(usize, ID3D12Resource)> = Vec::new();
    {
        let mut p = pool();
        for c in cards {
            let a = &mut p.arenas[c.arena];
            a.last = a.last.max(number);
            if !outs.iter().any(|(i, _)| *i == c.arena) {
                outs.push((c.arena, c.out.clone()));
            }
        }
    }
    let outs: Vec<ID3D12Resource> = outs.into_iter().map(|(_, o)| o).collect();
    let moves = |from, to| -> Vec<_> { outs.iter().map(|o| crate::host::transition(o, from, to)).collect() };
    // SAFETY: the caller's list; live buffers, each dispatch inside its
    // card's pieces (the jobs' bounds).
    unsafe {
        list.ResourceBarrier(&moves(D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS));
        list.SetComputeRootSignature(&pipe.root);
        list.SetPipelineState(&pipe.pso);
        for c in cards {
            let tiled = c.tiled.GetGPUVirtualAddress() + c.at[0];
            dispatch(list, tiled, c.out.GetGPUVirtualAddress() + c.at[1], &c.jobs);
        }
        list.ResourceBarrier(&moves(D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE));
        let mut checks = CHECKS.lock().unwrap_or_else(|e| e.into_inner());
        for (c, check) in cards.iter().filter_map(|c| Some((c, c.check.as_ref()?))) {
            list.CopyBufferRegion(&check.readback, 0, &c.out, c.at[1], check.expected.len() as u64);
            checks.push((number, check.clone()));
        }
    }
    outs
}

/// `jobs` of one read staged at card address `tiled`, detiled into the
/// buffer at `out`, with the pass set.
///
/// # Safety
/// `list` is open, with the pass set; the staged bytes and the jobs'
/// footprints lie in live buffers there.
unsafe fn dispatch(list: &ID3D12GraphicsCommandList, tiled: u64, out: u64, jobs: &[Job]) {
    // SAFETY: the caller's.
    unsafe {
        list.SetComputeRootShaderResourceView(1, tiled);
        for j in jobs {
            list.SetComputeRoot32BitConstants(0, WORDS as u32, j.k.as_ptr().cast(), 0);
            list.SetComputeRootUnorderedAccessView(2, out + j.offset);
            list.Dispatch(j.k[0].div_ceil(8), j.k[1].div_ceil(8), j.depth);
        }
    }
}

/// The buffers [`record`] left copy sources back to the common state, after
/// the list's copies.
///
/// # Safety
/// `list` is the open list [`record`] recorded into.
pub(crate) unsafe fn end(list: &ID3D12GraphicsCommandList, outs: &[ID3D12Resource]) {
    if outs.is_empty() {
        return;
    }
    let moves: Vec<_> = outs
        .iter()
        .map(|o| crate::host::transition(o, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON))
        .collect();
    // SAFETY: the caller's.
    unsafe { list.ResourceBarrier(&moves) };
}

/// The checks whose submission has finished: each job's rows read back
/// against the CPU's, mismatches said (the first few in full) and counted.
fn compared() {
    let finished = crate::host::finished();
    let done: Vec<Check> = {
        let mut checks = CHECKS.lock().unwrap_or_else(|e| e.into_inner());
        let (done, wait) = std::mem::take(&mut *checks).into_iter().partition(|(n, _)| *n <= finished);
        *checks = wait;
        done.into_iter().map(|(_, c)| c).collect()
    };
    for check in done {
        let len = check.expected.len();
        let mut mapped = std::ptr::null_mut();
        // SAFETY: a readback buffer of `len` bytes the card finished writing.
        if unsafe { check.readback.Map(0, Some(&D3D12_RANGE { Begin: 0, End: len }), Some(&mut mapped)) }.is_err() {
            continue;
        }
        // SAFETY: mapped whole just now.
        let got = unsafe { std::slice::from_raw_parts(mapped.cast::<u8>(), len) };
        let bad = check.jobs.iter().filter(|j| !same_rows(j, &check.expected, got)).count();
        // SAFETY: mapped above; nothing written.
        unsafe { check.readback.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 })) };
        COUNTS[COMPARED].fetch_add(1, Relaxed);
        if bad > 0 && COUNTS[DIFFERENT].fetch_add(1, Relaxed) < 16 {
            let first = check.jobs.iter().find(|j| !same_rows(j, &check.expected, got)).map(|j| j.k);
            tracing::warn!("CLANCY_GPU_DETILE=check: {bad} of {} levels differ from the CPU's (first: {first:?})", check.jobs.len());
        }
    }
}

/// Whether the rows of job `j` (its elements, not the rows' padding) are
/// the same in `a` and `b`.
fn same_rows(j: &Job, a: &[u8], b: &[u8]) -> bool {
    let (w, h, e) = (j.k[0] as usize, j.k[1] as usize, j.k[2]);
    let (row_pitch, depth_pitch) = (j.k[18] as usize, j.k[19] as usize);
    (0..j.depth as usize).all(|z| {
        (0..h).all(|y| {
            let at = j.offset as usize + z * depth_pitch + y * row_pitch;
            a.get(at..at + (w << e)) == b.get(at..at + (w << e))
        })
    })
}

/// The periodic line (`crate::mips::line`): what went to the card, when
/// anything did.
pub(crate) fn line() {
    static SAID: Mutex<[u64; 5]> = Mutex::new([0; 5]);
    let now: [u64; 5] = std::array::from_fn(|i| COUNTS[i].load(Relaxed));
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if now != *said {
        tracing::info!(
            "mip detiling on the card since the start: {} reads, {:.1} MB; {} left to the CPU for want of room; \
             checks {} compared, {} differed",
            now[CARD],
            now[CARD_BYTES] as f64 / 1e6,
            now[NO_ROOM],
            now[COMPARED],
            now[DIFFERENT],
        );
        *said = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clancy_formats::texture::Desc;

    /// The shader's index computation (`SHADER`'s `main`), word for word:
    /// where element (`x`, `y`) of depth `z` is read in the staged bytes and
    /// written in the footprint; `None` where the shader writes nothing.
    pub(super) fn addresses(k: &[u32; WORDS], x: u32, y: u32, z: u32) -> Option<(u32, u32)> {
        let [w, h, e, base, slice, first, bz, bw, bh, blk, bpr, tx, ty, tz, xb, yb, zb, nb, rowp, depthp, tlen, olen, lin] =
            *k;
        let spread = |c: u32, bits: u32, n: u32| {
            (0..8u32).filter(|&i| i < n).fold(0u32, |o, i| o | (((c >> i) & 1) << ((bits >> (4 * i)) & 15)))
        };
        if x >= w || y >= h {
            return None;
        }
        let zz = first.wrapping_add(z);
        let mut at = base.wrapping_add((zz >> bz).wrapping_mul(slice));
        if lin != 0 {
            at = at.wrapping_add(y.wrapping_mul(bpr).wrapping_add(x) << e);
        } else {
            let (x, y) = (x + tx, y + ty);
            at = at.wrapping_add(((y >> bh).wrapping_mul(bpr).wrapping_add(x >> bw)) << blk);
            at = at.wrapping_add(
                spread(x & ((1 << bw) - 1), xb, nb & 255)
                    | spread(y & ((1 << bh) - 1), yb, (nb >> 8) & 255)
                    | spread((zz & ((1 << bz) - 1)) + tz, zb, nb >> 16),
            );
        }
        let to = z.wrapping_mul(depthp).wrapping_add(y.wrapping_mul(rowp)).wrapping_add(x << e);
        let n = 1 << e;
        (at + n <= tlen && to + n <= olen).then_some((at, to))
    }

    /// Every job's threads, as the card runs them, out of `tiled`.
    fn run(job: &Job, tiled: &[u8], out: &mut [u8]) {
        let n = 1usize << job.k[2];
        for z in 0..job.depth {
            for y in 0..job.k[1].next_multiple_of(8) {
                for x in 0..job.k[0].next_multiple_of(8) {
                    if let Some((at, to)) = addresses(&job.k, x, y, z) {
                        let (at, to) = (at as usize, job.offset as usize + to as usize);
                        out[to..to + n].copy_from_slice(&tiled[at..at + n]);
                    }
                }
            }
        }
    }

    fn noise(len: usize, mut seed: u64) -> Vec<u8> {
        (0..len)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (seed >> 56) as u8
            })
            .collect()
    }

    /// Every supported mode, both element sizes, size classes from one block
    /// to large, odd sizes, deep tails, arrays and volumes.
    pub(super) fn layouts() -> Vec<Layout> {
        let mut out = Vec::new();
        let sizes = [(4, 4, 1, 1), (100, 60, 1, 7), (256, 256, 1, 9), (1024, 512, 1, 11), (2048, 2048, 1, 1), (64, 64, 3, 7), (36, 20, 6, 3)];
        for element_bytes in [8, 16] {
            for swizzle in [0, 1, 2, 5, 6, 9, 10] {
                for &(width, height, depth, mips) in &sizes {
                    let desc = Desc {
                        dimension: Dimension::Tex2d,
                        width,
                        height,
                        depth,
                        mips,
                        element_bytes,
                        block: 4,
                        samples: 1,
                        swizzle: Swizzle(swizzle),
                    };
                    out.push(Layout::new(&desc).expect("a valid layout"));
                }
            }
            for swizzle in [0, 5, 9] {
                for (width, height, depth, mips) in [(64, 64, 8, 5), (128, 32, 20, 4), (16, 16, 4, 3)] {
                    let desc = Desc {
                        dimension: Dimension::Tex3d,
                        width,
                        height,
                        depth,
                        mips,
                        element_bytes,
                        block: 4,
                        samples: 1,
                        swizzle: Swizzle(swizzle),
                    };
                    out.push(Layout::new(&desc).expect("a valid layout"));
                }
            }
        }
        out
    }

    /// Each piece of `layout` (mip, slice) with its footprint, rows padded
    /// to 256 bytes as the host's are.
    pub(super) fn pieces(layout: &Layout) -> Vec<(u32, u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT, u32)> {
        let slices = if layout.desc.dimension == Dimension::Tex3d { 1 } else { layout.slices };
        let mut out = Vec::new();
        for mip in 0..layout.desc.mips {
            let m = &layout.mips[mip as usize];
            for slice in 0..slices {
                let mut f = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
                f.Footprint.RowPitch = (m.width * layout.desc.element_bytes).next_multiple_of(256);
                f.Footprint.Depth = m.depth;
                out.push((mip, slice, f, m.height));
            }
        }
        out
    }

    #[test]
    fn the_shaders_addresses_detile_as_the_cpu_does() {
        for layout in layouts() {
            let tiled = noise(layout.size as usize, layout.size);
            for (mip, slice, f, rows) in pieces(&layout) {
                let len = (f.Footprint.RowPitch * rows * f.Footprint.Depth) as usize;
                let pitch = f.Footprint.RowPitch as usize;
                let mut cpu = vec![0u8; len];
                layout.detile(&tiled, mip, slice, &mut cpu, pitch, pitch * rows as usize).expect("detiled");
                let job = job(&layout, mip, slice, &f, rows, tiled.len() as u64)
                    .unwrap_or_else(|| panic!("no job for {:?} mip {mip}", layout.desc));
                let mut card = vec![0u8; len];
                run(&job, &tiled, &mut card);
                assert!(cpu == card, "{:?} mip {mip} slice {slice}", layout.desc);
            }
        }
    }

    #[test]
    fn what_the_pass_does_not_do_is_left_to_the_cpu() {
        let desc = |element_bytes, block, swizzle| Desc {
            dimension: Dimension::Tex2d,
            width: 256,
            height: 256,
            depth: 1,
            mips: 1,
            element_bytes,
            block,
            samples: 1,
            swizzle: Swizzle(swizzle),
        };
        let mut f = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        f.Footprint.RowPitch = 4096;
        f.Footprint.Depth = 1;
        let ok = Layout::new(&desc(16, 4, 9)).unwrap();
        assert!(job(&ok, 0, 0, &f, 64, ok.size).is_some());
        // A short read, a slice or mip it does not have, a footprint too small.
        assert!(job(&ok, 0, 0, &f, 64, ok.size - 1).is_none());
        assert!(job(&ok, 0, 1, &f, 64, ok.size).is_none());
        assert!(job(&ok, 1, 0, &f, 64, ok.size).is_none());
        assert!(job(&ok, 0, 0, &f, 63, ok.size).is_none());
        // Not block-compressed; an XOR mode.
        for l in [desc(4, 1, 9), desc(16, 1, 9), desc(16, 4, 25), desc(8, 4, 27)].map(|d| Layout::new(&d).unwrap()) {
            assert!(job(&l, 0, 0, &f, 64, l.size).is_none(), "{:?}", l.desc);
        }
    }

    /// The pass itself on the default adapter: every layout of [`layouts`]
    /// staged, detiled by the card and read back, against the CPU.
    #[test]
    #[ignore = "runs the pass on a D3D12 adapter"]
    fn the_pass_on_the_card_detiles_as_the_cpu_does() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::core::Interface;
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain creation.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device) }.expect("a D3D12 device");
        let device = device.unwrap();
        let pipe = make_pipe(&device).expect("the pass");
        let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
        // SAFETY: objects of this test, each live until the fence says the
        // card is done with them; the CPU reads only mapped ranges.
        unsafe {
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }).unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            for (n, layout) in layouts().iter().enumerate() {
                let tiled = noise(layout.size as usize, layout.size);
                let mut total = 0u64;
                let mut expected = Vec::new();
                let mut jobs = Vec::new();
                for (mip, slice, mut f, rows) in pieces(layout) {
                    total = total.next_multiple_of(512);
                    f.Offset = total;
                    total += u64::from(f.Footprint.RowPitch * rows * f.Footprint.Depth);
                    expected.resize(total as usize, 0);
                    let part = crate::texture::Part { mip, slice, footprint: f, rows };
                    assert!(crate::texture::detile_into(layout, &tiled, expected.as_mut_ptr(), &[part]));
                    jobs.push(job(layout, mip, slice, &f, rows, tiled.len() as u64).unwrap());
                }
                let up = buffer(&device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, layout.size).unwrap();
                let out = buffer(&device, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, total).unwrap();
                let back = buffer(&device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, total).unwrap();
                let mut data = std::ptr::null_mut();
                up.Map(0, None, Some(&mut data)).unwrap();
                std::ptr::copy_nonoverlapping(tiled.as_ptr(), data.cast::<u8>(), tiled.len());
                let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).unwrap();
                let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &allocator, &pipe.pso).unwrap();
                let t = crate::host::transition;
                list.ResourceBarrier(&[t(&out, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
                list.SetComputeRootSignature(&pipe.root);
                dispatch(&list, up.GetGPUVirtualAddress(), out.GetGPUVirtualAddress(), &jobs);
                list.ResourceBarrier(&[t(&out, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                list.CopyBufferRegion(&back, 0, &out, 0, total);
                list.Close().unwrap();
                crate::residency::gate(&queue);
                queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
                queue.Signal(&fence, n as u64 + 1).unwrap();
                while fence.GetCompletedValue() < n as u64 + 1 {
                    device.GetDeviceRemovedReason().unwrap();
                    std::thread::yield_now();
                }
                let mut got = std::ptr::null_mut();
                back.Map(0, None, Some(&mut got)).unwrap();
                let got = std::slice::from_raw_parts(got.cast::<u8>(), total as usize);
                for j in &jobs {
                    assert!(same_rows(j, &expected, got), "{:?}: {:?}", layout.desc, j.k);
                }
            }
        }
    }

    #[test]
    fn the_switch_reads_auto_off_and_check() {
        assert_eq!(parse(None), Mode::Off);
        assert_eq!(parse(Some("auto")), Mode::Auto);
        assert_eq!(parse(Some("0")), Mode::Off);
        assert_eq!(parse(Some("off")), Mode::Off);
        assert_eq!(parse(Some("check")), Mode::Check);
        assert_eq!(parse(Some("bogus")), Mode::Off);
    }
}
