//! Applying an effect to the in-memory ledger, and undoing it. The caller
//! loads the ledger under the io lock and commits it with the effect
//! (`commit_turn`, `commit_effect`); nothing here writes. Undo is
//! compare-then-set: it puts `before` back only while what is there is
//! still `after`.

use serde_json::Value;

use super::{CHANGED_SINCE, Effect, EffectState, MessageEffect, add_refused, rule_refused};
use super::{VerdictKind, unrule_refused};
use crate::doppel::ledger::{
    ALREADY_ON_THE_LIST, CardState, MAX_RULES, RequestedTask, clip, title_key,
};
use crate::doppel::model::{Ledger, MessageScope, Refusal, Rule, ThreadMessage};
use crate::doppel::origin::Origin;
use crate::doppel::secrets::redact_text;
use crate::doppel::situation::{
    Change, Commitment, EvidenceKind, FOCUS_ID, Focus, FocusEvidence, PromiseRefusal,
};
use crate::doppel::understanding::checks::{CheckItem, leave_out};
use crate::doppel::understanding::recipe::{Recipe, decline, restore};
use crate::doppel::understanding::{Entry, MAX_PER_SLOT, Slot, parse_slot};
use crate::usage::time::local_day_label;

/// A confirmed or undone effect found its target changed since.
pub const UNDO_CHANGED: &str = "It changed since; nothing was undone.";
/// Undo of an effect that changed nothing, or that cannot be taken back (a
/// run that was started).
pub const NOTHING_TO_UNDO: &str = "There is nothing to undo here.";
pub const FOCUS_CHANGED: &str = "That focus changed since; nothing was dropped.";
pub const EMPTY_AFTER_REDACTION: &str =
    "Not saved: nothing was left of that once secrets were removed.";
pub const TOO_MANY_COMMITMENTS: &str =
    "Not saved: this project has too many commitments. Remove one in its doppel settings.";
/// A focus's evidence keeps this much of the message.
pub const EXCERPT_CHARS: usize = 160;
/// Leaving a check out of a question answered since.
pub const QUESTION_ANSWERED: &str = "That question was answered since; nothing was left out.";
/// Saying a note is wrong that is gone already.
pub const NOTE_GONE: &str = "That note is gone already; nothing was forgotten.";
/// A declined recipe that was answered, declined or replaced since.
pub const RECIPE_CHANGED: &str = "Those release steps changed since; nothing was declined.";

/// How the owner names what slot `kind` asks about ("how it is monitored").
#[must_use]
pub fn slot_missing(kind: &str) -> String {
    parse_slot(kind).map_or_else(|| kind.to_string(), missing_of)
}

fn missing_of(slot: &Slot) -> String {
    if slot.missing.is_empty() {
        slot.asks
    } else {
        slot.missing
    }
    .to_string()
}

/// What the receipt says about a note `note_from_owner` refused.
fn note_refused(refusal: Refusal, slot: &str) -> String {
    let missing = slot_missing(slot);
    match refusal {
        Refusal::Empty => {
            "Not noted: nothing was left of that once secrets were removed.".to_string()
        }
        Refusal::Invalid => {
            format!(
                "Not noted: I could not match that to {missing}. Say it again with the service's name."
            )
        }
        Refusal::Full => format!(
            "Not noted: I already keep {MAX_PER_SLOT} notes on {missing}. Tell me which one is wrong first."
        ),
        _ => "Not noted: I could not save that.".to_string(),
    }
}

/// An entry as Undo compares it: without what the freshness check changes
/// on its own.
fn settled(entry: &Entry) -> Entry {
    Entry {
        seen_ms: 0,
        stale: false,
        ..entry.clone()
    }
}

/// What [`apply`] needs besides the effect and the ledger.
#[derive(Debug, Clone, Copy)]
pub struct ApplyCtx<'a> {
    /// The developer's message the effect is from.
    pub message: &'a ThreadMessage,
    /// Applied from the developer's click on its question (`Accept`), not
    /// from the message alone.
    pub clicked: bool,
    /// The local UTC offset, in minutes, for dates in a refusal.
    pub offset_min: i32,
}

/// Does this effect change files outside SQLite (`config.toml`, a
/// `project.toml`)? Those are written by the service after the commit
/// (`pending_write`); [`apply`] and [`undo`] leave them alone.
#[must_use]
pub fn writes_config(e: &Effect) -> bool {
    matches!(
        e,
        Effect::Instruction {
            scope: MessageScope::All,
            ..
        } | Effect::Unrule {
            scope: MessageScope::All,
            ..
        } | Effect::Ask { .. }
            | Effect::WebOff { .. }
    )
}

fn json<T: serde::Serialize>(value: &T) -> Option<Value> {
    serde_json::to_value(value).ok()
}

fn refuse(e: &mut MessageEffect, note: &str, now_ms: u64) {
    e.state = EffectState::Refused;
    e.note = Some(note.to_string());
    e.updated_at_ms = now_ms;
}

fn applied(e: &mut MessageEffect, before: Option<Value>, after: Option<Value>, now_ms: u64) {
    e.state = EffectState::Applied;
    e.before = before;
    e.after = after;
    e.note = None;
    e.updated_at_ms = now_ms;
}

fn take_change(e: &mut MessageEffect, change: Change, now_ms: u64) {
    applied(e, change.before, change.after, now_ms);
}

/// Apply effect `e` to `ledger`: `e` is `Applied` (or `Awaiting`, when the
/// developer accepted it) and ends `Applied` with its `before` / `after`,
/// or `Refused` with the reason. Config-side effects ([`writes_config`]),
/// `Learned` and anything in another state are left as they are; a `Start`
/// only checks its card is still open, the run is started by the service.
#[allow(clippy::too_many_lines)]
pub fn apply(e: &mut MessageEffect, ledger: &mut Ledger, ctx: &ApplyCtx<'_>, now_ms: u64) {
    if !matches!(e.state, EffectState::Applied | EffectState::Awaiting) || writes_config(&e.effect)
    {
        return;
    }
    let origin = if ctx.clicked {
        Origin::DeveloperClick
    } else {
        Origin::DeveloperTyped
    };
    let effect = e.effect.clone();
    match effect {
        Effect::Instruction { text, watch, .. } => {
            match ledger.try_add_rule(&text, watch.as_deref(), now_ms) {
                Ok(id) => {
                    let rule = ledger.rules.iter().find(|r| r.id == id).cloned();
                    if let Effect::Instruction { rule_id, .. } = &mut e.effect {
                        *rule_id = Some(id);
                    }
                    applied(e, None, rule.as_ref().and_then(json), now_ms);
                }
                Err(refusal) => {
                    let note = rule_refused(refusal, &text)
                        .unwrap_or_else(|| EMPTY_AFTER_REDACTION.to_string());
                    refuse(e, &note, now_ms);
                }
            }
        }
        Effect::Unrule { rule_id, text, .. } => {
            let rule = ledger.rules.iter().find(|r| r.id == rule_id).cloned();
            match (rule, ledger.try_remove_rule(&rule_id, now_ms)) {
                (Some(rule), Ok(())) => applied(e, json(&rule), None, now_ms),
                _ => {
                    let note = unrule_refused(Refusal::NotFound, &text).unwrap_or_default();
                    refuse(e, &note, now_ms);
                }
            }
        }
        Effect::Task {
            title, why, prompt, ..
        } => {
            let task = RequestedTask {
                title: &title,
                why: &why,
                prompt: &prompt,
                message_seq: e.message_seq,
            };
            match ledger.add_requested(task, now_ms) {
                Ok(id) => {
                    if let Effect::Task { item_id, .. } = &mut e.effect {
                        *item_id = Some(id.clone());
                    }
                    applied(e, None, Some(Value::String(id)), now_ms);
                }
                Err(why) => {
                    let note = if why == ALREADY_ON_THE_LIST {
                        add_refused(Refusal::Duplicate, &title)
                    } else {
                        add_refused(Refusal::Invalid, &title)
                    }
                    .unwrap_or_else(|| format!("Not added: {title} ({why})."));
                    refuse(e, &note, now_ms);
                }
            }
        }
        Effect::Start { item_id, .. } => {
            let open = ledger
                .items
                .iter()
                .any(|i| i.id == item_id && i.status.is_live());
            if open {
                applied(e, None, None, now_ms);
            } else {
                refuse(e, CHANGED_SINCE, now_ms);
            }
        }
        // Decided on its duty by the caller: nothing on the ledger.
        Effect::Verdict {
            duty_id: Some(_), ..
        } => {}
        Effect::Verdict {
            verdict,
            item_id,
            correction,
            ..
        } => {
            let result = item_id
                .as_deref()
                .and_then(|id| ledger.apply_verdict(id, verdict, correction.as_deref(), now_ms));
            match result {
                Some((before, after)) => applied(e, json(&before), json(&after), now_ms),
                // What it says is still kept for learning.
                None => {
                    e.state = EffectState::Recorded;
                    e.updated_at_ms = now_ms;
                }
            }
        }
        Effect::Focus { text, work, due_ms } => {
            let evidence = FocusEvidence {
                kind: EvidenceKind::Message,
                at_ms: ctx.message.at_ms,
                excerpt: clip(&redact_text(&ctx.message.text), EXCERPT_CHARS),
                reference: Some(format!("#{}", ctx.message.seq)),
            };
            let change = ledger
                .situation
                .set_owner_focus(&text, work, due_ms, origin, evidence, now_ms);
            if change.line.is_empty() {
                refuse(e, EMPTY_AFTER_REDACTION, now_ms);
            } else {
                take_change(e, change, now_ms);
            }
        }
        Effect::Unfocus { focus_id, .. } => {
            let live = ledger
                .situation
                .live_focus(now_ms)
                .is_some_and(|f| f.id == focus_id);
            match live.then(|| ledger.situation.forget(FOCUS_ID)).flatten() {
                Some(change) => take_change(e, change, now_ms),
                None => refuse(e, FOCUS_CHANGED, now_ms),
            }
        }
        Effect::Promise {
            text,
            due_ms,
            about,
            ..
        } => match ledger
            .situation
            .add_promise(&text, due_ms, about, origin, now_ms)
        {
            Ok(change) => {
                if let Effect::Promise { commitment_id, .. } = &mut e.effect {
                    *commitment_id = Some(change.target.clone());
                }
                take_change(e, change, now_ms);
            }
            Err(refusal) => {
                let note = match refusal {
                    PromiseRefusal::Empty => EMPTY_AFTER_REDACTION.to_string(),
                    PromiseRefusal::Past => format!(
                        "Not saved: {} has passed.",
                        local_day_label(i64::try_from(due_ms).unwrap_or(i64::MAX), ctx.offset_min)
                    ),
                    PromiseRefusal::Duplicate => format!("Already noted: \"{text}\""),
                    PromiseRefusal::Full => TOO_MANY_COMMITMENTS.to_string(),
                };
                refuse(e, &note, now_ms);
            }
        },
        Effect::Support {
            commitment_id,
            subject,
            relied_on,
        } => match ledger
            .situation
            .set_support(&commitment_id, relied_on, origin, now_ms)
        {
            Some(change) => take_change(e, change, now_ms),
            None => refuse(
                e,
                &format!("doppel no longer sees {subject}; nothing was noted."),
                now_ms,
            ),
        },
        Effect::LeaveOut {
            question_id, key, ..
        } => match leave_out(ledger, &question_id, &key) {
            Ok(change) => take_change(e, change, now_ms),
            Err(_) => refuse(e, QUESTION_ANSWERED, now_ms),
        },
        Effect::Note { slot, text, part } => {
            match ledger
                .understanding
                .note_from_owner(&slot, &text, part, e.message_seq, now_ms)
            {
                Ok(change) => take_change(e, change, now_ms),
                Err(refusal) => refuse(e, &note_refused(refusal, &slot), now_ms),
            }
        }
        Effect::Wrong { entry_id, .. } => {
            let pauses = super::ingest::pauses_checks(&ledger.knowledge.probes, &entry_id);
            if let Effect::Wrong { pauses: p, .. } = &mut e.effect {
                *p = pauses;
            }
            // Always the developer's click: it only ever waits for one.
            match ledger.wrong_entry(&entry_id, Origin::DeveloperClick, now_ms) {
                Ok(change) => take_change(e, change, now_ms),
                Err(Refusal::NotFound) => refuse(e, NOTE_GONE, now_ms),
                Err(_) => refuse(e, CHANGED_SINCE, now_ms),
            }
        }
        // Only ever a take-back: `recipe::decline`, never an approval.
        Effect::DeclineRecipe { recipe_id, .. } => {
            match decline(&mut ledger.understanding, &recipe_id, now_ms) {
                Ok(change) => take_change(e, change, now_ms),
                Err(_) => refuse(e, RECIPE_CHANGED, now_ms),
            }
        }
        Effect::Ask { .. } | Effect::WebOff { .. } | Effect::Learned { .. } => {}
    }
}

/// Apply every effect of one message in order ([`apply`] on each), then
/// give each `Start` the card the task before it added; a start whose task
/// added no card is refused with it.
pub fn apply_all(
    effects: &mut [MessageEffect],
    ledger: &mut Ledger,
    ctx: &ApplyCtx<'_>,
    now_ms: u64,
) {
    for e in effects.iter_mut() {
        if e.state == EffectState::Applied {
            apply(e, ledger, ctx, now_ms);
        }
    }
    let mut card: Option<String> = None;
    for e in effects.iter_mut() {
        match &mut e.effect {
            Effect::Task { item_id, .. } => card.clone_from(item_id),
            Effect::Start { item_id, .. } if item_id.is_empty() => match card.take() {
                Some(id) => *item_id = id,
                None => {
                    e.state = EffectState::Refused;
                    e.note = None;
                    e.updated_at_ms = now_ms;
                }
            },
            _ => card = None,
        }
    }
}

/// Is `current` what `e.after` says is there (`None` = absent)?
fn still_after<T: serde::Serialize>(e: &MessageEffect, current: Option<&T>) -> bool {
    current.and_then(json) == e.after
}

fn parse<T: serde::de::DeserializeOwned>(value: Option<&Value>) -> Option<T> {
    serde_json::from_value(value?.clone()).ok()
}

/// Undo an applied effect on `ledger`: put `before` back, only while what
/// is there is still `after`. Config-side effects only become `Undone` with
/// `pending_write`, for the service to write in the Undo direction. Any
/// other state, or a target that changed since, is refused with the
/// reason, and nothing changes.
pub fn undo(e: &mut MessageEffect, ledger: &mut Ledger, now_ms: u64) -> Result<(), String> {
    if e.state != EffectState::Applied {
        return Err(NOTHING_TO_UNDO.to_string());
    }
    if writes_config(&e.effect) {
        if e.before.is_none() || e.after.is_none() || e.before == e.after {
            return Err(NOTHING_TO_UNDO.to_string());
        }
        e.state = EffectState::Undone;
        e.pending_write = true;
        e.updated_at_ms = now_ms;
        return Ok(());
    }
    if e.before == e.after {
        return Err(NOTHING_TO_UNDO.to_string());
    }
    let done = match &e.effect {
        Effect::Instruction { rule_id, .. } => {
            let id = rule_id.as_deref().unwrap_or_default();
            let rule = ledger.rules.iter().find(|r| r.id == id);
            still_after(e, rule) && ledger.remove_rule(id, now_ms)
        }
        Effect::Learned { rule_id, .. } => {
            let rule = ledger.rules.iter().find(|r| r.id == *rule_id);
            still_after(e, rule) && ledger.remove_rule(rule_id, now_ms)
        }
        Effect::Unrule { rule_id, .. } => {
            let rule: Option<Rule> = parse(e.before.as_ref());
            match rule {
                Some(rule)
                    if !ledger.rules.iter().any(|r| {
                        r.id == *rule_id || title_key(&r.text) == title_key(&rule.text)
                    }) && ledger.rules.len() < MAX_RULES =>
                {
                    ledger.rules.push(rule);
                    true
                }
                _ => false,
            }
        }
        Effect::Task { item_id, .. } => item_id
            .as_deref()
            .is_some_and(|id| ledger.remove_requested(id, now_ms)),
        Effect::Verdict { item_id, .. } => {
            let states: Option<(CardState, CardState)> =
                parse(e.before.as_ref()).zip(parse(e.after.as_ref()));
            match (item_id.as_deref(), states) {
                (Some(id), Some((before, after))) => {
                    ledger.restore_card(id, &after, &before, now_ms)
                }
                _ => false,
            }
        }
        Effect::Focus { .. } | Effect::Unfocus { .. } => {
            let focus = ledger.situation.focus.as_ref();
            if still_after(e, focus) {
                let before: Option<Focus> = parse(e.before.as_ref());
                if e.before.is_none() || before.is_some() {
                    ledger.situation.focus = before;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        }
        Effect::Promise { commitment_id, .. } => {
            let id = commitment_id.as_deref().unwrap_or_default();
            let at = ledger.situation.commitments.iter().position(|c| c.id == id);
            let current = at.map(|at| &ledger.situation.commitments[at]);
            match at {
                Some(at) if still_after(e, current) => {
                    ledger.situation.commitments.remove(at);
                    true
                }
                _ => false,
            }
        }
        Effect::Support { commitment_id, .. } => {
            let at = ledger
                .situation
                .commitments
                .iter()
                .position(|c| c.id == *commitment_id);
            let current = at.map(|at| &ledger.situation.commitments[at]);
            let before: Option<Commitment> = parse(e.before.as_ref());
            match (at, before) {
                (Some(at), Some(before)) if still_after(e, current) => {
                    ledger.situation.commitments[at] = before;
                    true
                }
                // "It runs somewhere" created the commitment: take it away.
                (Some(at), None) if e.before.is_none() && still_after(e, current) => {
                    ledger.situation.commitments.remove(at);
                    true
                }
                _ => false,
            }
        }
        Effect::LeaveOut {
            question_id, key, ..
        } => {
            let before: Option<CheckItem> = parse(e.before.as_ref());
            let after = e.after.clone();
            let item = ledger
                .understanding
                .question
                .as_mut()
                .filter(|q| q.id == *question_id)
                .and_then(|q| q.items.iter_mut().find(|i| i.key == *key));
            match (item, before) {
                (Some(item), Some(before)) if json(&*item) == after => {
                    *item = before;
                    true
                }
                _ => false,
            }
        }
        Effect::Note { .. } => {
            let noted: Option<Entry> = parse(e.after.as_ref());
            let before: Option<Entry> = parse(e.before.as_ref());
            let current = noted
                .as_ref()
                .and_then(|n| ledger.understanding.entry(&n.id))
                .filter(|c| noted.as_ref().is_some_and(|n| settled(c) == settled(n)))
                .cloned();
            match current {
                Some(current) if e.before.is_none() || before.is_some() => {
                    ledger.unnote_entry(&current, before, now_ms).is_ok()
                }
                _ => false,
            }
        }
        Effect::Wrong { entry_id, .. } => {
            let before: Option<Entry> = parse(e.before.as_ref());
            match before {
                Some(before) if ledger.understanding.entry(entry_id).is_none() => {
                    ledger.restore_entry(before, now_ms).is_ok()
                }
                _ => false,
            }
        }
        // The developer's own Undo click puts back the steps as they were:
        // an approval only as their earlier Allow click left it, a proposal
        // as a proposal (`recipe::restore`).
        Effect::DeclineRecipe { .. } => {
            let before: Option<Recipe> = parse(e.before.as_ref());
            let after: Option<Recipe> = parse(e.after.as_ref());
            match (before, after) {
                (Some(before), Some(after)) => {
                    restore(&mut ledger.understanding, &before, &after).is_ok()
                }
                _ => false,
            }
        }
        Effect::Start { .. } | Effect::Ask { .. } | Effect::WebOff { .. } => false,
    };
    if !done {
        let nothing = matches!(
            e.effect,
            Effect::Start { .. }
                | Effect::Verdict {
                    duty_id: Some(_),
                    ..
                }
        );
        return Err(if nothing {
            NOTHING_TO_UNDO
        } else {
            UNDO_CHANGED
        }
        .to_string());
    }
    e.state = EffectState::Undone;
    e.updated_at_ms = now_ms;
    Ok(())
}

/// A verdict that closes the card it is about.
#[must_use]
pub fn closes(verdict: VerdictKind) -> bool {
    matches!(
        verdict,
        VerdictKind::Wrong | VerdictKind::NotWanted | VerdictKind::AlreadyHandled
    )
}
