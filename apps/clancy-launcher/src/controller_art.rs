//! Cached preview textures for the launcher's controller visual style selector.

use std::collections::HashMap;

use clancy_core::controller::{ControllerStyle, decode_png_rgba};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

const XBOX_PNG: &[u8] = include_bytes!("../assets/xbox.png");

/// Cached `egui::TextureHandle` previews for every concrete [`ControllerStyle`].
#[derive(Default)]
pub struct Cache {
    textures: HashMap<ControllerStyle, TextureHandle>,
}

impl Cache {
    /// Returns the cached `1024x512` texture preview for `style`, decoding on first use.
    pub fn texture(&mut self, ctx: &egui::Context, style: ControllerStyle) -> Option<&TextureHandle> {
        if let std::collections::hash_map::Entry::Vacant(e) = self.textures.entry(style) {
            let bytes = if style == ControllerStyle::Xbox { XBOX_PNG } else { style.png_bytes()? };
            let (w, h, rgba) = decode_png_rgba(bytes)?;
            let image = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            let tex = ctx.load_texture(format!("ctrl_{}", style.key()), image, TextureOptions::LINEAR);
            e.insert(tex);
        }
        self.textures.get(&style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_xbox_png_decodes_to_1024x512_rgba() {
        let (w, h, rgba) = decode_png_rgba(XBOX_PNG).expect("embedded xbox.png should decode");
        assert_eq!((w, h), (1024, 512));
        assert_eq!(rgba.len(), 1024 * 512 * 4);
        assert_eq!(&rgba[..4], &[0, 0, 0, 0]);
        assert!(rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 255));
    }
}
