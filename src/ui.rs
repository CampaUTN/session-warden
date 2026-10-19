//! The popup: a short-lived process the tray launches on click and that exits when it loses focus.

use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Local, TimeZone};
use eframe::egui::{self, Align, Key, Label, Layout, RichText, Sense, TextEdit, ViewportCommand};
use egui_extras::{Column, TableBuilder};

use crate::backup;
use crate::config::{BackupConfig, Config, SyncList};
use crate::sessions::{self, Session};
use crate::terminal;

pub const WIDTH: f32 = 720.0;
pub const HEIGHT: f32 = 540.0;
const ORIGINS: [&str; 4] = ["All", "App", "VS Code", "CLI"];

pub fn run(at: Option<(f32, f32)>) -> Result<(), String> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Claude Warden")
        .with_inner_size([WIDTH, HEIGHT])
        .with_decorations(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_resizable(false)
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
        "Claude Warden",
        options,
        Box::new(|cc| {
            // Labels are selectable by default, which shows a text cursor over every row.
            cc.egui_ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);
            Ok(Box::new(Popup::new()))
        }),
    )
        .map_err(|e| e.to_string())
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Sessions,
    Backup,
}

enum Action {
    Select,
    Resume,
    CopyResume,
    CopyId,
    OpenFolder,
    Reveal,
    SetSync(bool),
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
}

impl Popup {
    fn new() -> Self {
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
        };
        // Last known index first, so the list shows up instantly; the refresh replaces it.
        p.set_sessions(sessions::load_cached());
        p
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

        egui::CentralPanel::default().show(ctx, |ui| {
            let mut table = TableBuilder::new(ui)
                .striped(true)
                .sense(Sense::click())
                .cell_layout(Layout::left_to_right(Align::Center))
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
                    for title in ["Session", "Project", "Origin", "When", "Sync"] {
                        h.col(|ui| {
                            ui.strong(title);
                        });
                    }
                })
                .body(|body| {
                    body.rows(22.0, self.shown.len(), |mut row| {
                        let i = row.index();
                        let s = &self.all[self.shown[i]];
                        let synced = self.is_synced(s);
                        row.set_selected(i == self.selected);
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
                        if resp.clicked() || resp.secondary_clicked() {
                            action = Some((Action::Select, i));
                        }
                        if resp.double_clicked() {
                            action = Some((Action::Resume, i));
                        }
                        resp.context_menu(|ui| {
                            let toggle = if synced { "Exclude from backup" } else { "Include in backup" };
                            for (label, a) in [
                                ("Resume in terminal", Action::Resume),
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

        if let Some((a, row)) = action {
            self.apply(ctx, a, row);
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
                        ui.add(TextEdit::singleline(&mut self.remote_text).hint_text("https://github.com/you/claude-warden-vault.git").desired_width(380.0));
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
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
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
                    if let Ok(line) = &result {
                        backup::log(line);
                    }
                    self.job_result = Some(result);
                    self.job = None;
                }
                Err(_) => ctx.request_repaint_after(Duration::from_millis(200)),
            }
        }

        self.frames += 1;
        if self.frames == 2 {
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        let blur_ignored = self.job.is_some() || self.ignore_blur_until.map_or(false, |t| Instant::now() < t);
        match ctx.input(|i| i.viewport().focused) {
            Some(true) => self.had_focus = true,
            // Clicking anywhere else closes it, like a native flyout.
            Some(false) if self.had_focus && !blur_ignored => ctx.send_viewport_cmd(ViewportCommand::Close),
            _ => {}
        }

        let (down, up, enter, esc) =
            ctx.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowUp), i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        if esc && self.job.is_none() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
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
        }
    }
}

fn local(ms: u64) -> Option<chrono::DateTime<Local>> {
    Local.timestamp_millis_opt(ms as i64).single()
}

fn date(ms: u64) -> String {
    local(ms).map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

fn when(ms: u64) -> String {
    let Some(t) = local(ms) else { return String::new() };
    let now = Local::now();
    let mins = (now - t).num_minutes();
    if mins < 1 {
        "just now".into()
    } else if mins < 60 {
        format!("{} min ago", mins)
    } else if t.date_naive() == now.date_naive() {
        t.format("today %H:%M").to_string()
    } else if Some(t.date_naive()) == now.date_naive().pred_opt() {
        t.format("yesterday %H:%M").to_string()
    } else if (now - t).num_days() < 7 {
        t.format("%a %H:%M").to_string()
    } else if t.format("%Y").to_string() == now.format("%Y").to_string() {
        t.format("%b %-d").to_string()
    } else {
        t.format("%Y-%m-%d").to_string()
    }
}
