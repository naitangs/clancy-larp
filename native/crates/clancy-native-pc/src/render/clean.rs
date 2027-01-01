//! Broken texels (no number, or an endless one) taken out of the picture and of how it moved before an upscaler gets them. It spreads one such texel over
//! the block around it and keeps it in its history: black or grey squares that take frames to fade. The engine's own textures are never written; the
//! upscaler reads copies, in which every other texel is the engine's to the bit. `CLANCY_UPSCALER_CLEAN=0`: it reads the engine's.
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::dlss::held;
use super::passes::{Is, Pass, plain, texture, turn};
use super::textures::Tex;

/// A format that can hold a number that is none, as it is read and written.
fn of_numbers(format: u32) -> Option<DXGI_FORMAT> {
    let format = plain(DXGI_FORMAT(format as i32));
    let can = matches!(
        format,
        DXGI_FORMAT_R11G11B10_FLOAT
            | DXGI_FORMAT_R16G16B16A16_FLOAT
            | DXGI_FORMAT_R32G32B32A32_FLOAT
            | DXGI_FORMAT_R16G16_FLOAT
            | DXGI_FORMAT_R32G32_FLOAT
            | DXGI_FORMAT_R16_FLOAT
            | DXGI_FORMAT_R32_FLOAT
    );
    can.then_some(format)
}

type Kind = ([u32; 2], DXGI_FORMAT);

#[derive(Default)]
struct Made {
    clean: Option<Pass>,
    /// The picture, how it moved.
    textures: [Option<(Kind, ID3D12Resource)>; 2],
    /// Those that lists on their way may still use.
    left: Vec<(Instant, ID3D12Resource)>,
}

// SAFETY: D3D12's objects are free-threaded.
unsafe impl Send for Made {}

static MADE: Mutex<Option<Made>> = Mutex::new(None);

impl Made {
    /// One of the textures, of this kind; it lies at home. (One is enough: the queue runs a frame's lists behind those of the frame before.)
    fn texture(&mut self, device: &ID3D12Device, which: usize, kind: Kind) -> Result<ID3D12Resource, String> {
        self.left.retain(|(since, _)| super::hooks::may_need(*since));
        if let Some((_, there)) = self.textures[which].as_ref().filter(|(of, _)| *of == kind) {
            return Ok(there.clone());
        }
        let made = texture(device, kind.0, kind.1)?;
        self.left.extend(self.textures[which].replace((kind, made.clone())).map(|(_, old)| (Instant::now(), old)));
        Ok(made)
    }
}

fn once<T>(what: &str, done: Result<T, String>) -> Option<T> {
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    done.inspect_err(|why| {
        let (mut said, line) = (held(&SAID), format!("{what}: {why}"));
        if said.len() < 10 && !said.contains(&line) {
            tracing::warn!("upscaler: {line}");
            said.push(line);
        }
    })
    .ok()
}

/// Records copies of the picture and of how it moved without what is no number, of these corners of them. None: it is read as it is. The textures
/// are at home, and so are the copies. `clamp_negative_color` also clamps negative color radiance to zero (for upscalers whose temporal/sharpening
/// filters ring on negative values).
pub(super) fn clean(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList7,
    of: [(&Arc<Tex>, [u32; 2]); 2],
    clamp_negative_color: bool,
) -> [Option<ID3D12Resource>; 2] {
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| !std::env::var("CLANCY_UPSCALER_CLEAN").is_ok_and(|v| matches!(v.trim(), "0" | "off"))) {
        return [None, None];
    }
    record_with(device, list, of, clamp_negative_color)
}

fn color_flags(clamp_negative_color: bool) -> u32 {
    if clamp_negative_color { 3 } else { 2 }
}

#[cfg(test)]
fn record(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, of: [(&Arc<Tex>, [u32; 2]); 2]) -> [Option<ID3D12Resource>; 2] {
    record_with(device, list, of, false)
}

fn record_with(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList7,
    of: [(&Arc<Tex>, [u32; 2]); 2],
    clamp_negative_color: bool,
) -> [Option<ID3D12Resource>; 2] {
    let mut made = held(&MADE);
    let made = made.get_or_insert_default();
    if made.clean.is_none() {
        made.clean = once("a program of ours", Pass::new(device, include_bytes!("../../shaders/clean.dxil"), 3, 1, 1));
    }
    let copies = [0, 1].map(|i| {
        let (tex, _) = of[i];
        let format = of_numbers(tex.format)?;
        let size = [tex.title.width as u32, tex.title.height];
        Some((once("a clean copy", made.texture(device, i, (size, format)))?, format))
    });
    let Some(pass) = &mut made.clean else { return [None, None] };
    copies.iter().flatten().for_each(|(copy, _)| turn(list, copy, Is::Home, Is::Written));
    for (i, copy) in copies.iter().enumerate() {
        let Some((copy, format)) = copy else { continue };
        let (tex, area) = of[i];
        // (A colour takes those around it: black in a bright place would be a dot. How the things around moved may be another thing's.)
        let flags = if i == 0 { color_flags(clamp_negative_color) } else { 0 };
        let area = [area[0].min(tex.title.width as u32), area[1].min(tex.title.height)];
        pass.run(device, list, &[area[0], area[1], flags], &[Some((&tex.resource, *format))], &[(copy, *format)], area.map(|s| s.div_ceil(8)));
    }
    copies.iter().flatten().for_each(|(copy, _)| turn(list, copy, Is::Written, Is::Home));
    copies.map(|c| c.map(|c| c.0))
}

#[cfg(test)]
#[path = "clean_tests.rs"]
mod tests;
