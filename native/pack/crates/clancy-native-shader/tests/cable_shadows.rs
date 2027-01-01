//! The overhead cables in the sun's shadow maps: the title holds their radius to 2 cm at most, the rules of `by_hash/code.rs` to 3 cm at least.
//!
//! Here, not in `src/`: `emit/by_hash.rs` is among `clancy_native_shader::sources`, and a test added to it would change the
//! key of every kept translation.

use clancy_native_shader::gfx10;

/// `by_hash::Code`, for the table's text.
struct Code {
    len: usize,
    fnv: u64,
    from: usize,
    to: usize,
    words: &'static [u32],
    every_host: bool,
}
const DEFRAG_SCAN: &[u32] = include!("../src/emit/by_hash/defrag_scan.rs");
const CODE: &[Code] = include!("../src/emit/by_hash/code.rs");

/// The programs, with the title's words there.
const PROGRAMS: [(usize, u64, [u32; 2]); 3] = [
    (1856, 0xb12378ffe9f04728, [0x1E0A_0AFF, 0x3CA3_D70A]),
    (3648, 0x3387be8088dd650d, [0x1E1E_08FF, 0x3CA3_D70A]),
    (3648, 0x29eeed3da617c470, [0x1E1E_08FF, 0x3CA3_D70A]),
];

fn text(words: [u32; 2]) -> String {
    // (the decoder reads up to an s_endpgm)
    let code: Vec<u8> = words.iter().chain(&[0xBF81_0000]).flat_map(|w| w.to_le_bytes()).collect();
    gfx10::decode(&code).unwrap()[0].text(true)
}

#[test]
fn a_cable_is_held_to_three_centimetres_at_least() {
    assert!(!DEFRAG_SCAN.is_empty());
    for (len, fnv, title) in PROGRAMS {
        let rules: Vec<_> = CODE.iter().filter(|r| (r.len, r.fnv) == (len, fnv)).collect();
        let [rule] = rules[..] else { panic!("{} rules for {fnv:016x}", rules.len()) };
        assert!(rule.every_host && rule.to == rule.from + 8 && rule.to <= rule.len);
        let ours: [u32; 2] = rule.words.try_into().unwrap();
        let (title, said) = (text(title), text(ours));
        assert!(title.contains("v_min_f32") && said.contains("v_max_f32"), "{title}: {said}");
        // The same registers.
        assert_eq!(title.split_whitespace().last(), said.split_whitespace().last());
        assert_eq!(f32::from_bits(ours[1]), 0.03);
    }
}
