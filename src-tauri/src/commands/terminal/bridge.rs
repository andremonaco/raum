//! tmux client bridge + pane-death monitor + pane-context watcher. The shared
//! "open a control-mode tmux client and start streaming" plumbing used by
//! both `terminal_spawn` and `terminal_reattach`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use raum_core::AgentKind;
use raum_core::harness::codex::{Osc9Parser, classify_osc9_payload};
use raum_core::harness::{NotificationKind, Reliability};
use raum_tmux::{ControlBridgeHandle, TmuxError, TmuxManager, attach_lead_via_control};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::commands::agent::cleanup_harness_session;
use crate::state::AppHandleState;

use super::entry::{
    PaneContextPayload, TerminalEntry, emit_agent_session_removed,
    emit_terminal_pane_context_changed, emit_terminal_session_removed,
    emit_terminal_session_upserted, shutdown_removed_entry,
};
use super::helpers::{SessionActivityMap, now_unix_secs};
use super::{PANE_CONTEXT_DEBOUNCE_MS, PANE_CONTEXT_IDLE_REFRESH_MS};

pub(super) fn forward_codex_osc9_event(
    session_id: &str,
    channel_tx: &mpsc::Sender<raum_hooks::HookEvent>,
    kind: NotificationKind,
    payload: String,
) {
    let wire = raum_hooks::HookEvent {
        harness: "codex".into(),
        event: kind.wire_event_name().into(),
        session_id: Some(session_id.to_string()),
        request_id: None,
        source: Some("osc9".into()),
        reliability: Some(Reliability::EventDriven.label().into()),
        payload: serde_json::Value::String(payload),
    };
    if let Err(err) = channel_tx.try_send(wire) {
        tracing::warn!(
            session_id = %session_id,
            error = %err,
            "terminal: dropping Codex OSC 9 event",
        );
    }
}

pub(super) fn should_emit_pane_context_change(
    previous: Option<&PaneContextPayload>,
    next: &PaneContextPayload,
) -> bool {
    previous != Some(next)
}

pub(super) fn spawn_pane_context_monitor<R: Runtime>(
    app: AppHandle<R>,
    tmux: Arc<TmuxManager>,
    session_id: String,
) -> (tokio::sync::mpsc::Sender<()>, JoinHandle<()>) {
    let (dirty_tx, mut dirty_rx) = tokio::sync::mpsc::channel::<()>(1);
    let task = tokio::spawn(async move {
        let mut last_emitted: Option<PaneContextPayload> = None;
        let mut idle_tick = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_millis(PANE_CONTEXT_IDLE_REFRESH_MS),
            Duration::from_millis(PANE_CONTEXT_IDLE_REFRESH_MS),
        );
        idle_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                maybe_dirty = dirty_rx.recv() => {
                    if maybe_dirty.is_none() {
                        break;
                    }

                    let debounce_deadline =
                        tokio::time::Instant::now() + Duration::from_millis(PANE_CONTEXT_DEBOUNCE_MS);
                    let delay = tokio::time::sleep_until(debounce_deadline);
                    tokio::pin!(delay);
                    loop {
                        tokio::select! {
                            maybe_more = dirty_rx.recv() => {
                                if maybe_more.is_none() {
                                    return;
                                }
                                delay.as_mut().reset(
                                    tokio::time::Instant::now()
                                        + Duration::from_millis(PANE_CONTEXT_DEBOUNCE_MS),
                                );
                            }
                            _ = &mut delay => break,
                        }
                    }
                }
                _ = idle_tick.tick() => {}
            }

            let fetch_tmux = tmux.clone();
            let fetch_session_id = session_id.clone();
            let fetched =
                tokio::task::spawn_blocking(move || fetch_tmux.pane_context(&fetch_session_id))
                    .await;
            let Ok(Ok(ctx)) = fetched else {
                continue;
            };
            let next = PaneContextPayload::from(ctx);
            if !should_emit_pane_context_change(last_emitted.as_ref(), &next) {
                continue;
            }
            emit_terminal_pane_context_changed(&app, &session_id, next.clone());
            last_emitted = Some(next);
        }
    });
    (dirty_tx, task)
}

/// How long a reattach waits for a routed session's new native terminal to
/// report its size (a parked pane being shown again) before it opens at the
/// size it was given instead.
const NATIVE_SIZE_WAIT: Duration = Duration::from_millis(250);

/// The size a bridge for `session_id` opens at: the native terminal's last
/// reported size while the native grid draws the session, else the caller's
/// size. Opening at the caller's guess would resize tmux to it, and the seed
/// would size it back — a wrong-size frame between. `None` (no terminal size,
/// none given: a pane that was never laid out): tmux keeps the size it has.
pub(super) fn bridge_open_size(session_id: &str, size: Option<(u16, u16)>) -> Option<(u16, u16)> {
    crate::native_term::bridge_size(session_id)
        .map(|(c, r)| super::helpers::clamp_pty_dims(u32::from(c), u32::from(r)))
        .or(size)
}

/// The native terminal's size for `session_id` (see [`bridge_open_size`]),
/// waiting up to [`NATIVE_SIZE_WAIT`] when the grid routes the session but
/// its terminal has not reported a size yet. `None`: the caller's size
/// applies.
pub(super) async fn native_open_size(session_id: &str) -> Option<(u16, u16)> {
    crate::native_term::bridge_size_soon(session_id, NATIVE_SIZE_WAIT)
        .await
        .map(|(c, r)| super::helpers::clamp_pty_dims(u32::from(c), u32::from(r)))
}

/// Open a control-mode `tmux -C attach-session` client (see
/// [`raum_tmux::control`]). Does NOT touch [`super::registry::TerminalRegistry`] —
/// the caller decides whether the returned handles become a fresh entry
/// (insert) or replace the live fields of an existing one
/// ([`super::registry::TerminalRegistry::replace_bridge`]). Shared between
/// [`super::spawn::terminal_spawn`] and [`super::reattach::terminal_reattach`].
///
/// Every chunk the client delivers stamps the session's activity, feeds
/// Codex's OSC 9 parser and the pane-context watcher, reports
/// `output-activity` to the web, and goes to the session's native terminal
/// while the grid draws it — and nowhere else.
#[allow(clippy::too_many_arguments)]
pub(super) async fn open_bridge_and_monitor<R: Runtime>(
    app: AppHandle<R>,
    tmux: Arc<TmuxManager>,
    session_id: String,
    kind: AgentKind,
    size: Option<(u16, u16)>,
    session_activity: SessionActivityMap,
    channel_event_tx: Option<mpsc::Sender<raum_hooks::HookEvent>>,
    pane_context_dirty_tx: Option<tokio::sync::mpsc::Sender<()>>,
) -> Result<(ControlBridgeHandle, Arc<AtomicBool>), String> {
    // A session the native grid draws opens at its native terminal's size;
    // the seed this bridge queues (`native_term::slot`) still resizes tmux
    // to that terminal, as a safety net.
    let size = bridge_open_size(&session_id, size);
    let bridge_output_cancelled = Arc::new(AtomicBool::new(false));
    let output_cancel_for_data = bridge_output_cancelled.clone();
    let data_app = app.clone();
    let exit_app = app.clone();
    let exit_id = session_id.clone();
    // Resolve the session's activity slot ONCE. The data callback below then
    // stamps it with a single relaxed atomic store — no map lock, no String
    // clone per output chunk.
    let activity_for_data = session_activity.slot(&session_id);
    let activity_session_id = session_id.clone();
    // When this bridge last told the web about output (`output-activity`).
    let activity_reported = AtomicU64::new(0);
    // A session drawn by the native grid gets its bytes directly (`native_term.rs`).
    let native_view = crate::native_term::slot(&session_id);
    let mut osc9_parser = (kind == AgentKind::Codex).then(Osc9Parser::new);
    let pane_context_dirty_for_data = pane_context_dirty_tx;

    // Sync the tmux window to the size the bridge opens at. With
    // `window-size manual` per session, tmux only resizes on explicit
    // `resize-window`; on reattach (or the first attach for a brand-new
    // session that we just created with a different `-x -y`) the window can
    // be stale. Fire-and-forget — the terminal's next size report corrects a
    // failure. No size known: leave tmux's as it is.
    if let Some((cols, rows)) = size {
        let tmux_for_sync = tmux.clone();
        let id_for_sync = session_id.clone();
        let _ = tokio::task::spawn_blocking(move || {
            tmux_for_sync.resize(&id_for_sync, u32::from(cols), u32::from(rows))
        })
        .await;
    }
    // The attach paint's depth (`attach_lead_via_control`): one screen; with no
    // size known, the visible screen alone.
    let rows = size.map_or(1, |(_, rows)| rows);

    let mgr_for_attach = tmux.clone();
    let id_for_attach = session_id.clone();
    let bridge = tokio::task::spawn_blocking(move || {
        let on_data: raum_tmux::DataSink = Box::new(move |bytes| {
            if output_cancel_for_data.load(Ordering::SeqCst) {
                return false;
            }
            if let (Some(parser), Some(tx)) = (osc9_parser.as_mut(), channel_event_tx.as_ref()) {
                for payload in parser.feed(&bytes) {
                    if let Some(kind) = classify_osc9_payload(&payload) {
                        forward_codex_osc9_event(&activity_session_id, tx, kind, payload);
                    }
                }
            }
            // Tap the output stream so the silence-heuristic tick
            // (commands::agent::spawn_silence_tick) can flip a
            // `Working` machine to `Waiting` after the coalesced
            // stream goes quiet, even when hooks never fire.
            activity_for_data.touch();
            if let Some(tx) = pane_context_dirty_for_data.as_ref() {
                let _ = tx.try_send(());
            }
            // Routed or not: a parked pane's session that prints is busy too
            // (auto-dock reads this).
            crate::native_term::report_output_activity(
                &data_app,
                &activity_session_id,
                &activity_reported,
            );
            // The native terminal drawing the session gets the bytes. A
            // session the grid does not draw (parked, its tab closing) has
            // no terminal: the bytes are dropped, and its terminal is seeded
            // from tmux when it is drawn again.
            let native_route = native_view.load(Ordering::Relaxed);
            if native_route != 0 {
                crate::native_term::feed(native_route, &bytes);
            }
            true
        });
        let on_exit: raum_tmux::ExitSink = Box::new(move |exit_code| {
            // Attached client exited unexpectedly — the bridge wasn't
            // silenced via `shutdown_silent`, so this is an outer tmux-client
            // failure, not proof that the inner shell or harness exited.
            // Keep this distinct from `terminal:process-exited`; the
            // frontend can reattach this pane in place when the tmux session
            // is still alive.
            let _ = exit_app.emit(
                "terminal:bridge-lost",
                serde_json::json!({ "sessionId": &exit_id, "exitCode": exit_code }),
            );
        });
        // Stream the session's lead pane, never a helper pane a tool split
        // into raum's window and made active. Unknown (tmux did not answer)
        // falls back to the active pane; the attach reports what is wrong.
        let lead = mgr_for_attach.lead_pane(&id_for_attach).ok().flatten();
        attach_lead_via_control(
            &mgr_for_attach,
            &id_for_attach,
            lead.as_deref(),
            rows,
            on_data,
            on_exit,
        )
        .map_err(|e| format!("control attach: {e}"))
    })
    .await
    .map_err(|e| format!("spawn_blocking join: {e}"))??;

    Ok((bridge, bridge_output_cancelled))
}

/// Pane-death monitor: polls tmux every 300 ms for natural process exit so we
/// can emit `terminal:process-exited` even when the attached client is still
/// happily rendering an empty pane (remain-on-exit). Aborted by `terminal_kill`
/// so an explicit close never fires a spurious overlay.
///
/// One of these runs per live pane, so the probe is
/// [`TmuxManager::check_pane_dead_polled`] — a shared, briefly-cached
/// `list-panes -a` — rather than a per-session `display-message` fork on every
/// tick from every pane.
///
/// ponytail: still one task per pane on its own timer, just sharing a cached
/// listing — so it is ~1–2 tmux forks per 300 ms regardless of pane count, not
/// zero. The real fix is `%pane-died`/`%exit` off the control-mode connection
/// the bridge already holds, which drops both the polling and the forks; that
/// is a transport-layer change and deliberately out of scope here.
pub(super) fn spawn_pane_death_monitor<R: Runtime>(
    app: AppHandle<R>,
    tmux: Arc<TmuxManager>,
    session_id: String,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let id = session_id.clone();
            let tmux_for_check = tmux.clone();
            match tokio::task::spawn_blocking(move || tmux_for_check.check_pane_dead_polled(&id))
                .await
            {
                Ok(Ok(Some(exit_code))) => {
                    let _ = app.emit(
                        "terminal:process-exited",
                        serde_json::json!({ "sessionId": &session_id, "exitCode": exit_code }),
                    );
                    let id2 = session_id.clone();
                    let tmux_for_kill = tmux.clone();
                    let _ =
                        tokio::task::spawn_blocking(move || tmux_for_kill.kill_session(&id2)).await;
                    let state: tauri::State<'_, AppHandleState> = app.state();
                    let removed = match state.terminals.lock() {
                        Ok(mut reg) => reg.remove(&session_id),
                        Err(e) => {
                            tracing::warn!(
                                session_id = %session_id,
                                error = %e,
                                "terminal monitor: terminals lock poisoned during cleanup"
                            );
                            None
                        }
                    };
                    if let Some(entry) = removed {
                        shutdown_removed_entry(entry, false);
                    }
                    cleanup_harness_session(&state, &session_id);
                    super::kill::delete_snapshot(&session_id).await;
                    emit_terminal_session_removed(&app, &session_id);
                    emit_agent_session_removed(&app, &session_id);
                    break;
                }
                Ok(Ok(None)) => { /* pane still alive — keep polling */ }
                // tmux did not answer in time, or could not even be started
                // (fork/exec failed under process pressure): nothing is known
                // about the pane, so keep watching it rather than give it up
                // — a monitor that leaves never reports the pane's exit.
                Ok(Err(e)) if monitor_keeps_watching(&e) => {}
                _ => break, // session killed externally (terminal_kill)
            }
        }
    })
}

/// Whether a failed pane-death probe leaves the pane's state unknown (the
/// monitor keeps polling) rather than saying the session is gone (it stops):
/// a timeout, or a tmux client that could not be run at all.
pub(super) fn monitor_keeps_watching(error: &TmuxError) -> bool {
    error.is_timeout() || matches!(error, TmuxError::Io(_))
}

/// `terminal_spawn` path: open a bridge + monitor and insert a fresh
/// entry into the registry. See [`open_bridge_and_monitor`] for the
/// shared bridge setup.
#[allow(clippy::too_many_arguments)]
pub(super) async fn attach_pipeline<R: Runtime>(
    app: AppHandle<R>,
    state: &AppHandleState,
    session_id: String,
    kind: AgentKind,
    project_slug: Option<String>,
    worktree_id: Option<String>,
    tmux: Arc<TmuxManager>,
    size: Option<(u16, u16)>,
    start_monitor: bool,
) -> Result<(), String> {
    let app_handle = app.clone();
    let (pane_context_dirty_tx, context_task) = if matches!(kind, AgentKind::Shell) {
        (None, None)
    } else {
        let (dirty_tx, task) =
            spawn_pane_context_monitor(app.clone(), tmux.clone(), session_id.clone());
        (Some(dirty_tx), Some(task))
    };
    let (bridge, bridge_output_cancelled) = open_bridge_and_monitor(
        app,
        tmux.clone(),
        session_id.clone(),
        kind,
        size,
        state.session_activity.clone(),
        state.channel_event_tx.lock().ok().and_then(|g| g.clone()),
        pane_context_dirty_tx,
    )
    .await
    .inspect_err(|_| {
        if let Some(task) = context_task.as_ref() {
            task.abort();
        }
    })?;

    let monitor_task = start_monitor
        .then(|| spawn_pane_death_monitor(app_handle.clone(), tmux, session_id.clone()));
    let entry = TerminalEntry {
        session_id: session_id.clone(),
        project_slug,
        worktree_id,
        kind,
        created_unix: now_unix_secs(),
        bridge,
        bridge_output_cancelled,
        monitor_task,
        context_task,
    };
    let item = entry.list_item();

    {
        let mut reg = state
            .terminals
            .lock()
            .map_err(|e| format!("terminals lock: {e}"))?;
        reg.insert(entry);
    }
    emit_terminal_session_upserted(&app_handle, &item);

    tracing::info!(session_id = %session_id, ?size, "attach_pipeline: bridge ready");

    Ok(())
}
