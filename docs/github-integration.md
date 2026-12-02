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

The review gate is the one step every pull request goes through before raum
lets it merge. It is the same step whichever agent or person opened the pull
request, and it is **off until you switch it on** in **Settings → Pull
requests** — it starts agent runs, and those cost money. Like everything on
this page it only exists while `gh` is installed and logged in.

**What happens.** When a worktree's branch gets a pull request, raum runs the
reviewers you configured — one after the other, in that worktree, in the
background. Nothing opens a pane.

**Any harness.** A reviewer is a *role*, not a feature of one harness. raum
brings its own instructions and passes them as the prompt, so the gate behaves
the same on Claude Code, Codex and OpenCode and depends on no slash command
that only one of them ships. Out of the box there are two reviewers:

| Reviewer       | Role     | What it does |
| -------------- | -------- | ------------ |
| Ship           | `ship`   | Reads the diff against the base branch, fixes real problems with minimal changes, commits and pushes. Never merges. |
| Second opinion | `review` | Reads the same diff and reports findings. Changes nothing. |

Neither is tied to a harness. Each runs on whichever agent harness you have
installed, and a reviewer avoids a harness an earlier reviewer of the same run
already uses — with Claude Code and Codex installed, one ships and the other
gives the second opinion; with only one harness installed, both run on it. The
GitHub tab shows which harness each reviewer landed on (`Ship · Claude Code`).

| Harness     | Headless entry point | Ship permissions | Review permissions |
| ----------- | -------------------- | ---------------- | ------------------ |
| Claude Code | `claude -p`          | edits, `git`, `gh` (not `gh pr merge`) | read-only `git` / `gh pr view` |
| Codex       | `codex exec`         | workspace-write sandbox plus the repo's `.git` dir and network | read-only sandbox |
| OpenCode    | `opencode run`       | raum's `raum-gate-ship` agent: read and edit files, `git`, `gh` (not `gh pr merge`) | raum's `raum-gate-review` agent: read files, `git log/diff/show/status`, `gh pr view/diff` |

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
- the merge command itself refuses, so nothing inside raum merges around it;
- with *Report the verdict to GitHub* on (the default), the pull request
  carries a `raum/review-gate` commit status — pending while the reviewers
  run, then success or failure. It shows up in `gh pr checks` and in the
  checks list. **Add `raum/review-gate` as a required status check in the
  branch protection rule** to make GitHub itself refuse the merge; without
  that, someone can still merge on github.com or with `gh pr merge`.

**Run it again, or skip it.** *run* in the Review gate block starts the review
from scratch. *skip…* (asks twice) lets this head merge without a passing
review and reports the status as "Skipped by the user in raum". New commits
start the gate again when *Review again when new commits are pushed* is on; a
fix a reviewer pushed itself does not count as new. With that toggle off, later
commits are not reviewed — do not combine that with a required status check,
because the new commit never gets a status.

**Which pull requests.** Open, non-draft pull requests of a branch that is
checked out in a worktree of the **active project**. Pull requests that were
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

**For agents.** raum's agent skill tells every harness about the gate, and
`raum gate status [--wait] [--json]` reports it from inside a pane: exit code
`0` nothing blocks the merge, `1` failed or unfinished, `3` still running. The
output lists each reviewer's log file, so the authoring agent can read the
findings, fix them and push.

**Files.** Verdicts are kept in `~/.config/raum/state/review-gates.json`,
transcripts in `~/.config/raum/state/review-gate-logs/` (one per reviewer and
pull request, overwritten by the next run).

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

**The review gate never starts.** It needs all of: the toggle on in Settings →
Pull requests, at least one enabled reviewer with a prompt, a non-draft pull
request, and the branch checked out in a worktree of the active project. A
pull request that predates the toggle shows *exempt* — press *run*.

**A reviewer shows "error".** Unfold it in the GitHub tab. "No agent harness
is installed" means none of `claude`, `codex`, `opencode` is on your `PATH`. "Finished without a
RAUM_GATE verdict line" usually means the harness was denied a tool it needed
and gave up: widen the reviewer's flags. "Exited with an error" with an empty
log means the binary is missing or the flags are wrong for the headless form —
`codex exec --help` lists what it accepts.

**Everything is hidden.** Confirm the prerequisite row says `✓ active`, then
confirm the project is the active one — polling runs only for the project you
are working in.
