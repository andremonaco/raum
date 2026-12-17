//! operate's sync on recorded log output (plan 60, P6.5b): no `fly`,
//! `kubectl` or `gh` runs here.

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Mutex;

use raum_core::doppel::duty::operate::{self, OperateDetail, STEP_EXPLAINED};
use raum_core::doppel::duty::work::{self, BUDGET_WAIT, GateInput};
use raum_core::doppel::duty::{Budget, DutyState};
use raum_core::doppel::knowledge::{LogProvider, LogTarget};
use raum_core::doppel::logs::LogWindow;
use raum_core::doppel::policy::Verdict;
use raum_core::doppel::{DutyFilter, DutyKind, JournalKind, Pace, ProbeStatus, WATCH_LOGS};
use raum_core::usage::time::format_rfc3339_ms;
use serde_json::json;

use super::super::policy;
use super::super::service::DoppelService;
use super::super::watch::local_utc_offset;
use super::operate::{Cli, LogReader, MUTED, newest_deploy, samples, sync};

const SLUG: &str = "p";
const MIN: u64 = 60 * 1000;
const HOUR: u64 = 60 * MIN;
/// 3 Dec 2026, 00:00 UTC.
const DAY0: u64 = 1_796_256_000_000;
const DAY: u64 = 24 * HOUR;

fn at(day: u64, h: u64, m: u64) -> u64 {
    DAY0 + day * DAY + h * HOUR + m * MIN
}

fn hm(ms: u64) -> String {
    operate::hm(ms, local_utc_offset() / 60)
}

/// One read's answer: exit code, output, cut by the cap.
type Answer = Result<(Option<i32>, String, bool), String>;

/// What the CLIs answered, in order; every argv asked is kept.
#[derive(Default)]
struct Recorded {
    out: Mutex<VecDeque<Answer>>,
    asked: Mutex<Vec<Vec<String>>>,
    deploy: Option<u64>,
}

impl Recorded {
    fn push(&self, text: String) {
        self.out
            .lock()
            .unwrap()
            .push_back(Ok((Some(0), text, false)));
    }

    fn reads(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

impl LogReader for Recorded {
    fn read(
        &self,
        _root: &Path,
        argv: &[String],
    ) -> impl Future<Output = Result<(Option<i32>, String, bool), String>> + Send {
        self.asked.lock().unwrap().push(argv.to_vec());
        let out = self
            .out
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err("nothing recorded".to_string()));
        async move { out }
    }

    fn last_deploy(
        &self,
        _root: &Path,
        _environment: Option<&str>,
    ) -> impl Future<Output = Option<u64>> + Send {
        let deploy = self.deploy;
        async move { deploy }
    }
}

fn rfc(ms: u64) -> String {
    format_rfc3339_ms(i64::try_from(ms).unwrap())
}

/// `fly logs --no-tail` as it prints: a line every ten seconds from
/// `from` until `to`, and a `TypeError` at the minutes in `errors`.
fn fly_output(from: u64, to: u64, errors: &[u64]) -> String {
    let mut out = String::new();
    let mut t = from;
    while t < to {
        let _ = writeln!(out, "{} app[148e] fra [info] served /users in 12ms", rfc(t));
        t += 10 * 1000;
    }
    for e in errors {
        let _ = writeln!(
            out,
            "{} app[148e] fra [error] TypeError: cannot read 'id' of undefined for \
             bob@example.com at src/api/user.ts:88:12",
            rfc(*e + 5 * 1000)
        );
    }
    out
}

fn target() -> LogTarget {
    LogTarget {
        id: "t1".into(),
        provider: LogProvider::Fly,
        scope: BTreeMap::from([("app".to_string(), "web".to_string())]),
        label: "prod web (fly app web)".into(),
        status: ProbeStatus::Allowed,
        ..LogTarget::default()
    }
}

/// A project with the app's code, and a target read quietly for a day
/// (from 22:00 the day before) until 23:10 last night.
fn quiet_service() -> (tempfile::TempDir, DoppelService, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    std::fs::create_dir_all(root.join("src/api")).unwrap();
    std::fs::write(root.join("src/api/user.ts"), "x\n".repeat(100)).unwrap();
    let svc = DoppelService::with_root(&dir.path().join("state"));
    let mut t = target();
    t.covered_until_ms = at(0, 23, 10);
    svc.mutate(SLUG, |ledger, _| {
        ledger.knowledge.log_targets = vec![t];
        true
    });
    let mut start = DAY0 - 2 * HOUR;
    while start < at(0, 23, 10) {
        svc.store()
            .append_log_window(
                SLUG,
                "t1",
                &LogWindow {
                    start_ms: start,
                    end_ms: start + 15 * MIN,
                    asked_from_ms: start,
                    asked_to_ms: start + 15 * MIN,
                    lines_read: 90,
                    ..LogWindow::default()
                },
            )
            .unwrap();
        start += 15 * MIN;
    }
    (dir, svc, root)
}

fn operate_duties(svc: &DoppelService, filter: DutyFilter) -> Vec<raum_core::doppel::Duty> {
    svc.store()
        .duties(SLUG, filter)
        .into_iter()
        .filter(|d| d.kind == DutyKind::Operate)
        .collect()
}

/// The operate release test: a quiet service, a release at 09:12, 31
/// `TypeError` lines after it, raum closed overnight.
#[tokio::test]
async fn an_error_after_a_release_is_followed_until_the_logs_stop_showing_it() {
    let (_dir, svc, root) = quiet_service();
    let reader = Recorded {
        deploy: Some(at(1, 9, 12)),
        ..Recorded::default()
    };
    let errors: Vec<u64> = (0..31).map(|i| at(1, 9, 31) + i * 30 * 1000).collect();
    reader.push(fly_output(at(1, 9, 30), at(1, 10, 0), &errors));
    let now = at(1, 10, 0);
    let tells = sync(&svc, SLUG, &root, None, &reader, now).await;

    // The read was the fixed form, and asked from where the last stopped.
    assert_eq!(
        reader.asked.lock().unwrap().as_slice(),
        [["fly", "logs", "--no-tail", "-a", "web"].map(str::to_string)]
    );
    // One duty, one code-made message: counts, place, release and gap.
    let live = operate_duties(&svc, DutyFilter::Live);
    assert_eq!(live.len(), 1);
    let duty = &live[0];
    assert_eq!(tells.len(), 1);
    assert_eq!(
        tells[0].text,
        format!(
            "prod web (fly app web) logged 31 errors in the last hour (usually 0). 31 are \
             TypeError at src/api/user.ts:88, new since the release at {}. Not seen {}–{}: fly \
             keeps only recent lines.",
            hm(at(1, 9, 12)),
            hm(at(0, 23, 10)),
            hm(at(1, 9, 30)),
        )
    );
    assert!(!tells[0].urgent);
    assert!(work::wants_step(duty, now), "its closer look is owed");
    let ledger = svc.ledger(SLUG);
    let t = &ledger.knowledge.log_targets[0];
    assert_eq!((t.covered_until_ms, t.last_deploy_ms), (now, at(1, 9, 12)));

    // A replayed beat reads nothing and adds nothing.
    let journal = svc.store().read_journal(SLUG).len();
    assert!(
        sync(&svc, SLUG, &root, None, &reader, now + MIN)
            .await
            .is_empty()
    );
    assert_eq!(reader.reads(), 1);
    assert_eq!(operate_duties(&svc, DutyFilter::All).len(), 1);
    assert_eq!(svc.store().read_journal(SLUG).len(), journal);

    // With the budget spent the closer look waits, and says so.
    let spec = work::spec(DutyKind::Operate).unwrap();
    let gate = GateInput {
        duty,
        spec,
        budget: Budget {
            spent: true,
            pace: Pace::Spent,
        },
        paused: false,
        muted: false,
        session_working: false,
        look_runs_today: 0,
        look_cap: 10,
        strong_runs_today: 0,
        strong_cap: 2,
        research_auto: false,
        step_in_flight: false,
        now_ms: now,
    };
    let deferral = work::step_gate(&gate).unwrap_err();
    assert_eq!(deferral.why, BUDGET_WAIT);

    // Three quiet hours with traffic close it.
    let mut t = now;
    let mut closed = Vec::new();
    while t < at(1, 13, 0) {
        reader.push(fly_output(t - MIN, t + 15 * MIN, &[]));
        closed = sync(&svc, SLUG, &root, None, &reader, t + 15 * MIN).await;
        t += 15 * MIN;
        if t < at(1, 13, 0) {
            assert!(closed.is_empty(), "still open at {t}");
        }
    }
    assert_eq!(
        closed.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(),
        [format!(
            "prod web (fly app web): no TypeError at src/api/user.ts:88 for 3 hours over 1080 \
             lines since {}. Closed.",
            hm(at(1, 10, 0))
        )]
    );
    assert!(operate_duties(&svc, DutyFilter::Live).is_empty());
    let first_id = duty.id.clone();

    // It comes back: a new duty.
    reader.push(fly_output(
        at(1, 12, 59),
        at(1, 13, 15),
        &[at(1, 13, 2), at(1, 13, 3), at(1, 13, 4)],
    ));
    let tells = sync(&svc, SLUG, &root, None, &reader, at(1, 13, 15)).await;
    assert_eq!(tells.len(), 1);
    let live = operate_duties(&svc, DutyFilter::Live);
    assert_eq!(live.len(), 1);
    assert_ne!(live[0].id, first_id);
}

#[tokio::test]
async fn the_journal_fact_holds_only_code_made_text() {
    let (_dir, svc, root) = quiet_service();
    let reader = Recorded {
        deploy: Some(at(1, 9, 12)),
        ..Recorded::default()
    };
    reader.push(fly_output(at(1, 9, 30), at(1, 10, 0), &[at(1, 9, 40); 4]));
    sync(&svc, SLUG, &root, None, &reader, at(1, 10, 0)).await;
    let facts: Vec<_> = svc
        .store()
        .read_journal(SLUG)
        .into_iter()
        .filter(|e| e.kind == JournalKind::Fact)
        .collect();
    assert_eq!(facts.len(), 1);
    let fact = &facts[0];
    assert_eq!(fact.session, WATCH_LOGS);
    let duty = &operate_duties(&svc, DutyFilter::Live)[0];
    assert_eq!(fact.key.as_deref(), Some(duty.subject.as_str()));
    assert_eq!(
        fact.text,
        format!(
            "prod web (fly app web): 4 errors in the last hour (usually 0); new since the \
             release at {}: TypeError at src/api/user.ts:88 (4).",
            hm(at(1, 9, 12))
        )
    );
    for text in [&fact.text, duty.result.as_ref().unwrap()] {
        assert!(!text.contains("cannot read"), "{text}");
        assert!(!text.contains("example.com"), "{text}");
    }
}

#[tokio::test]
async fn samples_never_enter_the_thread() {
    let (_dir, svc, root) = quiet_service();
    let reader = Recorded {
        deploy: Some(at(1, 9, 12)),
        ..Recorded::default()
    };
    reader.push(fly_output(at(1, 9, 30), at(1, 10, 0), &[at(1, 9, 40); 4]));
    for tell in sync(&svc, SLUG, &root, None, &reader, at(1, 10, 0)).await {
        svc.post_tell(SLUG, &tell);
    }
    let duty = operate_duties(&svc, DutyFilter::Live).remove(0);
    // The explain step answers; its reading is a message of its own.
    let mut after = duty.clone();
    let material = super::operate::material(
        &svc,
        SLUG,
        &duty,
        &raum_core::config::DoppelConfig::default(),
    )
    .unwrap();
    let job = work::job(&duty, "This run: it.", &material, at(1, 10, 5)).unwrap();
    assert!(job.tool_less);
    assert!(job.prompt.contains("cannot read 'id' of undefined"));
    assert!(!job.prompt.contains("bob@example.com"), "redacted");
    let answer = json!({ "decision": "bug", "summary": "The user lookup fails for new accounts.", "places": [] });
    for tell in work::apply_answer(&mut after, &answer, &material, at(1, 10, 5)).unwrap() {
        svc.post_tell(SLUG, &tell);
    }
    assert_eq!(after.step, STEP_EXPLAINED);
    let thread: Vec<String> = svc.thread(SLUG, 50).into_iter().map(|m| m.text).collect();
    assert_eq!(thread.len(), 2, "{thread:?}");
    for text in &thread {
        assert!(!text.contains("cannot read"), "{text}");
        assert!(!text.contains("example.com"), "{text}");
    }
    // The developer gets the examples by a command, redacted.
    let sig = OperateDetail::of(&duty).sig.unwrap();
    let shown = samples(&svc, SLUG, "t1", &sig);
    assert!(!shown.is_empty() && shown.len() <= 3);
    assert!(shown.iter().all(|s| !s.contains("bob@example.com")));
    assert!(samples(&svc, SLUG, "gone", &sig).is_empty());
}

#[tokio::test]
async fn a_failed_read_covers_nothing_and_is_said_once() {
    let (_dir, svc, root) = quiet_service();
    let reader = Recorded {
        deploy: Some(at(1, 9, 12)),
        ..Recorded::default()
    };
    reader.push(fly_output(at(1, 9, 30), at(1, 10, 0), &[at(1, 9, 40); 4]));
    sync(&svc, SLUG, &root, None, &reader, at(1, 10, 0)).await;
    reader
        .out
        .lock()
        .unwrap()
        .push_back(Ok((Some(1), "Error: not logged in".into(), false)));
    assert!(
        sync(&svc, SLUG, &root, None, &reader, at(1, 10, 20))
            .await
            .is_empty()
    );
    let ledger = svc.ledger(SLUG);
    assert_eq!(
        ledger.knowledge.log_targets[0].covered_until_ms,
        at(1, 10, 0)
    );
    let duty = operate_duties(&svc, DutyFilter::Live).remove(0);
    let said = duty.evidence.last().unwrap().text.clone();
    assert_eq!(
        said,
        "Could not read the logs: `fly` ended with exit code 1"
    );
    // Not tried again within 15 minutes; the output is in nothing doppel
    // keeps.
    assert!(
        sync(&svc, SLUG, &root, None, &reader, at(1, 10, 25))
            .await
            .is_empty()
    );
    assert_eq!(reader.reads(), 2);
    assert!(
        svc.store()
            .read_journal(SLUG)
            .iter()
            .all(|e| !e.text.contains("not logged in"))
    );
}

#[tokio::test]
async fn muting_the_logs_or_removing_the_target_ends_its_errors() {
    let (_dir, svc, root) = quiet_service();
    let reader = Recorded {
        deploy: Some(at(1, 9, 12)),
        ..Recorded::default()
    };
    reader.push(fly_output(at(1, 9, 30), at(1, 10, 0), &[at(1, 9, 40); 4]));
    sync(&svc, SLUG, &root, None, &reader, at(1, 10, 0)).await;
    let tells = sync(&svc, SLUG, &root, Some(MUTED), &reader, at(1, 10, 30)).await;
    assert_eq!(tells.len(), 1);
    assert_eq!(tells[0].text, MUTED);
    assert_eq!(reader.reads(), 1, "nothing read while muted");
    let dropped = operate_duties(&svc, DutyFilter::All);
    assert_eq!(dropped[0].state, DutyState::Dropped);

    // A target the developer removed: its duty ends, nothing is read.
    let (_dir, svc, root) = quiet_service();
    reader.push(fly_output(at(1, 9, 30), at(1, 10, 0), &[at(1, 9, 40); 4]));
    sync(&svc, SLUG, &root, None, &reader, at(1, 10, 0)).await;
    svc.mutate(SLUG, |ledger, _| ledger.knowledge.remove_target("t1"));
    let tells = sync(&svc, SLUG, &root, None, &reader, at(1, 10, 30)).await;
    assert_eq!(tells[0].text, "That log target was removed.");
    assert!(operate_duties(&svc, DutyFilter::Live).is_empty());
}

/// Reads as [`Recorded`]; while a read runs, the owner refuses target
/// `refuse`.
struct Refusing {
    recorded: Recorded,
    svc: DoppelService,
    refuse: &'static str,
}

impl LogReader for Refusing {
    fn read(
        &self,
        root: &Path,
        argv: &[String],
    ) -> impl Future<Output = Result<(Option<i32>, String, bool), String>> + Send {
        let refuse = self.refuse;
        self.svc.mutate(SLUG, |ledger, _| {
            for t in &mut ledger.knowledge.log_targets {
                if t.id == refuse {
                    t.status = ProbeStatus::Denied;
                }
            }
            true
        });
        self.recorded.read(root, argv)
    }

    fn last_deploy(
        &self,
        root: &Path,
        environment: Option<&str>,
    ) -> impl Future<Output = Option<u64>> + Send {
        self.recorded.last_deploy(root, environment)
    }
}

/// Each read goes by the ledger right before it (`policy::read_logs_now`):
/// a target the owner refuses while the beat reads another is not read, one
/// never allowed is not either, and nothing is read once doppel is paused
/// in the project.
#[tokio::test]
async fn a_target_refused_during_the_beat_or_never_allowed_is_not_read() {
    let (_dir, svc, root) = quiet_service();
    let mut second = target();
    second.id = "t2".into();
    second.covered_until_ms = at(0, 23, 10);
    let mut proposed = target();
    proposed.id = "t3".into();
    proposed.status = ProbeStatus::Proposed;
    proposed.covered_until_ms = at(0, 23, 10);
    svc.mutate(SLUG, |ledger, _| {
        ledger.knowledge.log_targets.extend([second, proposed]);
        true
    });
    let reader = Refusing {
        recorded: Recorded::default(),
        svc: svc.clone(),
        refuse: "t2",
    };
    reader
        .recorded
        .push(fly_output(at(1, 9, 30), at(1, 10, 0), &[]));
    sync(&svc, SLUG, &root, None, &reader, at(1, 10, 0)).await;
    assert_eq!(
        reader.recorded.reads(),
        1,
        "t1 only: t2 was refused meanwhile, t3 was never allowed"
    );
    let ledger = svc.ledger(SLUG);
    assert!(policy::read_logs_now(&ledger, "t1").automatic());
    assert_eq!(
        policy::read_logs_now(&ledger, "t2").verdict,
        Verdict::Unavailable
    );
    assert_eq!(policy::read_logs_now(&ledger, "t3").verdict, Verdict::Owner);
    assert_eq!(
        policy::read_logs_now(&ledger, "gone").verdict,
        Verdict::Unavailable
    );

    // Paused in the project: t1 is due again and is not read.
    svc.mutate(SLUG, |ledger, _| {
        ledger.paused = true;
        true
    });
    reader
        .recorded
        .push(fly_output(at(1, 10, 0), at(1, 10, 30), &[]));
    sync(&svc, SLUG, &root, None, &reader, at(1, 10, 30)).await;
    assert_eq!(reader.recorded.reads(), 1);
    assert_eq!(
        policy::read_logs_now(&svc.ledger(SLUG), "t1").verdict,
        Verdict::Deferred
    );
}

#[test]
fn the_release_is_read_from_one_environment_only() {
    let list = json!([
        { "environment": "production", "created_at": "2026-12-04T09:12:00Z" },
        { "environment": "production", "created_at": "2026-12-03T15:00:00Z" },
    ]);
    assert_eq!(newest_deploy(&list, None), Some(at(1, 9, 12)));
    assert_eq!(newest_deploy(&list, Some("production")), Some(at(1, 9, 12)));
    assert_eq!(newest_deploy(&list, Some("staging")), None);
    let mixed = json!([
        { "environment": "staging", "created_at": "2026-12-04T10:00:00Z" },
        { "environment": "production", "created_at": "2026-12-04T09:12:00Z" },
    ]);
    assert_eq!(newest_deploy(&mixed, None), None, "which one is unknown");
    assert_eq!(
        newest_deploy(&mixed, Some("production")),
        Some(at(1, 9, 12))
    );
    // The real reader exists; it is never run here.
    let _ = Cli;
}

// ---- Azure (plan 60 §3.9) ----------------------------------------------------

const WORKSPACE: &str = "6f1c2d3e-4a5b-4c6d-8e9f-0a1b2c3d4e5f";

/// A project with no log target yet.
fn bare_service() -> (tempfile::TempDir, DoppelService, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    std::fs::create_dir_all(&root).unwrap();
    let svc = DoppelService::with_root(&dir.path().join("state"));
    (dir, svc, root)
}

/// A project whose study noted Application Insights `web-ai` from the
/// Bicep file; its check question opened and the owner allowed it. The
/// target was read quietly (90 requests per half hour) until `until`.
/// Returns the target's id and the part's.
fn watched_by_insights(svc: &DoppelService, until: u64) -> (String, String) {
    use raum_core::doppel::understanding::{
        CheckAnswer, Cite, EntryDraft, Part, ScopeFrom, ScopeValue, answer_checks,
        open_check_question, parse_slot,
    };
    let mut ids = (String::new(), String::new());
    svc.mutate(SLUG, |ledger, _| {
        let part = ledger
            .understanding
            .add(
                EntryDraft {
                    slot: parse_slot("observe.monitoring").unwrap(),
                    text: "Application Insights web-ai watches the API".into(),
                    absent: false,
                    cites: vec![Cite::File {
                        path: "infra/main.bicep".into(),
                        line: 12,
                        quote: "name: 'web-ai'".into(),
                        blob: "b1".into(),
                    }],
                    part: Some(Part {
                        provider: "app_insights".into(),
                        name: "web-ai".into(),
                        scope: BTreeMap::from([(
                            "resource_group".to_string(),
                            ScopeValue {
                                value: "rg-prod".into(),
                                from: ScopeFrom::File {
                                    path: "infra/main.bicep".into(),
                                    line: 14,
                                },
                            },
                        )]),
                        deployed: Some(true),
                    }),
                },
                raum_core::doppel::Origin::ModelFromProject,
                DAY0,
            )
            .unwrap();
        ledger.understanding.round.studied_ms = DAY0;
        let q = open_check_question(ledger, false, DAY0).unwrap();
        let item = q.items.iter().find(|i| i.part == part).unwrap();
        assert_eq!(
            item.label,
            "count errors and failed requests in Application Insights `web-ai` every 30 minutes"
        );
        answer_checks(ledger, &q.id, CheckAnswer::Allow, DAY0).unwrap();
        let t = ledger
            .knowledge
            .log_targets
            .iter_mut()
            .find(|t| t.part.as_deref() == Some(part.as_str()))
            .unwrap();
        assert_eq!(t.status, ProbeStatus::Allowed);
        t.covered_until_ms = until;
        ids = (t.id.clone(), part);
        true
    });
    // Half hours ending at `until`, from the evening before.
    let mut start = until - 30 * MIN * ((until - (DAY0 - 2 * HOUR)) / (30 * MIN));
    while start < until {
        svc.store()
            .append_log_window(
                SLUG,
                &ids.0,
                &LogWindow {
                    start_ms: start,
                    end_ms: start + 30 * MIN,
                    asked_from_ms: start,
                    asked_to_ms: start + 30 * MIN,
                    lines_read: 90,
                    ..LogWindow::default()
                },
            )
            .unwrap();
        start += 30 * MIN;
    }
    ids
}

/// `az monitor app-insights query` exceptions: `n` null references between
/// `first` and `last`.
fn insights_exceptions(n: u32, first: u64, last: u64) -> String {
    json!({
        "tables": [{
            "name": "PrimaryResult",
            "columns": [
                { "name": "type", "type": "string" },
                { "name": "problemId", "type": "string" },
                { "name": "n", "type": "long" },
                { "name": "first", "type": "datetime" },
                { "name": "last", "type": "datetime" },
                { "name": "sample", "type": "string" },
            ],
            "rows": if n == 0 { json!([]) } else { json!([[
                "System.NullReferenceException",
                "System.NullReferenceException at Shop.Api.UserController.Get",
                n,
                rfc(first),
                rfc(last),
                "Object reference not set to an instance of an object. for bob@example.com",
            ]]) },
        }],
    })
    .to_string()
}

/// The requests by result code.
fn insights_requests(ok: u32, failed: u32) -> String {
    json!({
        "tables": [{
            "name": "PrimaryResult",
            "columns": [
                { "name": "resultCode", "type": "string" },
                { "name": "n", "type": "long" },
            ],
            "rows": [["200", ok], ["500", failed]],
        }],
    })
    .to_string()
}

fn sight_of(svc: &DoppelService, part: &str) -> raum_core::doppel::understanding::OperateSight {
    let ledger = svc.ledger(SLUG);
    let parts = ledger.understanding.parts();
    let p = parts.iter().find(|p| p.id == part).unwrap();
    operate::operate_sight(p, &ledger.knowledge).unwrap()
}

/// The Azure release test: Application Insights `web-ai`, allowed by the
/// click, 31 `NullReferenceException` after a release at 09:12.
#[tokio::test]
async fn an_azure_error_after_a_release_opens_one_duty_that_says_requests() {
    let (_dir, svc, root) = bare_service();
    let (target, _) = watched_by_insights(&svc, at(1, 9, 20));
    let reader = Recorded {
        deploy: Some(at(1, 9, 12)),
        ..Recorded::default()
    };
    reader.push(insights_exceptions(31, at(1, 9, 21), at(1, 9, 49)));
    reader.push(insights_requests(1200, 31));
    let now = at(1, 10, 0);
    let tells = sync(&svc, SLUG, &root, None, &reader, now).await;

    // Two reads, both the fixed shapes, over 09:20 to ten minutes ago.
    let asked = reader.asked.lock().unwrap().clone();
    let window = format!(
        "between (datetime({}) .. datetime({}))",
        rfc(at(1, 9, 20)).replace(".000Z", "Z"),
        rfc(at(1, 9, 50)).replace(".000Z", "Z")
    );
    let azure: Vec<&Vec<String>> = asked.iter().filter(|a| a[0] == "az").collect();
    assert_eq!(azure.len(), 2, "{asked:?}");
    assert!(azure[0][9].starts_with("exceptions | where timestamp "));
    assert!(azure[1][9].starts_with("requests | where timestamp "));
    assert!(azure.iter().all(|a| a[9].contains(&window)), "{azure:?}");
    assert!(
        asked
            .iter()
            .flatten()
            .all(|w| w != "extension" && w != "add"),
        "nothing installed"
    );

    // One duty: the exception, not its failed requests again.
    let live: Vec<_> = operate_duties(&svc, DutyFilter::Live)
        .into_iter()
        .filter(|d| OperateDetail::of(d).target == target)
        .collect();
    assert_eq!(live.len(), 1, "{live:?}");
    assert_eq!(tells.len(), 1);
    assert_eq!(
        tells[0].text,
        format!(
            "Application Insights `web-ai` logged 31 errors and failed requests in the last hour \
             (usually 0). 31 are NullReferenceException, new since the release at {}.",
            hm(at(1, 9, 12)),
        )
    );
    // No message text left the reducer but into the examples.
    let thread: Vec<String> = svc.thread(SLUG, 50).into_iter().map(|m| m.text).collect();
    let journal: Vec<String> = svc
        .store()
        .read_journal(SLUG)
        .into_iter()
        .map(|e| e.text)
        .collect();
    for text in thread.iter().chain(&journal).chain([&tells[0].text]) {
        assert!(!text.contains("Object reference"), "{text}");
    }
    let sig = OperateDetail::of(&live[0]).sig.unwrap();
    let shown = samples(&svc, SLUG, &target, &sig);
    assert_eq!(shown.len(), 1);
    assert!(!shown[0].contains("bob@example.com"));
    // The next read waits half an hour.
    assert!(
        sync(&svc, SLUG, &root, None, &reader, now + 20 * MIN)
            .await
            .is_empty()
    );
    assert_eq!(reader.reads(), 2);
}

#[tokio::test]
async fn a_target_failing_three_times_gets_a_code_made_reason_and_one_success_clears_it() {
    let (_dir, svc, root) = bare_service();
    let (target, part) = watched_by_insights(&svc, at(1, 9, 20));
    let reader = Recorded::default();
    let missing = "ERROR: 'app-insights' is misspelled or not recognized by the system.\nIf the \
                   command is from an extension, please make sure the corresponding extension \
                   is installed.";
    let state = |svc: &DoppelService| {
        let t = svc
            .ledger(SLUG)
            .knowledge
            .log_targets
            .into_iter()
            .find(|t| t.id == target)
            .unwrap();
        (t.failures, t.failing)
    };
    for (n, now) in [at(1, 10, 0), at(1, 10, 30), at(1, 11, 0)]
        .into_iter()
        .enumerate()
    {
        reader
            .out
            .lock()
            .unwrap()
            .push_back(Ok((Some(2), missing.to_string(), false)));
        sync(&svc, SLUG, &root, None, &reader, now).await;
        let (failures, failing) = state(&svc);
        assert_eq!(failures, u32::try_from(n + 1).unwrap());
        assert_eq!(failing.is_some(), n == 2, "after {} failures", n + 1);
    }
    assert_eq!(reader.reads(), 3, "one read per try, never retried early");
    let why = sight_of(&svc, &part).status.why().unwrap().to_string();
    assert_eq!(
        why,
        "it needs the az extension application-insights; `az extension add -n \
         application-insights` installs it"
    );
    // Nothing was covered meanwhile; one good read clears the reason.
    assert_eq!(
        svc.ledger(SLUG)
            .knowledge
            .log_targets
            .iter()
            .find(|t| t.id == target)
            .unwrap()
            .covered_until_ms,
        at(1, 9, 20)
    );
    reader.push(insights_exceptions(0, 0, 0));
    reader.push(insights_requests(400, 0));
    sync(&svc, SLUG, &root, None, &reader, at(1, 11, 30)).await;
    assert_eq!(state(&svc), (0, None));
    assert_eq!(
        sight_of(&svc, &part).status,
        raum_core::doppel::understanding::SightStatus::Allowed
    );
}

#[tokio::test]
async fn a_log_analytics_target_looks_its_workspace_up_once() {
    let (_dir, svc, root) = bare_service();
    let mut t = LogTarget {
        id: "la".into(),
        provider: LogProvider::LogAnalytics,
        scope: BTreeMap::from([
            ("name".to_string(), "logs-prod".to_string()),
            ("resource_group".to_string(), "rg-prod".to_string()),
        ]),
        label: "Log Analytics workspace `logs-prod`".into(),
        status: ProbeStatus::Allowed,
        ..LogTarget::default()
    };
    svc.mutate(SLUG, |ledger, _| {
        ledger.knowledge.log_targets = vec![t.clone()];
        true
    });
    let lookup = [
        "az",
        "monitor",
        "log-analytics",
        "workspace",
        "show",
        "--name",
        "logs-prod",
        "--resource-group",
        "rg-prod",
        "--query",
        "customerId",
        "-o",
        "tsv",
    ]
    .map(str::to_string);
    // Two lines: nothing kept, the target says why, no query runs.
    let reader = Recorded::default();
    reader.push(format!("{WORKSPACE}\n{WORKSPACE}\n"));
    sync(&svc, SLUG, &root, None, &reader, at(1, 10, 0)).await;
    assert_eq!(
        reader.asked.lock().unwrap().as_slice(),
        std::slice::from_ref(&lookup)
    );
    let kept = svc.ledger(SLUG).knowledge.log_targets[0].clone();
    assert!(!kept.scope.contains_key("workspace_id"));
    assert_eq!(
        kept.failing.as_deref(),
        Some("I could not find the workspace id")
    );
    // Not again within a day.
    sync(&svc, SLUG, &root, None, &reader, at(1, 20, 0)).await;
    assert_eq!(reader.reads(), 1);
    // A day later: one GUID is kept, and the reads use it.
    reader.push(format!("{}\n", WORKSPACE.to_uppercase()));
    reader.push(json!([]).to_string());
    reader.push(
        json!([{ "TableName": "PrimaryResult", "ResultCode": "200", "n": "50" }]).to_string(),
    );
    sync(&svc, SLUG, &root, None, &reader, at(2, 10, 30)).await;
    let asked = reader.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 4, "{asked:?}");
    assert_eq!(asked[1], lookup);
    assert_eq!(
        &asked[2][..6],
        [
            "az",
            "monitor",
            "log-analytics",
            "query",
            "--workspace",
            WORKSPACE
        ]
    );
    t = svc.ledger(SLUG).knowledge.log_targets[0].clone();
    assert_eq!(
        t.scope.get("workspace_id").map(String::as_str),
        Some(WORKSPACE)
    );
    assert_eq!((t.failing, t.failures), (None, 0));
    assert_eq!(t.covered_until_ms, at(2, 10, 20));
}
