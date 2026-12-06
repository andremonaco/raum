use serde_json::json;

use super::*;
use crate::doppel::duty::work::{self, Material, wants_step};

const NOW: u64 = 1_796_385_600_000; // 4 Dec 2026, 12:00 UTC

/// A duty as the store hands it back.
fn stored(new: NewDuty) -> Duty {
    Duty {
        id: "d1".into(),
        kind: new.kind,
        subject: new.subject,
        title: new.title,
        state: new.state,
        next_actor: new.next_actor,
        step: new.step,
        result: new.result,
        origin: new.origin,
        run_cap: new.run_cap,
        cost_cap_micros: new.cost_cap_micros,
        detail: new.detail,
        created_at_ms: NOW,
        ..Duty::default()
    }
}

fn finding(tool: &str, path: &str, line: usize, symbol: &str) -> Finding {
    Finding::new(
        FindingKind::UnusedCode,
        tool,
        path,
        line,
        symbol,
        &format!("`{symbol}` is unused"),
    )
}

fn collected_pass(findings: Vec<Finding>, branches: Vec<MergedBranch>) -> Duty {
    let mut duty = stored(opens(NOW, NOW).unwrap());
    let told = collected(
        &mut duty,
        Collected {
            findings,
            branches,
            checked: vec!["cargo machete".into(), "git".into()],
            not_checked: vec!["Python (no vulture)".into()],
            ..Collected::default()
        },
        &BTreeMap::new(),
        &BTreeSet::new(),
        NOW,
    );
    let _ = told;
    duty
}

fn material_for(duty: &Duty) -> TidyMaterial {
    let detail = TidyDetail::of(duty);
    let excerpts: BTreeMap<String, String> = detail
        .findings
        .iter()
        .map(|f| (f.id.clone(), format!("    1  {}\n", f.symbol)))
        .collect();
    let ids = listed(&detail, &excerpts);
    TidyMaterial { excerpts, ids }
}

#[test]
fn tidy_is_due_by_activity_deployment_or_never() {
    let day = DAY_MS;
    let base = Cadence {
        ready: true,
        first_seen_ms: NOW - 30 * day,
        last_pass_ms: 0,
        last_work_ms: NOW - day,
        deployed_or_committed: false,
    };
    // The first pass: 7 days after doppel first saw it.
    assert_eq!(tidy_due(&base, NOW), Some(NOW - 23 * day));
    // Not studied yet, or never seen: none.
    assert_eq!(
        tidy_due(
            &Cadence {
                ready: false,
                ..base
            },
            NOW
        ),
        None
    );
    assert_eq!(
        tidy_due(
            &Cadence {
                first_seen_ms: 0,
                ..base
            },
            NOW
        ),
        None
    );
    // Worked on: every 14 days.
    let active = Cadence {
        last_pass_ms: NOW - 10 * day,
        ..base
    };
    assert_eq!(tidy_due(&active, NOW), Some(NOW + 4 * day));
    // Deployed or committed, not worked on: every 30 days.
    let deployed = Cadence {
        last_work_ms: NOW - 40 * day,
        deployed_or_committed: true,
        ..active
    };
    assert_eq!(tidy_due(&deployed, NOW), Some(NOW + 20 * day));
    // Parked: neither.
    let parked = Cadence {
        deployed_or_committed: false,
        ..deployed
    };
    assert_eq!(tidy_due(&parked, NOW), None);
    assert_eq!(subject(NOW), "tidy:2026-12-04");
}

#[test]
fn cargo_machete_tsc_vulture_and_staticcheck_output_parse() {
    let machete = "Analyzing dependencies of crates in this directory...\n\
        cargo-machete found the following unused dependencies in this directory:\n\
        raum-core -- ./crates/raum-core/Cargo.toml:\n\tserde_yaml\n\tlibc\n\
        app -- ./Cargo.toml:\n\tanyhow\n\n\
        If you believe cargo-machete has detected an unused dependency incorrectly,\n\
        [package.metadata.cargo-machete]\nignored = [\"prost\"]\nDone!\n";
    let got = parse_machete(machete);
    let short: Vec<(&str, &str)> = got
        .iter()
        .map(|f| (f.path.as_str(), f.symbol.as_str()))
        .collect();
    assert_eq!(
        short,
        [
            ("crates/raum-core/Cargo.toml", "serde_yaml"),
            ("crates/raum-core/Cargo.toml", "libc"),
            ("Cargo.toml", "anyhow"),
        ]
    );
    assert_eq!(got[0].what, "unused dependency `serde_yaml` of raum-core");
    assert_eq!(got[0].kind, FindingKind::UnusedDependency);

    let tsc = "src/a.ts(12,5): error TS6133: 'helper' is declared but its value is never read.\n\
        src/b.ts(3,1): error TS2322: Type 'string' is not assignable to type 'number'.\n\
        src/c.ts(7,10): error TS6196: 'Shape' is declared but never used.\n";
    let got = parse_tsc(tsc, "frontend");
    assert_eq!(got.len(), 2);
    assert_eq!(
        (got[0].place(), got[0].symbol.as_str(), got[0].tool.as_str()),
        ("frontend/src/a.ts:12".to_string(), "helper", "tsc")
    );
    assert_eq!(got[1].symbol, "Shape");

    let vulture = "app/util.py:12: unused function 'parse_old' (60% confidence)\n\
        app/x.py:3: unused import 'os' (90% confidence)\nnot a finding\n";
    let got = parse_vulture(vulture);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].place(), "app/util.py:12");
    assert_eq!(got[0].symbol, "parse_old");
    assert_eq!(got[0].what, "unused function 'parse_old'");

    let sc = "pkg/x.go:12:6: func helper is unused (U1000)\n\
        pkg/y.go:4:2: field count is unused (U1000)\npkg/z.go:1:1: something else (SA1000)\n";
    let got = parse_staticcheck(sc);
    assert_eq!(got.len(), 2);
    assert_eq!(
        (got[0].place(), got[0].symbol.as_str()),
        ("pkg/x.go:12".to_string(), "helper")
    );
    assert_eq!(got[1].symbol, "count");

    // A path that leaves the project or is a credential file is never kept.
    assert!(parse_vulture("../etc/x.py:1: unused function 'a' (60% confidence)").is_empty());
    assert!(parse_vulture("/etc/x.py:1: unused function 'a' (60% confidence)").is_empty());
    assert!(parse_vulture(".env:1: unused variable 'a' (60% confidence)").is_empty());
}

#[test]
fn squash_merged_branches_count_only_when_the_tip_is_the_merged_head() {
    let refs = parse_refs(
        "main aaaa 1796000000\nfeat/done bbbb 1795000000\nfeat/squashed cccc 1795000000\n\
         feat/moved dddd 1795000000\nfeat/checked-out eeee 1795000000\nfeat/open ffff 1\n",
    );
    let merged_by_git = vec![
        "main".to_string(),
        "feat/done".to_string(),
        "feat/checked-out".to_string(),
    ];
    let prs = parse_merged_prs(&json!([
        { "headRefName": "feat/squashed", "headRefOid": "cccc", "number": 41, "mergedAt": "x" },
        // Merged, but the branch moved on since: not counted.
        { "headRefName": "feat/moved", "headRefOid": "0000", "number": 42, "mergedAt": "x" },
    ]));
    let busy: BTreeSet<String> = ["feat/checked-out".to_string()].into();
    let got = merged_branches(&refs, &merged_by_git, &prs, "main", &busy);
    assert_eq!(
        got,
        [
            MergedBranch {
                name: "feat/done".into(),
                tip: "bbbb".into(),
                pr: None,
            },
            MergedBranch {
                name: "feat/squashed".into(),
                tip: "cccc".into(),
                pr: Some(41),
            },
        ]
    );
    assert!(!branch_ok("-D"));
    assert!(!branch_ok("a;rm -rf"));
    assert!(branch_ok("feat/x.y_z-1"));
}

#[test]
fn worktrees_with_changes_or_a_session_are_never_listed() {
    let rows = parse_worktrees(
        "worktree /p\nHEAD aaaa\nbranch refs/heads/main\n\n\
         worktree /p/.raum/old\nHEAD bbbb\nbranch refs/heads/feat/old\n\n\
         worktree /p/.raum/gone\nHEAD cccc\ndetached\nprunable gitdir file points to non-existent location\n",
    );
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1].branch.as_deref(), Some("feat/old"));
    assert!(rows[2].prunable && rows[2].branch.is_none());
    let old = WorktreeFacts {
        row: rows[1].clone(),
        clean: true,
        merged_or_gone: true,
        session_recent: false,
        last_commit_ms: NOW - 20 * DAY_MS,
    };
    assert_eq!(
        old_worktrees(std::slice::from_ref(&old), NOW),
        [OldWorktree {
            path: "/p/.raum/old".into(),
            branch: Some("feat/old".into()),
        }]
    );
    for not in [
        WorktreeFacts {
            clean: false,
            ..old.clone()
        },
        WorktreeFacts {
            session_recent: true,
            ..old.clone()
        },
        WorktreeFacts {
            merged_or_gone: false,
            ..old.clone()
        },
        WorktreeFacts {
            last_commit_ms: NOW - 3 * DAY_MS,
            ..old.clone()
        },
    ] {
        assert!(
            old_worktrees(std::slice::from_ref(&not), NOW).is_empty(),
            "{not:?}"
        );
    }
    // A prunable one is listed unless a session uses it.
    let gone = WorktreeFacts {
        row: rows[2].clone(),
        clean: true,
        ..WorktreeFacts::default()
    };
    assert_eq!(old_worktrees(std::slice::from_ref(&gone), NOW).len(), 1);
    let used = WorktreeFacts {
        session_recent: true,
        ..gone
    };
    assert!(old_worktrees(&[used], NOW).is_empty());
}

#[test]
fn todos_count_only_when_yours_and_30_to_180_days_old() {
    let hits = parse_grep(
        "src/a.rs:10:    // TODO: drop the old parser\nsrc/a.rs:20:    // FIXME later\n\
         src/b.rs:5:// HACK around the bug\nsrc/c.rs:1:// TODO someone else's\n.env:1:# TODO x\n",
    );
    assert_eq!(hits.len(), 4, "credential files are skipped");
    let sec = |days: u64| (NOW - days * DAY_MS) / 1000;
    let blame_a = format!(
        "{sha} 10 10 1\nauthor-mail <Me@Example.com>\nauthor-time {t1}\n\t// TODO: drop the old parser\n\
         {sha} 20 20 1\nauthor-mail <me@example.com>\nauthor-time {t2}\n\t// FIXME later\n",
        sha = "a".repeat(40),
        t1 = sec(60),
        t2 = sec(10),
    );
    let blame_b = format!(
        "{sha} 5 5 1\nauthor-mail <me@example.com>\nauthor-time {t}\n\t// HACK\n",
        sha = "b".repeat(40),
        t = sec(200),
    );
    let blame_c = format!(
        "{sha} 1 1 1\nauthor-mail <ana@example.com>\nauthor-time {t}\n\t// TODO\n",
        sha = "c".repeat(40),
        t = sec(60),
    );
    let mut blames = BTreeMap::new();
    blames.insert("src/a.rs".to_string(), parse_blame(&blame_a));
    blames.insert("src/b.rs".to_string(), parse_blame(&blame_b));
    blames.insert("src/c.rs".to_string(), parse_blame(&blame_c));
    let got = todo_findings(&hits, &blames, "me@example.com", NOW);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].place(), "src/a.rs:10");
    assert_eq!(got[0].kind, FindingKind::Todo);
    assert_eq!(
        got[0].what,
        "TODO: drop the old parser (yours, 60 days old)"
    );
    assert!(todo_findings(&hits, &blames, "", NOW).is_empty());
}

#[test]
fn a_finding_keeps_its_identity_when_its_line_moves() {
    let a = parse_vulture("app/util.py:12: unused function 'parse_old' (60% confidence)");
    let b = parse_vulture("app/util.py:40: unused function 'parse_old' (60% confidence)");
    assert_eq!(a[0].id, b[0].id);
    assert_ne!(a[0].place(), b[0].place());
    let other = parse_vulture("app/other.py:12: unused function 'parse_old' (60% confidence)");
    assert_ne!(a[0].id, other[0].id);
    assert_eq!(a[0].id.len(), 8);
}

#[test]
fn kept_findings_are_not_judged_again() {
    let keep = finding("tsc", "src/a.ts", 3, "legacyExport");
    let fresh = finding("tsc", "src/a.ts", 9, "oldHelper");
    let in_card = finding("tsc", "src/b.ts", 2, "carded");
    let mut kept = BTreeMap::new();
    assert!(remember_kept(
        &mut kept,
        std::slice::from_ref(&keep.id),
        NOW - DAY_MS
    ));
    let cards: BTreeSet<String> = [in_card.id.clone()].into();
    let mut duty = stored(opens(NOW, NOW).unwrap());
    let told = collected(
        &mut duty,
        Collected {
            findings: vec![keep.clone(), fresh.clone(), in_card, fresh.clone()],
            ..Collected::default()
        },
        &kept,
        &cards,
        NOW,
    );
    assert!(!told, "nothing is said before the judge");
    let detail = TidyDetail::of(&duty);
    let ids: Vec<&str> = detail.findings.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(ids, [fresh.id.as_str()]);
    assert!(wants_step(&duty, NOW));

    // Kept is remembered 180 days, at most 300.
    let mut many: BTreeMap<String, u64> = (0..310).map(|i| (format!("k{i:03}"), NOW - i)).collect();
    assert!(remember_kept(&mut many, &[], NOW));
    assert_eq!(many.len(), KEPT_MAX);
    assert!(many.contains_key("k000") && !many.contains_key("k309"));
    let mut old: BTreeMap<String, u64> = [("x".to_string(), NOW - 181 * DAY_MS)].into();
    assert!(remember_kept(&mut old, &[], NOW));
    assert!(old.is_empty());

    // Nothing to judge and nothing to delete: done, with its line.
    let mut empty = stored(opens(NOW, NOW).unwrap());
    let told = collected(
        &mut empty,
        Collected {
            findings: vec![keep],
            checked: vec!["git".into()],
            ..Collected::default()
        },
        &kept,
        &BTreeSet::new(),
        NOW,
    );
    assert!(told);
    assert_eq!(empty.state, DutyState::Done);
    assert_eq!(
        empty.result.as_deref(),
        Some("Tidy pass: nothing to clean up in the code. Checked git.")
    );
}

#[test]
fn the_judge_must_answer_every_finding_once() {
    let a = finding("tsc", "src/a.ts", 3, "a");
    let b = finding("tsc", "src/a.ts", 9, "b");
    let mut duty = collected_pass(vec![a.clone(), b.clone()], Vec::new());
    let material = material_for(&duty);
    assert_eq!(material.ids, [a.id.clone(), b.id.clone()]);
    // Skipped one.
    duty.runs = 1;
    let skipped = json!({ "verdicts": [{ "id": a.id, "verdict": "remove", "reason": null }],
                          "proposals": [] });
    let err = apply_answer(&mut duty, &skipped, &material, NOW).unwrap_err();
    assert_eq!(err, "the judge skipped findings");
    // Repeated one.
    let twice = json!({ "verdicts": [
        { "id": a.id, "verdict": "remove", "reason": null },
        { "id": a.id, "verdict": "keep", "reason": "x" }], "proposals": [] });
    assert!(apply_answer(&mut duty, &twice, &material, NOW).is_err());
    // One it was not shown.
    let unknown = json!({ "verdicts": [
        { "id": a.id, "verdict": "remove", "reason": null },
        { "id": "zzzzzzzz", "verdict": "remove", "reason": null }], "proposals": [] });
    assert!(apply_answer(&mut duty, &unknown, &material, NOW).is_err());
    assert!(
        work::still_asking(&duty),
        "a refused answer leaves the pass asking"
    );
    // On its last run the pass is blocked instead.
    duty.runs = 2;
    let told = apply_answer(&mut duty, &skipped, &material, NOW).unwrap();
    assert_eq!(duty.state, DutyState::Blocked);
    assert_eq!(duty.next_actor, Actor::Developer);
    assert_eq!(
        told[0].text,
        "Tidy pass: the judge skipped findings; waiting for you."
    );
}

#[test]
fn proposals_may_only_cover_findings_judged_remove() {
    let a = finding("cargo machete", "Cargo.toml", 0, "serde_yaml");
    let b = finding("tsc", "src/a.ts", 9, "oldHelper");
    let c = finding("tsc", "src/a.ts", 12, "publicApi");
    let mut duty = collected_pass(
        vec![a.clone(), b.clone(), c.clone()],
        vec![MergedBranch {
            name: "feat/done".into(),
            tip: "bbbb".into(),
            pr: None,
        }],
    );
    let material = material_for(&duty);
    let verdicts = json!([
        { "id": a.id, "verdict": "remove", "reason": null },
        { "id": b.id, "verdict": "remove", "reason": null },
        { "id": c.id, "verdict": "keep", "reason": "Exported for plugins." },
    ]);
    let bad = json!({ "verdicts": verdicts, "proposals": [
        { "title": "Remove unused code", "findings": [b.id, c.id] }] });
    let err = apply_answer(&mut duty, &bad, &material, NOW).unwrap_err();
    assert!(err.contains("not judged `remove`"), "{err}");
    let good = json!({ "verdicts": verdicts, "proposals": [
        { "title": "Remove unused serde_yaml", "findings": [a.id] },
        { "title": "Delete the dead helper", "findings": [b.id] }] });
    let told = apply_answer(&mut duty, &good, &material, NOW).unwrap();
    assert_eq!(duty.state, DutyState::Waiting);
    assert_eq!(duty.next_actor, Actor::Developer);
    assert_eq!(duty.origin, Origin::ModelFromProject);
    assert_eq!(
        told[0].text,
        "Tidy pass: 2 cleanups ready: Remove unused serde_yaml; Delete the dead helper. \
         1 merged branch can go. Checked cargo machete, git; not checked: Python (no vulture)."
    );
    assert_eq!(kept_ids(&duty), std::slice::from_ref(&c.id));
    assert_eq!(
        duty.actions(),
        [
            ACTION_CLEANUP,
            ACTION_DELETE_BRANCHES,
            ACTION_SHOW_FINDINGS,
            ACTION_DROP
        ]
    );
    // The card for the second proposal lists only its finding.
    let card = cleanup_card(&duty, 1).unwrap();
    assert_eq!(card.title, "Delete the dead helper");
    assert_eq!(card.evidence, ["src/a.ts:9"]);
    assert_eq!(card.sources, [card_source(&b.id)]);
    assert_eq!(
        card.prompt,
        "Clean up in this project, and only what is listed:\n\
         - src/a.ts:9 — `oldHelper` is unused (tsc)\n\
         Remove each listed item. If one turns out to be used after all, leave it and say so in \
         the pull request. Run the project's checks before you commit."
    );
    assert!(cleanup_card(&duty, 2).is_none());
    assert!(findings_text(&duty).contains("branch feat/done (merged)"));
}

#[test]
fn the_judge_is_tool_less_and_sees_no_branch_or_worktree() {
    let a = finding("tsc", "src/a.ts", 3, "a");
    let mut duty = collected_pass(
        vec![a.clone()],
        vec![MergedBranch {
            name: "feat/secret-branch".into(),
            tip: "bbbb".into(),
            pr: None,
        }],
    );
    let mut detail = TidyDetail::of(&duty);
    detail.worktrees.push(OldWorktree {
        path: "/p/.raum/old-worktree".into(),
        branch: None,
    });
    detail.write(&mut duty);
    let material = material_for(&duty);
    let job = work::job(
        &duty,
        &work::this_run(None),
        &Material::Tidy(Box::new(material.clone())),
        NOW,
    )
    .unwrap();
    assert!(job.tool_less);
    assert!(
        job.prompt
            .starts_with("# This run\nThe developer asked for this.\n")
    );
    assert!(
        job.prompt
            .contains(&format!("[{}] `a` is unused — src/a.ts:3 (tsc)", a.id))
    );
    assert!(!job.prompt.contains("secret-branch"));
    assert!(!job.prompt.contains("old-worktree"));
    // Shown no findings, the step cannot run.
    assert!(work::job(&duty, "", &Material::None, NOW).is_none());

    // Findings past the text budget are left for the next pass.
    let big = "x".repeat(MAX_FINDINGS_CHARS / 2);
    let mut excerpts = BTreeMap::new();
    let many: Vec<Finding> = (0..5)
        .map(|i| finding("tsc", "src/a.ts", i + 1, &format!("s{i}")))
        .collect();
    for f in &many {
        excerpts.insert(f.id.clone(), big.clone());
    }
    let detail = TidyDetail {
        findings: many,
        ..TidyDetail::default()
    };
    assert_eq!(listed(&detail, &excerpts).len(), 1);
}

#[test]
fn excerpts_are_numbered_redacted_and_found_by_name() {
    let text = "[dependencies]\nserde = \"1\"\nserde_yaml = \"0.9\"\nkey = \"ghp_abcdefghijklmnopqrstuvwxyz0123456789\"\n";
    let e = excerpt(text, 0, "serde_yaml").unwrap();
    assert!(e.contains("    3  serde_yaml = \"0.9\""), "{e}");
    assert!(
        !e.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
        "{e}"
    );
    assert!(excerpt(text, 0, "missing").is_none());
    assert!(excerpt(text, 99, "x").is_none());
    assert!(
        excerpt(text, 1, "x")
            .unwrap()
            .starts_with("    1  [dependencies]")
    );
}
