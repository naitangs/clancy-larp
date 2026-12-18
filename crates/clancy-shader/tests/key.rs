//! The release check's manifest (`emit::key`): its text, and the host settings it names
//! profiles by.
//!
//! Here, not in `src/`: `emit/key.rs` is among the translator's sources, and a test added to
//! it would make every manifest stale.

use clancy_shader::emit::key::{self, Manifest, Profile};

fn sample() -> Manifest {
    Manifest {
        sources: "aa11".into(),
        baseline: "bb22".into(),
        epoch: 3,
        profiles: vec![
            Profile { name: "amd".into(), signature: "s1".into(), settings: "wave=64 amd=1".into() },
            Profile { name: "nvidia".into(), signature: "s2".into(), settings: "wave=32 nvidia=1 X=\"a b\"".into() },
        ],
        programs: vec![(0x0000_0000_0000_0001, 0), (0x00ff_0000_0000_0000, 3), (0xffff_ffff_ffff_ffff, 1)],
        by_profile: [(0xffff_ffff_ffff_ffff, vec![("nvidia".to_owned(), 3)])].into_iter().collect(),
    }
}

#[test]
fn a_manifest_reads_back_what_it_wrote() {
    let m = sample();
    let text = m.render();
    assert_eq!(Manifest::parse(&text), m);
    // A program at epoch 0 is listed without one.
    assert!(text.lines().any(|l| l == "0000000000000001"));
    assert!(text.lines().any(|l| l == "00ff000000000000 3"));
    // CRLF line ends read the same.
    assert_eq!(Manifest::parse(&text.replace('\n', "\r\n")), m);
}

#[test]
fn a_damaged_manifest_verifies_nothing() {
    let text = sample().render();
    for damaged in [
        text.replace("format 2", "format 3"),
        text.replace("ffffffffffffffff 1 nvidia=3", "ffffffffffffffff 1 nvidia=x"),
        text.replace("ffffffffffffffff 1 nvidia=3", "ffffffffffffffff nvidia=3 1"),
        // Format 1 has no epoch by profile.
        text.replace("format 2", "format 1"),
        text.replace("format 2\n", ""),
        text.replace("00ff000000000000 3", "00ff000000000000 three"),
        text.replace("00ff000000000000 3", "00ff00000000000 3"),
        text.replace("epoch 3", "epoch x"),
        format!("{text}something else\n"),
        // Out of order.
        text.replace("0000000000000001\n", "") + "0000000000000001\n",
    ] {
        assert_eq!(Manifest::parse(&damaged), Manifest::default(), "{damaged}");
    }
}

#[test]
fn lookups_and_counts() {
    let m = sample();
    assert_eq!(m.epoch_of(1), Some(0));
    assert_eq!(m.epoch_of(0x00ff_0000_0000_0000), Some(3));
    assert_eq!(m.epoch_of(2), None);
    assert_eq!(m.changed(), vec![(1, 1), (3, 2)]);
    // By profile: the AMD host keys the last program at its common epoch, the NVIDIA host at its own.
    assert_eq!(m.epoch_for(0xffff_ffff_ffff_ffff, "amd"), Some(1));
    assert_eq!(m.epoch_for(0xffff_ffff_ffff_ffff, "nvidia"), Some(3));
    assert_eq!(m.epoch_for(2, "amd"), None);
    assert_eq!(m.changed_for(Some("amd")), vec![(1, 1), (3, 1)]);
    assert_eq!(m.changed_for(Some("nvidia")), vec![(3, 2)]);
    assert!(m.holds_for("aa11", "s2"));
    assert!(!m.holds_for("aa12", "s2"));
    assert!(!m.holds_for("aa11", "s3"));
    assert!(!Manifest::default().holds_for("", ""));
}

#[test]
fn the_manifest_in_the_tree_parses() {
    let m = Manifest::parse(key::MANIFEST);
    for p in &m.profiles {
        assert!(!p.name.is_empty() && p.signature.len() == 32, "{p:?}");
        // Each profile's signature is the one of its settings.
        assert_eq!(key::signature_of(&p.settings), p.signature, "{p:?}");
    }
    let names: std::collections::HashSet<_> = m.profiles.iter().map(|p| &p.name).collect();
    assert_eq!(names.len(), m.profiles.len(), "a profile named twice");
    for name in ["amd", "amd-rdna2", "intel"] {
        let p = m.profiles.iter().find(|p| p.name == name).expect(name);
        assert!(!p.settings.contains(" clamp_hdr="), "{name} should stay free of clamp_hdr: {:?}", p.settings);
    }
    let nvidia = m.profiles.iter().find(|p| p.name == "nvidia").expect("nvidia");
    assert!(nvidia.settings.contains(" clamp_hdr=1"), "nvidia should enable clamp_hdr=1: {:?}", nvidia.settings);
}

static HOST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct HostGuard;

impl Drop for HostGuard {
    fn drop(&mut self) {
        clancy_shader::emit::set_host_amd(false);
        clancy_shader::emit::set_host_nvidia(false);
    }
}

#[test]
fn the_host_settings_name_every_switch_and_follow_the_host() {
    let _lock = HOST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _reset = HostGuard;
    let settings = key::host_settings();
    for name in clancy_shader::SWITCHES {
        assert!(settings.contains(&format!(" {name}=")), "{name} missing from {settings}");
    }
    // The later switches, unset, leave the settings as they were.
    for name in clancy_shader::LATER_SWITCHES {
        if std::env::var_os(name).is_none() {
            assert!(!settings.contains(&format!(" {name}=")), "{name} in {settings}");
        }
    }
    let clamp_override = std::env::var_os("CLANCY_CLAMP_HDR").is_some();
    if !clamp_override {
        assert!(!settings.contains(" clamp_hdr="), "default host has clamp_hdr: {settings}");
    }
    clancy_shader::emit::set_host_amd(true);
    let amd_settings = key::host_settings();
    clancy_shader::emit::set_host_amd(false);
    if !clamp_override {
        assert!(!amd_settings.contains(" clamp_hdr="), "AMD host has clamp_hdr: {amd_settings}");
    }
    let before = key::host_signature();
    clancy_shader::emit::set_host_nvidia(true);
    let nvidia_settings = key::host_settings();
    let nvidia = key::host_signature();
    clancy_shader::emit::set_host_nvidia(false);
    if !clamp_override {
        assert!(nvidia_settings.contains(" clamp_hdr=1"), "NVIDIA host missing clamp_hdr=1: {nvidia_settings}");
    }
    assert_ne!(before, nvidia);
    assert_eq!(key::host_signature(), before);
}

#[test]
fn clamp_hdr_override_false_disables_on_nvidia() {
    let exe = std::env::current_exe().expect("current_exe");
    let output = std::process::Command::new(exe)
        .args(["--exact", "clamp_hdr_override_false_child", "--ignored", "--nocapture"])
        .env("CLANCY_CLAMP_HDR", "false")
        .output()
        .expect("spawn child test");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "child failed ({}):\nstdout:\n{stdout}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[ignore]
#[test]
fn clamp_hdr_override_false_child() {
    if std::env::var("CLANCY_CLAMP_HDR").as_deref() != Ok("false") {
        return;
    }
    let _lock = HOST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _reset = HostGuard;
    clancy_shader::emit::set_host_nvidia(true);
    let settings = key::host_settings();
    clancy_shader::emit::set_host_nvidia(false);
    assert!(!settings.contains(" clamp_hdr="), "CLANCY_CLAMP_HDR=false must suppress clamp_hdr on NVIDIA: {settings}");
}

#[test]
fn the_program_hash_is_the_one_the_logs_name() {
    let bytes = b"DXBC and the rest";
    let hex = blake3::hash(bytes).to_hex();
    assert_eq!(format!("{:016x}", key::program_hash(bytes)), &hex[..16]);
}
