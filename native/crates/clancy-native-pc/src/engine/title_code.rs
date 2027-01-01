//! What the modules that change the title's code share: their switches, and, for their tests, the title's program in the player's own copy.

/// Whether a switch leaves its change on: it does unless it says `0` or `off`.
pub(super) fn on_by_default(name: &str) -> bool {
    std::env::var(name).map_or(true, |v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off"))
}

/// The program of the player's own copy (`CLANCY_GAME_DIR`), which is only read; without one the test is skipped.
#[cfg(test)]
pub(super) fn player_copy() -> Option<Vec<u8>> {
    let folder = std::env::var_os("CLANCY_GAME_DIR").map(std::path::PathBuf::from);
    let file = folder.and_then(|folder| std::fs::read(folder.join("game_scarlett_master.exe")).ok());
    if file.is_none() {
        println!("SKIP: no copy of the game at CLANCY_GAME_DIR");
    }
    file
}

/// The `len` bytes at `rva` of the program `file`, by its table of sections.
#[cfg(test)]
pub(super) fn in_file(file: &[u8], rva: usize, len: usize) -> Option<&[u8]> {
    let word = |at: usize| Some(u32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?) as usize);
    let half = |at: usize| word(at).map(|w| w & 0xFFFF);
    let pe = word(0x3C)?;
    let sections = pe + 24 + half(pe + 20)?;
    (0..half(pe + 6)?).find_map(|n| {
        let at = sections + n * 40;
        let (start, size, from) = (word(at + 12)?, word(at + 16)?, word(at + 20)?);
        let inside = rva >= start && rva + len <= start + size;
        inside.then(|| file.get(from + rva - start..from + rva - start + len))?
    })
}
