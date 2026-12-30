//! The places in the game's program: which of its functions ours stand in for, and what of the engine's own is used from here.
//!
//! All of it is of one build of the program. Each place is given with its address in the program and the bytes that must be there.
use std::sync::atomic::{AtomicUsize, Ordering::*};

use crate::{endpoint, memory, opus, reverb, xma};

struct Place {
    rva: usize,
    entry: &'static [u8],
    ours: usize,
}

macro_rules! places {
    ($($rva:literal [$($byte:literal)+] $ours:path;)+) => {
        fn places() -> Vec<Place> {
            vec![$(Place { rva: $rva, entry: &[$($byte),+], ours: $ours as *const () as usize },)+]
        }
    };
}

places! {
    // The memory for waves: given out and taken back.
    0x43A_6110 [0x48 0x83 0xEC 0x28 0x89 0xD0] memory::give;
    0x43A_EA10 [0xE9 0x9B 0x17 0xB9 0x01] memory::take_back;

    // The decoder of waves: begun and ended with the mixer; an object's next wave, its update, a wave's number given back.
    0x43A_EC40 [0x41 0x57 0x41 0x56 0x56 0x57 0x53 0x48 0x83 0xEC 0x40] xma::begin;
    0x43A_E840 [0x56 0x48 0x83 0xEC 0x20] xma::end;
    0x007_85D0 [0x41 0x57 0x41 0x56 0x41 0x55 0x41 0x54] xma::queue;
    0x007_8120 [0x41 0x57 0x41 0x56 0x41 0x55 0x41 0x54] xma::update;
    0x009_25E0 [0x56 0x57 0x48 0x83 0xEC 0x38] xma::give_back;

    // Opus: begun and ended with the mixer; a stream begun, begun anew and ended; its next packet; the results of all.
    0x43A_EE50 [0x48 0x83 0xEC 0x28 0x48 0x8D 0x0D 0x35 0xAA 0x73 0x05] opus::begin;
    0x43A_E920 [0x48 0x83 0xEC 0x28 0x48 0x8B 0x0D 0x35 0xA0 0x73 0x05] opus::end;
    0x4EE_9920 [0x56 0x57 0x48 0x83 0xEC 0x68] opus::begin_stream;
    0x004_8390 [0x56 0x48 0x83 0xEC 0x60] opus::reset_stream;
    0x4F2_0900 [0x56 0x48 0x83 0xEC 0x40] opus::end_stream;
    0x4F2_0AD0 [0x56 0x57 0x53 0x48 0x83 0xEC 0x60] opus::decode;
    0x4EA_A840 [0x41 0x56 0x56 0x57 0x53 0x48 0x83 0xEC 0x78] opus::results;

    // The reverb: begun and ended with the mixer; a room begun and ended; a block of its sound.
    0x5B5_2600 [0x48 0x83 0xEC 0x38 0x41 0x89 0xD0] reverb::begin;
    0x43A_EA00 [0xE9 0x1B 0x15 0xB9 0x01] reverb::end;
    0x11D_4750 [0x48 0x83 0xEC 0x28 0x4C 0x89 0xC0] reverb::begin_room;
    0x116_6020 [0xE9 0xEB 0x9E 0xDD 0x04] reverb::end_room;
    0x4E5_B200 [0x48 0x83 0xEC 0x28 0x48 0x89 0xC8] reverb::give_block;

    // Windows endpoint notifications: device state and default device changes.
    0x43A_D530 [0x48 0x83 0xEC 0x28 0x41 0x83 0xF8 0x08 0x77 0x17] endpoint::on_device_state;
    0x43A_D560 [0x48 0x83 0xEC 0x28 0x48 0x81 0xC1 0xE0 0x31 0xFC 0xFF] endpoint::on_default_device;
}

/// The one call that sets memory aside for the hardware. (Its function is an import's; the caller begins the whole mixer.)
const HEAP: (usize, [u8; 5]) = (0x43A_D933, [0xE8, 0x68, 0x28, 0xB9, 0x01]);
/// The function that begins to play through Windows; it stays, called by ours. Its first instructions.
const ENDPOINT: (usize, [u8; 12]) = (0x1E7_F580, [0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53]);
/// Mixing a step begins with the lock of the output and a look whether it plays. If not, the function left by a way out that does not give the
/// lock back, and whoever wanted it next waited for ever. The jump goes to the way out that does.
const UNLOCK: (usize, [u8; 6], [u8; 6]) = (0x526_7747, [0x0F, 0x84, 0xAE, 0x05, 0, 0], [0x0F, 0x84, 0x32, 0x05, 0, 0]);

/// All places with what must be there.
fn expected() -> Vec<(usize, &'static [u8])> {
    let mut all: Vec<_> = places().iter().map(|place| (place.rva, place.entry)).collect();
    all.extend([(HEAP.0, &HEAP.1[..]), (CHANGED.0, &CHANGED.1), (ENDPOINT.0, &ENDPOINT.1), (UNLOCK.0, &UNLOCK.1)]);
    all
}

/// Where the program begins, once the places are ours.
static BASE: AtomicUsize = AtomicUsize::new(0);

/// Compares all the places, then puts ours there: how many.
///
/// # Safety
/// `base` is where the program of this build is mapped, and nothing of it runs yet.
pub unsafe fn install(base: usize) -> Result<usize, String> {
    let expected = expected();
    for (rva, bytes) in &expected {
        // SAFETY: inside the program's code, by contract.
        if unsafe { std::slice::from_raw_parts((base + rva) as *const u8, bytes.len()) } != *bytes {
            return Err(format!("the sound: the game's program is another at +{rva:x}"));
        }
    }
    BASE.store(base, Release);
    let failed = |rva: usize| move |e: clancy_native_loader::DetourError| format!("the sound at +{rva:x}: {e}");
    for Place { rva, entry, ours } in places() {
        // SAFETY: a function of the program's, and ours has its signature; nothing of the program runs.
        unsafe { clancy_native_loader::replace(base + rva, entry, ours) }.map_err(failed(rva))?;
    }
    // SAFETY: as above; the displaced instructions are whole and none has an address in it.
    unsafe {
        clancy_native_loader::call_site(base + HEAP.0, &HEAP.1, memory::heap as *const () as usize).map_err(failed(HEAP.0))?;
        clancy_native_loader::detour(base + ENDPOINT.0, &ENDPOINT.1, &[], endpoint::begin as *const () as usize, &endpoint::ENGINES)
            .map_err(failed(ENDPOINT.0))?;
        clancy_native_loader::patch(base + UNLOCK.0, &UNLOCK.1, &UNLOCK.2).map_err(failed(UNLOCK.0))?;
    }
    Ok(expected.len())
}

/// Where something of the program is.
fn at(rva: usize) -> usize {
    BASE.load(Acquire) + rva
}

/// The engine's function that writes into its rings of samples.
pub fn write_ring() -> xma::WriteRing {
    // SAFETY: the function at this place, with this signature; ours are called only where the program runs.
    unsafe { std::mem::transmute::<usize, xma::WriteRing>(at(0x4E6_4F00)) }
}

/// The engine's table of streams, with the functions that change it.
pub fn streams() -> opus::Table {
    // SAFETY: as above.
    unsafe {
        opus::Table {
            entries: at(0x9AE_8C90) as *mut opus::Entry,
            memory: at(0x9AE_98A8) as *mut *mut u8,
            connected: at(0x9AE_8960) as *mut usize,
            object: std::mem::transmute::<usize, opus::BeginObject>(at(0x4EE_99E0)),
            take: std::mem::transmute::<usize, opus::Take>(at(0x4EE_9990)),
            set: std::mem::transmute::<usize, opus::Set>(at(0x4EA_A940)),
            free_slot: std::mem::transmute::<usize, opus::Free>(at(0x4E6_4EB0)),
            free: std::mem::transmute::<usize, opus::Free>(at(0x4EA_A970)),
        }
    }
}

/// The engine's function for that sets a flag if it is not about to begin an output already. (Its first instruction reads another flag.)
const CHANGED: (usize, [u8; 6]) = (0x43A_D600, [0x8A, 0x81, 0xBB, 0xCE, 0x03, 0x00]);
/// Where the part the output belongs to is in the engine's object for sound. (The instruction that hands it over to [`ENDPOINT`].)
const PART: usize = 0x3_CED0;
/// Where the `IMMNotificationClient` listener sub-object sits inside the engine's object for sound.
const LISTENER: usize = 0x3_CE20;
#[cfg(test)]
const HANDS_OVER: (usize, [u8; 3]) = (0x5C5_9562, [0x48, 0x8D, 0x8E]);

/// Tells the engine what Windows tells it when another output is there or has become the usual one: it gives up the one it has, and its own thread
/// begins anew until one plays. `object`: what the function that begins an output is called with; it is a part of the engine's object for sound.
pub fn outputs_changed(object: usize) {
    // SAFETY: the engine's function, which Windows' own thread for such messages calls too, and its own object: that is never freed.
    unsafe { std::mem::transmute::<usize, extern "system" fn(usize)>(at(CHANGED.0))(object - PART) };
}

/// Forwards a filtered `IMMNotificationClient` callback to the engine's output-changed handler.
pub fn notify_output_changed(listener: usize) {
    if listener == 0 || BASE.load(Acquire) == 0 {
        return;
    }
    // SAFETY: `listener` is the notification client sub-object within the engine's sound object, which lives for the session.
    unsafe { std::mem::transmute::<usize, extern "system" fn(usize)>(at(CHANGED.0))(listener.wrapping_sub(LISTENER)) };
}

/// Which layout of loudspeakers the engine mixes for: a number of its own.
pub fn layout() -> u32 {
    // SAFETY: a number in the engine's data, read only where the program runs.
    unsafe { (at(0x9AB_3C78) as *const u32).read_volatile() }
}

/// The engine's switch for plain stereo in place of the rich formats.
pub fn stereo_switch() -> *mut u8 {
    at(0x9AE_A534) as *mut u8
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn every_place_is_there_once() {
        let all = expected();
        assert_eq!(all.iter().map(|place| place.0).collect::<BTreeSet<_>>().len(), all.len());
        assert!(places().iter().all(|place| (5..=19).contains(&place.entry.len()) && place.ours != 0));
    }

    #[test]
    fn a_program_that_differs_anywhere_is_left_as_it_is() {
        // All there but for the last place.
        let mut program = vec![0u8; 0x5B6_0000];
        let expected = expected();
        for (rva, bytes) in &expected[..expected.len() - 1] {
            program[*rva..][..bytes.len()].copy_from_slice(bytes);
        }
        // SAFETY: it is compared and refused.
        let error = unsafe { install(program.as_ptr() as usize) }.unwrap_err();
        assert!(error.contains("+5267747"), "{error}");
        assert!(expected[..expected.len() - 1].iter().all(|(rva, bytes)| program[*rva..][..bytes.len()] == **bytes));
    }

    #[test]
    fn every_place_of_the_right_program_becomes_ours() {
        use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
        // Room for a program as large as the game's; only the pages that are used cost anything. It stays, as a program does.
        // SAFETY: a new block at a place of the system's choice.
        let base = unsafe { VirtualAlloc(None, 0x9AF_0000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as usize;
        assert_ne!(base, 0);
        let expected = expected();
        // SAFETY: inside the block, which nothing else knows.
        unsafe {
            for (rva, bytes) in &expected {
                ((base + rva) as *mut u8).copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            }
            assert_eq!(install(base), Ok(expected.len()));
            let at = |rva: usize| std::slice::from_raw_parts((base + rva) as *const u8, 6);
            assert!(places().iter().all(|place| at(place.rva)[0] == 0xE9), "a jump at each");
            assert!(at(HEAP.0)[0] == 0xE8 && at(HEAP.0)[1..5] != HEAP.1[1..]);
            assert!(at(ENDPOINT.0)[0] == 0xE9 && endpoint::ENGINES.load(Relaxed) != 0);
            assert_eq!(at(UNLOCK.0), UNLOCK.2);
            // They lead to ours: memory asked for where the engine asks for it.
            let give = std::mem::transmute::<usize, unsafe extern "system" fn(*mut *mut u8, u32, u32) -> i32>(base + 0x43A_6110);
            let mut memory = std::ptr::null_mut();
            assert_eq!(give(&mut memory, 4096, 0), 0);
            assert!(!memory.is_null());
            let begin = std::mem::transmute::<usize, extern "system" fn() -> u8>(base + 0x43A_EE50);
            assert_eq!(begin(), 1);
            let table = streams();
            assert!(table.connected.read() != 0 && !table.memory.read().is_null());
            std::mem::transmute::<usize, extern "system" fn()>(base + 0x43A_E920)();
            assert_eq!(table.connected.read(), 0);
        }
    }

    /// `CLANCY_NATIVE_TEST_PROGRAM=<the game's exe>`: what must be there is there, the functions are functions, and the nineteen names are the program's.
    #[test]
    #[ignore = "needs the game's program"]
    fn the_places_are_the_programs() {
        let file = std::fs::read(std::env::var_os("CLANCY_NATIVE_TEST_PROGRAM").expect("CLANCY_NATIVE_TEST_PROGRAM")).unwrap();
        let info = clancy_native_pe::ImageInfo::parse(&file).unwrap();
        let at = |rva: usize| info.rva_to_file_offset(rva as u32).unwrap_or_else(|| panic!("+{rva:x} is not in the file")) as usize;
        for (rva, bytes) in expected() {
            assert_eq!(&file[at(rva)..][..bytes.len()], bytes, "+{rva:x}");
        }
        // Those we stand in for, and those of the engine's we call.
        let called = [0x4E6_4F00, 0x4EE_99E0, 0x4EE_9990, 0x4EA_A940, 0x4E6_4EB0, 0x4EA_A970];
        for rva in places().iter().map(|place| place.rva).chain([ENDPOINT.0]).chain(called) {
            assert!(matches!(file[at(rva) - 1], 0xCC | 0xC3), "+{rva:x} is no beginning");
        }
        assert_eq!(file[at(HANDS_OVER.0)..][..7], [&HANDS_OVER.1[..], &(PART as u32).to_le_bytes()].concat());
        // The call goes where the jump through the heap function's address is.
        let to = HEAP.0 + 5 + i32::from_le_bytes(HEAP.1[1..].try_into().unwrap()) as usize;
        assert_eq!(file[at(to)..][..2], [0xFF, 0x25]);
        let slot = to + 6 + i32::from_le_bytes(file[at(to) + 2..][..4].try_into().unwrap()) as usize;
        let mut names = BTreeSet::new();
        for library in &info.imports {
            for entry in &library.entries {
                if let clancy_native_pe::ImportSymbol::Name { name, .. } = &entry.symbol {
                    if entry.iat_slot_rva as usize == slot {
                        assert_eq!(name, "ApuCreateHeap");
                    }
                    names.insert((library.dll.to_lowercase(), name.clone()));
                }
            }
        }
        let ours: BTreeSet<_> = crate::imports().iter().map(|(dll, name, _)| (dll.to_lowercase(), name.to_string())).collect();
        assert!(ours.is_subset(&names), "{:?}", ours.difference(&names));
        let libraries: BTreeSet<_> = ours.iter().map(|name| name.0.clone()).collect();
        let theirs: BTreeSet<_> = names.into_iter().filter(|name| libraries.contains(&name.0)).collect();
        assert_eq!(ours, theirs, "the program wants more of these libraries");
        // Both ways out of the mixing function give the stack back; the new one before that has the lock's object ready for the last call.
        let way_out = |bytes: &[u8; 6]| &file[at(UNLOCK.0 + 6 + i32::from_le_bytes(bytes[2..].try_into().unwrap()) as usize)..];
        let stack = [0x48, 0x81, 0xC4, 0x68, 0x04, 0, 0];
        assert!(way_out(&UNLOCK.1).starts_with(&stack) && way_out(&UNLOCK.2).starts_with(&[0x48, 0x89, 0xF9]));
        assert!(way_out(&UNLOCK.2)[3..].starts_with(&stack));
    }
}
