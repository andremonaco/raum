# AGENTS.md

## What is raum?

**raum** is a lightning-fast, recoverable terminal orchestrator for AI agent harnesses (Claude Code, Codex, OpenCode). Every pseudo-terminal runs inside a tmux session (`-L raum` socket) so the app can crash-restart without killing agents. Built with Tauri v2 (Rust backend), Solid.js (frontend), and a native Swift terminal grid (Ghostty) that draws the panes and their terminals above the webview. Target platform: macOS 26 or later (arm64 and x86_64) — macOS only.

## Tech Stack

| Layer | Technology |
|---|---|
| Desktop shell | Tauri v2 |
| Backend language | Rust (edition 2024, MSRV 1.90, stable) |
| Frontend framework | Solid.js + TypeScript (ES2022) |
| Frontend build | Vite + bun |
| Styling | Tailwind CSS + Kobalte UI primitives + CVA |
| Terminal grid + renderer | Swift package `native/RaumTerm` → `libRaumTerm.dylib` (AppKit + Ghostty 1.3.1, built from pinned source with Zig 0.15.2 by `task native:ghostty` and wrapped by `libghostty-spm`'s Swift layer as a local package — no prebuilt Ghostty, pins in `native/ghostty/pins.env`; Xcode 26+ with its Metal Toolchain), shipped in `raum.app/Contents/Frameworks` and loaded at runtime. It draws every pane's frame, header and tabs and a Ghostty terminal for every agent and shell tab with a session. Required: if it is missing or fails to load, raum shows a full-window error screen (reinstall) instead of the grid; there is no web terminal. |
| Code editor | CodeMirror v6 |
| Grid layout | custom BSP split-tree grid (`frontend/src/components/terminal-grid/`) |
| Async runtime | Tokio (full features) |
| File watching | notify (FSEvents) |
| Package manager | bun (frontend), Cargo workspace resolver v2 |

## Repository Layout

```
crates/
  raum-core/       # shared types, config model, AgentAdapter trait, state machine
  raum-tmux/       # tmux session lifecycle, control-mode client, output coalescer (4 ms quiet-gap / 16 ms max-hold / 128 KB flush)
  raum-hydration/  # worktree creation, copy/symlink manifests, path-pattern grammar
  raum-hooks/      # harness hook-script writer, Unix domain IPC socket server
src-tauri/
  src/
    lib.rs         # Tauri setup + command registration
    state.rs       # AppHandleState (ConfigStore, adapters, …)
    native_term.rs # loads libRaumTerm.dylib and drives the native grid
    commands/      # Tauri IPC handlers: agent, config, files, github (PRs + review
                   #   gate), hotkeys, notifications, project, review, search,
                   #   terminal, updater, worktree, …
frontend/
  src/
    app.tsx        # root component, rehydrates runtime layout from TOML on launch
    stores/        # Solid.js reactive stores (agent, project, terminal, worktree, layout)
    components/    # UI tree: TopRow, Sidebar, TerminalGrid, TerminalPane, OnboardingWizard, …
    lib/           # keymapContext, notificationCenter, helpers
native/
  RaumTerm/        # Swift package → libRaumTerm.dylib: native terminal grid; build output in its .build/
  ghostty/         # Ghostty built from source: pins.env, build.sh, zig.sh, notices.py (THIRD-PARTY-NOTICES); output in its .build/
  PLAN.md          # native grid contracts and build waves
docs/              # quickstart, config reference, harness integration, release process
.github/workflows/ # ci.yml (lint + test, macOS), propose-release.yml (release PR),
                   #   release.yml (tag, build, notarize, publish, Homebrew cask)
```

## Taskfile — primary entry points

Install the `task` CLI, then:

```bash
task install        # bun install + fetch fonts (run once after a fresh clone)
task dev            # native:build, then cargo tauri dev  (hot reload)
task build          # native:stage, then cargo tauri build  (release bundle .app / .dmg;
                    #   NATIVE_ARCH=x86_64 builds library and app for Intel)

task native:zig     # once: install the pinned Zig (checksum-verified) into native/ghostty/.build
task native:ghostty # build Ghostty from pinned source (no-op when current; first step of the three below)
task native:build   # swift build the native terminal library (strictly at Package.resolved)
task native:test    # swift test it (also part of test:all)
task native:stage   # build + stage it for bundling (NATIVE_ARCH=arm64|x86_64)
task native:load    # load a built library in a fresh process (LIB=…, NATIVE_ARCH=…)

task check:all      # typecheck + cargo check + clippy + oxlint + taplo + shellcheck + actionlint + typos + machete
task fmt            # rustfmt + oxfmt + taplo (write in place)
task fmt:check      # same, CI read-only

task test           # vitest (frontend unit tests)
task test:rust      # cargo test (workspace)
task test:all       # vitest + cargo test + native:test

task clippy         # cargo clippy -D warnings
task typecheck      # tsc --noEmit (frontend)
task lint           # oxlint (frontend)
task lint:toml      # taplo format --check
task lint:sh        # shellcheck native/ghostty/*.sh, scripts/**/*.sh
task lint:actions   # actionlint .github/workflows (shellcheck on run: blocks)
task lint:tools     # fetch the pinned shellcheck + actionlint (scripts/lint-tools.env, checksum-verified)

task typos          # typos spell-check
task deps:unused    # cargo-machete
task deps:audit     # cargo-deny check

task hooks:install  # wire prek pre-commit + pre-push git hooks
task hooks          # run all prek hooks against every file (dry-run equivalent)
```

## Pull request workflow: the review gate

Every pull request in this repo goes through raum's **review gate** before it
opens. It is one step, the same for every agent, and it runs by itself — do
not start it, replace it, or work around it.

1. Open pull requests with `gh pr create` (in a raum terminal `gh` is raum's
   wrapper), not as a draft, and not through the web UI or a raw API call.
2. If the commit checked out has not been reviewed yet, `gh pr create` opens
   nothing: it starts the review and exits non-zero. raum runs the configured
   reviewers in the background, in your worktree: by default one that ships
   (reviews, fixes, commits; pushes only a branch that already has an
   upstream) and a read-only second opinion, on whichever agent harnesses are
   installed. Their own commits count as reviewed — `git status` / `git pull`
   before you keep working on the branch.
3. `raum gate status --wait` blocks until the gate has finished. Exit `0`:
   nothing blocks — run the same `gh pr create` again. Exit `1`: it failed —
   the command prints each reviewer's log file; read the findings, fix them,
   commit, and run `gh pr create` again (it reviews the new commit). Exit
   `3`: still running, or the commit checked out has not been reviewed yet.
   Exit `2`: raum's config could not be read — tell the user, do not merge.
4. Once the pull request is open, pushes are reviewed again; a pull request
   opened some other way is reviewed once raum sees it. **Never merge while
   `raum gate status` exits non-zero.** Only the user can skip the gate
   (GitHub tab in raum).

If `RAUM_REVIEW_GATE=1` is in your environment you *are* a gate reviewer:
review the branch, do not open a pull request, and end with the
`RAUM_GATE: PASS` / `RAUM_GATE: FAIL` line you were asked for.

Reviewers and behaviour are configured in **Settings → Pull requests**
(`[pull_requests.review_gate]` in `config.toml`). The review before the pull
request needs no GitHub integration; the after-PR safety net does. See
`docs/github-integration.md`, "Review gate". Code: `src-tauri/src/gh_wrapper/`
(the `gh` wrapper: which calls open a pull request, fail-open, the zsh
startup files that keep it first on `PATH`), `src-tauri/src/commands/github/
review_gate.rs` (service), `crates/raum-core/src/review/gate.rs` (the
ship/review instructions, verdict parsing), `crates/raum-core/src/doppel/
harness/` (per-harness headless invocation and permissions: `gate_command`
and `gate_flags` on the harness contract doppel also runs on).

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

Most of that growth is one leak: on macOS every incremental rebuild leaves
the previous set of `.rcgu.o` files in `debug/deps` (split-debuginfo
`unpacked`), gigabytes a day under agents that rebuild tests all day.
`task target:prune` (`scripts/prune-stale-objects.sh`) deletes every object no
binary's debug map still names, without causing a rebuild; `task dev` and
`task test:rust` run it first.

## Code Quality & Formatting

- **Rust:** `rustfmt` (edition 2024, `max_width = 100`); clippy pedantic with `unsafe` denied globally
- **TypeScript/JSX:** oxlint + oxfmt (print width 100, 2-space indent) — replaces ESLint/Prettier
- **Dropdowns:** never a native `<select>` (its menu is drawn by the system); use `Select` from `frontend/src/components/ui/select.tsx`, and give harness options their monochrome icon (`HARNESS_ICONS`, `mono`)
- **TOML:** taplo
- **Spelling:** typos-cli (ignores hex/SHA patterns; project-specific allow-list in `_typos.toml`)
- **Shell scripts / workflows:** shellcheck (`native/ghostty/*.sh`, `scripts/**/*.sh`) and actionlint (`.github/workflows/`), pinned with their archive sha256 in `scripts/lint-tools.env` and fetched into the git-ignored `scripts/.build/lint-tools` on first use (`scripts/lint-tools.sh`); nothing is installed globally
- **Pre-commit:** prek (Rust-native; configured in `prek.toml`) runs fmt, clippy, machete, deny, taplo, shellcheck, actionlint, typos, oxlint, oxfmt

Install hooks once with `task hooks:install` so the chain runs automatically on commit.

## Architecture: how the pieces connect

1. **Config & Projects** (`raum-core`) — `ConfigStore` writes TOML synchronously with atomic file swaps; only display-only `sessions.toml` updates are coalesced (500 ms). Projects have worktrees defined in the TOML; config is reloaded by the file-watcher.
2. **Terminals** (`raum-tmux`) — `TmuxManager` owns the tmux socket. Each pane is a named tmux session. Pane I/O streams through a control-mode tmux client (`tmux -C attach`): tmux delivers the raw pane bytes losslessly (no redraw-compression) and Ghostty, in the native grid, parses them. `StreamCoalescer` batches output (flushes on a 4 ms quiet gap, capped at 16 ms max-hold, or 128 KB flush) before handing it to the native grid (`native_term.rs`) for the sessions a snapshot routes to it; the output of a parked pane is dropped (tmux keeps it). No session output reaches the webview.
3. **Hook injection** (`raum-hooks`) — `HookScriptWriter` injects `<raum-managed>…</raum-managed>` JSON blocks into harness config files (Claude Code `settings.json`, Codex config, etc.) so hooks survive edits outside raum.
4. **Worktree hydration** (`raum-hydration`) — makes new git worktrees runnable: by default every gitignored path of the project root (dependencies, build output, env files) is cloned copy-on-write into the worktree (`plan.rs` builds the list, `hydrate.rs` applies it with one `clonefile` call per path); a project can adjust single paths or switch to manual copy/symlink lists. For what a clone cannot carry over (Python virtualenvs) an agent writes a `postCreate` script that raum activates and runs in the worktree that prompted it and rewrites when the project later needs more (next to the user's own hook, or a script they edited, it waits for approval instead): `raum-core/src/worktree_setup.rs` holds the instructions and reply parsing, `src-tauri/src/commands/worktree_setup.rs` runs the agent headless and read-only through the same per-harness entry point as the review gate (`HeadlessHarness::gate_command` with setup-specific flags). Worktree paths come from a path-pattern DSL; branch slugs derived from a configurable prefix (none / username / custom).
5. **Tauri IPC** (`src-tauri/commands/`) — thin handlers that delegate to the four crates via `AppHandleState`. Frontend talks exclusively through `invoke()` calls. Commands an agent's final reply asks its user to run (`raum-core/src/suggested_commands.rs` parses the reply at each turn end) show as a card on its pane, run either through the harness's own `!` escape or in a shell pane below it whose output can go back to the agent (`commands/agent/suggest.rs`, screen-checked typing in `prompt_delivery.rs`; `docs/harness-integration.md`, "Suggested commands").
6. **Frontend** (`frontend/`) — Solid.js stores mirror backend state. `TerminalGrid` is a custom BSP split-tree grid; the web layout store owns the layout, and `lib/nativeGrid.ts` publishes it to the native grid as snapshots and turns the grid's events (focus, tabs, splits, pane and tab drags, dividers, maximize) back into store calls. The native grid draws every pane's frame, header, tabs, dividers and terminal. The web keeps, per tab, a `TerminalPane` that draws no terminal but owns spawn, reattach and recovery and the pane's web overlays (find box, in-pane menu, exit and recovery overlays), and per pane an overlay frame (review picker). Files dropped from Finder are taken by the native grid and pasted into the pane's session. `app.tsx` asks `native_grid_status` first and shows the error screen instead of the app when the library did not load.
7. **doppel** (preview; `raum-core::doppel`, `src-tauri/commands/doppel/`) — the user's "second self". Always written lowercase, "doppel", in everything a user reads (UI, docs, prompts, messages); only code identifiers are capitalised. Marked "Preview" in the chat header and docs until it has been proven in daily use; keep the mark when touching either. One thing to the user (the x² face in the top row, one chat for all projects, plain bubbles back and forth: cards, questions and briefings are messages in it headed by their project, actions sit in a message's ⋯ menu, only a question doppel asks has buttons (Allow / Not this one; Allow / Not these for its one check question), `@project` addresses a project, `doppel-chat.tsx`; the chat's header has one button, a gear to Settings → doppel, which holds only the switch, the harness it runs on, the budget in that harness's terms (share of the plan or dollars a day; how the harness is paid for is read from `usage/billing.rs`, never asked; under it one read-only line of what doppel cost and what came of it in the last 7 days, `doppel_week`, the same per project in its own settings) and the projects with a name and a switch each, nothing else per project; what it knows about a project, how it understands it (read-only, `settings-modal/doppel-understanding.tsx`), and where the project stands (read-only, ⋯ → Not right, `settings-modal/doppel-situation.tsx`), is in that project's own settings under doppel (`settings-modal/doppel-project.tsx`); everything else the user tells it in the chat, so never add a toggle for behaviour, or a list of what it was told or allowed, there), one brain per project underneath (ledger, permanent memory, journal, thread, budget in `state/doppel/doppel.db`, SQLite; `doppel/store.rs`). Settings resolve per project through `config::resolve_doppel_config` (global, then the project's own `project.toml`, then the committed `.raum.toml`, which may only make doppel do less). Journals prompts (each with who wrote it: typed, another session's message, doppel's own launch prompt, text raum sent, or unknown; only typed prompts and the turns they start count as the developer working or teach reflection) and finished turns, polls watches on a heartbeat across the lifecycle (`gh`: PRs waiting on the user, CI, security alerts, Dependabot, deployments, issues; local audits), and runs the default harness headless on a cheap model (read-only, outside tmux, never mid-turn) to keep a small ledger of what nobody is handling; every look decides each new journal entry from a fixed list and code refuses an answer that skips one (`doppel/look.rs`); text written outside the project (issues, other people's pull requests, web research and ideas, custom watches and committed routines nobody vouched for, and a `DOPPEL.md` or committed `.raum.toml` instructions until the developer approved that exact content: `doppel/approval.rs`, one question per path and content raised by code and answered only by the `doppel_text_approve` click) never reaches the look: a separate `HeadlessMode::Digest` run (zero tools) reads it and can only add cards tied to the sources it was shown (`doppel/prompt/outside.rs`, `Ledger::apply_outside_ops`), each run behind its own journal cursor (`authority::windows`); the look sees such a card only as its id and sources, no op of any run changes or closes it (code closes it when its source ends, `Ledger::close_outside_cleared`), and a run's authority is computed from what code put into its prompt (`doppel/authority.rs`, `build_look`) — keep it that way; prompt changes are measured with the replay set (`commands/doppel/service/replay/`) before they ship. Everything harness-specific goes through the harness contract (`doppel/harness/`: one `HeadlessHarness` impl per harness, `Capabilities` instead of matching on `AgentKind`; read-only is enforced by the harness, never by the prompt alone). A message to doppel goes to the project its reply, a leading `@project` or `@all` names, else the active one (never one a model picks); it is stored first, then a separate tool-less run sees only that message (and the one it answers) and sorts it into effects (`doppel/chat_prompt.rs`, `commands/doppel/service/chat.rs`); code applies them, stores them per message (`message_effects`, `doppel/effects.rs`) with a generated receipt and Undo (the chat's ⋯ menus come from `doppelMessageActions` in `frontend/src/lib/doppel.ts`), committed in one transaction with the change and the message's state (`DoppelStore::commit_turn`; config writes are settled place by place from the stored before/after), and asks before anything that narrows what doppel watches or starts a paid run (answered once, by a click: `doppel_effect_confirm`; a start from a question counts as the user's click on the card); Undo in the message's ⋯ menu puts back only what is still as the effect left it (`doppel_effect_undo`), and at start raum settles owed config writes before it resumes the last hour's unfinished messages (`DoppelService::on_start`); the focus, dated promises and "people rely on it" arrive this way too (`doppel/situation.rs`), and so do notes on how the project works, kept in the developer's own words, corrections to the project model and checks left out of the open check question (`doppel/understanding.rs`), never a check allowed; release steps can be declined there, never approved; only a question, or a message that changed nothing, gets an answer, from a separate read-only run that may keep only `know` and `probe` and whose context code assembles from the kept conversation with SQLite FTS5 (`doppel/context.rs`); it learns per category from what the user dismisses or leaves alone and says so. Its lessons about the developer come from a reflection that runs as `HeadlessMode::Digest` (zero tools) on only what the developer did themselves, each with an id (typed prompts, their messages to doppel, their clicks: `commands/doppel/learning.rs`), and code keeps a lesson only when every id it cites was shown to that run (`doppel/learning.rs::apply_learning_ops`; no other run writes lessons) — keep it that way. Lessons reach other runs only through `prompt::lessons_section` (at most `LESSONS_SHOWN`, grouped by origin, never a contradicted one) and a fix brief only through `prompt::writing_lessons_section` (habits that pass `Lesson::may_reach_writing_run`: typed or kept). The same reflection may propose one line for the project's instruction file (its `convention` op: only on at least three typed prompts or messages from two sessions, never a line the file already says or one the developer declined, at most one a week); the file is the one most harnesses in use read, from the harness contract (`HeadlessHarness::project_instruction_files`, `instruction_import`; `doppel/instructions.rs`), the question's text is code-made, and only the developer's Allow (`doppel_convention_answer`) accepts it: code then commits exactly that line in its own worktree (`commands/doppel/convention.rs`) and the publisher handles it like a fix (`PublishKind::Convention`), where only a commit of exactly the allowed line waives the hold for agent instructions. Whether a merged line helped is measured, not asked: the reflection's `recur` op can cite only typed prompts from the two weeks after the merge (`learning::recur`), code counts the sessions in that window (`learning::sessions_after`) and marks a line gone from the default branch `Reverted` (`convention::line_gone`, git's pickaxe, never a fetch). Whether a lesson changes doppel's own decisions is measured too: at most once a week per project at full pace, a background look that showed lessons runs again with only its lessons section replaced (`learning::shadow`, `DoppelService::run_shadow`), code compares the two answers' adds, resolves and escalations and counts `Lesson.credit`, and the second answer is never applied — keep it that way. A line merged in two projects is proposed by code, never a model, for the developer's own instruction files (`learning::developer`, `HeadlessHarness::user_instruction_file`); only the Allow writes it, inside raum's marked block (`instructions::insert_in_raum_block`; a link, a file that is not text or a block it cannot tell apart is left alone), and the receipt's Undo (`doppel_user_line_undo`, `commands/doppel/user_line.rs`) takes it out only where it is still as written. Once a week code alone posts what it picked up (`learning::weekly_entry`, `post_weekly`), with Keep and Forget per lesson in that message's ⋯ menu (`doppel_lesson_keep`), and counts what it learned and wrote down (`learning::counts`, `DoppelStore::effect_counts`); no model writes that message. A mute it learned is its own conclusion, never shown to a run as the user's instruction (`Ledger::switched_off` is the user's, `is_muted` either): its watch is still collected but not journalled, no ideas or scouts run for it, and the user acting in that category ends it (`Ledger::unlearn`). After a release that went well code proposes its steps as a release recipe, approved only by the owner's click and followed on the next release as a free code-only duty (`doppel/understanding/recipe.rs`, `DutyKind::Recipe`); a chat turn can only decline one. It studies each project ("getting to know" in the UI, hydration in `doppel/hydrate.rs` — unrelated to worktree hydration in `raum-hydration`): on register, on switching doppel on, on demand and weekly, one project at a time, raum itself reads docs, every harness's recent chats (`review/transcript/sessions.rs`), git/PR state and infra files (variable names only), redacts them, and hands them to `HeadlessMode::Digest` runs that have zero tools on every harness — keep it that way. It first surveys the repository by code (`doppel/understanding/survey.rs`: numbered, redacted material per life stage, and what code can note alone); the passes fill the project model (`doppel/understanding.rs`) only through `apply_study_ops` (`doppel/understanding/study.rs`), which keeps an entry only when a cite checks out against the lines that pass was shown (`survey::verify`), refuses `probe`, and is the only writer of entries (`Ledger::apply_ops` refuses `entry`/`absent`); gap passes follow until none is left (converged), each budgeted like a study, and a daily code-only freshness check (`Understanding::freshen`) moves cites, marks stale and sends changed stages to a directed study. Log targets (`doppel/knowledge/targets.rs`: a provider and scope values, the command built by code from a fixed template and checked by `validate_probe`) are the only way doppel reads logs: a chat turn's log read becomes a proposal (`LogTargetRoute::Chat`; a look's is refused), a paused log probe becomes an allowed target only when the template reproduces it exactly, and a proposal is allowed only by `answer_checks` (`Knowledge::allow_target`), the owner stops or removes one only in the project's settings (`doppel_log_target_set`, which cannot allow), and no model op allows or removes one. An allowed target is read by code (`commands/doppel/duties/operate.rs`: the argv `LogProvider::fetches` builds, `check_fetch` again before it runs, reduced at once by `doppel/logs.rs`, the raw text dropped) and judged by code (`doppel/duty/operate.rs::judge`); only its tool-less `HeadlessMode::Digest` explain step sees redacted samples, its answer is outside-derived and never starts work, and a look gets only the code-made line — keep it that way. Azure log reads are fixed query shapes built by code (`LogProvider` in `doppel/knowledge/targets.rs`, `AzureShape` in its `azure.rs`), never a query a model wrote — keep it that way. A part of the project model's operate stage becomes a target proposal only through the check question (`doppel/duty/operate.rs::observe`, `Knowledge::propose_target_for_part`), and `operate_sight` says what doppel sees of it. Checks (probes) on what runs are built by code only (`doppel/understanding/checks.rs`: `STATUS_CHECKS`, `LOOKUPS`, from verified parts whose values pass `scope_ok`, each command passing `validate_probe` alone) and asked as one question (`open_check_question`); `answer_checks`, reached only from the `doppel_checks_answer` click, is the only path to an allowed check, and a look's `probe` op is refused before the first overview — keep it that way. It keeps a project model (`doppel/understanding.rs`): nine lifecycle stages with fixed slots, every entry citing a file line or the chat it came from, completeness and staleness decided by code, and nothing elective starts before its first overview has been shown. The read-only checks it wants are built by code from parts verified in the files and asked as one set (`doppel/understanding/checks.rs`; each command still passes `doppel/knowledge.rs::validate_probe` — never loosen it without tests); a chat turn can only leave one out. Secrets: `doppel/secrets.rs` redacts what doppel journals, learns and puts into prompts, names the credential files raum never reads (`is_secret_path`), and gives the same files as globs (`SECRET_PATH_GLOBS`) for harnesses to deny looks and research (`Capabilities::denies_secret_paths`: Claude Code yes, Codex yes through a per-run permission profile instead of `--sandbox`, OpenCode `read` only) — never loosen any of it without tests. What it is doing is an in-memory activity board (`doppel/activity.rs`) the face's moods and the chat's header and typing line show. How often it checks follows each project's cadence (`doppel/tempo.rs`: active / production / quiet, cadence only: every watch runs at every tempo) instead of timers. What it works on is picked by code from the project's situation (`doppel/situation.rs`: commitments, focus, activity, each dated with an origin, filled every six hours by a code-only inventory in `commands/doppel/situation.rs`; a focus is drafted only from what the developer typed and their own commits, labelled a guess, and expires; at most one question a week, raised by code only) by `doppel/select.rs::rank_work` (due work → commitments at risk → someone waiting → focus → upkeep; between projects the longest-waiting first; one picker for the whole app, `commands/doppel/pick.rs`, at most one such look in flight; a duty it follows for days takes a paid model step only when the picker chooses it, through the same budget gates as a look plus its kind's caps (`doppel/duty/work.rs::step_gate`), one step at a time across the app (`commands/doppel/duties/work.rs`)), and the run is told "this run: X, because Y" (`prompt::render_this_run`); every look is told where the project stands. A look picked for a guess, or any run before the project's first overview (`Understanding::ready`, `doppel/understanding.rs`), never starts research, a fix or a probe on its own; before that overview the picker keeps only due work and a beat starts no scouts, focus draft or situation question (`service.rs::elective`) and opens no exploration; after it, every look carries "# How this project works" (`Understanding::prompt_lines`), model-written project and operations facts give way to the model (`Ledger::apply_ops` refuses such a `know`), and `files_say_deployed` reads the model; and nothing infers that nobody depends on a project. The share of the budget and the dependency research follow the situation too (`Situation::weight`, `scout_batch`), and cheap online scouts research the dependencies the code leans on (`doppel/deps.rs`). Off until the user switches it on (opt-in); wherever it is switched on the usage disclaimer (`DOPPEL_USAGE_DISCLAIMER`) is shown. The user sets only a budget (a share of the plan, or dollars a day: `daily_budget_cents`, enforced by `DoppelService::budget_spent` for everything doppel starts on its own) and doppel paces itself by what is left of it (`doppel/tempo.rs::Pace`, `DoppelService::pace`); the run caps are safety defaults, not settings. It learns what it may do on its own from the user's own clicks and asks once in the chat (`doppel/trust.rs`, `doppel_permission_set`): no model output may ever raise or answer that question, and a chat turn can only take a permission back (the `ask` op, `ask_changes` in `commands/doppel/service.rs`: `auto` becomes `ask`, `off` stays off; `mode = "web"` switches `research_web` off, `Effect::WebOff`, `chat.rs::take_web_back`), never grant one; switching the web back on is Undo on that receipt or the config — keep it that way. What doppel stores that can steer it carries its origin (`doppel/origin.rs`): a fact from outside text never changes a project's tempo, and no model op removes a probe or what the developer added. Who wrote a prompt is recorded where raum delivers it (`provenance.rs`: every path that types or launches a prompt writes a `Deliveries` record first) and matched to the submission; text markers only ever lower trust, and a prompt nobody can vouch for is `unknown` — a new delivery path must record itself. What a chat message changed is recorded by code in `message_effects` (`doppel/effects.rs`), committed in one transaction with the change and its receipt (`DoppelStore::commit_turn`), and said from there, never from the model's words; a config write it owes is reconciled after a restart (`reconcile_pending_writes`). Thread text is redacted before it is written (`ThreadMessage::scrub`, in `doppel/store.rs`), and the conversation's search index (`thread_fts`, SQLite FTS5 kept by triggers) holds only that redacted text — keep it that way. It dispatches a stronger agent for read-only research (with the web on the developer's click, and on research it starts on its own unless the project's `research_web` is off: `HeadlessMode::Research { web }`, `doppel/headless.rs::research_web`, resolved through `resolve_doppel_config` where `.raum.toml` may only switch it off; a report from a run with the web is `ModelFromOutsideText` in `DoppelItem::research_origin`, so its card gets no automatic fix, its "unfounded" never closes the card, its worker counts as outside and its push is held; keep that tied to whether the run had the web, not to who started it) and starts fixes from the backend (`commands/doppel/dispatch.rs`) as an ordinary visible session in a fresh worktree, sandboxed without network so it cannot push (`HeadlessHarness::worker_flags`, `Capabilities::isolated_worker`; no isolatable harness means the brief goes to the user instead). Reviewers of doppel's fixes run the same way (`GatePosture::Isolated`). raum pushes only the exact commit a finished, passing review covered (`commands/doppel/publish.rs`) and asks first when it touches CI, publishing, agent instructions or git hooks. Watches are a registry (`doppel/sources.rs`); projects can add their own watches and routines, and anything declared in a committed file runs only after the user allows it once. Beyond watches it follows duties of five more kinds (`doppel/duty/`): an issue or a hard dependency update to a decision, a tidy pass in which the model only judges what the project's own tools and git found, exploration toward a focus, and error counts from a log target the user allowed. Log lines are reduced by raum to counts and signatures (`doppel/logs.rs`) before any model sees them, and a look never gets a raw line — keep it that way. An issue waiting for an answer is followed as a duty (`doppel/duty/respond.rs`, `commands/doppel/duties/respond.rs`): its text is fetched at step time, never stored, read only by a `HeadlessMode::Digest` run, and a card made from it is marked outside input, so no fix of it starts without a click — keep it that way. A Dependabot update or critical/high alert that needs a decision is followed the same way (`doppel/duty/maintain.rs`, `commands/doppel/duties/maintain.rs`); its step sees only what code made (package and versions parsed and checked from the title, check names, the log reducer's counts, classes and project places, usage lines), never a pull request body, release notes, advisory text or a raw log line, which is why its fix may start on its own where fixes may — keep it that way; a fix it suggests with no place code confirmed starts one investigation of its own per head where `research = auto`, with the web unless `research_web` is off (`maintain::wants_investigation`, `StepEnv::auto_research`). A tidy pass is due by the project's activity (`doppel/duty/tidy.rs`, `commands/doppel/duties/tidy.rs`): code finds merged branches, old worktrees, the developer's own old TODOs and what the project's own dead-code tools report (argv only, scrubbed environment, no install, no build, no project script), a tool-less `HeadlessMode::Digest` run judges only the code findings, from raum's excerpts, and must judge each exactly once; branches and worktrees are listed by code, deleted only on a click and only while their tip is still the merged one. Exploring toward the project's focus is a duty too (`doppel/duty/evolve.rs`, `commands/doppel/duties/evolve.rs`): code decides when one is due from the focus (the owner's, or a guess backed by their own prompts or commits on two days), `research` and the pace, and stamps it only once a run worked; one doppel starts on its own is the duty's step in triage shape, which reads the project and never the web on any harness, an offer is a tool-less `HeadlessMode::Digest` run, and only the developer's click on ⋯ Explore runs research with the web (`Research::Explore`, refused unless it is a click) — keep it that way; a chat turn may set the focus or mute `ideas`, never raise `research`. doppel runs only while raum runs: quitting raum records the quit and what was cut off and kills every process doppel started (`commands/doppel/process.rs`, `kill_all_groups`; tmux sessions are untouched); the next start stores the span as a gap (`runtime_gaps`, `doppel/runtime.rs`, `commands/doppel/runtime.rs`), lists on it what came due without writing to any duty, starts again only an investigation the developer asked for, and the briefing says first when raum was closed; the first beat after any start hands what the quit left owed on doppel's fixes and lines (a finished worker, a review cut off, a push without its pull request) back to the publisher (`commands/doppel/runtime.rs::owed`). Items tick themselves: a `doppel:<id>` marker in a launch prompt claims an item, the session finishing lands it, the next look verifies it (a `resolve` needs a note and is refused while the item's watch or health check still reports it or its fix's pull request is open: `Ledger::resolvable`; only a working or waiting session covers its task or can claim an item). What doppel owes is a duty (`doppel/duty/`, table `duties`): code opens and closes duties from evidence — a check a session left open followed per check, worktree and revision to its own receipt or a CI workflow known to run it, a failure that stays until a watch that covered it reports it gone, a fix followed past merge to the intended deployment and a fresh check of the symptom, an investigation's decision — and the model only judges inside one; the chat never says all clear while a failure is open. The developer's reply on a duty's message decides it (`doppel/duty/work.rs::apply_reply`, applied in `commands/doppel/service/chat.rs::decide_duty`: agreed, wrong, not wanted, already handled, corrected); a reply never starts, spends or grants anything, and on a message written from outside text it is only recorded — keep it that way. See `docs/doppel.md`.

## CI

`ci.yml` runs on every push to `main` and on PRs:
- **hooks job** (`macos-26`): prek full suite (format, clippy, lint, typos, deps) — on macOS so clippy compiles the macOS-only code
- **rust job** (`macos-26`, arm64): `cargo build --locked` + `cargo test`
- **native job** (`macos-26`, Xcode pinned by `XCODE_VERSION`): builds Ghostty from source (`task native:ghostty`, cached under its build key: pins, scripts, licence texts, Xcode version and build), builds and tests `native/RaumTerm`, stages it for arm64 and x86_64 (`task native:stage`) and loads each staged library (`task native:load`, x86_64 under Rosetta). On pull requests it runs only when `native/`, `Taskfile.yml`, `ci.yml` or `src-tauri/src/native_term.rs` changed (the `changes` job); on pushes to `main` always
- **frontend job** (ubuntu): `tsc --noEmit` + vitest

Every action is pinned to a full commit SHA with its version as a trailing comment (`uses: <action>@<sha> # vX.Y.Z`; `dtolnay/rust-toolchain` pins a `stable` branch commit and passes `toolchain: stable`), and downloaded tools (Task, prek) are pinned by version and sha256. Never use a tag or branch ref; `.github/dependabot.yml` bumps the pins monthly in one `chore(ci)` PR.

`propose-release.yml` opens (or refreshes) the `chore(release): vX.Y.Z` PR from the conventional commits since the last tag. Merging it makes `release.yml` tag the release (release-plz), build signed and notarized macOS bundles for arm64 and x86_64 with the native library inside, verify them (including loading the bundled library, the x86_64 one also on an Intel runner) before uploading anything, write `latest.json`, publish the GitHub Release and bump the Homebrew cask. `release.yml` run by hand with `dry_run` builds, signs, notarizes and verifies a branch without tagging or publishing. See `docs/release.md`.

## Key constants

| Constant | Value | Location |
|---|---|---|
| Coalesce quiet gap | 4 ms | `raum-tmux` |
| Coalesce max-hold | 16 ms | `raum-tmux` |
| Flush threshold | 131 072 bytes | `raum-tmux` |
| Silence threshold (default) | 10 000 ms | `raum-core` |
| Worktree status recompute gap | 2 × last compute, 200 ms – 2 s; at least 5 s while unfocused | `src-tauri` (`commands/worktree/status_service.rs`) |
| Status git timeout | 30 s | `src-tauri` (`commands/worktree/status.rs`) |
| Concurrent `gh` processes | 4 | `src-tauri` (`commands/github/gh.rs`) |
| Pull-request poll | one query per repository; 10 s building / 90 s settled / 5 min no PR | `src-tauri` (`commands/github/pr_service.rs`) |
| `sessions.toml` display-update coalescing | 500 ms | `raum-core` (`store.rs`) |
| tmux `history-limit` | 100 000 lines | `raum-core` (`TMUX_HISTORY_LIMIT`) |
| Native terminal history | newest 10 000 rows seeded from tmux, +10 000 per scroll to the top, up to the `history-limit` | `src-tauri` (`commands/terminal/native_seed.rs`) |
| Pane parking (native terminal released) | after 30 000 ms hidden | frontend (`terminal-grid/surfaces.tsx`) |

## Dependencies & Licensing

`deny.toml` enforces allowed licenses (MIT, Apache-2.0, BSD-2/3, ISC, Unicode-3.0, etc.) and blocks unmaintained/yanked crates via cargo-deny. Run `task deps:audit` to check. `cargo-machete` (`task deps:unused`) flags unused Cargo dependencies.
