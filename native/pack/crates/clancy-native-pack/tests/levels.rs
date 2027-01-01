//! What an NVIDIA card's PC makes anew for the level of a texture behind a branch, by whole packs of made-up programs. (One test: the card is one for the
//! whole process.)
#[path = "../../clancy-native-shader/tests/page_boundaries/page_boundary_input.rs"]
#[allow(dead_code)]
mod page_boundary_input;

use clancy_native_pack::{Card, make, program, set_card};
use clancy_native_shader::emit::layer_gradients;

/// `image_sample`, and `image_sample_lz`, which says its level.
const ASKS: u32 = 0x20;
const SAYS: u32 = 0x27;

/// A pixel program that reads a texture at half its pixel's place, by the instruction of number `op`: every pixel, or (`apart`) those right of `s4`.
fn reads(op: u32, apart: bool) -> Vec<u8> {
    const VCC: u32 = 106;
    const EXEC: u32 = 126;
    let sop1 = |op: u32, to: u32, from: u32| 0xBE80_0000 | to << 16 | op << 8 | from;
    let mut code = vec![
        sop1(3, 1, 128),                                    // s_mov_b32 s1, 0
        0x3D << 26 | 3 << 18 | 16 << 6, 125 << 25,          // s_load_dwordx8 s[16:23], s[0:1], 0
        0x3D << 26 | 2 << 18 | 24 << 6, 125 << 25 | 32,     // s_load_dwordx4 s[24:27], s[0:1], 32
        8 << 25 | 2 << 17 | 240,                            // v_mul_f32 v2, 0.5, v0
        8 << 25 | 3 << 17 | 1 << 9 | 240,                   // v_mul_f32 v3, 0.5, v1
        0x7E00_0000 | 6 << 17 | 1 << 9 | 128,               // v_mov_b32 v6, 0
    ];
    if apart {
        code.extend([0x7C00_0000 | 1 << 17 | 4, sop1(0x3C, 10, VCC), 0xBF80_0000 | 8 << 16 | 2]); // v_cmp_lt_f32 vcc, s4, v0; s_and_saveexec_b32 s10, vcc; s_cbranch_execz
    }
    code.extend([0x3C << 26 | op << 18 | 1 << 8 | 1 << 3, 6 << 21 | 4 << 16 | 6 << 8 | 2]); // image_sample* v6, v[2:3], s[16:23], s[24:27]
    if apart {
        code.push(sop1(3, EXEC, 10)); // s_mov_b32 exec_lo, s10
    }
    code.extend([0xF800_180F, 0x0606_0606, 0xBF81_0000]); // exp mrt0 v6, v6, v6, v6 done vm; s_endpgm
    let layout = [[3, 0, 1, 0, 1 << 8], [0, 0, 4, 0, 4]]; // s0 a table (the root's second), s[4:7] constants
    let used = [[3 << 8, 0, 0, 0, 8 | 1 << 16], [1 | 3 << 8, 8, 0, 0, 4 | 1 << 16]]; // a view, and a sampler behind it
    let whole = page_boundary_input::pixel_container_of(&code, 12, &layout, &used);
    with_signatures(&whole, &[(b"ISG1", signature("SV_Position", 1)), (b"OSG1", signature("SV_Target", 64))])
}

/// One row of four floats that the system knows by the number `value`.
fn signature(name: &str, value: u32) -> Vec<u8> {
    let mut out: Vec<u8> = [1, 8, 0, 40, 0, value, 3, 0, 0xF, 0].iter().flat_map(|w: &u32| w.to_le_bytes()).collect();
    out.extend(name.bytes());
    out.resize((out.len() + 1).next_multiple_of(4), 0);
    out
}

/// `whole`, a container with one part, with `more` behind that.
fn with_signatures(whole: &[u8], more: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let word = |at: usize| u32::from_le_bytes(whole[at..at + 4].try_into().unwrap());
    assert_eq!((word(28), word(32)), (1, 36));
    let mut out = whole[..28].to_vec();
    out.extend((1 + more.len() as u32).to_le_bytes());
    let mut parts = whole[36..].to_vec();
    let mut places = vec![0];
    for (name, data) in more {
        places.push(parts.len());
        parts.extend(*name);
        parts.extend((data.len() as u32).to_le_bytes());
        parts.extend(data);
    }
    let first = 32 + 4 * places.len();
    places.iter().for_each(|at| out.extend(((first + at) as u32).to_le_bytes()));
    out.extend(parts);
    let size = out.len() as u32;
    out[24..28].copy_from_slice(&size.to_le_bytes());
    out
}

#[test]
fn an_nvidia_card_alone_makes_anew_what_asks_a_quad_for_a_level() {
    if std::env::vars().any(|(name, _)| name.starts_with("CLANCY_NATIVE_SHADER_") || name == "CLANCY_NATIVE_LAYER_GRADIENTS") {
        return;
    }
    // (The second is made anew for nothing: it comes out as it was.)
    let programs = [(0x11, reads(ASKS, true)), (0x12, reads(ASKS, false)), (0x13, reads(SAYS, true)), (0x14, reads(SAYS, false))];
    let nvidia = Card { nvidia: true, amd: false, rdna2: false, rdna3: false, lanes: 32, rays: true, barycentrics: true };
    let amd = Card { nvidia: false, amd: true, lanes: 64, ..nvidia };
    let other = Card { nvidia: false, ..nvidia };
    let at = std::env::temp_dir().join(format!("clancy-pack-levels-{}", std::process::id()));
    for card in [nvidia, Card { rays: false, ..nvidia }, other, Card { rdna3: true, ..amd }, amd] {
        let of = |name: &str, before| {
            let work = at.join(format!("work-{name}"));
            std::fs::create_dir_all(&work).unwrap();
            let out = at.join(name);
            let went = make(&programs, card, before, &work, &out, 2, &|_| Ok(()), &|_, _| ()).unwrap();
            assert!(went.missing.is_empty(), "{card}: {}", went.missing.iter().map(|m| m.why.as_str()).collect::<Vec<_>>().join("; "));
            (out, went.taken)
        };
        let (old, _) = of("old", None);
        // Each program has two forms, without the quad mask and with it.
        assert_eq!(of("behind", Some(old.as_path())).1, if card.nvidia { 4 } else { 8 }, "{card}");
        set_card(card);
        assert_eq!(layer_gradients(), card.nvidia, "{card}");
        let by_gradients = |n: usize| {
            let made = program(programs[n].0, &programs[n].1, false);
            assert_eq!(made.len(), 2);
            made.into_iter().map(|made| made.ok().unwrap().code).map(|code| names(&code, "sampleGrad")).collect::<Vec<_>>()
        };
        assert_eq!([0, 1, 2, 3].map(by_gradients), [vec![card.nvidia; 2], vec![false; 2], vec![false; 2], vec![false; 2]], "{card}");
        std::fs::remove_dir_all(&at).unwrap();
    }
}

/// Whether `code` declares a function with `name` in its own: its letters stand in the bitcode one behind the other, each in as many bits.
fn names(code: &[u8], name: &str) -> bool {
    let bit = |at: usize| code[at / 8] >> (at % 8) & 1;
    let letter = |at: usize, bits: usize| (0..bits).fold(0u32, |n, k| n | u32::from(bit(at + k)) << k);
    let all = 8 * code.len();
    // (An operand of an unabbreviated record: six bits at a time, the sixth says that more follow.)
    let is = |mut at: usize| {
        name.bytes().all(|c| {
            if at + 12 > all {
                return false;
            }
            let (low, high) = (letter(at, 6), letter(at + 6, 6));
            at += 12;
            low == u32::from(c) & 31 | 32 && high == u32::from(c) >> 5
        })
    };
    (0..all).any(is)
}
