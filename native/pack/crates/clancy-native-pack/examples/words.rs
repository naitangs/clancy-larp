//! `words <the game's folder> <into> <program>...`: the game's own code of these programs, one instruction a line.
use clancy_native_shader::{dxbc::Container, native::native_programs, gfx10};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let want: Vec<u64> = a[2..].iter().map(|h| u64::from_str_radix(h, 16)).collect::<Result<_, _>>()?;
    for (hash, bytes) in clancy_native_pack::of_game(a[0].as_ref(), 8)?.into_iter().filter(|c| want.contains(&c.0)) {
        let c = Container::parse(&bytes).map_err(|e| format!("{e:?}"))?;
        for (n, p) in c.parts.iter().filter_map(|q| native_programs(q.data).ok()).flatten().enumerate() {
        let mut out = format!("{:?} wave64 {} vgprs {} {:#?}\n", p.stage, p.wave64, p.vgprs, p.io);
        for i in gfx10::decode(&p.code).map_err(|e| format!("{e:?}"))? { out += &format!("{:05x} {}\n", i.offset, i.text(false)); }
        std::fs::write(format!("{}/{hash:016x}-{n}.txt", a[1]), out)?; }
    }
    Ok(())
}
