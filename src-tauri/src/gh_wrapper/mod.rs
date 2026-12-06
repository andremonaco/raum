//! raum's `gh` wrapper: the review gate, before the pull request exists.
//!
//! Every raum pane has a `gh` first on `PATH` ([`shell`]) that runs
//! `raum gate gh <args>` — this module. It lets everything through to the
//! real `gh` except opening a pull request ([`args::classify`]) for a commit
//! the gate has not passed:
//!
//! * passed, skipped by the user or exempt: the real `gh` runs;
//! * never reviewed (or reviewed at an earlier commit): raum is asked to
//!   review it ([`GATE_REQUESTED_EVENT`]), and the call ends at once with a
//!   message to wait with `raum gate status --wait` and try again — never
//!   blocking until the review ends, which would run into harness shell
//!   timeouts;
//! * still being reviewed: the same message;
//! * failed: the reviewers' log files, as `raum gate status` prints them.
//!
//! In a fix session doppel started (`RAUM_DOPPEL_WORKER=1`) it refuses to
//! open a pull request at all: raum pushes the fix and opens its pull
//! request once the commit has been checked. That session runs in a sandbox
//! without network anyway; the refusal is the message it gets.
//!
//! Otherwise it fails open. Inside a gate reviewer (`RAUM_REVIEW_GATE=1`), with the
//! gate switched off, raum's config unreadable, the app unreachable, outside
//! a branch checkout, or on any other trouble, the real `gh` runs as if the
//! wrapper were not there: it must never break `gh`.

mod args;
mod shell;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub(crate) use shell::session_env;

use crate::cli_gate::{
    Checkout, Found, current_worktree, find_gate, load_records_including_running, read_gate_config,
    render,
};
use crate::commands::github::review_gate::{
    GATE_REQUESTED_EVENT, GateStatus, ReviewGate, covers, records_file,
};
use args::{GhCall, PrCreate, classify};

/// Set in the environment of a fix session doppel started.
pub(crate) const DOPPEL_WORKER_ENV: &str = "RAUM_DOPPEL_WORKER";

/// What a fix session hears when it tries to open a pull request.
const WORKER_REFUSAL: &str = "This session prepares a fix. raum pushes it and opens the pull \
request once the commit has been checked; commit your work and stop.";

/// `raum gate gh <args>`: decide, then either run the real `gh` (this
/// process becomes it) or return the exit code of a refusal.
pub(crate) fn run(args: &[OsString]) -> i32 {
    let lossy: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if let Some(code) = hold_back(&lossy, &Env::from_process()) {
        return code;
    }
    exec_real_gh(args)
}

/// What the decision reads from outside the arguments.
#[derive(Debug)]
struct Env {
    /// `RAUM_REVIEW_GATE=1`: this is a gate reviewer.
    reviewer: bool,
    /// `RAUM_DOPPEL_WORKER=1`: this is a fix session doppel started.
    worker: bool,
    /// Where raum's `config.toml` lives.
    config_root: PathBuf,
    /// `state/review-gates.json`.
    records: PathBuf,
    /// The app's event socket (`RAUM_EVENT_SOCK`).
    socket: Option<String>,
}

impl Env {
    fn from_process() -> Self {
        Self {
            reviewer: std::env::var_os("RAUM_REVIEW_GATE").is_some_and(|v| v == "1"),
            worker: std::env::var_os(DOPPEL_WORKER_ENV).is_some_and(|v| v == "1"),
            config_root: raum_core::paths::config_root(),
            records: records_file(),
            socket: std::env::var(raum_hooks::RAUM_EVENT_SOCK_ENV)
                .ok()
                .filter(|s| !s.is_empty()),
        }
    }
}

/// The checkout a pull request would be opened from.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    path: PathBuf,
    branch: String,
    head: String,
}

/// What to do with a pull-request creation.
#[derive(Debug)]
enum Action {
    /// Let it through.
    Proceed,
    /// A run is reviewing the branch: try again once it has finished.
    Wait(ReviewGate),
    /// The gate failed for this commit.
    Refuse(Box<ReviewGate>),
    /// Nobody reviewed this commit: ask for a review.
    Review,
}

/// `Some(exit code)` when the call must not go through; `None` runs `gh`.
fn hold_back(args: &[String], env: &Env) -> Option<i32> {
    let GhCall::CreatePr(create) = classify(args) else {
        return None;
    };
    if env.worker {
        eprintln!("{WORKER_REFUSAL}");
        return Some(4);
    }
    if env.reviewer {
        return None;
    }
    // Unreadable is not "off" for `raum gate status`; here it lets gh run.
    let cfg = read_gate_config(&env.config_root).ok()?;
    if !cfg.is_active() {
        return None;
    }
    let socket = env.socket.as_deref()?;
    let target = resolve_target(create.head.as_deref())?;
    let records = load_records_including_running(&env.records);
    match decide(records, &target, cfg.rerun_on_push) {
        Action::Proceed => None,
        Action::Wait(gate) => {
            reachable(socket)?;
            eprintln!("{}", waiting_message(&target, &gate));
            Some(3)
        }
        Action::Refuse(gate) => {
            reachable(socket)?;
            eprintln!("{}", failed_message(&target, *gate));
            Some(1)
        }
        Action::Review => {
            request_review(socket, &target, &create)?;
            eprintln!("{}", review_message(&target));
            Some(3)
        }
    }
}

/// Where the records stand for `target`. A commit a run vouched for (it
/// started there, or its own reviewer committed it) is not reviewed again.
fn decide(records: Vec<ReviewGate>, target: &Target, rerun_on_push: bool) -> Action {
    let checkout = Checkout {
        branch: Some(target.branch.clone()),
        head: Some(target.head.clone()),
    };
    match find_gate(records, &target.path, &checkout, rerun_on_push) {
        Found::Nothing | Found::Outdated(_) => Action::Review,
        Found::Gate(gate) => match gate.status {
            // Whatever it is reviewing — a shipping reviewer may just have
            // committed the HEAD it will vouch for.
            GateStatus::Running => Action::Wait(gate),
            GateStatus::Passed | GateStatus::Overridden | GateStatus::Exempt => Action::Proceed,
            // Cut off by raum's exit: no verdict.
            GateStatus::Error if gate.interrupted() => Action::Review,
            GateStatus::Failed | GateStatus::Error if covers(&gate, &target.head) => {
                Action::Refuse(Box::new(gate))
            }
            // A failure about an earlier commit says nothing about this one.
            GateStatus::Failed | GateStatus::Error => Action::Review,
        },
    }
}

/// The checkout the pull request's head comes from: the one `gh` runs in,
/// or — for `--head <branch>` naming another branch — the worktree that has
/// that branch checked out. `None` (let `gh` run) when there is none.
fn resolve_target(head: Option<&str>) -> Option<Target> {
    let path = current_worktree()?;
    let here = Checkout::read();
    // `owner:branch` names a fork's branch; only the branch can be local.
    let wanted = head.map(|h| h.rsplit_once(':').map_or(h, |(_, b)| b));
    match (wanted, here.branch, here.head) {
        (None, Some(branch), Some(head)) => Some(Target { path, branch, head }),
        (Some(w), Some(branch), Some(head)) if w == branch => Some(Target { path, branch, head }),
        (Some(w), _, _) => worktree_with_branch(w),
        _ => None,
    }
}

/// The worktree (of the repository `gh` runs in) that has `branch` checked
/// out.
fn worktree_with_branch(branch: &str) -> Option<Target> {
    let out = crate::git::git_bare()
        .args(["worktree", "list", "--porcelain"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_worktrees(&String::from_utf8_lossy(&out.stdout))
        .into_iter()
        .find(|t| t.branch == branch)
}

fn parse_worktrees(porcelain: &str) -> Vec<Target> {
    porcelain
        .split("\n\n")
        .filter_map(|entry| {
            let mut path = None;
            let mut head = None;
            let mut branch = None;
            for line in entry.lines() {
                if let Some(p) = line.strip_prefix("worktree ") {
                    path = Some(PathBuf::from(p));
                } else if let Some(h) = line.strip_prefix("HEAD ") {
                    head = Some(h.to_string());
                } else if let Some(b) = line.strip_prefix("branch refs/heads/") {
                    branch = Some(b.to_string());
                }
            }
            Some(Target {
                path: path?,
                branch: branch?,
                head: head?,
            })
        })
        .collect()
}

/// Whether the app listens on its event socket — the gate's answer means
/// nothing while it is gone (no run would ever start or finish).
fn reachable(socket: &str) -> Option<()> {
    std::os::unix::net::UnixStream::connect(socket)
        .ok()
        .map(|_| ())
}

/// Ask the app to review `target`. `None` when it could not be told.
fn request_review(socket: &str, target: &Target, create: &PrCreate) -> Option<()> {
    use std::io::Write;
    let mut stream = std::os::unix::net::UnixStream::connect(socket).ok()?;
    stream
        .set_write_timeout(Some(std::time::Duration::from_secs(1)))
        .ok()?;
    stream
        .write_all(request_line(target, create).as_bytes())
        .ok()
}

/// The newline-terminated event-socket envelope for [`GATE_REQUESTED_EVENT`].
fn request_line(target: &Target, create: &PrCreate) -> String {
    let session = std::env::var(raum_hooks::RAUM_SESSION_ENV)
        .ok()
        .filter(|s| !s.is_empty());
    let mut line = serde_json::json!({
        "harness": "raum",
        "event": GATE_REQUESTED_EVENT,
        "session_id": session,
        "payload": {
            "path": target.path.to_string_lossy(),
            "branch": target.branch,
            "head": target.head,
            "base": create.base,
        },
    })
    .to_string();
    line.push('\n');
    line
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

fn review_message(target: &Target) -> String {
    format!(
        "raum: no pull request opened — the review gate has not reviewed {} on {} yet.\n\
         The review has started now. Run `raum gate status --wait`; once it passes, run this \
         `gh` command again.",
        short(&target.head),
        target.branch
    )
}

fn waiting_message(target: &Target, gate: &ReviewGate) -> String {
    let what = if covers(gate, &target.head) {
        format!("{} on {}", short(&target.head), target.branch)
    } else {
        target.branch.clone()
    };
    format!(
        "raum: no pull request opened — the review gate is still reviewing {what}.\n\
         Run `raum gate status --wait`; once it passes, run this `gh` command again."
    )
}

fn failed_message(target: &Target, gate: ReviewGate) -> String {
    let report = render(&Found::Gate(gate), Some(&target.head));
    format!(
        "raum: no pull request opened — the review gate failed for {} on {}.\n\n{report}\n\n\
         Read the findings in the logs above, fix them and commit, then run this `gh` command \
         again: it starts a review of the new commit.",
        short(&target.head),
        target.branch
    )
}

/// Become the real `gh`. Only returns on failure.
fn exec_real_gh(args: &[OsString]) -> i32 {
    use std::os::unix::process::CommandExt;
    let Some(gh) = real_gh(
        std::env::var_os("PATH").as_deref(),
        std::env::var_os(shell::GH_DIR_ENV).as_deref(),
    ) else {
        eprintln!("gh: command not found");
        return 127;
    };
    let err = std::process::Command::new(&gh).args(args).exec();
    eprintln!("gh: {}: {err}", gh.display());
    127
}

/// The first `gh` on `path` that is not raum's wrapper: neither in the
/// wrapper's own directory (`own_dir`) nor any other copy of it (it carries
/// [`shell::MARKER`]). Never the wrapper, so never a loop.
fn real_gh(path: Option<&std::ffi::OsStr>, own_dir: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let own = own_dir.map(|d| canonical(Path::new(d)));
    std::env::split_paths(path?)
        .filter(|dir| !dir.as_os_str().is_empty())
        .filter(|dir| own.as_deref().is_none_or(|own| canonical(dir) != own))
        .map(|dir| dir.join("gh"))
        .find(|gh| {
            let executable = std::fs::metadata(gh)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
            executable && !is_wrapper(gh)
        })
}

fn is_wrapper(file: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 256];
    let Ok(mut f) = std::fs::File::open(file) else {
        return false;
    };
    let n = f.read(&mut head).unwrap_or(0);
    let marker = shell::MARKER.as_bytes();
    head.get(..n)
        .is_some_and(|bytes| bytes.windows(marker.len()).any(|w| w == marker))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::github::review_gate::{ReviewerRun, ReviewerStatus};
    use raum_core::review::gate::GatePosture;

    fn target() -> Target {
        Target {
            path: PathBuf::from("/wt"),
            branch: "feat/x".to_string(),
            head: "abc".to_string(),
        }
    }

    fn gate(status: GateStatus, head: &str) -> ReviewGate {
        ReviewGate {
            key: "pre:/repo/.git@feat/x".to_string(),
            number: 0,
            path: "/wt".to_string(),
            branch: Some("feat/x".to_string()),
            status,
            head_sha: head.to_string(),
            reviewed_sha: None,
            started_at: 1,
            finished_at: Some(2),
            reviewers: vec![ReviewerRun {
                id: "ship".to_string(),
                label: "Ship".to_string(),
                harness: None,
                status: ReviewerStatus::Failed,
                started_at: Some(1),
                finished_at: Some(2),
                detail: None,
                log_path: "/logs/ship.log".to_string(),
            }],
            posture: GatePosture::Normal,
        }
    }

    fn action(records: Vec<ReviewGate>) -> &'static str {
        match decide(records, &target(), true) {
            Action::Proceed => "proceed",
            Action::Wait(_) => "wait",
            Action::Refuse(_) => "refuse",
            Action::Review => "review",
        }
    }

    #[test]
    fn a_commit_is_let_through_once_the_gate_vouched_for_it() {
        assert_eq!(action(vec![gate(GateStatus::Passed, "abc")]), "proceed");
        assert_eq!(action(vec![gate(GateStatus::Overridden, "abc")]), "proceed");
        assert_eq!(action(vec![gate(GateStatus::Exempt, "old")]), "proceed");
        // The shipping reviewer's own fix commit counts as reviewed.
        let mut fixed = gate(GateStatus::Passed, "old");
        fixed.reviewed_sha = Some("abc".to_string());
        assert_eq!(action(vec![fixed]), "proceed");
        // So does the record the pull request took over (after-PR net).
        let mut pr = gate(GateStatus::Passed, "abc");
        pr.key = "github.com/o/r#7".to_string();
        pr.number = 7;
        assert_eq!(action(vec![pr]), "proceed");
    }

    #[test]
    fn an_unreviewed_commit_is_sent_for_review() {
        assert_eq!(action(vec![]), "review");
        assert_eq!(action(vec![gate(GateStatus::Passed, "old")]), "review");
        assert_eq!(action(vec![gate(GateStatus::Failed, "old")]), "review");
        // A run raum's exit cut short reached no verdict.
        let mut cut = gate(GateStatus::Error, "abc");
        cut.finished_at = None;
        assert_eq!(action(vec![cut]), "review");
        // Another branch's record in the same checkout says nothing.
        let mut other = gate(GateStatus::Passed, "abc");
        other.branch = Some("feat/y".to_string());
        assert_eq!(action(vec![other]), "review");
    }

    #[test]
    fn a_failed_or_running_review_holds_the_pull_request_back() {
        assert_eq!(action(vec![gate(GateStatus::Failed, "abc")]), "refuse");
        assert_eq!(action(vec![gate(GateStatus::Error, "abc")]), "refuse");
        assert_eq!(action(vec![gate(GateStatus::Running, "abc")]), "wait");
        // Running for the commit before a shipping reviewer's own fix.
        assert_eq!(action(vec![gate(GateStatus::Running, "old")]), "wait");
        let Action::Refuse(gate) = decide(vec![gate(GateStatus::Failed, "abc")], &target(), true)
        else {
            panic!("not refused");
        };
        let text = failed_message(&target(), *gate);
        assert!(text.contains("log: /logs/ship.log"), "{text}");
        assert!(
            text.contains("feat/x (no pull request yet) review gate: failed"),
            "{text}"
        );
    }

    /// Without re-reviews on push, the last verdict on the branch stands —
    /// as `raum gate status` reports it, so the two never disagree.
    #[test]
    fn without_rerun_on_push_a_passed_branch_stays_passed() {
        let records = vec![gate(GateStatus::Passed, "old")];
        assert!(matches!(decide(records, &target(), false), Action::Proceed));
        let records = vec![gate(GateStatus::Failed, "old")];
        assert!(matches!(decide(records, &target(), false), Action::Review));
    }

    #[test]
    fn the_request_names_the_checkout_and_the_base() {
        let create = PrCreate {
            base: Some("dev".to_string()),
            head: None,
        };
        let line = request_line(&target(), &create);
        assert!(line.ends_with('\n'));
        let v: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(v["harness"], "raum");
        assert_eq!(v["event"], GATE_REQUESTED_EVENT);
        assert_eq!(v["payload"]["path"], "/wt");
        assert_eq!(v["payload"]["branch"], "feat/x");
        assert_eq!(v["payload"]["head"], "abc");
        assert_eq!(v["payload"]["base"], "dev");
    }

    #[test]
    fn worktrees_are_found_by_branch() {
        let porcelain = "worktree /repo\nHEAD 111\nbranch refs/heads/main\n\n\
                         worktree /wt/x\nHEAD 222\nbranch refs/heads/feat/x\n\n\
                         worktree /wt/d\nHEAD 333\ndetached\n";
        let all = parse_worktrees(porcelain);
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].path, PathBuf::from("/wt/x"));
        assert_eq!(all[1].head, "222");
    }

    /// The real-gh lookup skips the wrapper's own directory and every copy of
    /// the wrapper, so `gh` never runs itself.
    #[test]
    fn the_real_gh_is_never_the_wrapper() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mk = |name: &str, body: &str| {
            let d = dir.path().join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("gh"), body).unwrap();
            std::fs::set_permissions(d.join("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();
            d
        };
        let own = mk("own", &shell::wrapper_script("/x/raum"));
        let copy = mk("copy", &shell::wrapper_script("/y/raum"));
        let plain = dir.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(plain.join("gh"), "not executable").unwrap();
        let real = mk("real", "#!/bin/sh\n");
        let path = std::env::join_paths([&own, &copy, &plain, &real]).unwrap();
        let found = real_gh(Some(&path), Some(own.as_os_str())).unwrap();
        assert_eq!(found, real.join("gh"));
        // No real gh at all: nothing, not the wrapper.
        let path = std::env::join_paths([&own, &copy]).unwrap();
        assert_eq!(real_gh(Some(&path), Some(own.as_os_str())), None);
        assert_eq!(real_gh(None, None), None);
    }

    #[test]
    fn the_wrapper_refuses_pr_create_in_a_worker() {
        let dir = tempfile::tempdir().unwrap();
        let env = |worker: bool| Env {
            reviewer: false,
            worker,
            // No config, no app: everywhere else this lets gh through.
            config_root: dir.path().join("config"),
            records: dir.path().join("review-gates.json"),
            socket: None,
        };
        let create = ["pr".to_string(), "create".to_string()];
        assert_eq!(hold_back(&create, &env(true)), Some(4));
        assert_eq!(
            hold_back(&["pr".into(), "create".into(), "--fill".into()], &env(true)),
            Some(4)
        );
        // Everything else still runs, reading included.
        for other in [&["pr", "view"][..], &["pr", "list"], &["repo", "view"]] {
            let args: Vec<String> = other.iter().map(|a| (*a).to_string()).collect();
            assert_eq!(hold_back(&args, &env(true)), None, "{other:?}");
        }
        // Outside a worker, with no gate and no app: the real gh.
        assert_eq!(hold_back(&create, &env(false)), None);
        assert!(WORKER_REFUSAL.contains("commit your work and stop"));
    }

    /// Fail-open: everything that is not "a pull request is being opened
    /// while the gate is on and raum is there to review it" runs the real gh.
    #[test]
    fn the_wrapper_fails_open() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        std::fs::create_dir_all(&root).unwrap();
        let env = |reviewer: bool, socket: Option<&Path>| Env {
            reviewer,
            worker: false,
            config_root: root.clone(),
            records: dir.path().join("review-gates.json"),
            socket: socket.map(|s| s.to_string_lossy().into_owned()),
        };
        let create = ["pr".to_string(), "create".to_string()];
        let listener_path = dir.path().join("app.sock");
        let listener = std::os::unix::net::UnixListener::bind(&listener_path).unwrap();
        let app = Some(listener_path.as_path());

        // Not a pull-request creation.
        assert_eq!(
            hold_back(&["pr".into(), "view".into()], &env(false, app)),
            None
        );
        // The gate was never switched on (no config at all).
        assert_eq!(hold_back(&create, &env(false, app)), None);
        // Switched off.
        std::fs::write(
            root.join("config.toml"),
            "[pull_requests.review_gate]\nenabled = false\n",
        )
        .unwrap();
        assert_eq!(hold_back(&create, &env(false, app)), None);
        // raum's config cannot be read.
        std::fs::write(root.join("config.toml"), "[pull_requests.review_gate\n").unwrap();
        assert_eq!(hold_back(&create, &env(false, app)), None);

        std::fs::write(
            root.join("config.toml"),
            "[pull_requests.review_gate]\nenabled = true\n",
        )
        .unwrap();
        // Inside a gate reviewer.
        assert_eq!(hold_back(&create, &env(true, app)), None);
        // Outside a raum pane (no socket), or with the app gone.
        assert_eq!(hold_back(&create, &env(false, None)), None);
        let gone = dir.path().join("gone.sock");
        assert_eq!(hold_back(&create, &env(false, Some(&gone))), None);

        // And the one case that holds back: gate on, app there, this test's
        // own checkout never reviewed. The app is asked to review it.
        if resolve_target(None).is_some() {
            listener.set_nonblocking(false).unwrap();
            assert_eq!(hold_back(&create, &env(false, app)), Some(3));
            let (mut conn, _) = listener.accept().unwrap();
            let mut line = String::new();
            std::io::Read::read_to_string(&mut conn, &mut line).unwrap();
            let v: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(v["event"], GATE_REQUESTED_EVENT);
        }
    }
}
