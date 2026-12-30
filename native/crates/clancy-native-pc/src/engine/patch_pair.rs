//! Transactional pair-patch helper with byte verification and rollback on partial failure.
use windows::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS, VirtualProtect};
use windows::Win32::System::Threading::GetCurrentProcess;

pub(super) struct SavedPatch {
    pub(super) addr: usize,
    pub(super) orig: Vec<u8>,
}

impl SavedPatch {
    /// Restores the original code bytes at `addr` and checks readback.
    ///
    /// # Safety
    /// Called only during single-threaded startup before title threads run.
    pub(super) unsafe fn restore(&self) -> Result<(), String> {
        if self.orig.is_empty() {
            return Ok(());
        }
        let len = self.orig.len();
        unsafe {
            let mut old = PAGE_PROTECTION_FLAGS::default();
            VirtualProtect(self.addr as *const _, len, PAGE_EXECUTE_READWRITE, &mut old)
                .map_err(|e| format!("VirtualProtect RWX failed at {:#x}: {e}", self.addr))?;
            std::ptr::copy_nonoverlapping(self.orig.as_ptr(), self.addr as *mut u8, len);
            let mut ignored = PAGE_PROTECTION_FLAGS::default();
            let prot_ok = VirtualProtect(self.addr as *const _, len, old, &mut ignored).is_ok();
            let flush_ok = FlushInstructionCache(GetCurrentProcess(), Some(self.addr as *const _), len).is_ok();
            let readback = std::slice::from_raw_parts(self.addr as *const u8, len);
            if readback != self.orig.as_slice() {
                return Err(format!("restore verification mismatch at {:#x}", self.addr));
            }
            if !prot_ok || !flush_ok {
                return Err(format!("restore finalize failed at {:#x} (prot_ok={prot_ok}, flush_ok={flush_ok})", self.addr));
            }
        }
        Ok(())
    }
}

/// Verifies both byte ranges match before applying either write. If the second write
/// fails, the first write is rolled back before returning.
///
/// # Safety
/// Both sites belong to the verified, idle title image and are written only at startup.
pub(super) unsafe fn apply(
    base: usize,
    what: &str,
    sites: [(usize, &[u8]); 2],
    mut write: impl FnMut(usize, usize, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    for (rva, expected) in sites {
        if !super::image::matches(base, rva, expected) {
            tracing::warn!("{what}: unexpected bytes at title+{rva:#x}, keeping original code");
            return Ok(());
        }
    }
    for (i, (rva, expected)) in sites.into_iter().enumerate() {
        if let Err(why) = write(i, base + rva, expected) {
            if i == 1 {
                let (first_rva, first_bytes) = sites[0];
                let backup = SavedPatch { addr: base + first_rva, orig: first_bytes.to_vec() };
                // SAFETY: first write succeeded and title threads have not started.
                unsafe { backup.restore() }.map_err(|e| format!("{what}: {why}, rollback failed: {e}"))?;
            }
            tracing::warn!("{what}: {why}, keeping original code");
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_pair_when_either_site_does_not_match() {
        let buf = [0x90u8; 16];
        let mut called = 0usize;
        let res = unsafe {
            apply(buf.as_ptr() as usize, "pair test", [(0, &[0x90, 0x90]), (8, &[0xCC, 0xCC])], |_, _, _| {
                called += 1;
                Ok(())
            })
        };
        assert!(res.is_ok());
        assert_eq!(called, 0);
    }

    #[test]
    fn rolls_back_first_site_when_second_write_fails() {
        let mut buf = [0x90u8; 16];
        buf[0..2].copy_from_slice(&[0x48, 0x89]);
        buf[8..10].copy_from_slice(&[0x48, 0x83]);
        let base = buf.as_ptr() as usize;
        let res = unsafe {
            apply(base, "rollback test", [(0, &[0x48, 0x89]), (8, &[0x48, 0x83])], |i, addr, _| {
                if i == 0 {
                    *(addr as *mut u8) = 0xE9;
                    Ok(())
                } else {
                    Err("second failed".into())
                }
            })
        };
        assert!(res.is_ok());
        assert_eq!(&buf[0..2], &[0x48, 0x89]);
        assert_eq!(&buf[8..10], &[0x48, 0x83]);
    }
}
