//! BCPack by the `fast-bcpack` crate (`CLANCY_FAST_BCPACK`): the same
//! streams as [`crate::bcpack`], into the same bytes, some four times as
//! fast. Its entropy decoder steps the 16 lanes at once in AVX2 vectors
//! where the CPU has them (asked at run time), else in plain code.
//!
//! A stream [`crate::bcpack::decode`] decodes, it decodes into the same
//! bytes, by its vector path and by its plain one (the tests below compare
//! them on generated streams of every format and size, cut, with bits
//! flipped, and on random bytes). A stream it refuses goes to
//! [`crate::bcpack::decode`], so an error, and what is left in the
//! destination with it, is that decoder's. The other way it is not the
//! same: some generated streams that decoder refuses ("the stream ends early
//! or is corrupt"), this one decodes; the title's own were decoded alike
//! (the crate's own comparison). So it stays off until an A/B. Only the
//! built-in tables, read as the console reads them: with
//! `CLANCY_BCPACK_OLD_BC7=1` there is no fast decoder ([`Fast::builtin`]).
//!
//! In a file of its own: [`crate::bcpack::IDENTITY`], which keys the store
//! of decoded results, is that decoder's source and tables, and the bytes
//! decoded here are the same.

use crate::bcpack::{self, Error, Tables};

/// The tables [`Tables::builtin`] reads, the same file.
const BUILTIN: &[u8] = include_bytes!("bcpack-tables.bin");

/// The fast decoder, with the built-in tables.
pub struct Fast {
    tables: fast_bcpack::Tables,
}

impl Fast {
    /// The fast decoder with [`Tables::builtin`]'s tables; `None` with the
    /// BC7 dictionary read the old way (`CLANCY_BCPACK_OLD_BC7=1`), which it
    /// does not read, or tables it refuses.
    pub fn builtin() -> Option<Fast> {
        if bcpack::old_bc7_reading() {
            return None;
        }
        fast_bcpack::Tables::parse(BUILTIN).ok().map(|tables| Fast { tables })
    }

    /// [`bcpack::decode`] of `src` into `dst`: by the fast decoder, else (a
    /// stream it refuses, a format it does not take) by `reference`, which
    /// must be [`Tables::builtin`] read the console's way.
    pub fn decode(&self, bc: u8, src: &[u8], dst: &mut [u8], reference: &Tables) -> Result<(), Error> {
        // BC2 is not in the built-in tables; the others it takes.
        if matches!(bc, 1 | 3..=7) && fast_bcpack::decode(bc, src, dst, &self.tables).is_ok() {
            return Ok(());
        }
        bcpack::decode(bc, src, dst, reference)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fast_bcpack::encode::{self, Rng};
    use fast_bcpack::format::Mode;
    use fast_bcpack::{bc1, bc6h, bc7, bcn, rans};

    const MODES: [Mode; 6] = [Mode::Bc1, Mode::Bc3, Mode::Bc4, Mode::Bc5, Mode::Bc6h, Mode::Bc7];

    struct Both {
        fast: Fast,
        reference: Tables,
    }

    fn both() -> Both {
        Both {
            fast: Fast {
                tables: fast_bcpack::Tables::parse(BUILTIN).unwrap(),
            },
            reference: Tables::parse_with(BUILTIN, false).unwrap(),
        }
    }

    /// The fast decoder's plain path (no AVX2), as `fast_bcpack::decode`
    /// takes it on a CPU without: the lanes by the scalar entropy decoder,
    /// checked as the crate checks them, then the blocks.
    fn plain(mode: Mode, src: &[u8], blocks: usize, t: &fast_bcpack::Tables) -> Option<Vec<u8>> {
        let lanes = rans::decode_lanes_fast(src, mode.alphabet_bits(), blocks * mode.symbols_per_block()).ok()?;
        for (lane, &bits) in mode.alphabet_bits().iter().enumerate() {
            if lanes.lane(lane).iter().any(|&s| s >= 1u16 << (bits + 1)) {
                return None;
            }
        }
        if mode == Mode::Bc7 && lanes.lane(15).iter().skip(1).step_by(2).any(|v| v & 16 != 0) {
            return None;
        }
        let (out, unfitted) = match mode {
            Mode::Bc6h => (bc6h::assemble(&lanes, &t.bc6h).ok()?.blocks, 0),
            Mode::Bc1 => {
                let r = bc1::assemble(&lanes, &t.window, &t.quads, &t.history);
                (r.blocks, r.unfitted_blocks)
            }
            Mode::Bc7 => {
                let r = bc7::assemble(&lanes, &t.bc7);
                if r.unknown_controls != 0 {
                    return None;
                }
                (r.blocks, r.unfitted_blocks)
            }
            _ => {
                let slot = match mode {
                    Mode::Bc3 => 0,
                    Mode::Bc4 => 1,
                    _ => 2,
                };
                let r = bcn::assemble(&lanes, &t.bcn[slot]);
                (r.blocks, r.unfitted_blocks)
            }
        };
        (unfitted == 0).then_some(out)
    }

    /// What [`Both::check`] saw: streams both decoders decoded (into the
    /// same bytes), streams both refused, and streams only the fast one
    /// decoded.
    #[derive(Default, Debug)]
    struct Seen {
        alike: u32,
        refused: u32,
        fast_only: u32,
    }

    impl Both {
        /// Decodes `src` into `len` bytes both ways, in destinations with
        /// guard bytes, filled with a pattern. Where clancy's decoder
        /// decodes, every byte (the guards too) must be the same, by the
        /// fast decoder's vector path and by its plain one; where it
        /// refuses, the result and the bytes are its own unless the fast
        /// decoder decoded. Its entropy lanes, by the plain and the vector
        /// decoder, must be the same as well.
        fn check(&self, bc: u8, src: &[u8], len: usize, seen: &mut Seen) {
            let mut want = vec![0xa5u8; len + 2];
            let mut got = want.clone();
            let w = bcpack::decode(bc, src, &mut want[1..=len], &self.reference);
            let g = self.fast.decode(bc, src, &mut got[1..=len], &self.reference);
            let mut alone = vec![0xa5u8; len + 2];
            let native = matches!(bc, 1 | 3..=7) && fast_bcpack::decode(bc, src, &mut alone[1..=len], &self.fast.tables).is_ok();
            let what = format!("BC{bc}, {} bytes into {len}", src.len());
            if w.is_ok() || !native {
                assert_eq!(g, w, "{what}");
                if got != want {
                    let at = got.iter().zip(&want).position(|(a, b)| a != b).unwrap();
                    panic!("{what}: first difference at {at}: {} vs {}", got[at], want[at]);
                }
            } else {
                assert!(g.is_ok(), "{what}");
                assert_eq!(got, alone, "{what}");
            }
            match (w.is_ok(), native) {
                (true, _) => seen.alike += 1,
                (false, false) => seen.refused += 1,
                (false, true) => seen.fast_only += 1,
            }
            let Some(mode) = Mode::ALL.into_iter().find(|m| m.codec() == bc * 4 && *m != Mode::Bc2) else {
                return;
            };
            if len == 0 || !len.is_multiple_of(mode.block_bytes()) {
                return;
            }
            let blocks = len / mode.block_bytes();
            // The plain path decodes what the vector path decodes, into the same bytes.
            let out = plain(mode, src, blocks, &self.fast.tables);
            assert_eq!(out.is_some(), native, "{what}: plain and vector paths");
            if let Some(out) = out {
                assert_eq!(out, alone[1..=len], "{what}: the plain path's bytes");
            }
            let target = blocks * mode.symbols_per_block();
            let scalar = rans::decode_lanes_fast(src, mode.alphabet_bits(), target);
            let vector = rans::decode_lanes_simd(src, mode.alphabet_bits(), target);
            match (scalar, vector) {
                (Ok(s), Ok(v)) => assert_eq!((s.symbols, s.consumed), (v.symbols, v.consumed), "{what}: lanes"),
                (s, v) => assert_eq!(s.is_ok(), v.is_ok(), "{what}: lanes {:?} vs {:?}", s.err(), v.err()),
            }
        }
    }

    #[test]
    fn the_built_in_tables_are_taken() {
        assert!(fast_bcpack::Tables::parse(BUILTIN).is_ok());
        assert_eq!(fast_bcpack::VERSION, "0.2.0");
    }

    #[test]
    fn empty_misaligned_and_unsupported() {
        let (b, mut seen) = (both(), Seen::default());
        for bc in 0..=16u8 {
            for len in 0..=33 {
                b.check(bc, &[], len, &mut seen);
                b.check(bc, &[0; 128], len, &mut seen);
            }
        }
        assert_eq!(seen.alike + seen.fast_only, 0, "{seen:?}");
    }

    #[test]
    fn generated_streams_of_every_format_and_size() {
        let (b, mut seen) = (both(), Seen::default());
        for mode in MODES {
            let bc = mode.codec() / 4;
            for blocks in (1..=33).chain([63, 64, 65, 127, 128, 129, 254, 255, 256, 257, 511, 512, 513, 4096]) {
                let bytes = blocks * mode.block_bytes();
                let frag = [1, 7, 64, 1024][blocks % 4];
                let (mut src, _) = encode::synthetic(mode, blocks as u64 * 17 + u64::from(bc), blocks, frag, &b.fast.tables);
                b.check(bc, &src, bytes, &mut seen);
                b.check(bc, &src[..src.len() - 1], bytes, &mut seen);
                // Bytes after the stream are ignored.
                src.extend([0xff, 0, 0x10, 1, 0, 0xff, 0]);
                b.check(bc, &src, bytes, &mut seen);
                // Fewer blocks than the stream holds.
                if blocks > 1 {
                    b.check(bc, &src, bytes - mode.block_bytes(), &mut seen);
                }
            }
        }
        eprintln!("generated streams: {seen:?}");
        assert!(seen.alike > 500, "{seen:?}");
    }

    #[test]
    fn every_cut_every_bit_flip_and_random_bytes() {
        let (b, mut seen) = (both(), Seen::default());
        let mut rng = Rng(0x5eed_1955_f00d_0bc7);
        for mode in MODES {
            let bc = mode.codec() / 4;
            let len = mode.block_bytes() * 3;
            let (mut src, _) = encode::synthetic(mode, rng.next_u64(), 3, 17, &b.fast.tables);
            for i in 0..src.len() {
                b.check(bc, &src[..i], len, &mut seen);
                for bit in 0..8 {
                    src[i] ^= 1 << bit;
                    b.check(bc, &src, len, &mut seen);
                    src[i] ^= 1 << bit;
                }
            }
            for n in 0..512 {
                let junk: Vec<u8> = (0..n).map(|_| rng.next_u64() as u8).collect();
                b.check(bc, &junk, mode.block_bytes() * (1 + n % 19), &mut seen);
            }
        }
        eprintln!("cut, flipped and random streams: {seen:?}");
    }

    #[test]
    fn many_seeds_of_mid_sized_streams() {
        let (b, mut seen) = (both(), Seen::default());
        let mut rng = Rng(0x0bc0_0de5_1234_5678);
        for mode in MODES {
            let bc = mode.codec() / 4;
            for _ in 0..64 {
                let blocks = 1 + rng.below(700) as usize;
                let frag = 1 + rng.below(300) as usize;
                let (src, _) = encode::synthetic(mode, rng.next_u64(), blocks, frag, &b.fast.tables);
                b.check(bc, &src, blocks * mode.block_bytes(), &mut seen);
            }
        }
        eprintln!("seeded streams: {seen:?}");
        assert_eq!(seen.refused, 0, "{seen:?}");
        assert!(seen.alike > 100, "{seen:?}");
    }
}
