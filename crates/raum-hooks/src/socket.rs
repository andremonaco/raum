//! Event UDS server. Spawns at `~/.config/raum/state/events.sock`.
//!
//! The server accepts newline-delimited JSON events from harness hook
//! scripts and delivers them into a bounded mpsc. Phase 2 extends the
//! wire type with optional `session_id` and `request_id` fields and
//! adds a pending-request registry so `PermissionRequest` connections
//! can be parked server-side until the user answers in the UI. The
//! registry's `reply` API writes a single decision line back onto the
//! parked connection, which the hook script reads on stdin and
//! translates into the Claude-Code-compatible stdout JSON.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, unix::OwnedWriteHalf};
use tokio::sync::mpsc;
use tracing::{debug, warn};

pub const RAUM_EVENT_SOCK_ENV: &str = "RAUM_EVENT_SOCK";
pub const RAUM_SESSION_ENV: &str = "RAUM_SESSION";
/// Project context injected into each pane's tmux env so the `raum` CLI
/// (e.g. `raum worktree create <branch>`) can resolve which project/worktree it
/// is running inside without a round-trip to the running app.
pub const RAUM_PROJECT_SLUG_ENV: &str = "RAUM_PROJECT_SLUG";
pub const RAUM_PROJECT_ROOT_ENV: &str = "RAUM_PROJECT_ROOT";
pub const RAUM_WORKTREE_ID_ENV: &str = "RAUM_WORKTREE_ID";
pub const PER_AGENT_BACKLOG: usize = 8_000;

/// Ceiling on a single newline-delimited event. A turn's `Stop` carries the
/// agent's whole final reply (`last_assistant_message`, Claude Code and
/// Codex), JSON-escaped once or twice on the way here, so a long reply runs to
/// hundreds of KiB; an event over the limit is dropped whole, and a dropped
/// `Stop` leaves the pane looking busy. A peer that never sends a newline is
/// still cut off here instead of growing the line buffer without limit.
const MAX_EVENT_LINE_BYTES: u64 = 4 * 1024 * 1024;

/// Pause after a failed `accept` before trying again, so an error that
/// reproduces immediately (EMFILE, unlinked socket) cannot spin the accept
/// loop at 100% CPU.
const ACCEPT_ERROR_BACKOFF: std::time::Duration = std::time::Duration::from_millis(100);

/// Synthetic event emitted by the socket server itself when a parked
/// `PermissionRequest` was collected without a reply: answered in the
/// harness's own TUI (a `PostToolUse` / `PostToolUseFailure` for the same
/// tool call arrived — see [`PendingRequests::evict_answered`] — or the
/// session submitted a new prompt), or still unanswered
/// [`PERMISSION_GC_AFTER`] after parking — i.e. the hook script hit its
/// client-side timeout (and answered "ask" to the harness) or was killed.
/// Consumers use it to garbage-collect
/// any per-request UI state (pending-permission badges) and to re-arm the
/// session's activity heuristic; it must never be classified as a state
/// transition of its own.
pub const PERMISSION_EXPIRED_EVENT: &str = "PermissionExpired";

/// Event sent by raum's own CLI, not by a harness: `raum worktree create`,
/// run inside a pane, created a worktree. `session_id` is the pane's
/// `$RAUM_SESSION`; the payload is `{"path": "<worktree path>"}`. The app
/// moves the pane into that worktree. Like [`PERMISSION_EXPIRED_EVENT`] it
/// must never reach a state machine.
pub const WORKTREE_CREATED_EVENT: &str = "RaumWorktreeCreated";

/// How long a parked `PermissionRequest` may sit unanswered before the
/// sweeper drops its writer and emits [`PERMISSION_EXPIRED_EVENT`].
///
/// Deliberately a **deadline**, not a connection-close trigger: read-half
/// EOF is not evidence the client stopped waiting. The socat fallback path
/// (`printf … | socat -T… - UNIX-CONNECT:…`, used when python3 is absent)
/// half-closes the socket's write side the moment its stdin drains — the
/// server sees EOF milliseconds after the request while the client is still
/// blocked reading its decision line. Reaping on EOF would drop the writer
/// out from under that live client and dismiss a prompt the user never
/// answered. The deadline sits above every client-side wait (default 85 s,
/// `DEFAULT_PERMISSION_TIMEOUT_SECS` in raum-core) so by the time it fires
/// the script has provably given up. Tests pass an explicit deadline via
/// [`spawn_event_socket_with_gc`] — a global test-mode shortening would
/// race the park-then-assert tests, whose writers must stay parked across
/// multi-hundred-ms poll windows. Changing either value must preserve that
/// ordering: the script has to give up first, or the advertised answer
/// window is really this deadline.
const PERMISSION_GC_AFTER: std::time::Duration = std::time::Duration::from_secs(90);

/// A single hook event delivered over the UDS.
///
/// Phase 2 added `session_id` (populated from `$RAUM_SESSION` in the
/// hook script, so the state machine can route the event to a specific
/// session rather than broadcast by harness) and `request_id`
/// (populated for `PermissionRequest` events so the Tauri side can
/// correlate the user's click with the parked hook connection).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct HookEvent {
    pub harness: String,
    pub event: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub reliability: Option<String>,
    #[serde(default)]
    pub payload: serde_json::Value,
}

#[derive(Debug, Error)]
pub enum ReplyError {
    #[error("unknown (session_id, request_id) pair: ({0:?}, {1})")]
    UnknownRequest(Option<String>, String),
    #[error("transport: {0}")]
    Transport(String),
}

/// True when an I/O error kind means the peer has already torn the
/// connection down. Used to treat a best-effort `shutdown()` after a
/// successful reply-write as delivered rather than failed: a hook-script
/// client that reads its decision line and exits at once (e.g.
/// `nc … | head -n1`) closes the socket before our half-close runs, which
/// macOS surfaces as `ENOTCONN` and Linux as `EPIPE`. Neither is a
/// delivery failure — the decision bytes were already flushed.
fn is_peer_gone(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::NotConnected | std::io::ErrorKind::BrokenPipe
    )
}

/// Shared registry of parked `PermissionRequest` connections. The
/// event socket task inserts an entry when a `PermissionRequest` event
/// arrives with a `request_id`; the Tauri side calls
/// [`Self::reply`] to emit a decision line back to the hook script.
///
/// Keys are `(session_id, request_id)` so two sessions sharing the
/// same harness can't collide on a colliding generated id. `session_id`
/// is optional only for pre-Phase-2 scripts that have not yet picked
/// up the `$RAUM_SESSION` export; the matching lookup falls back to
/// any session once.
#[derive(Debug, Default, Clone)]
pub struct PendingRequests {
    inner: Arc<Mutex<HashMap<PendingKey, Parked>>>,
}

/// A parked `PermissionRequest` connection plus what it asked about.
#[derive(Debug)]
struct Parked {
    writer: OwnedWriteHalf,
    /// `(tool_name, tool_input)` from the request payload, when present.
    /// A later `PostToolUse` with the same pair for the same session is the
    /// harness telling us the user allowed it in its own TUI.
    tool: Option<(String, serde_json::Value)>,
    /// Park order, so a session with several identical parked calls
    /// (parallel tool calls) resolves the oldest first.
    seq: u64,
}

/// `(tool_name, tool_input)` from a hook payload, which arrives either as a
/// JSON object or (from the shell/python dispatchers) as a JSON string.
fn tool_call(payload: &serde_json::Value) -> Option<(String, serde_json::Value)> {
    let parsed;
    let obj = match payload.as_str() {
        Some(raw) => {
            parsed = serde_json::from_str::<serde_json::Value>(raw).ok()?;
            &parsed
        }
        None => payload,
    };
    let name = obj.get("tool_name")?.as_str()?.to_string();
    let input = obj.get("tool_input")?.clone();
    Some((name, input))
}

/// Hook events that report a tool call as having run — i.e. its permission
/// prompt, if it had one, was answered "allow" somewhere. `PostToolUse` for
/// a call that succeeded, `PostToolUseFailure` for one that ran and failed.
#[must_use]
pub fn is_tool_result_event(event: &str) -> bool {
    matches!(event, "PostToolUse" | "PostToolUseFailure")
}

/// Composite key for the pending-request registry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PendingKey {
    pub session_id: Option<String>,
    pub request_id: String,
}

impl PendingKey {
    #[must_use]
    pub fn new(session_id: Option<String>, request_id: impl Into<String>) -> Self {
        Self {
            session_id,
            request_id: request_id.into(),
        }
    }
}

impl PendingRequests {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Park `writer` against `key`. Overwrites any existing entry with
    /// the same key — the old writer is dropped, which on Unix closes
    /// the connection and lets the hook script error out of its read.
    pub fn park(&self, key: PendingKey, writer: OwnedWriteHalf) {
        self.park_call(key, writer, None);
    }

    /// [`Self::park`] remembering the `(tool_name, tool_input)` the request
    /// is about, so [`Self::evict_answered`] can match it later.
    pub fn park_call(
        &self,
        key: PendingKey,
        writer: OwnedWriteHalf,
        tool: Option<(String, serde_json::Value)>,
    ) {
        if let Ok(mut g) = self.inner.lock() {
            let seq = g.values().map(|p| p.seq).max().map_or(0, |n| n + 1);
            g.insert(key, Parked { writer, tool, seq });
        }
    }

    /// The harness ran `tool` for `session_id`: the user answered the
    /// matching prompt in the harness's own TUI, so the oldest parked request
    /// for the same `(tool_name, tool_input)` is stale. Remove it (dropping
    /// the writer EOFs the script, which answers nothing — the harness has
    /// already moved on) and return its key so the caller can emit
    /// [`PERMISSION_EXPIRED_EVENT`]. Requests for other tool calls in the
    /// same session stay parked: Claude Code prompts for parallel tool
    /// calls concurrently.
    pub fn evict_answered(
        &self,
        session_id: &str,
        tool: &(String, serde_json::Value),
    ) -> Option<PendingKey> {
        let mut g = self.inner.lock().ok()?;
        let key = g
            .iter()
            .filter(|(k, p)| {
                k.session_id.as_deref() == Some(session_id) && p.tool.as_ref() == Some(tool)
            })
            .min_by_key(|(_, p)| p.seq)
            .map(|(k, _)| k.clone())?;
        g.remove(&key);
        Some(key)
    }

    /// Remove the writer for `key` without replying. Used when the
    /// connection goes away for other reasons (shutdown, timeout).
    pub fn drop_key(&self, key: &PendingKey) -> bool {
        self.inner.lock().is_ok_and(|mut g| g.remove(key).is_some())
    }

    /// Remove every parked writer whose key matches `session_id`.
    /// Dropping the writer closes the UDS connection, which unblocks
    /// the hook script's `read` with EOF. Returns the number of
    /// entries evicted. Used when the user aborts an interactive
    /// question — the harness will cancel its own prompt and any
    /// remaining parked writers for the session become stale.
    pub fn drop_session(&self, session_id: &str) -> usize {
        self.evict_session(session_id).len()
    }

    /// [`Self::drop_session`] returning the evicted keys, oldest first.
    /// Every key removed without a reply must reach the UI as a
    /// [`PERMISSION_EXPIRED_EVENT`] (or the app-level equivalent), or the
    /// frontend keeps offering Allow/Deny for a prompt that is gone — the
    /// deadline sweeper only reports requests that are *still parked*.
    pub fn evict_session(&self, session_id: &str) -> Vec<PendingKey> {
        let Ok(mut g) = self.inner.lock() else {
            return Vec::new();
        };
        let mut evicted: Vec<(u64, PendingKey)> = g
            .iter()
            .filter(|(k, _)| k.session_id.as_deref() == Some(session_id))
            .map(|(k, p)| (p.seq, k.clone()))
            .collect();
        evicted.sort_by_key(|(seq, _)| *seq);
        for (_, key) in &evicted {
            g.remove(key);
        }
        evicted.into_iter().map(|(_, k)| k).collect()
    }

    /// Write `decision` (followed by a newline) to the parked writer
    /// for `key` and drop it. Returns `Err` when no matching key is
    /// registered, or when the write itself failed. A best-effort
    /// `shutdown()` that fails only because the client already read the
    /// decision and closed (see [`is_peer_gone`]) still counts as
    /// delivered.
    pub async fn reply(&self, key: &PendingKey, decision: &str) -> Result<(), ReplyError> {
        let writer = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| ReplyError::Transport("pending map poisoned".into()))?;
            if let Some(w) = guard.remove(key) {
                Some(w.writer)
            } else if key.session_id.is_some() {
                // Phase 2 fallback: some scripts may emit without
                // `session_id`; try the session-less variant with the
                // same request id before giving up.
                let fallback = PendingKey {
                    session_id: None,
                    request_id: key.request_id.clone(),
                };
                guard.remove(&fallback).map(|w| w.writer)
            } else {
                None
            }
        };
        let Some(mut writer) = writer else {
            return Err(ReplyError::UnknownRequest(
                key.session_id.clone(),
                key.request_id.clone(),
            ));
        };
        let mut line = decision.to_string();
        if !line.ends_with('\n') {
            line.push('\n');
        }
        // A failed write IS a delivery failure: the decision never reached the
        // hook script, which then falls back to "ask". Surface it.
        writer
            .write_all(line.as_bytes())
            .await
            .map_err(|e| ReplyError::Transport(e.to_string()))?;
        // The decision bytes are now in the kernel socket buffer — the peer
        // reads them even if it closes immediately after. The explicit
        // `shutdown()` is best-effort half-close cleanup, NOT part of delivery:
        // a well-behaved client that reads its one line and exits (the
        // production `nc … | head -n1` path — `head` closes after line 1, `nc`
        // tears down the socket) can disconnect before this runs, so macOS
        // reports `ENOTCONN` (and Linux `EPIPE`). Those "peer already gone"
        // kinds mean the reply landed and the client left, not a failure —
        // swallow them. Dropping `writer` on return closes our half regardless.
        // Any other shutdown error is still surfaced.
        if let Err(e) = writer.shutdown().await {
            if !is_peer_gone(e.kind()) {
                return Err(ReplyError::Transport(e.to_string()));
            }
            debug!(error=%e, "reply: peer closed after reading decision; treating as delivered");
        }
        Ok(())
    }

    /// Number of requests still parked for `session_id`. A session with
    /// any left is still blocked on a prompt, so callers must not demote it
    /// out of Waiting just because one request was answered.
    pub fn parked_for_session(&self, session_id: &str) -> usize {
        self.inner.lock().map_or(0, |g| {
            g.keys()
                .filter(|k| k.session_id.as_deref() == Some(session_id))
                .count()
        })
    }

    /// Number of currently-parked requests. Diagnostics only.
    pub fn len(&self) -> usize {
        self.inner.lock().map_or(0, |g| g.len())
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Socket handle returned from [`spawn_event_socket`]. Includes the
/// event receiver, the socket path, the accept task handle, and the
/// pending-request registry.
#[derive(Debug)]
pub struct EventSocketHandle {
    pub rx: mpsc::Receiver<HookEvent>,
    pub path: std::path::PathBuf,
    pub pending: PendingRequests,
    _task: tokio::task::JoinHandle<()>,
}

/// Bind the UDS and spawn the accept loop. Each accepted connection
/// is parsed line-by-line; a single connection may send multiple
/// events. When an event carries a `request_id` (i.e. a blocking
/// `PermissionRequest`), the writer half of the connection is parked
/// on [`PendingRequests`] for the Tauri side to reply on, guarded by a
/// [`PERMISSION_GC_AFTER`] deadline sweeper.
///
/// Sync on purpose (nothing here awaits — bind is synchronous), but must
/// be called from within a tokio runtime: it spawns the accept task.
pub fn spawn_event_socket(path: &Path) -> Result<EventSocketHandle, std::io::Error> {
    spawn_event_socket_with_gc(path, PERMISSION_GC_AFTER)
}

/// [`spawn_event_socket`] with an explicit sweeper deadline. Tests use
/// short deadlines to exercise the expiry path and long ones to keep
/// writers parked across their assertion windows.
pub fn spawn_event_socket_with_gc(
    path: &Path,
    gc_after: std::time::Duration,
) -> Result<EventSocketHandle, std::io::Error> {
    if path.exists() {
        std::fs::remove_file(path).ok();
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let listener = UnixListener::bind(path)?;
    // The socket carries permission decisions and prompt text for every
    // harness on the machine. `bind` applies the process umask, which on a
    // default-022 system leaves it group/world readable and writable; pin it
    // to owner-only so no other local account can inject events or read them.
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    let (tx, rx) = mpsc::channel::<HookEvent>(PER_AGENT_BACKLOG);
    let path_owned = path.to_path_buf();
    let pending = PendingRequests::new();
    let pending_for_task = pending.clone();
    let task = tokio::spawn(async move {
        loop {
            let (stream, _addr) = match listener.accept().await {
                Ok(pair) => pair,
                Err(e) => {
                    // A hard accept error (EMFILE, the socket file being
                    // unlinked) repeats on the very next call, so a bare
                    // `continue` here span the CPU at full tilt for as long
                    // as the condition lasted. Back off so the loop stays
                    // alive but idle-cheap, and say so in the log.
                    warn!(error = %e, "event socket accept failed; backing off");
                    tokio::time::sleep(ACCEPT_ERROR_BACKOFF).await;
                    continue;
                }
            };
            let tx = tx.clone();
            let pending = pending_for_task.clone();
            tokio::spawn(async move {
                let (read_half, write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                let mut write_half_slot = Some(write_half);
                let mut line = String::new();
                // Bounded per line: a peer that never sends a newline would
                // otherwise grow `line` until the process is OOM-killed.
                while let Ok(n) = (&mut reader)
                    .take(MAX_EVENT_LINE_BYTES)
                    .read_line(&mut line)
                    .await
                {
                    if n == 0 {
                        break;
                    }
                    if n as u64 == MAX_EVENT_LINE_BYTES && !line.ends_with('\n') {
                        warn!(
                            bytes = n,
                            "hook event line exceeded the size limit; dropping connection"
                        );
                        break;
                    }
                    match serde_json::from_str::<HookEvent>(line.trim()) {
                        Ok(ev) => {
                            debug!(?ev, "hook event");
                            let has_request_id = ev.request_id.is_some();
                            // No blanket eviction on a newer event from the
                            // same session: Claude Code runs matching hooks
                            // in parallel (parallel tool calls, background
                            // subagents, in-process teammates all share one
                            // `RAUM_SESSION`), so several parked requests
                            // per session are the normal case, and a `Stop`
                            // from the lead says nothing about them. What
                            // does prove a specific request answered is the
                            // harness running that very tool call: Claude
                            // Code leaves the blocking hook running after a
                            // TUI answer, so `PostToolUse` is the only
                            // signal. Evict BEFORE forwarding so the expiry
                            // reaches the UI ahead of the Working edge.
                            //
                            // `PostToolUseFailure` is the same proof for a
                            // call that was allowed and then failed (non-zero
                            // exit, tool error) — `PostToolUse` never fires
                            // for those. `UserPromptSubmit` proves every
                            // earlier prompt of the session is gone: the
                            // harness's dialog owns the input box while one
                            // is open, so a prompt can only be submitted
                            // once they were all answered or dismissed. That
                            // covers a TUI *denial*, which runs no tool.
                            if is_tool_result_event(&ev.event)
                                && let Some(sid) = ev.session_id.as_deref()
                                && let Some(tool) = tool_call(&ev.payload)
                                && let Some(key) = pending.evict_answered(sid, &tool)
                            {
                                debug!(?key, "parked permission request answered in harness TUI");
                                let _ = tx.send(expired_event(&ev.harness, &key)).await;
                            } else if ev.event == "UserPromptSubmit"
                                && let Some(sid) = ev.session_id.as_deref()
                            {
                                for key in pending.evict_session(sid) {
                                    debug!(
                                        ?key,
                                        "parked permission request superseded by a new prompt"
                                    );
                                    let _ = tx.send(expired_event(&ev.harness, &key)).await;
                                }
                            }
                            if let Some(req_id) = ev.request_id.as_deref() {
                                if let Some(wh) = write_half_slot.take() {
                                    let key =
                                        PendingKey::new(ev.session_id.clone(), req_id.to_string());
                                    pending.park_call(key.clone(), wh, tool_call(&ev.payload));
                                    spawn_permission_sweeper(
                                        pending.clone(),
                                        tx.clone(),
                                        key,
                                        ev.harness.clone(),
                                        gc_after,
                                    );
                                }
                            }
                            let send_ok = tx.send(ev).await.is_ok();
                            // Fire-and-forget (no request_id): close the whole
                            // connection from the server side. Shell hooks use
                            // `nc -U` / `socat - UNIX-CONNECT` which, without
                            // `-N` / `-u`, keep the socket open after stdin
                            // EOF; the client only exits once the peer closes
                            // *both* halves. Dropping our write half alone
                            // leaves the connection half-open and the script
                            // hangs. Breaking out drops the read half too,
                            // closing the socket and letting the script exit.
                            if !has_request_id {
                                break;
                            }
                            if !send_ok {
                                break;
                            }
                        }
                        Err(e) => warn!(error=%e, raw=%line.trim(), "bad hook event"),
                    }
                    line.clear();
                }
                // Any writer still held here is freed on drop — which
                // closes the socket and makes the hook script's read
                // return EOF. This path fires when the script wrote
                // its request then immediately EOF'd its stdin (rare
                // but possible for buggy scripts).
                //
                // Deliberately NO parked-writer GC here: read-half EOF is
                // not proof the client stopped waiting (the socat fallback
                // half-closes immediately after sending — see
                // [`PERMISSION_GC_AFTER`]). Unanswered parked writers are
                // reaped by the per-request deadline sweeper instead.
                drop(write_half_slot);
            });
        }
    });
    Ok(EventSocketHandle {
        rx,
        path: path_owned,
        pending,
        _task: task,
    })
}

/// Per-request deadline sweeper: after `gc_after`, if the request is
/// *still parked* (never replied), drop its writer — closing the
/// connection, which is a no-op if the client already left — and emit the
/// synthetic [`PERMISSION_EXPIRED_EVENT`] so the app can clear per-request
/// UI state and re-arm the session's activity heuristic. A replied request
/// was removed from the registry by `reply()`, so `drop_key` returns false
/// and nothing is emitted. Best-effort: a full channel just loses the GC
/// signal, never blocks anything.
fn spawn_permission_sweeper(
    pending: PendingRequests,
    tx: mpsc::Sender<HookEvent>,
    key: PendingKey,
    harness: String,
    gc_after: std::time::Duration,
) {
    tokio::spawn(async move {
        tokio::time::sleep(gc_after).await;
        if !pending.drop_key(&key) {
            return;
        }
        debug!(
            ?key,
            "permission request expired unanswered; writer collected"
        );
        let _ = tx.send(expired_event(&harness, &key)).await;
    });
}

/// The synthetic [`PERMISSION_EXPIRED_EVENT`] for a parked request
/// collected without a reply — answered in the harness TUI, or swept at
/// the deadline.
fn expired_event(harness: &str, key: &PendingKey) -> HookEvent {
    HookEvent {
        harness: harness.to_string(),
        event: PERMISSION_EXPIRED_EVENT.to_string(),
        session_id: key.session_id.clone(),
        request_id: Some(key.request_id.clone()),
        source: Some("raum-socket".to_string()),
        reliability: None,
        payload: serde_json::Value::Null,
    }
}

/// Export the event socket path via `RAUM_EVENT_SOCK` so child processes
/// (harness agents launched under raum's control) inherit it and can write
/// hook events back to us.
///
/// Intended to be called once, very early, from the single-threaded startup
/// path before any harness is spawned. The Rust 2024 edition marks
/// [`std::env::set_var`] as `unsafe` purely to advertise the thread-safety
/// caveat; here the caller is expected to honor that contract.
#[allow(unsafe_code)]
pub fn set_env(handle: &EventSocketHandle) {
    // SAFETY: invoked at startup before other threads race on the environment,
    // and the value is borrowed for the duration of the call.
    unsafe {
        std::env::set_var(RAUM_EVENT_SOCK_ENV, handle.path.as_os_str());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tokio::io::AsyncWriteExt;
    use tokio::net::UnixStream;

    #[tokio::test]
    async fn set_env_exports_socket_path() {
        let dir = tempdir().unwrap();
        let sock_path = dir.path().join("events.sock");
        let handle = spawn_event_socket(&sock_path).unwrap();
        set_env(&handle);
        let got = std::env::var(RAUM_EVENT_SOCK_ENV).unwrap();
        assert_eq!(std::path::PathBuf::from(got), handle.path);
    }

    #[tokio::test]
    async fn delivers_parsed_hook_event_over_uds() {
        let dir = tempdir().unwrap();
        let sock_path = dir.path().join("events.sock");
        let mut handle = spawn_event_socket(&sock_path).unwrap();

        let mut client = UnixStream::connect(&sock_path).await.unwrap();
        client
            .write_all(
                b"{\"harness\":\"claude-code\",\"event\":\"Notification\",\"payload\":\"hi\"}\n",
            )
            .await
            .unwrap();
        client.flush().await.unwrap();
        drop(client);

        let ev = tokio::time::timeout(std::time::Duration::from_secs(2), handle.rx.recv())
            .await
            .expect("timed out waiting for hook event")
            .expect("channel closed before event arrived");
        assert_eq!(ev.harness, "claude-code");
        assert_eq!(ev.event, "Notification");
        assert_eq!(ev.payload, serde_json::Value::String("hi".to_string()));
        assert!(ev.session_id.is_none());
        assert!(ev.request_id.is_none());
    }

    #[tokio::test]
    async fn a_stop_carrying_a_long_final_reply_is_delivered() {
        // Claude Code and Codex put the agent's whole final reply into the
        // Stop payload; the old 64 KiB line cap dropped such a Stop entirely.
        let dir = tempdir().unwrap();
        let sock_path = dir.path().join("events.sock");
        let mut handle = spawn_event_socket(&sock_path).unwrap();

        let reply = "x".repeat(300 * 1024);
        let payload = serde_json::json!({ "last_assistant_message": reply }).to_string();
        let line = serde_json::json!({ "harness": "codex", "event": "Stop", "payload": payload });
        let mut client = UnixStream::connect(&sock_path).await.unwrap();
        client
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        client.flush().await.unwrap();
        drop(client);

        let ev = tokio::time::timeout(std::time::Duration::from_secs(2), handle.rx.recv())
            .await
            .expect("timed out waiting for hook event")
            .expect("channel closed before event arrived");
        assert_eq!(ev.event, "Stop");
        assert!(ev.payload.as_str().is_some_and(|p| p.len() > 300 * 1024));
    }

    #[tokio::test]
    async fn malformed_line_is_dropped_connection_stays_open() {
        let dir = tempdir().unwrap();
        let sock_path = dir.path().join("events.sock");
        let mut handle = spawn_event_socket(&sock_path).unwrap();

        let mut client = UnixStream::connect(&sock_path).await.unwrap();
        // A malformed JSON line, followed by a valid one on the same connection.
        client.write_all(b"this is not json\n").await.unwrap();
        client
            .write_all(b"{\"harness\":\"codex\",\"event\":\"Stop\",\"payload\":null}\n")
            .await
            .unwrap();
        client.flush().await.unwrap();
        drop(client);

        let ev = tokio::time::timeout(std::time::Duration::from_secs(2), handle.rx.recv())
            .await
            .expect("timed out waiting for hook event")
            .expect("channel closed before event arrived");
        assert_eq!(ev.harness, "codex");
        assert_eq!(ev.event, "Stop");
        assert_eq!(ev.payload, serde_json::Value::Null);
    }

    #[tokio::test]
    async fn permission_request_parks_writer_and_reply_delivers_decision() {
        let dir = tempdir().unwrap();
        let sock_path = dir.path().join("events.sock");
        let mut handle = spawn_event_socket(&sock_path).unwrap();

        let client = UnixStream::connect(&sock_path).await.unwrap();
        let (client_read, mut client_write) = client.into_split();

        // Send a PermissionRequest carrying both session_id and request_id.
        let raw = "{\"harness\":\"claude-code\",\"event\":\"PermissionRequest\",\
                   \"session_id\":\"raum-abc\",\"request_id\":\"req-1\",\"payload\":{}}\n";
        client_write.write_all(raw.as_bytes()).await.unwrap();
        client_write.flush().await.unwrap();

        // The event reaches the consumer.
        let ev = tokio::time::timeout(std::time::Duration::from_secs(2), handle.rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.request_id.as_deref(), Some("req-1"));
        assert_eq!(ev.session_id.as_deref(), Some("raum-abc"));

        // At least one request must be parked by now.
        // (spawn_event_socket's per-connection task runs concurrently;
        // give it a single yield to finish parking.)
        for _ in 0..50 {
            if !handle.pending.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(handle.pending.len(), 1);

        // Reply — expect the client to read a single decision line.
        let key = PendingKey::new(Some("raum-abc".into()), "req-1");
        handle.pending.reply(&key, "allow").await.unwrap();

        let mut reader = tokio::io::BufReader::new(client_read);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(line.trim(), "allow");

        // Registry emptied after reply.
        assert!(handle.pending.is_empty());
    }

    #[test]
    fn is_peer_gone_classifies_post_read_close_kinds() {
        use std::io::ErrorKind;
        // A client that read its decision then closed (macOS `ENOTCONN`,
        // Linux `EPIPE`) has still received the reply — shutdown swallows
        // these so `reply()` reports success instead of a spurious flake.
        assert!(is_peer_gone(ErrorKind::NotConnected));
        assert!(is_peer_gone(ErrorKind::BrokenPipe));
        // Genuine failures must still surface.
        assert!(!is_peer_gone(ErrorKind::PermissionDenied));
        assert!(!is_peer_gone(ErrorKind::ConnectionRefused));
        assert!(!is_peer_gone(ErrorKind::Other));
    }

    #[tokio::test]
    async fn reply_unknown_request_errors() {
        let dir = tempdir().unwrap();
        let sock_path = dir.path().join("events.sock");
        let handle = spawn_event_socket(&sock_path).unwrap();
        let key = PendingKey::new(Some("raum-abc".into()), "nope");
        let err = handle.pending.reply(&key, "allow").await.unwrap_err();
        assert!(matches!(err, ReplyError::UnknownRequest(_, _)));
    }

    #[tokio::test]
    async fn reply_falls_back_to_session_less_key() {
        // Pre-Phase-2 hook scripts that do not export session_id still
        // park their writer with session_id=None. A caller replying with
        // a session_id should still find them.
        let dir = tempdir().unwrap();
        let sock_path = dir.path().join("events.sock");
        let mut handle = spawn_event_socket(&sock_path).unwrap();

        let client = UnixStream::connect(&sock_path).await.unwrap();
        let (client_read, mut client_write) = client.into_split();
        let raw = b"{\"harness\":\"claude-code\",\"event\":\"PermissionRequest\",\
                    \"request_id\":\"legacy\",\"payload\":{}}\n";
        client_write.write_all(raw).await.unwrap();
        client_write.flush().await.unwrap();

        let _ev = tokio::time::timeout(std::time::Duration::from_secs(2), handle.rx.recv())
            .await
            .unwrap()
            .unwrap();
        for _ in 0..50 {
            if !handle.pending.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        let key = PendingKey::new(Some("raum-new".into()), "legacy");
        handle.pending.reply(&key, "deny").await.unwrap();

        let mut reader = tokio::io::BufReader::new(client_read);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(line.trim(), "deny");
    }

    /// Claude Code runs matching hooks in parallel (parallel tool calls,
    /// background subagents, in-process teammates), all under one
    /// `RAUM_SESSION`. A newer request must not collect an older one.
    #[tokio::test]
    async fn concurrent_requests_for_one_session_both_stay_parked() {
        let dir = tempdir().unwrap();
        let sock_path = dir.path().join("events.sock");
        let mut handle = spawn_event_socket(&sock_path).unwrap();

        let mut clients = Vec::new();
        for rid in ["req-a", "req-b"] {
            let mut client = UnixStream::connect(&sock_path).await.unwrap();
            let raw = format!(
                "{{\"harness\":\"claude-code\",\"event\":\"PermissionRequest\",\
                 \"session_id\":\"raum-s\",\"request_id\":\"{rid}\",\"payload\":{{}}}}\n"
            );
            client.write_all(raw.as_bytes()).await.unwrap();
            client.flush().await.unwrap();
            let ev = tokio::time::timeout(std::time::Duration::from_secs(2), handle.rx.recv())
                .await
                .expect("timed out")
                .expect("closed");
            assert_eq!(ev.event, "PermissionRequest");
            clients.push(client);
        }
        for _ in 0..50 {
            if handle.pending.len() == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(handle.pending.len(), 2, "second request evicted the first");
        assert_eq!(handle.pending.parked_for_session("raum-s"), 2);
        assert_eq!(handle.pending.parked_for_session("raum-other"), 0);

        // Both are still answerable, in either order.
        for (i, rid) in ["req-b", "req-a"].into_iter().enumerate() {
            let key = PendingKey::new(Some("raum-s".into()), rid);
            handle.pending.reply(&key, "allow").await.unwrap();
            assert_eq!(handle.pending.parked_for_session("raum-s"), 1 - i);
            let client = &mut clients[1 - i];
            let mut buf = String::new();
            BufReader::new(client).read_line(&mut buf).await.unwrap();
            assert_eq!(buf.trim(), "allow");
        }
        assert!(handle.pending.is_empty());
    }

    /// The user answered request B in Claude Code's own dialog. Claude Code
    /// leaves the hook running, so the only proof is the `PostToolUse` for
    /// the same tool call: B is evicted (expiry emitted BEFORE the
    /// PostToolUse is forwarded), sibling A and another session stay parked.
    #[tokio::test]
    async fn post_tool_use_evicts_the_matching_parked_request() {
        let dir = tempdir().unwrap();
        let sock_path = dir.path().join("events.sock");
        let mut handle =
            spawn_event_socket_with_gc(&sock_path, std::time::Duration::from_secs(60)).unwrap();

        async fn send(sock_path: &Path, raw: &str) -> UnixStream {
            let mut client = UnixStream::connect(sock_path).await.unwrap();
            client.write_all(raw.as_bytes()).await.unwrap();
            client.flush().await.unwrap();
            client
        }
        async fn recv(handle: &mut EventSocketHandle) -> HookEvent {
            tokio::time::timeout(std::time::Duration::from_secs(2), handle.rx.recv())
                .await
                .expect("timed out waiting for event")
                .expect("channel closed")
        }
        // Payload as the python dispatcher sends it: a JSON *string*.
        fn req(sid: &str, rid: &str, cmd: &str) -> String {
            let payload = serde_json::json!({
                "tool_name": "Bash",
                "tool_input": { "command": cmd, "description": "d" },
            })
            .to_string();
            serde_json::json!({
                "harness": "claude-code", "event": "PermissionRequest",
                "session_id": sid, "request_id": rid, "payload": payload,
            })
            .to_string()
                + "\n"
        }

        let _a = send(&sock_path, &req("raum-s", "req-a", "ls")).await;
        assert_eq!(recv(&mut handle).await.request_id.as_deref(), Some("req-a"));
        let _b = send(&sock_path, &req("raum-s", "req-b", "rm x")).await;
        assert_eq!(recv(&mut handle).await.request_id.as_deref(), Some("req-b"));
        let _o = send(&sock_path, &req("raum-other", "req-o", "rm x")).await;
        assert_eq!(recv(&mut handle).await.request_id.as_deref(), Some("req-o"));
        for _ in 0..50 {
            if handle.pending.len() == 3 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(handle.pending.len(), 3);

        // Key order differs from the request's — matching is structural.
        let post = serde_json::json!({
            "harness": "claude-code", "event": "PostToolUse", "session_id": "raum-s",
            "payload": {
                "tool_name": "Bash",
                "tool_input": { "description": "d", "command": "rm x" },
                "tool_response": "ok",
            },
        })
        .to_string()
            + "\n";
        let _p = send(&sock_path, &post).await;
        let expiry = recv(&mut handle).await;
        assert_eq!(expiry.event, PERMISSION_EXPIRED_EVENT);
        assert_eq!(expiry.session_id.as_deref(), Some("raum-s"));
        assert_eq!(expiry.request_id.as_deref(), Some("req-b"));
        assert_eq!(recv(&mut handle).await.event, "PostToolUse");
        assert_eq!(handle.pending.len(), 2);
        assert!(
            handle
                .pending
                .drop_key(&PendingKey::new(Some("raum-s".into()), "req-a"))
        );
        assert!(
            handle
                .pending
                .drop_key(&PendingKey::new(Some("raum-other".into()), "req-o"))
        );

        // A PostToolUse with no parked match is forwarded, nothing emitted.
        let _p2 = send(&sock_path, &post).await;
        assert_eq!(recv(&mut handle).await.event, "PostToolUse");
        assert!(handle.pending.is_empty());
    }

    /// Two ways a TUI answer shows up besides a clean `PostToolUse`: the
    /// allowed call failed (`PostToolUseFailure`), or the prompt was denied
    /// and the user typed a new prompt (`UserPromptSubmit`, which clears
    /// every parked request of that session and no other).
    #[tokio::test]
    async fn failed_tool_and_new_prompt_evict_parked_requests() {
        let dir = tempdir().unwrap();
        let sock_path = dir.path().join("events.sock");
        let mut handle =
            spawn_event_socket_with_gc(&sock_path, std::time::Duration::from_secs(60)).unwrap();

        async fn send(sock_path: &Path, raw: String) -> UnixStream {
            let mut client = UnixStream::connect(sock_path).await.unwrap();
            client.write_all(raw.as_bytes()).await.unwrap();
            client.flush().await.unwrap();
            client
        }
        async fn recv(handle: &mut EventSocketHandle) -> HookEvent {
            tokio::time::timeout(std::time::Duration::from_secs(2), handle.rx.recv())
                .await
                .expect("timed out waiting for event")
                .expect("channel closed")
        }
        fn req(sid: &str, rid: &str, cmd: &str) -> String {
            serde_json::json!({
                "harness": "claude-code", "event": "PermissionRequest",
                "session_id": sid, "request_id": rid,
                "payload": { "tool_name": "Bash", "tool_input": { "command": cmd } },
            })
            .to_string()
                + "\n"
        }

        let mut clients = Vec::new();
        for (sid, rid, cmd) in [
            ("raum-s", "req-a", "false"),
            ("raum-s", "req-b", "ls"),
            ("raum-s", "req-c", "pwd"),
            ("raum-other", "req-o", "ls"),
        ] {
            clients.push(send(&sock_path, req(sid, rid, cmd)).await);
            assert_eq!(recv(&mut handle).await.request_id.as_deref(), Some(rid));
        }
        for _ in 0..50 {
            if handle.pending.len() == 4 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(handle.pending.len(), 4);

        let failure = serde_json::json!({
            "harness": "claude-code", "event": "PostToolUseFailure", "session_id": "raum-s",
            "payload": {
                "tool_name": "Bash", "tool_input": { "command": "false" }, "error": "exit 1",
            },
        })
        .to_string()
            + "\n";
        clients.push(send(&sock_path, failure).await);
        let expiry = recv(&mut handle).await;
        assert_eq!(expiry.event, PERMISSION_EXPIRED_EVENT);
        assert_eq!(expiry.request_id.as_deref(), Some("req-a"));
        assert_eq!(recv(&mut handle).await.event, "PostToolUseFailure");

        let prompt = serde_json::json!({
            "harness": "claude-code", "event": "UserPromptSubmit", "session_id": "raum-s",
            "payload": { "prompt": "do something else" },
        })
        .to_string()
            + "\n";
        clients.push(send(&sock_path, prompt).await);
        // Oldest first, and ahead of the event that superseded them.
        for rid in ["req-b", "req-c"] {
            let expiry = recv(&mut handle).await;
            assert_eq!(expiry.event, PERMISSION_EXPIRED_EVENT);
            assert_eq!(expiry.session_id.as_deref(), Some("raum-s"));
            assert_eq!(expiry.request_id.as_deref(), Some(rid));
        }
        assert_eq!(recv(&mut handle).await.event, "UserPromptSubmit");
        assert_eq!(handle.pending.parked_for_session("raum-s"), 0);
        assert_eq!(handle.pending.parked_for_session("raum-other"), 1);
    }

    #[tokio::test]
    async fn drop_session_evicts_only_matching_session() {
        // Park directly to exercise `drop_session` on a mixed set.
        let pending = PendingRequests::new();
        let mut keep_alive = Vec::new();
        for (sid, rid) in [
            (Some("a"), "r1"),
            (Some("a"), "r2"),
            (Some("b"), "r3"),
            (None, "legacy"),
        ] {
            let (server, client) = UnixStream::pair().unwrap();
            let (_r, w) = server.into_split();
            pending.park(PendingKey::new(sid.map(str::to_string), rid), w);
            keep_alive.push(client);
        }
        assert_eq!(pending.len(), 4);

        let evicted = pending.drop_session("a");
        assert_eq!(evicted, 2);
        assert_eq!(pending.len(), 2);

        // Session "b" and the legacy session-less entry survive.
        assert!(pending.drop_key(&PendingKey::new(Some("b".into()), "r3")));
        assert!(pending.drop_key(&PendingKey::new(None, "legacy")));
        assert!(pending.is_empty());
    }

    #[tokio::test]
    async fn expired_permission_request_collects_writer_and_emits_expiry() {
        let dir = tempdir().unwrap();
        let sock_path = dir.path().join("events.sock");
        // Short explicit deadline: this test IS the expiry path.
        let mut handle =
            spawn_event_socket_with_gc(&sock_path, std::time::Duration::from_millis(200)).unwrap();

        let client = UnixStream::connect(&sock_path).await.unwrap();
        let (client_read, mut client_write) = client.into_split();
        let raw = "{\"harness\":\"claude-code\",\"event\":\"PermissionRequest\",\
                   \"session_id\":\"raum-exp\",\"request_id\":\"req-exp\",\"payload\":{}}\n";
        client_write.write_all(raw.as_bytes()).await.unwrap();
        client_write.flush().await.unwrap();

        let ev = tokio::time::timeout(std::time::Duration::from_secs(2), handle.rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.event, "PermissionRequest");
        for _ in 0..50 {
            if !handle.pending.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(handle.pending.len(), 1);

        // Client goes away without ever receiving a reply — the hook script
        // hit its timeout and exited. After the sweeper deadline the parked
        // writer must be collected and the synthetic expiry emitted with
        // the same ids. Note the trigger is the DEADLINE, not the
        // disconnect — the disconnect alone must do nothing (see the
        // half-close test below).
        drop(client_read);
        drop(client_write);

        let expiry = tokio::time::timeout(std::time::Duration::from_secs(2), handle.rx.recv())
            .await
            .expect("timed out waiting for expiry event")
            .expect("channel closed before expiry arrived");
        assert_eq!(expiry.event, PERMISSION_EXPIRED_EVENT);
        assert_eq!(expiry.harness, "claude-code");
        assert_eq!(expiry.session_id.as_deref(), Some("raum-exp"));
        assert_eq!(expiry.request_id.as_deref(), Some("req-exp"));
        assert_eq!(expiry.source.as_deref(), Some("raum-socket"));
        assert!(handle.pending.is_empty());
    }

    #[tokio::test]
    async fn replied_permission_request_emits_no_expiry() {
        let dir = tempdir().unwrap();
        let sock_path = dir.path().join("events.sock");
        // Deadline long enough that the reply below always lands first
        // (park + poll can take a few hundred ms on a loaded runner), but
        // short enough that the quiet window can span it and prove the
        // sweeper found nothing.
        let gc_after = std::time::Duration::from_secs(1);
        let mut handle = spawn_event_socket_with_gc(&sock_path, gc_after).unwrap();

        let client = UnixStream::connect(&sock_path).await.unwrap();
        let (client_read, mut client_write) = client.into_split();
        let raw = "{\"harness\":\"claude-code\",\"event\":\"PermissionRequest\",\
                   \"session_id\":\"raum-ok\",\"request_id\":\"req-ok\",\"payload\":{}}\n";
        client_write.write_all(raw.as_bytes()).await.unwrap();
        client_write.flush().await.unwrap();

        let _ev = tokio::time::timeout(std::time::Duration::from_secs(2), handle.rx.recv())
            .await
            .unwrap()
            .unwrap();
        for _ in 0..50 {
            if !handle.pending.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        let key = PendingKey::new(Some("raum-ok".into()), "req-ok");
        handle.pending.reply(&key, "allow").await.unwrap();

        // The client reads its decision and closes normally.
        let mut reader = tokio::io::BufReader::new(client_read);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(line.trim(), "allow");
        drop(reader);
        drop(client_write);

        // An answered request must NOT produce an expiry event. The quiet
        // window deliberately spans the sweeper deadline, so this proves
        // the sweeper found nothing — not merely that the expiry hadn't
        // fired yet.
        let quiet = tokio::time::timeout(gc_after * 3, handle.rx.recv()).await;
        assert!(quiet.is_err(), "no event expected after a replied request");
        assert!(handle.pending.is_empty());
    }

    /// Regression test for the socat fallback: `printf … | socat -T - …`
    /// half-closes the socket's write side as soon as its stdin drains, so
    /// the server sees read-EOF milliseconds after the request while the
    /// client is still blocked reading its decision. The parked writer must
    /// survive that EOF — a reply landing before the sweeper deadline still
    /// has to reach the client.
    #[tokio::test]
    async fn half_closed_client_still_receives_reply() {
        let dir = tempdir().unwrap();
        let sock_path = dir.path().join("events.sock");
        // Long deadline: the writer must provably stay parked across the
        // read-EOF and the poll window below without sweeper interference.
        let mut handle =
            spawn_event_socket_with_gc(&sock_path, std::time::Duration::from_secs(60)).unwrap();

        let client = UnixStream::connect(&sock_path).await.unwrap();
        let (client_read, mut client_write) = client.into_split();
        let raw = "{\"harness\":\"claude-code\",\"event\":\"PermissionRequest\",\
                   \"session_id\":\"raum-socat\",\"request_id\":\"req-socat\",\"payload\":{}}\n";
        client_write.write_all(raw.as_bytes()).await.unwrap();
        client_write.flush().await.unwrap();
        // socat's stdin-EOF: write side closes, read side keeps waiting.
        drop(client_write);

        let _ev = tokio::time::timeout(std::time::Duration::from_secs(2), handle.rx.recv())
            .await
            .unwrap()
            .unwrap();
        for _ in 0..50 {
            if !handle.pending.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            handle.pending.len(),
            1,
            "writer must stay parked across read-EOF"
        );

        let key = PendingKey::new(Some("raum-socat".into()), "req-socat");
        handle.pending.reply(&key, "allow").await.unwrap();

        let mut reader = tokio::io::BufReader::new(client_read);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(line.trim(), "allow");
        assert!(handle.pending.is_empty());
    }

    #[test]
    fn pending_key_equality_and_hash() {
        use std::collections::HashSet;
        let mut set = HashSet::new();
        set.insert(PendingKey::new(Some("s".into()), "r"));
        assert!(set.contains(&PendingKey::new(Some("s".into()), "r")));
        assert!(!set.contains(&PendingKey::new(Some("s".into()), "other")));
    }
}
