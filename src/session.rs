//! One Claude Code process inside a pseudo-terminal.
use crate::console::{self, Utf8Out};
use crate::model::{ENV_LAUNCH_ID, ENV_STATE_DIR};
use crate::profiles::Profile;
use crate::vtscan::OutputScan;
use anyhow::{Context, Result};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Set by a Claude Code session for its own children. A session started from here must not inherit them.
const PARENT_SESSION_ENV: [&str; 16] = [
    "AI_AGENT",
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
    "TRACEPARENT",
    "CLAUDE_CONFIG_DIR",
];

struct Screen {
    parser: vt100::Parser,
    scan: OutputScan,
    out: Utf8Out,
    attached: bool,
}

type Writer = Arc<Mutex<Box<dyn Write + Send>>>;

pub struct Session {
    pub launch_id: String,
    pub pid: u32,
    pub started: Instant,
    screen: Arc<Mutex<Screen>>,
    writer: Writer,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
}

pub struct Launch<'a> {
    pub exe: &'a Path,
    pub settings: &'a Path,
    pub state_dir: &'a Path,
    pub launch_id: String,
    pub profile: Profile,
    pub cwd: PathBuf,
    pub resume: Option<&'a str>,
    /// Columns, rows.
    pub size: (u16, u16),
}

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn cells(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN)
}

fn pty_size((cols, rows): (u16, u16)) -> PtySize {
    PtySize { rows: rows.max(2), cols: cols.max(2), pixel_width: 0, pixel_height: 0 }
}

impl Session {
    pub fn spawn(l: Launch) -> Result<Self> {
        let mut cmd = CommandBuilder::new(l.exe);
        cmd.arg("--settings");
        cmd.arg(l.settings);
        cmd.args(["--teammate-mode", "in-process"]);
        if let Some(id) = l.resume {
            cmd.args(["--resume", id]);
        }
        cmd.cwd(&l.cwd);
        for name in PARENT_SESSION_ENV {
            cmd.env_remove(name);
        }
        if let Some(dir) = &l.profile.config_dir {
            cmd.env("CLAUDE_CONFIG_DIR", dir);
        }
        cmd.env("CLAUDE_CODE_NO_FLICKER", "1");
        cmd.env(ENV_LAUNCH_ID, &l.launch_id);
        cmd.env(ENV_STATE_DIR, l.state_dir);

        let size = pty_size(l.size);
        let pair = native_pty_system().openpty(size).context("could not open a pseudo-terminal")?;
        let child = pair.slave.spawn_command(cmd).with_context(|| format!("could not start {}", l.exe.display()))?;
        drop(pair.slave);
        let pid = child.process_id().context("the session has no process id")?;
        let mut reader = pair.master.try_clone_reader()?;
        let writer: Writer = Arc::new(Mutex::new(pair.master.take_writer()?));
        let screen = Arc::new(Mutex::new(Screen {
            parser: vt100::Parser::new(cells(size.rows), cells(size.cols), 0),
            scan: OutputScan::default(),
            out: Utf8Out::default(),
            attached: false,
        }));

        let (s, w) = (screen.clone(), writer.clone());
        std::thread::Builder::new().name("pty-reader".into()).stack_size(256 * 1024).spawn(move || {
            let mut buf = vec![0; 16 * 1024];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut s = lock(&s);
                s.parser.process(&buf[..n]);
                s.scan.feed(&buf[..n]);
                let queries = s.scan.take_cursor_queries();
                if s.attached {
                    // The real terminal sees the query and answers it itself.
                    s.out.write(&buf[..n]);
                } else if queries > 0 {
                    // Windows waits for this answer before it shows any output.
                    let (row, col) = s.parser.screen().cursor_position();
                    drop(s);
                    let reply = format!("\x1b[{};{}R", row + 1, col + 1).repeat(queries as usize);
                    let mut w = lock(&w);
                    let _ = w.write_all(reply.as_bytes()).and_then(|_| w.flush());
                }
            }
        })?;

        Ok(Self { launch_id: l.launch_id, pid, started: Instant::now(), screen, writer, master: pair.master, child })
    }

    /// Paints the session's current screen and starts passing its output through. Both happen under
    /// one lock, so no output can fall between them.
    pub fn attach(&self) {
        let mut s = lock(&self.screen);
        console::write_all(&Self::repaint(&s));
        s.attached = true;
    }

    fn repaint(s: &Screen) -> String {
        format!("\x1b[0m\x1b[2J\x1b[H{}{}", s.parser.screen().state_formatted(), s.scan.restore())
    }

    /// The visible text, for prompts that no hook reports.
    pub fn text(&self) -> String {
        lock(&self.screen).parser.screen().contents()
    }

    pub fn redraw(&self) {
        console::write_all(&Self::repaint(&lock(&self.screen)));
    }

    pub fn detach(&self) {
        let mut s = lock(&self.screen);
        s.attached = false;
        s.out = Utf8Out::default();
        console::write_all(&s.scan.reset());
    }

    pub fn write(&self, bytes: &[u8]) {
        if !bytes.is_empty() {
            let mut w = lock(&self.writer);
            let _ = w.write_all(bytes).and_then(|_| w.flush());
        }
    }

    pub fn resize(&self, size: (u16, u16)) {
        let size = pty_size(size);
        lock(&self.screen).parser.set_size(cells(size.rows), cells(size.cols));
        let _ = self.master.resize(size);
    }

    /// The exit code, once the process has ended.
    pub fn exit_code(&mut self) -> Option<u32> {
        self.child.try_wait().ok().flatten().map(|s| s.exit_code())
    }

    /// Closes the terminal, which Claude Code sees as its window closing, and kills the process only
    /// if it is still there after five seconds. Blocks.
    pub fn close(self) {
        let Session { master, mut child, writer, .. } = self;
        // Closing can wait on the reader thread, which is still draining output.
        let closer = std::thread::spawn(move || {
            drop(writer);
            drop(master);
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if !matches!(child.try_wait(), Ok(None)) {
                let _ = closer.join();
                return;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}
