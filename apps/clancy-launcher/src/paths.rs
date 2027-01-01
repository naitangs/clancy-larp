//! Where things are (the launcher's folder, the layer, the game), and the small system services
//! the launcher uses: whether the game runs, opening a folder or a page, message boxes, the
//! folder picker, local times.

use std::path::{Path, PathBuf};

pub const REPO_URL: &str = "https://github.com/naitangs/clancy-larp";
/// Where a player in Brazil can support the project: a PIX donation page on LivePix.
pub const DONATE_URL: &str = "https://livepix.gg/ka1qux";
/// Where a player in any other country can support the project: the Ko-fi page (card or PayPal).
pub const KOFI_URL: &str = "https://ko-fi.com/ka1qux";
/// Clancy's Discord server (1.9): a permanent invite.
/// The author on X, named under the logo.
pub const AUTHOR: &str = "@middwestindigo";
pub const AUTHOR_URL: &str = "https://x.com/middwestindigo";
pub const DISCORD_URL: &str = "https://discord.gg/CTUvmvEMRu";
/// The invite offered with the test builds' switch: a permanent one to the channel that says how to join the testers.
pub const TESTERS_URL: &str = "https://discord.gg/Yr6R8fTexC";
/// The same donation as a PIX "copy and paste" code (a random key; any amount), for a bank app.
pub const PIX_CODE: &str = "00020101021126580014br.gov.bcb.pix0136a608181f-dd05-4d02-aa97-12161256f2175204000053039865802BR5920KAIQUE C DE OLIVEIRA6009SAO PAULO62070503***6304FE77";
pub const RELEASE_LATEST: &str = "https://github.com/naitangs/clancy-larp/releases/latest";
pub const RELEASE_API: &str = "https://api.github.com/repos/naitangs/clancy-larp/releases/latest";
/// The last 30 releases and pre-releases (the test channel).
pub const RELEASES_API: &str = "https://api.github.com/repos/naitangs/clancy-larp/releases?per_page=30";
pub const RELEASE_DOWNLOAD: &str = "https://github.com/naitangs/clancy-larp/releases/download";
pub const AGILITY_PAGE: &str = "https://www.nuget.org/packages/Microsoft.Direct3D.D3D12/1.620.2";
pub const FSR_PAGE: &str = "https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/tree/main/Kits/FidelityFX/signedbin";
pub const DLSS_PAGE: &str = "https://github.com/NVIDIA/DLSS";
pub const STREAMLINE_PAGE: &str = "https://github.com/NVIDIA-RTX/Streamline/releases/tag/v2.14.16";
pub const SDL_PAGE: &str = "https://github.com/libsdl-org/SDL/releases/tag/release-3.4.22";
pub const XESS_PAGE: &str = "https://github.com/intel/xess/releases/tag/v3.0.2";
pub const GAME_EXE: &str = "game_scarlett_master.exe";
/// The launcher's own file name in a packaged folder (not `clancy.exe`: a process of that name
/// is the game to [`game_processes_of`]).
pub const LAUNCHER_EXE: &str = "Clancy Launcher.exe";
/// Upstream Clancy release version this Clancy N. build is based on.
pub const BASE_VERSION: &str = "3.1.18";

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn wide_path(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// The layer: `clancy.exe`, the folder its DLLs go to (`bin`), the replacement shaders of a
/// build tree, and the folder of its data, cache and logs.
#[derive(Clone, Debug)]
pub struct Layer {
    pub exe: PathBuf,
    pub bin: PathBuf,
    pub replace: Option<PathBuf>,
    pub home: PathBuf,
    /// The title's data folder (saves, its settings, crashes): `data` in [`Self::home`], or the one
    /// chosen in the launcher ([`data_dir`], [`Root::with_data`]).
    pub data: PathBuf,
}

/// The launcher's folder and what is found from it.
#[derive(Clone, Debug)]
pub struct Root {
    pub dir: PathBuf,
    pub layer: Option<Layer>,
    /// A release folder (`bin\clancy.exe` beside the launcher): updates are offered.
    pub packaged: bool,
    pub version: String,
}

impl Root {
    pub fn find() -> Root {
        let dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)).unwrap_or_else(|| PathBuf::from("."));
        Root::at(&dir)
    }

    pub fn at(dir: &Path) -> Root {
        let packaged_exe = dir.join("bin").join("clancy.exe");
        let (layer, packaged) = if packaged_exe.is_file() {
            (Some(Layer { exe: packaged_exe, bin: dir.join("bin"), replace: None, home: dir.to_path_buf(), data: dir.join("data") }), true)
        } else if dir.join("clancy.exe").is_file() {
            // A build tree: the launcher beside clancy.exe in target\release.
            let target = dir.parent().unwrap_or(dir);
            let replace = target.join("shader-replace");
            (
                Some(Layer {
                    exe: dir.join("clancy.exe"),
                    bin: dir.to_path_buf(),
                    replace: replace.is_dir().then_some(replace),
                    home: target.join("play"),
                    data: target.join("play").join("data"),
                }),
                false,
            )
        } else {
            (None, false)
        };
        let version = [dir.join("VERSION"), dir.join("..").join("..").join("VERSION"), dir.join("..").join("VERSION")]
            .iter()
            .find_map(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| t.lines().next().map(|l| l.trim().to_owned()))
            // (Noughts, as a blue screen leaves a file, name no version, and no program can be started with them.)
            .filter(|v| !v.is_empty() && !v.contains('\0'))
            .unwrap_or_else(|| "0.0.0".to_owned());
        Root { dir: dir.to_path_buf(), layer, packaged, version }
    }

    pub fn ini(&self) -> PathBuf {
        self.dir.join("launcher.ini")
    }

    /// The data folder the settings choose (`data_dir`, [`data_dir`]) taken by the layer.
    pub fn with_data(&mut self, chosen: &str) {
        if let Some(l) = &mut self.layer {
            l.data = data_dir(&l.home, chosen);
        }
    }
}

/// What the game folder holds of the game's executable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameExe {
    Ok,
    /// Under 1 MB: a placeholder.
    Empty(u64),
    /// Only in the cloud (OneDrive and the like): not on this PC.
    Cloud,
    Missing,
}

/// Whether `file` is only in the cloud (OneDrive and the like): not on this PC.
fn in_cloud(file: &Path) -> bool {
    use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES};
    // SAFETY: a terminated path.
    let attributes = unsafe { GetFileAttributesW(wide_path(file).as_ptr()) };
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x40000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x400000;
    attributes != INVALID_FILE_ATTRIBUTES && attributes & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

pub fn game_exe(dir: &str) -> GameExe {
    let dir = dir.trim();
    if dir.is_empty() {
        return GameExe::Missing;
    }
    let exe = Path::new(dir).join(GAME_EXE);
    let Ok(meta) = std::fs::metadata(&exe) else { return GameExe::Missing };
    if !meta.is_file() {
        return GameExe::Missing;
    }
    if in_cloud(&exe) {
        return GameExe::Cloud;
    }
    if meta.len() < 1 << 20 {
        return GameExe::Empty(meta.len());
    }
    GameExe::Ok
}

/// What is wrong with the game's `.rpf` packages in `dir`, where the game's executable is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RpfProblem {
    /// No `appdata0.rpf` here or one folder down.
    Missing,
    /// `appdata0.rpf` is under another name (a copy that added `(1)`): the name found.
    Renamed(String),
    /// `appdata0.rpf` is in this subfolder, not beside the executable.
    Elsewhere(String),
    /// A package here holds nothing, or is only in the cloud: the name.
    Empty(String),
}

/// The first problem with the `.rpf` files of the game folder `dir` (`None` where they look
/// right). Only what is sure is said: the game stops within a second of starting without its
/// `appdata0.rpf` beside the executable, and a package of 0 bytes or one left in the cloud
/// cannot be read. A package cut short is not found here (its size is not known).
pub fn rpf_problem(dir: &str) -> Option<RpfProblem> {
    let dir = Path::new(dir.trim());
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.to_ascii_lowercase().ends_with(".rpf"))
        .collect();
    names.sort();
    if !names.iter().any(|n| n.eq_ignore_ascii_case("appdata0.rpf")) {
        if let Some(n) = names.iter().find(|n| n.to_ascii_lowercase().starts_with("appdata0")) {
            return Some(RpfProblem::Renamed(n.clone()));
        }
        let below = std::fs::read_dir(dir).ok()?.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).find(|e| e.path().join("appdata0.rpf").is_file());
        return Some(match below {
            Some(e) => RpfProblem::Elsewhere(e.file_name().to_string_lossy().into_owned()),
            None => RpfProblem::Missing,
        });
    }
    names
        .into_iter()
        .find(|n| {
            let f = dir.join(n);
            std::fs::metadata(&f).is_ok_and(|m| m.len() == 0) || in_cloud(&f)
        })
        .map(RpfProblem::Empty)
}

/// `"N bytes"` under 1 KB, else `"N KB"` with thousands separators.
pub fn format_bytes(n: u64) -> String {
    if n < 1024 { format!("{n} bytes") } else { format!("{} KB", thousands(n / 1024, ',')) }
}

pub fn thousands(n: u64, sep: char) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(sep);
        }
        out.push(c);
    }
    out
}

/// The title id in the game folder's `MicrosoftGame.config` (8 hex digits, upper case).
pub fn title_id(game_dir: &str) -> Option<String> {
    let text = std::fs::read_to_string(Path::new(game_dir.trim()).join("MicrosoftGame.config")).ok()?;
    let at = text.find("<TitleId>")? + "<TitleId>".len();
    let end = text[at..].find("</TitleId>")? + at;
    let id = text[at..end].trim();
    (id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit())).then(|| id.to_ascii_uppercase())
}

/// The size of a folder's files, in MB (rounded).
pub fn folder_mb(dir: &Path) -> u64 {
    fn walk(d: &Path) -> u64 {
        let Ok(entries) = std::fs::read_dir(d) else { return 0 };
        entries
            .flatten()
            .map(|e| match e.file_type() {
                Ok(t) if t.is_dir() => walk(&e.path()),
                Ok(_) => e.metadata().map_or(0, |m| m.len()),
                Err(_) => 0,
            })
            .sum()
    }
    (walk(dir) + (1 << 19)) >> 20
}

/// Whether RivaTuner Statistics Server (MSI Afterburner's overlay) runs.
pub fn rtss_running() -> bool {
    process_running(&["RTSS.exe"])
}

/// Whether a process of one of `names` runs.
fn process_running(names: &[&str]) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    // SAFETY: a snapshot of our own, walked with a sized entry, closed at the end.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = false;
        let mut more = Process32FirstW(snap, &mut entry) != 0;
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if names.iter().any(|n| name.eq_ignore_ascii_case(n)) {
                found = true;
                break;
            }
            more = Process32NextW(snap, &mut entry) != 0;
        }
        CloseHandle(snap);
        found
    }
}

/// The process ids of the running `clancy.exe` processes whose program is `exe` (this folder's
/// game): a session that did not close keeps its files open, and a second game started over it
/// fails (the files in use). A game of another folder is not this one's: its files, its data
/// and its `bin` are its own.
pub fn game_processes_of(exe: &Path) -> Vec<u32> {
    // The lock first, held over the snapshot: a helper is registered under it when started and
    // taken out under it when it ends, so none can end (and leave the list) between the snapshot
    // and the filter, and none in the snapshot is missing from the list.
    let helpers = helpers();
    let all = clancy_processes();
    let mut found = processes_of(exe, &all);
    // The same folder's game in the native engine.
    found.extend(processes_of(&crate::engine::program_of(exe), &all));
    not_helpers(found, &helpers)
}

/// The ids of `found` that are not among `helpers` (the launcher's own runs of `clancy.exe`).
fn not_helpers(mut found: Vec<u32>, helpers: &[u32]) -> Vec<u32> {
    found.retain(|id| !helpers.contains(id));
    found
}

/// The process ids of the programs the launcher runs for itself (`clancy.exe adapter`,
/// `settings-catalog`, `shader-key`, `nv-profile`, `zip-logs`, `tdr`) while they run: not the
/// game, so not this folder's running game to [`game_processes_of`] (its END GAME, its "close the
/// game first", the update's wait). The game started by Play is not one.
static HELPERS: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

fn helpers() -> std::sync::MutexGuard<'static, Vec<u32>> {
    HELPERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A helper's id, kept among [`HELPERS`] until this is dropped (once the helper is waited for).
struct Helper(u32);

impl Helper {
    /// Registers `pid` in `set` (the lock already held).
    fn register(set: &mut Vec<u32>, pid: u32) -> Helper {
        set.push(pid);
        Helper(pid)
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let mut set = helpers();
        if let Some(i) = set.iter().position(|&id| id == self.0) {
            set.swap_remove(i);
        }
    }
}

/// Starts `cmd` (the launcher's own run of `clancy.exe`) as a helper: out of
/// [`game_processes_of`] from its start until it is waited for.
fn spawn_helper(cmd: &mut std::process::Command) -> std::io::Result<(std::process::Child, Helper)> {
    let mut set = helpers();
    let child = cmd.spawn()?;
    let helper = Helper::register(&mut set, child.id());
    Ok((child, helper))
}

/// [`std::process::Command::output`] for a helper (see [`spawn_helper`]): its output captured,
/// no input.
pub fn helper_output(cmd: &mut std::process::Command) -> std::io::Result<std::process::Output> {
    use std::process::Stdio;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let (child, _helper) = spawn_helper(cmd)?;
    child.wait_with_output()
}

/// [`helper_output`] for a question that changes nothing: the helper ends with the launcher. One
/// left behind (the card's can take seconds) would be this folder's running game to a launcher
/// opened right after. Ended by itself after `QUESTION`: no answer then.
pub fn question_output(cmd: &mut std::process::Command) -> std::io::Result<std::process::Output> {
    /// Far past what an answer takes, for one that hangs in the driver.
    const QUESTION: std::time::Duration = std::time::Duration::from_secs(30);
    question_output_within(cmd, QUESTION, 64 << 10)
}

/// [`question_output`] with a deadline and a most kept of its own.
pub fn question_output_within(cmd: &mut std::process::Command, deadline: std::time::Duration, max: usize) -> std::io::Result<std::process::Output> {
    use std::process::Stdio;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let (child, _helper) = spawn_helper(cmd)?;
    end_with_launcher(&child);
    output_within(child, deadline, max)
}

/// `child` ended when the launcher ends (a question, the benchmark and the game it runs): in a
/// job that Windows closes with the launcher.
pub fn end_with_launcher(child: &std::process::Child) {
    /// Never closed here: Windows closes it as the launcher ends, and its processes with it.
    static JOB: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    if let Some(job) = *JOB.get_or_init(ending_job) {
        put_in_job(job, child);
    }
}

/// A job whose processes end when its last handle closes (the handle, as a number to be shared).
fn ending_job() -> Option<usize> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    // SAFETY: a job of our own without a name, told its limit by a structure of the size given.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return None;
        }
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        if SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size) == 0 {
            CloseHandle(job);
            return None;
        }
        Some(job as usize)
    }
}

/// Puts `child` in `job` (one that has already ended, or that may not be: left as it is).
fn put_in_job(job: usize, child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    // SAFETY: the job's handle is open, and the child's as long as `child`.
    unsafe {
        AssignProcessToJobObject(job as _, child.as_raw_handle() as _);
    }
}

/// [`helper_output`] with a deadline: stdout and stderr read on threads of their own (at most `max`
/// bytes kept of each, the rest read and dropped, so that the helper never blocks on a full pipe),
/// and the helper ended where it has not by `deadline` (an error of kind `TimedOut` then).
pub fn helper_output_within(cmd: &mut std::process::Command, deadline: std::time::Duration, max: usize) -> std::io::Result<std::process::Output> {
    use std::process::Stdio;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let (child, _helper) = spawn_helper(cmd)?;
    output_within(child, deadline, max)
}

/// [`helper_output_within`]'s wait, for a `child` started with its output piped.
fn output_within(mut child: std::process::Child, deadline: std::time::Duration, max: usize) -> std::io::Result<std::process::Output> {
    fn drain<R: std::io::Read + Send + 'static>(stream: Option<R>, max: usize) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            let Some(mut stream) = stream else { return kept };
            let mut buf = [0u8; 8192];
            loop {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let room = max.saturating_sub(kept.len());
                        kept.extend_from_slice(&buf[..n.min(room)]);
                    }
                }
            }
            kept
        })
    }
    let out = drain(child.stdout.take(), max);
    let err = drain(child.stderr.take(), max);
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "timeout"));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    Ok(std::process::Output { status, stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() })
}

/// [`std::process::Command::status`] for a helper (see [`spawn_helper`]).
pub fn helper_status(cmd: &mut std::process::Command) -> std::io::Result<std::process::ExitStatus> {
    let (mut child, _helper) = spawn_helper(cmd)?;
    child.wait()
}

/// The ids among `procs` (an id and its program) whose program is `exe`.
pub fn processes_of(exe: &Path, procs: &[(u32, PathBuf)]) -> Vec<u32> {
    let want = program_key(exe);
    procs.iter().filter(|(_, path)| program_key(path) == want).map(|(id, _)| *id).collect()
}

/// A program's path as compared: its full name where it is found, without the `\\?\` that
/// `canonicalize` puts before it, in lower case (Windows' names are not cased).
fn program_key(path: &Path) -> String {
    let full = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let s = full.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).replace('/', "\\").to_lowercase()
}

/// The running processes named `clancy.exe` or [`crate::engine::PROGRAM`], each with its program's path (those Windows lets
/// be asked).
fn clancy_processes() -> Vec<(u32, PathBuf)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    let mut found = Vec::new();
    // SAFETY: a snapshot of our own, walked with a sized entry; each process opened for a query
    // only and closed; all handles closed at the end.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return found;
        }
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut entry) != 0;
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if name.eq_ignore_ascii_case("clancy.exe") || name.eq_ignore_ascii_case(crate::engine::PROGRAM) {
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32ProcessID);
                if !h.is_null() {
                    let mut buf = [0u16; 1024];
                    let mut n = buf.len() as u32;
                    if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut n) != 0 {
                        found.push((entry.th32ProcessID, PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]))));
                    }
                    CloseHandle(h);
                }
            }
            more = Process32NextW(snap, &mut entry) != 0;
        }
        CloseHandle(snap);
    }
    found
}

/// Ends the processes `pids` and waits (up to 5 s each) until they are gone; the ones that could
/// not be ended.
pub fn end_processes(pids: &[u32]) -> Vec<u32> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject};
    let mut left = Vec::new();
    for &pid in pids {
        // SAFETY: a process opened to end it and wait for it, closed after.
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                left.push(pid);
                continue;
            }
            let ended = TerminateProcess(h, 1) != 0 && WaitForSingleObject(h, 5000) == 0;
            CloseHandle(h);
            if !ended {
                left.push(pid);
            }
        }
    }
    left
}

/// Windows' GPU timeout, `TdrDelay` (seconds), as the registry has it now: `None` where it is not
/// set (Windows' default, 2 s). Read with no rights needed; Windows uses a change after a restart.
pub fn tdr_delay() -> Option<u32> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
    let (key, name) = (wide(r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers"), wide("TdrDelay"));
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: terminated strings; a DWORD's room, its size given.
    let status = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&raw mut value).cast(), &mut size)
    };
    (status == 0).then_some(value)
}

/// Runs `exe` with `args` as Administrator (Windows asks the user), with no window, and waits for
/// it: its exit code, or `None` where it did not run (the question declined, or no program). A
/// helper while it runs (see [`spawn_helper`]): `clancy.exe tdr` is not the game.
pub fn run_elevated(exe: &Path, args: &str) -> Option<u32> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, GetProcessId, INFINITE, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let (verb, file, params) = (wide("runas"), wide(&exe.display().to_string()), wide(args));
    let dir = exe.parent().map(|d| wide(&d.display().to_string()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: params.as_ptr(),
        lpDirectory: dir.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
        nShow: SW_HIDE,
        ..Default::default()
    };
    // SAFETY: a sized structure of terminated strings that outlive the call; the process handle
    // it gives is waited on and closed.
    unsafe {
        if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            return None;
        }
        // Not under the lock while Windows asks the user: registered as soon as it is started.
        let helper = Helper::register(&mut helpers(), GetProcessId(info.hProcess));
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        // Its id is let go while the handle still holds it (no other process has it yet).
        drop(helper);
        CloseHandle(info.hProcess);
        Some(code)
    }
}

/// Opens `target` (a page's address, a folder) the way Explorer would.
pub fn open(target: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let (verb, what) = (wide("open"), wide(target));
    // SAFETY: terminated strings.
    unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), what.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
}

/// An Explorer window with `file` selected.
pub fn show_in_folder(file: &Path) {
    use std::os::windows::process::CommandExt;
    // Explorer reads its command line on its own: `/select,` must lead and only the path be
    // quoted. Given as one argument, the whole of it was quoted where the path had a space,
    // and Explorer opened Documents instead (#1076).
    let _ = std::process::Command::new("explorer.exe").raw_arg(select_arg(file)).spawn();
}

/// Explorer's argument to show `file` selected.
fn select_arg(file: &Path) -> String {
    format!("/select,\"{}\"", file.display())
}

#[cfg(test)]
#[test]
fn explorer_is_given_the_path_quoted_after_select() {
    assert_eq!(select_arg(Path::new(r"C:\Games\My Clancy\logs\x.zip")), r#"/select,"C:\Games\My Clancy\logs\x.zip""#);
}

/// The buttons of a message box.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Ok,
    YesNo,
}

/// The mark of a dialog (shown in the launcher's window).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Info,
    Question,
    Warning,
    Error,
}

/// The folder the user picks (Windows' folder dialog), starting at `start` if it exists.
/// The title's data folder (saves, its settings): the one chosen in the launcher (Tools), else
/// `data` in Clancy's. Chosen, one folder serves every Clancy folder (a new version unzipped
/// beside the last plays on the same saves, nothing imported).
pub fn data_dir(home: &Path, chosen: &str) -> PathBuf {
    let chosen = chosen.trim().trim_end_matches('\\');
    if chosen.is_empty() { home.join("data") } else { PathBuf::from(chosen) }
}

/// The shader cache's folder: the one chosen in the launcher (Tools), else `cache` in Clancy's.
pub fn cache_dir(home: &Path, chosen: &str) -> PathBuf {
    let chosen = chosen.trim().trim_end_matches('\\');
    if chosen.is_empty() { home.join("cache") } else { PathBuf::from(chosen) }
}

/// Moves the cache's contents from `from` into `to` (made if missing): each entry renamed, or
/// copied and then deleted when it is on another drive. `progress` gets the megabytes done.
pub fn move_cache(from: &Path, to: &Path, progress: &crate::update::Progress) -> std::io::Result<()> {
    fn copy_tree(from: &Path, to: &Path, done: &mut u64, progress: &crate::update::Progress) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            let (src, dst) = (e.path(), to.join(e.file_name()));
            if e.file_type()?.is_dir() {
                copy_tree(&src, &dst, done, progress)?;
            } else {
                *done += std::fs::copy(&src, &dst)?;
                if let Ok(mut p) = progress.lock() {
                    *p = format!("{} MB", *done >> 20);
                }
            }
        }
        Ok(())
    }
    std::fs::create_dir_all(to)?;
    let mut done = 0u64;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if dst.exists() {
            continue;
        }
        if std::fs::rename(&src, &dst).is_err() {
            // Another drive: copied whole, then the original deleted.
            if e.file_type()?.is_dir() {
                copy_tree(&src, &dst, &mut done, progress)?;
                std::fs::remove_dir_all(&src)?;
            } else {
                done += std::fs::copy(&src, &dst)?;
                std::fs::remove_file(&src)?;
            }
        }
    }
    Ok(())
}

/// Whether one folder is the other or inside it (a cache moved into itself).
pub fn nested(a: &Path, b: &Path) -> bool {
    // A canonical name (`\\?\C:\...`) and a plain one compare alike.
    let norm = |p: &Path| p.to_string_lossy().trim_start_matches(r"\\?\").to_lowercase().trim_end_matches('\\').replace('/', "\\") + "\\";
    let (a, b) = (norm(a), norm(b));
    a.starts_with(&b) || b.starts_with(&a)
}

pub fn pick_folder(title: &str, start: &str, new_folder: bool) -> Option<PathBuf> {
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
    use windows_sys::Win32::UI::Shell::{
        BIF_NEWDIALOGSTYLE, BIF_NONEWFOLDERBUTTON, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW, SHGetPathFromIDListW,
    };
    unsafe extern "system" fn callback(hwnd: windows_sys::Win32::Foundation::HWND, msg: u32, _l: isize, data: isize) -> i32 {
        const BFFM_INITIALIZED: u32 = 1;
        const BFFM_SETSELECTIONW: u32 = 0x0400 + 103;
        if msg == BFFM_INITIALIZED && data != 0 {
            // SAFETY: the dialog's window and the start path `pick_folder` keeps alive.
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW(hwnd, BFFM_SETSELECTIONW, 1, data) };
        }
        0
    }
    let title = wide(title);
    let start_w = wide(start.trim());
    let has_start = !start.trim().is_empty() && Path::new(start.trim()).is_dir();
    // SAFETY: COM for this thread (already so where the window's library made it); a dialog
    // with terminated strings that live through it; the list it returns freed once.
    unsafe {
        CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let info = BROWSEINFOW {
            // No owner: it runs on a thread of its own, the launcher's window going on.
            hwndOwner: std::ptr::null_mut(),
            pidlRoot: std::ptr::null_mut(),
            pszDisplayName: std::ptr::null_mut(),
            lpszTitle: title.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | if new_folder { 0 } else { BIF_NONEWFOLDERBUTTON },
            lpfn: Some(callback),
            lParam: if has_start { start_w.as_ptr() as isize } else { 0 },
            iImage: 0,
        };
        let list = SHBrowseForFolderW(&info);
        if list.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let ok = SHGetPathFromIDListW(list, buf.as_mut_ptr()) != 0;
        CoTaskMemFree(list as *const _);
        if !ok {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let path = String::from_utf16_lossy(&buf[..len]);
        Some(PathBuf::from(path.trim_end_matches('\\')))
    }
}

/// The Windows file dialog, to open a file or (`save`) to name one: the path chosen, `None` where
/// it was cancelled. `start` is the folder it opens on (where it exists; none: Windows' own choice)
/// and `name` the file name it offers; only `.ini` files are listed, with the others one choice
/// away. Like [`pick_folder`] it has no owner and is made to run on a thread of its own.
pub fn pick_file(title: &str, start: &str, name: &str, save: bool) -> Option<PathBuf> {
    file_dialog(title, start, name, save, "INI (*.ini)\0*.ini\0*.*\0*.*\0\0")
}

/// [`pick_file`] to open NVIDIA's `nvngx_dlssnr.dll` (neural rendering): that name listed first.
pub fn pick_nvidia_file(title: &str) -> Option<PathBuf> {
    file_dialog(title, "", "", false, "nvngx_dlssnr.dll\0nvngx_dlssnr.dll\0DLL (*.dll)\0*.dll\0\0")
}

/// [`pick_file`] to open a local mod package, library, or VISE script (`.zip`, `.dll`, `.asi`, `.luau`).
pub fn pick_mod_file(title: &str) -> Option<PathBuf> {
    file_dialog(
        title,
        "",
        "",
        false,
        "Mods (*.zip;*.dll;*.asi;*.luau)\0*.zip;*.dll;*.asi;*.luau\0ZIP (*.zip)\0*.zip\0DLL / ASI (*.dll;*.asi)\0*.dll;*.asi\0Luau (*.luau)\0*.luau\0*.*\0*.*\0\0",
    )
}

/// [`pick_file`] to open a file of any kind: all of them listed.
pub fn pick_any_file(title: &str) -> Option<PathBuf> {
    file_dialog(title, "", "", false, "*.*\0*.*\0\0")
}

/// The dialog of [`pick_file`]; `filter`: pairs of a name and its pattern, ended by an empty one.
fn file_dialog(title: &str, start: &str, name: &str, save: bool, filter: &str) -> Option<PathBuf> {
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    use std::os::windows::ffi::OsStringExt;
    let title = wide(title);
    // No folder, or one that is not there: null, so that Windows opens where it did last.
    let start = Path::new(start.trim()).is_dir().then(|| wide(start.trim()));
    // The extension a name typed without one gets, only where a name is given.
    let extension = wide("ini");
    let filter: Vec<u16> = filter.encode_utf16().collect();
    // A path may be long: room for 32 K characters, the most Windows names.
    let mut file = vec![0u16; 32 * 1024];
    for (slot, unit) in file.iter_mut().zip(name.encode_utf16().take(1024)) {
        *slot = unit;
    }
    // SAFETY: COM for this thread; the structure's strings and the buffer outlive the call, and
    // `nMaxFile` is the buffer's length.
    unsafe {
        CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            lpstrFilter: filter.as_ptr(),
            nFilterIndex: 1,
            lpstrFile: file.as_mut_ptr(),
            nMaxFile: file.len() as u32,
            lpstrInitialDir: start.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            lpstrTitle: title.as_ptr(),
            lpstrDefExt: if save { extension.as_ptr() } else { std::ptr::null() },
            Flags: OFN_EXPLORER | OFN_HIDEREADONLY | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | if save { OFN_OVERWRITEPROMPT } else { OFN_FILEMUSTEXIST },
            ..Default::default()
        };
        let chosen = if save { GetSaveFileNameW(&mut ofn) } else { GetOpenFileNameW(&mut ofn) };
        if chosen == 0 {
            return None;
        }
    }
    let len = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    // The name as Windows has it, not through UTF-8 (a lone surrogate in a name is kept).
    Some(PathBuf::from(std::ffi::OsString::from_wide(&file[..len])))
}

/// A Unix time as the user's short date and time (as .NET's `g` format gives it).
pub fn local_time(unix: i64) -> String {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::Globalization::{DATE_SHORTDATE, GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ticks = (unix.max(0) as u64 + 11_644_473_600) * 10_000_000;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: sized structures; the user's locale by a null name.
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc) == 0 || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0 {
            return unix.to_string();
        }
        let mut date = [0u16; 64];
        let mut time = [0u16; 64];
        let nd = GetDateFormatEx(std::ptr::null(), DATE_SHORTDATE, &local, std::ptr::null(), date.as_mut_ptr(), 64, std::ptr::null());
        let nt = GetTimeFormatEx(std::ptr::null(), TIME_NOSECONDS, &local, std::ptr::null(), time.as_mut_ptr(), 64);
        if nd <= 1 || nt <= 1 {
            return unix.to_string();
        }
        format!("{} {}", String::from_utf16_lossy(&date[..nd as usize - 1]), String::from_utf16_lossy(&time[..nt as usize - 1]))
    }
}

/// Seconds since 1970 now.
pub fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// The local time now as `yyyyMMdd-HHmmss` (a metrics file's name).
pub fn stamp_now() -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut t = windows_sys::Win32::Foundation::SYSTEMTIME::default();
    // SAFETY: a sized structure.
    unsafe { GetLocalTime(&mut t) };
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A helper that only answers a question ends with the launcher (its job's last handle closed).
    #[test]
    fn a_question_left_behind_ends_with_its_job() {
        let job = ending_job().expect("a job");
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        put_in_job(job, &child);
        assert!(child.try_wait().unwrap().is_none());
        // SAFETY: the job's only handle, not used after.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(job as _) };
        let start = std::time::Instant::now();
        while child.try_wait().unwrap().is_none() {
            if start.elapsed() > std::time::Duration::from_secs(10) {
                let _ = child.kill();
                panic!("still running");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// A game running from another folder is not this folder's (its END GAME, its "close the
    /// game first"); the same program however Windows spells its path is.
    #[test]
    fn only_this_folders_game_is_running_here() {
        let here = Path::new(r"C:\Games\Clancy\bin\clancy.exe");
        let procs = [
            (10, PathBuf::from(r"D:\Other\Clancy\bin\clancy.exe")),
            (11, PathBuf::from(r"c:\games\CLANCY\Bin\clancy.exe")),
            (12, PathBuf::from(r"\\?\C:\Games\Clancy\bin\clancy.exe")),
            (13, PathBuf::from(r"C:\Games\Clancy\clancy.exe")),
            (14, PathBuf::from(r"C:\Games\Clancy 2\bin\clancy.exe")),
        ];
        assert_eq!(processes_of(here, &procs), vec![11, 12]);
        assert!(processes_of(here, &procs[..1]).is_empty());
        assert!(processes_of(here, &[]).is_empty());
        // A real folder: its canonical name (with `\\?\`) matches the plain one.
        let dir = std::env::temp_dir().join(format!("clancy-launcher-procs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("clancy.exe");
        std::fs::write(&exe, b"").unwrap();
        let canonical = exe.canonicalize().unwrap();
        assert_eq!(processes_of(&exe, &[(1, canonical), (2, dir.join("other").join("clancy.exe"))]), vec![1]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The launcher's own runs of `clancy.exe` (`adapter`, `settings-catalog`...) are not the
    /// game: their ids are left out; any other id of this folder's program counts.
    #[test]
    fn the_launchers_helpers_are_not_the_game() {
        assert_eq!(not_helpers(vec![11, 12, 13], &[12]), vec![11, 13]);
        assert_eq!(not_helpers(vec![11], &[]), vec![11]);
        assert!(not_helpers(vec![12], &[12, 99]).is_empty());
        assert!(not_helpers(Vec::new(), &[12]).is_empty());
    }

    /// A helper is among [`HELPERS`] while it is kept, and not once it is let go (ids no process
    /// has, so the other tests' are not touched).
    #[test]
    fn a_helper_is_registered_until_it_ends() {
        let (a, b) = (u32::MAX - 7, u32::MAX - 8);
        let first = Helper::register(&mut helpers(), a);
        let second = Helper::register(&mut helpers(), b);
        assert_eq!(not_helpers(vec![a, b, 5], &helpers()), vec![5]);
        drop(first);
        assert_eq!(not_helpers(vec![a, b, 5], &helpers()), vec![a, 5]);
        drop(second);
        assert_eq!(not_helpers(vec![a, b, 5], &helpers()), vec![a, b, 5]);
    }

    #[test]
    fn bytes_and_thousands() {
        assert_eq!(format_bytes(512), "512 bytes");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5,120 KB");
        assert_eq!(thousands(1234567, '.'), "1.234.567");
    }

    #[test]
    fn the_rpf_packages_are_found_where_the_game_wants_them() {
        let dir = std::env::temp_dir().join(format!("clancy-launcher-rpf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Game")).unwrap();
        let d = dir.to_string_lossy().to_string();
        // Nothing, then the packages one folder down, then a renamed copy, then the right name.
        assert_eq!(rpf_problem(&d), Some(RpfProblem::Missing));
        std::fs::write(dir.join("Game").join("appdata0.rpf"), b"x").unwrap();
        assert_eq!(rpf_problem(&d), Some(RpfProblem::Elsewhere("Game".into())));
        std::fs::write(dir.join("appdata0 (1).rpf"), b"x").unwrap();
        assert_eq!(rpf_problem(&d), Some(RpfProblem::Renamed("appdata0 (1).rpf".into())));
        std::fs::write(dir.join("appdata0.rpf"), b"x").unwrap();
        assert_eq!(rpf_problem(&d), None);
        // A package of 0 bytes is said by its name; one with data is not.
        std::fs::write(dir.join("levels.rpf"), b"").unwrap();
        assert_eq!(rpf_problem(&d), Some(RpfProblem::Empty("levels.rpf".into())));
        std::fs::write(dir.join("levels.rpf"), b"data").unwrap();
        assert_eq!(rpf_problem(&d), None);
        // A folder that cannot be read says nothing.
        assert_eq!(rpf_problem(&dir.join("none").to_string_lossy()), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_game_folder_states() {
        let dir = std::env::temp_dir().join(format!("clancy-launcher-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_string_lossy().to_string();
        assert_eq!(game_exe(""), GameExe::Missing);
        assert_eq!(game_exe(&d), GameExe::Missing);
        std::fs::write(dir.join(GAME_EXE), b"tiny").unwrap();
        assert_eq!(game_exe(&d), GameExe::Empty(4));
        std::fs::write(dir.join("MicrosoftGame.config"), "<Game><TitleId> 7952987a </TitleId></Game>").unwrap();
        assert_eq!(title_id(&d).as_deref(), Some("7952987A"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod cache_folder_tests {
    use super::*;

    #[test]
    fn the_cache_folder_is_clancys_unless_one_is_chosen() {
        let home = Path::new("C:\\Clancy");
        assert_eq!(cache_dir(home, ""), PathBuf::from("C:\\Clancy\\cache"));
        assert_eq!(cache_dir(home, "  D:\\Shaders\\ "), PathBuf::from("D:\\Shaders"));
        assert_eq!(data_dir(home, ""), PathBuf::from("C:\\Clancy\\data"));
        assert_eq!(data_dir(home, " D:\\Saves\\Clancy\\ "), PathBuf::from("D:\\Saves\\Clancy"));
    }

    #[test]
    fn a_folder_inside_the_other_is_refused() {
        assert!(nested(Path::new("C:\\Clancy\\cache"), Path::new("C:\\Clancy\\cache\\new")));
        assert!(nested(Path::new("D:\\X"), Path::new("d:\\x\\")));
        assert!(!nested(Path::new("C:\\Clancy\\cache"), Path::new("C:\\Clancy\\cache2")));
        assert!(!nested(Path::new("C:\\Clancy\\cache"), Path::new("D:\\Shaders")));
    }

    #[test]
    fn a_cache_moves_whole() {
        let base = std::env::temp_dir().join(format!("clancy-move-{}", std::process::id()));
        let (from, to) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(from.join("sub")).unwrap();
        std::fs::write(from.join("x.bin"), b"12345").unwrap();
        std::fs::write(from.join("sub").join("y.bin"), b"67").unwrap();
        let progress: crate::update::Progress = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        move_cache(&from, &to, &progress).unwrap();
        assert_eq!(std::fs::read(to.join("x.bin")).unwrap(), b"12345");
        assert_eq!(std::fs::read(to.join("sub").join("y.bin")).unwrap(), b"67");
        assert!(!from.join("x.bin").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
