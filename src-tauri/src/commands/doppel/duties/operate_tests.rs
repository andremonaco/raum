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
use raum_core::doppel::{DutyFilter, DutyKind, JournalKind, Pace, ProbeStatus, WATCH_LOGS};
use raum_core::usage::time::format_rfc3339_ms;
use serde_json::json;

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
            frees_at_ms: Some(now + 4 * HOUR),
        },
        estimate_micros: None,
        paused: false,
        muted: false,
        backing_off: false,
        session_working: false,
        kind_runs_today: 0,
        oldest_kind_run_ms: None,
        look_runs_today: 0,
        look_share: 10,
        strong_runs_today: 0,
        strong_cap: 2,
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

    // It comes back: a new duty that follows the old one.
    reader.push(fly_output(
        at(1, 12, 59),
        at(1, 13, 15),
        &[at(1, 13, 2), at(1, 13, 3), at(1, 13, 4)],
    ));
    let tells = sync(&svc, SLUG, &root, None, &reader, at(1, 13, 15)).await;
    assert_eq!(tells.len(), 1);
    let live = operate_duties(&svc, DutyFilter::Live);
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].follows.as_deref(), Some(first_id.as_str()));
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
    let material = super::operate::material(&svc, SLUG, &duty).unwrap();
    let job = work::job(&duty, "This run: it.", &material, at(1, 10, 5)).unwrap();
    assert!(job.tool_less);
    assert!(job.prompt.contains("cannot read 'id' of undefined"));
    assert!(!job.prompt.contains("bob@example.com"), "redacted");
    let answer =
        json!({ "what": "The user lookup fails for new accounts.", "where": null, "kind": "bug" });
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
