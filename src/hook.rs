//! `clgrid hook <event>`: turns Claude Code hook events into state files.
use crate::model::{ENV_LAUNCH_ID, ENV_STATE_DIR, Pending, SessionState, Status, WaitKind, now_ms};
use crate::state;
use serde_json::{Map, Value, json};
use std::io::Read;
use std::path::Path;

const MAX_CHARS: usize = 160;
const MAX_INPUT: u64 = 4 << 20;
const NOTIFICATION_KEY: &str = "notification";
const EVENTS: [&str; 15] = [
    "SessionStart",
    "SessionEnd",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
    "PermissionDenied",
    "Notification",
    "Elicitation",
    "ElicitationResult",
    "Stop",
    "StopFailure",
    "Interrupt",
    "SubagentStop",
];

/// Pure transition. Returns None when nothing visible changed, so no write is needed.
pub fn apply(prev: &SessionState, event: &str, input: &serde_json::Value, now_ms: u64) -> Option<SessionState> {
    let text = |k: &str| input.get(k).and_then(Value::as_str);
    let mut s = prev.clone();
    if let Some(v) = text("session_id") {
        s.session_id = Some(v.to_string());
    }
    if let Some(v) = text("cwd") {
        s.cwd = Some(v.to_string());
    }
    let agent = text("agent_id").filter(|a| !a.is_empty());
    let main = agent.is_none();
    let tool = text("tool_name").unwrap_or("");
    let tool_input = input.get("tool_input").unwrap_or(&Value::Null);
    let pending = |key: String, kind: WaitKind, summary: String| Pending {
        key,
        agent_id: agent.map(String::from),
        kind,
        summary,
        since_ms: now_ms,
    };
    // A subagent may keep the session Busy but must not wake an idle or failed one.
    let busy = (main || !matches!(prev.status, Status::Idle | Status::Error)).then_some(Status::Busy);
    let mut target = None;

    if main && event != "Notification" {
        s.pending.retain(|p| p.key != NOTIFICATION_KEY);
    }

    match event {
        "SessionStart" => {
            s.ended = false;
            if text("source") != Some("compact") {
                s.pending.clear();
                // An empty snippet means a conversation with nothing in it yet, so nothing to resume.
                s.snippet = if text("source") == Some("resume") { "resumed".into() } else { String::new() };
                target = Some(Status::Idle);
            }
        }
        "UserPromptSubmit" => {
            clear_agent(&mut s, None);
            if let Some(p) = text("prompt") {
                s.snippet = clean(p, MAX_CHARS);
            }
            target = busy;
        }
        "PreToolUse" => {
            s.snippet = tool_summary(tool, tool_input);
            if tool == "AskUserQuestion" {
                let key = tool_key(agent, tool, tool_input);
                add(&mut s, pending(key, WaitKind::Question, question_summary(tool_input, MAX_CHARS)));
            } else {
                target = busy;
            }
        }
        "PermissionRequest" => {
            let kind = match tool {
                "Skill" => WaitKind::Skill,
                "AskUserQuestion" => WaitKind::Question,
                _ => WaitKind::Permission,
            };
            add(&mut s, pending(tool_key(agent, tool, tool_input), kind, tool_summary(tool, tool_input)));
        }
        "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" => {
            let key = tool_key(agent, tool, tool_input);
            s.pending.retain(|p| p.key != key);
        }
        "Elicitation" => {
            let server = elicitation_server(input);
            let summary = match text("message") {
                Some(m) if !server.is_empty() => clean(&format!("{server}: {}", clean(m, MAX_CHARS)), MAX_CHARS),
                Some(m) => clean(m, MAX_CHARS),
                None => clean(server, MAX_CHARS),
            };
            add(&mut s, pending(format!("elicitation|{server}"), WaitKind::Elicitation, summary));
        }
        "ElicitationResult" => {
            let key = format!("elicitation|{}", elicitation_server(input));
            s.pending.retain(|p| p.key != key);
        }
        "Notification" => {
            let kind = match text("notification_type") {
                Some("permission_prompt") => Some(WaitKind::Permission),
                Some("elicitation_dialog" | "elicitation_url_dialog") => Some(WaitKind::Elicitation),
                Some("agent_needs_input") => Some(WaitKind::Input),
                Some("idle_prompt") if s.pending.is_empty() => {
                    target = Some(Status::Idle);
                    None
                }
                _ => None,
            };
            if let Some(kind) = kind
                && s.pending.is_empty()
            {
                let summary = clean(text("message").unwrap_or(""), MAX_CHARS);
                s.pending.push(pending(NOTIFICATION_KEY.into(), kind, summary));
            }
        }
        "Stop" => {
            clear_agent(&mut s, None);
            target = Some(Status::Idle);
            let n = input.get("background_tasks").map_or(0, |v| match v {
                Value::Array(a) => a.len() as u64,
                Value::Object(o) => o.len() as u64,
                v => v.as_u64().unwrap_or(0),
            });
            let base = text("last_assistant_message").unwrap_or(&prev.snippet);
            s.snippet = if n > 0 {
                let suffix = format!(" [{n} in background]");
                clean(base, MAX_CHARS - suffix.len()) + &suffix
            } else if text("last_assistant_message").is_some() {
                clean(base, MAX_CHARS)
            } else {
                s.snippet
            };
        }
        "Interrupt" => {
            clear_agent(&mut s, None);
            target = Some(Status::Idle);
        }
        "StopFailure" => {
            clear_agent(&mut s, None);
            target = Some(Status::Error);
            let error = match input.get("error") {
                Some(Value::String(e)) => e.clone(),
                Some(Value::Object(o)) => o.get("message").and_then(Value::as_str).unwrap_or("").to_string(),
                Some(Value::Null) | None => String::new(),
                Some(v) => v.to_string(),
            };
            let parts = [clean(&error, MAX_CHARS), clean(text("last_assistant_message").unwrap_or(""), MAX_CHARS)];
            let joined = parts.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(": ");
            s.snippet = joined.chars().take(MAX_CHARS).collect();
        }
        "SubagentStop" => {
            if agent.is_some() {
                clear_agent(&mut s, agent);
            }
        }
        "SessionEnd" => {
            if !matches!(text("reason"), Some("clear" | "resume")) {
                s.ended = true;
                s.pending.clear();
                if prev.status != Status::Error {
                    target = Some(Status::Idle);
                }
            }
        }
        _ => {}
    }

    let mut status = target.unwrap_or(prev.status);
    if !s.pending.is_empty() {
        status = Status::Waiting;
    } else if status == Status::Waiting {
        status = Status::Busy;
    }
    s.status = status;
    if status != prev.status {
        s.since_ms = now_ms;
    }
    if s == *prev {
        return None;
    }
    s.updated_ms = now_ms;
    Some(s)
}

fn add(s: &mut SessionState, p: Pending) {
    if !s.pending.iter().any(|q| q.key == p.key) {
        s.pending.push(p);
    }
}

fn clear_agent(s: &mut SessionState, agent: Option<&str>) {
    s.pending.retain(|p| p.agent_id.as_deref() != agent);
}

fn elicitation_server(input: &Value) -> &str {
    ["mcp_server_name", "server_name"].iter().find_map(|k| input.get(*k).and_then(Value::as_str)).unwrap_or("")
}

/// PermissionRequest carries no tool_use_id, so pending tools are keyed on their input.
fn tool_key(agent: Option<&str>, tool: &str, tool_input: &Value) -> String {
    // AskUserQuestion's input gains `answers` once answered; key on the questions alone.
    let hashed =
        if tool == "AskUserQuestion" { tool_input.get("questions").unwrap_or(&Value::Null) } else { tool_input };
    let mut canon = String::new();
    canonical(hashed, &mut canon);
    format!("{}|{tool}|{:016x}", agent.unwrap_or(""), fnv1a(canon.as_bytes()))
}

/// JSON with sorted object keys, so key order cannot change the hash.
fn canonical(v: &Value, out: &mut String) {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            out.push('{');
            for k in keys {
                out.push_str(&Value::String(k.clone()).to_string());
                out.push(':');
                canonical(&m[k], out);
                out.push(',');
            }
            out.push('}');
        }
        Value::Array(a) => {
            out.push('[');
            for x in a {
                canonical(x, out);
                out.push(',');
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |h, &b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

fn tool_summary(tool: &str, tool_input: &Value) -> String {
    let tool = if tool.is_empty() { "tool" } else { tool };
    let hint = if tool == "AskUserQuestion" { question_summary(tool_input, MAX_CHARS) } else { tool_hint(tool_input) };
    if hint.is_empty() { clean(tool, MAX_CHARS) } else { clean(&format!("{tool}: {hint}"), MAX_CHARS) }
}

fn tool_hint(tool_input: &Value) -> String {
    const FIELDS: [&str; 10] =
        ["command", "file_path", "notebook_path", "pattern", "url", "query", "skill", "description", "prompt", "path"];
    let Some(obj) = tool_input.as_object() else { return String::new() };
    let field = |k: &str| obj.get(k).and_then(Value::as_str).filter(|v| !clean(v, 1).is_empty());
    if let Some((k, v)) = FIELDS.iter().find_map(|k| field(k).map(|v| (*k, v))) {
        let v = if k.ends_with("path") { basename(v) } else { v };
        return clean(v, MAX_CHARS);
    }
    first_string(obj).map(|v| clean(v, MAX_CHARS)).unwrap_or_default()
}

fn first_string(obj: &Map<String, Value>) -> Option<&str> {
    obj.values().filter_map(Value::as_str).find(|v| !clean(v, 1).is_empty())
}

fn basename(p: &str) -> &str {
    p.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(p)
}

fn question_summary(tool_input: &Value, max: usize) -> String {
    let questions = tool_input.get("questions").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let first = questions.first().and_then(|q| q.get("question")).and_then(Value::as_str).unwrap_or("");
    if questions.len() > 1 {
        let suffix = format!(" (+{} more)", questions.len() - 1);
        clean(first, max - suffix.len()) + &suffix
    } else {
        clean(first, max)
    }
}

/// First non-empty line, without control characters or terminal escape sequences, cut to `max` chars.
fn clean(s: &str, max: usize) -> String {
    let line = s.lines().map(strip_controls).find(|l| !l.is_empty()).unwrap_or_default();
    line.chars().take(max).collect::<String>().trim_end().to_string()
}

fn strip_controls(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.next() {
                // CSI: parameters up to a final byte in @..~
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC: up to BEL or ST
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' {
                            chars.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if c == '\t' {
            out.push(' ');
        } else if !c.is_control() {
            out.push(c);
        }
    }
    out.trim().to_string()
}

/// Entry point. Reads stdin and the environment, never prints, never fails.
pub fn run(event: &str) {
    let (Some(id), Some(dir)) = (std::env::var_os(ENV_LAUNCH_ID), std::env::var_os(ENV_STATE_DIR)) else {
        return;
    };
    // Any output, or a non-zero exit, could change how Claude Code treats the hook.
    std::panic::set_hook(Box::new(|_| {}));
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(id) = id.to_str() else { return };
        let mut buf = Vec::new();
        if std::io::stdin().lock().take(MAX_INPUT).read_to_end(&mut buf).is_ok() {
            handle(event, Path::new(&dir), id, &buf);
        }
    }));
}

fn handle(event: &str, dir: &Path, launch_id: &str, input: &[u8]) {
    let Ok(input) = serde_json::from_slice::<Value>(input) else { return };
    let _ = state::update(dir, launch_id, |prev| apply(prev, event, &input, now_ms()));
}

/// The `--settings` JSON that registers every hook, in exec form, for this executable.
pub fn settings_json(exe: &Path) -> serde_json::Value {
    let exe = std::path::absolute(exe).unwrap_or_else(|_| exe.to_path_buf());
    let exe = exe.to_string_lossy();
    let hooks: Map<String, Value> = EVENTS
        .iter()
        .map(|ev| {
            let cmd = json!({"type": "command", "command": exe, "args": ["hook", ev], "timeout": 5});
            (ev.to_string(), json!([{ "hooks": [cmd] }]))
        })
        .collect();
    json!({ "hooks": hooks })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Status::*;

    const T: u64 = 1_000;

    /// Applies an event and returns the new state, or the old one when apply returned None.
    fn ev(prev: &SessionState, event: &str, input: Value) -> SessionState {
        apply(prev, event, &input, T).unwrap_or_else(|| prev.clone())
    }

    fn st(status: Status) -> SessionState {
        SessionState { status, ..Default::default() }
    }

    fn keys(s: &SessionState) -> Vec<&str> {
        s.pending.iter().map(|p| p.key.as_str()).collect()
    }

    fn perm(tool: &str, input: Value) -> Value {
        json!({"tool_name": tool, "tool_input": input})
    }

    fn sub(agent: &str, mut v: Value) -> Value {
        v["agent_id"] = json!(agent);
        v
    }

    #[test]
    fn session_start_resets_and_refreshes_ids() {
        let mut prev = st(Busy);
        prev.ended = true;
        let prev = ev(&prev, "PermissionRequest", perm("Bash", json!({"command": "ls"})));
        let s = ev(&prev, "SessionStart", json!({"session_id": "s1", "cwd": "C:\\w", "source": "startup"}));
        assert_eq!((s.status, s.ended, s.pending.len()), (Idle, false, 0));
        assert_eq!((s.session_id.as_deref(), s.cwd.as_deref()), (Some("s1"), Some("C:\\w")));
    }

    #[test]
    fn session_start_compact_keeps_status_and_pending() {
        let prev = ev(&st(Busy), "PermissionRequest", perm("Bash", json!({"command": "ls"})));
        let s = ev(&prev, "SessionStart", json!({"source": "compact", "session_id": "s2"}));
        assert_eq!((s.status, s.pending.len()), (Waiting, 1));
        assert_eq!(s.session_id.as_deref(), Some("s2"));
        assert_eq!(ev(&st(Busy), "SessionStart", json!({"source": "compact"})).status, Busy);
    }

    #[test]
    fn user_prompt_submit() {
        let prev = ev(&st(Idle), "PermissionRequest", perm("Bash", json!({"command": "ls"})));
        let prev = ev(&prev, "PermissionRequest", sub("a1", perm("Bash", json!({"command": "ls"}))));
        let s = ev(&prev, "UserPromptSubmit", json!({"prompt": "\n  fix the bug\nsecond line"}));
        assert_eq!(s.snippet, "fix the bug");
        assert_eq!(keys(&s).len(), 1);
        assert_eq!(s.pending[0].agent_id.as_deref(), Some("a1"));
        assert_eq!(s.status, Waiting);
        let s = ev(&st(Idle), "UserPromptSubmit", json!({"prompt": "hi"}));
        assert_eq!((s.status, s.snippet.as_str()), (Busy, "hi"));
    }

    #[test]
    fn pre_tool_use_hints() {
        let cases = [
            ("Bash", json!({"command": "cargo test\nmore", "description": "Run tests"}), "Bash: cargo test"),
            ("Read", json!({"file_path": "C:\\src\\main.rs"}), "Read: main.rs"),
            ("Edit", json!({"file_path": "/a/b/lib.rs", "old_string": "x"}), "Edit: lib.rs"),
            ("Grep", json!({"pattern": "fn main", "path": "src"}), "Grep: fn main"),
            ("Glob", json!({"pattern": "**/*.rs"}), "Glob: **/*.rs"),
            ("WebFetch", json!({"url": "https://x.test", "prompt": "p"}), "WebFetch: https://x.test"),
            ("WebSearch", json!({"query": "rust"}), "WebSearch: rust"),
            ("Task", json!({"description": "Explore", "prompt": "long"}), "Task: Explore"),
            ("Skill", json!({"skill": "pdf"}), "Skill: pdf"),
            ("mcp__x__y", json!({"n": 1, "name": "thing"}), "mcp__x__y: thing"),
            ("TodoWrite", json!({"todos": []}), "TodoWrite"),
        ];
        for (tool, input, want) in cases {
            let s = ev(&st(Idle), "PreToolUse", perm(tool, input));
            assert_eq!(s.snippet, want);
            assert_eq!((s.status, s.since_ms, s.updated_ms), (Busy, T, T));
        }
    }

    fn ask(multi: bool) -> Value {
        json!({"questions": [
            {"question": "Which\x1b[31m colour?\nignored", "header": "Colour", "multiSelect": multi,
             "options": [{"label": "red"}, {"label": "blue"}]},
            {"question": "Size?", "header": "Size", "multiSelect": false, "options": [{"label": "S"}]},
        ]})
    }

    #[test]
    fn ask_user_question_multi_select_asked_then_answered() {
        let busy = ev(&st(Busy), "UserPromptSubmit", json!({"prompt": "go"}));
        let s = ev(&busy, "PreToolUse", perm("AskUserQuestion", ask(true)));
        assert_eq!(s.status, Waiting);
        assert_eq!(s.pending.len(), 1);
        assert_eq!(s.pending[0].kind, WaitKind::Question);
        assert_eq!(s.pending[0].summary, "Which colour? (+1 more)");
        assert_eq!(s.snippet, "AskUserQuestion: Which colour? (+1 more)");
        // The permission prompt for the same question is not duplicated.
        assert_eq!(apply(&s, "PermissionRequest", &perm("AskUserQuestion", ask(true)), T + 1), None);
        let mut answered = ask(true);
        answered["answers"] = json!({"Which colour?": "red, blue", "Size?": "S"});
        let s = ev(&s, "PostToolUse", perm("AskUserQuestion", answered));
        assert_eq!((s.status, s.pending.len()), (Busy, 0));

        let one = json!({"questions": [{"question": "Only?", "multiSelect": true, "options": []}]});
        assert_eq!(ev(&busy, "PreToolUse", perm("AskUserQuestion", one)).pending[0].summary, "Only?");
    }

    #[test]
    fn permission_request_kinds_and_dedup() {
        let cases = [
            ("Skill", json!({"skill": "pdf"}), WaitKind::Skill, "Skill: pdf"),
            ("AskUserQuestion", ask(false), WaitKind::Question, "AskUserQuestion: Which colour? (+1 more)"),
            ("Bash", json!({"command": "rm x"}), WaitKind::Permission, "Bash: rm x"),
        ];
        for (tool, input, kind, summary) in cases {
            let s = ev(&st(Busy), "PermissionRequest", perm(tool, input.clone()));
            assert_eq!((s.status, s.since_ms), (Waiting, T));
            assert_eq!((s.pending[0].kind, s.pending[0].summary.as_str()), (kind, summary));
            assert_eq!(apply(&s, "PermissionRequest", &perm(tool, input), T + 5), None);
        }
    }

    #[test]
    fn key_ignores_object_key_order() {
        let a: Value = serde_json::from_str(r#"{"command":"ls","timeout":5}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{"timeout":5,"command":"ls"}"#).unwrap();
        assert_eq!(tool_key(None, "Bash", &a), tool_key(None, "Bash", &b));
        assert_ne!(tool_key(None, "Bash", &a), tool_key(Some("x"), "Bash", &a));
        assert_ne!(tool_key(None, "Bash", &a), tool_key(None, "Bash", &json!({"command": "ls -l"})));
    }

    #[test]
    fn resolving_events_remove_pending() {
        let input = json!({"command": "rm x"});
        for event in ["PostToolUse", "PostToolUseFailure", "PermissionDenied"] {
            let s = ev(&st(Busy), "PermissionRequest", perm("Bash", input.clone()));
            let s = ev(&s, event, perm("Bash", input.clone()));
            assert_eq!((s.status, s.pending.len()), (Busy, 0), "{event}");
        }
    }

    #[test]
    fn parallel_tools_unrelated_finishes_first() {
        let s = ev(&st(Busy), "PreToolUse", perm("Read", json!({"file_path": "a.rs"})));
        let s = ev(&s, "PreToolUse", perm("Bash", json!({"command": "rm x"})));
        let s = ev(&s, "PermissionRequest", perm("Bash", json!({"command": "rm x"})));
        assert_eq!(s.status, Waiting);
        let s = ev(&s, "PostToolUse", perm("Read", json!({"file_path": "a.rs"})));
        assert_eq!((s.status, s.pending.len()), (Waiting, 1));
        assert_eq!(apply(&s, "PostToolUse", &perm("Read", json!({"file_path": "a.rs"})), T + 1), None);
        let s = ev(&s, "PostToolUse", perm("Bash", json!({"command": "rm x"})));
        assert_eq!((s.status, s.pending.len()), (Busy, 0));
    }

    #[test]
    fn two_permission_prompts_in_parallel() {
        let s = ev(&st(Busy), "PermissionRequest", perm("Bash", json!({"command": "a"})));
        let s = ev(&s, "PermissionRequest", perm("Bash", json!({"command": "b"})));
        assert_eq!(s.pending.len(), 2);
        let s = ev(&s, "PostToolUse", perm("Bash", json!({"command": "b"})));
        assert_eq!((s.status, s.pending[0].summary.as_str()), (Waiting, "Bash: a"));
        let s = ev(&s, "PermissionDenied", perm("Bash", json!({"command": "a"})));
        assert_eq!(s.status, Busy);
    }

    #[test]
    fn elicitation_and_result() {
        let e = json!({"mcp_server_name": "gh", "message": "Pick a repo"});
        let s = ev(&st(Busy), "Elicitation", e.clone());
        assert_eq!((s.status, s.pending[0].kind), (Waiting, WaitKind::Elicitation));
        assert_eq!(s.pending[0].summary, "gh: Pick a repo");
        assert_eq!(apply(&s, "Elicitation", &e, T + 1), None);
        let s2 = ev(&s, "ElicitationResult", json!({"mcp_server_name": "other"}));
        assert_eq!(s2.pending.len(), 1);
        let s = ev(&s, "ElicitationResult", json!({"mcp_server_name": "gh", "action": "accept"}));
        assert_eq!((s.status, s.pending.len()), (Busy, 0));
    }

    fn note(kind: &str) -> Value {
        json!({"notification_type": kind, "message": "Claude needs\tyour permission"})
    }

    #[test]
    fn notification_adds_pending_only_when_nothing_pending() {
        for (kind, wait) in [
            ("permission_prompt", WaitKind::Permission),
            ("elicitation_dialog", WaitKind::Elicitation),
            ("elicitation_url_dialog", WaitKind::Elicitation),
            ("agent_needs_input", WaitKind::Input),
        ] {
            let s = ev(&st(Busy), "Notification", note(kind));
            assert_eq!(s.status, Waiting);
            assert_eq!(s.pending[0].key, NOTIFICATION_KEY);
            assert_eq!((s.pending[0].kind, s.pending[0].summary.as_str()), (wait, "Claude needs your permission"));
            assert_eq!(apply(&s, "Notification", &note("permission_prompt"), T + 1), None);
            let other = ev(&st(Busy), "PermissionRequest", perm("Bash", json!({"command": "x"})));
            assert_eq!(apply(&other, "Notification", &note(kind), T + 1), None);
        }
    }

    #[test]
    fn notification_idle_and_unknown() {
        assert_eq!(ev(&st(Busy), "Notification", note("idle_prompt")).status, Idle);
        let waiting = ev(&st(Busy), "PermissionRequest", perm("Bash", json!({"command": "x"})));
        assert_eq!(apply(&waiting, "Notification", &note("idle_prompt"), T + 1), None);
        assert_eq!(apply(&st(Busy), "Notification", &note("auth_success"), T), None);
        assert_eq!(apply(&st(Busy), "Notification", &json!({}), T), None);
    }

    #[test]
    fn later_main_event_removes_notification_pending() {
        let s = ev(&st(Busy), "Notification", note("permission_prompt"));
        // A subagent event and another notification leave it alone.
        let s = ev(&s, "PreToolUse", sub("a1", perm("Read", json!({"file_path": "x"}))));
        let s = ev(&s, "Notification", note("agent_needs_input"));
        assert_eq!(keys(&s), [NOTIFICATION_KEY]);
        let s = ev(&s, "PostToolUse", perm("Bash", json!({"command": "x"})));
        assert_eq!((s.status, s.pending.len()), (Busy, 0));
        let s = ev(&ev(&st(Busy), "Notification", note("permission_prompt")), "Stop", json!({}));
        assert_eq!((s.status, s.pending.len()), (Idle, 0));
    }

    #[test]
    fn stop() {
        let prev = ev(&st(Busy), "PermissionRequest", perm("Bash", json!({"command": "x"})));
        let s = ev(&prev, "Stop", json!({"last_assistant_message": "Done.\nDetails"}));
        assert_eq!((s.status, s.snippet.as_str(), s.pending.len()), (Idle, "Done.", 0));
        let s = ev(
            &st(Busy),
            "Stop",
            json!({"last_assistant_message": "Done.", "background_tasks": [{"id": 1}, {"id": 2}]}),
        );
        assert_eq!(s.snippet, "Done. [2 in background]");
        let long = "y".repeat(300);
        let s = ev(&st(Busy), "Stop", json!({"last_assistant_message": long, "background_tasks": [1]}));
        assert_eq!(s.snippet.chars().count(), MAX_CHARS);
        assert!(s.snippet.ends_with(" [1 in background]"));
        let s = ev(&st(Busy), "Stop", json!({"last_assistant_message": "ok", "background_tasks": []}));
        assert_eq!(s.snippet, "ok");
        // Subagent pending survives Stop, so the session still waits.
        let prev = ev(&st(Busy), "PermissionRequest", sub("a1", perm("Bash", json!({"command": "x"}))));
        assert_eq!(ev(&prev, "Stop", json!({})).status, Waiting);
    }

    #[test]
    fn interrupt_and_stop_failure() {
        let prev = ev(&st(Busy), "PermissionRequest", perm("Bash", json!({"command": "x"})));
        let s = ev(&prev, "Interrupt", json!({}));
        assert_eq!((s.status, s.pending.len()), (Idle, 0));
        let s = ev(&prev, "StopFailure", json!({"error": "rate_limit", "last_assistant_message": "API Error\n429"}));
        assert_eq!((s.status, s.snippet.as_str(), s.pending.len()), (Error, "rate_limit: API Error", 0));
        let s = ev(&st(Busy), "StopFailure", json!({"error": {"message": "overloaded"}}));
        assert_eq!(s.snippet, "overloaded");
    }

    #[test]
    fn subagent_rules() {
        let read = sub("a1", perm("Read", json!({"file_path": "x.rs"})));
        assert_eq!(ev(&st(Busy), "PreToolUse", read.clone()).status, Busy);
        for status in [Idle, Error] {
            let s = ev(&st(status), "PreToolUse", read.clone());
            assert_eq!((s.status, s.snippet.as_str()), (status, "Read: x.rs"));
            assert_eq!(ev(&st(status), "UserPromptSubmit", sub("a1", json!({"prompt": "p"}))).status, status);
        }
        let s = ev(&st(Busy), "PermissionRequest", sub("a1", perm("Bash", json!({"command": "x"}))));
        let s = ev(&s, "PermissionRequest", sub("a2", perm("Bash", json!({"command": "x"}))));
        assert_eq!(s.pending.len(), 2);
        assert_eq!(s.pending[0].agent_id.as_deref(), Some("a1"));
        let s = ev(&s, "SubagentStop", json!({"agent_id": "a1"}));
        assert_eq!((s.status, s.pending[0].agent_id.as_deref()), (Waiting, Some("a2")));
        let s = ev(&s, "PostToolUse", sub("a2", perm("Bash", json!({"command": "x"}))));
        assert_eq!((s.status, s.pending.len()), (Busy, 0));
    }

    #[test]
    fn session_end() {
        let prev = ev(&st(Busy), "PermissionRequest", perm("Bash", json!({"command": "x"})));
        let s = ev(&prev, "SessionEnd", json!({"reason": "logout"}));
        assert_eq!((s.ended, s.pending.len(), s.status), (true, 0, Idle));
        assert_eq!(ev(&st(Error), "SessionEnd", json!({"reason": "other"})).status, Error);
        for reason in ["clear", "resume"] {
            assert_eq!(apply(&st(Idle), "SessionEnd", &json!({"reason": reason}), T), None);
        }
    }

    #[test]
    fn timestamps_and_unchanged_events() {
        let mut prev = st(Busy);
        prev.since_ms = 5;
        prev.updated_ms = 5;
        let s = apply(&prev, "PreToolUse", &perm("Read", json!({"file_path": "a"})), T).unwrap();
        assert_eq!((s.since_ms, s.updated_ms), (5, T));
        assert_eq!(apply(&s, "PreToolUse", &perm("Read", json!({"file_path": "a"})), T + 9), None);
        let s2 = apply(&s, "Stop", &json!({}), T + 9).unwrap();
        assert_eq!((s2.since_ms, s2.updated_ms), (T + 9, T + 9));
        assert_eq!(apply(&s2, "Stop", &json!({}), T + 20), None);
        assert_eq!(apply(&s2, "Unknown", &json!({}), T + 20), None);
        assert_eq!(apply(&s2, "PostToolUse", &perm("Read", json!({})), T + 20), None);
        let s3 = apply(&s2, "Stop", &json!({"session_id": "new"}), T + 30).unwrap();
        assert_eq!((s3.session_id.as_deref(), s3.since_ms), (Some("new"), T + 9));
    }

    #[test]
    fn clean_text() {
        assert_eq!(clean("\x1b[1;31mred\x1b[0m \x07bell\r", 160), "red bell");
        assert_eq!(clean("\x1b]0;title\x07after", 160), "after");
        assert_eq!(clean("a\u{9b}b\u{0}c", 160), "abc");
        let s = clean(&"é".repeat(400), 160);
        assert_eq!(s.chars().count(), 160);
        let s = ev(&st(Idle), "UserPromptSubmit", json!({"prompt": "日本".repeat(200)}));
        assert_eq!(s.snippet.chars().count(), MAX_CHARS);
    }

    #[test]
    fn settings_registers_every_event_in_exec_form() {
        let exe = std::env::current_exe().unwrap();
        let v = settings_json(&exe);
        let hooks = v["hooks"].as_object().unwrap();
        assert_eq!(hooks.len(), EVENTS.len());
        for ev in EVENTS {
            let groups = hooks[ev].as_array().unwrap();
            assert_eq!(groups.len(), 1);
            assert!(groups[0].get("matcher").is_none());
            let h = &groups[0]["hooks"][0];
            assert_eq!(h["type"], "command");
            assert_eq!(h["command"], exe.to_string_lossy().as_ref());
            assert_eq!(h["args"], json!(["hook", ev]));
            assert_eq!(h["timeout"], 5);
            assert!(h.get("async").is_none());
        }
        assert!(!v.to_string().contains("ExitPlanMode"));
        let rel = settings_json(Path::new("clgrid.exe"));
        let cmd = rel["hooks"]["Stop"][0]["hooks"][0]["command"].as_str().unwrap();
        assert!(Path::new(cmd).is_absolute());
    }

    #[test]
    fn handle_writes_state_and_ignores_garbage() {
        let d = tempfile::tempdir().unwrap();
        handle("Stop", d.path(), "L1", b"not json");
        assert_eq!(state::read(d.path(), "L1"), None);
        handle("UserPromptSubmit", d.path(), "L1", br#"{"prompt":"hello","session_id":"s"}"#);
        let s = state::read(d.path(), "L1").unwrap();
        assert_eq!((s.status, s.snippet.as_str(), s.session_id.as_deref()), (Busy, "hello", Some("s")));
        handle("Stop", d.path(), "../bad", b"{}");
    }

    #[test]
    fn a_new_conversation_starts_with_an_empty_snippet() {
        let old = SessionState { snippet: "earlier work".into(), ..Default::default() };
        let start =
            |source: &str| apply(&old, "SessionStart", &json!({"session_id": "x", "source": source}), 5).unwrap();
        assert_eq!(start("startup").snippet, "");
        assert_eq!(start("clear").snippet, "");
        assert_eq!(start("resume").snippet, "resumed");
        assert_eq!(start("compact").snippet, "earlier work");
    }
}
