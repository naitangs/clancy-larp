//! Detours: our code in place of a title function, which stays callable.
//!
//! ```text
//! function:  jmp relay              ; E9 rel32, over its first instructions
//! relay:     jmp [rip+0]; <hook>    ; FF 25 00000000, imm64
//! original:  <the instructions the jump displaced>
//!            jmp [rip+0]; <function + their length>
//! ```
//!
//! The relay and the copy lie in a page of ours within reach of a 32-bit
//! jump of the function (as the TLS thunks do, `crate::tls`); the hook may
//! lie anywhere. Calling `original` runs the function as it was: no
//! register is touched on either way, and from the end of the displaced
//! instructions on the function's frame and unwind data are its own (a
//! stack walk from inside it passes through the hook's frame to the
//! title's caller). The copy itself has no unwind data: a walk of a thread
//! caught in those few instructions reads it as a leaf.
//!
//! shortcut: there is no instruction decoder here. The caller names the
//! displaced bytes (whole instructions, five bytes or more, from the
//! disassembly of the one build the hook is for), and they are compared
//! with the image before anything is written, so another build is refused
//! and not broken. A moved instruction needs one thing changed, a
//! RIP-relative displacement, and the caller says where those lie.
//! Relative branches and calls cannot be displaced, nor can instructions
//! another branch of the function jumps to.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, VirtualProtect};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// `jmp [rip+0]`, followed by the address.
const JUMP: [u8; 6] = [0xFF, 0x25, 0, 0, 0, 0];
const JUMP_LEN: usize = JUMP.len() + 8;
/// The most bytes a detour displaces: a five-byte jump can end inside an
/// instruction of up to fifteen.
const MAX_DISPLACED: usize = 19;
/// One detour's room in a page: the relay, the copy and the jump back.
const SLOT: usize = (JUMP_LEN + MAX_DISPLACED + JUMP_LEN).next_multiple_of(16);
const PAGE: usize = 0x1000;
/// How far from a function a page of an earlier detour may lie to serve it
/// too. A new page lies within 1 GiB (`crate::tls::near`), and a 32-bit
/// displacement reaches 2 GiB: the rest is for what the displaced
/// instructions address, elsewhere in the function's image.
const REACH: usize = 0x6000_0000;

/// Our pages and how much of each is used.
static PAGES: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

#[derive(Debug, thiserror::Error)]
pub enum DetourError {
    #[error("a detour displaces 5 to {MAX_DISPLACED} bytes and a patch as many as it replaces, not {0}")]
    Length(usize),
    #[error("a displacement at {0} is not inside the displaced bytes")]
    Displacement(usize),
    #[error("the code at {0:#x} is not the code the hook was written for")]
    OtherCode(usize),
    #[error("no free page near {0:#x}")]
    NoRoom(usize),
    #[error("{0:#x} is out of reach of a 32-bit displacement")]
    Reach(usize),
    #[error("the code at {0:#x} cannot be made writable")]
    Protect(usize),
}

/// Puts `hook` in place of the function at `target`, whose first bytes are
/// `displaced`, and stores in `original` what to call for the function as
/// it was (same signature), before the first call can reach the hook.
/// `rip_relative` holds the offsets in `displaced` of the 32-bit
/// displacements of RIP-relative operands. On an error the function is as
/// it was.
///
/// # Safety
/// `target` is the start of a function in mapped code whose first
/// `displaced.len()` bytes are whole instructions that no branch targets and
/// that hold no relative branch; `hook` has the function's signature and
/// lives as long as the process; no thread is executing those bytes (the
/// write over them is not atomic: detours go in before the title runs).
pub unsafe fn detour(
    target: usize,
    displaced: &[u8],
    rip_relative: &[usize],
    hook: usize,
    original: &AtomicUsize,
) -> Result<(), DetourError> {
    let len = displaced.len();
    if !(5..=MAX_DISPLACED).contains(&len) {
        return Err(DetourError::Length(len));
    }
    if let Some(&at) = rip_relative.iter().find(|&&at| at + 4 > len) {
        return Err(DetourError::Displacement(at));
    }
    // SAFETY: mapped code, by contract.
    if unsafe { std::slice::from_raw_parts(target as *const u8, len) } != displaced {
        return Err(DetourError::OtherCode(target));
    }
    let mut pages = PAGES.lock().unwrap_or_else(|e| e.into_inner());
    let serves = |&(page, used): &(usize, usize)| page.abs_diff(target) <= REACH && used + SLOT <= PAGE;
    let index = match pages.iter().position(serves) {
        Some(index) => index,
        None => {
            let page = crate::tls::near(target, 0).map_err(|_| DetourError::NoRoom(target))?;
            pages.push((page as usize, 0));
            pages.len() - 1
        }
    };
    let (page, used) = pages[index];
    let relay = page + used;
    let copy = relay + JUMP_LEN;

    let mut code = Vec::with_capacity(SLOT);
    code.extend_from_slice(&JUMP);
    code.extend_from_slice(&(hook as u64).to_le_bytes());
    code.extend_from_slice(displaced);
    for &at in rip_relative {
        // The operand is where it was; the instruction is not.
        let field = JUMP_LEN + at;
        let old = i32::from_le_bytes(code[field..field + 4].try_into().expect("four bytes"));
        let aimed = (target + at + 4).wrapping_add_signed(old as isize);
        let new = i32::try_from(aimed as i64 - (copy + at + 4) as i64)
            .map_err(|_| DetourError::Reach(aimed))?;
        code[field..field + 4].copy_from_slice(&new.to_le_bytes());
    }
    code.extend_from_slice(&JUMP);
    code.extend_from_slice(&((target + len) as u64).to_le_bytes());
    let jump = i32::try_from(relay as i64 - (target + 5) as i64)
        .map_err(|_| DetourError::Reach(relay))?;

    // SAFETY: our page, executable whenever a detour in it can run (other
    // slots of it may be running now); then the function's first bytes, by
    // contract, made writable for the jump and given their protection back.
    unsafe {
        let mut old = 0u32;
        if VirtualProtect(page as *const _, PAGE, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err(DetourError::Protect(page));
        }
        std::ptr::copy_nonoverlapping(code.as_ptr(), relay as *mut u8, code.len());
        VirtualProtect(page as *const _, PAGE, PAGE_EXECUTE_READ, &mut old);
        FlushInstructionCache(GetCurrentProcess(), relay as *const _, code.len());
        pages[index].1 = used + SLOT;
        original.store(copy, Ordering::Release);

        if VirtualProtect(target as *const _, len, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err(DetourError::Protect(target));
        }
        let entry = std::slice::from_raw_parts_mut(target as *mut u8, len);
        // The jump, and traps over what is left of the last instruction.
        entry[0] = 0xE9;
        entry[1..5].copy_from_slice(&jump.to_le_bytes());
        entry[5..].fill(0xCC);
        VirtualProtect(target as *const _, len, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), target as *const _, len);
    }
    tracing::trace!(
        target = format_args!("{target:#x}"),
        relay = format_args!("{relay:#x}"),
        hook = format_args!("{hook:#x}"),
        "detour: placed"
    );
    Ok(())
}

/// The 32-bit displacement that takes a five-byte jump or call at `target`
/// to `hook`: to the hook itself where it is in reach, else to a relay
/// (`jmp [rip+0]; <hook>`) in a page of ours near `target`.
fn reach(target: usize, hook: usize) -> Result<i32, DetourError> {
    let aim = |to: usize| i32::try_from(to as i64 - (target + 5) as i64).ok();
    if let Some(jump) = aim(hook) {
        return Ok(jump);
    }
    let mut pages = PAGES.lock().unwrap_or_else(|e| e.into_inner());
    let serves = |&(page, used): &(usize, usize)| page.abs_diff(target) <= REACH && used + SLOT <= PAGE;
    let index = match pages.iter().position(serves) {
        Some(index) => index,
        None => {
            let page = crate::tls::near(target, 0).map_err(|_| DetourError::NoRoom(target))?;
            pages.push((page as usize, 0));
            pages.len() - 1
        }
    };
    let (page, used) = pages[index];
    let relay = page + used;
    let jump = aim(relay).ok_or(DetourError::Reach(relay))?;
    let mut code = Vec::with_capacity(JUMP_LEN);
    code.extend_from_slice(&JUMP);
    code.extend_from_slice(&(hook as u64).to_le_bytes());
    // SAFETY: our page, executable whenever a detour in it can run.
    unsafe {
        let mut old = 0u32;
        if VirtualProtect(page as *const _, PAGE, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err(DetourError::Protect(page));
        }
        std::ptr::copy_nonoverlapping(code.as_ptr(), relay as *mut u8, code.len());
        VirtualProtect(page as *const _, PAGE, PAGE_EXECUTE_READ, &mut old);
        FlushInstructionCache(GetCurrentProcess(), relay as *const _, code.len());
    }
    pages[index].1 = used + SLOT;
    Ok(jump)
}

/// Puts `hook` in place of the function at `target` for good: the
/// function's entry jumps to the hook (directly, or through a relay in a
/// page of ours when the hook is out of a 32-bit jump's reach) and nothing
/// that can run the function as it was is kept. `entry` names the
/// function's first bytes, compared with the image before anything is
/// written, so another build is refused and not broken. On an error the
/// function is as it was.
///
/// The bytes the jump covers are never run again, so unlike [`detour`]'s
/// they may hold a relative call or branch, or a RIP-relative operand. What
/// is still required: `entry` is whole instructions of five bytes or more
/// (the jump's five, with traps over the rest of the last), no thread is
/// inside them while they are written, and the function is at least as long
/// as the jump.
///
/// # Safety
/// `target` is the start of a function in mapped code, at least five bytes
/// long, whose first bytes are `entry`; `hook` has the function's signature
/// and does all the function did that its callers rely on, and lives as long
/// as the process; no thread is executing those bytes (replacements go in
/// before the title runs).
pub unsafe fn replace(target: usize, entry: &[u8], hook: usize) -> Result<(), DetourError> {
    let len = entry.len();
    if !(5..=MAX_DISPLACED).contains(&len) {
        return Err(DetourError::Length(len));
    }
    // SAFETY: mapped code, by contract.
    if unsafe { std::slice::from_raw_parts(target as *const u8, len) } != entry {
        return Err(DetourError::OtherCode(target));
    }
    let jump = reach(target, hook)?;
    // SAFETY: the function's first bytes, by contract, made writable for the
    // jump and given their protection back.
    unsafe {
        let mut old = 0u32;
        if VirtualProtect(target as *const _, len, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err(DetourError::Protect(target));
        }
        let bytes = std::slice::from_raw_parts_mut(target as *mut u8, len);
        bytes[0] = 0xE9;
        bytes[1..5].copy_from_slice(&jump.to_le_bytes());
        bytes[5..].fill(0xCC);
        VirtualProtect(target as *const _, len, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), target as *const _, len);
    }
    tracing::trace!(
        target = format_args!("{target:#x}"),
        hook = format_args!("{hook:#x}"),
        "replacement: placed"
    );
    Ok(())
}

/// Whether a function begins with a jump to somewhere else: another
/// program's hook (a mod's, an overlay's). None of the title's begins so.
fn hooked(begins: &[u8]) -> bool {
    matches!(begins, [0xE9, ..] | [0xFF, 0x25, ..] | [0x48, 0xB8, ..])
}

/// Whether another program's hook stands where a function should begin with
/// `entry`, so that [`take`] would have it go.
///
/// # Safety
/// As many bytes as `entry` has, and 16, are mapped at `target`.
pub unsafe fn hooked_at(target: usize, entry: &[u8]) -> bool {
    // SAFETY: by contract.
    let (is, begins) = unsafe { (std::slice::from_raw_parts(target as *const u8, entry.len()), (target as *const [u8; 16]).read_unaligned()) };
    is != entry && hooked(&begins)
}

/// [`replace`], for a hook that needs nothing of what was there: another
/// program's hook that was there first goes, and what the function began
/// with then comes back, for the log. Any other code is refused as there,
/// and the error says how it begins.
///
/// # Safety
/// As for [`replace`]; 16 bytes are mapped there.
pub unsafe fn take(target: usize, entry: &[u8], hook: usize) -> Result<Option<[u8; 16]>, String> {
    // SAFETY: the function's beginning, in mapped code.
    let is: [u8; 16] = unsafe { (target as *const [u8; 16]).read_unaligned() };
    // SAFETY: as above, as long as `entry`.
    let theirs = unsafe { hooked_at(target, entry) };
    // SAFETY: as above.
    let begins = if theirs { unsafe { std::slice::from_raw_parts(target as *const u8, entry.len()) }.to_vec() } else { entry.to_vec() };
    // SAFETY: as this function's contract; none of the title runs yet, so nobody is in the hook that goes.
    unsafe { replace(target, &begins, hook) }.map_err(|e| format!("{e} (it begins {is:02x?})"))?;
    Ok(theirs.then_some(is))
}

/// Makes the call at `target` (the five bytes `old`: `E8` and a 32-bit
/// displacement) call `hook` in place of the function it named; the
/// arguments and the return are the instruction's own, so `hook` has the
/// signature of the function it stands in for at this one site. On an error
/// the code is as it was.
///
/// # Safety
/// `target` is a direct call in mapped code whose bytes are `old`; `hook`
/// may be called there and lives as long as the process; no thread is
/// executing those bytes (they go in before the title runs).
pub unsafe fn call_site(target: usize, old: &[u8; 5], hook: usize) -> Result<(), DetourError> {
    // SAFETY: this function's contract.
    unsafe { retarget(target, old, 0xE8, hook) }
}

/// Makes the direct jump at `target` (the five bytes `old`: `E9` and a
/// 32-bit displacement) go to `hook`. It is for a tail jump: `hook` has the
/// signature of the function it went to and returns to that one's caller.
/// On an error the code is as it was.
///
/// # Safety
/// `target` is such a jump in mapped code, to a function's entry with
/// nothing of the jumping function left on the stack; `hook` may run there
/// and lives as long as the process; no thread is executing those bytes
/// (they go in before the title runs).
pub unsafe fn jmp_site(target: usize, old: &[u8; 5], hook: usize) -> Result<(), DetourError> {
    // SAFETY: this function's contract.
    unsafe { retarget(target, old, 0xE9, hook) }
}

/// Has the five-byte branch `old` at `target`, which must begin with
/// `opcode`, reach `hook`.
///
/// # Safety
/// As [`call_site`] or [`jmp_site`], by the opcode.
unsafe fn retarget(target: usize, old: &[u8; 5], opcode: u8, hook: usize) -> Result<(), DetourError> {
    if old[0] != opcode {
        return Err(DetourError::OtherCode(target));
    }
    // SAFETY: mapped code, by contract.
    if unsafe { std::slice::from_raw_parts(target as *const u8, 5) } != old {
        return Err(DetourError::OtherCode(target));
    }
    let to = reach(target, hook)?;
    let mut new = [opcode; 5];
    new[1..].copy_from_slice(&to.to_le_bytes());
    // SAFETY: as this function's contract.
    unsafe { patch(target, old, &new) }
}

/// Makes the conditional jump `old` (`0F 8x` and a 32-bit displacement, six
/// bytes) at `target` go to `hook` when it is taken. On an error the code is
/// as it was.
///
/// # Safety
/// `target` is that jump in mapped code; `hook` goes on from there with the
/// registers and the stack as they are, and lives as long as the process; no
/// thread is executing those bytes (they go in before the title runs).
pub unsafe fn jump_site(target: usize, old: &[u8; 6], hook: usize) -> Result<(), DetourError> {
    if old[0] != 0x0F || old[1] & 0xF0 != 0x80 {
        return Err(DetourError::OtherCode(target));
    }
    // SAFETY: mapped code, by contract.
    if unsafe { std::slice::from_raw_parts(target as *const u8, 6) } != old {
        return Err(DetourError::OtherCode(target));
    }
    // The displacement counts from the end of the six bytes, as `reach`'s
    // does from the end of five at `target + 1`.
    let to = reach(target + 1, hook)?;
    let mut new = *old;
    new[2..].copy_from_slice(&to.to_le_bytes());
    // SAFETY: as this function's contract.
    unsafe { patch(target, old, &new) }
}

/// `len` zeroed, writable bytes of ours that a 32-bit displacement in code
/// near `target` reaches, for a table of the title's moved out of its
/// image ([`patch`] then aims the instructions that address it). Never
/// freed.
pub fn near_data(target: usize, len: usize) -> Result<usize, DetourError> {
    crate::tls::near_block(target, 0, len).map(|p| p as usize).map_err(|_| DetourError::NoRoom(target))
}

/// Writes `new` over the bytes `old` of title code at `target` (whole
/// instructions of the same length). On an error the code is as it was.
///
/// # Safety
/// `target` is mapped code whose bytes `old` are whole instructions, and
/// `new` is code that may stand there; no thread is executing those bytes
/// (patches go in before the title runs).
pub unsafe fn patch(target: usize, old: &[u8], new: &[u8]) -> Result<(), DetourError> {
    let len = old.len();
    if len == 0 || new.len() != len {
        return Err(DetourError::Length(new.len()));
    }
    // SAFETY: mapped code, by contract; made writable for the write and
    // given its protection back.
    unsafe {
        if std::slice::from_raw_parts(target as *const u8, len) != old {
            return Err(DetourError::OtherCode(target));
        }
        let mut before = 0u32;
        if VirtualProtect(target as *const _, len, PAGE_EXECUTE_READWRITE, &mut before) == 0 {
            return Err(DetourError::Protect(target));
        }
        std::ptr::copy_nonoverlapping(new.as_ptr(), target as *mut u8, len);
        VirtualProtect(target as *const _, len, before, &mut before);
        FlushInstructionCache(GetCurrentProcess(), target as *const _, len);
    }
    Ok(())
}

/// The same for one instruction inside eight bytes on their own size, which
/// are written at once: threads may run it meanwhile, and run the old one
/// or the new one.
///
/// # Safety
/// As [`patch`], but that the title may run. Nobody else writes into those
/// eight bytes.
pub unsafe fn swap(target: usize, old: &[u8], new: &[u8]) -> Result<(), DetourError> {
    let (at, first) = (target & !7, target % 8);
    if old.is_empty() || new.len() != old.len() || first + old.len() > 8 {
        return Err(DetourError::Length(new.len()));
    }
    // SAFETY: mapped code, by contract, which stays executable throughout.
    unsafe {
        let whole = &*(at as *const std::sync::atomic::AtomicU64);
        let mut bytes = whole.load(std::sync::atomic::Ordering::Acquire).to_le_bytes();
        if bytes[first..first + old.len()] != *old {
            return Err(DetourError::OtherCode(target));
        }
        bytes[first..first + new.len()].copy_from_slice(new);
        let mut before = 0u32;
        if VirtualProtect(at as *const _, 8, PAGE_EXECUTE_READWRITE, &mut before) == 0 {
            return Err(DetourError::Protect(target));
        }
        whole.store(u64::from_le_bytes(bytes), std::sync::atomic::Ordering::Release);
        VirtualProtect(at as *const _, 8, before, &mut before);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, 8);
    }
    Ok(())
}

/// Puts `stub` (position-independent code that ends in `ret` and leaves
/// every register the title's code at `target` still needs) in a page of
/// ours near `target` and writes a call to it over the instructions `old`
/// there (whole instructions, five bytes or more; what is left of them
/// becomes no-ops). The stub does what `old` did, and more. On an error the
/// code is as it was.
///
/// # Safety
/// `target` is mapped code whose bytes `old` are whole instructions that no
/// branch enters but at their first; `stub` may run in their place; no
/// thread is executing those bytes (stubs go in before the title runs).
pub unsafe fn call_stub(target: usize, old: &[u8], stub: &[u8]) -> Result<(), DetourError> {
    if !(5..=MAX_DISPLACED).contains(&old.len()) {
        return Err(DetourError::Length(old.len()));
    }
    if stub.len() > SLOT {
        return Err(DetourError::Length(stub.len()));
    }
    let at = {
        let mut pages = PAGES.lock().unwrap_or_else(|e| e.into_inner());
        let serves = |&(page, used): &(usize, usize)| page.abs_diff(target) <= REACH && used + SLOT <= PAGE;
        let index = match pages.iter().position(serves) {
            Some(index) => index,
            None => {
                let page = crate::tls::near(target, 0).map_err(|_| DetourError::NoRoom(target))?;
                pages.push((page as usize, 0));
                pages.len() - 1
            }
        };
        let (page, used) = pages[index];
        // SAFETY: our page, executable whenever code in it can run.
        unsafe {
            let mut was = 0u32;
            if VirtualProtect(page as *const _, PAGE, PAGE_EXECUTE_READWRITE, &mut was) == 0 {
                return Err(DetourError::Protect(page));
            }
            std::ptr::copy_nonoverlapping(stub.as_ptr(), (page + used) as *mut u8, stub.len());
            VirtualProtect(page as *const _, PAGE, PAGE_EXECUTE_READ, &mut was);
            FlushInstructionCache(GetCurrentProcess(), (page + used) as *const _, stub.len());
        }
        pages[index].1 = used + SLOT;
        page + used
    };
    let to = i32::try_from(at as i64 - (target + 5) as i64).map_err(|_| DetourError::Reach(at))?;
    let mut new = vec![0x90u8; old.len()];
    new[0] = 0xE8;
    new[1..5].copy_from_slice(&to.to_le_bytes());
    // SAFETY: as this function's contract.
    unsafe { patch(target, old, &new) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mod's hook that was there first gives way; other code is refused, and said.
    #[test]
    fn a_hook_that_was_there_first_gives_way() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, VirtualAlloc};
        extern "system" fn ours() -> u32 {
            7
        }
        // SAFETY: a page of our own, which stays.
        let page = unsafe { VirtualAlloc(std::ptr::null(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as usize;
        assert_ne!(page, 0);
        // mov eax, 5; ret
        let entry = [0xB8, 5, 0, 0, 0, 0xC3];
        let took = |begins: &[u8]| {
            // SAFETY: the page has room for it, and nobody runs it meanwhile.
            unsafe {
                std::ptr::write_bytes(page as *mut u8, 0xCC, 32);
                std::ptr::copy_nonoverlapping(begins.as_ptr(), page as *mut u8, begins.len());
                take(page, &entry, ours as *const () as usize)
            }
        };
        // SAFETY: the function that is there by then.
        let run = || unsafe { std::mem::transmute::<usize, extern "system" fn() -> u32>(page)() };
        assert_eq!((took(&entry), run()), (Ok(None), 7));
        for hook in [&[0xE9, 1, 2, 3, 4, 0x90][..], &[0xFF, 0x25, 0, 0, 0, 0], &[0x48, 0xB8, 1, 2, 3, 4]] {
            let was = took(hook).unwrap().unwrap();
            assert_eq!((&was[..6], run()), (hook, 7));
        }
        let why = took(&[0xB8, 6, 0, 0, 0, 0xC3]).unwrap_err();
        assert!(why.contains("is not the code") && why.contains("(it begins [b8, 06, 00"), "{why}");
    }

    /// One instruction is changed over and over while another thread runs it: it answers as the old one or the new one.
    #[test]
    fn an_instruction_is_swapped_while_it_runs() {
        use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, VirtualAlloc};
        // nop; mov eax, 5; ret
        let code = [0x90, 0xB8, 5, 0, 0, 0, 0xC3];
        // SAFETY: a page of our own, which stays.
        let page = unsafe { VirtualAlloc(std::ptr::null(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as usize;
        assert_ne!(page, 0);
        // SAFETY: it has room for them.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), page as *mut u8, code.len()) };
        // SAFETY: the function just written.
        let run: extern "system" fn() -> u32 = unsafe { std::mem::transmute(page) };
        let (five, seven) = ([0xB8, 5, 0, 0, 0], [0xB8, 7, 0, 0, 0]);
        let done = AtomicBool::new(false);
        std::thread::scope(|s| {
            let runs = s.spawn(|| {
                while !done.load(Relaxed) {
                    assert!(matches!(run(), 5 | 7));
                }
            });
            for _ in 0..500 {
                // SAFETY: one whole instruction, within eight bytes.
                unsafe {
                    swap(page + 1, &five, &seven).unwrap();
                    swap(page + 1, &seven, &five).unwrap();
                }
            }
            done.store(true, Relaxed);
            runs.join().unwrap();
        });
        assert_eq!(run(), 5);
        // SAFETY: neither writes: other bytes, and out of the eight.
        unsafe {
            assert!(matches!(swap(page + 1, &seven, &five), Err(DetourError::OtherCode(_))));
            assert!(matches!(swap(page + 4, &five, &seven), Err(DetourError::Length(_))));
        }
    }
}
