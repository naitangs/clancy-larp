//! Opt-in SM 6.6 native DXIL bit, perm, and integer min/max lowering
//! (`CLANCY_NATIVE_BIT_OPS=1`: `Ubfe`/`Ibfe`, `Msad`, `IMax`/`IMin`/`UMax`/`UMin`,
//! hoisted dynamic `v_perm_b32`, and coalesced constant `v_perm_b32`) and quad-local
//! `ds_swizzle_b32` lifting (`CLANCY_QUAD_SWIZZLE=1`).

use super::super::bitcode::{Attr, Bin, V, pred};
use super::super::shader::flags;
use super::Lower;

impl Lower<'_> {
    /// Native DXIL `Ibfe` (51) / `Ubfe` (52) via `dx.op.tertiary.i32(op, width, offset, value)`.
    ///
    /// When `width_lt32` is true (e.g. `v_bfe_{u32,i32}` where width is 5-bit,
    /// or `s_bfe_{u32,i32}` with constant width < 32), emits a single DXIL op.
    /// Otherwise guards `width >= 32` with `select(width >= 32, a >> (off & 31), bfe)`.
    pub(super) fn bfe_native(
        &mut self,
        a: V,
        off: V,
        width: V,
        signed: bool,
        width_lt32: bool,
    ) -> V {
        let c = self.cur;
        let i32t = self.s.t.i32;
        let op = if signed { 51 } else { 52 };
        let res = self
            .s
            .op(c, "tertiary.i32", Attr::ReadNone, i32t, op, &[width, off, a]);
        if width_lt32 {
            return res;
        }
        let k31 = self.s.m.i32(31);
        let k32 = self.s.m.i32(32);
        let off5 = self.s.m.bin(c, Bin::And, off, k31);
        let shift = if signed { Bin::AShr } else { Bin::LShr };
        let full_val = self.s.m.bin(c, shift, a, off5);
        let full = self.s.m.cmp(c, pred::IUGE, width, k32);
        self.s.m.select(c, full, full_val, res)
    }

    /// Native DXIL `Msad` (50) for `v_msad_u8 dst, src0, src1, src2`.
    ///
    /// RDNA2 `v_msad_u8` masks bytes where `src1` (`b`) is 0 and computes
    /// `sum_i (b_i != 0 ? |a_i - b_i| : 0) + d`.
    /// DXIL `dx.op.tertiary.i32(50, ref, src, accum)` masks bytes where `ref`
    /// is 0, so `ref = b`, `src = a`, `accum = d`.
    pub(super) fn msad_native(&mut self, a: V, b: V, d: V) -> V {
        let c = self.cur;
        let i32t = self.s.t.i32;
        self.s.flags |= flags::SHADER_EXTENSIONS_11_1;
        self.s
            .op(c, "tertiary.i32", Attr::ReadNone, i32t, 50, &[b, a, d])
    }

    /// Native DXIL `IMax` (37) / `IMin` (38) / `UMax` (39) / `UMin` (40).
    pub(super) fn minmax_i32_native(&mut self, name: &str, a: V, b: V) -> V {
        let c = self.cur;
        let i32t = self.s.t.i32;
        let op = match name {
            "v_max_i32" => 37,
            "v_min_i32" => 38,
            "v_max_u32" => 39,
            _ => 40,
        };
        self.s
            .op(c, "binary.i32", Attr::ReadNone, i32t, op, &[a, b])
    }

    /// Native DXIL 3-operand integer `min3` / `max3` / `med3` using
    /// `IMax` (37), `IMin` (38), `UMax` (39), `UMin` (40).
    pub(super) fn minmax3_i32_native(&mut self, name: &str, a: V, b: V, d: V) -> V {
        let c = self.cur;
        let i32t = self.s.t.i32;
        let (min_op, max_op) = if name.ends_with("i32") {
            (38, 37)
        } else {
            (40, 39)
        };
        let mut op2 = |op, x, y| {
            self.s
                .op(c, "binary.i32", Attr::ReadNone, i32t, op, &[x, y])
        };
        match &name[2..6] {
            "min3" => {
                let t = op2(min_op, a, b);
                op2(min_op, t, d)
            }
            "max3" => {
                let t = op2(max_op, a, b);
                op2(max_op, t, d)
            }
            _ => {
                let lo = op2(min_op, a, b);
                let hi = op2(max_op, a, b);
                let t = op2(min_op, hi, d);
                op2(max_op, lo, t)
            }
        }
    }

    /// Hoisted dynamic `v_perm_b32`: computes the 4 sign-mask bytes
    /// `(8: b[15], 9: b[31], 10: a[15], 11: a[31])` once outside `for i in 0..4`.
    #[allow(dead_code)]
    pub(super) fn perm_b32_dyn_native(&mut self, a: V, b: V, sv: V) -> V {
        let c = self.cur;
        let ff = self.s.m.i32(0xFF);
        let k16 = self.s.m.i32(16);
        let k31 = self.s.m.i32(31);
        let sign_byte = |l: &mut Self, src: V, shl16: bool| {
            let t = if shl16 {
                l.s.m.bin(c, Bin::Shl, src, k16)
            } else {
                src
            };
            let t = l.s.m.bin(c, Bin::AShr, t, k31);
            l.s.m.bin(c, Bin::And, t, ff)
        };
        let signs = [
            (8u32, sign_byte(self, b, true)),
            (9, sign_byte(self, b, false)),
            (10, sign_byte(self, a, true)),
            (11, sign_byte(self, a, false)),
        ];
        let zero = self.s.m.i32(0);
        let three = self.s.m.i32(3);
        let four = self.s.m.i32(4);
        let k12 = self.s.m.i32(12);
        let mut r: Option<V> = None;
        for i in 0..4u32 {
            let sel = if i == 0 {
                self.s.m.bin(c, Bin::And, sv, ff)
            } else {
                let sh = self.s.m.i32(8 * i);
                let s = self.s.m.bin(c, Bin::LShr, sv, sh);
                self.s.m.bin(c, Bin::And, s, ff)
            };
            let high = self.s.m.bin(c, Bin::And, sel, four);
            let high = self.s.m.cmp(c, pred::NE, high, zero);
            let word = self.s.m.select(c, high, a, b);
            let index = self.s.m.bin(c, Bin::And, sel, three);
            let bits = self.s.m.bin(c, Bin::Shl, index, three);
            let x = self.s.m.bin(c, Bin::LShr, word, bits);
            let mut byte = self.s.m.bin(c, Bin::And, x, ff);
            for &(n, sbyte) in &signs {
                let kn = self.s.m.i32(n);
                let is = self.s.m.cmp(c, pred::EQ, sel, kn);
                byte = self.s.m.select(c, is, sbyte, byte);
            }
            let is12 = self.s.m.cmp(c, pred::EQ, sel, k12);
            byte = self.s.m.select(c, is12, zero, byte);
            let above = self.s.m.cmp(c, pred::IUGT, sel, k12);
            byte = self.s.m.select(c, above, ff, byte);
            let shifted = if i == 0 {
                byte
            } else {
                let at = self.s.m.i32(8 * i);
                self.s.m.bin(c, Bin::Shl, byte, at)
            };
            r = Some(match r {
                None => shifted,
                Some(acc) => self.s.m.bin(c, Bin::Or, acc, shifted),
            });
        }
        r.unwrap()
    }

    /// Coalesced constant-selector `v_perm_b32`: groups bytes from the same
    /// source with the same shift delta, coalesces repeated sign-extension
    /// codes (8..=11) and 0xFF constants (>= 13), and omits redundant masks
    /// when shift already zeroes bits outside the target byte positions.
    #[allow(dead_code)]
    pub(super) fn perm_b32_const_native(&mut self, a: V, b: V, sel: u32) -> V {
        let c = self.cur;
        // Source byte groups: index = (is_a * 7) + (delta + 3), delta in -3..=3.
        let mut src_masks = [0u32; 14];
        let mut sign_masks = [0u32; 4]; // codes 8..=11
        let mut ff_mask = 0u32;

        for i in 0..4u32 {
            let pick = (sel >> (8 * i)) & 0xFF;
            let byte_mask = 0xFFu32 << (8 * i);
            match pick {
                0..=7 => {
                    let is_a = usize::from(pick >= 4);
                    let src_byte = (pick & 3) as i32;
                    let delta = (i as i32) - src_byte; // -3..=3
                    let slot = is_a * 7 + (delta + 3) as usize;
                    src_masks[slot] |= byte_mask;
                }
                8..=11 => {
                    sign_masks[(pick - 8) as usize] |= byte_mask;
                }
                12 => {}
                _ => {
                    ff_mask |= byte_mask;
                }
            }
        }

        let mut acc: Option<V> = (ff_mask != 0).then(|| self.s.m.i32(ff_mask));
        let mut push = |l: &mut Self, term: V| {
            acc = Some(match acc {
                None => term,
                Some(prev) => l.s.m.bin(c, Bin::Or, prev, term),
            });
        };

        for is_a in 0..2usize {
            let src = if is_a == 1 { a } else { b };
            for d_idx in 0..7usize {
                let out_mask = src_masks[is_a * 7 + d_idx];
                if out_mask == 0 {
                    continue;
                }
                let delta = (d_idx as i32) - 3;
                let (mut v, valid_bits) = if delta == 0 {
                    (src, u32::MAX)
                } else if delta > 0 {
                    let sh = (delta as u32) * 8;
                    let ksh = self.s.m.i32(sh);
                    (self.s.m.bin(c, Bin::Shl, src, ksh), u32::MAX << sh)
                } else {
                    let sh = ((-delta) as u32) * 8;
                    let ksh = self.s.m.i32(sh);
                    (self.s.m.bin(c, Bin::LShr, src, ksh), u32::MAX >> sh)
                };
                if (valid_bits & !out_mask) != 0 {
                    let km = self.s.m.i32(out_mask);
                    v = self.s.m.bin(c, Bin::And, v, km);
                }
                push(self, v);
            }
        }

        for (k, &out_mask) in sign_masks.iter().enumerate() {
            if out_mask == 0 {
                continue;
            }
            let src = if k < 2 { b } else { a };
            let mut t = if k % 2 == 0 {
                let k16 = self.s.m.i32(16);
                self.s.m.bin(c, Bin::Shl, src, k16)
            } else {
                src
            };
            let k31 = self.s.m.i32(31);
            t = self.s.m.bin(c, Bin::AShr, t, k31);
            if out_mask != u32::MAX {
                let km = self.s.m.i32(out_mask);
                t = self.s.m.bin(c, Bin::And, t, km);
            }
            push(self, t);
        }

        acc.unwrap_or_else(|| self.s.m.i32(0))
    }

    /// Static `[u8; 4]` quad-lane mapping for a quad-local `ds_swizzle_b32`
    /// `offset` (QDMode `offset & 0x8000 != 0` or quad-local BitMode).
    #[allow(dead_code)]
    pub(super) fn quad_swizzle_lanes(offset: u32) -> [u8; 4] {
        if offset & 0x8000 != 0 {
            [0, 1, 2, 3].map(|i| (offset >> (2 * i) & 3) as u8)
        } else {
            [0, 1, 2, 3].map(|i| ((i & offset | (offset >> 5 & 3)) ^ (offset >> 10 & 3)) as u8 & 3)
        }
    }

    /// Native SM 6.6 32x32->64 multiply-high via `dx.op.binaryWithTwoOuts.i32`
    /// (`IMul` = 41 / `UMul` = 42), avoiding `i64` promotion (`flags::INT64`).
    /// Field 0 of `%dx.types.twoi32` is `hi` (field 1 is `lo`).
    pub(super) fn mul_hi_native(&mut self, a: V, b: V, signed: bool) -> V {
        let c = self.cur;
        let i32t = self.s.t.i32;
        let two = self.s.m.named_struct("dx.types.twoi32", vec![i32t, i32t]);
        let op = if signed { 41 } else { 42 };
        let res = self
            .s
            .op(c, "binaryWithTwoOuts.i32", Attr::ReadNone, two, op, &[a, b]);
        self.s.m.extract(c, res, 0)
    }
}

#[cfg(test)]
mod tests {
    use crate::dxbc::{Container, FourCC};
    use crate::emit::{TEST_NATIVE_BIT_OPS, TEST_QUAD_SWIZZLE, container, emit};
    use crate::native::{
        ComputeIo, HwStage, MeshIo, NativeProgram, ResourceType, RootParam, RootType, StageIo,
        UsedResource,
    };
    use crate::{io, ir, resource, structure};

    const S_ENDPGM: u32 = 0xBF81_0000;

    struct BitOpsGuard(Option<bool>);
    impl BitOpsGuard {
        fn set(on: bool) -> Self {
            Self(TEST_NATIVE_BIT_OPS.replace(Some(on)))
        }
    }
    impl Drop for BitOpsGuard {
        fn drop(&mut self) {
            TEST_NATIVE_BIT_OPS.set(self.0);
        }
    }

    struct QuadSwizzleGuard(Option<bool>);
    impl QuadSwizzleGuard {
        fn set(on: bool) -> Self {
            Self(TEST_QUAD_SWIZZLE.replace(Some(on)))
        }
    }
    impl Drop for QuadSwizzleGuard {
        fn drop(&mut self) {
            TEST_QUAD_SWIZZLE.set(self.0);
        }
    }

    fn vgpr(n: u32) -> u32 {
        256 + n
    }

    fn vop3(op: u32, vdst: u32, src0: u32, src1: u32, src2: u32) -> [u32; 2] {
        [
            0xD400_0000 | (op << 16) | (vdst & 0xFF),
            (src0 & 0x1FF) | ((src1 & 0x1FF) << 9) | ((src2 & 0x1FF) << 18),
        ]
    }

    /// Minimal compute shader: loads s[8:11] UAV descriptor, moves s0..s3 into
    /// v0..v3, executes `body`, stores v0 to UAV dword 0.
    fn emit_cs(body: &[u32]) -> Vec<u8> {
        let mut words = vec![
            0xBE85_0380,                           // s_mov_b32 s5, 0
            0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,  // s_load_dwordx4 s[8:11], s[4:5], 0
            125 << 25,
            0x7E00_0200, // v_mov_b32 v0, s0
            0x7E02_0201, // v_mov_b32 v1, s1
            0x7E04_0202, // v_mov_b32 v2, s2
            0x7E06_0203, // v_mov_b32 v3, s3
        ];
        words.extend_from_slice(body);
        words.extend_from_slice(&[
            0x38 << 26 | 0x1C << 18,
            0x80 << 24 | 2 << 16, // buffer_store_dword v0, off, s[8:11], 0
            S_ENDPGM,
        ]);
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 16,
            layout: vec![
                RootParam {
                    root: RootType::Constants,
                    table_offset_dwords: 0,
                    sgprs: 4,
                    base_register: 0,
                    user_data: 0,
                    slot: 0,
                },
                RootParam {
                    root: RootType::Table,
                    table_offset_dwords: 0,
                    sgprs: 1,
                    base_register: 0,
                    user_data: 4,
                    slot: 1,
                },
            ],
            used: vec![UsedResource {
                kind: ResourceType::Uav,
                root: RootType::Table,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 4,
                user_data: 4,
                slot: 1,
            }],
            io: StageIo::Cs(ComputeIo {
                rsrc2: 5 << 1,
                threads: [1, 1, 1],
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let container_bytes = crate::emit::container::build(&[]);
        let c = Container::parse(&container_bytes).unwrap();
        let p = ir::build(&native.patched_code(), native.wave64, native.vgprs).unwrap();
        let st = structure::structure(&p).unwrap();
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
        let io = io::raise(&p, &native).unwrap();
        emit(&c, &native, &p, &st, &io, &res).expect("emit cs").dxil
    }

    fn validate_dxil(dxil: &[u8]) {
        #[cfg(windows)]
        {
            if let Ok(mut v) = crate::emit::validator::Validator::load(
                crate::emit::validator::Validator::default_path().as_deref(),
            ) {
                v.validate(&mut dxil.to_vec())
                    .unwrap_or_else(|e| panic!("SM 6.6 DXIL validation failed: {e}"));
            }
        }
        #[cfg(not(windows))]
        let _ = dxil;
    }

    #[test]
    fn native_bfe_u32_i32_and_sbfe_validate() {
        let mut body = Vec::new();
        // v_bfe_u32 v0, v0, v1, v2 (VOP3 0x148)
        body.extend_from_slice(&vop3(0x148, 0, vgpr(0), vgpr(1), vgpr(2)));
        // v_bfe_i32 v0, v0, v1, v2 (VOP3 0x149)
        body.extend_from_slice(&vop3(0x149, 0, vgpr(0), vgpr(1), vgpr(2)));
        // Second dynamic pair chained into v0 so native intrinsic savings exceed declaration overhead.
        body.extend_from_slice(&vop3(0x148, 0, vgpr(0), vgpr(2), vgpr(1)));
        body.extend_from_slice(&vop3(0x149, 0, vgpr(0), vgpr(1), vgpr(2)));
        // s_bfe_u32 s2, s0, 0x00080004 (SOP2 op 0x26 = 38: lit src1 = 255)
        body.push((0b10 << 30) | (0x26 << 23) | (2 << 16) | (255 << 8) | 0);
        body.push(0x0008_0004);
        // s_bfe_i32 s3, s2, s1 (SOP2 op 0x27 = 39: dynamic src1)
        body.push((0b10 << 30) | (0x27 << 23) | (3 << 16) | (1 << 8) | 2);
        // v_add_nc_u32 v0, v0, s3 -> combine via v_or_b32 v0, s3, v0
        body.push(0x3600_0003);

        let dxil_off = {
            let _g = BitOpsGuard::set(false);
            emit_cs(&body)
        };
        validate_dxil(&dxil_off);

        let dxil_on = {
            let _g = BitOpsGuard::set(true);
            emit_cs(&body)
        };
        validate_dxil(&dxil_on);
        assert!(
            dxil_on.len() < dxil_off.len(),
            "native bfe should emit smaller DXIL ({} vs {})",
            dxil_on.len(),
            dxil_off.len()
        );
    }

    #[test]
    fn native_msad_u8_validates() {
        // v_msad_u8 v0, v0, v1, v2 (VOP3 0x171)
        crate::emit::TEST_NVIDIA_FORMS.set(Some(true));
        let body = vop3(0x171, 0, vgpr(0), vgpr(1), vgpr(2));

        let dxil_off = {
            let _g = BitOpsGuard::set(false);
            emit_cs(&body)
        };
        validate_dxil(&dxil_off);

        let dxil_on = {
            let _g = BitOpsGuard::set(true);
            emit_cs(&body)
        };
        validate_dxil(&dxil_on);
        assert!(
            dxil_on.len() < dxil_off.len(),
            "native msad_u8 should emit smaller DXIL ({} vs {})",
            dxil_on.len(),
            dxil_off.len()
        );
    }

    #[test]
    fn native_perm_b32_dyn_and_const_validate() {
        let mut body = Vec::new();
        // Dynamic v_perm_b32 v0, v0, v1, v2 (VOP3 0x344)
        body.extend_from_slice(&vop3(0x344, 0, vgpr(0), vgpr(1), vgpr(2)));
        // Constant v_perm_b32 v0, v0, v1, 0x05040302 (halfword pack)
        body.extend_from_slice(&vop3(0x344, 0, vgpr(0), vgpr(1), 255));
        body.push(0x0504_0302);
        // Constant v_perm_b32 v0, v0, v1, 0x0C0D0800 (zero, 0xFF, sign of b[15], b[0])
        body.extend_from_slice(&vop3(0x344, 0, vgpr(0), vgpr(1), 255));
        body.push(0x0C0D_0800);
        // Constant v_perm_b32 v0, v0, v1, 0x09090100 (sign-extend lo16 of b)
        body.extend_from_slice(&vop3(0x344, 0, vgpr(0), vgpr(1), 255));
        body.push(0x0909_0100);

        let dxil_off = {
            let _g = BitOpsGuard::set(false);
            emit_cs(&body)
        };
        validate_dxil(&dxil_off);

        let dxil_on = {
            let _g = BitOpsGuard::set(true);
            emit_cs(&body)
        };
        validate_dxil(&dxil_on);
        assert!(
            dxil_on.len() <= dxil_off.len(),
            "native perm_b32 should not grow DXIL ({} vs {})",
            dxil_on.len(),
            dxil_off.len()
        );
    }

    #[test]
    fn native_minmax_and_med3_validate() {
        let mut body = Vec::new();
        // v_max_i32 (0x112), v_min_i32 (0x111), v_max_u32 (0x114), v_min_u32 (0x113)
        body.extend_from_slice(&vop3(0x112, 0, vgpr(0), vgpr(1), 0));
        body.extend_from_slice(&vop3(0x111, 0, vgpr(0), vgpr(2), 0));
        body.extend_from_slice(&vop3(0x114, 0, vgpr(0), vgpr(1), 0));
        body.extend_from_slice(&vop3(0x113, 0, vgpr(0), vgpr(3), 0));
        // v_min3_i32 (0x151), v_max3_i32 (0x154), v_min3_u32 (0x152), v_max3_u32 (0x155)
        body.extend_from_slice(&vop3(0x151, 0, vgpr(0), vgpr(1), vgpr(2)));
        body.extend_from_slice(&vop3(0x154, 0, vgpr(0), vgpr(1), vgpr(3)));
        body.extend_from_slice(&vop3(0x152, 0, vgpr(0), vgpr(1), vgpr(2)));
        body.extend_from_slice(&vop3(0x155, 0, vgpr(0), vgpr(1), vgpr(3)));
        // v_med3_i32 (0x157), v_med3_u32 (0x158)
        body.extend_from_slice(&vop3(0x157, 0, vgpr(0), vgpr(1), vgpr(2)));
        body.extend_from_slice(&vop3(0x158, 0, vgpr(0), vgpr(1), vgpr(3)));

        let dxil_off = {
            let _g = BitOpsGuard::set(false);
            emit_cs(&body)
        };
        validate_dxil(&dxil_off);

        let dxil_on = {
            let _g = BitOpsGuard::set(true);
            emit_cs(&body)
        };
        validate_dxil(&dxil_on);
    }

    fn ds_swizzle(dst: u32, src: u32, offset: u32) -> [u32; 2] {
        [0xD800_0000 | (0x35 << 18) | (offset & 0xFFFF), (dst << 24) | (src & 0xFF)]
    }

    fn sfi0_flags(dxil: &[u8]) -> u64 {
        let c = Container::parse(dxil).expect("parse dxil");
        let part = c.part(FourCC::SFI0).expect("SFI0 part");
        u64::from_le_bytes(part.data[..8].try_into().unwrap())
    }

    #[test]
    fn quad_swizzle_compute_validates_and_shrinks() {
        let mut body = Vec::new();
        // QDMode: swap X (0x80B1), swap Y (0x804E), broadcast lane 0 (0x8000)
        body.extend_from_slice(&ds_swizzle(1, 0, 0x80B1));
        body.extend_from_slice(&ds_swizzle(2, 1, 0x804E));
        body.extend_from_slice(&ds_swizzle(3, 2, 0x8000));
        // Quad-local BitMode: xor X (and=0x1F, or=0, xor=1 -> 0x041F),
        // broadcast lane 2 (and=0x1C, or=2<<5, xor=0 -> 0x005C)
        body.extend_from_slice(&ds_swizzle(0, 3, 0x041F));
        body.extend_from_slice(&ds_swizzle(0, 0, 0x005C));

        let emit_cs_32 = |on: bool| {
            let _g = QuadSwizzleGuard::set(on);
            let mut words = vec![
                0xBE85_0380,
                0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
                125 << 25,
                0x7E00_0200, // v_mov_b32 v0, s0
            ];
            words.extend_from_slice(&body);
            words.extend_from_slice(&[
                0x38 << 26 | 0x1C << 18,
                0x80 << 24 | 2 << 16,
                S_ENDPGM,
            ]);
            let native = NativeProgram {
                stage: HwStage::Cs,
                wave64: false,
                vgprs: 16,
                layout: vec![
                    RootParam {
                        root: RootType::Constants,
                        table_offset_dwords: 0,
                        sgprs: 4,
                        base_register: 0,
                        user_data: 0,
                        slot: 0,
                    },
                    RootParam {
                        root: RootType::Table,
                        table_offset_dwords: 0,
                        sgprs: 1,
                        base_register: 0,
                        user_data: 4,
                        slot: 1,
                    },
                ],
                used: vec![UsedResource {
                    kind: ResourceType::Uav,
                    root: RootType::Table,
                    table_offset_dwords: 0,
                    lower_bound: 0,
                    stride: 0,
                    dwords: 4,
                    user_data: 4,
                    slot: 1,
                }],
                io: StageIo::Cs(ComputeIo {
                    rsrc2: 5 << 1,
                    threads: [32, 1, 1],
                }),
                code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
            };
            let container_bytes = crate::emit::container::build(&[]);
            let c = Container::parse(&container_bytes).unwrap();
            let p = ir::build(&native.patched_code(), native.wave64, native.vgprs).unwrap();
            let st = structure::structure(&p).unwrap();
            let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
            let io = io::raise(&p, &native).unwrap();
            emit(&c, &native, &p, &st, &io, &res).expect("emit cs").dxil
        };

        let dxil_off = emit_cs_32(false);
        validate_dxil(&dxil_off);

        let dxil_on = emit_cs_32(true);
        validate_dxil(&dxil_on);
        assert_ne!(
            sfi0_flags(&dxil_on) & 0x4000,
            0,
            "quad_swizzle compute should set WAVE_OPS flag"
        );
        assert!(
            dxil_on.len() < dxil_off.len(),
            "quad_swizzle compute should emit smaller DXIL ({} vs {})",
            dxil_on.len(),
            dxil_off.len()
        );
    }

    #[test]
    fn quad_swizzle_mesh_validates_and_shrinks() {
        let mut words = vec![
            0xD765_0001u32, // v_mbcnt_lo_u32_b32 v1, -1, 0
            0x0001_00C1,
        ];
        // QDMode swap X (0x80B1) + broadcast lane 0 (0x8000) + BitMode xor Y (0x081F)
        words.extend_from_slice(&ds_swizzle(2, 1, 0x80B1));
        words.extend_from_slice(&ds_swizzle(3, 2, 0x8000));
        words.extend_from_slice(&ds_swizzle(4, 3, 0x081F));
        words.extend_from_slice(&[
            0x7E08_0D04, // v_cvt_f32_u32 v4, v4
            0x7E0A_02F0, // v_mov_b32 v5, 0.5
            0x7E0C_02F0, // v_mov_b32 v6, 0.5
            0x7E0E_02F2, // v_mov_b32 v7, 1.0
            0x7E12_02FF, // v_mov_b32 v9, prim
            (1 << 10) | (2 << 20),
            0xF800_0941, // exp prim v9, off, off, off done
            0x0000_0009,
            0xF800_08CF, // exp pos0 v4, v5, v6, v7 done
            0x0706_0504,
            S_ENDPGM,
        ]);
        let native = NativeProgram {
            stage: HwStage::Ms,
            wave64: false,
            vgprs: 10,
            layout: vec![],
            used: vec![],
            io: StageIo::Ms(MeshIo {
                outputs: vec![],
                clip_cntl: 0,
                threads: 32,
                max_vertices: 32,
                max_primitives: 32,
                topology: 2,
                lds_bytes: 0,
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let position = container::SigElement {
            name: "SV_Position".into(),
            index: 0,
            kind: 3,
            comp: 9,
            interp: 0,
            row: Some(0),
            col: 0,
            cols: 4,
            usage: 0xF,
            half: false,
        };
        let osg1 = container::signature(&[position], false);
        let bytes = crate::emit::container::build(&[(b"OSG1", &osg1)]);
        let c = Container::parse(&bytes).unwrap();
        let p = ir::build(&native.patched_code(), native.wave64, native.vgprs).unwrap();
        let st = structure::structure(&p).unwrap();
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
        let io = io::raise(&p, &native).unwrap();

        let dxil_off = {
            let _g = QuadSwizzleGuard::set(false);
            emit(&c, &native, &p, &st, &io, &res).expect("emit ms off").dxil
        };
        validate_dxil(&dxil_off);

        let dxil_on = {
            let _g = QuadSwizzleGuard::set(true);
            emit(&c, &native, &p, &st, &io, &res).expect("emit ms on").dxil
        };
        validate_dxil(&dxil_on);
        assert_ne!(
            sfi0_flags(&dxil_on) & 0x4000,
            0,
            "quad_swizzle mesh should set WAVE_OPS flag"
        );
        assert!(
            dxil_on.len() < dxil_off.len(),
            "quad_swizzle mesh should emit smaller DXIL ({} vs {})",
            dxil_on.len(),
            dxil_off.len()
        );
    }

    #[test]
    fn native_mul_hi_validates_without_int64() {
        let mut body = Vec::new();
        // v_mul_hi_u32 v0, v0, v1 (VOP3 0x16A)
        body.extend_from_slice(&vop3(0x16A, 0, vgpr(0), vgpr(1), 0));
        // v_mul_hi_i32 v0, v0, v2 (VOP3 0x16C)
        body.extend_from_slice(&vop3(0x16C, 0, vgpr(0), vgpr(2), 0));
        // s_mul_hi_u32 s2, s0, s1 (SOP2 0x35)
        body.push((0b10 << 30) | (0x35 << 23) | (2 << 16) | (1 << 8) | 0);
        // s_mul_hi_i32 s3, s2, s3 (SOP2 0x36)
        body.push((0b10 << 30) | (0x36 << 23) | (3 << 16) | (3 << 8) | 2);
        // v_or_b32 v0, s3, v0
        body.push(0x3600_0003);

        let dxil_off = {
            let _g = BitOpsGuard::set(false);
            emit_cs(&body)
        };
        validate_dxil(&dxil_off);
        assert_ne!(
            sfi0_flags(&dxil_off) & 0x8000,
            0,
            "fallback mul_hi should set INT64 flag"
        );

        let dxil_on = {
            let _g = BitOpsGuard::set(true);
            emit_cs(&body)
        };
        validate_dxil(&dxil_on);
        assert_eq!(
            sfi0_flags(&dxil_on) & 0x8000,
            0,
            "native mul_hi should not set INT64 flag"
        );

        // Runtime check on WARP & hardware: verify extract(res, 0) returns the HIGH
        // 32 bits for both unsigned (UMul) and signed (IMul) 32x32->64 products.
        #[cfg(windows)]
        {
            let _one = crate::emit::host::GPU_TEST_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for warp in [true, false] {
                let Ok(host) = crate::emit::host::Host::with_warp(warp) else {
                    continue;
                };
                for (op, a, b, want) in [
                    (0x16Au32, 0xFFFF_FFFFu32, 0xFFFF_FFFFu32, 0xFFFF_FFFEu32),
                    (0x16Au32, 0x8000_0000u32, 2u32, 1u32),
                    (0x16Cu32, (-2i32) as u32, 3u32, (-1i32) as u32),
                    (0x16Cu32, 0x8000_0000u32, 0x8000_0000u32, 0x4000_0000u32),
                ] {
                    let body = vop3(op, 0, vgpr(0), vgpr(1), 0);
                    let mut words = vec![
                        0xBE85_0380,
                        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
                        125 << 25,
                        0x7E00_0200,
                        0x7E02_0201,
                    ];
                    words.extend_from_slice(&body);
                    words.extend_from_slice(&[
                        0x38 << 26 | 0x1C << 18,
                        0x80 << 24 | 2 << 16,
                        S_ENDPGM,
                    ]);
                    let native = NativeProgram {
                        stage: HwStage::Cs,
                        wave64: false,
                        vgprs: 16,
                        layout: vec![
                            RootParam {
                                root: RootType::Constants,
                                table_offset_dwords: 0,
                                sgprs: 4,
                                base_register: 0,
                                user_data: 0,
                                slot: 0,
                            },
                            RootParam {
                                root: RootType::Table,
                                table_offset_dwords: 0,
                                sgprs: 1,
                                base_register: 0,
                                user_data: 4,
                                slot: 1,
                            },
                        ],
                        used: vec![UsedResource {
                            kind: ResourceType::Uav,
                            root: RootType::Table,
                            table_offset_dwords: 0,
                            lower_bound: 0,
                            stride: 0,
                            dwords: 4,
                            user_data: 4,
                            slot: 1,
                        }],
                        io: StageIo::Cs(ComputeIo {
                            rsrc2: 5 << 1,
                            threads: [1, 1, 1],
                        }),
                        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
                    };
                    let cb = crate::emit::container::build(&[]);
                    let c = Container::parse(&cb).unwrap();
                    let p = ir::build(&native.patched_code(), native.wave64, native.vgprs).unwrap();
                    let st = structure::structure(&p).unwrap();
                    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
                    let io = io::raise(&p, &native).unwrap();
                    let shader = {
                        let _g = BitOpsGuard::set(true);
                        emit(&c, &native, &p, &st, &io, &res).expect("emit mul_hi")
                    };
                    validate_dxil(&shader.dxil);
                    let out = host
                        .run_uav_cases(&shader, &[[a, b, 0, 0]])
                        .expect("dispatch");
                    assert_eq!(
                        out[0], want,
                        "mul_hi op={op:#x} a={a:#x} b={b:#x}: got {:#x}, want {want:#x}",
                        out[0]
                    );
                }
            }
        }
    }
}
