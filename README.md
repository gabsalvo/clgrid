<p align="center">
  <img src="assets/banner.png" alt="clgrid. Every Claude Code session. One screen. Zero scrolling.">
</p>

<p align="center">
  <a href="https://github.com/gabsalvo/clgrid/stargazers"><img src="https://img.shields.io/github/stars/gabsalvo/clgrid?style=flat&color=ffd646" alt="GitHub stars"></a>
  <a href="https://github.com/gabsalvo/clgrid/actions/workflows/ci.yml"><img src="https://github.com/gabsalvo/clgrid/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="https://github.com/gabsalvo/clgrid/releases/latest"><img src="https://img.shields.io/github/v/release/gabsalvo/clgrid?label=release&color=3fb950" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-58a6ff" alt="MIT license"></a>
</p>

<p align="center">
  <a href="#get-started">Get started</a> ·
  <a href="#keys">Keys</a> ·
  <a href="docs/usage.md">Full guide</a> ·
  <a href="docs/configuration.md">Configuration</a> ·
  <a href="docs/how-it-works.md">How it works</a>
</p>

You start a few Claude Code sessions. One of them asks for permission. You find out twenty minutes later, in the ninth tab.

**clgrid replaces those tabs with one screen.** You start your Claude Code sessions inside it, up to 12, and each one gets a tile. When a session needs you, its tile turns yellow. Open it, answer, and go back to the grid.

<p align="center">
  <img src="assets/demo.gif" alt="Twelve sessions on a grid. Two of them turn yellow while they wait for an answer.">
</p>

## Get started

You need Windows, [Windows Terminal](https://aka.ms/terminal) and [Claude Code](https://code.claude.com/docs), already signed in.

### 1. Install it

Paste this into PowerShell:

```powershell
Invoke-WebRequest https://github.com/gabsalvo/clgrid/releases/latest/download/clgrid.exe -OutFile "$env:LOCALAPPDATA\Microsoft\WindowsApps\clgrid.exe"
```

That folder is already on your `PATH`, so there is nothing else to set up. The file is not code-signed, so Windows may ask you to confirm the first run.

### 2. Open the grid

```powershell
clgrid
```

You see 12 empty tiles. Use this window instead of opening `claude` in separate tabs. Sessions you already have open elsewhere do not appear here.

### 3. Start a session

Press `n`. Press `Tab`, type or paste your project's folder, and press `Enter`.

<p align="center">
  <img src="assets/new-session.png" alt="The new session dialog, with a profile list and a folder field" width="760">
</p>

### 4. Give it work

Press `1` to open the first tile. This is normal Claude Code, full screen, so type your request as usual.

Press **`Ctrl+Q`** to go back to the grid. Claude keeps working. Repeat steps 3 and 4 for your other projects.

### 5. Answer when a tile turns yellow

Press **`w`**. It opens the session that has waited longest. Answer it the way you always do, then press `Ctrl+Q`.

**That is the whole loop: `n` to start, `Ctrl+Q` to step back, `w` to answer.**

## Keys

| Key | What it does |
|---|---|
| `1`–`9` `0` `a` `b` | Open that slot full screen. Clicking a tile works too |
| `Ctrl+Q` or `F12` | Back to the grid. The session keeps running |
| `w` | Open the session that has waited longest. Press again for the next one |
| `n` | New session |
| `r` | Restart the selected idle session in the same conversation |
| `x` | Close the selected session |
| `Ctrl+L` | Redraw, inside a session |
| `?` | Help |
| `q` | Quit, after asking |

## What the tiles mean

<p align="center">
  <img src="assets/grid.png" alt="The grid, with busy, waiting, idle and failed sessions">
</p>

| You see | It means | What to do |
|---|---|---|
| Yellow border, `WAIT: …` | Claude needs an answer | Press `w` |
| `● BUSY` | Claude is working | Nothing |
| `IDLE` | Claude finished | Open it and read the result, or give it more work |
| Red, `ERROR` | The turn failed, or the session ended | Open it. If it has ended, `r` starts it again |
| `⚠` next to the memory | The session uses more than 2 GB | Press `r` when it is idle |

The images on this page are clgrid's real interface, drawn with made-up sessions.

## Why you might like it

- **Everything is visible at once.** 12 fixed slots, no scrolling and no tabs. Slot 3 is always slot 3.
- **Waiting sessions are hard to miss.** They get a yellow border, a place in the strip at the top, and a Windows notification.
- **It is the real Claude Code.** Opening a tile gives you the actual session, full screen, with every key, prompt and dialog intact.
- **It never answers for you.** clgrid has no auto-approve. Its hooks print nothing and return no decision.
- **Your Claude settings stay untouched.** Hooks are passed at launch with `--settings`, so there is nothing to clean up later.
- **It is small.** One native binary of about 1 MB, using about 9 MB of RAM. No server, no Electron, no telemetry.
- **It shows where your RAM went.** Memory per session and in total. Press `r` to restart a bloated idle session in the same conversation.
- **It works with several profiles.** Sessions with different `CLAUDE_CONFIG_DIR` folders sit side by side, each clearly labelled.

## Do I need this?

Claude Code has its own [agent view](https://code.claude.com/docs/en/agent-view) (`claude agents`), and it is good. It keeps background sessions alive after you close it, which clgrid does not.

Try clgrid if you want a fixed grid instead of a list, ordinary interactive sessions, memory use per session, or several profiles on one screen.

## Build it yourself

With Rust 1.94 or later and the MSVC build tools:

```powershell
cargo install --git https://github.com/gabsalvo/clgrid
```

## Good to know

clgrid is young. As of this version:

- It runs on Windows only. It is developed on Windows 11, in Windows Terminal.
- Closing clgrid ends its sessions. It offers to resume them the next time you start it.
- It shows only the sessions it started.
- Tests cover the layout with all 12 slots full, but live use so far has been with two sessions. Reports from bigger grids are very welcome.

## Roadmap

- [ ] Control panel for plugins, skills, agents and MCP servers
- [ ] Finding helper processes left behind by closed sessions
- [ ] macOS and Linux

Have an idea? [Open an issue](https://github.com/gabsalvo/clgrid/issues/new/choose). Want to build one? Start with [CONTRIBUTING.md](CONTRIBUTING.md).

## Star history

If clgrid saves you from one more forgotten permission prompt, a ⭐ helps other people find it.

<a href="https://star-history.com/#gabsalvo/clgrid&Date">
  <img src="https://api.star-history.com/svg?repos=gabsalvo/clgrid&type=Date" alt="Star history chart" width="600">
</a>

## License

[MIT](LICENSE). clgrid is an independent project. It is not affiliated with or endorsed by Anthropic. Claude is a trademark of Anthropic.
