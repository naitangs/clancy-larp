//! The PC as the launcher reads it: the graphics card the layer runs on and its memory, an NVIDIA
//! card anywhere in it, the screen and its refresh rate, the RAM and the page files; the
//! suggestion of options for it, and the warning when Windows cannot give a run enough memory.

use crate::paths::{Layer, wide};
use crate::texts::{Lang, fmt, text};

/// The sizes `clancy.exe` takes (`clancy-game`'s resolution option): 16:9, then wide and 16:10.
pub const RES_SIZES: [&str; 12] =
    ["3840x2160", "2560x1440", "1920x1080", "1664x936", "1600x900", "1280x720", "5120x2160", "3840x1600", "3440x1440", "2560x1080", "5120x1440", "3840x1080"];

#[derive(Clone, Debug)]
pub struct Hardware {
    pub gpu: String,
    /// The processor's name as the registry has it, and the threads Windows gives a program
    /// (0: unknown).
    pub cpu: String,
    pub threads: u32,
    pub vram_gb: f64,
    pub screen_w: u32,
    pub screen_h: u32,
    pub hz: u32,
    pub ram_gb: f64,
    /// The card's driver as the registry has it: its version and its date (year, month, day).
    pub driver: Option<Driver>,
    /// Resizable BAR as `clancy.exe adapter` finds it (the card's memory the processor maps),
    /// or `None` where it did not say (an older `clancy.exe`, no card).
    pub rebar: Option<bool>,
    /// The card's own BAR large (on in the BIOS), as Vulkan says it (1.7.5): it can be on while
    /// this Windows gives the layer no way to map it. `None`: unknown.
    pub bar: Option<bool>,
    /// The card has no Resizable BAR at all (an NVIDIA card before the RTX 30, 1.7.6): no BIOS
    /// setting turns it on.
    pub bar_none: bool,
    /// The card lacks what the game's pipelines need (mesh shaders, barycentrics), as
    /// `clancy.exe adapter` says (1.8.7): a GeForce GTX 10 or older, a Radeon RX 5000 or older.
    pub unsupported: bool,
    /// An NVIDIA GeForce GTX ([`is_nvidia_gtx`], by the card's real name): not supported (the
    /// owner's decision, 18/12/2026), whatever it reports; [`Self::unsupported`] is set too.
    pub gtx: bool,
    /// Which of the checks said no, with what the card answered and its driver (1.9.8).
    pub refusal: Refusal,
    /// The layer uses opacity micromaps on this card (1.9), as `clancy.exe adapter` says: ray
    /// tracing tier 1.2 and micromap hardware. `None`: it did not say.
    pub omm: Option<bool>,
    /// The name the layer read (through a `dxgi.dll` beside it, OptiScaler's) is no card Windows
    /// lists: `gpu` is then Windows' own name for the card (1.9). OptiScaler can make an AMD or
    /// Intel card pass for an NVIDIA RTX 4090, and the suggestion went by that.
    pub spoofed: Option<String>,
    /// Windows' HDR on the main monitor (Settings > Display > Use HDR), 1.9: the game's HDR10
    /// output needs it. `None`: unknown.
    pub hdr: Option<bool>,
}

/// What `clancy.exe adapter` says of why it refuses a card (`missing=`, `sm=`, `driver=`, 1.9.8);
/// empty from an older `clancy.exe`, which said only `caps=missing`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Refusal {
    /// The checks that said no: `barycentrics`, `mesh_tier` (no mesh shaders) and `shader_model`
    /// (below 6.6, with mesh shaders there).
    pub missing: Vec<String>,
    /// The highest shader model the card offers ("6.5").
    pub shader_model: Option<String>,
    /// The driver's version as DXGI gives it ("31.0.101.5186").
    pub driver: Option<String>,
}

impl Hardware {
    /// The text key of the message for an unsupported card: a GTX's own, else the one that names
    /// what the card lacks ([`Self::refusal_detail`]).
    pub fn unsupported_key(&self) -> &'static str {
        if self.gtx { "m_gpu_gtx" } else { "m_gpu_unsupported" }
    }

    /// What the message for a refused card says the card lacks, and its driver: `mesh shader
    /// tier, shader model 6.6 (the card offers 6.5); driver 31.0.101.5186 (11/2025)`. The
    /// technical words stay as they are in every language.
    pub fn refusal_detail(&self) -> String {
        let r = &self.refusal;
        let mut lacks: Vec<String> = r
            .missing
            .iter()
            .map(|m| match m.as_str() {
                "barycentrics" => "barycentrics".to_owned(),
                "mesh_tier" => "mesh shader tier".to_owned(),
                "shader_model" => match &r.shader_model {
                    Some(model) => format!("shader model 6.6 (the card offers {model})"),
                    None => "shader model 6.6".to_owned(),
                },
                other => other.to_owned(),
            })
            .collect();
        if lacks.is_empty() {
            // An older clancy.exe: it said no, not which.
            lacks.push("barycentrics, mesh shader tier or shader model 6.6".to_owned());
        }
        let mut out = lacks.join(", ");
        // The registry's version and month where it has them, else the one DXGI gave.
        let driver = match (&self.driver, &r.driver) {
            (Some(d), _) if !d.version.is_empty() => Some(format!("{} ({})", d.version, d.month_year())),
            (_, Some(v)) => Some(v.clone()),
            _ => None,
        };
        if let Some(driver) = driver {
            out.push_str(&format!("; driver {driver}"));
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Driver {
    pub version: String,
    pub date: (u32, u32, u32),
    /// The maker's driver page.
    pub page: &'static str,
}

/// A driver older than this many days is called out of date: the game is recent, and its
/// players' crash reports with old drivers (device removals, black textures) go away with a
/// current one.
pub const DRIVER_OLD_DAYS: i64 = 180;

/// `DriverDate` as the registry writes it (`M-D-YYYY`).
fn driver_date(text: &str) -> Option<(u32, u32, u32)> {
    let mut parts = text.trim().split('-').map(|p| p.parse::<u32>().ok());
    let (m, d, y) = (parts.next()??, parts.next()??, parts.next()??);
    ((1..=12).contains(&m) && (1..=31).contains(&d) && y >= 2000).then_some((y, m, d))
}

/// Days since 1970-01-01 of a civil date (proleptic Gregorian).
fn days_of(y: u32, m: u32, d: u32) -> i64 {
    let (y, m, d) = (i64::from(y) - i64::from(m <= 2), i64::from(m), i64::from(d));
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

impl Driver {
    /// The driver's age in days today.
    pub fn age_days(&self) -> i64 {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64 / 86_400);
        now - days_of(self.date.0, self.date.1, self.date.2)
    }

    /// The date as month/year.
    pub fn month_year(&self) -> String {
        format!("{:02}/{}", self.date.1, self.date.0)
    }
}

/// The driver of the display adapter named `gpu` (else of the one with the most memory).
fn driver_of(gpu: &str) -> Option<Driver> {
    let want = gpu.to_ascii_uppercase();
    let keys: Vec<String> = (0..32).map(|i| format!(r"{DISPLAY_CLASS}\{i:04}")).filter(|k| reg_text(k, "DriverDesc").is_some()).collect();
    let mem = |k: &String| reg_u64(k, "HardwareInformation.qwMemorySize").or_else(|| reg_u64(k, "HardwareInformation.MemorySize")).unwrap_or(0);
    let key = keys
        .iter()
        .find(|k| reg_text(k, "DriverDesc").is_some_and(|n| !want.is_empty() && n.to_ascii_uppercase() == want))
        .or_else(|| keys.iter().max_by_key(|k| mem(k)))?;
    let name = format!("{} {}", reg_text(key, "DriverDesc").unwrap_or_default(), reg_text(key, "ProviderName").unwrap_or_default()).to_ascii_uppercase();
    let page = if name.contains("NVIDIA") {
        "https://www.nvidia.com/Download/index.aspx"
    } else if name.contains("AMD") || name.contains("RADEON") || name.contains("ADVANCED MICRO") {
        "https://www.amd.com/en/support/download/drivers.html"
    } else if name.contains("INTEL") {
        "https://www.intel.com/content/www/us/en/download/785597/intel-arc-iris-xe-graphics-windows.html"
    } else {
        return None;
    };
    Some(Driver { version: reg_text(key, "DriverVersion").unwrap_or_default(), date: driver_date(&reg_text(key, "DriverDate")?)?, page })
}

/// A registry value's text, or `None`.
fn reg_text(key: &str, name: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ, RegGetValueW};
    let (k, n) = (wide(key), wide(name));
    let mut buf = vec![0u16; 8192];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: terminated names; a buffer of `size` bytes.
    let ok = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ | RRF_RT_REG_MULTI_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut size)
    } == 0;
    ok.then(|| String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]))
}

fn reg_u64(key: &str, name: &str) -> Option<u64> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_ANY, RegGetValueW};
    let (k, n) = (wide(key), wide(name));
    let mut buf = [0u8; 8];
    let mut size = 8u32;
    // SAFETY: terminated names; eight bytes.
    let ok = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, k.as_ptr(), n.as_ptr(), RRF_RT_ANY, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut size) } == 0;
    ok.then(|| match size {
        4 => u64::from(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]])),
        8 => u64::from_le_bytes(buf),
        _ => 0,
    })
}

/// Why Windows holds this PC below its full speed now, if it does: a key of the launcher's
/// texts (`power_r_*`). Battery saver on, a laptop on its battery, the Power saver plan, Windows
/// 11's power mode at Best power efficiency, or a laptop's Balanced (Windows 11's Balanced mode
/// lowers a laptop's processor and card limits; a desktop's hardly).
pub fn power_limit() -> Option<&'static str> {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    const KEY: &str = r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes";
    let mut st = SYSTEM_POWER_STATUS::default();
    // SAFETY: a sized structure.
    let ok = unsafe { GetSystemPowerStatus(&mut st) } != 0;
    // ACLineStatus: 0 on battery, 1 plugged in, 255 unknown; BatteryFlag 128: no battery, 255: unknown.
    let on_ac = !ok || st.ACLineStatus != 0;
    let battery = ok && st.BatteryFlag != 128 && st.BatteryFlag != 255;
    let plan = reg_text(KEY, "ActivePowerScheme").unwrap_or_default();
    let overlay = reg_text(KEY, if on_ac { "ActiveOverlayAcPowerScheme" } else { "ActiveOverlayDcPowerScheme" }).unwrap_or_default();
    power_reason(ok && st.SystemStatusFlag == 1, battery, on_ac, &plan, &overlay)
}

/// [`power_limit`]'s choice, from what it read: battery saver, a battery, an on-AC power, the
/// plan's GUID and the power mode's (Windows 11's overlay; none or zeros: Balanced).
fn power_reason(saver: bool, battery: bool, on_ac: bool, plan: &str, overlay: &str) -> Option<&'static str> {
    const SAVER_PLAN: &str = "a1841308-3541-4fab-bc81-f71556f20b4a";
    const BALANCED_PLAN: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
    const EFFICIENCY: &str = "961cc777-2547-4f9d-8174-7d86181b8a7a";
    const BEST: &str = "ded574b5-45a0-4f42-8737-46345c09c238";
    let is = |v: &str, guid: &str| v.trim().trim_matches(['{', '}']).eq_ignore_ascii_case(guid);
    if saver {
        Some("power_r_saver")
    } else if battery && !on_ac {
        Some("power_r_battery")
    } else if is(plan, SAVER_PLAN) {
        Some("power_r_plan")
    } else if is(overlay, EFFICIENCY) {
        Some("power_r_efficiency")
    } else if battery && is(plan, BALANCED_PLAN) && !is(overlay, BEST) {
        Some("power_r_balanced")
    } else {
        None
    }
}

const DISPLAY_CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";

/// The display adapters the registry lists: (name, provider, memory bytes).
fn adapters() -> Vec<(String, String, u64)> {
    (0..32)
        .filter_map(|i| {
            let key = format!(r"{DISPLAY_CLASS}\{i:04}");
            let name = reg_text(&key, "DriverDesc")?;
            let provider = reg_text(&key, "ProviderName").unwrap_or_default();
            let mem = reg_u64(&key, "HardwareInformation.qwMemorySize").or_else(|| reg_u64(&key, "HardwareInformation.MemorySize")).unwrap_or(0);
            Some((name, provider, mem))
        })
        .collect()
}

/// An NVIDIA card in this PC (`CLANCY_LAUNCHER_NVIDIA=1` says yes, for testing).
pub fn has_nvidia() -> bool {
    std::env::var("CLANCY_LAUNCHER_NVIDIA").is_ok_and(|v| v.trim() == "1")
        || adapters().iter().any(|(n, p, _)| n.to_ascii_uppercase().contains("NVIDIA") || p.to_ascii_uppercase().contains("NVIDIA"))
}

/// Whether Intel's multi-frame generation (XeSS 3x and 4x) can run here: Intel offers it on its
/// own cards only (an AMD or NVIDIA card gets 2x from the same library). An Intel Arc card, or
/// only Intel graphics (a Core Ultra's); an Intel chip's graphics beside another maker's card do
/// not count, the game runs on the other card.
pub fn has_intel_mfg() -> bool {
    let list = adapters();
    let intel = |n: &str, p: &str| n.to_ascii_uppercase().contains("INTEL") || p.to_ascii_uppercase().contains("INTEL");
    list.iter().any(|(n, _, _)| n.to_ascii_uppercase().contains("ARC"))
        || (!list.is_empty() && list.iter().all(|(n, p, _)| intel(n, p)))
}

/// The RAM in bytes, and the commit limit (RAM and page files) in bytes.
pub fn memory() -> (u64, u64) {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: a sized structure.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return (0, 0);
    }
    (m.ullTotalPhys, m.ullTotalPageFile)
}

/// The primary screen's size in pixels and its refresh rate.
fn screen() -> (u32, u32, u32) {
    use windows_sys::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
    let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    // SAFETY: the primary display's current mode, a sized structure.
    if unsafe { EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) } == 0 {
        return (1920, 1080, 60);
    }
    (mode.dmPelsWidth.max(1), mode.dmPelsHeight.max(1), if mode.dmDisplayFrequency > 1 { mode.dmDisplayFrequency } else { 60 })
}

/// The series of an RTX card by its name (`RTX 4070` 4, `RTX 5080 Laptop GPU` 5), or `None`.
pub fn rtx_series(gpu: &str) -> Option<u32> {
    let g = gpu.to_ascii_uppercase();
    g.split("RTX").skip(1).find_map(|rest| {
        let digits: String = rest.trim_start().chars().take_while(char::is_ascii_digit).collect();
        (digits.len() == 4).then(|| digits[..1].parse().ok()).flatten()
    })
}

/// The size of the monitor the game is shown on (`monitor`: `primary` or a device name, as
/// [`displays`] lists them) as an output size the game takes (`<w>x<h>`, even sides, from
/// 1280x720 to 7680x4320: the layer's own bounds), or `None`: the launcher's "the monitor's own".
pub fn monitor_resolution(monitor: &str) -> Option<String> {
    let (w, h) = displays()
        .into_iter()
        .find(|d| if monitor == "primary" { d.primary } else { d.device.eq_ignore_ascii_case(monitor) })
        .map_or_else(|| { let (w, h, _) = screen(); (w, h) }, |d| (d.width, d.height));
    fits_output(w, h).then(|| format!("{w}x{h}"))
}

/// A monitor of the desktop: Windows' device name (`\\.\DISPLAY2`, what `CLANCY_MONITOR` takes),
/// the monitor's own name, its current mode, and whether it is the primary.
#[derive(Clone, Debug)]
pub struct Display {
    pub device: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    pub primary: bool,
}

/// Whether Windows' HDR is on for the monitor `device` shows on (`\\.\DISPLAY1`...): its
/// advanced colour enabled, as the display configuration says. `None` where it does not say.
pub fn windows_hdr(device: &str) -> Option<bool> {
    use windows_sys::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
        DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
        QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
    };
    let (mut paths, mut modes) = (0u32, 0u32);
    // SAFETY: two counts written by the call.
    if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) } != 0 {
        return None;
    }
    let mut path = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
    let mut mode = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
    // SAFETY: arrays of the sizes the counts give; the topology is not asked for.
    if unsafe { QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut paths, path.as_mut_ptr(), &mut modes, mode.as_mut_ptr(), std::ptr::null_mut()) } != 0 {
        return None;
    }
    path.truncate(paths as usize);
    for p in &path {
        let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        name.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
        name.header.adapterId = p.sourceInfo.adapterId;
        name.header.id = p.sourceInfo.id;
        // SAFETY: a packet of the size its header says.
        if unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } != 0 {
            continue;
        }
        let len = name.viewGdiDeviceName.iter().position(|&c| c == 0).unwrap_or(32);
        if !String::from_utf16_lossy(&name.viewGdiDeviceName[..len]).eq_ignore_ascii_case(device) {
            continue;
        }
        let mut color = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO::default();
        color.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO;
        color.header.size = size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>() as u32;
        color.header.adapterId = p.targetInfo.adapterId;
        color.header.id = p.targetInfo.id;
        // SAFETY: as above; the union is read as its plain bits.
        if unsafe { DisplayConfigGetDeviceInfo(&mut color.header) } != 0 {
            return None;
        }
        // Bit 0: the monitor can; bit 1: Windows has it on.
        return Some(unsafe { color.Anonymous.value } & 2 != 0);
    }
    None
}

/// The monitors of the desktop, in Windows' order.
pub fn displays() -> Vec<Display> {
    use windows_sys::Win32::Graphics::Gdi::{
        DEVMODEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICE_PRIMARY_DEVICE, DISPLAY_DEVICEW,
        ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW, EnumDisplaySettingsW,
    };
    fn text(w: &[u16]) -> String {
        String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())]).trim().to_owned()
    }
    let mut out = Vec::new();
    for i in 0..16 {
        let mut dd = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..unsafe { std::mem::zeroed() } };
        // SAFETY: the i-th display adapter output, a structure of the size it says.
        if unsafe { EnumDisplayDevicesW(std::ptr::null(), i, &mut dd, 0) } == 0 {
            break;
        }
        if dd.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP == 0 {
            continue;
        }
        let mut mon = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..unsafe { std::mem::zeroed() } };
        // SAFETY: the output's own (terminated) name, its first monitor.
        let named = unsafe { EnumDisplayDevicesW(dd.DeviceName.as_ptr(), 0, &mut mon, 0) } != 0;
        let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
        // SAFETY: the output's own (terminated) name, a sized mode structure.
        if unsafe { EnumDisplaySettingsW(dd.DeviceName.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) } == 0 {
            continue;
        }
        out.push(Display {
            device: text(&dd.DeviceName),
            name: if named { text(&mon.DeviceString) } else { String::new() },
            width: mode.dmPelsWidth,
            height: mode.dmPelsHeight,
            hz: mode.dmDisplayFrequency,
            primary: dd.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0,
        });
    }
    out
}

/// Whether the layer takes `w` x `h` as an output size (`CLANCY_RESOLUTION`).
pub fn fits_output(w: u32, h: u32) -> bool {
    (1280..=7680).contains(&w) && (720..=4320).contains(&h) && w.is_multiple_of(2) && h.is_multiple_of(2)
}

/// `clancy.exe adapter`'s card: name, memory in GB, Resizable BAR in use, the card's own BAR,
/// whether the card has none at all, whether it cannot run the game, opacity micromaps, and why it
/// is refused.
type AdapterLine = (String, f64, Option<bool>, Option<bool>, bool, bool, Option<bool>, Refusal);

/// What `clancy.exe adapter` says: the card the layer runs on (`name\tMiB\t0xVVVV`).
fn layer_adapter(layer: &Layer) -> Option<AdapterLine> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new(&layer.exe).arg("adapter").creation_flags(0x0800_0000).output().ok()?;
    adapter_line(&String::from_utf8_lossy(&out.stdout))
}

/// `clancy.exe adapter`'s line (`name\tMiB\t0xVVVV[\trebar=on|off[\tbar=on|off|none|unknown]]`):
/// the card, its memory in GB, Resizable BAR in use where the line says it (1.7.4 and later),
/// the card's own BAR (1.7.5), whether the card has none at all (`none`, 1.7.6: off), and
/// whether it lacks what the game needs (`caps=missing`, 1.8.7) and whether the layer uses
/// opacity micromaps on it (`omm=on|off`, 1.9).
fn adapter_line(text: &str) -> Option<AdapterLine> {
    let line = text.lines().rev().find(|l| l.contains('\t'))?;
    let mut parts = line.split('\t');
    let name = parts.next()?.trim().to_owned();
    let mib = parts.next()?.trim().parse::<f64>().ok()?;
    let rest: Vec<&str> = parts.skip(1).map(str::trim).collect();
    let rebar = rest.iter().find_map(|p| p.strip_prefix("rebar=")).map(|v| v == "on");
    let said = rest.iter().find_map(|p| p.strip_prefix("bar="));
    let bar = said.and_then(|v| match v {
        "on" => Some(true),
        "off" | "none" => Some(false),
        _ => None,
    });
    let unsupported = rest.contains(&"caps=missing");
    let omm = rest.iter().find_map(|p| p.strip_prefix("omm=")).map(|v| v == "on");
    // Why a card is refused (1.9.8): the checks that said no, the shader model it offers, its driver.
    let value = |key: &str| rest.iter().find_map(|p| p.strip_prefix(key)).map(str::trim).filter(|v| !v.is_empty());
    let refusal = Refusal {
        missing: value("missing=").map(|v| v.split(',').map(|m| m.trim().to_owned()).filter(|m| !m.is_empty()).collect()).unwrap_or_default(),
        shader_model: value("sm=").map(str::to_owned),
        driver: value("driver=").map(str::to_owned),
    };
    Some((name, mib / 1024.0, rebar, bar, said == Some("none"), unsupported, omm, refusal))
}

pub fn hardware(layer: Option<&Layer>) -> Hardware {
    let (mut gpu, mut vram_gb, rebar, bar, bar_none, unsupported, omm, refusal) =
        layer.and_then(layer_adapter).unwrap_or_else(|| ("?".to_owned(), 0.0, None, None, false, false, None, Refusal::default()));
    let listed = adapters();
    if vram_gb <= 0.0
        && let Some((name, _, mem)) = listed.iter().max_by_key(|a| a.2).cloned()
        && mem > 0
    {
        gpu = name;
        vram_gb = mem as f64 / f64::from(1u32 << 30);
    }
    let spoofed = real_card(&gpu, &listed).map(|real| std::mem::replace(&mut gpu, real));
    let gtx = is_nvidia_gtx(&gpu);
    let unsupported = unsupported || gtx;
    let (w, h, hz) = screen();
    let (ram, _) = memory();
    let driver = driver_of(&gpu);
    let cpu = reg_text(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").map(|n| n.trim().to_owned()).unwrap_or_default();
    let threads = std::thread::available_parallelism().map_or(0, |n| n.get() as u32);
    let hdr = displays().into_iter().find(|d| d.primary).and_then(|d| windows_hdr(&d.device));
    Hardware { gpu, cpu, threads, vram_gb, screen_w: w, screen_h: h, hz, ram_gb: ram as f64 / f64::from(1u32 << 30), driver, rebar, bar, bar_none, unsupported, gtx, refusal, omm, spoofed, hdr }
}

/// Whether `gpu` (the card's real name) is an NVIDIA GeForce GTX: no DLSS, and Clancy supports
/// NVIDIA's RTX cards only (18/12/2026).
pub fn is_nvidia_gtx(gpu: &str) -> bool {
    let g = gpu.to_ascii_uppercase();
    (g.contains("NVIDIA") || g.contains("GEFORCE")) && g.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "GTX")
}

/// Whether the Graphics page offers "Sharper distant textures": on an AMD card with 11 GB
/// (11,264 MB) or more, the layer's own gate (`clancy_hle`'s settings), and wherever the card is
/// not known (no answer yet, no name, no memory read), where the note says what it needs.
pub fn offers_amd_texture_distance(hw: Option<&Hardware>) -> bool {
    let Some(hw) = hw else { return true };
    let name = hw.gpu.trim();
    if name.is_empty() || name == "?" || hw.vram_gb <= 0.0 {
        return true;
    }
    maker(name) == Some("AMD") && hw.vram_gb >= 11.0
}

/// The maker a card's name says: NVIDIA, AMD or Intel; `None` for another.
fn maker(name: &str) -> Option<&'static str> {
    let n = name.to_ascii_uppercase();
    if n.contains("NVIDIA") || n.contains("GEFORCE") || n.contains("QUADRO") {
        Some("NVIDIA")
    } else if n.contains("AMD") || n.contains("RADEON") {
        Some("AMD")
    } else if n.contains("INTEL") || n.contains(" ARC") {
        Some("Intel")
    } else {
        None
    }
}

/// Windows' own name for the card when the layer's `name` is no card the registry lists and
/// its maker is not among them (a name another program put in place: OptiScaler's spoofing);
/// the listed card with the most memory, Microsoft's software adapter aside.
fn real_card(name: &str, listed: &[(String, String, u64)]) -> Option<String> {
    let cards: Vec<&(String, String, u64)> = listed.iter().filter(|(n, _, _)| !n.to_ascii_uppercase().contains("MICROSOFT BASIC")).collect();
    if cards.is_empty() || cards.iter().any(|(n, _, _)| n.trim().eq_ignore_ascii_case(name.trim())) {
        return None;
    }
    let said = maker(name)?;
    if cards.iter().any(|(n, _, _)| maker(n) == Some(said)) {
        return None;
    }
    cards.iter().max_by_key(|c| c.2).map(|c| c.0.trim().to_owned())
}

/// The crowd and traffic suggested for the processor of `hw` (the game's own `crowd_density`
/// and `traffic_density`): a weak processor holds the frame with many people and cars, so 50 %
/// up to 4 threads, 75 % up to 8, 100 % beyond; an old Xeon E5 (many threads, each slow) at
/// most 75 %. `None` where the processor is unknown.
pub fn population_for(hw: &Hardware) -> Option<&'static str> {
    let by_threads = match hw.threads {
        0 => return None,
        1..=4 => "50%",
        5..=8 => "75%",
        _ => "100%",
    };
    let name = hw.cpu.to_ascii_uppercase();
    let old_server = name.contains("XEON") && name.contains("E5-");
    Some(if old_server && by_threads == "100%" { "75%" } else { by_threads })
}

/// A processor's registry name without its marks and clock: "Intel(R) Core(TM) i5-13600KF"
/// becomes "Intel Core i5-13600KF", "AMD Ryzen 5 5600 6-Core Processor" "AMD Ryzen 5 5600".
pub fn cpu_short(name: &str) -> String {
    let mut s = name.replace("(R)", "").replace("(TM)", "").replace("(tm)", "");
    if let Some(i) = s.find(" @ ") {
        s.truncate(i);
    }
    let words: Vec<&str> = s
        .split_whitespace()
        .filter(|w| !w.eq_ignore_ascii_case("CPU") && !w.eq_ignore_ascii_case("Processor") && !w.to_ascii_lowercase().ends_with("-core"))
        .collect();
    if words.is_empty() { "?".to_owned() } else { words.join(" ") }
}

/// How much a graphics card can draw, from its name (1.9): the suggestion went by the card's
/// memory alone, and an RTX 3060 of 12 GB was given native 1080p like a strong card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// A processor's own graphics, a GTX 16, an RX 6400 / 6500: the least.
    Low,
    /// An RTX 2060, 3050, 3060, 4050, 4060, 5050, an RX 6600, 7600, an Arc A or B.
    Entry,
    /// An RTX 2070 / 2080, 3060 Ti, 3070, 4060 Ti, 5060, an RX 6700, 6750, 6800, 7700, 9060.
    Mid,
    /// An RTX 3080 / 3090, 4070 and up, 5070 and up, an RX 6800 XT and up, 7800, 7900, 9070.
    High,
}

/// The [`Tier`] of a card named `gpu`; a laptop's card one lower (its power is capped). An
/// unknown name: [`Tier::Mid`].
pub fn gpu_tier(gpu: &str) -> Tier {
    let g = gpu.to_ascii_uppercase();
    let number = |after: &str| -> Option<u32> {
        g.split(after).skip(1).find_map(|rest| {
            let digits: String = rest.trim_start().chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
    };
    let ti = g.contains(" TI") || g.contains("-TI");
    let xt = g.contains(" XT") || g.contains(" XTX");
    let tier = if let Some(n) = number("RTX") {
        match (n / 1000, n % 1000) {
            (2, m) if m < 70 => Tier::Entry,
            (2, _) => Tier::Mid,
            (3, m) if m <= 50 => Tier::Entry,
            (3, 60) if !ti => Tier::Entry,
            (3, m) if m < 80 => Tier::Mid,
            (4 | 5, m) if m <= 50 => Tier::Entry,
            (4, 60) if !ti => Tier::Entry,
            (4 | 5, m) if m < 70 => Tier::Mid,
            (2..=9, _) => Tier::High,
            _ => Tier::Mid,
        }
    } else if g.contains("GTX") {
        Tier::Low
    } else if let Some(n) = number("RX") {
        match n {
            ..=6500 => Tier::Low,
            6600..=6699 => Tier::Entry,
            6700..=6799 => Tier::Mid,
            6800 if !xt => Tier::Mid,
            6800..=6999 => Tier::High,
            7600..=7699 => Tier::Entry,
            7700..=7799 => Tier::Mid,
            7800..=7999 => Tier::High,
            9060..=9069 => Tier::Mid,
            9070..=9099 => Tier::High,
            _ => Tier::Mid,
        }
    } else if g.contains("ARC") {
        Tier::Entry
    } else if g.contains("INTEL") || (g.contains("RADEON") && (g.contains("GRAPHICS") || g.contains("780M") || g.contains("890M"))) {
        // A processor's own graphics (Intel UHD / Iris / Arc-less, Radeon 680M / 780M).
        Tier::Low
    } else {
        Tier::Mid
    };
    if g.contains("LAPTOP") || g.contains("MOBILE") || g.contains(" MAX-Q") {
        match tier {
            Tier::High => Tier::Mid,
            Tier::Mid => Tier::Entry,
            _ => Tier::Low,
        }
    } else {
        tier
    }
}

/// The game's own options the suggestion sets for `hw` (in its `settings.ini`): the crowd and
/// traffic by the processor and, on cards under 7 GB or of the two lowest [`Tier`]s (1.9), the
/// distances of the Light profile (the detail kept farther away takes the card's memory the
/// textures need, and its drawing the card's time). Motion blur off on every card (7).
pub fn recommendation_game(hw: &Hardware) -> Vec<(&'static str, String)> {
    let mut out = population_for(hw).map_or_else(Vec::new, |part| vec![("crowd_density", part.to_owned()), ("traffic_density", part.to_owned())]);
    if (hw.vram_gb > 0.0 && hw.vram_gb < 7.0) || gpu_tier(&hw.gpu) <= Tier::Entry {
        out.extend([("object_detail_distance", "0.75".to_owned()), ("grass_lod", "0.5".to_owned()), ("texture_distance_all", "0.75".to_owned())]);
    }
    out.push(("motion_blur", "off".to_owned()));
    out
}

/// The version of [`recommendation`]: a launcher that finds an older one in its settings
/// (`reco_version`) offers the suggestion once again. 2 (1.6.4): the console, the streaming
/// budget back to automatic, frame generation off and two levels down of texture detail on
/// 6 GB cards, texture upgrades a frame on large cards. 3 (1.7.1): native upscaling (DLAA,
/// FSR's anti-aliasing alone) suggested only up to 1080p: it had been on every card of 12 GB
/// and more up to 1440p, where the card bound the frame (2560x1440 on an RX 7800 XT: 30 fps,
/// the card 98 % busy), so players took the layer for slow; a part of the output below 1440p
/// no smaller than ultra quality's, to stay sharp. 4 (1.8.5): the crowd and traffic by the
/// processor ([`recommendation_game`]). 5 (1.9): the DLSS version on RTX 20 and 30 cards, HDR
/// as Windows has it on the main monitor, the Light distances on cards under 7 GB. 6 (1.9):
/// by the card's [`Tier`] as well as its memory, and more sparing: native size never
/// suggested, a smaller part of the output on the weaker cards, 30 FPS but on the strongest,
/// the Light distances on the two lowest tiers, more texture upgrades only on the strongest.
/// 7 (1.9.6): the upscaler's sharpening at 0.5 and motion blur off on every card; on cards of
/// 12 GB and more the anisotropic filtering at 16x, and on AMD's of them the sharper distant
/// textures ([`wants_sharper_textures`]).
pub const RECO_VERSION: &str = "7";

/// Whether the card has the memory for the Graphics page's two switches that cost some of
/// its time (about 3 to 5% each on an RX 7800 XT at 1440p): 12 GB or more (as Windows counts
/// 12 GB, 11.5 GB and over). The High profile and the suggestion turn them on there: the
/// anisotropic filtering at 16x on every card, the sharper distant textures on AMD's alone
/// (where the layer gives them, [`offers_amd_texture_distance`]).
fn wants_sharper_textures(hw: &Hardware) -> bool {
    hw.vram_gb >= 11.5
}

/// The switches [`wants_sharper_textures`] turns on for `hw`, as settings.
fn sharper_textures(hw: &Hardware) -> Vec<(&'static str, String)> {
    if !wants_sharper_textures(hw) {
        return Vec::new();
    }
    let mut out = vec![("anisotropy", "on".to_owned())];
    if maker(hw.gpu.trim()) == Some("AMD") {
        out.push(("amd_texture_distance", "on".to_owned()));
    }
    out
}

/// Whether the card has too little memory to hold every known pipeline from the start
/// (Advanced > Make every known pipeline): over a gigabyte of it, on 8 GB cards what puts the
/// game past the card's budget.
pub fn holds_few_pipelines(hw: &Hardware) -> bool {
    hw.vram_gb > 0.0 && hw.vram_gb < 10.0
}

/// The suggestion for `hw`: resolution, upscaler, frame rate, texture detail, console,
/// streaming budget, texture upgrades a frame and, on cards under 9 GB, frame generation.
///
/// From players' reports (1.5-1.6, and larp's): on 6 and 8 GB cards textures load late or
/// blurry and the title stops at a starved streaming pool (+0x2279daa) unless its memory is
/// spared: textures one (8 GB) or two (6 GB) levels down, frame generation off (its targets
/// take the card's memory), and the title as Series S, whose own streaming budget (3977 MB)
/// is the smaller (Series X: 6236 MB). The streaming budget itself is best automatic, sized
/// by the card since 1.6.4 (`clancy_gpu` `pager`): a value pinned in the launcher stays the
/// same on every card. On cards of 12 GB and more the budget is not what holds textures
/// back: the title upgrades at most 5 a frame, and more fill a new scene sooner.
/// The Graphics page's profiles: a set of choices for the whole picture at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// What costs least: for a PC that struggles.
    Light,
    /// The console's own look at 60 FPS, as the card's memory allows.
    Balanced,
    /// A sharper picture and farther detail, for a strong PC.
    High,
    /// The look of the console's PS5 Pro version: its graphics options
    /// ([`PS5_PRO`]) at 60 FPS, the upscaler at quality.
    Ps5Pro,
}

/// The game's own options of the PS5 Pro profile: the PS5 Pro version's look
/// as a community preset of the title's options gives it (credited in
/// NOTICE). Only the options it sets; the others stay as they are.
pub const PS5_PRO: &[(&str, &str)] = &[
    ("motion_blur", "off"),
    ("bvh_quality", "ultra"),
    ("rt_directional_shadows", "low"),
    ("rt_lod_light_shadows", "on"),
    ("rt_dynamic_shadows", "on"),
    ("global_illumination_quality", "high"),
    ("reflection_quality", "high"),
    ("mirror_quality", "high"),
    ("directional_shadow_quality", "medium"),
    ("local_shadow_quality", "low"),
    ("shadow_soft_shadows", "low"),
    ("directional_screen_space_shadow_quality", "2"),
    ("desired_fps", "60"),
    ("graphics_quality_preset", "3"),
    ("lighting_quality", "high"),
    ("particle_quality", "high"),
    ("subsurface_scatter_quality", "high"),
    ("tessellation", "high"),
    ("texture_quality", "high"),
    ("volumetrics_quality", "medium"),
    ("water_quality", "high"),
    ("async_compute_enabled", "on"),
    ("damage_models_enabled", "on"),
    ("decal_quality", "high"),
    ("decoration_texture_shift", "0"),
    ("deepsurface_quality", "high"),
    ("fur_display_quality", "high"),
    ("hair_gpu_memory_budget", "high"),
    ("hair_simulation_quality", "high"),
    ("texture_streaming_quality", "medium"),
    ("people_texture_limit", "high"),
    ("people_props_texture_limit", "high"),
    ("pom_quality", "high"),
    ("shadow_alpha_shadow_quality", "high"),
    ("shadow_alpha_tinted_shadows", "on"),
    ("shadow_grass_shadows", "high"),
    ("shadow_long_shadows", "on"),
    ("shadow_particle_shadows", "on"),
    ("tree_tessellation_enabled", "on"),
    ("vehicle_texture_limit", "ultra"),
    ("vehicle_hd_count", "2"),
    ("volumetrics_lighting_quality", "medium"),
    ("volumetrics_raymarch_resolution_unclamped", "on"),
    ("water_lighting_quality", "high"),
    ("water_simulation_quality", "high"),
    ("water_surface_wave_sim_quality", "high"),
    ("weapon_texture_limit", "medium"),
    ("map_msaa", "on"),
    ("vrs_enabled", "on"),
    ("timecycle_quality", "medium"),
];

/// The key a profile's change of every [`PS5_PRO`] option goes by, as one
/// line of its dialog; written as the options themselves.
pub const PS5_PRO_KEY: &str = "ps5_pro_options";

/// The launcher's choices of `profile` for `hw`, then the game's own options (its
/// `settings.ini`, live while it runs). The recommendation for this PC is the fourth way.
/// Settings as keys and values.
pub type Choices = Vec<(&'static str, String)>;

pub fn profile(hw: &Hardware, profile: Profile) -> (Choices, Choices) {
    let g = hw.gpu.to_ascii_uppercase();
    let by = if g.contains("NVIDIA") && g.contains("RTX") { "dlss" } else { "fsr" };
    let v = hw.vram_gb;
    let known = v > 0.0;
    let (upscaler, rate, texture, console, ultra_off) = match profile {
        Profile::Light => ("performance", "30", if known && v < 7.0 { "2 levels down" } else { "1 level down" }, "series-s", true),
        Profile::Balanced => (
            "quality",
            "60",
            if known && v < 7.0 {
                "2 levels down"
            } else if known && v < 9.0 {
                "1 level down"
            } else {
                "full"
            },
            if known && v < 9.0 { "series-s" } else { "series-x" },
            true,
        ),
        Profile::High => (
            if hw.screen_h > 0 && hw.screen_h <= 1080 { "native" } else { "quality" },
            "60",
            if known && v < 9.0 { "1 level down" } else { "full" },
            "series-x",
            false,
        ),
        Profile::Ps5Pro => ("quality", "60", if known && v < 9.0 { "1 level down" } else { "full" }, "series-x", false),
    };
    let mut ours = vec![
        ("upscaler", format!("{by} {upscaler}")),
        ("frame_rate", rate.to_owned()),
        ("texture_detail", texture.to_owned()),
        ("frame_generation", "off".to_owned()),
        ("console", console.to_owned()),
    ];
    if ultra_off {
        ours.push(("quality_ultra", "off".to_owned()));
    }
    if profile == Profile::High {
        ours.extend(sharper_textures(hw));
    }
    let (render, grass, textures, people) = match profile {
        Profile::Light => ("0.75", "0.5", "0.75", "50%"),
        Profile::Balanced => ("1", "1", "1", "100%"),
        Profile::High => ("1.5", "1", "1", "100%"),
        Profile::Ps5Pro => ("1", "1", "1", "100%"),
    };
    let mut game = vec![
        ("object_detail_distance", render.to_owned()),
        ("grass_lod", grass.to_owned()),
        ("texture_distance_all", textures.to_owned()),
        ("crowd_density", people.to_owned()),
        ("traffic_density", people.to_owned()),
    ];
    if profile == Profile::Ps5Pro {
        game.push((PS5_PRO_KEY, String::new()));
    }
    (ours, game)
}

pub fn recommendation(hw: &Hardware) -> Vec<(&'static str, String)> {
    let screen = format!("{}x{}", hw.screen_w, hw.screen_h);
    let sizes: Vec<(&str, u32, u32)> = RES_SIZES
        .iter()
        .map(|s| {
            let (w, h) = s.split_once('x').unwrap_or(("0", "0"));
            (*s, w.parse().unwrap_or(0), h.parse().unwrap_or(0))
        })
        .collect();
    let res = if RES_SIZES.contains(&screen.as_str()) {
        screen
    } else if fits_output(hw.screen_w, hw.screen_h) {
        // A screen of a size not in the list (2560x1600, 5120x2160...): its own size.
        "monitor".to_owned()
    } else {
        let aspect = f64::from(hw.screen_w) / f64::from(hw.screen_h.max(1));
        let fit: Vec<_> = sizes.iter().filter(|s| s.1 <= hw.screen_w && s.2 <= hw.screen_h).collect();
        let largest = |want: f64| {
            fit.iter()
                .filter(|s| (f64::from(s.1) / f64::from(s.2) - want).abs() < 0.05)
                .max_by_key(|s| u64::from(s.1) * u64::from(s.2))
                .map(|s| s.0.to_owned())
        };
        largest(aspect).or_else(|| largest(16.0 / 9.0)).unwrap_or_else(|| "1280x720".to_owned())
    };
    // `monitor` (the screen's own size) has its height in the screen, not in its text.
    let h: u32 = if res == "monitor" { hw.screen_h } else { res.split_once('x').and_then(|(_, h)| h.parse().ok()).unwrap_or(1080) };
    let v = hw.vram_gb;
    // 1.9: by the card's tier, the part of the output drawn, never the native size (DLAA,
    // FSR's anti-aliasing alone: players took the layer for slow). From players' reports of
    // 1.8: the suggestion asked too much of the weaker cards, which went by their memory alone.
    let tier = gpu_tier(&hw.gpu);
    let mut upscaler = match (h, tier) {
        (..=720, Tier::Low) => "fsr quality",
        (..=720, _) => "fsr ultra quality",
        (..=1080, Tier::Low) => "fsr performance",
        (..=1080, Tier::Entry) => "fsr balanced",
        (..=1080, Tier::Mid) => "fsr quality",
        (..=1080, Tier::High) => "fsr ultra quality",
        (..=1440, Tier::Low | Tier::Entry) => "fsr performance",
        (..=1440, Tier::Mid) => "fsr balanced",
        (..=1440, Tier::High) => "fsr quality",
        (_, Tier::Low | Tier::Entry) => "fsr ultra performance",
        (_, Tier::Mid) => "fsr performance",
        (_, Tier::High) => "fsr balanced",
    }
    .to_owned();
    // Less memory than the tier's usual: a step smaller still (a part of a 6 GB card's memory
    // the larger targets would take).
    if v > 0.0 && v < 7.0 && upscaler == "fsr quality" {
        upscaler = "fsr balanced".to_owned();
    }
    let g = hw.gpu.to_ascii_uppercase();
    let upscaler_is_dlss = g.contains("NVIDIA") && g.contains("RTX");
    if upscaler_is_dlss {
        upscaler = upscaler.replacen("fsr ", "dlss ", 1);
    }
    // 30 FPS, which the game holds evenly on most cards (it draws 26 to 40 in the city on
    // them; a cap it cannot reach leaves the frames uneven); 60 only on the strongest tier with a
    // screen of 60 Hz or more.
    let rate = if tier == Tier::High && hw.hz >= 59 { "60" } else { "30" };
    let small = v > 0.0 && v < 9.0;
    let texture = if v > 0.0 && v < 7.0 {
        "2 levels down"
    } else if small {
        "1 level down"
    } else {
        "full"
    };
    let console = if small { "series-s" } else { "series-x" };
    let upgrades = if v >= 11.5 && tier == Tier::High { "20" } else { "default" };
    let mut out = vec![
        ("resolution", res),
        ("upscaler", upscaler),
        ("frame_rate", rate.to_owned()),
        ("texture_detail", texture.to_owned()),
        ("console", console.to_owned()),
        ("stream_budget", "default".to_owned()),
        ("texture_upgrades", upgrades.to_owned()),
    ];
    if small {
        out.push(("frame_generation", "off".to_owned()));
    }
    // The upscaler's sharpening a little stronger than its default, on every card.
    out.push(("sharpening", "0.5".to_owned()));
    out.extend(sharper_textures(hw));
    if holds_few_pipelines(hw) {
        out.push(("pipelines_all", "off".to_owned()));
    }
    // The newest DLSS (its transformer model) costs RTX 20 and 30 cards more of the frame than
    // on RTX 40 and 50, whose tensor cores run it faster: 3.7.20's older model there.
    if upscaler_is_dlss {
        let older = matches!(rtx_series(&hw.gpu), Some(2 | 3));
        out.push(("dlss_version", if older { "3.7.20" } else { "newest" }.to_owned()));
    }
    // The game's HDR10 shows right only with Windows' HDR on for its monitor.
    if let Some(on) = hw.hdr {
        out.push(("hdr", if on { "on" } else { "off" }.to_owned()));
    }
    out
}

/// A number as .NET's `N0` gives it in `lang`: rounded, thousands by `,` (English) or `.`.
pub fn n0(value: f64, lang: Lang) -> String {
    let sep = lang.thousands();
    crate::paths::thousands(value.max(0.0).round() as u64, sep)
}

fn free_and_total(drive: &str) -> Option<(f64, f64)> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let root = wide(&format!("{drive}\\"));
    let (mut free, mut total) = (0u64, 0u64);
    // SAFETY: a terminated root path; two outputs.
    let ok = unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) } != 0;
    ok.then(|| (free as f64 / f64::from(1u32 << 30), total as f64 / f64::from(1u32 << 30)))
}

/// Below this (RAM and page files, GB) PLAY does not start the game (1.7.3: the page file
/// required, the 40 GB a run needs; 32 GB until 1.7.2, a warning between).
pub const BLOCK_GB: f64 = 40.0;

/// The page file to set on a PC with `ram_gb` of RAM, as Windows' Custom size takes it (MB,
/// plain digits): its initial size what makes 40 GB with the RAM (at least 4 GB), its
/// maximum 8 GB more for room.
pub fn page_file_mb(ram_gb: f64) -> (u64, u64) {
    let initial = ((40.0 - ram_gb).ceil().max(4.0) as u64) * 1024;
    (initial, initial + 8 * 1024)
}

/// Whether a PC that can commit `reach_gb` (RAM and page files) is kept from PLAY.
pub fn blocks(reach_gb: f64) -> bool {
    reach_gb < BLOCK_GB
}

/// The warning when Windows can commit less than a run needs (RAM and page files, 40 GB), and
/// whether PLAY is refused ([`blocks`]), or `None`. A file of a fixed size counts at its maximum; one Windows manages grows only as far
/// as the drive's free space and Windows' own cap for it (three times the RAM, at least 4 GB, at
/// most an eighth of the drive). Mixed or unreadable: not judged.
pub fn memory_check(lang: Lang) -> Option<(String, bool)> {
    const NEED_GB: f64 = 40.0;
    let (ram, limit) = memory();
    if ram == 0 {
        return None;
    }
    let ram_gb = ram as f64 / f64::from(1u32 << 30);
    let files = reg_text(r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management", "PagingFiles")?;
    let mut fixed_gb = 0.0;
    let mut managed: Vec<String> = Vec::new();
    for entry in files.split('\0') {
        let p: Vec<&str> = entry.split_whitespace().collect();
        let Some(first) = p.first() else { continue };
        let (min, max) = (p.get(1).and_then(|v| v.parse::<i64>().ok()), p.get(2).and_then(|v| v.parse::<i64>().ok()));
        let is_managed = first.starts_with('?') || p.len() < 3 || (min == Some(0) && max == Some(0));
        if is_managed {
            let drive = if first.starts_with('?') {
                std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned())
            } else {
                first.chars().take(2).collect()
            }
            .to_ascii_uppercase();
            if !managed.contains(&drive) {
                managed.push(drive);
            }
        } else {
            fixed_gb += max.unwrap_or(0) as f64 / 1024.0;
        }
    }
    let t = |k| text(lang, k);
    if !managed.is_empty() {
        if fixed_gb > 0.0 {
            return None;
        }
        let now_gb = (limit.saturating_sub(ram)) as f64 / f64::from(1u32 << 30);
        let (mut free, mut cap) = (0.0, 0.0);
        for d in &managed {
            let (f, total) = free_and_total(d)?;
            free += f;
            cap += (3.0 * ram_gb).max(4.0).min(total / 8.0);
        }
        let reach = ram_gb + (now_gb + free).min(cap);
        if reach >= NEED_GB {
            return None;
        }
        let by_disk = now_gb + free < cap && ram_gb + cap >= NEED_GB;
        let fix = if by_disk {
            fmt(t("m_memory_disk"), &[&n0((NEED_GB - reach).ceil(), lang), &managed.join(", ")])
        } else {
            {
                let (initial, max) = page_file_mb(ram_gb);
                fmt(t("m_memory_fixed"), &[&initial.to_string(), &max.to_string()])
            }
        };
        let now = fmt(t("m_memory_now"), &[&n0((now_gb + free).min(cap), lang)]);
        let block = blocks(reach);
        let template = t(if block { "m_memory_block" } else { "m_memory" });
        return Some((fmt(template, &[&n0(reach, lang), &n0(ram_gb, lang), &now, &fix]), block));
    }
    let reach = ram_gb + fixed_gb;
    if reach >= NEED_GB {
        return None;
    }
    let now = fmt(t("m_memory_now"), &[&n0(fixed_gb, lang)]);
    let (initial, max) = page_file_mb(ram_gb);
    let fix = fmt(t("m_memory_fixed"), &[&initial.to_string(), &max.to_string()]);
    let block = blocks(reach);
    let template = t(if block { "m_memory_block" } else { "m_memory" });
    Some((fmt(template, &[&n0(reach, lang), &n0(ram_gb, lang), &now, &fix]), block))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_limits_are_said_from_saver_battery_plan_and_mode() {
        const BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
        const BEST: &str = "{ded574b5-45a0-4f42-8737-46345c09c238}";
        // A desktop on Balanced: nothing to say.
        assert_eq!(power_reason(false, false, true, BALANCED, ""), None);
        assert_eq!(power_reason(true, true, true, BALANCED, BEST), Some("power_r_saver"));
        assert_eq!(power_reason(false, true, false, BALANCED, BEST), Some("power_r_battery"));
        assert_eq!(power_reason(false, false, true, "a1841308-3541-4fab-bc81-f71556f20b4a", ""), Some("power_r_plan"));
        assert_eq!(power_reason(false, false, true, BALANCED, "961CC777-2547-4F9D-8174-7D86181B8A7A"), Some("power_r_efficiency"));
        // A laptop plugged in: Balanced said, Best performance not.
        assert_eq!(power_reason(false, true, true, BALANCED, "00000000-0000-0000-0000-000000000000"), Some("power_r_balanced"));
        assert_eq!(power_reason(false, true, true, BALANCED, BEST), None);
        // The High performance plan on a laptop: nothing.
        assert_eq!(power_reason(false, true, true, "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c", ""), None);
    }

    #[test]
    fn crowd_and_traffic_follow_the_processor() {
        let with = |cpu: &str, threads: u32| Hardware { cpu: cpu.into(), threads, ..hw("AMD Radeon RX 6600", 8.0, 1920, 1080, 60) };
        assert_eq!(population_for(&with("Intel(R) Core(TM) i5-4590 CPU @ 3.30GHz", 4)), Some("50%"));
        assert_eq!(population_for(&with("Intel(R) Core(TM) i3-10100F CPU @ 3.60GHz", 8)), Some("75%"));
        assert_eq!(population_for(&with("AMD Ryzen 5 5600 6-Core Processor", 12)), Some("100%"));
        assert_eq!(population_for(&with("Intel(R) Xeon(R) CPU E5-2670 v3 @ 2.30GHz", 24)), Some("75%"));
        assert_eq!(population_for(&with("", 0)), None);
        assert_eq!(cpu_short("13th Gen Intel(R) Core(TM) i5-13600KF"), "13th Gen Intel Core i5-13600KF");
        assert_eq!(cpu_short("AMD Ryzen 5 5600 6-Core Processor             "), "AMD Ryzen 5 5600");
        assert_eq!(cpu_short("Intel(R) Xeon(R) CPU E5-2670 v3 @ 2.30GHz"), "Intel Xeon E5-2670 v3");
        // An RX 6600 is of the entry tier: the Light distances too (1.9), and motion blur off.
        assert_eq!(recommendation_game(&with("AMD Ryzen 5 5600 6-Core Processor", 12)).len(), 6);
    }

    #[test]
    fn sharper_distant_textures_are_offered_on_amd_cards_of_11_gb_or_more_or_an_unknown_card() {
        assert!(offers_amd_texture_distance(Some(&hw("AMD Radeon RX 7800 XT", 15.98, 2560, 1440, 144))));
        assert!(offers_amd_texture_distance(Some(&hw("AMD Radeon RX 6700 XT", 11.98, 2560, 1440, 144))));
        assert!(offers_amd_texture_distance(Some(&hw("AMD Radeon RX 9070", 11.0, 2560, 1440, 144))));
        assert!(!offers_amd_texture_distance(Some(&hw("AMD Radeon RX 7600", 7.98, 1920, 1080, 60))));
        assert!(!offers_amd_texture_distance(Some(&hw("AMD Radeon RX 6700", 9.98, 1920, 1080, 60))));
        assert!(!offers_amd_texture_distance(Some(&hw("NVIDIA GeForce RTX 4080", 15.99, 2560, 1440, 144))));
        assert!(!offers_amd_texture_distance(Some(&hw("Intel(R) Arc(TM) B580", 11.87, 1920, 1080, 60))));
        // Not known: shown, its note says what it needs.
        assert!(offers_amd_texture_distance(None));
        assert!(offers_amd_texture_distance(Some(&hw("?", 0.0, 1920, 1080, 60))));
        assert!(offers_amd_texture_distance(Some(&hw("AMD Radeon RX 7900 XTX", 0.0, 1920, 1080, 60))));
    }

    #[test]
    fn profiles_follow_the_card() {
        let get = |list: &[(&str, String)], k: &str| list.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
        let amd = hw("AMD Radeon RX 6600", 8.0, 1920, 1080, 60);
        let (ours, game) = profile(&amd, Profile::Light);
        assert_eq!(get(&ours, "upscaler").unwrap(), "fsr performance");
        assert_eq!(get(&ours, "console").unwrap(), "series-s");
        assert_eq!(get(&game, "crowd_density").unwrap(), "50%");
        let (ours, _) = profile(&amd, Profile::Balanced);
        assert_eq!(get(&ours, "texture_detail").unwrap(), "1 level down");
        let rtx = hw("NVIDIA GeForce RTX 4070", 12.0, 2560, 1440, 165);
        let (ours, game) = profile(&rtx, Profile::High);
        assert_eq!(get(&ours, "upscaler").unwrap(), "dlss quality");
        assert_eq!(get(&ours, "texture_detail").unwrap(), "full");
        assert_eq!(get(&ours, "quality_ultra"), None);
        assert_eq!(get(&game, "object_detail_distance").unwrap(), "1.5");
        let (ours, _) = profile(&hw("NVIDIA GeForce RTX 3050", 6.0, 1920, 1080, 60), Profile::Light);
        assert_eq!(get(&ours, "upscaler").unwrap(), "dlss performance");
        assert_eq!(get(&ours, "texture_detail").unwrap(), "2 levels down");
    }

    /// Anisotropic filtering 16x and the sharper distant textures: turned on by the High
    /// profile and the suggestion on cards of 12 GB and more only, the textures on AMD's alone;
    /// the other profiles leave both as they are.
    #[test]
    fn the_texture_switches_follow_the_card_memory_and_maker() {
        let get = |list: &[(&str, String)], k: &str| list.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
        let on = Some("on".to_owned());
        let amd_16 = hw("AMD Radeon RX 7800 XT", 15.98, 2560, 1440, 144);
        let amd_12 = hw("AMD Radeon RX 6700 XT", 11.98, 2560, 1440, 144);
        let amd_8 = hw("AMD Radeon RX 7600", 7.98, 1920, 1080, 60);
        let rtx_12 = hw("NVIDIA GeForce RTX 4070", 11.99, 2560, 1440, 165);
        let rtx_8 = hw("NVIDIA GeForce RTX 4060", 7.99, 1920, 1080, 60);
        for card in [&amd_16, &amd_12] {
            let (ours, _) = profile(card, Profile::High);
            assert_eq!((get(&ours, "anisotropy"), get(&ours, "amd_texture_distance")), (on.clone(), on.clone()), "{}", card.gpu);
            let reco = recommendation(card);
            assert_eq!((get(&reco, "anisotropy"), get(&reco, "amd_texture_distance")), (on.clone(), on.clone()), "{}", card.gpu);
        }
        let (ours, _) = profile(&rtx_12, Profile::High);
        assert_eq!((get(&ours, "anisotropy"), get(&ours, "amd_texture_distance")), (on.clone(), None));
        let reco = recommendation(&rtx_12);
        assert_eq!((get(&reco, "anisotropy"), get(&reco, "amd_texture_distance")), (on.clone(), None));
        for card in [&amd_8, &rtx_8] {
            let (ours, _) = profile(card, Profile::High);
            assert_eq!((get(&ours, "anisotropy"), get(&ours, "amd_texture_distance")), (None, None), "{}", card.gpu);
            let reco = recommendation(card);
            assert_eq!((get(&reco, "anisotropy"), get(&reco, "amd_texture_distance")), (None, None), "{}", card.gpu);
        }
        for card in [&amd_16, &amd_8, &rtx_12, &rtx_8] {
            for which in [Profile::Light, Profile::Balanced, Profile::Ps5Pro] {
                let (ours, _) = profile(card, which);
                assert_eq!((get(&ours, "anisotropy"), get(&ours, "amd_texture_distance")), (None, None), "{} {which:?}", card.gpu);
            }
        }
    }

    /// The suggestion's sharpening at 0.5 and motion blur off, on every card.
    #[test]
    fn the_suggestion_sharpens_and_turns_motion_blur_off_on_every_card() {
        let get = |list: &[(&str, String)], k: &str| list.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
        for card in [
            hw("AMD Radeon RX 7800 XT", 15.98, 2560, 1440, 144),
            hw("AMD Radeon RX 7600", 7.98, 1920, 1080, 60),
            hw("NVIDIA GeForce RTX 4070", 11.99, 2560, 1440, 165),
            hw("NVIDIA GeForce RTX 3050", 5.99, 1920, 1080, 60),
            hw("?", 0.0, 1920, 1080, 60),
        ] {
            assert_eq!(get(&recommendation(&card), "sharpening").as_deref(), Some("0.5"), "{}", card.gpu);
            assert_eq!(get(&recommendation_game(&card), "motion_blur").as_deref(), Some("off"), "{}", card.gpu);
            for which in [Profile::Light, Profile::Balanced, Profile::High, Profile::Ps5Pro] {
                assert_eq!(get(&profile(&card, which).0, "sharpening"), None);
            }
        }
    }

    #[test]
    fn the_ps5_pro_profile_takes_the_preset_at_60_fps() {
        let get = |list: &[(&str, String)], k: &str| list.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
        let (ours, game) = profile(&hw("AMD Radeon RX 7800 XT", 16.0, 2560, 1440, 144), Profile::Ps5Pro);
        assert_eq!(get(&ours, "upscaler").unwrap(), "fsr quality");
        assert_eq!(get(&ours, "frame_rate").unwrap(), "60");
        assert_eq!(get(&ours, "console").unwrap(), "series-x");
        assert_eq!(get(&ours, "texture_detail").unwrap(), "full");
        assert_eq!(get(&ours, "quality_ultra"), None);
        assert!(get(&game, PS5_PRO_KEY).is_some());
        let (ours, _) = profile(&hw("NVIDIA GeForce RTX 4060", 8.0, 1920, 1080, 60), Profile::Ps5Pro);
        assert_eq!(get(&ours, "upscaler").unwrap(), "dlss quality");
        assert_eq!(get(&ours, "texture_detail").unwrap(), "1 level down");
        // Each option once.
        let mut keys: Vec<&str> = PS5_PRO.iter().map(|(k, _)| *k).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), PS5_PRO.len());
    }

    fn hw(gpu: &str, vram: f64, w: u32, h: u32, hz: u32) -> Hardware {
        Hardware { gpu: gpu.into(), cpu: String::new(), threads: 0, vram_gb: vram, screen_w: w, screen_h: h, hz, ram_gb: 32.0, driver: None, rebar: None, bar: None, bar_none: false, unsupported: false, gtx: false, refusal: Refusal::default(), omm: None, spoofed: None, hdr: None }
    }

    #[test]
    fn rtx_50_cards_are_known_by_name() {
        assert_eq!(rtx_series("NVIDIA GeForce RTX 5070 Ti"), Some(5));
        assert_eq!(rtx_series("NVIDIA GeForce RTX 5090 Laptop GPU"), Some(5));
        assert_ne!(rtx_series("NVIDIA GeForce RTX 4090"), Some(5));
        assert_ne!(rtx_series("NVIDIA GeForce RTX 3060"), Some(5));
        assert_ne!(rtx_series("NVIDIA RTX A5000"), Some(5));
        assert_ne!(rtx_series("AMD Radeon RX 7800 XT"), Some(5));
        assert_eq!(rtx_series("NVIDIA GeForce RTX 4070 SUPER"), Some(4));
        assert_eq!(rtx_series("NVIDIA GeForce RTX 3060"), Some(3));
        assert_eq!(rtx_series("NVIDIA RTX A5000"), None);
    }

    #[test]
    fn play_is_kept_from_a_pc_under_40_gb_and_the_page_file_to_set() {
        assert!(blocks(24.0));
        assert!(blocks(39.9));
        assert!(!blocks(40.0));
        // 16 GB of RAM: 24 GB more, up to 32; 32 GB: 8 up to 16; 64 GB: the 4 GB least.
        assert_eq!(page_file_mb(16.0), (24576, 32768));
        assert_eq!(page_file_mb(31.9), (9216, 17408));
        assert_eq!(page_file_mb(64.0), (4096, 12288));
    }

    #[test]
    fn the_adapter_line_says_resizable_bar_where_it_can() {
        let (name, gb, rebar, bar, none, _, _, _) = adapter_line("D3D12 runtime: ...\nNVIDIA GeForce RTX 3060 Ti\t8192\t0x10de\trebar=off\n").unwrap();
        assert_eq!((name.as_str(), gb, rebar, bar, none), ("NVIDIA GeForce RTX 3060 Ti", 8.0, Some(false), None, false));
        // A card with none at all: off, and said so.
        let line = adapter_line("NVIDIA GeForce RTX 2060 SUPER\t8192\t0x10de\trebar=off\tbar=none").unwrap();
        assert_eq!((line.3, line.4), (Some(false), true));
        assert_eq!(adapter_line("AMD Radeon RX 7800 XT\t16368\t0x1002\trebar=on").unwrap().2, Some(true));
        // On in the BIOS, but no upload heaps on this Windows: in use no, the card's yes.
        let line = adapter_line("NVIDIA GeForce RTX 4070\t12282\t0x10de\trebar=off\tbar=on").unwrap();
        assert_eq!((line.2, line.3), (Some(false), Some(true)));
        assert_eq!(adapter_line("X\t8192\t0x1002\trebar=off\tbar=unknown").unwrap().3, None);
        // An older clancy.exe says nothing of it.
        assert_eq!(adapter_line("AMD Radeon RX 7800 XT\t16368\t0x1002").unwrap().2, None);
        // 1.8.7: whether the card has what the game's pipelines need.
        assert!(adapter_line("NVIDIA GeForce GTX 1080\t8059\t0x10de\trebar=off\tbar=none\tcaps=missing").unwrap().5);
        assert!(!adapter_line("AMD Radeon RX 7800 XT\t16368\t0x1002\trebar=on\tbar=on\tcaps=ok").unwrap().5);
        assert!(!adapter_line("AMD Radeon RX 7800 XT\t16368\t0x1002\trebar=on").unwrap().5);
        assert_eq!(adapter_line("AMD Radeon RX 7800 XT\t16368\t0x1002\trebar=on\tbar=on\tcaps=ok\tomm=off").unwrap().6, Some(false));
        assert_eq!(adapter_line("NVIDIA GeForce RTX 4070\t12282\t0x10de\trebar=on\tbar=on\tcaps=ok\tomm=on").unwrap().6, Some(true));
        assert_eq!(adapter_line("AMD Radeon RX 7800 XT\t16368\t0x1002\trebar=on").unwrap().6, None);
    }

    #[test]
    fn a_refused_card_is_said_with_the_check_that_failed_and_its_driver() {
        // 1.9.8: which checks said no, the shader model the card offers, the driver.
        let line = "Intel(R) Arc(TM) A750 Graphics\t8096\t0x8086\trebar=on\tbar=on\tcaps=missing\tomm=off\tmissing=shader_model\tsm=6.5\tmesh_tier=10\tdriver=30.0.101.1191";
        let (name, _, _, _, _, unsupported, _, refusal) = adapter_line(line).unwrap();
        assert_eq!(name, "Intel(R) Arc(TM) A750 Graphics");
        assert!(unsupported);
        assert_eq!(refusal, Refusal { missing: vec!["shader_model".into()], shader_model: Some("6.5".into()), driver: Some("30.0.101.1191".into()) });
        let mut hw = hw("Intel(R) Arc(TM) A750 Graphics", 8.0, 1920, 1080, 60);
        hw.refusal = refusal;
        assert_eq!(hw.refusal_detail(), "shader model 6.6 (the card offers 6.5); driver 30.0.101.1191");
        // The registry's version and month win where it has them.
        hw.driver = Some(Driver { version: "31.0.101.5186".into(), date: (2024, 11, 7), page: "" });
        assert_eq!(hw.refusal_detail(), "shader model 6.6 (the card offers 6.5); driver 31.0.101.5186 (11/2024)");
        // Two checks, and a card with no mesh shaders at all.
        hw.refusal = adapter_line("X\t4096\t0x10de\tcaps=missing\tmissing=barycentrics,mesh_tier\tsm=6.4").unwrap().7;
        assert_eq!(hw.refusal_detail(), "barycentrics, mesh shader tier; driver 31.0.101.5186 (11/2024)");
        // An older clancy.exe says only that it is missing: said so, with no driver where none is known.
        let (.., refusal) = adapter_line("NVIDIA GeForce GTX 1080\t8059\t0x10de\trebar=off\tbar=none\tcaps=missing").unwrap();
        assert_eq!(refusal, Refusal::default());
        hw.refusal = refusal;
        hw.driver = None;
        assert_eq!(hw.refusal_detail(), "barycentrics, mesh shader tier or shader model 6.6");
        // A card that passes says nothing of the kind.
        let (.., refusal) = adapter_line("AMD Radeon RX 7800 XT\t16368\t0x1002\trebar=on\tbar=on\tcaps=ok\tomm=off\tsm=6.8\tmesh_tier=10\tdriver=32.0.21001.9005").unwrap();
        assert_eq!(refusal.missing, Vec::<String>::new());
        assert_eq!(refusal.shader_model.as_deref(), Some("6.8"));
    }

    #[test]
    fn a_card_name_no_card_of_windows_has_is_replaced_by_windows_own() {
        let card = |n: &str, mem: u64| (n.to_owned(), String::new(), mem << 30);
        let amd = [card("AMD Radeon RX 7600", 8), card("Microsoft Basic Render Driver", 0)];
        // OptiScaler's spoofing: an RTX 4090 on a PC with only an AMD card.
        assert_eq!(real_card("NVIDIA GeForce RTX 4090", &amd).as_deref(), Some("AMD Radeon RX 7600"));
        // The real name, or one of a maker Windows lists: kept.
        assert_eq!(real_card("AMD Radeon RX 7600", &amd), None);
        assert_eq!(real_card("AMD Radeon RX 7600 XT", &amd), None);
        let both = [card("AMD Radeon(TM) Graphics", 1), card("NVIDIA GeForce RTX 4060 Laptop GPU", 8)];
        assert_eq!(real_card("NVIDIA GeForce RTX 4060 Laptop GPU", &both), None);
        // Nothing listed, or a name of no known maker: kept.
        assert_eq!(real_card("NVIDIA GeForce RTX 4090", &[]), None);
        assert_eq!(real_card("Some card", &amd), None);
    }

    #[test]
    fn driver_dates_and_ages() {
        assert_eq!(driver_date("11-26-2025"), Some((2025, 11, 26)));
        assert_eq!(driver_date("2-3-2026 "), Some((2026, 2, 3)));
        assert_eq!(driver_date("13-1-2026"), None);
        assert_eq!(driver_date("x"), None);
        assert_eq!(days_of(1970, 1, 1), 0);
        assert_eq!(days_of(2000, 3, 1), 11_017);
        assert_eq!(days_of(2026, 12, 10) - days_of(2026, 6, 13), 180);
    }

    #[test]
    fn an_nvidia_gtx_is_not_supported_and_an_rtx_or_another_maker_is() {
        for gtx in ["NVIDIA GeForce GTX 1660 SUPER", "NVIDIA GeForce GTX 1650", "NVIDIA GeForce GTX 1080 Ti", "GeForce GTX 1060 6GB"] {
            assert!(is_nvidia_gtx(gtx), "{gtx}");
        }
        for other in ["NVIDIA GeForce RTX 3060", "NVIDIA GeForce RTX 4090 Laptop GPU", "AMD Radeon RX 6600", "Intel(R) Arc(TM) B580 Graphics", "NVIDIA RTX A2000", "?"] {
            assert!(!is_nvidia_gtx(other), "{other}");
        }
    }

    #[test]
    fn cards_are_ranked_by_name() {
        assert_eq!(gpu_tier("NVIDIA GeForce RTX 3060"), Tier::Entry);
        assert_eq!(gpu_tier("NVIDIA GeForce RTX 3060 Ti"), Tier::Mid);
        assert_eq!(gpu_tier("NVIDIA GeForce RTX 4060"), Tier::Entry);
        assert_eq!(gpu_tier("NVIDIA GeForce RTX 4060 Ti"), Tier::Mid);
        assert_eq!(gpu_tier("NVIDIA GeForce RTX 4070 SUPER"), Tier::High);
        assert_eq!(gpu_tier("NVIDIA GeForce RTX 4070 Laptop GPU"), Tier::Mid);
        assert_eq!(gpu_tier("NVIDIA GeForce RTX 2060"), Tier::Entry);
        assert_eq!(gpu_tier("NVIDIA GeForce RTX 2080 Ti"), Tier::Mid);
        assert_eq!(gpu_tier("NVIDIA GeForce RTX 3080"), Tier::High);
        assert_eq!(gpu_tier("NVIDIA GeForce RTX 5060"), Tier::Mid);
        assert_eq!(gpu_tier("NVIDIA GeForce RTX 5050"), Tier::Entry);
        assert_eq!(gpu_tier("NVIDIA GeForce RTX 5090"), Tier::High);
        assert_eq!(gpu_tier("NVIDIA GeForce GTX 1660 SUPER"), Tier::Low);
        assert_eq!(gpu_tier("AMD Radeon RX 6600"), Tier::Entry);
        assert_eq!(gpu_tier("AMD Radeon RX 6750 XT"), Tier::Mid);
        assert_eq!(gpu_tier("AMD Radeon RX 6800"), Tier::Mid);
        assert_eq!(gpu_tier("AMD Radeon RX 6800 XT"), Tier::High);
        assert_eq!(gpu_tier("AMD Radeon RX 7600"), Tier::Entry);
        assert_eq!(gpu_tier("AMD Radeon RX 7800 XT"), Tier::High);
        assert_eq!(gpu_tier("AMD Radeon RX 9060 XT"), Tier::Mid);
        assert_eq!(gpu_tier("AMD Radeon RX 9070 XT"), Tier::High);
        assert_eq!(gpu_tier("AMD Radeon RX 6500 XT"), Tier::Low);
        assert_eq!(gpu_tier("AMD Radeon 780M Graphics"), Tier::Low);
        assert_eq!(gpu_tier("Intel(R) Arc(TM) B580 Graphics"), Tier::Entry);
        assert_eq!(gpu_tier("Intel(R) UHD Graphics 770"), Tier::Low);
        assert_eq!(gpu_tier("Some Card"), Tier::Mid);
    }

    #[test]
    fn the_suggestion_follows_the_card_and_the_screen() {
        let r = recommendation(&hw("AMD Radeon RX 7800 XT", 16.0, 2560, 1440, 165));
        assert_eq!(r.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), ["2560x1440", "fsr quality", "60", "full", "series-x", "default", "20", "0.5", "on", "on"]);
        let r = recommendation(&hw("NVIDIA GeForce RTX 4060", 8.0, 1920, 1080, 60));
        assert_eq!(r.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), ["1920x1080", "dlss balanced", "30", "1 level down", "series-s", "default", "default", "off", "0.5", "off", "newest"]);
        // 1.9: DLSS 3.7.20 on RTX 20 and 30 cards, HDR as Windows has it on the main monitor.
        let pick = |r: &[(&str, String)], k: &str| r.iter().find(|x| x.0 == k).map(|x| x.1.clone());
        assert_eq!(pick(&recommendation(&hw("NVIDIA GeForce RTX 3070", 8.0, 1920, 1080, 60)), "dlss_version").as_deref(), Some("3.7.20"));
        assert_eq!(pick(&recommendation(&hw("NVIDIA GeForce RTX 2060", 6.0, 1920, 1080, 60)), "dlss_version").as_deref(), Some("3.7.20"));
        assert_eq!(pick(&recommendation(&hw("AMD Radeon RX 7800 XT", 16.0, 2560, 1440, 165)), "dlss_version"), None);
        // Every pipeline held from the start: turned off where the card has little memory, else
        // as the player has it.
        assert_eq!(pick(&recommendation(&hw("AMD Radeon RX 7600", 8.0, 1920, 1080, 60)), "pipelines_all").as_deref(), Some("off"));
        assert_eq!(pick(&recommendation(&hw("AMD Radeon RX 7800 XT", 16.0, 2560, 1440, 165)), "pipelines_all"), None);
        let mut on = hw("AMD Radeon RX 7800 XT", 16.0, 2560, 1440, 165);
        on.hdr = Some(true);
        assert_eq!(pick(&recommendation(&on), "hdr").as_deref(), Some("on"));
        on.hdr = Some(false);
        assert_eq!(pick(&recommendation(&on), "hdr").as_deref(), Some("off"));
        // The Light distances on cards under 7 GB and on the two lowest tiers.
        assert_eq!(pick(&recommendation_game(&hw("NVIDIA GeForce RTX 2060", 6.0, 1920, 1080, 60)), "grass_lod").as_deref(), Some("0.5"));
        assert_eq!(pick(&recommendation_game(&hw("NVIDIA GeForce RTX 3060", 12.0, 1920, 1080, 60)), "grass_lod").as_deref(), Some("0.5"));
        assert_eq!(pick(&recommendation_game(&hw("NVIDIA GeForce RTX 4070", 12.0, 1920, 1080, 60)), "grass_lod"), None);
        // Never the native size; the part drawn by the card's tier.
        let up = |g: &str, v: f64, w: u32, h: u32| recommendation(&hw(g, v, w, h, 60))[1].1.clone();
        assert_eq!(up("NVIDIA GeForce RTX 3060", 12.0, 1920, 1080), "dlss balanced");
        assert_eq!(up("NVIDIA GeForce RTX 3070", 8.0, 1920, 1080), "dlss quality");
        assert_eq!(up("NVIDIA GeForce RTX 4070 SUPER", 12.0, 2560, 1440), "dlss quality");
        assert_eq!(up("NVIDIA GeForce RTX 4060", 8.0, 2560, 1440), "dlss performance");
        assert_eq!(up("NVIDIA GeForce RTX 4090", 24.0, 3840, 2160), "dlss balanced");
        assert_eq!(up("AMD Radeon RX 6600", 8.0, 1280, 720), "fsr ultra quality");
        assert_eq!(up("NVIDIA GeForce GTX 1660", 6.0, 1920, 1080), "fsr performance");
        // 30 FPS but on the strongest tier with a 60 Hz screen or more.
        let rate = |g: &str, v: f64, hz: u32| recommendation(&hw(g, v, 1920, 1080, hz))[2].1.clone();
        assert_eq!(rate("NVIDIA GeForce RTX 3060", 12.0, 144), "30");
        assert_eq!(rate("NVIDIA GeForce RTX 4080", 16.0, 144), "60");
        assert_eq!(rate("NVIDIA GeForce RTX 4080", 16.0, 50), "30");
        // A 2560x1600 screen gets its own size, and the upscaler of a 1600-line output.
        let r = recommendation(&hw("NVIDIA GeForce RTX 4080", 16.0, 2560, 1600, 60));
        assert_eq!((r[0].1.as_str(), r[1].1.as_str()), ("monitor", "dlss balanced"));
        // 1366x768 is in no list: its own size (1.7.2), a 768-line output.
        let r = recommendation(&hw("Intel Arc", 6.0, 1366, 768, 50));
        assert_eq!(r.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), ["monitor", "fsr balanced", "30", "2 levels down", "series-s", "default", "default", "off", "0.5", "off"]);
        // 2560x1600 (16:10) with an unknown card of 12 GB: the middle tier, Series X, the card's
        // own texture detail, the title's texture upgrades, frame generation left as chosen; the
        // sharpening, and the two texture switches of an AMD card of 12 GB.
        let r = recommendation(&hw("AMD", 12.0, 2560, 1600, 60));
        assert_eq!(r[0].1, "monitor");
        assert_eq!(r[1].1, "fsr performance");
        assert_eq!(r.iter().map(|x| x.1.as_str()).skip(3).collect::<Vec<_>>(), ["full", "series-x", "default", "default", "0.5", "on", "on"]);
    }

    #[test]
    fn numbers_as_n0() {
        assert_eq!(n0(31.6, Lang::En), "32");
        assert_eq!(n0(12288.0, Lang::En), "12,288");
        assert_eq!(n0(12288.0, Lang::Pt), "12.288");
    }
}
