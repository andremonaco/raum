//! Persisted doppel types. The ledger is JSON (not TOML): it is machine-owned
//! state the user never hand-edits, and items carry free-form multi-line text.

use std::sync::atomic::{AtomicU16, Ordering};

use serde::{Deserialize, Serialize};

use super::origin::{Origin, PromptAuthor};
use super::publish::Destination;
use super::secrets::redact_text;
use crate::agent::AgentKind;

/// What sort of gap an item describes. Drives the row glyph only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    /// Something an agent said it skipped, or the user said "later" about.
    #[default]
    LooseEnd,
    /// Something missing next to a change: a test, a doc, a migration.
    Gap,
    /// Something likely to bite: a failing check nobody owns, a collision.
    Risk,
    /// A sensible next step nobody has started.
    Next,
}

impl ItemKind {
    /// Lenient parse of the observer's free-text kind.
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "gap" => Self::Gap,
            "risk" => Self::Risk,
            "next" => Self::Next,
            _ => Self::LooseEnd,
        }
    }
}

/// Item lifecycle. `Open → Claimed → Landed → Done` is the self-checkmarking
/// path; the rest are exits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    /// Nobody is handling it.
    #[default]
    Open,
    /// A harness session is working on it.
    Claimed,
    /// The claiming session finished; the observer has not verified yet.
    Landed,
    /// Verified handled (by the observer, with a note) or ticked by the user.
    Done,
    /// The user rejected it. Kept as memory so it is not proposed again.
    Dismissed,
    /// Hidden until `snoozed_until_ms`.
    Snoozed,
    /// No longer relevant (observer retired it, or it aged out).
    Retired,
    /// The user saw it and did nothing for days. Counts as "not interested".
    Ignored,
}

impl ItemStatus {
    /// Counts against the per-project cap of visible items.
    pub fn is_live(self) -> bool {
        matches!(
            self,
            Self::Open | Self::Claimed | Self::Landed | Self::Snoozed
        )
    }
}

/// Why the user dismissed an item. Fed back to the observer verbatim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DismissReason {
    #[default]
    NotWanted,
    AlreadyDone,
    Wrong,
}

impl DismissReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotWanted => "not wanted",
            Self::AlreadyDone => "already done",
            Self::Wrong => "wrong",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct DoppelItem {
    /// Short stable id (6 hex chars). Also the `doppel:<id>` claim marker.
    pub id: String,
    /// Imperative, one line.
    pub title: String,
    /// One or two sentences: why this matters now.
    pub why: String,
    pub kind: ItemKind,
    /// Concrete pointers: `path:line`, a commit, a quote.
    pub evidence: Vec<String>,
    /// Ready-to-run instruction for a harness that picks the item up.
    pub prompt: String,
    /// Worktree path the item belongs to, when it is not the project root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    pub status: ItemStatus,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    /// raum session id working on (or that worked on) the item.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_harness: Option<AgentKind>,
    /// How it was resolved / why it was retired or reopened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snoozed_until_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dismiss_reason: Option<DismissReason>,
    /// Report of the stronger agent doppel dispatched to look into this.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub research: Option<String>,
    /// Who stands behind `research` (plan 70 A7): `ModelFromProject` for an
    /// investigation without the web on a card from the project,
    /// `ModelFromOutsideText` when it could read web pages (a click, or one
    /// doppel started on its own where `research_web` is on) or the card
    /// came from outside text. `Unknown` before A7 or without a report; a
    /// report of unknown origin counts as outside text.
    #[serde(skip_serializing_if = "Origin::is_unknown")]
    pub research_origin: Origin,
    /// Watch that produced the fact behind this item (`security_alerts`, …).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watch: Option<String>,
    /// Fact keys this item covers (`security_alerts:42`). Lets doppel
    /// recognise the same report again however it is worded.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    /// Distinct days on which the inbox was opened while this item was
    /// open, and the last such day. "Left alone" needs the item to have been
    /// in front of the user several times, not one glance.
    pub seen_days: u32,
    pub last_seen_day: u64,
    /// The user asked for this item to be investigated.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub research_requested: bool,
    /// An investigation of it is running: set when one starts, cleared when
    /// it ends. Still set when raum starts, it was cut off by the quit (or
    /// a crash).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub research_running: bool,
    /// What a look wanted a stronger agent to do with this while that was
    /// set to "when I click": shown on the card as doppel's recommendation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended: Option<EscalationMode>,
    /// The pull request a fix started from doppel opened, as last seen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr: Option<FixPr>,
    /// The current claim was a look's own reading ("a session is already on
    /// this"), not the user starting work from the card. Raising something
    /// a session already had in hand is a miss, not a hit.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub claimed_by_look: bool,
    /// What this was about ended by itself after the user had left it
    /// alone (the pull request was reviewed on GitHub, the alert closed):
    /// they handled it somewhere doppel cannot see.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub handled_outside: bool,
    /// The look that added this had read text written outside the project
    /// (an issue, someone's pull request, the web), or another item that
    /// had. Such an item is the user's to act on: doppel never starts a fix
    /// for it on its own, whatever the model labelled it. Set by raum from
    /// what the look was shown, never by the model.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub outside_input: bool,
    /// The session working on this was started from doppel (by the user
    /// from the card, or by doppel itself). Its usage is doppel's usage.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dispatched: bool,
    /// Tokens that dispatched session has used so far.
    pub dispatch_input_tokens: u64,
    pub dispatch_output_tokens: u64,
    /// What that session has cost so far at list price (an estimate on a
    /// subscription), in millionths of a dollar. 0 = not priced.
    pub dispatch_cost_micros: u64,
    /// When those numbers were last read off the session's transcript.
    pub dispatch_at_ms: u64,
    /// When a session was started from doppel on this item. 0 = never.
    pub dispatched_at_ms: u64,
    /// That session was a fix doppel started on its own, not a click.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dispatch_auto: bool,
    /// The branch the fix was started on, as git created it (any branch
    /// prefix included) — what its pull request is recognised by.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_branch: Option<String>,
    /// The worktree that fix was started in, so the card can point at it
    /// after its session is gone. Set and replaced with [`Self::fix_branch`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_worktree: Option<String>,
    /// The harness that fix runs on. raum publishes the fix only when it is
    /// one that can be kept from pushing
    /// ([`Capabilities::isolated_worker`](super::harness::Capabilities::isolated_worker))
    /// and [`Self::fix_destination`] was recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_harness: Option<AgentKind>,
    /// Where raum sends that fix's commit (`commands/doppel/publish.rs`),
    /// recorded when the fix started, without credentials. `None`: raum does not
    /// publish this fix (a click on a harness that cannot be kept from
    /// pushing; the developer pushes it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_destination: Option<Destination>,
    /// The session that fix runs in, as started. Kept when the claim moves.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_session: Option<String>,
    /// A prompt reached that session that neither doppel nor raum wrote (the
    /// developer typed, another session sent, or nobody can tell): the fix
    /// is theirs now and raum does not push it. From the delivery record,
    /// never from the text ([`Ledger::note_fix_prompt`](super::Ledger::note_fix_prompt)).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fix_taken_over: bool,
    /// raum left the fix to the developer and said why on the card; it
    /// publishes nothing more of it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fix_handed_over: bool,
    /// The commit raum pushed for that fix, last.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_pushed: Option<String>,
    /// What raum recorded about pushing that fix, before the push left raum
    /// and after: under whose authority, and the exact repository,
    /// destination, commit and pull request. Only a receipt of an automatic
    /// push of exactly the commit at the pull request's head lets doppel
    /// merge it on its own (`commands/doppel/publish.rs::merge_decision`).
    /// `None`: not pushed, or pushed before receipts; never merged on its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_push_receipt: Option<PushReceipt>,
    /// The developer said no to pushing a commit of this fix: no automatic
    /// attempt starts on it until they start one.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fix_declined: bool,
    /// The developer answered doppel's question whether to fix this with
    /// "Not now": it is not asked again, and no automatic attempt starts on
    /// it until they start one.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fix_not_now: bool,
    /// The stage the custom watch or routine this came from declared (set
    /// by raum when the card is added). Built-in watches have theirs in
    /// [`DoppelItem::stage`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_stage: Option<Stage>,
    /// The last attempt to start a fix failed at this time. 0 = never.
    pub fix_failed_at_ms: u64,
    /// When the item last went from live to closed. 0 = live, or closed
    /// before this was recorded (then `updated_at_ms` stands in).
    pub closed_at_ms: u64,
    /// Why the run that added this was started, when selection started it
    /// on its own (`Selection::reason`, made by code): what the card's
    /// "Why this?" shows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub because: Option<String>,
    /// The developer asked for this card in the chat, in message `seq`. Their
    /// own task is no verdict on what doppel raises.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_seq: Option<u64>,
    /// Cards that joined this one because one change settles them all
    /// ([`Ledger::join_cards`](super::Ledger::join_cards)): its fix, branch
    /// and pull request take them along.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub joined: Vec<JoinedCard>,
    /// The card this one joined: closed, its work goes on there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joined_into: Option<String>,
}

/// A card that joined another, as its fix needs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct JoinedCard {
    pub id: String,
    pub title: String,
    pub why: String,
    pub prompt: String,
}

/// Where in the software lifecycle something sits. doppel is meant to keep
/// company from the first idea to the running system, so every item and
/// every watch belongs to one stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// What could this project become? Improvements, product gaps.
    Ideate,
    /// Decided-but-not-started: deferred intents, obvious next steps.
    Plan,
    /// Work in flight: what sessions skipped or left unverified.
    Build,
    /// Pull requests waiting on someone.
    Review,
    /// Getting it out safely: CI, dependencies, vulnerabilities.
    Ship,
    /// The running system: deployments, incoming issues.
    Operate,
}

impl Stage {
    pub const ALL: [Self; 6] = [
        Self::Ideate,
        Self::Plan,
        Self::Build,
        Self::Review,
        Self::Ship,
        Self::Operate,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ideate => "ideate",
            Self::Plan => "plan",
            Self::Build => "build",
            Self::Review => "review",
            Self::Ship => "ship",
            Self::Operate => "operate",
        }
    }
}

/// The pull request behind an item: where a fix doppel started ended up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct FixPr {
    pub number: u64,
    pub url: String,
    /// `open`, `merged` or `closed`.
    pub state: String,
    /// `green`, `red`, `pending` or `none`.
    pub checks: String,
    /// The commit that merged it, once merged (`mergeCommit.oid`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_sha: Option<String>,
    /// Its branch's head commit (`headRefOid`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    /// Its title, as GitHub has it: what the chat's receipt names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Lines it adds and removes, as GitHub counts them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub additions: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deletions: Option<u64>,
    /// The paths it changes, as GitHub lists them: what decides whether
    /// doppel may merge it on its own.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

/// Under whose authority raum pushed a fix's commit. The discriminants
/// keep Unknown the narrowest even though serde requires it last.
/// Only [`PushAuthority::Automatic`] lets doppel merge the fix's
/// pull request on its own; an approval of one push is no approval to merge.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum PushAuthority {
    /// The developer's Allow on that fix's push question.
    Owner = 1,
    /// No question: the setup said to handle the fix's stage and nothing
    /// about the fix asked first.
    Automatic = 2,
    /// Nobody can tell: raum found the commit on the remote without having
    /// recorded first that it was about to push it. Also what an older build
    /// reads a newer authority as.
    #[default]
    #[serde(other)]
    Unknown = 0,
}

/// What raum records about pushing a fix's commit
/// (`commands/doppel/publish.rs`). Written before the push leaves raum,
/// confirmed once the remote shows the commit, and bound to the pull request
/// once that is known. A publication a quit cut off resumes under the
/// narrower of the authority it started with and the one it resumes under,
/// never a broader one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct PushReceipt {
    pub authority: PushAuthority,
    /// The card whose fix it is.
    pub item_id: String,
    /// `host/owner/repo` of the destination, lowercase; empty when its URL
    /// names no such repository (a local path).
    pub repository: String,
    /// Where the commit goes: remote URL, branch and base.
    pub destination: Destination,
    /// The commit.
    pub commit: String,
    /// The remote showed `commit` on the branch after raum's push, or after
    /// a push recorded here before a quit cut it off.
    pub confirmed: bool,
    /// The pull request raum opened, or found open, for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<u64>,
    /// When this was last written.
    pub at_ms: u64,
}

impl PushReceipt {
    /// Whether this records exactly this push: the same card, destination
    /// and commit.
    #[must_use]
    pub fn is_for(&self, item_id: &str, destination: &Destination, commit: &str) -> bool {
        !item_id.is_empty()
            && !commit.is_empty()
            && self.item_id == item_id
            && &self.destination == destination
            && self.commit == commit
    }
}

/// What changed about an item's pull request since it was last seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixPrEvent {
    Opened,
    Merged,
    /// Closed without merging.
    Closed,
    ChecksFailed,
    ChecksPassed,
}

impl DoppelItem {
    /// Its investigation's report is text from outside the project (it read
    /// web pages, or the card did, or nobody recorded which): a fix brief
    /// that carries it is outside text too (plan 70 A7).
    #[must_use]
    pub fn research_is_outside(&self) -> bool {
        self.research.is_some() && !self.research_origin.vouched()
    }

    /// Watch-shaped category used for learning and muting: the watch the
    /// item came from, else `ideas` for a next step and `sessions` for
    /// anything read off a session.
    pub fn category(&self) -> &str {
        match self.watch.as_deref() {
            Some(watch) if !watch.is_empty() => watch,
            _ if self.kind == ItemKind::Next => crate::doppel::WATCH_IDEAS,
            _ => crate::doppel::WATCH_SESSIONS,
        }
    }

    pub fn stage(&self) -> Stage {
        use crate::doppel as d;
        if let Some(stage) = self.source_stage {
            return stage;
        }
        match self.watch.as_deref().unwrap_or_default() {
            d::WATCH_IDEAS => Stage::Ideate,
            d::WATCH_PULL_REQUESTS => Stage::Review,
            d::WATCH_CI | d::WATCH_DEPENDABOT_PRS | d::WATCH_SECURITY_ALERTS | d::WATCH_AUDIT => {
                Stage::Ship
            }
            d::WATCH_DEPLOYMENTS | d::WATCH_ISSUES | d::WATCH_OPERATIONS | d::WATCH_LOGS => {
                Stage::Operate
            }
            d::WATCH_DEPENDENCIES => Stage::Plan,
            _ if self.kind == ItemKind::Next => Stage::Plan,
            _ => Stage::Build,
        }
    }

    /// The stage of the developer's work it belongs to, as the setup names
    /// them: what that stage's level lets doppel do about it on its own.
    #[must_use]
    pub fn work_stage(&self) -> crate::config::WorkStage {
        use crate::config::WorkStage;
        use crate::doppel as d;
        match self.watch.as_deref().unwrap_or_default() {
            d::WATCH_IDEAS | d::WATCH_ISSUES => WorkStage::Plan,
            d::WATCH_PULL_REQUESTS => WorkStage::Review,
            d::WATCH_CI => WorkStage::Test,
            d::WATCH_DEPENDABOT_PRS
            | d::WATCH_SECURITY_ALERTS
            | d::WATCH_AUDIT
            | d::WATCH_DEPENDENCIES
            | d::WATCH_TIDY => WorkStage::Maintain,
            d::WATCH_DEPLOYMENTS => WorkStage::Deploy,
            d::WATCH_OPERATIONS | d::WATCH_LOGS => WorkStage::Operate,
            _ => match self.stage() {
                Stage::Ideate | Stage::Plan => WorkStage::Plan,
                Stage::Build => WorkStage::Build,
                Stage::Review => WorkStage::Review,
                Stage::Ship => WorkStage::Release,
                Stage::Operate => WorkStage::Operate,
            },
        }
    }

    /// Worth interrupting the user for: a risk, or anything in the review,
    /// ship or operate stage. Ideas, plans and loose ends only light the
    /// dot. Mirrors `doppelToastworthy` in `frontend/src/lib/doppel.ts`.
    pub fn toastworthy(&self) -> bool {
        self.kind == ItemKind::Risk
            || matches!(self.stage(), Stage::Review | Stage::Ship | Stage::Operate)
    }

    /// When the item was closed; `None` while it is live.
    pub fn closed_at(&self) -> Option<u64> {
        if self.status.is_live() {
            None
        } else if self.closed_at_ms > 0 {
            Some(self.closed_at_ms)
        } else {
            Some(self.updated_at_ms)
        }
    }

    /// What the user's handling of this item says about its worth.
    pub fn response(&self) -> Response {
        // The developer's own task says nothing about what doppel raises.
        if self.requested_seq.is_some() {
            return Response::None;
        }
        let claimed = self.claimed_by.is_some() || self.claimed_harness.is_some();
        // A fix doppel started on its own is doppel acting, not the user:
        // it says nothing about their interest until they merge it.
        let by_doppel = self.dispatch_auto;
        let merged = self.pr.as_ref().is_some_and(|pr| pr.state == "merged");
        let engaged = (claimed && !self.claimed_by_look && !by_doppel)
            // Survives a reopen, which clears who claimed it.
            || (self.dispatched && !by_doppel)
            // An investigation doppel started on its own says nothing about
            // the user's interest; only one they asked for does.
            || self.research_requested
            || self.dismiss_reason == Some(DismissReason::AlreadyDone)
            // The user merged doppel's fix.
            || (by_doppel && merged);
        match self.status {
            // "It's wrong" is a verdict on this card, not on its category —
            // but this card must not come back.
            ItemStatus::Dismissed if self.dismiss_reason == Some(DismissReason::Wrong) => {
                Response::Wrong
            }
            // Left alone here, dealt with elsewhere: no verdict either way.
            ItemStatus::Ignored if self.handled_outside => Response::None,
            ItemStatus::Dismissed | ItemStatus::Ignored => Response::Rejected,
            _ if engaged => Response::Acted,
            _ if self.claimed_by_look => Response::Redundant,
            _ => Response::None,
        }
    }
}

/// How the user responded to something doppel reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    /// No verdict yet, or it resolved by itself.
    #[default]
    None,
    /// They started a session on it, had it investigated, or said it was
    /// already done — it was worth raising.
    Acted,
    /// They dismissed it, or saw it and let it sit.
    Rejected,
    /// They said it was wrong. Never raised again, but no verdict on the
    /// category it came from.
    Wrong,
    /// A session already had it in hand when doppel raised it: not worth
    /// raising, through no lack of interest.
    Redundant,
}

impl Response {
    /// The user turned this down: the same thing must not be raised again.
    pub fn blocks_repeat(self) -> bool {
        matches!(self, Self::Rejected | Self::Wrong)
    }
}

/// One line of doppel's permanent memory: something it has told the user,
/// kept long after the item itself is pruned from the ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Reported {
    pub id: String,
    pub title: String,
    /// Watch-shaped category: `sessions`, `ideas`, `security_alerts`, …
    pub category: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    pub response: Response,
    pub at_ms: u64,
    /// The card was made from outside text ([`DoppelItem::outside_input`]).
    /// `None` on lines kept before this was recorded: their source decides
    /// (`authority::reported_is_outside`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outside: Option<bool>,
}

/// A standing instruction from the user ("stop flagging Dependabot PRs").
/// `watch`, when set, switches that whole watch off deterministically; the
/// text is always shown to the triage model as well.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Rule {
    pub id: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watch: Option<String>,
    pub created_at_ms: u64,
    /// doppel wrote this itself after its reports in a category kept going
    /// unanswered. Shown as such; removing it resets what it learned.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub learned: bool,
    /// Who stands behind it: the developer (a chat `rule` op), or raum's
    /// own learning (`observed_by_code`). `unknown` on rules from before.
    pub origin: Origin,
}

/// What a watch last reported under one key, so a heartbeat only journals
/// facts that are new or changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct FactState {
    pub digest: String,
    pub first_seen_ms: u64,
    /// Since when it is the case: the source's own date when it gave one
    /// (`Fact::since_ms`), else when doppel first saw it. 0 on facts
    /// stored before the source's date was kept.
    pub since_ms: u64,
    /// The fact's one-line summary, kept so "no longer the case" can say
    /// what is no longer the case.
    pub summary: String,
}

/// Something a watch observed outside the sessions: an open security alert,
/// a red default branch, a Dependabot PR. Produced without any model.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Fact {
    /// Stable identity, e.g. `security_alerts:42`.
    pub key: String,
    pub watch: String,
    /// One line, shown to the triage model and (via an item) to the user.
    pub summary: String,
    /// Extra lines: URL, affected package, failing job.
    pub detail: String,
    /// When the source says it started (a pull request opened, a
    /// deployment failed), unix ms; 0 when it gave no date. Not part of the
    /// fact's digest: a date alone is never news.
    pub since_ms: u64,
}

impl Fact {
    /// Keep watch output safe for the ledger and journal.
    pub fn redact(&mut self) {
        self.key = redact_fact_key(&self.key);
        self.summary = super::secrets::redact_text(&self.summary);
        self.detail = super::secrets::redact_text(&self.detail);
    }
}

pub(super) fn redact_fact_key(key: &str) -> String {
    // Keep the watch prefix used to reconcile missing facts. The suffix
    // can come from an external workflow, package or environment name.
    if let Some((watch, suffix)) = key.split_once(':') {
        format!("{watch}:{}", super::secrets::redact_text(suffix))
    } else {
        super::secrets::redact_text(key)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThreadRole {
    User,
    #[default]
    Doppel,
    /// A system line: "merged #12", "research finished".
    Event,
}

/// How sure raum is about which message a developer's message answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyCertainty {
    /// They picked Reply on it, or doppel posted it answering them.
    Explicit,
    /// It was doppel's newest message when they wrote.
    Probable,
}

/// One message of the per-project conversation with doppel. A message is
/// identified by `(project, seq)`; trimming the thread never renumbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ThreadMessage {
    pub seq: u64,
    pub at_ms: u64,
    pub role: ThreadRole,
    pub text: String,
    /// Ledger item this message is about, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    /// The `seq` of the message this one answers. On a developer's message:
    /// the doppel message they replied to. On what a chat turn posts: the
    /// developer's message it answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_certainty: Option<ReplyCertainty>,
    /// The run that posted it ([`RunRecord::id`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// The duty this message tells about ([`crate::doppel::duty::Tell`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duty_id: Option<String>,
    /// A duty's tell that stays pinned until the developer answers it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub urgent: bool,
    /// Which projects the message is about: the one it was written to, or
    /// every project (`@all`). Only the developer's messages set it.
    #[serde(skip_serializing_if = "MessageScope::is_project")]
    pub scope: MessageScope,
    /// How far raum got with a developer's message ([`IngestState`]); `None`
    /// on doppel's rows, events and messages from before it was recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ingest: Option<IngestState>,
    /// The lessons a weekly message names. A reply to that message makes
    /// the reflection run at once (`learning::reflection_due`), so the
    /// developer corrects a lesson by answering.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lesson_ids: Vec<String>,
}

/// Where a developer's message to doppel stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IngestState {
    /// Nothing committed yet.
    Pending,
    /// Its effects and receipt are committed and a reply is owed.
    Answering,
    /// The turn is complete.
    Done,
    /// Ingesting it or committing what it changed failed; the message offers
    /// Send again.
    Failed,
}

impl ThreadMessage {
    /// Replace every credential in what this message says. Done before a
    /// message is written; redacting twice changes nothing.
    pub fn scrub(&mut self) {
        if !self.text.is_empty() {
            self.text = redact_text(&self.text);
        }
    }
}

/// How long after doppel's message the developer's next one is taken as
/// probably answering it.
pub const PROBABLE_REPLY_MS: u64 = 12 * 60 * 60 * 1000;

/// A message the developer can answer: one of doppel's, or an event about a
/// card.
#[must_use]
pub fn answerable(m: &ThreadMessage) -> bool {
    match m.role {
        ThreadRole::Doppel => true,
        ThreadRole::Event => m.item_id.is_some(),
        ThreadRole::User => false,
    }
}

/// The message a developer's new message most likely answers: the newest
/// answerable one posted after their previous message, when it is younger
/// than [`PROBABLE_REPLY_MS`]. `None` when they have written since it.
#[must_use]
pub fn probable_reply_to(thread: &[ThreadMessage], now_ms: u64) -> Option<u64> {
    thread
        .iter()
        .rev()
        .take_while(|m| m.role != ThreadRole::User)
        .find(|m| answerable(m))
        .filter(|m| now_ms.saturating_sub(m.at_ms) < PROBABLE_REPLY_MS)
        .map(|m| m.seq)
}

/// Why code did not apply an op. Code only, never stored; it becomes an
/// effect's note once effects are recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// This kind of run may not do that (a rule outside a chat turn).
    NotHere,
    /// The run read text from outside the developer's team, or the card the
    /// op names was made from such text (only code or the developer closes
    /// that).
    OutsideText,
    /// An add without evidence that holds up.
    NoEvidence,
    /// Already there.
    Duplicate,
    /// The developer turned it down before.
    TurnedDown,
    /// The developer switched that category off.
    SwitchedOff,
    /// No room left.
    Full,
    /// No such item, rule, fact or probe.
    NotFound,
    /// The item is not in a state the op applies to.
    WrongState,
    /// A resolve while its watch still reports it.
    StillReported,
    /// A resolve while its fix's pull request is open.
    PrOpen,
    /// A resolve without saying what was checked.
    NoCheck,
    /// The developer's own, or not this run's to remove.
    Protected,
    /// Asking again about a capability that is already off.
    AlreadyOff,
    /// Not a valid op, or empty.
    Invalid,
    /// Nothing to note: the text is empty.
    Empty,
}

/// Which projects a message, or what it changed, is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MessageScope {
    /// The project the message was written to.
    #[default]
    Project,
    /// Every project.
    All,
}

impl MessageScope {
    #[must_use]
    pub fn is_project(&self) -> bool {
        *self == Self::Project
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EscalationMode {
    /// Read-only investigation by a stronger agent; reports into the thread.
    Research,
    /// A stronger agent changes code in a fresh worktree and opens a PR.
    Fix,
}

impl EscalationMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "research" => Some(Self::Research),
            "fix" => Some(Self::Fix),
            _ => None,
        }
    }
}

/// The triage model asked for a stronger agent on `item_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Escalation {
    pub item_id: String,
    pub mode: EscalationMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    /// The observer changed the ledger.
    Changed,
    /// The observer looked and had nothing to say — the expected common case.
    #[default]
    Nothing,
    Failed,
}

/// What doppel is busy with. One per in-flight piece of work: the face and
/// the inbox say it, and a run records which of them it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    /// The heartbeat is polling the watches and the fixes' pull requests.
    Watching,
    /// Running the read-only probes the user allowed.
    Probing,
    /// Merging green Dependabot pull requests.
    Merging,
    /// A triage look.
    Looking,
    /// A triage look answering what the user wrote in the thread.
    Answering,
    /// Studying how the project is built, shipped and run.
    Studying,
    /// Thinking over how its reports were taken.
    Reflecting,
    /// A stronger agent investigating one item.
    Researching,
    /// The slow "how could this project be better" look.
    Ideas,
    /// Cheap online scouts researching the project's dependencies.
    Scouting,
    /// A fix's worktree and session are being created.
    StartingFix,
    /// One model step inside a duty: an issue, a dependency update, a tidy
    /// pass, an exploration, an error in a log.
    Duty,
}

/// One thing doppel is doing right now. Lives in memory only (see
/// [`crate::doppel::activity::ActivityBoard`]); after a restart nothing is
/// in flight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoppelActivity {
    pub kind: ActivityKind,
    /// The item it is about: the one being researched or fixed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    /// Progress in a few words: the dependency being scouted, the probe
    /// being run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// doppel started this on its own; the user did not ask for it.
    pub auto: bool,
    pub started_at_ms: u64,
}

/// One observer run, kept for the transparency footer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct RunRecord {
    /// Names the run on what it posts ([`ThreadMessage::run_id`]). Empty on
    /// runs recorded before runs had ids. See [`new_run_id`].
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub at_ms: u64,
    /// What sort of run this was. `None` on runs recorded before this was;
    /// the flags below still tell looks, studies, scouts and research apart.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<ActivityKind>,
    /// `true` for a stronger-tier (research) run.
    pub strong: bool,
    /// `true` for a study of the project (not a look: it must neither
    /// delay the next look nor use up the look budget).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub study: bool,
    /// `true` for a look the user asked for (chat, "check now"). Not
    /// counted against the background budget.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub manual: bool,
    /// `true` for a cheap online research scout (counted against its own
    /// daily budget).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub scout: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<AgentKind>,
    pub model: String,
    pub duration_ms: u64,
    /// Reported by the harness (Claude Code and OpenCode do).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// When the harness reported no cost: the run's tokens at the API
    /// prices the usage readout uses
    /// ([`super::headless::RunUsage::estimate`]). `None` when it did, or the
    /// model is unknown or has no price. A run's cost is the one or the
    /// other.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_cost_usd: Option<f64>,
    /// Prompt tokens (cached and uncached) and output tokens of the run.
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub outcome: RunOutcome,
    pub added: u32,
    pub resolved: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What selection picked for this run (`select::rank_work`), when it
    /// was started for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection: Option<super::situation::Selection>,
    /// Selection alone started this run: nothing new had happened.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub elective: bool,
    /// The duty this run was one step of (`kind` is then
    /// [`ActivityKind::Duty`]). It counts against the day's looks, never
    /// toward the gap before the next look.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duty: Option<String>,
    /// The run read only text written outside the project (plan 70 §3.2):
    /// it could add cards that wait for the developer, nothing else.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub outside: bool,
}

/// A new run id: the time in hex and a counter, unique within this process
/// and practically across restarts.
#[must_use]
pub fn new_run_id(now_ms: u64) -> String {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{now_ms:x}-{n:04x}")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Ledger {
    pub items: Vec<DoppelItem>,
    /// Per-project pause. The global switch lives in `config.toml`.
    pub paused: bool,
    /// Sequence number of the last journal entry an observer run consumed.
    pub journal_cursor: u64,
    /// The same for the run that reads outside text (plan 70 §3.2). `None`
    /// until the first look after it existed, which starts it at
    /// [`Self::journal_cursor`]: what earlier looks read is not read again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outside_cursor: Option<u64>,
    /// Finished turns (journal seq → when kept) a look read but never
    /// judged, because three looks in a row failed on them: shown again to
    /// the next look until one judges them, for a week at most
    /// ([`crate::doppel::duty::UNJUDGED_KEEP_MS`]).
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub unjudged_turns: std::collections::BTreeMap<u64, u64>,
    /// Newest last. Trimmed to [`crate::doppel::ledger::MAX_RUN_HISTORY`].
    pub runs: Vec<RunRecord>,
    /// Every run counted by day (UTC day number), kept for
    /// [`crate::doppel::tally::KEEP_DAYS`]: what a week of runs cost and
    /// did, after the run history above is gone.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub days: std::collections::BTreeMap<u64, crate::doppel::tally::RunDay>,
    /// Standing instructions for this project.
    pub rules: Vec<Rule>,
    /// Last report per fact key (see [`FactState`]).
    pub facts: std::collections::BTreeMap<String, FactState>,
    /// When the watches last ran for this project.
    pub last_beat_ms: u64,
    /// When each watch last actually got an answer.
    pub checked_at_ms: std::collections::BTreeMap<String, u64>,
    /// Watches that could not be read on the last heartbeat, and why.
    pub blind: std::collections::BTreeMap<String, String>,
    /// When the slow "how could this project be better" look last ran
    /// successfully, before explorations became duties
    /// (`duty::evolve`): read once as the last exploration's date
    /// (`WorkMemory::evolve_done_ms`), then left alone.
    pub last_ideas_ms: u64,
    /// Capabilities (`doppel::trust::Capability::key`) the user answered
    /// "keep asking" for: doppel does not offer to do them on its own again.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keep_asking: Vec<String>,
    /// The user last opened the thread at this time; newer open items make
    /// the dot light up.
    pub seen_at_ms: u64,
    /// Everything doppel ever reported here and how the user responded.
    pub memory: Vec<Reported>,
    /// Per category: only responses after this time count towards learning.
    /// Set when the user removes a learned instruction ("try again").
    pub learn_since: std::collections::BTreeMap<String, u64>,
    /// What doppel knows about how the project is built, shipped and run,
    /// and the probes it observes it with.
    pub knowledge: crate::doppel::knowledge::Knowledge,
    /// When and how much the project is being worked on — what its tempo is
    /// read from.
    pub activity: crate::doppel::tempo::Activity,
    /// Per dependency (`npm:solid-js`): when it was last researched.
    pub scouted: std::collections::BTreeMap<String, crate::doppel::deps::ScoutState>,
    /// What doppel has concluded about this developer and project from how
    /// its reports were taken — shown to every run, and to the user.
    #[serde(deserialize_with = "lessons_in_force")]
    pub lessons: Vec<Lesson>,
    /// What the reflection took back since the weekly message last said
    /// so, at most `learning::MAX_LESSONS`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unlearned: Vec<Unlearned>,
    /// The exact content of a `DOPPEL.md` or of `.raum.toml`'s instructions
    /// the developer said doppel may follow, one per path (plan 70 A6,
    /// `doppel::approval`). Only text whose blob is here is project text.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub approved_texts: Vec<ApprovedText>,
    /// The content the developer said no to, one per path: not asked about
    /// again until it changes.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub declined_texts: Vec<ApprovedText>,
    /// The open questions whether doppel may follow such a text as it is
    /// now, one per path, raised by code only (`approval::sync_questions`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub text_questions: Vec<TextQuestion>,
    /// When the weekly message on what doppel picked up was last posted.
    pub last_weekly_ms: u64,
    /// When doppel last thought over how its reports were taken,
    /// successfully.
    pub last_reflect_ms: u64,
    /// A failed reflection waits until this before it is tried again.
    pub reflect_retry_at_ms: u64,
    /// Pull requests doppel merged on its own (green Dependabot bumps),
    /// newest last. Trimmed to [`crate::doppel::ledger::MAX_MERGED_KEPT`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub merged: Vec<MergedPr>,
    /// What doppel asked of each listed Dependabot pull request on its own
    /// (a rebase, a re-run), by number, at its head.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub nudged: std::collections::BTreeMap<u64, crate::doppel::duty::maintain::Nudged>,
    /// The pull request doppel opened to merge several Dependabot updates
    /// together, while it is open.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_group: Option<UpdateGroup>,
    /// After a group failed its checks: at most this many updates go into
    /// the next one, halved each time until one is merged alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_limit: Option<usize>,
    /// Dependabot pull requests doppel leaves alone at these heads (by
    /// number): already in a group it merged, or in one someone closed or
    /// changed. A new head is a new update.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub ungrouped: std::collections::BTreeMap<u64, String>,
    /// Where the project stands: commitments, focus, what was observed.
    #[serde(skip_serializing_if = "crate::doppel::situation::Situation::is_empty")]
    pub situation: crate::doppel::situation::Situation,
    /// How the project works, stage by stage (plan 25). Empty until the
    /// study fills it; an old ledger loads with an empty model.
    #[serde(skip_serializing_if = "crate::doppel::understanding::Understanding::is_empty")]
    pub understanding: crate::doppel::understanding::Understanding,
    /// What the work kinds remember between their duties (plan 60): since
    /// when issues are followed, findings judged worth keeping, …
    #[serde(skip_serializing_if = "crate::doppel::duty::work::WorkMemory::is_empty")]
    pub work: crate::doppel::duty::work::WorkMemory,
}

/// A pull request doppel merged by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct MergedPr {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub at_ms: u64,
    /// The pull request of doppel's own fix, not a Dependabot update.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fix: bool,
    /// The line that told the merge: its Undo is there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_seq: Option<u64>,
    /// It was reverted: by doppel on the developer's Undo, or by anyone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reverted: Option<Revert>,
}

/// The pull request that merges several Dependabot updates together. Its
/// branch is made on GitHub from the default branch with each update's own
/// commit merged in; nothing else is in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateGroup {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub branch: String,
    /// The commit GitHub has it at after the last update went in: the only
    /// one doppel merges.
    pub head_sha: String,
    pub opened_ms: u64,
    pub members: Vec<GroupMember>,
    /// The repository allows merge commits: the group is merged with one,
    /// which marks each update's own pull request merged too.
    pub merge_commit: bool,
}

/// One Dependabot update in an [`UpdateGroup`], at the head it went in at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct GroupMember {
    pub number: u64,
    pub title: String,
    pub head_sha: String,
}

/// A revert of a merge doppel made by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Revert {
    pub at_ms: u64,
    /// The revert pull request doppel opened on the developer's Undo;
    /// `None` when the revert was seen on the default branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr: Option<RevertPr>,
}

/// The pull request that reverts a merge, opened on the developer's Undo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct RevertPr {
    pub number: u64,
    pub url: String,
    /// The commit GitHub made for it: the only one doppel merges.
    pub head_sha: String,
    pub state: RevertState,
}

/// Where a revert pull request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RevertState {
    /// Open: doppel merges it once its checks pass on its head.
    #[default]
    Open,
    Merged,
    /// Its checks failed, it was closed or changed by someone: the
    /// developer's now.
    Yours,
}

/// Something doppel learned about what this developer wants from it, in a
/// sentence, with what it rests on. Unlike a [`Rule`] it switches nothing
/// off: it shifts what the model looks for. Runs are shown how often it was
/// borne out and when last, and weigh it themselves
/// (`prompt::lessons_section`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Lesson {
    pub id: String,
    pub text: String,
    /// `values` (reports they act on), `avoids` (reports they turn down),
    /// or `habit` (how they want work done).
    pub kind: String,
    pub created_at_ms: u64,
    /// When the newest thing it rests on happened (for a lesson stored
    /// before that was kept: when it last changed).
    pub updated_at_ms: u64,
    /// Who it rests on, set by code from what it cites
    /// (`learning::apply_learning_ops`): the developer's typed words, or
    /// their clicks. A lesson from before origins were recorded is
    /// `Unknown` and reaches no run.
    pub origin: Origin,
    /// What it rests on.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<Cited>,
}

impl Lesson {
    /// May be shown to a run at all: it rests on the developer.
    #[must_use]
    pub fn reaches_runs(&self) -> bool {
        self.origin.vouched()
    }

    /// May go into a run that writes code: a `habit` whose evidence is the
    /// developer's own typed words.
    #[must_use]
    pub fn may_reach_writing_run(&self) -> bool {
        self.kind == "habit" && self.origin == Origin::DeveloperTyped
    }
}

/// The lessons as stored. One stored while lessons had states and marked
/// `contradicted` (the developer went against it) is dropped as it loads:
/// nothing else would keep it from runs now.
fn lessons_in_force<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Lesson>, D::Error> {
    #[derive(Deserialize)]
    struct Stored {
        #[serde(flatten)]
        lesson: Lesson,
        #[serde(default)]
        state: Option<String>,
    }
    Ok(Vec::<Stored>::deserialize(d)?
        .into_iter()
        .filter(|s| s.state.as_deref() != Some("contradicted"))
        .map(|s| s.lesson)
        .collect())
}

/// A sentence the reflection took back: a lesson it dropped, or the old
/// text of one it rewrote. Kept until the weekly message has said so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Unlearned {
    /// The lesson's id; still among the lessons when only its text changed.
    pub id: String,
    pub text: String,
    pub at_ms: u64,
    /// What the developer said or did that went against it; empty when
    /// nothing bore it out any more.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub because: Vec<Cited>,
}

/// One exact content of a project text that steers doppel (`DOPPEL.md`, or
/// the instructions in `.raum.toml`), and when the developer answered for
/// it (plan 70 A6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ApprovedText {
    /// Relative to the project root: `DOPPEL.md`, `.raum/DOPPEL.md` or
    /// `.raum.toml`.
    pub path: String,
    /// `doppel::approval::blob_of` the content as read.
    pub blob: String,
    pub at_ms: u64,
}

/// doppel's question whether it may follow a project text as it is now
/// (plan 70 A6). Raised by code when it sees content nobody approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct TextQuestion {
    pub path: String,
    pub blob: String,
    /// What "Show the file" expands: the text, redacted, at most
    /// `approval::PREVIEW_CHARS`.
    pub preview: String,
    pub asked_ms: u64,
    /// An earlier content of this path was approved.
    pub changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum JournalKind {
    /// The user submitted a prompt to a session.
    #[default]
    Prompt,
    /// A session finished a turn. `text` is the tail of its final message.
    Completed,
    /// A session ended a turn in an error.
    Errored,
    /// A watch reported something new or changed. `session` holds the watch
    /// name, `text` the fact.
    Fact,
    /// A previously reported fact is gone (alert fixed, branch green again).
    FactCleared,
    /// The user wrote to doppel in the thread.
    UserMessage,
}

/// One line of `journal.jsonl`: what happened in the project, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct JournalEntry {
    pub seq: u64,
    pub at_ms: u64,
    pub kind: JournalKind,
    pub session: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<AgentKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// For watch reports: the fact key (`security_alerts:42`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub text: String,
    /// For prompts: who wrote it, as decided where raum delivered it
    /// (`crate::provenance`). Missing on prompts journalled before authors
    /// were recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<PromptAuthor>,
    /// For a finished turn: the branch and head of the directory the
    /// session ran in, and whether it had uncommitted work (untracked files
    /// count), when the turn ended. Missing outside git and on turns
    /// journalled before it was recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<crate::doppel::duty::Revision>,
    /// A session's text while it worked on a card from outside text (its
    /// launch brief carried that text): set by raum when it was journalled
    /// (`authority::session_is_outside`), never from the text.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub outside: bool,
}

impl JournalEntry {
    /// Who wrote this prompt; `Unknown` when nobody recorded it. Never read
    /// from the text. `None` for anything that is not a prompt.
    #[must_use]
    pub fn prompt_author(&self) -> Option<PromptAuthor> {
        (self.kind == JournalKind::Prompt).then(|| self.author.unwrap_or_default())
    }
}

/// Which sort of thing an [`Episode`] records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpisodeKind {
    /// The developer clicked something doppel showed.
    #[default]
    Click,
    /// doppel or an agent acted on its own: a fix, an investigation or a
    /// merge it started, a session a look saw taking a card up.
    Act,
}

impl EpisodeKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::Act => "act",
        }
    }
}

/// Something that happened, kept for learning (table `episodes`, kept by
/// age: `learning::EPISODE_KEEP_MS`). What the developer typed to their
/// agents is never one: typed prompts stay in the journal, and messages to
/// doppel in the thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Episode {
    /// The row id, assigned by the store; `0` before it is written.
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub id: i64,
    pub at_ms: u64,
    pub kind: EpisodeKind,
    pub actor: super::duty::Actor,
    /// The raum session involved, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// What it was about: a card id, a capability, a check or a pull request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// The card's category (`DoppelItem::category`), when it was about one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// What it was about in words (a card's title). Redacted and clipped by
    /// the store before the write.
    pub text: String,
    /// What was clicked or done: `dismiss`, `dismiss_wrong`, `already_done`,
    /// `snooze`, `restore`, `started`, `fix`, `research`, `allow`, `deny`,
    /// `forget`, `merge`, `claim`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_zero_i64(n: &i64) -> bool {
    *n == 0
}

/// What a lesson rests on, written `P<seq>` (a typed prompt
/// in the journal), `S<seq>` (the developer's message to doppel in the
/// thread) or `E<id>` (an [`Episode`]): the ids the reflection run is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Cited {
    Prompt(u64),
    Said(u64),
    Episode(i64),
}

impl std::fmt::Display for Cited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Prompt(seq) => write!(f, "P{seq}"),
            Self::Said(seq) => write!(f, "S{seq}"),
            Self::Episode(id) => write!(f, "E{id}"),
        }
    }
}

impl std::str::FromStr for Cited {
    type Err = String;

    /// `P12`, `S3`, `E40`; surrounding space and a lowercase letter are
    /// accepted, anything else is not an id.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let mut chars = s.chars();
        let (Some(letter), digits) = (chars.next(), chars.as_str()) else {
            return Err(format!("not an id: {s:?}"));
        };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("not an id: {s:?}"));
        }
        let bad = |_| format!("not an id: {s:?}");
        match letter.to_ascii_uppercase() {
            'P' => digits.parse().map(Self::Prompt).map_err(bad),
            'S' => digits.parse().map(Self::Said).map_err(bad),
            'E' => digits.parse().map(Self::Episode).map_err(bad),
            _ => Err(format!("not an id: {s:?}")),
        }
    }
}

impl TryFrom<String> for Cited {
    type Error = String;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<Cited> for String {
    fn from(c: Cited) -> Self {
        c.to_string()
    }
}

/// One ledger operation emitted by the observer. A single flat shape (every
/// field nullable) instead of a tagged union: both Claude Code's
/// `--json-schema` and Codex's strict `--output-schema` accept it as-is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DoppelOp {
    /// `add` | `claim` | `resolve` | `reopen` | `retire` | `escalate` |
    /// `rule` | `unrule` | `know` | `forget` | `probe` | `ask` (handled
    /// before the ledger: it changes the project's settings, not the ledger)
    /// | `verify` (also handled before the ledger: whether a finished turn
    /// ran its checks, which opens the duties doppel follows; `id` is the
    /// turn's journal entry, `kind` one of `skipped`, `passed`, `failed`,
    /// `unknown`, `note` the check, `evidence` one quote from the turn's
    /// final message; `duty::verify::verify_claims`).
    pub op: String,
    pub id: Option<String>,
    pub title: Option<String>,
    pub why: Option<String>,
    pub kind: Option<String>,
    pub evidence: Option<Vec<String>>,
    pub prompt: Option<String>,
    pub worktree: Option<String>,
    /// For `claim`: the raum session id doing the work.
    pub session: Option<String>,
    /// For `resolve` / `reopen` / `retire`: one line of justification. For
    /// `rule`: the instruction text.
    pub note: Option<String>,
    /// For `add` / `escalate`: `research` or `fix` — hand it to a stronger
    /// agent. For `ask`: the capability to ask about again.
    pub mode: Option<String>,
    /// For `add`: the watch the fact came from. For `rule`: a watch to switch
    /// off entirely.
    pub watch: Option<String>,
    /// For `add`: the `[key]`s of the watch reports this item covers.
    pub sources: Option<Vec<String>>,
    /// For `focus` / `promise` (a chat message's ingest): the date the
    /// developer named, as `YYYY-MM-DD`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    /// For a look's `add`: the ids under "To decide" this card comes from
    /// (`j41`). Code derives `sources` and `watch` from them
    /// ([`crate::doppel::look::fill_from_inputs`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inputs: Option<Vec<String>>,
    /// For a look's `escalate` with `fix`: other open cards the same change
    /// settles. Code decides which may join ([`super::Ledger::join_cards`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DoppelOps {
    /// What doppel says in the thread. Only used when the user wrote to it.
    pub reply: Option<String>,
    pub ops: Vec<DoppelOp>,
}

/// The five kinds of work doppel does, none privileged. A focus, a selection
/// and a duty each name one.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum WorkKind {
    /// Clean up, remove, simplify.
    Tidy,
    /// Keep it working: updates, builds, security.
    Maintain,
    /// Help someone who is waiting or stuck.
    Respond,
    /// Build something new or change how it works.
    #[default]
    Evolve,
    /// Keep what is running healthy.
    Operate,
}

impl WorkKind {
    pub const ALL: [Self; 5] = [
        Self::Tidy,
        Self::Maintain,
        Self::Respond,
        Self::Evolve,
        Self::Operate,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tidy => "tidy",
            Self::Maintain => "maintain",
            Self::Respond => "respond",
            Self::Evolve => "evolve",
            Self::Operate => "operate",
        }
    }

    /// Exact lowercase names only: a model's "Respond" or "fix" is not a kind.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toastworthy_mirrors_the_frontend_rule() {
        let item = |kind: ItemKind, watch: Option<&str>| DoppelItem {
            kind,
            watch: watch.map(str::to_string),
            ..DoppelItem::default()
        };
        // Same cases as `doppelToastworthy` in frontend/src/lib/doppel.test.ts.
        assert!(item(ItemKind::Risk, None).toastworthy());
        assert!(item(ItemKind::LooseEnd, Some("pull_requests")).toastworthy());
        assert!(item(ItemKind::LooseEnd, Some("ci")).toastworthy());
        assert!(item(ItemKind::LooseEnd, Some("issues")).toastworthy());
        assert!(!item(ItemKind::LooseEnd, Some("ideas")).toastworthy());
        assert!(!item(ItemKind::Next, None).toastworthy());
        assert!(!item(ItemKind::Next, Some("dependencies")).toastworthy());
        assert!(!item(ItemKind::LooseEnd, None).toastworthy());
        // A risk raised by a planning watch is still worth interrupting for.
        assert!(item(ItemKind::Risk, Some("dependencies")).toastworthy());
        assert!(!item(ItemKind::Gap, Some("sessions")).toastworthy());
    }

    #[test]
    fn records_from_before_activities_still_load() {
        let run: RunRecord =
            serde_json::from_str(r#"{"atMs":5,"study":true,"model":"m","outcome":"changed"}"#)
                .unwrap();
        assert_eq!((run.at_ms, run.kind, run.study), (5, None, true));
        let item: DoppelItem =
            serde_json::from_str(r#"{"id":"ab12cd","fixBranch":"doppel/x-ab12cd"}"#).unwrap();
        assert_eq!(item.fix_worktree, None);
        assert_eq!(item.fix_branch.as_deref(), Some("doppel/x-ab12cd"));
        // Nothing new is written for them either.
        let json = serde_json::to_value(&run).unwrap();
        assert!(json.get("kind").is_none());
        assert!(
            serde_json::to_value(&item)
                .unwrap()
                .get("fixWorktree")
                .is_none()
        );
    }

    #[test]
    fn a_fix_doppel_started_on_its_own_is_not_the_developer_acting() {
        let auto = DoppelItem {
            status: ItemStatus::Claimed,
            claimed_by: Some("raum-codex-1".into()),
            claimed_harness: Some(AgentKind::Codex),
            dispatched: true,
            dispatch_auto: true,
            fix_branch: Some("doppel/fix-ab12cd".into()),
            ..DoppelItem::default()
        };
        assert_eq!(auto.response(), Response::None);
        let landed = DoppelItem {
            status: ItemStatus::Landed,
            ..auto.clone()
        };
        assert_eq!(landed.response(), Response::None);
        let open_pr = DoppelItem {
            pr: Some(FixPr {
                state: "open".into(),
                ..FixPr::default()
            }),
            ..landed.clone()
        };
        assert_eq!(open_pr.response(), Response::None);
        // The developer merged it: that is acting on it.
        let merged = DoppelItem {
            status: ItemStatus::Done,
            pr: Some(FixPr {
                state: "merged".into(),
                ..FixPr::default()
            }),
            ..landed.clone()
        };
        assert_eq!(merged.response(), Response::Acted);
        // A fix they started with a click is theirs.
        let clicked = DoppelItem {
            dispatch_auto: false,
            ..auto.clone()
        };
        assert_eq!(clicked.response(), Response::Acted);
        // Dismissing doppel's fix is still a verdict.
        let dismissed = DoppelItem {
            status: ItemStatus::Dismissed,
            ..auto
        };
        assert_eq!(dismissed.response(), Response::Rejected);
    }

    #[test]
    fn old_rows_load_without_the_new_fields() {
        let message: ThreadMessage = serde_json::from_str(
            r#"{"seq":3,"atMs":9,"role":"user","text":"hi","itemId":"ab12cd"}"#,
        )
        .unwrap();
        assert_eq!(
            (message.seq, message.item_id.as_deref(), message.reply_to),
            (3, Some("ab12cd"), None)
        );
        assert!(message.reply_certainty.is_none() && message.run_id.is_none());
        // Nothing new is written for it either.
        let json = serde_json::to_value(&message).unwrap();
        for key in ["replyTo", "replyCertainty", "runId"] {
            assert!(json.get(key).is_none(), "{key}");
        }

        let entry: JournalEntry = serde_json::from_str(
            r#"{"seq":1,"atMs":2,"kind":"prompt","session":"s","text":"[raum-msg-1a2b3c Message]\nhi\n[/raum-msg-1a2b3c]"}"#,
        )
        .unwrap();
        assert_eq!(entry.author, None);
        // Nobody recorded who wrote it, so it is unknown, whatever it says.
        assert_eq!(entry.prompt_author(), Some(PromptAuthor::Unknown));
        let plain = JournalEntry {
            text: "fix the flaky test".into(),
            ..entry.clone()
        };
        assert_eq!(plain.prompt_author(), Some(PromptAuthor::Unknown));
        assert!(
            serde_json::to_value(&entry)
                .unwrap()
                .get("author")
                .is_none()
        );
        let fact: JournalEntry =
            serde_json::from_str(r#"{"seq":2,"kind":"fact","session":"ci","text":"red"}"#).unwrap();
        assert_eq!(fact.prompt_author(), None);
        let recorded = JournalEntry {
            author: Some(PromptAuthor::Typed),
            ..entry
        };
        assert_eq!(recorded.prompt_author(), Some(PromptAuthor::Typed));

        let run: RunRecord =
            serde_json::from_str(r#"{"atMs":5,"model":"m","outcome":"nothing"}"#).unwrap();
        assert!(run.id.is_empty());
        assert!(serde_json::to_value(&run).unwrap().get("id").is_none());
    }

    #[test]
    fn run_ids_are_distinct() {
        let a = new_run_id(0x1234);
        let b = new_run_id(0x1234);
        assert_ne!(a, b);
        assert!(a.starts_with("1234-"), "{a}");
    }

    #[test]
    fn scrub_redacts_the_text() {
        let key = "sk-ant-api03-abcdefghijklmnop1234";
        let mut message = ThreadMessage {
            text: format!("my key is {key}"),
            ..ThreadMessage::default()
        };
        message.scrub();
        let json = serde_json::to_string(&message).unwrap();
        assert!(!json.contains(key), "{json}");
        assert!(message.text.starts_with("my key is "));
        let once = message.clone();
        message.scrub();
        assert_eq!(message, once);
    }

    #[test]
    fn probable_reply_is_the_newest_doppel_message_of_the_last_hours() {
        const HOUR: u64 = 60 * 60 * 1000;
        let row = |seq: u64, at_ms: u64, role: ThreadRole, item: Option<&str>| ThreadMessage {
            seq,
            at_ms,
            role,
            text: format!("m{seq}"),
            item_id: item.map(str::to_string),
            ..ThreadMessage::default()
        };
        let now = 100 * HOUR;
        let thread = [
            row(1, now - 3 * HOUR, ThreadRole::Doppel, None),
            row(2, now - HOUR, ThreadRole::Doppel, None),
        ];
        assert_eq!(probable_reply_to(&thread, now), Some(2));

        let old = [row(1, now - 13 * HOUR, ThreadRole::Doppel, None)];
        assert_eq!(probable_reply_to(&old, now), None);

        // An event without a card is nothing to answer; one with a card is.
        let events = [
            row(1, now - 2 * HOUR, ThreadRole::Doppel, None),
            row(2, now - HOUR, ThreadRole::Event, None),
        ];
        assert_eq!(probable_reply_to(&events, now), Some(1));
        let card = [
            row(1, now - 2 * HOUR, ThreadRole::Doppel, None),
            row(2, now - HOUR, ThreadRole::Event, Some("ab12cd")),
        ];
        assert_eq!(probable_reply_to(&card, now), Some(2));
        assert!(answerable(&card[1]) && !answerable(&events[1]));

        // The developer wrote since doppel's message: the new one answers
        // nothing in particular.
        let since = [
            row(1, now - 2 * HOUR, ThreadRole::Doppel, None),
            row(2, now - HOUR, ThreadRole::User, None),
        ];
        assert_eq!(probable_reply_to(&since, now), None);
        assert!(!answerable(&since[1]));

        assert_eq!(probable_reply_to(&[], now), None);
    }

    #[test]
    fn activities_serialise_as_the_frontend_reads_them() {
        let activity = DoppelActivity {
            kind: ActivityKind::StartingFix,
            item_id: Some("ab12cd".into()),
            detail: None,
            auto: true,
            started_at_ms: 7,
        };
        assert_eq!(
            serde_json::to_value(&activity).unwrap(),
            serde_json::json!({
                "kind": "starting_fix",
                "itemId": "ab12cd",
                "auto": true,
                "startedAtMs": 7,
            })
        );
        let names: Vec<serde_json::Value> = [
            ActivityKind::Watching,
            ActivityKind::Probing,
            ActivityKind::Merging,
            ActivityKind::Looking,
            ActivityKind::Answering,
            ActivityKind::Studying,
            ActivityKind::Reflecting,
            ActivityKind::Researching,
            ActivityKind::Ideas,
            ActivityKind::Scouting,
            ActivityKind::StartingFix,
            ActivityKind::Duty,
        ]
        .iter()
        .map(|k| serde_json::to_value(k).unwrap())
        .collect();
        assert_eq!(
            names,
            [
                "watching",
                "probing",
                "merging",
                "looking",
                "answering",
                "studying",
                "reflecting",
                "researching",
                "ideas",
                "scouting",
                "starting_fix",
                "duty"
            ]
        );
        let scouting = DoppelActivity {
            kind: ActivityKind::Scouting,
            item_id: None,
            detail: Some("tokio".into()),
            auto: true,
            started_at_ms: 1,
        };
        let json = serde_json::to_value(&scouting).unwrap();
        assert_eq!(json["detail"], "tokio");
        assert!(json.get("itemId").is_none());

        let run = RunRecord {
            kind: Some(ActivityKind::Reflecting),
            ..RunRecord::default()
        };
        assert_eq!(serde_json::to_value(&run).unwrap()["kind"], "reflecting");
        let back: RunRecord = serde_json::from_value(serde_json::to_value(&run).unwrap()).unwrap();
        assert_eq!(back, run);
        let item = DoppelItem {
            fix_worktree: Some("/wt".into()),
            ..DoppelItem::default()
        };
        assert_eq!(serde_json::to_value(&item).unwrap()["fixWorktree"], "/wt");
    }

    /// A fix pushed before receipts has none, and nothing is written for
    /// it; a receipt round-trips, names one push only, and an authority a
    /// newer raum wrote reads as unknown, which never merges on its own.
    #[test]
    fn a_push_receipt_names_one_push_and_old_fixes_have_none() {
        let old: DoppelItem =
            serde_json::from_str(r#"{"id":"ab12cd","fixPushed":"0123abc"}"#).unwrap();
        assert_eq!(old.fix_pushed.as_deref(), Some("0123abc"));
        assert_eq!(old.fix_push_receipt, None);
        assert!(
            serde_json::to_value(&old)
                .unwrap()
                .get("fixPushReceipt")
                .is_none()
        );

        let dest = Destination {
            url: "https://github.com/o/r.git".into(),
            branch: "doppel/fix-ab12cd".into(),
            base: "main".into(),
        };
        let receipt = PushReceipt {
            authority: PushAuthority::Automatic,
            item_id: "ab12cd".into(),
            repository: "github.com/o/r".into(),
            destination: dest.clone(),
            commit: "0123abc".into(),
            confirmed: true,
            pull_request: Some(7),
            at_ms: 5,
        };
        let item = DoppelItem {
            fix_push_receipt: Some(receipt.clone()),
            ..old
        };
        let json = serde_json::to_value(&item).unwrap();
        assert_eq!(json["fixPushReceipt"]["authority"], "automatic");
        assert_eq!(json["fixPushReceipt"]["pullRequest"], 7);
        assert_eq!(
            json["fixPushReceipt"]["destination"]["branch"],
            "doppel/fix-ab12cd"
        );
        let back: DoppelItem = serde_json::from_value(json).unwrap();
        assert_eq!(back.fix_push_receipt.as_ref(), Some(&receipt));

        let newer: PushReceipt =
            serde_json::from_str(r#"{"authority":"delegated","commit":"0123abc"}"#).unwrap();
        assert_eq!(newer.authority, PushAuthority::Unknown);
        assert_eq!(PushReceipt::default().authority, PushAuthority::Unknown);
        assert!(PushAuthority::Unknown < PushAuthority::Owner);
        assert!(PushAuthority::Owner < PushAuthority::Automatic);
        assert_eq!(
            PushAuthority::Automatic.min(PushAuthority::Owner),
            PushAuthority::Owner
        );

        assert!(receipt.is_for("ab12cd", &dest, "0123abc"));
        assert!(
            !receipt.is_for("ab12cd", &dest, "4567def"),
            "another commit"
        );
        assert!(!receipt.is_for("ff0000", &dest, "0123abc"), "another card");
        let elsewhere = Destination {
            branch: "doppel/other".into(),
            ..dest.clone()
        };
        assert!(
            !receipt.is_for("ab12cd", &elsewhere, "0123abc"),
            "another branch"
        );
        let other_remote = Destination {
            url: "https://github.com/o/fork.git".into(),
            ..dest.clone()
        };
        assert!(
            !receipt.is_for("ab12cd", &other_remote, "0123abc"),
            "another remote"
        );
        assert!(!PushReceipt::default().is_for("", &Destination::default(), ""));
    }
}
