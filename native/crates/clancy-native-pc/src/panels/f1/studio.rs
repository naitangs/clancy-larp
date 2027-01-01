//! F1 tools. Everything except an explicitly started measurement sleeps outside the menu.
use super::*;
use crate::panels::f1::{extra, picture, share, tools};
use crate::panels::f1::base::gpu::overlay::{display, perf};
use std::{fs, path::PathBuf, time::Instant};

type Snapshot = Vec<(Item, usize)>;
/// The goals: the names of their texts (`tools.goal.*`, and their help).
pub(in crate::panels::f1) const GOALS: [&str; 7] = [
    "tools.goal.quality30",
    "tools.goal.fps",
    "tools.goal.balanced",
    "tools.goal.max",
    "tools.goal.native",
    "tools.goal.latency",
    "tools.goal.quality60",
];
const MODES: [&str; 6] = [
    "native",
    "ultra quality",
    "quality",
    "balanced",
    "performance",
    "ultra performance",
];
#[derive(Clone, Copy, PartialEq)]
enum PageId {
    Home,
    Advisor,
    Profiles,
    Changes,
    About,
    Rename,
    /// The benchmark's plan for a goal: console profile, steps, time; Start.
    Plan,
    /// The last benchmark's results.
    Results,
}
#[derive(Default)]
pub(super) struct Studio {
    page: Option<PageId>,
    pub(super) phase: u8,
    motion: Option<Instant>,
    cursor: usize,
    armed: Option<usize>,
    pub(super) initial: Snapshot,
    pub(super) last: Snapshot,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    pins: Vec<Item>,
    pub(super) result: String,
    preview: Option<Snapshot>,
    hidden: bool,
    slot: usize,
    /// When all six settings slots are in use: the one a benchmark result replaces
    /// (Left / Right on the plan page's Replaces row picks it).
    replace: usize,
    /// The plan page's goal and console profile (Series S: true).
    plan_goal: usize,
    plan_s: bool,
    /// The plan page's ray tracing choice (on: hardware).
    plan_rt: bool,
    /// The plan page's Ray Reconstruction choice (with ray tracing on).
    plan_rr: bool,
    /// The plan page's resolution (of the setting's choices; `None`: as it is set now).
    plan_res: Option<usize>,
    /// The plan page's DLSS 5 choice.
    plan_nr: bool,
    /// The results page's rows and the slot the result was saved to.
    results: Vec<(String, String)>,
    results_slot: Option<usize>,
    names: Vec<String>,
    typing: String,
    gpu: String,
    recommended: usize,
    origin: Option<Item>,
    section: Vec<Item>,
    baseline: Option<f64>,
    pub(super) graph: Vec<[f32; 3]>,
    pub(super) scale: u32,
}
/// The selection's ease-in (the tab underline growing, the row's highlight fading in) is
/// off: each of its steps painted the whole box again, three extra paints on every move,
/// which cost frames while scrolling (owner, 2026-12-15). The box is drawn finished at once.
pub(in crate::panels::f1) fn animate(s: &mut State, begin: bool) -> bool {
    let u = edit(s);
    if begin {
        u.motion = None;
        u.phase = 3;
        return false;
    }
    if u.hidden {
        return false;
    }
    if let Some(start) = u.motion {
        let phase = (start.elapsed().as_millis() / 50).min(3) as u8;
        if phase == 3 {
            u.motion = None;
        }
        if phase != u.phase {
            u.phase = phase;
            return true;
        }
    }
    false
}
fn ui(s: &State) -> &Studio {
    &s.menu.look.studio
}
fn edit(s: &mut State) -> &mut Studio {
    &mut s.menu.look.studio
}
pub(in crate::panels::f1) fn active(s: &State) -> bool {
    ui(s).page.is_some()
}
pub(super) fn pins(s: &State) -> &[Item] {
    &ui(s).pins
}

fn snapshot(s: &State) -> Snapshot {
    let mut out = Vec::new();
    for (i, o) in s.opts.iter().enumerate() {
        if matches!(o.def.page, Page::Picture | Page::Untested) && o.env.is_none() {
            out.push((Item::Opt(i), menu::index(o.wanted)));
        }
    }
    for (i, o) in extra::STARTS.iter().enumerate() {
        if o.store == extra::Store::Menu && !extra::fixed(i) {
            out.push((Item::Start(i), extra::current(s, i)));
        }
    }
    for k in neural::rows() {
        out.push((Item::Neural(k), neural::row(k).at));
    }
    if !menu::console_fixed() {
        out.push((Item::Console, menu::series_s(s) as usize));
    }
    out
}
fn assign(s: &mut State, dest: &Snapshot) {
    let now = snapshot(s);
    for &(i, v) in dest {
        if now.iter().any(|&(a, b)| a == i && v != b) {
            set_to(s, i, v);
        }
    }
    picture::set_pending(None);
}
fn push(stack: &mut Vec<Snapshot>, snap: Snapshot) {
    if stack.len() >= 40 {
        stack.remove(0);
    }
    stack.push(snap);
}
pub(in crate::panels::f1) fn remember(s: &mut State) {
    if ui(s).hidden || ui(s).last.is_empty() {
        return;
    }
    let now = snapshot(s);
    let u = edit(s);
    if now != u.last {
        push(&mut u.undo, std::mem::replace(&mut u.last, now));
        u.redo.clear();
    }
}
fn history(s: &mut State, undo: bool) {
    let u = edit(s);
    let target = if undo { u.undo.pop() } else { u.redo.pop() };
    if let Some(target) = target {
        let prev = snapshot(s);
        assign(s, &target);
        let now = snapshot(s);
        let u = edit(s);
        u.last = now;
        push(if undo { &mut u.redo } else { &mut u.undo }, prev);
        s.menu.note = Some(
            if undo {
                tr("tools.note.undone")
            } else {
                tr("tools.note.redone")
            }
            .into(),
        );
    } else {
        s.menu.note = Some(tr("tools.note.no_more").to_owned());
    }
}
fn dir(s: &State) -> PathBuf {
    s.path.with_file_name("GraphicsProfiles")
}
pub(in crate::panels::f1) fn slot(s: &State, n: usize) -> PathBuf {
    dir(s).join(format!("profile-{}.ini", n + 1))
}
pub(in crate::panels::f1) fn write(s: &State, path: PathBuf, text: &str) -> std::io::Result<()> {
    fs::create_dir_all(dir(s))?;
    let tmp = path.with_extension("ini.new");
    fs::write(&tmp, text)?;
    fs::rename(tmp, path)
}
pub(in crate::panels::f1) fn profile(s: &State) -> String {
    share::render(&share::snapshot(s))
}
fn key(s: &State, item: Item) -> String {
    match item {
        Item::Opt(i) => s.opts[i].def.key.into(),
        Item::Start(i) => format!("+{}", extra::STARTS[i].key),
        Item::Neural(k) => format!("nr.{k}"),
        Item::Console => "console".into(),
        _ => String::new(),
    }
}
pub(in crate::panels::f1) fn opened(s: &mut State) {
    let snap = snapshot(s);
    if ui(s).initial.is_empty() {
        backup(s);
        let list = menu::value(s, "quick_pins").unwrap_or_default();
        let pins = snap
            .iter()
            .filter_map(|&(i, _)| list.split(',').any(|k| k == key(s, i)).then_some(i))
            .collect();
        let scale = menu::value(s, "menu_scale")
            .and_then(|x| x.parse().ok())
            .unwrap_or(100u32)
            .clamp(80, 125);
        let u = edit(s);
        u.initial = snap.clone();
        u.pins = pins;
        u.scale = scale;
    }
    let fps = display::rates().map(|r| r.fps);
    let u = edit(s);
    u.last = snap;
    u.baseline = fps;
    u.page = None;
    u.phase = 3;
    u.motion = None;
    u.hidden = false;
    u.graph.clear();
    if !u.result.is_empty() {
        s.menu.note = Some(u.result.clone());
    }
}
pub(in crate::panels::f1) fn tick(s: &mut State) {
    let (rates, busy, mem) = perf::live();
    let u = edit(s);
    if u.graph.len() >= 48 {
        u.graph.remove(0);
    }
    u.graph.push([
        rates
            .filter(|r| r.fps > 0.0)
            .map_or(0., |r| (1000. / r.fps) as f32),
        busy.unwrap_or(0.) as f32,
        mem.map_or(0., |(a, b)| 100. * a as f32 / b.max(1) as f32),
    ]);
}
pub(in crate::panels::f1) fn option(s: &State, k: &str, val: &str) -> Option<(Item, usize)> {
    let i = s
        .opts
        .iter()
        .position(|o| o.def.key == k && o.env.is_none())?;
    let n = if val == "default" {
        0
    } else {
        1 + s.opts[i].def.choices.iter().position(|c| c.text == val)?
    };
    Some((Item::Opt(i), n))
}
/// A goal's settings as the settings file's keys and values, with `mode` (of [`MODES`]) as the
/// upscaler mode for the 30 FPS goal.
fn plan_pairs(s: &State, goal: usize, mode: usize) -> Vec<(&'static str, &'static str)> {
    let mut pairs = match goal {
        0 => vec![
            ("frame_rate", "30"),
            ("frame_generation", "off"),
            ("upscaler_mode", MODES[mode]),
        ],
        1 => vec![
            ("frame_rate", "unlimited"),
            ("upscaler_mode", "performance"),
            ("texture_detail", "1 level down"),
        ],
        2 => vec![
            ("upscaler_mode", MODES[ui(s).recommended]),
            ("texture_detail", "default"),
        ],
        3 => vec![
            ("upscaler_mode", "native"),
            ("texture_detail", "default"),
            ("frame_generation", "off"),
        ],
        4 => vec![
            ("upscaler", "off"),
            ("frame_generation", "off"),
            ("scaling_mode", "1/1"),
        ],
        // Stable 60 without a test: capped at 60 real frames, the suggested upscaler mode.
        6 => vec![
            ("frame_rate", "60"),
            ("frame_generation", "off"),
            ("upscaler_mode", MODES[ui(s).recommended]),
        ],
        _ => vec![
            ("frame_generation", "off"),
            ("frame_rate", "unlimited"),
            ("reflex", "on"),
        ],
    };
    if (goal < 4 || goal == 6) && !upscaler_on(s) {
        pairs.push(("upscaler", "default"));
    }
    pairs
}
fn plan(s: &State, goal: usize, mode: usize) -> Snapshot {
    let mut out: Snapshot = plan_pairs(s, goal, mode)
        .into_iter()
        .filter_map(|(k, v)| option(s, k, v))
        .collect();
    if goal == 4 || goal == 1 {
        out.push((Item::Neural("enabled"), 0));
    }
    out
}
fn tr(key: &str) -> &str {
    crate::panels::f1::base::core::i18n::text(key)
}
fn fmt(key: &str, args: &[&dyn std::fmt::Display]) -> String {
    crate::panels::f1::base::core::i18n::format(key, args)
}
/// Whole minutes, at least one.
fn mins(secs: f32) -> u32 {
    ((secs.max(0.0) / 60.0).ceil() as u32).max(1)
}
/// A step over a setting of the title's (or the layer's) with `values` from the best down;
/// only values this build offers and the environment does not fix; none with fewer than two.
fn opt_step(s: &State, key: &str, weight: f32, values: &[&str]) -> Option<crate::panels::f1::base::optimise::Step> {
    let (Item::Opt(o), _) = option(s, key, values[0])? else { return None };
    let values: Vec<crate::panels::f1::base::optimise::Candidate> = values
        .iter()
        .filter_map(|v| {
            let (_, n) = option(s, key, v)?;
            Some(crate::panels::f1::base::optimise::Candidate {
                label: s.opts[o].display_text(menu::pick(n)),
                settings: vec![(key.to_owned(), (*v).to_owned())],
            })
        })
        .collect();
    (values.len() >= 2).then(|| crate::panels::f1::base::optimise::Step {
        key: key.to_owned(),
        label: menu::setting_label(s.opts[o].def).to_owned(),
        weight,
        values,
    })
}
/// What the player chose on the plan page besides the goal and the console profile, each
/// `None` where the run leaves it as it is (not choosable here). These are never tuned: every
/// flight runs with them and the saved profile keeps them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::panels::f1) struct Choices {
    pub rays: Option<bool>,
    pub rr: Option<bool>,
    pub resolution: Option<&'static str>,
    pub dlss5: Option<bool>,
}
impl Choices {
    /// Whether the run needs DLSS as the upscaler (DLSS 5 or Ray Reconstruction on).
    fn dlss(&self) -> bool {
        self.dlss5 == Some(true) || (self.rr == Some(true) && self.rays != Some(false))
    }
}
/// Whether the player can choose start row `key` for the run: the row is in this build and
/// neither the environment nor the command line fixes it.
fn start_choosable(key: &str) -> bool {
    extra::start(key).is_some_and(|i| !extra::fixed(i) && !crate::panels::f1::lighting::locked(key))
}
fn rays_choosable() -> bool {
    start_choosable("ray_tracing")
}
/// DLSS 5 needs DLSS as the upscaler, which the run must be able to set.
fn dlss5_choosable(s: &State) -> bool {
    option(s, "upscaler", "dlss").is_some()
}
/// The resolution setting's choices, where the run can set it (no variable fixes it).
fn resolutions(s: &State) -> Option<(usize, Vec<&'static str>)> {
    let Some((Item::Opt(i), _)) = option(s, "resolution", "default") else { return None };
    Some((i, s.opts[i].def.choices.iter().map(|c| c.text).collect()))
}
/// The plan's choices to begin with: what the player runs now.
fn choices_now(s: &State) -> (bool, bool, Option<usize>, bool) {
    let rr = menu::value(s, "ray_reconstruction").is_some_and(|v| v == "1");
    let res = resolutions(s).and_then(|(i, _)| s.opts[i].wanted);
    let nr = super::super::neural::row("enabled").at == 1;
    (rays_now(s), rr, res, nr)
}
/// The plan's ray tracing to begin with: what the player runs now (the row's kept value, else
/// the card's default: off on AMD RX 6000 and 8 GB cards).
fn rays_now(s: &State) -> bool {
    match extra::start("ray_tracing").and_then(|i| extra::STARTS[i].values.get(extra::current(s, i))).map(|v| v.0) {
        Some(v) => v == "hardware",
        None => !crate::panels::f1::base::gpu::ray_tracing_off(),
    }
}
/// The benchmark's steps for `goal`, those measured without a restart first: upscaler mode
/// (not for Native), texture detail, draw distance, crowd and traffic: what `scene::bench`
/// measures. Each step's values go from the best picture down; the weight is what a step down
/// costs the picture in the pick.
pub(in crate::panels::f1) fn bench_steps(s: &State, goal: usize) -> Vec<crate::panels::f1::base::optimise::Step> {
    let mut steps = Vec::new();
    if goal != 4 {
        let modes: &[&str] = if goal == 3 {
            &["native", "quality", "balanced", "performance"]
        } else {
            &["quality", "balanced", "performance", "ultra performance"]
        };
        steps.extend(opt_step(s, "upscaler_mode", 1.0, modes));
    }
    steps.extend(opt_step(s, "texture_detail", 0.8, &["full", "1 level down", "2 levels down"]));
    steps.extend(opt_step(s, "draw_distance", 0.7, &["100%", "80%", "60%"]));
    // Crowd and traffic as one step: both take load off the CPU in the same streets.
    let crowd = opt_step(s, "crowd_density", 0.6, &["100%", "65%", "40%"]);
    let traffic = opt_step(s, "traffic_density", 0.6, &["100%", "65%", "40%"]);
    match (crowd, traffic) {
        (Some(mut people), Some(cars)) if people.values.len() == cars.values.len() => {
            for (a, b) in people.values.iter_mut().zip(cars.values) {
                a.settings.extend(b.settings);
            }
            people.key = "density".into();
            people.label = tr("bench.step.density").to_owned();
            steps.push(people);
        }
        (people, cars) => steps.extend(people.or(cars)),
    }
    steps
}
/// Settings every flight of `goal` has: the frame rate uncapped and no generated frames (the
/// numbers say what the card renders); Low latency with Reflex; Native with the upscaler off
/// at the full render size; the others with an upscaler for the upscaler step. Ray tracing
/// and the plan's other choices (`c`) as the player made them, for every flight.
fn bench_fixed(s: &State, goal: usize, c: &Choices) -> Vec<(String, String)> {
    let mut pairs = vec![("frame_rate", "unlimited"), ("frame_generation", "off")];
    if goal == 5 {
        pairs.push(("reflex", "on"));
    }
    pairs.extend(upscaler_pairs(s, goal, c));
    let mut out = known(s, pairs);
    out.extend(chosen(c));
    out
}
/// The upscaler a run of `goal` measures and saves with: Native with none at the full render
/// size (DLAA where DLSS 5 or Ray Reconstruction needs DLSS); the others with DLSS where those
/// need it, else an upscaler where the player runs none.
fn upscaler_pairs(s: &State, goal: usize, c: &Choices) -> Vec<(&'static str, &'static str)> {
    match (goal, c.dlss()) {
        (4, true) => vec![("upscaler", "dlss"), ("upscaler_mode", "native")],
        (4, false) => vec![("upscaler", "off"), ("scaling_mode", "1/1")],
        (_, true) => vec![("upscaler", "dlss")],
        _ if !upscaler_on(s) => vec![("upscaler", "default")],
        _ => vec![],
    }
}
/// The plan's choices as the job's settings: the resolution, the start rows and DLSS 5's key.
fn chosen(c: &Choices) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(size) = c.resolution {
        out.push(("resolution".to_owned(), size.to_owned()));
    }
    if let Some(on) = c.rays {
        out.push(("+ray_tracing".into(), if on { "hardware" } else { "off" }.into()));
    }
    if let Some(on) = c.rr {
        out.push(("+ray_reconstruction".into(), if on { "1" } else { "0" }.into()));
    }
    if let Some(on) = c.dlss5 {
        out.push((crate::panels::f1::base::optimise::DLSS5_KEY.into(), if on { "on" } else { "off" }.into()));
    }
    out
}
/// Settings the saved profile of `goal` gets on top of the run's picks: the goal's own, the
/// upscaler it measured with and the resolution chosen (the start rows and DLSS 5 the run set
/// are in the profile already).
fn bench_keep(s: &State, goal: usize, c: &Choices) -> Vec<(String, String)> {
    let mut pairs = match goal {
        0 => vec![("frame_rate", "30"), ("frame_generation", "off")],
        6 => vec![("frame_rate", "60"), ("frame_generation", "off")],
        1 => vec![("frame_rate", "unlimited")],
        3 | 4 => vec![("frame_generation", "off")],
        5 => vec![("frame_generation", "off"), ("frame_rate", "unlimited"), ("reflex", "on")],
        _ => vec![],
    };
    pairs.extend(upscaler_pairs(s, goal, c));
    if let Some(size) = c.resolution {
        pairs.push(("resolution", size));
    }
    known(s, pairs)
}
fn known(s: &State, pairs: Vec<(&str, &str)>) -> Vec<(String, String)> {
    pairs
        .into_iter()
        .filter(|(k, v)| option(s, k, v).is_some())
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}
/// The benchmark job for `goal` on a console profile with the plan's other choices (`c`; each
/// taken only where the player can choose it), as the plan page shows it and Start writes it
/// (its estimate counts the first start).
pub(in crate::panels::f1) fn bench_job(
    s: &State,
    goal: usize,
    series_s: bool,
    c: &Choices,
    back_to: &str,
) -> crate::panels::f1::base::optimise::Job {
    let rays = c.rays.filter(|_| rays_choosable());
    let rays_on = rays.unwrap_or_else(|| rays_now(s));
    let c = Choices {
        rays,
        rr: c.rr.filter(|_| rays_on && start_choosable("ray_reconstruction")),
        resolution: c
            .resolution
            .filter(|v| resolutions(s).is_some_and(|(_, all)| all.contains(v))),
        dlss5: c.dlss5.filter(|_| dlss5_choosable(s)),
    };
    let mut job = crate::panels::f1::base::optimise::Job::new(
        goal,
        series_s,
        back_to,
        bench_fixed(s, goal, &c),
        bench_keep(s, goal, &c),
        bench_steps(s, goal),
    );
    // Three places, each with six seconds to settle and ten measured.
    job.live_secs = 50.0;
    job.restart_began = Some(0);
    job
}
/// The results screen with `rows` (`label<TAB>value` lines, a first `#slot N`), kept as the
/// last results (`GraphicsProfiles\last-benchmark.txt`) and shown with the menu opened.
pub(in crate::panels::f1) fn show_results(s: &mut State, rows: &str) {
    if let Err(e) = write(s, dir(s).join("last-benchmark.txt"), rows) {
        tracing::warn!("benchmark results not kept: {e}");
    }
    read_results(s, rows);
    menu::open_now(s);
    open(s, PageId::Results);
    super::show(s);
}
fn read_results(s: &mut State, rows: &str) {
    let mut slot = None;
    let mut list = Vec::new();
    for line in rows.lines() {
        if let Some(n) = line.strip_prefix("#slot ") {
            slot = n.trim().parse::<usize>().ok().filter(|n| *n < 6);
        } else if let Some((a, b)) = line.split_once('\t') {
            list.push((a.to_owned(), b.to_owned()));
        }
    }
    let u = edit(s);
    u.results = list;
    u.results_slot = slot;
}
/// The plan page's rows.
#[derive(Clone, Copy, PartialEq, Debug)]
enum PlanRow {
    Goal,
    Console,
    Resolution,
    Rays,
    Rr,
    Dlss5,
    Base,
    Step(usize),
    Check,
    Total,
    Replace,
    Name,
    Start,
    Back,
}
fn on_off(on: bool) -> String {
    t(if on { "menu.choice.on" } else { "menu.choice.off" }).to_owned()
}
/// The plan's choices, where the player can make them.
fn plan_choices(s: &State) -> Choices {
    let u = ui(s);
    let rays = rays_choosable().then_some(u.plan_rt);
    Choices {
        rays,
        rr: (rays.unwrap_or_else(|| rays_now(s)) && start_choosable("ray_reconstruction"))
            .then_some(u.plan_rr),
        resolution: u.plan_res.and_then(|n| resolutions(s).and_then(|(_, all)| all.get(n).copied())),
        dlss5: dlss5_choosable(s).then_some(u.plan_nr),
    }
}
fn plan_job(s: &State) -> crate::panels::f1::base::optimise::Job {
    bench_job(s, ui(s).plan_goal, ui(s).plan_s, &plan_choices(s), crate::panels::f1::base::profiles::MAIN)
}
fn plan_rows(s: &State, job: &crate::panels::f1::base::optimise::Job) -> Vec<PlanRow> {
    let mut rows = vec![PlanRow::Goal, PlanRow::Console];
    let c = plan_choices(s);
    if resolutions(s).is_some() {
        rows.push(PlanRow::Resolution);
    }
    if c.rays.is_some() {
        rows.push(PlanRow::Rays);
    }
    if c.rr.is_some() {
        rows.push(PlanRow::Rr);
    }
    if c.dlss5.is_some() {
        rows.push(PlanRow::Dlss5);
    }
    rows.push(PlanRow::Base);
    rows.extend((0..job.steps.len()).map(PlanRow::Step));
    rows.extend([PlanRow::Check, PlanRow::Total]);
    if slots_full(s, ui(s).plan_goal) {
        rows.push(PlanRow::Replace);
    }
    rows.extend([PlanRow::Name, PlanRow::Start, PlanRow::Back]);
    rows
}
/// A step's values, best first.
fn chain(step: &crate::panels::f1::base::optimise::Step) -> String {
    step.values.iter().map(|v| v.label.as_str()).collect::<Vec<_>>().join(" → ")
}
fn plan_entries(s: &State) -> Vec<(String, String)> {
    let job = plan_job(s);
    let u = ui(s);
    let n = job.steps.len();
    plan_rows(s, &job)
        .into_iter()
        .map(|r| match r {
            PlanRow::Goal => (tr("bench.plan.goal").to_owned(), tr(GOALS[u.plan_goal]).to_owned()),
            PlanRow::Console => {
                let mut v = console_name(u.plan_s).to_owned();
                if menu::console_fixed() {
                    v = format!("{v} ({})", tr("bench.plan.console_fixed"));
                }
                (tr("bench.plan.console").to_owned(), v)
            }
            PlanRow::Resolution => (
                t("setting.resolution.label").to_owned(),
                match u.plan_res.and_then(|n| resolutions(s).and_then(|(_, all)| all.get(n).copied())) {
                    Some(size) => size.to_owned(),
                    None => tr("bench.plan.as_now").to_owned(),
                },
            ),
            PlanRow::Rays => (t("look.start.ray_tracing.label").to_owned(), on_off(u.plan_rt)),
            PlanRow::Rr => (t("look.start.ray_reconstruction.label").to_owned(), on_off(u.plan_rr)),
            PlanRow::Dlss5 => (tr("bench.plan.dlss5").to_owned(), on_off(u.plan_nr)),
            PlanRow::Base => (
                format!("1. {}", tr("bench.trial.base")),
                fmt("bench.plan.base_value", &[&mins(job.restart_secs)]),
            ),
            PlanRow::Step(i) => {
                let step = &job.steps[i];
                let more = step.values.len() - 1;
                let value = if step.restarts() {
                    fmt("bench.plan.restarts", &[&more, &mins(more as f32 * job.restart_secs)])
                } else {
                    fmt("bench.plan.flights", &[&more, &mins(more as f32 * job.live_secs)])
                };
                (format!("{}. {}", i + 2, step.label), value)
            }
            PlanRow::Check => (
                format!("{}. {}", n + 2, tr("bench.plan.check")),
                fmt("bench.plan.minutes", &[&mins(job.live_secs + crate::panels::f1::base::optimise::CHECK_EXTRA_SECS)]),
            ),
            PlanRow::Total => (
                tr("bench.plan.total").to_owned(),
                fmt("bench.plan.about", &[&mins(job.estimate_secs())]),
            ),
            PlanRow::Replace => {
                let (names, _) = slot_names(s);
                let r = u.replace;
                let name = names[r].clone().unwrap_or_else(|| fmt("tools.slot.number", &[&(r + 1)]));
                (tr("bench.plan.replace").to_owned(), fmt("bench.results.slot", &[&(r + 1), &name]))
            }
            PlanRow::Name => (tr("bench.results.saved_as").to_owned(), job.name()),
            PlanRow::Start => (tr("bench.plan.start").to_owned(), tr("bench.plan.start_value").to_owned()),
            PlanRow::Back => (tr("bench.plan.back").to_owned(), String::new()),
        })
        .collect()
}
/// The variable that fixes the frame-rate cap, if one does: the flights cannot run uncapped.
fn capped_by(s: &State) -> Option<&'static str> {
    s.opts
        .iter()
        .find(|o| o.def.key == "frame_rate" && o.env.is_some())
        .and_then(|o| o.def.env)
}
/// The plan page's help for row `at`.
fn plan_help(s: &State, at: usize) -> String {
    let job = plan_job(s);
    let row = plan_rows(s, &job).get(at).copied().unwrap_or(PlanRow::Start);
    let text = match row {
        PlanRow::Console => tr("bench.plan.console_help").to_owned(),
        PlanRow::Rays => tr("bench.plan.rays_help").to_owned(),
        PlanRow::Rr => tr("bench.plan.rr_help").to_owned(),
        PlanRow::Resolution => tr("bench.plan.resolution_help").to_owned(),
        PlanRow::Dlss5 => tr("bench.plan.dlss5_help").to_owned(),
        PlanRow::Base => tr("bench.plan.base_help").to_owned(),
        PlanRow::Step(i) => {
            let step = &job.steps[i];
            let mut x = fmt("bench.plan.step_help", &[&chain(step)]);
            if step.restarts() {
                x = format!("{x} {}", tr("bench.plan.restart_help"));
            }
            x
        }
        PlanRow::Check => tr("bench.plan.check_help").to_owned(),
        PlanRow::Total => tr("bench.plan.total_help").to_owned(),
        PlanRow::Replace => tr("bench.plan.replace_help").to_owned(),
        _ => tr("bench.plan.help").to_owned(),
    };
    // Flights run uncapped unless a variable fixes the cap: then the numbers stop at it.
    match (row, capped_by(s)) {
        (PlanRow::Base | PlanRow::Start | PlanRow::Goal, Some(var)) => {
            format!("{text}\n{}", fmt("bench.plan.capped", &[&var]))
        }
        _ => text,
    }
}
fn plan_act(s: &mut State, a: u32, i: usize) {
    let job = plan_job(s);
    let Some(row) = plan_rows(s, &job).get(i).copied() else { return };
    let turn = a & (LEFT | RIGHT | CONFIRM) != 0;
    match row {
        PlanRow::Console if turn => {
            if menu::console_fixed() {
                s.menu.note = Some(t("look.console.cli").to_owned());
            } else {
                let u = edit(s);
                u.plan_s = !u.plan_s;
            }
        }
        PlanRow::Rays if turn => {
            let u = edit(s);
            u.plan_rt = !u.plan_rt;
        }
        PlanRow::Rr if turn => {
            let u = edit(s);
            u.plan_rr = !u.plan_rr;
        }
        PlanRow::Dlss5 if turn => {
            let u = edit(s);
            u.plan_nr = !u.plan_nr;
        }
        PlanRow::Resolution if turn => {
            // As now, then each size of the setting's list, round and round.
            let n = resolutions(s).map_or(0, |(_, all)| all.len());
            let at = ui(s).plan_res.map_or(0, |i| i + 1);
            let next = if a & LEFT != 0 { (at + n) % (n + 1) } else { (at + 1) % (n + 1) };
            edit(s).plan_res = next.checked_sub(1);
        }
        PlanRow::Replace if turn => {
            let r = ui(s).replace;
            edit(s).replace = if a & LEFT != 0 { (r + 5) % 6 } else { (r + 1) % 6 };
        }
        PlanRow::Start if a & CONFIRM != 0 => {
            let goal = ui(s).plan_goal;
            let replace = slots_full(s, goal).then(|| ui(s).replace);
            let c = plan_choices(s);
            if let Err(why) = super::super::bench_run::begin(s, goal, ui(s).plan_s, &c, replace) {
                s.menu.note = Some(why);
            }
        }
        PlanRow::Back if a & CONFIRM != 0 => open(s, PageId::Advisor),
        _ => {}
    }
}
/// Shows `msg` as the advisor's last result (About page, the next F1 opening).
pub(in crate::panels::f1) fn set_result(s: &mut State, msg: &str) {
    edit(s).result = msg.to_owned();
}
fn temporary(s: &mut State, settings: &Snapshot) {
    for &(item, n) in settings {
        if let Item::Opt(i) = item {
            menu::temporary(s, i, menu::pick(n));
        }
    }
}
const PAGES: [PageId; 5] = [
    PageId::Home,
    PageId::Advisor,
    PageId::Profiles,
    PageId::Changes,
    PageId::About,
];
const TITLES: [&str; 5] = ["tools.quick", "tools.advisor", "tools.profiles", "tools.changed", "tools.about"];
fn open(s: &mut State, page: PageId) {
    if !active(s) {
        let list = tabs(s);
        let tab = s.menu.look.tab.min(list.len() - 1);
        let row = s.menu.look.row.get(tab).copied().unwrap_or(0);
        let item = rows(&list[tab]).get(row).copied();
        let sec = list[tab]
            .sections
            .iter()
            .find(|c| item.is_some_and(|i| c.items.contains(&i)))
            .map(|c| c.items.clone())
            .unwrap_or_default();
        edit(s).origin = item;
        edit(s).section = sec;
    }
    if page == PageId::Advisor && ui(s).gpu.is_empty() {
        #[cfg(windows)]
        let gpu = crate::panels::f1::base::rig::detect_in_game().gpu;
        #[cfg(not(windows))]
        let gpu: Option<crate::panels::f1::base::rig::Gpu> = None;
        let mb = gpu.as_ref().map(|g| g.budget_or_estimate().0).unwrap_or(0);
        let tier = suggested_tier(output_size(s).1, mb << 20);
        edit(s).recommended = match tier {
            "veryhigh" => 1,
            "high" => 2,
            "medium" => 3,
            _ => 4,
        };
        edit(s).gpu = gpu
            .map(|g| format!("{} • {} MB", g.name, mb))
            .unwrap_or("GPU unknown".into());
    }
    if page == PageId::Results && ui(s).results.is_empty() {
        let rows = fs::read_to_string(dir(s).join("last-benchmark.txt")).unwrap_or_default();
        read_results(s, &rows);
    }
    if page == PageId::Profiles {
        edit(s).names = (0..6)
            .map(|i| {
                menu::value(s, &format!("profile_name_{i}"))
                    .unwrap_or_else(|| fmt("tools.slot.number", &[&(i + 1)]))
            })
            .collect();
    }
    s.menu.look.shortcut = None;
    s.menu.look.bar = None;
    s.menu.look.open = None;
    s.menu.look.choosing = None;
    s.menu.note = None;
    let u = edit(s);
    u.page = Some(page);
    u.cursor = 0;
    u.armed = None;
}
fn leave(s: &mut State) {
    edit(s).page = None;
    edit(s).armed = None;
    s.menu.note = None;
}
fn changes(s: &State) -> Snapshot {
    let data = snapshot(s);
    ui(s)
        .initial
        .iter()
        .copied()
        .filter(|x| !data.contains(x))
        .collect()
}
fn describe(s: &State, (i, n): (Item, usize)) -> String {
    let value = match i {
        Item::Opt(o) => s.opts[o].display_text(menu::pick(n)),
        Item::Start(x) => t(extra::STARTS[x].values[n].1).to_owned(),
        Item::Neural(k) => neural::row(k).values[n].clone(),
        Item::Console => console_name(n == 1).into(),
        _ => String::new(),
    };
    format!("{} = {value}", label_of(s, i))
}
fn entries(s: &State, page: PageId) -> Vec<(String, String)> {
    let u = ui(s);
    let row = |a: &str, b: &str| (a.to_string(), b.to_string());
    match page {
        PageId::Home => vec![
            row(tr("tools.advisor"), tr("tools.value.goal")),
            row(tr("tools.undo"), "Ctrl + Z"),
            row(tr("tools.redo"), "Ctrl + Y"),
            row(tr("tools.pin"), "P"),
            row(tr("tools.revert"), tr("tools.value.opening")),
            row(tr("tools.reset_section"), tr("tools.value.defaults")),
            row(tr("tools.changed"), tr("tools.value.review")),
            row(tr("tools.profiles"), tr("tools.value.manage")),
            row(tr("tools.scale"), &format!("{}%", u.scale.max(80))),
            row(tr("tools.return"), tr("look.foot.back")),
        ],
        PageId::Advisor => GOALS
            .iter()
            .map(|g| row(tr(g), tr("tools.value.run")))
            .chain(GOALS.iter().map(|g| row(tr(g), tr("tools.value.apply"))))
            .chain(std::iter::once(row(tr("bench.results.open"), tr("bench.results.open_value"))))
            .collect(),
        PageId::Plan => plan_entries(s),
        PageId::Results => {
            let mut list = u.results.clone();
            if list.is_empty() {
                list.push(row(tr("bench.results.none"), ""));
            }
            if u.results_slot.is_some() {
                list.push(row(tr("bench.results.load"), tr("bench.results.load_value")));
            }
            list.push(row(tr("bench.plan.back"), ""));
            list
        }
        PageId::Profiles => vec![
            row(tr("tools.slot"), &u.names[u.slot]),
            row(tr("tools.slot.save"), tr("look.save_now.value")),
            row(tr("tools.slot.load"), tr("bench.results.load_value")),
            row(tr("tools.slot.rename"), tr("tools.value.name")),
            row(tr("tools.slot.copy"), &u.names[(u.slot + 1) % 6]),
            row(tr("tools.slot.session"), tr("tools.value.restore")),
            row(tr("tools.slot.test"), tr("tools.value.restore")),
            row(tr("look.share.import.label"), tr("look.share.import.value")),
            row(tr("look.share.export.label"), tr("look.share.export.value")),
            row(tr("tools.slot.earlier"), tr("tools.value.restore")),
        ],
        PageId::Changes => {
            let mut list: Vec<_> = changes(s)
                .into_iter()
                .map(|x| row(&describe(s, x), tr("tools.value.revert")))
                .collect();
            if list.is_empty() {
                list.push(row(tr("tools.note.none"), tr("look.foot.back")));
            }
            list
        }
        PageId::About => vec![
            row("Clancy", crate::panels::f1::base::gpu::build_name()),
            row(tr("tools.project"), "github.com/ka1qux/clancy-larp"),
            row(tr("look.foot.back"), ""),
        ],
        PageId::Rename => vec![row(tr("tools.slot.name"), &format!("{}|", u.typing))],
    }
}
fn pin(s: &mut State) {
    let Some(item) = ui(s)
        .origin
        .filter(|i| ui(s).initial.iter().any(|x| x.0 == *i))
    else {
        s.menu.note = Some(tr("tools.note.pick_first").to_owned());
        return;
    };
    let pins = &mut edit(s).pins;
    if pins.contains(&item) {
        pins.retain(|i| *i != item);
    } else {
        pins.push(item);
    }
    let text = ui(s)
        .pins
        .iter()
        .map(|&i| key(s, i))
        .collect::<Vec<_>>()
        .join(",");
    menu::set_value(s, "quick_pins", Some(&text));
    s.menu.note = Some(tr("tools.note.pinned").to_owned());
}
/// The six settings slots' names and whether each has a file.
fn slot_names(s: &State) -> ([Option<String>; 6], [bool; 6]) {
    (
        std::array::from_fn(|i| menu::value(s, &format!("profile_name_{i}"))),
        std::array::from_fn(|i| slot(s, i).is_file()),
    )
}

/// Whether goal `goal`'s result with the plan's console profile and ray tracing would find
/// no slot: all six in use, none named after it.
fn slots_full(s: &State, goal: usize) -> bool {
    let (names, used) = slot_names(s);
    let c = plan_choices(s);
    let name = crate::panels::f1::base::optimise::slot_name(goal, ui(s).plan_s, c.resolution, c.rays);
    crate::panels::f1::base::optimise::pick_slot(&names, &used, &name).is_none()
}

fn confirm(s: &mut State, index: usize) -> bool {
    if ui(s).armed == Some(index) {
        edit(s).armed = None;
        true
    } else {
        edit(s).armed = Some(index);
        s.menu.note = Some(tr("tools.note.confirm").to_owned());
        false
    }
}
fn restore_file(s: &mut State, path: PathBuf) {
    if !path.is_file() {
        s.menu.note = Some(tr("tools.note.empty").to_owned());
        return;
    }
    s.menu.note = Some(share::import_file(s, &path));
}
fn profile_action(s: &mut State, i: usize, back: bool) {
    let n = ui(s).slot;
    let path = slot(s, n);
    match i {
        0 => edit(s).slot = (n + if back { 5 } else { 1 }) % 6,
        1 | 4 => {
            let dest = if i == 1 {
                path.clone()
            } else {
                slot(s, (n + 1) % 6)
            };
            if dest.exists() && !confirm(s, i) {
                return;
            }
            let data = if i == 1 {
                Ok(profile(s))
            } else {
                fs::read_to_string(path)
            };
            s.menu.note = Some(match data.and_then(|d| write(s, dest, &d)) {
                Ok(()) => tr("tools.note.saved").to_owned(),
                Err(e) => e.to_string(),
            });
        }
        2 | 5 | 6 | 9 if confirm(s, i) => restore_file(
            s,
            match i {
                2 => path,
                5 => dir(s).join("previous.ini"),
                9 => dir(s).join("earlier.ini"),
                _ => dir(s).join("before-trial.ini"),
            },
        ),
        3 => {
            edit(s).typing = String::new();
            open(s, PageId::Rename);
        }
        7 | 8 => {
            leave(s);
            run_action(s, if i == 7 { Item::Import } else { Item::Export }, false);
        }
        _ => {}
    }
}
pub(super) fn act(s: &mut State, a: u32) {
    let Some(page) = ui(s).page else { return };
    if a & BACK != 0 {
        match page {
            PageId::Rename => open(s, PageId::Profiles),
            PageId::Plan | PageId::Results => open(s, PageId::Advisor),
            _ => leave(s),
        }
        return;
    }
    if page == PageId::Rename {
        if a & CONFIRM != 0 && !ui(s).typing.trim().is_empty() {
            let name = ui(s).typing.trim().to_string();
            menu::set_value(s, &format!("profile_name_{}", ui(s).slot), Some(&name));
            open(s, PageId::Profiles);
        }
        return;
    }
    if a & (NEXT_PAGE | PREV_PAGE) != 0 {
        let i = PAGES.iter().position(|p| *p == page).unwrap_or(0);
        open(s, PAGES[(i + if a & NEXT_PAGE != 0 { 1 } else { 4 }) % 5]);
        return;
    }
    let len = entries(s, page).len();
    let i = ui(s).cursor.min(len - 1);
    if a & (UP | DOWN) != 0 {
        edit(s).cursor = (i + if a & UP != 0 { len - 1 } else { 1 }) % len;
        edit(s).armed = None;
        s.menu.note = None;
        return;
    }
    if page == PageId::Plan {
        plan_act(s, a, i);
        return;
    }
    if a & CONFIRM == 0
        && !(a & (LEFT | RIGHT) != 0
            && (page == PageId::Profiles && i == 0 || page == PageId::Home && i == 8))
    {
        return;
    }
    match page {
        PageId::Home => match i {
            0 => open(s, PageId::Advisor),
            1 | 2 => history(s, i == 1),
            3 => pin(s),
            4 => {
                if let Some(&x) = ui(s).initial.iter().find(|x| Some(x.0) == ui(s).origin) {
                    assign(s, &vec![x]);
                    s.menu.note = Some(tr("tools.note.opening").to_owned())
                }
            }
            5 if confirm(s, i) => {
                let dest = ui(s)
                    .section
                    .iter()
                    .filter_map(|&i| match i {
                        Item::Opt(_) | Item::Start(_) => Some((i, 0)),
                        Item::Neural(k) => Some((i, neural::default_index(k))),
                        _ => None,
                    })
                    .collect();
                assign(s, &dest);
                s.menu.note = Some(tr("tools.note.section").to_owned());
            }
            6 => open(s, PageId::Changes),
            7 => open(s, PageId::Profiles),
            8 => {
                let scale = ui(s).scale;
                let next = if a & LEFT != 0 {
                    if scale <= 80 { 125 } else { scale - 5 }
                } else if scale >= 125 {
                    80
                } else {
                    scale + 5
                };
                edit(s).scale = next;
                menu::set_value(s, "menu_scale", Some(&next.to_string()));
            }
            9 => leave(s),
            _ => {}
        },
        PageId::Advisor if i < GOALS.len() => {
            // The plan first: what the run tests, on which console profile, how long.
            let series_s = menu::series_s(s);
            let (rays, rr, res, nr) = choices_now(s);
            let u = edit(s);
            u.plan_goal = i;
            u.plan_s = series_s;
            u.plan_rt = rays;
            u.plan_rr = rr;
            u.plan_res = res;
            u.plan_nr = nr;
            u.replace = 5;
            open(s, PageId::Plan);
        }
        PageId::Advisor if i == 2 * GOALS.len() => open(s, PageId::Results),
        PageId::Advisor if confirm(s, i) => {
            let i = i - GOALS.len();
            let dest = plan(s, i, 0);
            assign(s, &dest);
            leave(s);
            s.menu.note = Some(fmt("tools.note.applied", &[&tr(GOALS[i])]));
        }
        PageId::Profiles => profile_action(s, i, a & LEFT != 0),
        PageId::Changes => {
            if let Some(&x) = changes(s).get(i) {
                assign(s, &vec![x]);
                edit(s).cursor = 0;
            } else {
                leave(s)
            }
        }
        PageId::About => leave(s),
        PageId::Results => {
            let n = ui(s).results.len().max(1);
            match (ui(s).results_slot, i.checked_sub(n)) {
                (Some(slot_n), Some(0)) => restore_file(s, slot(s, slot_n)),
                (_, Some(_)) => open(s, PageId::Advisor),
                _ => {}
            }
        }
        _ => {}
    }
}
pub(super) fn click(s: &mut State, hit: card::Hit) {
    match hit {
        card::Hit::Tab(i) if i < PAGES.len() => open(s, PAGES[i]),
        card::Hit::Row { row, .. } if row > 0 && row <= entries(s, ui(s).page.unwrap()).len() => {
            if ui(s).cursor != row - 1 {
                edit(s).armed = None;
            }
            edit(s).cursor = row - 1;
            act(s, CONFIRM);
        }
        card::Hit::More => leave(s),
        card::Hit::Foot(key) => act(s, FOOT[key.min(FOOT.len() - 1)]),
        _ => {}
    }
}
pub(super) fn launch(s: &mut State, advisor: bool) {
    open(
        s,
        if advisor {
            PageId::Advisor
        } else {
            PageId::Home
        },
    );
}
pub(super) fn decorate(s: &State, v: &mut View) {
    let u = ui(s);
    let Some(page) = u.page else { return };
    v.expert = false;
    // The tools are a page of their own, not the simple view: its title says so (Expert
    // stays as it was underneath; anth_iv, 12-17).
    v.title = tr("tools.title").to_owned();
    let data = entries(s, page);
    let at = u.cursor.min(data.len() - 1);
    let tab = match page {
        PageId::Plan | PageId::Results => 1,
        _ => PAGES.iter().position(|p| *p == page).unwrap_or(2),
    };
    v.tabs = TITLES.iter().map(|t| tr(t).to_owned()).collect();
    v.tab = tab;
    v.help_title = data[at].0.clone();
    v.help_text=match page {
        PageId::Advisor=>format!("{}\n{}\n{}",u.gpu,tr(&format!("{}.help", GOALS[at % GOALS.len()])), if at < GOALS.len() {
            tr("bench.advisor.run_help_native")
        } else if at == 2 * GOALS.len() {
            tr("bench.results.help")
        } else {
            tr("tools.apply.help")
        }),
        PageId::Plan=>plan_help(s, at),
        PageId::Results=>tr("bench.results.help").to_owned(),
        PageId::Profiles=>tr("tools.profiles.help").to_owned(),
        PageId::Changes=>tr("tools.changed.help").to_owned(),
        PageId::Rename=>tr("tools.rename.help").to_owned(),
        PageId::About=>format!("{}\n{}",u.result,tr("tools.about.help")),
        PageId::Home=>format!("{}\n{}",u.origin.map(|i|label_of(s,i)).unwrap_or_default(),tr(if s.menu.look.pad {"tools.home.pad"} else {"tools.home.help"})),

    };
    v.options = match page {
        PageId::Advisor if at < 2 * GOALS.len() => plan(s, at % GOALS.len(), 0)
            .into_iter()
            .map(|x| (describe(s, x), false))
            .collect(),
        // What the run tests: every step with its values, best first.
        PageId::Plan => {
            let job = plan_job(s);
            let now = plan_rows(s, &job).get(at).copied();
            job.steps
                .iter()
                .enumerate()
                .map(|(i, st)| (format!("{}: {}", st.label, chain(st)), now == Some(PlanRow::Step(i))))
                .collect()
        }
        _ => vec![],
    };
    let heading = match page {
        PageId::Plan => tr("bench.plan.title").to_owned(),
        PageId::Results => tr("bench.results.title").to_owned(),
        _ => tr(TITLES[tab]).to_owned(),
    };
    v.lines = vec![Line::Heading(heading)];
    for (label, value) in data {
        v.lines.push(Line::Row {
            label,
            value,
            values: vec![],
            control: Control::Choice,
            dim: false,
            pending: false,
        });
    }
    v.picked = at + 1;
    v.bar = None;
    v.optimize = false;
    v.tools = true;
    v.choosing = None;
    v.top = None;
    v.search = None;
    v.tags = vec![vec![]; v.lines.len()];
    v.notes.clear();
    v.hover_tab = None;
}

pub(in crate::panels::f1) fn shortcuts(s: &mut State, keys: &[u8], fresh: &[u8]) -> bool {
    if ui(s).hidden {
        if !keys.contains(&0x56) && !keys.contains(&0x42) {
            if let Some(snap) = edit(s).preview.take() {
                temporary(s, &snap);
            }
            edit(s).hidden = false;
            mouse::clear_menu_clicks();
            show(s);
        }
        return true;
    }
    if s.menu.look.search.is_some()
        || s.menu.look.open.is_some()
        || s.menu.look.choosing.is_some()
        || s.menu.look.ask_reset
        || s.menu.look.ask_tempt
        || tools::list_open()
    {
        return false;
    }
    if ui(s).page == Some(PageId::Rename) {
        for &k in fresh {
            match k {
                13 => act(s, CONFIRM),
                27 => act(s, BACK),
                8 => {
                    edit(s).typing.pop();
                }
                32 | 48..=57 | 65..=90 if ui(s).typing.len() < 24 => edit(s).typing.push(k as char),
                _ => {}
            }
        }
        if !fresh.is_empty() {
            show(s);
        }
        return !keys.is_empty() || !fresh.is_empty();
    }
    if fresh.contains(&0x54) {
        if active(s) {
            leave(s)
        } else {
            launch(s, false)
        }
    } else if active(s) {
        return false;
    } else if keys.iter().any(|k| matches!(k, 17 | 162 | 163))
        && (fresh.contains(&90) || fresh.contains(&89))
    {
        history(s, fresh.contains(&90));
    } else if fresh.contains(&80) {
        launch(s, false);
        leave(s);
        pin(s);
    } else if fresh.contains(&86) || fresh.contains(&66) {
        if fresh.contains(&66)
            && let Some(old) = ui(s).undo.last()
        {
            let live:Snapshot=old.iter().copied().filter(|&(i,_)|matches!(i,Item::Opt(o) if matches!(s.opts[o].when(s.live),When::Now))).collect();
            let current = snapshot(s);
            edit(s).preview = Some(
                current
                    .into_iter()
                    .filter(|(i, _)| live.iter().any(|x| x.0 == *i))
                    .collect(),
            );
            temporary(s, &live);
        }
        edit(s).hidden = true;
        crate::panels::f1::base::gpu::overlay::hide();
        return true;
    } else {
        return false;
    }
    show(s);
    true
}
fn backup(s: &State) {
    if !s.path.is_file() {
        return;
    }
    let original = dir(s).join("previous.ini");
    let data = profile(s);
    if let Ok(old) = fs::read_to_string(&original) {
        if old == data {
            return;
        }
        if write(s, dir(s).join("earlier.ini"), &old).is_err() {
            return;
        }
    }
    if let Err(e) = write(s, original, &data) {
        tracing::warn!("F1 backup unavailable: {e}");
    }
}
