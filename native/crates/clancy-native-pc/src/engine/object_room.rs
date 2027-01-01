//! More room for objects of the world that are there in full.
//!
//! What stands around in the world far away is a short entry only. Coming nearer it is made in full, in a pool of 1,500 the engine sets up once at the
//! start. Nobody asks whether a place is free: with none left the engine stops itself, at +0x515566b. A player's game ended so again and again near one
//! place of the map (1,500 of 1,500 in use), with more traffic and a longer draw distance than the engine's own. Why it fills there is not known.
//!
//! The pool has twice the places now. Whoever goes over it reads from the pool itself how many there are, and what the engine keeps beside it for each
//! place is made after that number, too. It takes 2.7 MiB more. The log says how many are in use, so that one can tell a crowd from a leak.
//!
//! A second pool ends the same way, at +0x3e425da: 40,000 entries of 16 bytes, one for each thing the engine has by its name while something names it.
//! Three players' games ended there with 40,000 of 40,000 in use, two of them with details drawn four times as far and more (of the third it is
//! not known). It has 60,000 now (0.3 MiB more); the table beside it is made after the pool's own number. Places have 16 bits.
//!
//! A third ends at +0x5248f91: 55,000 objects of 192 bytes that the engine's worker threads take. A player's game (16 GB of
//! memory, a card with 8) ended there after an hour and 24 minutes, with 55,000 of 55,000 in use and four workers at the empty pool at once. It has
//! 100,000 now (8.4 MiB more), and all who use it go by its own number. Whether they were many or never given back the log says from now on.
//!
//! A fourth ends at +0x3e42d40: the lists of files that something waits for are kept in pieces of up to four names, 48 bytes each, and there are 70,000 places
//! for them with the smaller console's settings and 104,000 with the larger one's. Two players' games ended there. It has 200,000 now (6 MiB more at the
//! most; a place has 18 bits). The lists themselves have a pool of 56,000, by a number of 16 bits, and that stays: the log says of both how many are in use.
//! If those of the lists only ever climb, lists are not given back, and more room puts the end off and does not take it away.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};

/// Where the engine asks its list of pools how many places this one has.
const AT: usize = 0x05BB_10E0;
const ASKS: [u8; 5] = [0xE8, 0x5B, 0xDE, 0x51, 0xFF]; // call +0x50cef40
/// How many there are now. (A handle has 17 bits for the place.)
const PLACES: u32 = 3000;

/// Where the engine asks for the second pool's, and how many there are now.
const NAMED_AT: usize = 0x05DC_1020;
const NAMED_ASKS: [u8; 5] = [0xE8, 0x1B, 0xDF, 0x30, 0xFF]; // call +0x50cef40
const NAMED_PLACES: u32 = 60_000;

/// Where the engine asks for the third pool's, and how many there are now. (A place has 17 bits, too.)
const TASKS_AT: usize = 0x05AB_B940;
const TASKS_ASKS: [u8; 5] = [0xE8, 0xFB, 0x35, 0x61, 0xFF]; // call +0x50cef40
const TASKS_PLACES: u32 = 100_000;

/// Where the engine asks for the fourth pool's, and how many there are now.
const PIECES_AT: usize = 0x01D4_B890;
const PIECES_ASKS: [u8; 5] = [0xE8, 0xAB, 0x36, 0x38, 0x03]; // call +0x50cef40
const PIECES_PLACES: u32 = 200_000;

/// Where the engine has the pools' addresses, and in a pool: how many places there are, and how many are in use.
const POOL: usize = 0x098F_1478;
const NAMED_POOL: usize = 0x098D_26A0;
const TASKS_POOL: usize = 0x098F_14D0;
const PIECES_POOL: usize = 0x098C_C210;
const LISTS_POOL: usize = 0x098C_C208;
const COUNT: usize = 0xC;
const USED: usize = 0x10;

static BASE: AtomicUsize = AtomicUsize::new(0);
/// The most in use at the start of a frame since the last line, and in all.
static MOST: AtomicU32 = AtomicU32::new(0);
static EVER: AtomicU32 = AtomicU32::new(0);
/// Of the second pool, in all.
static NAMED_EVER: AtomicU32 = AtomicU32::new(0);
/// Of the third.
static TASKS_EVER: AtomicU32 = AtomicU32::new(0);
/// Of the fourth, and of the lists its pieces belong to.
static PIECES_EVER: AtomicU32 = AtomicU32::new(0);
static LISTS_EVER: AtomicU32 = AtomicU32::new(0);

/// How many places are in use in the pool whose address is at `pool`, and how many there are; none before the engine has made it.
///
/// # Safety
/// `base` is where the program of this build is mapped.
unsafe fn used(base: usize, pool: usize) -> Option<(u32, u32)> {
    // SAFETY: by contract; the engine sets the address once the pool is made, and keeps the pool to its end.
    unsafe {
        let pool = (*((base + pool) as *const AtomicUsize)).load(Relaxed);
        let at = |field: usize| (*((pool + field) as *const AtomicU32)).load(Relaxed);
        (pool != 0).then(|| (at(USED), at(COUNT)))
    }
}

/// Once a frame.
pub(super) fn look() {
    let base = BASE.load(Relaxed);
    if base == 0 {
        return;
    }
    // SAFETY: the base `install` was given.
    if let Some((used, _)) = unsafe { used(base, POOL) } {
        MOST.fetch_max(used, Relaxed);
        EVER.fetch_max(used, Relaxed);
    }
    // SAFETY: as above.
    if let Some((used, _)) = unsafe { used(base, NAMED_POOL) } {
        NAMED_EVER.fetch_max(used, Relaxed);
    }
    // SAFETY: as above.
    if let Some((used, _)) = unsafe { used(base, TASKS_POOL) } {
        TASKS_EVER.fetch_max(used, Relaxed);
    }
    for (pool, ever) in [(PIECES_POOL, &PIECES_EVER), (LISTS_POOL, &LISTS_EVER)] {
        // SAFETY: as above.
        if let Some((used, _)) = unsafe { used(base, pool) } {
            ever.fetch_max(used, Relaxed);
        }
    }
}

/// How full the pool is, for the log.
pub(crate) fn line() -> Option<String> {
    let base = BASE.load(Relaxed);
    if base == 0 {
        return None;
    }
    // SAFETY: the base `install` was given.
    let (now, of) = unsafe { used(base, POOL) }?;
    let most = MOST.swap(0, Relaxed).max(now);
    // SAFETY: as above.
    let named = unsafe { used(base, NAMED_POOL) }.map_or_else(String::new, |(now, of)| format!("; things by name: {now} of {of}, at most {}", NAMED_EVER.load(Relaxed).max(now)));
    // SAFETY: as above.
    let tasks = unsafe { used(base, TASKS_POOL) }.map_or_else(String::new, |(now, of)| format!("; the workers' objects: {now} of {of}, at most {}", TASKS_EVER.load(Relaxed).max(now)));
    let files: String = [("pieces of the lists of files", PIECES_POOL, &PIECES_EVER), ("those lists", LISTS_POOL, &LISTS_EVER)]
        .into_iter()
        // SAFETY: as above.
        .filter_map(|(what, pool, ever)| unsafe { used(base, pool) }.map(|(now, of)| format!("; {what}: {now} of {of}, at most {}", ever.load(Relaxed).max(now))))
        .collect();
    Some(format!("the world's objects there in full: {now} of {of}, at most {most} since the last line and {} in all{named}{tasks}{files}", EVER.load(Relaxed).max(most)))
}

/// The answer instead of the question.
const fn says(places: u32) -> [u8; 5] {
    let n = places.to_le_bytes();
    [0xB8, n[0], n[1], n[2], n[3]] // mov eax, places
}

/// # Safety
/// The program of this build is mapped at `base` and nothing of it runs yet.
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    // SAFETY: by contract; the bytes are compared.
    unsafe { super::mend(base, AT, &ASKS, &says(PLACES), "room for the world's objects") }?;
    // SAFETY: as above.
    unsafe { super::mend(base, NAMED_AT, &NAMED_ASKS, &says(NAMED_PLACES), "room for things by name") }?;
    // SAFETY: as above.
    unsafe { super::mend(base, TASKS_AT, &TASKS_ASKS, &says(TASKS_PLACES), "room for the workers' objects") }?;
    // SAFETY: as above.
    unsafe { super::mend(base, PIECES_AT, &PIECES_ASKS, &says(PIECES_PLACES), "room for the lists of files") }?;
    BASE.store(base, Relaxed);
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_pool_is_told_its_places() {
        assert_eq!(super::says(super::PLACES), [0xB8, 0xB8, 0x0B, 0, 0]);
        // (The last handle's place, 0x1ffff, means none, and the one before it ends the list of free ones.)
        const { assert!(super::PLACES > 1500 && super::PLACES < 0x1_FFFE) };
        // The call the bytes make goes to the engine's look into its list.
        let by = i32::from_le_bytes(super::ASKS[1..].try_into().unwrap());
        assert_eq!((super::AT + 5).wrapping_add_signed(by as isize), 0x050C_EF40);
        // The second pool's: 0xfffe ends the list of its free places.
        assert_eq!(super::says(super::NAMED_PLACES), [0xB8, 0x60, 0xEA, 0, 0]);
        const { assert!(super::NAMED_PLACES > 40_000 && super::NAMED_PLACES < 0xFFFE) };
        let by = i32::from_le_bytes(super::NAMED_ASKS[1..].try_into().unwrap());
        assert_eq!((super::NAMED_AT + 5).wrapping_add_signed(by as isize), 0x050C_EF40);
        // The third's.
        assert_eq!(super::says(super::TASKS_PLACES), [0xB8, 0xA0, 0x86, 0x01, 0]);
        const { assert!(super::TASKS_PLACES > 55_000 && super::TASKS_PLACES < 0x1_FFFE) };
        let by = i32::from_le_bytes(super::TASKS_ASKS[1..].try_into().unwrap());
        assert_eq!((super::TASKS_AT + 5).wrapping_add_signed(by as isize), 0x050C_EF40);
        // The fourth's: a piece is named by its number and one, in 18 bits.
        assert_eq!(super::says(super::PIECES_PLACES), [0xB8, 0x40, 0x0D, 0x03, 0]);
        const { assert!(super::PIECES_PLACES > 104_000 && super::PIECES_PLACES < 0x3_FFFE) };
        let by = i32::from_le_bytes(super::PIECES_ASKS[1..].try_into().unwrap());
        assert_eq!((super::PIECES_AT + 5).wrapping_add_signed(by as isize), 0x050C_EF40);
    }

    #[test]
    fn the_places_in_use_are_read_from_the_pool() {
        let pool = [0u32, 0, 0x730, 3000, 1234, 0];
        let mut address = 0usize;
        // SAFETY: a base from which the engine's place for the address is the variable above.
        let used = |address: &usize| unsafe { super::used((address as *const usize as usize).wrapping_sub(super::POOL), super::POOL) };
        assert_eq!(used(&address), None);
        address = pool.as_ptr() as usize;
        assert_eq!(used(&address), Some((1234, 3000)));
    }
}
