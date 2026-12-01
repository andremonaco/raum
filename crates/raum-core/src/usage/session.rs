//! Usage of a single harness session, by the harness's own session id.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::opencode::{self, DbFilter};
use super::pricing::PriceTable;
use super::scan::{FileData, LineParser, UsageSources, read_jsonl_from};
use super::types::{CostKind, Usage, UsageTotals};
use crate::agent::AgentKind;
use crate::review::transcript::encode_cwd_for_claude;

/// Session ids end up in file names; anything that could walk out of the
/// transcript directory is refused.
fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Total usage of one harness session — the stable entry point for callers
/// that need to attribute cost to a session they launched.
///
/// * `kind` — the harness. `Shell` always yields `None`.
/// * `cwd` — the directory the session was launched in. Used to find a Claude
///   Code transcript quickly; every lookup also falls back to a search by id,
///   so a wrong `cwd` costs time, not correctness.
/// * `home_dir` — the user's home (tests pass a temp dir). The harnesses'
///   environment overrides (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`,
///   `XDG_DATA_HOME`) are honoured on top of it.
/// * `harness_session_id` — Claude Code / Codex session UUID, or OpenCode
///   `ses_…` id (what raum stores as `TrackedSession::harness_session_id`).
///
/// Returns `None` when no transcript for the id exists, `Some` (possibly all
/// zeros) when one does. Claude Code sub-agent transcripts of the session are
/// included. Costs use the built-in price table — see
/// [`session_usage_priced`] to apply the user's overrides — and OpenCode's
/// own recorded cost.
///
/// Blocking: reads the transcript from disk (one file for Claude Code and
/// Codex, one query for OpenCode). Call from a blocking thread.
#[must_use]
pub fn session_usage(
    kind: AgentKind,
    cwd: &Path,
    home_dir: &Path,
    harness_session_id: &str,
) -> Option<UsageTotals> {
    session_usage_priced(
        kind,
        cwd,
        home_dir,
        harness_session_id,
        &PriceTable::builtin(),
    )
}

/// [`session_usage`] with an explicit price table (built-in + user overrides).
#[must_use]
pub fn session_usage_priced(
    kind: AgentKind,
    cwd: &Path,
    home_dir: &Path,
    harness_session_id: &str,
    prices: &PriceTable,
) -> Option<UsageTotals> {
    let id = harness_session_id.trim();
    if !is_safe_id(id) {
        return None;
    }
    let sources = UsageSources::discover(home_dir);
    session_usage_in(kind, cwd, &sources, id, prices)
}

pub(crate) fn session_usage_in(
    kind: AgentKind,
    cwd: &Path,
    sources: &UsageSources,
    id: &str,
    prices: &PriceTable,
) -> Option<UsageTotals> {
    let records: Vec<Usage> = match kind {
        AgentKind::ClaudeCode => {
            let main = claude_session_file(&sources.claude_projects, cwd, id)?;
            let mut files = vec![main.clone()];
            let subagents = main.with_extension("").join("subagents");
            if let Ok(entries) = std::fs::read_dir(&subagents) {
                files.extend(
                    entries
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("jsonl")),
                );
            }
            files
                .iter()
                .flat_map(|f| read_whole(f, AgentKind::ClaudeCode))
                .collect()
        }
        AgentKind::Codex => {
            let path = codex_session_file(&sources.codex_homes, id)?;
            read_whole(&path, AgentKind::Codex)
        }
        AgentKind::OpenCode => {
            let data = sources.opencode_data.as_ref()?;
            let db = data.join("opencode.db");
            let from_db = db
                .is_file()
                .then(|| opencode::read_db(&db, DbFilter::Session(id)));
            let legacy = opencode::read_legacy_session(&data.join("storage"), id);
            if from_db.as_ref().is_none_or(Vec::is_empty) && legacy.is_none() {
                return None;
            }
            from_db
                .into_iter()
                .flatten()
                .chain(legacy.into_iter().flatten())
                .map(|(_, u)| u)
                .collect()
        }
        AgentKind::Shell => return None,
    };
    Some(total(&records, prices))
}

fn read_whole(path: &Path, kind: AgentKind) -> Vec<Usage> {
    let mut parser = LineParser::for_kind(kind);
    let mut data = FileData::default();
    let _ = read_jsonl_from(path, 0, &mut parser, &mut data);
    data.events
}

fn total(records: &[Usage], prices: &PriceTable) -> UsageTotals {
    let mut seen = HashSet::new();
    let mut totals = UsageTotals::default();
    for usage in records {
        if let Some(key) = usage.dedupe_key
            && !seen.insert(key)
        {
            continue;
        }
        let cost = match (usage.cost_usd, usage.model.as_deref()) {
            (Some(usd), _) => CostKind::Reported(usd),
            (None, Some(model)) => prices
                .lookup(model)
                .map_or(CostKind::Unpriced, |p| CostKind::Estimated(p.cost(usage))),
            (None, None) => CostKind::Unpriced,
        };
        totals.add(usage, cost);
    }
    totals
}

/// `<projects>/<encoded cwd>/<id>.jsonl`, else any `<projects>/*/<id>.jsonl`.
fn claude_session_file(roots: &[PathBuf], cwd: &Path, id: &str) -> Option<PathBuf> {
    let name = format!("{id}.jsonl");
    if let Some(encoded) = encode_cwd_for_claude(cwd) {
        for root in roots {
            let direct = root.join(&encoded).join(&name);
            if direct.is_file() {
                return Some(direct);
            }
        }
    }
    roots.iter().find_map(|root| {
        std::fs::read_dir(root).ok()?.flatten().find_map(|project| {
            let candidate = project.path().join(&name);
            candidate.is_file().then_some(candidate)
        })
    })
}

/// A rollout whose file name ends in `-<id>.jsonl`, newest day first, then
/// the archive.
fn codex_session_file(homes: &[PathBuf], id: &str) -> Option<PathBuf> {
    let suffix = format!("-{id}.jsonl");
    let matches = |p: &Path| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(&suffix))
    };
    let sorted_dirs = |dir: &Path| -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|e| {
                e.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect()
            })
            .unwrap_or_default();
        dirs.sort_unstable_by(|a, b| b.cmp(a));
        dirs
    };
    let find_in = |dir: &Path| -> Option<PathBuf> {
        std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| matches(p))
    };
    for home in homes {
        for year in sorted_dirs(&home.join("sessions")) {
            for month in sorted_dirs(&year) {
                for day in sorted_dirs(&month) {
                    if let Some(found) = find_in(&day) {
                        return Some(found);
                    }
                }
            }
        }
        if let Some(found) = find_in(&home.join("archived_sessions")) {
            return Some(found);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE_MAIN: &str = r#"{"type":"assistant","timestamp":"2026-12-01T09:00:00.000Z","sessionId":"abc-1","cwd":"/w/repo","requestId":"r1","message":{"id":"m1","model":"claude-fable-5-2","usage":{"input_tokens":1000000,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#;
    const CLAUDE_SUB: &str = r#"{"type":"assistant","timestamp":"2026-12-01T09:01:00.000Z","sessionId":"abc-1","isSidechain":true,"cwd":"/w/repo","requestId":"r2","message":{"id":"m2","model":"claude-haiku-5-5","usage":{"input_tokens":1000000,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#;

    #[test]
    fn claude_session_includes_subagents() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".claude/projects/-w-repo");
        std::fs::create_dir_all(dir.join("abc-1/subagents")).unwrap();
        std::fs::write(
            dir.join("abc-1.jsonl"),
            format!("{CLAUDE_MAIN}\n{CLAUDE_MAIN}\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("abc-1/subagents/agent-x.jsonl"),
            format!("{CLAUDE_SUB}\n"),
        )
        .unwrap();
        let sources = UsageSources::under_home(home.path());
        let prices = PriceTable::builtin();

        let t = session_usage_in(
            AgentKind::ClaudeCode,
            Path::new("/w/repo"),
            &sources,
            "abc-1",
            &prices,
        )
        .unwrap();
        assert_eq!(t.total_tokens, 2_000_000, "main once + sub-agent");
        assert_eq!(t.calls, 2);
        // $8 (Fable 5.2) + $0.10 (Haiku 5.5), estimated.
        assert!((t.cost_usd - 8.10).abs() < 1e-9);
        assert!(t.cost_estimated);

        // Wrong cwd still finds it by id.
        let t2 = session_usage_in(
            AgentKind::ClaudeCode,
            Path::new("/nope"),
            &sources,
            "abc-1",
            &prices,
        )
        .unwrap();
        assert_eq!(t2, t);
        assert!(
            session_usage_in(
                AgentKind::ClaudeCode,
                Path::new("/w/repo"),
                &sources,
                "zzz",
                &prices
            )
            .is_none()
        );
    }

    #[test]
    fn codex_session_by_filename_suffix() {
        let home = tempfile::tempdir().unwrap();
        let day = home.path().join(".codex/sessions/2026/12/01");
        std::fs::create_dir_all(&day).unwrap();
        let id = "01a23124-8d3b-7480-b54c-29170b44da8c";
        let body = [
            r#"{"timestamp":"2026-12-01T10:26:50.613Z","type":"session_meta","payload":{"id":"01a23124-8d3b-7480-b54c-29170b44da8c","cwd":"/w"}}"#,
            r#"{"timestamp":"2026-12-01T10:26:51.000Z","type":"turn_context","payload":{"model":"gpt-6.2-sol"}}"#,
            r#"{"timestamp":"2026-12-01T10:26:55.696Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":20885,"cached_input_tokens":15232,"output_tokens":29,"total_tokens":20914},"last_token_usage":{"input_tokens":20885,"cached_input_tokens":15232,"output_tokens":29,"total_tokens":20914}}}}"#,
        ]
        .join("\n");
        std::fs::write(
            day.join(format!("rollout-2026-12-01T10-26-50-{id}.jsonl")),
            body,
        )
        .unwrap();
        let sources = UsageSources::under_home(home.path());
        let t = session_usage_in(
            AgentKind::Codex,
            Path::new("/w"),
            &sources,
            id,
            &PriceTable::builtin(),
        )
        .unwrap();
        assert_eq!(t.total_tokens, 20_914);
        assert_eq!(t.cache_read_tokens, 15_232);
    }

    #[test]
    fn opencode_session_from_db_and_unsafe_ids_are_refused() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path().join(".local/share/opencode");
        std::fs::create_dir_all(&data).unwrap();
        opencode::tests::write_db(
            &data.join("opencode.db"),
            &[(
                "msg_a1",
                "ses_1",
                1_782_122_631_588,
                opencode::tests::ASSISTANT,
            )],
            &[("ses_1", "/w")],
        );
        let sources = UsageSources::under_home(home.path());
        let prices = PriceTable::builtin();
        let t = session_usage_in(
            AgentKind::OpenCode,
            Path::new("/w"),
            &sources,
            "ses_1",
            &prices,
        )
        .unwrap();
        assert_eq!(t.total_tokens, 31_485);
        assert!((t.cost_usd - 0.02221).abs() < 1e-12);
        assert!(!t.cost_estimated);
        assert!(
            session_usage_in(
                AgentKind::OpenCode,
                Path::new("/w"),
                &sources,
                "ses_x",
                &prices
            )
            .is_none()
        );
        assert!(
            session_usage(
                AgentKind::ClaudeCode,
                Path::new("/w"),
                home.path(),
                "../etc"
            )
            .is_none()
        );
        assert!(session_usage(AgentKind::Shell, Path::new("/w"), home.path(), "abc").is_none());
    }
}
