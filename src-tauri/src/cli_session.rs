//! `raum session …` — resolve session references from inside a raum pane.
//!
//! A session reference (`raum://<harness>/<id>`, see
//! [`raum_core::session_ref`]) is copied from one pane and pasted into another
//! harness. That agent then runs:
//!
//!   * `raum session show <ref>` — print the referenced conversation,
//!   * `raum session send <ref> <text>` — deliver a message into the live pane
//!     running that conversation,
//!   * `raum session ref` — print the calling pane's own reference,
//!   * `raum session list` — list the conversations raum is tracking.
//!
//! Everything here is a short-lived process that never boots the GUI and never
//! talks to it. `show` reads the harness's own transcript; `send` drives the
//! pane through tmux (the `-L raum` socket both processes share) or, for
//! OpenCode, the pane's pinned HTTP server. `state/sessions.toml` is the only
//! shared state: it maps a harness session id to the pane running it.

use std::collections::HashSet;

use raum_core::agent::{AgentKind, AgentState};
use raum_core::config::TrackedSession;
use raum_core::paths;
use raum_core::provenance::{Deliveries, PromptAuthor};
use raum_core::review::{read_conversation_from_disk, read_opencode_conversation};
use raum_core::session_ref::{
    SessionRef, Window, compose_message, kind_label, reference_text, render_markdown,
};
use raum_core::store::ConfigStore;
use raum_tmux::TmuxManager;

use crate::prompt_delivery::{self, Channel};

const HELP: &str = "raum session — read and message other agent sessions by reference

A reference looks like raum://<harness>/<id>. Copy one from a pane in raum
(right-click -> Copy Session Reference) or print your own with `raum session ref`.

USAGE:
    raum session show <REF> [--last <N> | --all] [--json]
    raum session send <REF> <TEXT>
    raum session ref
    raum session list [--json]

COMMANDS:
    show    Print the referenced conversation: user and assistant messages,
            with tool calls summarised to one line each. Prints the last 40
            messages by default.
    send    Deliver <TEXT> as a prompt to the pane running the referenced
            session. The pane must be open in raum and not waiting on a
            permission prompt. Pass `-` as <TEXT> to read it from stdin.
    ref     Print the reference of the session in the current pane.
    list    List the sessions raum is tracking that can be referenced.

OPTIONS:
    --last <N>    show: print only the newest N messages (default 40).
    --all         show: print the whole conversation.
    --json        show / list: print JSON instead of text.
    -h, --help    Show this message.";

/// Messages printed by `show` when neither `--last` nor `--all` is given.
const DEFAULT_SHOW_LAST: usize = 40;

/// Entry point for the `session` subcommand. `args` is everything after the
/// `session` token. Returns the process exit code.
#[must_use]
pub fn run(args: &[String]) -> i32 {
    let result = match args.first().map(String::as_str) {
        Some("-h" | "--help") | None => {
            println!("{HELP}");
            return 0;
        }
        // `send` takes free text after <REF>, where `-h` is just a word; only
        // its first argument can be a request for help.
        Some("send") if !matches!(args.get(1).map(String::as_str), Some("-h" | "--help")) => {
            send(&args[1..])
        }
        Some(_) if args.iter().any(|a| a == "-h" || a == "--help") => {
            println!("{HELP}");
            return 0;
        }
        Some("show") => show(&args[1..]),
        Some("ref") => own_reference(),
        Some("list") => list(&args[1..]),
        Some(other) => Err(CliError::usage(format!("unknown subcommand `{other}`"))),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("raum session: {}", e.message);
            if e.code == 2 {
                eprintln!("(try `raum session --help`)");
            }
            e.code
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct CliError {
    code: i32,
    message: String,
}

impl CliError {
    /// Bad invocation.
    fn usage(message: impl Into<String>) -> Self {
        Self {
            code: 2,
            message: message.into(),
        }
    }

    /// The invocation was fine but the request could not be fulfilled.
    fn failed(message: impl Into<String>) -> Self {
        Self {
            code: 1,
            message: message.into(),
        }
    }
}

// ---- show ------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
struct ShowArgs {
    reference: SessionRef,
    window: Window,
    json: bool,
}

fn parse_show_args(args: &[String]) -> Result<ShowArgs, CliError> {
    let mut reference = None;
    let mut window = Window::Last(DEFAULT_SHOW_LAST);
    let mut json = false;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--all" => window = Window::All,
            "--last" => {
                let n = it
                    .next()
                    .and_then(|v| v.parse::<usize>().ok())
                    .filter(|n| *n > 0)
                    .ok_or_else(|| CliError::usage("`--last` needs a positive number"))?;
                window = Window::Last(n);
            }
            flag if flag.starts_with("--") => {
                return Err(CliError::usage(format!("unknown flag `{flag}`")));
            }
            positional => {
                if reference.is_some() {
                    return Err(CliError::usage(format!(
                        "unexpected extra argument `{positional}`"
                    )));
                }
                reference = Some(SessionRef::parse(positional).map_err(CliError::usage)?);
            }
        }
    }
    Ok(ShowArgs {
        reference: reference.ok_or_else(|| CliError::usage("show: missing <REF>"))?,
        window,
        json,
    })
}

fn show(args: &[String]) -> Result<(), CliError> {
    let parsed = parse_show_args(args)?;
    let reference = &parsed.reference;
    let messages = match reference.kind {
        AgentKind::OpenCode => {
            // The pinned port is only known while raum tracks the pane; the
            // reader falls back to the opencode CLI without it.
            let port = tracked_sessions()
                .ok()
                .and_then(|rows| find_session(&rows, reference).and_then(|r| r.opencode_port));
            block_on(read_opencode_conversation(&reference.id, port))?
        }
        kind => {
            let home = dirs::home_dir()
                .ok_or_else(|| CliError::failed("cannot locate the home directory"))?;
            read_conversation_from_disk(kind, &reference.id, &home).map_err(CliError::failed)?
        }
    };
    if parsed.json {
        let shown = match parsed.window {
            Window::All => &messages[..],
            Window::Last(n) => &messages[messages.len().saturating_sub(n)..],
        };
        let doc = serde_json::json!({
            "reference": reference.to_string(),
            "harness": raum_core::session_ref::kind_slug(reference.kind),
            "session_id": reference.id,
            "total_messages": messages.len(),
            "messages": shown,
        });
        println!("{doc}");
    } else {
        print!("{}", render_markdown(reference, &messages, parsed.window));
    }
    Ok(())
}

// ---- send ------------------------------------------------------------------

fn send(args: &[String]) -> Result<(), CliError> {
    let (reference, text) = parse_send_args(args)?;
    let text = if text == "-" {
        let mut buf = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf)
            .map_err(|e| CliError::failed(format!("read stdin: {e}")))?;
        buf
    } else {
        text
    };
    if text.trim().is_empty() {
        return Err(CliError::usage("send: <TEXT> is empty"));
    }

    let rows = tracked_sessions()?;
    let tmux = TmuxManager::default();
    let live: HashSet<String> = tmux
        .list_sessions()
        .map_err(|e| CliError::failed(format!("cannot reach raum's tmux server: {e}")))?
        .into_iter()
        .map(|s| s.id)
        .collect();
    let own_pane = std::env::var(raum_hooks::RAUM_SESSION_ENV).ok();
    let target = check_send_target(&rows, &reference, own_pane.as_deref(), &live)?;
    let sender = own_pane
        .as_deref()
        .and_then(|pane| rows.iter().find(|r| r.session_id == pane))
        .and_then(reference_of);
    let tag = prompt_delivery::delivery_tag();
    let message = compose_message(sender.as_ref(), &tag, &text);
    let channel = match (target.kind, target.opencode_port) {
        (AgentKind::OpenCode, Some(port)) => Channel::OpenCodeHttp(port),
        _ => Channel::TmuxPaste,
    };

    // Recorded before it goes in, so the prompt it becomes is known to be
    // this agent's message, not the user's typing. Without the record the
    // message still goes; it is then of unknown origin.
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    if let Err(e) = Deliveries::new(&paths::config_root()).expect(
        &target.session_id,
        PromptAuthor::Agent,
        &message,
        now_ms,
    ) {
        eprintln!("raum session: could not record the delivery ({e}); sending anyway");
    }
    prompt_delivery::deliver(
        &tmux,
        &target.session_id,
        &message,
        &tag,
        channel,
        target.kind,
    )
    .map_err(CliError::failed)?;
    println!(
        "Delivered to the {} session {reference}. Its reply will not appear here — it arrives as \
         a new prompt in this session if the other agent answers with `raum session send`, or \
         read it later with `raum session show {reference} --last 5`.",
        kind_label(reference.kind),
    );
    Ok(())
}

fn parse_send_args(args: &[String]) -> Result<(SessionRef, String), CliError> {
    let mut it = args.iter();
    let reference = it
        .next()
        .ok_or_else(|| CliError::usage("send: missing <REF>"))?;
    let reference = SessionRef::parse(reference).map_err(CliError::usage)?;
    // Unquoted multi-word text arrives as several arguments; join them rather
    // than making every agent get the shell quoting exactly right. Everything
    // after <REF> is message text — including words that look like flags.
    let text = it.map(String::as_str).collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return Err(CliError::usage("send: missing <TEXT>"));
    }
    Ok((reference, text))
}

/// Find the live pane running `reference` and decide whether it may receive a
/// message right now. `live` is the set of tmux sessions that exist.
fn check_send_target<'a>(
    rows: &'a [TrackedSession],
    reference: &SessionRef,
    own_pane: Option<&str>,
    live: &HashSet<String>,
) -> Result<&'a TrackedSession, CliError> {
    if find_session(rows, reference).is_none() {
        return Err(CliError::failed(format!(
            "{reference} is not running in an open raum pane, so it cannot receive a message \
             (`raum session show` still works for reading it)"
        )));
    }
    // A conversation can be tracked by more than one row — e.g. a dead pane
    // kept for recovery next to the pane it was resumed into. Only a pane that
    // is actually alive can take a message.
    let target = matching_sessions(rows, reference)
        .filter(|r| live.contains(&r.session_id))
        .max_by_key(|r| r.created_at_unix_ms)
        .ok_or_else(|| CliError::failed("the pane running that session is no longer alive"))?;
    if own_pane == Some(target.session_id.as_str()) {
        return Err(CliError::failed(
            "that reference is this session — refusing to send a message to yourself",
        ));
    }
    // A harness in `Waiting` is showing a permission prompt or a question.
    // Pasted text followed by Enter would answer that prompt — possibly
    // approving a tool call — instead of becoming a message. This flag can lag
    // the pane by the store's write debounce; `deliver` re-checks the screen.
    if target.last_state == Some(AgentState::Waiting) {
        return Err(CliError::failed(format!(
            "{reference} is waiting for its user to answer a prompt; a message sent now could be \
             taken as that answer. Try again once it is working or idle"
        )));
    }
    Ok(target)
}

// ---- ref / list ------------------------------------------------------------

fn own_reference() -> Result<(), CliError> {
    let pane = std::env::var(raum_hooks::RAUM_SESSION_ENV)
        .ok()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CliError::failed("not inside a raum pane ($RAUM_SESSION is not set)".to_string())
        })?;
    let rows = tracked_sessions()?;
    let reference = rows
        .iter()
        .find(|r| r.session_id == pane)
        .and_then(reference_of)
        .ok_or_else(|| {
            CliError::failed(
                "raum has not seen this pane's harness session id yet (it is recorded on the \
                 first prompt)",
            )
        })?;
    println!("{}", reference_text(&reference));
    Ok(())
}

fn list(args: &[String]) -> Result<(), CliError> {
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            other => return Err(CliError::usage(format!("list: unexpected `{other}`"))),
        }
    }
    let rows = tracked_sessions()?;
    let own_pane = std::env::var(raum_hooks::RAUM_SESSION_ENV).ok();
    let entries: Vec<(SessionRef, &TrackedSession)> = rows
        .iter()
        .filter_map(|row| reference_of(row).map(|r| (r, row)))
        .collect();
    if json {
        let doc: Vec<_> = entries
            .iter()
            .map(|(reference, row)| {
                serde_json::json!({
                    "reference": reference.to_string(),
                    "harness": raum_core::session_ref::kind_slug(reference.kind),
                    "project": row.project_slug,
                    "worktree": row.worktree_id,
                    "state": row.last_state,
                    "last_prompt": row.last_prompt_text,
                    "current": own_pane.as_deref() == Some(row.session_id.as_str()),
                })
            })
            .collect();
        println!("{}", serde_json::Value::Array(doc));
        return Ok(());
    }
    if entries.is_empty() {
        println!("No sessions to reference. A session appears here after its first prompt.");
        return Ok(());
    }
    for (reference, row) in entries {
        let marker = if own_pane.as_deref() == Some(row.session_id.as_str()) {
            "  (this session)"
        } else {
            ""
        };
        println!("{reference}{marker}");
        let place = match (&row.project_slug, &row.worktree_id) {
            (Some(project), Some(worktree)) => format!("{project} · {worktree}"),
            (Some(project), None) => project.clone(),
            _ => "no project".to_string(),
        };
        let state = row
            .last_state
            .and_then(|s| serde_json::to_value(s).ok())
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "unknown".to_string());
        println!("    {place} · {state}");
        if let Some(prompt) = row.last_prompt_text.as_deref() {
            println!("    last prompt: {}", one_line(prompt, 100));
        }
    }
    Ok(())
}

// ---- shared ----------------------------------------------------------------

/// The rows of `state/sessions.toml`. Read-only on purpose: this process may
/// be a different raum build from the app that owns the file, so a row it
/// cannot parse is reported, never "repaired".
fn tracked_sessions() -> Result<Vec<TrackedSession>, CliError> {
    ConfigStore::default()
        .read_sessions_readonly()
        .map(|state| state.sessions)
        .map_err(|e| CliError::failed(format!("read raum session state: {e}")))
}

/// The reference for a tracked pane, if raum knows its harness session id.
fn reference_of(row: &TrackedSession) -> Option<SessionRef> {
    SessionRef::new(row.kind, row.harness_session_id.as_deref()?)
}

/// Every tracked pane recorded as running `reference`.
fn matching_sessions<'a, 'r>(
    rows: &'a [TrackedSession],
    reference: &'r SessionRef,
) -> impl Iterator<Item = &'a TrackedSession> + use<'a, 'r> {
    rows.iter().filter(move |r| {
        r.kind == reference.kind && r.harness_session_id.as_deref() == Some(&reference.id)
    })
}

/// The tracked pane recorded as running `reference`. When a conversation was
/// resumed into a second pane the newest row wins.
fn find_session<'a>(
    rows: &'a [TrackedSession],
    reference: &SessionRef,
) -> Option<&'a TrackedSession> {
    matching_sessions(rows, reference).max_by_key(|r| r.created_at_unix_ms)
}

fn one_line(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > max_chars {
        let mut cut: String = collapsed.chars().take(max_chars).collect();
        cut.push('…');
        cut
    } else {
        collapsed
    }
}

/// Run one future to completion. The CLI is synchronous end to end; only the
/// OpenCode paths (HTTP + a child process) are async.
fn block_on<T>(future: impl Future<Output = Result<T, String>>) -> Result<T, CliError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| CliError::failed(format!("start async runtime: {e}")))?
        .block_on(future)
        .map_err(CliError::failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    fn row(pane: &str, kind: AgentKind, harness_id: Option<&str>) -> TrackedSession {
        TrackedSession {
            session_id: pane.to_string(),
            project_slug: None,
            worktree_id: None,
            opencode_port: None,
            kind,
            created_at_unix_ms: 1,
            last_state: None,
            last_state_at_unix_ms: None,
            last_state_acked: false,
            last_prompt_text: None,
            last_prompt_at_unix_ms: None,
            last_prompt_author: None,
            harness_session_id: harness_id.map(str::to_string),
        }
    }

    fn codex_ref() -> SessionRef {
        SessionRef::new(AgentKind::Codex, "abc-123").unwrap()
    }

    #[test]
    fn show_defaults_to_a_bounded_tail() {
        let parsed = parse_show_args(&args(&["raum://codex/abc-123"])).unwrap();
        assert_eq!(parsed.reference, codex_ref());
        assert_eq!(parsed.window, Window::Last(DEFAULT_SHOW_LAST));
        assert!(!parsed.json);
    }

    #[test]
    fn show_parses_flags_in_any_order() {
        let parsed =
            parse_show_args(&args(&["--json", "--last", "3", "raum://codex/abc-123"])).unwrap();
        assert_eq!(parsed.window, Window::Last(3));
        assert!(parsed.json);
        let all = parse_show_args(&args(&["raum://codex/abc-123", "--all"])).unwrap();
        assert_eq!(all.window, Window::All);
    }

    #[test]
    fn show_rejects_bad_input() {
        for bad in [
            &["--last", "0", "raum://codex/abc-123"][..],
            &["--last", "raum://codex/abc-123"],
            &["--bogus", "raum://codex/abc-123"],
            &["not-a-ref"],
            &[],
        ] {
            assert_eq!(parse_show_args(&args(bad)).unwrap_err().code, 2, "{bad:?}");
        }
    }

    #[test]
    fn send_joins_unquoted_words() {
        let (reference, text) =
            parse_send_args(&args(&["raum://codex/abc-123", "are", "tests", "green?"])).unwrap();
        assert_eq!(reference, codex_ref());
        assert_eq!(text, "are tests green?");
        assert_eq!(
            parse_send_args(&args(&["raum://codex/abc-123"]))
                .unwrap_err()
                .code,
            2
        );
    }

    #[test]
    fn find_session_matches_kind_and_id_and_prefers_the_newest_pane() {
        let mut older = row("pane-old", AgentKind::Codex, Some("abc-123"));
        older.created_at_unix_ms = 10;
        let mut newer = row("pane-new", AgentKind::Codex, Some("abc-123"));
        newer.created_at_unix_ms = 20;
        let rows = vec![
            row("pane-claude", AgentKind::ClaudeCode, Some("abc-123")),
            older,
            newer,
            row("pane-none", AgentKind::Codex, None),
        ];
        assert_eq!(
            find_session(&rows, &codex_ref()).unwrap().session_id,
            "pane-new"
        );
        let other = SessionRef::new(AgentKind::OpenCode, "abc-123").unwrap();
        assert!(find_session(&rows, &other).is_none());
    }

    fn live(panes: &[&str]) -> HashSet<String> {
        panes.iter().map(|p| (*p).to_string()).collect()
    }

    #[test]
    fn send_target_must_be_tracked() {
        let rows = vec![row("pane-a", AgentKind::Codex, Some("other"))];
        let err = check_send_target(&rows, &codex_ref(), None, &live(&["pane-a"])).unwrap_err();
        assert_eq!(err.code, 1);
        assert!(err.message.contains("not running in an open raum pane"));
    }

    #[test]
    fn send_refuses_the_callers_own_pane() {
        let rows = vec![row("pane-a", AgentKind::Codex, Some("abc-123"))];
        let alive = live(&["pane-a"]);
        let err = check_send_target(&rows, &codex_ref(), Some("pane-a"), &alive).unwrap_err();
        assert!(err.message.contains("yourself"));
        assert!(check_send_target(&rows, &codex_ref(), Some("pane-b"), &alive).is_ok());
    }

    #[test]
    fn send_refuses_a_pane_waiting_on_a_prompt() {
        // Enter after the paste would answer the permission prompt.
        let mut waiting = row("pane-a", AgentKind::Codex, Some("abc-123"));
        waiting.last_state = Some(AgentState::Waiting);
        let alive = live(&["pane-a"]);
        let err = check_send_target(&[waiting.clone()], &codex_ref(), None, &alive).unwrap_err();
        assert!(err.message.contains("waiting"));

        for state in [
            AgentState::Idle,
            AgentState::Working,
            AgentState::Completed,
            AgentState::Errored,
        ] {
            waiting.last_state = Some(state);
            assert!(check_send_target(&[waiting.clone()], &codex_ref(), None, &alive).is_ok());
        }
    }

    #[test]
    fn send_targets_the_live_pane_even_when_a_newer_row_is_dead() {
        // The conversation was resumed into pane-new, whose tmux session then
        // died (row kept for recovery); pane-old still runs it.
        let mut old = row("pane-old", AgentKind::Codex, Some("abc-123"));
        old.created_at_unix_ms = 10;
        let mut new = row("pane-new", AgentKind::Codex, Some("abc-123"));
        new.created_at_unix_ms = 20;
        let rows = vec![old, new];

        let target = check_send_target(&rows, &codex_ref(), None, &live(&["pane-old"])).unwrap();
        assert_eq!(target.session_id, "pane-old");

        let err = check_send_target(&rows, &codex_ref(), None, &live(&[])).unwrap_err();
        assert!(err.message.contains("no longer alive"), "{}", err.message);
    }

    #[test]
    fn send_treats_flag_like_words_as_message_text() {
        let (_, text) = parse_send_args(&args(&[
            "raum://codex/abc-123",
            "what",
            "does",
            "-h",
            "do",
            "--help",
        ]))
        .unwrap();
        assert_eq!(text, "what does -h do --help");
    }

    #[test]
    fn reference_of_skips_shells_and_unknown_ids() {
        assert!(reference_of(&row("p", AgentKind::Shell, Some("abc"))).is_none());
        assert!(reference_of(&row("p", AgentKind::Codex, None)).is_none());
        assert_eq!(
            reference_of(&row("p", AgentKind::Codex, Some("abc-123"))),
            Some(codex_ref())
        );
    }

    #[test]
    fn one_line_collapses_and_truncates() {
        assert_eq!(one_line("a\n  b\tc", 10), "a b c");
        assert_eq!(one_line("abcdef", 3), "abc…");
    }
}
