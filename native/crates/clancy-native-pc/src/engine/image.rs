//! Safe process-memory read and byte-signature verification helpers for startup patches.
use clancy_native_game::hooks::Function;
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Threading::GetCurrentProcess;

/// Image span of the verified title build.
pub(super) const BYTES: usize = 0x0B06_D000;

pub(super) const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// Reads `bytes.len()` bytes starting at `address`, failing cleanly on short or unreadable ranges.
pub(super) fn read(address: usize, bytes: &mut [u8]) -> bool {
    if address == 0 || address.checked_add(bytes.len()).is_none() {
        return false;
    }
    let mut copied = 0usize;
    // SAFETY: `bytes` is uniquely owned and writable for `bytes.len()`.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), address as *const _, bytes.as_mut_ptr().cast(), bytes.len(), Some(&mut copied)) };
    ok.is_ok() && copied == bytes.len()
}

pub(super) fn matches(base: usize, rva: usize, expected: &[u8]) -> bool {
    let Some(addr) = base.checked_add(rva) else { return false };
    let mut got = vec![0u8; expected.len()];
    base != 0 && !expected.is_empty() && read(addr, &mut got) && got == expected
}

pub(super) fn verify_entries(base: usize, entries: &[Function]) -> bool {
    for f in entries {
        if !matches(base, f.rva, f.entry) {
            tracing::warn!("engine patch: unexpected bytes at title+{:#x}, skipping group", f.rva);
            return false;
        }
    }
    true
}
