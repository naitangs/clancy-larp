//! What the driver and Windows do about pipelines beside us (`docs/PC_RENDER.md`, "Pipelines before play").
//!
//! NVIDIA's driver and Windows each keep something of every pipeline, in files that belong to the path of the program ([`files`]).
//!
//! Windows' has the finished code of the card ([`Place`]). Nothing else has it: neither what the driver gives us to keep nor a library of Direct3D's. A pipeline
//! that is there takes the driver a thousandth of a second or two; one that is not up to 700, although we have kept what it gave us, and threads of its own
//! compile on behind for a quarter of a second ([`behind`]). So that file is as good as a part of the game, and stays.
//!
//! The driver's own is of no use to us: without it everything goes as fast. It opens it at the first pipeline it has to compile, and reads it whole. With
//! the one of all of the game's pipelines the game stood still for two seconds, and had 3.6 GB less memory from then on. So whoever has had them compiled
//! deletes it ([`forget`]), and what there is of it the driver has to open while the game starts, for a program nobody needs ([`wake`]).
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{CloseHandle, FILETIME};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Memory::{MEM_COMMIT, MEM_MAPPED, MEMORY_BASIC_INFORMATION, VirtualQuery};
use windows::Win32::System::ProcessStatus::K32GetMappedFileNameW;
use windows::Win32::System::Threading::{GetCurrentProcess, GetThreadTimes, OpenThread, THREAD_QUERY_LIMITED_INFORMATION};
use windows::core::Interface;

use crate::d3d::err;

const WAKE: &[u8] = include_bytes!("../../shaders/wake.dxil");
/// Where such files are, below the user's `AppData\Local`.
const FOLDERS: [&str; 5] = [r"NVIDIA\DXCache\", r"D3DSCache\", r"AMD\DxCache\", r"AMD\DxcCache\", r"Intel\ShaderCache\"];

/// Parses `CLANCY_WORKER_STACK_MB` into a stack size in bytes for pipeline compiler threads.
/// Returns `None` when `0` is specified (Rust's default stack), defaults to 64 MiB, and caps at 1024 MiB.
fn worker_stack_bytes(raw: Option<&str>) -> Option<usize> {
    match raw.and_then(|v| v.trim().parse::<usize>().ok()) {
        Some(0) => None,
        Some(mib) => Some(mib.min(1024) << 20),
        None => Some(64 << 20),
    }
}

/// Returns a thread builder sized for D3D12 shader/pipeline compilation.
/// Drivers compile on the calling thread's stack, and the 2 MiB Rust default can overflow
/// on complex shaders. Windows reserves virtual address space without committing unused pages.
pub(super) fn pipeline_worker_builder() -> std::thread::Builder {
    static STACK: OnceLock<Option<usize>> = OnceLock::new();
    let stack = *STACK.get_or_init(|| worker_stack_bytes(std::env::var("CLANCY_WORKER_STACK_MB").ok().as_deref()));
    let builder = std::thread::Builder::new();
    match stack {
        Some(bytes) => builder.stack_size(bytes),
        None => builder,
    }
}

/// Where the PC is set up for developers a program can switch Windows' copy and the driver's own off, and v2026.12.23.01 did. Then nothing keeps the finished
/// code: 12 runs of three PCs took 33 to 72 ms for a pipeline from disk, 8 where Windows had refused it 2 to 6. So they are switched on, in case that lasts;
/// where the PC is not set up so, they are on anyway. What came of it, for the log.
pub(super) fn with_its_own(device: &ID3D12Device) -> &'static str {
    let kinds = D3D12_SHADER_CACHE_KIND_FLAG_IMPLICIT_D3D_CACHE_FOR_DRIVER | D3D12_SHADER_CACHE_KIND_FLAG_IMPLICIT_DRIVER_MANAGED;
    // SAFETY: a plain call.
    match device.cast::<ID3D12Device9>().and_then(|d| unsafe { d.ShaderCacheControl(kinds, D3D12_SHADER_CACHE_CONTROL_FLAG_ENABLE) }) {
        Ok(()) => "is switched on",
        Err(_) => "stays on",
    }
}

/// Tells the driver that nothing it has found out about the programs while they ran is of use any more. By that it compiles some of them again, on two
/// threads of its own beside the game, and puts them into Windows' file: `CLANCY_NATIVE_RENDER_LEARN=0` says it every second, to see what the learning is
/// worth and what it costs. (Not to do such a thing at all it can only be told where the PC is set up for developers.)
pub(super) fn learnt_nothing(device: &ID3D12Device) -> Result<(), String> {
    let device = device.cast::<ID3D12Device6>().map_err(err("a device that learns"))?;
    // SAFETY: a plain call; there is nothing to signal.
    unsafe { device.SetBackgroundProcessingMode(D3D12_BACKGROUND_PROCESSING_MODE_ALLOWED, D3D12_MEASUREMENTS_ACTION_DISCARD_PREVIOUS, None, None) }
        .map_err(err("what the driver learnt"))
}

/// A number no start had before, as far as anybody can tell.
fn now() -> u32 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| (d.as_nanos() / 100) as u32)
}

/// Has the driver compile something it never saw, and says how long that took.
pub(super) fn wake(device: &ID3D12Device) -> Result<Duration, String> {
    compile(device, now())
}

/// A small program under a root signature with `number` in it: that makes it another one to the driver.
fn compile(device: &ID3D12Device, number: u32) -> Result<Duration, String> {
    let range = |kind| D3D12_DESCRIPTOR_RANGE1 { RangeType: kind, NumDescriptors: 1, ..Default::default() };
    let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV)];
    let table = |of: &D3D12_DESCRIPTOR_RANGE1| D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
        Anonymous: D3D12_ROOT_PARAMETER1_0 { DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 { NumDescriptorRanges: 1, pDescriptorRanges: of } },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let unused = D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            // (The highest spaces are Windows' own.)
            Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 1, RegisterSpace: number & 0x7fff_ffff, Num32BitValues: 1 },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let parameters = [table(&ranges[0]), table(&ranges[1]), unused];
    let sampler = D3D12_STATIC_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
        MaxLOD: f32::MAX,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        ..Default::default()
    };
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: parameters.len() as u32,
                pParameters: parameters.as_ptr(),
                NumStaticSamplers: 1,
                pStaticSamplers: &sampler,
                Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
            },
        },
    };
    // SAFETY: descriptions that live for the calls; a program of ours.
    unsafe {
        let mut blob = None;
        D3D12SerializeVersionedRootSignature(&desc, &mut blob, None).map_err(err("a root signature to wake the driver with"))?;
        let blob = blob.ok_or("no root signature")?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        let signature: ID3D12RootSignature = device.CreateRootSignature(0, bytes).map_err(err("a root signature to wake the driver with"))?;
        let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(signature)),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: WAKE.as_ptr().cast(), BytecodeLength: WAKE.len() },
            ..Default::default()
        };
        let began = Instant::now();
        let made = device.CreateComputePipelineState::<ID3D12PipelineState>(&desc);
        let took = began.elapsed();
        std::mem::ManuallyDrop::drop(&mut desc.pRootSignature);
        made.map(|_| took).map_err(err("a pipeline to wake the driver with"))
    }
}

/// The part of a file's name below `AppData\Local`, if it is one of those the driver or Windows keep shaders in.
fn of_shaders(file: &str) -> Option<&str> {
    const LOCAL: &str = r"\AppData\Local\";
    let name = &file[file.find(LOCAL)? + LOCAL.len()..];
    FOLDERS.iter().any(|f| name.starts_with(f)).then_some(name)
}

/// The files the driver and Windows keep this process' shaders in, as far as they are open now, below the user's `AppData\Local`.
pub(super) fn files() -> Vec<String> {
    let mut all = BTreeSet::new();
    let mut at = 0usize;
    loop {
        let mut of = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: a plain question about addresses of this process.
        if unsafe { VirtualQuery(Some(at as *const c_void), &mut of, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
            break;
        }
        if of.State == MEM_COMMIT && of.Type == MEM_MAPPED && of.BaseAddress == of.AllocationBase {
            let mut name = [0u16; 520];
            // SAFETY: as above; the name is cut to the room there is.
            let len = unsafe { K32GetMappedFileNameW(GetCurrentProcess(), of.BaseAddress, &mut name) } as usize;
            let name = String::from_utf16_lossy(&name[..len.min(name.len())]);
            all.extend(of_shaders(&name).map(str::to_owned));
        }
        let end = of.BaseAddress as usize + of.RegionSize;
        if end <= at {
            break;
        }
        at = end;
    }
    all.into_iter().collect()
}

const WINDOWS: &str = r"D3DSCache\";

fn number(n: &str) -> bool {
    (1..=16).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_hexdigit())
}

fn local() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

/// Where Windows keeps the finished code of a program's pipelines: the file of a folder that is named after the card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Place {
    /// The folder's name.
    pub name: String,
    /// When the file was made. (Another one is made when somebody deletes it.)
    pub made: u64,
    /// How long it was when somebody looked. (It only grows.)
    pub bytes: u64,
}

impl Place {
    /// The one among a program's files, `names` as [`files`] said them there. (Only the smallest of the folder's files is seen in the process.)
    pub(super) fn among(names: &[String]) -> Option<Place> {
        Self::among_in(&local()?, names)
    }

    fn among_in(local: &Path, names: &[String]) -> Option<Place> {
        let folder = names.iter().find_map(|name| name.strip_prefix(WINDOWS)?.split_once('\\')?.0.into()).filter(|name: &&str| number(name))?;
        Self::now(local, folder)
    }

    fn now(local: &Path, folder: &str) -> Option<Place> {
        let all = std::fs::read_dir(local.join(WINDOWS).join(folder)).ok()?.flatten().map(|file| file.path());
        // (There is one more for Direct3D's own. Both begin with the same length.)
        let of_card = |path: &PathBuf| path.extension().is_some_and(|e| e == "dxcache") && path.to_string_lossy().contains("_VEN_");
        let file = all.filter(of_card).filter_map(|path| std::fs::metadata(path).ok()).max_by_key(std::fs::Metadata::len)?;
        Some(Place { name: folder.to_owned(), made: file.creation_time(), bytes: file.len() })
    }

    /// It is there still, with all that was in it.
    pub(super) fn is_there(&self) -> bool {
        local().is_some_and(|local| self.is_in(&local))
    }

    fn is_in(&self, local: &Path) -> bool {
        number(&self.name) && Self::now(local, &self.name).is_some_and(|now| now.made == self.made && now.bytes > 0)
    }
}

/// The time the threads of this process took that the driver compiles on with behind everybody.
pub(super) fn behind() -> Duration {
    let of = |id| {
        // SAFETY: a handle for the one question, closed behind it.
        unsafe {
            let thread = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, id).ok()?;
            let [mut made, mut gone, mut kernel, mut user] = [FILETIME::default(); 4];
            let asked = GetThreadTimes(thread, &mut made, &mut gone, &mut kernel, &mut user);
            let _ = CloseHandle(thread);
            asked.ok()?;
            let hundreds = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
            Some(Duration::from_nanos((hundreds(kernel) + hundreds(user)) * 100))
        }
    };
    clancy_native_loader::Thread::others().iter().filter(|t| t.name().starts_with("D3D Background")).filter_map(|t| of(t.id())).sum()
}

/// Thousandths of a millisecond a second, by the last two looks.
static LATELY: AtomicU64 = AtomicU64::new(0);

/// Looks at how much those threads do. `last`: what the last look left. (It asks Windows for every thread of the process: not in a frame's way.)
pub(super) fn look(last: &mut Option<(Instant, Duration)>) {
    let now = (Instant::now(), behind());
    if let Some((when, was)) = last.replace(now) {
        // (One of them may have ended, and its time with it.)
        LATELY.store((now.1.saturating_sub(was).as_secs_f64() / (now.0 - when).as_secs_f64().max(0.001) * 1e6) as u64, Relaxed);
    }
}

/// How many milliseconds they worked in a second.
pub(super) fn lately() -> f64 {
    LATELY.load(Relaxed) as f64 / 1000.0
}

/// Waits until those threads have nothing more to do. `look` gets the time they have taken, again and again, and says whether to go on waiting.
pub(super) fn quiet(look: &mut dyn FnMut(Duration) -> bool) {
    /// What they do in this time is nothing, if it comes to no more than that.
    const LOOKS: Duration = Duration::from_millis(100);
    const NOTHING: Duration = Duration::from_millis(2);
    /// They are done when they did nothing for so long.
    const DONE: Duration = Duration::from_secs(3);
    let mut last = (behind(), Instant::now());
    while last.1.elapsed() < DONE && look(last.0) {
        std::thread::sleep(LOOKS);
        let now = behind();
        if now > last.0 + NOTHING {
            last = (now, Instant::now());
        }
    }
}

/// What belongs to one program among the driver's own files. (Of the other makers' nobody has looked at that yet.)
fn of_program(name: &str) -> Option<&str> {
    name.strip_prefix(r"NVIDIA\DXCache\")?.strip_suffix(".nvph").is_some_and(number).then_some(name)
}

/// Deletes what the driver kept by itself for a program that compiled everything and has ended: `names` as [`files`] said them there. How many
/// bytes that were.
pub(super) fn forget(names: &[String]) -> u64 {
    local().map_or(0, |local| forget_in(&local, names))
}

fn forget_in(local: &Path, names: &[String]) -> u64 {
    let all: BTreeSet<PathBuf> = names.iter().filter_map(|name| of_program(name)).map(|name| local.join(name)).collect();
    let mut bytes = 0;
    for path in all {
        let had = std::fs::metadata(&path).map_or(0, |m| m.len());
        match std::fs::remove_file(&path) {
            Ok(()) => bytes += had,
            Err(why) => tracing::info!("{}: {why}; it stays", path.display()),
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::testgpu::Gpu;

    #[test]
    fn what_the_driver_kept_for_one_program_goes_and_nothing_else() {
        let local = crate::render::compiled::tests::folder("forget");
        let file = |name: &str| {
            let path = local.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, [7; 100]).unwrap();
        };
        let ours = [r"NVIDIA\DXCache\0002a91ab3aa6b95.nvph", r"NVIDIA\DXCache\7c2aa91a6a9d96db.nvph"];
        let others = [
            r"D3DSCache\c20a976f3ebf293a\6F75932F-7DFC.dxcache-shm",
            r"NVIDIA\DXCache\7c2aa91ab3aa6b95.nvph",
            r"NVIDIA\DXCache\settings.txt",
            r"D3DSCache\61e0fc577efe3f6\A.dxcache",
            r"D3DSCache\loose.txt",
            r"AMD\DxCache\1234.bin",
            r"Else\1234\5.bin",
        ];
        ours.iter().chain(&others).for_each(|f| file(f));
        let mut names: Vec<String> = ours.iter().chain(&others[..1]).map(|n| (*n).to_owned()).collect();
        // (Names that nobody says, and that nothing may come of.)
        names.extend([r"NVIDIA\DXCache\settings.txt", r"NVIDIA\DXCache\..\..\Else\1234", r"D3DSCache\loose.txt", r"D3DSCache\..\Else", ""].map(str::to_owned));
        names.extend([others[5].to_owned(), others[6].to_owned(), r"D3DSCache\ffff\gone.bin".to_owned()]);
        assert_eq!(forget_in(&local, &names), 200);
        assert!(ours.iter().all(|name| !local.join(name).exists()));
        for name in others {
            assert!(local.join(name).exists(), "{name}");
        }
        let _ = std::fs::remove_dir_all(&local);
    }

    #[test]
    fn what_the_driver_learnt_may_be_thrown_away() {
        let Some(gpu) = Gpu::get() else { return };
        // (Without Windows' developer mode. To keep it from learning at all would take that.)
        assert_eq!(learnt_nothing(&gpu.device), Ok(()));
    }

    #[test]
    fn windows_file_is_the_same_until_somebody_deletes_it() {
        let local = crate::render::compiled::tests::folder("place");
        let folder = local.join(r"D3DSCache\5b2c7ac7e4c6900b");
        std::fs::create_dir_all(&folder).unwrap();
        let file = |name: &str, bytes: usize| std::fs::write(folder.join(name), vec![1; bytes]).unwrap();
        let names = [r"NVIDIA\DXCache\0002a91a6a9d96db.nvph", r"D3DSCache\5b2c7ac7e4c6900b\6F75_VEN_10DE&DEV_2F04.dxcache-shm"].map(str::to_owned);
        assert_eq!(Place::among_in(&local, &names), None, "nothing is in it");
        file("F4EB.dxcache", 4000);
        assert_eq!(Place::among_in(&local, &names), None, "the other one");
        file("6F75_VEN_10DE&DEV_2F04.dxcache", 1000);
        file("6F75_VEN_10DE&DEV_2F04.dxcache-wal", 5000);
        let place = Place::among_in(&local, &names).unwrap();
        assert_eq!((&*place.name, place.bytes), ("5b2c7ac7e4c6900b", 1000));
        assert!(place.is_in(&local));
        file("6F75_VEN_10DE&DEV_2F04.dxcache", 1200);
        assert!(place.is_in(&local), "it grew");
        file("6F75_VEN_10DE&DEV_2F04.dxcache", 900);
        assert!(place.is_in(&local), "compacted in place with same creation time");
        file("6F75_VEN_10DE&DEV_2F04.dxcache", 0);
        assert!(!place.is_in(&local), "truncated empty file is invalid");
        file("6F75_VEN_10DE&DEV_2F04.dxcache", 900);
        // (Made anew, Windows gives it the time of the one before if that is only just gone.)
        let other = Place { made: place.made - 1, bytes: 900, ..place.clone() };
        assert!(!other.is_in(&local) && Place { bytes: 900, ..place.clone() }.is_in(&local));
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(!place.is_in(&local));
        // (Names nobody says, which nothing may come of.)
        for name in [r"D3DSCache\..\Else", r"D3DSCache\loose.txt", ""] {
            assert_eq!(Place::among_in(&local, &[name.to_owned()]), None);
        }
        assert!(!Place { name: "..".into(), made: 0, bytes: 0 }.is_in(&local));
        let _ = std::fs::remove_dir_all(&local);
    }

    #[test]
    fn pipeline_worker_threads_use_large_stack() {
        assert_eq!(
            [None, Some("invalid"), Some("0"), Some(" 8 "), Some("4096")].map(worker_stack_bytes),
            [Some(64 << 20), Some(64 << 20), None, Some(8 << 20), Some(1 << 30)]
        );
        let stack_span = || {
            let (mut low, mut high) = (0usize, 0usize);
            // SAFETY: queries the calling thread's stack range into two valid stack variables.
            unsafe { windows::Win32::System::Threading::GetCurrentThreadStackLimits(&mut low, &mut high) };
            high - low
        };
        let actual = pipeline_worker_builder().spawn(stack_span).unwrap().join().unwrap();
        assert!(actual >= 64 << 20, "expected >= 64 MiB stack, got {actual:#x}");
    }

    #[test]
    fn only_files_of_shaders_are_named() {
        let at = |rest: &str| format!(r"\Device\HarddiskVolume3\Users\Somebody\AppData\Local\{rest}");
        assert_eq!(of_shaders(&at(r"NVIDIA\DXCache\0002a91ab9e2d87c.nvph")), Some(r"NVIDIA\DXCache\0002a91ab9e2d87c.nvph"));
        assert_eq!(of_shaders(&at(r"D3DSCache\61e0fc577efe3f6\A.dxcache-shm")), Some(r"D3DSCache\61e0fc577efe3f6\A.dxcache-shm"));
        for other in [at(r"NVIDIA\Other\a.bin"), at("game.pack"), r"\Device\HarddiskVolume2\NVIDIA\DXCache\a.nvph".to_owned(), String::new()] {
            assert_eq!(of_shaders(&other), None, "{other}");
        }
    }

    /// A new number is new to the driver; a known one is not compiled again.
    #[test]
    fn the_driver_compiles_what_it_is_woken_with() {
        let Some(gpu) = Gpu::get() else { return };
        let first = wake(&gpu.device).expect("a pipeline");
        let number = now();
        let took = [number, number, number, number ^ 1, number ^ 2].map(|n| compile(&gpu.device, n).expect("a pipeline").as_secs_f64() * 1000.0);
        println!("woken in {:.1} ms; then a new number, twice the same, two new: {took:.2?} ms", first.as_secs_f64() * 1000.0);
        println!("kept in {:?}: {:?}", files(), Place::among(&files()));
        let mut looks = 0;
        quiet(&mut |_| {
            looks += 1;
            true
        });
        println!("its own threads took {:?} until now; {looks} looks", behind());
        assert!(looks > 5);
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }
}
