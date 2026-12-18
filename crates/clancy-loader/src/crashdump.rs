//! A small crash dump (`crash.dmp`) beside the crash log, written when an
//! exception nobody handles ends the run.
//!
//! The dump holds the threads, their stacks and registers, the loaded and
//! unloaded modules and the exception, and none of the process's heap or
//! other memory: the title's data stays out of it. It is written by a
//! thread of its own, made when the crash log is set, so a fault on a
//! thread with no stack left, or one inside the loader, still gets one: a
//! thread made at the moment of the crash would need the loader's lock.
//! DbgHelp is loaded from the system folder then too, never at the crash.
//! Only the run's first unhandled exception is dumped, and only the newest
//! dump is kept: each one replaces the last. A dump larger than
//! [`MAX_BYTES`] is deleted. `CLANCY_CRASH_MINIDUMP=0` turns it off.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_ALWAYS, CreateFileW, DeleteFileW, FILE_ATTRIBUTE_NORMAL, GetFileSizeEx,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    EXCEPTION_POINTERS, MINIDUMP_EXCEPTION_INFORMATION, MINIDUMP_TYPE, MiniDumpNormal, MiniDumpWithThreadInfo,
    MiniDumpWithUnloadedModules,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, INFINITE, SetEvent,
    WaitForSingleObject,
};

/// What goes in the dump: the threads with their stacks, their times and
/// states, and the modules unloaded before the crash. No heap, no other
/// memory.
const KIND: MINIDUMP_TYPE = MiniDumpNormal | MiniDumpWithThreadInfo | MiniDumpWithUnloadedModules;

/// A dump larger than this is deleted (24 MiB): one that size has more in
/// it than a report needs, and players attach the zip of the logs.
pub(crate) const MAX_BYTES: u64 = 24 << 20;

/// How long the crashing thread waits for the dump.
const WAIT_MS: u32 = 30_000;

/// `MiniDumpWriteDump`, as DbgHelp exports it.
type WriteDump = unsafe extern "system" fn(
    HANDLE,
    u32,
    HANDLE,
    MINIDUMP_TYPE,
    *const MINIDUMP_EXCEPTION_INFORMATION,
    *const core::ffi::c_void,
    *const core::ffi::c_void,
) -> i32;

/// The events of the dump's thread (`HANDLE`s as numbers), 0 until it runs.
static ASK: AtomicUsize = AtomicUsize::new(0);
static DONE: AtomicUsize = AtomicUsize::new(0);
/// The crash to dump: its thread and exception pointers.
static THREAD: AtomicU32 = AtomicU32::new(0);
static POINTERS: AtomicUsize = AtomicUsize::new(0);
/// Set by the first crash: later ones are not dumped.
static ASKED: AtomicBool = AtomicBool::new(false);
/// What came of it: [`Outcome`] as a number, and the dump's size in bytes.
static OUTCOME: AtomicU32 = AtomicU32::new(0);
static SIZE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Written = 1,
    TooLarge = 2,
    NotOpened = 3,
    NotWritten = 4,
}

/// `CLANCY_CRASH_MINIDUMP` as read from `value`: on unless an off word.
pub(crate) fn wanted(value: Option<&OsStr>) -> bool {
    const WORDS: [&str; 8] = ["0", "off", "false", "no", "1", "on", "true", "yes"];
    !matches!(
        clancy_core::switch::word_in("CLANCY_CRASH_MINIDUMP", value, &WORDS),
        Some("0" | "off" | "false" | "no")
    )
}

/// Makes the dump's thread, for a dump at `path`, unless
/// `CLANCY_CRASH_MINIDUMP` turns it off. Call once, when the crash log is
/// set.
pub(crate) fn prepare(path: &Path) {
    if !wanted(std::env::var_os("CLANCY_CRASH_MINIDUMP").as_deref()) {
        return;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a system DLL by name, from the system folder only.
    let dbghelp = unsafe { LoadLibraryExW(windows_sys::w!("dbghelp.dll"), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if dbghelp.is_null() {
        tracing::warn!("crash dump: DbgHelp could not be loaded; a crash will have no crash.dmp");
        return;
    }
    // SAFETY: an export of the DLL just loaded, kept loaded for the run.
    let Some(found) = (unsafe { GetProcAddress(dbghelp, c"MiniDumpWriteDump".as_ptr().cast()) }) else {
        tracing::warn!("crash dump: DbgHelp has no MiniDumpWriteDump; a crash will have no crash.dmp");
        return;
    };
    // SAFETY: the export's documented signature.
    let write: WriteDump = unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, WriteDump>(found) };
    // SAFETY: two unnamed auto-reset events, not signalled.
    let (ask, done) = unsafe {
        (
            CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()),
            CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()),
        )
    };
    if ask.is_null() || done.is_null() {
        return;
    }
    let (ask, done) = (ask as usize, done as usize);
    let made = std::thread::Builder::new()
        .name("crash dump".into())
        .stack_size(256 << 10)
        .spawn(move || {
            // SAFETY: our event, waited on until a crash asks.
            if unsafe { WaitForSingleObject(ask as HANDLE, INFINITE) } != WAIT_OBJECT_0 {
                return;
            }
            let (outcome, size) = write_dump(write, &wide);
            SIZE.store(size, Ordering::Relaxed);
            OUTCOME.store(outcome as u32, Ordering::Release);
            // SAFETY: our event.
            unsafe { SetEvent(done as HANDLE) };
        });
    if made.is_ok() {
        DONE.store(done, Ordering::Relaxed);
        ASK.store(ask, Ordering::Release);
    }
}

/// Writes the dump of the crash [`THREAD`] and [`POINTERS`] name to
/// `path` (a wide, nul-ended path), deleting what it cannot keep. Allocates
/// nothing: the crashed thread may hold the heap's lock.
fn write_dump(write: WriteDump, path: &[u16]) -> (Outcome, u64) {
    // SAFETY: a nul-ended path; a new file replaces the last dump.
    let file = unsafe {
        CreateFileW(
            path.as_ptr(),
            GENERIC_WRITE,
            0,
            std::ptr::null(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    if file == INVALID_HANDLE_VALUE {
        return (Outcome::NotOpened, 0);
    }
    let exception = MINIDUMP_EXCEPTION_INFORMATION {
        ThreadId: THREAD.load(Ordering::Acquire),
        ExceptionPointers: POINTERS.load(Ordering::Acquire) as *mut EXCEPTION_POINTERS,
        ClientPointers: 0,
    };
    let mut size = 0i64;
    // SAFETY: our process and file; the exception pointers are the crashed
    // thread's, which waits for us while they are read.
    let (written, sized) = unsafe {
        let written = write(GetCurrentProcess(), GetCurrentProcessId(), file, KIND, &exception, std::ptr::null(), std::ptr::null()) != 0;
        let sized = GetFileSizeEx(file, &mut size) != 0;
        CloseHandle(file);
        (written, sized)
    };
    let size = size.max(0) as u64;
    let outcome = if !written || !sized {
        Outcome::NotWritten
    } else if size > MAX_BYTES {
        Outcome::TooLarge
    } else {
        return (Outcome::Written, size);
    };
    // SAFETY: as above.
    unsafe { DeleteFileW(path.as_ptr()) };
    (outcome, size)
}

/// Dumps the crash `info` describes, on the dump's thread, and waits for it
/// (at most [`WAIT_MS`]); says what came of it. Only the run's first call
/// dumps.
///
/// # Safety
/// `info` is the system's, for the exception being dispatched on this
/// thread.
pub(crate) unsafe fn dump(info: *const EXCEPTION_POINTERS, path: &Path) {
    let ask = ASK.load(Ordering::Acquire);
    if ask == 0 || ASKED.swap(true, Ordering::AcqRel) {
        return;
    }
    // SAFETY: plain queries and our events.
    let waited = unsafe {
        THREAD.store(GetCurrentThreadId(), Ordering::Release);
        POINTERS.store(info as usize, Ordering::Release);
        SetEvent(ask as HANDLE);
        WaitForSingleObject(DONE.load(Ordering::Relaxed) as HANDLE, WAIT_MS)
    };
    if waited != WAIT_OBJECT_0 {
        eprintln!("clancy: the crash dump was not written in {} s", WAIT_MS / 1000);
        return;
    }
    let size = SIZE.load(Ordering::Relaxed);
    match OUTCOME.load(Ordering::Acquire) {
        o if o == Outcome::Written as u32 => {
            eprintln!("clancy: crash dump written to {} ({} KB)", path.display(), size.div_ceil(1024));
        }
        o if o == Outcome::TooLarge as u32 => {
            eprintln!("clancy: the crash dump was {} MB, over {} MB, and was deleted", size >> 20, MAX_BYTES >> 20);
        }
        o if o == Outcome::NotOpened as u32 => eprintln!("clancy: the crash dump could not be made at {}", path.display()),
        _ => eprintln!("clancy: the crash dump could not be written"),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    #[test]
    fn the_crash_dump_is_on_unless_an_off_word() {
        assert!(super::wanted(None));
        assert!(super::wanted(Some(OsStr::new(""))));
        assert!(super::wanted(Some(OsStr::new("1"))));
        assert!(super::wanted(Some(OsStr::new(" on "))));
        assert!(super::wanted(Some(OsStr::new("maybe"))));
        assert!(!super::wanted(Some(OsStr::new("0"))));
        assert!(!super::wanted(Some(OsStr::new("OFF"))));
        assert!(!super::wanted(Some(OsStr::new("false "))));
        assert!(!super::wanted(Some(OsStr::new("no"))));
    }

    /// The whole path, as a crash takes it: the thread made, an exception
    /// of this thread dumped, a small file kept.
    #[test]
    fn a_dump_is_written_by_its_own_thread() {
        use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_POINTERS, EXCEPTION_RECORD, RtlCaptureContext};
        let dir = std::env::temp_dir().join(format!("clancy-crashdump-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("crash.dmp");
        super::prepare(&path);
        let mut context: CONTEXT = unsafe { std::mem::zeroed() };
        // SAFETY: fills a context of this thread.
        unsafe { RtlCaptureContext(&mut context) };
        let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
        record.ExceptionCode = 0xe000_0001_u32 as i32;
        let pointers = EXCEPTION_POINTERS { ExceptionRecord: &mut record, ContextRecord: &mut context };
        // SAFETY: an exception record and context of this thread, live for the call.
        unsafe { super::dump(&pointers, &path) };
        let size = std::fs::metadata(&path).map(|m| m.len());
        let _ = std::fs::remove_dir_all(&dir);
        let size = size.expect("crash.dmp was written");
        assert!(size > 0 && size <= super::MAX_BYTES, "{size} bytes");
    }

    #[test]
    fn the_dump_holds_no_memory_of_the_process() {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            MiniDumpWithFullMemory, MiniDumpWithIndirectlyReferencedMemory, MiniDumpWithPrivateReadWriteMemory,
        };
        for memory in [MiniDumpWithFullMemory, MiniDumpWithPrivateReadWriteMemory, MiniDumpWithIndirectlyReferencedMemory] {
            assert_eq!(super::KIND & memory, 0);
        }
        assert_eq!(super::MAX_BYTES, 24 * 1024 * 1024);
    }
}
