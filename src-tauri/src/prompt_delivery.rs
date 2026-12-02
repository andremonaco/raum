//! Typing into a live harness's prompt box without answering a dialog by
//! accident.
//!
//! Shared by `raum session send` (a message from another agent) and the
//! app's "run suggested commands" card (a `! <command>` for the harness's own
//! shell escape, and a command's output sent back to the agent).
//!
//! Submitting is the dangerous half, and `sessions.toml` cannot vouch for it:
//! the recorded state lags the pane, and it knows nothing of the other modals
//! a TUI may show (an update offer, a trust dialog, a picker), where Enter
//! *confirms the highlighted choice*. Nor does it know whether the user has a
//! half-typed draft in the box, which a submit would send along. So the screen
//! decides, in three steps:
//!
//! 1. Before inserting: refuse if the screen looks like a dialog.
//! 2. After inserting: wait until the text is seen on screen, recognised by a
//!    tag unique to this delivery. A modal ignores inserted text, so its
//!    appearance is the positive signal that a prompt box has focus.
//! 3. Refuse if anything else shares the prompt box with the text, and take
//!    the text back out so the user's draft is as they left it.
//!
//! Everything here blocks (tmux calls and sleeps): the app calls it from
//! `spawn_blocking`.

use std::time::Duration;

use raum_core::AgentKind;
use raum_core::review::{append_opencode_prompt, submit_opencode_tui_prompt};
use raum_tmux::{PanePrompt, TmuxManager};

/// How long to wait for inserted text to show on screen.
const PASTE_CONFIRM_TIMEOUT: Duration = Duration::from_millis(2500);

/// How often the screen is read while waiting for it.
const PASTE_CONFIRM_POLL: Duration = Duration::from_millis(100);

/// Pause between seeing the text and pressing Enter. Codex treats an Enter
/// that follows input within 120 ms as part of a paste burst (a newline), and
/// every harness needs a moment to settle a bracketed paste.
const PASTE_SETTLE: Duration = Duration::from_millis(250);

/// Lines from the bottom of the screen searched for a dialog. Harness dialogs
/// are drawn at the bottom; looking only there keeps a numbered list in the
/// conversation above from reading as one.
pub(crate) const DIALOG_SCAN_LINES: usize = 16;

/// A short token unique to one delivery, e.g. `raum-msg-3fa91c`.
pub(crate) fn delivery_tag() -> String {
    tag_with("raum-msg")
}

fn tag_with(prefix: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    format!(
        "{prefix}-{:06x}",
        (nanos ^ std::process::id().rotate_left(12)) & 0x00ff_ffff
    )
}

/// How a message is put into, and submitted from, the target's prompt box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Channel {
    /// Bracketed paste through tmux, then the Enter key.
    TmuxPaste,
    /// OpenCode's own TUI endpoints on the pane's pinned port.
    OpenCodeHttp(u16),
}

/// Put `message` into the pane's prompt box and submit it — but only when the
/// pane's visible screen shows that doing so is safe (see the module docs).
/// `message` must contain the `[<tag> …` … `[/<tag>]` markers
/// (`raum_core::session_ref::compose_message` writes them).
pub(crate) fn deliver(
    tmux: &TmuxManager,
    pane: &str,
    message: &str,
    tag: &str,
    channel: Channel,
) -> Result<(), String> {
    let before = visible_screen(tmux, pane)?;
    if screen_shows_dialog(&before) {
        return Err(
            "the session is showing a dialog or menu that is waiting for an answer. Nothing was \
             sent; try again once it is back at its prompt"
                .to_string(),
        );
    }

    paste_prompt(tmux, pane, message, channel)?;

    let deadline = std::time::Instant::now() + PASTE_CONFIRM_TIMEOUT;
    loop {
        std::thread::sleep(PASTE_CONFIRM_POLL);
        let screen = visible_screen(tmux, pane)?;
        match inspect_insert(&before, &screen, tag) {
            Insert::Alone => break,
            Insert::NextToOtherText { removable } => {
                let removed = removable && retract(tmux, pane, message.chars().count(), tag);
                return Err(if removed {
                    "the session's prompt box already holds text its user has not sent. The \
                     message was not delivered and that draft is untouched; try again later"
                } else {
                    "the session's prompt box already holds text its user has not sent. The \
                     message was not submitted, but it could not be taken back out and now sits \
                     unsent next to that draft — tell the user"
                }
                .to_string());
            }
            Insert::NotSeen if std::time::Instant::now() >= deadline => {
                // A partly visible message (too tall for the screen) cannot be
                // vouched for either; take it back rather than leave it.
                if screen.contains(tag) {
                    retract(tmux, pane, message.chars().count(), tag);
                    return Err(
                        "the message did not fit on the session's screen, so its delivery could \
                         not be verified. Nothing was submitted; send a shorter message"
                            .to_string(),
                    );
                }
                return Err(
                    "the session did not take the message into its prompt box — it is probably \
                     showing a dialog or menu. Nothing was submitted; try again later"
                        .to_string(),
                );
            }
            Insert::NotSeen => {}
        }
    }

    std::thread::sleep(PASTE_SETTLE);
    submit_prompt(tmux, pane, channel)
}

fn paste_prompt(
    tmux: &TmuxManager,
    pane: &str,
    text: &str,
    channel: Channel,
) -> Result<(), String> {
    match channel {
        Channel::TmuxPaste => {
            let buffer = format!("raum-prompt-{}", uuid::Uuid::new_v4());
            tmux.paste_into_pane(pane, &buffer, text.as_bytes(), true)
                .map_err(|e| format!("tmux paste failed: {e}"))
        }
        Channel::OpenCodeHttp(port) => {
            block_on(append_opencode_prompt("http://127.0.0.1", port, text))
        }
    }
}

fn submit_prompt(tmux: &TmuxManager, pane: &str, channel: Channel) -> Result<(), String> {
    match channel {
        Channel::TmuxPaste => tmux
            .send_key(pane, "Enter")
            .map_err(|e| format!("tmux send-keys failed: {e}")),
        Channel::OpenCodeHttp(port) => {
            block_on(submit_opencode_tui_prompt("http://127.0.0.1", port))
        }
    }
}

const PROMPT_UNAVAILABLE: &str = "the agent's composer could not be verified empty; clear any draft or close the dialog and try again";

fn snapshot(tmux: &TmuxManager, pane: &str) -> Result<PanePrompt, String> {
    tmux.capture_prompt(pane)
        .map_err(|e| format!("tmux prompt capture failed: {e}"))
}

fn composer_available(screen: &PanePrompt) -> bool {
    if screen.dead || !screen.bracketed_paste || screen_shows_dialog(&screen.screen) {
        return false;
    }
    !screen.screen.lines().skip(screen.y + 1).any(|row| {
        let row = row.to_ascii_lowercase();
        row.contains("esc interrupt") || row.contains("esc to interrupt")
    })
}

fn prompt_body(kind: AgentKind, screen: &PanePrompt, shell: bool) -> Option<(&str, usize)> {
    if !composer_available(screen) {
        return None;
    }
    let rows: Vec<_> = screen.screen.lines().collect();
    let line = rows.get(screen.y)?.trim_end();
    let after = rows.get(screen.y + 1).copied().unwrap_or_default();
    match kind {
        AgentKind::ClaudeCode => {
            let rule = |line: &str| {
                let line = line.trim();
                line.chars().count() >= 8 && line.chars().all(|c| c == '─')
            };
            let before = rows.get(screen.y.checked_sub(1)?)?;
            if !rule(before) || !rule(after) || rows.len().saturating_sub(screen.y) > 8 {
                return None;
            }
            let prefix = if shell { '!' } else { '❯' };
            Some((
                line.strip_prefix(prefix)?
                    .trim_start_matches([' ', '\u{a0}']),
                2,
            ))
        }
        AgentKind::Codex => {
            // Codex can put its inline composer near the top of a mostly
            // empty pane. Measure against its last drawn row.
            let last = rows.iter().rposition(|row| !row.trim().is_empty())?;
            if last.saturating_sub(screen.y) > 4 || !after.trim().is_empty() {
                return None;
            }
            if shell && let Some(body) = line.strip_prefix('!') {
                let footer = &rows[screen.y + 1..];
                return footer
                    .iter()
                    .any(|row| row.contains("Shell mode"))
                    .then_some((body.trim_start(), 2));
            }
            let body = line.strip_prefix('›')?.trim_start();
            if shell {
                Some((body.strip_prefix('!')?, 3))
            } else {
                (!body.starts_with('!')).then_some((body, 2))
            }
        }
        AgentKind::OpenCode => opencode_prompt(&rows, screen.y, shell),
        AgentKind::Shell => None,
    }
}

fn opencode_prompt<'a>(rows: &[&'a str], y: usize, shell: bool) -> Option<(&'a str, usize)> {
    let line = rows.get(y)?.trim_end();
    let indent = line.len() - line.trim_start_matches(' ').len();
    let border = |line: &'a str| line.get(indent..)?.strip_prefix('┃');
    let body = border(line)?.trim_start();
    let before = border(rows.get(y.checked_sub(1)?)?)?;
    let after = border(rows.get(y + 1)?)?;
    let mode = border(rows.get(y + 2)?)?.trim();
    let bottom = rows.get(y + 3)?.get(indent..)?;
    if !before.trim().is_empty() || !after.trim().is_empty() || !bottom.starts_with('╹') {
        return None;
    }
    let hint = rows.get(y + 4)?.trim();
    let shell_hint = hint.ends_with("esc exit shell mode");
    if shell == (mode == "Shell") && shell == shell_hint {
        Some((body, indent + 3))
    } else {
        None
    }
}

fn empty_prompt(kind: AgentKind, screen: &PanePrompt, shell: bool) -> bool {
    let Some((body, start)) = prompt_body(kind, screen, shell) else {
        return false;
    };
    if screen.x != start {
        return false;
    }
    body.is_empty()
        || match kind {
            AgentKind::ClaudeCode => body.starts_with("Try \"") && body.ends_with('"'),
            AgentKind::Codex => !shell && body == "Ask Codex to do anything",
            AgentKind::OpenCode if shell => body.starts_with("Run a command..."),
            AgentKind::OpenCode => body.starts_with("Ask anything..."),
            AgentKind::Shell => false,
        }
}

/// A placeholder can look exactly like a draft with the caret at Home.
/// Moving to End must have no effect on a genuinely empty composer.
fn confirm_empty(
    tmux: &TmuxManager,
    pane: &str,
    kind: AgentKind,
    shell: bool,
) -> Result<(), String> {
    let before = snapshot(tmux, pane)?;
    if !empty_prompt(kind, &before, shell) {
        return Err(PROMPT_UNAVAILABLE.into());
    }
    tmux.send_key(pane, "End")
        .map_err(|e| format!("tmux End key failed: {e}"))?;
    std::thread::sleep(PASTE_CONFIRM_POLL);
    let after = snapshot(tmux, pane)?;
    if after.x == before.x && empty_prompt(kind, &after, shell) {
        return Ok(());
    }
    if prompt_body(kind, &after, shell) == prompt_body(kind, &before, shell) {
        let _ = tmux.send_key(pane, "Home");
    }
    Err(PROMPT_UNAVAILABLE.into())
}

fn exact_shell_command(kind: AgentKind, screen: &PanePrompt, command: &str) -> bool {
    prompt_body(kind, screen, true)
        .is_some_and(|(body, start)| body == command && screen.x == start + command.len())
}

fn wait_for_prompt(
    tmux: &TmuxManager,
    pane: &str,
    matches: impl Fn(&PanePrompt) -> bool,
) -> Result<bool, String> {
    let deadline = std::time::Instant::now() + PASTE_CONFIRM_TIMEOUT;
    loop {
        let screen = snapshot(tmux, pane)?;
        if screen.dead {
            return Ok(false);
        }
        if matches(&screen) {
            return Ok(true);
        }
        if std::time::Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(PASTE_CONFIRM_POLL);
    }
}

/// Switch to a visibly empty shell composer, paste the short, unique script
/// invocation, and press Enter only while that exact invocation is displayed.
pub(crate) fn deliver_shell_escape(
    tmux: &TmuxManager,
    pane: &str,
    kind: AgentKind,
    command: &str,
    ready: impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    let screen = snapshot(tmux, pane)?;
    if command.len() + 5 >= screen.width {
        return Err("widen the agent pane to run this command, or run it in a shell".into());
    }
    confirm_empty(tmux, pane, kind, false)?;
    ready()?;
    tmux.send_literal(pane, "!")
        .map_err(|e| format!("tmux send-keys failed: {e}"))?;
    if !wait_for_prompt(tmux, pane, |screen| empty_prompt(kind, screen, true))? {
        return Err("the harness did not show an empty shell composer; use Run in shell".into());
    }
    confirm_empty(tmux, pane, kind, true)?;
    paste_prompt(tmux, pane, command, Channel::TmuxPaste)?;
    std::thread::sleep(PASTE_SETTLE);
    if kind == AgentKind::Codex {
        // End closes Codex's paste window before Enter, without changing
        // the invocation. The following capture verifies the caret and text.
        tmux.send_key(pane, "End")
            .map_err(|e| format!("tmux End key failed: {e}"))?;
        std::thread::sleep(PASTE_CONFIRM_POLL);
    }
    if !wait_for_prompt(tmux, pane, |screen| {
        exact_shell_command(kind, screen, command)
    })? {
        return Err("the command could not be verified in the harness's shell composer; check the prompt before retrying".into());
    }
    if let Err(error) = ready() {
        let _ = tmux.send_backspaces(pane, command.len());
        return Err(error);
    }
    submit_prompt(tmux, pane, Channel::TmuxPaste)?;
    std::thread::sleep(PASTE_SETTLE);
    if wait_for_prompt(tmux, pane, |screen| {
        !retains_invocation(kind, screen, command)
    })? {
        return Ok(());
    }
    Err("the harness kept the command in its composer after Enter; check the prompt before retrying".into())
}

fn retains_invocation(kind: AgentKind, screen: &PanePrompt, command: &str) -> bool {
    if kind != AgentKind::Codex {
        return exact_shell_command(kind, screen, command);
    }
    let at_cursor = screen.screen.lines().nth(screen.y).unwrap_or_default();
    if at_cursor.contains(command) {
        return true;
    }
    // A paste that absorbs Enter may move the caret down a row without
    // submitting. Codex still shows its Shell mode footer in that state.
    let shell_mode = screen
        .screen
        .lines()
        .skip(screen.y)
        .any(|line| line.contains("Shell mode"));
    shell_mode
        && screen
            .screen
            .lines()
            .take(screen.y)
            .any(|line| line.contains(command))
}

fn output_at_cursor(kind: AgentKind, screen: &PanePrompt, tag: &str) -> bool {
    if !composer_available(screen) {
        return false;
    }
    let Some(line) = screen.screen.lines().nth(screen.y) else {
        return false;
    };
    let close = format!("[/{tag}]");
    if line.trim_end().ends_with(&close) && screen.x >= close.len() {
        let open = format!("[{tag} ");
        return match kind {
            AgentKind::OpenCode => screen.screen.lines().skip(screen.y + 1).any(|row| {
                let footer = row.trim();
                footer.contains("ctrl+p commands") || footer.contains("tab agents")
            }),
            AgentKind::ClaudeCode | AgentKind::Codex => {
                let glyph = if kind == AgentKind::ClaudeCode {
                    '❯'
                } else {
                    '›'
                };
                screen.screen.lines().take(screen.y + 1).any(|row| {
                    row.strip_prefix(glyph)
                        .is_some_and(|body| body.trim_start().starts_with(&open))
                })
            }
            AgentKind::Shell => false,
        };
    }
    let Some((body, start)) = prompt_body(kind, screen, false) else {
        return false;
    };
    let placeholder = body.starts_with("[Pasted text #") || body.starts_with("[Pasted Content ");
    placeholder && body.ends_with(']') && screen.x == body.len() + start
}

/// Forward a shell transcript only into a verified empty agent composer.
pub(crate) fn deliver_to_agent(
    tmux: &TmuxManager,
    pane: &str,
    message: &str,
    tag: &str,
    channel: Channel,
    kind: AgentKind,
    ready: impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    confirm_empty(tmux, pane, kind, false)?;
    ready()?;
    paste_prompt(tmux, pane, message, channel)?;
    std::thread::sleep(PASTE_SETTLE);
    if !wait_for_prompt(tmux, pane, |screen| output_at_cursor(kind, screen, tag))? {
        return Err(
            "the output could not be verified in the composer; check the prompt before retrying"
                .into(),
        );
    }
    ready()?;
    submit_prompt(tmux, pane, channel)?;
    if wait_for_prompt(tmux, pane, |screen| !output_at_cursor(kind, screen, tag))? {
        return Ok(());
    }
    Err("the harness kept the output in its composer after submission; check the prompt before retrying".into())
}

/// What the pane shows right now (no scrollback), as plain text.
fn visible_screen(tmux: &TmuxManager, pane: &str) -> Result<String, String> {
    tmux.capture_visible_text(pane)
        .map_err(|e| format!("tmux capture failed: {e}"))
}

/// Delete just-typed text again by backspacing over it. The cursor sits right
/// after the insert, so `count` characters remove exactly it, whether the
/// user's draft is before or after. Returns whether `tag` is verifiably gone.
fn retract(tmux: &TmuxManager, pane: &str, count: usize, tag: &str) -> bool {
    if tmux.send_backspaces(pane, count).is_err() {
        return false;
    }
    std::thread::sleep(PASTE_SETTLE);
    visible_screen(tmux, pane).is_ok_and(|screen| !screen.contains(tag))
}

/// Run one future to completion from blocking code. Inside the app this is a
/// `spawn_blocking` thread, where the app's own runtime drives it; the CLI has
/// no runtime and gets a throwaway one.
fn block_on<T>(future: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        return handle.block_on(future);
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("start async runtime: {e}"))?
        .block_on(future)
}

/// Whether the visible screen looks like a modal that is waiting for a choice.
///
/// Two shapes cover the dialogs Claude Code, Codex and OpenCode draw: a
/// numbered option with the selection glyph on it (`❯ 1. Yes`,
/// `› 1. Update now`), and the key-hint footer of a confirm dialog.
pub(crate) fn screen_shows_dialog(screen: &str) -> bool {
    const HINTS: &[&str] = &[
        "enter to confirm",
        "enter confirm",
        "enter to continue",
        "enter continue",
        "enter to select",
        "esc to cancel",
        "esc skip",
        "waiting for startup",
    ];
    let lines: Vec<&str> = screen.trim_end().lines().collect();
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

/// What the screen says about just-inserted text.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Insert {
    /// Not (fully) visible yet.
    NotSeen,
    /// Visible, with nothing else in the prompt box.
    Alone,
    /// Visible, but sharing the prompt box with text that was already there.
    /// `removable` is false when the harness collapsed the insert into a
    /// placeholder, whose length in keystrokes is unknown.
    NextToOtherText { removable: bool },
}

fn has_word_chars(text: &str) -> bool {
    text.chars().any(char::is_alphanumeric)
}

/// Decide from the visible screen whether the message landed in a prompt box,
/// and whether it is alone there.
///
/// Inline, the message is bracketed by `[<tag> …` and `[/<tag>]`; anything
/// with letters or digits before the first or after the second, on their
/// lines, is the user's draft. A long message may instead be collapsed into a
/// placeholder — `[Pasted text #1 +12 lines]` (Claude Code),
/// `[Pasted Content 2048 chars]` (Codex) — which is judged the same way.
pub(crate) fn inspect_insert(before: &str, after: &str, tag: &str) -> Insert {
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
    judge_placeholder(before, after)
}

/// A collapsed insert, judged by the placeholder the harness drew for it.
fn judge_placeholder(before: &str, after: &str) -> Insert {
    fn placeholders(screen: &str) -> usize {
        screen.to_ascii_lowercase().matches("[pasted ").count()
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn only_a_verified_composer_row_can_submit_the_shell_escape() {
        let screen = |row: &str, x| PanePrompt {
            x,
            y: 1,
            width: 100,
            bracketed_paste: true,
            dead: false,
            screen: format!("──────────\n{row}\n──────────\n  ! for shell mode\n"),
        };
        let command = "/bin/sh '/tmp/raum-cmd-review/run'";
        let row = format!("! {command}");
        let after = screen(&row, command.len() + 2);
        assert!(exact_shell_command(AgentKind::ClaudeCode, &after, command));
        assert!(!exact_shell_command(
            AgentKind::ClaudeCode,
            &screen(&format!("{row}?"), after.x),
            command
        ));
        assert!(!exact_shell_command(
            AgentKind::ClaudeCode,
            &screen("! [Pasted text #1 +2 lines]", 25),
            command
        ));
        assert!(!empty_prompt(
            AgentKind::ClaudeCode,
            &screen("❯ ?", 2),
            false
        ));
        let wrapped = PanePrompt {
            screen: "──────────\n❯ \ncontinuation\n──────────\n".into(),
            ..screen("❯ ", 2)
        };
        assert!(!empty_prompt(AgentKind::ClaudeCode, &wrapped, false));
    }

    #[test]
    fn codex_shell_mode_and_startup_are_distinct() {
        let command = "/bin/sh '/tmp/raum-cmd-review/run'";
        let shell = PanePrompt {
            x: command.len() + 2,
            y: 1,
            width: 100,
            bracketed_paste: true,
            dead: false,
            screen: format!(
                "prior output\n! {command}\n\n  GPT-6.2 · /repo\n  Shell mode\n{}",
                "\n".repeat(20)
            ),
        };
        assert!(exact_shell_command(AgentKind::Codex, &shell, command));
        let startup = PanePrompt {
            x: 2,
            screen: "startup\n› Ask Codex to do anything\n\n  Waiting for startup · esc cancel\n"
                .into(),
            ..shell
        };
        assert!(!empty_prompt(AgentKind::Codex, &startup, false));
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
    fn tags_have_a_fixed_recognisable_shape() {
        let tag = delivery_tag();
        let prefix = "raum-msg-";
        assert!(tag.starts_with(prefix), "{tag}");
        assert_eq!(tag.len(), prefix.len() + 6);
        assert!(tag[prefix.len()..].chars().all(|c| c.is_ascii_hexdigit()));
    }
}
