//! Small water (the shore, pools) keeps the console's pace at any frame rate.
//!
//! The title moves it on by a thirtieth of a second in every frame, whatever the frame took: at 60 frames a second its waves run twice as fast as on the
//! console, at 120 four times. The number stands in the function that does one water's two passes and is handed to both: to the first in a register, to
//! the second by its address. Both get the time since the last frame's water here, a thirtieth at the most, so that nothing jumps after a pause and
//! nothing changes under 30 frames a second.
//!
//! `CLANCY_NATIVE_WATER_CLOCK=0`: a thirtieth in every frame, as the title has it. Build 1.0.2.1 only; every call is compared before it is changed.
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

/// A direct call of the title's: where it is and what it calls.
struct Call {
    at: usize,
    to: usize,
}

impl Call {
    const fn bytes(&self) -> [u8; 5] {
        let [a, b, c, d] = (self.to.wrapping_sub(self.at + 5) as u32).to_le_bytes();
        [0xE8, a, b, c, d]
    }
}

/// All waters of a frame; one water's first pass and its second.
const FRAME: Call = Call { at: 0x262_66F3, to: 0x2E7_86F0 };
const FIRST: Call = Call { at: 0xAA_2A63, to: 0x88_D4F0 };
const SECOND: Call = Call { at: 0xAA_2A9A, to: 0xAA_2D40 };

/// The title's step in seconds, the most there is; and the least, for two frames that begin at once.
const MOST: f32 = 1.0 / 30.0;
const LEAST: f32 = 0.001;

/// This frame's step (the bits of an `f32`): set by the thread that then records the frame's waters.
static STEP: AtomicU32 = AtomicU32::new(MOST.to_bits());
static FRAME_TO: AtomicUsize = AtomicUsize::new(0);
static FIRST_TO: AtomicUsize = AtomicUsize::new(0);
static SECOND_TO: AtomicUsize = AtomicUsize::new(0);

fn step(before: Option<Instant>, now: Instant) -> f32 {
    before.map_or(MOST, |before| now.saturating_duration_since(before).as_secs_f32()).clamp(LEAST, MOST)
}

extern "system" fn frame(waters: usize, list: usize) -> usize {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let now = Instant::now();
    let before = LAST.lock().unwrap_or_else(|e| e.into_inner()).replace(now);
    STEP.store(step(before, now).to_bits(), Relaxed);
    // SAFETY: the function that was called here, with its arguments.
    unsafe { std::mem::transmute::<usize, extern "system" fn(usize, usize) -> usize>(FRAME_TO.load(Relaxed))(waters, list) }
}

/// The step is the fourth argument.
#[unsafe(naked)]
extern "system" fn first() {
    core::arch::naked_asm!("vmovss xmm3, dword ptr [rip + {step}]", "jmp qword ptr [rip + {to}]", step = sym STEP, to = sym FIRST_TO)
}

/// The fourth argument is the address of the caller's own number.
#[unsafe(naked)]
extern "system" fn second() {
    core::arch::naked_asm!("mov eax, dword ptr [rip + {step}]", "mov dword ptr [r9], eax", "jmp qword ptr [rip + {to}]", step = sym STEP, to = sym SECOND_TO)
}

/// # Safety
/// The image of build 1.0.2.1 is mapped at `base`, and nothing of it runs yet.
pub unsafe fn install(base: usize) {
    if !super::stays_on("CLANCY_NATIVE_WATER_CLOCK") {
        return;
    }
    // (The frame's first: alone it changes nothing, and without it the others hand on the title's own thirtieth.)
    for (call, to, hook) in
        [(FRAME, &FRAME_TO, frame as *const () as usize), (FIRST, &FIRST_TO, first as *const () as usize), (SECOND, &SECOND_TO, second as *const () as usize)]
    {
        to.store(base + call.to, Relaxed);
        // SAFETY: the caller's; a hook goes on to the function that was called, with its arguments but for the step.
        if let Err(why) = unsafe { clancy_native_loader::call_site(base + call.at, &call.bytes(), hook) } {
            tracing::warn!("the engine: small water keeps the title's step at {:#x}: {why}", call.at);
            return;
        }
    }
    tracing::info!("the engine: small water goes on by the time a frame took");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_second_of_water_takes_a_second_at_any_frame_rate() {
        for fps in [30, 45, 60, 144, 240] {
            let begins = Instant::now();
            let at = |n: u32| begins + Duration::from_secs(1) * n / fps;
            let all: f32 = (1..=fps).map(|n| step(Some(at(n - 1)), at(n))).sum();
            assert!((all - 1.0).abs() < 0.01, "{fps}: {all}");
        }
        let now = Instant::now();
        assert_eq!([step(None, now), step(Some(now), now + Duration::from_secs(5)), step(Some(now), now)], [MOST, MOST, LEAST]);
    }

    #[test]
    fn both_passes_are_handed_the_step_and_their_own_arguments() {
        extern "system" fn takes(a: usize, b: usize, c: usize, step: f32) -> u64 {
            (a * 100 + b * 10 + c) as u64 | u64::from(step.to_bits()) << 32
        }
        extern "system" fn reads(a: usize, b: usize, c: usize, step: *const f32) -> u64 {
            // SAFETY: the test's own number.
            takes(a, b, c, unsafe { *step })
        }
        FIRST_TO.store(takes as *const () as usize, Relaxed);
        SECOND_TO.store(reads as *const () as usize, Relaxed);
        STEP.store(0.0125f32.to_bits(), Relaxed);
        let mut theirs = MOST;
        // SAFETY: the two go on to the functions above, with these arguments.
        let got = unsafe {
            let first = std::mem::transmute::<*const (), extern "system" fn(usize, usize, usize, f32) -> u64>(first as *const ());
            let second = std::mem::transmute::<*const (), extern "system" fn(usize, usize, usize, *mut f32) -> u64>(second as *const ());
            [first(1, 2, 3, MOST), second(1, 2, 3, &mut theirs)]
        };
        assert_eq!(got, [123 | u64::from(0.0125f32.to_bits()) << 32; 2]);
    }

    #[test]
    #[ignore = "needs the game's executable (CLANCY_TEST_GAME_EXE)"]
    fn the_calls_are_the_builds() {
        let base = crate::engine::title_exe::mapped();
        for call in [FRAME, FIRST, SECOND] {
            // SAFETY: the copy.
            assert_eq!(unsafe { std::slice::from_raw_parts((base + call.at) as *const u8, 5) }, call.bytes(), "{:#x}", call.at);
        }
    }
}
