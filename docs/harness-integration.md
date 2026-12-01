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
   ignores unknown notify payloads.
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
- A reading that matches no rule, or that shows dialog-like text no rule
  recognises, is *uncertain* and changes nothing.

Readings are driven by output, not by a free-running poll: a waiting pane is
read when it draws, a working pane once its output has been quiet for 500 ms.
Idle panes are never read, and a batch of panes costs one tmux invocation.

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
