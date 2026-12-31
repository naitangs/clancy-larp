//! The two loops that the converter puts into the program of the light probes, `39f0e9aeb156a61c` (`emit/by_hash/code.rs`, "Light probes"):
//! run here word by word, for every way the eight cells about a point can lie and be used.
//!
//! The table is read as `emit::by_hash` reads it. A test in there would be part of the converter's source, which kept translations go by.

/// `emit::by_hash::Code`.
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
const S_NOP: u32 = 0xBF80_0000;

/// An instruction and where it stands, by its offset.
type Placed = std::collections::BTreeMap<usize, (usize, String)>;

/// The instructions of a rule at their place, in a program that has nothing else.
fn placed(rule: &Code) -> Placed {
    let mut code = [S_NOP.to_le_bytes()].concat().repeat(rule.len / 4 - 1);
    code.extend(0xBF81_0000u32.to_le_bytes());
    for (at, word) in (rule.from..rule.to).step_by(4).zip(rule.words) {
        code[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
    let there = clancy_native_shader::gfx10::decode(&code).unwrap().into_iter().filter(|i| (rule.from..rule.to).contains(&i.offset));
    there.map(|i| (i.offset, (i.offset + 4 * i.words.len(), i.text(false)))).collect()
}

/// Runs replaced code for one lane from its beginning until it is at `end`. `v` and `s` are the registers, `size` the two numbers at 0x408 of
/// the constants, `word` what the typed buffer has at an index. (Every other lane reads what the first one says.)
fn walk(all: &Placed, end: usize, v: &mut [u32; 64], s: &mut [u32; 106], size: [u32; 2], word: &dyn Fn(u32) -> u32) {
    let number = |t: &str| t.strip_prefix("0x").map_or_else(|| t.parse::<i64>().map(|n| n as u32), |t| u32::from_str_radix(t, 16)).ok();
    let first = |t: &str| t.trim_start_matches(['s', 'v', '[']).split(':').next().unwrap().parse::<usize>().unwrap();
    let (mut pc, mut scc) = (*all.first_key_value().unwrap().0, false);
    for _ in 0..400 {
        if pc == end {
            return;
        }
        let (next, text) = &all[&pc];
        let (next, (name, rest)) = (*next, text.split_once(' ').unwrap_or((text, "")));
        let o: Vec<&str> = rest.split(", ").collect();
        let of = |t: &str| match t.strip_prefix("lit(").map_or(t, |t| &t[..t.len() - 1]) {
            t if t.starts_with('s') => s[first(t)],
            t if t.starts_with('v') => v[first(t)],
            t if t.contains('.') => t.parse::<f32>().unwrap().to_bits(),
            t => number(t).unwrap(),
        };
        let f = |t: &str| f32::from_bits(of(t));
        let there = |t: &str| usize::from_str_radix(t.trim_start_matches("label_"), 16).unwrap();
        let mut put = None;
        pc = next;
        match name {
            "s_waitcnt" => {}
            "s_load_dwordx4" => put = Some(number(o[2]).unwrap()),
            "s_buffer_load_dwordx2" => {
                assert_eq!((of(o[1]), o[2]), (0x380, "0x000408"));
                s[first(o[0]) + 1] = size[1];
                put = Some(size[0]);
            }
            "buffer_load_format_x" => {
                assert_eq!((of(o[2]), o[3]), (0x640, "0 idxen"));
                put = Some(word(of(o[1])));
            }
            "v_fma_f32" => put = Some(f(o[1]).mul_add(f(o[2]), f(o[3])).to_bits()),
            "v_cvt_f32_u32" => put = Some((of(o[1]) as f32).to_bits()),
            "v_cvt_u32_f32" => put = Some(f(o[1]) as u32),
            "v_cvt_i32_f32" => put = Some(f(o[1]) as i32 as u32),
            "v_readfirstlane_b32" | "v_mov_b32" | "s_mov_b32" => put = Some(of(o[1])),
            "s_brev_b32" => put = Some(of(o[1]).reverse_bits()),
            "s_mul_i32" => put = Some(of(o[1]).wrapping_mul(of(o[2]))),
            "s_add_i32" => put = Some(of(o[1]).wrapping_add(of(o[2]))),
            "s_and_b32" => put = Some(of(o[1]) & of(o[2])),
            "s_or_b32" => put = Some(of(o[1]) | of(o[2])),
            "s_lshr_b32" => put = Some(of(o[1]) >> of(o[2])),
            "s_cmp_le_u32" => scc = of(o[0]) <= of(o[1]),
            "s_cmp_lt_u32" => scc = of(o[0]) < of(o[1]),
            "s_cmp_lt_i32" => scc = (of(o[0]) as i32) < of(o[1]) as i32,
            "s_cmp_eq_u32" => scc = of(o[0]) == of(o[1]),
            "s_branch" => pc = there(o[0]),
            "s_cbranch_scc1" => pc = if scc { there(o[0]) } else { next },
            // A far jump is the address behind this, and how far from there.
            "s_getpc_b64" => put = Some(next as u32),
            "s_add_u32" => {
                let (sum, over) = of(o[1]).overflowing_add(of(o[2]));
                (put, scc) = (Some(sum), over);
            }
            "s_addc_u32" => {}
            "s_setpc_b64" => pc = of(o[0]) as usize,
            _ => panic!("{text}"),
        }
        if let Some(put) = put {
            if o[0].starts_with('v') { v[first(o[0])] = put } else { s[first(o[0])] = put }
        }
    }
    panic!("it does not end");
}

/// Whether one of the eight cells about a point is free: each that lies inside is asked for, in either of the two places, and nothing else
/// comes out than the flag. (`by_hash/code.rs`, "Light probes".)
#[test]
fn a_light_probe_asks_all_eight_cells_about_it() {
    const LEN: usize = 333_760;
    // Where the place goes on; the registers of the point, of the level, of the flags before and of those behind.
    let places = [(0x23c8, 0x2a068, [14, 23, 24], 13, 27, 20), (0x2b358, 0x50708, [19, 20, 21], 18, 24, 17)];
    assert_eq!(CODE.iter().filter(|r| r.len == LEN).count(), places.len());
    let (wide, high) = (8, 4);
    for (from, end, point, level, flags, out) in places {
        let rule = CODE.iter().find(|r| (r.len, r.fnv, r.from) == (LEN, 0x8631_d364_a1b0_2e46, from)).unwrap();
        assert!(rule.every_host);
        let code = placed(rule);
        // Outside on either side, on the edge, and inside; well within a cell, and right on the border to the one before.
        for (cell, within) in (0..128).map(|n| ([n % 4, n / 4 % 4, n / 16 % 4], [0.25, 0.0][n / 64])) {
            let cell: [i32; 3] = std::array::from_fn(|k| [-1, 1, [wide, wide, high][k] - 1, [wide, wide, high][k]][cell[k]]);
            // (Towards zero: only what is a whole one below lies outside.)
            let at = |k: usize| cell[k] as f32 + if cell[k] < 0 { -within } else { within };
            for used in 0..256u32 {
                let near = |n: i32| [cell[0] + (n & 1), cell[1] + (n >> 1 & 1), cell[2] + (n >> 2)];
                let index = |[x, y, z]: [i32; 3]| (((2 * wide + x) * wide + y) * high + z) as u32;
                let inside = |[x, y, z]: [i32; 3]| (0..wide).contains(&x) && (0..wide).contains(&y) && (0..high).contains(&z);
                let word = |i: u32| {
                    let n = (0..8).find(|&n| inside(near(n)) && index(near(n)) == i).expect("a cell that lies inside");
                    0x5000_0123 | (used >> n & 1) << 29
                };
                let (mut v, mut s) = ([0; 64], [0; 106]);
                for (k, size) in [wide, wide, high].into_iter().enumerate() {
                    v[point[k]] = ((at(k) + 0.5) / size as f32 * 2.0 - 1.0).to_bits();
                }
                (v[level], s[flags]) = (2, 0x41);
                walk(&code, end, &mut v, &mut s, [wide as u32, high as u32], &word);
                let free = (0..8).any(|n| inside(near(n)) && used >> n & 1 == 0);
                assert_eq!((v[out], s[flags]), (0x41 | u32::from(free) << 3, 0x41), "{from:#x}: {cell:?} and {within}, {used:#x}");
            }
        }
    }
}
