# AGENTS.md

## What is raum?

**raum** is a lightning-fast, recoverable terminal orchestrator for AI agent harnesses (Claude Code, Codex, OpenCode). Every pseudo-terminal runs inside a tmux session (`-L raum` socket) so the app can crash-restart without killing agents. Built with Tauri v2 (Rust backend), Solid.js (frontend), and xterm.js (terminal renderer). Target platforms: macOS and Linux.

## Tech Stack

| Layer | Technology |
|---|---|
| Desktop shell | Tauri v2 |
| Backend language | Rust (edition 2024, MSRV 1.90, stable) |
| Frontend framework | Solid.js + TypeScript (ES2022) |
| Frontend build | Vite + bun |
| Styling | Tailwind CSS + Kobalte UI primitives + CVA |
| Terminal renderer | xterm.js (100 000-line scrollback) |
| Code editor | CodeMirror v6 |
| Grid layout | custom BSP split-tree grid (`frontend/src/components/terminal-grid/`) |
| Async runtime | Tokio (full features) |
| File watching | notify (macOS kqueue) |
| Package manager | bun (frontend), Cargo workspace resolver v2 |

## Repository Layout

```
crates/
  raum-core/       # shared types, config model, AgentAdapter trait, state machine
  raum-tmux/       # tmux session lifecycle, PTY output coalescer (4 ms quiet-gap / 16 ms max-hold / 128 KB flush)
  raum-hydration/  # worktree creation, copy/symlink manifests, path-pattern grammar
  raum-hooks/      # harness hook-script writer, Unix domain IPC socket server
src-tauri/
  src/
    lib.rs         # Tauri setup + command registration
    state.rs       # AppHandleState (ConfigStore, adapters, …)
    commands/      # Tauri IPC handlers: agent, config, files, github (PRs + review
                   #   gate), hotkeys, layouts, notifications, project, search,
                   #   terminal, worktree
frontend/
  src/
    app.tsx        # root component, rehydrates runtime layout from TOML on launch
    stores/        # Solid.js reactive stores (agent, project, terminal, worktree, layout)
    components/    # UI tree: TopRow, Sidebar, TerminalGrid, TerminalPane, OnboardingWizard, …
    lib/           # keymapContext, notificationCenter, helpers
docs/              # quickstart, config reference, harness integration, release process
.github/workflows/ # ci.yml (lint + test), release.yml (release-plz + notarization)
```

## Taskfile — primary entry points

Install the `task` CLI, then:

```bash
task install        # bun install --frozen-lockfile (run once, or after lock changes)
task dev            # cargo tauri dev  (hot reload)
task build          # cargo tauri build  (release bundle .app / .deb / .AppImage)

task check:all      # typecheck + cargo check + clippy + oxlint + taplo + typos + machete
task fmt            # rustfmt + oxfmt + taplo (write in place)
task fmt:check      # same, CI read-only

task test           # vitest (frontend unit tests)
task test:rust      # cargo test (workspace)
task test:all       # both

task clippy         # cargo clippy -D warnings
task typecheck      # tsc --noEmit (frontend)
task lint           # oxlint (frontend)
task lint:toml      # taplo format --check

task typos          # typos spell-check
task deps:unused    # cargo-machete
task deps:audit     # cargo-deny check

task hooks:install  # wire prek pre-commit + pre-push git hooks
task hooks          # run all prek hooks against every file (dry-run equivalent)
```

## Pull request workflow: the review gate

Every pull request in this repo goes through raum's **review gate** before it
may merge. It is one step, the same for every agent, and it runs by itself —
do not start it, replace it, or work around it.

1. Open the pull request normally (`gh pr create`), not as a draft.
2. raum notices it and runs the configured reviewers in the background, in
   your worktree: by default one that ships (reviews, fixes, pushes) and a
   read-only second opinion, on whichever agent harnesses are installed. A
   reviewer may commit and push fixes — `git pull` before you keep working on
   the branch.
3. `raum gate status --wait` blocks until the gate has finished. Exit `0`:
   nothing blocks the merge. Exit `1`: it failed — the command prints each
   reviewer's log file; read the findings, fix them, commit, push. The push
   starts the gate again. Exit `3`: still running or not picked up yet.
4. **Never merge while `raum gate status` exits non-zero**, and never set the
   `raum/review-gate` commit status by hand. Only the user can skip the gate
   (GitHub tab in raum).

If `RAUM_REVIEW_GATE=1` is in your environment you *are* a gate reviewer:
review the pull request, do not open another one, and end with the
`RAUM_GATE: PASS` / `RAUM_GATE: FAIL` line you were asked for.

Reviewers and behaviour are configured in **Settings → Pull requests**
(`[pull_requests.review_gate]` in `config.toml`); the gate only exists while
the GitHub integration is connected. See `docs/github-integration.md`,
"Review gate". Code: `src-tauri/src/commands/github/review_gate.rs` (service),
`crates/raum-core/src/review/gate.rs` (the ship/review instructions, verdict
parsing), `crates/raum-core/src/doppel/harness/` (per-harness headless
invocation and permissions: `gate_command` and `gate_flags` on the harness
contract Doppel also runs on).

The gate is harness-agnostic and must stay so: reviewers are roles, raum owns
their instructions and passes them as the prompt. Never make it depend on a
slash command or skill only one harness has, and never match on `AgentKind` in
the gate; a new harness is one more `HeadlessHarness` impl.

## Target directory layout (why this matters)

Every Tauri workspace has a target-dir-sharing problem: `cargo tauri dev`,
rust-analyzer's background check, and `cargo test` / `cargo clippy` all
default to `target/debug`. They compete for `.cargo-lock`, and each one
that crashes or gets killed mid-compile poisons the incremental cache for
the others. See
[tauri-apps/tauri#2497](https://github.com/tauri-apps/tauri/issues/2497).

raum splits the target dir three ways so none of them can block the
others:

| Workflow                              | `CARGO_TARGET_DIR` | Set by                         |
| ------------------------------------- | ------------------ | ------------------------------ |
| `task dev` / `cargo tauri dev`        | `target/debug`     | cargo default                  |
| rust-analyzer / Claude Code LSP       | `target/rust-analyzer` | `.vscode/settings.json`    |
| `task check`, `task clippy`, `task test:rust` | `target/test` | `Taskfile.yml` env blocks |

**Never run raw `cargo check` / `cargo test` / `cargo clippy`** — they
default to `target/debug` and will block `task dev`. Use the `task`
wrappers, or set `CARGO_TARGET_DIR=target/test` manually.

When `target/` gets too large (Tauri is heavy; 10–30 GB is normal over
months), `rm -rf target/<subdir>` freely — the subdirs are fully
isolated, so nuking one doesn't disturb the others.

## Code Quality & Formatting

- **Rust:** `rustfmt` (edition 2024, `max_width = 100`); clippy pedantic with `unsafe` denied globally
- **TypeScript/JSX:** oxlint + oxfmt (print width 100, 2-space indent) — replaces ESLint/Prettier
- **TOML:** taplo
- **Spelling:** typos-cli (ignores hex/SHA patterns; project-specific allow-list in `_typos.toml`)
- **Pre-commit:** prek (Rust-native; configured in `prek.toml`) runs fmt, clippy, machete, deny, taplo, typos, oxlint, oxfmt

Install hooks once with `task hooks:install` so the chain runs automatically on commit.

## Architecture: how the pieces connect

1. **Config & Projects** (`raum-core`) — `ConfigStore` debounces TOML writes (500 ms) and performs atomic file swaps. Projects have worktrees defined in the TOML; config is reloaded by the file-watcher.
2. **Terminals** (`raum-tmux`) — `TmuxManager` owns the tmux socket. Each pane is a named tmux session. Pane I/O streams through a control-mode tmux client (`tmux -C attach`): tmux delivers the raw pane bytes losslessly (no redraw-compression) and xterm.js is the sole terminal emulator. `RAUM_TERMINAL_TRANSPORT=pty` falls back to the legacy PTY-rendered client. `StreamCoalescer` batches output (flushes on a 4 ms quiet gap, capped at 16 ms max-hold, or 128 KB flush) before forwarding to the Tauri event bus.
3. **Hook injection** (`raum-hooks`) — `HookScriptWriter` injects `<raum-managed>…</raum-managed>` JSON blocks into harness config files (Claude Code `settings.json`, Codex config, etc.) so hooks survive edits outside raum.
4. **Worktree hydration** (`raum-hydration`) — copies or symlinks files into new git worktrees using a path-pattern DSL; branch slugs derived from a configurable prefix (none / username / custom).
5. **Tauri IPC** (`src-tauri/commands/`) — thin handlers that delegate to the four crates via `AppHandleState`. Frontend talks exclusively through `invoke()` calls.
6. **Frontend** (`frontend/`) — Solid.js stores mirror backend state. `TerminalGrid` is a custom BSP split-tree grid (absolute-positioned persistent panes, drag-and-drop splits/dividers). `TerminalPane` wraps xterm.js and streams PTY output via Tauri events.
7. **Doppel** (preview; `raum-core::doppel`, `src-tauri/commands/doppel/`) — the user's "second self". Marked "Preview" in the inbox header and docs until it has been proven in daily use; keep the mark when touching either. One thing to the user (the x² face in the top row, one inbox), one brain per project underneath (ledger, permanent memory, journal, thread, budget in `state/doppel/doppel.db`, SQLite; `doppel/store.rs`). Settings resolve per project through `config::resolve_doppel_config` (global, then the project's own `project.toml`, then the committed `.raum.toml`, which may only make Doppel do less). Journals prompts and finished turns, polls watches on a heartbeat across the lifecycle (`gh`: PRs waiting on the user, CI, security alerts, Dependabot, deployments, issues; local audits), and runs the default harness headless on a cheap model (read-only, outside tmux, never mid-turn) to keep a small ledger of what nobody is handling. Everything harness-specific goes through the harness contract (`doppel/harness/`: one `HeadlessHarness` impl per harness, `Capabilities` instead of matching on `AgentKind`; read-only is enforced by the harness, never by the prompt alone). Chat turns can record standing instructions; it learns per category from what the user dismisses or leaves alone and says so. It studies each project ("getting to know" in the UI, hydration in `doppel/hydrate.rs` — unrelated to worktree hydration in `raum-hydration`): on register, on switching Doppel on, on demand and weekly, one project at a time, raum itself reads docs, every harness's recent chats (`review/transcript/sessions.rs`), git/PR state and infra files (variable names only), redacts them, and hands them to `HeadlessMode::Digest` runs that have zero tools on every harness — keep it that way. From what it learned it runs allow-listed read-only probes (`doppel/knowledge.rs::validate_probe` — never loosen it without tests) against that infrastructure. Secrets: `doppel/secrets.rs` redacts what Doppel journals, learns and puts into prompts, names the credential files raum never reads (`is_secret_path`), and gives the same files as globs (`SECRET_PATH_GLOBS`) for harnesses to deny looks and research (`Capabilities::denies_secret_paths`: Claude Code yes, OpenCode `read` only, Codex no) — never loosen any of it without tests. What it is doing is an in-memory activity board (`doppel/activity.rs`) the face's moods and the inbox's "Working for you" show. Effort follows each project's tempo (`doppel/tempo.rs`: active / production / quiet) instead of timers, and cheap online scouts research the dependencies the code leans on (`doppel/deps.rs`). On by default (opt-out). It dispatches a stronger agent for read-only research and starts fixes from the backend (`commands/doppel/dispatch.rs`) as an ordinary visible session in a fresh worktree with least-privilege flags. Watches are a registry (`doppel/sources.rs`); projects can add their own watches and routines, and anything declared in a committed file runs only after the user allows it once. Items tick themselves: a `doppel:<id>` marker in a launch prompt claims an item, the session finishing lands it, the next look verifies it. See `docs/doppel.md`.

## CI

`ci.yml` runs on every push to `main` and on PRs:
- **hooks job** (ubuntu): prek full suite (format, clippy, lint, typos, deps)
- **rust job** (matrix: macOS ARM64/x86_64, Linux x86_64/ARM64): `cargo build --locked` + `cargo test`
- **frontend job** (ubuntu): `tsc --noEmit` + vitest

`release.yml` uses release-plz to open a release PR and, on merge, creates a GitHub Release + builds signed/notarized macOS bundles and Linux deb/AppImage.

## Key constants

| Constant | Value | Location |
|---|---|---|
| Coalesce quiet gap | 4 ms | `raum-tmux` |
| Coalesce max-hold | 16 ms | `raum-tmux` |
| Flush threshold | 131 072 bytes | `raum-tmux` |
| Silence threshold (default) | 10 000 ms | `raum-core` |
| Config write debounce | 500 ms | `raum-core` |
| xterm scrollback | 10 000-line resident window, grows by 10 000 per top-scroll load from tmux, max 100 000 | frontend (`scrollbackConfig.ts`) |
| Quickfire history | 100 entries | frontend |

## Dependencies & Licensing

`deny.toml` enforces allowed licenses (MIT, Apache-2.0, BSD-2/3, ISC, Unicode-3.0, etc.) and blocks unmaintained/yanked crates via cargo-deny. Run `task deps:audit` to check. `cargo-machete` (`task deps:unused`) flags unused Cargo dependencies.
