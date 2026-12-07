# GitHub integration

Every worktree in raum maps to a branch, and most branches end up as a pull
request. This integration brings that pull request into raum: its checks,
reviewers, deployments and releases, plus one-click merge — so "did CI go
green?" stops being a trip to github.com.

It is **opt-in and off by default**. raum has no GitHub client of its own. It
shells out to GitHub's `gh` CLI, which you install and authenticate yourself,
exactly the way raum already shells out to `git`. No token is stored by raum.
See [Privacy](./privacy.md#github-integration-opt-in-via-gh) for what is sent.

## Prerequisites

1. Install `gh` version **2.42 or newer** from <https://cli.github.com>
   (`brew install gh`).
2. Authenticate once: `gh auth login`. Any pane inside raum works.
3. Open **Settings → Harnesses → Prerequisites**. The GitHub CLI row shows
   `✓ active` with the hosts you are logged in to. If it shows `○ sign in`,
   run `gh auth login` and press **Re-check**.

The features stay hidden for any worktree whose `origin` remote is not a host
`gh` is logged into, so non-GitHub repos are unaffected.

## What appears where

**PR chip on the worktree row.** In the sidebar, each worktree gets the PR
number for its branch, a rollup glyph for the checks, the review state and a
draft marker. It is deliberately quiet — only the glyph carries colour.
Clicking it opens the pull-request view.

**Environment dots on the base row.** The base worktree row carries one small
dot per deployment environment in its bucket colour, with a tooltip like
`prod · yesterday`. It mirrors the environment list in GitHub's own repo
sidebar.

**GitHub tab in the worktree detail.** A fourth tab next to Changes, History
and Files:

- the branch's pull request — title, state, base and head, reviewers, and
  every check with its result and a link to the run;
- **Deployments** — one row per environment with the latest deployment's
  state, age, ref and commit. Rows whose ref matches the worktree's branch
  are lifted to the top;
- **Releases** — the latest release plus the last ten, with tag, age and the
  `Latest` / pre-release / draft markers.

The tab is hidden when `gh` is unavailable or the remote is not GitHub.

**Search in Spotlight.** `⌘F`, then type `#123`, a `pr:` prefix, or a
fragment of a title. Open pull requests of the active project appear as their
own result group. Activating one focuses the worktree that has the branch
checked out, or opens the PR on github.com when no worktree matches.

**One-click merge.** The merge button in the GitHub tab opens a confirmation
sheet: merge method (limited to what the repo allows, defaulting to the repo
default), delete-the-remote-branch toggle, and **Merge when green** when
checks are still running. Merge when green uses `gh pr merge --auto`, so
GitHub completes the merge once the checks pass; the toggle is hidden when
the repo has auto-merge disabled. Blockers such as conflicts or a failing
required check are listed verbatim and disable the button. After a merge raum
offers its normal delete-worktree flow — it never removes a worktree on its
own.

**Notifications.** Checks turning green, checks failing, a review landing, and
a PR merged elsewhere all route through the notification centre, together with
deployments leaving the pending state. The usual focus gate applies: an OS
banner only when raum is in the background, otherwise the in-app toast and the
attention rail.

## Review gate

The review gate is the one step every pull request out of raum goes through
**before it opens**. It is the same step whichever agent or person opens the
pull request, and it is **off until you switch it on** in **Settings → Pull
requests** — it starts agent runs, and those cost money.

**What happens.** In every raum terminal — agent panes and shell panes, any
harness — `gh` is raum's wrapper. `gh pr create` (in any spelling: flags
before or after the subcommand, `--fill`, `--web`, `-R`, or a `gh api` call
that POSTs to `repos/…/pulls` or runs GraphQL's `createPullRequest`) for a
commit the gate has not passed opens nothing. Instead raum starts reviewing
that commit against the base (`--base`/`-B`, else the repository's default
branch) and `gh` exits at once, telling the caller to wait with
`raum gate status --wait` and run the command again. It never blocks until
the review ends, so a harness's shell timeout cannot cut it off. The
reviewers you configured run one after the other, in that worktree, in the
background; nothing opens a pane. Once they have passed, the same
`gh pr create` goes through. If they failed, `gh` prints their log files.
Every other `gh` command reaches the real `gh` untouched.

The wrapper fails open: inside a gate reviewer (`RAUM_REVIEW_GATE=1`), with
the gate off, with raum's config unreadable, with the app not running, outside
a branch checkout, or on any other trouble, it runs the real `gh` as if it
were not there. For the run before the pull request raum needs no GitHub
integration at all.

**The safety net.** A pull request opened some other way — the web UI, a
terminal outside raum, a Bash or fish login shell that put another `gh`
first — is reviewed once raum sees it (this needs `gh` installed and logged
in): an open, non-draft pull request of a worktree's branch whose head
commit nobody reviewed starts a run by itself. A commit that passed before its
pull request existed is not reviewed again; the pull request takes that
verdict over.

How `gh` stays first: raum puts its `gh` at the front of each pane's `PATH`,
and for zsh points `ZDOTDIR` at a few startup files of its own that source
yours (from `$ZDOTDIR` or `~` as before, including a `ZDOTDIR` your
`.zshenv` sets) and then put the wrapper back in front — a login shell's
`path_helper` or `brew shellenv` would otherwise move Homebrew's `gh` ahead,
and Codex runs its commands in a login shell. Your history file, key table
and `ZDOTDIR` stay yours: an interactive pane hands your `ZDOTDIR` back once
its startup is done, so installers that edit `~/.zshrc` edit yours. Only
non-interactive shells (what harnesses run) keep raum's, so a harness you
start by hand from a shell pane may find Homebrew's `gh` first in its login
shells; the safety net covers that. Bash and fish get only the `PATH`
prepend. Files: `~/.config/raum/state/gh-wrapper/`.

**Any harness.** A reviewer is a *role*, not a feature of one harness. raum
brings its own instructions and passes them as the prompt, so the gate behaves
the same on Claude Code, Codex and OpenCode and depends on no slash command
that only one of them ships. Out of the box there are two reviewers:

| Reviewer       | Role     | What it does |
| -------------- | -------- | ------------ |
| Ship           | `ship`   | Reads the diff against the base branch, fixes real problems with minimal changes, commits and pushes (before the pull request exists: pushes only a branch that already has an upstream). Never opens or merges a pull request. |
| Second opinion | `review` | Reads the same diff and reports findings. Changes nothing. |

Neither is tied to a harness. Each runs on whichever agent harness you have
installed, and a reviewer avoids a harness an earlier reviewer of the same run
already uses — with Claude Code and Codex installed, one ships and the other
gives the second opinion; with only one harness installed, both run on it. The
GitHub tab shows which harness each reviewer landed on (`Ship · Claude Code`).

| Harness     | Headless entry point | Ship permissions | Review permissions |
| ----------- | -------------------- | ---------------- | ------------------ |
| Claude Code | `claude -p`          | enforced by tool rules: edits outside `.git`; `git` and `gh` by subcommand only, plus plain file commands in the checkout (see below) | read-only `git` / `gh pr view`; your own settings only (`--setting-sources user`) and no MCP server |
| Codex       | `codex exec`         | workspace-write sandbox plus the repo's `.git` dir and network — **commands are not restricted**: the never-merge rule is only an instruction; credential files stay readable, since `git push` and `gh` need `~/.ssh`, `~/.git-credentials` and `~/.config/gh/hosts.yml` | raum's read-only permission profile (`raum_read`): reads the project, writes nothing, no network, and the credential files are denied in the sandbox; no apps, plugins or MCP servers, and the checkout is untrusted |
| OpenCode    | `opencode run`       | raum's `raum-gate-ship` agent, enforced by its rules: read files, edit outside `.git`; `git` and `gh` by subcommand only (see below) | raum's `raum-gate-review` agent: read files, `git log/diff/show/status`, `gh pr view/diff`; no project config and no external plugins |

A read-only reviewer on raum's permissions loads nothing the reviewed branch
committed for its harness: not its `.claude/settings.json` (hooks, wider
permissions), not its `.codex/config.toml`, `opencode.json` or `.opencode/`
(MCP servers, plugins), and no MCP server at all. On Claude Code your own
`~/.claude/settings.json` still applies, so a rule there that allows more
(say `Bash(git push:*)`) allows it here too.

What "by subcommand only" means for a shipping reviewer on Claude Code and
OpenCode: it may run `git status/diff/log/show/blame/grep/ls-files/rev-parse/
rev-list/merge-base/describe/shortlog/branch/add/rm/mv/restore/commit/revert/
cherry-pick/rebase/merge/fetch/pull/push`, `gh api`, `gh pr view/diff/checks/
list/status`, `gh run view/list/watch`, `gh issue view/list`, `gh search`,
`gh status`, `gh repo view`, `gh release view/list` and `gh workflow
view/list` — not with a variable in front (`GH_REPO=… gh …`), not by absolute
path. On GitHub it only reads; its fixes reach the pull request through `git
push`. That leaves out `gh pr merge/close/ready/edit/comment`, `gh run
cancel/rerun/delete`, git's global options (`git -c`, `--config-env`, `-C`),
`git config`, `gh alias`, `gh extension`, `gh config` and `gh auth`. On top of
that it never runs `gh pr merge`, a `gh pr`, `gh run`, `gh issue`, `gh
release` or `gh workflow` command with a flag before the subcommand (`gh pr -R
o/r merge 1`), `gh api` with `-X` / `--method`, a field (`-f`, `-F`,
`--field`, `--raw-field`), `--input` or `graphql` (so `gh api` only reads),
`git push --receive-pack` / `--exec`, `git fetch` / `git pull --upload-pack`,
`git rebase -x` / `--exec`, or `git grep -O`. Nor does it force-push
(`--force`, `--force-with-lease`, `--force-if-includes`, `-f`, a `+refspec`),
push with `--mirror`, `--all` or `--prune`, delete a branch (`--delete`, `-d`,
`:branch`) or name `main` or `master` as what it pushes to (`main`,
`HEAD:main`, `refs/heads/main`). That is a second layer under branch
protection, which is the real boundary: a plain `git push` or `git push
origin HEAD` while the checkout is on `main`, a short-flag cluster longer
than two letters (`-uvf`), and a branch whose name merely ends in `/main` are
read by the text alone, so the first two get through and the last is refused.
On Codex none of this applies (see the table). The source of truth is
`SHIP_COMMANDS` and `SHIP_DENIED` in
`crates/raum-core/src/doppel/harness/mod.rs`.

What this guarantees: each command of a compound line (`&&`, `;`, `|`,
`$( … )`) must match the list on its own, so no `sh -c`, `env`, `curl` or
absolute path runs, and the denials match anywhere in a command's text and win
over every allow. What it does not:

- On Claude Code the ship reviewer runs with `--permission-mode acceptEdits`,
  which also lets plain file commands inside the checkout (`touch`, `rm`,
  `cp`, `mkdir`, `date`, …) run without an allow rule. They reach no network,
  but the list above is not all that runs.
- These are text patterns, not a sandbox. A spelling they do not anticipate
  gets through, and so does anything a program on the list runs by itself —
  above all a commit hook or build script the reviewer edited and then set off
  with `git commit`.
- OpenCode gets the same `SHIP_DENIED` patterns, but how it matches quoted
  arguments (`gh api x '-X' PUT`) is untested.
- On Codex nothing restricts commands: a Codex ship reviewer can do whatever
  its sandbox allows, the network included, and never merging is only an
  instruction.

raum posts nothing to GitHub, so the merge guard outside raum — on every
harness, and the only one on Codex — is GitHub's own: branch protection with
required reviews or checks.

OpenCode takes permissions from config, not flags, so raum defines a
reviewer's agent for the run itself (`OPENCODE_CONFIG_CONTENT`) and selects it
with `--agent`. Its rules deny everything first and come after your own
`opencode.json`, so nothing there widens them; should the agent not load, the
run starts from deny-all (`OPENCODE_PERMISSION`) and can use no tools.
Custom flags on an OpenCode reviewer replace this, as on the other harnesses.

The same ship routine is installed into every harness as the `raum-ship`
skill, so you can ask any agent to ship a branch by hand and get what the gate
does.

Each reviewer ends its reply with `RAUM_GATE: PASS` or `RAUM_GATE: FAIL`. The
gate passes when every reviewer says pass. A reviewer that crashes, runs past
the time limit or never gives a verdict fails the gate — no answer is not a
pass. Every reviewer always runs, even when an earlier one fails: the second
is an independent read.

**Where you see it.** The worktree's GitHub tab gets a **Gate** item in the
status line and a *Review gate* block listing the reviewers; unfold one to
read its transcript, live while it runs. The collapsed worktree row shows
`reviewing` or `gate ✗` next to the PR number while the gate blocks, and the
verdict arrives as a notification like any other PR event.

**What "mergeable only afterwards" means.** Until the gate passes:

- the merge button reads *Review gate* and is disabled, including
  *Merge when green*;
- the merge command itself refuses, so nothing inside raum merges around it.
  It reads the pull request's head from GitHub first and pins the merge to
  that commit, so a commit pushed after the gate passed is not merged
  unreviewed (with *re-review on push* on);
- `raum gate status` exits non-zero, which agents are told to respect.

raum does not post a commit status, so someone can still merge on github.com
or with `gh pr merge` outside raum; GitHub's branch protection is what stops
that.

**Run it again, or skip it.** *run* in the Review gate block starts the review
from scratch. *skip…* (asks twice) lets this head merge without a passing
review. New commits
start the gate again when *Review again when new commits are pushed* is on; a
fix a reviewer pushed itself does not count as new — raum tells its commits
from anyone else's in the shared worktree by a per-run marker in the reflog
(`GIT_REFLOG_ACTION`), and a head it cannot prove the reviewer's own is
reviewed again. Quitting raum stops running reviewers along with their tools;
the next launch reviews those pull requests again (and `gh pr create` starts
an interrupted pre-PR review again). With that toggle off, later commits are
not reviewed: a passed branch stays passed.

**Which pull requests.** Before opening: every `gh pr create` in a raum
terminal, drafts included. Afterwards (the net): open, non-draft pull requests
of a branch that is checked out in a worktree of the **active project**. Pull requests that were
already open when you switched the gate on are exempt (marked *exempt*, with
*run* to review them anyway), so the toggle never starts a review for
everything at once. A pull request opened right after a push is picked up
within seconds even while raum is in the background; one opened much later
while raum is unfocused, or in a project that is not the active one, is picked
up when you come back to it.

**Reviewers.** In Settings → Pull requests each reviewer has a name and a
role, and can be reordered, disabled or removed. That is all one needs.
*Customize* opens the overrides: pin it to one harness, replace the built-in
instructions with your own (a slash command or prose; `{number}`, `{title}`,
`{url}`, `{branch}` and `{base}` are filled in), or replace the built-in
permission flags. If your project's ship should run tests, give the reviewer
flags that allow it, e.g. for Claude Code
`--permission-mode acceptEdits --allowedTools "Bash(git:*),Bash(gh:*),Bash(task:*)"`.
A custom slash command only works on a harness that has it — pin the harness
when you use one. See
[`[pull_requests.review_gate]`](./config.md#pull_requestsreview_gate).

**doppel's fixes.** A branch a fix of doppel's runs on is reviewed before
raum pushes it: raum waits for the gate as `gh pr create` would, and asks
you once whether to push the commit it passed (see [doppel](./doppel.md),
"What it may do on its own"). Until you answer, nothing may push that
branch, so its review runs only the reviewers whose role is `review`, each
with raum's own read-only permissions even where you gave it flags of your
own; if every reviewer ships, each reviews read-only this once, with the
read-only instructions. Once raum pushed it, its pull request is reviewed
like any other.

**For agents.** raum's agent skill tells every harness: open pull requests
with `gh pr create`; if it refuses, wait with `raum gate status --wait` and
run it again. `raum gate status [--wait] [--json]` reports the gate from
inside a pane: exit code `0` nothing blocks, `1` failed or unfinished, `2`
raum's config could not be read, `3` still running or the commit checked out
has not been reviewed yet. It answers for the branch checked out — its pull
request, or before there is one, the review `gh pr create` started. The
output lists each reviewer's log file, so the authoring agent can read the
findings, fix them, commit and try again.

**Files.** Verdicts are kept in `~/.config/raum/state/review-gates.json`,
transcripts in `~/.config/raum/state/review-gate-logs/` (one per reviewer and
pull request — or branch, before the pull request — overwritten by the next
run).

## Refresh rate and API budget

There is no push channel for GitHub clients, so raum polls, at a rate that
follows the state.

| Stream      | State                            | Tick       |
| ----------- | -------------------------------- | ---------- |
| Pull request | any check running               | 10 s       |
| Pull request | all checks settled, PR open     | 90 s       |
| Pull request | branch has no PR                | 5 min      |
| Deployments | any deployment in flight         | 10 s       |
| Deployments | every environment settled        | 2 min      |
| Releases    | always                           | 5 min      |
| all         | window unfocused, project inactive | paused   |

Pull requests are read per repository, not per worktree: every checked-out
branch of a repository goes into one query, at the fastest tick any of its
pull requests needs. Ticks carry ±10 % jitter. Returning to the window
re-reads everything unless the last read is less than 15 s old. A failed read
backs off from 30 s up to 10 min.

A push from a pane is picked up immediately: raum watches the remote ref and
follows the affected worktrees at the 10 s tick for up to a minute — also
while the window is unfocused — so a fresh PR shows up, and reaches the review
gate, without waiting for the slow poll.

One query covers up to five branches for one point of GitHub's GraphQL budget
(5 000 points per hour), so a repository with up to five building pull
requests costs about 360 points per hour, and a settled one about 40. A branch
that `gh` resolves through a remote other than `origin`, and a pull request
with more than 100 checks, are read with their own `gh pr view`. When GitHub
reports a rate limit, all polling pauses for five minutes, or until the limit
resets when the budget is spent (at most an hour). Merging, search and the
review gate are not paused.

## Troubleshooting

**"Not logged in" in Settings.** `gh auth status` found no host. Run
`gh auth login` in any pane, then press Re-check in Settings.

**Enterprise host.** Log in per host: `gh auth login --hostname
github.your-company.com`. raum matches the host of your `origin` remote
against the list `gh auth status` reports, so both github.com and an
Enterprise host can be active at once.

**Deployments section shows a permissions error.** The deployments query
needs the `repo_deployment` scope. A token from `gh auth login` has it; a
fine-grained personal access token often does not. Re-run `gh auth login`, or
add the scope with `gh auth refresh -s repo_deployment`.

**"gh version too old".** Releases need `gh` 2.42 and the checks rollup needs
2.20. Upgrade with `brew upgrade gh` or your package manager, then Re-check.

**No PR chip on a branch that has a PR.** raum only shows GitHub state when
the `origin` remote is on a host `gh` is logged into; the pull request itself
is found the way `gh pr view` finds it. A detached HEAD has no pull request.

**The review gate never starts.** It needs the toggle on in Settings → Pull
requests and at least one enabled reviewer. Before the pull request,
`gh pr create` must run in a raum pane whose session was created by a raum
with the wrapper — older sessions keep their environment until they are
restarted (`command -v gh` points into `~/.config/raum/state/gh-wrapper/bin`) with raum
running; otherwise the wrapper lets `gh` through. Afterwards, the safety net
needs a non-draft pull request whose branch is checked out in a worktree of
the active project. A pull request that predates the toggle shows *exempt* —
press *run*.

**A reviewer shows "error".** Unfold it in the GitHub tab. "No agent harness
is installed" means none of `claude`, `codex`, `opencode` is on your `PATH`. "Finished without a
RAUM_GATE verdict line" usually means the harness was denied a tool it needed
and gave up: widen the reviewer's flags. "Exited with an error" with an empty
log means the binary is missing or the flags are wrong for the headless form —
`codex exec --help` lists what it accepts.

**Everything is hidden.** Confirm the prerequisite row says `✓ active`, then
confirm the project is the active one — polling runs only for the project you
are working in.
