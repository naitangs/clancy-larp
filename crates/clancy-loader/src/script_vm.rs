//! Faults in the title's script interpreter (`hooks::script`).
//!
//! A script that reads or writes a field of an object that is null faults in
//! the interpreter with a small address: the field's offset. The players'
//! reports have three such places, each at the same story scene on every PC
//! and build: +0x3de5030 (read 0x2c, the videogame mission), +0x3de5cea
//! (read 0, a call into another program through a null one) and +0x3de5f4f
//! (a write). Each was inside a call the game made into a script.
//!
//! Such a call now ends as a function of the script that returns 0 does
//! ([`end_call`]): the game takes the call as done and the script thread
//! runs on as before it. What the script had left to do in that call is not
//! done, so a step of a scene or a mission may be skipped; the run goes on.
//! Every part of the layout `hooks::script` describes is checked first (the
//! title's code bytes and the frame's own slots), so a fault anywhere else,
//! or in a frame that is not the interpreter's in a call the game made,
//! ends the run as before. Said in the log at the 1st, 2nd, 4th, 8th...
//! time, with what the crash report would have said of the fault.
//! `CLANCY_SCRIPT_FAULT=1` leaves the fault to end the run.
//!
//! The crash report says when a fault is in the interpreter, and for the
//! videogame mission's read names the call whose result was null and the
//! paths it was given, to find which of the engine's answers is missing.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows_sys::Win32::Foundation::EXCEPTION_ACCESS_VIOLATION;
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_POINTERS};

use crate::hooks::script;

/// Addresses under this are no object: a null one plus a field's offset.
const NULL_PAGE_END: usize = 0x1_0000;

/// Frames of one call past which a thread is taken for something else.
const MOST_LEVELS: usize = 4096;

/// What [`call_end`] reads and [`end_call`] writes.
pub(crate) trait Memory {
    /// Fills `buf` from `at`, or says it cannot.
    fn read(&self, at: usize, buf: &mut [u8]) -> bool;
    /// Whether `len` bytes at `at` may be written.
    fn writable(&self, at: usize, len: usize) -> bool;
    /// Writes `bytes` at `at` (checked by [`Memory::writable`] first).
    fn write(&mut self, at: usize, bytes: &[u8]);

    fn word(&self, at: usize) -> Option<usize> {
        let mut b = [0u8; 8];
        self.read(at, &mut b).then(|| usize::from_le_bytes(b))
    }
    fn dword(&self, at: usize) -> Option<u32> {
        let mut b = [0u8; 4];
        self.read(at, &mut b).then(|| u32::from_le_bytes(b))
    }
}

/// The process's own memory, for the exception handler: nothing is touched
/// that the address space's bookkeeping does not show readable or writable.
struct Live;

impl Memory for Live {
    fn read(&self, at: usize, buf: &mut [u8]) -> bool {
        if at < NULL_PAGE_END || !crate::crash::readable(at, buf.len()) {
            return false;
        }
        // SAFETY: `buf.len()` bytes at `at` are committed readable memory.
        unsafe { std::ptr::copy_nonoverlapping(at as *const u8, buf.as_mut_ptr(), buf.len()) };
        true
    }
    fn writable(&self, at: usize, len: usize) -> bool {
        at >= NULL_PAGE_END && writable(at) && writable(at + len - 1)
    }
    fn write(&mut self, at: usize, bytes: &[u8]) {
        // SAFETY: checked writable by the caller; the title writes these
        // fields from this thread too.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len()) };
    }
}

/// Whether the page of `address` is committed, read-write and no guard page.
fn writable(address: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_GUARD, PAGE_READWRITE,
        VirtualQuery,
    };
    // SAFETY: a zeroed MEMORY_BASIC_INFORMATION is valid.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: reads the address space's bookkeeping, not `address` itself.
    let n = unsafe { VirtualQuery(address as *const _, &mut info, size_of_val(&info)) };
    n != 0
        && info.State == MEM_COMMIT
        && info.Protect & PAGE_GUARD == 0
        && matches!(info.Protect & 0xff, PAGE_READWRITE | PAGE_EXECUTE_READWRITE)
}

/// A call the game made into a script, to be ended where the fault is.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CallEnd {
    /// The script thread.
    pub thread: usize,
    /// The frame the game's call pushed (`thread+0x50`).
    pub base_frame: usize,
    /// Frames from it to the current one, both counted: what the TLS call
    /// list took one each for.
    pub levels: usize,
    /// Where the result goes: the arguments' start, the caller's r15.
    pub result: usize,
    /// The thread's +0x70 before the base frame.
    pub locals: usize,
    /// Where the interpreter goes on: its exit.
    pub resume: usize,
}

/// Whether an access violation at `rip` (the title image at `base`, `rsp`
/// the faulting thread's, `kind` 0 read or 1 write, at `address`) is a
/// script reading or writing through a null object inside the interpreter,
/// in a call the game made, and how that call ends if so. Everything read is
/// checked: the title's code, the frame's slots (the thread, its stack
/// field, the thread running, both return addresses) and the thread's
/// frames, so another frame is never touched.
#[cfg(test)]
pub(crate) fn call_end(
    memory: &impl Memory,
    base: usize,
    rip: usize,
    rsp: usize,
    kind: usize,
    address: usize,
) -> Option<CallEnd> {
    let thread = in_a_call(memory, base, rip, rsp, kind, address)?;
    unwound(memory, base, rsp, thread)
}

/// How a fault's call ends: unwound by hand ([`end_call`]), or, where the frames do not let
/// the unwinding be checked but the call is the game's into the interpreter all the same, as
/// the interpreter ends a function that has returned: the thread's state byte at
/// [`script::RETURNED`] and the interpreter's own exit, whose caller then puts the thread's
/// stack back and whose wrapper its state ([`returned`]).
pub(crate) enum Ending {
    Unwound(CallEnd),
    Returned { thread: usize, resume: usize },
}

/// [`call_end`], else [`Ending::Returned`] where only the frame's own checks pass.
pub(crate) fn ending(
    memory: &impl Memory,
    base: usize,
    rip: usize,
    rsp: usize,
    kind: usize,
    address: usize,
) -> Option<Ending> {
    let thread = in_a_call(memory, base, rip, rsp, kind, address)?;
    if let Some(end) = unwound(memory, base, rsp, thread) {
        return Some(Ending::Unwound(end));
    }
    if !memory.writable(thread.checked_add(script::STATE)?, 1) {
        return None;
    }
    Some(Ending::Returned { thread, resume: base.checked_add(script::EXIT)? })
}

/// Ends a call as [`Ending::Returned`] says.
pub(crate) fn returned(thread: usize, memory: &mut impl Memory) {
    memory.write(thread + script::STATE, &[script::RETURNED]);
}

/// The script thread, if the fault is a read or write through a null object inside the
/// interpreter's body, the title's code is as [`script::CODE`] says, and the frame's slots
/// agree (the thread, its stack field, running) with the two return addresses of a call the
/// game made.
fn in_a_call(
    memory: &impl Memory,
    base: usize,
    rip: usize,
    rsp: usize,
    kind: usize,
    address: usize,
) -> Option<usize> {
    if !matches!(kind, 0 | 1)
        || address >= NULL_PAGE_END
        || !script::BODY.contains(&rip.checked_sub(base)?)
    {
        return None;
    }
    // No allocation: this runs in the exception handler.
    let mut found = [0u8; 32];
    for &(rva, want) in script::CODE {
        let found = found.get_mut(..want.len())?;
        if !memory.read(base.checked_add(rva)?, found) || found != want {
            return None;
        }
    }
    let at = |offset: usize| rsp.checked_add(offset);
    let thread = memory.word(at(script::THREAD_SLOT)?)?;
    let mut state = [0u8];
    if thread < NULL_PAGE_END
        || memory.word(at(script::STACK_SLOT)?)? != thread.checked_add(script::STACK)?
        || !memory.read(thread + script::STATE, &mut state)
        || state[0] != script::RUNNING
        || memory.word(at(script::RETURN_SLOT)?)? != base.checked_add(script::CALLED_FROM)?
        || memory.word(at(script::WRAPPER_SLOT)?)? != base.checked_add(script::WRAPPER_RETURN)?
    {
        return None;
    }
    Some(thread)
}

/// The call's ending by hand, where the thread's frames, its result slot and its fields let
/// every part of it be checked.
fn unwound(memory: &impl Memory, base: usize, rsp: usize, thread: usize) -> Option<CallEnd> {
    let at = |offset: usize| rsp.checked_add(offset);
    let frame = memory.word(thread + script::FRAME)?;
    let base_frame = memory.word(thread + script::BASE_FRAME)?;
    let depth = frame.checked_sub(base_frame)?;
    let levels = depth / script::FRAME_SIZE + 1;
    if base_frame < NULL_PAGE_END || depth % script::FRAME_SIZE != 0 || levels > MOST_LEVELS {
        return None;
    }
    // The base frame's result slot is the caller's r15, where it takes the
    // results from, under the stack's top.
    let result = memory.word(base_frame + script::FRAME_ARGUMENTS)?;
    let top = memory.word(thread + script::STACK)?;
    if result < NULL_PAGE_END || result != memory.word(at(script::R15_SLOT)?)? || result > top {
        return None;
    }
    let locals = memory.word(base_frame + script::FRAME_LOCALS)?;
    let fields = [
        script::FRAME,
        script::BASE_FRAME,
        script::LOCALS,
        script::STACK,
    ];
    if !memory.writable(result, 8)
        || !memory.writable(thread + script::STATE, 1)
        || !fields.iter().all(|&f| memory.writable(thread + f, 8))
    {
        return None;
    }
    Some(CallEnd {
        thread,
        base_frame,
        levels,
        result,
        locals,
        resume: base.checked_add(script::EXIT)?,
    })
}

/// Ends `end`'s call as a last `return 0` of its function does
/// (`hooks::script`): the result 0 at the arguments' start and the stack just
/// above it, the thread's locals and frame as before the base frame, the TLS
/// call list `levels` shorter (`tls`: the title's TLS block of this thread,
/// 0 for none), the thread's byte 2. The caller then sets the thread's rip
/// to `end.resume`.
pub(crate) fn end_call(end: &CallEnd, memory: &mut impl Memory, tls: usize) {
    let word = |v: usize| v.to_le_bytes();
    memory.write(end.result, &word(0));
    memory.write(end.thread + script::STACK, &word(end.result + 8));
    memory.write(end.thread + script::LOCALS, &word(end.locals));
    memory.write(
        end.thread + script::FRAME,
        &word(end.base_frame - script::FRAME_SIZE),
    );
    if tls >= NULL_PAGE_END {
        pop_tls_calls(memory, tls, end.levels);
    }
    memory.write(end.thread + script::STATE, &[script::RETURNED]);
}

/// Takes `levels` off the TLS call list as that many returns do: the top
/// entry cleared, then the overflow count down if there is one, else the
/// depth. Stops at a depth of 0 (as the returns do) or one out of range.
fn pop_tls_calls(memory: &mut impl Memory, tls: usize, levels: usize) {
    for _ in 0..levels {
        let Some(depth) = memory.dword(tls + script::TLS_DEPTH).map(|d| d as i32) else {
            return;
        };
        if !(1..=script::TLS_MAX_DEPTH).contains(&depth) {
            return;
        }
        let entry = tls + script::TLS_CALLS + depth as usize * 8;
        let Some(overflow) = memory.dword(tls + script::TLS_OVERFLOW) else {
            return;
        };
        if !memory.writable(entry, 8) || !memory.writable(tls + script::TLS_DEPTH, 8) {
            return;
        }
        memory.write(entry, &0u64.to_le_bytes());
        if overflow != 0 {
            memory.write(tls + script::TLS_OVERFLOW, &(overflow - 1).to_le_bytes());
        } else {
            memory.write(tls + script::TLS_DEPTH, &((depth - 1) as u32).to_le_bytes());
        }
    }
}

fn kept_fault() -> bool {
    static KEEP: OnceLock<bool> = OnceLock::new();
    *KEEP.get_or_init(|| std::env::var("CLANCY_SCRIPT_FAULT").is_ok_and(|v| v.trim() == "1"))
}

/// The title's TLS block of this thread (its slot 0, as the interpreter
/// reads it), or 0.
fn tls_block() -> usize {
    let array: usize;
    // SAFETY: the thread's TLS array pointer, a plain load.
    unsafe {
        std::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly, preserves_flags))
    };
    Live.word(array).unwrap_or(0)
}

/// For the vectored handler: a script's fault through a null object inside
/// the interpreter, in a call the game made, ends that call (`true`: continue
/// execution at the interpreter's exit). See the module's notes.
///
/// # Safety
/// `info` comes from the system, for an exception being dispatched on this
/// thread, with its record and context non-null.
pub(crate) unsafe fn past_null_object(info: *mut EXCEPTION_POINTERS) -> bool {
    static ENDED: AtomicU64 = AtomicU64::new(0);
    // SAFETY: the caller checked both pointers.
    let (record, context) = unsafe { (&*(*info).ExceptionRecord, &mut *(*info).ContextRecord) };
    if record.ExceptionCode != EXCEPTION_ACCESS_VIOLATION
        || record.NumberParameters < 2
        || record.ExceptionInformation[1] >= NULL_PAGE_END
        || kept_fault()
    {
        return false;
    }
    let rip = context.Rip as usize;
    let Some((image, rva)) = crate::crash::module_and_offset(rip) else {
        return false;
    };
    if !crate::hooks::is_1_0_2_1(&image) {
        return false;
    }
    let (kind, address) = (
        record.ExceptionInformation[0],
        record.ExceptionInformation[1],
    );
    let base = rip - rva;
    let Some(ending) = ending(&Live, base, rip, context.Rsp as usize, kind, address) else {
        return false;
    };
    let n = ENDED.load(Relaxed) + 1;
    // Read before the call is ended: the thread's frames are still there.
    let said = n
        .is_power_of_two()
        .then(|| report_lines(&image, base, rva, context));
    let (resume, levels, how) = match &ending {
        Ending::Unwound(end) => {
            end_call(end, &mut Live, tls_block());
            (end.resume, end.levels, "unwound")
        }
        Ending::Returned { thread, resume } => {
            returned(*thread, &mut Live);
            (*resume, 0, "as a returned function")
        }
    };
    context.Rip = resume as u64;
    let n = ENDED.fetch_add(1, Relaxed) + 1;
    if let Some(lines) = said {
        let access = if kind == 1 { "wrote" } else { "read" };
        tracing::warn!(
            at = format_args!("title+{rva:#x}"),
            address = format_args!("{address:#x}"),
            ended = n,
            levels,
            how,
            "script: a script {access} through a null object in a call the game made: that call ended there as a \
             return of 0 and the game goes on; a step of a scene or mission may be skipped (said at the 1st, 2nd, \
             4th... time; CLANCY_SCRIPT_FAULT=1 ends the run there instead)"
        );
        for line in lines {
            tracing::warn!("{}", line.trim_start());
        }
    }
    true
}

/// The `n` 8-byte words at `address` as hex, or `None` where they are not
/// all readable.
fn words(address: usize, n: usize) -> Option<String> {
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        out.push(format!("{:x}", Live.word(address.checked_add(i * 8)?)?));
    }
    Some(out.join(" "))
}

fn word(address: usize) -> Option<usize> {
    Live.word(address)
}

/// The interpreter's thread at a fault inside it: `[rsp+0x58]` when the
/// frame's stack slot agrees, else `rbp` (what most handlers keep it in).
fn thread_of(context: &CONTEXT) -> usize {
    let rsp = context.Rsp as usize;
    match (
        word(rsp + script::THREAD_SLOT),
        word(rsp + script::STACK_SLOT),
    ) {
        (Some(thread), Some(stack)) if thread.checked_add(script::STACK) == Some(stack) => thread,
        _ => context.Rbp as usize,
    }
}

/// The crash report's lines for a fault at `rva` of `image` (loaded at
/// `base`): for one in the script interpreter, what it means and the
/// interpreter's frame; for the videogame mission's, the call behind it.
pub(crate) fn report_lines(image: &str, base: usize, rva: usize, context: &CONTEXT) -> Vec<String> {
    let mut lines = Vec::new();
    if !crate::hooks::is_1_0_2_1(image) || !script::BODY.contains(&rva) {
        return lines;
    }
    lines.push(
        "  script: the fault is in the title's script interpreter; a small address is a field of a null object \
         the script read or wrote"
            .to_owned(),
    );
    let thread = thread_of(context);
    let frame = word(thread + script::FRAME);
    if let Some(frame) = frame {
        let program = word(frame + 8).unwrap_or(0);
        lines.push(format!(
            "  script frame {frame:#x} (thread {thread:#x}): {}; program {program:#x}: {}",
            words(frame, 6).unwrap_or_default(),
            words(program, 8).unwrap_or_default()
        ));
    }
    if rva != script::NULL_FIELD_LOAD {
        return lines;
    }
    let class = script::NULL_CALL_CLASS;
    let table = base + script::FUNCTIONS + class * 16;
    let methods = word(base + script::CLASSES + class * script::CLASS_SIZE + 0x28);
    let mut said =
        format!("  script: the null came from class {class}'s call (functions {table:#x}:");
    let count = word(table).map_or(0, |w| w >> 32);
    let array = word(table + 8);
    for m in script::NULL_CALL_METHODS {
        let function = array.filter(|_| m < count).and_then(|a| word(a + m * 8));
        let described = methods
            .and_then(|a| words(a + m * 32, 4))
            .unwrap_or_default();
        said.push_str(&format!(
            " method {m} -> {} [{described}];",
            function.map_or_else(|| "?".to_owned(), crate::crash::locate)
        ));
    }
    said.push_str(&format!(" {count} in all)"));
    lines.push(said);
    // The script's stack (`rcx` at this opcode) still holds, above its top,
    // what the call took: the object made for it at +8 (and +16) and the
    // argument it was made from at +24. The running object is the frame's
    // first argument.
    let stack = context.Rcx as usize;
    let made = word(stack + 8).unwrap_or(0);
    let from = word(stack + 24).unwrap_or(0);
    let this = frame
        .and_then(|f| word(f + script::FRAME_ARGUMENTS))
        .and_then(word)
        .unwrap_or(0);
    let path = |object: usize| {
        let parts = word(object + 0x10)
            .and_then(|p| words(p, 8))
            .unwrap_or_default();
        format!(
            "{object:#x}: {} [{parts}]",
            words(object, 6).unwrap_or_default()
        )
    };
    lines.push(format!(
        "  script: made {}; from {}; running object {}",
        path(made),
        path(from),
        path(this)
    ));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Memory of regions: the title's code where the interpreter's layout was
    /// read from, a script call's frame, its thread and its frames.
    struct Synthetic(Vec<(usize, Vec<u8>)>);

    impl Synthetic {
        /// The title's code at `base`, and the interpreter's frame at `rsp` in
        /// a call the game made into the script `thread`, `levels` frames deep
        /// (the frames at `frames`, the arguments at `stack`), with a TLS block
        /// at `tls` whose call list is `depth` long.
        fn of_a_call(
            base: usize,
            rsp: usize,
            thread: usize,
            levels: usize,
            tls: usize,
            depth: u32,
        ) -> Synthetic {
            let mut regions: Vec<(usize, Vec<u8>)> = script::CODE
                .iter()
                .map(|&(rva, bytes)| (base + rva, bytes.to_vec()))
                .collect();
            let mut word =
                |at: usize, value: usize| regions.push((at, value.to_le_bytes().to_vec()));
            let (frames, stack) = (0x5000_0000, 0x6000_0000);
            word(rsp + script::THREAD_SLOT, thread);
            word(rsp + script::STACK_SLOT, thread + script::STACK);
            word(rsp + script::R15_SLOT, stack);
            // The interpreter's return into +0x3de1f10, and that one's into
            // the wrapper: frames #1 and #2 of every report.
            word(rsp + script::RETURN_SLOT, base + script::CALLED_FROM);
            word(rsp + script::WRAPPER_SLOT, base + script::WRAPPER_RETURN);
            word(
                thread + script::FRAME,
                frames + (levels - 1) * script::FRAME_SIZE,
            );
            word(thread + script::BASE_FRAME, frames);
            word(thread + script::LOCALS, 0x7000_0400);
            word(thread + script::STACK, stack + 0x80);
            word(frames + script::FRAME_ARGUMENTS, stack);
            word(frames + script::FRAME_LOCALS, 0x7000_0000);
            word(stack, 0x1234);
            regions.push((thread + script::STATE, vec![script::RUNNING]));
            let mut list = vec![0u8; 0x1000];
            list[script::TLS_DEPTH..script::TLS_DEPTH + 4].copy_from_slice(&depth.to_le_bytes());
            for i in 1..=depth as usize {
                list[script::TLS_CALLS + i * 8..script::TLS_CALLS + i * 8 + 8]
                    .copy_from_slice(&[0xaa; 8]);
            }
            regions.push((tls, list));
            Synthetic(regions)
        }

        fn set(&mut self, at: usize, bytes: &[u8]) {
            self.0
                .retain(|(start, b)| at + bytes.len() <= *start || *start + b.len() <= at);
            self.0.push((at, bytes.to_vec()));
        }

        fn region(&self, at: usize, len: usize) -> Option<(usize, usize)> {
            self.0
                .iter()
                .enumerate()
                .find(|(_, (start, b))| at >= *start && at + len <= start + b.len())
                .map(|(i, (start, _))| (i, at - start))
        }
    }

    impl Memory for Synthetic {
        fn read(&self, at: usize, buf: &mut [u8]) -> bool {
            let Some((i, off)) = self.region(at, buf.len()) else {
                return false;
            };
            buf.copy_from_slice(&self.0[i].1[off..off + buf.len()]);
            true
        }
        fn writable(&self, at: usize, len: usize) -> bool {
            self.region(at, len).is_some()
        }
        fn write(&mut self, at: usize, bytes: &[u8]) {
            let (i, off) = self
                .region(at, bytes.len())
                .expect("written where it was checked");
            self.0[i].1[off..off + bytes.len()].copy_from_slice(bytes);
        }
    }

    // #1201 (1.9.5, RX 6650 XT): read 0x2c at +0x3de5030, with its rsp and
    // the thread in rbp beside r13 = rbp + 0x90.
    const BASE: usize = 0x7ffe_3bc1_c000;
    const RSP: usize = 0xc3_1c5f_e420;
    const THREAD: usize = 0x9_35b8_d010;
    const TLS: usize = 0x1_0000_0000;

    fn end_of(memory: &Synthetic, rva: usize, kind: usize, address: usize) -> Option<CallEnd> {
        call_end(memory, BASE, BASE + rva, RSP, kind, address)
    }

    #[test]
    fn a_null_object_in_a_call_the_game_made_ends_that_call() {
        let memory = Synthetic::of_a_call(BASE, RSP, THREAD, 3, TLS, 5);
        let end = CallEnd {
            thread: THREAD,
            base_frame: 0x5000_0000,
            levels: 3,
            result: 0x6000_0000,
            locals: 0x7000_0000,
            resume: BASE + script::EXIT,
        };
        // The videogame mission's read, +0x3de5cea's (#1117 #1145 #1182: read
        // 0, rbp an operand there) and a write through one (+0x3de5f4f).
        assert_eq!(end_of(&memory, 0x3de5030, 0, 0x2c), Some(end));
        assert!(end_of(&memory, 0x3de5cea, 0, 0).is_some());
        assert!(end_of(&memory, 0x3de5f4f, 1, 0x8).is_some());
    }

    #[test]
    fn a_call_whose_frames_do_not_check_ends_as_a_returned_function() {
        // The videogame mission on a player's 1.9.8 (17/12): the frame's slots and both
        // return addresses as in every report, but the result slot of the base frame is not
        // the caller's r15, so the unwinding by hand cannot be checked.
        let mut memory = Synthetic::of_a_call(BASE, RSP, THREAD, 1, TLS, 5);
        memory.set(RSP + script::R15_SLOT, &0x6000_0030usize.to_le_bytes());
        let rip = BASE + 0x3de5030;
        assert!(call_end(&memory, BASE, rip, RSP, 0, 0x2c).is_none());
        let Some(Ending::Returned { thread, resume }) = ending(&memory, BASE, rip, RSP, 0, 0x2c) else {
            panic!("no ending as a returned function");
        };
        assert_eq!((thread, resume), (THREAD, BASE + script::EXIT));
        returned(thread, &mut memory);
        let mut state = [0u8];
        assert!(memory.read(THREAD + script::STATE, &mut state));
        assert_eq!(state[0], script::RETURNED);
        // With frames that check, the unwinding by hand is still the one taken.
        let full = Synthetic::of_a_call(BASE, RSP, THREAD, 3, TLS, 5);
        assert!(matches!(ending(&full, BASE, rip, RSP, 0, 0x2c), Some(Ending::Unwound(_))));
        // A frame that is not the game's call (another return address) ends the run as before.
        let mut other = Synthetic::of_a_call(BASE, RSP, THREAD, 1, TLS, 5);
        other.set(RSP + script::WRAPPER_SLOT, &(BASE + 0x10).to_le_bytes());
        assert!(ending(&other, BASE, rip, RSP, 0, 0x2c).is_none());
    }

    #[test]
    fn the_call_ends_as_a_last_return_of_0_does() {
        let mut memory = Synthetic::of_a_call(BASE, RSP, THREAD, 3, TLS, 5);
        let end = end_of(&memory, 0x3de5030, 0, 0x2c).unwrap();
        end_call(&end, &mut memory, TLS);
        assert_eq!(memory.word(0x6000_0000), Some(0), "the result");
        assert_eq!(
            memory.word(THREAD + script::STACK),
            Some(0x6000_0008),
            "the stack just above it"
        );
        assert_eq!(
            memory.word(THREAD + script::LOCALS),
            Some(0x7000_0000),
            "the locals before the base frame"
        );
        assert_eq!(
            memory.word(THREAD + script::FRAME),
            Some(0x5000_0000 - script::FRAME_SIZE),
            "the frame below it"
        );
        let mut state = [0];
        assert!(memory.read(THREAD + script::STATE, &mut state) && state[0] == script::RETURNED);
        // Three frames: the call list five long goes to two, its three top entries cleared.
        assert_eq!(memory.dword(TLS + script::TLS_DEPTH), Some(2));
        for i in 1..=5 {
            let entry = memory.word(TLS + script::TLS_CALLS + i * 8).unwrap();
            assert_eq!(entry == 0, i > 2, "entry {i}");
        }
    }

    #[test]
    fn the_tls_list_takes_its_overflow_down_first_and_stops_at_0() {
        let mut memory = Synthetic::of_a_call(BASE, RSP, THREAD, 1, TLS, 0x80);
        memory.write(TLS + script::TLS_OVERFLOW, &2u32.to_le_bytes());
        pop_tls_calls(&mut memory, TLS, 3);
        assert_eq!(memory.dword(TLS + script::TLS_OVERFLOW), Some(0));
        assert_eq!(memory.dword(TLS + script::TLS_DEPTH), Some(0x7f));
        let mut memory = Synthetic::of_a_call(BASE, RSP, THREAD, 1, TLS, 1);
        pop_tls_calls(&mut memory, TLS, 4);
        assert_eq!(memory.dword(TLS + script::TLS_DEPTH), Some(0));
    }

    #[test]
    fn any_other_fault_or_frame_is_left_to_end_the_run() {
        let memory = Synthetic::of_a_call(BASE, RSP, THREAD, 1, TLS, 1);
        // Not a null object, an execute fault, outside the interpreter's body
        // (its prologue, its padding, the caller).
        assert!(end_of(&memory, 0x3de5030, 0, 0x1_0000).is_none());
        assert!(end_of(&memory, 0x3de5030, 8, 0x2c).is_none());
        assert!(end_of(&memory, 0x3de2563, 0, 0x2c).is_none());
        assert!(end_of(&memory, 0x3de9bab, 0, 0x2c).is_none());
        assert!(end_of(&memory, 0x3de2054, 0, 0x2c).is_none());

        let changed = |at: usize, bytes: &[u8]| {
            let mut memory = Synthetic::of_a_call(BASE, RSP, THREAD, 1, TLS, 1);
            memory.set(at, bytes);
            end_of(&memory, 0x3de5030, 0, 0x2c)
        };
        // Other code (another build, or a patch over a checked instruction).
        assert!(changed(BASE + 0x3de7d62, &[0x90]).is_none());
        assert!(changed(BASE + 0x51888, &[0x90]).is_none());
        // A thread not running, a stack slot that is not its, a call the game
        // did not make (other return addresses).
        assert!(changed(THREAD + script::STATE, &[script::RETURNED]).is_none());
        assert!(changed(RSP + script::STACK_SLOT, &(THREAD + 8).to_le_bytes()).is_none());
        assert!(changed(RSP + script::RETURN_SLOT, &(BASE + 0x3de2055).to_le_bytes()).is_none());
        assert!(changed(RSP + script::WRAPPER_SLOT, &(BASE + 0x1234).to_le_bytes()).is_none());
        // Frames that are not the call's: not whole frames above the base,
        // below it, or a result slot that is not the caller's r15.
        assert!(
            changed(
                THREAD + script::FRAME,
                &(0x5000_0000usize + 8).to_le_bytes()
            )
            .is_none()
        );
        assert!(
            changed(
                THREAD + script::FRAME,
                &(0x5000_0000usize - 0x38).to_le_bytes()
            )
            .is_none()
        );
        assert!(changed(RSP + script::R15_SLOT, &0x6000_0008usize.to_le_bytes()).is_none());
        // The thread's fields must be writable.
        let mut memory = Synthetic::of_a_call(BASE, RSP, THREAD, 1, TLS, 1);
        memory
            .0
            .retain(|(start, _)| *start != THREAD + script::LOCALS);
        assert!(end_of(&memory, 0x3de5030, 0, 0x2c).is_none());
    }

    #[test]
    fn the_layout_fits_the_checks() {
        // The three places are in the body; its exit, the caller's return
        // and the prologue are not.
        for rva in [0x3de5030, 0x3de5cea, 0x3de5f4f] {
            assert!(script::BODY.contains(&rva), "{rva:#x}");
        }
        assert!(!script::BODY.contains(&0x3de2550) && !script::BODY.contains(&script::CALLED_FROM));
        // Every code check fits the 32 bytes the handler reads into.
        assert!(
            script::CODE
                .iter()
                .all(|(_, bytes)| !bytes.is_empty() && bytes.len() <= 32)
        );
        // The exit is right after the byte is set to 2, as the code checks have it.
        assert!(
            script::CODE
                .iter()
                .any(|&(rva, b)| rva + 8 == script::EXIT && b[4..8] == [0xc6, 0x45, 0x10, 0x02])
        );
    }
}
