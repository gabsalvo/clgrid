//! The event loop: grid view, attached view, and everything the keys do.
use crate::model::*;
use crate::profiles::{self, Profile};
use crate::session::{Launch, Session};
use crate::vtscan::InputScan;
use crate::{console, hook, ram, state, toast, ui};
use anyhow::{Context, Result, bail};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use crossterm::{cursor, execute, terminal};
use ratatui::{Terminal, backend::CrosstermBackend, layout::Rect};
use serde_json::{Value, json};
use std::io::stdout;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(400);
const RAM_EVERY: Duration = Duration::from_secs(4);
const DEFAULT_RAM_WARN_MB: u64 = 2048;

enum Phase {
    Running(Session),
    /// The old process is shutting down. If `restart`, the same slot starts again afterwards.
    Closing {
        done: Receiver<()>,
        restart: bool,
    },
    Dead(String),
}

struct Tile {
    phase: Phase,
    profile: Profile,
    cwd: PathBuf,
    state: SessionState,
    /// When a prompt that no hook reports was first seen on the session's screen.
    screen_wait_ms: Option<u64>,
    /// Last time the user pressed a key that could answer a prompt. 0 = not since the wait changed.
    answered_ms: u64,
    /// A conversation exists on disk, so it can be resumed.
    has_history: bool,
    session_id: Option<String>,
}

enum Ask {
    Restore(Vec<Saved>),
    Restart(usize),
    Close(usize),
    Quit,
}

struct SpawnForm {
    selected: usize,
    folder: String,
    editing_folder: bool,
    error: Option<String>,
}

enum Dialog {
    Ask { title: String, body: String, ask: Ask },
    Spawn(SpawnForm),
    Help,
}

struct Saved {
    slot: usize,
    profile: String,
    cwd: PathBuf,
    session_id: Option<String>,
}

#[derive(Default)]
struct RamShared {
    roots: Vec<u32>,
    report: Option<ram::RamReport>,
}

pub struct App {
    home: PathBuf,
    state_dir: PathBuf,
    settings: PathBuf,
    exe: PathBuf,
    profiles: Vec<Profile>,
    screen_prompts: Vec<Vec<String>>,
    tiles: [Option<Tile>; SLOTS],
    selected: usize,
    last_waiting: Option<usize>,
    dialog: Option<Dialog>,
    message: Option<(String, Instant)>,
    ram: Arc<Mutex<RamShared>>,
    ram_warn_mb: u64,
    size: (u16, u16),
    saved_layout: String,
    toasts: bool,
    quit: bool,
    /// Held for the life of the app so that a second clgrid cannot share the state folder.
    _instance: std::fs::File,
}

/// Plugins can hold a command in a pane of their own, and no hook fires for that. The optional
/// `screen-prompts.json` lists sets of phrases; a session waits when every phrase of a set is on screen.
fn load_screen_prompts(home: &Path) -> Result<Vec<Vec<String>>> {
    let Ok(text) = std::fs::read_to_string(home.join("screen-prompts.json")) else {
        return Ok(Vec::new());
    };
    let mut sets: Vec<Vec<String>> =
        serde_json::from_str(&text).context("screen-prompts.json must be a list of lists of phrases")?;
    for set in &mut sets {
        set.retain(|phrase| !phrase.trim().is_empty());
    }
    // An empty set would match every screen.
    sets.retain(|set| !set.is_empty());
    Ok(sets)
}

fn shows_prompt(sets: &[Vec<String>], screen: &str) -> bool {
    sets.iter().any(|set| set.iter().all(|phrase| screen.contains(phrase.as_str())))
}

impl Tile {
    fn display(&self) -> (Status, Option<WaitKind>, String, u64, bool) {
        let shown = display(&self.state, self.answered_ms);
        match self.screen_wait_ms {
            Some(since) if shown.0 != Status::Waiting => {
                (Status::Waiting, Some(WaitKind::Skill), shown.2, since, false)
            }
            _ => shown,
        }
    }
}

/// What a tile shows, given the hook state and when the user last pressed an answer key.
/// No hook fires at the moment a prompt is answered, only when the approved tool finishes.
fn display(s: &SessionState, answered_ms: u64) -> (Status, Option<WaitKind>, String, u64, bool) {
    let Some(oldest) = s.pending.iter().min_by_key(|p| p.since_ms) else {
        return (s.status, None, s.snippet.clone(), s.since_ms, false);
    };
    let newest = s.pending.iter().map(|p| p.since_ms).max().unwrap_or(0);
    let answered = answered_ms > newest;
    if answered && s.updated_ms > answered_ms {
        // Answered, and the session has moved on since: it was a denial, which has no event of its own.
        return (Status::Busy, None, s.snippet.clone(), answered_ms, false);
    }
    (Status::Waiting, Some(oldest.kind), oldest.summary.clone(), oldest.since_ms, answered)
}

fn data_home() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("CLGRID_HOME") {
        return Ok(dir.into());
    }
    let local = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is not set")?;
    Ok(Path::new(&local).join("clgrid"))
}

fn find_claude() -> Result<PathBuf> {
    if let Some(exe) = std::env::var_os("CLGRID_CLAUDE_EXE") {
        return Ok(exe.into());
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|d| d.join("claude.exe"))
        .find(|p| p.is_file())
        .context("claude.exe is not on PATH")
}

/// `profiles.json` in the data folder, if present, replaces what the PowerShell profile defines.
fn load_profiles(home: &Path) -> Result<Vec<Profile>> {
    let Ok(text) = std::fs::read_to_string(home.join("profiles.json")) else {
        // Without any `claude-<name>` command there is still plain `claude`.
        return Ok(profiles::discover().unwrap_or_else(|_| vec![Profile { name: "claude".into(), config_dir: None }]));
    };
    let list: Vec<Value> = serde_json::from_str(&text).context("profiles.json is not a JSON list")?;
    let found: Vec<Profile> = list
        .iter()
        .filter_map(|p| {
            Some(Profile { name: p["name"].as_str()?.into(), config_dir: p["config_dir"].as_str().map(PathBuf::from) })
        })
        .collect();
    if found.is_empty() {
        bail!("profiles.json has no entry with a name");
    }
    Ok(found)
}

fn folder_name(p: &Path) -> String {
    p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

impl App {
    pub fn new() -> Result<Self> {
        let home = data_home()?;
        let state_dir = home.join("state");
        std::fs::create_dir_all(&state_dir)?;
        let instance = std::fs::File::create(home.join("clgrid.lock"))?;
        if instance.try_lock().is_err() {
            bail!("clgrid is already running");
        }
        // Only this app writes here, and no other instance is running, so these are leftovers.
        for f in std::fs::read_dir(&state_dir)?.flatten() {
            let _ = std::fs::remove_file(f.path());
        }
        let settings = home.join("hooks.json");
        std::fs::write(&settings, serde_json::to_string_pretty(&hook::settings_json(&std::env::current_exe()?))?)?;
        let profiles = load_profiles(&home)?;
        let screen_prompts = load_screen_prompts(&home)?;

        let ram = Arc::new(Mutex::new(RamShared::default()));
        let shared = ram.clone();
        std::thread::Builder::new().name("ram".into()).spawn(move || {
            let mut sampler = ram::Sampler::new();
            loop {
                let roots = shared.lock().map(|s| s.roots.clone()).unwrap_or_default();
                let report = sampler.sample(&roots);
                if let Ok(mut s) = shared.lock() {
                    s.report = Some(report);
                }
                std::thread::sleep(RAM_EVERY);
            }
        })?;

        let mut app = Self {
            exe: find_claude()?,
            state_dir,
            settings,
            profiles,
            screen_prompts,
            tiles: Default::default(),
            selected: 0,
            last_waiting: None,
            dialog: None,
            message: None,
            ram,
            ram_warn_mb: std::env::var("CLGRID_RAM_WARN_MB")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_RAM_WARN_MB),
            size: terminal::size()?,
            saved_layout: String::new(),
            toasts: std::env::var_os("CLGRID_NO_TOAST").is_none(),
            quit: false,
            _instance: instance,
            home,
        };
        let saved = app.load_layout();
        if !saved.is_empty() {
            app.dialog = Some(Dialog::Ask {
                title: "Resume last sessions?".into(),
                body: saved
                    .iter()
                    .map(|s| format!("[{}] {} · {}", SLOT_KEYS[s.slot], s.profile, folder_name(&s.cwd)))
                    .collect::<Vec<_>>()
                    .join("\n"),
                ask: Ask::Restore(saved),
            });
        }
        Ok(app)
    }

    pub fn run(&mut self) -> Result<()> {
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = restore_terminal();
            hook(info);
        }));
        enter_grid()?;
        let result = self.grid_loop();
        let _ = restore_terminal();
        self.close_all();
        result
    }

    fn grid_loop(&mut self) -> Result<()> {
        let mut term = Terminal::new(CrosstermBackend::new(stdout()))?;
        let mut next_poll = Instant::now();
        while !self.quit {
            if Instant::now() >= next_poll {
                self.poll(None);
                next_poll = Instant::now() + POLL;
            }
            let view = self.view();
            term.draw(|f| ui::draw(f, &view))?;
            if !event::poll(next_poll.saturating_duration_since(Instant::now()))? {
                continue;
            }
            let attach = match event::read()? {
                Event::Key(k) if k.kind != KeyEventKind::Release => self.key(k),
                Event::Mouse(m) if m.kind == MouseEventKind::Down(MouseButton::Left) && self.dialog.is_none() => {
                    let area = Rect::new(0, 0, self.size.0, self.size.1);
                    ui::hit_test(area, m.column, m.row).and_then(|slot| self.open(slot))
                }
                Event::Paste(text) => {
                    self.paste(&text);
                    None
                }
                _ => None,
            };
            if let Some(slot) = attach {
                self.attached(slot)?;
                term.clear()?;
                next_poll = Instant::now();
            }
        }
        Ok(())
    }

    /// Full-screen view of one session, until Ctrl+Q, F12 or the end of the session.
    fn attached(&mut self, slot: usize) -> Result<()> {
        self.selected = slot;
        execute!(stdout(), event::DisableMouseCapture, event::DisableBracketedPaste, cursor::Show)?;
        let mut input = console::RawInput::new()?;
        console::enable_vt_output();
        let mut scan = InputScan::default();
        if let Some(s) = self.session(slot) {
            s.attach();
        }
        let mut next_poll = Instant::now() + POLL;
        let result = loop {
            // A held Esc is only waiting for the rest of its key, so do not make the user wait for it.
            let bytes = match input.read(if scan.is_holding() { 15 } else { 50 }) {
                Ok(b) => b,
                Err(e) => break Err(e.into()),
            };
            let typed = if bytes.is_empty() { scan.flush() } else { scan.feed(&bytes) };
            if typed.answer_key
                && let Some(t) = &mut self.tiles[slot]
            {
                t.answered_ms = now_ms();
            }
            let Some(s) = self.session(slot) else { break Ok(()) };
            s.write(&typed.forward);
            if typed.redraw {
                s.redraw();
            }
            if typed.detach {
                break Ok(());
            }
            if Instant::now() >= next_poll {
                self.poll(Some(slot));
                next_poll = Instant::now() + POLL;
            }
        };
        if let Some(s) = self.session(slot) {
            s.detach();
        }
        drop(input);
        enter_grid()?;
        result
    }

    fn session(&self, slot: usize) -> Option<&Session> {
        match &self.tiles[slot].as_ref()?.phase {
            Phase::Running(s) => Some(s),
            _ => None,
        }
    }

    /// Regular upkeep: terminal size, hook state, ended processes, alerts, saved layout.
    fn poll(&mut self, attached: Option<usize>) {
        if let Ok(size) = terminal::size()
            && size != self.size
            && size.0 > 0
            && size.1 > 0
        {
            self.size = size;
            for slot in 0..SLOTS {
                if let Some(s) = self.session(slot) {
                    s.resize(size);
                }
            }
        }
        for slot in 0..SLOTS {
            self.poll_tile(slot, attached == Some(slot));
        }
        if let Ok(mut r) = self.ram.lock() {
            r.roots = (0..SLOTS).filter_map(|i| self.session(i).map(|s| s.pid)).collect();
        }
        if self.message.as_ref().is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(6)) {
            self.message = None;
        }
        self.save_layout();
    }

    fn poll_tile(&mut self, slot: usize, attached: bool) {
        let Some(tile) = &mut self.tiles[slot] else { return };
        match &mut tile.phase {
            Phase::Dead(_) => {}
            Phase::Closing { done, restart } => {
                if matches!(done.try_recv(), Err(TryRecvError::Empty)) {
                    return;
                }
                if !*restart {
                    self.tiles[slot] = None;
                    return;
                }
                let (profile, cwd) = (tile.profile.clone(), tile.cwd.clone());
                let resume = tile.session_id.clone().filter(|_| tile.has_history);
                if let Err(e) = self.start(slot, profile, cwd, resume)
                    && let Some(tile) = &mut self.tiles[slot]
                {
                    tile.phase = Phase::Dead(format!("{e:#}"));
                }
            }
            Phase::Running(session) => {
                let was = tile.state.status == Status::Waiting || tile.screen_wait_ms.is_some();
                if let Some(new) = state::read(&self.state_dir, &session.launch_id) {
                    let resolved = tile.state.pending.iter().any(|p| !new.pending.iter().any(|q| q.key == p.key));
                    if resolved {
                        // One of several prompts went away. The answer key was for that one.
                        tile.answered_ms = 0;
                    }
                    if new.session_id.is_some() && new.session_id != tile.session_id {
                        // First start, /clear or /resume: this is another conversation.
                        tile.session_id = new.session_id.clone();
                        tile.has_history = false;
                    }
                    // Not judged by status: a short turn can start and end between two polls.
                    tile.has_history |= !new.snippet.is_empty();
                    tile.state = new;
                }
                let on_screen = tile.state.status == Status::Busy
                    && !self.screen_prompts.is_empty()
                    && shows_prompt(&self.screen_prompts, &session.text());
                tile.screen_wait_ms = on_screen.then(|| tile.screen_wait_ms.unwrap_or_else(now_ms));
                let now = tile.state.status == Status::Waiting || tile.screen_wait_ms.is_some();
                if now && !was && !attached && self.toasts {
                    let who = format!("[{}] {} · {}", SLOT_KEYS[slot], tile.profile.name, folder_name(&tile.cwd));
                    toast::show(format!("{who} is waiting"), display(&tile.state, tile.answered_ms).2);
                }
                if let Some(code) = session.exit_code() {
                    let quickly = session.started.elapsed() < Duration::from_secs(5);
                    state::remove(&self.state_dir, &session.launch_id);
                    if code == 0 && !quickly {
                        self.tiles[slot] = None;
                    } else if quickly && tile.has_history {
                        tile.has_history = false;
                        tile.phase = Phase::Dead(format!(
                            "could not resume (code {code}). r starts a new chat; the old one is still under /resume"
                        ));
                    } else {
                        tile.phase = Phase::Dead(format!("ended with code {code}. r starts it again, x clears it"));
                    }
                }
            }
        }
    }

    fn start(&mut self, slot: usize, profile: Profile, cwd: PathBuf, resume: Option<String>) -> Result<()> {
        let launch_id = format!("{:x}-{:x}-{slot}", now_ms(), std::process::id());
        let session = Session::spawn(Launch {
            exe: &self.exe,
            settings: &self.settings,
            state_dir: &self.state_dir,
            launch_id,
            profile: profile.clone(),
            cwd: cwd.clone(),
            resume: resume.as_deref(),
            size: self.size,
        })?;
        self.tiles[slot] = Some(Tile {
            phase: Phase::Running(session),
            profile,
            cwd,
            state: SessionState { since_ms: now_ms(), ..Default::default() },
            screen_wait_ms: None,
            answered_ms: 0,
            has_history: resume.is_some(),
            session_id: resume,
        });
        Ok(())
    }

    fn stop(&mut self, slot: usize, restart: bool) {
        let Some(tile) = &mut self.tiles[slot] else { return };
        let (tx, done) = channel();
        match std::mem::replace(&mut tile.phase, Phase::Closing { done, restart }) {
            Phase::Running(s) => {
                let dir = self.state_dir.clone();
                std::thread::spawn(move || {
                    let id = s.launch_id.clone();
                    s.close();
                    state::remove(&dir, &id);
                    let _ = tx.send(());
                });
            }
            // Dropping tx makes the next poll act at once.
            Phase::Dead(_) => {}
            closing @ Phase::Closing { .. } => tile.phase = closing,
        }
    }

    fn close_all(&mut self) {
        let open: Vec<_> = self
            .tiles
            .iter_mut()
            .filter_map(Option::take)
            .filter_map(|t| match t.phase {
                Phase::Running(s) => Some(std::thread::spawn(move || s.close())),
                _ => None,
            })
            .collect();
        if !open.is_empty() {
            println!("Closing {} session(s)...", open.len());
        }
        for t in open {
            let _ = t.join();
        }
    }

    fn say(&mut self, text: impl Into<String>) {
        self.message = Some((text.into(), Instant::now()));
    }

    fn status(&self, slot: usize) -> Option<Status> {
        self.tiles[slot].as_ref().map(|t| match &t.phase {
            Phase::Dead(_) => Status::Error,
            _ => t.display().0,
        })
    }

    /// Returns the slot if it can be attached; otherwise says why not or offers a new session.
    fn open(&mut self, slot: usize) -> Option<usize> {
        self.selected = slot;
        if self.session(slot).is_some() {
            return Some(slot);
        }
        match self.tiles[slot] {
            None => self.open_spawn(),
            Some(_) => self.say("This session is not running. r starts it again, x clears it"),
        }
        None
    }

    fn next_waiting(&mut self) -> Option<usize> {
        let mut waiting: Vec<_> = (0..SLOTS)
            .filter_map(|i| {
                self.session(i)?;
                let t = self.tiles[i].as_ref()?;
                let (status, _, _, since, answered) = t.display();
                (status == Status::Waiting).then_some((answered, since, i))
            })
            .collect();
        waiting.sort();
        let after = waiting.iter().position(|w| Some(w.2) == self.last_waiting).map_or(0, |p| p + 1);
        let next = waiting.get(after).or(waiting.first()).map(|w| w.2);
        self.last_waiting = next;
        if next.is_none() {
            self.say("Nothing is waiting");
        }
        next
    }

    fn open_spawn(&mut self) {
        if self.tiles[self.selected].is_some() {
            match self.tiles.iter().position(Option::is_none) {
                Some(free) => self.selected = free,
                None => return self.say("All 12 slots are in use"),
            }
        }
        let last = self.tiles.iter().flatten().last();
        let folder = last.map(|t| t.cwd.clone()).or_else(|| std::env::current_dir().ok()).unwrap_or_default();
        self.dialog = Some(Dialog::Spawn(SpawnForm {
            selected: 0,
            folder: folder.display().to_string(),
            editing_folder: false,
            error: None,
        }));
    }

    fn ask(&mut self, title: &str, body: String, ask: Ask) {
        self.dialog = Some(Dialog::Ask { title: title.into(), body, ask });
    }

    /// Handles a key in the grid. Returns a slot to attach to.
    fn key(&mut self, k: KeyEvent) -> Option<usize> {
        if self.dialog.is_some() {
            self.dialog_key(k);
            return None;
        }
        if k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return None;
        }
        let cols = usize::from(ui::layout(Rect::new(0, 0, self.size.0, self.size.1)).cols.max(1));
        match k.code {
            KeyCode::Left => self.selected = self.selected.saturating_sub(1),
            KeyCode::Right => self.selected = (self.selected + 1).min(SLOTS - 1),
            KeyCode::Up if self.selected >= cols => self.selected -= cols,
            KeyCode::Down if self.selected + cols < SLOTS => self.selected += cols,
            KeyCode::Enter => return self.open(self.selected),
            KeyCode::Char(c) => {
                if let Some(slot) = SLOT_KEYS.iter().position(|s| *s == c) {
                    return self.open(slot);
                }
                match c {
                    'w' => return self.next_waiting(),
                    'n' => self.open_spawn(),
                    'r' | 'R' => self.ask_restart(c == 'R'),
                    'x' => self.ask_close(),
                    'q' => self.ask_quit(),
                    '?' => self.dialog = Some(Dialog::Help),
                    'c' => self.say("The Control Panel is not built yet"),
                    _ => {}
                }
            }
            _ => {}
        }
        None
    }

    fn label(&self, slot: usize) -> String {
        self.tiles[slot]
            .as_ref()
            .map_or(String::new(), |t| format!("[{}] {} · {}", SLOT_KEYS[slot], t.profile.name, folder_name(&t.cwd)))
    }

    fn ask_restart(&mut self, forced: bool) {
        let slot = self.selected;
        let label = self.label(slot);
        match self.status(slot) {
            None => self.say("This slot is empty"),
            Some(Status::Idle | Status::Error) => self.ask(
                "Restart session?",
                format!(
                    "{label}\nIt reopens the same conversation with fresh memory. Unsent text in its prompt is lost."
                ),
                Ask::Restart(slot),
            ),
            Some(_) if forced => self.ask(
                "Restart a session that is working?",
                format!("{label}\nWhatever it is doing right now stops."),
                Ask::Restart(slot),
            ),
            Some(_) => self.say("Only an idle session can be restarted. Shift+R overrides"),
        }
    }

    fn ask_close(&mut self) {
        let slot = self.selected;
        match self.tiles[slot].as_ref().map(|t| &t.phase) {
            None => self.say("This slot is empty"),
            Some(Phase::Dead(_)) => self.tiles[slot] = None,
            Some(_) => self.ask(
                "Close session?",
                format!("{}\nThe conversation stays on disk and can be resumed with /resume.", self.label(slot)),
                Ask::Close(slot),
            ),
        }
    }

    fn ask_quit(&mut self) {
        let busy = (0..SLOTS).filter(|i| matches!(self.status(*i), Some(Status::Busy | Status::Waiting))).count();
        let open = self.tiles.iter().flatten().count();
        if open == 0 {
            self.quit = true;
            return;
        }
        let mut body = format!("This ends {open} session(s). clgrid offers to resume them next time.");
        if busy > 0 {
            body += &format!("\n{busy} of them still working or waiting for you.");
        }
        self.ask("Quit clgrid?", body, Ask::Quit);
    }

    fn dialog_key(&mut self, k: KeyEvent) {
        match self.dialog.take() {
            Some(Dialog::Ask { title, body, ask }) => match (k.code, ask) {
                (KeyCode::Char('y' | 'Y'), ask) => self.confirmed(ask),
                (KeyCode::Char('n' | 'N') | KeyCode::Esc, _) => {}
                (_, ask) => self.dialog = Some(Dialog::Ask { title, body, ask }),
            },
            Some(Dialog::Spawn(form)) => self.spawn_key(form, k),
            Some(Dialog::Help) | None => {}
        }
    }

    fn confirmed(&mut self, ask: Ask) {
        match ask {
            Ask::Restart(slot) => self.stop(slot, true),
            Ask::Close(slot) => self.stop(slot, false),
            Ask::Quit => {
                self.save_layout();
                self.quit = true;
            }
            Ask::Restore(saved) => {
                for s in saved {
                    let Some(profile) = self.profiles.iter().find(|p| p.name == s.profile).cloned() else {
                        self.say(format!("{} no longer exists, so its session was not reopened", s.profile));
                        continue;
                    };
                    if let Err(e) = self.start(s.slot, profile, s.cwd, s.session_id) {
                        self.say(format!("{e:#}"));
                    }
                }
            }
        }
    }

    fn spawn_key(&mut self, mut form: SpawnForm, k: KeyEvent) {
        match k.code {
            KeyCode::Esc => return,
            KeyCode::Tab | KeyCode::BackTab => form.editing_folder = !form.editing_folder,
            KeyCode::Up if !form.editing_folder => form.selected = form.selected.saturating_sub(1),
            KeyCode::Down if !form.editing_folder => {
                form.selected = (form.selected + 1).min(self.profiles.len().saturating_sub(1))
            }
            KeyCode::Backspace if form.editing_folder => {
                form.folder.pop();
            }
            KeyCode::Char('u') if form.editing_folder && k.modifiers.contains(KeyModifiers::CONTROL) => {
                form.folder.clear()
            }
            KeyCode::Char(c) if form.editing_folder => form.folder.push(c),
            KeyCode::Enter => {
                let cwd = PathBuf::from(form.folder.trim().trim_matches('"'));
                let result = if !cwd.is_absolute() || !cwd.is_dir() {
                    Err(anyhow::anyhow!("That folder does not exist"))
                } else {
                    self.start(self.selected, self.profiles[form.selected].clone(), cwd, None)
                };
                match result {
                    Ok(()) => return,
                    Err(e) => form.error = Some(format!("{e:#}")),
                }
            }
            _ => {}
        }
        self.dialog = Some(Dialog::Spawn(form));
    }

    fn paste(&mut self, text: &str) {
        if let Some(Dialog::Spawn(form)) = &mut self.dialog {
            form.folder = text.lines().next().unwrap_or("").trim().trim_matches('"').into();
            form.editing_folder = true;
        }
    }

    fn view(&self) -> GridView {
        let ram = self.ram.lock().ok();
        let report = ram.as_ref().and_then(|r| r.report.as_ref());
        let tiles = std::array::from_fn(|slot| {
            let t = self.tiles[slot].as_ref()?;
            let (mut status, mut wait, mut snippet, since_ms, maybe_answered) = t.display();
            match &t.phase {
                Phase::Running(_) => {}
                Phase::Closing { restart, .. } => {
                    (status, wait) = (Status::Starting, None);
                    snippet = if *restart { "restarting" } else { "closing" }.into();
                }
                Phase::Dead(why) => (status, wait, snippet) = (Status::Error, None, why.clone()),
            }
            let ram_mb = self.session(slot).and_then(|s| report?.per_root_mb.get(&s.pid).copied());
            Some(TileView {
                slot,
                profile: t.profile.name.clone(),
                folder: folder_name(&t.cwd),
                status,
                wait,
                snippet,
                since_ms,
                ram_mb,
                ram_warn: ram_mb.is_some_and(|mb| mb >= self.ram_warn_mb),
                reload: false,
                maybe_answered: maybe_answered && status == Status::Waiting,
            })
        });
        GridView {
            tiles,
            selected: self.selected,
            total_ram_mb: report.map(|r| r.total_mb),
            now_ms: now_ms(),
            message: self.message.as_ref().map(|(m, _)| m.clone()),
            modal: self.dialog.as_ref().map(|d| match d {
                Dialog::Help => Modal::Help,
                Dialog::Ask { title, body, .. } => Modal::Confirm { title: title.clone(), body: body.clone() },
                Dialog::Spawn(f) => Modal::Spawn {
                    profiles: self.profiles.iter().map(|p| p.name.clone()).collect(),
                    selected: f.selected,
                    folder: f.folder.clone(),
                    editing_folder: f.editing_folder,
                    error: f.error.clone(),
                },
            }),
        }
    }

    /// Remembers which sessions are open, so that the next start can offer to resume them.
    fn save_layout(&mut self) {
        // Until the user answers, the previous layout is still the only copy.
        if matches!(&self.dialog, Some(Dialog::Ask { ask: Ask::Restore(_), .. })) {
            return;
        }
        let list: Vec<Value> = self
            .tiles
            .iter()
            .enumerate()
            .filter_map(|(slot, t)| {
                let t = t.as_ref()?;
                if matches!(t.phase, Phase::Closing { restart: false, .. }) {
                    return None;
                }
                let id = t.session_id.as_ref().filter(|_| t.has_history);
                Some(json!({"slot": slot, "profile": t.profile.name, "cwd": t.cwd, "session_id": id}))
            })
            .collect();
        let text = Value::from(list).to_string();
        if text != self.saved_layout {
            let tmp = self.home.join("last.json.tmp");
            if std::fs::write(&tmp, &text).and_then(|_| std::fs::rename(&tmp, self.home.join("last.json"))).is_ok() {
                self.saved_layout = text;
            }
        }
    }

    fn load_layout(&self) -> Vec<Saved> {
        let text = std::fs::read_to_string(self.home.join("last.json")).unwrap_or_default();
        let list: Vec<Value> = serde_json::from_str(&text).unwrap_or_default();
        list.iter()
            .filter_map(|v| {
                Some(Saved {
                    slot: v["slot"].as_u64().map(|n| n as usize).filter(|n| *n < SLOTS)?,
                    profile: v["profile"].as_str()?.into(),
                    cwd: v["cwd"].as_str()?.into(),
                    session_id: v["session_id"].as_str().map(Into::into),
                })
            })
            .collect()
    }
}

fn enter_grid() -> Result<()> {
    terminal::enable_raw_mode()?;
    execute!(
        stdout(),
        terminal::EnterAlternateScreen,
        event::EnableMouseCapture,
        event::EnableBracketedPaste,
        cursor::Hide
    )?;
    Ok(())
}

fn restore_terminal() -> Result<()> {
    execute!(
        stdout(),
        event::DisableBracketedPaste,
        event::DisableMouseCapture,
        terminal::LeaveAlternateScreen,
        cursor::Show
    )?;
    terminal::disable_raw_mode()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(key: &str, since_ms: u64) -> Pending {
        Pending { key: key.into(), agent_id: None, kind: WaitKind::Permission, summary: key.into(), since_ms }
    }

    #[test]
    fn a_wait_stays_visible_until_something_proves_it_was_answered() {
        let mut s = SessionState { status: Status::Waiting, updated_ms: 100, ..Default::default() };
        s.pending = vec![wait("a", 100)];
        assert_eq!(display(&s, 0), (Status::Waiting, Some(WaitKind::Permission), "a".into(), 100, false));
        // Enter pressed, no event yet: still shown, flagged.
        assert!(matches!(display(&s, 150), (Status::Waiting, .., true)));
        // A later event with the wait still listed means it was denied.
        s.updated_ms = 200;
        assert_eq!(display(&s, 150).0, Status::Busy);
        // A key pressed before the wait began says nothing about it.
        assert!(matches!(display(&s, 50), (Status::Waiting, .., false)));
    }

    #[test]
    fn the_oldest_of_several_waits_is_shown_and_a_newer_one_is_not_hidden() {
        let s = SessionState {
            status: Status::Waiting,
            updated_ms: 300,
            pending: vec![wait("new", 300), wait("old", 100)],
            ..Default::default()
        };
        let (status, _, snippet, since, answered) = display(&s, 200);
        assert_eq!((status, snippet.as_str(), since, answered), (Status::Waiting, "old", 100, false));
    }

    #[test]
    fn screen_prompts_need_every_phrase_and_ignore_empty_sets() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_screen_prompts(dir.path()).unwrap().is_empty());
        let file = dir.path().join("screen-prompts.json");
        std::fs::write(&file, r#"[["Guard", "waiting"], [], ["", " "]]"#).unwrap();
        let sets = load_screen_prompts(dir.path()).unwrap();
        assert!(shows_prompt(&sets, "Guard: waiting on you"));
        assert!(!shows_prompt(&sets, "Guard: done") && !shows_prompt(&sets, ""));
        std::fs::write(&file, "{}").unwrap();
        assert!(load_screen_prompts(dir.path()).is_err());
    }
}
