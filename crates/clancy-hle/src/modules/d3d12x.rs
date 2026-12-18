//! `d3d12_xs.dll`: virtual memory setup, device creation, root signature
//! serialization. The device and everything it creates live in
//! `clancy-gpu`.

use std::ffi::c_void;

use clancy_gpu::device;
use clancy_gpu::object::{HRESULT, Iid, Object};

use crate::{HleExport, HleModule};

/// Device creation; first hands the device the title's general allocator
/// (`XMemAlloc`, which honours the title's hooks) for resource memory.
extern "system" fn create_device(
    adapter: *const c_void,
    parameters: *const u32,
    iid: *const Iid,
    out: *mut *const Object,
) -> HRESULT {
    clancy_gpu::resource::use_allocator(super::xmem::XMemAlloc, super::xmem::XMemFree);
    clancy_gpu::on_failure(host_gpu_failed);
    device::create(adapter, parameters, iid, out)
}

/// The NVIDIA driver's shader heap is at its default 512 MB this run (the advisor's check):
/// a device removal then names its fix.
static NV_HEAP_DEFAULT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Says the NVIDIA shader heap is at its default (`apps/clancy` `advisor`).
pub fn note_nv_heap_default() {
    NV_HEAP_DEFAULT.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// A host GPU failure's line in the crash log: with the NVIDIA shader heap at its default, its
/// fix (11 device removals in the 1.6 reports had it, and the start's advice went unread).
fn failure_line(what: &str, nv_heap_default: bool) -> String {
    if nv_heap_default {
        format!(
            "clancy: host GPU failure: {what} (the NVIDIA shader heap is at its default 512 MB: run \
             nvidia-shader-heap.cmd in the Clancy folder, or clancy.exe nv-profile --mb 2048 as administrator)"
        )
    } else {
        format!("clancy: host GPU failure: {what}")
    }
}

/// A host GPU failure ends the run like a crash: reported to the crash log,
/// then the process ends as the console ends a title.
fn host_gpu_failed(what: &str) -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    super::gameinput::shutdown();
    clancy_loader::log_crash(&failure_line(what, NV_HEAP_DEFAULT.load(std::sync::atomic::Ordering::Relaxed)));
    clancy_core::logging::close();
    const DXGI_ERROR_DEVICE_REMOVED: u32 = 0x887A_0005;
    // SAFETY: ends our own process.
    unsafe { TerminateProcess(GetCurrentProcess(), DXGI_ERROR_DEVICE_REMOVED) };
    unreachable!("the process has ended")
}

/// Keeps the host's translations of the title's shaders in `dir` (a
/// folder of the cache) across runs, and its compiled pipelines in
/// `pipelines` (beside it, `<cache>/pipelines`, unless the user names
/// another folder: `CLANCY_PIPELINE_CACHE_DIR`).
pub fn use_shader_cache(dir: std::path::PathBuf, pipelines: std::path::PathBuf) {
    clancy_gpu::pipeline::use_pipeline_cache(pipelines);
    clancy_gpu::shader_cache::use_shader_cache(dir);
}

pub use clancy_gpu::pipeline::{
    configure_graphics_pipeline_residency, render_phases_hooked, save_pipeline_cache, stacks_at_stall,
    wait_until_all_made,
};
/// Our own compiled shaders in place of translations, for the run's start and the offline
/// translator.
pub use clancy_gpu::shader_replace;

/// Caps implicit swapchain sizing (used when no explicit resolution was requested)
/// so a high-res UI overlay plane does not inflate a default Series S swapchain to 4K.
pub fn set_default_present_cap(width: u32, height: u32) {
    clancy_gpu::set_default_present_cap(width, height);
}

/// The title's watchdog heartbeat is at `at`: it is fed while the title's
/// threads wait for pipelines.
pub fn feed_watchdog_at(at: usize) {
    clancy_gpu::pipeline::feed_watchdog_at(at);
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "d3d12x",
        dlls: &["d3d12_xs.dll"],
        exports: vec![
            HleExport {
                name: "D3D12ConfigureVirtualMemoryX",
                address: device::configure_virtual_memory as *const () as usize,
            },
            HleExport {
                name: "D3D12XboxCreateDevice",
                address: create_device as *const () as usize,
            },
            HleExport {
                name: "D3D12SerializeRootSignature",
                address: clancy_gpu::root::serialize as *const () as usize,
            },
            HleExport {
                name: "D3D12SerializeVersionedRootSignature",
                address: clancy_gpu::root::serialize_versioned as *const () as usize,
            },
            // The AMD upscaler's (Series S).
            HleExport {
                name: "D3D12CreateRootSignatureDeserializer",
                address: clancy_gpu::root::create_deserializer as *const () as usize,
            },
            // A data import: the title reads the id at this address.
            HleExport {
                name: "IID_ID3D12Device",
                address: (&raw const device::IID) as usize,
            },
        ],
    }
}

/// Computes the experimental title-side HUD dimensions selected in settings.
pub use clancy_gpu::hud_layout::{
    enable_live, selected_edges, selected_virtual_size, set_active_virtual_size, virtual_hud,
};
