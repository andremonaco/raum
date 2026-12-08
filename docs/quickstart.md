# raum quickstart

A five-minute tour that takes you from a fresh install to a running Claude
Code pane in a worktree.

## 1. Install prerequisites

raum shells out to two external binaries on startup. Both must be on your
`PATH` before you launch the app — the dependency modal blocks the UI
otherwise.

| Tool  | Minimum version | Install                                           |
| ----- | --------------- | ------------------------------------------------- |
| tmux  | 3.2             | `brew install tmux` |
| git   | 2.30            | `brew install git`  |

Optional (only required if you want to spawn the matching harness):

| Harness      | Binary     | Notes                                   |
| ------------ | ---------- | --------------------------------------- |
| Claude Code  | `claude`   | <https://github.com/anthropics/claude-code> |
| Codex        | `codex`    | OpenAI Codex CLI                        |
| OpenCode     | `opencode` | <https://github.com/opencode-ai/opencode> |

Also optional: GitHub's `gh` CLI (2.42 or newer) plus a `gh auth login`. With
it, raum shows pull-request status, checks, deployments and releases per
worktree and can merge from the UI — see
[GitHub integration](./github-integration.md). Without it, nothing changes.

Install raum itself (macOS 26 or later): `brew install --cask
andremonaco/raum/raum`, or download the Developer ID-signed and
Apple-notarized `.dmg` from the [latest release][releases]. Both paths launch
from Finder without Gatekeeper prompts.

[releases]: https://github.com/andremonaco/raum/releases/latest

### Building from source

The commands are in the [README](../README.md#build-from-source)
(`task install`, `task dev`, `task build`). Besides Rust, bun, tmux, git,
[Task](https://taskfile.dev) and Tauri's CLI (`cargo install tauri-cli
--version "^2" --locked`, which `task dev` and `task build` run as `cargo
tauri`), you need **Xcode 26 or newer** (Swift 6.2 or
newer) with its **Metal Toolchain** component (`xcodebuild -downloadComponent
MetalToolchain`, or Xcode > Settings > Components): raum draws its terminal
grid with a native library, the Swift package in `native/RaumTerm` (Ghostty's
renderer); `task dev` and `task build` build it first, and `task build` puts
it inside `raum.app`. Ghostty itself is built from its pinned source, never
downloaded prebuilt, with a pinned Zig that `task install` does not install:
run `task native:zig` once before the first `task dev`. The first build of
Ghostty takes a while; later builds reuse it while it is current. The app
itself needs macOS 26 or later.

`task native:build` and `task native:test` build and test the library on
their own; [`native/README.md`](../native/README.md) explains how it is
built, bundled and signed.

## 2. Register your first project

1. Launch raum. On first run the **onboarding wizard** opens.
2. Step 1 verifies tmux/git. If either is missing, install it and press
   *Re-check*.
3. Step 2 opens a directory picker. Select the root of any repo. raum
   derives a slug from the folder name and writes
   `~/.config/raum/projects/<slug>/project.toml`. If the repo already
   contains a committed `.raum.toml`, raum turns on **in-repo settings**
   for hydration + worktree overrides. Click the active top-row tab to open
   Project settings. Under **Worktrees → Custom hooks**, you can configure
   executables to run before or after worktree creation (see
   [Worktree lifecycle hooks](./config.md#worktree-lifecycle-hooks)).
4. Step 3 picks the default harness (Shell / Claude Code / Codex / OpenCode)
   that `⌘⌥A` will spawn.
5. Step 4 spawns the first pane.

You can also skip the wizard at any step — raum flips
`config.onboarded = true` and never reopens it. The "Add project" (`+`) tab
at the top still works afterwards.

### Open a project from the terminal

Once the `raum` command is on your `PATH`, you can open any directory straight
from a shell — like `code .`:

```bash
raum .                 # open the current directory
raum ~/dev/some-repo   # open a specific path
```

If the directory is already a registered project, raum focuses its tab
(un-shelving it if it was hidden). If it's new, raum opens the **Add project**
dialog pre-filled with that path so you confirm the name and color — the same
flow as adding from the UI. The command launches the app detached, so your shell
prompt returns immediately.

Getting the `raum` command on `PATH`:

- **Homebrew** — installed automatically by the cask; `brew upgrade`
  keeps it current.
- **`.dmg` drag-install** — open raum, then the menu
  **raum → Install 'raum' Terminal Command**. It drops a small launcher into
  `/usr/local/bin` (falling back to `~/.local/bin`).

## 3. Spawn your first agent

Once a project is selected in the top row:

- `⌘⇧T` — shell.
- `⌘⇧C` — Claude Code.
- `⌘⇧X` — Codex.
- `⌘⇧O` — OpenCode.

Point at the pane and the half where you’d like the new terminal to open.
raum chooses a side-by-side or stacked split using the visible pane sizes and
your terminal font size. It aims to keep both halves at least 80 columns wide
and 24 rows tall. If the pane under the pointer is too small, raum can split
a roomier neighbor. With the pointer outside the grid, it prefers the focused
pane. For an explicit split of the focused pane, use `⌘D` for right or `⌘⇧D`
for down.

The new pane opens in the selected worktree, or the project root in All Worktrees. If the harness binary is missing,
raum shows a non-blocking toast pointing at the install instructions and
skips the spawn.

Every pane's terminal is a native Ghostty view (`native/RaumTerm`), fed the
session's output straight from tmux. tmux keeps a 100 000-line history per
session (`history-limit`); a terminal starts with the newest 10 000 rows of it
and loads 10 000 more each time you scroll to the top. Selection, copy, paste,
links, `⌘F` find-in-pane and the right-click menu work on the native terminal.

`⌘F` in raum's own UI (the sidebar, the top row, an empty grid) opens the
global search: scrollback across every open pane at once, sessions and project
files. With a terminal focused, `⌘F` finds in that pane instead; click into
the sidebar first to search everywhere.

## 4. System notifications

macOS registers an app with the Notification Center (so you can grant
permission in **System Settings → Notifications**) only when it's
launched from a signed, bundled `.app`. `task dev` runs the unbundled
binary, which the OS can't track — `requestPermission()` silently
fails and raum never shows up in the notifications list.

- **Production use** — download the notarized release or run `task
  build`, then launch `target/release/bundle/macos/raum.app`. On first
  run macOS prompts for notification permission; grant it once and
  raum appears in System Settings going forward.
- **`task dev`** — raum detects the unavailable notification center
  and falls back to **in-app banners + configurable sound**. No OS
  notifications fire, but the sidebar counters, dock badge, and
  banners all behave identically.

## 5. Recovery after a crash

**Kill the raum app (⌘Q or `kill`), then reopen it.** tmux keeps running on
the `-L raum` socket, so your agents are still alive. On launch raum:

1. Enumerates every session on the socket.
2. Re-attaches each one to its pane, a few at a time and the focused pane
   first (other projects' panes last); the pane's native terminal is seeded
   from tmux.
3. Reconciles with `state/sessions.toml` — a session the layout doesn't hold
   shows up in the dock under **Recovered** (also one whose program has
   exited). Click it to put it back in the grid, or × it to close it.

If the raum process itself crashed but tmux is still alive, the state is
identical to a clean restart — that's the whole point of the `-L raum`
socket.

See [`config.md`](./config.md) for the full TOML reference,
[`harnesses.md`](./harnesses.md) for the per-harness reliability / reply
matrix, [`harness-integration.md`](./harness-integration.md) for how hooks
and the `<raum-managed>` block work, and
[`github-integration.md`](./github-integration.md) for pull-request status
and merge via `gh`.
