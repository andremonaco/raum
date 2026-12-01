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

**One Doppel, one brain per project.** To you it is a single thing: one face,
one inbox, one conversation. Underneath, every project has its own ledger,
memory, journal and budget, and every look is about one project only — a cheap
model stays sharp on a small prompt, and one repository's prompts and alerts
never ride along in a request about another.

Doppel is **on by default**. It runs your own harnesses, so it spends their
quota; onboarding says so in its own step (what it does, what it costs, what
waits for a click, and a switch to turn it off), and if you never went
through that step the popover says it once. Turn it off from the
inbox menu ("Turn Doppel off everywhere") or with `[doppel] enabled = false` in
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

## The face

Doppel's face is the x² at the right end of the top row: a chunky x with eyes
at its crossing and a small 2 worn as a cap. It speaks for every project, and
its posture is Doppel's state:

| Face                | Meaning |
| ------------------- | ------- |
| asleep, eyes shut   | Doppel is off (also dimmer), or paused for this project. |
| calm, blinking      | Idle — nothing new. |
| looking around      | Thinking, in any project: a look is running, or a stronger agent is investigating. |
| perked up, eyes wide | Something new for you, in any project, since you last opened the inbox. The number next to it says how many; it is the one coloured mark Doppel puts in the chrome. |

It also reacts: it perks up with a small jump when something urgent arrives,
and jumps for joy when something it raised was handled. With reduced motion
it holds one still pose per state and does not react. Its tooltip carries
the status words, such as "all quiet · 2 new in other projects".

Click it for the **glance**: one status line, the single most important open
card across your projects with its one recommended action, the last "while
you were away" briefing, and **Open inbox**. The inbox opens in the same
place; ⌘⇧L (`open-doppel`, rebindable) opens it directly with the cursor in
the message box. Something new always keeps the face perked up, even while
Doppel is busy. Replies, investigation reports and health-check requests
count as new, not only cards.

**While you were away.** raum tells Doppel when its window loses and regains
focus. Coming back after half an hour or more, a short briefing appears under
the face, once per return: what Doppel handled while you were gone (first,
with the face cheering), what is new and needs you (the most pressing with
its one action), what it checked and could not see, and how many looks it
took and what they cost. When nothing needed you it says so in one line and
goes away by itself. The last briefing stays one click away in the glance
and at the top of the inbox.

**The first look.** When a project Doppel has never looked at becomes the
active one, Doppel takes a first look at once instead of waiting for a
heartbeat, and its result arrives under the face: what it found that nobody
is handling, with the most pressing card and its action, or what "nothing"
covers.

A **toast** appears while the inbox is closed only for what deserves it: a
risk, a card in the review, ship or operate stage, a reply to something you
wrote, or an investigation report. It carries the card itself — project,
title and the one recommended action with its cost — not a notice that
something exists. Ideas, research findings, learned notices and health-check
requests only count as new on the face.

While raum is in the **background**, a new risk or a new card in the review,
ship or operate stage also gets one **OS banner** (the same rule as the
toast). Never while raum is focused, at most once per card, and cards that
arrive together — one heartbeat's, or several projects' — share one banner.
Clicking it brings raum forward. `[doppel] banners = false` turns them off,
as does switching OS banners off for raum altogether
(`[notifications] notify_banner_enabled`).

The status line shows the card's title when exactly one thing needs you,
counts otherwise, and says when Doppel is holding back for your plan or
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
  request, and not to merge it. raum starts it itself, so a fix Doppel
  decides on starts even when no window is open on the inbox. The card then
  shows the pull request and its checks,
- mark it *already done*, snooze it for a day, or dismiss it as *not wanted* /
  *wrong*, each with an **Undo** for a few seconds. Dismissed items are kept
  as memory and never proposed again.

**What the agent will be told** unfolds the exact prompt a fix would be
started with, as raum would send it, so you approve the instruction and not
just a title. Where fixes are switched off it shows what a session started
from the card is told instead.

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
Settings, watches and routines a project wants to share go in `[doppel]` of
its `.raum.toml` instead (see [Per-project settings](#per-project-settings)).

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
condition as raum's GitHub integration. A watch that cannot run is skipped,
and the inbox says why in GitHub's own words ("Dependabot alerts are
disabled for this repository. (HTTP 403)"). An issue list that fills its
page of 20 is reported as "20 or more open issues", not as a count.

Each fact is reported once: Doppel is told about it when it appears or
changes, and told again when it is gone, so it can resolve the item.

### Sources

Everything above is a registered **source**: an id, a label, a stage,
whether its text can be written by people outside the project (issues,
pull requests, web pages — see "What it may do on its own"), and how it is
read. A project can add two kinds of its own, in its `[doppel]` settings
(see [Per-project settings](#per-project-settings)): custom watches and
routines. All of them are listed in the Setup fold with whether they run,
when they last did, and why not.

### Custom watches

A custom watch is one read-only command Doppel runs on the heartbeat:

```toml
[[doppel.watches]]
name          = "staging health"   # its id is custom.staging-health
command       = "curl -fsS -m 5 https://staging.example.com/healthz"
every_minutes = 15                 # at most this often; default 60, minimum 5
report        = "failure"          # "failure" (default) or "change"
stage         = "operate"          # plan / build / review / ship / operate
# outside_written = false          # only in your own files; see below
```

- **The command must pass the same check as a probe** — one operations CLI
  with a read-only verb, known flags only, no shell, nothing that names a
  secret (see [Observing the running system](#observing-the-running-system)).
  A command that does not pass is listed as refused, with the reason, and
  never runs. It runs as an argument list in the project root, without
  raum's session variables, for at most 20 seconds; its output is capped at
  1 500 characters and has credential-looking lines removed before anything
  stores it or shows it to a model.
- **`report = "failure"`**: while the command exits non-zero (or times out)
  Doppel has a standing report about it; when it passes again, the report
  clears and the occurrence is over. The same failure with a new timestamp
  is not news.
- **`report = "change"`**: Doppel is told when the result changes. Clock
  times, dates and ages (`3m`, `2 hours ago`) do not count as a change;
  other numbers — a release going from `v12` to `v13` — do. The first run
  only sets the baseline, unless it fails.
- It runs on heartbeats, so never more often than they come, but in every
  tempo — you asked for it. `observe = "off"` switches every custom watch
  off. Mute one with `muted = ["custom.staging-health"]`, or from the Setup
  fold.
- **What it prints counts as outside-written** unless you set
  `outside_written = false` in `config.toml` or `project.toml`: a look that
  was shown it will not start a fix on its own.

### Routines

A routine is an instruction on a schedule:

```toml
[[doppel.routines]]
name        = "morning deploy check"   # its id is routine.morning-deploy-check
schedule    = "weekdays at 9"
instruction = "Check that last night's staging deploy is green and say what failed if not."
stage       = "operate"                # where a card it leads to sits; default "plan"
```

`schedule` understands `every 6 hours` (or `every 6h`), `hourly`,
`every 2 days`, `daily`, `daily at 9`, `every day at 9:30`, `weekdays at 8am`,
`mondays at 17`, `every friday at 4pm` and `weekly on monday at 9`, in local
time. When a routine is due it becomes a report for the next look — so it
costs a look, and the daily look budget and the plan back-off apply to it.
It is looked at without waiting out a quiet project's long gap between
looks. A new routine waits for its first slot instead of firing at once; one
missed while raum was closed fires once when raum opens, not once per missed
slot.

A routine's look behaves like every other background look: when it raises
something, the card appears and the thread gets the usual "New: …" line;
when there is nothing to raise, it says nothing. The Setup fold shows when
each routine last fired and when it is next due, so a quiet routine is
visibly a routine that ran.

Custom watches and routines are sources like the built-in ones: a card one
of them raises sits in the stage it declared, a standing instruction that
names its id (`custom.staging-health`, `routine.morning-deploy-check`)
switches it off, and learning counts what you do with its cards and stops
raising it the same way — announced in the thread, undone by removing the
instruction.

### Consent: what a committed file declares

Watches and routines in a committed `.raum.toml` are written by whoever can
get a change into the repository, so they are treated like outside input:

- **Nothing a committed file declares runs or fires until you allowed it
  once** — not even with `observe = "auto"`. Until you answer, it is pinned
  above the cards in the inbox with the exact command or instruction,
  *Allow* and *Not this one*, the face counts it as something for you, and
  the glance and the status line say it is waiting for your OK. Setup lists
  it as waiting too. Your answer is stored locally (in
  `state/doppel/<project>/sources.json`) under a hash of the command, or of
  the schedule and instruction: when the repository changes it, you are
  asked again.
- What a committed watch prints, and what a committed routine says, always
  count as outside-written, so nothing a look builds on them is acted on
  without you.
- A committed watch or routine cannot replace one of yours with the same
  name.

What you put in `config.toml` or `project.toml` yourself runs without asking.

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
sentence on what happened in between. raum also remembers when you left —
the window lost focus, or raum quit while you were in it — so coming back
can be met with a briefing of what Doppel raised, what got handled and how
(a merged pull request, a session, handled elsewhere, dismissed), which pull
requests merged, what it checked and what it could not see, and what that
cost. Looks and cost cover at most the last two days (the run history it
keeps).

## Two tiers

**Triage** runs constantly and cheaply:

| Harness     | Command                          | Read-only posture                | Default model |
| ----------- | -------------------------------- | -------------------------------- | ------------- |
| Claude Code | `claude -p` (prompt on stdin)    | plan mode, `Read,Grep,Glob` only, no MCP servers | `claude-haiku-5-5` |
| Codex       | `codex exec -` (prompt on stdin) | `--sandbox read-only`; apps, plugins and MCP servers off | `gpt-6-luna`, reasoning `medium` |
| OpenCode    | `opencode run` (prompt on stdin) | raum's own `raum-doppel` agent: everything denied, then reading tools allowed | none — pin one |

Claude Code runs with `--no-session-persistence`, Codex with `--ephemeral` and
OpenCode with an in-memory database (`OPENCODE_DB=:memory:`), so a look never
appears among your sessions. OpenCode model ids depend on the providers you
connected, so Doppel cannot pick a cheap one for you: until you pin one, looks
run on your OpenCode default and research scouts do not run at all.

Which harness: `[doppel] harness`, else the project's
`[agent_defaults] default`, else the first installed of Claude Code, Codex,
OpenCode.

**The stronger agent** is the same harness on its own default model — the one
you normally work with — unless `[doppel.strong]` says otherwise. It is used
for:

- *Investigate*: headless, read-only (file reading plus the web), 15-minute
  limit, at most `daily_strong_cap` per project per day (default 6).
- *Fix in a worktree*: an ordinary interactive session you can watch and
  steer, with the least permissions that let it ship: with Claude Code it
  may edit the worktree, run `git` add/commit/push/status/diff/log and
  `gh pr create`/`gh pr view` without asking, and may never `gh pr merge`;
  with Codex it runs in the `workspace-write` sandbox (plus the repository's
  git directory and the network, to push) and asks before anything else.
  Anything beyond that asks you — the session shows as waiting. raum never
  adds a flag that skips permissions; a permission setting in your own
  harness flags (Settings → Harnesses) is left as it is. OpenCode takes its
  permissions from your `opencode.json`.
- *Improvement ideas*.

## Harness contract

Doppel is its own harness on top of whichever agent harness it is given. All
it needs from one is the `HeadlessHarness` trait
(`crates/raum-core/src/doppel/harness/`), one impl per harness, looked up
with `harness_for(kind)`; nothing else in Doppel matches on the harness. An
impl provides:

- **the command** for each run shape: *triage* (looks, chat, study; reflect
  runs the same shape in an empty directory), *scout* (web only, no file
  tools, empty directory) and *research* (investigations and ideas: prose,
  the harness's own system prompt kept),
- **read-only enforcement** by the harness itself — an OS sandbox or a tool
  allow-list raum sets for the run, never only a sentence in the prompt —
  and no session left behind,
- **default models** for the cheap and the strong tier (`None` = the
  harness's own default),
- **fix-session flags**: the least privilege a fix in a worktree needs to
  edit, commit, push and open a pull request, never merging and never wider
  than the user's own flags (none for OpenCode: a fix session is an ordinary
  pane under your own `opencode.json`),
- **parsing**: the ops object, the prose answer, token usage and cost, and
  plan utilization where the harness reports it,
- **`Capabilities`**, which callers consult instead of the kind:

| Capability          | Claude Code | Codex | OpenCode |
| ------------------- | ----------- | ----- | -------- |
| structured output (schema enforced by the harness) | yes | yes | no — schema in the prompt |
| web search / fetch  | yes / yes   | yes / yes | no¹ / yes |
| read-only by        | tool allow-list | OS sandbox | tool allow-list |
| reads the repository in a look | yes | yes | yes |
| leaves no session   | yes | yes | yes |
| reports plan use    | yes | no² | no |
| reports cost        | yes | no² | yes |

¹ Only on OpenCode's own provider, or when you enabled Exa search for
OpenCode yourself; a scout then fetches registry and release pages directly.
² Plan windows and prices come from the [usage](usage.md) readout instead.

Where a capability is missing Doppel says so instead of guessing: no web
tools or no known cheap model means no research scouts, and a harness that
cannot read the repository is told so in its prompt. A new harness is one
new impl and one line in `HARNESSES`; a test fails while any agent harness
lacks one.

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

`[[doppel.watches]]` and `[[doppel.routines]]` in `config.toml` apply to
every project (a routine there fires once per project).

### Per-project settings

`config.toml` is the default. A project can change it in two places, read in
this order:

1. **`[doppel]` in its own `projects/<slug>/project.toml`** — yours, local,
   not committed. Any key it sets wins over `config.toml`, except that
   `enabled = true` cannot switch on what is off everywhere.
2. **`[doppel]` in the repository's `.raum.toml`** — committed, shared with
   everyone who opens the project. It may only make Doppel do **less**.

```toml
[doppel]
enabled               = false           # off for this project
paused                = true            # like the thread's pause
max_open              = 3
quiet_secs            = 90
heartbeat_minutes     = 60              # 0 = no heartbeat here
ideas_days            = 0
daily_strong_cap      = 2
research              = "off"
fix                   = "ask"
observe               = "ask"
auto_merge_dependabot = "patch"
instructions          = ["Every migration needs a rollback."]   # added to the global ones
muted                 = ["issues", "custom.staging-health"]     # added to the global ones
# harness = "codex"; [doppel.codex] model = "…"; [doppel.strong] …   (project.toml only)
# [[doppel.watches]] / [[doppel.routines]]                          (see Sources)
```

What a committed `.raum.toml` may do: switch Doppel off or pause it, lower
`research`, `fix`, `observe` and `auto_merge_dependabot`, lower `max_open`
and `daily_strong_cap`, make `quiet_secs`, `heartbeat_minutes` and
`ideas_days` longer (or `0`), add instructions and mutes, and declare
watches and routines (which wait for your consent). It cannot raise any of
them above what your own files say, and it cannot pick harnesses or models
(`harness`, `[doppel.<harness>]`, `[doppel.strong]`) — those spend your
money. In Setup, a setting a project file decided says so next to its
control ("In this project: never · set by the repository"), and what the
repository asked for and was not allowed is listed plainly. A value
of the wrong type is ignored with a warning in the log; the rest of the file
still applies.

`daily_run_cap`, `daily_scout_cap` and `plan_ceiling_percent` are shared by
all projects and only set in `config.toml`.

## Where it lives

`~/.config/raum/state/doppel/doppel.db` — one local SQLite database for
every project, keyed by project slug:

- `ledger` — standing instructions, permanent memory, what it knows and its
  probes, watch facts; its items and run history are rows of their own
  (`ledger_items`, `ledger_runs`).
- `journal` — what happened, newest 400 to 600 entries.
- `thread` — the conversation, newest 300 to 500 messages.

Every row carries the full record as JSON in `body`, so `sqlite3 doppel.db`
is enough to read it. Deleting the file while raum is closed resets Doppel for
every project.

`~/.config/raum/state/doppel/<project-slug>/` holds scratch directories of
runs in progress and `sources.json`: your answers to watches and routines a
committed `.raum.toml` declared, and when each custom watch last ran and
each routine last fired. A project's older `ledger.json`, `journal.jsonl` and
`thread.jsonl` there are imported into the database the first time raum uses
the project and then renamed to `*.imported`. A database SQLite reports as
corrupt is renamed to `doppel.db.bad-<unix-ms>` and a fresh one started; a
ledger that no longer parses is moved to the `quarantine` table.

## Not yet

- Doppel does not use MCP servers or other connections configured in your
  harness; it observes through CLIs on your `PATH`.
- Session commands are learned from Claude Code transcripts only.
- The price of a session it started is a list-price estimate, and only for models raum has a price for (see [usage](usage.md)).
- Doppel does not run while raum is closed.
- The stronger agent's model is set in `config.toml`; the inbox shows it but
  does not edit it.

## Code

- `crates/raum-core/src/doppel/` — model, ledger rules, prompts; `harness/`
  holds the harness contract and one impl per harness; `sources.rs` the
  source registry, custom watches, consent and their state; `routines.rs`
  the schedules. The per-project overlay is `DoppelOverlay` /
  `resolve_doppel_config` in `crates/raum-core/src/config.rs`.
- `src-tauri/src/commands/doppel/` — `service.rs` (triggers, heartbeat,
  headless runs, chat), `watch.rs` (collectors), `dispatch.rs` (starting a
  fix), `reach.rs` (banners, when the user left), `briefing.rs` (what
  happened while away), `mod.rs` (IPC).
- `frontend/src/lib/doppel.ts` (state, IPC wrappers, the rules for what is
  new and what a card recommends), `frontend/src/lib/doppelRig.ts` (the
  face's poses, moods and reactions as plain math).
- `frontend/src/components/doppel.tsx` (the face and its glance),
  `doppel-inbox.tsx` (the inbox), `doppel-root.tsx` (listener, shortcut,
  toasts, briefing, first look), `doppel-parts.tsx` (what they share),
  `doppel-sources.tsx` (custom watches, routines, consent, project settings),
  `doppel-figure.tsx`, `doppel-session-mark.tsx`, `onboarding-doppel-step.tsx`.

`RAUM_DOPPEL_LIVE=claude-code|codex|opencode cargo test -p raum doppel -- --ignored`
runs one real triage look and one chat turn against a throwaway repository;
with `RAUM_DOPPEL_SCOUT=/path/to/project:package` it also scouts that
dependency. `RAUM_DOPPEL_MODEL` pins the model (OpenCode needs one).

`RAUM_DOPPEL_WATCHES=/path/to/a/github/checkout cargo test -p raum live_watches -- --ignored --nocapture`
polls every built-in watch read-only against that repository with your own
`gh`, runs two custom watches once, and prints what came back;
`RAUM_DOPPEL_WATCHES_SAMPLE=owner/repo` also runs the parsers on a busier
public repository's real payloads.
