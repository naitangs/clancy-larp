//! What a kept translation is good for: numbers raised by hand, not the converter's source.
//!
//! A translation kept on disk (`clancy-gpu` `shader_cache`) stands until its number here
//! changes, so an update of Clancy that does not change a program's translation keeps it, and
//! with it every pipeline made from it. Until 2026-12-23 the key was a hash of the
//! converter's source: any edit of it threw every translation away.
//!
//! - [`CONVERTER`] is every program's: raise it when a change alters most of them.
//! - `kept/programs.txt` names single programs, by the first 16 hex digits of their
//!   container's BLAKE3, each with a number of its own above 0.
//!
//! `kept/converter.txt` holds the digest of the source these numbers were settled for. A test
//! (`tests/kept.rs`) fails when the source is another, until `clancy shader-prints` has
//! translated every collected shader and named those that come out changed.

use std::collections::HashMap;
use std::sync::OnceLock;

/// Every translation's number. Raised, all are made again.
pub const CONVERTER: u32 = 1;

/// The lowest [`CONVERTER`] whose finished translations a start may still run with while the new
/// ones are made (`clancy-gpu` `shader_cache::settled`). Raise it to [`CONVERTER`] when what a
/// translation expects of the layer changes, or the older ones have a fault no run should have.
pub const OLDEST: u32 = 1;

/// Programs whose older translation no run uses, by the first 16 hex digits of their container's
/// hash: those with a fault that ends the game or the driver.
pub const NOT_OLDER: &[u64] = &[];

/// `<hash> <number>` a line; `#` begins a comment.
const PROGRAMS: &str = include_str!("../kept/programs.txt");

/// The lines of a `programs.txt`: each program and its number. `None` at a line that is neither
/// that nor a comment, a number of 0 or a program named twice.
pub fn parse(text: &str) -> Option<HashMap<u64, u32>> {
    let mut of = HashMap::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (hash, number) = line.split_once(' ')?;
        let hash = (hash.len() == 16).then(|| u64::from_str_radix(hash, 16).ok())??;
        let number = number.trim().parse().ok().filter(|&n| n > 0)?;
        if of.insert(hash, number).is_some() {
            return None;
        }
    }
    Some(of)
}

fn programs() -> &'static HashMap<u64, u32> {
    static OF: OnceLock<HashMap<u64, u32>> = OnceLock::new();
    OF.get_or_init(|| parse(PROGRAMS).expect("kept/programs.txt is checked by tests/kept.rs"))
}

/// The number of the program whose container's hash begins with `hash`; 0 for one not named.
pub fn of(hash: u64) -> u32 {
    programs().get(&hash).copied().unwrap_or(0)
}

/// `rules` (`emit::rules_for`) with the number of the container's program: as it is for one
/// `programs.txt` does not name.
pub fn keyed(rules: [u8; 32], container: &[u8]) -> [u8; 32] {
    let hash = u64::from_be_bytes(blake3::hash(container).as_bytes()[..8].try_into().expect("8 bytes"));
    with_number(rules, of(hash))
}

fn with_number(rules: [u8; 32], number: u32) -> [u8; 32] {
    if number == 0 {
        return rules;
    }
    let mut hash = blake3::Hasher::new();
    hash.update(b"program revision");
    hash.update(&number.to_le_bytes());
    hash.update(&rules);
    *hash.finalize().as_bytes()
}

/// The tables of the rules by hash and of the sites: a program's key takes its own rules of them
/// (`emit::rules_for`).
pub const RULES: &[&str] = &[
    include_str!("emit/by_hash/alike.rs"),
    include_str!("emit/by_hash/batched_lane_reads.rs"),
    include_str!("emit/by_hash/bounded_scalar_reads.rs"),
    include_str!("emit/by_hash/chosen_samplers.rs"),
    include_str!("emit/by_hash/code.rs"),
    include_str!("emit/by_hash/counted_views.rs"),
    include_str!("emit/by_hash/cube_arrays.rs"),
    include_str!("emit/by_hash/defrag_scan.rs"),
    include_str!("emit/by_hash/exchanged_adds.rs"),
    include_str!("emit/by_hash/fog_tile_bounds.rs"),
    include_str!("emit/by_hash/half_wave_lds.rs"),
    include_str!("emit/by_hash/idle_lds_reads.rs"),
    include_str!("emit/by_hash/lds_bytes.rs"),
    include_str!("emit/by_hash/no_weights.rs"),
    include_str!("emit/by_hash/ordered_views.rs"),
    include_str!("emit/by_hash/own_barriers.rs"),
    include_str!("emit/by_hash/group_fences.rs"),
    include_str!("emit/by_hash/halves_meet.rs"),
    include_str!("emit/by_hash/whole_nvidia.rs"),
    include_str!("emit/by_hash/own_part_lds.rs"),
    include_str!("emit/by_hash/rounded_point_samples.rs"),
    include_str!("emit/by_hash/rules.rs"),
    include_str!("emit/by_hash/stripped_gone.rs"),
    include_str!("emit/by_hash/whole.rs"),
    include_str!("emit/sites/table.rs"),
];

/// All the rules by hash together: a change of any may change a translation.
pub fn rules_identity() -> [u8; 32] {
    digest(RULES)
}

/// All the numbers together: what a finished preload's mark goes by.
pub fn identity() -> [u8; 32] {
    let mut named: Vec<_> = programs().iter().collect();
    named.sort_unstable();
    let mut hash = blake3::Hasher::new();
    hash.update(&CONVERTER.to_le_bytes());
    for (program, number) in named {
        hash.update(&program.to_le_bytes());
        hash.update(&number.to_le_bytes());
    }
    *hash.finalize().as_bytes()
}

/// The digest of the converter's source `kept/converter.txt` holds, whatever the line ends of the checkout.
pub fn source_digest() -> String {
    let sources: Vec<&str> = crate::sources().iter().chain(crate::scoped_sources()).copied().collect();
    blake3::Hash::from_bytes(digest(&sources)).to_hex().to_string()
}

fn digest(texts: &[&str]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    for text in texts {
        let text = text.replace("\r\n", "\n");
        hash.update(&(text.len() as u64).to_le_bytes());
        hash.update(text.as_bytes());
    }
    *hash.finalize().as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_changes_only_its_own_programs_key() {
        let rules = [7; 32];
        assert_eq!(with_number(rules, 0), rules);
        assert_ne!(with_number(rules, 1), rules);
        assert_ne!(with_number(rules, 1), with_number(rules, 2));
        assert_ne!(with_number(rules, 1), with_number([8; 32], 1));
    }

    #[test]
    fn a_list_with_a_fault_is_refused() {
        assert_eq!(parse("# none\n\n"), Some(HashMap::new()));
        assert_eq!(parse("00000000000000ff 2\r\n"), Some(HashMap::from([(255, 2)])));
        for bad in ["ff 1", "00000000000000ff", "00000000000000ff 0", "00000000000000ff 1\n00000000000000ff 2"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
