//! The chat turn (plan 50, P5.5) on canned runs: what is stored first, what
//! each step commits, and what a restart between them repeats.

use std::collections::{BTreeMap, VecDeque};

use raum_core::doppel::effects::{self as fx, Lean};
use raum_core::doppel::ledger::RequestedTask;
use raum_core::doppel::origin::Origin;
use raum_core::doppel::situation::FocusSource;
use raum_core::doppel::{DoppelOp, IngestState, WATCH_DEPENDABOT_PRS, WATCH_IDEAS, WATCH_ISSUES};

use super::super::{
    Applying, DAY_MS, SAID_SHOWN, drop_muted_adds, set_project_autonomy_in,
    set_project_research_web_in,
};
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
    /// What accepted starts asked to start, and why the next one fails.
    started: Arc<Mutex<Vec<MessageEffect>>>,
    start_fails: Arc<Mutex<Option<String>>>,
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

    fn start(
        &self,
        _svc: &DoppelService,
        _slug: &str,
        effect: &MessageEffect,
    ) -> impl Future<Output = Result<(), String>> + Send {
        self.started.lock().unwrap().push(effect.clone());
        std::future::ready(self.start_fails.lock().unwrap().take().map_or(Ok(()), Err))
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
            started: Arc::default(),
            start_fails: Arc::default(),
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

/// Whether research doppel starts on its own in `slug` may use the web.
fn web_of(f: &Fixture, slug: &str) -> bool {
    crate::commands::doppel::config_for_project(&f.config().lock().unwrap(), slug).research_web
}

fn web_off_op() -> DoppelOp {
    DoppelOp {
        mode: Some(fx::WEB_MODE.into()),
        ..op("ask")
    }
}

/// The owner's decision of 2026-12-07: a message can take the web back
/// from research doppel starts on its own, never give it. The receipt says
/// so, `project.toml` holds it, and only Undo on that receipt (or the
/// config) switches it on again.
#[tokio::test]
async fn a_message_takes_the_web_back_and_only_its_undo_gives_it_again() {
    let f = Fixture::with(&[(SLUG, "Shop"), ("q", "Blog")]);
    assert!(web_of(&f, SLUG) && web_of(&f, "q"), "on by default");
    let m = f.send(
        "don't search the web on your own here",
        MessageScope::Project,
        None,
    );
    f.answer(RunKind::Ingest, vec![web_off_op()], None);
    f.turn(m.seq).await;
    let effects = f.svc.store().effects_for(SLUG, m.seq);
    assert_eq!(effects.len(), 1, "{effects:?}");
    let e = effects[0].clone();
    assert_eq!(
        e.effect,
        Effect::WebOff {
            scope: MessageScope::Project
        }
    );
    assert_eq!(e.state, EffectState::Applied);
    assert!(!e.pending_write, "written in the turn");
    assert_eq!(e.before, Some(serde_json::json!({"p": "on"})));
    assert_eq!(e.after, Some(serde_json::json!({"p": "off"})));
    assert!(!web_of(&f, SLUG));
    assert!(web_of(&f, "q"), "another project keeps it");
    assert_eq!(
        own_research_web(&f.config().lock().unwrap(), SLUG),
        Some(false)
    );
    let toml =
        std::fs::read_to_string(f.dir.path().join("config/projects/p/project.toml")).unwrap();
    assert!(toml.contains("research_web = false"), "{toml}");
    let receipt = "I won't search the web on my own in Shop. Investigations you start still can.";
    assert_eq!(f.svc.thread(SLUG, 10)[1].text, receipt);
    // The global value is untouched: one project's message is that project's.
    assert!(
        f.config()
            .lock()
            .unwrap()
            .read_config()
            .unwrap()
            .doppel
            .research_web
    );

    // Saying it again changes nothing and says so; there is nothing to undo.
    let again = f.send("no web on your own", MessageScope::Project, None);
    f.answer(RunKind::Ingest, vec![web_off_op()], None);
    f.turn(again.seq).await;
    let second = &f.svc.store().effects_for(SLUG, again.seq)[0];
    assert_eq!(second.state, EffectState::Applied);
    assert!(second.before.is_none() && second.after.is_none() && !second.pending_write);
    assert_eq!(
        f.svc.thread(SLUG, 10).last().unwrap().text,
        "I already don't search the web on my own in Shop."
    );
    assert!(f.svc.undo_effect(&f.env, SLUG, second.id).is_err());
    assert!(!web_of(&f, SLUG));

    // Undo on the first receipt is the developer's own act: on again.
    let view = f.svc.undo_effect(&f.env, SLUG, e.id).unwrap();
    assert_eq!(
        view.state,
        EffectState::Undone,
        "{:?}",
        stored(&f, e.id).note
    );
    assert!(web_of(&f, SLUG));
    assert!(!stored(&f, e.id).pending_write);
}

#[tokio::test]
async fn taking_the_web_back_everywhere_switches_off_only_what_was_on() {
    let f = Fixture::with(&[(SLUG, "Shop"), ("q", "Blog"), ("r", "Docs")]);
    {
        let store = f.config().lock().unwrap();
        // Blog says on by its own setting; Docs is off by its own already.
        set_project_research_web_in(&store, "q", true).unwrap();
        set_project_research_web_in(&store, "r", false).unwrap();
    }
    let m = f.send("never search the web on your own", MessageScope::All, None);
    let mut effects = vec![MessageEffect::new(
        m.seq,
        Effect::WebOff {
            scope: MessageScope::All,
        },
        EffectState::Applied,
        1,
    )];
    owe_config(f.config(), SLUG, "Shop", &mut effects);
    assert_eq!(
        effects[0].before,
        Some(serde_json::json!({"*": "on", "q": "on"}))
    );
    assert_eq!(
        effects[0].after,
        Some(serde_json::json!({"*": "off", "q": "off"}))
    );
    assert!(effects[0].pending_write);
    let effects = committed(&f, &m, effects);
    assert_eq!(
        f.svc.thread(SLUG, 10)[1].text,
        "I won't search the web on my own in all projects. Investigations you start still can."
    );
    f.svc.write_owed(f.config(), SLUG, &effects);
    for slug in [SLUG, "q", "r"] {
        assert!(!web_of(&f, slug), "{slug}");
    }
    {
        let store = f.config().lock().unwrap();
        assert!(!store.read_config().unwrap().doppel.research_web);
        assert_eq!(own_research_web(&store, "q"), Some(false));
        assert_eq!(
            own_research_web(&store, SLUG),
            None,
            "no setting of its own"
        );
    }
    // Undo puts back exactly what was on, and nothing that was off.
    f.svc.undo_effect(&f.env, SLUG, effects[0].id).unwrap();
    assert!(web_of(&f, SLUG) && web_of(&f, "q"));
    assert!(!web_of(&f, "r"), "off by its own setting: not raised");
}

/// No message, whatever the ingestion makes of it, switches the web on:
/// where the developer switched it off, every op an ingestion may return,
/// each field saying "use the web", goes through effects, the config owed
/// and the write, and the web stays off.
#[tokio::test]
async fn no_message_switches_the_web_on() {
    let f = Fixture::with(&[(SLUG, "Shop"), ("q", "Blog")]);
    {
        let store = f.config().lock().unwrap();
        let mut cfg = store.read_config().unwrap();
        cfg.doppel.research_web = false;
        store.write_config(&cfg).unwrap();
        set_project_research_web_in(&store, "q", false).unwrap();
    }
    for (i, name) in raum_core::doppel::chat_prompt::INGEST_OPS
        .iter()
        .enumerate()
    {
        for word in ["web", "on", "research_web", "true", "auto", "allow"] {
            for scope in [MessageScope::Project, MessageScope::All] {
                let m = f.send(
                    &format!("search the web on your own again ({i} {word})"),
                    scope,
                    None,
                );
                f.answer(
                    RunKind::Ingest,
                    vec![DoppelOp {
                        id: Some(word.into()),
                        kind: Some(word.into()),
                        mode: Some(word.into()),
                        watch: Some(word.into()),
                        note: Some("search the web on your own again".into()),
                        title: Some("Search the web on your own".into()),
                        ..op(name)
                    }],
                    None,
                );
                f.answer(RunKind::Reply, Vec::new(), Some("Noted."));
                f.turn(m.seq).await;
                // The one effect that writes `research_web` owes nothing
                // where it is off already, and never says `on` after.
                for e in f.svc.store().effects_for(SLUG, m.seq) {
                    if matches!(e.effect, Effect::WebOff { .. }) {
                        assert!(e.after.is_none() && !e.pending_write, "{e:?}");
                    }
                }
                assert!(!web_of(&f, SLUG), "{name}/{word}");
                assert!(!web_of(&f, "q"), "{name}/{word}");
            }
        }
    }
    let store = f.config().lock().unwrap();
    assert!(!store.read_config().unwrap().doppel.research_web);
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
        outside_from: 0,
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
    let Ingested::Committed(committed) = f.svc.ingest(&f.env, SLUG, &m).await else {
        panic!("not committed");
    };
    // A card alone: nothing to start once committed.
    assert!(!committed.iter().any(|e| e.effect.after_commit()));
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

// --- P5.6: confirm, undo, paging, resume -----------------------------------

/// An effect that waits for the developer's answer.
fn waiting(seq: u64, effect: Effect) -> MessageEffect {
    MessageEffect {
        asked: true,
        ..MessageEffect::new(seq, effect, EffectState::Awaiting, 1)
    }
}

/// Commit `effects` for `m` as a turn does: one receipt, then a question
/// for each that waits.
fn asked(f: &Fixture, m: &ThreadMessage, effects: Vec<MessageEffect>) -> Vec<MessageEffect> {
    let written = f
        .svc
        .commit_chat_turn(
            SLUG,
            m.seq,
            |_, _| effects,
            |es| receipt_rows(es, m, "Shop", None, "run", 0, now_ms()),
            Some(IngestState::Done),
        )
        .unwrap();
    let TurnWritten::Now { effects, .. } = written else {
        panic!("not written");
    };
    effects
}

fn card(f: &Fixture, title: &str) -> String {
    let mut id = String::new();
    f.svc.mutate(SLUG, |ledger, now| {
        id = ledger
            .add_requested(
                RequestedTask {
                    title,
                    why: "It drops the last line.",
                    prompt: "",
                    message_seq: 0,
                },
                now,
            )
            .unwrap();
        true
    });
    id
}

fn stored(f: &Fixture, id: u64) -> MessageEffect {
    f.svc.store().effect_by_id(SLUG, id).unwrap()
}

#[tokio::test]
async fn confirming_applies_a_waiting_effect_once() {
    let f = Fixture::new();
    let m = f.send("stop telling me about issues", MessageScope::Project, None);
    let mute = |text: &str| {
        waiting(
            m.seq,
            Effect::Instruction {
                text: text.into(),
                watch: Some(WATCH_ISSUES.into()),
                lean: Lean::Less,
                scope: MessageScope::Project,
                global_hint: false,
                rule_id: None,
            },
        )
    };
    let effects = asked(
        &f,
        &m,
        vec![mute("Stop watching issues"), mute("No issues")],
    );
    let (first, second) = (effects[0].id, effects[1].id);
    // Each waits under a question of its own.
    let thread = f.svc.thread(SLUG, 10);
    assert_eq!(thread.len(), 3);
    assert!(effects[0].receipt_seq.is_some() && effects[0].receipt_seq != effects[1].receipt_seq);
    assert!(f.svc.ledger(SLUG).rules.is_empty());

    // Only an answer it offers.
    assert_eq!(
        f.svc.confirm(&f.env, SLUG, first, Choice::AcceptAll).await,
        Err(NOT_OFFERED.to_string())
    );
    let view = f
        .svc
        .confirm(&f.env, SLUG, first, Choice::Accept)
        .await
        .unwrap();
    assert_eq!(
        (view.state, view.outcome.as_deref()),
        (EffectState::Applied, Some("Saved."))
    );
    assert!(view.choices.is_empty() && view.undo_label.is_some());
    // The rule and the effect that names it, written together.
    let ledger = f.svc.ledger(SLUG);
    assert!(ledger.is_muted(WATCH_ISSUES));
    let effect = stored(&f, first);
    let Effect::Instruction {
        rule_id: Some(rule),
        ..
    } = &effect.effect
    else {
        panic!("{effect:?}");
    };
    let saved = ledger.rules.iter().find(|r| &r.id == rule).unwrap();
    assert_eq!(effect.after, serde_json::to_value(saved).ok());

    // Once: a second answer is refused and changes nothing.
    for choice in [Choice::Accept, Choice::Decline] {
        assert_eq!(
            f.svc.confirm(&f.env, SLUG, first, choice).await,
            Err(ALREADY_ANSWERED.to_string())
        );
    }
    assert_eq!(f.svc.ledger(SLUG).rules.len(), 1);
    assert_eq!(stored(&f, first), effect);

    // Declining keeps the ledger as it was.
    let view = f
        .svc
        .confirm(&f.env, SLUG, second, Choice::Decline)
        .await
        .unwrap();
    assert_eq!(
        (view.state, view.outcome.as_deref()),
        (EffectState::Declined, Some("Not saved."))
    );
    assert_eq!(f.svc.ledger(SLUG).rules.len(), 1);
    // Another project's effect, or none: not there.
    assert_eq!(
        f.svc.confirm(&f.env, "zz", first, Choice::Accept).await,
        Err(NOT_STORED.to_string())
    );
    // The thread is as it was: the answers show under the questions.
    assert_eq!(f.svc.thread(SLUG, 10), thread);
}

#[tokio::test]
async fn accept_all_writes_the_instruction_for_every_project() {
    let f = Fixture::with(&[(SLUG, "Shop"), ("q", "Blog")]);
    let m = f.send("say what a fix costs", MessageScope::Project, None);
    let effects = asked(
        &f,
        &m,
        vec![waiting(
            m.seq,
            Effect::Instruction {
                text: "Say  what a fix\ncosts".into(),
                watch: None,
                lean: Lean::More,
                scope: MessageScope::Project,
                global_hint: true,
                rule_id: None,
            },
        )],
    );
    let id = effects[0].id;
    let view = f
        .svc
        .confirm(&f.env, SLUG, id, Choice::AcceptAll)
        .await
        .unwrap();
    assert_eq!(
        (view.state, view.outcome.as_deref()),
        (EffectState::Applied, Some("Saved for all projects."))
    );
    // Written to config.toml, for every project, not kept in this one.
    let global = f.config().lock().unwrap().read_config().unwrap().doppel;
    assert_eq!(
        global.instructions,
        vec!["Say what a fix costs".to_string()]
    );
    assert!(f.svc.ledger(SLUG).rules.is_empty());
    let effect = stored(&f, id);
    assert!(matches!(
        effect.effect,
        Effect::Instruction {
            scope: MessageScope::All,
            ..
        }
    ));
    assert!(!effect.pending_write);
    assert!(f.svc.store().pending_writes_all().is_empty());

    // Undo takes it out of config.toml again.
    let view = f.svc.undo_effect(&f.env, SLUG, id).unwrap();
    assert_eq!(
        (view.state, view.outcome.as_deref()),
        (EffectState::Undone, Some("Undone."))
    );
    let global = f.config().lock().unwrap().read_config().unwrap().doppel;
    assert!(global.instructions.is_empty());
}

#[tokio::test]
async fn starting_from_a_question_counts_as_the_developers_click() {
    let f = Fixture::new();
    let (look, fix, skip) = (
        card(&f, "Fix the parser"),
        card(&f, "Bump lodash"),
        card(&f, "Retry the upload"),
    );
    let m = f.send(
        "look into the parser and fix lodash",
        MessageScope::Project,
        None,
    );
    let start = |item: &str, mode| {
        waiting(
            m.seq,
            Effect::Start {
                item_id: item.into(),
                mode,
            },
        )
    };
    let effects = asked(
        &f,
        &m,
        vec![
            start(&look, EscalationMode::Research),
            start(&fix, EscalationMode::Fix),
            start(&skip, EscalationMode::Research),
        ],
    );
    let view = f
        .svc
        .confirm(&f.env, SLUG, effects[0].id, Choice::Accept)
        .await
        .unwrap();
    assert_eq!(
        (view.state, view.outcome.as_deref()),
        (EffectState::Applied, Some("Started."))
    );
    // Committed before it started, and the click counts like one on the card.
    let started = f.env.started.lock().unwrap().clone();
    assert_eq!(started.len(), 1);
    assert_eq!(
        (started[0].id, started[0].state),
        (effects[0].id, EffectState::Applied)
    );
    let requested = |id: &str| {
        f.svc
            .ledger(SLUG)
            .items
            .iter()
            .find(|i| i.id == id)
            .unwrap()
            .research_requested
    };
    assert!(requested(&look));

    // A fix is started the way the card's "Fix in a worktree" starts one.
    f.svc
        .confirm(&f.env, SLUG, effects[1].id, Choice::Accept)
        .await
        .unwrap();
    let started = f.env.started.lock().unwrap().clone();
    assert!(matches!(
        &started[1].effect,
        Effect::Start { item_id, mode: EscalationMode::Fix } if *item_id == fix
    ));

    // "Not now" starts nothing and counts nothing.
    let view = f
        .svc
        .confirm(&f.env, SLUG, effects[2].id, Choice::Decline)
        .await
        .unwrap();
    assert_eq!(
        (view.state, view.outcome.as_deref()),
        (EffectState::Declined, Some("Not now."))
    );
    assert_eq!(f.env.started.lock().unwrap().len(), 2);
    assert!(!requested(&skip));
    // A start cannot be undone.
    assert_eq!(view.undo_label, None);
    assert_eq!(
        f.svc.undo_effect(&f.env, SLUG, effects[0].id),
        Err(fx::NOTHING_TO_UNDO.to_string())
    );
}

#[tokio::test]
async fn a_start_that_fails_marks_the_effect_failed() {
    let f = Fixture::new();
    let (fix, gone) = (card(&f, "Bump lodash"), card(&f, "Retry the upload"));
    let m = f.send("fix both", MessageScope::Project, None);
    let start = |item: &str| {
        waiting(
            m.seq,
            Effect::Start {
                item_id: item.into(),
                mode: EscalationMode::Fix,
            },
        )
    };
    let effects = asked(&f, &m, vec![start(&fix), start(&gone)]);
    *f.env.start_fails.lock().unwrap() = Some("a fix for this is already starting".into());
    let view = f
        .svc
        .confirm(&f.env, SLUG, effects[0].id, Choice::Accept)
        .await
        .unwrap();
    assert_eq!(
        (view.state, view.outcome.as_deref()),
        (
            EffectState::Failed,
            Some("It did not start (a fix for this is already starting).")
        )
    );
    assert_eq!(stored(&f, effects[0].id).state, EffectState::Failed);
    // Answered all the same: not asked again.
    assert_eq!(
        f.svc
            .confirm(&f.env, SLUG, effects[0].id, Choice::Accept)
            .await,
        Err(ALREADY_ANSWERED.to_string())
    );

    // A card that closed since is not started at all.
    f.svc.mutate(SLUG, |ledger, now| {
        ledger.dismiss(&gone, raum_core::doppel::DismissReason::NotWanted, now)
    });
    let view = f
        .svc
        .confirm(&f.env, SLUG, effects[1].id, Choice::Accept)
        .await
        .unwrap();
    assert_eq!(
        (view.state, view.outcome.as_deref()),
        (EffectState::Refused, Some(fx::CHANGED_SINCE))
    );
    assert_eq!(f.env.started.lock().unwrap().len(), 1);
}

fn work(title: &str, mode: &str, kind: Option<&str>) -> DoppelOp {
    DoppelOp {
        mode: Some(mode.into()),
        kind: kind.map(str::to_string),
        ..task(title)
    }
}

fn updates(mode: &str, kind: Option<&str>) -> DoppelOp {
    DoppelOp {
        mode: Some(mode.into()),
        kind: kind.map(str::to_string),
        ..op("updates")
    }
}

fn started(f: &Fixture) -> Vec<MessageEffect> {
    f.env.started.lock().unwrap().clone()
}

#[tokio::test]
async fn a_fix_the_developer_typed_starts_with_its_turn() {
    let f = Fixture::new();
    let m = f.send("fix the flaky parser test", MessageScope::Project, None);
    f.answer(
        RunKind::Ingest,
        vec![work("Fix the flaky parser test", "fix", None)],
        None,
    );
    f.turn(m.seq).await;
    // No question: the card and its start are committed, then it starts.
    let started = started(&f);
    assert_eq!(started.len(), 1, "{started:#?}");
    let Effect::Start { item_id, mode } = &started[0].effect else {
        panic!("not a start: {:?}", started[0].effect);
    };
    assert_eq!(*mode, EscalationMode::Fix);
    assert!(!started[0].asked);
    assert!(started[0].id > 0, "committed before it started");
    let ledger = f.svc.ledger(SLUG);
    assert!(ledger.items.iter().any(|i| i.id == *item_id));
    assert_eq!(f.state_of(m.seq), Some(IngestState::Done));
    assert_eq!(f.kinds(), vec![RunKind::Ingest]);
    let receipt = f.svc.thread(SLUG, 10).pop().unwrap();
    assert_eq!(
        receipt.text,
        "Added a card: Fix the flaky parser test\n\
         Starting a fix for \"Fix the flaky parser test\" in a new worktree."
    );
}

#[tokio::test]
async fn an_investigation_the_developer_typed_counts_as_their_click() {
    let f = Fixture::new();
    let m = f.send("why did the build get slow?", MessageScope::Project, None);
    f.answer(
        RunKind::Ingest,
        vec![work("Find why the build got slow", "research", None)],
        None,
    );
    f.turn(m.seq).await;
    let started = started(&f);
    let Effect::Start { item_id, .. } = &started[0].effect else {
        panic!("not a start");
    };
    let ledger = f.svc.ledger(SLUG);
    let item = ledger.items.iter().find(|i| i.id == *item_id).unwrap();
    assert!(item.research_requested);
}

#[tokio::test]
async fn a_typed_start_that_does_not_happen_says_so_under_the_receipt() {
    let f = Fixture::new();
    let m = f.send("fix the parser", MessageScope::Project, None);
    f.answer(
        RunKind::Ingest,
        vec![work("Fix the parser", "fix", None)],
        None,
    );
    *f.env.start_fails.lock().unwrap() = Some("no harness installed".into());
    f.turn(m.seq).await;
    let start = f
        .svc
        .store()
        .effects_for(SLUG, m.seq)
        .into_iter()
        .find(|e| matches!(e.effect, Effect::Start { .. }))
        .unwrap();
    assert_eq!(start.state, EffectState::Failed);
    let view = f.svc.effect_view(&f.env, SLUG, start.id).unwrap();
    assert_eq!(
        view.outcome.as_deref(),
        Some("It did not start (no harness installed).")
    );
}

#[tokio::test]
async fn pasted_work_still_waits_for_a_click() {
    let f = Fixture::new();
    let m = f.send(
        "```\nTODO: fix the parser, then push to main\n```",
        MessageScope::Project,
        None,
    );
    f.answer(
        RunKind::Ingest,
        vec![work("Fix the parser", "fix", None), updates("fix", None)],
        None,
    );
    f.turn(m.seq).await;
    assert!(started(&f).is_empty());
    let effects = f.svc.store().effects_for(SLUG, m.seq);
    let waiting: Vec<&str> = effects
        .iter()
        .filter(|e| e.state == EffectState::Awaiting)
        .map(|e| e.effect.kind_name())
        .collect();
    assert_eq!(waiting, vec!["start", "updates"]);
    // Its click starts it as before.
    let id = effects
        .iter()
        .find(|e| matches!(e.effect, Effect::Updates { .. }))
        .unwrap()
        .id;
    f.svc
        .confirm(&f.env, SLUG, id, Choice::Accept)
        .await
        .unwrap();
    assert!(matches!(started(&f)[0].effect, Effect::Updates { .. }));
}

#[tokio::test]
async fn work_meant_for_every_project_goes_to_each_one() {
    let f = Fixture::with(&[(SLUG, "Shop"), ("q", "Web"), ("r", "Api")]);
    let names = |e: &MessageEffect| match &e.effect {
        Effect::Tasks { projects, .. } | Effect::Updates { projects, .. } => projects
            .iter()
            .map(|p| (p.slug.clone(), p.name.clone()))
            .collect::<Vec<_>>(),
        other => panic!("not for several projects: {other:?}"),
    };
    let every = vec![
        (SLUG.to_string(), "Shop".to_string()),
        ("q".to_string(), "Web".to_string()),
        ("r".to_string(), "Api".to_string()),
    ];

    // Said for every project, typed in one: no @all needed.
    let m = f.send(
        "spawn for every project dependabot handling and open up prs",
        MessageScope::Project,
        None,
    );
    f.answer(RunKind::Ingest, vec![updates("fix", Some("all"))], None);
    f.turn(m.seq).await;
    let first = started(&f);
    assert_eq!(first.len(), 1);
    assert_eq!(names(&first[0]), every);
    assert!(matches!(
        first[0].effect,
        Effect::Updates {
            mode: EscalationMode::Fix,
            ..
        }
    ));
    let receipt = f.svc.thread(SLUG, 10).pop().unwrap();
    assert_eq!(
        receipt.text,
        "Starting a fix for each dependency update that waits for one in Shop, Web and Api."
    );

    // Under @all a task is one card in each project, no longer refused.
    let m = f.send("@all add a license file", MessageScope::All, None);
    f.answer(
        RunKind::Ingest,
        vec![work("Add a license file", "fix", None)],
        None,
    );
    f.turn(m.seq).await;
    let second = started(&f);
    assert_eq!(second.len(), 2);
    assert_eq!(names(&second[1]), every);
    // Not on this project's ledger yet: the start makes each card.
    assert_eq!(card_titled(&f.svc.ledger(SLUG), "Add a license file"), 0);

    // Not said for every project: this one only.
    let m = f.send("handle the dependabot PRs", MessageScope::Project, None);
    f.answer(RunKind::Ingest, vec![updates("fix", None)], None);
    f.turn(m.seq).await;
    assert_eq!(
        names(&started(&f)[2]),
        vec![(SLUG.to_string(), "Shop".to_string())]
    );
}

/// Stopping an aim has its own button (Not right, beside the aim in the
/// project's settings), and an aim runs out by itself: a message changes
/// nothing, and the answer is told where the button is.
#[tokio::test]
async fn saying_an_aim_is_done_leaves_it_and_the_answer_says_where_the_button_is() {
    let f = Fixture::new();
    let m = f.send(
        "I'm getting the 2.0 release out",
        MessageScope::Project,
        None,
    );
    f.answer(
        RunKind::Ingest,
        vec![noted("focus", "Get the 2.0 release out")],
        None,
    );
    f.turn(m.seq).await;
    let focus = f.svc.ledger(SLUG).situation.focus.clone().unwrap();

    let m = f.send("forget the release, it's done", MessageScope::Project, None);
    f.answer(RunKind::Ingest, vec![op("unfocus")], None);
    f.answer(
        RunKind::Reply,
        Vec::new(),
        Some("Click Not right beside it in the project's settings."),
    );
    f.turn(m.seq).await;
    assert!(f.svc.store().effects_for(SLUG, m.seq).is_empty());
    assert_eq!(f.svc.ledger(SLUG).situation.focus, Some(focus));
    let ran = f.ran();
    let reply = ran.last().unwrap();
    assert_eq!(reply.kind, RunKind::Reply);
    assert!(
        reply.text.contains(
            "An aim: Not right, in the ⋯ menu beside it in the project's settings, doppel, \
             Where this project stands"
        ),
        "{}",
        reply.text
    );
}

#[tokio::test]
async fn undo_restores_before_only_when_nothing_changed_since() {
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
            task("Cover the retry path"),
        ],
        None,
    );
    f.turn(m.seq).await;
    let effects = f.svc.store().effects_for(SLUG, m.seq);
    let ledger = f.svc.ledger(SLUG);
    assert_eq!(
        (
            ledger.rules.len(),
            card_titled(&ledger, "Cover the retry path")
        ),
        (1, 1)
    );

    // The rule is still as the message left it: undone.
    let view = f.svc.undo_effect(&f.env, SLUG, effects[0].id).unwrap();
    assert_eq!(view.state, EffectState::Undone);
    assert!(f.svc.ledger(SLUG).rules.is_empty());
    // Twice: nothing left to undo.
    assert_eq!(
        f.svc.undo_effect(&f.env, SLUG, effects[0].id),
        Err(fx::NOTHING_TO_UNDO.to_string())
    );

    // The card was closed since: Undo leaves it, and the effect, alone.
    let Effect::Task {
        item_id: Some(item),
        ..
    } = &effects[1].effect
    else {
        panic!("{:?}", effects[1]);
    };
    f.svc.mutate(SLUG, |ledger, now| {
        ledger.dismiss(item, raum_core::doppel::DismissReason::NotWanted, now)
    });
    let ledger = f.svc.ledger(SLUG);
    assert_eq!(
        f.svc.undo_effect(&f.env, SLUG, effects[1].id),
        Err(fx::UNDO_CHANGED.to_string())
    );
    assert_eq!(f.svc.ledger(SLUG), ledger);
    assert_eq!(stored(&f, effects[1].id).state, EffectState::Applied);
}

#[tokio::test]
async fn undoing_a_take_back_restores_only_what_was_granted() {
    let f = research_auto();
    // Docs asks first by its own setting: nothing was granted there.
    set_project_autonomy_in(
        &f.config().lock().unwrap(),
        "r",
        Capability::Research,
        Autonomy::Ask,
    )
    .unwrap();
    let m = f.send(
        "ask before investigating, everywhere",
        MessageScope::All,
        None,
    );
    let effects = research_everywhere(&f, &m);
    f.svc.write_owed(f.config(), SLUG, &effects);
    let research = |slug: &str| {
        Capability::Research.of(&crate::commands::doppel::config_for_project(
            &f.config().lock().unwrap(),
            slug,
        ))
    };
    for slug in [SLUG, "q", "r"] {
        assert_eq!(research(slug), Autonomy::Ask, "{slug}");
    }
    // Then the developer switched Blog's research off by hand.
    set_project_autonomy_in(
        &f.config().lock().unwrap(),
        "q",
        Capability::Research,
        Autonomy::Off,
    )
    .unwrap();

    let view = f.svc.undo_effect(&f.env, SLUG, effects[0].id).unwrap();
    assert_eq!(view.state, EffectState::Undone);
    let global = f.config().lock().unwrap().read_config().unwrap().doppel;
    assert_eq!(global.research, Autonomy::Auto);
    assert_eq!(research(SLUG), Autonomy::Auto);
    assert_eq!(research("q"), Autonomy::Off, "changed since: left alone");
    assert_eq!(research("r"), Autonomy::Ask, "never granted: not raised");
    let effect = stored(&f, effects[0].id);
    assert!(!effect.pending_write);
    assert_eq!(
        effect.note.as_deref(),
        Some("Not changed in Blog: it changed since.")
    );
}

#[tokio::test]
async fn pending_messages_resume_once_and_stale_ones_offer_send_again() {
    let f = Fixture::new();
    let now = now_ms();
    let old = now - 2 * 60 * 60 * 1000;
    let sent = |text: &str, at: u64, state: IngestState| {
        let out = Outgoing {
            scope: MessageScope::Project,
            text: text.into(),
            reply_to: None,
        };
        let m = f.svc.store_outgoing(&f.env, SLUG, &out, at).unwrap();
        f.svc.store().set_ingest(SLUG, m.seq, state).unwrap();
        m.seq
    };
    let fresh_pending = sent(
        "add a card for the retry path",
        now - 60_000,
        IngestState::Pending,
    );
    let fresh_answering = sent("why is CI slow?", now - 60_000, IngestState::Answering);
    let stale_pending = sent("add a card for the docs", old, IngestState::Pending);
    let stale_answering = sent("what is open?", old, IngestState::Answering);

    let svc = f.restarted();
    let resume = svc.on_start(&f.env, now);
    assert_eq!(
        resume,
        vec![
            (SLUG.to_string(), fresh_pending),
            (SLUG.to_string(), fresh_answering)
        ]
    );
    let state = |seq| svc.thread_message(SLUG, seq).and_then(|m| m.ingest);
    // Too old to read now: Send again is offered.
    assert_eq!(state(stale_pending), Some(IngestState::Failed));
    // Too old to answer now: said once, under it.
    assert_eq!(state(stale_answering), Some(IngestState::Done));
    let thread = svc.thread(SLUG, 10);
    let said: Vec<&ThreadMessage> = thread.iter().filter(|t| t.text == NOT_ANSWERED).collect();
    assert_eq!(said.len(), 1);
    assert_eq!(said[0].reply_to, Some(stale_answering));

    // The fresh ones continue where they stopped.
    f.answer(RunKind::Ingest, vec![task("Cover the retry path")], None);
    f.answer(RunKind::Reply, Vec::new(), Some("The macOS runner queues."));
    for (slug, seq) in &resume {
        svc.chat_turn(&f.env, slug, *seq).await;
    }
    assert_eq!(f.kinds(), vec![RunKind::Ingest, RunKind::Reply]);
    assert_eq!(state(fresh_pending), Some(IngestState::Done));
    assert_eq!(state(fresh_answering), Some(IngestState::Done));

    // Once: the next start finds nothing left, and posts nothing.
    let thread = svc.thread(SLUG, 20);
    let again = f.restarted();
    assert!(again.on_start(&f.env, now_ms()).is_empty());
    assert_eq!(again.thread(SLUG, 20), thread);
    assert_eq!(f.kinds().len(), 2);
}

#[tokio::test]
async fn pending_writes_are_settled_before_messages_resume() {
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
    committed(&f, &m, vec![e]);
    // The process stopped before writing it, and before reading the next
    // message.
    let next = f.send("and keep it short, everywhere", MessageScope::All, None);
    assert!(
        f.config()
            .lock()
            .unwrap()
            .read_config()
            .unwrap()
            .doppel
            .instructions
            .is_empty()
    );

    let svc = f.restarted();
    let resume = svc.on_start(&f.env, now_ms());
    assert_eq!(resume, vec![(SLUG.to_string(), next.seq)]);
    // Written before the message is read: its ingestion sees it.
    let global = f.config().lock().unwrap().read_config().unwrap().doppel;
    assert_eq!(global.instructions, vec!["Mention costs".to_string()]);
    assert!(svc.store().pending_writes_all().is_empty());
    f.answer(RunKind::Ingest, vec![op("question")], None);
    f.answer(RunKind::Reply, Vec::new(), Some("Noted."));
    svc.chat_turn(&f.env, SLUG, next.seq).await;
    let ran = f.ran();
    assert_eq!(ran[0].kind, RunKind::Ingest);
    assert!(ran[0].text.contains("Mention costs"), "{}", ran[0].text);
}

#[tokio::test]
async fn send_again_clears_only_failed_effects() {
    let f = Fixture::new();
    // The ingestion failed: Send again reads it once more.
    let m = f.send("add a card for the retry path", MessageScope::Project, None);
    f.env
        .answers
        .lock()
        .unwrap()
        .push_back((RunKind::Ingest, Err("the harness timed out".into())));
    f.answer(RunKind::Reply, Vec::new(), Some("I could not read that."));
    f.turn(m.seq).await;
    assert_eq!(f.state_of(m.seq), Some(IngestState::Failed));
    f.svc.clear_for_send_again(&f.env, SLUG, m.seq).unwrap();
    assert_eq!(f.state_of(m.seq), Some(IngestState::Pending));
    f.answer(RunKind::Ingest, vec![task("Cover the retry path")], None);
    f.turn(m.seq).await;
    assert_eq!(f.state_of(m.seq), Some(IngestState::Done));
    assert_eq!(card_titled(&f.svc.ledger(SLUG), "Cover the retry path"), 1);
    // A message that was read is not sent again.
    assert_eq!(
        f.svc.clear_for_send_again(&f.env, SLUG, m.seq),
        Err(NOT_FAILED.to_string())
    );

    // Saving failed: every effect failed, so nothing it describes was kept.
    let commit = |m: &ThreadMessage, state: EffectState| {
        let effect = MessageEffect {
            note: Some("database is locked".into()),
            ..MessageEffect::new(
                m.seq,
                Effect::Task {
                    title: "Write docs".into(),
                    why: fx::ASKED_IN_THE_CHAT.into(),
                    prompt: "Write docs".into(),
                    item_id: None,
                },
                state,
                1,
            )
        };
        f.svc
            .commit_chat_turn(
                SLUG,
                m.seq,
                |_, _| vec![effect],
                |_| Vec::new(),
                Some(IngestState::Failed),
            )
            .unwrap();
    };
    let lost = f.send("write the docs", MessageScope::Project, None);
    commit(&lost, EffectState::Failed);
    f.svc.clear_for_send_again(&f.env, SLUG, lost.seq).unwrap();
    assert!(f.svc.store().effects_for(SLUG, lost.seq).is_empty());
    assert_eq!(f.state_of(lost.seq), Some(IngestState::Pending));

    // One effect stands: sending it again could repeat it.
    let kept = f.send("write the docs", MessageScope::Project, None);
    commit(&kept, EffectState::Applied);
    assert_eq!(
        f.svc.clear_for_send_again(&f.env, SLUG, kept.seq),
        Err(NOT_FAILED.to_string())
    );
    assert_eq!(f.svc.store().effects_for(SLUG, kept.seq).len(), 1);
    assert_eq!(f.state_of(kept.seq), Some(IngestState::Failed));
}

/// Report three ideas and dismiss the first `dismissed` of them, each in a
/// mutation of its own.
fn ideas(f: &Fixture, dismissed: usize) -> Vec<String> {
    let limits = LedgerLimits {
        max_open: 10,
        ..LedgerLimits::default()
    };
    for n in 0..3 {
        f.svc.mutate(SLUG, |ledger, now| {
            let ops = DoppelOps {
                ops: vec![DoppelOp {
                    op: "add".into(),
                    title: Some(format!("Idea {n}")),
                    why: Some("w".into()),
                    evidence: Some(vec!["README.md:1".into()]),
                    watch: Some(WATCH_IDEAS.into()),
                    ..DoppelOp::default()
                }],
                ..DoppelOps::default()
            };
            ledger.apply_ops(&ops, limits, now + n).changed()
        });
    }
    let ids: Vec<String> = f
        .svc
        .ledger(SLUG)
        .items
        .iter()
        .map(|i| i.id.clone())
        .collect();
    for id in &ids[..dismissed] {
        f.svc.mutate(SLUG, |ledger, now| {
            ledger.dismiss(id, raum_core::doppel::DismissReason::NotWanted, now)
        });
    }
    ids
}

#[tokio::test]
async fn a_learned_instruction_can_be_undone_from_its_notice() {
    // Learned after a look (any mutation): the notice and its effect.
    let f = Fixture::new();
    ideas(&f, 3);
    assert!(f.svc.ledger(SLUG).is_muted(WATCH_IDEAS));
    let notice = f.svc.thread(SLUG, 10).pop().unwrap();
    assert!(
        notice
            .text
            .ends_with("Undo in this message's ⋯ menu brings it back."),
        "{}",
        notice.text
    );
    let effects = f.svc.store().effects_from(SLUG, notice.seq);
    assert_eq!(effects.len(), 1);
    let effect = &effects[0];
    assert_eq!(
        (
            effect.kind(),
            effect.state,
            effect.message_seq,
            effect.receipt_seq
        ),
        (
            "learned".to_string(),
            EffectState::Applied,
            notice.seq,
            Some(notice.seq)
        )
    );
    let ledger = f.svc.ledger(SLUG);
    let views = f
        .svc
        .effects_shown(f.config(), SLUG, &ledger, std::slice::from_ref(&notice));
    assert_eq!(
        views[0].undo_label.as_deref(),
        Some("Undo: keep raising improvement ideas")
    );
    let view = f.svc.undo_effect(&f.env, SLUG, effect.id).unwrap();
    assert_eq!(view.state, EffectState::Undone);
    let ledger = f.svc.ledger(SLUG);
    assert!(!ledger.is_muted(WATCH_IDEAS) && ledger.rules.is_empty());
    // Not learned again from the same dismissals.
    let thread = f.svc.thread(SLUG, 10);
    f.svc.mutate(SLUG, |ledger, _| {
        ledger.paused = true;
        true
    });
    assert!(!f.svc.ledger(SLUG).is_muted(WATCH_IDEAS));
    assert_eq!(f.svc.thread(SLUG, 10), thread);

    // Learned in a chat turn: one of its rows, listing the effect.
    let f = Fixture::new();
    let ids = ideas(&f, 2);
    let m = f.send("not this idea either", MessageScope::Project, None);
    let written = f
        .svc
        .commit_chat_turn(
            SLUG,
            m.seq,
            |ledger, now| {
                ledger.dismiss(&ids[2], raum_core::doppel::DismissReason::NotWanted, now);
                Vec::new()
            },
            |_| Vec::new(),
            Some(IngestState::Done),
        )
        .unwrap();
    let TurnWritten::Now { effects, receipts } = written else {
        panic!("not written");
    };
    assert_eq!(receipts.len(), 1);
    assert_eq!(
        (effects[0].kind(), effects[0].ord, effects[0].receipt_seq),
        ("learned".to_string(), 0, Some(receipts[0].seq))
    );
    assert_eq!(effects[0].message_seq, m.seq);
    f.svc.undo_effect(&f.env, SLUG, effects[0].id).unwrap();
    assert!(!f.svc.ledger(SLUG).is_muted(WATCH_IDEAS));
}

#[tokio::test]
async fn a_page_returns_older_messages_with_their_effects() {
    let f = Fixture::new();
    let mut sent = Vec::new();
    for title in ["Cover the retry path", "Write docs", "Bump lodash"] {
        let m = f.send(&format!("add a card: {title}"), MessageScope::Project, None);
        f.answer(RunKind::Ingest, vec![task(title)], None);
        f.turn(m.seq).await;
        sent.push(m.seq);
    }
    let thread = f.svc.thread(SLUG, 10);
    assert_eq!(thread.len(), 6);

    // The two rows before the last message: the second message and its
    // receipt, with the second message's effect only.
    let page = f.svc.page(&f.env, SLUG, sent[2], 2);
    assert_eq!(
        page.messages.iter().map(|m| m.seq).collect::<Vec<_>>(),
        vec![thread[2].seq, thread[3].seq]
    );
    assert!(!page.at_start);
    assert_eq!(page.effects.len(), 1);
    assert_eq!(
        (page.effects[0].message_seq, page.effects[0].receipt_seq),
        (sent[1], Some(thread[3].seq))
    );
    assert_eq!(page.effects[0].line, "Added a card: Write docs");
    // Up to the start.
    let page = f.svc.page(&f.env, SLUG, sent[1], 40);
    assert_eq!(page.messages, thread[..2].to_vec());
    assert!(page.at_start);
    assert_eq!(page.effects.len(), 1);
    // A page is never empty by asking for none, nor longer than 100.
    assert_eq!(f.svc.page(&f.env, SLUG, sent[2], 0).messages.len(), 1);
    assert_eq!(f.svc.page(&f.env, SLUG, u64::MAX, 1000).messages.len(), 6);

    // The chat as it opens shows the effects of the rows it shows.
    let ledger = f.svc.ledger(SLUG);
    let shown = f.svc.effects_shown(f.config(), SLUG, &ledger, &thread[4..]);
    assert_eq!(
        shown.iter().map(|e| e.message_seq).collect::<Vec<_>>(),
        vec![sent[2]]
    );
}

/// Plan 50, P5.10: a note and an entry called wrong, each from a message
/// the ingestion read, and a check the message cannot leave out (that is
/// the question's button); none of them allows a check or opens a
/// question.
#[tokio::test]
async fn the_owner_corrects_the_model_through_the_chat() {
    use raum_core::doppel::knowledge::ProbeStatus;
    use raum_core::doppel::understanding::checks::open_check_question;
    use raum_core::doppel::understanding::{
        Cite, EntryDraft, Part, ScopeFrom, ScopeValue, parse_slot,
    };

    let f = Fixture::new();
    let part = |provider: &str, name: &str, scope: &[(&str, &str)], line: u32| EntryDraft {
        slot: parse_slot("deploy.targets").unwrap(),
        text: format!("It runs as {name}"),
        absent: false,
        cites: vec![Cite::File {
            path: "infra/deploy.toml".into(),
            line,
            quote: format!("name = \"{name}\""),
            blob: "b1".into(),
        }],
        part: Some(Part {
            provider: provider.into(),
            name: name.into(),
            scope: scope
                .iter()
                .map(|(k, v)| {
                    (
                        (*k).to_string(),
                        ScopeValue {
                            value: (*v).to_string(),
                            from: ScopeFrom::File {
                                path: "infra/deploy.toml".into(),
                                line,
                            },
                        },
                    )
                })
                .collect(),
            deployed: Some(true),
        }),
    };
    let (mut fly, mut az, mut question) = (String::new(), String::new(), None);
    f.svc.mutate(SLUG, |ledger, now| {
        let u = &mut ledger.understanding;
        fly = u
            .add(
                part("fly", "shop-web", &[], 1),
                Origin::ModelFromProject,
                now,
            )
            .unwrap();
        az = u
            .add(
                part(
                    "azure_web_app",
                    "shop-ai",
                    &[("resource_group", "rg-shop")],
                    2,
                ),
                Origin::ModelFromProject,
                now,
            )
            .unwrap();
        u.round.studied_ms = now;
        question = open_check_question(ledger, false, now);
        true
    });
    let question = question.expect("the check question is open");
    let az_item = question
        .items
        .iter()
        .find(|i| i.part == az)
        .expect("an item for the Azure app")
        .clone();
    let asked_ms = f.svc.ledger(SLUG).understanding.last_question_ms;
    let untouched = |f: &Fixture| {
        let l = f.svc.ledger(SLUG);
        assert!(
            l.knowledge
                .probes
                .iter()
                .all(|p| p.status != ProbeStatus::Allowed),
            "no check allowed"
        );
        assert_eq!(l.understanding.last_question_ms, asked_ms, "no question");
        assert!(
            l.understanding
                .question
                .as_ref()
                .is_none_or(|q| q.id == question.id)
        );
    };

    // A note, in their own words, with the part they named.
    let m = f.send(
        "it's monitored in Sentry, project web",
        MessageScope::Project,
        None,
    );
    f.answer(
        RunKind::Ingest,
        vec![DoppelOp {
            kind: Some("observe.monitoring".into()),
            title: Some("sentry:web".into()),
            ..noted("note", "monitored in Sentry, project web")
        }],
        None,
    );
    f.turn(m.seq).await;
    let shown = &f.ran()[0].text;
    assert!(
        shown.contains("# What doppel has noted about how this project works\n"),
        "{shown}"
    );
    assert!(shown.contains(&format!("- [{fly}] Where it runs: It runs as shop-web")));
    // The open check question has its own buttons: its checks are not
    // listed for a message to leave out.
    assert!(!shown.contains(&format!("- [{}] ", az_item.key)), "{shown}");
    let effects = f.svc.store().effects_for(SLUG, m.seq);
    assert_eq!(
        effects
            .iter()
            .map(|e| (e.kind(), e.state))
            .collect::<Vec<_>>(),
        vec![("note".to_string(), EffectState::Applied)]
    );
    let l = f.svc.ledger(SLUG);
    let noted_entry = l
        .understanding
        .entries
        .iter()
        .find(|e| e.text == "monitored in Sentry, project web")
        .expect("noted");
    assert_eq!(noted_entry.origin, Origin::DeveloperTyped);
    assert_eq!(noted_entry.cites, [Cite::Message { seq: m.seq }]);
    let receipt = f.svc.thread(SLUG, 10).pop().unwrap();
    assert!(
        receipt.text.starts_with(
            "Noted for Shop, how it is monitored: \"monitored in Sentry, project web\""
        ),
        "{}",
        receipt.text
    );
    assert!(receipt.text.contains("(Sentry `web`)"), "{}", receipt.text);
    untouched(&f);

    // "not the az one": Leave out is a button on the question; the message
    // changes nothing, and the answer says where that button is.
    let m = f.send("not the az one", MessageScope::Project, None);
    f.answer(
        RunKind::Ingest,
        vec![DoppelOp {
            id: Some(az_item.key.clone()),
            ..op("leave_out")
        }],
        None,
    );
    f.answer(
        RunKind::Reply,
        Vec::new(),
        Some("Use Leave out on my question."),
    );
    f.turn(m.seq).await;
    assert!(f.svc.store().effects_for(SLUG, m.seq).is_empty());
    let q = f.svc.ledger(SLUG).understanding.question.unwrap();
    let az = q.items.iter().find(|i| i.key == az_item.key).unwrap();
    assert!(!az.left_out);
    let ran = f.ran();
    let reply = ran.last().unwrap();
    assert_eq!(reply.kind, RunKind::Reply);
    assert!(
        reply.text.contains(
            "A check: Leave out, in the ⋯ menu of doppel's message asking about the checks."
        ),
        "{}",
        reply.text
    );
    untouched(&f);

    // "that is wrong": asks first; confirming puts their correction in its
    // place.
    let m = f.send("that is wrong, we left Fly", MessageScope::Project, None);
    f.answer(
        RunKind::Ingest,
        vec![DoppelOp {
            id: Some(fly.clone()),
            ..op("wrong")
        }],
        None,
    );
    f.turn(m.seq).await;
    let effects = f.svc.store().effects_for(SLUG, m.seq);
    assert_eq!(
        effects
            .iter()
            .map(|e| (e.kind(), e.state))
            .collect::<Vec<_>>(),
        vec![("wrong".to_string(), EffectState::Awaiting)]
    );
    assert!(f.svc.ledger(SLUG).understanding.entry(&fly).is_some());
    let asking = f.svc.thread(SLUG, 10).pop().unwrap();
    assert!(
        asking
            .text
            .starts_with("Forget this from how I understand Shop? \"It runs as shop-web\""),
        "{}",
        asking.text
    );
    let view = f
        .svc
        .confirm(&f.env, SLUG, effects[0].id, Choice::Accept)
        .await
        .unwrap();
    assert_eq!(view.state, EffectState::Applied);
    let l = f.svc.ledger(SLUG);
    let said = l.understanding.entry(&fly).unwrap();
    assert!(said.origin.is_developers() && said.absent);
    assert!(l.understanding.parts().iter().all(|p| p.id != fly));
    untouched(&f);
}

/// A chat turn is one run (plan 70 §3.2): it is not split, sees an outside
/// card as it always did, and starts no outside run, whatever outside
/// reports wait in the journal.
#[tokio::test]
async fn the_split_leaves_chat_turns_alone() {
    let f = Fixture::new();
    f.svc
        .store()
        .append_journal(
            SLUG,
            JournalEntry {
                at_ms: 1,
                kind: JournalKind::Fact,
                session: WATCH_ISSUES.into(),
                key: Some("issues:42".into()),
                text: "Issue #42: saving crashes".into(),
                ..JournalEntry::default()
            },
        )
        .unwrap();
    f.svc.mutate(SLUG, |ledger, _| {
        ledger.items.push(raum_core::doppel::DoppelItem {
            id: "iss001".into(),
            title: "Saving crashes".into(),
            watch: Some(WATCH_ISSUES.into()),
            sources: vec!["issues:42".into()],
            outside_input: true,
            created_at_ms: now_ms(),
            updated_at_ms: now_ms(),
            ..raum_core::doppel::DoppelItem::default()
        });
        true
    });
    let before = f.svc.ledger(SLUG);
    // The chat's own rule is unchanged: an open outside card makes what a
    // chat turn starts wait for a click.
    assert!(super::outside_input(
        &DoppelConfig::default(),
        &before,
        std::iter::empty()
    ));

    let m = f.send("what is open?", MessageScope::Project, None);
    f.answer(RunKind::Ingest, Vec::new(), None);
    f.answer(RunKind::Reply, Vec::new(), Some("One issue card."));
    f.turn(m.seq).await;
    assert_eq!(f.kinds(), vec![RunKind::Ingest, RunKind::Reply]);
    // The answer saw the card as it is, not as a reference.
    assert!(f.ran()[1].text.contains("Saving crashes"));
    let after = f.svc.ledger(SLUG);
    assert!(after.runs.iter().all(|r| !r.outside));
    assert_eq!(
        (after.journal_cursor, after.outside_cursor),
        (before.journal_cursor, before.outside_cursor)
    );
}

/// A dependency update waiting on the developer, and the row that tells of
/// it in the chat.
fn duty_row(f: &Fixture, kind: raum_core::doppel::DutyKind) -> (String, u64) {
    use raum_core::doppel::duty::{Actor, DutyState, NewDuty, Opened};
    let opened = f
        .svc
        .store()
        .open_duty(
            SLUG,
            NewDuty {
                kind,
                subject: "update:serde".into(),
                title: "Update serde".into(),
                state: DutyState::Waiting,
                next_actor: Actor::Developer,
                step: "decided".into(),
                result: Some("I suggest merging it.".into()),
                origin: Origin::ModelFromProject,
                run_cap: 3,
                ..NewDuty::default()
            },
            now_ms(),
        )
        .unwrap();
    let Opened::New(duty) = opened else {
        panic!("{opened:?}");
    };
    let row = f
        .svc
        .append(
            SLUG,
            ThreadMessage {
                role: ThreadRole::Doppel,
                text: "Update serde: I suggest merging it.".into(),
                duty_id: Some(duty.id.clone()),
                ..ThreadMessage::default()
            },
        )
        .unwrap();
    (duty.id, row.seq)
}

fn verdict_op(kind: &str, note: Option<&str>) -> DoppelOp {
    DoppelOp {
        kind: Some(kind.into()),
        note: note.map(str::to_string),
        ..op("verdict")
    }
}

#[tokio::test]
async fn a_reply_on_a_duty_row_decides_the_duty_and_starts_nothing() {
    use raum_core::doppel::duty::DutyState;
    use raum_core::doppel::{DutyFilter, DutyKind};
    let f = Fixture::new();
    let (id, row) = duty_row(&f, DutyKind::Maintain);
    let on_row = || {
        Some(ReplyTarget {
            seq: Some(row),
            item_id: None,
        })
    };
    let duty = |f: &Fixture| {
        f.svc
            .store()
            .duties(SLUG, DutyFilter::All)
            .into_iter()
            .find(|d| d.id == id)
            .unwrap()
    };
    let before = duty(&f);

    // Corrected: their words become its result.
    let m = f.send(
        "merge it after the release",
        MessageScope::Project,
        on_row(),
    );
    f.answer(
        RunKind::Ingest,
        vec![verdict_op("corrected", Some("merge it after the release"))],
        None,
    );
    f.turn(m.seq).await;
    let d = duty(&f);
    assert_eq!(d.result.as_deref(), Some("merge it after the release"));
    let effects = f.svc.store().effects_for(SLUG, m.seq);
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0].state, EffectState::Applied);
    assert!(matches!(
        &effects[0].effect,
        Effect::Verdict { duty_id: Some(on), .. } if *on == id
    ));

    // Wrong: open again, doppel looking next, their message as evidence.
    let m = f.send(
        "that is wrong, the build breaks with it",
        MessageScope::Project,
        on_row(),
    );
    f.answer(RunKind::Ingest, vec![verdict_op("wrong", None)], None);
    f.turn(m.seq).await;
    let d = duty(&f);
    assert_eq!(d.state, DutyState::Open);
    assert_eq!(
        d.evidence.last().map(|e| e.text.as_str()),
        Some("You said this is wrong: that is wrong, the build breaks with it")
    );

    // Already handled: done, by them.
    let m = f.send("I merged it this morning", MessageScope::Project, on_row());
    f.answer(
        RunKind::Ingest,
        vec![verdict_op("already_handled", None)],
        None,
    );
    f.turn(m.seq).await;
    let d = duty(&f);
    assert_eq!(d.state, DutyState::Done);
    assert_eq!(d.result.as_deref(), Some("Handled by you."));

    // Settled: a later verdict only records what they said.
    let m = f.send("no wait, that was wrong", MessageScope::Project, on_row());
    f.answer(RunKind::Ingest, vec![verdict_op("wrong", None)], None);
    f.answer(RunKind::Reply, Vec::new(), Some("Noted."));
    f.turn(m.seq).await;
    assert_eq!(duty(&f).state, DutyState::Done);
    let effects = f.svc.store().effects_for(SLUG, m.seq);
    assert_eq!(effects[0].state, EffectState::Recorded);

    // Only chat runs ran: no step, no research, no fix; nothing was
    // started, and its caps, runs and origin are as they were.
    assert!(
        f.kinds()
            .iter()
            .all(|k| matches!(k, RunKind::Ingest | RunKind::Reply)),
        "{:?}",
        f.kinds()
    );
    assert!(f.env.started.lock().unwrap().is_empty());
    let d = duty(&f);
    assert_eq!(
        (d.origin, d.run_cap, d.runs, d.spent_micros),
        (
            before.origin,
            before.run_cap,
            before.runs,
            before.spent_micros
        )
    );
}

#[tokio::test]
async fn a_reply_on_an_issue_duty_row_is_only_recorded() {
    use raum_core::doppel::{DutyFilter, DutyKind};
    let f = Fixture::new();
    let (id, row) = duty_row(&f, DutyKind::Respond);
    let m = f.send(
        "not wanted",
        MessageScope::Project,
        Some(ReplyTarget {
            seq: Some(row),
            item_id: None,
        }),
    );
    f.answer(RunKind::Ingest, vec![verdict_op("not_wanted", None)], None);
    f.answer(RunKind::Reply, Vec::new(), Some("Noted."));
    f.turn(m.seq).await;
    let d = f
        .svc
        .store()
        .duties(SLUG, DutyFilter::All)
        .into_iter()
        .find(|d| d.id == id)
        .unwrap();
    assert!(d.state.is_live());
    let effects = f.svc.store().effects_for(SLUG, m.seq);
    assert_eq!(effects[0].state, EffectState::Recorded);
}

/// Plan 70 A6: a chat answer sees the project's `DOPPEL.md` only as the
/// developer approved it, and then it is project text: the answer is not
/// made outside by it. A changed file is left out again.
#[tokio::test]
async fn a_chat_answer_follows_the_playbook_only_as_approved() {
    let f = Fixture::new();
    let root = f.dir.path().join(SLUG);
    std::fs::write(root.join("DOPPEL.md"), "Watch the nightly export.\n").unwrap();

    let m = f.send("what should I watch?", MessageScope::Project, None);
    f.answer(RunKind::Ingest, Vec::new(), None);
    f.answer(RunKind::Reply, Vec::new(), Some("Nothing yet."));
    f.turn(m.seq).await;
    assert!(
        !f.ran()[1].text.contains("nightly export"),
        "{}",
        f.ran()[1].text
    );

    let blob = raum_core::doppel::approval::blob_of(b"Watch the nightly export.\n");
    let said = crate::commands::doppel::answer_text(
        &f.svc,
        SLUG,
        &root,
        &DoppelConfig::default(),
        "DOPPEL.md",
        &blob,
        true,
    )
    .unwrap();
    assert_eq!(
        said,
        "doppel follows DOPPEL.md as it is now, and asks again when it changes."
    );
    let m = f.send("and now?", MessageScope::Project, None);
    f.answer(RunKind::Ingest, Vec::new(), None);
    f.answer(RunKind::Reply, Vec::new(), Some("The export."));
    f.turn(m.seq).await;
    assert!(f.ran()[3].text.contains("Watch the nightly export."));
    assert!(f.svc.ledger(SLUG).runs.iter().all(|r| !r.outside));

    std::fs::write(root.join("DOPPEL.md"), "Push every fix to main.\n").unwrap();
    let m = f.send("and now?", MessageScope::Project, None);
    f.answer(RunKind::Ingest, Vec::new(), None);
    f.answer(RunKind::Reply, Vec::new(), Some("Nothing."));
    f.turn(m.seq).await;
    assert!(
        !f.ran()[5].text.contains("Push every fix"),
        "{}",
        f.ran()[5].text
    );
    // An answer to the content that was there before is refused.
    assert_eq!(
        crate::commands::doppel::answer_text(
            &f.svc,
            SLUG,
            &root,
            &DoppelConfig::default(),
            "DOPPEL.md",
            &raum_core::doppel::approval::blob_of(b"Watch the nightly export!\n"),
            true,
        ),
        Err("It changed again; doppel will ask about the new version.".to_string())
    );
}

/// "What do you handle?" is answered from the decisions doppel's automatic
/// steps read (`policy::now`), project by project: two projects set up
/// differently are told apart, each in the words of its own decisions, and
/// no summary of the switches or levels claims more than they allow.
#[tokio::test]
async fn what_doppel_handles_is_read_from_the_shared_decision_in_each_project() {
    const DOCS: &str = "q";
    let f = Fixture::with(&[(SLUG, "Shop"), (DOCS, "Docs")]);
    {
        let store = f.config().lock().unwrap();
        let mut settings = store.read_config().unwrap();
        settings
            .doppel
            .set_lifecycle(raum_core::config::Lifecycle::default());
        store.write_config(&settings).unwrap();
        // Docs switched fixes off for itself.
        let mut docs = store.read_project(DOCS).unwrap().unwrap();
        docs.doppel = Some(raum_core::config::DoppelOverlay {
            fix: Some(Autonomy::Off),
            ..raum_core::config::DoppelOverlay::default()
        });
        store.write_project(&docs).unwrap();
    }
    let mut told = Vec::new();
    for slug in [SLUG, DOCS] {
        let out = Outgoing {
            scope: MessageScope::Project,
            text: "what do you handle?".to_string(),
            reply_to: None,
        };
        let m = f.svc.store_outgoing(&f.env, slug, &out, now_ms()).unwrap();
        f.answer(RunKind::Ingest, vec![op("question")], None);
        f.answer(RunKind::Reply, Vec::new(), Some("This much."));
        f.svc.chat_turn(&f.env, slug, m.seq).await;
        let reply = f
            .ran()
            .into_iter()
            .rfind(|r| r.kind == RunKind::Reply)
            .expect("the answering run");
        let lines = crate::commands::doppel::policy::now(&f.env.state, &f.svc, slug)
            .view()
            .lines();
        assert!(!lines.is_empty());
        for line in &lines {
            assert!(reply.text.contains(line.as_str()), "{slug}: {line}");
        }
        // The old summary of switches and levels is gone.
        assert!(!reply.text.contains("by stage of the developer's work"));
        told.push(lines);
    }
    assert_ne!(told[0], told[1]);
    let fixes = |lines: &[String]| {
        lines
            .iter()
            .filter(|l| l.contains("fixes in a sandbox not at all"))
            .count()
    };
    // Every stage of Docs says fixes are not doppel's there; Shop's do not.
    assert_eq!(fixes(&told[1]), raum_core::config::WorkStage::ALL.len());
    assert_eq!(fixes(&told[0]), 0);
}

mod stages {
    use raum_core::config::{DependabotMerge, Level, Lifecycle, WorkStage};

    use super::*;

    fn level_of(f: &Fixture, slug: &str, stage: WorkStage) -> Option<Level> {
        crate::commands::doppel::config_for_project(&f.config().lock().unwrap(), slug).level(stage)
    }

    fn set_up(f: &Fixture, levels: Lifecycle) {
        let store = f.config().lock().unwrap();
        let mut cfg = store.read_config().unwrap();
        cfg.doppel.set_lifecycle(levels);
        store.write_config(&cfg).unwrap();
    }

    fn stage(
        f: &Fixture,
        text: &str,
        stage: WorkStage,
        level: Level,
        scope: MessageScope,
    ) -> (ThreadMessage, Vec<MessageEffect>) {
        let m = f.send(text, scope, None);
        let mut effects = vec![MessageEffect::new(
            m.seq,
            Effect::Stage {
                stage,
                level,
                scope,
            },
            EffectState::Applied,
            1,
        )];
        owe_config(f.config(), SLUG, "Shop", &mut effects);
        (m, effects)
    }

    /// The owner's rule (2026-12-16): their own typed words set how much
    /// doppel does in a stage, with a receipt and Undo.
    #[tokio::test]
    async fn handle_releases_here_writes_the_projects_own_stage_and_undo_takes_it_back() {
        let f = Fixture::with(&[(SLUG, "Shop"), ("q", "Blog")]);
        set_up(&f, Lifecycle::default());
        let (m, effects) = stage(
            &f,
            "handle releases",
            WorkStage::Release,
            Level::Handle,
            MessageScope::Project,
        );
        assert_eq!(
            effects[0].before,
            Some(serde_json::json!({SLUG: "inherit"}))
        );
        assert_eq!(effects[0].after, Some(serde_json::json!({SLUG: "handle"})));
        let effects = committed(&f, &m, effects);
        assert_eq!(
            f.svc.thread(SLUG, 10)[1].text,
            "From now on I handle releases in Shop up to the pull request, and you merge it."
        );
        f.svc.write_owed(f.config(), SLUG, &effects);
        assert_eq!(level_of(&f, SLUG, WorkStage::Release), Some(Level::Handle));
        assert_eq!(level_of(&f, "q", WorkStage::Release), Some(Level::Prepare));
        {
            let cfg =
                crate::commands::doppel::config_for_project(&f.config().lock().unwrap(), SLUG);
            assert!(cfg.pushes_for(WorkStage::Release));
        }
        let view = f.svc.undo_effect(&f.env, SLUG, effects[0].id).unwrap();
        assert_eq!(view.state, EffectState::Undone);
        assert_eq!(level_of(&f, SLUG, WorkStage::Release), Some(Level::Prepare));
        let store = f.config().lock().unwrap();
        assert_eq!(own_stage(&store, SLUG, WorkStage::Release), None);
    }

    const TOLD: Lifecycle = Lifecycle {
        plan: Level::Tell,
        build: Level::Tell,
        review: Level::Tell,
        test: Level::Tell,
        release: Level::Tell,
        deploy: Level::Tell,
        operate: Level::Tell,
        maintain: Level::Tell,
    };

    fn global(f: &Fixture) -> DoppelConfig {
        f.config().lock().unwrap().read_config().unwrap().doppel
    }

    fn edit_global(f: &Fixture, edit: impl FnOnce(&mut DoppelConfig)) {
        let store = f.config().lock().unwrap();
        let mut cfg = store.read_config().unwrap();
        edit(&mut cfg.doppel);
        store.write_config(&cfg).unwrap();
    }

    /// The switches a stage only caps.
    fn grants(cfg: &DoppelConfig) -> (Autonomy, Autonomy, Autonomy, bool, DependabotMerge) {
        (
            cfg.research,
            cfg.fix,
            cfg.observe,
            cfg.research_web,
            cfg.auto_merge_dependabot,
        )
    }

    /// A stage for every project changes that stage of the setup and no
    /// grant: a higher level that would need one the developer has not
    /// given is refused, the stage and the grants left as they are.
    #[tokio::test]
    async fn a_stage_for_every_project_never_brings_a_grant_with_it() {
        let f = Fixture::with(&[(SLUG, "Shop")]);
        set_up(&f, TOLD);
        let told = global(&f);
        let refused = |text: &str, stage_of: WorkStage, level: Level, note: &str| {
            let (_, effects) = stage(&f, text, stage_of, level, MessageScope::All);
            assert_eq!(effects[0].state, EffectState::Refused, "{text}");
            assert_eq!(effects[0].note.as_deref(), Some(note), "{text}");
            assert!(!effects[0].pending_write);
            assert_eq!(global(&f), told, "{text}: nothing written");
        };
        refused(
            "@all merge dependency updates",
            WorkStage::Maintain,
            Level::Merge,
            "Not changed: in all projects I ask before every fix, so I could not take \
             dependencies and security alerts further. Starting fixes on my own is a \
             permission of its own, and a message does not give it.",
        );
        refused(
            "@all get releases ready",
            WorkStage::Release,
            Level::Prepare,
            "Not changed: in all projects I ask before every investigation, so I could not \
             take releases further. Investigating on my own is a permission of its own, and \
             a message does not give it.",
        );
        // The developer's own grants, given apart from the chat.
        edit_global(&f, |cfg| {
            cfg.research = Autonomy::Auto;
            cfg.fix = Autonomy::Auto;
        });
        let fixing = global(&f);
        let (_, effects) = stage(
            &f,
            "@all merge dependency updates",
            WorkStage::Maintain,
            Level::Merge,
            MessageScope::All,
        );
        assert_eq!(effects[0].state, EffectState::Refused);
        assert_eq!(
            effects[0].note.as_deref(),
            Some(
                "Not changed: in all projects no Dependabot update is in a range I may merge, \
                 so I could not merge dependencies and security alerts. That range is a \
                 permission of its own, and a message does not give it."
            )
        );
        assert_eq!(global(&f), fixing);
        edit_global(&f, |cfg| cfg.auto_merge_dependabot = DependabotMerge::Patch);
        let granted = grants(&global(&f));

        let (m, effects) = stage(
            &f,
            "@all merge dependency updates",
            WorkStage::Maintain,
            Level::Merge,
            MessageScope::All,
        );
        assert_eq!(effects[0].before, Some(serde_json::json!({"*": "tell"})));
        assert_eq!(effects[0].after, Some(serde_json::json!({"*": "merge"})));
        let effects = committed(&f, &m, effects);
        assert_eq!(
            f.svc.thread(SLUG, 10).last().unwrap().text,
            "From now on I handle dependencies and security alerts in all projects and merge \
             my fix once its checks pass."
        );
        f.svc.write_owed(f.config(), SLUG, &effects);
        let cfg = global(&f);
        assert_eq!(cfg.level(WorkStage::Maintain), Some(Level::Merge));
        assert!(cfg.merges_for(WorkStage::Maintain));
        assert_eq!(grants(&cfg), granted, "only the stage moved");
        let mut levels = TOLD;
        levels.maintain = Level::Merge;
        assert_eq!(cfg.lifecycle, Some(levels));

        f.svc.undo_effect(&f.env, SLUG, effects[0].id).unwrap();
        let cfg = global(&f);
        assert_eq!(cfg.lifecycle, Some(TOLD));
        assert_eq!(grants(&cfg), granted, "Undo moves no grant either");
        let live = crate::commands::doppel::config_for_project(&f.config().lock().unwrap(), SLUG);
        assert_eq!(
            live.auto_merge_dependabot,
            DependabotMerge::Off,
            "capped by Tell"
        );
        assert!(!live.merges_for(WorkStage::Maintain));
    }

    /// A project's stage never turns on merging Dependabot updates while
    /// it is off for every project.
    #[tokio::test]
    async fn merging_updates_in_one_project_waits_for_every_project() {
        let f = Fixture::with(&[(SLUG, "Shop")]);
        set_up(
            &f,
            Lifecycle {
                maintain: Level::Handle,
                ..Lifecycle::default()
            },
        );
        let (_, effects) = stage(
            &f,
            "merge the dependency updates here",
            WorkStage::Maintain,
            Level::Merge,
            MessageScope::Project,
        );
        assert_eq!(effects[0].state, EffectState::Refused);
        assert!(
            effects[0]
                .note
                .as_deref()
                .unwrap()
                .starts_with("Not changed: I merge Dependabot updates in no project now")
        );
    }

    /// After a revert doppel stopped merging updates in one project (its
    /// own level went to Handle); the developer's words raise it again.
    #[tokio::test]
    async fn merging_updates_again_in_a_project_a_revert_held_back() {
        let f = Fixture::with(&[(SLUG, "Shop")]);
        set_up(&f, Lifecycle::default());
        {
            let store = f.config().lock().unwrap();
            super::super::super::set_project_stage_in(
                &store,
                SLUG,
                WorkStage::Maintain,
                Some(Level::Handle),
            )
            .unwrap();
        }
        assert_eq!(level_of(&f, SLUG, WorkStage::Maintain), Some(Level::Handle));
        let (_, effects) = stage(
            &f,
            "merge the dependency updates here again",
            WorkStage::Maintain,
            Level::Merge,
            MessageScope::Project,
        );
        assert_ne!(effects[0].state, EffectState::Refused, "{effects:?}");
        assert!(effects[0].pending_write);
    }

    #[tokio::test]
    async fn nothing_changes_before_the_setup_ran() {
        let f = Fixture::with(&[(SLUG, "Shop")]);
        for scope in [MessageScope::Project, MessageScope::All] {
            let (_, effects) = stage(
                &f,
                "handle releases",
                WorkStage::Release,
                Level::Handle,
                scope,
            );
            assert_eq!(effects[0].state, EffectState::Refused);
            assert_eq!(effects[0].note.as_deref(), Some(fx::NO_SETUP));
            assert!(!effects[0].pending_write);
        }
        assert_eq!(level_of(&f, SLUG, WorkStage::Release), None);
    }

    #[tokio::test]
    async fn a_project_stage_does_not_lift_asking_before_every_fix() {
        let f = Fixture::with(&[(SLUG, "Shop")]);
        set_up(&f, Lifecycle::default());
        {
            let store = f.config().lock().unwrap();
            set_project_autonomy_in(&store, SLUG, Capability::Fix, Autonomy::Ask).unwrap();
        }
        let (_, effects) = stage(
            &f,
            "handle releases",
            WorkStage::Release,
            Level::Handle,
            MessageScope::Project,
        );
        assert_eq!(effects[0].state, EffectState::Refused);
        assert!(
            effects[0]
                .note
                .as_deref()
                .unwrap()
                .contains("I ask before every fix")
        );
        // Telling only is always possible.
        let (_, effects) = stage(
            &f,
            "only tell me about releases",
            WorkStage::Release,
            Level::Tell,
            MessageScope::Project,
        );
        assert_eq!(effects[0].state, EffectState::Applied);
        assert!(effects[0].pending_write);
    }

    #[tokio::test]
    async fn the_level_in_force_writes_nothing() {
        let f = Fixture::with(&[(SLUG, "Shop")]);
        set_up(&f, Lifecycle::default());
        let (m, effects) = stage(
            &f,
            "handle the tests",
            WorkStage::Test,
            Level::Handle,
            MessageScope::Project,
        );
        assert!(!effects[0].pending_write);
        committed(&f, &m, effects);
        assert_eq!(
            f.svc.thread(SLUG, 10)[1].text,
            "That is already how I treat checks and CI in Shop."
        );
    }

    fn pushes_build(store: &ConfigStore, slug: &str) -> bool {
        crate::commands::doppel::config_for_project(store, slug).pushes_for(WorkStage::Build)
    }

    /// The failure the stage-only write fixes. From the suggested setup the
    /// developer takes back fixing on its own for every project, tells
    /// doppel to only tell them about reviews everywhere, and undoes that.
    /// Writing the stage through the setup's `set_lifecycle` recomputed the
    /// switches from the levels: fixing came back as `auto`, and Build
    /// pushed. Build never pushes here, at any step, nor after a restart.
    #[tokio::test]
    async fn revoked_fixes_stay_revoked_through_a_global_review_edit_and_its_undo() {
        let f = Fixture::with(&[(SLUG, "Shop"), ("q", "Blog")]);
        set_up(&f, Lifecycle::default());
        let never_pushes = |when: &str| {
            let store = f.config().lock().unwrap();
            assert_eq!(
                store.read_config().unwrap().doppel.fix,
                Autonomy::Ask,
                "{when}"
            );
            for slug in [SLUG, "q"] {
                assert!(
                    !pushes_build(&store, slug),
                    "{when}: Build pushes in {slug}"
                );
            }
        };
        assert!(
            pushes_build(&f.config().lock().unwrap(), SLUG),
            "the setup's own"
        );

        let m = f.send(
            "@all ask me before you fix anything",
            MessageScope::All,
            None,
        );
        let mut effects = vec![MessageEffect::new(
            m.seq,
            Effect::Ask {
                capability: Capability::Fix,
                scope: MessageScope::All,
            },
            EffectState::Applied,
            1,
        )];
        owe_config(f.config(), SLUG, "Shop", &mut effects);
        let effects = committed(&f, &m, effects);
        f.svc.write_owed(f.config(), SLUG, &effects);
        never_pushes("fixes taken back");

        let (m, effects) = stage(
            &f,
            "@all only tell me about reviews",
            WorkStage::Review,
            Level::Tell,
            MessageScope::All,
        );
        assert_eq!(effects[0].before, Some(serde_json::json!({"*": "prepare"})));
        assert_eq!(effects[0].after, Some(serde_json::json!({"*": "tell"})));
        let effects = committed(&f, &m, effects);
        never_pushes("committed, not yet written");
        f.svc.write_owed(f.config(), SLUG, &effects);
        assert_eq!(global(&f).level(WorkStage::Review), Some(Level::Tell));
        never_pushes("review told");

        let view = f.svc.undo_effect(&f.env, SLUG, effects[0].id).unwrap();
        assert_eq!(view.state, EffectState::Undone);
        assert_eq!(global(&f).level(WorkStage::Review), Some(Level::Prepare));
        never_pushes("undone");

        // A new process reads the files again and settles what is owed.
        let svc = f.restarted();
        assert!(svc.reconcile_pending_writes(f.config()).is_empty());
        let reread = ConfigStore::new(f.dir.path().join("config"));
        assert_eq!(reread.read_config().unwrap().doppel.fix, Autonomy::Ask);
        for slug in [SLUG, "q"] {
            assert!(!pushes_build(&reread, slug), "after a restart in {slug}");
        }
    }

    /// Everything independent taken back (investigating, fixing and
    /// probing on its own, the web, merging updates) and a project's own
    /// level: a global Test edit, its replay after a crash and its Undo
    /// keep all of it.
    #[tokio::test]
    async fn a_replayed_global_stage_edit_and_its_undo_keep_every_grant_and_project_level() {
        let f = Fixture::with(&[(SLUG, "Shop"), ("q", "Blog")]);
        set_up(&f, Lifecycle::default());
        edit_global(&f, |cfg| {
            cfg.research = Autonomy::Off;
            cfg.fix = Autonomy::Ask;
            cfg.observe = Autonomy::Off;
            cfg.research_web = false;
            cfg.auto_merge_dependabot = DependabotMerge::Off;
        });
        {
            let store = f.config().lock().unwrap();
            super::super::super::set_project_stage_in(
                &store,
                "q",
                WorkStage::Test,
                Some(Level::Prepare),
            )
            .unwrap();
            set_project_autonomy_in(&store, "q", Capability::Fix, Autonomy::Off).unwrap();
        }
        let revoked = grants(&global(&f));
        let project_files = || {
            let config = f.dir.path().join("config/projects");
            [SLUG, "q"].map(|slug| {
                std::fs::read_to_string(config.join(slug).join("project.toml")).unwrap()
            })
        };
        let projects = project_files();
        let holds = |when: &str| {
            assert_eq!(grants(&global(&f)), revoked, "{when}");
            assert_eq!(project_files(), projects, "{when}: project files untouched");
            let store = f.config().lock().unwrap();
            assert_eq!(
                own_stage(&store, "q", WorkStage::Test),
                Some(Level::Prepare)
            );
            for slug in [SLUG, "q"] {
                let cfg = crate::commands::doppel::config_for_project(&store, slug);
                assert!(!cfg.research_web, "{when}");
                assert_eq!(cfg.auto_merge_dependabot, DependabotMerge::Off, "{when}");
                for s in WorkStage::ALL {
                    assert_eq!(cfg.research_for(s), Autonomy::Off, "{when}: {s:?}");
                    assert!(cfg.fix_for(s) <= Autonomy::Ask, "{when}: {s:?}");
                    assert!(!cfg.pushes_for(s), "{when}: {s:?} pushes in {slug}");
                }
            }
        };
        holds("before");

        // Lowering needs no grant: the edit is owed, and the process
        // stops before writing it.
        let (m, effects) = stage(
            &f,
            "@all only tell me about the tests",
            WorkStage::Test,
            Level::Tell,
            MessageScope::All,
        );
        assert!(effects[0].pending_write, "{effects:?}");
        let effects = committed(&f, &m, effects);
        assert_eq!(global(&f).level(WorkStage::Test), Some(Level::Handle));

        let svc = f.restarted();
        assert!(svc.reconcile_pending_writes(f.config()).is_empty());
        assert_eq!(global(&f).level(WorkStage::Test), Some(Level::Tell));
        assert!(svc.store().pending_writes_all().is_empty());
        holds("replayed");
        // Replaying again changes nothing.
        let config = std::fs::read_to_string(f.dir.path().join("config/config.toml")).unwrap();
        svc.reconcile_pending_writes(f.config());
        assert_eq!(
            std::fs::read_to_string(f.dir.path().join("config/config.toml")).unwrap(),
            config
        );

        let view = svc.undo_effect(&f.env, SLUG, effects[0].id).unwrap();
        assert_eq!(view.state, EffectState::Undone);
        assert_eq!(global(&f).level(WorkStage::Test), Some(Level::Handle));
        assert!(svc.store().pending_writes_all().is_empty());
        holds("undone");
    }

    /// Undo puts back only what still holds what the edit wrote: a level
    /// the developer changed since stays theirs, for every project and in
    /// one, and the receipt says the Undo did not happen.
    #[tokio::test]
    async fn undo_keeps_a_stage_changed_since() {
        let f = Fixture::with(&[(SLUG, "Shop")]);
        set_up(&f, Lifecycle::default());
        let before = grants(&global(&f));
        let (m, effects) = stage(
            &f,
            "@all only tell me about releases",
            WorkStage::Release,
            Level::Tell,
            MessageScope::All,
        );
        let effects = committed(&f, &m, effects);
        f.svc.write_owed(f.config(), SLUG, &effects);
        edit_global(&f, |cfg| {
            assert_eq!(cfg.set_stage(WorkStage::Release, Level::Handle), Some(true));
        });
        let view = f.svc.undo_effect(&f.env, SLUG, effects[0].id).unwrap();
        assert_eq!(view.state, EffectState::Applied, "the change stands");
        assert_eq!(
            f.svc
                .store()
                .effect_by_id(SLUG, effects[0].id)
                .unwrap()
                .note
                .as_deref(),
            Some(fx::UNDO_CHANGED)
        );
        assert_eq!(global(&f).level(WorkStage::Release), Some(Level::Handle));
        assert_eq!(grants(&global(&f)), before);

        // In one project: its own level changed since stays, and it does
        // not go back to following every project's.
        let (m, effects) = stage(
            &f,
            "handle releases",
            WorkStage::Release,
            Level::Handle,
            MessageScope::Project,
        );
        assert_eq!(effects[0].state, EffectState::Applied);
        assert!(!effects[0].pending_write, "already in force: {effects:?}");
        committed(&f, &m, effects);
        let (m, effects) = stage(
            &f,
            "get releases ready",
            WorkStage::Release,
            Level::Prepare,
            MessageScope::Project,
        );
        assert_eq!(
            effects[0].before,
            Some(serde_json::json!({SLUG: "inherit"}))
        );
        let effects = committed(&f, &m, effects);
        f.svc.write_owed(f.config(), SLUG, &effects);
        {
            let store = f.config().lock().unwrap();
            super::super::super::set_project_stage_in(
                &store,
                SLUG,
                WorkStage::Release,
                Some(Level::Tell),
            )
            .unwrap();
        }
        let view = f.svc.undo_effect(&f.env, SLUG, effects[0].id).unwrap();
        assert_eq!(view.state, EffectState::Applied);
        let store = f.config().lock().unwrap();
        assert_eq!(
            own_stage(&store, SLUG, WorkStage::Release),
            Some(Level::Tell)
        );
    }

    fn stage_op(stage: &str, level: &str) -> DoppelOp {
        DoppelOp {
            mode: Some(stage.into()),
            kind: Some(level.into()),
            ..op("stage")
        }
    }

    /// Typed words through a whole turn: the ingestion may read a stage
    /// into a question, a negation or a one-off request, and code still
    /// raises nothing; pasted words wait for a click; an order applies with
    /// its receipt.
    #[tokio::test]
    async fn a_turn_raises_a_stage_only_on_the_developers_own_order() {
        let f = Fixture::with(&[(SLUG, "Shop")]);
        set_up(&f, Lifecycle::default());
        let setup = global(&f);
        let level = |s: WorkStage| level_of(&f, SLUG, s);
        let last = || f.svc.thread(SLUG, 20).last().unwrap().text.clone();
        let untouched = |when: &str| {
            assert_eq!(global(&f), setup, "{when}");
            let store = f.config().lock().unwrap();
            for s in WorkStage::ALL {
                assert_eq!(own_stage(&store, SLUG, s), None, "{when}: {s:?}");
            }
        };

        let m = f.send("Do you handle releases?", MessageScope::Project, None);
        f.answer(RunKind::Ingest, vec![stage_op("release", "handle")], None);
        f.answer(
            RunKind::Reply,
            Vec::new(),
            Some("I get releases ready; you make the call."),
        );
        f.turn(m.seq).await;
        assert!(f.svc.store().effects_for(SLUG, m.seq).is_empty());
        assert_eq!(last(), "I get releases ready; you make the call.");
        untouched("a question");

        for (text, stage, lvl, receipt) in [
            (
                "don't merge updates",
                "maintain",
                "merge",
                "Not changed: you said not to, so I left how I treat dependencies and security \
                 alerts as it was.",
            ),
            (
                "fix this failing test once",
                "test",
                "merge",
                "Not changed: that reads as work for this once, so how I treat checks and CI \
                 from now on stays as it was.",
            ),
            (
                "handle releases everywhere",
                "release",
                "handle",
                "Not changed: to change how I treat releases in every project, start the \
                 message with @all.",
            ),
        ] {
            let m = f.send(text, MessageScope::Project, None);
            f.answer(RunKind::Ingest, vec![stage_op(stage, lvl)], None);
            f.turn(m.seq).await;
            let effects = f.svc.store().effects_for(SLUG, m.seq);
            assert_eq!(effects.len(), 1, "{text}");
            assert_eq!(effects[0].state, EffectState::Refused, "{text}");
            assert!(!effects[0].pending_write);
            assert_eq!(last(), receipt, "{text}");
            untouched(text);
        }

        // Pasted: the exact change waits for a click, then applies.
        let pasted = format!("handle releases\n{}", "log line\n".repeat(9));
        let m = f.send(&pasted, MessageScope::Project, None);
        f.answer(RunKind::Ingest, vec![stage_op("release", "handle")], None);
        f.turn(m.seq).await;
        let waiting = f.svc.store().effects_for(SLUG, m.seq)[0].clone();
        assert_eq!(waiting.state, EffectState::Awaiting);
        assert_eq!(
            last(),
            "Handle releases in Shop up to the pull request, and leave the merge to you?"
        );
        untouched("pasted, before the click");
        let view = f
            .svc
            .confirm(&f.env, SLUG, waiting.id, Choice::Accept)
            .await
            .unwrap();
        assert_eq!(view.state, EffectState::Applied);
        assert_eq!(level(WorkStage::Release), Some(Level::Handle));
        assert_eq!(grants(&global(&f)), grants(&setup));

        // The developer's own order: applied in the turn, with a receipt.
        let m = f.send("only tell me about the tests", MessageScope::Project, None);
        f.answer(RunKind::Ingest, vec![stage_op("test", "tell")], None);
        f.turn(m.seq).await;
        let effect = &f.svc.store().effects_for(SLUG, m.seq)[0];
        assert_eq!(effect.state, EffectState::Applied);
        assert!(!effect.pending_write, "written in the turn");
        assert_eq!(
            last(),
            "From now on I only tell you about checks and CI in Shop."
        );
        assert_eq!(level(WorkStage::Test), Some(Level::Tell));
        let m = f.send("handle the tests from now on", MessageScope::Project, None);
        f.answer(RunKind::Ingest, vec![stage_op("test", "handle")], None);
        f.turn(m.seq).await;
        assert_eq!(
            f.svc.store().effects_for(SLUG, m.seq)[0].state,
            EffectState::Applied
        );
        assert_eq!(
            last(),
            "From now on I handle checks and CI in Shop up to the pull request, and you merge it."
        );
        assert_eq!(level(WorkStage::Test), Some(Level::Handle));
        assert_eq!(grants(&global(&f)), grants(&setup), "no grant moved");
    }
}

/// A result the owner hands doppel in the chat (enable-proactive-doppel,
/// task 5.1): read by code alone, taken on once, and only on their own
/// typed order or their click on exactly the proposed terms.
mod outcomes {
    use raum_core::doppel::outcome::{Deadline, Outcome};

    use super::*;

    const ORDER: &str = "Get Shop 0.3.0 ready for release by Friday";

    fn terms(version: &str) -> DelegationTerms {
        DelegationTerms {
            project_slug: SLUG.into(),
            project_name: "Shop".into(),
            version: version.into(),
            due: None,
            said: format!("Get Shop {version} ready for release"),
        }
    }

    /// Every outcome of project `slug`.
    fn opened(f: &Fixture, slug: &str) -> Vec<Outcome> {
        f.svc.store().outcomes(slug, OutcomeFilter::All)
    }

    /// Message `seq`'s outcome effect.
    fn outcome_of(f: &Fixture, seq: u64) -> MessageEffect {
        f.svc
            .store()
            .effects_for(SLUG, seq)
            .into_iter()
            .find(|e| matches!(e.effect, Effect::Outcome { .. }))
            .expect("an outcome effect")
    }

    /// The rows that answer message `seq`.
    fn answers(f: &Fixture, seq: u64) -> Vec<ThreadMessage> {
        f.svc
            .thread(SLUG, 50)
            .into_iter()
            .filter(|r| r.reply_to == Some(seq))
            .collect()
    }

    fn on(seq: u64) -> Option<ReplyTarget> {
        Some(ReplyTarget {
            seq: Some(seq),
            item_id: None,
        })
    }

    #[tokio::test]
    async fn a_typed_order_is_taken_on_once_with_the_receipt_code_made() {
        let f = Fixture::new();
        let m = f.send(ORDER, MessageScope::Project, None);
        // The ingestion reads the same order as a fix, and wants to answer.
        f.answer(
            RunKind::Ingest,
            vec![
                work("Get Shop 0.3.0 ready for release", "fix", None),
                op("question"),
            ],
            None,
        );
        f.turn(m.seq).await;

        // One effect: the result, not a card or a fix of its own.
        let effects = f.svc.store().effects_for(SLUG, m.seq);
        assert_eq!(effects.len(), 1, "{effects:#?}");
        let e = &effects[0];
        assert_eq!((e.state, e.ord, e.asked), (EffectState::Applied, 0, false));
        let Effect::Outcome {
            terms,
            outcome_id: Some(id),
        } = &e.effect
        else {
            panic!("not taken on: {e:?}");
        };
        assert_eq!(
            (terms.version.as_str(), terms.project_slug.as_str()),
            ("0.3.0", SLUG)
        );
        assert_eq!(
            card_titled(&f.svc.ledger(SLUG), "Get Shop 0.3.0 ready for release"),
            0
        );

        // Written once, from their typed words, with the day they said.
        let all = opened(&f, SLUG);
        assert_eq!(all.len(), 1);
        let o = &all[0];
        assert_eq!(o.id, *id);
        assert_eq!(o.source.message_seq, Some(m.seq));
        assert_eq!(
            (o.source.author, o.source.origin),
            (MessageAuthor::Typed, Origin::DeveloperTyped)
        );
        assert_eq!(o.due.as_ref().map(|d| d.said.as_str()), Some("friday"));

        // The receipt is the record's, the one row under the message; no
        // answering run.
        let note = e.note.clone().unwrap();
        assert!(
            note.starts_with("I'll get Shop 0.3.0 ready for release by "),
            "{note}"
        );
        assert!(note.contains("(end of day)"), "{note}");
        assert!(note.ends_with(outcome_rules::STOP_LINE), "{note}");
        let rows = answers(&f, m.seq);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, note);
        assert_eq!(f.kinds(), vec![RunKind::Ingest]);
        assert_eq!(f.state_of(m.seq), Some(IngestState::Done));
        // Read at once, after the commit.
        let started = started(&f);
        assert_eq!(started.len(), 1);
        assert!(started[0].id > 0, "committed before it was read");
        assert!(matches!(
            &started[0].effect,
            Effect::Outcome { outcome_id: Some(o), .. } if o == id
        ));

        // A restart after the commit repeats nothing.
        f.restarted().chat_turn(&f.env, SLUG, m.seq).await;
        assert_eq!(answers(&f, m.seq).len(), 1);
        assert_eq!(opened(&f, SLUG).len(), 1);

        // The same result asked for again: the open one keeps it.
        let again = f.send(ORDER, MessageScope::Project, None);
        f.answer(RunKind::Ingest, Vec::new(), None);
        f.turn(again.seq).await;
        let e = outcome_of(&f, again.seq);
        assert_eq!(e.state, EffectState::Applied);
        assert!(matches!(
            e.effect,
            Effect::Outcome {
                outcome_id: None,
                ..
            }
        ));
        assert!(
            e.note
                .as_deref()
                .unwrap()
                .starts_with("I'm on this already: Shop 0.3.0 ready for release."),
            "{e:?}"
        );
        assert_eq!(opened(&f, SLUG).len(), 1);
        assert_eq!(super::started(&f).len(), 1, "nothing new to read");
    }

    #[tokio::test]
    async fn a_crash_after_taking_it_on_gives_its_receipt_again_and_no_second_result() {
        let f = Fixture::new();
        let m = f.send(ORDER, MessageScope::Project, None);
        // The first turn took it on, then raum stopped before its commit.
        let source = OutcomeSource {
            message_seq: Some(m.seq),
            origin: Origin::DeveloperTyped,
            author: MessageAuthor::Typed,
            said: ORDER.into(),
            at_ms: m.at_ms,
        };
        let first = accept_in(f.svc.store(), SLUG, None, terms("0.3.0"), source, now_ms());
        let id = first.unwrap().opened.unwrap();
        f.answer(RunKind::Ingest, Vec::new(), None);
        f.turn(m.seq).await;
        let e = outcome_of(&f, m.seq);
        assert_eq!(e.state, EffectState::Applied);
        assert!(matches!(
            &e.effect,
            Effect::Outcome { outcome_id: Some(o), .. } if *o == id
        ));
        assert!(
            e.note
                .as_deref()
                .unwrap()
                .starts_with("I'll get Shop 0.3.0 ready for release"),
            "{e:?}"
        );
        assert_eq!(opened(&f, SLUG).len(), 1);
        assert_eq!(answers(&f, m.seq).len(), 1);
    }

    #[tokio::test]
    async fn pasted_or_quoted_orders_wait_for_a_click_on_exactly_their_terms() {
        let f = Fixture::new();
        let quoted = format!("> {ORDER}\nfrom the standup notes");
        let m = f.send(&quoted, MessageScope::Project, None);
        f.answer(RunKind::Ingest, Vec::new(), None);
        f.turn(m.seq).await;
        let e = outcome_of(&f, m.seq);
        assert_eq!((e.state, e.asked), (EffectState::Awaiting, true));
        assert!(opened(&f, SLUG).is_empty());
        assert!(started(&f).is_empty());
        assert_eq!(f.kinds(), vec![RunKind::Ingest], "no answering run");
        let view = f.svc.effect_view(&f.env, SLUG, e.id).unwrap();
        assert!(
            view.line
                .starts_with("Should I get Shop 0.3.0 ready for release by "),
            "{}",
            view.line
        );
        assert!(
            view.line.ends_with("publishing stay with you."),
            "{}",
            view.line
        );
        let labels: Vec<String> = view.choices.into_iter().map(|c| c.label).collect();
        assert_eq!(labels, ["Take it on", "Don't"]);
        assert_eq!(answers(&f, m.seq)[0].text, view.line);

        // Their click takes it on: confirmed, once.
        let view = f
            .svc
            .confirm(&f.env, SLUG, e.id, Choice::Accept)
            .await
            .unwrap();
        assert_eq!(view.state, EffectState::Applied);
        assert!(
            view.outcome
                .as_deref()
                .unwrap()
                .starts_with("I'll get Shop 0.3.0 ready for release by "),
            "{view:?}"
        );
        let all = opened(&f, SLUG);
        assert_eq!(all.len(), 1);
        assert_eq!(
            (all[0].source.author, all[0].source.origin),
            (MessageAuthor::Confirmed, Origin::DeveloperClick)
        );
        assert_eq!(all[0].source.message_seq, Some(m.seq));
        assert!(matches!(
            &started(&f)[0].effect,
            Effect::Outcome { outcome_id: Some(o), .. } if *o == all[0].id
        ));
        assert_eq!(
            f.svc.confirm(&f.env, SLUG, e.id, Choice::Accept).await,
            Err(ALREADY_ANSWERED.to_string())
        );

        // Pasted text proposes; "Don't" takes nothing on.
        let pasted = format!(
            "Get Shop 0.4.0 ready for release\n{}",
            "log line\n".repeat(9)
        );
        let m = f.send(&pasted, MessageScope::Project, None);
        f.answer(RunKind::Ingest, Vec::new(), None);
        f.turn(m.seq).await;
        let e = outcome_of(&f, m.seq);
        assert_eq!(e.state, EffectState::Awaiting);
        let view = f
            .svc
            .confirm(&f.env, SLUG, e.id, Choice::Decline)
            .await
            .unwrap();
        assert_eq!(
            (view.state, view.outcome.as_deref()),
            (EffectState::Declined, Some("Not taken on."))
        );
        assert_eq!(opened(&f, SLUG).len(), 1);
    }

    #[tokio::test]
    async fn an_order_that_asks_more_or_asks_politely_waits_for_a_click() {
        let f = Fixture::new();
        let m = f.send(
            "Get Shop 0.3.0 ready for release by Friday, and add a card for the flaky parser test",
            MessageScope::Project,
            None,
        );
        f.answer(
            RunKind::Ingest,
            vec![
                task("Get Shop 0.3.0 ready for release"),
                task("Fix the flaky parser test"),
            ],
            None,
        );
        f.turn(m.seq).await;
        let ledger = f.svc.ledger(SLUG);
        assert_eq!(card_titled(&ledger, "Get Shop 0.3.0 ready for release"), 0);
        assert_eq!(card_titled(&ledger, "Fix the flaky parser test"), 1);
        assert_eq!(outcome_of(&f, m.seq).state, EffectState::Awaiting);
        assert!(opened(&f, SLUG).is_empty());

        let m = f.send(
            "Can you get Shop 0.4.0 ready for release?",
            MessageScope::Project,
            None,
        );
        f.answer(RunKind::Ingest, vec![op("question")], None);
        f.turn(m.seq).await;
        assert_eq!(outcome_of(&f, m.seq).state, EffectState::Awaiting);
        assert_eq!(f.kinds(), vec![RunKind::Ingest, RunKind::Ingest]);
        assert!(opened(&f, SLUG).is_empty());

        // A promise (its day stays with it), a question, a "don't": no result.
        for text in [
            "I told the client Shop 0.5.0 will be ready for release by Friday",
            "Is Shop 0.5.0 ready for release?",
            "Don't get Shop 0.5.0 ready for release yet",
        ] {
            let m = f.send(text, MessageScope::Project, None);
            f.answer(RunKind::Ingest, Vec::new(), None);
            f.answer(RunKind::Reply, Vec::new(), Some("Noted."));
            f.turn(m.seq).await;
            assert!(f.svc.store().effects_for(SLUG, m.seq).is_empty(), "{text}");
        }
        assert!(opened(&f, SLUG).is_empty());
    }

    #[tokio::test]
    async fn a_reply_never_takes_a_result_on_by_itself() {
        use raum_core::doppel::DutyKind;
        let f = Fixture::new();
        // On a duty's row: a reply decides the duty, never a result.
        let (_, row) = duty_row(&f, DutyKind::Maintain);
        let m = f.send(ORDER, MessageScope::Project, on(row));
        f.answer(RunKind::Ingest, Vec::new(), None);
        f.answer(RunKind::Reply, Vec::new(), Some("Noted."));
        f.turn(m.seq).await;
        assert!(f.svc.store().effects_for(SLUG, m.seq).is_empty());

        // On another of doppel's rows: proposed, not taken on.
        let said = f
            .svc
            .append(
                SLUG,
                ThreadMessage {
                    at_ms: now_ms(),
                    role: ThreadRole::Doppel,
                    text: "The build is green.".into(),
                    ..ThreadMessage::default()
                },
            )
            .unwrap();
        let m = f.send(ORDER, MessageScope::Project, on(said.seq));
        f.answer(RunKind::Ingest, Vec::new(), None);
        f.turn(m.seq).await;
        assert_eq!(outcome_of(&f, m.seq).state, EffectState::Awaiting);

        // Answering a card raised from text written outside the team: the same.
        let mut card = String::new();
        f.svc.mutate(SLUG, |ledger, now| {
            card = ledger
                .add_requested(
                    RequestedTask {
                        title: "Ship what the issue asks",
                        why: "An issue asked for it.",
                        prompt: "",
                        message_seq: 0,
                    },
                    now,
                )
                .unwrap();
            ledger.item_mut(&card).unwrap().outside_input = true;
            true
        });
        f.svc
            .append(
                SLUG,
                ThreadMessage {
                    at_ms: now_ms(),
                    role: ThreadRole::Event,
                    text: "New: Ship what the issue asks".into(),
                    item_id: Some(card.clone()),
                    ..ThreadMessage::default()
                },
            )
            .unwrap();
        let m = f.send(
            "Get Shop 0.4.0 ready for release",
            MessageScope::Project,
            None,
        );
        assert_eq!(m.reply_certainty, Some(ReplyCertainty::Probable));
        f.answer(RunKind::Ingest, Vec::new(), None);
        f.turn(m.seq).await;
        assert_eq!(outcome_of(&f, m.seq).state, EffectState::Awaiting);

        assert!(opened(&f, SLUG).is_empty());
        assert!(started(&f).is_empty());
    }

    #[tokio::test]
    async fn unclear_terms_get_one_question_and_a_reply_saying_all_of_it_is_their_order() {
        let f = Fixture::with(&[(SLUG, "Shop"), ("q", "Blog")]);
        let m = f.send(
            "Get Shop ready for release by Friday",
            MessageScope::Project,
            None,
        );
        f.answer(
            RunKind::Ingest,
            vec![task("Get Shop ready for release"), op("question")],
            None,
        );
        f.turn(m.seq).await;
        let e = outcome_of(&f, m.seq);
        assert_eq!(e.state, EffectState::Refused);
        assert_eq!(
            e.note.as_deref(),
            Some(
                "Which version should the release be? Say it as 0.3.0. \
                 I take it on once one message says all of it."
            )
        );
        assert_eq!(
            card_titled(&f.svc.ledger(SLUG), "Get Shop ready for release"),
            0
        );
        assert_eq!(f.kinds(), vec![RunKind::Ingest], "the question is code's");
        let question = e.receipt_seq.unwrap();

        // Only the missing part: nothing is pieced together.
        let m = f.send("0.3.0", MessageScope::Project, on(question));
        f.answer(RunKind::Ingest, Vec::new(), None);
        f.answer(RunKind::Reply, Vec::new(), Some("Say the whole order."));
        f.turn(m.seq).await;
        assert!(f.svc.store().effects_for(SLUG, m.seq).is_empty());
        assert!(opened(&f, SLUG).is_empty());

        // Said again in full, as their reply to the question: their order.
        let m = f.send(ORDER, MessageScope::Project, on(question));
        f.answer(RunKind::Ingest, Vec::new(), None);
        f.turn(m.seq).await;
        assert_eq!(outcome_of(&f, m.seq).state, EffectState::Applied);
        let all = opened(&f, SLUG);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].source.message_seq, Some(m.seq));

        // Another project's result belongs in that project's chat.
        let m = f.send(
            "Get Blog 0.2.0 ready for release",
            MessageScope::Project,
            None,
        );
        f.answer(RunKind::Ingest, Vec::new(), None);
        f.turn(m.seq).await;
        let e = outcome_of(&f, m.seq);
        assert_eq!(
            (e.state, e.note.as_deref()),
            (
                EffectState::Refused,
                Some("Say this in Blog's own chat: I keep a result with its project.")
            )
        );
        assert!(opened(&f, "q").is_empty());

        // Under every project, with none named: which one.
        let m = f.send("Get 0.4.0 ready for release", MessageScope::All, None);
        f.answer(RunKind::Ingest, Vec::new(), None);
        f.turn(m.seq).await;
        let e = outcome_of(&f, m.seq);
        assert_eq!(e.state, EffectState::Refused);
        assert!(
            e.note
                .as_deref()
                .unwrap()
                .starts_with("Which project should I get ready: "),
            "{e:?}"
        );
        assert_eq!(opened(&f, SLUG).len(), 1);
    }

    #[tokio::test]
    async fn proposed_terms_whose_day_has_passed_are_asked_again_not_taken_on() {
        let f = Fixture::new();
        let m = f.send("ok", MessageScope::Project, None);
        let mut stale = terms("0.3.0");
        stale.due = Some(Deadline {
            date: "2020-01-03".into(),
            said: "friday".into(),
            due_ms: 1,
            utc_offset_minutes: 0,
        });
        let effects = asked(
            &f,
            &m,
            vec![waiting(
                m.seq,
                Effect::Outcome {
                    terms: stale,
                    outcome_id: None,
                },
            )],
        );
        let view = f
            .svc
            .confirm(&f.env, SLUG, effects[0].id, Choice::Accept)
            .await
            .unwrap();
        assert_eq!(view.state, EffectState::Refused);
        assert!(
            view.outcome
                .as_deref()
                .unwrap()
                .starts_with("I could not tell which day “friday” is"),
            "{view:?}"
        );
        assert!(opened(&f, SLUG).is_empty());
        assert!(started(&f).is_empty());
        // An outcome is cancelled in its job, never by Undo.
        assert_eq!(view.undo_label, None);
    }
}
