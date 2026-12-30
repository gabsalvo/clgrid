# How it works

```
clgrid.exe ── starts ──> claude.exe, in its own pseudo-terminal (one per slot)
    ▲                        │
    │ reads every 400 ms     │ runs a hook on each event
    │                        ▼
  state\<session>.json <── clgrid.exe hook <event>
```

## Sessions

Each session is an ordinary interactive `claude.exe` in a Windows pseudo-terminal (ConPTY). It starts with:

- `--settings hooks.json`, which adds clgrid's hooks for that session only and merges with your own
- `CLAUDE_CONFIG_DIR`, if the profile has one
- `CLAUDE_CODE_NO_FLICKER=1`, Claude Code's fullscreen renderer, which keeps memory flat in long conversations

clgrid follows each session's output with the `vt100` crate, so it always knows what is on that screen. Opening a tile paints that screen once and then passes bytes straight through in both directions. The only keys it takes are `Ctrl+Q` and `F12`.

## Status

Status comes from [Claude Code hooks](https://code.claude.com/docs/en/hooks). The hook command is `clgrid.exe` itself, started without a shell. It takes around 30 ms, most of which is Windows starting a process.

A hook reads the event, updates one small JSON file, and exits. Two rules matter most:

- **It never influences Claude Code.** It prints nothing and always exits with 0, even on broken input, so permission prompts behave exactly as they would without clgrid.
- **It never leaves a half-written file.** Updates happen under a lock, through a temporary file and a rename.

A session can wait for several things at once, for example when a subagent asks while another tool runs. Each wait is tracked separately, so one finished tool does not hide another tool's prompt.

## Memory

Every 4 seconds a background thread adds up the memory of each session and its child processes. Windows reuses process IDs, so a process only counts as a child if it started after its parent.

## Source layout

| File | Role |
|---|---|
| `app.rs` | Event loop, keys, dialogs |
| `session.rs` | One Claude Code process in a pseudo-terminal |
| `vtscan.rs` | Finds `Ctrl+Q` and `F12` in the input, and tracks terminal modes in the output |
| `console.rs` | Raw Windows console input and output |
| `hook.rs`, `state.rs` | From hook events to state files |
| `ui.rs` | Layout and drawing, with no input or output of its own |
| `ram.rs`, `profiles.rs`, `toast.rs` | Memory, profiles, notifications |
| `safe_json.rs` | Config edits with backup, for the planned control panel |
