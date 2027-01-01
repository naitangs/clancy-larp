//! `CLANCY_NATIVE_LAYER_GRADIENTS` ([`crate::emit::layer_gradients`]): a texture read behind a branch only some pixels of a quad take reads
//! the level the whole quad asks for.
//!
//! A read that names no level takes it from the changes of its coordinates across the four pixels
//! of a quad. The console's texture unit has them from the four lanes' registers whatever EXEC
//! says: coordinates made above the branch are there in the lanes that did not take it, and the
//! level is right. An NVIDIA card has the changes of a quad only where its four pixels are at the
//! read; where one is not they are zero and it reads the finest level, whatever the distance and
//! wherever the coordinates were made (RTX 4070): textures that alias along every edge of a
//! branch, others at each picture.
//!
//! Each such read, in a block that a branch on a pixel's own value leaves to some pixels of a quad,
//! is a read by gradients (`sampleGrad`). Where the card has changes of its own, which is where the
//! quad is whole, they are those: nothing moves there. Where it has none they are made. The changes
//! of the values above are taken at the end of the nearest block above that the quad runs whole,
//! and what the program makes of the values up to the coordinate is made of their changes: a sum of
//! a sum, a product by a factor, the way a choice or a join takes, each as this pixel has it. What
//! memory gives a pixel is taken for something that does not change. A bias multiplies the changes
//! by its power of two; the sampler's own still counts.
//!
//! Not the console's where it makes a coordinate in the branch: a lane that did not take it holds
//! something else in the register there, and the level is a coarse one by accident. Here it is the
//! level this pixel's own coordinate asks for.
//!
//! Left as they are: a read none of whose coordinates comes from such a change, one at a coordinate
//! that a loop of one block makes around it, one through a view whose shape is not known, a
//! comparison, a question which level a read would take.
// Adapted: see NOTICE.md.

use std::collections::HashMap;

use super::lean::WaveUniform;
use super::super::Block;
use super::*;

/// `dx.op.sample`, `dx.op.sampleBias`, `dx.op.sampleGrad`.
const SAMPLE: u64 = 60;
const SAMPLE_BIAS: u64 = 61;
const SAMPLE_GRAD: u32 = 63;
/// `dx.op.quadReadLaneAt`.
const QUAD_READ: u32 = 122;
/// `dx.op.unary` of `FAbs`, `Saturate`, `Exp` (base 2), `Frc`, `DerivCoarseX`, `DerivCoarseY`.
const FABS: u64 = 6;
const SATURATE: u64 = 7;
const EXP2: u32 = 21;
const FRC: u64 = 22;
const COARSE: [u32; 2] = [83, 84];
/// `dx.op.binary` of `FMax`, `FMin`.
const FMAX: u64 = 35;
const FMIN: u64 = 36;
/// `dx.op.tertiary` of `FMad`.
const FMAD: u64 = 46;
/// Of a read's arguments, by place: its view, its first coordinate, and the bias behind its offsets.
const VIEW: usize = 1;
const COORDINATES: usize = 3;
const BIAS: usize = 10;
/// The most instructions made for the changes of one read.
const MOST_MADE: usize = 128;

/// Immediate dominators of the graph `succ` from `root` (Cooper, Harvey and Kennedy;
/// `usize::MAX` for nodes not reached).
fn idoms(succ: &[Vec<usize>], root: usize) -> Vec<usize> {
    let n = succ.len();
    let mut seen = vec![false; n];
    let mut post = Vec::new();
    let mut stack = vec![(root, 0usize)];
    seen[root] = true;
    while let Some(top) = stack.last_mut() {
        let (b, k) = *top;
        top.1 += 1;
        match succ[b].get(k) {
            Some(&s) if !seen[s] => {
                seen[s] = true;
                stack.push((s, 0));
            }
            Some(_) => {}
            None => {
                post.push(b);
                stack.pop();
            }
        }
    }
    post.reverse();
    let rpo = post;
    let mut order = vec![usize::MAX; n];
    for (i, &b) in rpo.iter().enumerate() {
        order[b] = i;
    }
    let mut preds = vec![Vec::new(); n];
    for &b in &rpo {
        for &s in &succ[b] {
            preds[s].push(b);
        }
    }
    let mut idom = vec![usize::MAX; n];
    idom[root] = root;
    let mut changed = true;
    while changed {
        changed = false;
        for &b in rpo.iter().skip(1) {
            let mut new = usize::MAX;
            for &p in &preds[b] {
                if idom[p] == usize::MAX {
                    continue;
                }
                new = if new == usize::MAX {
                    p
                } else {
                    let (mut x, mut y) = (p, new);
                    while x != y {
                        while order[x] > order[y] {
                            x = idom[x];
                        }
                        while order[y] > order[x] {
                            y = idom[y];
                        }
                    }
                    x
                };
            }
            if new != idom[b] {
                idom[b] = new;
                changed = true;
            }
        }
    }
    idom
}

/// One read without a level in a split block.
struct Read {
    block: usize,
    id: u32,
    /// [`SAMPLE`] or [`SAMPLE_BIAS`].
    code: u64,
}

/// What a program's reads share while they are rewritten.
struct Above {
    tree: Tree,
    /// Per instruction: the block it is in, and whether its value can differ in a quad.
    home: Vec<usize>,
    pixels: Vec<bool>,
    /// Changes across and down the quad: taken at the end of a block above, by that block; made of
    /// those in a block below, by both; joined where a value joins, by the first.
    taken: HashMap<(usize, V), [V; 2]>,
    steps: HashMap<(usize, usize, V), Change>,
    joined: HashMap<(usize, V), Change>,
    /// The read being rewritten: its block, and the instructions there were before.
    read: usize,
    from: usize,
    /// Whether steps go to the end of a block for a value that joins behind it, not before a read.
    ends: bool,
}

/// What a coordinate changes by across and down the quad.
#[derive(Clone, Copy)]
struct Change {
    by: [V; 2],
    /// Whether it comes from a change taken above at all.
    known: bool,
}

/// The gradient components of a view of DXIL resource kind `kind`: 1D and 1D arrays take
/// one, 2D and 2D arrays two, 3D, cubes and cube arrays three; other kinds take no sample.
fn gradient_width(kind: u64) -> Option<usize> {
    match kind {
        1 | 6 => Some(1),
        2 | 7 => Some(2),
        4 | 5 | 9 => Some(3),
        _ => None,
    }
}

/// Calls whose value is a pixel's own (its inputs, its place in the quad or the sample, its
/// helper flag, a neighbour's value): where a per-pixel difference starts.
fn per_pixel_source(name: &str) -> bool {
    const SOURCES: [&str; 14] = [
        "dx.op.loadInput.",
        "dx.op.attributeAtVertex.",
        "dx.op.evalSnapped.",
        "dx.op.evalSampleIndex.",
        "dx.op.evalCentroid.",
        "dx.op.sampleIndex.",
        "dx.op.coverage.",
        "dx.op.innerCoverage.",
        "dx.op.barycentrics",
        "dx.op.isHelperLane.",
        "dx.op.quadOp.",
        "dx.op.waveGetLaneIndex.",
        "dx.op.atomic",
        "dx.op.renderTargetGetSamplePosition.",
    ];
    SOURCES.iter().any(|s| name.starts_with(s))
}

/// Calls whose value is the same in every lane that runs them, whatever their arguments.
fn wave_wide(name: &str) -> bool {
    [
        "dx.op.waveReadLaneFirst.",
        "dx.op.waveActive",
        "dx.op.waveAnyTrue.",
        "dx.op.waveAllTrue.",
        "dx.op.waveAllEqual.",
    ]
    .iter()
    .any(|s| name.starts_with(s))
}

/// What a module was before a rewrite that may be given up.
struct Mark {
    blocks: Vec<Block>,
    insts: Vec<Inst>,
    consts: usize,
    types: usize,
    funcs: usize,
}

impl Module {
    fn mark(&self) -> Mark {
        Mark {
            blocks: self.blocks.clone(),
            insts: self.insts.clone(),
            consts: self.consts.len(),
            types: self.types.len(),
            funcs: self.funcs.len(),
        }
    }

    /// The module as it was, to the byte: what was made since is not declared either.
    fn return_to(&mut self, mark: Mark) {
        (self.blocks, self.insts) = (mark.blocks, mark.insts);
        for func in self.funcs.drain(mark.funcs..) {
            self.func_ids.remove(&func.name);
        }
        for constant in self.consts.drain(mark.consts..) {
            self.const_ids.remove(&constant);
        }
        for def in self.types.drain(mark.types..) {
            self.type_ids.remove(&def);
        }
        for cached in [&mut self.ty_void, &mut self.ty_i1, &mut self.ty_i8, &mut self.ty_i32, &mut self.ty_f32] {
            *cached = cached.filter(|t| (t.0 as usize) < mark.types);
        }
    }

    /// Whether instruction `i` gives a value that can differ between the pixels of a quad, its
    /// operands' taints given (`taint`): from a [`per_pixel_source`] or from such an operand.
    /// Memory read at a place that is not a pixel's own (a material's constants, the title's
    /// tables) is not; a quad read at a fixed lane is the quad's (`quadReadLaneAt`), a wave-wide
    /// operation the wave's.
    fn per_pixel_value(&self, i: u32, taint: &[bool]) -> bool {
        let of = |v: V| matches!(v, V::Inst(j) if taint[j as usize]);
        if self.quad_reduction(V::Inst(i)) {
            return false;
        }
        match &self.insts[i as usize].op {
            Op::Call(f, args) => {
                let name = self.funcs[*f as usize].name.as_str();
                if per_pixel_source(name) {
                    true
                } else if wave_wide(name) {
                    false
                } else if name.starts_with("dx.op.quadReadLaneAt.")
                    || name.starts_with("dx.op.waveReadLaneAt.")
                {
                    args.get(2).is_none_or(|&lane| of(lane))
                } else {
                    args.iter().any(|&a| of(a))
                }
            }
            Op::Load(p) => !self.is_table_ptr(*p) || of(*p),
            Op::AtomicRmw(..) | Op::CmpXchg(..) => true,
            op => {
                let mut any = false;
                for_each_operand(op, |v| any |= of(v));
                any
            }
        }
    }

    /// The call `v` is, when it is a quad read of one value: `(value, Some(lane))` for
    /// `quadReadLaneAt` at a fixed lane, `(value, None)` with the exchange (0 across x, 1 across
    /// y, 2 the diagonal) for `quadOp`, as `Err`.
    fn quad_read(&self, v: V) -> Option<(V, Result<u64, u64>)> {
        let V::Inst(i) = v else { return None };
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return None;
        };
        let name = self.funcs[*f as usize].name.as_str();
        let k = |n: usize| args.get(n).and_then(|&a| self.int_k(a)).map(|k| k.1);
        if name.starts_with("dx.op.quadReadLaneAt.") {
            Some((*args.get(1)?, Ok(k(2)?)))
        } else if name.starts_with("dx.op.quadOp.") {
            Some((*args.get(1)?, Err(k(2)?)))
        } else {
            None
        }
    }

    /// Whether `v` combines one value over the four pixels of its quad, the same in each: an
    /// `or`, `and`, `xor`, `add` or `mul` of the value read at the four lanes (`quadReadLaneAt`,
    /// with the value itself or not), of the value and its three exchanges (`quadOp`), or of
    /// such a combination across x and then across y.
    fn quad_reduction(&self, v: V) -> bool {
        let V::Inst(i) = v else { return false };
        let Op::Bin(op, a, b) = self.insts[i as usize].op else {
            return false;
        };
        if !matches!(op, Bin::Or | Bin::And | Bin::Xor | Bin::Add | Bin::Mul) {
            return false;
        }
        if self.quad_pairs(op, a, b) {
            return true;
        }
        // The leaves of the tree of `op` rooted at `v` (at most eight).
        let mut leaves = Vec::new();
        let mut stack = vec![v];
        while let Some(x) = stack.pop() {
            match x {
                V::Inst(j) => match self.insts[j as usize].op {
                    Op::Bin(o, a, b) if o == op && leaves.len() + stack.len() < 8 => {
                        stack.extend([a, b])
                    }
                    _ => leaves.push(x),
                },
                _ => return false,
            }
        }
        // The value every leaf reads (or is), and the lanes and exchanges seen.
        let mut base = None;
        let (mut lanes, mut exchanges, mut own) = (0u8, 0u8, false);
        for &leaf in &leaves {
            let (of, read) = match self.quad_read(leaf) {
                Some((of, read)) => (of, Some(read)),
                None => (leaf, None),
            };
            if *base.get_or_insert(of) != of {
                return false;
            }
            match read {
                Some(Ok(lane @ 0..=3)) => lanes |= 1 << lane,
                Some(Err(d @ 0..=2)) => exchanges |= 1 << d,
                None => own = true,
                _ => return false,
            }
        }
        lanes == 0xf || (own && exchanges == 0x7)
    }

    /// `op(y, quadOp(y, d))` with `y` = `op(x, quadOp(x, e))`, the exchanges across x and
    /// across y in either order: `x` combined over its quad.
    fn quad_pairs(&self, op: Bin, a: V, b: V) -> bool {
        // `l` the value, `r` its exchange: the exchange's axis, or none.
        let across = |l: V, r: V| match self.quad_read(r) {
            Some((x, Err(d))) if x == l && d < 2 => Some(d),
            _ => None,
        };
        let outer = across(a, b)
            .map(|d| (a, d))
            .or(across(b, a).map(|d| (b, d)));
        let Some((V::Inst(y), d)) = outer else {
            return false;
        };
        let Op::Bin(o, p, q) = self.insts[y as usize].op else {
            return false;
        };
        let inner = across(p, q).or(across(q, p));
        o == op && inner.is_some_and(|e| e != d)
    }

    /// Whether every lane that is in block `at` at one time has the same `v`.
    fn alike_at(alike: &WaveUniform, v: V, at: usize) -> bool {
        match v {
            V::Inst(i) => alike.uni[i as usize] && alike.together(alike.block_of[i as usize], at),
            _ => true,
        }
    }

    /// Whether pointer `p` is into a constant table of the program's own.
    fn is_table_ptr(&self, mut p: V) -> bool {
        loop {
            match p {
                V::Global(g) => return self.globals[g as usize].init.is_some(),
                V::Inst(i) => match self.insts[i as usize].op {
                    Op::Gep(_, of, _) => p = of,
                    _ => return false,
                },
                _ => return false,
            }
        }
    }

    /// Per block: the nearest one that every way from it goes through; `usize::MAX`, or the number behind the
    /// last block's, where there is none but the end.
    fn post_dominators(&self, tree: &Tree) -> Vec<usize> {
        let exit = self.blocks.len();
        let mut reverse = tree.preds.clone();
        reverse.push(Vec::new());
        for &b in &tree.order {
            if successors(self.blocks[b].term).is_empty() {
                reverse[exit].push(b);
            }
        }
        let behind = idoms(&reverse, exit);
        // (blocks no end is reached from: a loop without one)
        let endless: Vec<usize> = tree.order.iter().copied().filter(|&b| behind[b] == usize::MAX).collect();
        if endless.is_empty() {
            return behind;
        }
        reverse[exit].extend(endless);
        idoms(&reverse, exit)
    }

    /// Per block: whether a branch on a value that can differ between the pixels of a quad
    /// ([`Self::per_pixel_value`]) and between lanes (not [`WaveUniform`])
    /// leaves it to some of them only (the blocks between such a branch and the block that
    /// post-dominates it); and per instruction, whether its value can so differ. A phi where such a branch joins, and a value made between it and
    /// its join that is read past the join (a loop's count at a per-pixel exit), differ too.
    fn split_quad_blocks(&self, reached: &[bool], tree: &Tree) -> (Vec<bool>, Vec<bool>) {
        let (n, ni) = (self.blocks.len(), self.insts.len());
        let mut split = vec![false; n];
        let alike = self.lean_wave_uniformity();
        let ipdom = self.post_dominators(tree);
        let mut home = vec![usize::MAX; ni];
        let mut order = Vec::new();
        let mut users = vec![Vec::new(); ni];
        for &b in tree.order.iter().filter(|&&b| reached[b]) {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                home[i as usize] = b;
                order.push(i);
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Inst(j) = v {
                        users[j as usize].push(i);
                    }
                });
            }
        }
        let mut taint = vec![false; ni];
        let mut taken = vec![false; n];
        let mut inside = vec![usize::MAX; n];
        loop {
            let mut changed = true;
            while changed {
                changed = false;
                for &i in &order {
                    if !taint[i as usize] && self.per_pixel_value(i, &taint) {
                        taint[i as usize] = true;
                        changed = true;
                    }
                }
            }
            let mut grew = false;
            for &d in &tree.order {
                if !reached[d] || taken[d] {
                    continue;
                }
                let Some(Term::CondBr(c, t, f)) = self.blocks[d].term else {
                    continue;
                };
                let pixel = matches!(c, V::Inst(j) if taint[j as usize]);
                if t == f || !pixel || Self::alike_at(&alike, c, d) {
                    continue;
                }
                taken[d] = true;
                grew = true;
                let stop = ipdom.get(d).copied().unwrap_or(usize::MAX);
                let mut region = Vec::new();
                let mut stack = vec![t, f];
                while let Some(b) = stack.pop() {
                    if b == stop || b >= n || inside[b] == d {
                        continue;
                    }
                    inside[b] = d;
                    split[b] = true;
                    region.push(b);
                    stack.extend(successors(self.blocks[b].term).iter().copied());
                }
                if stop < n {
                    for &p in &self.blocks[stop].phis {
                        if let Op::Phi(inc) = &self.insts[p as usize].op
                            && inc.iter().any(|x| x.0 != inc[0].0)
                        {
                            taint[p as usize] = true;
                        }
                    }
                }
                for &b in &region {
                    for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                        for &u in &users[i as usize] {
                            let at = home[u as usize];
                            if at < n && inside[at] != d {
                                let phi = matches!(self.insts[u as usize].op, Op::Phi(_));
                                taint[if phi { u } else { i } as usize] = true;
                            }
                        }
                    }
                }
                // (and a branch past the join on a value made before it)
                for e in (0..n).filter(|&e| reached[e] && inside[e] != d) {
                    if let Some(Term::CondBr(V::Inst(j), ..)) = self.blocks[e].term
                        && home[j as usize] < n
                        && inside[home[j as usize]] == d
                    {
                        taint[j as usize] = true;
                    }
                }
            }
            if !grew {
                break;
            }
        }
        (split, taint)
    }

    /// The DXIL resource kind of view handle `view`, when it is an annotated handle.
    fn view_kind(&self, view: V) -> Option<u64> {
        let V::Inst(h) = view else { return None };
        let Op::Call(f, args) = &self.insts[h as usize].op else {
            return None;
        };
        if self.funcs[*f as usize].name != "dx.op.annotateHandle" {
            return None;
        }
        let V::Const(p) = *args.get(2)? else {
            return None;
        };
        let Const::Aggregate(fields) = &self.consts[p as usize].1 else {
            return None;
        };
        match self.consts[*fields.first()? as usize].1 {
            Const::Int(k) => Some(k as u64 & 0xff),
            _ => None,
        }
    }

    /// The reads without a level in the split blocks.
    fn split_reads(&self, reached: &[bool], split: &[bool]) -> Vec<Read> {
        let mut reads = Vec::new();
        for block in (0..self.blocks.len()).filter(|&b| reached[b] && split[b]) {
            for &id in &self.blocks[block].body {
                let Op::Call(f, args) = &self.insts[id as usize].op else {
                    continue;
                };
                let code = args.first().and_then(|&a| self.int_k(a)).map(|k| k.1);
                let name = self.funcs[*f as usize].name.as_str();
                let (code, is, len) = match code {
                    Some(code @ SAMPLE) => (code, "dx.op.sample.f32", 11),
                    Some(code @ SAMPLE_BIAS) => (code, "dx.op.sampleBias.f32", 12),
                    _ => continue,
                };
                if name == is && args.len() == len {
                    reads.push(Read { block, id, code });
                }
            }
        }
        reads
    }

    /// Whether `v`'s value can differ between the pixels of a quad.
    fn differs(a: &Above, v: V) -> bool {
        matches!(v, V::Inst(i) if a.pixels[i as usize])
    }

    /// Whether `v` is there at the end of block `at`.
    fn there(a: &Above, at: usize, v: V) -> bool {
        match v {
            V::Inst(i) => a
                .home
                .get(i as usize)
                .is_some_and(|&home| home != usize::MAX && dominates(&a.tree.idom, home, at)),
            _ => true,
        }
    }

    fn is_float_value(&self, v: V) -> bool {
        self.types[self.type_of(v).0 as usize] == TypeDef::Float
    }

    /// Whether `v` is one a change can be of: a float or the bits of one.
    fn has_change(&self, v: V) -> bool {
        self.is_float_value(v) || matches!(self.types[self.type_of(v).0 as usize], TypeDef::Int(32))
    }

    /// The changes of `x` across and down the quad, at the end of block `at`, which the quad runs
    /// whole: its second and its third pixel's less its first's, as a read that names no level has
    /// them. Read pixel by pixel: a derivative there (`DerivCoarse`) is the same number, but the
    /// card's compiler is free to work it out where it is used, behind the branch, where it is zero
    /// again (RTX 4070).
    fn taken_at(&mut self, a: &mut Above, at: usize, x: V) -> [V; 2] {
        if let Some(&taken) = a.taken.get(&(at, x)) {
            return taken;
        }
        let (float, value) = (self.float(), self.as_float(at, x));
        let [first, across, down] = [0, 1, 2].map(|lane| {
            let lane = self.i32(lane);
            self.emit_dx_op(
                at,
                "quadReadLaneAt.f32",
                Attr::NoUnwind,
                float,
                QUAD_READ,
                &[value, lane],
            )
        });
        let taken = [across, down].map(|x| self.bin(at, Bin::Sub, x, first));
        a.taken.insert((at, x), taken);
        taken
    }

    /// `v`, a float or the bits of one, as a float.
    fn as_float(&mut self, block: usize, v: V) -> V {
        let (ty, float) = (self.type_of(v), self.float());
        match self.types[ty.0 as usize] {
            TypeDef::Int(32) => self.cast(block, Cast::Bitcast, v, float),
            _ => v,
        }
    }

    /// The change of `v` (a float or the bits of one) at the end of block `here`,
    /// where `v` is there, from changes taken at the end of block `at`. None once the read has cost
    /// [`MOST_MADE`] instructions.
    fn change_of(&mut self, a: &mut Above, at: usize, here: usize, v: V) -> Option<Change> {
        let none = Change {
            by: [self.f32(0); 2],
            known: false,
        };
        let V::Inst(i) = v else { return Some(none) };
        if !Self::differs(a, v) {
            return Some(none);
        }
        // (steps at a block's end are none of a read's in it)
        let place = here + if a.ends { self.blocks.len() } else { 0 };
        let made = a
            .steps
            .get(&(place, at, v))
            .or_else(|| a.joined.get(&(at, v)));
        if let Some(&made) = made {
            return Some(made);
        }
        if self.insts.len() > a.from + MOST_MADE {
            return None;
        }
        let made = if Self::there(a, at, v) && !self.follows(a, i) {
            Change {
                by: self.taken_at(a, at, v),
                known: true,
            }
        } else {
            self.change_by_steps(a, at, here, i, none)?
        };
        a.steps.insert((place, at, v), made);
        Some(made)
    }

    /// Whether the change of the value `i` is asked of what it is made of where its own is there to
    /// take: a step by terms and factors alike in the quad, from a change other coordinates may
    /// come from too, so that less is kept from above.
    fn follows(&self, a: &Above, i: u32) -> bool {
        let differ = |of: &[V]| of.iter().filter(|&&v| Self::differs(a, v)).count();
        match &self.insts[i as usize].op {
            Op::Cast(Cast::Bitcast, x) => self.has_change(*x),
            &Op::Bin(Bin::Add | Bin::Sub | Bin::Mul, x, y) => {
                self.is_float_value(x) && differ(&[x, y]) == 1
            }
            &Op::Bin(Bin::SDiv, x, y) => self.is_float_value(x) && differ(&[y]) == 0,
            Op::Call(f, args) => self.is_fmad(*f, args) && differ(&args[1..4]) == 1,
            _ => false,
        }
    }

    /// [`Self::change_of`] of the value `i` from the changes of what it is made of, `none` where
    /// they do not say it.
    fn change_by_steps(
        &mut self,
        a: &mut Above,
        at: usize,
        here: usize,
        i: u32,
        none: Change,
    ) -> Option<Change> {
        let v = V::Inst(i);
        let made = match self.insts[i as usize].op.clone() {
            Op::Cast(Cast::Bitcast, x) if self.has_change(x) => {
                self.change_of(a, at, here, x)?
            }
            Op::Bin(op @ (Bin::Add | Bin::Sub), x, y) if self.is_float_value(x) => {
                let (x, y) = (
                    self.change_of(a, at, here, x)?,
                    self.change_of(a, at, here, y)?,
                );
                self.steps_of(x, y, |m, x, y| m.step(here, op, x, y))
            }
            Op::Bin(Bin::Mul, x, y) if self.is_float_value(x) => self.product(a, at, here, x, y)?,
            Op::Bin(Bin::SDiv, x, y) if self.is_float_value(x) => {
                // (x' - v y') / y
                let (x, by) = (
                    self.change_of(a, at, here, x)?,
                    self.change_of(a, at, here, y)?,
                );
                let [v, y] = [v, y].map(|v| self.as_float(here, v));
                self.steps_of(x, by, |m, x, by| {
                    let by = m.step(here, Bin::Mul, by, v);
                    let less = m.step(here, Bin::Sub, x, by);
                    m.step(here, Bin::SDiv, less, y)
                })
            }
            Op::Select(c, x, y) => self.picked(a, at, here, c, x, y)?,
            Op::Phi(incoming) => {
                // (a loop's value comes from itself: its change is there before it is known)
                let (block, float) = (a.home[i as usize], self.float());
                let by = [0, 1].map(|_| self.phi(block, float));
                a.joined.insert((at, v), Change { by, known: false });
                let mut ways = [Vec::new(), Vec::new()];
                let mut known = false;
                let within = std::mem::replace(&mut a.ends, true);
                for (x, from) in incoming {
                    // (a loop of one block: what is made at its end would come before the read)
                    if from == a.read {
                        return None;
                    }
                    let x = self.change_of(a, at, from, x)?;
                    known |= x.known;
                    for (way, ways) in ways.iter_mut().enumerate() {
                        ways.push((x.by[way], from));
                    }
                }
                a.ends = within;
                for (by, ways) in by.into_iter().zip(ways) {
                    self.set_phi(by, ways);
                }
                let made = Change { by, known };
                a.joined.insert((at, v), made);
                made
            }
            Op::Call(f, args) if self.is_fmad(f, &args) => {
                let product = self.product(a, at, here, args[1], args[2])?;
                let term = self.change_of(a, at, here, args[3])?;
                self.steps_of(product, term, |m, x, y| m.step(here, Bin::Add, x, y))
            }
            Op::Call(f, args) if self.funcs[f as usize].name == "dx.op.unary.f32" => {
                let x = self.change_of(a, at, here, args[1])?;
                match self.int_k(args[0]).map(|k| k.1) {
                    Some(FRC) => x,
                    Some(FABS) => {
                        let zero = self.f32(0);
                        let below = self.cmp(here, pred::OLT, args[1], zero);
                        self.steps_of(x, none, |m, x, zero| {
                            let less = m.step(here, Bin::Sub, zero, x);
                            m.pick(here, below, less, x)
                        })
                    }
                    Some(SATURATE) => {
                        // (between the limits its value is the one it had)
                        let within = self.cmp(here, pred::OEQ, v, args[1]);
                        self.steps_of(x, none, |m, x, zero| m.pick(here, within, x, zero))
                    }
                    _ => none,
                }
            }
            Op::Call(f, args) if self.funcs[f as usize].name == "dx.op.binary.f32" => {
                match self.int_k(args[0]).map(|k| k.1) {
                    Some(FMAX | FMIN) => {
                        let first = self.cmp(here, pred::OEQ, v, args[1]);
                        self.picked(a, at, here, first, args[1], args[2])?
                    }
                    _ => none,
                }
            }
            _ => none,
        };
        Some(made)
    }

    fn is_fmad(&self, f: u32, args: &[V]) -> bool {
        self.funcs[f as usize].name == "dx.op.tertiary.f32"
            && self.int_k(args[0]).map(|k| k.1) == Some(FMAD)
    }

    /// `op` across and down on two changes.
    fn steps_of(
        &mut self,
        x: Change,
        y: Change,
        mut op: impl FnMut(&mut Self, V, V) -> V,
    ) -> Change {
        Change {
            by: [0, 1].map(|way| op(self, x.by[way], y.by[way])),
            known: x.known || y.known,
        }
    }

    /// The change of `x y`: `x' y + y' x`.
    fn product(&mut self, a: &mut Above, at: usize, here: usize, x: V, y: V) -> Option<Change> {
        let changes = [
            self.change_of(a, at, here, x)?,
            self.change_of(a, at, here, y)?,
        ];
        let [x, y] = [x, y].map(|v| self.as_float(here, v));
        Some(self.steps_of(changes[0], changes[1], |m, dx, dy| {
            let (dx, dy) = (m.step(here, Bin::Mul, dx, y), m.step(here, Bin::Mul, dy, x));
            m.step(here, Bin::Add, dx, dy)
        }))
    }

    /// The change of the way `c` picks, `x` where it holds.
    fn picked(
        &mut self,
        a: &mut Above,
        at: usize,
        here: usize,
        c: V,
        x: V,
        y: V,
    ) -> Option<Change> {
        let (x, y) = (
            self.change_of(a, at, here, x)?,
            self.change_of(a, at, here, y)?,
        );
        Some(self.steps_of(x, y, |m, x, y| m.pick(here, c, x, y)))
    }

    fn pick(&mut self, block: usize, c: V, x: V, y: V) -> V {
        if x == y {
            x
        } else {
            self.select(block, c, x, y)
        }
    }

    /// `op` of two changes, or of one and a factor: nothing to do for a change that is none.
    fn step(&mut self, block: usize, op: Bin, x: V, y: V) -> V {
        let none = self.f32(0);
        match op {
            Bin::Add if x == none => y,
            Bin::Add | Bin::Sub if y == none => x,
            Bin::Mul | Bin::SDiv if x == none => none,
            _ => self.bin(block, op, x, y),
        }
    }

    /// `changes` of `coordinates` as they are used at the end of block `here`: the card's own where
    /// it has any, which is where the whole quad is there; so nothing moves there.
    fn card_first(&mut self, here: usize, coordinates: &[V], changes: &mut [Change]) {
        let (float, zero) = (self.float(), self.f32(0));
        let card: Vec<[V; 2]> = coordinates
            .iter()
            .map(|&v| {
                COARSE.map(|code| {
                    self.emit_dx_op(here, "unary.f32", Attr::ReadNone, float, code, &[v])
                })
            })
            .collect();
        let mut any = None;
        for &x in card.iter().flatten() {
            let some = self.cmp(here, pred::UNE, x, zero);
            any = Some(match any {
                Some(any) => self.bin(here, Bin::Or, any, some),
                None => some,
            });
        }
        let any = any.expect("a read has a coordinate");
        for (change, card) in changes.iter_mut().zip(card) {
            change.by = [0, 1].map(|way| self.select(here, any, card[way], change.by[way]));
        }
    }

    /// The rewrite of the module's notes; how many reads changed.
    pub(crate) fn layer_gradients(&mut self) -> usize {
        if self.blocks.is_empty() {
            return 0;
        }
        let reached = self.reached();
        // (Most programs have no such read at all.)
        if self.split_reads(&reached, &reached).is_empty() {
            return 0;
        }
        let tree = self.dominator_tree();
        let (split, pixels) = self.split_quad_blocks(&reached, &tree);
        let reads = self.split_reads(&reached, &split);
        if reads.is_empty() {
            return 0;
        }
        let mark = self.mark();
        let changed = self.rewrite_reads(&reads, &reached, &split, tree, pixels);
        if changed == 0 || self.well_formed().is_err() {
            self.return_to(mark);
            return 0;
        }
        // (a function declared and not called is refused: a read's of before, or one of a read
        // that stayed)
        self.drop_unused_functions();
        changed
    }

    fn rewrite_reads(
        &mut self,
        reads: &[Read],
        reached: &[bool],
        split: &[bool],
        tree: Tree,
        pixels: Vec<bool>,
    ) -> usize {
        let mut home = vec![usize::MAX; self.insts.len()];
        for (b, block) in self.blocks.iter().enumerate().filter(|(b, _)| reached[*b]) {
            for &i in block.phis.iter().chain(&block.body) {
                home[i as usize] = b;
            }
        }
        let mut a = Above {
            tree,
            home,
            pixels,
            taken: HashMap::new(),
            steps: HashMap::new(),
            joined: HashMap::new(),
            read: 0,
            from: 0,
            ends: false,
        };
        let mut changed = 0;
        for read in reads {
            // The nearest block above that every pixel of the read's quad runs.
            let mut at = read.block;
            while split[at] && at != 0 {
                at = a.tree.idom[at];
            }
            if split[at] {
                continue;
            }
            (a.read, a.from, a.ends) = (read.block, self.insts.len(), false);
            let marks: Vec<_> = self
                .blocks
                .iter()
                .map(|b| (b.phis.len(), b.body.len()))
                .collect();
            let done = self.read_by_gradients(&mut a, read, at);
            if done {
                changed += 1;
                continue;
            }
            // (what was made for it goes)
            for (block, (phis, body)) in self.blocks.iter_mut().zip(marks) {
                block.phis.truncate(phis);
                block.body.truncate(body);
            }
            self.insts.truncate(a.from);
            let before = |v: &V| !matches!(v, V::Inst(i) if *i as usize >= a.from);
            a.taken.retain(|_, v| v.iter().all(before));
            a.steps.retain(|_, v| v.by.iter().all(before));
            a.joined.retain(|_, v| v.by.iter().all(before));
        }
        changed
    }

    /// Makes the read one by gradients, its changes from the end of block `at`; whether it could.
    fn read_by_gradients(&mut self, a: &mut Above, read: &Read, at: usize) -> bool {
        let Op::Call(_, args) = &self.insts[read.id as usize].op else {
            unreachable!("a read is a call")
        };
        let args = args.clone();
        let Some(width) = self.view_kind(args[VIEW]).and_then(gradient_width) else {
            return false;
        };
        let here = read.block;
        let coordinates = &args[COORDINATES..COORDINATES + width];
        // (made at the end of the read's block, then put right before it)
        let start = self.blocks[here].body.len();
        let mut changes = Vec::with_capacity(3);
        for &v in coordinates {
            let Some(change) = self.change_of(a, at, here, v) else {
                return false;
            };
            changes.push(change);
        }
        if !changes.iter().any(|x| x.known) {
            return false;
        }
        self.card_first(here, coordinates, &mut changes);
        let float = self.float();
        let mut by: Vec<[V; 2]> = changes.iter().map(|x| x.by).collect();
        if read.code == SAMPLE_BIAS && args[BIAS] != self.f32(0) {
            let bias = self.emit_dx_op(
                here,
                "unary.f32",
                Attr::ReadNone,
                float,
                EXP2,
                &[args[BIAS]],
            );
            for v in by.iter_mut().flatten() {
                *v = self.step(here, Bin::Mul, *v, bias);
            }
        }
        let undef = self.undef(float);
        by.resize(3, [undef; 2]);
        let mut with = args[VIEW..BIAS].to_vec();
        with.extend(
            [0, 1]
                .into_iter()
                .flat_map(|way| by.iter().map(move |v| v[way])),
        );
        with.push(args[args.len() - 1]);
        let texel = self.insts[read.id as usize].ty;
        let made = self.emit_dx_op(here, "sampleGrad.f32", Attr::ReadOnly, texel, SAMPLE_GRAD, &with);
        // The read keeps its place and its number, which the uses of its components name.
        let V::Inst(made) = made else {
            unreachable!("a call is an instruction")
        };
        let body = &mut self.blocks[here].body;
        let mut steps = body.split_off(start);
        steps.pop();
        let place = body
            .iter()
            .position(|&i| i == read.id)
            .expect("the read is in its block");
        body.splice(place..place, steps);
        self.insts[read.id as usize].op = self.insts[made as usize].op.clone();
        true
    }
}

#[cfg(test)]
mod tests;
