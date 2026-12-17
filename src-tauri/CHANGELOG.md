# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.2](https://github.com/andremonaco/raum/releases/tag/v0.2.2) - 2026-12-17

### Added

- feat(doppel): reset local data and reopen first-time setup
- feat(doppel): recover delegated work and follow CI and release outcomes
- feat(doppel): review setup changes against one permission policy
- feat(doppel): cards that are one problem are worked as one
- feat(doppel): Dependabot updates are merged together in one pull request
- feat(doppel): merges stop on red, cap at ten a day and can be undone
- feat(doppel): the setup's fourth level, Merge it, lets doppel merge its own fixes
- feat(doppel): the chat stops saying what doppel noticed on its own
- feat(doppel): handled maintenance asks Dependabot to rebase and re-runs a failed check
- feat(doppel): a one-time setup decides how much doppel does in each stage
- feat(doppel): each piece of work is one job that changes in place


## [0.2.1](https://github.com/andremonaco/raum/releases/tag/v0.2.1) - 2026-12-10

### Added

- feat(doppel): doppel gets its own space, a chat in place of the grid


## [0.2.0](https://github.com/andremonaco/raum/releases/tag/v0.2.0) - 2026-12-08

**raum now needs macOS 26 or later.** Terminals are drawn natively (Ghostty), and raum no longer runs on macOS 15 or older. The updater in v0.1.23 and earlier does not check the macOS version: on macOS 15 or older it offers this update and installs it, and raum then does not start. If that happened to you, reinstall v0.1.23 ([Apple silicon](https://github.com/andremonaco/raum/releases/download/v0.1.23/raum_0.1.23_aarch64.dmg), [Intel](https://github.com/andremonaco/raum/releases/download/v0.1.23/raum_0.1.23_x64.dmg)); your sessions keep running in tmux meanwhile. Homebrew refuses the upgrade on older systems. Linux builds are no longer published; v0.1.23 is the last one.

### Changed for existing projects

- New worktrees get a copy-on-write clone of every gitignored path of the project (dependencies, build output, env files), on top of any copy/symlink list you had. Set the project's hydration to manual to keep only your lists.
- A project with a gitignored Python virtualenv and no `postCreate` hook of its own gets one written by an agent: opening the project starts a read-only Claude Code or Codex run that writes the script, which then runs in each new worktree.

### Added

- feat(grid): a dialog's dim fades with its backdrop, and only over the panes
- feat(brand): centre the mark on the app icon
- feat(doppel): every run starts from who doppel is
- feat(doppel): one question before raum pushes a fix
- feat(doppel): correct a lesson by answering the weekly message
- feat(doppel): research it starts on its own uses the web, unless switched off
- feat(doppel): a line merged in two projects is offered for your own files
- feat(doppel): a weekly shadow run measures whether lessons change decisions
- feat(doppel): maintain investigates a fix with no confirmed place on its own
- feat(doppel): investigations doppel starts on its own run without the web
- feat(doppel): follow DOPPEL.md and .raum.toml instructions only as approved
- feat(notifications): say what the agent asks for, for every harness
- feat(grid)!: a run button after each suggested command, in the terminal
- feat(grid): copy the bare session reference, confirmed on the link button
- feat(grid): rounded cut-outs for web overlays, and terminals that fade around them
- feat(doppel): measure whether a line written down helped
- feat(doppel): price every run, and show doppel's part of the plan window
- feat(doppel): lessons grouped by origin, and only typed or kept habits in a fix brief
- feat(doppel): say once a week what it picked up, with Keep and Forget
- feat(doppel): commit an allowed line in its own worktree and publish it
- feat(doppel): propose a line for the instruction file the agents read
- feat(doppel): the briefing says first when raum was closed
- feat(doppel): catch up at start on what came due while raum was closed
- feat(doppel): record when doppel ran, and stop its runs when raum quits
- feat(doppel): raum pushes the commit a review passed
- feat(doppel): chat actions for the duties doppel works on
- feat(doppel): a reply on a duty's message decides it
- feat(doppel): explore toward the project's focus as a duty
- feat(doppel): reviewers of doppel's fixes cannot publish
- feat(doppel): fix sessions that cannot publish
- feat(doppel): the look no longer reads outside text; a separate run does
- feat(doppel): operate stage observation and Azure error counts
- feat(doppel): an outside run that can only add, and cards no look can touch
- feat(doppel): a look's authority comes from what its prompt holds
- feat(doppel): operate counts errors in the allowed log targets
- feat(doppel): log targets and their storage
- feat(doppel): a tidy pass over what has piled up (tidy)
- feat(doppel): reflect on what the developer did, as a tool-less digest
- feat(doppel): lessons that cite what the developer did, decided by code
- feat(doppel): keep the developer's clicks and doppel's own acts as episodes
- feat(doppel): decline release steps from the chat, never approve them
- feat(doppel): follow dependency updates that need a decision (maintain)
- feat(doppel): follow issues waiting for an answer (respond)
- feat(doppel): release recipes, approved with one click and checked on the next release
- feat(doppel): paid steps for work kinds, through the picker and the budget
- feat(doppel): the chat's effects, pages and destinations in the frontend library
- feat(doppel): notes, corrections and left-out checks from the chat
- feat(doppel): every run records its estimated cost, the budget counts it, and doppel_week sums the last seven days
- feat(doppel): a per-day run tally kept 35 days, and an estimate for unpriced runs
- feat(doppel): every look decides each input, and code refuses an answer that skips one
- feat(doppel): look prompt v2: identity, "To decide" and a job that decides every input
- feat(doppel): a look's decisions: inputs, per-run schema and checks
- feat(doppel): the check question in the chat and a read-only project model in settings
- feat(doppel): answer, undo, page and resume chat messages
- feat(doppel): a message is stored, read for changes, committed, then answered
- feat(doppel): the overview with its one question, what doppel sees per stage, later notes and gap questions
- feat(doppel): checks built by code from verified parts, asked as one question
- feat(doppel): the conversation a chat answer is shown, assembled by code
- feat(doppel): study a project into its model, checked cite by cite, and keep it current
- feat(doppel): the prompts of a chat message's two runs
- feat(doppel): chat effects from a message's ingest, with apply, undo and wording
- feat(doppel): every look reads how the project works, and nothing elective starts before the overview
- feat(doppel): survey a project's files and check what a study cites
- feat(doppel): keep the whole conversation and make it searchable
- feat(doppel): every investigation ends in a decision with an owner
- feat(doppel): only due work before a project's first overview
- feat(doppel): a project model of nine stages with cited entries
- feat(doppel): follow a fix past its merge
- feat(doppel): follow a check a session left open
- feat(doppel): show where a project stands and take answers to doppel's question
- feat(doppel): the project picture and duties in the briefing
- feat(doppel): pick what is worth doing and tell each look where the project stands
- feat(doppel): the duty engine and standing failures
- feat(doppel): a fix first checks its premise and reports its checks
- feat(doppel): rule 4 asks for cards worth attention, not interruption
- feat(doppel): an investigated card shows the look the start of its report
- feat(doppel): closed and remembered reports say how they were taken
- feat(doppel): the look's thread lines say how long ago each was said
- feat(doppel): the duty record, what doppel owes
- feat(doppel): draft a focus from what the developer typed and committed
- feat(doppel): the inventory pass and the source's own dates on facts
- feat(doppel): tempo is cadence only; budget share and scouts follow the situation
- feat(doppel): say what a chat message changed from what was stored
- feat(doppel): log reads that end are allowed, and no probe reads log lines
- feat(doppel): reduce log lines to counts and signatures before any model sees them
- feat(doppel): bind each chat message to what it answers
- feat(doppel): situation changes the chat can make, with their receipts
- feat(doppel): only prompts the developer typed count as them working
- feat(doppel): one ranking picks what doppel works on next
- feat(doppel): raum records what it types into a pane before it does
- feat(doppel): the situation of a project as data, with its pure rules
- feat(doppel): who wrote a prompt is recorded at delivery; thread rows stay small
- feat(doppel): only what the developer typed counts as them working
- feat(doppel): facts carry their origin and model runs cannot forget a probe
- feat(doppel): origins, receipts, reply binding and prompt authors in the store
- feat(grid): a link button in the pane header that copies the session reference
- feat(doppel)!: one chat for all projects, off until switched on, with a budget
- feat(models): discover harness models at launch and name Claude's by version
- feat(gate): review before the pull request opens; fix review findings
- feat(settings): expose project and Doppel preferences
- feat(usage): surface harness budgets and pane usage
- feat(agent): recover harness state and bind Codex sessions
- feat(doppel): integrate the preview, inbox, and project watches
- feat(doppel): add project memory and shared harness contracts
- feat(terminal): start and recover background harness sessions
- feat(usage): track harness usage and budgets
- feat(doppel): add project hydration and activity tracking
- feat: migrate terminal grid to native Ghostty surfaces
- feat(doppel): harness contract, backend fixes, briefing and per-project sources
- feat(doppel): Doppel preview and usage limits
- feat(terminal): native terminal grid, Wraith renderer, faster startup
- feat(ui): Doppel companion in the top row and refreshed app icon
- feat(terminal): move a harness pane into the worktree its agent enters
- feat: review gate, screen-read agent state, overlay pane design

### Fixed

- fix(doppel): an unset git user.email is said as such, not as a failed git
- fix(doppel): CI and instruction changes always ask; nothing pushes a fix before its Allow
- fix(doppel): the docs pass may note where a project runs
- fix(lint): pass clippy on Rust 1.100
- fix(doppel): a note the model reworded is kept
- fix(doppel): a typed "stop flagging X" applies at once, with Undo
- fix(doppel): a clicked fix starts on any harness again
- fix(doppel): a lesson's row in Settings is its text and forget, nothing more
- fix(terminal): programs that ask for the terminal's colours get the theme's
- perf(usage): read the first week on threads and show the last report at once
- fix(review): find a Claude Code session started elsewhere by its id
- fix(harness): a Codex title spinner alone no longer starts a turn
- fix(doppel): the respond step asks in the plan's words
- fix(doppel): a step waiting for the budget says so on its duty's line
- fix(doppel): the Vercel check uses the documented `vercel list`
- fix(doppel): a study finds a quiet project's Codex sessions behind busy ones
- fix(doppel): the briefing judges each project's watches on its own
- fix(doppel): looks resolve only what is over, and only working sessions cover
- fix(doppel): count reflection and ideas runs as done only when they work
- fix(doppel): keep learned mutes apart from the developer's instructions
- fix(doppel): launch prompts start with their claim marker
- fix(doppel): lessons carry no origin yet; that is the learning plan's
- fix(tmux): start the tmux server in a directory that cannot be deleted
- fix(deps): upgrade bundled SQLite and refresh yanked crate
- fix(terminal): bring parked sessions back instead of replacing them

### Other

- refactor(gate): remove the review gate, the gh wrapper and the raum-ship skill
- refactor(doppel): prompts say only what is there
- refactor(doppel): merge lane 3 into the main line
- refactor(doppel): merge lane 2 into the main line
- test(doppel): check what code puts into a prompt, not its wording
- refactor(doppel): drop the look's never-set "already followed" input
- refactor(doppel): rank picked work by due date, then age
- refactor(doppel): merge derived decisions and empty sections into lane 2
- refactor(doppel): one provider table, only for parts code reads
- refactor(doppel): merge the prompt lane into lane 2
- refactor(doppel): leave out sections with nothing in them
- refactor(doppel): no monthly question about what the study could not find
- refactor(doppel): one store for how a project works
- refactor(doppel): read what a look did from its ops
- refactor(doppel): a message no longer leaves a check out or stops an aim
- refactor(doppel): a lesson is a sentence with its evidence
- refactor(doppel): the developer's corrections are their own notes
- refactor(doppel): the model stays current by its files' digest alone
- refactor(doppel): the study answers a checklist
- refactor(doppel): review doppel's fixes like any branch
- refactor(doppel): doppel's instructions in its own files
- refactor(doppel): pin the whole update step prompt again
- refactor(doppel): an older row's anchor session loads, ignored
- refactor(doppel): one card a click works on; the anchor keeps what code reads
- refactor(doppel): one frame for the work kinds' step and answer
- refactor(doppel): merge phase 1 into lane 2; drop the unused money cap per duty
- refactor(doppel): a tidy pass is one read-only run in the project
- test(doppel): freeze the rules-era prompts as a third replay snapshot
- docs(doppel): read the guide and the README against the code after phase 1
- refactor(doppel): drop max_live from the kind specs; respond keeps its cap
- test(tmux): check the lines across a cut byte for byte
- refactor(doppel): the look names the CI run that covers a check
- refactor(doppel): remove the card half of chat verdicts
- refactor(doppel): park the git-settings snapshot guard in the publisher
- test(tmux): read a seed cut that falls inside a line as that line
- refactor(doppel): park the counts line at the end of the weekly message
- refactor(doppel): park the catch-up list; one alive mark, one sentence
- refactor(doppel): one gate for a paid duty step
- refactor(doppel): park release recipes; the CI watch reads the newest release
- refactor(doppel): never write to the agents' instruction files
- refactor(doppel): park lines for the developer's own instruction files
- refactor(doppel): park the weekly shadow run and lesson credit
- refactor(doppel): a study counts what its passes were shown
- refactor(doppel): the look is no longer offered know, forget and probe
- docs(doppel): doppel keeps its own guide; AGENTS.md points there
- refactor(doppel): remove dead and duplicated code
- refactor(doppel): one meaning of "outside" for an origin
- refactor(doppel): one migration 3 instead of seven
- test(doppel): the replay keeps two snapshots, baseline and current
- test(doppel): pin what P6.6 left for after A7
- test(doppel): the cold-start release test, from recorded reads and no model
- test(doppel): pin the vendor status checks to their documented flags
- test(doppel): replay snapshot P2.1
- test(doppel): replay snapshot P3.5, the look's schema with the focus op
- test(doppel): a replay set and a baseline frozen from 44589c8
- test(doppel): the held-back test builds facts with the new since_ms
- chore: update application icon assets
- chore(deps): upgrade Tauri to 2.12 and clear the cargo-deny advisories


## [0.1.23](https://github.com/andremonaco/raum/releases/tag/v0.1.23) - 2026-09-16

### Added

- feat(backend): add GitHub status monitoring to git_watcher
- feat(github): GitHub PR/issue tracking and merge sheet

### Fixed

- fix(agent): satisfy clippy manual_is_variant_and on Rust 1.98

### Other

- refactor(github): polish PR service, types, and test suites
- refactor(ui): update app root, spotlight, and terminal grid for GitHub integration
- refactor(core): update config and worktree module setup


## [0.1.22](https://github.com/andremonaco/raum/releases/tag/v0.1.22) - 2026-09-12


## [0.1.21](https://github.com/andremonaco/raum/releases/tag/v0.1.21) - 2026-09-12

### Fixed

- fix(hooks): keep concurrent parked permission requests for one session
- fix(harness): launch and resume Claude with --teammate-mode in-process

### Other

- test(tmux): wait for the first forwarded frame in the large-burst bridge test


## [0.1.20](https://github.com/andremonaco/raum/releases/tag/v0.1.20) - 2026-09-11

### Fixed

- perf(boot): restore the focused pane first and bound the reattach stampede


## [0.1.19](https://github.com/andremonaco/raum/releases/tag/v0.1.19) - 2026-09-11

### Fixed

- fix(clippy): is_ok_and over ok().is_some_and for the newer stable lint
- fix(terminal): only a bare ESC aborts a waiting harness
- fix(hooks): evict stale parked permission requests on a newer event
- perf(scrollback): bounded xterm window, older history pulled from tmux on demand


## [0.1.18](https://github.com/andremonaco/raum/releases/tag/v0.1.18) - 2026-08-08

### Added

- feat(notifications): Allow/Deny actions on macOS permission banners

### Fixed

- fix(tmux): separate batched pane fields with a tab, not \x1f
- fix(tmux): narrow the batched pane listing in Rust, not via list-panes -f
- perf(search): grep tmux scrollback in Rust instead of shipping it over IPC
- fix(worktree): validate the project slug before writing a config fragment
- fix(notifications): option-safe sound paths, reap detached children
- perf(hydration): APFS clones, EOF-driven hook waits, bounded output tails
- fix(hooks): harden the event socket
- perf(review): cheaper transcript discovery, shared HTTP clients
- fix(rehydrate): forget dead rows with no project and expired completed ones
- perf(watchers): scope the live .git watcher to the active project
- perf(ipc): move blocking command handlers off the main thread
- perf(agent): lock-free per-session output clock, async state persistence
- perf(tmux): run commands over the control client, stop forking for resize
- perf(tmux): batch pane queries behind one list-panes call
- fix(config-io): keep the user's JSON key order when installing managed hooks
- perf(store): fingerprint-cache TOML reads, debounce display-only session writes
- fix(opencode): make permission replies idempotent, keep the current route

### Other

- chore(tmux): drop the crate-wide truncation allow, tolerate poisoned mutexes
- refactor(git): centralize git subprocesses, batch sidebar branch lookups


## [0.1.17](https://github.com/andremonaco/raum/releases/tag/v0.1.17) - 2026-08-07

### Added

- feat(brand): new app mark — white tile, tilted corner-ray glyph
- feat(codex): merge raum keys into user config instead of a managed block
- feat(tmux): server-restart prompt and version health check

### Fixed

- fix(webview): reload the instant WebKit reports WebContent death
- fix(tmux): isolate control-mode output to the session's own pane

### Other

- chore(icons): retilt the mark and regenerate every icon size
- chore(icons): regenerate app icons from updated mark


## [0.1.16](https://github.com/andremonaco/raum/releases/tag/v0.1.16) - 2026-08-04

### Fixed

- fix(homebrew): drop stale bin/raum symlink before linking the cask binary —
  `brew upgrade --cask raum` failed with "It seems there is already a Binary at
  '/opt/homebrew/bin/raum'" for anyone whose install predates 0.1.11


## [0.1.15](https://github.com/andremonaco/raum/releases/tag/v0.1.15) - 2026-08-03

### Fixed

- fix(lint): drop redundant refs flagged by clippy 1.97
- perf(snapshots): move terminal snapshots over raw-byte IPC
- perf(wake): thin out the focus edge — throttle reconcile, stagger WebGL restore
- fix(webview): probe patiently before reloading a page that may just be waking
- fix(hooks): expire parked permission requests instead of leaking them
- fix(agents): drop unroutable hook events instead of broadcasting them

### Other

- docs: correct stale constants and architecture notes


## [0.1.14](https://github.com/andremonaco/raum/releases/tag/v0.1.14) - 2026-07-05

### Fixed

- fix(hooks): treat post-read peer close as delivered in reply()
- fix(notifications): stop reload from replaying seen completions
- fix(sidebar): self-heal frozen live git diffstat


## [0.1.13](https://github.com/andremonaco/raum/releases/tag/v0.1.13) - 2026-06-28

### Added

- feat(app): nested worktree default, terminals auto-dock config, menu items
- feat(worktree): per-worktree working-tree fs watcher for instant status
- feat(cli): `raum worktree create` + raum Agent Skill

### Fixed

- fix(tmux): treat dead-server stderr as no live sessions

### Other

- refactor(watcher): share notify self-heal scaffolding via notify_watch
- refactor(worktree): make working-tree fs watcher gitignore-aware and fd-bounded


## [0.1.12](https://github.com/andremonaco/raum/releases/tag/v0.1.12) - 2026-06-26


## [0.1.11](https://github.com/andremonaco/raum/releases/tag/v0.1.11) - 2026-06-25

### Added

- feat(projects): opt-in auto-hide of inactive project tabs
- feat(grid): drag-to-rearrange overhaul — grip handles + self-fitting harness ghost

### Fixed

- fix(recovery): make close/reopen/computer-restart sustainably recoverable


## [0.1.10](https://github.com/andremonaco/raum/releases/tag/v0.1.10) - 2026-06-24


## [0.1.9](https://github.com/andremonaco/raum/releases/tag/v0.1.9) - 2026-06-15

### Added

- feat(backend): control-mode transport, worktree status service, webview health

### Fixed

- fix(sessions): make sessions.toml the single authority + reconcile orphan tmux sessions

### Other

- refactor(review): brief hands reviewer the session log + changed files, no priming


## [0.1.8](https://github.com/andremonaco/raum/releases/tag/v0.1.8) - 2026-05-13


## [0.1.7](https://github.com/andremonaco/raum/releases/tag/v0.1.7) - 2026-05-10

### Fixed

- fix(notifications): drop test cfg from kind field gate (Linux clippy --tests)
- fix(notifications): cfg-gate SendNotificationArgs::kind for Linux clippy
- fix(notifications): skip UNUserNotificationCenter calls in unbundled dev


## [0.1.6](https://github.com/andremonaco/raum/releases/tag/v0.1.6) - 2026-05-09

### Added

- feat(harness): post-reboot terminal recovery via harness --resume

### Fixed

- fix(notifications): cfg-gate macOS-only identifier helpers for Linux clippy
- fix(harness): Codex 0.130 hooks — rename feature flag and pre-seed trust hash


## [0.1.5](https://github.com/andremonaco/raum/releases/tag/v0.1.5) - 2026-05-07


## [0.1.4](https://github.com/andremonaco/raum/releases/tag/v0.1.4) - 2026-05-07

### Added

- feat(harness): provider-replay recovery, dwell-armed review snap, file-drop overlay
- feat(review): cross-harness review via drag-and-drop snap
- feat(worktree): merge worktree from sidebar with step-progress dialog
- feat(layout): persist active project + per-project worktree scope across restarts

### Fixed

- fix(tmux): forward focus-events to the inner harness; ignore .raum/

### Other

- test(tmux): assert burst preservation via capture-pane, not PTY bytes
- test(tmux): widen burst-marker deadline to 20s for slow Linux CI
- refactor: split mega-modules and add cross-restart terminal snapshots
- refactor(tmux): extract StreamCoalescer into its own module


## [0.1.3](https://github.com/andremonaco/raum/releases/tag/v0.1.3) - 2026-04-28

### Added

- feat: dead-pane recovery, orphan reaper, off-tree minimize, streamed op progress
- feat(tabs): show last user prompt as a subtitle on each terminal tab
- feat(grid): live drag preview with ghost surface and responsive resize

### Fixed

- fix(tmux): join hard-wrapped scrollback rows in capture-pane
- fix(startup): swap kqueue→fsevent and stop deleting tmux's prefix table
- fix(deps): pull libc on linux too so the fd probe builds in CI
- perf(reattach): paint a bounded viewport snapshot + pre-resize tmux
- fix(git-watcher): rate-limit notify warns + supervisor rebuild on EMFILE pressure
- fix(harness): split Claude/Codex hook dispatchers + Python fast path
- fix(terminal): recover the PTY bridge in place instead of marking the pane dead
- fix(macos): raise RLIMIT_NOFILE on startup so tmux stops hitting EMFILE
- perf(backend): batch sidebar/poller IPC + non-blocking harness preflight

### Other

- test(tmux): break unique_socket nanos collision with an atomic counter
- ci(release): enable Developer ID signing + notarization


## [0.1.2](https://github.com/andremonaco/raum/releases/tag/v0.1.2) - 2026-04-24

### Added

- *(sidebar)* native open-file via OS handler, in-app CodeMirror editor, click-to-switch branch badge with dirty-tree guard, dir-based GitHeadWatcher that survives macOS atomic HEAD rename ([#20](https://github.com/andremonaco/raum/pull/20))

### Fixed

- *(release)* re-enable automatic release pipeline — replace release-plz release-pr (which silently no-ops on publish=false workspaces because crates.io lookup 404s) with a repo-local `propose-release` workflow that opens the bump PR from conventional commits; marks internal crates as publish=false so the tag cargo-package path is consistent

## [0.1.1](https://github.com/andremonaco/raum/releases/tag/v0.1.1) - 2026-04-23

### Added

- *(notifications)* banner master switch + native macOS auth probe + focus-gated toasts
- *(homebrew)* strip quarantine in cask postflight ([#13](https://github.com/andremonaco/raum/pull/13))

### Fixed

- *(terminal)* smaller reattach threshold + restore Option-char composition + honour xterm hotkeys
- *(sidebar)* drop duplicated Agents list; surface ahead/behind + stash count
- *(dialogs)* widen destructive + settings modals and normalise padding
- *(macos)* force-hide NSWindow title after switching to overlay titlebar
- *(worktree)* replace stale `{root}` token with `{repo-root}` and validate custom patterns
- *(vite)* exclude overlayscrollbars-solid from dep optimizer ([#11](https://github.com/andremonaco/raum/pull/11))
- *(bundle)* emit DMG so Homebrew cask bump can hash + link it ([#5](https://github.com/andremonaco/raum/pull/5))
- *(release)* use gh release download for draft-asset sha256 ([#7](https://github.com/andremonaco/raum/pull/7))
- *(release)* drop empty APPLE_* env vars so macOS build falls back to ad-hoc sign ([#4](https://github.com/andremonaco/raum/pull/4))

### Other

- *(grid)* in-place cross-project projection + shared tab-label lookup
- *(onboarding)* 4 steps → intro + 3 steps with harness check merged into prereqs
- *(build)* strip third-party debug symbols + add `task target:sweep`
- *(dev)* separate product identity for dev builds
- *(release)* cross-compile macOS x86_64 on arm64 runner ([#6](https://github.com/andremonaco/raum/pull/6))
- *(hydration)* retry hook exec on ETXTBSY for parallel-test races ([#12](https://github.com/andremonaco/raum/pull/12))
- *(tmux)* pin server-lifetime options before new-session via tmux command chain ([#10](https://github.com/andremonaco/raum/pull/10))
- *(tmux)* pin exit-empty/exit-unattached off in capture-pane tests ([#8](https://github.com/andremonaco/raum/pull/8))

## [0.1.0](https://github.com/andremonaco/raum/releases/tag/v0.1.0) - 2026-04-22

### Added

- *(hooks)* blocking PermissionRequest handler + session-scoped events
- in-app updater UI, periodic update checks, and Homebrew distribution

### Fixed

- *(hooks)* preserve trailing newline when sending event-socket frames
- *(clippy)* align with rust 1.95 stable
- quell more rust 1.95 clippy lints
- quell clippy::map_unwrap_or (rust 1.95 lint)

### Other

- *(release)* ad-hoc macOS sign + pin tauri-action@v0.6.2 ([#2](https://github.com/andremonaco/raum/pull/2))
- *(icons)* grow squircle background to 900x900 (88% canvas fill)
- *(icons)* regenerate app assets from updated RaumLogo mark
- *(hooks)* capture sh -x traces from hook-script subprocesses
- snapshot socat fix, project-scoped grid, event-sound playback
- snapshot cross-project spotlight, notification probe, harness polish
- snapshot in-progress work across harness, tmux, and frontend
- *(harness)* split AgentAdapter into identity + setup + runtime traits
- initial commit
