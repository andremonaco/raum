# raum configuration reference

Every raum setting lives in a TOML file under `~/.config/raum/` (XDG-aware,
created with `0700` permissions on first launch). This page documents every
key, every default, and every accelerator action.

- [`config.toml`](#configtoml) — user-global settings.
- [`projects/<slug>/project.toml`](#projectsslugprojecttoml) — per-project
  registration.
- [`.raum.toml`](#raumtoml) — optional, committed repo-level overrides.
- [`keybindings.toml`](#keybindingstoml) — accelerator overrides.
- [Action reference](#action-reference) — every accelerator action name.

Path-pattern grammar and the hydration manifest shape are summarised at the
end.

---

## `config.toml`

Top-level primitives, followed by nested tables. Missing keys fall back to
the defaults below; unknown keys are preserved on round-trip and logged at
INFO.

```toml
onboarded  = false      # flipped to true on wizard finish / skip (§13.2)
multiplexer = "tmux"    # only "tmux" is supported today

[worktreeConfig]
pathPattern       = "{parent-dir}/{base-folder}-worktrees/{branch-slug}"
branchPrefixMode  = "none"          # "none" | "username" | "custom"
# branchPrefixCustom  = "feat/"      # required when branchPrefixMode = "custom"

[notifications]
# sound = "/System/Library/Sounds/Glass.aiff"  # optional; OS sound or custom path (§11.5)
notifications_hint_shown = false   # set true after the "permission denied" banner

[sidebar]
width_px  = 280
collapsed = false

[terminals]
auto_dock_inactive      = false     # dock tabs idle for auto_dock_inactive_days
auto_dock_inactive_days = 1
disclaim_tcc_responsibility = false # macOS TCC; see "macOS App Data prompts"

[usage]                              # see docs/usage.md
enabled                   = true
warn_percent              = 80
claude_probe              = true
claude_probe_minutes      = 10
codex_rate_limits         = true
codex_rate_limits_minutes = 3
claude_statusline         = false
# [usage.claude-code]
# five_hour_usd = 20.0
# weekly_tokens = 500000000
# [usage.prices."gpt-6.2-sol"]
# input = 2.0
# output = 10.0
# cache_read = 0.1

[keybindings]
# overrides is an action-name -> accelerator map; see "keybindings.toml" below.
[keybindings.overrides]
# "global-search" = "CmdOrCtrl+K"

# Absent until you touch Settings → Pull requests.
# [pull_requests.review_gate]
# enabled         = true
# rerun_on_push   = true
# timeout_minutes = 30
#
# [[pull_requests.review_gate.reviewers]]
# id      = "ship"
# label   = "Ship"
# role    = "ship"            # reviews, fixes, pushes
# enabled = true
#
# [[pull_requests.review_gate.reviewers]]
# id      = "second-opinion"
# label   = "Second opinion"
# role    = "review"          # read-only
# enabled = true
```

### Key table

| Key                                       | Default                                                          | Meaning |
| ----------------------------------------- | ---------------------------------------------------------------- | ------- |
| `onboarded`                               | `false`                                                          | Wizard has completed or been skipped (§13.2). |
| `multiplexer`                             | `"tmux"`                                                         | Only tmux is supported. |
| `worktreeConfig.pathPattern`              | `"{parent-dir}/{base-folder}-worktrees/{branch-slug}"`           | Template for new worktrees (see [Path patterns](#path-patterns)). |
| `worktreeConfig.branchPrefixMode`         | `"none"`                                                         | `none` / `username` / `custom`. |
| `worktreeConfig.branchPrefixCustom`       | _unset_                                                          | Required when `branchPrefixMode = "custom"`. |
| `notifications.sound`                     | _unset_                                                          | Path to an audio file played on `waiting`. Settings UI offers a dropdown of OS-bundled sounds (`/System/Library/Sounds/*.aiff`) or a custom path (§11.5). |
| `notifications.notifications_hint_shown`  | `false`                                                          | Marks the one-time in-app banner as shown. |
| `sidebar.width_px`                        | `280`                                                            | Persisted drag width (§9.7). |
| `sidebar.collapsed`                       | `false`                                                          | Persisted collapse toggle. |
| `terminals.auto_dock_inactive`            | `false`                                                          | Dock a terminal/harness tab with no activity in the threshold window. |
| `terminals.auto_dock_inactive_days`       | `1`                                                              | Days of inactivity before a tab is auto-docked (min 1). |
| `terminals.disclaim_tcc_responsibility`   | `false`                                                          | macOS only. Birth the tmux server with its TCC responsibility disclaimed — see [macOS App Data prompts](#macos-app-data-prompts). |
| `terminals.restart_server_on_next_launch` | `false`                                                          | Written by raum, not by hand. One-shot: set when the user accepts the tmux-server restart prompt, consumed at the next launch. Removed at 0.2.0. |
| `terminals.server_restart_hint_dismissed` | `false`                                                          | Written by raum, not by hand. Set when the user dismisses that prompt for good. Removed at 0.2.0. |
| `keybindings.overrides`                   | `{}`                                                             | Accelerator overrides; see below. |
| `commit.harness`                          | _unset_                                                          | Harness the sidebar "Commit & push" button spawns (`claude-code` / `codex` / `opencode`). Unset = first installed. |
| `commit.<harness>.model` / `.effort`      | _unset_                                                          | Model and effort the commit agent runs for that harness (`commit.claude-code`, `commit.codex`, `commit.opencode`). Unset = raum's cheap tier: Claude `haiku` effort `low`, Codex `gpt-5.6-luna` reasoning `low`, OpenCode its default. A `--model` in that harness's `extra_flags` wins. |
| `doppel.enabled`                          | `false`                                                          | doppel (preview), the background agent that watches every project. Its keys may still change. On by default; set `false` to turn it off. See [doppel](doppel.md). |
| `doppel.harness`                          | _unset_                                                          | Harness triage runs on. Unset = the project's `agent_defaults.default`, else the first installed. |
| `doppel.<harness>.model` / `.effort`      | _unset_                                                          | Triage model per harness. Unset = Claude `claude-haiku-5-5`, Codex `gpt-6-luna` reasoning `medium`, OpenCode its own default (research scouts only run on a pinned one). |
| `doppel.strong.harness` / `.model` / `.effort` | _unset_                                                     | The stronger agent doppel dispatches. Unset = the triage harness on its own default model. |
| `doppel.max_open`                         | `5`                                                              | Maximum live items per project. |
| `doppel.quiet_secs`                       | `45`                                                             | Quiet time after a finished turn before doppel looks. |
| `doppel.plan_ceiling_percent`             | `85`                                                             | doppel stops its routine work when this much of your plan is in use, as the harness reports it. `0` = never back off. |
| `doppel.daily_budget_cents`               | `0`                                                              | US cents doppel may spend per rolling 24 h across all projects, counted from the cost its runs and the sessions it started report. Once spent, nothing it starts on its own runs; what you ask for still does. `0` = no limit. |
| `doppel.heartbeat_minutes`                | `30`                                                             | Minutes between watch polls per project. `0` disables the heartbeat. |
| `doppel.ideas_days`                       | `0`                                                              | Days between timed improvement-idea looks by the stronger agent. `0` = never. |
| `doppel.daily_run_cap`                    | `96`                                                             | Triage looks per rolling 24 h, shared by all projects and split equally between those doppel is on for. |
| `doppel.daily_scout_cap`                  | `12`                                                             | Cheap online research scouts per rolling 24 h across all projects. `0` switches dependency research off. |
| `doppel.daily_strong_cap`                 | `6`                                                              | Stronger-agent investigations per project per rolling 24 h. |
| `doppel.research`                         | `"ask"`                                                          | May doppel dispatch a read-only investigation: `auto` / `ask` / `off`. |
| `doppel.research_web`                     | `true`                                                           | May an investigation doppel starts on its own search and read the web: `true` / `false`. Its report then counts as outside text, so no fix of that card starts on its own and the fix's push waits for a click. `false` keeps it to the project. One you click always uses the web. Telling doppel in the chat ("don't search the web on your own") writes `false`; no message writes `true`. A committed `.raum.toml` may set `false`, never `true`. |
| `doppel.fix`                              | `"ask"`                                                          | May doppel dispatch a fix into a worktree: `auto` / `ask` / `off`. |
| `doppel.push`                             | `"ask"`                                                          | May raum push a fix doppel committed and open its pull request without asking: `auto` / `ask` (one question per fix) / `off` (raum pushes none). Under `auto` it still asks for a fix based on outside text, with the review gate off, and for one that changes CI, publishing, what agents read, git hooks or doppel's own files. |
| `doppel.observe`                          | `"ask"`                                                          | May doppel run the read-only probes it proposes against the project's infrastructure: `auto` / `ask` (each probe is allowed once) / `off`. |
| `doppel.auto_merge_dependabot`            | `"off"`                                                          | Merge green Dependabot PRs: `off` / `patch` / `minor`. |
| `doppel.banners`                          | `true`                                                           | One OS banner when something urgent (a risk, or a card in review, ship or operate) arrives while raum is in the background. Never while raum is focused; also off when `notifications.notify_banner_enabled` is `false`. |
| `doppel.instructions`                     | `[]`                                                             | Standing instructions for every project. |
| `doppel.muted`                            | `[]`                                                             | Watches switched off in every project (`ideas`, `sessions`, `pull_requests`, `ci`, `dependabot_prs`, `security_alerts`, `audit`, `deployments`, `issues`, or a `custom.<name>` / `routine.<name>` id). |
| `[[doppel.watches]]`                      | _none_                                                           | Custom watches for every project: `name`, `command` (one read-only command that passes the probe check), `every_minutes` (default `60`, min `5`), `report` (`failure` / `change`), `stage`, `outside_written` (default `true`). See [doppel → Custom watches](doppel.md#custom-watches). |
| `[[doppel.routines]]`                     | _none_                                                           | Routines for every project: `name`, `schedule` (`every 6 hours`, `daily at 9`, `weekdays at 9:30`, `mondays at 17`, …), `instruction`, `stage` (default `plan`). Each due routine costs one look. See [doppel → Routines](doppel.md#routines). |
| `usage.enabled`                           | `true`                                                           | Read harness usage from local transcript files and show it in the sidebar. See [usage.md](usage.md). |
| `usage.warn_percent`                      | `80`                                                             | Percent of a budget or plan window at which the readout turns to a warning (1–100). |
| `usage.claude_probe`                      | `true`                                                           | Read Claude Code's exact plan windows with a tiny headless run (`rate_limit_event`; ~700 tokens, counted in the readout). Skipped for API-key logins. See [usage.md](usage.md). |
| `usage.claude_probe_minutes`              | `10`                                                             | Minimum minutes between probes (min 5); probes run only while focused, after a Claude turn or without a fresh reading, or on refresh. |
| `usage.codex_rate_limits`                 | `true`                                                           | Read Codex plan windows / spend limit / credits via `codex app-server` (no model call). |
| `usage.codex_rate_limits_minutes`         | `3`                                                              | Minimum minutes between Codex reads (min 1). |
| `usage.claude_statusline`                 | `false`                                                          | Opt-in: launch Claude Code panes with a status-line tap (exact per-chat context fill, free plan readings); your user-level status line is chained. |
| `usage.<harness>.{five_hour,daily,weekly}_{tokens,usd}` | _unset_                            | Soft budget per harness (`usage.claude-code`, `usage.codex`, `usage.opencode`) for the rolling 5 h, the local calendar day, or the rolling 7 days. Tokens = input + output + cache writes (cache reads excluded); USD includes everything at list price. raum warns; it never stops a session. |
| `usage.prices."<model>"`                  | _unset_                                                          | Price override in USD per million tokens: `input`, `output`, optional `cache_read`, `cache_write`, `cache_write_1h`. Wins over the built-in estimate table. |

### `[pull_requests.review_gate]`

The automatic review a branch must pass before `gh pr create` in a raum pane
opens its pull request, and before raum lets a pull request merge — see
[Review gate](./github-integration.md#review-gate). Edited through Settings →
Pull requests. The run before the pull request needs no GitHub integration;
the safety net for pull requests opened elsewhere does.

| Key                | Default | Meaning |
| ------------------ | ------- | ------- |
| `enabled`          | `false` | Review each branch before `gh pr create` in a raum pane opens its pull request (and any pull request that skipped that), and block the merge until the review passes. |
| `enabled_at_unix`  | _unset_ | Written by raum when the gate is switched on. Pull requests opened before this moment are exempt. |
| `rerun_on_push`    | `true`  | Review again when new commits reach an already reviewed pull request. |
| `timeout_minutes`  | `30`    | Per-reviewer time limit (1–1440). A reviewer past it is stopped and the gate fails. |
| `reviewers`        | `ship`, then `second-opinion` | Run in order, on whichever harness is installed. An empty list means nothing is gated. |

Each `[[pull_requests.review_gate.reviewers]]` entry:

| Key       | Meaning |
| --------- | ------- |
| `id`      | Unique, stable name; also names the log file. |
| `label`   | What the UI and the commit status call it. |
| `role`    | `ship` (review, fix, commit, push) or `review` (read-only). Default `review`. |
| `harness` | Optional: `claude-code`, `codex` or `opencode`. Unset = automatic — the first installed harness no earlier reviewer of the run uses. |
| `prompt`  | Optional. Unset = raum's built-in instructions for the role, identical on every harness. Custom text may use `{number}`, `{title}`, `{url}`, `{branch}`, `{base}`. |
| `flags`   | Optional. Unset = raum's built-in permissions for that harness and role. A custom string replaces them and is appended to `claude -p` / `codex exec` / `opencode run`; `{git-dir}` expands to the repository's `.git` directory. The review of a doppel fix that waits for your Allow always runs raum's read-only permissions instead. |
| `enabled` | `false` keeps the entry but skips it. |

Internal constants (not exposed as keys, documented here for reference):

| Constant                         | Value    | Purpose |
| -------------------------------- | -------- | ------- |
| `QUIET_MS` (raum-tmux)           | `4`      | Coalescer quiet-gap flush: ship a batch once output pauses this long (§3.3). |
| `MAX_HOLD_MS` (raum-tmux)        | `16`     | Coalescer max-hold cap: bound latency for output that never goes quiet (§3.3). |
| `FLUSH_BYTES` (raum-tmux)        | `131072` | Coalescer size-triggered flush threshold (§3.3). |
| `DEFAULT_SILENCE_THRESHOLD_MS`   | `10000`  | Silence-heuristic fallback, per-harness overridable (§7.7). |
| `TMUX_HISTORY_LIMIT`             | `100000` | tmux `history-limit` of every raum session: the deepest history a terminal can load back (§3.8). |

### macOS App Data prompts

On macOS Sequoia and later, reading another app's container
(`~/Library/Containers/…`, `~/Library/Group Containers/…`,
`~/Library/Application Support/<other app>/…`) triggers a *"… would like to
access data from other apps"* dialog. Plenty of ordinary tooling does this —
`docker` reaches into Docker Desktop's container, `pulumi` walks several app
dirs for credentials and plugins.

macOS charges that access to the **responsible process**, not to the process
that performed it. Every shell in a pane, and everything it runs, descends from
the one `-L raum` tmux server, so that server's responsibility is what the
prompt names.

By default raum leaves responsibility with **raum.app**. Its Developer-ID
signature is a stable identity, so a single *Allow* is remembered — and the
prompts stop entirely once raum is ticked in **System Settings ▸ Privacy &
Security ▸ Full Disk Access**, which covers every pane at once.

Setting `terminals.disclaim_tcc_responsibility = true` opts into the behaviour
of standalone terminal emulators (iTerm2, WezTerm, Ghostty): the server
disclaims and becomes its own responsible process, keeping grants earned by
shell commands off raum.app's identity. The trade-off is real — prompts then
name `tmux`, and a Homebrew tmux is ad-hoc signed at a version-pinned Cellar
path, so TCC has nothing durable to attach the decision to and asks again and
again. Grant Full Disk Access to the tmux binary itself if you use this mode,
and re-add it after every `brew upgrade tmux`.

Opting in also sets `exit-empty off` on the raum socket. That is required, not
incidental: a session-less tmux server exits the instant the client that
birthed it detaches, so the disclaimed server would die before the first
`new-session` reached it and the session would land on a second,
non-disclaimed server — silently undoing the whole thing. The visible effect is
that the raum tmux server stays resident after its last session is killed.

The setting is read once at app launch and applied when the tmux server is
**born**, so changing it needs both: relaunch raum, and start from a cold
socket (`tmux -L raum kill-server`, which ends every live session). Editing
`config.toml` on its own changes nothing.

---

## `projects/<slug>/project.toml`

Written by `project_register`. Never contains paths outside
`~/.config/raum/projects/<slug>/`.

```toml
slug              = "acme"
name              = "Acme"
root_path         = "/Users/you/src/acme"
color             = "#7dd3fc"      # pseudo-random palette pick on register
in_repo_settings  = false          # flipped true if .raum.toml was detected

[hydration]
# mode  = "manual"  # default "auto": every gitignored path is carried over
copy    = []    # files / dirs copied into new worktrees
symlink = []    # files / dirs symlinked (win over duplicates in `copy`)
# exclude = []  # auto mode: gitignored paths to leave out

[worktree]
pathPattern       = "{parent-dir}/{base-folder}-worktrees/{branch-slug}"
branchPrefixMode  = "none"

# Optional executable scripts that run around worktree creation.
# Default timeoutSecs is 300 (5 min); 0 disables the timeout.
# [worktree.hooks]
# preCreate   = "scripts/pre-worktree.sh"
# postCreate  = "scripts/post-worktree.sh"
# timeoutSecs = 300

[agent_defaults]
# default = "claude-code"
# [agent_defaults.silence_threshold_ms]
# claude-code = 500

# doppel for this project only; every key optional, unset keys inherit
# `[doppel]` from config.toml. Lists add to the global ones.
# [doppel]
# enabled               = false      # cannot switch on what is off globally
# paused                = true
# max_open              = 3
# quiet_secs            = 90
# heartbeat_minutes     = 60
# ideas_days            = 0
# daily_strong_cap      = 2
# research              = "auto"     # "auto" | "ask" | "off"
# research_web          = false      # investigations it starts here read only the project
# fix                   = "ask"
# observe               = "ask"
# auto_merge_dependabot = "patch"    # "off" | "patch" | "minor"
# harness               = "codex"
# instructions          = ["Every migration needs a rollback."]
# muted                 = ["issues", "custom.staging-health"]
# [doppel.claude-code]                # also codex / opencode
# model = "claude-haiku-5-5"
# [doppel.strong]
# model = "gpt-6.2-sol"
# [[doppel.watches]]
# name = "staging health"
# command = "curl -fsS -m 5 https://staging.example.com/healthz"
# [[doppel.routines]]
# name = "morning deploy check"
# schedule = "weekdays at 9"
# instruction = "Check that last night's staging deploy is green."
```

Defaults mirror `config.toml` for the `worktree` table. `[doppel]` is
read leniently: a value of the wrong type is ignored with a warning, the
rest still applies. raum itself only ever writes `doppel.muted` here (from
Settings → doppel), merging into the file and keeping your comments. See
[doppel → Per-project settings](doppel.md#per-project-settings). The `color` default
is a palette pick (not a fixed hex) so tabs stay visually distinct on the
top row.

---

## `.raum.toml`

Committed, repo-level overrides. Deep-merges over `project.toml`. Allowed
top-level keys:

```toml
[hydration]
# Automatic by default; these only adjust single paths.
exclude = ["tmp"]
symlink = [".cache/models"]

[worktree]
pathPattern      = "../{base-folder}-trees/{branch-slug}"
branchPrefixMode = "username"

[worktree.hooks]
preCreate  = "scripts/pre-worktree.sh"
postCreate = "scripts/post-worktree.sh"

[agent_defaults]
default = "claude-code"

# doppel for everyone who opens the repository. A committed file is
# outside-written input: it may only make doppel do less.
[doppel]
research     = "ask"                  # may lower, never raise
muted        = ["issues"]
instructions = ["We deploy from main only."]

[[doppel.watches]]                    # runs only after each user allowed it once
name    = "staging health"
command = "fly status -a acme-staging"

[[doppel.routines]]                   # fires only after each user allowed it once
name        = "weekly dependency check"
schedule    = "mondays at 9"
instruction = "Check whether any direct dependency has a security release out."
```

In `[doppel]` a committed file may switch doppel off or pause it, lower
`research` / `fix` / `observe` / `auto_merge_dependabot`, switch
`research_web` off, lower `max_open`
and `daily_strong_cap`, make `quiet_secs` / `heartbeat_minutes` /
`ideas_days` longer, add `instructions` and `muted`, and declare
`watches` and `routines`. Raising anything above the user's own
`config.toml` / `project.toml`, and `harness`, `[doppel.<harness>]` and
`[doppel.strong]`, are ignored and listed in Settings → doppel. Each declared watch
and routine waits until the user allowed it once; the answer is stored
locally under a hash of its command, so a changed command asks again. See
[doppel → Consent](doppel.md#consent-what-a-committed-file-declares).

Unknown keys at the top level are tolerated and logged at INFO (§2.6).
raum only writes to `.raum.toml` when `in_repo_settings = true` is set on
the project.

---

## `keybindings.toml`

Action-name to accelerator string overrides. Invalid accelerators and
unknown actions are logged (WARN) and dropped; the default keymap stays in
place (§12.2).

```toml
[overrides]
"global-search"    = "CmdOrCtrl+K"
"spawn-claude-code" = "CmdOrCtrl+Shift+J"
```

Accelerator grammar: one or more modifiers (`Cmd`, `Command`, `Super`,
`Meta`, `Ctrl`, `Control`, `CmdOrCtrl`, `CommandOrControl`, `Alt`, `Option`,
`AltGr`, `Shift`) joined by `+`, followed by exactly one key token
(single character, arrow, `F1`–`F24`, `Space`, `Tab`, `Enter`, `Escape`,
`Backspace`, `Delete`, `Home`, `End`, `PageUp`, `PageDown`, `Insert`,
`CapsLock`, `NumLock`, `ScrollLock`, `PrintScreen`, `Pause`, `Plus`,
`Minus`, `Equal`, `Comma`, `Period`, `Slash`, `Backslash`, `Semicolon`,
`Quote`, `BracketLeft`, `BracketRight`, `Backquote`).

---

## Action reference

Source of truth: `src-tauri/src/keymap.rs::DEFAULTS`. Every action is
app-level: it fires while raum's window has focus. raum registers no
system-wide shortcuts.

### Spawn

| Action               | Default accelerator     | Description |
| -------------------- | ----------------------- | ----------- |
| `spawn-shell`        | `CmdOrCtrl+Shift+T`     | Spawn a shell pane |
| `spawn-claude-code`  | `CmdOrCtrl+Shift+C`     | Spawn a Claude Code pane |
| `spawn-codex`        | `CmdOrCtrl+Shift+X`     | Spawn a Codex pane |
| `spawn-opencode`     | `CmdOrCtrl+Shift+O`     | Spawn an OpenCode pane |

### Top-row navigation

| Action                      | Default accelerator     | Description |
| --------------------------- | ----------------------- | ----------- |
| `cycle-tab-next`            | `CmdOrCtrl+Alt+Right`   | Cycle to next top-row tab |
| `cycle-tab-prev`            | `CmdOrCtrl+Alt+Left`    | Cycle to previous top-row tab |
| `select-project-1`          | `CmdOrCtrl+Shift+1`     | Select project tab 1 |
| `select-project-2`          | `CmdOrCtrl+Shift+2`     | Select project tab 2 |
| `select-project-3`          | `CmdOrCtrl+Shift+3`     | Select project tab 3 |
| `select-project-4`          | `CmdOrCtrl+Shift+4`     | Select project tab 4 |
| `select-project-5`          | `CmdOrCtrl+Shift+5`     | Select project tab 5 |
| `select-project-6`          | `CmdOrCtrl+Shift+6`     | Select project tab 6 |
| `select-project-7`          | `CmdOrCtrl+Shift+7`     | Select project tab 7 |
| `select-project-8`          | `CmdOrCtrl+Shift+8`     | Select project tab 8 |
| `select-project-9`          | `CmdOrCtrl+Shift+9`     | Select project tab 9 |
| `select-filter-active`      | `CmdOrCtrl+1`           | Filter: Active |
| `select-filter-needs-input` | `CmdOrCtrl+2`           | Filter: Needs input |
| `select-filter-recent`      | `CmdOrCtrl+3`           | Filter: Recent |

### Panes

| Action                | Default accelerator     | Description |
| --------------------- | ----------------------- | ----------- |
| `focus-pane-1`        | `CmdOrCtrl+Alt+1`       | Focus pane 1 |
| `focus-pane-2`        | `CmdOrCtrl+Alt+2`       | Focus pane 2 |
| `focus-pane-3`        | `CmdOrCtrl+Alt+3`       | Focus pane 3 |
| `focus-pane-4`        | `CmdOrCtrl+Alt+4`       | Focus pane 4 |
| `focus-pane-5`        | `CmdOrCtrl+Alt+5`       | Focus pane 5 |
| `focus-pane-6`        | `CmdOrCtrl+Alt+6`       | Focus pane 6 |
| `focus-pane-7`        | `CmdOrCtrl+Alt+7`       | Focus pane 7 |
| `focus-pane-8`        | `CmdOrCtrl+Alt+8`       | Focus pane 8 |
| `focus-pane-9`        | `CmdOrCtrl+Alt+9`       | Focus pane 9 |
| `cycle-focus-forward` | `CmdOrCtrl+]`           | Cycle focus forward |
| `cycle-focus-back`    | `CmdOrCtrl+[`           | Cycle focus back |
| `maximize-pane`       | `CmdOrCtrl+Shift+M`     | Toggle maximize the focused pane |

### Chrome

| Action                | Default accelerator     | Description |
| --------------------- | ----------------------- | ----------- |
| `toggle-sidebar`      | `CmdOrCtrl+B`           | Collapse/expand sidebar |
| `global-search`       | `CmdOrCtrl+F`           | Global search |
| `reload`              | `CmdOrCtrl+R`           | Reload the app |

### Worktrees

| Action                   | Default accelerator     | Description |
| ------------------------ | ----------------------- | ----------- |
| `new-worktree`           | `CmdOrCtrl+Shift+N`     | Create a new worktree |

---

## Path patterns

The worktree path pattern resolves with the precedence chain
`.raum.toml → project.toml → config.toml → built-in default`. The built-in
default is `"{parent-dir}/{base-folder}-worktrees/{branch-slug}"`.

Substitutions:

| Token             | Expands to                                           |
| ----------------- | ---------------------------------------------------- |
| `{parent-dir}`    | parent directory of the project root                 |
| `{base-folder}`   | basename of the project root                         |
| `{repo-name}`     | alias of `{base-folder}`                             |
| `{repo-root}`     | full project root path (`{parent-dir}/{base-folder}`)|
| `{branch-slug}`   | slugified branch name (`/` → `-`, non-alnum dropped) |
| `{worktree-slug}` | alias of `{branch-slug}`                             |
| `{branch-name}`   | raw branch name (no slugging)                        |
| `{project-slug}`  | project slug from `project.toml`                     |

Validation rejects any pattern without a branch token
(`{branch-slug}`, `{worktree-slug}`, or `{branch-name}`).

### Built-in presets

The Worktrees pane in Settings exposes two ready-made patterns plus a Custom
mode. Picking a preset writes to `worktreeConfig.pathPattern` in
`config.toml`; the per-project override in `project.toml` / `.raum.toml` still
wins when set.

| Preset          | Pattern                                                      |
| --------------- | ------------------------------------------------------------ |
| Inside project  | `{repo-root}/.raum/{worktree-slug}`                          |
| Sibling folder  | `{parent-dir}/{repo-name}-worktrees/{worktree-slug}` (default) |

When a worktree gets created under `<project-root>/.raum/` for the first time,
raum appends `.raum/` to the project's `.gitignore` so the worktree doesn't
appear in the main repo's index. Existing `.gitignore` entries are respected;
raum only writes the line when it's missing.

## Hydration manifests

A new git worktree only has the files git tracks. Hydration gives it the rest,
so it can build and run straight away. The `hydration` table has a `mode`:

**`auto` (default).** Nothing to configure. raum carries over every path of
the project root that git ignores — `node_modules`, `target`, `.env`, local
config, build output — found with `git ls-files --others --ignored`. Each one
is a copy-on-write clone (APFS `clonefile`): the copy shares its disk blocks
with the original until one side changes a file, so it takes next to no space
and a directory of any size is cloned in about a second. Unlike a symlink, the
worktree has its own files and cannot change another worktree's.

Left out of an automatic plan, because a copy would be wrong:

- other worktrees inside the project root, and raum's own `.raum` folder;
- Python virtual environments (a directory with a `pyvenv.cfg`): their scripts
  and editable installs point at the folder they were created in. They are
  recreated by the [worktree setup script](#worktree-setup-script);
- OS metadata such as `.DS_Store`.

An automatic clone never overwrites a file git checked out, and never falls
back to a full copy of a directory: if the worktree is on another volume, or
the volume is not APFS, the directory is reported as not cloned and the
worktree is still created.

Three lists adjust single paths in `auto` mode:

| List      | Effect                                                                    |
| --------- | ------------------------------------------------------------------------- |
| `exclude` | Leave this gitignored path out.                                           |
| `symlink` | Link to the project root's path instead of cloning it (shared, not owned). |
| `copy`    | Copy it even if raum would leave it out, or if git does not ignore it.     |

A list entry may point inside an ignored directory (`node_modules/.cache`);
the rest of that directory is still cloned.

**`manual`.** Only the paths in `copy` and `symlink` are carried over. If the
same path appears in both, `symlink` wins.

Paths are relative to the project root and must not escape it. The create
dialog shows the resolved plan before the worktree is made. In Project settings,
open **Worktrees → Path rules** to switch modes or add a Copy, Symlink or Skip
rule. If `.raum.toml` defines hydration, that file controls the rules.

## Worktree setup script

Hydration cannot carry everything over. For what it leaves out and a worktree
still needs — today: Python virtual environments — raum has an agent write a
`postCreate` script, and uses it. You do not have to do anything.

1. **When.** By itself, the first time a project turns out to need one: when
   the project is added, or the first time it is opened if it was added
   before. So the script normally exists before the first worktree. As a last
   net, also when a worktree is created — from the app, or by an agent running
   `raum worktree create` in a raum pane. Only if you have no
   `postCreate` script of your own and no earlier run has settled the
   question. You can also request one from **Project settings → Worktrees →
   Environment setup**.
2. **How.** raum uses the project's default harness when it is Claude Code or
   Codex and is installed. It falls back to the first installed harness from
   those two. The agent runs unattended with read-only project access and
   receives the paths hydration carried over or left out. raum reads the
   script from the agent's successful final response.
3. **Activation.** raum saves the script, makes it the project's `postCreate`
   hook, and tells you. It then runs it once in every worktree that was
   created while the agent was still writing — including the one that
   prompted the run, so the first worktree is set up too, a minute or two
   after it appears.

**A project changes, and so does its setup.** What hydration clones is worked
out again for every worktree, so new dependencies, build folders and env files
are carried over without anything being updated. The script is kept up to date
too: every run records what it was told to recreate, and when hydration later
leaves out something that is not on that list — a project started from scratch
gets its first virtual environment, or a second one appears in a new service —
the agent is asked again and the script is replaced. A change that leaves the
same paths behind (switching from Poetry to uv, say) is not noticed; use
**Project settings → Worktrees → Environment setup → View script** and choose
**Have an agent rewrite it**.

**A script never overrides you.** If you have your own `postCreate` script, or
have edited the script in use by hand, a new one is stored as a proposal:
Project settings shows it, **Approve** puts it in use, **Discard** throws it
away.

The script is written by an agent and runs with your user's permissions for
every new worktree. **View script** shows its path and contents. To stop using
it, clear **Post-create** under **Custom hooks** and save.

The files live next to the project's `project.toml`
(`~/.config/raum/projects/<slug>/`): `worktree-setup.sh` (in use),
`worktree-setup.proposed.sh`, `worktree-setup.log` (the agent's transcript),
`worktree-setup.basis.json` (what the last run was told to recreate, so the
agent is asked again only when that changes) and `worktree-setup.outcome.json`
(why the last run produced no script).

## Worktree lifecycle hooks

`[worktree.hooks]` holds two optional executable script paths that run
around worktree creation, plus a shared per-hook timeout. Absolute paths
pass through unchanged; relative paths resolve against the project root.

| Field         | Phase                                                                                                   |
| ------------- | ------------------------------------------------------------------------------------------------------- |
| `preCreate`   | Before `git worktree add`. cwd = project root. Non-zero exit aborts creation (no worktree on disk).     |
| `postCreate`  | After hydration finishes. cwd = new worktree. Non-zero exit leaves the worktree for manual inspection.  |
| `timeoutSecs` | Per-hook timeout in seconds. Default `300`. Set to `0` to disable the timeout.                          |

Every hook is invoked with stdin closed; stdout and stderr are captured
and the last ~8 KB of each is surfaced to the UI on failure or timeout.
Scripts must be executable and carry a shebang — raum exec's them
directly rather than routing through a shell.

Context is passed via environment variables:

| Env var              | Value                                                  |
| -------------------- | ------------------------------------------------------ |
| `RAUM_PHASE`         | `"pre-create"` or `"post-create"`                      |
| `RAUM_PROJECT_SLUG`  | The project slug                                       |
| `RAUM_PROJECT_ROOT`  | Absolute path of the project root                      |
| `RAUM_WORKTREE_PATH` | Absolute path of the target worktree (may not exist during `pre-create`) |
| `RAUM_BRANCH`        | Final branch name (after branch-prefix resolution)     |

Hooks run synchronously, blocking the "Create worktree" flow. Use them
for quick setup (`pnpm install`, `.env` materialization, venv bootstrap)
rather than long-running background work — or raise the timeout
accordingly.
