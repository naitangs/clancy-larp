//! The buffers a program of the title declares with a format, whose atomics are typed ones on an Intel card ([`on`]).
//!
//! The title counts in `RWBuffer<uint>`s with the console's untyped atomics, which mind no format. The renderer's view of such a buffer is a typed one, as
//! the title's own, and a raw atomic through a typed view is not defined in Direct3D 12. NVIDIA's and AMD's cards do it. An Arc B580 reached the first bytes
//! of such a view alone, as many as it has elements: a quarter of its counts (seen in the usual engine, which has had this rule since its version 2.2.1:
//! the lamps lit the left quarter of the screen). Not run on an Intel card with this engine.
//!
//! What such a view is, the renderer says for each ([`super::shader::VIEW_INTEGER`]): the atomic is typed where it is one of whole numbers in four bytes,
//! unsigned or signed as it says, and raw where it is anything else, as before. (That mark is the same for R32 as for R16G16, R8G8B8A8 and
//! R10G10B10A2 in whole numbers: a count in one of those would go the typed way too, where neither way is defined. No such view that is counted in is
//! known.) The usual engine takes all of them for unsigned ones of 32 bits. No
//! view of another kind is known in such a place, so nothing is known to go wrong by it there. What the title does in such buffers is add, or, and the
//! unsigned smaller and larger of two, on 32 bits: nothing that a typed view has not.
//!
//! Each such atomic reads the view's mark and branches by it. What that costs was not measured.
use crate::dxbc::{Container, FourCC, u32_at};
use crate::native::{ResourceType, RootType, UsedResource};

/// `CLANCY_NATIVE_SHADER_TYPED_COUNTS` (on; `0` off, [`super::on_by_default`]): on one of Intel's cards with Intel's own driver every atomic of a buffer
/// the title declares with a format is one of the renderer's typed view, at the element, whatever it does and whether or not its old value is read. In
/// [`crate::SWITCHES`]. The programs of our own that count so have it in the form such a card takes (`shaders/replace/heap_atomics.hlsli`).
pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    super::intel() && *ON.get_or_init(|| super::on_by_default(std::env::var("CLANCY_NATIVE_SHADER_TYPED_COUNTS").ok().as_deref()))
}

thread_local! {
    /// The unordered buffers the program in hand declares with a format, a bit a register ([`enter`]).
    static DECLARED: std::cell::Cell<u128> = const { std::cell::Cell::new(0) };
}

/// Puts back what [`enter`] took the place of.
pub(super) struct Declared(u128);

impl Drop for Declared {
    fn drop(&mut self) {
        DECLARED.set(self.0);
    }
}

/// Makes the buffers container `c` declares those [`declared`] knows on this thread, until the result is dropped.
pub(super) fn enter(c: &Container) -> Declared {
    enter_registers(c.part(FourCC::PSV0).map_or(0, |part| buffers(part.data)))
}

/// [`enter`] of the registers whose bits are set.
pub(super) fn enter_registers(typed: u128) -> Declared {
    Declared(DECLARED.replace(typed))
}

/// Whether the title declares the unordered buffer `used` of a table with a format.
pub(super) fn declared(used: &UsedResource) -> bool {
    (used.kind, used.root, used.dwords) == (ResourceType::Uav, RootType::Table, 4) && used.lower_bound < u128::BITS && DECLARED.get() >> used.lower_bound & 1 == 1
}

/// Whether a program of `container` is another where [`on`] holds, as far as its declarations go: it has an atomic, and an unordered buffer with a format.
pub fn may_change(container: &[u8]) -> bool {
    let Ok(c) = Container::parse(container) else { return false };
    if c.part(FourCC::PSV0).is_none_or(|part| buffers(part.data) == 0) {
        return false;
    }
    let programs = c.part(FourCC::DXIL).and_then(|part| crate::native_programs(part.data).ok()).unwrap_or_default();
    // (Code that does not decode may have one.)
    let counts = |code: Vec<crate::gfx10::Instruction>| code.iter().any(|i| i.name().is_some_and(|name| name.starts_with("buffer_atomic_")));
    programs.iter().any(|p| crate::gfx10::decode(&p.patched_code()).map_or(true, counts))
}

/// The registers of the unordered buffers with a format in `psv` (a container's `PSV0`), a bit each, but for a register that a buffer without one has too in
/// another space. None where the part does not say the kinds (before its version 1).
fn buffers(psv: &[u8]) -> u128 {
    /// `PSVResourceType::UAVTyped`; those after it are the raw and the structured ones.
    const TYPED: u32 = 6;
    /// DXIL's resource kind of a typed buffer.
    const BUFFER: u32 = 10;
    let word = |at: usize| u32_at(psv, at).ok();
    let read = || {
        let list = 4 + word(0)? as usize;
        let count = word(list)? as usize;
        let size = if count == 0 { 0 } else { word(list + 4)? as usize };
        let (mut typed, mut other) = (0u128, 0u128);
        for i in 0..if size < 24 { 0 } else { count } {
            let at = list + 8 + i * size;
            let (resource, low, high, kind) = (word(at)?, word(at + 8)?, word(at + 12)?, word(at + 16)?);
            let registers = (low..=high.min(u128::BITS - 1)).fold(0, |set, register| set | 1 << register);
            match resource {
                TYPED if kind == BUFFER => typed |= registers,
                7..=9 => other |= registers,
                _ => {}
            }
        }
        Some(typed & !other)
    };
    read().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A list as `PSV0` has it: (type, space, first register, last, kind) of each; kind 12 a structured buffer, 11 a raw one, 2 a texture.
    fn part(size: u32, resources: &[[u32; 5]]) -> Vec<u8> {
        let mut words = vec![52];
        words.extend([0; 13]);
        words.push(resources.len() as u32);
        if !resources.is_empty() {
            words.push(size);
        }
        for r in resources {
            words.extend_from_slice(r);
            words.extend(std::iter::repeat_n(7, size as usize / 4 - 5));
        }
        words.iter().flat_map(|w: &u32| w.to_le_bytes()).collect()
    }

    #[test]
    fn the_buffers_declared_with_a_format_are_those_of_psv0() {
        let resources = [
            [6, 1, 43, 43, 10],
            [6, 1, 45, 46, 10],
            [6, 1, 47, 47, 2],  // a texture
            [8, 1, 15, 15, 12], // structured
            [7, 0, 16, 16, 11], // raw
            [3, 0, 17, 17, 10], // read only
            [6, 0, 20, 20, 10], // with a format, and in another space without
            [8, 1, 20, 20, 12],
            [6, 0, 126, u32::MAX, 10],
        ];
        let typed: Vec<u32> = (0..128).filter(|r| buffers(&part(24, &resources)) >> r & 1 == 1).collect();
        assert_eq!(typed, [43, 45, 46, 126, 127]);
        assert_eq!(buffers(&part(32, &resources)), buffers(&part(24, &resources)), "a later version");
        // Nothing to read, no kinds, cut short.
        assert_eq!((buffers(&[]), buffers(&part(24, &[])), buffers(&part(24, &resources)[..100])), (0, 0, 0));

        let used = |kind, root, lower_bound, dwords| UsedResource { kind, root, table_offset_dwords: 0, lower_bound, stride: 4, dwords, user_data: 0, slot: 0 };
        let buffer = used(ResourceType::Uav, RootType::Table, 43, 4);
        assert!(!declared(&buffer), "no program in hand");
        {
            let _program = enter_registers(buffers(&part(24, &resources)));
            assert!(declared(&buffer));
            for other in [
                used(ResourceType::Uav, RootType::Table, 44, 4),
                used(ResourceType::Uav, RootType::Table, 43 + 128, 4),
                used(ResourceType::Uav, RootType::Table, 43, 8),
                used(ResourceType::Srv, RootType::Table, 43, 4),
                used(ResourceType::Uav, RootType::Descriptor, 43, 4),
            ] {
                assert!(!declared(&other), "{other:?}");
            }
        }
        assert!(!declared(&buffer), "the program is done with");
    }

    /// Of Intel's cards alone.
    #[test]
    fn counts_are_typed_on_an_intel_card_alone() {
        if std::env::var_os("CLANCY_NATIVE_SHADER_TYPED_COUNTS").is_some() {
            return;
        }
        for intel in [true, false] {
            super::super::TEST_INTEL.set(Some(intel));
            assert_eq!(on(), intel);
        }
        super::super::TEST_INTEL.set(None);
    }
}
