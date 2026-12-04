//! "Copy session reference" — the clipboard half of session references.
//!
//! Turns a pane into the pasteable `raum://<harness>/<id>` line defined in
//! [`raum_core::session_ref`]. The other half — resolving a pasted reference —
//! is the headless `raum session` CLI (`src-tauri/src/cli_session.rs`), which
//! runs inside the receiving agent's pane.

use objc2_app_kit::NSPasteboard;
use objc2_foundation::NSString;
use raum_core::AgentKind;
use raum_core::config::TrackedSession;
use raum_core::session_ref::{SessionRef, reference_text};
use tauri::State;

use crate::state::AppHandleState;

/// Put the reference to the harness session running in pane `session_id` on
/// the clipboard.
///
/// The backend writes the pasteboard itself, not the webview: the copy is
/// started from the native grid's header button as well as from web menus,
/// and WebKit refuses a clipboard write that no click in the webview started.
///
/// # Errors
/// Returns a user-facing sentence when the pane cannot be referenced: it is a
/// shell, raum is not tracking it, or its harness has not reported a session
/// id yet; or when the pasteboard refused the text.
#[tauri::command]
pub fn session_reference_copy(
    state: State<'_, AppHandleState>,
    session_id: String,
) -> Result<(), String> {
    let rows = state
        .config_store
        .lock()
        .map_err(|e| format!("config store lock: {e}"))?
        .read_sessions()
        .map_err(|e| format!("read session state: {e}"))?
        .sessions;
    write_clipboard(&reference_for_pane(&rows, &session_id)?)
}

/// Replace the general pasteboard's contents with `text`.
fn write_clipboard(text: &str) -> Result<(), String> {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    // `NSPasteboardTypeString`'s value, spelled out: the extern static can
    // only be read in `unsafe`.
    let plain_text = NSString::from_str("public.utf8-plain-text");
    if pasteboard.setString_forType(&NSString::from_str(text), &plain_text) {
        Ok(())
    } else {
        Err("The clipboard refused the text.".to_string())
    }
}

fn reference_for_pane(rows: &[TrackedSession], session_id: &str) -> Result<String, String> {
    let row = rows
        .iter()
        .find(|r| r.session_id == session_id)
        .ok_or_else(|| "This pane is not a tracked session.".to_string())?;
    if row.kind == AgentKind::Shell {
        return Err("Shell panes have no agent session to reference.".to_string());
    }
    let reference = row
        .harness_session_id
        .as_deref()
        .and_then(|id| SessionRef::new(row.kind, id))
        .ok_or_else(|| {
            "This session has no id yet. Send a prompt and wait for the turn to finish, then copy again."
                .to_string()
        })?;
    Ok(reference_text(&reference))
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn references_the_harness_session_not_the_pane() {
        let rows = vec![
            row("raum-codex-1", AgentKind::Codex, Some("aaaa-1111")),
            row("raum-claude-2", AgentKind::ClaudeCode, Some("bbbb-2222")),
        ];
        let text = reference_for_pane(&rows, "raum-claude-2").unwrap();
        assert!(text.starts_with("raum://claude-code/bbbb-2222 "), "{text}");
        assert!(!text.contains("raum-claude-2"));
    }

    #[test]
    fn explains_why_a_pane_cannot_be_referenced() {
        let rows = vec![
            row("shell", AgentKind::Shell, None),
            row("fresh", AgentKind::Codex, None),
        ];
        assert!(
            reference_for_pane(&rows, "shell")
                .unwrap_err()
                .contains("Shell")
        );
        assert!(
            reference_for_pane(&rows, "fresh")
                .unwrap_err()
                .contains("turn to finish")
        );
        assert!(
            reference_for_pane(&rows, "gone")
                .unwrap_err()
                .contains("not a tracked session")
        );
    }
}
