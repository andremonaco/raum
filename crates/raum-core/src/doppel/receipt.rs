//! What a chat turn actually changed, and how its answer is tied to the
//! message it answers.
//!
//! Every op a chat turn emits leaves one [`Effect`]: applied or refused,
//! and why. The receipt lines under doppel's answer are built from these,
//! from what code stored, never from what the model says it did.

use serde::{Deserialize, Serialize};

use super::model::{ReplyCertainty, ThreadMessage, ThreadRole};

/// How long after doppel's newest message the developer's next one is taken
/// as probably answering it.
pub const PROBABLE_REPLY_MS: u64 = 12 * 60 * 60 * 1000;

/// Longest subject a receipt line quotes, in characters.
const SUBJECT_CHARS: usize = 120;

/// What one op in a chat turn did. Stored on the reply row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Effect {
    /// `add`, `rule`, `unrule`, `know`, `forget`, `probe`, `claim`,
    /// `resolve`, `reopen`, `retire`, `escalate`, `ask`.
    pub op: String,
    /// The item, rule, fact or probe id, the watch, or the capability key.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target: String,
    /// What it is about in words: an item title, a rule's text, a fact, a
    /// probe command, a capability. Kept so the line can be rewritten (a
    /// failed save) without asking the op again.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub subject: String,
    pub applied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<Refusal>,
    /// The state before, for undo later.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// The receipt line shown under the answer.
    pub line: String,
}

/// Why an op was not applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// This kind of run may not do that (a rule outside a chat turn).
    NotHere,
    /// The turn read text from outside the developer's team.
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
    /// The developer's own: only they may remove it.
    Protected,
    /// Asking again about a capability that is already off.
    AlreadyOff,
    /// Not a valid op, or empty.
    Invalid,
    /// It was applied, but the ledger could not be written.
    NotSaved,
}

impl Effect {
    /// An op that was applied, with the line that says so.
    #[must_use]
    pub fn applied(op: &str, target: &str, subject: &str) -> Self {
        let subject = clip(subject);
        Self {
            op: op.to_string(),
            target: target.to_string(),
            line: applied_line(op, &subject),
            subject,
            applied: true,
            ..Self::default()
        }
    }

    /// An op that was refused, with the line that says why.
    #[must_use]
    pub fn refused(op: &str, target: &str, subject: &str, why: Refusal) -> Self {
        let subject = clip(subject);
        Self {
            op: op.to_string(),
            target: target.to_string(),
            line: refused_line(op, &subject, why),
            subject,
            applied: false,
            refusal: Some(why),
            ..Self::default()
        }
    }

    /// A `rule` op that switched a whole watch off; `label` is how the watch
    /// is called in a sentence.
    #[must_use]
    pub fn watch_switched_off(target: &str, label: &str) -> Self {
        Self {
            line: format!("Saved: stop watching {}.", sentence(&clip(label))),
            ..Self::applied("rule", target, label)
        }
    }

    /// A `probe` op whose check runs at once, because the developer let
    /// doppel run its checks.
    #[must_use]
    pub fn probe_allowed(target: &str, command: &str) -> Self {
        Self {
            line: format!("Will run a check every heartbeat: `{}`", clip(command)),
            ..Self::applied("probe", target, command)
        }
    }
}

/// Every effect of a turn becomes not-saved when the ledger write failed.
pub fn mark_not_saved(effects: &mut [Effect]) {
    for effect in effects.iter_mut().filter(|e| e.applied) {
        effect.applied = false;
        effect.refusal = Some(Refusal::NotSaved);
        effect.line = refused_line(&effect.op, &effect.subject, Refusal::NotSaved);
    }
}

/// The row a chat turn posts: the reply (may be empty) with its effects,
/// bound to `addressed`. An error with no reply becomes an event saying the
/// answer failed; no reply, no error and no effects become an event saying
/// nothing was answered or changed.
#[must_use]
pub fn reply_row(
    reply: Option<&str>,
    error: Option<&str>,
    effects: Vec<Effect>,
    addressed: &ThreadMessage,
    run_id: &str,
    now_ms: u64,
) -> ThreadMessage {
    let reply = reply.map(str::trim).filter(|r| !r.is_empty());
    let (role, text) = match (reply, error) {
        (Some(reply), _) => (ThreadRole::Doppel, reply.to_string()),
        (None, Some(error)) => (
            ThreadRole::Event,
            format!(
                "I could not answer just now ({}). Nothing was lost; ask again.",
                error.lines().next().unwrap_or("unknown error")
            ),
        ),
        (None, None) if !effects.is_empty() => (ThreadRole::Doppel, String::new()),
        (None, None) => (
            ThreadRole::Event,
            "I read your message but had nothing to answer, and nothing changed.".to_string(),
        ),
    };
    ThreadMessage {
        at_ms: now_ms,
        role,
        text,
        reply_to: Some(addressed.seq),
        reply_certainty: Some(ReplyCertainty::Explicit),
        run_id: (!run_id.is_empty()).then(|| run_id.to_string()),
        effects,
        ..ThreadMessage::default()
    }
}

/// A message the developer can answer: one of doppel's, or an event about
/// a card.
#[must_use]
pub fn answerable(m: &ThreadMessage) -> bool {
    match m.role {
        ThreadRole::Doppel => true,
        ThreadRole::Event => m.item_id.is_some(),
        ThreadRole::User => false,
    }
}

/// The message a developer's message most likely answers: doppel's newest
/// answerable one, when it is younger than [`PROBABLE_REPLY_MS`].
#[must_use]
pub fn probable_reply_to(thread: &[ThreadMessage], now_ms: u64) -> Option<u64> {
    thread
        .iter()
        .rev()
        .find(|m| answerable(m))
        .filter(|m| now_ms.saturating_sub(m.at_ms) < PROBABLE_REPLY_MS)
        .map(|m| m.seq)
}

fn applied_line(op: &str, t: &str) -> String {
    match op {
        "add" => format!("Added: {t}"),
        "rule" => format!("Saved instruction: {t}"),
        "unrule" => format!("Removed instruction: {t}"),
        "know" => format!("Noted about the project: {t}"),
        "forget" => format!("Forgot: {t}"),
        "probe" => format!("Asking to run a check: `{t}`"),
        "claim" => format!("Taken up by a session: {t}"),
        "resolve" => format!("Marked done: {t}"),
        "reopen" => format!("Reopened: {t}"),
        "retire" => format!("Retired: {t}"),
        "escalate" => format!("Suggested an investigation: {t}"),
        "ask" => format!("I'll ask before I {t} in this project."),
        _ => format!("Done: {t}"),
    }
}

fn refused_line(op: &str, t: &str, why: Refusal) -> String {
    let s = sentence(t);
    match (op, why) {
        (_, Refusal::NotSaved) => {
            format!("Not saved: {s}. doppel could not write it down. Say it again.")
        }
        ("add", why) => {
            let reason = match why {
                Refusal::NoEvidence => "No evidence for it.",
                Refusal::Duplicate => "It is already on the list.",
                Refusal::TurnedDown => "You turned it down before.",
                Refusal::SwitchedOff => "You switched that off.",
                Refusal::Full => "Too many open cards.",
                _ => "It could not be added.",
            };
            format!("Not added: {s}. {reason}")
        }
        ("rule", why) => {
            let reason = match why {
                Refusal::OutsideText => {
                    "This turn read text from outside your team. Say it again in a message of \
                     its own."
                }
                Refusal::Duplicate => "Already saved.",
                Refusal::Full => "Too many instructions.",
                Refusal::Invalid => "It was empty.",
                _ => "It could not be saved.",
            };
            format!("Not saved: {s}. {reason}")
        }
        ("unrule", _) => "No such instruction to remove.".to_string(),
        ("know", Refusal::Duplicate) => format!("Already known: {t}"),
        ("know", _) => format!("Not noted: {s}. No room."),
        ("forget", Refusal::Protected) => {
            format!("Kept: {s}. You added it yourself. Remove it in the project's settings.")
        }
        ("forget", _) => "Nothing to forget under that name.".to_string(),
        ("probe", _) => format!("Not proposed: `{t}`. It is not a read-only check."),
        ("claim", _) => format!("Not marked as taken: {s}. No session is working on it."),
        ("resolve", why) => {
            let reason = match why {
                Refusal::StillReported => "It is still reported.",
                Refusal::PrOpen => "Its pull request is still open.",
                Refusal::NoCheck => "No check was given.",
                _ => "It could not be closed.",
            };
            format!("Still open: {s}. {reason}")
        }
        ("reopen" | "retire" | "escalate", _) => format!("Unchanged: {t}"),
        ("ask", Refusal::AlreadyOff) => format!("{s} is already off in this project."),
        (_, _) => format!("Not done: {t}"),
    }
}

/// `text` on one line, clipped to [`SUBJECT_CHARS`].
fn clip(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= SUBJECT_CHARS {
        return line;
    }
    let mut out: String = line.chars().take(SUBJECT_CHARS - 1).collect();
    out.push('…');
    out
}

/// `t` without the full stop it may end in, so a sentence can follow it.
fn sentence(t: &str) -> &str {
    t.trim_end_matches('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(seq: u64, at_ms: u64, role: ThreadRole, item: Option<&str>) -> ThreadMessage {
        ThreadMessage {
            seq,
            at_ms,
            role,
            text: format!("m{seq}"),
            item_id: item.map(str::to_string),
            ..ThreadMessage::default()
        }
    }

    const HOUR: u64 = 60 * 60 * 1000;

    #[test]
    fn probable_reply_is_the_newest_doppel_message_of_the_last_hours() {
        let now = 100 * HOUR;
        let thread = [
            row(1, now - 3 * HOUR, ThreadRole::Doppel, None),
            row(2, now - HOUR, ThreadRole::Doppel, None),
            row(3, now - HOUR / 2, ThreadRole::User, None),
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

        assert_eq!(probable_reply_to(&[], now), None);
    }

    #[test]
    fn an_empty_answer_with_nothing_changed_is_not_called_noted() {
        let addressed = row(7, 1, ThreadRole::User, None);
        let r = reply_row(None, None, Vec::new(), &addressed, "run-1", 5);
        assert_eq!(r.role, ThreadRole::Event);
        assert!(!r.text.contains("Noted"), "{}", r.text);
        assert!(r.text.contains("nothing to answer") && r.text.contains("nothing changed"));
        assert_eq!(r.reply_to, Some(7));
        assert_eq!(r.reply_certainty, Some(ReplyCertainty::Explicit));
        assert_eq!(r.run_id.as_deref(), Some("run-1"));
        assert_eq!(r.at_ms, 5);

        // A blank reply is no reply.
        let blank = reply_row(Some("  "), None, Vec::new(), &addressed, "", 5);
        assert_eq!(blank.role, ThreadRole::Event);
        assert_eq!(blank.run_id, None);

        // Effects alone make a doppel row with no text, only its lines.
        let only = reply_row(
            None,
            None,
            vec![Effect::applied("add", "ab12cd", "Fix the flaky test")],
            &addressed,
            "run-1",
            5,
        );
        assert_eq!(only.role, ThreadRole::Doppel);
        assert!(only.text.is_empty());
        assert_eq!(only.effects.len(), 1);

        let answered = reply_row(
            Some(" Sure. "),
            Some("boom"),
            Vec::new(),
            &addressed,
            "r",
            5,
        );
        assert_eq!(
            (answered.role, answered.text.as_str()),
            (ThreadRole::Doppel, "Sure.")
        );

        let failed = reply_row(
            None,
            Some("timed out\nmore"),
            Vec::new(),
            &addressed,
            "r",
            5,
        );
        assert_eq!(failed.role, ThreadRole::Event);
        assert!(failed.text.contains("(timed out)"), "{}", failed.text);
        assert_eq!(failed.reply_to, Some(7));
    }

    #[test]
    fn a_failed_save_turns_every_effect_into_not_saved() {
        let mut effects = vec![
            Effect::applied("add", "ab12cd", "Fix the flaky test."),
            Effect::applied("rule", "r1", "Stop flagging Dependabot pull requests"),
            Effect::refused("forget", "f1", "Deploys to Fly", Refusal::Protected),
        ];
        mark_not_saved(&mut effects);
        for e in &effects[..2] {
            assert!(!e.applied);
            assert_eq!(e.refusal, Some(Refusal::NotSaved));
            assert!(e.line.starts_with("Not saved: "), "{}", e.line);
            assert!(e.line.contains("could not write it down"), "{}", e.line);
        }
        assert_eq!(
            effects[0].line,
            "Not saved: Fix the flaky test. doppel could not write it down. Say it again."
        );
        // What was refused anyway keeps its reason.
        assert_eq!(effects[2].refusal, Some(Refusal::Protected));
        assert!(effects[2].line.starts_with("Kept: Deploys to Fly."));
    }

    #[test]
    fn lines_quote_one_clipped_line() {
        let long = format!("Fix\nthe   {}", "x".repeat(300));
        let e = Effect::applied("add", "ab12cd", &long);
        assert!(e.line.starts_with("Added: Fix the xxx"));
        assert_eq!(e.subject.chars().count(), SUBJECT_CHARS);
        assert!(e.subject.ends_with('…'));
        assert_eq!(
            Effect::watch_switched_off("dependabot_prs", "Dependabot pull requests").line,
            "Saved: stop watching Dependabot pull requests."
        );
        assert_eq!(
            Effect::probe_allowed("p1", "fly status").line,
            "Will run a check every heartbeat: `fly status`"
        );
        assert!(
            !Effect::refused("rule", "", "x", Refusal::OutsideText)
                .line
                .contains('—')
        );
    }

    #[test]
    fn effects_serialise_for_the_frontend() {
        let e = Effect::refused("add", "ab12cd", "Fix it", Refusal::TurnedDown);
        let json = serde_json::to_value(&e).unwrap();
        assert_eq!(json["op"], "add");
        assert_eq!(json["applied"], false);
        assert_eq!(json["refusal"], "turned_down");
        assert_eq!(
            json["line"],
            "Not added: Fix it. You turned it down before."
        );
        assert!(json.get("before").is_none());
        let back: Effect = serde_json::from_value(json).unwrap();
        assert_eq!(back, e);
    }
}
