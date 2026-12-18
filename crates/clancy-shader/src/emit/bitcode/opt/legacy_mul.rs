//! [`LEGACY_MUL`](super::LEGACY_MUL): a float compared equal to zero where it
//! cannot be zero. The lowering's legacy multiply (`0 × anything = 0`, as in
//! D3D9) asks of each factor whether it is zero and gives +0 where one is; a
//! factor bounded away from zero makes that test false, and the clean-up after
//! this pass leaves the plain product (no multiply is fused with an add here or
//! there).
//!
//! A value's bound is a float `L` such that, as the host computes it, the
//! value is a NaN or at least `L` (a NaN compares unequal to zero, as a
//! nonzero does). Bounds come from constants, the maximum with a constant,
//! minima, sums and products of bounded values, `exp2` and square roots of
//! bounded values, selects and joins, through the integer form registers are
//! carried in. A positive bound below the least normal float counts as 0 (a
//! host may flush such a value to zero), every bound made by arithmetic is
//! lowered by a margin for the host's rounding, and a compare is decided only
//! where the bound is at least twice the least normal float.

use super::{Bin, Cast, Module, Op, V, pred};
use crate::emit::bitcode::TypeDef;

/// The least normal `f32`.
const MIN_NORMAL: f32 = f32::MIN_POSITIVE;
/// A bound made by host arithmetic is moved down by this part of itself.
const MARGIN: f32 = 1.0 / (1 << 16) as f32;
/// How deep a bound is looked for.
const DEPTH: u32 = 12;

/// `l` moved down by [`MARGIN`], and a positive bound below the least normal
/// float made 0.
fn lowered(l: f32) -> f32 {
    let l = if l > 0.0 { l * (1.0 - MARGIN) } else { l * (1.0 + MARGIN) };
    settled(l)
}

/// A positive bound below the least normal float made 0.
fn settled(l: f32) -> f32 {
    if l > 0.0 && l < MIN_NORMAL { 0.0 } else { l }
}

impl Module {
    /// The bits of `v` if it is a constant (an integer, or a float as bits).
    fn const_bits(&self, v: V) -> Option<u32> {
        self.int_k(v).map(|(_, k)| k as u32).or_else(|| self.float_k(v).map(f32::to_bits))
    }

    /// Whether `c` is the lowering's "both are zero" test of a float maximum or
    /// minimum, `((bits a | bits b) & 0x7fffffff) == 0`, with a or b a constant
    /// other than zero: then it never holds.
    fn never_both_zero(&self, c: V) -> bool {
        let V::Inst(i) = c else { return false };
        let Op::Cmp(pred::EQ, w, z) = self.insts[i as usize].op else { return false };
        if self.int_k(z) != Some((32, 0)) {
            return false;
        }
        let V::Inst(w) = w else { return false };
        let Op::Bin(Bin::And, u, m) = self.insts[w as usize].op else { return false };
        let Some(m) = self.const_bits(m) else { return false };
        let V::Inst(u) = u else { return false };
        let Op::Bin(Bin::Or, p, q) = self.insts[u as usize].op else { return false };
        [p, q].into_iter().any(|x| self.const_bits(x).is_some_and(|k| k & m != 0))
    }

    /// A bound of `v` (see the module's notes), read as a float whatever its
    /// type: an `i32` is the bits of one.
    pub(super) fn float_floor(&self, v: V, depth: u32) -> Option<f32> {
        if let Some(bits) = self.const_bits(v) {
            let k = f32::from_bits(bits);
            return Some(if k.is_nan() { f32::INFINITY } else { settled(k) });
        }
        if depth == 0 {
            return None;
        }
        let V::Inst(i) = v else { return None };
        let inst = &self.insts[i as usize];
        let is_float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        let down = |x: V| self.float_floor(x, depth - 1);
        match &inst.op {
            Op::Cast(Cast::Bitcast, x) => down(*x),
            Op::Select(c, t, f) => {
                if self.never_both_zero(*c) {
                    return down(*f);
                }
                Some(down(*t)?.min(down(*f)?))
            }
            Op::Phi(incoming) => {
                let mut l = f32::INFINITY;
                for &(x, _) in incoming {
                    if x == v {
                        continue;
                    }
                    l = l.min(down(x)?);
                }
                Some(l)
            }
            Op::Bin(Bin::Add, a, b) if is_float => Some(lowered(down(*a)? + down(*b)?)),
            Op::Bin(Bin::Mul, a, b) if is_float => {
                let (la, lb) = (down(*a)?, down(*b)?);
                (la >= 0.0 && lb >= 0.0).then(|| lowered(la * lb))
            }
            Op::Call(f, args) if is_float => {
                let short = self.dx_name(*f);
                let opcode = args.first().and_then(|&x| self.int_k(x)).map(|(_, k)| k)?;
                match (short, opcode) {
                    // FMax: a constant operand (never a NaN) bounds it from below
                    // whatever the other is (a NaN gives the constant).
                    ("binary.f32", 35) => {
                        let (a, b) = (*args.get(1)?, *args.get(2)?);
                        let k = [a, b].into_iter().filter_map(|x| self.float_k(x).filter(|k| !k.is_nan())).fold(None, |m: Option<f32>, k| Some(m.map_or(k, |m| m.max(k))));
                        match k {
                            Some(k) => Some(settled(k)),
                            None => Some(down(a)?.min(down(b)?)),
                        }
                    }
                    // FMin: the lower of the two (a NaN gives the other).
                    ("binary.f32", 36) => Some(down(*args.get(1)?)?.min(down(*args.get(2)?)?)),
                    // Exp: 2^x, an estimate; half of it, from x at least -120.
                    ("unary.f32", 21) => {
                        let l = down(*args.get(1)?)?;
                        (l >= -120.0).then(|| settled(l.exp2() * 0.5))
                    }
                    // Sqrt, an estimate; half of it.
                    ("unary.f32", 24) => {
                        let l = down(*args.get(1)?)?;
                        (l >= 0.0).then(|| settled(l.sqrt() * 0.5))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// [`super::LEGACY_MUL`]; whether a compare was decided.
    pub(super) fn fold_nonzero_compares(&mut self) -> bool {
        let (yes, no) = (self.bool(true), self.bool(false));
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut changed = false;
        for b in 0..self.blocks.len() {
            for k in 0..self.blocks[b].body.len() {
                let i = self.blocks[b].body[k];
                let Op::Cmp(p, x, z) = self.insts[i as usize].op else { continue };
                if !matches!(p, pred::OEQ | pred::UNE) || self.float_k(z) != Some(0.0) {
                    continue;
                }
                if !matches!(self.types[self.type_of(x).0 as usize], TypeDef::Float) {
                    continue;
                }
                if self.float_floor(x, DEPTH).is_some_and(|l| l >= 2.0 * MIN_NORMAL) {
                    repl[i as usize] = Some(if p == pred::OEQ { no } else { yes });
                    changed = true;
                }
            }
        }
        if changed {
            self.apply_rewrites(&repl, &vec![false; self.insts.len()]);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    /// `legacy(a, b)` as the lowering makes it, stored; `a` is
    /// `max(input, floor)` (an input when `floor` is None), `b` is `exp2(c)`
    /// for a constant `c`. Returns the selects left.
    fn legacy_selects_left(floor: Option<f32>, c: f32, extra: u32) -> usize {
        let mut m = Module::default();
        let i32t = m.int(32);
        let f32t = m.float();
        let void = m.void();
        let in_ty = m.func_ty(f32t, vec![i32t, i32t]);
        let bin_ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
        let un_ty = m.func_ty(f32t, vec![i32t, f32t]);
        let st_ty = m.func_ty(void, vec![i32t, f32t]);
        let main_ty = m.func_ty(void, vec![]);
        for t in [in_ty, bin_ty, un_ty, st_ty, main_ty] {
            m.ptr(t);
        }
        let input = m.function("dx.op.loadInput.f32", in_ty, Some(Attr::ReadNone), false);
        let binary = m.function("dx.op.binary.f32", bin_ty, Some(Attr::ReadNone), false);
        let unary = m.function("dx.op.unary.f32", un_ty, Some(Attr::ReadNone), false);
        let store = m.function("dx.op.bufferStore.f32", st_ty, Some(Attr::NoUnwind), false);
        m.function("main", main_ty, None, true);
        let b = m.new_block();
        let zero_i = m.i32(0);
        let x = m.call(b, input, vec![zero_i, zero_i]);
        let a = match floor {
            Some(k) => {
                let (op35, k) = (m.i32(35), m.f32(k.to_bits()));
                m.call(b, binary, vec![op35, x, k])
            }
            None => x,
        };
        let (op21, c) = (m.i32(21), m.f32(c.to_bits()));
        let bb = m.call(b, unary, vec![op21, c]);
        let zero = m.f32(0);
        let prod = m.bin(b, Bin::Mul, a, bb);
        let az = m.cmp(b, pred::OEQ, a, zero);
        let bz = m.cmp(b, pred::OEQ, bb, zero);
        let z = m.bin(b, Bin::Or, az, bz);
        let r = m.select(b, z, zero, prod);
        m.call(b, store, vec![zero_i, r]);
        m.terminate(b, Term::Ret);
        m.optimise(ALL);
        m.optimise_extra(ALL, extra);
        m.write();
        m.blocks[b].body.iter().filter(|&&i| matches!(m.insts[i as usize].op, Op::Select(..))).count()
    }

    #[test]
    fn a_legacy_multiply_of_factors_bounded_away_from_zero_is_the_plain_product() {
        assert_eq!(legacy_selects_left(Some(1e-4), 3.0, 0), 1, "off: as before");
        assert_eq!(legacy_selects_left(Some(1e-4), 3.0, LEGACY_MUL), 0);
        // An input may be zero.
        assert_eq!(legacy_selects_left(None, 3.0, LEGACY_MUL), 1);
        // max with 0 may be zero; exp2 of -200 may be zero.
        assert_eq!(legacy_selects_left(Some(0.0), 3.0, LEGACY_MUL), 1);
        assert_eq!(legacy_selects_left(Some(1e-4), -200.0, LEGACY_MUL), 1);
        // A bound below the least normal float may be flushed to zero.
        assert_eq!(legacy_selects_left(Some(1e-39), 3.0, LEGACY_MUL), 1);
    }

    #[test]
    fn bounds_hold_through_sums_products_and_joins() {
        let mut m = Module::default();
        let f32t = m.float();
        let i32t = m.int(32);
        let void = m.void();
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let b = m.new_block();
        let (two, half, neg) = (m.f32(2.0f32.to_bits()), m.f32(0.5f32.to_bits()), m.f32((-1.0f32).to_bits()));
        let sum = m.bin(b, Bin::Add, two, half);
        let prod = m.bin(b, Bin::Mul, sum, half);
        let as_int = m.cast(b, Cast::Bitcast, prod, i32t);
        let back = m.cast(b, Cast::Bitcast, as_int, f32t);
        let l = m.float_floor(back, 12).unwrap();
        assert!(l > 1.2 && l <= 1.25, "{l}");
        // A product with a factor that may be negative has no bound.
        let p2 = m.bin(b, Bin::Mul, neg, two);
        let _ = m.float_floor(p2, 12);
        let p3 = m.bin(b, Bin::Mul, p2, two);
        assert_eq!(m.float_floor(p3, 12), None);
        let _ = f32t;
    }
}
