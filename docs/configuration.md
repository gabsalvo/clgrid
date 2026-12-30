# Configuration

clgrid works without any configuration. Its files are in `%LOCALAPPDATA%\clgrid`. Changes apply the next time it starts.

## Profiles

A profile is a name and a Claude Code config folder. clgrid looks for them in this order.

**1. `profiles.json`**, if you create it:

```json
[
  { "name": "claude-work" },
  { "name": "claude-personal", "config_dir": "C:\\Users\\me\\.claude-personal" }
]
```

Without `config_dir`, the profile uses Claude Code's default folder.

**2. Your PowerShell profile.** Functions named `claude-<name>` that set `CLAUDE_CONFIG_DIR` are found automatically:

```powershell
function claude-personal {
    $env:CLAUDE_CONFIG_DIR = "$HOME\.claude-personal"
    claude @args
}
```

clgrid reads the name and the folder. It does not run the function, so anything else in it has no effect. Folders built from variables other than `$HOME` and `$env:USERPROFILE` are skipped.

**3. Otherwise** there is a single profile, `claude`, with the default folder.

## Prompts from plugins

Some plugins ask for approval in a panel of their own. Claude Code has no hook for that, so clgrid can look for text on the session's screen instead. Create `screen-prompts.json`:

```json
[
  ["Deploy Guard", "waiting on your answer"]
]
```

Each inner list is one prompt. A working session counts as waiting while **all** the phrases of a list are visible. Pick phrases that are unlikely to appear in a normal conversation.

## Environment variables

| Variable | Default | Effect |
|---|---|---|
| `CLGRID_RAM_WARN_MB` | `2048` | Memory at which a tile shows `⚠` |
| `CLGRID_NO_TOAST` | not set | Set to anything to turn off Windows notifications |
| `CLGRID_HOME` | `%LOCALAPPDATA%\clgrid` | Where clgrid keeps its files |
| `CLGRID_CLAUDE_EXE` | found on `PATH` | Which `claude.exe` to start |

## Files clgrid writes

| File | Contents |
|---|---|
| `hooks.json` | The hook settings passed to each session |
| `state\` | The status of each running session, including one line of its latest activity |
| `last.json` | Which sessions were open, so they can be resumed |
| `clgrid.lock` | Prevents a second clgrid from starting |

## Uninstall

Delete `%LOCALAPPDATA%\Microsoft\WindowsApps\clgrid.exe` and the folder `%LOCALAPPDATA%\clgrid`. If you installed it with Cargo, run `cargo uninstall clgrid`. Your Claude Code settings were never changed.
