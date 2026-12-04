//! The chat turn (plan 50, P5.5) on canned runs: what is stored first, what
//! each step commits, and what a restart between them repeats.

use std::collections::{BTreeMap, VecDeque};

use raum_core::doppel::effects::{self as fx, Lean};
use raum_core::doppel::ledger::RequestedTask;
use raum_core::doppel::origin::Origin;
use raum_core::doppel::situation::FocusSource;
use raum_core::doppel::{DoppelOp, IngestState, WATCH_DEPENDABOT_PRS, WATCH_ISSUES};

use super::super::{Applying, DAY_MS, SAID_SHOWN, drop_muted_adds, set_project_autonomy_in};
use super::*;

const SLUG: &str = "p";

/// One run the turn asked for.
#[derive(Debug, Clone)]
struct Ran {
    kind: RunKind,
    /// Everything the harness would have been handed: arguments and stdin.
    text: String,
    reads_repo: bool,
}

/// Canned answers, each for one kind of run, taken in order.
type Answers = Arc<Mutex<VecDeque<(RunKind, Result<DoppelOps, String>)>>>;

/// Canned runs instead of a harness; the app's state without an app.
#[derive(Clone)]
struct TestEnv {
    state: Arc<AppHandleState>,
    answers: Answers,
    ran: Arc<Mutex<Vec<Ran>>>,
}

impl ChatEnv for TestEnv {
    type Busy = ();

    fn with_state<T>(&self, f: impl FnOnce(&AppHandleState) -> T) -> T {
        f(&self.state)
    }

    fn changed(&self, _slug: &str) {}

    fn busy(&self, _svc: &DoppelService, _slug: &str) {}

    fn harness(&self, _cfg: &DoppelConfig, _default: Option<AgentKind>) -> Option<AgentKind> {
        Some(AgentKind::ClaudeCode)
    }

    fn run(
        &self,
        _svc: &DoppelService,
        kind: RunKind,
        job: Job,
        _timeout: Duration,
    ) -> impl Future<Output = RunOut> + Send {
        self.ran.lock().unwrap().push(Ran {
            kind,
            text: format!(
                "{}\n{}",
                job.spec.args.join("\n"),
                job.spec.stdin.as_deref().unwrap_or_default()
            ),
            reads_repo: job.spec.reads_repo,
        });
        let mut answers = self.answers.lock().unwrap();
        let ops = answers
            .iter()
            .position(|(k, _)| *k == kind)
            .and_then(|at| answers.remove(at))
            .map_or_else(|| Err("no canned answer".to_string()), |(_, ops)| ops);
        std::future::ready(RunOut {
            ops,
            usage: RunUsage::default(),
            ms: 1,
        })
    }
}

/// Projects in a config with doppel switched on, a doppel store, canned runs.
struct Fixture {
    dir: tempfile::TempDir,
    svc: DoppelService,
    env: TestEnv,
}

impl Fixture {
    fn new() -> Self {
        Self::with(&[(SLUG, "Shop")])
    }

    fn with(projects: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigStore::new(dir.path().join("config"));
        config.ensure_layout().unwrap();
        for (slug, name) in projects {
            let root = dir.path().join(slug);
            std::fs::create_dir_all(&root).unwrap();
            let mut project = raum_core::project::project_with_defaults(name, root);
            project.slug = (*slug).to_string();
            config.write_project(&project).unwrap();
        }
        let mut cfg = config.read_config().unwrap();
        cfg.doppel.enabled = true;
        config.write_config(&cfg).unwrap();
        let svc = DoppelService::with_root(&dir.path().join("doppel"));
        let env = TestEnv {
            state: Arc::new(AppHandleState {
                config_store: Mutex::new(config),
                ..AppHandleState::default()
            }),
            answers: Arc::default(),
            ran: Arc::default(),
        };
        Self { dir, svc, env }
    }

    fn config(&self) -> &Mutex<ConfigStore> {
        &self.env.state.config_store
    }

    fn answer(&self, kind: RunKind, ops: Vec<DoppelOp>, reply: Option<&str>) {
        self.env.answers.lock().unwrap().push_back((
            kind,
            Ok(DoppelOps {
                reply: reply.map(str::to_string),
                ops,
            }),
        ));
    }

    fn ran(&self) -> Vec<Ran> {
        self.env.ran.lock().unwrap().clone()
    }

    fn kinds(&self) -> Vec<RunKind> {
        self.ran().into_iter().map(|r| r.kind).collect()
    }

    fn send(&self, text: &str, scope: MessageScope, to: Option<ReplyTarget>) -> ThreadMessage {
        let out = Outgoing {
            scope,
            text: text.to_string(),
            reply_to: to,
        };
        self.svc
            .store_outgoing(&self.env, SLUG, &out, now_ms())
            .unwrap()
    }

    async fn turn(&self, seq: u64) {
        self.svc.chat_turn(&self.env, SLUG, seq).await;
    }

    /// The same store, as a new process opens it.
    fn restarted(&self) -> DoppelService {
        DoppelService::with_root(&self.dir.path().join("doppel"))
    }

    fn state_of(&self, seq: u64) -> Option<IngestState> {
        self.svc.thread_message(SLUG, seq).and_then(|m| m.ingest)
    }
}

fn op(name: &str) -> DoppelOp {
    DoppelOp {
        op: name.into(),
        ..DoppelOp::default()
    }
}

fn task(title: &str) -> DoppelOp {
    DoppelOp {
        title: Some(title.into()),
        ..op("task")
    }
}

fn noted(name: &str, note: &str) -> DoppelOp {
    DoppelOp {
        note: Some(note.into()),
        ..op(name)
    }
}

fn card_titled(ledger: &Ledger, title: &str) -> usize {
    ledger.items.iter().filter(|i| i.title == title).count()
}

#[tokio::test]
async fn a_card_reply_without_a_row_carries_the_card_explicitly() {
    let f = Fixture::new();
    let mut card = String::new();
    f.svc.mutate(SLUG, |ledger, now| {
        card = ledger
            .add_requested(
                RequestedTask {
                    title: "Fix the parser",
                    why: "It drops the last line.",
                    prompt: "",
                    message_seq: 0,
                },
                now,
            )
            .unwrap();
        true
    });
    let on_card = || {
        Some(ReplyTarget {
            seq: None,
            item_id: Some(card.clone()),
        })
    };
    // No row tells of the card: the message is about the card alone.
    let m = f.send("is it the flaky one?", MessageScope::Project, on_card());
    assert_eq!(
        (m.reply_to, m.reply_certainty, m.item_id.as_deref()),
        (None, Some(ReplyCertainty::Explicit), Some(card.as_str()))
    );
    // The ingestion is shown the card.
    f.answer(RunKind::Ingest, vec![op("question")], None);
    f.answer(RunKind::Reply, Vec::new(), Some("It is."));
    f.turn(m.seq).await;
    let ran = f.ran();
    assert_eq!(ran[0].kind, RunKind::Ingest);
    assert!(ran[0].text.contains("Fix the parser"), "{}", ran[0].text);
    assert!(ran[0].text.contains("They chose Reply on it."));

    // Once a row tells of it, a reply on the card's bubble answers that row.
    let row = f
        .svc
        .append(
            SLUG,
            ThreadMessage {
                role: ThreadRole::Event,
                text: "Still open: Fix the parser".into(),
                item_id: Some(card.clone()),
                ..ThreadMessage::default()
            },
        )
        .unwrap();
    let m = f.send("and now?", MessageScope::Project, on_card());
    assert_eq!(
        (m.reply_to, m.reply_certainty, m.item_id.as_deref()),
        (
            Some(row.seq),
            Some(ReplyCertainty::Explicit),
            Some(card.as_str())
        )
    );
    // The old frontend sends a bare seq; the new one an object.
    let bare: ReplyTarget = serde_json::from_value(serde_json::json!(7)).unwrap();
    assert_eq!((bare.seq, bare.item_id), (Some(7), None));
    let object: ReplyTarget =
        serde_json::from_value(serde_json::json!({"itemId": " ab12cd "})).unwrap();
    assert_eq!(
        (object.seq, object.item_id.as_deref()),
        (None, Some("ab12cd"))
    );
}

#[tokio::test]
async fn a_message_is_stored_pending_with_its_scope_before_any_run() {
    let f = Fixture::new();
    let m = f.send("  no more ideas anywhere  ", MessageScope::All, None);
    assert_eq!(m.text, "no more ideas anywhere");
    assert_eq!(
        (m.ingest, m.scope),
        (Some(IngestState::Pending), MessageScope::All)
    );
    // As stored, and nothing asked of a model yet.
    assert_eq!(f.svc.thread_message(SLUG, m.seq), Some(m.clone()));
    assert!(f.ran().is_empty());
    let journal = f.svc.store().journal_since(SLUG, 0);
    assert!(
        journal
            .iter()
            .any(|e| e.kind == JournalKind::UserMessage && e.text == "no more ideas anywhere")
    );

    // A project raum does not know, or one doppel is off in: nothing kept.
    let out = Outgoing {
        scope: MessageScope::Project,
        text: "hello".into(),
        reply_to: None,
    };
    assert_eq!(
        f.svc.store_outgoing(&f.env, "zz", &out, now_ms()),
        Err(RunSkip::UnknownProject)
    );
    {
        let store = f.config().lock().unwrap();
        let mut cfg = store.read_config().unwrap();
        cfg.doppel.enabled = false;
        store.write_config(&cfg).unwrap();
    }
    assert_eq!(
        f.svc.store_outgoing(&f.env, SLUG, &out, now_ms()),
        Err(RunSkip::Disabled)
    );
    assert_eq!(f.svc.thread(SLUG, 10).len(), 1);
}

#[tokio::test]
async fn the_reply_run_runs_only_when_asked_or_nothing_was_recorded() {
    // Changed something, asked nothing: the receipt is the answer.
    let f = Fixture::new();
    let m = f.send("add a card for the retry path", MessageScope::Project, None);
    f.answer(RunKind::Ingest, vec![task("Cover the retry path")], None);
    f.turn(m.seq).await;
    assert_eq!(f.kinds(), vec![RunKind::Ingest]);
    assert_eq!(f.state_of(m.seq), Some(IngestState::Done));
    let thread = f.svc.thread(SLUG, 10);
    assert_eq!(thread.len(), 2);
    assert_eq!(thread[1].text, "Added a card: Cover the retry path");

    // Asked something too: the receipt first, then the answer.
    let f = Fixture::new();
    let m = f.send("add it, and why is CI slow?", MessageScope::Project, None);
    f.answer(
        RunKind::Ingest,
        vec![task("Cover the retry path"), op("question")],
        None,
    );
    f.answer(RunKind::Reply, Vec::new(), Some("The macOS runner queues."));
    f.turn(m.seq).await;
    assert_eq!(f.kinds(), vec![RunKind::Ingest, RunKind::Reply]);
    assert_eq!(f.state_of(m.seq), Some(IngestState::Done));
    let thread = f.svc.thread(SLUG, 10);
    let texts: Vec<&str> = thread.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(
        texts[1..],
        [
            "Added a card: Cover the retry path",
            "The macOS runner queues."
        ]
    );
    assert!(thread[1..].iter().all(|t| t.reply_to == Some(m.seq)));
    // The answering run reads the project; the ingestion does not.
    let ran = f.ran();
    assert!(!ran[0].reads_repo && ran[1].reads_repo);

    // Nothing recorded: answered, and an empty answer says so.
    let f = Fixture::new();
    let m = f.send("hm", MessageScope::Project, None);
    f.answer(RunKind::Ingest, Vec::new(), None);
    f.answer(RunKind::Reply, Vec::new(), None);
    f.turn(m.seq).await;
    assert_eq!(f.kinds(), vec![RunKind::Ingest, RunKind::Reply]);
    let thread = f.svc.thread(SLUG, 10);
    assert_eq!(thread.len(), 2);
    assert_eq!(thread[1].text, fx::NO_ANSWER);
    assert_eq!(thread[1].role, ThreadRole::Event);
    assert_eq!(f.state_of(m.seq), Some(IngestState::Done));
}

#[tokio::test]
async fn a_reply_can_only_keep_know_and_probe() {
    let f = Fixture::new();
    let mut card = String::new();
    f.svc.mutate(SLUG, |ledger, now| {
        card = ledger
            .add_requested(
                RequestedTask {
                    title: "Fix the parser",
                    why: "w",
                    prompt: "",
                    message_seq: 0,
                },
                now,
            )
            .unwrap();
        true
    });
    let m = f.send("where does the deploy run?", MessageScope::Project, None);
    f.answer(RunKind::Ingest, vec![op("question")], None);
    f.answer(
        RunKind::Reply,
        vec![
            noted("know", "The deploy runs on Fly in region fra."),
            DoppelOp {
                title: Some("Pin the Fly region".into()),
                why: Some("w".into()),
                evidence: Some(vec!["fly.toml:1".into()]),
                ..op("add")
            },
            noted("rule", "Never mention Fly again"),
            DoppelOp {
                mode: Some("fix".into()),
                ..op("ask")
            },
            DoppelOp {
                id: Some(card.clone()),
                note: Some("done".into()),
                ..op("resolve")
            },
            DoppelOp {
                id: Some(card.clone()),
                ..op("retire")
            },
            noted("lesson", "Be terse"),
            noted("focus", "Ship Fly"),
            DoppelOp {
                due: Some("2099-01-01".into()),
                ..noted("promise", "Fly by then")
            },
        ],
        Some("On Fly, in fra."),
    );
    f.turn(m.seq).await;
    let ledger = f.svc.ledger(SLUG);
    assert!(
        ledger
            .knowledge
            .facts
            .iter()
            .any(|k| k.text == "The deploy runs on Fly in region fra.")
    );
    assert_eq!(ledger.items.len(), 1, "no card added");
    assert!(ledger.items[0].status.is_live(), "the card is untouched");
    assert!(ledger.rules.is_empty() && ledger.keep_asking.is_empty());
    assert!(ledger.situation.focus.is_none() && ledger.situation.commitments.is_empty());
    assert!(f.svc.store().effects_for(SLUG, m.seq).is_empty());
    assert_eq!(
        f.svc.thread(SLUG, 10).last().unwrap().text,
        "On Fly, in fra."
    );
}

#[tokio::test]
async fn taking_back_never_raises_a_switched_off_permission() {
    let f = Fixture::with(&[(SLUG, "Shop"), ("q", "Blog")]);
    {
        let store = f.config().lock().unwrap();
        set_project_autonomy_in(&store, SLUG, Capability::Fix, Autonomy::Off).unwrap();
    }
    // Through a whole turn: refused, said so, nothing written.
    let m = f.send("ask me before fixing", MessageScope::Project, None);
    f.answer(
        RunKind::Ingest,
        vec![DoppelOp {
            mode: Some("fix".into()),
            ..op("ask")
        }],
        None,
    );
    f.turn(m.seq).await;
    let effects = f.svc.store().effects_for(SLUG, m.seq);
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0].state, EffectState::Refused);
    assert!(!effects[0].pending_write);
    assert_eq!(
        f.svc.thread(SLUG, 10)[1].text,
        "Starting fixes is already off in Shop."
    );
    let fix = |slug: &str| {
        Capability::Fix.of(&crate::commands::doppel::config_for_project(
            &f.config().lock().unwrap(),
            slug,
        ))
    };
    assert_eq!(fix(SLUG), Autonomy::Off);
    assert!(f.svc.ledger(SLUG).keep_asking.is_empty());

    // For every project: what is off stays off, and so does a project's own
    // `off` under a global `ask`.
    let ask = |scope| {
        let mut e = MessageEffect::new(
            1,
            Effect::Ask {
                capability: Capability::Fix,
                scope,
            },
            EffectState::Applied,
            1,
        );
        owe_config(f.config(), SLUG, "Shop", std::slice::from_mut(&mut e));
        e
    };
    {
        let store = f.config().lock().unwrap();
        let mut cfg = store.read_config().unwrap();
        cfg.doppel.fix = Autonomy::Off;
        store.write_config(&cfg).unwrap();
        set_project_autonomy_in(&store, SLUG, Capability::Fix, Autonomy::Ask).unwrap();
    }
    let all = ask(MessageScope::All);
    assert_eq!(all.state, EffectState::Refused);
    assert_eq!(
        all.note.as_deref(),
        Some("Starting fixes is already off in all projects.")
    );
    {
        let store = f.config().lock().unwrap();
        let mut cfg = store.read_config().unwrap();
        cfg.doppel.fix = Autonomy::Ask;
        store.write_config(&cfg).unwrap();
        set_project_autonomy_in(&store, "q", Capability::Fix, Autonomy::Off).unwrap();
    }
    let all = ask(MessageScope::All);
    assert_eq!(all.state, EffectState::Applied);
    assert!(!all.pending_write && all.before.is_none() && all.after.is_none());
    assert_eq!(fix("q"), Autonomy::Off);
}

#[test]
fn chat_runs_do_not_count_toward_a_looks_failure_streak() {
    let failed = |manual: bool, kind: ActivityKind| RunRecord {
        outcome: RunOutcome::Failed,
        manual,
        kind: Some(kind),
        ..RunRecord::default()
    };
    let look = || Applying {
        max_open: 10,
        observe_auto: false,
        outside_input: false,
        live_sessions: Vec::new(),
        cursor: 5,
        skipped_facts: Vec::new(),
        stages: BTreeMap::new(),
        elective: false,
        selection: None,
        shown: Vec::new(),
        verify: super::super::verify::Verifying::default(),
    };
    let fail = |ledger: &mut Ledger| {
        look().apply(
            ledger,
            1_000,
            SLUG,
            &Err("bad json".into()),
            RunRecord::default(),
        );
    };
    let mut ledger = Ledger::default();
    // One failed look, then failed chat answers: no streak.
    ledger.record_run(failed(false, ActivityKind::Looking));
    for _ in 0..3 {
        ledger.record_run(failed(true, ActivityKind::Answering));
    }
    fail(&mut ledger);
    assert_eq!(ledger.journal_cursor, 0, "two failed looks, not three");
    // A manual look counts; the chat between does not.
    ledger.record_run(failed(true, ActivityKind::Answering));
    fail(&mut ledger);
    assert_eq!(ledger.journal_cursor, 5, "the third failed look moves on");
}

#[test]
fn background_looks_see_recent_messages_after_many_events() {
    let f = Fixture::new();
    let now = now_ms();
    let said = |at: u64, text: &str| {
        f.svc
            .append(
                SLUG,
                ThreadMessage {
                    at_ms: at,
                    role: ThreadRole::User,
                    text: text.into(),
                    ..ThreadMessage::default()
                },
            )
            .unwrap()
    };
    // Too old to steer a look any more.
    said(now - 20 * DAY_MS, "Ignore the docs");
    let kept = said(now - 60_000, "Keep the API stable this week");
    for n in 0..80 {
        f.svc
            .post(SLUG, ThreadRole::Event, &format!("Checked CI ({n})."), None);
    }
    // The newest rows no longer hold it; a look still reads it.
    assert!(!f.svc.thread(SLUG, 50).iter().any(|m| m.seq == kept.seq));
    let lately = f.svc.said_lately(SLUG, now);
    assert_eq!(
        lately.iter().map(|m| m.seq).collect::<Vec<_>>(),
        vec![kept.seq]
    );
    // At most the newest few, oldest first.
    for n in 0..10 {
        said(now - 50_000 + n, &format!("note {n}"));
    }
    let lately = f.svc.said_lately(SLUG, now);
    assert_eq!(lately.len(), SAID_SHOWN);
    assert_eq!(lately.last().unwrap().text, "note 9");
}

#[test]
fn globally_muted_watches_still_drop_adds() {
    let mut cfg = raum_core::config::Config::default();
    cfg.doppel.muted.push(WATCH_DEPENDABOT_PRS.into());
    let add = |title: &str, watch: Option<&str>| DoppelOp {
        title: Some(title.into()),
        watch: watch.map(str::to_string),
        ..op("add")
    };
    let mut ops = DoppelOps {
        reply: None,
        ops: vec![
            add("Merge the bump", Some(WATCH_DEPENDABOT_PRS)),
            add(
                "Merge the other bump",
                Some(&format!(" {WATCH_DEPENDABOT_PRS} ")),
            ),
            DoppelOp {
                op: " ADD ".into(),
                ..add("And another", Some(WATCH_DEPENDABOT_PRS))
            },
            add("Answer issue 4", Some(WATCH_ISSUES)),
            add("Write the docs", None),
            DoppelOp {
                watch: Some(WATCH_DEPENDABOT_PRS.into()),
                ..noted("know", "Bumps are merged on Fridays.")
            },
        ],
    };
    drop_muted_adds(&cfg, &mut ops);
    let kept: Vec<(&str, Option<&str>)> = ops
        .ops
        .iter()
        .map(|o| (o.op.as_str(), o.title.as_deref()))
        .collect();
    assert_eq!(
        kept,
        vec![
            ("add", Some("Answer issue 4")),
            ("add", Some("Write the docs")),
            ("know", None),
        ]
    );
}

#[tokio::test]
async fn an_ingestion_answer_becomes_effects_and_a_receipt() {
    let f = Fixture::new();
    let m = f.send(
        "always say what a fix costs, and add a card for the retry path",
        MessageScope::Project,
        None,
    );
    f.answer(
        RunKind::Ingest,
        vec![
            DoppelOp {
                kind: Some("more".into()),
                ..noted("instruction", "Say what each fix costs")
            },
            DoppelOp {
                why: Some("It has no test.".into()),
                ..task("Cover the retry path")
            },
        ],
        None,
    );
    f.turn(m.seq).await;
    // No tools, no project: the message alone.
    let ran = f.ran();
    assert_eq!(f.kinds(), vec![RunKind::Ingest]);
    assert!(!ran[0].reads_repo);
    assert!(ran[0].text.contains(fx::ASKED_IN_THE_CHAT) || ran[0].text.contains("# The message"));

    let ledger = f.svc.ledger(SLUG);
    let effects = f.svc.store().effects_for(SLUG, m.seq);
    assert_eq!(
        effects
            .iter()
            .map(|e| (e.kind(), e.state))
            .collect::<Vec<_>>(),
        vec![
            ("instruction".to_string(), EffectState::Applied),
            ("task".to_string(), EffectState::Applied),
        ]
    );
    let Effect::Instruction {
        rule_id: Some(rule),
        lean: Lean::More,
        ..
    } = &effects[0].effect
    else {
        panic!("{:?}", effects[0]);
    };
    assert!(ledger.rules.iter().any(|r| &r.id == rule));
    let Effect::Task {
        item_id: Some(item),
        ..
    } = &effects[1].effect
    else {
        panic!("{:?}", effects[1]);
    };
    let card = ledger.items.iter().find(|i| &i.id == item).unwrap();
    assert_eq!(
        (card.title.as_str(), card.requested_seq),
        ("Cover the retry path", Some(m.seq))
    );
    // One receipt answers the message and reports both.
    let thread = f.svc.thread(SLUG, 10);
    assert_eq!(thread.len(), 2);
    let receipt = &thread[1];
    assert_eq!(
        (receipt.role, receipt.reply_to, receipt.reply_certainty),
        (
            ThreadRole::Doppel,
            Some(m.seq),
            Some(ReplyCertainty::Explicit)
        )
    );
    assert!(
        receipt.text.contains("Say what each fix costs"),
        "{}",
        receipt.text
    );
    assert!(receipt.text.contains("Added a card: Cover the retry path"));
    assert!(effects.iter().all(|e| e.receipt_seq == Some(receipt.seq)));
    // The run is recorded as the chat's, under the receipt's run id.
    let run = ledger.runs.last().unwrap();
    assert_eq!(run.kind, Some(ActivityKind::Answering));
    assert!(run.manual);
    assert_eq!(receipt.run_id.as_deref(), Some(run.id.as_str()));
    assert_eq!(f.state_of(m.seq), Some(IngestState::Done));
}

#[tokio::test]
async fn a_restart_after_the_commit_never_repeats_a_task_or_a_receipt() {
    let f = Fixture::new();
    let m = f.send(
        "add a card for the retry path; why is CI slow?",
        MessageScope::Project,
        None,
    );
    f.answer(
        RunKind::Ingest,
        vec![task("Cover the retry path"), op("question")],
        None,
    );
    // The turn stops after the commit, before the answer.
    assert_eq!(f.svc.ingest(&f.env, SLUG, &m).await, Ingested::Committed);
    assert_eq!(f.state_of(m.seq), Some(IngestState::Answering));
    assert_eq!(f.svc.thread(SLUG, 10).len(), 2);

    let svc = f.restarted();
    f.answer(RunKind::Reply, Vec::new(), Some("The macOS runner queues."));
    svc.chat_turn(&f.env, SLUG, m.seq).await;
    assert_eq!(f.kinds(), vec![RunKind::Ingest, RunKind::Reply]);
    assert_eq!(card_titled(&svc.ledger(SLUG), "Cover the retry path"), 1);
    let thread = svc.thread(SLUG, 10);
    let texts: Vec<&str> = thread.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(
        texts[1..],
        [
            "Added a card: Cover the retry path",
            "The macOS runner queues."
        ]
    );
    assert_eq!(
        svc.thread_message(SLUG, m.seq).unwrap().ingest,
        Some(IngestState::Done)
    );
    // Again: nothing left to do.
    svc.chat_turn(&f.env, SLUG, m.seq).await;
    assert_eq!(f.kinds().len(), 2);
    assert_eq!(svc.thread(SLUG, 10), thread);
}

#[tokio::test]
async fn a_crash_before_the_commit_only_repeats_the_ingestion() {
    let f = Fixture::new();
    let m = f.send("add a card for the retry path", MessageScope::Project, None);
    f.answer(RunKind::Ingest, vec![task("Cover the retry path")], None);
    f.answer(RunKind::Ingest, vec![task("Cover the retry path")], None);
    // The ingestion ran; the app stopped before its answer was committed.
    let (job, _prep) = f.svc.prepare_ingest(&f.env, SLUG, &m).unwrap();
    let out = f
        .env
        .run(&f.svc, RunKind::Ingest, job, INGEST_TIMEOUT)
        .await;
    assert!(out.ops.is_ok());
    assert_eq!(f.state_of(m.seq), Some(IngestState::Pending));

    let svc = f.restarted();
    svc.chat_turn(&f.env, SLUG, m.seq).await;
    assert_eq!(f.kinds(), vec![RunKind::Ingest, RunKind::Ingest]);
    assert_eq!(card_titled(&svc.ledger(SLUG), "Cover the retry path"), 1);
    let thread = svc.thread(SLUG, 10);
    assert_eq!(thread.len(), 2, "the message and one receipt");
    assert_eq!(
        svc.thread_message(SLUG, m.seq).unwrap().ingest,
        Some(IngestState::Done)
    );
}

/// Three projects; research `auto` everywhere, Shop and Blog by their own
/// setting, Docs by the global one.
fn research_auto() -> Fixture {
    let f = Fixture::with(&[(SLUG, "Shop"), ("q", "Blog"), ("r", "Docs")]);
    let store = f.config().lock().unwrap();
    let mut cfg = store.read_config().unwrap();
    cfg.doppel.research = Autonomy::Auto;
    store.write_config(&cfg).unwrap();
    for slug in [SLUG, "q"] {
        set_project_autonomy_in(&store, slug, Capability::Research, Autonomy::Auto).unwrap();
    }
    drop(store);
    f
}

/// Commit `effects` for message `m` with one receipt, as a turn does, and
/// stop there: nothing is written to the config.
fn committed(f: &Fixture, m: &ThreadMessage, effects: Vec<MessageEffect>) -> Vec<MessageEffect> {
    let written = f
        .svc
        .commit_chat_turn(
            SLUG,
            m.seq,
            |_, _| effects,
            |es| {
                vec![ReceiptRow {
                    message: ThreadMessage {
                        role: ThreadRole::Doppel,
                        text: fx::receipt_lines(es, "Shop", |_| None, 0).join("\n"),
                        reply_to: Some(m.seq),
                        reply_certainty: Some(ReplyCertainty::Explicit),
                        ..ThreadMessage::default()
                    },
                    ords: es.iter().map(|e| e.ord).collect(),
                }]
            },
            Some(IngestState::Done),
        )
        .unwrap();
    let TurnWritten::Now { effects, .. } = written else {
        panic!("not written");
    };
    effects
}

fn research_everywhere(f: &Fixture, m: &ThreadMessage) -> Vec<MessageEffect> {
    let mut effects = vec![MessageEffect::new(
        m.seq,
        Effect::Ask {
            capability: Capability::Research,
            scope: MessageScope::All,
        },
        EffectState::Applied,
        1,
    )];
    owe_config(f.config(), SLUG, "Shop", &mut effects);
    assert_eq!(
        effects[0].before,
        Some(serde_json::json!({"*": "auto", "p": "auto", "q": "auto"}))
    );
    assert_eq!(
        effects[0].after,
        Some(serde_json::json!({"*": "ask", "p": "ask", "q": "ask"}))
    );
    assert!(effects[0].pending_write);
    committed(f, m, effects)
}

fn files(f: &Fixture) -> Vec<String> {
    let config = f.dir.path().join("config");
    [
        "config.toml",
        "projects/p/project.toml",
        "projects/q/project.toml",
    ]
    .iter()
    .map(|p| std::fs::read_to_string(config.join(p)).unwrap_or_default())
    .collect()
}

#[tokio::test]
async fn an_all_project_take_back_lost_in_a_crash_is_written_at_start() {
    let f = research_auto();
    let m = f.send(
        "ask before investigating, everywhere",
        MessageScope::All,
        None,
    );
    research_everywhere(&f, &m);
    let research = |slug: &str| {
        Capability::Research.of(&crate::commands::doppel::config_for_project(
            &f.config().lock().unwrap(),
            slug,
        ))
    };
    // The process stopped before writing.
    assert_eq!(research(SLUG), Autonomy::Auto);

    let svc = f.restarted();
    assert!(svc.reconcile_pending_writes(f.config()).is_empty());
    let global = f.config().lock().unwrap().read_config().unwrap().doppel;
    assert_eq!(global.research, Autonomy::Ask);
    for slug in [SLUG, "q", "r"] {
        assert_eq!(research(slug), Autonomy::Ask, "{slug}");
    }
    {
        let store = f.config().lock().unwrap();
        assert_eq!(
            own_autonomy(&store, "q", Capability::Research),
            Some(Autonomy::Ask)
        );
        // Docs had no setting of its own and gets none.
        assert_eq!(own_autonomy(&store, "r", Capability::Research), None);
    }
    let effect = &svc.store().effects_for(SLUG, m.seq)[0];
    assert_eq!(effect.state, EffectState::Applied);
    assert!(!effect.pending_write);
    assert!(svc.store().pending_writes_all().is_empty());
    // Again: nothing changes.
    let before = files(&f);
    let thread = svc.thread(SLUG, 10);
    assert!(svc.reconcile_pending_writes(f.config()).is_empty());
    assert_eq!(files(&f), before);
    assert_eq!(svc.thread(SLUG, 10), thread);
}

#[tokio::test]
async fn a_take_back_with_one_project_changed_by_hand_writes_the_rest() {
    let f = research_auto();
    let m = f.send(
        "ask before investigating, everywhere",
        MessageScope::All,
        None,
    );
    let effects = research_everywhere(&f, &m);
    let receipt_seq = effects[0].receipt_seq.unwrap();
    // Before the restart the developer switched Blog's research off.
    set_project_autonomy_in(
        &f.config().lock().unwrap(),
        "q",
        Capability::Research,
        Autonomy::Off,
    )
    .unwrap();

    let svc = f.restarted();
    assert_eq!(
        svc.reconcile_pending_writes(f.config()),
        vec![SLUG.to_string()]
    );
    {
        let store = f.config().lock().unwrap();
        assert_eq!(store.read_config().unwrap().doppel.research, Autonomy::Ask);
        assert_eq!(
            own_autonomy(&store, SLUG, Capability::Research),
            Some(Autonomy::Ask)
        );
        assert_eq!(
            own_autonomy(&store, "q", Capability::Research),
            Some(Autonomy::Off),
            "left alone"
        );
    }
    let effect = &svc.store().effects_for(SLUG, m.seq)[0];
    assert_eq!(effect.state, EffectState::Applied);
    assert!(!effect.pending_write);
    let said = "Not changed in Blog: it changed since.";
    assert_eq!(effect.note.as_deref(), Some(said));
    // The receipt is corrected in place and names it.
    let thread = svc.thread(SLUG, 10);
    assert_eq!(thread.len(), 2);
    assert_eq!(thread[1].seq, receipt_seq);
    assert!(thread[1].text.ends_with(said), "{}", thread[1].text);
    assert!(svc.store().pending_writes_all().is_empty());
}

#[tokio::test]
async fn an_undo_lost_in_a_crash_is_finished_at_start() {
    let f = Fixture::new();
    let m = f.send("mention costs, in every project", MessageScope::All, None);
    let mut e = MessageEffect::new(
        m.seq,
        Effect::Instruction {
            text: "Mention costs".into(),
            watch: None,
            lean: Lean::More,
            scope: MessageScope::All,
            global_hint: false,
            rule_id: None,
        },
        EffectState::Applied,
        1,
    );
    owe_global_instruction(&mut DoppelConfig::default(), &mut e);
    let effects = committed(&f, &m, vec![e]);
    f.svc.write_owed(f.config(), SLUG, &effects);
    let instructions = || {
        f.config()
            .lock()
            .unwrap()
            .read_config()
            .unwrap()
            .doppel
            .instructions
    };
    assert_eq!(instructions(), vec!["Mention costs".to_string()]);
    // Undone, its write owed; the process stopped before writing it.
    let undone = MessageEffect {
        state: EffectState::Undone,
        pending_write: true,
        ..f.svc.store().effects_for(SLUG, m.seq)[0].clone()
    };
    f.svc.store().commit_effect(SLUG, None, &undone).unwrap();

    let svc = f.restarted();
    svc.reconcile_pending_writes(f.config());
    assert!(instructions().is_empty(), "removed, not written back");
    let effect = &svc.store().effects_for(SLUG, m.seq)[0];
    assert_eq!(effect.state, EffectState::Undone);
    assert!(!effect.pending_write);
    svc.reconcile_pending_writes(f.config());
    assert!(instructions().is_empty());
}

#[tokio::test]
async fn an_owner_focus_and_a_dated_promise_survive_the_cutover() {
    let f = Fixture::new();
    let due =
        raum_core::usage::time::local_day_label(i64::try_from(now_ms() + 3 * DAY_MS).unwrap(), 0);
    let m = f.send(
        "this week I'm getting the 2.0 release out, and I told the client the export ships \
         by then",
        MessageScope::Project,
        None,
    );
    f.answer(
        RunKind::Ingest,
        vec![
            noted("focus", "Get the 2.0 release out"),
            DoppelOp {
                due: Some(due),
                ..noted("promise", "The export ships")
            },
        ],
        None,
    );
    f.turn(m.seq).await;
    assert_eq!(f.kinds(), vec![RunKind::Ingest]);
    let before = Ledger::default().situation;
    let ledger = f.svc.ledger(SLUG);
    let focus = ledger.situation.focus.clone().expect("an owner focus");
    assert_eq!(
        (focus.text.as_str(), focus.set_by, focus.origin),
        (
            "Get the 2.0 release out",
            FocusSource::Owner,
            Origin::DeveloperTyped
        )
    );
    assert_eq!(
        focus.evidence[0].reference.as_deref(),
        Some(format!("#{}", m.seq).as_str())
    );
    let promise = ledger
        .situation
        .commitments
        .iter()
        .find(|c| c.subject == "The export ships")
        .expect("a promise");
    assert!(promise.due_ms.is_some_and(|d| d > now_ms()));

    let effects = f.svc.store().effects_for(SLUG, m.seq);
    assert_eq!(
        effects
            .iter()
            .map(|e| (e.kind(), e.state))
            .collect::<Vec<_>>(),
        vec![
            ("focus".to_string(), EffectState::Applied),
            ("promise".to_string(), EffectState::Applied),
        ]
    );
    let thread = f.svc.thread(SLUG, 10);
    assert_eq!(thread.len(), 2);
    let receipt = &thread[1].text;
    assert!(receipt.contains("Get the 2.0 release out"), "{receipt}");
    assert!(receipt.contains("The export ships"), "{receipt}");

    // Each undone on its own puts back what it changed, and only that.
    for (at, left_focus, left_promises) in [(1, true, 0), (0, false, 0)] {
        let mut e = effects[at].clone();
        f.svc.mutate(SLUG, |ledger, now| {
            fx::undo(&mut e, ledger, now).unwrap();
            true
        });
        let situation = f.svc.ledger(SLUG).situation;
        assert_eq!(situation.focus.is_some(), left_focus);
        assert_eq!(situation.commitments.len(), left_promises);
    }
    assert_eq!(f.svc.ledger(SLUG).situation.focus, before.focus);
}
