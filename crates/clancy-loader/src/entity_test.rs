//! A fault in the title's entity test (`hooks::entity`).
//!
//! A search of the entities near a place (the closest-vehicle native and
//! three others) tests each entity by looking up its model. For an entity
//! whose model the lookup does not know (a vehicle a script or a mod made
//! from a model the title has no entry for) the lookup gives 0 and the test
//! reads address 8 at +0x4aad563. A player's report (1.8.3, a script mod
//! asking for the closest vehicle) ended there.
//!
//! That entity now counts as no match: the test leaves by its own "no
//! match" exit, as it does for any entity its filters turn down, and the
//! search goes on to the next one. Every byte of the title's code
//! `hooks::entity` describes is checked first, and only a read of address 8
//! with r14 0 at that one instruction qualifies, so any other fault ends the
//! run as before. Said in the log at the 1st, 2nd, 4th, 8th... time.
//! `CLANCY_ENTITY_FAULT=1` leaves the fault to end the run.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows_sys::Win32::Foundation::EXCEPTION_ACCESS_VIOLATION;
use windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS;

use crate::hooks::entity;

/// Where the entity test goes on when a fault at `rip` (the title image at
/// `base`; `r14` the faulting thread's; `kind` 0 read; at `address`) is its
/// read of an unknown model: its own "no match". `read` fills its buffer
/// from an address or says it cannot. `None` for anything else.
pub(crate) fn no_match(
    base: usize,
    rip: usize,
    r14: usize,
    kind: usize,
    address: usize,
    read: impl Fn(usize, &mut [u8]) -> bool,
) -> Option<usize> {
    if kind != 0 || r14 != 0 || address != entity::MODEL_FIELD || rip != base.checked_add(entity::MODEL_READ)? {
        return None;
    }
    // No allocation: this runs in the exception handler.
    let mut found = [0u8; 32];
    for &(rva, want) in entity::CODE {
        let found = found.get_mut(..want.len())?;
        if !read(base.checked_add(rva)?, found) || found != want {
            return None;
        }
    }
    base.checked_add(entity::NO_MATCH)
}

fn kept_fault() -> bool {
    static KEEP: OnceLock<bool> = OnceLock::new();
    *KEEP.get_or_init(|| std::env::var("CLANCY_ENTITY_FAULT").is_ok_and(|v| v.trim() == "1"))
}

/// For the vectored handler: the entity test's read of a model the title's
/// lookup does not know leaves by the test's "no match" (`true`: continue
/// execution there). See the module's notes.
///
/// # Safety
/// `info` comes from the system, for an exception being dispatched on this
/// thread, with its record and context non-null.
pub(crate) unsafe fn past_unknown_model(info: *mut EXCEPTION_POINTERS) -> bool {
    static PASSED: AtomicU64 = AtomicU64::new(0);
    // SAFETY: the caller checked both pointers.
    let (record, context) = unsafe { (&*(*info).ExceptionRecord, &mut *(*info).ContextRecord) };
    // The cheap tests first: most faults stop here without a module lookup.
    if record.ExceptionCode != EXCEPTION_ACCESS_VIOLATION
        || record.NumberParameters < 2
        || record.ExceptionInformation[0] != 0
        || record.ExceptionInformation[1] != entity::MODEL_FIELD
        || context.R14 != 0
        || kept_fault()
    {
        return false;
    }
    let rip = context.Rip as usize;
    let Some((image, rva)) = crate::crash::module_and_offset(rip) else {
        return false;
    };
    if !crate::hooks::is_1_0_2_1(&image) {
        return false;
    }
    let read = |at: usize, buf: &mut [u8]| {
        if at == 0 || !crate::crash::readable(at, buf.len()) {
            return false;
        }
        // SAFETY: `buf.len()` bytes at `at` are committed readable memory.
        unsafe { std::ptr::copy_nonoverlapping(at as *const u8, buf.as_mut_ptr(), buf.len()) };
        true
    };
    let (kind, address) = (record.ExceptionInformation[0], record.ExceptionInformation[1]);
    let Some(resume) = no_match(rip - rva, rip, context.R14 as usize, kind, address, read) else {
        return false;
    };
    context.Rip = resume as u64;
    let n = PASSED.fetch_add(1, Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::warn!(
            at = format_args!("title+{rva:#x}"),
            address = format_args!("{address:#x}"),
            passed = n,
            "entity: the title's entity test read the model of an entity whose model it does not know (a vehicle \
             or object a script or mod made?): that entity counts as no match and the game goes on (said at the \
             1st, 2nd, 4th... time; CLANCY_ENTITY_FAULT=1 ends the run there instead)"
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    // #747 (1.8.3): read 0x8 at +0x4aad563, r14 0, called from +0x4ab3868.
    const BASE: usize = 0x7ffe_3bc1_c000;

    /// The title's code as `hooks::entity` read it, with `patch` over it.
    fn code(patch: Option<(usize, &[u8])>) -> impl Fn(usize, &mut [u8]) -> bool {
        let mut regions: Vec<(usize, Vec<u8>)> =
            entity::CODE.iter().map(|&(rva, b)| (BASE + rva, b.to_vec())).collect();
        if let Some((at, bytes)) = patch {
            for (start, b) in &mut regions {
                if at >= *start && at + bytes.len() <= *start + b.len() {
                    b[at - *start..at - *start + bytes.len()].copy_from_slice(bytes);
                }
            }
        }
        move |at: usize, buf: &mut [u8]| {
            regions
                .iter()
                .find(|(start, b)| at >= *start && at + buf.len() <= start + b.len())
                .map(|(start, b)| buf.copy_from_slice(&b[at - start..at - start + buf.len()]))
                .is_some()
        }
    }

    #[test]
    fn an_unknown_model_leaves_by_the_tests_own_no_match() {
        assert_eq!(
            no_match(BASE, BASE + entity::MODEL_READ, 0, 0, 8, code(None)),
            Some(BASE + entity::NO_MATCH)
        );
    }

    #[test]
    fn any_other_fault_is_left_to_end_the_run() {
        let at = BASE + entity::MODEL_READ;
        // A model that is there (r14 not 0), a write, another address, another place.
        assert!(no_match(BASE, at, 0x1000, 0, 8, code(None)).is_none());
        assert!(no_match(BASE, at, 0, 1, 8, code(None)).is_none());
        assert!(no_match(BASE, at, 0, 0, 0x10, code(None)).is_none());
        assert!(no_match(BASE, at, 0, 8, 8, code(None)).is_none());
        assert!(no_match(BASE, at + 4, 0, 0, 8, code(None)).is_none());
        assert!(no_match(BASE, BASE + entity::NO_MATCH, 0, 0, 8, code(None)).is_none());
        // Other code: another build, or a patch over any checked byte.
        for &(rva, bytes) in entity::CODE {
            for i in 0..bytes.len() {
                let changed = [bytes[i] ^ 0xff];
                let read = code(Some((BASE + rva + i, &changed)));
                assert!(no_match(BASE, at, 0, 0, 8, read).is_none(), "{rva:#x}+{i}");
            }
        }
        // Code that cannot be read.
        assert!(no_match(BASE, at, 0, 0, 8, |_: usize, _: &mut [u8]| false).is_none());
    }

    #[test]
    fn the_layout_fits_the_checks() {
        assert!(entity::CODE.iter().all(|(_, b)| !b.is_empty() && b.len() <= 32));
        // The read and the exit are among the bytes checked.
        assert!(entity::CODE.iter().any(|&(rva, b)| rva == entity::MODEL_READ && b[..4] == [0x49, 0x8b, 0x4e, 0x08]));
        assert!(entity::CODE.iter().any(|&(rva, b)| rva == entity::NO_MATCH && b[..4] == [0x31, 0xed, 0x89, 0xe8]));
    }
}
