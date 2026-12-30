//! How much of the card's memory the game may take, and what goes beside it when that is not enough (`docs/PC_RENDER.md`, "A limit for the card's
//! memory").
//!
//! Windows says what it gives us of the card. The player may want the game to stay under less ([`set_most`]). And with [`set_beside`] the textures of the
//! files go into ordinary memory where the card would come nearer than a tenth to that: the card reads them there over the bus, which is slow, but
//! what it draws into and its structures for rays keep their places. (Without it Windows chooses what goes, and brings it back late.)
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::{D3D12_CPU_PAGE_PROPERTY_NOT_AVAILABLE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_CUSTOM, D3D12_MEMORY_POOL_L0};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

/// Bytes the player lets the game have (0: what Windows gives).
static MOST: AtomicU64 = AtomicU64::new(0);
static BESIDE: AtomicBool = AtomicBool::new(false);
/// So much stays free under the limit at the least.
const FREE: u64 = 512 << 20;
/// So much of the PC's memory, and of what Windows can promise of it, is left to others.
const OTHERS: u64 = 2 << 30;

/// The game is to stay under so many MiB of the card's memory; none: under what Windows gives it. Counts at once.
pub(crate) fn set_most(mib: Option<u64>) {
    let bytes = mib.unwrap_or(0) << 20;
    if MOST.swap(bytes, Relaxed) != bytes {
        tracing::info!("PC renderer: the card's memory: {}", mib.map_or("as much as Windows gives".into(), |mib| format!("{mib} MiB at the most")));
    }
}

/// Textures of the files go into ordinary memory when the card's comes near its limit. Counts at once.
pub(crate) fn set_beside(on: bool) {
    if BESIDE.swap(on, Relaxed) != on {
        tracing::info!("PC renderer: textures go beside the card when its memory comes near the limit: {}", if on { "yes" } else { "no" });
    }
}

pub(crate) fn beside() -> bool {
    BESIDE.load(Relaxed) || OVER.load(Relaxed)
}

/// The game has more on the card than there is room for, and that does not pass: textures go beside it unasked, as many as it takes.
///
/// Windows moves out what it likes then. On a player's card of 8 GB it was what the rays walk through, 384 MiB of it with 175 too many in use: three
/// passes took 255 ms of each frame, and as nothing of ours ever went, that stayed so for as long as the player looked on.
static OVER: AtomicBool = AtomicBool::new(false);
/// By so much more than there is room for. (Windows goes on for a while then: in players' logs from three PCs it moved something out in 1 look of 20 up to
/// 256 MiB over, at 28 fps, in 1 of 3 from there to 512, at 6 fps, and in 9 of 10 beyond.)
const MARGIN: u64 = 64 << 20;
/// It has to stay so for this long. (Every scene that begins goes over for a moment.)
const LASTS: Duration = Duration::from_secs(3);
/// By so much more than there is room for Windows does not wait either: for this long then. (Players' cards of 8 GB went over by 400 MiB and more in a
/// second, with the map or the binoculars; what it moved out in the next ones never came back, and the light took 100 ms of each frame from then on.)
pub(super) const FAR: u64 = 256 << 20;
const LASTS_FAR: Duration = Duration::from_millis(500);
/// It is over when there has been so much room for a while.
const ROOMY: u64 = 1 << 30;
const ROOMY_LASTS: Duration = Duration::from_secs(20);
/// So much is left free under the limit meanwhile: less than with [`set_beside`], for every texture out there costs time too. (What
/// the engine draws into comes at once, 170 MiB in a player's log: that ends 106 over, which Windows bears ([`MARGIN`]). With 192 MiB free 3 % of the frames a second
/// went to textures read over the bus. New structures for rays wait for their turn ([`super::rays_turns`]).)
const CLOSE: u64 = 64 << 20;
/// Of that, a texture that has just come and is read much may have so much until the next look, when others leave for it. (Two heaps.)
const LENT: i64 = 32 << 20;
/// What counts least on the card ([`super::stale`]) goes before anything of the picture does, so it is as good as free: that much less than [`CLOSE`] has to be.
/// So much stays free all the same, for what comes between two looks.
const CLOSEST: u64 = 64 << 20;
static BEHIND: AtomicU64 = AtomicU64::new(0);
/// Unasked, textures come back as soon as there is room for them and so much more. (A card of 8 GB never has the gigabyte free that those wait for who
/// asked to have them there. A player's had 276 MiB of them beside it with 500 free, for the rest of the session, 672 later, and drew 11 to 20 fps. They come one heap of 16 MiB after the other, with a look at the room before each: what
/// is asked for besides only has to be more than what comes and goes from one second to the next.)
const COMFORT_CLOSE: i64 = 64 << 20;

/// So many bytes on the card count least.
pub(super) fn set_behind(bytes: u64) {
    BEHIND.store(bytes, Relaxed);
}

/// How much room there has to be besides for textures to come back to the card, if `asked` is what those want who chose it.
pub(super) fn comfort(asked: i64) -> i64 {
    comfort_by(asked, BESIDE.load(Relaxed), OVER.load(Relaxed))
}

/// How far a texture that has just come and is read much may go below what is to stay free ([`LENT`]). Who asked for more room gets all of it.
pub(super) fn lent() -> i64 {
    lent_by(BESIDE.load(Relaxed), OVER.load(Relaxed))
}

fn lent_by(asked: bool, over: bool) -> i64 {
    if over && !asked { LENT } else { 0 }
}

fn comfort_by(most: i64, asked: bool, over: bool) -> i64 {
    if over && !asked { COMFORT_CLOSE } else { most }
}

/// Hysteresis thresholds for dynamic detail scaling when local VRAM tightens on constrained cards.
const LOD_WARN_FREE: u64 = 256 << 20;
const LOD_RECOVER_FREE: u64 = 512 << 20;
const LOD_WARN_AFTER: Duration = Duration::from_secs(2);
const LOD_OVER_AFTER: Duration = Duration::from_secs(1);
const LOD_RECOVER_AFTER: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug)]
struct LodGovernor {
    scale: f32,
    warn_since: Option<Instant>,
    over_since: Option<Instant>,
    roomy_since: Option<Instant>,
}

impl Default for LodGovernor {
    fn default() -> Self {
        LodGovernor { scale: 1.0, warn_since: None, over_since: None, roomy_since: None }
    }
}

impl LodGovernor {
    fn step(&mut self, [used, room]: [u64; 2], now: Instant, constrained: bool) -> Option<f32> {
        if !constrained || room == 0 {
            return None;
        }
        let prev = self.scale;
        let over = used > room;
        let warn = used.saturating_add(LOD_WARN_FREE) > room;
        let roomy = used.saturating_add(LOD_RECOVER_FREE) <= room;

        if over {
            self.roomy_since = None;
            let since = *self.over_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= LOD_OVER_AFTER && self.scale > 0.70 {
                self.scale = 0.70;
                self.warn_since = None;
            }
        } else {
            self.over_since = None;
        }

        if warn && self.scale > 0.85 {
            self.roomy_since = None;
            let since = *self.warn_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= LOD_WARN_AFTER {
                self.scale = 0.85;
                self.warn_since = None;
            }
        } else if !warn {
            self.warn_since = None;
        }

        if roomy && self.scale < 1.0 {
            let since = *self.roomy_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= LOD_RECOVER_AFTER {
                self.scale = if self.scale < 0.85 { 0.85 } else { 1.0 };
                self.roomy_since = None;
            }
        } else if !roomy {
            self.roomy_since = None;
        }

        (self.scale != prev).then_some(self.scale)
    }
}

fn lod_governor_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| !std::env::var("CLANCY_LOD_GOVERNOR").is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")))
}

/// Since when the card has been too full, or roomy again.
#[derive(Clone, Copy, Default)]
pub(super) struct Fullness {
    over: bool,
    since: Option<Instant>,
}

impl Fullness {
    /// `used` bytes of a limit of `room`, now. Whether textures are to go beside the card.
    fn step(&mut self, [used, room]: [u64; 2], now: Instant) -> bool {
        let far = used > room + FAR;
        let (turns, lasts) = if self.over { (used + ROOMY <= room, ROOMY_LASTS) } else { (used > room + MARGIN, if far { LASTS_FAR } else { LASTS }) };
        if !turns {
            self.since = None;
        } else if now.saturating_duration_since(*self.since.get_or_insert(now)) >= lasts {
            *self = Fullness { over: !self.over, since: None };
        }
        self.over
    }

    /// The same for the whole game. (`CLANCY_CARD_RELIEF=0`: never.)
    pub(super) fn look(&mut self, memory: [u64; 2]) {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        static LOD: std::sync::Mutex<LodGovernor> = std::sync::Mutex::new(LodGovernor { scale: 1.0, warn_since: None, over_since: None, roomy_since: None });
        if !*ON.get_or_init(|| !std::env::var("CLANCY_CARD_RELIEF").is_ok_and(|v| matches!(v.trim(), "0" | "off"))) {
            return;
        }
        let now = Instant::now();
        let over = self.step(memory, now);
        if OVER.swap(over, Relaxed) != over {
            let [used, room] = memory.map(|bytes| bytes >> 20);
            tracing::info!("PC renderer: the card is {} ({used} of {room} MiB): the files' textures {}", if over { "too full" } else { "roomy again" }, if over { "go beside it, a few at a time, until the rest fits" } else { "stay on it" });
        }
        if lod_governor_on()
            && let Some(scale) = LOD.lock().unwrap_or_else(|e| e.into_inner()).step(memory, now, super::card::small())
        {
            crate::engine::car_detail::set_pressure(scale);
            let [used, room] = memory.map(|bytes| bytes >> 20);
            tracing::info!("PC renderer: VRAM pressure ({used} of {room} MiB): car detail scale set to {scale:.2}");
        }
    }
}

/// Of so many bytes that there are, those the game may have.
pub(crate) fn of(bytes: u64) -> u64 {
    match MOST.load(Relaxed) {
        0 => bytes,
        most => bytes.min(most),
    }
}

/// What is left until textures go beside the card (below nought: what is over), with `used` bytes of a limit of `room`.
pub(super) fn left([used, room]: [u64; 2]) -> i64 {
    let line = room.saturating_sub((room / 10).max(FREE));
    line as i64 - used as i64
}

/// The same for the files' textures, which go by a nearer line where nobody asked for that ([`OVER`]).
pub(super) fn left_for_files(memory: [u64; 2]) -> i64 {
    left_by(memory, BEHIND.load(Relaxed), BESIDE.load(Relaxed), OVER.load(Relaxed))
}

fn left_by([used, room]: [u64; 2], behind: u64, asked: bool, over: bool) -> i64 {
    if over && !asked { room.saturating_sub(CLOSE.saturating_sub(behind).max(CLOSEST)) as i64 - used as i64 } else { left([used, room]) }
}

/// Memory of the PC's own that only the card uses.
pub(super) fn ordinary() -> D3D12_HEAP_PROPERTIES {
    D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_CUSTOM,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_NOT_AVAILABLE,
        MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
        ..Default::default()
    }
}

/// Whether the PC has so many bytes of its memory for the card, with enough left for everybody else.
pub(super) fn ordinary_has(bytes: u64) -> bool {
    // SAFETY: a plain question with a structure that says how large it is.
    let said = unsafe {
        let mut all: MEMORYSTATUSEX = std::mem::zeroed();
        all.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut all) != 0).then_some(all)
    };
    said.is_some_and(|all| all.ullAvailPhys.min(all.ullAvailPageFile) >= bytes + OTHERS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_that_stays_too_full_sends_textures_beside_it_until_there_is_room() {
        const MIB: u64 = 1 << 20;
        let (mut card, begins) = (Fullness::default(), Instant::now());
        let mut at = |used: u64, second: u64| card.step([used * MIB, 7219 * MIB], begins + Duration::from_secs(second));
        assert!(!at(7219, 0) && !at(7219, 30), "full is not too full");
        assert!(!at(7283, 31) && !at(7283, 60), "nor is a little over");
        assert!(!at(7394, 61) && !at(7394, 63));
        assert!(!at(7000, 64) && !at(7394, 65) && !at(7394, 67), "it passed: anew");
        assert!(at(7394, 68));
        assert!(at(6900, 100) && at(6900, 200), "it only just fits");
        // Far over it does not wait so long.
        let mut far = Fullness::default();
        let mut soon = |used: u64, ms: u64| far.step([used * MIB, 7219 * MIB], begins + Duration::from_millis(ms));
        assert!(!soon(7600, 0) && !soon(7600, 400) && !soon(7000, 450) && !soon(7600, 500) && !soon(7600, 900) && soon(7600, 1000));
        assert!(at(6000, 201) && at(6000, 220));
        assert!(!at(6000, 221));
    }

    #[test]
    fn unasked_no_more_goes_than_has_to() {
        const MIB: i64 = 1 << 20;
        let memory = [7394 << 20, 7219 << 20];
        assert_eq!(left_by(memory, 0, false, true) / MIB, -239);
        assert!(left_by(memory, 0, true, true) < left_by(memory, 0, false, true), "who asks for it gets more room");
        assert_eq!(left_by(memory, 0, false, false), left(memory));
    }

    #[test]
    fn what_counts_least_makes_room_and_never_all_of_it() {
        const MIB: u64 = 1 << 20;
        // A player's RX 7600 while it drew 13 fps.
        let memory = [6170 * MIB, 6426 * MIB];
        let left = |behind: u64| left_by(memory, behind * MIB, false, true) / MIB as i64;
        assert_eq!([0, 100, 128, 278, 5000].map(left), [192; 5]);
        assert_eq!(left_by(memory, 278 * MIB, true, true), left_by(memory, 0, true, true), "who asks for more room gets it");
        // They come back unasked sooner than for those who asked.
        assert_eq!([(false, true), (true, true), (true, false), (false, false)].map(|(asked, over)| comfort_by(7, asked, over)), [COMFORT_CLOSE, 7, 7, 7]);
        assert_eq!([(false, true), (true, true), (true, false), (false, false)].map(|(asked, over)| lent_by(asked, over)), [LENT, 0, 0, 0]);
        const { assert!((LENT as u64) < CLOSEST) };
    }

    #[test]
    fn a_tenth_stays_free_and_half_a_gigabyte_at_the_least() {
        const GIB: u64 = 1 << 30;
        assert_eq!(left([4 * GIB, 10 * GIB]), 5 * GIB as i64);
        assert_eq!(left([4 * GIB, 4 * GIB]), -(FREE as i64));
        assert_eq!(left([GIB, 0]), -(GIB as i64));
    }

    #[test]
    fn lod_governor_steps_down_and_recovers_with_hysteresis() {
        const MIB: u64 = 1 << 20;
        let room = 7200 * MIB;
        let start = Instant::now();
        let mut g = LodGovernor::default();
        assert_eq!(g.step([room, room], start, false), None);
        assert_eq!(g.step([room - 200 * MIB, room], start, true), None);
        assert_eq!(g.step([room - 200 * MIB, room], start + Duration::from_secs(2), true), Some(0.85));
        assert_eq!(g.step([room + 100 * MIB, room], start + Duration::from_secs(3), true), None);
        assert_eq!(g.step([room + 100 * MIB, room], start + Duration::from_secs(4), true), Some(0.70));
        assert_eq!(g.step([room - 600 * MIB, room], start + Duration::from_secs(5), true), None);
        assert_eq!(g.step([room - 600 * MIB, room], start + Duration::from_secs(13), true), Some(0.85));
        assert_eq!(g.step([room - 600 * MIB, room], start + Duration::from_secs(14), true), None);
        assert_eq!(g.step([room - 600 * MIB, room], start + Duration::from_secs(22), true), Some(1.0));
    }
}
