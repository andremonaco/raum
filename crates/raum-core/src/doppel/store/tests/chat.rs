//! The chat transcript (plan 50, P5.1): what migration 3 adds for it,
//! retention by role, search, the message's ingest state and the effect
//! reads and writes.

use super::*;
use crate::doppel::effects::{ProjectRef, SaidVerdict, VerdictKind};
use crate::doppel::model::{EscalationMode, IngestState, WorkKind};
use crate::doppel::trust::Capability;

/// The developer's message `text`, in `ingest` state.
fn said(text: &str, ingest: Option<IngestState>) -> ThreadMessage {
    ThreadMessage {
        role: ThreadRole::User,
        ingest,
        ..message(text)
    }
}

/// The projects and seqs `query` finds from `slug`.
fn found(store: &DoppelStore, slug: &str, query: &str) -> Vec<(String, u64)> {
    store
        .search_thread(slug, query, 20)
        .into_iter()
        .map(|(project, m)| (project, m.seq))
        .collect()
}

/// The rowids of `thread_fts` matching `query`, read past the store.
fn indexed(dir: &Path, query: &str) -> Vec<i64> {
    raw(dir)
        .prepare("SELECT rowid FROM thread_fts WHERE thread_fts MATCH ?1 ORDER BY rowid")
        .unwrap()
        .query_map([query], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn index_names(conn: &Connection, table: &str) -> Vec<String> {
    conn.prepare(
        "SELECT name FROM sqlite_master
         WHERE type = 'index' AND tbl_name = ?1 AND sql IS NOT NULL ORDER BY name",
    )
    .unwrap()
    .query_map([table], |r| r.get(0))
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

/// The token part of `KEY` FTS5 would index on its own.
const KEY_TOKEN: &str = "abcdefghijklmnop1234";

#[test]
fn old_databases_gain_the_chat_columns_and_index_existing_messages() {
    for version in [1, 2] {
        let dir = tempfile::tempdir().unwrap();
        old_database_with_malformed_rows(dir.path(), version);
        {
            let conn = raw(dir.path());
            // An activity line about a card, and a body that is text but not
            // UTF-8: neither may stop the upgrade.
            conn.execute(
                "INSERT INTO thread (project, seq, at_ms, role, item_id, body)
                 VALUES ('a', 6, 6, 'event', 'c1', ?1)",
                [serde_json::json!({"seq": 6, "atMs": 6, "role": "event",
                    "itemId": "c1", "text": "New: flaky parser"})
                .to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO thread (project, seq, at_ms, role, body)
                 VALUES ('c', 1, 1, 'user', CAST(x'7b2274657874223a22ff227d' AS TEXT))",
                [],
            )
            .unwrap();
        }
        let store = DoppelStore::new(dir.path());
        assert_eq!(
            seqs(&store.read_thread("a", 10)),
            vec![1, 2, 6],
            "{version}"
        );
        assert!(names_starting(dir.path(), "doppel.db.bad-").is_empty());
        let conn = raw(dir.path());
        assert_eq!(schema(&conn), (MIGRATIONS.len() as i64, SCHEMA_MARK));

        // doppel's and the developer's rows are found; the activity line is
        // not.
        assert_eq!(found(&store, "a", "shall"), vec![("a".into(), 1)]);
        assert_eq!(found(&store, "a", "yes"), vec![("a".into(), 2)]);
        assert_eq!(found(&store, "b", "hello"), vec![("b".into(), 1)]);
        assert!(found(&store, "a", "flaky").is_empty(), "{version}");
        assert!(indexed(dir.path(), "flaky").is_empty());

        // Old rows read as written to their project, with no ingest state.
        let columns: Vec<(String, Option<String>)> = conn
            .prepare("SELECT scope, ingest FROM thread WHERE project = 'a' ORDER BY seq")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(columns.iter().all(|(s, i)| s == "project" && i.is_none()));
        assert_eq!(
            store.thread_message("a", 1).unwrap().scope,
            MessageScope::Project
        );
        for index in ["thread_by_reply", "thread_by_role"] {
            assert!(index_names(&conn, "thread").contains(&index.to_string()));
        }
        assert!(
            index_names(&conn, "message_effects").contains(&"message_effects_by_kind".to_string())
        );

        // The conversation keeps working.
        let next = store
            .append_thread("a", said("the parser again", Some(IngestState::Pending)))
            .unwrap();
        assert_eq!(found(&store, "a", "parser"), vec![("a".into(), next.seq)]);
    }
}

#[test]
fn the_index_holds_only_redacted_text() {
    // A development build's database at its old 5, where the row upgrade
    // had run: the fixture's rows stand for ones it wrote after it, with a
    // credential in them, and there is no search index yet.
    let dir = tempfile::tempdir().unwrap();
    old_database_with_malformed_rows(dir.path(), 2);
    raw(dir.path())
        .pragma_update(None, "user_version", 5)
        .unwrap();
    let store = DoppelStore::new(dir.path());
    assert_eq!(found(&store, "b", "key"), vec![("b".into(), 2)]);
    assert!(found(&store, "b", KEY_TOKEN).is_empty());
    assert!(found(&store, "a", KEY_TOKEN).is_empty());
    assert!(indexed(dir.path(), KEY_TOKEN).is_empty());
    // What this build writes is redacted before the trigger sees it.
    store
        .append_thread("b", said(&format!("another {KEY}"), None))
        .unwrap();
    assert!(indexed(dir.path(), KEY_TOKEN).is_empty());
    assert_eq!(found(&store, "b", "another").len(), 1);
}

#[test]
fn only_activity_lines_are_trimmed() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let events = EVENT_KEEP + JOURNAL_SLACK + 1;
    let mut users = 0;
    for i in 0..events {
        store
            .append_thread("p", event(&format!("event {i}")))
            .unwrap();
        if i % 10 == 0 {
            store
                .append_thread("p", said(&format!("note {i}"), None))
                .unwrap();
            users += 1;
        }
    }
    let last = store
        .append_thread("p", said("the last word", None))
        .unwrap();
    users += 1;
    assert_eq!(users, 52);

    let thread = store.read_thread("p", usize::MAX);
    let roles = |role| thread.iter().filter(|m| m.role == role).count();
    assert_eq!(roles(ThreadRole::Event), EVENT_KEEP);
    assert_eq!(roles(ThreadRole::User), users);
    assert!(thread.windows(2).all(|w| w[0].seq < w[1].seq));
    assert_eq!(thread.last(), Some(&last));
    assert_eq!(last.seq, (events + users) as u64);
    // The kept events are the newest; the trim left the next seq alone.
    assert!(
        thread
            .iter()
            .any(|m| m.text == format!("event {}", events - 1))
    );
    assert!(!thread.iter().any(|m| m.text == "event 0"));
    assert!(thread.iter().any(|m| m.text == "note 0"));
    let next = store.append_thread("p", event("one more")).unwrap();
    assert_eq!(next.seq, last.seq + 1);
}

#[test]
fn a_search_finds_this_projects_messages_and_those_for_all_projects() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let a = store
        .append_thread("a", said("the parser crashes on tabs", None))
        .unwrap();
    let reply = store
        .append_thread("a", message("The parser is flaky here too."))
        .unwrap();
    store
        .append_thread("a", event("New: parser crashes"))
        .unwrap();
    store
        .append_thread("b", said("the parser of b only", None))
        .unwrap();
    let everywhere = store
        .append_thread(
            "c",
            ThreadMessage {
                scope: MessageScope::All,
                ..said("parser rules for every project", None)
            },
        )
        .unwrap();
    let mut from_a = found(&store, "a", "parser");
    from_a.sort();
    assert_eq!(
        from_a,
        vec![
            ("a".into(), a.seq),
            ("a".into(), reply.seq),
            ("c".into(), everywhere.seq)
        ]
    );
    assert_eq!(
        store.search_thread("a", "every", 5),
        vec![("c".into(), everywhere.clone())]
    );
    let mut from_b = found(&store, "b", "parser");
    from_b.sort();
    assert_eq!(from_b, vec![("b".into(), 1), ("c".into(), everywhere.seq)]);
    // Words are matched without their accents and by prefix when asked.
    store
        .append_thread("a", said("le déploiement a échoué", None))
        .unwrap();
    assert_eq!(found(&store, "a", "deploiement").len(), 1);
    assert_eq!(found(&store, "a", "\"cras\"*").len(), 1);
    // A query FTS5 cannot read finds nothing, and fails nothing.
    assert!(found(&store, "a", "\"unbalanced").is_empty());
}

#[test]
fn changing_a_messages_text_reindexes_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let m = store
        .append_thread("p", said("the deploy is flaky", Some(IngestState::Pending)))
        .unwrap();
    // Rewritten in place, as `settle_write` does with a receipt.
    let conn = raw(dir.path());
    conn.execute(
        "UPDATE thread SET body = ?1 WHERE project = 'p' AND seq = ?2",
        params![
            serde_json::to_string(&ThreadMessage {
                text: "the release is stuck".into(),
                ..m.clone()
            })
            .unwrap(),
            m.seq as i64
        ],
    )
    .unwrap();
    assert!(found(&store, "p", "flaky").is_empty());
    assert_eq!(found(&store, "p", "release"), vec![("p".into(), m.seq)]);

    // The ingest state is written to the column and the body; the text
    // stays findable.
    store.set_ingest("p", m.seq, IngestState::Done).unwrap();
    let read = store.thread_message("p", m.seq).unwrap();
    assert_eq!(read.ingest, Some(IngestState::Done));
    assert_eq!(read.text, "the release is stuck");
    assert_eq!(found(&store, "p", "release"), vec![("p".into(), m.seq)]);

    // On a malformed row (truncated JSON, a BLOB) only the column changes.
    for (seq, body) in [
        (
            40,
            Sql::Text(r#"{"seq":40,"role":"user","text":"cut"#.into()),
        ),
        (41, Sql::Blob(br#"{"seq":41,"text":"blob"}"#.to_vec())),
    ] {
        conn.execute(
            "INSERT INTO thread (project, seq, at_ms, role, body) VALUES ('p', ?1, 1, 'user', ?2)",
            params![seq, body],
        )
        .unwrap();
        store
            .set_ingest("p", seq as u64, IngestState::Failed)
            .unwrap();
        let (ingest, stored): (Option<String>, Sql) = conn
            .query_row(
                "SELECT ingest, body FROM thread WHERE project = 'p' AND seq = ?1",
                [seq],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(ingest.as_deref(), Some("failed"));
        assert_eq!(stored, body);
    }
}

#[test]
fn a_failed_commit_leaves_the_message_pending() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    store
        .append_thread("p", said("stop flagging lint", Some(IngestState::Pending)))
        .unwrap();
    let changed = Ledger {
        items: vec![item("ab12cd")],
        ..Ledger::default()
    };
    let failing = TurnWrite {
        ingest: Some(IngestState::Done),
        ..failing_turn(&changed)
    };
    assert!(store.commit_turn("p", failing).is_err());
    assert_eq!(
        store.thread_message("p", 1).unwrap().ingest,
        Some(IngestState::Pending)
    );
    assert_eq!(store.unfinished_messages_all().len(), 1);
    assert!(store.effects_for("p", 1).is_empty());
}

#[test]
fn a_message_without_effects_is_not_committed_twice() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    store
        .append_thread("p", said("what is open?", Some(IngestState::Pending)))
        .unwrap();
    let write = || TurnWrite {
        ingest: Some(IngestState::Answering),
        ..turn(
            1,
            None,
            Vec::new(),
            vec![receipt("Nothing to change.", &[])],
        )
    };
    assert!(matches!(
        store.commit_turn("p", write()).unwrap(),
        TurnWritten::Now { .. }
    ));
    assert_eq!(
        store.thread_message("p", 1).unwrap().ingest,
        Some(IngestState::Answering)
    );
    assert_eq!(
        store.commit_turn("p", write()).unwrap(),
        TurnWritten::Already
    );
    assert_eq!(seqs(&store.read_thread("p", 10)), vec![1, 2]);
    // A message that is not stored, or has no ingest state, is not written
    // to either.
    for seq in [9, 2] {
        assert_eq!(
            store
                .commit_turn(
                    "p",
                    TurnWrite {
                        ingest: Some(IngestState::Done),
                        ..turn(seq, None, vec![effect(0)], Vec::new())
                    }
                )
                .unwrap(),
            TurnWritten::Already
        );
    }
    assert_eq!(count(&raw(dir.path()), "message_effects", "p"), 0);
}

fn learned() -> MessageEffect {
    MessageEffect::new(
        0,
        Effect::Learned {
            rule_id: "r1".into(),
            watch: "lint".into(),
        },
        EffectState::Applied,
        7,
    )
}

#[test]
fn a_notice_and_its_learned_effect_are_written_together() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    store.append_thread("p", event("lint failed")).unwrap();
    let (notice, stored) = store
        .commit_notice("p", message("I will stop raising lint."), learned())
        .unwrap();
    assert_eq!(notice.seq, 2);
    assert_eq!((stored.message_seq, stored.receipt_seq), (2, Some(2)));
    assert!(stored.id > 0);
    assert_eq!(store.effects_for("p", 2), vec![stored.clone()]);
    assert_eq!(store.effect_by_id("p", stored.id), Some(stored));
    assert_eq!(store.read_thread("p", 1), vec![notice]);

    // An effect that cannot be stored takes its notice with it: an effect
    // already keyed on the seq the notice would get fails the insert.
    store
        .commit_turn("p", turn(3, None, vec![effect(0)], Vec::new()))
        .unwrap();
    assert!(
        store
            .commit_notice("p", message("Again."), learned())
            .is_err()
    );
    assert_eq!(seqs(&store.read_thread("p", 10)), vec![1, 2]);
}

#[test]
fn an_effect_state_change_survives_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let changed = chat_setup(&store);
    let waiting = MessageEffect {
        state: EffectState::Awaiting,
        ..effect(0)
    };
    let TurnWritten::Now { effects, .. } = store
        .commit_turn(
            "p",
            turn(1, None, vec![waiting], vec![receipt("Keep this?", &[0])]),
        )
        .unwrap()
    else {
        panic!("not written");
    };
    let mut confirmed = effects[0].clone();
    confirmed.state = EffectState::Applied;
    confirmed.after = Some(serde_json::json!({"id": "r1", "text": "rule 0"}));
    confirmed.updated_at_ms = 99;
    store
        .commit_effect("p", Some(&changed), &confirmed)
        .unwrap();

    let reloaded = DoppelStore::new(dir.path());
    assert_eq!(
        reloaded.effect_by_id("p", confirmed.id),
        Some(confirmed.clone())
    );
    assert_eq!(reloaded.load_ledger("p"), changed);
    let state: (String, i64) = raw(dir.path())
        .query_row(
            "SELECT state, updated_at_ms FROM message_effects WHERE id = ?1",
            [confirmed.id as i64],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, ("applied".into(), 99));

    // An effect that is not stored (or another project's) fails the write,
    // the ledger with it.
    let gone = MessageEffect {
        id: confirmed.id + 100,
        ..confirmed.clone()
    };
    let other = Ledger::default();
    assert!(reloaded.commit_effect("p", Some(&other), &gone).is_err());
    assert!(reloaded.commit_effect("q", None, &confirmed).is_err());
    assert_eq!(reloaded.load_ledger("p"), changed);
}

#[test]
fn a_reply_and_done_are_written_together() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let asked = store
        .append_thread("p", said("why is CI red?", Some(IngestState::Answering)))
        .unwrap();
    let failed = store
        .append_thread("p", said("and the deploy?", Some(IngestState::Failed)))
        .unwrap();
    let pending = store
        .append_thread("p", said("one more", Some(IngestState::Pending)))
        .unwrap();
    assert_eq!(
        store
            .unfinished_messages_all()
            .into_iter()
            .map(|(p, m)| (p, m.seq))
            .collect::<Vec<_>>(),
        vec![("p".into(), asked.seq), ("p".into(), pending.seq)]
    );

    let reply = store
        .append_reply(
            "p",
            ThreadMessage {
                reply_to: Some(asked.seq),
                ..message(&format!("A token expired: {KEY}"))
            },
            asked.seq,
        )
        .unwrap();
    assert!(!reply.text.contains(KEY));
    assert_eq!(store.read_thread("p", 1), vec![reply]);
    assert_eq!(
        store.thread_message("p", asked.seq).unwrap().ingest,
        Some(IngestState::Done)
    );
    // A failed message stays failed, so Send again is still offered.
    store
        .append_reply("p", event("doppel could not answer."), failed.seq)
        .unwrap();
    assert_eq!(
        store.thread_message("p", failed.seq).unwrap().ingest,
        Some(IngestState::Failed)
    );
    assert_eq!(store.unfinished_messages_all().len(), 1);
}

#[test]
fn send_again_clears_only_a_failed_message() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    store
        .append_thread("p", said("stop flagging lint", Some(IngestState::Pending)))
        .unwrap();
    let broken = MessageEffect {
        state: EffectState::Failed,
        note: Some("disk full".into()),
        ..effect(0)
    };
    store
        .commit_turn(
            "p",
            TurnWrite {
                ingest: Some(IngestState::Failed),
                ..turn(
                    1,
                    None,
                    vec![broken],
                    vec![receipt("I could not save that.", &[0])],
                )
            },
        )
        .unwrap();
    assert!(store.clear_failed_message("p", 1).unwrap());
    assert!(store.effects_for("p", 1).is_empty());
    assert_eq!(
        store.thread_message("p", 1).unwrap().ingest,
        Some(IngestState::Pending)
    );
    // Pending now, so a second Send again does nothing.
    assert!(!store.clear_failed_message("p", 1).unwrap());

    // A failed message that also changed something keeps it.
    store
        .append_thread("p", said("and this", Some(IngestState::Failed)))
        .unwrap();
    store
        .commit_turn("p", turn(3, None, vec![effect(0)], Vec::new()))
        .unwrap();
    assert!(!store.clear_failed_message("p", 3).unwrap());
    assert_eq!(store.effects_for("p", 3).len(), 1);
}

#[test]
fn effects_carry_their_row_id_and_another_projects_id_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    chat_setup(&store);
    let owed = MessageEffect {
        pending_write: true,
        ..effect(1)
    };
    let TurnWritten::Now { effects, .. } = store
        .commit_turn(
            "p",
            turn(
                1,
                None,
                vec![effect(0), owed],
                vec![receipt("Noted.", &[0, 1])],
            ),
        )
        .unwrap()
    else {
        panic!("not written");
    };
    let ids: Vec<u64> = effects.iter().map(|e| e.id).collect();
    assert!(ids.iter().all(|&id| id > 0));
    assert_ne!(ids[0], ids[1]);
    assert_eq!(store.effects_for("p", 1), effects);
    assert_eq!(store.effects_from("p", 1), effects);
    assert_eq!(store.effect_by_id("p", ids[1]).as_ref(), Some(&effects[1]));
    assert_eq!(store.effect_by_id("q", ids[1]), None);
    assert_eq!(store.effect_by_id("p", ids[1] + 10), None);
    assert_eq!(
        store.pending_writes_all(),
        vec![("p".to_string(), effects[1].clone())]
    );
    // The id is the row's, never part of the stored body.
    let body: String = raw(dir.path())
        .query_row(
            "SELECT body FROM message_effects WHERE id = ?1",
            [ids[0] as i64],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!body.contains("\"id\""), "{body}");
}

/// One effect of every kind there is. The match has no wildcard, so a kind
/// added later does not compile until it is listed here too.
fn every_kind() -> Vec<Effect> {
    let all = vec![
        Effect::Instruction {
            text: "less lint".into(),
            watch: Some("lint".into()),
            lean: Lean::Less,
            scope: MessageScope::All,
            global_hint: true,
            rule_id: Some("r1".into()),
        },
        Effect::Unrule {
            rule_id: "r1".into(),
            text: "less lint".into(),
            watch: None,
            scope: MessageScope::Project,
        },
        Effect::Task {
            title: "Check the parser".into(),
            why: "You asked for this in the chat.".into(),
            prompt: "Check the parser".into(),
            item_id: Some("ab12cd".into()),
        },
        Effect::Tasks {
            title: "Check the parser".into(),
            why: "You asked for this in the chat.".into(),
            prompt: "Check the parser".into(),
            mode: Some(EscalationMode::Fix),
            projects: vec![
                ProjectRef {
                    slug: "p".into(),
                    name: "shop".into(),
                },
                ProjectRef {
                    slug: "q".into(),
                    name: "web".into(),
                },
            ],
        },
        Effect::Updates {
            mode: EscalationMode::Research,
            projects: vec![ProjectRef {
                slug: "p".into(),
                name: "shop".into(),
            }],
        },
        Effect::Start {
            item_id: "ab12cd".into(),
            mode: EscalationMode::Research,
        },
        Effect::Ask {
            capability: Capability::Fix,
            scope: MessageScope::All,
        },
        Effect::WebOff {
            scope: MessageScope::Project,
        },
        Effect::Verdict {
            verdict: VerdictKind::Corrected,
            item_id: Some("ab12cd".into()),
            correction: Some("only for the API".into()),
            certainty: ReplyCertainty::Probable,
            duty_id: None,
        },
        Effect::Learned {
            rule_id: "r2".into(),
            watch: "dependabot".into(),
        },
        Effect::Focus {
            text: "ship the importer".into(),
            work: Some(WorkKind::Evolve),
            due_ms: Some(9_000),
        },
        Effect::Promise {
            text: "fix the login bug".into(),
            due_ms: 9_000,
            about: Some("issue:12".into()),
            commitment_id: Some("promise:abcdef".into()),
        },
        Effect::Support {
            commitment_id: "release".into(),
            subject: "v1.2.0".into(),
            relied_on: false,
        },
        Effect::Note {
            slot: "observe.monitoring".into(),
            text: "it's monitored in Sentry, project web".into(),
            part: Some(crate::doppel::understanding::Part {
                provider: "sentry".into(),
                name: "web".into(),
                scope: std::collections::BTreeMap::new(),
                deployed: None,
            }),
        },
        Effect::Wrong {
            entry_id: "u1a2b3c".into(),
            text: "Runs on Fly as shop-web".into(),
            pauses: true,
        },
        Effect::Outcome {
            terms: crate::doppel::outcome::DelegationTerms {
                project_slug: "p".into(),
                project_name: "Shop".into(),
                version: "0.3.0".into(),
                ..Default::default()
            },
            outcome_id: Some("o123".into()),
        },
        Effect::Stage {
            stage: crate::config::WorkStage::Release,
            level: crate::config::Level::Handle,
            scope: MessageScope::Project,
        },
    ];
    for e in &all {
        match e {
            Effect::Instruction { .. }
            | Effect::Unrule { .. }
            | Effect::Task { .. }
            | Effect::Start { .. }
            | Effect::Tasks { .. }
            | Effect::Updates { .. }
            | Effect::Ask { .. }
            | Effect::WebOff { .. }
            | Effect::Verdict { .. }
            | Effect::Learned { .. }
            | Effect::Focus { .. }
            | Effect::Promise { .. }
            | Effect::Support { .. }
            | Effect::Note { .. }
            | Effect::Wrong { .. }
            | Effect::Outcome { .. }
            | Effect::Stage { .. } => {}
        }
    }
    all
}

#[test]
fn every_effect_kind_round_trips_through_its_row() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    chat_setup(&store);
    let written: Vec<MessageEffect> = every_kind()
        .into_iter()
        .enumerate()
        .map(|(ord, effect)| MessageEffect {
            ord: ord as u32,
            note: Some(format!("why {ord}")),
            before: Some(serde_json::json!({"*": "absent"})),
            after: Some(serde_json::json!({"*": "present"})),
            receipt_seq: None,
            ..MessageEffect::new(1, effect, EffectState::Refused, 3)
        })
        .collect();
    let TurnWritten::Now { effects, .. } = store
        .commit_turn("p", turn(1, None, written.clone(), Vec::new()))
        .unwrap()
    else {
        panic!("not written");
    };
    let read = store.effects_for("p", 1);
    assert_eq!(read, effects);
    for (stored, sent) in read.iter().zip(&written) {
        assert_eq!(
            MessageEffect {
                id: 0,
                ..stored.clone()
            },
            *sent
        );
        // Every key of the stored body is the effect's or the row's, once.
        let body = serde_json::to_string(stored).unwrap();
        let keys: Vec<String> = serde_json::from_str::<Value>(&body)
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        let unique: HashSet<&String> = keys.iter().collect();
        assert_eq!(unique.len(), keys.len(), "{body}");
        // As keys: the kind `note` is also a value.
        assert_eq!(body.matches("\"note\":").count(), 1, "{body}");
        assert_eq!(body.matches("\"kind\":").count(), 1, "{body}");
    }
    let kinds: Vec<String> = raw(dir.path())
        .prepare("SELECT kind FROM message_effects WHERE project = 'p' ORDER BY ord")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        kinds,
        vec![
            "instruction",
            "unrule",
            "task",
            "tasks",
            "updates",
            "start",
            "ask",
            "web_off",
            "verdict",
            "learned",
            "focus",
            "promise",
            "support",
            "note",
            "wrong",
            "outcome",
            "stage"
        ]
    );
    // The stored kind is the effect's own name for itself.
    let named: Vec<&str> = every_kind().iter().map(Effect::kind_name).collect();
    assert_eq!(kinds, named);

    // A row of a kind a message no longer has (a stopped aim, a check left
    // out, a declined release step) is skipped as it reads; the rest stay.
    let conn = raw(dir.path());
    for (from, to) in [
        ("\"kind\":\"focus\"", "\"kind\":\"unfocus\""),
        ("\"kind\":\"note\"", "\"kind\":\"leave_out\""),
        ("\"kind\":\"wrong\"", "\"kind\":\"decline_recipe\""),
    ] {
        conn.execute(
            "UPDATE message_effects SET body = replace(body, ?1, ?2) WHERE project = 'p'",
            [from, to],
        )
        .unwrap();
    }
    let left: Vec<&str> = store
        .effects_for("p", 1)
        .iter()
        .map(|e| e.effect.kind_name())
        .collect();
    assert_eq!(left.len(), written.len() - 3, "{left:?}");
    for retired in ["focus", "note", "wrong"] {
        assert!(!left.contains(&retired), "{retired}");
    }
}

#[test]
fn answers_to_lists_the_rows_replying_to_a_message() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let reply = |seq: u64, m: ThreadMessage| ThreadMessage {
        reply_to: Some(seq),
        reply_certainty: Some(ReplyCertainty::Explicit),
        ..m
    };
    let asked = store.append_thread("p", message("Shall I look?")).unwrap();
    let yes = store
        .append_thread("p", reply(asked.seq, said("yes", None)))
        .unwrap();
    store.append_thread("p", event("CI passed")).unwrap();
    let answer = store
        .append_thread("p", reply(yes.seq, message("Looking.")))
        .unwrap();
    let also = store
        .append_thread("p", reply(asked.seq, said("and the docs", None)))
        .unwrap();
    store
        .append_thread("q", reply(asked.seq, said("elsewhere", None)))
        .unwrap();
    assert_eq!(
        seqs(&store.answers_to("p", asked.seq)),
        vec![yes.seq, also.seq]
    );
    assert_eq!(store.answers_to("p", yes.seq), vec![answer.clone()]);
    assert!(store.answers_to("p", answer.seq).is_empty());

    // A message's partner: what it answers, or else doppel's answer to it.
    assert_eq!(store.reply_partner("p", &yes), Some(asked.clone()));
    assert_eq!(store.reply_partner("p", &answer), Some(yes.clone()));
    let unbound = store.append_thread("p", said("what now?", None)).unwrap();
    let answered = store
        .append_thread("p", reply(unbound.seq, message("Nothing.")))
        .unwrap();
    assert_eq!(store.reply_partner("p", &unbound), Some(answered));
    assert_eq!(store.reply_partner("p", &asked), None);
}

#[test]
fn effects_from_covers_messages_and_receipts_in_view() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    store.append_thread("p", said("first", None)).unwrap();
    store
        .commit_turn(
            "p",
            turn(1, None, vec![effect(0)], vec![receipt("Noted.", &[0])]),
        )
        .unwrap();
    store.append_thread("p", said("second", None)).unwrap();
    store
        .commit_turn(
            "p",
            turn(
                3,
                None,
                vec![effect(0), effect(1)],
                vec![receipt("Noted both.", &[0, 1])],
            ),
        )
        .unwrap();
    store
        .commit_notice("p", message("I stopped raising lint."), learned())
        .unwrap();
    let keys = |from| -> Vec<(u64, u32)> {
        store
            .effects_from("p", from)
            .iter()
            .map(|e| (e.message_seq, e.ord))
            .collect()
    };
    assert_eq!(keys(1), vec![(1, 0), (3, 0), (3, 1), (5, 0)]);
    // From its receipt on, an effect of an earlier message is in view.
    assert_eq!(keys(2), vec![(1, 0), (3, 0), (3, 1), (5, 0)]);
    assert_eq!(keys(4), vec![(3, 0), (3, 1), (5, 0)]);
    assert_eq!(keys(5), vec![(5, 0)]);
    assert!(keys(6).is_empty());
    assert!(store.effects_from("q", 1).is_empty());
}

fn verdict(kind: VerdictKind, correction: Option<&str>, at: u64) -> MessageEffect {
    MessageEffect::new(
        0,
        Effect::Verdict {
            verdict: kind,
            item_id: Some("ab12cd".into()),
            correction: correction.map(str::to_string),
            certainty: ReplyCertainty::Explicit,
            duty_id: None,
        },
        EffectState::Recorded,
        at,
    )
}

#[test]
fn verdicts_since_skips_undone_ones_and_carries_the_answered_seq() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let card = store
        .append_thread(
            "p",
            ThreadMessage {
                item_id: Some("ab12cd".into()),
                ..message("New: the parser crashes")
            },
        )
        .unwrap();
    let answer = |text: &str| {
        store
            .append_thread(
                "p",
                ThreadMessage {
                    reply_to: Some(card.seq),
                    reply_certainty: Some(ReplyCertainty::Explicit),
                    ..said(text, None)
                },
            )
            .unwrap()
    };
    let old = answer("that was wrong");
    store
        .commit_turn(
            "p",
            turn(
                old.seq,
                None,
                vec![verdict(VerdictKind::Wrong, None, 50)],
                Vec::new(),
            ),
        )
        .unwrap();
    let fixed = answer("yes, but only for the API");
    let TurnWritten::Now { effects, .. } = store
        .commit_turn(
            "p",
            turn(
                fixed.seq,
                None,
                vec![
                    verdict(VerdictKind::Corrected, Some("only for the API"), 100),
                    MessageEffect {
                        ord: 1,
                        ..verdict(VerdictKind::Agreed, None, 100)
                    },
                ],
                Vec::new(),
            ),
        )
        .unwrap()
    else {
        panic!("not written");
    };
    let undone = MessageEffect {
        state: EffectState::Undone,
        ..effects[1].clone()
    };
    store.commit_effect("p", None, &undone).unwrap();
    // Effects of other kinds are not verdicts.
    store
        .commit_turn("p", turn(card.seq, None, vec![effect(0)], Vec::new()))
        .unwrap();

    assert_eq!(
        store.verdicts_since("p", 60),
        vec![SaidVerdict {
            message_seq: fixed.seq,
            answered_seq: Some(card.seq),
            item_id: Some("ab12cd".into()),
            at_ms: 100,
            verdict: VerdictKind::Corrected,
            note: Some("only for the API".into()),
            certainty: ReplyCertainty::Explicit,
            state: EffectState::Recorded,
        }]
    );
    let all = store.verdicts_since("p", 0);
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].message_seq, old.seq);
    assert!(store.verdicts_since("q", 0).is_empty());
}

#[test]
fn forget_and_adopt_cover_effects_and_search() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    store
        .append_thread("old", said("the parser crashes", None))
        .unwrap();
    store
        .commit_turn(
            "old",
            turn(1, None, vec![effect(0)], vec![receipt("Noted.", &[0])]),
        )
        .unwrap();
    store
        .note_removed("old", Path::new("/work/app"), 10)
        .unwrap();
    let adopted = store
        .adopt_removed(Path::new("/work/app"), "new", &[])
        .unwrap();
    assert_eq!(adopted.as_deref(), Some("old"));
    assert_eq!(found(&store, "new", "parser"), vec![("new".into(), 1)]);
    assert!(found(&store, "old", "parser").is_empty());
    let effects = store.effects_for("new", 1);
    assert_eq!(effects.len(), 1);
    assert_eq!(
        store.effect_by_id("new", effects[0].id),
        Some(effects[0].clone())
    );

    store.forget("new");
    assert!(found(&store, "new", "parser").is_empty());
    assert!(indexed(dir.path(), "parser").is_empty());
    assert!(indexed(dir.path(), "noted").is_empty());
    assert!(store.effects_for("new", 1).is_empty());
}

#[test]
fn paging_reads_before_a_seq_oldest_first() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    for i in 1..=9u64 {
        let m = match i % 3 {
            0 => event(&format!("event {i}")),
            1 => ThreadMessage {
                at_ms: i * 10,
                ..said(&format!("said {i}"), None)
            },
            _ => ThreadMessage {
                item_id: Some("c1".into()),
                ..message(&format!("doppel {i}"))
            },
        };
        store.append_thread("p", m).unwrap();
    }
    assert_eq!(seqs(&store.read_thread_before("p", 8, 3)), vec![5, 6, 7]);
    assert_eq!(seqs(&store.read_thread_before("p", 3, 10)), vec![1, 2]);
    assert!(store.read_thread_before("p", 1, 10).is_empty());
    assert_eq!(seqs(&store.read_conversation("p", 8, 3)), vec![4, 5, 7]);
    assert_eq!(
        seqs(&store.read_by_role("p", ThreadRole::User, 20, 10)),
        vec![4, 7]
    );
    assert_eq!(
        seqs(&store.read_by_role("p", ThreadRole::User, 0, 2)),
        vec![4, 7]
    );
    assert_eq!(store.latest_for_item("p", "c1").map(|m| m.seq), Some(8));
    assert_eq!(store.latest_for_item("p", "c2"), None);
    assert!(store.read_thread_before("q", 8, 3).is_empty());
}

/// A card in project `p`, its row in the thread, and the developer's
/// message answering that row explicitly, waiting for its ingest.
fn answered_card(store: &DoppelStore, text: &str) -> (DoppelItem, ThreadMessage, ThreadMessage) {
    let card = DoppelItem {
        status: crate::doppel::model::ItemStatus::Open,
        ..item("ab12cd")
    };
    store
        .save_ledger(
            "p",
            &Ledger {
                items: vec![card.clone()],
                ..Ledger::default()
            },
        )
        .unwrap();
    let row = store
        .append_thread(
            "p",
            ThreadMessage {
                item_id: Some(card.id.clone()),
                ..message("New: title ab12cd")
            },
        )
        .unwrap();
    let answer = store
        .append_thread(
            "p",
            ThreadMessage {
                at_ms: 500,
                reply_to: Some(row.seq),
                reply_certainty: Some(ReplyCertainty::Explicit),
                ..said(text, Some(IngestState::Pending))
            },
        )
        .unwrap();
    (card, row, answer)
}

/// Ingest `op` for `answer` as the chat turn does, apply it to the stored
/// ledger and commit it with its receipt. Returns the committed effects.
fn ingest_and_commit(
    store: &DoppelStore,
    card: &DoppelItem,
    answer: &ThreadMessage,
    op: crate::doppel::model::DoppelOp,
) -> Vec<MessageEffect> {
    use crate::doppel::effects::{
        ApplyCtx, IngestFacts, apply_all, effects_from_ingest, receipt_lines,
    };
    let situation = crate::doppel::situation::Situation::default();
    let watch_ok = |_: &str| false;
    let facts = IngestFacts {
        message_seq: answer.seq,
        scope: MessageScope::Project,
        project_slug: "shop",
        project_name: "shop",
        projects: &[],
        pasted: false,
        certainty: answer.reply_certainty,
        answered_card: Some(card),
        answered_outside: false,
        rules: &[],
        watch_ok: &watch_ok,
        situation: &situation,
        offset_min: 0,
        about: None,
        message: &answer.text,
        understanding: &crate::doppel::understanding::Understanding::default(),
        probes: &[],
    };
    let ops = crate::doppel::model::DoppelOps {
        ops: vec![op],
        ..crate::doppel::model::DoppelOps::default()
    };
    let mut result = effects_from_ingest(&ops, &facts, 1_000);
    let mut ledger = store.load_ledger("p");
    let ctx = ApplyCtx {
        message: answer,
        clicked: false,
        offset_min: 0,
    };
    apply_all(&mut result.effects, &mut ledger, &ctx, 1_000);
    let lines = receipt_lines(&result.effects, "shop", |_| None, 0);
    let receipt = ReceiptRow {
        message: ThreadMessage {
            role: ThreadRole::Doppel,
            reply_to: Some(answer.seq),
            reply_certainty: Some(ReplyCertainty::Explicit),
            ..message(&lines.join("\n"))
        },
        ords: result.effects.iter().map(|e| e.ord).collect(),
    };
    let TurnWritten::Now { effects, receipts } = store
        .commit_turn(
            "p",
            TurnWrite {
                message_seq: answer.seq,
                ledger: Some(&ledger),
                effects: result.effects,
                receipts: vec![receipt],
                ingest: Some(IngestState::Done),
            },
        )
        .unwrap()
    else {
        panic!("not written");
    };
    assert_eq!(receipts[0].text, lines.join("\n"));
    effects
}

#[test]
fn card_verdicts_stay_recorded_until_g4() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let (card, row, answer) = answered_card(&store, "that one is wrong");
    let effects = ingest_and_commit(
        &store,
        &card,
        &answer,
        crate::doppel::model::DoppelOp {
            op: "verdict".into(),
            kind: Some("wrong".into()),
            ..Default::default()
        },
    );
    // What was said is kept for learning and the card is as it was.
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0].state, EffectState::Recorded);
    let stored = store.load_ledger("p");
    assert_eq!(stored.items[0].status, card.status);
    assert_eq!(stored.items[0].dismiss_reason, None);
    let said = store.verdicts_since("p", 0);
    assert_eq!(said.len(), 1);
    assert_eq!(said[0].verdict, VerdictKind::Wrong);
    assert_eq!(said[0].answered_seq, Some(row.seq));
    assert_eq!(said[0].state, EffectState::Recorded);
    // Its receipt says only that it was heard.
    let thread = store.read_thread("p", 10);
    assert_eq!(thread.last().unwrap().text, "Noted.");
}

#[test]
fn said_verdicts_carry_both_seqs_and_the_correction() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let (card, row, answer) = answered_card(&store, "only the API, not the CLI");
    let effects = ingest_and_commit(
        &store,
        &card,
        &answer,
        crate::doppel::model::DoppelOp {
            op: "verdict".into(),
            kind: Some("corrected".into()),
            note: Some(format!("Only the API crashes, token {KEY}")),
            ..Default::default()
        },
    );
    let said = store.verdicts_since("p", 0);
    // The correction is kept redacted.
    let note = said[0].note.clone().unwrap();
    assert!(note.starts_with("Only the API crashes"), "{note}");
    assert!(!note.contains(KEY_TOKEN), "{note}");
    assert_eq!(
        said,
        vec![SaidVerdict {
            message_seq: answer.seq,
            answered_seq: Some(row.seq),
            item_id: Some("ab12cd".into()),
            at_ms: 1_000,
            verdict: VerdictKind::Corrected,
            note: Some(note),
            certainty: ReplyCertainty::Explicit,
            state: effects[0].state,
        }]
    );
    // The developer's message is done: nothing in it waits for a reply.
    let stored = store.thread_message("p", answer.seq).unwrap();
    assert_eq!(stored.ingest, Some(IngestState::Done));
}
