//! The picture as the library gets it while the reflections are raw: without values no light has, and with a mask of the points whose earlier frames it
//! should not trust (`shaders/rr_light.hlsl`).
use super::*;

const PROGRAM: &[u8] = include_bytes!("../../../shaders/rr_light.dxil");
pub(super) const FORMATS: [DXGI_FORMAT; 2] = [DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R8_UNORM];

#[derive(Default)]
struct Kept {
    pass: Option<Pass>,
    /// The picture and the mask, of this size.
    made: Option<([u32; 2], [ID3D12Resource; 2])>,
    /// Those that lists on their way may still use.
    left: Vec<(Instant, [ID3D12Resource; 2])>,
}

// SAFETY: D3D12's objects are free-threaded.
unsafe impl Send for Kept {}

static KEPT: Mutex<Option<Kept>> = Mutex::new(None);

/// Records what makes the two of the engine's picture, and of its mask if it has one, all of which are at home, before and after.
pub(super) fn record(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, color: Seen, mask: Option<Seen>, size: [u32; 2]) -> Result<[ID3D12Resource; 2], String> {
    let mut kept = held(&KEPT);
    let kept = kept.get_or_insert_default();
    kept.left.retain(|(since, _)| crate::render::hooks::may_need(*since));
    if kept.made.as_ref().is_some_and(|m| m.0 != size) {
        kept.left.extend(kept.made.take().map(|m| (Instant::now(), m.1)));
    }
    if kept.made.is_none() {
        let [picture, trust] = FORMATS.map(|f| texture(device, size, f));
        kept.made = Some((size, [picture?, trust?]));
    }
    if kept.pass.is_none() {
        kept.pass = Some(Pass::new(device, PROGRAM, 3, 2, 2)?);
    }
    let (Some(pass), Some((_, made))) = (&mut kept.pass, &kept.made) else { return Err("no picture for it".into()) };
    clock::part("the picture without sparks");
    let reads = [Some(color), mask];
    reads.iter().flatten().for_each(|t| turn(list, t.0, Is::Home, Is::Read));
    made.iter().for_each(|t| turn(list, t, Is::Home, Is::Written));
    let writes = [0, 1].map(|i| (&made[i], FORMATS[i]));
    pass.run(device, list, &[size[0], size[1], u32::from(mask.is_some())], &reads, &writes, size.map(|s| s.div_ceil(8)));
    made.iter().for_each(|t| turn(list, t, Is::Written, Is::Home));
    reads.iter().flatten().for_each(|t| turn(list, t.0, Is::Read, Is::Home));
    Ok(made.clone())
}
