# Contributing

Bug reports, ideas and pull requests are all welcome. For anything bigger than a fix, please open an issue first so we can agree on the direction.

## Set up

You need Windows and Rust 1.94 or later, with the MSVC build tools.

```powershell
git clone https://github.com/gabsalvo/clgrid
cd clgrid
cargo run
```

## Before you open a pull request

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`tests/e2e.rs` runs the real binary in a pseudo-terminal, with a small stand-in for Claude Code (`tests/support/fake_claude.rs`). If you change keys, hooks or attaching, add a step there.

One ignored test drives the real Claude Code and uses a little of your quota:

```powershell
$env:CLGRID_REAL_CONFIG = "$HOME\.claude"
$env:CLGRID_REAL_FOLDER = "C:\a\folder\you\trust"
cargo test --test e2e real_claude -- --ignored --nocapture
```

## Images

If you change how the grid looks, redraw the images. This needs Python with Pillow, and ffmpeg.

```powershell
cargo test shots -- --ignored
python assets/render.py
```

## Principles

1. **Never act for the user.** No auto-approve, and no keystrokes sent to a session that the user did not type.
2. **Never change the user's Claude Code settings** without asking and making a backup.
3. **Everything fits on one screen.** No scrolling.
4. **Stay small.** Think twice before adding a dependency.
