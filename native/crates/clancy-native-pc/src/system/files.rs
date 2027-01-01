//! The game's files (docs/PC_SYSTEM.md, "Files"): where its drives are on this machine, how a file is opened and read, and what lies where in a
//! packed one.
//!
//! The engine keeps every file open it has once opened, and knows it by an object ([`GameFile`]) that is made here. A packed file is cut into
//! blocks, each packed for itself; a table at its beginning says where they are.

use std::ffi::{CStr, c_char};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_HANDLE_EOF, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE, SetLastError};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_NO_BUFFERING, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FindFirstFileW, GetFileAttributesW,
    GetFileInformationByHandle, INVALID_FILE_ATTRIBUTES, OPEN_EXISTING, ReadFile, WIN32_FIND_DATAW,
};
use windows_sys::Win32::System::IO::OVERLAPPED;
use windows_sys::Win32::System::Threading::SetEvent;

use super::imports::Ours;
use super::reads::{self, Packing, Read, Source};

/// What the engine calls a drive, and the folder in its place.
pub(super) struct Drive {
    letter: u8,
    folder: Vec<u16>,
}

impl Drive {
    pub(super) fn new(letter: u8, folder: &Path) -> Drive {
        let mut folder: Vec<u16> = folder.as_os_str().encode_wide().collect();
        while folder.last().is_some_and(|&end| end == u16::from(b'\\') || end == u16::from(b'/')) {
            folder.pop();
        }
        Drive { letter, folder }
    }
}

/// The game's own (`g`), and the one for what it needs only for a while (`t`).
static DRIVES: OnceLock<[Drive; 2]> = OnceLock::new();

/// The folder for what the game keeps besides its saves (its photos and settings), without a separator at its end. The engine is told where that is on
/// this machine ([`super::title::folder`]) and names it so: on a drive `G:` of the player's it is not in the game's folder.
static KEPT: OnceLock<String> = OnceLock::new();

fn kept() -> &'static str {
    KEPT.get().map_or("", |kept| kept)
}

/// The same for others of ours; none before the start has said it.
pub(crate) fn storage() -> Option<&'static Path> {
    Some(kept()).filter(|kept| !kept.is_empty()).map(Path::new)
}

/// Whether a path is that folder's (`kept`) or of something in it.
fn is_kept(kept: &str, path: &str) -> bool {
    let rest = path.get(..kept.len()).filter(|start| !kept.is_empty() && start.eq_ignore_ascii_case(kept)).map(|_| &path[kept.len()..]);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
}

/// How many words the engine has room for in a path, with its end.
const ROOM: usize = 256;

/// A path of the engine's in the way the console spells it.
fn spelled(path: &str) -> String {
    // (`xg:` and `xd:` are `g:` and `d:`.)
    let path = if path.starts_with("xg:") || path.starts_with("xd:") { &path[1..] } else { path };
    path.replace('/', "\\")
}

/// Where that is on this machine.
fn real(drives: &[Drive], kept: &str, spelled: &str) -> Vec<u16> {
    let bare = [r"\??\", r"\\?\", r"\?\"].iter().find_map(|start| spelled.strip_prefix(start)).unwrap_or(spelled);
    let drive = match bare.as_bytes() {
        _ if is_kept(kept, bare) => return bare.encode_utf16().collect(),
        [letter, b':', ..] => drives.iter().find(|drive| drive.letter == letter.to_ascii_lowercase()),
        _ => None,
    };
    match drive {
        Some(drive) => {
            let rest = bare[2..].trim_start_matches('\\');
            drive.folder.iter().copied().chain("\\".encode_utf16()).chain(rest.encode_utf16()).collect()
        }
        None => spelled.encode_utf16().collect(),
    }
}

fn drives() -> &'static [Drive] {
    DRIVES.get().map_or(&[], |drives| drives)
}

/// A file that is open for reading at any place, by any number of threads at once.
pub(super) struct File {
    /// Handles nobody reads with just now. They are not for overlapped reads, so that the reading thread itself waits for the drive: with an
    /// overlapped one Windows leaves that to threads of its own if it has not got the bytes in memory, and on a busy processor such a read took five
    /// times as long. A mod that changes what is read ([`crate::mods::file_reads`]) needs reads that have ended when Windows answers, too.
    /// (With one such handle Windows makes one read wait for the other, so there are as many as there were reads at once.)
    free: Mutex<Vec<Handle>>,
    /// Where it is, for Windows; it ends with a nought.
    path: Box<[u16]>,
    /// As the engine spells it, in small letters.
    pub(super) name: Box<str>,
    pub(super) bytes: u64,
    /// When it was last written.
    pub(super) time: u64,
}

/// A handle of our own.
struct Handle(HANDLE);
// SAFETY: Windows' handle, which any thread may use.
unsafe impl Send for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: its own.
        unsafe { CloseHandle(self.0) };
    }
}

impl File {
    /// `path` ends with a nought.
    pub(super) fn open(path: &[u16], name: &str) -> io::Result<File> {
        let handle = Self::opened(path, 0)?;
        // SAFETY: a structure of numbers.
        let mut about: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: the file's handle, and room for the answer.
        if unsafe { GetFileInformationByHandle(handle.0, &mut about) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let long = |high: u32, low: u32| u64::from(high) << 32 | u64::from(low);
        Ok(File {
            free: Mutex::new(vec![handle]),
            path: path.into(),
            name: name.to_lowercase().into(),
            bytes: long(about.nFileSizeHigh, about.nFileSizeLow),
            time: long(about.ftLastWriteTime.dwHighDateTime, about.ftLastWriteTime.dwLowDateTime),
        })
    }

    fn opened(path: &[u16], how: u32) -> io::Result<Handle> {
        assert_eq!(path.last(), Some(&0));
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        // SAFETY: a path with its end.
        let handle = unsafe {
            CreateFileW(path.as_ptr(), GENERIC_READ, share, std::ptr::null(), OPEN_EXISTING, how, std::ptr::null_mut())
        };
        if handle == INVALID_HANDLE_VALUE { Err(io::Error::last_os_error()) } else { Ok(Handle(handle)) }
    }

    /// Opens it once more. A handle for a drive that went stays dead, though the drive is back and has the same letter. (Others may be reading with the
    /// old one just now: it stays open. That is seldom.)
    fn anew(&self) {
        match File::open(&self.path, &self.name) {
            Ok(same) if (same.bytes, same.time) == (self.bytes, self.time) => {
                *self.free.lock().unwrap_or_else(|e| e.into_inner()) = same.free.into_inner().unwrap_or_else(|e| e.into_inner());
                tracing::info!("files: {} is opened anew", self.name);
            }
            Ok(_) => tracing::warn!("files: {} is another file by now", self.name),
            Err(why) => tracing::info!(%why, "files: {} cannot be opened anew yet", self.name),
        }
    }

    /// A mod changes what is read, and may know a read only as the engine asks for it.
    pub(super) fn each_by_itself(&self) -> bool {
        crate::mods::file_reads::changed()
    }

    /// All of `out`, from the file's byte `at` on. What cannot be read now is tried again for some seconds ([`PAUSES`]).
    pub(super) fn read(&self, mut at: u64, mut out: &mut [u8]) -> io::Result<()> {
        let mut pauses = PAUSES.into_iter();
        while !out.is_empty() {
            match self.some(at, out) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    out = &mut out[n..];
                    at += n as u64;
                }
                Err(why) => {
                    let Some(pause) = pauses.next().filter(|&pause| pause <= PASSES || is_gone(&why)) else { return Err(why) };
                    if AGAIN.fetch_add(1, Relaxed) == 0 {
                        tracing::warn!(%why, "files: {} at {at:#x} cannot be read just now; it is tried again (counted from here on)", self.name);
                    }
                    std::thread::sleep(Duration::from_millis(pause));
                    if pause >= ANEW {
                        self.anew();
                    }
                }
            }
        }
        Ok(())
    }

    /// `bytes` of them from `at` on as the drive has them, past what Windows keeps of the file in memory: a copy there that went bad stays bad however
    /// often it is read.
    pub(super) fn from_drive(&self, at: u64, bytes: usize) -> io::Result<Vec<u8>> {
        /// (Such a read begins and ends with a sector of the drive, and so does its place in memory. No drive has larger ones.)
        #[repr(C, align(4096))]
        #[derive(Clone, Copy)]
        struct Sector([u8; 4096]);
        const SECTOR: usize = size_of::<Sector>();
        let one = Self::opened(&self.path, FILE_FLAG_NO_BUFFERING)?;
        let before = (at % SECTOR as u64) as usize;
        let mut sectors = vec![Sector([0; SECTOR]); (before + bytes).div_ceil(SECTOR)];
        let from = at - before as u64;
        // SAFETY: a structure of numbers and nothing.
        let mut place: OVERLAPPED = unsafe { std::mem::zeroed() };
        place.Anonymous.Anonymous.Offset = from as u32;
        place.Anonymous.Anonymous.OffsetHigh = (from >> 32) as u32;
        let mut n = 0;
        // SAFETY: our own handle and room for as many bytes; the read has ended when Windows answers.
        if unsafe { ReadFile(one.0, sectors.as_mut_ptr().cast(), (sectors.len() * SECTOR) as u32, &mut n, &mut place) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the sectors, which are bytes.
        let all = unsafe { std::slice::from_raw_parts(sectors.as_ptr().cast::<u8>(), n as usize) };
        all.get(before..before + bytes).map(<[u8]>::to_vec).ok_or_else(|| io::ErrorKind::UnexpectedEof.into())
    }

    fn some(&self, at: u64, out: &mut [u8]) -> io::Result<usize> {
        /// (Windows counts them with 32 bits.)
        const MOST: usize = 1 << 30;
        let free = || self.free.lock().unwrap_or_else(|e| e.into_inner());
        let one = free().pop();
        let one = one.map_or_else(|| Self::opened(&self.path, 0), Ok)?;
        // SAFETY: a structure of numbers and nothing.
        let mut place: OVERLAPPED = unsafe { std::mem::zeroed() };
        place.Anonymous.Anonymous.Offset = at as u32;
        place.Anonymous.Anonymous.OffsetHigh = (at >> 32) as u32;
        let mut n = 0;
        // SAFETY: a handle nobody else has now, of a file that was not opened for overlapped reads: the read has ended when Windows answers.
        if unsafe { ReadFile(one.0, out.as_mut_ptr(), out.len().min(MOST) as u32, &mut n, &mut place) } != 0 {
            free().push(one);
            return Ok(n as usize);
        }
        let why = io::Error::last_os_error();
        if why.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) {
            free().push(one);
            return Ok(0);
        }
        Err(why)
    }
}

/// How long it waits before it reads again what could not be read, in milliseconds, each time: a drive wakes up, a cable was touched, or Windows had
/// no memory for the read just then (error 1450). The engine takes noughts for data, so one such moment would be a hole in the world, or its end.
const PAUSES: [u64; 7] = [0, 20, 100, 400, 1500, 3000, 5000];
/// Behind a pause as long as this, the file is opened anew as well.
const ANEW: u64 = 400;
/// A longer pause than this is only for a drive that went: it may come back. What a drive cannot read it will not read in five seconds either.
const PASSES: u64 = 1500;

fn is_gone(why: &io::Error) -> bool {
    // (Windows' names: INVALID_HANDLE, NOT_READY, DEV_NOT_EXIST, NETNAME_DELETED, NO_SUCH_DEVICE, FILE_INVALID, IO_DEVICE, DEVICE_NOT_CONNECTED.)
    [6, 21, 55, 64, 433, 1006, 1117, 1167].map(Some).contains(&why.raw_os_error())
}

/// How often that was.
pub(super) static AGAIN: AtomicU64 = AtomicU64::new(0);

/// A file of the game's, as the engine knows it.
#[repr(C)]
pub(super) struct GameFile {
    file: &'static File,
    /// How many bytes it has, unpacked.
    bytes: u64,
    time: u64,
    /// Where the engine reads next.
    next: u64,
    /// Of a packed one: a word for each block, and one for where the last one ends.
    table: *const u64,
    entries: u32,
    _0: u32,
    /// (The console's handle of one that is not packed: nobody but the engine's reading function had it.)
    handle: HANDLE,
    /// The file's first bytes, or what stands behind a packed one's table: not how it begins.
    mark: [u8; 16],
}

// SAFETY: made once and never changed but for `next`, which is the engine's; the table is there for good.
unsafe impl Send for GameFile {}
unsafe impl Sync for GameFile {}

/// How a packed file begins.
const PACKED: &[u8; 4] = b"RDS5";
/// What is before its table.
const BEFORE: usize = 16;
/// The engine counts places in files by so many bytes, and places in what is unpacked by so many.
const STEP: u64 = 256;
const PART: u64 = 4096;

/// One block of a packed file: where it lies, how many bytes that are, and what they are once unpacked: from which byte of the whole on, how many.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Block {
    place: u64,
    stored: u64,
    first: u64,
    bytes: u64,
    packing: Option<Packing>,
}

impl Block {
    /// The one between two words of the table.
    fn between(word: u64, next: u64) -> Block {
        let place = |word: u64| (word & 0x3FF_FFFF) * STEP;
        let first = |word: u64| (word >> 30 & 0x3F_FFFF) * PART;
        let packing = match word >> 26 & 0xF {
            0 => Some(Packing::None),
            blocks @ 1..=7 => Some(Packing::Blocks(blocks as u8)),
            8 | 10 | 14 | 15 => Some(Packing::Stream),
            // (With something else done to the bytes before. No file of the game's has any.)
            _ => None,
        };
        // (The last bytes a packed one has room for may be none of it.)
        let unused = if packing == Some(Packing::None) { 0 } else { word >> 52 };
        Block {
            place: place(word),
            stored: place(next).saturating_sub(place(word)).saturating_sub(unused),
            first: first(word),
            bytes: first(next).saturating_sub(first(word)),
            packing,
        }
    }
}

/// How much of a file that is not packed is read at once.
const PIECE: u64 = 128 << 20;

impl GameFile {
    /// Makes the engine's object of a file.
    fn new(file: File) -> io::Result<GameFile> {
        let mut start = vec![0; file.bytes.min(PART) as usize];
        file.read(0, &mut start)?;
        let sixteen = |bytes: &[u8]| {
            let mut first = [0; 16];
            first[..bytes.len().min(16)].copy_from_slice(&bytes[..bytes.len().min(16)]);
            first
        };
        let (bytes, time) = (file.bytes, file.time);
        let file: &'static File = Box::leak(Box::new(file));
        let mut made =
            GameFile { file, bytes, time, next: 0, table: std::ptr::null(), entries: 0, _0: 0, handle: INVALID_HANDLE_VALUE, mark: sixteen(&start) };
        if start.len() >= BEFORE && start.starts_with(PACKED) {
            let word = |at: usize| u64::from_le_bytes(start[at..at + 8].try_into().unwrap_or_default());
            let entries = (word(0) >> 32) as u32;
            let table = BEFORE + entries as usize * 8;
            if entries < 2 || (table + 16) as u64 > bytes {
                return Err(io::Error::new(io::ErrorKind::InvalidData, format!("a table of {entries} blocks does not fit into it")));
            }
            let mut head = vec![0; table + 16];
            made.file.read(0, &mut head)?;
            let words: Box<[u64]> = head[BEFORE..table].chunks_exact(8).map(|word| u64::from_le_bytes(word.try_into().unwrap_or_default())).collect();
            made.bytes = word(8) & 0xFF_FFFF_FFFF;
            made.entries = entries;
            made.table = Box::leak(words).as_ptr();
            made.mark = sixteen(&head[table..]);
        }
        Ok(made)
    }

    fn table(&self) -> &[u64] {
        if self.table.is_null() {
            return &[];
        }
        // SAFETY: made with so many words, for good.
        unsafe { std::slice::from_raw_parts(self.table, self.entries as usize) }
    }

    /// What has to be read for the bytes of it from `at` on, to go to `to`. Nothing if the file does not have them, or not in that way: what is
    /// packed can only be had whole.
    pub(super) fn reads(&self, mut at: u64, to: usize, bytes: u64) -> Option<Vec<Read>> {
        let (from, end) = (at, at.checked_add(bytes)?);
        let mut reads = Vec::new();
        let table = self.table();
        if table.is_empty() {
            if end > self.bytes {
                return None;
            }
            while at < end {
                let n = (end - at).min(PIECE);
                reads.push(Read { from: Source::File(self.file, at), stored: n as u32, packing: Packing::None, to: to + (at - from) as usize, bytes: n as u32 });
                at += n;
            }
            return Some(reads);
        }
        // The last block that does not begin behind it.
        let mut i = table.partition_point(|word| (word >> 30 & 0x3F_FFFF) <= at / PART).checked_sub(1)?;
        while at < end {
            let block = Block::between(*table.get(i)?, *table.get(i + 1)?);
            let within = at.checked_sub(block.first)?;
            let n = (end - at).min(block.bytes.checked_sub(within)?);
            let packing = block.packing?;
            let whole = within == 0 && n == block.bytes;
            if n == 0 || packing != Packing::None && !whole {
                return None;
            }
            let (place, stored) = if packing == Packing::None { (block.place + within, n) } else { (block.place, block.stored) };
            reads.push(Read {
                from: Source::File(self.file, place),
                stored: u32::try_from(stored).ok()?,
                packing,
                to: to + (at - from) as usize,
                bytes: u32::try_from(n).ok()?,
            });
            at += n;
            i += 1;
        }
        Some(reads)
    }

    pub(super) fn file(&self) -> &'static File {
        self.file
    }
}

/// Said about a file, but not without end.
fn said(what: std::fmt::Arguments) {
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, Relaxed) < 32 {
        tracing::error!("files: {what}");
    }
}

/// With `CLANCY_NATIVE_FILES=1` the log says which files are opened, and which would be.
fn listed(what: std::fmt::Arguments) {
    static WANTED: OnceLock<bool> = OnceLock::new();
    if *WANTED.get_or_init(|| std::env::var("CLANCY_NATIVE_FILES").is_ok_and(|value| value == "1")) {
        tracing::info!("files: {what}");
    }
}

/// A path of the engine's.
///
/// # Safety
/// `path` is nothing or a text with an end.
unsafe fn path_of(path: *const c_char) -> Option<String> {
    // SAFETY: by the contract.
    (!path.is_null()).then(|| spelled(&unsafe { CStr::from_ptr(path) }.to_string_lossy()))
}

/// The engine wants a path as Windows has it, into its room of [`ROOM`] words.
extern "system" fn path(out: *mut u16, path: *const c_char) -> *mut u16 {
    // SAFETY: the engine's text.
    let mut there = unsafe { path_of(path) }.map(|path| real(drives(), kept(), &path)).unwrap_or_default();
    if there.len() >= ROOM {
        said(format_args!("a path is too long for the engine: {}", String::from_utf16_lossy(&there)));
        there.clear();
    }
    there.push(0);
    // SAFETY: the engine's room.
    unsafe { out.copy_from_nonoverlapping(there.as_ptr(), there.len()) };
    out
}

/// What the program asks others for.
pub(super) fn imports() -> Vec<Ours> {
    const NAMES: &str = "api-ms-win-crt-filesystem-l1-1-0.dll";
    const STREAMS: &str = "api-ms-win-crt-stdio-l1-1-0.dll";
    vec![
        ("api-ms-win-core-file-l1-1-0.dll", "GetFileAttributesA", attributes as *const () as usize),
        ("api-ms-win-core-file-l1-1-0.dll", "FindFirstFileW", first_in as *const () as usize),
        (NAMES, "_wstat64", about as *const () as usize),
        (NAMES, "remove", remove as *const () as usize),
        (STREAMS, "fopen", open_stream as *const () as usize),
        (STREAMS, "_wfopen", open_wide as *const () as usize),
    ]
}

// (A few parts of the game use files past the engine, as any program in C does, by the engine's names for them. The functions are those of
// Windows' own library for C, for what they give goes to others of it.)

/// A function of Windows' library for C.
macro_rules! of_c {
    ($name:literal: $kind:ty) => {{
        static AT: OnceLock<usize> = OnceLock::new();
        let at = *AT.get_or_init(|| {
            let symbol = clancy_native_pe::ImportSymbol::Name { hint: 0, name: $name.into() };
            super::program::of_windows("ucrtbase.dll", &symbol).expect(concat!("Windows' library for C has ", $name))
        });
        // SAFETY: the function of that name.
        unsafe { std::mem::transmute::<usize, $kind>(at) }
    }};
}

/// Where a file with this name is, with an end.
fn there(name: &str) -> Vec<u16> {
    let there = real(drives(), kept(), &spelled(name));
    listed(format_args!("{name}, past the engine: {}", String::from_utf16_lossy(&there)));
    there.into_iter().chain([0]).collect()
}

/// # Safety
/// Nothing, or a text with an end.
unsafe fn wide(text: *const u16) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: the caller's.
    unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(text, (0..).take_while(|&i| *text.add(i) != 0).count())) }
}

extern "C" fn about(name: *const u16, out: *mut std::ffi::c_void) -> i32 {
    // SAFETY: the game's text.
    of_c!("_wstat64": extern "C" fn(*const u16, *mut std::ffi::c_void) -> i32)(there(&unsafe { wide(name) }).as_ptr(), out)
}

extern "C" fn remove(name: *const c_char) -> i32 {
    of_c!("_wremove": extern "C" fn(*const u16) -> i32)(there(&super::text(name).unwrap_or_default()).as_ptr())
}

type Stream = *mut std::ffi::c_void;

extern "C" fn open_wide(name: *const u16, how: *const u16) -> Stream {
    // SAFETY: the game's text.
    of_c!("_wfopen": extern "C" fn(*const u16, *const u16) -> Stream)(there(&unsafe { wide(name) }).as_ptr(), how)
}

extern "C" fn open_stream(name: *const c_char, how: *const c_char) -> Stream {
    let how: Vec<u16> = super::text(how).unwrap_or_default().encode_utf16().chain([0]).collect();
    of_c!("_wfopen": extern "C" fn(*const u16, *const u16) -> Stream)(there(&super::text(name).unwrap_or_default()).as_ptr(), how.as_ptr())
}

/// Whether a file is there: what the engine's settings ask for one by its name in the engine's own way.
extern "system" fn attributes(path: *const c_char) -> u32 {
    // SAFETY: the engine's text.
    let Some(path) = (unsafe { path_of(path) }) else { return INVALID_FILE_ATTRIBUTES };
    let there: Vec<u16> = real(drives(), kept(), &path).into_iter().chain([0]).collect();
    // SAFETY: a path with its end.
    unsafe { GetFileAttributesW(there.as_ptr()) }
}

/// The engine begins to list a folder. It does so for the phone's camera with the one for its photos, and says that the game "hasn't saved properly" when
/// that cannot be listed: that folder is made if it went, and the log says why if it is of no use.
extern "system" fn first_in(name: *const u16, out: *mut WIN32_FIND_DATAW) -> HANDLE {
    // SAFETY: the engine's text and its room.
    let first = || unsafe { FindFirstFileW(name, out) };
    let found = first();
    if found != INVALID_HANDLE_VALUE {
        return found;
    }
    let why = io::Error::last_os_error();
    // SAFETY: the engine's text.
    let path = unsafe { wide(name) };
    if !is_kept(kept(), &path) {
        // (It says the same to the player when its saves or photos lie somewhere else than we think: the log names the place. No error of ours: every
        // game asks for a few folders that no installation has, and the launcher takes a log's last error for the reason why a game did not open.)
        static NAMED: AtomicU64 = AtomicU64::new(0);
        if NAMED.fetch_add(1, Relaxed) < 32 {
            tracing::info!("files: the folder {path} could not be listed: {why}");
        }
        // SAFETY: the engine may ask for it.
        unsafe { SetLastError(why.raw_os_error().unwrap_or_default() as u32) };
        return found;
    }
    let made = std::fs::create_dir_all(kept());
    let found = first();
    let now = if found == INVALID_HANDLE_VALUE { "still not" } else { "now it can be" };
    said(format_args!("the game's own folder {path} could not be listed: {why}; made anew ({made:?}), {now}"));
    found
}

/// Opens a file for good. Nothing: there is none.
fn opened(path: *const c_char) -> *const GameFile {
    // SAFETY: the engine's text.
    let Some(path) = (unsafe { path_of(path) }) else { return std::ptr::null() };
    let there: Vec<u16> = real(drives(), kept(), &path).into_iter().chain([0]).collect();
    let file = match File::open(&there, &path) {
        Ok(file) => file,
        // (It asks for many that are not there, by names a part of the game may have.)
        Err(why) => {
            listed(format_args!("{path} is not opened: {why}"));
            return std::ptr::null();
        }
    };
    listed(format_args!("{path} has {} bytes", file.bytes));
    match GameFile::new(file) {
        Ok(file) => Box::leak(Box::new(file)),
        Err(why) => {
            said(format_args!("{path} cannot be read: {why}"));
            std::ptr::null()
        }
    }
}

/// The engine has not opened a file before.
extern "system" fn open(_files: usize, path: *const c_char) -> *const GameFile {
    opened(path)
}

/// A part of many files the engine opens at once: the names, how many, the count of parts that are not done (negative: somebody waits), which of
/// all of them the first one is, and where the files go.
#[repr(C)]
struct Many {
    _0: [u64; 4],
    paths: *const *const c_char,
    count: usize,
    left: *const Left,
    first: usize,
    files: *mut *const GameFile,
}

#[repr(C)]
struct Left {
    parts: std::sync::atomic::AtomicU32,
    _0: u32,
    done: HANDLE,
}

extern "system" fn open_many(many: *const Many) -> u8 {
    // SAFETY: the engine's order to one of its threads, with room for as many files as there are names.
    unsafe {
        let many = &*many;
        for i in 0..many.count {
            many.files.add(many.first + i).write(opened(many.paths.add(i).read()));
        }
        // (Whoever waits goes on once the last part is done, and then this order is gone.)
        let done = (*many.left).done;
        if (*many.left).parts.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 0x8000_0001 {
            SetEvent(done);
        }
    }
    1
}

/// The engine reads a part of a file, and waits for it.
extern "system" fn read(file: *const GameFile, at: u64, out: *mut u8, bytes: u32) {
    // SAFETY: the engine's object, which is there for good.
    let Some(file) = (unsafe { file.as_ref() }) else { return };
    match file.reads(at, out as usize, u64::from(bytes)) {
        // (What did not work is said there, and noughts.)
        Some(reads) => _ = reads::now(reads),
        None => said(format_args!("{}: {bytes} bytes from {at:#x} on cannot be read", file.file.name)),
    }
}

/// The engine starts on the game's files. On the console it asked for the system's service for them here.
extern "system" fn begin() {
    let base = super::base();
    // SAFETY: the engine's object for them gets its functions, and its list of files is made ready by the engine's own function.
    unsafe {
        ((base + DEVICE) as *mut usize).write(base + DEVICE_FUNCTIONS);
        std::mem::transmute::<usize, extern "system" fn()>(base + 0x5A5_AE50)();
    }
}
const DEVICE: usize = 0x78F_5E80;
const DEVICE_FUNCTIONS: usize = 0x62F_C550;

/// (The files stay open until the program is gone.)
extern "system" fn end() {}

/// # Safety
/// `base` is where the game's program is mapped, of the build this is for, and nothing of it runs yet.
pub(super) unsafe fn install(base: usize, folder: &Path, temporary: &Path, storage: &Path) -> Result<(), String> {
    _ = KEPT.set(spelled(&storage.to_string_lossy()).trim_end_matches('\\').to_owned());
    if DRIVES.set([Drive::new(b'g', folder), Drive::new(b't', temporary)]).is_err() {
        return Err("the game's files are installed already".into());
    }
    let replace = |what: &str, rva: usize, entry: &[u8], ours: usize| {
        // SAFETY: a function of the build's, compared with how it begins, and ours takes what it takes.
        unsafe { super::take(&format!("the game's files, {what}"), base, rva, entry, ours) }
    };
    const MANY: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54];
    replace("paths", 0x113_48F0, &[0x56, 0x57, 0x48, 0x81, 0xEC, 0x38, 0x01, 0x00, 0x00], path as *const () as usize)?;
    replace("the beginning", 0x1D8_E4D0, &[0x48, 0x83, 0xEC, 0x28, 0x48, 0x8D, 0x05, 0x75, 0xE0, 0x56, 0x04], begin as *const () as usize)?;
    replace("the end", 0x28C_B1E0, &[0x48, 0x83, 0xEC, 0x28, 0x48, 0x8D, 0x0D, 0x35, 0xAC, 0x02, 0x05], end as *const () as usize)?;
    replace("a file", 0x28C_8BE0, &[0x56, 0x48, 0x81, 0xEC, 0x30, 0x02, 0x00, 0x00], open as *const () as usize)?;
    replace("many files", 0x28C_9CD0, &MANY, open_many as *const () as usize)?;
    replace("reading", 0x31_3FC0, &MANY, read as *const () as usize)
}

#[cfg(test)]
#[path = "files_tests.rs"]
pub(super) mod tests;
