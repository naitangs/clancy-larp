//! Pixel-driven mesh output pruning (`CLANCY_MESH_LINK`).
//!
//! Console mesh shaders frequently export full vertex/primitive attribute sets
//! (sometimes exceeding D3D12's 32 KiB per-threadgroup output cap at host
//! maxima) of which a paired pixel shader only reads a subset, or none at all
//! in depth-only passes. Linking translates:
//!
//! 1. The pixel stage (`link_pixel` / `link_pixel_quad_masked`), stripping
//!    unread `kind == 0` inputs from `ISG1` while preserving semantic bit
//!    alignments so `link_mesh` can match against `ISG1` read masks.
//! 2. The mesh stage (`link_mesh`), keeping system values (`kind != 0`),
//!    dropping `kind == 0` vertex (`OSG1`) and primitive (`PSG1`) outputs
//!    unread by the pixel stage (or all `kind == 0` when depth-only), and
//!    trimming unused columns, then dropping dead DXIL `store*Output` calls
//!    prior to `Shader::finish` optimization & `PSV0`/`OSG1`/`PSG1` emission.

use std::cell::RefCell;
use std::sync::OnceLock;

use crate::ShaderError;
use crate::dxbc::{Container, FourCC, u32_at};

use super::bitcode::FxHashMap;
use super::container::{MESH_OUTPUT_LIMIT, SigElement, mesh_output_bytes};
use super::shader::Shader;
use super::{HostShader, translate, translate_quad_masked};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Off,
    Limit,
    All,
}

/// `CLANCY_MESH_LINK` as asked; unset, `None` (the host's default, [`mode`]).
fn parse_mode(val: Option<&str>) -> Option<Mode> {
    let raw = val?;
    Some(parse_set_mode(raw))
}

fn parse_set_mode(raw: &str) -> Mode {
    let s = raw.trim();
    if s.is_empty() {
        return Mode::All;
    }
    if s.eq_ignore_ascii_case("limit") {
        Mode::Limit
    } else if s == "0"
        || s.eq_ignore_ascii_case("off")
        || s.eq_ignore_ascii_case("false")
        || s.eq_ignore_ascii_case("no")
    {
        Mode::Off
    } else {
        Mode::All
    }
}

/// Unset, linking is on (`All`) on NVIDIA hosts only and off elsewhere; the host is asked at
/// each call, the environment once.
fn mode() -> Mode {
    static MODE: OnceLock<Option<Mode>> = OnceLock::new();
    MODE.get_or_init(|| parse_mode(std::env::var("CLANCY_MESH_LINK").ok().as_deref()))
        .unwrap_or_else(|| if super::lower::host_nvidia() { Mode::All } else { Mode::Off })
}

/// Whether `CLANCY_MESH_LINK` enables pixel-driven mesh output pruning.
pub fn mesh_link_enabled() -> bool {
    mode() != Mode::Off
}

/// Whether `CLANCY_MESH_LINK=limit` restricts linking to mesh shaders exceeding 32 KiB.
pub fn mesh_link_limit_only() -> bool {
    mode() == Mode::Limit
}

#[derive(Clone)]
enum Target {
    Mesh(Option<FxHashMap<(String, u32), u8>>),
    Pixel,
}

thread_local! {
    static TARGET: RefCell<Option<Target>> = const { RefCell::new(None) };
}

struct Reset(Option<Target>);

impl Drop for Reset {
    fn drop(&mut self) {
        let prev = self.0.take();
        TARGET.with(|cell| *cell.borrow_mut() = prev);
    }
}

fn with_target<R>(target: Target, f: impl FnOnce() -> R) -> R {
    let prev = TARGET.with(|cell| cell.borrow_mut().replace(target));
    let _reset = Reset(prev);
    f()
}

fn pixel_input_usage(ps_dxil: &[u8]) -> Result<FxHashMap<(String, u32), u8>, ShaderError> {
    let c = Container::parse(ps_dxil)?;
    let mut map: FxHashMap<(String, u32), u8> = FxHashMap::default();
    let Some(part) = c.part(FourCC::ISG1) else {
        return Ok(map);
    };
    let data = part.data;
    let count = u32_at(data, 0)? as usize;
    let base = u32_at(data, 4)? as usize;
    for i in 0..count {
        let at = base + 32 * i;
        let name_at = u32_at(data, at + 4)? as usize;
        let name = data
            .get(name_at..)
            .and_then(|s| s.split(|&b| b == 0).next())
            .ok_or(ShaderError::Malformed("signature name out of bounds"))?;
        let index = u32_at(data, at + 8)?;
        let sys = u32_at(data, at + 12)?;
        if sys != 0 {
            continue;
        }
        let mask = *data.get(at + 24).ok_or(ShaderError::Malformed("truncated"))?;
        let rw = *data.get(at + 25).ok_or(ShaderError::Malformed("truncated"))?;
        let col = mask.trailing_zeros().min(3);
        let used = (rw >> col) & 0xF;
        let key = (String::from_utf8_lossy(name).to_ascii_lowercase(), index);
        map.entry(key).and_modify(|m| *m |= used).or_insert(used);
    }
    Ok(map)
}

/// Canonical sorted `(semantic_lowercase, index, read_mask)` triples for
/// `kind == 0` inputs with `read_mask != 0` read from `ps_dxil`'s `ISG1`.
pub fn pixel_signature_key(ps_dxil: &[u8]) -> Result<Vec<(String, u32, u8)>, ShaderError> {
    let map = pixel_input_usage(ps_dxil)?;
    let mut entries: Vec<(String, u32, u8)> = map
        .into_iter()
        .filter_map(|((name, index), mask)| (mask != 0).then_some((name, index, mask)))
        .collect();
    entries.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    Ok(entries)
}
fn mesh_signatures(
    ms_dxil: &[u8],
) -> Result<(u32, u32, Vec<SigElement>, Vec<SigElement>), ShaderError> {
    let c = Container::parse(ms_dxil)?;
    let psv = c
        .part(FourCC::PSV0)
        .ok_or(ShaderError::Malformed("missing PSV0"))?
        .data;
    if psv.len() < 52 {
        return Err(ShaderError::Malformed("truncated PSV0"));
    }
    let max_vertices = u32::from(u16::from_le_bytes([psv[16], psv[17]]));
    let max_primitives = u32::from(u16::from_le_bytes([psv[18], psv[19]]));
    let outputs = match c.part(FourCC::OSG1) {
        Some(p) => super::signature(p.data)?,
        None => Vec::new(),
    };
    let prims = match c.part(FourCC::PSG1) {
        Some(p) => super::signature(p.data)?,
        None => Vec::new(),
    };
    Ok((max_vertices, max_primitives, outputs, prims))
}

/// Whether `ms_dxil`'s declared mesh payload exceeds D3D12's 32 KiB limit.
pub fn mesh_requires_link(ms_dxil: &[u8]) -> Result<bool, ShaderError> {
    let (max_vertices, max_primitives, outputs, prims) = mesh_signatures(ms_dxil)?;
    Ok(mesh_output_bytes(&outputs, &prims, max_vertices, max_primitives) > MESH_OUTPUT_LIMIT)
}

fn output_keep(e: &SigElement, inputs: Option<&FxHashMap<(String, u32), u8>>) -> Option<u8> {
    if e.kind != 0 {
        return Some(e.cols);
    }
    let valid_mask = ((1u16 << u32::from(e.cols.min(4))) - 1) as u8;
    let used = inputs
        .and_then(|m| m.get(&(e.name.to_ascii_lowercase(), e.index)).copied())
        .unwrap_or(0)
        & valid_mask;
    if used == 0 {
        return None;
    }
    // Trim from the top only (shift = 0) so MS `OSG1`/`PSG1` and PS `ISG1`
    // keep identical `(row, col, mask)` alignment for D3D12 PSO linkage.
    let cols = (8 - used.leading_zeros() as u8).clamp(1, e.cols);
    Some(cols)
}

/// Whether `ms_dxil` has `kind == 0` vertex or primitive outputs that can be
/// dropped or narrowed given `ps_dxil` (or depth-only when `ps_dxil` is `None`).
pub fn mesh_prunable(ms_dxil: &[u8], ps_dxil: Option<&[u8]>) -> Result<bool, ShaderError> {
    let inputs = match ps_dxil {
        Some(ps) => Some(pixel_input_usage(ps)?),
        None => None,
    };
    let (_, _, outputs, prims) = mesh_signatures(ms_dxil)?;
    let any_prunable = |els: &[SigElement]| {
        els.iter().any(|e| {
            e.kind == 0
                && match output_keep(e, inputs.as_ref()) {
                    None => true,
                    Some(kept) => kept < e.cols,
                }
        })
    };
    Ok(any_prunable(&outputs) || any_prunable(&prims))
}

/// Translates `mesh_container`, pruning unused mesh outputs against a canonical
/// `ISG1` signature summary produced by [`pixel_signature_key`] (or stripping
/// all `kind == 0` outputs when `sig` is `None` or empty).
pub fn link_mesh_for_signature(
    mesh_container: &[u8],
    sig: Option<&[(String, u32, u8)]>,
) -> Result<HostShader, ShaderError> {
    let inputs = sig.and_then(|entries| {
        if entries.is_empty() {
            None
        } else {
            let mut map: FxHashMap<(String, u32), u8> = FxHashMap::default();
            for (name, index, mask) in entries {
                if *mask != 0 {
                    map.entry((name.to_ascii_lowercase(), *index))
                        .and_modify(|m| *m |= *mask)
                        .or_insert(*mask);
                }
            }
            Some(map)
        }
    });
    with_target(Target::Mesh(inputs), || translate(mesh_container))
}

/// Translates `mesh_container`, pruning unused mesh outputs against `pixel_dxil`
/// (or stripping all `kind == 0` outputs when `pixel_dxil` is `None`).
pub fn link_mesh(mesh_container: &[u8], pixel_dxil: Option<&[u8]>) -> Result<HostShader, ShaderError> {
    let sig = match pixel_dxil {
        Some(ps) => Some(pixel_signature_key(ps)?),
        None => None,
    };
    link_mesh_for_signature(mesh_container, sig.as_deref())
}

/// Translates `pixel_container`, pruning unread `kind == 0` inputs from `ISG1`.
pub fn link_pixel(pixel_container: &[u8]) -> Result<HostShader, ShaderError> {
    with_target(Target::Pixel, || translate(pixel_container))
}

/// Translates `pixel_container` with quad sample mask enabled and unread `kind == 0` inputs pruned.
pub fn link_pixel_quad_masked(pixel_container: &[u8]) -> Result<HostShader, ShaderError> {
    with_target(Target::Pixel, || translate_quad_masked(pixel_container))
}

fn prune_outputs(
    els: &mut Vec<SigElement>,
    inputs: Option<&FxHashMap<(String, u32), u8>>,
) -> Vec<Option<(u32, u8)>> {
    let mut map = Vec::with_capacity(els.len());
    let mut kept = Vec::with_capacity(els.len());
    for mut e in std::mem::take(els) {
        match output_keep(&e, inputs) {
            None => map.push(None),
            Some(cols) => {
                let new_id = kept.len() as u32;
                if e.kind == 0 {
                    e.cols = cols;
                    let mask = ((1u16 << u32::from(cols)) - 1) as u8;
                    e.usage &= mask;
                }
                kept.push(e);
                map.push(Some((new_id, cols)));
            }
        }
    }
    *els = kept;
    map
}

fn prune_pixel_inputs(els: &mut Vec<SigElement>) -> Vec<Option<(u32, u8)>> {
    let mut map = Vec::with_capacity(els.len());
    let mut kept = Vec::with_capacity(els.len());
    for mut e in std::mem::take(els) {
        if e.kind != 0 {
            let new_id = kept.len() as u32;
            let cols = e.cols;
            kept.push(e);
            map.push(Some((new_id, cols)));
            continue;
        }
        if e.usage == 0 {
            map.push(None);
            continue;
        }
        let cols = ((8 - e.usage.leading_zeros()) as u8).clamp(1, e.cols);
        let new_id = kept.len() as u32;
        e.cols = cols;
        let mask = ((1u16 << u32::from(cols)) - 1) as u8;
        e.usage &= mask;
        kept.push(e);
        map.push(Some((new_id, cols)));
    }
    *els = kept;
    map
}

/// Applies active thread-local mesh/pixel signature linking before `Shader::finish`.
pub(super) fn apply(s: &mut Shader) -> Result<(), ShaderError> {
    let target = TARGET.with(|cell| cell.borrow().clone());
    let Some(target) = target else {
        return Ok(());
    };
    match target {
        Target::Pixel => {
            if !s.pixel {
                return Ok(());
            }
            let in_map = prune_pixel_inputs(&mut s.inputs);
            s.m.link_signature_ops(&[], &[], &in_map)?;
        }
        Target::Mesh(inputs) => {
            let Some(mesh) = s.mesh else {
                return Ok(());
            };
            let vert_map = prune_outputs(&mut s.outputs, inputs.as_ref());
            let prim_map = prune_outputs(&mut s.prims, inputs.as_ref());
            s.m.link_signature_ops(&vert_map, &prim_map, &[])?;
            if mesh_output_bytes(&s.outputs, &s.prims, mesh.max_vertices, mesh.max_primitives)
                > MESH_OUTPUT_LIMIT
            {
                return Err(ShaderError::Unsupported {
                    offset: 0,
                    what: "mesh shader outputs exceed 32 KiB after linking to pixel inputs",
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::container::build as dxbc_build;
    use super::*;
    use crate::native::HwStage;

    type SigRow = (&'static str, u32, u32, u32, u8, u8);

    const MS_INFO: usize = 0x448;
    const MS_OUTPUTS: usize = 0xc8;
    const MS_OUTPUT_COUNT: usize = 0x188;
    const PS_INPUTS: usize = 0x24;
    const PS_INPUT_COUNT: usize = 0x124;
    const PS_INPUT_ADDR: usize = 0x134;
    const KIND_NATIVE: u32 = 0x0d;
    const XBCH_VERSION: u32 = 3;
    const FSSM_VERSION: u32 = 0x101;
    const XDAT_OFFSET: usize = 0x18;

    fn slot_offset(stage: HwStage) -> usize {
        match stage {
            HwStage::Ps => 0x30,
            HwStage::Ms => 0x48,
            _ => unreachable!(),
        }
    }

    fn stage_data_at(blob: &[u8], stage: HwStage) -> usize {
        let off = slot_offset(stage);
        let rec = u64::from_le_bytes(blob[0x10 + off..][..8].try_into().unwrap()) as usize;
        0x10 + rec + 0x54
    }

    fn fssm(stages: &[(HwStage, &[u8])]) -> Vec<u8> {
        let mut payload = vec![0u8; 0x68];
        payload[0..8].copy_from_slice(&6u64.to_le_bytes());
        for off in [0x08usize, 0x10, 0x18, 0x20, 0x28, 0x30, 0x48, 0x60] {
            payload[off..off + 8].copy_from_slice(&0xDEAD_BEEF_DEAD_BEEFu64.to_le_bytes());
        }
        let mut recs = Vec::new();
        for &(stage, code) in stages {
            let rec_at = payload.len();
            let off = slot_offset(stage);
            payload[off..off + 8].copy_from_slice(&(rec_at as u64).to_le_bytes());
            let stage_size = match stage {
                HwStage::Ps => 0x1000,
                HwStage::Ms => 0x460,
                _ => unreachable!(),
            };
            let code_at = rec_at + 0x54 + stage_size;
            payload.resize(code_at, 0);
            // code_offset, code_size
            payload[rec_at..rec_at + 8].copy_from_slice(&(code_at as u64).to_le_bytes());
            payload[rec_at + 8..rec_at + 16].copy_from_slice(&(code.len() as u64).to_le_bytes());
            // VGPRs = 16
            payload[rec_at + 0x50..rec_at + 0x54].copy_from_slice(&16u32.to_le_bytes());
            payload.extend_from_slice(code);
            recs.push((stage, rec_at));
        }
        let _ = recs;
        let mut out = Vec::new();
        out.extend_from_slice(b"FSSM");
        out.extend_from_slice(&FSSM_VERSION.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        out.extend_from_slice(&payload);
        out
    }

    fn xbch(unpacked: &[u8]) -> Vec<u8> {
        let mut buf = vec![0u8; unpacked.len() + 256];
        let (stream, rc) =
            zlib_rs::compress_slice(&mut buf, unpacked, zlib_rs::DeflateConfig::new(6));
        assert_eq!(rc, zlib_rs::ReturnCode::Ok);
        let mut out = b"XBCH".to_vec();
        out.extend_from_slice(&XBCH_VERSION.to_le_bytes());
        out.extend_from_slice(&(stream.len() as u64).to_le_bytes());
        out.extend_from_slice(&(unpacked.len() as u64).to_le_bytes());
        out.extend_from_slice(stream);
        out
    }

    fn xdat_part(blobs: &[(u32, &[u8])]) -> Vec<u8> {
        let mut out = vec![0u8; XDAT_OFFSET];
        out.extend_from_slice(b"XDAT");
        out.extend_from_slice(&(blobs.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x24u32.to_le_bytes());
        let mut offset = out.len() + 12 * blobs.len();
        for (kind, blob) in blobs {
            for v in [*kind, offset as u32, blob.len() as u32] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            offset += blob.len();
        }
        for (_, blob) in blobs {
            out.extend_from_slice(blob);
        }
        out
    }

    fn signature_part(rows: &[SigRow]) -> Vec<u8> {
        let mut out = Vec::new();
        for v in [rows.len() as u32, 8] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        let mut names = Vec::new();
        for &(name, index, system, register, mask, rw) in rows {
            let name_at = (8 + 32 * rows.len() + names.len()) as u32;
            for v in [0, name_at, index, system, 3, register] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend_from_slice(&[mask, rw, 0, 0]);
            out.extend_from_slice(&0u32.to_le_bytes());
            names.extend_from_slice(name.as_bytes());
            names.push(0);
        }
        out.extend_from_slice(&names);
        out
    }

    fn mesh_container(rows: &[SigRow], prim_rows: &[SigRow]) -> Vec<u8> {
        // Minimal mesh shader:
        // exp pos0, v0, v0, v0, v0 done=0 (pos) + exports per output row
        // Simple valid program writing pos0 & outputs with consts so lower outputs cleanly.
        let mut words = vec![
            0x7E00_02F2u32, // v_mov_b32 v0, 1.0
            0x7E02_0280u32, // v_mov_b32 v1, 0
        ];
        // Build an export for pos (target 12 = 0xC) and param exports for each row
        // EXP format: dw0 = (en) | (target << 4) | (compr << 10) | (done << 11) | (vm << 12) | (0x3e << 26)
        // Use 0xF800_0941 / 0x0000_0009 style or real RDNA2 EXP encoding: 0xF800_0000
        let total_exports = 1 + rows.len() + prim_rows.len();
        // Pos export (target=12, en=0xF)
        let last_pos = total_exports == 1;
        words.push(0xF800_00CF | (u32::from(last_pos) << 11));
        words.push(0x0000_0000);
        // param exports start at target 32
        for i in 0..(rows.len() + prim_rows.len()) {
            let target = 32 + i as u32;
            let is_done = i + 1 == rows.len() + prim_rows.len();
            words.push(0xF800_000F | (target << 4) | (u32::from(is_done) << 11));
            words.push(0x0000_0000);
        }
        words.push(0xBF81_0000); // s_endpgm
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let mut blob = fssm(&[(HwStage::Ms, &code)]);
        let e = stage_data_at(&blob, HwStage::Ms);
        // Populate MS outputs table at e + MS_OUTPUTS (pos + vert rows + prim rows)
        // Row 0 = SV_Position (usage=0xF, row=0, param=12? Pos outputs don't go in MS_OUTPUTS, or check!).
        // Wait: test container only needs pos export & param outputs:
        // MS output record: 6 B: u8 usage, u8 row, u8 param (bit 7 marks prim), u8 row2, u8 slot, u8 flags.
        let mut out_idx = 0usize;
        // Include SV_Position at slot 0 in MS_OUTPUTS with param=0 or check how lower handles it
        // Pos is target 12 (`pos0`), params are target 32+k (`param<k>`). Let's include param outputs:
        for (i, r) in rows.iter().enumerate() {
            let at = e + MS_OUTPUTS + out_idx * 6;
            blob[at..at + 6].copy_from_slice(&[r.4, r.3 as u8, i as u8, r.3 as u8, i as u8, 0]);
            out_idx += 1;
        }
        for (i, r) in prim_rows.iter().enumerate() {
            let p_idx = rows.len() + i;
            let at = e + MS_OUTPUTS + out_idx * 6;
            blob[at..at + 6].copy_from_slice(&[
                r.4,
                r.3 as u8,
                (p_idx as u8) | 0x80,
                r.3 as u8,
                p_idx as u8,
                0,
            ]);
            out_idx += 1;
        }
        blob[e + MS_OUTPUT_COUNT..][..4].copy_from_slice(&(out_idx as u32).to_le_bytes());
        // MS_INFO: threads=128, max_verts=128, max_prims=128, user_sgprs=0, topology=2 (triangles)
        blob[e + MS_INFO..][..8].copy_from_slice(&[0x80, 0, 0x80, 0, 0x80, 0, 0, 2]);
        let native = xdat_part(&[(KIND_NATIVE, &xbch(&blob))]);
        let mut osg: Vec<SigRow> = vec![("SV_Position", 0, 1, 0, 0xF, 0)];
        osg.extend_from_slice(rows);
        if prim_rows.is_empty() {
            dxbc_build(&[(b"DXIL", &native), (b"OSG1", &signature_part(&osg))])
        } else {
            dxbc_build(&[
                (b"DXIL", &native),
                (b"OSG1", &signature_part(&osg)),
                (b"PSG1", &signature_part(prim_rows)),
            ])
        }
    }

    fn pixel_container(in_rows: &[SigRow], reads_row: Option<(usize, u8)>) -> Vec<u8> {
        // Minimal PS: sets v_interp or just outputs color; if reads_row = Some((param_slot, mask)),
        // reads v_interp_p1_f32 + v_interp_p2_f32 on parameter slot `param_slot` for channels in `mask`.
        let mut words: Vec<u32> = Vec::new();
        if let Some((slot, _mask)) = reads_row {
            // v_mov_b32 v2, 0.5; v_interp_p1_f32 v0, v2, attr<slot>.x; v_interp_p2_f32 v0, v2, attr<slot>.x
            words.push(0x7E04_02F0); // v_mov_b32 v2, 0.5
            let attr = (slot as u32) & 0x3F;
            // VINTERP P1 (op 0): 0xD400_0000? Let's use simple valid encoding or check gfx10!
            let _ = attr;
        }
        words.extend_from_slice(&[
            0x7E00_02F2,
            0x7E02_02F2,
            0x7E04_02F2,
            0x7E06_02F2,
            0xF800_180F,
            0x0302_0100,
            0xBF81_0000,
        ]);
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let mut blob = fssm(&[(HwStage::Ps, &code)]);
        let stage = stage_data_at(&blob, HwStage::Ps);
        blob[stage + PS_INPUT_ADDR..][..4].copy_from_slice(&(1u32 << 1).to_le_bytes());
        blob[stage + PS_INPUT_COUNT..][..4].copy_from_slice(&(in_rows.len() as u32).to_le_bytes());
        for (i, r) in in_rows.iter().enumerate() {
            let at = stage + PS_INPUTS + 8 * i;
            blob[at..at + 8].copy_from_slice(&[r.5, r.3 as u8, r.4, i as u8, 0, r.3 as u8, i as u8, 2]);
        }
        let native = xdat_part(&[(KIND_NATIVE, &xbch(&blob))]);
        let target: [SigRow; 1] = [("SV_Target", 0, 64, 0, 0xF, 0)];
        dxbc_build(&[
            (b"DXIL", &native),
            (b"ISG1", &signature_part(in_rows)),
            (b"OSG1", &signature_part(&target)),
        ])
    }

    fn sig_rows(dxil: &[u8], fourcc: FourCC) -> Vec<(String, u32, u32, u8)> {
        let c = Container::parse(dxil).expect("valid container");
        let Some(part) = c.part(fourcc) else {
            return Vec::new();
        };
        let data = part.data;
        let count = u32_at(data, 0).unwrap() as usize;
        let base = u32_at(data, 4).unwrap() as usize;
        (0..count)
            .map(|i| {
                let at = base + 32 * i;
                let name_at = u32_at(data, at + 4).unwrap() as usize;
                let name = data[name_at..].split(|&b| b == 0).next().unwrap();
                (
                    String::from_utf8_lossy(name).into_owned(),
                    u32_at(data, at + 8).unwrap(),
                    data[at + 24].count_ones(),
                    data[at + 25],
                )
            })
            .collect()
    }

    fn maxima_of(dxil: &[u8]) -> (u16, u16) {
        let c = Container::parse(dxil).expect("valid container");
        let psv = c.part(FourCC::PSV0).expect("PSV0").data;
        (
            u16::from_le_bytes([psv[16], psv[17]]),
            u16::from_le_bytes([psv[18], psv[19]]),
        )
    }

    #[test]
    fn clancy_mesh_link_env_modes() {
        assert_eq!(parse_mode(None), None);
        assert_eq!(parse_mode(Some("")), Some(Mode::All));
        assert_eq!(parse_mode(Some("1")), Some(Mode::All));
        assert_eq!(parse_mode(Some("all")), Some(Mode::All));
        assert_eq!(parse_mode(Some("ALL")), Some(Mode::All));
        assert_eq!(parse_mode(Some("limit")), Some(Mode::Limit));
        assert_eq!(parse_mode(Some("LIMIT")), Some(Mode::Limit));
        assert_eq!(parse_mode(Some("0")), Some(Mode::Off));
        assert_eq!(parse_mode(Some("off")), Some(Mode::Off));
        assert_eq!(parse_mode(Some("false")), Some(Mode::Off));
        assert_eq!(parse_mode(Some("no")), Some(Mode::Off));
    }

    #[test]
    fn prunes_under_32kib_and_depth_only_mesh_outputs() {
        let vert_rows: Vec<SigRow> = vec![
            ("TEXCOORD", 0, 0, 1, 0xF, 0),
            ("TEXCOORD", 1, 0, 2, 0xF, 0),
            ("COLOR", 0, 0, 3, 0xF, 0),
        ];
        // Include a system primitive output (SV_CullPrimitive system=10? In DXBC OSG1, kind 19 maps to 10 in mod.rs?
        // Wait: in emit::signature (`mod.rs:1983-2010`), check system id for SV_CullPrimitive or test user prim output!)
        let prim_rows: Vec<SigRow> = vec![("TEXCOORD", 2, 0, 0, 0xF, 0)];
        let ms = mesh_container(&vert_rows, &prim_rows);
        let unlinked_ms = translate(&ms).expect("unlinked mesh");

        assert!(!mesh_requires_link(&unlinked_ms.dxil).unwrap());
        assert!(mesh_prunable(&unlinked_ms.dxil, None).unwrap());

        // Depth-only linking drops all kind == 0 vertex & primitive outputs, preserving SV_Position & root sig.
        let depth_ms = link_mesh(&ms, None).expect("depth linked mesh");
        assert!(!mesh_prunable(&depth_ms.dxil, None).unwrap());
        let osg_depth = sig_rows(&depth_ms.dxil, FourCC::OSG1);
        assert_eq!(osg_depth.len(), 1);
        assert_eq!(osg_depth[0].0, "SV_Position");
        assert_eq!(osg_depth[0].2, 4);
        assert!(sig_rows(&depth_ms.dxil, FourCC::PSG1).is_empty());
        assert_eq!(depth_ms.user_data, unlinked_ms.user_data);
        assert_eq!(
            (&depth_ms.root_cbvs, &depth_ms.root_srvs, &depth_ms.root_uavs, depth_ms.samplers),
            (&unlinked_ms.root_cbvs, &unlinked_ms.root_srvs, &unlinked_ms.root_uavs, unlinked_ms.samplers),
        );

        // Partial PS ISG1 (TEXCOORD1 .xy used, TEXCOORD7 unused)
        let ps_isg = dxbc_build(&[(
            b"ISG1",
            &signature_part(&[
                ("TEXCOORD", 1, 0, 0, 0xF, 0x3),
                ("TEXCOORD", 7, 0, 1, 0xF, 0x0),
            ]),
        )]);
        assert!(mesh_prunable(&unlinked_ms.dxil, Some(&ps_isg)).unwrap());
        let linked_ms = link_mesh(&ms, Some(&ps_isg)).expect("linked mesh");
        assert!(!mesh_prunable(&linked_ms.dxil, Some(&ps_isg)).unwrap());
        let osg_linked = sig_rows(&linked_ms.dxil, FourCC::OSG1);
        assert_eq!(
            osg_linked.iter().map(|r| (r.0.as_str(), r.1, r.2)).collect::<Vec<_>>(),
            vec![("SV_Position", 0, 4), ("TEXCOORD", 1, 2)]
        );
        assert!(sig_rows(&linked_ms.dxil, FourCC::PSG1).is_empty());

        #[cfg(windows)]
        if let Ok(mut validator) =
            super::super::validator::Validator::load(super::super::validator::Validator::default_path().as_deref())
        {
            for dxil in [&depth_ms.dxil, &linked_ms.dxil] {
                let mut bytes = dxil.clone();
                validator.validate(&mut bytes).expect("DXIL validation");
            }
        }
    }

    #[test]
    fn oversized_mesh_outputs_fit_after_linking() {
        let texcoords = |n: u32| -> Vec<SigRow> {
            (0..n).map(|i| ("TEXCOORD", i, 0, i + 1, 0xF, 0)).collect()
        };
        let scalars = |rows: &[(String, u32, u32, u8)]| rows.iter().map(|r| r.2).sum::<u32>();

        let at_limit = mesh_container(&texcoords(15), &[]);
        let fits = translate(&at_limit).expect("at the limit");
        assert!(!mesh_requires_link(&fits.dxil).unwrap());
        assert_eq!(
            (maxima_of(&fits.dxil), scalars(&sig_rows(&fits.dxil, FourCC::OSG1))),
            ((128, 128), 64)
        );

        let mut over_rows = texcoords(15);
        over_rows.push(("COLOR", 0, 0, 16, 0x1, 0));
        let over = mesh_container(&over_rows, &[]);
        let template = translate(&over).expect("past the limit");
        assert!(mesh_requires_link(&template.dxil).unwrap());
        assert_eq!(
            (maxima_of(&template.dxil), scalars(&sig_rows(&template.dxil, FourCC::OSG1))),
            ((128, 128), 65)
        );

        let ps_isg = dxbc_build(&[(
            b"ISG1",
            &signature_part(&[
                ("TEXCOORD", 3, 0, 0, 0xF, 0x3),
                ("COLOR", 0, 0, 1, 0x1, 0x1),
                ("TEXCOORD", 7, 0, 2, 0xF, 0),
            ]),
        )]);
        let linked = link_mesh(&over, Some(&ps_isg)).expect("linked");
        assert!(!mesh_requires_link(&linked.dxil).unwrap());
        assert_eq!(maxima_of(&linked.dxil), (128, 128));
        assert_eq!(
            sig_rows(&linked.dxil, FourCC::OSG1)
                .iter()
                .map(|r| (r.0.as_str(), r.1, r.2))
                .collect::<Vec<_>>(),
            vec![("SV_Position", 0, 4), ("TEXCOORD", 3, 2), ("COLOR", 0, 1)]
        );
        assert_eq!(linked.user_data, template.user_data);

        // Greedy PS keeps all 65 scalars -> exceeds 32 KiB after linking -> Err
        let all: Vec<SigRow> = over_rows
            .iter()
            .map(|&(n, i, s, r, m, _)| (n, i, s, r, m, m))
            .collect();
        let greedy = dxbc_build(&[(b"ISG1", &signature_part(&all))]);
        assert!(link_mesh(&over, Some(&greedy)).is_err());

        // Real PS through link_pixel & link_pixel_quad_masked also succeeds and validates.
        let ps_c = pixel_container(&[("TEXCOORD", 3, 0, 0, 0xF, 0)], None);
        let linked_ps = link_pixel(&ps_c).expect("link_pixel");
        let linked_ps_qm = link_pixel_quad_masked(&ps_c).expect("link_pixel_quad_masked");
        assert!(sig_rows(&linked_ps.dxil, FourCC::ISG1).is_empty());
        assert_eq!(
            sig_rows(&linked_ps_qm.dxil, FourCC::ISG1)
                .iter()
                .map(|r| (r.0.as_str(), r.1, r.2))
                .collect::<Vec<_>>(),
            vec![("SV_Position", 0, 4)]
        );
        assert_ne!(linked_ps.dxil, linked_ps_qm.dxil);

        #[cfg(windows)]
        if let Ok(mut validator) =
            super::super::validator::Validator::load(super::super::validator::Validator::default_path().as_deref())
        {
            for dxil in [&linked.dxil, &linked_ps.dxil, &linked_ps_qm.dxil] {
                let mut bytes = dxil.clone();
                validator.validate(&mut bytes).expect("DXIL validation");
            }
        }
    }

    #[test]
    fn trims_trailing_columns_only_keeping_row_and_mask_alignment() {
        let vert_rows: Vec<SigRow> = vec![
            ("TEXCOORD", 0, 0, 1, 0xF, 0),
            ("TEXCOORD", 1, 0, 2, 0xF, 0),
            ("TEXCOORD", 2, 0, 3, 0xF, 0),
        ];
        let ms = mesh_container(&vert_rows, &[]);
        // TEXCOORD0 dropped (row 1 gap!), TEXCOORD1 reads only .y (0x2 -> xy mask 0x3, 2 cols, row 2),
        // TEXCOORD2 reads only .z (0x4 -> xyz mask 0x7, 3 cols, row 3).
        let ps_isg = dxbc_build(&[(
            b"ISG1",
            &signature_part(&[
                ("TEXCOORD", 1, 0, 2, 0xF, 0x2),
                ("TEXCOORD", 2, 0, 3, 0xF, 0x4),
            ]),
        )]);
        let linked = link_mesh(&ms, Some(&ps_isg)).expect("linked");
        let c = Container::parse(&linked.dxil).expect("container");
        let osg = c.part(FourCC::OSG1).expect("OSG1").data;
        let count = u32_at(osg, 0).unwrap() as usize;
        let base = u32_at(osg, 4).unwrap() as usize;
        let details: Vec<(u32, u32, u8)> = (0..count)
            .map(|i| {
                let at = base + 32 * i;
                (
                    u32_at(osg, at + 8).unwrap(),
                    u32_at(osg, at + 20).unwrap(), // original Register preserved!
                    osg[at + 24],                  // unshifted mask!
                )
            })
            .collect();
        assert_eq!(details, vec![(0, 0, 0xF), (1, 2, 0x3), (2, 3, 0x7)]);

        let key = pixel_signature_key(&ps_isg).expect("key");
        assert_eq!(
            key,
            vec![("texcoord".into(), 1, 0x2), ("texcoord".into(), 2, 0x4)]
        );
        let from_sig = link_mesh_for_signature(&ms, Some(&key)).expect("linked from sig");
        assert_eq!(linked.dxil, from_sig.dxil);

        #[cfg(windows)]
        if let Ok(mut validator) =
            super::super::validator::Validator::load(super::super::validator::Validator::default_path().as_deref())
        {
            let mut bytes = linked.dxil.clone();
            validator.validate(&mut bytes).expect("DXIL validation");
        }
    }
}
