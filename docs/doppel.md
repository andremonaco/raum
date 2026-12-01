# Doppel

> **Preview.** Doppel is a preview feature. It works and is on by default, but
> its behaviour, its `[doppel]` settings and the state it keeps under
> `state/doppel/` may change between releases without a migration. The inbox
> carries a "Preview" tag for the same reason.

Doppel is your second self: the part of you that keeps watching while you are
busy, from the first idea to the running system. It

- reads what your harness sessions finish with,
- polls connected services on a heartbeat (pull requests waiting on you,
  failing CI, security alerts, Dependabot, deployments, new issues, local
  dependency audits),
- keeps a short ledger of what **nobody** — neither you nor a session — is
  handling,
- remembers everything it has told you and learns from what you ignore,
- answers in its own thread, where you can also tell it what to stop flagging,
- and can hand a hard question or a fix to a stronger agent.

It is not a task list of what your agents are doing; the pane grid already
shows that. Work a session is on is handed to Doppel as an exclusion list.

**One Doppel, one brain per project.** To you it is a single thing: one dot,
one inbox, one conversation. Underneath, every project has its own ledger,
memory, journal and budget, and every look is about one project only — a cheap
model stays sharp on a small prompt, and one repository's prompts and alerts
never ride along in a request about another.

Doppel is **on by default**. It runs your own harnesses, so it spends their
quota; the inbox says so the first time you open it. Turn it off from the
inbox menu ("Turn Doppel off") or with `[doppel] enabled = false` in
`config.toml`, or pause it for a single project. It only runs while raum is
open. What costs real money or changes anything stays behind a click by
default: fixes, probes of your infrastructure and merging.

## Tempo: effort follows how you work

There are no fixed weekly timers. Doppel reads a project's **tempo** from what
it already sees and lets everything else follow:

| Tempo        | When                                             | What Doppel does | How often it speaks |
| ------------ | ------------------------------------------------ | ---------------- | ------------------- |
| active       | sessions ran in the last day and a half, or six or more turns in the last few days | Everything: loose ends, review, CI, operations, dependency research | at turn boundaries; minutes |
| production   | quiet, but Doppel knows it is deployed (a deployment fact, or a probe you allowed) | Operates — probes, deployments, issues, security, CI — and researches dependencies slowly | in batches, at most every 6 hours |
| quiet        | quiet and not known to be deployed               | Only security alerts and pull requests waiting on you | at most once a day |

Tempo also sets how often the watches are polled (the configured heartbeat,
×2 in production, ×16 when quiet) and how the daily budget of looks is split:
an active project weighs six times a quiet one, with a small floor so a quiet
project can still raise an alert. The inbox footer shows each project's tempo.

## Research scouts

Following the ecosystem around a project is the research nobody has time for,
so Doppel does it with many cheap agents instead of one expensive one.

1. **Inventory.** It reads the project's manifests and lockfiles
   (`package.json`, `Cargo.toml`, `pyproject.toml`, `requirements.txt`,
   `go.mod`; `Cargo.lock`, `package-lock.json`, `bun.lock`) in the root and
   the usual monorepo folders.
2. **What matters.** For each direct dependency it counts the source files
   that import it. Packages the code does not use are never researched; the
   most-used come first, up to 30 per project.
3. **One scout per package.** A cheap model goes online (web search and fetch)
   with the pinned version and excerpts of how the project uses the package.
   It cannot open the project's files: a scout reads pages anyone can write,
   so it runs in an empty directory with web tools only, and what it adds is
   never fixed without you. It reports at most one finding, and only if it is
   concrete: a release that fixes something the project is exposed to or
   replaces code it maintains by hand, a capability it should be using, a
   security fix or breaking change ahead, or the package being abandoned for
   a better-maintained alternative. "A newer version exists" is not a finding.
4. **A card in the plan stage**, with the URL it read and the `path:line` it
   applies to, and a ready instruction including the target version.

Two packages per heartbeat on an active project, one in production, none when
quiet. A package is researched again after 10 days (active) or 30 days, or
when the project moves to another version of it. All projects share
`daily_scout_cap` scouts per day (default 12; `0` switches scouting off). A
scout that failed is tried again a day later, not on every heartbeat.
Findings go through the same memory and learning as everything else: rejected
ones do not return, and a category you keep ignoring is muted.

The stronger agent is not used for research. It is for diagnosing what is
broken — a failing deployment or check, an error in production, a
vulnerability that may be reachable — and for fixing.

## The lifecycle

Every item and every watch belongs to one stage. The inbox shows the six
stages with how much sits in each; click one to filter.

| Stage   | What Doppel looks at |
| ------- | -------------------- |
| ideate  | Improvement ideas from the stronger agent (`ideas`). |
| plan    | Next steps you or an agent named but nobody started, and what the research scouts found about your dependencies. |
| build   | What sessions skipped, deferred or left unverified (`sessions`). |
| review  | Pull requests waiting for your review, or with changes requested from you (`pull_requests`). |
| ship    | Failing CI on the default branch, security alerts, Dependabot PRs, dependency audits. |
| operate | Deployments whose latest status failed, newly opened issues, and the probes Doppel learned to run against the project's own infrastructure. |

## The dot

The sidebar shows one line: a dot and a few words. It speaks for every project
— "all quiet · 2 new in other projects".

| Dot                 | Meaning |
| ------------------- | ------- |
| hollow              | Doppel is off. |
| dim                 | Idle — nothing new. Half-dim when paused for this project. |
| pulsing             | Thinking, in any project: a look is running, or a stronger agent is investigating. |
| coloured            | Something new for you, in any project, since you last opened the inbox. |

Click it, or press ⌘⇧L (`open-doppel`, rebindable), to open the inbox; the
shortcut puts the cursor in the message box. Something new always keeps the
dot coloured, even while Doppel is busy. Replies, investigation reports and
health-check requests count as new, not only cards. The shortcut and the
toast work with the sidebar hidden; opening the inbox brings the sidebar back.

A **toast** appears while the inbox is closed only for what deserves it: a
risk, a card in the review, ship or operate stage, a reply to something you
wrote, or an investigation report. It carries the card itself — project,
title and the one recommended action with its cost — not a notice that
something exists. Ideas, research findings, learned notices and health-check
requests only colour the dot.

The line next to the dot shows the card's title when exactly one thing needs
you, counts otherwise, and says when Doppel is holding back for your plan or
cannot read some of its checks.

The inbox shows the active project; **All projects** merges every project's
cards, briefs and messages, each tagged with its project. What you write
always goes to the active project. A project counts as seen only for what
was actually on screen: a card below the fold was not seen, and choosing
*All projects* marks nothing by itself.

When nothing needs you, the inbox says what that covers: "All clear · checked
pull requests, CI and issues 4m ago", and below it what Doppel **could not
see** and why (gh not signed in, a missing permission, a rate limit). A watch
it cannot read never counts as checked.

## The thread

**Cards** at the top are the ledger. Every card carries evidence (a
`path:line`, a commit, an advisory id, a URL or a quote); an item without
evidence is rejected before it reaches you. A card ticks itself:

| State     | Meaning                                  | How it gets there |
| --------- | ---------------------------------------- | ----------------- |
| open      | Nobody is handling it.                   | Doppel adds it. |
| claimed   | A session is working on it.              | You started a session from the card (exact: the launch prompt carries a `doppel:<id>` marker raum reads off the session's first prompt), or Doppel saw a running session take it up. |
| landed    | That session finished its turn.          | Deterministic, no model involved. |
| done      | Verified handled.                        | Doppel's next look resolves it with a note — or reopens it if the session finished without handling it. |

Each card has **one recommended action**, with what it costs on the button,
and the others as quiet alternatives. The recommendation is the look's own
when it asked for a stronger agent ("Doppel recommends investigating this"),
else: fix once there is an investigation report, investigate a risk, start a
session for everything else.

- **Start a session here** — your harness on it right where it is, in front
  of you,
- **Investigate** (read-only) — a stronger agent looks into it and reports
  back into the card and the thread,
- **Fix in a worktree** (new worktree, opens a pull request) — a stronger
  agent gets a fresh worktree on a `doppel/…` branch as a background session
  with instructions to make the change, run the checks and open a pull
  request. The card then shows the pull request and its checks,
- mark it *already done*, snooze it for a day, or dismiss it as *not wanted* /
  *wrong*, each with an **Undo** for a few seconds. Dismissed items are kept
  as memory and never proposed again.

**What the agent will be told** unfolds the instruction behind the card, so
you approve the instruction and not just a title.

Closed items stay in the **Closed** fold for two days and can be restored.

## Memory and learning

- **It does not repeat itself.** Everything Doppel ever reported is kept in a
  permanent per-project memory (the last 1 000 reports), with how you
  responded. A new item with the same title as a remembered one is rejected.
  Items from a watch also carry the report they came from (an alert number, a
  workflow, a PR), so the same report cannot return reworded while it is still
  open or after you turned it down. The ideas look is given the full list of
  what was already suggested.
- **Its evidence is checked.** When a look that could read the repository
  points at a file, raum checks that the file exists and is that long. A
  made-up pointer is dropped, and a card whose every file pointer was made
  up is not added at all.
- **Silence is an answer — but only real silence.** An open item closes as
  *left alone* only when the inbox was opened on at least three different
  days while it was open, over at least a week, and you did nothing with it.
  One glance, or being away, teaches nothing; items you never saw simply
  retire after 14 days and count as nothing. A risk never retires by time: it
  stays until it is handled, dismissed, or its cause ends.
- **A report can come back when it happens again.** A watch report you
  dismissed stays quiet while that occurrence lasts. Once it is over — the
  alert is fixed, the deployment or health check is green again — the same
  thing failing later is raised as new. Dependency findings are tied to the
  version you were on.
- **"It's wrong" is about the card**, not a vote against its whole category.
  That card never comes back, and the model is told its evidence did not
  hold.
- **A claim Doppel made itself is not your approval.** When a look decides a
  running session already covers a card, that card counts as *redundant* —
  something Doppel should not have raised — not as something you acted on.
- **Handled elsewhere is not disinterest.** A card you left alone whose cause
  then ended by itself (you reviewed the pull request on GitHub, the alert
  was closed) no longer counts against its category.
- **Risks are exempt.** Loose ends from sessions, security alerts, failing
  CI, dependency audits, failing deployments and health checks are never
  switched off by learning,
  and a risk card is never written off as "left alone". You can still mute
  those watches yourself.
- **It learns per category.** For each watch Doppel counts what you acted on
  (started a session, had it investigated, said it was already done) against
  what you dismissed or left alone. Three misses with no hit — or six misses
  outnumbering hits four to one — and it stops raising that category. Only
  the last two months count, and a mute Doppel taught itself lasts a month:
  then the watch is tried again and judged afresh.
- **It learns what you value, not only what to drop.** Every look is shown
  its own track record with you per category, and the things you acted on
  most recently, as the kind of thing to look for more of.
- **It keeps lessons about you.** Once a few reports have a verdict, a cheap
  reflection run looks back at what you acted on, turned down and called
  wrong, at what you wrote to Doppel, and at what you asked your coding
  agents for, and keeps at most ten one-sentence lessons current ("acts on
  backend reliability; ignores frontend refactors"). Lessons are shown to
  every later run — looks, research scouts, ideas, investigations — and to
  you under *What it has learned about you*, where each can be forgotten. A
  lesson switches nothing off; it shifts what Doppel looks for. When you
  give your agents the same correction three or more times and it is not
  written down in the project, the reflection proposes recording it.
- **It remembers what you told it.** Background looks see what you wrote to
  Doppel in the last two weeks, also when it did not become a standing
  instruction.
- **Learning is never silent.** When that happens it writes itself a standing
  instruction marked *learned* and tells you once in the thread. Remove the
  instruction to get the category back; that also resets what it had counted.
- **Across projects.** When you have switched the same watch off in two or
  more projects, the instructions fold offers to switch it off everywhere.

**The conversation** is below the cards. Write to Doppel like to a colleague:

- "look into why the deploy workflow keeps failing" → it adds an item and, if
  it cannot judge it itself, escalates.
- "stop flagging Dependabot PRs" → it records a **standing instruction** and
  confirms what it will do differently.

## Getting to know a project

Doppel studies a project the way a new colleague would. On its first heartbeat
for a project, and weekly after that, it

1. reads which shell commands were run in the project's Claude Code sessions
   (the root and every worktree, the 40 newest transcripts) and keeps the ones
   that talk to infrastructure — `fly`, `kubectl`, `vercel`, `aws`, `terraform`,
   `ssh`, a `curl` to a real host, and so on — with how often each was used;
2. lists the infrastructure files in the repository (`Dockerfile`, `fly.toml`,
   `vercel.json`, `.github/workflows/`, `k8s/`, `terraform/`, …);
3. asks the triage model what that says about where and how the project is
   deployed. With Claude Code and Codex it may read those files to get names
   right.

What it concludes is listed under **What it knows**: short facts (platform,
app or cluster names, the command that deploys, the URL, the workflow that
ships). It also picks facts up from ordinary looks and from what you tell it
in the thread. You can add a fact by hand, and forget any of them.

Codex and OpenCode sessions are not read for commands yet.

## Observing the running system

From what it knows, Doppel proposes **probes**: single read-only commands such
as `fly status -a my-app`, `kubectl get pods -n prod` or
`curl -fsS -m 5 https://my-app.example/healthz`. An allowed probe runs on every
heartbeat. Doppel is told only when the picture changes — a different exit
code, or different output once ages, counters and timestamps are stripped —
and then decides whether that is worth an item in the *operate* stage.

A probe is a command learned from chat logs, so it is treated as untrusted:

- **You allow each one** (default). "Run read-only probes" can be set to *on
  its own* or *never* under "What it may do".
- **Only known operations CLIs with read-only verbs.** `get`, `status`,
  `list`, `ps` and the like; `aws` only `describe-*` / `list-*`; `gh api`
  only as a GET; `curl` only one http(s) URL with a short list of flags.
  Anything else is refused, whoever approved it.
- **Only known flags.** Flags are allow-listed, so nothing can point a CLI
  and its credentials at another host (`--server`, `--endpoint-url`,
  `--hostname`), impersonate (`--as`), swap its config, or reach a
  destructive mode (`journalctl --vacuum-…`). An unknown flag refuses the
  probe.
- **No shell.** No pipes, redirects, substitutions or chaining; the command is
  executed as an argument list.
- **Nothing that prints secrets or never ends.** Commands naming secrets,
  tokens, keys or app settings are refused, as are config dumps
  (`kubectl describe`, `kubectl … -o yaml`, `docker inspect`, `helm get`,
  `terraform show`) and log tails. Before output is stored or shown to a
  model, lines naming a credential are dropped together with the value line
  after them, and any long opaque token or `user:pass@host` URL is replaced.
- 20 seconds and 1 500 characters per run.

You can type a probe yourself; it is checked by the same rules and tells you
why if it is refused.

## Standing instructions

Instructions are listed in the *Standing instructions* fold — yours for this
project, the ones Doppel learned, and the ones for all projects — where you
can also add or remove them by hand. Say "never flag Dependabot PRs in any of
my projects" and it records a global one. An
instruction that names a whole watch switches that watch off
deterministically — it is not polled and cannot produce items. Everything
else is given to Doppel verbatim on every look. Global instructions live in
`[doppel] instructions` and globally muted watches in `[doppel] muted`.

Doppel can only add or remove an instruction in a turn *you* started by
writing to it. A background look can never invent rules.

## DOPPEL.md

A project can tell Doppel how to work there in a `DOPPEL.md` file in its root
(or in `.raum/`): what to watch for, what never to raise, conventions that
matter. It is plain language, versioned with the code and shared with
everyone who opens the project in raum.

```markdown
# DOPPEL.md
- Every migration needs a rollback; flag one without.
- We deploy from `main` only. A red `ship.yml` is the top priority.
- Do not suggest frontend refactors; the UI is being rewritten.
```

Every look, investigation and ideas run is shown the file (the first 6 000
characters) after its standing instructions and lessons. It cannot grant
Doppel anything: what Doppel may do on its own stays in your settings.

## Watches

| Watch             | Stage   | What it reports                                           | Source |
| ----------------- | ------- | --------------------------------------------------------- | ------ |
| `ideas`           | ideate  | Three improvements with the best value-to-effort ratio    | the stronger agent, every `ideas_days` — off by default (`ideas_days = 0`) |
| `sessions`        | plan / build | Closing agent messages and your prompts              | raum's own hooks and the harness transcripts |
| `dependencies`    | plan    | What a research scout found about one dependency          | a cheap model online, per package |
| `pull_requests`   | review  | PRs waiting for your review; your PRs with changes requested | `gh pr list` |
| `ci`              | ship    | Workflows whose newest finished run on the default branch failed | `gh run list` |
| `security_alerts` | ship    | Open Dependabot alerts: critical/high one by one, the rest as a count | `gh api repos/{owner}/{repo}/dependabot/alerts` |
| `dependabot_prs`  | ship    | Open Dependabot PRs and their check state                 | `gh pr list --author app/dependabot` |
| `audit`           | ship    | `cargo audit` findings; critical/high `npm audit` counts  | those tools, when installed and a lockfile exists |
| `deployments`     | operate | Environments whose newest deployment ended in failure     | `gh api repos/{owner}/{repo}/deployments` |
| `issues`          | operate | Open issues, led by the newest                            | `gh issue list` |
| `operations`      | operate | A probe whose result changed                              | the probes you allowed |

The GitHub watches need the `gh` CLI installed and logged in — the same
condition as raum's GitHub integration. A watch that cannot run is skipped.

Each fact is reported once: Doppel is told about it when it appears or
changes, and told again when it is gone, so it can resolve the item.

## When Doppel looks

Never mid-turn. A triage look happens when

1. a session finished a turn and the project then stayed quiet for
   `quiet_secs` (default 45 s),
2. a heartbeat ran and there is something in the journal it has not looked at
   and the project's tempo allows another look, or
3. you wrote to it, or chose **Look now**.

Background looks are skipped when nothing is new and spaced by tempo (two
minutes when active, six hours in production, a day when quiet) — except for
what cannot wait: a failing health check, deployment or build, an audit
finding or a security alert is looked at right away, whatever the tempo. All
projects share `daily_run_cap` background looks per 24 hours (default 96),
split by tempo; the inbox footer shows the project's share. Looks you ask for
(a message, "Check this project now") and studies do not count against it. A look
takes the oldest 40 journal entries and works through a backlog look by look;
urgent watch reports further back are shown ahead of their turn. When looks
keep failing (an expired harness login), the session chatter is eventually
skipped but watch reports are reported again on the next heartbeat. A look
waiting for quiet is put off when you send another prompt in that project.
It may add at most two items and escalate at most one; the ledger holds at
most `max_open` live items (default 5). "Nothing" is the expected answer.

When you open the inbox after six hours or more away, it starts with one
sentence on what happened in between.

## Two tiers

**Triage** runs constantly and cheaply:

| Harness     | Command                          | Read-only posture                | Default model |
| ----------- | -------------------------------- | -------------------------------- | ------------- |
| Claude Code | `claude -p` (prompt on stdin)    | plan mode, `Read,Grep,Glob` only | `claude-haiku-5-5` |
| Codex       | `codex exec -` (prompt on stdin) | `--sandbox read-only`            | `gpt-6-luna`, reasoning `low` |
| OpenCode    | `opencode run`                   | built-in `plan` agent            | your OpenCode default |

Claude Code runs with `--no-session-persistence` and Codex with `--ephemeral`,
so a look never appears among your sessions. OpenCode has no such switch; its
triage runs in Doppel's own state directory and judges from the prompt alone.

Which harness: `[doppel] harness`, else the project's
`[agent_defaults] default`, else the first installed of Claude Code, Codex,
OpenCode.

**The stronger agent** is the same harness on its own default model — the one
you normally work with — unless `[doppel.strong]` says otherwise. It is used
for:

- *Investigate*: headless, read-only (file reading plus web search for Claude
  Code), 15-minute limit, at most `daily_strong_cap` per project per day
  (default 6).
- *Fix in a worktree*: an ordinary interactive pane you can watch and steer.
- *Improvement ideas*.

## Usage

Doppel shows what it consumes itself, per project, at the bottom of the inbox:
looks and investigations against their daily caps, the tokens those runs used,
and their cost where the harness reports one (Claude Code and OpenCode do;
Codex reports tokens only). The numbers come from each harness's own run
report, not from an estimate.

Sessions started from Doppel — a card's ▶, "Fix in a worktree", or a fix it
dispatched on its own — are Doppel's spending too. At the end of each of their
turns raum reads the tokens the session has used off its transcript and shows
the total as "in sessions it started". This works for Claude Code and Codex;
it needs the harness's session id, which raum learns from the session's first
prompt. These are token counts only, without a price.

## Staying out of your way

- **Its sessions run in the background.** A fix Doppel starts — on its own or
  from "Fix in a worktree" — gets no pane and does not take the focus. The
  session is a chip in the dock like any other parked session, marked as
  started by Doppel and for which card, and the card has **Show the
  session** to bring it into the grid. "Start a session here"
  is the exception: you asked to work on it, so it opens in front of you.
- **Heartbeats do not wait for each other.** Each project's checks run in
  their own task and their own fresh harness processes, up to three projects
  at a time, so a slow project never holds the others back.
- **It steps aside when your plan is nearly used.** Every headless Claude
  Code run reports how much of your plan's 5-hour and weekly windows is in
  use. Above `plan_ceiling_percent` (default 85) Doppel stops its routine
  checks, studies and dependency research; urgent things and whatever you
  ask for still run. The inbox footer shows the reading. Doppel also uses
  what raum's [usage readout](usage.md) last measured for the harness it runs
  on, which covers Codex and the time Doppel itself has not run; its own
  Claude runs feed that readout in return. With usage switched off and on a
  harness other than Claude Code, Doppel only has its own budgets.

## What it may do on its own

Set in the thread's *What it may do* fold, or in `config.toml`:

| Capability                         | Default        | Options |
| ---------------------------------- | -------------- | ------- |
| Investigate with a stronger agent  | when I click   | `auto` / `ask` / `off` |
| Fix in a worktree and open a PR    | when I click   | `auto` / `ask` / `off` |
| Run read-only probes               | after I allow each | `auto` / `ask` / `off` |
| Merge green Dependabot PRs         | never          | `off` / `patch` / `minor` |

A fix set to *on its own* is still bounded: one in flight per project, two
per project per day, and never for anything added by a look that had read
text written outside the project — an issue, someone else's pull request, a
web page from dependency research. Anyone can write those, and their text
must not become a coding agent's instructions without you. raum decides this
from what the look was shown, not from how the model labelled the card, and
it carries over to cards added while such a card is still open. Probes
proposed by such a look wait for your click too, even with probes set to *on
its own*.

A fix Doppel started is followed to its pull request: the card shows the
pull request and its checks, the thread says when it opens, fails or goes
green, and the card is done when the pull request is merged — not when a
later look thinks so. A pull request closed without merging reopens the
card. A claimed card whose session went quiet for 48
hours goes back to open. A full ledger never swallows a risk: it takes the
place of the oldest open card that is not a risk, and when every slot is a
risk it goes on top of the cap (five more at most).

Auto-merge is strictly opt-in. When enabled, a heartbeat merges (squash) a
Dependabot PR only if it is not a draft, GitHub reports it mergeable, it has
checks and every one is green, and its title is a single-package bump of plain release versions (never a
prerelease) within
the allowed range. Grouped updates, `0.x` minor bumps and anything Doppel
cannot classify are left for you. At most three merges per heartbeat; each is
logged in the thread.

## Configuration

```toml
[doppel]
enabled               = true            # on by default; false turns Doppel off
# harness             = "claude-code"   # triage: "claude-code" | "codex" | "opencode"
max_open              = 5
quiet_secs            = 45
heartbeat_minutes     = 30              # 0 = no heartbeat
plan_ceiling_percent  = 85              # back off above this much plan use; 0 = never
ideas_days            = 0               # timed ideas look; 0 = never (default)
daily_run_cap         = 96              # looks per day, shared by all projects
daily_scout_cap       = 12              # research scouts per day; 0 = off
daily_strong_cap      = 6
research              = "ask"           # "auto" | "ask" | "off"
fix                   = "ask"
observe               = "ask"           # probes of the running system
auto_merge_dependabot = "off"           # "off" | "patch" | "minor"
# instructions        = ["Answer in German"]
# muted               = ["dependabot_prs"]  # watches switched off everywhere

# [doppel.claude-code]                  # triage model per harness
# model = "claude-haiku-5-5"
# [doppel.codex]
# model  = "gpt-6-luna"
# effort = "low"

# [doppel.strong]                       # the stronger agent
# harness = "codex"
# model   = "gpt-6.2-sol"
```

Pause a single project from the thread's menu; that is stored in the
project's ledger, not in `config.toml`.

## Where it lives

`~/.config/raum/state/doppel/<project-slug>/`

- `ledger.json` — items, standing instructions, permanent memory, what it
  knows and its probes, watch facts, run history.
- `journal.jsonl` — what happened since the journal was last compacted.
- `thread.jsonl` — the conversation.

All plain local files. Deleting the directory resets Doppel for that project.

## Not yet

- Doppel does not use MCP servers or other connections configured in your
  harness; it observes through CLIs on your `PATH`.
- Session commands are learned from Claude Code transcripts only.
- The price of a session it started is a list-price estimate, and only for models raum has a price for (see [usage](usage.md)).
- Doppel does not run while raum is closed.
- The stronger agent's model is set in `config.toml`; the inbox shows it but
  does not edit it.

## Code

- `crates/raum-core/src/doppel/` — model, ledger rules, prompts, per-harness
  headless command lines and output parsing.
- `src-tauri/src/commands/doppel/` — `service.rs` (triggers, heartbeat,
  headless runs, chat), `watch.rs` (collectors), `mod.rs` (IPC).
- `frontend/src/lib/doppel.ts`, `frontend/src/components/sidebar/doppel.tsx`.

`RAUM_DOPPEL_LIVE=claude-code cargo test -p raum doppel -- --ignored` runs one
real triage look and one chat turn against a throwaway repository.
