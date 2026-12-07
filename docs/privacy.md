# raum privacy

raum is a local-first, offline-first tool. The app process itself makes
**one** kind of outbound network call: the update check below. Everything
else that touches the network runs as a separate binary you installed and
authenticated yourself — the agent harnesses, and the optional GitHub
integration through the `gh` CLI. raum spawns those as subprocesses the same
way it spawns `git`; it holds no tokens and opens no sockets of its own.

## The updater check

On launch the Tauri updater plugin fetches
`https://github.com/andremonaco/raum/releases/latest/download/latest.json`
(configured at `src-tauri/tauri.conf.json → plugins.updater.endpoints`).
That request:

- GETs a signed JSON manifest (Tauri updater format).
- Contains the raum version, the current OS/arch, and the user-agent string
  the Tauri updater emits. No user content, no session data, no project
  paths, no agent output.
- Goes to GitHub Releases. We don't operate any raum-specific servers.

If you want to disable the updater entirely, delete the `plugins.updater`
block in `tauri.conf.json` before building from source.

## Everything else stays local

- **Terminal output** is streamed from tmux over a control-mode client on your
  local machine and drawn by a native terminal view in the app. It never
  leaves the host.
- **Hook events** travel over a Unix domain socket at
  `~/.config/raum/state/events.sock`. No TCP, no UDP.
- **OpenCode harness** events reach raum through a loopback-only HTTP
  call to `http://127.0.0.1:<port>/event` (SSE) and the matching POST
  reply to `http://127.0.0.1:<port>/permission/:id/reply`. The port is
  discovered from `$OPENCODE_PORT`, the OpenCode lockfile under
  `$XDG_STATE_HOME/opencode/lockfile`, or falls back to the documented
  default `4096`. raum never opens non-loopback sockets for this path.
- **Project / worktree / layout config** lives under `~/.config/raum/`
  (XDG-aware), created with `0700` permissions.
- **Logs** rotate daily into `~/.config/raum/logs/` with 3-day retention.
- **Harness usage** in the sidebar and pane headers reads local harness
  files. These include Claude Code transcripts under `~/.claude/projects`,
  Codex rollouts under `~/.codex/sessions`, OpenCode's usage database
  `~/.local/share/opencode/opencode.db` (opened read-only) and model catalog
  `~/.cache/opencode/models.json`, and the plan fields of `~/.claude.json`.
  The account reader skips e-mail and names. For exact
  plan limits raum runs the harness binaries themselves, like it runs `git`
  and `gh`: a tiny headless `claude -p` (a real, ~700-token model call made
  by Claude Code with your login) and `codex app-server`'s rate-limit read.
  raum opens no connection itself and never fetches prices. Turn them off
  with `usage.claude_probe` / `usage.codex_rate_limits`, or everything with
  `usage.enabled = false`; the opt-in status-line tap
  (`usage.claude_statusline`) only copies JSON locally. See
  [usage.md](usage.md).

Agent harnesses (Claude Code, Codex, OpenCode) talk to their own upstream
services over their own network paths. Those requests are originated by the
harness binary, not by raum. Consult each harness' privacy policy for the
specifics.

## doppel (preview; off until you switch it on, via your harness and gh)

doppel does nothing until you switch it on (onboarding, Settings → doppel,
or `[doppel] enabled = true`). Then raum runs one of your installed harnesses
non-interactively (`claude -p`, `codex exec` or `opencode run`) as a
subprocess — after a session finishes a turn, on a heartbeat, and when you
write to it. raum still opens no socket of its own: the request is made by the
harness binary, with the credentials that harness already has, to the provider
that harness already talks to.

**What the harness is given** as its prompt:

- The project name and root path, worktree paths and branch names.
- A few lines of `git status` and `git log` (changed file names and commit
  subjects — no diffs, no file contents).
- For each running session: its harness, state and last prompt.
- The prompts you submitted and the closing message of each finished agent
  turn since the previous look (each capped at 1 200 characters).
- What the watches reported: titles, severities, package names and URLs of
  open Dependabot alerts and pull requests, titles and authors of pull
  requests waiting on you, names of failing workflows and deployment
  environments, titles and labels of open issues, `cargo audit` / `npm audit`
  findings.
- doppel's ledger, the titles of what it reported before, your standing
  instructions and the last few messages of your conversation with it.
- When it studies a project: the operations commands found in the project's
  Claude Code session transcripts (commands that call `fly`, `kubectl`, `aws`,
  `ssh`, `curl` and similar, with their arguments) and the names of the
  infrastructure files in the repository.
- For dependency research: one package name and version at a time, with up
  to 30 lines of your code that import it. The harness then searches the web
  and fetches pages about that package (registry, changelog, repository).
- The output of the probes you allowed, when it changes (at most 1 500
  characters; lines that look like credentials are dropped first).

With Claude Code and Codex the harness may additionally read files in the
repository through its read-only tools; the stronger agent may also search
the web, in an investigation you click and, unless you set `[doppel]
research_web = false` (or tell doppel in the chat not to), in one doppel
starts on its own. The harness then sends its own search queries, which
may draw on what it read in the project. A headless doppel run cannot write
files or run commands. Code is
only ever changed by a normal, visible harness pane — the one you (or, if you
set *fix* to `auto`, doppel) start in a worktree.

**What doppel runs on your machine.** Probes: read-only commands of
operations CLIs you already have (`kubectl get …`, `fly status …`, a `curl` of
one URL). None runs until you allow it, unless you set *observe* to `auto`;
each is checked against a fixed read-only allow-list and executed without a
shell. They use whatever credentials those CLIs already have. To attribute
usage, raum also reads token counts from the transcripts of sessions started
from doppel.

**What doppel asks GitHub**, through `gh` exactly like the GitHub integration
below: the open Dependabot pull requests and alerts of the repository, pull
requests that involve you, its default branch and recent workflow runs, its
deployments and their latest status, and its open issues. If you enable
`auto_merge_dependabot`, it also runs `gh pr merge` on green Dependabot pull
requests.

The ledger, journal and conversation are kept in a local SQLite database,
`~/.config/raum/state/doppel/doppel.db`. See [doppel](doppel.md).

## GitHub integration (opt-in, via gh)

The pull-request, checks, deployments, releases and merge features are
**off** until two things are true: GitHub's own `gh` CLI is on your `PATH`,
and `gh auth status` reports a logged-in host. Settings → Harnesses →
Prerequisites shows the probe result. If either is missing, raum never
spawns `gh` and the GitHub chrome stays hidden.

When it is on, raum runs `gh` as a subprocess — exactly how it already runs
`git` — and reads the JSON on stdout. The HTTPS request is made by the `gh`
binary with the token `gh auth login` stored in your keychain. raum never
sees, copies or persists that token, and no HTTP client crate is linked into
the app.

**What is sent to GitHub** (as arguments to `gh`, and from there into the
GitHub API):

- The repository owner and name, which `gh` derives from the `origin` remote
  of the worktree it runs in.
- Branch names, pull-request numbers and merge options you pick in the merge
  sheet.
- The text you type into the Spotlight PR search.

**What is never sent:** terminal output, pane or session contents, agent
prompts and replies, file contents, project paths, and your raum config.

**The review gate** (opt-in, Settings → Pull requests) posts nothing to
GitHub itself. Its reviewers are harness
processes (`claude -p`, `codex exec`, …) that raum starts in the worktree; what
they send to their model provider, and what they push to the branch, is
governed by the harness and the flags you give it, exactly as for a harness in
a pane. Transcripts stay in `~/.config/raum/state/review-gate-logs/`.

**Polling cadence.** raum polls, because GitHub offers no client-side push
channel. The rate follows the state: every 10 s while checks or deployments
are still running, every 90 s for a settled open PR, every 2–5 min for
settled deployments and releases, and every 5 min for branches with no PR.
Polling is paused whenever the raum window is unfocused, and runs only for
the active project.

**How to disable it.** Run `gh auth logout`, or uninstall `gh`. The next
probe finds no authenticated host and the integration goes dark; nothing
needs to be reset inside raum.

**GitHub Enterprise.** raum compares the host of your `origin` remote against
the hosts `gh auth status` lists, so an Enterprise host works as soon as
`gh auth login --hostname <host>` succeeds. Worktrees whose remote is not a
host `gh` is logged into are skipped entirely.

## CI-enforced audit

`Notifications` §11.7 integration tests assert that raum performs **no**
outbound network calls during a `waiting`-state notification burst. The
test runs in a network-denying harness in CI.

`crates/raum-core/tests/no_outbound_network.rs` additionally rejects any
direct HTTP dependency (`reqwest`, `hyper`, `octocrab`, …) outside the
updater plugin and the loopback-only OpenCode path. The GitHub integration
adds no crate to that list — it shells out to `gh` instead, so the test is
unchanged.
