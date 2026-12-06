use std::path::Path;

use rusqlite::Connection;

use super::*;
use crate::doppel::duty::Actor;
use crate::doppel::store::{DB_FILE, MIGRATIONS};

const NOW: u64 = 1_796_000_000_000;
const DAY: u64 = 24 * 60 * 60 * 1000;
const KEY: &str = "sk-ant-api03-abcdefghijklmnop1234";

fn raw(dir: &Path) -> Connection {
    Connection::open(dir.join(DB_FILE)).unwrap()
}

fn click(at_ms: u64, verdict: &str) -> Episode {
    Episode {
        at_ms,
        kind: EpisodeKind::Click,
        actor: Actor::Developer,
        subject: Some("c1".into()),
        category: Some("ci".into()),
        text: "CI is red on main".into(),
        verdict: Some(verdict.into()),
        ..Episode::default()
    }
}

fn prompt(at_ms: u64, author: Option<PromptAuthor>, text: &str) -> JournalEntry {
    JournalEntry {
        at_ms,
        kind: JournalKind::Prompt,
        session: "s1".into(),
        text: text.into(),
        author,
        ..JournalEntry::default()
    }
}

fn fact(at_ms: u64, n: usize) -> JournalEntry {
    JournalEntry {
        at_ms,
        kind: JournalKind::Fact,
        session: "ci".into(),
        key: Some(format!("ci:{n}")),
        text: format!("build {n} failed"),
        ..JournalEntry::default()
    }
}

fn texts(entries: &[JournalEntry]) -> Vec<&str> {
    entries.iter().map(|e| e.text.as_str()).collect()
}

#[test]
fn episodes_are_redacted_and_clipped_before_the_write() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let long = format!("token {KEY} {}", "x".repeat(3000));
    let id = store
        .append_episode(
            "p",
            &Episode {
                text: long,
                subject: Some(format!("c1 {KEY}")),
                ..click(NOW, "dismiss")
            },
        )
        .unwrap();
    // Nothing of the key reached the database, in any column.
    let conn = raw(dir.path());
    let row: String = conn
        .query_row(
            "SELECT body || COALESCE(subject, '') FROM episodes WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!row.contains(KEY), "{row}");
    let kept = store.episodes_by_id("p", &[id]);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].id, id);
    assert!(kept[0].text.contains(crate::doppel::REDACTED));
    assert_eq!(kept[0].text.chars().count(), EPISODE_TEXT_MAX);
    assert!(!kept[0].subject.as_deref().unwrap().contains(KEY));
    // The other fields are as given; the columns index them.
    assert_eq!(kept[0].verdict.as_deref(), Some("dismiss"));
    let (kind, actor): (String, String) = conn
        .query_row(
            "SELECT kind, actor FROM episodes WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((kind.as_str(), actor.as_str()), ("click", "developer"));
}

#[test]
fn episodes_expire_by_age_not_count() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let old = store.append_episode("p", &click(NOW, "dismiss")).unwrap();
    // Many more, all young: count alone drops nothing.
    for n in 0..50 {
        store
            .append_episode("p", &click(NOW + EPISODE_KEEP_MS - 100 + n, "snooze"))
            .unwrap();
    }
    assert_eq!(store.episodes_by_id("p", &[old]).len(), 1);
    // One written a moment past the window takes the oldest with it.
    store
        .append_episode("p", &click(NOW + EPISODE_KEEP_MS + 1, "restore"))
        .unwrap();
    assert!(store.episodes_by_id("p", &[old]).is_empty());
    assert_eq!(store.episodes_since("p", 0, &[], 1000).len(), 51);
    // Another project's are untouched by it.
    let other = store.append_episode("q", &click(NOW, "dismiss")).unwrap();
    store
        .append_episode("p", &click(NOW + 2 * EPISODE_KEEP_MS, "restore"))
        .unwrap();
    assert_eq!(store.episodes_by_id("q", &[other]).len(), 1);
}

#[test]
fn the_backstop_drops_oldest_first() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    // Fill to the backstop directly: one write at a time would be slow.
    // Opening the store migrates: the table is there from here on.
    assert!(store.episodes_since("p", 0, &[], 1).is_empty());
    {
        let conn = raw(dir.path());
        let body = serde_json::to_string(&click(0, "dismiss")).unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        for n in 0..EPISODE_BACKSTOP as u64 {
            tx.execute(
                "INSERT INTO episodes (project, at_ms, kind, actor, body)
                 VALUES ('p', ?1, 'click', 'developer', ?2)",
                rusqlite::params![sql_int(NOW + n), body],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }
    let newest = store
        .append_episode("p", &click(NOW + EPISODE_BACKSTOP as u64, "fix"))
        .unwrap();
    let conn = raw(dir.path());
    let (count, oldest): (i64, i64) = conn
        .query_row(
            "SELECT COUNT(*), MIN(at_ms) FROM episodes WHERE project = 'p'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(count, EPISODE_BACKSTOP as i64);
    // The very first went, the one just written stayed.
    assert_eq!(oldest, sql_int(NOW + 1));
    assert_eq!(store.episodes_by_id("p", &[newest]).len(), 1);
}

#[test]
fn episodes_since_reads_newest_first_by_kind() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    store.append_episode("p", &click(NOW, "dismiss")).unwrap();
    store
        .append_episode(
            "p",
            &Episode {
                kind: EpisodeKind::Act,
                actor: Actor::Doppel,
                ..click(NOW + 1, "fix")
            },
        )
        .unwrap();
    store
        .append_episode("p", &click(NOW + 2, "snooze"))
        .unwrap();
    let verdicts = |kinds: &[EpisodeKind], since: u64, limit: usize| -> Vec<String> {
        store
            .episodes_since("p", since, kinds, limit)
            .into_iter()
            .filter_map(|e| e.verdict)
            .collect()
    };
    assert_eq!(verdicts(&[], 0, 10), ["snooze", "fix", "dismiss"]);
    assert_eq!(
        verdicts(&[EpisodeKind::Click], 0, 10),
        ["snooze", "dismiss"]
    );
    assert_eq!(verdicts(&[EpisodeKind::Act], 0, 10), ["fix"]);
    assert_eq!(verdicts(&[], NOW + 1, 10), ["snooze", "fix"]);
    assert_eq!(verdicts(&[EpisodeKind::Click], 0, 1), ["snooze"]);
}

#[test]
fn typed_prompts_since_reads_only_typed_rows() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    for (n, author) in [
        Some(PromptAuthor::Typed),
        Some(PromptAuthor::Agent),
        Some(PromptAuthor::Doppel),
        Some(PromptAuthor::Raum),
        Some(PromptAuthor::Unknown),
        Some(PromptAuthor::Typed),
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("{author:?} {n}");
        store
            .append_journal("p", prompt(NOW + n as u64, author, &text))
            .unwrap();
    }
    let typed = store.typed_prompts_since("p", 0, 10);
    assert_eq!(texts(&typed), ["Some(Typed) 5", "Some(Typed) 0"]);
    assert_eq!(
        texts(&store.typed_prompts_since("p", NOW + 1, 10)),
        ["Some(Typed) 5"]
    );
    assert_eq!(
        texts(&store.typed_prompts_since("p", 0, 1)),
        ["Some(Typed) 5"]
    );
    assert!(store.typed_prompts_since("q", 0, 10).is_empty());
}

#[test]
fn a_typed_correction_quoting_a_card_id_is_still_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    // The delivery record said the developer typed it; the card id in the
    // text does not make it doppel's.
    store
        .append_journal(
            "p",
            prompt(
                NOW,
                Some(PromptAuthor::Typed),
                "no, doppel:a1b2c3 is wrong, keep the old parser",
            ),
        )
        .unwrap();
    // A brief doppel delivered with the same id is doppel's.
    store
        .append_journal(
            "p",
            prompt(NOW + 1, Some(PromptAuthor::Doppel), "Fix doppel:a1b2c3"),
        )
        .unwrap();
    assert_eq!(
        texts(&store.typed_prompts_since("p", 0, 10)),
        ["no, doppel:a1b2c3 is wrong, keep the old parser"]
    );
}

#[test]
fn legacy_prompts_without_an_author_are_never_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    store
        .append_journal("p", prompt(NOW, None, "always run the tests"))
        .unwrap();
    // A row from before authors, written straight into an old schema's
    // table: no column, no body field.
    {
        let conn = raw(dir.path());
        conn.execute(
            "INSERT INTO journal (project, seq, at_ms, kind, session, body)
             VALUES ('p', 9, ?1, 'prompt', 's1', ?2)",
            rusqlite::params![
                sql_int(NOW + 1),
                serde_json::json!({"seq": 9, "atMs": NOW + 1, "kind": "prompt",
                    "session": "s1", "text": "use pnpm"})
                .to_string()
            ],
        )
        .unwrap();
        // A row whose column says typed but whose body says nothing: the
        // body decides.
        conn.execute(
            "INSERT INTO journal (project, seq, at_ms, kind, session, author, body)
             VALUES ('p', 10, ?1, 'prompt', 's1', 'typed', ?2)",
            rusqlite::params![
                sql_int(NOW + 2),
                serde_json::json!({"seq": 10, "atMs": NOW + 2, "kind": "prompt",
                    "session": "s1", "text": "edited by hand"})
                .to_string()
            ],
        )
        .unwrap();
    }
    assert!(store.typed_prompts_since("p", 0, 10).is_empty());
    // They are still in the journal, for everything else.
    assert_eq!(store.read_journal("p").len(), 3);
}

#[test]
fn journal_by_seq_returns_what_is_still_kept() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    for n in 0..5 {
        store
            .append_journal(
                "p",
                prompt(NOW + n, Some(PromptAuthor::Typed), &format!("p{n}")),
            )
            .unwrap();
    }
    store
        .append_journal("q", prompt(NOW, None, "other"))
        .unwrap();
    let got = store.journal_by_seq("p", &[4, 2, 99, 2]);
    assert_eq!(texts(&got), ["p1", "p3"]);
    assert_eq!(got.iter().map(|e| e.seq).collect::<Vec<_>>(), [2, 4]);
    assert!(store.journal_by_seq("p", &[]).is_empty());
    // A row that aged out is simply not there.
    raw(dir.path())
        .execute("DELETE FROM journal WHERE project = 'p' AND seq = 2", [])
        .unwrap();
    assert_eq!(texts(&store.journal_by_seq("p", &[2, 4])), ["p3"]);
    // Only the project's own.
    assert_eq!(texts(&store.journal_by_seq("q", &[1])), ["other"]);
}

#[test]
fn a_reflection_input_lists_exactly_the_typed_prompts_of_the_last_30_days() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let now = NOW + 100 * DAY;
    let mut expected = Vec::new();
    for day in 0..60u64 {
        let at = now - (60 - day) * DAY;
        let text = format!("typed on day {day}");
        store
            .append_journal("p", prompt(at, Some(PromptAuthor::Typed), &text))
            .unwrap();
        if at >= now - 30 * DAY {
            expected.push(text);
        }
        store
            .append_journal("p", prompt(at + 1, Some(PromptAuthor::Agent), "agent says"))
            .unwrap();
        store
            .append_journal(
                "p",
                prompt(at + 2, Some(PromptAuthor::Doppel), "doppel brief"),
            )
            .unwrap();
    }
    for n in 0..1000 {
        store
            .append_journal("p", fact(now - DAY + n as u64, n))
            .unwrap();
    }
    expected.reverse();
    let got = store.typed_prompts_since("p", now - 30 * DAY, 120);
    assert_eq!(texts(&got), expected);
    assert_eq!(got.len(), 30);
}

#[test]
fn an_old_database_gains_the_episodes_table() {
    for version in 1..MIGRATIONS.len() {
        let dir = tempfile::tempdir().unwrap();
        {
            let conn = raw(dir.path());
            for sql in &MIGRATIONS[..version] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", version as i64)
                .unwrap();
        }
        let store = DoppelStore::new(dir.path());
        let id = store.append_episode("p", &click(NOW, "dismiss")).unwrap();
        assert_eq!(store.episodes_by_id("p", &[id]).len(), 1, "{version}");
        let conn = raw(dir.path());
        let now: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(now, MIGRATIONS.len() as i64);
        // Lane 2's log tables (migration 8) are there too.
        let tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' \
                 AND name IN ('episodes', 'log_windows', 'log_signatures')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 3, "{version}");
    }
}

#[test]
fn adoption_moves_episodes() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    // A project whose only data is a click has data: it is adopted.
    store.append_episode("old", &click(NOW, "dismiss")).unwrap();
    store
        .note_removed("old", Path::new("/work/app"), 10)
        .unwrap();
    let adopted = store
        .adopt_removed(Path::new("/work/app"), "new", &[])
        .unwrap();
    assert_eq!(adopted.as_deref(), Some("old"));
    assert_eq!(store.episodes_since("new", 0, &[], 10).len(), 1);
    assert!(store.episodes_since("old", 0, &[], 10).is_empty());
    // A retired slug takes no new episode.
    assert!(store.append_episode("old", &click(NOW, "fix")).is_err());
}

#[test]
fn forget_clears_episodes() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    store.append_episode("p", &click(NOW, "dismiss")).unwrap();
    store.append_episode("q", &click(NOW, "dismiss")).unwrap();
    store.forget("p");
    assert!(store.episodes_since("p", 0, &[], 10).is_empty());
    let left: i64 = raw(dir.path())
        .query_row(
            "SELECT COUNT(*) FROM episodes WHERE project = 'p'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
    assert_eq!(store.episodes_since("q", 0, &[], 10).len(), 1);
}
