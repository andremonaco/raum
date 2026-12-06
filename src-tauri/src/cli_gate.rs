//! `raum gate status` — the review gate, as seen from a pane.
//!
//! An agent that wants to open a pull request inside raum is not done: the
//! review gate (`commands/github/review_gate.rs`) reviews the branch first —
//! `gh pr create` refuses until it has (`raum gate gh`, [`crate::gh_wrapper`])
//! — and the pull request may only merge once that passed. This subcommand
//! is how the agent finds out where the gate stands and where the reviewers'
//! findings are, without a GUI: it reads the same `state/review-gates.json`
//! the app writes and matches the record to the worktree it is run in.
//!
//! Read-only, short-lived, never boots the GUI. Exit codes are meant for
//! scripts and agents: `0` nothing blocks, `1` the gate failed, `3` it has
//! not finished yet.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use raum_core::config::ReviewGateConfig;
use raum_core::store::ConfigStore;

use crate::commands::github::review_gate::{
    GateStatus, ReviewGate, ReviewerStatus, covers, load_records, records_file,
};

const HELP: &str = "raum gate status — where the review gate stands

USAGE:
    raum gate status [OPTIONS]

Run it in the worktree of the branch: after `gh pr create` refused because
the review was not done, or once the pull request is open.

OPTIONS:
    --wait        Block until the gate has finished (up to 60 minutes).
    --json        Print the gate record as JSON.
    -h, --help    Show this message.

EXIT CODES:
    0   Nothing blocks: passed, skipped by the user, exempt, or the gate is
        switched off. Run `gh pr create` (again) / merge.
    1   The gate failed or a reviewer did not finish. Read the reviewer logs
        printed below, fix the findings and commit; `gh pr create` (or, once
        the pull request is open, the push) starts the gate again.
    2   Usage error, not inside a git worktree, or raum's config.toml cannot
        be read — the gate's state is unknown, so nothing is cleared.
    3   The gate is still running, or the commit checked out has not been
        reviewed yet.";

const WAIT_LIMIT: Duration = Duration::from_secs(60 * 60);
const WAIT_STEP: Duration = Duration::from_secs(5);

/// How long `--wait` gives a commit that the last pre-PR run did not cover
/// to be picked up (the wrapper's request is in flight) before saying so.
const OUTDATED_GRACE: Duration = Duration::from_secs(15);

/// Entry point for the `gate` subcommand. `args` is everything after the
/// `gate` token. Returns the process exit code. (`raum gate gh …` is
/// dispatched before this, from the raw arguments: [`crate::gh_wrapper`].)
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

    let gate_cfg = match read_gate_config(&raum_core::paths::config_root()) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("raum gate status: {e}");
            return 2;
        }
    };
    if !gate_cfg.is_active() {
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
        // Read afresh every round: the agent may commit or push meanwhile.
        let checkout = Checkout::read();
        let found = find_gate(
            load_records_including_running(&records_file()),
            &worktree,
            &checkout,
            gate_cfg.rerun_on_push,
        );
        let code = exit_code(&found);
        // Before a pull request exists nothing but `gh pr create` starts a
        // review: a commit the last run did not cover will not be picked up
        // by waiting.
        let stalled = matches!(&found, Found::Outdated(g) if g.number == 0)
            && started.elapsed() >= OUTDATED_GRACE;
        if wait && code == 3 && !stalled && started.elapsed() < WAIT_LIMIT {
            std::thread::sleep(WAIT_STEP);
            continue;
        }
        if json {
            let (gate, current) = match &found {
                Found::Gate(gate) => (Some(gate), true),
                Found::Outdated(gate) => (Some(gate), false),
                Found::Nothing => (None, false),
            };
            let value = serde_json::json!({ "active": true, "gate": gate, "current": current });
            println!("{value}");
        } else {
            println!("{}", render(&found, checkout.head.as_deref()));
        }
        return code;
    }
}

/// The review gate's settings from `config.toml` under `root`, read without
/// side effects ([`ConfigStore::read_config_readonly`]): a `raum` on `PATH`
/// from another build must not quarantine the running app's config, and a
/// file it cannot parse is an error — its defaults would read as "gate off"
/// and clear every merge. No file at all is a raum that never wrote one:
/// nothing was ever switched on.
pub(crate) fn read_gate_config(root: &Path) -> Result<ReviewGateConfig, String> {
    ConfigStore::new(root)
        .read_config_readonly()
        .map(|cfg| cfg.pull_requests.review_gate)
        .map_err(|e| {
            format!(
                "cannot read {}, so the review gate's settings are unknown: {e}",
                root.join("config.toml").display()
            )
        })
}

/// The branch and commit checked out where the command runs.
#[derive(Debug, Default)]
pub(crate) struct Checkout {
    pub branch: Option<String>,
    pub head: Option<String>,
}

impl Checkout {
    pub(crate) fn read() -> Self {
        let git = |args: &[&str]| {
            let out = crate::git::git_bare().args(args).output().ok()?;
            let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
            (out.status.success() && !raw.is_empty()).then_some(raw)
        };
        Self {
            branch: git(&["symbolic-ref", "--quiet", "--short", "HEAD"]),
            head: git(&["rev-parse", "HEAD"]),
        }
    }
}

/// What the gate has to say about the checkout.
#[derive(Debug)]
pub(crate) enum Found {
    /// The record that answers for the commit checked out.
    Gate(ReviewGate),
    /// The pull request's record is about an earlier commit: a push since has
    /// not been reviewed yet (or has not been pushed at all).
    Outdated(ReviewGate),
    /// No record for this branch yet.
    Nothing,
}

/// The record of the pull request checked out at `worktree`. A worktree can
/// hold records of several pull requests (the main checkout switches
/// branches), so the branch picks among them; records written before the
/// branch was kept match any. With `rerun_on_push` a verdict answers only for
/// the commits it was given — the previous run's verdict must not answer for
/// a commit pushed since, neither "failed" right after the fix nor "passed"
/// for work nobody reviewed.
pub(crate) fn find_gate(
    records: Vec<ReviewGate>,
    worktree: &Path,
    checkout: &Checkout,
    rerun_on_push: bool,
) -> Found {
    let Some(gate) = records
        .into_iter()
        .filter(|gate| same_path(Path::new(&gate.path), worktree))
        .filter(|gate| {
            gate.branch.is_none() || checkout.branch.is_none() || gate.branch == checkout.branch
        })
        .max_by_key(|gate| (gate.branch.is_some(), gate.started_at))
    else {
        return Found::Nothing;
    };
    let outdated = rerun_on_push
        && !matches!(gate.status, GateStatus::Running | GateStatus::Exempt)
        && checkout
            .head
            .as_deref()
            .is_some_and(|head| !covers(&gate, head));
    if outdated {
        Found::Outdated(gate)
    } else {
        Found::Gate(gate)
    }
}

/// [`load_records`] turns `running` records into interrupted errors, which is
/// right for the app after a restart and wrong here: a run in flight is
/// exactly what this reports.
pub(crate) fn load_records_including_running(path: &Path) -> Vec<ReviewGate> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_else(|| load_records(path).into_values().collect())
}

fn exit_code(found: &Found) -> i32 {
    match found {
        Found::Nothing | Found::Outdated(_) => 3,
        Found::Gate(gate) => match gate.status {
            GateStatus::Running => 3,
            GateStatus::Failed | GateStatus::Error => 1,
            GateStatus::Passed | GateStatus::Overridden | GateStatus::Exempt => 0,
        },
    }
}

/// What a record is about: its pull request, or before there is one, its
/// branch.
fn subject(gate: &ReviewGate) -> String {
    if gate.number == 0 {
        format!(
            "{} (no pull request yet)",
            gate.branch.as_deref().unwrap_or("branch")
        )
    } else {
        format!("#{}", gate.number)
    }
}

pub(crate) fn render(found: &Found, head: Option<&str>) -> String {
    let gate = match found {
        Found::Gate(gate) => gate,
        Found::Nothing => {
            return "pending — the review gate has not reviewed this branch yet.\n\
                    `gh pr create` starts it (and refuses until it has passed); a pull request \
                    opened another way is picked up once it is open and not a draft."
                .to_string();
        }
        Found::Outdated(gate) => {
            let short = head.map_or("HEAD", |h| h.get(..12).unwrap_or(h));
            let next = if gate.number == 0 {
                "Run `gh pr create` again: it starts the review of this commit."
            } else {
                "Push the branch if you have not; the gate starts again by itself once \
                 GitHub has the new commit."
            };
            return format!(
                "{} review gate: pending — {short} has not been reviewed yet.\n\
                 The last run was for an earlier commit. {next}",
                subject(gate)
            );
        }
    };
    let headline = match (gate.status, gate.number) {
        (GateStatus::Running, 0) => "running — `gh pr create` waits for it",
        (GateStatus::Passed, 0) => "passed — open the pull request with `gh pr create`",
        (GateStatus::Failed, 0) => {
            "failed — fix the findings and commit; `gh pr create` reviews again"
        }
        (GateStatus::Running, _) => "running — the pull request may not merge yet",
        (GateStatus::Passed, _) => "passed — the pull request may merge",
        (GateStatus::Failed, _) => "failed — fix the findings and push; the gate runs again",
        (GateStatus::Error, _) => {
            "did not finish — a reviewer crashed, timed out or gave no verdict"
        }
        (GateStatus::Overridden, _) => "skipped by the user — the pull request may merge",
        (GateStatus::Exempt, _) => "exempt — opened before the gate was enabled",
    };
    let mut out = format!("{} review gate: {headline}", subject(gate));
    for run in &gate.reviewers {
        let state = match run.status {
            ReviewerStatus::Queued => "queued",
            ReviewerStatus::Running => "running",
            ReviewerStatus::Passed => "passed",
            ReviewerStatus::Failed => "failed",
            ReviewerStatus::Error => "error",
            ReviewerStatus::Skipped => "skipped",
        };
        let _ = write!(out, "\n  {:<8} {}", state, run.label);
        if let Some(detail) = &run.detail {
            let _ = write!(out, " — {detail}");
        }
        // A reviewer that never started wrote no log.
        if run.started_at.is_some() || run.status == ReviewerStatus::Running {
            let _ = write!(out, "\n           log: {}", run.log_path);
        }
    }
    out
}

/// Root of the worktree the command runs in.
pub(crate) fn current_worktree() -> Option<PathBuf> {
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
    use raum_core::review::gate::GatePosture;

    fn gate(status: GateStatus) -> ReviewGate {
        ReviewGate {
            key: "github.com/a/b#7".to_string(),
            number: 7,
            path: "/wt".to_string(),
            branch: Some("feat/x".to_string()),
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
            posture: GatePosture::Normal,
        }
    }

    fn checkout(branch: &str, head: &str) -> Checkout {
        Checkout {
            branch: Some(branch.to_string()),
            head: Some(head.to_string()),
        }
    }

    #[test]
    fn exit_codes_separate_blocked_pending_and_clear() {
        assert_eq!(exit_code(&Found::Nothing), 3);
        assert_eq!(exit_code(&Found::Outdated(gate(GateStatus::Passed))), 3);
        assert_eq!(exit_code(&Found::Gate(gate(GateStatus::Running))), 3);
        assert_eq!(exit_code(&Found::Gate(gate(GateStatus::Failed))), 1);
        assert_eq!(exit_code(&Found::Gate(gate(GateStatus::Error))), 1);
        for clear in [
            GateStatus::Passed,
            GateStatus::Overridden,
            GateStatus::Exempt,
        ] {
            assert_eq!(exit_code(&Found::Gate(gate(clear))), 0);
        }
    }

    #[test]
    fn render_points_at_the_reviewer_log() {
        let text = render(&Found::Gate(gate(GateStatus::Failed)), Some("abc"));
        assert!(text.starts_with("#7 review gate: failed"));
        assert!(text.contains("failed   Codex review"));
        assert!(text.contains("log: /logs/x.log"));
    }

    /// The agent pushed a fix: until the gate has reviewed it, the old run's
    /// verdict answers for nothing — not "failed" (the agent would loop), not
    /// "passed" (it would merge unreviewed work).
    #[test]
    fn a_verdict_answers_only_for_the_commits_it_was_given() {
        let wt = Path::new("/wt");
        for status in [
            GateStatus::Failed,
            GateStatus::Passed,
            GateStatus::Overridden,
        ] {
            let found = find_gate(vec![gate(status)], wt, &checkout("feat/x", "def"), true);
            assert!(matches!(found, Found::Outdated(_)), "{status:?}");
            let found = find_gate(vec![gate(status)], wt, &checkout("feat/x", "abc"), true);
            assert!(matches!(found, Found::Gate(_)), "{status:?}");
            // Without re-reviews on push the last verdict stands.
            let found = find_gate(vec![gate(status)], wt, &checkout("feat/x", "def"), false);
            assert!(matches!(found, Found::Gate(_)), "{status:?}");
        }
        // The reviewer's own pushed fix is what it vouched for.
        let mut fixed = gate(GateStatus::Passed);
        fixed.reviewed_sha = Some("def".to_string());
        let found = find_gate(vec![fixed], wt, &checkout("feat/x", "def"), true);
        assert!(matches!(found, Found::Gate(_)));
        // A run in flight and an exempt PR are what they are, whatever HEAD is.
        for status in [GateStatus::Running, GateStatus::Exempt] {
            let found = find_gate(vec![gate(status)], wt, &checkout("feat/x", "def"), true);
            assert!(matches!(found, Found::Gate(_)), "{status:?}");
        }
    }

    /// The main checkout switches branches; the record of the branch that left
    /// must not answer for the one checked out now.
    #[test]
    fn the_branch_checked_out_picks_the_record() {
        let wt = Path::new("/wt");
        let mut other = gate(GateStatus::Passed);
        other.key = "github.com/a/b#5".to_string();
        other.number = 5;
        other.branch = Some("feat/old".to_string());
        other.started_at = 10;
        let mine = gate(GateStatus::Failed);
        let records = vec![other.clone(), mine];
        match find_gate(records, wt, &checkout("feat/x", "abc"), true) {
            Found::Gate(g) => assert_eq!(g.number, 7),
            found => panic!("{found:?}"),
        }
        let found = find_gate(vec![other], wt, &checkout("feat/x", "abc"), true);
        assert!(matches!(found, Found::Nothing));
    }

    /// An unparsable config is neither quarantined from under the app nor
    /// read as "gate off".
    #[test]
    fn an_unreadable_config_is_an_error_and_stays_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "[pull_requests.review_gate\nenabled = true\n").unwrap();
        assert!(read_gate_config(dir.path()).is_err());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "[pull_requests.review_gate\nenabled = true\n"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        std::fs::write(&file, "[pull_requests.review_gate]\nenabled = true\n").unwrap();
        assert!(read_gate_config(dir.path()).unwrap().enabled);
        std::fs::remove_file(&file).unwrap();
        assert!(!read_gate_config(dir.path()).unwrap().enabled);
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
        let records = load_records_including_running(&file);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].status, GateStatus::Running);
        assert!(
            load_records(&file)
                .values()
                .all(|g| g.status == GateStatus::Error)
        );
    }

    #[test]
    fn unknown_arguments_are_a_usage_error() {
        assert_eq!(run(&["nope".to_string()]), 2);
        assert_eq!(run(&["status".to_string(), "--bogus".to_string()]), 2);
    }
}
