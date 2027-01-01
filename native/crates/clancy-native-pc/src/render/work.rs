//! How much of a frame the card works on the graphics queue, for whoever shows what limits the frames (F2, F9, the menu).
//!
//! The driver says how busy the card was in the last moments. A pause in those moments (a picture is taken, something is loaded) makes that far too
//! little: 33 % was said between frames of 25 ms with 24 ms of work in each. So while somebody asks, each of our lists takes the card's time where it
//! begins and where it ends, and the work of a frame is held against how long frames usually take ([`super::frames::usual`]): one long pause changes
//! neither. While nobody asks, no list has a clock. ([`super::clock`] tells the kinds of work apart, and is for looking into it.)
//!
//! The log asks too, with each of its regular lines, for the three seconds behind it ([`line`]): with a limit of the frame rate, a card that needs longer
//! and longer for a frame shows in nothing else until it is over the limit.
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::*};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;

use super::recorder::Open;
use crate::d3d::err;

/// Lists that have a clock, by their number.
const LISTS: usize = 2048;
/// So long after the last question there still is one (it comes about twice a second).
const ASKED: Duration = Duration::from_secs(3);
/// An answer is about so many frames at least: the lists of the last ones are not through yet when they are counted.
const FRAMES: u32 = 30;

/// Where a list is with its clock.
const NONE: u8 = 0;
const BEGUN: u8 = 1;
const ENDED: u8 = 2;

struct Work {
    heap: ID3D12QueryHeap,
    answers: ID3D12Resource,
    /// The answers, for the processor.
    seen: usize,
    lists: [AtomicU8; LISTS],
    sums: Mutex<Sums>,
}

// SAFETY: D3D12 objects are free-threaded; a list's places are its own.
unsafe impl Send for Work {}
// SAFETY: as above.
unsafe impl Sync for Work {}

/// Of the frames since the last answer.
#[derive(Default)]
struct Sums {
    /// Ticks of a millisecond.
    rate: f64,
    frames: u32,
    busy: u64,
    /// Until when the card is known to have worked (nought: no list was through yet).
    last: u64,
    answer: Option<f32>,
    /// For the log: frames, and the ticks of work in them, since its last line.
    told: (u32, u64),
}

impl Sums {
    /// The card worked from one tick to the other. (Lists of a queue follow each other, and may overlap.)
    fn worked(&mut self, from: u64, to: u64) {
        let more = to.saturating_sub(from.max(self.last));
        self.busy += more;
        self.told.1 += more;
        self.last = self.last.max(to);
    }

    /// A frame is over.
    fn frame(&mut self) {
        self.frames += u32::from(self.last > 0);
        self.told.0 += u32::from(self.last > 0);
    }

    /// The milliseconds the card worked for a frame since the last time this was asked, and of how many frames that is.
    fn told(&mut self) -> Option<(f64, u32)> {
        let (frames, busy) = std::mem::take(&mut self.told);
        (frames >= FRAMES && self.rate > 0.0).then(|| (busy as f64 / self.rate / f64::from(frames), frames))
    }

    /// How much of a frame the card works, in percent, if one usually takes `usual`.
    fn share(&mut self, usual: Duration) -> Option<f32> {
        if self.frames >= FRAMES && self.rate > 0.0 && !usual.is_zero() {
            let each = self.busy as f64 / self.rate / f64::from(self.frames);
            self.answer = Some((each / (usual.as_secs_f64() * 1000.0) * 100.0).min(100.0) as f32);
            (self.frames, self.busy) = (0, 0);
        }
        self.answer
    }

    fn forget(&mut self) {
        *self = Sums { rate: self.rate, told: self.told, ..Sums::default() };
    }
}

impl Work {
    fn new(device: &ID3D12Device) -> Result<Work, String> {
        let count = (2 * LISTS) as u32;
        let of = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: count, NodeMask: 0 };
        let there = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
        let desc = super::space::buffer_desc(u64::from(count) * 8, D3D12_RESOURCE_FLAG_NONE);
        // SAFETY: plain creations; the descriptions live for the calls. The buffer stays mapped as long as it lives.
        unsafe {
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).map_err(err("a queue to ask"))?;
            let rate = queue.GetTimestampFrequency().map_err(err("the card's clock"))? as f64 / 1000.0;
            let (mut heap, mut answers): (Option<ID3D12QueryHeap>, Option<ID3D12Resource>) = (None, None);
            device.CreateQueryHeap(&of, &mut heap).map_err(err("timestamps"))?;
            device
                .CreateCommittedResource(&there, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut answers)
                .map_err(err("room for timestamps"))?;
            let (heap, answers) = (heap.ok_or("no timestamps")?, answers.ok_or("no room for timestamps")?);
            let mut seen = std::ptr::null_mut();
            answers.Map(0, None, Some(&mut seen)).map_err(err("timestamps for the processor"))?;
            Ok(Work { heap, answers, seen: seen as usize, lists: [const { AtomicU8::new(NONE) }; LISTS], sums: Mutex::new(Sums { rate, ..Sums::default() }) })
        }
    }

    fn sums(&self) -> MutexGuard<'_, Sums> {
        self.sums.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn begins(&self, open: &Open, asked: bool) {
        let Some(list) = self.lists.get(open.number) else { return };
        list.store(if asked { BEGUN } else { NONE }, Relaxed);
        if asked {
            // SAFETY: a list that is open; a place of its own in the heap.
            unsafe { open.list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * open.number as u32) };
        }
    }

    fn ends(&self, open: &Open) {
        let Some(list) = self.lists.get(open.number).filter(|list| list.load(Relaxed) == BEGUN) else { return };
        let first = 2 * open.number as u32;
        // SAFETY: as above; the answers have a place for each.
        unsafe {
            open.list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, first + 1);
            open.list.ResolveQueryData(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, first, 2, &self.answers, u64::from(first) * 8);
        }
        list.store(ENDED, Release);
    }

    fn landed(&self, number: usize) {
        if self.lists.get(number).is_some_and(|list| list.swap(NONE, AcqRel) == ENDED) {
            // SAFETY: the answers of this list, which the card has written: the list is through, and is not used again before this call is.
            let [from, to] = unsafe { ((self.seen + 16 * number) as *const [u64; 2]).read_volatile() };
            self.sums().worked(from, to);
        }
    }
}

static WORK: OnceLock<Option<Work>> = OnceLock::new();
/// Milliseconds of [`time`] until which there is a question.
static UNTIL: AtomicU64 = AtomicU64::new(0);

fn time() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn asked() -> bool {
    let until = UNTIL.load(Relaxed);
    until > 0 && time() < until
}

fn there() -> Option<&'static Work> {
    WORK.get()?.as_ref()
}

/// A list was opened.
#[inline]
pub(super) fn begins(open: &Open) {
    if let Some(work) = there() {
        work.begins(open, asked());
    }
}

/// It is closed next.
#[inline]
pub(super) fn ends(open: &Open) {
    if let Some(work) = there() {
        work.ends(open);
    }
}

/// The card is through with list `number` of the graphics queue (0) or another.
#[inline]
pub(super) fn landed(queue: usize, number: usize) {
    if let Some(work) = there().filter(|_| queue == 0) {
        work.landed(number);
    }
}

pub(super) fn frame() {
    if let Some(work) = there() {
        let mut sums = work.sums();
        if asked() { sums.frame() } else { sums.forget() }
    }
}

fn ask() -> Option<&'static Work> {
    let device = &super::card::get()?.device;
    UNTIL.store(time() + ASKED.as_millis() as u64, Relaxed);
    WORK.get_or_init(|| Work::new(device).inspect_err(|why| tracing::warn!("PC renderer: the card's work is not timed: {why}")).ok()).as_ref()
}

/// How much of a frame the card works, in percent. Nothing in the first second somebody asks.
pub(super) fn share() -> Option<f32> {
    ask()?.sums().share(super::frames::usual())
}

/// For the log's regular lines.
pub(super) fn line() -> Option<String> {
    let (each, frames) = ask()?.sums().told()?;
    Some(format!("the card worked {each:.1} ms for a frame on the graphics queue ({frames} frames looked at)"))
}

/// How busy the card is, by the driver's word and by our own: a pause makes the driver's too little, and what is not in our lists (generated pictures,
/// other programs) ours.
pub(super) fn busier(driver: Option<f32>, own: Option<f32>) -> Option<f32> {
    driver.into_iter().chain(own).reduce(f32::max)
}

#[cfg(test)]
mod tests {
    use super::super::testgpu::{Gpu, committed};
    use super::*;
    use windows::core::Interface;

    /// Frames of 25 ms with 24 ms of work in each, and a pause of 700 ms: the driver's count said 33 % there.
    #[test]
    fn a_pause_does_not_make_the_card_idle() {
        let mut sums = Sums { rate: 1000.0, ..Sums::default() };
        let usual = Duration::from_micros(25_200);
        let mut now = 1_000_000;
        for frame in 0..FRAMES {
            assert_eq!(sums.share(usual), None);
            // (Two lists, the second begun before the first is over.)
            sums.worked(now, now + 14_000);
            sums.worked(now + 12_000, now + 24_000);
            sums.frame();
            now += if frame == 12 { 700_000 } else { 25_200 };
        }
        let own = sums.share(usual);
        assert!(own.is_some_and(|own| (95.0..96.0).contains(&own)), "{own:?}");
        assert_eq!(busier(Some(33.0), own), own);
        // Until there are enough frames again it stays; a card with little to do says so.
        assert_eq!(sums.share(usual), own);
        for _ in 0..FRAMES {
            sums.worked(now, now + 6_300);
            sums.frame();
            now += 25_200;
        }
        assert_eq!(sums.share(usual).map(f32::round), Some(25.0));
        assert_eq!((busier(Some(98.0), Some(25.0)), busier(None, Some(25.0)), busier(Some(40.0), None), busier(None, None)), (Some(98.0), Some(25.0), Some(40.0), None));
        sums.forget();
        assert_eq!((sums.share(usual), sums.rate), (None, 1000.0));
        // The log has its own sums, which stay when nobody else asks any more.
        let told = sums.told().unwrap();
        assert_eq!((told.0.round(), told.1), (15.0, 2 * FRAMES));
        assert_eq!(sums.told(), None);
    }

    #[test]
    fn a_list_is_timed_from_its_beginning_to_its_end() {
        let Some(gpu) = Gpu::get() else { return };
        let work = Work::new(&gpu.device).expect("timestamps");
        let bytes = 32 << 20;
        let [from, to] = [(); 2].map(|()| committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, bytes, D3D12_RESOURCE_FLAG_NONE));
        let run = |number, asked| {
            gpu.run(|list| {
                let open = Open { list: list.cast().unwrap(), number, name: 0, marks: Vec::new(), crumbs: Vec::new(), stood: Default::default() };
                work.begins(&open, asked);
                // SAFETY: buffers of this size; nobody else uses them.
                unsafe { open.list.CopyBufferRegion(&to, 0, &from, 0, bytes) };
                work.ends(&open);
            });
            work.landed(number);
            work.sums().busy
        };
        assert_eq!((run(5, false), run(LISTS, true)), (0, 0));
        let one = run(5, true);
        assert!(one > 0 && run(9, true) > one);
        // (It lands once.)
        let before = work.sums().busy;
        work.landed(9);
        assert_eq!(work.sums().busy, before);
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }
}
