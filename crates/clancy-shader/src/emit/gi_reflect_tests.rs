//! The rules of the reflections' temporal resolves ([`super::by_hash::GI_REFLECT`]): their code
//! rules and group memory, as the lowering and the cache key read them, without game files.

use super::by_hash::{CODE, Code, GI_REFLECT, LDS_BYTES, TEST_GI_REFLECT_FIX, gi_reflect_fix_asked, lds_bytes, lds_rule, switched_on};
use crate::native::ComputeIo;

const OPAQUE: u64 = 0x425f_4f8e_ab8c_7578; // 71883e40620a567a
const ALPHA: u64 = 0x4a91_3b36_d8c4_f41d; // 34992f2b65a789a5

fn length(fnv: u64) -> usize {
    match fnv {
        OPAQUE => 8512,
        ALPHA => 9728,
        _ => unreachable!(),
    }
}

/// The rules of [`CODE`] for the program of `len` bytes and FNV-1a `fnv`, as `code_rules`
/// gives them on every host.
fn rules_for(len: usize, fnv: u64) -> impl Iterator<Item = &'static Code> {
    CODE.iter().filter(move |r| r.len == len && r.fnv == fnv && switched_on(r.len, r.fnv))
}

/// Runs `f` with [`super::by_hash::gi_reflect_fix`] as `on`, put back after.
fn with_fix<R>(on: bool, f: impl FnOnce() -> R) -> R {
    let was = TEST_GI_REFLECT_FIX.replace(Some(on));
    let out = f();
    TEST_GI_REFLECT_FIX.set(was);
    out
}

/// The words of the two resolves' rules, in table order.
fn resolve_words(fnv: u64) -> Vec<u32> {
    rules_for(length(fnv), fnv).flat_map(|r| r.words.iter().copied()).collect()
}

/// `words` in SP3 syntax (both programs are of 64-lane waves).
fn text(words: &[u32]) -> Vec<String> {
    let mut bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    bytes.extend(0xBF81_0000u32.to_le_bytes()); // s_endpgm, so the decoder ends there
    let insts = crate::gfx10::decode(&bytes).unwrap();
    insts[..insts.len() - 1].iter().map(|i| i.text(true)).collect()
}

#[test]
fn the_switch_reads_off_from_0_off_and_false_only() {
    for off in ["0", "off", " OFF ", "false", "False\r\n"] {
        assert!(!gi_reflect_fix_asked(Some(off)), "{off:?}");
    }
    for on in [None, Some(""), Some("1"), Some("on"), Some("yes"), Some("2")] {
        assert!(gi_reflect_fix_asked(on), "{on:?}");
    }
}

#[test]
fn the_rules_name_only_the_two_resolves_and_key_their_group_memory() {
    with_fix(true, || {
        assert_eq!(LDS_BYTES.len(), 2);
        for &(len, fnv, bytes) in LDS_BYTES {
            assert!(GI_REFLECT.contains(&(len, fnv)));
            assert!(bytes != 0 && bytes.is_multiple_of(512) && bytes <= 32 * 1024);
        }
        for (fnv, count) in [(OPAQUE, 10), (ALPHA, 15)] {
            let len = length(fnv);
            assert_eq!(lds_rule(len, fnv), Some(4608));
            assert_eq!(rules_for(len, fnv).count(), count);
            // Each rule replaces exactly its own words, and no two overlap.
            let mut occupied = vec![false; len];
            for r in rules_for(len, fnv) {
                assert!(r.every_host);
                assert_eq!((r.from % 4, r.to % 4), (0, 0));
                assert_eq!(r.to, r.from + 4 * r.words.len());
                assert!(r.to <= len);
                assert!(!occupied[r.from..r.to].contains(&true));
                occupied[r.from..r.to].fill(true);
            }
            // Another code of the same length or another FNV: nothing.
            assert_eq!(lds_rule(len + 4, fnv), None);
            assert_eq!(lds_rule(len, fnv ^ 1), None);
        }
        // A program of the resolves' length whose code is another's keeps its header's memory
        // and its code.
        let header = ComputeIo { rsrc2: 3 << 15, threads: [8, 8, 1] };
        let mut unrelated = vec![0; length(OPAQUE)];
        assert_eq!(lds_bytes(&unrelated, &header), 1536);
        super::by_hash::replace_code(&mut unrelated);
        assert_eq!(unrelated, vec![0; length(OPAQUE)]);
    });
}

#[test]
fn switched_off_the_resolves_are_the_titles() {
    with_fix(false, || {
        for fnv in [OPAQUE, ALPHA] {
            let len = length(fnv);
            assert_eq!(rules_for(len, fnv).count(), 0);
            assert!(!switched_on(len, fnv));
            assert_eq!(lds_rule(len, fnv), None);
        }
        // Every other program's rules hold either way.
        assert!(CODE.iter().filter(|r| !GI_REFLECT.contains(&(r.len, r.fnv))).all(|r| switched_on(r.len, r.fnv)));
    });
}

#[test]
fn the_cache_has_sixteen_entries_a_column() {
    with_fix(true, || {
        for (fnv, at) in [
            (OPAQUE, &[0x2a8, 0x3a8, 0x478, 0x668, 0x7e8, 0x868, 0x938, 0xa08, 0xad8, 0xba4][..]),
            (
                ALPHA,
                &[0x2d0, 0x39c, 0x470, 0x8c8, 0xa48, 0xab0, 0xb6c, 0xbd0, 0xc98, 0xd00, 0xdd8, 0x1008, 0x1020, 0x12b8, 0x12d0][..],
            ),
        ] {
            assert!(rules_for(length(fnv), fnv).map(|r| r.from).eq(at.iter().copied()));
        }
        // 71883e40620a567a: the fill's (x, y) and entry, the position's store and the test of
        // three passes, then the reads (the pixel's own entry, a column's, and the five
        // positions).
        assert_eq!(
            text(&resolve_words(OPAQUE)),
            [
                "v_and_b32 v11, 15, v7",
                "v_lshrrev_b32 v12, 4, v7",
                "v_lshl_add_u32 v11, v11, 4, v12",
                "ds_write_b32 v19, v12 offset:3332",
                "v_cmpx_le_u32 exec, lit(0x00000080), v7",
                "v_lshl_add_u32 v6, v12, 4, v11",
                "v_add_lshl_u32 v39, s12, v12, 4",
                "ds_read_b32 v43, v43 offset:3332",
                "ds_read_b32 v43, v43 offset:3332",
                "ds_read_b32 v43, v43 offset:3332",
                "ds_read_b32 v43, v43 offset:3332",
                "ds_read_b32 v42, v42 offset:3332",
            ]
        );
        // 34992f2b65a789a5: the same, with its nine `<< 3` of an x.
        assert_eq!(
            text(&resolve_words(ALPHA)),
            [
                "v_and_b32 v14, 15, v6",
                "v_lshrrev_b32 v15, 4, v6",
                "v_lshl_add_u32 v14, v14, 4, v15",
                "ds_write_b32 v21, v15 offset:3332",
                "v_cmpx_le_u32 exec, lit(0x00000080), v6",
                "v_lshl_add_u32 v9, v7, 4, v8",
                "v_add_lshl_u32 v27, v27, v7, 4",
                "ds_read_b32 v30, v30 offset:3332",
                "v_lshl_add_u32 v30, v27, 4, v8",
                "ds_read_b32 v30, v30 offset:3332",
                "v_add_lshl_u32 v28, v28, v7, 4",
                "ds_read_b32 v30, v30 offset:3332",
                "v_lshlrev_b32 v26, 4, v23",
                "v_lshlrev_b32 v25, 4, v24",
                "v_lshlrev_b32 v31, 4, v31",
                "ds_read_b32 v27, v27 offset:3332",
                "v_lshlrev_b32 v31, 4, v31",
                "ds_read_b32 v27, v27 offset:3332",
            ]
        );
    });
}

/// The positions start behind the colours of entries 0..255 (three dwords each from byte 260,
/// which the rules leave where they are) and end inside the program's group memory.
#[test]
fn the_cache_fits_its_group_memory() {
    with_fix(true, || {
        for fnv in [OPAQUE, ALPHA] {
            let offsets: Vec<u32> = text(&resolve_words(fnv))
                .iter()
                .filter(|t| t.starts_with("ds_"))
                .map(|t| t.rsplit("offset:").next().unwrap().parse().unwrap())
                .collect();
            assert_eq!(offsets.len(), 6, "{fnv:x}: one store and five reads of a position");
            let positions = offsets[0];
            assert!(offsets.iter().all(|&o| o == positions), "{fnv:x}: {offsets:?}");
            assert!(positions.is_multiple_of(4) && positions >= 260 + 12 * 256, "{fnv:x}: {positions}");
            assert!(positions + 4 * 256 <= lds_rule(length(fnv), fnv).unwrap());
        }
    });
}
