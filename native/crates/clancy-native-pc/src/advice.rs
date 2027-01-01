//! What the start says about the PC (Clancy's "Start-up advice", `advisor.rs`): only what costs frames or ends the game, and only what the player can
//! change. Nothing is changed here.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use clancy_native_core::i18n;
use windows_sys::Win32::System::SystemInformation::{GetSystemFirmwareTable, RSMB};

/// The driver keeps little room for programs, and did not let us ask for more.
static LITTLE_ROOM: AtomicBool = AtomicBool::new(false);

/// The driver's profile for this program.
static PROFILE: OnceLock<String> = OnceLock::new();

pub(crate) fn driver_profile(name: String) {
    let _ = PROFILE.set(name);
}

/// The notice names the profile the driver goes by: a player who set the value may have done so in another one. (How much there is stands in the log.)
fn little_room(profile: Option<&str>) -> String {
    match profile {
        Some(name) => i18n::format("notice.driver.room_in", &[&name.chars().take(32).collect::<String>()]),
        None => i18n::text("notice.driver.room").to_owned(),
    }
}

pub(crate) fn driver_keeps_little_room() {
    LITTLE_ROOM.store(true, Relaxed);
}

/// Windows does not let the game read the driver's profiles.
static CLOSED: AtomicBool = AtomicBool::new(false);

pub(crate) fn driver_profiles_closed() {
    CLOSED.store(true, Relaxed);
}

/// The driver is told to keep none of the programs it compiled on disk: every start takes minutes longer, and the game stutters.
static NO_FILES: AtomicBool = AtomicBool::new(false);

pub(crate) fn driver_keeps_no_files() {
    NO_FILES.store(true, Relaxed);
}

/// Once, when everything is in place.
pub(crate) fn begins() {
    if !crate::rows::advice() {
        return;
    }
    if LITTLE_ROOM.load(Relaxed) {
        crate::panels::warning_notice(i18n::text("notice.driver.title"), little_room(PROFILE.get().map(String::as_str)));
    }
    if CLOSED.load(Relaxed) {
        crate::panels::warning_notice(i18n::text("notice.driver.title"), i18n::text("notice.driver.closed"));
    }
    if NO_FILES.load(Relaxed) {
        crate::panels::warning_notice(i18n::text("notice.driver.title"), i18n::text("notice.driver.no_files"));
    }
    if let Some((runs, made_for)) = slow_memory() {
        crate::panels::warning_notice(i18n::text("notice.memory.title"), i18n::format("notice.memory.slow", &[&runs, &made_for]));
    }
}

/// The PC's memory is slower than it is made for: what it runs at, and what it is made for (million transfers a second).
pub(crate) fn slow_memory() -> Option<(u16, u16)> {
    static SAID: OnceLock<Option<(u16, u16)>> = OnceLock::new();
    *SAID.get_or_init(|| {
        // SAFETY: a question that writes no more than there is room for.
        let size = unsafe { GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0) } as usize;
        let mut table = vec![0; size.min(4 << 20)];
        // SAFETY: as above.
        let size = unsafe { GetSystemFirmwareTable(RSMB, 0, table.as_mut_ptr(), table.len() as u32) } as usize;
        // (Eight bytes about the table come first.)
        slower(table.get(8..size.min(table.len()))?)
    })
}

/// The slowest stick that runs clearly below what it is made for. (System Management BIOS, structures of kind 17.)
fn slower(table: &[u8]) -> Option<(u16, u16)> {
    const STICK: u8 = 17;
    let (mut rest, mut slowest) = (table, None::<(u16, u16)>);
    while let [kind, len, ..] = *rest {
        let len = usize::from(len);
        if len < 4 || len > rest.len() {
            break;
        }
        let word = |at: usize| u16::from_le_bytes([rest[at], rest[at + 1]]);
        if kind == STICK && len >= 0x22 {
            let (size, made_for, runs) = (word(0x0c), word(0x15), word(0x20));
            // (Nought: an empty place; all ones: not known.)
            let known = size != 0 && size != 0xffff && (2400..20000).contains(&made_for) && runs >= 1600;
            if known && runs.saturating_add(200) < made_for && slowest.is_none_or(|(least, _)| runs < least) {
                slowest = Some((runs, made_for));
            }
        }
        // Its texts follow, and two noughts.
        let Some(end) = rest[len..].windows(2).position(|two| two == [0, 0]) else { break };
        rest = &rest[len + end + 2..];
    }
    slowest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stick(size: u16, made_for: u16, runs: u16, texts: &[u8]) -> Vec<u8> {
        let mut s = vec![0; 0x28];
        (s[0], s[1]) = (17, 0x28);
        for (at, value) in [(0x0c, size), (0x15, made_for), (0x20, runs)] {
            s[at..at + 2].copy_from_slice(&u16::to_le_bytes(value));
        }
        [&s, texts, &[0, 0]].concat()
    }

    #[test]
    fn little_room_names_the_profile_the_driver_goes_by() {
        let little_room = |profile: Option<&str>| i18n::in_english(|| little_room(profile));
        assert_eq!(little_room(Some("Some game")), "Its room for shaders in the profile \"Some game\" is small. Start the game as administrator once.");
        assert!(little_room(Some(&"x".repeat(2000))).len() < 120);
        assert_eq!(little_room(None), "Its room for shaders is small. Start the game as administrator once.");
    }

    #[test]
    fn the_slowest_stick_that_could_be_faster_is_named() {
        let bios = [&[0, 5, 0, 0, 9][..], b"maker\0one", &[0, 0]].concat();
        let all = [bios.clone(), stick(16384, 6000, 4800, b"A1"), stick(16384, 6000, 3600, b""), stick(0, 6000, 1600, b"")].concat();
        assert_eq!(slower(&all), Some((3600, 6000)));
        assert_eq!(slower(&[bios, stick(16384, 3200, 3200, b"A1"), stick(0xffff, 6000, 3200, b"")].concat()), None);
        assert_eq!((slower(&all[..20]), slower(&[17, 2])), (None, None));
    }
}
