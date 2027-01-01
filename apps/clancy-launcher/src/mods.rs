//! The native mods `clancy.exe` loads (`apps/clancy/src/mods.rs`, `load_mods`): every `.dll` and
//! `.asi` in `<clancy-root>\mods`, `<exe-dir>\mods` and `%LOCALAPPDATA%\clancy\mods`, the first
//! of two with the same file name, none with `CLANCY_NO_MODS=1`. Its loader takes a file by its
//! last extension only, so a mod is turned off here by renaming it to `<name>.off` (`x.asi.off`)
//! and back on by taking that away; the loader is not changed for it. VISE is no mod of the
//! loader's: `clancy.exe` starts `<mods>\vise\vise_core.dll` itself (`apps/clancy/src/script_host.rs`,
//! the first folder that has one), and a `vise_core.dll.off` there is not started; it is listed
//! here as one more ([`Mod::script_host`]). A library at a folder's top that another mod there
//! needs (its imports, or installed with it from the catalogue) goes on and off with that mod.

use std::path::{Path, PathBuf};

use crate::paths::Layer;

/// What a turned-off mod's name ends with.
pub const OFF: &str = ".off";

/// The folders `clancy.exe` (at `exe`) loads mods from, in its order: `<clancy-root>\mods` (the
/// folder above `exe`'s), `<exe-dir>\mods`, `<local>\clancy\mods` (`local`: `%LOCALAPPDATA%`).
pub fn dirs_of(exe: &Path, local: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(bin) = exe.parent() {
        if let Some(root) = bin.parent() {
            dirs.push(root.join("mods"));
        }
        dirs.push(bin.join("mods"));
    }
    if let Some(local) = local {
        dirs.push(local.join("clancy").join("mods"));
    }
    dirs
}

/// The mod folders of `layer`'s `clancy.exe`.
pub fn dirs(layer: &Layer) -> Vec<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    dirs_of(&layer.exe, local.as_deref())
}

/// The folder a new mod goes to, and the one Open shows: `<clancy-root>\mods`, the first.
pub fn main_dir(layer: &Layer) -> PathBuf {
    dirs(layer).into_iter().next().unwrap_or_else(|| layer.home.join("mods"))
}

/// Whether `name` is a mod's name as the loader takes it (`.dll`, `.asi`, any case).
pub fn is_mod_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (lower.ends_with(".dll") || lower.ends_with(".asi")) && lower.len() > 4
}

/// A mod found in one of the folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mod {
    pub dir: PathBuf,
    /// The name it is loaded by (`x.asi`), without the `.off` of a mod turned off.
    pub name: String,
    pub on: bool,
    pub size: u64,
    /// Last written, in seconds since 1970.
    pub modified: Option<i64>,
    /// On, but not loaded: a mod of the same name in this folder (`Some`) comes first.
    pub shadowed_by: Option<PathBuf>,
    /// VISE, `<mods>\vise\vise_core.dll` (`dir` its `vise` folder), started by `clancy.exe` itself.
    pub script_host: bool,
    /// The libraries it imports by name, in lower case (its PE import tables, read from the file).
    pub imports: Vec<String>,
    /// Detected version string (e.g. `"v3.2.1"`), from PE `VS_VERSION_INFO` or companion manifest.
    pub version: Option<String>,
}

impl Mod {
    /// The file as it is now (`x.asi` or `x.asi.off`).
    pub fn path(&self) -> PathBuf {
        self.dir.join(if self.on { self.name.clone() } else { format!("{}{OFF}", self.name) })
    }

    /// The name it is shown by: VISE for [`Mod::script_host`], else its file's.
    pub fn shown(&self) -> String {
        if self.script_host { "VISE".to_owned() } else { self.name.clone() }
    }

    /// Whether it runs by the ViceHook script engine, which may cost small stutters while on: VISE,
    /// the engine's own library, and a mod that imports it.
    pub fn runs_scripts(&self) -> bool {
        self.script_host || self.name.eq_ignore_ascii_case(SCRIPT_ENGINE) || self.imports_name(SCRIPT_ENGINE)
    }

    /// Whether it imports a library of `name` (case ignored).
    fn imports_name(&self, name: &str) -> bool {
        let name = name.to_ascii_lowercase();
        self.imports.contains(&name)
    }
}

/// The script engine's library that VISE and the mods on it run by.
pub const SCRIPT_ENGINE: &str = "ViceHook.dll";

/// Subfolder inside each mods directory holding one isolated folder per mod (`mods\packages\<id>\`).
pub const PACKAGES_DIR: &str = "packages";

/// VISE's folder in a mods folder, and its library (`apps/clancy/src/script_host.rs`).
const VISE_DIR: &str = "vise";
const VISE_CORE: &str = "vise_core.dll";

/// The most of a PE file's headers read (with its section table).
const HEADERS_MOST: usize = 64 << 10;

/// The libraries a PE file imports by name, in lower case (its import table and its delay-load
/// table), `read(offset, len)` giving at most `len` of its bytes there (fewer at its end, `None`
/// past it). Only its headers, its descriptors and their names are read. Empty for anything that
/// is not one.
pub fn imports_with(read: impl Fn(usize, usize) -> Option<Vec<u8>>) -> Vec<String> {
    fn le(b: &[u8], o: usize, n: usize) -> Option<u64> {
        let s = b.get(o..o.checked_add(n)?)?;
        Some(s.iter().rev().fold(0u64, |v, &x| (v << 8) | u64::from(x)))
    }
    let mut out = Vec::new();
    let Some(mut head) = read(0, 4096) else { return out };
    if head.get(..2) != Some(b"MZ") {
        return out;
    }
    let Some(pe) = le(&head, 0x3c, 4).map(|v| v as usize) else { return out };
    let coff = pe + 4;
    let opt = coff + 20;
    let Some(sections) = le(&head, coff + 2, 2).map(|v| (v as usize).min(96)) else { return out };
    let Some(opt_size) = le(&head, coff + 16, 2).map(|v| v as usize) else { return out };
    let table = opt + opt_size;
    let end = table + sections * 40;
    if end > head.len() && end <= HEADERS_MOST {
        let Some(more) = read(0, end) else { return out };
        head = more;
    }
    if head.get(pe..pe + 4) != Some(b"PE\0\0") {
        return out;
    }
    // PE32 or PE32+: where the data directories are, how many there are, and the image's base.
    let (dirs_at, count, base) = match le(&head, opt, 2) {
        Some(0x10b) => (opt + 96, le(&head, opt + 92, 4), le(&head, opt + 28, 4)),
        Some(0x20b) => (opt + 112, le(&head, opt + 108, 4), le(&head, opt + 24, 8)),
        _ => return out,
    };
    let (Some(count), Some(base)) = (count, base) else { return out };
    // The file offset of an address in the image, by the section that holds it.
    let at = |rva: u64| {
        (0..sections).find_map(|i| {
            let s = table + i * 40;
            let (size, va, raw_size, raw) = (le(&head, s + 8, 4)?, le(&head, s + 12, 4)?, le(&head, s + 16, 4)?, le(&head, s + 20, 4)?);
            let off = rva.checked_sub(va)?;
            (off < size.max(raw_size) && off < raw_size).then_some((raw + off) as usize)
        })
    };
    let name_at = |rva: u64| {
        let bytes = read(at(rva)?, 260)?;
        let end = bytes.iter().position(|&b| b == 0)?;
        std::str::from_utf8(&bytes[..end]).ok().filter(|n| !n.is_empty()).map(str::to_ascii_lowercase)
    };
    // The import table (descriptors of 20 bytes, the name at 12) and the delay-load one (32, the
    // name at 4; its first bit 0 in its attributes for the old kind, whose addresses are the
    // image's, the base on them).
    for (index, step, name, delayed) in [(1usize, 20usize, 12usize, false), (13, 32, 4, true)] {
        if index as u64 >= count {
            continue;
        }
        let Some(rva) = le(&head, dirs_at + index * 8, 4).filter(|&r| r != 0) else { continue };
        let Some(first) = at(rva) else { continue };
        for n in 0..4096 {
            let Some(desc) = read(first + n * step, step).filter(|d| d.len() == step) else { break };
            if desc.iter().all(|&b| b == 0) {
                break;
            }
            let Some(mut lib) = le(&desc, name, 4) else { break };
            if delayed && le(&desc, 0, 4).is_some_and(|a| a & 1 == 0) {
                let Some(r) = lib.checked_sub(base) else { continue };
                lib = r;
            }
            if let Some(lib) = name_at(lib)
                && !out.contains(&lib)
            {
                out.push(lib);
            }
        }
    }
    out
}

/// [`imports_with`] of a file's bytes.
#[cfg(test)]
fn imports_of(bytes: &[u8]) -> Vec<String> {
    imports_with(|o, n| bytes.get(o..).map(|r| r[..n.min(r.len())].to_vec()))
}

/// The imports of the file at `path` ([`imports_with`]), read where they are; none for one not read.
fn imports_in(path: &Path) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(f) = std::fs::File::open(path) else { return Vec::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let f = std::cell::RefCell::new(f);
    imports_with(|o, n| {
        if o as u64 >= len {
            return None;
        }
        let mut f = f.borrow_mut();
        f.seek(SeekFrom::Start(o as u64)).ok()?;
        let mut b = Vec::with_capacity(n);
        f.by_ref().take(n as u64).read_to_end(&mut b).ok()?;
        Some(b)
    })
}

/// Reads a Windows PE file's `VS_FIXEDFILEINFO` version (`FileVersion`) and formats it as
/// `v{major}.{minor}.{patch}` (or `.{build}` when non-zero). Returns `None` if absent or 0.0.0.0.
pub fn file_version(path: &Path) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO};
    let wide = crate::paths::wide_path(path);
    // SAFETY: terminated UTF-16 path; buffer sized by GetFileVersionInfoSizeW.
    unsafe {
        let mut handle = 0u32;
        let size = GetFileVersionInfoSizeW(wide.as_ptr(), &mut handle);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(wide.as_ptr(), 0, size, buf.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let sub = crate::paths::wide("\\");
        let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if VerQueryValueW(buf.as_ptr().cast(), sub.as_ptr(), &mut ptr, &mut len) == 0 || ptr.is_null() || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>() {
            return None;
        }
        let info = (ptr as *const VS_FIXEDFILEINFO).read_unaligned();
        if info.dwSignature != 0xFEEF_04BD {
            return None;
        }
        let major = (info.dwFileVersionMS >> 16) & 0xFFFF;
        let minor = info.dwFileVersionMS & 0xFFFF;
        let patch = (info.dwFileVersionLS >> 16) & 0xFFFF;
        let build = info.dwFileVersionLS & 0xFFFF;
        if major == 0 && minor == 0 && patch == 0 && build == 0 {
            return None;
        }
        Some(if build != 0 { format!("v{major}.{minor}.{patch}.{build}") } else { format!("v{major}.{minor}.{patch}") })
    }
}

/// Extracts a semver-like version token from text (e.g. `"Homestead-0.5.3.zip"` -> `"v0.5.3"`,
/// `"Homestead 0.5.3 | bc3a8445"` -> `"v0.5.3"`, `"x3GPS-v0.4.0.zip"` -> `"v0.4.0"`).
/// Always normalizes to a leading lowercase `v`.
pub fn extract_version_token(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let text = [".zip", ".dll", ".asi", ".7z", ".rar"]
        .iter()
        .find_map(|ext| lower.strip_suffix(ext).map(|s| &text[..s.len()]))
        .unwrap_or(text);
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let boundary_before = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if !boundary_before {
            i += 1;
            continue;
        }
        let mut p = i;
        let has_v = matches!(bytes.get(p), Some(b'v' | b'V'));
        if has_v {
            p += 1;
        }
        let maj_start = p;
        while p < bytes.len() && bytes[p].is_ascii_digit() {
            p += 1;
        }
        if p == maj_start || bytes.get(p) != Some(&b'.') {
            i += 1;
            continue;
        }
        p += 1;
        let min_start = p;
        while p < bytes.len() && bytes[p].is_ascii_digit() {
            p += 1;
        }
        if p == min_start {
            i += 1;
            continue;
        }
        // Optional .patch (and optional .build)
        for _ in 0..2 {
            if bytes.get(p) == Some(&b'.') {
                let seg_start = p + 1;
                let mut q = seg_start;
                while q < bytes.len() && bytes[q].is_ascii_digit() {
                    q += 1;
                }
                if q > seg_start {
                    p = q;
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        // Optional -prerelease (alphanumeric, dots, hyphens)
        let pre_start = p;
        if bytes.get(p) == Some(&b'-') {
            let mut q = p + 1;
            while q < bytes.len() && (bytes[q].is_ascii_alphanumeric() || bytes[q] == b'.' || bytes[q] == b'-') {
                q += 1;
            }
            // Strip trailing non-alphanumeric chars from prerelease
            while q > p + 1 && !bytes[q - 1].is_ascii_alphanumeric() {
                q -= 1;
            }
            if q > p + 1 {
                p = q;
            } else {
                p = pre_start;
            }
        }
        let boundary_after = p == bytes.len() || !bytes[p].is_ascii_alphanumeric();
        if boundary_after {
            let core_start = if has_v { i + 1 } else { i };
            return Some(format!("v{}", &text[core_start..p]));
        }
        i += 1;
    }
    None
}

/// Looks for a companion folder matching `mod_name`'s stem (case-insensitive) inside `dir`,
/// and checks `MANIFEST.txt`, `VERSION`, or `version.txt` for a version token.
pub fn companion_version(dir: &Path, mod_name: &str) -> Option<String> {
    let stem = Path::new(mod_name).file_stem()?.to_string_lossy().into_owned();
    let sub = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name().to_string_lossy().eq_ignore_ascii_case(&stem))?
        .path();
    companion_version_in(&sub)
}

/// Reads the first non-empty line of `MANIFEST.txt`, `VERSION`, or `version.txt` inside `dir`
/// and extracts a version token if present.
pub fn companion_version_in(dir: &Path) -> Option<String> {
    use std::io::Read;
    for name in ["MANIFEST.txt", "VERSION", "version.txt"] {
        let path = dir.join(name);
        let Ok(mut f) = std::fs::File::open(&path) else { continue };
        let mut buf = [0u8; 512];
        let Ok(n) = f.read(&mut buf) else { continue };
        let text = String::from_utf8_lossy(&buf[..n]);
        if let Some(first) = text.lines().map(str::trim).find(|l| !l.is_empty())
            && let Some(ver) = extract_version_token(first)
        {
            return Some(ver);
        }
    }
    None
}

/// The mods of `dirs`, in the loader's order (folder by folder, each by name); turned-off ones
/// with them. A folder that is not there has none.
pub fn list(dirs: &[PathBuf]) -> Vec<Mod> {
    let mut mods: Vec<Mod> = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        let mut found: Vec<Mod> = entries
            .flatten()
            .filter_map(|e| {
                let meta = e.metadata().ok().filter(std::fs::Metadata::is_file)?;
                let file = e.file_name().to_string_lossy().into_owned();
                let (name, on) = match file.len().checked_sub(OFF.len()).filter(|&n| file.is_char_boundary(n)) {
                    Some(n) if file[n..].eq_ignore_ascii_case(OFF) => (file[..n].to_owned(), false),
                    _ => (file, true),
                };
                if !is_mod_name(&name) {
                    return None;
                }
                let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
                let path = e.path();
                let imports = imports_in(&path);
                let version = file_version(&path).or_else(|| companion_version(dir, &name));
                Some(Mod { dir: dir.clone(), name, on, size: meta.len(), modified, shadowed_by: None, script_host: false, imports, version })
            })
            .collect();
        // The loader sorts each folder's paths: by name, as Rust orders them.
        found.sort_by_key(Mod::path);
        mods.append(&mut found);
        // Isolated per-mod folders under `mods\packages\<id>\` (one level deep).
        let pkgs_root = dir.join(PACKAGES_DIR);
        if let Ok(pkgs) = std::fs::read_dir(&pkgs_root) {
            let mut pkg_dirs: Vec<PathBuf> = pkgs
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.path())
                .collect();
            pkg_dirs.sort();
            for pkg in pkg_dirs {
                let Ok(pkg_entries) = std::fs::read_dir(&pkg) else { continue };
                let mut pkg_found: Vec<Mod> = pkg_entries
                    .flatten()
                    .filter_map(|e| {
                        let meta = e.metadata().ok().filter(std::fs::Metadata::is_file)?;
                        let file = e.file_name().to_string_lossy().into_owned();
                        let (name, on) = match file.len().checked_sub(OFF.len()).filter(|&n| file.is_char_boundary(n)) {
                            Some(n) if file[n..].eq_ignore_ascii_case(OFF) => (file[..n].to_owned(), false),
                            _ => (file, true),
                        };
                        if !is_mod_name(&name) {
                            return None;
                        }
                        let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
                        let path = e.path();
                        let imports = imports_in(&path);
                        let version = file_version(&path).or_else(|| companion_version(&pkg, &name));
                        Some(Mod { dir: pkg.clone(), name, on, size: meta.len(), modified, shadowed_by: None, script_host: false, imports, version })
                    })
                    .collect();
                pkg_found.sort_by_key(Mod::path);
                mods.append(&mut pkg_found);
            }
        }
        // VISE after the folder's own: on as `vise_core.dll`, off as `vise_core.dll.off`.
        let vise = dir.join(VISE_DIR);
        for (file, on) in [(VISE_CORE.to_owned(), true), (format!("{VISE_CORE}{OFF}"), false)] {
            let Ok(meta) = std::fs::metadata(vise.join(&file)) else { continue };
            if !meta.is_file() {
                continue;
            }
            let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
            let path = vise.join(&file);
            let version = file_version(&path).or_else(|| companion_version_in(&vise));
            mods.push(Mod { dir: vise.clone(), name: VISE_CORE.to_owned(), on, size: meta.len(), modified, shadowed_by: None, script_host: true, imports: Vec::new(), version });
        }
    }
    for i in 0..mods.len() {
        if !mods[i].on {
            continue;
        }
        // VISE: the first folder's that is on is started; a mod: the first of its name is loaded.
        let first = mods[..i]
            .iter()
            .find(|m| m.on && m.script_host == mods[i].script_host && m.name.eq_ignore_ascii_case(&mods[i].name))
            .map(|m| if m.script_host { m.dir.parent().unwrap_or(&m.dir).to_path_buf() } else { m.dir.clone() });
        mods[i].shadowed_by = first;
    }
    mods
}

/// What turning `list[i]` on or off turns with it, `i` among them (indices into `list`), where
/// `installed` holds the files each mod of the catalogue put at a folder's top (paths). VISE goes
/// alone. A mod off takes along what was installed with it, and a mod on takes that and the
/// libraries it imports from its folder that are off, those before it. Nothing goes off that a mod
/// staying on needs (imports, or was installed with): `Err` names that mod where it is `list[i]`
/// itself.
pub fn turned_with(list: &[Mod], i: usize, on: bool, installed: &[Vec<PathBuf>]) -> Result<Vec<usize>, String> {
    let Some(m) = list.get(i) else { return Ok(Vec::new()) };
    if m.script_host {
        return Ok(vec![i]);
    }
    let same = |a: &Path, b: &Path| a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy());
    let at = |p: &Path| list.iter().position(|o| !o.script_host && same(&o.dir.join(&o.name), p));
    let mine = |j: usize| list[j].dir.join(&list[j].name);
    // The catalogue's mods `j` was installed with: their files.
    let groups_of = |j: usize| installed.iter().filter(move |g| g.iter().any(|p| same(p, &mine(j))));
    // A library that a mod on imports goes with that mod, not by its own switch.
    if !on && let Some(by) = list.iter().enumerate().find(|&(k, o)| k != i && o.on && !o.script_host && o.dir == m.dir && o.imports_name(&m.name)) {
        return Err(by.1.name.clone());
    }
    let mut set = vec![i];
    for g in groups_of(i) {
        for p in g {
            if let Some(j) = at(p)
                && !set.contains(&j)
            {
                set.push(j);
            }
        }
    }
    if on {
        let mut k = 0;
        while k < set.len() {
            let from = &list[set[k]];
            for (j, o) in list.iter().enumerate() {
                if !o.on && !o.script_host && o.dir == from.dir && from.imports_name(&o.name) && !set.contains(&j) {
                    set.push(j);
                }
            }
            k += 1;
        }
        // Its libraries first, so that no mod is on without them.
        return Ok(set.into_iter().rev().filter(|&j| list[j].on != on).collect());
    }
    // Off: one that a mod staying on (not in the set) needs stays on: it imports it, or another of
    // the catalogue's mods than those going off was installed with both.
    let has = |g: &[PathBuf], j: usize| g.iter().any(|p| same(p, &mine(j)));
    let staying = |k: usize, j: usize| installed.iter().any(|g| !has(g, i) && has(g, k) && has(g, j));
    let needed_by = |j: usize, set: &[usize]| {
        list.iter().enumerate().find(|&(k, o)| {
            o.on && !o.script_host && !set.contains(&k) && o.dir == list[j].dir && (o.imports_name(&list[j].name) || staying(k, j))
        })
    };
    loop {
        let keep: Vec<usize> = set.iter().copied().filter(|&j| needed_by(j, &set).is_some()).collect();
        if keep.is_empty() {
            break;
        }
        if keep.contains(&i) {
            let (_, by) = needed_by(i, &set).unwrap_or((i, m));
            return Err(by.name.clone());
        }
        set.retain(|j| !keep.contains(j));
    }
    Ok(set.into_iter().filter(|&j| list[j].on != on).collect())
}

/// The mod of `list` that is on and imports `m` from its folder (`m` a library of it): with `m`
/// off, the loader fails that mod (Windows error 126).
pub fn used_by<'a>(list: &'a [Mod], m: &Mod) -> Option<&'a Mod> {
    if m.script_host {
        return None;
    }
    list.iter().find(|o| o.on && !o.script_host && o.dir == m.dir && o.name != m.name && o.imports_name(&m.name))
}

/// Turns `m` on or off: renamed to its name, or to its name with `.off`. A file already there
/// under the other name is not replaced.
pub fn set_on(m: &Mod, on: bool) -> std::io::Result<()> {
    if m.on == on {
        return Ok(());
    }
    let from = m.path();
    let to = Mod { on, ..m.clone() }.path();
    if to.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("{} is already there", to.display())));
    }
    std::fs::rename(&from, &to)
}

/// Turns `list[j]` for each `j` of `which` on or off ([`set_on`]), in that order; where one fails,
/// those done are put back as they were and its file and error are given (with the name of any that
/// could not be put back).
pub fn set_all_on(list: &[Mod], which: &[usize], on: bool) -> Result<(), (PathBuf, std::io::Error)> {
    let picked: Vec<&Mod> = which.iter().filter_map(|&j| list.get(j)).collect();
    for (n, m) in picked.iter().enumerate() {
        if let Err(e) = set_on(m, on) {
            let mut stuck = Vec::new();
            for done in picked[..n].iter().rev() {
                let now = Mod { on, ..(*done).clone() };
                if let Err(e) = set_on(&now, done.on) {
                    stuck.push(format!("{} could not be put back: {e}", now.path().display()));
                }
            }
            let e = if stuck.is_empty() { e } else { std::io::Error::new(e.kind(), format!("{e}; {}", stuck.join("; "))) };
            return Err((m.path(), e));
        }
    }
    Ok(())
}

/// A mod that did not load in a game, as `play.log` says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// Its file, where the log line names it.
    pub path: Option<PathBuf>,
    /// The name it went by (the file's name without its extension).
    pub stem: String,
    /// Windows' error.
    pub code: u32,
}

/// Escape sequences (colours) out of a log line.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The mods that did not load, from `play.log`'s text: the loader's warning
/// (`mod failed to load mod_name=x path=... error=126`) and its line for the player
/// (`Mod x did not load (Windows error 126): running without it.`), the same mod once.
pub fn failures(log: &str) -> Vec<Failure> {
    let mut out: Vec<Failure> = Vec::new();
    for line in log.lines() {
        let line = plain(line);
        let found = if let Some(at) = line.find("mod failed to load") {
            let rest = &line[at..];
            let field = |name: &str| rest.find(&format!(" {name}=")).map(|i| &rest[i + name.len() + 2..]);
            let stem = field("mod_name").map(|v| v.split(" path=").next().unwrap_or(v).trim().to_owned());
            let path = field("path").map(|v| PathBuf::from(v.split(" error=").next().unwrap_or(v).trim()));
            let code = field("error").and_then(|v| v.split_whitespace().next()).and_then(|v| v.parse().ok());
            match (stem, code) {
                (Some(stem), Some(code)) => Some(Failure { path, stem, code }),
                _ => None,
            }
        } else if let Some(rest) = line.strip_prefix("Mod ")
            && let Some((stem, after)) = rest.split_once(" did not load (Windows error ")
        {
            after.split(')').next().and_then(|c| c.trim().parse().ok()).map(|code| Failure { path: None, stem: stem.to_owned(), code })
        } else {
            None
        };
        let Some(f) = found else { continue };
        if let Some(same) = out.iter_mut().find(|o| o.stem == f.stem && o.code == f.code && (o.path.is_none() || f.path.is_none() || o.path == f.path)) {
            if same.path.is_none() {
                same.path = f.path;
            }
        } else {
            out.push(f);
        }
    }
    out
}

/// The failure of `m` in `failures`: by its path, else by its name where the line has no path.
pub fn failure_of<'a>(m: &Mod, failures: &'a [Failure]) -> Option<&'a Failure> {
    if !m.on || m.shadowed_by.is_some() {
        return None;
    }
    let path = m.path();
    let stem = Path::new(&m.name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let same = |p: &Path| {
        let text = |p: &Path| p.to_string_lossy().trim_start_matches(r"\\?\").to_ascii_lowercase();
        text(p) == text(&path)
    };
    failures.iter().find(|f| match &f.path {
        Some(p) => same(p),
        None => f.stem.eq_ignore_ascii_case(&stem),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("clancy-launcher-mods-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_folders_are_the_loaders_in_its_order() {
        let dirs = dirs_of(Path::new(r"C:\Clancy\bin\clancy.exe"), Some(Path::new(r"C:\Users\u\AppData\Local")));
        assert_eq!(
            dirs,
            vec![PathBuf::from(r"C:\Clancy\mods"), PathBuf::from(r"C:\Clancy\bin\mods"), PathBuf::from(r"C:\Users\u\AppData\Local\clancy\mods")]
        );
        assert_eq!(dirs_of(Path::new(r"C:\Clancy\bin\clancy.exe"), None).len(), 2);
    }

    #[test]
    fn mods_are_listed_on_and_off_by_folder_and_name_and_other_files_left_out() {
        let d = scratch("list");
        let (a, b) = (d.join("root"), d.join("bin"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("zeta.asi"), b"12345").unwrap();
        std::fs::write(a.join("Alpha.DLL"), b"1").unwrap();
        std::fs::write(a.join("beta.asi.off"), b"12").unwrap();
        std::fs::write(a.join("readme.txt"), b"").unwrap();
        std::fs::write(a.join("notes.off"), b"").unwrap();
        std::fs::write(a.join(".dll"), b"").unwrap();
        std::fs::create_dir_all(a.join("sub.dll")).unwrap();
        std::fs::write(b.join("zeta.asi"), b"1").unwrap();
        std::fs::write(b.join("gamma.asi"), b"1").unwrap();
        let mods = list(&[a.clone(), b.clone(), d.join("missing")]);
        let names: Vec<(&str, bool)> = mods.iter().map(|m| (m.name.as_str(), m.on)).collect();
        assert_eq!(names, [("Alpha.DLL", true), ("beta.asi", false), ("zeta.asi", true), ("gamma.asi", true), ("zeta.asi", true)]);
        assert_eq!(mods[2].size, 5);
        assert!(mods[2].modified.is_some());
        assert_eq!(mods[1].path(), a.join("beta.asi.off"));
        // The second zeta.asi is not loaded: the first folder's comes first.
        assert_eq!(mods[4].shadowed_by.as_deref(), Some(a.as_path()));
        assert!(mods[..4].iter().all(|m| m.shadowed_by.is_none()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_mod_turned_off_is_renamed_to_off_and_back_and_nothing_is_replaced() {
        let d = scratch("rename");
        std::fs::write(d.join("x.asi"), b"mod").unwrap();
        let m = list(std::slice::from_ref(&d)).remove(0);
        set_on(&m, false).unwrap();
        assert!(!d.join("x.asi").exists() && d.join("x.asi.off").is_file());
        let off = list(std::slice::from_ref(&d)).remove(0);
        assert!(!off.on && off.name == "x.asi");
        set_on(&off, true).unwrap();
        assert!(d.join("x.asi").is_file() && !d.join("x.asi.off").exists());
        // Turning off over an `.off` already there: refused, both kept.
        std::fs::write(d.join("x.asi.off"), b"other").unwrap();
        let both = list(std::slice::from_ref(&d));
        let on = both.iter().find(|m| m.on).unwrap();
        assert!(set_on(on, false).is_err());
        assert_eq!(std::fs::read(d.join("x.asi")).unwrap(), b"mod");
        assert_eq!(std::fs::read(d.join("x.asi.off")).unwrap(), b"other");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A PE32+ file that imports `libs` (and delay-loads `delayed`), as a mod's.
    /// A PE32+ file that imports `libs` and delay-loads `delayed` (of the old kind, by the image's
    /// addresses, with `old`), as a mod's.
    fn pe_of(libs: &[&str], delayed: &[&str], old: bool) -> Vec<u8> {
        let mut b = vec![0u8; 0x400];
        b[..2].copy_from_slice(b"MZ");
        b[0x3c..0x40].copy_from_slice(&64u32.to_le_bytes());
        b[64..68].copy_from_slice(b"PE\0\0");
        let coff = 68;
        b[coff..coff + 2].copy_from_slice(&0x8664u16.to_le_bytes());
        b[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes());
        b[coff + 16..coff + 18].copy_from_slice(&240u16.to_le_bytes());
        let opt = coff + 20;
        b[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        let put = |b: &mut Vec<u8>, at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        // The image at 0x400000, with its 16 directories.
        b[opt + 24..opt + 32].copy_from_slice(&0x40_0000u64.to_le_bytes());
        put(&mut b, opt + 108, 16);
        // One section: at 0x1000 in the image, 0x200 in the file.
        let s = opt + 240;
        put(&mut b, s + 8, 0x200);
        put(&mut b, s + 12, 0x1000);
        put(&mut b, s + 16, 0x200);
        put(&mut b, s + 20, 0x200);
        // Descriptors at 0x1000 (20 bytes each, then an empty one), delay ones at 0x1080 (32), names from 0x1100.
        put(&mut b, opt + 112 + 8, 0x1000);
        if !delayed.is_empty() {
            put(&mut b, opt + 112 + 13 * 8, 0x1080);
        }
        let mut name = 0x1100usize;
        for (base, step, field, list) in [(0x1000usize, 20usize, 12usize, libs), (0x1080, 32, 4, delayed)] {
            for (n, lib) in list.iter().enumerate() {
                let d = base - 0x1000 + 0x200 + n * step;
                let delayed = step == 32;
                if delayed && !old {
                    put(&mut b, d, 1);
                }
                put(&mut b, d + field, if delayed && old { 0x40_0000 + name as u32 } else { name as u32 });
                let at = name - 0x1000 + 0x200;
                b[at..at + lib.len()].copy_from_slice(lib.as_bytes());
                name += lib.len() + 1;
            }
        }
        b
    }

    fn pe(libs: &[&str], delayed: &[&str]) -> Vec<u8> {
        pe_of(libs, delayed, false)
    }

    #[test]
    fn a_pe_files_imports_are_read_and_anything_else_has_none() {
        // The old delay-load kind, by the image's addresses.
        assert_eq!(imports_of(&pe_of(&["a.dll"], &["b.dll"], true)), ["a.dll", "b.dll"]);
        // No 14th directory: no delay-load table read.
        let mut few = pe(&["a.dll"], &["b.dll"]);
        few[88 + 108..88 + 112].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(imports_of(&few), ["a.dll"]);
        // Read from the file where they are, as the list does.
        let d = scratch("pe");
        std::fs::write(d.join("k.asi"), pe(&["ViceHook.dll"], &["x.dll"])).unwrap();
        assert_eq!(imports_in(&d.join("k.asi")), ["vicehook.dll", "x.dll"]);
        assert!(imports_in(&d.join("none.asi")).is_empty());
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(imports_of(&pe(&["ViceHook.dll", "KERNEL32.dll"], &["sdl3.dll"])), ["vicehook.dll", "kernel32.dll", "sdl3.dll"]);
        assert!(imports_of(b"MZ not one").is_empty() && imports_of(b"").is_empty() && imports_of(&[0u8; 4096]).is_empty());
        let mut cut = pe(&["a.dll"], &[]);
        cut.truncate(0x150);
        assert!(imports_of(&cut).is_empty());
    }

    #[test]
    fn vise_off_leaves_kerosene_and_its_vicehook_on() {
        // As the owner's folder: Kerosene.asi imports the ViceHook.dll beside it; VISE in mods\vise
        // with a ViceHook.dll of its own; another mod alone.
        let d = scratch("vise");
        let main = d.join("mods");
        std::fs::create_dir_all(main.join("vise")).unwrap();
        std::fs::create_dir_all(main.join("Kerosene")).unwrap();
        std::fs::write(main.join("Kerosene.asi"), pe(&["ViceHook.dll", "KERNEL32.dll"], &[])).unwrap();
        std::fs::write(main.join("ViceHook.dll"), pe(&["KERNEL32.dll"], &[])).unwrap();
        std::fs::write(main.join("Other.asi"), pe(&["KERNEL32.dll"], &[])).unwrap();
        std::fs::write(main.join("vise").join("vise_core.dll"), b"core").unwrap();
        std::fs::write(main.join("vise").join("ViceHook.dll"), b"vise's own").unwrap();
        let dirs = [main.clone()];
        let shown = |l: &[Mod]| l.iter().map(|m| (m.shown(), m.on)).collect::<Vec<_>>();
        let list = list(&dirs);
        assert_eq!(shown(&list), [("Kerosene.asi".to_owned(), true), ("Other.asi".to_owned(), true), ("ViceHook.dll".to_owned(), true), ("VISE".to_owned(), true)]);
        let vise = list.iter().position(|m| m.script_host).unwrap();
        assert_eq!(list[vise].path(), main.join("vise").join("vise_core.dll"));
        // VISE off: its own file only, renamed as clancy.exe's script host skips it.
        for installed in [Vec::new(), vec![vec![main.join("Kerosene.asi"), main.join("ViceHook.dll")]]] {
            assert_eq!(turned_with(&list, vise, false, &installed), Ok(vec![vise]));
        }
        set_on(&list[vise], false).unwrap();
        assert!(main.join("vise").join("vise_core.dll.off").is_file() && !main.join("vise").join("vise_core.dll").exists());
        assert!(main.join("Kerosene.asi").is_file() && main.join("ViceHook.dll").is_file() && main.join("vise").join("ViceHook.dll").is_file());
        let list = super::list(&dirs);
        assert_eq!(shown(&list), [("Kerosene.asi".to_owned(), true), ("Other.asi".to_owned(), true), ("ViceHook.dll".to_owned(), true), ("VISE".to_owned(), false)]);
        // Kerosene's library by its own switch: kept, Kerosene named (installed by hand or from the catalogue).
        let hook = list.iter().position(|m| m.name == "ViceHook.dll").unwrap();
        let kero = list.iter().position(|m| m.name == "Kerosene.asi").unwrap();
        let catalogue = vec![vec![main.join("Kerosene.asi"), main.join("ViceHook.dll")]];
        for installed in [Vec::new(), catalogue.clone()] {
            assert_eq!(turned_with(&list, hook, false, &installed), Err("Kerosene.asi".into()));
        }
        assert_eq!(used_by(&list, &list[hook]).map(|m| m.name.as_str()), Some("Kerosene.asi"));
        // The script engine's cost on VISE, its library and the mod on it; not on another.
        let costs: Vec<(String, bool)> = list.iter().map(|m| (m.shown(), m.runs_scripts())).collect();
        assert_eq!(costs, [("Kerosene.asi".to_owned(), true), ("Other.asi".to_owned(), false), ("ViceHook.dll".to_owned(), true), ("VISE".to_owned(), true)]);
        assert!(used_by(&list, &list[kero]).is_none());
        // Kerosene off: from the catalogue, its library with it; by hand, it alone.
        assert_eq!(turned_with(&list, kero, false, &catalogue), Ok(vec![kero, hook]));
        assert_eq!(turned_with(&list, kero, false, &[]), Ok(vec![kero]));
        // Another mod installed with the same library and staying on keeps it.
        let both = vec![catalogue[0].clone(), vec![main.join("Other.asi"), main.join("ViceHook.dll")]];
        assert_eq!(turned_with(&list, kero, false, &both), Ok(vec![kero]));
        // On again: the library that was turned off (by an older launcher) comes back with it.
        set_on(&list[hook], false).unwrap();
        set_on(&list[kero], false).unwrap();
        let list = super::list(&dirs);
        let (hook, kero) = (list.iter().position(|m| m.name == "ViceHook.dll").unwrap(), list.iter().position(|m| m.name == "Kerosene.asi").unwrap());
        assert_eq!(turned_with(&list, kero, true, &[]), Ok(vec![hook, kero]));
        // Where one cannot be renamed (its `.off` taken by another file): those done put back.
        std::fs::write(main.join("Kerosene.asi"), b"in the way").unwrap();
        assert!(set_all_on(&list, &[hook, kero], true).is_err());
        assert!(main.join("ViceHook.dll.off").is_file() && !main.join("ViceHook.dll").exists());
        std::fs::remove_file(main.join("Kerosene.asi")).unwrap();
        // The owner's case: Kerosene on, its library off by the old switch: said on the library.
        set_on(&list[kero], true).unwrap();
        let list = super::list(&dirs);
        let hook = list.iter().position(|m| m.name == "ViceHook.dll").unwrap();
        assert!(!list[hook].on && used_by(&list, &list[hook]).is_some_and(|m| m.name == "Kerosene.asi"));
        assert_eq!(turned_with(&list, hook, true, &[]), Ok(vec![hook]));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn vise_is_started_from_the_first_folder_where_it_is_on() {
        let d = scratch("vise-first");
        let (a, b) = (d.join("root"), d.join("bin"));
        for dir in [&a, &b] {
            std::fs::create_dir_all(dir.join("vise")).unwrap();
        }
        std::fs::write(a.join("vise").join("vise_core.dll.off"), b"x").unwrap();
        std::fs::write(b.join("vise").join("vise_core.dll"), b"x").unwrap();
        std::fs::create_dir_all(d.join("c").join("vise").join("vise_core.dll")).unwrap();
        let l = list(&[a.clone(), b.clone(), d.join("c")]);
        assert_eq!(l.iter().map(|m| (m.on, m.shadowed_by.is_some())).collect::<Vec<_>>(), [(false, false), (true, false)], "a folder named so is no file");
        std::fs::rename(a.join("vise").join("vise_core.dll.off"), a.join("vise").join("vise_core.dll")).unwrap();
        let l = list(&[a.clone(), b.clone()]);
        assert_eq!(l[1].shadowed_by.as_deref(), Some(a.as_path()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn failures_are_read_from_the_loaders_lines() {
        let log = "2026-12-11T10:00:00.000000Z  INFO clancy::mods: mod loaded mod_name=good path=C:\\C\\mods\\good.asi\n\
                   2026-12-11T10:00:00.000000Z  WARN clancy::mods: mod failed to load mod_name=bad one path=C:\\My Games\\C\\mods\\bad one.dll error=193\n\
                   Mod bad one did not load (Windows error 193): running without it.\n\
                   Mod other did not load (Windows error 126): running without it.\n\
                   \u{1b}[2m2026\u{1b}[0m \u{1b}[33m WARN\u{1b}[0m \u{1b}[2mclancy::mods\u{1b}[0m: mod failed to load \u{1b}[3mmod_name\u{1b}[0m\u{1b}[2m=\u{1b}[0mcolour \u{1b}[3mpath\u{1b}[0m\u{1b}[2m=\u{1b}[0mD:\\m\\colour.asi \u{1b}[3merror\u{1b}[0m\u{1b}[2m=\u{1b}[0m5\n";
        let f = failures(log);
        assert_eq!(
            f,
            vec![
                Failure { path: Some(PathBuf::from(r"C:\My Games\C\mods\bad one.dll")), stem: "bad one".into(), code: 193 },
                Failure { path: None, stem: "other".into(), code: 126 },
                Failure { path: Some(PathBuf::from(r"D:\m\colour.asi")), stem: "colour".into(), code: 5 },
            ]
        );
        let m = |dir: &str, name: &str| Mod { dir: PathBuf::from(dir), name: name.into(), on: true, size: 1, modified: None, shadowed_by: None, script_host: false, imports: Vec::new(), version: None };
        assert_eq!(failure_of(&m(r"C:\My Games\C\mods", "Bad One.dll"), &f).map(|f| f.code), Some(193));
        assert_eq!(failure_of(&m(r"C:\elsewhere", "bad one.dll"), &f), None, "another file of the name");
        assert_eq!(failure_of(&m(r"C:\x", "other.asi"), &f).map(|f| f.code), Some(126), "by name where no path is given");
        assert_eq!(failure_of(&m(r"C:\x", "good.asi"), &f), None);
        assert_eq!(failure_of(&Mod { on: false, ..m(r"C:\x", "other.asi") }, &f), None, "turned off since");
    }

    #[test]
    fn extract_version_token_normalizes_filenames_and_manifests() {
        assert_eq!(extract_version_token("Homestead-0.5.3.zip").as_deref(), Some("v0.5.3"));
        assert_eq!(extract_version_token("Homestead 0.5.3 | bc3a84451d9134eb").as_deref(), Some("v0.5.3"));
        assert_eq!(extract_version_token("x3GPS-v0.4.0.zip").as_deref(), Some("v0.4.0"));
        assert_eq!(extract_version_token("Mod_V1.2.3-beta.1.zip").as_deref(), Some("v1.2.3-beta.1"));
        assert_eq!(extract_version_token("MyMod-2.0.zip").as_deref(), Some("v2.0"));
        assert_eq!(extract_version_token("NoVersionHere.zip"), None);
    }

    #[test]
    fn file_version_reads_system_dll_and_ignores_plain_bytes() {
        let system = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let ver = file_version(&system.join("System32").join("kernel32.dll"));
        assert!(ver.as_deref().is_some_and(|v| v.starts_with('v') && v.contains('.')), "{ver:?}");
        let d = scratch("ver");
        let fake = d.join("fake.dll");
        std::fs::write(&fake, b"not a pe").unwrap();
        assert_eq!(file_version(&fake), None);
        let sub = d.join("Homestead");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("MANIFEST.txt"), "Homestead 0.5.3 | bc3a8445\n").unwrap();
        assert_eq!(companion_version(&d, "homestead.dll").as_deref(), Some("v0.5.3"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn list_scans_packages_subfolders_one_level_deep_and_ignores_nested_helper_dlls() {
        let d = scratch("packages");
        let pkg = d.join("packages").join("vicex");
        let nested = pkg.join("vicex");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(d.join("top.asi"), b"1").unwrap();
        std::fs::write(pkg.join("vicex.dll"), b"2").unwrap();
        std::fs::write(nested.join("vicex_core.dll"), b"3").unwrap();
        let found = list(std::slice::from_ref(&d));
        let names: Vec<&str> = found.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["top.asi", "vicex.dll"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
