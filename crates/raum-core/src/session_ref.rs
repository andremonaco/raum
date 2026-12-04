//! Session references — a pasteable pointer to one harness conversation.
//!
//! A reference is `raum://<harness>/<harness-session-id>`, e.g.
//! `raum://codex/01a230b6-1a17-7592-a85e-2d233a39e61c`. It is built on the
//! harness's *own* session id rather than raum's pane id: the pane id changes
//! when a pane is re-created or its provider is swapped, while the harness id
//! names the conversation itself and stays valid after the pane is gone.
//!
//! The user copies a reference from one pane and pastes it into another
//! harness. The receiving agent resolves it with the `raum session` CLI
//! (`show` to read the conversation, `send` to message the live pane). The
//! copied text carries those two commands inline so the agent can act on it
//! even when the raum skill is not loaded.

use std::fmt::{self, Write as _};

use crate::agent::AgentKind;
use crate::review::{ConversationMessage, ConversationRole};

/// URI scheme prefix of a session reference.
pub const SESSION_REF_SCHEME: &str = "raum://";

/// A parsed `raum://<harness>/<id>` reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRef {
    pub kind: AgentKind,
    /// The harness's own session id (Claude Code / Codex UUID, OpenCode
    /// `ses_…`). Validated to `[A-Za-z0-9_-]` so it is safe to splice into a
    /// file name or a command argument.
    pub id: String,
}

impl SessionRef {
    /// Build a reference, validating `id`. `None` for shell panes (no
    /// conversation) and for ids that are empty or carry unexpected
    /// characters.
    #[must_use]
    pub fn new(kind: AgentKind, id: &str) -> Option<Self> {
        let id = id.trim();
        if kind == AgentKind::Shell || !is_valid_id(id) {
            return None;
        }
        Some(Self {
            kind,
            id: id.to_string(),
        })
    }

    /// Parse a reference out of `input`.
    ///
    /// Lenient about surroundings: `input` may be the bare URI or any text
    /// containing one (the whole line the user pasted, a quoted or
    /// backticked reference). The first `raum://` token wins.
    ///
    /// # Errors
    /// Returns a message suitable for showing to the caller as-is.
    pub fn parse(input: &str) -> Result<Self, String> {
        let start = input.find(SESSION_REF_SCHEME).ok_or_else(|| {
            format!(
                "`{}` is not a session reference (expected raum://<harness>/<id>)",
                input.trim()
            )
        })?;
        let rest = &input[start + SESSION_REF_SCHEME.len()..];
        let token: &str = rest
            .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/')))
            .next()
            .unwrap_or_default();
        let (harness, id) = token
            .split_once('/')
            .ok_or_else(|| format!("`raum://{token}` is missing the session id"))?;
        let kind = kind_from_slug(harness).ok_or_else(|| {
            format!("unknown harness `{harness}` (expected claude-code, codex or opencode)")
        })?;
        Self::new(kind, id.trim_end_matches('/'))
            .ok_or_else(|| format!("`raum://{token}` has an invalid session id"))
    }
}

impl fmt::Display for SessionRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{SESSION_REF_SCHEME}{}/{}",
            kind_slug(self.kind),
            self.id
        )
    }
}

/// Every harness id starts with a letter or digit. A leading `-` would also
/// reach `opencode export <id>` as an option rather than an id.
fn is_valid_id(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// The harness segment of a reference. Matches [`AgentKind`]'s serde names.
#[must_use]
pub fn kind_slug(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Shell => "shell",
        AgentKind::ClaudeCode => "claude-code",
        AgentKind::Codex => "codex",
        AgentKind::OpenCode => "opencode",
    }
}

fn kind_from_slug(slug: &str) -> Option<AgentKind> {
    match slug {
        "claude-code" | "claude" => Some(AgentKind::ClaudeCode),
        "codex" => Some(AgentKind::Codex),
        "opencode" => Some(AgentKind::OpenCode),
        _ => None,
    }
}

/// Human-readable harness name.
#[must_use]
pub fn kind_label(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Shell => "Shell",
        AgentKind::ClaudeCode => "Claude Code",
        AgentKind::Codex => "Codex",
        AgentKind::OpenCode => "OpenCode",
    }
}

/// The text placed on the clipboard by "Copy Session Reference".
///
/// One line, so it pastes into a prompt box without submitting anything, and
/// self-describing: an agent that has never heard of raum still learns how to
/// read and message the session.
#[must_use]
pub fn reference_text(reference: &SessionRef) -> String {
    format!(
        "{reference} ({label} session in raum — read it with `raum session show {reference}`, \
         message it with `raum session send {reference} \"<text>\"`)",
        label = kind_label(reference.kind),
    )
}

/// How every tag raum wraps a delivery in starts: `raum-msg-3fa91c`. What a
/// session receives this way (another session's message, the output of a
/// command its user ran) is not the user's typing. A text in this wrapper
/// that no delivery record vouches for is never taken as typed
/// (`provenance::looks_delivered`).
pub const DELIVERY_TAG_PREFIX: &str = "raum-msg-";

/// Wrap `text` for delivery into another session's prompt.
///
/// The header tells the receiving agent the message came from a peer session
/// rather than from the user, and how to answer. `sender` is `None` when the
/// sending pane's own harness session id is not known yet.
///
/// `tag` is a short token unique to this delivery. The message is bracketed by
/// `[<tag> …` and `[/<tag>]` so the sender can find both ends on the target's
/// screen: that the text really landed in a prompt box, and that nothing else
/// (a draft the user had typed) shares the box with it — see
/// `raum session send`.
#[must_use]
pub fn compose_message(sender: Option<&SessionRef>, tag: &str, text: &str) -> String {
    let text = plain_text(text);
    let text = text.trim();
    let header = match sender {
        Some(sender) => format!(
            "[{tag} Message from another agent session, {sender} — not from the user. \
             Reply with: raum session send {sender} \"<text>\"]"
        ),
        None => format!("[{tag} Message from another agent session in raum — not from the user.]"),
    };
    format!("{header}\n{text}\n[/{tag}]")
}

/// `text` with line breaks normalised to `\n` and every other control
/// character dropped. The message is pasted into a terminal: an ESC could
/// end the bracketed paste early (`ESC[201~`) and turn the rest of the
/// message into keystrokes, and a CR is an Enter.
fn plain_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .map(|c| if c == '\r' { '\n' } else { c })
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// How much of a conversation [`render_markdown`] prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    /// Everything.
    All,
    /// Only the newest N messages (tool lines count as messages).
    Last(usize),
}

/// Render a conversation as Markdown for an agent to read.
///
/// Consecutive tool calls are folded into one bulleted block so a long tool
/// run does not drown the prose around it.
#[must_use]
pub fn render_markdown(
    reference: &SessionRef,
    messages: &[ConversationMessage],
    window: Window,
) -> String {
    let total = messages.len();
    let shown = match window {
        Window::All => messages,
        Window::Last(n) => &messages[total.saturating_sub(n)..],
    };
    let mut out = format!("# {} session {}\n\n", kind_label(reference.kind), reference);
    if total == 0 {
        out.push_str("_The session has no messages yet._\n");
        return out;
    }
    if shown.len() < total {
        let _ = write!(
            out,
            "_Showing the last {} of {total} messages. Pass `--all` for the full conversation._\n\n",
            shown.len(),
        );
    }
    let mut previous: Option<ConversationRole> = None;
    for message in shown {
        match message.role {
            ConversationRole::Tool => {
                if previous != Some(ConversationRole::Tool) {
                    out.push_str("## Tool calls\n\n");
                }
                let _ = writeln!(out, "- {}", message.text);
            }
            role => {
                if previous == Some(ConversationRole::Tool) {
                    out.push('\n');
                }
                let heading = if role == ConversationRole::User {
                    "User"
                } else {
                    "Assistant"
                };
                let _ = write!(out, "## {heading}\n\n{}\n\n", message.text);
            }
        }
        previous = Some(message.role);
    }
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: ConversationRole, text: &str) -> ConversationMessage {
        ConversationMessage {
            role,
            text: text.to_string(),
        }
    }

    #[test]
    fn display_and_parse_round_trip() {
        let r = SessionRef::new(AgentKind::Codex, "01a230b6-1a17-7592-a85e-2d233a39e61c").unwrap();
        assert_eq!(
            r.to_string(),
            "raum://codex/01a230b6-1a17-7592-a85e-2d233a39e61c"
        );
        assert_eq!(SessionRef::parse(&r.to_string()).unwrap(), r);
    }

    #[test]
    fn parses_the_whole_copied_line() {
        let r = SessionRef::new(AgentKind::OpenCode, "ses_4f2a1c").unwrap();
        // The clipboard text mentions the reference three times; the first wins
        // and the trailing punctuation is not swallowed into the id.
        assert_eq!(SessionRef::parse(&reference_text(&r)).unwrap(), r);
        assert_eq!(
            SessionRef::parse("look at `raum://claude-code/abc-123`, please").unwrap(),
            SessionRef::new(AgentKind::ClaudeCode, "abc-123").unwrap()
        );
    }

    #[test]
    fn rejects_unknown_harness_missing_id_and_shell() {
        assert!(SessionRef::parse("raum://gemini/abc").is_err());
        assert!(SessionRef::parse("raum://codex").is_err());
        assert!(SessionRef::parse("raum://codex/").is_err());
        assert!(SessionRef::parse("not a reference").is_err());
        assert!(SessionRef::new(AgentKind::Shell, "abc").is_none());
    }

    #[test]
    fn id_cannot_escape_into_a_path() {
        // `.` and `/` are not id characters, so traversal never survives.
        assert!(SessionRef::new(AgentKind::ClaudeCode, "../../etc/passwd").is_none());
        let parsed = SessionRef::parse("raum://claude-code/../../etc/passwd");
        assert!(parsed.is_err(), "{parsed:?}");
    }

    #[test]
    fn id_cannot_pass_for_a_command_line_option() {
        // `raum session show` hands an OpenCode id to `opencode export <id>`.
        assert!(SessionRef::parse("raum://opencode/--help").is_err());
        assert!(SessionRef::new(AgentKind::OpenCode, "-x").is_none());
        assert!(SessionRef::new(AgentKind::OpenCode, "_x").is_none());
        assert!(SessionRef::new(AgentKind::OpenCode, "ses_4f2a1c").is_some());
    }

    #[test]
    fn reference_text_is_a_single_line() {
        let r = SessionRef::new(AgentKind::ClaudeCode, "abc").unwrap();
        let text = reference_text(&r);
        assert!(!text.contains('\n'));
        assert!(text.starts_with("raum://claude-code/abc "));
        assert!(text.contains("raum session show raum://claude-code/abc"));
        assert!(text.contains("raum session send raum://claude-code/abc"));
    }

    #[test]
    fn compose_message_names_the_sender_and_reply_command() {
        let sender = SessionRef::new(AgentKind::Codex, "abc").unwrap();
        let wrapped = compose_message(Some(&sender), "raum-msg-1f", "  are the tests green?  ");
        assert!(wrapped.starts_with("[raum-msg-1f Message from another agent session"));
        assert!(wrapped.contains("raum session send raum://codex/abc"));
        assert!(wrapped.ends_with("\nare the tests green?\n[/raum-msg-1f]"));
        let anonymous = compose_message(None, "raum-msg-2a", "hi");
        assert!(anonymous.starts_with("[raum-msg-2a "));
        assert!(anonymous.ends_with("\nhi\n[/raum-msg-2a]"));
    }

    #[test]
    fn compose_message_cannot_smuggle_keystrokes() {
        // An ESC[201~ would end the bracketed paste and the CR after it
        // would press Enter in the target pane.
        let wrapped = compose_message(None, "t", "a\x1b[201~\r1\x07\r\nb\tc");
        assert!(
            !wrapped
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t')
        );
        assert!(wrapped.ends_with("\na[201~\n1\nb\tc\n[/t]"), "{wrapped:?}");
    }

    #[test]
    fn render_groups_tool_calls_and_windows_the_tail() {
        let r = SessionRef::new(AgentKind::ClaudeCode, "abc").unwrap();
        let messages = vec![
            msg(ConversationRole::User, "first"),
            msg(ConversationRole::Assistant, "on it"),
            msg(ConversationRole::Tool, "Bash: ls"),
            msg(ConversationRole::Tool, "Read: a.rs"),
            msg(ConversationRole::Assistant, "done"),
        ];
        let all = render_markdown(&r, &messages, Window::All);
        assert_eq!(all.matches("## Tool calls").count(), 1);
        assert!(all.contains("- Bash: ls\n- Read: a.rs\n\n## Assistant\n\ndone\n"));
        assert!(!all.contains("Showing the last"));

        let tail = render_markdown(&r, &messages, Window::Last(2));
        assert!(tail.contains("Showing the last 2 of 5 messages"));
        assert!(!tail.contains("first"));
        assert!(tail.contains("- Read: a.rs"));
    }

    #[test]
    fn render_empty_conversation() {
        let r = SessionRef::new(AgentKind::Codex, "abc").unwrap();
        assert!(render_markdown(&r, &[], Window::All).contains("no messages yet"));
    }
}
