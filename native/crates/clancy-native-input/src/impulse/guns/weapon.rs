//! Which gun the player holds, so that each gun's recoil can be kept apart.
//!
//! The places are those of Fidelity 1.7.2 (`vehicle.rs`), for the same build
//! b99f876b: the local player, its handle, and its weapon component with the
//! hash of the weapon in hand. Nothing is written or called. Every read goes
//! through `ReadProcessMemory`, which fails instead of crashing when the game
//! has moved or freed something.

use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Threading::GetCurrentProcess;

const LOCAL_PLAYER: usize = 0x0ab5_6e38;
/// The peds' component table: stride (u32), map (*u16), pools.
const STRIDE: usize = 0x0abb_eecc;
const MAP: usize = 0x0abb_eed8;
const POOLS: usize = 0x0abb_eee8;
const WEAPON_COMPONENT: u64 = 0x4b;
const HASH: u64 = 0x1714;
const TYPE_PED: u8 = 3;
const NO_INDEX: u32 = 0x0001_ffff;

/// `N` bytes at `at`, if they can be read.
pub(crate) fn read<const N: usize>(at: u64) -> Option<[u8; N]> {
    if at < 0x1_0000 || at >> 47 != 0 {
        return None;
    }
    let mut out = [0u8; N];
    let mut done = 0;
    // SAFETY: a checked copy into `out`; it fails for an unreadable address.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            at as *const _,
            out.as_mut_ptr().cast(),
            N,
            &mut done,
        )
    };
    (ok != 0 && done == N).then_some(out)
}

pub(crate) fn u32_at(at: u64) -> Option<u32> {
    read(at).map(u32::from_le_bytes)
}

pub(crate) fn u64_at(at: u64) -> Option<u64> {
    read(at).map(u64::from_le_bytes)
}

/// The hash of the weapon in the player's hand, for the title mapped at
/// `title`; `None` when there is no player or anything looks wrong.
pub fn held(title: usize) -> Option<u32> {
    if title == 0 {
        return None;
    }
    let player = u64_at((title + LOCAL_PLAYER) as u64)?;
    if read::<1>(player.checked_add(0x30)?)?[0] != TYPE_PED {
        return None;
    }
    let handle = u32_at(player + 0x9c)?;
    let index = handle & NO_INDEX;
    if handle & 0x003e_0000 != 0x0006_0000 || index == NO_INDEX {
        return None;
    }
    let stride = u64::from(u32_at((title + STRIDE) as u64)?);
    if !(WEAPON_COMPONENT + 1..=512).contains(&stride) {
        return None;
    }
    let map = u64_at((title + MAP) as u64)?;
    let slot = map.checked_add((u64::from(index) * stride + WEAPON_COMPONENT) * 2)?;
    let slot = u16::from_le_bytes(read(slot)?);
    if slot == 0xffff {
        return None;
    }
    let pool = u64_at((title + POOLS) as u64)?.checked_add(WEAPON_COMPONENT * 16)?;
    let (first, size) = (u64_at(pool)?, u64_at(pool + 8)?);
    if !(HASH + 4..=0x4_0000).contains(&size) {
        return None;
    }
    u32_at(first.checked_add(u64::from(slot) * size + HASH)?).filter(|hash| *hash != 0)
}

/// Known firearm ids from the supplied trainer catalog (names are not duplicated).
/// Other equipped weapons may still be identified by a captured gun trigger effect.
pub(super) fn known_firearm(hash: u32) -> bool {
    matches!(hash,
        0xf591e1d5 | 0x63701876 | 0x63900e61 | 0x29eb8ae0 | 0xb46f4efe
        | 0x362c337e | 0xb0942fb7 | 0x796a1f2a | 0x5875b5dc | 0x58a6daa2
        | 0x9fcad864 | 0xa96d4140 | 0xa0f6d6a7 | 0x40c2bfb8 | 0x78f78bad
        | 0x5ea6e528 | 0x3b209582 | 0x42a2194a | 0x9b877501 | 0xedda1bf8
        | 0x241c85a2 | 0x817f229b | 0x73c0e6bd | 0xf238661c | 0x2e40179c
        | 0xa4c51aae | 0x218cbd7d | 0x8a47693c | 0x62315124 | 0x6ee185ac
        | 0xdd26fa33 | 0x3a7f4de1 | 0xf6a49c8c | 0xd20c3144 | 0x298d4e30
        | 0x1cdd313e | 0x01b42dd9 | 0x5dd5e66d | 0xb371b958 | 0xacbf3e81
        | 0xcf339c0d | 0x77080f3e | 0xf6f083a9 | 0x2f824957 | 0x13a8dc79
        | 0xe685e32f | 0x3db03763 | 0xc4e9d4ed | 0x5694b416 | 0xd1882243
        | 0xf2fb85f4 | 0x7115d13a | 0x1fef3cbd | 0x9a605b86)
}

/// Exclude both unarmed representations and the catalog's non-firearm items.
pub(super) fn can_fire(hash: u32) -> bool {
    !matches!(hash,
        0 | 0xa271_9263 | 0x5595_784f
        | 0x665a20b5 | 0x82ace2d4 | 0x300aea9f | 0xc24e18bf | 0x9bfbea47
        | 0x517ab3f0 | 0x25eae03c | 0xc35c9bf1 | 0x48281305 | 0xa856495a
        | 0x29e48687 | 0x304358ed | 0xe9578d10 | 0x8d6185fc | 0x98e79c22
        | 0x3bb4edf6 | 0xd5b28de0 | 0x92b24a47 | 0x4969611c | 0xd39bacd9
        | 0xec26da4a | 0xbb98e9a9 | 0x1f1a340c | 0x74fbf8d2 | 0x0208ac5f
        | 0x1d1eabbb | 0x2b14d923 | 0x6b992eee | 0xed6e6008 | 0x72e7b75c
        | 0x2edafb4b | 0x2ada4ba0 | 0x25dcbacc | 0xfb1f3128 | 0x027df103
        | 0x44b3e022 | 0xa17b7528 | 0x3def9f33 | 0x7b806ace | 0xc64cc482
        | 0x8a545ec9 | 0x535741a4 | 0x9b1c613c | 0xa6023444 | 0xccca787d
        | 0xa2fb1cae | 0xd17e2826)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gun_in_hand_is_read_and_bad_places_are_refused() {
        let mut title = vec![0u8; POOLS + 16];
        let base = title.as_ptr() as usize;
        assert_eq!(held(0), None);
        assert_eq!(held(base), None, "no player yet");

        let mut player = vec![0u8; 0x100];
        player[0x30] = TYPE_PED;
        player[0x9c..0xa0].copy_from_slice(&0x0006_0001u32.to_le_bytes());
        let stride = WEAPON_COMPONENT as usize + 2;
        let mut map = vec![0xffffu16; 2 * stride];
        map[stride + WEAPON_COMPONENT as usize] = 1;
        let size = 0x1930usize;
        let mut pool = vec![0u8; 2 * size];
        let at = size + HASH as usize;
        pool[at..at + 4].copy_from_slice(&0xd5dc_4865u32.to_le_bytes());
        let mut pools = vec![0u64; stride * 2];
        pools[WEAPON_COMPONENT as usize * 2] = pool.as_ptr() as u64;
        pools[WEAPON_COMPONENT as usize * 2 + 1] = size as u64;

        let mut put = |at: usize, v: u64| title[at..at + 8].copy_from_slice(&v.to_le_bytes());
        put(LOCAL_PLAYER, player.as_ptr() as u64);
        put(STRIDE, stride as u64);
        put(MAP, map.as_ptr() as u64);
        put(POOLS, pools.as_ptr() as u64);
        assert_eq!(held(base), Some(0xd5dc_4865));

        // Freed or wild pointers give nothing, and no crash.
        for wild in [0u64, 0x10, 0x7fff_ffff_0000, u64::MAX] {
            title[MAP..MAP + 8].copy_from_slice(&wild.to_le_bytes());
            assert_eq!(held(base), None);
        }
    }
}
