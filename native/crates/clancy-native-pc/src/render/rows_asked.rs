//! Skips per-frame GPU-to-CPU row readbacks for square render targets created
//! without a CPU view, unless the game later requests a CPU address for them.
//!
//! Water-query targets are always excluded so CPU water queries keep working.
//! When `CLANCY_NATIVE_RENDER_ROWS_ASKED` is unset, this activates on cards
//! with 9 GiB of dedicated VRAM or less (`super::card::small()`).
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Acquire, Ordering::Release};
use std::sync::{Arc, Mutex, MutexGuard};

use super::resources::{self, What};
use super::textures::{Tex, Textures};

const REPORT_EVERY_FRAMES: u64 = 300;

/// Verified retail entry bytes for the three hooked sites.
const SQUARE_CREATE: (usize, [u8; 8]) = (0x291_34B0, [0x48, 0x83, 0xEC, 0x38, 0x8B, 0x44, 0x24, 0x60]);
const WATER_QUERY_CREATE: (usize, [u8; 7]) = (0x292_60E0, [0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30]);
const CPU_VIEW_CALL: (usize, [u8; 5]) = (0x4FD_2944, [0xE8, 0x37, 0x00, 0x00, 0x00]);
const CPU_VIEW_TARGET: usize = 0x4FD_2980;

static ARMED: AtomicBool = AtomicBool::new(false);
static ORIG_SQUARE: AtomicUsize = AtomicUsize::new(0);
static ORIG_QUERY: AtomicUsize = AtomicUsize::new(0);
static ORIG_CPU_VIEW: AtomicUsize = AtomicUsize::new(0);
static STATE: Mutex<Option<Tracker>> = Mutex::new(None);

struct Entry {
    address: u64,
    last_skipped_turn: u64,
}

#[derive(Default)]
struct Tracker {
    armed: bool,
    entries: HashMap<usize, Entry>,
    exempt: HashSet<usize>,
    turn: u64,
    skipped_ids: HashSet<u32>,
    skipped_bytes: u64,
    frames: u64,
    revoked: u64,
}

impl Tracker {
    fn mark(&mut self, object: usize, address: u64) {
        if self.armed && !self.exempt.contains(&object) {
            self.entries.entry(object).or_insert(Entry { address, last_skipped_turn: 0 }).address = address;
        }
    }

    fn forget(&mut self, object: usize) {
        self.entries.remove(&object);
        self.exempt.remove(&object);
    }

    fn skip(&mut self, object: usize, id: u32, bytes: u64) -> bool {
        let Some(entry) = self.entries.get_mut(&object) else { return false };
        self.turn += 1;
        entry.last_skipped_turn = self.turn;
        self.skipped_ids.insert(id);
        self.skipped_bytes += bytes;
        true
    }

    fn mark_exempt(&mut self, object: usize) -> u64 {
        if self.armed {
            self.exempt.insert(object);
        }
        self.entries.remove(&object).map_or(0, |e| e.last_skipped_turn)
    }

    /// Revokes tracking for `object` and any other tracked target sharing `address`.
    /// Returned pairs are sorted oldest-skipped first so the latest write stays last.
    fn revoke_matching(&mut self, object: usize, address: u64) -> Vec<(usize, u64)> {
        let mut hits: Vec<usize> = self
            .entries
            .iter()
            .filter(|&(&obj, e)| obj == object || (address != 0 && e.address == address))
            .map(|(&obj, _)| obj)
            .collect();
        self.revoked += hits.len() as u64;
        let mut out: Vec<(usize, u64)> = hits.drain(..).map(|obj| (obj, self.mark_exempt(obj))).collect();
        out.sort_by_key(|&(_, turn)| turn);
        out
    }

    fn tick(&mut self) -> Option<String> {
        self.frames += 1;
        if !self.armed || !self.frames.is_multiple_of(REPORT_EVERY_FRAMES) {
            return None;
        }
        let msg = format!(
            "rows asked: {} textures skipped, {} KiB not copied in {REPORT_EVERY_FRAMES} frames ({} tracked, {} revoked)",
            self.skipped_ids.len(),
            self.skipped_bytes >> 10,
            self.entries.len(),
            self.revoked
        );
        self.skipped_ids.clear();
        self.skipped_bytes = 0;
        Some(msg)
    }
}

fn lock_state() -> MutexGuard<'static, Option<Tracker>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn enabled_for(env: Option<&str>, low_vram: bool) -> bool {
    match env.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => false,
        Some("1" | "on" | "true" | "yes") => true,
        _ => low_vram,
    }
}

fn read_bytes(addr: usize, len: usize) -> Option<Vec<u8>> {
    use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut buf = vec![0u8; len];
    let mut got = 0usize;
    // SAFETY: `buf` is uniquely owned and writable for `len` bytes.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), addr as *const _, buf.as_mut_ptr().cast(), len, Some(&mut got)) };
    (ok.is_ok() && got == len).then_some(buf)
}

fn site_matches(base: usize, rva: usize, expected: &[u8]) -> bool {
    base.checked_add(rva).and_then(|addr| read_bytes(addr, expected.len())).is_some_and(|got| got == expected)
}

/// Reads the resource object pointer at `+0x20` on an engine texture.
///
/// # Safety
/// `texture` must be `0` or point to a valid engine texture object.
unsafe fn resource_of(texture: usize) -> Option<usize> {
    if texture == 0 {
        return None;
    }
    // SAFETY: guaranteed by caller.
    Some(unsafe { *((texture + 0x20) as *const usize) }).filter(|&r| r != 0)
}

fn requeue_one(textures: Option<&Textures>, object: usize) {
    if let Some(textures) = textures
        && let Some(tex) = textures.get(object).filter(|t| t.in_place.is_some())
    {
        textures.wrote_before(tex);
    }
}

/// Installs the three hooks when enabled and all verified entry bytes match.
///
/// # Safety
/// Must be called once before the engine creates textures or calls these functions.
pub(super) unsafe fn install(base: usize) {
    if !enabled_for(std::env::var("CLANCY_NATIVE_RENDER_ROWS_ASKED").ok().as_deref(), super::card::small()) {
        return;
    }
    if !site_matches(base, SQUARE_CREATE.0, &SQUARE_CREATE.1)
        || !site_matches(base, WATER_QUERY_CREATE.0, &WATER_QUERY_CREATE.1)
        || !site_matches(base, CPU_VIEW_CALL.0, &CPU_VIEW_CALL.1)
    {
        tracing::warn!("PC renderer: rows asked: unexpected bytes at target site; keeping all readbacks");
        return;
    }
    ORIG_CPU_VIEW.store(base + CPU_VIEW_TARGET, Release);
    // SAFETY: install revokers before the marker so no tracked target can outlive its revoker.
    let res = unsafe {
        clancy_native_loader::call_site(base + CPU_VIEW_CALL.0, &CPU_VIEW_CALL.1, cpu_view_detour as *const () as usize)
            .map_err(|e| format!("CPU view lookup: {e}"))
            .and_then(|()| {
                clancy_native_loader::detour(base + WATER_QUERY_CREATE.0, &WATER_QUERY_CREATE.1, &[], water_query_detour as *const () as usize, &ORIG_QUERY)
                    .map_err(|e| format!("water query creation: {e}"))
            })
            .and_then(|()| {
                clancy_native_loader::detour(base + SQUARE_CREATE.0, &SQUARE_CREATE.1, &[], square_detour as *const () as usize, &ORIG_SQUARE)
                    .map_err(|e| format!("square target creation: {e}"))
            })
    };
    if let Err(why) = res {
        tracing::warn!("PC renderer: rows asked: failed to hook {why}");
        return;
    }

    *lock_state() = Some(Tracker { armed: true, ..Tracker::default() });
    ARMED.store(true, Release);
    tracing::info!("PC renderer: rows asked enabled (skipping unread linear target readbacks)");
}

pub(super) fn forget(object: usize) {
    if !ARMED.load(Acquire) {
        return;
    }
    if let Some(t) = lock_state().as_mut() {
        t.forget(object);
    }
}

pub(super) fn leaves(tex: &Arc<Tex>) -> bool {
    if !ARMED.load(Acquire) {
        return false;
    }
    let Some(p) = tex.in_place.as_ref() else { return false };
    lock_state().as_mut().is_some_and(|t| t.skip(p.object, tex.id, p.rows.bytes))
}

pub(super) fn frame() {
    if !ARMED.load(Acquire) {
        return;
    }
    let msg = lock_state().as_mut().and_then(Tracker::tick);
    if let Some(line) = msg {
        tracing::info!("PC renderer: {line}");
    }
}

unsafe extern "system" fn water_query_detour(item: usize, layout: u64) -> u64 {
    let orig: unsafe extern "system" fn(usize, u64) -> u64 = unsafe { std::mem::transmute(ORIG_QUERY.load(Acquire)) };
    let ret = unsafe { orig(item, layout) };
    // SAFETY: `item` has been initialized by the original constructor; its texture pointer sits at +0x288.
    let object = unsafe { resource_of(*((item + 0x288) as *const usize)) };
    if let Some(object) = object {
        let last_turn = lock_state().as_mut().map_or(0, |t| t.mark_exempt(object));
        if last_turn != 0 {
            requeue_one(super::hooks::textures(), object);
        }
    }
    ret
}

unsafe extern "system" fn square_detour(slot: usize, format: u64, size: u64, lifetime: u64, bind: u64) -> u64 {
    let orig: unsafe extern "system" fn(usize, u64, u64, u64, u64) -> u64 = unsafe { std::mem::transmute(ORIG_SQUARE.load(Acquire)) };
    let ret = unsafe { orig(slot, format, size, lifetime, bind) };
    if slot != 0 {
        // SAFETY: `slot` holds the newly created target pointer (or 0), whose texture pointer sits at +0x8.
        let object = unsafe {
            let target = *(slot as *const usize);
            if target == 0 { None } else { resource_of(*((target + 8) as *const usize)) }
        };
        if let Some(object) = object
            && let Some(What::Texture { address, .. }) = resources::what(object)
            && let Some(t) = lock_state().as_mut()
        {
            t.mark(object, address);
        }
    }
    ret
}

unsafe extern "system" fn cpu_view_detour(memory: u64, resource: usize) -> u64 {
    let orig: unsafe extern "system" fn(u64, usize) -> u64 = unsafe { std::mem::transmute(ORIG_CPU_VIEW.load(Acquire)) };
    let address = unsafe { orig(memory, resource) };
    let revoked = lock_state().as_mut().map(|t| t.revoke_matching(resource, address)).unwrap_or_default();
    for (object, _) in &revoked {
        tracing::warn!("PC renderer: rows asked: CPU view requested for target ({object:#x}, at {address:#x}); resuming readbacks");
    }
    if let Some(&(object, last_turn)) = revoked.last()
        && last_turn != 0
    {
        requeue_one(super::hooks::textures(), object);
    }
    address
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enabled_respects_env_override_and_low_vram_default() {
        assert!(enabled_for(None, true));
        assert!(!enabled_for(None, false));
        assert!(enabled_for(Some("1"), false));
        assert!(enabled_for(Some("on"), false));
        assert!(!enabled_for(Some("0"), true));
        assert!(!enabled_for(Some("off"), true));
    }

    #[test]
    fn tracks_skips_forgets_and_revokes_by_object_or_address() {
        let mut t = Tracker { armed: true, ..Tracker::default() };
        t.mark(0x100, 0xA000);
        t.mark(0x200, 0xA000);
        t.mark(0x300, 0xB000);

        assert!(t.skip(0x100, 1, 4096));
        assert!(t.skip(0x200, 2, 8192));
        assert!(!t.skip(0x999, 3, 1024));

        // Revoking by shared address clears both 0x100 and 0x200, ordered oldest-first.
        let hit = t.revoke_matching(0x100, 0xA000);
        assert_eq!(hit, vec![(0x100, 1), (0x200, 2)]);
        assert!(!t.skip(0x100, 1, 4096));
        assert!(!t.skip(0x200, 2, 8192));
        // Once revoked, re-marking does not re-enable skipping.
        t.mark(0x100, 0xA000);
        assert!(!t.skip(0x100, 1, 4096));

        // Unrelated target stays tracked until forgotten.
        assert!(t.skip(0x300, 4, 2048));
        t.forget(0x300);
        assert!(!t.skip(0x300, 4, 2048));
        assert_eq!(t.revoked, 2);
    }
}
