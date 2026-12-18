//! The card's own PCI ids, read from the graphics kernel by the adapter's LUID.
//!
//! DXGI is what a program put beside the game answers through (a `dxgi.dll` there is loaded by
//! the process before the system's), and one such program can disguise the card: an AMD card is
//! then described as an NVIDIA one (#1207: an RX 7600 named "RTX 5090", vendor `0x10de`), and
//! every choice the layer makes by the vendor (the translator's AMD forms, the RX 6000 and RX 9000
//! workarounds, NVIDIA's samplers) follows the disguise. The graphics kernel
//! (`D3DKMTQueryAdapterInfo`, `KMTQAITYPE_PHYSICALADAPTERDEVICEIDS`, in `gdi32.dll`) is not part
//! of DXGI and names the card's own ids.
//!
//! [`desc1`] is `IDXGIAdapter1::GetDesc1` with those ids in place of the reported ones; where they
//! differ, one line of the log says so. The name (`Description`) and everything else stay as
//! reported; what the title and the program see is not changed. On Wine, for software adapters,
//! and where the kernel gives no ids, the reported ids are kept.

use std::sync::Mutex;

use windows::Win32::Graphics::Dxgi::{DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1};

/// PCI vendor ids of the cards the layer has paths of its own for.
const AMD: u32 = 0x1002;
const NVIDIA: u32 = 0x10de;
const INTEL: u32 = 0x8086;

/// `adapter.GetDesc1()`, with the card's own vendor and device ids ([`ids`]).
pub(crate) fn desc1(adapter: &IDXGIAdapter1) -> windows::core::Result<DXGI_ADAPTER_DESC1> {
    // SAFETY: a plain query of a live adapter into our structure.
    let mut desc = unsafe { adapter.GetDesc1() }?;
    (desc.VendorId, desc.DeviceId) = ids(&desc);
    Ok(desc)
}

/// The vendor and device ids of the adapter `desc` describes: the graphics kernel's, where it
/// names a card of a vendor the layer knows and they differ from `desc`'s, else `desc`'s own.
pub(crate) fn ids(desc: &DXGI_ADAPTER_DESC1) -> (u32, u32) {
    let reported = (desc.VendorId, desc.DeviceId);
    if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 || crate::host::on_wine() {
        return reported;
    }
    let luid = (desc.AdapterLuid.LowPart, desc.AdapterLuid.HighPart);
    let (real, first) = kernel_ids_once(luid);
    let chosen = choose(reported, real);
    if first && chosen != reported {
        let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end]);
        tracing::warn!(
            reported_vendor = format_args!("{:#06x}", reported.0),
            reported_device = format_args!("{:#06x}", reported.1),
            vendor = format_args!("{:#06x}", chosen.0),
            device = format_args!("{:#06x}", chosen.1),
            "{}",
            mismatch_line(name.trim(), reported, chosen)
        );
    }
    chosen
}

/// The line the log gets when DXGI's ids and the card's differ.
fn mismatch_line(name: &str, reported: (u32, u32), real: (u32, u32)) -> String {
    let real_vendor = vendor_name(real.0);
    format!(
        "the adapter reports {name} ({} {:#06x}:{:#06x}) but the card is {real_vendor}'s ({:#06x}:{:#06x}); \
         {real_vendor}'s settings apply (a program beside the game disguises the card)",
        vendor_name(reported.0),
        reported.0,
        reported.1,
        real.0,
        real.1
    )
}

fn vendor_name(vendor: u32) -> &'static str {
    match vendor {
        AMD => "AMD",
        NVIDIA => "NVIDIA",
        INTEL => "Intel",
        _ => "another vendor",
    }
}

/// The ids the layer goes by: the kernel's (`real`) where they name a card of AMD, NVIDIA or
/// Intel, else the reported ones.
fn choose(reported: (u32, u32), real: Option<(u32, u32)>) -> (u32, u32) {
    match real {
        Some((vendor, device)) if matches!(vendor, AMD | NVIDIA | INTEL) && device != 0 => (vendor, device),
        _ => reported,
    }
}

/// [`kernel_ids`] of `luid`, asked once per adapter; and whether this was the first ask.
fn kernel_ids_once(luid: (u32, i32)) -> (Option<(u32, u32)>, bool) {
    static SEEN: Mutex<Vec<((u32, i32), Option<(u32, u32)>)>> = Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(&(_, ids)) = seen.iter().find(|(l, _)| *l == luid) {
        return (ids, false);
    }
    let ids = kernel_ids(luid);
    seen.push((luid, ids));
    (ids, true)
}

/// The PCI vendor and device ids the graphics kernel gives for the adapter of `luid` (its first
/// physical adapter); `None` where it gives none (Windows before 10 1803, or no such adapter).
fn kernel_ids(luid: (u32, i32)) -> Option<(u32, u32)> {
    use windows_sys::Wdk::Graphics::Direct3D::{
        D3DKMT_CLOSEADAPTER, D3DKMT_OPENADAPTERFROMLUID, D3DKMT_QUERY_DEVICE_IDS, D3DKMT_QUERYADAPTERINFO,
        D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo, KMTQAITYPE_PHYSICALADAPTERDEVICEIDS,
    };
    let mut open = D3DKMT_OPENADAPTERFROMLUID::default();
    open.AdapterLuid.LowPart = luid.0;
    open.AdapterLuid.HighPart = luid.1;
    // SAFETY: a writable request.
    if unsafe { D3DKMTOpenAdapterFromLuid(&mut open) } != 0 {
        return None;
    }
    let mut ids = D3DKMT_QUERY_DEVICE_IDS { PhysicalAdapterIndex: 0, ..Default::default() };
    let mut ask = D3DKMT_QUERYADAPTERINFO {
        hAdapter: open.hAdapter,
        Type: KMTQAITYPE_PHYSICALADAPTERDEVICEIDS,
        pPrivateDriverData: std::ptr::from_mut(&mut ids).cast(),
        PrivateDriverDataSize: size_of::<D3DKMT_QUERY_DEVICE_IDS>() as u32,
    };
    // SAFETY: an open adapter; `ids` is the structure this query fills, of its size.
    let asked = unsafe { D3DKMTQueryAdapterInfo(&mut ask) } == 0;
    // SAFETY: the adapter opened above, closed once.
    unsafe { D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: open.hAdapter }) };
    (asked && ids.DeviceIds.VendorID != 0).then_some((ids.DeviceIds.VendorID, ids.DeviceIds.DeviceID))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernels_ids_win_for_known_vendors() {
        // #1207: an RX 7600 (1002:7480) described as an RTX 5090 (10de:2b85).
        assert_eq!(choose((NVIDIA, 0x2b85), Some((AMD, 0x7480))), (AMD, 0x7480));
        // An NVIDIA card described as an AMD one, and as another NVIDIA card.
        assert_eq!(choose((AMD, 0x744c), Some((NVIDIA, 0x2684))), (NVIDIA, 0x2684));
        assert_eq!(choose((NVIDIA, 0x2b85), Some((NVIDIA, 0x2489))), (NVIDIA, 0x2489));
        assert_eq!(choose((NVIDIA, 0x2b85), Some((INTEL, 0xe20b))), (INTEL, 0xe20b));
    }

    #[test]
    fn the_reported_ids_stay_without_a_usable_answer() {
        assert_eq!(choose((AMD, 0x7480), None), (AMD, 0x7480));
        assert_eq!(choose((AMD, 0x7480), Some((AMD, 0x7480))), (AMD, 0x7480));
        // Ids of no vendor the layer knows (a virtual or software adapter), or no device.
        assert_eq!(choose((NVIDIA, 0x2b85), Some((0x1414, 0x8c))), (NVIDIA, 0x2b85));
        assert_eq!(choose((NVIDIA, 0x2b85), Some((AMD, 0))), (NVIDIA, 0x2b85));
    }

    #[test]
    fn the_line_names_both() {
        let line = mismatch_line("NVIDIA GeForce RTX 5090", (NVIDIA, 0x2b85), (AMD, 0x7480));
        assert!(line.starts_with("the adapter reports NVIDIA GeForce RTX 5090 (NVIDIA 0x10de:0x2b85)"), "{line}");
        assert!(line.contains("but the card is AMD's (0x1002:0x7480); AMD's settings apply"), "{line}");
    }

    /// On a PC where nothing disguises the card, the kernel's ids are DXGI's for every hardware
    /// adapter; Windows 10 1803 and later answer for every card of these vendors.
    #[test]
    fn the_kernel_agrees_with_dxgi_here() {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIFactory1};
        if crate::host::on_wine() {
            return;
        }
        // SAFETY: plain DXGI enumeration.
        let Ok(factory) = (unsafe { CreateDXGIFactory2::<IDXGIFactory1>(DXGI_CREATE_FACTORY_FLAGS(0)) }) else {
            return;
        };
        let mut n = 0;
        // SAFETY: as above.
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(n) } {
            n += 1;
            // SAFETY: as above.
            let Ok(d) = (unsafe { adapter.GetDesc1() }) else { continue };
            if d.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 || !matches!(d.VendorId, AMD | NVIDIA | INTEL) {
                continue;
            }
            let real = kernel_ids((d.AdapterLuid.LowPart, d.AdapterLuid.HighPart));
            assert_eq!(real, Some((d.VendorId, d.DeviceId)), "adapter {n}");
            assert_eq!(desc1(&adapter).map(|r| (r.VendorId, r.DeviceId)).ok(), Some((d.VendorId, d.DeviceId)));
        }
    }
}
