//! The options changed from their default, in a list of their own: a button beside the search on
//! the side bar ("Changed (N)") opens it. Each row has the option's title, where it is, what it is
//! now and its default, and two buttons: Go (to the row, as the search does) and Back to default.
//!
//! The list is made from the search's index ([`App::search_items`]): its rows that set a choice of
//! `launcher.ini` ([`Row::setting`](super::Row)) against [`crate::settings::DEFAULTS`], and F10's
//! options against the default the catalogue gives. There is no table of its own to go stale. The
//! list and its count are kept, and made again only when the choices, F10's values or what the
//! index depends on (the language, the catalogue, the PC read) differ from what it was made from.

use std::time::{Duration, Instant};

use super::*;
use crate::ui::share;

/// How long what the list is made from has to stay different before the list is made again (a
/// slider dragged across a page changes a choice at every frame).
const DEBOUNCE: Duration = Duration::from_millis(200);

/// How often F10's files are read again.
const READ_EVERY: Duration = Duration::from_secs(1);

/// An option that is not at its default: its entry in the index (where it is, to go there and to
/// say where), and what it is now and its default, in words.
#[derive(Clone, Debug)]
pub(in crate::ui) struct Changed {
    item: Item,
    now: String,
    default: String,
}

/// What the list was made from: the same again makes the same list.
struct Built {
    s: Settings,
    values: options::Values,
    lang: Lang,
    catalog: bool,
    hw: bool,
}

/// The list of the changed options, its count, and whether its panel is open.
#[derive(Default)]
pub(in crate::ui) struct ChangedView {
    pub(in crate::ui) open: bool,
    /// Asked to open (`--changed`), not yet open.
    start: bool,
    /// The panel was just opened: the keyboard goes into it, once.
    focus: bool,
    /// What had the keyboard when the panel opened, given back when it shuts.
    back: Option<egui::Id>,
    list: Vec<Changed>,
    built: Option<Built>,
    /// When what the list comes from was first found different from what it was made from.
    stale_since: Option<Instant>,
    /// The game folder F10's files were last looked for in, and when.
    seen: Option<(String, Instant)>,
    /// How many times the list was made, and F10's files were looked for.
    #[cfg(test)]
    made: u32,
    #[cfg(test)]
    reads: u32,
}

impl App {
    /// The panel open as soon as nothing else is being asked, as a picture of it asks for
    /// (`--changed`).
    pub fn open_changed(&mut self) {
        self.changed.start = true;
    }

    /// The panel opened, with the list made again at once (what a PC has here may have changed) and
    /// the keyboard to go into it.
    pub(in crate::ui) fn open_changed_panel(&mut self, ctx: &egui::Context) {
        self.changed.start = false;
        self.changed.open = true;
        self.changed.built = None;
        self.changed.focus = true;
        self.changed.back = ctx.memory(|m| m.focused());
        ctx.request_repaint();
    }

    /// The panel shut; `restore` gives the keyboard back to what had it.
    fn close_changed(&mut self, ctx: &egui::Context, restore: bool) {
        self.changed.open = false;
        self.changed.focus = false;
        if let Some(id) = self.changed.back.take()
            && restore
        {
            ctx.memory_mut(|m| m.request_focus(id));
        }
        ctx.request_repaint();
    }

    /// The panel `--changed` asked for, opened once a question or a note is answered.
    pub(in crate::ui) fn open_changed_when_free(&mut self, ctx: &egui::Context) {
        if self.changed.start && self.dialogs.is_empty() && !self.search.open {
            self.open_changed_panel(ctx);
        }
    }

    /// How many options are changed from their default (the count on the side bar).
    pub(in crate::ui) fn changed_count(&self) -> usize {
        self.changed.list.len()
    }

    /// F10's files were written here: read again at the next frame.
    pub(in crate::ui) fn game_files_changed(&mut self) {
        self.changed.seen = None;
        self.opts.read = None;
    }

    /// F10's values read again once a second, as its pages read them (F10 changes them while the
    /// game runs), for the pages not drawn. The files and their place (the game folder's title) are
    /// looked for only when the game folder changed or a second has passed, and not while the window
    /// has no focus (it reads as soon as it has it back).
    ///
    /// [`options::Values::read`] runs here, on the window's thread, on purpose: it reads three ini
    /// files of a few KB each, in the game's own data folder (a local disk, and the files are in
    /// the system's cache after the first read), at most once a second and only with the window in
    /// front, which takes well under a millisecond. A thread of its own would need a channel and a
    /// check that the game folder had not changed while it read (or an answer for another folder
    /// would be taken), and the list would come a frame late, for a cost nobody can see. The F10
    /// pages read the same way. If a read ever shows in a frame's time, this is the place to move
    /// it, with that check.
    fn read_game_values(&mut self, ctx: &egui::Context, now: Instant) {
        let lang = self.lang;
        if !matches!(&self.opts.cat, Some((have, Some(_))) if *have == lang) {
            return;
        }
        let game_dir = self.s.get("game_dir");
        let (same_dir, waited) = match &self.changed.seen {
            Some((dir, at)) => (dir == game_dir, now.saturating_duration_since(*at)),
            None => (false, READ_EVERY),
        };
        if (same_dir && waited < READ_EVERY) || (same_dir && !ctx.input(|i| i.focused)) {
            return;
        }
        let Some(layer) = self.root.layer.clone() else { return };
        let game_dir = game_dir.to_owned();
        let files = options::Files::of(&layer, &game_dir);
        self.changed.seen = Some((game_dir, now));
        #[cfg(test)]
        {
            self.changed.reads += 1;
        }
        let Some(files) = files else { return };
        let o = &mut self.opts;
        let Some((_, Some(cat))) = &o.cat else { return };
        o.values = options::Values::read(cat, &files);
        o.files = Some(files);
        o.read = Some(Instant::now());
    }

    /// Keeps the list: F10's catalogue asked for (once a language) and its values read, and the list
    /// made again only where what it comes from changed (after [`DEBOUNCE`], but at once the first
    /// time and when the panel opens). Called by the side bar each frame, so it compares and does
    /// no more.
    pub(in crate::ui) fn refresh_changed(&mut self, ctx: &egui::Context) {
        self.refresh_changed_at(ctx, Instant::now());
    }

    /// [`App::refresh_changed`] at the time `now`.
    fn refresh_changed_at(&mut self, ctx: &egui::Context, now: Instant) {
        self.load_catalog();
        if self.opts.rx.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.read_game_values(ctx, now);
        let same = self
            .changed
            .built
            .as_ref()
            .is_some_and(|b| b.s == self.s && b.values == self.opts.values && b.lang == self.lang && b.catalog == self.catalog_ready() && b.hw == self.hw.is_some());
        if same {
            self.changed.stale_since = None;
            return;
        }
        let waited = now.saturating_duration_since(*self.changed.stale_since.get_or_insert(now));
        if self.changed.built.is_none() || waited >= DEBOUNCE {
            self.make_changed();
            self.changed.stale_since = None;
        } else {
            ctx.request_repaint_after(DEBOUNCE - waited);
        }
    }

    fn make_changed(&mut self) {
        let list = self.changed_list();
        self.changed.built = Some(Built { s: self.s.clone(), values: self.opts.values.clone(), lang: self.lang, catalog: self.catalog_ready(), hw: self.hw.is_some() });
        self.changed.list = list;
        #[cfg(test)]
        {
            self.changed.made += 1;
        }
    }

    /// The entries of the index that stand for an option with a default, and are not at it.
    fn changed_list(&self) -> Vec<Changed> {
        let cat = match &self.opts.cat {
            Some((l, Some(cat))) if *l == self.lang => Some(cat),
            _ => None,
        };
        let mut out = Vec::new();
        for item in self.search_items() {
            let (now, default) = match &item.source {
                Source::None => continue,
                Source::Setting(key) => {
                    let Some(default) = crate::settings::default_of(key) else { continue };
                    let now = self.s.get(key);
                    if now == default {
                        continue;
                    }
                    (self.shown_setting(key, now), self.shown_setting(key, default))
                }
                Source::Game(store, key) => {
                    let Some(opt) = cat.and_then(|c| share::find_opt(c, *store, key)) else { continue };
                    let now = self.opts.values.get(opt);
                    if now == opt.default {
                        continue;
                    }
                    (share::game_label(opt, now), share::game_label(opt, &opt.default))
                }
            };
            out.push(Changed { item, now, default });
        }
        out
    }

    /// Whether the option `source` cannot be put back to its default now: the native controls are
    /// taken out by a task, and the switch of their page is off while another task works (its
    /// reason is [`App::t`]`("why_busy")`).
    fn back_is_busy(&self, source: &Source) -> bool {
        self.task.is_some() && matches!(source, Source::Setting("native_keys"))
    }

    /// The `n`th option of the list put back to its default, by the way its page sets it.
    fn back_to_default(&mut self, n: usize) {
        let Some(changed) = self.changed.list.get(n).cloned() else { return };
        if self.back_is_busy(&changed.item.source) {
            return;
        }
        match &changed.item.source {
            Source::Setting(key) => {
                if let Some(default) = crate::settings::default_of(key) {
                    self.apply_setting(key, default);
                }
            }
            Source::Game(store, key) => self.reset_game_option(*store, key),
            Source::None => {}
        }
        // The list as it is now, at the next frame (not after the debounce): it is under the pointer.
        self.changed.built = None;
    }

    /// The panel, over the page: the options changed, each with its two buttons; Esc, a click
    /// outside or Close shuts it.
    pub(in crate::ui) fn show_changed(&mut self, ctx: &egui::Context) {
        if !self.changed.open {
            return;
        }
        // A question or a note comes first.
        if !self.dialogs.is_empty() {
            self.close_changed(ctx, false);
            return;
        }
        let title = fmt(self.t("chg_title"), &[&self.changed.list.len().to_string()]);
        let (note, none, values, close) = (self.t("chg_note"), self.t("chg_none"), self.t("chg_values"), self.t("b_close"));
        let (go_word, back_word, go_named, back_named) = (self.t("chg_go"), self.t("chg_back"), self.t("chg_go_named"), self.t("chg_back_named"));
        // The row and whether it is Go (else Back to default), and Close.
        let mut act: Option<(usize, bool)> = None;
        // Go chosen with the pointer (not Enter or Space): only then is a second click held back.
        let mut by_pointer = false;
        let mut shut = false;
        // Where the keyboard goes when the panel opens: Close, so that a stray Enter shuts the panel
        // and puts nothing back; Tab goes to the rows' buttons.
        let mut close_id: Option<egui::Id> = None;
        // The native controls cannot be put back while a task works; the words say why.
        let why_busy = self.t("why_busy");
        let busy: Vec<bool> = self.changed.list.iter().map(|each| self.back_is_busy(&each.item.source)).collect();
        // Whether the pass is the one that measures the panel (its widgets are not seen yet, and it is
        // drawn again): the keyboard is asked for in the next one.
        let mut sizing = false;
        let frame = egui::Frame::new()
            .fill(c::CARD)
            .stroke(Stroke::new(1.0, c::CARD_LINE))
            .corner_radius(CornerRadius::same(R_MD))
            .inner_margin(egui::Margin::same(SP_MD as i8))
            .shadow(shadow_dialog());
        let id = egui::Id::unique("changed");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 72.0));
        let list = &self.changed.list;
        let shown = egui::Modal::new(id).area(area).frame(frame).backdrop_color(c::BACKDROP).show(ctx, |ui| {
            sizing = ui.is_sizing_pass();
            let w = (ctx.content_rect().width() - 120.0).clamp(320.0, 640.0);
            ui.set_width(w);
            ui.spacing_mut().item_spacing = vec2(SP_SM, SP_XS);
            ui.label(RichText::new(&title).font(cond(20.0)).color(c::TEXT));
            ui.add(egui::Label::new(RichText::new(note).font(desc()).color(c::SUB)).wrap());
            ui.add_space(SP_SM);
            if list.is_empty() {
                ui.add(egui::Label::new(RichText::new(none).font(body()).color(c::TEXT)).wrap());
            }
            // A compact list that scrolls past a few rows; Tab goes through its buttons.
            egui::ScrollArea::vertical().id_salt("changed").max_height((ctx.content_rect().height() - 300.0).max(160.0)).auto_shrink([false, true]).show(ui, |ui| {
                for (n, each) in list.iter().enumerate() {
                    if n > 0 {
                        let x = ui.max_rect().x_range();
                        let y = ui.cursor().top();
                        ui.painter().hline(x, y, Stroke::new(1.0, c::LINE));
                        ui.add_space(1.0);
                    }
                    ui.add_space(SP_SM);
                    egui::Sides::new().shrink_left().spacing(SP_MD).show(
                        ui,
                        |ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.add(egui::Label::new(RichText::new(&each.item.title).font(title_font()).color(c::TEXT)).wrap());
                                ui.add(egui::Label::new(RichText::new(&each.item.sub).font(desc()).color(c::SUB)).wrap());
                                ui.add(egui::Label::new(RichText::new(fmt(values, &[&each.now, &each.default])).font(desc()).color(c::SUB)).wrap());
                            });
                        },
                        |ui| {
                            // From the right: Back to default, then Go. A screen reader hears which option.
                            let locked = busy[n];
                            let back = ui.add_enabled_ui(!locked, |ui| button(ui, back_word, false, 0.0, CTL_H_SM)).inner;
                            let back = if locked { back.on_disabled_hover_text(why_busy) } else { back };
                            back.widget_info(|| {
                                let name = fmt(back_named, &[&each.item.title]);
                                egui::WidgetInfo::labeled(egui::Role::Button, !locked, if locked { format!("{name}, {why_busy}") } else { name })
                            });
                            if back.clicked() {
                                act = Some((n, false));
                            }
                            let go = button(ui, go_word, false, 0.0, CTL_H_SM);
                            go.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, fmt(go_named, &[&each.item.title])));
                            if go.clicked() {
                                act = Some((n, true));
                                by_pointer = go.clicked_by(egui::PointerButton::Primary);
                            }
                        },
                    );
                    ui.add_space(SP_SM);
                }
            });
            ui.add_space(SP_SM);
            // As tall as the button (a layout of its own would take the height left).
            let copy_word = self.t("chg_copy");
            let copy_lines: Vec<String> = self.changed.list.iter().map(|e| format!("{}: {} -> {}", e.item.title, e.default, e.now)).collect();
            ui.allocate_ui_with_layout(vec2(ui.available_width(), CTL_H), Layout::right_to_left(Align::Center), |ui| {
                let closing = button(ui, close, false, 96.0, CTL_H);
                close_id = Some(closing.id);
                if closing.clicked() {
                    shut = true;
                }
                if !copy_lines.is_empty() && button(ui, copy_word, false, 0.0, CTL_H).clicked() {
                    ctx.copy_text(copy_lines.join("\n"));
                }
            });
        });
        // The keyboard goes into the panel as it opens, so that Tab and Enter work in it at once. The
        // request is kept through the pass that measures the panel (a widget not seen cannot take it).
        if !sizing
            && std::mem::take(&mut self.changed.focus)
            && let Some(id) = close_id
        {
            ctx.memory_mut(|m| m.request_focus(id));
        }
        match act {
            Some((n, true)) => {
                let item = self.changed.list[n].item.clone();
                self.close_changed(ctx, false);
                self.go(ctx, &item);
                // As with the search: the second click of a double click on Go is not for the page.
                if by_pointer {
                    self.hold_clicks(ctx);
                }
            }
            Some((n, false)) => self.back_to_default(n),
            None if shut || shown.should_close() => self.close_changed(ctx, true),
            None => return,
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::folder;

    const NONE: egui::Modifiers = egui::Modifiers::NONE;

    /// A small F10 catalogue: a shadow option, a distance (a row of its own on Graphics), a menu
    /// option and a control.
    fn catalog() -> options::Catalog {
        let text = [
            "catalog\t1",
            "tab\tlook.tab.visuals\tVisuals",
            "section\tlook.section.shadows\tShadows",
            "option\tsettings\tshadows\tshadow_quality\tstart\t1\tShadow quality\tSharper shadows. Costs frames.",
            "value\t0\tLow",
            "value\t1\tHigh",
            "value\t2\tMax",
            "option\tsettings\tshadows\tgrass_lod\tnow\t1\tGrass\tHow far the grass is drawn.",
            "value\t1\t1",
            "value\t2\t2",
            "tab\tlook.tab.audio\tAudio",
            "section\tlook.section.mix\tMix",
            "option\tmenu\tmix\tmusic_volume\tnow\t5\tMusic volume\tHow loud the music is.",
            "value\t5\t50%",
            "value\t8\t80%",
            "tab\tlook.tab.controls\tControls",
            "section\tlook.section.keys\tKeys",
            "option\tcontrols\t-\twheel_invert\tstart\t0\tInvert wheel\tScroll the other way.",
            "value\t0\tOff",
            "value\t1\tOn",
        ]
        .join("\n");
        options::parse(&text).expect("a catalogue")
    }

    /// A launcher folder whose choices are all at their default, with F10's catalogue loaded (so
    /// that no `clancy.exe` is asked) and a title id for F10's files.
    fn window(name: &str) -> (PathBuf, App) {
        let (dir, mut app) = folder(name);
        std::fs::write(Path::new(app.s.get("game_dir")).join("MicrosoftGame.config"), "<Config><TitleId>7952987A</TitleId></Config>").unwrap();
        app.opts.cat = Some((Lang::En, Some(catalog())));
        // The test folder turns the memory check off; the default is on.
        app.s.set("memory_check", "on");
        (dir, app)
    }

    /// F10's three files, written as the game keeps them (read again at the next look).
    fn f10(app: &mut App, settings: &str, menu: &str, controls: &str) {
        let files = options::Files::of(app.root.layer.as_ref().unwrap(), app.s.get("game_dir")).unwrap();
        for (path, text) in [(&files.settings, settings), (&files.menu, menu), (&files.controls, controls)] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        app.game_files_changed();
    }

    /// A context whose window has the focus, as the one the panel is drawn in has (a context that has
    /// run no pass yet reads as without focus, and F10's files are not looked for).
    fn focused() -> egui::Context {
        let ctx = egui::Context::default();
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 700.0))), focused: true, ..Default::default() };
        let mut out = ctx.run_ui(input, |_| {});
        out.textures_delta.clear();
        ctx
    }

    /// The list looked at `ms` milliseconds after `t0`.
    fn look(app: &mut App, ctx: &egui::Context, t0: Instant, ms: u64) {
        app.refresh_changed_at(ctx, t0 + Duration::from_millis(ms));
    }

    /// A change given the time to be made: looked at, then again after the debounce.
    fn settle(app: &mut App, ctx: &egui::Context, t0: Instant, ms: u64) {
        look(app, ctx, t0, ms);
        look(app, ctx, t0, ms + 250);
    }

    /// The same, now (the window draws at the clock's time).
    fn settle_now(app: &mut App, ctx: &egui::Context) {
        app.refresh_changed_at(ctx, Instant::now());
        app.refresh_changed_at(ctx, Instant::now() + Duration::from_millis(300));
    }

    /// The titles of the list, in order.
    fn titles(app: &App) -> Vec<String> {
        app.changed.list.iter().map(|c| c.item.title.clone()).collect()
    }

    #[test]
    fn the_list_holds_what_differs_from_its_default_with_both_values() {
        let (dir, mut app) = window("changed-list");
        let ctx = focused();
        let t0 = Instant::now();
        look(&mut app, &ctx, t0, 0);
        assert_eq!(app.changed_count(), 0, "{:?}", titles(&app));
        app.s.set("vsync", "on");
        app.s.set("frame_rate", "90");
        app.s.set("exposure", "-0.5");
        app.s.set("native_keys", "on");
        f10(&mut app, "shadow_quality = 2\r\ngrass_lod = 2\r\n", "music_volume = 8\r\n", "");
        settle(&mut app, &ctx, t0, 2000);
        let t = |k| app.t(k).to_owned();
        // The table's rows in the order the pages draw them, then F10's options, then the distances.
        assert_eq!(titles(&app), [t("rate"), t("vsync"), t("exposure"), t("native_keys"), "Shadow quality".to_owned(), "Music volume".to_owned(), t("dist_grass")]);
        let words: Vec<(&str, &str)> = app.changed.list.iter().map(|c| (c.now.as_str(), c.default.as_str())).collect();
        assert_eq!(words, [("90 FPS", "Default (30)"), ("On", "Off"), ("-0.5", "0.0"), ("On", "Off"), ("Max", "High"), ("80%", "50%"), ("2", "1")]);
        // Where each is: the page and the heading, or the tab of F10's options.
        let sub = |i: usize| app.changed.list[i].item.sub.clone();
        assert_eq!(sub(1), format!("{} \u{203A} {}", t("tab_graphics"), t("grp_frame")));
        assert_eq!(sub(3), format!("{} \u{203A} {}", t("tab_game_mods"), t("grp_native_keys")));
        assert_eq!(sub(4), format!("{} \u{203A} {} \u{203A} Visuals", t("tab_graphics"), t("grp_game_options")));
        assert_eq!(app.changed.list[4].item.open, Open::Tab(0));
        assert_eq!(app.changed.list[5].item.open, Open::Tab(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_count_is_kept_and_made_again_only_when_something_changed_and_stayed_so() {
        let (dir, mut app) = window("changed-cache");
        let ctx = focused();
        let t0 = Instant::now();
        look(&mut app, &ctx, t0, 0);
        let made = app.changed.made;
        assert_eq!(made, 1);
        for ms in (100..900).step_by(50) {
            look(&mut app, &ctx, t0, ms);
        }
        assert_eq!(app.changed.made, made, "made again with nothing changed");
        // A choice changed: made once, after the debounce, not at the first look at it.
        app.s.set("vsync", "on");
        look(&mut app, &ctx, t0, 1000);
        look(&mut app, &ctx, t0, 1100);
        assert_eq!((app.changed.made, app.changed_count()), (made, 0), "made before its time");
        look(&mut app, &ctx, t0, 1250);
        for ms in (1300..1500).step_by(50) {
            look(&mut app, &ctx, t0, ms);
        }
        assert_eq!((app.changed.made, app.changed_count()), (made + 1, 1));
        // F10's value changed in its file (as F10 does while the game runs): once it is read.
        f10(&mut app, "shadow_quality = 2\r\n", "", "");
        settle(&mut app, &ctx, t0, 2000);
        assert_eq!((app.changed.made, app.changed_count()), (made + 2, 2));
        // Changed and changed back inside the debounce: the list is made once, as it is then.
        app.s.set("vsync", "off");
        look(&mut app, &ctx, t0, 3000);
        app.s.set("vsync", "on");
        look(&mut app, &ctx, t0, 3100);
        app.s.set("vsync", "off");
        look(&mut app, &ctx, t0, 3300);
        // Back to what it was at 3100: the wait began again at 3300, and the list is not made before it ends.
        assert_eq!((app.changed.made, app.changed_count()), (made + 2, 2), "made inside the debounce");
        look(&mut app, &ctx, t0, 3600);
        assert_eq!((app.changed.made, app.changed_count()), (made + 3, 1));
        // The language changes the words: made again.
        app.lang = Lang::Pt;
        app.opts.cat = Some((Lang::Pt, Some(catalog())));
        settle(&mut app, &ctx, t0, 5000);
        assert_eq!(app.changed.made, made + 4);
        // The catalogue not loaded: only the launcher's choices are in it.
        app.opts.cat = Some((Lang::Pt, None));
        settle(&mut app, &ctx, t0, 7000);
        assert_eq!(app.changed_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// F10's files are looked for (their place is read from the game folder's title) when the game
    /// folder changes or a second has passed, not at every frame, and not while the window has no
    /// focus.
    #[test]
    fn f10s_files_are_looked_for_once_a_second_and_not_without_focus() {
        let (dir, mut app) = window("changed-reads");
        let ctx = focused();
        let t0 = Instant::now();
        look(&mut app, &ctx, t0, 0);
        assert_eq!(app.changed.reads, 1);
        for ms in (10..990).step_by(10) {
            look(&mut app, &ctx, t0, ms);
        }
        assert_eq!(app.changed.reads, 1, "looked for at every frame");
        look(&mut app, &ctx, t0, 1000);
        assert_eq!(app.changed.reads, 2);
        // Another game folder: at once.
        app.s.set("game_dir", dir.join("elsewhere").display().to_string());
        look(&mut app, &ctx, t0, 1100);
        assert_eq!(app.changed.reads, 3);
        // No focus: not read, however long since; read as it comes back.
        let frame = |app: &mut App, focused: bool, ms: u64| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 700.0))), focused, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| app.refresh_changed_at(ui.ctx(), t0 + Duration::from_millis(ms)));
            out.textures_delta.clear();
        };
        frame(&mut app, false, 5000);
        assert_eq!(app.changed.reads, 3);
        frame(&mut app, true, 5000);
        assert_eq!(app.changed.reads, 4);
        // The game folder changing is looked at even without focus.
        app.s.set("game_dir", dir.join("game").display().to_string());
        frame(&mut app, false, 5100);
        assert_eq!(app.changed.reads, 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn back_to_default_goes_the_way_the_page_goes() {
        let (dir, mut app) = window("changed-back");
        let ctx = focused();
        let t0 = Instant::now();
        app.s.set("native_keys", "on");
        app.s.set("vsync", "on");
        app.s.set("frame_rate", "90");
        f10(&mut app, "shadow_quality = 2\r\n", "music_volume = 8\r\n", "wheel_invert = 1\r\n");
        look(&mut app, &ctx, t0, 0);
        assert_eq!(app.changed_count(), 6, "{:?}", titles(&app));
        for n in 0..10 {
            if app.changed_count() == 0 {
                break;
            }
            // Put back, the list made again at the next look (not after the debounce).
            app.back_to_default(0);
            look(&mut app, &ctx, t0, 10 + n);
        }
        assert_eq!(app.changed_count(), 0);
        for key in ["native_keys", "vsync", "frame_rate"] {
            assert_eq!(app.s.get(key), crate::settings::default_of(key).unwrap(), "{key}");
        }
        // The native controls taken out wait their turn, as the switch's own do.
        assert!(matches!(app.queued.front(), Some(Work::NativeKeys(false, false))));
        // F10's options are back in their files, as its rows and its buttons write them.
        let files = options::Files::of(app.root.layer.as_ref().unwrap(), app.s.get("game_dir")).unwrap();
        assert_eq!(options::value_in(&options::read_text(&files.settings), "shadow_quality").as_deref(), Some("1"));
        assert_eq!(options::value_in(&options::read_text(&files.menu), "music_volume").as_deref(), Some("5"));
        assert_eq!(options::value_in(&options::read_text(&files.controls), "wheel_invert").as_deref(), Some("0"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The words of every text a frame painted, and where.
    fn painted(out: &egui::FullOutput) -> Vec<(String, Rect)> {
        fn walk(shape: &egui::epaint::Shape, texts: &mut Vec<(String, Rect)>) {
            match shape {
                egui::epaint::Shape::Text(t) => texts.push((t.galley.job.text.clone(), t.visual_bounding_rect())),
                egui::epaint::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, texts)),
                _ => {}
            }
        }
        let mut texts = Vec::new();
        out.shapes.iter().for_each(|s| walk(&s.shape, &mut texts));
        texts
    }

    /// A frame of the window's top header bar (`width` wide) and the panel, with `events`: what it painted.
    fn frame_in(app: &mut App, ctx: &egui::Context, width: f32, events: Vec<egui::Event>) -> Vec<(String, Rect)> {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width.max(900.0), 700.0))), events, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            egui::Panel::top("header").exact_size(40.0).frame(egui::Frame::new().fill(c::HEADER)).show(ui, |ui| app.header(ui, ctx));
            app.show_changed(ui.ctx());
        });
        let texts = painted(&out);
        // No window to draw it in.
        out.textures_delta.clear();
        texts
    }

    fn frame(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) -> Vec<(String, Rect)> {
        frame_in(app, ctx, 224.0, events)
    }

    fn click(app: &mut App, ctx: &egui::Context, at: egui::Pos2) -> Vec<(String, Rect)> {
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(app, ctx, vec![egui::Event::PointerMoved(at)]);
        frame(app, ctx, vec![button(true)]);
        frame(app, ctx, vec![button(false)])
    }

    /// The place of the `n`th text of `words` from the top (the rows' buttons share their words).
    fn nth(texts: &[(String, Rect)], words: &str, n: usize) -> Rect {
        let mut found: Vec<Rect> = texts.iter().filter(|(w, _)| w == words).map(|(_, r)| *r).collect();
        found.sort_by(|a, b| a.top().total_cmp(&b.top()));
        found[n]
    }

    fn escape() -> Vec<egui::Event> {
        let key = |pressed| egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed, repeat: false, modifiers: NONE };
        vec![egui::Event::ModifiersChanged(NONE), key(true), key(false)]
    }

    fn has(texts: &[(String, Rect)], words: &str) -> bool {
        texts.iter().any(|(t, _)| t == words)
    }

    /// The side bar's button shows how many are changed and opens the panel; the panel lists them
    /// with their two buttons: Back to default puts one back, Go goes to its row; Esc shuts it.
    #[test]
    fn the_side_bars_button_opens_the_list_and_its_buttons_work() {
        let (dir, mut app) = window("changed-panel");
        let ctx = egui::Context::default();
        fonts(&ctx, false);
        style(&ctx);
        app.page = HOME;
        // Nothing changed: the button is the glyph alone.
        frame(&mut app, &ctx, Vec::new());
        let said = frame(&mut app, &ctx, Vec::new());
        let label_0 = fmt(app.t("chg_title"), &["0"]);
        let label_2 = fmt(app.t("chg_title"), &["2"]);
        assert!(has(&said, &label_0));
        app.s.set("vsync", "on");
        app.s.set("frame_rate", "90");
        settle_now(&mut app, &ctx);
        let said = frame(&mut app, &ctx, Vec::new());
        assert!(has(&said, &label_2), "the count: {:?}", said.iter().map(|(w, _)| w).collect::<Vec<_>>());
        assert!(!app.changed.open);
        // A click on it opens the panel, which has its title with the count and a row each; the
        // keyboard goes into it (the first Go).
        let at = nth(&said, &label_2, 0).center();
        click(&mut app, &ctx, at);
        assert!(app.changed.open);
        frame(&mut app, &ctx, Vec::new());
        let said = frame(&mut app, &ctx, Vec::new());
        assert!(ctx.memory(|m| m.focused()).is_some(), "the panel did not take the keyboard");
        assert!(has(&said, &fmt(app.t("chg_title"), &["2"])) && has(&said, app.t("vsync")) && has(&said, app.t("rate")));
        assert!(has(&said, &fmt(app.t("chg_values"), &["On", "Off"])) && has(&said, &fmt(app.t("chg_values"), &["90 FPS", app.t("v_rate_default")])));
        assert_eq!(said.iter().filter(|(w, _)| w == app.t("chg_back")).count(), 2);
        assert_eq!(said.iter().filter(|(w, _)| w == app.t("chg_go")).count(), 2);
        // Back to default on the first row (the frame rate, drawn before V-Sync).
        let at = nth(&said, app.t("chg_back"), 0).center();
        click(&mut app, &ctx, at);
        assert_eq!(app.s.get("frame_rate"), "30");
        assert!(app.s.on("vsync") && app.changed.open);
        let said2 = frame(&mut app, &ctx, Vec::new());
        assert!(has(&said2, &fmt(app.t("chg_title"), &["1"])) && !has(&said2, app.t("rate")));
        // Go to the row that is left: its page, lit, and the panel shut.
        let at = nth(&said2, app.t("chg_go"), 0).center();
        click(&mut app, &ctx, at);
        assert!(!app.changed.open);
        assert_eq!(app.page, GRAPHICS);
        assert_eq!(ctx.data(|d| d.get_temp::<Goto>(goto_id())).map(|g| (g.title, g.heading)), Some((app.t("vsync").to_owned(), false)));
        // Esc shuts it; the nothing-changed words when the last is put back.
        app.open_changed_panel(&ctx);
        frame(&mut app, &ctx, Vec::new());
        frame(&mut app, &ctx, Vec::new());
        app.s.set("vsync", "off");
        settle_now(&mut app, &ctx);
        let said = frame(&mut app, &ctx, Vec::new());
        assert!(has(&said, app.t("chg_none")) && has(&said, &fmt(app.t("chg_title"), &["0"])));
        frame(&mut app, &ctx, escape());
        assert!(!app.changed.open);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The side bar stays as wide as its pages need (224) with the changed options' button on it. In
    /// The top header shows Search and Changed cleanly without overlap across languages.
    #[test]
    fn the_side_bar_keeps_its_width_and_the_key_goes_where_it_does_not_fit() {
        let (dir, mut app) = window("changed-nav");
        let ctx = egui::Context::default();
        fonts(&ctx, true);
        style(&ctx);
        for lang in [Lang::En, Lang::Pt] {
            app.lang = lang;
            let _ = frame_in(&mut app, &ctx, 1140.0, Vec::new());
            let said = frame_in(&mut app, &ctx, 1140.0, Vec::new());
            let search = said.iter().find(|(s, _)| s.contains(app.t("search_open"))).expect("search button").1;
            let chg_prefix = fmt(app.t("chg_title"), &["0"]);
            let chg = said.iter().find(|(s, _)| s.contains(&chg_prefix)).expect("changed button").1;
            assert!(search.right() < chg.left() || chg.right() < search.left(), "{}: search overlaps changed", lang.code());
            assert!(app.t("search_tip").contains("Ctrl+K"), "{}: the tip lost the key", lang.code());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn enter() -> Vec<egui::Event> {
        let key = |pressed| egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed, repeat: false, modifiers: NONE };
        vec![egui::Event::ModifiersChanged(NONE), key(true), key(false)]
    }

    /// The panel opens with the keyboard on Close: an Enter at once shuts it and puts nothing back
    /// and goes nowhere.
    #[test]
    fn the_panel_opens_with_the_keyboard_on_close() {
        let (dir, mut app) = window("changed-close");
        let ctx = egui::Context::default();
        fonts(&ctx, false);
        style(&ctx);
        app.page = HOME;
        app.s.set("vsync", "on");
        settle_now(&mut app, &ctx);
        app.open_changed_panel(&ctx);
        for _ in 0..3 {
            frame(&mut app, &ctx, Vec::new());
        }
        assert!(app.changed.open && ctx.memory(|m| m.focused()).is_some(), "the panel did not take the keyboard");
        frame(&mut app, &ctx, enter());
        assert!(!app.changed.open, "Enter did not shut the panel: the keyboard is not on Close");
        assert!(app.s.on("vsync") && app.page == HOME);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The native controls are not put back to their default while a task works (the switch of their
    /// page is off then too); the other rows are, and the controls are once the task is done.
    #[test]
    fn the_native_controls_are_not_put_back_while_a_task_works() {
        let (dir, mut app) = window("changed-busy");
        let ctx = egui::Context::default();
        fonts(&ctx, false);
        style(&ctx);
        app.page = HOME;
        app.s.set("native_keys", "on");
        app.s.set("vsync", "on");
        settle_now(&mut app, &ctx);
        let place = |app: &App, key: &str| titles(app).iter().position(|t| t.as_str() == app.t(key)).expect(key);
        let (vsync, keys) = (place(&app, "vsync"), place(&app, "native_keys"));
        let (_tx, rx) = std::sync::mpsc::channel();
        app.task = Some(Task { work: Work::Deps(Vec::new()), progress: std::sync::Arc::new(std::sync::Mutex::new(String::new())), done: rx });
        // In the panel: the button of the controls' row is off and a click on it does nothing.
        app.open_changed_panel(&ctx);
        frame(&mut app, &ctx, Vec::new());
        let said = frame(&mut app, &ctx, Vec::new());
        let at = nth(&said, app.t("chg_back"), keys).center();
        click(&mut app, &ctx, at);
        assert!(app.s.on("native_keys") && app.queued.is_empty() && app.changed.open);
        app.close_changed(&ctx, false);
        // As the list's own call.
        app.back_to_default(keys);
        assert!(app.s.on("native_keys") && app.queued.is_empty());
        // Another row is put back.
        app.back_to_default(vsync);
        assert!(!app.s.on("vsync"));
        // The task done: they go, and wait their turn.
        app.task = None;
        app.back_to_default(keys);
        assert!(!app.s.on("native_keys"));
        assert!(matches!(app.queued.front(), Some(Work::NativeKeys(false, false))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `--changed` waits for a question or a note to be answered; a question that comes while the
    /// panel is open puts it away (as the search's box).
    #[test]
    fn the_panel_gives_way_to_a_question() {
        let (dir, mut app) = window("changed-way");
        let ctx = egui::Context::default();
        fonts(&ctx, false);
        style(&ctx);
        app.say("A note.", Kind::Info);
        app.open_changed();
        app.open_changed_when_free(&ctx);
        assert!(!app.changed.open && app.changed.start);
        app.dialogs.clear();
        app.open_changed_when_free(&ctx);
        assert!(app.changed.open && !app.changed.start);
        frame(&mut app, &ctx, Vec::new());
        app.say("A note.", Kind::Info);
        frame(&mut app, &ctx, Vec::new());
        assert!(!app.changed.open);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
