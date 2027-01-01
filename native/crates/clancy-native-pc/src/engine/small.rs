//! The small changes: one function, one jump, one number each.
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};

use clancy_native_game::hooks::{Function, Hooks, Load};
use clancy_native_game::settings::ScreenEffect;

/// So many levels coarser than the engine asks for are the textures of the files.
static COARSER: AtomicU32 = AtomicU32::new(0);

/// The finest `levels` levels of every texture stay in the files, near and far.
pub fn leave_out_levels(levels: u32) {
    COARSER.store(levels.min(3), Relaxed);
}

/// In place of the engine's choice of how fine a texture is wanted: 3 (the finest) to 0, one less with every threshold that its distance (squared)
/// reaches. Each is one level.
extern "system" fn level(distance: f32, thresholds: *const f32, count: u32, scale: f32) -> u32 {
    let distance = distance * scale * super::texture_relief::farther();
    let thresholds = if count == 0 {
        &[]
    } else {
        // SAFETY: the engine's own `count` numbers.
        unsafe { std::slice::from_raw_parts(thresholds, count as usize) }
    };
    // (What cannot be compared counts as reached, as in the engine's.)
    let passed = thresholds.iter().position(|&t| t > distance).unwrap_or(thresholds.len());
    3u32.saturating_sub(passed as u32).saturating_sub(COARSER.load(Relaxed))
}

/// An object with some part nearer than the first threshold gets the finest level at once, without [`level`], so what the player leaves out never
/// reached what is closest. That way out goes on now to where the others ask for the level, with the distance where they have it.
mod nearest {
    pub(super) const AT: usize = 0x04F5_0211;
    // mov al, 3; add rsp, 0x1c8
    pub(super) const HAS: [u8; 9] = [0xB0, 0x03, 0x48, 0x81, 0xC4, 0xC8, 0x01, 0x00, 0x00];
    // vmovaps xmm0, xmm1; jmp ASKS
    pub(super) const GETS: [u8; 9] = [0xC5, 0xF8, 0x28, 0xC1, 0xE9, 0xD3, 0x00, 0x00, 0x00];
    #[cfg(test)]
    pub(super) const ASKS: usize = 0x04F5_02ED;
}

/// How far each of three kinds of reflected light reaches, for each quality of it: four numbers a kind, of which the engine divides by the difference
/// of the first two. For the finest quality, which neither console has, all of them are 1. It gets the middle one's.
mod reflections {
    pub(super) const TABLE: usize = 0x06B4_D760;
    const QUALITY: usize = 0x100;
    pub(super) const KINDS: [usize; 3] = [0x80, 0x90, 0xA0];
    pub(super) const MIDDLE: usize = TABLE + QUALITY;
    pub(super) const FINEST: usize = TABLE + 3 * QUALITY;
    pub(super) const HAS: [f32; 4] = [1.0; 4];
    pub(super) const GETS: [f32; 4] = [0.75, 1.0, 0.75, 0.75];
}

fn bytes(numbers: [f32; 4]) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes.chunks_exact_mut(4).zip(numbers).for_each(|(to, n)| to.copy_from_slice(&n.to_le_bytes()));
    bytes
}

/// # Safety
/// See [`super::install`].
unsafe fn reflections(base: usize) -> Result<(), String> {
    use reflections::*;
    for kind in KINDS {
        // SAFETY: the engine's own table, which nobody reads yet.
        let there = |at: usize| unsafe { ((base + at + kind) as *const [u8; 16]).read_unaligned() };
        // (A program made by an older version of ours has it already.)
        if there(MIDDLE) == bytes(GETS) && there(FINEST) == bytes(GETS) {
            continue;
        }
        if there(MIDDLE) != bytes(GETS) {
            return Err(format!("the engine: how far reflected light reaches at +{:#x} is another", MIDDLE + kind));
        }
        // SAFETY: by contract.
        unsafe { super::change(base, FINEST + kind, &bytes(HAS), &bytes(GETS), "how far reflected light reaches") }?;
    }
    Ok(())
}

/// The probes that light is gathered with have two grids: rays go out from one, and the filters behind them work on another that may be finer. How
/// far apart the second one's are is the quality's own number, but no more than a limit; and the engine writes the outcome over the limit (+0x6b4dc88).
/// The limit is 32, which is what every quality has but the finest, with 8. So once the finest had been chosen the second grid stayed at 8 for good,
/// sixteen times as many probes as rays go out for: shade was dark and dotted, and frames took half as long again. The limit is a number in the code now.
/// (No console lets anybody choose while the game runs.)
///
/// And a ray names its probe with 16 bits (the programs that trace and shade take a ray's word apart as `probe | ray << 16`). At the finest quality,
/// which neither console has, there is a probe for every 8 pixels: 57,600 of them at 2560x1440, the largest picture a console draws, but 76,960 at
/// 2960x1664 and 129,600 at 3840x2160. The rays of all past 65,536 went to the first ones again, and the lower part of the picture had no light but
/// that of lamps: from row 1417 of 1664, from row 1092 of 2160. So there they are 16 pixels apart ([`probes::apart`]): the size of the tiles the
/// engine looks for a probe's place in, and at 3840x2160 as many to the picture as at 1920x1080.
mod probes {
    use super::*;

    pub(super) const LIMIT_READ: usize = 0x01EE_803F;
    // mov r15d, [rip + ..]
    pub(super) const HAS: [u8; 7] = [0x44, 0x8B, 0x3D, 0x42, 0x5C, 0xC6, 0x04];
    // mov r15d, 32; nop
    pub(super) const GETS: [u8; 7] = [0x41, 0xBF, 32, 0, 0, 0, 0x90];

    /// The engine's function that makes the probes' buffers for a picture's size and a quality. It takes one pointer and answers nothing.
    pub(super) const SETUP: Function = Function { rva: 0x01EE_7BC0, entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55], rip_relative: &[] };
    /// What it asks for the picture's two sides, with the same pointer.
    const SIDES: [usize; 2] = [0x007B_4DC0, 0x007B_4D80];
    /// The finest quality's own numbers: how many pixels apart the probes are, and how many lie at one place, one behind the other.
    pub(super) const HOW_FAR: usize = reflections::FINEST;
    pub(super) const OWN: [u32; 2] = [8, 1];
    /// So many can be told apart.
    const MOST: u64 = 1 << 16;

    pub(super) static ENGINES: AtomicUsize = AtomicUsize::new(0);
    static BASE: AtomicUsize = AtomicUsize::new(0);

    /// How far apart they are in a picture with these sides: what the quality asks for, or the next of the engine's distances with which a ray can
    /// name every one.
    pub(super) fn apart([own, deep]: [u32; 2], sides: [u32; 2]) -> u32 {
        let all = |by: u32| sides.iter().map(|side| u64::from(side.div_ceil(by))).product::<u64>() * u64::from(deep);
        [own, 16, 32].into_iter().find(|&by| by >= own && all(by) <= MOST).unwrap_or(32)
    }

    extern "system" fn made(reset: usize) {
        let base = BASE.load(Acquire);
        // SAFETY: the engine's functions with the pointer it gave, as it calls them itself first thing; its own number, on a page it writes to, which
        // only the function below reads.
        let (sides, far) = unsafe {
            let side = |at: usize| std::mem::transmute::<usize, extern "system" fn(usize) -> u32>(base + at)(reset);
            (SIDES.map(side), &*((base + HOW_FAR) as *const AtomicU32))
        };
        let by = apart(OWN, sides);
        if far.swap(by, Relaxed) != by {
            tracing::info!("the engine: at the finest quality the light's probes are {by} pixels apart now, for a picture of {} by {}", sides[0], sides[1]);
        }
        // SAFETY: the function whose place this took, with its own argument.
        unsafe { std::mem::transmute::<usize, extern "system" fn(usize)>(ENGINES.load(Acquire))(reset) }
    }

    /// # Safety
    /// See [`super::super::install`].
    pub(super) unsafe fn install(base: usize) -> Result<(), String> {
        const WHAT: &str = "how far apart the light's probes are";
        // SAFETY: the engine's code and its own table, which nobody runs or reads yet.
        unsafe {
            super::super::change(base, LIMIT_READ, &HAS, &GETS, WHAT)?;
            let there = ((base + HOW_FAR) as *const [u32; 2]).read_unaligned();
            if there != OWN {
                return Err(format!("the engine: {WHAT} at +{HOW_FAR:#x} is another: {there:?}"));
            }
            BASE.store(base, Release);
            super::super::before(base, &SETUP, made as *const () as usize, &ENGINES, WHAT)
        }
    }
}

/// The sun's shadows are drawn in four layers around the camera, which end some 3, 11, 40 and 160 metres from it. The hour and the weather ask for all
/// four, but the consoles' profiles (both) allow three. Buildings were not drawn into the last one then, and whatever was more than 40 metres away
/// stood in the sun: the shadow of a tall building ended in a line across the road. Without rays there are all four now. (With rays, which can trace
/// the sun's shadows instead, the profile's number stays.) Where a mod has changed the place, its change stays.
///
/// # Safety
/// See [`super::install`].
unsafe fn sun_layers(base: usize, profiles: &Load, rays: bool) -> Result<(), String> {
    if rays {
        return Ok(());
    }
    // SAFETY: by contract.
    unsafe { super::mend(base, profiles.rva, profiles.old, profiles.new, "how far the sun's shadows reach") }
}

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize, hooks: &'static Hooks) -> Result<(), String> {
    let band = super::known(hooks.stream_band, "the textures' levels")?;
    let layers = super::known(hooks.sun_shadow_layers.as_ref(), "how far the sun's shadows reach")?;
    // SAFETY: by contract.
    unsafe {
        clancy_native_loader::replace(base + band.rva, band.entry, level as *const () as usize)
            .map_err(|e| format!("the engine: the textures' levels at +{:#x}: {e}", band.rva))?;
        super::change(base, nearest::AT, &nearest::HAS, &nearest::GETS, "the nearest textures' levels")?;
        // (The camera's turn between two frames, which the engine holds down to a few degrees, is [`super::picture_fixes`]'.)
        sun_layers(base, layers, crate::render::rays())?;
        reflections(base)?;
        probes::install(base)?;
    }
    if !crate::settings::screen_effect_kept(ScreenEffect::AimVignette) {
        // The dark edges when the player aims or moves fast: both jumps around them are always taken.
        let edges = super::known(hooks.aim_vignette.as_ref(), "the dark edges")?;
        for (jump, (rva, code)) in edges.jumps().into_iter().zip(edges.guards) {
            // SAFETY: the engine's code, which nobody runs yet.
            if unsafe { std::slice::from_raw_parts((base + rva) as *const u8, code.len()) } != code {
                return Err(format!("the engine: the dark edges at +{rva:#x} are others"));
            }
            let old = &code[code.len() - 2..];
            // SAFETY: by contract: `jne` becomes `jmp` to the same place.
            unsafe { super::change(base, jump, old, &[0xEB, old[1]], "the dark edges") }?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn textures_are_as_fine_as_the_engine_asks_less_what_the_player_leaves_out() {
        let t = [100.0, 400.0, 1600.0];
        let levels = |scale| [0.0, 99.0, 100.0, 400.0, 1e9, f32::NAN].map(|d| level(d, t.as_ptr(), 3, scale));
        assert_eq!(levels(1.0), [3, 3, 2, 1, 0, 0]);
        assert_eq!(levels(4.0), [3, 2, 1, 0, 0, 0]);
        assert_eq!(level(5.0, std::ptr::null(), 0, 1.0), 3);
        leave_out_levels(1);
        assert_eq!(levels(1.0), [2, 2, 1, 0, 0, 0]);
        leave_out_levels(0);
    }

    #[test]
    fn the_nearest_textures_ask_for_their_level_too() {
        let jump = i32::from_le_bytes(nearest::GETS[5..].try_into().unwrap()) as isize;
        assert_eq!((nearest::AT + nearest::GETS.len()).wrapping_add_signed(jump), nearest::ASKS);
        assert_eq!(nearest::GETS[4], 0xE9);
    }

    #[test]
    fn a_ray_can_name_every_probe() {
        let finest = |w, h| probes::apart(probes::OWN, [w, h]);
        for (w, h, by) in [
            (1280, 720, 8),
            (1920, 1080, 8),
            (2560, 1440, 8),
            (2048, 2048, 8),
            (2048, 2049, 16),
            (2960, 1664, 16),
            (3440, 1440, 16),
            (3840, 2160, 16),
            (5120, 2160, 16),
            (7680, 4320, 32),
        ] {
            assert_eq!(finest(w, h), by, "{w} by {h}");
            assert!(w.div_ceil(by) * h.div_ceil(by) <= 65536);
        }
        // What the other qualities ask for stays.
        assert_eq!([[3840, 2160], [7680, 4320]].map(|sides| probes::apart([32, 4], sides)), [32; 2]);
    }

    #[test]
    fn the_suns_shadows_have_all_their_layers_without_rays() {
        // (A stand-in for the program, with the jump a little way in.)
        let jump = Load { rva: 0x20, old: &[0x75, 0x1E], new: &[0xEB, 0x1E] };
        let mut image = vec![0x90u8; 0x100];
        image[0x20..0x22].copy_from_slice(jump.old);
        let (before, base) = (image.clone(), image.as_mut_ptr() as usize);
        // SAFETY: this test's own memory.
        unsafe { sun_layers(base, &jump, true) }.unwrap();
        assert!(image == before, "with rays the profile's number stays");
        // SAFETY: as above.
        unsafe { sun_layers(base, &jump, false) }.unwrap();
        assert_eq!(image[0x20..0x22], *jump.new);
        image[0x20..0x22].copy_from_slice(jump.old);
        assert!(image == before, "nothing else changes");
        // What a mod has put there stays, and the game starts.
        image[0x21] ^= 1;
        let changed = image.clone();
        // SAFETY: as above.
        unsafe { sun_layers(base, &jump, false) }.unwrap();
        assert!(image == changed, "a mod's change stays");
    }

    #[test]
    fn the_finest_reflections_reach_as_far_as_the_middle_ones() {
        // (A stand-in for the program, whose table lies far in.)
        let mut image = vec![0u8; reflections::TABLE + 0x400];
        let base = image.as_mut_ptr() as usize;
        let row = |quality: usize, kind: usize| reflections::TABLE + quality * 0x100 + kind;
        for kind in reflections::KINDS {
            image[row(1, kind)..][..16].copy_from_slice(&bytes(reflections::GETS));
            image[row(3, kind)..][..16].copy_from_slice(&bytes(reflections::HAS));
        }
        let before = image.clone();
        // SAFETY: this test's own memory. (Twice: the second time there is nothing left to do.)
        unsafe { reflections(base).and_then(|()| reflections(base)) }.unwrap();
        for kind in reflections::KINDS {
            assert_eq!(image[row(3, kind)..][..16], bytes(reflections::GETS));
            image[row(3, kind)..][..16].copy_from_slice(&bytes(reflections::HAS));
        }
        assert!(image == before, "nothing else changes");
        // Another table is not touched.
        image[row(3, 0x90)] ^= 1;
        // SAFETY: as above.
        assert!(unsafe { reflections(base) }.is_err());
    }
}
