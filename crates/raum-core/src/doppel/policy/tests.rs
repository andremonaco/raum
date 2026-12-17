//! The shared decision over every stage and level, and the reviewed setup
//! edits: presets, revocations, scopes, revisions and Undo.

use super::*;
use crate::config::ProjectConfig;

const AUTONOMIES: [Autonomy; 3] = [Autonomy::Off, Autonomy::Ask, Autonomy::Auto];
const LEVELS: [Level; 4] = [Level::Tell, Level::Prepare, Level::Handle, Level::Merge];

fn worker() -> Live {
    Live {
        isolated_worker: true,
        ..Live::default()
    }
}

fn all(level: Level) -> Lifecycle {
    let mut lc = Lifecycle::default();
    for stage in WorkStage::ALL {
        lc.set(stage, level);
    }
    lc
}

/// doppel on, investigations and fixes on their own, every stage at
/// `level`.
fn working(level: Level) -> DoppelConfig {
    DoppelConfig {
        enabled: true,
        research: Autonomy::Auto,
        fix: Autonomy::Auto,
        lifecycle: Some(all(level)),
        ..DoppelConfig::default()
    }
}

fn overlay(text: &str) -> DoppelOverlay {
    toml::from_str(text).unwrap()
}

/// Decide `action` about `subject` in the project `global` + overlays
/// resolve to.
fn decide_in(
    action: Action,
    subject: &Subject,
    global: &DoppelConfig,
    local: Option<&DoppelOverlay>,
    repo: Option<&DoppelOverlay>,
    live: Live,
) -> Decision {
    let (cfg, sources) = resolve(global, local, repo);
    decide(
        action,
        subject,
        &Context {
            cfg: &cfg,
            sources: &sources,
            live,
        },
    )
}

fn codes(d: &Decision) -> Vec<Code> {
    d.reasons.iter().map(|r| r.code).collect()
}

fn has(d: &Decision, code: Code, by: SetBy) -> bool {
    d.reasons.iter().any(|r| r.code == code && r.by == by)
}

// ---- the decision ---------------------------------------------------------------

#[test]
fn every_stage_and_level_agrees_with_the_setting_methods_and_explains_itself() {
    for stage in WorkStage::ALL {
        for level in LEVELS.map(Some).into_iter().chain([None]) {
            for research in AUTONOMIES {
                for fix in AUTONOMIES {
                    let lifecycle = level.map(|level| {
                        let mut lc = Lifecycle::default();
                        lc.set(stage, level);
                        lc
                    });
                    let global = DoppelConfig {
                        enabled: true,
                        research,
                        fix,
                        lifecycle,
                        ..DoppelConfig::default()
                    };
                    let (cfg, _) = resolve(&global, None, None);
                    let subject = Subject::stage(stage);
                    let d = |a| decide_in(a, &subject, &global, None, None, worker());
                    let case = format!("{stage:?} {level:?} research {research:?} fix {fix:?}");
                    let investigate = d(Action::Investigate);
                    assert_eq!(
                        investigate.verdict,
                        Verdict::of(cfg.research_for(stage)),
                        "{case}"
                    );
                    let fixes = d(Action::Fix);
                    assert_eq!(fixes.verdict, Verdict::of(cfg.fix_for(stage)), "{case}");
                    let push = d(Action::Push);
                    assert_eq!(push.automatic(), cfg.pushes_for(stage), "{case}");
                    let merge = d(Action::MergeFix);
                    assert_eq!(merge.automatic(), cfg.merges_for(stage), "{case}");
                    if !stage.can_be_merged() {
                        assert_eq!(merge.verdict, Verdict::Unavailable, "{case}");
                    }
                    if fix == Autonomy::Off {
                        assert_eq!(push.verdict, Verdict::Unavailable, "{case}");
                    }
                    for one in [&investigate, &fixes, &push, &merge] {
                        assert_eq!(one.automatic(), one.reasons.is_empty(), "{case} {one:?}");
                        assert!(!codes(one).contains(&Code::Withheld), "{case} {one:?}");
                        assert_eq!(one.with_worker, None, "{case}");
                    }
                }
            }
        }
    }
}

#[test]
fn without_an_isolated_worker_investigations_proceed_and_nothing_is_pushed_or_merged() {
    let global = working(Level::Merge);
    for stage in WorkStage::ALL {
        let subject = Subject::stage(stage);
        let d = |a| decide_in(a, &subject, &global, None, None, Live::default());
        assert!(d(Action::Investigate).automatic(), "{stage:?}");
        let fix = d(Action::Fix);
        let push = d(Action::Push);
        let merge = d(Action::MergeFix);
        assert!(codes(&push).contains(&Code::NoIsolatedWorker));
        assert_eq!(push.verdict, Verdict::Unavailable, "{stage:?}");
        assert_eq!(merge.verdict, Verdict::Unavailable, "{stage:?}");
        if stage.can_be_handled() {
            // A click still starts the fix, as the owner's own session.
            assert_eq!(fix.verdict, Verdict::Owner, "{stage:?}");
            assert!(codes(&fix).contains(&Code::NoIsolatedWorker));
            assert_eq!(fix.with_worker, Some(Verdict::Automatic), "{stage:?}");
            assert_eq!(push.with_worker, Some(Verdict::Automatic), "{stage:?}");
        } else {
            assert_eq!(fix.verdict, Verdict::Owner, "{stage:?}");
            assert_eq!(fix.with_worker, None, "never more than a click here");
            assert_eq!(push.with_worker, Some(Verdict::Owner), "{stage:?}");
        }
        let merges_with_worker = stage.can_be_merged().then_some(Verdict::Automatic);
        assert_eq!(merge.with_worker, merges_with_worker, "{stage:?}");
    }
}

#[test]
fn off_paused_and_unreadable_hold_every_action_and_say_where() {
    let subject = Subject::stage(WorkStage::Build);
    let mut off = working(Level::Merge);
    off.enabled = false;
    for action in Action::ALL {
        let d = decide_in(action, &subject, &off, None, None, worker());
        assert_eq!(d.verdict, Verdict::Unavailable, "{action:?}");
        assert!(has(&d, Code::DoppelOff, SetBy::Global), "{action:?}");
    }
    // Everything would run on its own here, dependency updates included.
    let on = DoppelConfig {
        auto_merge_dependabot: DependabotMerge::Patch,
        ..working(Level::Merge)
    };
    let project_off = overlay("enabled = false");
    let d = decide_in(
        Action::Fix,
        &subject,
        &on,
        Some(&project_off),
        None,
        worker(),
    );
    assert_eq!(d.verdict, Verdict::Unavailable);
    assert!(has(&d, Code::ProjectOff, SetBy::Project));

    let repo_paused = overlay("paused = true");
    let d = decide_in(
        Action::Fix,
        &subject,
        &on,
        None,
        Some(&repo_paused),
        worker(),
    );
    assert_eq!(d.verdict, Verdict::Deferred);
    assert!(has(&d, Code::Paused, SetBy::Repo));

    let paused = Live {
        ledger_paused: true,
        ..worker()
    };
    for action in Action::ALL {
        let subject = Subject {
            approval: Some(Approval::Approved),
            ..Subject::stage(WorkStage::Build)
        };
        let d = decide_in(action, &subject, &on, None, None, paused);
        assert_eq!(d.verdict, Verdict::Deferred, "{action:?}");
        assert!(has(&d, Code::Paused, SetBy::Ledger), "{action:?}");
    }

    let unreadable = Live {
        unreadable: Some(SetBy::Project),
        ..worker()
    };
    let d = decide_in(Action::Push, &subject, &on, None, None, unreadable);
    assert_eq!(d.verdict, Verdict::Deferred);
    assert!(has(&d, Code::Unreadable, SetBy::Project));
    // The lowest reason wins: an unreadable file and a click.
    let mut asks = on.clone();
    asks.fix = Autonomy::Ask;
    let d = decide_in(Action::Fix, &subject, &asks, None, None, unreadable);
    assert_eq!(d.verdict, Verdict::Owner);
    assert_eq!(
        codes(&d),
        vec![Code::FixAsk, Code::Unreadable],
        "lowest first"
    );

    let gone = Live {
        unknown_project: true,
        ..worker()
    };
    let d = decide_in(Action::Investigate, &subject, &on, None, None, gone);
    assert_eq!(d.verdict, Verdict::Unavailable);
    assert!(codes(&d).contains(&Code::UnknownProject));
}

#[test]
fn a_project_narrows_the_global_choice_and_both_limits_name_their_source() {
    let mut global = working(Level::Prepare);
    let mut lc = all(Level::Prepare);
    lc.set(WorkStage::Build, Level::Handle);
    global.lifecycle = Some(lc);
    let local = overlay("fix = \"ask\"");
    let repo = overlay("research = \"off\"");
    let build = Subject::stage(WorkStage::Build);
    let d = |a| decide_in(a, &build, &global, Some(&local), Some(&repo), worker());
    let fix = d(Action::Fix);
    assert_eq!(fix.verdict, Verdict::Owner);
    assert!(has(&fix, Code::FixAsk, SetBy::Project));
    let investigate = d(Action::Investigate);
    assert_eq!(investigate.verdict, Verdict::Unavailable);
    assert!(has(&investigate, Code::ResearchOff, SetBy::Repo));
    let push = d(Action::Push);
    assert_eq!(push.verdict, Verdict::Owner);
    assert!(has(&push, Code::FixAsk, SetBy::Project));
    // The same restrictions in the project's whole view.
    let (cfg, sources) = resolve(&global, Some(&local), Some(&repo));
    let view = view(&Context {
        cfg: &cfg,
        sources: &sources,
        live: worker(),
    });
    assert_eq!(view.grants.fix.set_by, SetBy::Project);
    assert_eq!(view.grants.research.set_by, SetBy::Repo);
    assert_eq!(
        view.decision(Some(WorkStage::Build), Action::Fix),
        Some(&fix)
    );
}

#[test]
fn a_goal_that_spans_stages_takes_the_most_restrictive_of_them() {
    let mut global = working(Level::Handle);
    let mut lc = all(Level::Handle);
    lc.set(WorkStage::Build, Level::Merge);
    global.lifecycle = Some(lc);
    let release_build = Subject::stages([WorkStage::Release, WorkStage::Build]);
    let d = |a, s: &Subject| decide_in(a, s, &global, None, None, worker());
    // Build may merge; a release pull request may not.
    assert!(d(Action::MergeFix, &Subject::stage(WorkStage::Build)).automatic());
    let merge = d(Action::MergeFix, &release_build);
    assert_eq!(merge.verdict, Verdict::Unavailable);
    assert!(
        merge
            .reasons
            .iter()
            .any(|r| { r.code == Code::StageNeverMerges && r.stage == Some(WorkStage::Release) })
    );
    // Release and Operate stop at a pull request.
    assert!(d(Action::Push, &release_build).automatic());
    // Plan, Review and Deploy stop at preparation.
    for stage in [WorkStage::Plan, WorkStage::Review, WorkStage::Deploy] {
        let s = Subject::stages([stage, WorkStage::Build]);
        let fix = d(Action::Fix, &s);
        assert_eq!(fix.verdict, Verdict::Owner, "{stage:?}");
        assert!(codes(&fix).contains(&Code::StagePreparesOnly));
        assert_eq!(d(Action::MergeFix, &s).verdict, Verdict::Unavailable);
    }
    // Only Build, Test and Maintain reach Merge it.
    let merging: Vec<WorkStage> = WorkStage::ALL
        .into_iter()
        .filter(|s| d(Action::MergeFix, &Subject::stage(*s)).verdict != Verdict::Unavailable)
        .collect();
    assert_eq!(
        merging,
        [WorkStage::Build, WorkStage::Test, WorkStage::Maintain]
    );
    // An action that names no stage never runs on its own.
    let none = d(Action::Fix, &Subject::default());
    assert_eq!(none.verdict, Verdict::Owner);
    assert_eq!(codes(&none), vec![Code::NoStage]);
}

#[test]
fn what_the_item_says_holds_its_own_fix_push_and_merge() {
    let global = working(Level::Merge);
    let build = || Subject::stage(WorkStage::Build);
    let d = |a, s: Subject| decide_in(a, &s, &global, None, None, worker());
    let outside = Subject {
        outside: true,
        ..build()
    };
    assert!(codes(&d(Action::Fix, outside.clone())).contains(&Code::OutsideText));
    assert_eq!(d(Action::Investigate, outside).verdict, Verdict::Owner);
    let web = Subject {
        web_informed: true,
        ..build()
    };
    assert_eq!(d(Action::Fix, web.clone()).verdict, Verdict::Owner);
    assert!(
        d(Action::Investigate, web).automatic(),
        "a web-informed card may be looked into again"
    );
    let declined = Subject {
        declined: true,
        ..build()
    };
    assert!(codes(&d(Action::Push, declined)).contains(&Code::Declined));
    let not_now = Subject {
        not_now: true,
        ..build()
    };
    assert_eq!(d(Action::Fix, not_now.clone()).verdict, Verdict::Owner);
    assert!(
        d(Action::Push, not_now).automatic(),
        "not now is about starting"
    );
    let taken = Subject {
        taken_over: true,
        ..build()
    };
    assert_eq!(d(Action::Push, taken.clone()).verdict, Verdict::Unavailable);
    assert_eq!(d(Action::MergeFix, taken).verdict, Verdict::Unavailable);
    let asks = Subject {
        asks_first: true,
        ..build()
    };
    assert!(d(Action::Fix, asks.clone()).automatic());
    assert!(codes(&d(Action::Push, asks)).contains(&Code::AsksFirst));
    for (by, code) in [
        (PushBy::Owner, Some(Code::PushedOnApproval)),
        (PushBy::Unknown, Some(Code::PushUnknown)),
        (PushBy::Automatic, None),
    ] {
        let merge = d(
            Action::MergeFix,
            Subject {
                push: Some(by),
                ..build()
            },
        );
        match code {
            Some(code) => {
                assert_eq!(merge.verdict, Verdict::Owner, "{by:?}");
                assert!(codes(&merge).contains(&code));
            }
            None => assert!(merge.automatic()),
        }
    }
    let red = Subject {
        branch_red: true,
        push: Some(PushBy::Automatic),
        ..build()
    };
    assert_eq!(d(Action::MergeFix, red).verdict, Verdict::Deferred);
    let capped = Subject {
        daily_cap: true,
        ..build()
    };
    assert_eq!(
        d(Action::MergeFix, capped.clone()).verdict,
        Verdict::Deferred
    );
    assert_eq!(d(Action::Fix, capped).verdict, Verdict::Deferred);
}

#[test]
fn the_budget_and_the_plan_hold_what_spends_and_never_lift_a_click() {
    let global = working(Level::Merge);
    let build = Subject::stage(WorkStage::Build);
    for (live, code) in [
        (
            Live {
                budget_spent: true,
                ..worker()
            },
            Code::BudgetSpent,
        ),
        (
            Live {
                backing_off: true,
                ..worker()
            },
            Code::PlanNearlyUsed,
        ),
    ] {
        for action in [Action::Investigate, Action::Fix] {
            let d = decide_in(action, &build, &global, None, None, live);
            assert_eq!(d.verdict, Verdict::Deferred, "{action:?}");
            assert!(codes(&d).contains(&code));
        }
        // A push and a merge cost no model run.
        assert!(decide_in(Action::Push, &build, &global, None, None, live).automatic());
        let mut asks = global.clone();
        asks.fix = Autonomy::Ask;
        let d = decide_in(Action::Fix, &build, &asks, None, None, live);
        assert_eq!(d.verdict, Verdict::Owner);
    }
}

#[test]
fn dependency_updates_need_merge_it_and_a_range_and_legacy_keeps_its_range() {
    let none = Subject::default();
    let legacy = DoppelConfig {
        enabled: true,
        auto_merge_dependabot: DependabotMerge::Patch,
        ..DoppelConfig::default()
    };
    let d =
        |g: &DoppelConfig, s: &Subject| decide_in(Action::MergeUpdates, s, g, None, None, worker());
    assert!(
        d(&legacy, &none).automatic(),
        "as the heartbeat merges them"
    );
    let legacy_off = DoppelConfig {
        auto_merge_dependabot: DependabotMerge::Off,
        ..legacy.clone()
    };
    assert!(codes(&d(&legacy_off, &none)).contains(&Code::UpdateRangeOff));

    let mut handled = legacy.clone();
    handled.lifecycle = Some(all(Level::Handle));
    let below = d(&handled, &none);
    assert_eq!(below.verdict, Verdict::Owner);
    assert_eq!(codes(&below), vec![Code::StageBelowMerge]);

    let mut merged = legacy.clone();
    merged.lifecycle = Some(all(Level::Merge));
    merged.auto_merge_dependabot = DependabotMerge::Off;
    assert_eq!(codes(&d(&merged, &none)), vec![Code::UpdateRangeOff]);
    merged.auto_merge_dependabot = DependabotMerge::Minor;
    assert!(d(&merged, &none).automatic());
    let muted = Subject {
        muted: Some(SetBy::Global),
        ..Subject::default()
    };
    assert_eq!(d(&merged, &muted).verdict, Verdict::Unavailable);
    for held in [
        Subject {
            daily_cap: true,
            ..Subject::default()
        },
        Subject {
            branch_red: true,
            ..Subject::default()
        },
    ] {
        assert_eq!(d(&merged, &held).verdict, Verdict::Deferred);
    }
}

#[test]
fn a_check_or_log_target_runs_only_once_that_exact_one_is_allowed() {
    let global = DoppelConfig {
        enabled: true,
        ..DoppelConfig::default()
    };
    for action in [Action::Probe, Action::ReadLogs] {
        for (approval, verdict, code) in [
            (Approval::Approved, Verdict::Automatic, None),
            (
                Approval::Proposed,
                Verdict::Owner,
                Some(Code::CheckUnapproved),
            ),
            (
                Approval::Denied,
                Verdict::Unavailable,
                Some(Code::CheckDenied),
            ),
            (
                Approval::Paused,
                Verdict::Unavailable,
                Some(Code::CheckPaused),
            ),
            (
                Approval::Missing,
                Verdict::Unavailable,
                Some(Code::CheckMissing),
            ),
        ] {
            let subject = Subject {
                approval: Some(approval),
                ..Subject::default()
            };
            let d = decide_in(action, &subject, &global, None, None, Live::default());
            assert_eq!(d.verdict, verdict, "{action:?} {approval:?}");
            assert_eq!(codes(&d), code.into_iter().collect::<Vec<_>>());
        }
        let off = DoppelConfig {
            observe: Autonomy::Off,
            ..global.clone()
        };
        let allowed = Subject {
            approval: Some(Approval::Approved),
            ..Subject::default()
        };
        let d = decide_in(action, &allowed, &off, None, None, Live::default());
        assert_eq!(d.verdict, Verdict::Unavailable);
        assert!(codes(&d).contains(&Code::ObserveOff));
    }
    let probe = |status, paused: Option<&str>| Probe {
        status,
        paused: paused.map(str::to_string),
        ..Probe::default()
    };
    assert_eq!(Approval::of_probe(None), Approval::Missing);
    assert_eq!(
        Approval::of_probe(Some(&probe(ProbeStatus::Allowed, Some("logs")))),
        Approval::Paused
    );
    assert_eq!(
        Approval::of_probe(Some(&probe(ProbeStatus::Allowed, None))),
        Approval::Approved
    );
    let target = LogTarget {
        status: ProbeStatus::Proposed,
        ..LogTarget::default()
    };
    assert_eq!(Approval::of_target(Some(&target)), Approval::Proposed);
    assert_eq!(Approval::of_target(None), Approval::Missing);
}

#[test]
fn the_web_is_used_on_its_own_only_where_investigations_run_on_their_own() {
    let mut global = working(Level::Prepare);
    let build = Subject::stage(WorkStage::Build);
    assert!(decide_in(Action::WebResearch, &build, &global, None, None, worker()).automatic());
    global.research_web = false;
    let d = decide_in(Action::WebResearch, &build, &global, None, None, worker());
    assert_eq!(d.verdict, Verdict::Unavailable);
    assert!(has(&d, Code::WebOff, SetBy::Global));
    // A clicked investigation always may read the web.
    global.research = Autonomy::Ask;
    let d = decide_in(Action::WebResearch, &build, &global, None, None, worker());
    assert_eq!(d.verdict, Verdict::Owner);
    assert!(!codes(&d).contains(&Code::WebOff));
}

#[test]
fn sources_name_the_file_behind_each_setting() {
    let global = DoppelConfig {
        enabled: true,
        observe: Autonomy::Auto,
        lifecycle: Some(Lifecycle::default()),
        ..DoppelConfig::default()
    };
    let local = overlay("fix = \"ask\"\n[lifecycle]\nrelease = \"handle\"\noperate = \"tell\"\n");
    let repo = overlay("research = \"off\"\n[lifecycle]\nbuild = \"prepare\"\n");
    let s = Sources::of(&global, Some(&local), Some(&repo));
    assert_eq!(s.stage(WorkStage::Build), Some(SetBy::Repo));
    assert_eq!(s.stage(WorkStage::Release), Some(SetBy::Project));
    assert_eq!(s.stage(WorkStage::Test), Some(SetBy::Global));
    assert_eq!(s.stage(WorkStage::Operate), Some(SetBy::Project));
    assert_eq!(s.research, SetBy::Repo);
    assert_eq!(s.fix, SetBy::Project);
    assert_eq!(s.research_web, SetBy::Global);
    // Operate set to Tell me in the project holds the checks there.
    assert_eq!(s.observe, SetBy::Project);
    // Maintain below Merge it switches merging updates off: the stage's file.
    assert_eq!(s.auto_merge_dependabot, SetBy::Global);

    // Before the setup ran, stages the project did not set follow the
    // older switches.
    let legacy = DoppelConfig {
        enabled: true,
        ..DoppelConfig::default()
    };
    let s = Sources::of(
        &legacy,
        Some(&overlay("[lifecycle]\nrelease = \"handle\"\n")),
        None,
    );
    assert_eq!(s.stage(WorkStage::Release), Some(SetBy::Project));
    assert_eq!(s.stage(WorkStage::Build), Some(SetBy::Legacy));
    assert_eq!(
        Sources::of(&legacy, None, None).stage(WorkStage::Build),
        None
    );
}

#[test]
fn the_chat_lines_claim_no_more_than_the_decisions() {
    let mut global = working(Level::Handle);
    global.fix = Autonomy::Ask;
    let (cfg, sources) = resolve(&global, None, None);
    let view = view(&Context {
        cfg: &cfg,
        sources: &sources,
        live: Live::default(),
    });
    let lines = view.lines();
    assert_eq!(
        lines.len(),
        WorkStage::ALL.len() + Action::PER_PROJECT.len()
    );
    let build = lines
        .iter()
        .find(|l| l.contains("(build, handle)"))
        .unwrap();
    assert!(build.contains("investigations on its own"), "{build}");
    assert!(
        build.contains("fixes in a sandbox only after your click"),
        "{build}"
    );
    assert!(!build.contains("pushing its fixes and opening pull requests on its own"));
    assert!(build.contains("fixes wait for a click (every project's setting)"));
}

// ---- reviewed edits ----------------------------------------------------------

fn project(slug: &str, local: Option<DoppelOverlay>, repo: Option<DoppelOverlay>) -> ProjectInput {
    ProjectInput {
        slug: slug.to_string(),
        name: slug.to_uppercase(),
        local,
        repo,
        live: worker(),
    }
}

fn draft(scope: Scope) -> SetupDraft {
    SetupDraft {
        scope,
        preset: None,
        stages: Vec::new(),
        grants: GrantDraft::default(),
        enable: None,
        plan_ceiling_percent: None,
        daily_budget_cents: None,
    }
}

fn change_of(preview: &SetupPreview, field: Field) -> Option<&FieldChange> {
    preview.changes.iter().find(|c| c.field == field)
}

#[test]
fn a_first_setup_raises_only_grants_still_at_their_default_and_keeps_revocations() {
    let inputs = SetupInputs {
        global: DoppelConfig::default(),
        projects: vec![project("p", None, None)],
    };
    let mut ready = draft(Scope::Global);
    ready.preset = Some(Preset::GetItReady);
    ready.enable = Some(true);
    let preview = preview(&ready, &inputs).unwrap();
    assert!(!preview.unchanged);
    assert!(preview.kept.is_empty());
    assert_eq!(preview.changes.len(), WorkStage::ALL.len() + 3);
    let research = change_of(&preview, Field::Research).unwrap();
    assert_eq!(research.before.own, Some(Val::Autonomy(Autonomy::Ask)));
    assert_eq!(research.after.own, Some(Val::Autonomy(Autonomy::Auto)));
    assert_eq!(research.direction, Direction::Raise);
    for separate in [
        Field::Observe,
        Field::ResearchWeb,
        Field::AutoMergeDependabot,
    ] {
        assert!(change_of(&preview, separate).is_none(), "{separate:?}");
    }
    let mut saved = inputs.global.clone();
    apply_global(&mut saved, &preview.changes);
    assert_eq!(saved.lifecycle, Some(Preset::GetItReady.levels()));
    assert!(saved.enabled);
    assert_eq!(
        (saved.research, saved.fix),
        (Autonomy::Auto, Autonomy::Auto)
    );
    assert_eq!(saved.observe, Autonomy::Ask);
    // Investigations and isolated fixes run; pushing waits for an Allow.
    let effect = &preview.projects[0];
    let build = |a| {
        effect
            .view
            .decision(Some(WorkStage::Build), a)
            .unwrap()
            .verdict
    };
    assert_eq!(build(Action::Fix), Verdict::Automatic);
    assert_eq!(build(Action::Push), Verdict::Owner);
    assert!(effect.widened.is_empty(), "no push or merge of its own");
    // No preset merges, Deploy is told.
    for preset in [Preset::TellMe, Preset::GetItReady, Preset::HandleIt] {
        let levels = preset.levels();
        assert!(
            WorkStage::ALL
                .iter()
                .all(|s| levels.level(*s) != Level::Merge)
        );
        assert_eq!(levels.deploy, Level::Tell);
    }

    // Fixes the owner switched off stay off on a first setup too.
    let revoked = SetupInputs {
        global: DoppelConfig {
            fix: Autonomy::Off,
            ..DoppelConfig::default()
        },
        ..inputs.clone()
    };
    let preview = super::preview(&ready, &revoked).unwrap();
    assert_eq!(preview.kept, vec![Field::Fix]);
    assert!(change_of(&preview, Field::Fix).is_none());
    assert!(change_of(&preview, Field::Research).is_some());

    // Tell me needs no grant.
    let mut tell = draft(Scope::Global);
    tell.preset = Some(Preset::TellMe);
    let preview = super::preview(&tell, &inputs).unwrap();
    assert!(preview.changes.iter().all(|c| !is_grant(c.field)));
    assert!(preview.kept.is_empty());
}

#[test]
fn handle_it_again_keeps_a_revoked_fix_until_restored_and_names_every_push_it_would_permit() {
    let global = DoppelConfig {
        enabled: true,
        research: Autonomy::Auto,
        fix: Autonomy::Ask,
        lifecycle: Some(Lifecycle::default()),
        ..DoppelConfig::default()
    };
    let mut without = project("q", None, None);
    without.live.isolated_worker = false;
    let inputs = SetupInputs {
        global,
        projects: vec![project("p", None, None), without],
    };
    let mut handle = draft(Scope::Global);
    handle.preset = Some(Preset::HandleIt);
    let preview = super::preview(&handle, &inputs).unwrap();
    assert_eq!(preview.kept, vec![Field::Fix]);
    assert!(preview.changes.iter().all(|c| !is_grant(c.field)));
    assert!(preview.projects.iter().all(|p| p.widened.is_empty()));

    handle.grants.fix = Some(Choice::Set(Autonomy::Auto));
    let preview = super::preview(&handle, &inputs).unwrap();
    assert!(preview.kept.is_empty());
    assert_eq!(
        change_of(&preview, Field::Fix).unwrap().direction,
        Direction::Raise
    );
    let handled = [
        WorkStage::Build,
        WorkStage::Test,
        WorkStage::Release,
        WorkStage::Operate,
        WorkStage::Maintain,
    ];
    for effect in &preview.projects {
        let pushes: Vec<WorkStage> = effect
            .widened
            .iter()
            .filter(|c| c.action == Action::Push)
            .filter_map(|c| c.stage)
            .collect();
        assert_eq!(pushes, handled, "{}", effect.slug);
        assert!(effect.widened.iter().all(|c| c.action == Action::Push));
    }
    // Where no agent can be kept from pushing, it is named as what an
    // install would switch on.
    let q = preview.projects.iter().find(|p| p.slug == "q").unwrap();
    assert!(
        q.widened.iter().all(|c| {
            c.after == Verdict::Unavailable && c.with_worker == Some(Verdict::Automatic)
        })
    );
}

#[test]
fn a_global_stage_edit_and_its_undo_keep_every_revocation_and_project_level() {
    let global = DoppelConfig {
        enabled: true,
        research: Autonomy::Off,
        fix: Autonomy::Off,
        observe: Autonomy::Off,
        research_web: false,
        auto_merge_dependabot: DependabotMerge::Off,
        lifecycle: Some(Lifecycle::default()),
        ..DoppelConfig::default()
    };
    let local = overlay("[lifecycle]\ntest = \"prepare\"\nrelease = \"handle\"\n");
    let inputs = SetupInputs {
        global: global.clone(),
        projects: vec![project("p", Some(local.clone()), None)],
    };
    let mut edit = draft(Scope::Global);
    edit.stages = vec![StageChoice {
        stage: WorkStage::Test,
        to: Choice::Set(Level::Tell),
    }];
    let preview = super::preview(&edit, &inputs).unwrap();
    assert_eq!(preview.changes.len(), 1);
    let mut saved = global.clone();
    apply_global(&mut saved, &preview.changes);
    let same_grants = |c: &DoppelConfig| {
        (
            c.research,
            c.fix,
            c.observe,
            c.research_web,
            c.auto_merge_dependabot,
        ) == (
            Autonomy::Off,
            Autonomy::Off,
            Autonomy::Off,
            false,
            DependabotMerge::Off,
        )
    };
    assert!(same_grants(&saved));
    assert_eq!(saved.lifecycle.unwrap().test, Level::Tell);
    // The project's own Test level still wins there.
    let p = &preview.projects[0];
    let test = p
        .view
        .stages
        .iter()
        .find(|s| s.stage == WorkStage::Test)
        .unwrap();
    assert_eq!(
        (test.level, test.set_by),
        (Some(Level::Prepare), Some(SetBy::Project))
    );

    // A restart reads the same file back.
    let text = toml::to_string(&saved).unwrap();
    let reread: DoppelConfig = toml::from_str(&text).unwrap();
    assert!(same_grants(&reread));

    let back = undo(&preview.changes, |f| own_global(&reread, f));
    assert!(back.conflicts.is_empty());
    let mut undone = reread.clone();
    apply_global(&mut undone, &back.changes);
    assert_eq!(undone.lifecycle, global.lifecycle);
    assert!(same_grants(&undone));

    // Nothing they revoked runs on its own after either edit.
    for cfg in [&saved, &undone] {
        let (cfg, sources) = resolve(cfg, Some(&local), None);
        let view = view(&Context {
            cfg: &cfg,
            sources: &sources,
            live: worker(),
        });
        for stage in &view.stages {
            assert!(
                stage.decisions.iter().all(|d| !d.verdict.on_its_own()),
                "{stage:?}"
            );
        }
    }

    // Changed again since: Undo leaves it and says so.
    let mut moved = saved.clone();
    let mut lc = moved.lifecycle.unwrap();
    lc.set(WorkStage::Test, Level::Prepare);
    moved.lifecycle = Some(lc);
    let back = undo(&preview.changes, |f| own_global(&moved, f));
    assert!(back.changes.is_empty());
    assert_eq!(
        back.conflicts,
        vec![Field::Stage {
            stage: WorkStage::Test
        }]
    );
}

#[test]
fn an_unchanged_review_saves_nothing_and_legacy_settings_grant_nothing_new() {
    let set_up = DoppelConfig {
        enabled: true,
        research: Autonomy::Auto,
        fix: Autonomy::Auto,
        lifecycle: Some(Preset::HandleIt.levels()),
        ..DoppelConfig::default()
    };
    let inputs = SetupInputs {
        global: set_up,
        projects: vec![project("p", None, None)],
    };
    let empty = super::preview(&draft(Scope::Global), &inputs).unwrap();
    assert!(empty.unchanged && empty.changes.is_empty());
    let mut same = draft(Scope::Global);
    same.preset = Some(Preset::HandleIt);
    same.stages = vec![StageChoice {
        stage: WorkStage::Build,
        to: Choice::Set(Level::Handle),
    }];
    same.grants.fix = Some(Choice::Set(Autonomy::Auto));
    let preview = super::preview(&same, &inputs).unwrap();
    assert!(preview.unchanged, "{:?}", preview.changes);
    assert!(preview.projects[0].changed.is_empty());

    // Learned permissions and a merge range from before the setup: an
    // opened review keeps them as they are.
    let legacy = SetupInputs {
        global: DoppelConfig {
            enabled: true,
            research: Autonomy::Auto,
            auto_merge_dependabot: DependabotMerge::Patch,
            ..DoppelConfig::default()
        },
        projects: vec![project("p", Some(overlay("fix = \"auto\"")), None)],
    };
    let preview = super::preview(&draft(Scope::Global), &legacy).unwrap();
    assert!(preview.unchanged);
    assert!(preview.projects[0].changed.is_empty());
    let build = |a| {
        preview.projects[0]
            .view
            .decision(Some(WorkStage::Build), a)
            .unwrap()
            .verdict
    };
    assert_eq!(build(Action::Fix), Verdict::Automatic, "kept as it was");
    assert_eq!(build(Action::Push), Verdict::Owner, "never pushed before");
    assert!(
        preview.projects[0]
            .view
            .decision(None, Action::MergeUpdates)
            .unwrap()
            .automatic(),
        "the range it had"
    );
}

#[test]
fn the_revision_covers_every_input_and_the_diff() {
    let inputs = SetupInputs {
        global: DoppelConfig {
            enabled: true,
            lifecycle: Some(Lifecycle::default()),
            ..DoppelConfig::default()
        },
        projects: vec![project("p", None, None), project("q", None, None)],
    };
    let mut edit = draft(Scope::Global);
    edit.stages = vec![StageChoice {
        stage: WorkStage::Release,
        to: Choice::Set(Level::Handle),
    }];
    let rev = |d: &SetupDraft, i: &SetupInputs| super::preview(d, i).unwrap().revision;
    let base = rev(&edit, &inputs);
    assert_eq!(base, rev(&edit, &inputs.clone()));
    assert_eq!(base.len(), 32);
    let mut other = inputs.clone();
    other.projects[1].local = Some(overlay("fix = \"off\""));
    assert_ne!(base, rev(&edit, &other));
    let mut other = inputs.clone();
    other.projects[0].live.ledger_paused = true;
    assert_ne!(base, rev(&edit, &other));
    let mut other = inputs.clone();
    other.global.research_web = false;
    assert_ne!(base, rev(&edit, &other));
    let mut another = edit.clone();
    another.stages[0].to = Choice::Set(Level::Tell);
    assert_ne!(base, rev(&another, &inputs));
    // A project's own review is not stale because of another project.
    let mine = draft(Scope::Project { slug: "p".into() });
    let mut other = inputs.clone();
    other.projects[1].local = Some(overlay("fix = \"off\""));
    assert_eq!(rev(&mine, &inputs), rev(&mine, &other));
}

const PROJECT_TOML: &str = r#"# my shop
slug = "p"
name = "Shop"
root_path = "/tmp/shop"

[doppel]
fix = "auto" # learned
max_open = 3

[doppel.lifecycle]
release = "handle"
"#;

#[test]
fn a_project_save_writes_only_its_own_exceptions_and_can_follow_every_project_again() {
    let parsed: ProjectConfig = toml::from_str(PROJECT_TOML).unwrap();
    let inputs = SetupInputs {
        global: DoppelConfig {
            enabled: true,
            lifecycle: Some(Lifecycle::default()),
            ..DoppelConfig::default()
        },
        projects: vec![project("p", parsed.doppel.clone(), None)],
    };
    let mut edit = draft(Scope::Project { slug: "p".into() });
    edit.stages = vec![StageChoice {
        stage: WorkStage::Release,
        to: Choice::Inherit,
    }];
    edit.grants.fix = Some(Choice::Inherit);
    edit.grants.observe = Some(Choice::Set(Autonomy::Off));
    let preview = super::preview(&edit, &inputs).unwrap();
    assert_eq!(preview.changes.len(), 3);
    let release = change_of(
        &preview,
        Field::Stage {
            stage: WorkStage::Release,
        },
    )
    .unwrap();
    assert_eq!(release.before.own, Some(Val::Level(Level::Handle)));
    assert_eq!(release.after.own, None);
    assert_eq!(release.after.effective, Some(Val::Level(Level::Prepare)));
    assert_eq!(release.direction, Direction::Lower);
    let fix = change_of(&preview, Field::Fix).unwrap();
    assert_eq!(
        (fix.after.own, fix.after.effective),
        (None, Some(Val::Autonomy(Autonomy::Ask)))
    );

    let written = apply_project_toml(PROJECT_TOML, &preview.changes).unwrap();
    assert!(written.starts_with("# my shop"));
    assert!(written.contains("max_open = 3"));
    assert!(written.contains("observe = \"off\""));
    assert!(!written.contains("lifecycle"), "{written}");
    assert!(!written.contains("fix ="), "{written}");
    let reread: ProjectConfig = toml::from_str(&written).unwrap();
    let mut expected = parsed.doppel.clone().unwrap();
    apply_overlay(&mut expected, &preview.changes);
    assert_eq!(reread.doppel, Some(expected.clone()));

    // Undo restores the project's own values, inheritance included.
    let back = undo(&preview.changes, |f| own_project(Some(&expected), f));
    assert!(back.conflicts.is_empty());
    let restored = apply_project_toml(&written, &back.changes).unwrap();
    let restored: ProjectConfig = toml::from_str(&restored).unwrap();
    assert_eq!(
        restored.doppel.as_ref().and_then(|o| o.fix),
        Some(Autonomy::Auto)
    );
    assert_eq!(restored.doppel.as_ref().and_then(|o| o.observe), None);
    assert_eq!(
        restored
            .doppel
            .as_ref()
            .and_then(|o| o.lifecycle)
            .and_then(|l| l.release),
        Some(Level::Handle)
    );
}

#[test]
fn a_save_keeps_to_one_scope_and_a_first_setup_names_every_stage() {
    let inputs = SetupInputs {
        global: DoppelConfig::default(),
        projects: vec![project("p", None, None)],
    };
    let mut enable = draft(Scope::Project { slug: "p".into() });
    enable.enable = Some(true);
    assert_eq!(
        super::preview(&enable, &inputs),
        Err(SetupError::EnableIsGlobal)
    );
    let mut inherit = draft(Scope::Global);
    inherit.grants.fix = Some(Choice::Inherit);
    assert_eq!(
        super::preview(&inherit, &inputs),
        Err(SetupError::InheritIsProjectOnly)
    );
    let gone = draft(Scope::Project { slug: "x".into() });
    assert_eq!(
        super::preview(&gone, &inputs),
        Err(SetupError::UnknownProject)
    );
    let mut unreadable = inputs.clone();
    unreadable.projects[0].live.unreadable = Some(SetBy::Repo);
    assert_eq!(
        super::preview(&draft(Scope::Project { slug: "p".into() }), &unreadable),
        Err(SetupError::Unreadable { file: SetBy::Repo })
    );
    let mut partial = draft(Scope::Global);
    partial.stages = vec![StageChoice {
        stage: WorkStage::Build,
        to: Choice::Set(Level::Handle),
    }];
    assert_eq!(
        super::preview(&partial, &inputs),
        Err(SetupError::IncompleteSetup)
    );
}

#[test]
fn the_budget_is_every_projects_whole_and_within_its_bounds() {
    use serde_json::json;
    let inputs = SetupInputs {
        global: DoppelConfig {
            enabled: true,
            lifecycle: Some(Lifecycle::default()),
            ..DoppelConfig::default()
        },
        projects: vec![project("p", None, None)],
    };
    // As the frontend sends it.
    let set = |plan: serde_json::Value, cents: serde_json::Value| -> SetupDraft {
        serde_json::from_value(json!({
            "scope": { "kind": "global" },
            "planCeilingPercent": plan,
            "dailyBudgetCents": cents,
        }))
        .unwrap()
    };
    let review = |d: &SetupDraft, i: &SetupInputs| super::preview(d, i);

    // Listed apart from the settings, plan threshold first; `0` is no
    // limit, so a limit set where there was none lowers what doppel spends.
    let both = review(&set(json!(70), json!(500)), &inputs).unwrap();
    assert!(both.changes.is_empty());
    assert!(!both.unchanged);
    assert_eq!(
        both.budget,
        vec![
            BudgetChange {
                field: BudgetField::PlanCeilingPercent,
                from: 85,
                to: 70,
                direction: Direction::Lower,
            },
            BudgetChange {
                field: BudgetField::DailyBudgetCents,
                from: 0,
                to: 500,
                direction: Direction::Lower,
            },
        ]
    );
    // Each project's view after the save shows it; no decision changes.
    let after = Budget {
        plan_ceiling_percent: 70,
        daily_budget_cents: 500,
    };
    assert_eq!(both.projects[0].view.budget, after);
    assert!(both.projects[0].changed.is_empty());

    // Written, it changes those two and nothing else.
    let mut cfg = inputs.global.clone();
    apply_budget(&mut cfg, &both.budget);
    let mut expected = inputs.global.clone();
    expected.plan_ceiling_percent = 70;
    expected.daily_budget_cents = 500;
    assert_eq!(cfg, expected);
    assert_eq!(Budget::of(&cfg), after);

    // The edges hold; no threshold raises.
    let edges = review(&set(json!(0), json!(u32::MAX)), &inputs).unwrap();
    assert_eq!(edges.budget[0].direction, Direction::Raise);
    assert_eq!(edges.budget[1].to, u32::MAX);
    // `null`, or the values saved: nothing to save.
    assert!(
        review(&set(json!(null), json!(null)), &inputs)
            .unwrap()
            .unchanged
    );
    let same = review(&set(json!(85), json!(0)), &inputs).unwrap();
    assert!(same.unchanged && same.budget.is_empty());

    // Out of bounds, negative or not whole: refused, naming the field.
    let plan = SetupError::OutOfBounds {
        field: BudgetField::PlanCeilingPercent,
        min: 0,
        max: 100,
    };
    for bad in [json!(101), json!(-1), json!(12.5), json!(4_294_967_296_u64)] {
        let refused = review(&set(bad.clone(), json!(null)), &inputs);
        assert_eq!(refused, Err(plan.clone()), "{bad}");
    }
    let cents = SetupError::OutOfBounds {
        field: BudgetField::DailyBudgetCents,
        min: 0,
        max: u32::MAX,
    };
    for bad in [json!(4_294_967_296_u64), json!(-500), json!(310.5)] {
        let refused = review(&set(json!(null), bad.clone()), &inputs);
        assert_eq!(refused, Err(cents.clone()), "{bad}");
    }
    assert_eq!(
        plan.to_string(),
        "The plan threshold, in percent, takes a whole number from 0 to 100."
    );

    // A project's own exceptions never set it, not even to what it is.
    let mut own = draft(Scope::Project { slug: "p".into() });
    own.daily_budget_cents = Some(0.into());
    assert_eq!(review(&own, &inputs), Err(SetupError::BudgetIsGlobal));
    own.daily_budget_cents = None;
    own.plan_ceiling_percent = Some(85.into());
    assert_eq!(review(&own, &inputs), Err(SetupError::BudgetIsGlobal));

    // The revision covers the limits drafted and the ones saved.
    let rev = |d: &SetupDraft, i: &SetupInputs| review(d, i).unwrap().revision;
    let base = rev(&set(json!(70), json!(null)), &inputs);
    assert_ne!(base, rev(&set(json!(60), json!(null)), &inputs));
    let mut moved = inputs.clone();
    moved.global.daily_budget_cents = 100;
    assert_ne!(base, rev(&set(json!(70), json!(null)), &moved));
}

#[test]
fn a_key_that_does_not_read_is_named_rather_than_dropped() {
    let raw = "[doppel]\nfix = \"autoo\"\nresearch = \"auto\"\nresearch_web = \"no\"\n\
               max_open = 3\n[doppel.lifecycle]\nbuild = \"unknown\"\ntest = \"handle\"\n";
    assert_eq!(
        unreadable_keys(raw).unwrap(),
        vec!["research_web", "fix", "lifecycle.build"]
    );
    assert!(
        unreadable_keys("[doppel]\nfix = \"ask\"\n")
            .unwrap()
            .is_empty()
    );
    assert!(unreadable_keys("name = \"x\"\n").unwrap().is_empty());
    assert_eq!(unreadable_keys("doppel = 3\n").unwrap(), vec!["doppel"]);
    assert!(unreadable_keys("[doppel\n").is_err());
}

#[test]
fn the_ipc_shapes_are_camel_case_with_snake_case_values() {
    let parsed: SetupDraft = serde_json::from_value(serde_json::json!({
        "scope": { "kind": "project", "slug": "p" },
        "preset": "handle_it",
        "stages": [
            { "stage": "build", "to": { "set": "merge" } },
            { "stage": "release", "to": "inherit" }
        ],
        "grants": { "researchWeb": { "set": false }, "fix": "inherit" }
    }))
    .unwrap();
    assert_eq!(parsed.scope, Scope::Project { slug: "p".into() });
    assert_eq!(parsed.preset, Some(Preset::HandleIt));
    assert_eq!(parsed.stages[0].to, Choice::Set(Level::Merge));
    assert_eq!(parsed.stages[1].to, Choice::Inherit);
    assert_eq!(parsed.grants.research_web, Some(Choice::Set(false)));
    assert_eq!(parsed.grants.fix, Some(Choice::Inherit));
    assert_eq!(parsed.enable, None);

    let decision = Decision {
        action: Action::MergeFix,
        verdict: Verdict::Unavailable,
        reasons: vec![Reason {
            code: Code::NoIsolatedWorker,
            by: SetBy::Live,
            stage: None,
            caps: Verdict::Unavailable,
        }],
        with_worker: Some(Verdict::Automatic),
    };
    assert_eq!(
        serde_json::to_value(&decision).unwrap(),
        serde_json::json!({
            "action": "merge_fix",
            "verdict": "unavailable",
            "reasons": [{ "code": "no_isolated_worker", "by": "live", "caps": "unavailable" }],
            "withWorker": "automatic"
        })
    );
    let change = FieldChange {
        field: Field::Stage {
            stage: WorkStage::Build,
        },
        before: Slot {
            own: None,
            effective: Some(Val::Level(Level::Prepare)),
        },
        after: Slot {
            own: Some(Val::Bool(true)),
            effective: Some(Val::Autonomy(Autonomy::Auto)),
        },
        direction: Direction::Raise,
    };
    assert_eq!(
        serde_json::to_value(change).unwrap(),
        serde_json::json!({
            "field": { "kind": "stage", "stage": "build" },
            "before": { "own": null, "effective": "prepare" },
            "after": { "own": true, "effective": "auto" },
            "direction": "raise"
        })
    );
    assert_eq!(
        serde_json::to_value(SetupError::Unreadable { file: SetBy::Repo }).unwrap(),
        serde_json::json!({ "kind": "unreadable", "file": "repo" })
    );

    // The budget: the setup's `DoppelSetupBudget` names and units.
    let parsed: SetupDraft = serde_json::from_value(serde_json::json!({
        "scope": { "kind": "global" },
        "planCeilingPercent": 70,
        "dailyBudgetCents": 500
    }))
    .unwrap();
    assert_eq!(parsed.plan_ceiling_percent, Some(70.into()));
    assert_eq!(parsed.daily_budget_cents, Some(500.into()));
    assert_eq!(
        serde_json::to_value(Budget::of(&DoppelConfig::default())).unwrap(),
        serde_json::json!({ "planCeilingPercent": 85, "dailyBudgetCents": 0 })
    );
    let lowered = BudgetChange {
        field: BudgetField::DailyBudgetCents,
        from: 0,
        to: 500,
        direction: Direction::Lower,
    };
    assert_eq!(
        serde_json::to_value(lowered).unwrap(),
        serde_json::json!({
            "field": "dailyBudgetCents",
            "from": 0,
            "to": 500,
            "direction": "lower"
        })
    );
    assert_eq!(
        serde_json::to_value(SetupError::OutOfBounds {
            field: BudgetField::PlanCeilingPercent,
            min: 0,
            max: 100,
        })
        .unwrap(),
        serde_json::json!({
            "kind": "out_of_bounds",
            "field": "planCeilingPercent",
            "min": 0,
            "max": 100
        })
    );
    assert_eq!(
        serde_json::to_value(SetupError::BudgetIsGlobal).unwrap(),
        serde_json::json!({ "kind": "budget_is_global" })
    );
}
