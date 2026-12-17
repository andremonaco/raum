//! The fresh read and the reviewed saves on real files: a config root, a
//! project with its repository and its ledger in a temporary directory.

use std::path::PathBuf;

use raum_core::ConfigStore;
use raum_core::config::{Autonomy, DependabotMerge, DoppelConfig, Level, WorkStage};
use raum_core::doppel::policy::{
    Action, Budget, BudgetField, Choice, Code, Direction, Field, GrantDraft, Preset, Scope, SetBy,
    SetupDraft, SetupError, SetupPreview, SetupReceipt, StageChoice, Verdict,
};
use raum_core::doppel::{DoppelItem, ItemStatus, WATCH_CI};
use serde_json::json;

use super::{DoppelService, Now, apply_in, fix_hold, preview_in, read_in};

const SLUG: &str = "app";

struct World {
    _dir: tempfile::TempDir,
    store: ConfigStore,
    svc: DoppelService,
    /// The project's repository.
    root: PathBuf,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigStore::new(dir.path().join("config"));
    store.ensure_layout().unwrap();
    let root = dir.path().join(SLUG);
    std::fs::create_dir_all(&root).unwrap();
    let mut project = raum_core::project::project_with_defaults("App", root.clone());
    project.slug = SLUG.into();
    store.write_project(&project).unwrap();
    let svc = DoppelService::with_root(&dir.path().join("doppel"));
    World {
        _dir: dir,
        store,
        svc,
        root,
    }
}

impl World {
    fn global(&self, f: impl FnOnce(&mut DoppelConfig)) {
        let mut cfg = self.store.read_config().unwrap();
        f(&mut cfg.doppel);
        self.store.write_config(&cfg).unwrap();
    }

    fn config_toml(&self) -> PathBuf {
        self.store.root.join("config.toml")
    }

    fn project_toml(&self) -> PathBuf {
        self.store
            .root
            .join("projects")
            .join(SLUG)
            .join("project.toml")
    }

    /// Add `text` to the end of the project's own `project.toml`.
    fn own(&self, text: &str) {
        let mut raw = std::fs::read_to_string(self.project_toml()).unwrap();
        raw.push_str(text);
        std::fs::write(self.project_toml(), raw).unwrap();
    }

    fn card(&self, item: DoppelItem) {
        self.svc.mutate(SLUG, |ledger, _| {
            ledger.items.push(item);
            true
        });
    }

    fn pause(&self, paused: bool) {
        self.svc.mutate(SLUG, |ledger, _| {
            ledger.paused = paused;
            true
        });
    }

    fn read(&self) -> Now {
        read_in(&self.store, &self.svc, SLUG, true)
    }

    fn preview(&self, draft: &SetupDraft) -> Result<SetupPreview, SetupError> {
        preview_in(&self.store, &self.svc, draft, true)
    }

    fn apply(&self, draft: &SetupDraft, revision: &str) -> Result<SetupReceipt, SetupError> {
        apply_in(&self.store, &self.svc, draft, revision, true)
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

/// A draft of every project's settings with these limits, as the frontend
/// sends it (`null`: left as it is).
fn budget(plan: serde_json::Value, cents: serde_json::Value) -> SetupDraft {
    serde_json::from_value(json!({
        "scope": { "kind": "global" },
        "planCeilingPercent": plan,
        "dailyBudgetCents": cents,
    }))
    .unwrap()
}

fn this_project() -> Scope {
    Scope::Project { slug: SLUG.into() }
}

fn stage_to(stage: WorkStage, level: Level) -> Vec<StageChoice> {
    vec![StageChoice {
        stage,
        to: Choice::Set(level),
    }]
}

/// doppel on, set up with Handle it, investigations and fixes on their own.
fn handled(d: &mut DoppelConfig) {
    d.enabled = true;
    d.lifecycle = Some(Preset::HandleIt.levels());
    d.research = Autonomy::Auto;
    d.fix = Autonomy::Auto;
}

/// The file's bytes and when it was last written.
fn stamp(path: PathBuf) -> (Vec<u8>, std::time::SystemTime) {
    let written = std::fs::metadata(&path).unwrap().modified().unwrap();
    (std::fs::read(&path).unwrap(), written)
}

fn verdict(now: &Now, stage: WorkStage, action: Action) -> Verdict {
    now.view()
        .decision(Some(stage), action)
        .map(|d| d.verdict)
        .unwrap()
}

#[test]
fn a_save_after_anything_its_review_showed_changed_is_stale_and_writes_nothing() {
    let w = world();
    let first = SetupDraft {
        preset: Some(Preset::HandleIt),
        enable: Some(true),
        ..draft(Scope::Global)
    };

    // The global settings changed since the review. A first enable is a
    // draft until it is saved.
    let review = w.preview(&first).unwrap();
    assert!(!w.store.read_config().unwrap().doppel.enabled);
    w.global(|d| d.research_web = false);
    let config = stamp(w.config_toml());
    assert_eq!(w.apply(&first, &review.revision), Err(SetupError::Stale));
    assert_eq!(stamp(w.config_toml()), config);

    // The project's own file changed.
    let review = w.preview(&first).unwrap();
    w.own("\n[doppel]\nfix = \"off\"\n");
    assert_eq!(w.apply(&first, &review.revision), Err(SetupError::Stale));
    assert_eq!(stamp(w.config_toml()), config);

    // The project's switch in Settings → doppel.
    let review = w.preview(&first).unwrap();
    w.pause(true);
    assert_eq!(w.apply(&first, &review.revision), Err(SetupError::Stale));
    assert_eq!(stamp(w.config_toml()), config);

    // Reviewed again, it saves exactly what the review showed.
    let review = w.preview(&first).unwrap();
    let receipt = w.apply(&first, &review.revision).unwrap();
    assert!(!receipt.unchanged);
    assert_eq!(receipt.changes, review.changes);
    let saved = w.store.read_config().unwrap().doppel;
    assert!(saved.enabled);
    assert_eq!(saved.lifecycle, Some(Preset::HandleIt.levels()));
    assert!(!saved.research_web, "what the draft did not name stays");

    // A review of the project's own exceptions goes stale the same way.
    let own = SetupDraft {
        stages: stage_to(WorkStage::Build, Level::Prepare),
        ..draft(this_project())
    };
    let review = w.preview(&own).unwrap();
    w.own("research = \"off\"\n");
    let file = stamp(w.project_toml());
    assert_eq!(w.apply(&own, &review.revision), Err(SetupError::Stale));
    assert_eq!(stamp(w.project_toml()), file);
}

#[test]
fn an_unchanged_review_saves_nothing() {
    let w = world();
    w.global(handled);
    w.own("\n[doppel.lifecycle]\nbuild = \"prepare\"\n");

    let again = SetupDraft {
        preset: Some(Preset::HandleIt),
        ..draft(Scope::Global)
    };
    let config = stamp(w.config_toml());
    let review = w.preview(&again).unwrap();
    assert!(review.unchanged);
    assert!(review.changes.is_empty());
    assert!(w.apply(&again, &review.revision).unwrap().unchanged);
    assert_eq!(stamp(w.config_toml()), config);

    let same = SetupDraft {
        stages: stage_to(WorkStage::Build, Level::Prepare),
        ..draft(this_project())
    };
    let file = stamp(w.project_toml());
    let review = w.preview(&same).unwrap();
    assert!(review.unchanged);
    assert!(w.apply(&same, &review.revision).unwrap().unchanged);
    assert_eq!(stamp(w.project_toml()), file);
}

#[test]
fn a_revoked_fix_comes_back_only_when_restored_by_name_with_every_push_it_permits() {
    let w = world();
    w.global(|d| {
        handled(d);
        d.lifecycle = Some(Preset::GetItReady.levels());
        d.fix = Autonomy::Off;
    });

    // Handle it again: the stages rise, the revocation stays.
    let handle = SetupDraft {
        preset: Some(Preset::HandleIt),
        ..draft(Scope::Global)
    };
    let review = w.preview(&handle).unwrap();
    assert!(review.kept.contains(&Field::Fix));
    assert!(review.changes.iter().all(|c| c.field != Field::Fix));
    w.apply(&handle, &review.revision).unwrap();
    let now = w.read();
    assert_eq!(now.cfg.fix, Autonomy::Off);
    assert_eq!(
        verdict(&now, WorkStage::Build, Action::Push),
        Verdict::Unavailable
    );

    // Restored by name: the review names every stage it would push in.
    let restore = SetupDraft {
        grants: GrantDraft {
            fix: Some(Choice::Set(Autonomy::Auto)),
            ..GrantDraft::default()
        },
        ..draft(Scope::Global)
    };
    let review = w.preview(&restore).unwrap();
    let fix = review
        .changes
        .iter()
        .find(|c| c.field == Field::Fix)
        .unwrap();
    assert_eq!(fix.direction, Direction::Raise);
    let pushes: Vec<WorkStage> = review.projects[0]
        .widened
        .iter()
        .filter(|c| c.action == Action::Push)
        .filter_map(|c| c.stage)
        .collect();
    assert_eq!(
        pushes,
        [
            WorkStage::Build,
            WorkStage::Test,
            WorkStage::Release,
            WorkStage::Operate,
            WorkStage::Maintain,
        ]
    );
    w.apply(&restore, &review.revision).unwrap();
    assert_eq!(
        verdict(&w.read(), WorkStage::Build, Action::Push),
        Verdict::Automatic
    );
}

#[test]
fn settings_from_before_the_setup_grant_no_push_or_merge_and_a_save_adds_none() {
    let w = world();
    w.global(|d| {
        d.enabled = true;
        d.research = Autonomy::Auto;
        d.fix = Autonomy::Auto;
        d.auto_merge_dependabot = DependabotMerge::Patch;
    });
    let check = |now: &Now| {
        let view = now.view();
        for stage in WorkStage::ALL {
            for action in [Action::Push, Action::MergeFix] {
                let d = view.decision(Some(stage), action).unwrap();
                assert!(!d.verdict.on_its_own(), "{stage:?} {action:?}");
            }
        }
        // The merge range they chose stays theirs.
        assert!(
            view.decision(None, Action::MergeUpdates)
                .unwrap()
                .automatic()
        );
    };
    check(&w.read());

    let web = SetupDraft {
        grants: GrantDraft {
            research_web: Some(Choice::Set(false)),
            ..GrantDraft::default()
        },
        ..draft(Scope::Global)
    };
    let review = w.preview(&web).unwrap();
    assert_eq!(review.changes.len(), 1);
    w.apply(&web, &review.revision).unwrap();
    assert_eq!(w.store.read_config().unwrap().doppel.lifecycle, None);
    check(&w.read());
}

#[test]
fn a_committed_file_that_does_not_read_holds_everything_and_blocks_its_projects_save() {
    let w = world();
    w.global(handled);
    assert_eq!(
        verdict(&w.read(), WorkStage::Build, Action::Fix),
        Verdict::Automatic
    );
    let own = SetupDraft {
        stages: stage_to(WorkStage::Build, Level::Prepare),
        ..draft(this_project())
    };
    for text in [
        "[doppel\nfix = \"auto\"\n",
        "[doppel]\nfix = \"sometimes\"\n",
    ] {
        std::fs::write(w.root.join(".raum.toml"), text).unwrap();
        let now = w.read();
        assert_eq!(now.input.live.unreadable, Some(SetBy::Repo), "{text}");
        for stage in now.view().stages {
            for d in stage.decisions {
                assert!(!d.automatic());
                assert!(
                    d.reasons
                        .iter()
                        .any(|r| r.code == Code::Unreadable && r.by == SetBy::Repo)
                );
            }
        }
        assert_eq!(
            w.preview(&own),
            Err(SetupError::Unreadable { file: SetBy::Repo })
        );
        // Every project's review still reads, and shows the hold there.
        assert!(w.preview(&draft(Scope::Global)).is_ok());
    }
    std::fs::remove_file(w.root.join(".raum.toml")).unwrap();
    assert_eq!(
        verdict(&w.read(), WorkStage::Build, Action::Fix),
        Verdict::Automatic
    );
}

#[test]
fn a_project_save_writes_only_its_own_keys_and_keeps_the_rest_of_its_file() {
    let w = world();
    w.global(handled);
    w.own("\n# mine, keep it\n[doppel]\nfix = \"ask\"\n");
    let own = SetupDraft {
        stages: stage_to(WorkStage::Test, Level::Prepare),
        grants: GrantDraft {
            fix: Some(Choice::Inherit),
            ..GrantDraft::default()
        },
        ..draft(this_project())
    };
    let review = w.preview(&own).unwrap();
    assert_eq!(review.projects.len(), 1);
    let config = stamp(w.config_toml());
    w.apply(&own, &review.revision).unwrap();

    assert!(
        std::fs::read_to_string(w.project_toml())
            .unwrap()
            .contains("# mine, keep it")
    );
    assert_eq!(stamp(w.config_toml()), config, "one scope per save");
    let project = w.store.read_project(SLUG).unwrap().unwrap();
    let overlay = project.doppel.unwrap();
    assert_eq!(overlay.fix, None);
    assert_eq!(overlay.lifecycle.and_then(|l| l.test), Some(Level::Prepare));
    let now = w.read();
    assert_eq!(
        now.cfg.fix,
        Autonomy::Auto,
        "it follows every project's again"
    );
    assert_eq!(now.sources.fix, SetBy::Global);
    assert_eq!(now.cfg.level(WorkStage::Test), Some(Level::Prepare));
    assert_eq!(now.sources.stage(WorkStage::Test), Some(SetBy::Project));

    // No other project's file, nor any outside the store.
    for slug in ["nope", "../app"] {
        let elsewhere = SetupDraft {
            stages: stage_to(WorkStage::Test, Level::Tell),
            ..draft(Scope::Project { slug: slug.into() })
        };
        assert_eq!(w.preview(&elsewhere), Err(SetupError::UnknownProject));
    }
}

#[test]
fn a_fix_doppel_would_start_goes_by_the_card_and_the_files_as_they_read_now() {
    let w = world();
    w.global(handled);
    let card = |id: &str| DoppelItem {
        id: id.into(),
        status: ItemStatus::Open,
        watch: Some(WATCH_CI.into()),
        ..DoppelItem::default()
    };
    w.card(card("c1"));
    w.card(DoppelItem {
        outside_input: true,
        ..card("c2")
    });
    assert_eq!(fix_hold(&w.read(), "c1"), None);
    assert_eq!(
        fix_hold(&w.read(), "gone").as_deref(),
        Some("the card is gone")
    );
    assert_eq!(
        fix_hold(&w.read(), "c2").as_deref(),
        Some("it came from text written outside the project")
    );
    let without = read_in(&w.store, &w.svc, SLUG, false);
    assert!(
        fix_hold(&without, "c1")
            .unwrap()
            .contains("no installed agent")
    );

    w.pause(true);
    assert_eq!(
        fix_hold(&w.read(), "c1").as_deref(),
        Some("doppel is paused here (your answer in this project)")
    );
    w.pause(false);

    std::fs::write(w.root.join(".raum.toml"), "[doppel]\nfix = \"off\"\n").unwrap();
    assert_eq!(
        fix_hold(&w.read(), "c1").as_deref(),
        Some("fixes are switched off (the repository's .raum.toml)")
    );
    std::fs::remove_file(w.root.join(".raum.toml")).unwrap();

    w.own("\n[doppel]\nfix = \"ask\"\n");
    assert_eq!(
        fix_hold(&w.read(), "c1").as_deref(),
        Some("fixes wait for a click (this project's own setting)")
    );
}

#[test]
fn a_budget_save_changes_its_two_limits_and_keeps_every_other_setting() {
    let w = world();
    // Settings from before the setup, with what a save must keep: other
    // doppel settings, other sections, a table this version does not know.
    let mut cfg = w.store.read_config().unwrap();
    cfg.onboarded = true;
    cfg.doppel.enabled = true;
    cfg.doppel.fix = Autonomy::Auto;
    cfg.doppel.heartbeat_minutes = 7;
    cfg.doppel.daily_run_cap = 3;
    cfg.doppel.instructions = vec!["Keep it short.".into()];
    w.store.write_config(&cfg).unwrap();
    let mut raw = std::fs::read_to_string(w.config_toml()).unwrap();
    raw.push_str("\n[future]\nkept = true\n");
    std::fs::write(w.config_toml(), raw).unwrap();
    let before = w.store.read_config().unwrap();
    assert!(before.unknown.contains_key("future"));
    assert_eq!(before.doppel.lifecycle, None);
    let was = Budget {
        plan_ceiling_percent: 85,
        daily_budget_cents: 0,
    };
    assert_eq!(w.read().view().budget, was);

    let limits = budget(json!(70), json!(500));
    let config = stamp(w.config_toml());
    let review = w.preview(&limits).unwrap();
    assert!(!review.unchanged);
    assert!(review.changes.is_empty());
    let listed: Vec<(BudgetField, u32, u32, Direction)> = review
        .budget
        .iter()
        .map(|c| (c.field, c.from, c.to, c.direction))
        .collect();
    assert_eq!(
        listed,
        [
            (BudgetField::PlanCeilingPercent, 85, 70, Direction::Lower),
            (BudgetField::DailyBudgetCents, 0, 500, Direction::Lower),
        ]
    );
    let after = Budget {
        plan_ceiling_percent: 70,
        daily_budget_cents: 500,
    };
    assert_eq!(review.projects[0].view.budget, after);
    assert!(review.projects[0].changed.is_empty());
    // A review writes nothing.
    assert_eq!(stamp(w.config_toml()), config);
    assert_eq!(w.read().view().budget, was);

    let receipt = w.apply(&limits, &review.revision).unwrap();
    assert!(!receipt.unchanged);
    assert!(receipt.changes.is_empty());
    assert_eq!(receipt.budget, review.budget);

    // Exactly the two limits changed; every other key reads as it did, and
    // a budget alone does not set the stages up.
    let mut expected = before;
    expected.doppel.plan_ceiling_percent = 70;
    expected.doppel.daily_budget_cents = 500;
    assert_eq!(w.store.read_config().unwrap(), expected);
    // What every surface reads now.
    assert_eq!(w.read().view().budget, after);
}

#[test]
fn a_budget_save_goes_stale_refuses_what_is_out_of_bounds_and_is_every_projects() {
    let w = world();
    w.global(handled);
    let limits = budget(json!(70), json!(500));

    // Another save of a limit since the review.
    let review = w.preview(&limits).unwrap();
    w.global(|d| d.daily_budget_cents = 200);
    let config = stamp(w.config_toml());
    assert_eq!(w.apply(&limits, &review.revision), Err(SetupError::Stale));
    assert_eq!(stamp(w.config_toml()), config);
    // Reviewed again, it starts from the limit saved now.
    let review = w.preview(&limits).unwrap();
    assert_eq!(review.budget[1].from, 200);
    w.apply(&limits, &review.revision).unwrap();

    // The same limits again, or none named: nothing to save.
    let config = stamp(w.config_toml());
    for same in [
        limits,
        budget(json!(null), json!(null)),
        draft(Scope::Global),
    ] {
        let review = w.preview(&same).unwrap();
        assert!(review.unchanged);
        assert!(review.budget.is_empty());
        let receipt = w.apply(&same, &review.revision).unwrap();
        assert!(receipt.unchanged);
        assert!(receipt.budget.is_empty());
    }
    assert_eq!(stamp(w.config_toml()), config);

    // Not a whole number within its bounds: refused, by the review and by
    // the save.
    let plan = BudgetField::PlanCeilingPercent;
    let cents = BudgetField::DailyBudgetCents;
    let one = |field: BudgetField, value: serde_json::Value| match field {
        BudgetField::PlanCeilingPercent => budget(value, json!(null)),
        BudgetField::DailyBudgetCents => budget(json!(null), value),
    };
    for (field, most, value) in [
        (plan, 100, json!(101)),
        (plan, 100, json!(-1)),
        (plan, 100, json!(70.5)),
        (cents, u32::MAX, json!(4_294_967_296_u64)),
        (cents, u32::MAX, json!(-500)),
        (cents, u32::MAX, json!(12.5)),
    ] {
        let bad = one(field, value);
        let refused = SetupError::OutOfBounds {
            field,
            min: 0,
            max: most,
        };
        assert_eq!(w.preview(&bad), Err(refused.clone()));
        assert_eq!(w.apply(&bad, "any"), Err(refused));
    }
    assert_eq!(stamp(w.config_toml()), config);

    // A project's own exceptions do not set every project's limits, not
    // even to what they are.
    let file = stamp(w.project_toml());
    let own_limit = SetupDraft {
        daily_budget_cents: Some(500_u32.into()),
        ..draft(this_project())
    };
    let own_stage_and_limit = SetupDraft {
        stages: stage_to(WorkStage::Build, Level::Prepare),
        plan_ceiling_percent: Some(85_u32.into()),
        ..draft(this_project())
    };
    for own in [own_limit, own_stage_and_limit] {
        assert_eq!(w.preview(&own), Err(SetupError::BudgetIsGlobal));
        assert_eq!(w.apply(&own, "any"), Err(SetupError::BudgetIsGlobal));
    }
    assert_eq!(stamp(w.project_toml()), file);
    assert_eq!(stamp(w.config_toml()), config);
    assert_eq!(
        w.read().view().budget,
        Budget {
            plan_ceiling_percent: 70,
            daily_budget_cents: 500,
        }
    );
}

#[test]
fn one_save_of_every_projects_settings_carries_its_stages_and_its_limits() {
    let w = world();
    w.global(|d| {
        handled(d);
        d.daily_budget_cents = 500;
    });
    let both = SetupDraft {
        stages: stage_to(WorkStage::Build, Level::Prepare),
        plan_ceiling_percent: Some(90_u32.into()),
        daily_budget_cents: Some(0_u32.into()),
        ..draft(Scope::Global)
    };
    let review = w.preview(&both).unwrap();
    assert_eq!(review.changes.len(), 1);
    assert_eq!(
        review.changes[0].field,
        Field::Stage {
            stage: WorkStage::Build,
        }
    );
    // A higher threshold, and no limit at all: doppel may spend more.
    let listed: Vec<(BudgetField, u32, Direction)> = review
        .budget
        .iter()
        .map(|c| (c.field, c.to, c.direction))
        .collect();
    assert_eq!(
        listed,
        [
            (BudgetField::PlanCeilingPercent, 90, Direction::Raise),
            (BudgetField::DailyBudgetCents, 0, Direction::Raise),
        ]
    );

    let receipt = w.apply(&both, &review.revision).unwrap();
    assert!(!receipt.unchanged);
    assert_eq!(
        (receipt.changes, receipt.budget),
        (review.changes, review.budget)
    );
    let saved = w.store.read_config().unwrap().doppel;
    assert_eq!(saved.level(WorkStage::Build), Some(Level::Prepare));
    assert_eq!(saved.fix, Autonomy::Auto);
    assert_eq!(
        (saved.plan_ceiling_percent, saved.daily_budget_cents),
        (90, 0)
    );
    assert_eq!(
        w.read().view().budget,
        Budget {
            plan_ceiling_percent: 90,
            daily_budget_cents: 0,
        }
    );
}
