//! The generation of an AMD card, by its PCI device id rather than by what its driver offers.
//!
//! The RX 6000 workarounds (`CLANCY_HEAP_FIRST_LANE`, `CLANCY_HEAP_NONUNIFORM`) used to follow a
//! driver property alone: an AMD card whose driver offers no byte offset views
//! (`D3D12_OPTIONS22`) was taken for an RX 6000 card. An RX 9070 XT with the March 2026 driver
//! (Adrenalin 26.3.1, 32.0.23033.1002) offers none either, so it got the RX 6000 workarounds
//! (issue #80 of the AMD fork). The card's device id says the generation whatever the driver: the id ranges
//! below are AMD's discrete Navi chips. An id outside them (an integrated GPU, a card this table
//! does not know) keeps the driver rule.

/// An AMD card generation the device id names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AmdGen {
    /// RX 5000 (Navi 10, 12, 14).
    Rdna1,
    /// RX 6000 (Navi 21, 22, 23, 24).
    Rdna2,
    /// RX 7000 (Navi 31, 32, 33).
    Rdna3,
    /// RX 9000 (Navi 48, 44).
    Rdna4,
}

impl AmdGen {
    /// The name for the log.
    pub(crate) fn name(self) -> &'static str {
        match self {
            AmdGen::Rdna1 => "RDNA 1 (RX 5000)",
            AmdGen::Rdna2 => "RDNA 2 (RX 6000)",
            AmdGen::Rdna3 => "RDNA 3 (RX 7000)",
            AmdGen::Rdna4 => "RDNA 4 (RX 9000)",
        }
    }
}

/// The host card's generation, once the device is made (`None` before, or for a card the
/// table does not know or not AMD's).
static HOST: std::sync::OnceLock<Option<AmdGen>> = std::sync::OnceLock::new();

/// Keeps the host card's generation ([`HOST`]); the first call wins.
pub(crate) fn set_host(generation: Option<AmdGen>) {
    let _ = HOST.set(generation);
}

/// The host card's generation ([`HOST`]).
pub(crate) fn host() -> Option<AmdGen> {
    HOST.get().copied().flatten()
}

/// The generation of the discrete AMD card with PCI device id `device_id`, if the table knows it.
pub(crate) fn generation(device_id: u32) -> Option<AmdGen> {
    match device_id {
        // Navi 10 (0x731f: RX 5700 XT), Navi 14 (0x7340s: RX 5500), Navi 12 (0x7360).
        0x7310..=0x737f => Some(AmdGen::Rdna1),
        // Navi 21 (0x73bf: RX 6800, 6800 XT, 6900 XT; 0x73a5: RX 6950 XT), Navi 22 (0x73df:
        // RX 6700 XT, 6750 XT), Navi 23 (0x73ff, 0x73ef: RX 6600, 6600 XT, 6650 XT), Navi 24
        // (0x743f: RX 6400, 6500 XT).
        0x73a0..=0x73ff | 0x7420..=0x743f => Some(AmdGen::Rdna2),
        // Navi 31 (0x744c: RX 7900 XTX, XT, GRE), Navi 32 (0x747e: RX 7700 XT, 7800 XT),
        // Navi 33 (0x7480: RX 7600, 7600 XT).
        0x7440..=0x749f => Some(AmdGen::Rdna3),
        // Navi 48 (0x7550: RX 9070, 9070 XT), Navi 44 (0x7590: RX 9060 XT).
        0x7500..=0x75ff => Some(AmdGen::Rdna4),
        _ => None,
    }
}

/// Whether the RX 6000 workarounds go on: by the generation where the table knows the card, else
/// (an unknown id, RDNA 1) by the driver rule, no byte offset views.
pub(crate) fn rdna2_workarounds(generation: Option<AmdGen>, byte_offset_views: bool) -> bool {
    match generation {
        Some(AmdGen::Rdna2) => true,
        Some(AmdGen::Rdna3 | AmdGen::Rdna4) => false,
        Some(AmdGen::Rdna1) | None => !byte_offset_views,
    }
}

/// Whether pixel programs keep the console's waterfall loops by default
/// (`clancy_shader::emit::ps_keep_waterfall`): on Windows, for an RDNA 1 card, or a card the
/// table does not know whose driver reports no `SV_Barycentrics` (which RDNA 2 and later all
/// have). Under Wine the Vulkan driver runs the folded form.
pub(crate) fn keep_ps_waterfall(is_amd: bool, wine: bool, generation: Option<AmdGen>, barycentrics: Option<bool>) -> bool {
    is_amd
        && !wine
        && match generation {
            Some(AmdGen::Rdna1) => true,
            Some(_) => false,
            None => barycentrics == Some(false),
        }
}

/// Whether the driver is older than those Clancy is tested with: an RX 7000 or RX 9000 card
/// whose driver offers no byte offset views (every driver of 2026-11 offers them on these cards;
/// the 26.3.1 of #80 does not).
pub(crate) fn driver_too_old(generation: Option<AmdGen>, byte_offset_views: bool) -> bool {
    matches!(generation, Some(AmdGen::Rdna3 | AmdGen::Rdna4)) && !byte_offset_views
}

/// The user-mode driver version `IDXGIAdapter::CheckInterfaceSupport` gives, as Windows writes
/// it (32.0.32029.2010).
pub(crate) fn driver_version(umd: i64) -> String {
    let v = umd as u64;
    format!("{}.{}.{}.{}", v >> 48, (v >> 32) & 0xffff, (v >> 16) & 0xffff, v & 0xffff)
}

/// Whether the card the host will pick (the first high-performance adapter that is not
/// software, as `crate::host` enumerates them) is an RX 9000 card (RDNA 4), read from DXGI alone,
/// before the host's device is made: the title's recording threads are set before that.
pub fn first_card_is_rdna4() -> bool {
    first_card().is_some_and(|(vendor, device)| vendor == 0x1002 && generation(device) == Some(AmdGen::Rdna4))
}

/// The PCI vendor id of the card the host will pick (as [`first_card_is_rdna4`] finds it), read
/// before the host's device is made; `None` if DXGI lists none.
pub fn first_card_vendor() -> Option<u32> {
    first_card().map(|(vendor, _)| vendor)
}

/// The shader manifest's profile (`clancy shader-manifest`) the card the host will pick most
/// likely matches, by its own vendor and device ids: `nvidia`, `intel`, `amd-rdna2` for an RX
/// 6000 card, `amd` for another AMD card; `None` for none or another vendor. A guess for the
/// launcher's notice (the profile that holds is the one the host's settings match).
pub fn first_card_profile() -> Option<&'static str> {
    profile_of(first_card()?)
}

fn profile_of((vendor, device): (u32, u32)) -> Option<&'static str> {
    match vendor {
        0x10de => Some("nvidia"),
        0x8086 => Some("intel"),
        0x1002 if generation(device) == Some(AmdGen::Rdna2) => Some("amd-rdna2"),
        0x1002 => Some("amd"),
        _ => None,
    }
}

/// The vendor and device ids of the first high-performance adapter that is not software: the
/// card's own ids (`crate::realcard`), not the ones DXGI may give for a disguised card.
fn first_card() -> Option<(u32, u32)> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_CREATE_FACTORY_FLAGS, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IDXGIAdapter1, IDXGIFactory6};
    // SAFETY: plain DXGI enumeration; nothing is kept.
    unsafe {
        let factory = CreateDXGIFactory2::<IDXGIFactory6>(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
        let mut n = 0;
        while let Ok(adapter) = factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(n, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE) {
            n += 1;
            let Ok(d) = crate::realcard::desc1(&adapter) else { continue };
            if d.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            return Some((d.VendorId, d.DeviceId));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_profile_a_card_most_likely_matches() {
        assert_eq!(profile_of((0x1002, 0x73ff)), Some("amd-rdna2")); // RX 6600 XT
        assert_eq!(profile_of((0x1002, 0x747e)), Some("amd")); // RX 7800 XT
        assert_eq!(profile_of((0x1002, 0x7550)), Some("amd")); // RX 9070 XT
        assert_eq!(profile_of((0x10de, 0x2c02)), Some("nvidia"));
        assert_eq!(profile_of((0x8086, 0xe20b)), Some("intel"));
        assert_eq!(profile_of((0x1414, 0x8c)), None); // Microsoft's software adapter
    }

    #[test]
    fn generation_by_device_id() {
        // Cards of the reports.
        assert_eq!(generation(0x7550), Some(AmdGen::Rdna4)); // RX 9070 XT (#80: PCI 1002:7550)
        assert_eq!(generation(0x7590), Some(AmdGen::Rdna4)); // RX 9060 XT
        assert_eq!(generation(0x744c), Some(AmdGen::Rdna3)); // RX 7900 XTX
        assert_eq!(generation(0x747e), Some(AmdGen::Rdna3)); // RX 7800 XT
        assert_eq!(generation(0x7480), Some(AmdGen::Rdna3)); // RX 7600
        assert_eq!(generation(0x73bf), Some(AmdGen::Rdna2)); // RX 6800 XT, 6900 XT
        assert_eq!(generation(0x73a5), Some(AmdGen::Rdna2)); // RX 6950 XT
        assert_eq!(generation(0x73df), Some(AmdGen::Rdna2)); // RX 6700 XT, 6750 XT
        assert_eq!(generation(0x73ff), Some(AmdGen::Rdna2)); // RX 6600 XT
        assert_eq!(generation(0x73ef), Some(AmdGen::Rdna2)); // RX 6650 XT
        assert_eq!(generation(0x743f), Some(AmdGen::Rdna2)); // RX 6500 XT
        assert_eq!(generation(0x731f), Some(AmdGen::Rdna1)); // RX 5700 XT
        // Integrated GPUs and ids the table does not know keep the driver rule.
        assert_eq!(generation(0x15bf), None); // Radeon 780M
        assert_eq!(generation(0x164e), None); // Ryzen 7000 desktop graphics
        assert_eq!(generation(0x7380), None);
        assert_eq!(generation(0x0000), None);
    }

    #[test]
    fn rdna2_workarounds_by_card_then_driver() {
        // #80: an RX 9070 XT whose old driver offers no byte offset views keeps them off.
        assert!(!rdna2_workarounds(Some(AmdGen::Rdna4), false));
        assert!(!rdna2_workarounds(Some(AmdGen::Rdna4), true));
        assert!(!rdna2_workarounds(Some(AmdGen::Rdna3), false));
        // An RX 6000 card has them on, whatever its driver offers.
        assert!(rdna2_workarounds(Some(AmdGen::Rdna2), false));
        assert!(rdna2_workarounds(Some(AmdGen::Rdna2), true));
        // Unknown ids and RDNA 1: the driver rule, as before.
        assert!(rdna2_workarounds(None, false));
        assert!(!rdna2_workarounds(None, true));
        assert!(rdna2_workarounds(Some(AmdGen::Rdna1), false));
    }

    #[test]
    fn pixel_waterfall_loops_kept_on_windows_rdna1_only() {
        // RX 5000 under Windows, by its id or (unknown id) by its missing barycentrics.
        assert!(keep_ps_waterfall(true, false, Some(AmdGen::Rdna1), Some(false)));
        assert!(keep_ps_waterfall(true, false, Some(AmdGen::Rdna1), None));
        assert!(keep_ps_waterfall(true, false, None, Some(false)));
        // Later cards, unknown ids with barycentrics or an unanswered query.
        for generation in [Some(AmdGen::Rdna2), Some(AmdGen::Rdna3), Some(AmdGen::Rdna4)] {
            assert!(!keep_ps_waterfall(true, false, generation, Some(false)));
            assert!(!keep_ps_waterfall(true, false, generation, Some(true)));
        }
        assert!(!keep_ps_waterfall(true, false, None, Some(true)));
        assert!(!keep_ps_waterfall(true, false, None, None));
        // Under Wine, and other vendors' cards (a Pascal card has no barycentrics either).
        assert!(!keep_ps_waterfall(true, true, Some(AmdGen::Rdna1), Some(false)));
        assert!(!keep_ps_waterfall(true, true, None, Some(false)));
        assert!(!keep_ps_waterfall(false, false, None, Some(false)));
    }

    #[test]
    fn old_driver_warned_on_rx7000_and_rx9000_only() {
        assert!(driver_too_old(Some(AmdGen::Rdna4), false));
        assert!(driver_too_old(Some(AmdGen::Rdna3), false));
        assert!(!driver_too_old(Some(AmdGen::Rdna4), true));
        assert!(!driver_too_old(Some(AmdGen::Rdna2), false));
        assert!(!driver_too_old(None, false));
    }

    #[test]
    fn driver_version_as_windows_writes_it() {
        let v = |a: u64, b: u64, c: u64, d: u64| (a << 48 | b << 32 | c << 16 | d) as i64;
        assert_eq!(driver_version(v(32, 0, 32029, 2010)), "32.0.32029.2010");
        assert_eq!(driver_version(v(32, 0, 23033, 1002)), "32.0.23033.1002");
        assert_eq!(driver_version(v(32, 0, 21045, 29003)), "32.0.21045.29003");
    }
}
