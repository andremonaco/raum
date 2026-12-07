use super::*;
use crate::doppel::learning::{
    WEEKLY_MS, answer_convention, convention_question, counting_sessions, proposed_convention,
};

const NOW: u64 = 1_796_000_000_000;
const DAY: u64 = 24 * 60 * 60 * 1000;

fn merged(id: &str, line: &str, at: u64) -> Convention {
    Convention {
        id: id.into(),
        line: line.into(),
        target: "AGENTS.md".into(),
        state: ConventionState::Merged,
        created_at_ms: at - 10 * DAY,
        merged_at_ms: at,
        ..Convention::default()
    }
}

fn ledger(conventions: Vec<Convention>) -> Ledger {
    Ledger {
        conventions,
        ..Ledger::default()
    }
}

fn files() -> Vec<String> {
    vec![
        "/home/me/.claude/CLAUDE.md".into(),
        "/home/me/.codex/AGENTS.md".into(),
    ]
}

const TARGET: &str = "~/.claude/CLAUDE.md and ~/.codex/AGENTS.md";

#[test]
fn a_line_merged_in_two_projects_is_proposed_for_the_user_file() {
    let shop = ledger(vec![merged("a1", "Use bun, never npm.", NOW - 20 * DAY)]);
    let mut api = ledger(vec![
        merged("b1", "use Bun never NPM", NOW - 12 * DAY),
        // Only in one project: not a developer line.
        merged("b2", "Run the linter first.", NOW - 12 * DAY),
    ]);
    let blog = ledger(vec![Convention {
        // Proposed, not merged: does not count.
        state: ConventionState::Proposed,
        ..merged("c1", "Run the linter first.", NOW - DAY)
    }]);
    let all = |api: &Ledger| -> Option<DeveloperCandidate> {
        developer_candidate(&[
            ("shop", "Shop", &shop),
            ("api", "API", api),
            ("blog", "Blog", &blog),
        ])
    };
    let candidate = all(&api).expect("merged in two projects");
    assert_eq!(
        candidate,
        DeveloperCandidate {
            host: "api".into(),
            line: "use Bun never NPM".into(),
            projects: vec!["Shop".into(), "API".into()],
            slugs: vec!["shop".into(), "api".into()],
        }
    );
    // One project alone never proposes.
    assert!(developer_candidate(&[("shop", "Shop", &shop)]).is_none());

    // Asked in the host, once; the host's weekly rule holds.
    let id = propose_for_developer(&mut api, &candidate, files(), TARGET.into(), NOW).unwrap();
    let c = proposed_convention(&api).expect("asked");
    assert_eq!(c.id, id);
    assert_eq!(c.scope, LessonScope::Developer);
    assert_eq!(
        convention_question(c, NOW, 0),
        "Write this down for all your projects? You added \"use Bun never NPM\" to the instruction \
         files of Shop and API. I'd add it to ~/.claude/CLAUDE.md and ~/.codex/AGENTS.md, in a \
         part marked as raum's, so your agents read it in every project. Undo in the message that \
         confirms it takes it out again."
    );
    assert!(!convention_question(c, NOW, 0).contains('—'));
    // While it waits, nothing else is proposed anywhere.
    assert!(all(&api).is_none());
    assert_eq!(
        propose_for_developer(&mut api.clone(), &candidate, files(), TARGET.into(), NOW),
        Err(Refusal::Full)
    );

    // Not this one: never proposed again, from any pair of projects.
    answer_convention(&mut api, &id, false, NOW + 1).unwrap();
    assert!(all(&api).is_none());

    // A project that proposed a line this week waits; with no file to
    // write to there is nothing to ask.
    let mut fresh = ledger(vec![Convention {
        created_at_ms: NOW - DAY,
        ..merged("d1", "Use bun, never npm.", NOW - DAY)
    }]);
    assert_eq!(
        propose_for_developer(&mut fresh, &candidate, files(), TARGET.into(), NOW),
        Err(Refusal::Full)
    );
    assert_eq!(
        propose_for_developer(
            &mut fresh,
            &candidate,
            Vec::new(),
            TARGET.into(),
            NOW + WEEKLY_MS
        ),
        Err(Refusal::NotHere)
    );
}

#[test]
fn allow_writes_undo_takes_it_back_and_it_never_counts_as_a_project_line() {
    let shop = ledger(vec![merged("a1", "Use bun.", NOW - 20 * DAY)]);
    let mut api = ledger(vec![merged("b1", "Use bun.", NOW - 12 * DAY)]);
    let candidate = developer_candidate(&[("shop", "Shop", &shop), ("api", "API", &api)]).unwrap();
    let id = propose_for_developer(&mut api, &candidate, files(), TARGET.into(), NOW).unwrap();
    // Only an accepted line is written.
    assert!(!developer_written(&mut api, &id, files(), NOW));
    answer_convention(&mut api, &id, true, NOW).unwrap();
    let written = vec![files()[0].clone()];
    assert!(developer_written(&mut api, &id, written.clone(), NOW + 1));
    let c = api.conventions.iter().find(|c| c.id == id).unwrap();
    assert_eq!(c.state, ConventionState::Merged);
    assert_eq!(c.developer.as_ref().unwrap().written, written);
    assert_eq!(undoable(&api).len(), 1);
    // A developer line is not measured like a project's, nor a candidate.
    assert!(
        counting_sessions(&api, NOW + 2)
            .iter()
            .all(|(c, _)| *c != id)
    );
    assert!(developer_candidate(&[("shop", "Shop", &shop), ("api", "API", &api)]).is_none());

    // Undo: declined, so never proposed again; a second Undo does nothing.
    assert!(developer_undone(&mut api, &id, NOW + 3));
    assert!(undoable(&api).is_empty());
    assert!(!developer_undone(&mut api, &id, NOW + 4));
    assert!(developer_candidate(&[("shop", "Shop", &shop), ("api", "API", &api)]).is_none());

    // Written nowhere: failed, nothing to undo.
    let mut other = ledger(vec![merged("e1", "Use tabs.", NOW - 12 * DAY)]);
    let tabs = DeveloperCandidate {
        host: "x".into(),
        line: "Use tabs.".into(),
        projects: vec!["A".into(), "B".into()],
        slugs: vec!["a".into(), "b".into()],
    };
    let id = propose_for_developer(&mut other, &tabs, files(), TARGET.into(), NOW).unwrap();
    answer_convention(&mut other, &id, true, NOW).unwrap();
    assert!(developer_written(&mut other, &id, Vec::new(), NOW));
    assert_eq!(
        other.conventions.iter().find(|c| c.id == id).unwrap().state,
        ConventionState::Failed
    );
    assert!(undoable(&other).is_empty());
}

#[test]
fn names_are_listed_in_plain_words() {
    assert_eq!(names(&[]), "");
    assert_eq!(names(&["a".into()]), "a");
    assert_eq!(names(&["a".into(), "b".into()]), "a and b");
    assert_eq!(names(&["a".into(), "b".into(), "c".into()]), "a, b and c");
}
