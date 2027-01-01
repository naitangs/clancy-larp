//! What other programs have of the card's memory ("Streamed resources" in docs/PC_SYSTEM.md).
//!
//! Windows tells a game that nearly the whole card is its own while little of it is in use, and takes off what the others have only once it fills up:
//! too late, for what the game has brought by then does not go back by itself. Its counter for the whole card says at once how much that is.
use windows_sys::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_LARGE, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW,
};

/// The desktop and small programs have so much beside a game as a rule: what a small card's budget begins with leaves room for that.
const USUAL: u64 = 1280 << 20;

/// What a small card of `card` bytes should begin with, by itself `start`, when other programs have `others` of it. A quarter of the card at the least.
pub(super) fn beside(start: u64, others: u64, card: u64) -> u64 {
    start.saturating_sub(past_the_usual(others)).max((card / 4).min(start))
}

/// What other programs have of a card past the usual, where they have `others` of it.
pub(super) fn past_the_usual(others: u64) -> u64 {
    others.saturating_sub(USUAL)
}

/// The bytes in use of the memory of the card with this number (its halves, the upper one first), by all programs. Takes some tenths of a second.
pub(super) fn whole_card([high, low]: [u32; 2]) -> Option<u64> {
    let card = format!("luid_0x{high:08x}_0x{low:08x}_");
    let all = read(windows_sys::core::w!("\\GPU Adapter Memory(*)\\Dedicated Usage"));
    all.into_iter().filter(|(name, _)| name.to_ascii_lowercase().starts_with(&card)).map(|(_, bytes)| bytes).reduce(|a, b| a + b)
}

/// The instances of a counter of Windows' and what they say; none if it cannot be read.
fn read(path: windows_sys::core::PCWSTR) -> Vec<(String, u64)> {
    let mut found = Vec::new();
    // SAFETY: a question of ours, closed once; the items and the names they point to lie in `room`, whose size the call was told and which is
    // aligned for them.
    unsafe {
        let mut query = std::ptr::null_mut();
        if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
            return found;
        }
        let mut counter = std::ptr::null_mut();
        if PdhAddEnglishCounterW(query, path, 0, &mut counter) == 0 && PdhCollectQueryData(query) == 0 {
            let (mut size, mut count) = (0, 0);
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut size, &mut count, std::ptr::null_mut()) == PDH_MORE_DATA {
                let mut room = vec![0u64; (size as usize).div_ceil(8)];
                let items = room.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
                if PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut size, &mut count, items) == 0 {
                    for item in std::slice::from_raw_parts(items, count as usize) {
                        let len = (0..).take_while(|&i| *item.szName.add(i) != 0).count();
                        // (0 and 1: it is valid, and new.)
                        if item.FmtValue.CStatus <= 1 {
                            let name = String::from_utf16_lossy(std::slice::from_raw_parts(item.szName, len));
                            found.push((name, item.FmtValue.Anonymous.largeValue.max(0) as u64));
                        }
                    }
                }
            }
        }
        PdhCloseQuery(query);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_cards_budget_gives_way_to_what_others_have_beyond_the_usual() {
        const MIB: u64 = 1 << 20;
        let begins = |start: u64, others: u64| beside(start * MIB, others * MIB, 8192 * MIB) / MIB;
        assert_eq!([begins(2730, 0), begins(2730, 1280)], [2730; 2], "a usual desktop changes nothing");
        assert_eq!(begins(2730, 1843), 2167);
        assert_eq!(begins(2730, 6000), 2048, "a quarter of the card stays");
        assert_eq!(begins(1500, 6000), 1500, "never more than without them");
    }

    #[test]
    #[ignore = "asks this PC's counters"]
    fn this_pc_says_what_is_in_use() {
        for (name, bytes) in read(windows_sys::core::w!("\\GPU Adapter Memory(*)\\Dedicated Usage")) {
            let half = |i: usize| u32::from_str_radix(name.split('_').nth(i).unwrap().trim_start_matches("0x"), 16).unwrap();
            println!("{name}: {} MiB", bytes >> 20);
            assert!(whole_card([half(1), half(2)]).is_some());
        }
    }
}
