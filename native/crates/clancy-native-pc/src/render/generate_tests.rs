use super::*;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Frames of `each` pictures that the card is through with every `every` ms, seen by one who asks at each time it is told and every tenth of a ms else.
fn shown(each: u32, made: &[Duration]) -> Vec<(u64, One, f64)> {
    let start = Instant::now();
    let mut pace = Pace::default();
    let (mut all, mut planned) = (Vec::new(), 0);
    for tick in 0..20_000u32 {
        let now = start + Duration::from_micros(100) * tick;
        // (The engine hands a frame over two before the card has made it.)
        while planned < made.len() && (planned < 2 || start + made[planned - 2] <= now) {
            pace.plan(planned as u64, each, planned as u64 + 1);
            planned += 1;
        }
        let done = made.iter().filter(|&&at| start + at <= now).count() as u64;
        loop {
            let ahead = pace.ahead();
            let Next::Show(of, one) = pace.next(done, now) else { break };
            // (Later ones of the same frame, if some were late.)
            assert!(ahead.is_some_and(|(frame, first)| frame == of && (first == one || first != One::Real)), "{ahead:?}: {of} {one:?}");
            all.push((of, one, (now - start).as_secs_f64() * 1000.0));
        }
    }
    assert!(matches!(pace.next(u64::MAX, start + ms(5000)), Next::Nothing));
    all
}

#[test]
fn a_frame_s_pictures_come_at_even_steps_and_its_own_last() {
    for each in 0..=3 {
        let all = shown(each, &(1..=30).map(|n| ms(24 * n)).collect::<Vec<_>>());
        let want: Vec<_> = (0..30).flat_map(|n| (0..each).map(move |k| (n, One::Generated(k as usize))).chain([(n, One::Real)])).collect();
        let late: Vec<_> = all.iter().skip(8).map(|&(of, one, _)| (of, one)).collect();
        assert_eq!(late, want[want.len() - late.len()..], "{each}");
        let step = 24.0 / f64::from(each + 1);
        // (The first frames are before anybody knows how long one takes.)
        let far = all.windows(2).skip(8).map(|w| (w[1].2 - w[0].2 - step).abs()).fold(0.0, f64::max);
        assert!(far < 0.5, "{each}: {far}");
    }
}

#[test]
fn frames_that_come_unevenly_are_shown_more_evenly_and_never_out_of_turn() {
    // Three milliseconds early and late in turn.
    let made: Vec<_> = (1..=40u64).map(|n| ms(26 * n + if n % 2 == 0 { 3 } else { 0 })).collect();
    let all = shown(2, &made);
    assert!(all.is_sorted_by_key(|a| (a.0, a.1 == One::Real)));
    assert_eq!(all.iter().filter(|a| a.1 == One::Real).count(), 40, "each of the engine's own");
    let gaps: Vec<_> = all.windows(2).skip(12).map(|w| w[1].2 - w[0].2).collect();
    assert!(gaps.iter().all(|&gap| gap > 26.0 / 6.0), "{gaps:?}");
}

#[test]
fn late_pictures_are_left_out_but_never_the_engine_s_own() {
    let start = Instant::now();
    let mut pace = Pace::default();
    // The card takes 24 ms a frame.
    for n in 1..=10 {
        pace.plan(n, 0, n);
        assert_eq!(pace.next(n, start + ms(24 * n)), Next::Show(n, One::Real));
    }
    let now = start + ms(264);
    pace.plan(11, 3, 11);
    assert_eq!(pace.next(10, now), Next::Card);
    assert_eq!(pace.ahead(), Some((11, One::Generated(0))));
    assert_eq!(pace.next(11, now), Next::Show(11, One::Generated(0)));
    assert_eq!(pace.ahead(), Some((11, One::Generated(1))));
    assert_eq!(pace.next(11, now + ms(5)), Next::At(now + ms(6)));
    assert_eq!(pace.next(11, now + ms(13)), Next::Show(11, One::Generated(2)));
    // The next one is there and waits: no more of this one's.
    pace.plan(12, 3, 12);
    assert_eq!(pace.next(12, now + ms(14)), Next::At(now + ms(18)));
    assert_eq!(pace.next(12, now + ms(22)), Next::Show(11, One::Real));
}

#[test]
fn late_real_frame_does_not_cause_zero_gap_before_next_generated_frame() {
    let start = Instant::now();
    let mut pace = Pace::default();
    for n in 1..=6 {
        pace.plan(n, 0, n);
        assert_eq!(pace.next(n, start + ms(24 * n)), Next::Show(n, One::Real));
    }
    // Frame 7 has one generated frame (step ≈ 13.5 ms) and finishes Real late at +195 ms.
    let late_now = start + ms(180);
    pace.plan(7, 1, 7);
    assert_eq!(pace.next(7, late_now), Next::Show(7, One::Generated(0)));
    assert_eq!(pace.next(7, late_now + ms(15)), Next::Show(7, One::Real));
    // Frame 8 arrives right after the late Real frame: it is held back rather than presenting immediately.
    pace.plan(8, 1, 8);
    let next = pace.next(8, late_now + ms(16));
    assert!(matches!(next, Next::At(at) if at >= late_now + ms(21)), "expected spacing after late real frame, got {next:?}");
}

#[test]
fn too_many_frames_that_wait_leave_the_oldest_out_and_the_last_is_shown_when_it_is_over() {
    let mut pace = Pace::default();
    (1..=5).for_each(|n| pace.plan(n, 1, n));
    assert_eq!((pace.waiting().copied().collect::<Vec<_>>(), pace.makes()), (vec![3, 4, 5], true));
    assert_eq!((pace.over(), pace.over()), (Some(5), None));
    assert!(matches!(pace.next(9, Instant::now()), Next::Nothing));
}

#[test]
fn what_is_asked_for_is_what_the_card_offers_at_the_most() {
    let none = |why: &str| Err::<u32, _>(why.to_owned());
    assert_eq!(allowed(3, Generator::Dlss, 1, &[Ok(1), Ok(1), Ok(1)]), Ok(1));
    assert_eq!(allowed(2, Generator::Dlss, 0, &[Ok(3), none("no library"), Ok(1)]), Ok(2));
    assert_eq!(allowed(3, Generator::Fsr, 2, &[Ok(3), Ok(1), Ok(3)]), Ok(1));
    assert_eq!(allowed(3, Generator::Xess, 5, &[Ok(3), Ok(1), Ok(1)]), Ok(1));
    let neither = [none("an old card"), none("no library"), none("no files")];
    assert_eq!(allowed(1, Generator::Xess, 5, &neither), none("XeSS: no files"));
    assert_eq!(allowed(0, Generator::Dlss, 1, &neither), Ok(0));
    assert_eq!(allowed(1, Generator::Dlss, 1, &neither), none("DLSS: an old card"));
    assert_eq!(allowed(1, Generator::Fsr, 2, &neither), none("FSR: no library"));
    assert_eq!(allowed(1, Generator::Dlss, 0, &neither), none("DLSS: an old card; FSR: no library"));
}

#[test]
fn whoever_can_does_it_unless_one_is_named() {
    let who = |number| [[true, true], [true, false], [false, true], [false, false]].map(|can| chosen(number, can));
    use Generator::{Dlss, Fsr, Xess};
    assert_eq!(who(0), [Dlss, Dlss, Fsr, Dlss]);
    assert_eq!((who(1), who(2), who(5)), ([Dlss; 4], [Fsr; 4], [Xess; 4]));
}

#[test]
fn the_menu_says_what_is_made_or_why_not() {
    let said = |asked, who, wanted, refused| told(&(asked, who, wanted), refused, false);
    assert_eq!(said(0, Generator::Fsr, Ok(0), false), "Frame generation is off");
    assert_eq!(said(1, Generator::Fsr, Ok(1), false), "Frame generation: 2x by FSR");
    assert_eq!(said(3, Generator::Fsr, Ok(1), false), "Frame generation: 2x by FSR, the most it makes here");
    // Where the unlocker would give more of DLSS's, it says so, and only then.
    let locked = |asked, who, made| told(&(asked, who, Ok(made)), false, true);
    assert_eq!(locked(2, Generator::Dlss, 1), "Frame generation: 2x by DLSS. For more, turn on the MFG unlocker and restart");
    assert_eq!(locked(1, Generator::Dlss, 1), "Frame generation: 2x by DLSS");
    assert_eq!(locked(2, Generator::Fsr, 1), "Frame generation: 2x by FSR, the most it makes here");
    assert_eq!(said(1, Generator::Dlss, Ok(0), false), "Frame generation rests while a cutscene plays");
    assert!(said(1, Generator::Fsr, Ok(1), true).starts_with("No frame generation: FSR refuses"));
    assert_eq!(said(1, Generator::Fsr, Err("FSR: no library".into()), true), "No frame generation: FSR: no library");
    // Who would have it by Streamline hears why that is not there, too.
    let none = said(1, Generator::Dlss, Err("DLSS: this card has none".into()), false);
    assert_eq!(with_aside(none.clone(), None), "No frame generation: DLSS: this card has none");
    assert_eq!(
        with_aside(none, Some("its last start ended early".into())),
        "No frame generation: DLSS: this card has none. Streamline is not used in this start: its last start ended early"
    );
    // The row's tag is there with each "No frame generation", and with nothing else.
    for (asked, wanted, refused) in
        [(0, Ok(0), false), (0, Err("no library".into()), false), (1, Ok(1), false), (1, Ok(0), true), (1, Ok(1), true), (1, Err("no library".into()), false)]
    {
        let stands: (u32, Generator, Result<u32, String>) = (asked, Generator::Fsr, wanted);
        assert_eq!(missing(&stands, refused), told(&stands, refused, false).starts_with("No frame generation"), "{stands:?} {refused}");
    }
}

const SAID: Said =
    Said { render: [64, 32], vectors_size: [64, 32], vectors_scale: [1.0; 2], jitter: [0.0; 2], reset: false, planes: [900.0, 0.2], fov: 1.0, inverted: true, vectors_jittered: false };

#[test]
fn inputs_reach_the_present_after_their_list_and_keep_a_reset() {
    let Some(gpu) = crate::render::testgpu::Gpu::get() else { return };
    let one = || texture(&gpu.device, &plain([64, 32], DXGI_FORMAT_R16G16_FLOAT, D3D12_RESOURCE_FLAG_NONE)).unwrap();
    let copies = Arc::new(Copies { depth: one(), vectors: one(), of: [(64, 32, 34); 2] });
    let inputs = |x: f32, reset| Inputs { copies: copies.clone(), said: Said { reset, jitter: [x, 0.0], ..SAID }, view: None, consumed: Default::default() };
    let mut way = Way { pending: Vec::new(), ran: None };
    let x = |i: &Option<Inputs>| i.as_ref().map(|i| (i.said.jitter[0], i.said.reset));
    way.recorded(10, inputs(1.0, true));
    way.recorded(11, inputs(2.0, false));
    way.ran(9);
    assert_eq!(x(&way.ran), None, "another list");
    way.ran(10);
    assert_eq!(x(&way.ran), Some((1.0, true)));
    way.ran(11);
    assert_eq!(x(&way.ran.take()), Some((2.0, true)), "nobody showed the first");
    way.ran(11);
    assert_eq!(x(&way.ran), None);
    (0..50).for_each(|n| way.recorded(n, inputs(0.0, false)));
    assert_eq!(way.pending.len(), 8);
}

fn camera_at(at: [f32; 3], yaw: f32) -> Camera {
    let (s, c) = yaw.sin_cos();
    Camera { matrix: [[c, 0.0, -s, 0.0], [0.0, 1.0, 0.0, 0.0], [s, 0.0, c, 0.0], [at[0], at[1], at[2], 1.0]], near: 0.2, far: 900.0, degrees: 60.0, aspect: 1.5 }
}

/// For whoever turns a picture.
pub(in super::super) const SAID_SMALL: Said = Said { render: [640, 360], vectors_size: [640, 360], ..SAID };

/// For whoever tries the window with it.
pub(in super::super) const SAID_LARGE: Said = Said { render: [1280, 720], vectors_size: [1280, 720], ..SAID };

pub(in super::super) fn view_with(at: [f32; 3], near: f32, far: f32, degrees: f32, aspect: f32) -> View {
    View::of(&Camera { near, far, degrees, aspect, ..camera_at(at, 0.0) }, [far, near], degrees.to_radians(), true).unwrap()
}

pub(in super::super) fn view_at(x: f32) -> View {
    View::of(&camera_at([x, 0.0, 0.0], 0.0), [900.0, 0.2], 60f32.to_radians(), true).unwrap()
}

#[test]
fn a_point_is_where_the_other_camera_sees_it() {
    let fov = 60f32.to_radians();
    let view = |at, yaw| View::of(&camera_at(at, yaw), [900.0, 0.2], fov, true).unwrap();
    let (a, b) = (view([10.0, 2.0, 5.0], 0.1), view([10.5, 2.0, 4.0], 0.15));
    let through = |p: [f64; 4], m: &M4| -> [f64; 4] { std::array::from_fn(|j| (0..4).map(|i| p[i] * m[i][j]).sum()) };
    let flat = |p: [f64; 4]| [p[0] / p[3], p[1] / p[3], p[2] / p[3]];
    let sees = |v: &View, p| flat(through(through(p, &v.from_world), &v.to_clip));
    let point = [12.0, 3.0, -20.0, 1.0];
    let (from, want) = (sees(&a, point), sees(&b, point));
    assert!(from[2] > 0.0 && from[2] < 1.0);
    let got = flat(through([from[0], from[1], from[2], 1.0], &a.to(&b)));
    assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-5), "{got:?} {want:?}");
    // Not the upscaler's camera, or none at all.
    assert!(View::of(&camera_at([0.0; 3], 0.0), [900.0, 0.1], fov, true).is_none());
    assert!(View::of(&camera_at([0.0; 3], 0.0), [900.0, 0.2], fov * 1.1, true).is_none());
    assert!(View::of(&camera_at([f32::NAN; 3], 0.0), [900.0, 0.2], fov, true).is_none());
}

#[test]
fn the_worlds_first_frames_go_without_on_the_cards_that_stopped() {
    // AMD's and Intel's on Windows; who says a number has it on any card.
    assert_eq!([0x1002, 0x8086, 0x10de].map(|maker| holds(None, Some(maker), false)), [HOLDS, HOLDS, 0]);
    assert_eq!([holds(None, Some(0x1002), true), holds(None, None, false), holds(Some("0"), Some(0x1002), false), holds(Some(" 9 "), Some(0x10de), true)], [0, 0, 0, 9]);
    let mut hold = Hold { without: 0, left: 3 };
    let mut run = |n: u32, inputs, paused| (0..n).filter(|_| hold.step(inputs, paused, 3)).count();
    assert_eq!(run(50, true, false), 3, "the start");
    run(LOADS, false, false);
    assert_eq!(run(50, true, false), 0, "a moment without inputs");
    run(LOADS, false, false);
    assert_eq!(run(50, true, false), 0, "another one is not added to it");
    run(1000, false, true);
    assert_eq!(run(50, true, false), 0, "the map");
    run(LOADS + 1, false, false);
    assert_eq!(run(50, true, false), 3, "a loading screen");
}
