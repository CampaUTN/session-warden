//! The resident process: tray icon, global hotkey, autostart and the backup timer.
//! It stays tiny because the popup UI runs as a separate, short-lived process.

use std::fs::File;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, Rect, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::config::Config;
use crate::{backup, paths, sessions, ui};

enum UserEvent {
    Tray(TrayIconEvent),
    Menu(MenuEvent),
    HotKey(GlobalHotKeyEvent),
    BackupDone(String),
}

pub fn run() -> Result<(), String> {
    // One tray per user session.
    let lock = File::create(paths::data_dir().join("tray.lock")).map_err(|e| e.to_string())?;
    if lock.try_lock().is_err() {
        return Ok(());
    }

    let config = Config::load().unwrap_or_else(|e| {
        backup::log(&format!("config error, using defaults: {}", e));
        Config::default()
    });

    #[allow(unused_mut)]
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
    }

    let proxy = event_loop.create_proxy();
    let p = proxy.clone();
    TrayIconEvent::set_event_handler(Some(move |e| {
        let _ = p.send_event(UserEvent::Tray(e));
    }));
    let p = proxy.clone();
    MenuEvent::set_event_handler(Some(move |e| {
        let _ = p.send_event(UserEvent::Menu(e));
    }));
    let p = proxy.clone();
    GlobalHotKeyEvent::set_event_handler(Some(move |e| {
        let _ = p.send_event(UserEvent::HotKey(e));
    }));

    // Double-clicking a .warden file opens it with this exe.
    if let Err(e) = crate::assoc::register() {
        backup::log(&format!("couldn't register .warden files: {}", e));
    }

    // Warm the index so the first popup opens with fresh data.
    std::thread::spawn(|| {
        sessions::load();
    });
    start_backup_timer(proxy.clone());

    let window_item = MenuItem::new("Open as window", true, None);
    let backup_item = MenuItem::new("Back up now", true, None);
    let status_item = MenuItem::new(if config.backup.enabled { "Backup: waiting" } else { "Backup: off" }, false, None);
    let autostart = autostart();
    take_over_old_autostart(autostart.as_ref());
    let autostart_item = CheckMenuItem::new("Start at login", autostart.is_some(), autostart.as_ref().map_or(false, |a| a.is_enabled().unwrap_or(false)), None);
    let config_item = MenuItem::new("Edit config…", true, None);
    let quit_item = MenuItem::new("Quit", true, None);

    let mut tray: Option<TrayIcon> = None;
    let mut hotkeys: Option<GlobalHotKeyManager> = None;
    let mut popup = PopupProcess::default();

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            // macOS requires creating the tray once the loop is running.
            Event::NewEvents(StartCause::Init) => {
                let menu = Menu::new();
                let _ = menu.append_items(&[
                    &window_item,
                    &PredefinedMenuItem::separator(),
                    &backup_item,
                    &status_item,
                    &PredefinedMenuItem::separator(),
                    &autostart_item,
                    &config_item,
                    &PredefinedMenuItem::separator(),
                    &quit_item,
                ]);
                let (rgba, w, h) = crate::icon::tray();
                let icon = tray_icon::Icon::from_rgba(rgba, w, h).ok();
                let mut builder = TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip("Session Warden").with_menu_on_left_click(false);
                if let Some(icon) = icon {
                    builder = builder.with_icon(icon);
                }
                match builder.build() {
                    Ok(t) => tray = Some(t),
                    Err(e) => backup::log(&format!("tray icon failed: {}", e)),
                }

                if !config.hotkey.is_empty() {
                    match (GlobalHotKeyManager::new(), config.hotkey.parse::<HotKey>()) {
                        (Ok(manager), Ok(hk)) => {
                            // Fails on Wayland, which doesn't allow global shortcuts: bind `session-warden open` in your desktop settings.
                            if let Err(e) = manager.register(hk) {
                                backup::log(&format!("hotkey {} not registered: {}", config.hotkey, e));
                            }
                            hotkeys = Some(manager);
                        }
                        (Err(e), _) => backup::log(&format!("hotkeys unavailable: {}", e)),
                        (_, Err(e)) => backup::log(&format!("bad hotkey {:?}: {}", config.hotkey, e)),
                    }
                }
            }

            Event::UserEvent(UserEvent::Tray(e)) => match e {
                TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, rect, .. } => {
                    popup.toggle(anchor(target, rect));
                }
                TrayIconEvent::Enter { .. } | TrayIconEvent::Move { .. } => popup.note_hover(),
                _ => {}
            },

            Event::UserEvent(UserEvent::HotKey(e)) => {
                if e.state == HotKeyState::Pressed {
                    popup.toggle(None);
                }
            }

            Event::UserEvent(UserEvent::Menu(e)) => {
                if e.id == *window_item.id() {
                    // A normal window lives on its own, outside the flyout's click-to-toggle.
                    if let Ok(exe) = std::env::current_exe() {
                        let _ = Command::new(exe).args(["open", "--window"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
                    }
                } else if e.id == *backup_item.id() {
                    status_item.set_text("Backup: running…");
                    let proxy = proxy.clone();
                    std::thread::spawn(move || {
                        // Read the config now: it may have been edited from the popup.
                        let cfg = Config::load().unwrap_or_default().backup;
                        let _ = proxy.send_event(UserEvent::BackupDone(run_backup(&cfg)));
                    });
                } else if e.id == *autostart_item.id() {
                    if let Some(a) = &autostart {
                        let on = a.is_enabled().unwrap_or(false);
                        let _ = if on { a.disable() } else { a.enable() };
                        autostart_item.set_checked(a.is_enabled().unwrap_or(false));
                    }
                } else if e.id == *config_item.id() {
                    // Changes apply on the next start (Quit, then open Session Warden again).
                    let _ = crate::terminal::open_file(&Config::ensure_file().to_string_lossy());
                } else if e.id == *quit_item.id() {
                    popup.close();
                    tray.take();
                    hotkeys.take();
                    *control_flow = ControlFlow::Exit;
                }
            }

            Event::UserEvent(UserEvent::BackupDone(line)) => status_item.set_text(line),
            _ => {}
        }
    });
}

/// Runs a backup, logs it, and returns the menu status line.
fn run_backup(cfg: &crate::config::BackupConfig) -> String {
    if !cfg.enabled {
        return "Backup: off".into();
    }
    let result = backup::run(cfg);
    let line = match &result {
        Ok(summary) => summary.clone(),
        Err(e) => format!("ERROR: {}", e),
    };
    backup::log(&line);
    let time = chrono::Local::now().format("%H:%M");
    match result {
        Ok(_) => format!("Last backup: {}", time),
        Err(_) => format!("Backup failed at {} (see log)", time),
    }
}

/// Checks every minute, rereading the config, so turning the backup on or changing the
/// interval from the popup applies without restarting. Runs once right after start.
fn start_backup_timer(proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        let mut last: Option<Instant> = None;
        loop {
            if let Ok(cfg) = Config::load() {
                let every = Duration::from_secs(cfg.backup.interval_minutes.max(5) * 60);
                if cfg.backup.enabled && last.map_or(true, |t| t.elapsed() >= every) {
                    last = Some(Instant::now());
                    let _ = proxy.send_event(UserEvent::BackupDone(run_backup(&cfg.backup)));
                }
            }
            std::thread::sleep(Duration::from_secs(60));
        }
    });
}

/// Before the rename the app started at login as "Claude Warden": switch that over to this one.
fn take_over_old_autostart(new: Option<&auto_launch::AutoLaunch>) {
    let Ok(exe) = std::env::current_exe() else { return };
    let old = auto_launch::AutoLaunchBuilder::new()
        .set_app_name("Claude Warden")
        .set_app_path(&exe.to_string_lossy())
        .set_use_launch_agent(true)
        .build();
    if let (Ok(old), Some(new)) = (old, new) {
        if old.is_enabled().unwrap_or(false) {
            let _ = old.disable();
            let _ = new.enable();
        }
    }
}

fn autostart() -> Option<auto_launch::AutoLaunch> {
    let exe = std::env::current_exe().ok()?;
    auto_launch::AutoLaunchBuilder::new()
        .set_app_name("Session Warden")
        .set_app_path(&exe.to_string_lossy())
        .set_use_launch_agent(true)
        .build()
        .ok()
}

/// Where to put the popup so it opens next to the icon: above it when the taskbar is at the
/// bottom (Windows), below it when the bar is at the top (macOS). In logical pixels.
fn anchor(target: &EventLoopWindowTarget<UserEvent>, rect: Rect) -> Option<(f32, f32)> {
    let (ix, iy) = (rect.position.x, rect.position.y);
    let (iw, ih) = (rect.size.width as f64, rect.size.height as f64);
    let monitor = target.available_monitors().find(|m| {
        let (p, s) = (m.position(), m.size());
        ix >= p.x as f64 && ix < p.x as f64 + s.width as f64 && iy >= p.y as f64 && iy < p.y as f64 + s.height as f64
    })?;
    let sf = monitor.scale_factor();
    let (mx, my) = (monitor.position().x as f64, monitor.position().y as f64);
    let (mw, mh) = (monitor.size().width as f64, monitor.size().height as f64);
    let (w, h) = (ui::WIDTH as f64 * sf, ui::HEIGHT as f64 * sf);
    let margin = 8.0 * sf;

    let x = (ix + iw - w).min(mx + mw - w - margin).max(mx + margin);
    let y = if iy < my + mh / 2.0 { iy + ih + margin } else { iy - h - margin };
    Some(((x / sf) as f32, (y / sf) as f32))
}

/// The popup runs as a child process: the tray keeps no UI in memory between uses.
#[derive(Default)]
struct PopupProcess {
    child: Option<Child>,
    /// When the pointer was last over the icon while the popup was open.
    open_at_hover: Option<Instant>,
}

impl PopupProcess {
    fn alive(&mut self) -> bool {
        match &mut self.child {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => false,
        }
    }

    fn note_hover(&mut self) {
        if self.alive() {
            self.open_at_hover = Some(Instant::now());
        }
    }

    fn toggle(&mut self, at: Option<(f32, f32)>) {
        if self.alive() {
            self.close();
            return;
        }
        // Clicking the icon first takes focus away from the popup, which closes itself. If it was
        // open while the pointer was on the icon, this click meant "close", not "open again".
        if self.open_at_hover.map_or(false, |t| t.elapsed() < Duration::from_millis(1500)) {
            self.open_at_hover = None;
            return;
        }
        self.open(at);
    }

    fn open(&mut self, at: Option<(f32, f32)>) {
        if self.alive() {
            return;
        }
        let Ok(exe) = std::env::current_exe() else { return };
        let mut cmd = Command::new(exe);
        cmd.arg("open").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        if let Some((x, y)) = at {
            cmd.arg("--at").arg(format!("{},{}", x, y));
        }
        match cmd.spawn() {
            Ok(c) => self.child = Some(c),
            Err(e) => backup::log(&format!("couldn't open the popup: {}", e)),
        }
    }

    fn close(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.open_at_hover = None;
    }
}
