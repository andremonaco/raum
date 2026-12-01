//! `raum gate status` — the pull-request review gate, as seen from a pane.
//!
//! An agent that opens a pull request inside raum is not done: the review
//! gate (`commands/github/review_gate.rs`) reviews it in the background, and
//! the PR may only merge once that passes. This subcommand is how the agent
//! finds out where the gate stands and where the reviewers' findings are,
//! without a GUI: it reads the same `state/review-gates.json` the app writes
//! and matches the record to the worktree it is run in.
//!
//! Read-only, short-lived, never boots the GUI. Exit codes are meant for
//! scripts and agents: `0` nothing blocks the merge, `1` the gate failed,
//! `3` it has not finished yet.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use raum_core::store::ConfigStore;

use crate::commands::github::review_gate::{
    GateStatus, ReviewGate, ReviewerStatus, load_records, records_file,
};

const HELP: &str = "raum gate status — where the pull-request review gate stands

USAGE:
    raum gate status [OPTIONS]

Run it in the worktree whose branch has the pull request.

OPTIONS:
    --wait        Block until the gate has finished (up to 60 minutes).
    --json        Print the gate record as JSON.
    -h, --help    Show this message.

EXIT CODES:
    0   Nothing blocks the merge: passed, skipped by the user, exempt, or the
        gate is switched off.
    1   The gate failed or a reviewer did not finish. Read the reviewer logs
        printed below, fix the findings, push — the gate runs again.
    3   The gate is still running, or has not picked the pull request up yet.";

const WAIT_LIMIT: Duration = Duration::from_secs(60 * 60);
const WAIT_STEP: Duration = Duration::from_secs(5);

/// Entry point for the `gate` subcommand. `args` is everything after the
/// `gate` token. Returns the process exit code.
#[must_use]
pub fn run(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("status") => status(&args[1..]),
        Some("-h" | "--help") | None => {
            println!("{HELP}");
            0
        }
        Some(other) => {
            eprintln!("raum gate: unknown subcommand `{other}` (try `raum gate --help`)");
            2
        }
    }
}

fn status(args: &[String]) -> i32 {
    let mut wait = false;
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--wait" => wait = true,
            "--json" => json = true,
            "-h" | "--help" => {
                println!("{HELP}");
                return 0;
            }
            other => {
                eprintln!("raum gate status: unknown argument `{other}`");
                return 2;
            }
        }
    }

    let active = ConfigStore::default()
        .read_config()
        .is_ok_and(|cfg| cfg.pull_requests.review_gate.is_active());
    if !active {
        if json {
            println!("{{\"active\":false}}");
        } else {
            println!("The review gate is switched off — nothing blocks the merge.");
        }
        return 0;
    }
    let Some(worktree) = current_worktree() else {
        eprintln!("raum gate status: not inside a git worktree");
        return 2;
    };

    let started = Instant::now();
    loop {
        let gate = find_gate(&worktree);
        let code = exit_code(gate.as_ref());
        if wait && code == 3 && started.elapsed() < WAIT_LIMIT {
            std::thread::sleep(WAIT_STEP);
            continue;
        }
        if json {
            let value = serde_json::json!({ "active": true, "gate": gate });
            println!("{value}");
        } else {
            println!("{}", render(gate.as_ref()));
        }
        return code;
    }
}

/// The record for the pull request checked out at `worktree`, if any.
fn find_gate(worktree: &Path) -> Option<ReviewGate> {
    load_records_including_running(&records_file())
        .into_iter()
        .find(|gate| same_path(Path::new(&gate.path), worktree))
}

/// [`load_records`] drops `running` records, which is right for the app after
/// a restart and wrong here: a run in flight is exactly what this reports.
fn load_records_including_running(path: &Path) -> Vec<ReviewGate> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_else(|| load_records(path).into_values().collect())
}

fn exit_code(gate: Option<&ReviewGate>) -> i32 {
    match gate.map(|g| g.status) {
        None | Some(GateStatus::Running) => 3,
        Some(GateStatus::Failed | GateStatus::Error) => 1,
        Some(GateStatus::Passed | GateStatus::Overridden | GateStatus::Exempt) => 0,
    }
}

fn render(gate: Option<&ReviewGate>) -> String {
    let Some(gate) = gate else {
        return "pending — the review gate has not picked this pull request up yet.\n\
                It starts by itself once the pull request is open and not a draft."
            .to_string();
    };
    let headline = match gate.status {
        GateStatus::Running => "running — the pull request may not merge yet",
        GateStatus::Passed => "passed — the pull request may merge",
        GateStatus::Failed => "failed — fix the findings and push; the gate runs again",
        GateStatus::Error => "did not finish — a reviewer crashed, timed out or gave no verdict",
        GateStatus::Overridden => "skipped by the user — the pull request may merge",
        GateStatus::Exempt => "exempt — opened before the gate was enabled",
    };
    let mut out = format!("#{} review gate: {headline}", gate.number);
    for run in &gate.reviewers {
        let state = match run.status {
            ReviewerStatus::Queued => "queued",
            ReviewerStatus::Running => "running",
            ReviewerStatus::Passed => "passed",
            ReviewerStatus::Failed => "failed",
            ReviewerStatus::Error => "error",
        };
        let _ = write!(out, "\n  {:<8} {}", state, run.label);
        if let Some(detail) = &run.detail {
            let _ = write!(out, " — {detail}");
        }
        if run.status != ReviewerStatus::Queued {
            let _ = write!(out, "\n           log: {}", run.log_path);
        }
    }
    out
}

/// Root of the worktree the command runs in.
fn current_worktree() -> Option<PathBuf> {
    let out = crate::git::git_bare()
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !raw.is_empty()).then(|| PathBuf::from(raw))
}

fn same_path(a: &Path, b: &Path) -> bool {
    let ca = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca == cb
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::github::review_gate::ReviewerRun;
    use raum_core::AgentKind;

    fn gate(status: GateStatus) -> ReviewGate {
        ReviewGate {
            key: "github.com/a/b#7".to_string(),
            number: 7,
            path: "/wt".to_string(),
            status,
            head_sha: "abc".to_string(),
            reviewed_sha: None,
            started_at: 0,
            finished_at: None,
            reviewers: vec![ReviewerRun {
                id: "codex-review".to_string(),
                label: "Codex review".to_string(),
                harness: Some(AgentKind::Codex),
                status: ReviewerStatus::Failed,
                started_at: Some(0),
                finished_at: Some(1),
                detail: None,
                log_path: "/logs/x.log".to_string(),
            }],
        }
    }

    #[test]
    fn exit_codes_separate_blocked_pending_and_clear() {
        assert_eq!(exit_code(None), 3);
        assert_eq!(exit_code(Some(&gate(GateStatus::Running))), 3);
        assert_eq!(exit_code(Some(&gate(GateStatus::Failed))), 1);
        assert_eq!(exit_code(Some(&gate(GateStatus::Error))), 1);
        for clear in [
            GateStatus::Passed,
            GateStatus::Overridden,
            GateStatus::Exempt,
        ] {
            assert_eq!(exit_code(Some(&gate(clear))), 0);
        }
    }

    #[test]
    fn render_points_at_the_reviewer_log() {
        let text = render(Some(&gate(GateStatus::Failed)));
        assert!(text.starts_with("#7 review gate: failed"));
        assert!(text.contains("failed   Codex review"));
        assert!(text.contains("log: /logs/x.log"));
    }

    #[test]
    fn a_running_record_on_disk_is_reported_not_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("review-gates.json");
        std::fs::write(
            &file,
            serde_json::to_vec(&vec![gate(GateStatus::Running)]).unwrap(),
        )
        .unwrap();
        assert_eq!(load_records_including_running(&file).len(), 1);
        assert!(load_records(&file).is_empty());
    }

    #[test]
    fn unknown_arguments_are_a_usage_error() {
        assert_eq!(run(&["nope".to_string()]), 2);
        assert_eq!(run(&["status".to_string(), "--bogus".to_string()]), 2);
    }
}
