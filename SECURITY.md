# Security

Please report security problems privately, through [GitHub's private reporting](https://github.com/gabsalvo/clgrid/security/advisories/new), not in a public issue.

Problems that matter most here:

- anything that makes clgrid answer a prompt or type into a session by itself
- terminal output from one session that can affect clgrid or another session
- clgrid reading credentials, or writing session content somewhere unexpected

What to know:

- clgrid makes no network requests of its own.
- It never reads Claude Code's credentials.
- Its state files hold one line of recent activity per session, such as a command. They are in your user folder and are deleted when the session closes or clgrid next starts.
