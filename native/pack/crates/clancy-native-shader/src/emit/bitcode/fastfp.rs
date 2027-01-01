//! `CLANCY_FAST_FP` (`emit::fast_fp`): which f32 binary operations the writer gives LLVM's
//! `fast` flags. Everything but: what the position, depth, render-target and viewport index,
//! clip and cull outputs are computed from (a pass that tests depth for equality needs the
//! same bits every time), what an `fcmp ord`/`uno` or `isSpecialFloat` reads, quotients, and
//! sums and products of a value that may be an infinity (`log2(0) * 0.25` into `exp2` is 0 by
//! design). The title's float class tests are compares of the bits: what they read is not
//! among the exceptions, and may be `fast`. Credits: `NOTICE.md`.
//!
//! With the switch off nothing here runs: the module is written as before.

use super::{Bin, Cast, Const, Module, Op, Term, TypeDef, V, for_each_operand, pred};

/// DXIL semantic kinds whose outputs' cones stay strict: position (3), render-target and
/// viewport array index (4, 5), clip and cull distance (6, 7), depth,
/// depth less-equal and greater-equal (17 to 19).
pub(crate) fn strict_kind(kind: u32) -> bool {
    matches!(kind, 3..=7 | 17..=19)
}

/// Puts the instruction `v` is made by in `strict` and in `work`, once.
fn mark(v: V, strict: &mut [bool], work: &mut Vec<u32>) {
    if let V::Inst(idx) = v
        && !strict[idx as usize]
    {
        strict[idx as usize] = true;
        work.push(idx);
    }
}

impl Module {
    /// `CLANCY_FAST_FP`: `fast` on the f32 binary operations outside
    /// [`Self::strict_fp_insts`] when the module is written.
    pub fn set_fast_fp(&mut self, on: bool) {
        self.fast_fp = on;
    }

    /// The output signature ids whose backward cone stays strict ([`strict_kind`]).
    pub fn set_strict_outputs(&mut self, ids: Vec<u32>) {
        self.strict_outputs = ids;
    }

    /// The value of an f32 constant; `None` for anything else.
    pub(super) fn f32_const(&self, v: V) -> Option<f32> {
        match v {
            V::Const(i) => match self.consts[i as usize].1 {
                super::Const::Float(bits) if matches!(self.types[self.consts[i as usize].0.0 as usize], TypeDef::Float) => {
                    Some(f32::from_bits(bits))
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn is_float(&self, i: u32) -> bool {
        matches!(self.types[self.insts[i as usize].ty.0 as usize], TypeDef::Float)
    }

    /// Whether `v` may be an infinity or NaN by what makes it: a float quotient, `exp2`,
    /// `log2` or `rsqrt` (`dx.op.unary.f32` 21, 23, 25), or a constant that is no finite
    /// number; through `fabs`, negation (`0 - x`), selects, phis and bit casts, `depth` steps
    /// deep. (`log2(0) * 0.25` into `exp2` is 0 by design.)
    pub(crate) fn may_be_non_finite(&self, v: V, depth: u32) -> bool {
        match v {
            V::Const(_) => self.f32_const(v).is_some_and(|x| !x.is_finite()),
            V::Inst(idx) => {
                let inst = &self.insts[idx as usize];
                match &inst.op {
                    Op::Bin(Bin::SDiv, _, _) => self.is_float(idx),
                    Op::Call(f, args) => {
                        if self.funcs[*f as usize].name != "dx.op.unary.f32" {
                            return false;
                        }
                        match args.first().and_then(|&op| self.int_value(op)) {
                            Some(21 | 23 | 25) => true,
                            Some(6) if depth > 0 => args.get(1).is_some_and(|&a| self.may_be_non_finite(a, depth - 1)),
                            _ => false,
                        }
                    }
                    Op::Bin(Bin::Sub, a, b) if depth > 0 && self.is_float(idx) && self.f32_const(*a) == Some(0.0) => {
                        self.may_be_non_finite(*b, depth - 1)
                    }
                    Op::Select(_, t, f) if depth > 0 => {
                        self.may_be_non_finite(*t, depth - 1) || self.may_be_non_finite(*f, depth - 1)
                    }
                    Op::Phi(arms) if depth > 0 => arms.iter().any(|&(a, _)| self.may_be_non_finite(a, depth - 1)),
                    Op::Cast(Cast::Bitcast, x) if depth > 0 => self.may_be_non_finite(*x, depth - 1),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// The instructions whose f32 binary operations stay strict (no `fast`), by index:
    /// - the backward cone of every output store to [`Self::set_strict_outputs`]'s ids,
    ///   through groupshared memory (one load in the cone takes every store's value in);
    /// - the backward cone of `isSpecialFloat` and of `fcmp ord`/`uno`, so no such test is
    ///   folded away (the title's class tests are compares of the bits, as integers, and are
    ///   not among them: what they read may be `fast`);
    /// - float quotients, and float sums, differences and products of an operand that
    ///   [`Self::may_be_non_finite`] (three steps).
    pub(super) fn strict_fp_insts(&self) -> Vec<bool> {
        self.strict_cones(Vec::new(), false)
    }

    /// [`Self::strict_fp_insts`], with the backward cones of `more` too. With `products` it is
    /// for [`Self::relax_products`]: the conditions that choose a phi's arm are in the cone of
    /// the phi ([`Self::mark_choosers`]), and a cone ends at a clamp to 0..1 (`saturate`), the
    /// clamp itself in it: its result is always finite (0 for a NaN), so no infinity or NaN from
    /// before it reaches a test after it. (Its value may still differ, and a test of what is
    /// computed from it: a 0 times an infinity read from memory, which nothing here sees, is a
    /// NaN without the rule, so 0 after the clamp. Programs without a class test take that for
    /// every product.)
    fn strict_cones(&self, more: Vec<V>, products: bool) -> Vec<bool> {
        let mut strict = vec![false; self.insts.len()];
        let mut work: Vec<u32> = Vec::new();
        // Strict by themselves, what they are computed from not: set last, for a cone that
        // comes to one goes on through it.
        let mut own: Vec<u32> = Vec::new();
        let mut has_stores = false;
        for blk in &self.blocks {
            for &i in &blk.body {
                let inst = &self.insts[i as usize];
                match &inst.op {
                    Op::Store(..) => has_stores = true,
                    Op::Bin(Bin::SDiv, _, _) if self.is_float(i) => own.push(i),
                    Op::Bin(Bin::Add | Bin::Sub | Bin::Mul, a, b)
                        if self.is_float(i) && (self.may_be_non_finite(*a, 2) || self.may_be_non_finite(*b, 2)) =>
                    {
                        own.push(i);
                    }
                    Op::Cmp(p, a, b) if matches!(*p, pred::ORD | pred::UNO) => {
                        mark(*a, &mut strict, &mut work);
                        mark(*b, &mut strict, &mut work);
                    }
                    Op::Call(f, args) => {
                        let name = self.funcs[*f as usize].name.as_str();
                        if !self.strict_outputs.is_empty()
                            && (name.starts_with("dx.op.storeOutput.") || name.starts_with("dx.op.storeVertexOutput."))
                            && let Some(&sig) = args.get(1)
                            && let Some(id) = self.int_value(sig)
                            && u32::try_from(id).is_ok_and(|id| self.strict_outputs.contains(&id))
                            && let Some(&val) = args.get(4)
                        {
                            mark(val, &mut strict, &mut work);
                        } else if name.starts_with("dx.op.isSpecialFloat.")
                            && let Some(&val) = args.get(1)
                        {
                            mark(val, &mut strict, &mut work);
                        }
                    }
                    _ => {}
                }
            }
        }
        for v in more {
            mark(v, &mut strict, &mut work);
        }
        self.close_cone(&mut strict, work, has_stores, products);
        for i in own {
            strict[i as usize] = true;
        }
        strict
    }

    /// Adds what the instructions of `work`, marked in `strict` already, are computed from,
    /// through groupshared memory where the program stores to any (`has_stores`); with
    /// `products` as [`Self::strict_cones`] says.
    fn close_cone(&self, strict: &mut [bool], mut work: Vec<u32>, has_stores: bool, products: bool) {
        let mut seeded_lds = false;
        // The dominator tree, how far each block was walked, and each phi's block.
        let mut chosen = None;
        while let Some(i) = work.pop() {
            if products && self.is_clamp(i) {
                continue;
            }
            if products && matches!(self.insts[i as usize].op, Op::Phi(_)) {
                let (tree, walked, block) = chosen.get_or_insert_with(|| {
                    let mut block = vec![usize::MAX; self.insts.len()];
                    for (b, blk) in self.blocks.iter().enumerate() {
                        for &p in &blk.phis {
                            block[p as usize] = b;
                        }
                    }
                    (self.dominator_tree(), vec![usize::MAX; self.blocks.len()], block)
                });
                let b = block[i as usize];
                if b != usize::MAX {
                    self.mark_choosers(tree, b, walked, strict, &mut work);
                }
            }
            if matches!(self.insts[i as usize].op, Op::Load(..)) && has_stores && !seeded_lds {
                seeded_lds = true;
                for blk in &self.blocks {
                    for &s in &blk.body {
                        if let Op::Store(_, val) = self.insts[s as usize].op {
                            mark(val, strict, &mut work);
                        }
                    }
                }
            }
            for_each_operand(&self.insts[i as usize].op, |v| mark(v, strict, &mut work));
        }
    }

    /// Whether instruction `i` is `dx.op.unary.f32` 7, the clamp to 0..1.
    fn is_clamp(&self, i: u32) -> bool {
        matches!(&self.insts[i as usize].op, Op::Call(f, args)
            if self.funcs[*f as usize].name == "dx.op.unary.f32" && args.first().and_then(|&op| self.int_value(op)) == Some(7))
    }

    /// `select` is a legacy product with its rule: `0` where a factor is 0, else the product
    /// ([`Self::relax_products`]).
    pub(crate) fn note_product(&mut self, select: V) {
        if let V::Inst(i) = select {
            self.products.push(i);
        }
    }

    /// `v` is what a float class test of the program reads.
    pub(crate) fn note_class_input(&mut self, v: V) {
        self.class_inputs.push(v);
    }

    /// `CLANCY_CLASS_CONE` (`emit::class_cone`), before any clean-up pass: takes the rule off
    /// each noted legacy product that no class test, NaN test or strict output is computed from.
    /// The plain product differs from it in two cases, and a factor is still compared with 0
    /// where the program can come to either ([`Reach`]), unless that factor cannot be 0: the
    /// other factor is infinite or NaN; or the result is a -0 for the rule's +0 and the sign of
    /// that zero can matter (`1 / -0`, a test of the bits). Not seen: infinities the program
    /// reads from memory, and those a sum, product or quotient makes of finite numbers too large
    /// or too small for a float.
    pub(crate) fn relax_products(&mut self) {
        let noted = std::mem::take(&mut self.products);
        let inputs = std::mem::take(&mut self.class_inputs);
        if noted.is_empty() {
            return;
        }
        // (a clamp ends a cone: one test of `1 / saturate(x)` in a loop otherwise kept the rule of
        // most of the loop)
        let strict = self.strict_cones(inputs, true);
        let reach = Reach::new(self, &noted);
        let signed = reach.signed();
        // Per product: whether its first and its second factor must be compared with 0.
        let asked: Vec<(bool, bool)> = noted
            .iter()
            .map(|&i| {
                self.guarded_factors(i).map_or((true, true), |(a, b)| {
                    let sign = signed[i as usize];
                    (
                        (sign || reach.taint(b) != 0) && reach.fact(a) & NONZERO == 0,
                        (sign || reach.taint(a) != 0) && reach.fact(b) & NONZERO == 0,
                    )
                })
            })
            .collect();
        let mut repl = vec![None; self.insts.len()];
        let mut any = false;
        for (i, asked) in noted.into_iter().zip(asked) {
            if strict[i as usize] {
                continue;
            }
            let Op::Select(cond, zero, product) = self.insts[i as usize].op else { continue };
            let Some((a, b)) = self.guarded_factors(i) else { continue };
            let factor = match asked {
                (true, true) => continue,
                (true, false) => a,
                (false, true) => b,
                (false, false) => {
                    repl[i as usize] = Some(product);
                    any = true;
                    continue;
                }
            };
            // The compare of that factor is one of the two there.
            let V::Inst(z) = cond else { continue };
            let Op::Bin(Bin::Or, x, y) = self.insts[z as usize].op else { continue };
            let of = |v: V| match v {
                V::Inst(k) => matches!(self.insts[k as usize].op, Op::Cmp(pred::OEQ, l, _) if l == factor),
                _ => false,
            };
            let one = if of(x) { x } else if of(y) { y } else { continue };
            self.insts[i as usize].op = Op::Select(one, zero, product);
        }
        if any {
            for b in &mut self.blocks {
                b.body.retain(|&i| repl[i as usize].is_none());
            }
            self.rewrite_values(&repl);
        }
    }

    /// The factors of the legacy product `i` ([`Self::note_product`]), if it is one.
    fn guarded_factors(&self, i: u32) -> Option<(V, V)> {
        let Op::Select(_, zero, V::Inst(p)) = self.insts[i as usize].op else { return None };
        let Op::Bin(Bin::Mul, a, b) = self.insts[p as usize].op else { return None };
        (self.f32_const(zero).map(f32::to_bits) == Some(0)).then_some((a, b))
    }

    /// Puts the conditions that choose among the arms of block `b`'s phis in `strict` and
    /// `work`: those of every block on a way from `b`'s immediate dominator to it, that one
    /// included. `walked` holds, per block, the dominator up to which that was done before
    /// (`usize::MAX` none), so no block is walked twice.
    fn mark_choosers(&self, tree: &super::opt::Tree, b: usize, walked: &mut [usize], strict: &mut [bool], work: &mut Vec<u32>) {
        let top = tree.idom[b];
        if top == usize::MAX {
            return;
        }
        let mut blocks = tree.preds[b].clone();
        while let Some(start) = blocks.pop() {
            let mut x = start;
            while x != top && walked[x] != usize::MAX && tree.depth[walked[x]] > tree.depth[top] {
                x = std::mem::replace(&mut walked[x], top);
            }
            if x != top {
                if walked[x] != usize::MAX {
                    continue;
                }
                walked[x] = top;
                blocks.extend_from_slice(&tree.preds[x]);
            }
            if let Some(Term::CondBr(c, ..)) = self.blocks[x].term {
                mark(c, strict, work);
            }
        }
    }

    /// Puts in `strict` each product with a zero rule and all that its factors are made of, back to what is read, to a constant, and to a clamp to 0..1,
    /// which makes a number of anything. An operation with `fast` says that neither what it takes nor what it gives is infinite: then `x == 0 ? 0 : x * y` is
    /// `x * y`, and `1 / (1 + y)` is never nought, so a driver may take the rule out. What comes after the rule may keep the flag. (As the program is
    /// written, behind all that joins products and sums: for finite numbers the same sums are asked for as before, but for the sign of a nought.)
    ///
    /// (A clamp right over a weight `1 / (1 + y)` with a sum of `fast` below it would be a factor that a driver could take for never nought. None was found in
    /// the programs this is for, looked for through products, selects, joins, minimum and maximum.)
    pub(super) fn keep_products_whole(&self, strict: &mut [bool]) {
        let mut work: Vec<V> = Vec::new();
        for &i in self.blocks.iter().flat_map(|blk| &blk.body) {
            if let Some((a, b)) = self.guarded_factors(i)
                && let Op::Select(_, _, V::Inst(product)) = self.insts[i as usize].op
            {
                strict[product as usize] = true;
                work.extend([a, b]);
            }
        }
        let mut seen = vec![false; self.insts.len()];
        let mut shared = false;
        while let Some(v) = work.pop() {
            let V::Inst(i) = v else { continue };
            if std::mem::replace(&mut seen[i as usize], true) {
                continue;
            }
            match &self.insts[i as usize].op {
                Op::Bin(_, a, b) => {
                    strict[i as usize] |= self.is_float(i);
                    work.extend([*a, *b]);
                }
                Op::Select(_, a, b) => work.extend([*a, *b]),
                Op::Phi(arms) => work.extend(arms.iter().map(|&(v, _)| v)),
                Op::Cast(_, x) => work.push(*x),
                // (The group's memory: what any thread put there.)
                Op::Load(..) if !shared => {
                    shared = true;
                    let stores = self.blocks.iter().flat_map(|blk| &blk.body).map(|&s| &self.insts[s as usize].op);
                    work.extend(stores.filter_map(|op| if let Op::Store(_, v) = op { Some(*v) } else { None }));
                }
                Op::Call(f, args) if !self.is_clamp(i) && carries_a_number(&self.funcs[*f as usize].name) => work.extend(args.iter().skip(1)),
                _ => {}
            }
        }
    }

    /// Whether instruction `i` (a binary operation) is written with `fast`: an f32 add,
    /// subtraction, product or quotient, not in `strict`, and no negation (`0 - x`, a
    /// sign-bit flip that must stay exact).
    pub(super) fn fast_bin(&self, i: u32, strict: &[bool]) -> bool {
        let Op::Bin(op, a, _) = self.insts[i as usize].op else { return false };
        matches!(op, Bin::Add | Bin::Sub | Bin::Mul | Bin::SDiv)
            && self.is_float(i)
            && !strict[i as usize]
            && !(op == Bin::Sub && self.f32_const(a) == Some(0.0))
    }
}

/// Whether what a function of this name gives is worked out of its arguments, or is another lane's: not read from a buffer or a picture.
fn carries_a_number(name: &str) -> bool {
    const THESE: [&str; 8] = ["unary", "binary", "tertiary", "dot", "legacyF", "bitcast", "wave", "quad"];
    name.strip_prefix("dx.op.").is_some_and(|name| THESE.iter().any(|these| name.starts_with(these)))
}

/// What a value may be by the operations that make it, beside a finite number: +infinity,
/// -infinity, NaN.
const PLUS: u8 = 1;
const MINUS: u8 = 2;
const NAN: u8 = 4;
const MADE: u8 = PLUS | MINUS | NAN;

/// What is known of a value unless it is NaN: not below 0; its sign bit is clear; neither 0 nor
/// a denormal.
const NOT_BELOW: u8 = 1;
const CLEAR: u8 = 2;
const NONZERO: u8 = 4;
const ABOVE: u8 = NOT_BELOW | CLEAR | NONZERO;

/// Passes over the instructions before [`Reach`] gives up: one, one more for each loop a value
/// goes round and each way through groupshared memory, and one that finds nothing new. (2 to 6
/// in the title's programs.)
const PASSES: u32 = 16;

fn is_above(fact: u8) -> bool {
    fact & (NOT_BELOW | NONZERO) == NOT_BELOW | NONZERO
}

fn number_fact(x: f32) -> u8 {
    let mut fact = 0;
    if x >= 0.0 {
        fact |= NOT_BELOW;
    }
    if !x.is_nan() && x.is_sign_positive() {
        fact |= CLEAR;
    }
    if x.abs() >= f32::MIN_POSITIVE {
        fact |= NONZERO;
    }
    fact
}

fn number_taint(x: f32) -> u8 {
    if x.is_nan() {
        NAN
    } else if x.is_infinite() {
        if x > 0.0 { PLUS } else { MINUS }
    } else {
        0
    }
}

fn product_fact(a: u8, b: u8, square: bool) -> u8 {
    if square { NOT_BELOW | CLEAR } else { a & b & (NOT_BELOW | CLEAR) }
}

fn sum_fact(a: u8, b: u8) -> u8 {
    let fact = a & b & (NOT_BELOW | CLEAR);
    if fact & NOT_BELOW != 0 && (a | b) & NONZERO != 0 { ABOVE } else { fact }
}

/// Every one of [`MADE`] if `t` has any.
fn spread(t: u8) -> u8 {
    if t & MADE != 0 { MADE } else { 0 }
}

fn negated(t: u8) -> u8 {
    t & NAN | (t & PLUS) << 1 | (t & MINUS) >> 1
}

fn absolute(t: u8) -> u8 {
    t & NAN | if t & (PLUS | MINUS) != 0 { PLUS } else { 0 }
}

fn sum_taint(a: u8, b: u8) -> u8 {
    let opposite = a & PLUS != 0 && b & MINUS != 0 || a & MINUS != 0 && b & PLUS != 0;
    a | b | if opposite { NAN } else { 0 }
}

/// Of a product, by its factors' taints and facts; `ruled`: with the legacy rule, no NaN is made
/// of a 0 and an infinity.
fn product_taint(a: (u8, u8), b: (u8, u8), ruled: bool) -> u8 {
    // One factor's infinities times the other.
    let scaled = |t: u8, by: u8| match t & (PLUS | MINUS) {
        0 => 0,
        t if by & CLEAR != 0 => t,
        _ => PLUS | MINUS,
    };
    let by_zero = |t: u8, by: u8| !ruled && t & (PLUS | MINUS) != 0 && by & NONZERO == 0;
    let made = by_zero(a.0, b.1) || by_zero(b.0, a.1);
    (a.0 | b.0) & NAN | scaled(a.0, b.1) | scaled(b.0, a.1) | if made { NAN } else { 0 }
}

/// The functions [`Reach`] knows.
#[derive(Clone, Copy, PartialEq)]
enum Known {
    Unary,
    Binary,
    Fma,
    /// Gives on what it is given: half conversions, wave and quad operations.
    Passes,
    Other,
}

/// Which values of a module may be infinite or NaN because of what the program does: divides by
/// a number that may be 0, takes its logarithm or `rsqrt`, the root of a number that may be below
/// 0 or an `exp2`, and what is computed from that, up to a clamp. Of memory (but groupshared) and
/// inputs it takes for granted that they hold numbers.
struct Reach<'a> {
    m: &'a Module,
    known: Vec<Known>,
    /// The legacy products, which keep their rule where it matters.
    ruled: Vec<bool>,
    facts: Vec<u8>,
    taints: Vec<u8>,
}

impl<'a> Reach<'a> {
    fn new(m: &'a Module, products: &[u32]) -> Self {
        let known = m
            .funcs
            .iter()
            .map(|f| match f.name.strip_prefix("dx.op.").unwrap_or("") {
                "unary.f32" => Known::Unary,
                "binary.f32" => Known::Binary,
                "tertiary.f32" => Known::Fma,
                n if n.starts_with("legacyF") || n.starts_with("wave") || n.starts_with("quad") => Known::Passes,
                _ => Known::Other,
            })
            .collect();
        let mut ruled = vec![false; m.insts.len()];
        for &i in products {
            ruled[i as usize] = m.guarded_factors(i).is_some();
        }
        let n = m.insts.len();
        let mut r = Reach { m, known, ruled, facts: Vec::with_capacity(n), taints: vec![0; n] };
        // (an operand made later, round a loop, has no fact yet: nothing is known of it)
        for i in 0..n {
            let fact = r.fact_of(i as u32);
            r.facts.push(fact);
        }
        // Taints only grow, so passes over all of them end.
        let mut shared = 0;
        for _ in 0..PASSES {
            let mut grew = false;
            for i in 0..n {
                if let Op::Store(_, v) | Op::AtomicRmw(_, _, v) | Op::CmpXchg(_, _, v) = m.insts[i].op {
                    let t = spread(r.taint(v));
                    grew |= t & !shared != 0;
                    shared |= t;
                }
                let t = r.taint_of(i as u32, shared);
                grew |= t & !r.taints[i] != 0;
                r.taints[i] |= t;
            }
            if !grew {
                return r;
            }
        }
        r.taints.fill(MADE);
        r
    }

    /// A constant as the f32 its bits are.
    fn number(&self, v: V) -> Option<f32> {
        let V::Const(c) = v else { return None };
        let (ty, k) = &self.m.consts[c as usize];
        match (&self.m.types[ty.0 as usize], k) {
            (TypeDef::Float, Const::Float(bits)) => Some(f32::from_bits(*bits)),
            (TypeDef::Int(32), Const::Int(x)) => Some(f32::from_bits(*x as u32)),
            _ => None,
        }
    }

    fn fact(&self, v: V) -> u8 {
        match v {
            V::Inst(i) => self.facts.get(i as usize).copied().unwrap_or(0),
            _ => self.number(v).map_or(0, number_fact),
        }
    }

    fn taint(&self, v: V) -> u8 {
        match v {
            V::Inst(i) => self.taints[i as usize],
            _ => self.number(v).map_or(0, number_taint),
        }
    }

    fn fact_of(&self, i: u32) -> u8 {
        let m = self.m;
        let fact = |v: V| self.fact(v);
        match &m.insts[i as usize].op {
            Op::Cast(Cast::Bitcast, x) => fact(*x),
            Op::Cast(Cast::UiToFp, _) => NOT_BELOW | CLEAR,
            Op::Select(_, x, y) => match m.guarded_factors(i) {
                Some((a, b)) if self.ruled[i as usize] => product_fact(fact(a), fact(b), a == b),
                _ => fact(*x) & fact(*y),
            },
            Op::Phi(arms) if !arms.is_empty() => arms.iter().fold(ABOVE, |all, &(v, _)| all & fact(v)),
            Op::Bin(op, a, b) if m.is_float(i) => match op {
                Bin::Add => sum_fact(fact(*a), fact(*b)),
                Bin::Sub if m.f32_const(*a) == Some(0.0) => fact(*b) & NONZERO,
                Bin::Mul => product_fact(fact(*a), fact(*b), a == b),
                // (by a -0 the quotient is an infinity of the other sign)
                Bin::SDiv if fact(*b) & CLEAR != 0 => product_fact(fact(*a), fact(*b), false),
                _ => 0,
            },
            Op::Bin(Bin::And, a, b) => match self.without_sign(*a, *b) {
                Some(x) => NOT_BELOW | CLEAR | fact(x) & NONZERO,
                None => 0,
            },
            Op::Call(f, args) => match (self.known[*f as usize], &args[..]) {
                (Known::Unary, &[op, x]) => match m.int_value(op) {
                    Some(6) => NOT_BELOW | CLEAR | fact(x) & NONZERO,
                    // (a NaN clamped is 0, so nothing more is known)
                    Some(7 | 22) => NOT_BELOW,
                    Some(21) => NOT_BELOW | CLEAR,
                    Some(24) if is_above(fact(x)) => ABOVE,
                    Some(24) => NOT_BELOW | fact(x) & CLEAR,
                    Some(25) if fact(x) & CLEAR != 0 => NOT_BELOW | CLEAR,
                    _ => 0,
                },
                // Of a NaN and a number the host gives the number.
                (Known::Binary, &[op, a, b]) => {
                    let both = fact(a) & fact(b);
                    if m.int_value(op) != Some(35) {
                        return both;
                    }
                    let floor = |v: V| match self.number(v).map(number_fact) {
                        Some(f) if is_above(f) => ABOVE,
                        Some(f) => f & NOT_BELOW,
                        None => 0,
                    };
                    both | floor(a) | floor(b)
                }
                (Known::Fma, &[_, a, b, c]) => sum_fact(product_fact(fact(a), fact(b), a == b), fact(c)),
                _ => 0,
            },
            _ => 0,
        }
    }

    /// `shared`: what the program stores in groupshared memory.
    fn taint_of(&self, i: u32, shared: u8) -> u8 {
        let m = self.m;
        let (fact, taint) = (|v: V| self.fact(v), |v: V| self.taint(v));
        let both = |v: V| (self.taint(v), self.fact(v));
        // (a constant beside a value whose bits are taken apart is a mask or a shift)
        let made = |v: &V| if matches!(v, V::Inst(_)) { spread(taint(*v)) } else { 0 };
        match &m.insts[i as usize].op {
            Op::Cast(Cast::Bitcast, x) => taint(*x),
            Op::Cast(Cast::Trunc | Cast::ZExt | Cast::SExt, x) => made(x),
            Op::Select(_, x, y) => match m.guarded_factors(i) {
                Some((a, b)) if self.ruled[i as usize] => product_taint(both(a), both(b), true),
                _ => taint(*x) | taint(*y),
            },
            Op::Phi(arms) => arms.iter().fold(0, |all, &(v, _)| all | taint(v)),
            Op::Load(_) | Op::AtomicRmw(..) | Op::CmpXchg(..) => shared,
            Op::Extract(x, _) => taint(*x),
            Op::Bin(op, a, b) if m.is_float(i) => match op {
                Bin::Add => sum_taint(taint(*a), taint(*b)),
                Bin::Sub if m.f32_const(*a) == Some(0.0) => negated(taint(*b)),
                Bin::Sub => sum_taint(taint(*a), negated(taint(*b))),
                Bin::Mul => product_taint(both(*a), both(*b), false),
                Bin::SDiv => {
                    let mut t = spread(taint(*a)) | taint(*b) & NAN;
                    if fact(*b) & NONZERO == 0 {
                        t |= PLUS;
                        if fact(*a) & fact(*b) & CLEAR == 0 {
                            t |= MINUS;
                        }
                        if fact(*a) & NONZERO == 0 {
                            t |= NAN;
                        }
                    }
                    t
                }
                _ => 0,
            },
            Op::Bin(op, a, b) => match self.without_sign(*a, *b) {
                Some(x) if *op == Bin::And => absolute(taint(x)),
                _ => made(a) | made(b),
            },
            Op::Call(f, args) => match (self.known[*f as usize], &args[..]) {
                (Known::Unary, &[op, x]) => {
                    let (t, f) = both(x);
                    let below = if t & (MINUS | NAN) != 0 { NAN } else { 0 };
                    let below_zero = if f & NOT_BELOW == 0 { NAN } else { 0 };
                    match m.int_value(op) {
                        Some(6) => absolute(t),
                        Some(7) => 0,
                        Some(21) => PLUS | t & NAN,
                        Some(23) => {
                            let of_zero = if f & NONZERO == 0 { MINUS } else { 0 };
                            t & PLUS | below | of_zero | below_zero
                        }
                        Some(24) => t & PLUS | below | below_zero,
                        Some(25) => {
                            let of_zero = match f {
                                f if f & NONZERO != 0 => 0,
                                f if f & CLEAR != 0 => PLUS,
                                _ => PLUS | MINUS,
                            };
                            below | of_zero | below_zero
                        }
                        _ => spread(t),
                    }
                }
                (Known::Binary, &[op, a, b]) => {
                    let (a, b) = (taint(a), taint(b));
                    // The infinity the other operand keeps out, unless that is it too or a NaN.
                    let (held, free) = if m.int_value(op) == Some(36) { (PLUS, MINUS) } else { (MINUS, PLUS) };
                    let through = a & held != 0 && b & (held | NAN) != 0 || b & held != 0 && a & NAN != 0;
                    (a | b) & free | a & b & NAN | if through { held } else { 0 }
                }
                (Known::Fma, &[_, a, b, c]) => sum_taint(product_taint(both(a), both(b), false), taint(c)),
                (Known::Passes, args) => args.iter().fold(0, |all, v| all | made(v)),
                _ => 0,
            },
            _ => 0,
        }
    }

    /// `x` where `a` and `b` are the bits of `x` and the mask of all bits but the sign.
    fn without_sign(&self, a: V, b: V) -> Option<V> {
        match (self.m.int_value(a), self.m.int_value(b)) {
            (_, Some(0x7FFF_FFFF)) => Some(a),
            (Some(0x7FFF_FFFF), _) => Some(b),
            _ => None,
        }
    }

    /// The operands of the integer operation `op` whose sign bit it can read or pass on.
    fn sign_read(&self, op: Bin, a: V, b: V) -> Vec<V> {
        let (x, y) = (self.m.int_value(a), self.m.int_value(b));
        let dropped = match op {
            Bin::And => [x, y].into_iter().flatten().any(|mask| mask as u32 >> 31 == 0),
            Bin::Shl => y.is_some_and(|by| by != 0),
            _ => false,
        };
        if dropped { Vec::new() } else { vec![a, b] }
    }

    /// Per instruction: whether it may be a zero whose sign can change the picture: it leads to
    /// what is divided by or taken the `rsqrt` of (an infinity takes its sign), or to an
    /// integer operation or compare on the bits. (Not followed: a mask of the upper 16 bits, as
    /// the writes to one half of a register have, and halves that are stored.)
    fn signed(&self) -> Vec<bool> {
        let m = self.m;
        let mut signed = vec![false; m.insts.len()];
        let mut work = Vec::new();
        for (i, inst) in m.insts.iter().enumerate() {
            match &inst.op {
                Op::Bin(Bin::SDiv, _, d) if m.is_float(i as u32) => self.put(*d, &mut signed, &mut work),
                Op::Call(f, args) if self.known[*f as usize] == Known::Unary && m.int_value(args[0]) == Some(25) => {
                    self.put(args[1], &mut signed, &mut work);
                }
                _ => {}
            }
        }
        self.follow_sign(&mut signed, work, true);
        let mut work = Vec::new();
        for (i, inst) in m.insts.iter().enumerate() {
            match &inst.op {
                Op::Bin(Bin::And, a, b)
                    if [*a, *b].iter().any(|&v| m.int_value(v).is_some_and(|k| k as u32 == 0xFFFF_0000)) => {}
                Op::Bin(op, a, b) if !m.is_float(i as u32) => {
                    for v in self.sign_read(*op, *a, *b) {
                        self.put(v, &mut signed, &mut work);
                    }
                }
                Op::Cmp(p, a, b) if *p >= pred::EQ => {
                    self.put(*a, &mut signed, &mut work);
                    self.put(*b, &mut signed, &mut work);
                }
                _ => {}
            }
        }
        self.follow_sign(&mut signed, work, false);
        signed
    }

    /// Marks `v` for [`Self::signed`], once, unless it is never -0.
    fn put(&self, v: V, signed: &mut [bool], work: &mut Vec<u32>) {
        if let V::Inst(i) = v
            && !signed[i as usize]
            && self.fact(v) & (CLEAR | NONZERO) == 0
        {
            signed[i as usize] = true;
            work.push(i);
        }
    }

    /// Marks what the instructions of `work` have the sign of their zeros from; through half
    /// conversions with `halves`.
    fn follow_sign(&self, signed: &mut [bool], mut work: Vec<u32>, halves: bool) {
        let m = self.m;
        let mut stores = false;
        while let Some(i) = work.pop() {
            // (a sum is -0 of -0 and -0 alone, so not where one term never is that)
            let sum = |a: u8, b: u8| (a | b) & (CLEAR | NONZERO) == 0;
            let from: Vec<V> = match &m.insts[i as usize].op {
                Op::Cast(Cast::Bitcast | Cast::ZExt | Cast::SExt, x) | Op::Extract(x, _) => vec![*x],
                Op::Select(_, x, y) => vec![*x, *y],
                Op::Phi(arms) => arms.iter().map(|&(v, _)| v).collect(),
                Op::Load(_) | Op::AtomicRmw(..) | Op::CmpXchg(..) if !stores => {
                    stores = true;
                    m.insts
                        .iter()
                        .filter_map(|inst| match inst.op {
                            Op::Store(_, v) | Op::AtomicRmw(_, _, v) | Op::CmpXchg(_, _, v) => Some(v),
                            _ => None,
                        })
                        .collect()
                }
                Op::Bin(op, a, b) if m.is_float(i) => match op {
                    Bin::Add if !sum(self.fact(*a), self.fact(*b)) => continue,
                    Bin::Sub if m.f32_const(*a) != Some(0.0) && self.fact(*a) & (CLEAR | NONZERO) != 0 => continue,
                    _ => vec![*a, *b],
                },
                Op::Bin(op, a, b) => self.sign_read(*op, *a, *b),
                Op::Call(f, args) => match (self.known[*f as usize], &args[..]) {
                    // Of `fabs`, `exp2`, `log2` and `rsqrt` the sign is no zero's.
                    (Known::Unary, &[op, _]) if matches!(m.int_value(op), Some(6 | 21 | 23 | 25)) => continue,
                    (Known::Unary, &[_, x]) => vec![x],
                    (Known::Binary, &[_, a, b]) => vec![a, b],
                    (Known::Fma, &[_, a, b, c])
                        if sum(product_fact(self.fact(a), self.fact(b), a == b), self.fact(c)) =>
                    {
                        vec![a, b, c]
                    }
                    (Known::Passes, args) if halves => args.to_vec(),
                    _ => continue,
                },
                _ => continue,
            };
            for v in from {
                self.put(v, signed, &mut work);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Attr, Module, V, pred};
    use super::{Bin, Term};

    /// A module with a float input `x` (a load) in block 0.
    fn module() -> (Module, usize, V) {
        let mut m = Module::default();
        let b = m.new_block();
        let f32t = m.float();
        let g = m.global("x", f32t, 3);
        let x = m.load(b, g);
        (m, b, x)
    }

    fn index(v: V) -> usize {
        match v {
            V::Inst(i) => i as usize,
            _ => panic!("not an instruction"),
        }
    }

    #[test]
    fn plain_arithmetic_is_fast_and_negation_is_not() {
        let (mut m, b, x) = module();
        let two = m.f32(2f32.to_bits());
        let zero = m.f32(0);
        let mul = m.bin(b, Bin::Mul, x, two);
        let add = m.bin(b, Bin::Add, mul, x);
        let neg = m.bin(b, Bin::Sub, zero, add);
        let strict = m.strict_fp_insts();
        assert!(m.fast_bin(index(mul) as u32, &strict));
        assert!(m.fast_bin(index(add) as u32, &strict));
        assert!(!m.fast_bin(index(neg) as u32, &strict));
    }

    #[test]
    fn quotients_and_arithmetic_on_possible_infinities_stay_strict() {
        let (mut m, b, x) = module();
        let one = m.f32(1f32.to_bits());
        let div = m.bin(b, Bin::SDiv, one, x);
        let after = m.bin(b, Bin::Mul, div, x);
        let f32t = m.float();
        let i32t = m.int(32);
        let fty = m.func_ty(f32t, vec![i32t, f32t]);
        let log = m.function("dx.op.unary.f32", fty, Some(Attr::ReadNone), false);
        let op = m.i32(23);
        let l = m.call(b, log, vec![op, x]);
        let quarter = m.f32(0.25f32.to_bits());
        let scaled = m.bin(b, Bin::Mul, l, quarter);
        let other = m.bin(b, Bin::Mul, x, quarter);
        let strict = m.strict_fp_insts();
        for v in [div, after, scaled] {
            assert!(strict[index(v)]);
        }
        assert!(!strict[index(other)]);
    }

    #[test]
    fn a_nan_test_keeps_its_cone() {
        let (mut m, b, x) = module();
        let two = m.f32(2f32.to_bits());
        let y = m.bin(b, Bin::Mul, x, two);
        let z = m.bin(b, Bin::Add, y, two);
        let _ = m.cmp(b, pred::UNO, z, z);
        let w = m.bin(b, Bin::Add, x, two);
        let strict = m.strict_fp_insts();
        assert!(strict[index(y)] && strict[index(z)]);
        assert!(!strict[index(w)]);
    }

    #[test]
    fn only_the_strict_outputs_cone_stays_strict() {
        let (mut m, b, x) = module();
        let two = m.f32(2f32.to_bits());
        let pos = m.bin(b, Bin::Mul, x, two);
        let colour = m.bin(b, Bin::Add, x, two);
        let void = m.void();
        let (i32t, i8t, f32t) = (m.int(32), m.int(8), m.float());
        let fty = m.func_ty(void, vec![i32t, i32t, i32t, i8t, f32t]);
        let store = m.function("dx.op.storeOutput.f32", fty, Some(Attr::NoUnwind), false);
        let (op, row, col) = (m.i32(5), m.i32(0), m.i8(0));
        for (sig, v) in [(0, pos), (1, colour)] {
            let sig = m.i32(sig);
            m.call(b, store, vec![op, sig, row, col, v]);
        }
        m.set_strict_outputs(vec![0]);
        let strict = m.strict_fp_insts();
        assert!(strict[index(pos)]);
        assert!(!strict[index(colour)]);
    }

    /// What a factor of a product with the rule is made of loses the flag, however far back: through sums, selects, a function of the host's, bits and the
    /// group's memory, up to what is read. Not what is before a clamp to 0..1, nor what is made of the product.
    #[test]
    fn what_a_guarded_factor_is_made_of_is_strict() {
        let (mut m, b, x) = module();
        let (y, z) = (input(&mut m, b, "y"), input(&mut m, b, "z"));
        let (f32t, i32t) = (m.float(), m.int(32));
        let (one, two) = (m.f32(1f32.to_bits()), m.f32(2f32.to_bits()));
        let shared = m.global("kept", f32t, 3);
        let stored = m.bin(b, Bin::Mul, z, two);
        m.store(b, shared, stored);
        let kept = m.load(b, shared);
        let light = m.bin(b, Bin::Mul, x, y);
        let larger = m.cmp(b, pred::OGT, x, two);
        let chosen = m.select(b, larger, light, kept);
        let root = unary(&mut m, b, 24, chosen);
        let bits = m.cast(b, super::super::Cast::Bitcast, root, i32t);
        let back = m.cast(b, super::super::Cast::Bitcast, bits, f32t);
        let below = m.bin(b, Bin::Add, back, one);
        let weight = m.bin(b, Bin::SDiv, one, below);
        let before = m.bin(b, Bin::Add, x, y);
        let clamped = unary(&mut m, b, 7, before);
        let first = legacy(&mut m, b, light, weight);
        let second = legacy(&mut m, b, z, clamped);
        let after = m.bin(b, Bin::Add, first, second);
        let mut strict = m.strict_fp_insts();
        assert_eq!([light, stored, below, before, after].map(|v| strict[index(v)]), [false; 5], "all of these had the flag");
        m.keep_products_whole(&mut strict);
        assert_eq!([light, stored, below, weight].map(|v| strict[index(v)]), [true; 4]);
        assert_eq!([before, after].map(|v| strict[index(v)]), [false; 2]);
        for product in [first, second] {
            let super::Op::Select(_, _, V::Inst(p)) = m.insts[index(product)].op else { panic!("no rule") };
            assert!(strict[p as usize]);
        }
    }

    /// A legacy product with its rule, as `legacy_mul` writes it.
    fn legacy(m: &mut Module, b: usize, x: V, y: V) -> V {
        let zero = m.f32(0);
        let p = m.bin(b, Bin::Mul, x, y);
        let (xz, yz) = (m.cmp(b, pred::OEQ, x, zero), m.cmp(b, pred::OEQ, y, zero));
        let z = m.bin(b, Bin::Or, xz, yz);
        let r = m.select(b, z, zero, p);
        m.note_product(r);
        r
    }

    #[test]
    fn a_class_test_keeps_the_rule_behind_a_quotient() {
        let (mut m, b, x) = module();
        let (f32t, i32t) = (m.float(), m.int(32));
        let g = m.global("y", f32t, 3);
        let y = m.load(b, g);
        let one = m.f32(1f32.to_bits());
        let product = legacy(&mut m, b, x, y);
        let turned = m.bin(b, Bin::SDiv, one, product);
        let bits = m.cast(b, super::super::Cast::Bitcast, turned, i32t);
        m.note_class_input(bits);
        m.relax_products();
        assert!(m.blocks[b].body.contains(&(index(product) as u32)));
    }

    #[test]
    fn a_class_test_after_a_clamp_keeps_nothing_before_it() {
        use super::Op;
        let (mut m, b, x) = module();
        let (f32t, i32t) = (m.float(), m.int(32));
        let fty = m.func_ty(f32t, vec![i32t, f32t]);
        let unary = m.function("dx.op.unary.f32", fty, Some(Attr::ReadNone), false);
        let g = m.global("y", f32t, 3);
        let y = m.load(b, g);
        let one = m.f32(1f32.to_bits());
        let (clamp, abs) = (m.i32(7), m.i32(6));
        // (a square: no -0, whose sign would matter to the quotient)
        let before = legacy(&mut m, b, x, x);
        let clamped = m.call(b, unary, vec![clamp, before]);
        let turned = m.bin(b, Bin::SDiv, one, clamped);
        // One between the clamp and the test, and one another function (not a clamp) leads to.
        let after = legacy(&mut m, b, clamped, y);
        let through = legacy(&mut m, b, y, x);
        let size = m.call(b, unary, vec![abs, through]);
        for v in [turned, after, size] {
            let bits = m.cast(b, super::super::Cast::Bitcast, v, i32t);
            m.note_class_input(bits);
        }
        m.relax_products();
        assert!(matches!(m.insts[index(clamped)].op, Op::Call(_, ref a) if a[1] != before), "no rule before the clamp");
        assert!(matches!(m.insts[index(size)].op, Op::Call(_, ref a) if a[1] == through), "the rule before the test");
        assert!(m.blocks[b].body.contains(&(index(after) as u32)), "the rule between clamp and test");
        // Only that walk ends there: the quotient after it is strict as ever.
        assert!(m.strict_fp_insts()[index(turned)]);
    }

    #[test]
    fn a_class_test_keeps_the_rule_of_what_it_reads_alone() {
        use super::Op;
        let (mut m, b, x) = module();
        let (f32t, i32t) = (m.float(), m.int(32));
        let g = m.global("y", f32t, 3);
        let y = m.load(b, g);
        let one = m.f32(1f32.to_bits());
        let tested = legacy(&mut m, b, x, y);
        let free = legacy(&mut m, b, y, x);
        let sum = m.bin(b, Bin::Add, tested, one);
        let bits = m.cast(b, super::super::Cast::Bitcast, sum, i32t);
        m.note_class_input(bits);
        // One factor that may be infinite, by a variable and by a constant that is not 0.
        let q = m.bin(b, Bin::SDiv, one, x);
        let half = legacy(&mut m, b, q, y);
        let three = m.f32(3f32.to_bits());
        let scaled = legacy(&mut m, b, q, three);
        let both = legacy(&mut m, b, q, q);
        let uses: Vec<V> = [free, half, scaled, both].iter().map(|&v| m.bin(b, Bin::Add, v, one)).collect();
        m.relax_products();
        let read = |v: V| match m.insts[index(v)].op {
            Op::Bin(Bin::Add, V::Inst(i), _) => &m.insts[i as usize].op,
            _ => panic!("not the sum"),
        };
        let compares = |op: &Op| match op {
            Op::Bin(Bin::Mul, ..) => 0,
            Op::Select(V::Inst(z), ..) => match m.insts[*z as usize].op {
                Op::Cmp(..) => 1,
                _ => 2,
            },
            _ => panic!("no product"),
        };
        assert_eq!(compares(read(sum)), 2, "read by the class test");
        assert_eq!(uses.iter().map(|&u| compares(read(u))).collect::<Vec<_>>(), [0, 1, 0, 2]);
    }

    /// How many compares with 0 the legacy product read by the sum `v` has left.
    fn compares(m: &Module, v: V) -> usize {
        use super::Op;
        let Op::Bin(Bin::Add, V::Inst(i), _) = m.insts[index(v)].op else { panic!("not the sum") };
        match m.insts[i as usize].op {
            Op::Bin(Bin::Mul, ..) => 0,
            Op::Select(V::Inst(z), ..) => match m.insts[z as usize].op {
                Op::Cmp(..) => 1,
                _ => 2,
            },
            _ => panic!("no product"),
        }
    }

    /// `dx.op.unary.f32` operation `op` of `x`.
    fn unary(m: &mut Module, b: usize, op: u32, x: V) -> V {
        let (f32t, i32t) = (m.float(), m.int(32));
        let fty = m.func_ty(f32t, vec![i32t, f32t]);
        let f = m.function("dx.op.unary.f32", fty, Some(Attr::ReadNone), false);
        let op = m.i32(op);
        m.call(b, f, vec![op, x])
    }

    /// Another float input.
    fn input(m: &mut Module, b: usize, name: &str) -> V {
        let f32t = m.float();
        let g = m.global(name, f32t, 3);
        m.load(b, g)
    }

    /// The products of `of`, each read by a sum, after [`Module::relax_products`]: the compares
    /// each has left.
    fn relaxed(m: &mut Module, b: usize, of: &[V]) -> Vec<usize> {
        let one = m.f32(1f32.to_bits());
        let sums: Vec<V> = of.iter().map(|&v| m.bin(b, Bin::Add, v, one)).collect();
        m.relax_products();
        sums.iter().map(|&s| compares(m, s)).collect()
    }

    #[test]
    fn an_infinity_is_followed_through_products() {
        let (mut m, b, x) = module();
        let (y, z) = (input(&mut m, b, "y"), input(&mut m, b, "z"));
        let one = m.f32(1f32.to_bits());
        // 1/x * y * z with x and z 0 is 0.
        let q = m.bin(b, Bin::SDiv, one, x);
        let first = legacy(&mut m, b, q, y);
        let second = legacy(&mut m, b, first, z);
        // v * rsqrt(v * v) * z with v and z 0.
        let square = m.bin(b, Bin::Mul, x, x);
        let root = unary(&mut m, b, 25, square);
        let unit = legacy(&mut m, b, x, root);
        let scaled = legacy(&mut m, b, unit, z);
        let free = legacy(&mut m, b, y, z);
        assert_eq!(relaxed(&mut m, b, &[first, second, unit, scaled, free]), [1, 1, 1, 1, 0]);
    }

    #[test]
    fn a_clamp_does_not_make_its_reciprocal_finite() {
        // Pixel program e719b4c6e4da60b5: colour * 1/clamp(1 - max) * clamp(1 - max').
        let (mut m, b, x) = module();
        let (colour, w) = (input(&mut m, b, "colour"), input(&mut m, b, "w"));
        let one = m.f32(1f32.to_bits());
        let left = m.bin(b, Bin::Sub, one, x);
        let left = unary(&mut m, b, 7, left);
        let turned = m.bin(b, Bin::SDiv, one, left);
        let first = legacy(&mut m, b, colour, turned);
        let other = m.bin(b, Bin::Sub, one, w);
        let other = unary(&mut m, b, 7, other);
        let second = legacy(&mut m, b, first, other);
        // What is clamped is finite again.
        let shown = unary(&mut m, b, 7, second);
        let last = legacy(&mut m, b, shown, colour);
        assert_eq!(relaxed(&mut m, b, &[first, second, last]), [1, 1, 0]);
    }

    #[test]
    fn a_divisor_that_cannot_be_zero_needs_no_rule() {
        let (mut m, b, x) = module();
        let y = input(&mut m, b, "y");
        let one = m.f32(1f32.to_bits());
        let small = m.f32(0.001f32.to_bits());
        let (f32t, i32t) = (m.float(), m.int(32));
        let fty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
        let binary = m.function("dx.op.binary.f32", fty, Some(Attr::ReadNone), false);
        let max = m.i32(35);
        // 1 / max(x, 0.001) and rsqrt(x * x + 0.001) are finite, 1 / (x + 0.001) may not be.
        let floor = m.call(b, binary, vec![max, x, small]);
        let floor = m.bin(b, Bin::SDiv, one, floor);
        let square = m.bin(b, Bin::Mul, x, x);
        let above = m.bin(b, Bin::Add, square, small);
        let above = unary(&mut m, b, 25, above);
        let sum = m.bin(b, Bin::Add, x, small);
        let sum = m.bin(b, Bin::SDiv, one, sum);
        let of = [floor, above, sum].map(|q| legacy(&mut m, b, q, y));
        assert_eq!(relaxed(&mut m, b, &of), [0, 0, 1]);
    }

    #[test]
    fn the_sign_of_a_zero_that_is_divided_by_keeps_the_rule() {
        let (mut m, b, x) = module();
        let y = input(&mut m, b, "y");
        let one = m.f32(1f32.to_bits());
        // 1 / (0 * -1) is +infinity by the rule, -infinity without; of |x| * |y| it is one.
        let product = legacy(&mut m, b, x, y);
        let _ = m.bin(b, Bin::SDiv, one, product);
        let (ax, ay) = (unary(&mut m, b, 6, x), unary(&mut m, b, 6, y));
        let clear = legacy(&mut m, b, ax, ay);
        let _ = m.bin(b, Bin::SDiv, one, clear);
        assert_eq!(relaxed(&mut m, b, &[product, clear]), [2, 0]);
    }

    #[test]
    fn a_class_test_keeps_the_rule_of_what_chooses_its_value() {
        let (mut m, b, x) = module();
        let y = input(&mut m, b, "y");
        let (one, two) = (m.f32(1f32.to_bits()), m.f32(2f32.to_bits()));
        let chooser = legacy(&mut m, b, x, y);
        let free = legacy(&mut m, b, y, x);
        let less = m.cmp(b, pred::OLT, chooser, one);
        let (left, right, end) = (m.new_block(), m.new_block(), m.new_block());
        m.terminate(b, Term::CondBr(less, left, right));
        m.terminate(left, Term::Br(end));
        m.terminate(right, Term::Br(end));
        let f32t = m.float();
        let i32t = m.int(32);
        let v = m.phi(end, f32t);
        m.set_phi(v, vec![(one, left), (two, right)]);
        let bits = m.cast(end, super::super::Cast::Bitcast, v, i32t);
        m.note_class_input(bits);
        m.terminate(end, Term::Ret);
        assert_eq!(relaxed(&mut m, b, &[chooser, free]), [2, 0]);
    }

    #[test]
    fn the_strict_kinds() {
        let kinds: Vec<u32> = (0..32).filter(|&k| super::strict_kind(k)).collect();
        assert_eq!(kinds, [3, 4, 5, 6, 7, 17, 18, 19]);
    }
}
