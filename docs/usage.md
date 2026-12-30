# Using clgrid

Run `clgrid` in Windows Terminal. The terminals built into code editors may capture some keys.

## Start a session

![The new session dialog](../assets/new-session.png)

1. Press `n`.
2. Pick a profile with the arrow keys. With one Claude Code setup there is only `claude`.
3. Press `Tab` and type or paste a folder. `Ctrl+U` clears the field.
4. Press `Enter`.

The session takes the selected slot, or the first free one. If Claude Code has not seen the folder before, open the tile and answer its trust question.

## Read the grid

| Tile | Meaning |
|---|---|
| `● BUSY` | Claude is working. The line below shows the current tool |
| `WAIT: PERMISSION` | Claude wants to run something |
| `WAIT: QUESTION` | Claude asked you a question |
| `WAIT: SKILL` | A skill, or a plugin's own prompt, needs an answer |
| `WAIT: INPUT` | Something else needs you, such as a form from an MCP server |
| `ANSWERED?` | You pressed an answer key, and Claude Code has not confirmed it yet |
| `IDLE` | Claude finished. The line below is the start of its last message |
| `ERROR` | The turn failed, for example on a rate limit, or the session ended |

The number at the bottom of a tile is the memory of that session and everything it started. `⚠` means it is over the limit, 2 GB by default. The total at the top right covers every Claude Code process on the computer, including those outside clgrid.

**Why `ANSWERED?` exists:** Claude Code reports when a tool finishes, not when you approve it. If you approve a slow command, the tile says `ANSWERED?` until the command ends.

## Open a session and come back

Press the slot's key or click its tile. Everything you type goes to Claude Code unchanged, except `F12`, which brings you back to the grid. `Shift+F12` still reaches the session.

`w` opens the session that has waited longest. Press `F12` and then `w` again for the next one.

## Restart a session

Long sessions can use a lot of memory. Select an idle one with the arrow keys, then press `r` and `y`. clgrid closes it and resumes the same conversation in the same folder. Text you typed but did not send is lost.

`r` refuses to touch a session that is working or waiting. `Shift+R` overrides that, after asking.

## Close and quit

`x` closes the selected session. `q` closes all of them and quits. Conversations stay on disk: clgrid offers to resume the last set the next time it starts, and `/resume` finds them in any Claude Code session.

## Problems

| Problem | Try this |
|---|---|
| `clgrid is already running` | Only one can run at a time. Look for it in another window |
| `claude.exe is not on PATH` | Check that `claude --version` works in the same terminal |
| Leftover characters on the screen | `Ctrl+L`, or `F12` and open the tile again |
| `F12` does nothing | A keyboard may need `Fn+F12`. Also check that no other program uses it |
| A plugin's prompt is shown as `BUSY` | Add its text to [`screen-prompts.json`](configuration.md#prompts-from-plugins) |

Still stuck? [Open an issue](https://github.com/gabsalvo/clgrid/issues/new/choose) with your Windows Terminal and Claude Code versions.
