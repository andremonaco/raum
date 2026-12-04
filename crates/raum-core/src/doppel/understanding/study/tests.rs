use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::doppel::hydrate::{
    HydrationScope, HydrationState, ProjectState, StudyInput, build_study_prompt, directed_due,
};
use crate::doppel::knowledge::KnownFact;
use crate::doppel::understanding::{Entry, SlotState, SlotTries};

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

fn refusals(r: &StudyReport) -> Vec<(&str, Refusal)> {
    r.refused.iter().map(|(k, e)| (k.as_str(), *e)).collect()
}

const RUST: &str = r#"Cargo.toml:2 "name = "shop"""#;

#[test]
fn study_ops_are_entry_absent_forget_and_know_on_chats_only() {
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
            op("know", "history", "Fixed the cart on 3 Dec", &[]),
            op("know", "deploy", "Runs on Fly", &[]),
            op("probe", "", "is it up", &[]),
            op("add", "", "a card", &[]),
        ]
    };
    // The docs pass: its own stages, no facts, no probe, no card.
    let mut l = Ledger::default();
    let r = apply_study_ops(
        &mut l,
        &ops(list()),
        &shown(),
        HydrationPhase::Docs,
        MODEL,
        NOW,
    );
    assert_eq!(r.entries.len(), 2);
    assert_eq!(
        refusals(&r),
        [
            ("deploy.targets", Refusal::NotHere),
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

    // The chats pass: any slot, and recent work as facts.
    let mut l = Ledger::default();
    let r = apply_study_ops(
        &mut l,
        &ops(list()),
        &shown(),
        HydrationPhase::Chats,
        MODEL,
        NOW,
    );
    assert_eq!(r.entries.len(), 3);
    assert_eq!(r.facts.knowledge, 1);
    assert_eq!(l.knowledge.facts[0].topic, "history");
    assert_eq!(refusals(&r)[0], ("know", Refusal::NotHere));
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
        HydrationPhase::Chats,
        MODEL,
        NOW,
    );
    assert_eq!(r.forgotten, std::slice::from_ref(&entry));
    assert!(l.knowledge.facts.is_empty());
    assert_eq!(refusals(&r), [("forget", Refusal::NotFound)]);
    assert!(!l.understanding.entries.iter().any(|e| e.id == entry));
}

#[test]
fn a_look_or_chat_cannot_write_the_model() {
    let mut l = Ledger::default();
    let limits = LedgerLimits {
        allow_rules: true,
        ..LedgerLimits::default()
    };
    let r = l.apply_ops(
        &ops(vec![
            op("entry", "stack.languages", "Written in Rust", &[RUST]),
            op("absent", "release.process", "Never released", &[RUST]),
        ]),
        limits,
        NOW,
    );
    assert!(r.outcomes.iter().all(|o| o.result == Err(Refusal::NotHere)));
    assert!(l.understanding.is_empty());
}

#[test]
fn an_entry_whose_quote_is_not_on_the_line_is_refused_and_counts_a_try() {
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
        HydrationPhase::Docs,
        MODEL,
        NOW,
    );
    assert!(r.entries.is_empty());
    assert!(r.refused.iter().all(|(_, e)| *e == Refusal::NoEvidence));
    assert_eq!(
        r.tried,
        BTreeSet::from(
            ["stack.languages", "build.build", "build.test", "build.run"].map(String::from)
        )
    );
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
        HydrationPhase::Docs,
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
        ]),
        &shown(),
        HydrationPhase::Infra,
        MODEL,
        NOW,
    );
    assert_eq!(r.entries.len(), 1, "{r:?}");
    assert_eq!(refusals(&r), [("deploy.targets", Refusal::NoEvidence)]);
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
        HydrationPhase::Chats,
        MODEL,
        NOW,
    );
    assert!(!l.understanding.entries[0].part_verified());
}

#[test]
fn the_infra_pass_has_no_probe_op() {
    let mut l = Ledger::default();
    let probe = DoppelOp {
        op: "probe".into(),
        prompt: Some("fly status -a shop-web".into()),
        note: Some("is it up".into()),
        ..DoppelOp::default()
    };
    let r = apply_study_ops(
        &mut l,
        &ops(vec![probe]),
        &shown(),
        HydrationPhase::Infra,
        MODEL,
        NOW,
    );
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

fn filled(model: &mut Understanding, kind: &str) {
    model
        .add(
            EntryDraft {
                slot: parse_slot(kind).unwrap(),
                text: format!("{kind} is known"),
                absent: false,
                cites: vec![Cite::File {
                    path: "README.md".into(),
                    line: 1,
                    quote: "x x x".into(),
                    blob: "b".into(),
                }],
                part: None,
            },
            Origin::ObservedByCode,
            NOW,
        )
        .unwrap();
}

#[test]
fn gap_pass_targets_only_unclear_slots_with_unseen_material() {
    let mut model = Understanding::default();
    filled(&mut model, "product.what");
    let seen = BTreeSet::from(["README.md".to_string()]);
    let pass = next_gap_pass(&model, &survey(), &seen, &Hints::default(), NOW).unwrap();
    assert!(!pass.gaps.is_empty() && pass.gaps.len() <= MAX_GAPS_PER_PASS);
    for g in &pass.gaps {
        assert!(
            matches!(g.stage, LifeStage::Product | LifeStage::Deploy),
            "{} has no material",
            g.slot.kind()
        );
        assert_ne!(g.slot.kind(), "product.what", "filled");
    }
    // Stage order, and what was not shown yet first.
    let stages: Vec<LifeStage> = pass.gaps.iter().map(|g| g.stage).collect();
    let mut sorted = stages.clone();
    sorted.sort();
    assert_eq!(stages, sorted);
    assert_eq!(pass.material[0].path, "fly.toml");

    // Nothing has material: nothing to look at again.
    assert_eq!(
        next_gap_pass(
            &Understanding::default(),
            &Survey::default(),
            &seen,
            &Hints::default(),
            NOW
        ),
        None
    );
}

/// Run gap passes the way the study does, the model learning nothing.
/// The study's first passes showed all of the material already.
fn run_gap_passes(model: &mut Understanding, survey: &Survey) -> Vec<Vec<String>> {
    let mut seen: BTreeSet<String> = survey
        .material
        .values()
        .flatten()
        .map(|m| m.path.clone())
        .collect();
    let mut passes = Vec::new();
    while let Some(pass) = next_gap_pass(model, survey, &seen, &Hints::default(), NOW) {
        for g in &pass.gaps {
            let digest = survey.digests.get(&g.stage).cloned().unwrap_or_default();
            model.note_try(&g.slot.kind(), &digest);
        }
        seen.extend(pass.material.iter().map(|m| m.path.clone()));
        model.round.gap_passes += 1;
        passes.push(pass.gaps.iter().map(|g| g.slot.kind()).collect());
        assert!(passes.len() <= 10, "never converges");
    }
    passes
}

#[test]
fn the_study_converges_within_three_gap_passes() {
    let mut model = Understanding::default();
    let passes = run_gap_passes(&mut model, &survey());
    assert!(!passes.is_empty() && passes.len() <= usize::from(MAX_GAP_PASSES));
    // A new study starts its round again; with every slot tried on this
    // material, there is nothing left to look at.
    model.round.gap_passes = 0;
    let again = run_gap_passes(&mut model, &survey());
    let asked: BTreeSet<&String> = passes.iter().flatten().collect();
    assert!(
        again.iter().flatten().all(|k| !asked.contains(k)),
        "{again:?}"
    );
}

#[test]
fn a_slot_is_not_asked_twice_about_the_same_material() {
    let mut model = Understanding::default();
    let first = run_gap_passes(&mut model, &survey());
    let asked: Vec<String> = first.into_iter().flatten().collect();
    let mut unique = asked.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(asked.len(), unique.len(), "{asked:?}");

    // The deploy files changed: their slots may be asked about again.
    model.round.gap_passes = 0;
    let mut changed = survey();
    changed
        .digests
        .insert(LifeStage::Deploy, "d-deploy-2".into());
    let seen: BTreeSet<String> = ["README.md", "fly.toml"].map(String::from).into();
    let pass = next_gap_pass(&model, &changed, &seen, &Hints::default(), NOW).unwrap();
    assert!(
        pass.gaps.iter().all(|g| g.stage == LifeStage::Deploy),
        "{pass:?}"
    );
    let tries = &model.tries;
    assert!(pass.gaps.iter().all(|g| tries.contains_key(&g.slot.kind())));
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

#[test]
fn freshness_moves_a_line_when_the_quote_moved() {
    let mut model = Understanding::default();
    model.entries.push(entry_citing(
        "fly.toml",
        1,
        "app = \"shop-web\"",
        "b1",
        MODEL,
    ));
    let moved_down = |path: &str| {
        (path == "fly.toml").then(|| {
            vec![
                "# the web app".to_string(),
                String::new(),
                "kill_signal = \"SIGINT\"".to_string(),
                String::new(),
                "app =   \"shop-web\"".to_string(),
            ]
        })
    };
    let f = model.freshen(&with_blobs(&[("fly.toml", "b2")]), moved_down, NOW);
    assert_eq!(f.moved, 1);
    assert!(f.stale.is_empty() && f.restudy.is_empty() && f.removed.is_empty());
    let e = &model.entries[0];
    assert!(!e.stale);
    assert_eq!(
        e.cites,
        [Cite::File {
            path: "fly.toml".into(),
            line: 5,
            quote: "app = \"shop-web\"".into(),
            blob: "b2".into(),
        }]
    );
    assert_eq!(model.fresh_at_ms, NOW);
}

#[test]
fn freshness_marks_stale_when_the_quote_is_gone() {
    let mut model = Understanding::default();
    model.entries.push(entry_citing(
        "fly.toml",
        1,
        "app = \"shop-web\"",
        "b1",
        MODEL,
    ));
    let gone = entry_citing("render.yaml", 3, "name: shop", "b9", MODEL);
    let gone_id = gone.id.clone();
    model.entries.push(gone);
    let mut developers = entry_citing(
        "fly.toml",
        1,
        "app = \"shop-web\"",
        "b1",
        Origin::DeveloperTyped,
    );
    developers.id = "udev001".into();
    developers.slot = "environments".into();
    model.entries.push(developers);
    let rewritten = |_: &str| Some(vec!["app = \"shop-api\"".to_string()]);
    let f = model.freshen(&with_blobs(&[("fly.toml", "b2")]), rewritten, NOW);
    // The fly entry is stale; the one whose file is gone is removed; the
    // developer's is never touched by code.
    assert_eq!(f.stale.len(), 1);
    assert_eq!(f.removed, [gone_id]);
    assert_eq!(f.restudy, BTreeSet::from([LifeStage::Deploy]));
    assert!(model.entries.iter().any(|e| e.stale && e.origin == MODEL));
    let dev = model.entries.iter().find(|e| e.id == "udev001").unwrap();
    assert!(!dev.stale);
    assert!(matches!(&dev.cites[0], Cite::File { blob, .. } if blob == "b1"));

    // Only old chats say so: stale too.
    let mut chatty = Understanding::default();
    chatty
        .add(
            EntryDraft {
                slot: parse_slot("observe.monitoring").unwrap(),
                text: "Errors go to Sentry".into(),
                absent: false,
                cites: vec![Cite::Chat {
                    harness: "Codex".into(),
                    at_ms: NOW - CHAT_CITE_STALE_MS - DAY,
                }],
                part: None,
            },
            MODEL,
            NOW,
        )
        .unwrap();
    let f = chatty.freshen(&Survey::default(), |_| None, NOW);
    assert_eq!(f.restudy, BTreeSet::from([LifeStage::Observe]));
    assert!(chatty.entries[0].stale);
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
    let f = model.freshen(&after, |_| None, NOW);
    assert_eq!(f.restudy, BTreeSet::from([LifeStage::Workflow]));
    // A stage that had no material and has some now is new material too.
    let grown = digests(&[
        (LifeStage::Workflow, "w1"),
        (LifeStage::Build, "b1"),
        (LifeStage::Deploy, "d1"),
    ]);
    let f = model.freshen(&grown, |_| None, NOW);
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
    let f = ledger
        .understanding
        .freshen(&survey, |_| panic!("nothing to re-read"), NOW);
    assert_eq!(f, Freshen::default());
    ledger.understanding.restudy = f.restudy;
    ledger.knowledge.hydration.state = HydrationState::Done;
    ledger.knowledge.last_study_ms = NOW - 2 * DAY;
    assert_eq!(directed_due(&ledger, NOW), None);

    // Something to study again: a directed study, at most one a day.
    ledger.understanding.restudy = BTreeSet::from([LifeStage::Workflow]);
    assert!(matches!(
        directed_due(&ledger, NOW),
        Some(HydrationScope::Directed(s)) if s.stages() == BTreeSet::from([LifeStage::Workflow])
    ));
    ledger.knowledge.last_study_ms = NOW - DAY / 2;
    assert_eq!(directed_due(&ledger, NOW), None);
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
    let shown = crate::doppel::hydrate::render_model_for_study(
        &ledger,
        &Hints::default(),
        &LifeStage::ALL,
        false,
        NOW,
    );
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
    let shown = crate::doppel::hydrate::render_model_for_study(
        &ledger,
        &Hints::default(),
        &LifeStage::ALL,
        false,
        NOW,
    );
    assert!(!shown.contains("Noted before"), "{shown}");
}

#[test]
fn study_job_text_is_exact() {
    let gap = |kind: &str| Gap {
        stage: parse_slot(kind).unwrap().stage,
        slot: parse_slot(kind).unwrap(),
        state: SlotState::Empty,
        line: String::new(),
    };
    let pass = GapPass {
        gaps: vec![gap("deploy.targets"), gap("observe.monitoring")],
        stages: BTreeSet::from([LifeStage::Deploy, LifeStage::Observe]),
        material: vec![Material {
            path: "fly.toml".into(),
            lines: vec![(1, "app = \"shop-web\"".into())],
            whole: true,
        }],
    };
    let ledger = Ledger::default();
    let survey = Survey::default();
    let input = StudyInput {
        project_name: "shop",
        ledger: &ledger,
        survey: &survey,
        hints: &Hints::default(),
        variables: &[],
        chats: &[],
        state: &ProjectState::default(),
        ops: &[],
        now_ms: NOW,
    };
    let p = build_study_prompt(HydrationPhase::Gaps, &input, Some(&pass)).unwrap();
    assert!(
        p.prompt.contains(
            "# What is still unclear\n\
- `deploy.targets`: where it runs: platform and the names of its apps, services or clusters (not found yet)\n\
- `observe.monitoring`: monitoring or error tracking it reports to (not found yet)\n\
The files below were picked for these slots. Answer only for them.\n"
        ),
        "{}",
        p.prompt
    );
    let providers: Vec<&str> = super::super::PROVIDERS
        .iter()
        .filter(|p| pass.gaps.iter().any(|g| p.fits(g.slot)))
        .map(|p| p.key)
        .collect();
    assert!(providers.contains(&"fly") && providers.contains(&"app_insights"));
    let job = format!(
        "\n# Your job\n\
Return `reply: null` and `ops` containing only `entry`, `absent` and `forget` operations.\n\
- `entry`: one thing the material above shows, for one slot listed below. Needs:\n  \
- `kind`: the slot, as `stage.slot`;\n  \
- `note`: one plain sentence with the project's real names;\n  \
- `evidence`: where it is written, each as `path:line \"a few words copied exactly from that line\"`, or `chat N` for chat number N above. At least one. raum checks every quote against the file.\n  \
- for a slot marked (part) only: `title` as `provider:name`, with a provider from the list below, and in `sources` each value the files spell out, as `key=value path:line`. Never guess a name or a value.\n\
- `absent`: a slot the material shows does not apply here (a library is not deployed). Needs `kind`, `note` saying why, and `evidence` as above.\n\
- `forget`: an entry under \"What you have noted\" that the material above shows is wrong. Needs `id`.\n\
Slots:\n  \
- `deploy.targets` (part): where it runs: platform and the names of its apps, services or clusters\n  \
- `observe.monitoring` (part): monitoring or error tracking it reports to\n\
Providers: {}\n\
At most 8 entries. Record names of variables and secret stores, never their values. Do not repeat what is already noted. Set every field you do not use to null. If the material shows nothing for a slot, leave the slot out: raum will look again or ask. Do not invent anything.\n",
        providers.join(", ")
    );
    assert!(p.prompt.ends_with(&job), "{}", p.prompt);
    // What it showed is what it can be held to.
    assert_eq!(p.shown.files["fly.toml"][&1], "app = \"shop-web\"");
}

#[test]
fn a_study_goes_on_where_it_stopped_and_one_from_before_the_model_starts_over() {
    use crate::doppel::hydrate::study_due;
    let mut ledger = Ledger::default();
    ledger.knowledge.hydration.state = HydrationState::Done;
    ledger.knowledge.last_study_ms = NOW - DAY;
    // Studied before the model existed: in full, once.
    assert_eq!(study_due(&ledger, NOW, false), Some(HydrationScope::Full));
    assert_eq!(study_due(&ledger, NOW, true), None);

    // A full study begins: the code entries go in and its round starts.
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
    ledger.understanding.round.gap_passes = 3;
    ledger.understanding.round.converged_ms = 5;
    ledger.understanding.begin_study(&s, true, NOW);
    ledger.understanding.begin_study(&s, false, NOW);
    assert_eq!(ledger.understanding.entries.len(), 1, "added once");
    assert_eq!(
        ledger.understanding.entries[0].origin,
        Origin::ObservedByCode
    );
    assert_eq!(
        ledger.understanding.round,
        super::super::StudyRound::default()
    );
    ledger.understanding.record_material(&s, &LifeStage::ALL);

    // Its gap passes waited for budget: it goes on from its round.
    let pass = next_gap_pass(
        &ledger.understanding,
        &s,
        &BTreeSet::new(),
        &Hints::default(),
        NOW,
    )
    .unwrap();
    ledger.understanding.start_gap_pass(&pass, &s, false);
    assert_eq!(ledger.understanding.round.gap_passes, 1);
    assert!(
        pass.gaps
            .iter()
            .all(|g| ledger.understanding.tries[&g.slot.kind()].passes == 1)
    );
    assert_eq!(study_due(&ledger, NOW, false), Some(HydrationScope::Resume));

    // Converged: only the weekly refresh or a directed study from here.
    ledger.understanding.converge(NOW);
    assert_eq!(study_due(&ledger, NOW, false), None);
    ledger.understanding.restudy.insert(LifeStage::Deploy);
    let Some(HydrationScope::Directed(stages)) = study_due(&ledger, NOW, false) else {
        panic!("a directed study");
    };
    let directed = directed_pass(
        &ledger.understanding,
        &s,
        &stages.stages(),
        &Hints::default(),
        NOW,
    );
    ledger.understanding.start_gap_pass(&directed, &s, true);
    assert!(ledger.understanding.restudy.is_empty());
    assert_eq!(
        ledger.understanding.round.gap_passes, 1,
        "not part of the round"
    );
    assert_eq!(study_due(&ledger, NOW, false), None);
    ledger.knowledge.last_study_ms = NOW - 8 * DAY;
    assert_eq!(
        study_due(&ledger, NOW, false),
        Some(HydrationScope::Refresh)
    );
    assert!(HydrationScope::Refresh.new_chats_only() && !HydrationScope::Full.new_chats_only());

    // Not studied yet at all: as before.
    let fresh = Ledger::default();
    assert_eq!(study_due(&fresh, NOW, false), Some(HydrationScope::Full));
}

#[test]
fn a_pass_folds_in_verified_entries_counts_refusals_as_tries_and_records_its_material() {
    let mut ledger = Ledger::default();
    let s = Survey {
        digests: BTreeMap::from([
            (LifeStage::Stack, "d-stack".to_string()),
            (LifeStage::Build, "d-build".to_string()),
        ]),
        ..Survey::default()
    };
    let report = ledger.fold_study_pass(
        HydrationPhase::Docs,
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
        pass_stages(HydrationPhase::Docs),
        NOW,
    );
    assert_eq!(report.entries.len(), 1);
    assert_eq!(
        ledger.understanding.entries[0].origin,
        Origin::ModelFromProject
    );
    assert_eq!(
        ledger.understanding.tries["build.build"],
        SlotTries {
            passes: 1,
            material: "d-build".into()
        }
    );
    assert_eq!(ledger.understanding.material["stack"], "d-stack");
    assert_eq!(ledger.understanding.material["release"], "");
    assert!(!ledger.understanding.material.contains_key("deploy"));

    // A chats pass shows no files: it records no material.
    let mut ledger = Ledger::default();
    ledger.fold_study_pass(
        HydrationPhase::Chats,
        &ops(vec![]),
        &Shown::default(),
        &s,
        pass_stages(HydrationPhase::Chats),
        NOW,
    );
    assert!(ledger.understanding.material.is_empty());
}
