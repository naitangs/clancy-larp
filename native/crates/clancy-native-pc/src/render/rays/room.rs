//! More room for what rays meet, where the engine's own leaves some of it out.
//!
//! The engine gives each level of its ray-traced shadows and reflections so much room ([`SETUP`]): how many structures may be new in a frame, and how
//! much memory they have. Levels 1 and 2 have 500 MiB, and in a busy street at a high resolution what comes last has no place: its shadow comes late or
//! flickers. On a card of 9 GiB and more they get what level 3 has, and keep their own [`WAY`] byte, by which models of more detail are chosen.
//!
//! Level 0 (Low, the console's) keeps that, but gets level 1's room for the corners of moving objects ([`CORNERS`]). Cars and people take their corners
//! there anew each frame, also those that are not built again. The first one that does not fit fills the room up ([`TAKE_CORNERS`]), and what comes
//! behind it finds none either, not even the coarse model a car falls back to: it is in no reflection and no traced shadow until there is room again. So
//! a car that stands still can leave its puddle and come back with the traffic near the camera. Low has room for 1,048,576 corners, Medium and High for
//! three times that, Ultra for six. The engine makes its two buffers from the same number right after [`SETUP`]: 40 MiB more.
//!
//! Its own structures may take 250 MiB on the smaller console, and 500 on the larger one. One that finds no room is left out of the frame, given back and
//! asked for again in the next: in a crowd as many as a frame may have are built anew in every frame. With
//! `CLANCY_NATIVE_RT_BYTES=1` a card of 8 GB with memory to spare gets the 500 ([`bytes`]). Not by itself: in two streets with a card held to 8 GB
//! that was no faster (50.8 and 51.6 frames a second, 52.7 and 58.4 without), as more of them are brought up to date in every frame.
//!
//! `CLANCY_NATIVE_RT_ROOM=0`: all as the engine has it; `1`: levels 1 and 2 get more on every card. (Origin: NOTICE.md.)
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

const SETUP: usize = 0x0325_E740;
const CALL: usize = 0x00BF_B0D8;
const CALL_BYTES: [u8; 5] = [0xE8, 0x63, 0x36, 0x66, 0x02];
/// A byte `SETUP` writes for level 3 alone: whether an object may use its detailed model for rays.
const WAY: usize = 0x0840_D8E2;
static IMAGE: AtomicUsize = AtomicUsize::new(0);

/// For how many corners of moving objects a frame has room, and how many are taken in this one so far.
const CORNERS: usize = 0x0842_07DC;
const CORNERS_TAKEN: usize = 0x0840_D90C;
/// Takes them: `(corners, geometries) -> whether there was room`.
const TAKE_CORNERS: usize = 0x0007_51C0;
/// The room at Low, and at Medium and High.
const LOW: u32 = 0x10_0000;
const MEDIUM: u32 = 0x30_0000;
/// What makes it safe to change: the two numbers `SETUP` writes, the two buffers made from them, who asks for room, and who counts what is taken.
const CORNERS_CODE: &[(usize, &[u8])] = &[
    (0x0325_E759, &[0xC7, 0x05, 0x79, 0x20, 0x1C, 0x05, 0x00, 0x00, 0x10, 0x00]),
    (0x0325_E7D0, &[0xC7, 0x05, 0x02, 0x20, 0x1C, 0x05, 0x00, 0x00, 0x30, 0x00]),
    (0x00BF_B18E, &[0x8B, 0x15, 0x48, 0x56, 0x82, 0x07]),
    (0x00BF_B1FC, &[0x8B, 0x1D, 0xDA, 0x55, 0x82, 0x07]),
    (TAKE_CORNERS, &[0x03, 0x0D, 0x46, 0x87, 0x39, 0x08, 0x8B, 0x05, 0x10, 0xB6, 0x3A, 0x08, 0x39, 0xC1, 0x76, 0x08, 0x89, 0x05, 0x36, 0x87, 0x39, 0x08]),
    (0x04EE_032A, &[0x8B, 0x3D, 0xDC, 0xD5, 0x52, 0x03]),
    (0x04EE_03B0, &[0x03, 0x7E, 0x1C, 0x89, 0x3D, 0x53, 0xD5, 0x52, 0x03]),
];
/// All of [`CORNERS_CODE`] is there.
static CORNERS_KNOWN: AtomicBool = AtomicBool::new(false);

/// How many bytes the structures of a frame may take. The engine makes its stretch from it right behind the call.
const BYTES: usize = 0x0842_07E0;
const SMALLER: u64 = 250 << 20;
const LARGER: u64 = 500 << 20;
/// Who writes that number at Low, and at the levels above it (both of them, one chosen by the console), and who reads it.
const BYTES_CODE: &[(usize, &[u8])] = &[
    (0x0325_E763, &[0x48, 0xC7, 0x05, 0x72, 0x20, 0x1C, 0x05, 0x00, 0x00, 0xA0, 0x0F]),
    (0x0325_E7E1, &[0xB8, 0x00, 0x00, 0xA0, 0x0F, 0xB9, 0x00, 0x00, 0x40, 0x1F]),
    (0x00BF_B46B, &[0x48, 0x8B, 0x35, 0x6E, 0x53, 0x82, 0x07]),
];
/// All of [`BYTES_CODE`] is there, and nobody asked for the engine's own.
static BYTES_KNOWN: AtomicBool = AtomicBool::new(false);
/// Cards with less keep the engine's (one of 8 GB says a little under 8 GiB).
const CARD: u64 = 7 << 30;
/// So much has to be left on the card. As good as nothing is on it when the game begins; but the quality may be changed in play.
const LEFT: u64 = 1 << 30;

/// The room for structures where the engine has set `own`, on a card of `card` bytes. `taken`: what other programs hold of it past the usual (nothing:
/// nobody knows); `memory`: what the game has of it, and what it may have.
fn bytes(own: u64, card: u64, taken: Option<u64>, memory: Option<[u64; 2]>) -> u64 {
    // (Nobody asks what the others have where the card is large.)
    let alone = card >= 10 << 30 || taken == Some(0);
    let spare = card >= CARD && alone && memory.is_some_and(|[used, may]| may.saturating_sub(used) >= LEFT);
    if own == SMALLER && spare { LARGER } else { own }
}

/// The room for corners at `level`, where the engine has `own`.
fn corners(level: u32, own: u32) -> u32 {
    if level == 0 && own == LOW { MEDIUM } else { own }
}

/// How full the room for corners gets. It is looked at where structures of instances are built, behind the frame's objects.
#[derive(Default)]
pub(in crate::render) struct Fill {
    looks: AtomicU64,
    full: AtomicU64,
    most: AtomicU32,
    room: AtomicU32,
}

impl Fill {
    /// # Safety
    /// The program of this build is mapped at `base`.
    pub(in crate::render) unsafe fn look(&self, base: usize) {
        if CORNERS_KNOWN.load(Ordering::Acquire) {
            // SAFETY: two numbers of the engine's, whose code is known.
            let [taken, room] = unsafe { [CORNERS_TAKEN, CORNERS].map(|at| ((base + at) as *const u32).read_volatile()) };
            self.saw(taken, room);
        }
    }

    fn saw(&self, taken: u32, room: u32) {
        if room == 0 {
            return;
        }
        self.looks.fetch_add(1, Ordering::Relaxed);
        // (What did not fit has filled it up: see above.)
        self.full.fetch_add((taken >= room).into(), Ordering::Relaxed);
        self.most.fetch_max(taken, Ordering::Relaxed);
        self.room.store(room, Ordering::Relaxed);
    }

    /// For the counters' line; nothing before the first look.
    pub(super) fn line(&self) -> String {
        let looks = self.looks.load(Ordering::Relaxed);
        if looks == 0 {
            return String::new();
        }
        let [most, room] = [&self.most, &self.room].map(|n| n.load(Ordering::Relaxed));
        format!("; corners of moving objects: at most {most} of {room} in a frame, full at {} of {looks} looks", self.full.load(Ordering::Relaxed))
    }
}

/// Whether `level` gets Ultra's room on a card with `card` bytes of VRAM.
fn roomy(level: u32, card: u64, asked: Option<&str>) -> bool {
    matches!(level, 1 | 2)
        && match asked.map(str::trim) {
            Some("0" | "off") => false,
            Some("1") => true,
            _ => card >= 9 << 30,
        }
}

/// Calls `original(level)`, then if `roomy` applies level 3's pool budget while keeping `level`'s `WAY`.
///
/// # Safety
/// `way` must point to the engine's `WAY` byte.
unsafe fn sized(level: u32, roomy: bool, way: *mut u8, original: impl Fn(u32)) {
    original(level);
    if roomy {
        // SAFETY: by contract.
        let own = unsafe { way.read() };
        original(3);
        // SAFETY: by contract.
        unsafe { way.write(own) };
    }
}

unsafe extern "system" fn setup(level: u32) {
    let base = IMAGE.load(Ordering::Acquire);
    // SAFETY: the engine function whose call site we replaced.
    let original: unsafe extern "system" fn(u32) = unsafe { std::mem::transmute(base + SETUP) };
    let is_roomy = roomy(level, crate::render::card_memory(), std::env::var("CLANCY_NATIVE_RT_ROOM").ok().as_deref());
    // SAFETY: `base + WAY` is a byte of the engine's, by contract of [`install`].
    unsafe { sized(level, is_roomy, (base + WAY) as *mut u8, |lvl| original(lvl)) };
    if is_roomy {
        tracing::info!("the engine: structures for rays at level {level} have the highest level's room (1024 new ones a frame, 700 MiB)");
    }
    if BYTES_KNOWN.load(Ordering::Acquire) {
        let room = (base + BYTES) as *mut u64;
        let (taken, memory) = (crate::system::taken_by_others(), crate::render::card_memory_used());
        // SAFETY: as below: the engine's stretch is made from it after this call.
        unsafe {
            let own = room.read();
            let now = bytes(own, crate::render::card_memory(), taken, memory);
            if now != own {
                room.write(now);
            }
            tracing::info!(
                "the engine: structures for rays at level {level} may take {} MiB (it had {}); the card: {} MiB in use of {}, other programs {} past the usual",
                now >> 20,
                own >> 20,
                memory.map_or(0, |m| m[0] >> 20),
                memory.map_or(0, |m| m[1] >> 20),
                taken.map_or("unknown".to_owned(), |t| format!("{} MiB", t >> 20))
            );
        }
    }
    if CORNERS_KNOWN.load(Ordering::Acquire) {
        let room = (base + CORNERS) as *mut u32;
        // SAFETY: the number `original` has just written, on its thread; the buffers are made from it after this call.
        unsafe {
            let own = room.read();
            let now = corners(level, own);
            if now != own {
                room.write(now);
                tracing::info!("the engine: structures for rays at Low have room for {now} corners of moving objects a frame, as at Medium (it had {own})");
            }
        }
    }
}

/// Replaces the single call to `SETUP` at `CALL` with [`setup`].
///
/// # Safety
/// The program of this build is mapped at `base` and nothing of it runs yet.
pub(in crate::render) unsafe fn install(base: usize) -> Result<(), String> {
    if std::env::var("CLANCY_NATIVE_RT_ROOM").is_ok_and(|v| matches!(v.trim(), "0" | "off")) {
        return Ok(());
    }
    let at = base + CALL;
    // SAFETY: by contract.
    let actual: [u8; 5] = unsafe { (at as *const [u8; 5]).read_unaligned() };
    if actual != CALL_BYTES {
        return Err(format!("other code at +{CALL:#x}: {actual:02x?}"));
    }
    IMAGE.store(base, Ordering::Release);
    // SAFETY: the same.
    let other = CORNERS_CODE.iter().find(|(rva, code)| unsafe { std::slice::from_raw_parts((base + rva) as *const u8, code.len()) } != *code);
    if let Some((rva, _)) = other {
        tracing::warn!("PC renderer: corners of moving objects keep the engine's room: other code at +{rva:#x}");
    }
    CORNERS_KNOWN.store(other.is_none(), Ordering::Release);
    if std::env::var("CLANCY_NATIVE_RT_BYTES").is_ok_and(|v| v.trim() == "1") {
        // SAFETY: the same.
        let other = BYTES_CODE.iter().find(|(rva, code)| unsafe { std::slice::from_raw_parts((base + rva) as *const u8, code.len()) } != *code);
        if let Some((rva, _)) = other {
            tracing::warn!("PC renderer: structures for rays keep the engine's room: other code at +{rva:#x}");
        }
        BYTES_KNOWN.store(other.is_none(), Ordering::Release);
    }
    // SAFETY: verified call bytes and unstarted image; `call_site` handles >2 GiB trampolines.
    unsafe { clancy_native_loader::call_site(at, &CALL_BYTES, setup as *const () as usize) }
        .map_err(|e| format!("the call at +{CALL:#x}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_below_ultra_get_ultra_room_without_changing_way() {
        const GIB: u64 = 1 << 30;
        assert_eq!([0, 1, 2, 3, 4].map(|l| roomy(l, 16 * GIB, None)), [false, true, true, false, false]);
        assert_eq!([None, Some("0"), Some(" 1 ")].map(|a| roomy(2, 8 * GIB, a)), [false, false, true]);
        assert!(!roomy(2, 24 * GIB, Some("0")));
        assert_eq!(
            CALL + 5 + u32::from_le_bytes(CALL_BYTES[1..].try_into().unwrap()) as usize,
            SETUP
        );
        for (level, is_roomy, want_size, want_way) in [(2, false, 500, 0u8), (2, true, 700, 0), (3, false, 700, 1)] {
            let (size, mut way) = (std::cell::Cell::new(0), 9u8);
            let ptr = &raw mut way;
            // SAFETY: local byte pointer.
            unsafe {
                sized(level, is_roomy, ptr, |l| {
                    size.set(if l == 3 { 700 } else { 500 });
                    ptr.write(u8::from(l == 3));
                });
            }
            assert_eq!((size.get(), way), (want_size, want_way));
        }
    }

    #[test]
    fn low_alone_gets_mediums_room_for_corners() {
        assert_eq!([0, 1, 2, 3, 4].map(|level| corners(level, LOW)), [MEDIUM, LOW, LOW, LOW, LOW]);
        // Nothing but the engine's own number is changed, so never to a smaller one.
        assert_eq!([0, MEDIUM, 0x60_0000].map(|own| corners(0, own)), [0, MEDIUM, 0x60_0000]);
    }

    #[test]
    fn structures_get_the_larger_consoles_room_only_where_the_card_has_it() {
        let (card, roomy) = (8188 << 20, Some([0, LEFT]));
        assert_eq!(bytes(SMALLER, card, Some(0), roomy), LARGER);
        for (card, taken, memory) in [(6 << 30, Some(0), roomy), (card, Some(1), roomy), (card, None, roomy), (card, Some(0), Some([1, LEFT])), (card, Some(0), None)] {
            assert_eq!(bytes(SMALLER, card, taken, memory), SMALLER, "{card} {taken:?} {memory:?}");
        }
        assert_eq!(bytes(SMALLER, 16 << 30, None, roomy), LARGER);
        // Nothing but the engine's own number for the smaller console is changed, so never to a smaller one.
        assert_eq!([LARGER, 700 << 20, 0].map(|own| bytes(own, card, Some(0), roomy)), [LARGER, 700 << 20, 0]);
        // What the engine writes is what is looked for, and both say how far it is to the number from where they end.
        let number = |code: &[u8]| u64::from(u32::from_le_bytes(code[code.len() - 4..].try_into().unwrap()));
        assert_eq!([number(BYTES_CODE[0].1), number(&BYTES_CODE[1].1[..5]), number(BYTES_CODE[1].1)], [SMALLER, SMALLER, LARGER]);
        for (rva, code) in [BYTES_CODE[0], BYTES_CODE[2]] {
            let far = i32::from_le_bytes(code[3..7].try_into().unwrap());
            assert_eq!((rva + code.len()).wrapping_add_signed(far as isize), BYTES);
        }
    }

    #[test]
    fn the_line_says_how_full_the_room_for_corners_was() {
        let fill = Fill::default();
        assert_eq!(fill.line(), "");
        fill.saw(7, 0);
        assert_eq!(fill.line(), "", "there is no room before the engine has made it");
        [10, LOW, 20].iter().for_each(|&taken| fill.saw(taken, LOW));
        assert_eq!(fill.line(), "; corners of moving objects: at most 1048576 of 1048576 in a frame, full at 1 of 3 looks");
    }
}
