use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::doppel::hydrate::{
    HydrationScope, HydrationState, ProjectState, StageSet, StudyInput, build_study_prompt,
    study_due,
};
use crate::doppel::knowledge::KnownFact;
use crate::doppel::understanding::Entry;

const NOW: u64 = 1_796_385_600_000; // 4 Dec 2026, 12:00 UTC
const DAY: u64 = 24 * 60 * 60 * 1000;
const MODEL: Origin = Origin::ModelFromProject;

fn lines(list: &[(u32, &str)]) -> BTreeMap<u32, String> {
    list.iter().map(|(n, l)| (*n, (*l).to_string())).collect()
}

/// What a pass was shown: three files and one chat.
fn shown() -> Shown {
    let mut s = Shown::default();
    s.files.insert(
        "Cargo.toml".into(),
        lines(&[
            (1, "[package]"),
            (2, "name = \"shop\""),
            (3, "edition = \"2024\""),
        ]),
    );
    s.files.insert(
        "fly.toml".into(),
        lines(&[(1, "app = \"shop-web\""), (2, "primary_region = \"fra\"")]),
    );
    s.files.insert(
        "infra/main.bicep".into(),
        lines(&[
            (3, "resource web 'Microsoft.Web/sites@2022-03-01' = {"),
            (4, "  name: 'shop-web'"),
            (5, "  resourceGroup: 'rg-shop'"),
        ]),
    );
    for (path, blob) in [
        ("Cargo.toml", "b-cargo"),
        ("fly.toml", "b-fly"),
        ("infra/main.bicep", "b-bicep"),
    ] {
        s.blobs.insert(path.into(), blob.into());
    }
    s.chats.insert(1, ("Claude Code".into(), NOW - DAY));
    s
}

fn op(name: &str, kind: &str, note: &str, evidence: &[&str]) -> DoppelOp {
    DoppelOp {
        op: name.into(),
        kind: Some(kind.into()),
        note: Some(note.into()),
        evidence: Some(evidence.iter().map(|e| (*e).to_string()).collect()),
        ..DoppelOp::default()
    }
}

fn ops(list: Vec<DoppelOp>) -> DoppelOps {
    DoppelOps {
        ops: list,
        ..DoppelOps::default()
    }
}

fn files() -> PassScope<'static> {
    PassScope {
        phase: HydrationPhase::Files,
        stages: &LifeStage::ALL,
        follow_up: false,
    }
}

fn chats() -> PassScope<'static> {
    PassScope {
        phase: HydrationPhase::Chats,
        ..files()
    }
}

fn refusals(r: &StudyReport) -> Vec<(&str, Refusal)> {
    r.refused.iter().map(|(k, e)| (k.as_str(), *e)).collect()
}

const RUST: &str = r#"Cargo.toml:2 "name = "shop"""#;

#[test]
fn study_ops_are_entry_absent_unknown_forget_and_know_on_chats_only() {
    let list = || {
        vec![
            op("entry", "stack.languages", "Written in Rust", &[RUST]),
            op(
                "absent",
                "release.process",
                "A service, never released",
                &[r#"Cargo.toml:1 "[package]""#],
            ),
            op("entry", "deploy.targets", "Runs on Fly.io", &["chat 1"]),
            op(
                "unknown",
                "observe.monitoring",
                "Which error tracker it reports to",
                &[],
            ),
            op("know", "history", "Fixed the cart on 3 Dec", &[]),
            op("know", "deploy", "Runs on Fly", &[]),
            op("probe", "", "is it up", &[]),
            op("add", "", "a card", &[]),
        ]
    };
    // The files pass: any question a cite backs, and what it could not
    // find; no facts, no probe, no card.
    let mut l = Ledger::default();
    let r = apply_study_ops(&mut l, &ops(list()), &shown(), files(), MODEL, NOW);
    assert_eq!(r.entries.len(), 3);
    assert_eq!(r.unknown, ["observe.monitoring"]);
    assert_eq!(
        refusals(&r),
        [
            ("know", Refusal::NotHere),
            ("know", Refusal::NotHere),
            ("probe", Refusal::NotHere),
            ("add", Refusal::NotHere),
        ]
    );
    assert!(l.knowledge.facts.is_empty() && l.items.is_empty());
    assert!(
        l.understanding
            .entries
            .iter()
            .any(|e| e.absent && e.kind() == "release.process")
    );
    let unknown = &l.understanding.unknown[0];
    assert_eq!(
        (unknown.stage, unknown.slot.as_str(), unknown.text.as_str()),
        (
            LifeStage::Observe,
            "monitoring",
            "Which error tracker it reports to"
        )
    );

    // The chats pass: any question, and recent work as facts; never what
    // the files lack.
    let mut l = Ledger::default();
    let r = apply_study_ops(&mut l, &ops(list()), &shown(), chats(), MODEL, NOW);
    assert_eq!(r.entries.len(), 3);
    assert_eq!(r.facts.knowledge, 1);
    assert_eq!(l.knowledge.facts[0].topic, "history");
    assert_eq!(refusals(&r)[0], ("observe.monitoring", Refusal::NotHere));
    assert!(l.understanding.unknown.is_empty());
    let chat_only = l
        .understanding
        .entries
        .iter()
        .find(|e| e.kind() == "deploy.targets")
        .unwrap();
    assert!(!chat_only.confirmed(), "only a chat says so");

    // `forget` takes an entry out, or a fact as before.
    let entry = r.entries[0].clone();
    let fact = l.knowledge.facts[0].id.clone();
    let forget = |id: &str| DoppelOp {
        op: "forget".into(),
        id: Some(id.into()),
        ..DoppelOp::default()
    };
    let r = apply_study_ops(
        &mut l,
        &ops(vec![forget(&entry), forget(&fact), forget("u000000")]),
        &shown(),
        chats(),
        MODEL,
        NOW,
    );
    assert_eq!(r.forgotten, std::slice::from_ref(&entry));
    assert!(l.knowledge.facts.is_empty());
    assert_eq!(refusals(&r), [("forget", Refusal::NotFound)]);
    assert!(!l.understanding.entries.iter().any(|e| e.id == entry));
}

#[test]
fn an_unknown_lasts_until_a_files_pass_answers_it() {
    let mut l = Ledger::default();
    let unknown = op(
        "unknown",
        "deploy.targets",
        "fly.toml names an app, but not which region",
        &[r#"fly.toml:1 "app = "shop-web"""#],
    );
    apply_study_ops(&mut l, &ops(vec![unknown]), &shown(), files(), MODEL, NOW);
    let u = &l.understanding.unknown[0];
    assert_eq!(u.cites.len(), 1, "its cite checked out");
    let gap = l
        .understanding
        .gaps()
        .into_iter()
        .find(|g| g.stage == LifeStage::Deploy)
        .unwrap();
    assert_eq!(
        (gap.key.as_str(), gap.line.as_str()),
        (
            "deploy.targets",
            "I could not find where it runs. fly.toml names an app, but not which region."
        )
    );
    // A pass over other stages may not say a deploy question is unknown.
    let observe = PassScope {
        stages: &[LifeStage::Observe],
        ..files()
    };
    let r = apply_study_ops(
        &mut l,
        &ops(vec![op("unknown", "deploy.targets", "no idea", &[])]),
        &shown(),
        observe,
        MODEL,
        NOW,
    );
    assert_eq!(refusals(&r), [("deploy.targets", Refusal::NotHere)]);
    // A chat that answers it does not take it back; a file does.
    let fly = op("entry", "deploy.targets", "Runs on Fly.io", &["chat 1"]);
    apply_study_ops(&mut l, &ops(vec![fly]), &shown(), chats(), MODEL, NOW);
    assert_eq!(l.understanding.unknown.len(), 1);
    let fly = op(
        "entry",
        "deploy.targets",
        "Runs on Fly.io",
        &[r#"fly.toml:1 "app = "shop-web"""#],
    );
    apply_study_ops(&mut l, &ops(vec![fly]), &shown(), files(), MODEL, NOW);
    assert!(l.understanding.unknown.is_empty());
    assert!(
        l.understanding
            .gaps()
            .iter()
            .all(|g| g.stage != LifeStage::Deploy)
    );
}

#[test]
fn a_look_or_chat_cannot_write_the_model() {
    let mut l = Ledger::default();
    let limits = LedgerLimits::default();
    let r = l.apply_ops(
        &ops(vec![
            op("entry", "stack.languages", "Written in Rust", &[RUST]),
            op("absent", "release.process", "Never released", &[RUST]),
            op("unknown", "deploy.targets", "Where it runs", &[]),
        ]),
        limits,
        NOW,
    );
    assert!(r.outcomes.iter().all(|o| o.result == Err(Refusal::NotHere)));
    assert!(l.understanding.is_empty());
}

#[test]
fn an_entry_whose_quote_is_not_on_the_line_is_refused_with_its_reason() {
    let mut l = Ledger::default();
    let r = apply_study_ops(
        &mut l,
        &ops(vec![
            // Seven lines away.
            op(
                "entry",
                "stack.languages",
                "Rust",
                &[r#"Cargo.toml:9 "name = "shop"""#],
            ),
            // Not what the line says.
            op(
                "entry",
                "stack.languages",
                "Rust",
                &[r#"Cargo.toml:2 "name = "cart"""#],
            ),
            // A file the pass was not shown.
            op(
                "entry",
                "build.build",
                "cargo",
                &[r#"src/main.rs:1 "fn main()""#],
            ),
            // A chat the pass was not shown.
            op("entry", "build.test", "cargo test", &["chat 4"]),
            // No cite at all.
            op("entry", "build.run", "cargo run", &[]),
        ]),
        &shown(),
        files(),
        MODEL,
        NOW,
    );
    assert!(r.entries.is_empty());
    assert!(r.refused.iter().all(|(_, e)| *e == Refusal::NoEvidence));
    // Each is said, for the follow-up pass or the log.
    assert_eq!(r.reasons.len(), 5);
    assert_eq!(
        r.reasons[0],
        "`stack.languages` \"Rust\": no evidence checked out (Cargo.toml:9 \"name = \"shop\"\" \
         is not on a line you were shown). Copy a few words exactly from the line you cite."
    );
    assert!(r.reasons[4].contains("(none was given)"), "{:?}", r.reasons);
    assert!(l.understanding.is_empty());

    // Within three lines it counts, and the line moves to the quote.
    let r = apply_study_ops(
        &mut l,
        &ops(vec![op(
            "entry",
            "stack.languages",
            "Rust",
            &[r#"Cargo.toml:4 "name = "shop"""#],
        )]),
        &shown(),
        files(),
        MODEL,
        NOW,
    );
    assert_eq!(r.entries.len(), 1);
    assert_eq!(
        l.understanding.entries[0].cites,
        [Cite::File {
            path: "Cargo.toml".into(),
            line: 2,
            quote: "name = \"shop\"".into(),
            blob: "b-cargo".into(),
        }]
    );
}

#[test]
fn a_part_needs_its_name_on_a_cited_line_and_its_values_on_theirs() {
    let bicep = r#"infra/main.bicep:4 "name: 'shop-web'""#;
    let part = |title: &str, sources: &[&str], evidence: &[&str]| DoppelOp {
        title: Some(title.into()),
        sources: Some(sources.iter().map(|s| (*s).to_string()).collect()),
        ..op(
            "entry",
            "deploy.targets",
            "The web app runs on App Service",
            evidence,
        )
    };
    let mut l = Ledger::default();
    let r = apply_study_ops(
        &mut l,
        &ops(vec![
            part(
                "azure_web_app:shop-web",
                &[
                    "resource_group=rg-shop infra/main.bicep:5",
                    // Not on its line: dropped, the entry kept.
                    "resource_group=rg-other infra/main.bicep:5",
                    "region=westeurope infra/main.bicep:5",
                ],
                &[bicep],
            ),
            // A name no cited line holds.
            part("azure_web_app:shop-api", &[], &[bicep]),
            // A provider raum does not know.
            part("acme:shop-web", &[], &[bicep]),
        ]),
        &shown(),
        files(),
        MODEL,
        NOW,
    );
    assert_eq!(r.entries.len(), 1, "{r:?}");
    assert_eq!(
        refusals(&r),
        [
            ("deploy.targets", Refusal::NoEvidence),
            ("deploy.targets", Refusal::Invalid)
        ]
    );
    assert_eq!(
        r.reasons,
        [
            "`deploy.targets` `azure_web_app:shop-api`: the name shop-api is on none of the cited lines. Cite the line that spells it out.",
            "`deploy.targets` `acme:shop-web`: acme is not a provider on the list for this question; say it in the note and leave `title` null."
        ]
    );
    let entry = &l.understanding.entries[0];
    let p = entry.part.as_ref().unwrap();
    assert_eq!(
        (p.provider.as_str(), p.name.as_str()),
        ("azure_web_app", "shop-web")
    );
    assert_eq!(p.scope.len(), 1);
    assert_eq!(p.scope["resource_group"].value, "rg-shop");
    assert_eq!(
        p.scope["resource_group"].from,
        ScopeFrom::File {
            path: "infra/main.bicep".into(),
            line: 5
        }
    );
    assert!(entry.part_verified());

    // Only a chat names it: kept, but not verified.
    let mut l = Ledger::default();
    apply_study_ops(
        &mut l,
        &ops(vec![part("fly:shop-web", &[], &["chat 1"])]),
        &shown(),
        chats(),
        MODEL,
        NOW,
    );
    assert!(!l.understanding.entries[0].part_verified());
}

#[test]
fn a_files_pass_has_no_probe_op() {
    let mut l = Ledger::default();
    let probe = DoppelOp {
        op: "probe".into(),
        prompt: Some("fly status -a shop-web".into()),
        note: Some("is it up".into()),
        ..DoppelOp::default()
    };
    let r = apply_study_ops(&mut l, &ops(vec![probe]), &shown(), files(), MODEL, NOW);
    assert_eq!(refusals(&r), [("probe", Refusal::NotHere)]);
    assert!(l.knowledge.probes.is_empty());
}

/// Material for the product stage (a README) and the deploy stage (a fly
/// file); nothing for any other.
fn survey() -> Survey {
    let file = |path: &str| Material {
        path: path.into(),
        lines: vec![(1, "x".into())],
        whole: true,
    };
    Survey {
        material: BTreeMap::from([
            (LifeStage::Product, vec![file("README.md")]),
            (LifeStage::Deploy, vec![file("fly.toml")]),
        ]),
        digests: BTreeMap::from([
            (LifeStage::Product, "d-product".to_string()),
            (LifeStage::Deploy, "d-deploy".to_string()),
        ]),
        ..Survey::default()
    }
}

#[test]
fn the_follow_up_reads_only_what_the_caps_left_out_with_the_reasons() {
    let first = FilesPass::first(
        &survey(),
        &BTreeSet::from([LifeStage::Product, LifeStage::Deploy]),
    );
    let paths: Vec<&str> = first.material.iter().map(|m| m.path.as_str()).collect();
    assert_eq!(paths, ["README.md", "fly.toml"]);
    assert_eq!(first.stages, [LifeStage::Product, LifeStage::Deploy]);
    // Everything was shown: no follow-up.
    let all = BTreeSet::from(["README.md".to_string(), "fly.toml".to_string()]);
    assert_eq!(first.follow_up(&all, &[]), None);
    // The caps left fly.toml out: one follow-up for it, with what code
    // refused, and never a second.
    let readme = BTreeSet::from(["README.md".to_string()]);
    let reasons = vec!["`deploy.targets` \"Fly\": no evidence checked out".to_string()];
    let next = first.follow_up(&readme, &reasons).unwrap();
    assert!(next.follow_up);
    assert_eq!(next.material.len(), 1);
    assert_eq!(next.material[0].path, "fly.toml");
    assert_eq!(next.refused, reasons);
    assert_eq!(next.follow_up(&BTreeSet::new(), &[]), None);

    // Its prompt says what was refused, and asks only for what these files
    // add.
    let ledger = Ledger::default();
    let survey = survey();
    let input = StudyInput {
        project_name: "shop",
        ledger: &ledger,
        survey: &survey,
        variables: &[],
        chats: &[],
        state: &ProjectState::default(),
        ops: &[],
        now_ms: NOW,
    };
    let p = build_study_prompt(HydrationPhase::Files, &input, Some(&next)).unwrap();
    assert!(
        p.prompt.contains(
            "raum could not take these from the first reading. Write one again only if a file \
             below shows it:\n- `deploy.targets` \"Fly\": no evidence checked out\n"
        ),
        "{}",
        p.prompt
    );
    assert!(p.prompt.contains("the first reading had no room for"));
    assert!(p.shown.files.contains_key("fly.toml") && !p.shown.files.contains_key("README.md"));
}

fn entry_citing(path: &str, line: u32, quote: &str, blob: &str, origin: Origin) -> Entry {
    let mut model = Understanding::default();
    let id = model
        .add(
            EntryDraft {
                slot: parse_slot("deploy.targets").unwrap(),
                text: "Runs on Fly.io".into(),
                absent: false,
                cites: vec![Cite::File {
                    path: path.into(),
                    line,
                    quote: quote.into(),
                    blob: blob.into(),
                }],
                part: None,
            },
            origin,
            NOW - 30 * DAY,
        )
        .unwrap();
    model.entries.into_iter().find(|e| e.id == id).unwrap()
}

fn with_blobs(blobs: &[(&str, &str)]) -> Survey {
    Survey {
        blobs: blobs
            .iter()
            .map(|(p, b)| ((*p).to_string(), (*b).to_string()))
            .collect(),
        ..Survey::default()
    }
}

fn entry_saying(slot: &str, text: &str, cites: Vec<Cite>, origin: Origin) -> Entry {
    let mut model = Understanding::default();
    let id = model
        .add(
            EntryDraft {
                slot: parse_slot(slot).unwrap(),
                text: text.into(),
                absent: false,
                cites,
                part: None,
            },
            origin,
            NOW - 30 * DAY,
        )
        .unwrap();
    model.entries.into_iter().find(|e| e.id == id).unwrap()
}

#[test]
fn a_files_pass_checks_the_cites_into_changed_files_again() {
    let mut ledger = Ledger::default();
    let model = &mut ledger.understanding;
    // Its line moved by two: found again where it is now.
    let app = entry_citing("fly.toml", 1, "app = \"shop-web\"", "b1", MODEL);
    // Its line is gone from the file.
    let mut region = entry_citing("fly.toml", 2, "primary_region = \"ams\"", "b1", MODEL);
    region.id = "uregion".into();
    region.slot = "environments".into();
    // Its file is gone.
    let mut render = entry_citing("render.yaml", 3, "name: shop", "b9", MODEL);
    render.id = "urender".into();
    // Its file changed, but this pass was not shown it.
    let mut readme = entry_citing("README.md", 4, "deployed to Fly", "b1", MODEL);
    readme.id = "ureadme".into();
    // The developer's: never touched by code.
    let mut developers = entry_citing(
        "fly.toml",
        2,
        "primary_region = \"ams\"",
        "b1",
        Origin::DeveloperTyped,
    );
    developers.id = "udev001".into();
    developers.slot = "rollout".into();
    let app_id = app.id.clone();
    model.entries = vec![app, region, render, readme, developers];

    let mut seen = Shown::default();
    seen.files.insert(
        "fly.toml".into(),
        lines(&[
            (1, "# the web app"),
            (2, "kill_signal = \"SIGINT\""),
            (3, "app = \"shop-web\""),
            (4, "primary_region = \"fra\""),
        ]),
    );
    seen.blobs.insert("fly.toml".into(), "b2".into());
    let survey = with_blobs(&[("fly.toml", "b2"), ("README.md", "b2")]);
    let report = ledger.fold_study_pass(files(), &ops(vec![]), &seen, &survey, NOW);
    assert_eq!(report.dropped, ["uregion", "urender"]);
    assert!(report.changed());
    let model = &ledger.understanding;
    let ids: Vec<&str> = model.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, [app_id.as_str(), "ureadme", "udev001"]);
    assert_eq!(
        model.entries[0].cites,
        [Cite::File {
            path: "fly.toml".into(),
            line: 3,
            quote: "app = \"shop-web\"".into(),
            blob: "b2".into(),
        }]
    );
    assert!(matches!(&model.entries[1].cites[0], Cite::File { blob, .. } if blob == "b1"));
    assert!(matches!(&model.entries[2].cites[0], Cite::File { blob, .. } if blob == "b1"));

    // Written again by the pass, an entry stays with its new cite.
    let mut ledger = Ledger::default();
    let region = entry_saying(
        "deploy.environments",
        "One region, fra",
        vec![Cite::File {
            path: "fly.toml".into(),
            line: 2,
            quote: "primary_region = \"ams\"".into(),
            blob: "b1".into(),
        }],
        MODEL,
    );
    ledger.understanding.entries = vec![region];
    let again = op(
        "entry",
        "deploy.environments",
        "One region, fra",
        &[r#"fly.toml:4 "primary_region = "fra"""#],
    );
    let report = ledger.fold_study_pass(files(), &ops(vec![again]), &seen, &survey, NOW);
    assert!(report.dropped.is_empty());
    assert_eq!(ledger.understanding.entries.len(), 1);
    assert!(matches!(
        &ledger.understanding.entries[0].cites[..],
        [Cite::File { line: 4, blob, .. }] if blob == "b2"
    ));
}

#[test]
fn the_daily_check_compares_material_and_lets_old_chat_only_entries_go() {
    let chat = |days: u64| Cite::Chat {
        harness: "Codex".into(),
        at_ms: NOW - days * DAY,
    };
    let old = entry_saying(
        "observe.monitoring",
        "Errors go to Sentry",
        vec![chat(121)],
        MODEL,
    );
    let recent = entry_saying(
        "observe.alerts",
        "Alerts go to Slack",
        vec![chat(121), chat(30)],
        MODEL,
    );
    let filed = entry_saying(
        "deploy.targets",
        "Runs on Fly.io",
        vec![
            chat(200),
            Cite::File {
                path: "fly.toml".into(),
                line: 1,
                quote: "app = \"shop-web\"".into(),
                blob: "b1".into(),
            },
        ],
        MODEL,
    );
    let developers = entry_saying(
        "observe.logs",
        "Logs go to Axiom",
        vec![chat(400)],
        Origin::DeveloperTyped,
    );
    let gone = old.id.clone();
    let mut model = Understanding {
        entries: vec![old, recent, filed, developers],
        ..Understanding::default()
    };
    // Outside git there is no material to compare; old chats still go.
    let f = model.freshen(None, NOW);
    assert_eq!(f.expired, [gone]);
    assert!(f.restudy.is_empty());
    assert_eq!(model.entries.len(), 3);
    assert_eq!(model.fresh_at_ms, NOW);
}

fn digests(list: &[(LifeStage, &str)]) -> Survey {
    Survey {
        digests: list.iter().map(|(s, d)| (*s, (*d).to_string())).collect(),
        ..Survey::default()
    }
}

#[test]
fn a_new_workflow_restudies_only_its_stage() {
    let before = digests(&[(LifeStage::Workflow, "w1"), (LifeStage::Build, "b1")]);
    let mut model = Understanding::default();
    model.record_material(&before, &LifeStage::ALL);
    let after = digests(&[(LifeStage::Workflow, "w2"), (LifeStage::Build, "b1")]);
    let f = model.freshen(Some(&after), NOW);
    assert_eq!(f.restudy, BTreeSet::from([LifeStage::Workflow]));
    // A stage that had no material and has some now is new material too.
    let grown = digests(&[
        (LifeStage::Workflow, "w1"),
        (LifeStage::Build, "b1"),
        (LifeStage::Deploy, "d1"),
    ]);
    let f = model.freshen(Some(&grown), NOW);
    assert_eq!(f.restudy, BTreeSet::from([LifeStage::Deploy]));
}

#[test]
fn nothing_changed_runs_no_model() {
    let same = digests(&[(LifeStage::Workflow, "w1"), (LifeStage::Build, "b1")]);
    let mut ledger = Ledger::default();
    ledger.understanding.entries.push(entry_citing(
        "fly.toml",
        1,
        "app = \"shop-web\"",
        "b1",
        MODEL,
    ));
    ledger.understanding.record_material(&same, &LifeStage::ALL);
    let mut survey = same.clone();
    survey.blobs.insert("fly.toml".into(), "b1".into());
    let f = ledger.understanding.freshen(Some(&survey), NOW);
    assert_eq!(f, Freshen::default());
    ledger.understanding.restudy = f.restudy;
    ledger.knowledge.hydration.state = HydrationState::Done;
    ledger.knowledge.last_study_ms = NOW - 2 * DAY;
    ledger.understanding.round.studied_ms = NOW - 2 * DAY;
    assert_eq!(study_due(&ledger, NOW, false), None);

    // Something to study again: those stages, at most once a day.
    ledger.understanding.restudy = BTreeSet::from([LifeStage::Workflow]);
    assert!(matches!(
        study_due(&ledger, NOW, false),
        Some(HydrationScope::Changed(s)) if s.stages() == BTreeSet::from([LifeStage::Workflow])
    ));
    ledger.knowledge.last_study_ms = NOW - DAY / 2;
    assert_eq!(study_due(&ledger, NOW, false), None);
}

#[test]
fn legacy_model_facts_are_shown_then_retired_developer_facts_kept_as_entries() {
    let mut ledger = Ledger::default();
    for (id, topic, text, origin) in [
        ("f1", "deploy", "Deployed to Fly.io as shop-web", MODEL),
        (
            "f2",
            "stack",
            "We use Rust and Solid",
            Origin::DeveloperTyped,
        ),
        ("f3", "history", "Added a checkout page", MODEL),
        (
            "f4",
            "url",
            "Served at https://shop.example",
            Origin::Unknown,
        ),
    ] {
        ledger
            .knowledge
            .learn(id.into(), topic, text, origin, 1)
            .unwrap();
    }
    // Before the overview the passes see them, as not checked.
    let shown = crate::doppel::hydrate::render_model_for_study(&ledger, false);
    assert!(shown.contains("# Noted before (not checked)\n"), "{shown}");
    for text in [
        "(deploy) Deployed to Fly.io as shop-web",
        "(stack) We use Rust and Solid",
        "(url) Served at https://shop.example",
    ] {
        assert!(shown.contains(text), "{text}: {shown}");
    }
    assert!(!shown.contains("checkout"), "{shown}");

    assert_eq!(ledger.retire_model_topics(NOW), 3);
    let topics: Vec<&str> = ledger
        .knowledge
        .facts
        .iter()
        .map(|f| f.topic.as_str())
        .collect();
    assert_eq!(topics, ["history"]);
    let e = &ledger.understanding.entries[0];
    assert_eq!(ledger.understanding.entries.len(), 1);
    assert_eq!(
        (e.kind().as_str(), e.text.as_str(), e.origin),
        (
            "stack.languages",
            "We use Rust and Solid",
            Origin::DeveloperTyped
        )
    );
    assert_eq!(e.cites, [Cite::Message { seq: 0 }]);
    assert!(e.confirmed());
    // After the overview they are not shown as "noted before" any more.
    ledger.understanding.overview.shown_ms = NOW;
    ledger.knowledge.facts.push(KnownFact {
        topic: "deploy".into(),
        text: "left over".into(),
        ..KnownFact::default()
    });
    let shown = crate::doppel::hydrate::render_model_for_study(&ledger, false);
    assert!(!shown.contains("Noted before"), "{shown}");
}

#[test]
fn study_job_text_is_exact() {
    let ledger = Ledger::default();
    let survey = survey();
    let input = StudyInput {
        project_name: "shop",
        ledger: &ledger,
        survey: &survey,
        variables: &[],
        chats: &[],
        state: &ProjectState::default(),
        ops: &[],
        now_ms: NOW,
    };
    // Files of the deploy stage changed: its questions, its material.
    let pass = FilesPass::first(&survey, &BTreeSet::from([LifeStage::Deploy]));
    let p = build_study_prompt(HydrationPhase::Files, &input, Some(&pass)).unwrap();
    assert!(
        p.prompt
            .contains("Files of this project changed since you last read them."),
        "{}",
        p.prompt
    );
    let providers: Vec<&str> = super::super::PROVIDERS
        .iter()
        .filter(|p| super::super::stage_slots(LifeStage::Deploy).any(|s| s.part && p.fits(s)))
        .map(|p| p.key)
        .collect();
    assert!(providers.contains(&"fly") && !providers.contains(&"app_insights"));
    let job = format!(
        "\n# Your job\n\
Answer every question below from the material. For each one write an `entry` with where it is written, or `absent` with the reason it does not apply here (a library is not deployed), or `unknown` with what you would need to see. Any question may be answered from any file you were shown. If a file names a service (Sentry, Application Insights) and you cannot tell which one, say so in `unknown` and cite the line.\n\
Return `reply: null` and `ops` containing only `entry`, `absent`, `unknown` and `forget` operations.\n\
- `entry`: one thing the material above shows, for one question listed below. Needs:\n  \
- `kind`: the question, as `stage.question`;\n  \
- `note`: one plain sentence with the project's real names;\n  \
- `evidence`: where it is written, each as `path:line \"a few words copied exactly from that line\"`, or `chat N` for chat number N above. At least one. raum checks every quote against the file.\n  \
- for a question marked (part) only: `title` as `provider:name`, with a provider from the list below, and in `sources` each value the files spell out, as `key=value path:line`. Never guess a name or a value. A service that is not on the list goes in the note, with `title` null.\n\
- `absent`: the question does not apply here (a library is not deployed). Needs `kind`, `note` saying why, and `evidence` as above.\n\
- `unknown`: the material does not answer the question. Needs `kind` and `note` saying what you would need to see; `evidence` as above when a line points at it.\n\
- `forget`: an entry under \"What you have noted\" that the material above shows is wrong. Needs `id`.\n\
Questions:\n{}\
Providers: {}\n\
At most 40 entries. Record names of variables and secret stores, never their values. Set every field you do not use to null. Do not invent anything.\n",
        super::super::stage_slots(LifeStage::Deploy)
            .map(|s| {
                let part = if s.part { " (part)" } else { "" };
                format!("  - `{}`{part}: {}\n", s.kind(), s.asks)
            })
            .collect::<Vec<_>>()
            .concat(),
        providers.join(", ")
    );
    assert!(p.prompt.ends_with(&job), "{}", p.prompt);
    // What it showed is what it can be held to.
    assert_eq!(p.shown.files["fly.toml"][&1], "x");
    assert!(!p.shown.files.contains_key("README.md"));
}

#[test]
fn what_study_is_due() {
    let mut ledger = Ledger::default();
    // Not studied yet at all: in full.
    assert_eq!(study_due(&ledger, NOW, false), Some(HydrationScope::Full));
    assert_eq!(study_due(&ledger, NOW, true), None);
    // Done, but the files were never studied: in full, once.
    ledger.knowledge.hydration.state = HydrationState::Done;
    ledger.knowledge.last_study_ms = NOW - DAY;
    assert_eq!(study_due(&ledger, NOW, false), Some(HydrationScope::Full));

    // A study begins: the code entries go in, once.
    let mut s = survey();
    s.code_entries = vec![EntryDraft {
        slot: parse_slot("stack.languages").unwrap(),
        text: "Rust".into(),
        absent: false,
        cites: vec![Cite::File {
            path: "Cargo.toml".into(),
            line: 1,
            quote: "[package]".into(),
            blob: "b".into(),
        }],
        part: None,
    }];
    ledger.understanding.begin_study(&s, NOW);
    ledger.understanding.begin_study(&s, NOW);
    assert_eq!(ledger.understanding.entries.len(), 1, "added once");
    assert_eq!(
        ledger.understanding.entries[0].origin,
        Origin::ObservedByCode
    );

    // Studied: the weekly refresh of new chats, or the stages that changed.
    ledger.understanding.round.studied_ms = NOW - DAY;
    assert_eq!(study_due(&ledger, NOW, false), None);
    ledger.understanding.restudy.insert(LifeStage::Deploy);
    assert_eq!(
        study_due(&ledger, NOW, false),
        Some(HydrationScope::Changed(StageSet::of(&[LifeStage::Deploy])))
    );
    ledger.understanding.restudy.clear();
    ledger.knowledge.last_study_ms = NOW - 8 * DAY;
    let weekly = HydrationScope::Changed(StageSet::default());
    assert_eq!(study_due(&ledger, NOW, false), Some(weekly));
    assert_eq!(weekly.phases(), [HydrationPhase::Chats]);
    assert!(weekly.new_chats_only() && !HydrationScope::Full.new_chats_only());
    assert_eq!(
        HydrationScope::Full.phases(),
        [HydrationPhase::Files, HydrationPhase::Chats]
    );
}

#[test]
fn a_pass_folds_in_verified_entries_and_records_its_material() {
    let mut ledger = Ledger::default();
    let s = Survey {
        digests: BTreeMap::from([
            (LifeStage::Stack, "d-stack".to_string()),
            (LifeStage::Build, "d-build".to_string()),
        ]),
        ..Survey::default()
    };
    // What an earlier study could not find; the new one answers again.
    let test = parse_slot("build.test").unwrap();
    ledger
        .understanding
        .note_unknown(test, "no test command", vec![], 1)
        .unwrap();
    let report = ledger.fold_study_pass(
        files(),
        &ops(vec![
            op("entry", "stack.languages", "Written in Rust", &[RUST]),
            op(
                "entry",
                "build.build",
                "cargo build",
                &[r#"Cargo.toml:3 "cargo build""#],
            ),
        ]),
        &shown(),
        &s,
        NOW,
    );
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.reasons.len(), 1);
    assert_eq!(
        ledger.understanding.entries[0].origin,
        Origin::ModelFromProject
    );
    assert!(ledger.understanding.unknown.is_empty());
    assert_eq!(ledger.understanding.material["stack"], "d-stack");
    assert_eq!(ledger.understanding.material["release"], "");

    // The follow-up keeps what the first pass said it could not find.
    ledger
        .understanding
        .note_unknown(test, "no test command", vec![], 1)
        .unwrap();
    let follow_up = PassScope {
        follow_up: true,
        ..files()
    };
    ledger.fold_study_pass(follow_up, &ops(vec![]), &shown(), &s, NOW);
    assert_eq!(ledger.understanding.unknown.len(), 1);

    // A chats pass shows no files: it records no material.
    let mut ledger = Ledger::default();
    ledger.fold_study_pass(chats(), &ops(vec![]), &Shown::default(), &s, NOW);
    assert!(ledger.understanding.material.is_empty());
}

#[test]
fn the_developers_entries_are_shown_to_every_study_as_theirs() {
    let mut ledger = Ledger::default();
    let fly = ledger
        .understanding
        .add(
            EntryDraft {
                slot: parse_slot("deploy.targets").unwrap(),
                text: "Runs as shop-web".into(),
                absent: false,
                cites: vec![Cite::File {
                    path: "fly.toml".into(),
                    line: 1,
                    quote: "app = \"shop-web\"".into(),
                    blob: "b1".into(),
                }],
                part: Some(Part {
                    provider: "fly".into(),
                    name: "shop-web".into(),
                    ..Part::default()
                }),
            },
            MODEL,
            NOW,
        )
        .unwrap();
    ledger.understanding.called_wrong(&fly, 3, NOW).unwrap();
    ledger
        .understanding
        .note_from_owner("observe.monitoring", "Sentry project web", None, 4, NOW)
        .unwrap();
    let shown = crate::doppel::hydrate::render_model_for_study(&ledger, false);
    assert!(
        shown.starts_with(
            "# The developer said (never contradict, never restate)\n\
             These are theirs, true even where a file says otherwise. Note nothing else for a \
             question they answered, and never again a part they said is wrong (\"Not …\").\n\
             - `deploy.targets`: Not Fly.io app `shop-web` (part: fly:shop-web)\n\
             - `observe.monitoring`: Sentry project web\n\n\
             # What you have noted\n(nothing yet)\n"
        ),
        "{shown}"
    );
}
