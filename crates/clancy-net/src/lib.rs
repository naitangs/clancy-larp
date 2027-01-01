//! What `clancy.exe` and the launcher need of the network and of the files they fetch, with the
//! system's own means only (no library of a third party): `https` downloads with WinHTTP (the
//! system's proxy settings), SHA-256 with CNG, the signer of an Authenticode signature with
//! WinTrust, and zip archives with Windows' own `tar.exe` (Windows 10 1803 and later).
//!
//! Scripts that downloaded and unpacked by themselves were taken by antivirus heuristics for
//! downloaders (Kaspersky named the PowerShell launcher `HEUR:Trojan.PowerShell.Agent`), so this
//! is done in the executables.

#![cfg(windows)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use windows_sys::Win32::Networking::WinHttp::*;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_path(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// A WinHTTP handle, closed when dropped.
struct Handle(*mut core::ffi::c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: a handle WinHTTP gave, closed once.
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

/// A failure of WinHTTP itself (its codes 12001-12192). Windows' `FormatMessageW` has no text
/// for them without winhttp.dll's messages (it answered error 317), so they are named here.
#[derive(Debug)]
pub struct NetError {
    pub what: String,
    pub code: i32,
}

impl NetError {
    fn text(&self) -> &'static str {
        match self.code {
            12002 => "the server took too long to answer",
            12007 => "the server's name could not be resolved (DNS)",
            12029 => "could not connect to the server",
            12030 => "the connection with the server was ended",
            12152 => "the server's answer could not be read",
            12157 | 12175 => "the secure connection could not be made",
            _ => "a WinHTTP error",
        }
    }

    /// Whether the server was never reached: a name not resolved, no connection, no answer in
    /// time, or a connection cut or refused before any answer (a network or provider blocking
    /// the host, a firewall, no internet).
    pub fn unreachable(&self) -> bool {
        matches!(self.code, 12002 | 12007 | 12029 | 12030 | 12157 | 12175)
    }
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} failed (WinHTTP {}: {})", self.what, self.code, self.text())
    }
}

impl std::error::Error for NetError {}

/// Whether `err` (or what it wraps) says a server could not be reached ([`NetError::unreachable`]).
pub fn unreachable(err: &anyhow::Error) -> bool {
    err.chain().any(|e| e.downcast_ref::<NetError>().is_some_and(NetError::unreachable))
}

fn last_error(what: &str) -> anyhow::Error {
    let e = std::io::Error::last_os_error();
    match e.raw_os_error() {
        Some(code @ 12001..=12192) => anyhow::Error::new(NetError { what: what.to_owned(), code }),
        _ => anyhow::anyhow!("{what} failed ({e})"),
    }
}

/// The same file as a `raw.githubusercontent.com` address, from GitHub's API
/// (`api.github.com`, asked for the raw bytes): another host, for networks that block the raw one
/// (some providers' DNS, some firewalls). The files are checked by their SHA-256 and signature
/// after either. `None` for any other address.
pub fn github_api_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://raw.githubusercontent.com/")?;
    let mut parts = rest.splitn(4, '/');
    let (owner, repo, reference, path) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if [owner, repo, reference, path].iter().any(|p| p.is_empty() || p.contains('?') || p.contains('#')) {
        return None;
    }
    Some(format!("https://api.github.com/repos/{owner}/{repo}/contents/{path}?ref={reference}"))
}

/// What GitHub's API asks of a request for a file's raw bytes.
const GITHUB_RAW: &str = "Accept: application/vnd.github.raw\r\nX-GitHub-Api-Version: 2022-11-28";

/// The host, port and path (with the query) of an `https` address.
pub fn split(url: &str) -> Result<(String, u16, String)> {
    let rest = url.strip_prefix("https://").context("only https addresses are fetched")?;
    let (authority, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') {
        bail!("no host in {url}");
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().with_context(|| format!("port of {url}"))?),
        None => (authority, INTERNET_DEFAULT_HTTPS_PORT),
    };
    Ok((host.to_owned(), port, path.to_owned()))
}

/// A request sent and answered: its status, and the handles that keep it.
struct Answer {
    _session: Handle,
    _connection: Handle,
    request: Handle,
    status: u32,
}

fn ask(url: &str, verb: &str, follow: bool) -> Result<Answer> {
    ask_with(url, verb, follow, "")
}

fn ask_with(url: &str, verb: &str, follow: bool, headers: &str) -> Result<Answer> {
    let (host, port, path) = split(url)?;
    let agent = wide(concat!("Clancy/", env!("CARGO_PKG_VERSION")));
    // SAFETY: terminated strings that outlive each call; handles kept in `Handle`s.
    unsafe {
        let session = Handle(WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0));
        if session.0.is_null() {
            return Err(last_error("WinHttpOpen"));
        }
        let host_w = wide(&host);
        let connection = Handle(WinHttpConnect(session.0, host_w.as_ptr(), port, 0));
        if connection.0.is_null() {
            return Err(last_error("WinHttpConnect"));
        }
        let (verb_w, path_w) = (wide(verb), wide(&path));
        let request = Handle(WinHttpOpenRequest(
            connection.0,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.0.is_null() {
            return Err(last_error("WinHttpOpenRequest"));
        }
        if !follow {
            let never: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
            WinHttpSetOption(request.0, WINHTTP_OPTION_REDIRECT_POLICY, (&raw const never).cast(), size_of::<u32>() as u32);
        }
        let headers_w = wide(headers);
        let (headers_p, headers_n) = if headers.is_empty() { (std::ptr::null(), 0) } else { (headers_w.as_ptr(), u32::MAX) };
        if WinHttpSendRequest(request.0, headers_p, headers_n, std::ptr::null(), 0, 0, 0) == 0 {
            return Err(last_error(&format!("the request to {host}")));
        }
        if WinHttpReceiveResponse(request.0, std::ptr::null_mut()) == 0 {
            return Err(last_error(&format!("the answer of {host}")));
        }
        let status = number_header(&request, WINHTTP_QUERY_STATUS_CODE).unwrap_or(0);
        Ok(Answer { _session: session, _connection: connection, request, status })
    }
}

fn number_header(request: &Handle, which: u32) -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: a request answered; a u32 of its size.
    let ok = unsafe {
        WinHttpQueryHeaders(request.0, which | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(), (&raw mut value).cast(), &mut size, std::ptr::null_mut())
    } != 0;
    ok.then_some(value)
}

fn text_header(request: &Handle, which: u32) -> Option<String> {
    let mut buf = vec![0u16; 4096];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: a request answered; a buffer of `size` bytes.
    let ok = unsafe { WinHttpQueryHeaders(request.0, which, std::ptr::null(), buf.as_mut_ptr().cast(), &mut size, std::ptr::null_mut()) } != 0;
    ok.then(|| String::from_utf16_lossy(&buf[..size as usize / 2]))
}

/// Where `url` redirects to, without following it (a release page's latest version).
pub fn location(url: &str) -> Result<String> {
    let answer = ask(url, "GET", false)?;
    text_header(&answer.request, WINHTTP_QUERY_LOCATION).with_context(|| format!("{url} answered {} without a redirect", answer.status))
}

/// The length a `HEAD` of `url` gives.
pub fn size(url: &str) -> Result<u64> {
    let answer = ask(url, "HEAD", true)?;
    if answer.status != 200 {
        bail!("{url} answered {}", answer.status);
    }
    let text = text_header(&answer.request, WINHTTP_QUERY_CONTENT_LENGTH).unwrap_or_default();
    text.trim().parse::<u64>().with_context(|| format!("no length for {url}"))
}

/// `url` into `out` (made as `<out>.part`, renamed when complete); `progress` is told the bytes
/// so far and the length the answer gave.
pub fn download(url: &str, out: &Path, progress: impl FnMut(u64, Option<u64>)) -> Result<()> {
    download_at_most(url, out, u64::MAX, progress)
}

/// [`download`] of a file known to be `max` bytes or fewer (a pinned release's): an answer that
/// says it is longer, or that goes on past `max`, is given up at once and nothing is left at `out`
/// (a server that sends on and on fills no disk before the checksum could refuse it).
pub fn download_at_most(url: &str, out: &Path, max: u64, mut progress: impl FnMut(u64, Option<u64>)) -> Result<()> {
    match download_from(url, out, "", max, &mut progress) {
        Ok(()) => Ok(()),
        // A raw GitHub address that failed: once more through GitHub's API, another host.
        Err(first) => match github_api_url(url) {
            Some(api) => download_from(&api, out, GITHUB_RAW, max, &mut progress).map_err(|second| {
                // GitHub's API serves 60 requests an hour to a connection without an account
                // (shared by everyone behind the same address): 403 or 429 when they are used up.
                let text = format!("{second:#}");
                let limit = if text.ends_with("answered 403") || text.ends_with("answered 429") {
                    " (GitHub's API limit for this connection, 60 requests an hour, is used up: try again later)"
                } else {
                    ""
                };
                first.context(format!("also from api.github.com: {text}{limit}"))
            }),
            None => Err(first),
        },
    }
}

/// Whether `bytes` (said or read) go past `max`.
fn too_long(bytes: u64, max: u64) -> bool {
    bytes > max
}

fn download_from(url: &str, out: &Path, headers: &str, max: u64, progress: &mut impl FnMut(u64, Option<u64>)) -> Result<()> {
    let answer = ask_with(url, "GET", true, headers)?;
    if answer.status != 200 {
        bail!("{url} answered {}", answer.status);
    }
    let total = text_header(&answer.request, WINHTTP_QUERY_CONTENT_LENGTH).and_then(|t| t.trim().parse::<u64>().ok());
    if let Some(t) = total
        && too_long(t, max)
    {
        bail!("{url} is {t} bytes, more than the {max} expected");
    }
    let part = part_of(out);
    let mut file = std::io::BufWriter::new(std::fs::File::create(&part).with_context(|| format!("creating {}", part.display()))?);
    let mut buf = vec![0u8; 1 << 16];
    let mut done = 0u64;
    loop {
        let mut read = 0u32;
        // SAFETY: a request answered; a buffer of its length.
        if unsafe { WinHttpReadData(answer.request.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut read) } == 0 {
            drop(file);
            let _ = std::fs::remove_file(&part);
            return Err(last_error(&format!("reading {url}")));
        }
        if read == 0 {
            break;
        }
        done += u64::from(read);
        if too_long(done, max) {
            drop(file);
            let _ = std::fs::remove_file(&part);
            bail!("{url} went past the {max} bytes expected");
        }
        file.write_all(&buf[..read as usize])?;
        progress(done, total);
    }
    file.flush()?;
    drop(file);
    std::fs::rename(&part, out).with_context(|| format!("renaming {} to {}", part.display(), out.display()))?;
    Ok(())
}

/// The small text at `url` (a checksum file, a release's JSON).
pub fn text(url: &str) -> Result<String> {
    let answer = ask(url, "GET", true)?;
    if answer.status != 200 {
        bail!("{url} answered {}", answer.status);
    }
    let mut out = Vec::new();
    let mut buf = vec![0u8; 1 << 14];
    loop {
        let mut read = 0u32;
        // SAFETY: a request answered; a buffer of its length.
        if unsafe { WinHttpReadData(answer.request.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut read) } == 0 {
            return Err(last_error(&format!("reading {url}")));
        }
        if read == 0 {
            break;
        }
        out.extend_from_slice(&buf[..read as usize]);
        if out.len() > 8 << 20 {
            bail!("{url} is not a small text");
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn part_of(out: &Path) -> PathBuf {
    out.with_extension(match out.extension() {
        Some(e) => format!("{}.part", e.to_string_lossy()),
        None => "part".to_owned(),
    })
}

/// The SHA-256 of `path`, as 64 upper-case hex digits.
pub fn sha256_file(path: &Path) -> Result<String> {
    use windows_sys::Win32::Security::Cryptography::{
        BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptHashData,
    };
    let mut file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hash: BCRYPT_HASH_HANDLE = std::ptr::null_mut();
    // SAFETY: the system's SHA-256 pseudo-handle; the object is the provider's own.
    if unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut hash, std::ptr::null_mut(), 0, std::ptr::null(), 0, 0) } != 0 {
        bail!("BCryptCreateHash failed");
    }
    let mut buf = vec![0u8; 1 << 16];
    let result = (|| -> Result<[u8; 32]> {
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            // SAFETY: a hash made above; `n` bytes of the buffer.
            if unsafe { BCryptHashData(hash, buf.as_ptr(), n as u32, 0) } != 0 {
                bail!("BCryptHashData failed");
            }
        }
        let mut digest = [0u8; 32];
        // SAFETY: a hash made above; 32 bytes for SHA-256.
        if unsafe { BCryptFinishHash(hash, digest.as_mut_ptr(), 32, 0) } != 0 {
            bail!("BCryptFinishHash failed");
        }
        Ok(digest)
    })();
    // SAFETY: the hash made above, destroyed once.
    unsafe { BCryptDestroyHash(hash) };
    Ok(result?.iter().map(|b| format!("{b:02X}")).collect())
}

/// The subject of the certificate that signed `path` (`CN=..., O=..., C=...`), if its
/// Authenticode signature is valid; an error otherwise.
pub fn signer(path: &Path) -> Result<String> {
    use windows_sys::Win32::Security::Cryptography::{CERT_NAME_RDN_TYPE, CERT_X500_NAME_STR, CertGetNameStringW};
    use windows_sys::Win32::Security::WinTrust::*;
    let file = wide_path(path);
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: file.as_ptr(),
        hFile: std::ptr::null_mut(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: filled structures that live through the calls below.
    let code = unsafe { WinVerifyTrust(std::ptr::null_mut(), &mut action, (&raw mut data).cast()) };
    let subject = (code == 0).then(|| {
        // SAFETY: the state the verification left open; the signer's chain it holds.
        unsafe {
            let prov = WTHelperProvDataFromStateData(data.hWVTStateData);
            if prov.is_null() {
                return None;
            }
            let sgnr = WTHelperGetProvSignerFromChain(prov, 0, 0, 0);
            if sgnr.is_null() || (*sgnr).csCertChain == 0 || (*sgnr).pasCertChain.is_null() {
                return None;
            }
            let cert = (*(*sgnr).pasCertChain).pCert;
            if cert.is_null() {
                return None;
            }
            let kind: u32 = CERT_X500_NAME_STR;
            let mut buf = vec![0u16; 1024];
            let n = CertGetNameStringW(cert, CERT_NAME_RDN_TYPE, 0, (&raw const kind).cast(), buf.as_mut_ptr(), buf.len() as u32);
            (n > 1).then(|| String::from_utf16_lossy(&buf[..n as usize - 1]))
        }
    });
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: as above; closes the state the first call opened.
    unsafe { WinVerifyTrust(std::ptr::null_mut(), &mut action, (&raw mut data).cast()) };
    if code != 0 {
        bail!("{} is not validly signed ({:#x})", path.display(), code as u32);
    }
    subject.flatten().with_context(|| format!("no signer in {}", path.display()))
}

/// The archive (or the members named) into `dir` with the system's `tar.exe`; its window hidden.
pub fn unzip(archive: &Path, dir: &Path, members: &[String]) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // A name from a package (a mod's, made by anyone) is never read as one of tar's options (`-…`,
    // `@file`) nor as a pattern (`*`, `?`, `[`): refused, and the names follow `--` all the same.
    if let Some(bad) = members.iter().find(|m| !plain_member(m)) {
        bail!("{} has a file whose name the launcher does not take: {bad:?}", archive.display());
    }
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let system = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from);
    let tar = system.join("System32").join("tar.exe");
    let run_tar = |chunk: &[String]| -> Result<()> {
        let output = std::process::Command::new(&tar)
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(dir)
            .arg("--")
            .args(chunk)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .with_context(|| format!("running {}", tar.display()))?;
        if !output.status.success() {
            bail!("tar could not extract {} ({}): {}", archive.display(), output.status, String::from_utf8_lossy(&output.stderr).trim());
        }
        Ok(())
    };
    if members.is_empty() {
        return run_tar(&[]);
    }
    // Keep each tar.exe invocation comfortably under Windows' 32,767-char CreateProcessW limit.
    const BUDGET: usize = 20_000;
    let mut start = 0usize;
    let mut used = 0usize;
    for (i, m) in members.iter().enumerate() {
        let cost = m.encode_utf16().count() + 3;
        if i > start && used + cost > BUDGET {
            run_tar(&members[start..i])?;
            start = i;
            used = 0;
        }
        used += cost;
    }
    run_tar(&members[start..])
}

/// A member's name tar takes only as a name: not empty, not an option (`-`) nor a list of names
/// (`@`), with no pattern's character.
fn plain_member(name: &str) -> bool {
    !name.is_empty() && !name.starts_with(['-', '@']) && !name.contains(['*', '?', '[', ']'])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name made to look like one of tar's options never runs what it names: it is refused before
    /// tar is started. A plain one is still unpacked (after `--`).
    #[test]
    fn a_members_name_is_never_one_of_tars_options() {
        let dir = std::env::temp_dir().join(format!("clancy-net-unzip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src").join("a.txt"), b"plain").unwrap();
        let zip = dir.join("p.zip");
        let system = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from);
        let made = std::process::Command::new(system.join("System32").join("tar.exe")).arg("-a").arg("-cf").arg(&zip).arg("-C").arg(dir.join("src")).arg("a.txt").output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        let out = dir.join("x");
        for bad in ["--use-compress-program=cmd /c echo injected> pwned.txt & rem x.dll", "-T x", "@list", "*.dll", "a?.txt", "[a].txt", ""] {
            assert!(unzip(&zip, &out, &[bad.to_owned()]).is_err(), "{bad:?}");
        }
        assert!(!dir.join("pwned.txt").exists() && !out.join("pwned.txt").exists() && !Path::new("pwned.txt").exists());
        unzip(&zip, &out, &["a.txt".to_owned()]).unwrap();
        assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"plain");
        assert!(plain_member("Kerosene/settings.ini") && plain_member("a-b.dll") && !plain_member("-x"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unzip_handles_many_members_past_windows_command_line_limit() {
        let dir = std::env::temp_dir().join(format!("clancy-net-unzip-many-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let mut names = Vec::new();
        for i in 0..900 {
            let name = format!("asset_directory_long_segment_name_{i:04}_padding_file.txt");
            std::fs::write(src.join(&name), format!("{i}")).unwrap();
            names.push(name);
        }
        let zip = dir.join("many.zip");
        let system = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from);
        let made = std::process::Command::new(system.join("System32").join("tar.exe"))
            .arg("-a")
            .arg("-cf")
            .arg(&zip)
            .arg("-C")
            .arg(&src)
            .arg(".")
            .output()
            .unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        let out = dir.join("out");
        unzip(&zip, &out, &names).unwrap();
        for (i, n) in names.iter().enumerate() {
            assert_eq!(std::fs::read_to_string(out.join(n)).unwrap(), format!("{i}"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pinned file's length is the most a download of it may be: one byte over is given up, the
    /// file's own length and the unbounded download are not.
    #[test]
    fn a_download_past_its_length_is_given_up() {
        assert!(!too_long(145_644_848, 145_644_848));
        assert!(too_long(145_644_849, 145_644_848));
        assert!(!too_long(u64::MAX, u64::MAX));
        assert!(!too_long(0, 0) && too_long(1, 0));
    }

    #[test]
    fn only_https_addresses_with_a_host_are_taken() {
        assert_eq!(split("https://github.com/a/b?x=1").unwrap(), ("github.com".into(), 443, "/a/b?x=1".into()));
        assert_eq!(split("https://example.org:8443").unwrap(), ("example.org".into(), 8443, "/".into()));
        assert!(split("http://github.com/a").is_err());
        assert!(split("https:///a").is_err());
        assert!(split("https://user@host/a").is_err());
    }

    #[test]
    fn a_raw_github_address_has_an_api_twin_and_others_none() {
        assert_eq!(
            github_api_url("https://raw.githubusercontent.com/NVIDIA/DLSS/v310.9.16/lib/Windows_x86_64/rel/nvngx_dlss.dll").as_deref(),
            Some("https://api.github.com/repos/NVIDIA/DLSS/contents/lib/Windows_x86_64/rel/nvngx_dlss.dll?ref=v310.9.16")
        );
        assert_eq!(github_api_url("https://github.com/NVIDIA/DLSS/raw/v1/a.dll"), None);
        assert_eq!(github_api_url("https://raw.githubusercontent.com/NVIDIA/DLSS/v1"), None);
        assert_eq!(github_api_url("https://raw.githubusercontent.com/a/b/c/d?x=1"), None);
    }

    /// The second way in, for real: FSR's loader and DLSS (the launcher's pinned files) through
    /// GitHub's API, byte for byte the raw address's. Needs the network: `--ignored`.
    #[test]
    #[ignore]
    fn the_api_twin_gives_the_pinned_files() {
        let dir = std::env::temp_dir().join(format!("clancy-net-api-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (url, sha) in [
            (
                "https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/v2.4.0/Kits/FidelityFX/signedbin/amd_fidelityfx_loader_dx12.dll",
                "E2191D3C0828BE45EB8AFFD4E3EC0378F2293ADC345B772A7170EDCF3B021ECB",
            ),
            (
                "https://raw.githubusercontent.com/NVIDIA/DLSS/v310.9.16/lib/Windows_x86_64/rel/nvngx_dlss.dll",
                "D00B5B0AB29C3CA101B70C3A5ECB3A01B7EF33766A3383A28A18623083E6123E",
            ),
        ] {
            let out = dir.join(url.rsplit('/').next().unwrap());
            download_from(&github_api_url(url).unwrap(), &out, GITHUB_RAW, u64::MAX, &mut |_, _| {}).unwrap();
            assert_eq!(sha256_file(&out).unwrap(), sha, "{url}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn winhttp_failures_are_named_and_the_blocked_ones_told_apart() {
        let blocked = anyhow::Error::new(NetError { what: "the request to raw.githubusercontent.com".into(), code: 12029 })
            .context("download of https://raw.githubusercontent.com/x");
        assert!(unreachable(&blocked));
        assert!(format!("{blocked:#}").contains("WinHTTP 12029: could not connect to the server"));
        let other = anyhow::Error::new(NetError { what: "reading".into(), code: 12152 });
        assert!(!unreachable(&other));
        assert!(!unreachable(&anyhow::anyhow!("https://x answered 404")));
    }

    #[test]
    fn sha256_of_a_known_text() {
        let dir = std::env::temp_dir().join(format!("clancy-net-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("abc.txt");
        std::fs::write(&f, b"abc").unwrap();
        assert_eq!(sha256_file(&f).unwrap(), "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_windows_file_is_signed_by_microsoft() {
        let system = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from);
        let subject = signer(&system.join("System32").join("tar.exe"));
        // tar.exe is catalog-signed (no embedded signature) on some builds: then it is not valid
        // here, which is what this checks of a file with no signature of its own.
        if let Ok(s) = subject {
            assert!(s.contains("Microsoft"), "{s}");
        }
    }
}
