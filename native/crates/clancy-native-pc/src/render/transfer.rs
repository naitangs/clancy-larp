//! Clears, copies and queries, as the engine's functions for them do them (`docs/PC_RENDER.md`, "Copies").
//!
//! The engine names both ends of a copy by its own objects. Bytes of buffers are bytes of the title's space here ([`Space`]); a texture is
//! ours, and one that is only copied into becomes ours with its first copy (what showed it is written anew); a texture that lies in memory
//! row by row, for the processor to fill or read, is a run of rows in the space, laid out by the engine's own function.
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::OnceLock;
use std::sync::atomic::AtomicU32;

use super::super::decode::{compressed, family, pc_format, unit};
use super::super::files::FileTexture;
use super::super::files;
use super::super::layouts::{Layout, Range};
use super::super::resources::{self, What};
use super::super::rows_asked;
use super::super::textures::{Rows, Shape, Tex, UNORDERED};
use super::*;

/// Memory the processor puts the bytes of its own copies into: pieces that go round.
const CHUNK: u64 = 4 << 20;
/// Frames after which no list reads such a piece.
const FRAMES: u64 = 6;
/// Pieces kept for later.
const KEPT: usize = 8;

#[derive(Default)]
struct Chunks {
    open: Option<(Arc<Mapped>, u64)>,
    used: VecDeque<(u64, Arc<Mapped>)>,
    free: Vec<Arc<Mapped>>,
}

pub(crate) struct Uploads {
    device: ID3D12Device,
    chunks: Mutex<Chunks>,
    frame: AtomicU64,
}

impl Uploads {
    pub(super) fn new(device: &ID3D12Device) -> Uploads {
        Uploads { device: device.clone(), chunks: Mutex::default(), frame: AtomicU64::new(0) }
    }

    /// Room for bytes of one list: the buffer and the place in it.
    fn take(&self, bytes: u64, align: u64) -> Result<(Arc<Mapped>, u64), String> {
        if bytes > CHUNK {
            // (Under no lock: it takes the driver a while, and the other lists want theirs.)
            let m = Arc::new(Mapped::new(&self.device, bytes.next_multiple_of(65536))?);
            let mut c = self.chunks.lock().unwrap_or_else(|e| e.into_inner());
            c.used.push_back((self.frame.load(Relaxed), m.clone()));
            return Ok((m, 0));
        }
        let mut made: Option<Arc<Mapped>> = None;
        loop {
            let mut c = self.chunks.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((m, used)) = &mut c.open {
                let at = used.next_multiple_of(align);
                if at + bytes <= CHUNK {
                    *used = at + bytes;
                    let m = m.clone();
                    // (Another list had a new one meanwhile: ours is for the next that wants one.)
                    c.free.extend(made);
                    return Ok((m, at));
                }
            }
            let Some(next) = made.take().or_else(|| c.free.pop()) else {
                drop(c);
                // (Under no lock, as above. Most lists still have room in what is open.)
                made = Some(Arc::new(Mapped::new(&self.device, CHUNK)?));
                continue;
            };
            if let Some((full, _)) = c.open.replace((next.clone(), bytes)) {
                c.used.push_back((self.frame.load(Relaxed), full));
            }
            return Ok((next, 0));
        }
    }

    pub(super) fn frame(&self) {
        let now = self.frame.fetch_add(1, Relaxed) + 1;
        let mut gone = Vec::new();
        let mut c = self.chunks.lock().unwrap_or_else(|e| e.into_inner());
        while c.used.front().is_some_and(|(since, _)| since + FRAMES <= now) {
            let (_, m) = c.used.pop_front().expect("just seen");
            if m.bytes == CHUNK && c.free.len() < KEPT { c.free.push(m) } else { gone.push(m) }
        }
        drop(c);
        // (Freed outside the lock.)
        drop(gone);
    }
}

/// The card's queries.
#[derive(Default)]
pub(crate) struct Queries {
    /// For the title's heaps.
    theirs: Mutex<HashMap<(usize, u32, i32), ID3D12QueryHeap>>,
    /// The card's clock, which answers at once: places are used one after the other.
    clock: OnceLock<ID3D12QueryHeap>,
    asked: AtomicU32,
}

impl Queries {
    /// Places for the clock: far more than lists on their way have in them.
    const CLOCKS: u32 = 4096;

    fn clock(&self, device: &ID3D12Device) -> Result<(ID3D12QueryHeap, u32), String> {
        let heap = match self.clock.get() {
            Some(h) => h.clone(),
            None => {
                let desc = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: Self::CLOCKS, NodeMask: 0 };
                let mut h: Option<ID3D12QueryHeap> = None;
                // SAFETY: a plain creation.
                unsafe { device.CreateQueryHeap(&desc, &mut h) }.map_err(err("a heap for the clock"))?;
                self.clock.get_or_init(|| h.expect("it was made")).clone()
            }
        };
        Ok((heap, self.asked.fetch_add(1, Relaxed) % Self::CLOCKS))
    }
}

/// A query that has begun in the open list.
pub(super) struct Asking {
    heap: ID3D12QueryHeap,
    kind: D3D12_QUERY_TYPE,
    n: u32,
}

/// One end of a copy of texels.
enum Side {
    Ours(Arc<Tex>),
    File(FileTexture, [u32; 3]),
    /// A texture that lies in memory row by row: the engine's object, the address of the API's buffer, the texture's (levels, slices, planes).
    Rows(usize, u64, [u32; 3]),
}

/// A subresource or rows, as the card's copy takes them.
struct Spot {
    resource: ID3D12Resource,
    rows: Option<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
    part: u32,
}

impl Spot {
    fn api(&self) -> D3D12_TEXTURE_COPY_LOCATION {
        D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: the interface's own pointer, borrowed: the location goes before `self` does.
            pResource: unsafe { std::mem::transmute::<usize, ManuallyDrop<Option<ID3D12Resource>>>(self.resource.as_raw() as usize) },
            Type: if self.rows.is_some() { D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT } else { D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX },
            Anonymous: match self.rows {
                Some(f) => D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: f },
                None => D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: self.part },
            },
        }
    }
}

impl Spot {
    /// How large it is in texels, and how many of them a block is wide and high.
    fn extent(&self) -> ([u32; 3], u32) {
        let block = |format: DXGI_FORMAT| if compressed(format.0 as u32) { 4 } else { 1 };
        if let Some(rows) = &self.rows {
            let f = &rows.Footprint;
            return ([f.Width, f.Height, f.Depth], block(f.Format));
        }
        // SAFETY: a plain question about a live texture.
        let desc = unsafe { self.resource.GetDesc() };
        let level = self.part % u32::from(desc.MipLevels).max(1);
        let depth = if desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D { u32::from(desc.DepthOrArraySize) >> level } else { 1 };
        ([desc.Width as u32 >> level, desc.Height >> level, depth].map(|n| n.max(1)), block(desc.Format))
    }
}

/// Whether copies are cut to what they go into (`CLANCY_COPY_FIT=0`: they are not).
fn cuts() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("CLANCY_COPY_FIT").map_or(true, |v| v.trim() != "0"))
}

/// The part (`cut`; none: all) of something of the size `from` that has room in something of the size `to` from `at` on. None: nothing of it has.
/// Sizes and places are in texels, and each side's blocks are so many of its texels wide: a copy between a compressed texture and a plain one takes a
/// texel for a block.
///
/// The engine makes a character's decorations (tattoos, dirt, badges) block by block in one small texture for all levels, and copies all of that into
/// each level, the smaller ones too. The PC's cards need not do such a copy, and those levels then showed whatever had been in their memory.
fn room_for(to: ([u32; 3], u32), at: [u32; 2], from: ([u32; 3], u32), cut: Option<D3D12_BOX>) -> Option<Option<D3D12_BOX>> {
    let ([w, h, d], [x, y]) = (from.0, at);
    let given = cut.unwrap_or(D3D12_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: d });
    let end = |axis: usize, at: u32, first: u32, last: u32| {
        // (Depth has no blocks.)
        let (into, of) = if axis == 2 { (1, 1) } else { (to.1, from.1) };
        let room = to.0[axis].div_ceil(into).saturating_sub(at / into);
        let has = last.saturating_sub(first).div_ceil(of);
        if has <= room { Some(last) } else { (room > 0).then(|| (first + room * of).min(last)) }
    };
    let right = end(0, x, given.left, given.right)?;
    let bottom = end(1, y, given.top, given.bottom)?;
    let back = end(2, 0, given.front, given.back)?;
    let fits = (right, bottom, back) == (given.right, given.bottom, given.back);
    Some(if fits { cut } else { Some(D3D12_BOX { right, bottom, back, ..given }) })
}

/// `CLANCY_NATIVE_BLOCKS_TOLD=1`: the log has the first thousand copies of blocks that were made on the card (a character's tattoos, dirt and badges),
/// what the engine asked for and what is copied of it.
fn tell_of_blocks(to: &Spot, at: [u32; 2], from: &Spot, asked: Option<D3D12_BOX>, fits: &Option<Option<D3D12_BOX>>) {
    static LEFT: OnceLock<std::sync::atomic::AtomicI32> = OnceLock::new();
    let left = LEFT.get_or_init(|| std::sync::atomic::AtomicI32::new(if std::env::var("CLANCY_NATIVE_BLOCKS_TOLD").is_ok_and(|v| v.trim() == "1") { 1000 } else { 0 }));
    if left.load(Relaxed) <= 0 {
        return;
    }
    let (into, of) = (to.extent(), from.extent());
    if into.1 == 1 || of.1 != 1 || left.fetch_sub(1, Relaxed) <= 0 {
        return;
    }
    let plain = |b: &D3D12_BOX| [b.left, b.top, b.right, b.bottom];
    // SAFETY: plain questions about live textures.
    let what = |s: &Spot| unsafe { (s.resource.GetDesc(), s.resource.as_raw()) };
    let ((t, t_at), (f, f_at)) = (what(to), what(from));
    tracing::info!(
        "PC renderer: blocks into {t_at:p} ({}x{} with {} levels, format {}) part {} of {:?} at {at:?}, from {f_at:p} ({}x{} with {} levels, format {}) part {}: asked for {:?}, copied {:?}",
        t.Width, t.Height, t.MipLevels, t.Format.0, to.part, into.0, f.Width, f.Height, f.MipLevels, f.Format.0, from.part,
        asked.as_ref().map(plain), fits.as_ref().map(|c| c.as_ref().map(plain)),
    );
}

/// Places in the engine's description of one end of a copy.
mod end {
    pub(super) const OBJECT: usize = 8;
    /// Of a buffer: where its bytes begin. Of bytes of the processor's: how many there are.
    pub(super) const FROM: usize = 0x10;
    pub(super) const SIZE: usize = 0x18;
    /// left, top, front, right, bottom, back.
    pub(super) const BOX: usize = 0x20;
    pub(super) const PART: usize = 0x38;
}

impl Side {
    /// (levels, slices, planes)
    fn shape(&self) -> [u32; 3] {
        match self {
            Side::Ours(t) => [t.title.mips.max(1), t.title.slices(), t.planes.max(1)],
            Side::File(_, s) | Side::Rows(_, _, s) => *s,
        }
    }
    fn resource(&self) -> Option<&ID3D12Resource> {
        match self {
            Side::Ours(t) => Some(&t.resource),
            Side::File(t, _) => Some(t.resource()),
            Side::Rows(..) => None,
        }
    }
    /// Bytes of a texel or block of a plane.
    fn texel(&self, plane: u32) -> Option<u32> {
        let format = match self {
            Side::Ours(t) => t.format,
            // SAFETY: a plain query of a live texture.
            Side::File(t, _) => unsafe { t.resource().GetDesc() }.Format.0 as u32,
            Side::Rows(..) => return None,
        };
        // (Of depth with a stencil: four bytes and one.)
        Some(match (format, plane) {
            (19 | 44, 0) => 4,
            (19 | 44, _) => 1,
            _ => unit(format),
        })
    }
}

/// Says once for each pair that texels go bit for bit into a texture whose format reads them as other numbers (a picture gets wrong colours that way,
/// where the engine did not mean it).
fn other_numbers(to: &Tex, from: &Tex) {
    static SAID: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());
    let pair = (to.format, from.format);
    if family(pair.0) == family(pair.1) || compressed(pair.0) || compressed(pair.1) || to.depth() || from.depth() {
        return;
    }
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.len() < 32 && !said.contains(&pair) {
        said.push(pair);
        let (a, b) = (&to.title, &from.title);
        tracing::info!(
            "PC renderer: a copy bit for bit into another format: {} by {} of format {} <- {} by {} of format {}",
            a.width, a.height, pair.0, b.width, b.height, pair.1
        );
    }
}

/// Levels, slices and planes an engine's subresource number (all ones: everything) names of a texture of a shape: the first and how many.
fn parts(n: u32, [mips, slices, planes]: [u32; 3]) -> [[u32; 2]; 3] {
    if n == u32::MAX { [[0, mips], [0, slices], [0, planes]] } else { [[n % mips, 1], [n / mips % slices, 1], [n / (mips * slices) % planes, 1]] }
}

fn range([mips, slices, planes]: [[u32; 2]; 3]) -> Range {
    Range { mips, slices, planes }
}

/// Whether the engine's object is one of its textures.
unsafe fn is_texture(object: usize) -> bool {
    // SAFETY: the caller's: an engine's buffer or texture object.
    unsafe { get::<u16>(object + 0x10) & 0x1f80 == 0x980 }
}

/// Whether the engine's texture lies in memory row by row.
unsafe fn linear(object: usize) -> bool {
    // SAFETY: as above.
    let (how, kind) = unsafe { (get::<u16>(object + 0xe), get::<u8>(object + 0x10) >> 3 & 3) };
    (how == 0x100 || how >> 9 & 1 != 0) && matches!(kind, 1 | 2)
}

/// Where an object's bytes begin in the API's buffer.
pub(super) unsafe fn within(object: usize) -> u64 {
    // SAFETY: as above.
    unsafe { if get::<u16>(object + 0x10) & 0x2040 != 0 { u64::from(get::<u32>(object + 0x14)) } else { 0 } }
}

impl Recorder {
    /// Clears those of the context's targets `targets` has a bit for, and the depth and stencil, to the values the engine keeps with each
    /// texture.
    ///
    /// # Safety
    /// See [`Self::begin`].
    pub(crate) unsafe fn clear(&mut self, targets_of: u32, depth: bool, stencil: bool) {
        // SAFETY: the caller's; objects the engine has bound.
        unsafe {
            let of_depth = ctx!(self, at::DEPTH, usize);
            // (The engine clears a stencil only where there is one.)
            let stencil = stencil && of_depth != 0 && matches!(get::<u8>(get::<usize>(of_depth + 8) + 0x3f), 0x14 | 0x76);
            let depth = depth && of_depth != 0;
            let count = ctx!(self, at::TARGET_COUNT, u32).min(8);
            let mut targets = [0usize; 8];
            (0..count).filter(|i| targets_of >> i & 1 != 0).for_each(|i| targets[i as usize] = ctx!(self, at::TARGETS + 8 * i as usize));
            if targets == [0; 8] && !depth && !stencil || !self.begin() {
                return;
            }
            self.put(at::WORKED, 1u8);
            self.barriers();
            let (r, list) = (self.shared(), self.list());
            if let Err(why) = self.bind_targets(&list) {
                r.why(&format!("a clear: {why}"));
                return;
            }
            self.mark(clock::CLEARS, || "clears".into());
            self.tracker.emit(&list);
            let value = |view: usize| {
                let texture = get::<usize>(view + 8);
                let tracker = get::<usize>(get::<usize>(r.engine.trackers) + 8 * usize::from(get::<u16>(texture + 0x12)) - 8);
                tracker + 0x84 + 0x60 * usize::from(get::<u16>(tracker + 0x80))
            };
            for view in targets.into_iter().filter(|&v| v != 0) {
                match self.targets.get(&r.textures, view, false) {
                    Ok((_, t)) => list.ClearRenderTargetView(t.at, &get::<[f32; 4]>(value(view)), None),
                    Err(why) => r.why(&format!("a clear: {why}")),
                }
            }
            if depth || stencil {
                match self.targets.get(&r.textures, of_depth, true) {
                    Ok((_, t)) => {
                        // What a view only tests against is not cleared through it.
                        let writes = |plane: usize| t.bound.get(plane).is_some_and(|b| b.1 == Layout::Depth);
                        let mut what = D3D12_CLEAR_FLAGS(0);
                        what.0 |= if depth && writes(0) { D3D12_CLEAR_FLAG_DEPTH.0 } else { 0 };
                        what.0 |= if stencil && writes(1) { D3D12_CLEAR_FLAG_STENCIL.0 } else { 0 };
                        if depth && !writes(0) || stencil && t.bound.len() > 1 && !writes(1) {
                            r.counts.kept.fetch_add(1, Relaxed);
                        }
                        if what.0 != 0 {
                            let at = value(of_depth);
                            list.ClearDepthStencilView(t.at, what, get::<f32>(at), get::<u8>(at + 4), None::<&[RECT]>);
                        }
                    }
                    Err(why) => r.why(&format!("a clear: {why}")),
                }
            }
            self.worked = true;
            r.counts.clears.fetch_add(1, Relaxed);
            // (Texts for every target of every clear, and as a rule nobody reads them.)
            if listing::on() {
                // (Texts for every target of every clear, and as a rule nobody reads them.)
                if listing::on() {
                    let to: Vec<String> = self.bound.iter().map(|b| b.says()).collect();
                    self.note(|| format!("clear targets {targets_of:b} depth {depth} stencil {stencil} TO [{}]", to.join(" ")));
                }
            }
        }
    }

    /// Copies what the engine's description `from` names to what `to` names.
    ///
    /// # Safety
    /// See [`Self::begin`]; both are descriptions as the engine's copy function takes them.
    pub(crate) unsafe fn copy(&mut self, to: usize, from: usize) {
        // SAFETY: the caller's, all the way down.
        unsafe {
            if !self.begin() {
                return;
            }
            self.barriers();
            self.mark(clock::COPIES, || "copies".into());
            let r = self.shared();
            let of_processor = get::<i32>(from) == 1;
            let done = if of_processor && is_texture(get(to + end::OBJECT)) {
                self.rows_in(to, from)
            } else if of_processor {
                self.bytes_in(to, from)
            } else if is_texture(get(from + end::OBJECT)) {
                self.texels(to, from)
            } else {
                self.bytes(to, from)
            };
            match done {
                Ok(()) => r.counts.copies.fetch_add(1, Relaxed),
                Err(why) => return r.why(&format!("a copy: {why}")),
            };
            if listing::watches()
                && let Some(t) = r.textures.get(get::<usize>(to + end::OBJECT)).filter(|t| listing::watched(t.id))
            {
                tracing::info!("PC renderer: watched: tex{} copied into in frame {} (list {})", t.id, r.space.frames(), self.number);
            }
            if listing::on() {
                let of = |end: usize| {
                    let object = get::<usize>(end + end::OBJECT);
                    if of_processor && end == from {
                        "the processor's".to_owned()
                    } else {
                        r.textures.get(object).map_or_else(|| format!("{object:#x}"), |t| format!("tex{}", t.id))
                    }
                };
                let what = format!("copy {} <- {}", of(to), of(from));
                self.note(|| what);
            }
        }
    }

    /// Copies bytes from one title address to another.
    pub(crate) fn copy_bytes(&mut self, to: u64, from: u64, len: u64) -> Result<(), String> {
        let r = self.shared();
        let (mut to, mut from, mut len) = (r.space.title_address(to), r.space.title_address(from), len);
        self.reach("a copy", to, len);
        self.reach("a copy", from, len);
        let list = self.list();
        self.tracker.emit(&list);
        while len != 0 {
            let place = |a: u64| r.space.place_of_any(a).ok_or_else(|| "bytes outside the title's space".to_owned());
            let ((a, a_at), (b, b_at)) = (place(to)?, place(from)?);
            let run = r.space.run(to, len).min(r.space.run(from, len));
            // SAFETY: runs inside live buffers.
            unsafe { list.CopyBufferRegion(a, a_at, b, b_at, run) };
            self.worked = true;
            (to, from, len) = (to + run, from + run, len - run);
        }
        // (What reads them waits for the copy.)
        self.tracker.memory();
        Ok(())
    }

    /// Rows of a texture of ours into the title's memory at `address`: the card's copy, once the memory is shown to it.
    /// (`shown`: whether it is.)
    fn rows_to(&self, list: &ID3D12GraphicsCommandList7, t: &Tex, part: u32, rows: Rows, shown: Result<bool, String>) -> Result<(), String> {
        let (r, Rows { address, bytes, footprint }) = (self.shared(), rows);
        match shown {
            Ok(true) => {}
            Ok(false) => return Err("rows for the processor lie where the card has memory of its own".into()),
            Err(why) => return Err(format!("rows for the processor: {why}")),
        }
        let (buffer, at) = r.space.place(address).ok_or("rows for the processor outside the space")?;
        if at % u64::from(D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT) != 0 || r.space.room(address) < bytes {
            return Err(format!("rows for the processor at a place no copy goes to: {:#x}", at % 4096));
        }
        let to = Spot { resource: buffer.clone(), rows: Some(D3D12_PLACED_SUBRESOURCE_FOOTPRINT { Offset: at, Footprint: footprint }), part: 0 };
        let from = Spot { resource: t.resource.clone(), rows: None, part };
        // SAFETY: a texture at home, rows inside a live buffer over the title's memory.
        unsafe { list.CopyTextureRegion(&to.api(), 0, 0, 0, &from.api(), None) };
        r.textures.counts.rows.fetch_add(1, Relaxed);
        r.textures.counts.row_bytes.fetch_add(bytes, Relaxed);
        Ok(())
    }

    /// What the frame's lists wrote into textures that the title's processor reads in place is there for it when the frame is through.
    ///
    /// # Safety
    /// See [`Self::begin`].
    pub(crate) unsafe fn rows_in_place(&mut self) {
        // (What the open list wrote counts too: this goes behind it.)
        let own = self.tracker.written();
        self.r.textures.wrote(own);
        let mut written = self.r.textures.written();
        written.retain(|t| !rows_asked::leaves(t));
        rows_asked::frame();
        // SAFETY: the caller's.
        if written.is_empty() || !unsafe { self.begin() } {
            return;
        }
        // SAFETY: as above.
        unsafe { self.barriers() };
        written.iter().for_each(|t| self.tracker.visit(t, Range::whole(t)));
        self.mark(clock::ROWS, || "rows for the title's processor".into());
        let list = self.list();
        self.tracker.emit(&list);
        for t in &written {
            self.put_in_place(&list, t);
            self.tracker.after_visit(t, Range::whole(t));
        }
        self.tracker.memory();
        self.worked = true;
    }

    /// One of those, in a list that has it at home.
    pub(super) fn put_in_place(&self, list: &ID3D12GraphicsCommandList7, t: &Arc<Tex>) {
        // (One given up since it was written: nobody reads it there.)
        let Some(p) = t.in_place.as_ref().filter(|p| !p.given_up()) else { return };
        if rows_asked::leaves(t) {
            return;
        }
        let shown = p.show(&self.r.space);
        // A buffer of the card's lay there until now, and lists that still run may read it. (That memory goes between two frames, so what an
        // asynchronous list wrote is not looked for again before the next frame's end either.) Not every texture is written each frame: one that was
        // written once would never get there.
        if shown == Ok(false) && p.waits() {
            self.r.textures.counts.rows_later.fetch_add(1, Relaxed);
            self.r.textures.wrote(vec![t.clone()]);
            return;
        }
        if let Err(why) = self.rows_to(list, t, 0, p.rows, shown) {
            self.r.why_of(why.split(':').next().unwrap_or(&why), || format!("{why}: {:?} at {:#x}", t.title, p.rows.address));
        }
    }

    /// A level of a slice of a texture of ours for an item of the engine's, which its processor reads from: rows at its pitch.
    ///
    /// # Safety
    /// As [`Self::copy_item`].
    unsafe fn rows_of_item(&mut self, item: usize, t: &Arc<Tex>) -> Result<(), String> {
        // SAFETY: the caller's.
        let (to, level, slice, pitch) = unsafe { (get::<u64>(item + 0x18), get::<u32>(item + 0x40), get::<u32>(item + 0x44), get::<u32>(item + 0x58)) };
        let side = Side::Ours(t.clone());
        let [mips, slices, _] = side.shape();
        if level >= mips || slice >= slices {
            return Err(format!("level {level} of slice {slice} of a texture that has {mips} and {slices}"));
        }
        let (mut at, mut rows) = (D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(), 0);
        // SAFETY: plain questions about a live texture.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            t.resource.GetDevice(&mut device).map_err(err("a texture's device"))?;
            let device = device.ok_or("a texture without a device")?;
            device.GetCopyableFootprints(&t.resource.GetDesc(), level + slice * mips, 1, 0, Some(&mut at), Some(&mut rows), None, None);
        }
        if pitch < at.Footprint.RowPitch || !pitch.is_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT) {
            return Err(format!("rows {pitch} bytes apart, of {}", at.Footprint.RowPitch));
        }
        at.Footprint.RowPitch = pitch;
        let sides = [(&side, [[level, 1], [slice, 1], [0, 1]])];
        let list = self.visit(&sides);
        let bytes = u64::from(pitch) * u64::from(rows);
        // (Whose memory that is, or until when, nobody says.)
        let shown = self.shared().space.show(to, bytes, Wants::Always("rows for the processor"));
        let done = self.rows_to(&list, t, level + slice * mips, Rows { address: to, bytes, footprint: at.Footprint }, shown);
        self.leave(&sides);
        self.worked = true;
        done
    }

    /// The copy of one item of the engine's, for its processor: bytes to an address, from an object of its. (It copies the memory. What the card wrote
    /// into a texture is not there, but in ours.)
    ///
    /// # Safety
    /// See [`Self::begin`]; `item` is one of the engine's.
    pub(crate) unsafe fn copy_item(&mut self, item: usize) {
        // SAFETY: the caller's; the engine's own function for the address of its object.
        unsafe {
            let to = get::<u64>(item + 0x50);
            if to == 0 || !self.begin() {
                return;
            }
            self.barriers();
            self.mark(clock::COPIES, || "copies".into());
            let object = get::<usize>(item + 0x30);
            let api = get::<usize>(object + 0x20);
            let done = match self.shared().textures.get(api) {
                Some(t) => self.rows_of_item(item, &t),
                // (Nothing was drawn into it so far.)
                None if self.r.draws(api) => return,
                None => self.copy_bytes(to, (self.r.engine.address_of)(object), u64::from(get::<u32>(item + 0x24))),
            };
            match done {
                Ok(()) => _ = self.r.counts.copies.fetch_add(1, Relaxed),
                Err(why) => self.r.why(&format!("a copy: {why}")),
            }
        }
    }

    /// The title address of a buffer object's bytes, and how many it has.
    unsafe fn buffer_of(&self, object: usize) -> Result<(u64, u64), String> {
        // SAFETY: the caller's.
        unsafe {
            let bytes = u64::from(get::<u16>(object + 0xc) & 0xfff) * u64::from(get::<u32>(object + 8));
            match resources::what(get(object + 0x20)) {
                Some(What::Buffer { address, .. }) => Ok((address + within(object), bytes)),
                _ => Err("a buffer without a resource".into()),
            }
        }
    }

    unsafe fn bytes(&mut self, to: usize, from: usize) -> Result<(), String> {
        // SAFETY: the caller's.
        unsafe {
            let (a, a_len) = self.buffer_of(get(to + end::OBJECT))?;
            let (b, b_len) = self.buffer_of(get(from + end::OBJECT))?;
            let (a_at, b_at, size) = (get::<u64>(to + end::FROM), get::<u64>(from + end::FROM), get::<u64>(from + end::SIZE));
            let size = if size == u64::MAX { a_len.saturating_sub(a_at).min(b_len.saturating_sub(b_at)) } else { size };
            self.copy_bytes(a + a_at, b + b_at, size)
        }
    }

    /// Bytes of the processor's into a buffer.
    unsafe fn bytes_in(&mut self, to: usize, from: usize) -> Result<(), String> {
        // SAFETY: the caller's; the processor's bytes are there for the call.
        unsafe {
            let (address, _) = self.buffer_of(get(to + end::OBJECT))?;
            let (mut address, mut len) = (address + get::<u64>(to + end::FROM), get::<u64>(from + end::FROM));
            let r = self.shared();
            let (m, mut at) = r.uploads.take(len, 16)?;
            std::ptr::copy_nonoverlapping(get::<*const u8>(from + end::OBJECT), (m.cpu + at as usize) as *mut u8, len as usize);
            self.reach("an update", address, len);
            let list = self.list();
            self.tracker.emit(&list);
            while len != 0 {
                let (buffer, place) = r.space.place_of_any(address).ok_or("bytes outside the title's space")?;
                let run = len.min(r.space.room(address));
                list.CopyBufferRegion(buffer, place, &m.resource, at, run);
                self.worked = true;
                (address, at, len) = (address + run, at + run, len - run);
            }
            self.tracker.memory();
            Ok(())
        }
    }

    /// Rows of the processor's into a texture.
    unsafe fn rows_in(&mut self, to: usize, from: usize) -> Result<(), String> {
        // SAFETY: the caller's; the processor's rows are there for the call.
        unsafe {
            let object = get::<usize>(to + end::OBJECT);
            let to_side = self.side(object, true)?;
            let [left, top, front, right, bottom, back] = get::<[u32; 6]>(to + end::BOX);
            let n = get::<u32>(to + end::PART);
            let format = pc_format(u32::from(get::<u8>(object + 0x3f)));
            let block = if compressed(format) { 4 } else { 1 };
            let row = u64::from(get::<u32>(from + end::SIZE));
            let (width, rows, layers) = (right.wrapping_sub(left), bottom.wrapping_sub(top).div_ceil(block), back.wrapping_sub(front));
            if row == 0 || width == 0 || rows == 0 || layers == 0 {
                return Ok(());
            }
            let pitch = row.next_multiple_of(256);
            let r = self.shared();
            let (m, at) = r.uploads.take(pitch * u64::from(rows) * u64::from(layers), 512)?;
            let source = get::<usize>(from + end::OBJECT);
            for i in 0..u64::from(rows) * u64::from(layers) {
                std::ptr::copy_nonoverlapping((source + (i * row) as usize) as *const u8, (m.cpu + (at + i * pitch) as usize) as *mut u8, row as usize);
            }
            let rows = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: at,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Format: DXGI_FORMAT(format as i32),
                    Width: width.next_multiple_of(block),
                    Height: (bottom - top).next_multiple_of(block),
                    Depth: layers,
                    RowPitch: pitch as u32,
                },
            };
            let from_spot = Spot { resource: m.resource.clone(), rows: Some(rows), part: 0 };
            let part = parts(n, to_side.shape()).map(|[first, _]| [first, 1]);
            self.fits(&to_side, part[2][0], &from_spot)?;
            let to_spot = self.spot(&to_side, part.map(|p| p[0]))?;
            let list = self.visit(&[(&to_side, part)]);
            list.CopyTextureRegion(&to_spot.api(), left, top, front, &from_spot.api(), None);
            self.wrote(&to_side);
            self.leave(&[(&to_side, part)]);
            Ok(())
        }
    }

    /// Texels of one texture into another.
    unsafe fn texels(&mut self, to: usize, from: usize) -> Result<(), String> {
        // SAFETY: the caller's.
        unsafe {
            let from_side = self.side(get(from + end::OBJECT), false)?;
            let to_side = self.side(get(to + end::OBJECT), true)?;
            // (What shaders wrote into it may not be there yet, and the engine does not always say so: see `waits_for_blocks`.)
            if matches!(&from_side, Side::Ours(t) if t.title.flags & UNORDERED != 0) {
                self.tracker.memory();
            }
            let (n_to, n_from) = (get::<u32>(to + end::PART), get::<u32>(from + end::PART));
            let all = n_to == u32::MAX || n_from == u32::MAX;
            if all
                && let (Side::Ours(a), Side::Ours(b)) = (&to_side, &from_side)
                && a.id != b.id
                && a.title == (Shape { flags: a.title.flags, format: a.title.format, ..b.title })
                && family(a.format) == family(b.format)
            {
                let whole = |s: &Side| parts(u32::MAX, s.shape());
                let sides = [(&to_side, whole(&to_side)), (&from_side, whole(&from_side))];
                self.visit(&sides).CopyResource(&a.resource, &b.resource);
                self.wrote(&to_side);
                self.leave(&sides);
                return Ok(());
            }
            let [x, y] = get::<[u32; 2]>(to + end::BOX);
            let b = get::<[u32; 6]>(from + end::BOX);
            let cut = (b[0] != b[3] || b[1] != b[4] || b[2] != b[5]).then_some(D3D12_BOX { left: b[0], top: b[1], front: b[2], right: b[3], bottom: b[4], back: b[5] });
            let (into, of) = (parts(n_to, to_side.shape()), parts(n_from, from_side.shape()));
            // As many as both have, from the first each names.
            let counts: [u32; 3] = std::array::from_fn(|i| into[i][1].min(of[i][1]));
            let (into, of) = ([0, 1, 2].map(|i| [into[i][0], counts[i]]), [0, 1, 2].map(|i| [of[i][0], counts[i]]));
            let sides = [(&to_side, into), (&from_side, of)];
            let mut spots = Vec::new();
            for p in 0..counts[2] {
                for s in 0..counts[1] {
                    for m in 0..counts[0] {
                        let a = self.spot(&to_side, [into[0][0] + m, into[1][0] + s, into[2][0] + p])?;
                        let b = self.spot(&from_side, [of[0][0] + m, of[1][0] + s, of[2][0] + p])?;
                        self.fits(&to_side, into[2][0] + p, &b)?;
                        self.fits(&from_side, of[2][0] + p, &a)?;
                        if let (Some(x), Some(y)) = (to_side.texel(into[2][0] + p), from_side.texel(of[2][0] + p))
                            && x != y
                        {
                            return Err(format!("texels of {y} bytes into some of {x}"));
                        }
                        spots.push((a, b));
                    }
                }
            }
            if let (Side::Ours(a), Side::Ours(b)) = (&to_side, &from_side) {
                other_numbers(a, b);
            }
            // (Depth and textures of several samples are copied whole.)
            let whole_only = [&to_side, &from_side].iter().any(|s| matches!(s, Side::Ours(t) if t.depth() || t.title.samples > 1));
            let cut = match cut {
                Some(c) if whole_only => {
                    let Side::Ours(t) = &from_side else { return Err("part of a depth texture from memory".into()) };
                    let m = of[0][0];
                    let whole = [c.left, c.top, x, y] == [0; 4] && u64::from(c.right) >= (t.title.width >> m).max(1) && c.bottom >= (t.title.height >> m).max(1);
                    if !whole {
                        return Err("part of a depth texture, or of one with samples".into());
                    }
                    None
                }
                cut => cut,
            };
            let list = self.visit(&sides);
            for (a, b) in &spots {
                let fits = if whole_only || !cuts() { Some(cut) } else { room_for(a.extent(), [x, y], b.extent(), cut) };
                tell_of_blocks(a, [x, y], b, cut, &fits);
                let Some(cut) = fits else { continue };
                list.CopyTextureRegion(&a.api(), x, y, 0, &b.api(), cut.as_ref().map(std::ptr::from_ref));
            }
            self.wrote(&to_side);
            self.leave(&sides);
            Ok(())
        }
    }

    /// A new texture of ours begins as the one of the files that it takes the place of.
    fn filled_from(&mut self, new: &Arc<Tex>, file: &ID3D12Resource) {
        // SAFETY: plain queries of live textures.
        let (a, b) = unsafe { (new.resource.GetDesc(), file.GetDesc()) };
        let shape = |d: &D3D12_RESOURCE_DESC| (d.Dimension, d.Width, d.Height, d.DepthOrArraySize, d.MipLevels);
        if shape(&a) != shape(&b) || family(new.format) != family(b.Format.0 as u32) {
            return self.r.why("a texture of the files' that is copied into, of another shape than its object");
        }
        let side = Side::Ours(new.clone());
        let sides = [(&side, parts(u32::MAX, side.shape()))];
        let list = self.visit(&sides);
        // SAFETY: two textures of one shape; whoever gave the file's keeps it until the list has run.
        unsafe { list.CopyResource(&new.resource, file) };
        self.wrote(&side);
        self.leave(&sides);
    }

    /// What an engine's texture is for a copy.
    unsafe fn side(&mut self, object: usize, written: bool) -> Result<Side, String> {
        // SAFETY: the caller's.
        unsafe {
            let api = get::<usize>(object + 0x20);
            let r = self.shared();
            if linear(object) {
                let Some(What::Buffer { address, .. }) = resources::what(api) else { return Err("rows of a texture without a buffer".into()) };
                let slices = if get::<u8>(object + 0x3e) == 3 { 1 } else { u32::from(get::<u16>(object + 0x3c)) };
                let planes = if matches!(get::<u8>(object + 0x3f), 0x14 | 0x76) { 2 } else { 1 };
                return Ok(Side::Rows(object, address, [u32::from(get::<u8>(object + 0x42)).max(1), slices.max(1), planes]));
            }
            if let Some(t) = r.textures.get(api).or_else(|| (!written).then(|| r.views.stand_in_for(api)).flatten()) {
                return Ok(Side::Ours(t));
            }
            let Some(What::Texture { desc, address }) = resources::what(api) else { return Err("a texture that is none".into()) };
            let shape = Shape::of(&desc);
            // (One of the files' has a handle where others have an address.)
            let handle = Some(address).filter(|&a| files::is_handle(a));
            if written || shape.drawn() {
                let t = r.textures.of(api, &desc).ok_or("a texture that could not be made")?;
                if !shape.drawn() {
                    // From now on it is what we copy into it, not what the game's files say; and what is not copied into stays as they say.
                    let file = match handle {
                        Some(h) => r.views.whole_file(h),
                        // (One nobody has looked at yet is filled by copies alone.)
                        None => r.views.whole_in_memory(address, &desc, true),
                    };
                    if let Some(file) = file {
                        self.filled_from(&t, file.resource());
                    }
                    r.textures.copied(address, api);
                    r.views.became_ours(api, address);
                    r.textures.counts.taken_over.fetch_add(1, Relaxed);
                }
                return Ok(Side::Ours(t));
            }
            let t = match handle {
                Some(h) => r.views.whole_file(h).ok_or("a texture of the files' that is not there")?,
                None => r.views.whole_in_memory(address, &desc, false).ok_or("a texture in memory that is not there")?,
            };
            let d = t.resource().GetDesc();
            Ok(Side::File(t, [u32::from(d.MipLevels), if shape.volume() { 1 } else { u32::from(d.DepthOrArraySize) }, 1]))
        }
    }

    /// A level, slice and plane of a side.
    unsafe fn spot(&self, side: &Side, [mip, slice, plane]: [u32; 3]) -> Result<Spot, String> {
        let [mips, slices, _] = side.shape();
        let Side::Rows(object, address, _) = side else {
            let resource = side.resource().expect("a texture").clone();
            return Ok(Spot { resource, rows: None, part: mip + mips * (slice + slices * plane) });
        };
        // As the engine lays it out: the resource, the kind, the offset, the format, width, height, depth and the rows' pitch.
        let whole = [0u16, 0, 0xf000];
        let mut said = [0u64; 6];
        (self.r.engine.location)(&raw mut said, &raw const whole, mip, slice, plane, *object);
        let half = |i: usize| (said[i / 2] >> (32 * (i % 2))) as u32;
        if half(2) != 1 {
            return Err("rows the engine does not lay out".into());
        }
        let format = pc_format(half(6));
        let block = if compressed(format) { 4 } else { 1 };
        let [width, height, depth, pitch] = [half(7).max(1).next_multiple_of(block), half(8).max(1).next_multiple_of(block), half(9).max(1), half(10)];
        let at = address + said[2];
        self.reach("rows of a texture", at, u64::from(pitch) * u64::from(height / block) * u64::from(depth));
        let (buffer, offset) = self.r.space.place_of_any(at).ok_or("rows outside the title's space")?;
        Ok(Spot {
            resource: buffer.clone(),
            rows: Some(D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: offset,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT(format as i32), Width: width, Height: height, Depth: depth, RowPitch: pitch },
            }),
            part: 0,
        })
    }

    /// Whether rows have the texels of a side's plane.
    fn fits(&self, side: &Side, plane: u32, other: &Spot) -> Result<(), String> {
        let (Some(bytes), Some(rows)) = (side.texel(plane), &other.rows) else { return Ok(()) };
        let format = rows.Footprint.Format.0 as u32;
        if unit(format) == bytes { Ok(()) } else { Err(format!("rows of format {format} for texels of {bytes} bytes")) }
    }

    /// Brings the parts of our textures home for a copy; the list to record it in.
    fn visit(&mut self, sides: &[(&Side, [[u32; 2]; 3])]) -> ID3D12GraphicsCommandList7 {
        for (side, part) in sides {
            if let Side::Ours(t) = side {
                self.tracker.visit(t, range(*part));
            }
        }
        let list = self.list();
        self.tracker.emit(&list);
        list
    }

    fn wrote(&mut self, side: &Side) {
        if let Side::Ours(t) = side {
            self.tracker.wrote(t);
        }
    }

    fn leave(&mut self, sides: &[(&Side, [[u32; 2]; 3])]) {
        for (side, part) in sides {
            if let Side::Ours(t) = side {
                self.tracker.after_visit(t, range(*part));
            }
        }
        // (What reads it waits for the copy.)
        self.tracker.memory();
        self.worked = true;
    }

    /// Our heap for a query object of the engine's, and the kind of its queries.
    unsafe fn query_heap(&self, q: usize) -> Result<(ID3D12QueryHeap, D3D12_QUERY_TYPE), String> {
        // SAFETY: the caller's.
        let (theirs, count, kind) = unsafe { (get::<usize>(q + 0x58), get::<u32>(q + 8), get::<i32>(q + 0x68)) };
        let mut all = self.r.queries.theirs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = all.get(&(theirs, count, kind)) {
            return Ok((h.clone(), D3D12_QUERY_TYPE(kind)));
        }
        let desc = D3D12_QUERY_HEAP_DESC {
            Type: match D3D12_QUERY_TYPE(kind) {
                D3D12_QUERY_TYPE_OCCLUSION | D3D12_QUERY_TYPE_BINARY_OCCLUSION => D3D12_QUERY_HEAP_TYPE_OCCLUSION,
                D3D12_QUERY_TYPE_TIMESTAMP => D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                _ => return Err(format!("queries of kind {kind}")),
            },
            Count: count,
            NodeMask: 0,
        };
        let mut h: Option<ID3D12QueryHeap> = None;
        // SAFETY: a plain creation.
        unsafe { self.r.device.CreateQueryHeap(&desc, &mut h) }.map_err(err("a heap for queries"))?;
        let h = h.ok_or("no heap for queries")?;
        all.insert((theirs, count, kind), h.clone());
        Ok((h, D3D12_QUERY_TYPE(kind)))
    }

    /// Query `i` of the engine's query object `q` begins (one of time has no beginning).
    ///
    /// # Safety
    /// See [`Self::begin`]; `q` is a query object of the engine's.
    pub(crate) unsafe fn begin_query(&mut self, q: usize, i: u32) {
        // SAFETY: the caller's; the engine's own function for the place of a query.
        unsafe {
            if get::<u8>(q + 0x3a) == 2 {
                return;
            }
            let n = (self.r.engine.query_begins)(get(q + 0x40), i, self.ctx + at::QUERIES);
            self.query_begins_at(q, n);
        }
    }

    /// A query of `q` begins at place `n` of its heap.
    ///
    /// # Safety
    /// As [`Self::begin_query`].
    pub(crate) unsafe fn query_begins_at(&mut self, q: usize, n: u32) {
        // SAFETY: the caller's.
        unsafe {
            if !self.begin() {
                return;
            }
            match self.query_heap(q) {
                Ok((heap, kind)) => {
                    self.list().BeginQuery(&heap, kind, n);
                    self.asking.push(Asking { heap, kind, n });
                    self.worked = true;
                }
                Err(why) => self.r.why(&why),
            }
        }
    }

    /// The query of `q` at place `n` ends.
    ///
    /// # Safety
    /// As [`Self::begin_query`].
    pub(crate) unsafe fn query_ends_at(&mut self, q: usize, n: u32) {
        // SAFETY: the caller's.
        unsafe {
            match self.query_heap(q) {
                Ok((heap, kind)) => match self.asking.iter().position(|a| a.n == n && a.heap == heap) {
                    Some(k) => {
                        self.asking.swap_remove(k);
                        self.list().EndQuery(&heap, kind, n);
                    }
                    None if kind == D3D12_QUERY_TYPE_TIMESTAMP => {
                        if self.begin() {
                            self.list().EndQuery(&heap, kind, n);
                            self.worked = true;
                        }
                    }
                    None => self.r.why("a query that ended in another list than it began in"),
                },
                Err(why) => self.r.why(&why),
            }
        }
    }

    /// It ends.
    ///
    /// # Safety
    /// As [`Self::begin_query`]; it is none of time (the engine writes those itself).
    pub(crate) unsafe fn end_query(&mut self, q: usize, i: u32) {
        // SAFETY: as above.
        unsafe {
            let n = (self.r.engine.query_ends)(get(q + 0x40), i, self.ctx + at::QUERIES);
            self.query_ends_at(q, n);
            (self.r.engine.query_ended)(ctx!(self, at::SEGMENT, usize), self.ctx + at::SEGMENT_ROOM, i);
        }
    }

    /// The card writes what its clock says to place `i` of the query object `q`, which is one of time.
    ///
    /// # Safety
    /// As [`Self::begin_query`].
    pub(crate) unsafe fn end_time(&mut self, q: usize, i: u32) {
        /// Where such an object has its answers.
        const ANSWERS: usize = 0x58;
        // SAFETY: the caller's; the engine's own function that notes who was asked.
        unsafe {
            let to = get::<u64>(q + ANSWERS) + 8 * u64::from(i);
            if self.begin() {
                let r = self.shared();
                self.barriers();
                let list = self.list();
                self.tracker.emit(&list);
                self.reach("a clock's result", to, 8);
                match (r.queries.clock(&r.device), r.space.place_of_any(to)) {
                    (Ok((heap, n)), Some((buffer, at))) => {
                        list.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, n);
                        list.ResolveQueryData(&heap, D3D12_QUERY_TYPE_TIMESTAMP, n, 1, buffer, at);
                        self.tracker.memory();
                        self.worked = true;
                    }
                    (Err(why), _) => r.why(&why),
                    (_, None) => r.why("a clock's answer outside the space"),
                }
            }
            (self.r.engine.time_ended)(ctx!(self, at::SEGMENT, usize), self.ctx + at::SEGMENT_ROOM, i);
        }
    }

    /// Ends the queries that are open: the list is about to.
    pub(super) fn end_queries(&mut self, list: &ID3D12GraphicsCommandList7) {
        for a in self.asking.drain(..) {
            self.r.why("a list that ended with a query open");
            // SAFETY: begun in this list.
            unsafe { list.EndQuery(&a.heap, a.kind, a.n) };
        }
    }

    /// The answers of a query object go to its buffer.
    ///
    /// # Safety
    /// As [`Self::begin_query`].
    pub(crate) unsafe fn resolve_queries(&mut self, q: usize) {
        // SAFETY: as above.
        unsafe {
            if get::<u8>(q + 0x3a) == 2 {
                return;
            }
            let mut runs = Vec::new();
            match get::<usize>(q + 0x40) {
                0 => {
                    // A byte says for each whether it was asked. (The last run ends with one that was not, as in the engine.)
                    let (count, asked) = (get::<u32>(q + 8), get::<usize>(q + 0x48));
                    let mut from = 0;
                    for i in 0..count {
                        if get::<u8>(asked + i as usize) == 0 {
                            if i > from {
                                runs.push((from, i - from));
                            }
                            from = i + 1;
                        }
                    }
                }
                places => runs.push((0, get::<u32>(places + 0x30))),
            }
            runs.retain(|r| r.1 != 0);
            if runs.is_empty() || !self.begin() {
                return;
            }
            let r = self.shared();
            let (heap, kind) = match self.query_heap(q) {
                Ok(h) => h,
                Err(why) => return r.why(&why),
            };
            let Some(What::Buffer { address, .. }) = resources::what(get(q + 0x60)) else {
                return r.why("answers to queries without a buffer");
            };
            self.barriers();
            let list = self.list();
            self.tracker.emit(&list);
            for (from, count) in runs {
                let to = address + 8 * u64::from(from);
                self.reach("a query's result", to, 8 * u64::from(count));
                match r.space.place_of_any(to) {
                    Some((buffer, at)) => list.ResolveQueryData(&heap, kind, from, count, buffer, at),
                    None => r.why("answers to queries outside the space"),
                }
            }
            self.tracker.memory();
            self.worked = true;
        }
    }
}

/// Lists on many threads take room at once: no two get the same bytes, and no more is made than they need.
#[cfg(test)]
#[test]
fn room_for_many_lists_at_once_is_everybodys_own() {
    let Some(gpu) = crate::render::testgpu::Gpu::get() else { return };
    const EACH: u64 = CHUNK / 5;
    let uploads = Uploads::new(&gpu.device);
    let mut all: Vec<(Arc<Mapped>, u64)> = std::thread::scope(|s| {
        let threads: Vec<_> = (0..8).map(|_| s.spawn(|| (0..10).map(|_| uploads.take(EACH, 256).unwrap()).collect::<Vec<_>>())).collect();
        threads.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    all.sort_by_key(|(m, at)| (Arc::as_ptr(m) as usize, *at));
    assert!(all.iter().all(|(_, at)| at + EACH <= CHUNK && at % 256 == 0));
    assert!(all.windows(2).all(|w| !Arc::ptr_eq(&w[0].0, &w[1].0) || w[0].1 + EACH <= w[1].1), "two have the same bytes");
    let c = uploads.chunks.lock().unwrap();
    // (Each full one has all it can hold; one that was made and not needed waits for the next: at most one of each other thread's.)
    assert!((80usize.div_ceil(5)..=80 / 4).contains(&(c.used.len() + 1)), "{} full", c.used.len());
    assert!(c.free.len() < 8 && c.free.iter().all(|f| !all.iter().any(|(m, _)| Arc::ptr_eq(m, f))), "{} beside", c.free.len());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::testgpu::{Gpu, committed};

    fn of(cut: Option<D3D12_BOX>) -> Option<[u32; 6]> {
        cut.map(|c| [c.left, c.top, c.front, c.right, c.bottom, c.back])
    }

    #[test]
    fn a_copy_is_cut_to_what_it_goes_into() {
        let scratch = ([32, 32, 1], 1);
        let level = |n: u32| ([n, n, 1], 4);
        // What fits stays as it was said.
        assert_eq!(room_for(level(128), [0, 0], scratch, None).map(of), Some(None));
        let part = D3D12_BOX { left: 4, top: 0, front: 0, right: 8, bottom: 4, back: 1 };
        assert_eq!(room_for(level(16), [0, 0], scratch, Some(part)).map(of), Some(Some([4, 0, 0, 8, 4, 1])));
        // A texel goes into a block; the last levels are smaller than one.
        for (size, blocks) in [(64, 16), (16, 4), (8, 2), (4, 1), (2, 1), (1, 1)] {
            assert_eq!(room_for(level(size), [0, 0], scratch, None).map(of), Some(Some([0, 0, 0, blocks, blocks, 1])), "{size}");
        }
        assert_eq!(room_for(level(16), [8, 4], scratch, None).map(of), Some(Some([0, 0, 0, 2, 3, 1])));
        assert_eq!(room_for(level(16), [16, 0], scratch, None).map(of), None);
        // The other way round, and with a depth.
        assert_eq!(room_for(([4, 2, 1], 1), [0, 0], level(32), None).map(of), Some(Some([0, 0, 0, 16, 8, 1])));
        assert_eq!(room_for(([8, 8, 2], 1), [0, 0], ([8, 8, 4], 1), None).map(of), Some(Some([0, 0, 0, 8, 8, 2])));
    }

    /// The levels of a compressed texture get their blocks from one small texture for all of them, and the driver has nothing against it.
    #[test]
    fn the_small_levels_of_a_decoration_get_their_blocks() {
        let Some(gpu) = Gpu::get() else { return };
        let texture = |format, size: u32, levels: u16| {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: size.into(),
                Height: size,
                DepthOrArraySize: 1,
                MipLevels: levels,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: a plain creation.
            unsafe { gpu.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made) }.unwrap();
            made.unwrap()
        };
        const PITCH: u32 = 512;
        let scratch = texture(DXGI_FORMAT_R32G32B32A32_UINT, 32, 1);
        let decoration = texture(DXGI_FORMAT_BC7_UNORM, 128, 8);
        let buffer = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, u64::from(PITCH) * 32, D3D12_RESOURCE_FLAG_NONE);
        // (Each block says where it lay.)
        let block = |x: u32, y: u32| [0x40 | x, y, 0x5a5a_0000 | x << 8 | y, 7];
        let bytes: Vec<u8> = (0..32).flat_map(|y| (0..32).flat_map(move |x| block(x, y))).flat_map(u32::to_le_bytes).collect();
        gpu.write_buffer(&buffer, 0, &bytes);
        gpu.copy_rows(&scratch, &buffer, DXGI_FORMAT_R32G32B32A32_UINT, [32, 32], PITCH, true);
        let from = Spot { resource: scratch, rows: None, part: 0 };
        for level in 0..8u32 {
            let to = Spot { resource: decoration.clone(), rows: None, part: level };
            let cut = room_for(to.extent(), [0, 0], from.extent(), None).unwrap();
            let blocks = (32 >> level).max(1);
            let texels = blocks * 4;
            let rows = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_BC7_UNORM, Width: texels, Height: texels, Depth: 1, RowPitch: PITCH },
            };
            let back = Spot { resource: buffer.clone(), rows: Some(rows), part: 0 };
            // SAFETY: textures at home (each list leaves them so), rows inside the buffer; all of it lives until the list has run.
            gpu.run(|l| unsafe { l.CopyTextureRegion(&to.api(), 0, 0, 0, &from.api(), cut.as_ref().map(std::ptr::from_ref)) });
            gpu.run(|l| unsafe { l.CopyTextureRegion(&back.api(), 0, 0, 0, &to.api(), None) });
            let there = gpu.read_buffer(&buffer, 0, u64::from(PITCH) * 32);
            for (x, y) in (0..blocks).flat_map(|y| (0..blocks).map(move |x| (x, y))) {
                let at = (y * PITCH + x * 16) as usize;
                let is: Vec<u8> = block(x, y).into_iter().flat_map(u32::to_le_bytes).collect();
                assert_eq!(there[at..at + 16], is, "level {level}, block {x} {y}");
            }
        }
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }
}
