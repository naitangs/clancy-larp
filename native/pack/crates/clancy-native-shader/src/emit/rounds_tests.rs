//! A pixel program that takes its lanes apart in a loop asks once whether a lane is a helper on an RX 7000 card ([`super::asks_in_rounds`]).
use super::container::SigElement;
use super::{asks_in_rounds, lower, shader};
use crate::native::{NativeProgram, StageIo};
use crate::{HwStage, io, ir, resource, structure};

const V: u32 = 256;
const EXEC: u32 = 126;

const fn sop1(op: u32, sdst: u32, ssrc: u32) -> u32 {
    0xBE80_0000 | sdst << 16 | op << 8 | ssrc
}

const fn sop2(op: u32, sdst: u32, s0: u32, s1: u32) -> u32 {
    0x8000_0000 | op << 23 | sdst << 16 | s1 << 8 | s0
}

const fn vop1(op: u32, vdst: u32, src0: u32) -> u32 {
    0x7E00_0000 | vdst << 17 | op << 9 | src0
}

const fn vop2(op: u32, vdst: u32, vsrc1: u32, src0: u32) -> u32 {
    op << 25 | vdst << 17 | vsrc1 << 9 | src0
}

/// A pixel program that has its pixel's x as a number in `v7`, kills the pixels whose x and y are both odd, and has `behind` run by those that go
/// on and `before` by all. The target gets `v7`.
fn killing(before: &[u32], behind: &[u32]) -> NativeProgram {
    let end = [sop2(0x0E, EXEC, EXEC, 4), 0xF800_180F, 0x0707_0707, 0xBF81_0000]; // s_and_b32 exec_lo, exec_lo, s4; exp mrt0 done vm; s_endpgm
    let mut words = vec![
        sop1(0x03, 4, EXEC),    // s_mov_b32 s4, exec_lo
        sop1(0x09, EXEC, EXEC), // s_wqm_b32 exec_lo, exec_lo
        vop1(0x07, 4, V + 2),   // v_cvt_u32_f32 v4, v2 (the pixel's x)
        vop1(0x07, 5, V + 3),   // v_cvt_u32_f32 v5, v3 (its y)
        vop1(0x06, 7, V + 4),   // v_cvt_f32_u32 v7, v4
    ];
    words.extend(before);
    words.extend([
        vop2(0x1B, 6, 4, V + 5),                  // v_and_b32 v6, v5, v4
        vop2(0x1B, 6, 6, 0x81),                   // v_and_b32 v6, 1, v6
        sop1(0x03, 0, EXEC),                      // s_mov_b32 s0, exec_lo
        0x7C00_0000 | 0xD2 << 17 | 6 << 9 | 0x81, // v_cmpx_eq_u32 1, v6
        sop2(0x14, 4, 4, EXEC),                   // s_andn2_b32 s4, s4, exec_lo
        0xBF84_0000 | (2 + behind.len() + end.len()) as u32, // s_cbranch_scc0 dead
        sop1(0x09, 1, 4),                         // s_wqm_b32 s1, s4
        sop2(0x0E, EXEC, 0, 1),                   // s_and_b32 exec_lo, s0, s1
    ]);
    words.extend(behind);
    words.extend(end);
    words.extend([sop1(0x03, EXEC, 4), 0xF800_1890, 0, 0xBF81_0000]); // dead: s_mov_b32 exec_lo, s4; exp null done vm; s_endpgm
    NativeProgram {
        stage: HwStage::Ps,
        wave64: false,
        vgprs: 12,
        layout: Vec::new(),
        used: Vec::new(),
        // (i and j in v0 and v1, the pixel's place in v2 and v3.)
        io: StageIo::Ps { inputs: Vec::new(), input_addr: 0x302, db_shader_control: 0, cb_shader_mask: 0xF, patches: Vec::new() },
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

fn built(native: &NativeProgram) -> ir::Program {
    ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build")
}

/// Its lanes taken apart by `v4` and by `v5`, one value a round.
fn rounds() -> Vec<u32> {
    let one = |by: u32| {
        [
            sop1(0x03, 2, EXEC),                    // s_mov_b32 s2, exec_lo
            vop1(0x02, 6, V + by),                  // round: v_readfirstlane_b32 s6, v<by>
            0x7C00_0000 | 0xD2 << 17 | by << 9 | 6, // v_cmpx_eq_u32 s6, v<by>
            sop2(0x14, 2, 2, EXEC),                 // s_andn2_b32 s2, s2, exec_lo
            sop1(0x03, EXEC, 2),                    // s_mov_b32 exec_lo, s2
            0xBF85_FFFB,                            // s_cbranch_scc1 round
            sop1(0x03, EXEC, 1),                    // s_mov_b32 exec_lo, s1
        ]
    };
    [one(4), one(5)].concat()
}

#[test]
fn only_one_that_asks_in_a_loop_and_not_behind_an_export_asks_once() {
    let asks = |behind: &[u32]| asks_in_rounds(&built(&killing(&[], behind)));
    assert!(asks(&rounds()));
    assert!(!asks(&[vop1(0x02, 6, V + 4)]), "once, and not in a loop");
    let mut exported = vec![0xF800_100F, 0x0707_0707];
    exported.extend(rounds());
    assert!(!asks(&exported), "a lane may have become a helper at the export");
}

#[test]
fn the_question_is_asked_once_at_the_entry() {
    let native = killing(&[], &[vop1(0x02, 6, V + 4), vop1(0x02, 7, V + 5), vop2(0x03, 7, 7, 6), vop2(0x03, 7, 7, 7)]);
    let p = built(&native);
    let row = |name: &str, kind, interp| SigElement { name: name.into(), index: 0, kind, comp: 9, interp, row: Some(0), col: 0, cols: 4, usage: 0, half: false };
    let one = || {
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
        let io = io::raise(&p, &native).expect("io::raise");
        let (inputs, outputs) = (vec![row("SV_Position", 3, 4)], vec![row("SV_Target", 16, 0)]);
        lower::lower(&lower::Parts { native: &native, p: &p, st: &st, io: &io, res: &res, inputs, outputs, prims: Vec::new(), mesh_stride: 0 }).expect("lower")
    };
    let count = |f: &dyn Fn() -> lower::Lowered| shader::recording(f).1.iter().filter(|o| o.contains("isHelperLane")).count();
    assert_eq!(count(&|| lower::with_kills_going_on(one)), 2);
    assert_eq!(count(&|| lower::with_kills_going_on(|| lower::with_helper_at_entry(one))), 1);
}
