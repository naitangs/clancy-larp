//! What the player wants of the engine's light: whether rays find anything, and which of its passes run (`docs/PC_RENDER.md`, "Light the player leaves
//! out").
//!
//! A pass is known by the sums of its programs ([`super::created::hash`]). One that is left out is not recorded, and what it writes stays as it was, so
//! a change counts from the next frame on. Which programs these are, and that a picture goes on without them, is from Clancy's `lighting_passes.rs` and
//! `rt_mode.rs` (GPL-3.0-or-later).
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};

use clancy_native_game::settings::Light;

use super::desc::Pipeline;

/// The light in the water's volume, in tiles.
const WATER: u8 = 1;
/// Shadows of far lights, by rays.
const DISTANT: u8 = 2;
/// The heap's defragmentation and the shimmering air.
const PASSES: u8 = 4;
/// What the frames before had of the layer one sees through: without rays glasses glow indoors with it.
const GLASS: u8 = 8;

const PARTS: [(u64, u8); 9] = [
    (0x5dc3_b259_8662_2949, WATER),
    (0x6f22_5b64_1c5b_0708, WATER),
    (0xa1b2_0bc4_7e3c_9597, DISTANT),
    (0xe8c9_6235_8d86_2e3f, DISTANT),
    (0x1782_9ac7_1aab_4e8d, DISTANT),
    (0xafee_a48b_bb99_13ad, DISTANT),
    (0x0238_4a60_fda6_f2d0, PASSES),
    (0x731a_3917_1b56_8298, PASSES),
    (0x3499_2f2b_65a7_89a5, GLASS),
];

/// Which of them the player leaves out.
static WITHOUT: AtomicU8 = AtomicU8::new(0);
/// Whether he wants rays to find anything.
static RAYS: AtomicBool = AtomicBool::new(true);
/// Without rays: whether reflections are estimated whatever their own setting says ("software").
static SOFTWARE: AtomicBool = AtomicBool::new(false);

/// The player chooses (nothing: as it usually is).
pub(crate) fn set(of: Light, value: Option<f64>) {
    let keep = value != Some(0.0);
    let part = match of {
        Light::Rays => {
            RAYS.store(value.is_none_or(|v| v == 1.0), Relaxed);
            return SOFTWARE.store(value == Some(2.0), Relaxed);
        }
        Light::ShadowLift => return super::laid::set_lift(value.unwrap_or(0.0) as f32),
        Light::Estimate | Light::Neutral | Light::Reflections | Light::Air | Light::Mirror | Light::Probes => return super::recorder::estimate::set(of, value),
        Light::RaysBuild | Light::RaysTriangles | Light::RaysCompaction => return,
        Light::DistantShadows => DISTANT,
        Light::Water => WATER,
        Light::Passes => PASSES,
    };
    if keep { WITHOUT.fetch_and(!part, Relaxed) } else { WITHOUT.fetch_or(part, Relaxed) };
}

/// Whether rays find anything in this run: as it was wanted when somebody first asked. (The engine takes the memory for what they find as it loads it.)
pub(super) fn rays() -> bool {
    static SAID: OnceLock<bool> = OnceLock::new();
    *SAID.get_or_init(|| {
        let traces = super::card::traces();
        let on = traces && RAYS.load(Relaxed) && std::env::var("CLANCY_NATIVE_RENDER_RAYS").map_or(true, |v| v.trim() != "0");
        if !traces {
            tracing::warn!("PC renderer: this card traces no rays out of ordinary programs (DXR 1.1): the game runs with ray tracing off");
        }
        if !on {
            tracing::info!("PC renderer: ray tracing is off: nothing is built for rays, and they find nothing");
            WITHOUT.fetch_or(GLASS, Relaxed);
            if std::env::var("CLANCY_AMBIENT_PROBES").is_ok_and(|v| v.trim() == "0") {
                super::recorder::estimate::set(Light::Probes, Some(0.0));
            }
        }
        on
    })
}

/// Reflections are estimated as well in this run, as it was wanted when somebody first asked.
pub(crate) fn software() -> bool {
    static SAID: OnceLock<bool> = OnceLock::new();
    *SAID.get_or_init(|| SOFTWARE.load(Relaxed) && !rays())
}

/// Which of the passes a pipeline belongs to.
pub(super) fn part_of(of: &Pipeline) -> u8 {
    part([of.compute, of.mesh, of.vertex, of.pixel])
}

fn part(programs: [Option<u64>; 4]) -> u8 {
    PARTS.iter().filter(|(hash, _)| programs.contains(&Some(*hash))).fold(0, |all, (_, part)| all | part)
}

/// Whether it is not recorded now.
pub(super) fn left_out(part: u8) -> bool {
    part != 0 && part & WITHOUT.load(Relaxed) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pass_is_left_out_while_the_player_wants_it() {
        let of = |hash| part([Some(hash), None, None, None]);
        let (water, far, other) = (of(PARTS[1].0), of(PARTS[3].0), of(1));
        assert_eq!((water, far, other), (WATER, DISTANT, 0));
        assert_eq!(part([None, None, Some(1), Some(PARTS[7].0)]), PASSES);
        let now = || [water, far, other].map(left_out);
        assert_eq!(now(), [false; 3]);
        set(Light::Water, Some(0.0));
        assert_eq!(now(), [true, false, false]);
        set(Light::DistantShadows, Some(0.0));
        set(Light::Water, None);
        assert_eq!(now(), [false, true, false]);
        set(Light::DistantShadows, Some(1.0));
        assert_eq!(now(), [false; 3]);
    }
}
