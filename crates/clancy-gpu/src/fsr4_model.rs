//! Native FSR 4 model selector (FP8 / INT8 / INT8 RDNA2 / INT8 Lite) for AMD's FidelityFX
//! upscaler runtime (`amd_fidelityfx_upscaler_dx12.dll` / `amdxcffx64.dll`), driven by
//! `CLANCY_FSR_VERSION` without any third-party proxy DLL.
//!
//! Each FSR 4 model in FFX SDK 2.x is backed by its own `ffxProvider_*` RTTI class whose
//! `vtable[2]` (`IsSupported(device)`) decides whether FFX selects that model. Patching those
//! vtable slots when `CLANCY_FSR_VERSION` requests a specific INT8 variant lets RDNA 2 / RDNA 3
//! GPUs run `INT8 Lite` or `INT8 RDNA2` directly on AMD's signed SDK library.

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Fsr4Model {
    Fp8 = 0,
    Int8 = 1,
    Int8Rdna2 = 2,
    Int8Lite = 3,
}

impl Fsr4Model {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fp8 => "FP8",
            Self::Int8 => "INT8",
            Self::Int8Rdna2 => "INT8 RDNA2",
            Self::Int8Lite => "INT8 Lite",
        }
    }

    pub const fn class_name(self) -> &'static str {
        match self {
            Self::Fp8 => "ffxProvider_FSR4",
            Self::Int8 => "ffxProvider_FSR4_Int8",
            Self::Int8Rdna2 => "ffxProvider_FSR4_Int8_Navi2",
            Self::Int8Lite => "ffxProvider_FSR4Lite_Int8",
        }
    }

    const fn ignore_support_check(self) -> bool {
        matches!(self, Self::Int8 | Self::Int8Rdna2 | Self::Int8Lite)
    }

    const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Fp8),
            1 => Some(Self::Int8),
            2 => Some(Self::Int8Rdna2),
            3 => Some(Self::Int8Lite),
            _ => None,
        }
    }
}

const MODELS: [Fsr4Model; 4] = [Fsr4Model::Fp8, Fsr4Model::Int8, Fsr4Model::Int8Rdna2, Fsr4Model::Int8Lite];
const IS_SUPPORTED_INDEX: usize = 2;

/// Parses `CLANCY_FSR_VERSION` into `(ffx_version_prefix, optional_fsr4_model)`.
pub fn parse_version_arg(raw: &str) -> (String, Option<Fsr4Model>) {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "4-int8-lite" | "int8-lite" | "lite" => ("4".to_owned(), Some(Fsr4Model::Int8Lite)),
        "4-int8-rdna2" | "int8-rdna2" | "rdna2" | "navi2" => ("4".to_owned(), Some(Fsr4Model::Int8Rdna2)),
        "4-int8" | "int8" => ("4".to_owned(), Some(Fsr4Model::Int8)),
        _ => (trimmed.to_owned(), None),
    }
}

/// Model requested by `CLANCY_FSR_VERSION`, if any.
pub fn requested() -> Option<Fsr4Model> {
    let raw = std::env::var("CLANCY_FSR_VERSION").ok()?;
    parse_version_arg(&raw).1
}

type IsSupportedFn = unsafe extern "C" fn(provider: *mut c_void, device: *mut c_void) -> bool;

struct PatchedEntry {
    vtable: usize,
    model: Fsr4Model,
    orig: IsSupportedFn,
}

#[derive(Default)]
struct HookState {
    hooked_modules: Vec<usize>,
    patched: Vec<PatchedEntry>,
}

static STATE: OnceLock<Mutex<HookState>> = OnceLock::new();
static SELECTED: AtomicU8 = AtomicU8::new(u8::MAX);
static CONFIRMED: AtomicU8 = AtomicU8::new(u8::MAX);
static LOGGED_PROBES: AtomicU32 = AtomicU32::new(0);

fn state() -> &'static Mutex<HookState> {
    STATE.get_or_init(|| Mutex::new(HookState::default()))
}

fn override_support_decision(model: Fsr4Model, selected: Option<Fsr4Model>, orig_ok: bool) -> bool {
    match selected {
        Some(sel) => model == sel && (orig_ok || sel.ignore_support_check()),
        None => orig_ok,
    }
}

/// Currently active FSR 4 model override, `Some` only when at least two provider vtables are hooked.
pub fn active_override() -> Option<Fsr4Model> {
    let sel = Fsr4Model::from_u8(CONFIRMED.load(Relaxed))
        .or_else(|| Fsr4Model::from_u8(SELECTED.load(Relaxed)))?;
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    (guard.patched.len() >= 2).then_some(sel)
}

unsafe extern "C" fn hk_is_supported(provider: *mut c_void, device: *mut c_void) -> bool {
    if provider.is_null() {
        return false;
    }
    // SAFETY: `provider` is a C++ object whose first pointer-sized field is its vtable.
    let vtable = unsafe { *(provider as *const usize) };
    let found = {
        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        guard.patched.iter().find(|e| e.vtable == vtable).map(|e| (e.model, e.orig))
    };
    let Some((model, orig)) = found else {
        return false;
    };
    // SAFETY: `orig` is the original virtual method pointer for this `ffxProvider_*` class.
    let orig_ok = unsafe { orig(provider, device) };
    let selected = Fsr4Model::from_u8(SELECTED.load(Relaxed));
    let result = override_support_decision(model, selected, orig_ok);
    if !device.is_null() {
        if result {
            CONFIRMED.store(model as u8, Relaxed);
        }
        let key = ((model as u32) << 2) | ((orig_ok as u32) << 1) | (result as u32);
        let bit = 1u32 << key;
        if LOGGED_PROBES.fetch_or(bit, Relaxed) & bit == 0 {
            tracing::info!(
                class = model.class_name(),
                model = model.label(),
                orig = orig_ok,
                selected = result,
                "FSR4: provider support probe"
            );
        }
    }
    result
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Preloads `amd_fidelityfx_upscaler_dx12.dll` (if present beside the loader) and hooks FSR 4
/// provider vtables so `model` is selected on the next `ffxQuery`/`ffxCreateContext`.
pub fn activate(model: Fsr4Model, loader_dir: Option<&Path>) {
    use windows_sys::Win32::System::LibraryLoader::{LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
    SELECTED.store(model as u8, Relaxed);
    CONFIRMED.store(u8::MAX, Relaxed);
    LOGGED_PROBES.store(0, Relaxed);
    if let Some(dir) = loader_dir {
        let upscaler = dir.join("amd_fidelityfx_upscaler_dx12.dll");
        if upscaler.is_file() {
            let w = wide(&upscaler.display().to_string());
            // SAFETY: null-terminated path to an existing DLL in the FidelityFX folder.
            let module = unsafe { LoadLibraryExW(w.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
            if !module.is_null() {
                hook_module(module as usize, "amd_fidelityfx_upscaler_dx12.dll", model);
            }
        }
    }
    hook_loaded_driver_module();
}

/// Hooks `amd_fidelityfx_upscaler_dx12.dll` and/or `amdxcffx64.dll` if already mapped in-process.
pub fn hook_loaded_driver_module() {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    let Some(model) = Fsr4Model::from_u8(SELECTED.load(Relaxed)) else {
        return;
    };
    for (name, wide_name) in [
        ("amd_fidelityfx_upscaler_dx12.dll", wide("amd_fidelityfx_upscaler_dx12.dll")),
        ("amdxcffx64.dll", wide("amdxcffx64.dll")),
    ] {
        // SAFETY: null-terminated module name.
        let module = unsafe { GetModuleHandleW(wide_name.as_ptr()) };
        if !module.is_null() {
            hook_module(module as usize, name, model);
        }
    }
}

fn hook_module(module: usize, module_name: &str, model: Fsr4Model) {
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if guard.hooked_modules.contains(&module) {
        return;
    }
    guard.hooked_modules.push(module);

    let mut found = Vec::new();
    for m in MODELS {
        // SAFETY: `module` is a live loaded PE64 DLL handle.
        if let Some(vt) = unsafe { find_vtable_in_mapped_module(module as *const u8, m.class_name()) } {
            found.push((m, vt));
        }
    }
    if found.len() < 2 {
        tracing::debug!(module = module_name, providers = found.len(), "FSR4: module has fewer than 2 provider vtables; skipping model hook");
        return;
    }

    let mut patched_count = 0usize;
    for (m, vt) in found {
        // SAFETY: `find_vtable_in_mapped_module` verified `vt` and `vt[2]` point inside `.rdata`/code.
        let slot = unsafe { vt.add(IS_SUPPORTED_INDEX) };
        let orig_addr = unsafe { *slot };
        let mut old_prot = 0u32;
        // SAFETY: `slot` is an 8-byte aligned vtable entry in `.rdata`.
        let prot_ok = unsafe { VirtualProtect(slot.cast(), std::mem::size_of::<usize>(), PAGE_READWRITE, &mut old_prot) };
        if prot_ok == 0 {
            tracing::warn!(module = module_name, class = m.class_name(), "FSR4: VirtualProtect failed for provider vtable");
            continue;
        }
        // SAFETY: `slot` is writable while `PAGE_READWRITE` is active, and `hk_is_supported` matches `IsSupportedFn`.
        unsafe {
            *slot = hk_is_supported as *const () as usize;
            let _ = VirtualProtect(slot.cast(), std::mem::size_of::<usize>(), old_prot, &mut old_prot);
        }
        // SAFETY: `orig_addr` was validated as pointing into an executable code section.
        let orig: IsSupportedFn = unsafe { std::mem::transmute::<usize, IsSupportedFn>(orig_addr) };
        guard.patched.push(PatchedEntry { vtable: vt as usize, model: m, orig });
        patched_count += 1;
    }

    if patched_count >= 2 {
        tracing::info!(module = module_name, providers = patched_count, model = model.label(), "FSR4: hooked provider vtables for model selection");
    }
}

#[derive(Clone, Copy)]
struct SectionSlice {
    va: usize,
    size: usize,
    is_code: bool,
    is_writable: bool,
}

#[inline]
unsafe fn read_u16(p: *const u8) -> u16 {
    // SAFETY: caller ensures `p` is within valid mapped PE memory.
    unsafe { p.cast::<u16>().read_unaligned() }
}

#[inline]
unsafe fn read_u32(p: *const u8) -> u32 {
    // SAFETY: caller ensures `p` is within valid mapped PE memory.
    unsafe { p.cast::<u32>().read_unaligned() }
}

#[inline]
unsafe fn read_usize(p: *const u8) -> usize {
    // SAFETY: caller ensures `p` is within valid mapped PE memory.
    unsafe { p.cast::<usize>().read_unaligned() }
}

/// Locates the MSVC x64 RTTI vtable for `class_name` in a mapped PE64 image.
///
/// # Safety
/// `base` must point to a valid mapped PE64 image in memory (for example a loaded `HMODULE`).
unsafe fn find_vtable_in_mapped_module(base: *const u8, class_name: &str) -> Option<*mut usize> {
    const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
    const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;
    if base.is_null() {
        return None;
    }
    // SAFETY: DOS header is at offset 0 of a valid PE image.
    if unsafe { read_u16(base) } != 0x5A4D {
        return None;
    }
    let e_lfanew = unsafe { read_u32(base.add(0x3C)) } as usize;
    let nt = unsafe { base.add(e_lfanew) };
    if unsafe { read_u32(nt) } != 0x0000_4550 {
        return None;
    }
    let num_sections = unsafe { read_u16(nt.add(6)) } as usize;
    let opt_size = unsafe { read_u16(nt.add(20)) } as usize;
    let opt_magic = unsafe { read_u16(nt.add(24)) };
    if opt_magic != 0x20B {
        return None;
    }

    let sec_table = unsafe { nt.add(24 + opt_size) };
    let mut sections = Vec::with_capacity(num_sections);
    for i in 0..num_sections {
        let s = unsafe { sec_table.add(i * 40) };
        let vsize = unsafe { read_u32(s.add(8)) } as usize;
        let va = unsafe { read_u32(s.add(12)) } as usize;
        let rsize = unsafe { read_u32(s.add(16)) } as usize;
        let chars = unsafe { read_u32(s.add(36)) };
        let size = if vsize != 0 { vsize } else { rsize };
        if va != 0 && size != 0 {
            sections.push(SectionSlice {
                va,
                size,
                is_code: (chars & IMAGE_SCN_MEM_EXECUTE) != 0,
                is_writable: (chars & IMAGE_SCN_MEM_WRITE) != 0,
            });
        }
    }

    let base_addr = base as usize;
    let mut td_rva: Option<u32> = None;
    'outer: for prefix in [".?AV", ".?AU"] {
        let mut needle = Vec::with_capacity(prefix.len() + class_name.len() + 3);
        needle.extend_from_slice(prefix.as_bytes());
        needle.extend_from_slice(class_name.as_bytes());
        needle.extend_from_slice(b"@@\0");
        for s in sections.iter().filter(|s| !s.is_code && s.is_writable) {
            // SAFETY: section range is mapped inside the PE image.
            let bytes = unsafe { std::slice::from_raw_parts(base.add(s.va), s.size) };
            if let Some(pos) = bytes.windows(needle.len()).position(|w| w == needle.as_slice())
                && pos >= 16
            {
                td_rva = Some((s.va + pos - 16) as u32);
                break 'outer;
            }
        }
    }
    let td_rva = td_rva?;

    let mut col_rva: Option<u32> = None;
    'col: for s in sections.iter().filter(|s| !s.is_code && !s.is_writable) {
        let bytes = unsafe { std::slice::from_raw_parts(base.add(s.va), s.size) };
        let mut off = 0usize;
        while off + 24 <= bytes.len() {
            let p = unsafe { bytes.as_ptr().add(off) };
            let sig = unsafe { read_u32(p) };
            let offset = unsafe { read_u32(p.add(4)) };
            let td = unsafe { read_u32(p.add(12)) };
            let self_rva = unsafe { read_u32(p.add(20)) };
            let cand_rva = (s.va + off) as u32;
            if sig == 1 && offset == 0 && td == td_rva && self_rva == cand_rva {
                col_rva = Some(cand_rva);
                break 'col;
            }
            off += 4;
        }
    }
    let col_va = base_addr + col_rva? as usize;

    for s in sections.iter().filter(|s| !s.is_code && !s.is_writable) {
        let bytes = unsafe { std::slice::from_raw_parts(base.add(s.va), s.size) };
        let ptr_sz = std::mem::size_of::<usize>();
        let mut off = 0usize;
        while off + ptr_sz * (IS_SUPPORTED_INDEX + 2) <= bytes.len() {
            let p = unsafe { bytes.as_ptr().add(off) };
            if unsafe { read_usize(p) } == col_va {
                let vt = unsafe { base.add(s.va + off + ptr_sz) } as *mut usize;
                let fn2 = unsafe { *vt.add(IS_SUPPORTED_INDEX) };
                let in_code = sections.iter().filter(|c| c.is_code).any(|c| {
                    let start = base_addr + c.va;
                    fn2 >= start && fn2 < start + c.size
                });
                if in_code {
                    return Some(vt);
                }
            }
            off += ptr_sz;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fsr4_model_and_plain_version_arguments() {
        assert_eq!(parse_version_arg("4-int8-lite"), ("4".into(), Some(Fsr4Model::Int8Lite)));
        assert_eq!(parse_version_arg(" INT8-RDNA2 "), ("4".into(), Some(Fsr4Model::Int8Rdna2)));
        assert_eq!(parse_version_arg("4-int8"), ("4".into(), Some(Fsr4Model::Int8)));
        assert_eq!(parse_version_arg("3"), ("3".into(), None));
        assert_eq!(parse_version_arg("4"), ("4".into(), None));
    }

    #[test]
    fn override_support_decision_matches_model_contract() {
        for m in MODELS {
            assert!(!override_support_decision(m, None, false));
            assert!(override_support_decision(m, None, true));
        }
        for sel in [Fsr4Model::Int8, Fsr4Model::Int8Rdna2, Fsr4Model::Int8Lite] {
            for m in MODELS {
                assert_eq!(override_support_decision(m, Some(sel), false), m == sel);
                assert_eq!(override_support_decision(m, Some(sel), true), m == sel);
            }
        }
        for m in MODELS {
            assert!(!override_support_decision(m, Some(Fsr4Model::Fp8), false));
            assert_eq!(override_support_decision(m, Some(Fsr4Model::Fp8), true), m == Fsr4Model::Fp8);
        }
    }

    #[test]
    fn finds_rtti_vtable_in_synthetic_pe64_image() {
        // Build a minimal mapped PE64 image with .text (0x1000), .rdata (0x2000), .data (0x3000).
        let mut img = vec![0u8; 0x4000];
        img[0..2].copy_from_slice(&0x5A4Du16.to_le_bytes());
        img[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        let nt = 0x80usize;
        img[nt..nt + 4].copy_from_slice(&0x0000_4550u32.to_le_bytes());
        img[nt + 6..nt + 8].copy_from_slice(&3u16.to_le_bytes());
        img[nt + 20..nt + 22].copy_from_slice(&0xF0u16.to_le_bytes());
        img[nt + 24..nt + 26].copy_from_slice(&0x20Bu16.to_le_bytes());

        let secs = nt + 24 + 0xF0;
        let write_sec = |buf: &mut [u8], idx: usize, va: u32, size: u32, chars: u32| {
            let o = secs + idx * 40;
            buf[o + 8..o + 12].copy_from_slice(&size.to_le_bytes());
            buf[o + 12..o + 16].copy_from_slice(&va.to_le_bytes());
            buf[o + 16..o + 20].copy_from_slice(&size.to_le_bytes());
            buf[o + 36..o + 40].copy_from_slice(&chars.to_le_bytes());
        };
        write_sec(&mut img, 0, 0x1000, 0x1000, 0x6000_0020); // .text
        write_sec(&mut img, 1, 0x2000, 0x1000, 0x4000_0040); // .rdata
        write_sec(&mut img, 2, 0x3000, 0x1000, 0xC000_0040); // .data

        let base = img.as_ptr() as usize;
        // TypeDescriptor at 0x3020; name at +16 = 0x3030.
        let td_rva = 0x3020u32;
        let mangled = b".?AVffxProvider_FSR4Lite_Int8@@\0";
        img[0x3030..0x3030 + mangled.len()].copy_from_slice(mangled);

        // CompleteObjectLocator at 0x2000.
        let col_rva = 0x2000u32;
        img[0x2000..0x2004].copy_from_slice(&1u32.to_le_bytes());
        img[0x2004..0x2008].copy_from_slice(&0u32.to_le_bytes());
        img[0x200C..0x2010].copy_from_slice(&td_rva.to_le_bytes());
        img[0x2014..0x2018].copy_from_slice(&col_rva.to_le_bytes());

        // Vtable pointer slot at 0x2100 = COL VA, vtable starts at 0x2108.
        let col_va = base + col_rva as usize;
        let fn_in_text = base + 0x1200;
        img[0x2100..0x2108].copy_from_slice(&col_va.to_le_bytes());
        img[0x2108..0x2110].copy_from_slice(&fn_in_text.to_le_bytes());
        img[0x2110..0x2118].copy_from_slice(&fn_in_text.to_le_bytes());
        img[0x2118..0x2120].copy_from_slice(&fn_in_text.to_le_bytes());

        // SAFETY: `img` is a valid mapped PE64-layout buffer for this test.
        let found = unsafe { find_vtable_in_mapped_module(img.as_ptr(), "ffxProvider_FSR4Lite_Int8") };
        assert_eq!(found.map(|p| p as usize), Some(base + 0x2108));
    }
}
