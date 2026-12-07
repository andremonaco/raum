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

const MODEL: Origin = Origin::ModelFromProject;
const CODE: Origin = Origin::ObservedByCode;
const DEV: Origin = Origin::DeveloperTyped;

#[test]
fn slots_cover_every_stage_and_keys_are_unique() {
    assert_eq!(SLOTS.len(), 25);
    for stage in LifeStage::ALL {
        assert!(
            SLOTS.iter().any(|s| s.stage == stage),
            "{stage:?} has no question"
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
fn a_full_slot_drops_the_oldest_model_entry_never_codes() {
    let mut model = Understanding::default();
    let msg = || vec![Cite::Message { seq: 1 }];
    let code = model
        .add(
            draft("product.what", "code saw", vec![file("a", 1)]),
            CODE,
            1,
        )
        .unwrap();
    let mut ids = Vec::new();
    for (n, text) in ["model one", "model two", "model three", "model four"]
        .into_iter()
        .enumerate()
    {
        ids.push(
            model
                .add(
                    draft("product.what", text, vec![file("a", 1)]),
                    MODEL,
                    2 + n as u64,
                )
                .unwrap(),
        );
    }
    assert_eq!(model.entries.len(), MAX_PER_SLOT);
    assert!(model.entry(&ids[0]).is_none());
    assert!(model.entry(&code).is_some());

    // The developer's never make way; nothing else sits beside them.
    let mut kept = Understanding::default();
    for n in 0..MAX_PER_SLOT {
        kept.add(draft("product.what", &format!("said {n}"), msg()), DEV, 0)
            .unwrap();
    }
    assert_eq!(
        kept.add(draft("product.what", "said more", msg()), DEV, 5),
        Err(Refusal::Full)
    );
    assert_eq!(
        kept.add(draft("product.what", "model", vec![file("a", 1)]), MODEL, 5),
        Err(Refusal::TurnedDown)
    );
    assert_eq!(kept.entries.len(), MAX_PER_SLOT);
}

#[test]
fn forget_entry_keeps_the_developers_entries() {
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

    // Two writers matter: the developer, and everyone else.
    assert_eq!(model.forget_entry(&dev, MODEL), Err(Refusal::Protected));
    assert_eq!(model.forget_entry(&dev, CODE), Err(Refusal::Protected));
    assert_eq!(model.forget_entry("u000000", DEV), Err(Refusal::NotFound));
    let change = model.forget_entry(&code, MODEL).unwrap();
    assert!(change.after.is_none() && change.before.is_some());
    model.forget_entry(&by_model, CODE).unwrap();
    let change = model.forget_entry(&dev, Origin::DeveloperClick).unwrap();
    assert_eq!(change.target, dev);
    assert!(model.entries.is_empty());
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
fn gaps_are_what_the_study_could_not_find_and_empty_stages() {
    // Nothing yet: every stage, in order, in the owner's words.
    let gaps = Understanding::default().gaps();
    assert_eq!(gaps.len(), LifeStage::ALL.len());
    assert_eq!(
        (gaps[0].key.as_str(), gaps[0].line.as_str()),
        ("product", "I could not find what it is.")
    );
    assert_eq!(gaps[5].line, "I could not find where it runs.");

    // A stage with any entry, absent too, is no gap; a question the study
    // could not answer is, with what it said.
    let mut model = Understanding::default();
    model
        .add(draft("product.what", "A terminal", vec![chat()]), MODEL, 1)
        .unwrap();
    model
        .add(
            absent(
                "release.process",
                "A service, never released",
                vec![file("a", 1)],
            ),
            MODEL,
            1,
        )
        .unwrap();
    let monitoring = slot("observe.monitoring");
    model
        .note_unknown(
            monitoring,
            "src/sentry.ts names Sentry, but not which project",
            vec![],
            1,
        )
        .unwrap();
    let gaps = model.gaps();
    let keys: Vec<&str> = gaps.iter().map(|g| g.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "stack",
            "build",
            "workflow",
            "deploy",
            "observe.monitoring",
            "dependencies",
            "security"
        ]
    );
    assert_eq!(gaps[4].missing, monitoring.missing);
    assert_eq!(
        gaps[4].line,
        format!(
            "I could not find {}. src/sentry.ts names Sentry, but not which project.",
            monitoring.missing
        )
    );
    // Said again, it replaces what was said; answered, it is gone.
    model
        .note_unknown(monitoring, "no tracker named", vec![], 2)
        .unwrap();
    assert_eq!(model.unknown.len(), 1);
    assert_eq!(model.unknown[0].text, "no tracker named");
    model.answered(monitoring);
    assert!(model.unknown.is_empty());
    assert_eq!(
        model.note_unknown(slot("observe.logs"), "  ", vec![], 2),
        Err(Refusal::Empty)
    );
}

#[test]
fn ready_only_after_the_overview() {
    let mut model = Understanding::default();
    assert!(!model.ready());
    model.round.studied_ms = 5;
    model.question = Some(CheckQuestion::default());
    assert!(!model.ready(), "a finished study is not the overview");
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
    // A registry is not where it runs, and names no part.
    let mut m = Understanding::default();
    assert_eq!(
        m.add(
            with_part(
                "deploy.registry",
                part("ghcr", "raum"),
                vec![file("ci.yml", 1)]
            ),
            MODEL,
            1
        ),
        Err(Refusal::Invalid)
    );
    assert!(!m.says_deployed());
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
fn what_the_developer_said_stands() {
    let mut model = Understanding::default();
    let fly = || {
        with_part(
            "deploy.targets",
            part("fly", "raum-web"),
            vec![file("fly.toml", 1)],
        )
    };
    let id = model.add(fly(), MODEL, 1).unwrap();
    let change = model.called_wrong(&id, 9, 2).unwrap();
    // Their correction takes its place: the part, which does not apply.
    let said = model.entry(&id).unwrap();
    assert_eq!(
        (said.origin, said.absent, said.text.as_str()),
        (DEV, true, "Not Fly.io app `raum-web`")
    );
    assert_eq!(said.cites, [Cite::Message { seq: 9 }]);
    assert!(model.parts().is_empty(), "no check is built from it");
    assert!(change.before.is_some() && change.after.is_some());
    // The same part, from the study, the survey and outside text, even
    // from a file that changed since: never again.
    for origin in [MODEL, CODE, Origin::ModelFromOutsideText] {
        assert_eq!(
            model.add(fly(), origin, 3),
            Err(Refusal::TurnedDown),
            "{origin:?}"
        );
    }
    let changed = with_part(
        "deploy.targets",
        part("fly", "raum-web"),
        vec![file_at("fly.toml", 1, "app", "b2")],
    );
    assert_eq!(model.add(changed, MODEL, 3), Err(Refusal::TurnedDown));
    // Another part may sit beside it; words without a part may not.
    assert!(
        model
            .add(
                with_part(
                    "deploy.targets",
                    part("render", "raum-web"),
                    vec![file("render.yaml", 2)]
                ),
                MODEL,
                3
            )
            .is_ok()
    );
    assert_eq!(
        model.add(
            draft("deploy.targets", "Runs on Fly", vec![file("README.md", 3)]),
            MODEL,
            3
        ),
        Err(Refusal::TurnedDown)
    );

    // Words called wrong: nothing else is noted for that question.
    let pipeline = |text: &str| {
        draft(
            "deploy.pipeline",
            text,
            vec![file(".github/workflows/deploy.yml", 10)],
        )
    };
    let id = model
        .add(pipeline("Deploys with flyctl"), MODEL, 4)
        .unwrap();
    model.called_wrong(&id, 10, 5).unwrap();
    assert!(model.entry(&id).is_none());
    assert!(
        model
            .entries
            .iter()
            .any(|e| e.text == "Not \"Deploys with flyctl\"" && e.origin == DEV)
    );
    for text in ["Deploys with flyctl", "Deployed by flyctl in CI"] {
        assert_eq!(
            model.add(pipeline(text), MODEL, 6),
            Err(Refusal::TurnedDown)
        );
    }

    // What the developer notes makes way: nothing else stays beside it.
    let what = model
        .add(
            draft("product.what", "A terminal", vec![file("README.md", 1)]),
            MODEL,
            7,
        )
        .unwrap();
    model
        .note_from_owner("product.what", "A terminal for agents", None, 11, 8)
        .unwrap();
    assert!(model.entry(&what).is_none());
    // Their part takes what a file adds to it.
    let mut model = Understanding::default();
    let change = model
        .note_from_owner(
            "deploy.targets",
            "On Fly",
            Some(part("fly", "raum-web")),
            12,
            9,
        )
        .unwrap();
    assert_eq!(model.add(fly(), MODEL, 10), Ok(change.target.clone()));
    let theirs = model.entry(&change.target).unwrap();
    assert_eq!((theirs.origin, theirs.text.as_str()), (DEV, "On Fly"));
    assert_eq!(theirs.cites.len(), 2);
}

#[test]
fn put_back_needs_the_entry_as_it_was_left() {
    let mut model = Understanding::default();
    let id = model
        .add(
            draft("product.what", "A terminal", vec![file("README.md", 1)]),
            MODEL,
            1,
        )
        .unwrap();
    let before = model.entry(&id).cloned().unwrap();
    let change = model
        .note_from_owner("product.what", "A terminal for agents", None, 4, 2)
        .unwrap();
    let after: Entry = serde_json::from_value(change.after.unwrap()).unwrap();
    // A pass writing it again since does not count.
    model.entries.iter_mut().for_each(|e| e.seen_ms += 9);
    model.put_back(&after, Some(before.clone())).unwrap();
    assert_eq!(model.entries, std::slice::from_ref(&before));
    // Gone, or changed since: refused.
    assert_eq!(
        model.put_back(&after, Some(before.clone())),
        Err(Refusal::NotFound)
    );
    let change = model
        .note_from_owner("product.what", "A terminal for agents", None, 5, 3)
        .unwrap();
    let after: Entry = serde_json::from_value(change.after.unwrap()).unwrap();
    model.entries.iter_mut().for_each(|e| e.text.push('!'));
    assert_eq!(
        model.put_back(&after, Some(before)),
        Err(Refusal::WrongState)
    );
}

#[test]
fn prompt_lines_say_not_found_and_stay_under_the_cap() {
    let mut model = Understanding::default();
    let not_seen = [StageSight {
        stage: LifeStage::Deploy,
        now: vec![],
        sights: vec![Sight {
            what: "Fly.io app `web`".into(),
            status: SightStatus::NotPossible {
                why: "you said no".into(),
            },
            part: None,
        }],
    }];
    // Nothing studied yet: one sentence instead of nine stages, and what
    // doppel cannot see is still said.
    let lines = model.prompt_lines(&not_seen);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains("not studied"), "{}", lines[0]);
    assert_eq!(
        lines[1],
        "- doppel cannot see: Fly.io app `web` (you said no)"
    );
    model.overview.shown_ms = 1;
    let lines = model.prompt_lines(&[]);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(!lines[0].contains("not studied"), "{}", lines[0]);
    model.overview.shown_ms = 0;
    // What the study could not answer is named, and a stage's label is
    // not said twice.
    model
        .note_unknown(slot("deploy.targets"), "no platform named", vec![], 1)
        .unwrap();
    model
        .note_unknown(slot("observe.monitoring"), "no service named", vec![], 1)
        .unwrap();
    let lines = model.prompt_lines(&[]);
    assert_eq!(
        lines[0],
        "doppel is still reading this project; much below is not known yet."
    );
    assert_eq!(lines.len(), 1 + LifeStage::ALL.len());
    assert_eq!(lines[1], "- What it is: not found");
    assert_eq!(lines[6], "- Where it runs: not found");
    assert_eq!(
        lines[7],
        format!(
            "- How it is watched: {}: not found",
            slot("observe.monitoring").missing
        )
    );
    assert!(lines[9].ends_with("(names only)"), "{}", lines[9]);
    model.unknown.clear();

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
    let lines = model.prompt_lines(&sights);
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
    let lines = full.prompt_lines(&many);
    let size: usize = lines.iter().map(|l| l.chars().count() + 1).sum();
    assert!(size <= MODEL_PROMPT_CHARS, "{size}");
    assert_eq!(lines.len(), 1 + LifeStage::ALL.len() + 2);
    for line in &lines {
        assert!(line.chars().count() <= 2 * 240 + 1, "{line}");
    }
}
