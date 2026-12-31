//! The driver's own memory stays on the card (`docs/PC_RENDER.md`, "Scratch memory").
//!
//! A program with more values than the card has registers keeps the rest in scratch memory. AMD's driver makes that for each queue, some 280 MiB on an
//! RX 7800 XT, and Direct3D has no call that says what it counts: to Windows it counts least of all, so on a full card it is moved out first. The programs
//! that use it are 20 to 40 times slower then, and it stays outside for minutes. The driver asks for it through the runtime, in this process, with a call
//! of Windows' that any program may make, and another such call says what counts how much. So the runtime's way to the first leads through here.
use std::ffi::c_void;
use std::sync::Once;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};

use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_PROTECTION_FLAGS, PAGE_READONLY, PAGE_READWRITE, VirtualProtect, VirtualQuery};
use windows::core::{s, w};

/// `D3DKMT_CREATEALLOCATION`.
#[repr(C)]
struct Asked {
    device: u32,
    resource: u32,
    share: u32,
    runtimes: *const c_void,
    runtimes_size: u32,
    drivers: *const c_void,
    drivers_size: u32,
    count: u32,
    each: *const Each,
    flags: u32,
    handle: *const c_void,
}

/// `D3DDDI_ALLOCATIONINFO2`.
#[repr(C)]
struct Each {
    allocation: u32,
    section: *const c_void,
    drivers: *const c_void,
    drivers_size: u32,
    screen: u32,
    flags: u32,
    address: u64,
    priority: usize,
    reserved: [usize; 5],
}

/// `D3DKMT_SETALLOCATIONPRIORITY`.
#[repr(C)]
struct Counts {
    device: u32,
    resource: u32,
    allocations: *const u32,
    count: u32,
    priorities: *const u32,
}

type Ask = unsafe extern "system" fn(*mut Asked) -> i32;
type Say = unsafe extern "system" fn(*const Counts) -> i32;

/// `D3DDDI_ALLOCATIONPRIORITY_MAXIMUM`.
const HIGHEST: u32 = 0xc800_0000;
/// `CreateResource`: what a program asked Direct3D for has it, what the driver makes for itself does not.
const RESOURCE: u32 = 1;
/// More than this in one call is none of what is meant here.
const MOST: usize = 16;

static ASK: AtomicUsize = AtomicUsize::new(0);
static SAY: AtomicUsize = AtomicUsize::new(0);
/// Pieces that were given the highest rank, and those Windows refused it.
static GIVEN: AtomicU32 = AtomicU32::new(0);
static REFUSED: AtomicU32 = AtomicU32::new(0);

/// For the log: how many pieces of the driver's own there are that stay.
pub(super) fn line() -> String {
    format!("{} pieces of the driver's own stay on the card, {} refused", GIVEN.load(Relaxed), REFUSED.load(Relaxed))
}

/// The driver's own pieces of an answered call. (Nothing of ours, and nothing that belongs to a resource.)
fn own(asked: &Asked) -> Vec<u32> {
    let count = asked.count as usize;
    if asked.flags & RESOURCE != 0 || asked.resource != 0 || asked.each.is_null() || count == 0 || count > MOST {
        return Vec::new();
    }
    // SAFETY: the call was answered: so many pieces are there.
    let each = unsafe { std::slice::from_raw_parts(asked.each, count) };
    each.iter().map(|e| e.allocation).filter(|&a| a != 0).collect()
}

unsafe extern "system" fn asked(what: *mut Asked) -> i32 {
    // SAFETY: Windows' own function, kept before this one took its place; the caller's structure goes on as it is.
    let answer = unsafe { std::mem::transmute::<usize, Ask>(ASK.load(Relaxed))(what) };
    if answer >= 0 && !what.is_null() {
        // SAFETY: the caller's structure, answered.
        let what = unsafe { &*what };
        let own = own(what);
        if !own.is_empty() {
            let highest = [HIGHEST; MOST];
            let counts = Counts { device: what.device, resource: 0, allocations: own.as_ptr(), count: own.len() as u32, priorities: highest.as_ptr() };
            // SAFETY: Windows' function; both lists live for the call. (If it fails the memory counts as before.)
            let said = unsafe { std::mem::transmute::<usize, Say>(SAY.load(Relaxed))(&counts) };
            (if said >= 0 { &GIVEN } else { &REFUSED }).fetch_add(own.len() as u32, Relaxed);
        }
    }
    answer
}

/// From here on what AMD's driver makes for itself has the highest rank. The device is there, its queues are not. (`CLANCY_NATIVE_DRIVERS_OWN=0`: it counts as
/// Windows has it.)
pub(super) fn stays() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if std::env::var("CLANCY_NATIVE_DRIVERS_OWN").is_ok_and(|v| v.trim() == "0") || crate::panels::on_wine() {
            return;
        }
        let places = lead_through();
        tracing::info!("PC renderer: what the driver makes for itself is to stay on the card: {places} ways of the runtime's lead through here");
    });
}

/// How many places of the runtime's had the address of Windows' function and have ours now.
fn lead_through() -> usize {
    // SAFETY: modules that stay for good; what is read is mapped, and what is written is the runtime's table of the addresses of others' functions.
    unsafe {
        let Ok(core) = GetModuleHandleW(w!("D3D12Core.dll")) else { return 0 };
        let of = |module, name| GetModuleHandleW(module).ok().and_then(|m| GetProcAddress(m, name)).map(|f| f as usize);
        let (Some(ask), Some(say)) = (of(w!("win32u.dll"), s!("NtGdiDdDDICreateAllocation")), of(w!("gdi32.dll"), s!("D3DKMTSetAllocationPriority"))) else { return 0 };
        ASK.store(ask, Relaxed);
        SAY.store(say, Relaxed);
        let (mut at, mut places) = (core.0 as usize, 0);
        loop {
            let mut part = MEMORY_BASIC_INFORMATION::default();
            if VirtualQuery(Some(at as *const c_void), &mut part, size_of_val(&part)) == 0 || part.AllocationBase != core.0 {
                return places;
            }
            at = part.BaseAddress as usize + part.RegionSize;
            if part.State != MEM_COMMIT || part.Protect != PAGE_READONLY && part.Protect != PAGE_READWRITE {
                continue;
            }
            for place in (part.BaseAddress as usize..at).step_by(size_of::<usize>()) {
                let place = place as *mut usize;
                let mut before = PAGE_PROTECTION_FLAGS::default();
                if place.read_volatile() == ask && VirtualProtect(place.cast(), size_of::<usize>(), PAGE_READWRITE, &mut before).is_ok() {
                    place.write_volatile(asked as *const () as usize);
                    let _ = VirtualProtect(place.cast(), size_of::<usize>(), before, &mut before);
                    places += 1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn each(allocation: u32) -> Each {
        Each { allocation, section: std::ptr::null(), drivers: std::ptr::null(), drivers_size: 0, screen: 0, flags: 0, address: 0, priority: 0, reserved: [0; 5] }
    }

    #[test]
    fn only_what_the_driver_makes_for_itself_is_meant() {
        assert_eq!((size_of::<Asked>(), size_of::<Each>(), size_of::<Counts>()), (72, 96, 32), "as Windows has them");
        assert_eq!((std::mem::offset_of!(Asked, each), std::mem::offset_of!(Asked, flags), std::mem::offset_of!(Counts, priorities)), (48, 56, 24));
        let pieces = [each(0x4000_0040), each(0x4000_0080), each(0)];
        let call = |flags, resource, count| {
            own(&Asked {
                device: 1,
                resource,
                share: 0,
                runtimes: std::ptr::null(),
                runtimes_size: 0,
                drivers: std::ptr::null(),
                drivers_size: 0,
                count,
                each: pieces.as_ptr(),
                flags,
                handle: std::ptr::null(),
            })
        };
        assert_eq!(call(0, 0, 3), [0x4000_0040, 0x4000_0080]);
        assert_eq!(call(0x4000, 0, 1), [0x4000_0040]);
        assert!(call(0x4001, 0, 3).is_empty(), "a resource of ours");
        assert!(call(0, 7, 3).is_empty(), "a part of a resource");
        assert!(call(0, 0, 0).is_empty());
    }
}
