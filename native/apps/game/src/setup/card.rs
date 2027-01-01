//! Whether a card of this PC can draw what the native program asks of it, before anything is made for it: the same questions as the program's own
//! (`clancy_native_pc`'s `render/card.rs`), asked in a process of its own (`clancy-native card`), so that a driver that fails here ends
//! nobody else.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use clancy_native_pack::Card;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

const CAN: &str = "card: ";
const CANNOT: &str = "no card: ";
/// What it says on the way, for a crash before the answer: the card it asks now, a card that cannot do all of it, and where it crashed.
const ASKS: &str = "asks: ";
const REFUSED: &str = "refused: ";
const FAULT: &str = "fault: ";
/// In the answer, of a card without memory the processor writes in place: the native program copies what the processor writes to it, which is slower.
const BY_COPIES: &str = ", without Resizable BAR";
/// It takes a second at most, but on a busy PC, or while a virus scanner looks at a new program, it took more than 30.
const PATIENCE: Duration = Duration::from_secs(120);

/// Why no card was named.
pub enum Why {
    /// No card of this PC can do it: what each lacks.
    Lacks(String),
    /// It could not be asked.
    Silent(String),
}

/// The card the native program would take, with its driver's version.
///
/// Once more where it could not be asked: the driver's first answer after an update or a new card has failed where the second one came.
pub fn ask() -> Result<String, Why> {
    match once() {
        Err(Why::Silent(why)) => {
            println!("{why}; it is asked once more");
            once()
        }
        said => said,
    }
}

fn once() -> Result<String, Why> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let silent = |e: std::io::Error| Why::Silent(format!("asking the graphics card: {e}"));
    let mut other = Command::new(std::env::current_exe().map_err(silent)?);
    other.arg("card").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW);
    let mut other = other.spawn().map_err(silent)?;
    let began = Instant::now();
    let ended = loop {
        if let Some(ended) = other.try_wait().map_err(silent)? {
            break ended;
        }
        if began.elapsed() > PATIENCE {
            let _ = other.kill();
            let _ = other.wait();
            return Err(Why::Silent(format!("the graphics card did not say what it can do within {} s", PATIENCE.as_secs())));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut said = String::new();
    if let Some(mut out) = other.stdout.take() {
        out.read_to_string(&mut said).map_err(silent)?;
    }
    read(&said).unwrap_or_else(|| Err(Why::Silent(format!("the graphics card could not be asked ({ended}){}", until(&said)))))
}

/// How far it came without an answer: the card that was being asked, the file it crashed in, and what the cards before that lack.
fn until(said: &str) -> String {
    let all = |what: &str| said.lines().filter_map(|line| line.strip_prefix(what)).map(str::trim).collect::<Vec<_>>();
    let (asked, refused, fault) = (all(ASKS), all(REFUSED), all(FAULT));
    let mut far = String::new();
    if asked.len() > refused.len() {
        far += &format!(": {}", asked[asked.len() - 1]);
    }
    if let Some(fault) = fault.first() {
        far += &format!(", in {fault}");
    }
    if !refused.is_empty() {
        far += &format!(" ({})", refused.join("; "));
    }
    far
}

/// Has the place of a crash in this process said ([`FAULT`]): most often it is the driver's, or another program's file beside this one.
pub fn say_where_it_crashes() {
    use windows_sys::Win32::System::Diagnostics::Debug::{EXCEPTION_POINTERS, SetUnhandledExceptionFilter};
    unsafe extern "system" fn crashed(all: *const EXCEPTION_POINTERS) -> i32 {
        // SAFETY: Windows' own description of the crash.
        let at = unsafe { (*(*all).ExceptionRecord).ExceptionAddress } as usize;
        println!("{FAULT}{}", clancy_native_loader::locate(at));
        // (Windows writes it down as it does any other.)
        0
    }
    // SAFETY: a function that is always there.
    unsafe { SetUnhandledExceptionFilter(Some(crashed)) };
}

/// What the answer ends with: the kind of card its programs are made for (`Card`).
const KIND: &str = ", programs for ";

/// The kind of card in what [`ask`] says.
pub fn kind(card: &str) -> &str {
    card.rsplit_once(KIND).map_or("", |c| c.1)
}

/// The kind of a card, by its maker's number and its own and the most lanes of a wave it runs, as Clancy tells its converter.
fn kind_of(maker: u32, number: u32, device: &ID3D12Device, rays: bool) -> Card {
    let mut waves = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
    // SAFETY: a structure of the size the query writes. Where the device does not know it, it stays at nought.
    let known = unsafe { device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS1, (&raw mut waves).cast(), size_of_val(&waves) as u32) }.is_ok();
    let mut third = D3D12_FEATURE_DATA_D3D12_OPTIONS3::default();
    // SAFETY: the same.
    let said = unsafe { device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS3, (&raw mut third).cast(), size_of_val(&third) as u32) }.is_ok();
    // (`CLANCY_NATIVE_BARYCENTRICS=0`: the programs for a card without any, to see on another what they draw.)
    let left_out = std::env::var("CLANCY_NATIVE_BARYCENTRICS").is_ok_and(|v| v.trim() == "0");
    let barycentrics = said && third.BarycentricsSupported.as_bool() && !left_out;
    let amd = maker == 0x1002;
    Card { nvidia: maker == 0x10de, amd, rdna2: amd && clancy_native_pack::is_rdna2(number), rdna3: amd && clancy_native_pack::is_rdna3(number), lanes: if known { waves.WaveLaneCountMax } else { 32 }, rays, barycentrics }
}

fn read(said: &str) -> Option<Result<String, Why>> {
    said.lines().find_map(|line| {
        let can = line.strip_prefix(CAN).map(|card| Ok(card.trim().to_owned()));
        can.or_else(|| line.strip_prefix(CANNOT).map(|why| Err(Why::Lacks(why.trim().to_owned()))))
    })
}

/// Libraries of Windows' that mods, unlockers of frame generation and upscalers bring under the same name, to be loaded in their place.
const OFTEN_REPLACED: [&str; 12] = [
    "winmm.dll", "version.dll", "dxgi.dll", "d3d12.dll", "d3d11.dll", "dbghelp.dll", "winhttp.dll", "wininet.dll", "dinput8.dll", "dsound.dll", "xinput1_4.dll",
    "nvapi64.dll",
];

/// Takes Windows' own of [`OFTEN_REPLACED`] before anybody asks for one by its name. A driver does while it is asked here, and may let go of it again:
/// another program's beside this one would be taken for it, and go while a thread of its own still runs in it, or change what the card says. This
/// process has no use for those; the game's gets them as before. 
pub fn windows_own_libraries() {
    use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    for name in OFTEN_REPLACED {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: a name that ends in nought; Windows' own libraries, which stay until the process ends. (One that is not there: nothing happens.)
        unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    }
}

/// The answer, as the line [`ask`] reads.
pub fn look() -> String {
    match find() {
        Ok(card) => format!("{CAN}{card}"),
        Err(why) => format!("{CANNOT}{why}"),
    }
}

#[derive(Clone, Copy, Default)]
struct Can {
    model: i32,
    binding: i32,
    tiles: i32,
    mesh: i32,
    rays: i32,
    barriers: bool,
    in_place: bool,
}

impl Can {
    fn of(device: &ID3D12Device) -> Can {
        /// Noughts where the device does not know the group.
        ///
        /// # Safety
        /// `T` is the structure for `group`.
        unsafe fn asked<T: Default>(device: &ID3D12Device, group: D3D12_FEATURE, mut said: T) -> T {
            // SAFETY: the caller's: a structure of the size the query writes.
            let known = unsafe { device.CheckFeatureSupport(group, (&raw mut said).cast(), size_of::<T>() as u32) }.is_ok();
            if known { said } else { T::default() }
        }
        // SAFETY: plain queries, each with the structure it is for.
        unsafe {
            let model = D3D12_FEATURE_DATA_SHADER_MODEL { HighestShaderModel: D3D_SHADER_MODEL_6_6 };
            let plain = asked(device, D3D12_FEATURE_D3D12_OPTIONS, D3D12_FEATURE_DATA_D3D12_OPTIONS::default());
            Can {
                model: asked(device, D3D12_FEATURE_SHADER_MODEL, model).HighestShaderModel.0,
                binding: plain.ResourceBindingTier.0,
                tiles: plain.TiledResourcesTier.0,
                mesh: asked(device, D3D12_FEATURE_D3D12_OPTIONS7, D3D12_FEATURE_DATA_D3D12_OPTIONS7::default()).MeshShaderTier.0,
                rays: asked(device, D3D12_FEATURE_D3D12_OPTIONS5, D3D12_FEATURE_DATA_D3D12_OPTIONS5::default()).RaytracingTier.0,
                barriers: asked(device, D3D12_FEATURE_D3D12_OPTIONS12, D3D12_FEATURE_DATA_D3D12_OPTIONS12::default()).EnhancedBarriersSupported.as_bool(),
                in_place: asked(device, D3D12_FEATURE_D3D12_OPTIONS16, D3D12_FEATURE_DATA_D3D12_OPTIONS16::default()).GPUUploadHeapSupported.as_bool(),
            }
        }
    }

    /// It traces rays out of ordinary programs. Else the native program runs with ray tracing off.
    fn traces(self) -> bool {
        self.rays >= D3D12_RAYTRACING_TIER_1_1.0
    }

    fn lacks(self) -> Vec<&'static str> {
        [
            (self.model >= D3D_SHADER_MODEL_6_6.0, "shader model 6.6"),
            (self.binding >= D3D12_RESOURCE_BINDING_TIER_3.0, "resource binding tier 3"),
            (self.tiles >= D3D12_TILED_RESOURCES_TIER_2.0, "tiled resources tier 2"),
            (self.mesh >= D3D12_MESH_SHADER_TIER_1.0, "mesh shaders"),
            (self.barriers, "enhanced barriers"),
        ]
        .into_iter()
        .filter_map(|(can, what)| (!can).then_some(what))
        .collect()
    }
}

/// Which Direct3D runtime this process has, once there is a device: the one Clancy carries, or Windows' own.
fn runtime() -> String {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
    const NAME: &[u16] = &[b'D' as u16, b'3' as u16, b'D' as u16, b'1' as u16, b'2' as u16, b'C' as u16, b'o' as u16, b'r' as u16, b'e' as u16, 0];
    let mut path = [0u16; 1024];
    // SAFETY: a name that ends in nought, and room of the size it is told.
    let long = unsafe {
        let core = GetModuleHandleW(NAME.as_ptr());
        if core.is_null() { 0 } else { GetModuleFileNameW(core, path.as_mut_ptr(), path.len() as u32) }
    };
    if long == 0 {
        return "Direct3D runtime not known".into();
    }
    let file = std::path::PathBuf::from(std::ffi::OsString::from_wide(&path[..long as usize]));
    let own = std::env::current_exe().ok().and_then(|exe| Some(file.starts_with(exe.parent()?)));
    if own == Some(true) { "our Direct3D runtime".into() } else { "Windows' own Direct3D runtime".into() }
}

/// The first card that can do all of it, in the order the native program looks at them.
fn find() -> Result<String, String> {
    let mut refused = Vec::new();
    // SAFETY: plain creations and queries.
    unsafe {
        let factory: IDXGIFactory6 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).map_err(|e| format!("Windows lists no graphics cards: {e}"))?;
        let all = (0..).map_while(|i| factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(i, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE).ok());
        for card in all {
            let Ok(said) = card.GetDesc1() else { continue };
            if said.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let name = String::from_utf16_lossy(&said.Description).trim_end_matches('\0').trim().to_owned();
            println!("{ASKS}{name}");
            let mut device: Option<ID3D12Device> = None;
            let made = D3D12CreateDevice(&card, D3D_FEATURE_LEVEL_12_0, &mut device);
            let Some(device) = made.ok().and(device) else {
                refused.push(format!("{name} makes no Direct3D 12 device"));
                println!("{REFUSED}{name} makes no Direct3D 12 device");
                continue;
            };
            let can = Can::of(&device);
            let lacks = can.lacks();
            let driver = card.CheckInterfaceSupport(&IDXGIDevice::IID).unwrap_or(0) as u64;
            let version: Vec<_> = (0..4).rev().map(|i| (driver >> (16 * i) & 0xffff).to_string()).collect();
            if lacks.is_empty() {
                let how = if can.in_place { "" } else { BY_COPIES };
                return Ok(format!("{name}, driver {}{how}{KIND}{}", version.join("."), kind_of(said.VendorId, said.DeviceId, &device, can.traces())));
            }
            // (With the driver's version and Direct3D's: either may lack what the card can do.)
            let why = format!("{name}, driver {}, {}, lacks {}", version.join("."), runtime(), lacks.join(", "));
            println!("{REFUSED}{why}");
            refused.push(why);
        }
    }
    Err(if refused.is_empty() { "this PC has no graphics card".into() } else { refused.join("; ") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_is_told_all_it_lacks() {
        assert_eq!(Can::default().lacks().len(), 5);
        let enough = Can { model: 0x66, binding: 3, tiles: 2, mesh: 10, rays: 11, barriers: true, in_place: true };
        assert!(enough.lacks().is_empty());
        assert_eq!(Can { mesh: 0, ..enough }.lacks(), ["mesh shaders"]);
        // (With ray tracing off.)
        let without = [Can { rays: 10, ..enough }, Can { rays: 0, ..enough }];
        assert!(enough.traces() && without.iter().all(|c| c.lacks().is_empty() && !c.traces()));
        assert_eq!(Can { model: 0x65, barriers: false, ..enough }.lacks().len(), 2);
        assert!(Can { in_place: false, ..enough }.lacks().is_empty(), "what the processor writes goes by copies there");
    }

    #[test]
    fn the_answer_comes_through_among_other_lines() {
        assert!(matches!(read("D3D12 runtime: x\ncard: Card 1, driver 32.0\r\n"), Some(Ok(card)) if card == "Card 1, driver 32.0"));
        assert!(matches!(read("no card: Card 1 lacks mesh shaders\n"), Some(Err(Why::Lacks(why))) if why == "Card 1 lacks mesh shaders"));
        assert!(read("").is_none());
        assert_eq!((kind("Card 1, driver 32.0, programs for amd-64-rdna2"), kind("Card 1")), ("amd-64-rdna2", ""));
        // (Whatever this PC has: an answer, not a crash.)
        assert!(read(&look()).is_some());
    }

    #[test]
    fn a_library_asked_for_by_name_is_windows_own() {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
        windows_own_libraries();
        let there = OFTEN_REPLACED.iter().filter(|name| {
            let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
            let mut path = [0u16; 512];
            // SAFETY: a name that ends in nought; the library stays, and the buffer has as many units as is said.
            let len = unsafe {
                let module = GetModuleHandleW(wide.as_ptr());
                if module.is_null() { 0 } else { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) }
            };
            let path = String::from_utf16_lossy(&path[..len as usize]).to_ascii_lowercase();
            assert!(len == 0 || path.ends_with(&format!(r"\system32\{name}")), "{path}");
            len > 0
        });
        // (NVIDIA's is not on every PC.)
        assert!(there.count() + 1 >= OFTEN_REPLACED.len());
    }

    #[test]
    fn a_crash_says_which_card_was_asked_and_in_which_file() {
        assert_eq!(until("asks: Card 1\r\nrefused: Card 1 lacks mesh shaders\r\nasks: Card 2\r\nfault: driver.dll+0x12\r\n"), ": Card 2, in driver.dll+0x12 (Card 1 lacks mesh shaders)");
        assert_eq!(until("asks: Card 1\nfault: driver.dll+0x12\n"), ": Card 1, in driver.dll+0x12");
        assert_eq!([until("fault: beside.dll+0x12\n"), until("")], [", in beside.dll+0x12", ""]);
        // The same in a process that does crash.
        let said = Command::new(std::env::current_exe().unwrap()).args(["--exact", "setup::card::tests::stands_in_for_a_driver_that_crashes", "--nocapture"]).env("CLANCY_TEST_CRASHES", "1").output().unwrap();
        let text = String::from_utf8_lossy(&said.stdout);
        let fault = text.lines().find_map(|line| line.split_once(FAULT)).unwrap_or_else(|| panic!("{text}")).1;
        assert!(!said.status.success() && fault.starts_with("clancy") && fault.contains(".exe+0x"), "{fault}");
    }

    #[test]
    fn stands_in_for_a_driver_that_crashes() {
        if std::env::var_os("CLANCY_TEST_CRASHES").is_none() {
            return;
        }
        say_where_it_crashes();
        // SAFETY: none, on purpose.
        unsafe { std::ptr::without_provenance::<u32>(16).read_volatile() };
    }
}
