<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.png">
    <img src="assets/logo-light.svg" alt="raum" width="140">
  </picture>

  <h1>raum</h1>

  <p><strong>The agentic coding workbench IDE.</strong></p>
  <p>Run Claude Code, Codex, and OpenCode side-by-side in a crash-safe grid of terminals. Surface permission prompts immediately and jump straight to the right pane.</p>

  <p>
    <a href="https://github.com/andremonaco/raum/releases/latest"><img alt="release" src="https://img.shields.io/github/v/release/andremonaco/raum?style=flat-square"></a>
    <a href="LICENSE"><img alt="license" src="https://img.shields.io/badge/license-MIT-blue.svg?style=flat-square"></a>
    <img alt="platform" src="https://img.shields.io/badge/platform-macOS%2026%2B-lightgrey?style=flat-square">
  </p>

  <br>

  <img src="assets/demo.gif" alt="raum demo" width="900">
</div>

---

## Why raum

- **One workbench for every agent.** Spawn Claude Code, Codex, OpenCode, or a plain shell into resizable panes and work them in parallel.
- **Crash-safe by design.** Every pane runs inside a dedicated tmux socket (`-L raum`). Quit or crash the app, reopen it — your agents are still running, your scrollback is intact.
- **Stay in flow on permission prompts.** raum hooks into each harness's notification surface, pops a notification when a pane needs permission, and focuses the right terminal so you can answer in-context.
- **Git worktrees that hydrate themselves.** Create a worktree from the UI and it is ready to run: raum carries over everything git ignores — dependencies, build output, env files — as copy-on-write clones that take no extra disk until they change. Nothing to configure, and no manual `cp -r node_modules` ever again.
- **Global scrollback search.** `⌘F` opens a spotlight dock that searches scrollback across every open pane (100 000 lines deep), jumps to project files, and switches harness sessions. In a focused terminal, `⌘F` finds in that pane instead.
- **Pull requests where the branch lives.** Install GitHub's `gh` CLI and every worktree row shows its PR, check rollup, review state, deployments and releases — merge from the sidebar without opening github.com.
- **Your config, your files.** Everything lives in plain TOML under `~/.config/raum/`. Commit a `.raum.toml` to a repo to share worktree and hydration defaults with your team.

## Install

raum runs on macOS 26 or newer (Apple silicon and Intel). On macOS 15 or
older, stay on v0.1.23 and decline the in-app update: later versions do not
launch there.

### Homebrew

```sh
brew install --cask andremonaco/raum/raum
```

That's it. The tap is auto-added, `tmux` is pulled in as a dependency, and `brew upgrade` keeps you on the latest release.

### DMG

Download the signed, notarized `.dmg` for your Mac from the [releases page][releases], drag raum to Applications, and install `tmux` (`brew install tmux`). raum updates itself from Settings → Updates.

### Agent harnesses (optional, detected at launch)

Install any subset you want to drive from raum:

| Harness | Binary | Get it |
|---|---|---|
| Claude Code | `claude` | <https://github.com/anthropics/claude-code> |
| Codex | `codex` | OpenAI Codex CLI |
| OpenCode | `opencode` | <https://github.com/opencode-ai/opencode> |

[releases]: https://github.com/andremonaco/raum/releases/latest

## Quickstart

1. **Launch raum.** The onboarding wizard checks `tmux` and `git`, probes for installed harnesses, then asks you to pick a project directory.
2. **Spawn an agent.** Use `⌘⇧C` (Claude Code), `⌘⇧X` (Codex), `⌘⇧O` (OpenCode), or `⌘⇧T` (shell). The pane drops into the project root.
3. **Open more side-by-side.** Drag pane edges to resize; drop one pane header onto another to swap or split.
4. **Crash test.** `⌘Q` the app and reopen it — every agent is still running exactly where you left it.

Full walkthrough: [`docs/quickstart.md`](docs/quickstart.md).

## Keyboard shortcuts

| Shortcut | Action |
|---|---|
| `⌘⇧T` | New shell pane |
| `⌘⇧C` | New Claude Code pane |
| `⌘⇧X` | New Codex pane |
| `⌘⇧O` | New OpenCode pane |
| `⌘T` | New tab in the focused pane (same harness) |
| `⌘⇧M` | Maximize / restore the focused pane |
| `⌘F` | Global search (scrollback + sessions + project files); in a focused terminal, find in that pane |
| `⌘⇧N` | New worktree |
| `⌘B` | Toggle sidebar |

Remappable in Settings → Keybindings, or directly in `~/.config/raum/keybindings.toml`.

## Documentation

- [Quickstart](docs/quickstart.md) — five-minute tour.
- [Configuration reference](docs/config.md) — every TOML key and default.
- [Harness integration](docs/harness-integration.md) — how raum writes hooks and the `<raum-managed>` block.
- [GitHub integration](docs/github-integration.md) — opt-in PR status, deployments, releases and merge through the `gh` CLI.
- [Harness matrix](docs/harnesses.md) — what raum observes and replies to, per harness.
- [Privacy](docs/privacy.md) — what raum reads, writes, and sends (spoiler: just a single update check, no telemetry).

## Build from source

```sh
# prerequisites: macOS 26+, Xcode 26+ (Swift 6.2, for the native terminal library)
# with its Metal Toolchain (xcodebuild -downloadComponent MetalToolchain),
# Rust stable (1.90+), bun, tmux 3.2+, git 2.30+, Task (https://taskfile.dev),
# Tauri's CLI for `task dev` / `task build`: cargo install tauri-cli --version "^2" --locked
git clone https://github.com/andremonaco/raum.git
cd raum

task install        # bun install + fetch bundled fonts
task native:zig     # the pinned Zig that builds Ghostty from source (once)
task dev            # hot-reload dev build (cargo tauri dev with the dev config)
task build          # release bundle (.app / .dmg)
```

Contributor tooling (formatters, linters, pre-commit hooks, split target dirs) all lives behind the `task` runner — see [`AGENTS.md`](AGENTS.md) for the full task list.

## Acknowledgements

raum is inspired by [daintree](https://github.com/daintreehq/daintree).

## License

MIT — see [LICENSE](LICENSE).

raum's native terminal library is built from source with
[Ghostty](https://github.com/ghostty-org/ghostty) and the libraries it links
(FreeType, GNU libintl under the LGPL 2.1, and others). Their licences and
notices ship in `raum.app/Contents/Resources/THIRD-PARTY-NOTICES`, generated
from the pinned sources by [`native/ghostty/notices.py`](native/ghostty/notices.py)
(see [`native/README.md`](native/README.md), "Ghostty, built from source").
