//! The phone's photos, kept on the PC too.
//!
//! A photo the player saves with the in-game phone is written by the title
//! into its persistent local storage (`storage`, a virtual drive of
//! `files`) as `GA411_<n>`: a save container (`ASAV` header) holding the
//! whole photo as a JPEG, then padding. A cropped copy goes beside it as
//! `GA811_<n>`; only the whole photo is kept. The title names the file
//! from the start and writes it in place (no temporary file, no rename in
//! the logs of 18/12); a rename onto such a name is watched all the same.
//!
//! When the title opens such a file for writing ([`opened_for_writing`],
//! from the open hooks of `files`), a thread of ours waits for the title to
//! be done with it (no handle of the title's may write it any more), reads
//! the JPEG out of it as the title wrote it (no new encoding: the game's
//! own picture, its filter in) and writes it into the photo mode's folder
//! (`CLANCY_PHOTOS`) as `<date and time>-phone.jpg`. The title's file is
//! only read. `CLANCY_PHONE_PHOTOS=0` turns this off.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The start of the name of a whole photo's file (`GA411_<n>`).
const FULL_PHOTO: &[u8] = b"GA411_";

/// The smallest and largest JPEG taken as a photo: a picture of the
/// phone's (960x536 at 16:9) is some 60 KiB.
const MIN_JPEG: usize = 128;
const MAX_JPEG: usize = 32 << 20;

/// The largest file read for one (the title's are 318,580 bytes).
const MAX_FILE: u64 = 64 << 20;

/// How often the file is looked at while the title writes it, and for how
/// long before the photo is given up.
const POLL: Duration = Duration::from_millis(100);
const GIVE_UP: Duration = Duration::from_secs(30);

/// Files of the title's being waited for, so a second open for writing of
/// the same file does not start a second wait.
static PENDING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Hashes of the JPEGs saved in this run: the same picture written again
/// is not saved twice.
static SAVED: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// `CLANCY_PHONE_PHOTOS`: on unless set to an off word. Read once.
fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let name = "CLANCY_PHONE_PHOTOS";
        let on = std::env::var_os(name).is_none() || clancy_core::switch::on(name);
        tracing::info!(
            on,
            "phone photos: copied as JPEG files into the photo folder (CLANCY_PHONE_PHOTOS)"
        );
        on
    })
}

/// Whether the file at `path` (UTF-16, a NUL at the end or not) is a whole
/// phone photo: its name, the part after the last separator, starts with
/// `GA411_` and goes on. Case is ignored, as the host's file system does.
pub(crate) fn is_full_photo(path: &[u16]) -> bool {
    let path = path.strip_suffix(&[0]).unwrap_or(path);
    let name = match path.iter().rposition(|&c| c == u16::from(b'\\') || c == u16::from(b'/')) {
        Some(at) => &path[at + 1..],
        None => path,
    };
    name.len() > FULL_PHOTO.len()
        && name
            .iter()
            .zip(FULL_PHOTO)
            .all(|(&c, &want)| u8::try_from(c).is_ok_and(|c| c.eq_ignore_ascii_case(&want)))
}

/// Whether a `CreateFile` access mask may write.
pub(crate) fn access_writes(access: u32) -> bool {
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_ALL: u32 = 0x1000_0000;
    const FILE_WRITE_DATA: u32 = 0x2;
    const FILE_APPEND_DATA: u32 = 0x4;
    access & (GENERIC_WRITE | GENERIC_ALL | FILE_WRITE_DATA | FILE_APPEND_DATA) != 0
}

/// Whether a C runtime `fopen` mode (`"wb"`, `"r+b"`, `"a, ccs=UTF-8"`)
/// may write: `w`, `a` or `+` before any `,`. As bytes, or UTF-16 units.
pub(crate) fn mode_writes<C: Copy + Into<u32>>(mode: &[C]) -> bool {
    mode.iter()
        .map(|&c| c.into())
        .take_while(|&c| c != 0 && c != u32::from(b','))
        .any(|c| c == u32::from(b'w') || c == u32::from(b'a') || c == u32::from(b'+'))
}

/// Whether `_open` flags may write: `_O_WRONLY`, `_O_RDWR`, `_O_APPEND`,
/// `_O_CREAT` or `_O_TRUNC`.
pub(crate) fn flags_write(flags: i32) -> bool {
    flags & (0x1 | 0x2 | 0x8 | 0x100 | 0x200) != 0
}

/// Whether a C++ `ios_base::openmode` may write: `out`, `app` or `trunc`.
pub(crate) fn openmode_writes(mode: i32) -> bool {
    mode & (0x2 | 0x8 | 0x10) != 0
}

/// The title opened (or renamed onto) the host file `path` (UTF-16, NUL
/// at the end) to write it. For anything but a whole phone photo this is
/// a look at the name and nothing else; for one, a thread of ours is
/// started to keep the photo once the title is done with the file. The
/// title's last error is left as its call set it.
pub(crate) fn opened_for_writing(path: &[u16]) {
    use windows_sys::Win32::Foundation::{GetLastError, SetLastError};
    if !is_full_photo(path) {
        return;
    }
    // SAFETY: plain calls.
    let error = unsafe { GetLastError() };
    watch(path);
    // SAFETY: plain call.
    unsafe { SetLastError(error) };
}

fn watch(path: &[u16]) {
    if !on() {
        return;
    }
    let path = path.strip_suffix(&[0]).unwrap_or(path);
    let path = PathBuf::from(OsString::from_wide(path));
    {
        let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        if pending.contains(&path) {
            return;
        }
        pending.push(path.clone());
    }
    let waited = path.clone();
    let wait = move || {
        lower_priority();
        keep_when_written(&waited);
        PENDING.lock().unwrap_or_else(|e| e.into_inner()).retain(|p| p != &waited);
    };
    if let Err(error) = std::thread::Builder::new().name("phone photo".into()).spawn(wait) {
        PENDING.lock().unwrap_or_else(|e| e.into_inner()).retain(|p| p != &path);
        tracing::warn!(%error, "phone photo: not copied; no thread for it");
    }
}

fn lower_priority() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    // SAFETY: plain call on our own thread.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
}

/// The name of the title's file, for the log.
fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// Waits for the title to be done writing `path`, then keeps its JPEG.
fn keep_when_written(path: &Path) {
    let start = Instant::now();
    loop {
        std::thread::sleep(POLL);
        match read_when_closed(path) {
            Ok(Some(bytes)) => {
                if let Some(jpeg) = embedded_jpeg(&bytes) {
                    save(jpeg, path);
                    return;
                }
                // Not whole yet: the title may write it again.
            }
            Ok(None) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                tracing::debug!(file = %file_name(path), "phone photo: not copied; the title removed its file");
                return;
            }
            Err(error) => {
                tracing::warn!(file = %file_name(path), %error, "phone photo: not copied; its file could not be read");
                return;
            }
        }
        if start.elapsed() >= GIVE_UP {
            tracing::warn!(
                file = %file_name(path),
                seconds = GIVE_UP.as_secs(),
                "phone photo: not copied; its file held no whole JPEG in time"
            );
            return;
        }
    }
}

/// The file's bytes, or `None` while a handle may still write it. It is
/// opened denying writes, so it fails while the title holds it open for
/// writing, and nothing changes it while it is read (a moment: the
/// title's files are some 300 KiB). Reads and deletes are let through.
fn read_when_closed(path: &Path) -> io::Result<Option<Vec<u8>>> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .open(path);
    let file = match file {
        Ok(file) => file,
        Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => return Ok(None),
        Err(error) => return Err(error),
    };
    let len = file.metadata()?.len();
    if len > MAX_FILE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{len} bytes, more than a photo's file")));
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(MAX_FILE).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

fn hash(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// Writes `jpeg` (from the title's file `source`) into the photo folder.
fn save(jpeg: &[u8], source: &Path) {
    let digest = hash(jpeg);
    {
        let saved = SAVED.lock().unwrap_or_else(|e| e.into_inner());
        if saved.contains(&digest) {
            tracing::debug!(file = %file_name(source), "phone photo: not copied again; the same picture was copied before");
            return;
        }
    }
    let folder = clancy_gpu::capture::photo_folder();
    if let Err(error) = std::fs::create_dir_all(&folder) {
        tracing::warn!(%error, path = %folder.display(), "phone photo: not copied; the folder could not be made");
        return;
    }
    match write_new(&folder, &clancy_gpu::capture::photo_stem_now(), jpeg) {
        Ok(path) => {
            SAVED.lock().unwrap_or_else(|e| e.into_inner()).push(digest);
            tracing::info!(
                path = %path.display(),
                from = %file_name(source),
                bytes = jpeg.len(),
                "phone photo: saved"
            );
        }
        Err(error) => {
            tracing::warn!(%error, path = %folder.display(), "phone photo: not copied");
        }
    }
}

/// The `n`th name (from 1) for a phone photo of the name `stem`:
/// `<stem>-phone.jpg`, then `<stem>-phone (2).jpg` and on, as the photo
/// mode counts photos of the same second.
fn phone_photo_name(stem: &str, n: u32) -> String {
    if n <= 1 { format!("{stem}-phone.jpg") } else { format!("{stem}-phone ({n}).jpg") }
}

/// Writes `bytes` as a new file in `folder` under the first name of
/// [`phone_photo_name`] not taken; a file there is never replaced. A
/// write that fails takes away the file it made.
fn write_new(folder: &Path, stem: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    for n in 1..=1000 {
        let path = folder.join(phone_photo_name(stem, n));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(bytes) {
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return Err(error);
                }
                return Ok(path);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "every name of this second is taken"))
}

/// The JPEG inside `data`: from the first start of image (`FF D8 FF`)
/// through the end of image (`FF D9`) that closes it, found by walking its
/// segments and scans (an end inside a segment, such as an embedded
/// thumbnail's, or in the padding after it, is not taken). `None` when
/// there is none, it is cut short or malformed, or its size is not a
/// photo's.
pub(crate) fn embedded_jpeg(data: &[u8]) -> Option<&[u8]> {
    let start = data.windows(3).position(|w| w == [0xFF, 0xD8, 0xFF])?;
    let len = jpeg_len(&data[start..])?;
    let jpeg = &data[start..start + len];
    (MIN_JPEG..=MAX_JPEG).contains(&jpeg.len()).then_some(jpeg)
}

/// The length of the JPEG that starts `j` (its start of image), through
/// its end of image; it must hold a frame and a scan.
fn jpeg_len(j: &[u8]) -> Option<usize> {
    let mut i = 2;
    let (mut frame, mut scan) = (false, false);
    loop {
        if *j.get(i)? != 0xFF {
            return None;
        }
        // Fill bytes may come before a marker.
        while *j.get(i)? == 0xFF {
            i += 1;
        }
        let code = j[i];
        i += 1;
        match code {
            0xD9 => return (frame && scan).then_some(i),
            // A second start of image outside any segment.
            0xD8 => return None,
            // Markers with no segment.
            0x01 | 0xD0..=0xD7 => {}
            _ => {
                let len = usize::from(u16::from_be_bytes([*j.get(i)?, *j.get(i + 1)?]));
                if len < 2 || i + len > j.len() {
                    return None;
                }
                i += len;
                if matches!(code, 0xC0..=0xCF) && !matches!(code, 0xC4 | 0xC8 | 0xCC) {
                    frame = true;
                }
                if code == 0xDA {
                    if !frame {
                        return None;
                    }
                    scan = true;
                    // Entropy-coded data, up to the next marker: `FF 00` is
                    // a data byte, `FF D0`..`FF D7` restarts.
                    loop {
                        let at = i + j.get(i..)?.iter().position(|&b| b == 0xFF)?;
                        match *j.get(at + 1)? {
                            0x00 | 0xD0..=0xD7 => i = at + 2,
                            _ => {
                                i = at;
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// A small baseline JPEG's structure: an APP0, a frame, a Huffman
    /// table, a scan whose data holds stuffed bytes and a restart, then the
    /// end. `extra` goes into an APP1 segment (an embedded thumbnail).
    fn jpeg(extra: &[u8]) -> Vec<u8> {
        let mut j = vec![0xFF, 0xD8];
        let segment = |j: &mut Vec<u8>, code: u8, body: &[u8]| {
            j.extend([0xFF, code]);
            j.extend(u16::try_from(body.len() + 2).unwrap().to_be_bytes());
            j.extend(body);
        };
        segment(&mut j, 0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        if !extra.is_empty() {
            segment(&mut j, 0xE1, extra);
        }
        segment(&mut j, 0xC0, &[8, 0, 16, 0, 16, 1, 1, 0x11, 0]);
        segment(&mut j, 0xC4, &[0; 20]);
        segment(&mut j, 0xDA, &[1, 1, 0, 0, 63, 0]);
        for k in 0..100u8 {
            j.extend([k, 0x12, 0xFF, 0x00, 0x34]);
            if k == 50 {
                j.extend([0xFF, 0xD3]);
            }
        }
        j.extend([0xFF, 0xD9]);
        j
    }

    /// As the title's file: a header, the JPEG, then padding.
    fn container(jpeg: &[u8], padding: &[u8]) -> Vec<u8> {
        let mut file = b"ASAV\x02\0\0\0\x05\0\0\0\x01\0\0\0".to_vec();
        file.resize(396, 0);
        file.extend(jpeg);
        file.extend(padding);
        file
    }

    #[test]
    fn the_jpeg_is_taken_from_its_start_through_its_end_out_of_the_container() {
        let j = jpeg(&[]);
        let file = container(&j, &[0; 4096]);
        assert_eq!(embedded_jpeg(&file), Some(&j[..]));
        // Padding that is not zeros, an end of image in it too.
        let file = container(&j, &[0xFF, 0xD9, 0xAB, 0xFF, 0xD9, 0x00]);
        assert_eq!(embedded_jpeg(&file), Some(&j[..]));
        // With nothing around it.
        assert_eq!(embedded_jpeg(&j), Some(&j[..]));
    }

    #[test]
    fn an_embedded_thumbnail_is_part_of_the_photo_not_its_end() {
        let thumb = jpeg(&[]);
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend(&thumb);
        let j = jpeg(&app1);
        let file = container(&j, &[0; 64]);
        let found = embedded_jpeg(&file).unwrap();
        assert_eq!(found, &j[..]);
        assert!(found.len() > thumb.len() * 2 - 64);
    }

    #[test]
    fn a_cut_short_jpeg_is_none() {
        let j = jpeg(&[]);
        // Without its end of image, in a padded file and at the file's end.
        assert_eq!(embedded_jpeg(&container(&j[..j.len() - 2], &[0; 256])), None);
        assert_eq!(embedded_jpeg(&container(&j[..j.len() - 2], &[])), None);
        // Cut in its scan, in a segment, in a length.
        for cut in [j.len() - 40, 200, 30, 21, 5] {
            assert_eq!(embedded_jpeg(&container(&j[..cut], &[])), None, "cut at {cut}");
        }
        // A thumbnail whole but the photo cut: its end is not taken.
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend(jpeg(&[]));
        let j = jpeg(&app1);
        assert_eq!(embedded_jpeg(&container(&j[..j.len() - 300], &[])), None);
    }

    #[test]
    fn no_start_of_image_or_no_end_is_none() {
        let j = jpeg(&[]);
        assert_eq!(embedded_jpeg(&container(&j[2..], &[0; 64])), None);
        assert_eq!(embedded_jpeg(&[0u8; 4096]), None);
        assert_eq!(embedded_jpeg(&[]), None);
        // An end of image with no frame or scan before it.
        let mut bare = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, 0xD9];
        bare.resize(400, 0);
        assert_eq!(embedded_jpeg(&bare), None);
        // A segment that runs past the data.
        let mut long = vec![0xFF, 0xD8, 0xFF, 0xE0, 0xFF, 0xF0];
        long.resize(400, 0);
        assert_eq!(embedded_jpeg(&long), None);
    }

    #[test]
    fn a_jpeg_too_small_for_a_photo_is_none() {
        let tiny = [
            0xFF, 0xD8, 0xFF, 0xC0, 0, 2, 0xFF, 0xDA, 0, 2, 1, 2, 3, 0xFF, 0xD9,
        ];
        assert_eq!(jpeg_len(&tiny), Some(tiny.len()));
        assert_eq!(embedded_jpeg(&tiny), None);
    }

    #[test]
    fn only_the_whole_photos_files_match() {
        assert!(is_full_photo(&utf16(r"C:\x\storage\GA411_131331527")));
        assert!(is_full_photo(&utf16(r"\\?\C:\x\storage\GA411_94161556")));
        assert!(is_full_photo(&utf16("C:/x/storage/ga411_1")));
        assert!(is_full_photo(&utf16("GA411_1")));
        let mut nul = utf16(r"C:\s\GA411_7");
        nul.push(0);
        assert!(is_full_photo(&nul));
        for no in [
            r"C:\x\storage\GA811_131331527",
            r"C:\x\storage\GA411_",
            r"C:\x\storage\GA411",
            r"C:\x\storage\XGA411_1",
            r"C:\x\GA411_1\settings",
            r"C:\x\storage\GA41_1",
            "",
        ] {
            assert!(!is_full_photo(&utf16(no)), "{no}");
        }
    }

    #[test]
    fn the_opens_that_write() {
        assert!(access_writes(0x4000_0000));
        assert!(access_writes(0xC000_0000));
        assert!(access_writes(0x1000_0000));
        assert!(access_writes(0x2));
        assert!(!access_writes(0x8000_0000));
        assert!(!access_writes(0x0012_0089)); // FILE_GENERIC_READ
        for mode in ["wb", "w", "r+b", "ab", "a+", "w, ccs=UTF-8"] {
            assert!(mode_writes(mode.as_bytes()), "{mode}");
            assert!(mode_writes(&utf16(mode)), "{mode}");
        }
        for mode in ["rb", "r", "r, ccs=UTF-8", ""] {
            assert!(!mode_writes(mode.as_bytes()), "{mode}");
        }
        assert!(mode_writes(b"wb\0r"));
        assert!(!mode_writes(b"rb\0w"));
        assert!(flags_write(0x8001)); // _O_WRONLY | _O_BINARY
        assert!(flags_write(0x0302)); // _O_RDWR | _O_CREAT | _O_TRUNC
        assert!(!flags_write(0x8000)); // _O_RDONLY | _O_BINARY
        assert!(openmode_writes(0x2 | 0x20)); // out | binary
        assert!(openmode_writes(0x8));
        assert!(!openmode_writes(0x1 | 0x20)); // in | binary
    }

    #[test]
    fn photos_are_named_like_the_photo_modes_and_never_replace_a_file() {
        assert_eq!(phone_photo_name("Clancy 2026-12-18 01-34-21", 1), "Clancy 2026-12-18 01-34-21-phone.jpg");
        assert_eq!(phone_photo_name("Clancy 2026-12-18 01-34-21", 2), "Clancy 2026-12-18 01-34-21-phone (2).jpg");
        let stem = clancy_gpu::capture::photo_stem_now();
        assert!(stem.starts_with("Clancy 2"), "{stem}");
        assert!(!stem.contains(['\\', '/', ':']), "{stem}");

        let folder = std::env::temp_dir().join(format!("clancy-phonephoto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let first = write_new(&folder, &stem, b"one").unwrap();
        let second = write_new(&folder, &stem, b"two").unwrap();
        let third = write_new(&folder, &stem, b"three").unwrap();
        assert_eq!(first, folder.join(format!("{stem}-phone.jpg")));
        assert_eq!(second, folder.join(format!("{stem}-phone (2).jpg")));
        assert_eq!(third, folder.join(format!("{stem}-phone (3).jpg")));
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 3);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_file_held_open_for_writing_is_waited_for() {
        let folder = std::env::temp_dir().join(format!("clancy-phonephoto-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("GA411_1");
        let j = jpeg(&[]);
        let mut writer = std::fs::File::create(&path).unwrap();
        writer.write_all(&container(&j, &[0; 16])).unwrap();
        assert!(read_when_closed(&path).unwrap().is_none());
        drop(writer);
        let bytes = read_when_closed(&path).unwrap().unwrap();
        assert_eq!(embedded_jpeg(&bytes), Some(&j[..]));
        // A reader of the title's is no obstacle.
        let reader = std::fs::File::open(&path).unwrap();
        assert!(read_when_closed(&path).unwrap().is_some());
        drop(reader);
        assert_eq!(
            read_when_closed(&folder.join("GA411_2")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
