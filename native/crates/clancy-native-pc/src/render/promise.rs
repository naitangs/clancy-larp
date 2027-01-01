//! What Windows can still promise of memory (its "commit"): the PC's own and the page files, for all programs together. At its end every request for
//! memory fails, and the game ends soon after.
//!
//! What lies on the card counts there as well, byte for byte: Windows keeps a place for it, in case it has to go. So textures that are only kept for the
//! next one who wants them ([`super::files`]) can take the last of a PC's memory while a large card has plenty. Here is how much of them may stay.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
/// So much of it is left to what cannot wait, by the textures nobody shows.
const FLOOR: u64 = 4 * GIB;
/// The player is told from here on.
const LITTLE: u64 = 3 * GIB / 2;
/// After a request that failed, only what is there at the moment counts, for so long: Windows takes its time to make a page file larger.
const DOUBT: u64 = 60_000;

/// Milliseconds since the first question.
fn now() -> u64 {
    static BEGAN: OnceLock<Instant> = OnceLock::new();
    BEGAN.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Until then the page files' growth does not count.
static DOUBTED: AtomicU64 = AtomicU64::new(0);
/// A request failed and nobody has told the player yet.
static REFUSED: AtomicBool = AtomicBool::new(false);

/// Windows had no memory for somebody: what is only kept goes at once, as far as it has to.
pub(crate) fn refused() {
    DOUBTED.store(now() + DOUBT, Relaxed);
    REFUSED.store(true, Relaxed);
}

/// Bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Promise {
    /// What can still be promised as things are, and all that can be.
    left: u64,
    all: u64,
    /// What the page files may still grow by.
    more: u64,
}

fn promise() -> Option<Promise> {
    // SAFETY: a question with a structure that says how large it is.
    let said = unsafe {
        let mut all: MEMORYSTATUSEX = std::mem::zeroed();
        all.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut all) != 0).then_some(all)
    }?;
    Some(Promise { left: said.ullAvailPageFile, all: said.ullTotalPageFile, more: growth(said.ullTotalPageFile, said.ullTotalPhys) })
}

/// How many bytes of textures nobody shows may stay, of `kept` that there are. `spare`: what is free already in heaps that have not gone back yet.
pub(super) fn may_stay(kept: u64, spare: u64) -> u64 {
    let Some(p) = promise() else { return u64::MAX };
    let left = p.left + if now() < DOUBTED.load(Relaxed) { 0 } else { p.more };
    tell(left);
    stays(kept, spare, left)
}

fn stays(kept: u64, spare: u64, left: u64) -> u64 {
    kept.saturating_add(spare).saturating_add(left).saturating_sub(FLOOR)
}

/// The player hears once that there is hardly any left.
fn tell(left: u64) {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if (left < LITTLE || REFUSED.load(Relaxed)) && !TOLD.swap(true, Relaxed) {
        crate::panels::warning_notice(clancy_native_core::i18n::text("notice.memory.title"), clancy_native_core::i18n::text("notice.memory.none"));
    }
}

/// For the log.
pub(crate) fn line() -> Option<String> {
    let p = promise()?;
    // SAFETY: a question about this program with a structure that says how large it is.
    let ours = unsafe {
        let mut game: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        game.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        (K32GetProcessMemoryInfo(GetCurrentProcess(), &mut game, game.cb) != 0).then_some(game.PagefileUsage as u64)
    }?;
    Some(said(p, ours))
}

fn said(p: Promise, ours: u64) -> String {
    let [left, all, more, ours] = [p.left, p.all, p.more, ours].map(|bytes| bytes >> 20);
    format!("Windows' memory with the page file: {left} MB left of {all} MB (the page file may grow by {more} MB), this program has {ours} MB, the card's included")
}

// ---- The page files ------------------------------------------------------------------------------------------------------------------------

/// What the page files may still grow by. (The space on their drives is looked at every few seconds.)
fn growth(all: u64, memory: u64) -> u64 {
    static FILES: OnceLock<Vec<PageFile>> = OnceLock::new();
    static NEXT: AtomicU64 = AtomicU64::new(0);
    static LAST: AtomicU64 = AtomicU64::new(0);
    let files = FILES.get_or_init(page_files);
    let (now, next) = (now(), NEXT.load(Relaxed));
    if now >= next && NEXT.compare_exchange(next, now + 5000, Relaxed, Relaxed).is_ok() {
        let drives: Vec<_> = files.iter().map(|f| drive(&f.root)).collect();
        LAST.store(growth_of(all, memory, files, &drives), Relaxed);
    }
    LAST.load(Relaxed)
}

/// Its drive (`C:\`) and the most it may have in MiB; none: Windows decides.
#[derive(Debug, PartialEq)]
struct PageFile {
    root: String,
    most: Option<u64>,
}

/// Windows makes a page file it looks after itself up to three times the memory large, and an eighth of its drive. `drives`: size and free space of each
/// file's.
fn growth_of(all: u64, memory: u64, files: &[PageFile], drives: &[Option<(u64, u64)>]) -> u64 {
    let (mut most, mut room, mut roots) = (0u64, 0u64, Vec::new());
    for (file, drive) in files.iter().zip(drives) {
        let Some((size, free)) = *drive else { continue };
        most += file.most.map_or((3 * memory).max(4 * GIB).min(size / 8), |mib| mib * MIB);
        if !roots.contains(&&file.root) {
            roots.push(&file.root);
            room += free.saturating_sub(8 * GIB);
        }
    }
    most.saturating_sub(all.saturating_sub(memory)).min(room)
}

fn page_files() -> Vec<PageFile> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ, RegGetValueW};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, name) = (wide(r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management"), wide("PagingFiles"));
    let mut buffer = vec![0u16; 4096];
    let mut bytes = (2 * buffer.len()) as u32;
    // SAFETY: two texts with an end, and room for as many bytes as is said.
    let said = unsafe {
        let kinds = RRF_RT_REG_MULTI_SZ | RRF_RT_REG_SZ;
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), kinds, std::ptr::null_mut(), buffer.as_mut_ptr().cast(), &mut bytes)
    };
    if said != 0 {
        return Vec::new();
    }
    let windows = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let text = String::from_utf16_lossy(&buffer[..(bytes as usize / 2).min(buffer.len())]);
    text.split('\0').filter_map(|entry| page_file(entry, &windows)).collect()
}

/// `<path> [<least> <most>]`: without sizes, or with a most of nought, Windows looks after it; `?:\pagefile.sys` lies where Windows does.
fn page_file(entry: &str, windows: &str) -> Option<PageFile> {
    let mut parts = entry.split_whitespace();
    let drive = parts.next()?.get(..2).filter(|d| d.ends_with(':'))?;
    let drive = if drive.starts_with('?') { windows.get(..2)? } else { drive };
    let most = parts.nth(1).and_then(|n| n.parse().ok()).filter(|&n| n > 0);
    Some(PageFile { root: format!(r"{}\", drive.to_ascii_uppercase()), most })
}

/// A drive's size and free space.
fn drive(root: &str) -> Option<(u64, u64)> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
    let (mut free, mut size) = (0, 0);
    // SAFETY: a text with an end and two places for the answers.
    (unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut size, std::ptr::null_mut()) } != 0).then_some((size, free))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn textures_nobody_shows_go_before_windows_has_nothing_left() {
        // Plenty: all may stay, and more.
        assert!(stays(13 * GIB, 0, 20 * GIB) >= 13 * GIB);
        // A large card, little else: so many go that the floor is free again.
        assert_eq!(stays(13 * GIB, 0, GIB), 10 * GIB);
        assert_eq!(stays(13 * GIB, 0, 0), 9 * GIB);
        // What is free in heaps already is on its way back: not twice.
        assert_eq!(stays(10 * GIB, 3 * GIB, GIB), 10 * GIB);
        assert_eq!(stays(2 * GIB, 0, GIB), 0, "no more than there is");
    }

    #[test]
    fn page_files_grow_as_far_as_they_may() {
        let of = |entry: &str| page_file(entry, "C:").unwrap();
        assert_eq!(of(r"?:\pagefile.sys"), PageFile { root: r"C:\".into(), most: None });
        assert_eq!(of(r"d:\pagefile.sys 0 0"), PageFile { root: r"D:\".into(), most: None });
        assert_eq!(of(r"C:\pagefile.sys 16384 49152"), PageFile { root: r"C:\".into(), most: Some(49152) });
        assert_eq!(page_file("", "C:"), None);
        let (own, chosen) = ([of(r"C:\pagefile.sys")], [of(r"C:\pagefile.sys 16384 16384")]);
        let roomy = [Some((1000 * GIB, 500 * GIB))];
        // 32 GiB of memory and a file of 16: up to 96.
        assert_eq!(growth_of(48 * GIB, 32 * GIB, &own, &roomy), 80 * GIB);
        assert_eq!(growth_of(48 * GIB, 32 * GIB, &chosen, &roomy), 0, "the player's own size");
        assert_eq!(growth_of(48 * GIB, 32 * GIB, &own, &[Some((1000 * GIB, 10 * GIB))]), 2 * GIB, "a full drive");
        assert_eq!(growth_of(48 * GIB, 32 * GIB, &own, &[None]), 0);
        assert_eq!(growth_of(32 * GIB, 32 * GIB, &[], &[]), 0);
    }

    #[test]
    fn the_log_says_how_much_is_left() {
        let p = Promise { left: 900 * MIB, all: 48_742 * MIB, more: 0 };
        let text = "Windows' memory with the page file: 900 MB left of 48742 MB (the page file may grow by 0 MB), this program has 41000 MB, the card's included";
        assert_eq!(said(p, 41_000 * MIB), text);
        let p = promise().expect("Windows' figures");
        assert!(p.left <= p.all && line().is_some());
    }
}
