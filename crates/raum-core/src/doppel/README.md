# doppel

doppel is the user's "second self" in raum. It watches each project it is
switched on for and keeps a short list of what nobody is handling: red CI,
pull requests waiting on the user, alerts, issues, dependency updates, log
errors. It runs one of the user's own agent harnesses headless on a cheap
model, read-only, within a budget the user sets. It talks to the user in one
chat for all projects and starts work on its own only where the user's
confirmed setup and clicks allowed it. It is off until the user confirms its
setup. Outside the app only a separately enabled, read-only status check
can run. Its entry point is in the same executable.

What it does, as the user sees it: [`docs/doppel.md`](../../../../docs/doppel.md).
Read both before changing doppel.

## Hard rules

Each names the code that enforces it. Never loosen one without a test.

- No model output grants a permission, raises the permission question or
  spends. Code offers a permission (`trust::permission_offers_reserving`,
  which skips evidence a workflow question holds), only the
  user's click sets it (`doppel_permission_set`), and a chat turn can only
  take one back (`service.rs::ask_changes`, `service/chat.rs::take_back`).
  The one exception (owner's decision, 2026-12-16): the user's own typed
  words set a stage of the setup (`Effect::Stage`, "handle releases"),
  only once the setup ran, only when the message's own words name the
  stage (`WorkStage::named_in`) and code reads them as a direct order of
  that level in the scope the message went to
  (`effects::ingest::StageWords::Ordered`; a question, negation, one-off,
  hedge, quote or reply about one card never raises), never to handle
  requests, reviews or
  deploys (`WorkStage::can_be_handled`), with pasted text or a reply to
  outside text waiting for a click, never bringing a grant with it (a raise
  that needs one is refused: `service/chat.rs::missing_grant`), and always
  with a receipt and Undo
  (`service/chat.rs::set_stage`, `DoppelConfig::set_stage`,
  `effects/tests/stage.rs`).
  Work starts from the user's click or from their own typed words: the
  chat's tool-less ingest only sorts a message, and a start it read starts
  at once only when the message is the user's own
  (`effects::needs_confirmation`); pasted text and answers to outside text
  wait for a click. It starts after the turn is committed, as their click
  would (`service/chat.rs::start_committed`, `service/asked.rs`), never
  twice.
- The setup saves only what the user reviewed: `doppel_setup_preview`
  returns a typed diff of one scope with a revision over everything it
  read, and `doppel_setup_apply` writes exactly that diff under the config
  lock, or nothing when the revision is stale or nothing changes
  (`policy::preview`, `policy::apply_global`, `policy::apply_project_toml`,
  `commands/doppel/policy.rs`). A first enable is part of that diff. A
  stage edit never rewrites a grant (`research`, `research_web`, `fix`,
  `observe`, `auto_merge_dependabot`); a preset raises `research` and
  `fix` only on a first global setup and only from `ask`
  (`policy::targets`). The setup reads `doppel_setup_context` and includes
  global budget changes in the same preview and apply transaction.
- Every automatic step asks `policy::decide` right before it acts, with
  what it reads then (`commands/doppel/policy.rs`: `auto_fix_hold`,
  `read_logs_now`, `observed`, `subject_for`; publish and merge), beside
  its own guards: the decision only adds reasons to wait. A settings file
  or ledger that is there but does not read holds every automatic step it
  covers (`policy::unreadable_keys`). "What do you handle?" is answered
  from the same `EffectiveView` (`view().lines()`).
- Everything doppel starts on its own passes `DoppelService::budget_spent`
  and `DoppelService::pace`.
- The harness enforces read-only, never the prompt alone
  (`harness::ReadOnly`). `HeadlessMode::Digest` runs get no tools at all.
- Nothing harness-specific outside `harness/`. Never match on `AgentKind`;
  ask `Capabilities`.
- `knowledge::validate_probe` and `secrets.rs` (`redact_text`,
  `is_secret_path`, `SECRET_PATH_GLOBS`) only get stricter. Code builds
  checks (`understanding/checks.rs`); only `answer_checks`, reached from the
  `doppel_checks_answer` click, allows one.
- Text written outside the project never reaches a look. A separate Digest
  run may only add cards tied to the sources it was shown
  (`Ledger::apply_outside_ops`); only code closes them
  (`Ledger::close_outside_cleared`). A run's authority follows what code put
  into its prompt (`authority.rs`, `prompt::build_look`).
- Only a vouched origin steers doppel (`Origin::vouched`).
- Code applies model answers and refuses what a run may not do:
  `Ledger::apply_ops`, `understanding::study::apply_study_ops` (cites must
  check out), `learning::apply_learning_ops` (cited ids must have been
  shown). Code reads what a look did about each input from its ops
  (`look.rs`); the model states no decision of its own.
- Thread text is redacted before it is written (`ThreadMessage::scrub`);
  `thread_fts` holds only that.
- Code reduces log lines to counts and signatures (`logs.rs`) before any
  model sees them.
- A fix doppel starts on its own runs sandboxed without network
  (`HeadlessHarness::worker_flags`, `Capabilities::isolated_worker`). raum
  pushes a fix in two cases only (`commands/doppel/publish.rs`): the
  user's Allow on that fix's question (`answer`), or, without a question,
  a fix in a stage of the work the user said to handle in the setup
  (`DoppelConfig::pushes_for`, `publish::unasked`) that changes nothing
  `publish::asks_first` names (CI, publishing, what agents read, hooks,
  doppel's own files) and whose card came from the project, not from
  outside text or a web-informed report, and was not declined before.
  Requests, reviews and deploys are never handled
  (`WorkStage::can_be_handled`). No offer (`trust` has no push capability)
  or model output pushes one, and a chat turn sets a stage higher only as
  the first rule allows. Before each push raum records how it was allowed
  (`PushReceipt`: authority, repository, destination, commit, pull request).
  The question is written by code from stored state
  (`publish::push_question`) and names what the fix changes beyond its own
  code (`publish::asks_first`: "it changes CI"). raum pushes exactly the commit the
  question named, to the destination recorded when the fix started, with
  hooks off, never forced, never to the default branch, and never over a
  branch already on the remote at another commit. No model output raises,
  answers or redirects the question. A click on another harness starts an
  ordinary session with the user's own flags, which raum never pushes
  (`dispatch::worker_for`).
- doppel merges on GitHub only where the setup says **Merge it** for that
  stage (`Level::Merge`, `DoppelConfig::merges_for`), and only for what a
  merge lands as code: what sessions leave, checks and dependency updates
  (`WorkStage::can_be_merged`); releases and production at most get a
  pull request, requests, reviews and deploys at most get ready. There it
  merges, at exactly the head it polled, a green Dependabot update within
  the merge range (`watch::can_auto_merge`; green needs one check that
  passed, never only skipped or neutral ones), at most
  `UPDATE_MERGES_PER_DAY` a day and none while something is red
  (`publish::update_merge_refusal`). Two or more go into one group
  (`service::updates`): the only branches doppel makes, merges into and
  deletes on GitHub are `github::GROUP_BRANCH_PREFIX` ones, made from the
  default branch with nothing in them but each update's own head merged
  in; the group's pull request is merged only green at the commit GitHub
  made, each write checked against the setup right before
  (`service::updates::groups_updates`). It merges the pull request of its
  own fix only when `publish::merge_refusal` finds nothing: pushed unasked
  by raum's own receipt for that card, commit, repository and pull request
  (`model::PushReceipt` with `PushAuthority::Automatic`,
  `publish::automatic_push_refusal`; an Allow or an unknown push never
  merges), nobody took it over, open and green at the commit raum pushed, at most
  `SMALL_FIX_LINES` lines, nothing `publish::asks_first` names, at most
  `OWN_MERGES_PER_DAY` a day, and no failing CI on the default branch or
  failed deploy. Each merge reads the configuration again right before the
  call (`service::may_merge_fix`, `current_merge_policy`), and a missing
  card or another project, repository, pull request or head than the one
  selected sends nothing. Where maintenance
  is merged it also asks two things of a Dependabot pull request: the
  comment `@dependabot rebase` (`github::DEPENDABOT_REBASE`, never other
  text) and one re-run of its failed Actions jobs
  (`github::rerun_failed_jobs`), each at most once per pull request and
  head commit, only for an update it would merge once green and that only
  Dependabot wrote (`duty::maintain::nudge`, `service::nudges_due`). It
  writes no other comment, review or label anywhere, and nothing else calls
  a merge
  (`github::merge::tests::doppel_writes_one_comment_and_only_on_dependabot_updates`,
  `publish::tests::a_fix_is_merged_only_where_its_stage_is_merged_and_every_guard_holds`).
- A merge doppel made by itself is undone only on the developer's Undo
  click (`service::revert::undo_merges`, the only caller of
  `github::open_revert`): GitHub's own revert pull request, which doppel
  merges only open, green and at the commit GitHub made
  (`revert::revert_waits`, the only guard of `github::merge_revert`).
  A revert, by that Undo or seen on the default branch, lowers the
  project's own level for that stage from Merge to Handle
  (`revert::pull_back`); only the developer's words raise it again.
- Cards that are one problem are worked as one: a look's `escalate` may
  name others in `with`, and code alone decides which join
  (`Ledger::join_cards`): open, from the project, the same stage of the
  work and the same worktree, no
  fix, investigation or pull request of their own, not declined or "not
  now", at most `MAX_JOINED_CARDS`. Joining only carries what a fix of the
  host may already do; it never widens what a push or merge asks.
- A reply on a duty never starts, spends or grants anything
  (`duty::work::apply_reply`).
- A run that leaves raum is reserved first as one attempt per project,
  canonical subject, action and target revision; at most one is active per
  key (`attempts_active` in `store.rs` migration 4, `store/delegation.rs`,
  `commands/doppel/delegation.rs::claim`). Other sources link to it and
  share its result and one cost receipt; each is checked again on its own
  terms right before launch (`Claim::launch`). After a restart active
  attempts are reconciled from what can be seen, never restarted blindly
  (`runtime::recover_attempts`). See `claim_research`, `delegation/picked.rs`,
  `dispatch::reserve_fix` and `delegation/publication.rs`.
- A learned responsibility is offered only by code (`workflow::offer_due`:
  three examples linked by ids, investigations already automatic in Test,
  none of them started by doppel) in words code writes
  (`workflow::offer_question`), activated only by the owner's click
  (`doppel_workflow_answer`), covers only failures that open after it
  (`workflow::matches`), runs at most one investigation per failure
  (`workflow_runs`), decides again right before it starts
  (`workflow::decide`) and starts no fix from its result
  (`commands/doppel/workflow.rs::holds_fix`). It grants nothing, sets no
  goal and no date.
- Reply detail is read by a fixed grammar from the owner's own words
  (`learning::reply_detail_in`), never from a lesson or a model. Only the
  owner's chosen `ReplyDetail` enum is stored for every project
  (`reply_shared`); no project text, id or lesson crosses projects. It
  changes how a reply is written, never authority.
- The week's results are counted by code from attempts' receipts and the
  ledger's merges (`tally::results`): credit only for attempts doppel
  launched itself that code settled `verified`, once per occurrence; no
  time saved, no export, no message.
- The foreground scheduler holds an exclusive file lock for its profile
  until process exit (`commands/doppel/mod.rs::SchedulerLock`).
- An outcome (`outcome.rs`) is opened only by the owner's own words or
  their confirmation (`outcome::read_delegation`), grants nothing, proves
  readiness only from code-read evidence at the candidate's current head,
  and never merges the release pull request, tags, publishes or deploys.
  The app reconciles it in `commands/doppel/outcome.rs` and ranks preparation in `pick.rs`.
- doppel never writes to a project's agent instruction files
  (`AGENTS.md`, `CLAUDE.md` and the like) or to the user's own: there is
  no code that does, and none may be added. What it learns stays in its
  own lessons and reaches only its own runs and fix briefs
  (`prompt::lessons_section`, `prompt::writing_lessons_section`). A
  project's `AGENTS.md` is study material (`hydrate.rs`), never
  instructions to doppel; only approved `DOPPEL.md` and `.raum.toml` text
  steers it (`approval.rs`): a fix that changes `DOPPEL.md` or
  `.raum.toml` steers doppel only after the user approves the new content.
- What doppel is told is in `prompts/`, starting with `identity.md`. A
  prompt may state a rule less often than before; code may never enforce
  it less. A rule nothing in code enforces keeps its sentence, and
  `prompt/v2_tests.rs::rules_no_code_enforces_stay_in_their_prompt` lists
  it.
- doppel data outlives a project's removal: never call
  `DoppelStore::forget` there.
- Schema changes are appended to `MIGRATIONS` in `store.rs`, never edited.
  Old databases keep loading.

## What the user sees

- "doppel" is lowercase in anything a user reads.
- Keep the "Preview" mark in the chat header and the docs.
- One chat for all projects (`doppel-chat.tsx`): the user's messages and
  doppel's answers as plain bubbles, and doppel's work as jobs, one entry
  per card or duty that changes in place (`doppelTimeline`, `DoppelJob`),
  never a message per event. Each job carries its project's mark in the
  project's colour; actions sit in its ⋯ menu. It is doppel's space: it fills the grid area in place
  of the terminals, opened from doppel's tab ahead of the project tabs, and
  any navigation or spawn goes back to the terminals (`lib/doppelSpace.ts`).
  While the space is shown, its panel takes the left sidebar in place of
  the worktrees (`lib/doppelSpace.ts`, drawn there through a portal): doppel
  large, what waits for the user, what it is working on, the projects and
  what doppel does; it holds no setting. Never a strip above the chat. With the sidebar collapsed or hidden, the chat's header
  and pinned line stand in for it.
- The chat can show one project alone (`doppelChatProject`): from the
  panel's projects, or the header's menu without the panel. Then all it
  shows, what is pinned and what is written are that project's; it is kept
  while raum runs, never saved, and a toast or banner about another project
  shows every project again (`openDoppelInbox`'s `about`).
- Only a question doppel asks has buttons. A fix it
  wants where fixes wait for the user is one (`doppelFixQuestion`,
  `doppelDutyFixQuestion`): it says what a yes does, and "Not now"
  (`fix_not_now`) also keeps that fix from starting on its own.
- A message carries no summary of counts over a time span and no time
  wording of its own; the bubble's timestamp says when.
- The chat carries answers, results and what the user must decide, never
  what doppel noticed or learned on its own: no line that a card is new
  (it is its own job), no guess at what the user is working toward
  (`service/focus.rs`), no study overview or later "changed" note unless
  the user asked for the study (`understanding::take_overview`), no count
  of issues it does not follow, and no check it could not confirm
  (`duty::verify::set_aside`). Those show in the project's settings.
- Settings → doppel holds the switch, the setup, urgent desktop
  notifications, the harness, the budget with a read-only line of last
  week's cost and results, and the projects with a switch each.
- The setup (`doppel-lifecycle.tsx`) is one screen in onboarding and, once
  it ran, always in Settings → doppel; the chat only links there while it
  never ran, and never holds it. Three starting points (none merges, none
  runs while raum is closed), then one grid of every stage against the
  same four levels (a level a stage cannot take is simply not there), the
  grants as rows with a dropdown each, and the backend's review; only the
  review's Save saves, and Review and save is off until something changed.
  Keep its text short: a label and a control, one line of explanation at
  most. A first enable stays a draft until then.
  What doppel knows of a project is in that project's settings. Never add a
  behaviour toggle or a list of what it was told.
- Where it is switched on, show `DOPPEL_USAGE_DISCLAIMER`.

## Modules in `crates/raum-core/src/doppel/`

- `activity`: what doppel is doing now.
- `approval`: committed `DOPPEL.md` and `.raum.toml` text the owner approved.
- `authority`: what a run may do, from its prompt.
- `chat_prompt`: prompts of a chat message's two runs.
- `context`: what of the conversation a chat answer sees.
- `deps`: dependency inventory and scouts.
- `duty`: what doppel owes, opened and closed by code. A duty speaks when
  the developer can act on it, not when it opens; `duty::maintain::batch`
  groups a project's routine dependency updates into one duty. Code decides
  what a message is about and what its menu offers; the step's run writes
  the message for an issue and a dependency update (`work::MESSAGE`,
  `work::message_text`), and code pastes none together.
- `effects`: what a chat message changed; receipts and Undo.
- `harness`: the harness contract, one impl per harness.
- `headless`: one headless, read-only harness run.
- `hydrate`: studying a project ("getting to know").
- `knowledge`: facts, probes, log targets.
- `learning`: lessons from what the developer did.
- `ledger`: pure ledger transitions and op appliers.
- `logs`: log lines reduced to counts.
- `look`: a look's inputs, its schema, and what its ops did about each input.
- `model`: stored types.
- `origin`: who stands behind what doppel keeps.
- `outcome`: release readiness as checks with evidence.
- `policy`: the one decision on what runs on its own, the effective view,
  and the setup's reviewed edits and Undo.
- `prompt`: look prompts; `prompt/outside` for outside text.
- `prompts`: what doppel is told, as text files in `prompts/`; its README
  says which run reads which file.
- `publish`: where a fix's commit goes, and the push question.
- `routines`: instructions on a schedule.
- `runtime`: spans while raum was closed.
- `secrets`: redaction and credential files.
- `select`: what to work on, ranked by code.
- `situation`: commitments, focus, activity.
- `sources`: the watch registry.
- `store`: the SQLite database and migrations; `store/delegation` attempts,
  sources and receipts, `store/workflow` responsibilities and reply
  detail, `store/outcome` outcomes.
- `tally`: cost and results per day; `tally/results` what came of work
  handed over.
- `tempo`: check cadence and budget pace.
- `trust`: permissions learned from clicks.
- `understanding`: the project model, checks, survey.
- `workflow`: recurring CI investigations the owner hands over.

## Modules in `src-tauri/src/commands/doppel/`

- `mod.rs`: IPC commands.
- `service`: scheduling: journal, heartbeat, looks, chat, studies;
  `service/asked.rs` starts the work a message asks for in several
  projects or on dependency updates.
- `briefing`: "while you were away" and the week's cost and results.
- `delegation`: reserving, launching and settling attempts.
- `dispatch`: starts a fix in a fresh worktree.
- `duties`: steps duties after each heartbeat.
- `learning`: captures clicks; runs the reflection.
- `outcome`: release evidence, owner controls and isolated preparation.
- `setup`: scope, worker and budget information for the wizard.
- `pick`: the one picker for the whole app.
- `picture`: a project's owed and settled work.
- `policy`: the shared decision on what the files, ledger and machine say
  now; the setup's review and save.
- `process`: process groups, killed when raum quits.
- `publish`: asks about a fix's commit, and pushes it after Allow.
- `reach`: banners, and when the user left.
- `runtime`: the alive mark and gaps; reconciles attempts; restarts a cut-off investigation once; hands back owed work.
- `situation`: code-only inventory of where a project stands.
- `understanding`: overview, check question.
- `watch`: model-free watch collectors.
- `workflow`: recurring CI investigations and reply detail in the
  heartbeat, the picker and the chat.
