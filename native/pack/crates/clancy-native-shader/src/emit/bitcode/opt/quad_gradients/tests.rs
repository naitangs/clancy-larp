//! Reads behind a branch, in programs written by hand.
use super::*;
use crate::emit::TEST_LAYER_GRADIENTS;
use crate::emit::shader::Shader;

/// A pixel program under construction: four inputs of its pixel, a view, a sampler.
struct Made {
    s: Shader,
    input: [V; 4],
    view: V,
    sampler: V,
}

impl Made {
    fn new(kind: u32) -> Self {
        let mut s = Shader::new(true);
        let (float, entry) = (s.t.f32, s.entry);
        let (zero, undef) = (s.m.i32(0), s.m.undef(s.t.i32));
        let input = [0u8, 1, 2, 3].map(|c| {
            let column = s.m.i8(c);
            s.op(
                entry,
                "loadInput.f32",
                Attr::ReadNone,
                float,
                4,
                &[zero, zero, column, undef],
            )
        });
        let view = s.heap_handle(entry, zero, false, false, (kind, 1033));
        let sampler = s.sampler_handle(entry, 0);
        Self {
            s,
            input,
            view,
            sampler,
        }
    }

    /// A read at `at` in `block`, with a bias or without; its first component joins `sum`.
    fn read(&mut self, block: usize, view: V, at: &[V], bias: Option<V>, sum: &mut V) -> V {
        let s = &mut self.s;
        let (zero, undef_i, undef) = (s.m.i32(0), s.m.undef(s.t.i32), s.m.undef(s.t.f32));
        let mut args = vec![view, self.sampler];
        args.extend((0..4).map(|k| at.get(k).copied().unwrap_or(undef)));
        args.extend([zero, zero, undef_i]);
        args.extend(bias);
        args.push(undef);
        let (name, code) = if bias.is_some() {
            ("sampleBias.f32", 61)
        } else {
            ("sample.f32", 60)
        };
        let read = s.op(block, name, Attr::ReadOnly, s.t.res_ret, code, &args);
        let texel = s.m.extract(block, read, 0);
        *sum = s.m.bin(block, Bin::Add, *sum, texel);
        read
    }

    /// From `above`, a branch on `test`: the block behind it, and where both ways meet.
    fn branch(&mut self, above: usize, test: V) -> (usize, usize) {
        let (arm, next) = (self.s.m.new_block(), self.s.m.new_block());
        self.s.m.terminate(above, Term::CondBr(test, arm, next));
        (arm, next)
    }

    fn over(&mut self, block: usize, v: V, limit: f32) -> V {
        let limit = self.s.m.f32(limit.to_bits());
        self.s.m.cmp(block, pred::OGT, v, limit)
    }

    /// The value of `inside` past the branch of `above` to `arm`, `before` where it is not taken.
    fn joined(&mut self, next: usize, above: usize, before: V, arm: usize, inside: V) -> V {
        let float = self.s.t.f32;
        let joined = self.s.m.phi(next, float);
        self.s
            .m
            .set_phi(joined, vec![(before, above), (inside, arm)]);
        joined
    }

    fn end(&mut self, block: usize, out: V) {
        let s = &mut self.s;
        let place = [s.m.i32(0), s.m.i32(0), s.m.i8(0)];
        s.op(
            block,
            "storeOutput.f32",
            Attr::NoUnwind,
            s.t.void,
            5,
            &[place[0], place[1], place[2], out],
        );
        s.m.terminate(block, Term::Ret);
        assert_eq!(s.m.well_formed(), Ok(()));
    }

    fn is_undef(&self, v: V) -> bool {
        matches!(v, V::Const(c) if matches!(self.s.m.consts[c as usize].1, Const::Undef))
    }

    fn call(&self, v: V) -> (&str, &[V]) {
        let V::Inst(i) = v else { return ("", &[]) };
        match &self.s.m.insts[i as usize].op {
            Op::Call(f, args) => (self.s.m.funcs[*f as usize].name.as_str(), args),
            _ => ("", &[]),
        }
    }

    fn block_of(&self, v: V) -> Option<usize> {
        let V::Inst(i) = v else { return None };
        self.s
            .m
            .blocks
            .iter()
            .position(|b| b.phis.contains(&i) || b.body.contains(&i))
    }

    fn op(&self, v: V) -> Op {
        let V::Inst(i) = v else { panic!("{v:?}") };
        self.s.m.insts[i as usize].op.clone()
    }

    /// The changes made for a read across (`way` 0) or down (1), one per coordinate, each behind
    /// the card's own of that coordinate wherever the card has any.
    fn gradients(&self, read: V, way: usize, width: usize) -> Vec<V> {
        let (name, args) = self.call(read);
        assert_eq!((name, args.len()), ("dx.op.sampleGrad.f32", 17));
        let undef = &args[10 + 3 * way + width..13 + 3 * way];
        assert!(undef.iter().all(|&v| self.is_undef(v)));
        let block = self.block_of(read);
        let made = (0..width).map(|k| {
            let mut gradient = args[10 + 3 * way + k];
            // (a bias multiplies them)
            if let Op::Bin(Bin::Mul, own, by) = self.op(gradient)
                && self.call(by).0 == "dx.op.unary.f32"
            {
                gradient = own;
            }
            let Op::Select(any, card, made) = self.op(gradient) else {
                panic!("no choice")
            };
            let (name, of) = self.call(card);
            assert_eq!((name, of[1]), ("dx.op.unary.f32", args[COORDINATES + k]));
            let code = self.s.m.int_k(of[0]).map(|k| k.1);
            assert_eq!(code, Some(u64::from(COARSE[way])));
            let (mut asked, mut left) = (Vec::new(), vec![any]);
            while let Some(v) = left.pop() {
                match self.op(v) {
                    Op::Bin(Bin::Or, a, b) => left.extend([a, b]),
                    Op::Cmp(pred::UNE, a, b) if self.s.m.float_k(b) == Some(0.0) => {
                        asked.push(a)
                    }
                    other => panic!("{other:?}"),
                }
            }
            assert_eq!((asked.len(), asked.contains(&card)), (2 * width, true));
            assert!(
                [card, args[10 + 3 * way + k]]
                    .iter()
                    .all(|&v| self.block_of(v) == block)
            );
            made
        });
        made.collect()
    }

    /// `v` is the change across (`way` 0) or down of a value; the value and its block.
    fn change(&self, v: V, way: usize) -> (V, Option<usize>) {
        let V::Inst(i) = v else { panic!("{v:?}") };
        let Op::Bin(Bin::Sub, there, first) = self.s.m.insts[i as usize].op else {
            panic!("no change: {:?}", self.s.m.insts[i as usize].op)
        };
        let [(of, lane), (same, zero)] = [there, first].map(|v| {
            let (name, args) = self.call(v);
            assert_eq!(name, "dx.op.quadReadLaneAt.f32");
            (args[1], self.s.m.int_k(args[2]).map(|k| k.1))
        });
        assert_eq!((of, lane, zero), (same, Some(way as u64 + 1), Some(0)));
        (of, self.block_of(v))
    }
}

/// Two pairs of coordinates that join above four layers, each behind a branch its pixel's own
/// weight decides, each reading at the pair a pixel's own test picks and at a multiple of it.
#[test]
fn layers_read_with_changes_made_where_their_coordinates_join() {
    let mut p = Made::new(2);
    let entry = p.s.entry;
    let [x, y, z, w] = p.input;
    let test = p.over(entry, z, 0.5);
    let (left, right, join) = (p.s.m.new_block(), p.s.m.new_block(), p.s.m.new_block());
    p.s.m.terminate(entry, Term::CondBr(test, left, right));
    let arms = [left, right].map(|b| {
        let by = p.s.m.f32(if b == left { 0.25f32 } else { 0.75 }.to_bits());
        let made = [x, y].map(|v| p.s.m.bin(b, Bin::Mul, v, by));
        p.s.m.terminate(b, Term::Br(join));
        made
    });
    let float = p.s.t.f32;
    let pair = [0, 1].map(|k| {
        let phi = p.s.m.phi(join, float);
        p.s.m
            .set_phi(phi, vec![(arms[0][k], left), (arms[1][k], right)]);
        phi
    });
    let (three, mut sum, mut at) = (p.s.m.f32(3.0f32.to_bits()), p.s.m.f32(0), join);
    let mut reads = Vec::new();
    for k in 0..4 {
        let has = p.over(at, p.input[k], 0.25);
        let (arm, next) = p.branch(at, has);
        let first = p.over(arm, w, 0.5);
        let picked = [(pair[0], x), (pair[1], y)].map(|(a, b)| p.s.m.select(arm, first, a, b));
        let mut inside = sum;
        let own = p.read(arm, p.view, &picked, None, &mut inside);
        let tiled = picked.map(|v| p.s.m.bin(arm, Bin::Mul, v, three));
        let far = p.read(arm, p.view, &tiled, None, &mut inside);
        p.s.m.terminate(arm, Term::Br(next));
        sum = p.joined(next, at, sum, arm, inside);
        reads.push((arm, at, own, far));
        at = next;
    }
    p.end(at, sum);
    assert_eq!(p.s.m.layer_gradients(), 8);
    assert_eq!(p.s.m.well_formed(), Ok(()));
    for (arm, above, own, far) in reads {
        assert_eq!((p.block_of(own), p.block_of(far)), (Some(arm), Some(arm)));
        for way in 0..2 {
            let changes = p.gradients(own, way, 2);
            for (k, &v) in changes.iter().enumerate() {
                // Of both, taken where the branch is decided, picked as the coordinates are.
                let Op::Select(_, a, b) = p.op(v) else {
                    panic!("no pick")
                };
                for (change, of) in [(a, pair[k]), (b, [x, y][k])] {
                    assert_eq!(p.change(change, way), (of, Some(above)));
                }
            }
            // The multiple's are the same ones, multiplied beside the read.
            for (v, near) in p.gradients(far, way, 2).into_iter().zip(changes) {
                let Op::Bin(Bin::Mul, change, by) = p.op(v) else {
                    panic!("no step")
                };
                assert_eq!((change, by, p.block_of(v)), (near, three, Some(arm)));
            }
        }
    }
    assert_eq!(p.s.m.layer_gradients(), 0, "a second time");
}

/// Every step from coordinates above to one behind the branch, and what is not a step.
#[test]
fn changes_follow_the_steps_that_made_the_coordinate() {
    let mut p = Made::new(2);
    let entry = p.s.entry;
    let [x, y, z, w] = p.input;
    let has = p.over(entry, z, 0.5);
    let (arm, next) = p.branch(entry, has);
    // (alike in the quad: the texture's first level read at a place of its own)
    let (zero, half, two) = (
        p.s.m.f32(0),
        p.s.m.f32(0.5f32.to_bits()),
        p.s.m.f32(2.0f32.to_bits()),
    );
    let mut sum = zero;
    let (undef, none, whole) = (p.s.m.undef(p.s.t.f32), p.s.m.undef(p.s.t.i32), p.s.m.i32(0));
    let place = [
        p.view, p.sampler, half, half, undef, undef, whole, whole, none, zero,
    ];
    let texel = p.s.op(
        arm,
        "sampleLevel.f32",
        Attr::ReadOnly,
        p.s.t.res_ret,
        62,
        &place,
    );
    let by = p.s.m.extract(arm, texel, 1);
    let alike = p.over(arm, by, 0.5);
    let step = |p: &mut Made, op, a, b| p.s.m.bin(arm, op, a, b);
    let scaled = step(&mut p, Bin::Mul, by, x);
    let moved = step(&mut p, Bin::Sub, scaled, y);
    let shared = step(&mut p, Bin::SDiv, y, by);
    let code = p.s.m.i32(46);
    let mad = p.s.op(
        arm,
        "tertiary.f32",
        Attr::ReadNone,
        p.s.t.f32,
        46,
        &[x, by, shared],
    );
    assert_eq!(p.call(mad).1[0], code);
    let picked = p.s.m.select(arm, alike, x, half);
    let bent = step(&mut p, Bin::Mul, x, y);
    let first = p.read(arm, p.view, &[moved, mad], None, &mut sum);
    let second = p.read(arm, p.view, &[picked, bent], None, &mut sum);
    let third = p.read(arm, p.view, &[x, half], Some(two), &mut sum);
    p.s.m.terminate(arm, Term::Br(next));
    let out = p.joined(next, entry, zero, arm, sum);
    let _ = w;
    p.end(next, out);
    assert_eq!(p.s.m.layer_gradients(), 3);
    assert_eq!(p.s.m.well_formed(), Ok(()));
    for way in 0..2 {
        let of = |v: V| {
            let (of, block) = p.change(v, way);
            assert_eq!(block, Some(entry));
            of
        };
        let both = |v: V, op: Bin| match p.op(v) {
            Op::Bin(is, a, b) if is == op => (a, b),
            other => panic!("{other:?}"),
        };
        // x by - y, and x by + y / by
        let g = p.gradients(first, way, 2);
        let (a, b) = both(g[0], Bin::Sub);
        let (a, k) = both(a, Bin::Mul);
        assert_eq!((of(a), k, of(b)), (x, by, y));
        let (a, b) = both(g[1], Bin::Add);
        let ((a, k), (b, l)) = (both(a, Bin::Mul), both(b, Bin::SDiv));
        assert_eq!((of(a), k, of(b), l), (x, by, y, by));
        // x or what does not change, by a test; x y
        let g = p.gradients(second, way, 2);
        let Op::Select(c, a, b) = p.op(g[0]) else {
            panic!("no pick")
        };
        assert_eq!((c, of(a), b), (alike, x, zero));
        let (a, b) = both(g[1], Bin::Add);
        let ((a, k), (b, l)) = (both(a, Bin::Mul), both(b, Bin::Mul));
        assert_eq!((of(a), k, of(b), l), (x, y, y, x));
        // x, twice as far apart for each level of the bias
        let g = p.gradients(third, way, 2);
        assert_eq!((of(g[0]), g[1]), (x, zero));
    }
    let (_, args) = p.call(third);
    for &v in args[10..12].iter().chain(&args[13..15]) {
        let Op::Bin(Bin::Mul, _, by) = p.op(v) else {
            panic!("no bias")
        };
        assert_eq!(
            (p.s.m.int_k(p.call(by).1[0]).map(|k| k.1), p.call(by).1[1]),
            (Some(21), two)
        );
    }
}

#[test]
fn every_other_read_keeps_the_level_it_takes_itself() {
    for what in [
        "every pixel",
        "the wave",
        "the quad",
        "a loop",
        "memory",
        "a view of no known shape",
    ] {
        let mut p = Made::new(2);
        let entry = p.s.entry;
        let [x, y, z, w] = p.input;
        let (zero, half) = (p.s.m.f32(0), p.s.m.f32(0.5f32.to_bits()));
        let mut sum = zero;
        let own = p.over(entry, z, 0.5);
        let test = match what {
            "the wave" => {
                p.s.op(entry, "waveAnyTrue", Attr::NoUnwind, p.s.t.i1, 113, &[own])
            }
            "the quad" => {
                let mut quad = zero;
                for lane in 0..4 {
                    let lane = p.s.m.i32(lane);
                    let z = p.s.op(
                        entry,
                        "quadReadLaneAt.f32",
                        Attr::NoUnwind,
                        p.s.t.f32,
                        122,
                        &[z, lane],
                    );
                    quad = p.s.m.bin(entry, Bin::Add, quad, z);
                }
                p.over(entry, quad, 0.5)
            }
            _ => own,
        };
        if what == "every pixel" {
            p.read(entry, p.view, &[x, y], None, &mut sum);
            p.end(entry, sum);
        } else {
            let (arm, next) = p.branch(entry, test);
            let unknown = p.s.m.undef(p.s.t.handle);
            let mut from = arm;
            match what {
                "a loop" => {
                    from = p.s.m.new_block();
                    p.s.m.terminate(arm, Term::Br(from));
                    let at = p.s.m.phi(from, p.s.t.f32);
                    let on = p.s.m.bin(from, Bin::Mul, at, half);
                    p.s.m.set_phi(at, vec![(x, arm), (on, from)]);
                    let all = p.s.m.phi(from, p.s.t.f32);
                    let mut inside = all;
                    p.read(from, p.view, &[at, y], None, &mut inside);
                    p.s.m.set_phi(all, vec![(zero, arm), (inside, from)]);
                    let more = p.s.m.cmp(from, pred::OGT, on, w);
                    p.s.m.terminate(from, Term::CondBr(more, from, next));
                    sum = inside;
                }
                "memory" => {
                    let (undef, none, whole) =
                        (p.s.m.undef(p.s.t.f32), p.s.m.undef(p.s.t.i32), p.s.m.i32(0));
                    let place = [
                        p.view, p.sampler, x, y, undef, undef, whole, whole, none, zero,
                    ];
                    let texel = p.s.op(
                        arm,
                        "sampleLevel.f32",
                        Attr::ReadOnly,
                        p.s.t.res_ret,
                        62,
                        &place,
                    );
                    let bent = p.s.m.extract(arm, texel, 0);
                    p.read(arm, p.view, &[bent, half], None, &mut sum);
                }
                "a view of no known shape" => {
                    p.read(arm, unknown, &[x, y], None, &mut sum);
                }
                _ => {
                    p.read(arm, p.view, &[x, y], None, &mut sum);
                }
            }
            if from == arm {
                p.s.m.terminate(arm, Term::Br(next));
            }
            let out = p.joined(next, entry, zero, from, sum);
            p.end(next, out);
        }
        let before = written(&p);
        assert_eq!(p.s.m.layer_gradients(), 0, "{what}");
        assert!(written(&p) == before, "{what}");
    }
}

/// The program as it is written: what is declared counts too.
fn written(p: &Made) -> Vec<u8> {
    p.s.m.write()
}

/// Pixels are killed and the lanes of a quad without a live one leave; the others go on together, and read outside any other branch.
#[test]
fn a_quad_that_goes_on_past_a_kill_is_whole() {
    let quad = |whole: bool| {
        let mut p = Made::new(2);
        let entry = p.s.entry;
        let [x, y, z, _] = p.input;
        let (i32t, i1t) = (p.s.t.i32, p.s.t.i1);
        // As the lowering asks it: this lane's live bit, no helper's, and those of the four lanes.
        let live = p.over(entry, z, 0.5);
        let helper = p.s.op(entry, "isHelperLane.i1", Attr::ReadOnly, i1t, 221, &[]);
        let yes = p.s.m.bool(true);
        let not_helper = p.s.m.bin(entry, Bin::Xor, helper, yes);
        let own = p.s.m.bin(entry, Bin::And, live, not_helper);
        let own = p.s.m.cast(entry, Cast::ZExt, own, i32t);
        let mut any = own;
        for lane in 0..if whole { 4 } else { 3 } {
            let lane = p.s.m.i32(lane);
            let read = p.s.op(entry, "quadReadLaneAt.i32", Attr::NoUnwind, i32t, 122, &[own, lane]);
            any = p.s.m.bin(entry, Bin::Or, any, read);
        }
        let none = p.s.m.i32(0);
        let goes_on = p.s.m.cmp(entry, pred::NE, any, none);
        let (on, out) = p.branch(entry, goes_on);
        p.s.m.terminate(out, Term::Ret);
        let mut sum = p.s.m.f32(0);
        p.read(on, p.view, &[x, y], None, &mut sum);
        p.end(on, sum);
        let before = written(&p);
        (p.s.m.layer_gradients(), written(&p) == before)
    };
    assert_eq!(quad(true), (0, true));
    // (Asked of three lanes the answer is not the quad's.)
    assert_eq!(quad(false), (1, false));
}

/// A read's texel at a level of its own, which no block above can have.
fn texel(p: &mut Made, block: usize, at: [V; 2]) -> V {
    let (undef, none) = (p.s.m.undef(p.s.t.f32), p.s.m.undef(p.s.t.i32));
    let (whole, zero) = (p.s.m.i32(0), p.s.m.f32(0));
    let place = [
        p.view, p.sampler, at[0], at[1], undef, undef, whole, whole, none, zero,
    ];
    let ret = p.s.t.res_ret;
    let read =
        p.s.op(block, "sampleLevel.f32", Attr::ReadOnly, ret, 62, &place);
    p.s.m.extract(block, read, 0)
}

/// A factor each pixel reads for itself: the changes are those above times its own where the
/// card has none, and the card's where it has some, which is where the quad is whole.
#[test]
fn a_factor_of_the_pixels_own_counts_where_the_card_has_no_changes() {
    let mut p = Made::new(2);
    let entry = p.s.entry;
    let [x, y, z, _] = p.input;
    let has = p.over(entry, z, 0.5);
    let (arm, next) = p.branch(entry, has);
    let by = texel(&mut p, arm, [x, y]);
    let u = p.s.m.bin(arm, Bin::Mul, x, by);
    let zero = p.s.m.f32(0);
    let mut sum = zero;
    let read = p.read(arm, p.view, &[u, y], None, &mut sum);
    p.s.m.terminate(arm, Term::Br(next));
    let out = p.joined(next, entry, zero, arm, sum);
    p.end(next, out);
    assert_eq!(p.s.m.layer_gradients(), 1);
    assert_eq!(p.s.m.well_formed(), Ok(()));
    for way in 0..2 {
        let g = p.gradients(read, way, 2);
        let Op::Bin(Bin::Mul, change, k) = p.op(g[0]) else {
            panic!("no step")
        };
        assert_eq!((p.change(change, way), k), ((x, Some(entry)), by));
        assert_eq!(p.change(g[1], way), (y, Some(entry)));
    }
}

/// A coordinate a loop moves by texels of its own: its change joins as it does.
#[test]
fn a_coordinate_a_loop_makes_changes_as_the_loop_goes() {
    let mut p = Made::new(2);
    let entry = p.s.entry;
    let [x, y, z, w] = p.input;
    let has = p.over(entry, z, 0.5);
    let (arm, next) = p.branch(entry, has);
    let (head, turn, out) = (p.s.m.new_block(), p.s.m.new_block(), p.s.m.new_block());
    p.s.m.terminate(arm, Term::Br(head));
    let float = p.s.t.f32;
    let u = p.s.m.phi(head, float);
    let on = p.s.m.cmp(head, pred::OGT, u, w);
    p.s.m.terminate(head, Term::CondBr(on, turn, out));
    let moved = texel(&mut p, turn, [u, y]);
    let moved = p.s.m.bin(turn, Bin::Sub, u, moved);
    p.s.m.set_phi(u, vec![(x, arm), (moved, turn)]);
    p.s.m.terminate(turn, Term::Br(head));
    let zero = p.s.m.f32(0);
    let mut sum = zero;
    let read = p.read(out, p.view, &[u, y], None, &mut sum);
    p.s.m.terminate(out, Term::Br(next));
    let all = p.joined(next, entry, zero, out, sum);
    p.end(next, all);
    assert_eq!(p.s.m.layer_gradients(), 1);
    assert_eq!(p.s.m.well_formed(), Ok(()));
    for way in 0..2 {
        let joined = p.gradients(read, way, 2)[0];
        assert_eq!(p.block_of(joined), Some(head));
        let Op::Phi(ways) = p.op(joined) else {
            panic!("no join")
        };
        // (a texel's own change is taken for none)
        assert_eq!(ways[1], (joined, turn));
        assert_eq!(
            (p.change(ways[0].0, way), ways[0].1),
            ((x, Some(entry)), arm)
        );
    }
}

/// A choice joined inside the branch: the changes join as it does.
#[test]
fn the_changes_of_a_choice_behind_the_branch_join_as_it_does() {
    let mut p = Made::new(7);
    let entry = p.s.entry;
    let [x, y, z, w] = p.input;
    let has = p.over(entry, z, 0.5);
    let (arm, next) = p.branch(entry, has);
    let test = p.over(arm, w, 0.5);
    let (a, b, join) = (p.s.m.new_block(), p.s.m.new_block(), p.s.m.new_block());
    p.s.m.terminate(arm, Term::CondBr(test, a, b));
    p.s.m.terminate(a, Term::Br(join));
    p.s.m.terminate(b, Term::Br(join));
    let float = p.s.t.f32;
    let u = p.s.m.phi(join, float);
    p.s.m.set_phi(u, vec![(y, b), (x, a)]);
    let zero = p.s.m.f32(0);
    let mut sum = zero;
    let read = p.read(join, p.view, &[u, y, w], None, &mut sum);
    p.s.m.terminate(join, Term::Br(next));
    let out = p.joined(next, entry, zero, join, sum);
    p.end(next, out);
    assert_eq!(p.s.m.layer_gradients(), 1);
    assert_eq!(p.s.m.well_formed(), Ok(()));
    for way in 0..2 {
        let g = p.gradients(read, way, 2);
        assert_eq!(p.block_of(g[0]), Some(join));
        let Op::Phi(ways) = p.op(g[0]) else {
            panic!("no join")
        };
        let of: Vec<_> = ways
            .iter()
            .map(|&(v, from)| (p.change(v, way), from))
            .collect();
        assert_eq!(of, [((y, Some(entry)), b), ((x, Some(entry)), a)]);
        assert_eq!(p.change(g[1], way).0, y);
    }
}

/// A value combined over its quad, by reads at the four lanes or by exchanges, is the
/// quad's own; three lanes, or two values, are not.
#[test]
fn quad_reductions_are_the_quads() {
    let Made { mut s, input, .. } = Made::new(2);
    let (i32t, entry) = (s.t.i32, s.entry);
    let x = s.m.cast(entry, Cast::FpToUi, input[0], i32t);
    let other = s.m.cast(entry, Cast::FpToUi, input[1], i32t);
    let lane = |s: &mut Shader, v: V, k: u32| {
        let k = s.m.i32(k);
        s.op(
            entry,
            "quadReadLaneAt.i32",
            Attr::NoUnwind,
            i32t,
            122,
            &[v, k],
        )
    };
    let swap = |s: &mut Shader, v: V, d: u8| {
        let d = s.m.i8(d);
        s.op(entry, "quadOp.i32", Attr::NoUnwind, i32t, 123, &[v, d])
    };
    // x | lane 0 | lane 1 | lane 2 | lane 3
    let mut all = x;
    for k in 0..4 {
        let r = lane(&mut s, x, k);
        all = s.m.bin(entry, Bin::Or, all, r);
    }
    // the same without lane 3, and with lane 3 of another value
    let mut three = x;
    for k in 0..3 {
        let r = lane(&mut s, x, k);
        three = s.m.bin(entry, Bin::Or, three, r);
    }
    let r = lane(&mut s, other, 3);
    let mixed = s.m.bin(entry, Bin::Or, three, r);
    // (x + across x) + its own across y
    let sx = swap(&mut s, x, 0);
    let y = s.m.bin(entry, Bin::Add, x, sx);
    let sy = swap(&mut s, y, 1);
    let pairs = s.m.bin(entry, Bin::Add, y, sy);
    // (x + across x) + its own across x again: still two lanes
    let sx2 = swap(&mut s, y, 0);
    let twice = s.m.bin(entry, Bin::Add, y, sx2);
    assert!(s.m.quad_reduction(all));
    assert!(s.m.quad_reduction(pairs));
    for not in [three, mixed, twice, y] {
        assert!(!s.m.quad_reduction(not));
    }
}

#[test]
fn gradient_widths_follow_the_view_kind() {
    assert_eq!(
        [1, 2, 3, 4, 5, 6, 7, 8, 9, 10].map(gradient_width),
        [
            Some(1),
            Some(2),
            None,
            Some(3),
            Some(3),
            Some(1),
            Some(2),
            None,
            Some(3),
            None
        ]
    );
}

/// A pixel program of the console's, written by hand: a texel gives two pairs of coordinates to
/// the pixels right of `s4` (the others have two of their own), each pixel picks one, and two
/// layers, each behind an `s_and_saveexec_b32` of its own, read two components there.
fn two_layers_ps() -> Vec<u8> {
    use crate::emit::container::SigElement;
    use crate::emit::{lower, validator::Validator};
    use crate::native::{
        HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
    };
    use crate::{io, ir, resource, structure};
    const VCC: u32 = 106;
    const EXEC: u32 = 126;
    const LESS: u32 = 0x001;
    let vop1 = |op: u32, to: u32, from: u32| 0x7E00_0000 | to << 17 | op << 9 | from;
    let vop2 = |op: u32, to: u32, a: u32, b: u32| op << 25 | to << 17 | b << 9 | a;
    let vopc = |op: u32, a: u32, b: u32| 0x7C00_0000 | op << 17 | b << 9 | a;
    let sop1 = |op: u32, to: u32, from: u32| 0xBE80_0000 | to << 16 | op << 8 | from;
    let sample = |op: u32, mask: u32, to: u32, at: u32| {
        [
            0x3C << 26 | op << 18 | mask << 8 | 1 << 3,
            6 << 21 | 4 << 16 | to << 8 | at,
        ]
    };
    let (save, back) = (0x03c, 0x003); // s_and_saveexec_b32, s_mov_b32
    let past = |words: usize| 0xBF80_0000 | 0x008 << 16 | words as u32; // s_cbranch_execz
    let mut w = vec![sop1(back, 1, 128)]; // s1 = 0
    w.extend([0x3D << 26 | 0x03 << 18 | 16 << 6, 125 << 25]); // s_load_dwordx8 s[16:23], s[0:1], 0
    w.extend([0x3D << 26 | 0x02 << 18 | 24 << 6, 125 << 25 | 32]); // s_load_dwordx4 s[24:27], s[0:1], 32
    // v2 to v5: the pixel's place (v0, v1), once as it is and once by s5
    w.extend([
        vop1(1, 2, 256),
        vop1(1, 3, 257),
        vop2(0x008, 4, 5, 0),
        vop2(0x008, 5, 5, 1),
    ]);
    w.extend([vopc(LESS, 4, 0), sop1(save, 10, VCC)]); // v_cmp_lt_f32 vcc, s4, v0
    w.push(past(2));
    w.extend(sample(0x27, 0xF, 2, 0)); // image_sample_lz v[2:5], v[0:1]
    w.push(sop1(back, EXEC, 10));
    w.extend([vopc(LESS, 4, 1), sop1(back, 11, VCC)]); // the pick, s11: s4 < v1
    w.extend([vop1(1, 8, 128), vop1(1, 9, 128)]); // v8 = v9 = 0
    for test in [6, 7] {
        w.extend([vopc(LESS, test, 0), sop1(save, 12, VCC)]);
        w.push(past(2 + 2 + 2 + 2));
        for (to, far, near) in [(6, 4, 2), (7, 5, 3)] {
            w.extend([0xD501_0000 | to, 11 << 18 | (256 + near) << 9 | (256 + far)]); // v_cndmask_b32
        }
        w.extend(sample(0x20, 0x3, 6, 6)); // image_sample v[6:7], v[6:7]
        w.extend([vop2(0x003, 8, 256 + 6, 8), vop2(0x003, 9, 256 + 7, 9)]); // v8 += v6, v9 += v7
        w.push(sop1(back, EXEC, 12));
    }
    w.extend([0xF800_180F, 0x0908_0908, 0xBF81_0000]); // exp mrt0 v8, v9, v8, v9; s_endpgm
    let param = |root, sgprs, user_data, slot| RootParam {
        root,
        table_offset_dwords: 0,
        sgprs,
        base_register: 0,
        user_data,
        slot,
    };
    let used = |kind, table_offset_dwords, dwords| UsedResource {
        kind,
        root: RootType::Table,
        table_offset_dwords,
        lower_bound: 0,
        stride: 0,
        dwords,
        user_data: 0,
        slot: 1,
    };
    let native = NativeProgram {
        stage: HwStage::Ps,
        wave64: false,
        vgprs: 12,
        layout: vec![
            param(RootType::Table, 1, 0, 1),
            param(RootType::Constants, 4, 4, 0),
        ],
        used: vec![
            used(ResourceType::Srv, 0, 8),
            used(ResourceType::Sampler, 8, 4),
        ],
        io: StageIo::Ps {
            inputs: Vec::new(),
            input_addr: 0x300,
            db_shader_control: 0,
            cb_shader_mask: 0xf,
            patches: Vec::new(),
        },
        code: w.iter().flat_map(|w: &u32| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res =
        resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let raised = io::raise(&p, &native).expect("io::raise");
    let element = |name: &str, kind, interp| SigElement {
        name: name.into(),
        index: 0,
        kind,
        comp: 9,
        interp,
        row: Some(0),
        col: 0,
        cols: 4,
        usage: 15,
        half: false,
    };
    let mut dxil = lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &raised,
        res: &res,
        inputs: vec![element("SV_Position", 3, 4)],
        outputs: vec![element("SV_Target", 16, 0)],
        prims: Vec::new(),
        mesh_stride: 0,
    })
    .expect("lower")
    .dxil;
    if let Ok(mut v) = Validator::load(Validator::default_path().as_deref()) {
        v.validate(&mut dxil).expect("a valid program");
    }
    dxil
}

/// What a pack of an earlier number is asked for: every read this may change, and none that says its level or its changes.
#[test]
fn a_read_without_a_level_is_known_by_its_name() {
    let asks = ["", "_cl", "_b", "_b_cl", "_c", "_c_cl", "_c_b", "_o", "_cl_o", "_b_o", "_c_b_cl_o"];
    let says = ["_l", "_lz", "_d", "_d_cl", "_c_l", "_c_lz", "_c_d", "_l_o", "_lz_o", "_d_cl_o", "_cd", "_cd_cl"];
    let is = |how: &&str| crate::emit::takes_the_quads_level(&format!("image_sample{how}"));
    assert!(asks.iter().all(is) && !says.iter().any(|how| is(&how)));
    assert!(!["image_load", "image_gather4_lz", "image_get_lod", "s_cbranch_execz"].into_iter().any(crate::emit::takes_the_quads_level));
}

/// [`two_layers_ps`] with the pass, without it, or as the card and the environment have it: what its code names.
fn named(on: Option<bool>) -> Vec<String> {
    TEST_LAYER_GRADIENTS.set(on);
    let dxil = two_layers_ps();
    TEST_LAYER_GRADIENTS.set(None);
    crate::emit::lower::int_image_load_tests::dxil_names(&dxil)
}

#[test]
fn the_layers_of_a_program_written_by_hand_are_read_by_gradients() {
    let has = |names: &[String], name: &str| names.iter().any(|n| n == name);
    let (on, off) = (named(Some(true)), named(Some(false)));
    assert!(has(&on, "dx.op.sampleGrad.f32") && !has(&on, "dx.op.sample.f32"), "{on:?}");
    assert!(has(&off, "dx.op.sample.f32") && !has(&off, "dx.op.sampleGrad.f32"), "{off:?}");
    // Nobody said that the programs are for a pack on an NVIDIA card: as without it.
    assert_eq!(named(None), off);
}
