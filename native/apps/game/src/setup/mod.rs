//! `clancy-native setup <the game's exe> <the folder for how far it is> <what it is for>`: makes this PC ready for the game's Windows program, in the
//! folder this program lies in. The launcher runs it before the first game of this kind, after an update and after another graphics card.
//!
//! It asks the card, makes `render.pack` (the engine's programs for that card) and the game's program. What is there already and still fits stays, so
//! a second run takes a moment; one that was stopped goes on where it was. How far it is stands in `prepare-progress.txt`, and `prepare-stop` beside
//! it ends it, as with the preparation of the shaders. When it is through, `ready.txt` holds what the launcher said it is for.
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use clancy_native_pc::title;

mod card;

/// The game's program. (The driver keeps what it compiles under a program's name alone, and many games have a `game.exe`.)
const PROGRAM: &str = "clancy-game.exe";
const LIBRARY: &str = "clancy_native.dll";
const PACK: &str = "render.pack";
const PACK_TAG: &[u8; 8] = b"CLNPACK2";
/// Another number, and every player's pack is made again; what comes out the same is taken from the one before.
/// (10: on NVIDIA's cards textures behind a branch at the level of the whole quad and endless light in reflections, on Intel's what their compiler wants
/// otherwise, and on AMD's what kept cards from being lost: descriptors that are each lane's own, compares by dwords, and no ray without a place or a way.)
const PACK_VERSION: u32 = 10;
/// That of AMD's RX 7000 kind, which had number 10 for its wider cables, and in which a program asks once whether a pixel is a helper.
const PACK_VERSION_RDNA3: u32 = 11;
/// The oldest version anything is taken from. (With the fourth most programs for NVIDIA's cards came out otherwise, and two thousand for AMD's:
/// packs from before it are of no use, whatever `clancy_native_pack` has in its lists.)
const TAKEN_SINCE: u32 = 4;
/// What a pack takes on the disk at the most while it is made, and what is left alone.
const ROOM: u64 = (2 << 30) + (1 << 30);
const READY: &str = "ready.txt";
/// What the launcher takes for a stop that was asked for, and for a PC or game this is not for (the last line then says which).
const STOPPED: i32 = 79;
const REFUSED: i32 = 3;

/// Why there is no native game here.
struct Refusal {
    /// `game`, `card`, `space`, `files` or `other`: the launcher has words for each.
    kind: &'static str,
    why: String,
}

fn other(why: impl std::fmt::Display) -> Refusal {
    Refusal { kind: "other", why: why.to_string() }
}

fn of(path: &Path) -> impl Fn(std::io::Error) -> Refusal + '_ {
    move |e| other(format!("{}: {e}", path.display()))
}

/// The answer for `clancy-native card`.
pub fn say_card() {
    card::say_where_it_crashes();
    card::windows_own_libraries();
    println!("{}", card::look());
}

pub fn run(game: &Path, told: &Path, stamp: &str, name: &str) -> i32 {
    let far = Far { file: told.join("prepare-progress.txt"), stop: told.join("prepare-stop"), said: Cell::new(None) };
    match all(game, &far, stamp, name) {
        Ok(()) => 0,
        Err(refusal) => {
            println!("refused\t{}\t{}", refusal.kind, refusal.why.replace(['\r', '\n', '\t'], " "));
            REFUSED
        }
    }
}

/// `clancy-native compile <the folder for how far it is> [behind | alone]`, in the environment of a game: the game's program compiles every pipeline the engine
/// may draw with, so that no game compiles one. Asked to stop, or when whoever started it is gone (its standard input ends), it keeps what is made.
/// `behind`: with what the PC has to spare. `alone`: its standard input says nothing (a script's on Linux, which has none).
pub fn compile(told: &Path, how: &str) -> i32 {
    let (behind, heard) = (how == "behind", how != "alone");
    let far = Far { file: told.join("prepare-progress.txt"), stop: told.join("prepare-stop"), said: Cell::new(None) };
    far.write("listing", 0, 0, "");
    let Some(program) = std::env::current_exe().ok().and_then(|own| Some(own.parent()?.join(PROGRAM))).filter(|p| p.is_file()) else {
        println!("refused\tfiles\t{PROGRAM} is not there");
        return REFUSED;
    };
    old_logs();
    let alone = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let gone = alone.clone();
    std::thread::spawn(move || {
        if !heard {
            return;
        }
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        gone.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let last = Cell::new((0, 0));
    let came = clancy_native_pc::render::compile_for(&program, behind, &mut |made| {
        if let Some((made, all)) = made {
            last.set((made, all));
            far.tell("compiling", made, all);
        }
        !far.stop.exists() && !alone.load(std::sync::atomic::Ordering::Relaxed)
    });
    match came {
        Ok(true) => {
            far.done();
            0
        }
        Ok(false) if far.stop.exists() || alone.load(std::sync::atomic::Ordering::Relaxed) => {
            far.write("compiling", last.get().0, last.get().1, "stopped\t1\n");
            println!("stopped");
            STOPPED
        }
        Ok(false) => {
            println!("not all could be compiled: the game's log has more");
            REFUSED
        }
        Err(why) => {
            println!("refused\tother\t{}", why.replace(['\r', '\n', '\t'], " "));
            REFUSED
        }
    }
}

/// The logs of the compiling before this: each process of it takes a name that is free.
fn old_logs() {
    let Some(log) = std::env::var_os("CLANCY_LOG_FILE").map(PathBuf::from) else { return };
    let (Some(folder), Some(stem)) = (log.parent(), log.file_stem().and_then(|s| s.to_str())) else { return };
    for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if file.file_name().to_str().is_some_and(|name| name.strip_prefix(stem).is_some_and(|rest| rest.starts_with("-pipelines") && rest.ends_with(".log"))) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

fn all(game: &Path, far: &Far, stamp: &str, name: &str) -> Result<(), Refusal> {
    let own = std::env::current_exe().map_err(other)?;
    let folder = own.parent().ok_or_else(|| other("this program's folder"))?;
    far.say("listing", 0, 0);
    // (What it was ready for before does not hold while this goes on.)
    let _ = std::fs::remove_file(folder.join(READY));
    if !folder.join(LIBRARY).is_file() {
        return Err(Refusal { kind: "files", why: format!("{LIBRARY} is not in {}", folder.display()) });
    }
    let build = blake3::hash(&std::fs::read(game).map_err(of(game))?).to_hex();
    if build.as_str() != title::BUILD {
        return Err(Refusal { kind: "game", why: format!("this is another version of the game (its BLAKE3 is {build})") });
    }
    let home = game.parent().ok_or_else(|| other("the game's folder"))?;
    direct3d(folder)?;
    cpp_runtime(folder, home)?;
    let card = card::ask().map_err(|why| match why {
        card::Why::Lacks(why) => Refusal { kind: "card", why },
        card::Why::Silent(why) => other(why),
    })?;
    println!("card: {card}");
    pack(folder, home, card::kind(&card), far)?;
    far.say("flushing", 1, 1);
    crate::make(game, &folder.join(PROGRAM), name).map_err(other)?;
    put(&folder.join(READY), stamp.as_bytes())?;
    far.done();
    Ok(())
}

/// How far it is, in the file the launcher reads.
struct Far {
    file: PathBuf,
    stop: PathBuf,
    said: Cell<Option<Instant>>,
}

impl Far {
    fn write(&self, phase: &str, made: u64, total: u64, last: &str) {
        // (Whole or not at all; one that cannot be written now is written with the next.)
        let part = self.file.with_extension("part");
        let _ = std::fs::write(&part, format!("made\t{made}\ntotal\t{total}\nphase\t{phase}\n{last}")).and_then(|()| std::fs::rename(&part, &self.file));
    }

    /// Ends the process where that is asked for: what is made is kept.
    fn say(&self, phase: &str, made: u64, total: u64) {
        if self.stop.exists() {
            self.write(phase, made, total, "stopped\t1\n");
            println!("stopped");
            std::process::exit(STOPPED);
        }
        self.tell(phase, made, total);
    }

    fn tell(&self, phase: &str, made: u64, total: u64) {
        if self.said.get().is_none_or(|then| then.elapsed() >= Duration::from_millis(500)) || made >= total {
            self.said.set(Some(Instant::now()));
            self.write(phase, made, total, "");
        }
    }

    fn done(&self) {
        self.write("flushing", 1, 1, "done\t1\n");
    }
}

/// Microsoft's Direct3D runtime for the game's program, in `D3D12` beside it: the one the launcher fetched for Clancy, a folder above.
/// Under Wine Direct3D is somebody else's, and that file is not looked for.
fn direct3d(folder: &Path) -> Result<(), Refusal> {
    let to = folder.join("D3D12");
    let have = std::fs::read(to.join("D3D12Core.dll")).ok();
    match folder.parent().and_then(|above| std::fs::read(above.join("D3D12").join("D3D12Core.dll")).ok()) {
        Some(core) if have.as_ref() != Some(&core) => {
            std::fs::create_dir_all(&to).map_err(of(&to))?;
            put(&to.join("D3D12Core.dll"), &core)
        }
        None if have.is_none() && !on_wine() => Err(Refusal { kind: "files", why: "Microsoft's D3D12Core.dll is not there".into() }),
        _ => Ok(()),
    }
}

/// Whether this is Wine, whose `ntdll` says so.
fn on_wine() -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    // SAFETY: plain lookups in a library that is always there.
    unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
        !ntdll.is_null() && GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast()).is_some()
    }
}

/// Microsoft's C++ runtime, which the game's program asks Windows for by name: where Windows lacks a file of it, the copy that came with the game.
fn cpp_runtime(folder: &Path, game: &Path) -> Result<(), Refusal> {
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into())).join("System32");
    for name in ["vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll"] {
        let to = folder.join(name);
        if system.join(name).is_file() || to.is_file() {
            continue;
        }
        let bytes = std::fs::read(game.join(name)).map_err(|_| Refusal { kind: "files", why: format!("neither Windows nor the game's folder has {name}") })?;
        put(&to, &bytes)?;
        println!("Windows lacks {name}: the game's own goes beside its program");
    }
    Ok(())
}

/// A file whole or not at all.
fn put(to: &Path, bytes: &[u8]) -> Result<(), Refusal> {
    let part = to.with_extension("part");
    std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, to)).map_err(of(to))
}

/// The length of a pack that begins as one does.
fn whole(pack: &Path) -> Option<u64> {
    use std::io::Read;
    let mut head = [0; 8];
    let mut file = std::fs::File::open(pack).ok()?;
    file.read_exact(&mut head).ok()?;
    (head == *PACK_TAG).then(|| file.metadata().ok().map(|m| m.len()))?
}

/// What the note beside a pack says of it.
fn note(kind: &str, version: u32, bytes: u64) -> String {
    format!("{} {kind} {version} {bytes}", title::BUILD)
}

/// Whether the pack in `folder` is for `kind`, of this version of its making or of an earlier one.
fn fits(folder: &Path, kind: &str, versions: std::ops::RangeInclusive<u32>) -> bool {
    // (The game's program says so where it finds the file came to harm on the disk.)
    let Some(bytes) = whole(&folder.join(PACK)).filter(|_| !folder.join("render.pack.damaged").exists()) else { return false };
    let said = std::fs::read_to_string(folder.join("render.pack.from")).unwrap_or_default();
    versions.into_iter().any(|version| said.trim() == note(kind, version, bytes))
}

/// The version of the pack for a kind of card.
fn version_for(card: clancy_native_pack::Card) -> u32 {
    if card.rdna3 { PACK_VERSION_RDNA3 } else { PACK_VERSION }
}

/// The oldest version of the pack for a kind of card that programs are taken from.
fn taken_since(card: clancy_native_pack::Card) -> u32 {
    // (Intel's: every program anew.)
    if !card.amd && !card.nvidia { PACK_VERSION } else if card.rdna2 || card.rdna3 { 9 } else { TAKEN_SINCE }
}

fn pack(folder: &Path, game: &Path, kind: &str, far: &Far) -> Result<(), Refusal> {
    let card = kind.parse().map_err(|()| other(format!("no kind of card to make programs for: `{kind}`")))?;
    let version = version_for(card);
    if fits(folder, kind, version..=version) {
        return Ok(());
    }
    // (What was begun for another card or version is of no use here.)
    let (making, here) = (folder.join("making"), format!("{kind}-{version}"));
    for begun in std::fs::read_dir(&making).into_iter().flatten().flatten().filter(|e| e.file_name() != here.as_str()) {
        let _ = std::fs::remove_dir_all(begun.path());
    }
    let work = making.join(here);
    std::fs::create_dir_all(&work).map_err(of(&work))?;
    if let Some(free) = free(folder)
        && free + size(&work) < ROOM
    {
        return Err(Refusal { kind: "space", why: format!("{:.1} GB are needed on the disk of {}, and {:.1} are free", ROOM as f64 / 1e9, folder.display(), free as f64 / 1e9) });
    }
    // (One thread is left to whatever else the player does meanwhile.)
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).saturating_sub(1).max(1);
    let containers = clancy_native_pack::of_game(game, threads).map_err(of(game))?;
    if containers.is_empty() {
        return Err(other("the game's files hold no shaders that can be read"));
    }
    let all = containers.len() as u64;
    let out = folder.join("render.pack.part");
    let before = folder.join(PACK);
    // (A card without barycentrics also goes on from its maker's usual pack, of this version too: what the card would refuse is made anew.)
    let usual = kind.replace(clancy_native_pack::NO_BARYCENTRICS, "");
    let from_usual = usual != kind && fits(folder, &usual, taken_since(card)..=version);
    let before = (from_usual || fits(folder, kind, taken_since(card)..=version - 1)).then_some(before.as_path());
    let tell = |done: u64, of: u64| far.say("compiling", (u128::from(done) * u128::from(all) / u128::from(of.max(1))) as u64, all);
    let went = clancy_native_pack::make(&containers, card, before, &work, &out, threads, &|_| Ok(()), &tell).map_err(other)?;
    let made: usize = went.made.iter().sum();
    if made == 0 {
        return Err(other(format!("none of the game's {all} shaders could be converted")));
    }
    println!("{made} programs made for {kind}, {} not, {} as before", went.missing.len(), went.taken);
    let bytes = whole(&out).ok_or_else(|| other("what was made is no pack"))?;
    // (On the disk before it has its name, and the old note goes first.)
    std::fs::File::options().write(true).open(&out).and_then(|file| file.sync_all()).map_err(of(&out))?;
    for old in ["render.pack.from", "render.pack.damaged"] {
        let _ = std::fs::remove_file(folder.join(old));
    }
    std::fs::rename(&out, folder.join(PACK)).map_err(of(&out))?;
    put(&folder.join("render.pack.from"), note(kind, version, bytes).as_bytes())?;
    let _ = std::fs::remove_dir_all(&making);
    Ok(())
}

fn size(folder: &Path) -> u64 {
    std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| if e.path().is_dir() { size(&e.path()) } else { e.metadata().map_or(0, |m| m.len()) }).sum()
}

/// The bytes free for this user on the disk of a folder that is there.
fn free(folder: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut bytes = 0;
    // SAFETY: a path with its end, and a number to write to; the other two are not asked for.
    let known = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut bytes, std::ptr::null_mut(), std::ptr::null_mut()) };
    (known != 0).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pack_fits_its_card_and_version_alone() {
        let at = std::env::temp_dir().join(format!("clancy-setup-{}", std::process::id()));
        std::fs::create_dir_all(&at).unwrap();
        assert!(!fits(&at, "amd-64-later", 1..=1));
        std::fs::write(at.join(PACK), b"CLNPACK2 and more").unwrap();
        assert!(!fits(&at, "amd-64-later", 1..=1), "without a note nobody knows whose it is");
        std::fs::write(at.join("render.pack.from"), note("amd-64-later", 1, 17)).unwrap();
        assert!(fits(&at, "amd-64-later", 1..=1) && !fits(&at, "amd-64-rdna2", 1..=1) && !fits(&at, "amd-64-later", 2..=2) && fits(&at, "amd-64-later", 1..=2));
        std::fs::write(at.join("render.pack.damaged"), b"").unwrap();
        assert!(!fits(&at, "amd-64-later", 1..=1));
        let _ = std::fs::remove_dir_all(&at);
    }

    #[test]
    fn how_far_it_is_is_told_as_the_launcher_reads_it() {
        let at = std::env::temp_dir().join(format!("clancy-setup-far-{}", std::process::id()));
        std::fs::create_dir_all(&at).unwrap();
        let far = Far { file: at.join("prepare-progress.txt"), stop: at.join("prepare-stop"), said: Cell::new(None) };
        far.say("compiling", 3, 9);
        far.say("compiling", 4, 9);
        assert_eq!(std::fs::read_to_string(&far.file).unwrap(), "made\t3\ntotal\t9\nphase\tcompiling\n", "twice a second is enough");
        far.done();
        assert!(std::fs::read_to_string(&far.file).unwrap().ends_with("done\t1\n"));
        let _ = std::fs::remove_dir_all(&at);
    }
}
