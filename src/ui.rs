//! The popup: a short-lived process the tray launches on click and that exits when it loses focus.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Local;

use crate::sessions::{date, when};
use eframe::egui::{self, Align, Key, Label, Layout, RichText, Sense, TextEdit, ViewportCommand};
use egui_extras::{Column, TableBuilder};

use crate::about;
use crate::backup;
use crate::os_share;
use crate::share::{self, Bundle};
use crate::config::{BackupConfig, Config, Favorites, SyncList};
use crate::sessions::{self, Session};
use crate::terminal;

pub const WIDTH: f32 = 720.0;
pub const HEIGHT: f32 = 540.0;
const ORIGINS: [&str; 4] = ["All", "App", "VS Code", "CLI"];

/// Opens the popup. `window`: a normal app window instead of the tray flyout. With `import`, it
/// starts on the import screen for that `.warden` file (always as a window).
pub fn run(at: Option<(f32, f32)>, import: Option<PathBuf>, window: bool) -> Result<(), String> {
    let window = window || import.is_some();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Session Warden")
        .with_inner_size([WIDTH, HEIGHT])
        // From the tray it's a flyout. As a window (asked for, or opening a shared file) it has a
        // title bar and a taskbar entry, and doesn't vanish when you switch to another app.
        .with_decorations(window)
        .with_always_on_top_if(!window)
        .with_taskbar(window)
        .with_resizable(window)
        .with_icon(Arc::new({
            let (rgba, width, height) = crate::icon::window();
            egui::IconData { rgba, width, height }
        }));
    if let Some((x, y)) = at {
        viewport = viewport.with_position([x, y]);
    }
    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions { viewport, centered: at.is_none(), ..Default::default() };
    #[cfg(target_os = "macos")]
    {
        // No Dock icon or app menu for the popup.
        options.event_loop_builder = Some(Box::new(|builder| {
            use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
            builder.with_activation_policy(ActivationPolicy::Accessory);
        }));
    }
    eframe::run_native(
        "Session Warden",
        options,
        Box::new(|cc| {
            // Labels are selectable by default, which shows a text cursor over every row.
            cc.egui_ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);
            Ok(Box::new(Popup::new(import, window)))
        }),
    )
        .map_err(|e| e.to_string())
}

#[derive(PartialEq, Clone, Copy, Debug)]
enum Tab {
    Sessions,
    Backup,
    About,
}

enum Action {
    Select,
    Resume,
    CopyResume,
    CopyId,
    OpenFolder,
    Reveal,
    SetSync(bool),
    SetFavorite(bool),
    Send,
}

/// What to do with the `.warden` file once it's written.
#[derive(Clone, Copy, PartialEq)]
enum Then {
    /// Open the OS share sheet (Mail, Teams, AirDrop, Slack…).
    Share,
    /// Put the file on the clipboard, to paste into a chat or an email.
    Copy,
    /// Show it selected in the file manager.
    Reveal,
}

/// "Send to…": exporting one session as a `.warden` file.
struct SendState {
    session: Session,
    /// (things that look like secrets, total size), computed on a thread.
    scan: Option<(usize, u64)>,
    scan_rx: Option<Receiver<(usize, u64)>>,
    redact: bool,
}

/// Opening a `.warden` file someone sent.
struct ImportState {
    bundle: Bundle,
    cwd: String,
    existing: Option<Session>,
}

/// A backup or restore running on a thread. The popup stays open until it finishes:
/// killing it halfway through a git commit would leave the repo locked.
struct Job {
    label: &'static str,
    rx: Receiver<Result<String, String>>,
}

struct Popup {
    config: Config,
    sync: SyncList,
    favorites: Favorites,
    /// The row under the pointer, which shows the outline star to add it to favorites.
    hovered: Option<usize>,
    tab: Tab,
    all: Vec<Session>,
    lower: Vec<String>,
    shown: Vec<usize>,
    query: String,
    origin: usize,
    selected: usize,
    scroll_to_selected: bool,
    refreshing: Option<Receiver<Vec<Session>>>,
    had_focus: bool,
    frames: u32,
    /// Native dialogs take focus away; don't treat that as "clicked elsewhere".
    ignore_blur_until: Option<Instant>,
    status: Option<String>,
    // Backup tab
    draft: BackupConfig,
    device_auto: bool,
    device_text: String,
    remote_text: String,
    job: Option<Job>,
    job_result: Option<Result<String, String>>,
    send: Option<SendState>,
    import: Option<ImportState>,
    /// After "Import and resume": the session to open on the next frame.
    resume_after_import: Option<Session>,
    /// Tray flyout (closes when it loses focus) or a normal window (opened from a file).
    flyout: bool,
    /// The logo for the About tab, uploaded to the GPU the first time it's shown.
    logo: Option<egui::TextureHandle>,
    /// The exported file and what to do with it, once the export job finishes.
    after_export: Option<(Then, PathBuf, String)>,
    /// The share sheet has focus: don't close until the popup gets it back.
    sharing_since: Option<Instant>,
}

impl Popup {
    fn new(import: Option<PathBuf>, window: bool) -> Self {
        let (config, status) = match Config::load() {
            Ok(c) => (c, None),
            Err(e) => (Config::default(), Some(format!("Config error, using defaults: {}", e))),
        };
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(sessions::load());
        });
        let draft = config.backup.clone();
        let mut p = Popup {
            sync: SyncList::load(),
            favorites: Favorites::load(),
            hovered: None,
            tab: Tab::Sessions,
            all: vec![],
            lower: vec![],
            shown: vec![],
            query: String::new(),
            origin: 0,
            selected: 0,
            scroll_to_selected: false,
            refreshing: Some(rx),
            had_focus: false,
            frames: 0,
            ignore_blur_until: None,
            status,
            device_auto: draft.device.is_none(),
            device_text: draft.device_name(),
            remote_text: backup::remote(&draft).unwrap_or_default(),
            draft,
            config,
            job: None,
            job_result: None,
            send: None,
            import: None,
            resume_after_import: None,
            after_export: None,
            sharing_since: None,
            flyout: !window,
            logo: None,
        };
        // Last known index first, so the list shows up instantly; the refresh replaces it.
        p.set_sessions(sessions::load_cached());
        if let Some(path) = import {
            p.open_import(&path);
        }
        p
    }

    fn open_import(&mut self, path: &Path) {
        match share::read(path) {
            Ok(bundle) => {
                let cwd = share::suggest_cwd(&bundle.manifest, &self.all).unwrap_or_default();
                let existing = share::already_imported(&bundle, &self.all);
                self.send = None;
                self.import = Some(ImportState { bundle, cwd, existing });
            }
            Err(e) => self.status = Some(e),
        }
    }

    fn open_send(&mut self, session: Session) {
        let (tx, rx) = channel();
        let s = session.clone();
        std::thread::spawn(move || {
            let _ = tx.send(share::scan(&s));
        });
        self.import = None;
        self.job_result = None;
        self.send = Some(SendState { session, scan: None, scan_rx: Some(rx), redact: true });
    }

    fn send_screen(&mut self, ctx: &egui::Context) {
        let busy = self.job.is_some();
        let result = self.job_result.clone();
        let mut close = false;
        let mut save: Option<(Then, Option<PathBuf>)> = None; // None path = to Downloads
        let mut used_dialog = false;
        let Some(st) = &mut self.send else { return };
        if let Some(rx) = &st.scan_rx {
            match rx.try_recv() {
                Ok(r) => {
                    st.scan = Some(r);
                    st.scan_rx = None;
                }
                Err(_) => ctx.request_repaint_after(Duration::from_millis(100)),
            }
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(8.0);
            ui.heading("Send session");
            ui.add_space(4.0);
            ui.add(Label::new(RichText::new(st.session.title.as_str()).strong()).truncate());
            ui.label(RichText::new(format!("{}  ·  {}", st.session.project(), date(st.session.mtime_ms))).weak());
            ui.add_space(12.0);
            match st.scan {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Looking for secrets…");
                    });
                }
                Some((found, size)) => {
                    ui.label(format!("{:.1} MB before compressing.", size as f64 / 1024.0 / 1024.0));
                    if found > 0 {
                        ui.label(
                            RichText::new(format!("Found {} things that look like secrets (API keys, tokens, passwords, private keys).", found))
                                .strong(),
                        );
                        ui.checkbox(&mut st.redact, "Replace them with [REDACTED]");
                    } else {
                        ui.label("No secrets detected.");
                    }
                }
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new("The file has the whole conversation: code, command output and the file contents Claude saw. Send it only to people who could see that.")
                    .small()
                    .weak(),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let ready = st.scan.is_some() && !busy;
                if os_share::SHARE_SUPPORTED
                    && ui
                        .add_enabled(ready, egui::Button::new(RichText::new("Share…").strong()))
                        .on_hover_text("The system share sheet: Mail, Outlook, Teams, AirDrop, Slack…")
                        .clicked()
                {
                    save = Some((Then::Share, None));
                }
                if os_share::COPY_SUPPORTED
                    && ui
                        .add_enabled(ready, egui::Button::new("Copy file"))
                        .on_hover_text("Then paste it in a Slack DM or an email")
                        .clicked()
                {
                    save = Some((Then::Copy, None));
                }
                if ui.add_enabled(ready, egui::Button::new("Show in folder")).clicked() {
                    save = Some((Then::Reveal, None));
                }
                if ui.add_enabled(ready, egui::Button::new("Save as…")).clicked() {
                    used_dialog = true;
                    let picked = rfd::FileDialog::new()
                        .set_file_name(share::file_name(&st.session))
                        .add_filter("Session Warden session", &[share::EXTENSION])
                        .save_file();
                    if let Some(p) = picked {
                        save = Some((Then::Reveal, Some(p)));
                    }
                }
                if ui.add_enabled(!busy, egui::Button::new("Cancel")).clicked() {
                    close = true;
                }
            });
            if busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Saving…");
                });
            } else if let Some(r) = &result {
                ui.add_space(8.0);
                match r {
                    Ok(m) => ui.label(RichText::new(m.as_str()).weak()),
                    Err(e) => ui.label(RichText::new(format!("Error: {}", e)).strong()),
                };
            }
        });

        if used_dialog {
            self.after_dialog(ctx);
        }
        if let Some((then, dest)) = save {
            let st = self.send.as_ref().expect("send screen is open");
            let (session, redact) = (st.session.clone(), st.redact);
            // The file has to outlive the popup (Slack or the mail app read it later), so it goes to Downloads.
            let dest = dest.unwrap_or_else(|| {
                unique(&crate::paths::downloads().join(share::file_name(&session)))
            });
            self.after_export = Some((then, dest.clone(), session.title.clone()));
            let path = dest.clone();
            self.start_job("Saving", move || {
                let m = share::export(&session, &path, redact)?;
                let note = if m.redacted > 0 { format!(" ({} secrets redacted)", m.redacted) } else { String::new() };
                Ok(format!("Saved {}{}.", path.display(), note))
            });
        }
        if close {
            self.send = None;
            self.job_result = None;
        }
    }

    fn import_screen(&mut self, ctx: &egui::Context) {
        let mut close = false;
        let mut go: Option<bool> = None; // Some(resume?)
        let mut used_dialog = false;
        let error = match &self.job_result {
            Some(Err(e)) => Some(e.clone()),
            _ => None,
        };
        let Some(st) = &mut self.import else { return };
        let m = st.bundle.manifest.clone();
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(8.0);
            ui.heading("Shared session");
            ui.add_space(4.0);
            ui.add(Label::new(RichText::new(m.title.as_str()).strong()).truncate());
            let when = chrono::DateTime::parse_from_rfc3339(&m.exported_at)
                .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_default();
            ui.label(
                RichText::new(format!(
                    "From {}  ·  {}  ·  {} messages  ·  {:.1} MB",
                    m.exported_by,
                    when,
                    m.messages,
                    st.bundle.size() as f64 / 1024.0 / 1024.0
                ))
                .weak(),
            );
            if let Some(cwd) = &m.cwd {
                ui.add(Label::new(RichText::new(format!("Originally in {}", cwd)).small().weak()).truncate());
            }
            if m.redacted > 0 {
                ui.label(RichText::new(format!("The sender redacted {} secrets.", m.redacted)).small().weak());
            }
            ui.add_space(14.0);
            ui.label("Continue it in this folder:");
            ui.horizontal(|ui| {
                ui.add(TextEdit::singleline(&mut st.cwd).hint_text("Pick the project folder").desired_width(480.0));
                if ui.button("Browse…").clicked() {
                    used_dialog = true;
                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        st.cwd = dir.to_string_lossy().to_string();
                    }
                }
            });
            ui.label(RichText::new("Claude Code finds sessions by folder, and runs its tools there.").small().weak());
            if let Some(e) = &st.existing {
                ui.add_space(6.0);
                ui.label(RichText::new(format!("You already have this session (in {}). Importing replaces it.", e.project())).strong());
            }
            ui.add_space(14.0);
            let ok = Path::new(st.cwd.trim()).is_dir();
            ui.horizontal(|ui| {
                if ui.add_enabled(ok, egui::Button::new("Import and resume")).clicked() {
                    go = Some(true);
                }
                if ui.add_enabled(ok, egui::Button::new("Import only")).clicked() {
                    go = Some(false);
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
            if let Some(e) = &error {
                ui.add_space(8.0);
                ui.label(RichText::new(format!("Error: {}", e)).strong());
            }
        });

        if used_dialog {
            self.after_dialog(ctx);
        }
        if let Some(resume) = go {
            let st = self.import.as_ref().expect("import screen is open");
            match share::import(&st.bundle, st.cwd.trim(), &self.all) {
                Ok(session) => {
                    self.import = None;
                    self.job_result = None;
                    self.status = Some(format!("Imported \"{}\"", session.title));
                    // Pick up the new session in the list.
                    let (tx, rx) = channel();
                    std::thread::spawn(move || {
                        let _ = tx.send(sessions::load());
                    });
                    self.refreshing = Some(rx);
                    self.query.clear();
                    self.tab = Tab::Sessions;
                    if resume {
                        self.resume_after_import = Some(session);
                    }
                }
                Err(e) => self.job_result = Some(Err(e)),
            }
        }
        if close {
            self.import = None;
            self.job_result = None;
            if !self.flyout {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn set_sessions(&mut self, sessions: Vec<Session>) {
        let keep = self.current().map(|s| s.id.clone());
        self.lower = sessions.iter().map(Session::search_text).collect();
        self.all = sessions;
        self.refilter(keep);
    }

    fn refilter(&mut self, keep: Option<String>) {
        let terms: Vec<String> = self.query.to_lowercase().split_whitespace().map(str::to_string).collect();
        let origin = (self.origin > 0).then(|| ORIGINS[self.origin]);
        self.shown = (0..self.all.len())
            .filter(|&i| origin.map_or(true, |o| self.all[i].origin == o))
            .filter(|&i| terms.iter().all(|t| self.lower[i].contains(t.as_str())))
            .collect();
        // Favorites first; the sort is stable, so both groups stay newest first.
        let favorites = &self.favorites;
        let all = &self.all;
        self.shown.sort_by_key(|&i| !favorites.contains(&all[i].id));
        self.selected = keep
            .and_then(|id| self.shown.iter().position(|&i| self.all[i].id == id))
            .unwrap_or(0);
        self.scroll_to_selected = true;
    }

    fn current(&self) -> Option<&Session> {
        self.shown.get(self.selected).map(|&i| &self.all[i])
    }

    fn is_synced(&self, s: &Session) -> bool {
        self.sync.is_synced(&s.id, self.config.backup.default_sync)
    }

    fn apply(&mut self, ctx: &egui::Context, action: Action, row: usize) {
        self.selected = row;
        let Some(s) = self.current().cloned() else { return };
        let result = match action {
            Action::Select => Ok(()),
            Action::Resume => match terminal::resume(&s, self.config.terminal.as_deref()) {
                Ok(()) => {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                    Ok(())
                }
                Err(e) => Err(e),
            },
            Action::CopyResume => {
                ctx.copy_text(terminal::resume_line(&s));
                Err("Copied the resume command".into())
            }
            Action::CopyId => {
                ctx.copy_text(s.id.clone());
                Err("Copied the session ID".into())
            }
            Action::OpenFolder => terminal::open_folder(s.cwd.as_deref().unwrap_or("")),
            Action::Reveal => terminal::reveal(&s.path),
            Action::Send => {
                self.open_send(s);
                Ok(())
            }
            Action::SetFavorite(on) => {
                self.favorites.set(&s.id, on);
                // Moves it to (or out of) the top, keeping it selected.
                self.refilter(Some(s.id.clone()));
                match self.favorites.save() {
                    Ok(()) if on => Err("Added to favorites".into()),
                    Ok(()) => Err("Removed from favorites".into()),
                    Err(e) => Err(e),
                }
            }
            Action::SetSync(on) => {
                self.sync.set(&s.id, on, self.config.backup.default_sync);
                match self.sync.save() {
                    Ok(()) if on => Err("Backed up from the next run".into()),
                    // What's already in the backup stays there; it just stops being updated.
                    Ok(()) => Err("Excluded from backup from now on".into()),
                    Err(e) => Err(e),
                }
            }
        };
        self.status = result.err();
    }

    fn start_job(&mut self, label: &'static str, work: impl FnOnce() -> Result<String, String> + Send + 'static) {
        if self.job.is_some() {
            return;
        }
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
        self.job = Some(Job { label, rx });
        self.job_result = None;
    }

    fn after_dialog(&mut self, ctx: &egui::Context) {
        self.ignore_blur_until = Some(Instant::now() + Duration::from_millis(1500));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }

    fn sessions_tab(&mut self, ctx: &egui::Context, enter: bool) {
        let mut action: Option<(Action, usize)> = None;
        if enter {
            action = Some((Action::Resume, self.selected));
        }

        egui::TopBottomPanel::bottom("details").show(ctx, |ui| {
            ui.add_space(6.0);
            if let Some(s) = self.current() {
                let weak = |t: String| RichText::new(t).small().weak();
                ui.add(Label::new(weak(format!("First prompt: {}", s.first_prompt.as_deref().unwrap_or("—")))).truncate());
                ui.add(Label::new(weak(format!("Last prompt: {}", s.last_prompt.as_deref().unwrap_or("—")))).truncate());
                ui.add(Label::new(weak(format!("{}  ·  {}  ·  {}", s.cwd.as_deref().unwrap_or("?"), s.id, date(s.mtime_ms)))).truncate());
            }
            ui.horizontal(|ui| {
                let count = if self.shown.len() == self.all.len() {
                    format!("{} sessions", self.all.len())
                } else {
                    format!("{} of {} sessions", self.shown.len(), self.all.len())
                };
                ui.label(RichText::new(count).small());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let hint = self.status.clone().unwrap_or_else(|| "Enter: resume · Right-click: more · Esc: close".into());
                    ui.label(RichText::new(hint).small().weak());
                });
            });
            ui.add_space(6.0);
        });

        let mut hover_now = None;
        egui::CentralPanel::default().show(ctx, |ui| {
            let mut table = TableBuilder::new(ui)
                .striped(true)
                .sense(Sense::click())
                .cell_layout(Layout::left_to_right(Align::Center))
                .column(Column::exact(18.0))
                .column(Column::remainder().clip(true))
                .column(Column::exact(150.0).clip(true))
                .column(Column::exact(58.0))
                .column(Column::exact(100.0))
                .column(Column::exact(36.0));
            if self.scroll_to_selected && !self.shown.is_empty() {
                table = table.scroll_to_row(self.selected, None);
                self.scroll_to_selected = false;
            }
            table
                .header(20.0, |mut h| {
                    for title in ["", "Session", "Project", "Origin", "When", "Sync"] {
                        h.col(|ui| {
                            ui.strong(title);
                        });
                    }
                })
                .body(|body| {
                    let hovered = self.hovered;
                    body.rows(22.0, self.shown.len(), |mut row| {
                        let i = row.index();
                        let s = &self.all[self.shown[i]];
                        let synced = self.is_synced(s);
                        let favorite = self.favorites.contains(&s.id);
                        row.set_selected(i == self.selected);
                        row.col(|ui| {
                            if favorite {
                                if star(ui, true, "Remove from favorites").clicked() {
                                    action = Some((Action::SetFavorite(false), i));
                                }
                            } else if hovered == Some(i) {
                                if star(ui, false, "Add to favorites").clicked() {
                                    action = Some((Action::SetFavorite(true), i));
                                }
                            }
                        });
                        row.col(|ui| {
                            ui.add(Label::new(s.title.as_str()).truncate());
                        });
                        row.col(|ui| {
                            ui.add(Label::new(s.project()).truncate());
                        });
                        row.col(|ui| {
                            ui.label(s.origin.as_str());
                        });
                        row.col(|ui| {
                            ui.label(when(s.mtime_ms));
                        });
                        row.col(|ui| {
                            let mut on = synced;
                            if ui.checkbox(&mut on, "").on_hover_text("Include this session in the backup").changed() {
                                action = Some((Action::SetSync(on), i));
                            }
                        });
                        let resp = row.response();
                        // contains_pointer, not hovered: the star button on top would steal the hover.
                        if resp.contains_pointer() {
                            hover_now = Some(i);
                        }
                        if resp.clicked() || resp.secondary_clicked() {
                            action = Some((Action::Select, i));
                        }
                        if resp.double_clicked() {
                            action = Some((Action::Resume, i));
                        }
                        resp.context_menu(|ui| {
                            let toggle = if synced { "Exclude from backup" } else { "Include in backup" };
                            let star = if favorite { "Remove from favorites" } else { "Add to favorites" };
                            for (label, a) in [
                                ("Resume in terminal", Action::Resume),
                                (star, Action::SetFavorite(!favorite)),
                                ("Send to…", Action::Send),
                                ("Copy resume command", Action::CopyResume),
                                ("Copy session ID", Action::CopyId),
                                ("Open project folder", Action::OpenFolder),
                                ("Show transcript (.jsonl)", Action::Reveal),
                                (toggle, Action::SetSync(!synced)),
                            ] {
                                if ui.button(label).clicked() {
                                    action = Some((a, i));
                                    ui.close_menu();
                                }
                            }
                        });
                    });
                });
        });
        self.hovered = hover_now;

        if let Some((a, row)) = action {
            self.apply(ctx, a, row);
        }
    }

    fn about_tab(&mut self, ctx: &egui::Context) {
        let logo = self.logo.get_or_insert_with(|| {
            let (rgba, w, h) = crate::icon::window();
            let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            ctx.load_texture("logo", image, egui::TextureOptions::LINEAR)
        });
        let logo = egui::Image::new((logo.id(), egui::vec2(96.0, 96.0)));
        let mut open: Option<&'static str> = None;
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.add(logo);
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.add_space(14.0);
                        ui.heading(about::NAME);
                        ui.label(RichText::new(format!("Version {}  ·  {}", about::VERSION, about::COMMIT)).weak());
                        ui.label(RichText::new(format!("by {}  ·  {} license", about::AUTHOR, about::LICENSE)).weak());
                    });
                });
                ui.add_space(12.0);
                ui.label(about::SUMMARY);
                ui.add_space(10.0);
                egui::Grid::new("features").num_columns(2).spacing([14.0, 6.0]).show(ui, |ui| {
                    for (name, what) in about::FEATURES {
                        ui.label(RichText::new(*name).strong());
                        ui.label(*what);
                        ui.end_row();
                    }
                });
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui.button("GitHub").on_hover_text(about::REPO_URL).clicked() {
                        open = Some(about::REPO_URL);
                    }
                });
                ui.add_space(14.0);
                ui.label(RichText::new(about::DISCLAIMER).small().weak());
            });
        });
        if let Some(url) = open {
            self.status = terminal::open_url(url).err();
        }
    }

    fn backup_tab(&mut self, ctx: &egui::Context) {
        let saved = self.config.backup.clone();
        let saved = &saved;
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                // ---- status and actions
                ui.add_space(4.0);
                let status = match (&self.job, &self.job_result) {
                    (Some(j), _) => format!("{}…", j.label),
                    (None, Some(Ok(m))) => m.clone(),
                    (None, Some(Err(e))) => format!("Error: {}", e),
                    (None, None) => backup::last_log().unwrap_or_else(|| "No backups yet".into()),
                };
                ui.label(RichText::new(status).weak());
                ui.add_space(6.0);

                let busy = self.job.is_some();
                let usable = saved.enabled && (saved.mode == "plain" || backup::key_exists(saved));
                ui.horizontal(|ui| {
                    if ui.add_enabled(!busy && usable, egui::Button::new("Back up now")).clicked() {
                        let cfg = saved.clone();
                        self.start_job("Backing up", move || backup::run(&cfg));
                    }
                    if ui
                        .add_enabled(!busy && usable, egui::Button::new("Restore missing sessions"))
                        .on_hover_text("Puts back this computer's sessions that no longer exist locally. Never overwrites.")
                        .clicked()
                    {
                        let cfg = saved.clone();
                        self.start_job("Restoring", move || {
                            backup::restore_missing(&cfg).map(|n| format!("Restored {} missing files", n))
                        });
                    }
                    if ui
                        .add_enabled(!busy && usable, egui::Button::new("Restore everything to…"))
                        .on_hover_text("Every device's files, into a folder you choose")
                        .clicked()
                    {
                        let dir = rfd::FileDialog::new().set_title("Restore the backup into").pick_folder();
                        self.after_dialog(ctx);
                        if let Some(dir) = dir {
                            let cfg = saved.clone();
                            self.start_job("Restoring", move || {
                                backup::restore(&cfg, &dir).map(|n| format!("Restored {} files to {}", n, dir.display()))
                            });
                        }
                    }
                });
                if !saved.enabled {
                    ui.label(RichText::new("Backup is off. Turn it on below and save.").small().weak());
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);

                // ---- settings
                let d = &mut self.draft;
                egui::Grid::new("settings").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                    ui.label("Backup");
                    ui.checkbox(&mut d.enabled, "On, every");
                    ui.end_row();

                    ui.label("Interval");
                    ui.add(egui::DragValue::new(&mut d.interval_minutes).range(5..=1440).suffix(" min"));
                    ui.end_row();

                    ui.label("Destination");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut d.destination, "git".to_string(), "Git repo");
                        ui.radio_value(&mut d.destination, "folder".to_string(), "Folder")
                            .on_hover_text("A Google Drive, OneDrive or Dropbox folder: their app uploads it");
                    });
                    ui.end_row();

                    ui.label(if d.is_git() { "Repo folder" } else { "Folder" });
                    ui.horizontal(|ui| {
                        ui.add(TextEdit::singleline(&mut d.target).desired_width(380.0));
                        if ui.button("Browse…").clicked() {
                            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                                d.target = dir.to_string_lossy().to_string();
                            }
                            self.ignore_blur_until = Some(Instant::now() + Duration::from_millis(1500));
                            ctx.send_viewport_cmd(ViewportCommand::Focus);
                        }
                    });
                    ui.end_row();

                    if d.is_git() {
                        ui.label("Remote");
                        ui.add(TextEdit::singleline(&mut self.remote_text).hint_text("https://github.com/you/session-warden-vault.git").desired_width(380.0));
                        ui.end_row();

                        ui.label("gh account");
                        ui.add(TextEdit::singleline(&mut d.gh_user).hint_text("optional: push with this gh account").desired_width(200.0));
                        ui.end_row();
                    }

                    ui.label("Mode");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut d.mode, "encrypted".to_string(), "Encrypted");
                        ui.radio_value(&mut d.mode, "plain".to_string(), "Plain")
                            .on_hover_text("Transcripts include any secret that showed up in a terminal");
                    });
                    ui.end_row();

                    if d.mode == "encrypted" {
                        ui.label("Key");
                        ui.horizontal(|ui| {
                            ui.add(TextEdit::singleline(&mut d.key_file).desired_width(280.0));
                            if !backup::key_exists(d) && ui.button("Generate key").clicked() {
                                self.job_result = Some(
                                    backup::init_key(d).map(|p| format!("Key created at {}. Save a copy in your password manager.", p.display())),
                                );
                            }
                        });
                        ui.end_row();
                    }

                    ui.label("Device");
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.device_auto, "This computer's name");
                        ui.add_enabled(!self.device_auto, TextEdit::singleline(&mut self.device_text).desired_width(160.0))
                            .on_hover_text("Each device gets its own copy. Empty = the root, for backups made before devices existed.");
                    });
                    ui.end_row();

                    ui.label("New sessions");
                    ui.checkbox(&mut d.default_sync, "Back up unless excluded")
                        .on_hover_text("Off: only sessions you tick in the Sync column are backed up");
                    ui.end_row();
                });
                self.draft.device = if self.device_auto { None } else { Some(self.device_text.trim().to_string()) };

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let dirty = self.draft != self.config.backup || backup::remote(&self.draft).unwrap_or_default() != self.remote_text.trim();
                    if ui.add_enabled(dirty && !busy, egui::Button::new("Save")).clicked() {
                        self.job_result = Some(self.save_backup_settings());
                    }
                    if self.draft.device_name() != self.config.backup.device_name() {
                        ui.label(RichText::new("A new device name starts a separate copy; the old one stays.").small().weak());
                    } else if self.draft.mode != self.config.backup.mode {
                        ui.label(RichText::new("What was saved in the previous mode stays in the backup.").small().weak());
                    }
                });
            });
        });
    }

    /// Hands the exported file to the OS. Runs on the UI thread: the share sheet needs the window.
    fn finish_export(&mut self, frame: &eframe::Frame, saved: String) {
        let Some((then, path, title)) = self.after_export.take() else { return };
        let outcome = match then {
            Then::Reveal => {
                // The file manager takes focus; keep the popup open long enough to read the message.
                self.ignore_blur_until = Some(Instant::now() + Duration::from_secs(3));
                terminal::reveal(&path.to_string_lossy()).map(|_| format!("{} Drag it into the chat.", saved))
            }
            Then::Copy => os_share::copy_file(&path).map(|_| {
                let paste = if cfg!(target_os = "macos") { "Cmd+V" } else { "Ctrl+V" };
                format!("Copied. Paste it with {} in a Slack DM or an email.", paste)
            }),
            Then::Share => {
                use raw_window_handle::HasWindowHandle;
                let handle = frame.window_handle().ok().map(|h| h.as_raw());
                self.sharing_since = Some(Instant::now());
                os_share::share(handle, &path, &title).map(|_| format!("{} Pick where to send it.", saved))
            }
        };
        if outcome.is_err() {
            self.sharing_since = None;
        }
        self.job_result = Some(outcome.map_err(|e| format!("{} ({}). The file is at {}", e, saved, path.display())));
    }

    fn save_backup_settings(&mut self) -> Result<String, String> {
        let url = self.remote_text.trim();
        if self.draft.is_git() && !url.is_empty() && backup::remote(&self.draft).as_deref() != Some(url) {
            backup::set_remote(&self.draft, url)?;
        }
        let mut cfg = self.config.clone();
        cfg.backup = self.draft.clone();
        cfg.save()?;
        self.config = cfg;
        Ok("Saved. The tray picks it up within a minute.".into())
    }
}

impl eframe::App for Popup {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Some(rx) = &self.refreshing {
            match rx.try_recv() {
                Ok(fresh) => {
                    self.refreshing = None;
                    self.set_sessions(fresh);
                }
                Err(_) => ctx.request_repaint_after(Duration::from_millis(100)),
            }
        }
        if let Some(job) = &self.job {
            match job.rx.try_recv() {
                Ok(result) => {
                    self.job = None;
                    match result {
                        Ok(line) if self.after_export.is_some() => self.finish_export(frame, line),
                        Ok(line) => {
                            backup::log(&line);
                            self.job_result = Some(Ok(line));
                        }
                        Err(e) => {
                            self.after_export = None;
                            self.job_result = Some(Err(e));
                        }
                    }
                }
                Err(_) => ctx.request_repaint_after(Duration::from_millis(200)),
            }
        }

        self.frames += 1;
        if self.frames == 2 {
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        let blur_ignored =
            self.job.is_some() || self.sharing_since.is_some() || self.ignore_blur_until.map_or(false, |t| Instant::now() < t);
        match ctx.input(|i| i.viewport().focused) {
            Some(true) => {
                self.had_focus = true;
                // Back from the share sheet: clicking elsewhere closes the popup again.
                if self.sharing_since.map_or(false, |t| t.elapsed() > Duration::from_millis(800)) {
                    self.sharing_since = None;
                }
            }
            // Clicking anywhere else closes it, like a native flyout.
            Some(false) if self.flyout && self.had_focus && !blur_ignored => ctx.send_viewport_cmd(ViewportCommand::Close),
            _ => {}
        }

        // A .warden file dropped on the window opens the import screen (on every OS).
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if let Some(p) = dropped.into_iter().find(|p| p.extension().and_then(|e| e.to_str()) == Some(share::EXTENSION)) {
            self.open_import(&p);
        }
        if let Some(s) = self.resume_after_import.take() {
            match terminal::resume(&s, self.config.terminal.as_deref()) {
                Ok(()) => ctx.send_viewport_cmd(ViewportCommand::Close),
                Err(e) => self.status = Some(e),
            }
        }

        let (down, up, enter, esc) =
            ctx.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowUp), i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        if esc && self.job.is_none() {
            if self.send.is_some() || self.import.is_some() {
                self.send = None;
                self.import = None;
                self.job_result = None;
            } else {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
        if self.import.is_some() {
            return self.import_screen(ctx);
        }
        if self.send.is_some() {
            return self.send_screen(ctx);
        }
        if self.tab == Tab::Sessions && !self.shown.is_empty() {
            if down && self.selected + 1 < self.shown.len() {
                self.selected += 1;
                self.scroll_to_selected = true;
            }
            if up && self.selected > 0 {
                self.selected -= 1;
                self.scroll_to_selected = true;
            }
        }

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Sessions, "Sessions");
                ui.selectable_value(&mut self.tab, Tab::Backup, "Backup");
                ui.selectable_value(&mut self.tab, Tab::About, "About");
                if ui.button("Import…").on_hover_text("Open a .warden file someone sent you (or drop it here)").clicked() {
                    let picked = rfd::FileDialog::new().add_filter("Session Warden session", &[share::EXTENSION]).pick_file();
                    self.ignore_blur_until = Some(Instant::now() + Duration::from_millis(1500));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                    if let Some(p) = picked {
                        self.open_import(&p);
                    }
                }
                if self.tab != Tab::Sessions {
                    return;
                }
                ui.separator();
                let edit = ui.add(
                    TextEdit::singleline(&mut self.query)
                        .hint_text("Search by title, prompt, folder or ID…")
                        .desired_width(ui.available_width() - 110.0),
                );
                // Typing always goes to the search box unless another widget took focus.
                if ctx.memory(|m| m.focused().is_none()) {
                    edit.request_focus();
                }
                let mut changed = edit.changed();
                egui::ComboBox::from_id_salt("origin").selected_text(ORIGINS[self.origin]).width(100.0).show_ui(ui, |ui| {
                    for (i, name) in ORIGINS.iter().enumerate() {
                        changed |= ui.selectable_value(&mut self.origin, i, *name).changed();
                    }
                });
                if changed {
                    let keep = self.current().map(|s| s.id.clone());
                    self.refilter(keep);
                }
            });
            ui.add_space(6.0);
        });

        match self.tab {
            Tab::Sessions => self.sessions_tab(ctx, enter),
            Tab::Backup => self.backup_tab(ctx),
            Tab::About => self.about_tab(ctx),
        }
    }
}

/// `name.warden`, or `name-2.warden`, … if it already exists.
const STAR_GOLD: egui::Color32 = egui::Color32::from_rgb(245, 185, 30);

/// A five-pointed star button: filled for favorites, an outline to add one.
/// Painted rather than typed, so it doesn't depend on the font having the glyph.
fn star(ui: &mut egui::Ui, filled: bool, tip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tip));
    let resp = resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
    let c = rect.center();
    let points: Vec<egui::Pos2> = (0..10)
        .map(|k| {
            let r = if k % 2 == 0 { 7.0 } else { 2.9 };
            let a = -std::f32::consts::FRAC_PI_2 + k as f32 * std::f32::consts::PI / 5.0;
            c + r * egui::vec2(a.cos(), a.sin())
        })
        .collect();
    let painter = ui.painter();
    if filled {
        let color = if resp.hovered() { STAR_GOLD.gamma_multiply(0.75) } else { STAR_GOLD };
        // A star isn't convex: fill it as a fan of triangles from the center, then stroke the
        // edge for antialiasing.
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(c, color);
        for p in &points {
            mesh.colored_vertex(*p, color);
        }
        for k in 0..10u32 {
            mesh.add_triangle(0, 1 + k, 1 + (k + 1) % 10);
        }
        painter.add(mesh);
        painter.add(egui::Shape::closed_line(points, egui::Stroke::new(1.0_f32, color)));
    } else {
        let color = if resp.hovered() { STAR_GOLD } else { ui.visuals().weak_text_color() };
        painter.add(egui::Shape::closed_line(points, egui::Stroke::new(1.2_f32, color)));
    }
    resp
}

fn unique(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = path.extension().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    (2..)
        .map(|n| path.with_file_name(format!("{}-{}.{}", stem, n, ext)))
        .find(|p| !p.exists())
        .expect("some free name")
}

trait AlwaysOnTopIf {
    fn with_always_on_top_if(self, on: bool) -> Self;
}

impl AlwaysOnTopIf for egui::ViewportBuilder {
    fn with_always_on_top_if(self, on: bool) -> Self {
        if on { self.with_always_on_top() } else { self }
    }
}

// ---- tests ----------------------------------------------------------------------------
// The popup driven without a window: buttons are clicked by their label, and every effect is
// checked inside the test sandbox (see testing.rs). Terminals, file managers, the browser, the
// share sheet and the clipboard are never really opened: dry-OS mode records the requests.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, fixtures};
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;
    use std::fs;
    use std::time::Duration;

    fn open(import: Option<PathBuf>, window: bool) -> Harness<'static, Popup> {
        testing::assert_isolated();
        let mut h = Harness::builder().with_size(egui::vec2(WIDTH, HEIGHT)).build_eframe(move |_| Popup::new(import, window));
        settle(&mut h, |p| p.refreshing.is_none());
        h
    }

    /// Steps the UI until `done` holds (background threads deliver between frames).
    fn settle(h: &mut Harness<'static, Popup>, done: impl Fn(&Popup) -> bool) {
        for _ in 0..500 {
            h.step();
            if done(h.state()) {
                h.run_steps(2);
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the popup didn't get there in time");
    }

    /// Clicks the first clickable widget with this label (rows show plain labels with the same text).
    fn click(h: &mut Harness<'static, Popup>, label: &str) {
        {
            let node = h
                .get_all_by_label(label)
                .find(|n| n.role() != Role::Label)
                .unwrap_or_else(|| panic!("no button labelled {:?}", label));
            node.click();
        }
        h.run_steps(3);
    }

    fn has(h: &Harness<'static, Popup>, text: &str) -> bool {
        h.query_by_label_contains(text).is_some()
    }

    fn row_of(p: &Popup, id: &str) -> usize {
        p.shown.iter().position(|&i| p.all[i].id == id).expect("session listed")
    }

    /// Steps a few frames and says whether any of them asked to close the window.
    fn closes(h: &mut Harness<'static, Popup>) -> bool {
        (0..4).any(|_| {
            h.step();
            h.output()
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map_or(false, |v| v.commands.iter().any(|c| matches!(c, ViewportCommand::Close)))
        })
    }

    #[test]
    fn lists_every_session_newest_first_without_empty_ones() {
        let _g = testing::lock();
        let h = open(None, false);
        let ids: Vec<&str> = h.state().shown.iter().map(|&i| h.state().all[i].id.as_str()).collect();
        assert_eq!(ids.len(), fixtures::LISTED, "{:?}", ids);
        assert_eq!(ids[0], fixtures::DEPLOY);
        assert!(!ids.contains(&fixtures::EMPTY));
        assert!(has(&h, &format!("{} sessions", fixtures::LISTED)));
        assert!(has(&h, "Grafana dashboards"), "custom titles are shown");
    }

    #[test]
    fn search_box_and_origin_filter() {
        let _g = testing::lock();
        let mut h = open(None, false);
        h.get_all_by_role(Role::TextInput).next().expect("the search box").type_text("latency");
        h.run_steps(3);
        assert_eq!(h.state().shown.len(), 1);
        assert_eq!(h.state().current().unwrap().id, fixtures::GRAFANA);
        assert!(has(&h, "1 of 4 sessions"));

        h.state_mut().query.clear();
        h.state_mut().refilter(None);
        // The origin combo has no label of its own, only its value ("All").
        h.get_all_by_role(Role::ComboBox).next().expect("the origin combo").click();
        h.run_steps(3);
        let option = h.get_all_by_label("VS Code").find(|n| n.role() != Role::Label).map(|n| n.click());
        assert!(option.is_some(), "the combo lists VS Code");
        h.run_steps(3);
        let p = h.state();
        assert_eq!(p.shown.len(), 1);
        assert_eq!(p.current().unwrap().id, fixtures::PARSER);
    }

    #[test]
    fn enter_and_double_click_paths_resume_in_a_terminal() {
        let _g = testing::lock();
        testing::clear_os_actions();
        let mut h = open(None, false);
        h.press_key(egui::Key::Enter);
        let closed = closes(&mut h);
        let fx = &testing::sandbox().fixture;
        assert_eq!(testing::os_actions(), vec![format!("resume\t{}\t{}", fx.alpha.display(), fixtures::DEPLOY)]);
        assert!(closed, "resuming closes the popup");
    }

    #[test]
    fn arrow_keys_move_the_selection() {
        let _g = testing::lock();
        let mut h = open(None, false);
        h.press_key(egui::Key::ArrowDown);
        h.run_steps(2);
        assert_eq!(h.state().selected, 1);
        h.press_key(egui::Key::ArrowUp);
        h.run_steps(2);
        assert_eq!(h.state().selected, 0);
    }

    #[test]
    fn every_context_menu_action() {
        let _g = testing::lock();
        testing::clear_os_actions();
        let mut h = open(None, false);
        let fx = &testing::sandbox().fixture;
        let deploy = row_of(h.state(), fixtures::DEPLOY);
        let gone = row_of(h.state(), fixtures::GONE);
        let ctx = h.ctx.clone();

        h.state_mut().apply(&ctx, Action::CopyResume, deploy);
        assert_eq!(h.state().status.as_deref(), Some("Copied the resume command"));
        h.state_mut().apply(&ctx, Action::CopyId, deploy);
        assert_eq!(h.state().status.as_deref(), Some("Copied the session ID"));
        h.state_mut().apply(&ctx, Action::OpenFolder, deploy);
        h.state_mut().apply(&ctx, Action::Reveal, deploy);
        let transcript = h.state().all[h.state().shown[deploy]].path.clone();
        assert_eq!(
            testing::os_actions(),
            vec![format!("folder\t{}", fx.alpha.display()), format!("reveal\t{}", transcript)]
        );

        // A session whose folder was deleted can't be resumed, and says so.
        h.state_mut().apply(&ctx, Action::Resume, gone);
        assert!(h.state().status.as_deref().unwrap_or("").contains("no longer exists"));
        h.state_mut().apply(&ctx, Action::OpenFolder, gone);
        assert!(h.state().status.as_deref().unwrap_or("").contains("no longer exists"));
    }

    #[test]
    fn favorites_go_first_with_a_star_that_removes_them() {
        let _g = testing::lock();
        let mut h = open(None, false);
        let first = |p: &Popup| p.all[p.shown[0]].id.clone();
        assert_eq!(first(h.state()), fixtures::DEPLOY);
        assert!(h.query_by_label("Remove from favorites").is_none(), "no favorites yet");

        // Right-click menu: it moves to the top and stays selected.
        let ctx = h.ctx.clone();
        let grafana = row_of(h.state(), fixtures::GRAFANA);
        h.state_mut().apply(&ctx, Action::SetFavorite(true), grafana);
        assert_eq!(first(h.state()), fixtures::GRAFANA);
        assert_eq!(h.state().current().unwrap().id, fixtures::GRAFANA);
        assert!(Favorites::load().contains(fixtures::GRAFANA), "saved, so the backup picks it up");

        // Hovering a row that isn't a favorite shows the outline star, which adds it.
        h.run_steps(2);
        let deploy_title = h.state().all[h.state().shown[row_of(h.state(), fixtures::DEPLOY)]].title.clone();
        h.get_by_label(&deploy_title).hover();
        h.run_steps(3);
        h.get_by_label("Add to favorites").click();
        h.run_steps(3);
        assert!(Favorites::load().contains(fixtures::DEPLOY));

        // The filled stars take them out again, back to newest first.
        assert_eq!(h.get_all_by_label("Remove from favorites").count(), 2);
        for _ in 0..2 {
            h.get_all_by_label("Remove from favorites").next().unwrap().click();
            h.run_steps(3);
        }
        assert!(Favorites::load().ids.is_empty());
        assert_eq!(first(h.state()), fixtures::DEPLOY);
    }

    #[test]
    fn sync_checkbox_excludes_and_includes() {
        let _g = testing::lock();
        let mut h = open(None, false);
        h.get_all_by_role(Role::CheckBox).next().expect("a Sync checkbox per row").click();
        h.run_steps(3);
        assert!(SyncList::load().exclude.contains(fixtures::DEPLOY), "unticking excludes the session");
        assert!(h.state().status.as_deref().unwrap_or("").contains("Excluded"));
        h.get_all_by_role(Role::CheckBox).next().unwrap().click();
        h.run_steps(3);
        let sync = SyncList::load();
        assert!(sync.include.is_empty() && sync.exclude.is_empty(), "back to the default leaves no exception");
    }

    #[test]
    fn send_to_redacts_secrets_and_hands_the_file_to_the_os() {
        let _g = testing::lock();
        testing::clear_os_actions();
        let mut h = open(None, false);
        let ctx = h.ctx.clone();
        let deploy = row_of(h.state(), fixtures::DEPLOY);
        h.state_mut().apply(&ctx, Action::Send, deploy);
        settle(&mut h, |p| p.send.as_ref().map_or(false, |s| s.scan.is_some()));
        assert!(has(&h, "Send session"));
        assert!(has(&h, "Found 1 things that look like secrets"));

        for (button, action) in [("Show in folder", "reveal"), ("Copy file", "copy"), ("Share…", "share")] {
            if (button == "Share…" && !crate::os_share::SHARE_SUPPORTED) || (button == "Copy file" && !crate::os_share::COPY_SUPPORTED) {
                continue;
            }
            testing::clear_os_actions();
            click(&mut h, button);
            settle(&mut h, |p| p.job.is_none() && p.after_export.is_none());
            let actions = testing::os_actions();
            assert_eq!(actions.len(), 1, "{}: {:?}", button, actions);
            let (kind, file) = actions[0].split_once('\t').unwrap();
            assert_eq!(kind, action);
            assert!(Path::new(file).starts_with(crate::paths::downloads()), "saved to Downloads: {}", file);
            let bundle = share::read(Path::new(file)).unwrap();
            assert_eq!(bundle.manifest.redacted, 1, "the token is redacted by default");
        }

        // Unticking redaction keeps the secret.
        click(&mut h, "Replace them with [REDACTED]");
        assert!(!h.state().send.as_ref().unwrap().redact);
        testing::clear_os_actions();
        click(&mut h, "Show in folder");
        settle(&mut h, |p| p.job.is_none() && p.after_export.is_none());
        let file = testing::os_actions()[0].split_once('\t').unwrap().1.to_string();
        assert_eq!(share::read(Path::new(&file)).unwrap().manifest.redacted, 0);

        click(&mut h, "Cancel");
        assert!(h.state().send.is_none());
    }

    #[test]
    fn opening_a_shared_file_imports_it_and_resumes() {
        let _g = testing::lock();
        testing::clear_os_actions();
        let fx = &testing::sandbox().fixture;
        let all = sessions::load();
        let grafana = sessions::find(&all, fixtures::GRAFANA).unwrap();
        let file = crate::paths::downloads().join("grafana-for-import.warden");
        share::export(&grafana, &file, true).unwrap();

        // The recipient doesn't have it yet: move the original away for the duration of the test.
        let original = PathBuf::from(&grafana.path);
        let aside = original.with_extension("aside");
        fs::rename(&original, &aside).unwrap();
        let restore = || {
            let _ = fs::rename(&aside, &original);
        };

        let mut h = open(Some(file.clone()), true);
        assert!(!h.state().flyout, "opened from a file it's a normal window");
        assert!(has(&h, "Shared session") && has(&h, "Grafana dashboards"));
        assert_eq!(h.state().import.as_ref().unwrap().cwd, fx.alpha.to_string_lossy(), "suggests the original folder when it exists");
        h.state_mut().import.as_mut().unwrap().cwd = fx.beta.to_string_lossy().to_string();
        h.run_steps(2);
        click(&mut h, "Import and resume");
        settle(&mut h, |p| p.import.is_none());
        h.run_steps(3);

        let imported = sessions::find(&sessions::load(), fixtures::GRAFANA);
        let actions = testing::os_actions();
        // Clean up before asserting, so a failure doesn't leave the sandbox changed.
        if let Ok(s) = &imported {
            let _ = fs::remove_file(&s.path);
        }
        restore();
        let imported = imported.expect("the session is on this computer now");
        assert_eq!(imported.cwd.as_deref(), Some(fx.beta.to_string_lossy().as_ref()), "its folder points at the recipient's");
        assert_eq!(actions, vec![format!("resume\t{}\t{}", fx.beta.display(), fixtures::GRAFANA)]);
    }

    #[test]
    fn import_warns_when_the_session_already_exists_and_cancel_closes_the_window() {
        let _g = testing::lock();
        let all = sessions::load();
        let deploy = sessions::find(&all, fixtures::DEPLOY).unwrap();
        let file = crate::paths::downloads().join("deploy-again.warden");
        share::export(&deploy, &file, true).unwrap();
        let mut h = open(Some(file), true);
        assert!(has(&h, "You already have this session"));
        h.get_all_by_label("Cancel").find(|n| n.role() != Role::Label).unwrap().click();
        assert!(closes(&mut h), "a window opened just for the file closes on cancel");
        assert!(h.state().import.is_none());
    }

    #[test]
    fn dropping_a_warden_file_opens_the_import_screen() {
        let _g = testing::lock();
        let all = sessions::load();
        let file = crate::paths::downloads().join("dropped.warden");
        share::export(&sessions::find(&all, fixtures::PARSER).unwrap(), &file, true).unwrap();
        let mut h = open(None, false);
        h.input_mut().dropped_files.push(egui::DroppedFile { path: Some(file), ..Default::default() });
        h.run_steps(3);
        assert!(h.state().import.is_some());
        assert!(has(&h, "Shared session"));
    }

    #[test]
    fn backup_tab_settings_key_back_up_and_restore() {
        let _g = testing::lock();
        let root = &testing::sandbox().root;
        let vault = root.join("vault-ui");
        let _ = fs::remove_dir_all(&vault);
        let mut h = open(None, false);
        click(&mut h, "Backup");
        assert_eq!(h.state().tab, Tab::Backup);
        assert!(has(&h, "Backup is off"));
        assert!(h.get_by_label("Back up now").is_disabled(), "disabled while the backup is off");

        click(&mut h, "On, every");
        click(&mut h, "Folder");
        click(&mut h, "This computer's name"); // untick: use the name below
        {
            let p = h.state_mut();
            p.draft.target = vault.to_string_lossy().to_string();
            p.draft.key_file = root.join("ui.key").to_string_lossy().to_string();
            p.device_text = "test-device".into();
        }
        h.run_steps(2);
        click(&mut h, "Generate key");
        assert!(root.join("ui.key").is_file(), "the key is created where the config says");
        click(&mut h, "Save");
        let saved = Config::load().unwrap().backup;
        assert!(saved.enabled && !saved.is_git() && saved.device.as_deref() == Some("test-device"));

        click(&mut h, "Back up now");
        settle(&mut h, |p| p.job.is_none());
        assert!(matches!(&h.state().job_result, Some(Ok(_))), "{:?}", h.state().job_result);
        assert!(vault.join("encrypted").join("index").is_file());

        // A session Claude Code deleted comes back with "Restore missing sessions".
        let parser = sessions::find(&sessions::load(), fixtures::PARSER).unwrap();
        let original = fs::read(&parser.path).unwrap();
        let modified = fs::metadata(&parser.path).unwrap().modified().unwrap();
        fs::remove_file(&parser.path).unwrap();
        click(&mut h, "Restore missing sessions");
        settle(&mut h, |p| p.job.is_none());
        let back = fs::read(&parser.path);
        // Leave the sandbox as it was for the other tests.
        let _ = fs::write(&parser.path, &original);
        // …with its date too: the list is sorted by it.
        let _ = fs::File::options().write(true).open(&parser.path).and_then(|f| f.set_modified(modified));
        let _ = fs::remove_file(crate::paths::config_file());
        assert_eq!(back.ok().as_deref(), Some(&original[..]), "restored byte for byte");
    }

    #[test]
    fn about_tab_shows_version_and_opens_links() {
        let _g = testing::lock();
        testing::clear_os_actions();
        let mut h = open(None, false);
        click(&mut h, "About");
        assert!(has(&h, &format!("Version {}", about::VERSION)));
        assert!(has(&h, about::AUTHOR));
        click(&mut h, "GitHub");
        assert_eq!(testing::os_actions(), vec![format!("url\t{}", about::REPO_URL)]);
    }

    #[test]
    fn escape_closes_the_flyout() {
        let _g = testing::lock();
        let mut h = open(None, false);
        assert!(h.state().flyout);
        h.press_key(egui::Key::Escape);
        assert!(closes(&mut h));
    }
}
