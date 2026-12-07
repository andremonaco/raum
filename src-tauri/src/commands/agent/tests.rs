#![allow(deprecated)]

use raum_core::agent::{AgentAdapter, AgentKind, SessionId};
use raum_core::agent_state::{AgentStateMachine, HookEvent as CoreHookEvent};
use raum_hooks::HookEvent;

use super::persistence::seed_session_activity_for_persisted_state;
use super::registry::AgentRegistry;
use super::runtime::{
    agent_kind_from_wire, build_permission_notification_event, codex_notify_thread_id,
    settle_prompt_author, unverified_turn_end_applies,
};

/// A Codex turn end raum cannot tie to the pane's thread (its rollout lives
/// under a `CODEX_HOME` the app does not see) ends the pane's turn only when
/// the pane shows no running turn and no dialog.
#[test]
fn unverified_codex_turn_end_follows_the_screen() {
    let rules = raum_core::harness::screen::ScreenRules::builtin(AgentKind::Codex).unwrap();
    let applies = |title: &str, text: &str| unverified_turn_end_applies(&rules.read(title, text));
    // The pane's own turn is over: the composer is at rest.
    assert!(applies("host.local", "› Ask Codex to do anything\n"));
    // Its turn still runs, so a background thread finished.
    assert!(!applies(
        "host.local",
        "• Working (1m 53s • esc to interrupt)\n\n› \n"
    ));
    assert!(!applies("⠹ raum", "› \n"));
    // A dialog is waiting for the user.
    assert!(!applies("Action Required · raum", "anything"));
}

#[test]
fn legacy_codex_completion_must_match_the_bound_thread() {
    let main = "00000000-0000-4000-8000-000000000001";
    let auxiliary = "00000000-0000-4000-8000-000000000002";
    let payload = serde_json::json!({"type": "agent-turn-complete", "thread-id": main});
    assert_eq!(
        codex_notify_thread_id(&payload, Some(main)).as_deref(),
        Some(main)
    );
    assert_eq!(codex_notify_thread_id(&payload, Some(auxiliary)), None);
    assert_eq!(
        codex_notify_thread_id(&payload, None).as_deref(),
        Some(main)
    );
    assert_eq!(
        codex_notify_thread_id(&serde_json::json!({}), Some(main)),
        None
    );
}

#[test]
fn registry_lists_three_adapters_by_default() {
    let r = AgentRegistry::with_defaults();
    let list = r.list();
    assert_eq!(list.len(), 3);
    assert!(list.iter().all(|i| i.session_id.is_none()));
}

#[test]
fn registry_finds_adapter_by_kind() {
    let r = AgentRegistry::with_defaults();
    assert!(r.find_adapter(AgentKind::ClaudeCode).is_some());
    assert!(r.find_adapter(AgentKind::OpenCode).is_some());
    assert!(r.find_adapter(AgentKind::Codex).is_some());
    assert!(r.find_adapter(AgentKind::Shell).is_none());
}

#[test]
fn state_for_missing_session_returns_none() {
    let r = AgentRegistry::with_defaults();
    assert!(r.state_for("raum-missing").is_none());
}

#[test]
fn registering_machine_exposes_state() {
    let mut r = AgentRegistry::with_defaults();
    let m = AgentStateMachine::new(SessionId::new("raum-abc"), AgentKind::ClaudeCode);
    r.register_machine(m);
    assert_eq!(
        r.state_for("raum-abc"),
        Some(raum_core::agent::AgentState::Idle)
    );
}

#[test]
fn register_machine_if_absent_preserves_existing_state() {
    let mut r = AgentRegistry::with_defaults();
    // First register: seeded to Working.
    let seeded = AgentStateMachine::new(SessionId::new("raum-abc"), AgentKind::ClaudeCode)
        .with_initial_state(raum_core::agent::AgentState::Working);
    assert!(r.register_machine_if_absent(seeded));
    assert_eq!(
        r.state_for("raum-abc"),
        Some(raum_core::agent::AgentState::Working),
    );

    // Second register: a fresh `Idle` machine must NOT clobber the
    // existing `Working` one. The return value signals that the
    // insert was skipped.
    let fresh = AgentStateMachine::new(SessionId::new("raum-abc"), AgentKind::ClaudeCode);
    assert!(!r.register_machine_if_absent(fresh));
    assert_eq!(
        r.state_for("raum-abc"),
        Some(raum_core::agent::AgentState::Working),
    );
}

#[test]
fn set_silence_only_toggles_existing_machine() {
    let mut r = AgentRegistry::with_defaults();
    r.register_machine(AgentStateMachine::new(
        SessionId::new("raum-cc"),
        AgentKind::ClaudeCode,
    ));
    assert!(r.set_silence_only("raum-cc", true));
    // Unknown session: no-op, returns false.
    assert!(!r.set_silence_only("raum-missing", true));
}

#[test]
fn agent_kind_wire_mapping_covers_every_harness_filename() {
    // Mirrors the harness tag each hook script / channel identifies
    // itself as on the wire — the drain loop must accept every
    // tag (including "opencode" which arrives via SSE rather than
    // a shell script).
    assert_eq!(agent_kind_from_wire("shell"), Some(AgentKind::Shell));
    assert_eq!(
        agent_kind_from_wire("claude-code"),
        Some(AgentKind::ClaudeCode)
    );
    assert_eq!(agent_kind_from_wire("codex"), Some(AgentKind::Codex));
    assert_eq!(agent_kind_from_wire("opencode"), Some(AgentKind::OpenCode));
    assert_eq!(agent_kind_from_wire("unknown-harness"), None);
}

fn claude_event(name: &str) -> CoreHookEvent {
    CoreHookEvent {
        harness: "claude-code".into(),
        event: name.into(),
        source: None,
        reliability: None,
        payload: serde_json::Value::Null,
    }
}

/// Fixture: two Claude machines (different projects in real life) plus one
/// OpenCode machine — the minimal registry where a broadcast would flip
/// more than one pane.
fn registry_with_two_claude_machines() -> AgentRegistry {
    let mut r = AgentRegistry::with_defaults();
    r.register_machine(AgentStateMachine::new(
        SessionId::new("raum-cc-1"),
        AgentKind::ClaudeCode,
    ));
    r.register_machine(AgentStateMachine::new(
        SessionId::new("raum-cc-2"),
        AgentKind::ClaudeCode,
    ));
    r.register_machine(AgentStateMachine::new(
        SessionId::new("raum-oc-1"),
        AgentKind::OpenCode,
    ));
    r
}

/// The attention-storm regression test: one stray `Stop` without a session
/// id must not flip every Claude pane to Completed across all projects.
#[test]
fn unknown_session_with_multiple_machines_drops_event() {
    let mut r = registry_with_two_claude_machines();
    let routed = r.route_hook_event(AgentKind::ClaudeCode, None, &claude_event("Stop"));
    assert!(routed.is_none(), "no broadcast for a session-less event");
    for sid in ["raum-cc-1", "raum-cc-2", "raum-oc-1"] {
        assert_eq!(
            r.state_for(sid),
            Some(raum_core::agent::AgentState::Idle),
            "{sid} must be untouched",
        );
    }
}

#[test]
fn stale_session_id_with_multiple_machines_drops_event() {
    let mut r = registry_with_two_claude_machines();
    let routed = r.route_hook_event(
        AgentKind::ClaudeCode,
        Some("raum-gone"),
        &claude_event("Stop"),
    );
    assert!(routed.is_none());
    assert_eq!(
        r.state_for("raum-cc-1"),
        Some(raum_core::agent::AgentState::Idle),
    );
    assert_eq!(
        r.state_for("raum-cc-2"),
        Some(raum_core::agent::AgentState::Idle),
    );
}

/// A concrete-but-unknown session id must NOT fall back to the sole
/// machine: a stale `$RAUM_SESSION` (killed pane A whose dying harness
/// fires a last `Stop`) would otherwise flip the unrelated surviving pane.
/// Only a truly session-less event may use the sole-machine route.
#[test]
fn stale_session_id_with_single_machine_drops_event() {
    let mut r = AgentRegistry::with_defaults();
    r.register_machine(AgentStateMachine::new(
        SessionId::new("raum-cc-survivor"),
        AgentKind::ClaudeCode,
    ));
    let routed = r.route_hook_event(
        AgentKind::ClaudeCode,
        Some("raum-cc-killed"),
        &claude_event("Stop"),
    );
    assert!(routed.is_none());
    assert_eq!(
        r.state_for("raum-cc-survivor"),
        Some(raum_core::agent::AgentState::Idle),
        "the survivor must not inherit the dead session's Stop",
    );
}

/// Legacy no-`$RAUM_SESSION` case: with exactly one machine of the harness
/// there is no ambiguity, so the event still routes.
#[test]
fn unknown_session_with_single_machine_routes_to_it() {
    let mut r = AgentRegistry::with_defaults();
    r.register_machine(AgentStateMachine::new(
        SessionId::new("raum-cc-only"),
        AgentKind::ClaudeCode,
    ));
    r.register_machine(AgentStateMachine::new(
        SessionId::new("raum-oc-1"),
        AgentKind::OpenCode,
    ));
    let changes = r
        .route_hook_event(AgentKind::ClaudeCode, None, &claude_event("Stop"))
        .expect("session-less event routes to the sole machine");
    assert_eq!(changes.len(), 1);
    assert_eq!(
        r.state_for("raum-cc-only"),
        Some(raum_core::agent::AgentState::Completed),
    );
    assert_eq!(
        r.state_for("raum-oc-1"),
        Some(raum_core::agent::AgentState::Idle),
        "other harness untouched",
    );
}

#[test]
fn known_session_routes_only_to_that_machine() {
    let mut r = registry_with_two_claude_machines();
    let changes = r
        .route_hook_event(
            AgentKind::ClaudeCode,
            Some("raum-cc-1"),
            &claude_event("UserPromptSubmit"),
        )
        .expect("known session routes");
    assert_eq!(changes.len(), 1);
    assert_eq!(
        r.state_for("raum-cc-1"),
        Some(raum_core::agent::AgentState::Working),
    );
    assert_eq!(
        r.state_for("raum-cc-2"),
        Some(raum_core::agent::AgentState::Idle),
        "sibling machine must be untouched",
    );
}

/// A session id resolving to a machine of a *different* harness is stale or
/// wrong — with multiple candidates the event must be dropped, not applied
/// to the mismatched machine and not broadcast.
#[test]
fn known_session_with_harness_mismatch_does_not_broadcast() {
    let mut r = registry_with_two_claude_machines();
    r.register_machine(AgentStateMachine::new(
        SessionId::new("raum-codex-1"),
        AgentKind::Codex,
    ));
    let routed = r.route_hook_event(
        AgentKind::ClaudeCode,
        Some("raum-codex-1"),
        &claude_event("Stop"),
    );
    assert!(routed.is_none());
    for sid in ["raum-cc-1", "raum-cc-2", "raum-codex-1"] {
        assert_eq!(
            r.state_for(sid),
            Some(raum_core::agent::AgentState::Idle),
            "{sid} must be untouched",
        );
    }
}

/// A re-arm after an unanswered permission request is not the developer
/// pressing Enter: the next prompt stays unknown.
#[test]
fn the_permission_re_arm_is_not_the_developer_typing() {
    use raum_core::provenance::PromptAuthor;
    let mut r = AgentRegistry::with_defaults();
    r.register_machine(AgentStateMachine::new(
        SessionId::new("raum-live"),
        AgentKind::ClaudeCode,
    ));
    assert!(r.arm_activity_for_permission_expiry(AgentKind::ClaudeCode, Some("raum-live")));
    assert!(r.arm_activity_for_submit("raum-live"));
    let update = r
        .record_user_prompt("raum-live", "go on".into(), 1)
        .unwrap();
    assert_eq!(update.author, PromptAuthor::Unknown);
    assert!(r.note_developer_enter("raum-live"));
    let update = r
        .record_user_prompt("raum-live", "go on".into(), 2)
        .unwrap();
    assert_eq!(update.author, PromptAuthor::Typed);
    assert!(!r.note_developer_enter("raum-missing"));
}

/// What raum delivered is decided by its record, even when the developer
/// pressed Enter in the pane meanwhile; the record is used once.
#[test]
fn a_delivery_record_decides_the_author() {
    use raum_core::provenance::{Deliveries, PromptAuthor, prompt_digest};
    use raum_core::session_ref::compose_message;
    let dir = tempfile::tempdir().unwrap();
    let deliveries = Deliveries::new(dir.path());
    let mut r = AgentRegistry::with_defaults();
    r.register_machine(AgentStateMachine::new(
        SessionId::new("raum-live"),
        AgentKind::Codex,
    ));
    let text = compose_message(None, "raum-msg-3fa91c", "are the tests green?");
    let now = 1_700_000_000_000;
    deliveries
        .expect("raum-live", PromptAuthor::Agent, &text, now)
        .unwrap();

    let submit = |r: &mut AgentRegistry, at: u64| {
        assert!(r.note_developer_enter("raum-live"));
        let mut update = r.record_user_prompt("raum-live", text.clone(), at).unwrap();
        settle_prompt_author(&deliveries, &mut update, &prompt_digest(&text));
        update.author
    };
    assert_eq!(submit(&mut r, now + 500), PromptAuthor::Agent);
    // Used up: the same text again matches nothing, and it looks delivered,
    // so it is not taken for typing either.
    assert_eq!(submit(&mut r, now + 900), PromptAuthor::Unknown);
}

/// Guards the `PermissionExpired` short-circuit in `drive_event_socket`:
/// an expiry for a session that is no longer registered must be a quiet
/// no-op, not a panic or a phantom arm.
#[test]
fn arm_activity_for_submit_returns_false_for_unknown_session() {
    let mut r = AgentRegistry::with_defaults();
    assert!(!r.arm_activity_for_submit("raum-missing"));
    r.register_machine(AgentStateMachine::new(
        SessionId::new("raum-known"),
        AgentKind::ClaudeCode,
    ));
    assert!(r.arm_activity_for_submit("raum-known"));
}

/// `arm_activity_for_permission_expiry` mirrors the routing rules: exact
/// session id arms it; a session-less expiry arms the sole machine of the
/// harness; ambiguity (≥2) and stale concrete ids arm nothing.
#[test]
fn arm_activity_for_permission_expiry_follows_routing_rules() {
    let mut r = AgentRegistry::with_defaults();
    r.register_machine(AgentStateMachine::new(
        SessionId::new("raum-cc-only"),
        AgentKind::ClaudeCode,
    ));
    assert!(r.arm_activity_for_permission_expiry(AgentKind::ClaudeCode, Some("raum-cc-only")));
    assert!(r.arm_activity_for_permission_expiry(AgentKind::ClaudeCode, None));
    assert!(!r.arm_activity_for_permission_expiry(AgentKind::ClaudeCode, Some("raum-stale")));
    assert!(!r.arm_activity_for_permission_expiry(AgentKind::Codex, None));

    r.register_machine(AgentStateMachine::new(
        SessionId::new("raum-cc-second"),
        AgentKind::ClaudeCode,
    ));
    assert!(
        !r.arm_activity_for_permission_expiry(AgentKind::ClaudeCode, None),
        "two candidates: ambiguous, must not guess",
    );
}

/// Tests that mutate the process-wide environment serialize on this mutex so
/// parallel test threads don't clobber each other's `PATH`. Tests that start
/// `tmux` (found on `PATH`, and passing `PATH` on to the panes) hold it too:
/// while `PATH` is scrubbed they would fail with "No such file or
/// directory". Poisoning is ignored so one failing test doesn't cascade
/// into the others.
pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[allow(unsafe_code)]
fn set_path(v: &str) {
    // SAFETY: every call site holds `ENV_LOCK`.
    unsafe { std::env::set_var("PATH", v) }
}
#[allow(unsafe_code)]
fn restore_path(prev: Option<std::ffi::OsString>) {
    // SAFETY: every call site holds `ENV_LOCK`.
    unsafe {
        match prev {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
    }
}

#[test]
fn missing_binary_is_returned_under_empty_path() {
    // §7.9 test: with `PATH` scrubbed of every directory that could
    // plausibly contain the harness binary, `adapter.spawn` must return
    // `AgentError::BinaryMissing`.
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let adapter = raum_core::adapters::ClaudeCodeAdapter::new();
    let prev = std::env::var_os("PATH");
    set_path("/raum-test-nonexistent-path");
    let err = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(adapter.spawn(raum_core::agent::SpawnOptions {
            cwd: std::path::PathBuf::from("/tmp"),
            project_slug: "p".into(),
            worktree_id: "w".into(),
            extra_env: vec![],
        }));
    restore_path(prev);
    assert!(
        matches!(err, Err(raum_core::agent::AgentError::BinaryMissing { .. })),
        "expected BinaryMissing, got {err:?}"
    );
}

#[test]
fn submit_arming_applies_to_any_known_session() {
    let mut r = AgentRegistry::with_defaults();
    let live = AgentStateMachine::new(SessionId::new("raum-live"), AgentKind::ClaudeCode);
    let mut fallback = AgentStateMachine::new(SessionId::new("raum-fallback"), AgentKind::Codex);
    fallback.set_silence_only(true);
    r.register_machine(live);
    r.register_machine(fallback);

    assert!(r.arm_activity_for_submit("raum-live"));
    assert!(r.arm_activity_for_submit("raum-fallback"));
    assert!(!r.arm_activity_for_submit("raum-missing"));
}

#[test]
fn permission_notification_event_uses_request_id_as_key() {
    let ev = HookEvent {
        harness: "claude-code".into(),
        event: "PermissionRequest".into(),
        session_id: Some("raum-1".into()),
        request_id: Some("req-1".into()),
        source: Some("claude-hooks".into()),
        reliability: None,
        payload: serde_json::json!({ "tool_name": "Bash" }),
    };
    let payload = build_permission_notification_event(&ev, AgentKind::ClaudeCode)
        .expect("permission payload");
    assert_eq!(payload.permission_key, "req-1");
    assert_eq!(payload.request_id.as_deref(), Some("req-1"));
    assert_eq!(payload.session_id.as_deref(), Some("raum-1"));
    assert_eq!(payload.payload["tool_name"].as_str(), Some("Bash"));
}

#[test]
fn permission_notification_event_falls_back_to_session_id_key() {
    let ev = HookEvent {
        harness: "codex".into(),
        event: "PermissionRequest".into(),
        session_id: Some("raum-codex-1".into()),
        request_id: None,
        source: Some("osc9".into()),
        reliability: None,
        payload: serde_json::Value::String("{\"type\":\"approval-requested\"}".into()),
    };
    let payload =
        build_permission_notification_event(&ev, AgentKind::Codex).expect("permission payload");
    assert_eq!(payload.permission_key, "raum-codex-1");
    assert!(payload.request_id.is_none());
    assert_eq!(payload.payload["type"].as_str(), Some("approval-requested"));
}

fn notification(harness: &str, source: Option<&str>, payload: serde_json::Value) -> HookEvent {
    HookEvent {
        harness: harness.into(),
        event: "Notification".into(),
        session_id: Some("raum-q".into()),
        request_id: None,
        source: source.map(Into::into),
        reliability: None,
        payload,
    }
}

#[test]
fn questions_reach_the_webview_with_their_text() {
    // OpenCode `question.asked`, as `harness_runtime` puts it on the socket.
    let ev = notification(
        "opencode",
        Some("opencode-sse"),
        serde_json::json!({ "questions": [{ "question": "Deploy to staging?" }] }),
    );
    let payload =
        build_permission_notification_event(&ev, AgentKind::OpenCode).expect("question payload");
    assert_eq!(payload.permission_key, "question:raum-q");
    assert!(payload.request_id.is_none());
    assert_eq!(
        payload.payload["questions"][0]["question"].as_str(),
        Some("Deploy to staging?")
    );

    // Claude Code's MCP elicitation arrives as the hook's raw stdin string.
    let ev = notification(
        "claude-code",
        None,
        serde_json::Value::String(
            r#"{"notification_type":"elicitation_dialog","message":"Sign in to Linear"}"#.into(),
        ),
    );
    let payload =
        build_permission_notification_event(&ev, AgentKind::ClaudeCode).expect("question payload");
    assert_eq!(payload.permission_key, "question:raum-q");
    assert_eq!(
        payload.payload["message"].as_str(),
        Some("Sign in to Linear")
    );

    // A Codex `notify` approval is a permission, keyed like one.
    let ev = notification(
        "codex",
        Some("notify"),
        serde_json::json!({ "type": "approval-requested" }),
    );
    let payload =
        build_permission_notification_event(&ev, AgentKind::Codex).expect("approval payload");
    assert_eq!(payload.permission_key, "raum-q");
}

#[test]
fn notifications_that_ask_nothing_stay_off_the_webview() {
    let idle = notification(
        "claude-code",
        None,
        serde_json::json!({ "notification_type": "idle_prompt", "message": "waiting" }),
    );
    assert!(build_permission_notification_event(&idle, AgentKind::ClaudeCode).is_none());
    let turn_end = notification(
        "codex",
        Some("notify"),
        serde_json::json!({ "type": "agent-turn-complete" }),
    );
    assert!(build_permission_notification_event(&turn_end, AgentKind::Codex).is_none());
    let mut stop = notification("claude-code", None, serde_json::json!({}));
    stop.event = "Stop".into();
    assert!(build_permission_notification_event(&stop, AgentKind::ClaudeCode).is_none());
}

#[test]
fn persisted_working_state_seeds_session_activity() {
    let session_activity = crate::state::SessionActivity::new();
    seed_session_activity_for_persisted_state(
        &session_activity,
        "raum-working",
        Some(raum_core::agent::AgentState::Working),
    );

    assert!(session_activity.has("raum-working"));
}

#[test]
fn non_working_persisted_state_does_not_seed_session_activity() {
    let session_activity = crate::state::SessionActivity::new();
    seed_session_activity_for_persisted_state(
        &session_activity,
        "raum-idle",
        Some(raum_core::agent::AgentState::Idle),
    );
    seed_session_activity_for_persisted_state(&session_activity, "raum-none", None);

    assert!(!session_activity.has("raum-idle"));
    assert!(!session_activity.has("raum-none"));
}
