//! Visual controller styles, live prompt/diagram selection, and pure-Rust PNG decoding.

use std::sync::atomic::{AtomicU8, Ordering};

/// Visual style of button prompts and the in-game controller diagram.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ControllerStyle {
    /// Xbox Series X|S (stock title button icons and stock `platform.ttpf` diagram).
    Xbox,
    /// Xbox 360 (colored ABXY button icons and Xbox 360 controller diagram).
    Xbox360,
    /// PlayStation 5 DualSense (PlayStation symbols and DualSense diagram).
    Ps5,
    /// PlayStation 4 DualShock 4 (PlayStation symbols and DualShock 4 diagram).
    Ps4,
    /// Nintendo Switch Pro (Nintendo labels and Switch Pro diagram).
    Nintendo,
    /// Steam Deck (L1-R2/L3-R3 + ABXY icons and Steam Deck diagram).
    SteamDeck,
    /// Keyboard and mouse (keycaps/mouse icons and keyboard+mouse diagram).
    Keys,
}

impl ControllerStyle {
    /// Every concrete visual controller style, in display order.
    pub const ALL: [Self; 7] = [
        Self::Xbox,
        Self::Xbox360,
        Self::Ps5,
        Self::Ps4,
        Self::Nintendo,
        Self::SteamDeck,
        Self::Keys,
    ];

    /// Canonical settings/environment key for this style.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Xbox => "xbox",
            Self::Xbox360 => "xbox360",
            Self::Ps5 => "ps5",
            Self::Ps4 => "ps4",
            Self::Nintendo => "nintendo",
            Self::SteamDeck => "steamdeck",
            Self::Keys => "keys",
        }
    }

    /// Parses a canonical key or backwards-compatible alias (case-insensitive).
    #[must_use]
    pub fn from_str_alias(raw: &str) -> Option<Self> {
        let norm = raw.trim().to_ascii_lowercase();
        match norm.as_str() {
            "xbox" | "xbox-series" | "series" | "xbox-one" | "xboxone" => Some(Self::Xbox),
            "xbox360" | "xbox-360" | "360" => Some(Self::Xbox360),
            "ps5" | "playstation" | "ps" | "dualsense" => Some(Self::Ps5),
            "ps4" | "dualshock4" | "dualshock" | "ds4" => Some(Self::Ps4),
            "nintendo" | "switch" | "switch-pro" => Some(Self::Nintendo),
            "steamdeck" | "steam-deck" | "steam" | "deck" => Some(Self::SteamDeck),
            "keys" | "keycaps" | "keyboard" | "kb" | "kbm" | "mnk" => Some(Self::Keys),
            _ => None,
        }
    }

    /// Embedded 1024x512 RGBA PNG bytes for styles that replace the stock Xbox Series diagram.
    #[must_use]
    pub const fn png_bytes(self) -> Option<&'static [u8]> {
        match self {
            Self::Xbox => None,
            Self::Xbox360 => Some(include_bytes!("../assets/controllers/xbox360.png")),
            Self::Ps5 => Some(include_bytes!("../assets/controllers/ps5.png")),
            Self::Ps4 => Some(include_bytes!("../assets/controllers/ps4.png")),
            Self::Nintendo => Some(include_bytes!("../assets/controllers/nintendo.png")),
            Self::SteamDeck => Some(include_bytes!("../assets/controllers/steamdeck.png")),
            Self::Keys => Some(include_bytes!("../assets/controllers/keys.png")),
        }
    }

    const fn code(self) -> u8 {
        match self {
            Self::Xbox => 1,
            Self::Xbox360 => 2,
            Self::Ps5 => 3,
            Self::Ps4 => 4,
            Self::Nintendo => 5,
            Self::SteamDeck => 6,
            Self::Keys => 7,
        }
    }

    const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Xbox),
            2 => Some(Self::Xbox360),
            3 => Some(Self::Ps5),
            4 => Some(Self::Ps4),
            5 => Some(Self::Nintendo),
            6 => Some(Self::SteamDeck),
            7 => Some(Self::Keys),
            _ => None,
        }
    }
}

/// User's prompt/controller style selection (`CLANCY_PROMPTS` / F10 menu).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptsChoice {
    /// Follow the active or connected input device automatically.
    Auto,
    /// Force a specific visual controller style.
    Fixed(ControllerStyle),
}

impl PromptsChoice {
    /// Canonical settings/environment key for this choice.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Fixed(style) => style.key(),
        }
    }

    /// Parses `"auto"` (or empty/unknown) as [`Self::Auto`], otherwise [`Self::Fixed`].
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match ControllerStyle::from_str_alias(raw) {
            Some(style) => Self::Fixed(style),
            None => Self::Auto,
        }
    }

    const fn code(self) -> u8 {
        match self {
            Self::Auto => 0,
            Self::Fixed(style) => style.code(),
        }
    }

    const fn from_code(code: u8) -> Self {
        match ControllerStyle::from_code(code) {
            Some(style) => Self::Fixed(style),
            None => Self::Auto,
        }
    }
}

/// Live prompt/controller choice shared between the F10 menu, prompts hook, and GPU diagram swap.
static LIVE_CHOICE: AtomicU8 = AtomicU8::new(0);

/// Updates the live prompt/controller style choice immediately.
pub fn set_live_prompts_choice(choice: PromptsChoice) {
    LIVE_CHOICE.store(choice.code(), Ordering::Relaxed);
}

/// Returns the current live prompt/controller style choice.
#[must_use]
pub fn live_prompts_choice() -> PromptsChoice {
    PromptsChoice::from_code(LIVE_CHOICE.load(Ordering::Relaxed))
}

/// Decodes an 8-bit non-interlaced PNG into `(width, height, rgba8)` using `zlib-rs`.
#[must_use]
pub fn decode_png_rgba(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    const SIG: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if !data.starts_with(&SIG) {
        return None;
    }
    let mut pos = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut color_type = 0u8;
    let mut saw_ihdr = false;
    let mut idat = Vec::new();

    while pos + 12 <= data.len() {
        let len = u32::from_be_bytes(data[pos..pos + 4].try_into().ok()?) as usize;
        let kind: [u8; 4] = data[pos + 4..pos + 8].try_into().ok()?;
        let body_start = pos + 8;
        let body_end = body_start.checked_add(len)?;
        if body_end + 4 > data.len() {
            return None;
        }
        let body = &data[body_start..body_end];
        match &kind {
            b"IHDR" => {
                if len != 13 {
                    return None;
                }
                width = u32::from_be_bytes(body[0..4].try_into().ok()?);
                height = u32::from_be_bytes(body[4..8].try_into().ok()?);
                let bit_depth = body[8];
                color_type = body[9];
                let compression = body[10];
                let filter = body[11];
                let interlace = body[12];
                if width == 0
                    || height == 0
                    || bit_depth != 8
                    || compression != 0
                    || filter != 0
                    || interlace != 0
                    || !matches!(color_type, 0 | 2 | 4 | 6)
                {
                    return None;
                }
                saw_ihdr = true;
            }
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        pos = body_end + 4;
    }
    if !saw_ihdr || idat.is_empty() {
        return None;
    }

    let bpp = match color_type {
        0 => 1usize,
        2 => 3usize,
        4 => 2usize,
        6 => 4usize,
        _ => return None,
    };
    let w = usize::try_from(width).ok()?;
    let h = usize::try_from(height).ok()?;
    let stride = w.checked_mul(bpp)?;
    let expected = h.checked_mul(stride.checked_add(1)?)?;
    let mut raw = vec![0u8; expected];
    let (done, code) = zlib_rs::decompress_slice(&mut raw, &idat, zlib_rs::InflateConfig::default());
    if code != zlib_rs::ReturnCode::Ok || done.len() < expected {
        return None;
    }

    let mut unfiltered = vec![0u8; h.checked_mul(stride)?];
    let mut prev = vec![0u8; stride];
    for y in 0..h {
        let src_row = &raw[y * (stride + 1)..(y + 1) * (stride + 1)];
        let filter = src_row[0];
        let src = &src_row[1..];
        let dst = &mut unfiltered[y * stride..(y + 1) * stride];
        match filter {
            0 => dst.copy_from_slice(src),
            1 => {
                for i in 0..stride {
                    let a = if i >= bpp { dst[i - bpp] } else { 0 };
                    dst[i] = src[i].wrapping_add(a);
                }
            }
            2 => {
                for i in 0..stride {
                    dst[i] = src[i].wrapping_add(prev[i]);
                }
            }
            3 => {
                for i in 0..stride {
                    let a = if i >= bpp { u16::from(dst[i - bpp]) } else { 0 };
                    let b = u16::from(prev[i]);
                    dst[i] = src[i].wrapping_add(((a + b) / 2) as u8);
                }
            }
            4 => {
                for i in 0..stride {
                    let a = if i >= bpp { dst[i - bpp] } else { 0 };
                    let b = prev[i];
                    let c = if i >= bpp { prev[i - bpp] } else { 0 };
                    dst[i] = src[i].wrapping_add(paeth(a, b, c));
                }
            }
            _ => return None,
        }
        prev.copy_from_slice(dst);
    }

    let rgba = if color_type == 6 {
        unfiltered
    } else {
        let mut out = Vec::with_capacity(w * h * 4);
        match color_type {
            0 => {
                for g in unfiltered {
                    out.extend_from_slice(&[g, g, g, 0xFF]);
                }
            }
            2 => {
                for rgb in unfiltered.chunks_exact(3) {
                    out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 0xFF]);
                }
            }
            4 => {
                for ga in unfiltered.chunks_exact(2) {
                    out.extend_from_slice(&[ga[0], ga[0], ga[0], ga[1]]);
                }
            }
            _ => unreachable!(),
        }
        out
    };
    Some((width, height, rgba))
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let a = i32::from(a);
    let b = i32::from(b);
    let c = i32::from(c);
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_map_to_expected_controller_styles() {
        for (raw, expected) in [
            ("xbox", ControllerStyle::Xbox),
            ("xbox-series", ControllerStyle::Xbox),
            ("xbox360", ControllerStyle::Xbox360),
            ("360", ControllerStyle::Xbox360),
            ("ps5", ControllerStyle::Ps5),
            ("playstation", ControllerStyle::Ps5),
            ("dualsense", ControllerStyle::Ps5),
            ("ps4", ControllerStyle::Ps4),
            ("dualshock4", ControllerStyle::Ps4),
            ("ds4", ControllerStyle::Ps4),
            ("nintendo", ControllerStyle::Nintendo),
            ("switch-pro", ControllerStyle::Nintendo),
            ("steamdeck", ControllerStyle::SteamDeck),
            ("steam-deck", ControllerStyle::SteamDeck),
            ("keys", ControllerStyle::Keys),
            ("keyboard", ControllerStyle::Keys),
            ("kb", ControllerStyle::Keys),
        ] {
            assert_eq!(ControllerStyle::from_str_alias(raw), Some(expected), "{raw}");
        }
        assert_eq!(ControllerStyle::from_str_alias("unknown"), None);
    }

    #[test]
    fn live_choice_round_trips_all_variants() {
        for choice in std::iter::once(PromptsChoice::Auto)
            .chain(ControllerStyle::ALL.into_iter().map(PromptsChoice::Fixed))
        {
            set_live_prompts_choice(choice);
            assert_eq!(live_prompts_choice(), choice);
        }
        set_live_prompts_choice(PromptsChoice::Auto);
    }

    #[test]
    fn embedded_controller_pngs_decode_to_1024x512_rgba() {
        assert!(ControllerStyle::Xbox.png_bytes().is_none());
        for style in ControllerStyle::ALL {
            let Some(bytes) = style.png_bytes() else { continue };
            let (w, h, rgba) = decode_png_rgba(bytes).unwrap_or_else(|| panic!("{style:?} failed to decode"));
            assert_eq!((w, h), (1024, 512), "{style:?}");
            assert_eq!(rgba.len(), 1024 * 512 * 4, "{style:?}");
            assert_eq!(&rgba[..4], &[0, 0, 0, 0], "{style:?} top-left corner should be transparent");
        }
    }
}
