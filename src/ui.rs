//! The popup: a short-lived process the tray launches on click and that exits when it loses focus.

use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Duration;

use chrono::{Local, TimeZone};
use eframe::egui::{self, Align, Key, Label, Layout, RichText, Sense, TextEdit, ViewportCommand};
use egui_extras::{Column, TableBuilder};

use crate::config::Config;
use crate::sessions::{self, Session};
use crate::terminal;

pub const WIDTH: f32 = 680.0;
pub const HEIGHT: f32 = 520.0;
const ORIGINS: [&str; 4] = ["All", "App", "VS Code", "CLI"];

pub fn run(at: Option<(f32, f32)>) -> Result<(), String> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Claude Warden")
        .with_inner_size([WIDTH, HEIGHT])
        .with_decorations(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_resizable(false)
        .with_icon(Arc::new(egui::IconData { rgba: crate::icon::rgba(64), width: 64, height: 64 }));
    if let Some((x, y)) = at {
        viewport = viewport.with_position([x, y]);
    }
    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions { viewport, centered: at.is_none(), ..Default::default() };
    #[cfg(target_os = "macos")]
    {
        // No Dock icon or app menu for the popup.
        options.event_loop_builder = Some(Box::new(|builder| {
            use eframe::egui_winit::winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
            builder.with_activation_policy(ActivationPolicy::Accessory);
        }));
    }
    eframe::run_native("Claude Warden", options, Box::new(|_cc| Ok(Box::new(Popup::new()))))
        .map_err(|e| e.to_string())
}

enum Action {
    Select,
    Resume,
    CopyResume,
    CopyId,
    OpenFolder,
    Reveal,
}

struct Popup {
    config: Config,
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
    status: Option<String>,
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
        let mut p = Popup {
            config,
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
            status,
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
        };
        self.status = result.err();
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

        self.frames += 1;
        if self.frames == 2 {
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        match ctx.input(|i| i.viewport().focused) {
            Some(true) => self.had_focus = true,
            // Clicking anywhere else closes it, like a native flyout.
            Some(false) if self.had_focus => ctx.send_viewport_cmd(ViewportCommand::Close),
            _ => {}
        }

        let (down, up, enter, esc) =
            ctx.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowUp), i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        if esc {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if !self.shown.is_empty() {
            if down && self.selected + 1 < self.shown.len() {
                self.selected += 1;
                self.scroll_to_selected = true;
            }
            if up && self.selected > 0 {
                self.selected -= 1;
                self.scroll_to_selected = true;
            }
        }
        let mut action: Option<(Action, usize)> = None;
        if enter {
            action = Some((Action::Resume, self.selected));
        }

        egui::TopBottomPanel::top("search").show(ctx, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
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
                .column(Column::exact(100.0));
            if self.scroll_to_selected && !self.shown.is_empty() {
                table = table.scroll_to_row(self.selected, None);
                self.scroll_to_selected = false;
            }
            table
                .header(20.0, |mut h| {
                    for title in ["Session", "Project", "Origin", "When"] {
                        h.col(|ui| {
                            ui.strong(title);
                        });
                    }
                })
                .body(|body| {
                    body.rows(22.0, self.shown.len(), |mut row| {
                        let i = row.index();
                        let s = &self.all[self.shown[i]];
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
                        let resp = row.response();
                        if resp.clicked() || resp.secondary_clicked() {
                            action = Some((Action::Select, i));
                        }
                        if resp.double_clicked() {
                            action = Some((Action::Resume, i));
                        }
                        resp.context_menu(|ui| {
                            for (label, a) in [
                                ("Resume in terminal", Action::Resume),
                                ("Copy resume command", Action::CopyResume),
                                ("Copy session ID", Action::CopyId),
                                ("Open project folder", Action::OpenFolder),
                                ("Show transcript (.jsonl)", Action::Reveal),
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
