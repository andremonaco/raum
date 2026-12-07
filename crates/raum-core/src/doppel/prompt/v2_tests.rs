//! Look prompt v2 (plan 20 §3.4): who doppel is and what a look can do,
//! every input listed with its id before the context, sections that say
//! when they are empty, and a job whose examples code would accept.

use super::*;
use crate::doppel::chat_prompt::chat_system_prompt;
use crate::doppel::look::{InputKind, check_dispositions};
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
    let context = p
        .find("# Standing instructions from the developer")
        .unwrap();
    assert!(decide < context, "{p}");
    let listed = &p[decide..context];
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

    // Nothing to decide: said so.
    let empty = Ledger::default();
    let p = build_prompt(&ctx(&empty, &[], &[]));
    assert!(p.contains("\n# To decide\n(nothing to decide)\n"));
}

#[test]
fn empty_sections_say_so_instead_of_disappearing() {
    let ledger = Ledger::default();
    let p = build_prompt(&ctx(&ledger, &[], &[]));
    for said in [
        "# Standing instructions from the developer\n(none given)\n",
        "# Guidance committed to the repository\n(none)\n",
        "# What you know about this project\n(nothing known yet about how it is built, shipped or \
         run)\n",
        "# What you have learned about this developer\n(none yet)\n",
        "# DOPPEL.md\n(this project has no DOPPEL.md)\n",
        "# What the developer said to you recently (oldest first, dated)\n(nothing said \
         recently)\n",
        "# Ledger (what nobody is handling)\n(empty)\n",
        "# Sessions working now\n(none)\n",
        "# Git\n(unavailable)\n",
    ] {
        assert!(p.contains(said), "{said} in {p}");
    }
    // And the identity says what such a line means.
    assert!(IDENTITY.contains("An empty section means nobody knows"));
    // A section with something in it shows it, not the placeholder.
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
    assert!(!p.contains("(none given)") && !p.contains("(nothing said recently)"));
    assert!(!p.contains("(this project has no DOPPEL.md)"));
}

/// The example answers in a look's job, as JSON values.
fn examples(job: &str) -> Vec<DoppelOps> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = job[from..].find("{\"dispositions\"") {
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
    for answer in &answers {
        // Inputs with exactly the example's ids: a finished turn for each
        // `j…`, a landed card for each `c_…`.
        let journal: Vec<JournalEntry> = answer
            .dispositions
            .keys()
            .filter_map(|id| id.strip_prefix('j')?.parse().ok())
            .map(|seq| entry(seq, JournalKind::Completed, "s1", "done"))
            .collect();
        let items = answer
            .dispositions
            .keys()
            .filter_map(|id| id.strip_prefix("c_"))
            .map(|id| DoppelItem {
                id: id.into(),
                status: ItemStatus::Landed,
                ..DoppelItem::default()
            })
            .collect();
        let ledger = Ledger {
            items,
            ..Ledger::default()
        };
        let inputs = look::look_inputs(&[], &journal, &[], &ledger);
        assert_eq!(inputs.len(), answer.dispositions.len());
        assert_eq!(
            check_dispositions(&inputs, answer, true),
            Ok(()),
            "{answer:?}"
        );
    }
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
    // What is offered follows the run: a working session can cover, a
    // finished turn can be followed.
    assert!(text.contains("- `covered`: a session under"));
    assert!(text.contains("- `followed`: doppel already follows it"));
    let quiet = Ledger::default();
    let p = build_prompt(&ctx(&quiet, &[], &[]));
    assert!(
        !p.contains("- `covered`:") && !p.contains("- `followed`:"),
        "{p}"
    );
}
