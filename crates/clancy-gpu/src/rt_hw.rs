//! `CLANCY_RT_HW_PROBE=1`: what the device offers of DXR 1.2's hardware
//! features, logged once at device creation.
//!
//! - ray tracing tier (`OPTIONS5`); opacity micromaps (OMM) are part of
//!   `D3D12_RAYTRACING_TIER_1_2` (the 1.620 headers have no separate OMM
//!   tier);
//! - the highest shader model (SER's `HitObject`/`MaybeReorderThread` are
//!   SM 6.9, which every SM 6.9 device with ray tracing must accept);
//! - `OPTIONS22.ShaderExecutionReorderingActuallyReorders`: whether SER
//!   reorders at all here (a device may accept the calls and do nothing);
//! - with tier 1.2: the prebuild sizes of a synthetic OMM array and of a
//!   BLAS linked to it, to show the runtime and driver take our OMM inputs
//!   (`clancy_shader::emit::omm::d3d12`) in this process.

use clancy_shader::emit::omm::{self, d3d12 as ommd};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4};
use windows::core::Interface;

/// `D3D12_FEATURE_SHADER_MODEL` asks with the highest model the caller
/// knows; a runtime older than that model refuses the call.
const SHADER_MODELS: [i32; 11] = [0x6A, 0x69, 0x68, 0x67, 0x66, 0x65, 0x64, 0x63, 0x62, 0x61, 0x60];

/// What the device said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Caps {
    pub tier: i32,
    /// `D3D_SHADER_MODEL` (0x69 is 6.9); 0 if every query was refused.
    pub shader_model: i32,
    /// `None`: the runtime does not know `OPTIONS22`.
    pub ser_reorders: Option<bool>,
}

/// A `CheckFeatureSupport`: the feature, its structure; false on failure.
type Query<'a> = dyn FnMut(i32, &mut [u8]) -> bool + 'a;

fn read_i32(b: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(b[at..at + 4].try_into().expect("4 bytes"))
}

/// Whether ray-query pipelines carry the opacity micromap flag
/// (`CLANCY_RT_OMM=1|bake|experimental` on a device of ray tracing tier 1.2:
/// the flag is refused below it). Asked once.
pub(crate) fn omm_pipelines() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        if !clancy_shader::emit::rt_omm_bake_enabled() {
            return false;
        }
        let Some(host) = crate::host::host() else { return false };
        let mut o5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
        // SAFETY: OPTIONS5 writes the structure it is given.
        let ok = unsafe { host.device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, (&raw mut o5).cast(), size_of_val(&o5) as u32) };
        let tier = if ok.is_ok() { o5.RaytracingTier.0 } else { 0 };
        let on = tier >= ommd::RAYTRACING_TIER_1_2;
        if !on {
            tracing::warn!(tier, "CLANCY_RT_OMM: ray tracing tier below 1.2; ray-query compute pipelines get no opacity micromap flag");
        }
        on
    })
}

/// Whether opacity micromaps are on by default on the card `vendor`:`device` (PCI ids): not on
/// NVIDIA's before the GeForce RTX 40 (Ada's ids start at 0x2600). The RTX 30 reports ray tracing
/// tier 1.2 with a recent driver but has no micromap hardware, and with them on its GPU time grew
/// (#144). `CLANCY_RT_OMM=1` still asks for them there.
pub(crate) fn omm_by_default(vendor: u32, device: u32) -> bool {
    !(vendor == 0x10de && device < 0x2600)
}

/// Whether opacity micromaps are used on `device`, the card `vendor`:`id`, with nothing asked:
/// ray tracing tier 1.2 and a card they are on by default on. The launcher greys its switch out
/// where they are not (1.9).
pub(crate) fn omm_on(device: &ID3D12Device, vendor: u32, id: u32) -> bool {
    tier_1_2_supported(device) && omm_by_default(vendor, id)
}

/// The PCI ids of `device`'s adapter.
fn adapter_ids(device: &ID3D12Device) -> Option<(u32, u32)> {
    // SAFETY: plain queries of the device's adapter.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
        let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(device.GetAdapterLuid()).ok()?;
        let desc = crate::realcard::desc1(&adapter).ok()?;
        Some((desc.VendorId, desc.DeviceId))
    }
}

/// Whether the device takes opacity micromaps: ray tracing tier 1.2 and, unless
/// `CLANCY_RT_OMM` asks for them, a card they are on by default on ([`omm_by_default`]).
pub(crate) fn omm_device_ok(device: &ID3D12Device) -> bool {
    if !tier_1_2_supported(device) {
        return false;
    }
    let asked = std::env::var("CLANCY_RT_OMM").is_ok_and(|v| matches!(v.trim(), "1" | "bake" | "experimental"));
    match adapter_ids(device) {
        Some((vendor, id)) if !asked && !omm_by_default(vendor, id) => {
            tracing::info!(
                device = format_args!("{vendor:04x}:{id:04x}"),
                "opacity micromaps: off by default on this card (NVIDIA before the GeForce RTX 40: no micromap hardware); CLANCY_RT_OMM=1 turns them on"
            );
            false
        }
        _ => true,
    }
}

/// Returns whether the device supports DXR 1.2 (`D3D12_RAYTRACING_TIER_1_2`).
pub(crate) fn tier_1_2_supported(device: &ID3D12Device) -> bool {
    static ON: std::sync::OnceLock<(usize, bool)> = std::sync::OnceLock::new();
    let raw = device.as_raw() as usize;
    let &(saved, ok) = ON.get_or_init(|| {
        let mut o5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
        // SAFETY: OPTIONS5 writes the structure it is given.
        let res = unsafe { device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, (&raw mut o5).cast(), size_of_val(&o5) as u32) };
        (raw, res.is_ok() && o5.RaytracingTier.0 >= ommd::RAYTRACING_TIER_1_2)
    });
    if saved == raw {
        ok
    } else {
        let mut o5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
        // SAFETY: OPTIONS5 writes the structure it is given.
        let res = unsafe { device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, (&raw mut o5).cast(), size_of_val(&o5) as u32) };
        res.is_ok() && o5.RaytracingTier.0 >= ommd::RAYTRACING_TIER_1_2
    }
}

/// The capabilities, from `query`.
pub(crate) fn caps(query: &mut Query) -> Caps {
    let mut o5 = [0u8; size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS5>()];
    let tier = if query(D3D12_FEATURE_D3D12_OPTIONS5.0, &mut o5) {
        read_i32(&o5, std::mem::offset_of!(D3D12_FEATURE_DATA_D3D12_OPTIONS5, RaytracingTier))
    } else {
        0
    };
    let mut shader_model = 0;
    for sm in SHADER_MODELS {
        let mut b = sm.to_le_bytes();
        if query(D3D12_FEATURE_SHADER_MODEL.0, &mut b) {
            shader_model = i32::from_le_bytes(b);
            break;
        }
    }
    let mut o22 = [0u8; size_of::<ommd::Options22>()];
    let ser_reorders = query(ommd::FEATURE_OPTIONS22, &mut o22).then(|| read_i32(&o22, 0) != 0);
    Caps { tier, shader_model, ser_reorders }
}

/// What the capabilities allow for our case (rays traced from the title's
/// compute and pixel shaders through inline `RayQuery`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Verdict {
    /// OMM arrays and OMM-linked BLAS can be built, and our SM 6.6 queries
    /// see them with the pipeline flag `RAYQUERY_ALLOW_OPACITY_MICROMAPS_ON_PRE_SM69_SHADERS`.
    pub omm: bool,
    /// SER's HLSL objects compile and run (SM 6.9 and ray tracing).
    pub ser_api: bool,
    /// SER would actually reorder (raygen shaders only).
    pub ser_reorders: bool,
    /// SER for inline `RayQuery` in compute or pixel shaders: never; the
    /// spec gives `HitObject` to raygen, closesthit and miss shaders only,
    /// and `MaybeReorderThread` to raygen only.
    pub ser_from_rayquery: bool,
}

pub(crate) fn verdict(c: Caps) -> Verdict {
    Verdict {
        omm: c.tier >= ommd::RAYTRACING_TIER_1_2,
        ser_api: c.tier >= D3D12_RAYTRACING_TIER_1_0.0 && c.shader_model >= 0x69,
        ser_reorders: c.tier >= D3D12_RAYTRACING_TIER_1_0.0 && c.shader_model >= 0x69 && c.ser_reorders == Some(true),
        ser_from_rayquery: false,
    }
}

fn device_query(device: &ID3D12Device) -> impl FnMut(i32, &mut [u8]) -> bool + '_ {
    move |feature, data| {
        // SAFETY: the structure is the size the feature writes.
        unsafe { device.CheckFeatureSupport(D3D12_FEATURE(feature), data.as_mut_ptr().cast(), data.len() as u32) }.is_ok()
    }
}

/// The prebuild sizes of one level-4 2-state OMM (an array of one) and of
/// a one-triangle BLAS linked to it: (array result, array scratch, BLAS
/// result). No GPU memory is read by a size query.
fn omm_prebuild(device: &ID3D12Device5) -> Option<(u64, u64, u64)> {
    let level = 4;
    let histogram = [ommd::HistogramEntry { count: 1, level, format: omm::Format::TwoState as u32 }];
    let array_desc = ommd::ArrayDesc {
        histogram_entries: 1,
        histogram: histogram.as_ptr(),
        input: 0,
        per_omm: 0,
        per_omm_stride: size_of::<ommd::OmmDesc>() as u64,
    };
    let array_inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE(ommd::TYPE_OPACITY_MICROMAP_ARRAY),
        Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
        NumDescs: 1,
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: (&raw const array_desc).cast() },
    };
    let triangles = D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
        VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
        IndexFormat: DXGI_FORMAT_UNKNOWN,
        VertexCount: 3,
        VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: 0, StrideInBytes: 12 },
        ..Default::default()
    };
    let linkage = ommd::Linkage { index_format: DXGI_FORMAT_UNKNOWN.0, ..Default::default() };
    let mut geometry = D3D12_RAYTRACING_GEOMETRY_DESC {
        Type: D3D12_RAYTRACING_GEOMETRY_TYPE(ommd::GEOMETRY_TYPE_OMM_TRIANGLES),
        Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_NONE,
        Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 { Triangles: triangles },
    };
    // SAFETY: `OmmTriangles` is the header's member of this union (16
    // bytes, inside `Triangles`' 48); both pointees outlive the queries.
    unsafe {
        std::ptr::write(
            (&raw mut geometry.Anonymous).cast::<ommd::OmmTriangles>(),
            ommd::OmmTriangles { triangles: (&raw const triangles).cast(), linkage: &raw const linkage },
        );
    }
    let blas_inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
        Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
        NumDescs: 1,
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: &geometry },
    };
    let mut array = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
    let mut blas = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
    // SAFETY: valid CPU descriptions for size queries.
    unsafe {
        device.GetRaytracingAccelerationStructurePrebuildInfo(&array_inputs, &mut array);
        device.GetRaytracingAccelerationStructurePrebuildInfo(&blas_inputs, &mut blas);
    }
    (array.ResultDataMaxSizeInBytes > 0 && blas.ResultDataMaxSizeInBytes > 0).then_some((
        array.ResultDataMaxSizeInBytes,
        array.ScratchDataSizeInBytes,
        blas.ResultDataMaxSizeInBytes,
    ))
}

/// Logs the probe when `CLANCY_RT_HW_PROBE=1`, and
/// notes `CLANCY_RT_OMM=1|bake` without `CLANCY_RT_OMM_REPLACE=1`.
pub(crate) fn report(device: &ID3D12Device) {
    if clancy_shader::emit::rt_omm_refused() {
        tracing::info!(
            "opacity micromaps: on (ray tracing tier 1.2; CLANCY_RT_OMM=0 turns them off): baked and linked, the software alpha walks kept (CLANCY_RT_OMM_REPLACE=1 skips them)"
        );
    }
    let probe_on = std::env::var_os("CLANCY_RT_HW_PROBE")
        .is_some_and(|v| v == "1");
    if !probe_on {
        return;
    }
    let c = caps(&mut device_query(device));
    let v = verdict(c);
    tracing::info!(
        raytracing_tier = c.tier,
        shader_model = format_args!("{:#x}", c.shader_model),
        ser_actually_reorders = ?c.ser_reorders,
        omm = v.omm,
        ser_api = v.ser_api,
        ser_reorders = v.ser_reorders,
        ser_from_rayquery = v.ser_from_rayquery,
        "CLANCY_RT_HW_PROBE: DXR 1.2 hardware features (OMM is tier 1.2; SER needs raygen shaders, not RayQuery)"
    );
    if !v.omm {
        return;
    }
    match device.cast::<ID3D12Device5>().ok().and_then(|d| omm_prebuild(&d)) {
        Some((array, scratch, blas)) => tracing::info!(
            omm_array_bytes = array,
            omm_array_scratch = scratch,
            omm_blas_bytes = blas,
            "CLANCY_RT_HW_PROBE: the device sizes a synthetic OMM array and OMM-linked BLAS"
        ),
        None => tracing::warn!("CLANCY_RT_HW_PROBE: tier 1.2, but the OMM prebuild size query returned 0"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn micromaps_are_off_by_default_on_nvidia_cards_before_the_rtx_40() {
        // RTX 3060 Ti (GA104), RTX 3090 (GA102), RTX 3050 laptop (GA107): off.
        assert!(!omm_by_default(0x10de, 0x2489));
        assert!(!omm_by_default(0x10de, 0x2204));
        assert!(!omm_by_default(0x10de, 0x25a2));
        // RTX 4090 (AD102), RTX 4060 (AD107), RTX 5090 (GB202): on.
        assert!(omm_by_default(0x10de, 0x2684));
        assert!(omm_by_default(0x10de, 0x2882));
        assert!(omm_by_default(0x10de, 0x2b85));
        // Other vendors: as the device says.
        assert!(omm_by_default(0x1002, 0x744c));
        assert!(omm_by_default(0x8086, 0xe20b));
    }

    use super::*;

    fn fake(tier: i32, runtime_sm: i32, device_sm: i32, options22: Option<bool>) -> impl FnMut(i32, &mut [u8]) -> bool {
        move |feature, data| match feature {
            f if f == D3D12_FEATURE_D3D12_OPTIONS5.0 => {
                let at = std::mem::offset_of!(D3D12_FEATURE_DATA_D3D12_OPTIONS5, RaytracingTier);
                data[at..at + 4].copy_from_slice(&tier.to_le_bytes());
                true
            }
            f if f == D3D12_FEATURE_SHADER_MODEL.0 => {
                let asked = i32::from_le_bytes(data[..4].try_into().unwrap());
                if asked > runtime_sm {
                    return false;
                }
                data[..4].copy_from_slice(&asked.min(device_sm).to_le_bytes());
                true
            }
            f if f == ommd::FEATURE_OPTIONS22 => match options22 {
                Some(r) => {
                    data[..4].copy_from_slice(&i32::from(r).to_le_bytes());
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    #[test]
    fn a_tier_1_2_sm_6_9_device_that_reorders() {
        let c = caps(&mut fake(12, 0x6A, 0x69, Some(true)));
        assert_eq!(c, Caps { tier: 12, shader_model: 0x69, ser_reorders: Some(true) });
        let v = verdict(c);
        assert!(v.omm && v.ser_api && v.ser_reorders);
        assert!(!v.ser_from_rayquery, "never from RayQuery");
    }

    #[test]
    fn an_older_runtime_refuses_new_models_and_options22() {
        let c = caps(&mut fake(11, 0x66, 0x68, None));
        assert_eq!(c, Caps { tier: 11, shader_model: 0x66, ser_reorders: None });
        let v = verdict(c);
        assert!(!v.omm && !v.ser_api && !v.ser_reorders);
    }

    #[test]
    fn ser_without_reordering_is_still_the_api() {
        let v = verdict(caps(&mut fake(12, 0x6A, 0x69, Some(false))));
        assert!(v.omm && v.ser_api && !v.ser_reorders);
        let v = verdict(caps(&mut fake(0, 0x6A, 0x69, Some(true))));
        assert!(!v.omm && !v.ser_api && !v.ser_reorders, "no ray tracing, no SER");
    }

    #[test]
    fn options22_is_the_header_feature() {
        assert_eq!(ommd::FEATURE_OPTIONS22, 65);
        assert_eq!(D3D12_FEATURE_D3D12_OPTIONS5.0, 27);
    }
}
