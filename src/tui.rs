//! Terminal UI: the popup's list in the terminal, for keyboard people and machines without a
//! desktop. Enter resumes the session right here, in the same terminal.

use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Row, Table, TableState, Wrap};
use ratatui::{DefaultTerminal, Frame};

use crate::cli::{cut, matches};
use crate::config::{Config, SyncList};
use crate::sessions::{self, Session};
use crate::{backup, share, terminal};

pub fn run() -> Result<(), String> {
    let mut app = App::new();
    let mut term = ratatui::init();
    let result = app.run(&mut term);
    ratatui::restore();
    result?;
    if let Some(s) = app.resume {
        println!("Resuming \"{}\" in {}", s.title, s.cwd.as_deref().unwrap_or("?"));
        let code = terminal::resume_here(&s)?;
        if code != 0 {
            std::process::exit(code);
        }
    }
    Ok(())
}

enum Mode {
    List,
    Search,
    Send(SendView),
    Backup,
}

struct SendView {
    session: Session,
    scan: Option<(usize, u64)>,
    rx: Option<Receiver<(usize, u64)>>,
    redact: bool,
}

struct App {
    config: Config,
    sync: SyncList,
    all: Vec<Session>,
    shown: Vec<usize>,
    query: String,
    table: TableState,
    mode: Mode,
    message: Option<String>,
    refreshing: Option<Receiver<Vec<Session>>>,
    job: Option<(&'static str, Receiver<Result<String, String>>)>,
    quit: bool,
    resume: Option<Session>,
    /// Where `s` (send) saves the file: the folder the terminal is in.
    send_dir: std::path::PathBuf,
}

impl App {
    fn new() -> Self {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(sessions::load());
        });
        let mut app = App {
            config: Config::load().unwrap_or_default(),
            sync: SyncList::load(),
            all: vec![],
            shown: vec![],
            query: String::new(),
            table: TableState::default().with_selected(Some(0)),
            mode: Mode::List,
            message: None,
            refreshing: Some(rx),
            job: None,
            quit: false,
            resume: None,
            send_dir: std::env::current_dir().unwrap_or_else(|_| crate::paths::home()),
        };
        app.set(sessions::load_cached());
        app
    }

    fn run(&mut self, term: &mut DefaultTerminal) -> Result<(), String> {
        while !self.quit {
            self.poll_background();
            term.draw(|f| self.draw(f)).map_err(|e| e.to_string())?;
            if event::poll(Duration::from_millis(150)).map_err(|e| e.to_string())? {
                // Windows also reports key releases; act on presses only.
                if let Event::Key(key) = event::read().map_err(|e| e.to_string())? {
                    if key.kind == KeyEventKind::Press {
                        self.on_key(key);
                    }
                }
            }
        }
        Ok(())
    }

    fn poll_background(&mut self) {
        if let Some(rx) = &self.refreshing {
            if let Ok(fresh) = rx.try_recv() {
                self.refreshing = None;
                self.set(fresh);
            }
        }
        if let Some((_, rx)) = &self.job {
            if let Ok(result) = rx.try_recv() {
                self.job = None;
                if let Ok(line) = &result {
                    backup::log(line);
                }
                self.message = Some(match result {
                    Ok(m) => m,
                    Err(e) => format!("Error: {}", e),
                });
            }
        }
        if let Mode::Send(v) = &mut self.mode {
            if let Some(rx) = &v.rx {
                if let Ok(r) = rx.try_recv() {
                    v.scan = Some(r);
                    v.rx = None;
                }
            }
        }
    }

    fn set(&mut self, sessions: Vec<Session>) {
        let keep = self.current().map(|s| s.id.clone());
        self.all = sessions;
        self.refilter(keep);
    }

    fn refilter(&mut self, keep: Option<String>) {
        self.shown = (0..self.all.len()).filter(|&i| matches(&self.all[i], &self.query)).collect();
        let i = keep.and_then(|id| self.shown.iter().position(|&i| self.all[i].id == id)).unwrap_or(0);
        self.table.select((!self.shown.is_empty()).then_some(i));
    }

    fn current(&self) -> Option<&Session> {
        self.table.selected().and_then(|i| self.shown.get(i)).map(|&i| &self.all[i])
    }

    fn synced(&self, s: &Session) -> bool {
        self.sync.is_synced(&s.id, self.config.backup.default_sync)
    }

    fn start_job(&mut self, label: &'static str, work: impl FnOnce() -> Result<String, String> + Send + 'static) {
        if self.job.is_some() {
            return;
        }
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
        self.job = Some((label, rx));
        self.message = None;
    }

    // ---- keys -----------------------------------------------------------------

    fn on_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        match &mut self.mode {
            Mode::Search => self.search_key(key),
            Mode::List => self.list_key(key),
            Mode::Send(_) => self.send_key(key),
            Mode::Backup => self.backup_key(key),
        }
    }

    fn move_by(&mut self, delta: i64) {
        if self.shown.is_empty() {
            return;
        }
        let i = self.table.selected().unwrap_or(0) as i64 + delta;
        self.table.select(Some(i.clamp(0, self.shown.len() as i64 - 1) as usize));
    }

    fn navigate(&mut self, key: &KeyEvent) -> bool {
        match key.code {
            KeyCode::Down => self.move_by(1),
            KeyCode::Up => self.move_by(-1),
            KeyCode::PageDown => self.move_by(15),
            KeyCode::PageUp => self.move_by(-15),
            KeyCode::Home => self.move_by(i64::MIN / 2),
            KeyCode::End => self.move_by(i64::MAX / 2),
            _ => return false,
        }
        true
    }

    fn list_key(&mut self, key: KeyEvent) {
        if self.navigate(&key) {
            return;
        }
        match key.code {
            KeyCode::Char('j') => self.move_by(1),
            KeyCode::Char('k') => self.move_by(-1),
            KeyCode::Char('g') => self.move_by(i64::MIN / 2),
            KeyCode::Char('G') => self.move_by(i64::MAX / 2),
            KeyCode::Char('/') => self.mode = Mode::Search,
            KeyCode::Esc if !self.query.is_empty() => {
                self.query.clear();
                let keep = self.current().map(|s| s.id.clone());
                self.refilter(keep);
            }
            KeyCode::Esc | KeyCode::Char('q') => self.quit = true,
            KeyCode::Enter => {
                if let Some(s) = self.current().cloned() {
                    self.resume = Some(s);
                    self.quit = true;
                }
            }
            KeyCode::Char('s') => {
                if let Some(s) = self.current().cloned() {
                    let (tx, rx) = channel();
                    let scan_of = s.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(share::scan(&scan_of));
                    });
                    self.message = None;
                    self.mode = Mode::Send(SendView { session: s, scan: None, rx: Some(rx), redact: true });
                }
            }
            KeyCode::Char('x') => {
                if let Some(s) = self.current().cloned() {
                    let on = !self.synced(&s);
                    self.sync.set(&s.id, on, self.config.backup.default_sync);
                    self.message = Some(match self.sync.save() {
                        Ok(()) if on => format!("Backed up from the next run: {}", s.title),
                        Ok(()) => format!("Excluded from backup: {}", s.title),
                        Err(e) => format!("Error: {}", e),
                    });
                }
            }
            KeyCode::Char('b') => {
                self.message = None;
                self.mode = Mode::Backup;
            }
            KeyCode::Char('r') => {
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    let _ = tx.send(sessions::load());
                });
                self.refreshing = Some(rx);
            }
            _ => {}
        }
    }

    fn search_key(&mut self, key: KeyEvent) {
        if self.navigate(&key) {
            return;
        }
        match key.code {
            KeyCode::Enter => self.mode = Mode::List,
            KeyCode::Esc => {
                self.query.clear();
                self.mode = Mode::List;
                let keep = self.current().map(|s| s.id.clone());
                self.refilter(keep);
            }
            KeyCode::Backspace => {
                self.query.pop();
                self.refilter(None);
            }
            KeyCode::Char(c) => {
                self.query.push(c);
                self.refilter(None);
            }
            _ => {}
        }
    }

    fn send_key(&mut self, key: KeyEvent) {
        let Mode::Send(v) = &mut self.mode else { return };
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') if self.job.is_none() => self.mode = Mode::List,
            KeyCode::Char('r') => v.redact = !v.redact,
            KeyCode::Enter if v.scan.is_some() && self.job.is_none() => {
                let (session, redact) = (v.session.clone(), v.redact);
                // A terminal user expects the file where they are.
                let dest = unique(&self.send_dir.join(share::file_name(&session)));
                self.start_job("Saving", move || {
                    let m = share::export(&session, &dest, redact)?;
                    Ok(format!("Saved {} ({} secrets redacted)", dest.display(), m.redacted))
                });
                self.mode = Mode::List;
            }
            _ => {}
        }
    }

    fn backup_key(&mut self, key: KeyEvent) {
        let cfg = self.config.backup.clone();
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::List,
            KeyCode::Char('n') if cfg.enabled => self.start_job("Backing up", move || backup::run(&cfg)),
            KeyCode::Char('m') if cfg.enabled => {
                self.start_job("Restoring", move || backup::restore_missing(&cfg).map(|n| format!("Restored {} missing files", n)))
            }
            _ => {}
        }
    }

    // ---- drawing --------------------------------------------------------------

    fn draw(&mut self, f: &mut Frame) {
        let [top, body, details, help] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(3), Constraint::Length(2), Constraint::Length(1)]).areas(f.area());

        let count = if self.shown.len() == self.all.len() {
            format!("{} sessions", self.all.len())
        } else {
            format!("{} of {}", self.shown.len(), self.all.len())
        };
        let mut head = vec![" Session Warden ".bold().reversed(), Span::raw("  "), count.dim()];
        if matches!(self.mode, Mode::Search) || !self.query.is_empty() {
            head.push(Span::raw("   /"));
            head.push(Span::raw(self.query.clone()).bold());
            if matches!(self.mode, Mode::Search) {
                head.push("▏".slow_blink());
            }
        }
        if self.refreshing.is_some() {
            head.push("  refreshing…".dim());
        }
        f.render_widget(Line::from(head), top);

        let rows: Vec<Row> = self
            .shown
            .iter()
            .map(|&i| {
                let s = &self.all[i];
                let synced = self.synced(s);
                let row = Row::new(vec![
                    s.title.clone(),
                    s.project(),
                    s.origin.clone(),
                    sessions::when(s.mtime_ms),
                    if synced { "✓".into() } else { "·".into() },
                ]);
                if synced { row } else { row.dim() }
            })
            .collect();
        let table = Table::new(
            rows,
            [Constraint::Fill(1), Constraint::Length(24), Constraint::Length(7), Constraint::Length(15), Constraint::Length(4)],
        )
        .header(Row::new(["Session", "Project", "Origin", "When", "Sync"]).bold().underlined())
        .row_highlight_style(Style::new().reversed())
        .column_spacing(2);
        f.render_stateful_widget(table, body, &mut self.table);

        let info: Vec<Line> = match (&self.message, &self.job, self.current()) {
            (_, Some((label, _)), _) => vec![Line::from(format!("{}…", label)).italic()],
            (Some(m), _, _) => vec![Line::from(m.clone())],
            (None, None, Some(s)) => vec![
                Line::from(format!("First: {}", s.first_prompt.as_deref().unwrap_or("—"))).dim(),
                Line::from(format!("{}  ·  {}  ·  {}", s.cwd.as_deref().unwrap_or("?"), s.id, sessions::date(s.mtime_ms))).dim(),
            ],
            _ => vec![],
        };
        f.render_widget(Paragraph::new(info), details);

        let keys = match self.mode {
            Mode::List => "Enter resume · / search · s send · x backup on/off · b backup · r refresh · q quit",
            Mode::Search => "type to filter · ↑↓ move · Enter keep · Esc clear",
            Mode::Send(_) => "r redact on/off · Enter save here · Esc cancel",
            Mode::Backup => "n back up now · m restore missing sessions · Esc back",
        };
        f.render_widget(Line::from(keys).dim(), help);

        match &self.mode {
            Mode::Send(v) => self.draw_send(f, v),
            Mode::Backup => self.draw_backup(f),
            _ => {}
        }
    }

    fn draw_send(&self, f: &mut Frame, v: &SendView) {
        let mut lines = vec![Line::from(cut(&v.session.title, 64)).bold(), Line::from(v.session.project()).dim(), Line::default()];
        match v.scan {
            None => lines.push(Line::from("Looking for secrets…").italic()),
            Some((found, size)) => {
                lines.push(Line::from(format!("{:.1} MB before compressing.", size as f64 / 1024.0 / 1024.0)));
                if found > 0 {
                    lines.push(Line::from(format!("{} things look like secrets (keys, tokens, passwords).", found)).bold());
                    lines.push(Line::from(if v.redact { "[x] replace them with [REDACTED]" } else { "[ ] replace them with [REDACTED]" }));
                } else {
                    lines.push(Line::from("No secrets detected."));
                }
            }
        }
        lines.push(Line::default());
        lines.push(Line::from("It has everything Claude saw. Share it only with people who could see that.").dim());
        popup(f, " Send session ", lines, 72, 11);
    }

    fn draw_backup(&self, f: &mut Frame) {
        let c = &self.config.backup;
        let device = c.device_name();
        let mut lines = vec![
            Line::from(format!("Backup     {}", if c.enabled { "on" } else { "off (turn it on in the popup or the config)" })),
            Line::from(format!("Mode       {}", c.mode)),
            Line::from(format!("Where      {} ({})", c.target, c.destination)),
            Line::from(format!("Device     {}", if device.is_empty() { "(root)".to_string() } else { device })),
            Line::from(format!("Every      {} min", c.interval_minutes)),
            Line::default(),
            Line::from(format!("Last       {}", backup::last_log().unwrap_or_else(|| "never".into()))).dim(),
        ];
        if c.mode == "encrypted" && !backup::key_exists(c) {
            lines.push(Line::from("The key is missing: run `warden backup init-key`.").bold());
        }
        popup(f, " Backup ", lines, 76, 12);
    }
}

fn popup(f: &mut Frame, title: &str, lines: Vec<Line>, width: u16, height: u16) {
    let area = centered(f.area(), width, height);
    f.render_widget(Clear, area);
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }).block(Block::bordered().title(title.to_string())), area);
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let [v] = Layout::vertical([Constraint::Length(height.min(area.height))]).flex(Flex::Center).areas(area);
    let [h] = Layout::horizontal([Constraint::Length(width.min(area.width))]).flex(Flex::Center).areas(v);
    h
}

fn unique(path: &std::path::Path) -> std::path::PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = path.extension().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    (2..).map(|n| path.with_file_name(format!("{}-{}.{}", stem, n, ext))).find(|p| !p.exists()).expect("some free name")
}

// ---- tests ----------------------------------------------------------------------------
// Keys go straight to the app and the screen is drawn into an in-memory terminal; everything
// happens inside the test sandbox (testing.rs).

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, fixtures};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn app() -> App {
        testing::assert_isolated();
        let mut app = App::new();
        app.send_dir = testing::sandbox().root.join("tui-send");
        wait(&mut app, |a| a.refreshing.is_none());
        app
    }

    fn wait(app: &mut App, done: impl Fn(&App) -> bool) {
        for _ in 0..500 {
            app.poll_background();
            if done(app) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the TUI didn't get there in time");
    }

    fn key(app: &mut App, code: KeyCode) {
        app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn typed(app: &mut App, text: &str) {
        for c in text.chars() {
            key(app, KeyCode::Char(c));
        }
    }

    fn screen(app: &mut App) -> String {
        let mut term = Terminal::new(TestBackend::new(140, 30)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let buf = term.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn draws_the_list_with_titles_and_keys() {
        let _g = testing::lock();
        let mut a = app();
        let s = screen(&mut a);
        assert!(s.contains("Session Warden") && s.contains(&format!("{} sessions", fixtures::LISTED)), "{}", s);
        assert!(s.contains("Grafana dashboards") && s.contains("set up the deploy pipeline"));
        assert!(s.contains("Enter resume"));
    }

    #[test]
    fn search_filters_and_escape_clears() {
        let _g = testing::lock();
        let mut a = app();
        key(&mut a, KeyCode::Char('/'));
        typed(&mut a, "parser");
        assert_eq!(a.shown.len(), 1);
        assert_eq!(a.current().unwrap().id, fixtures::PARSER);
        key(&mut a, KeyCode::Enter); // keep the filter, back to the list
        assert!(matches!(a.mode, Mode::List) && a.query == "parser");
        key(&mut a, KeyCode::Esc); // clears it
        assert_eq!(a.shown.len(), fixtures::LISTED);
    }

    #[test]
    fn moves_with_arrows_and_vim_keys() {
        let _g = testing::lock();
        let mut a = app();
        key(&mut a, KeyCode::Char('j'));
        key(&mut a, KeyCode::Down);
        assert_eq!(a.table.selected(), Some(2));
        key(&mut a, KeyCode::Char('k'));
        assert_eq!(a.table.selected(), Some(1));
        key(&mut a, KeyCode::Char('G'));
        assert_eq!(a.table.selected(), Some(fixtures::LISTED - 1));
        key(&mut a, KeyCode::Char('g'));
        assert_eq!(a.table.selected(), Some(0));
    }

    #[test]
    fn x_toggles_the_backup_of_a_session() {
        let _g = testing::lock();
        let mut a = app();
        key(&mut a, KeyCode::Char('x'));
        assert!(SyncList::load().exclude.contains(fixtures::DEPLOY));
        assert!(screen(&mut a).contains("Excluded from backup"));
        key(&mut a, KeyCode::Char('x'));
        assert!(SyncList::load().exclude.is_empty());
    }

    #[test]
    fn s_saves_a_redacted_warden_file_where_you_are() {
        let _g = testing::lock();
        let mut a = app();
        key(&mut a, KeyCode::Char('s'));
        wait(&mut a, |a| matches!(&a.mode, Mode::Send(v) if v.scan.is_some()));
        assert!(screen(&mut a).contains("1 things look like secrets"));
        key(&mut a, KeyCode::Enter);
        wait(&mut a, |a| a.job.is_none());
        let saved: Vec<_> = std::fs::read_dir(&a.send_dir).unwrap().flatten().map(|e| e.path()).collect();
        assert_eq!(saved.len(), 1, "{:?}", saved);
        assert_eq!(share::read(&saved[0]).unwrap().manifest.redacted, 1);
        let _ = std::fs::remove_dir_all(&a.send_dir);
    }

    #[test]
    fn b_shows_the_backup_and_esc_goes_back() {
        let _g = testing::lock();
        let mut a = app();
        key(&mut a, KeyCode::Char('b'));
        assert!(matches!(a.mode, Mode::Backup));
        assert!(screen(&mut a).contains("Backup     off"));
        key(&mut a, KeyCode::Char('n')); // off: nothing to run
        assert!(a.job.is_none());
        key(&mut a, KeyCode::Esc);
        assert!(matches!(a.mode, Mode::List));
    }

    #[test]
    fn enter_quits_to_resume_and_q_just_quits() {
        let _g = testing::lock();
        let mut a = app();
        key(&mut a, KeyCode::Enter);
        assert!(a.quit && a.resume.as_ref().map(|s| s.id.as_str()) == Some(fixtures::DEPLOY));
        let mut a = app();
        key(&mut a, KeyCode::Char('q'));
        assert!(a.quit && a.resume.is_none());
    }

    #[test]
    fn resuming_runs_claude_in_the_session_folder() {
        let _g = testing::lock();
        let sb = testing::sandbox();
        let _ = std::fs::remove_file(&sb.claude_log);
        let s = sessions::find(&sessions::load(), fixtures::DEPLOY).unwrap();
        terminal::resume_here(&s).unwrap();
        let log = std::fs::read_to_string(&sb.claude_log).unwrap();
        let (args, cwd) = log.trim().split_once('|').unwrap();
        assert_eq!(args.trim(), format!("--resume {}", fixtures::DEPLOY));
        // Resolved: on macOS the temp folder is a symlink (/var -> /private/var).
        assert_eq!(std::fs::canonicalize(cwd.trim()).unwrap(), std::fs::canonicalize(&sb.fixture.alpha).unwrap());
    }
}
