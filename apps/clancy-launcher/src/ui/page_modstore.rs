//! The Mods page's catalogue ([`crate::modstore`]): the community's mods, each installed by one
//! click from its GitHub release (verified ones first), those installed from here with their
//! signers and whether they use the network, updated or removed.

use std::collections::HashMap;
use super::*;
use crate::modstore;

/// The catalogue's state: read on a thread of its own once the page is seen, the words searched
/// for, how many are shown, and what the mods installed from here were looked at.
#[derive(Default)]
pub(super) struct ModStoreView {
    rx: Option<Receiver<Result<Vec<modstore::Entry>, String>>>,
    /// Whether the list was read for a clancy.exe that starts VISE (read again when that changes).
    vise: bool,
    list: Option<Result<Vec<modstore::Entry>, String>>,
    search: String,
    shown: usize,
    /// The trust filter (0 all, 1 tried in the game, 2 verified) and the category chosen.
    filter: usize,
    category: Option<String>,
    /// Each mod installed from here: its record, its files' signers, and whether one names a network
    /// library (read again after an install or a removal).
    installed: Option<Vec<Looked>>,
    /// Their signers and network libraries being read (each library read whole, Windows asked of
    /// its signature: not on the window's thread).
    looking: Option<Receiver<Vec<Looked>>>,
    /// Live latest release tags keyed by lowercase normalized `repo` (GitHub or Forgejo/Gitea).
    live_tags: HashMap<String, String>,
    update_rx: Option<Receiver<HashMap<String, String>>>,
    updates_checked: bool,
    checking_updates: bool,
    /// Modal dialog for linking/editing a mod's repository URL.
    link_modal: Option<LinkModal>,
    /// Modal dialog for importing a mod directly from a GitHub or Forgejo/Gitea URL.
    import_url_modal: Option<ImportUrlModal>,
    /// Background lookup of the latest release for a URL import.
    url_inspect_rx: Option<Receiver<Result<modstore::UrlPreview, String>>>,
}

struct ImportUrlModal {
    input: String,
    error: Option<String>,
}

struct LinkModal {
    id: String,
    name: String,
    version: String,
    top_file: Option<String>,
    has_repo: bool,
    input: String,
    error: Option<String>,
}

impl ModStoreView {
    pub(super) fn checking_updates(&self) -> bool {
        self.checking_updates
    }

    pub(super) fn linking(&self) -> bool {
        self.link_modal.is_some() || self.import_url_modal.is_some()
    }

    pub(super) fn busy_url_inspect(&self) -> bool {
        self.url_inspect_rx.is_some()
    }
}

/// A mod installed from here, looked at: its record, its files' signers, and whether one names a
/// network library.
type Looked = (modstore::Record, Vec<(String, String)>, bool);

/// How many mods the list shows before "Show more".
const PAGE: usize = 20;

impl App {
    /// The catalogue read where it was not: the tracker's flagged repositories, then the mods (where
    /// the tracker cannot be read, only the verified mods are offered).
    fn load_mcat(&mut self) {
        let vise = self.has_cap(caps::VISE);
        if self.mcat.list.is_some() && self.mcat.vise != vise && self.mcat.rx.is_none() {
            self.mcat.list = None;
        }
        if self.mcat.list.is_some() || self.mcat.rx.is_some() {
            return;
        }
        self.reload_mcat();
    }

    /// Re-fetches the online catalogue in the background without clearing the cached list, so
    /// catalog cards never flash as unlinked/local while checking for updates.
    fn reload_mcat(&mut self) {
        if self.mcat.rx.is_some() {
            return;
        }
        let vise = self.has_cap(caps::VISE);
        self.mcat.vise = vise;
        if cfg!(test) {
            if self.mcat.list.is_none() {
                self.mcat.list = Some(Ok(Vec::new()));
            }
            return;
        }
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let tracker = clancy_net::text(modstore::TRACKER_URL).ok();
            let answer = clancy_net::text(modstore::CATALOG_URL).map_err(|e| format!("{e:#}")).and_then(|mods| {
                let flagged = tracker.as_deref().map(modstore::flagged).unwrap_or_default();
                let list = modstore::catalog(&mods, &flagged, vise).ok_or_else(|| "the catalogue could not be read".to_owned())?;
                Ok(if tracker.is_some() { list } else { list.into_iter().filter(|e| e.verified).collect() })
            });
            let _ = tx.send(answer);
        });
        self.mcat.rx = Some(rx);
    }

    fn poll_mcat(&mut self) {
        if let Some(rx) = &self.mcat.rx {
            match rx.try_recv() {
                Ok(answer) => {
                    // Keep a good cached catalogue if a background refresh failed.
                    if answer.is_ok() || !matches!(&self.mcat.list, Some(Ok(_))) {
                        self.mcat.list = Some(answer);
                    }
                    self.mcat.rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    if !matches!(&self.mcat.list, Some(Ok(_))) {
                        self.mcat.list = Some(Err("the catalogue's thread ended without an answer".to_owned()));
                    }
                    self.mcat.rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.mcat.update_rx {
            match rx.try_recv() {
                Ok(tags) => {
                    self.mcat.live_tags = tags;
                    self.mcat.update_rx = None;
                    self.mcat.checking_updates = false;
                    self.mcat.updates_checked = true;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.mcat.update_rx = None;
                    self.mcat.checking_updates = false;
                    self.mcat.updates_checked = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    pub(super) fn mcat_refresh_installed(&mut self) {
        self.mcat.installed = None;
        self.mcat.looking = None;
    }

    pub(super) fn mcat_newer_of(&self, rec: &modstore::Record) -> Option<(modstore::Entry, String, bool)> {
        let list = self.mcat.list.as_ref().and_then(|l| l.as_ref().ok()).map(Vec::as_slice).unwrap_or(&[]);
        newer_of(rec, list, &self.mcat.live_tags)
    }

    pub(super) fn ask_update_record(&mut self, rec: &modstore::Record, layer: &paths::Layer) {
        let installed = self.mcat_installed(layer);
        let list = self.mcat.list.as_ref().and_then(|l| l.as_ref().ok()).cloned().unwrap_or_default();
        if let Some((e, target, past_curated)) = newer_of(rec, &list, &self.mcat.live_tags) {
            let allow_untracked = !list.iter().any(|x| x.id == rec.id);
            self.ask_install_with(&e, &target, past_curated, allow_untracked, &list, &installed);
        }
    }

    /// Queries live GitHub or Forgejo/Gitea `/releases/latest` for all installed linked/catalog mods.
    pub(super) fn check_mod_updates(&mut self, installed: &[Looked], force: bool) {
        if force {
            self.reload_mcat();
            self.mcat.updates_checked = false;
        }
        if self.mcat.checking_updates || (self.mcat.updates_checked && !force) {
            return;
        }
        let mut repos: Vec<String> = installed
            .iter()
            .filter(|(r, _, _)| !r.repo.is_empty() && modstore::can_update_past_curated(&r.id))
            .map(|(r, _, _)| r.repo.clone())
            .collect();
        repos.sort_by_key(|a| a.to_ascii_lowercase());
        repos.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        if repos.is_empty() || cfg!(test) {
            self.mcat.updates_checked = true;
            return;
        }
        let (tx, rx) = channel();
        self.mcat.checking_updates = true;
        self.mcat.update_rx = Some(rx);
        std::thread::spawn(move || {
            let mut tags = HashMap::new();
            for repo in repos {
                if let Some(tag) = modstore::latest_release_tag(&repo) {
                    tags.insert(repo.to_ascii_lowercase(), tag);
                }
            }
            let _ = tx.send(tags);
        });
    }

    pub(super) fn open_mod_link_modal(&mut self, id: String, name: String, version: String, top_file: Option<String>, current_repo: String) {
        let has_repo = !current_repo.is_empty();
        self.mcat.link_modal = Some(LinkModal { id, name, version, top_file, has_repo, input: current_repo, error: None });
    }

    pub(super) fn show_mod_link_modal(&mut self, ctx: &egui::Context) {
        let Some(mut modal) = self.mcat.link_modal.take() else { return };
        let title = fmt(self.t("mcat_link_title"), &[&modal.name]);
        let note = self.t("mcat_link_note").to_owned();
        let hint = self.t("mcat_link_hint").to_owned();
        let bad = self.t("mcat_link_bad").to_owned();
        let save_lbl = self.t("b_save").to_owned();
        let unlink_lbl = self.t("b_unlink_repo").to_owned();
        let cancel_lbl = self.t("b_cancel").to_owned();
        let mut action: Option<Option<String>> = None;
        let frame = egui::Frame::new()
            .fill(c::CARD)
            .stroke(Stroke::new(1.0, c::CARD_LINE))
            .corner_radius(CornerRadius::same(R_MD))
            .inner_margin(egui::Margin::same(20));
        let shown = egui::Modal::new(egui::Id::unique("mod_link_repo"))
            .frame(frame)
            .backdrop_color(c::BACKDROP)
            .show(ctx, |ui| {
                let w = (ctx.content_rect().width() - 120.0).clamp(320.0, 520.0);
                ui.set_width(w);
                ui.label(RichText::new(&title).font(head_font(18.0)).color(c::TEXT));
                ui.add_space(SP_XS);
                ui.add(egui::Label::new(RichText::new(&note).font(desc()).color(c::SUB)).wrap());
                ui.add_space(SP_SM);
                let resp = ui.add_sized(
                    vec2(ui.available_width(), CTL_H),
                    egui::TextEdit::singleline(&mut modal.input).hint_text(&hint).font(body()).margin(vec2(10.0, 6.0)),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    match modstore::parse_repo_input(&modal.input) {
                        Some(repo) => action = Some(Some(repo)),
                        None => modal.error = Some(bad.clone()),
                    }
                }
                if let Some(err) = &modal.error {
                    ui.add_space(SP_XS);
                    ui.label(RichText::new(err).font(desc()).color(c::WARN));
                }
                ui.add_space(SP_MD);
                ui.horizontal(|ui| {
                    if modal.has_repo && button(ui, &unlink_lbl, false, 0.0, 32.0).clicked() {
                        action = Some(Some(String::new()));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if button(ui, &save_lbl, true, 96.0, 32.0).clicked() {
                            match modstore::parse_repo_input(&modal.input) {
                                Some(repo) => action = Some(Some(repo)),
                                None => modal.error = Some(bad.clone()),
                            }
                        }
                        ui.add_space(SP_XS);
                        if button(ui, &cancel_lbl, false, 96.0, 32.0).clicked() {
                            action = Some(None);
                        }
                    });
                });
            });
        match action {
            Some(Some(new_repo)) => {
                if let Some(layer) = self.root.layer.clone() {
                    let dir = mods::main_dir(&layer);
                    match modstore::set_record_repo(&layer.home, &dir, &modal.id, &modal.name, &modal.version, modal.top_file.as_deref(), &new_repo) {
                        Ok(_) => {
                            self.mcat.installed = None;
                            self.mcat.looking = None;
                            self.mods_view = None;
                            if !new_repo.is_empty() {
                                self.mcat.updates_checked = false;
                            }
                        }
                        Err(e) => self.say(fmt(self.t("mcat_failed"), &[&format!("{e:#}")]), Kind::Warning),
                    }
                }
            }
            Some(None) => {}
            None if shown.should_close() => {}
            None => self.mcat.link_modal = Some(modal),
        }
    }

    /// Opens Windows' file picker for a local `.zip`/`.dll`/`.asi` mod (`target_id` when updating).
    pub(super) fn pick_local_mod(&mut self, target_id: Option<String>) {
        if self.picking() {
            return;
        }
        let title = self.t("b_import_mod").to_owned();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let picked = paths::pick_mod_file(&title).map(|p| (p, target_id));
            let _ = tx.send(picked);
        });
        self.mod_pick_rx = Some(rx);
    }

    pub(super) fn open_import_url_modal(&mut self) {
        if self.picking() {
            return;
        }
        self.mcat.import_url_modal = Some(ImportUrlModal { input: String::new(), error: None });
    }

    pub(super) fn show_import_url_modal(&mut self, ctx: &egui::Context) {
        let Some(mut modal) = self.mcat.import_url_modal.take() else { return };
        let title = self.t("mcat_import_url_title").to_owned();
        let note = self.t("mcat_import_url_note").to_owned();
        let hint = self.t("mcat_link_hint").to_owned();
        let bad = self.t("mcat_link_bad").to_owned();
        let go_lbl = self.t("b_fetch_release").to_owned();
        let cancel_lbl = self.t("b_cancel").to_owned();
        let mut submit: Option<String> = None;
        let mut close = false;
        let frame = egui::Frame::new()
            .fill(c::CARD)
            .stroke(Stroke::new(1.0, c::CARD_LINE))
            .corner_radius(CornerRadius::same(R_MD))
            .inner_margin(egui::Margin::same(20));
        let shown = egui::Modal::new(egui::Id::unique("mod_import_url"))
            .frame(frame)
            .backdrop_color(c::BACKDROP)
            .show(ctx, |ui| {
                let w = (ctx.content_rect().width() - 120.0).clamp(320.0, 520.0);
                ui.set_width(w);
                ui.label(RichText::new(&title).font(head_font(18.0)).color(c::TEXT));
                ui.add_space(SP_XS);
                ui.add(egui::Label::new(RichText::new(&note).font(desc()).color(c::SUB)).wrap());
                ui.add_space(SP_SM);
                let resp = ui.add_sized(
                    vec2(ui.available_width(), CTL_H),
                    egui::TextEdit::singleline(&mut modal.input).hint_text(&hint).font(body()).margin(vec2(10.0, 6.0)),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    match modstore::parse_repo_input(&modal.input) {
                        Some(repo) => submit = Some(repo),
                        None => modal.error = Some(bad.clone()),
                    }
                }
                if let Some(err) = &modal.error {
                    ui.add_space(SP_XS);
                    ui.label(RichText::new(err).font(desc()).color(c::WARN));
                }
                ui.add_space(SP_MD);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if button(ui, &go_lbl, true, 0.0, 32.0).clicked() {
                        match modstore::parse_repo_input(&modal.input) {
                            Some(repo) => submit = Some(repo),
                            None => modal.error = Some(bad.clone()),
                        }
                    }
                    ui.add_space(SP_XS);
                    if button(ui, &cancel_lbl, false, 96.0, 32.0).clicked() {
                        close = true;
                    }
                });
            });
        if let Some(repo) = submit {
            let catalog = self.mcat.list.as_ref().and_then(|l| l.as_ref().ok()).cloned().unwrap_or_default();
            let log_home = self.root.layer.as_ref().map(|l| l.home.clone());
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let res = match log_home {
                    Some(home) => modstore::inspect_repo_url_logged(&home, &repo, &catalog),
                    None => modstore::inspect_repo_url(&repo, &catalog),
                }
                .map_err(|e| format!("{e:#}"));
                let _ = tx.send(res);
            });
            self.mcat.url_inspect_rx = Some(rx);
        } else if !close && !shown.should_close() {
            self.mcat.import_url_modal = Some(modal);
        }
    }

    fn say_mod_error(&mut self, headline: String) {
        let log_exists = self.root.layer.as_ref().is_some_and(|l| modstore::install_log_path(&l.home).is_file());
        if log_exists {
            let text = format!("{headline}\n\n{}", self.t("mcat_log_saved"));
            let labels = (self.t("b_open_mod_log"), self.t("b_ok"));
            self.ask_or(text, Kind::Warning, Then::OpenModLog, Then::Nothing);
            if let Some(d) = self.dialogs.back_mut() {
                d.labels = Some(labels);
            }
        } else {
            self.say(headline, Kind::Warning);
        }
    }

    pub(super) fn poll_mod_pick(&mut self) {
        if let Some(rx) = &self.mcat.url_inspect_rx
            && let Ok(res) = rx.try_recv()
        {
            self.mcat.url_inspect_rx = None;
            match res {
                Ok(p) => self.ask_url_import(p),
                Err(e) => self.say_mod_error(fmt(self.t("mcat_import_url_failed"), &[&e])),
            }
        }
        if let Some(rx) = &self.mod_pick_rx
            && let Ok(picked) = rx.try_recv()
        {
            self.mod_pick_rx = None;
            if let Some((path, target_id)) = picked
                && let Some(layer) = self.root.layer.clone()
            {
                let dir = mods::main_dir(&layer);
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    let res = modstore::inspect_local(&layer.home, &dir, &path, target_id.as_deref()).map_err(|e| format!("{e:#}"));
                    let _ = tx.send(res);
                });
                self.mod_inspect_rx = Some(rx);
            }
        }
        if let Some(rx) = &self.mod_inspect_rx
            && let Ok(res) = rx.try_recv()
        {
            self.mod_inspect_rx = None;
            match res {
                Ok(preview) => self.ask_local_import(preview),
                Err(e) => self.say_mod_error(fmt(self.t("mcat_local_failed"), &[&e])),
            }
        }
    }

    fn ask_url_import(&mut self, p: modstore::UrlPreview) {
        let mb = (p.asset_size as f64) / (1024.0 * 1024.0);
        let size = if mb >= 0.1 { format!("{mb:.1} MB") } else { format!("{} KB", p.asset_size.div_ceil(1024)) };
        let mut text = fmt(self.t("mcat_ask_url_import"), &[&p.name, &p.tag, &p.asset_name, &size, &p.repo]);
        if p.catalog_match {
            text = format!("{text}\n\n{}", fmt(self.t("mcat_ask_local_catalog_match"), &[&p.name, &p.repo]));
        }
        let entry = modstore::Entry {
            id: p.id,
            name: p.name,
            repo: p.repo,
            tag: p.tag,
            ..modstore::Entry::default()
        };
        let labels = (self.t("b_install_anyway"), self.t("b_cancel"));
        self.ask_careful(text, self.t("mcat_ask_unverified_detail"), Kind::Warning, Then::ModInstall(vec![(entry, true, true)]));
        if let Some(d) = self.dialogs.back_mut() {
            d.labels = Some(labels);
        }
    }

    fn ask_local_import(&mut self, p: modstore::LocalPreview) {
        let ver = if p.version.is_empty() { self.t("mcat_local_no_ver").to_owned() } else { p.version.clone() };
        let mb = (p.total_bytes as f64) / (1024.0 * 1024.0);
        let size = if mb >= 0.1 { format!("{mb:.1} MB") } else { format!("{} KB", p.total_bytes.div_ceil(1024)) };
        let mut text = fmt(self.t("mcat_ask_local"), &[&p.name, &ver, &p.file_count.to_string(), &size]);
        let list = self.mcat.list.as_ref().and_then(|l| l.as_ref().ok()).map(Vec::as_slice).unwrap_or(&[]);
        let matched = modstore::match_catalog_entry(&p, list).map(|e| (e.id.clone(), e.name.clone(), e.repo.clone()));
        if let Some((_, ref mname, ref mrepo)) = matched {
            text = format!("{text}\n\n{}", fmt(self.t("mcat_ask_local_catalog_match"), &[mname, mrepo]));
        }
        if p.needs_vise && !self.vise_present() {
            text = format!("{text}\n\n{}", self.t("mcat_needs_vise_note"));
        }
        if p.updating_existing || !p.existing_untracked.is_empty() {
            text = format!("{text}\n\n{}", self.t("mcat_ask_local_overwrite"));
        }
        let mut detail = format!("{} -> {}", p.source.display(), p.entries.join(", "));
        if !p.folders.is_empty() {
            detail = format!("{detail}\n{}", p.folders.join(", "));
        }
        let target = p.updating_existing.then_some(p.id.clone()).or(Some(p.id));
        let link = matched.map(|(id, _, repo)| (id, repo));
        let labels = (self.t("b_install_anyway"), self.t("b_cancel"));
        self.ask_careful(text, format!("{detail}\n\n{}", self.t("mcat_ask_local_detail")), Kind::Warning, Then::ModInstallLocal(p.source, target, link));
        if let Some(d) = self.dialogs.back_mut() {
            d.labels = Some(labels);
        }
    }

    /// The mods installed from here: their records at once, their signers and network libraries read
    /// on a thread of their own once (again after a change), shown when read.
    pub(super) fn mcat_installed(&mut self, layer: &paths::Layer) -> Vec<Looked> {
        if let Some(rx) = &self.mcat.looking
            && let Ok(v) = rx.try_recv()
        {
            self.mcat.installed = Some(v);
            self.mcat.looking = None;
        }
        if let Some(v) = &self.mcat.installed {
            return v.clone();
        }
        let records = modstore::installed(&layer.home);
        if self.mcat.looking.is_none() {
            let (tx, rx) = channel();
            let (mods, list) = (mods::main_dir(layer), records.clone());
            std::thread::spawn(move || {
                let looked: Vec<Looked> = list
                    .into_iter()
                    .map(|r| {
                        let (signers, network) = modstore::looked_at(&mods, &r);
                        (r, signers, network)
                    })
                    .collect();
                let _ = tx.send(looked);
            });
            self.mcat.looking = Some(rx);
        }
        records.into_iter().map(|r| (r, Vec::new(), false)).collect()
    }

    /// The catalogue's list, read where it was not: `None` meanwhile (said on the page).
    fn mcat_list(&mut self, ui: &mut egui::Ui) -> Option<Vec<modstore::Entry>> {
        self.load_mcat();
        self.poll_mcat();
        match &self.mcat.list {
            Some(Ok(list)) => Some(list.clone()),
            Some(Err(e)) => {
                let e = e.clone();
                if banner_action(ui, &fmt(self.t("mcat_failed_list"), &[&e]), true, Some(self.t("b_retry"))) {
                    self.mcat.list = None;
                }
                None
            }
            None => {
                ui.label(RichText::new(self.t("mcat_loading")).color(c::SUB));
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
                None
            }
        }
    }

    /// A mod's trust as its row's badge: tried in the game, verified (its files checked), or not.
    fn badge(&self, e: &modstore::Entry) -> (&'static str, Color32) {
        match (e.verified, modstore::TRIED.contains(&e.id.as_str())) {
            (true, true) => (self.t("mcat_badge_tried"), c::GOOD),
            (true, false) => (self.t("mcat_badge_verified"), c::TEXT),
            _ => (self.t("mcat_badge_unverified"), c::WARN),
        }
    }

    /// The release a mod installs (a listed one's fixed release, else the catalogue's last).
    fn release_of(e: &modstore::Entry) -> &str {
        modstore::curated_of(&e.id).filter(|c| c.repo.eq_ignore_ascii_case(&e.repo)).map_or(e.tag.as_str(), |c| c.tag.as_str())
    }

    /// The mods installed from the catalogue, on Mods' Installed: each with its signers, whether it
    /// may use the network, the keys it shares, and Update and Remove.
    pub(super) fn catalog_installed(&mut self, ui: &mut egui::Ui, layer: &paths::Layer) {
        let installed = self.mcat_installed(layer);
        if installed.is_empty() {
            return;
        }
        // The catalogue read here too: an update is offered without the Catalogue tab opened first.
        self.load_mcat();
        self.poll_mcat();
        let has_online = installed.iter().any(|(r, _, _)| !r.is_local());
        if has_online && !self.mcat.updates_checked && !self.mcat.checking_updates {
            self.check_mod_updates(&installed, false);
        }
        ui.add_space(SP_LG);
        ui.label(RichText::new(self.t("mcat_installed_title")).strong().color(c::TEXT));
        ui.add_space(SP_XS);
        let list = self.mcat.list.as_ref().and_then(|l| l.as_ref().ok()).cloned().unwrap_or_default();
        let busy = self.task.is_some() || self.playing_now();
        let due: Vec<(String, modstore::Entry, String, bool)> = installed
            .iter()
            .filter_map(|(r, _, _)| {
                let (e, tag, past) = newer_of(r, &list, &self.mcat.live_tags)?;
                Some((r.tag.clone(), e.clone(), tag, past))
            })
            .collect();
        let loose = modstore::loose_managed_mods(&layer.home);
        ui.horizontal_wrapped(|ui| {
            if has_online {
                let lbl = if self.mcat.checking_updates { self.t("mcat_checking_updates") } else { self.t("b_check_mod_updates") };
                if ui.add_enabled_ui(!self.mcat.checking_updates && !busy, |ui| button(ui, lbl, false, 0.0, 30.0).clicked()).inner {
                    self.check_mod_updates(&installed, true);
                }
            }
            if !loose.is_empty() && ui.add_enabled_ui(!busy, |ui| button(ui, self.t("b_organize_mods"), false, 0.0, 30.0).clicked()).inner {
                self.ask_organize_mods(&loose, &list);
            }
            if due.len() > 1 && ui.add_enabled_ui(!busy, |ui| button(ui, &fmt(self.t("b_update_all"), &[&due.len().to_string()]), true, 0.0, 30.0).clicked()).inner {
                self.ask_update_all(&due, &list, &installed);
            }
        });
        ui.add_space(SP_XS);
        if due.is_empty() && has_online && self.mcat.updates_checked && !list.is_empty() {
            ui.label(RichText::new(self.t("mcat_all_latest")).font(desc()).color(c::SUB));
            ui.add_space(SP_XS);
        }
        for (rec, signers, network) in &installed {
            let entry = (!rec.is_local()).then(|| list.iter().find(|e| e.id == rec.id)).flatten();
            let name = entry.map_or_else(|| rec.display_name(), |e| e.name.as_str());
            let signed: Vec<String> = signers.iter().map(|(f, by)| if by.is_empty() { fmt(self.t("mcat_unsigned"), &[f]) } else { fmt(self.t("mcat_signed"), &[f, by]) }).collect();
            let mut chips = Vec::new();
            if *network {
                chips.push((self.t("mcat_chip_network").to_owned(), c::WARN));
            }
            for (key, other) in clashes(&rec.id, installed.iter().map(|(r, _, _)| r.id.as_str())) {
                let other = list.iter().find(|e| e.id == other).map_or(other, |x| x.name.as_str());
                chips.push((fmt(self.t("mcat_chip_clash"), &[key, other]), c::WARN));
            }
            if rec.is_local() {
                let ver = if rec.tag.is_empty() { self.t("mcat_local_no_ver") } else { rec.tag.as_str() };
                let meta = format!("{ver} · {}", fmt(self.t("mcat_local_files"), &[&rec.files.len().to_string()]));
                let row = Row { title: name, badge: Some((self.t("mcat_badge_local"), c::ACCENT)), meta, repo: None, desc: signed.join(" · "), chips, reason: None };
                let mut act = 0u8;
                store_row(ui, &row, self.t("b_mod_page"), |ui| {
                    ui.add_enabled_ui(!busy, |ui| {
                        if button(ui, self.t("b_link_repo"), false, 120.0, 30.0).clicked() {
                            act = 1;
                        }
                        if button(ui, self.t("b_update_local"), false, 120.0, 30.0).clicked() {
                            act = 2;
                        }
                        if button(ui, self.t("b_remove"), false, 120.0, 30.0).clicked() {
                            act = 3;
                        }
                    });
                });
                match act {
                    1 => self.open_mod_link_modal(rec.id.clone(), rec.display_name().to_owned(), rec.tag.clone(), None, String::new()),
                    2 => self.pick_local_mod(Some(rec.id.clone())),
                    3 => self.ask_remove(&rec.id, &list, &installed),
                    _ => {}
                }
                continue;
            }
            let newer = newer_of(rec, &list, &self.mcat.live_tags);
            let list_loaded = self.mcat.list.as_ref().is_some_and(Result::is_ok);
            let is_custom_linked = !rec.is_local()
                && modstore::curated_of(&rec.id).is_none()
                && (rec.repo.starts_with("https://") || !rec.name.is_empty() || (list_loaded && entry.is_none()));
            if newer.as_ref().is_some_and(|(_, _, past)| *past) && !is_custom_linked {
                chips.push((self.t("mcat_chip_past_curated").to_owned(), c::WARN));
            }
            let meta = match &newer {
                Some((_, target, _)) => fmt(self.t("mcat_update_to"), &[&rec.tag, target]),
                None => rec.tag.clone(),
            };
            let badge = entry.map(|e| self.badge(e)).or(Some((self.t("mcat_badge_linked"), c::ACCENT)));
            let row = Row { title: name, badge, meta, repo: Some(&rec.repo), desc: signed.join(" · "), chips, reason: None };
            let mut act = 0u8;
            store_row(ui, &row, self.t("b_mod_page"), |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    if newer.is_some() && button(ui, self.t("b_update_mod"), false, 120.0, 30.0).clicked() {
                        act = 1;
                    }
                    if is_custom_linked && button(ui, self.t("b_edit_repo"), false, 120.0, 30.0).clicked() {
                        act = 2;
                    }
                    if is_custom_linked && button(ui, self.t("b_update_local"), false, 120.0, 30.0).clicked() {
                        act = 3;
                    }
                    if button(ui, self.t("b_remove"), false, 120.0, 30.0).clicked() {
                        act = 4;
                    }
                });
            });
            match act {
                1 => {
                    if let Some((e, target, past)) = newer {
                        self.ask_install_with(&e, &target, past, is_custom_linked, &list, &installed);
                    }
                }
                2 => self.open_mod_link_modal(rec.id.clone(), rec.display_name().to_owned(), rec.tag.clone(), None, rec.repo.clone()),
                3 => self.pick_local_mod(Some(rec.id.clone())),
                4 => self.ask_remove(&rec.id, &list, &installed),
                _ => {}
            }
        }
    }

    /// The catalogue's sub-tab of Mods: what it is (third-party code), the search and the filters, how
    /// many, and the list: tried in the game first, then verified, then the others.
    pub(super) fn catalog_group(&mut self, ui: &mut egui::Ui, layer: &paths::Layer) {
        head(ui, self.t("grp_mod_catalog"), true);
        banner(ui, self.t("mcat_trust"), true);
        let Some(list) = self.mcat_list(ui) else { return };
        let installed = self.mcat_installed(layer);
        // The search, the trust filter and the count on a line; the categories under them.
        let filters = [self.t("mcat_filter_all"), self.t("mcat_filter_tried"), self.t("mcat_filter_verified")];
        let mut pick = None;
        ui.horizontal_wrapped(|ui| {
            let hint = self.t("mcat_search");
            ui.add_sized(vec2(ui.available_width().clamp(160.0, 300.0), CTL_H), egui::TextEdit::singleline(&mut self.mcat.search).hint_text(hint).font(body()).margin(vec2(10.0, 6.0)));
            ui.add_space(SP_SM);
            pick = segments(ui, "mcat_trust_filter", &filters, Some(self.mcat.filter), f32::INFINITY);
        });
        if let Some(n) = pick {
            self.mcat.filter = n;
            self.mcat.shown = PAGE;
        }
        let mut categories: Vec<&str> = list.iter().map(|e| e.category.as_str()).filter(|c| !c.is_empty()).collect();
        categories.sort_unstable();
        categories.dedup();
        let mut labels = vec![self.t("mcat_all_categories")];
        labels.extend(categories.iter().copied());
        let sel = self.mcat.category.as_deref().and_then(|c| categories.iter().position(|x| *x == c)).map_or(0, |i| i + 1);
        ui.add_space(SP_XS);
        if let Some(n) = segments(ui, "mcat_categories", &labels, Some(sel), ui.available_width()) {
            self.mcat.category = (n > 0).then(|| categories[n - 1].to_owned());
            self.mcat.shown = PAGE;
        }
        let words = self.mcat.search.to_lowercase();
        let mut found: Vec<&modstore::Entry> = list
            .iter()
            .filter(|e| !installed.iter().any(|(r, _, _)| r.id == e.id))
            .filter(|e| match self.mcat.filter {
                1 => e.verified && modstore::TRIED.contains(&e.id.as_str()),
                2 => e.verified,
                _ => true,
            })
            .filter(|e| self.mcat.category.as_ref().is_none_or(|c| &e.category == c))
            .filter(|e| words.is_empty() || format!("{} {} {}", e.name, e.description, e.category).to_lowercase().contains(&words))
            .collect();
        // Tried in the game, then verified, then the others; the ones that cannot be installed last.
        let rank = |e: &modstore::Entry| (e.incompatible || e.redundant, !(e.verified && modstore::TRIED.contains(&e.id.as_str())), !e.verified);
        found.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        if self.mcat.shown == 0 {
            self.mcat.shown = PAGE;
        }
        ui.add_space(SP_XS);
        ui.label(RichText::new(fmt(self.t("mcat_count"), &[&found.len().min(self.mcat.shown).to_string(), &found.len().to_string()])).font(desc()).color(c::SUB));
        ui.add_space(SP_XS);
        let busy = self.task.is_some();
        let game_open = self.playing_now();
        let vise = self.has_cap(caps::VISE);
        let mut ask: Option<modstore::Entry> = None;
        for e in found.iter().take(self.mcat.shown) {
            let mut meta = Vec::new();
            if !e.category.is_empty() && e.category != "other" {
                meta.push(e.category.clone());
            }
            let release = Self::release_of(e);
            if !release.is_empty() {
                meta.push(release.to_owned());
            }
            if !e.licence.is_empty() {
                meta.push(e.licence.clone());
            }
            if e.works.1 > 0 {
                meta.push(fmt(self.t("mcat_works"), &[&e.works.0.to_string(), &e.works.1.to_string()]));
            }
            let mut chips = Vec::new();
            if e.network_said {
                chips.push((self.t("mcat_chip_network").to_owned(), c::WARN));
            }
            for id in modstore::needs(e, &list) {
                let name = list.iter().find(|x| x.id == id).map_or(id.clone(), |x| x.name.clone());
                chips.push((fmt(self.t("mcat_chip_needs"), &[&name]), c::SUB));
            }
            let ids = installed.iter().map(|(r, _, _)| r.id.as_str());
            for (key, other) in clashes(&e.id, ids) {
                let other = list.iter().find(|x| x.id == other).map_or(other, |x| x.name.as_str());
                chips.push((fmt(self.t("mcat_chip_clash"), &[key, other]), c::WARN));
            }
            // Why it is not offered, or what it is said to do, under its words.
            let reason = if e.incompatible {
                Some(self.t(if vise { "mcat_incompatible_unlisted" } else { "mcat_incompatible" }))
            } else if e.redundant {
                Some(self.t("mcat_redundant"))
            } else {
                modstore::NOTES.iter().find(|(id, _)| *id == e.id).map(|(_, key)| self.t(key))
            };
            // The script engine's cost, on its own and on those that need it.
            let scripts = modstore::runs_scripts(&e.id) || modstore::needs(e, &list).iter().any(|id| modstore::runs_scripts(id));
            let reason = match (reason, scripts) {
                (Some(r), true) => Some(format!("{r}\n{}", self.t("mod_script_cost"))),
                (None, true) => Some(self.t("mod_script_cost").to_owned()),
                (r, false) => r.map(str::to_owned),
            };
            let row = Row { title: &e.name, badge: Some(self.badge(e)), meta: meta.join(" · "), repo: Some(&e.repo), desc: e.description.clone(), chips, reason: reason.as_deref() };
            store_row(ui, &row, self.t("b_mod_page"), |ui| {
                if e.redundant {
                    ui.add(egui::Label::new(RichText::new(self.t("mcat_redundant_short")).color(c::SUB)).wrap());
                } else if e.incompatible {
                    ui.add(egui::Label::new(RichText::new(self.t(if vise { "mcat_unlisted_short" } else { "mcat_incompatible_short" })).color(c::SUB)).wrap());
                } else {
                    // Off with the game open (its files in use), saying so.
                    let r = ui.add_enabled_ui(!busy && !game_open, |ui| button(ui, self.t("b_install"), false, 120.0, 30.0));
                    let r = if game_open { r.inner.on_disabled_hover_text(self.t("mcat_close_game")) } else { r.inner };
                    if r.clicked() {
                        ask = Some((*e).clone());
                    }
                }
            });
        }
        if found.len() > self.mcat.shown && button(ui, &fmt(self.t("mcat_list_next"), &[&(found.len() - self.mcat.shown).to_string()]), false, 0.0, 30.0).clicked() {
            self.mcat.shown += PAGE;
        }
        if let Some(e) = ask {
            self.ask_install(&e, &list, &installed);
        }
    }

    /// Install asked: what it is said (third-party code, not looked at; a verified mod's tag), and
    /// the mods it needs, installed with it when the player says yes.
    fn ask_install(&mut self, e: &modstore::Entry, list: &[modstore::Entry], installed: &[Looked]) {
        self.ask_install_with(e, Self::release_of(e), false, false, list, installed);
    }

    fn ask_install_with(&mut self, e: &modstore::Entry, target_tag: &str, past_curated: bool, allow_untracked: bool, list: &[modstore::Entry], installed: &[Looked]) {
        let needed: Vec<modstore::Entry> = modstore::needs(e, list).into_iter().filter(|id| !installed.iter().any(|(r, _, _)| &r.id == id)).filter_map(|id| list.iter().find(|x| x.id == id).cloned()).collect();
        let tried = !past_curated && e.verified && modstore::TRIED.contains(&e.id.as_str());
        let mut text = match (!past_curated && e.verified, tried) {
            (true, true) => fmt(self.t("mcat_ask_tried"), &[&e.name, target_tag]),
            (true, false) => fmt(self.t("mcat_ask_verified"), &[&e.name, target_tag]),
            _ => fmt(self.t("mcat_ask_unverified"), &[&e.name, &e.repo]),
        };
        if past_curated && !allow_untracked {
            text = format!("{text}\n\n{}", fmt(self.t("mcat_ask_past_curated"), &[target_tag]));
        }
        if e.network_said {
            text = format!("{text}\n\n{}", self.t("mcat_ask_network"));
        }
        if let Some((_, key)) = modstore::NOTES.iter().find(|(id, _)| *id == e.id) {
            text = format!("{text}\n\n{}", self.t(key));
        }
        let ids = installed.iter().map(|(r, _, _)| r.id.as_str()).chain(std::iter::once(e.id.as_str()));
        for (key, other) in clashes(&e.id, ids) {
            let other = list.iter().find(|x| x.id == other).map_or(other, |x| x.name.as_str());
            text = format!("{text}\n\n{}", fmt(self.t("mcat_clash"), &[key, other]));
        }
        // A mod whose keys are not known: Clancy's own said.
        if modstore::curated_of(&e.id).is_none() {
            text = format!("{text}\n\n{}", self.t("mcat_keys_note"));
        }
        if !needed.is_empty() {
            let names: Vec<&str> = needed.iter().map(|n| n.name.as_str()).collect();
            text = format!("{text}\n\n{}", fmt(self.t("mcat_ask_needs"), &[&names.join(", ")]));
        }
        let unverified = past_curated || !e.verified || needed.iter().any(|n| !n.verified);
        let mut all: Vec<(modstore::Entry, bool, bool)> = needed.into_iter().map(|n| (n, false, false)).collect();
        all.push((e.clone(), past_curated, allow_untracked));
        if unverified {
            // Not verified: what it means in its detail, No first, and its Yes in words of its own.
            let labels = (self.t("b_install_anyway"), self.t("b_cancel"));
            self.ask_careful(text, self.t("mcat_ask_unverified_detail"), Kind::Warning, Then::ModInstall(all));
            if let Some(d) = self.dialogs.back_mut() {
                d.labels = Some(labels);
            }
        } else {
            let labels = (self.t("b_install"), self.t("b_cancel"));
            self.ask(text, Kind::Question, Then::ModInstall(all));
            if let Some(d) = self.dialogs.back_mut() {
                d.labels = Some(labels);
            }
        }
    }

    /// Update of every mod with a newer release asked once: each with its versions, and the mods the new ones need.
    fn ask_update_all(&mut self, due: &[(String, modstore::Entry, String, bool)], list: &[modstore::Entry], installed: &[Looked]) {
        let all = with_what_they_need(due.iter().map(|(_, e, _, _)| e), list, |id| installed.iter().any(|(r, _, _)| r.id == id));
        let pairs: Vec<(modstore::Entry, bool, bool)> = all
            .iter()
            .map(|e| {
                let past = due.iter().find(|(_, d, _, _)| d.id == e.id).is_some_and(|(_, _, _, p)| *p);
                let custom = !list.iter().any(|x| x.id == e.id);
                (e.clone(), past, custom)
            })
            .collect();
        let lines: Vec<String> = all
            .iter()
            .map(|e| match due.iter().find(|(_, d, _, _)| d.id == e.id) {
                Some((was, _, target, _)) => format!("{}: {}", e.name, fmt(self.t("mcat_update_to"), &[was, target])),
                None => format!("{}: {}", e.name, Self::release_of(e)),
            })
            .collect();
        let text = fmt(self.t("mcat_ask_update_all"), &[&lines.join("\n")]);
        let labels = (self.t("b_update_mod"), self.t("b_cancel"));
        if pairs.iter().all(|(e, past, _)| !past && e.verified) {
            self.ask(text, Kind::Question, Then::ModInstall(pairs));
        } else {
            let text = format!("{text}\n\n{}", self.t("mcat_ask_update_unverified"));
            self.ask_careful(text, self.t("mcat_ask_unverified_detail"), Kind::Warning, Then::ModInstall(pairs));
        }
        if let Some(d) = self.dialogs.back_mut() {
            d.labels = Some(labels);
        }
    }

    /// Remove asked: a mod alone, or VISE with the mods installed on it (said first).
    fn ask_remove(&mut self, id: &str, list: &[modstore::Entry], installed: &[Looked]) {
        let on_it: Vec<String> = installed.iter().map(|(r, _, _)| r.id.clone()).filter(|i| i != id && modstore::curated_of(i).and_then(|c| c.needs.as_deref()) == Some(id)).collect();
        if on_it.is_empty() {
            self.mod_work(Work::ModRemove(vec![id.to_owned()]));
            return;
        }
        let names: Vec<&str> = on_it.iter().map(|i| list.iter().find(|e| &e.id == i).map_or(i.as_str(), |e| e.name.as_str())).collect();
        let mut ids = vec![id.to_owned()];
        ids.extend(on_it.iter().cloned());
        self.ask(fmt(self.t("mcat_ask_remove_with"), &[&names.join(", ")]), Kind::Warning, Then::ModRemove(ids));
    }

    fn ask_organize_mods(&mut self, loose: &[modstore::Record], list: &[modstore::Entry]) {
        let names: Vec<String> = loose
            .iter()
            .map(|r| {
                let name = list.iter().find(|e| e.id == r.id).map_or_else(|| r.display_name(), |e| e.name.as_str());
                format!("- {name}  ->  mods/packages/{}/", r.id)
            })
            .collect();
        let text = fmt(self.t("mcat_ask_organize"), &[&loose.len().to_string(), &names.join("\n")]);
        self.ask(text, Kind::Question, Then::ModOrganize);
    }

    /// An install or a removal started, never with this folder's game open (its files are in use).
    pub(super) fn mod_work(&mut self, work: Work) {
        if self.game_running_here() {
            self.say(self.t("m_close_game"), Kind::Warning);
            return;
        }
        self.start_task(work);
    }

    fn vise_present(&self) -> bool {
        self.root.layer.as_ref().is_some_and(|l| {
            let vise = mods::main_dir(l).join("vise");
            vise.join("vise_core.dll").is_file() || vise.join("vise_core.dll.off").is_file()
        })
    }

    /// An install or a removal ended: the lists read again, and what was done said.
    pub(super) fn mod_work_done(&mut self, work: &Work, result: Result<Vec<String>, String>) {
        self.mcat.installed = None;
        self.mcat.looking = None;
        self.mods_view = None;
        let vise_missing = !self.vise_present();
        let has_vise_scripts = |id: &str| {
            self.root.layer.as_ref().is_some_and(|l| {
                modstore::installed(&l.home).into_iter().any(|r| {
                    r.id == id && r.files.iter().any(|(f, _)| f.to_ascii_lowercase().starts_with("vise/scripts/"))
                })
            })
        };
        match (work, result) {
            (Work::ModInstall(entries), Ok(lines)) => {
                let names: Vec<&str> = entries.iter().map(|(e, _, _)| e.name.as_str()).collect();
                let (restored, keys): (Vec<&String>, Vec<&String>) = lines.iter().partition(|l| l.starts_with(modstore::RESTORED));
                let mut text = fmt(self.t("mcat_done"), &[&names.join(", ")]);
                if !keys.is_empty() {
                    let keys: Vec<&str> = keys.iter().map(|k| k.as_str()).collect();
                    text = format!("{text}\n\n{}", fmt(self.t("mcat_keys_written"), &[&keys.join(", ")]));
                }
                if !restored.is_empty() {
                    let files: Vec<&str> = restored.iter().map(|r| r.trim_start_matches(modstore::RESTORED)).collect();
                    text = format!("{text}\n\n{}", fmt(self.t("mcat_restored"), &[&files.join(", ")]));
                }
                if vise_missing && entries.iter().any(|(e, _, _)| has_vise_scripts(&e.id)) {
                    text = format!("{text}\n\n{}", self.t("mcat_needs_vise_note"));
                }
                self.say(text, Kind::Info);
            }
            (Work::ModInstallLocal(source, target_id, _), Ok(lines)) => {
                let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let mut text = fmt(self.t("mcat_local_done"), &[&name]);
                let restored: Vec<&str> = lines.iter().filter_map(|l| l.strip_prefix(modstore::RESTORED)).collect();
                if !restored.is_empty() {
                    text = format!("{text}\n\n{}", fmt(self.t("mcat_restored"), &[&restored.join(", ")]));
                }
                if vise_missing && target_id.as_deref().is_some_and(has_vise_scripts) {
                    text = format!("{text}\n\n{}", self.t("mcat_needs_vise_note"));
                }
                self.say(text, Kind::Info);
            }
            (Work::ModRemove(_), Ok(files)) => {
                let backups = self.root.layer.as_ref().map(|l| l.home.join("backups").join("mods").display().to_string()).unwrap_or_default();
                self.say(fmt(self.t("mcat_removed"), &[&files.len().to_string(), &backups]), Kind::Info);
            }
            (Work::ModOrganize, Ok(names)) => {
                self.say(fmt(self.t("mcat_organize_done"), &[&names.len().to_string(), &names.join(", ")]), Kind::Info);
            }
            (_, Err(e)) => self.say_mod_error(fmt(self.t("mcat_failed"), &[&e])),
            _ => {}
        }
    }
}

/// The release `rec`'s mod has now, where it is strictly newer than the one installed:
/// `(entry, target_tag, past_curated)`.
fn newer_of(rec: &modstore::Record, list: &[modstore::Entry], live: &HashMap<String, String>) -> Option<(modstore::Entry, String, bool)> {
    if rec.is_local() {
        return None;
    }
    let Some(e) = list.iter().find(|e| e.id == rec.id) else {
        let live_tag = live.get(&rec.repo.to_ascii_lowercase())?;
        if !modstore::is_newer_tag(&rec.tag, live_tag) {
            return None;
        }
        let synth = modstore::Entry {
            id: rec.id.clone(),
            name: rec.display_name().to_owned(),
            repo: rec.repo.clone(),
            tag: live_tag.clone(),
            ..modstore::Entry::default()
        };
        return Some((synth, live_tag.clone(), true));
    };
    let curated = modstore::curated_of(&e.id).filter(|c| c.repo.eq_ignore_ascii_case(&e.repo));
    if !modstore::can_update_past_curated(&e.id) {
        let target = curated.map_or(e.tag.as_str(), |c| c.tag.as_str());
        return (!target.is_empty() && target != rec.tag && (!e.verified || curated.is_some())).then(|| (e.clone(), target.to_owned(), false));
    }
    let mut best = String::new();
    for cand in [live.get(&rec.repo.to_ascii_lowercase()).map(String::as_str), Some(e.tag.as_str()), curated.map(|c| c.tag.as_str())].into_iter().flatten() {
        if !cand.is_empty() && (best.is_empty() || modstore::is_newer_tag(&best, cand)) {
            best = cand.to_owned();
        }
    }
    if best.is_empty() || !modstore::is_newer_tag(&rec.tag, &best) {
        return None;
    }
    let past_curated = curated.is_some_and(|c| !best.eq_ignore_ascii_case(&c.tag));
    Some((e.clone(), best, past_curated))
}

/// `which`, each once and after the mods it needs that are not `here`.
fn with_what_they_need<'a>(which: impl Iterator<Item = &'a modstore::Entry>, list: &[modstore::Entry], here: impl Fn(&str) -> bool) -> Vec<modstore::Entry> {
    let mut all: Vec<modstore::Entry> = Vec::new();
    for e in which {
        let needed = modstore::needs(e, list).into_iter().filter(|id| !here(id)).filter_map(|id| list.iter().find(|x| x.id == id));
        for one in needed.chain(std::iter::once(e)) {
            if !all.iter().any(|x| x.id == one.id) {
                all.push(one.clone());
            }
        }
    }
    all
}

/// The keys `id` takes that another installed mod takes too: `(key, that mod)`.
fn clashes<'a>(id: &str, installed: impl Iterator<Item = &'a str> + Clone) -> Vec<(&'static str, &'static str)> {
    modstore::CLASHES
        .iter()
        .filter_map(|(a, b, key)| {
            let other = if *a == id { b } else if *b == id { a } else { return None };
            installed.clone().any(|i| i == *other).then_some((*key, *other))
        })
        .collect()
}

/// A mod's page on GitHub or Forgejo/Gitea opened (its address checked by [`modstore::repo_page_url`]).
fn open_repo(repo: &str) {
    if let Some(url) = modstore::repo_page_url(repo) {
        paths::open(&url);
    }
}

/// A row of the catalogue (not one of the pages' rows the search finds: the list is the network's).
struct Row<'a> {
    title: &'a str,
    /// Its trust: words and colour.
    badge: Option<(&'static str, Color32)>,
    /// Its kind, release, licence and reports, on one line.
    meta: String,
    /// Its repository, for its page's link.
    repo: Option<&'a str>,
    /// Its description (two lines at most, the whole of it in the tip).
    desc: String,
    /// What to know before installing it: words and colour.
    chips: Vec<(String, Color32)>,
    /// Why it is not offered, or what it is said to do.
    reason: Option<&'a str>,
}

/// The most characters of a description shown in a row (its end at a word).
const DESC_MOST: usize = 150;

/// `text` cut at a word within `most` characters, with an ellipsis where it was cut.
fn cut(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_owned();
    }
    let head: String = text.chars().take(most).collect();
    let at = head.rfind(char::is_whitespace).filter(|&i| i > most / 2).unwrap_or(head.len());
    format!("{}…", head[..at].trim_end_matches([',', ';', ':', '.', ' ']))
}

/// A small label on a tint of its colour (a mod's trust, or what to know of it): a pill, filled and
/// with no edge, so that it does not read as a button.
fn chip(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.16))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| ui.label(RichText::new(text).font(small()).color(color)));
}

/// A row: its name and trust, its line of facts with its page's link, its description, what to know
/// of it and why it is not offered, on the left; its action on the right, at the middle's height.
fn store_row(ui: &mut egui::Ui, row: &Row, page_words: &str, control: impl FnOnce(&mut egui::Ui)) {
    // The card's own colour, a line around it: a button of the fields' colour stands out on it.
    egui::Frame::new()
        .fill(c::CARD)
        .stroke(Stroke::new(1.0, c::CARD_LINE))
        .corner_radius(CornerRadius::same(R_MD))
        .inner_margin(egui::Margin::same(SP_MD as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // The words on the left, the action in a column of its own width on the right: nothing it
            // holds goes over the words nor past the row.
            const CONTROL: f32 = 130.0;
            ui.horizontal(|ui| {
                let words = (ui.available_width() - CONTROL - SP_MD).max(160.0);
                ui.vertical(|ui| {
                    ui.set_width(words);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(row.title).font(title_font()).color(c::TEXT));
                        if let Some((text, color)) = row.badge {
                            chip(ui, text, color);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if !row.meta.is_empty() {
                            ui.label(RichText::new(&row.meta).font(desc()).color(c::SUB));
                        }
                        if let Some(repo) = row.repo
                            && ui.link(RichText::new(format!("{page_words} ↗")).font(desc()).color(c::SUB)).clicked()
                        {
                            open_repo(repo);
                        }
                    });
                    if !row.desc.is_empty() {
                        let short = cut(&row.desc, DESC_MOST);
                        let r = ui.add(egui::Label::new(RichText::new(&short).color(c::TEXT.gamma_multiply(0.85))).wrap());
                        if short != row.desc {
                            r.on_hover_text(&row.desc);
                        }
                    }
                    if !row.chips.is_empty() {
                        ui.add_space(SP_XS);
                        ui.horizontal_wrapped(|ui| {
                            for (text, color) in &row.chips {
                                chip(ui, text, *color);
                            }
                        });
                    }
                    if let Some(reason) = row.reason {
                        ui.add(egui::Label::new(RichText::new(reason).font(desc()).color(c::SUB)).wrap());
                    }
                });
                ui.allocate_ui_with_layout(vec2(CONTROL, ui.min_rect().height()), Layout::top_down(Align::Max).with_main_align(Align::Center), |ui| {
                    ui.set_max_width(CONTROL);
                    control(ui);
                });
            });
        });
    ui.add_space(SP_SM);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, repo: &str, tag: &str, verified: bool) -> modstore::Entry {
        modstore::Entry {
            id: id.into(),
            name: id.into(),
            repo: repo.into(),
            category: String::new(),
            description: String::new(),
            licence: String::new(),
            tag: tag.into(),
            works: (0, 0),
            network_said: false,
            verified,
            redundant: false,
            incompatible: false,
        }
    }

    #[test]
    fn a_mod_is_due_where_its_release_is_another() {
        let list = [
            entry("vise", "letilav0/VISE", "v9", true),
            entry("x3gps", "Alexr03/x3GPS", "v0.5.0", true),
            entry("other", "x/other", "v2", false),
            entry("unknown", "x/unknown", "", false),
        ];
        let rec = |id: &str, repo: &str, tag: &str| modstore::Record { id: id.into(), repo: repo.into(), tag: tag.into(), ..Default::default() };
        let empty = HashMap::new();
        let due = |id: &str, repo: &str, tag: &str| newer_of(&rec(id, repo, tag), &list, &empty).map(|(e, t, p)| (e.id, t, p));
        // VISE stays pinned to its curated release.
        let ours = modstore::curated_of("vise").unwrap().tag.as_str();
        assert_eq!(due("vise", "letilav0/VISE", "v0.9.7").map(|(id, _, p)| (id, p)), Some(("vise".into(), false)));
        assert_eq!(due("vise", "letilav0/VISE", ours), None);
        // Non-VISE curated mods like x3gps can update past their curated pin without downgrading.
        assert_eq!(due("x3gps", "Alexr03/x3GPS", "v0.4.0"), Some(("x3gps".into(), "v0.5.0".into(), true)));
        assert_eq!(due("x3gps", "Alexr03/x3GPS", "v0.5.0"), None);
        assert_eq!(due("other", "x/other", "v1"), Some(("other".into(), "v2".into(), false)));
        assert_eq!(due("other", "x/other", "v2"), None);
        assert_eq!(due("unknown", "x/unknown", "v1"), None);
        assert_eq!(due("gone", "x/gone", "v1"), None);
        // Local records never match online catalog updates.
        assert_eq!(due("x3gps", "", "v0.4.0"), None);
        // Custom-linked Forgejo/GTAHub mod picks up updates from `live_tags`.
        let mut live = HashMap::new();
        live.insert("https://git.gtahub.st/seven/homestead".to_owned(), "v0.6.1".to_owned());
        let hs = rec("homestead", "https://git.gtahub.st/seven/homestead", "v0.5.3");
        assert_eq!(newer_of(&hs, &list, &live).map(|(e, t, p)| (e.id, t, p)), Some(("homestead".into(), "v0.6.1".into(), true)));
        let hs_now = rec("homestead", "https://git.gtahub.st/seven/homestead", "v0.6.1");
        assert_eq!(newer_of(&hs_now, &list, &live), None);
    }

    #[test]
    fn mods_updated_together_bring_what_they_need_once() {
        let list = [entry("no-honor", "noburuboer/gta6-no-honor", "", true), entry("extendedshops", "iMex6K/ExtendedShops", "", false), entry("vise", "letilav0/VISE", "", true)];
        let ids = |here: bool| with_what_they_need(list[..2].iter(), &list, |id| here && id == "vise").into_iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(ids(false), ["vise", "no-honor", "extendedshops"]);
        assert_eq!(ids(true), ["no-honor", "extendedshops"]);
    }
}
