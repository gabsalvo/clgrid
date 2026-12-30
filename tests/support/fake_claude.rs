//! Stand-in for Claude Code in the end-to-end tests. It runs the hooks from `--settings` the way
//! Claude Code does (exec form, JSON on stdin), and fails if a hook prints or exits non-zero.
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::process::{Command, Stdio};

struct Fake {
    settings: Value,
    id: String,
}

impl Fake {
    fn fire(&self, event: &str, extra: Value) {
        let mut input =
            json!({"session_id": self.id, "hook_event_name": event, "cwd": std::env::current_dir().unwrap()});
        for (k, v) in extra.as_object().unwrap() {
            input[k] = v.clone();
        }
        for group in self.settings["hooks"][event].as_array().into_iter().flatten() {
            for h in group["hooks"].as_array().unwrap() {
                let args = h["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap());
                let mut child = Command::new(h["command"].as_str().unwrap())
                    .args(args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                child.stdin.take().unwrap().write_all(input.to_string().as_bytes()).unwrap();
                let out = child.wait_with_output().unwrap();
                if !out.status.success() || !out.stdout.is_empty() || !out.stderr.is_empty() {
                    println!("HOOK MISBEHAVED {event}: {out:?}");
                }
            }
        }
    }
}

fn read_line() -> Option<String> {
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim().to_owned()),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let after = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned();
    let settings = std::fs::read_to_string(after("--settings").expect("--settings")).unwrap();
    let resumed = after("--resume");
    let id = resumed.clone().unwrap_or_else(|| format!("fake-{}", std::process::id()));
    let fake = Fake { settings: serde_json::from_str(&settings).unwrap(), id: id.clone() };

    print!("\x1b[?1049h\x1b[2J\x1b[H");
    println!("config {}", std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_else(|_| "default".into()));
    println!("session {}", resumed.map_or("fresh".into(), |r| format!("resumed {r}")));
    println!("id {id}");
    fake.fire("SessionStart", json!({"source": "startup"}));

    while let Some(line) = read_line() {
        fake.fire("UserPromptSubmit", json!({"prompt": line}));
        match line.as_str() {
            "ask permission" => {
                let tool = json!({"tool_name": "Bash", "tool_input": {"command": "rm -rf build"}});
                fake.fire("PreToolUse", tool.clone());
                fake.fire("PermissionRequest", tool.clone());
                println!("Allow? y/n");
                println!("{}", if read_line().as_deref() == Some("y") { "allowed" } else { "denied" });
                fake.fire("PostToolUse", tool);
            }
            "ask question" => {
                let questions = json!([{"question": "Pick some", "header": "Pick", "multiSelect": true,
                    "options": [{"label": "A"}, {"label": "B"}, {"label": "C"}]}]);
                let ask = json!({"tool_name": "AskUserQuestion", "tool_input": {"questions": questions}});
                fake.fire("PreToolUse", ask.clone());
                fake.fire("PermissionRequest", ask);
                println!("Pick some");
                let picked = read_line().unwrap_or_default();
                println!("picked {picked}");
                let done = json!({"questions": questions, "answers": {"Pick some": picked}});
                fake.fire("PostToolUse", json!({"tool_name": "AskUserQuestion", "tool_input": done}));
            }
            // Some plugins hold a command in their own pane, and only the hooks around it fire.
            "ask plugin" => {
                let tool = json!({"tool_name": "Bash", "tool_input": {"command": "git push --force"}});
                fake.fire("PreToolUse", tool.clone());
                println!("Deploy Guard\nClaude is waiting on your answer");
                let _ = read_line();
                println!("\x1b[2J\x1b[Hran it");
                fake.fire("PostToolUse", tool);
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
            "size" => {
                let (cols, rows) = crossterm::terminal::size().unwrap();
                println!("size {cols}x{rows}");
            }
            _ => println!("got: {line}"),
        }
        fake.fire("Stop", json!({"last_assistant_message": "done"}));
    }
}
