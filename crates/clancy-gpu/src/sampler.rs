//! Samplers as the host describes them, from the console's sampler
//! description (`CreateSamplerX`), which names the hardware's sampler
//! fields. (Immediate samplers in shader code come decoded with the
//! translation.)

use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;

/// The fields both forms share.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fields {
    /// Point 0, bilinear 1, anisotropic point 2, anisotropic bilinear 3.
    mag: u32,
    min: u32,
    /// None 0, point 1, linear 2.
    mip: u32,
    /// Plain 0, minimum 1, maximum 2.
    mode: u32,
    /// Host address modes.
    address: [u32; 3],
    anisotropy: u32,
    /// Host comparison function.
    compare: u32,
    min_lod: f32,
    max_lod: f32,
    bias: f32,
    border: [f32; 4],
}

impl Fields {
    /// The host's description, every field within what the host takes
    /// (a value out of its range is undefined behaviour to the driver, or
    /// a refused sampler, and the console's words may hold any bits).
    /// `aniso_point_mip`: the host filters anisotropically with point mips
    /// ([`aniso_point_mip`]).
    fn host(&self, aniso_point_mip: bool) -> D3D12_SAMPLER_DESC {
        let linear = |f: u32| u32::from(f == 1 || f == 3);
        // The console's point sampling is anisotropic point on both axes:
        // at 1x that is one point tap. The host's anisotropic filter would
        // blend the texels beside it and take linear mips, so it is made a
        // point filter with the sampler's own mip filter.
        let point_1x = self.mag == 2 && self.min == 2 && self.anisotropy <= 1;
        let aniso = !point_1x && (self.mag >= 2 || self.min >= 2);
        // The console compares when the instruction says so, with the
        // sampler's function; the host needs a comparison sampler for that.
        // A sampler given a real test (less ... greater-or-equal) is one;
        // never, always and none are plain samplers.
        const LESS: u32 = 2;
        const GREATER_EQUAL: u32 = 7;
        let compares = (LESS..=GREATER_EQUAL).contains(&self.compare);
        let reduction = match self.mode {
            1 => 2,
            2 => 3,
            _ => u32::from(compares),
        };
        let filter = if aniso {
            // Anisotropic with the console's point mips (0x54) where the
            // host has that filter; else, and for linear mips, with linear
            // mips (0x55), the one every host has.
            0x54 | u32::from(self.mip == 2 || !aniso_point_mip)
        } else {
            linear(self.min) << 4 | linear(self.mag) << 2 | u32::from(self.mip == 2)
        };
        let min_lod = lod(self.min_lod, 0.0);
        // Without a mip filter the console samples the level at the least
        // LOD only; else the most is never below the least.
        let max_lod = if self.mip == 0 { min_lod } else { lod(self.max_lod, min_lod).max(min_lod) };
        let mut desc = D3D12_SAMPLER_DESC {
            Filter: D3D12_FILTER((reduction << 7 | filter) as i32),
            AddressU: address(self.address[0]),
            AddressV: address(self.address[1]),
            AddressW: address(self.address[2]),
            MipLODBias: if self.bias.is_nan() {
                0.0
            } else {
                self.bias.clamp(D3D12_MIP_LOD_BIAS_MIN, D3D12_MIP_LOD_BIAS_MAX)
            },
            MaxAnisotropy: if aniso {
                raised_anisotropy(reduction, self.anisotropy.clamp(1, 16), anisotropy_floor())
            } else {
                1
            },
            // (Read by comparison samplers only.)
            ComparisonFunc: if reduction == 1 {
                D3D12_COMPARISON_FUNC(self.compare as i32)
            } else {
                D3D12_COMPARISON_FUNC_NEVER
            },
            // The host takes border components from 0 to 1.
            BorderColor: self.border.map(|c| {
                if c.is_nan() {
                    0.0
                } else {
                    c.clamp(D3D12_MIN_BORDER_COLOR_COMPONENT, D3D12_MAX_BORDER_COLOR_COMPONENT)
                }
            }),
            MinLOD: min_lod,
            MaxLOD: max_lod,
        };
        apply_anisotropy_override(&mut desc);
        desc
    }
}

/// `CLANCY_ANISOTROPY` as the NVIDIA override reads it: `0`, `off`, `title` (and the other
/// off words) leave the console's anisotropy, `1..=16` (an `x` after it is taken) the least the
/// world's samplers take; unset or empty, `None` (the NVIDIA default, 16).
fn parse_anisotropy(val: Option<&str>) -> Option<u32> {
    let raw = val.map(str::trim).filter(|s| !s.is_empty())?;
    if matches!(raw.to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no" | "title") {
        return Some(0);
    }
    if let Ok(n) = raw.trim_end_matches(['x', 'X']).parse::<u32>()
        && n >= 1
    {
        return Some(n.min(16));
    }
    static WARNED: OnceLock<()> = OnceLock::new();
    WARNED.get_or_init(|| {
        tracing::warn!(value = raw, "samplers: CLANCY_ANISOTROPY is no number from 0 to 16; the host's default holds");
    });
    None
}

/// The least anisotropy of [`apply_anisotropy_override`], which also makes mipmapped trilinear
/// samplers anisotropic: on NVIDIA hosts ([`clancy_shader::emit::host_nvidia`]) the one asked,
/// else 16; on other cards none, whatever is asked, so that their picture stays as it was (an
/// asked anisotropy raises there only the samplers the title makes anisotropic,
/// [`anisotropy_floor`], as before).
fn target_anisotropy() -> u32 {
    static TARGET: OnceLock<u32> = OnceLock::new();
    *TARGET.get_or_init(|| {
        target_for(clancy_shader::emit::host_nvidia(), std::env::var("CLANCY_ANISOTROPY").ok().as_deref())
    })
}

/// [`target_anisotropy`] for a host that is NVIDIA's or not and the switch's value.
fn target_for(nvidia: bool, asked: Option<&str>) -> u32 {
    if !nvidia {
        return 0;
    }
    parse_anisotropy(asked).unwrap_or(16)
}

/// [`apply_anisotropy_override`] with an explicit least anisotropy (`0`/`1`: none). Comparison
/// and reduction filters, point filters, and trilinear samplers without mips or clamped on both
/// axes (interface and effects) are left as they are.
pub(crate) fn apply_anisotropy_override_with(desc: &mut D3D12_SAMPLER_DESC, target: u32) {
    if target <= 1 {
        return;
    }
    let f = desc.Filter.0 as u32;
    if (f & 0x180) != 0 {
        return;
    }
    let aniso_filter = D3D12_FILTER_ANISOTROPIC.0 as u32;
    let trilinear_filter = D3D12_FILTER_MIN_MAG_MIP_LINEAR.0 as u32;
    if f == aniso_filter {
        desc.MaxAnisotropy = desc.MaxAnisotropy.max(target).clamp(1, 16);
    } else if f == trilinear_filter
        && desc.MaxLOD > desc.MinLOD
        && (matches!(desc.AddressU.0, 1 | 2) || matches!(desc.AddressV.0, 1 | 2))
    {
        desc.Filter = D3D12_FILTER_ANISOTROPIC;
        desc.MaxAnisotropy = desc.MaxAnisotropy.max(target).clamp(1, 16);
    }
}

/// Anisotropic samplers, and mipmapped trilinear ones that wrap or mirror, raised to
/// `CLANCY_ANISOTROPY` ([`target_anisotropy`]).
pub(crate) fn apply_anisotropy_override(desc: &mut D3D12_SAMPLER_DESC) {
    apply_anisotropy_override_with(desc, target_anisotropy());
}

/// A host address mode for the console's (the host's numbers, wrap 1 to
/// mirror once 5); clamp for any other value.
fn address(mode: u32) -> D3D12_TEXTURE_ADDRESS_MODE {
    match mode {
        1..=5 => D3D12_TEXTURE_ADDRESS_MODE(mode as i32),
        _ => D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
    }
}

/// An LOD bound the host takes: `nan` gives `fallback`, the infinities the
/// largest finite values.
fn lod(value: f32, fallback: f32) -> f32 {
    if value.is_nan() { fallback } else { value.clamp(-D3D12_FLOAT32_MAX, D3D12_FLOAT32_MAX) }
}

/// Whether the host device filters anisotropically with point mips
/// (`D3D12_OPTIONS19`), asked once. A runtime that does not know the query
/// answers no.
pub(crate) fn aniso_point_mip(device: &ID3D12Device) -> bool {
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(|| {
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS19::default();
        // SAFETY: a live device; the structure is the one the query
        // fills, given with its size.
        let asked = unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS19,
                (&raw mut options).cast(),
                size_of_val(&options) as u32,
            )
        };
        let has = asked.is_ok() && options.AnisoFilterWithPointMipSupported.as_bool();
        tracing::info!(has, "samplers: anisotropic filtering with point mips on the host (D3D12_OPTIONS19)");
        has
    })
}

/// The level bias the host gets: the console adds the description's
/// secondary bias (word 12, at most -2 to 31/16 of a level) to its first;
/// the host has one bias, so it gets their sum. Left out, a sampler the
/// title sharpens with the secondary bias alone (the far trees' leaves)
/// read a coarser level than on the console. A lone first bias passes as it
/// is, to the bit; a value that is no number counts as none
/// (`CLANCY_SECOND_LOD_BIAS=0` leaves the secondary out, as before).
fn level_bias(first: f32, second: f32) -> f32 {
    let number = |v: f32| if v.is_finite() { v } else { 0.0 };
    let second = if second_lod_bias() { number(second).clamp(-2.0, 31.0 / 16.0) } else { 0.0 };
    if second == 0.0 {
        return first;
    }
    if SECOND_SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
        tracing::info!(first, second, "samplers: the console's secondary level bias is added to the first (CLANCY_SECOND_LOD_BIAS=0 leaves it out)");
    }
    (number(first) + second).clamp(D3D12_MIP_LOD_BIAS_MIN, D3D12_MIP_LOD_BIAS_MAX)
}

/// Samplers made with a secondary bias ([`level_bias`]); the first is said.
static SECOND_SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The anisotropy of a sampler the title made anisotropic: at least `floor`
/// (0: the title's own) where it filters plainly (`reduction` 0), not where
/// it compares or takes a minimum or maximum; never above 16, the host's
/// most.
fn raised_anisotropy(reduction: u32, anisotropy: u32, floor: u32) -> u32 {
    if reduction != 0 || floor == 0 { anisotropy } else { anisotropy.max(floor).min(16) }
}

/// `CLANCY_ANISOTROPY`: the least anisotropy of the samplers the title makes
/// anisotropic, 2 to 16 (an `x` after the number is taken; the launcher's
/// "Anisotropic filtering 16x" gives 16); unset (the default), `title`, `off`
/// or `0` (or any other text), the title's own. Read once.
fn anisotropy_floor() -> u32 {
    static FLOOR: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *FLOOR.get_or_init(|| {
        let floor = anisotropy_asked(std::env::var("CLANCY_ANISOTROPY").ok().as_deref());
        tracing::info!(floor, "samplers: the title's anisotropic samplers filter with at least this (0: the title's own; CLANCY_ANISOTROPY)");
        floor
    })
}

/// The least anisotropy `text` asks for (0: the title's own); unset, 0.
fn anisotropy_asked(text: Option<&str>) -> u32 {
    let Some(text) = text else { return 0 };
    text.trim().trim_end_matches(['x', 'X']).parse::<u32>().ok().filter(|n| (2..=16).contains(n)).unwrap_or(0)
}

#[test]
fn the_title_s_plain_anisotropic_samplers_filter_with_at_least_the_floor() {
    // Unset is the default: the title's own anisotropy, no floor.
    assert_eq!(anisotropy_asked(None), 0);
    assert_eq!(raised_anisotropy(0, 2, anisotropy_asked(None)), 2);
    assert_eq!(anisotropy_asked(Some("16")), 16);
    assert_eq!(anisotropy_asked(Some("2")), 2);
    assert_eq!(anisotropy_asked(Some("8x")), 8);
    assert_eq!(anisotropy_asked(Some(" 4 ")), 4);
    for off in ["title", "off", "0", "1", "17", ""] {
        assert_eq!(anisotropy_asked(Some(off)), 0, "{off}");
    }
    assert_eq!(raised_anisotropy(0, 2, 16), 16);
    assert_eq!(raised_anisotropy(0, 16, 8), 16);
    assert_eq!(raised_anisotropy(0, 4, 0), 4);
    // Comparison (1), minimum (2) and maximum (3) keep the title's.
    for reduction in 1..=3 {
        assert_eq!(raised_anisotropy(reduction, 2, 16), 2);
    }
}

/// `CLANCY_SECOND_LOD_BIAS`: on unless `0` (or another off word).
fn second_lod_bias() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let off = ["0", "off", "false", "no"];
        let words = ["0", "off", "false", "no", "1", "on", "true", "yes"];
        !clancy_core::switch::word_in("CLANCY_SECOND_LOD_BIAS", std::env::var_os("CLANCY_SECOND_LOD_BIAS").as_deref(), &words)
            .is_some_and(|w| off.contains(&w))
    })
}

/// The console's sampler description (27 words): flags, magnification,
/// minification, mip and depth filters, filter mode, three address modes,
/// minimum and maximum LOD, LOD bias, secondary bias, anisotropy, its bias
/// and threshold, comparison, border color, then tuning words.
/// `aniso_point_mip`: as [`aniso_point_mip`] answers for the host.
pub(crate) fn console(words: &[u32; 27], aniso_point_mip: bool) -> D3D12_SAMPLER_DESC {
    let f = |i: usize| f32::from_bits(words[i]);
    Fields {
        mag: words[1],
        min: words[2],
        mip: words[3],
        mode: words[5],
        address: [words[6], words[7], words[8]],
        min_lod: f(9),
        max_lod: f(10),
        bias: level_bias(f(11), f(12)),
        anisotropy: words[13],
        compare: words[16],
        border: [f(17), f(18), f(19), f(20)],
    }
    .host(aniso_point_mip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anisotropy_is_asked_or_left_to_the_host() {
        assert_eq!(parse_anisotropy(None), None);
        assert_eq!(parse_anisotropy(Some("  ")), None);
        assert_eq!(parse_anisotropy(Some("off")), Some(0));
        assert_eq!(parse_anisotropy(Some("0")), Some(0));
        assert_eq!(parse_anisotropy(Some("8")), Some(8));
        assert_eq!(parse_anisotropy(Some("40")), Some(16));
        assert_eq!(parse_anisotropy(Some("x")), None);
        assert_eq!(parse_anisotropy(Some("16x")), Some(16));
        assert_eq!(parse_anisotropy(Some("title")), Some(0));
    }

    #[test]
    fn the_trilinear_override_acts_on_nvidia_hosts_only() {
        // The launcher's "16x" asks the floor on every card; only NVIDIA hosts convert trilinear.
        for asked in [None, Some("16"), Some("16x"), Some("8")] {
            assert_eq!(target_for(false, asked), 0, "{asked:?}");
        }
        assert_eq!(target_for(true, None), 16);
        assert_eq!(target_for(true, Some("8x")), 8);
        assert_eq!(target_for(true, Some("title")), 0);
        assert_eq!(target_for(true, Some("junk")), 16);
    }

    #[test]
    fn anisotropy_raises_only_world_samplers() {
        let base = D3D12_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
            MaxAnisotropy: 1,
            MaxLOD: 13.0,
            ..Default::default()
        };
        let mut wrapped = base;
        apply_anisotropy_override_with(&mut wrapped, 16);
        assert_eq!((wrapped.Filter, wrapped.MaxAnisotropy), (D3D12_FILTER_ANISOTROPIC, 16));
        let mut clamped = D3D12_SAMPLER_DESC {
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            ..base
        };
        apply_anisotropy_override_with(&mut clamped, 16);
        assert_eq!(clamped.Filter, D3D12_FILTER_MIN_MAG_MIP_LINEAR);
        let mut compared = D3D12_SAMPLER_DESC { Filter: D3D12_FILTER_COMPARISON_ANISOTROPIC, ..base };
        apply_anisotropy_override_with(&mut compared, 16);
        assert_eq!(compared.MaxAnisotropy, 1);
        let mut off = base;
        apply_anisotropy_override_with(&mut off, 0);
        assert_eq!(off.Filter, D3D12_FILTER_MIN_MAG_MIP_LINEAR);
    }

    #[test]
    fn the_secondary_level_bias_is_added_to_the_first() {
        assert_eq!(level_bias(0.5, 0.0).to_bits(), 0.5f32.to_bits());
        assert_eq!(level_bias(-0.25, -1.0), -1.25);
        // The secondary's own range, then the host's.
        assert_eq!(level_bias(0.0, -5.0), -2.0);
        assert_eq!(level_bias(15.0, 1.9375), D3D12_MIP_LOD_BIAS_MAX);
        assert_eq!(level_bias(1.0, f32::NAN), 1.0);
        let mut w = [0u32; 27];
        w[10] = 1000.0f32.to_bits();
        w[12] = (-1.0f32).to_bits();
        assert_eq!(console(&w, true).MipLODBias, -1.0);
    }

    #[test]
    fn plain_and_comparison_samplers() {
        let mut w = [0u32; 27];
        (w[1], w[2], w[3]) = (1, 0, 2); // bilinear magnification, point minification, linear mips
        w[6..9].copy_from_slice(&[3, 3, 3]);
        w[10] = 1000.0f32.to_bits();
        let d = console(&w, true);
        assert_eq!(d.Filter.0, 0x5);
        assert_eq!(d.AddressW, D3D12_TEXTURE_ADDRESS_MODE_CLAMP);
        assert_eq!((d.MinLOD, d.MaxLOD), (0.0, 1000.0));
        assert_eq!(d.ComparisonFunc, D3D12_COMPARISON_FUNC_NEVER);
        // A real test (less or equal) makes a comparison sampler with it;
        // never and always do not, and leave the function at never.
        w[16] = 4;
        let d = console(&w, true);
        assert_eq!((d.Filter.0, d.ComparisonFunc), (0x85, D3D12_COMPARISON_FUNC_LESS_EQUAL));
        for plain in [1, 8] {
            w[16] = plain;
            let d = console(&w, true);
            assert_eq!((d.Filter.0, d.ComparisonFunc), (0x5, D3D12_COMPARISON_FUNC_NEVER));
        }
    }

    #[test]
    fn anisotropy_is_between_1_and_16_and_1_without_an_anisotropic_filter() {
        let mut w = [0u32; 27];
        w[1] = 2;
        for (asked, given) in [(0, 1), (1, 1), (16, 16), (17, 16), (u32::MAX, 16)] {
            w[13] = asked;
            // (and at least `CLANCY_ANISOTROPY`'s floor, [`raised_anisotropy`])
            assert_eq!(console(&w, true).MaxAnisotropy, raised_anisotropy(0, given, anisotropy_floor()));
        }
        w[1] = 1;
        assert_eq!(console(&w, true).MaxAnisotropy, 1);
    }

    #[test]
    fn anisotropic_point_at_1x_is_a_point_filter_with_its_own_mips() {
        let mut w = [0u32; 27];
        (w[1], w[2], w[3], w[13]) = (2, 2, 1, 1);
        w[10] = 12.0f32.to_bits();
        let d = console(&w, true);
        assert_eq!((d.Filter, d.MaxAnisotropy, d.MinLOD, d.MaxLOD), (D3D12_FILTER_MIN_MAG_MIP_POINT, 1, 0.0, 12.0));
        w[3] = 2;
        assert_eq!(console(&w, false).Filter, D3D12_FILTER_MIN_MAG_POINT_MIP_LINEAR);
        // An anisotropy of 0 is 1x too.
        w[13] = 0;
        assert_eq!(console(&w, true).Filter, D3D12_FILTER_MIN_MAG_POINT_MIP_LINEAR);
        // It keeps its comparison and its reduction.
        (w[3], w[13], w[16]) = (1, 1, 4);
        assert_eq!(console(&w, true).Filter, D3D12_FILTER_COMPARISON_MIN_MAG_MIP_POINT);
        (w[16], w[5]) = (0, 1);
        assert_eq!(console(&w, true).Filter, D3D12_FILTER_MINIMUM_MIN_MAG_MIP_POINT);
        w[5] = 2;
        assert_eq!(console(&w, true).Filter, D3D12_FILTER_MAXIMUM_MIN_MAG_MIP_POINT);
        // Past 1x, or with bilinear on one axis, it stays anisotropic.
        (w[5], w[13]) = (0, 2);
        assert_eq!(console(&w, true).Filter.0, 0x54);
        (w[1], w[13]) = (3, 1);
        assert_eq!(console(&w, true).Filter.0, 0x54);
    }

    #[test]
    fn anisotropic_point_mips_where_the_host_has_them() {
        let mut w = [0u32; 27];
        (w[1], w[2], w[13]) = (3, 3, 8);
        for (mip, has, filter) in
            [(1, true, 0x54), (1, false, 0x55), (2, true, 0x55), (2, false, 0x55), (0, true, 0x54), (0, false, 0x55)]
        {
            w[3] = mip;
            assert_eq!(console(&w, has).Filter.0, filter, "mip filter {mip}, point mips on the host {has}");
        }
        w[3] = 1;
        w[16] = 4; // comparison
        assert_eq!((console(&w, true).Filter.0, console(&w, false).Filter.0), (0xd4, 0xd5));
        (w[16], w[5]) = (0, 2); // maximum
        assert_eq!((console(&w, true).Filter.0, console(&w, false).Filter.0), (0x1d4, 0x1d5));
        w[5] = 1; // minimum
        assert_eq!((console(&w, true).Filter.0, console(&w, false).Filter.0), (0x154, 0x155));
    }

    #[test]
    fn values_out_of_the_hosts_ranges_are_brought_into_them() {
        let mut w = [0u32; 27];
        w[3] = 2;
        w[6..9].copy_from_slice(&[0, 6, 99]);
        w[9] = f32::NAN.to_bits();
        w[10] = f32::INFINITY.to_bits();
        w[11] = f32::NAN.to_bits();
        w[16] = u32::MAX;
        for (i, c) in [2.5f32, -1.0, f32::NAN, 0.25].into_iter().enumerate() {
            w[17 + i] = c.to_bits();
        }
        let d = console(&w, false);
        assert_eq!(
            (d.AddressU, d.AddressV, d.AddressW),
            (D3D12_TEXTURE_ADDRESS_MODE_CLAMP, D3D12_TEXTURE_ADDRESS_MODE_CLAMP, D3D12_TEXTURE_ADDRESS_MODE_CLAMP)
        );
        assert_eq!((d.MinLOD, d.MaxLOD, d.MipLODBias), (0.0, D3D12_FLOAT32_MAX, 0.0));
        assert_eq!(d.ComparisonFunc, D3D12_COMPARISON_FUNC_NEVER);
        assert_eq!(d.BorderColor, [1.0, 0.0, 0.0, 0.25]);
        // A most below the least is raised to it; the bias is clamped.
        (w[9], w[10], w[11]) = (4.0f32.to_bits(), 2.0f32.to_bits(), 100.0f32.to_bits());
        let d = console(&w, false);
        assert_eq!((d.MinLOD, d.MaxLOD, d.MipLODBias), (4.0, 4.0, D3D12_MIP_LOD_BIAS_MAX));
        w[11] = (-100.0f32).to_bits();
        assert_eq!(console(&w, false).MipLODBias, D3D12_MIP_LOD_BIAS_MIN);
        // A legal mode is kept.
        w[6] = 5;
        assert_eq!(console(&w, false).AddressU, D3D12_TEXTURE_ADDRESS_MODE_MIRROR_ONCE);
    }
}
