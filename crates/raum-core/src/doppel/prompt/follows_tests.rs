//! What a look and a chat turn are told about what doppel follows (plan 40,
//! P4.3): finished turns by their id under "To decide", with where they
//! left their work; turns earlier looks never judged; the `verify` op; what
//! is owed.

use super::*;
use crate::doppel::duty::Revision;

fn ctx<'a>(ledger: &'a Ledger, journal: &'a [JournalEntry]) -> ObserverContext<'a> {
    ObserverContext {
        project_name: "raum",
        project_root: "/repo",
        ledger,
        sessions: &[],
        journal,
        urgent_journal: &[],
        git: "",
        max_open: 5,
        can_read_repo: false,
        global_instructions: &[],
        repo_instructions: &[],
        thread: &[],
        may_research: false,
        may_fix: false,
        on_its_own: &[],
        now_ms: 0,
        playbook: "",
        texts_approved: false,
        selection: None,
        situation: &[],
        understanding: &[],
        cfg: None,
        follows: Follows::default(),
    }
}

fn finished(seq: u64, text: &str, revision: Option<Revision>) -> JournalEntry {
    JournalEntry {
        seq,
        kind: JournalKind::Completed,
        session: "raum-claude-1".into(),
        text: text.into(),
        revision,
        ..JournalEntry::default()
    }
}

#[test]
fn finished_turns_are_listed_by_id_with_where_they_left_their_work() {
    let head = "a1b2c3d4e5f6a7b8c9d0a1b2c3d4e5f6a7b8c9d0".to_string();
    let entries = [
        finished(
            41,
            "I did not run cargo test.",
            Some(Revision {
                branch: "main".into(),
                head: head.clone(),
                dirty: false,
            }),
        ),
        finished(
            42,
            "Left the e2e suite to CI.",
            Some(Revision {
                branch: "feat/x".into(),
                head: head.clone(),
                dirty: true,
            }),
        ),
        finished(
            43,
            "Detached.",
            Some(Revision {
                branch: String::new(),
                head,
                dirty: false,
            }),
        ),
        finished(44, "Outside git.", None),
    ];
    let ledger = Ledger::default();
    let p = build_prompt(&ctx(&ledger, &entries));
    assert!(
        p.contains(
            "[j41] just now — session raum-claude-1 (on main at a1b2c3d) — agent finished; its \
             final message:\n  I did not run cargo test.\n"
        ),
        "{p}"
    );
    assert!(
        p.contains(
            "[j42] just now — session raum-claude-1 (on feat/x at a1b2c3d, with uncommitted \
             changes) — agent finished;"
        ),
        "{p}"
    );
    assert!(
        p.contains("[j43] just now — session raum-claude-1 (at a1b2c3d) — agent finished;"),
        "{p}"
    );
    assert!(
        p.contains("[j44] just now — session raum-claude-1 — agent finished;"),
        "{p}"
    );
    assert!(!p.contains("(entry "), "{p}");
}

#[test]
fn verify_op_in_schema() {
    let schema = ops_schema();
    let ops = schema["properties"]["ops"]["items"]["properties"]["op"]["enum"]
        .as_array()
        .unwrap();
    assert!(ops.iter().any(|o| o == "verify"));
    let ledger = Ledger::default();
    let p = build_prompt(&ctx(&ledger, &[]));
    assert!(
        p.contains(
            "| `verify` | for each finished agent turn under \"To decide\" that changed code, say \
             whether the checks for that change were run."
        ),
        "{p}"
    );
    // What a turn's verify ops make of it is code's to read, not the model's.
    assert!(p.contains("One `verify` per check. |\n"), "{p}");
    assert!(!p.contains("`done` when every check"), "{p}");
    let schema = crate::doppel::look::look_schema(&[], false);
    let ops = schema["properties"]["ops"]["items"]["properties"]["op"]["enum"]
        .as_array()
        .unwrap();
    assert!(ops.iter().any(|o| o == "verify"));
}

#[test]
fn unjudged_turns_come_before_the_new_entries() {
    let ledger = Ledger::default();
    let journal = [finished(50, "A new turn.", None)];
    let unjudged = [finished(41, "An old turn nobody judged.", None)];
    let mut c = ctx(&ledger, &journal);
    let p = build_prompt(&c);
    assert!(!p.contains("not judged yet"));
    c.follows.unjudged = &unjudged;
    let p = build_prompt(&c);
    let heading = p.find("# To decide").expect("the section");
    let old = p
        .find("[j41] just now (earlier, not judged yet) — session raum-claude-1")
        .expect("the old turn");
    let new = p.find("[j50] just now — session").expect("the new turn");
    assert!(heading < old && old < new, "{p}");
}

#[test]
fn followed_checks_reach_a_look_and_what_is_owed_a_chat_answer() {
    let ledger = Ledger::default();
    let owed = ["- doppel: cargo test not confirmed on main at a1b2c3d (since 3h)".to_string()];
    let mut c = ctx(&ledger, &[]);
    let p = build_prompt(&c);
    assert!(!p.contains("already follows"), "nothing followed: no line");
    c.follows.owed = &owed;
    let look = build_prompt(&c);
    // In the job's uncut tail, right before the job.
    assert!(
        look.contains(
            "\n# Checks and fixes doppel already follows\n- doppel: cargo test not confirmed on \
             main at a1b2c3d (since 3h)\n\n# Your job\n"
        ),
        "{look}"
    );
    assert!(!look.contains("# What is owed in this project"));
    // A chat answer gets every duty under its own heading, before the job.
    let chat = crate::doppel::chat_prompt::build_chat_prompt(
        &c,
        &crate::doppel::context::assemble_context(
            "raum",
            &crate::doppel::model::ThreadMessage {
                seq: 9,
                role: crate::doppel::model::ThreadRole::User,
                text: "what is open?".into(),
                ..Default::default()
            },
            None,
            &[],
            &[],
        ),
        crate::doppel::model::MessageScope::Project,
        &[],
        &[],
    );
    let owed_at = chat
        .find("\n# What is owed in this project\n- doppel: cargo test not confirmed")
        .expect("the chat's section");
    assert!(
        owed_at < chat.find("\n# Your job\n").unwrap(),
        "before the job"
    );
    assert!(!chat.contains("already follows (not new cards)"));
}

#[test]
fn a_look_is_shown_the_checks_with_their_runs_and_how_to_answer() {
    let ledger = Ledger::default();
    let mut c = ctx(&ledger, &[]);
    let p = build_prompt(&c);
    assert!(
        !p.contains("# Checks and their CI runs"),
        "none: no section"
    );
    assert!(!p.contains("When you are later shown the CI runs"), "{p}");
    let checks = [
        "[d1a2b3c4d5e] cargo test not confirmed on main at a1b2c3d — the session said: “I did \
         not run cargo test”"
            .to_string(),
        "  run 7: CI, success, at a1b2c3d (this commit)".to_string(),
    ];
    c.follows.checks = &checks;
    let p = build_prompt(&c);
    let section = p
        .find(
            "# Checks and their CI runs\n\
             [d1a2b3c4d5e] cargo test not confirmed on main at a1b2c3d — the session said: \
             “I did not run cargo test”\n  run 7: CI, success, at a1b2c3d (this commit)\n",
        )
        .expect("the section");
    assert!(section < p.find("\n# Your job\n").unwrap(), "{p}");
    assert!(
        p.contains(
            "\n| `verify` for a check | When you are later shown the CI runs for a check's \
             commit, say which run covers the check, or that none does. Never call a check \
             settled without a run you can name; if nothing covers it after a day, the developer \
             is told once. Needs, for each check under \"Checks and their CI runs\": `id` (the \
             check's id, `d…`), `kind` `covered` with `note` the run's number, or `kind` `none`. |\n"
        ),
        "{p}"
    );
}
