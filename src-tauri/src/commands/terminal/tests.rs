//! Consolidated unit tests for the terminal command surface. Pre-refactor
//! these lived as four separate `#[cfg(test)] mod` blocks inside
//! `terminal.rs`; they are kept distinct here so the test names + failure
//! output stay byte-identical.

mod ghost_tests {
    use super::super::registry::{GhostEntry, TerminalRegistry};
    use raum_core::AgentKind;

    fn ghost(id: &str, slug: Option<&str>) -> GhostEntry {
        GhostEntry {
            session_id: id.to_string(),
            project_slug: slug.map(str::to_string),
            worktree_id: None,
            kind: AgentKind::ClaudeCode,
            created_unix: 42,
            dead: false,
            recoverable_after_reboot: false,
        }
    }

    #[test]
    fn upsert_ghost_exposes_session_in_list() {
        let mut reg = TerminalRegistry::default();
        assert!(reg.upsert_ghost(ghost("raum-a", Some("acme"))));
        let listed = reg.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].session_id, "raum-a");
        assert_eq!(listed[0].project_slug.as_deref(), Some("acme"));
        assert_eq!(listed[0].kind, AgentKind::ClaudeCode);
    }

    #[test]
    fn upsert_ghost_is_idempotent() {
        let mut reg = TerminalRegistry::default();
        assert!(reg.upsert_ghost(ghost("raum-a", Some("acme"))));
        // Re-upserting overwrites (for instance, if the rehydrate
        // bootstrap re-runs — shouldn't happen today, but defensive).
        assert!(reg.upsert_ghost(ghost("raum-a", Some("other"))));
        let listed = reg.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].project_slug.as_deref(), Some("other"));
    }

    #[test]
    fn promote_ghost_removes_from_map_and_returns_metadata() {
        let mut reg = TerminalRegistry::default();
        reg.upsert_ghost(ghost("raum-a", Some("acme")));
        let promoted = reg.promote_ghost("raum-a");
        assert!(promoted.is_some(), "promote returns the ghost");
        assert!(reg.list().is_empty(), "ghost is removed from list");
        assert!(
            reg.promote_ghost("raum-a").is_none(),
            "second promote is None"
        );
    }

    #[test]
    fn ghost_is_not_returned_by_get_bridge() {
        let mut reg = TerminalRegistry::default();
        reg.upsert_ghost(ghost("raum-a", Some("acme")));
        // Ghosts intentionally lack a bridge — `get_bridge` returns
        // None so `terminal_send_keys` / `resize_session` short-circuit
        // with `"not-found"` until reattach promotes the ghost.
        assert!(reg.get_bridge("raum-a").is_none());
    }

    #[test]
    fn remove_drops_ghost_rows_too() {
        let mut reg = TerminalRegistry::default();
        reg.upsert_ghost(ghost("raum-a", Some("acme")));
        // No real entry to remove, but the method should still clear
        // the ghost so a subsequent `list` is empty.
        assert!(reg.remove("raum-a").is_none());
        assert!(reg.list().is_empty());
    }

    // Models the recoverable resume-failure teardown (R1 critical fix): instead
    // of forgetting the row + emitting a removal, `terminal_reattach`
    // re-surfaces the pane as a `dead: true` recoverable ghost UPSERT. The
    // observable on the registry side is a ghost carrying both flags that
    // `item`/`list` expose, so the frontend keeps the pane + shows Recover.
    #[test]
    fn resurfaced_dead_recoverable_ghost_is_listed_with_flags() {
        let mut reg = TerminalRegistry::default();
        let inserted = reg.upsert_ghost(GhostEntry {
            session_id: "raum-a".to_string(),
            project_slug: Some("acme".to_string()),
            worktree_id: None,
            kind: AgentKind::ClaudeCode,
            created_unix: 99,
            dead: true,
            recoverable_after_reboot: true,
        });
        assert!(inserted, "re-surfaced ghost is newly inserted");
        let item = reg.item("raum-a").expect("ghost is queryable");
        assert!(item.dead, "re-surface marks the pane dead");
        assert!(
            item.recoverable_after_reboot,
            "re-surface keeps the pane recoverable (not removed)"
        );
        assert_eq!(item.created_unix, 99, "original creation time preserved");
        let listed = reg.list();
        assert_eq!(listed.len(), 1, "the pane stays in the list, not removed");
        assert!(listed[0].dead && listed[0].recoverable_after_reboot);
    }
}

mod placeholder_kill_guard_tests {
    use super::super::reattach::PlaceholderKillGuard;
    use raum_tmux::TmuxManager;
    use std::sync::Arc;

    fn unique_socket() -> String {
        format!(
            "raum-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )
    }

    // A disarmed guard must NOT attempt to kill anything on drop — this is the
    // success / self-heal path where the session is committed (or pre-existing
    // and must stay visible). Dropping a disarmed guard is a clean no-op.
    #[test]
    fn disarmed_guard_drops_without_killing() {
        let tmux = Arc::new(TmuxManager::with_socket(unique_socket()));
        let mut guard = PlaceholderKillGuard::new(tmux, "raum-placeholder".to_string());
        guard.disarm();
        drop(guard); // must not panic and must not start a tmux server
    }

    // An armed guard reaps on drop. We can't assert the tmux call landed
    // without a live server, but dropping it against an ephemeral socket with
    // no session must swallow the resulting error (best-effort) and never
    // panic — covering the early-exit leak-reap path (invariant 1).
    #[test]
    fn armed_guard_drop_is_best_effort_and_never_panics() {
        let tmux = Arc::new(TmuxManager::with_socket(unique_socket()));
        let guard = PlaceholderKillGuard::new(tmux, "raum-nonexistent".to_string());
        drop(guard); // armed: attempts kill_session, swallows the Err, no panic
    }
}

mod misc_tests {
    use super::super::bridge::should_emit_pane_context_change;
    use super::super::entry::PaneContextPayload;
    use super::super::helpers::{
        contains_abort_input, contains_submit_input, resolve_reattach_context,
    };
    use raum_core::agent::AgentState;

    #[test]
    fn submit_input_detector_ignores_plain_typing() {
        assert!(!contains_submit_input("hello world"));
        assert!(!contains_submit_input("abc\tdef"));
    }

    #[test]
    fn submit_input_detector_matches_return_and_newline() {
        assert!(contains_submit_input("\r"));
        assert!(contains_submit_input("\n"));
        assert!(contains_submit_input("hello\r"));
        assert!(contains_submit_input("hello\nworld"));
    }

    #[test]
    fn abort_input_ctrl_c_fires_regardless_of_state() {
        assert!(contains_abort_input("\x03", None));
        assert!(contains_abort_input("\x03", Some(AgentState::Working)));
        assert!(contains_abort_input("\x03", Some(AgentState::Waiting)));
        assert!(contains_abort_input("\x03", Some(AgentState::Idle)));
    }

    #[test]
    fn abort_input_esc_fires_only_when_waiting() {
        assert!(contains_abort_input("\x1b", Some(AgentState::Waiting)));
        assert!(!contains_abort_input("\x1b", Some(AgentState::Working)));
        assert!(!contains_abort_input("\x1b", Some(AgentState::Idle)));
        assert!(!contains_abort_input("\x1b", None));
    }

    #[test]
    fn abort_input_ignores_escape_sequences_while_waiting() {
        // DECSET 1004 focus in/out reports — sent by a terminal on every
        // pane focus change; must never tear down a parked permission request.
        assert!(!contains_abort_input("\x1b[I", Some(AgentState::Waiting)));
        assert!(!contains_abort_input("\x1b[O", Some(AgentState::Waiting)));
        // Arrow / SS3 keys navigate the harness's own prompt.
        assert!(!contains_abort_input("\x1b[A", Some(AgentState::Waiting)));
        assert!(!contains_abort_input("\x1bOA", Some(AgentState::Waiting)));
        // A bare ESC still aborts, even trailing other bytes.
        assert!(contains_abort_input("a\x1b", Some(AgentState::Waiting)));
        // Meta-prefixed editing chords are not the Escape key: Option+Left,
        // Option+Right, Option+Backspace, Option+Delete and Shift+Enter.
        for chord in ["\x1bb", "\x1bf", "\x1b\x7f", "\x1bd", "\x1b\r"] {
            assert!(!contains_abort_input(chord, Some(AgentState::Waiting)));
        }
        // Two Escape presses coalesced into one payload still abort.
        assert!(contains_abort_input("\x1b\x1b", Some(AgentState::Waiting)));
    }

    #[test]
    fn abort_input_plain_keys_never_fire() {
        assert!(!contains_abort_input("", Some(AgentState::Waiting)));
        assert!(!contains_abort_input("hello", Some(AgentState::Waiting)));
        assert!(!contains_abort_input("a\tb", Some(AgentState::Working)));
    }

    #[test]
    fn pane_context_change_emits_first_snapshot_once() {
        let next = PaneContextPayload {
            current_command: "node".into(),
            current_path: "/tmp/raum".into(),
            pane_title: "Investigating flake".into(),
            window_name: "node".into(),
        };
        assert!(should_emit_pane_context_change(None, &next));
        assert!(!should_emit_pane_context_change(Some(&next), &next));
    }

    #[test]
    fn pane_context_change_dedupes_identical_snapshots() {
        let previous = PaneContextPayload {
            current_command: "node".into(),
            current_path: "/tmp/raum".into(),
            pane_title: "Investigating flake".into(),
            window_name: "node".into(),
        };
        let next = previous.clone();
        assert!(!should_emit_pane_context_change(Some(&previous), &next));
    }

    #[test]
    fn pane_context_change_emits_when_titles_change() {
        let previous = PaneContextPayload {
            current_command: "node".into(),
            current_path: "/tmp/raum".into(),
            pane_title: "Investigating flake".into(),
            window_name: "node".into(),
        };
        let renamed_pane = PaneContextPayload {
            pane_title: "Reviewing fixes".into(),
            ..previous.clone()
        };
        let renamed_window = PaneContextPayload {
            window_name: "branch/fix-title".into(),
            ..previous.clone()
        };
        assert!(should_emit_pane_context_change(
            Some(&previous),
            &renamed_pane
        ));
        assert!(should_emit_pane_context_change(
            Some(&previous),
            &renamed_window
        ));
    }

    #[test]
    fn reattach_context_prefers_args_then_registry_then_ghost_then_tracked() {
        let (project, worktree) = resolve_reattach_context(
            (Some("args-project"), Some("args-worktree")),
            (Some("registry-project"), Some("registry-worktree")),
            (Some("ghost-project"), Some("ghost-worktree")),
            (Some("tracked-project"), Some("tracked-worktree")),
        );
        assert_eq!(project.as_deref(), Some("args-project"));
        assert_eq!(worktree.as_deref(), Some("args-worktree"));

        let (project, worktree) = resolve_reattach_context(
            (None, None),
            (Some("registry-project"), Some("registry-worktree")),
            (Some("ghost-project"), Some("ghost-worktree")),
            (Some("tracked-project"), Some("tracked-worktree")),
        );
        assert_eq!(project.as_deref(), Some("registry-project"));
        assert_eq!(worktree.as_deref(), Some("registry-worktree"));

        let (project, worktree) = resolve_reattach_context(
            (None, None),
            (None, None),
            (Some("ghost-project"), Some("ghost-worktree")),
            (Some("tracked-project"), Some("tracked-worktree")),
        );
        assert_eq!(project.as_deref(), Some("ghost-project"));
        assert_eq!(worktree.as_deref(), Some("ghost-worktree"));

        let (project, worktree) = resolve_reattach_context(
            (None, None),
            (None, None),
            (None, None),
            (Some("tracked-project"), Some("tracked-worktree")),
        );
        assert_eq!(project.as_deref(), Some("tracked-project"));
        assert_eq!(worktree.as_deref(), Some("tracked-worktree"));
    }
}

mod opencode_port_tests {
    use raum_core::harness::parse_opencode_port_arg;

    #[test]
    fn parses_space_separated_port_flag() {
        assert_eq!(
            parse_opencode_port_arg("--port 5123 --agent build"),
            Some(5123)
        );
    }

    #[test]
    fn parses_equals_port_flag() {
        assert_eq!(
            parse_opencode_port_arg("--agent build --port=5123"),
            Some(5123)
        );
    }

    #[test]
    fn ignores_missing_or_invalid_port_flag() {
        assert_eq!(parse_opencode_port_arg("--agent build"), None);
        assert_eq!(parse_opencode_port_arg("--port nope"), None);
    }
}

mod paste_payload_tests {
    use super::super::io::format_paste_payload;

    #[test]
    fn harness_mode_joins_raw_paths_without_quoting() {
        let paths = vec![
            "/tmp/hello world.md".to_string(),
            "/tmp/a'b.txt".to_string(),
        ];
        let got = format_paste_payload(&paths, "harness");
        // Exactly as dropped — no backslashes, no quotes, no trailing space.
        assert_eq!(got, "/tmp/hello world.md /tmp/a'b.txt");
    }

    #[test]
    fn shell_mode_escapes_with_trailing_space() {
        let paths = vec!["/tmp/hello world.md".to_string()];
        let got = format_paste_payload(&paths, "shell");
        assert_eq!(got, r"/tmp/hello\ world.md ");
    }

    #[test]
    fn shell_mode_escapes_embedded_single_quotes() {
        let paths = vec!["/tmp/it's.md".to_string()];
        let got = format_paste_payload(&paths, "shell");
        assert_eq!(got, r"/tmp/it\'s.md ");
    }

    #[test]
    fn unknown_mode_falls_through_to_shell_semantics() {
        let paths = vec!["/tmp/a.txt".to_string()];
        let got = format_paste_payload(&paths, "wat");
        assert_eq!(got, "/tmp/a.txt ");
    }
}

mod reconnect_result_tests {
    use super::super::entry::ReconnectResult;

    // The frontend keeps a pane on its session behind the Recover overlay,
    // and never spawns afresh, when `historyStatus` is `unavailable`
    // (`terminal-pane.tsx`). Lock the wire shape at the boundary.
    #[test]
    fn unavailable_recoverable_serializes_its_status_and_message() {
        let result = ReconnectResult::unavailable_recoverable("raum-a", "stale resume id");
        let json = serde_json::to_value(&result).expect("serialize ReconnectResult");
        assert_eq!(
            json,
            serde_json::json!({
                "sessionId": "raum-a",
                "historyStatus": "unavailable",
                "message": "stale resume id",
            })
        );
    }

    /// tmux did not answer (review 9, A3): its own status, never "exited".
    #[test]
    fn a_tmux_timeout_has_its_own_status() {
        let result = ReconnectResult::tmux_timeout("raum-a", "tmux did not answer");
        let json = serde_json::to_value(&result).expect("serialize ReconnectResult");
        assert_eq!(
            json,
            serde_json::json!({
                "sessionId": "raum-a",
                "historyStatus": "tmux-timeout",
                "message": "tmux did not answer",
            })
        );
    }

    #[test]
    fn live_bridge_carries_no_message() {
        let result = ReconnectResult::live_bridge("raum-a");
        let json = serde_json::to_value(&result).expect("serialize ReconnectResult");
        assert_eq!(
            json,
            serde_json::json!({ "sessionId": "raum-a", "historyStatus": "live-bridge" })
        );
    }
}

mod pane_death_monitor_tests {
    use super::super::bridge::monitor_keeps_watching;
    use raum_tmux::TmuxError;

    /// The monitor stops only when tmux says the session is gone; a probe
    /// that timed out or could not start tmux at all (fork failed) says
    /// nothing about the pane, and a monitor that left would never report
    /// its exit.
    #[test]
    fn only_an_answer_that_the_session_is_gone_stops_the_monitor() {
        assert!(monitor_keeps_watching(&TmuxError::Timeout {
            command: "list-panes".into(),
            after: std::time::Duration::from_secs(5),
        }));
        assert!(monitor_keeps_watching(&TmuxError::Io(
            std::io::Error::from_raw_os_error(35) // EAGAIN: fork refused
        )));
        assert!(!monitor_keeps_watching(&TmuxError::NonZero {
            status: 1,
            stderr: "can't find pane: raum-a".into(),
        }));
    }
}

/// A plain reattach whose bridge would not open (finding 6): the session is
/// torn down only when tmux says it is gone; a live one stays tracked and
/// listed (an unbridged live ghost), never orphaned.
mod unbridged_session_tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    use raum_core::AgentKind;
    use raum_tmux::{TmuxError, TmuxManager, attach_via_control};

    use super::super::entry::TerminalEntry;
    use super::super::reattach::{UnbridgedSession, swap_entry_for_ghost, unbridged_session};
    use super::super::registry::{GhostEntry, TerminalRegistry};

    fn live_ghost(id: &str) -> GhostEntry {
        GhostEntry {
            session_id: id.to_string(),
            project_slug: Some("acme".to_string()),
            worktree_id: Some("wt".to_string()),
            kind: AgentKind::ClaudeCode,
            created_unix: 7,
            dead: false,
            recoverable_after_reboot: false,
        }
    }

    #[test]
    fn only_an_answer_that_the_session_is_gone_tears_it_down() {
        assert_eq!(unbridged_session(&Ok(false)), UnbridgedSession::Gone);
        assert_eq!(unbridged_session(&Ok(true)), UnbridgedSession::Kept);
        let timeout = TmuxError::Timeout {
            command: "has-session".to_string(),
            after: Duration::from_secs(5),
        };
        assert_eq!(unbridged_session(&Err(timeout)), UnbridgedSession::Kept);
        let io = TmuxError::Io(std::io::Error::other("fork failed"));
        assert_eq!(unbridged_session(&Err(io)), UnbridgedSession::Kept);
    }

    /// The reattach promoted the session's ghost (no entry): it comes back.
    #[test]
    fn a_promoted_ghost_is_listed_again() {
        let mut reg = TerminalRegistry::default();
        assert!(swap_entry_for_ghost(&mut reg, live_ghost("raum-a")).is_none());
        let item = reg.item("raum-a").expect("listed");
        assert!(!item.dead && !item.recoverable_after_reboot, "{item:?}");
        assert_eq!(item.project_slug.as_deref(), Some("acme"));
        assert!(reg.get_bridge("raum-a").is_none());
    }

    /// A live session on a private server: its stale bridge entry is
    /// swapped for the live ghost in one step, and `has_session` decides
    /// "kept" while it runs and "gone" once it is killed.
    #[test]
    fn a_live_session_keeps_its_row_and_stays_listed() {
        if std::process::Command::new("tmux")
            .arg("-V")
            .output()
            .is_err()
        {
            return;
        }
        let socket = format!(
            "raum-unbridged-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let tmux = Arc::new(TmuxManager::with_socket(socket));
        struct KillServer(Arc<TmuxManager>);
        impl Drop for KillServer {
            fn drop(&mut self) {
                let _ = self.0.kill_server();
            }
        }
        let _server = KillServer(tmux.clone());
        let id = "raum-unbridged";
        tmux.new_session(id, std::path::Path::new("/tmp"), None, Some((80, 24)))
            .expect("new_session");
        let bridge = attach_via_control(&tmux, id, 24, Box::new(|_| true), Box::new(|_| {}))
            .expect("attach");

        let mut reg = TerminalRegistry::default();
        reg.insert(TerminalEntry {
            session_id: id.to_string(),
            project_slug: Some("acme".to_string()),
            worktree_id: None,
            kind: AgentKind::ClaudeCode,
            created_unix: 7,
            bridge,
            bridge_output_cancelled: Arc::new(AtomicBool::new(false)),
            monitor_task: None,
            context_task: None,
        });
        assert!(reg.detach_bridge(id).is_some());

        assert_eq!(
            unbridged_session(&tmux.has_session(id)),
            UnbridgedSession::Kept
        );
        let removed = swap_entry_for_ghost(&mut reg, live_ghost(id)).expect("the stale entry");
        removed.bridge.shutdown_silent();
        let listed = reg.list();
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert!(!listed[0].dead, "a live session is not shown dead");
        assert!(reg.get_bridge(id).is_none(), "no stale bridge left behind");

        tmux.kill_session(id).expect("kill");
        assert_eq!(
            unbridged_session(&tmux.has_session(id)),
            UnbridgedSession::Gone
        );
    }
}

mod spawn_tests {
    use raum_core::provenance::{Deliveries, PromptAuthor, prompt_digest};

    use super::super::entry::SpawnArgs;
    use super::super::spawn::record_initial_prompt;

    /// The prompt a pane starts with is recorded for its session before the
    /// harness can submit it: doppel's when the frontend says so, raum's
    /// otherwise. The frontend cannot make it the developer's.
    #[test]
    fn an_initial_prompt_is_recorded_before_the_harness_starts() {
        let dir = tempfile::tempdir().unwrap();
        let deliveries = Deliveries::new(dir.path());
        let brief = "Fix the flaky test.\n\n(doppel:ab12cd)";
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap());
        let cases = [
            ("raum-codex-1", Some("doppel"), PromptAuthor::Doppel),
            ("raum-codex-2", None, PromptAuthor::Raum),
            ("raum-codex-3", Some("typed"), PromptAuthor::Raum),
            ("raum-codex-4", Some("unknown"), PromptAuthor::Raum),
        ];
        for (session, author, expected) in cases {
            // As the frontend sends it.
            let args: SpawnArgs = serde_json::from_value(serde_json::json!({
                "project_slug": "p",
                "worktree_id": null,
                "kind": "codex",
                "cwd": null,
                "cols": null,
                "rows": null,
                "initial_prompt": brief,
                "prompt_author": author,
            }))
            .unwrap();
            record_initial_prompt(
                &deliveries,
                session,
                args.initial_prompt.as_deref(),
                args.prompt_author,
            );
            assert_eq!(
                deliveries.take(session, &prompt_digest(brief), now + 1_000),
                Some(expected),
                "{session}"
            );
        }
        // A blank prompt records nothing.
        record_initial_prompt(&deliveries, "raum-codex-5", Some("  "), None);
        assert_eq!(
            deliveries.take("raum-codex-5", &prompt_digest("  "), now),
            None
        );
        // An old frontend that sends no author still spawns.
        let old: SpawnArgs = serde_json::from_value(serde_json::json!({
            "project_slug": "p", "worktree_id": null, "kind": "codex",
            "cwd": null, "cols": null, "rows": null,
        }))
        .unwrap();
        assert_eq!(old.prompt_author, None);
    }
}
