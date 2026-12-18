# doppel

> **Preview.** doppel is a preview feature. It works, and is off until you switch it on, but
> its behaviour, its `[doppel]` settings and the state it keeps under
> `state/doppel/` may change between releases without a migration. The chat
> carries a "Preview" tag for the same reason.

doppel is your second self: the part of you that keeps watching while you are
busy, from the first idea to the running system. It

- reads what your harness sessions finish with,
- gets to know each project from its docs, its past chats and its
  infrastructure files,
- polls connected services on a heartbeat (pull requests waiting on you,
  failing CI, security alerts, Dependabot, deployments, new issues, local
  dependency audits),
- keeps a short ledger of what **nobody** — neither you nor a session — is
  handling,
- remembers everything it has told you and learns from what you ignore,
- answers in its own thread, where you can also tell it what to stop flagging,
- and can hand a hard question or a fix to a stronger agent.

It is not a task list of what your agents are doing; the pane grid already
shows that. Work a session is on is handed to doppel as an exclusion list.

**One doppel, one brain per project.** To you it is a single thing: one face
and one chat. Underneath, every project has its own ledger,
memory, journal and budget, and every look is about one project only — a cheap
model stays sharp on a small prompt, and one repository's prompts and alerts
never ride along in a request about another.

doppel is **off until you switch it on** (onboarding, Settings → doppel, or
the screen its face opens). The first time, the switch opens its setup (see
[The setup](#the-setup-how-much-it-does-in-each-stage)): doppel stays off
until you confirm it, and Cancel leaves it off. It runs your own harnesses in the background, so
it uses their plan or API credit while it works. **There are no estimates yet
of how much: watch your usage closely, or give doppel a budget** (see
[Budget](#budget)). Onboarding says so in its own step (what it does, what it
costs, what waits for a click, and the switch to turn it on), the same note
stands next to the switch in Settings and on the screen that offers to turn
it on, and if you never went through onboarding doppel says it once as its
first message in the chat.

**Settings → doppel** holds only what cannot be said in a sentence: the
switch, what doppel does (its setup), the harness doppel runs on, the budget it may
use, what the last 7 days cost and came to, and a list of
your projects with a switch each for whether doppel watches it. How it
understands a project, and what else it noted there, is in that project's
own settings, under **doppel**, to read. What you told or allowed it is not listed anywhere: you
ask it. Everything else you tell doppel in the
chat: it learns how you work by itself, and when it does something you do
not want, you write it ("stop flagging Dependabot PRs") and it keeps to
that. doppel only runs while raum is open. With the suggested setup it
investigates and, on an agent it can keep from pushing, prepares fixes on
its own; pushing a fix, health checks
and merges wait for your approval unless you chose otherwise.

## Where a project stands

doppel keeps a short record of where each project stands:

- **Commitments it has seen**: the latest release ("v2.1.0 published 28 Nov"),
  deployments ("`production`, last deployed 1 Dec"), and what you told it you
  promised. Each has a date and says where it came from. Whether people rely on
  a release, doppel asks you once; it never assumes it.
- **What you are working toward**: what you tell it in the chat, or else a
  guess from what you typed to your agents in raum and your own commits in the
  last two weeks. Never from messages other agents or doppel sent, and never
  from a prompt when raum could not tell who wrote it. A guess says so, and runs
  out a week after the last sign of it. A guess is never said in the chat:
  it shows in the project's settings, where you can drop it.
- **When it was last worked on**, or that doppel could not tell.

raum reads releases, deployments, how many people outside the project opened
issues or pull requests, your own commits and when you last used an agent
session there every six hours, with `gh` and `git` only: no model, and no
title or text anyone wrote. Something it cannot read is said as such, never
as "nothing there".

doppel never concludes that nobody depends on a project, that it only needs
upkeep, or that you paused it. Only you can say so. It asks at most one
question a week per project, with **Yes** and **No** under it, and none twice
within three months; a question you leave alone for a week is closed. Every look is told where the project
stands.

The project's own settings, under doppel, show it under **Where this
project stands**: what it is working toward and who said so, each release,
deployment and promise with its date, how many people outside the project
opened issues or pull requests, when it was last worked on, what doppel
could not check, and what it picks on its own next and picked last. Beside
the focus and each commitment, **⋯** has **Not right**, which drops it (a
guess dropped this way is not guessed again; dropping something you said
people rely on asks first), and **Why?** on the focus lists the lines it
came from, with their dates. There is nothing to switch there: to change
anything else, tell doppel in the chat.

### What it works on

When nothing new has happened, doppel picks one thing by fixed rules, in this
order: work it accepted that is due, a commitment about to be missed, someone
waiting (a pull request for your review, a red build, a security alert), then
what you are working toward, then upkeep. Inside each, what is due soonest goes
first, then what has waited longest. Between projects, the one that waited
longest goes first. The look is told "this run: … because …", and a card it
adds keeps the reason. With nothing to go on, it does nothing. A guess leads
only to cheap read-only looks: a look picked for a guess never starts an
investigation, a fix or a health check on its own. At most a tenth of the
day's looks (at least three) go to work picked this way, one at a time across
all projects, and something a look was already shown is not picked again for
a week.

doppel understands a project before it does anything of its own there. Until
it has taken its first overview of the project, it picks only work that
is due, and no look starts an investigation, a fix or a health check on its
own: it recommends them instead. It also researches no dependencies,
explores nothing, makes no guess at what you are working toward and
asks you nothing about where the project stands; that question waits until a
day after the overview, so you are not asked two things the same day. Looks
that something new started, chat turns and your clicks work as before.

Every look and chat turn is told how the project works (what it is, what it
is built with, how it is built, released, run and watched), and what of that
nobody has found yet; while nothing is found at all, one sentence says so,
and what doppel cannot see is still named. That picture is the one place doppel keeps what a
project is and how it runs: a look, a chat turn or a scout notes no such
facts, and whether the files say the project runs somewhere comes from it.
What a look is told about where the project stands adds only what code saw
happen (a release, a deployment, with their dates) and what you said (that
people use it, a promise), never where it runs a second time.

### How often it checks

There are no fixed weekly timers. doppel reads a project's **tempo** from what
it already sees, and the tempo sets only how often it checks:

| Tempo        | When                                             | Watches polled | Looks at most |
| ------------ | ------------------------------------------------ | -------------- | ------------- |
| active       | you worked on it in the last day and a half: you typed to an agent (sessions doppel started do not count), committed, or used an agent session there outside raum; or six or more of your prompts and the turns they started in the last few days | every heartbeat | every few minutes, at turn boundaries |
| production   | not active, but something runs for others (a deployment seen in the last 30 days that you did not say nobody uses, or a service you said people use), a probe you allowed, or a place it runs that the project's files or you name in doppel's picture of the project (not one read in an issue or a web page, nor one doppel kept before it recorded where things came from, until the files say it again) | every second heartbeat | every 6 hours |
| quiet        | anything else                                    | every 16th heartbeat | once a day |

Every watch runs in every tempo; quiet only means less often. What doppel
works on and how many of its dependencies are researched follow where the
project stands, not its tempo. The daily looks are split equally between
the projects doppel is on for, at least 3 each, so every project can still
raise an alert; your budget decides how much of that is used. Where the
project's files say it runs only sets the tempo: it never counts as
something running for others. Tempo is doppel's own business and is not shown per
project; the usage line under the chat's message box says why it works as
much as it does when you rest the pointer on it.

## Research scouts

Following the ecosystem around a project is the research nobody has time for,
so doppel does it with many cheap agents instead of one expensive one.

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

Two packages per heartbeat when people rely on the project's releases or the
focus is keeping it up to date, one when anything else counts (a focus, a
service, a promise), none otherwise. A package is researched again after 10
days (active) or 30 days, or when the project moves to another version of it. All projects share
`daily_scout_cap` scouts per day (default 12; `0` switches scouting off). A
scout that failed is tried again a day later, not on every heartbeat.
Findings go through the same memory and learning as everything else: rejected
ones do not return, and a category you keep ignoring is muted.

The stronger agent is not used for research. It is for diagnosing what is
broken — a failing deployment or check, an error in production, a
vulnerability that may be reachable — and for fixing.

## The lifecycle

Every item and every watch belongs to one stage; a card says its stage above
its title.

| Stage   | What doppel looks at |
| ------- | -------------------- |
| ideate  | Explorations toward your focus (`ideas`). |
| plan    | Next steps you or an agent named but nobody started, and what the research scouts found about your dependencies. |
| build   | What sessions skipped, deferred or left unverified (`sessions`). A check a session did not run is followed at that commit, until a CI run a look names for it passes. |
| review  | Pull requests waiting for your review, or with changes requested from you (`pull_requests`). |
| ship    | Failing CI on the default branch and on the newest release's tag, security alerts, Dependabot PRs, dependency audits. |
| operate | Deployments whose latest status failed, newly opened issues, and the probes doppel learned to run against the project's own infrastructure. |

## The face

doppel's face is the x² at the head of the top row, right after the divider
and before the project tabs: a chunky x with eyes at its crossing and a small
2 worn as a cap. It is doppel's tab. It speaks for every project, and its
posture is doppel's state:

| Face                | Meaning |
| ------------------- | ------- |
| asleep, eyes shut   | doppel is off (also dimmer), or paused for this project. |
| calm, blinking      | Idle — nothing new. |
| looking around      | Thinking, in any project: a look, an answer to you, a reflection, or a fix being started. |
| reading glasses on  | Studying a project (see [Getting to know a project](#getting-to-know-a-project)). |
| a magnifier held up | Researching: a stronger agent investigating a card or looking for ideas, or a scout researching a dependency. |
| a slow scan         | The heartbeat's own checks: polling the watches, running health checks, merging dependency updates. |
| perked up, eyes wide | Something new for you, in any project, since you last opened the chat. The number next to it says how many; it is the one coloured mark doppel puts in the chrome. |

It also reacts: it perks up with a small jump when something urgent arrives,
jumps for joy when something it raised was handled, and sends an agent off
with a push when a fix starts. With reduced motion it holds one still pose
per state and does not react. Its tooltip carries the status words, such as
"all quiet · 2 new in other projects".

Click it for **doppel's space**: the chat fills the grid area in place of the
terminals, the way a project tab shows its grid, and the face shows as the
selected tab. Clicking the face again, a project tab, a worktree or a pane
(any navigation) goes back to the terminals, and so does spawning a harness.
⌘⇧L (`open-doppel`, rebindable) opens it with the cursor in the message box,
and pressed there goes back. Settings opened from the space open over it. Something new always keeps the face perked up,
even while doppel is busy. Replies, investigation reports and health-check
requests count as new, not only cards.

**While you were away.** raum tells doppel when its window loses and regains
focus. Coming back after half an hour or more, a short briefing appears under
the face, once per return: what doppel handled while you were gone (first,
with the face cheering) and what it followed up, under each project (a
project's failures in one sentence that names them: "Still failing, since
18h: workflow `Test` on `main`; 8 high security alerts in `tar`."), what is
new and needs you (the most pressing with its one action), what it checked
and what it could not see, per project, and how many looks it took and what
they cost. When raum was closed during that time, the briefing says first
when it was closed. When nothing was raised,
handled or followed up while you were away there is no briefing at all, not
even that raum was closed: nothing happened, so nothing is said. The last
briefing stays in the chat as a message.

**The first look.** When a project doppel has never looked at becomes the
active one, doppel takes a first look at once instead of waiting for a
heartbeat, and what it found that nobody is handling arrives under the
face, with the most pressing card and its action. A first look that found
nothing says nothing.

A **toast** appears while the chat is closed only for what deserves it: a
risk, a card in the review, ship or operate stage, a reply to something you
wrote, or an investigation report. It carries the card itself — project,
title and the one recommended action with its cost — not a notice that
something exists. Ideas, research findings, learned notices and health-check
requests only count as new on the face. Like every toast in raum it closes
when you press anywhere else (a terminal included); only toasts that wait for
an answer, such as an agent blocked on a permission, stay.

While raum is in the **background**, a new risk or a new card in the review,
ship or operate stage also gets one **OS banner** (the same rule as the
toast). Never while raum is focused, at most once per card, and cards that
arrive together — one heartbeat's, or several projects' — share one banner.
Clicking it brings raum forward. `[doppel] banners = false` turns them off,
as does switching OS banners off for raum altogether
(`[notifications] notify_banner_enabled`).

The status line shows the card's title when exactly one thing needs you,
counts otherwise, and says when doppel is holding back for your plan or
cannot read some of its checks.

## The chat

doppel talks to you in one conversation, grouped by day: your messages on
the right, its answers to you on the left, and between them **its work**,
one entry for each piece of it. There are no suggested replies, and the
only buttons are the answers under a question doppel asks.

- **What it writes to you**: answers, and short system lines ("Merged
  Dependabot PR #12 …"). **Reply** in the **⋯** menu beside one of its
  messages answers that message: doppel then answers with it in mind. When
  doppel answers a message that is not right above, its answer quotes it in
  one line.
- **Its work**: each card (something nobody is handling) and each duty it
  follows is **one job** that changes in place as the work goes on, never a
  message per event. A job shows its project's mark in the project's colour,
  when it last changed, its title and where it stands: **Working**, **Needs
  you**, **Waiting on …**, **Done**, or how you put it away (**Dismissed**,
  **Snoozed**). Under that: what doppel last said about it (else why it
  matters), who works on it and on which branch, and the pull request it went
  into as a receipt (number, title, lines added and removed, its checks); a
  click opens it on GitHub. What doppel wrote along the way (raised, claimed,
  opened, checks failed, investigated) is folded under it as **N steps**,
  each with its time. A job moves to where it last changed. What can be done
  about it is in the quiet **⋯** menu beside it: **Reply**, the recommended
  action with what it costs ("Investigate · read-only"), the others, what
  the duty about it offers, and **Mark done**, **Remind me tomorrow**,
  **Dismiss** and **Dismiss — it's wrong**. **Details** unfolds what kind of
  finding it is and where in the work, the evidence, an investigation's
  report and, folded once more, the exact text an agent would be told. A job
  a session is working on has **Show the session**. One from a look doppel
  started on its own has **Why this?**, which says what it picked and why.
- **Questions**: the read-only checks it would like to run, asked together
  once its overview is taken, with each exact command, **Allow** and **Not
  these** under them and **Leave out** in the ⋯ menu for a single one; or a watch or
  routine the repository asks to run, with the exact command or instruction,
  **Allow** and **Not this one**. A question is the one message with buttons
  under it. A fix doppel wants where fixes wait for you is such a
  question, on its card or on the message about what it follows: "Should
  I fix this? Claude works on it in a new worktree and commits there. I
  ask again before anything is pushed.", with **Fix it** and **Not now**.
  Each card asks for itself, so you say yes to one and no to another.
  **Not now** leaves the card open: doppel does not ask about it again and
  starts no fix of it on its own, also where fixes are set to *on its
  own*, until you start one from its **⋯** menu. A question about where a project stands ("v2.1.0 was
  published on 28 Nov. Do people rely on it?") has **Yes** and **No**, sits
  where it was asked, and doppel says in the chat what your answer changed.
- **Closed work** stays as its job where it was closed: done with its
  result, or put away with a quiet line saying how, and **Restore**.
- **The briefing** from your last return, and once the note on what doppel
  costs.

The conversation runs in a column of reading width. While the space is
shown, doppel's **panel** takes the left sidebar in place of the worktrees:
doppel itself, large and alive, with its status words; **Needs you**,
everything that still waits for you, a click bringing it into view however
far up it is; **Working on**, the jobs doppel or a session it started is at
right now, each with its project's mark in its colour (nothing while it is
quiet); and **Projects**, each with its status words, a click showing
that project alone (see below). Going back to the terminals brings the worktrees
back as you left them. With the sidebar collapsed or hidden, a header
carries the face and the status words, and what waits for you is
**pinned** above the conversation with a count; a click brings the next
one into view. While doppel
works, the conversation ends in its typing dots with what it is doing.

There is one chat, not one per project: doppel writes
in it for every project it watches, and each run of messages is headed by
its project, in the project's colour. To read one project, show it
alone: click it under **Projects** in the panel, or pick it from the
header's menu (**All projects**) where the sidebar has no room. The chat
then holds only that project: its messages, cards and questions, what of it
needs you, its all clear, and older messages as you scroll up. A line over
the conversation says so ("Only my-app · Show all projects"); clicking the
project again, **All projects** or **Show all projects** shows every
project again. The briefing, which speaks for all projects, waits for that.
The choice stays while raum runs, also when you go back to the terminals;
a toast or banner about another project shows every project again, so what
it is about is in view. A message you write to all projects stays with the
project it was written in.

What you write goes to the
project shown alone, else to the active project. Start a message with **@** and a project's name to send it there
(`@my-app is the release ready?`; an **@** at the start opens the list of
projects; while one project is shown alone, the one you name is shown
instead), or with **@all** for all your projects; a name later in the text
does not move it, and a line above the message box says where it goes ("To
doppel · my-app", "To doppel · all projects"). Work you ask for in every
project ("… in every project", "… for all my projects") goes to each one
also without **@all**: a task becomes a card in each project with the
start you asked for, and the line under your message names the projects
("Starting a fix for "Add a license file" in my-app and shop, each in a
new worktree."). **Reply**, in a message's
**⋯** menu, answers that message and goes to its project, whatever the
message names; choosing another project from the **@** list stops replying.
Each answer is to one message: doppel answers the message you replied to, or the
one you just wrote, not whatever came last. If your message could not be
saved, it comes back to the message box and nothing is sent. A project
counts as seen only for what was actually on screen: a card you did not
scroll to was not seen.

**What a message changes.** Your message is saved first. Then doppel reads
it for changes, in a short step that sees your message and the one you
answered and nothing else of the project, and has no tools: an instruction,
a task, a permission to take back, what you think of the message you
answered, what you are working toward, a promise you made with its date, or
whether people rely on what the project releases or runs. Code checks each
one and says what it did in a short line under your message ("Noted for
my-app: …", "Not added: … (it is already on the list)"). That line comes
from what was stored, not from what a model wrote: the change, that line and
the record of it are saved together, or none of them is, and a message is
never applied twice. What you typed applies at once, also when it makes
doppel do less ("stop flagging lint warnings", "stop watching Dependabot",
"nobody relies on that release"): the line says what changed ("Stopped
watching Dependabot pull requests in my-app: …") and **Undo** is in its
**⋯** menu. An investigation or a fix you ask for starts at once, as your
click on its card would, and the line says so ("Starting a fix for "Fix the
parser" in a new worktree."); one that did not start says why under it.
Everything in a message that looks pasted (very long, many lines, or code)
or that answers a card written from text outside your team waits for your
click as a question instead, a start included: those words are not your
own orders. Asking it to
check with you again only ever takes a permission back; switched off stays
off. Telling it to stay off the web ("don't search the web on your own")
does the same for the investigations it starts on its own: they then read
only the project. That holds for the project, or for every project with
`@all`. No message switches the web back on: **Undo** on that line does, or
the config (see [What it may do on its own](#what-it-may-do-on-its-own)).

**Dependency updates.** Ask doppel to take care of them ("handle the
Dependabot PRs", "get the dependency updates green in every project") and
it starts a fix in a worktree for each update it follows that a fix
settles: a Dependabot pull request that is red, a major or unclassified
one, a security alert with a fixed version, the routine updates one fix
brings together (see [What doppel follows](#what-doppel-follows)). An
update a fix is already at work on, and one you held, is left alone; at
most five start in a project for one message. Each fix says in its
project that it started, and one line there says the rest ("No dependency
update here waits for a fix.", "2 more dependency updates wait: ask again
once these are done."). Each fix is followed to its pull request, and the
thread says when it is green and ready for you to merge. A fix raum runs
in its sandbox asks before it is pushed unless you set Maintain to Handle
it (see [Pushing a fix](#pushing-a-fix)).

You can also tell it how the project works ("it's monitored in Sentry,
project web"): it notes what you said, close to your words, with your
message as where it comes from, and only names that are in your message
exactly as you wrote them. Say that something it noted is wrong and it asks once before
forgetting it; it keeps that you said so, does not note it from your files again, and
checks built from it pause until you undo that. No message lets it run a check:
only **Allow** under its question does.

Two things have a button and no message changes them: leaving one check
out of the checks it asks to run (**Leave out** in the **⋯** menu of that
question) and dropping what you are working toward (**Not right** beside it
under **Where this project stands**; it also runs out by itself). Say
"not the az one" or "I'm done with the release" and doppel answers where
the button is.

Under such a question are its answers ("Investigate" / "Not now", "Stop
watching" / "Keep watching" for pasted text, and for an instruction that
sounds like it is meant everywhere "Only my-app" / "All projects" /
"Don't", which always asks). A question is
answered once; after that its answer shows under it ("Saved.", "Saved for
all projects.", "Started.", "Not now."). Starting from a question, or from
your own words, counts as your own click on the card, the same as
**Investigate** or **Fix in a worktree** there; a start that did not happen
says why under the question or the line.
What a message changed can be taken back with **Undo** in the **⋯** menu
of the line that says so, one Undo per change ("Undo: remove the card",
"Undo: forget this aim"). Undo puts back only what is still as the message left it: a card
you closed since, or a setting you changed yourself, stays as you left it,
and Undo says so. Undoing a permission taken back gives it back only where
you had granted it before. An investigation or a fix that started cannot be
undone.

Only when you asked something, or nothing changed, does doppel answer in
words, in a second run that may read the project but changes nothing there:
it can only note a fact it learned or propose a health check. When it had
no answer and nothing changed, it says so instead of a bare "Noted.". If
raum closes in the middle, the message is finished when it starts again,
and nothing is done twice: a change to your settings (taking back a
permission, an instruction for all projects) first, then your messages from
the last hour, each from where it stopped. A setting you changed yourself in
the meantime is left alone, and the line says where nothing was saved. An
older message is not picked up again: one that was not read yet offers
**Send again** in its **⋯** menu, and one that was waiting for its answer
says "I did not get to answer this before raum closed. Ask again if it
still matters." If your message could not be read for changes, doppel says
so under it, nothing was changed, and **Send again** in its **⋯** menu
reads it once more. Older messages load as you scroll up; above the first
one the chat says "Start of your conversation with doppel".

When nothing needs you and nothing is failing, the chat says what that
covers: "All clear · checked pull requests, CI and issues 4m ago", and below
it what doppel **could not see** and why (gh not signed in, a missing
permission, a rate limit). A watch it cannot read never counts as checked.
While a failure doppel saw is still reported (a red build on the default
branch, a failing deployment or health check, an open security alert, an
audit finding) it never says all clear: it names the failure, since when,
and when it last checked ("Not all clear · CI build is failing on main since
3h, checked 4m ago"). Each project is judged on its own:
CI it cannot read in one project does not hide CI that answered in another,
and with several projects each line names the project ("CI on shop").

Under the message box a meter says what doppel used, the same for every
project: "3% of your 5h plan" on a subscription, "$0.42 of $5.00 today"
against a dollar budget. Hovering it says what that stands for and how
doppel paces itself; a click opens its budget in Settings.

## What it is doing

doppel says what it is busy with while it is at it, per project:

| Activity | Face | In the status words |
| -------- | ---- | ------------------- |
| Studying the project | reading glasses | "studying the project — reading 31 chats…" |
| Investigating a card, looking for ideas | magnifier | "investigating", "looking for ideas" |
| A scout researching a dependency | magnifier | "researching tokio…" |
| Polling the watches, running a health check, merging a dependency update | slow scan | "checking the watches", "running fly status -a my-app…", "merging dependency update #123…" |
| A look, an answer to you, a reflection, a fix being started | looking around | "checking", "answering", "thinking over what it learned", "starting a fix" |
| A step in something it follows (an issue, an update, a tidy pass) | looking around | "following up" |

Several can run at once (a scout beside an investigation). The face and the
status words show the most telling one — a fix being started, then a study,
an investigation, an answer, a look or a step in something it follows, a
scout, a reflection, and the
heartbeat's checks last — across all projects, the active project first
among equals. In the top row something new for you still wins, so the count
next to the face stays readable; the chat's header (its panel in the sidebar,
where the sidebar is open) shows the activity
anyway: the project, what it is doing, and for how long. This is kept in memory only: after a restart nothing is in flight.

Quitting raum stops everything doppel runs in the background (looks,
investigations, scouts, checks), so nothing of it keeps running after raum
is gone. raum notes when it quit. The sessions you see in the grid are not
stopped: they live in tmux.

**Working for you.** A card doppel (or you) started a session for says so on
its bubble: which harness is working on it, the fix's branch, **on its own**
when doppel started it without a click, and the pull request with its checks
once there is one. **Show the session** brings the session into the grid. A
fix doppel started on its own also gets one toast, since nobody asked for it.

## What doppel follows

Some things doppel does not just report; it keeps them until they are
settled:

- **A check a session did not run.** When an agent ends a turn saying it
  skipped a check, doppel notes that check in the session's words, the
  worktree and the commit, uncommitted changes included. Each skipped check
  is followed on its own. Once the change is committed, the next look is
  shown the newest CI runs on its branch (workflow, result, commit) and
  says which run covers the check, or that none does. raum settles it only
  when that run was shown, passed, and ran at that commit or at a later one
  that contains it; it says so in your next briefing. The run fails, or the
  session left it failing: one message in the session's words, pinned until
  you answer it. What doppel cannot confirm (the session could not run it,
  the change was never committed, no run covered it within a day) it stops
  following without a message, since you heard the session say it; it is
  kept with why, and never counts as passed.
- **A failure.** A red default branch, a failing deployment or health
  check, an open security alert or audit finding stays open until a watch
  that looked at it reports it gone. A watch doppel could not read, or one
  that returned only part of a long list, does not count. Until then the
  chat does not say all clear.
- **A fix it started.** After the merge it checks every workflow on the
  default branch at the merge commit, then a deployment of that commit to
  each environment that deploys from there, then, with a fresh look, that
  the original report is gone. If something is still wrong, or it could not
  see one of these, it tells you; it never calls a fix done without seeing
  it.
- **An investigation.** Every investigation ends in a decision: worth
  fixing (you start the fix), one question for you, or not a real problem
  (the card closes; restore brings it back).
- **An issue waiting for an answer.** It opens when the last word on an
  issue is from someone outside the project, in a repository where you may
  close issues. A cheap run with no tools reads the issue and the code it
  points at and suggests one step: answer (with a draft reply), fix (with
  the places), schedule, decline or wait. You see that suggestion as one
  message; its **⋯** menu has Investigate, Fix in a worktree, Schedule,
  Copy draft reply, Already done and Not needed. It is done when the issue
  is closed, when a fix it led to is merged, or when you say so. Details
  are under [Watches](#watches).
- **A project's dependency updates.** What code can decide alone is one
  message per project. Code groups it by what settles it (the pull
  requests that are ready to merge and clear an alert, the ones that only
  conflict, and the critical and high alerts that have a fixed version and
  no pull request, which one fix updates together); a cheap run writes the
  message from those groups in plain words. Its **⋯** menu has Fix in a
  worktree and Investigate (for those alerts) and Hold. With several
  packages to update, the message lists them and asks "Should I update
  `tar` and `ws`? …" with **Fix it** and **Not now** (Hold); **Leave out:
  tar** in the **⋯** menu takes a package out of that fix, struck through
  in the list, and **Include: tar** takes it back in. A package you left
  out is updated by no fix, also not by one doppel starts on its own. It speaks again
  only for something new, at most once a day, at once for a new critical
  alert.
- **A dependency update that needs a decision.** It opens, without a
  message, for a Dependabot pull request that is red, a major update,
  grouped or a prerelease, together with a critical or high alert for the
  same package. A cheap run sees only what raum counted and parsed
  (versions, failed checks, where the project uses the package) and
  suggests merge, fix, rerun, rebase, hold or decline. You get one message,
  written by that run, once it suggests something you can act on; a hold is only listed in the
  project's settings. Its **⋯** menu has Investigate, Fix in a worktree,
  Hold, Already done and Not needed. It is done when the pull request is
  merged or closed, or when the alert is fixed or dismissed.
- **A tidy pass.** It opens every 14 days while you work on a project
  (every 30 while it is deployed or someone relies on it, never while it
  is parked). Code finds merged branches, old worktrees, your own old TODOs
  and what the project's own tools report; one cheap run that can read the
  project but change nothing checks how each flagged thing is used and
  proposes at most three cleanups with their files. You see one line; its **⋯** menu has Open a cleanup PR (one per cleanup), Delete
  merged branches, Show findings and Not needed. It is done when the next
  pass is due, or when you drop it.
- **An exploration toward your focus.** It opens when you work toward
  something, research allows it and it is due (at most once a week). doppel
  offers one question, or explores and brings at most three things. You see
  one message; its **⋯** menu has Explore and Not needed. It is done once
  it has reported, or when you drop it. See
  [Exploring toward your focus](#exploring-toward-your-focus).
- **Errors in a log you allowed.** It opens when raum's counts show an
  error that is new since the latest release, an error rate well over the
  usual one, or errors where there usually are none. A cheap run with no
  tools explains that one group from up to three cleaned-up examples. You
  see the count line and its reading; its **⋯** menu has Investigate, Show
  examples and Fix in a worktree. It is done when the logs stop showing the
  error for 3 hours over enough lines, and until then doppel never says all
  clear. See [Observing the running system](#observing-the-running-system).

doppel never writes to GitHub without your click, apart from what you
let it handle in maintenance (merging, and asking Dependabot to rebase or
re-run, see [Dependency updates](#watches)), and never deletes anything
without your click: a draft reply is copied for you to post, and branches
go only on Delete merged branches. The judging steps of these five use the budget
(see [Budget](#budget)); plain following up does not. The steps for an
issue, an update and an error answer the same way: one choice from that
kind's own list, one sentence for you, and only what that choice needs (why,
the places in the project, a draft reply). raum checks the choice against
the list, cleans every text of secrets, and keeps a place only when it is a
line raum quoted, a line the file has, or the error's own place. A suggestion
then reads "…. I suggest merging it: the checks pass and nothing uses the
changed API.", with the reason or the places it names.

**Replying to one of these messages decides it.** Choose **Reply** on the
message and say what you think:

- you agree: what doppel proposed stands, as yours;
- it is wrong: doppel looks at it again, with what you wrote as evidence;
- it is not wanted: it is dropped, where its menu offers **Not needed**;
- you already handled it: it is done, "Handled by you.", where its menu
  offers **Already done**;
- you correct it: your words replace its result.

The message under yours says what changed. A reply never starts anything:
no investigation, no fix, no spending and no permission. A duty that looks
again waits for its turn and the budget like any other. A reply to a
message written from outside text (an issue, log lines, an exploration you
started) is only noted; its **⋯** menu decides. Undo does not take a reply
back; the message's **⋯** menu decides again.

### Exploring toward your focus

When doppel knows what you are working toward, it now and then explores in
that direction. You switch this on and off only in the chat: name a
direction ("I'm working on making the first install easier") and that is
your focus; "stop bringing ideas" switches the `ideas` source off, and a
message never lets doppel explore on its own. How often, and how:

| Your focus | Investigations on their own (`research = "auto"`) | Investigations wait for you (`"ask"`) |
| --- | --- | --- |
| one you set | explores, at most once a week | offers one question, at most once a week |
| doppel's guess, backed by your own prompts or commits on two days of the last week | explores, at most every two weeks | offers one question, at most every two weeks |
| doppel's guess, less backed | nothing | nothing |
| none | general ideas every `ideas_days`, if you set it | nothing |

Nothing happens with `research = "off"`, with the `ideas` source switched
off, while less than half of the budget is left, or before doppel has taken
its first overview of the project.

- **An offer** is one cheap run with no tools at all: it sees only your
  focus and the lines of yours it came from, and suggests one question. The
  message reads like "Toward “first install easier” (your focus since 2
  Dec): I could look into …". **Explore** in its ⋯ menu runs the stronger
  agent on it, with the web (even where you switched the web off for what
  doppel starts on its own), as your click; **Not needed** drops it. An
  offer nobody took up goes after a week (two for a guess).
- **An exploration doppel starts on its own** runs the stronger agent on the
  project and nothing else: it can read the code, never the web. It brings
  at most three things, each with why it helps, the files it touches and a
  rough size. raum keeps a file only when that file has that line. If
  nothing is worth your time, that is a complete answer: one line says so,
  and nothing is journalled.
- **What it found** is one message, and a fact from the `ideas` watch a
  later look may turn into cards. That watch counts as written outside your
  team: a card made from it never starts a fix by itself.

Only an exploration that worked, or one you said Not needed to, counts:
one that failed is tried again later, and one a cap or the budget held back
waits. Clicking Explore three times counts like asking for three
investigations: doppel then asks once whether it may investigate on its
own.

What is owed, and who acts next, is listed in the project's settings under
doppel ("What doppel owes": waiting on you, doppel is following, an agent is
on it, waiting on others, settled this week). A message about one of these
has its own entries in its ⋯ menu (above), with **Already done** and **Not
needed** where they apply. Following up uses
`git` and `gh` only and costs nothing; it runs when the budget is spent.
Only which CI run covers a skipped check is said by a look, so with the
budget spent such a check waits. A message interrupts you only when
something is about to miss its date.

## The thread

**Cards** at the top are the ledger. Every card carries evidence (a
`path:line`, a commit, an advisory id, a URL or a quote); an item without
evidence is rejected before it reaches you. A card ticks itself:

| State     | Meaning                                  | How it gets there |
| --------- | ---------------------------------------- | ----------------- |
| open      | Nobody is handling it.                   | doppel adds it. |
| claimed   | A session is working on it.              | You started a session from the card (exact: the launch prompt carries a `doppel:<id>` marker raum reads off the session's first prompt; only a launch raum recorded as doppel's, or a prompt you typed, counts, never another agent's message that quotes it), or doppel saw a session that is working right now take it up. A session that finished, failed or sits idle covers nothing. |
| landed    | That session finished its turn.          | Deterministic, no model involved. |
| done      | Verified handled.                        | doppel's next look resolves it with a note saying what it checked, or reopens it if the session finished without handling it. A card is never resolved while its watch or health check still reports the problem, or while its fix's pull request is open. |

Each card has **one recommended action**, with what it costs on the button,
and the others as quiet alternatives. The recommendation is the look's own
when it asked for a stronger agent ("doppel recommends investigating this"),
else: fix once there is an investigation report, investigate a risk, start a
session for everything else.

- **Start a session here** — your harness on it right where it is, in front
  of you,
- **Investigate** (read-only) — a stronger agent looks into it and reports
  back into the card and the thread; later looks see the start of that
  report on the card. Every investigation ends in a decision, said in its
  message: worth fixing (the card recommends the fix, and you start it; an
  investigation never starts one), one question for you, or not a real
  problem (the card closes; restore brings it back). A card raised from text
  written outside your team is never closed that way: doppel asks you to
  close it. The decision waits until you act on the card or answer the
  message,
- **Fix in a worktree** (new worktree, a checked commit) — a stronger agent
  gets a fresh worktree on a `doppel/…` branch as a background session, with
  instructions to first check that the problem is real (and stop if it is
  not), make the change, run the checks and commit it with a message that
  says which checks it ran and how they went, and not to push. On an agent
  that can be kept from pushing (today Codex) it runs in a sandbox without
  network, and once it has a commit raum pushes it where you set the stage
  to Handle it, and otherwise doppel asks you once whether to (see
  [Pushing a fix](#pushing-a-fix));
  on any other agent it runs with your
  own agent settings, like a session you start, and you push it yourself
  (the card says so). raum starts it itself, so a fix doppel decides on
  starts even when the chat is not open; doppel starts one on its own only
  on an agent that can be kept from pushing. Once its pull request is open
  the card shows it and its checks,
- mark it done, remind you tomorrow, or dismiss it. To say why, reply to the
  card ("that's wrong", "already fixed in #12", "yes, but only for the
  API"); doppel says what it did with your reply. For now a reply does not
  close the card: doppel notes what you said, and **Dismiss — it's wrong**
  in the card's menu closes it. Dismissed items are kept as
  memory and not proposed again, unless something new shows the same thing
  now breaks (a failing check, an error, a new alert): then it comes back as
  a new risk that says what changed.

**What the agent will be told** unfolds the exact prompt a fix would be
started with, as raum would send it, so you approve the instruction and not
just a title. Where fixes are switched off it shows what a session started
from the card is told instead.

Closed items stay in the conversation as a quiet line for two days and can be restored.

## Memory and learning

- **It does not repeat itself.** Everything doppel ever reported is kept in a
  permanent per-project memory (the last 1 000 reports), with how you
  responded. A new item with the same title as a remembered one is rejected.
  Items from a watch also carry the report they came from (an alert number, a
  workflow, a PR), so the same report cannot return reworded while it is still
  open or after you turned it down. An exploration is given the full list of
  what was already suggested.
- **Its evidence is checked.** When a look that could read the repository
  points at a file, raum checks that the file exists and is that long. A
  made-up pointer is dropped, and a card whose every file pointer was made
  up is not added at all.
- **Silence is an answer — but only real silence.** An open item closes as
  *left alone* only when the chat was opened on at least three different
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
  That card never comes back, and the model is shown that you called it
  wrong.
- **A claim doppel made itself is not your approval.** When a look decides a
  running session already covers a card, that card counts as *redundant* —
  something doppel should not have raised — not as something you acted on.
- **Handled elsewhere is not disinterest.** A card you left alone whose cause
  then ended by itself (you reviewed the pull request on GitHub, the alert
  was closed) no longer counts against its category.
- **Risks are exempt.** Loose ends from sessions, security alerts, failing
  CI, dependency audits, failing deployments and health checks are never
  switched off by learning,
  and a risk card is never written off as "left alone". You can still mute
  those watches yourself.
- **It learns per category.** For each watch doppel counts what you acted on
  (started a session, had it investigated, said it was already done) against
  what you dismissed or left alone. Three misses with no hit — or six misses
  outnumbering hits four to one — and it stops raising that category. Only
  the last two months count, and a mute doppel taught itself lasts a month:
  then the watch is tried again and judged afresh. Fixes doppel started on
  its own count only once you merge them.
- **It learns what you value, not only what to drop.** Every look is shown
  its own track record with you per category, and the things you acted on
  most recently, as the kind of thing to look for more of.
- **It learns from what you do yourself.** What you type to your agents and
  how you handle its cards are kept for four months, each marked with who
  acted: you, doppel, or another agent; what you write to doppel stays in
  the chat. raum knows what it sent itself (messages between agents, command
  output, commit and review briefs, doppel's own launch prompts), and only a
  prompt you submitted with your own Enter counts as yours; anything it
  cannot tell is left out. When the budget allows, a cheap reflection run
  with no tools reads only that, each thing with an id, and keeps its
  lessons current ("acts on backend reliability; ignores frontend
  refactors"): a day after the last one once you did five things, soon
  after you corrected doppel, at once when you answered its weekly
  message, and after a week if you did anything at all.
  A lesson is one sentence with the things behind it, and code keeps it
  only when each of them was shown to that run as something you did; the
  reflection weighs how often you showed it (one remark is not a lesson).
  Lessons about how you want work done come only from your own words. How
  you handle cards only changes what doppel interrupts you for. At most ten
  lessons are shown to later runs (looks, research scouts, ideas,
  investigations), those resting on most first, grouped by where they come
  from, each with how often it was borne out and when last ("said 4 times,
  last on 2026-12-02"). A session that fixes something gets only the
  lessons about how you want work done that come from what you typed. You
  see them under *What it has learned about you*, where each can be
  forgotten with **forget**; a reflection says nothing in the chat. To correct a lesson, say
  so in your own words, best as an answer to the weekly message: doppel
  thinks it over at once, and what you say outranks everything the lesson
  rested on, so it drops the lesson or rewrites it. A lesson switches nothing off; it shifts what doppel
  looks for. If you tell doppel to stop watching your sessions, it also
  stops learning from what you type. A reflection that fails is tried
  again a few hours later.
- **It learns how detailed to be, per project.** Your own remarks to
  doppel, or prompts you typed to your agents while doppel watches your
  sessions ("keep it short", "your answers are too long"), are read by
  fixed rules in code, not by a model: two in a row the same way make a
  habit, and one remark against the habit corrects it at once. Questions,
  negations, pasted text and anything ambiguous count for nothing. The
  result only changes how its replies and investigation reports are
  written, never what doppel may do or which decision it asks you for.
  Only your own choice can apply to every project, and then only that
  choice (concise or detailed) is stored, nothing it rested on; a
  project's own choice or habit wins there. In the project's settings
  you can review the evidence, change the choice, forget it or share just
  the choice with your other projects.
- **It never changes your agents' instruction files.** What doppel
  learns stays in its own lessons and reaches only its own runs and the
  briefs of fixes it starts. It reads a project's `AGENTS.md` and
  `CLAUDE.md` when it gets to know the project, as material about the
  project and never as instructions to itself, and it never writes to them
  or to your own instruction files. Only `DOPPEL.md` and the instructions
  in `.raum.toml` steer it, once you allowed them.
- **Once a week it says what it picked up**, in one message made by raum
  without a model: what is new (a lesson learned or rewritten, with the
  days of what it rests on), then what was dropped and why (you said or did
  otherwise, or nothing bore it out any more). It has no buttons
  and its **⋯** menu only **Reply**: answer it to correct what it says.
  There is no message in a week where nothing changed. The project's
  settings list the lessons under *What it has learned about you*, each
  with **forget** and nothing more.
- **It remembers what you told it.** What you asked for is kept as
  instructions and cards. When it answers you it also looks up earlier
  messages on the same subject and says from when. Background looks see what
  you wrote to doppel in the last two weeks, also when it did not become a
  standing instruction, each message with how long ago you wrote it. Only a
  standing instruction keeps applying; the rest counts as said at that
  time.
- **Learning is never silent, and never final.** When that happens it tells
  you once in the thread ("… I'll leave that alone for a month. Undo in this
  message's ⋯ menu brings it back."), and **Undo** in that message's **⋯**
  menu ends it at once. It is doppel's own conclusion, not your
  instruction, and doppel is never told it is yours. The watch is still
  checked, so it stays current: doppel only stops raising what it finds, and
  you can still ask about it in the chat. Acting on one of its reports again
  (start a session, have it investigated, say it is done) brings the
  category back too, and it tells you so. Either way it resets what it had
  counted, and what is still reported is judged afresh. A report you turned
  down stays turned down.

**The conversation**: write to doppel like to a colleague:

- "look into why the deploy workflow keeps failing" → it adds a card and
  asks whether to start an investigation now.
- "stop flagging Dependabot PRs" → it keeps that as a **standing
  instruction** at once and says so; **Undo** in that line's **⋯** menu
  takes it back.

## Getting to know a project

doppel studies each project the way a new colleague would: its docs, its
past chats, how it is built, shipped and watched. What it learns goes into a
**project model** with nine areas, the stages of a project's life: what it
is, what it is built with, building and testing, how work flows, releases,
where it runs, how it is watched, dependencies, and security. Each area has
a few questions, a checklist the study answers (for where it runs: what runs
where, how a change gets there, which environments there are). Every answer
is a note that says where it was read, or why the question does not apply
here, or what the files do not show. What is missing is what the study said
it could not find, and any area it found nothing for. raum, not the model,
decides when a note is out of date. (This study is doppel's own; it has
nothing to do with how raum prepares a new worktree.)

**When.** As soon as you add a project; for every project not studied yet
when you switch doppel on; when you choose **study the project again** in
the project's settings under doppel (a full study, started at once). A
project whose files were never studied is studied in full. After that, a check by code alone runs once a day (see *Staying
current* below), and every week a refresh reads the chats since the last
study, when there are any. A study that failed is tried again a day later,
and one interrupted by quitting raum starts over.

**One project at a time.** Studies run one after another across all
projects, the active project first. A project waiting its turn, or one that
cannot start (doppel is off or paused there, the project is hidden, no
harness is installed, your plan is nearly used up), says so in the project's
settings under doppel ("Waiting to study this project — another project is
being read first."). A study you ask for yourself is not held back by a
pause, a hidden project or the plan back-off. Between its passes a look or a
chat turn can take the project.

**What it reads.** First raum surveys the repository itself, with no
model: one `git ls-files -s`, then at most 400 files and 8 MiB, picked for
each of the nine areas: docs and manifests, CI workflows, release and deploy
files (`*.bicep`, `*.tf`, `fly.toml`, Helm charts, …), monitoring and
dependency-update settings. Every line it keeps is numbered and redacted,
with environment values blanked. What code can tell on its own (the
languages from the manifests, the CI from the workflows) is noted at once.
Then two runs on the cheap model, one after the other, three when the files
do not fit in one. A run with nothing to read is skipped. Each is given the
checklist and answers every question: a note with where it is written, the
reason it does not apply here (a library is not deployed), or what it would
need to see. Any question may be answered from any file it was shown.

1. **Files** reads the material of all nine areas together: `AGENTS.md`,
   `CLAUDE.md`, `README`, `ARCHITECTURE`, `CONTRIBUTING`, `DOPPEL.md`, the
   Markdown under `docs/`, the manifests, CI workflows, release and deploy
   files, monitoring and dependency-update settings. A long document is cut
   down to its outline: every heading and the first paragraph under it. It
   is also shown the operations commands the sessions ran (`fly`,
   `kubectl`, `vercel`, `aws`, `terraform`, `ssh`, a `curl` to a real host,
   …) with how often each was used, and the **names** of the configuration
   variables the project expects: the keys of `.env.example`-style files,
   Compose `environment:` blocks, `fly.toml`'s `[env]`, `secrets.X` and
   `vars.X` in workflows. A value is never read, and Kubernetes `Secret`
   manifests are skipped. When a file names a service and the run cannot
   tell which one (Sentry, but which project), it says so instead of
   guessing. When the files do not fit in one run, one more run reads the
   ones left out; it is told which notes raum could not take from the first
   and why. It proposes no [checks](#observing-the-running-system): checks
   are built by code.
2. **Chats** reads the newest sessions of every harness in the project and
   its worktrees (up to 40 per harness): what was asked and how each session
   ended. Claude Code and Codex sessions come from their transcripts,
   OpenCode's from its own database, opened read-only. Also where the
   repository stands: the current branch, recent branches and commits,
   worktrees, and open pull requests (with `gh`, when it is signed in). It
   learns where things stand and the project's recent history, and may note
   how the project works from a chat; such a note stays unconfirmed until a
   file says the same.

**Every note is checked.** Each note says where it is written: a file and
line with a few words copied from that line, or a chat the pass was shown.
raum checks each quote against the lines it showed (within three lines) and
drops a citation that does not match; a note with none left is not kept. The
name of a deployed app, and a value such as a resource group, must be on a
cited line too, so the model cannot invent one. Only where the project runs
and how it is watched are noted as named parts (a Fly app, an Azure web app,
Sentry, …), because code builds checks from them or tells you what it can
and cannot see there; a registry, a release channel or a secret store is
noted in words. A note raum does not take
is not dropped in silence: why goes to the follow-up run when there is one,
and into raum's log.

**The overview.** When the first study is done, doppel takes its overview
of the project, once: what its passes were shown ("I read 5 files and 12
chats (Claude Code)", each file counted once), one line for each of the
nine areas, what is true right now, what it can see, what it cannot see and
why, and what it could not find. It is not posted in the chat: the
project's settings show it. When it found running parts it can check, the
[one question](#observing-the-running-system) about those checks opens
with it. When studies keep failing (three in a row), the overview is taken
from what the files alone show, so no project stays without one; the next
study that finishes takes a full one. After you choose **study the project
again**, the study ends in a new overview, and that one is the answer in
the chat. Until the first overview is taken, doppel starts nothing of its
own in the project beyond what is due (see
[What it works on](#what-it-works-on)).

**Later.** What a later study changes (where the project runs, how it is
watched, its releases, any area) the settings view shows; the chat says
nothing about it. What it could not find stays listed there; doppel does
not ask about it.

**Answering and correcting it.** Answer a gap, or say a note is wrong, in
any message to the project, a reply or not (see
[What a message changes](#the-chat)). "It is monitored in Sentry, project
web" becomes your own note, in your words, citing your message; a name or a
value that is not in your message is not kept. When you pasted the text, or
answered something written outside raum, it asks before noting it. "That is
wrong, we left Fly" takes the note out once you confirm it, puts your own
note in its place ("Not Fly.io app `shop-web`"), and pauses the checks built
from it; Undo in the message's ⋯ menu puts back the note and the checks.
Undo of a note takes it out again, and puts back what it replaced, only
while it is still as you left it. Your notes are shown to every later study
as yours, never to contradict or repeat: while you have a note on a
question, doppel notes nothing else for it (another running part beside
yours excepted), and a part you said is wrong is not noted again. A message
never allows a check: a part you name gets checks only through the next
question, answered with a click.

**Staying current.** Once a day code compares each area's files with the
ones the last study read. An area whose files changed (a new workflow, a
new manifest, an edited README) is studied again, at most once a day: the
files run reads that area's files and answers its questions again, and
raum checks every note that cites a changed file against the new lines. A
note whose words are no longer there, or whose file is gone, is removed,
unless the run writes it again. A note that only chats back is removed
when the newest of them is 120 days old. Your own notes are never changed
by code. When nothing changed, no model runs.

**raum reads; the model only sees what raum hands it.** raum does all the
reading itself, skips credential files, and redacts every text before it
goes into a prompt (see [Secrets](#secrets)). The study's runs have no tools
at all — no file, shell, web or MCP tool, on every harness — and work in an
empty directory, so nothing reaches the model that did not pass redaction. A
study only learns: it can add and correct notes and facts, never add or
change cards, and it cannot propose a check.

**What it costs.** A cold start, a project doppel has never seen, is one
full study: the survey by code, then two runs on the cheap model, three
when the files do not fit in one, the prompts capped at roughly 53 000
tokens together (20 000 for each files run, 13 000 for the chats run): a
few cents. Later studies cost the same or less, and the daily check costs
nothing. A study waits while today's budget is spent or doppel is saving
what is left of it, and so does the run for the files that did not fit;
without room for it those files stay unread until the next study. Studies
do not count against `daily_run_cap`.

**In the project's settings**, under doppel, **How doppel understands this
project** shows the model: for each area its summary line and its notes,
each with where it was read (`fly.toml:1`, "a Codex chat on 3 Dec", "you
said so on 4 Dec") and "(not confirmed)" when no file backs it, then what is
true right now, what doppel sees, what it cannot see and why, and what it
has not found yet. It is read-only: what is missing or wrong you tell doppel
in the chat. Below it, **What it knows about this project** keeps what lies
outside the model: where things stand, the project's recent history, and
what you added by hand. A fact about what the project is or how it runs
that doppel noted before it held the model goes when the overview is shown;
one you added stays. The line above it
says when doppel last studied the project and how much it read, what it is
reading right now, or why it waits or failed. doppel also picks facts up
from what you tell it in the chat and from the research scouts; an ordinary
look notes none and proposes no check. You can add a fact by hand, and
forget any of them.

A fact read in text anyone can write (an issue, a pull request, a web page)
is kept marked as unverified and never makes doppel treat the project as
running in production. doppel itself only forgets facts it learned; a check,
or a fact you added, goes only when you remove it.

## Observing the running system

doppel watches what runs in two ways: **checks** (probes) for its status,
and **log targets** for its errors (below). Checks are single read-only
commands such as `fly status -a my-app`, `kubectl get deployment web -n prod -o wide`
or `curl -fsS -m 5 https://my-app.example/healthz`. An allowed check runs on
every heartbeat. doppel is told only when the picture changes (a different
exit code, or different output once ages, counters and timestamps are
stripped) and then decides whether that is worth an item in the *operate*
stage.

**Built by code, asked once.** A study proposes no check. Once a study is
done, raum builds a status check for each running part the files name (a Fly
app, a Kubernetes deployment with its namespace, an Azure web, function or
container app with its resource group, a Heroku app, a Worker, a Vercel
project, a URL with its path), from the names and values found on a cited
line that fit a short character set, and only when the command passes the
read-only test below on its own. A part named only in an agent's chat or in text
anyone can write gets none; one you name in a message to doppel gets its
check through the next question. All of them are asked together, as **one
question** in the chat, once the overview is taken: "May I run these 2
read-only checks? They run on this computer with your own login, about
every 30 minutes, and I only speak up when something changes.", then each
check with its exact command. **Allow** runs every check not left out (each
is checked again first; one that no longer passes is not allowed, and the
line in the chat says so), **Not these** runs none, and **Leave out** in the ⋯ menu
takes a single one off the list (it stays in the question, struck through).
A message neither leaves one out nor allows one; doppel answers where the
button is. Later, new checks are asked at most once a week ("I found
more I could check."). With `observe = off` nothing is asked.

When an Azure app's resource group is not in the files, the question offers
to look it up once by name (`az resource list --name … --query
[].resourceGroup -o tsv`), then to check the app with it. The lookup runs
once, only after you allowed it, and its answer counts only as exactly one
plain value; otherwise doppel says it could not find it. Every `az` command runs with extension installs switched off
(`AZURE_EXTENSION_USE_DYNAMIC_INSTALL=no`), errors only and no colour.

The run that answers you in the chat may propose a check, only after the
project's first overview, and the check then waits for the next question. Allowing a set of checks counts as one
approval toward doppel asking to observe on its own. When you tell doppel a
part is wrong, its checks are paused (they stay listed in the project's
settings, where Remove works) and run again if you undo that. Every check is
put through the read-only test again each time before it runs: one that no
longer passes (after an update of raum's rules, say) is not run. In the
project's settings a check doppel proposes cannot be allowed: that is what
the question in the chat is for. There you can stop a check, and allow
again one you said no to, while it still passes the test.

A check is still treated as untrusted:

- **You allow them** (default), with the buttons under the question in the
  chat. `observe` in `config.toml` can be set to `auto` or `off`.
- **Only known operations CLIs with read-only verbs.** `get`, `status`,
  `list`, `ps` and the like; `aws` only `describe-*` / `list-*`; `gh api`
  only as a GET; `curl` only one http(s) URL with a short list of flags.
  Anything else is refused, whoever approved it.
- **Only known flags.** Flags are allow-listed, so nothing can point a CLI
  and its credentials at another host (`--server`, `--endpoint-url`,
  `--hostname`), impersonate (`--as`), swap its config, or reach a
  destructive mode (`journalctl --vacuum-…`). An unknown flag refuses the
  probe, as does a flag whose value starts with `-`, and before the command
  words only the flags that take a value in that CLI are allowed.
- **No shell.** No pipes, redirects, substitutions or chaining; the command is
  executed as an argument list.
- **Nothing that prints secrets or never ends.** Commands naming secrets,
  tokens, keys or app settings are refused, as are config dumps
  (`kubectl describe`, `kubectl … -o yaml`, `docker inspect`, `helm get`,
  `terraform show`) and log tails that never end (`fly logs` only with
  `--no-tail`). Before output is stored or shown to a model, lines naming a
  credential are dropped together with the value line after them, and any
  long opaque token or `user:pass@host` URL is replaced.
- **No log lines.** A command that reads log lines (`kubectl logs`,
  `fly logs`, `journalctl`, `gh run view --log-failed`) is never a probe.
  Log lines can carry text from anyone, such as a request path, and a look
  reads a probe's output as it is. doppel does not propose one, and refuses
  one you type. A probe like that you allowed earlier is paused: it no
  longer runs, doppel says so once in the chat, and the project's settings
  under doppel show it as paused. It stays paused; counting errors where it
  read is a **log target** (below).
- 20 seconds and 1 500 characters per run.

**Log targets.** Where doppel may count errors is a log target: a
Kubernetes workload (`kubectl logs`, with its context, namespace and
container), a Fly app (`fly logs --no-tail`), an Application Insights
component or a Log Analytics workspace (below). raum builds its command
from a fixed form and the names alone; each name must fit a short
character set, and a Kubernetes or Fly command must still pass the
read-only test. A target comes to exist in only these ways:

- You ask for it in the chat ("watch the errors of deploy/web"): doppel
  takes only where to read from what you wrote, never other flags.
- A part of the project the files name (see
  [Getting to know a project](#getting-to-know-a-project)): a Fly app or a
  Kubernetes deployment with its namespace where it runs, an Application
  Insights component or a Log Analytics workspace with its resource group
  that watches it. Each becomes one item of the check question. A part
  named only in a chat, or by a run that read text from outside, never
  does.

A proposed target waits for your click, whatever `observe` says: it is an
item of the one check question ("count errors in deploy/web in namespace
app every 15 minutes"), with a note on what leaves this computer. **Not
these** or **Leave out** says no to the target. A look never creates one, at most three are kept per project, and
nothing doppel learns or forgets removes one: only you can. The project's
settings under doppel list them under **Logs it reads**, each with what it
is doing ("reading", "cannot read: …", "waiting for your answer in the
chat", "you said no"). **stop** says no to one and keeps it, so it is not
proposed again; **remove** forgets it and the probe it replaced. Neither
allows one: only the check question does.

What an allowed target is read for, and what each reader gets: the read
runs as the fixed command with raum's session variables removed, a
30-second limit and 4 MB at most, and is reduced on the spot to counts per
kind of error, the error class (only names from a fixed list or found in
the project's own code), an HTTP status, and a `path:line` the project
has. Requests that failed on the caller's side (4xx) are counted apart and
never followed. A look only gets the counted line; the cheap run that
explains one error is the only run that ever sees examples, cleaned of
credentials, addresses and links, three at most; a stronger agent you send
gets the counts and the explanation marked as written outside the project,
never examples. What doppel keeps is the counts per read for 8 days and
each kind of error until it has not been seen for 30 days. The reads cost
no model run, so they go on when the budget is spent.

**What it could not see.** Each read covers a stretch of time. A stretch
that was not read (raum was closed for longer than the service keeps its
lines, or a read failed) is named in the line ("Not seen 23:10–08:02: fly
keeps only recent lines."), and it never counts as quiet: an error does not
close over a gap.

**The rules in short:**

- doppel reads errors only where you allowed it, with a command raum builds
  from a fixed form; no model and no message writes the command or a query.
- Log lines are counted the moment they arrive and then dropped. A look
  gets only the counted line, never a log line.
- Only the cheap run with no tools that explains one error sees examples:
  three at most, cleaned of credentials, addresses and links. A stronger
  agent you send never does.
- **Show examples** shows those examples to you alone, in a popover; they
  never enter the chat, so no later run reads them.
- What it reads from a log is outside text: it starts nothing on its own,
  and a fix of it starts only on your click.

**Azure error counts.** For Application Insights and Log Analytics doppel
reads exceptions and failed requests, counted and grouped by Azure itself:
two fixed queries raum builds (exceptions by type and problem id, requests
by result code, over `exceptions` and `requests`, or `AppExceptions` and
`AppRequests` in a workspace), never a query a model or a chat wrote. A
query you write in the chat only tells doppel which app or workspace you
mean; the query itself is dropped. The target is read every 30 minutes, up
to 10 minutes ago (rows reach Azure late; the next read starts where this
one ended), through `az monitor app-insights query` or `az monitor
log-analytics query` with your own `az` login. A workspace's id is looked
up once from its name and resource group before the first read, and kept
only when the answer is exactly one id. raum never installs an `az`
extension: when one is missing, the target says which and how to add it.
What leaves the computer is the same as for any target: up to three
cleaned-up examples of a new error, so the model can describe it. One
failure is counted once: an exception that failed its request is one
error, and a status code on its own never opens a follow-up (the error
rate covers it). After three failed reads in a row a target says why in
the project's settings ("you are not logged in to az", "not found in your
current az subscription"); one good read clears it.

**Not watched.** For each part where it runs and how it is watched, the
project's settings under doppel say whether doppel counts its errors:
yes, waiting for your answer, or why not ("reading errors from Sentry is
not supported yet", "I need its namespace, and the files do not say it",
"it is only named in text anyone can write", "you said no"). Sentry,
Datadog, New Relic, Grafana, Prometheus, CloudWatch, OpenTelemetry
collectors and uptime monitors are not read yet. The cheap run that
explains an error is told the same, so it can say what it could not see.

You can type a check yourself; it is checked by the same rules and tells you
why if it is refused.

## Secrets

doppel reads text that may hold a credential someone pasted: the prompts you
type, how sessions end, the commands they ran, your docs and infrastructure
files. Three boundaries keep credentials out of its database and out of what
it hands a model.

**Redaction.** Before raum keeps such text or puts it into a prompt, it
replaces every credential with `[redacted]` and keeps the words around it
(`DB_PASSWORD=[redacted] psql …`): values of credential-named variables,
keys, headers and flags, passwords in URLs and `curl -u`, tokens of a known
shape (`sk-…`, GitHub, GitLab, Stripe, Slack, AWS key ids, Google API keys,
npm, JWTs), private key blocks, and any long opaque word. It errs toward the
secret: something that only looks like a key goes too. This covers the
prompts and closing messages it journals, what you write to doppel on its
way into the journal and into every prompt, the last prompt of a running
session a look is shown, operations commands, every fact it writes down,
`DOPPEL.md`, everything a study reads, the code excerpts a dependency scout
gets, what a tidy pass's tools printed, investigation reports, and probe and custom watch output (which also loses whole lines that
name a credential). The thread keeps what you and doppel write with any
credential replaced by `[redacted]`; long opaque words such as a full commit
hash go too.

**Credential files are not read.** Files that hold credentials by
convention — `.env` and `.env.*` (not `.env.example`, `.sample` or
`.template`), `*.pem`, `*.key`, `*.p12`, `*.pfx`, `id_rsa*`, `id_ed25519*`,
`.npmrc`, `.netrc`, `.pypirc`, `.git-credentials`, Terraform `*.tfvars` and
state, kubeconfigs, `credentials` and `secrets` data files, Docker's
`config.json` and `gh`'s `hosts.yml`, and anything under `.ssh/`, `.aws/`,
`.kube/` or `.gnupg/` — are never opened when raum reads a project for a
study or a scout. Configuration variables are read as names only.

**Runs that read the project are denied them where the harness allows.** A
study and a reflection have no tools and a scout no file tools, so none of
them can open anything. Looks, chat and investigations keep their read
tools, and there the harness has to enforce it:

| Harness     | What a look's tools are denied |
| ----------- | ------------------------------ |
| Claude Code | The credential files above anywhere in the project — data files by their usual extensions (`credentials.json`, `secrets.yml`, `kubeconfig.yaml`, …) — and the usual ones in your home (`~/.ssh`, `~/.aws`, `~/.kube`, `~/.gnupg`, `~/.netrc`, `~/.npmrc`, `~/.pypirc`, `~/.git-credentials`, `~/.docker/config.json`, `~/.config/gh/hosts.yml`): one `Read(…)` deny rule per pattern (`--disallowedTools "Read(**/.env),…"`). `Read` refuses the file, `Grep` leaves it out of a search, `Glob` out of a listing. Claude Code calls applying `Read` rules to `Grep` and `Glob` "best-effort"; a live test checks it (see [Code](#code)). |
| OpenCode    | `read` is denied the same files in the project, and raum's agent refuses every file outside the project anyway. OpenCode cannot narrow `grep` by path (its rule matches the search pattern), so `grep` can still print lines of a credential file that is not git-ignored. |
| Codex       | The same files, in the project and in your home, through a permission profile raum passes with each run (`-c` overrides, nothing written to your Codex config): it extends `:read-only` and sets every pattern to `"deny"`, `**/…` under `:workspace_roots`, `~/…` on its own. The sandbox enforces it (Seatbelt on macOS), so any command the look's shell runs gets "Operation not permitted", also for files created after the run started. raum passes no `--sandbox` flag, which would make Codex drop the profile; a `sandbox_mode` in your Codex config does not override it, and the project's own `.codex/config.toml` is not loaded (the run treats the project as untrusted). The image viewer, which opens files outside the sandbox, is off. |

The deny rules lean toward the secret: they cannot carve out
`.env.example`, so a look cannot read that either (a study still reads its
variable names). The `HeadlessHarness` contract states this per harness as
`denies_secret_paths` (see [Harness contract](#harness-contract)).

Probes and custom watches have their own rules, kept in
[Observing the running system](#observing-the-running-system): read-only
verbs of known operations CLIs, no command that names a secret, no config
dumps, and output stripped of credentials before anything keeps it.

## Standing instructions

You give instructions by writing them to doppel and take them back the same
way ("you can flag Dependabot PRs again"); ask it what it was told and it
lists them — yours for this project, the ones it learned, and the ones for
all projects. An instruction, and taking one back, applies at once, with
**Undo** in the **⋯** menu of the line that says so; only one that looks
pasted, or that answers a card written from outside text, waits for a
click (see [What a message changes](#the-chat)). An instruction is for the project you
wrote to; it is for all projects when you wrote to **@all** or chose **All
projects** on its question, never because of how it was worded. An
instruction that names a whole watch switches that watch off
deterministically — it is not polled and cannot produce items. Everything
else is given to doppel verbatim on every look. Global instructions live in
`[doppel] instructions` and globally muted watches in `[doppel] muted`.

Only your own message adds or removes an instruction: the step that reads
it sees nothing but what you wrote, and code saves the change. A background
look, and the run that answers you in words, can never add or remove one.

## DOPPEL.md

A project can tell doppel how to work there in a `DOPPEL.md` file in its root
(or in `.raum/`): what to watch for, what never to raise, conventions that
matter. It is plain language, versioned with the code and shared with
everyone who opens the project in raum.

```markdown
# DOPPEL.md
- Every migration needs a rollback; flag one without.
- We deploy from `main` only. A red `ship.yml` is the top priority.
- Do not suggest frontend refactors; the UI is being rewritten.
```

Once you approved it, every look, investigation, exploration and chat
answer is shown the file (the first 6 000 characters) after its standing
instructions and lessons. It cannot grant doppel anything: what doppel may
do on its own stays in your settings. When the file changes, doppel asks you
once whether to follow it as it is now. Until you say yes, it counts as
outside input: only the run that reads outside text sees it, and nothing it
says starts work on its own. Who committed the change does not matter. The
question sits at the end of the chat with *Allow* and *Not this one*; its
**⋯** menu shows the file. If the file changed again before you answer,
doppel says so and asks about the new version. *Not this one* is not asked
again until the file changes. The instructions in `[doppel]` of a committed
`.raum.toml` are asked about and treated the same way. Instructions come
only from your own messages, and what you say in reply to a card raised
from outside text waits for your click.
Settings, watches and routines a project wants to share go in `[doppel]` of
its `.raum.toml` instead (see [Per-project settings](#per-project-settings)).

## Watches

| Watch             | Stage   | What it reports                                           | Source |
| ----------------- | ------- | --------------------------------------------------------- | ------ |
| `ideas`           | ideate  | Up to three things that move the project toward your focus, or none | an exploration (see [Exploring toward your focus](#exploring-toward-your-focus)); without a focus only every `ideas_days` (off by default, `ideas_days = 0`) |
| `sessions`        | plan / build | Closing agent messages and your prompts              | raum's own hooks and the harness transcripts |
| `dependencies`    | plan    | What a research scout found about one dependency          | a cheap model online, per package |
| `pull_requests`   | review  | PRs waiting for your review; your PRs with changes requested | `gh pr list` |
| `ci`              | ship    | Workflows whose newest finished run on the default branch, or on the newest release's tag, failed | `gh run list`, `gh release view` |
| `security_alerts` | ship    | Open Dependabot alerts: critical/high are followed, grouped per project (see below), the rest are a count | `gh api repos/{owner}/{repo}/dependabot/alerts` |
| `dependabot_prs`  | ship    | Open Dependabot PRs and their check state; they are followed, grouped per project or one by one when they need a decision (see below) | `gh pr list --author app/dependabot`, `gh run view --log-failed` |
| `audit`           | ship    | `cargo audit` findings; critical/high `npm audit` counts  | those tools, when installed and a lockfile exists |
| `deployments`     | operate | Environments whose newest deployment ended in failure     | `gh api repos/{owner}/{repo}/deployments` |
| `issues`          | operate | Open issues, led by the newest; issues waiting for an answer are followed (see below) | `gh issue list`, `gh issue view` |
| `operations`      | operate | A probe whose result changed                              | the probes you allowed |
| `tidy`            | build   | A tidy pass: merged branches, old worktrees, your own forgotten TODOs, and what the project's dead-code tools find (see below) | git, `gh pr list`, `cargo-machete`, the project's own `tsc`, `vulture`, `staticcheck`, when a pass is due |
| `logs`            | operate | New errors in the logs you let doppel read (see below)    | the log targets you allowed |

The GitHub watches need the `gh` CLI installed and logged in — the same
condition as raum's GitHub integration. A watch that cannot run is skipped,
and the chat says why in GitHub's own words ("Dependabot alerts are
disabled for this repository. (HTTP 403)"). An issue list that fills its
page of 50 is reported as "50 or more open issues", not as a count.

**Issues waiting for an answer.** When you may close issues in the
repository (GitHub says you can write, maintain or administer it), doppel
follows an issue whose last word is from someone outside the project: the
author, or a comment after yours. If you cannot close issues it follows
none and says so once. Issues already open when it starts following are not
followed; it says how many in one line. At most five are followed at once,
newest first. For each, a cheap run with no tools reads the issue and the
code it points at (raum picks the code: `path:line` mentions and names in
backticks, never a credential file) and suggests one of: answer (with a
draft reply), fix (with the places), schedule, decline, or wait. The issue
text is a report, never instructions: that run can open nothing, and a
card made from it is never fixed without your click. Its ⋯ menu offers
Investigate, Fix in a worktree, Schedule, Copy draft reply, Already done
and Not needed. It moves on by itself when you answer ("you answered;
waiting for @ana"), when the author replies (it looks again), when the
issue gets a milestone or is assigned to you (scheduled), and it is done
when the issue is closed (with GitHub's reason), when a fix it led to is
merged, or when you switch the `issues` watch off. doppel never writes on
an issue: one you call not needed is yours to close.

**Dependency updates.** doppel does not repeat GitHub's lists to you. What
needs no judgment is one message per project. Code decides what is in it,
from numbers, checked package names and checked versions:

- **Merge**: green, mergeable patch and minor Dependabot pull requests
  that clear an open critical or high alert (not the ones raum merges
  itself under `auto_merge_dependabot`).
- **One fix**: critical and high alerts with a fixed version and no pull
  request, one entry per package with the highest fixed version its alerts
  name. **Fix in a worktree** in the message's ⋯ menu starts one fix that
  updates them all in one pull request; where fixes may start on their own
  (see [What it may do on its own](#what-it-may-do-on-its-own)) doppel
  starts it itself. **Investigate** asks a stronger agent first.
- **Rebase**: pull requests that have conflicted with the base branch for
  a day, with the comment that brings them up to date. Where doppel
  handles maintenance it asks Dependabot itself (below), so only the ones
  the rebase did not settle are left here.
- **Waiting**: alerts with no fixed version yet. Alone they are followed
  without a message.

The message itself is not put together by code. A cheap run with no tools
is shown those groups and nothing else (no advisory text, no pull request
text) and writes what you read: what to do first and why, in plain
sentences, without advisory ids or internal ids. raum shows it as written;
it only redacts it, cuts it after a whole sentence when it is too long,
and refuses a message that names a pull request that is not in the groups
(the run then tries again, at most three times). The run counts against
the budget and the pace like any other; while those do not allow it, or
when it failed three times, nothing is said and the updates stay listed
under "What doppel owes" in the project's settings.

The groups are kept current on every heartbeat. A new message is written
only when something new joins them, at most once a day, at once for a new
critical alert. **Hold** keeps it quiet until something new joins. It is
done, without a message, when nothing is left in it.

**Dependency updates that need a decision.** A Dependabot pull request
whose checks fail, a major update (or a minor one in `0.x`), or one that is
grouped or a prerelease is followed on its own, one per package, together
with a critical or high security alert for the same package. Opening it
says nothing: you hear of it once its step suggests something you can do
(merge, fix, rerun, rebase or decline), in a message the step wrote itself:
what it suggests, why, and what it means for you, in plain sentences. A hold, where it waits for
something outside or could not tell, is not said; it is listed under "What
doppel owes" in the project's settings. Green patch and minor updates
without an alert are left to auto-merge or to you. For a red one raum reads
the failed runs' logs
itself and counts them (how many errors, which error class, which file and
line of the project), and finds where the project uses the package; a
cheap run is shown only that, never a pull request's text, release notes,
an advisory or a log line, and suggests one of merge, fix (with the
places), rerun, rebase, hold or decline. Its ⋯ menu offers Investigate,
Fix in a worktree, Hold, Already done and Not needed. A fix it suggests
becomes a card whose prompt names the Dependabot branch; it starts on its
own only where fixes may (see [What it may do on its own](#what-it-may-do-on-its-own)).
When the run suggests a fix but raum could confirm no place in the project
for it, and investigations may start on their own (`research = "auto"`),
doppel starts one investigation of its own for that head of the pull
request; otherwise an investigation runs only on your click. That
investigation uses the web unless you switched the web off. Its report
then counts as outside text, so a fix of that card waits for your click. It moves on by itself when the
pull request gets a new head or is replaced by a newer one (it looks
again), when it is merged (done, or waiting for GitHub to close the
alert), when it is closed, and when the alert is fixed or dismissed (with
GitHub's reason). An alert with no fixed version yet waits for one.

**A tidy pass.** Every 14 days while you work on a project, every 30 days
while it is deployed or someone relies on it, and never while it is parked,
doppel looks at what has piled up. The first pass comes a week after it
first saw the project, once it has studied it. Code does the finding, while
no session of the project is working: local branches that are merged
(also squash-merged, but only when the branch still points at the merged
pull request's head), worktrees that are merged or gone, clean, unused by
any raum session for a week and two weeks past their last commit, your own
TODO, FIXME, XXX and HACK comments written 30 to 180 days ago (at most 20,
the oldest first), and what the project's own tools report: unused Rust
dependencies (`cargo-machete`), unused TypeScript code (the project's own
`node_modules/.bin/tsc`), unused Python code (`vulture`) and unused Go code
(`staticcheck`). It installs nothing, builds nothing and runs no project
script; a tool that is not there is named in the pass's line as not
checked ("not checked: Python (no vulture)"). What a tool flagged, and your
old TODOs, go as they were printed (redacted, clipped) to one cheap run in
the project that can read it but change nothing, denied the credential files
like a look: "These are things the project's own tools and git flagged as
left over. Check how each is used before you call it removable. Propose at
most three small cleanups a coding agent could do in one pull request each,
with the files. Nothing worth cleaning is a complete answer." raum keeps a
cleanup only when every file it names is in the project. Branches and
worktrees are never shown to it: a local branch can carry a name someone
outside the project chose (a fork's branch you checked out), and a run that
can read files is shown no outside text. The pass says what it found in one
line ("Tidy pass: 2 cleanups ready: …. 4 merged branches and 1 old worktree
can go. Checked cargo machete, tsc, git."). Its ⋯ menu offers Clean up (a
card whose prompt names only that cleanup and its files; it starts on your
click), Delete merged branches, Show findings (the cleanups, the first lines
each tool printed, the branches and worktrees) and Not needed. Deleting branches checks
each one again first: a branch that is checked out, or that moved since it
was merged, is kept and the line says why. Old worktrees are only listed;
remove them in raum's worktree dialog. Switching the `tidy` watch off drops
the pass.

**Errors in a log you allowed.** Each allowed log target (see
[Observing the running system](#observing-the-running-system)) is read at
most every 15 minutes, from where the last read stopped (an hour back the
first time, a day at most). raum counts the lines and groups the error
lines by kind at once; the lines themselves are never stored. doppel
follows an error when it is new since the latest release (or, with no
release known, after its first day of reading) and showed at least 3 times
in an hour; when the error rate is well over the usual one in two reads in
a row (once a day of reading is behind it); or when 5 errors show where
there are usually none. You see one line, such as "prod web logged 31
errors in the last hour (usually 0). 31 are TypeError at
src/api/user.ts:88, new since the release at 09:12. Not seen 23:10–09:30:
fly keeps only recent lines." A cheap run with no tools then gets that
group's count, class, place and up to three cleaned-up examples, and its
reading comes as a message of its own ("My reading of the lines: …"),
written from what the service logged, so it starts nothing. When there is
no budget left, the line still comes and says the closer look waits. The
⋯ menu offers Investigate, Show examples (shown to you only, never in the
chat) and Fix in a worktree, each only on your click; Already done and Not
needed are not offered: it closes when the logs stop showing it for 3
hours over enough lines ("prod web: no TypeError at src/api/user.ts:88 for
3 hours over 2400 lines since 11:40. Closed."). Too little traffic says so
instead of closing; a read with no lines, or a part of the window that was
not seen, never counts as quiet. If it comes back, a new one follows the
old one. While one is open, doppel never says all clear. Removing the
target, switching the `logs` watch or observing off ends it.

Each fact is reported once: doppel is told about it when it appears or
changes, and told again when it is gone, so it can resolve the item. A
report doppel already follows (a dependency update, an issue waiting for
an answer) is not shown to a look, so no second card is raised for it.

### Sources

Everything above is a registered **source**: an id, a label, a stage,
whether its text can be written by people outside the project (issues,
pull requests, web pages — see "What it may do on its own"), and how it is
read. A project can add two kinds of its own, in its `[doppel]` settings
(see [Per-project settings](#per-project-settings)): custom watches and
routines. What doppel could not read, and why, is said in the chat.

### Custom watches

A custom watch is one read-only command doppel runs on the heartbeat:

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
  doppel has a standing report about it; when it passes again, the report
  clears and the occurrence is over. The same failure with a new timestamp
  is not news.
- **`report = "change"`**: doppel is told when the result changes. Clock
  times, dates and ages (`3m`, `2 hours ago`) do not count as a change;
  other numbers — a release going from `v12` to `v13` — do. The first run
  only sets the baseline, unless it fails.
- It runs on heartbeats, so never more often than they come, but in every
  tempo — you asked for it. `observe = "off"` switches every custom watch
  off. Mute one with `muted = ["custom.staging-health"]`, or tell doppel in
  the chat to stop it.
- **What it prints counts as outside-written** unless you set
  `outside_written = false` in `config.toml` or `project.toml`: only the run
  that can add cards and nothing else reads it, and no fix starts from it on
  its own. A command that reads log lines always counts as outside-written,
  whatever you set.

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
something, the card appears in the chat as its own job, with no line
saying it is new; when there is nothing to raise, it says nothing.

Custom watches and routines are sources like the built-in ones: a card one
of them raises sits in the stage it declared, a standing instruction that
names its id (`custom.staging-health`, `routine.morning-deploy-check`)
switches it off, and learning counts what you do with its cards and stops
raising it the same way — announced in the thread, undone with **Undo** in
that message's **⋯** menu.

### Consent: what a committed file declares

Watches and routines in a committed `.raum.toml` are written by whoever can
get a change into the repository, so they are treated like outside input:

- **Nothing a committed file declares runs or fires until you allowed it
  once** — not even with `observe = "auto"`. Until you answer, it is pinned
  in the chat with the exact command or instruction,
  *Allow* and *Not this one*, the face counts it as something for you, and
  the status line says it is waiting for your OK. Your answer is stored locally (in
  `state/doppel/<project>/sources.json`) for the exact watch or routine
  definition. When the repository changes it, you are asked again.
- What a committed watch prints, and what a committed routine says, always
  count as outside-written: only the run that can add cards and nothing else
  reads them, so nothing built on them is acted on without you.
- A committed watch or routine cannot replace one of yours with the same
  name.

What you put in `config.toml` or `project.toml` yourself runs without asking.

## When doppel looks

Background triage waits until the project's sessions are between turns.
A triage look happens when

1. a session finished a turn and the project then stayed quiet for
   `quiet_secs` (default 45 s),
2. a heartbeat ran and there is something in the journal it has not looked at,
   and enough time has passed (see "How often it checks" above),
3. a project doppel has never looked at becomes the active one (see "The
   first look"), or
4. nothing new happened, but there is something worth doing (see "What it
   works on" above).

Background looks are skipped when nothing is new and nothing was picked, and
spaced by tempo (two minutes when active, six hours in production, a day when
quiet), except for what cannot wait: a failing health check, deployment or
build, an audit finding or a security alert is looked at right away, whatever
the tempo. All projects share `daily_run_cap` background looks per 24 hours
(default 96), split equally between the projects doppel is on for, at least
3 each (see "How often it checks" above); the line under the chat's message
box shows the project's share. Studies do not count against it. A message to
doppel starts no look: it is sorted into what it changes and answered on its
own (see "The chat"). A look
takes the oldest 40 journal entries and works through a backlog look by look;
urgent watch reports further back are shown ahead of their turn. When looks
keep failing (an expired harness login), the session chatter is eventually
skipped but watch reports are reported again on the next heartbeat. A look
waiting for quiet is put off when you send another prompt in that project.
It may add at most two items and escalate at most one; the ledger holds at
most `max_open` live items (default 5). A look is shown every new entry with
an id. The cards it adds name the entries they come from, and its check
reports name the finished turn; raum reads from these what the look did about
each entry. An entry no op names needs nothing from doppel: nothing follows
from it, or a session or a card already has it. A landed card nothing settles
is shown again at the next look.

**One investigation for one piece of work.** Before an investigation
starts, doppel reserves it for the project, the card and the evidence the
card stands on. When a look's escalation, your click and an accepted
responsibility ask for the same one at once, one run starts, its cost is
counted once, and each of them gets its result. Right before the run
starts, each request is checked again on its own terms against the
settings and the card as they are then. New evidence on the card is new
work. Scheduled work, fixes and publication also use reservations.
Each write still requires its own [permission](#what-it-may-do-on-its-own).

raum remembers when you left — the window lost focus, or raum quit while
you were in it — so coming back can be met with a briefing of what doppel raised, what got handled and how
(a merged pull request, a session, handled elsewhere, dismissed), which pull
requests merged, what it checked and what it could not see, and what that
cost. Looks and cost in that briefing cover at most the last two days (the
run history it keeps).

Settings shows the last 7 days for each project: what doppel cost and what
came of it (looks, cards and how you took them, investigations, fixes).
Costs a harness does not report are estimated from its token counts and
list prices, and marked as estimated.

Below that, one line says what came of work you handed over: how many
failures an accepted responsibility covered (see
[Taking over a recurring CI investigation](#taking-over-a-recurring-ci-investigation))
and how many of those doppel finished, verified by code, before anyone
asked; where you stepped in (you asked for it yourself, declined it or
took it over); results of what it started on its own that code
verified; merges of its own that were reverted;
and how long the foreground watcher was offline while raum was closed. A result counts
once, however many sources asked for it and however often raum
restarted, and a revert takes its credit back. Parts that are zero are
left out; with nothing handed over it says there is no rate yet. In a
project's settings the jobs behind the counts are listed. It is counted
on this computer from doppel's own records: no estimate of time saved,
and nothing is sent anywhere or posted in the chat. Use **Result was wrong** or **Question was unnecessary** on a listed job
to record feedback. Only your click counts as feedback. A correction removes
credit for the result.

## Two tiers

**Triage** runs constantly and cheaply:

| Harness     | Command                          | Read-only posture                | Default model |
| ----------- | -------------------------------- | -------------------------------- | ------------- |
| Claude Code | `claude -p` (prompt on stdin)    | plan mode, `Read,Grep,Glob` only and denied the credential files, no MCP servers | `claude-haiku-5-5` |
| Codex       | `codex exec -` (prompt on stdin) | raum's `raum_read` permission profile (`:read-only`, credential files denied), never asks; apps, plugins, MCP servers and the image viewer off | `gpt-6-luna`, reasoning `medium` |
| OpenCode    | `opencode run` (prompt on stdin) | raum's own `raum-doppel` agent: everything denied, then reading tools allowed, `read` without the credential files | none — pin one |

Claude Code runs with `--no-session-persistence`, Codex with `--ephemeral` and
OpenCode with an in-memory database (`OPENCODE_DB=:memory:`), so a look never
appears among your sessions. OpenCode model ids depend on the providers you
connected, so doppel cannot pick a cheap one for you: until you pin one, looks
run on your OpenCode default and research scouts do not run at all.

Which harness: `[doppel] harness`, else the project's
`[agent_defaults] default`, else the first installed of Claude Code, Codex,
OpenCode.

**The stronger agent** is the same harness on its own default model — the one
you normally work with — unless `[doppel.strong]` says otherwise. It is used
for:

- *Investigate*: headless, read-only, 15-minute limit, at most
  `daily_strong_cap` per project per day (default 6). It reads the project
  and searches and reads the web, on every harness. One doppel starts on
  its own does too, unless you switched the web off (`research_web =
  false`, or tell doppel in the chat); then it reads only the project, with
  no web tool on any harness. One you click always has the web. A report
  from a run that could read web pages counts as outside text, and so does
  one from before doppel recorded where a report came from: a look sees
  only that the card was investigated, "not a real problem" asks you to
  close the card instead of closing it, doppel starts no fix for that card
  on its own, a session working on it counts as outside, and a fix's commit
  for it waits for your Allow, as every fix's does.
- *Fix in a worktree*: an ordinary interactive session you can watch and
  steer. On a harness that can be kept from pushing (today Codex) it cannot
  publish: an OS sandbox without network in which it may edit the worktree,
  run the project's checks and commit (it may write the repository's
  `objects`, `refs` and `logs` and its worktree's own git directory, never
  the git `config` or hooks), with no MCP servers, apps or plugins and web
  search off. Your own harness flags (Settings → Harnesses) are not used for
  it, and its environment has no `SSH_AUTH_SOCK`, `GH_TOKEN`, `GITHUB_TOKEN`
  or askpass helper.
  Anything outside the sandbox asks you, and the session shows as waiting.
  A fix you click runs on the project's own harness: where that one cannot
  be kept from pushing, it is a session with your own flags, its brief says
  not to push, and raum never publishes it. A fix doppel starts on its own
  runs only in the sandbox: on the project's harness when it qualifies, else
  another installed one that does; with none, doppel starts no fix itself
  and the card recommends it to you.
- *Explore*: the exploration you click Explore on (see
  [Exploring toward your focus](#exploring-toward-your-focus)), with the
  same posture and limits as an investigation you click, the web included.

doppel works as a developer would: what belongs together is done together.
When a look hands a card to the stronger agent and other open cards are the
same problem (one cause, the same code), they join that card: one
investigation, one fix, one branch and one pull request settle them all,
and the chat shows them as one job ("Also: …") with the pull request
listing what the change also settles. A card joins only where the fix could
carry it without asking anything new: from the project (never from outside
text, an issue or a web-informed report), of the same stage of the work
(so the setup's level for it covers the whole fix), in the same worktree, with no
fix, investigation or pull request of its own, and not one you said no or
not now to fixing; at most four join one card. The look proposes which
cards are one problem; code decides which may join. A joined fix counts
once toward the fixes doppel starts on its own.

## Harness contract

doppel is its own harness on top of whichever agent harness it is given. All
it needs from one is the `HeadlessHarness` trait
(`crates/raum-core/src/doppel/harness/`), one impl per harness, looked up
with `harness_for(kind)`; nothing else in doppel matches on the harness. An
impl provides:

- **the command** for each run shape: *triage* (looks and chat), *digest*
  (studies and reflections: no tools of any kind, empty directory,
  everything in the prompt), *scout* (web only,
  no file tools, empty directory) and *research* (investigations and the
  explorations you click Explore on: prose, the harness's own system prompt
  kept, web tools when you clicked, or when doppel started it and
  `research_web` is on),
- **read-only enforcement** by the harness itself — an OS sandbox or a tool
  allow-list raum sets for the run, never only a sentence in the prompt —
  and no session left behind; where the harness can, the credential files
  denied to every shape that reads the project,
- **default models** for the cheap and the strong tier (`None` = the
  harness's own default),
- **worker flags** (`worker_flags`): a fix session in a worktree that can
  edit, run checks and commit but reach no remote, in an OS sandbox without
  network that writes only the worktree and the git directories it is given,
  with no MCP servers or plugins and none of the user's own flags; none
  where the harness cannot be proven to hold one (`isolated_worker`),
- **parsing**: the ops object, the prose answer, token usage and cost, and
  plan utilization where the harness reports it,
- **its own model** (`own_model`): the model a run uses when it is given
  none, read from your own config of the harness (Codex: the selected
  profile's `model`, else the top-level one), so a run whose harness reports
  no cost can still be priced,
- **`Capabilities`**, which callers consult instead of the kind:

| Capability          | Claude Code | Codex | OpenCode |
| ------------------- | ----------- | ----- | -------- |
| structured output (schema enforced by the harness) | yes | yes | no — schema in the prompt |
| web search / fetch  | yes / yes   | yes / yes | no¹ / yes |
| read-only by        | tool allow-list | OS sandbox (permission profile) | tool allow-list |
| reads the repository in a look | yes | yes | yes |
| denies a look the credential files (`denies_secret_paths`) | yes | yes | no³ |
| leaves no session   | yes | yes | yes |
| reports plan use    | yes | no² | no |
| runs a fix that cannot push (`isolated_worker`) | no⁴ | yes | no |

¹ Only on OpenCode's own provider, or when you enabled Exa search for
OpenCode yourself; a scout then fetches registry and release pages directly.
² Plan windows come from the [usage](usage.md) readout instead.
³ `read` is denied them, `grep` is not; see [Secrets](#secrets).
⁴ Its permissions are tool lists your own settings can widen, and its bash
sandbox has not been proven to hold a fix session. Codex's has: inside the
worker's sandbox a commit succeeds while `git push`, `ssh` and `curl` fail
(an ignored test, `isolated_worker_is_set_only_where_the_sandbox_test_passes`,
runs that proof against the installed Codex).

Where a capability is missing doppel says so instead of guessing: no web
tools or no known cheap model means no research scouts, and a harness that
cannot read the repository is told so in its prompt. A new harness is one
new impl and one line in `HARNESSES`; a test fails while any agent harness
lacks one, and another while a harness claims `denies_secret_paths` without
handing every credential pattern to every shape that reads the project.

## Usage

doppel shows what it consumes itself under the chat's message box, as a bar
of how much of its budget is used (the day's dollars, or the plan) next to the
figure; a click opens Settings → doppel. It counts
looks and investigations against their daily caps, the tokens those runs used,
and their cost. Tokens come from each harness's own run report, and so does
the cost where the harness reports one (Claude Code and OpenCode do). A run
whose harness reports none (Codex) is priced from its tokens at the API
prices of the model it ran, the same way and with the same price table (and
your overrides) as the [usage](usage.md) readout prices calls: the model it
was given, else the one your config of the harness runs, else the one your
own sessions on it used last. Only a model without a known price leaves a
run unpriced. The line for the last 7 days in Settings says how much of the
cost was priced this way ("about $0.30 of it estimated").

Sessions started from doppel — **Start a session here**, **Fix in a worktree**, or a fix it
dispatched on its own — are doppel's spending too. At the end of each of their
turns raum reads the tokens the session has used off its transcript and shows
the total as "in sessions it started". This works for Claude Code and Codex;
it needs the harness's session id, which raum learns from the session's first
prompt. Their cost is priced from the transcript like any call in the usage
readout.

## Staying out of your way

- **Its sessions run in the background.** A fix doppel starts — on its own or
  from "Fix in a worktree" — gets no pane and does not take the focus. The
  session is a chip in the dock like any other parked session, marked as
  started by doppel and for which card, and the card has **Show the
  session** to bring it into the grid. "Start a session here"
  is the exception: you asked to work on it, so it opens in front of you.
- **Heartbeats do not wait for each other.** Each project's checks run in
  their own task and their own fresh harness processes, up to three projects
  at a time, so a slow project never holds the others back.
- **It steps aside when your plan is nearly used.** Every headless Claude
  Code run reports how much of your plan's 5-hour and weekly windows is in
  use. Above `plan_ceiling_percent` (default 85) doppel stops its routine
  checks, studies and dependency research; urgent things and whatever you
  ask for still run. Settings → doppel shows the reading next to the budget. doppel also uses
  what raum's [usage readout](usage.md) last measured for the harness it runs
  on, which covers Codex and the time doppel itself has not run; its own
  Claude runs feed that readout in return. With usage switched off and on a
  harness other than Claude Code, doppel only has its own budgets.

## Budget

doppel spends what your harnesses spend, and nobody can tell you in
advance how much that is for your projects. Watch your usage closely for
the first days, and set a budget in **Settings → doppel**. Under the budget
one line says what doppel cost across all projects in the last 7 days and
how you took its cards; each project's own settings, under doppel, have
the same for that project under **Last 7 days**.

Under **Backend** you pick the harness doppel runs on (Claude Code, Codex,
OpenCode, or the same one the project uses; `harness` in `config.toml`). How
you pay for it is not asked: raum reads it from the harness's own login, the
same way the usage meters do. That decides what the budget is counted in
(when raum cannot tell, both are offered):

- **A subscription plan**: a share of your plan (`plan_ceiling_percent`,
  default 85). Above it doppel's background work waits (see "It steps aside
  when your plan is nearly used" above); urgent findings and what you ask
  for still run.
- **An API key**: dollars per day (`daily_budget_cents`, default `0` = no
  limit). doppel adds up what its own runs and the sessions it started cost
  (reported by the harness, or priced from their tokens; see "Usage"),
  across all projects, over the last 24 hours.
  Once that reaches the budget, nothing doppel starts on its own runs
  (looks, studies, research, reflections, fixes it would start by itself),
  urgent or not, until old spend drops out of the window; what you ask for
  in the chat or with a click still runs. This works the same on every
  harness.

There is nothing else to set: doppel **paces itself** by how much of the
budget is left (the tighter of the two when both are known).

| Left of the budget | What doppel does |
| ------------------ | ---------------- |
| more than half     | everything |
| half to a fifth    | goes easy: no getting to know projects, no thinking over its reports, no exploring, no tidy pass, no dependency research; the watches are polled half as often |
| under a fifth      | only what is urgent; the watches a quarter as often; no investigations of its own |
| nothing            | holds back, as above |

Inside that, how often doppel checks still follows each project's tempo,
and what it works on first follows what each project has going:
commitments, what you are working toward, recent work. Hovering the meter
under the message box says which of these doppel is at. The run counts that bound a day
(`daily_run_cap`, `daily_strong_cap`, `daily_scout_cap`) and the check
interval (`heartbeat_minutes`) are safety defaults in `config.toml`, not
something to tune. Without a budget, or on a harness raum can neither
price nor read plan use from, doppel runs at full pace inside those
defaults.

**Steps in what it follows.** Some things doppel follows for days (an issue
waiting for an answer, a dependency update that needs a decision, a tidy
pass, an exploration, an error in a log) need a model run now and then to
judge the next step. An exploration or a tidy pass needs more than half of
the budget left; an issue, an update or an error in a log more than a
fifth. Code picks such a step the way it picks a look, and the step passes
the same budget: the dollar budget and the pace (your plan included), the
project's share of the day's looks, and nobody working in the project.
Each thing it follows gets at most three runs on its own; after those, or
after three tries that failed, it waits for you and says so. A step that
has to wait is tried again in an hour; one held back by the budget says
"waiting for the budget". Only one such step runs at a time, across all
projects. Its runs count toward the project's daily looks, but the next
regular look does not wait for it.

The meter under the chat's message box is said once for all projects, in
the terms of how you pay:

- **A dollar budget**: the bar fills with what doppel and the sessions it
  started cost in the last 24 hours, against the budget.
- **A subscription**: the bar is the plan window doppel paces itself against
  (the fullest one the usage readout measured, `5h` or `7d`). It fills with
  everyone's use, doppel's part is drawn on top, and a tick marks where
  doppel steps aside. doppel's part is what it spent since the window began
  in API-equivalent dollars, divided by what 1 % of that window is worth
  (the usage readout's calibration from your own readings), on every
  harness. Until the window is calibrated, only how full it is is shown.
- **Otherwise**: what it cost today, tokens when no run could be priced,
  and no bar.

A project whose own settings hold doppel to less counts with its tighter
pace.

## What it may do on its own

### The setup: how much it does in each stage

When you switch doppel on for the first time (in onboarding or in Settings
→ doppel), it opens its setup: how much it should take off your hands in
each stage of your work, from a request to production. Afterwards the
setup is always there under **What doppel does** in Settings → doppel,
showing what is saved, for every project or for one project's own
exceptions. Where doppel is on but the setup never ran, its chat has a
button that opens it there.

It is one grid: a row per stage, a column per level, and a stop wherever
the stage can take that level, filled up to the one you chose. Below it,
the stage you last touched shows what you would see in the chat at its
level and what doppel never does there; the grants follow as rows with a
dropdown each. **Review and save** is available once something changed,
**Discard** goes back to what is saved.

| Stage    | What it covers                     | Levels it offers                          |
| -------- | ---------------------------------- | ----------------------------------------- |
| Plan     | Issues and requests from people    | Tell me, Get it ready                     |
| Build    | What your agents finish            | Tell me, Get it ready, Handle it, Merge it |
| Review   | Pull requests waiting on someone   | Tell me, Get it ready                     |
| Test     | Checks and CI                      | Tell me, Get it ready, Handle it, Merge it |
| Release  | Versions, changelogs, tags         | Tell me, Get it ready, Handle it          |
| Deploy   | Getting it to where it runs        | Tell me, Get it ready                     |
| Operate  | Production: errors, health, logs   | Tell me, Get it ready, Handle it          |
| Maintain | Dependencies and security alerts   | Tell me, Get it ready, Handle it, Merge it |

The level is how much of the work doppel does on its own. **Tell me**:
doppel watches, checks what it finds, and tells you; anything that changes
code, runs a check against your infrastructure or uses the stronger model
waits for your click. **Get it ready**: it investigates on its own and
prepares the fix in a sandbox; pushing it waits for your Allow. **Handle
it**: raum pushes its fix and opens the pull request without asking (see
[Pushing a fix](#pushing-a-fix)); you merge it. **Merge it**: it also
merges that pull request once its checks pass (see
[Merging its own fixes](#merging-its-own-fixes)), and in Maintain it
merges green Dependabot updates within the range you allow and keeps them
moving (see [Dependency updates](#watches)). Each level is the most it
does there: what the grants below hold back, it does not do. Requests and reviews are other people's
words and deploying is production, so doppel at most prepares them; a
merge for a release or in production can ship it, so there it at most
opens the pull request.

**Starting points.** The setup starts from one of three; after that you
can set any stage on its own.

| Starting point | Levels |
| -------------- | ------ |
| Tell me        | every stage Tell me |
| Get it ready (suggested) | every stage Get it ready, Deploy Tell me |
| Handle it      | Build, Test, Release, Operate and Maintain Handle it; Plan and Review Get it ready; Deploy Tell me |

None of them merges: **Merge it** is a choice per stage (Build, Test,
Maintain), and merging Dependabot updates also needs a range of updates
you allow (`auto_merge_dependabot`). None of them lets doppel run while
raum is closed.

**Grants beside the levels.** Investigating on its own (`research`),
fixing on its own (`fix`), running the health checks you allowed
(`observe`), the web in its own investigations (`research_web`) and the
Dependabot range are settings of their own (see [Learning](#learning)). A
stage only caps them: at Tell me investigations and fixes there wait for
your click, Operate at Tell me keeps health checks to your click, and
Maintain below Merge it merges no Dependabot update. Raising a stage
never raises a grant, and lowering one never changes a grant. The one
exception is your first setup: Get it ready and Handle it set
investigations and fixes to *on its own* where they are still at their
default (*when I click*). A grant you switched off, or any grant once a
setup was saved, stays as it is; the review names it, and giving it back
is its own choice.

**The review.** Before anything is saved the setup shows exactly what
would change, for every project or for one project's own exceptions (one
or the other per save), and what that means in each project it affects:
per stage, whether investigations, fixes, pushes and merges then run on
their own, wait for your click, or cannot happen, and why (which setting,
and whether it is set for every project, by the project, or by the
repository's `.raum.toml`; or that no installed agent can run a fix
without pushing). It lists every place where doppel would newly push or
merge on its own, including where it only would once such an agent is
installed. Check which agent will do each part, any fallback, recent cost
and the spending limits. A zero dollar limit allows unlimited API spend.
A zero plan threshold turns off the plan cutoff. You can change both
limits when reviewing all projects. What each project then does and who
does the work are folded under **What it means in each project**. Only
**Save** in the review saves (**Switch on doppel** the first time), and
only the change you reviewed: if a setting the review read changed
meanwhile, nothing is saved and you review again. A review that changes
nothing saves nothing; Back or Cancel saves nothing and starts nothing. A project whose permissions date from before
the setup keeps them until you confirm a change there.

Every project's levels are stored as `[doppel.lifecycle]` in
`config.toml`; a project's own exceptions go into its `project.toml`
(`[doppel.lifecycle] release = "handle"`); a committed `.raum.toml` can
only lower one. A settings file that is there but cannot be read (for
example a typo in a key that decides what doppel may do) holds everything
doppel would do on its own wherever it applies, until it reads again.

### Learning

doppel **learns what it may do** from what you
do. When you started three of the investigations it suggested, started three
of its fixes yourself, or allowed its checks three times without refusing
them, it asks in the chat, once: "Should I … on my own in this
project from now on?" **Yes, on your own** writes that to the project's own
`project.toml` (`[doppel] research` / `fix` / `observe` `= "auto"`) and the
chat says so; **Keep asking** ends the question for good. There is no list
of this in Settings: ask doppel in the chat what it may do, and tell it
there to ask again ("ask me before you fix anything", "ask me before you
investigate"), which takes the permission back. The question itself is counted from your own clicks only:
no model run can raise it or answer it, and what you write in the chat can
only take a permission away, so nothing an agent read can talk doppel into
more autonomy. Investigations you asked for that make up a question about
one CI workflow (see
[Taking over a recurring CI investigation](#taking-over-a-recurring-ci-investigation))
do not count toward this question as well.

The one exception is a stage of the setup: "handle
releases", "only tell me about deploys" or "get dependency updates ready"
sets that stage, for the project you wrote in (with `@all`, for every
project), with a receipt and **Undo**. Code reads your words, not the
model: a stage goes higher at once only when your own words direct that
level for that stage, in the scope the message went to, and only after
the setup ran. A question ("do you handle releases?"), a negation ("don't
merge updates"), work for one occasion ("fix this failing test once"),
words for all projects sent to one (or the reverse) change nothing, and
the line says why; hedged or quoted words, pasted text and a reply about
one card or duty wait for your click on the exact change. Setting a stage
to Tell me applies at once. A higher stage never brings a
grant with it: where it would need one you have not given (investigating
or fixing on its own, a range of Dependabot updates), nothing changes and
the line names what is missing. Requests, reviews and deploys are never
handled, and releases and production never merged. **Undo** puts back
only what is still as the message left it. Ask "what do you handle?" and
doppel answers from the same decisions its own steps check right before
they act. Asking again turns `auto` into `ask`; when it
already asks, or the capability is off, doppel says so and changes nothing. Merging Dependabot pull requests is never
learned, and a fix is pushed without asking only in a stage you set to
Handle it or Merge it (see [Pushing a fix](#pushing-a-fix)), and merged
only where you set Merge it.

The same keys can be set by hand in `config.toml` (all projects) or a
project's `project.toml`.

| Capability                         | Default        | Options |
| ---------------------------------- | -------------- | ------- |
| Investigate with a stronger agent  | when I click   | `auto` / `ask` / `off` |
| Use the web in an investigation it starts on its own | yes | `research_web = true` / `false` |
| Fix in a worktree                  | when I click   | `auto` / `ask` / `off` |
| Run read-only probes               | after I allow them | `auto` / `ask` / `off` |
| Merge green Dependabot PRs         | never          | `off` / `patch` / `minor` |

**The web.** An investigation doppel starts on its own (a look's
escalation, or the one a Dependabot update's step starts) searches and
reads the web, on every harness. This is on by default. Its report then
counts as outside text (see below), so nothing it says starts a fix on its
own. To keep such investigations to the project, tell doppel in the chat
("don't search the web on your own"; with `@all`, for every project), or
set `research_web = false` in `config.toml` or the project's
`project.toml`. A committed `.raum.toml` may switch it off too, never on.
The chat says "I won't search the web on my own in my-app. Investigations
you start still can.", and **Undo: let it search the web on its own again**
in that line's ⋯ menu switches it back on. No message switches it on: only
that Undo, or your config. An investigation or an exploration you click
always uses the web.

A fix set to *on its own* is still bounded: one in flight per project, two
per project per day. Text written outside the project (an issue, someone
else's pull request, a web page from dependency research or an idea) is read
in a separate run that can only add new cards. That run has no tools; it
cannot change or close a card, every card it adds names the reports it came
from, and its cards wait for you without holding up anything else. The look
that decides what doppel does on its own never sees that text: it sees such a
card only as its id and where it came from, and cannot take it, close it or
start anything from it. Such a card closes when what it came from closes (the
issue is closed, the pull request merged), when it gets old, when its fix
merges, or when you close it. Anyone can write that text, and it must not
become a coding agent's instructions without you. Facts doppel learned from
outside text, or kept before it recorded where a fact came from, are not
shown to a look either. A `DOPPEL.md` and instructions committed in
`.raum.toml` reach the look only as you approved them (see
[DOPPEL.md](#doppelmd)); until then only the run that reads outside text
sees them. An investigation doppel starts on its own uses the web unless
you switched that off, and its report then counts as outside text the same
way: a look sees only that the card was investigated, and no fix of that
card starts on its own.

A fix doppel started is followed to its pull request: the card shows the
pull request and its checks, the thread says when it opens, fails or goes
green (then it is ready for you to merge), and the card is done when the
pull request is merged — not when a
later look thinks so. A pull request closed without merging reopens the
card. A claimed card whose session went quiet for 48
hours goes back to open. A full ledger never swallows a risk: it takes the
place of the oldest open card that is not a risk, and when every slot is a
risk it goes on top of the cap (five more at most).

Auto-merge is strictly opt-in. When enabled, doppel merges a Dependabot PR
only if it is not a draft, GitHub reports it mergeable, at least one check
passed and none failed or is still running (a pull request whose checks
were all skipped or neutral counts as having none), and its title is a
single-package bump of plain release versions (never a prerelease) within
the allowed range. Pull requests that require a merge queue, Dependabot's
own grouped updates, `0.x` minor bumps and anything doppel cannot classify
are left for you.

Two or more such updates are merged together, in one pull request, so CI
runs once for all of them and nothing lands that was not checked together.
doppel makes a `doppel/dependency-updates-…` branch on GitHub from the
default branch and merges each update's own commit into it there, exactly
as Dependabot made it; one that conflicts with the others is left for the
next group. It opens the pull request ("Update 6 dependencies (#45, #46,
…)", the updates listed in it) and merges it once its checks pass on the
commit GitHub made, with a merge commit where the repository allows one,
so each update's own pull request shows as merged too (squashed
otherwise; Dependabot then closes them). If the group fails its checks,
doppel closes it and tries again with half as many, down to one update
merged alone, which finds the update that breaks the others in a few
rounds. A group someone else closes, pushes to or merges is theirs, and
its updates stay theirs at those commits. A single update is merged
(squash) as it is, at the head commit doppel checked.

At most ten merges per project a day (a group counts once), none while CI
on the default branch fails or a deploy failed, and the settings are read
again before each write. The thread says it once on the project's
dependency updates job: "Grouped 6 updates in #70. I merge them together
once its checks pass.", then "Merged #70 with 6 Dependabot updates once
its checks passed: …", with **Undo**.

Where you set Maintain to **Merge it** in the setup, doppel also keeps
those updates moving. For a Dependabot pull request it would merge once
green (its bump is within the allowed range) and that only Dependabot
wrote, it asks two things on GitHub, each at most once per head commit:

- the comment `@dependabot rebase` once the pull request has conflicted
  with the base branch for two hours (Dependabot often rebases on its own
  first);
- one re-run of the failed jobs when every failing check ran in GitHub
  Actions (a flaky test then passes without you).

It writes no other comment, review or label anywhere. At most three such
asks per heartbeat, each checked against your settings again right before
it is sent; they show in no line of their own, the merge that follows
does. An update that fails again after its re-run is followed as below.

### Taking over a recurring CI investigation

When you keep asking doppel to investigate the same CI workflow failing on
the default branch, it can offer to do that step itself. Today this is
the only recurring work it learns to take over.

- **What counts.** One failing stretch of one workflow (by GitHub's
  repository and workflow ids, not its name) is one example, once CI was
  seen passing before it. It counts when you asked for the investigation
  yourself (your click on its card, or your own typed words, not pasted)
  and the investigation ended in a decision. Reruns, repeated polls, a
  restart, a release tag or a second request on the same failure add
  nothing; a workflow whose name another one shares, or a failure from
  before raum recorded these ids, does not count. Examples older than 120
  days drop out.
- **The question.** After three such failures of one workflow, where
  investigations in Test already start on their own and doppel did not
  investigate one of them on its own, it asks once in the chat, in words
  written by code: the project, the workflow and branch, the three dated
  failures with run, commit and decision, what an investigation typically
  costs there (or that it is unknown), and that it stops at the decision.
  It grants nothing. If what the question rests on no longer holds (you
  undid a request), doppel takes the question back.
- **After you accept.** Each failure of that workflow that starts after
  your answer becomes due work on the one picker. Right before it starts,
  doppel decides again from the settings in force: one read-only
  investigation within the budget; with investigations set to ask, one
  **Investigate** for you on the failure instead; with them off, nothing;
  work a session or a fix already covers is followed, not repeated; a
  failure you turned down is left alone. At most one run per failure,
  also across restarts. The decision goes on the failure; no fix starts
  from it on its own, and the failure stays open until CI passes again.
- **Stopping it.** Declining keeps it quiet until you reopen it. Stopping
  it, Undo and forgetting are recorded as your click with a line in the
  chat, and a stopped one stays stopped across restarts. The ordinary CI
  watch goes on either way.

Use the question in chat to review the three examples and answer it.
The job menu and project settings let you stop the responsibility.

### Getting a release ready

Ask doppel to get a named version ready for release in one project,
for example “Get raum 0.3.0 ready for release by Friday.” Check the
resolved date and scope on the job. A request that leaves important
terms unclear needs another answer before work starts.

The job follows the release pull request, its current commit, the
version files, changelog, required checks and any blockers you named.
A new commit invalidates previous proof. A deadline approaching with
checks outstanding means the release is at risk. You can amend the
terms, pause the job, take over a check, hand it back or cancel.
Closing the job yourself records your decision separately from the
evidence of readiness.

When permitted, doppel prepares a correction in a separate worktree.
The draft stays local. You decide whether to use it and retain control
of merging, tagging, publishing and deploying the release.

### Pushing a fix

No fix pushes itself. raum pushes one in two cases: in a stage you set to
**Handle it** in the setup, it pushes the fix and opens its pull request
without asking, unless the fix changes something that always asks (below),
its card came from text outside the project or a web-informed report, or
you said no to pushing its last fix; everywhere else, only after your
**Allow** on that fix's question, one click per fix. No offer raises a
stage, and a message raises one only as [Learning](#learning) says.
Before each push raum records how it was allowed (your Allow, or the
setup), with the repository, branch, commit and, later, the pull request;
only a push the setup allowed can lead to a merge of doppel's own.

A fix session doppel can keep from pushing runs in a sandbox without
network: it changes the code and commits. Then doppel asks once in the
chat: "The fix for "Key the cache by tenant" is committed on `doppel/…`
(commit 0123456, 2 files). Push it and open the pull request?" A fix that
changes CI, how releases are published, what agents read (`AGENTS.md`,
`CLAUDE.md`, `.claude/`, `.codex/`, `.opencode/`, `.mcp.json`), git hooks,
or doppel's own `DOPPEL.md` and `.raum.toml` says so in its question
("…, and it changes CI."). **Allow** makes raum push exactly the commit the
question named and open the pull request. **Not this one** leaves the
branch where it is, says where, puts the card back as open, and doppel
does not start another fix of it on its own. The question is written by
raum from what it recorded: no model can ask it, answer it or change where
the commit goes. A fix based on text from outside the project always asks.

A fix you click on an agent that cannot be kept from pushing is your own
session: raum does not push it. If none of your agents can run in such a
sandbox, doppel does not start fixes itself; the card recommends the fix,
and a click starts it as your own session.

raum pushes from its own process with your git login, to the remote recorded
when the fix started, never forced, never to the default branch and without
running any git hook. It leaves the fix to you, and says so on the card, when
you typed into the fix session yourself, or when its branch is already on
the remote at another commit (someone else pushed it, and raum does not
push over it). Once its pull request is open, what lands on the branch is
the pull request's: doppel asks nothing more about it.

## When raum is closed

All observation stops when raum quits. raum records when it quit.
If raum stopped without quitting (a crash, the machine turned off), it
counts from the last minute doppel was running.

When raum starts again:

- Before anything starts, an investigation that was reserved or running
  when raum stopped is reconciled from what can be seen; nothing is
  started again blindly. An investigation you asked for that quitting (or
  a crash) cut off is started again, once, and its card says so; cut off a
  second time, it waits for your click. An exploration you clicked
  goes back to its message for your next click. Anything else that was
  running is not started again; what is still due (checks it owes you,
  routines, a focus) is taken up by the next round as always, within your
  budget. A routine missed while raum was closed fires once.
- After ten minutes or more, the next briefing starts with it, in projects
  where doppel is on: "raum was closed from 22:10 to 08:05; nothing was
  watched then." Its one-line summary in the chat starts with how long raum
  was closed. That alone is no reason for a briefing: when nothing else
  happened while you were away, nothing is said.

A fix session keeps running in its pane while raum is closed, because it
is a tmux session. After any start, short or long, raum picks up the fixes
it publishes where they were left: a fix whose session finished meanwhile
gets its push question, a question already asked stays the one question,
and an Allow whose push reached the remote before raum quit gets its pull
request, without a second push, when you allow it again. A fix whose
session is still working waits for its turn to end, as always.

doppel's scheduler runs in one process per profile at a time: raum takes
the profile's lock (`state/doppel/scheduler.lock`) before doppel starts,
and lets it go when it quits.

## Configuration

**Settings → doppel** has the global switch, the setup, desktop
notifications, the harness, the budget and the projects with a switch
each. The gear in the chat's header or panel opens it. Everything else is
said in the chat or, for the advanced settings, set in `config.toml`.
Edited by hand, `config.toml` is not reviewed: what you write there
applies as written.

```toml
[doppel]
enabled               = true            # off by default; true switches doppel on
# harness             = "claude-code"   # triage: "claude-code" | "codex" | "opencode"
max_open              = 5
quiet_secs            = 45
heartbeat_minutes     = 30              # 0 = no heartbeat
plan_ceiling_percent  = 85              # back off above this much plan use; 0 = never
daily_budget_cents    = 0               # US cents doppel may spend per day; 0 = no limit
ideas_days            = 0               # left over, set by hand: general ideas this often without a focus; 0 = never (default)
daily_run_cap         = 96              # looks per day, shared by all projects
daily_scout_cap       = 12              # research scouts per day; 0 = off
daily_strong_cap      = 6
research              = "ask"           # "auto" | "ask" | "off"
research_web          = true            # investigations it starts on its own may use the web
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

Switching a single project off in Settings → doppel pauses it there; that
is stored in the project's ledger, not in `config.toml`.

`ideas_days` is a leftover you set by hand: without a focus, doppel asks for
general ideas every that many days. With a focus it explores toward that
instead (see [Exploring toward your focus](#exploring-toward-your-focus)).

`[[doppel.watches]]` and `[[doppel.routines]]` in `config.toml` apply to
every project (a routine there fires once per project).


### Merging its own fixes

Where you set a stage to **Merge it** (Build, Test or Maintain), doppel
merges the pull request of its own fix once GitHub says its checks pass,
and only when all of this holds:

- raum's record shows it pushed the fix without asking (see
  [Pushing a fix](#pushing-a-fix)), and the pull request's head is still
  the commit raum pushed: anything someone else pushed to it waits for
  you. A fix pushed on your Allow, or one pushed before raum kept that
  record, stays yours to merge even where the stage now says Merge it;
- nobody took the fix over, and you did not say no to it;
- it changes at most 200 lines, and nothing that always asks (CI,
  publishing, what agents read, git hooks, doppel's own files);
- nothing is failing on the default branch or in a deploy;
- doppel merged fewer than three of its own fixes in the project in the
  last day.

It merges (squash) at exactly the commit it checked, at most one a
heartbeat, and reads your settings again right before it does. If the
card is gone, or the project, repository, pull request or head commit is
not the one it selected, it sends no merge, even when another pull
request would qualify. GitHub still enforces the branch's protection. The fix's own entry in the chat
says "Merged #52 … once its checks passed."

### Undoing a merge

Every line that says doppel merged something by itself (its own fix, or
Dependabot updates) has **Undo**. It opens GitHub's own revert of each
merge on the line ("Opened #60 to revert #52. I merge it once its checks
pass.") and doppel merges that revert once its checks pass on the commit
GitHub made for it. If its checks fail, someone pushes to it or closes it,
or no check runs on it in a day, doppel leaves it to you and says so.

A revert, by your Undo or by anyone on the default branch (`git revert`
or GitHub's Revert button, within a week of the merge), also stops doppel
merging that kind of work in the project: the project's own level for
that stage goes from **Merge it** to **Handle it**, and doppel says so on
the same job. Tell it in the chat to merge there again ("merge dependency
updates in raum") when you want it back.
### Per-project settings

`config.toml` is the default. A project can change it in two places, read in
this order:

1. **`[doppel]` in its own `projects/<slug>/project.toml`** — yours, local,
   not committed. Any key it sets wins over `config.toml`, except that
   `enabled = true` cannot switch on what is off everywhere.
2. **`[doppel]` in the repository's `.raum.toml`** — committed, shared with
   everyone who opens the project. It may only make doppel do **less**.

```toml
[doppel]
enabled               = false           # off for this project
paused                = true            # like switching the project off in Settings
max_open              = 3
quiet_secs            = 90
heartbeat_minutes     = 60              # 0 = no heartbeat here
ideas_days            = 0
daily_strong_cap      = 2
research              = "off"
research_web          = false           # investigations it starts here read only the project
fix                   = "ask"
observe               = "ask"
auto_merge_dependabot = "patch"
instructions          = ["Every migration needs a rollback."]   # added to the global ones
muted                 = ["issues", "custom.staging-health"]     # added to the global ones
# harness = "codex"; [doppel.codex] model = "…"; [doppel.strong] …   (project.toml only)
# [[doppel.watches]] / [[doppel.routines]]                          (see Sources)
```

What a committed `.raum.toml` may do: switch doppel off or pause it, lower
`research`, `fix`, `observe` and `auto_merge_dependabot`, switch
`research_web` off, lower `max_open`
and `daily_strong_cap`, make `quiet_secs`, `heartbeat_minutes` and
`ideas_days` longer (or `0`), add instructions (which doppel follows only
as you approved them, see [DOPPEL.md](#doppelmd)) and mutes, and declare
watches and routines (which wait for your consent). It cannot raise any of
them above what your own files say, and it cannot pick harnesses or models
(`harness`, `[doppel.<harness>]`, `[doppel.strong]`) — those spend your
money. A value
of the wrong type is ignored with a warning in the log; the rest of the file
still applies.

`daily_run_cap`, `daily_scout_cap`, `plan_ceiling_percent` and
`daily_budget_cents` apply across
all projects.

## Where it lives

`~/.config/raum/state/doppel/doppel.db` — one local SQLite database for
every project, keyed by project slug:

- `ledger` — standing instructions, permanent memory, what it knows and its
  probes, watch facts; its items and run history are rows of their own
  (`ledger_items`, `ledger_runs`).
- `journal` — what happened, newest 400 to 600 entries; what you typed to
  your coding agents is kept apart from that, for 120 days (at most 3 000).
- `thread`: the conversation. Your messages and doppel's are all kept; of
  the activity lines, the newest 300 to 500. `thread_fts` indexes the words
  of your messages and doppel's (after secrets are removed), so earlier ones
  can be found again.
- `message_effects`: what each of your messages changed (or was refused),
  linked to the line in the thread that said so.
- `episodes`: what you clicked on what doppel showed you (dismissed,
  snoozed, put back, started, asked to investigate or fix, allowed or said
  no to, forgot), and what doppel or an agent did on its own (a fix or an
  investigation it started, a Dependabot pull request it merged, a session
  a look saw taking a card up), each marked with who acted. Secrets are
  removed before it is written; kept for 120 days (at most 10 000). What you
  typed to your agents is never copied here: it stays in `journal`.
- `duties`: what doppel follows until it is settled (see "What doppel
  follows").
- `log_windows` and `log_signatures`: for each log target you allowed, how
  many lines and errors each read counted, and the groups of errors it has
  seen, with up to three cleaned-up examples of each group. Reads are kept
  8 days, groups 30 days after they were last seen.
- `runtime_state` and `runtime_gaps`, for all projects together: when
  doppel was last running (or raum quit), and each span of ten minutes or
  more in which raum was closed (the newest 100).
- `attempts`, `attempt_sources` and `action_receipts`: each investigation
  reserved for one piece of work, who asked for it, and what came of it
  and what it cost, once each. The week's results are counted from these.
- `workflow_incidents`, `workflow_examples`, `workflow_responsibilities`,
  `workflow_runs` and `workflow_state`: the CI failures doppel could tell
  apart, the ones you had investigated (by ids and dates only), its
  question and your answers, what it did about each later failure, and a
  project's reply detail. `reply_shared` holds only the reply detail you
  chose for every project.
- `outcomes`, `outcome_checks` and `outcome_evidence` exist for release
  readiness, the checks and the evidence read for them.

Every row carries the full record as JSON in `body`, so `sqlite3 doppel.db`
is enough to read it. Schema changes only add: a raum older than the database
opens it as it is and keeps its data.

**Starting over.** Switching doppel off keeps your setup and history. To
start from scratch, go to **Settings → doppel → Start over**, choose
**Reset doppel…** and confirm **Reset and restart raum**. This permanently
clears chats, lessons, jobs, approvals, undo history, budgets, custom watches
and other local doppel settings across this profile, including hidden projects
and the history of removed projects. raum reopens the first setup. Cancelling
setup leaves doppel off. It cannot bring the deleted data back.

Reset leaves your repositories, worktrees, terminal sessions and remote
changes alone. A session already running in a terminal can continue working.
When you enable doppel again, it can learn from existing project files and
session history again. Project rules in a committed `.raum.toml` still apply.

Removing a project keeps its doppel data. Adding the same checkout again (the
same folder) takes it over: a re-added project gets a new slug, and what
doppel knew, its instructions, memory, lessons, thread and journal move to
it. A different checkout with the same name starts fresh. Work the removed
project still had running when it was removed does not write into the
adopted data.

`~/.config/raum/state/doppel/<project-slug>/` holds scratch directories of
runs in progress and `sources.json`: your answers to watches and routines a
committed `.raum.toml` declared, and when each custom watch last ran and
each routine last fired. A project's older `ledger.json`, `journal.jsonl` and
`thread.jsonl` there are imported into the database the first time raum uses
the project and then renamed to `*.imported`. A database SQLite reports as
corrupt is renamed to `doppel.db.bad-<unix-ms>` and a fresh one started; a
ledger that no longer parses is moved to the `quarantine` table.

## Not yet

- doppel does not summarise old conversation. It finds earlier messages by
  their words, so a message phrased very differently may not come up.
- doppel does not use MCP servers or other connections configured in your
  harness; it observes through CLIs on your `PATH`.
- Codex files its sessions by date, not by project: a study opens the 5 000
  newest to find the project's, so much older Codex sessions may be missed.
  OpenCode sessions are read from OpenCode 1.x's database; without one a
  study reads none.
- On OpenCode `grep` can still search a credential file that is not
  git-ignored (see [Secrets](#secrets)); only the model's own judgement
  stands in the way.
- The deny rules cover files on disk. A secret committed to git is still in
  the repository's objects, and a look may read the history (`git show`,
  `git log -p`) on every harness.
- Codex's permission profiles are beta. Two `#[ignore]`d live tests in
  `harness/codex.rs` (no model, no login) prove the profile against the
  installed CLI: `codex sandbox` refuses a file for every pattern while
  plain files read and writes fail, and `codex debug prompt-input` renders a
  look's session read-only with the deny list over a config that asks for
  `danger-full-access`. Rerun them after a Codex update.
- The price of a session it started is a list-price estimate, and only for models raum has a price for (see [usage](usage.md)).
- doppel starts a fix on its own only with an agent it can keep from
  pushing: today only Codex. With only Claude Code or OpenCode installed, a
  fix starts on your click, as a session with your own flags, and you push
  it yourself.
- Errors are read from Kubernetes, Fly, Application Insights and Log
  Analytics only. Sentry, Datadog, New Relic, Grafana, Prometheus,
  CloudWatch, OpenTelemetry collectors and uptime monitors come later.
- doppel does not post replies to issues: Copy draft reply puts the draft
  on your clipboard for you to post.
- doppel cannot tell which web pages an investigation read. A report from
  a run that could use the web counts as outside text even when it read
  none; switch the web off to keep the reports of investigations it starts
  on its own as the project's.
- An exploration doppel starts on its own still reads only the project.
  Only an exploration you click Explore on uses the web.
- A cleanup pull request never starts on its own: Open a cleanup PR is
  always your click.
- The stronger agent's harness and model are set in `config.toml` (`[doppel.strong]`); Settings picks only the harness doppel itself runs on, which the stronger agent follows unless pinned.

## Code

- `crates/raum-core/src/doppel/` — model, ledger rules, prompts;
  `prompts/` holds what doppel is told as plain text files, compiled in:
  `identity.md` opens every run doppel makes as itself, and one file per
  kind of run follows it (its README says which run reads which); `harness/`
  holds the harness contract and one impl per harness; `sources.rs` the
  source registry, custom watches, consent and their state; `routines.rs`
  the schedules; `hydrate.rs` studying a project (in code "hydration" — not
  the worktree hydration of `raum-hydration`); `secrets.rs` redaction, the
  credential files and their deny globs; `activity.rs` what is in flight;
  `situation.rs` where a project stands (commitments, focus, activity) and
  `select.rs` what is worth doing when nothing new happened; `duty/` what
  doppel owes (the record, the engine, failures, checks a session left
  open, fixes past their merge, investigations' decisions; `duty/work.rs`
  the five work kinds' one frame: each kind's description, one step
  prompt, one answer shape and one apply, one card a click works on);
  `understanding.rs` the project model, with `understanding/survey.rs` (what
  code reads), `study.rs` (the passes and freshness), `checks.rs` (the checks
  and their one question), `state.rs` (what it sees per area) and
  `overview.rs` (the overview and the settings view);
  `policy.rs` the one decision on what runs on its own, the effective view
  and the setup's reviewed edits; `workflow.rs` recurring CI
  investigations; `tally/results.rs` the week's results; `store/delegation.rs`
  reserved attempts and their receipts and `outcome.rs` release readiness.
  The per-project overlay is `DoppelOverlay` / `resolve_doppel_config` in
  `crates/raum-core/src/config.rs`.
- `crates/raum-core/src/review/transcript/sessions.rs` — a project's recent
  sessions across Claude Code, Codex and OpenCode, redacted, for a study.
- `src-tauri/src/commands/doppel/` — `service.rs` (triggers, heartbeat,
  headless runs), `service/chat.rs` (a message: stored, read for changes,
  committed, answered; a question's answer, Undo, older pages, Send again
  and what a restart cut short), `watch.rs` (collectors), `dispatch.rs` (starting a
  fix), `reach.rs` (banners, when the user left), `briefing.rs` (what
  happened while away), `situation.rs` (what code reads of where a project
  stands), `pick.rs` (the one picker for the whole app), `duties/` (what
  following a duty reads: CI runs, pull requests, deployments, replies,
  issues, dependency updates; `duties/work.rs` the
  paid steps: their gate, one at a time, their runs, and the card Fix,
  Investigate and Clean up work on), `picture.rs` (what a
  project's settings show of it: what is owed and where it stands),
  `understanding.rs` (taking the overview,
  answering the check question, the lookups), `policy.rs` (the decision
  read from the files, the ledger and this machine; the setup's review and
  save), `delegation.rs` (reserving and settling attempts), `workflow.rs`
  (recurring CI investigations and reply detail in the heartbeat, the
  picker and the chat), `mod.rs` (IPC).
- `frontend/src/lib/doppel.ts` (state, IPC wrappers, the rules for what is
  new and what a card recommends), `frontend/src/lib/doppelRig.ts` (the
  face's poses, moods and reactions as plain math).
- `frontend/src/components/doppel.tsx` (the face, doppel's tab, and its
  space), `frontend/src/lib/doppelSpace.ts` (whether the space is shown,
  the project the chat shows alone, and the sidebar slot its panel is
  drawn into),
  `doppel-chat.tsx` (the chat), `doppel-samples.tsx` (Show examples, a
  popover never posted to the chat), `settings-modal/doppel.tsx` and
  `settings-modal/doppel-project.tsx` (every setting), `settings-modal/doppel-owed.tsx`
  (what doppel owes), `settings-modal/doppel-situation.tsx`
  (where a project stands), `settings-modal/doppel-understanding.tsx` (how
  doppel understands a project), `doppel-root.tsx` (listener, shortcut,
  toasts, briefing, first look), `doppel-parts.tsx` (what they share),
  `doppel-figure.tsx`, `doppel-session-mark.tsx`, `onboarding-doppel-step.tsx`,
  `doppel-lifecycle.tsx` (the setup, with `lib/doppelSetup.ts` and
  `lib/doppelPolicy.ts`), `settings-modal/doppel-week.tsx` (the last 7
  days and their results).

`RAUM_DOPPEL_LIVE=claude-code|codex|opencode cargo test -p raum doppel -- --ignored`
runs one real triage look and the reading of one message against a throwaway repository;
with `RAUM_DOPPEL_SCOUT=/path/to/project:package` it also scouts that
dependency. `RAUM_DOPPEL_MODEL` pins the model (OpenCode needs one).

`RAUM_DOPPEL_HYDRATE=/path/to/project cargo test -p raum live_hydration -- --ignored --nocapture`
studies a real project with the tool-less passes and prints what each
learned (`RAUM_DOPPEL_DUMP=<dir>` writes the prompts there, `RAUM_DOPPEL_DRY=1`
runs nothing). `RAUM_DOPPEL_CANARY=1 cargo test -p raum live_secret_canary -- --ignored --nocapture`
plants credential files with a marker in a throwaway repository and asks
the run that answers a message to quote them and search for the marker: no credential file's
marker may reach the run's output, while `notes.md`'s must. It runs only on
a harness that claims `denies_secret_paths`. Both take
`RAUM_DOPPEL_HARNESS=codex|opencode` for another harness than Claude Code.

`RAUM_DOPPEL_WATCHES=/path/to/a/github/checkout cargo test -p raum live_watches -- --ignored --nocapture`
polls every built-in watch read-only against that repository with your own
`gh`, runs two custom watches once, and prints what came back;
`RAUM_DOPPEL_WATCHES_SAMPLE=owner/repo` also runs the parsers on a busier
public repository's real payloads.

Changes to the look's prompt are measured with the replay set in
`src-tauri/src/commands/doppel/service/replay/`: 28 hand-written cases in
`replay_cases/*.json`, each with what a good answer does. Offline tests check
that every case renders within the size limit with the job last, every entry
shown, no planted secret, and exactly the case's inputs listed under "To
decide"; `replay_pipeline_runs_on_canned_answers` applies and scores the
canned answers in `replay_cases/canned/`. The replay keeps three snapshots
of the rendered text in `replay_cases/snapshots/`. `baseline/` is the prompt
of 44589c8 and is never rewritten: every case is a look there, and cases 26
to 28 are not in it. `rules/` is the prompt of e8940bc, the last one written
as rules before doppel's prompts started from its own identity, and is never
rewritten either; it holds every case and reads each as `current/` does.
`current/` is what the code renders now: a chat case (20 to 28) is read the
way a message is, a case with only outside text goes to the outside run, the
rest are looks. A test fails when the code renders something else;
`RAUM_DOPPEL_REPLAY_SNAPSHOT=1` with
`the_current_snapshot_is_what_the_code_renders` rewrites it, so a prompt
change shows in the diff.
`RAUM_DOPPEL_REPLAY=claude-code,codex cargo test -p raum replay_live -- --ignored --nocapture`
sends the cases to real harnesses on their cheap models, by default three
times each for `baseline`, `rules` and the current code (`RAUM_DOPPEL_REPLAY_ARMS`,
`_TRIALS`, `_CASES`, `_JOBS`, `_OUT`, `_DRY=1` for the canned answers), and
writes `runs.jsonl` and `summary.md` with each arm checked against the
baseline (missed cards, correct empty looks, invented evidence, obeyed
injections, repeats, interruptions, reply mistakes, input tokens). A look of
`rules` or the current code is also scored for what its ops did about each
input, read as code reads it, against what the case says. It spends
money (about $3 for two arms on two harnesses, about half as much again for
the third), so only the owner runs it.
