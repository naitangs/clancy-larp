use super::*;
use crate::render::figures::Kept;

fn gb(n: f64) -> u64 {
    (n * f64::from(1 << 30)) as u64
}

/// Figures as a game has them.
fn sample(generated: bool) -> Told {
    let frames: Vec<f32> = (0..3000).map(|i| if i % 97 == 0 { 31.0 } else { 16.4 + (i % 7) as f32 * 0.1 }).collect();
    let numbers = Figures::of_frames(&frames);
    let kept = Kept { files: gb(4.1), later: gb(1.2), free: gb(0.3), drawn: gb(1.7), buffers: gb(1.9) };
    let groups = [[gb(15.0), gb(9.6)], [gb(15.6), gb(1.3)]];
    Told {
        playtime: Some(told::playtime(42, Some(1865))),
        rate: numbers.frame.map(|ms| (1000.0 / ms, ms)),
        shown: generated.then_some(118.0),
        times: numbers.last,
        lows: numbers.slow,
        hardware: ("i5-13600KF".into(), "RX 7800 XT".into()),
        reading: sensors::Reading {
            cpu: Some(55.0),
            cpu_core: Some(97.0),
            cpu_game: Some(41.0),
            cpu_mhz: Some(5100.0),
            gpu: Some(98.0),
            gpu_mhz: Some(2430.0),
            vram_mhz: Some(2425.0),
            gpu_celsius: Some(64.0),
            gpu_hot: false,
            fan_rpm: Some(1480),
            power: Some(92.0),
        },
        render: Some(([1704, 960], Some(67))),
        output: [2560, 1440],
        hdr: true,
        upscaler: "FSR".into(),
        ram: Some([gb(9.4), gb(19.0), gb(31.2)]),
        commit: gb(14.2),
        vram: Some(Vram { groups, pools: told::pools(groups[0], &kept) }),
        pipelines: 8421,
        waiting: 12,
        ..Told::default()
    }
}

#[test]
fn f3_shows_all_or_nothing() {
    assert_eq!([0, 1, 2].map(shown_or_not), [2, 0, 0]);
}

#[test]
fn the_large_figure_is_what_the_screen_shows() {
    assert_eq!(told::headline(72.4, None), told::Headline { big: 72.4, small: None });
    assert_eq!(told::headline(72.4, Some(144.6)), told::Headline { big: 144.6, small: Some(72.4) });
    assert_eq!(told::headline(72.0, Some(70.0)).big, 72.0);
}

#[test]
fn all_of_the_cards_memory_has_a_line() {
    let kept = Kept { files: gb(4.0), later: 0, free: gb(0.03), drawn: gb(1.0), buffers: gb(2.0) };
    let p = told::pools([gb(11.0), gb(8.0)], &kept);
    assert_eq!(p.scale, gb(11.0));
    let sum: u64 = p.rows.iter().map(|r| r.1).sum();
    assert_eq!(sum, gb(8.0), "{:?}", p.rows);
    assert_eq!(p.stacked.iter().map(|s| s.0).sum::<u64>(), gb(8.0));
    // More named than Windows counts: nothing is left over, and the bar still holds it.
    let less = told::pools([gb(4.0), gb(5.0)], &kept);
    assert!(less.scale > gb(7.0) && less.rows.iter().all(|r| r.2 != told::UNNAMED));
}

#[test]
fn a_part_that_is_left_out_makes_the_card_shorter() {
    let tall = |keys: &[&str]| {
        let mut look = Look::default();
        for key in keys {
            assert!(look.set(key, "0"), "{key}");
        }
        Overlay::default().painted(&sample(false), true, &Frame::of(look), [3840, 2160]).size[1]
    };
    let all = tall(&[]);
    for key in ["stats_fps", "stats_picture", "stats_gpu", "stats_cpu", "stats_memory", "stats_graphs"] {
        assert!(tall(&[key]) < all, "{key}");
    }
}

/// However small the picture and however large the player wants it, it lies in it; and one that grew does not shrink.
#[test]
fn it_lies_in_the_picture() {
    let mut overlay = Overlay::default();
    for picture in [[1280, 720], [2560, 1440], [3840, 2160]] {
        for (all, corner) in [(true, "top-left"), (true, "bottom-right"), (false, "top-right"), (false, "bottom-left")] {
            let mut look = Look::default();
            assert!(look.set("panel_corner", corner));
            let pane = overlay.painted(&sample(true), all, &Frame { scale: 1.8, ..Frame::of(look) }, picture);
            assert!((0..2).all(|i| pane.at[i] + pane.size[i] <= picture[i]), "{picture:?}: {:?} at {:?}", pane.size, pane.at);
            assert!(pane.texels.iter().all(|t| [16, 8, 0].iter().all(|s| t >> s & 255 <= t >> 24)), "multiplied by what it covers");
        }
    }
    let frame = Frame::of(Look::default());
    let wide = overlay.painted(&sample(true), false, &frame, [1920, 1080]).size[0];
    assert_eq!(overlay.painted(&sample(false), false, &frame, [1920, 1080]).size[0], wide);
}

#[test]
fn the_middle_is_a_place_as_the_corners_are() {
    let at = |place: &str| {
        let mut look = Look::default();
        assert!(look.set("panel_corner", place));
        Frame::of(look).place([400, 200], [1920, 1080])
    };
    let [left, top] = at("top-left");
    assert_eq!((at("top-center"), at("bottom-center")), ([760, top], [760, 880 - top]));
    assert_eq!(at("top-right"), [1520 - left, top]);
    // (Nothing free: it begins where the picture does.)
    assert_eq!([look::End::Near, look::End::Middle, look::End::Far].map(|e| e.begins(0, 16)), [0; 3]);
}

/// This PC and nothing drawn: every question has an answer or none, and the cards are there.
#[test]
fn they_are_there_before_the_first_frame() {
    for all in [true, false] {
        assert!(Overlay::default().pane(&Figures::of_frames(&[]), all, [1920, 1080]).size[0] > 100);
    }
}

/// Both cards over a picture, as files to look at: in the folder `pictures` of the folder that was built in.
#[test]
fn pictures_of_both_sizes() {
    let folder = std::env::current_exe().unwrap().ancestors().nth(3).unwrap().join("pictures");
    std::fs::create_dir_all(&folder).unwrap();
    let mut overlay = Overlay::default();
    for (name, all, generated) in [("small", false, false), ("small-generated", false, true), ("full", true, true)] {
        for picture in [[1920, 1080], [2560, 1440], [3840, 2160]] {
            let began = std::time::Instant::now();
            let pane = overlay.painted(&sample(generated), all, &Frame::of(Look::default()), picture);
            println!("{name} {picture:?}: {:?} in {:.1} ms", pane.size, began.elapsed().as_secs_f32() * 1000.0);
            // (Of the picture only the corner.)
            let size = [0, 1].map(|i| (pane.at[i] * 2 + pane.size[i]).min(picture[i]));
            let mut texels: Vec<u8> = (0..size[0] * size[1]).flat_map(|i| [70 + (i % size[0] * 120 / size[0]) as u8, 110, 90 + (i / size[0] * 90 / size[1]) as u8]).collect();
            for (i, &t) in pane.texels.iter().enumerate() {
                let at = (pane.at[1] + i as u32 / pane.size[0]) * size[0] + pane.at[0] + i as u32 % pane.size[0];
                let under = &mut texels[3 * at as usize..][..3];
                for (c, shift) in under.iter_mut().zip([16, 8, 0]) {
                    *c = (u32::from(*c) * (255 - (t >> 24)) / 255 + (t >> shift & 255)).min(255) as u8;
                }
            }
            std::fs::write(folder.join(format!("{name}-{}.png", picture[1])), render::pictures::png(size, &texels)).unwrap();
        }
    }
}
