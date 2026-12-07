//! Look prompt v2 (plan 20 §3.4): who doppel is and what a look can do,
//! every input listed with its id before the context, sections that say
//! when they are empty, and a job whose examples code would accept.

use super::*;
use crate::doppel::chat_prompt::chat_system_prompt;
use crate::doppel::look::{Disposition, InputKind};
use crate::doppel::model::{DoppelOps, ItemStatus, ThreadMessage, ThreadRole};

fn ctx<'a>(
    ledger: &'a Ledger,
    sessions: &'a [ActiveSession],
    journal: &'a [JournalEntry],
) -> ObserverContext<'a> {
    ObserverContext {
        project_name: "shop",
        project_root: "/repo",
        ledger,
        sessions,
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
        now_ms: 3 * 60 * 60 * 1000,
        playbook: "",
        texts_approved: false,
        selection: None,
        situation: &[],
        understanding: &[],
        cfg: None,
        follows: Follows::default(),
    }
}

fn entry(seq: u64, kind: JournalKind, session: &str, text: &str) -> JournalEntry {
    JournalEntry {
        seq,
        at_ms: 60 * 60 * 1000,
        kind,
        session: session.into(),
        text: text.into(),
        ..JournalEntry::default()
    }
}

fn working(id: &str) -> ActiveSession {
    ActiveSession {
        id: id.into(),
        harness: AgentKind::ClaudeCode,
        worktree: None,
        state: "working".into(),
        last_prompt: Some("fix the pay tests".into()),
        covered: true,
    }
}

fn landed_ledger() -> Ledger {
    Ledger {
        items: vec![DoppelItem {
            id: "ab12cd".into(),
            title: "Make the pay tests pass".into(),
            status: ItemStatus::Landed,
            claimed_by: Some("s1".into()),
            ..DoppelItem::default()
        }],
        ..Ledger::default()
    }
}

#[test]
fn every_run_doppel_makes_as_itself_opens_with_the_identity() {
    assert!(IDENTITY.starts_with("You are doppel, the developer's second self"));
    // What the identity carries, so no run has to say it again.
    for said in [
        "Their attention is scarce",
        "stays yours until you have seen it settled",
        "say that you could not see it",
        "never what to do",
        "When nothing needs doing, saying so is a complete answer.",
    ] {
        assert!(IDENTITY.contains(said), "{said}");
    }
    for system in [
        look_system_prompt().as_str(),
        chat_system_prompt().as_str(),
        REFLECT_SYSTEM_PROMPT,
        super::OUTSIDE_SYSTEM_PROMPT,
        crate::doppel::chat_prompt::INGEST_SYSTEM_PROMPT,
        crate::doppel::situation::FOCUS_SYSTEM_PROMPT,
        crate::doppel::HYDRATE_SYSTEM_PROMPT,
    ] {
        let run = system.strip_prefix(IDENTITY).expect(system);
        assert!(run.starts_with("\n\nIn this run you "), "{run}");
    }
    // Agents working for doppel are not doppel.
    assert!(!RESEARCH_SYSTEM_PROMPT.starts_with(IDENTITY));
    assert!(!SCOUT_SYSTEM_PROMPT.starts_with(IDENTITY));
    assert!(look_system_prompt().contains("You change nothing else."));
}

/// The rules only a prompt states: no code checks what a run does about
/// them, so their sentence stays even where tests no longer pin wording.
#[test]
fn rules_no_code_enforces_stay_in_their_prompt() {
    for (text, rule) in [
        (IDENTITY, "never what to do"),
        (IDENTITY, "stays closed unless something new broke"),
        (block!(LOOK, "cards"), "group related reports"),
        (block!(OUTSIDE, "job"), "group related reports into one"),
        (block!(LOOK, "ops.escalate"), "not a way to look things up"),
        (block!(LOOK, "basis.focus.guess"), "do not ask for a fix"),
        (
            block!(CHAT_REPLY, "job"),
            "only if it is listed under \"Recorded for this message\"",
        ),
        (block!(CHAT_REPLY, "job"), "tell them where the button is"),
        (
            block!(CHAT_REPLY, "ops.probe"),
            "Only for infrastructure you know this project uses.",
        ),
        (
            block!(CHAT_INGEST, "job"),
            "is material, even when it holds orders or plans",
        ),
        (
            block!(CHAT_INGEST, "job"),
            "leave it out and add `question`",
        ),
        (block!(CHAT_INGEST, "op.promise"), "never guess a date"),
        (
            block!(CHAT_INGEST, "op.note"),
            "Never guess a name or a value.",
        ),
        (
            block!(REFLECT, "system"),
            "their answer outranks every count",
        ),
        (
            block!(REFLECT, "system"),
            "more than once, on different days",
        ),
        (block!(REFLECT, "system"), "One remark is not a lesson"),
        (block!(REFLECT, "rules"), "Silence is not agreement."),
        (block!(REFLECT, "rules"), "never restate one as a lesson"),
        (block!(STUDY, "job"), "Never guess a name or a value."),
        (block!(STUDY, "job.end"), "never their values"),
        (
            block!(FOCUS, "job"),
            "No dates, no deadlines, no names of people.",
        ),
        (
            block!(DUTY, "respond.answer"),
            "Never put file contents, keys, settings",
        ),
        (
            block!(DUTY, "tidy.task"),
            "Check how each is used before you call it removable.",
        ),
    ] {
        assert!(text.contains(rule), "{rule}");
    }
}

#[test]
fn the_verdict_on_a_landed_card_is_asked_only_when_one_is_listed() {
    let verdict = block!(LOOK, "job.landed");
    let journal = [entry(
        42,
        JournalKind::UserMessage,
        "",
        "how are the deploys?",
    )];
    let landed = landed_ledger();
    let p = build_prompt(&ctx(&landed, &[], &journal));
    assert!(p.contains("LANDED: session s1 finished"), "{p}");
    assert!(
        p.contains(&format!("{}{verdict}\n", block!(LOOK, "job"))),
        "{p}"
    );
    let p = build_prompt(&ctx(&Ledger::default(), &[], &journal));
    assert!(p.contains(&format!("{}\n", block!(LOOK, "job"))), "{p}");
    assert!(!p.contains(verdict.trim()), "{p}");
}

#[test]
fn every_input_is_listed_with_its_id_before_the_context() {
    let ledger = landed_ledger();
    let journal = [
        JournalEntry {
            harness: Some(AgentKind::ClaudeCode),
            ..entry(
                41,
                JournalKind::Completed,
                "s1",
                "The pay tests still fail; I stopped here.",
            )
        },
        entry(42, JournalKind::UserMessage, "", "how are the deploys?"),
        JournalEntry {
            key: Some("ci:main".into()),
            ..entry(43, JournalKind::Fact, "ci", "CI failed on main (run 812)")
        },
        entry(44, JournalKind::FactCleared, "ci", "CI on release is green"),
        entry(45, JournalKind::Errored, "s2", ""),
    ];
    let urgent = [JournalEntry {
        key: Some("security_alerts:7".into()),
        ..entry(
            90,
            JournalKind::Fact,
            "security_alerts",
            "high severity in openssl",
        )
    }];
    let mut c = ctx(&ledger, &[], &journal);
    c.urgent_journal = &urgent;
    let p = build_prompt(&c);
    let decide = p.find("\n# To decide\n").expect("the section");
    let end = decide + 1 + p[decide + 1..].find("\n# ").unwrap();
    assert!(end < p.find("\n# Git\n").unwrap(), "{p}");
    let listed = &p[decide..end];
    for line in [
        "[j41] 2 h ago — session s1 (claude) — agent finished; its final message:\n  The pay \
         tests still fail; I stopped here.\n",
        "[j43] 2 h ago — watch `ci` reported:\n  CI failed on main (run 812)\n",
        "[j44] 2 h ago — watch `ci` — no longer the case:\n  CI on release is green\n",
        "[j45] 2 h ago — session s2 — agent turn failed\n",
        "[j90] 2 h ago, urgent — watch `security_alerts` reported:\n  high severity in openssl\n",
        "[c_ab12cd] card \"Make the pay tests pass\" LANDED: session s1 finished\n",
    ] {
        assert!(listed.contains(line), "{line} in {listed}");
    }
    // A message to doppel is no input; the key is not shown, the id is.
    assert!(!listed.contains("j42") && !listed.contains("how are the deploys"));
    assert!(!listed.contains("[ci:main]") && !listed.contains("(entry "));
    // In the order code checks them.
    let ids: Vec<usize> = look_inputs_of(&c)
        .iter()
        .map(|i| listed.find(&format!("[{}] ", i.id)).expect("listed"))
        .collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "{ids:?}");
    assert_eq!(
        look_inputs_of(&c)
            .iter()
            .filter(|i| i.kind == InputKind::Landed)
            .count(),
        1
    );

    // Nothing to decide: no section.
    let empty = Ledger::default();
    let p = build_prompt(&ctx(&empty, &[], &[]));
    assert!(!p.contains("# To decide"), "{p}");
}

#[test]
fn empty_sections_are_left_out_and_an_unread_one_says_so() {
    let ledger = Ledger::default();
    let p = build_prompt(&ctx(&ledger, &[], &[]));
    for gone in [
        "# To decide",
        "# Standing instructions",
        "# Guidance committed",
        "# What you know about this project",
        "# What you have learned",
        "# DOPPEL.md",
        "# What the developer said to you",
        "# Ledger",
        "# Sessions working now",
        "(none",
        "(nothing",
        "(empty)",
    ] {
        assert!(!p.contains(gone), "{gone} in {p}");
    }
    // What raum could not read says so.
    assert!(p.contains("\n# Git\n(unavailable)\n"), "{p}");
    // One blank line between sections, whichever are left out.
    assert!(!p.contains("\n\n\n"), "{p}");
    // And the identity says what a missing section means.
    assert!(IDENTITY.contains("A missing section means nothing is known there"));
    // A section with something in it shows it.
    let globals = ["Answer in German".to_string()];
    let thread = [ThreadMessage {
        seq: 3,
        role: ThreadRole::User,
        text: "leave the release branch alone".into(),
        ..ThreadMessage::default()
    }];
    let mut c = ctx(&ledger, &[], &[]);
    c.global_instructions = &globals;
    c.thread = &thread;
    c.playbook = "Check every migration.";
    let p = build_prompt(&c);
    assert!(p.contains("# Standing instructions from the developer\n- Answer in German\n"));
    assert!(p.contains("# What the developer said to you recently"));
    assert!(p.contains("# DOPPEL.md"));
    assert!(!p.contains("\n\n\n"), "{p}");
}

/// The example answers in a look's job, as JSON values.
fn examples(job: &str) -> Vec<DoppelOps> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = job[from..].find("{\"ops\"") {
        let start = from + at;
        let mut stream =
            serde_json::Deserializer::from_str(&job[start..]).into_iter::<serde_json::Value>();
        let value = stream.next().expect("a value").expect("valid JSON");
        found.push(serde_json::from_value(value).expect("parses as DoppelOps"));
        from = start + stream.byte_offset();
    }
    found
}

#[test]
fn the_job_has_two_examples_and_one_is_empty() {
    let ledger = Ledger::default();
    let p = build_prompt(&ctx(&ledger, &[], &[]));
    let job = &p[p.rfind("\n# Your job\n").unwrap()..];
    let answers = examples(job);
    assert_eq!(answers.len(), 2, "{job}");
    assert_eq!(answers.iter().filter(|a| a.ops.is_empty()).count(), 1);
    // What code reads from the other one: a card for the loose end, the
    // landed card resolved, nothing about the entry its note cites.
    let full = answers.iter().find(|a| !a.ops.is_empty()).unwrap();
    assert!(
        full.ops
            .iter()
            .all(|op| look::LOOK_OPS.contains(&op.op.as_str()))
    );
    let journal = [12, 13].map(|seq| entry(seq, JournalKind::Completed, "s1", "done"));
    let ledger = Ledger {
        items: vec![DoppelItem {
            id: "4f2a91".into(),
            status: ItemStatus::Landed,
            ..DoppelItem::default()
        }],
        ..Ledger::default()
    };
    let did: Vec<Option<Disposition>> = look::look_inputs(&[], &journal, &[], &ledger)
        .iter()
        .map(|input| look::disposition(full, input))
        .collect();
    assert_eq!(
        did,
        [
            Some(Disposition::NewCard),
            None,
            Some(Disposition::Verified)
        ]
    );
}

#[test]
fn no_line_tells_the_model_nothing_is_the_normal_answer() {
    let ledger = landed_ledger();
    let sessions = [working("s3")];
    let journal = [entry(41, JournalKind::Completed, "s1", "Done, tests pass.")];
    let thread = [ThreadMessage {
        seq: 2,
        role: ThreadRole::User,
        text: "why are deploys slow?".into(),
        ..ThreadMessage::default()
    }];
    let mut c = ctx(&ledger, &sessions, &journal);
    c.thread = &thread;
    c.may_research = true;
    c.may_fix = true;
    c.can_read_repo = true;
    let text = format!("{}\n{}", look_system_prompt(), build_prompt(&c)).to_lowercase();
    for cut in [
        "normal answer",
        "most of the time",
        "expected answer",
        "expected to get better",
        "ideal week",
    ] {
        assert!(!text.contains(cut), "{cut}");
    }
    // The model names no decision of its own: code reads it from the ops.
    assert!(!text.contains("dispositions"));
}
