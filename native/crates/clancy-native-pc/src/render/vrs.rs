//! Hardware Variable Rate Shading (DX12 VRS Tier 1/2) applied selectively to
//! multi-RT G-Buffer passes when `vrs_enabled = on` or `CLANCY_NATIVE_VRS` is set.
//!
//! HUD/Scaleform, shadow cascades, depth prepass, lighting, reflections,
//! post-FX, and upscaling always stay at native `1x1` shading rate.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Off,
    Rate2x1,
    Rate1x2,
    Rate2x2,
}

static SETTING: AtomicBool = AtomicBool::new(false);
static ANNOUNCED: OnceLock<()> = OnceLock::new();

/// Updates the live VRS state from `settings.ini` (`vrs_enabled`).
pub(crate) fn set(on: bool) {
    SETTING.store(on, Relaxed);
}

fn parse_mode(raw: &str) -> Option<Mode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" => None,
        "0" | "off" | "false" | "no" | "1x1" => Some(Mode::Off),
        "1" | "on" | "true" | "yes" | "2x1" => Some(Mode::Rate2x1),
        "1x2" => Some(Mode::Rate1x2),
        "2x2" => Some(Mode::Rate2x2),
        other => {
            tracing::warn!("PC renderer: invalid CLANCY_NATIVE_VRS={other} (expected off, 2x1, 1x2, or 2x2); ignoring");
            None
        }
    }
}

fn env_override() -> Option<Mode> {
    static OVERRIDE: OnceLock<Option<Mode>> = OnceLock::new();
    *OVERRIDE.get_or_init(|| {
        let mode = std::env::var("CLANCY_NATIVE_VRS").ok().and_then(|v| parse_mode(&v));
        if let Some(m) = mode {
            tracing::info!("PC renderer: VRS override {m:?} (CLANCY_NATIVE_VRS)");
        }
        mode
    })
}

pub(super) fn mode() -> Mode {
    let active = env_override().unwrap_or_else(|| if SETTING.load(Relaxed) { Mode::Rate2x1 } else { Mode::Off });
    if active != Mode::Off {
        ANNOUNCED.get_or_init(|| {
            let tier = super::card::vrs_tier();
            tracing::info!(?active, tier, "PC renderer: hardware VRS enabled for multi-RT G-Buffer passes");
        });
    }
    active
}

pub(super) fn rate_for_mode(mode: Mode, colours: u32, has_depth: bool, tier: i32) -> D3D12_SHADING_RATE {
    if tier < D3D12_VARIABLE_SHADING_RATE_TIER_1.0 || !(colours >= 4 && has_depth) {
        return D3D12_SHADING_RATE_1X1;
    }
    match mode {
        Mode::Off => D3D12_SHADING_RATE_1X1,
        Mode::Rate2x1 => D3D12_SHADING_RATE_2X1,
        Mode::Rate1x2 => D3D12_SHADING_RATE_1X2,
        Mode::Rate2x2 => D3D12_SHADING_RATE_2X2,
    }
}

pub(super) fn rate_for(colours: u32, has_depth: bool, tier: i32) -> D3D12_SHADING_RATE {
    rate_for_mode(mode(), colours, has_depth, tier)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_modes_handles_all_tokens() {
        assert_eq!(parse_mode(""), None);
        for off in ["0", "off", " OFF ", "false", "no", "1x1"] {
            assert_eq!(parse_mode(off), Some(Mode::Off), "{off}");
        }
        for r21 in ["1", "on", " ON ", "true", "yes", "2x1"] {
            assert_eq!(parse_mode(r21), Some(Mode::Rate2x1), "{r21}");
        }
        assert_eq!(parse_mode("1x2"), Some(Mode::Rate1x2));
        assert_eq!(parse_mode("2x2"), Some(Mode::Rate2x2));
        assert_eq!(parse_mode("4x4"), None);
    }

    #[test]
    fn coarse_shading_applies_only_to_multi_rt_gbuffer_on_capable_cards() {
        let t1 = D3D12_VARIABLE_SHADING_RATE_TIER_1.0;
        let t2 = D3D12_VARIABLE_SHADING_RATE_TIER_2.0;
        for m in [Mode::Off, Mode::Rate2x1, Mode::Rate1x2, Mode::Rate2x2] {
            // Unsupported hardware always stays 1x1.
            assert_eq!(rate_for_mode(m, 6, true, 0), D3D12_SHADING_RATE_1X1);
            // HUD (1 target, no depth), shadows/depth (0 targets, depth), lighting (2 targets, depth) stay 1x1.
            assert_eq!(rate_for_mode(m, 1, false, t2), D3D12_SHADING_RATE_1X1);
            assert_eq!(rate_for_mode(m, 0, true, t2), D3D12_SHADING_RATE_1X1);
            assert_eq!(rate_for_mode(m, 2, true, t2), D3D12_SHADING_RATE_1X1);
            assert_eq!(rate_for_mode(m, 6, false, t2), D3D12_SHADING_RATE_1X1);
        }
        assert_eq!(rate_for_mode(Mode::Off, 6, true, t2), D3D12_SHADING_RATE_1X1);
        assert_eq!(rate_for_mode(Mode::Rate2x1, 6, true, t1), D3D12_SHADING_RATE_2X1);
        assert_eq!(rate_for_mode(Mode::Rate1x2, 4, true, t2), D3D12_SHADING_RATE_1X2);
        assert_eq!(rate_for_mode(Mode::Rate2x2, 6, true, t2), D3D12_SHADING_RATE_2X2);
    }
}
