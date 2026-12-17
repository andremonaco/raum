//! Fixtures for the outcome tests here and in `store/outcome`: raum's own
//! release process and a fake clock on Thursday 17 December 2026.

use super::*;

/// Thursday 17 December 2026, 00:00 UTC.
pub(crate) const THU_MIDNIGHT: u64 = 1_797_465_600_000;
pub(crate) const MIN: u64 = 60 * 1000;
pub(crate) const HOUR: u64 = 60 * MIN;
/// Thursday, 10:00 UTC (11:00 in Berlin).
pub(crate) const NOW: u64 = THU_MIDNIGHT + 10 * HOUR;
/// Berlin in December.
pub(crate) const OFFSET: i32 = 60;
/// The end of Friday 18 December in Berlin: 23:00 UTC, less a millisecond.
pub(crate) const FRIDAY_END: u64 = THU_MIDNIGHT + 2 * 24 * HOUR - HOUR - 1;

/// The bot's release branch as first proposed (a 0.x patch bump).
pub(crate) const BOT_HEAD: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";
/// The release branch after the owner applied the correction.
pub(crate) const FIXED_HEAD: &str = "b2c3d4e5f60718293a4b5c6d7e8f901234567890";
/// The bot force-pushed the branch again from a newer `main`.
pub(crate) const REPUSHED_HEAD: &str = "c3d4e5f60718293a4b5c6d7e8f90123456789012";
/// doppel's own correction commit.
pub(crate) const PREPARED_COMMIT: &str = "d4e5f60718293a4b5c6d7e8f9012345678901234";

pub(crate) const ID: &str = "o0123456789";

/// raum's `propose-release.yml`, as [`detect_process`] reads it.
pub(crate) fn raum_process() -> ReleaseProcess {
    ReleaseProcess {
        source: ".github/workflows/propose-release.yml".into(),
        base: "main".into(),
        branch_prefix: "release/v".into(),
        title_prefix: "chore(release): v".into(),
        manifest: "src-tauri/Cargo.toml".into(),
        lockfile: Some("Cargo.lock".into()),
        lock_package: Some("raum".into()),
        changelog: Some("src-tauri/CHANGELOG.md".into()),
    }
}

pub(crate) fn raum() -> ProjectRef {
    ProjectRef {
        slug: "raum".into(),
        name: "raum".into(),
    }
}

pub(crate) fn friday() -> Deadline {
    Deadline {
        date: "2026-12-18".into(),
        said: "friday".into(),
        due_ms: FRIDAY_END,
        utc_offset_minutes: OFFSET,
    }
}

pub(crate) const SAID: &str = "Get raum 0.3.0 ready for release by Friday";

/// The owner's order, from message `seq`.
pub(crate) fn new_outcome(seq: Option<u64>) -> NewOutcome {
    NewOutcome {
        terms: DelegationTerms {
            project_slug: "raum".into(),
            project_name: "raum".into(),
            version: "0.3.0".into(),
            due: Some(friday()),
            said: SAID.into(),
        },
        process: Some(raum_process()),
        source: OutcomeSource {
            message_seq: seq,
            origin: Origin::DeveloperTyped,
            author: MessageAuthor::Typed,
            said: SAID.into(),
            at_ms: NOW,
        },
    }
}

/// The outcome as accepted at [`NOW`].
pub(crate) fn accepted() -> Outcome {
    new_outcome(Some(7)).into_outcome(ID.into(), NOW)
}

/// An open release pull request on `release/v<branch_version>` into `main`.
pub(crate) fn pr(number: u64, head: &str, branch_version: &str) -> ReleaseCandidate {
    ReleaseCandidate {
        number,
        url: format!("https://github.com/example/raum/pull/{number}"),
        title: format!("chore(release): v{branch_version}"),
        head_ref: format!("release/v{branch_version}"),
        head_sha: head.into(),
        base_ref: "main".into(),
        state: PrState::Open,
        draft: false,
        cross_repository: false,
        merge_sha: None,
    }
}

/// The release files at `head`, all naming `version`.
pub(crate) fn files(head: &str, version: &str) -> FilesRead {
    FilesRead {
        head: head.into(),
        manifest: Read::Seen(Some(version.into())),
        lock: Some(Read::Seen(Some(version.into()))),
        changelog: Some(Read::Seen(ChangelogRead {
            missing: false,
            versions: vec![version.into(), "0.2.1".into(), "0.2.0".into()],
        })),
    }
}

pub(crate) fn ci_green(head: &str) -> Read<CiRead> {
    Read::Seen(CiRead {
        head: head.into(),
        passed: vec!["build".into(), "test".into(), "clippy".into()],
        url: Some("https://github.com/example/raum/actions/runs/1".into()),
        ..CiRead::default()
    })
}

pub(crate) fn ci_running(head: &str) -> Read<CiRead> {
    Read::Seen(CiRead {
        head: head.into(),
        passed: vec!["clippy".into()],
        pending: vec!["build".into(), "test".into()],
        ..CiRead::default()
    })
}

pub(crate) fn ci_red(head: &str) -> Read<CiRead> {
    Read::Seen(CiRead {
        head: head.into(),
        passed: vec!["clippy".into()],
        failed: vec!["test".into()],
        url: Some("https://github.com/example/raum/actions/runs/2".into()),
        ..CiRead::default()
    })
}

pub(crate) fn auto() -> Authority {
    Authority::new(Autonomy::Auto, Autonomy::Auto, true)
}

pub(crate) fn ask() -> Authority {
    Authority::new(Autonomy::Auto, Autonomy::Ask, true)
}

/// Everything read about `pr` at `at`: the open list holds it, and it is
/// read by number once the outcome follows it.
pub(crate) fn observe(
    o: &Outcome,
    at: u64,
    pr: &ReleaseCandidate,
    files: FilesRead,
    ci: Read<CiRead>,
) -> Observation {
    let open = if pr.state == PrState::Open {
        vec![pr.clone()]
    } else {
        Vec::new()
    };
    Observation {
        at_ms: at,
        open: Read::Seen(open),
        bound: bound_number(o).map(|_| Read::Seen(pr.clone())),
        files: Some(files),
        ci: Some(ci),
        prepared: None,
        agent_working: false,
    }
}

/// Nothing open, nothing bound.
pub(crate) fn nothing_open(at: u64) -> Observation {
    Observation {
        at_ms: at,
        open: Read::Seen(Vec::new()),
        bound: None,
        files: None,
        ci: None,
        prepared: None,
        agent_working: false,
    }
}

/// What `git` reads in doppel's worktree after a right correction.
pub(crate) fn right_correction() -> PreparedRead {
    PreparedRead {
        head: PREPARED_COMMIT.into(),
        dirty: false,
        starts_from_candidate: true,
        changed: vec![
            "Cargo.lock".into(),
            "src-tauri/CHANGELOG.md".into(),
            "src-tauri/Cargo.toml".into(),
        ],
        manifest: Some("0.3.0".into()),
        lock: Some("0.3.0".into()),
        changelog: ChangelogRead {
            missing: false,
            versions: vec!["0.3.0".into(), "0.2.1".into()],
        },
        session_done: true,
    }
}

/// The status of check `key`.
pub(crate) fn status(o: &Outcome, key: &CheckKey) -> CheckStatus {
    o.check(key).map_or(CheckStatus::Unknown, |c| c.status)
}

/// A gate context where everything allows the step.
pub(crate) fn open_gate(at: u64) -> PrepareContext {
    PrepareContext {
        enabled: true,
        paused: false,
        authority: auto(),
        budget: Budget {
            spent: false,
            pace: crate::doppel::Pace::Full,
        },
        backing_off: false,
        agent_working: false,
        busy: false,
        prepares_today: 0,
        now_ms: at,
    }
}
