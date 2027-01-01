//! Textures of ours that nobody writes any more (`docs/PC_RENDER.md`, "Textures nobody writes").
//!
//! A texture the game draws into has memory from the first time something is done with it until the engine gives it up, and it gives up few: what the map,
//! a photograph, a scope or a lamp in some room once needed stays. A player's card had 1268 MiB of them after five minutes and 1794 after an hour and a
//! half. The log says how many are old, of which sizes, and how much of that is surely no part of the picture any more ([`over_with`]).
//!
//! In some starts the engine makes the pictures of a frame twice while it loads, draws one frame into the first set and keeps it: 250 MiB at 2560x1440,
//! 500 at 3840x2160.
//!
//! When there is not enough of the card's memory for everybody, Windows puts away what counts least, and what was ever drawn into counts more than all the
//! rest by itself: so the textures of the files went, which the picture is made of, and the forgotten ones stayed. What is surely over with counts least
//! instead. Nothing of it is lost, and it counts as before from the moment something is done with it again.
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

/// Nobody wrote it for so many frames: two minutes at thirty a second. (Frames and not a clock: while the game stands still, nothing grows old.)
pub(super) const OLD: u32 = 3600;
/// A picture of the frame's size that is none of the frame's is over with sooner: the frame's own are written in every one.
pub(super) const OLD_PICTURE: u32 = 1200;
/// One of the engine's pool is over with after so many, if what lies on the same memory of the console's by turns with it was written since ([`turns_over`]):
/// from then on it counts least. (It goes off a full card only after [`OLD_PICTURE`], so that none comes and goes.)
pub(super) const OLD_TURN: u32 = 120;
/// After so many frames they are looked for again.
const EVERY: u32 = 600;
/// Written lately: within so many.
const LATELY: u32 = 600;
/// Written just now: within so many frames (used to tell whether the world is actively drawing).
const JUST_NOW: u32 = 16;
/// A size so many were written in lately is one of the frame's pictures, from this width on; what is square is as a rule a map of shadows or of the world.
const PICTURES: usize = 8;
const WIDE: u64 = 640;

/// Whether the world is actively drawing frames right now.
pub(super) fn drawing(all: impl Iterator<Item = ([u64; 2], u32)>, now: u32) -> bool {
    all.filter(|(size, last)| size[0] >= WIDE && size[0] != size[1] && now.saturating_sub(*last) < JUST_NOW).take(PICTURES).count() == PICTURES
}

/// Frames since the start.
static NOW: AtomicU32 = AtomicU32::new(0);

/// Current frame number.
pub(super) fn now() -> u32 {
    NOW.load(Relaxed)
}

/// A frame ended. Its number, when it is time to look for old ones.
pub(super) fn frame() -> Option<u32> {
    let now = NOW.fetch_add(1, Relaxed) + 1;
    now.is_multiple_of(EVERY).then_some(now)
}

/// A size as the one it is counted with: the second set of pictures is rounded up to 32, 3840x2176 beside a frame of 3840x2160.
fn rounded(size: [u64; 2]) -> [u64; 2] {
    size.map(|n| n.next_multiple_of(32))
}

/// When something was last done with a texture.
pub(super) struct Used {
    last: AtomicU32,
    /// It counts least.
    least: AtomicBool,
}

impl Used {
    pub(super) fn now() -> Used {
        Used { last: AtomicU32::new(NOW.load(Relaxed)), least: AtomicBool::new(false) }
    }

    /// Something is written into it, or copied out of it. `true`: it counted least until now.
    #[inline]
    pub(super) fn again(&self) -> bool {
        let now = NOW.load(Relaxed);
        if self.last.load(Relaxed) != now {
            self.last.store(now, Relaxed);
        }
        self.least.load(Relaxed) && self.least.swap(false, Relaxed)
    }

    pub(super) fn last(&self) -> u32 {
        self.last.load(Relaxed)
    }

    pub(super) fn is_least(&self) -> bool {
        self.least.load(Relaxed)
    }

    /// It counts least from here on. `false`: it does so already.
    pub(super) fn goes_first(&self) -> bool {
        !self.least.swap(true, Relaxed)
    }

    #[cfg(test)]
    pub(super) fn was(&self, frame: u32) {
        self.last.store(frame, Relaxed);
    }
}

pub(super) fn is_old(last: u32, now: u32) -> bool {
    now.saturating_sub(last) >= OLD
}

/// A texture: where the engine has it in its memory (0: nobody knows), how much it takes there, its size, and when it was last written.
#[derive(Clone, Copy, Debug)]
pub(super) struct Lies {
    pub(super) at: u64,
    pub(super) bytes: u64,
    pub(super) size: [u64; 2],
    pub(super) last: u32,
}

/// Which of these are no part of the picture any more:
///
/// * nobody wrote it for [`OLD`], and another was written since in the same memory of the engine's, so on the console nothing of it is left;
/// * nobody wrote it for [`OLD_PICTURE`], it is as large as the pictures a frame is made of ([`rounded`]), and is none of them. (One that is still shown, behind a
///   menu, is read once a frame.)
/// * nobody wrote it for [`OLD`], and it has the shape of the frame's pictures and is larger than any: the map and the menus draw into pictures of the
///   interface's size (3840x2160 whatever the output has), which otherwise stay on small cards.
///
/// All others may be read without being written: maps of shadows and of the world are.
pub(super) fn over_with(all: &[Lies], now: u32) -> Vec<bool> {
    let mut sizes: Vec<([u64; 2], [u64; 2], usize)> = Vec::new();
    for l in all.iter().filter(|l| l.size[0] >= WIDE && l.size[0] != l.size[1] && now.saturating_sub(l.last) < LATELY) {
        match sizes.iter_mut().find(|(size, ..)| *size == rounded(l.size)) {
            Some((.., n)) => *n += 1,
            None => sizes.push((rounded(l.size), l.size, 1)),
        }
    }
    let picture = |l: &Lies| l.size[0] != l.size[1] && sizes.iter().any(|&(size, _, n)| size == rounded(l.size) && n >= PICTURES);
    // (Within a fiftieth: a frame of 1088 lines is one of 1080. Not of the rounded size: 1280x720 is counted as 1280x736, which has another shape.)
    let shaped = |a: [u64; 2], b: [u64; 2]| (a[0] * b[1]).abs_diff(a[1] * b[0]) * 50 <= a[0] * b[1];
    // (A screen is wider than high, and no more than four times.)
    let upright = |[wide, high]: [u64; 2]| wide > high && wide <= 4 * high;
    // (Of its own shape only: maps of shadows of 2048x128 or 1536x1748 are written in every frame too, and are no pictures.)
    let larger = |l: &Lies| {
        let mut frames = sizes.iter().filter(|&&(_, size, n)| n >= PICTURES && upright(size) && shaped(l.size, size)).map(|&(size, ..)| size).peekable();
        frames.peek().is_some() && frames.all(|frame| rounded(l.size)[0] > frame[0] && rounded(l.size)[1] > frame[1])
    };
    let over = |l: &Lies| l.at != 0 && all.iter().any(|o| o.last > l.last && o.at != 0 && o.at < l.at.saturating_add(l.bytes) && l.at < o.at.saturating_add(o.bytes));
    all.iter().map(|l| (now.saturating_sub(l.last) >= OLD_PICTURE && picture(l)) || (is_old(l.last, now) && (over(l) || larger(l)))).collect()
}

/// Which of these are over with because their turn is: the engine lays some 640 of its pictures over one another, on pages of 64 KiB, and what is on a page
/// is whose was written there last. `pages`: the numbers of each one's (none: it is not of that pool). Nothing written over at an address of the
/// engine's is seen by [`over_with`] there: each of them has addresses of its own. `old`: nobody wrote it for so many frames.
pub(super) fn turns_over<'a>(all: &[Lies], pages: impl Fn(usize) -> &'a [u32], old: u32, now: u32) -> Vec<bool> {
    let most = (0..all.len()).flat_map(|n| pages(n)).max().map_or(0, |&page| page as usize + 1);
    let mut last = vec![0u32; most];
    for (n, l) in all.iter().enumerate() {
        pages(n).iter().for_each(|&page| last[page as usize] = last[page as usize].max(l.last));
    }
    // (Two that were written in one frame have no order.)
    all.iter().enumerate().map(|(n, l)| now.saturating_sub(l.last) >= old && pages(n).iter().any(|&page| last[page as usize] > l.last + 1)).collect()
}

/// These count least when the card has not enough for everybody, or as much as others that are drawn into.
pub(super) fn count(these: &[&ID3D12Resource], least: bool) {
    let Some(one) = these.first() else { return };
    let how = vec![if least { D3D12_RESIDENCY_PRIORITY_MINIMUM } else { D3D12_RESIDENCY_PRIORITY_HIGH }; these.len()];
    let all: Vec<Option<ID3D12Pageable>> = these.iter().map(|r| r.cast().ok()).collect();
    let mut device: Option<ID3D12Device1> = None;
    // SAFETY: live textures with memory of their own; both lists live for the call. (If it fails they count as they did.)
    unsafe {
        if one.GetDevice(&mut device).is_ok()
            && let Some(device) = device
        {
            let _ = device.SetResidencyPriority(all.len() as u32, all.as_ptr(), how.as_ptr());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW_IS: u32 = 10 * OLD;

    fn lies(at: u64, size: [u64; 2], ago: u32) -> Lies {
        Lies { at, bytes: size[0] * size[1] * 4, size, last: NOW_IS - ago }
    }

    #[test]
    fn what_another_was_written_over_is_over_with() {
        let map = [1024, 1024];
        let all = [
            lies(0x1000_0000, map, OLD),
            // Written later, into the end of it.
            lies(0x1000_0000 + (4 << 20) - 0x1000, map, 5),
            // Behind both: nobody wrote there since.
            lies(0x1100_0000, map, 5 * OLD),
            // Written over by one that is old by now as well: that one is the last there and may be read.
            lies(0x1200_0000, map, 3 * OLD),
            lies(0x1200_0000, map, 2 * OLD),
            // Not old enough, and one whose place nobody knows.
            lies(0x1000_0000, map, OLD - 1),
            lies(0, map, 5 * OLD),
        ];
        assert_eq!(over_with(&all, NOW_IS), [true, false, false, true, false, false, false]);
    }

    #[test]
    fn a_picture_whose_page_another_has_now_is_over_with_soon() {
        let map = [1024, 1024];
        // By turns on page 3; alone on 5 and 6; both of a frame on 7; on 8 the older one was written last but one frame before; on no page.
        let pages: [&[u32]; 9] = [&[1, 2, 3], &[3, 4], &[5, 6], &[7], &[7], &[8], &[8], &[], &[3]];
        let ago = [OLD_TURN, 0, 9 * OLD, OLD_TURN, OLD_TURN, OLD_TURN + 1, OLD_TURN, 9 * OLD, OLD_TURN - 1];
        let all: Vec<Lies> = ago.iter().map(|&ago| lies(0, map, ago)).collect();
        assert_eq!(turns_over(&all, |n| pages[n], OLD_TURN, NOW_IS), [true, false, false, false, false, false, false, false, false]);
        assert!(turns_over(&[], |_| &[], OLD_TURN, NOW_IS).is_empty());
    }

    #[test]
    fn an_old_picture_as_large_as_the_frames_is_over_with() {
        let (frame, other, map) = ([2560, 1440], [1920, 1080], [2048, 2048]);
        let mut all: Vec<Lies> = (0..PICTURES as u64).flat_map(|i| [lies(0, frame, 1), lies(0, map, 1), lies(0x10_0000 * i, [64, 32], 1)]).collect();
        // (Of the other size too few are written for it to be one of the frame's.)
        all.extend((1..PICTURES).map(|_| lies(0, other, 1)));
        let n = all.len();
        all.extend([lies(0, frame, OLD_PICTURE), lies(0, frame, OLD_PICTURE - 1), lies(0, map, 9 * OLD), lies(0, other, 9 * OLD), lies(0, [64, 32], 9 * OLD)]);
        let found = over_with(&all, NOW_IS);
        assert!(!found[..n].contains(&true));
        assert_eq!(found[n..], [true, false, false, false, false]);
    }

    #[test]
    fn the_second_set_is_a_little_larger_than_the_frame() {
        for (frame, set, other) in [([3840, 2160], [3840, 2176], [3840, 2208]), ([1920, 1080], [1920, 1088], [1920, 1024]), ([2560, 1440], [2560, 1440], [2560, 1472])] {
            let mut all = vec![lies(0, frame, 1); PICTURES];
            all.extend([lies(0, set, OLD_PICTURE), lies(0, set, 1), lies(0, other, OLD_PICTURE)]);
            assert_eq!(over_with(&all, NOW_IS)[PICTURES..], [true, false, false], "{frame:?}");
        }
    }

    #[test]
    fn old_larger_ui_pictures_are_over_with() {
        for frame in [[1920, 1080], [2560, 1440], [1280, 720], [1484, 835], [1129, 635], [960, 540]] {
            let mut all = vec![lies(0, frame, 1); PICTURES];
            all.extend([lies(0, [3840, 2160], OLD), lies(0, [3840, 2160], OLD - 1), lies(0, [4096, 4096], 9 * OLD)]);
            assert_eq!(over_with(&all, NOW_IS)[PICTURES..], [true, false, false], "{frame:?}");
        }
        assert_eq!(over_with(&[lies(0, [3840, 2160], 9 * OLD)], NOW_IS), [false]);
    }

    #[test]
    fn it_counts_as_before_once_something_is_done_with_it() {
        let used = Used::now();
        assert!(!used.again() && !used.is_least());
        assert!(used.goes_first() && !used.goes_first() && used.is_least());
        assert!(used.again() && !used.again() && !used.is_least());
    }
}
