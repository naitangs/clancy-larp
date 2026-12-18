//! What the shader cache keys a translation on in place of the translator's sources, where a
//! release checked that its translations are what it says (clancy-gpu `shader_cache`).
//!
//! The release tool (`clancy shader-manifest`) translates every shader container of the game
//! (the corpus) once for each host profile it can stand in for, compares each program's output
//! with what the last run made (`translation/<profile>.digests`, kept in the repository, not in
//! the executable), and writes the manifest ([`MANIFEST`]) this crate embeds:
//!
//! - the digest of the translator's sources it translated with ([`sources_digest`]);
//! - the host profiles it translated for, each by its settings ([`host_settings`],
//!   [`host_signature`]);
//! - the programs of the corpus, each with the epoch at which its output (its translation or its
//!   quad mask variant) last changed, 0 for a program unchanged since the baseline (the run the
//!   manifest's series began with). A program whose output changed in some profiles only has
//!   that epoch for those profiles alone (`nvidia=14` after its common epoch): a change made for
//!   one vendor's cards does not key the others' translations again.
//!
//! The cache keys a program on its epoch only where the manifest is for this build's very
//! sources, names this host's settings among its profiles and lists the program; anywhere else
//! it keys on the sources' text as before, so a change no run checked never serves an old
//! translation.
//!
//! Every setting a translation reads that differs between hosts or runs must be in
//! [`host_settings`]: a host whose settings match a profile's is served what that profile was
//! checked for, so a setting missing there lets a host the tool did not stand in for share keys
//! with one it did.

use std::fmt::Write as _;
use std::sync::OnceLock;

/// The manifest as the release tool last wrote it.
pub const MANIFEST: &str = include_str!("../../translation/manifest.txt");

/// The manifest's own encoding, raised when [`Manifest::render`] changes: a manifest of another
/// format verifies nothing.
pub const MANIFEST_FORMAT: u32 = 2;

/// The digest (hex) of every source of this crate the translation can run through: the core
/// sources, the scoped ones and the auxiliary ones (`omm.rs` decides a ray flag), with CRLF read
/// as LF so a checkout's line ends do not count. Broader than what the source-text key takes:
/// an edit anywhere here needs a new run of the release tool before the manifest holds again.
pub fn sources_digest() -> &'static str {
    static DIGEST: OnceLock<String> = OnceLock::new();
    DIGEST.get_or_init(|| {
        let mut hash = blake3::Hasher::new();
        hash.update(b"clancy-shader sources\0");
        for list in [crate::sources(), crate::scoped_sources(), crate::aux_sources()] {
            hash.update(&(list.len() as u64).to_le_bytes());
            for source in list {
                let text = source.replace("\r\n", "\n");
                hash.update(&(text.len() as u64).to_le_bytes());
                hash.update(text.as_bytes());
            }
        }
        hash.finalize().to_hex().to_string()
    })
}

/// Every setting the translation reads that can differ between hosts or runs, as it comes out
/// here and now, one `name=value` per setting separated by spaces: the host's GPU as the device
/// told the translator (wave size, vendor, RDNA 2, view heap limits), the system (Wine), the
/// build (diagnostics), what follows from those, and every switch a translation reads
/// ([`crate::SWITCHES`], as the environment gives it; a value is written with `{:?}` so spaces
/// in it cannot run into the next setting). Read after the host device is made.
pub fn host_settings() -> String {
    use super::lower;
    let mut out = String::new();
    let mut put = |name: &str, value: &dyn std::fmt::Display| {
        if !out.is_empty() {
            out.push(' ');
        }
        let _ = write!(out, "{name}={value}");
    };
    let flag = |on: bool| u8::from(on);
    put("diagnostics", &flag(cfg!(feature = "diagnostics")));
    // Only 32 and 64 select forms (`host_uses_wave32`, `host_runs_wave64`): every other width
    // translates alike.
    let wave = match lower::host_max_wave() {
        32 => "32",
        64 => "64",
        _ => "other",
    };
    put("wave", &wave);
    put("wave32", &flag(lower::host_uses_wave32()));
    put("amd", &flag(lower::host_is_amd()));
    put("rdna2", &flag(lower::host_rdna2()));
    put("nvidia", &flag(lower::host_nvidia()));
    put("wine", &flag(super::on_wine()));
    put("float", &lower::host_float_bits());
    put("view_heap", &super::view_heap_limit());
    put("view_title", &super::view_title_limit());
    put("single_return", &flag(super::single_return()));
    put("bvh_fences", &flag(lower::bvh_fences_enabled()));
    put("heap_first_lane", &flag(lower::heap_first_lane()));
    put("quad_live", &flag(lower::quad_live_on()));
    put("coherent_views", &flag(lower::coherent_views_enabled()));
    put("loop_exit", &flag(super::loop_exit()));
    put("join_edges", &flag(super::join_edges()));
    // Only where on (by the host or the switch), so every other host's settings stay as they were.
    if lower::ps_keep_waterfall() {
        put("ps_keep_waterfall", &1);
    }
    if lower::clamp_hdr_enabled() {
        put("clamp_hdr", &1);
    }
    let nonuniform: Vec<String> = lower::heap_nonuniform_programs().iter().map(|h| format!("{h:016x}")).collect();
    put("heap_nonuniform", &nonuniform.join(","));
    put("no_live_quads", &super::no_live_quads_key().unwrap_or_default());
    put("rt_omm", &flag(super::rt_omm()));
    put("shader_opt", &super::shader_opt());
    // The NVIDIA lowering switches: named only where on, so a host that has them off keys as
    // before they existed.
    for (name, on) in [
        ("lower_opt", super::lower_opt()),
        ("native_f16", super::native_f16()),
        ("native_bit_ops", super::native_bit_ops()),
        ("quad_swizzle", super::quad_swizzle()),
        ("lds_batch", super::lds_batch()),
        ("uniform_loads", super::uniform_loads()),
        ("wide_loads", super::wide_loads()),
        ("nvidia_forms", super::nvidia_forms()),
    ] {
        if on {
            put(name, &1);
        }
    }
    put("loop_limit", &super::loop_limit());
    for name in crate::SWITCHES {
        match std::env::var_os(name) {
            Some(value) => put(name, &format!("{:?}", value.to_string_lossy())),
            None => put(name, &"-"),
        }
    }
    for name in crate::LATER_SWITCHES {
        if let Some(value) = std::env::var_os(name) {
            put(name, &format!("{:?}", value.to_string_lossy()));
        }
    }
    out
}

/// [`host_settings`] as the manifest names a profile by: 32 hex digits of its digest.
pub fn host_signature() -> String {
    signature_of(&host_settings())
}

/// The signature of a settings text ([`host_signature`]).
pub fn signature_of(settings: &str) -> String {
    let mut hash = blake3::Hasher::new();
    hash.update(b"clancy-shader host settings\0");
    hash.update(settings.as_bytes());
    hash.finalize().to_hex()[..32].to_owned()
}

/// The number a program is known by in the manifest, the logs and the rules by hash: the first
/// 8 bytes of the BLAKE3 of its container, big-endian (`by_hash::hash`, 16 hex digits).
pub fn program_hash(container: &[u8]) -> u64 {
    let h = blake3::hash(container);
    u64::from_be_bytes(h.as_bytes()[..8].try_into().expect("8 bytes"))
}

/// What [`MANIFEST`] says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    /// [`sources_digest`] of the build it was made with.
    pub sources: String,
    /// What the manifest's series began with (the sources digest of its first run): in the key,
    /// so a series begun again never meets the entries of an earlier one under the same epochs.
    pub baseline: String,
    /// The newest epoch: raised by a run that found a program's output changed.
    pub epoch: u32,
    pub profiles: Vec<Profile>,
    /// Every program of the corpus and its common epoch, by hash, in order.
    pub programs: Vec<(u64, u32)>,
    /// The programs whose epoch differs in some profiles, with those profiles' epochs by name
    /// (in the order written): their output changed there only.
    pub by_profile: std::collections::BTreeMap<u64, Vec<(String, u32)>>,
}

/// One host profile the release tool translated the corpus for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    /// [`host_signature`] there.
    pub signature: String,
    /// [`host_settings`] there, for people reading the manifest.
    pub settings: String,
}

impl Manifest {
    /// Reads a manifest's text. `#` comments are passed over; a line it does not know, a
    /// program line it cannot read or another format makes the whole manifest verify nothing
    /// (the default), so a damaged one keys every program on the sources.
    pub fn parse(text: &str) -> Manifest {
        Self::read(text).unwrap_or_default()
    }

    fn read(text: &str) -> Option<Manifest> {
        let mut m = Manifest::default();
        let mut format = None;
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let mut words = line.split(' ');
            match words.next()? {
                "format" => format = words.next()?.parse::<u32>().ok(),
                "sources" => m.sources = words.next()?.to_owned(),
                "baseline" => m.baseline = words.next()?.to_owned(),
                "epoch" => m.epoch = words.next()?.parse().ok()?,
                "profile" => {
                    let name = words.next()?.to_owned();
                    let signature = words.next()?.to_owned();
                    let settings = words.collect::<Vec<_>>().join(" ");
                    m.profiles.push(Profile { name, signature, settings });
                }
                // The programs' count, for people reading the manifest; checked below.
                "programs" => {
                    let n: usize = words.next()?.parse().ok()?;
                    m.programs.reserve(n.min(1 << 20));
                }
                hash => {
                    if hash.len() != 16 {
                        return None;
                    }
                    let program = u64::from_str_radix(hash, 16).ok()?;
                    // `<hash> [<epoch>] [<profile>=<epoch> ...]`: the common epoch first.
                    let mut epoch = 0;
                    let mut own = Vec::new();
                    for (i, word) in words.enumerate() {
                        match word.split_once('=') {
                            Some((name, e)) if !name.is_empty() => own.push((name.to_owned(), e.parse().ok()?)),
                            None if i == 0 => epoch = word.parse().ok()?,
                            _ => return None,
                        }
                    }
                    m.programs.push((program, epoch));
                    if !own.is_empty() {
                        m.by_profile.insert(program, own);
                    }
                }
            }
        }
        // Format 1 is format 2 with no epoch by profile.
        if format != Some(MANIFEST_FORMAT) && !(format == Some(1) && m.by_profile.is_empty()) {
            return None;
        }
        // In order and each once, so a lookup can search.
        if !m.programs.windows(2).all(|w| w[0].0 < w[1].0) {
            return None;
        }
        Some(m)
    }

    /// The manifest's text ([`Manifest::parse`] reads it back): one program a line, its epoch
    /// after it where it is not 0.
    pub fn render(&self) -> String {
        let mut out = String::from(
            "# The shader cache's translation manifest (clancy-shader emit::key). Written by\n\
             # `clancy shader-manifest` (docs/shader-cache.md), never by hand: a damaged one keys every\n\
             # program on the translator's sources again.\n",
        );
        let _ = writeln!(out, "format {MANIFEST_FORMAT}");
        let _ = writeln!(out, "sources {}", self.sources);
        let _ = writeln!(out, "baseline {}", self.baseline);
        let _ = writeln!(out, "epoch {}", self.epoch);
        for p in &self.profiles {
            let _ = writeln!(out, "profile {} {} {}", p.name, p.signature, p.settings);
        }
        let _ = writeln!(out, "programs {}", self.programs.len());
        for &(program, epoch) in &self.programs {
            let _ = write!(out, "{program:016x}");
            if epoch != 0 {
                let _ = write!(out, " {epoch}");
            }
            for (name, e) in self.by_profile.get(&program).into_iter().flatten() {
                let _ = write!(out, " {name}={e}");
            }
            out.push('\n');
        }
        out
    }

    /// The common epoch of `program`, if the manifest lists it.
    pub fn epoch_of(&self, program: u64) -> Option<u32> {
        let i = self.programs.binary_search_by_key(&program, |&(p, _)| p).ok()?;
        Some(self.programs[i].1)
    }

    /// The epoch of `program` for the profile named `profile`: its own where its output changed
    /// there alone, else the common one; `None` if the manifest does not list the program.
    pub fn epoch_for(&self, program: u64, profile: &str) -> Option<u32> {
        let common = self.epoch_of(program)?;
        let own = self.by_profile.get(&program).and_then(|o| o.iter().find(|(n, _)| n == profile));
        Some(own.map_or(common, |&(_, e)| e))
    }

    /// The programs listed at each epoch above 0, in order: for the profile `profile` where it is
    /// given, else those that changed at the epoch in any profile.
    pub fn changed_for(&self, profile: Option<&str>) -> Vec<(u32, usize)> {
        let mut by_epoch = std::collections::BTreeMap::new();
        for &(program, common) in &self.programs {
            let mut epochs: Vec<u32> = match profile {
                Some(name) => vec![self.epoch_for(program, name).unwrap_or(common)],
                None => std::iter::once(common)
                    .chain(self.by_profile.get(&program).into_iter().flatten().map(|&(_, e)| e))
                    .collect(),
            };
            epochs.sort_unstable();
            epochs.dedup();
            for epoch in epochs.into_iter().filter(|&e| e > 0) {
                *by_epoch.entry(epoch).or_insert(0) += 1;
            }
        }
        by_epoch.into_iter().collect()
    }

    /// [`Manifest::changed_for`] in any profile.
    pub fn changed(&self) -> Vec<(u32, usize)> {
        self.changed_for(None)
    }

    /// Whether this manifest holds for a build with the sources digest `sources` on a host of
    /// the signature `signature`: made for those sources, and that host among its profiles.
    pub fn holds_for(&self, sources: &str, signature: &str) -> bool {
        !self.sources.is_empty()
            && !self.baseline.is_empty()
            && self.sources == sources
            && self.profiles.iter().any(|p| p.signature == signature)
    }
}

/// [`MANIFEST`], read once.
pub fn manifest() -> &'static Manifest {
    static READ: OnceLock<Manifest> = OnceLock::new();
    READ.get_or_init(|| Manifest::parse(MANIFEST))
}

/// Whether the embedded manifest was made with this build's sources (whatever the host).
pub fn manifest_is_current() -> bool {
    let m = manifest();
    !m.baseline.is_empty() && m.sources == sources_digest()
}
