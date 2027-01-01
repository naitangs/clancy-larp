//! What is known of a card that stopped answering: why, and with `CLANCY_D3D12_DRED=1` the address it could not read, what lies there, and what
//! it was at. (`CLANCY_D3D12_DRED=faults`: the address alone, which costs next to nothing. `0`: nothing of it.) Without that variable the record is
//! on in the one start after the card was lost (`settings::watch_next_start`): a card that stops often stops again, and the log then says where.
//!
//! The runtime then keeps the kinds of the commands of each list and how many of them the card has finished, but not whose they are. So each
//! piece of our work has a marker in front of it, and what the markers stand for is kept here: the n-th marker in what the runtime kept of a
//! list is the n-th name of ours.
//!
//! How much an indirect draw is of stands in the card's memory, and goes with it. The engine's records hold all ones where nothing was written yet, and
//! a card may be at such a draw for ever. So just before it the card copies the numbers into memory of this process, which stays ([`sized`]).
use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
use windows::core::{Interface, PCSTR, PCWSTR};

use super::recorder::Open;

/// So many names are told of a list that stopped, from the last one before the commands the card was at.
const NAMES: usize = 40;

/// What a marker stands for.
pub(crate) struct Crumb {
    name: String,
    /// Where its numbers are among the [`Sizes`], and which command signature they are of.
    size: Option<(u32, usize)>,
}

/// The markers of each list, by the list's address, from when it was recorded last.
static LISTS: Mutex<BTreeMap<usize, Vec<Crumb>>> = Mutex::new(BTreeMap::new());

fn lists() -> MutexGuard<'static, BTreeMap<usize, Vec<Crumb>>> {
    LISTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the runtime keeps the commands. (`super::card` switches it on, before there is a device.)
pub(crate) fn on() -> bool {
    kept()[1]
}

/// Whether it keeps what it can say of an address the card could not read.
pub(crate) fn watched() -> bool {
    kept()[0]
}

/// Whether somebody asked for the record: what is slow is only done then.
pub(crate) fn asked() -> bool {
    on() && !AFTER_LOSS.load(Relaxed)
}

/// The card was lost lately. (Before there is a device; what the variable says counts for more.)
pub(crate) fn after_loss() {
    AFTER_LOSS.store(std::env::var_os("CLANCY_D3D12_DRED").is_none(), Relaxed);
}

static AFTER_LOSS: AtomicBool = AtomicBool::new(false);

fn kept() -> [bool; 2] {
    static KEPT: OnceLock<[bool; 2]> = OnceLock::new();
    *KEPT.get_or_init(|| wanted(std::env::var_os("CLANCY_D3D12_DRED").as_deref().and_then(|v| v.to_str()), AFTER_LOSS.load(Relaxed)))
}

/// Whether the addresses and the commands are kept.
fn wanted(said: Option<&str>, after_loss: bool) -> [bool; 2] {
    match said {
        None => [after_loss; 2],
        Some("0") => [false; 2],
        Some(what) => [true, what != "faults"],
    }
}

/// What a list of ours is called where the runtime keeps names: with Streamline between, the runtime knows a list by another address than we do.
fn title(list: usize) -> String {
    format!("Clancy's list {list:x}")
}

/// The address in such a name.
fn titled(name: &str) -> Option<usize> {
    usize::from_str_radix(name.strip_prefix("Clancy's list ")?, 16).ok()
}

/// What follows in the list is this.
pub(super) fn mark(open: &mut Open, name: String) {
    if open.crumbs.is_empty() {
        // SAFETY: a live list; the text is copied. (Without a name the report says less, no more.)
        let _ = unsafe { open.list.SetName(&windows::core::HSTRING::from(title(open.list.as_raw() as usize))) };
    }
    // (A text nobody reads, as the runtime wants one: two letters of 16 bits, the second its end.)
    const TEXT: [u16; 2] = [b'.' as u16, 0];
    // SAFETY: a list that is being recorded; the text is copied.
    unsafe { open.list.SetMarker(0, Some(TEXT.as_ptr().cast()), 4) };
    open.crumbs.push(Crumb { name, size: None });
}

/// The numbers of the indirect draws and dispatches of the last frames.
struct Sizes {
    at: *mut [u32; WORDS],
    buffer: ID3D12Resource,
    next: AtomicU32,
}
// SAFETY: memory that is never given back; a word at a time is read and written, by us and by the card.
unsafe impl Send for Sizes {}
// SAFETY: as above.
unsafe impl Sync for Sizes {}

const WORDS: usize = 8;
/// Some frames' worth.
const SIZES: u32 = 1 << 16;
/// What stands there until the card has written.
const UNWRITTEN: u32 = 0xa5a5_a5a5;

impl Sizes {
    fn new(device: &ID3D12Device) -> windows::core::Result<Self> {
        let bytes = SIZES as usize * size_of::<[u32; WORDS]>();
        // SAFETY: memory of our own, whole granules of it, that stays; a heap over all of it and a buffer over all of the heap.
        unsafe {
            let at = VirtualAlloc(None, bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            let heap: ID3D12Heap = device.cast::<ID3D12Device3>()?.OpenExistingHeapFromAddress(at)?;
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: bytes as u64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER,
                ..Default::default()
            };
            let mut buffer: Option<ID3D12Resource> = None;
            device.CreatePlacedResource(&heap, 0, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut buffer)?;
            Ok(Self { at: at.cast(), buffer: buffer.expect("made"), next: AtomicU32::new(0) })
        }
    }

    /// Has the card write down the numbers at `offset` of `from`, for a command of the kind `kind`: where.
    ///
    /// # Safety
    /// `list` is being recorded, and `from` lives until it has run.
    unsafe fn take(&self, list: &ID3D12GraphicsCommandList7, kind: usize, from: &ID3D12Resource, offset: u64) -> u32 {
        let n = self.next.fetch_add(1, Relaxed) % SIZES;
        // SAFETY: a place inside our memory; the caller's list and buffer.
        unsafe {
            self.at.add(n as usize).cast::<u32>().write_volatile(UNWRITTEN);
            list.CopyBufferRegion(&self.buffer, u64::from(n) * size_of::<[u32; WORDS]>() as u64, from, offset, [16, 20, 12, 12][kind]);
        }
        n
    }

    fn says(&self, (n, kind): (u32, usize)) -> String {
        // SAFETY: a place inside our memory.
        let w = unsafe { self.at.add(n as usize).read_volatile() };
        match kind {
            _ if w[0] == UNWRITTEN => "of a size the card had not read yet".to_owned(),
            0 | 1 => format!("of {} x {}", w[0], w[1]),
            _ => format!("of {} x {} x {} groups", w[0], w[1], w[2]),
        }
    }
}

fn sizes(list: Option<&ID3D12GraphicsCommandList7>) -> Option<&'static Sizes> {
    static ALL: OnceLock<Option<Sizes>> = OnceLock::new();
    let Some(list) = list else { return ALL.get()?.as_ref() };
    let new = || {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: a plain query.
        unsafe { list.GetDevice(&mut device) }.ok()?;
        Sizes::new(&device?).inspect_err(|why| tracing::warn!("PC renderer: the sizes of the card's draws are not kept: {why}")).ok()
    };
    ALL.get_or_init(new).as_ref()
}

/// The command of the last marker takes its numbers from the card's memory, there.
///
/// # Safety
/// As [`Sizes::take`].
pub(super) unsafe fn sized(open: &mut Open, kind: usize, from: &ID3D12Resource, offset: u64) {
    if let (Some(crumb), Some(sizes)) = (open.crumbs.last_mut(), sizes(Some(&open.list))) {
        // SAFETY: the caller's.
        crumb.size = Some((unsafe { sizes.take(&open.list, kind, from, offset) }, kind));
    }
}

impl Crumb {
    fn says(&self) -> String {
        match self.size.zip(sizes(None)) {
            Some((size, all)) => format!("{} {}", self.name, all.says(size)),
            None => self.name.clone(),
        }
    }
}

/// The list is about to run.
pub(super) fn sent(open: &mut Open) {
    if on() {
        keep(open.list.as_raw() as usize, std::mem::take(&mut open.crumbs));
    }
}

/// The device is gone: the names stay as they are. (All its lists count as done then, and are recorded anew while the report is still to come.)
static GONE: AtomicBool = AtomicBool::new(false);

/// Before the first list of a device that is gone is given back.
pub(super) fn stops() {
    GONE.store(true, Relaxed);
}

/// Whether it is.
pub(super) fn gone() -> bool {
    GONE.load(Relaxed)
}

fn keep(list: usize, crumbs: Vec<Crumb>) {
    if !GONE.load(Relaxed) {
        lists().insert(list, crumbs);
    }
}

/// Who can say what lies at one of the card's addresses.
type Where = Box<dyn Fn(u64) -> Option<String> + Send + Sync>;
static WHERE: OnceLock<Where> = OnceLock::new();

/// Who can say where the card has what is ours.
type All = Box<dyn Fn() -> String + Send + Sync>;
static ALL: OnceLock<All> = OnceLock::new();

/// `says` is asked what lies at the address a card could not read, `all` where everything is if nobody knows that address.
pub(crate) fn ask(says: Where, all: All) {
    let _ = WHERE.set(says);
    let _ = ALL.set(all);
}

/// All that is known of a device that is gone, for the end of a message. Whoever asks later (the present that fails) is told the same.
pub(crate) fn told(device: &ID3D12Device) -> String {
    static SAID: OnceLock<String> = OnceLock::new();
    // SAFETY: a plain query.
    let Err(why) = (unsafe { device.GetDeviceRemovedReason() }) else { return known(device) };
    SAID.get_or_init(|| {
        crate::settings::watch_next_start();
        let known = known(device);
        let options = to_blame(&known);
        if !options.is_empty() {
            BLAMED.store(true, Relaxed);
            crate::settings::off_after_loss(options);
        }
        format!("; the card's device is gone: {why}{known}")
    })
    .clone()
}

/// The report named a program that only a few options bring.
static BLAMED: AtomicBool = AtomicBool::new(false);

/// Whether the report itself says which option the card was lost with. (Nobody has to guess then.)
pub(super) fn blamed() -> bool {
    BLAMED.load(Relaxed)
}

/// The options without which the program the card was at does not run, the likeliest first. (These two build the mask of the shadows with the hair
/// looked up in the picture, and the game takes them only where some option of the shadows is raised. Cards were lost at the first again and
/// again, at every start for some players: most with the lamps' shadows traced, one with the sun's alone.)
fn to_blame(known: &str) -> &'static [&'static str] {
    let there = ["888af37a584acf98", "2889c21328c69e58"].iter().any(|cs| known.contains(&format!(" of \"cs={cs}\"")));
    if there { &["rt_local_shadows rt_directional_shadows", "shadow_soft_shadows shadow_alpha_tinted_shadows"] } else { &[] }
}

/// What the runtime kept, as far as it was to.
fn known(device: &ID3D12Device) -> String {
    let mut text = super::stood::told();
    if watched() {
        text += &fault(device);
    }
    if on() {
        text += &lists_of(device);
    }
    if !text.contains(COULD_NOT_READ)
        && let Some(all) = ALL.get()
    {
        let _ = write!(text, "; addresses of the card's: {}", all());
    }
    text
}

const COULD_NOT_READ: &str = "; it could not read ";

/// The address the card could not read, what is there now, and what was there and went lately.
fn fault(device: &ID3D12Device) -> String {
    let Ok(kept) = device.cast::<ID3D12DeviceRemovedExtendedData>() else { return "; the runtime keeps nothing".into() };
    // SAFETY: what the runtime kept is there as long as the device; the nodes are walked as they are linked, their names end with a nought.
    unsafe {
        let found = match kept.GetPageFaultAllocationOutput() {
            Ok(found) if found.PageFaultVA != 0 => found,
            Ok(_) => return "; no address it could not read".into(),
            Err(e) => return format!("; nothing of an address it could not read ({e})"),
        };
        let mut text = format!("{COULD_NOT_READ}{:#x}", found.PageFaultVA);
        if let Some(what) = WHERE.get().and_then(|says| says(found.PageFaultVA)) {
            let _ = write!(text, ": {what}");
        }
        for (what, mut node) in [("there now", found.pHeadExistingAllocationNode), ("gone lately", found.pHeadRecentFreedAllocationNode)] {
            let mut all = Vec::new();
            while let Some(n) = node.as_ref()
                && all.len() < 12
            {
                let name = if n.ObjectNameW.is_null() { "without a name".into() } else { n.ObjectNameW.to_string().unwrap_or_default() };
                all.push(format!("{name} (kind {})", n.AllocationType.0));
                node = n.pNext;
            }
            let _ = write!(text, "; {what}: {}", if all.is_empty() { "nothing".into() } else { all.join(", ") });
        }
        text
    }
}

/// What the runtime kept of the lists the card did not finish: of ours by our names, of any other (the window's, Streamline's, a library's) what it is called.
fn lists_of(device: &ID3D12Device) -> String {
    let mut text = String::new();
    let Ok(kept) = device.cast::<ID3D12DeviceRemovedExtendedData>() else { return text };
    // SAFETY: what the runtime kept is there as long as the device; the nodes are walked as they are linked, each record has its count.
    unsafe {
        let Ok(crumbs) = kept.GetAutoBreadcrumbsOutput() else { return text };
        let lists = lists();
        let mut waiting = 0;
        let mut node = crumbs.pHeadAutoBreadcrumbNode;
        while let Some(n) = node.as_ref() {
            node = n.pNext;
            let done = n.pLastBreadcrumbValue.as_ref().map_or(0, |&d| d as usize);
            if done == 0 || done >= n.BreadcrumbCount as usize || n.pCommandHistory.is_null() {
                waiting += u32::from(done == 0 && n.BreadcrumbCount != 0);
                continue;
            }
            let history = std::slice::from_raw_parts(n.pCommandHistory, n.BreadcrumbCount as usize);
            let called = |wide: PCWSTR, narrow: *const u8| match () {
                () if !wide.is_null() => wide.to_string().unwrap_or_default(),
                () if !narrow.is_null() => PCSTR(narrow).to_string().unwrap_or_default(),
                () => String::new(),
            };
            let by_name = || titled(&called(n.pCommandListDebugNameW, n.pCommandListDebugNameA)).and_then(|l| lists.get(&l));
            let names = n.pCommandList.as_ref().and_then(|l| lists.get(&(l.as_raw() as usize))).or_else(by_name);
            let _ = match names {
                Some(crumbs) => {
                    let names: Vec<String> = crumbs.iter().map(Crumb::says).collect();
                    write!(text, "; a list of the PC renderer stopped at command {done} of {}: {}", history.len(), at(history, &names, done))
                }
                None => {
                    let [list, queue] = [called(n.pCommandListDebugNameW, n.pCommandListDebugNameA), called(n.pCommandQueueDebugNameW, n.pCommandQueueDebugNameA)];
                    write!(text, "; {}", other(&list, &queue, history, done))
                }
            };
        }
        if waiting != 0 {
            let _ = write!(text, "; {waiting} lists with no command done");
        }
    }
    text
}

/// A list without names of ours that stopped at command `done`: whose it is, and the kinds of the commands around that one.
fn other(list: &str, queue: &str, history: &[D3D12_AUTO_BREADCRUMB_OP], done: usize) -> String {
    let called = |name: &str| if name.is_empty() { "without a name".to_owned() } else { format!("\"{name}\"") };
    let (from, to) = (done.saturating_sub(4), (done + 4).min(history.len()));
    let around: Vec<_> = (from..to).map(|i| format!("{}{}", history[i].0, if i == done { " HERE" } else { "" })).collect();
    format!("another list ({}, on the queue {}) stopped at command {done} of {}; the ops there: {}", called(list), called(queue), history.len(), around.join(", "))
}

/// The work between the barriers around command `done`, which may all have been under way: nothing there waits for another.
fn at(history: &[D3D12_AUTO_BREADCRUMB_OP], names: &[String], done: usize) -> String {
    let barrier = |op: &D3D12_AUTO_BREADCRUMB_OP| *op == D3D12_AUTO_BREADCRUMB_OP_RESOURCEBARRIER || *op == D3D12_AUTO_BREADCRUMB_OP_BARRIER;
    let marker = |op: &&D3D12_AUTO_BREADCRUMB_OP| **op == D3D12_AUTO_BREADCRUMB_OP_SETMARKER;
    let from = history[..done].iter().rposition(barrier).map_or(0, |b| b + 1);
    let to = history[done..].iter().position(barrier).map_or(history.len(), |b| (done + b).max(done + 1));
    // The marker in front of the first of them stands for it, wherever it is.
    let first = history[..from].iter().filter(marker).count().saturating_sub(1);
    let here = history[..=done].iter().filter(marker).count().saturating_sub(1);
    let last = history[..to].iter().filter(marker).count();
    let mut text = format!("commands {from} to {to} between barriers, it was at op {} of \"{}\"; there:", history[done].0, names.get(here).map_or("?", |n| n));
    for (i, name) in names.iter().enumerate().take(last).skip(first.max(here.saturating_sub(NAMES / 2))).take(NAMES) {
        let _ = write!(text, " [{i}{} {name}]", if i == here { " HERE" } else { "" });
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_found_again_by_its_name() {
        assert_eq!([0x1ef_78d8_9ff0, 1].map(|l| titled(&title(l))), [Some(0x1ef_78d8_9ff0), Some(1)]);
        assert_eq!(["", "sl.dlssg.list", "Clancy's list "].map(titled), [None; 3]);
    }

    #[test]
    fn the_record_is_on_when_asked_for_and_after_a_loss() {
        assert_eq!([wanted(None, false), wanted(None, true)], [[false; 2], [true; 2]]);
        assert_eq!([wanted(Some("0"), true), wanted(Some("faults"), true), wanted(Some("1"), false)], [[false; 2], [true, false], [true; 2]]);
    }

    #[test]
    fn the_size_of_a_draw_is_kept_from_the_cards_memory() {
        let Some(gpu) = super::super::testgpu::Gpu::get() else { return };
        let from = super::super::testgpu::committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 256, D3D12_RESOURCE_FLAG_NONE);
        let words: Vec<u8> = [7u32, 300, 2, 0, 0, 0, u32::MAX, u32::MAX, u32::MAX].iter().flat_map(|w| w.to_le_bytes()).collect();
        gpu.write_buffer(&from, 0, &words);
        let all = Sizes::new(&gpu.device).unwrap();
        let mut at = Vec::new();
        // SAFETY: a list of the test's own, run to its end.
        gpu.run(|l| at = [(1, 4), (3, 24), (2, 0)].map(|(kind, offset)| (unsafe { all.take(l, kind, &from, offset) }, kind)).to_vec());
        assert_eq!([all.says(at[0]), all.says(at[1]), all.says(at[2])], ["of 300 x 2", "of 4294967295 x 4294967295 x 4294967295 groups", "of 7 x 300 x 2 groups"]);
        // One whose list never ran.
        // SAFETY: as above.
        unsafe { all.at.add(9).cast::<u32>().write_volatile(UNWRITTEN) };
        assert_eq!(all.says((9, 3)), "of a size the card had not read yet");
        assert!(gpu.complaints().is_empty());
    }

    #[test]
    #[ignore = "a measurement"]
    fn what_keeping_the_sizes_of_a_frame_costs() {
        let Some(gpu) = super::super::testgpu::Gpu::get() else { return };
        let from = super::super::testgpu::committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 1 << 20, D3D12_RESOURCE_FLAG_NONE);
        let all = Sizes::new(&gpu.device).unwrap();
        let nothing = (0..5).map(|_| time(&gpu, &|_| {})).min().unwrap();
        // SAFETY: a list of the test's own, run to its end.
        let taken = (0..5).map(|_| time(&gpu, &|l| (0..10_000).for_each(|i| unsafe { all.take(l, 3, &from, i * 20); }))).min().unwrap();
        println!("  10000 of them: {:.2} ms to record and run", (taken - nothing).as_secs_f64() * 1000.0);
    }

    fn time(gpu: &super::super::testgpu::Gpu, records: &dyn Fn(&ID3D12GraphicsCommandList7)) -> std::time::Duration {
        let began = std::time::Instant::now();
        gpu.run(|l| records(l));
        began.elapsed()
    }

    #[test]
    fn a_list_used_again_after_the_loss_keeps_its_names() {
        const LIST: usize = 1;
        let names = || lists().get(&LIST).map(|l| l.iter().map(|c| c.name.clone()).collect::<Vec<_>>());
        let crumbs = |all: &[&str]| all.iter().map(|&n| Crumb { name: n.to_owned(), size: None }).collect::<Vec<_>>();
        keep(LIST, crumbs(&["cs=1"]));
        keep(LIST, crumbs(&["cs=2", "cs=3"]));
        stops();
        keep(LIST, Vec::new());
        let kept = names();
        GONE.store(false, Relaxed);
        lists().remove(&LIST);
        assert_eq!(kept.unwrap(), ["cs=2", "cs=3"]);
    }

    #[test]
    fn an_option_is_blamed_only_for_the_program_the_card_was_at() {
        const M: D3D12_AUTO_BREADCRUMB_OP = D3D12_AUTO_BREADCRUMB_OP_SETMARKER;
        const D: D3D12_AUTO_BREADCRUMB_OP = D3D12_AUTO_BREADCRUMB_OP_DISPATCH;
        let names = ["cs=02737aba304c298a", "cs=888af37a584acf98", "cs=47608b6c13152cd1"].map(String::from);
        let blamed = [1, 3, 5].map(|done| to_blame(&at(&[M, D, M, D, M, D], &names, done)));
        assert_eq!(blamed.map(<[_]>::len), [0, 2, 0]);
        assert!(blamed[1].iter().flat_map(|row| row.split(' ')).all(|key| crate::settings::is_one(key)));
        assert!(to_blame("; no address it could not read").is_empty());
    }

    #[test]
    fn a_list_that_is_not_the_renderers_is_told_too() {
        const D: D3D12_AUTO_BREADCRUMB_OP = D3D12_AUTO_BREADCRUMB_OP_DISPATCH;
        const B: D3D12_AUTO_BREADCRUMB_OP = D3D12_AUTO_BREADCRUMB_OP_BARRIER;
        let says = other("theirs", "", &[B, D, B], 1);
        assert!(says.contains("(\"theirs\", on the queue without a name) stopped at command 1 of 3"), "{says}");
        assert!(says.ends_with(&format!("{}, {} HERE, {}", B.0, D.0, B.0)), "{says}");
    }

    #[test]
    fn the_name_of_the_command_the_card_was_at_is_found() {
        const M: D3D12_AUTO_BREADCRUMB_OP = D3D12_AUTO_BREADCRUMB_OP_SETMARKER;
        const D: D3D12_AUTO_BREADCRUMB_OP = D3D12_AUTO_BREADCRUMB_OP_DISPATCH;
        const B: D3D12_AUTO_BREADCRUMB_OP = D3D12_AUTO_BREADCRUMB_OP_BARRIER;
        let names: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
        let history = [M, D, B, M, D, M, D, D, B, M, D];
        // At the second dispatch of "c", which "b" may still run beside; the markers' own places count as what they stand for.
        for done in [6, 7] {
            let says = at(&history, &names, done);
            assert!(says.contains("commands 3 to 8") && says.contains("of \"c\"") && says.contains("[1 b] [2 HERE c]") && !says.contains(" d]"), "{says}");
        }
        assert!(at(&history, &names, 10).contains("[3 HERE d]"));
        // A barrier between a marker and its command: the name is still told.
        assert!(at(&[M, B, D, D], &names, 2).contains("[0 HERE a]"));
    }
}
