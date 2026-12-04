//! The checks doppel asks for once it understands a project (plan 25
//! §3.10): opening the one question after a study converged, the owner's
//! answer and "leave out", and the lookups an answer allowed. Every check
//! is built by code from parts the files verified; only a click allows one.

use std::path::Path;

use raum_core::config::Autonomy;
use raum_core::doppel::understanding::{
    CheckAnswer, answer_checks, finish_lookup, leave_out, lookups_due, open_check_question,
};
use raum_core::doppel::{ThreadRole, validate_probe};
use tracing::{debug, info};

use super::service::DoppelService;
use super::watch;

/// The answer was not kept (the ledger could not be saved).
const NOT_SAVED: &str = "That answer was not saved. Try again.";
/// The question is not the open one.
const NOT_OPEN: &str = "That question is no longer open.";

/// Open the check question for `slug` when one is due: after its study
/// converged, and later at most weekly, while observing is not off.
/// Returns whether one was opened.
pub(super) fn open_question(svc: &DoppelService, slug: &str, observe: Autonomy) -> bool {
    let mut opened = false;
    svc.mutate(slug, |ledger, now| {
        opened = open_check_question(ledger, observe == Autonomy::Off, now).is_some();
        opened
    });
    if opened {
        info!(project = %slug, "doppel: check question opened");
    }
    opened
}

/// The owner's click on the check question: Allow (what is not left out)
/// or Not these. Posts the code-made line in the thread.
pub(super) fn answer(
    svc: &DoppelService,
    slug: &str,
    question_id: &str,
    allow: bool,
) -> Result<(), String> {
    let answer = if allow {
        CheckAnswer::Allow
    } else {
        CheckAnswer::NotThese
    };
    let mut outcome = None;
    svc.mutate(slug, |ledger, now| {
        outcome = answer_checks(ledger, question_id, answer, now).ok();
        outcome.is_some()
    });
    let Some(outcome) = outcome else {
        return Err(NOT_OPEN.to_string());
    };
    // Still open after the save: it was not kept, so no line.
    if svc
        .ledger(slug)
        .understanding
        .question
        .is_some_and(|q| q.id == question_id)
    {
        return Err(NOT_SAVED.to_string());
    }
    svc.post(slug, ThreadRole::Event, &outcome.line, None);
    Ok(())
}

/// Leave one item out of the open question (the ⋯ menu; a chat turn may
/// do the same through plan 50's effect).
pub(super) fn leave_out_item(
    svc: &DoppelService,
    slug: &str,
    question_id: &str,
    key: &str,
) -> Result<(), String> {
    let mut left = Err(NOT_OPEN.to_string());
    svc.mutate(slug, |ledger, _| {
        left = leave_out(ledger, question_id, key)
            .map(|_| ())
            .map_err(|_| NOT_OPEN.to_string());
        left.is_ok()
    });
    left
}

/// Run the lookups the owner allowed, once each, through the bounded
/// read-only runner (plan 25 §3.10). The output is kept only as one value
/// that passes the charset; anything else becomes the part's reason.
pub(super) async fn run_lookups(svc: &DoppelService, slug: &str, root: &Path) {
    for lookup in lookups_due(&svc.ledger(slug)) {
        let (exit, output) = match validate_probe(&lookup.command) {
            Ok(argv) => match watch::run_readonly(root, &argv).await {
                Ok(ran) => ran,
                Err(e) => (None, e),
            },
            Err(e) => (None, e),
        };
        let mut result = Ok(());
        svc.mutate(slug, |ledger, now| {
            result = finish_lookup(ledger, &lookup.id, exit, &output, now);
            true
        });
        debug!(project = %slug, lookup = %lookup.id, ?result, "doppel: lookup ran");
    }
}

#[cfg(test)]
mod tests {
    use raum_core::doppel::understanding::{CheckKind, EntryDraft, Part, parse_slot};
    use raum_core::doppel::{Origin, ProbeStatus};

    use super::*;

    fn service_with_part() -> (tempfile::TempDir, DoppelService) {
        let dir = tempfile::tempdir().unwrap();
        let svc = DoppelService::with_root(dir.path());
        svc.mutate("p", |ledger, now| {
            ledger.understanding.round.converged_ms = now;
            ledger
                .understanding
                .add(
                    EntryDraft {
                        slot: parse_slot("deploy.targets").unwrap(),
                        text: "Runs on Fly as shop-web".into(),
                        absent: false,
                        cites: vec![raum_core::doppel::understanding::Cite::File {
                            path: "fly.toml".into(),
                            line: 1,
                            quote: "app = \"shop-web\"".into(),
                            blob: "b".into(),
                        }],
                        part: Some(Part {
                            provider: "fly".into(),
                            name: "shop-web".into(),
                            ..Part::default()
                        }),
                    },
                    Origin::ModelFromProject,
                    now,
                )
                .is_ok()
        });
        (dir, svc)
    }

    #[test]
    fn the_question_opens_once_and_a_click_answers_it_with_a_line() {
        let (_dir, svc) = service_with_part();
        assert!(!open_question(&svc, "p", Autonomy::Off));
        assert!(open_question(&svc, "p", Autonomy::Ask));
        assert!(!open_question(&svc, "p", Autonomy::Ask), "one open");
        let q = svc.ledger("p").understanding.question.unwrap();
        assert_eq!(q.items[0].kind, CheckKind::Status);
        assert_eq!(
            leave_out_item(&svc, "p", "qold", &q.items[0].key),
            Err(NOT_OPEN.to_string())
        );
        assert_eq!(answer(&svc, "p", "qold", true), Err(NOT_OPEN.to_string()));
        answer(&svc, "p", &q.id, true).unwrap();
        let ledger = svc.ledger("p");
        assert_eq!(ledger.knowledge.probes[0].status, ProbeStatus::Allowed);
        let thread = svc.thread("p", 10);
        assert_eq!(thread.last().unwrap().text, "Allowed 1 check.");
        assert_eq!(thread.last().unwrap().role, ThreadRole::Event);
    }
}
