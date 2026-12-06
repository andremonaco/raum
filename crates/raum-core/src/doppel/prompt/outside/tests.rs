use serde_json::json;

use super::*;
use crate::doppel::harness::HARNESSES;
use crate::doppel::headless::default_observer_model;
use crate::doppel::model::{DoppelItem, ItemStatus, JournalKind, Rule};
use crate::doppel::origin::Origin;

fn fact(seq: u64, key: &str, text: &str) -> JournalEntry {
    JournalEntry {
        seq,
        at_ms: 1_000,
        kind: JournalKind::Fact,
        session: key.split(':').next().unwrap_or_default().to_string(),
        key: Some(key.to_string()),
        text: text.to_string(),
        ..JournalEntry::default()
    }
}

fn ctx<'a>(ledger: &'a Ledger, entries: &'a [JournalEntry]) -> OutsideContext<'a> {
    OutsideContext {
        project_name: "app",
        ledger,
        entries,
        global_instructions: &[],
        playbook: "",
        repo_instructions: &[],
        now_ms: 61_000,
    }
}

#[test]
fn the_outside_schema_allows_only_add_with_sources() {
    let schema = outside_ops_schema();
    let item = &schema["properties"]["ops"]["items"];
    assert_eq!(item["properties"]["op"]["enum"], json!(["add"]));
    assert_eq!(
        item["properties"]["sources"],
        json!({ "type": "array", "items": { "type": "string" }, "minItems": 1 })
    );
    let required = item["required"].as_array().unwrap();
    assert!(required.contains(&json!("sources")));
    assert_eq!(item["additionalProperties"], json!(false));
    // Everything else as the look's schema, so the same parser reads it.
    let look = crate::doppel::prompt::ops_schema();
    let look_item = &look["properties"]["ops"]["items"];
    assert_eq!(item["required"], look_item["required"]);
    for field in [
        "title", "why", "kind", "evidence", "prompt", "watch", "mode",
    ] {
        assert_eq!(
            item["properties"][field], look_item["properties"][field],
            "{field}"
        );
    }
}

#[test]
fn outside_prompt_shows_only_typed_rules() {
    let mut ledger = Ledger::default();
    ledger.rules.push(Rule {
        id: "r1".into(),
        text: "Never raise anything about the docs site".into(),
        watch: None,
        created_at_ms: 1,
        learned: false,
        origin: Origin::DeveloperTyped,
    });
    ledger.rules.push(Rule {
        id: "r2".into(),
        text: "doppel stopped raising Dependabot updates".into(),
        watch: Some("dependabot_prs".into()),
        created_at_ms: 2,
        learned: true,
        origin: Origin::ObservedByCode,
    });
    let entries = [fact(7, "issues:42", "Saving crashes on Windows")];
    let global = ["Answer in English".to_string()];
    let p = build_outside_prompt(&OutsideContext {
        global_instructions: &global,
        ..ctx(&ledger, &entries)
    });
    assert!(p.contains("- Answer in English"), "{p}");
    assert!(
        p.contains("- Never raise anything about the docs site"),
        "{p}"
    );
    assert!(!p.contains("stopped raising Dependabot"), "{p}");
    assert!(!p.contains("dependabot_prs"), "{p}");
}

#[test]
fn outside_prompt_shows_each_report_with_its_source_key() {
    let mut ledger = Ledger::default();
    ledger.items.push(DoppelItem {
        id: "a1a1a1".into(),
        title: "Saving crashes".into(),
        sources: vec!["issues:41".into()],
        status: ItemStatus::Open,
        outside_input: true,
        ..DoppelItem::default()
    });
    // A card of the developer's own is none of this run's business.
    ledger.items.push(DoppelItem {
        id: "b2b2b2".into(),
        title: "Bump the MSRV".into(),
        status: ItemStatus::Open,
        ..DoppelItem::default()
    });
    let entries = [
        fact(7, "issues:42", "Saving crashes on Windows"),
        JournalEntry {
            key: None,
            ..fact(8, "issues", "a comment without a key")
        },
    ];
    let p = build_outside_prompt(&ctx(&ledger, &entries));
    assert!(p.contains("[issues:42] 1 min ago — "), "{p}");
    assert!(p.contains("[journal:8]"), "{p}");
    assert!(p.contains("- Saving crashes (issues:41)"), "{p}");
    assert!(!p.contains("Bump the MSRV"), "{p}");
    assert!(!p.contains("a1a1a1"), "{p}");
    assert!(p.ends_with(OUTSIDE_JOB), "{p}");
    assert_eq!(
        authority::shown_sources(&entries),
        ["issues:42".to_string(), "journal:8".to_string()]
            .into_iter()
            .collect()
    );
}

#[test]
fn outside_entries_leave_out_ended_reports() {
    let ended = JournalEntry {
        kind: JournalKind::FactCleared,
        ..fact(2, "issues:41", "closed")
    };
    let kept = outside_entries(&[fact(1, "issues:42", "open"), ended]);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].seq, 1);
}

#[test]
fn outside_run_spec_is_digest() {
    let scratch = tempfile::tempdir().unwrap();
    for h in HARNESSES {
        let kind = h.kind();
        let model = default_observer_model(kind);
        let spec = outside_spec(kind, model.as_ref(), "PROMPT", scratch.path()).unwrap();
        let digest = headless_spec(
            kind,
            HeadlessMode::Digest {
                schema: &outside_ops_schema(),
            },
            model.as_ref(),
            OUTSIDE_SYSTEM_PROMPT,
            "PROMPT",
            scratch.path(),
            scratch.path(),
        )
        .unwrap();
        // The shape every_harness_runs_every_shape_read_only checks for
        // each harness: no tools of any kind, nothing online, no project.
        assert_eq!(spec, digest, "{kind:?}");
        assert_eq!(spec.cwd, scratch.path(), "{kind:?}");
        assert!(!spec.reads_repo, "{kind:?}");
    }
}
