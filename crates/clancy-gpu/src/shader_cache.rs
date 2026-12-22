//! Translated shaders kept on disk (decision 0003): under the configured
//! cache folder, keyed by the container's content, by the translator that
//! translated it ([`translator_key`]), and by the rules by hash that apply to
//! the container's program (`clancy_shader::emit::rules_for`), so a changed
//! translator never serves an old translation, one that did not change keeps
//! its translations through a rebuild, and a rule by hash edited, added or
//! removed translates again only the programs it applies to. Entries go
//! through `clancy-pipeline`'s content-addressed cache, which writes them
//! atomically; an entry that does not read back is translated again.
//!
//! The translator is known by one of two keys (docs/shader-cache.md):
//! - where the release tool's manifest holds (`clancy_shader::emit::key`: made
//!   for this build's sources, this host's settings among its profiles, the
//!   program in its corpus), by the host's settings and the epoch at which the
//!   program's output last changed: an update that changes no program's output
//!   keeps every translation;
//! - anywhere else, by the text of the translator's sources and the host's
//!   settings ([`build`]): any edit to them translates everything again.
//!
//! The entry is our own encoding of [`HostShader`]: a field added to it
//! must be added to `encode` and `decode` too, and [`FORMAT`] raised.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use clancy_pipeline::{Cache, Converter, Durability, Entry};
use clancy_shader::emit::{HostShader, StaticSampler, UserData};
use clancy_shader::resource::RootIndexedView;
use clancy_shader::{HwStage, RootType};

static CACHE: OnceLock<Cache> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
/// Entries whose trailer did not match their bytes ([`clancy_pipeline::Entry::Torn`]),
/// translated again.
static TORN: AtomicU64 = AtomicU64::new(0);

/// Keeps translated shaders in `dir` from now on.
pub fn use_shader_cache(dir: PathBuf) {
    match Cache::open(dir) {
        Ok(cache) => {
            let _ = CACHE.set(cache.with_durability(durability()));
        }
        Err(e) => tracing::warn!(error = %e, "shader cache: cannot be opened, every shader is translated afresh"),
    }
}

/// Whether translations are kept on disk ([`use_shader_cache`]): what makes one cheap to have
/// again.
pub(crate) fn in_use() -> bool {
    CACHE.get().is_some()
}

/// The cache translations are kept in, if any ([`use_shader_cache`]).
pub(crate) fn cache() -> Option<&'static Cache> {
    CACHE.get()
}

/// Shaders found in the cache and translated since the start.
pub(crate) fn counts() -> (u64, u64) {
    (HITS.load(Ordering::Relaxed), MISSES.load(Ordering::Relaxed))
}

/// Whether a switch that is on unless asked off is on: off only for an off word (`0`, `off`,
/// `false`, `no`); unset, empty or any other word (with a warning) leaves it on.
pub(crate) fn on_unless_off(name: &str, value: Option<&std::ffi::OsStr>) -> bool {
    const WORDS: [&str; 8] = ["0", "off", "false", "no", "1", "on", "true", "yes"];
    // (`word_in` gives the word as listed, whatever its case in the variable)
    !clancy_core::switch::word_in(name, value, &WORDS).is_some_and(|w| WORDS[..4].contains(&w))
}

/// How a new translation is written (`CLANCY_SHADER_CACHE_FAST_WRITE`, read once): by default
/// flushed to the disk before it is published, one flush per translation on the thread that
/// made it ([`Durability::SyncEach`]); with the switch on, published without flushing the disk,
/// ended with a checksum its reads check ([`Durability::Checked`]). Off by default: on an NVMe
/// drive two cold starts each way (8,569 translations) took 108 and 73 s with it against 94 and
/// 68 s without, so the flush is not what a cold start waits for there.
fn durability() -> Durability {
    const NAME: &str = "CLANCY_SHADER_CACHE_FAST_WRITE";
    let fast = clancy_core::switch::on(NAME);
    tracing::info!(
        fast,
        "shader cache: new translations {} (CLANCY_SHADER_CACHE_FAST_WRITE)",
        if fast {
            "written without a flush of the disk each, ended with a checksum their reads check"
        } else {
            "flushed to the disk each before they are kept"
        }
    );
    if fast { Durability::Checked } else { Durability::SyncEach }
}

/// The entries' encoding ([`encode`], [`decode`]), raised whenever it changes: part of
/// every key in place of this file's text, so an edit here that leaves the encoding as it was
/// keeps every translation.
const FORMAT: u32 = 1;

/// What identifies this translator where no manifest holds: the BLAKE3 of its core sources
/// (`clancy_shader::sources`: the rules by hash are not among them, each program's key takes
/// its own, [`cached`]), of the entries' [`FORMAT`] and of every setting the translation runs
/// with on this host (`clancy_shader::emit::key::host_settings`: the GPU as the device told the
/// translator, the view heap's limits, the clean-up passes, the loop limit and every `CLANCY_`
/// switch a translation reads).
fn build() -> &'static [u8; 32] {
    static BUILD: OnceLock<[u8; 32]> = OnceLock::new();
    BUILD.get_or_init(|| {
        let limit = clancy_shader::emit::loop_limit();
        if limit != clancy_shader::emit::DEFAULT_LOOP_LIMIT {
            tracing::info!(
                limit,
                "CLANCY_SHADER_LOOP_LIMIT: translated loops stop sooner"
            );
        }
        let mut hash = blake3::Hasher::new();
        for source in clancy_shader::sources() {
            // A checkout with CRLF line ends builds the same code; it must get the same
            // key. Sources without '\r' hash exactly as before.
            let source = lf_line_ends(source);
            hash.update(&(source.len() as u64).to_le_bytes());
            hash.update(source.as_bytes());
        }
        hash.update(&FORMAT.to_le_bytes());
        hash.update(host_settings().as_bytes());
        *hash.finalize().as_bytes()
    })
}

/// The host's translation settings (`clancy_shader::emit::key::host_settings`), read once the
/// view heap's limits are known: they differ by host GPU (`descriptor::host::probe_view_limit`),
/// and a translation cached with another clamp must not be served.
fn host_settings() -> &'static str {
    static SETTINGS: OnceLock<String> = OnceLock::new();
    SETTINGS.get_or_init(|| {
        crate::descriptor::host::probe_view_limit();
        clancy_shader::emit::key::host_settings()
    })
}

/// Where the manifest holds on this host, the part of every key it gives (its baseline, the
/// host's signature and [`FORMAT`]); `None` keys every program on the sources ([`build`]).
/// Read once, and said once in the log, with why where it does not hold. With it, the name of
/// the profile this host matched: a program's epoch is the one for that profile.
fn manifest_base() -> Option<&'static ([u8; 32], String)> {
    static BASE: OnceLock<Option<([u8; 32], String)>> = OnceLock::new();
    BASE.get_or_init(|| {
        use clancy_shader::emit::key;
        let m = key::manifest();
        let settings = host_settings();
        let signature = key::signature_of(settings);
        let base = base_for(m, key::sources_digest(), &signature);
        let profile = m.profiles.iter().find(|p| p.signature == signature);
        match (&base, profile) {
            (Some(_), Some(profile)) => tracing::info!(
                epoch = m.epoch,
                profile = %profile.name,
                programs = m.programs.len(),
                "shader cache: translations keyed by the translator's version (the release check's manifest holds here)"
            ),
            _ if !key::manifest_is_current() => tracing::info!(
                "shader cache: translations keyed by the translator's sources (no release check was made for this build)"
            ),
            _ => tracing::info!(
                settings,
                "shader cache: translations keyed by the translator's sources (the release check did not translate for this host's settings)"
            ),
        }
        base.zip(profile.map(|p| p.name.clone()))
    })
    .as_ref()
}

/// [`manifest_base`] of the manifest `m` for a build whose sources digest is `sources`, on a
/// host of the signature `signature`.
fn base_for(m: &clancy_shader::emit::key::Manifest, sources: &str, signature: &str) -> Option<[u8; 32]> {
    if !m.holds_for(sources, signature) {
        return None;
    }
    let mut hash = blake3::Hasher::new();
    hash.update(b"clancy translation by epoch\0");
    hash.update(m.baseline.as_bytes());
    hash.update(&[0]);
    hash.update(signature.as_bytes());
    hash.update(&[0]);
    hash.update(&FORMAT.to_le_bytes());
    Some(*hash.finalize().as_bytes())
}

/// The translator's part of a program's key where a manifest holds: its base ([`base_for`]) and
/// the epoch of the program's last change. Not the sources: a program whose output no run saw
/// change keeps its key through every edit to them.
fn by_epoch(base: &[u8; 32], epoch: u32) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(base);
    hash.update(&epoch.to_le_bytes());
    *hash.finalize().as_bytes()
}

/// The translator's part of `container`'s key and the digest of the rules that apply to it:
/// by its epoch where the manifest holds on this host and lists the program (the rules without
/// the scoped sources' text, which the release check translated with), by the sources
/// ([`build`]) and the rules with that text anywhere else.
fn translator_key(container: &[u8]) -> ([u8; 32], [u8; 32]) {
    use clancy_shader::emit::{self, key};
    if let Some((base, profile)) = manifest_base()
        && let Some(epoch) = key::manifest().epoch_for(key::program_hash(container), profile)
    {
        return (by_epoch(base, epoch), emit::rules_for_versioned(container));
    }
    (*build(), emit::rules_for(container))
}

/// The digest of a translation as the cache keeps it: what the release tool compares between
/// runs (`clancy shader-manifest`), so any change to an entry is a change of the program's
/// output.
pub fn entry_digest(shader: &HostShader) -> [u8; 32] {
    *blake3::hash(&encode(shader)).as_bytes()
}

/// `source` with every CRLF made LF, borrowed when it has none: the cache key must not
/// depend on how the checkout stored line ends.
fn lf_line_ends(source: &str) -> std::borrow::Cow<'_, str> {
    if source.contains("\r\n") {
        std::borrow::Cow::Owned(source.replace("\r\n", "\n"))
    } else {
        std::borrow::Cow::Borrowed(source)
    }
}

/// The translation of a console shader container, from the cache when
/// there is one.
pub(crate) fn host_shader(container: &[u8]) -> Result<HostShader, String> {
    host_shader_in(CACHE.get(), container, false)
}

/// The quad mask variant of a pixel program's translation
/// (`clancy_shader::emit::translate_quad_masked`), from the cache when there
/// is one: an entry of its own, beside the program's translation.
pub(crate) fn host_shader_quad_masked(container: &[u8]) -> Result<HostShader, String> {
    host_shader_in(CACHE.get(), container, true)
}

/// [`host_shader`] (with `quad`, [`host_shader_quad_masked`]) from `cache`, or translated
/// without one with `None`: the same translator, the same bytes, only not looked up nor kept.
pub(crate) fn host_shader_in(cache: Option<&Cache>, container: &[u8], quad: bool) -> Result<HostShader, String> {
    let translate = move |c: &[u8]| {
        let done = if quad { clancy_shader::emit::translate_quad_masked(c) } else { clancy_shader::emit::translate(c) };
        done.map_err(|e| e.to_string())
    };
    let id = if quad { "shader-quad-mask.dxil" } else { "shader.dxil" };
    match cache {
        Some(cache) => {
            let (translator, rules) = translator_key(container);
            cached(
                cache,
                id,
                &translator,
                clancy_shader::emit::host_uses_wave32(),
                clancy_shader::emit::differs_by_diagnostics(container),
                &rules,
                container,
                translate,
            )
        }
        None => translate(container),
    }
}

/// The cache entry's converter: the translator's key, host wave mode, diagnostics mark,
/// rules and container in ([`KEYED`] bytes before the container), the encoded
/// translation out. `ran` tells a miss from a hit.
struct Translate<F> {
    /// The converter's name: the translation or its quad mask variant.
    id: &'static str,
    translate: F,
    ran: AtomicBool,
}

impl<F: Fn(&[u8]) -> Result<HostShader, String> + Send + Sync> Converter for Translate<F> {
    fn id(&self) -> &'static str {
        self.id
    }
    fn version(&self) -> u32 {
        // Version 1 did not distinguish translations made for 32-lane hosts.
        2
    }
    fn convert(&self, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.ran.store(true, Ordering::Relaxed);
        let shader = (self.translate)(&input[KEYED..]).map_err(anyhow::Error::msg)?;
        let _zone = clancy_tracy::zone!("shader cache: encode");
        Ok(encode(&shader))
    }
}

/// The key's bytes before the container: the translator's key ([`translator_key`]), the
/// host wave mode, the diagnostics mark and the rules.
const KEYED: usize = 32 + 1 + 1 + 32;

/// `diagnostics`: whether this build's translation of the container is one a
/// build without the diagnostics feature does not make
/// (`clancy_shader::emit::differs_by_diagnostics`). Only those entries are
/// kept apart: every other translation is the same in both builds, which
/// share them. `rules`: the digest of the rules by hash that apply to the
/// container's program (`clancy_shader::emit::rules_for`).
// Every input of the cache key, as the callers hold them.
#[allow(clippy::too_many_arguments)]
fn cached(
    cache: &Cache,
    id: &'static str,
    translator: &[u8; 32],
    wave32: bool,
    diagnostics: bool,
    rules: &[u8; 32],
    container: &[u8],
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
) -> Result<HostShader, String> {
    let input = [&translator[..], &[u8::from(wave32)], &[u8::from(diagnostics)], &rules[..], container].concat();
    debug_assert_eq!(input.len(), KEYED + container.len());
    let converter = Translate {
        id,
        translate,
        ran: AtomicBool::new(false),
    };
    for _ in 0..2 {
        let path = cache
            .get_or_convert(&converter, &input)
            .map_err(|e| format!("{e:#}"))?;
        // An entry cut short (a crash of the system or a power loss after it was written) is
        // refused here: by its trailer, or by `decode` (a short read, or zeros where the
        // trailer was, past the encoding's end).
        let read = {
            let _zone = clancy_tracy::zone!("shader cache: read");
            match clancy_pipeline::read_entry(&path) {
                Ok(Entry::Output(b)) => decode(&b),
                Ok(Entry::Torn) => {
                    let torn = TORN.fetch_add(1, Ordering::Relaxed) + 1;
                    if torn == 1 {
                        tracing::warn!(
                            path = %path.display(),
                            "shader cache: an entry fails its checksum, a write cut short by a crash of the \
                             system or a power loss; translated again (said once)"
                        );
                    }
                    None
                }
                Err(_) => None,
            }
        };
        if let Some(shader) = read {
            let (counter, what) = if converter.ran.load(Ordering::Relaxed) {
                (&MISSES, "translated and cached")
            } else {
                (&HITS, "from the cache")
            };
            counter.fetch_add(1, Ordering::Relaxed);
            tracing::trace!(path = %path.display(), "shader cache: {what}");
            return Ok(shader);
        }
        tracing::debug!(path = %path.display(), "shader cache: entry unreadable, translated again");
        let _ = std::fs::remove_file(&path);
    }
    MISSES.fetch_add(1, Ordering::Relaxed);
    (converter.translate)(container)
}

const MAGIC: &[u8; 4] = b"VSH1";
const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn root_type(code: u32) -> RootType {
    match code {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        x => RootType::Other(x - 6),
    }
}

/// Little-endian words and length-prefixed lists.
fn encode(s: &HostShader) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, s.dxil.len() as u32);
    out.extend(&s.dxil);
    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
            word(&mut out, v);
        }
    }
    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }
    word(&mut out, s.static_samplers.len() as u32);
    for t in &s.static_samplers {
        let [u, v, w] = t.address;
        let words = [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ];
        for v in words {
            word(&mut out, v);
        }
    }
    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        for value in [
            u32::from(view.table_slot),
            u32::from(view.constant_slot),
            view.constant_dword,
            view.byte_offset,
            u32::from(view.shift),
        ] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.half_views.len() as u32);
    for &(slot, dword) in &s.half_views {
        word(&mut out, u32::from(slot));
        word(&mut out, dword);
    }
    word(&mut out, s.half_accesses);
    for n in s.lds_meetings {
        word(&mut out, n);
    }
    word(&mut out, s.constant_reads.len() as u32);
    for &(slot, dword, end, computed) in &s.constant_reads {
        for value in [u32::from(slot), dword, end, computed] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.slot_views.len() as u32);
    for &(slot, entry) in &s.slot_views {
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
    }
    out
}

fn decode(bytes: &[u8]) -> Option<HostShader> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
    }
    let mut r = Reader(bytes);
    if r.take(4)? != MAGIC {
        return None;
    }
    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;
    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: u8::try_from(r.word()?).ok()?,
            root: root_type(r.word()?),
            dword: r.word()?,
        });
    }
    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }
    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }
    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;
    let n = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        root_indexed_views.push(RootIndexedView {
            table_slot: u8::try_from(r.word()?).ok()?,
            constant_slot: u8::try_from(r.word()?).ok()?,
            constant_dword: r.word()?,
            byte_offset: r.word()?,
            shift: u8::try_from(r.word()?).ok().filter(|&s| s < 32)?,
        });
    }
    let n = r.word()? as usize;
    let mut half_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        half_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let half_accesses = r.word()?;
    let lds_meetings = [r.word()?, r.word()?];
    let n = r.word()? as usize;
    let mut constant_reads = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        constant_reads.push((u8::try_from(r.word()?).ok()?, r.word()?, r.word()?, r.word()?));
    }
    let n = r.word()? as usize;
    let mut slot_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        slot_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    r.0.is_empty().then_some(HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_indexed_views,
        half_views,
        half_accesses,
        lds_meetings,
        constant_reads,
        slot_views,
    })
}

#[cfg(test)]
#[path = "../../clancy-shader/tests/page_boundaries/dispatch.rs"]
mod page_boundary;

#[cfg(test)]
#[test]
#[ignore = "requires D3D12 with shader model 6.6"]
fn page_boundary_shader_cache_replays_dispatch() {
    use clancy_shader::emit::{self, host::Host};

    let host = Host::new().expect("D3D12 host");
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("clancy-shader-boundary-{}-{unique}", std::process::id()));
    let cache = Cache::open(&dir).expect("create empty shader cache");
    let lookup = |cache: &Cache, container: &[u8], translate: fn(&[u8]) -> Result<HostShader, String>| {
        let build = build();
        cached(
            cache,
            "shader.dxil",
            build,
            emit::host_uses_wave32(),
            emit::differs_by_diagnostics(container),
            &emit::rules_for(container),
            container,
            translate,
        )
        .expect("load shader translation")
    };

    let before = counts();
    page_boundary::resident_boundary_load(&host, |container| {
        lookup(&cache, container, |bytes| emit::translate(bytes).map_err(|e| e.to_string()))
    });
    assert_eq!(counts(), (before.0, before.1 + 1), "cold dispatch must translate");

    let cache = Cache::open(&dir).expect("reopen populated shader cache");
    page_boundary::resident_boundary_load(&host, |container| {
        lookup(&cache, container, |_| panic!("disk cache did not serve the translation"))
    });
    assert_eq!(counts(), (before.0 + 1, before.1 + 1), "warm dispatch must load from disk");
    std::fs::remove_dir_all(dir).expect("remove test shader cache");
}

#[cfg(test)]
#[test]
fn scoped_rules_invalidation_preserves_unaffected_cache_entries() {
    use std::sync::atomic::AtomicUsize;

    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("clancy-shader-scoped-{}-{unique}", std::process::id()));
    let cache = Cache::open(&dir).expect("open scoped cache");

    let stub = |tag: u8| -> HostShader {
        HostShader {
            stage: HwStage::Cs,
            dxil: vec![0x44, 0x58, 0x42, 0x43, tag],
            user_data: Vec::new(),
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: Vec::new(),
            root_srvs: Vec::new(),
            root_uavs: Vec::new(),
            root_indexed_views: Vec::new(),
            half_views: Vec::new(),
            half_accesses: 0,
            lds_meetings: [0, 0],
            constant_reads: Vec::new(),
            slot_views: Vec::new(),
        }
    };

    let build_digest = [0xAAu8; 32];
    let containers: [&[u8]; 4] = [
        b"bucket-rayquery",
        b"bucket-alike",
        b"bucket-own-bits",
        b"bucket-plain",
    ];
    let base_rules: [[u8; 32]; 4] = [[1u8; 32], [2u8; 32], [3u8; 32], [0u8; 32]];

    let run_pass = |rules: &[[u8; 32]; 4]| -> usize {
        let misses = AtomicUsize::new(0);
        for (i, &c) in containers.iter().enumerate() {
            let tag = i as u8;
            let got = cached(&cache, "shader.dxil", &build_digest, true, false, &rules[i], c, |_| {
                misses.fetch_add(1, Ordering::Relaxed);
                Ok(stub(tag))
            })
            .expect("cached lookup");
            assert_eq!(got.dxil, vec![0x44, 0x58, 0x42, 0x43, tag]);
        }
        misses.load(Ordering::Relaxed)
    };

    // Cold pass: all 4 entries miss.
    assert_eq!(run_pass(&base_rules), 4);
    // Warm pass: all 4 hit on disk.
    assert_eq!(run_pass(&base_rules), 0);

    // Independent change in each scoped bucket invalidates only that 1 entry; 3 remain warm.
    for bucket in 0..3 {
        let mut mutated = base_rules;
        mutated[bucket][0] ^= 0xFF;
        assert_eq!(run_pass(&mutated), 1, "bucket {bucket} flip must miss exactly 1 entry");
        // Immediate replay with the mutated rules is 100% warm again.
        assert_eq!(run_pass(&mutated), 0);
    }

    // Aux-only edit leaves both `build_digest` and `rules` unchanged: 0 misses.
    assert_eq!(run_pass(&base_rules), 0);
    std::fs::remove_dir_all(dir).expect("remove test scoped cache");
}

#[cfg(test)]
#[test]
fn an_entry_cut_short_is_translated_again_under_either_durability() {
    use std::sync::atomic::AtomicUsize;

    let stub = |tag: u8| HostShader {
        stage: HwStage::Ps,
        dxil: vec![0x44, 0x58, 0x42, 0x43, tag, 0, 0, 0],
        user_data: vec![UserData { index: 2, slot: 1, root: RootType::Table, dword: 3 }],
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: vec![4],
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        root_indexed_views: Vec::new(),
        half_views: Vec::new(),
        half_accesses: 0,
        lds_meetings: [0, 0],
        constant_reads: Vec::new(),
        slot_views: Vec::new(),
    };
    for durability in [Durability::SyncEach, Durability::Checked] {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("clancy-shader-cut-{}-{unique}", std::process::id()));
        let cache = Cache::open(&dir).expect("open cache").with_durability(durability);
        let translations = AtomicUsize::new(0);
        let look = |container: &[u8], tag: u8| {
            cached(&cache, "shader.dxil", &[7; 32], false, false, &[0; 32], container, |_| {
                translations.fetch_add(1, Ordering::Relaxed);
                Ok(stub(tag))
            })
            .expect("translation")
        };
        assert_eq!(look(b"program", 1), stub(1));
        let n = translations.load(Ordering::Relaxed);
        assert_eq!(look(b"program", 9), stub(1), "{durability:?}: a hit");
        assert_eq!(translations.load(Ordering::Relaxed), n);
        let entry = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .flat_map(|d| std::fs::read_dir(d.path()).unwrap().filter_map(Result::ok))
            .map(|e| e.path())
            .find(|p| p.is_file())
            .expect("the entry on disk");
        let whole = std::fs::read(&entry).unwrap();
        // The entry's pages lost after it was published: all of it, its first part, its last
        // part (the trailer with it under `Checked`), or the system kept only a short file.
        let half = whole.len() / 2;
        let cuts: [Vec<u8>; 4] = [
            vec![0; whole.len()],
            [vec![0; half], whole[half..].to_vec()].concat(),
            [whole[..half].to_vec(), vec![0; whole.len() - half]].concat(),
            whole[..whole.len() - 3].to_vec(),
        ];
        for (k, cut) in cuts.iter().enumerate() {
            std::fs::write(&entry, cut).unwrap();
            let before = translations.load(Ordering::Relaxed);
            assert_eq!(look(b"program", 2 + k as u8), stub(2 + k as u8), "{durability:?}: cut {k}");
            assert_eq!(translations.load(Ordering::Relaxed), before + 1, "{durability:?}: cut {k} translated again");
            // Kept again, whole: the next look is a hit.
            assert_eq!(look(b"program", 99), stub(2 + k as u8), "{durability:?}: cut {k} kept again");
        }
        std::fs::remove_dir_all(dir).expect("remove test cache");
    }
}

#[cfg(test)]
#[test]
fn an_entry_of_1_10_is_a_hit_for_the_checked_cache_and_stays_as_it_is() {
    use std::sync::atomic::AtomicUsize;

    let stub = HostShader {
        stage: HwStage::Cs,
        dxil: vec![0x44, 0x58, 0x42, 0x43, 1, 2, 3],
        user_data: vec![UserData { index: 0, slot: 2, root: RootType::Table, dword: 1 }],
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: Vec::new(),
        root_srvs: vec![3],
        root_uavs: Vec::new(),
        root_indexed_views: Vec::new(),
        half_views: Vec::new(),
        half_accesses: 0,
        lds_meetings: [0, 0],
        constant_reads: Vec::new(),
        slot_views: vec![(4, 9)],
    };
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("clancy-shader-110-{}-{unique}", std::process::id()));
    let translations = AtomicUsize::new(0);
    let look = |cache: &Cache| {
        cached(cache, "shader.dxil", &[5; 32], false, false, &[0; 32], b"program of 1.10", |_| {
            translations.fetch_add(1, Ordering::Relaxed);
            Ok(stub.clone())
        })
        .expect("translation")
    };
    // Written as 1.10 writes it: flushed, no checksum.
    let old = Cache::open(&dir).expect("open cache");
    assert_eq!(look(&old), stub);
    let entry = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .flat_map(|d| std::fs::read_dir(d.path()).unwrap().filter_map(Result::ok))
        .map(|e| e.path())
        .find(|p| p.is_file())
        .expect("the entry on disk");
    let as_written = std::fs::read(&entry).unwrap();
    assert_eq!(as_written, encode(&stub), "1.10's format: the encoding alone");
    // Read by this build's cache, which writes the checksum: a hit, not translated again, and
    // the entry not written again.
    let new = Cache::open(&dir).expect("reopen cache").with_durability(Durability::Checked);
    assert_eq!(look(&new), stub);
    assert_eq!(translations.load(Ordering::Relaxed), 1);
    assert_eq!(std::fs::read(&entry).unwrap(), as_written);
    std::fs::remove_dir_all(dir).expect("remove test cache");
}

#[cfg(test)]
#[test]
fn an_entry_of_1_10_never_ends_in_the_checksum_mark() {
    // The encoding ends in the count of its slot views (0: four zero bytes) or in the last
    // one's (slot as a word, entry): the slot's word has its three high bytes zero, so the
    // eight last bytes can never be the mark's, whatever the entry.
    const MARK: &[u8; 8] = b"CLYCHK1\0";
    let mark_tail = u32::from_le_bytes([MARK[4], MARK[5], MARK[6], MARK[7]]);
    let base = HostShader {
        stage: HwStage::Ps,
        dxil: MARK.to_vec(),
        user_data: Vec::new(),
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        root_indexed_views: Vec::new(),
        half_views: Vec::new(),
        half_accesses: 0,
        lds_meetings: [0, 0],
        constant_reads: Vec::new(),
        slot_views: Vec::new(),
    };
    let mut shapes = vec![base.clone()];
    for slot in 0..=u8::MAX {
        for entry in [0, 1, mark_tail, u32::MAX] {
            shapes.push(HostShader { slot_views: vec![(0, 0), (slot, entry)], ..base.clone() });
        }
    }
    for shader in &shapes {
        let bytes = encode(shader);
        assert!(!bytes.ends_with(MARK), "{:?}", shader.slot_views);
        assert_eq!(decode(&bytes).as_ref(), Some(shader));
    }
}

#[cfg(test)]
mod tests {
    use super::{base_for, by_epoch, lf_line_ends};
    use clancy_shader::emit::key::{Manifest, Profile};

    const P: u64 = 0x0123_4567_89ab_cdef;
    const Q: u64 = 0x1111_2222_3333_4444;

    /// A manifest made for the sources `sources`, with the profiles `amd` and `nvidia` and the
    /// programs given.
    fn manifest(sources: &str, programs: &[(u64, u32)]) -> Manifest {
        Manifest {
            sources: sources.into(),
            baseline: "b0".into(),
            epoch: programs.iter().map(|p| p.1).max().unwrap_or(0),
            profiles: vec![
                Profile { name: "amd".into(), signature: "sig-amd".into(), settings: "amd=1".into() },
                Profile { name: "nvidia".into(), signature: "sig-nv".into(), settings: "nvidia=1".into() },
            ],
            programs: programs.to_vec(),
            by_profile: Default::default(),
        }
    }

    /// The translator's part of `program`'s key as [`super::translator_key`] makes it, `None`
    /// where it keys on the sources.
    fn key(m: &Manifest, sources: &str, signature: &str, program: u64) -> Option<[u8; 32]> {
        let base = base_for(m, sources, signature)?;
        let profile = m.profiles.iter().find(|p| p.signature == signature)?;
        Some(by_epoch(&base, m.epoch_for(program, &profile.name)?))
    }

    #[test]
    fn a_change_in_one_profile_keeps_the_others_keys() {
        let before = manifest("s1", &[(P, 3), (Q, 0)]);
        let mut after = manifest("s2", &[(P, 3), (Q, 0)]);
        after.by_profile.insert(P, vec![("nvidia".into(), 4)]);
        after.epoch = 4;
        // On the AMD host both keep their keys; on the NVIDIA host P alone has a new one.
        assert_eq!(key(&after, "s2", "sig-amd", P), key(&before, "s1", "sig-amd", P));
        assert_eq!(key(&after, "s2", "sig-amd", Q), key(&before, "s1", "sig-amd", Q));
        assert_ne!(key(&after, "s2", "sig-nv", P), key(&before, "s1", "sig-nv", P));
        assert_eq!(key(&after, "s2", "sig-nv", Q), key(&before, "s1", "sig-nv", Q));
    }

    #[test]
    fn an_unchanged_program_keeps_its_key_through_an_edit_to_the_sources() {
        // The release before and the one after: other sources, each checked by its own run,
        // which found P unchanged.
        let before = manifest("s1", &[(P, 0), (Q, 0)]);
        let after = manifest("s2", &[(P, 0), (Q, 1)]);
        let k = key(&before, "s1", "sig-amd", P).expect("the manifest holds");
        assert_eq!(key(&after, "s2", "sig-amd", P), Some(k));
        // On each host its own.
        assert_ne!(key(&after, "s2", "sig-nv", P), Some(k));
    }

    #[test]
    fn a_program_whose_output_changed_gets_a_new_key() {
        let before = manifest("s1", &[(P, 0), (Q, 0)]);
        let after = manifest("s2", &[(P, 0), (Q, 1)]);
        let k = key(&before, "s1", "sig-amd", Q).expect("the manifest holds");
        let changed = key(&after, "s2", "sig-amd", Q).expect("the manifest holds");
        assert_ne!(k, changed);
        // And once more at the next change.
        let later = manifest("s3", &[(P, 0), (Q, 2)]);
        assert_ne!(key(&later, "s3", "sig-amd", Q), Some(changed));
        // A series begun again meets none of the earlier one's keys.
        let again = Manifest { baseline: "b1".into(), ..before.clone() };
        assert_ne!(key(&again, "s1", "sig-amd", P), key(&before, "s1", "sig-amd", P));
    }

    #[test]
    fn the_sources_key_where_the_manifest_does_not_hold() {
        let m = manifest("s1", &[(P, 0)]);
        // Another build's sources: an edit no run checked.
        assert_eq!(base_for(&m, "s2", "sig-amd"), None);
        // A host whose settings no profile has.
        assert_eq!(base_for(&m, "s1", "sig-intel"), None);
        // A program outside the corpus.
        assert!(base_for(&m, "s1", "sig-amd").is_some());
        assert_eq!(key(&m, "s1", "sig-amd", Q), None);
        // No run yet, or a damaged manifest.
        assert_eq!(base_for(&Manifest::default(), "", ""), None);
        assert_eq!(base_for(&Manifest::parse("format 1\nsources s1\nbogus line\n"), "s1", "sig-amd"), None);
    }

    #[test]
    fn crlf_sources_hash_like_lf_ones() {
        assert_eq!(lf_line_ends("a\r\nb\r\n"), "a\nb\n");
        assert!(matches!(lf_line_ends("a\nb\n"), std::borrow::Cow::Borrowed(_)));
        assert_eq!(lf_line_ends("a\rb"), "a\rb");
    }

    #[test]
    fn a_switch_on_unless_off_is_off_only_for_an_off_word() {
        use std::ffi::OsStr;
        let on = |v: Option<&str>| super::on_unless_off("CLANCY_TEST_SWITCH", v.map(OsStr::new));
        for off in ["0", "off", "FALSE", " no ", "Off"] {
            assert!(!on(Some(off)), "{off:?}");
        }
        for value in [None, Some(""), Some("1"), Some("on"), Some("YES"), Some("maybe")] {
            assert!(on(value), "{value:?}");
        }
    }
}
