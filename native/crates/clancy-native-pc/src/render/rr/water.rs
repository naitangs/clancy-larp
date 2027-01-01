//! The guides of water. The engine draws it after the surfaces' targets, so those have the ground under it, while depth and movement are the
//! waves'.
//!
//! The dispatch that begins the rays of water reads its surface: the way it faces in three bytes, how rough it is in the fourth, and its depth.
//! Where that is not behind the picture's, `shaders/rr_water.hlsl` puts the water's own into the guides, with how far its ray went. From Clancy's
//! `dlss/rr/water.rs` (GPL-3.0-or-later).
use super::super::records::Says;
use super::*;

/// The dispatch that begins the rays of water, without and with those of screen space; in its table: the surface, its depth, how far the rays go.
const BEGUN: [u64; 2] = [0x0494_59e0_c78e_0d50, 0x1127_6d0c_8bbe_180a];
const SURFACE: u32 = 9;
const DEEP: u32 = 3;
const FAR: u32 = 15;
/// The frame's constants, in the table every program can read, and there what is added to how rough water is.
const FRAME: u32 = 129;
const ROUGHER: u64 = 0x264;
/// The resolve of what water mirrors, and where it reads whose the rays are.
const RESOLVED: u64 = 0x441c_0b39_40dd_fa2d;
const WHOSE: u32 = 5;

const PROGRAM: &[u8] = include_bytes!("../../../shaders/rr_water.dxil");
const WORDS: usize = 16;

pub(super) struct Water {
    pub(super) frame: u64,
    /// The surface, its depth, how far the rays went.
    pub(super) textures: [Weak<Tex>; 3],
    pub(super) rougher: f32,
}

/// The same for one picture.
pub(super) struct Sea {
    pub(super) textures: [Arc<Tex>; 3],
    pub(super) whose: Option<Arc<Tex>>,
    pub(super) rougher: f32,
}

impl Sea {
    pub(super) fn textures(&self) -> impl Iterator<Item = &Arc<Tex>> {
        self.textures.iter().chain(&self.whose)
    }
}

impl Recorder {
    /// The last dispatch may begin the rays of water, or resolve them.
    ///
    /// # Safety
    /// As [`Recorder::tell_of_rays`].
    pub(super) unsafe fn tell_of_water(&mut self, pipe: Pipe) {
        let Some(hash) = self.hashes()[0].filter(|h| *h == RESOLVED || BEGUN.contains(h)) else { return };
        let r = self.shared();
        let frame = r.space.frames();
        // SAFETY: the caller's, all the way down.
        unsafe {
            let mut seen = |entry: u32| match self.says(pipe, 1, entry) {
                Some(Says::Shader { resource, .. } | Says::Unordered { resource, .. }) => r.textures.get(resource.object).map(|t| Arc::downgrade(&t)),
                _ => None,
            };
            if hash == RESOLVED {
                if let Some(whose) = seen(WHOSE) {
                    held(&TOLD).whose_water = Some((frame, whose));
                }
                return;
            }
            let (Some(surface), Some(deep), Some(far)) = (seen(SURFACE), seen(DEEP), seen(FAR)) else { return };
            let Some(Says::Constant { address, size: bytes }) = self.says(pipe, 0, FRAME) else { return };
            let mut rougher = [0u8; 4];
            if u64::from(bytes) < ROUGHER + 4 || !r.space.read(r.space.title_address(address) + ROUGHER, rougher.as_mut_ptr(), 4) {
                return;
            }
            held(&TOLD).water = Some(Water { frame, textures: [surface, deep, far], rougher: f32::from_le_bytes(rougher) });
        }
    }
}

/// What there is of water for a picture of this size; an error is of what was told and does not fit.
pub(super) fn look(told: &Told, render: [u32; 2], now: u64) -> Result<Option<Sea>, String> {
    let Some(w) = told.water.as_ref().filter(|w| now.abs_diff(w.frame) <= FRESH) else { return Ok(None) };
    let [Some(surface), Some(deep), Some(far)] = w.textures.each_ref().map(Tex::active) else { return Ok(None) };
    let half = render.map(|s| s.div_ceil(2));
    if size(&surface) != render || size(&deep) != render || ![render, half].contains(&size(&far)) {
        return Err(format!("water is {:?} and {:?} with rays of {:?}, the picture is {render:?}", size(&surface), size(&deep), size(&far)));
    }
    if surface.view_format(28, false, 0) != Some(28) || deep.view_format(41, false, 0) != Some(41) || far.view_format(34, false, 0) != Some(34) {
        return Err(format!("water is of other formats ({}, {} and {})", surface.format, deep.format, far.format));
    }
    let whose = told.whose_water.as_ref().filter(|(frame, _)| now.abs_diff(*frame) <= FRESH).and_then(|(_, w)| Tex::active(w));
    let whose = whose.filter(|w| size(w) == size(&far) && w.view_format(42, false, 0) == Some(42));
    Ok(Some(Sea { textures: [surface, deep, far], whose, rougher: w.rougher }))
}

fn words(render: [u32; 2], view: &View, sea: &Sea) -> [u32; WORDS] {
    let mut w = [0; WORDS];
    w[..4].copy_from_slice(&[render[0], render[1], 1, sea.rougher.to_bits()]);
    for (row, axis) in view.back.iter().take(3).enumerate() {
        w[4 + 4 * row..7 + 4 * row].copy_from_slice(&[axis[0], axis[1], axis[2]].map(f32::to_bits));
    }
    (w[7], w[11], w[15]) = (view.projection[0][0].to_bits(), view.projection[1][1].to_bits(), sea.whose.is_some().into());
    w
}

static PASS: Mutex<Option<Pass>> = Mutex::new(None);

/// Puts it into the guides, which programs write now; what is read of the engine's is at home.
pub(super) fn record(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, sea: &Sea, view: &View, depth: Seen, guides: &Guides, render: [u32; 2]) -> Result<(), String> {
    clock::part("guides of water");
    let mut pass = held(&PASS);
    if pass.is_none() {
        *pass = Some(Pass::new(device, PROGRAM, WORDS as u32, 5, 3)?);
    }
    let [surface, deep, far] = &sea.textures;
    let reads = [
        Some((&surface.resource, DXGI_FORMAT_R8G8B8A8_UNORM)),
        Some((&deep.resource, DXGI_FORMAT_R32_FLOAT)),
        Some(depth),
        Some((&far.resource, DXGI_FORMAT_R16G16_FLOAT)),
        sea.whose.as_ref().map(|w| (&w.resource, DXGI_FORMAT_R32_UINT)),
    ];
    let writes = [1, 2, 3].map(|i| (&guides[i], FORMATS[i]));
    pass.as_mut().ok_or("no program")?.run(device, list, &words(render, view, sea), &reads, &writes, render.map(|s| s.div_ceil(8)));
    Ok(())
}
