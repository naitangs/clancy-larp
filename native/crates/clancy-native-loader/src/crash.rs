//! Names the faulting code when title code crashes.
//!
//! A vectored handler sees every exception first, so it only prints the
//! kinds that end a process (access violations and the like, and
//! breakpoints: titles assert with `int3`, fatal without a debugger) as
//! first-chance, since a handler may still take them (ntdll's loader does
//! with its own probes). What nobody handles, of any kind (an uncaught C++
//! exception too), is reported from the unhandled-exception filter
//! (`report_unhandled`, which the runtime calls ahead of the title's own)
//! and appended to the crash log, with the title's last debug output, which
//! often states the reason. Panics of ours go to the crash log too.

use std::ffi::c_void;
use std::io::Write;
use std::ptr::null_mut;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{
    EXCEPTION_ACCESS_VIOLATION, EXCEPTION_BREAKPOINT, EXCEPTION_ILLEGAL_INSTRUCTION,
    EXCEPTION_INT_DIVIDE_BY_ZERO, EXCEPTION_PRIV_INSTRUCTION, EXCEPTION_STACK_OVERFLOW, HMODULE,
};

use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, CONTEXT, EXCEPTION_POINTERS, IMAGE_RUNTIME_FUNCTION_ENTRY, M128A,
    RtlLookupFunctionEntry, RtlVirtualUnwind, SetUnhandledExceptionFilter, UNW_FLAG_NHANDLER,
};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW, GetProcAddress,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadStackLimits;

const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
/// Frames listed per report.
pub(crate) const MAX_FRAMES: usize = 40;

/// The file crash reports are appended to, besides being printed.
static LOG: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Also appends every unhandled-exception report and panic to `file`, so a
/// crash can be read after the console is gone.
pub fn log_crashes_to(file: std::path::PathBuf) {
    if LOG.set(file).is_ok() {
        let print = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            clancy_native_core::logging::written();
            print(info);
            append_to_log(&format!(
                "clancy: panic on thread {:?}: {info}\n{}",
                std::thread::current().name().unwrap_or("?"),
                title_output()
            ));
        }));
    }
}

/// Prints a trapped import or other non-exception failure and appends it to
/// the crash log even if the launcher closed its stderr pipe.
pub fn log_crash(text: &str) {
    clancy_native_core::logging::written();
    let text = format!("{text}\n{}", title_output());
    let _ = std::io::stderr().write_all(text.as_bytes());
    append_to_log(&text);
}

fn append_to_log(text: &str) {
    let Some(file) = LOG.get() else { return };
    begin_entry(file, text);
    add_to_file(file, "\n");
}

/// An entry's time, process and version of ours (the launcher's report names it), and `text`. Whoever began it ends it with an
/// empty line.
fn begin_entry(file: &std::path::Path, text: &str) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    add_to_file(file, &format!("unix time {now}, process {}, build v{}\n{text}", std::process::id(), env!("CARGO_PKG_VERSION")));
}

fn add_to_file(file: &std::path::Path, text: &str) {
    let opened = std::fs::OpenOptions::new().create(true).append(true).open(file);
    if let Ok(mut f) = opened {
        let _ = f.write_all(text.as_bytes());
    }
}

/// The title's last debug messages, kept for crash reports.
static SAID: std::sync::Mutex<std::collections::VecDeque<String>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());
const SAID_MESSAGES: usize = 8;

/// Keeps a debug message (possibly multiline) for the next crash report.
pub fn note_title_output(message: &str) {
    if message.is_empty() {
        return;
    }
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.len() == SAID_MESSAGES {
        said.pop_front();
    }
    said.push_back(message.to_owned());
}

/// The kept lines, one per report line; nothing if another thread holds
/// them (it may be the one that faulted).
fn title_output() -> String {
    let Ok(said) = SAID.try_lock() else {
        return String::new();
    };
    format_title_output(said.iter().map(String::as_str))
}

// The launcher reads stderr and the crash log one line at a time. A continuation
// of an OutputDebugString message must never look like a new fault header.
fn format_title_output<'a>(messages: impl Iterator<Item = &'a str>) -> String {
    let mut output = String::new();
    for line in messages.flat_map(str::lines).flat_map(|line| line.split('\r')) {
        output.push_str("  title said: ");
        output.push_str(line);
        output.push('\n');
    }
    output
}

/// What is still to be done when the process ends in a crash, once that is
/// written down. Whoever crashed may hold any lock.
static LAST: std::sync::OnceLock<fn(usize)> = std::sync::OnceLock::new();

/// `last` runs when the process ends in a crash, with the address of the code
/// that crashed. The first one counts.
pub fn before_a_crash_ends_it(last: fn(usize)) {
    let _ = LAST.set(last);
}

/// The registers and the calls of the crash that ends the process: numbers and places in code, nothing of what is in memory.
static CALLS: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
/// So many calls are kept there.
const CALLS_KEPT: usize = 14;

/// What was in the registers and who called whom, when the process ends in a crash. (The whole report is in the file, which a player need not send.)
pub fn calls_of_the_crash() -> Option<String> {
    CALLS.try_lock().ok().filter(|calls| !calls.is_empty()).map(|calls| calls.clone())
}

/// What runs before a crash that ends the process is written down.
static FIRST: std::sync::OnceLock<fn(usize)> = std::sync::OnceLock::new();

/// `first` runs before the crash that ends the process is written down, with
/// the address of the code that crashed: it may know better what it is, write
/// that down and end the process itself. The first one counts.
pub fn before_a_crash_is_written(first: fn(usize)) {
    let _ = FIRST.set(first);
}

/// Install only the final crash reporter for tools that run the GPU driver
/// without loading the title. Do not intercept handled exceptions or emulate
/// any title instructions during offline shader compilation.
pub fn report_unhandled_crashes() {
    // SAFETY: the callback is valid until process exit and continues the
    // system's normal exception handling after reporting.
    unsafe { SetUnhandledExceptionFilter(Some(filter)) };
}

unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
    if let Some(first) = FIRST.get() {
        // SAFETY: the system passes the exception being dispatched.
        first(unsafe { (*(*info).ContextRecord).Rip } as usize);
    }
    // SAFETY: as above.
    unsafe { report_unhandled(info) };
    if let Some(last) = LAST.get() {
        // SAFETY: as above.
        last(unsafe { (*(*info).ContextRecord).Rip } as usize);
    }
    EXCEPTION_CONTINUE_SEARCH
}

/// A process has one such filter, and whoever sets one takes the place of the
/// one before: a library that catches crashes for itself leaves nothing of
/// them in our log. Takes the place back, and says whose filter was there.
pub fn take_back_the_reports() -> Option<String> {
    // SAFETY: as in `report_unhandled_crashes`.
    let there = unsafe { SetUnhandledExceptionFilter(Some(filter)) }.map_or(0, |f| f as usize);
    (there != filter as *const () as usize).then(|| if there == 0 { "nobody".to_owned() } else { locate(there) })
}

/// Installs the handlers; call once before running title code.
pub fn report_crashes() {
    // SAFETY: the handler stays valid for the process lifetime.
    unsafe { AddVectoredExceptionHandler(0, Some(handler)) };
    // The title later installs its own filter and calls report_unhandled first.
    report_unhandled_crashes();
    #[cfg(feature = "diagnostics")]
    crate::tls_watch::install();
}

/// The title's code (first address, bytes), whose own checks are stepped over, and where that was done.
static CHECKS: std::sync::Mutex<(usize, usize, Vec<usize>)> = std::sync::Mutex::new((0, 0, Vec::new()));
static STEP_OVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the title goes on where a check of its own failed: it stops there with `int3`, and most have code behind that for a debugger to go on
/// with. `base`, `bytes`: its program. What failed may still end the run later. Counts at once.
pub fn step_over_checks(base: usize, bytes: usize, on: bool) {
    let mut checks = CHECKS.lock().unwrap_or_else(|e| e.into_inner());
    (checks.0, checks.1) = (base, bytes);
    STEP_OVER.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The stop of the title's check for frames that take long (`int3`, and a short jump to where its function ends): some slow frames in a row that no job
/// explains, as where the card's memory is short. Nothing is wrong with the title then, and nobody listens; the game ended there with 0x80000003.
const SLOW_FRAMES: usize = 0x227_9daa;

/// Whether the breakpoint at `at` of the program at `base` is that one, `bytes` being what stands there.
fn is_of_slow_frames(at: usize, base: usize, bytes: Option<[u8; 2]>) -> bool {
    base != 0 && at.checked_sub(base) == Some(SLOW_FRAMES) && bytes == Some([0xcc, 0xeb])
}

fn steps_over(at: usize, context: &mut CONTEXT) -> bool {
    // (That one always, any other where the player asked for it.)
    let slow = at & 0xfff == SLOW_FRAMES & 0xfff && {
        let base = CHECKS.lock().unwrap_or_else(|e| e.into_inner()).0;
        is_of_slow_frames(at, base, diagnostic_bytes::<2>(at))
    };
    if !slow && !STEP_OVER.load(std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    let mut checks = CHECKS.lock().unwrap_or_else(|e| e.into_inner());
    // (Behind the last instruction of a function there are more of them, and nothing to go on with.)
    if !(checks.0..checks.0 + checks.1).contains(&at) || !matches!(diagnostic_bytes::<2>(at), Some([0xcc, next]) if next != 0xcc) {
        return false;
    }
    if !checks.2.contains(&at) {
        checks.2.push(at);
        tracing::warn!("a check of the title's own failed at +{:#x} and was stepped over", at - checks.0);
    }
    context.Rip = at as u64 + 1;
    true
}

/// What the vectored handler reports as it happens.
const FATAL: [i32; 6] = [
    EXCEPTION_ACCESS_VIOLATION,
    EXCEPTION_ILLEGAL_INSTRUCTION,
    EXCEPTION_PRIV_INSTRUCTION,
    EXCEPTION_INT_DIVIDE_BY_ZERO,
    EXCEPTION_STACK_OVERFLOW,
    EXCEPTION_BREAKPOINT,
];

/// Fallback for instructions left by `console_insn::emulate`. Leave `clzero`
/// to that handler alone: it may have refused an unwritable cache line.
/// `monitorx`/`mwaitx` are wait hints, so a spin loop works with mwaitx as a yield.
unsafe fn emulate_amd_only(info: *mut EXCEPTION_POINTERS) -> bool {
    // SAFETY: the system passes valid exception pointers. The faulting
    // instruction's first byte was readable when the CPU fetched it, and
    // with it the rest of its page; that it still is rests on the title
    // not unmapping or protecting code another of its threads is running
    // (as `console_insn::emulate`, which reads it first, rests on it).
    unsafe {
        let record = &*(*info).ExceptionRecord;
        let context = &mut *(*info).ContextRecord;
        if record.ExceptionCode != EXCEPTION_ILLEGAL_INSTRUCTION {
            return false;
        }
        let code = context.Rip as *const u8;
        // Only bytes inside the faulting instruction's page are read, by
        // every form below: the next page may not be mapped, and an
        // instruction the CPU refused may be one byte long.
        let room = 0x1000 - (context.Rip as usize & 0xfff);
        let mut bytes = [0u8; 32];
        let n = room.min(bytes.len());
        std::ptr::copy_nonoverlapping(code, bytes.as_mut_ptr(), n);
        match bytes[..n] {
            [0x0f, 0x01, 0xfa, ..] => {}
            [0x0f, 0x01, 0xfb, ..] => std::thread::yield_now(),
            _ => {
                if let Some(pass) = clwb_loop(&bytes[..n])
                    && let Some(end) =
                        clwb_loop_end(*gpr(context, pass.base), *gpr(context, pass.limit))
                {
                    // A whole write-back loop in one exception (see `clwb_loop`).
                    let limit = *gpr(context, pass.limit);
                    *gpr(context, pass.base) = end;
                    let flags = cmp_flags(end, limit);
                    context.EFlags = context.EFlags & !CMP_FLAGS | flags;
                    context.Rip += pass.len as u64;
                    return true;
                }
                if let Some(len) = clwb_len(&bytes[..n]) {
                    // A write-back hint: the PC's memory is coherent, so it has nothing to do.
                    context.Rip += len as u64;
                    return true;
                }
                let Some(len) = sse4a(&bytes[..n], &mut context.Anonymous.FltSave.XmmRegisters) else {
                    return false;
                };
                context.Rip += len as u64;
                return true;
            }
        }
        context.Rip += 3;
    }
    true
}

/// `clwb m8` (`66 [rex] 0f ae /6`, a memory operand), which Intel CPUs before
/// Ice Lake lack: its length, or `None` for any other instruction or one
/// that does not end inside `code` (the bytes read of the faulting page).
fn clwb_len(code: &[u8]) -> Option<usize> {
    let at = if *code.get(1)? & 0xf0 == 0x40 { 2 } else { 1 };
    if *code.first()? != 0x66 || code.get(at..at + 2)? != [0x0f, 0xae] {
        return None;
    }
    let modrm = *code.get(at + 2)?;
    let (mode, rm) = (modrm >> 6, modrm & 7);
    if mode == 3 || (modrm >> 3) & 7 != 6 {
        return None;
    }
    let mut len = at + 3;
    let mut base = rm;
    if rm == 4 {
        base = *code.get(len)? & 7;
        len += 1;
    }
    len += match mode {
        0 if rm == 5 || (rm == 4 && base == 5) => 4,
        1 => 1,
        2 => 4,
        _ => 0,
    };
    (len <= code.len()).then_some(len)
}

/// A `clwb` write-back loop as the title's compilers build it, one cache line a
/// pass (`base` and `limit` any registers):
///
/// ```text
/// top: clwb [base]
///      add  base, 0x40
///      cmp  base, limit
///      jbe  top
/// ```
///
/// An exception costs about a microsecond and the title writes back whole
/// buffers this way while it loads, so the loop is done in one: `clwb` has
/// nothing to do on the PC, `base` ends past `limit` as the last pass leaves it.
struct ClwbLoop {
    base: u8,
    limit: u8,
    /// Bytes from `clwb` to the instruction after `jbe`.
    len: usize,
}

/// The `base` a [`clwb_loop`] leaves when it ends without `add base, 0x40`
/// carrying past `u64::MAX`, or `None` if it would (the loop is then left to
/// the processor, its `clwb` done alone).
fn clwb_loop_end(base: u64, limit: u64) -> Option<u64> {
    let step = if base <= limit {
        ((limit - base) / 64 + 1).checked_mul(64)?
    } else {
        64
    };
    let end = base.checked_add(step)?;
    (end > limit).then_some(end)
}

fn clwb_loop(code: &[u8]) -> Option<ClwbLoop> {
    // clwb [base]: 66 [40|41] 0f ae, ModRM mod 00, reg 6, no SIB or displacement.
    let (rex, at) = match code.get(1)? {
        0x40 | 0x41 => (code[1], 2),
        _ => (0, 1),
    };
    if *code.first()? != 0x66 || code.get(at..at + 2)? != [0x0f, 0xae] {
        return None;
    }
    let modrm = *code.get(at + 2)?;
    let rm = modrm & 7;
    if modrm >> 6 != 0 || (modrm >> 3) & 7 != 6 || rm == 4 || rm == 5 {
        return None;
    }
    let base = rm | (rex & 1) << 3;
    // add base, 0x40: REX.W(+B) 83 /0 ib.
    let add = at + 3;
    if *code.get(add..add + 4)? != [0x48 | base >> 3, 0x83, 0xc0 | (base & 7), 0x40] {
        return None;
    }
    // cmp base, limit: REX.W 39 /r with base in r/m.
    let cmp = add + 4;
    let &[cmp_rex @ 0x48..=0x4f, 0x39, cmp_modrm] = code.get(cmp..cmp + 3)? else {
        return None;
    };
    if cmp_modrm >> 6 != 3 || (cmp_modrm & 7 | (cmp_rex & 1) << 3) != base {
        return None;
    }
    let limit = (cmp_modrm >> 3) & 7 | (cmp_rex & 4) << 1;
    // jbe top.
    let jump = cmp + 3;
    let len = jump + 2;
    if *code.get(jump)? != 0x76 || i64::from(*code.get(jump + 1)? as i8) != -(len as i64) {
        return None;
    }
    (limit != base).then_some(ClwbLoop { base, limit, len })
}

/// The general register numbered `n` as instructions encode it.
fn gpr(context: &mut CONTEXT, n: u8) -> &mut u64 {
    match n & 15 {
        0 => &mut context.Rax,
        1 => &mut context.Rcx,
        2 => &mut context.Rdx,
        3 => &mut context.Rbx,
        4 => &mut context.Rsp,
        5 => &mut context.Rbp,
        6 => &mut context.Rsi,
        7 => &mut context.Rdi,
        8 => &mut context.R8,
        9 => &mut context.R9,
        10 => &mut context.R10,
        11 => &mut context.R11,
        12 => &mut context.R12,
        13 => &mut context.R13,
        14 => &mut context.R14,
        _ => &mut context.R15,
    }
}

/// The status flags `cmp a, b` leaves (CF, PF, AF, ZF, SF, OF) as `EFLAGS` bits.
fn cmp_flags(a: u64, b: u64) -> u32 {
    let r = a.wrapping_sub(b);
    u32::from(a < b)
        | u32::from((r as u8).count_ones().is_multiple_of(2)) << 2
        | (((a ^ b ^ r) >> 4) as u32 & 1) << 4
        | u32::from(r == 0) << 6
        | ((r >> 63) as u32) << 7
        | ((((a ^ b) & (a ^ r)) >> 63) as u32) << 11
}
const CMP_FLAGS: u32 = 0x8d5;

/// SSE4a's `extrq`/`insertq` (register forms, the only ones there are) on
/// the saved XMM registers; returns the instruction's length, or `None`
/// for any other instruction or one that does not end inside `code` (the
/// bytes read of the faulting page).
fn sse4a(code: &[u8], xmm: &mut [M128A; 16]) -> Option<usize> {
    let b = |i: usize| code.get(i).copied();
    let prefix = b(0)?;
    if !matches!(prefix, 0x66 | 0xf2) {
        return None;
    }
    let (rex, at) = if b(1)? & 0xf0 == 0x40 {
        (b(1)?, 2)
    } else {
        (0, 1)
    };
    if b(at)? != 0x0f || !matches!(b(at + 1)?, 0x78 | 0x79) {
        return None;
    }
    let modrm = b(at + 2)?;
    if modrm >> 6 != 3 {
        return None;
    }
    let dst = usize::from((modrm >> 3) & 7 | (rex & 4) << 1);
    let src = usize::from(modrm & 7 | (rex & 1) << 3);
    let immediate = b(at + 1)? == 0x78;
    let (fields, len) = if immediate {
        ((b(at + 3)?, b(at + 4)?), at + 5)
    } else {
        // extrq reads its fields from src's low half, insertq from its high.
        let f = if prefix == 0x66 { xmm[src].Low } else { xmm[src].High as u64 };
        ((f as u8, (f >> 8) as u8), at + 3)
    };
    let (n, at_bit) = (u32::from(fields.0 & 63), u32::from(fields.1 & 63));
    let bits = if n == 0 { 64 } else { n };
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    if prefix == 0x66 {
        // extrq: register form takes its fields from src, works on dst.
        if immediate && (modrm >> 3) & 7 != 0 {
            return None;
        }
        let target = if immediate { src } else { dst };
        xmm[target].Low = (xmm[target].Low >> at_bit) & mask;
    } else {
        let value = (xmm[src].Low & mask) << at_bit;
        xmm[dst].Low = xmm[dst].Low & !(mask << at_bit) | value;
    }
    Some(len)
}

pub(crate) unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system passes valid exception pointers.
    let fault = unsafe { &*(*info).ExceptionRecord };
    if fault.ExceptionCode == EXCEPTION_ACCESS_VIOLATION
        // SAFETY: the faulting thread's context for this exception.
        && unsafe { crate::parachute_guard::recover(fault, &mut *(*info).ContextRecord) || crate::script_null::recover(fault, &mut *(*info).ContextRecord) || crate::script_guard::recover(fault, &mut *(*info).ContextRecord) || crate::empty_draws::recover(fault, &mut *(*info).ContextRecord) }
    {
        return -1; // EXCEPTION_CONTINUE_EXECUTION
    }
    // an instruction of the console's CPU this one lacks: emulated, the title goes on
    if fault.ExceptionCode == EXCEPTION_ILLEGAL_INSTRUCTION {
        // SAFETY: the faulting thread's context, for the exception being dispatched.
        let r = unsafe { crate::console_insn::emulate(&mut *(*info).ContextRecord) };
        if r != 0 {
            return r;
        }
    }
    if fault.ExceptionCode == EXCEPTION_BREAKPOINT
        // SAFETY: as above.
        && unsafe { crate::frame_contexts::recover(fault, &mut *(*info).ContextRecord) || crate::frame_pools::recover(fault, &mut *(*info).ContextRecord) }
    {
        return -1; // EXCEPTION_CONTINUE_EXECUTION
    }
    if fault.ExceptionCode == EXCEPTION_BREAKPOINT
        // SAFETY: as above.
        && steps_over(fault.ExceptionAddress as usize, unsafe { &mut *(*info).ContextRecord })
    {
        return -1; // EXCEPTION_CONTINUE_EXECUTION
    }
    // (After the guards that know more of their place.)
    // SAFETY: as above.
    if crate::title_faults::recover(fault, unsafe { &mut *(*info).ContextRecord }) {
        return -1; // EXCEPTION_CONTINUE_EXECUTION
    }
    // SAFETY: the system passes valid exception pointers.
    if unsafe { emulate_amd_only(info) } {
        return -1; // EXCEPTION_CONTINUE_EXECUTION
    }
    // (The thread that reports one: a fault in the middle of that is the
    // report's own, which would begin another, and that the next, until the
    // stack is used up.)
    static REPORTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    // SAFETY: a plain question.
    let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    if FATAL.contains(&fault.ExceptionCode) && REPORTS.swap(thread, std::sync::atomic::Ordering::Relaxed) != thread {
        // SAFETY: as above.
        unsafe { report("first-chance exception", info, false) };
        REPORTS.store(0, std::sync::atomic::Ordering::Relaxed);
    }
    EXCEPTION_CONTINUE_SEARCH
}

/// For an unhandled-exception filter: reports the exception that is about
/// to end the process, and appends it to the crash log.
///
/// # Safety
/// `info` comes from the system, for an exception being dispatched.
pub unsafe fn report_unhandled(info: *const EXCEPTION_POINTERS) {
    // SAFETY: forwarded from the caller.
    unsafe { report("unhandled exception", info, true) };
}

/// Diagnostic pointers may be stale. Let Windows check the source range and
/// discard partial reads instead of faulting again inside the crash reporter.
pub(crate) fn diagnostic_read(address: usize, bytes: &mut [u8]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    if address == 0 || address.checked_add(bytes.len()).is_none() {
        return false;
    }
    let mut copied = 0;
    // SAFETY: the destination is a writable slice. Windows checks the source.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address as *const _,
            bytes.as_mut_ptr().cast(),
            bytes.len(),
            &mut copied,
        )
    };
    ok != 0 && copied == bytes.len()
}

fn diagnostic_bytes<const N: usize>(address: usize) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    diagnostic_read(address, &mut bytes).then_some(bytes)
}

/// Up to one x86 instruction, without probing beyond the faulting page.
fn instruction_bytes(at: usize) -> String {
    let mut buffer = [0; 15];
    let n = (0x1000 - (at & 0xfff)).min(buffer.len());
    let bytes = &mut buffer[..n];
    if !diagnostic_read(at, bytes) {
        return "unreadable".into();
    }
    let hex: Vec<_> = bytes.iter().map(|b| format!("{b:02x}")).collect();
    hex.join(" ")
}

/// Look for the NUL terminator in bounded chunks, never probing the next
/// page until we know we need it.
fn diagnostic_string(mut at: usize) -> Option<String> {
    const LIMIT: usize = 1024;
    let mut text = Vec::new();
    let mut chunk = [0; 64];
    while text.len() < LIMIT {
        let n = chunk.len().min(LIMIT - text.len()).min(0x1000 - (at & 0xfff));
        if !diagnostic_read(at, &mut chunk[..n]) {
            return None;
        }
        if let Some(end) = chunk[..n].iter().position(|&b| b == 0) {
            text.extend_from_slice(&chunk[..end]);
            return Some(String::from_utf8_lossy(&text).into_owned());
        }
        text.extend_from_slice(&chunk[..n]);
        at = at.checked_add(n)?;
    }
    None
}

/// MSVC's code for a C++ throw, and its magic first parameter.
const CPP_EXCEPTION: i32 = 0xE06D_7363_u32 as i32;
const CPP_MAGIC: usize = 0x1993_0520;

/// MSVC rethrows have no ThrowInfo. Otherwise use the first catchable
/// type for the name, even when the object or an optional base is unreadable.
fn thrown(p: &[usize]) -> String {
    let [CPP_MAGIC, object, info, image, ..] = *p else {
        return "unknown type".into();
    };
    if info == 0 {
        return "rethrow".into();
    }
    if image == 0 {
        return "unknown type".into();
    }
    throw_detail(object, info, image).unwrap_or_else(|| "unknown type".into())
}

fn throw_detail(object: usize, info: usize, image: usize) -> Option<String> {
    let word = |at| diagnostic_bytes(at).map(u32::from_le_bytes);
    let rva = |at| {
        let offset = word(at)?;
        if offset == 0 {
            return None;
        }
        image.checked_add(offset as usize)
    };
    // ThrowInfo +12 names the catchable type array (count, then RVAs).
    let types = rva(info.checked_add(12)?)?;
    let count = word(types)? as usize;
    if count == 0 {
        return None;
    }
    let catchable = |i: usize| {
        let kind = rva(types.checked_add(4 + 4 * i)?)?;
        let descriptor = rva(kind.checked_add(4)?)?;
        let name = diagnostic_string(descriptor.checked_add(16)?)?;
        Some((kind, name))
    };
    let (kind, mut first) = catchable(0)?;
    if object == 0 {
        return Some(first);
    }
    if matches!(first.as_str(), ".H" | ".I" | ".J" | ".K") {
        if let Some(value) = word(object) {
            first.push_str(&format!(" = {value:#010x}"));
        }
        return Some(first);
    }

    // Bound the search even if the array count was damaged. A derived type
    // may have another base before std::exception. Its PMD gives the byte
    // displacement (+8). Skip virtual bases (+12 != -1) and their tables.
    const STD_EXCEPTION: &str = ".?AVexception@std@@";
    let message = || {
        let base = if first == STD_EXCEPTION {
            kind
        } else {
            (1..count.min(64)).find_map(|i| {
                let (base, name) = catchable(i)?;
                (name == STD_EXCEPTION).then_some(base)
            })?
        };
        if word(base.checked_add(12)?)? != u32::MAX {
            return None;
        }
        let displacement = word(base.checked_add(8)?)? as i32;
        let message_ptr = object
            .checked_add_signed(displacement as isize)?
            .checked_add(size_of::<usize>())?;
        diagnostic_string(usize::from_le_bytes(diagnostic_bytes(message_ptr)?))
    };
    if let Some(text) = message() {
        first.push_str(": ");
        first.push_str(&text);
    }
    Some(first)
}

// A closed stderr pipe must not panic in an exception callback or lose the file report.
fn report_line(stderr: &mut impl Write, text: &mut String, line: &str) {
    text.push_str(line);
    text.push('\n');
    let _ = writeln!(stderr, "{line}");
}

/// At a title assertion the texture-request lists can show how wide a
/// corrupting write was. Both the slot and the block may already be stale.
fn report_tls(array: usize, index: u32, mut line: impl FnMut(String)) {
    use std::fmt::Write as _;

    if array == 0 {
        return;
    }
    let Some(block) = array
        .checked_add(index as usize * size_of::<usize>())
        .and_then(diagnostic_bytes)
        .map(usize::from_le_bytes)
        .filter(|&block| block != 0)
    else {
        return;
    };
    // Derive the watch evidence from these same checked reads. An
    // unreadable word neither triggers the watch nor requires a retry.
    #[cfg(feature = "diagnostics")]
    let mut small_watched_word = false;
    let mut words = String::new();
    for at in (0x180..0x1d0).step_by(8) {
        let Some(word) = block.checked_add(at).and_then(diagnostic_bytes).map(u64::from_le_bytes) else {
            words.push_str(" unreadable");
            continue;
        };
        #[cfg(feature = "diagnostics")]
        {
            small_watched_word |= crate::tls_watch::watched_small_value(at, word);
        }
        let _ = write!(words, " {word:#x}");
    }
    line(format!("  the title's thread-local block at {block:#x}, +0x180 to +0x1c8:{words}"));
    #[cfg(feature = "diagnostics")]
    line(crate::tls_watch::at_assertion(small_watched_word));
}

/// # Safety
/// See [`report_unhandled`].
unsafe fn report(what: &str, info: *const EXCEPTION_POINTERS, to_file: bool) {
    // SAFETY: forwarded from the caller.
    unsafe { report_in(what, info, LOG.get().filter(|_| to_file).map(|file| file.as_path()), to_file, unwind) };
}

/// [`report`], appended to `file`, with the frames `unwind` finds.
///
/// # Safety
/// `info` comes from the system, for an exception being dispatched.
unsafe fn report_in(what: &str, info: *const EXCEPTION_POINTERS, file: Option<&std::path::Path>, all: bool, unwind: impl Fn(CONTEXT) -> Vec<u64>) {
    // SAFETY: the system passes valid exception pointers.
    let (record, context) = unsafe { (&*(*info).ExceptionRecord, &*(*info).ContextRecord) };
    let code = record.ExceptionCode;
    let at = record.ExceptionAddress as usize;
    let p = record.ExceptionInformation;
    let detail = if code == EXCEPTION_ACCESS_VIOLATION {
        let kind = match p[0] {
            0 => "read",
            1 => "write",
            _ => "execute",
        };
        format!(" ({kind} {:#x}: {})", p[1], memory_at(p[1]))
    } else if code == CPP_EXCEPTION && record.NumberParameters >= 4 && p[0] == CPP_MAGIC {
        format!(" (C++ {} thrown)", thrown(&p))
    } else if code == EXCEPTION_ILLEGAL_INSTRUCTION || code == EXCEPTION_PRIV_INSTRUCTION {
        format!(" (code {})", instruction_bytes(at))
    } else {
        String::new()
    };
    // Printed line by line (a fault while unwinding must not lose the
    // lines before it), and kept for the file.
    clancy_native_core::logging::written();
    let mut text = String::new();
    let mut stderr = std::io::stderr();
    let mut line = |l: String| report_line(&mut stderr, &mut text, &l);
    line(format!(
        "clancy: {what} {:#010x} at {}{detail}",
        code as u32,
        locate(at)
    ));
    line(format!(
        "  rax {:#x} rbx {:#x} rcx {:#x} rdx {:#x} rsi {:#x} rdi {:#x} rsp {:#x} rbp {:#x}",
        context.Rax,
        context.Rbx,
        context.Rcx,
        context.Rdx,
        context.Rsi,
        context.Rdi,
        context.Rsp,
        context.Rbp
    ));
    line(format!(
        "  r8 {:#x} r9 {:#x} r10 {:#x} r11 {:#x} r12 {:#x} r13 {:#x} r14 {:#x} r15 {:#x}",
        context.R8,
        context.R9,
        context.R10,
        context.R11,
        context.R12,
        context.R13,
        context.R14,
        context.R15
    ));
    let mut calls = text.lines().skip(1).map(str::trim).collect::<Vec<_>>().join(" ");
    // On disk before the stack of a crashed thread is walked and what it
    // worked on is read: a fault of our own while that is done ends the
    // process, and this much is known by then.
    if let Some(file) = file {
        begin_entry(file, &text);
        text.clear();
    }
    let mut line = |l: String| report_line(&mut stderr, &mut text, &l);
    for (i, pc) in unwind(*context).into_iter().enumerate() {
        let place = locate(pc as usize);
        if i < CALLS_KEPT {
            calls.push_str(if i == 0 { "; the calls, the last first: " } else { " < " });
            calls.push_str(&place);
        }
        line(format!("  #{i:<2} {place}"));
    }
    if all && let Ok(mut kept) = CALLS.try_lock() {
        *kept = calls;
    }
    if code == EXCEPTION_BREAKPOINT && let Some(index) = crate::tls::title_tls_index() {
        let array: usize;
        // SAFETY: the thread's TLS array pointer, a plain load.
        unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly, preserves_flags)) };
        report_tls(array, index, &mut line);
    }
    if all {
        for l in memory_around(context) {
            line(l);
        }
        if let Some(text) = crate::title_faults::for_the_report() {
            line(text);
        }
        let said = title_output();
        text.push_str(&said);
        let _ = stderr.write_all(said.as_bytes());
    }
    if let Some(file) = file {
        add_to_file(file, &format!("{text}\n"));
    }
}

/// Somebody who can say more about an address: whose memory it is.
static ABOUT: std::sync::OnceLock<fn(usize) -> Option<String>> = std::sync::OnceLock::new();

/// `about` is asked about the addresses in the registers when the program crashes.
pub fn tell_about_memory(about: fn(usize) -> Option<String>) {
    let _ = ABOUT.set(about);
}

/// The words the registers point at, those that are addresses of a module by its name: what was being worked on says more than its address.
fn memory_around(context: &CONTEXT) -> Vec<String> {
    const BEFORE: usize = 2;
    const WORDS: usize = 10;
    let registers = [
        ("rax", context.Rax),
        ("rbx", context.Rbx),
        ("rcx", context.Rcx),
        ("rdx", context.Rdx),
        ("rsi", context.Rsi),
        ("rdi", context.Rdi),
        ("rbp", context.Rbp),
        ("r8", context.R8),
        ("r9", context.R9),
        ("r10", context.R10),
        ("r11", context.R11),
        ("r12", context.R12),
        ("r13", context.R13),
        ("r14", context.R14),
        ("r15", context.R15),
    ];
    let mut shown: Vec<usize> = Vec::new();
    let mut lines = Vec::new();
    for (name, value) in registers {
        let at = value as usize & !7;
        // (Small numbers are no addresses; the program's own code and tables are known.)
        if at < 0x10000 || shown.contains(&at) || locate(at).contains('+') {
            continue;
        }
        shown.push(at);
        let words: Vec<String> = (0..WORDS)
            .map(|i| {
                let word = at.checked_sub(BEFORE * 8).and_then(|from| diagnostic_bytes::<8>(from + i * 8)).map(|b| u64::from_le_bytes(b) as usize);
                let word = match word {
                    None => "-".into(),
                    Some(word) => {
                        let place = locate(word);
                        if word > 0x10000 && place.contains('+') { place } else { format!("{word:#x}") }
                    }
                };
                if i == BEFORE { format!("[{word}]") } else { word }
            })
            .collect();
        if words.iter().all(|w| w == "-" || w == "[-]") {
            continue;
        }
        let about = ABOUT.get().and_then(|about| about(value as usize)).map_or_else(String::new, |about| format!(" ({about})"));
        lines.push(format!("  at {name}: {}{about}", words.join(" ")));
    }
    lines
}

/// Return addresses of the faulting thread's frames, from the faulting
/// instruction up, by the unwind data of each image (the Windows loader
/// registered it for title images too). Code without unwind data (our
/// thunks, leaf functions) is taken to have its return address at `rsp`.
pub(crate) fn unwind(context: CONTEXT) -> Vec<u64> {
    let (mut low, mut high) = (0, 0);
    // SAFETY: writes the current thread's stack bounds.
    unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
    let mut frames = Vec::with_capacity(MAX_FRAMES);
    unwind_into(context, low, high, &mut frames);
    frames
}

/// A `CONTEXT` at the 16-byte alignment the unwind and capture functions need.
#[repr(C, align(16))]
pub(crate) struct Aligned16(pub(crate) CONTEXT);

/// `RtlVirtualUnwind2` (Windows 11; windows-sys does not have it): as
/// `RtlVirtualUnwind`, but told where the stack ends it reads nothing beyond,
/// and says so.
type WithinLimits = unsafe extern "system" fn(
    handler_type: u32,
    image: u64,
    pc: u64,
    entry: *const IMAGE_RUNTIME_FUNCTION_ENTRY,
    context: *mut CONTEXT,
    machine_frame: *mut u8,
    handler_data: *mut *mut c_void,
    frame: *mut u64,
    pointers: *mut c_void,
    low: *const u64,
    high: *const u64,
    handler: *mut *mut c_void,
    flags: u32,
) -> i32;

/// It, if this Windows has it. Asked for once before a thread is stopped or
/// something has crashed, because the first time takes the loader's lock.
///
/// A thread that is stopped just anywhere, and a crashed one, can have
/// anything where the frame of its function should begin; the older function
/// reads there all the same. That ended a game while it was looked at.
pub(crate) fn within_limits() -> Option<WithinLimits> {
    static IT: OnceLock<Option<WithinLimits>> = OnceLock::new();
    *IT.get_or_init(|| {
        let name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
        // SAFETY: a module that is always there; the function has the
        // signature above.
        unsafe {
            let it = GetProcAddress(GetModuleHandleW(name.as_ptr()), c"RtlVirtualUnwind2".as_ptr().cast())?;
            Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, WithinLimits>(it))
        }
    })
}

/// [`unwind`] for any thread of the process, its stack being `low..high`;
/// pushes no more than `MAX_FRAMES`, so it does not allocate when `frames`
/// has that capacity (another thread may be suspended holding the heap).
pub(crate) fn unwind_into(context: CONTEXT, low: usize, high: usize, frames: &mut Vec<u64>) {
    let within = within_limits();
    let limits = (low as u64, high as u64);
    // `RtlVirtualUnwind` writes the context with 16-byte aligned stores, and
    // windows-sys declares `CONTEXT` without that alignment: a by-value copy on
    // the stack can land 8 bytes off and fault (seen in a debug build).
    let mut aligned = Aligned16(context);
    let context = &mut aligned.0;
    frames.push(context.Rip);
    while frames.len() < MAX_FRAMES {
        // Stop where reading the stack would fault inside this handler.
        let rsp = context.Rsp as usize;
        let Some(rsp_end) = rsp.checked_add(8) else {
            break;
        };
        if rsp < low || rsp_end > high {
            break;
        }
        let mut image = 0;
        // SAFETY: looks up the function table entry covering `Rip`, if any.
        let entry = unsafe { RtlLookupFunctionEntry(context.Rip, &mut image, null_mut()) };
        if entry.is_null() {
            // A damaged stack pointer can be unaligned or point into an
            // uncommitted page even within the recorded stack bounds.
            let Some(bytes) = diagnostic_bytes(rsp) else {
                break;
            };
            context.Rip = u64::from_le_bytes(bytes);
            context.Rsp = rsp_end as u64;
        } else {
            let (mut data, mut frame) = (null_mut(), 0);
            let pc = context.Rip;
            // SAFETY: `entry` belongs to `image`; the context is our copy.
            unsafe {
                if let Some(within) = within {
                    let (low, high) = (&raw const limits.0, &raw const limits.1);
                    let (no, none) = (null_mut(), null_mut());
                    let answer = within(UNW_FLAG_NHANDLER, image, pc, entry, context, no, &mut data, &mut frame, none, low, high, null_mut(), 0);
                    if answer != 0 {
                        break;
                    }
                } else {
                    RtlVirtualUnwind(UNW_FLAG_NHANDLER, image, pc, entry, context, &mut data, &mut frame, null_mut());
                }
            };
        }
        if context.Rip == 0 {
            break;
        }
        frames.push(context.Rip);
    }
}

/// `module+rva`, or the bare address.
pub fn locate(address: usize) -> String {
    module_of(address).unwrap_or_else(|| format!("{address:#x}"))
}

fn module_of(address: usize) -> Option<String> {
    let mut module: HMODULE = std::ptr::null_mut();
    // SAFETY: looks up the module containing `address`; no reference taken.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            address as *const u16,
            &mut module,
        )
    };
    if found == 0 {
        return None;
    }
    let mut path = [0u16; 260];
    // SAFETY: `module` is a loaded module; the buffer length is passed.
    let len = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) };
    let path = String::from_utf16_lossy(&path[..len as usize]);
    let name = path.rsplit('\\').next().unwrap_or(&path);
    Some(format!("{name}+{:#x}", address - module as usize))
}

/// What is at `address`, for an access violation there: nothing, memory
/// reserved but never committed, a guard page, or the protection the access
/// broke (with the module, for an image's pages). Each points at a different
/// cause: a wild pointer, an allocation whose commit failed, a stack
/// overrun, a write to code or constants.
fn memory_at(address: usize) -> String {
    use windows_sys::Win32::System::Memory::{
        MEM_FREE, MEM_IMAGE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE,
        PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
    };
    // SAFETY: a zeroed MEMORY_BASIC_INFORMATION is valid.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: reads the address space's bookkeeping, not `address` itself.
    let n = unsafe { VirtualQuery(address as *const _, &mut info, size_of_val(&info)) };
    if n == 0 {
        // Above the process's address space: Windows reports a
        // non-canonical address as all ones.
        return "outside the address space".into();
    }
    let protect = match info.State {
        MEM_FREE => return "nothing mapped there".into(),
        MEM_RESERVE => return "reserved, never committed".into(),
        _ if info.Protect & PAGE_GUARD != 0 => return "a guard page".into(),
        _ => match info.Protect & 0xff {
            PAGE_NOACCESS => "no access".into(),
            PAGE_READONLY => "read-only".into(),
            PAGE_READWRITE => "read-write".into(),
            PAGE_WRITECOPY => "copy-on-write".into(),
            PAGE_EXECUTE => "execute-only".into(),
            PAGE_EXECUTE_READ => "read-execute".into(),
            PAGE_EXECUTE_READWRITE => "read-write-execute".into(),
            PAGE_EXECUTE_WRITECOPY => "copy-on-write, executable".into(),
            _ => format!("protection {:#x}", info.Protect),
        },
    };
    match module_of(address) {
        Some(module) if info.Type == MEM_IMAGE => format!("{protect}, in {module}"),
        _ => protect,
    }
}

#[cfg(test)]
mod clwb_loop_tests {
    use super::*;
    use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_RECORD};

    #[repr(align(32))]
    struct AlignedCode([u8; 32]);

    #[repr(align(16))]
    struct AlignedContext(CONTEXT);

    #[test]
    fn clzero_is_left_to_the_checked_emulator() {
        #[repr(align(64))]
        struct Line([u8; 64]);

        let mut code = Line([0xcc; 64]);
        code.0[..3].copy_from_slice(&[0x0f, 0x01, 0xfc]);
        let rip = code.0.as_ptr() as u64;
        let mut target = Line([0xa5; 64]);
        // SAFETY: zero is valid for both plain data structures.
        let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
        record.ExceptionCode = EXCEPTION_ILLEGAL_INSTRUCTION;
        let mut ctx = AlignedContext(unsafe { std::mem::zeroed() });
        ctx.0.Rip = rip;
        ctx.0.Rax = 0;
        // SAFETY: a full readable decode window and a null target to refuse.
        assert_eq!(unsafe { crate::console_insn::emulate(&mut ctx.0) }, 0);
        assert_eq!(ctx.0.Rip, rip);

        // Use a writable sentinel so a regression fails an assertion safely.
        ctx.0.Rax = target.0.as_mut_ptr() as u64;
        let mut ptrs = EXCEPTION_POINTERS {
            ExceptionRecord: &mut record,
            ContextRecord: &mut ctx.0,
        };
        // SAFETY: both exception pointers and the instruction window are valid.
        assert!(!unsafe { emulate_amd_only(&mut ptrs) });
        assert_eq!(ctx.0.Rip, rip);
        assert_eq!(target.0, [0xa5; 64]);
        // SAFETY: the target is a full writable, aligned cache line.
        assert_eq!(unsafe { crate::console_insn::emulate(&mut ctx.0) }, -1);
        assert_eq!(ctx.0.Rip, rip + 3);
        assert_eq!(target.0, [0; 64]);
    }

    /// `base` and `limit` through one exception at the loop: the bytes
    /// stepped over and `base` after.
    fn run_loop(base: u64, limit: u64) -> (u64, u64) {
        // clwb [rax]; add rax, 0x40; cmp rax, rdx; jbe -13
        let mut code = AlignedCode([0xcc; 32]);
        let loop_bytes = [
            0x66, 0x0f, 0xae, 0x30, 0x48, 0x83, 0xc0, 0x40, 0x48, 0x39, 0xd0, 0x76, 0xf3,
        ];
        code.0[..loop_bytes.len()].copy_from_slice(&loop_bytes);

        let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
        record.ExceptionCode = EXCEPTION_ILLEGAL_INSTRUCTION;

        let mut ctx = AlignedContext(unsafe { std::mem::zeroed() });
        ctx.0.Rip = code.0.as_ptr() as u64;
        ctx.0.Rax = base;
        ctx.0.Rdx = limit;

        let mut ptrs = EXCEPTION_POINTERS {
            ExceptionRecord: &mut record,
            ContextRecord: &mut ctx.0,
        };

        assert!(unsafe { emulate_amd_only(&mut ptrs) });
        (ctx.0.Rip - code.0.as_ptr() as u64, ctx.0.Rax)
    }

    /// A loop whose last `add` would carry past `u64::MAX` is not done in
    /// one (the processor would go round again from a small `base`): its
    /// `clwb` alone is stepped over and the processor runs the rest.
    #[test]
    fn clwb_loop_does_not_overflow_near_u64_max() {
        assert_eq!(run_loop(0x1000, 0x1080), (13, 0x10c0));
        assert_eq!(run_loop(0x10c0, 0x1080), (13, 0x1100));
        assert_eq!(run_loop(0, u64::MAX - 63), (4, 0));
        assert_eq!(run_loop(0, u64::MAX - 10), (4, 0));
        assert_eq!(run_loop(u64::MAX - 16, 0x100), (4, u64::MAX - 16));
    }

    /// One exception at the last `code.len()` bytes of a page whose next
    /// page is reserved and not committed: whether it was emulated, and the
    /// bytes stepped over. A read past the page would fault here.
    fn at_page_end(code: &[u8]) -> (bool, u64) {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        };
        // SAFETY: two pages reserved, the first committed; released below.
        let pages = unsafe { VirtualAlloc(std::ptr::null(), 0x2000, MEM_RESERVE, PAGE_NOACCESS) } as *mut u8;
        assert!(!pages.is_null());
        // SAFETY: the first page of the reservation.
        assert!(!unsafe { VirtualAlloc(pages.cast(), 0x1000, MEM_COMMIT, PAGE_READWRITE) }.is_null());
        // SAFETY: inside the committed page.
        let start = unsafe { pages.add(0x1000 - code.len()) };
        // SAFETY: as above, `code.len()` bytes to the page's end.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), start, code.len()) };

        // SAFETY: plain data, for which all zeros is a value.
        let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
        record.ExceptionCode = EXCEPTION_ILLEGAL_INSTRUCTION;
        // SAFETY: as above.
        let mut ctx = AlignedContext(unsafe { std::mem::zeroed() });
        ctx.0.Rip = start as u64;
        ctx.0.Rax = 0x1000;
        let mut ptrs = EXCEPTION_POINTERS {
            ExceptionRecord: &mut record,
            ContextRecord: &mut ctx.0,
        };
        // SAFETY: valid exception pointers, and `Rip` at readable bytes
        // that run to the end of their page, which is what the handler is
        // given by the system.
        let done = unsafe { emulate_amd_only(&mut ptrs) };
        let stepped = ctx.0.Rip - start as u64;
        // SAFETY: the reservation made above.
        unsafe { VirtualFree(pages.cast(), 0, MEM_RELEASE) };
        (done, stepped)
    }

    /// A whole `clwb` in the last four bytes of a page is emulated: the
    /// bytes left in the page are what is read, not a fixed count.
    #[test]
    fn a_clwb_at_the_end_of_a_page_is_emulated() {
        assert_eq!(at_page_end(&[0x66, 0x0f, 0xae, 0x30]), (true, 4)); // clwb [rax]
        assert_eq!(at_page_end(&[0x66, 0x41, 0x0f, 0xae, 0x31]), (true, 5)); // clwb [r9]
    }

    /// An instruction the CPU refused in the last bytes of a page, with
    /// the next page not there, is read no further than the page: no fault
    /// of the handler's own, and nothing emulated.
    #[test]
    fn a_short_refused_instruction_at_the_end_of_a_page_is_not_read_past() {
        for code in [&[0x06][..], &[0x66], &[0x0f], &[0xf2], &[0x0f, 0x01], &[0x66, 0x0f], &[0x66, 0x41, 0x0f, 0x78]] {
            assert_eq!(at_page_end(code), (false, 0), "{code:02x?}");
        }
    }

    #[test]
    fn sse4a_needs_all_immediate_bytes_before_advancing() {
        let insertq = [0xf2, 0x45, 0x0f, 0x78, 0xc1, 8, 16];
        for n in 1..insertq.len() {
            assert_eq!(at_page_end(&insertq[..n]), (false, 0));
        }
        assert_eq!(at_page_end(&insertq), (true, 7));
        assert_eq!(at_page_end(&[0x66, 0x0f, 0x79, 0xc1]), (true, 4));
    }

    #[test]
    fn clwb_loop_ends_are_checked() {
        assert_eq!(clwb_loop_end(0x1000, 0x1080), Some(0x10c0));
        assert_eq!(clwb_loop_end(0x10c0, 0x1080), Some(0x1100));
        assert_eq!(clwb_loop_end(0, u64::MAX - 10), None);
        assert_eq!(clwb_loop_end(u64::MAX - 16, 0x100), None);
        assert_eq!(clwb_loop_end(u64::MAX - 63, u64::MAX), None);
        assert_eq!(clwb_loop_end(u64::MAX - 127, u64::MAX - 64), Some(u64::MAX - 63));
    }

    #[test]
    fn clwb_lengths_stay_inside_the_bytes_read() {
        assert_eq!(clwb_len(&[0x66, 0x41, 0x0f, 0xae, 0x31]), Some(5)); // clwb [r9]
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x30]), Some(4)); // clwb [rax]
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x70, 0x40]), Some(5)); // clwb [rax+0x40]
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0xb0, 0, 1, 0, 0]), Some(8)); // [rax+disp32]
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x34, 0x24]), Some(5)); // clwb [rsp]
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x35, 0, 0, 0, 0]), Some(8)); // [rip+disp32]
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x38]), None); // clflushopt, /7
        assert_eq!(clwb_len(&[0x0f, 0xae, 0x30]), None); // xsaveopt, no 66
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0xf0]), None); // register form
        // Cut off by the end of the page: no length past the bytes read.
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0xb0, 0, 1]), None);
        assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x34]), None);
        assert_eq!(clwb_len(&[0x66, 0x41, 0x0f]), None);
        assert_eq!(clwb_len(&[]), None);
    }
}

#[cfg(test)]
mod check_tests {
    use super::*;

    #[test]
    fn a_failed_check_of_the_titles_is_stepped_over_only_where_code_follows() {
        let code = [0x90u8, 0xcc, 0x90, 0xcc, 0xcc, 0x90];
        let base = code.as_ptr() as usize;
        // SAFETY: noughts are fine for it.
        let mut context: CONTEXT = unsafe { std::mem::zeroed() };
        assert!(!steps_over(base + 1, &mut context), "nobody asked for it");
        step_over_checks(base, code.len(), true);
        assert!(steps_over(base + 1, &mut context) && context.Rip == base as u64 + 2);
        assert!(!steps_over(base + 3, &mut context), "the end of a function");
        assert!(!steps_over(base + 2, &mut context), "another instruction");
        step_over_checks(base + 2, 1, true);
        assert!(!steps_over(base + 1, &mut context), "not the title's");
        // The one for slow frames, as soon as it is known where the title is.
        let mut title = vec![0u8; SLOW_FRAMES + 0x2000];
        let skip = title.as_ptr().align_offset(0x1000);
        title[skip + SLOW_FRAMES..][..2].copy_from_slice(&[0xcc, 0xeb]);
        let base = title.as_ptr() as usize + skip;
        step_over_checks(0, 0, false);
        assert!(!steps_over(base + SLOW_FRAMES, &mut context), "nobody said where the title is");
        step_over_checks(base, SLOW_FRAMES + 0x1000, false);
        assert!(steps_over(base + SLOW_FRAMES, &mut context) && context.Rip == (base + SLOW_FRAMES) as u64 + 1);
        step_over_checks(0, 0, false);
    }
}

#[cfg(test)]
mod report_tests {
    use super::*;

    #[test]
    fn assertion_tls_checks_the_slot_and_formats_each_word() {
        let mut block = [0u64; 0x1d0 / 8];
        block[0x180 / 8] = 0xab;
        block[0x1c8 / 8] = 0xcd;
        let address = block.as_ptr() as usize;
        let slots = [0, address, usize::MAX];
        let array = slots.as_ptr() as usize;
        let mut lines = Vec::new();
        for (base, index) in [(0, 1), (1, 0), (usize::MAX, 1), (array, 0)] {
            report_tls(base, index, |line| lines.push(line));
        }
        assert!(lines.is_empty());
        report_tls(array, 1, |line| lines.push(line));
        assert_eq!(
            lines[0],
            format!(
                "  the title's thread-local block at {address:#x}, +0x180 to +0x1c8: \
                 0xab 0x0 0x0 0x0 0x0 0x0 0x0 0x0 0x0 0xcd"
            )
        );
        lines.clear();
        report_tls(array, 2, |line| lines.push(line));
        assert!(lines[0].ends_with(&" unreadable".repeat(10)));
    }

    fn leaf_frames(rsp: usize, low: usize, high: usize) -> Vec<u64> {
        // SAFETY: zero is a valid CONTEXT. Low PCs have no unwind entry.
        let mut context: CONTEXT = unsafe { std::mem::zeroed() };
        context.Rip = 0x1000;
        context.Rsp = rsp as u64;
        let mut frames = Vec::with_capacity(MAX_FRAMES);
        unwind_into(context, low, high, &mut frames);
        frames
    }

    #[test]
    fn leaf_unwind_keeps_the_fault_and_only_complete_return_addresses() {
        let stack = [0x2000u64, 0x3000];
        let base = stack.as_ptr() as usize;
        assert_eq!(leaf_frames(base, base, base + 16), [0x1000, 0x2000, 0x3000]);
        assert_eq!(leaf_frames(base, base, base + 15), [0x1000, 0x2000]);
        assert_eq!(leaf_frames(base, base + 1, base + 16), [0x1000]);
        assert_eq!(leaf_frames(usize::MAX - 3, 0, usize::MAX), [0x1000]);
        assert_eq!(leaf_frames(base + 1, base, base + 9), [0x1000, 0x20]);
    }

    /// A thread stopped just anywhere can have anything in its registers.
    #[test]
    fn nothing_beyond_the_stack_is_read_whatever_the_registers_say() {
        assert!(within_limits().is_some(), "this Windows has no RtlVirtualUnwind2");
        let mut stack = vec![0u64; 512];
        for (i, at) in stack.iter_mut().enumerate() {
            *at = [0x29, 0, u64::MAX, 0x7fff_0000_0000][i % 4];
        }
        let low = stack.as_ptr() as usize;
        let high = low + stack.len() * 8;
        // SAFETY: modules that are always there, whose headers and tables of functions are mapped as they are described.
        let functions = |module: &str| unsafe {
            let name: Vec<u16> = module.encode_utf16().chain([0]).collect();
            let image = GetModuleHandleW(name.as_ptr()) as usize;
            let read = |at: usize| (at as *const u32).read_unaligned() as usize;
            let directory = image + read(image + 0x3c) + 0x88 + 3 * 8;
            let table = std::slice::from_raw_parts((image + read(directory)) as *const [u32; 3], read(directory + 4) / 12);
            table.iter().map(move |&function| (image, function))
        };
        let (mut framed, mut frames) = (0, Vec::with_capacity(MAX_FRAMES));
        for (image, [begin, end, about]) in functions("ntdll.dll").chain(functions("kernelbase.dll")) {
            // SAFETY: what the table says of a function, in the same module.
            if about & 1 != 0 || unsafe { ((image + about as usize + 3) as *const u8).read() } & 15 == 0 {
                continue;
            }
            framed += 1;
            for rsp in [low, low + 8 * 100, high - 8] {
                // SAFETY: zeroed is a valid context.
                let mut context: CONTEXT = unsafe { std::mem::zeroed() };
                context.Rip = (image + (begin + end) as usize / 2) as u64;
                context.Rsp = rsp as u64;
                for register in [&mut context.Rbp, &mut context.Rbx, &mut context.Rsi, &mut context.Rdi, &mut context.R12, &mut context.R13] {
                    *register = 0x29;
                }
                frames.clear();
                unwind_into(context, low, high, &mut frames);
                assert!(!frames.is_empty());
            }
        }
        assert!(framed > 20, "{framed}");
    }

    #[test]
    fn title_output_quotes_every_line_of_each_message() {
        let messages = [
            "loading\r\nclancy: unimplemented import quoted.dll!f called\n\nnext",
            "unix time 19, process 42\rfinished\r\n",
        ];
        assert_eq!(
            format_title_output(messages.into_iter()),
            concat!(
                "  title said: loading\n",
                "  title said: clancy: unimplemented import quoted.dll!f called\n",
                "  title said: \n",
                "  title said: next\n",
                "  title said: unix time 19, process 42\n",
                "  title said: finished\n",
            )
        );
    }

    #[test]
    fn a_crash_is_on_disk_before_its_stack_is_walked() {
        let file = std::env::temp_dir().join(format!("clancy-crash-entry-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&file);
        // SAFETY: records of zeros are some.
        let (mut record, mut context): (windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_RECORD, Aligned16) = unsafe { std::mem::zeroed() };
        (record.ExceptionCode, record.ExceptionInformation[1], context.0.R14) = (EXCEPTION_ACCESS_VIOLATION, 0x248, 0xabcd);
        let info = EXCEPTION_POINTERS { ExceptionRecord: &mut record, ContextRecord: &mut context.0 };
        let first = std::cell::RefCell::new(String::new());
        let walk = |_: CONTEXT| {
            *first.borrow_mut() = std::fs::read_to_string(&file).unwrap();
            vec![0x10, 0x20]
        };
        // SAFETY: the pointers above, which outlive the calls.
        unsafe {
            report_in("unhandled exception", &info, Some(&file), true, walk);
            report_in("unhandled exception", &info, Some(&file), true, |_| Vec::new());
            // What another handler may still take is not written there.
            report_in("first-chance exception", &info, None, false, |_| Vec::new());
        }
        // The registers and the calls are there for the log too, and not what is in memory. (The second crash had no calls.)
        let calls = calls_of_the_crash().unwrap();
        assert!(calls.starts_with("rax 0x0 rbx ") && calls.ends_with(" r14 0xabcd r15 0x0"), "{calls}");
        // SAFETY: as above.
        unsafe { report_in("unhandled exception", &info, None, true, |_| (0..20).map(|n| 0x10 + n).collect()) };
        let calls = calls_of_the_crash().unwrap();
        assert!(calls.contains(" r15 0x0; the calls, the last first: 0x10 < 0x11 < ") && calls.ends_with(" < 0x1d"), "{calls}");
        let first = first.into_inner();
        assert!(first.starts_with("unix time ") && first.contains(&format!(", process {}, build v{}\nclancy: unhandled exception 0xc0000005 at 0x0 (read 0x248: ", std::process::id(), env!("CARGO_PKG_VERSION"))), "{first}");
        assert!(first.contains(" r14 0xabcd ") && first.ends_with('\n') && !first.contains("  #0"), "{first}");
        let all = std::fs::read_to_string(&file).unwrap();
        assert!(all.starts_with(&first) && all[first.len()..].starts_with("  #0  0x10\n  #1  0x20\n"), "{all}");
        // (An empty line between two of them, as readers of the file expect.)
        assert_eq!((all.matches("unix time ").count(), all.matches("\n\nunix time ").count(), all.ends_with("\n\n")), (2, 1, true), "{all}");
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn the_place_of_who_reports_crashes_is_taken_back() {
        unsafe extern "system" fn theirs(_: *const EXCEPTION_POINTERS) -> i32 {
            EXCEPTION_CONTINUE_SEARCH
        }
        // SAFETY: filters that stay valid; the one from before is put back.
        let before = unsafe { SetUnhandledExceptionFilter(Some(theirs)) };
        let exe = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().into_owned();
        assert!(take_back_the_reports().is_some_and(|who| who.starts_with(&format!("{exe}+0x"))));
        assert_eq!(take_back_the_reports(), None);
        // SAFETY: as above.
        unsafe { SetUnhandledExceptionFilter(None) };
        assert_eq!(take_back_the_reports().as_deref(), Some("nobody"));
        // SAFETY: as above.
        unsafe { SetUnhandledExceptionFilter(before) };
    }

    #[test]
    fn closed_stderr_pipe_preserves_report_lines() {
        let (reader, mut broken) = std::io::pipe().unwrap();
        drop(reader);
        assert!(broken.write_all(b"probe").is_err());

        let mut text = String::new();
        report_line(&mut broken, &mut text, "clancy: unhandled exception");
        report_line(&mut broken, &mut text, "  #0  module+0x10");
        assert_eq!(text, "clancy: unhandled exception\n  #0  module+0x10\n");
    }

    /// A module image as an MSVC throw describes it: `ThrowInfo` at +0x100,
    /// its catchable type array at +0x200, the types from +0x300 and their
    /// descriptors from +0x400 (64 bytes each). Each type: its decorated
    /// name and the displacement of that base in the thrown object.
    fn throw_image(types: &[(&str, i32)]) -> Vec<u8> {
        let mut image = vec![0u8; 0x1000];
        let mut put = |at: usize, v: u32| image[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(0x100 + 12, 0x200);
        put(0x200, types.len() as u32);
        for (i, &(_, mdisp)) in types.iter().enumerate() {
            let (kind, descriptor) = (0x300 + 0x20 * i, 0x400 + 0x40 * i);
            put(0x200 + 4 + 4 * i, kind as u32);
            put(kind + 4, descriptor as u32);
            put(kind + 8, mdisp as u32);
            put(kind + 12, u32::MAX); // pdisp -1: no virtual base
        }
        for (i, &(name, _)) in types.iter().enumerate() {
            let at = 0x400 + 0x40 * i + 16;
            image[at..at + name.len()].copy_from_slice(name.as_bytes());
        }
        image
    }

    fn parameters(image: &[u8], object: usize) -> [usize; 15] {
        let mut p = [0usize; 15];
        p[0] = CPP_MAGIC;
        p[1] = object;
        p[2] = image.as_ptr() as usize + 0x100;
        p[3] = image.as_ptr() as usize;
        p
    }

    #[test]
    fn thrown_integer_is_named_with_its_value() {
        let image = throw_image(&[(".J", 0)]);
        let value = 0x8007_000e_u32;
        let p = parameters(&image, &raw const value as usize);
        assert_eq!(thrown(&p), ".J = 0x8007000e");
    }

    #[test]
    fn thrown_standard_exception_is_named_with_its_message() {
        let image = throw_image(&[(".?AVruntime_error@std@@", 0), (".?AVexception@std@@", 0)]);
        let object: [usize; 3] = [0, c"invalid value".as_ptr() as usize, 0];
        let p = parameters(&image, object.as_ptr() as usize);
        assert_eq!(thrown(&p), ".?AVruntime_error@std@@: invalid value");
    }

    /// A class whose `std::exception` base is not its first (Boost's
    /// `wrapexcept<E>` has `clone_base` ahead of `E`): the message pointer
    /// follows the table pointer of that base, not of the object.
    #[test]
    fn thrown_standard_exception_is_read_at_its_base() {
        let image = throw_image(&[(".?AVwrapped@@", 0), (".?AVexception@std@@", 8)]);
        let object: [usize; 4] = [0, 0, c"late base".as_ptr() as usize, 0];
        let p = parameters(&image, object.as_ptr() as usize);
        assert_eq!(thrown(&p), ".?AVwrapped@@: late base");
    }

    #[test]
    fn negative_or_wrapping_base_displacements_are_checked() {
        let image = throw_image(&[(".?AVwrapped@@", 0), (".?AVexception@std@@", -8)]);
        let object: [usize; 3] = [0, c"earlier base".as_ptr() as usize, 0];
        let p = parameters(&image, object.as_ptr() as usize + 8);
        assert_eq!(thrown(&p), ".?AVwrapped@@: earlier base");
        assert_eq!(thrown(&parameters(&image, 1)), ".?AVwrapped@@");
    }

    /// A virtual `std::exception` base is found through the object's own
    /// tables, which the report does not walk.
    #[test]
    fn thrown_virtual_standard_exception_has_no_message() {
        let mut image = throw_image(&[(".?AVvirtual@@", 0), (".?AVexception@std@@", 0)]);
        image[0x320 + 12..0x320 + 16].copy_from_slice(&8u32.to_le_bytes()); // pdisp
        let object: [usize; 3] = [0, c"must not appear".as_ptr() as usize, 0];
        let p = parameters(&image, object.as_ptr() as usize);
        assert_eq!(thrown(&p), ".?AVvirtual@@");
    }

    #[test]
    fn rethrows_and_invalid_throw_info_are_safe_to_report() {
        assert_eq!(thrown(&[CPP_MAGIC, 0, 0, 0]), "rethrow");
        assert_eq!(thrown(&[CPP_MAGIC, 0, 1, 0]), "unknown type");
        assert_eq!(thrown(&[CPP_MAGIC, 0, 1, 1]), "unknown type");
        assert_eq!(thrown(&[CPP_MAGIC, 0, usize::MAX, 1]), "unknown type");
        assert_eq!(thrown(&[]), "unknown type");

        let mut image = throw_image(&[(".H", 0)]);
        let mut p = parameters(&image, 1);
        assert_eq!(thrown(&p), ".H");
        p[3] = usize::MAX;
        assert_eq!(thrown(&p), "unknown type");
        image[0x200..0x204].fill(0);
        assert_eq!(thrown(&parameters(&image, 0)), "unknown type");
    }

    #[test]
    fn damaged_or_absent_objects_keep_the_exception_type() {
        let image = throw_image(&[(".?AVexception@std@@", 0)]);
        let object: [usize; 3] = [0, 1, 0];
        for address in [0, 1, usize::MAX, object.as_ptr() as usize] {
            assert_eq!(thrown(&parameters(&image, address)), ".?AVexception@std@@");
        }
        let message = [b'x'; 1025];
        assert!(diagnostic_string(message.as_ptr() as usize).is_none());
    }

    #[test]
    fn a_crash_tells_what_the_registers_point_at() {
        let words: [u64; 12] = std::array::from_fn(|i| if i == 3 { memory_around as *const () as u64 } else { 0xA0 + i as u64 });
        // SAFETY: a context of zeros is one.
        let mut context: CONTEXT = unsafe { std::mem::zeroed() };
        context.Rbx = words.as_ptr() as u64 + 2 * 8;
        // (The same place once more, a small number and one that is nowhere: nothing to say about them.)
        (context.Rsi, context.Rax, context.R8) = (context.Rbx, 0x1D38, 0x7FFF_FFFF_0000);
        let lines = memory_around(&context);
        assert_eq!(lines.len(), 1, "{lines:?}");
        let exe = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().into_owned();
        assert!(lines[0].starts_with("  at rbx: 0xa0 0xa1 [0xa2] ") && lines[0].contains(&format!("{exe}+0x")) && lines[0].ends_with(" 0xa9"), "{lines:?}");
    }

    #[test]
    fn diagnostic_reads_respect_the_last_accessible_byte() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE,
            VirtualAlloc, VirtualFree,
        };

        // SAFETY: reserve two pages, commit just the first, and initialize its last bytes.
        let pages = unsafe { VirtualAlloc(null_mut(), 8192, MEM_RESERVE, PAGE_NOACCESS) };
        assert!(!pages.is_null());
        // SAFETY: the first page is within the reservation.
        assert!(!unsafe { VirtualAlloc(pages, 4096, MEM_COMMIT, PAGE_READWRITE) }.is_null());
        let end = pages as usize + 4096;
        // SAFETY: the last four bytes of the committed page.
        unsafe { (pages.cast::<u8>().add(4092).cast::<[u8; 4]>()).write([b'x', 0, 0x0f, 0x01]) };
        assert_eq!(instruction_bytes(end - 2), "0f 01");
        assert_eq!(instruction_bytes(end), "unreadable");
        assert_eq!(diagnostic_string(end - 4).as_deref(), Some("x"));
        assert!(diagnostic_string(end - 2).is_none());
        assert!(diagnostic_bytes::<4>(end - 2).is_none());

        // The final word is readable but the next page is only reserved.
        // SAFETY: the last aligned word of the committed page.
        unsafe { pages.cast::<u64>().add(4096 / 8 - 1).write(0x2000) };
        assert_eq!(leaf_frames(end - 8, end - 8, end + 4096), [0x1000, 0x2000]);
        let slot = end - 0x188;
        let mut lines = Vec::new();
        report_tls(&raw const slot as usize, 0, |line| lines.push(line));
        assert!(lines[0].ends_with(&format!(" 0x2000{}", " unreadable".repeat(9))));
        // SAFETY: release the entire reservation.
        assert_ne!(unsafe { VirtualFree(pages, 0, MEM_RELEASE) }, 0);
    }
}
