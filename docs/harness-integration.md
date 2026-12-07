# raum harness integration

raum spawns four kinds of panes: **shell**, **Claude Code**, **Codex**, and
**OpenCode**. The three agent panes (Claude / Codex / OpenCode) each have an
adapter in `raum-core` that handles version detection, event ingestion, and
where required — editing the harness' own config file to install raum's
event hook.

## Event socket + hook scripts

On startup raum binds a Unix domain socket at
`~/.config/raum/state/events.sock` (§7.6). Every spawned harness gets
`RAUM_EVENT_SOCK=<path>` in its environment.

The shell-script dispatchers that talk to that socket are written **per
harness install**, not at startup. Every adapter's
`NotificationSetup::plan()` emits a `SetupAction::WriteShellScript` for
each dispatcher it needs; `SetupExecutor::apply()` drops them under
`~/.config/raum/hooks/` as part of the same atomic plan that writes the
harness config entries referencing them:

| Harness      | Script(s) written                                             |
| ------------ | ------------------------------------------------------------- |
| Claude Code  | `hooks/claude-code.sh`                                        |
| Codex        | `hooks/codex.sh` + `hooks/codex-notify.sh`                    |
| OpenCode     | *(none — notifications arrive live via SSE, see below)*       |

Each script is `0700`, starts with the header comment
`# raum-managed — do not edit; regenerated on launch`, opens
`$RAUM_EVENT_SOCK`, writes exactly one JSON line, and exits. The
`PermissionRequest` path keeps the connection open long enough to
read a decision back (`allow` / `deny` / `ask`) so Claude Code and
Codex can block their own tool call until raum's UI has decided.

If `~/.config/raum/hooks/` is not writable (§7.11), the install plan
reports failed actions in the Harness Health panel; detection for the
affected harness falls back to the silence heuristic.

## Claude Code adapter

raum launches and resumes Claude with `--teammate-mode in-process` so agent
teammates stay in Claude's main terminal UI. In `auto` or `tmux` mode, Claude
can split raum's underlying tmux window: the lead becomes narrower while
raum displays only its output, leaving blank space on the right. An explicit
`--teammate-mode` in the harness's `extra_flags` overrides this default.
This does not change Claude settings outside raum or disable agent teams.
See [Claude's display-mode documentation](https://code.claude.com/docs/en/agent-teams#choose-a-display-mode).

For an existing affected session, inspect `tmux -L raum list-panes -a` and
zoom the lead pane with `tmux -L raum resize-pane -Z -t <lead-pane-id>` if
the window is not already zoomed. This restores its width without stopping
teammates; another split can undo the zoom. The launch default takes effect
when starting or resuming a Claude process with the updated raum build.

`ClaudeCodeAdapter` writes the hook block into the project's
`<project>/.claude/settings.local.json` — the officially-documented
personal, auto-gitignored settings layer. This keeps raum's
machine-specific hook paths out of the repo's shared
`.claude/settings.json`, which is the team-checked-in layer. Prior
raum versions wrote into `settings.json`; the plan now sweeps any
stale raum-managed entries out of both `.claude/settings.json` and
`~/.claude/settings.json` on every install so upgrading is silent.

Every raum-managed entry is tagged with a `_raum_managed_marker`
sentinel. Re-running the install replaces them in place without
touching user-authored entries:

```json
{
  "hooks": {
    "PostToolUse": [
      {
        "_raum_managed_marker": "<raum-managed>",
        "matcher": ".*",
        "hooks": [
          { "type": "command", "command": "/Users/you/.config/raum/hooks/claude-code.sh PostToolUse" }
        ]
      }
    ]
  }
}
```

The install is idempotent and project-scoped: running the plan twice
produces the same file, and two projects' settings coexist without
clobbering each other. Any user-authored entry without the sentinel
is preserved byte-for-byte.

## Codex adapter

raum launches and resumes Codex inline so the conversation is available in
terminal scrollback. To allow fullscreen mode, add
`-c tui.alternate_screen=always` in **Settings → Harnesses → Codex → Extra flags**.
The screen mode takes effect when the Codex process is next started or resumed.

`CodexAdapter` wires three complementary observation channels:

1. **Hooks** (`<project>/.codex/hooks.json`, gated on `[features]
   hooks = true` in `~/.codex/config.toml`). Event-driven; each
   managed entry points at `~/.config/raum/hooks/codex.sh <Event>`.
   Requires Codex ≥ 0.130 — Codex 0.130 renamed the feature flag from
   `codex_hooks` to `hooks` ([openai/codex#20684][rename-pr]) and
   started gating *unmanaged* hooks behind a per-hook `trusted_hash`
   review surface ([openai/codex#20321][trust-pr]); on older builds
   the plan skips the hooks write and leans on the notify script
   below. To keep the `/hooks` review queue empty raum pre-computes
   the same hash Codex uses (`sha256:` + canonical-JSON SHA-256 of
   the normalised `{event_name, matcher, hooks: [Command]}`
   identity, per `version_for_toml` in
   `codex-rs/config/src/fingerprint.rs`) and writes it as
   `[hooks.state."<hooks.json path>:<event>:0:0"].trusted_hash` in
   the managed `config.toml` block — Codex then admits each hook as
   `Trusted` on first launch with no operator action. The released
   hook set raum installs is intentionally coarse: `UserPromptSubmit`
   and `Stop` only. `SessionStart` is deliberately *not* subscribed
   — it would arm the silence heuristic at harness boot and promote
   `Idle → Working` off Codex's TUI startup redraw. `PreToolUse` and
   `PostToolUse` are Bash-scoped and are not used for visible
   session status.

   [rename-pr]: https://github.com/openai/codex/pull/20684
   [trust-pr]: https://github.com/openai/codex/pull/20321
2. **`notify` script** (top-level `notify = [...]` in
   `~/.codex/config.toml`). Codex invokes `codex-notify.sh` with the
   payload as `argv[1]`; the script forwards it to
   `$RAUM_EVENT_SOCK` tagged `source: "notify"`. The current managed
   mapping treats this as a turn-end signal (`agent-turn-complete`) and
   ignores unknown notify payloads. A completion must match the pane's
   Codex thread. When the pane has no thread ID yet, raum checks the
   reported thread's rollout for an interactive CLI session.
3. **OSC 9 scrape**. Codex's TUI emits `\x1b]9;<payload>\x07` on
   approval / turn-complete when `tui.notifications` is enabled; raum
   parses those escapes out of the live PTY byte stream of the attached
   pane. `approval-requested*` drives waiting-state; `agent-turn-complete`
   drives turn-end.

The managed `config.toml` block also enables `tui.notifications = true`
and sets `tui.notification_method = "osc9"` so the attention-needed
signal comes from Codex's supported TUI notification surface rather than
tool-level hooks.

Codex has no replier today: the hook runtime accepts a
`permissionDecision` field, but the upstream enforcement path is not
wired yet. Observation only — click on the notification focuses the
pane and the user answers in Codex's native TUI.

## OpenCode adapter

`OpenCodeAdapter` does **not** install a shell hook. OpenCode exposes
its internal event bus directly over HTTP as a Server-Sent Events
stream (`GET /event`) on the local OpenCode server, so raum subscribes
to that stream in-process via `OpenCodeSseChannel`. Replies (allow /
deny) go back over the same HTTP server through `HttpReplyReplier`.
raum currently keeps the request-scoped compatibility POST
(`/permission/:id/reply`) even though the public docs describe a newer
session-scoped permissions route.

The only disk action in OpenCode's install plan is a
`RemoveManagedJsonEntries` cleanup that strips any stale
`<raum-managed>` entries a previous raum version wrote into the
OpenCode `config.json`. No raum block is installed in the config — the
SSE bus is the live transport.

Port discovery chains
`$OPENCODE_PORT → $XDG_STATE_HOME/opencode/lockfile → 4096`, so
out-of-band tooling can pin the port via env var or a one-line lockfile.

## Agent state machine

Every session moves through `idle → working → waiting → completed` (or
`errored`). Transitions are driven by:

- Hook events delivered through `RAUM_EVENT_SOCK` (Claude Code, Codex).
- SSE events from the OpenCode HTTP server.
- OSC 9 payloads scraped from the live attached-pane PTY stream (Codex).
- Screen readings of the pane itself (all harnesses) — see "Screen readings
  override hooks" below.
- A silence-heuristic fallback: per-harness threshold in ms (default 500;
  overridable via `agent_defaults.silence_threshold_ms`). If the pane has
  been silent longer than the threshold and the harness has no live event
  path, raum falls back to `working → idle` on silence alone.

The waiting-state classifier is payload-aware:

- Claude Code `Notification` only counts as waiting when
  `notification_type` is `elicitation_dialog` (MCP elicitation prompt,
  no synchronous counterpart). `permission_prompt` is a non-blocking
  echo of the synchronous `PermissionRequest` hook that already drives
  waiting, and `idle_prompt` (the prompt has been idle waiting for
  input) is observational — it must not flip a finished pane back to
  waiting. `auth_success` and anything else is ignored.
- Codex `notify` payloads are not treated as generic waiting-state.
- Unknown notifications are ignored rather than being collapsed into
  `waiting`.

### Screen readings override hooks

Hooks report what a harness chose to tell raum. No harness reports a prompt
that was answered or dismissed in its own TUI, and Claude Code leaves the
blocking `PermissionRequest` hook running when that happens. So raum also
reads each harness pane directly (`tmux capture-pane` plus the window title)
and applies one rule: **what is visible on screen overrides what a hook
claimed.**

- A dialog is visible while the machine believes a turn is running →
  `working → waiting`, whether or not any hook fired. The prompt appears in
  the "Needs you" rail as a focus-only row.
- The machine is `waiting`, or a permission request is parked, but two
  consecutive readings show no dialog → parked requests for the session are
  retired (`permission-expired`) and the session leaves `waiting`
  (`→ working` if a turn is visibly running, `→ idle` if the input box is at
  rest).
- Codex draws its working timer (`Working (12s • esc to interrupt)`) while
  raum has the session as `idle` or `completed` → `working`. Only a rule
  marked `turn = true` counts: Codex also spins its title spinner for a
  moment after start-up, with nothing running.
- A reading that matches no rule, or that shows dialog-like text no rule
  recognises, is *uncertain* and changes nothing.

Output schedules readings of waiting panes and of Codex panes marked
`idle` or `completed`. A working pane is read once its output has been
quiet for 500 ms. Each batch costs one tmux invocation.

The rules are data, one file per harness
(`crates/raum-core/src/harness/screen_rules/*.toml`, grammar in
`harness/screen.rs`). A file of the same name in
`<config>/screen-rules/` (`claude-code.toml`, `codex.toml`, `opencode.toml`)
replaces the built-in set at the next launch — a harness rewording a dialog
is a rule edit, not a release. A file that does not compile is logged and
ignored. Two per-harness switches matter:

| Harness | `dialog_shown_while_hook_parked` | `clears_waiting` | Why |
|---|---|---|---|
| Claude Code | yes | yes | Draws its dialog while raum's hook is parked; a parked request with no dialog is stale. |
| Codex | no | yes | Runs the hook *before* drawing its prompt, so an empty screen proves nothing while raum holds the hook. |
| OpenCode | no | no | Its event stream reports both `permission.asked` and `permission.replied`; the screen only adds blockers. |

`RAUM_SCREEN_STATE=off` disables the watcher (hooks-only behaviour). The
latest reading is exposed as `screen` on `agent_list` / `agent_snapshot`
rows. Code: `src-tauri/src/commands/agent/screen.rs` (watcher),
`crates/raum-core/src/harness/screen.rs` (rules engine).

State transitions emit `agent-state-changed` on the Tauri event bus, where
the notifications subsystem (§11), the top-row filters (§8), and the
sidebar agent list (§9) subscribe.

### What the user is asked, in words

Whatever a harness asks for (a parked `PermissionRequest`, a Codex `notify`
approval or OSC 9 line, Claude Code's MCP elicitation, an OpenCode
`question.asked`, a dialog the screen watcher read) reaches the webview as a
`notification-event` with the harness's own payload. One describer,
`frontend/src/lib/harnessRequest.ts`, words it the same way for every harness
and every surface (OS banner, attention toast, "Needs you" rail):
`<Harness> <action>` over one line of detail, under the project's name.

| Asked for | Reads |
|---|---|
| a shell command | Codex wants to run a command · `cargo test` |
| a file edit / patch | Claude wants to edit a file · `src/main.rs` (or "edit 3 files") |
| an MCP tool | Claude wants to use figma · `get_design_context` |
| `AskUserQuestion`, an OpenCode question | Claude has a question · the first question |
| `ExitPlanMode` | Claude wants to exit plan mode · the plan's title |
| MCP elicitation | Claude needs input · its message |
| anything else | Claude wants to use `<tool>`, or Claude needs you |

Only a permission gets Allow / Deny, and only when it has a reply token.
A question or a plan is answered in the harness's own dialog: answering it
from outside would skip the question or approve an unread plan. Its banner,
toast or rail row opens the pane instead.

## Panes follow their agent into a worktree

An agent started in the project root often creates a worktree for the
feature and carries on there. raum moves the harness pane along, so it is
filed under the worktree where the work happens. Two signals, neither tied
to one harness:

- **Working directory.** Every hook payload carries the session's `cwd`.
  When it crosses from one worktree of the project into another (Claude
  Code's `EnterWorktree`, a `cd` the harness keeps), the pane moves there —
  and back when the agent returns. Hooks fired from inside a subagent
  (payload has an `agent_id`) are ignored, so a subagent isolated in its own
  worktree does not drag the pane with it. Harnesses without hook payloads
  (OpenCode) only get the second signal.
- **`raum worktree create`.** Run from a harness pane, the CLI reports the
  new worktree over the event socket and the pane moves into it. The agent's
  own working directory is not changed. `--no-follow` opts out, for an agent
  creating a worktree for someone else.

The move rewrites the session's `worktree_id` in `state/sessions.toml`, so
the pane is restored under the new worktree after a restart. In the window,
a tab sharing its pane is split out into its own pane; the sidebar scope
follows only if the moved pane was the focused one and the scope was pinned
to the worktree it left. Shell panes never move. Code:
`src-tauri/src/commands/terminal/relocate.rs`,
`frontend/src/lib/sessionRelocation.ts`.

## Session references

A session reference lets one agent look at, or talk to, another agent's
conversation — across harnesses.

**Copy.** Click the link button in a harness pane's header, next to the
review button, or right-click the pane (or its tab) → **Copy Session
Reference**. A "Session link" tip flashes under the link button when the
copy went through. The clipboard gets the bare reference:

```
raum://codex/01a230b6-…
```

The reference is built on the harness's own session id (`<harness>` is
`claude-code`, `codex` or `opencode`), not on raum's pane id, so it stays valid
when the pane is re-created and after it is closed. raum records the id when
the harness reports it. Codex panes using the notification fallback get an
id when the first turn finishes.

**Paste.** Paste the line into any other harness pane. The agent resolves it
with the headless `raum session` CLI (the `raum` skill installed into each
harness teaches it):

| Command | What it does |
| --- | --- |
| `raum session show <ref> [--last N \| --all] [--json]` | Print the conversation: user and assistant messages, tool calls as one line each. Last 40 messages by default. Read-only. |
| `raum session send <ref> <text>` | Deliver `<text>` as a prompt to the pane running that session, labelled as coming from another agent with the command to reply. `-` reads the text from stdin. |
| `raum session ref` | Print the calling pane's own reference. |
| `raum session list [--json]` | List the sessions raum is tracking. |

**Where the messages come from.**

- Claude Code — `~/.claude/projects/<project>/<id>.jsonl`.
- Codex — `~/.codex/sessions/<Y>/<M>/<D>/rollout-…-<id>.jsonl`.
- OpenCode — `GET /session/<id>/message` on the pane's pinned port while the
  pane is up, otherwise `opencode export <id>` (`opencode session export <id>`
  on newer releases).

Thinking blocks, tool results, sub-agent sidechains and harness-injected
context are left out.

**How `send` delivers.** `state/sessions.toml` maps the harness session id to
its pane. Claude Code and Codex get a bracketed paste through tmux followed by
Enter; OpenCode gets `POST /tui/append-prompt` + `/tui/submit-prompt`. The
running raum app is not involved, so delivery works from any pane as long as
the target pane is alive.

**Who wrote a prompt.** Before raum puts text into a pane (a `send`, a
command's output sent back, a `!` command, a pane's first prompt such as a
commit brief or a doppel card's launch) it writes a small record under
`state/deliveries/` with the session and a hash of the text. When the
harness reports the prompt, raum matches it to that record, so the prompt is
known to be another agent's, raum's or doppel's. Only a prompt with no record,
submitted with your own Enter in that pane, counts as typed by you. A text
that looks like one of raum's deliveries but has no record, or a prompt
nobody pressed Enter for, is of unknown origin. A record not used within a
day is removed. See `crates/raum-core/src/provenance.rs`.

Submitting is the risky half: in a dialog Enter confirms the highlighted
choice, and in a prompt box it also sends whatever the user had typed. So
`send` reads the target's visible screen and refuses, with nothing submitted:

- when the target's last recorded state is `waiting` (a permission prompt or a
  question is on screen);
- when the screen itself looks like a dialog — a numbered menu with a selection
  glyph, or a confirm/cancel key hint. This covers what the recorded state
  cannot: it lags the pane by the store's write debounce, and it knows nothing
  of update offers, trust dialogs or pickers;
- when the message does not show up in the prompt box within 2.5 s (a modal
  ignores inserted text, so seeing it is the positive signal that a prompt box
  has focus);
- when the message shares the prompt box with other text — a draft the user
  has not sent. The message is backspaced out again so the draft is left as it
  was.

Each message is bracketed by `[raum-msg-<id> …` and `[/raum-msg-<id>]`; those
two markers are what `send` looks for on screen.

`raum session` reads `state/sessions.toml` strictly read-only. Unlike the app
it never quarantines a file it cannot parse — the `raum` on `PATH` may be a
different build from the running app — and reports the parse error instead.

On macOS the `raum` command on `PATH` is a launcher script. It runs
`raum worktree …` and `raum session …` in the foreground so their output and
exit code reach the caller; everything else still opens the app detached.

## Suggested commands

Agents often end a turn by asking the user to run commands themselves (Claude
Code writes `! <command>`, Codex and OpenCode a fenced shell block). When a
turn ends with commands, each one gets a small terminal button right after it
in the agent's terminal.

The first click on an agent's buttons opens a menu of where to run the
command, so a stray click runs nothing. The menu shows the command as a shell
line (`$ git status`, cut short with "…"; hover it for the full text) and
under it "Run in" with two icon buttons: the agent's logo and a terminal.
Choosing one runs the command, and raum keeps that choice for the agent: from
then on a click runs the command there directly, and the button's tip says
where. A right-click opens the menu again to change it. The choice is saved with the layout, so it outlives a restart.

- **The agent's logo** sends it to the harness's own shell escape (`!`), so
  the agent sees the output. raum checks for an empty composer, confirms
  shell mode, and verifies the invocation before submitting. The button is
  greyed out, with the reason under it, while the agent is working or waiting
  for an answer, and for a command that asks for input on a terminal
  (`sudo`, a login). It also
  refuses to type into a dialog or a draft. If the pane is too narrow to
  verify the invocation, widen it or run the command in a terminal.
- **The terminal** opens a shell pane below the agent, in the same
  worktree, and types the command at its prompt, as if you had typed it. The
  pane stays an ordinary shell: the command is in its history, and you can
  answer prompts such as `sudo` there. The agent's next commands are typed
  into the same pane while its shell waits at its prompt. raum tells that
  from the process in front and from bracketed paste, which zsh, fish and
  bash 5 switch on only while their line editor waits for input. Whatever is
  typed at the prompt is cleared first (Ctrl-E Ctrl-U; zsh, bash and fish
  keep it in their kill ring). A command for a pane that is busy, or whose
  shell exited, opens another pane, which takes over as the agent's terminal.

Commands run only from their button; there is no keyboard shortcut. A
double-click runs a command once.

**What counts.** raum reads the turn's final reply from the Claude Code or Codex
Stop payload, the Codex completion notification, or OpenCode's session server.
A reply raum did not see end (it started since: a restart, an update) is read
from the harness's own transcript when the pane comes up: Claude Code's and
Codex's session files, OpenCode's session store. That needs the harness's
session id, which raum learns from the session's hooks; a session without one
gets no buttons until its next turn ends.

- Shell fences such as `bash`, `sh`, `zsh` and `fish` preserve the shell source.
  Simple standalone lines get a button each. Blocks with continuations,
  heredocs, compound commands, or uncertain boundaries stay together, with
  one button after their first line.
- Transcript fences such as `console` and `shell-session` contribute their
  prompt and continuation lines.
- Inline code and non-shell fences can contain explicit `! <command>` suggestions.

At most 50 commands are taken from a reply. Through the agent's `!`, a fenced
script runs with its named interpreter when available, and generic shell
suggestions use zsh. Multiline source reaches its interpreter, or the shell
pane's prompt, with newlines and quoting intact.

**Where the button goes.** The native grid looks for each command's first line
in what the terminal shows. It takes the newest occurrence and follows a
command the harness wrapped onto the next rows. It places the button one cell
after the command's text. When raum runs a command through the agent's `!`, it
shows it as `raum$ <command>` above the output; the button stays on the
reply, not on that line. A command that has scrolled out of view has no
button until it is back. The buttons go away when the agent starts working
again.

Code: `crates/raum-core/src/suggested_commands.rs` (the parser),
`src-tauri/src/commands/agent/suggest.rs` (turn ends, the transcript
fallback, both routes), `src-tauri/src/commands/agent/command_run.rs` (the
`!` script, typing at a shell's prompt), `src-tauri/src/prompt_delivery.rs`
(screen-checked typing into the agent, shared with `raum session send`),
`frontend/src/lib/suggestedCommands.ts` (the commands per session, a press,
running them), `frontend/src/components/terminal-grid/command-menu.tsx`
(the menu), `native/RaumTerm/Sources/RaumTerm/SuggestedCommands.swift` and
`GridView+Commands.swift` (finding them on screen, the buttons).

## Missing-binary + minimum-version handling

On spawn raum probes the harness binary (`<harness> --version`). If the
binary is absent on `PATH`, raum fires a non-blocking notification with
install instructions and **does not create** a tmux session (§7.9). If the
version is below the adapter's hard-coded minimum, raum fires a
non-blocking warning toast and spawns anyway (§7.10).

## Uninstalling the hooks

To remove raum's hooks from a harness config cleanly:

1. Quit raum.
2. Open the harness' config file (e.g. `<project>/.claude/settings.local.json`).
3. Delete the `"<raum-managed>"` key, the `"</raum-managed>"` key, and
   every entry between them. For comment-based configs (YAML/TOML), delete
   the `# <raum-managed>` line, the `# </raum-managed>` line, and
   everything between them.
4. Delete `~/.config/raum/hooks/` if you want to drop the scripts too.

raum never writes to any config file it didn't install, and never deletes
a file it didn't create.
