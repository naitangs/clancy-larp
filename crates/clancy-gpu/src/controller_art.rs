//! Live replacement of the in-game controller diagram texture (`platform.ttpf`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use clancy_core::controller::{ControllerStyle, decode_png_rgba};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

/// Picks the active controller visual style on demand.
pub type Pick = Box<dyn Fn() -> ControllerStyle + Send + Sync>;

static PICK: OnceLock<Pick> = OnceLock::new();
static HAS_TARGET: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<Option<State>> = Mutex::new(None);

#[derive(Default)]
struct State {
    targets: HashSet<u64>,
    title_ranges: Vec<(u64, u64)>,
    textures: HashMap<ControllerStyle, ID3D12Resource>,
    last_style: Option<ControllerStyle>,
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(State::default);
    f(state)
}

/// Installs the live controller style picker (called once at startup).
pub fn install(pick: Pick) {
    let _ = PICK.set(pick);
}

fn active_style() -> ControllerStyle {
    PICK.get().map_or(ControllerStyle::Xbox, |pick| pick())
}

/// Records a title memory range filled from `platform.ttpf`.
pub fn register_title_range(addr: u64, len: u64) {
    if addr == 0 || len == 0 {
        return;
    }
    with_state(|s| {
        if s.title_ranges.len() >= 8 {
            s.title_ranges.remove(0);
        }
        s.title_ranges.push((addr, len));
    });
}

/// Whether `addr` falls within any recently read `platform.ttpf` title buffer.
pub(crate) fn matches_title_range(addr: u64) -> bool {
    if addr == 0 {
        return false;
    }
    with_state(|s| {
        s.title_ranges
            .iter()
            .any(|&(base, len)| addr >= base && addr < base.saturating_add(len))
    })
}

/// Registers a mip handle or placed texture address belonging to `platform.ttpf`.
pub(crate) fn register_target(addr_or_handle: u64) {
    if addr_or_handle == 0 {
        return;
    }
    with_state(|s| {
        s.targets.insert(addr_or_handle);
        HAS_TARGET.store(true, Ordering::Release);
    });
}

/// Unregisters a released mip handle or placed texture address.
pub(crate) fn unregister_target(addr_or_handle: u64) {
    if !HAS_TARGET.load(Ordering::Relaxed) {
        return;
    }
    with_state(|s| {
        s.targets.remove(&addr_or_handle);
        if s.targets.is_empty() {
            HAS_TARGET.store(false, Ordering::Release);
        }
    });
}

/// Maps the original BC7 view format to the matching `R8G8B8A8` format.
pub(crate) fn replacement_format(orig: DXGI_FORMAT) -> DXGI_FORMAT {
    if orig == DXGI_FORMAT_BC7_UNORM_SRGB {
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
    } else {
        DXGI_FORMAT_R8G8B8A8_UNORM
    }
}

/// Uploads the active style's controller texture on first use and remakes
/// descriptor slots showing `platform.ttpf` whenever the style changes.
pub(crate) fn sync(device: &ID3D12Device, queue: &ID3D12CommandQueue) {
    if !HAS_TARGET.load(Ordering::Relaxed) {
        return;
    }
    let want = active_style();
    let need_upload = with_state(|s| {
        if s.last_style == Some(want) && (want == ControllerStyle::Xbox || s.textures.contains_key(&want)) {
            return None;
        }
        Some(want != ControllerStyle::Xbox && !s.textures.contains_key(&want))
    });
    let Some(upload) = need_upload else { return };

    let uploaded = if upload {
        match upload_style_texture(device, queue, want) {
            Ok(tex) => Some(tex),
            Err(error) => {
                tracing::warn!(?want, %error, "controller art: could not upload replacement texture");
                None
            }
        }
    } else {
        None
    };

    let targets: Vec<u64> = with_state(|s| {
        if let Some(tex) = uploaded {
            s.textures.insert(want, tex);
        }
        s.last_style = Some(want);
        s.targets.iter().copied().collect()
    });

    for target in targets {
        for slot in crate::texevents::slots_showing(target) {
            crate::descriptor::remake(slot, crate::descriptor::host::By::Drain);
        }
    }
}

/// Returns the replacement texture and view format for `address`, if it is a
/// tracked `platform.ttpf` target and a non-stock style is active and uploaded.
pub(crate) fn override_for(address: u64, orig_format: DXGI_FORMAT) -> Option<(ID3D12Resource, DXGI_FORMAT)> {
    if !HAS_TARGET.load(Ordering::Relaxed) {
        return None;
    }
    let want = active_style();
    if want == ControllerStyle::Xbox {
        return None;
    }
    with_state(|s| {
        if !s.targets.contains(&address) {
            return None;
        }
        let tex = s.textures.get(&want)?.clone();
        Some((tex, replacement_format(orig_format)))
    })
}

fn upload_style_texture(
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    style: ControllerStyle,
) -> windows::core::Result<ID3D12Resource> {
    let png = style
        .png_bytes()
        .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG))?;
    let (width, height, rgba) = decode_png_rgba(png)
        .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
    let row_bytes = (width as usize) * 4;
    let row_pitch = row_bytes.next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT as usize);
    let upload_size = (row_pitch * height as usize) as u64;

    let default_heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let tex_desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(width),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_TYPELESS,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        ..Default::default()
    };
    let mut texture: Option<ID3D12Resource> = None;
    // SAFETY: valid device and resource desc; returns a live default-heap texture.
    unsafe {
        device.CreateCommittedResource(
            &default_heap,
            D3D12_HEAP_FLAG_NONE,
            &tex_desc,
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut texture,
        )?;
    }
    let texture = texture.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;

    let upload_heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_UPLOAD,
        ..Default::default()
    };
    let buf_desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: upload_size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut staging: Option<ID3D12Resource> = None;
    // SAFETY: valid upload heap buffer description.
    unsafe {
        device.CreateCommittedResource(
            &upload_heap,
            D3D12_HEAP_FLAG_NONE,
            &buf_desc,
            D3D12_RESOURCE_STATE_GENERIC_READ,
            None,
            &mut staging,
        )?;
    }
    let staging = staging.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;

    // SAFETY: staging is an upload-heap buffer of `upload_size` bytes.
    unsafe {
        let mut mapped: *mut std::ffi::c_void = std::ptr::null_mut();
        staging.Map(0, None, Some(&mut mapped))?;
        let dst = mapped.cast::<u8>();
        for y in 0..height as usize {
            std::ptr::copy_nonoverlapping(
                rgba.as_ptr().add(y * row_bytes),
                dst.add(y * row_pitch),
                row_bytes,
            );
        }
        staging.Unmap(0, None);
    }

    // SAFETY: valid device, allocator, list, and fence creation.
    unsafe {
        let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)?;
        let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(texture.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let src_loc = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(staging.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        Width: width,
                        Height: height,
                        Depth: 1,
                        RowPitch: row_pitch as u32,
                    },
                },
            },
        };
        list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
        // Drop the ManuallyDrop clones before staging/texture go out of scope.
        let _ = std::mem::ManuallyDrop::into_inner(dst_loc.pResource);
        let _ = std::mem::ManuallyDrop::into_inner(src_loc.pResource);

        let barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(texture.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                    StateAfter: D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE
                        | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                }),
            },
        };
        list.ResourceBarrier(&[barrier]);
        list.Close()?;

        let cmd: [Option<ID3D12CommandList>; 1] = [Some(list.into())];
        queue.ExecuteCommandLists(&cmd);
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let event = CreateEventW(None, false, false, None)?;
        queue.Signal(&fence, 1)?;
        if fence.GetCompletedValue() < 1 {
            fence.SetEventOnCompletion(1, event)?;
            WaitForSingleObject(event, INFINITE);
        }
        let _ = CloseHandle(event);
    }

    tracing::info!(?style, width, height, "controller art: uploaded replacement diagram");
    Ok(texture)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bc7_formats_map_to_matching_rgba8_formats() {
        assert_eq!(
            replacement_format(DXGI_FORMAT_BC7_UNORM_SRGB),
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
        );
        assert_eq!(
            replacement_format(DXGI_FORMAT_BC7_UNORM),
            DXGI_FORMAT_R8G8B8A8_UNORM
        );
        assert_eq!(
            replacement_format(DXGI_FORMAT_BC7_TYPELESS),
            DXGI_FORMAT_R8G8B8A8_UNORM
        );
    }

    #[test]
    fn title_ranges_and_targets_track_and_unregister_cleanly() {
        register_title_range(0x1234_0000, 0x8_0000);
        assert!(matches_title_range(0x1234_0000));
        assert!(matches_title_range(0x123B_FFFF));
        assert!(!matches_title_range(0x123C_0000));
        assert!(!matches_title_range(0));

        register_target(0xDEAD_0001);
        assert!(HAS_TARGET.load(Ordering::Relaxed));
        unregister_target(0xDEAD_0001);
        assert!(!HAS_TARGET.load(Ordering::Relaxed));
    }
}
