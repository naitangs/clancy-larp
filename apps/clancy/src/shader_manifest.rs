//! The release check of the shader cache's key (docs/shader-cache.md): every shader container
//! of the game is translated for each host profile this tool can stand in for, each program's
//! output compared with what the last run made, and the manifest the cache keys on written
//! (`clancy_shader::emit::key`), with the epoch at which each program's output last changed.
//!
//! A profile is the translator's view of a host: the settings the host device gives it (wave
//! size, vendor, RDNA 2, view heap), set here as the layer sets them on such a host. Everything
//! else a translation reads is in `key::host_settings` too, so a real host whose settings come
//! out the same as a profile's translates every program exactly as the profile did here; one
//! whose do not keys on the translator's sources.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clancy_shader::emit::key::{self, Manifest, Profile};
use clancy_shader::{Container, HwStage};

use crate::shader::{MAX_FILE, sources};

/// A host the translator can be told it runs on.
pub(crate) struct HostProfile {
    pub name: &'static str,
    /// Which cards it stands for, for the summary.
    pub cards: &'static str,
    /// `WaveLaneCountMax` (`set_host_max_wave`).
    pub wave: u32,
    pub amd: bool,
    /// The RX 6000 workarounds (`set_host_rdna2`).
    pub rdna2: bool,
    pub nvidia: bool,
    /// The views of every host view heap (`descriptor::host::probe_view_limit`): 2^21 where the
    /// card takes them and the replacement shaders have their wide build, else 1,000,000.
    pub views: u32,
}

/// The profiles checked, as the layer's log reports such hosts (`host device: wave lanes`,
/// `host view heaps`). Windows only: under Wine the translator's defaults differ
/// (`emit::on_wine`), read once by the process, which this tool cannot stand in for.
pub(crate) const PROFILES: &[HostProfile] = &[
    HostProfile {
        name: "amd",
        cards: "AMD RX 7000 and RX 9000 (waves of 32 to 64, 2,097,152 views)",
        wave: 64,
        amd: true,
        rdna2: false,
        nvidia: false,
        views: 1 << 21,
    },
    HostProfile {
        name: "amd-rdna2",
        cards: "AMD RX 6000 (the RDNA 2 workarounds, otherwise as amd)",
        wave: 64,
        amd: true,
        rdna2: true,
        nvidia: false,
        views: 1 << 21,
    },
    HostProfile {
        name: "nvidia",
        cards: "NVIDIA (waves of 32, view heaps capped at 1,000,000)",
        wave: 32,
        amd: false,
        rdna2: false,
        nvidia: true,
        views: 1_000_000,
    },
    HostProfile {
        name: "intel",
        cards: "Intel Arc (waves of 32, view heaps of 1,000,000: not measured on a card)",
        wave: 32,
        amd: false,
        rdna2: false,
        nvidia: false,
        views: 1_000_000,
    },
];

/// Tells the translator it runs on `p`, as the layer does when it makes such a host's device
/// (`clancy-gpu` `host.rs`, `descriptor::host::probe_view_limit`), on Windows.
pub(crate) fn stand_in_for(p: &HostProfile) {
    use clancy_shader::emit;
    emit::set_host_max_wave(p.wave);
    emit::set_host_amd(p.amd);
    emit::set_host_rdna2(p.rdna2);
    emit::set_host_nvidia(p.nvidia);
    emit::set_single_return(false);
    clancy_hle::translate_as_host(p.views - 1);
}

/// The variables a translation reads besides the host's device: a profile is checked with each
/// at its default, as players run.
fn translation_variables() -> impl Iterator<Item = &'static str> {
    clancy_shader::SWITCHES.iter().copied().chain([
        "CLANCY_CLAMP_HDR",
        "CLANCY_NO_LIVE_QUADS",
        "CLANCY_RT_OMM",
        "CLANCY_RT_OMM_REPLACE",
        "CLANCY_HOST_FLOAT",
    ])
}

/// The deduplicated corpus: every container found under `paths`, by program hash, in order.
pub(crate) fn corpus(paths: &[PathBuf], limit: Option<usize>) -> Result<Vec<(u64, Vec<u8>)>> {
    let mut found = BTreeMap::new();
    for root in paths {
        for entry in walkdir::WalkDir::new(root).sort_by_file_name().into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() || entry.metadata().map_or(0, |m| m.len()) > MAX_FILE {
                continue;
            }
            let Ok(data) = std::fs::read(entry.path()) else { continue };
            for source in sources(&data) {
                let Some(bytes) = source.bytes() else { continue };
                if Container::parse(&bytes).is_err() {
                    continue;
                }
                found.entry(key::program_hash(&bytes)).or_insert_with(|| bytes.into_owned());
            }
        }
    }
    let mut corpus: Vec<_> = found.into_iter().collect();
    if let Some(n) = limit {
        corpus.truncate(n);
    }
    Ok(corpus)
}

/// The digest of what the shader cache keeps for `container` on the host the translator was
/// told of: its translation, and for a pixel program its quad mask variant (asked only of a
/// pixel program that translates, `clancy-gpu` `Shader::quad_translated`). A translation that
/// fails counts as one output whatever the error says (nothing is cached for it); one that
/// panics as another.
pub(crate) fn output_digest(container: &[u8]) -> u64 {
    use clancy_shader::emit;
    let put = |hash: &mut blake3::Hasher, r: Result<emit::HostShader, clancy_shader::ShaderError>| match r {
        Ok(shader) => {
            hash.update(b"ok");
            hash.update(&clancy_gpu::shader_cache::entry_digest(&shader));
        }
        Err(_) => {
            hash.update(b"error");
        }
    };
    let mut hash = blake3::Hasher::new();
    let first = emit::translate(container);
    let pixel = first.as_ref().is_ok_and(|s| s.stage == HwStage::Ps);
    put(&mut hash, first);
    if pixel {
        hash.update(b"quad");
        put(&mut hash, emit::translate_quad_masked(container));
    }
    u64::from_be_bytes(hash.finalize().as_bytes()[..8].try_into().expect("8 bytes"))
}

/// A digest that stands for a translation that panicked.
const PANICKED: u64 = 0x7061_6e69_6363_6564;

/// [`output_digest`] of every container of `corpus` on `jobs` threads, in the corpus's order.
pub(crate) fn digests(corpus: &[(u64, Vec<u8>)], jobs: usize) -> Vec<(u64, u64)> {
    let out = Mutex::new(vec![0u64; corpus.len()]);
    let next = AtomicUsize::new(0);
    // A worker whose translation panicked stops (its thread's translation state may be left
    // as the panic found it) and another takes its place.
    while next.load(Ordering::Relaxed) < corpus.len() {
        std::thread::scope(|s| {
            for _ in 0..jobs.max(1) {
                s.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some((_, container)) = corpus.get(i) else { return };
                        let digest = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| output_digest(container)));
                        let panicked = digest.is_err();
                        lock(&out)[i] = digest.unwrap_or(PANICKED);
                        if panicked {
                            return;
                        }
                    }
                });
            }
        });
    }
    let out = out.into_inner().unwrap_or_else(|e| e.into_inner());
    corpus.iter().map(|(p, _)| *p).zip(out).collect()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A profile's digests file: `<program> <output digest>` a line, 16 hex digits each.
fn render_digests(name: &str, digests: &[(u64, u64)]) -> String {
    let mut out = format!(
        "# What each program of the corpus translates to for the profile {name}: written by\n\
         # `clancy shader-manifest`, never by hand (docs/shader-cache.md).\n"
    );
    for (program, digest) in digests {
        out.push_str(&format!("{program:016x} {digest:016x}\n"));
    }
    out
}

fn parse_digests(text: &str) -> BTreeMap<u64, u64> {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let (p, d) = l.trim().split_once(' ')?;
            Some((u64::from_str_radix(p, 16).ok()?, u64::from_str_radix(d, 16).ok()?))
        })
        .collect()
}

/// One profile's run: its name, signature, settings and digests.
pub(crate) struct Run {
    pub profile: Profile,
    pub digests: Vec<(u64, u64)>,
}

/// The manifest that follows `previous` (the last one written, `Default` for none: this run
/// is the series' baseline) given this run's profiles and the digests each profile had before
/// (`before`, by profile name; none for a profile never run). A program whose output changed
/// gets this run's epoch in the profiles where it changed, and keeps its epoch in the others
/// (a change made for one vendor's cards keys only their translations again); one new to the
/// corpus after the baseline gets it in every profile (it had no key of the series yet, and a
/// program dropped and found again may have had one). Where every profile run has the same
/// epoch for a program, that is its common epoch and it has none by profile. The programs
/// changed in any profile are returned.
pub(crate) fn next_manifest(
    previous: &Manifest,
    sources: &str,
    runs: &[Run],
    before: &BTreeMap<String, BTreeMap<u64, u64>>,
) -> (Manifest, BTreeSet<u64>) {
    let baseline = previous.baseline.is_empty();
    // The profiles each program's output changed in.
    let mut changed_in: BTreeMap<u64, BTreeSet<&str>> = BTreeMap::new();
    if !baseline {
        for run in runs {
            let Some(old) = before.get(&run.profile.name) else { continue };
            for (program, digest) in &run.digests {
                if old.get(program).is_some_and(|d| d != digest) {
                    changed_in.entry(*program).or_default().insert(&run.profile.name);
                }
            }
        }
    }
    let programs: BTreeSet<u64> = runs.iter().flat_map(|r| r.digests.iter().map(|d| d.0)).collect();
    let new: BTreeSet<u64> = if baseline {
        BTreeSet::new()
    } else {
        programs.iter().copied().filter(|p| previous.epoch_of(*p).is_none()).collect()
    };
    let changed: BTreeSet<u64> = changed_in.keys().copied().chain(new.iter().copied()).collect();
    let epoch = if changed.is_empty() { previous.epoch } else { previous.epoch + 1 };
    let names: Vec<&str> = runs.iter().map(|r| r.profile.name.as_str()).collect();
    let mut listed = Vec::with_capacity(programs.len());
    let mut by_profile = BTreeMap::new();
    for &p in &programs {
        if new.contains(&p) {
            listed.push((p, epoch));
            continue;
        }
        // Each profile's epoch for the program: this run's where it changed there, else the one
        // it had.
        let own: Vec<(&str, u32)> = names
            .iter()
            .map(|&name| {
                let moved = changed_in.get(&p).is_some_and(|s| s.contains(name));
                (name, if moved { epoch } else { previous.epoch_for(p, name).unwrap_or(0) })
            })
            .collect();
        let common = previous.epoch_of(p).unwrap_or(0);
        let common = match own.first() {
            Some(&(_, first)) if own.iter().all(|&(_, e)| e == first) => first,
            _ => common,
        };
        listed.push((p, common));
        let apart: Vec<(String, u32)> = own.into_iter().filter(|&(_, e)| e != common).map(|(n, e)| (n.to_owned(), e)).collect();
        if !apart.is_empty() {
            by_profile.insert(p, apart);
        }
    }
    let manifest = Manifest {
        sources: sources.to_owned(),
        baseline: if baseline { sources[..32.min(sources.len())].to_owned() } else { previous.baseline.clone() },
        epoch,
        profiles: runs.iter().map(|r| r.profile.clone()).collect(),
        programs: listed,
        by_profile,
    };
    (manifest, changed)
}

pub fn run(
    paths: Vec<PathBuf>,
    dir: PathBuf,
    names: Vec<String>,
    check: bool,
    limit: Option<usize>,
    jobs: Option<usize>,
) -> Result<()> {
    if cfg!(feature = "diagnostics") {
        bail!("the release check runs in a release build: a diagnostics build translates some programs otherwise");
    }
    let set: Vec<&str> = translation_variables().filter(|v| std::env::var_os(v).is_some()).collect();
    if !set.is_empty() {
        bail!("unset {set:?} first: every profile is checked with the translator's defaults");
    }
    let profiles: Vec<&HostProfile> = if names.is_empty() {
        PROFILES.iter().collect()
    } else {
        names
            .iter()
            .map(|n| PROFILES.iter().find(|p| p.name == n).with_context(|| format!("no profile {n}")))
            .collect::<Result<_>>()?
    };
    std::fs::create_dir_all(&dir).with_context(|| format!("making {}", dir.display()))?;
    let paths = crate::default_paths(paths)?;
    let jobs = jobs.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()));
    let started = Instant::now();
    let corpus = corpus(&paths, limit)?;
    let bytes: usize = corpus.iter().map(|c| c.1.len()).sum();
    println!(
        "corpus       {} containers ({} MB) in {:.1} s",
        corpus.len(),
        bytes >> 20,
        started.elapsed().as_secs_f64()
    );
    let manifest_path = dir.join("manifest.txt");
    let previous = std::fs::read_to_string(&manifest_path).map(|t| Manifest::parse(&t)).unwrap_or_default();
    let mut runs = Vec::new();
    let mut before = BTreeMap::new();
    for p in profiles {
        stand_in_for(p);
        let settings = key::host_settings();
        let started = Instant::now();
        let made = digests(&corpus, jobs);
        let took = started.elapsed().as_secs_f64();
        if check {
            let again = digests(&corpus, jobs);
            let differ: Vec<String> =
                made.iter().zip(&again).filter(|(a, b)| a != b).map(|(a, _)| format!("{:016x}", a.0)).collect();
            if !differ.is_empty() {
                bail!("profile {}: {} programs translated otherwise the second time, e.g. {:?}", p.name, differ.len(), &differ[..differ.len().min(10)]);
            }
        }
        let path = dir.join(format!("{}.digests", p.name));
        if let Ok(text) = std::fs::read_to_string(&path) {
            before.insert(p.name.to_owned(), parse_digests(&text));
        }
        let failed = made.iter().filter(|d| d.1 == PANICKED).count();
        println!(
            "profile      {:<10} {} programs in {took:.1} s{}{}  ({})",
            p.name,
            made.len(),
            if check { ", the same twice" } else { "" },
            if failed > 0 { format!(", {failed} panicked") } else { String::new() },
            p.cards
        );
        runs.push(Run {
            profile: Profile { name: p.name.to_owned(), signature: key::signature_of(&settings), settings },
            digests: made,
        });
    }
    let (manifest, changed) = next_manifest(&previous, key::sources_digest(), &runs, &before);
    for run in &runs {
        let path = dir.join(format!("{}.digests", run.profile.name));
        write(&path, &render_digests(&run.profile.name, &run.digests))?;
    }
    write(&manifest_path, &manifest.render())?;
    if previous.baseline.is_empty() {
        println!("manifest     a new series (baseline {}), epoch 0", manifest.baseline);
    } else if changed.is_empty() {
        println!("manifest     no program's output changed: epoch {} kept", manifest.epoch);
    } else {
        println!(
            "manifest     {} programs changed (or new to the corpus): epoch {}",
            changed.len(),
            manifest.epoch
        );
    }
    println!("written      {} and the profiles' digests; build again so the executable embeds it", manifest_path.display());
    Ok(())
}

/// Writes `text` to `path` through a file beside it, so an interrupted run leaves the old file.
fn write(path: &Path, text: &str) -> Result<()> {
    let part = path.with_extension("part");
    std::fs::write(&part, text).with_context(|| format!("writing {}", part.display()))?;
    std::fs::rename(&part, path).with_context(|| format!("writing {}", path.display()))
}

/// `clancy shader-key`: the translator's version the shader cache keys on, for the launcher's
/// first-start notice. Where the manifest was made for this build: `key manifest
/// <baseline>.<epoch>`, the corpus's size and the programs changed at each epoch for the
/// profile of this PC's card (in any profile where it cannot be told); anywhere else `key
/// sources <digest>` (every program is keyed on the sources).
pub fn print_key() {
    let m = key::manifest();
    if key::manifest_is_current() {
        println!("key manifest {}.{}", &m.baseline[..16.min(m.baseline.len())], m.epoch);
        println!("programs {}", m.programs.len());
        let profile = clancy_gpu::amdgen::first_card_profile().filter(|p| m.profiles.iter().any(|q| q.name == *p));
        let changed: Vec<String> = m.changed_for(profile).iter().map(|(e, n)| format!("{e}:{n}")).collect();
        println!("changed {}", changed.join(" "));
    } else {
        println!("key sources {}", &key::sources_digest()[..16]);
    }
}

/// The synthetic containers of the tests below.
#[cfg(test)]
#[path = "../../../crates/clancy-shader/tests/page_boundaries/page_boundary_input.rs"]
mod input;

#[cfg(test)]
mod tests {
    use super::*;

    /// A few compute containers that translate.
    fn small_corpus() -> Vec<(u64, Vec<u8>)> {
        const S_ENDPGM: u32 = 0xBF81_0000;
        // v_mov_b32 v1, v0
        const V_MOV: u32 = 0x7E02_0300;
        let mut corpus: Vec<(u64, Vec<u8>)> = [[64, 1, 1], [32, 2, 1], [8, 8, 1]]
            .into_iter()
            .flat_map(|threads| {
                [vec![S_ENDPGM], vec![V_MOV, S_ENDPGM]].map(|code| super::input::boundary_container(&code, 8, 4 << 1, threads))
            })
            .map(|c| (key::program_hash(&c), c))
            .collect();
        corpus.sort();
        corpus
    }

    #[test]
    fn digests_are_the_same_every_time() {
        let corpus = small_corpus();
        stand_in_for(&PROFILES[0]);
        let first = digests(&corpus, 3);
        assert_eq!(first.len(), corpus.len());
        assert!(first.iter().all(|d| d.1 != PANICKED));
        for jobs in [1, 4] {
            assert_eq!(digests(&corpus, jobs), first);
        }
        // Distinct containers are distinct programs, and at least one translates (an error
        // would give every one the same digest).
        let outputs: BTreeSet<u64> = first.iter().map(|d| d.1).collect();
        assert!(outputs.len() > 1, "{first:x?}");
    }

    #[test]
    fn digests_files_read_back() {
        let d = vec![(1u64, 0xffu64), (0xabcdef, 2)];
        let back: Vec<_> = parse_digests(&render_digests("x", &d)).into_iter().collect();
        assert_eq!(back, d);
    }

    fn run_of(name: &str, digests: &[(u64, u64)]) -> Run {
        Run {
            profile: Profile { name: name.into(), signature: format!("sig-{name}"), settings: String::new() },
            digests: digests.to_vec(),
        }
    }

    #[test]
    fn epochs_follow_the_outputs() {
        // The baseline: every program at epoch 0.
        let runs = [run_of("a", &[(1, 10), (2, 20)]), run_of("b", &[(1, 11), (2, 21)])];
        let (m0, changed) = next_manifest(&Manifest::default(), "s0s0s0s0s0s0s0s0s0s0s0s0s0s0s0s0s0", &runs, &BTreeMap::new());
        assert!(changed.is_empty());
        assert_eq!(m0.epoch, 0);
        assert_eq!(m0.programs, vec![(1, 0), (2, 0)]);
        assert_eq!(m0.baseline.len(), 32);
        let before = |runs: &[Run]| -> BTreeMap<String, BTreeMap<u64, u64>> {
            runs.iter().map(|r| (r.profile.name.clone(), r.digests.iter().copied().collect())).collect()
        };
        // Nothing changed: the same epoch, the same programs' epochs.
        let (m1, changed) = next_manifest(&m0, "s1", &runs, &before(&runs));
        assert!(changed.is_empty());
        assert_eq!((m1.epoch, &m1.programs, &m1.baseline), (0, &m0.programs, &m0.baseline));
        // Program 2 changed in profile b only, and program 3 is new.
        let runs2 = [run_of("a", &[(1, 10), (2, 20), (3, 30)]), run_of("b", &[(1, 11), (2, 99), (3, 31)])];
        let (m2, changed) = next_manifest(&m1, "s2", &runs2, &before(&runs));
        assert_eq!(changed.into_iter().collect::<Vec<_>>(), vec![2, 3]);
        assert_eq!(m2.epoch, 1);
        // Program 2 keeps its common epoch, which profile a keys on; b has its own.
        assert_eq!(m2.programs, vec![(1, 0), (2, 0), (3, 1)]);
        assert_eq!(m2.by_profile.get(&2), Some(&vec![("b".to_owned(), 1)]));
        assert_eq!((m2.epoch_for(2, "a"), m2.epoch_for(2, "b"), m2.epoch_for(3, "a")), (Some(0), Some(1), Some(1)));
        assert_eq!(m2.changed_for(Some("a")), vec![(1, 1)]);
        assert_eq!(m2.changed_for(Some("b")), vec![(1, 2)]);
        assert_eq!(m2.changed(), vec![(1, 2)]);
        // It reads back as written.
        assert_eq!(Manifest::parse(&m2.render()), m2);
        // Nothing changed again: every epoch kept, by profile too.
        let (m2b, changed) = next_manifest(&m2, "s2b", &runs2, &before(&runs2));
        assert!(changed.is_empty());
        assert_eq!((m2b.epoch, &m2b.programs, &m2b.by_profile), (1, &m2.programs, &m2.by_profile));
        // Program 2 then changes in profile a too: one epoch for both again, none by profile.
        let runs2c = [run_of("a", &[(1, 10), (2, 77), (3, 30)]), run_of("b", &[(1, 11), (2, 99), (3, 31)])];
        let (m2c, _) = next_manifest(&m2b, "s2c", &runs2c, &before(&runs2));
        assert_eq!(m2c.epoch, 2);
        assert_eq!((m2c.epoch_for(2, "a"), m2c.epoch_for(2, "b")), (Some(2), Some(1)));
        // Both change together: the common epoch moves, nothing by profile.
        let runs2d = [run_of("a", &[(1, 10), (2, 1), (3, 30)]), run_of("b", &[(1, 11), (2, 2), (3, 31)])];
        let (m2d, _) = next_manifest(&m2c, "s2d", &runs2d, &before(&runs2c));
        assert_eq!((m2d.epoch_of(2), m2d.by_profile.get(&2)), (Some(3), None));
        // A profile run for the first time changes nothing; one not run is not listed.
        let runs3 = [run_of("c", &[(1, 5), (2, 6), (3, 7)])];
        let (m3, changed) = next_manifest(&m2, "s3", &runs3, &before(&runs2));
        assert!(changed.is_empty());
        assert_eq!(m3.epoch, 1);
        assert_eq!(m3.profiles.len(), 1);
    }
}
