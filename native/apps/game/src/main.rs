//! `clancy-native`: what the launcher has done for the game's Windows program. The new files belong beside `clancy_native.dll`, in which that program
//! begins, and stay on this computer: they are made of the player's own game.
//!
//! * `setup <the game's exe> <the folder for how far it is> <what it is for> [<the version's name>]`: everything a first game needs ([`setup`]).
//! * `compile <the folder for how far it is> [behind | alone]`: every pipeline of the game compiled for this card and driver ([`setup::compile`]).
//! * `card`: what this PC's card can do, asked by `setup` in a process of its own.
//! * `pc-program <the game's exe> <the PC program> [<the version's name>]`: the game's program alone (`clancy_native_pc::system::program`,
//!   docs/PC_SYSTEM.md).
use std::path::Path;
use std::process::ExitCode;

use clancy_native_pc::system::program;
use clancy_native_pc::title;

mod setup;

/// The version of Direct3D's runtime this program asks Windows for, and where it lies: the same as the game's program does. (`build.rs` exports both.)
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
#[used]
pub static D3D12SDKVersion: u32 = 620;
#[repr(transparent)]
pub struct Text(*const u8);
// SAFETY: it points at a text that never changes.
unsafe impl Sync for Text {}
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
#[used]
pub static D3D12SDKPath: Text = Text(c".\\D3D12\\".as_ptr().cast());

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let text = |n: usize| arguments.get(n).map(|a: &std::ffi::OsString| a.to_string_lossy().into_owned()).unwrap_or_default();
    match (text(0).as_str(), arguments.len()) {
        ("card", 1) => {
            setup::say_card();
            ExitCode::SUCCESS
        }
        ("setup", 4 | 5) => ExitCode::from(setup::run(arguments[1].as_ref(), arguments[2].as_ref(), &text(3), &text(4)) as u8),
        ("compile", 2 | 3) => ExitCode::from(setup::compile(arguments[1].as_ref(), &text(2)) as u8),
        ("pc-program", 3 | 4) => match make(arguments[1].as_ref(), arguments[2].as_ref(), &text(3)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(why) => {
                eprintln!("{why}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("clancy-native setup <the game's {0}> <folder> <for what> [<name>] | compile <folder> [behind | alone] | card | pc-program <the game's {0}> <the PC program> [<name>]", title::PROGRAM);
            ExitCode::from(2)
        }
    }
}

/// Writes the program, unless it is there already.
fn make(exe: &Path, out: &Path, name: &str) -> Result<(), String> {
    let of = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
    let bytes = std::fs::read(exe).map_err(|e| of(exe, e))?;
    let hash = blake3::hash(&bytes);
    if hash.to_hex().as_str() != title::BUILD {
        return Err(format!("{} is not the build of the game this is for (its BLAKE3 is {hash}, not {})", exe.display(), title::BUILD));
    }
    let made = program::make(&bytes, *hash.as_bytes(), name, &program::windows_has)?;
    println!("asks Windows for {} functions, us for {}", made.from_windows, made.from_us);
    if std::fs::read(out).is_ok_and(|there| there == made.bytes) {
        println!("{} is up to date", out.display());
        return Ok(());
    }
    // (Whole or not at all.)
    let new = out.with_extension("new");
    std::fs::write(&new, &made.bytes).map_err(|e| of(&new, e))?;
    std::fs::rename(&new, out).map_err(|e| of(out, e))?;
    println!("wrote {} ({} bytes)", out.display(), made.bytes.len());
    Ok(())
}
