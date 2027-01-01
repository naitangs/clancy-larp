//! `make-pack <the game's folder, or a created-shaders.bin> <render.pack> [--check] [--against <a ready pack>] [--threads n] [--amd | --rdna2 | --other] [--raw] [--before <a pack>]`: makes the pack from
//! the game's files or collected containers. `--raw` makes the raw forms alone, for Ray Reconstruction (`render.raw.pack`). `--check` has each program looked at by Microsoft's validator (of the Windows SDK), `--against` says what a
//! ready pack has and ours has not (it is only looked at for its list).
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

use clancy_native_shader::emit::validator::Validator;
use clancy_native_pack::{Card, Made, has_raw, hash, make, make_raw, of_game, of_game_raw};

/// The containers of Clancy's file: `VICPSHD1`, then each behind its length.
fn collected(data: &[u8]) -> Result<Vec<&[u8]>, String> {
    let mut rest = data.strip_prefix(b"VICPSHD1").ok_or("no file of collected programs")?;
    let mut out = Vec::new();
    while let Some((len, behind)) = rest.split_first_chunk::<4>() {
        let Some((one, behind)) = behind.split_at_checked(u32::from_le_bytes(*len) as usize) else { break };
        out.push(one);
        rest = behind;
    }
    Ok(out)
}

/// The programs of a pack that the renderer looks for: hash, stage, form.
fn listed(path: &str) -> Result<BTreeSet<(u64, u8, u8)>, String> {
    use std::io::Read;
    let of = |e: std::io::Error| format!("{path}: {e}");
    let mut file = std::fs::File::open(path).map_err(of)?;
    let mut head = [0; 16];
    file.read_exact(&mut head).map_err(of)?;
    let mut list = vec![0; 56 * u32::from_le_bytes(head[8..12].try_into().expect("four")) as usize];
    file.read_exact(&mut list).map_err(of)?;
    Ok(list.chunks_exact(56).map(|e| (u64::from_le_bytes(e[..8].try_into().expect("eight")), e[8], e[9])).filter(|e| matches!(e.2, 0 | 2)).collect())
}

/// The validator of the Windows SDK: `dxil.dll`, or the compiler, which has had it inside since.
fn validator() -> Option<PathBuf> {
    Validator::default_path().or_else(|| {
        let kits = std::fs::read_dir(r"C:\Program Files (x86)\Windows Kits\10\bin").ok()?;
        kits.flatten().map(|v| v.path().join(r"x64\dxcompiler.dll")).filter(|p| p.is_file()).max()
    })
}

fn run() -> Result<(), String> {
    let (mut files, mut check, mut against, mut threads) = (Vec::new(), false, None, std::thread::available_parallelism().map_or(4, |n| n.get()));
    let (mut raw, mut before) = (false, None);
    let mut card = Card { nvidia: true, amd: false, rdna2: false, rdna3: false, lanes: 32, rays: true, barycentrics: true };
    let mut arguments = std::env::args().skip(1);
    while let Some(a) = arguments.next() {
        match a.as_str() {
            "--check" => check = true,
            "--raw" => raw = true,
            "--against" => against = arguments.next(),
            // (The pack of the version before, for the same card: what has not changed comes from it.)
            "--before" => before = arguments.next().map(PathBuf::from),
            "--threads" => threads = arguments.next().and_then(|n| n.parse().ok()).ok_or("--threads wants a number")?,
            "--amd" => card = Card { nvidia: false, amd: true, rdna2: false, rdna3: false, lanes: 64, ..card },
            "--rdna2" => card = Card { nvidia: false, amd: true, rdna2: true, rdna3: false, lanes: 64, ..card },
            "--rdna3" => card = Card { nvidia: false, amd: true, rdna2: false, rdna3: true, lanes: 64, ..card },
            "--other" => card = Card { nvidia: false, amd: false, rdna2: false, rdna3: false, lanes: 32, ..card },
            // (AMD's later cards with the clean-up of the RX 6000 kind, on trial.)
            "--cleaned" => clancy_native_pack::set_cleaned(true),
            "--no-rays" => card.rays = false,
            "--no-barycentrics" => card.barycentrics = false,
            _ => files.push(a),
        }
    }
    let [from, to] = &files[..] else { return Err("make-pack <created-shaders.bin> <render.pack> [--check] [--against <pack>] [--threads n] [--amd | --rdna2 | --other] [--no-rays] [--raw]".to_owned()) };
    let of = |e: std::io::Error| format!("{from}: {e}");
    let containers = if std::path::Path::new(from).is_dir() {
        if raw { of_game_raw(from.as_ref(), threads) } else { of_game(from.as_ref(), threads) }.map_err(of)?
    } else {
        collected(&std::fs::read(from).map_err(of)?)?.into_iter().map(|c| (hash(c), c.to_vec())).filter(|c| !raw || has_raw(c.0)).collect()
    };
    // (One each: a validator takes one program at a time.)
    let validators: Vec<Mutex<Validator>> = if check { (0..threads).map(|_| Validator::load(validator().as_deref()).map(Mutex::new)).collect::<Result<_, _>>()? } else { Vec::new() };
    let turn = AtomicUsize::new(0);
    let refused = Mutex::new(Vec::new());
    std::panic::set_hook(Box::new(|_| {}));
    let began = Instant::now();
    let (out, work) = (std::path::Path::new(to), std::path::PathBuf::from(format!("{to}.work")));
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let said = std::cell::Cell::new(0);
    let looked_at = |m: &Made| {
        if check {
            let v = &validators[turn.fetch_add(1, Relaxed) % validators.len()];
            // (A copy: the validator writes its own digest into what it is shown.)
            if let Err(why) = v.lock().unwrap_or_else(|e| e.into_inner()).validate(&mut m.code.clone()) {
                refused.lock().unwrap_or_else(|e| e.into_inner()).push((m.hash, m.stage, why));
            }
        }
        Ok(())
    };
    let tell = |done: u64, all: u64| {
        if 10 * done / all.max(1) > said.replace(10 * done / all.max(1)) {
            eprintln!("{done} of {all}, {:.0} s", began.elapsed().as_secs_f64());
        }
    };
    let went = if raw {
        make_raw(&containers, card, &work, out, threads, &looked_at, &tell)?
    } else {
        make(&containers, card, before.as_deref(), &work, out, threads, &looked_at, &tell)?
    };
    std::fs::remove_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    println!("{} containers in {:.0} s: quad {}, vertex {}, pixel {}, compute {}, mesh {} made ({} ours), {} joined, {} by their depth, {} kept from a stopped start, {} taken from the pack before", containers.len(), began.elapsed().as_secs_f64(), went.made[0], went.made[1], went.made[2], went.made[3], went.made[4], went.ours, went.joined, went.by_depth, went.kept, went.taken);
    let mut why: BTreeMap<&str, usize> = BTreeMap::new();
    went.missing.iter().for_each(|m| *why.entry(&m.why).or_default() += 1);
    println!("{} not made", went.missing.len());
    why.iter().for_each(|(why, n)| println!("  {n}: {why}"));
    let refused = refused.into_inner().unwrap_or_else(|e| e.into_inner());
    if check {
        println!("{} refused by the validator", refused.len());
        let mut kinds: BTreeMap<String, (usize, String)> = BTreeMap::new();
        for (hash, stage, why) in &refused {
            let first = why.lines().find(|l| l.contains("error")).or(why.lines().next()).unwrap_or_default();
            let class: String = first.chars().filter(|c| !c.is_ascii_digit()).take(150).collect();
            kinds.entry(class).or_insert_with(|| (0, format!("{hash:016x} {stage:?}: {first}"))).0 += 1;
        }
        kinds.values().for_each(|(n, one)| println!("  {n}: such as {one}"));
    }
    if let Some(ready) = against {
        let (ready, made) = (listed(&ready)?, listed(to)?);
        let lacks: Vec<_> = ready.difference(&made).collect();
        println!("the ready pack has {}, ours {}; {} of the ready one's are not in ours, {} of ours not in the ready one", ready.len(), made.len(), lacks.len(), made.difference(&ready).count());
        for form in [0, 2] {
            println!("  form {form}: {:?}", (0..5).map(|s| lacks.iter().filter(|l| l.1 == s && l.2 == form).count()).collect::<Vec<_>>());
        }
        lacks.iter().filter(|l| l.2 == 0).take(40).for_each(|l| println!("  {:016x} stage {}", l.0, l.1));
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}
