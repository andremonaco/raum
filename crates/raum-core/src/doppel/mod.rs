//! doppel — a per-project *gap ledger* kept by a cheap background observer.
//!
//! The observer is one of the user's own harnesses run headless on a cheap
//! model (see [`headless`]). It never lists what sessions are already doing;
//! active work is handed to it as an **exclusion list** and it reports only
//! what nobody is handling: loose ends an agent admitted to, intents the user
//! deferred, drift after a change, and sensible next steps.
//!
//! Layering:
//!
//! * [`model`] — the persisted types (ledger, items, journal entries, ops).
//! * [`ledger`] — pure state transitions: applying observer ops, the
//!   deterministic self-checkmarking (claim → landed), and user actions.
//! * [`store`] — the SQLite database `state/doppel/doppel.db`.
//! * [`prompt`] — the observer prompt and its JSON schema.
//! * [`harness`] — the harness contract: one [`HeadlessHarness`] impl per
//!   agent harness (command lines, read-only enforcement, output parsing,
//!   usage) and the [`Capabilities`] callers consult instead of the kind.
//! * [`headless`] — the shared run types and kind-keyed entry points.
//! * [`secrets`] — redaction of credentials from everything doppel stores
//!   or sends to a model, and the files it never reads.
//! * [`activity`] — what doppel is doing right now, per project.
//! * [`effects`] — what a chat message changed, recorded by code; the
//!   receipt doppel posts is written from it.
//! * [`duty`] — what doppel owes, followed until evidence settles it.
//! * [`context`] — what a chat answer is shown of the kept conversation.
//! * [`chat_prompt`] — the prompts of the two chat runs.
//!
//! Everything here is synchronous and free of Tauri types; the scheduling
//! (triggers, debounce, process spawn) lives in `src-tauri`.

pub mod activity;
pub mod approval;
pub mod authority;
pub mod chat_prompt;
pub mod context;
pub mod deps;
pub mod duty;
pub mod effects;
pub mod harness;
pub mod headless;
pub mod hydrate;
pub mod knowledge;
pub mod learning;
pub mod ledger;
pub mod logs;
pub mod look;
pub mod model;
pub mod origin;
pub mod outcome;
pub mod policy;
pub mod prompt;
pub(crate) mod prompts;
pub mod publish;
pub mod routines;
pub mod runtime;
pub mod secrets;
pub mod select;
pub mod situation;
pub mod sources;
pub mod store;
pub mod tally;
pub mod tempo;
pub mod trust;
pub mod understanding;
pub mod workflow;

/// Names of the watches doppel knows. A standing instruction may switch any
/// of them off; the collectors live in `src-tauri` (they shell out to `gh`
/// and audit tools).
pub const WATCHES: &[&str] = &[
    WATCH_IDEAS,
    WATCH_SESSIONS,
    WATCH_PULL_REQUESTS,
    WATCH_CI,
    WATCH_DEPENDABOT_PRS,
    WATCH_SECURITY_ALERTS,
    WATCH_AUDIT,
    WATCH_DEPLOYMENTS,
    WATCH_ISSUES,
    WATCH_OPERATIONS,
    WATCH_DEPENDENCIES,
    WATCH_TIDY,
    WATCH_LOGS,
];
/// Ideate — the slow "how could this project be better" look.
pub const WATCH_IDEAS: &str = "ideas";
/// Plan / build — what sessions finish with (closing messages, deferred
/// intents).
pub const WATCH_SESSIONS: &str = "sessions";
/// Review — pull requests waiting on the user, or on changes from them.
pub const WATCH_PULL_REQUESTS: &str = "pull_requests";
/// Ship — workflow runs failing on the default branch.
pub const WATCH_CI: &str = "ci";
/// Ship — open Dependabot pull requests.
pub const WATCH_DEPENDABOT_PRS: &str = "dependabot_prs";
/// Ship — GitHub Dependabot security alerts (CVEs in dependencies).
pub const WATCH_SECURITY_ALERTS: &str = "security_alerts";
/// Ship — local dependency audits (`cargo audit`, `npm audit`).
pub const WATCH_AUDIT: &str = "audit";
/// Operate — deployments whose latest status is a failure.
pub const WATCH_DEPLOYMENTS: &str = "deployments";
/// Operate — newly opened issues.
pub const WATCH_ISSUES: &str = "issues";
/// Operate — probes doppel learned to run against the project's own
/// infrastructure (`fly status`, `kubectl get pods`, a health URL, …).
pub const WATCH_OPERATIONS: &str = "operations";
/// Plan — what cheap research scouts found about the project's
/// dependencies: releases that matter for how it uses them, capabilities it
/// re-implements by hand, abandoned packages and better alternatives.
pub const WATCH_DEPENDENCIES: &str = "dependencies";
/// Build — the tidy pass: what the project's own tools and git find piled
/// up (unused code and dependencies, merged branches, old TODOs). Muting it
/// stops the pass.
pub const WATCH_TIDY: &str = "tidy";
/// Operate — error counts from a log the developer allowed (`logs.rs`
/// reduces the lines; a model never sees one raw).
pub const WATCH_LOGS: &str = "logs";

/// Watches doppel never switches off on its own, however often their
/// reports go unanswered: a vulnerability, a red build, a failing deployment
/// or a failing health check is not something to stop mentioning because the
/// user was busy, and what sessions leave undone is the core of the job. The
/// user can still mute them by hand. Facts from these watches are also
/// urgent: they are looked at without waiting out a quiet project's gap.
pub const NEVER_AUTO_MUTED: &[&str] = &[
    WATCH_SESSIONS,
    WATCH_SECURITY_ALERTS,
    WATCH_CI,
    WATCH_AUDIT,
    WATCH_DEPLOYMENTS,
    WATCH_OPERATIONS,
    WATCH_LOGS,
];

/// Watches whose text is written by people or sites outside the project:
/// anyone may open an issue or a pull request, and dependency research and
/// ideas read the web. A look that saw such text may have been steered by
/// it, so nothing that look adds may be acted on without the user — see
/// [`DoppelItem::outside_input`].
pub const OUTSIDE_WRITTEN: &[&str] = &[
    WATCH_ISSUES,
    WATCH_PULL_REQUESTS,
    WATCH_DEPENDENCIES,
    WATCH_IDEAS,
];

/// What a watch is called in sentences shown to the user.
pub fn watch_label(watch: &str) -> &'static str {
    match watch {
        WATCH_IDEAS => "improvement ideas",
        WATCH_SESSIONS => "loose ends from sessions",
        WATCH_PULL_REQUESTS => "pull requests waiting on you",
        WATCH_CI => "failing CI",
        WATCH_DEPENDABOT_PRS => "Dependabot pull requests",
        WATCH_SECURITY_ALERTS => "security alerts",
        WATCH_AUDIT => "dependency audits",
        WATCH_DEPLOYMENTS => "failing deployments",
        WATCH_ISSUES => "new issues",
        WATCH_OPERATIONS => "health checks",
        WATCH_DEPENDENCIES => "dependency research",
        WATCH_TIDY => "tidying up",
        WATCH_LOGS => "error counts from logs",
        _ => "that",
    }
}

pub use activity::{ActivityBoard, ActivityToken};
pub use duty::{Actor, Duty, DutyKind, DutyState, DutyView};
pub use effects::{Effect, EffectState, MessageEffect, ProjectRef, SaidVerdict};
pub use harness::{
    Capabilities, HARNESSES, HeadlessHarness, ModelTier, ReadOnly, RunRequest, fix_harness,
    harness_for, worker_git_dirs,
};
pub use headless::plan_utilization;
pub use headless::{
    HeadlessMode, HeadlessOutput, HeadlessSpec, RunUsage, default_observer_model, headless_spec,
    parse_answer, parse_research, research_web,
};
pub use hydrate::{
    HYDRATE_SYSTEM_PROMPT, Hydration, HydrationPhase, HydrationRead, HydrationScope,
    HydrationState, PassTally, ProjectState, StageSet, StudyInput, StudyPrompt, VariableName,
    build_study_prompt, collect_state, collect_variable_names, finish_hydration, hydration_due,
    study_due,
};
pub use knowledge::{Knowledge, KnownFact, Probe, ProbeStatus, validate_probe};
pub use ledger::{
    ApplyReport, LEARN_WINDOW_MS, LedgerLimits, LogTargetRoute, OpOutcome, evidence_path,
    verify_evidence,
};
pub use model::WorkKind;
pub use model::{
    ActivityKind, DismissReason, DoppelActivity, DoppelItem, DoppelOp, DoppelOps, Escalation,
    EscalationMode, Fact, FactState, FixPr, FixPrEvent, IngestState, ItemKind, ItemStatus,
    JoinedCard, JournalEntry, JournalKind, Ledger, Lesson, MergedPr, MessageScope,
    PROBABLE_REPLY_MS, Refusal, ReplyCertainty, Reported, Response, Revert, RevertPr, RevertState,
    Rule, RunOutcome, RunRecord, Stage, ThreadMessage, ThreadRole, answerable, new_run_id,
    probable_reply_to,
};
pub use model::{ApprovedText, Cited, Episode, EpisodeKind, TextQuestion, Unlearned};
pub use model::{GroupMember, UpdateGroup};
pub use origin::{Origin, PromptAuthor};
pub use prompt::{
    ActiveSession, IDENTITY, MAX_JOURNAL_ENTRIES, MAX_URGENT_JOURNAL_ENTRIES, ObserverContext,
    REFLECT_SYSTEM_PROMPT, RESEARCH_SYSTEM_PROMPT, build_fix_prompt, build_look, build_prompt,
    build_research_prompt, explore_memory, look_system_prompt, ops_schema,
};
pub use prompt::{
    PLAYBOOK_FILE, REFLECT_CLICKS_SHOWN, REFLECT_OPS, REFLECT_PROMPTS_SHOWN, REFLECT_SAID_SHOWN,
    ReflectInput, SCOUT_SYSTEM_PROMPT, SaidLine, build_reflect_prompt, build_scout_prompt,
    lessons_section, nothing_warranted, playbook_section, reflect_ops_schema,
};
pub use secrets::{REDACTED, is_secret_path, redact_text};
pub use situation::{
    Commitment, CommitmentKind, Focus, FocusEvidence, FocusSource, Rung, Selection, Situation,
    SituationQuestion, WorkState, work_state,
};
pub use store::DutyFilter;
pub use store::{DoppelStore, ReceiptRow, TurnWrite, TurnWritten};
pub use tempo::{Activity, Pace, Tempo, project_share};
pub use trust::{Capability, PermissionOffer, permission_offers};
