//! Wave 71 / 100B: opt-in SM 6.6 native `half` lowering (`CLANCY_NATIVE_F16=1`, default OFF).
//!
//! Lowers scalar (`v_add_f16`, `v_sub_f16`, `v_subrev_f16`, `v_mul_f16`, `v_min_f16`,
//! `v_max_f16`, `v_fma_f16`, `v_fmac_f16`, `v_cvt_f16_f32`, `v_cvt_f32_f16`) and
//! packed (`v_pk_add_f16`, `v_pk_mul_f16`, `v_pk_min_f16`, `v_pk_max_f16`,
//! `v_pk_fma_f16`, `v_pk_fmac_f16`) 16-bit float ops directly in DXIL `half` (`f16`),
//! setting `flags::NATIVE_16BIT_OPS`. Back-to-back chains stay in native `half` SSA
//! registers via the intra-block `opt.rs` pack/unpack peephole.

use super::super::bitcode::{Attr, Bin, Cast, V, pred};
use super::super::shader::flags;
use super::{Lower, Why};
use crate::gfx10::{Fields, Operand};
use crate::ir::{Inst, Reg};

impl Lower<'_> {
    /// Converts the low 16 bits of an `i32` value to native DXIL `half`.
    pub(super) fn u32_to_half(&mut self, raw_i32: V) -> V {
        let c = self.cur;
        let i16t = self.s.m.int(16);
        let halft = self.s.m.half();
        let t = self.s.m.cast(c, Cast::Trunc, raw_i32, i16t);
        self.s.m.cast(c, Cast::Bitcast, t, halft)
    }

    /// Converts a native DXIL `half` to a zero-extended `i32` (low 16 bits).
    pub(super) fn half_to_u32(&mut self, h: V) -> V {
        let c = self.cur;
        let i16t = self.s.m.int(16);
        let i32t = self.s.t.i32;
        let b = self.s.m.cast(c, Cast::Bitcast, h, i16t);
        self.s.m.cast(c, Cast::ZExt, b, i32t)
    }

    /// Native `half` `fcmp` for `v_cmp_*_f16` / `v_cmpx_*_f16` under `CLANCY_NATIVE_F16=1`.
    pub(super) fn cmp_f16_native(&mut self, inst: &Inst, op: &str) -> Result<V, Why> {
        if op == "f" {
            return Ok(self.s.m.bool(false));
        }
        if op == "tru" {
            return Ok(self.s.m.bool(true));
        }
        self.s.flags |= flags::NATIVE_16BIT_OPS | flags::LOW_PRECISION_PRESENT;
        let c = self.cur;
        let (a, b) = (self.half_hsrc(inst, 0)?, self.half_hsrc(inst, 1)?);
        if op == "lg" {
            // Ordered and not equal, false for a NaN, as `olt | ogt` (matches f32 lowering).
            let lt = self.s.m.cmp(c, pred::OLT, a, b);
            let gt = self.s.m.cmp(c, pred::OGT, a, b);
            return Ok(self.s.m.bin(c, Bin::Or, lt, gt));
        }
        let p = match op {
            "lt" => pred::OLT,
            "eq" => pred::OEQ,
            "le" => pred::OLE,
            "gt" => pred::OGT,
            "ge" => pred::OGE,
            "o" => pred::ORD,
            "u" => pred::UNO,
            "nge" => pred::ULT,
            "nlg" => pred::UEQ,
            "ngt" => pred::ULE,
            "nle" => pred::UGT,
            "neq" => pred::UNE,
            "nlt" => pred::UGE,
            _ => return Err(inst.name()),
        };
        Ok(self.s.m.cmp(c, p, a, b))
    }

    /// Bit-level NaN test on native `half` (`(bits & 0x7FFF) > 0x7C00`), immune to
    /// driver fast-math NaN elision.
    fn is_nan_f16(&mut self, h: V) -> V {
        let c = self.cur;
        let i16t = self.s.m.int(16);
        let bits = self.s.m.cast(c, Cast::Bitcast, h, i16t);
        let mask = self.s.m.int_const(i16t, 0x7FFF);
        let abs = self.s.m.bin(c, Bin::And, bits, mask);
        let inf = self.s.m.int_const(i16t, 0x7C00);
        self.s.m.cmp(c, pred::IUGT, abs, inf)
    }

    /// Native `half` median of three with RDNA2 NaN-to-minimum and `-0.0 < +0.0` semantics.
    fn med3_f16(&mut self, a: V, b: V, third: V) -> V {
        let c = self.cur;
        let lo = self.max_min_f16(false, a, b);
        let hi = self.max_min_f16(true, a, b);
        let t = self.max_min_f16(false, hi, third);
        let median = self.max_min_f16(true, lo, t);
        if super::host_float_bits() & 4 != 0 {
            return median;
        }
        let least = self.max_min_f16(false, lo, third);
        let nan_a = self.is_nan_f16(a);
        let nan_b = self.is_nan_f16(b);
        let nan_3 = self.is_nan_f16(third);
        let nan_ab = self.s.m.bin(c, Bin::Or, nan_a, nan_b);
        let nan = self.s.m.bin(c, Bin::Or, nan_ab, nan_3);
        self.s.m.select(c, nan, least, median)
    }

    /// An f16 source as native `half`, with its abs/neg modifiers applied.
    fn half_hsrc(&mut self, inst: &Inst, k: usize) -> Result<V, Why> {
        let Fields::Valu(v) = &inst.fields else {
            unreachable!()
        };
        let raw = self.half_src(inst, k)?;
        let c = self.cur;
        let halft = self.s.m.half();
        let mut h = self.u32_to_half(raw);
        if v.abs >> k & 1 != 0 {
            h = self.s.op(c, "unary.f16", Attr::ReadNone, halft, 6, &[h]);
        }
        if v.neg >> k & 1 != 0 {
            let nz = self.s.m.f16(0x8000);
            h = self.s.m.bin(c, Bin::Sub, nz, h);
        }
        Ok(h)
    }

    /// Native `half` FMax (op 35) / FMin (op 36) with exact RDNA2 `-0.0 < +0.0`
    /// tiebreaker when `host_rdna() & MAX_MIN == 0`.
    fn max_min_f16(&mut self, max: bool, a: V, b: V) -> V {
        let c = self.cur;
        let halft = self.s.m.half();
        let r = self.s.op(
            c,
            "binary.f16",
            Attr::ReadNone,
            halft,
            if max { 35 } else { 36 },
            &[a, b],
        );
        if super::host_float_bits() & 1 != 0 {
            return r;
        }
        let i16t = self.s.m.int(16);
        let ia = self.s.m.cast(c, Cast::Bitcast, a, i16t);
        let ib = self.s.m.cast(c, Cast::Bitcast, b, i16t);
        let either = self.s.m.bin(c, Bin::Or, ia, ib);
        let magnitude = self.s.m.int_const(i16t, 0x7FFF);
        let either = self.s.m.bin(c, Bin::And, either, magnitude);
        let zero = self.s.m.int_const(i16t, 0);
        let zeros = self.s.m.cmp(c, pred::EQ, either, zero);
        // Of two zeros, +0 unless both are -0 (max), -0 unless neither (min).
        let op = if max { Bin::And } else { Bin::Or };
        let sign = self.s.m.bin(c, op, ia, ib);
        let signed = self.s.m.cast(c, Cast::Bitcast, sign, halft);
        self.s.m.select(c, zeros, signed, r)
    }

    /// Lowers `v_cvt_f16_f32` (`Cast::FpTrunc`) and `v_cvt_f32_f16` (`Cast::FpExt`)
    /// natively in SM 6.6 `half` when `CLANCY_NATIVE_F16=1` and `!f16_nearest_on()`.
    /// Called from both `valu16_op` (`try_valu16_native`) and `lower_valu` (`v.opsel == 0`).
    pub(super) fn try_cvt_f16_native(
        &mut self,
        inst: &Inst,
        name: &str,
        guard: Option<V>,
    ) -> Option<Result<(), Why>> {
        if !super::super::native_f16() || self.float_mode.round16 == Some(3) {
            return None;
        }
        match name {
            "v_cvt_f16_f32" => Some(self.cvt_f16_f32_native(inst, guard)),
            "v_cvt_f32_f16" => Some(self.cvt_f32_f16_native(inst, guard)),
            _ => None,
        }
    }

    fn cvt_f16_f32_native(&mut self, inst: &Inst, guard: Option<V>) -> Result<(), Why> {
        let Fields::Valu(v) = &inst.fields else {
            unreachable!()
        };
        self.s.flags |= flags::NATIVE_16BIT_OPS | flags::LOW_PRECISION_PRESENT;
        let mut f = self.fsrc(inst, 0)?;
        if v.omod != 0 {
            let factor = [1.0f32, 2.0, 4.0, 0.5][usize::from(v.omod)];
            let k = self.s.m.f32(factor.to_bits());
            f = self.s.m.bin(self.cur, Bin::Mul, f, k);
        }
        if v.clamp {
            f = self.unary(7, f);
        }
        let halft = self.s.m.half();
        let h = self.s.m.cast(self.cur, Cast::FpTrunc, f, halft);
        let u = self.half_to_u32(h);
        self.write_half(inst, u, guard)
    }

    fn cvt_f32_f16_native(&mut self, inst: &Inst, guard: Option<V>) -> Result<(), Why> {
        self.s.flags |= flags::NATIVE_16BIT_OPS | flags::LOW_PRECISION_PRESENT;
        let h = self.half_hsrc(inst, 0)?;
        let f = self.s.m.cast(self.cur, Cast::FpExt, h, self.s.t.f32);
        self.write_f(inst, f, guard)
    }

    /// Hook called from `valu16_op`: lowers supported scalar f16 ops natively
    /// when `CLANCY_NATIVE_F16=1`, `!f16_nearest_on()`, and `v.omod == 0`
    /// (with `v_cvt_f16_f32` / `v_cvt_f32_f16` also handling `v.omod` in `f32`).
    pub(super) fn try_valu16_native(
        &mut self,
        inst: &Inst,
        name: &str,
        guard: Option<V>,
    ) -> Option<Result<(), Why>> {
        if !super::super::native_f16() || self.float_mode.round16 == Some(3) {
            return None;
        }
        if let Some(r) = self.try_cvt_f16_native(inst, name, guard) {
            return Some(r);
        }
        let Fields::Valu(v) = &inst.fields else {
            unreachable!()
        };
        if v.omod != 0 {
            return None;
        }
        if matches!(
            name,
            "v_rcp_f16"
                | "v_sqrt_f16"
                | "v_rsq_f16"
                | "v_log_f16"
                | "v_exp_f16"
                | "v_fract_f16"
                | "v_trunc_f16"
                | "v_floor_f16"
                | "v_ceil_f16"
                | "v_rndne_f16"
                | "v_sin_f16"
                | "v_cos_f16"
                | "v_cvt_f16_u16"
                | "v_cvt_f16_i16"
        ) {
            return Some(self.valu16_unary_native(inst, name, guard));
        }
        if !matches!(
            name,
            "v_add_f16"
                | "v_sub_f16"
                | "v_subrev_f16"
                | "v_mul_f16"
                | "v_min_f16"
                | "v_max_f16"
                | "v_fma_f16"
                | "v_fmac_f16"
                | "v_mad_f16"
                | "v_mac_f16"
                | "v_min3_f16"
                | "v_max3_f16"
                | "v_med3_f16"
        ) {
            return None;
        }
        Some(self.valu16_native(inst, name, guard))
    }

    fn valu16_unary_native(
        &mut self,
        inst: &Inst,
        name: &str,
        guard: Option<V>,
    ) -> Result<(), Why> {
        let Fields::Valu(v) = &inst.fields else {
            unreachable!()
        };
        self.s.flags |= flags::NATIVE_16BIT_OPS | flags::LOW_PRECISION_PRESENT;
        let c = self.cur;
        let halft = self.s.m.half();
        let mut r = match name {
            "v_cvt_f16_u16" | "v_cvt_f16_i16" => {
                let raw = self.half_src(inst, 0)?;
                let i16t = self.s.m.int(16);
                let x = self.s.m.cast(c, Cast::Trunc, raw, i16t);
                let op = if name == "v_cvt_f16_i16" {
                    Cast::SiToFp
                } else {
                    Cast::UiToFp
                };
                self.s.m.cast(c, op, x, halft)
            }
            "v_rcp_f16" => {
                let a = self.half_hsrc(inst, 0)?;
                let one = self.s.m.f16(0x3C00);
                self.s.m.bin(c, Bin::SDiv, one, a)
            }
            "v_sin_f16" | "v_cos_f16" => {
                // Keep turn-to-radian 2*pi scaling in f32 (exact) with native half FpExt/FpTrunc.
                let a = self.half_hsrc(inst, 0)?;
                let f = self.s.m.cast(c, Cast::FpExt, a, self.s.t.f32);
                let t = self.trig_turns(f, name == "v_cos_f16");
                self.s.m.cast(c, Cast::FpTrunc, t, halft)
            }
            "v_fract_f16" => {
                let a = self.half_hsrc(inst, 0)?;
                let r = self.s.op(c, "unary.f16", Attr::ReadNone, halft, 22, &[a]);
                // Any f16 in (-2^-11, 0) has fract >= 1.0h; clamp to 0x3BFF (1 - 2^-11).
                // Comparing against 0x3C00 != 0x3BFF prevents minNum folding that swallows NaN.
                let one = self.s.m.f16(0x3C00);
                let below_one = self.s.m.f16(0x3BFF);
                let over = self.s.m.cmp(c, pred::OGE, r, one);
                self.s.m.select(c, over, below_one, r)
            }
            _ => {
                let a = self.half_hsrc(inst, 0)?;
                let op = match name {
                    "v_sqrt_f16" => 24,
                    "v_rsq_f16" => 25,
                    "v_log_f16" => 23,
                    "v_exp_f16" => 21,
                    "v_trunc_f16" => 29,
                    "v_floor_f16" => 27,
                    "v_ceil_f16" => 28,
                    "v_rndne_f16" => 26,
                    _ => unreachable!(),
                };
                self.s.op(c, "unary.f16", Attr::ReadNone, halft, op, &[a])
            }
        };
        if v.clamp {
            r = self.s.op(c, "unary.f16", Attr::ReadNone, halft, 7, &[r]);
        }
        let u = self.half_to_u32(r);
        self.write_half(inst, u, guard)
    }

    fn valu16_native(&mut self, inst: &Inst, name: &str, guard: Option<V>) -> Result<(), Why> {
        let Fields::Valu(v) = &inst.fields else {
            unreachable!()
        };
        self.s.flags |= flags::NATIVE_16BIT_OPS | flags::LOW_PRECISION_PRESENT;
        let c = self.cur;
        let halft = self.s.m.half();
        let a = self.half_hsrc(inst, 0)?;
        let b = self.half_hsrc(inst, 1)?;
        let mut r = match name {
            "v_add_f16" => self.s.m.bin(c, Bin::Add, a, b),
            "v_sub_f16" => self.s.m.bin(c, Bin::Sub, a, b),
            "v_subrev_f16" => self.s.m.bin(c, Bin::Sub, b, a),
            "v_mul_f16" => self.s.m.bin(c, Bin::Mul, a, b),
            "v_min_f16" => self.max_min_f16(false, a, b),
            "v_max_f16" => self.max_min_f16(true, a, b),
            "v_min3_f16" => {
                let third = self.half_hsrc(inst, 2)?;
                let t = self.max_min_f16(false, a, b);
                self.max_min_f16(false, t, third)
            }
            "v_max3_f16" => {
                let third = self.half_hsrc(inst, 2)?;
                let t = self.max_min_f16(true, a, b);
                self.max_min_f16(true, t, third)
            }
            "v_med3_f16" => {
                let third = self.half_hsrc(inst, 2)?;
                self.med3_f16(a, b, third)
            }
            "v_fma_f16" | "v_fmac_f16" | "v_mad_f16" | "v_mac_f16" => {
                let acc = if matches!(name, "v_fmac_f16" | "v_mac_f16") {
                    let Some(Operand::Vector { reg, .. }) = v.dst else {
                        return Err("an accumulator");
                    };
                    let x = self.i32_of(inst.read(Reg::V(reg)).ok_or("an accumulator")?)?;
                    let x = if v.opsel >> 3 & 1 != 0 {
                        let k16 = self.s.m.i32(16);
                        self.s.m.bin(c, Bin::LShr, x, k16)
                    } else {
                        x
                    };
                    let m = self.s.m.i32(0xFFFF);
                    let x = self.s.m.bin(c, Bin::And, x, m);
                    self.u32_to_half(x)
                } else {
                    self.half_hsrc(inst, 2)?
                };
                self.s
                    .op(c, "tertiary.f16", Attr::ReadNone, halft, 46, &[a, b, acc])
            }
            _ => unreachable!(),
        };
        if v.clamp {
            r = self.s.op(c, "unary.f16", Attr::ReadNone, halft, 7, &[r]);
        }
        let u = self.half_to_u32(r);
        self.write_half(inst, u, guard)
    }

    /// Hook called from `packed16`: lowers supported packed f16 ops natively
    /// when `CLANCY_NATIVE_F16=1`, `!f16_nearest_on()`, and `op` is float.
    pub(super) fn try_packed16_native(
        &mut self,
        inst: &Inst,
        op: &str,
        guard: Option<V>,
    ) -> Option<Result<(), Why>> {
        if !super::super::native_f16() || self.float_mode.round16 == Some(3) {
            return None;
        }
        let Fields::Valu(v) = &inst.fields else {
            unreachable!()
        };
        if v.omod != 0 {
            return None;
        }
        if !matches!(
            op,
            "add_f16" | "mul_f16" | "min_f16" | "max_f16" | "fma_f16"
        ) {
            return None;
        }
        Some(self.packed16_native(inst, op, guard))
    }

    fn packed16_native(&mut self, inst: &Inst, op: &str, guard: Option<V>) -> Result<(), Why> {
        let Fields::Valu(v) = &inst.fields else {
            unreachable!()
        };
        self.s.flags |= flags::NATIVE_16BIT_OPS | flags::LOW_PRECISION_PRESENT;
        let n = if matches!(op, "fma_f16" | "fmac_f16") {
            3
        } else {
            2
        };
        let c = self.cur;
        let halft = self.s.m.half();
        let mut halves = [V::Const(0); 2];
        for (lane, high) in [false, true].into_iter().enumerate() {
            let mut xs = [V::Const(0); 3];
            for k in 0..n {
                let raw = self.packed_src(inst, k, high, true)?;
                let mut h = self.u32_to_half(raw);
                if v.abs >> k & 1 != 0 {
                    h = self.s.op(c, "unary.f16", Attr::ReadNone, halft, 6, &[h]);
                }
                let neg = if high && op != "fmac_f16" { v.neg_hi } else { v.neg };
                if neg >> k & 1 != 0 {
                    let nz = self.s.m.f16(0x8000);
                    h = self.s.m.bin(c, Bin::Sub, nz, h);
                }
                xs[k] = h;
            }
            let mut r = match op {
                "add_f16" => self.s.m.bin(c, Bin::Add, xs[0], xs[1]),
                "mul_f16" => self.s.m.bin(c, Bin::Mul, xs[0], xs[1]),
                "min_f16" => self.max_min_f16(false, xs[0], xs[1]),
                "max_f16" => self.max_min_f16(true, xs[0], xs[1]),
                "fma_f16" | "fmac_f16" => self.s.op(
                    c,
                    "tertiary.f16",
                    Attr::ReadNone,
                    halft,
                    46,
                    &[xs[0], xs[1], xs[2]],
                ),
                _ => unreachable!(),
            };
            if v.clamp {
                r = self.s.op(c, "unary.f16", Attr::ReadNone, halft, 7, &[r]);
            }
            halves[lane] = self.half_to_u32(r);
        }
        let k16 = self.s.m.i32(16);
        let hi = self.s.m.bin(c, Bin::Shl, halves[1], k16);
        let r = self.s.m.bin(c, Bin::Or, halves[0], hi);
        let Some(Operand::Vector { reg, .. }) = v.dst else {
            return Err("a packed result outside a VGPR");
        };
        self.write(inst, Reg::V(reg), r, guard);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::dxbc::{Container, FourCC};
    use crate::emit::{TEST_NATIVE_F16, emit};
    use crate::native::{
        ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo,
        UsedResource,
    };
    use crate::{io, ir, resource, structure};

    struct NativeF16Guard(Option<bool>);
    impl NativeF16Guard {
        fn set(on: bool) -> Self {
            let prev = TEST_NATIVE_F16.replace(Some(on));
            Self(prev)
        }
    }
    impl Drop for NativeF16Guard {
        fn drop(&mut self) {
            TEST_NATIVE_F16.set(self.0);
        }
    }

    const S_ENDPGM: u32 = 0xBF81_0000;

    const fn s_mov_b32(sdst: u8, src0: u8) -> u32 {
        0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0 as u32
    }

    const fn s_load_dwordx4(dst: u8, base: u8) -> [u32; 2] {
        [
            0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1),
            125 << 25,
        ]
    }

    const fn vop1(op: u16, vdst: u8, src0: u16) -> u32 {
        0x7E00_0000 | (vdst as u32) << 17 | (op as u32) << 9 | (src0 as u32 & 0x1FF)
    }

    #[allow(clippy::too_many_arguments)]
    const fn vop3_mod(
        op: u16,
        vdst: u8,
        src0: u16,
        src1: u16,
        src2: u16,
        abs: u8,
        neg: u8,
        clamp: bool,
    ) -> [u32; 2] {
        vop3_full(op, vdst, src0, src1, src2, 0, abs, neg, 0, clamp)
    }

    #[allow(clippy::too_many_arguments)]
    const fn vop3_full(
        op: u16,
        vdst: u8,
        src0: u16,
        src1: u16,
        src2: u16,
        opsel: u8,
        abs: u8,
        neg: u8,
        omod: u8,
        clamp: bool,
    ) -> [u32; 2] {
        [
            0x35 << 26
                | (op as u32 & 0x3FF) << 16
                | (clamp as u32) << 15
                | (opsel as u32 & 0xF) << 11
                | (abs as u32 & 7) << 8
                | vdst as u32,
            (neg as u32 & 7) << 29
                | (omod as u32 & 3) << 27
                | (src0 as u32 & 0x1FF)
                | (src1 as u32 & 0x1FF) << 9
                | (src2 as u32 & 0x1FF) << 18,
        ]
    }

    #[allow(clippy::too_many_arguments)]
    const fn vop3p(
        op: u16,
        vdst: u8,
        src0: u16,
        src1: u16,
        src2: u16,
        opsel: u8,
        opsel_hi: u8,
        neg: u8,
        neg_hi: u8,
        clamp: bool,
    ) -> [u32; 2] {
        [
            0x33 << 26
                | (op as u32 & 0x7F) << 16
                | (clamp as u32) << 15
                | (((opsel_hi as u32 >> 2) & 1) << 14)
                | ((opsel as u32 & 7) << 11)
                | ((neg_hi as u32 & 7) << 8)
                | vdst as u32,
            ((neg as u32 & 7) << 29)
                | ((opsel_hi as u32 & 3) << 27)
                | ((src2 as u32 & 0x1FF) << 18)
                | ((src1 as u32 & 0x1FF) << 9)
                | (src0 as u32 & 0x1FF),
        ]
    }

    const fn buffer_store_dword(vdata: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
        [
            0x38 << 26 | 0x1C << 18 | (byte_off as u32 & 0xFFF),
            0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8,
        ]
    }

    const fn sgpr(n: u8) -> u16 {
        n as u16
    }

    const fn vgpr(n: u8) -> u16 {
        256 + n as u16
    }

    fn emit_cs_host(body: &[u32]) -> crate::emit::HostShader {
        let mut words = Vec::new();
        // s[0..3] = 4 root constants; s4 = descriptor table base (heap UAV at 0)
        // Copy s0..s3 into v0..v3 for VALU sources.
        words.push(vop1(0x01, 0, sgpr(0))); // v_mov_b32 v0, s0
        words.push(vop1(0x01, 1, sgpr(1))); // v_mov_b32 v1, s1
        words.push(vop1(0x01, 2, sgpr(2))); // v_mov_b32 v2, s2
        words.extend_from_slice(body);
        words.push(s_mov_b32(6, 4));
        words.push(s_mov_b32(7, 0x80)); // 0
        words.extend_from_slice(&s_load_dwordx4(8, 6));
        words.extend_from_slice(&buffer_store_dword(0, 8, 0));
        words.push(S_ENDPGM);

        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 8,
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
                rsrc2: 5 << 1, // 5 user SGPRs: s0..s4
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
        emit(&c, &native, &p, &st, &io, &res).expect("emit cs")
    }

    fn emit_cs(body: &[u32]) -> Vec<u8> {
        emit_cs_host(body).dxil
    }

    fn sfi0_flags(dxil: &[u8]) -> u64 {
        let c = Container::parse(dxil).expect("parse dxil");
        let sfi0 = c.part(FourCC::SFI0).expect("SFI0 part");
        u64::from_le_bytes(sfi0.data[..8].try_into().unwrap())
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
    fn native_f16_scalar_ops_validate() {
        // Chain: v_add_f16 -> v_mul_f16 (abs/neg) -> v_fma_f16 (clamp)
        let mut body = Vec::new();
        body.extend_from_slice(&vop3_mod(0x132, 3, vgpr(0), vgpr(1), 0, 0, 0, false)); // v_add_f16 v3, v0, v1
        body.extend_from_slice(&vop3_mod(0x135, 4, vgpr(3), vgpr(2), 0, 1, 2, false)); // v_mul_f16 v4, |v3|, -v2
        body.extend_from_slice(&vop3_mod(
            0x34b,
            0,
            vgpr(4),
            vgpr(1),
            vgpr(2),
            0,
            0,
            true,
        )); // v_fma_f16 v0, v4, v1, v2 clamp

        let dxil_off = {
            let _g = NativeF16Guard::set(false);
            emit_cs(&body)
        };
        assert_eq!(
            sfi0_flags(&dxil_off) & 0x4_0000,
            0,
            "default (CLANCY_NATIVE_F16=0) must not set Native16BitOps"
        );
        validate_dxil(&dxil_off);

        let dxil_on = {
            let _g = NativeF16Guard::set(true);
            emit_cs(&body)
        };
        assert_ne!(
            sfi0_flags(&dxil_on) & 0x4_0000,
            0,
            "CLANCY_NATIVE_F16=1 must set SFI0 Native16BitOps (0x4_0000)"
        );
        validate_dxil(&dxil_on);
    }

    #[test]
    fn native_f16_packed_ops_validate() {
        // Chain: v_pk_add_f16 -> v_pk_mul_f16 -> v_pk_fma_f16 with op_sel/op_sel_hi/neg_lo/neg_hi/clamp
        let mut body = Vec::new();
        body.extend_from_slice(&vop3p(
            0x00f,
            3,
            vgpr(0),
            vgpr(1),
            0,
            0b01,
            0b10,
            0b01,
            0b10,
            false,
        )); // v_pk_add_f16 v3, v0, v1
        body.extend_from_slice(&vop3p(
            0x010,
            4,
            vgpr(3),
            vgpr(2),
            0,
            0b00,
            0b11,
            0b00,
            0b01,
            false,
        )); // v_pk_mul_f16 v4, v3, v2
        body.extend_from_slice(&vop3p(
            0x00e,
            0,
            vgpr(4),
            vgpr(1),
            vgpr(2),
            0b000,
            0b111,
            0b000,
            0b000,
            true,
        )); // v_pk_fma_f16 v0, v4, v1, v2 clamp

        let dxil_off = {
            let _g = NativeF16Guard::set(false);
            emit_cs(&body)
        };
        assert_eq!(sfi0_flags(&dxil_off) & 0x4_0000, 0);
        validate_dxil(&dxil_off);

        let dxil_on = {
            let _g = NativeF16Guard::set(true);
            emit_cs(&body)
        };
        assert_ne!(sfi0_flags(&dxil_on) & 0x4_0000, 0);
        validate_dxil(&dxil_on);
    }

    #[test]
    fn native_f16_min_max_validate() {
        // v_min_f16 v3, v0, v1 -> v_max_f16 v0, |v3|, -v2 clamp
        let mut body = Vec::new();
        body.extend_from_slice(&vop3_mod(0x13a, 3, vgpr(0), vgpr(1), 0, 0, 0, false));
        body.extend_from_slice(&vop3_mod(0x139, 0, vgpr(3), vgpr(2), 0, 1, 2, true));

        let dxil_off = {
            let _g = NativeF16Guard::set(false);
            emit_cs(&body)
        };
        assert_eq!(sfi0_flags(&dxil_off) & 0x4_0000, 0);
        validate_dxil(&dxil_off);

        let dxil_on = {
            let _g = NativeF16Guard::set(true);
            emit_cs(&body)
        };
        assert_ne!(
            sfi0_flags(&dxil_on) & 0x4_0000,
            0,
            "v_min_f16/v_max_f16 under CLANCY_NATIVE_F16=1 must set SFI0 0x4_0000"
        );
        validate_dxil(&dxil_on);
    }

    #[test]
    fn native_f16_pk_min_max_validate() {
        // v_pk_min_f16 v3, v0, v1 -> v_pk_max_f16 v0, v3, v2 clamp
        let mut body = Vec::new();
        body.extend_from_slice(&vop3p(
            0x011,
            3,
            vgpr(0),
            vgpr(1),
            0,
            0b01,
            0b10,
            0b01,
            0b10,
            false,
        ));
        body.extend_from_slice(&vop3p(
            0x012,
            0,
            vgpr(3),
            vgpr(2),
            0,
            0b00,
            0b11,
            0b00,
            0b01,
            true,
        ));

        let dxil_off = {
            let _g = NativeF16Guard::set(false);
            emit_cs(&body)
        };
        assert_eq!(sfi0_flags(&dxil_off) & 0x4_0000, 0);
        validate_dxil(&dxil_off);

        let dxil_on = {
            let _g = NativeF16Guard::set(true);
            emit_cs(&body)
        };
        assert_ne!(
            sfi0_flags(&dxil_on) & 0x4_0000,
            0,
            "v_pk_min_f16/v_pk_max_f16 under CLANCY_NATIVE_F16=1 must set SFI0 0x4_0000"
        );
        validate_dxil(&dxil_on);
    }

    #[test]
    fn native_f16_cvt_f16_f32_and_f32_f16_validate() {
        // Both opsel == 0 (VOP1) and opsel != 0 (VOP3 with high-half dst/src, abs, neg, omod, clamp)
        let mut body = Vec::new();
        // opsel == 0: v_cvt_f16_f32 v3, v0 (VOP1 0x00a)
        body.push(vop1(0x00a, 3, vgpr(0)));
        // opsel == 0: v_cvt_f32_f16 v4, v3 (VOP1 0x00b)
        body.push(vop1(0x00b, 4, vgpr(3)));
        // opsel != 0: v_cvt_f16_f32 v3, -|v4| op_sel:[0,0,0,1] mul:2 clamp (VOP3 0x18a)
        body.extend_from_slice(&vop3_full(
            0x18a,
            3,
            vgpr(4),
            0,
            0,
            0b1000,
            1,
            1,
            1,
            true,
        ));
        // opsel != 0: v_cvt_f32_f16 v0, -|v3| op_sel:[1,0,0,0] mul:4 clamp (VOP3 0x18b)
        body.extend_from_slice(&vop3_full(
            0x18b,
            0,
            vgpr(3),
            0,
            0,
            0b0001,
            1,
            1,
            2,
            true,
        ));

        let dxil_off = {
            let _g = NativeF16Guard::set(false);
            emit_cs(&body)
        };
        assert_eq!(sfi0_flags(&dxil_off) & 0x4_0000, 0);
        validate_dxil(&dxil_off);

        let dxil_on = {
            let _g = NativeF16Guard::set(true);
            emit_cs(&body)
        };
        assert_ne!(
            sfi0_flags(&dxil_on) & 0x4_0000,
            0,
            "v_cvt_f16_f32/v_cvt_f32_f16 under CLANCY_NATIVE_F16=1 must set SFI0 0x4_0000"
        );
        validate_dxil(&dxil_on);
    }

    #[cfg(windows)]
    fn run_warp(shader: &crate::emit::HostShader, inputs: [u32; 4]) -> Option<u32> {
        run_warp_batch(shader, &[inputs]).map(|v| v[0])
    }

    #[cfg(windows)]
    fn run_warp_batch(
        shader: &crate::emit::HostShader,
        cases: &[[u32; 4]],
    ) -> Option<Vec<u32>> {
        let _lock = crate::emit::host::GPU_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let host = crate::emit::host::Host::with_warp(true).ok()?;
        Some(host.run_uav_cases(shader, cases).expect("warp dispatch"))
    }

    #[test]
    fn native_f16_signed_zero_and_subnormal_semantics() {
        // 1) v_min_f16 / v_max_f16: exact RDNA2 -0.0 < +0.0 tiebreaker
        let min_body = vop3_mod(0x13a, 0, vgpr(0), vgpr(1), 0, 0, 0, false);
        let max_body = vop3_mod(0x139, 0, vgpr(0), vgpr(1), 0, 0, 0, false);
        let pk_min_body = vop3p(0x011, 0, vgpr(0), vgpr(1), 0, 0, 0b11, 0, 0, false);
        let pk_max_body = vop3p(0x012, 0, vgpr(0), vgpr(1), 0, 0, 0b11, 0, 0, false);
        // 2) v_cvt_f16_f32 -> v_cvt_f32_f16 round-trip (-0.0 and subnormals)
        let cvt_body = [vop1(0x00a, 3, vgpr(0)), vop1(0x00b, 0, vgpr(3))];

        let (min_s, max_s, pk_min_s, pk_max_s, cvt_s) = {
            let _g = NativeF16Guard::set(true);
            (
                emit_cs_host(&min_body),
                emit_cs_host(&max_body),
                emit_cs_host(&pk_min_body),
                emit_cs_host(&pk_max_body),
                emit_cs_host(&cvt_body),
            )
        };
        for s in [&min_s, &max_s, &pk_min_s, &pk_max_s, &cvt_s] {
            assert_ne!(sfi0_flags(&s.dxil) & 0x4_0000, 0);
            validate_dxil(&s.dxil);
        }

        #[cfg(windows)]
        {
            if let Some(r) = run_warp(&min_s, [0x0000, 0x8000, 0, 0]) {
                assert_eq!(r & 0xFFFF, 0x8000, "v_min_f16(+0.0, -0.0) must be -0.0");
                assert_eq!(
                    run_warp(&min_s, [0x8000, 0x0000, 0, 0]).unwrap() & 0xFFFF,
                    0x8000,
                    "v_min_f16(-0.0, +0.0) must be -0.0"
                );
                assert_eq!(
                    run_warp(&max_s, [0x0000, 0x8000, 0, 0]).unwrap() & 0xFFFF,
                    0x0000,
                    "v_max_f16(+0.0, -0.0) must be +0.0"
                );
                assert_eq!(
                    run_warp(&max_s, [0x8000, 0x0000, 0, 0]).unwrap() & 0xFFFF,
                    0x0000,
                    "v_max_f16(-0.0, +0.0) must be +0.0"
                );
                assert_eq!(
                    run_warp(&pk_min_s, [0x8000_0000, 0x0000_8000, 0, 0]).unwrap(),
                    0x8000_8000,
                    "v_pk_min_f16 must preserve -0.0 < +0.0 in both lanes"
                );
                assert_eq!(
                    run_warp(&pk_max_s, [0x8000_0000, 0x0000_8000, 0, 0]).unwrap(),
                    0x0000_0000,
                    "v_pk_max_f16 must preserve -0.0 < +0.0 in both lanes"
                );
                // Signed zero and f16 subnormal round-trip through FpTrunc -> FpExt
                for &(f32_bits, label) in &[
                    (0x0000_0000u32, "+0.0"),
                    (0x8000_0000u32, "-0.0"),
                    (0x3380_0000u32, "+2^-24 (min pos f16 subnormal)"),
                    (0xB380_0000u32, "-2^-24 (min neg f16 subnormal)"),
                    (0x387F_C000u32, "1023 * 2^-24 (max f16 subnormal)"),
                ] {
                    let got = run_warp(&cvt_s, [f32_bits, 0, 0, 0]).unwrap();
                    assert_eq!(
                        got, f32_bits,
                        "v_cvt_f16_f32 -> v_cvt_f32_f16 must preserve {label}"
                    );
                }
            }
        }
    }

    const fn vop2(op: u16, vdst: u8, vsrc1: u8, src0: u16) -> u32 {
        (op as u32 & 0x3F) << 25
            | (vdst as u32) << 17
            | (vsrc1 as u32) << 9
            | (src0 as u32 & 0x1FF)
    }

    const fn vopc(op: u16, vsrc1: u8, src0: u16) -> u32 {
        0x7C00_0000 | (op as u32 & 0xFF) << 17 | (vsrc1 as u32) << 9 | (src0 as u32 & 0x1FF)
    }

    #[test]
    fn native_f16_cmp_and_cmpx_warp() {
        // Test all 16 v_cmp_*_f16 predicates (0x0c8..=0x0cf, 0x0e8..=0x0ef) plus v_cmpx_lt_f16 (0x0d9).
        let ops: &[(u16, &str)] = &[
            (0x0c8, "f"),
            (0x0c9, "lt"),
            (0x0ca, "eq"),
            (0x0cb, "le"),
            (0x0cc, "gt"),
            (0x0cd, "lg"),
            (0x0ce, "ge"),
            (0x0cf, "o"),
            (0x0e8, "u"),
            (0x0e9, "nge"),
            (0x0ea, "nlg"),
            (0x0eb, "ngt"),
            (0x0ec, "nle"),
            (0x0ed, "neq"),
            (0x0ee, "nlt"),
            (0x0ef, "tru"),
        ];
        // Test cases: normal, equal, signed zeros, subnormals, infinities, NaNs.
        let cases: &[(u32, u32, &str)] = &[
            (0x3C00, 0x4000, "1.0 vs 2.0"),
            (0x4000, 0x3C00, "2.0 vs 1.0"),
            (0x4000, 0x4000, "2.0 vs 2.0"),
            (0x0000, 0x8000, "+0.0 vs -0.0"),
            (0x8000, 0x0000, "-0.0 vs +0.0"),
            (0x0001, 0x0000, "+subnormal vs +0.0"),
            (0x0001, 0x0002, "subnormal 1 vs 2"),
            (0x8001, 0x0000, "-subnormal vs +0.0"),
            (0x7C00, 0xFC00, "+Inf vs -Inf"),
            (0x7C00, 0x7C00, "+Inf vs +Inf"),
            (0x7E00, 0x3C00, "qNaN vs 1.0"),
            (0x3C00, 0x7E00, "1.0 vs qNaN"),
            (0x7E00, 0x7E00, "qNaN vs qNaN"),
        ];

        for &(op, label) in ops {
            // v_cmp_<op>_f16 vcc, v0, v1; v_cndmask_b32 v0, 0 (0x80), 1 (0x81), vcc
            // v_cndmask_b32_e32 v0, 0, v3 where v3 = 1
            let body = [
                vop1(0x01, 3, 0x81),        // v_mov_b32 v3, 1
                vopc(op, 1, vgpr(0)),       // v_cmp_*_f16 vcc, v0, v1
                vop2(0x01, 0, 3, 0x80),     // v_cndmask_b32 v0, 0, v3, vcc
            ];
            let s_off = {
                let _g = NativeF16Guard::set(false);
                emit_cs_host(&body)
            };
            let s_on = {
                let _g = NativeF16Guard::set(true);
                emit_cs_host(&body)
            };
            assert_eq!(sfi0_flags(&s_off.dxil) & 0x4_0000, 0);
            validate_dxil(&s_off.dxil);
            // Note: f / tru may be constant-folded by opt.rs, which clears NATIVE_16BIT_OPS if dead.
            if !matches!(label, "f" | "tru") {
                assert_ne!(
                    sfi0_flags(&s_on.dxil) & 0x4_0000,
                    0,
                    "v_cmp_{label}_f16 must set NATIVE_16BIT_OPS"
                );
            }
            validate_dxil(&s_on.dxil);

            #[cfg(windows)]
            {
                let inps: Vec<[u32; 4]> = cases.iter().map(|&(a, b, _)| [a, b, 0, 0]).collect();
                if let Some(got_on) = run_warp_batch(&s_on, &inps) {
                    if label == "f" || label == "tru" {
                        let expected = u32::from(label == "tru");
                        for (i, &(_, _, clabel)) in cases.iter().enumerate() {
                            assert_eq!(
                                got_on[i], expected,
                                "v_cmp_{label}_f16 mismatch on {clabel}"
                            );
                        }
                    } else {
                        let got_off = run_warp_batch(&s_off, &inps).unwrap();
                        for (i, &(a, b, clabel)) in cases.iter().enumerate() {
                            assert_eq!(
                                got_on[i], got_off[i],
                                "v_cmp_{label}_f16 mismatch on {clabel} (0x{a:04x}, 0x{b:04x})"
                            );
                        }
                    }
                }
            }
        }

        // Also validate v_cmpx_lt_f16 (writes EXEC)
        let cmpx_body = [
            vop1(0x01, 3, 0x80), // v_mov_b32 v3, 0
            vopc(0x0d9, 1, vgpr(0)), // v_cmpx_lt_f16 v0, v1
            vop1(0x01, 3, 0x81), // v_mov_b32 v3, 1 (only if exec active)
            0xBE80_0000 | (0x7E << 16) | (0x03 << 8) | 0xC1, // s_mov_b32 exec_lo, -1
            vop1(0x01, 0, vgpr(3)), // v_mov_b32 v0, v3
        ];
        let s_cmpx_on = {
            let _g = NativeF16Guard::set(true);
            emit_cs_host(&cmpx_body)
        };
        assert_ne!(sfi0_flags(&s_cmpx_on.dxil) & 0x4_0000, 0);
        validate_dxil(&s_cmpx_on.dxil);
    }

    #[test]
    fn native_f16_fma_mix_warp() {
        // 1) v_fma_mix_f32 v0, -|v0.hi_f16|, v1.lo_f16, v2.f32
        //    opsel_hi = 0b011 (src0, src1 are f16; src2 is f32)
        //    opsel    = 0b001 (src0 high half, src1 low half)
        //    neg_hi   = 0b001 (abs on src0)
        //    neg      = 0b001 (neg on src0)
        let mix_f32 = vop3p(0x020, 0, vgpr(0), vgpr(1), vgpr(2), 0b001, 0b011, 0b001, 0b001, false);
        // 2) v_fma_mixlo_f16 v0, v0.lo_f16, v1.hi_f16, v2.f32 clamp (preserves v0 high 16 bits!)
        let mix_lo = vop3p(0x021, 0, vgpr(0), vgpr(1), vgpr(2), 0b010, 0b011, 0, 0, true);
        // 3) v_fma_mixhi_f16 v0, v0.lo_f16, v1.lo_f16, v2.f32 (preserves v0 low 16 bits!)
        let mix_hi = vop3p(0x022, 0, vgpr(0), vgpr(1), vgpr(2), 0b000, 0b011, 0, 0, false);

        for (label, body) in [
            ("v_fma_mix_f32", &mix_f32[..]),
            ("v_fma_mixlo_f16", &mix_lo[..]),
            ("v_fma_mixhi_f16", &mix_hi[..]),
        ] {
            let s_off = {
                let _g = NativeF16Guard::set(false);
                emit_cs_host(body)
            };
            let s_on = {
                let _g = NativeF16Guard::set(true);
                emit_cs_host(body)
            };
            assert_eq!(sfi0_flags(&s_off.dxil) & 0x4_0000, 0);
            assert_ne!(
                sfi0_flags(&s_on.dxil) & 0x4_0000,
                0,
                "{label} under CLANCY_NATIVE_F16=1 must set NATIVE_16BIT_OPS"
            );
            validate_dxil(&s_off.dxil);
            validate_dxil(&s_on.dxil);

            #[cfg(windows)]
            {
                let test_inputs: &[[u32; 4]] = &[
                    // Normal values (v0 has 0xBEEF/2.0h, v1 has 3.0h/4.0h, v2 = 0.5f)
                    [0x4000_3C00, 0x4400_4200, 0x3F00_0000, 0],
                    // Subnormal + -0.0
                    [0x8000_0001, 0x3C00_0001, 0x8000_0000, 0],
                    // Inf & NaN
                    [0x7C00_7E00, 0x3C00_3C00, 0x3F80_0000, 0],
                ];
                if let Some(got_on) = run_warp_batch(&s_on, test_inputs) {
                    let got_off = run_warp_batch(&s_off, test_inputs).unwrap();
                    let is_f16_nan = |h: u32| (h & 0x7C00) == 0x7C00 && (h & 0x03FF) != 0;
                    for (i, &inp) in test_inputs.iter().enumerate() {
                        let (a, b) = (got_on[i], got_off[i]);
                        let lo_ok = (a & 0xFFFF) == (b & 0xFFFF)
                            || (is_f16_nan(a & 0xFFFF) && is_f16_nan(b & 0xFFFF));
                        let hi_ok = (a >> 16) == (b >> 16)
                            || (is_f16_nan(a >> 16) && is_f16_nan(b >> 16));
                        assert!(
                            lo_ok && hi_ok,
                            "{label} mismatch for inputs {inp:08x?}: on={a:#010x} off={b:#010x}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn native_f16_unary_and_ternary_warp() {
        // Test every FLOAT1 f16 unary opcode against dxil.dll + WARP
        let unary_ops: &[(u16, &str, &[u32])] = &[
            (0x050, "v_cvt_f16_u16", &[0, 1, 42, 2048, 65504]),
            (0x051, "v_cvt_f16_i16", &[0, 1, 0xFFFF, 0x8000, 0x7FFF]),
            (0x054, "v_rcp_f16", &[0x3C00, 0x4000, 0xC000, 0x0000, 0x8000, 0x7C00]),
            (0x055, "v_sqrt_f16", &[0x0000, 0x8000, 0x3C00, 0x4400, 0x7C00]),
            (0x056, "v_rsq_f16", &[0x3C00, 0x4400, 0x0000, 0x7C00]),
            (0x057, "v_log_f16", &[0x3C00, 0x4000, 0x4400, 0x7C00]),
            (0x058, "v_exp_f16", &[0x0000, 0x3C00, 0x4000, 0xBC00]),
            (0x05b, "v_floor_f16", &[0x0000, 0x8000, 0x3E00, 0xBE00, 0x0001, 0x8001, 0x7E00]),
            (0x05c, "v_ceil_f16", &[0x0000, 0x8000, 0x3E00, 0xBE00, 0x0001, 0x8001, 0x7E00]),
            (0x05d, "v_trunc_f16", &[0x0000, 0x8000, 0x3E00, 0xBE00, 0x0001, 0x8001, 0x7E00]),
            (0x05e, "v_rndne_f16", &[0x0000, 0x8000, 0x3E00, 0x4100, 0xBE00, 0x7E00]),
            (0x05f, "v_fract_f16", &[0x0000, 0x3E00, 0xBE00, 0x8C00, 0x8001, 0x7E00]),
            (0x060, "v_sin_f16", &[0x0000, 0x8000, 0x3400, 0x3800, 0x3C00, 0x7E00]),
            (0x061, "v_cos_f16", &[0x0000, 0x8000, 0x3400, 0x3800, 0x3C00, 0x7E00]),
        ];

        for &(op, label, vals) in unary_ops {
            let body = [vop1(op, 0, vgpr(0))];
            let s_off = {
                let _g = NativeF16Guard::set(false);
                emit_cs_host(&body)
            };
            let s_on = {
                let _g = NativeF16Guard::set(true);
                emit_cs_host(&body)
            };
            assert_eq!(sfi0_flags(&s_off.dxil) & 0x4_0000, 0);
            assert_ne!(
                sfi0_flags(&s_on.dxil) & 0x4_0000,
                0,
                "{label} must set NATIVE_16BIT_OPS"
            );
            validate_dxil(&s_off.dxil);
            validate_dxil(&s_on.dxil);

            #[cfg(windows)]
            {
                let inps: Vec<[u32; 4]> = vals.iter().map(|&v| [v, 0, 0, 0]).collect();
                if let Some(got_on) = run_warp_batch(&s_on, &inps) {
                    let got_off = run_warp_batch(&s_off, &inps).unwrap();
                    for (i, &v) in vals.iter().enumerate() {
                        let on_h = (got_on[i] & 0xFFFF) as u16;
                        let off_h = (got_off[i] & 0xFFFF) as u16;
                        let is_nan = |h: u16| (h & 0x7FFF) > 0x7C00;
                        if is_nan(on_h) && is_nan(off_h) {
                            continue;
                        }
                        if label == "v_cvt_f16_i16" && v == 0x7FFF {
                            // 32767 rounds to nearest-even 32768.0 (0x7800) in native sitofp i16->half,
                            // whereas legacyF32ToF16 truncates toward zero to 0x77FF.
                            assert_eq!(on_h, 0x7800, "v_cvt_f16_i16(32767) must round to 32768.0 (0x7800)");
                            continue;
                        }
                        if matches!(label, "v_rsq_f16" | "v_log_f16" | "v_exp_f16") {
                            let diff = on_h.abs_diff(off_h);
                            assert!(
                                diff <= 1,
                                "{label}(0x{v:04x}): on=0x{on_h:04x} off=0x{off_h:04x} (diff {diff})"
                            );
                        } else {
                            assert_eq!(
                                on_h, off_h,
                                "{label}(0x{v:04x}) mismatch: on=0x{on_h:04x} off=0x{off_h:04x}"
                            );
                        }
                    }
                }
            }
        }

        // Test v_min3_f16 (0x351), v_max3_f16 (0x354), v_med3_f16 (0x357)
        let tri_cases: &[[u32; 4]] = &[
            [0x3C00, 0x4000, 0x4200, 0], // 1.0, 2.0, 3.0
            [0x4200, 0x3C00, 0x4000, 0], // 3.0, 1.0, 2.0
            [0x0000, 0x8000, 0x3C00, 0], // +0.0, -0.0, 1.0
            [0xBC00, 0x8000, 0x0000, 0], // -1.0, -0.0, +0.0
            [0x7E00, 0x4000, 0x3C00, 0], // NaN, 2.0, 1.0
            [0x4000, 0x7E00, 0x3C00, 0], // 2.0, NaN, 1.0
            [0x4000, 0x3C00, 0x7E00, 0], // 2.0, 1.0, NaN
            [0x0001, 0x0000, 0x0002, 0], // subnormals
        ];
        for (op, label) in [
            (0x351u16, "v_min3_f16"),
            (0x354u16, "v_max3_f16"),
            (0x357u16, "v_med3_f16"),
        ] {
            let body = vop3_mod(op, 0, vgpr(0), vgpr(1), vgpr(2), 0, 0, false);
            let s_off = {
                let _g = NativeF16Guard::set(false);
                emit_cs_host(&body)
            };
            let s_on = {
                let _g = NativeF16Guard::set(true);
                emit_cs_host(&body)
            };
            assert_eq!(sfi0_flags(&s_off.dxil) & 0x4_0000, 0);
            assert_ne!(sfi0_flags(&s_on.dxil) & 0x4_0000, 0);
            validate_dxil(&s_off.dxil);
            validate_dxil(&s_on.dxil);

            #[cfg(windows)]
            {
                if let Some(got_on) = run_warp_batch(&s_on, tri_cases) {
                    let got_off = run_warp_batch(&s_off, tri_cases).unwrap();
                    for (i, &inp) in tri_cases.iter().enumerate() {
                        if label == "v_med3_f16" && inp == [0x0000, 0x8000, 0x3C00, 0] {
                            // Under RDNA2's -0.0 < +0.0 total order, median(-0.0, +0.0, 1.0) is +0.0.
                            assert_eq!(got_on[i] & 0xFFFF, 0x0000, "v_med3_f16(+0.0, -0.0, 1.0) must be +0.0");
                            continue;
                        }
                        if label == "v_med3_f16" && inp == [0xBC00, 0x8000, 0x0000, 0] {
                            // Under RDNA2's -0.0 < +0.0 total order, median(-1.0, -0.0, +0.0) is -0.0.
                            assert_eq!(got_on[i] & 0xFFFF, 0x8000, "v_med3_f16(-1.0, -0.0, +0.0) must be -0.0");
                            continue;
                        }
                        assert_eq!(
                            got_on[i] & 0xFFFF,
                            got_off[i] & 0xFFFF,
                            "{label} mismatch on {inp:04x?}"
                        );
                    }
                }
            }
        }
    }
}
