//! [`WAVE_UNIFORM`](super::WAVE_UNIFORM): a wave operation on a value the same
//! in every lane of the group by how it is made ([`Module::group_uniform`]) is
//! that value: the first lane's or a given lane's read, "any lane" and "all
//! lanes" of a condition, the AND and OR of the bits and the minimum and
//! maximum over the wave. The lane that runs it is one of the lanes it reads,
//! so what it gives is that lane's own. A ballot of `false` is 0 in every
//! dword. Sums, products, XORs, prefix operations and ballots of anything else
//! are left. Exact for any wave size: of use on hosts of 32 lanes, where a
//! console wave runs as two host waves; on hosts of 64 its operations are on
//! the whole console wave already and rarely on such values.

use super::{Module, Op, V};

const DXOP_WAVE_ANY_TRUE: u64 = 113;
const DXOP_WAVE_ALL_TRUE: u64 = 114;
const DXOP_WAVE_ACTIVE_BALLOT: u64 = 116;
const DXOP_WAVE_READ_LANE_AT: u64 = 117;
const DXOP_WAVE_READ_LANE_FIRST: u64 = 118;
const DXOP_WAVE_ACTIVE_OP: u64 = 119;
const DXOP_WAVE_ACTIVE_BIT: u64 = 120;

impl Module {
    /// [`super::WAVE_UNIFORM`]; whether anything changed.
    pub(super) fn fold_uniform_wave_ops(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let mut memo = vec![None; self.insts.len()];
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut ballot_false = vec![false; self.insts.len()];
        let mut changed = false;
        let zero = self.i32(0);
        for b in 0..self.blocks.len() {
            for k in 0..self.blocks[b].body.len() {
                let i = self.blocks[b].body[k];
                match &self.insts[i as usize].op {
                    Op::Call(f, args) => {
                        let opcode = args.first().and_then(|&v| self.int_k(v)).map(|(_, c)| c);
                        let kind = args.get(2).and_then(|&v| self.int_k(v)).map(|(_, c)| c);
                        let short = self.dx_name(*f);
                        let folds = match opcode {
                            Some(DXOP_WAVE_READ_LANE_FIRST) => short.starts_with("waveReadLaneFirst") && args.len() == 2,
                            Some(DXOP_WAVE_READ_LANE_AT) => short.starts_with("waveReadLaneAt") && args.len() == 3,
                            Some(DXOP_WAVE_ANY_TRUE) => short == "waveAnyTrue" && args.len() == 2,
                            Some(DXOP_WAVE_ALL_TRUE) => short == "waveAllTrue" && args.len() == 2,
                            // 0 AND, 1 OR.
                            Some(DXOP_WAVE_ACTIVE_BIT) => {
                                short.starts_with("waveActiveBit") && args.len() == 3 && matches!(kind, Some(0 | 1))
                            }
                            // 2 minimum, 3 maximum.
                            Some(DXOP_WAVE_ACTIVE_OP) => {
                                short.starts_with("waveActiveOp") && args.len() == 4 && matches!(kind, Some(2 | 3))
                            }
                            Some(DXOP_WAVE_ACTIVE_BALLOT) => {
                                if short == "waveActiveBallot"
                                    && args.len() == 2
                                    && self.int_k(args[1]).is_some_and(|(_, c)| c == 0)
                                {
                                    ballot_false[i as usize] = true;
                                }
                                false
                            }
                            _ => false,
                        };
                        if folds {
                            let x = super::resolve(&repl, args[1]);
                            if self.group_uniform(x, &mut memo, 16) {
                                repl[i as usize] = Some(x);
                                changed = true;
                            }
                        }
                    }
                    &Op::Extract(V::Inst(from), _) if ballot_false[from as usize] => {
                        repl[i as usize] = Some(zero);
                        changed = true;
                    }
                    _ => {}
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

    /// Wave operations on a constant buffer value (`uniform`) or a lane's input,
    /// stored. Returns the wave calls left.
    fn wave_calls_left(uniform: bool, extra: u32) -> usize {
        let mut m = Module::default();
        let i32t = m.int(32);
        let i1 = m.int(1);
        let void = m.void();
        let in_ty = m.func_ty(i32t, vec![i32t, i32t]);
        let w2 = m.func_ty(i32t, vec![i32t, i32t]);
        let w3 = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        let w4 = m.func_ty(i32t, vec![i32t, i32t, i32t, i32t]);
        let any_ty = m.func_ty(i1, vec![i32t, i1]);
        let st_ty = m.func_ty(void, vec![i32t, i32t]);
        let main_ty = m.func_ty(void, vec![]);
        for t in [in_ty, w2, w3, w4, any_ty, st_ty, main_ty] {
            m.ptr(t);
        }
        let input = m.function("dx.op.loadInput.i32", in_ty, Some(Attr::ReadNone), false);
        let cb = m.function("dx.op.cbufferLoadLegacy.i32", in_ty, Some(Attr::ReadOnly), false);
        let first = m.function("dx.op.waveReadLaneFirst.i32", w2, Some(Attr::NoUnwind), false);
        let at = m.function("dx.op.waveReadLaneAt.i32", w3, Some(Attr::NoUnwind), false);
        let bit = m.function("dx.op.waveActiveBit.i32", w3, Some(Attr::NoUnwind), false);
        let op = m.function("dx.op.waveActiveOp.i32", w4, Some(Attr::NoUnwind), false);
        let any = m.function("dx.op.waveAnyTrue", any_ty, Some(Attr::NoUnwind), false);
        let store = m.function("dx.op.bufferStore.i32", st_ty, Some(Attr::NoUnwind), false);
        m.function("main", main_ty, None, true);
        let b = m.new_block();
        let (zero, one, three) = (m.i32(0), m.i32(1), m.i32(3));
        let x = if uniform { m.call(b, cb, vec![zero, zero]) } else { m.call(b, input, vec![zero, zero]) };
        let x = m.bin(b, Bin::Add, x, one);
        let (op118, op117, op120, op119, op113) = (m.i32(118), m.i32(117), m.i32(120), m.i32(119), m.i32(113));
        let r = [
            m.call(b, first, vec![op118, x]),
            m.call(b, at, vec![op117, x, three]),
            m.call(b, bit, vec![op120, x, one]),
            m.call(b, op, vec![op119, x, three, zero]),
        ];
        let c = m.cmp(b, pred::EQ, x, zero);
        let a = m.call(b, any, vec![op113, c]);
        let a = m.cast(b, Cast::ZExt, a, i32t);
        // A sum is left whatever its operand.
        let sum = m.call(b, op, vec![op119, x, zero, zero]);
        let mut acc = a;
        for v in r.into_iter().chain([sum]) {
            acc = m.bin(b, Bin::Xor, acc, v);
        }
        m.call(b, store, vec![acc, zero]);
        m.terminate(b, Term::Ret);
        m.optimise(ALL);
        m.optimise_extra(ALL, extra);
        m.write();
        m.blocks[b]
            .body
            .iter()
            .filter(|&&i| matches!(&m.insts[i as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name.starts_with("dx.op.wave")))
            .count()
    }

    #[test]
    fn wave_operations_on_a_group_uniform_value_are_that_value() {
        assert_eq!(wave_calls_left(true, 0), 6, "off: as before");
        assert_eq!(wave_calls_left(true, WAVE_UNIFORM), 1, "all but the sum");
        assert_eq!(wave_calls_left(false, WAVE_UNIFORM), 6, "a lane's own value");
    }
}
