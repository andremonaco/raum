//! Permission reply command (Phase 2, per-harness notification plan).
//!
//! Exposes the Tauri command `reply_permission(request_id, decision)`
//! plus [`deliver_permission_decision`], the transport-agnostic core it
//! wraps. The core is generic over the Tauri runtime so native code —
//! notably the macOS notification delegate's Allow/Deny action handler,
//! which only has an `AppHandle` — can answer a parked request without
//! going through the webview.

use raum_core::harness::Decision;
use raum_hooks::PendingKey;
use serde::Deserialize;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tracing::{info, warn};

use crate::commands::harness_runtime::deliver_decision;
use crate::state::AppHandleState;

/// Request body passed from the webview.
#[derive(Debug, Deserialize)]
pub struct ReplyPermissionArgs {
    pub request_id: String,
    /// Optional session id — Phase 2 hook scripts include it, pre-
    /// Phase-2 scripts do not. The registry falls back to a
    /// session-less lookup when this is `None`.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Kebab-case decision tag — `allow`, `allow-and-remember`,
    /// `deny`, or `ask`. Matches [`Decision::wire_tag`] on the Rust
    /// side.
    pub decision: String,
}

/// Reply to a parked permission request. Idempotent: a second call
/// with the same `request_id` returns `Ok(false)` because the
/// underlying writer is already consumed.
#[tauri::command]
pub async fn reply_permission(
    app: tauri::AppHandle,
    args: ReplyPermissionArgs,
) -> Result<bool, String> {
    // Validate the decision tag up front so we don't wake a parked
    // connection just to reject its decision.
    let Some(decision) = Decision::from_wire_tag(&args.decision) else {
        return Err(format!("unknown decision tag: {}", args.decision));
    };

    deliver_permission_decision(&app, args.session_id.as_deref(), &args.request_id, decision).await
}

/// Tell the webview a permission request is gone without it having
/// answered: collected by the socket server, or dropped because the user
/// aborted the turn in the pane. The frontend drops its pending entry and
/// dismisses the session's armed "needs input" banner.
pub(crate) fn emit_permission_expired<R: Runtime>(
    app: &AppHandle<R>,
    session_id: Option<&str>,
    permission_key: &str,
) {
    let payload = serde_json::json!({
        "session_id": session_id,
        "permission_key": permission_key,
    });
    if let Err(e) = app.emit("permission-expired", &payload) {
        warn!(error = %e, "permission-expired emit failed");
    }
}

/// Tell the webview a permission request was answered (or is no longer
/// parked at all), whoever answered it: the rail, a toast, the OS
/// notification's Allow/Deny action, or the harness's own UI. The webview
/// only clears the entries it answered itself, so without this a request
/// answered anywhere else keeps its Allow/Deny row and resurfaces — ahead
/// of the live one — the next time the session blocks.
pub(crate) fn emit_permission_resolved<R: Runtime>(
    app: &AppHandle<R>,
    session_id: Option<&str>,
    permission_key: &str,
) {
    let payload = serde_json::json!({
        "session_id": session_id,
        "permission_key": permission_key,
    });
    if let Err(e) = app.emit("permission-resolved", &payload) {
        warn!(error = %e, "permission-resolved emit failed");
    }
}

/// Demote the state machine Waiting → Working so the NEXT
/// `PermissionRequest` produces a visible state transition. Without this,
/// the machine gets stuck at Waiting and every follow-up request is a
/// silent Waiting → Waiting no-op.
///
/// Runs only AFTER a transport accepted the decision: a reply for a
/// request that is no longer parked (stale OS banner still armed in
/// Notification Center, duplicate click) must not demote a session that
/// is Waiting on a *different*, still-live request — the frontend treats
/// `waiting → !waiting` as "this session's prompts are resolved".
fn demote_after_reply<R: Runtime>(app: &AppHandle<R>, session_id: &str) {
    let state: tauri::State<'_, AppHandleState> = app.state();
    let change = {
        let Ok(mut agents) = state.agents.lock() else {
            warn!("reply_permission: agent registry lock poisoned");
            return;
        };
        agents.on_permission_reply(session_id)
    };
    if let Some(change) = change
        && let Err(e) = app.emit("agent-state-changed", &change)
    {
        warn!(error = %e, "agent-state-changed emit on permission reply failed");
    }
}

/// Deliver `decision` to the parked request `request_id`.
///
/// `Ok(true)` — a transport accepted it. `Ok(false)` — nothing was
/// parked under that id any more, which is the benign duplicate-click /
/// raum-restarted case, not an error. Callers on every path (webview
/// button, OS notification action) must treat repeats as no-ops.
pub async fn deliver_permission_decision<R: Runtime>(
    app: &AppHandle<R>,
    session_id: Option<&str>,
    request_id: &str,
    decision: Decision,
) -> Result<bool, String> {
    let state: tauri::State<'_, AppHandleState> = app.state();

    // Phase 6: prefer the harness-runtime replier when we have a
    // session id. The replier dispatches on the adapter's configured
    // transport (HTTP POST for OpenCode, synchronous hook for Claude
    // Code, `None` for Codex). When no replier is registered for this
    // session — either because the harness is observation-only or the
    // session predates the per-session registry — fall through to the
    // raum-hooks `PendingRequests` path so the pre-Phase-6 behaviour
    // is preserved.
    if let Some(session_id) = session_id {
        match deliver_decision(&state.harness_runtimes, session_id, request_id, decision).await {
            Ok(true) => {
                emit_permission_resolved(app, Some(session_id), request_id);
                demote_after_reply(app, session_id);
                info!(
                    request_id,
                    session_id,
                    decision = %decision.wire_tag(),
                    "reply_permission: delivered via harness runtime replier",
                );
                return Ok(true);
            }
            Ok(false) => {
                // No replier registered for this session; fall through
                // to the raum-hooks socket path. This handles Claude
                // Code and Codex alike: both answer through the blocking
                // hook script parked on the event socket, not through a
                // harness-runtime replier. A request that is no longer
                // parked yields `UnknownRequest`, mapped to `Ok(false)`
                // below.
            }
            Err(e) => {
                warn!(error=%e, "reply_permission: harness-runtime replier failed");
                return Err(e.to_string());
            }
        }
    }

    // Legacy path: walk the raum-hooks pending-request registry. This
    // is the transport Claude Code's hook script uses (blocking on
    // stdin for the decision line).
    let pending = {
        let Ok(slot) = state.event_socket.lock() else {
            return Err("event_socket slot poisoned".into());
        };
        slot.as_ref().map(|h| h.pending.clone())
    };
    let Some(pending) = pending else {
        return Err("event socket not bound; raum is running in silence-heuristic fallback".into());
    };

    let key = PendingKey::new(session_id.map(str::to_string), request_id.to_string());
    match pending.reply(&key, decision.wire_tag()).await {
        Ok(()) => {
            emit_permission_resolved(app, session_id, request_id);
            // Only the LAST parked request unblocks the session: Claude
            // Code prompts for parallel tool calls concurrently, and
            // demoting on the first answer would hide the sibling prompt
            // (the rail and toasts are keyed on `waiting`).
            if let Some(session_id) = session_id
                && pending.parked_for_session(session_id) == 0
            {
                demote_after_reply(app, session_id);
            }
            info!(
                request_id,
                session_id = ?session_id,
                decision = %decision.wire_tag(),
                "reply_permission: delivered via raum-hooks socket",
            );
            Ok(true)
        }
        Err(raum_hooks::SocketReplyError::UnknownRequest(_, _)) => {
            // Benign — the request was either already answered, or
            // raum was restarted between fire and reply. The webview
            // can dismiss the notification; we return `false` so it
            // knows nothing was delivered. Whatever surface still shows
            // the request is stale by definition, so clear it everywhere.
            emit_permission_resolved(app, session_id, request_id);
            Ok(false)
        }
        Err(e) => {
            warn!(error=%e, "reply_permission: transport error");
            Err(e.to_string())
        }
    }
}
