//! Runs the real binary in a pseudo-terminal, with `fake_claude` standing in for Claude Code.
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Term {
    screen: Arc<Mutex<vt100::Parser>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    master: Box<dyn portable_pty::MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
}

impl Term {
    fn start(home: &Path, cols: u16, rows: u16) -> Self {
        let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_clgrid"));
        // An example rather than a binary, so that `cargo install` does not install it.
        let fake = Path::new(env!("CARGO_BIN_EXE_clgrid")).with_file_name("examples").join("fake_claude.exe");
        assert!(fake.is_file(), "run `cargo build --examples` first");
        cmd.env("CLGRID_CLAUDE_EXE", fake);
        cmd.cwd(home);
        Self::launch(cmd, home, cols, rows)
    }

    fn launch(mut cmd: CommandBuilder, home: &Path, cols: u16, rows: u16) -> Self {
        cmd.env("CLGRID_HOME", home);
        cmd.env("CLGRID_NO_TOAST", "1");
        let pair = native_pty_system().openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
        let child = pair.slave.spawn_command(cmd).unwrap();
        let mut reader = pair.master.try_clone_reader().unwrap();
        let writer = Arc::new(Mutex::new(pair.master.take_writer().unwrap()));
        let n = |v| NonZeroU16::new(v).unwrap();
        let screen = Arc::new(Mutex::new(vt100::Parser::new(n(rows), n(cols), 0)));
        let (s, w) = (screen.clone(), writer.clone());
        std::thread::spawn(move || {
            let mut buf = [0; 8192];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                s.lock().unwrap().process(&buf[..n]);
                if buf[..n].windows(4).any(|b| b == b"\x1b[6n") {
                    let _ = w.lock().unwrap().write_all(b"\x1b[1;1R");
                }
            }
        });
        Self { screen, writer, master: pair.master, child }
    }

    fn text(&self) -> String {
        self.screen.lock().unwrap().screen().contents()
    }

    fn send(&self, keys: &str) {
        let mut w = self.writer.lock().unwrap();
        w.write_all(keys.as_bytes()).unwrap();
        w.flush().unwrap();
    }

    #[track_caller]
    fn expect(&self, what: &str) {
        self.wait_until(what, |t| t.contains(what));
    }

    #[track_caller]
    fn wait_until(&self, what: &str, f: impl Fn(&str) -> bool) {
        let end = Instant::now() + Duration::from_secs(15);
        while Instant::now() < end {
            if f(&self.text()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("never saw {what:?}. Screen:\n{}", self.text());
    }

    /// Starts a session with the given profile (0-based) in the next free slot.
    fn spawn(&self, profile: usize) {
        self.send("n");
        self.expect("Tab switch");
        for _ in 0..profile {
            self.send("\x1b[B");
        }
        std::thread::sleep(Duration::from_millis(100));
        self.send("\r");
        self.wait_until("dialog closed", |t| !t.contains("Tab switch"));
    }

    fn quit(mut self) {
        self.send("q");
        self.expect("Quit clgrid?");
        self.send("y");
        let end = Instant::now() + Duration::from_secs(12);
        while Instant::now() < end {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        panic!("clgrid did not quit. Screen:\n{}", self.text());
    }
}

const F12: &str = "\x1b[24~";
const CTRL_Q: &str = "\x11";

fn home() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let profiles = serde_json::json!([
        {"name": "claude-one", "config_dir": dir.path().join("cfg-one")},
        {"name": "claude-two", "config_dir": dir.path().join("cfg-two")},
    ]);
    std::fs::write(dir.path().join("profiles.json"), profiles.to_string()).unwrap();
    let prompts = r#"[["Deploy Guard", "waiting on your answer"]]"#;
    std::fs::write(dir.path().join("screen-prompts.json"), prompts).unwrap();
    dir
}

#[test]
fn two_sessions_attach_wait_answer_and_detach() {
    let dir = home();
    let t = Term::start(dir.path(), 130, 40);
    t.expect("n: new session");
    t.spawn(0);
    t.expect("claude-one");
    t.spawn(1);
    t.expect("claude-two");
    t.wait_until("both idle", |s| s.matches("IDLE").count() >= 2);

    // Slot 2 runs with its own config folder, and text reaches it unchanged.
    t.send("2");
    t.expect("cfg-two");
    t.send("caffè 漢\r");
    t.expect("got: caffè 漢");
    t.send(CTRL_Q);
    t.expect("[1] claude-one");
    assert!(!t.text().contains("got:"), "session text left on the grid:\n{}", t.text());

    // A permission prompt shows as waiting, `w` jumps to it, and nothing answers it by itself.
    t.send("2");
    t.expect("got: caffè 漢");
    t.send("ask permission\r");
    t.expect("Allow? y/n");
    t.send(F12);
    t.expect("WAIT: PERMISSION");
    std::thread::sleep(Duration::from_secs(1));
    assert!(t.text().contains("WAIT: PERMISSION"));
    t.send("w");
    t.expect("Allow? y/n");
    t.send("y\r");
    t.expect("allowed");
    t.send(CTRL_Q);
    t.wait_until("wait cleared", |s| s.contains("[2]") && !s.contains("WAIT:"));

    // A multi-select question.
    t.send("1");
    t.expect("cfg-one");
    t.send("ask question\r");
    t.expect("Pick some");
    t.send(F12);
    t.expect("WAIT: QUESTION");
    t.send("w");
    t.expect("Pick some");
    t.send("1,3\r");
    t.expect("picked 1,3");
    t.send(CTRL_Q);
    t.wait_until("wait cleared", |s| s.contains("[1]") && !s.contains("WAIT:"));

    // A plugin's own prompt, which no hook reports. It is found through screen-prompts.json.
    t.send("1");
    t.expect("picked 1,3");
    t.send("ask plugin\r");
    t.expect("waiting on your answer");
    t.send(F12);
    t.expect("WAIT: SKILL");
    t.expect("git push --force");
    t.send("w");
    t.expect("waiting on your answer");
    t.send("\r");
    t.expect("ran it");
    t.send(CTRL_Q);
    t.wait_until("wait cleared", |s| s.contains("[1]") && !s.contains("WAIT:"));
    t.quit();
}

#[test]
fn restart_and_relaunch_resume_the_exact_session() {
    let dir = home();
    let t = Term::start(dir.path(), 130, 40);
    t.expect("n: new session");
    t.spawn(1);
    t.expect("IDLE");
    t.send("1");
    t.expect("session fresh");
    t.send("hello\r");
    t.expect("got: hello");
    let id = t.text().lines().find_map(|l| l.trim().strip_prefix("id ").map(str::to_owned)).expect("an id on screen");
    t.send(F12);
    t.expect("IDLE");
    t.send("r");
    t.expect("Restart session?");
    t.send("y");
    t.wait_until("restarted", |s| s.contains("IDLE") && !s.contains("Restart session?"));
    std::thread::sleep(Duration::from_millis(1500));
    t.expect("IDLE");
    t.send("1");
    t.expect(&format!("session resumed {id}"));
    t.expect("cfg-two");
    t.send(CTRL_Q);
    t.expect("claude-two");
    t.quit();

    let t = Term::start(dir.path(), 130, 40);
    t.expect("Resume last sessions?");
    t.send("y");
    t.expect("IDLE");
    t.send("1");
    t.expect(&format!("session resumed {id}"));
    t.send(F12);
    t.expect("claude-two");
    t.quit();
}

#[test]
fn resizing_keeps_every_slot_on_screen_and_reaches_the_session() {
    let dir = home();
    let t = Term::start(dir.path(), 160, 45);
    t.expect("n: new session");
    t.spawn(0);
    t.expect("IDLE");
    for (cols, rows) in [(100, 40), (80, 30), (130, 36), (160, 45)] {
        t.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
        let n = |v| NonZeroU16::new(v).unwrap();
        t.screen.lock().unwrap().set_size(n(rows), n(cols));
        t.wait_until(&format!("all slots at {cols}x{rows}"), |s| {
            "1234567890ab".chars().all(|k| s.contains(&format!("[{k}]")))
        });
    }
    t.send("1");
    t.send("size\r");
    t.expect("size 160x45");
    t.send(CTRL_Q);
    t.expect("[b]");
    t.quit();
}

/// Drives the real Claude Code, and uses a little of that account's quota. The folder must already be
/// trusted. Set CLGRID_REAL_CONFIG and CLGRID_REAL_FOLDER, then run with `--ignored --nocapture`.
#[test]
#[ignore]
fn real_claude_question_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let config = std::env::var("CLGRID_REAL_CONFIG").unwrap();
    let profiles = serde_json::json!([{"name": "claude-real", "config_dir": config}]);
    std::fs::write(dir.path().join("profiles.json"), profiles.to_string()).unwrap();
    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_clgrid"));
    cmd.cwd(std::env::var("CLGRID_REAL_FOLDER").unwrap());
    let t = Term::launch(cmd, dir.path(), 130, 40);
    let step = |name: &str| println!("--- {name}\n{}", t.text());
    t.expect("n: new session");
    t.spawn(0);
    t.spawn(0);
    t.wait_until("two idle", |s| s.matches("IDLE").count() >= 2);
    step("two sessions idle");
    t.send("1");
    std::thread::sleep(Duration::from_secs(3));
    step("attached");
    t.send("Use the AskUserQuestion tool once, with multiSelect true, to ask me which fruits I like: apple, pear, plum. Then reply with only the word FINISHED.");
    std::thread::sleep(Duration::from_millis(500));
    t.send("\r");
    std::thread::sleep(Duration::from_secs(1));
    t.send(F12);
    t.expect("[2] claude-real");
    step("back on the grid");
    let end = Instant::now() + Duration::from_secs(60);
    while !t.text().contains("WAIT: QUESTION") && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(200));
    }
    step("waiting");
    t.send("w");
    t.wait_until("the question", |s| s.contains("plum") && !s.contains("[2] claude-real"));
    step("question");
    // Tick the first option, move to Submit, confirm.
    for key in [" ", "\x1b[C", "\r"] {
        t.send(key);
        std::thread::sleep(Duration::from_millis(700));
    }
    step("answered");
    t.send(CTRL_Q);
    t.expect("[2] claude-real");
    let end = Instant::now() + Duration::from_secs(45);
    while !t.text().contains("FINISHED") && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(200));
    }
    step("finished");
    t.send("r");
    t.expect("Restart session?");
    t.send("y");
    std::thread::sleep(Duration::from_secs(8));
    step("restarted");
    t.send("1");
    t.wait_until("the old conversation", |s| s.contains("fruits") && s.contains("FINISHED"));
    step("resumed");
    t.send(F12);
    t.expect("[2] claude-real");
    t.quit();
}
