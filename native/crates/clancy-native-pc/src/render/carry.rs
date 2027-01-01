//! What the processor writes for the card where it cannot write the card's memory in place (`docs/PC_RENDER.md`, "Without Resizable BAR").
//!
//! Then the memory behind the engine's buffers is the card's alone. The bytes go into ordinary memory the card can read, and from there a queue of
//! our own copies them to where they belong. Whoever submits lists lets their queue wait for what was written until then ([`Carrier::before`]), so a
//! list finds what the engine wrote before it was submitted, as where the processor writes in place.
//!
//! Some 70 writes with 10 MiB make up a frame. They are gathered for a moment and copied by a thread that does nothing else ([`Carrier::work`]), or at
//! the latest when lists are submitted.
//!
//! There are some ten such batches a frame, most of them far smaller than the pieces of memory they wait in. With a piece for each, all that are kept are soon
//! on their way, and the next one is made while everybody who writes stands behind it, for milliseconds. So a batch goes on in the piece the one before it
//! ended in ([`Books::take`]), and pieces are made and let go of under no lock that others need. `CLANCY_NATIVE_COPY_ROOM_SHARED=0`: a piece for each.
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::mirror::Mirror;
use crate::d3d::err;

/// The bytes wait for their copy in pieces of memory of this size.
const CHUNK: u64 = 8 << 20;
/// Who writes so much sends it himself, without waiting for others.
const FULL: u64 = 32 << 20;
/// The most that is on its way at once: who writes more waits for the card.
const MOST: u64 = 256 << 20;
/// So many pieces of memory stay when nothing is in them.
const KEPT: usize = 8;
/// So long others may come with the first.
const GATHER: Duration = Duration::from_micros(300);

const SHARED: &str = "CLANCY_NATIVE_COPY_ROOM_SHARED";

struct Chunk {
    buffer: ID3D12Resource,
    cpu: usize,
}

/// One copy: where to, and where its bytes wait.
struct Piece {
    to: ID3D12Resource,
    at: u64,
    chunk: usize,
    from: u64,
    len: u64,
    /// It lies over one before it, which has to be over first.
    behind: bool,
}

/// What goes with the next list.
#[derive(Default)]
struct Batch {
    /// (Another batch may have its bytes in the first or the last of them, too.)
    chunks: Vec<Arc<Chunk>>,
    /// Of the last one.
    used: u64,
    pieces: Vec<Piece>,
    /// Where the pieces go since the last one that lay over another, by title address. None of them lies over another.
    places: BTreeMap<u64, u64>,
    bytes: u64,
    /// Who still puts his bytes into a chunk.
    writers: Arc<AtomicU32>,
}

impl Batch {
    /// Its next piece needs another chunk.
    fn is_full(&self) -> bool {
        self.chunks.is_empty() || self.used >= CHUNK
    }

    /// Notes where a piece goes, and says whether it lies over one that was noted.
    fn lies_over(&mut self, address: u64, len: u64) -> bool {
        // (The last that begins before our end: as none lies over another, none ends later.)
        let over = self.places.range(..address + len).next_back().is_some_and(|(&at, &n)| at + n > address);
        if over {
            self.places.clear();
        }
        self.places.insert(address, len);
        over
    }
}

#[derive(Default)]
struct Books {
    batch: Batch,
    free: Vec<Chunk>,
    /// The thread that sends sleeps until somebody wakes it.
    asleep: bool,
}

impl Books {
    /// Takes what was gathered. `shares`: the next batch goes on in the chunk this one ended in, behind its bytes.
    fn take(&mut self, shares: bool) -> Batch {
        let all = std::mem::take(&mut self.batch);
        if shares && !all.is_full() {
            self.batch.chunks.extend(all.chunks.last().cloned());
            self.batch.used = all.used;
        }
        all
    }
}

struct List {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList7,
}

struct Sent {
    value: u64,
    bytes: u64,
    chunks: Vec<Arc<Chunk>>,
    lists: Vec<List>,
}

/// What the queue was given.
#[derive(Default)]
struct Under {
    sent: VecDeque<Sent>,
    bytes: u64,
    lists: Vec<List>,
    /// The last value the fence was asked for.
    value: u64,
}

/// See the module.
pub(super) struct Carrier {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    books: Mutex<Books>,
    some: Condvar,
    /// Batches share chunks, and those are made and let go of while nobody stands behind the books or [`Self::under`].
    shares: bool,
    /// Somebody makes a chunk without the books. (Taken before them.)
    makes: Mutex<()>,
    /// The frames' data, where the card has its like of them: each part of it.
    mirrors: OnceLock<Vec<Mirror>>,
    /// (One batch after the other, and the fence's values go up. Taken before the books.)
    under: Mutex<Under>,
    /// As [`Under::value`], for who has no lock.
    told: AtomicU64,
    /// Lists for this queue have barriers in them ([`super::card::copy_barriers`]).
    barriers: bool,
    /// Handed in.
    lists: AtomicU64,
    pieces: AtomicU64,
    bytes: AtomicU64,
    over: AtomicU64,
    waits: AtomicU64,
    held_up: AtomicU64,
    /// Chunks made, and the longest that took (microseconds).
    made: AtomicU64,
    made_most: AtomicU64,
    /// Of the frames' data.
    stretches: AtomicU64,
    their_bytes: AtomicU64,
}

impl Carrier {
    pub(super) fn new(device: &ID3D12Device) -> Result<Carrier, String> {
        // SAFETY: plain creations.
        let (queue, fence) = unsafe {
            let desc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COPY, Priority: D3D12_COMMAND_QUEUE_PRIORITY_HIGH.0, ..Default::default() };
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&desc).map_err(err("the queue for what the processor writes"))?;
            (queue, device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(err("its fence"))?)
        };
        Ok(Carrier {
            device: device.clone(),
            queue,
            fence,
            books: Mutex::default(),
            some: Condvar::new(),
            shares: super::stays_on(SHARED),
            makes: Mutex::default(),
            mirrors: OnceLock::new(),
            under: Mutex::default(),
            told: AtomicU64::new(0),
            barriers: super::card::copy_barriers(),
            lists: AtomicU64::new(0),
            pieces: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            over: AtomicU64::new(0),
            waits: AtomicU64::new(0),
            held_up: AtomicU64::new(0),
            made: AtomicU64::new(0),
            made_most: AtomicU64::new(0),
            stretches: AtomicU64::new(0),
            their_bytes: AtomicU64::new(0),
        })
    }

    /// What is marked there goes along from now on. (Once.)
    pub(super) fn mirrors(&self, mirrors: Vec<Mirror>) {
        let _ = self.mirrors.set(mirrors);
    }

    fn books(&self) -> MutexGuard<'_, Books> {
        self.books.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn under(&self) -> MutexGuard<'_, Under> {
        self.under.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The bytes at `from` are to be at byte `at` of `to`, which is title address `address`, for lists that are submitted from now on. They may change
    /// as soon as this returns. `Ok(true)`: so much waits that somebody should send it.
    ///
    /// # Safety
    /// `from` is readable for `len` bytes, and `to` has as many from `at` on.
    pub(super) unsafe fn put(&self, to: &ID3D12Resource, at: u64, address: u64, from: *const u8, len: u64) -> Result<bool, String> {
        let (mut done, mut full) = (0, false);
        while done < len {
            let (cpu, n, writers, wake) = {
                let mut b = self.books();
                while self.shares && b.batch.is_full() && b.free.is_empty() {
                    drop(b);
                    self.make_room(1)?;
                    b = self.books();
                }
                let b = &mut *b;
                if b.batch.is_full() {
                    let chunk = b.free.pop().map_or_else(|| self.chunk(), Ok)?;
                    b.batch.chunks.push(Arc::new(chunk));
                    b.batch.used = 0;
                }
                let batch = &mut b.batch;
                let (chunk, from) = (batch.chunks.len() - 1, batch.used);
                let n = (CHUNK - from).min(len - done);
                let behind = batch.lies_over(address + done, n);
                self.over.fetch_add(behind.into(), Relaxed);
                batch.pieces.push(Piece { to: to.clone(), at: at + done, chunk, from, len: n, behind });
                batch.used = (from + n).next_multiple_of(16);
                batch.bytes += n;
                full |= batch.bytes >= FULL;
                // (Under the lock: who takes the batch waits until these bytes are there.)
                batch.writers.fetch_add(1, Relaxed);
                (batch.chunks[chunk].cpu + from as usize, n, batch.writers.clone(), std::mem::take(&mut b.asleep))
            };
            if wake {
                self.some.notify_one();
            }
            // SAFETY: the caller's; `n` bytes of the chunk that are nobody else's. (Such memory is written past the caches: the fence has all of it
            // there before anybody hears of it.)
            unsafe {
                std::ptr::copy_nonoverlapping(from.add(done as usize), cpu as *mut u8, n as usize);
                std::arch::x86_64::_mm_sfence();
            }
            writers.fetch_sub(1, Release);
            done += n;
            self.pieces.fetch_add(1, Relaxed);
        }
        self.bytes.fetch_add(len, Relaxed);
        Ok(full)
    }

    /// Sees to it that so many chunks are free, without the books. (One after the other: as a rule the first one's is enough for all who want one.)
    fn make_room(&self, least: usize) -> Result<(), String> {
        let _one = self.makes.lock().unwrap_or_else(|e| e.into_inner());
        while self.books().free.len() < least {
            let chunk = self.chunk()?;
            self.books().free.push(chunk);
        }
        Ok(())
    }

    fn chunk(&self) -> Result<Chunk, String> {
        let began = Instant::now();
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: CHUNK,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let mut buffer: Option<ID3D12Resource> = None;
        let mut cpu = std::ptr::null_mut();
        // SAFETY: a plain creation, mapped for as long as it lives.
        let buffer = unsafe {
            self.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut buffer)
                .map_err(err("memory for what the processor writes"))?;
            let buffer = buffer.ok_or("no memory for what the processor writes")?;
            buffer.Map(0, None, Some(&mut cpu)).map_err(err("its mapping"))?;
            buffer
        };
        self.made.fetch_add(1, Relaxed);
        self.made_most.fetch_max(began.elapsed().as_micros() as u64, Relaxed);
        Ok(Chunk { buffer, cpu: cpu as usize })
    }

    fn list(&self) -> Result<List, String> {
        // SAFETY: plain creations. (Closed, as one that comes back is.)
        unsafe {
            let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY).map_err(err("memory for a list of copies"))?;
            let list: ID3D12GraphicsCommandList7 =
                self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None).map_err(err("a list of copies"))?;
            list.Close().map_err(err("a list of copies"))?;
            Ok(List { allocator, list })
        }
    }

    /// An open one: one the card is through with, or a new one.
    fn begun(&self, u: &mut Under) -> Result<List, String> {
        let l = u.lists.pop().map_or_else(|| self.list(), Ok)?;
        // SAFETY: a list the card is through with.
        unsafe {
            l.allocator.Reset().map_err(err("memory for a list of copies"))?;
            l.list.Reset(&l.allocator, None).map_err(err("a list of copies"))?;
        }
        Ok(l)
    }

    fn done(&self) -> u64 {
        // SAFETY: a plain query. (A card that is gone says it is through with everything.)
        unsafe { self.fence.GetCompletedValue() }
    }

    /// What the card is through with is there for the next ones. `gone`: the chunks that are too many, for the caller to let go of behind `under`.
    fn land(&self, u: &mut Under, gone: &mut Vec<Chunk>) {
        let done = self.done();
        while u.sent.front().is_some_and(|s| s.value <= done)
            && let Some(s) = u.sent.pop_front()
        {
            u.bytes -= s.bytes;
            u.lists.extend(s.lists);
            let mut b = self.books();
            // (One that a later batch goes on in is not free yet: that one's landing gives it back.)
            b.free.extend(s.chunks.into_iter().filter_map(Arc::into_inner));
            // (What is left over goes behind the books' lock.)
            let more = b.free.len().saturating_sub(KEPT);
            gone.extend(b.free.drain(..more));
            drop(b);
            if !self.shares {
                gone.clear();
            }
        }
    }

    /// Gives the queue what was written so far. `mapped` lets it wait for the memory behind the card's addresses.
    pub(super) fn send(&self, mapped: impl FnOnce(&ID3D12CommandQueue) -> Result<(), String>) -> Result<(), String> {
        // (In front of `under`, so that it goes behind it.)
        let mut gone = Vec::new();
        let mut u = self.under();
        let mirrors = self.mirrors.get().map_or(&[][..], Vec::as_slice);
        let frames: Vec<Vec<(u64, u64)>> = mirrors.iter().map(|m| m.marks.take()).collect();
        let batch = {
            let mut b = self.books();
            if b.batch.pieces.is_empty() && frames.iter().all(Vec::is_empty) {
                return Ok(());
            }
            b.take(self.shares)
        };
        while batch.writers.load(Acquire) != 0 {
            std::thread::yield_now();
        }
        // (Behind taking the batch: whoever wrote asked for that memory before.)
        mapped(&self.queue)?;
        self.land(&mut u, &mut gone);
        while u.bytes + batch.bytes > MOST
            && let Some(first) = u.sent.front().map(|s| s.value)
        {
            self.held_up.fetch_add(1, Relaxed);
            // SAFETY: our fence; without an event the call returns when it has come so far.
            unsafe { self.fence.SetEventOnCompletion(first, Default::default()) }.map_err(err("a wait for copies"))?;
            self.land(&mut u, &mut gone);
        }
        // (Without barriers, what lies over another goes on in a list of its own.)
        let (mut l, mut before) = (self.begun(&mut u)?, Vec::new());
        // SAFETY: lists of our own; places inside the callers' buffers and our own, all of which live until the card is through.
        unsafe {
            for p in &batch.pieces {
                if p.behind && self.barriers {
                    one_after_the_other(&l.list);
                } else if p.behind {
                    l.list.Close().map_err(err("a list of copies"))?;
                    before.push(std::mem::replace(&mut l, self.begun(&mut u)?));
                }
                l.list.CopyBufferRegion(&p.to, p.at, &batch.chunks[p.chunk].buffer, p.from, p.len);
            }
            // (No buffer of the engine's lies in the block of its frames: none of these lies over one of those.)
            for (m, all) in mirrors.iter().zip(&frames) {
                all.iter().for_each(|&(from, len)| l.list.CopyBufferRegion(&m.to, m.at + from, &m.from, from, len));
            }
            l.list.Close().map_err(err("a list of copies"))?;
        }
        before.push(l);
        // (The first is handed in when all of them are ready: nothing is on its way if one fails.)
        let ready = before.iter().map(|l| l.list.cast().map(Some)).collect::<Result<Vec<Option<ID3D12CommandList>>, _>>().map_err(err("a list of copies"))?;
        // (A call for each: Direct3D has all of one be done and seen before the next, but orders nothing within one.)
        // SAFETY: closed lists, and the queue is ours.
        ready.chunks(1).for_each(|one| unsafe { self.queue.ExecuteCommandLists(one) });
        self.lists.fetch_add(ready.len() as u64, Relaxed);
        self.signal(&mut u)?;
        self.stretches.fetch_add(frames.iter().flatten().count() as u64, Relaxed);
        self.their_bytes.fetch_add(frames.iter().flatten().map(|f| f.1).sum(), Relaxed);
        u.bytes += batch.bytes;
        let value = u.value;
        u.sent.push_back(Sent { value, bytes: batch.bytes, chunks: batch.chunks, lists: before });
        Ok(())
    }

    fn signal(&self, u: &mut Under) -> Result<(), String> {
        u.value += 1;
        // SAFETY: our queue and fence.
        unsafe { self.queue.Signal(&self.fence, u.value) }.map_err(err("the copies' signal"))?;
        self.told.store(u.value, Release);
        Ok(())
    }

    /// Lists sent to `queue` from now on find all that was written before.
    pub(super) fn before(&self, queue: &ID3D12CommandQueue, mapped: impl FnOnce(&ID3D12CommandQueue) -> Result<(), String>) -> Result<(), String> {
        self.send(mapped)?;
        let n = self.told.load(Acquire);
        if self.done() >= n {
            return Ok(());
        }
        self.waits.fetch_add(1, Relaxed);
        // SAFETY: a queue of the same device; the signal for the value is on ours already.
        unsafe { queue.Wait(&self.fence, n) }.map_err(err("a wait for copies"))
    }

    /// Waits until all that was sent is there.
    #[cfg(test)]
    fn settle(&self) {
        // SAFETY: our fence; without an event the call returns when it has come so far.
        unsafe { self.fence.SetEventOnCompletion(self.told.load(Acquire), Default::default()) }.expect("a wait for copies");
    }

    #[cfg(test)]
    pub(super) fn queue(&self) -> &ID3D12CommandQueue {
        &self.queue
    }

    /// Sends all that was written before. The number to ask [`Self::is_there`] for.
    pub(super) fn sent(&self, mapped: impl FnOnce(&ID3D12CommandQueue) -> Result<(), String>) -> Result<u64, String> {
        self.send(mapped)?;
        Ok(self.told.load(Acquire))
    }

    pub(super) fn is_there(&self, n: u64) -> bool {
        self.done() >= n
    }

    /// The engine's processor says a word that a queue may wait for: `word` gets `value` when all that was written before is there. `Ok(false)`: it is
    /// there, and the caller can say it himself.
    pub(super) fn say(&self, word: &ID3D12Fence, value: u64, mapped: impl FnOnce(&ID3D12CommandQueue) -> Result<(), String>) -> Result<bool, String> {
        self.send(mapped)?;
        let mut u = self.under();
        if self.done() >= u.value {
            return Ok(false);
        }
        // SAFETY: our queue, and a fence of the same device that lives as long as the engine's words.
        unsafe { self.queue.Signal(word, value) }.map_err(err("a word behind copies"))?;
        // (Our own signal behind it: else the next word could be said by the processor, and be overtaken by this one.)
        self.signal(&mut u)?;
        Ok(true)
    }

    /// Sends what was written, a moment after the first of it, until the process ends.
    pub(super) fn work(&self, mapped: impl Fn(&ID3D12CommandQueue) -> Result<(), String>) {
        // (One at a time: who wants one meanwhile has it as soon as it is there. Whoever writes makes one himself if this comes to nothing, and says so.)
        if self.shares {
            let _ = (1..=KEPT).try_for_each(|n| self.make_room(n));
        }
        loop {
            let mut b = self.books();
            while b.batch.pieces.is_empty() {
                b.asleep = true;
                b = self.some.wait(b).unwrap_or_else(|e| e.into_inner());
            }
            b.asleep = false;
            drop(b);
            std::thread::sleep(GATHER);
            if let Err(why) = self.send(&mapped) {
                // (The device is gone. Whoever submits lists says so.)
                tracing::warn!(why, "PC renderer: what the processor writes does not get to the card");
                std::thread::sleep(Duration::from_secs(5));
            }
        }
    }

    pub(super) fn line(&self) -> String {
        let n = |v: &AtomicU64| v.load(Relaxed);
        format!(
            "copies in place of Resizable BAR: {} with {} MiB in {} lists, {} over another; a queue waited for them {} times, a writer for the card {} times; \
             {} pieces of {} MiB were made for them, the longest in {:.1} ms",
            n(&self.pieces),
            n(&self.bytes) >> 20,
            n(&self.lists),
            n(&self.over),
            n(&self.waits),
            n(&self.held_up),
            n(&self.made),
            CHUNK >> 20,
            n(&self.made_most) as f64 / 1000.0
        ) + &self.mirrors.get().map_or(String::new(), |_| {
            format!("; the frames' data to the card's own memory: {} MiB in {} stretches", n(&self.their_bytes) >> 20, n(&self.stretches))
        })
    }
}

/// What the list copies from now on lies over what it copied before.
fn one_after_the_other(list: &ID3D12GraphicsCommandList7) {
    let all = [D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_COPY,
        SyncAfter: D3D12_BARRIER_SYNC_COPY,
        AccessBefore: D3D12_BARRIER_ACCESS_COPY_DEST,
        AccessAfter: D3D12_BARRIER_ACCESS_COPY_DEST,
    }];
    let group = D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_GLOBAL,
        NumBarriers: 1,
        Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: all.as_ptr() },
    };
    // SAFETY: one barrier, which lives for the call.
    unsafe { list.Barrier(&[group]) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::testgpu::{Gpu, calls, committed, watched, watched_queue};

    /// More than there are on their way at once in any of these tests: no list is made that is not watched.
    const LISTS: usize = 64;

    /// One whose lists and queue are watched, with barriers in them or not, and a buffer of the card's to write to.
    fn watched_carrier(gpu: &Gpu, barriers: bool) -> (Carrier, ID3D12Resource) {
        let mut carrier = Carrier::new(&gpu.device).expect("a carrier");
        carrier.barriers = barriers;
        let lists: Vec<List> = (0..LISTS).map(|_| carrier.list().expect("a list")).collect();
        lists.iter().for_each(|l| watched(&l.list));
        carrier.under().lists = lists;
        watched_queue(&carrier.queue);
        let to = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 4096, D3D12_RESOURCE_FLAG_NONE);
        gpu.write_buffer(&to, 0, &[0; 4096]);
        calls();
        (carrier, to)
    }

    fn put(carrier: &Carrier, to: &ID3D12Resource, model: &mut [u8], at: u64, bytes: &[u8]) {
        // SAFETY: a slice of the test's, and a place in a buffer that is longer.
        unsafe { carrier.put(to, at, 0x1_0000 + at, bytes.as_ptr(), bytes.len() as u64) }.expect("put");
        model[at as usize..][..bytes.len()].copy_from_slice(bytes);
    }

    /// What lies over another is written behind it: with a barrier in one list, call for call as ever, or without any, in a list handed in after that one, by a
    /// call of its own. Whoever waits does so for the last of them, and all lists come back.
    #[test]
    fn without_barriers_what_lies_over_another_is_in_a_list_after_it() {
        let Some(gpu) = Gpu::get() else { return };
        for (barriers, want, lists) in [(true, "B|BB|B.1", 1), (false, "B.BB.B.111", 3)] {
            let (carrier, to) = watched_carrier(&gpu, barriers);
            let mut model = [0; 4096];
            for (at, value, len) in [(0, 1, 256), (100, 2, 100), (1000, 3, 500), (150, 4, 900)] {
                put(&carrier, &to, &mut model, at, &vec![value; len]);
            }
            assert_eq!(carrier.sent(|_| Ok(())), Ok(1), "one number for all of it");
            assert_eq!(calls(), want, "barriers: {barriers}");
            assert!(carrier.line().contains(&format!(" in {lists} lists, 2 over another;")), "{}", carrier.line());
            carrier.settle();
            assert_eq!(gpu.read_buffer(&to, 0, 4096), model);
            let mut u = carrier.under();
            carrier.land(&mut u, &mut Vec::new());
            assert_eq!((u.sent.len(), u.lists.len(), u.bytes), (0, LISTS, 0));
            drop(u);
            assert_eq!(gpu.complaints(), Vec::<String>::new());
        }
    }

    /// Any writes, over each other or not, many times: the buffer has what a plain memory would.
    #[test]
    fn overlapping_writes_leave_the_last_ones_bytes() {
        let Some(gpu) = Gpu::get() else { return };
        for barriers in [true, false] {
            let (carrier, to) = watched_carrier(&gpu, barriers);
            let (mut model, mut state) = ([0; 4096], 0x9e37_79b9_7f4a_7c15_u64);
            let mut dice = |n: u64| {
                state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                (state >> 33) % n
            };
            for round in 0..40u32 {
                for n in 0..1 + dice(12) as u32 {
                    let (at, len) = (dice(1000), 1 + dice(200));
                    put(&carrier, &to, &mut model, at, &vec![(round * 13 + n + 1) as u8; len as usize]);
                }
                carrier.send(|_| Ok(())).expect("sent");
                // (Four of at most twelve pieces each are on their way at once.)
                if round % 4 == 3 {
                    carrier.settle();
                }
            }
            assert_eq!(gpu.read_buffer(&to, 0, 4096), model, "barriers: {barriers}");
            let (over, all) = (carrier.over.load(Relaxed) as usize, calls());
            assert!(over > 50, "{over} lay over another");
            assert_eq!(all.matches('|').count(), if barriers { over } else { 0 });
            assert_eq!(all.matches('1').count(), 40 + if barriers { 0 } else { over }, "a call for each list, and none for more");
            assert!(!all.contains(|c: char| c.is_ascii_digit() && c != '1'));
            assert_eq!(gpu.complaints(), Vec::<String>::new());
        }
    }

    /// The card gets the same bytes whether each batch has memory of its own or goes on where the one before it ended. Then it takes less of it, and none is
    /// lost or given to somebody else while a batch still has it. The card begins when all of them are written: bytes that were put over those of a batch
    /// still on its way would be found in its place.
    #[test]
    fn batches_that_share_their_memory_bring_the_same() {
        const LEN: u64 = 2 * CHUNK;
        let Some(gpu) = Gpu::get() else { return };
        for shares in [false, true] {
            let mut carrier = Carrier::new(&gpu.device).expect("a carrier");
            carrier.shares = shares;
            let to = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, LEN, D3D12_RESOURCE_FLAG_NONE);
            gpu.write_buffer(&to, 0, &vec![0; LEN as usize]);
            let mut model = vec![0; LEN as usize];
            // Three small ones, one that goes over into another piece of memory, and two over that.
            let all: [(u64, u8, usize); 6] = [(0, 1, 150), (100, 2, 150), (200, 3, 150), (3 << 20, 77, CHUNK as usize + 5), (50, 78, 5000), (60, 79, 10)];
            // SAFETY: a plain creation.
            let gate: ID3D12Fence = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("a fence");
            for (at, value, len) in all {
                put(&carrier, &to, &mut model, at, &vec![value; len]);
                // SAFETY: a fence that lives until the queue is through, and is told of below.
                carrier.send(|queue| unsafe { queue.Wait(&gate, 1) }.map_err(err("the gate"))).expect("sent");
            }
            assert_eq!(carrier.done(), 0, "nothing was copied before all was written");
            // SAFETY: our fence.
            unsafe { gate.Signal(1) }.expect("the gate opens");
            carrier.settle();
            assert!(gpu.read_buffer(&to, 0, LEN) == model, "shared: {shares}");
            carrier.land(&mut carrier.under(), &mut Vec::new());
            let (made, free) = (carrier.made.load(Relaxed), carrier.books().free.len() as u64);
            if shares {
                // (The next batch goes on in the second.)
                assert_eq!((made, free), (2, 1), "{}", carrier.line());
            } else {
                assert_eq!(made, free, "all are there again");
            }
            assert_eq!(gpu.complaints(), Vec::<String>::new());
        }
    }

    /// While memory is made for one who writes, nobody stands behind the books.
    #[test]
    fn memory_is_made_without_the_books() {
        let Some(gpu) = Gpu::get() else { return };
        let mut carrier = Carrier::new(&gpu.device).expect("a carrier");
        carrier.shares = true;
        let to = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 4096, D3D12_RESOURCE_FLAG_NONE);
        std::thread::scope(|s| {
            // (As if it took that long.)
            let making = carrier.makes.lock().unwrap();
            let writes = s.spawn(|| put(&carrier, &to, &mut [0; 4096], 0, &[1; 256]));
            std::thread::sleep(Duration::from_millis(50));
            assert!(!writes.is_finished() && carrier.books.try_lock().is_ok());
            drop(making);
        });
        assert_eq!((carrier.made.load(Relaxed), carrier.books().batch.pieces.len()), (1, 1));
        carrier.send(|_| Ok(())).expect("sent");
        carrier.settle();
        assert_eq!(gpu.read_buffer(&to, 0, 256), [1; 256]);
    }

    /// Where a list behind the first cannot be recorded, none is handed in: nothing is on its way whose memory goes with the error.
    #[test]
    fn without_barriers_all_lists_are_ready_before_the_first_goes() {
        let Some(gpu) = Gpu::get() else { return };
        let (carrier, to) = watched_carrier(&gpu, false);
        // (The last is taken first. One that is still open cannot be begun again.)
        let open = carrier.list().expect("a list");
        // SAFETY: a new list of our own.
        unsafe { open.list.Reset(&open.allocator, None) }.expect("open");
        carrier.under().lists.insert(LISTS - 1, open);
        put(&carrier, &to, &mut [0; 4096], 0, &[1; 256]);
        put(&carrier, &to, &mut [0; 4096], 100, &[2; 256]);
        assert!(carrier.sent(|_| Ok(())).is_err());
        assert_eq!((carrier.told.load(Relaxed), carrier.under().sent.len(), calls().as_str()), (0, 0, "B."));
        // (Behind whatever the queue was given.)
        // SAFETY: our queue and fence.
        unsafe { carrier.queue.Signal(&carrier.fence, 1) }.expect("a signal");
        carrier.told.store(1, Relaxed);
        carrier.settle();
        assert_eq!(gpu.read_buffer(&to, 0, 4096), [0; 4096]);
        // (Of the open list's memory: that is ours to hear, not the next test's.)
        gpu.complaints();
    }

    #[test]
    fn what_lies_over_another_is_seen() {
        let mut b = Batch::default();
        // Beside each other, in any order: none waits for another.
        assert_eq!([(100, 50), (150, 10), (0, 100), (400, 8), (160, 240)].map(|(at, n)| b.lies_over(at, n)), [false; 5]);
        // The same place, the end of one, the beginning of one, all of several, and inside a long one.
        for (at, n) in [(100, 50), (149, 1), (90, 11), (0, 1000), (300, 4)] {
            let mut b = Batch::default();
            for (at, n) in [(100, 50), (200, 300)] {
                b.lies_over(at, n);
            }
            assert!(b.lies_over(at, n), "{at} {n}");
            // From then on it alone counts: those before it are over when it begins.
            assert_eq!(b.places.len(), 1);
            assert!(b.lies_over(at, 1) && !b.lies_over(5000, 1));
        }
    }
}
