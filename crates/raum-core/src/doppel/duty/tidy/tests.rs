use std::path::Path;

use serde_json::json;

use super::*;
use crate::doppel::duty::work::{self, Material, wants_step};
use crate::doppel::harness::HARNESSES;
use crate::doppel::headless::{HeadlessMode, headless_spec};
use crate::doppel::secrets::SECRET_PATH_GLOBS;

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
        detail: new.detail,
        created_at_ms: NOW,
        ..Duty::default()
    }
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
    let got = todo_lines(&hits, &blames, "me@example.com", NOW);
    assert_eq!(
        got,
        ["src/a.rs:10: TODO: drop the old parser (yours, 60 days old)"]
    );
    assert!(todo_lines(&hits, &blames, "", NOW).is_empty());
}

const MACHETE: &str = "Analyzing dependencies of crates in this directory...\n\
    cargo-machete found the following unused dependencies in this directory:\n\
    raum-core -- ./crates/raum-core/Cargo.toml:\n\tserde_yaml\n";

/// A pass that collected `flagged` and one merged branch.
fn collected_pass(flagged: Vec<Flagged>) -> Duty {
    let mut duty = stored(opens(NOW, NOW).unwrap());
    let told = collected(
        &mut duty,
        Collected {
            flagged,
            branches: vec![MergedBranch {
                name: "feat/someone-elses-branch".into(),
                tip: "bbbb".into(),
                pr: Some(7),
            }],
            worktrees: vec![OldWorktree {
                path: "/p/.raum/old-worktree".into(),
                branch: None,
            }],
            checked: vec!["cargo machete".into(), "git".into()],
            not_checked: vec!["Python (no vulture)".into()],
        },
        NOW,
    );
    assert!(!told, "nothing is said before the closer look");
    duty
}

fn machete() -> Flagged {
    Flagged::new("cargo-machete --skip-target-dir", MACHETE).unwrap()
}

/// What the runner does with an answer: code counts the lines of every
/// file it names that is in the project (`files`), before it is taken.
fn confirmed(answer: &Value, files: &[&str]) -> TidyMaterial {
    let mut material = Material::Tidy(Box::default());
    for path in material.paths_to_confirm(answer) {
        let lines = files.contains(&path.as_str()).then_some(10);
        material.confirm(&path, lines);
    }
    let Material::Tidy(m) = material else {
        unreachable!()
    };
    *m
}

#[test]
fn flagged_output_is_kept_as_said_redacted_and_clipped() {
    let f = Flagged::new(
        "vulture . --min-confidence 80",
        "\n\napp/x.py:3: unused import 'os' (90% confidence)\n\
         app/y.py:1: unused variable 'token' ghp_abcdefghijklmnopqrstuvwxyz0123456789\n\n",
    )
    .unwrap();
    assert!(
        f.text.starts_with("app/x.py:3: unused import 'os'"),
        "{}",
        f.text
    );
    assert!(!f.text.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"));
    assert!(!f.text.ends_with('\n'));
    // Nothing said: nothing flagged.
    assert!(Flagged::new("tsc", " \n\n").is_none());
    // A long output is cut at whole lines, and says how much is left.
    let long: Vec<String> = (0..2_000)
        .map(|i| format!("src/a.ts({i},1): unused"))
        .collect();
    let f = Flagged::new("tsc", &long.join("\n")).unwrap();
    assert!(f.text.len() <= MAX_OUTPUT_CHARS + 40);
    assert!(
        f.text.ends_with(" more lines"),
        "{}",
        &f.text[f.text.len() - 40..]
    );
    // Of many tools, the pass keeps what fits.
    let mut duty = stored(opens(NOW, NOW).unwrap());
    let many: Vec<Flagged> = (0..10)
        .map(|i| Flagged::new(&format!("tool {i}"), &long.join("\n")).unwrap())
        .collect();
    collected(
        &mut duty,
        Collected {
            flagged: many,
            ..Collected::default()
        },
        NOW,
    );
    let kept = TidyDetail::of(&duty).flagged;
    assert!(!kept.is_empty() && kept.len() < 10);
    assert!(
        kept.iter()
            .map(|f| f.source.len() + f.text.len())
            .sum::<usize>()
            <= MAX_FLAGGED_CHARS
    );
}

#[test]
fn a_pass_with_nothing_flagged_is_settled_at_once() {
    let mut empty = stored(opens(NOW, NOW).unwrap());
    let told = collected(
        &mut empty,
        Collected {
            checked: vec!["git".into()],
            ..Collected::default()
        },
        NOW,
    );
    assert!(told);
    assert_eq!(empty.state, DutyState::Done);
    assert_eq!(
        empty.result.as_deref(),
        Some("Tidy pass: nothing to clean up in the code. Checked git.")
    );
    // Something flagged: the pass asks for its step.
    let duty = collected_pass(vec![machete()]);
    assert!(wants_step(&duty, NOW));
}

/// R2 F3: one read-only run in the project. It reads the project with the
/// harness's reading tools, so it can look up how each thing is used; the
/// harness enforces read-only and the credential-file denies, as for a
/// look. Branch and worktree names stay out of it: a local branch can
/// carry a name someone outside chose.
#[test]
fn the_run_reads_the_project_and_has_no_write_tool_on_any_harness() {
    let duty = collected_pass(vec![machete()]);
    let job = work::job(
        &duty,
        &work::this_run(None),
        &Material::Tidy(Box::default()),
        NOW,
    )
    .unwrap();
    assert!(!job.tool_less);
    assert!(matches!(job.mode(), HeadlessMode::Triage { .. }));
    assert!(
        job.prompt
            .starts_with("# This run\nThe developer asked for this.\n")
    );
    assert!(job.prompt.contains(
        "These are things the project's own tools and git flagged as left over. Check how each \
         is used before you call it removable. Propose at most three small cleanups a coding \
         agent could do in one pull request each, with the files. Nothing worth cleaning is a \
         complete answer."
    ));
    assert!(job.prompt.contains(
        "## cargo-machete --skip-target-dir\nAnalyzing dependencies of crates in this \
         directory...\n"
    ));
    assert!(job.prompt.contains("\tserde_yaml"));
    assert!(!job.prompt.contains("someone-elses-branch"));
    assert!(!job.prompt.contains("old-worktree"));
    // Without its material the step does not run.
    assert!(work::job(&duty, "", &Material::None, NOW).is_none());

    // Every tool a harness has that writes, runs a shell or edits.
    const WRITES: &[&str] = &[
        "Edit",
        "Write",
        "NotebookEdit",
        "Bash",
        "acceptEdits",
        "bypassPermissions",
        "workspace-write",
        "danger-full-access",
        "\"edit\":\"allow\"",
        "\"write\":\"allow\"",
        "\"bash\":\"allow\"",
        "\"patch\":\"allow\"",
        "\"edit\":{\"*\":\"allow\"",
        "\"write\":{\"*\":\"allow\"",
        "\"bash\":{\"*\":\"allow\"",
    ];
    for h in HARNESSES {
        let caps = h.capabilities();
        let spec = headless_spec(
            h.kind(),
            job.mode(),
            None,
            work::DUTY_SYSTEM_PROMPT,
            &job.prompt,
            Path::new("/repo"),
            Path::new("/state/doppel/p/runs/1"),
        )
        .unwrap();
        assert_eq!(spec.cwd, Path::new("/repo"), "{:?}", h.kind());
        assert_eq!(spec.reads_repo, caps.reads_repo, "{:?}", h.kind());
        // The command as given, without the prompts it carries.
        let granted: String = spec
            .args
            .iter()
            .chain(spec.env.iter().map(|(_, v)| v))
            .filter(|a| !a.contains(&job.prompt) && !a.contains(work::DUTY_SYSTEM_PROMPT))
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" ")
            .replace(' ', "");
        for writer in WRITES {
            assert!(
                !granted.contains(&writer.replace(' ', "")),
                "{:?} grants {writer}: {granted}",
                h.kind()
            );
        }
        if caps.denies_secret_paths {
            for glob in SECRET_PATH_GLOBS {
                let file = glob.trim_start_matches("**/").trim_end_matches("/**");
                assert!(
                    granted.contains(file),
                    "{:?}: nothing denies {glob}",
                    h.kind()
                );
            }
        }
    }
}

#[test]
fn at_most_three_cleanups_are_taken() {
    let mut duty = collected_pass(vec![machete()]);
    let five: Vec<Value> = (0..5)
        .map(|i| json!({ "title": format!("Cleanup {i}"), "what": "x", "files": [format!("src/{i}.rs")] }))
        .collect();
    let answer = json!({ "proposals": five });
    let all = ["src/0.rs", "src/1.rs", "src/2.rs", "src/3.rs", "src/4.rs"];
    let material = confirmed(&answer, &all);
    // Only the first three are looked at, so only their files are read.
    assert_eq!(
        material.files.keys().collect::<Vec<_>>(),
        ["src/0.rs", "src/1.rs", "src/2.rs"]
    );
    apply_answer(&mut duty, &answer, &material, NOW).unwrap();
    let titles: Vec<String> = TidyDetail::of(&duty)
        .proposals
        .into_iter()
        .map(|p| p.title)
        .collect();
    assert_eq!(titles, ["Cleanup 0", "Cleanup 1", "Cleanup 2"]);
}

#[test]
fn a_named_file_that_does_not_exist_drops_the_cleanup() {
    let mut duty = collected_pass(vec![machete()]);
    let answer = json!({ "proposals": [
        { "title": "Remove unused serde_yaml", "what": "Drop it from the manifest.",
          "files": ["./crates/raum-core/Cargo.toml"] },
        { "title": "Delete the old parser", "what": "Unused since the rewrite.",
          "files": ["src/old_parser.rs:12", "src/gone.rs"] },
        { "title": "Read the secrets", "what": "x", "files": [".env"] },
    ]});
    let material = confirmed(
        &answer,
        &["crates/raum-core/Cargo.toml", "src/old_parser.rs"],
    );
    let told = apply_answer(&mut duty, &answer, &material, NOW).unwrap();
    let detail = TidyDetail::of(&duty);
    assert_eq!(
        detail.proposals,
        [Proposal {
            title: "Remove unused serde_yaml".into(),
            what: "Drop it from the manifest.".into(),
            files: vec!["crates/raum-core/Cargo.toml".into()],
        }]
    );
    assert_eq!(duty.state, DutyState::Waiting);
    assert_eq!(duty.next_actor, Actor::Developer);
    assert_eq!(duty.origin, Origin::ModelFromProject);
    assert_eq!(
        told[0].text,
        "Tidy pass: 1 cleanup ready: Remove unused serde_yaml. 1 merged branch and 1 old \
         worktree can go. Checked cargo machete, git; not checked: Python (no vulture)."
    );
    assert_eq!(
        duty.evidence.last().unwrap().text,
        "Proposed 1 cleanup. Left out 2 others: no title, or a file it names is not in the \
         project."
    );
    // Code reads only project files: nothing outside it, no credential file.
    let named = named_paths(&json!({ "proposals": [
        { "files": ["../other/x.rs", "/etc/hosts", ".env", "keys/id_ed25519", "`src/a.rs:3`"] },
    ]}));
    assert_eq!(named, ["src/a.rs"]);
    // No list of cleanups: a failed try. An empty one: nothing to clean.
    let mut again = collected_pass(vec![machete()]);
    assert!(apply_answer(&mut again, &json!({}), &TidyMaterial::default(), NOW).is_err());
    assert!(work::still_asking(&again));
    let nothing = json!({ "proposals": [] });
    apply_answer(&mut again, &nothing, &TidyMaterial::default(), NOW).unwrap();
    assert_eq!(
        again.result.as_deref(),
        Some(
            "Tidy pass: nothing to clean up in the code. 1 merged branch and 1 old worktree can \
             go. Checked cargo machete, git; not checked: Python (no vulture)."
        )
    );
}

#[test]
fn a_cleanup_becomes_a_card_only_on_a_click() {
    let mut duty = collected_pass(vec![machete()]);
    let answer = json!({ "proposals": [
        { "title": "Remove unused serde_yaml.", "what": "Nothing imports it.",
          "files": ["crates/raum-core/Cargo.toml", "Cargo.lock"] },
    ]});
    let material = confirmed(&answer, &["crates/raum-core/Cargo.toml", "Cargo.lock"]);
    apply_answer(&mut duty, &answer, &material, NOW).unwrap();
    assert_eq!(
        duty.actions(),
        [
            ACTION_CLEANUP,
            ACTION_DELETE_BRANCHES,
            ACTION_SHOW_FINDINGS,
            ACTION_DROP
        ]
    );
    let ledger = crate::doppel::model::Ledger::default();
    let cleanup = |duty: &Duty, cleanup: usize| {
        let input = work::CardInput {
            ledger: &ledger,
            default_branch: "",
            cleanup,
        };
        work::card_from(duty, &input)
    };
    let card = cleanup(&duty, 0).unwrap();
    assert_eq!(card.watch, "tidy");
    assert!(!card.per_duty, "a pass has one card per cleanup");
    assert_eq!(card.title, "Remove unused serde_yaml.");
    assert_eq!(card.evidence, ["crates/raum-core/Cargo.toml", "Cargo.lock"]);
    assert_eq!(
        card.sources,
        [card_source(&[
            "Cargo.lock".to_string(),
            "crates/raum-core/Cargo.toml".to_string()
        ])]
    );
    assert_eq!(
        card.prompt,
        "Clean up in this project, and only this: Remove unused serde_yaml.\n\
         Nothing imports it.\nFiles:\n- crates/raum-core/Cargo.toml\n- Cargo.lock\n\
         If something turns out to be used after all, leave it and say so in the pull request. \
         Run the project's checks before you commit."
    );
    assert_eq!(cleanup(&duty, 1), Err("That cleanup is no longer offered."));
    let shown = findings_text(&duty);
    assert!(shown.starts_with(
        "cleanup: Remove unused serde_yaml. (crates/raum-core/Cargo.toml, Cargo.lock)\n\
         cargo-machete --skip-target-dir:\n  Analyzing dependencies"
    ));
    assert!(shown.contains("branch feat/someone-elses-branch (merged with #7)"));
    assert!(shown.ends_with("worktree /p/.raum/old-worktree"));
    // An older pass's cleanup named findings, not files: no card.
    let mut old = duty.clone();
    old.detail = json!({ "proposals": [{ "title": "Old", "findings": ["ab12cd34"] }] });
    assert!(cleanup(&old, 0).is_err());
}
