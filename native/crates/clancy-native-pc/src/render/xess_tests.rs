use super::*;

#[test]
fn what_a_present_says_is_counted() {
    let shown = |pictures, answer| Shown { pictures, answer, on: 1 };
    assert_eq!([0, 1, 2, 4].map(|n| between(0, &shown(n, 0))), [Ok(0), Ok(0), Ok(1), Ok(3)]);
    assert!(between(-3, &shown(2, 0)).is_err() && between(0, &shown(2, -4)).is_err());
    // (Above nought it only warns.)
    assert_eq!(between(1, &shown(2, 2)), Ok(1));
    assert_eq!([(0, 0, true), (0, 0, false), (-1, 0, true)].map(|(code, answer, on)| made_or_none(code, &shown(2, answer), on)), [1, 0, 0]);
}

#[test]
fn the_engines_frames_are_of_the_kind_the_swap_chain_is_made_for() {
    let said = generate::tests::SAID_LARGE;
    assert_eq!(flags(&generate::Said { inverted: true, vectors_jittered: false, vectors_size: said.render, ..said }), DEPTH_INVERTED);
    assert_eq!(flags(&generate::Said { inverted: false, vectors_jittered: true, vectors_size: [1, 1], ..said }), VECTORS_JITTERED | VECTORS_AT_OUTPUT);
}

/// The menu has `clancy.exe` fetch the files: how that went is known, and it is not waited for without end.
#[test]
fn whoever_fetches_the_files_is_heard() {
    let at = std::env::temp_dir().join(format!("clancy xess fetch {}", std::process::id()));
    std::fs::create_dir_all(&at).unwrap();
    let does = |name: &str, text: &str| {
        let file = at.join(name);
        std::fs::write(&file, text).unwrap();
        file
    };
    let long = std::time::Duration::from_secs(60);
    assert!(fetched_by(&at.join("nobody.exe"), "get-xess", long).unwrap_err().contains("starting"));
    assert!(fetched_by(&does("fails.cmd", "@exit /b 1\r\n"), "get-xess", long).unwrap_err().contains("get-xess"));
    assert!(fetched_by(&does("slow.cmd", "@ping -n 20 127.0.0.1 >nul\r\n"), "get-xess", std::time::Duration::from_millis(300)).unwrap_err().contains("within"));
    fetched_by(&does("asked.cmd", "@if \"%1\"==\"get-xess\" exit /b 0\r\n@exit /b 2\r\n"), "get-xess", long).unwrap();
    let _ = std::fs::remove_dir_all(&at);
}

#[test]
fn frame_render_time_is_zero_unless_externally_paced_and_steady() {
    for ms in [0.0, 16.0, 116.5, 305.0] {
        assert_eq!(frame_render_time_ms(false, 1, ms, false), 0.0);
    }
    assert_eq!(frame_render_time_ms(true, 0, 16.0, false), 0.0);
    assert_eq!(frame_render_time_ms(true, 1, 16.0, true), 0.0);
    for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert_eq!(frame_render_time_ms(true, 1, bad, false), 0.0);
    }
    assert_eq!(frame_render_time_ms(true, 2, 16.5, false), 16.5);
    assert_eq!(frame_render_time_ms(true, 2, 400.0, false), generate::HITCH_RESET_MS);
}

#[test]
fn resumes_only_after_two_steady_frames_with_inputs() {
    assert!(!resumes(false, 0));
    assert!(!resumes(false, 1));
    assert!(resumes(false, 2));
    assert!(resumes(false, 3));
    assert!(resumes(true, 1));
}
