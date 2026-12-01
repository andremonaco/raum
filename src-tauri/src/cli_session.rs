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
use std::time::Duration;

use raum_core::agent::{AgentKind, AgentState};
use raum_core::config::TrackedSession;
use raum_core::review::{
    append_opencode_prompt, read_conversation_from_disk, read_opencode_conversation,
    submit_opencode_tui_prompt,
};
use raum_core::session_ref::{
    SessionRef, Window, compose_message, kind_label, reference_text, render_markdown,
};
use raum_core::store::ConfigStore;
use raum_tmux::TmuxManager;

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

/// How long to wait for a pasted message to show up in the target's prompt
/// box before giving up (and *not* pressing Enter).
const PASTE_CONFIRM_TIMEOUT: Duration = Duration::from_millis(2500);

/// Interval between screen captures while waiting for that confirmation.
const PASTE_CONFIRM_POLL: Duration = Duration::from_millis(100);

/// Pause between seeing the paste on screen and pressing Enter. Harness TUIs
/// process a bracketed paste asynchronously; an Enter that arrives while the
/// paste is still being ingested is folded into it as a newline instead of
/// submitting.
const PASTE_SETTLE: Duration = Duration::from_millis(250);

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
    let tag = delivery_tag();
    let message = compose_message(sender.as_ref(), &tag, &text);
    let channel = match (target.kind, target.opencode_port) {
        (AgentKind::OpenCode, Some(port)) => Channel::OpenCodeHttp(port),
        _ => Channel::TmuxPaste,
    };

    deliver(&tmux, &target.session_id, &message, &tag, channel)?;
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

/// A short token unique to one delivery, e.g. `raum-msg-3fa91c`.
fn delivery_tag() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    format!(
        "raum-msg-{:06x}",
        (nanos ^ std::process::id().rotate_left(12)) & 0x00ff_ffff
    )
}

/// How a message is put into, and submitted from, the target's prompt box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Channel {
    /// Bracketed paste through tmux, then the Enter key.
    TmuxPaste,
    /// OpenCode's own TUI endpoints on the pane's pinned port.
    OpenCodeHttp(u16),
}

/// Put `message` into the pane's prompt box and submit it — but only when the
/// pane's visible screen shows that doing so is safe.
///
/// Submitting is the dangerous half, and `sessions.toml` cannot vouch for it:
/// the recorded state lags the pane, and it knows nothing of the other modals
/// a TUI may show (an update offer, a trust dialog, a picker), where Enter
/// *confirms the highlighted choice*. Nor does it know whether the user has a
/// half-typed draft in the box, which a submit would send along. So the screen
/// decides, in three steps:
///
/// 1. Before inserting: refuse if the screen looks like a dialog.
/// 2. After inserting: wait until the message is seen on screen. A modal
///    ignores inserted text, so its appearance is the positive signal that a
///    prompt box has focus.
/// 3. Refuse if anything else shares the prompt box with the message, and take
///    the message back out so the user's draft is as they left it.
fn deliver(
    tmux: &TmuxManager,
    pane: &str,
    message: &str,
    tag: &str,
    channel: Channel,
) -> Result<(), CliError> {
    let before = visible_screen(tmux, pane)?;
    if screen_shows_dialog(&before) {
        return Err(CliError::failed(
            "the session is showing a dialog or menu that is waiting for an answer. Nothing was \
             sent; try again once it is back at its prompt",
        ));
    }

    match channel {
        Channel::TmuxPaste => {
            let buffer = format!("raum-session-send-{}", std::process::id());
            tmux.paste_into_pane(pane, &buffer, message.as_bytes(), true)
                .map_err(|e| CliError::failed(format!("tmux paste failed: {e}")))?;
        }
        Channel::OpenCodeHttp(port) => {
            block_on(append_opencode_prompt("http://127.0.0.1", port, message))?;
        }
    }

    let deadline = std::time::Instant::now() + PASTE_CONFIRM_TIMEOUT;
    loop {
        std::thread::sleep(PASTE_CONFIRM_POLL);
        let screen = visible_screen(tmux, pane)?;
        match inspect_insert(&before, &screen, tag) {
            Insert::Alone => break,
            Insert::NextToOtherText { removable } => {
                let removed = removable && retract(tmux, pane, message, tag);
                return Err(CliError::failed(if removed {
                    "the session's prompt box already holds text its user has not sent. The \
                     message was not delivered and that draft is untouched; try again later"
                } else {
                    "the session's prompt box already holds text its user has not sent. The \
                     message was not submitted, but it could not be taken back out and now sits \
                     unsent next to that draft — tell the user"
                }));
            }
            Insert::NotSeen if std::time::Instant::now() >= deadline => {
                // A partly visible message (too tall for the screen) cannot be
                // vouched for either; take it back rather than leave it.
                if screen.contains(tag) {
                    retract(tmux, pane, message, tag);
                    return Err(CliError::failed(
                        "the message did not fit on the session's screen, so its delivery could \
                         not be verified. Nothing was submitted; send a shorter message",
                    ));
                }
                return Err(CliError::failed(
                    "the session did not take the message into its prompt box — it is probably \
                     showing a dialog or menu. Nothing was submitted; try again later",
                ));
            }
            Insert::NotSeen => {}
        }
    }

    std::thread::sleep(PASTE_SETTLE);
    match channel {
        Channel::TmuxPaste => tmux
            .send_command(pane, "")
            .map_err(|e| CliError::failed(format!("tmux send-keys failed: {e}"))),
        Channel::OpenCodeHttp(port) => {
            block_on(submit_opencode_tui_prompt("http://127.0.0.1", port))
        }
    }
}

/// What the pane shows right now (no scrollback), as plain text.
fn visible_screen(tmux: &TmuxManager, pane: &str) -> Result<String, CliError> {
    tmux.capture_visible_text(pane)
        .map_err(|e| CliError::failed(format!("tmux capture failed: {e}")))
}

/// Delete a just-inserted message again by backspacing over it. The cursor
/// sits right after the insert, so `message`'s length in characters removes
/// exactly it, whether the user's draft is before or after. Returns whether
/// the message is verifiably gone.
fn retract(tmux: &TmuxManager, pane: &str, message: &str, tag: &str) -> bool {
    if tmux.send_backspaces(pane, message.chars().count()).is_err() {
        return false;
    }
    std::thread::sleep(PASTE_SETTLE);
    visible_screen(tmux, pane).is_ok_and(|screen| !screen.contains(tag))
}

/// Lines from the bottom of the screen searched for a dialog. Harness dialogs
/// are drawn at the bottom; looking only there keeps a numbered list in the
/// conversation above from reading as one.
const DIALOG_SCAN_LINES: usize = 16;

/// Whether the visible screen looks like a modal that is waiting for a choice.
///
/// Two shapes cover the dialogs Claude Code, Codex and OpenCode draw: a
/// numbered option with the selection glyph on it (`❯ 1. Yes`,
/// `› 1. Update now`), and the key-hint footer of a confirm dialog.
fn screen_shows_dialog(screen: &str) -> bool {
    const HINTS: &[&str] = &[
        "enter to confirm",
        "enter confirm",
        "enter to continue",
        "enter continue",
        "enter to select",
        "esc to cancel",
        "esc skip",
    ];
    let lines: Vec<&str> = screen.lines().collect();
    lines
        .iter()
        .skip(lines.len().saturating_sub(DIALOG_SCAN_LINES))
        .any(|line| {
            let lower = line.to_lowercase();
            if HINTS.iter().any(|hint| lower.contains(hint)) {
                return true;
            }
            // "<glyph> <digit>." — the highlighted entry of a numbered menu.
            let mut rest = line.trim_start().chars();
            if !matches!(rest.next(), Some('❯' | '›' | '>' | '▶' | '→')) {
                return false;
            }
            let rest = rest.as_str().trim_start();
            let digits = rest.chars().take_while(char::is_ascii_digit).count();
            digits > 0 && rest[digits..].starts_with('.')
        })
}

/// What the screen says about a just-inserted message.
#[derive(Debug, PartialEq, Eq)]
enum Insert {
    /// Not (fully) visible yet.
    NotSeen,
    /// Visible, with nothing else in the prompt box.
    Alone,
    /// Visible, but sharing the prompt box with text that was already there.
    /// `removable` is false when the harness collapsed the insert into a
    /// placeholder, whose length in keystrokes is unknown.
    NextToOtherText { removable: bool },
}

/// Decide from the visible screen whether the message landed in a prompt box,
/// and whether it is alone there.
///
/// Inline, the message is bracketed by `[<tag> …` and `[/<tag>]`; anything
/// with letters or digits before the first or after the second, on their
/// lines, is the user's draft. A long message may instead be collapsed into a
/// placeholder — `[Pasted text #1 +12 lines]` (Claude Code),
/// `[Pasted Content 2048 chars]` (Codex) — which is judged the same way.
fn inspect_insert(before: &str, after: &str, tag: &str) -> Insert {
    fn has_word_chars(text: &str) -> bool {
        text.chars().any(char::is_alphanumeric)
    }
    fn placeholders(screen: &str) -> usize {
        screen.to_ascii_lowercase().matches("[pasted ").count()
    }

    let open = format!("[{tag} ");
    let close = format!("[/{tag}]");
    let open_line = after.lines().find(|line| line.contains(&open));
    let close_line = after.lines().rev().find(|line| line.contains(&close));
    if let (Some(open_line), Some(close_line)) = (open_line, close_line) {
        let lead = open_line.split(&open).next().unwrap_or_default();
        let trail = close_line.rsplit(&close).next().unwrap_or_default();
        return if has_word_chars(lead) || has_word_chars(trail) {
            Insert::NextToOtherText { removable: true }
        } else {
            Insert::Alone
        };
    }

    if placeholders(after) > placeholders(before) {
        let Some(line) = after
            .lines()
            .rev()
            .find(|line| line.to_ascii_lowercase().contains("[pasted "))
        else {
            return Insert::NotSeen;
        };
        let at = line.to_ascii_lowercase().rfind("[pasted ").unwrap_or(0);
        let lead = &line[..at];
        let trail = line[at..].split_once(']').map_or("", |(_, rest)| rest);
        return if has_word_chars(lead) || has_word_chars(trail) {
            Insert::NextToOtherText { removable: false }
        } else {
            Insert::Alone
        };
    }
    Insert::NotSeen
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

    const TAG: &str = "raum-msg-3fa91c";

    fn inserted(prefix: &str, suffix: &str) -> String {
        format!(
            "earlier output\n{prefix}[{TAG} Message from another agent session…]\nare tests green?\n[/{TAG}]{suffix}\n"
        )
    }

    #[test]
    fn an_insert_alone_in_the_prompt_box_is_accepted() {
        // Prompt glyphs and box drawing are not a draft.
        assert_eq!(
            inspect_insert("❯ ", &inserted("❯ ", ""), TAG),
            Insert::Alone
        );
        assert_eq!(
            inspect_insert("", &inserted("│ › ", " │"), TAG),
            Insert::Alone
        );
        assert_eq!(inspect_insert("", &inserted("", ""), TAG), Insert::Alone);
    }

    #[test]
    fn an_insert_next_to_a_draft_is_refused() {
        // The user had typed "rm the old migration and" and not sent it.
        assert_eq!(
            inspect_insert("", &inserted("❯ rm the old migration and", ""), TAG),
            Insert::NextToOtherText { removable: true }
        );
        // Cursor was at the start of the draft: it now follows the message.
        assert_eq!(
            inspect_insert("", &inserted("❯ ", "rm the old migration and"), TAG),
            Insert::NextToOtherText { removable: true }
        );
    }

    #[test]
    fn an_insert_is_not_seen_until_both_ends_are_on_screen() {
        let menu = "Update available\n› 1. Update now\n  2. Skip";
        // A modal ignores the paste: the screen does not change.
        assert_eq!(inspect_insert(menu, menu, TAG), Insert::NotSeen);
        // Only the head rendered so far (or the tail scrolled out of view).
        let head_only = format!("❯ [{TAG} Message from another agent session…]\nare tests");
        assert_eq!(inspect_insert("❯ ", &head_only, TAG), Insert::NotSeen);
        // An earlier delivery's tag is not this one.
        let earlier = "❯ [raum-msg-000001 Message…]\nhi\n[/raum-msg-000001]";
        assert_eq!(inspect_insert(earlier, earlier, TAG), Insert::NotSeen);
    }

    #[test]
    fn a_collapsed_paste_is_judged_by_its_placeholder() {
        assert_eq!(
            inspect_insert("❯ ", "❯ [Pasted text #1 +12 lines]", TAG),
            Insert::Alone
        );
        assert_eq!(
            inspect_insert("› ", "› [Pasted Content 2048 chars]", TAG),
            Insert::Alone
        );
        // Placeholder sharing the box with a draft: refused, and not something
        // a known number of backspaces removes.
        assert_eq!(
            inspect_insert("❯ fix the", "❯ fix the [Pasted text #1 +12 lines]", TAG),
            Insert::NextToOtherText { removable: false }
        );
        // A placeholder that was already on screen is not evidence of this
        // paste.
        let stale = "[Pasted text #1 +3 lines]\n› 1. Yes\n  2. No";
        assert_eq!(inspect_insert(stale, stale, TAG), Insert::NotSeen);
    }

    #[test]
    fn dialogs_are_recognised_at_the_bottom_of_the_screen() {
        for dialog in [
            // Codex update offer (the one that bit during development).
            "  Update available · 0.166.0 → 0.172.0\n› 1. Update now (runs `npm install`)\n  2. Skip\n  enter continue · esc skip",
            // Codex hook trust.
            "  Hooks need review\n› 1. Review hooks\n  2. Trust all and continue",
            // Claude Code permission prompt.
            " Do you want to proceed?\n ❯ 1. Yes\n   2. No, and tell Claude what to do differently",
            " Bash command\n   rm -rf build\n Esc to cancel · Tab to amend",
        ] {
            assert!(screen_shows_dialog(dialog), "missed: {dialog}");
        }
    }

    #[test]
    fn ordinary_screens_are_not_dialogs() {
        for screen in [
            "⏺ pong\n────────\n❯ \n────────\n  ⏵⏵ auto mode on (shift+tab to cycle)",
            "› Ask Codex to do anything\n  ⏎ send   ⌃J newline",
            "✻ Working… (esc to interrupt)\n❯ ",
            // A numbered list in the reply, without a selection glyph on it.
            "Steps:\n  1. Build\n  2. Test\n❯ ",
            "",
        ] {
            assert!(!screen_shows_dialog(screen), "false positive: {screen}");
        }
        // A menu far up the screen is conversation history, not a live dialog.
        let scrolled = format!(
            "❯ 1. Yes\n{}❯ ",
            "output line\n".repeat(DIALOG_SCAN_LINES + 2)
        );
        assert!(!screen_shows_dialog(&scrolled));
    }

    #[test]
    fn delivery_tags_have_a_fixed_recognisable_shape() {
        let tag = delivery_tag();
        assert!(tag.starts_with("raum-msg-"), "{tag}");
        assert_eq!(tag.len(), "raum-msg-".len() + 6);
        assert!(
            tag["raum-msg-".len()..]
                .chars()
                .all(|c| c.is_ascii_hexdigit())
        );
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
