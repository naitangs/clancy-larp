//! In which of our lists the card stood when it was lost, and at which program: known at the first loss, on every card.
//!
//! What the runtime can keep of that ([`super::crash`]) has the card take a good deal longer for a frame, so it is on in the start after a loss alone,
//! and a card that is lost once in two hours is never lost in that one.
//!
//! So the card itself writes a number as it begins a list, another once all of the list is done, and one as each program (or piece of work of ours) is
//! begun, behind the barriers it waits at. The memory is this process's, lent to the device, and is still there when the device is not. Many pieces
//! wait for nothing and run side by side; the last one begun need not be the one that stands. So in front of every [`EACH`]th of them since the last
//! wait the card also writes, once it is so, that all before it is done. What was begun and is not known to be done is what the report names.
//! (`CLANCY_NATIVE_CARD_MARKS=0`: nothing is written. Origin: NOTICE.md.)
use std::fmt::Write;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
use windows::core::Interface;

use super::recorder::Open;

/// Lists that have marks, by their number.
const LISTS: usize = 2048;
/// Numbers of a list: written as it begins, once it is done, as it goes on with a piece of its work (which one, from 1 on), and once so many of them are done.
const WORDS: usize = 4;
const BEGUN: usize = 0;
const ENDED: usize = 1;
const PIECE: usize = 2;
const DONE: usize = 3;
/// So many pieces in a row that wait for nothing have one note of what is done.
const EACH: u32 = 32;
/// Beside the number of a program: it waited until all before it was done.
const WAITED: u32 = 1 << 31;
/// Programs have numbers from here on; below are the kinds of our own work ([`super::clock`]).
const FIRST: u32 = 16;
const OURS: [&str; 7] = ["", "the way back to the layouts between lists", "copies", "clears", "lists of our own", "structures for rays", "rows for the title's processor"];
/// So many lists the card stood in are told of, and so many programs of each, the last begun first.
const TOLD: usize = 6;
const NAMES: usize = 40;

/// What a list has of this while it is recorded.
#[derive(Default)]
pub(crate) struct Stood {
    /// Where the card writes for it; 0: it has no marks.
    at: u64,
    number: u32,
    /// What it goes on with, in order (and [`WAITED`]).
    pieces: Vec<u32>,
    /// How many of them were there at the last wait or note of what is done.
    noted: u32,
}

/// A list as it went to the card.
struct Sent {
    number: u32,
    queue: D3D12_COMMAND_LIST_TYPE,
    pieces: Vec<u32>,
}

/// A program that some list was set to.
struct Known {
    name: String,
    /// The number of the first list that was.
    first: u32,
}

struct Marks {
    words: *const AtomicU32,
    /// Where the card sees them.
    card: u64,
    _held: (ID3D12Heap, ID3D12Resource),
    /// The kinds of lists the device takes such writes in, a bit each.
    kinds: i32,
    /// By the lists' numbers.
    sent: Mutex<Vec<Option<Sent>>>,
    next: AtomicU32,
}
// SAFETY: the words are atomics in memory that stays as long as the process; D3D12's objects are free-threaded.
unsafe impl Send for Marks {}
// SAFETY: as above.
unsafe impl Sync for Marks {}

static KNOWN: Mutex<Vec<Known>> = Mutex::new(Vec::new());

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Marks {
    fn new(device: &ID3D12Device) -> windows::core::Result<Marks> {
        // (A heap takes whole pieces of 64 KiB.)
        let bytes = (LISTS * WORDS * size_of::<u32>()).next_multiple_of(1 << 16);
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            // (What such a heap asks of a buffer in it.)
            Flags: D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER,
            ..Default::default()
        };
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS3::default();
        // SAFETY: fresh memory, all noughts, that is never given back; a heap over all of it and a buffer from its beginning; out pointers of ours.
        unsafe {
            device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS3, (&raw mut options).cast(), size_of_val(&options) as u32)?;
            let memory = VirtualAlloc(None, bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            if memory.is_null() {
                return Err(windows::core::Error::from_thread());
            }
            let heap: ID3D12Heap = device.cast::<ID3D12Device3>()?.OpenExistingHeapFromAddress(memory)?;
            let mut buffer: Option<ID3D12Resource> = None;
            device.CreatePlacedResource(&heap, 0, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut buffer)?;
            let buffer = buffer.ok_or_else(windows::core::Error::empty)?;
            Ok(Marks {
                words: memory.cast(),
                card: buffer.GetGPUVirtualAddress(),
                _held: (heap, buffer),
                kinds: options.WriteBufferImmediateSupportFlags.0,
                sent: Mutex::default(),
                next: AtomicU32::new(0),
            })
        }
    }

    fn word(&self, list: usize, which: usize) -> u32 {
        // SAFETY: inside the memory: `list` is below `LISTS` wherever it comes from.
        unsafe { &*self.words.add(WORDS * list + which) }.load(Relaxed)
    }

    fn begins(&self, open: &mut Open) {
        open.stood.at = 0;
        open.stood.noted = 0;
        open.stood.pieces.clear();
        // SAFETY: a plain question.
        let kind = unsafe { open.list.GetType() }.0;
        if open.number >= LISTS || !(0..31).contains(&kind) || self.kinds & (1 << kind) == 0 {
            return;
        }
        // (0 is what a word holds before the card ever wrote it.)
        let number = self.next.fetch_add(1, Relaxed).wrapping_add(1).max(1);
        (open.stood.at, open.stood.number) = (self.card + (WORDS * open.number * size_of::<u32>()) as u64, number);
        // Once what is before them in the queue has begun: no piece of this time yet, then the list.
        for (which, n) in [(PIECE, 0), (DONE, 0), (BEGUN, number)] {
            writes(open, which, n, D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_IN);
        }
    }

    fn sent(&self, open: &mut Open) {
        if open.stood.at == 0 {
            return;
        }
        // SAFETY: a plain question.
        let queue = unsafe { open.list.GetType() };
        let mut sent = held(&self.sent);
        if sent.len() <= open.number {
            sent.resize_with(open.number + 1, || None);
        }
        // (The one it had goes back: a list of thousands of draws need not find room each time.)
        let pieces = std::mem::take(&mut open.stood.pieces);
        let before = sent[open.number].replace(Sent { number: open.stood.number, queue, pieces });
        open.stood.pieces = before.map(|s| s.pieces).unwrap_or_default();
    }

    /// How the card stood to all of them, for the report on a lost one.
    fn told(&self) -> String {
        let (sent, known) = (held(&self.sent), held(&KNOWN));
        let name = |n: u32| match n & !WAITED {
            n if n < FIRST => OURS.get(n as usize).map_or_else(|| format!("work of kind {n}"), |&n| n.to_owned()),
            n => known.get((n - FIRST) as usize).map_or_else(|| format!("program {n}"), |k| k.name.clone()),
        };
        let mut stood = Vec::new();
        let (mut done, mut not_begun) = (0, 0);
        for (i, s) in sent.iter().enumerate().filter_map(|(i, s)| Some((i, s.as_ref()?))) {
            match (self.word(i, BEGUN) == s.number, self.word(i, ENDED) == s.number) {
                (_, true) => done += 1,
                (true, false) => stood.push((s, self.word(i, PIECE) as usize, self.word(i, DONE) as usize)),
                (false, false) => not_begun += 1,
            }
        }
        stood.sort_by_key(|(s, ..)| s.number);
        let mut text = format!("; of the lists it had, the card had finished {done}, begun and not finished {}, and not begun {not_begun}", stood.len());
        if stood.is_empty() && not_begun == 0 {
            text += ": it was not at our work";
        }
        for (s, begun, noted) in stood.iter().take(TOLD) {
            let queue = if s.queue == D3D12_COMMAND_LIST_TYPE_COMPUTE { "compute" } else { "graphics" };
            let begun = (*begun).min(s.pieces.len());
            let _ = write!(text, "; list {} ({queue} queue) BEGUN AND NOT FINISHED, {begun} of its {} pieces of work begun", s.number, s.pieces.len());
            // (A piece that waited and has begun says that all before it is done.)
            let waited = s.pieces[..begun].iter().rposition(|n| n & WAITED != 0).unwrap_or(0);
            let done = waited.max(*noted).min(begun);
            if begun > 0 {
                let mut names: Vec<(u32, u32)> = Vec::new();
                for n in s.pieces[done..begun].iter().rev().map(|n| n & !WAITED) {
                    match names.iter_mut().find(|(there, _)| *there == n) {
                        Some((_, times)) => *times += 1,
                        None => names.push((n, 1)),
                    }
                }
                let more = names.len().saturating_sub(NAMES);
                let all: Vec<String> = names.iter().take(NAMES).map(|&(n, times)| if times > 1 { format!("{} ({times} times)", name(n)) } else { name(n) }).collect();
                let _ = write!(text, "; the last {} of these are not known to be done, the last begun first: {}", begun - done, all.join(", "));
                if more > 0 {
                    let _ = write!(text, " and {more} more");
                }
            }
            match s.pieces.get(begun) {
                Some(&n) if n & WAITED != 0 => _ = write!(text, "; the next waits for them: {}", name(n)),
                Some(&n) => _ = write!(text, "; not begun: {}", name(n)),
                None => {}
            }
            let mut new: Vec<u32> = s.pieces.iter().map(|n| n & !WAITED).filter(|&n| n >= FIRST && known.get((n - FIRST) as usize).is_some_and(|k| k.first == s.number)).collect();
            new.sort_unstable();
            new.dedup();
            if !new.is_empty() {
                let _ = write!(text, "; IN USE FOR THE FIRST TIME in it: {}", new.iter().take(NAMES).map(|&n| name(n)).collect::<Vec<_>>().join(", "));
            }
        }
        text
    }
}

fn writes(open: &Open, which: usize, number: u32, mode: D3D12_WRITEBUFFERIMMEDIATE_MODE) {
    let write = D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: open.stood.at + (which * size_of::<u32>()) as u64, Value: number };
    // SAFETY: a list that is open, recorded by this thread; four bytes of the marks' buffer.
    unsafe { open.list.WriteBufferImmediate(1, &write, Some(&mode)) }
}

/// Whether lists are marked. (The tests have more than one device in a process, and lists that are not Direct3D's.)
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    !cfg!(test) && *ON.get_or_init(|| std::env::var("CLANCY_NATIVE_CARD_MARKS").map_or(true, |v| v.trim() != "0"))
}

static MARKS: OnceLock<Option<Marks>> = OnceLock::new();

/// `open` begins, and nothing is recorded into it yet.
pub(super) fn begins(open: &mut Open) {
    if !on() {
        return;
    }
    let marks = MARKS.get_or_init(|| {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: a plain question.
        let made = unsafe { open.list.GetDevice(&mut device) }.and_then(|()| Marks::new(device.as_ref().ok_or_else(windows::core::Error::empty)?));
        match &made {
            Ok(_) => tracing::info!("PC renderer: the card notes in which of our lists and at which program it is, for the report should it be lost (CLANCY_NATIVE_CARD_MARKS)"),
            Err(e) => tracing::warn!(error = %e, "PC renderer: no memory for the card to note in which of our lists it is"),
        }
        made.ok()
    });
    if let Some(marks) = marks {
        marks.begins(open);
    }
}

/// `open` goes on with the program of this number ([`number`]), or with work of ours of a kind below [`FIRST`]. `waited`: behind a wait for all before it.
#[inline]
pub(super) fn goes_on(open: &mut Open, number: u32, waited: bool) {
    let s = &mut open.stood;
    if s.at == 0 || !waited && s.pieces.last().is_some_and(|last| last & !WAITED == number) {
        return;
    }
    let before = s.pieces.len() as u32;
    s.pieces.push(number | if waited { WAITED } else { 0 });
    let notes = !waited && before - s.noted >= EACH;
    if waited || notes {
        s.noted = before;
    }
    if notes {
        writes(open, DONE, before, D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_OUT);
    }
    writes(open, PIECE, before + 1, D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_IN);
}

/// The same for a kind of our own work, if it is one. (Its barriers come behind this, so nothing is said of a wait.)
#[inline]
pub(super) fn goes_on_with_ours(open: &mut Open, kind: u64) {
    if kind != 0 && kind < u64::from(FIRST) {
        goes_on(open, kind as u32, false);
    }
}

/// The number of a program that `open` is the first list to be set to.
pub(super) fn number(open: &Open, name: impl FnOnce() -> String) -> u32 {
    let mut known = held(&KNOWN);
    known.push(Known { name: name(), first: open.stood.number });
    FIRST + known.len() as u32 - 1
}

/// `open` is closed next.
#[inline]
pub(super) fn ends(open: &Open) {
    if open.stood.at != 0 {
        // Once all that is before it is done.
        writes(open, ENDED, open.stood.number, D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_OUT);
    }
}

/// `open` is about to run. (Not once the device is gone: what was sent before stays as it was.)
#[inline]
pub(super) fn sent(open: &mut Open) {
    if let Some(Some(marks)) = MARKS.get()
        && !super::crash::gone()
    {
        marks.sent(open);
    }
}

/// For the report on a lost card.
pub(super) fn told() -> String {
    MARKS.get().and_then(Option::as_ref).map_or_else(String::new, Marks::told)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::testgpu::Gpu;

    fn open(gpu: &Gpu, number: usize) -> (ID3D12CommandAllocator, Open) {
        // SAFETY: plain calls on a live device.
        unsafe {
            let memory: ID3D12CommandAllocator = gpu.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list: ID3D12GraphicsCommandList7 = gpu.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &memory, None).unwrap();
            (memory, Open { list, number, name: 0, marks: Vec::new(), crumbs: Vec::new(), stood: Stood::default() })
        }
    }

    /// One list the card ran whole, one it began and never ended (its last mark left out: a card cannot be made to stand in one here), and one that waits.
    #[test]
    fn a_lost_cards_report_names_the_list_the_programs_and_what_was_new() {
        let Some(gpu) = Gpu::get() else { return };
        let marks = Marks::new(&gpu.device).expect("marks");
        let mut all: Vec<_> = (0..3).map(|n| open(&gpu, n)).collect();
        let mut old = 0;
        for (i, (_, l)) in all.iter_mut().enumerate() {
            marks.begins(l);
            assert!(l.stood.at != 0, "a direct list has marks");
            if i == 0 {
                old = number(l, || "cs 1111111122222222".into());
            }
            goes_on(l, old, false);
            goes_on(l, old, false);
            goes_on(l, super::super::clock::COPIES as u32, true);
            goes_on_with_ours(l, super::super::clock::COPIES);
            goes_on_with_ours(l, 0x7ff0_1234_5678);
            if i == 1 {
                let new = number(l, || "ms 3333333344444444 with ps 5555555566666666".into());
                goes_on(l, new, false);
                assert_eq!(l.stood.pieces, [old, 2 | WAITED, new]);
            } else {
                ends(l);
            }
            marks.sent(l);
            // SAFETY: the list is ours and complete.
            unsafe { l.list.Close() }.unwrap();
        }
        all[..2].iter().for_each(|(_, l)| gpu.execute(&l.list));
        let told = marks.told();
        assert!(told.starts_with("; of the lists it had, the card had finished 1, begun and not finished 1, and not begun 1"), "{told}");
        let at = "BEGUN AND NOT FINISHED, 3 of its 3 pieces of work begun; the last 2 of these are not known to be done, the last begun first: \
                  ms 3333333344444444 with ps 5555555566666666, copies; IN USE FOR THE FIRST TIME in it: ms 3333333344444444 with ps 5555555566666666";
        assert!(told.ends_with(at), "{told}");
        // Recorded again, what the card wrote for the time before counts no more.
        let (memory, l) = &mut all[1];
        // SAFETY: the card is through with both.
        unsafe { memory.Reset().and_then(|()| l.list.Reset(&*memory, None)) }.unwrap();
        marks.begins(l);
        ends(l);
        marks.sent(l);
        // SAFETY: as above.
        unsafe { l.list.Close() }.unwrap();
        assert!(marks.told().starts_with("; of the lists it had, the card had finished 1, begun and not finished 0, and not begun 2"));
        all[1..].iter().for_each(|(_, l)| gpu.execute(&l.list));
        assert_eq!(marks.told(), "; of the lists it had, the card had finished 3, begun and not finished 0, and not begun 0: it was not at our work");
        assert!(gpu.complaints().is_empty());
    }

    /// Of many pieces that wait for nothing, those before the last note of what is done are not named.
    #[test]
    fn what_is_noted_as_done_is_not_named() {
        let Some(gpu) = Gpu::get() else { return };
        let marks = Marks::new(&gpu.device).expect("marks");
        let (_memory, mut l) = open(&gpu, 7);
        marks.begins(&mut l);
        let [one, other] = ["cs aaaaaaaaaaaaaaaa", "cs bbbbbbbbbbbbbbbb"].map(|name| number(&l, || name.into()));
        for n in 0..70 {
            goes_on(&mut l, if n % 2 == 0 { one } else { other }, n == 3);
        }
        marks.sent(&mut l);
        // SAFETY: the list is ours and complete.
        unsafe { l.list.Close() }.unwrap();
        gpu.execute(&l.list);
        // (The wait has 3 before it, so the notes are in front of pieces 35 and 67.)
        assert_eq!((marks.word(7, PIECE), marks.word(7, DONE)), (70, 67));
        let told = marks.told();
        assert!(told.contains("70 of its 70 pieces of work begun; the last 3 of these are not known to be done, the last begun first: cs bbbbbbbbbbbbbbbb (2 times), cs aaaaaaaaaaaaaaaa"), "{told}");
        assert!(gpu.complaints().is_empty());
    }
}
