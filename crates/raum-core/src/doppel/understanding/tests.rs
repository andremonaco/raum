use super::*;
use crate::doppel::model::Ledger;

fn slot(kind: &str) -> &'static Slot {
    parse_slot(kind).unwrap_or_else(|| panic!("no slot {kind}"))
}

fn file_at(path: &str, line: u32, quote: &str, blob: &str) -> Cite {
    Cite::File {
        path: path.into(),
        line,
        quote: quote.into(),
        blob: blob.into(),
    }
}

fn file(path: &str, line: u32) -> Cite {
    file_at(path, line, "quoted words", "b1")
}

fn chat() -> Cite {
    Cite::Chat {
        harness: "Claude Code".into(),
        at_ms: 1,
    }
}

fn draft(kind: &str, text: &str, cites: Vec<Cite>) -> EntryDraft {
    EntryDraft {
        slot: slot(kind),
        text: text.into(),
        absent: false,
        cites,
        part: None,
    }
}

fn absent(kind: &str, text: &str, cites: Vec<Cite>) -> EntryDraft {
    EntryDraft {
        absent: true,
        ..draft(kind, text, cites)
    }
}

fn part(provider: &str, name: &str) -> Part {
    Part {
        provider: provider.into(),
        name: name.into(),
        ..Part::default()
    }
}

fn scoped(provider: &str, name: &str, scope: &[(&str, &str)]) -> Part {
    Part {
        scope: scope
            .iter()
            .map(|(k, v)| {
                (
                    (*k).to_string(),
                    ScopeValue {
                        value: (*v).to_string(),
                        from: ScopeFrom::File {
                            path: "infra/main.bicep".into(),
                            line: 3,
                        },
                    },
                )
            })
            .collect(),
        ..part(provider, name)
    }
}

fn with_part(kind: &str, p: Part, cites: Vec<Cite>) -> EntryDraft {
    EntryDraft {
        part: Some(p),
        ..draft(kind, "it runs there", cites)
    }
}

fn marker(path: &str, provider: Option<&'static str>, slot: &'static str) -> Marker {
    Marker {
        path: path.into(),
        line: 4,
        word: "word",
        provider,
        slot,
    }
}

fn hints_with(stage: LifeStage, markers: Vec<Marker>) -> Hints {
    Hints {
        markers: BTreeMap::from([(stage, markers)]),
        ..Hints::default()
    }
}

const MODEL: Origin = Origin::ModelFromProject;
const CODE: Origin = Origin::ObservedByCode;
const DEV: Origin = Origin::DeveloperTyped;

#[test]
fn slots_cover_every_stage_and_keys_are_unique() {
    assert_eq!(SLOTS.len(), 25);
    for stage in LifeStage::ALL {
        assert!(
            SLOTS.iter().any(|s| s.stage == stage && s.required),
            "{stage:?} has no required slot"
        );
        assert_eq!(LifeStage::parse(stage.key()), Some(stage));
    }
    let kinds: BTreeSet<String> = SLOTS.iter().map(Slot::kind).collect();
    assert_eq!(kinds.len(), SLOTS.len());
    for s in SLOTS {
        assert_eq!(parse_slot(&s.kind()), Some(s));
        assert!(!s.asks.is_empty());
    }
    // In stage order.
    assert!(SLOTS.windows(2).all(|w| w[0].stage <= w[1].stage));
    assert_eq!(parse_slot("deploy.nowhere"), None);
    assert_eq!(parse_slot("targets"), None);
    assert!(LifeStage::Deploy.is_operate() && LifeStage::Observe.is_operate());
    assert!(!LifeStage::Release.is_operate());
    assert_eq!(LifeStage::Observe.label(), "How it is watched");
}

#[test]
fn providers_fit_their_slots() {
    let keys: BTreeSet<&str> = PROVIDERS.iter().map(|p| p.key).collect();
    assert_eq!(keys.len(), PROVIDERS.len());
    for p in PROVIDERS {
        assert!(!p.slots.is_empty(), "{}", p.key);
        for kind in p.slots {
            assert!(
                slot(kind).part,
                "{} fits {kind}, which takes no part",
                p.key
            );
        }
    }
    let mut model = Understanding::default();
    let fly_watched = with_part(
        "observe.monitoring",
        part("fly", "raum-web"),
        vec![file("fly.toml", 1)],
    );
    assert_eq!(model.add(fly_watched, MODEL, 1), Err(Refusal::Invalid));
    let unknown = with_part(
        "deploy.targets",
        part("bluehost", "raum-web"),
        vec![file("x", 1)],
    );
    assert_eq!(model.add(unknown, MODEL, 1), Err(Refusal::Invalid));
    let not_a_part_slot = EntryDraft {
        part: Some(part("fly", "raum-web")),
        ..draft("deploy.pipeline", "flyctl deploy", vec![file("x", 1)])
    };
    assert_eq!(model.add(not_a_part_slot, MODEL, 1), Err(Refusal::Invalid));
    let fly = with_part(
        "deploy.targets",
        part("fly", "raum-web"),
        vec![file("fly.toml", 1)],
    );
    assert!(model.add(fly, MODEL, 1).is_ok());
}

#[test]
fn a_model_entry_needs_a_cite() {
    let mut model = Understanding::default();
    for origin in [MODEL, Origin::ModelFromOutsideText, Origin::Unknown] {
        assert_eq!(
            model.add(draft("product.what", "A terminal", vec![]), origin, 1),
            Err(Refusal::NoEvidence)
        );
    }
    let typed = draft("product.what", "A terminal", vec![Cite::Message { seq: 3 }]);
    assert!(model.add(typed, DEV, 1).is_ok());
    assert_eq!(
        model.add(draft("product.what", "  \n ", vec![file("x", 1)]), MODEL, 1),
        Err(Refusal::Empty)
    );
}

#[test]
fn entry_text_is_redacted_and_clipped() {
    let mut model = Understanding::default();
    let secret = "sk-ant-api03-abcdefghijklmnop1234";
    let id = model
        .add(
            draft(
                "security.secrets",
                &format!("The key\n is {secret} in .env"),
                vec![file(".github/workflows/ci.yml", 9)],
            ),
            MODEL,
            1,
        )
        .unwrap();
    let text = &model.entry(&id).unwrap().text;
    assert!(!text.contains(secret), "{text}");
    assert!(!text.contains('\n'));
    let id = model
        .add(
            draft(
                "product.what",
                &"word ".repeat(100),
                vec![file("README.md", 1)],
            ),
            MODEL,
            1,
        )
        .unwrap();
    let text = &model.entry(&id).unwrap().text;
    assert_eq!(text.chars().count(), MAX_ENTRY_CHARS);
    assert!(text.ends_with('…'));
}

#[test]
fn the_same_entry_twice_keeps_its_id_and_takes_the_better_origin() {
    let mut model = Understanding::default();
    let first = model
        .add(
            draft(
                "stack.languages",
                "Rust (Cargo.toml)",
                vec![file("Cargo.toml", 1)],
            ),
            MODEL,
            10,
        )
        .unwrap();
    let again = model
        .add(
            draft(
                "stack.languages",
                "rust, Cargo.toml",
                vec![Cite::Message { seq: 4 }],
            ),
            DEV,
            20,
        )
        .unwrap();
    assert_eq!(first, again);
    assert_eq!(model.entries.len(), 1);
    let entry = model.entry(&first).unwrap();
    assert_eq!(entry.origin, DEV);
    assert_eq!(entry.cites.len(), 2);
    assert_eq!((entry.at_ms, entry.seen_ms), (10, 20));
    // A model saying it again never lowers it.
    model
        .add(
            draft(
                "stack.languages",
                "Rust (Cargo.toml)",
                vec![file("Cargo.toml", 1)],
            ),
            MODEL,
            30,
        )
        .unwrap();
    let entry = model.entry(&first).unwrap();
    assert_eq!(entry.origin, DEV);
    assert_eq!(entry.text, "rust, Cargo.toml");
    assert_eq!(entry.cites.len(), 2);
    assert_eq!(entry.seen_ms, 30);
}

#[test]
fn a_full_slot_drops_the_oldest_model_entry_never_the_developers() {
    let mut model = Understanding::default();
    let msg = || vec![Cite::Message { seq: 1 }];
    let dev = model
        .add(draft("product.what", "developer said", msg()), DEV, 0)
        .unwrap();
    let code = model
        .add(
            draft("product.what", "code saw", vec![file("a", 1)]),
            CODE,
            1,
        )
        .unwrap();
    let oldest = model
        .add(
            draft("product.what", "model one", vec![file("a", 1)]),
            MODEL,
            2,
        )
        .unwrap();
    model
        .add(
            draft("product.what", "model two", vec![file("a", 1)]),
            MODEL,
            3,
        )
        .unwrap();
    model
        .add(
            draft("product.what", "model three", vec![file("a", 1)]),
            MODEL,
            4,
        )
        .unwrap();
    assert_eq!(model.entries.len(), MAX_PER_SLOT);
    assert!(model.entry(&oldest).is_none());
    assert!(model.entry(&dev).is_some() && model.entry(&code).is_some());

    let mut kept = Understanding::default();
    for n in 0..MAX_PER_SLOT {
        kept.add(draft("product.what", &format!("said {n}"), msg()), DEV, 0)
            .unwrap();
    }
    assert_eq!(
        kept.add(draft("product.what", "model", vec![file("a", 1)]), MODEL, 5),
        Err(Refusal::Full)
    );
    assert_eq!(kept.entries.len(), MAX_PER_SLOT);
}

#[test]
fn forget_entry_follows_origin() {
    let mut model = Understanding::default();
    let dev = model
        .add(
            draft("product.users", "Only me", vec![Cite::Message { seq: 1 }]),
            DEV,
            1,
        )
        .unwrap();
    let code = model
        .add(
            draft(
                "dependencies.ecosystems",
                "cargo",
                vec![file("Cargo.lock", 1)],
            ),
            CODE,
            1,
        )
        .unwrap();
    let by_model = model
        .add(
            draft("product.what", "A terminal", vec![file("README.md", 1)]),
            MODEL,
            1,
        )
        .unwrap();

    assert_eq!(model.forget_entry(&dev, MODEL, 2), Err(Refusal::Protected));
    assert_eq!(model.forget_entry(&code, MODEL, 2), Err(Refusal::Protected));
    assert_eq!(model.forget_entry(&dev, CODE, 2), Err(Refusal::Protected));
    assert_eq!(
        model.forget_entry(&by_model, CODE, 2),
        Err(Refusal::Protected)
    );
    assert_eq!(
        model.forget_entry("u000000", DEV, 2),
        Err(Refusal::NotFound)
    );

    let change = model.forget_entry(&code, CODE, 2).unwrap();
    assert!(change.after.is_none() && change.before.is_some());
    assert!(model.rejected.is_empty(), "code forgetting records nothing");
    model.forget_entry(&by_model, MODEL, 2).unwrap();
    assert!(model.rejected.is_empty());

    let change = model.forget_entry(&dev, Origin::DeveloperClick, 3).unwrap();
    assert_eq!(change.target, dev);
    assert!(model.entries.is_empty());
    assert_eq!(model.rejected[&dev].slot, "product.users");
    assert_eq!(model.rejected[&dev].at_ms, 3);
}

#[test]
fn scope_keeps_only_the_providers_keys_and_charset_values() {
    let mut model = Understanding::default();
    let web = scoped(
        "azure_web_app",
        "raum-web",
        &[("resource_group", "rg-web"), ("namespace", "prod")],
    );
    let id = model
        .add(
            with_part("deploy.targets", web, vec![file("infra/main.bicep", 3)]),
            MODEL,
            1,
        )
        .unwrap();
    let scope = &model.entry(&id).unwrap().part.as_ref().unwrap().scope;
    assert_eq!(scope.keys().collect::<Vec<_>>(), ["resource_group"]);

    let insights = scoped(
        "app_insights",
        "web-ai",
        &[("resource_group", "rg; rm -rf /"), ("role", "api")],
    );
    let id = model
        .add(
            with_part(
                "observe.monitoring",
                insights,
                vec![file("infra/main.bicep", 3)],
            ),
            MODEL,
            1,
        )
        .unwrap();
    let scope = &model.entry(&id).unwrap().part.as_ref().unwrap().scope;
    assert_eq!(scope.keys().collect::<Vec<_>>(), ["role"]);

    let bad_name = with_part(
        "deploy.targets",
        part("fly", "web app"),
        vec![file("fly.toml", 1)],
    );
    assert_eq!(model.add(bad_name, MODEL, 1), Err(Refusal::Invalid));

    assert!(scope_value_ok("rg-web_01.prod/a:b"));
    assert!(scope_value_ok(&"a".repeat(80)));
    for bad in ["", "-rg", ".rg", "rg web", "rg;x", "rg$x", &"a".repeat(81)] {
        assert!(!scope_value_ok(bad), "{bad}");
    }
}

#[test]
fn part_ref_is_verified_only_when_name_and_scope_come_from_files_lookups_or_the_owner() {
    let mut model = Understanding::default();
    let from_file = model
        .add(
            with_part(
                "deploy.targets",
                part("fly", "raum-web"),
                vec![file("fly.toml", 1)],
            ),
            MODEL,
            1,
        )
        .unwrap();
    let from_chat = model
        .add(
            with_part("deploy.targets", part("heroku", "raum-api"), vec![chat()]),
            MODEL,
            1,
        )
        .unwrap();
    let mut said = part("sentry", "web");
    said.scope.insert(
        "x".into(),
        ScopeValue {
            value: "y".into(),
            from: ScopeFrom::Lookup { at_ms: 1 },
        },
    );
    let change = model
        .note_from_owner("observe.monitoring", "Sentry project web", Some(said), 9, 2)
        .unwrap();
    let from_owner = change.target;
    let stale = model
        .add(
            with_part(
                "deploy.registry",
                part("ghcr", "raum"),
                vec![file("ci.yml", 4)],
            ),
            MODEL,
            1,
        )
        .unwrap();
    model
        .entries
        .iter_mut()
        .find(|e| e.id == stale)
        .unwrap()
        .stale = true;

    let verified = |id: &str| {
        model
            .parts()
            .into_iter()
            .find(|p| p.id == id)
            .map(|p| p.verified)
    };
    assert_eq!(verified(&from_file), Some(true));
    assert_eq!(verified(&from_chat), Some(false));
    assert_eq!(verified(&from_owner), Some(true));
    assert_eq!(verified(&stale), Some(false));
    let refs = model.parts();
    let fly = refs.iter().find(|p| p.id == from_file).unwrap();
    assert_eq!(
        (fly.stage, fly.provider, fly.name),
        (LifeStage::Deploy, "fly", "raum-web")
    );
    assert_eq!(
        model.part_line(&from_file).as_deref(),
        Some("Fly.io app `raum-web` (fly.toml:1)")
    );
    assert_eq!(
        model.part_line(&from_owner).as_deref(),
        Some("Sentry `web` (you said so)")
    );
    assert_eq!(
        model.part_line(&from_chat).as_deref(),
        Some("Heroku app `raum-api`")
    );
}

#[test]
fn slot_states() {
    let targets = slot("deploy.targets");
    let what = slot("product.what");
    let state =
        |model: &Understanding, slot: &Slot, hints: &Hints| model.slot_state(slot, hints, 100);
    let none = Hints::default();
    let one = |d: EntryDraft, origin: Origin| {
        let mut m = Understanding::default();
        m.add(d, origin, 1).unwrap();
        m
    };

    // Filled: a file cite, the developer's words, or code.
    let filled = one(
        draft("product.what", "A terminal", vec![file("README.md", 1)]),
        MODEL,
    );
    assert_eq!(state(&filled, what, &none), SlotState::Filled);
    let said = one(
        draft("product.what", "A terminal", vec![Cite::Message { seq: 1 }]),
        DEV,
    );
    assert_eq!(state(&said, what, &none), SlotState::Filled);
    let code = one(draft("product.what", "A terminal", vec![chat()]), CODE);
    assert_eq!(state(&code, what, &none), SlotState::Filled);

    // Absent: only absent entries, each written down.
    let lib = one(
        absent(
            "deploy.targets",
            "A library; nothing is deployed",
            vec![file("README.md", 2)],
        ),
        MODEL,
    );
    assert_eq!(state(&lib, targets, &none), SlotState::Absent);

    // Thin: only a chat, stale, or from outside text.
    let chat_only = one(draft("product.what", "A terminal", vec![chat()]), MODEL);
    assert_eq!(state(&chat_only, what, &none), SlotState::Thin);
    let mut stale = filled.clone();
    stale.entries[0].stale = true;
    assert_eq!(state(&stale, what, &none), SlotState::Thin);
    let outside = one(
        draft("product.what", "A terminal", vec![file("README.md", 1)]),
        Origin::ModelFromOutsideText,
    );
    assert_eq!(state(&outside, what, &none), SlotState::Thin);
    let absent_from_chat = one(
        absent("deploy.targets", "Not deployed", vec![chat()]),
        MODEL,
    );
    assert_eq!(state(&absent_from_chat, targets, &none), SlotState::Thin);

    // Contradictory: absent next to present.
    let mut both = lib.clone();
    both.add(
        with_part(
            "deploy.targets",
            part("fly", "raum-web"),
            vec![file("fly.toml", 1)],
        ),
        MODEL,
        2,
    )
    .unwrap();
    assert_eq!(state(&both, targets, &none), SlotState::Contradictory);
    // Absent while a marker says otherwise.
    let deploy_marker = hints_with(
        LifeStage::Deploy,
        vec![marker(
            ".github/workflows/deploy.yml",
            Some("azure_web_app"),
            "targets",
        )],
    );
    assert_eq!(
        state(&lib, targets, &deploy_marker),
        SlotState::Contradictory
    );
    // An absent deploy while deployments are seen.
    let deploying = Hints {
        deployments_seen: true,
        ..Hints::default()
    };
    assert_eq!(state(&lib, targets, &deploying), SlotState::Contradictory);
    assert_eq!(
        state(&lib, slot("release.process"), &deploying),
        SlotState::Empty
    );
    // One part with two values for one scope key.
    let mut scopes = Understanding::default();
    for (kind, rg) in [("observe.monitoring", "rg-a"), ("observe.logs", "rg-b")] {
        scopes
            .add(
                with_part(
                    kind,
                    scoped("app_insights", "web-ai", &[("resource_group", rg)]),
                    vec![file("infra/main.bicep", 3)],
                ),
                MODEL,
                1,
            )
            .unwrap();
    }
    assert_eq!(
        state(&scopes, slot("observe.monitoring"), &none),
        SlotState::Contradictory
    );
    assert_eq!(
        state(&scopes, slot("observe.logs"), &none),
        SlotState::Contradictory
    );

    // Missed: a marker names a provider no part in the slot has.
    let insights_marker = hints_with(
        LifeStage::Observe,
        vec![marker(
            "appsettings.json",
            Some("app_insights"),
            "monitoring",
        )],
    );
    let sentry = one(
        with_part(
            "observe.monitoring",
            part("sentry", "web"),
            vec![file("sentry.ts", 1)],
        ),
        MODEL,
    );
    let monitoring = slot("observe.monitoring");
    assert_eq!(
        state(&sentry, monitoring, &insights_marker),
        SlotState::Missed {
            provider: "app_insights".into(),
            path: "appsettings.json".into()
        }
    );
    let empty = Understanding::default();
    assert!(matches!(
        state(&empty, monitoring, &insights_marker),
        SlotState::Missed { .. }
    ));
    // A marker without a provider, or in a slot that takes no part, misses nothing.
    let alerts_marker = hints_with(
        LifeStage::Observe,
        vec![marker("main.bicep", None, "monitoring")],
    );
    assert_eq!(
        state(&sentry, monitoring, &alerts_marker),
        SlotState::Filled
    );

    // Unread, then Empty.
    let unread = Hints {
        unread: BTreeSet::from([LifeStage::Product]),
        ..Hints::default()
    };
    assert_eq!(state(&empty, what, &unread), SlotState::Unread);
    assert_eq!(state(&empty, what, &none), SlotState::Empty);
}

#[test]
fn requirements_switch_off_when_targets_or_release_are_absent() {
    let none = Hints::default();
    let kinds = |model: &Understanding, hints: &Hints| -> Vec<String> {
        model.gaps(hints, 1).iter().map(|g| g.slot.kind()).collect()
    };
    let empty = Understanding::default();
    let all = kinds(&empty, &none);
    for kind in [
        "deploy.targets",
        "deploy.pipeline",
        "observe.monitoring",
        "release.versioning",
        "release.process",
    ] {
        assert!(all.contains(&kind.to_string()), "{kind} in {all:?}");
    }
    // Only required slots are gaps when nothing is there.
    assert!(!all.contains(&"deploy.environments".to_string()));
    assert_eq!(all.len(), SLOTS.iter().filter(|s| s.required).count());

    let mut model = Understanding::default();
    model
        .add(
            absent(
                "deploy.targets",
                "A library, never deployed",
                vec![file("README.md", 1)],
            ),
            MODEL,
            1,
        )
        .unwrap();
    model
        .add(
            absent(
                "release.process",
                "Never released",
                vec![file("README.md", 2)],
            ),
            MODEL,
            1,
        )
        .unwrap();
    let left = kinds(&model, &none);
    for kind in [
        "deploy.targets",
        "deploy.pipeline",
        "observe.monitoring",
        "release.versioning",
        "release.process",
    ] {
        assert!(!left.contains(&kind.to_string()), "{kind} in {left:?}");
    }
    assert!(left.contains(&"product.what".to_string()));

    // Files that show monitoring keep observe required.
    let watched = hints_with(
        LifeStage::Observe,
        vec![marker("main.bicep", None, "alerts")],
    );
    let left = kinds(&model, &watched);
    assert!(left.contains(&"observe.monitoring".to_string()), "{left:?}");
    assert!(!left.contains(&"deploy.pipeline".to_string()));
}

#[test]
fn gap_lines_are_exact() {
    let targets = slot("deploy.targets");
    let cases = [
        (SlotState::Empty, "I could not find where it runs."),
        (
            SlotState::Unread,
            "I did not get to read everything about where it runs.",
        ),
        (
            SlotState::Thin,
            "I am not sure about where it runs: I only saw it in a chat or in a file that has \
             changed.",
        ),
        (
            SlotState::Contradictory,
            "The files disagree about where it runs.",
        ),
        (
            SlotState::Missed {
                provider: "azure_web_app".into(),
                path: "infra/main.bicep".into(),
            },
            "infra/main.bicep mentions Azure App Service, but I could not tell which one.",
        ),
    ];
    for (state, line) in cases {
        assert_eq!(gap_line(targets, &state), line);
    }
    // Through `gaps`, in stage then slot order.
    let gaps = Understanding::default().gaps(&Hints::default(), 1);
    assert_eq!(gaps[0].line, "I could not find what it is.");
    assert_eq!(gaps[0].stage, LifeStage::Product);
    assert!(gaps.windows(2).all(|w| w[0].stage <= w[1].stage));
}

#[test]
fn ready_only_after_the_overview() {
    let mut model = Understanding::default();
    assert!(!model.ready());
    model.round.converged_ms = 5;
    model.question = Some(CheckQuestion::default());
    assert!(!model.ready(), "converging is not the overview");
    model.overview.shown_ms = 6;
    assert!(model.ready());
}

#[test]
fn says_deployed_needs_a_verified_target_from_a_trusted_origin() {
    let fly = || {
        with_part(
            "deploy.targets",
            part("fly", "raum-web"),
            vec![file("fly.toml", 1)],
        )
    };
    let deployed = |d: EntryDraft, origin: Origin| {
        let mut m = Understanding::default();
        m.add(d, origin, 1).unwrap();
        m.says_deployed()
    };
    assert!(deployed(fly(), MODEL));
    assert!(deployed(fly(), CODE));
    assert!(!deployed(fly(), Origin::ModelFromOutsideText));
    assert!(!deployed(
        with_part("deploy.targets", part("fly", "raum-web"), vec![chat()]),
        MODEL
    ));
    assert!(!deployed(
        EntryDraft {
            absent: true,
            ..fly()
        },
        MODEL
    ));
    let mut not_yet = part("fly", "raum-web");
    not_yet.deployed = Some(false);
    assert!(!deployed(
        with_part("deploy.targets", not_yet, vec![file("fly.toml", 1)]),
        MODEL
    ));
    // A registry is not where it runs.
    assert!(!deployed(
        with_part(
            "deploy.registry",
            part("ghcr", "raum"),
            vec![file("ci.yml", 1)]
        ),
        MODEL
    ));
    assert!(!Understanding::default().says_deployed());
}

#[test]
fn an_old_ledger_loads_with_an_empty_model() {
    let ledger: Ledger =
        serde_json::from_str(r#"{"items":[],"lastLookMs":5}"#).expect("old ledger loads");
    assert!(ledger.understanding.is_empty());
    assert!(!ledger.understanding.ready());
    let json = serde_json::to_value(Ledger::default()).unwrap();
    assert!(
        json.get("understanding").is_none(),
        "an empty model is not written"
    );

    let mut ledger = Ledger::default();
    ledger.understanding.overview.shown_ms = 7;
    ledger
        .understanding
        .add(
            with_part(
                "deploy.targets",
                scoped("azure_web_app", "raum-web", &[("resource_group", "rg-web")]),
                vec![file("infra/main.bicep", 41)],
            ),
            MODEL,
            1,
        )
        .unwrap();
    let back: Ledger = serde_json::from_str(&serde_json::to_string(&ledger).unwrap()).unwrap();
    assert_eq!(back.understanding, ledger.understanding);
    let json = serde_json::to_value(&ledger).unwrap();
    assert_eq!(json["understanding"]["entries"][0]["stage"], "deploy");
    assert_eq!(
        json["understanding"]["entries"][0]["cites"][0]["kind"],
        "file"
    );
}

#[test]
fn note_from_owner_is_typed_cites_the_message_and_round_trips_its_change() {
    let mut model = Understanding::default();
    let mut said = part("sentry", "web");
    said.scope.insert(
        "project".into(),
        ScopeValue {
            value: "ignored".into(),
            from: ScopeFrom::File {
                path: "x".into(),
                line: 1,
            },
        },
    );
    let change = model
        .note_from_owner(
            "observe.monitoring",
            "Monitored in Sentry, project web",
            Some(said),
            42,
            9,
        )
        .unwrap();
    assert!(change.before.is_none());
    assert_eq!(change.line, "Noted: Monitored in Sentry, project web");
    let entry = model.entry(&change.target).unwrap().clone();
    assert_eq!(entry.origin, DEV);
    assert_eq!(entry.cites, vec![Cite::Message { seq: 42 }]);
    let after: Entry = serde_json::from_value(change.after.clone().unwrap()).unwrap();
    assert_eq!(after, entry);

    // A scope value from the developer's message replaces the file's.
    let mut model = Understanding::default();
    let id = model
        .add(
            with_part(
                "deploy.targets",
                scoped("azure_web_app", "raum-web", &[("resource_group", "rg-old")]),
                vec![file("infra/main.bicep", 3)],
            ),
            MODEL,
            1,
        )
        .unwrap();
    let change = model
        .note_from_owner(
            "deploy.targets",
            "raum-web in rg-new",
            Some(scoped(
                "azure_web_app",
                "raum-web",
                &[("resource_group", "rg-new")],
            )),
            7,
            2,
        )
        .unwrap();
    assert_eq!(change.target, id);
    let before: Entry = serde_json::from_value(change.before.unwrap()).unwrap();
    assert_eq!(before.origin, MODEL);
    let scope = &model.entry(&id).unwrap().part.as_ref().unwrap().scope["resource_group"];
    assert_eq!(scope.value, "rg-new");
    assert_eq!(scope.from, ScopeFrom::Message { seq: 7 });

    assert_eq!(
        model.note_from_owner("deploy.nowhere", "x", None, 1, 1),
        Err(Refusal::Invalid)
    );
}

#[test]
fn what_the_developer_called_wrong_is_not_added_again() {
    let mut model = Understanding::default();
    let fly = || {
        with_part(
            "deploy.targets",
            part("fly", "raum-web"),
            vec![file("fly.toml", 1)],
        )
    };
    let id = model.add(fly(), MODEL, 1).unwrap();
    model.forget_entry(&id, Origin::DeveloperClick, 2).unwrap();
    // The same part, from the study, the survey and a look.
    for origin in [MODEL, CODE, Origin::ModelFromOutsideText] {
        assert_eq!(
            model.add(fly(), origin, 3),
            Err(Refusal::TurnedDown),
            "{origin:?}"
        );
    }
    // Even with a file that changed since: a part never comes back.
    let changed = with_part(
        "deploy.targets",
        part("fly", "raum-web"),
        vec![file_at("fly.toml", 1, "app", "b2")],
    );
    assert_eq!(model.add(changed, MODEL, 3), Err(Refusal::TurnedDown));
    // Its provider's marker no longer makes a gap there.
    let fly_marker = hints_with(
        LifeStage::Deploy,
        vec![marker("fly.toml", Some("fly"), "targets")],
    );
    let targets = slot("deploy.targets");
    assert_eq!(model.slot_state(targets, &fly_marker, 3), SlotState::Empty);
    let other_marker = hints_with(
        LifeStage::Deploy,
        vec![marker("deploy.yml", Some("heroku"), "targets")],
    );
    assert!(matches!(
        model.slot_state(targets, &other_marker, 3),
        SlotState::Missed { .. }
    ));

    // A text entry, rephrased, citing the same unchanged lines.
    let pipeline = |text: &str, line: u32, blob: &str| {
        draft(
            "deploy.pipeline",
            text,
            vec![file_at(
                ".github/workflows/deploy.yml",
                line,
                "flyctl",
                blob,
            )],
        )
    };
    let id = model
        .add(pipeline("Deploys with flyctl", 10, "b1"), MODEL, 4)
        .unwrap();
    model.forget_entry(&id, DEV, 5).unwrap();
    assert_eq!(
        model.add(pipeline("Deploys with flyctl", 10, "b1"), MODEL, 6),
        Err(Refusal::TurnedDown)
    );
    assert_eq!(
        model.add(pipeline("Deployed by flyctl in CI", 12, "b1"), MODEL, 6),
        Err(Refusal::TurnedDown)
    );
    // A line elsewhere in the file is other evidence.
    assert!(
        model
            .add(pipeline("Deployed by CI", 40, "b1"), MODEL, 6)
            .is_ok()
    );
    // The file changed at those lines: new evidence.
    assert!(
        model
            .add(pipeline("Deployed by flyctl in CI", 12, "b2"), MODEL, 6)
            .is_ok()
    );
    assert!(
        model
            .add(pipeline("Deploys with flyctl", 10, "b2"), MODEL, 6)
            .is_ok()
    );

    // The developer saying it clears the rejection.
    let change = model
        .note_from_owner(
            "deploy.targets",
            "On Fly again",
            Some(part("fly", "raum-web")),
            9,
            7,
        )
        .unwrap();
    assert!(!model.rejected.contains_key(&change.target));
    assert!(model.add(fly(), MODEL, 8).is_ok());
}

#[test]
fn restore_entry_clears_the_rejection_and_respects_the_caps() {
    let mut model = Understanding::default();
    let id = model
        .add(
            draft("product.what", "A terminal", vec![file("README.md", 1)]),
            MODEL,
            1,
        )
        .unwrap();
    let wrong = model.forget_entry(&id, DEV, 2).unwrap();
    let entry: Entry = serde_json::from_value(wrong.before.unwrap()).unwrap();
    let change = model.restore_entry(entry.clone(), 3).unwrap();
    assert!(change.before.is_none() && change.after.is_some());
    assert!(model.rejected.is_empty());
    assert_eq!(
        model.entry(&id).map(|e| e.text.as_str()),
        Some("A terminal")
    );
    // Twice is a no-op.
    assert!(model.restore_entry(entry.clone(), 4).unwrap().is_noop());

    // A slot filled since: refused rather than dropping another.
    model.forget_entry(&id, DEV, 5).unwrap();
    for n in 0..MAX_PER_SLOT {
        model
            .add(
                draft(
                    "product.what",
                    &format!("said {n}"),
                    vec![Cite::Message { seq: 1 }],
                ),
                DEV,
                6,
            )
            .unwrap();
    }
    assert_eq!(model.restore_entry(entry, 7), Err(Refusal::Full));
    assert!(
        model.rejected.contains_key(&id),
        "a refused restore keeps the rejection"
    );
}

#[test]
fn prompt_lines_say_not_found_and_stay_under_the_cap() {
    let none = Hints::default();
    let mut model = Understanding::default();
    let lines = model.prompt_lines(&[], &none, 1);
    assert_eq!(
        lines[0],
        "doppel is still reading this project; much below is not known yet."
    );
    assert_eq!(lines.len(), 1 + LifeStage::ALL.len());
    assert_eq!(
        lines[6],
        "- Where it runs: where it runs: not found; how it gets deployed: not found"
    );
    assert!(lines[9].ends_with("(names only)"), "{}", lines[9]);

    model
        .add(
            with_part(
                "deploy.targets",
                part("fly", "raum-web"),
                vec![file("fly.toml", 1)],
            ),
            MODEL,
            1,
        )
        .unwrap();
    model
        .add(draft("product.what", "A terminal", vec![chat()]), MODEL, 1)
        .unwrap();
    model.overview.shown_ms = 2;
    let sights = [StageSight {
        stage: LifeStage::Product,
        now: vec![],
        sights: (0..8)
            .map(|n| Sight {
                what: format!("sight {n}"),
                status: if n == 0 {
                    SightStatus::Allowed
                } else {
                    SightStatus::NotPossible {
                        why: "you said no".into(),
                    }
                },
                part: None,
            })
            .collect(),
    }];
    let lines = model.prompt_lines(&sights, &none, 3);
    assert_eq!(
        lines[0],
        "From its files and chats. \"not found\" means nobody has found it yet, not that it does \
         not exist."
    );
    assert!(
        lines[1].starts_with("- What it is: A terminal (not sure)"),
        "{}",
        lines[1]
    );
    assert!(
        lines[6].starts_with("- Where it runs: Fly.io app `raum-web`"),
        "{}",
        lines[6]
    );
    assert_eq!(lines[10], "- doppel can see: sight 0");
    assert_eq!(
        lines[11],
        "- doppel cannot see: sight 1 (you said no), sight 2 (you said no), sight 3 (you said \
         no), sight 4 (you said no), sight 5 (you said no)"
    );

    // Everything full: still under the cap.
    let mut full = Understanding::default();
    for s in SLOTS {
        for n in 0..MAX_PER_SLOT {
            full.add(
                draft(
                    &s.kind(),
                    &format!("{n} {}", "long words ".repeat(30)),
                    vec![file("a", 1)],
                ),
                MODEL,
                1,
            )
            .unwrap();
        }
    }
    let many = [StageSight {
        stage: LifeStage::Deploy,
        now: vec![],
        sights: (0..40)
            .map(|n| Sight {
                what: format!("a rather long sight number {n}"),
                status: if n % 2 == 0 {
                    SightStatus::Allowed
                } else {
                    SightStatus::NotPossible {
                        why: "a long reason ".repeat(4),
                    }
                },
                part: None,
            })
            .collect(),
    }];
    let lines = full.prompt_lines(&many, &none, 1);
    let size: usize = lines.iter().map(|l| l.chars().count() + 1).sum();
    assert!(size <= MODEL_PROMPT_CHARS, "{size}");
    assert_eq!(lines.len(), 1 + LifeStage::ALL.len() + 2);
    for line in &lines {
        assert!(line.chars().count() <= 2 * 240 + 1, "{line}");
    }
}
