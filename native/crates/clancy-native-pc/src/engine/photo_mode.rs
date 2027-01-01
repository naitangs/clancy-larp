//! Preserves sun/local shadow framing and still-frame RT reflection/GI convergence in Photo Mode.
//!
//! Two retail engine behaviors reduce Photo Mode visual quality compared to gameplay or normal pause:
//! 1. `IsPhotoOrCutsceneBubble` (`+0x002E_EE20`) returns `1` for Photo Mode as well as cutscenes,
//!    so `BubbleHelper` (`+0x002E_E3F0`) and three local-shadow branches (`+0x0010_C746`,
//!    `+0x0010_DBAC`, `+0x0010_DC3B`) switch shadows to a player-ped cutscene bubble instead of
//!    following the free Photo Mode camera.
//! 2. `0x14162E6DE` forces `g_IsStillFrame[slot]` to `0` while `*CPhotoModeMgr == 2`. Leaving that
//!    byte alone avoids freezing the engine's TAA/upscaler (`+0x017B_E789`), while hooking the
//!    `IsStillFrame()` helper (`+0x0520_53D0`) lets its nine Stochastic RT Reflections and RTGI
//!    callers converge to their full still-frame sample budgets whenever the Photo Mode camera is
//!    stationary and history is intact (`g_KeepHistory[slot] == 1`).
//!
//! `CLANCY_PHOTO_MODE_QUALITY=0` leaves the engine's original Photo Mode shadow and still-frame
//! paths untouched.
use std::sync::atomic::{AtomicUsize, Ordering::*};

/// `BubbleHelper(out_sphere, out_scale, arg2, out_flag) -> u8` (`+0x002E_E3F0`).
const BUBBLE_HELPER_RVA: usize = 0x002E_E3F0;
const BUBBLE_HELPER_ENTRY: [u8; 19] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0xE8, 0x08, 0x00, 0x00,
];
/// Globals cleared on `BubbleHelper`'s no-bubble exit (`+0x002E_E427..+0x002E_E438`).
const BUBBLE_BLEND_RVA: usize = 0x084D_DD7C;
const BUBBLE_ACTIVE_RVA: usize = 0x084D_DD90;

/// `IsPhotoOrCutsceneBubble() -> bool` (`+0x002E_EE20`): cutscenes return `1` before the
/// Photo Mode check at `+0x002E_EE3D` (`jne +7`), which we nop out so cutscenes stay untouched.
const IS_PHOTO_OR_CUT_BUBBLE_RVA: usize = 0x002E_EE20;
const IS_PHOTO_OR_CUT_BUBBLE_BYTES: [u8; 42] = [
    0x48, 0x83, 0xEC, 0x28, 0xE8, 0xB7, 0x52, 0xEC, 0x04, 0x84, 0xC0, 0x75, 0x19, 0x48, 0x8B, 0x05, 0xCC, 0xE1, 0xD3, 0x09, 0x8B, 0x08, 0xE8, 0xA5, 0xD3,
    0xBF, 0x04, 0x84, 0xC0, 0x75, 0x07, 0x31, 0xC0, 0x48, 0x83, 0xC4, 0x28, 0xC3, 0xB0, 0x01, 0xEB, 0xF7,
];
const PHOTO_BUBBLE_JNE_RVA: usize = 0x002E_EE3D;
const PHOTO_BUBBLE_JNE_OLD: [u8; 2] = [0x75, 0x07];
const PHOTO_BUBBLE_JNE_NEW: [u8; 2] = [0x90, 0x90];

/// `IsStillFrame() -> bool` thunk (`+0x0520_53D0`: `jmp +0x0520_53E0`).
const IS_STILL_FRAME_JMP_RVA: usize = 0x0520_53D0;
const IS_STILL_FRAME_JMP_CODE: [u8; 5] = [0xE9, 0x0B, 0x00, 0x00, 0x00];
const IS_STILL_FRAME_BODY_RVA: usize = 0x0520_53E0;
const IS_STILL_FRAME_BODY_CODE: [u8; 16] = [0x56, 0x48, 0x83, 0xEC, 0x20, 0x8B, 0x05, 0x41, 0x37, 0xC0, 0x01, 0x65, 0x48, 0x8B, 0x0C, 0x25];
const IS_STILL_FRAME_TAIL_RVA: usize = 0x0520_5441;
const IS_STILL_FRAME_TAIL_CODE: [u8; 27] = [
    0x48, 0x8D, 0x05, 0x70, 0xB8, 0x00, 0x05, 0x48, 0x63, 0x04, 0x01, 0x48, 0x8D, 0x0D, 0xED, 0x51, 0x45, 0x02, 0x8A, 0x04, 0x08, 0x48, 0x83, 0xC4, 0x20,
    0x5E, 0xC3,
];

/// Static `.bss` flags byte updated each frame at `+0x073D2B0` from `*CPhotoModeMgr == 2` (bit 5).
const PHOTO_BIT5_FN_RVA: usize = 0x0088_5D90;
const PHOTO_BIT5_FN_CODE: [u8; 12] = [0x8A, 0x05, 0x86, 0x71, 0x7A, 0x09, 0x24, 0x20, 0xC0, 0xE8, 0x05, 0xC3];
const PHOTO_MODE_FLAGS_RVA: usize = 0x0A02_CF1C;
const PHOTO_MODE_BIT: u8 = 0x20;

/// Per-frame 4x4 camera delta matrix store (`+0x0162_E667`) and its globals.
const CAM_DELTA_STORE_RVA: usize = 0x0162_E667;
const CAM_DELTA_STORE_CODE: [u8; 24] = [
    0x48, 0x8D, 0x05, 0xF2, 0xBC, 0x02, 0x06, 0xC5, 0xF8, 0x29, 0x3C, 0x07, 0xC5, 0xF8, 0x29, 0x74, 0x07, 0x10, 0xC5, 0x78, 0x29, 0x64, 0x07, 0x20,
];
const CAM_DELTA_MATRIX_RVA: usize = 0x0765_A360;
const KEEP_HISTORY_RVA: usize = 0x0765_A642;
const SLOT_TABLE_RVA: usize = 0x0A21_0CB8;
const SLOT_NORMAL_RVA: usize = SLOT_TABLE_RVA + 0x58;
const SLOT_ALT_RVA: usize = SLOT_TABLE_RVA + 0x5C;
const THREAD_FLAGS_OFFSET: usize = 0x12D8;
const THREAD_ALT_SLOT_MASK: u32 = 0x26;
/// Same tolerance as `[0x145FC6F00]` in the engine's stillness test (`+0x0163_05AD`).
const STILL_EPS: f32 = 1e-6;

static BASE: AtomicUsize = AtomicUsize::new(0);
static BUBBLE_HELPER_ORIG: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn photo_mode_active(base: usize) -> bool {
    // SAFETY: static `.bss` byte in the verified retail image; zero pointer chasing.
    unsafe { (((base + PHOTO_MODE_FLAGS_RVA) as *const u8).read_volatile() & PHOTO_MODE_BIT) != 0 }
}

#[inline]
fn slot_rva_for_flags(flags: u32) -> usize {
    if (flags & THREAD_ALT_SLOT_MASK) != 0 { SLOT_ALT_RVA } else { SLOT_NORMAL_RVA }
}

fn is_identity_matrix(mat: &[f32; 16], eps: f32) -> bool {
    for r in 0..4 {
        for c in 0..4 {
            let expected = if r == c { 1.0 } else { 0.0 };
            let diff = (mat[r * 4 + c] - expected).abs();
            // Negated comparison rejects NaN cleanly.
            if !(diff <= eps) {
                return false;
            }
        }
    }
    true
}

extern "system" fn bubble_helper_detour(out_sphere: *mut [f32; 4], out_scale: *mut f32, arg2: f32, out_flag: *mut u8) -> u8 {
    let base = BASE.load(Acquire);
    if base != 0 && photo_mode_active(base) {
        // Mirror the engine's no-bubble exit (`+0x002E_E427..+0x002E_E438` -> `+0x002E_EAFD`).
        // SAFETY: writable `.bss` globals and caller-provided `out_scale` pointer in the verified build.
        unsafe {
            ((base + BUBBLE_BLEND_RVA) as *mut u32).write(0);
            ((base + BUBBLE_ACTIVE_RVA) as *mut u8).write(0);
            if !out_scale.is_null() {
                out_scale.write(1.0);
            }
        }
        return 0;
    }
    type Original = extern "system" fn(*mut [f32; 4], *mut f32, f32, *mut u8) -> u8;
    // SAFETY: `install` stored the trampoline with this exact Win64 ABI.
    let original: Original = unsafe { std::mem::transmute(BUBBLE_HELPER_ORIG.load(Acquire)) };
    original(out_sphere, out_scale, arg2, out_flag)
}

extern "system" fn is_still_frame_hook() -> u8 {
    let base = BASE.load(Acquire);
    if base == 0 {
        return 0;
    }
    // SAFETY: verified body at `IS_STILL_FRAME_BODY_RVA` with zero arguments.
    let original: extern "system" fn() -> u8 = unsafe { std::mem::transmute(base + IS_STILL_FRAME_BODY_RVA) };
    let stock = original();
    if stock != 0 {
        return stock;
    }
    if !photo_mode_active(base) {
        return 0;
    }
    let tb = super::thread_block();
    if tb == 0 {
        return 0;
    }
    // SAFETY: all offsets match `+0x0520_540D..+0x0520_5453` and `+0x0162_E667` on the verified retail build.
    unsafe {
        let flags = ((tb + THREAD_FLAGS_OFFSET) as *const u32).read();
        let slot = ((base + slot_rva_for_flags(flags)) as *const i32).read();
        if !(0..2).contains(&slot) {
            return 0;
        }
        let slot = slot as usize;
        if ((base + KEEP_HISTORY_RVA + slot) as *const u8).read_volatile() != 1 {
            return 0;
        }
        let mat = ((base + CAM_DELTA_MATRIX_RVA + slot * 0x40) as *const [f32; 16]).read_unaligned();
        u8::from(is_identity_matrix(&mat, STILL_EPS))
    }
}

/// Installs the Photo Mode shadow-bubble and RT/GI still-frame patches before the title starts.
///
/// # Safety
/// The verified retail program is mapped at `base` and nothing of it runs yet.
pub(super) unsafe fn install(hash: &str, base: usize) {
    if hash != crate::title::BUILD || !super::stays_on("CLANCY_PHOTO_MODE_QUALITY") {
        return;
    }
    // SAFETY: by contract.
    match unsafe { put(base) } {
        Ok(()) => tracing::info!("the engine: Photo Mode keeps camera-centered shadows and still-frame RT/GI convergence (CLANCY_PHOTO_MODE_QUALITY)"),
        Err(why) => tracing::warn!("the engine: Photo Mode keeps stock shadow bubbles and still-frame behavior: {why}"),
    }
}

/// Whether the program at `base` has these bytes there.
fn matches(base: usize, at: usize, bytes: &[u8]) -> bool {
    // SAFETY: code of the mapped program (the caller of [`install`]).
    unsafe { std::slice::from_raw_parts((base + at) as *const u8, bytes.len()) == bytes }
}

/// # Safety
/// As [`install`].
unsafe fn put(base: usize) -> Result<(), String> {
    let guards: [(usize, &[u8]); 6] = [
        (BUBBLE_HELPER_RVA, &BUBBLE_HELPER_ENTRY),
        (IS_PHOTO_OR_CUT_BUBBLE_RVA, &IS_PHOTO_OR_CUT_BUBBLE_BYTES),
        (IS_STILL_FRAME_JMP_RVA, &IS_STILL_FRAME_JMP_CODE),
        (IS_STILL_FRAME_BODY_RVA, &IS_STILL_FRAME_BODY_CODE),
        (IS_STILL_FRAME_TAIL_RVA, &IS_STILL_FRAME_TAIL_CODE),
        (PHOTO_BIT5_FN_RVA, &PHOTO_BIT5_FN_CODE),
    ];
    for (at, bytes) in guards.into_iter().chain([(CAM_DELTA_STORE_RVA, &CAM_DELTA_STORE_CODE[..])]) {
        if !matches(base, at, bytes) {
            return Err(format!("the program is another at +{at:#x}"));
        }
    }
    BASE.store(base, Release);
    // SAFETY: all guard bytes matched and nothing of the title runs yet.
    unsafe {
        clancy_native_loader::detour(
            base + BUBBLE_HELPER_RVA,
            &BUBBLE_HELPER_ENTRY,
            &[],
            bubble_helper_detour as *const () as usize,
            &BUBBLE_HELPER_ORIG,
        )
        .map_err(|e| format!("BubbleHelper detour: {e}"))?;
        clancy_native_loader::patch(base + PHOTO_BUBBLE_JNE_RVA, &PHOTO_BUBBLE_JNE_OLD, &PHOTO_BUBBLE_JNE_NEW)
            .map_err(|e| format!("IsPhotoOrCutsceneBubble patch: {e}"))?;
        clancy_native_loader::jmp_site(base + IS_STILL_FRAME_JMP_RVA, &IS_STILL_FRAME_JMP_CODE, is_still_frame_hook as *const () as usize)
            .map_err(|e| format!("IsStillFrame hook: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> [f32; 16] {
        [
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            0.0, 0.0, 0.0, 1.0,
        ]
    }

    #[test]
    fn identity_check_matches_engine_tolerance_and_rejects_nan() {
        assert!(is_identity_matrix(&identity(), STILL_EPS));

        let mut tiny = identity();
        tiny[0] = 1.0 + 5e-7;
        tiny[12] = -5e-7;
        assert!(is_identity_matrix(&tiny, STILL_EPS));

        let mut rotated = identity();
        rotated[0] = 0.99999;
        rotated[1] = 0.00447;
        assert!(!is_identity_matrix(&rotated, STILL_EPS));

        let mut moved = identity();
        moved[12] = 2e-6;
        assert!(!is_identity_matrix(&moved, STILL_EPS));

        let mut nan = identity();
        nan[15] = f32::NAN;
        assert!(!is_identity_matrix(&nan, STILL_EPS));
    }

    #[test]
    fn slot_rva_matches_thread_flag_mask() {
        assert_eq!(slot_rva_for_flags(0x00), SLOT_NORMAL_RVA);
        assert_eq!(slot_rva_for_flags(0x01), SLOT_NORMAL_RVA);
        assert_eq!(slot_rva_for_flags(0x02), SLOT_ALT_RVA);
        assert_eq!(slot_rva_for_flags(0x04), SLOT_ALT_RVA);
        assert_eq!(slot_rva_for_flags(0x20), SLOT_ALT_RVA);
        assert_eq!(slot_rva_for_flags(0x26), SLOT_ALT_RVA);
    }

    #[test]
    fn the_places_belong_together() {
        let rel = |at: usize, bytes: &[u8], disp_at: usize, len: usize| {
            let disp = i32::from_le_bytes(bytes[disp_at..disp_at + 4].try_into().unwrap()) as isize;
            (at + len).wrapping_add_signed(disp)
        };
        assert_eq!(rel(IS_STILL_FRAME_JMP_RVA, &IS_STILL_FRAME_JMP_CODE, 1, 5), IS_STILL_FRAME_BODY_RVA);
        assert_eq!(rel(PHOTO_BIT5_FN_RVA, &PHOTO_BIT5_FN_CODE, 2, 6), PHOTO_MODE_FLAGS_RVA);
        assert_eq!(rel(CAM_DELTA_STORE_RVA, &CAM_DELTA_STORE_CODE, 3, 7), CAM_DELTA_MATRIX_RVA);
        assert_eq!(rel(IS_STILL_FRAME_TAIL_RVA, &IS_STILL_FRAME_TAIL_CODE, 3, 7), SLOT_TABLE_RVA);
        assert_eq!(rel(IS_STILL_FRAME_TAIL_RVA + 11, &IS_STILL_FRAME_TAIL_CODE[11..], 3, 7) + 2, KEEP_HISTORY_RVA);
        assert_eq!(&IS_PHOTO_OR_CUT_BUBBLE_BYTES[PHOTO_BUBBLE_JNE_RVA - IS_PHOTO_OR_CUT_BUBBLE_RVA..][..2], &PHOTO_BUBBLE_JNE_OLD);
    }

    #[test]
    #[ignore = "needs the game's executable (CLANCY_TEST_GAME_EXE)"]
    fn the_places_are_the_programs() {
        let base = crate::engine::title_exe::mapped();
        // SAFETY: the program of this build, of which nothing ever runs.
        unsafe {
            put(base).unwrap();
            assert_eq!(std::slice::from_raw_parts((base + PHOTO_BUBBLE_JNE_RVA) as *const u8, 2), &PHOTO_BUBBLE_JNE_NEW);
            assert!(put(base).unwrap_err().contains("+0x2ee3f0"), "it is another one now");
        }
    }
}
